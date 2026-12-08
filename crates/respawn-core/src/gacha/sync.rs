//! Keeping the stored history up to date.
//!
//! [`sync_once`] is one pass over every banner of one game (pure apart from the HTTP trait and
//! the store). [`GachaHub`] is what the service owns: it finds the game folders, watches the
//! webview cache file, decides when to sync and runs the passes on its own worker thread, so the
//! service loop never waits for the network. At most one pass per game runs at a time.
//!
//! The authkey lives only in memory: the hub keeps a `GachaUrl` for the duration of one job,
//! the state file gets its hash.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex, MutexGuard};

use super::client::{DEFAULT_LANG, FetchError, GachaHttp, fetch_banner, fetch_uid};
use super::games::{GAMES, GachaGame, HOYOPLAY_REGISTRY, game_by_key};
use super::locate::{self, InstallSource, Sources};
use super::store::{Archive, GachaStore, StateFile};
use super::url::GachaUrl;
use crate::model::Game;
use crate::platform::Platform;
use crate::service::Clock;
use crate::watch::ProcInfo;

/// A game with no successful sync for this long (or never) gets the "open the history page"
/// reminder: the server forgets pulls after 6 months.
pub const STALE_SECS: u64 = 30 * 86_400;
/// At most one tray reminder per game per this long.
pub const REMIND_EVERY_SECS: u64 = 7 * 86_400;
/// Do not re-read a cache file that changes constantly more often than this.
const MIN_READ_GAP_SECS: u64 = 10;
/// After a pass was started on its own, wait this long before starting another on its own.
const AUTO_RETRY_GAP_SECS: u64 = 300;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SyncOutcome {
    Done,
    /// The account has no pulls in the last 6 months.
    NoRecords,
    KeyExpired(String),
    Failed(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BannerReport {
    pub code: u32,
    pub added: u32,
    pub error: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SyncReport {
    pub uid: Option<String>,
    pub added: u32,
    pub banners: Vec<BannerReport>,
    pub outcome: SyncOutcome,
}

/// One pass over all banners of `game`. `progress(code, page)` runs before every request and
/// returns false to stop.
///
/// A banner is merged only when all its pages were read; the banners finished before a stop or
/// an error are kept. A banner the server refuses (`retcode` other than the expired key) is
/// reported and skipped. Network trouble, an expired key or a cancel end the pass.
pub fn sync_once(
    http: &dyn GachaHttp,
    store: &GachaStore,
    game: &GachaGame,
    url: &GachaUrl,
    lang: Option<&str>,
    progress: &mut dyn FnMut(u32, u32) -> bool,
) -> SyncReport {
    let mut report = SyncReport {
        uid: None,
        added: 0,
        banners: Vec::new(),
        outcome: SyncOutcome::Done,
    };
    let uid = match fetch_uid(http, game, url, lang) {
        Ok(Some(uid)) => uid,
        Ok(None) => {
            report.outcome = SyncOutcome::NoRecords;
            return report;
        }
        Err(e @ FetchError::KeyExpired { .. }) => {
            report.outcome = SyncOutcome::KeyExpired(e.to_string());
            return report;
        }
        Err(e) => {
            report.outcome = SyncOutcome::Failed(e.to_string());
            return report;
        }
    };
    report.uid = Some(uid.clone());
    let mut archive = store
        .load(game.key, &uid)
        .unwrap_or_else(|| Archive::new(game.key, &uid, lang.unwrap_or(DEFAULT_LANG)));
    let mut fetched = Vec::new();
    let mut stop: Option<SyncOutcome> = None;
    for banner in game.banners {
        let known = archive.max_id_for(game, banner.code);
        let code = banner.code;
        match fetch_banner(http, game, url, code, known, lang, &mut |page| {
            progress(code, page)
        }) {
            Ok(items) => {
                report.banners.push(BannerReport {
                    code,
                    added: items.len() as u32,
                    error: None,
                });
                fetched.extend(items);
            }
            Err(e @ FetchError::Api { .. }) => {
                log::warn!("gacha {} banner {code}: {e}", game.key);
                report.banners.push(BannerReport {
                    code,
                    added: 0,
                    error: Some(e.to_string()),
                });
            }
            Err(e @ FetchError::KeyExpired { .. }) => {
                stop = Some(SyncOutcome::KeyExpired(e.to_string()));
                break;
            }
            Err(e) => {
                stop = Some(SyncOutcome::Failed(e.to_string()));
                break;
            }
        }
    }
    let added = archive.merge(fetched);
    if let Some(l) = lang {
        archive.lang = l.to_string();
    }
    if added > 0
        && let Err(e) = store.save(&archive)
    {
        report.outcome = SyncOutcome::Failed(format!("cannot save history: {e}"));
        return report;
    }
    report.added = added as u32;
    report.outcome = match stop {
        Some(s) => s,
        None if !report.banners.is_empty() && report.banners.iter().all(|b| b.error.is_some()) => {
            SyncOutcome::Failed(report.banners[0].error.clone().unwrap_or_default())
        }
        None => SyncOutcome::Done,
    };
    report
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum GachaSyncState {
    Idle,
    /// No game folder found for this game.
    NoInstall,
    /// The folder the user picked has no game in it.
    BadDir,
    /// Folder found but no history page URL in the cache: open the page in the game.
    NoUrl,
    /// Waiting for the worker or asking for `page` of banner `code` (0, 0 before the first).
    Running {
        code: u32,
        page: u32,
    },
    Done {
        added: u32,
    },
    KeyExpired,
    NoRecords,
    Failed(String),
}

/// Everything the UI shows in the status row of one game.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GachaGameStatus {
    pub game: &'static str,
    pub install_dir: Option<PathBuf>,
    pub install_source: Option<InstallSource>,
    /// The folder the user chose, if any (it may not be the one in use when it is invalid).
    pub user_dir: Option<PathBuf>,
    pub state: GachaSyncState,
    /// Unix seconds of the last successful sync.
    pub last_ok: Option<u64>,
    pub last_error: Option<String>,
    /// Accounts that have stored history.
    pub uids: Vec<String>,
    /// The game is installed and has not been synced for [`STALE_SECS`] (or ever): show the
    /// "open the history page in the game" banner.
    pub reminder_due: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum GachaEvent {
    /// The whole status of a game; sent on every change, including each page while syncing.
    Status(GachaGameStatus),
    /// History was added: reload the archive of `uid`.
    Updated {
        game: &'static str,
        uid: String,
        added: u32,
    },
    /// Show a tray notification asking the user to open the history page in `game`.
    Reminder { game: &'static str },
}

type Sink = Arc<dyn Fn(GachaEvent) + Send + Sync>;

struct Shared {
    install_dir: Option<PathBuf>,
    install_source: Option<InstallSource>,
    state: GachaSyncState,
    in_flight: bool,
}

struct Inner {
    store: GachaStore,
    file: Mutex<StateFile>,
    shared: Mutex<HashMap<&'static str, Shared>>,
    sink: Sink,
    clock: Clock,
    cancel: AtomicBool,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

impl Inner {
    fn update_file(&self, f: impl FnOnce(&mut StateFile)) {
        let mut file = lock(&self.file);
        f(&mut file);
        if let Err(e) = self.store.save_state(&file) {
            log::warn!("cannot save gacha state: {e}");
        }
    }

    fn set_state(&self, key: &'static str, state: GachaSyncState) {
        if let Some(s) = lock(&self.shared).get_mut(key) {
            s.state = state;
        }
    }

    fn status(&self, game: &'static GachaGame) -> GachaGameStatus {
        let now = (self.clock)();
        let file = lock(&self.file).game(game.key);
        let (install_dir, install_source, state) = {
            let shared = lock(&self.shared);
            match shared.get(game.key) {
                Some(s) => (s.install_dir.clone(), s.install_source, s.state.clone()),
                None => (None, None, GachaSyncState::Idle),
            }
        };
        let stale = file
            .last_ok
            .is_none_or(|t| now.saturating_sub(t) > STALE_SECS);
        GachaGameStatus {
            game: game.key,
            reminder_due: install_dir.is_some() && stale,
            install_dir,
            install_source,
            user_dir: file.user_dir,
            state,
            last_ok: file.last_ok,
            last_error: file.last_error,
            uids: self.store.uids(game.key),
        }
    }

    fn emit_status(&self, game: &'static GachaGame) {
        (self.sink)(GachaEvent::Status(self.status(game)));
    }
}

enum Job {
    Sync {
        game: &'static GachaGame,
        url: GachaUrl,
    },
    Stop,
}

fn run_job(inner: &Inner, http: &dyn GachaHttp, game: &'static GachaGame, url: &GachaUrl) {
    let report = sync_once(
        http,
        &inner.store,
        game,
        url,
        Some(DEFAULT_LANG),
        &mut |code, page| {
            if inner.cancel.load(Ordering::Relaxed) {
                return false;
            }
            inner.set_state(game.key, GachaSyncState::Running { code, page });
            inner.emit_status(game);
            true
        },
    );
    let now = (inner.clock)();
    let hash = url.key_hash();
    let banner_errors: Vec<String> = report
        .banners
        .iter()
        .filter_map(|b| b.error.as_ref().map(|e| format!("banner {}: {e}", b.code)))
        .collect();
    let state = match &report.outcome {
        SyncOutcome::Done => GachaSyncState::Done {
            added: report.added,
        },
        SyncOutcome::NoRecords => GachaSyncState::NoRecords,
        SyncOutcome::KeyExpired(_) => GachaSyncState::KeyExpired,
        SyncOutcome::Failed(m) => GachaSyncState::Failed(m.clone()),
    };
    log::info!(
        "gacha {}: {:?}, {} new pull(s), {} banner error(s)",
        game.key,
        state,
        report.added,
        banner_errors.len()
    );
    inner.update_file(|f| {
        let g = f.game_mut(game.key);
        match &report.outcome {
            SyncOutcome::Done | SyncOutcome::NoRecords => {
                g.last_ok = Some(now);
                g.last_key_hash = Some(hash);
                g.last_error = (!banner_errors.is_empty()).then(|| banner_errors.join("; "));
            }
            // The server answered: this key is finished with. A new page visit brings a new one.
            SyncOutcome::KeyExpired(m) => {
                g.last_key_hash = Some(hash);
                g.last_error = Some(m.clone());
            }
            // Network trouble: the same key is worth another try later.
            SyncOutcome::Failed(m) => g.last_error = Some(m.clone()),
        }
    });
    {
        let mut shared = lock(&inner.shared);
        if let Some(s) = shared.get_mut(game.key) {
            s.in_flight = false;
            s.state = state;
        }
    }
    if let (true, Some(uid)) = (report.added > 0, report.uid.clone()) {
        (inner.sink)(GachaEvent::Updated {
            game: game.key,
            uid,
            added: report.added,
        });
    }
    inner.emit_status(game);
}

fn worker(inner: Arc<Inner>, http: Arc<dyn GachaHttp>, rx: Receiver<Job>) {
    while let Ok(job) = rx.recv() {
        match job {
            Job::Stop => break,
            Job::Sync { game, url } => run_job(&inner, &*http, game, &url),
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Mode {
    /// Sync only when the key is one that was not used yet, and not more often than every
    /// [`AUTO_RETRY_GAP_SECS`].
    Auto,
    /// Sync whenever a URL is found: the user asked, or the game just closed.
    Force,
}

struct Rt {
    game: &'static GachaGame,
    was_running: bool,
    running_dir: Option<PathBuf>,
    data2_mtime: Option<u64>,
    last_read: u64,
    last_dispatch: Option<u64>,
}

pub struct GachaHub {
    inner: Arc<Inner>,
    platform: Arc<dyn Platform>,
    jobs: Sender<Job>,
    rts: Vec<Rt>,
}

impl GachaHub {
    /// `data_dir` is the app data folder; history goes in its `gacha` subfolder. Starts the
    /// worker thread. Mock platforms seed fake history here.
    pub fn new(
        platform: Arc<dyn Platform>,
        data_dir: &std::path::Path,
        clock: Clock,
        sink: impl Fn(GachaEvent) + Send + Sync + 'static,
    ) -> GachaHub {
        let store = GachaStore::new(data_dir);
        let mut file = store.load_state();
        let now = clock();
        let mut seeded = false;
        for a in platform.gacha_mock_archives() {
            if store.uids(&a.game).contains(&a.uid) {
                continue;
            }
            match store.save(&a) {
                Ok(()) => {
                    seeded = true;
                    let g = file.game_mut(&a.game);
                    g.last_ok.get_or_insert(now.saturating_sub(3 * 3600));
                }
                Err(e) => log::warn!("gacha mock seed: {e}"),
            }
        }
        if seeded && let Err(e) = store.save_state(&file) {
            log::warn!("cannot save gacha state: {e}");
        }
        let shared = GAMES
            .iter()
            .map(|g| {
                (
                    g.key,
                    Shared {
                        install_dir: None,
                        install_source: None,
                        state: GachaSyncState::NoInstall,
                        in_flight: false,
                    },
                )
            })
            .collect();
        let inner = Arc::new(Inner {
            store,
            file: Mutex::new(file),
            shared: Mutex::new(shared),
            sink: Arc::new(sink),
            clock,
            cancel: AtomicBool::new(false),
        });
        let (tx, rx) = mpsc::channel();
        let http = platform.gacha_http();
        let worker_inner = inner.clone();
        let spawned = std::thread::Builder::new()
            .name("respawn-gacha".into())
            .spawn(move || worker(worker_inner, http, rx));
        if let Err(e) = spawned {
            log::error!("cannot start the gacha thread: {e}");
        }
        GachaHub {
            inner,
            platform,
            jobs: tx,
            rts: GAMES
                .iter()
                .map(|game| Rt {
                    game,
                    was_running: false,
                    running_dir: None,
                    data2_mtime: None,
                    last_read: 0,
                    last_dispatch: None,
                })
                .collect(),
        }
    }

    pub fn store(&self) -> &GachaStore {
        &self.inner.store
    }

    /// Status of every game, for a UI that just opened.
    pub fn statuses(&self) -> Vec<GachaGameStatus> {
        GAMES.iter().map(|g| self.inner.status(g)).collect()
    }

    fn index(&self, key: &str) -> Option<usize> {
        self.rts.iter().position(|r| r.game.key == key)
    }

    /// Looks for every game and syncs the ones whose key is new. Sends a status per game.
    pub fn refresh_all(&mut self, library: &[Game]) {
        for i in 0..self.rts.len() {
            self.refresh(i, library, Mode::Auto);
        }
    }

    /// "Sync now": find the folder and the URL again and sync, key new or not.
    pub fn sync_now(&mut self, key: &str, library: &[Game]) {
        match self.index(key) {
            Some(i) => self.refresh(i, library, Mode::Force),
            None => log::warn!("gacha: unknown game {key}"),
        }
    }

    /// The user picked a folder (`None` clears the choice).
    pub fn set_install_dir(&mut self, key: &str, dir: Option<PathBuf>, library: &[Game]) {
        let Some(i) = self.index(key) else {
            return log::warn!("gacha: unknown game {key}");
        };
        let game = self.rts[i].game;
        match dir {
            None => self.inner.update_file(|f| f.game_mut(key).user_dir = None),
            Some(d) => {
                if locate::resolve_install(&d, game).is_none() {
                    self.inner.set_state(game.key, GachaSyncState::BadDir);
                    self.inner.emit_status(game);
                    return;
                }
                self.inner
                    .update_file(|f| f.game_mut(key).user_dir = Some(d));
            }
        }
        self.refresh(i, library, Mode::Auto);
    }

    /// Called once per service poll with the process list that poll saw.
    pub fn poll(&mut self, now: u64, procs: &[ProcInfo], library: &[Game]) {
        for i in 0..self.rts.len() {
            let game = self.rts[i].game;
            let running_exe = procs.iter().find(|p| {
                p.exe
                    .file_name()
                    .is_some_and(|n| game.is_game_exe(&n.to_string_lossy()))
            });
            let running = running_exe.is_some();
            if let Some(p) = running_exe {
                self.rts[i].running_dir = p.exe.parent().map(std::path::Path::to_path_buf);
            }
            let exited = self.rts[i].was_running && !running;
            self.rts[i].was_running = running;
            if exited {
                self.refresh(i, library, Mode::Force);
                continue;
            }
            let install = lock(&self.inner.shared)
                .get(game.key)
                .and_then(|s| s.install_dir.clone());
            let Some(install) = install else {
                continue;
            };
            let newest = locate::newest_data2(&install, game).map(|(_, t)| t);
            let rt = &self.rts[i];
            if newest.is_some()
                && newest != rt.data2_mtime
                && now.saturating_sub(rt.last_read) >= MIN_READ_GAP_SECS
            {
                self.check_url(i, Mode::Auto);
            }
        }
        self.remind(now);
    }

    /// Stops the worker without waiting for a request in flight.
    pub fn shutdown(&self) {
        self.inner.cancel.store(true, Ordering::Relaxed);
        let _ = self.jobs.send(Job::Stop);
    }

    fn remind(&mut self, now: u64) {
        for rt in &self.rts {
            let key = rt.game.key;
            let st = self.inner.status(rt.game);
            let in_flight = lock(&self.inner.shared)
                .get(key)
                .is_some_and(|s| s.in_flight);
            if !st.reminder_due || in_flight {
                continue;
            }
            let last = lock(&self.inner.file).game(key).last_reminder;
            if last.is_some_and(|t| now.saturating_sub(t) < REMIND_EVERY_SECS) {
                continue;
            }
            self.inner
                .update_file(|f| f.game_mut(key).last_reminder = Some(now));
            (self.inner.sink)(GachaEvent::Reminder { game: key });
        }
    }

    fn library_dirs(&self, i: usize, library: &[Game]) -> Vec<PathBuf> {
        let game = self.rts[i].game;
        let mut out: Vec<PathBuf> = self.rts[i].running_dir.iter().cloned().collect();
        for g in library {
            let by_exe = g
                .exe
                .as_deref()
                .filter(|e| {
                    e.file_name()
                        .is_some_and(|n| game.is_game_exe(&n.to_string_lossy()))
                })
                .and_then(|e| e.parent());
            if let Some(dir) = by_exe {
                out.push(dir.to_path_buf());
            } else if let Some(dir) = &g.install_dir
                && dir.join(game.data_dir).is_dir()
            {
                out.push(dir.clone());
            }
        }
        out
    }

    /// Find the folder, then look at the URL.
    fn refresh(&mut self, i: usize, library: &[Game], mode: Mode) {
        let game = self.rts[i].game;
        let user_dir = lock(&self.inner.file).game(game.key).user_dir;
        let lib = self.library_dirs(i, library);
        let hints = self.platform.gacha_install_hints(game);
        let home = dirs::home_dir();
        let found = locate::discover(
            game,
            &Sources {
                user_dir: user_dir.as_deref(),
                library: &lib,
                hints: &hints,
                home: home.as_deref(),
            },
        );
        {
            let mut shared = lock(&self.inner.shared);
            if let Some(s) = shared.get_mut(game.key) {
                s.install_dir = found.as_ref().map(|(d, _)| d.clone());
                s.install_source = found.as_ref().map(|(_, src)| *src);
            }
        }
        let dir = found.map(|(d, _)| d);
        self.inner
            .update_file(|f| f.game_mut(game.key).install_dir = dir.clone());
        if dir.is_none() {
            self.rts[i].data2_mtime = None;
            let bad = user_dir.is_some();
            self.inner.set_state(
                game.key,
                if bad {
                    GachaSyncState::BadDir
                } else {
                    GachaSyncState::NoInstall
                },
            );
            self.inner.emit_status(game);
            return;
        }
        self.check_url(i, mode);
    }

    /// Read the newest cache file and sync if the mode says so.
    fn check_url(&mut self, i: usize, mode: Mode) {
        let game = self.rts[i].game;
        let now = (self.inner.clock)();
        let install = lock(&self.inner.shared)
            .get(game.key)
            .and_then(|s| s.install_dir.clone());
        let Some(install) = install else {
            return;
        };
        let newest = locate::newest_data2(&install, game);
        self.rts[i].data2_mtime = newest.as_ref().map(|(_, t)| *t);
        self.rts[i].last_read = now;
        let url = newest.as_ref().and_then(|(path, mtime)| {
            let mtime = *mtime;
            self.inner
                .update_file(|f| f.game_mut(game.key).last_mtime = Some(mtime));
            match locate::read_url(path, game) {
                Ok(url) => url,
                Err(e) => {
                    log::warn!("gacha {}: cannot read {}: {e}", game.key, path.display());
                    None
                }
            }
        });
        let Some(url) = url else {
            if !self.in_flight(game) {
                self.inner.set_state(game.key, GachaSyncState::NoUrl);
            }
            self.inner.emit_status(game);
            return;
        };
        let known = lock(&self.inner.file).game(game.key).last_key_hash;
        let wanted = mode == Mode::Force || known.as_deref() != Some(url.key_hash().as_str());
        let throttled = mode == Mode::Auto
            && self.rts[i]
                .last_dispatch
                .is_some_and(|t| now.saturating_sub(t) < AUTO_RETRY_GAP_SECS);
        if wanted && !throttled && !self.in_flight(game) {
            self.dispatch(i, url, now);
            return;
        }
        if !self.in_flight(game) {
            let mut shared = lock(&self.inner.shared);
            if let Some(s) = shared.get_mut(game.key)
                && matches!(
                    s.state,
                    GachaSyncState::NoUrl | GachaSyncState::NoInstall | GachaSyncState::BadDir
                )
            {
                s.state = GachaSyncState::Idle;
            }
        }
        self.inner.emit_status(game);
    }

    fn in_flight(&self, game: &GachaGame) -> bool {
        lock(&self.inner.shared)
            .get(game.key)
            .is_some_and(|s| s.in_flight)
    }

    fn dispatch(&mut self, i: usize, url: GachaUrl, now: u64) {
        let game = self.rts[i].game;
        {
            let mut shared = lock(&self.inner.shared);
            if let Some(s) = shared.get_mut(game.key) {
                s.in_flight = true;
                s.state = GachaSyncState::Running { code: 0, page: 0 };
            }
        }
        self.rts[i].last_dispatch = Some(now);
        self.inner.emit_status(game);
        if self.jobs.send(Job::Sync { game, url }).is_err() {
            if let Some(s) = lock(&self.inner.shared).get_mut(game.key) {
                s.in_flight = false;
            }
            self.inner.set_state(
                game.key,
                GachaSyncState::Failed("sync thread is not running".into()),
            );
            self.inner.emit_status(game);
        }
    }
}

impl Drop for GachaHub {
    fn drop(&mut self) {
        self.shutdown();
    }
}

/// Registry keys `respawn-win` should read for `game_key`: the game's own and HoYoPlay's.
pub fn registry_keys(game_key: &str) -> Vec<&'static str> {
    let mut keys: Vec<&'static str> = game_by_key(game_key)
        .map(|g| g.registry.to_vec())
        .unwrap_or_default();
    keys.extend_from_slice(HOYOPLAY_REGISTRY);
    keys
}

#[cfg(test)]
mod tests {
    use super::super::games::game_by_key;
    use super::*;
    use crate::gacha::testutil::{FakeServer, item};
    use crate::mock::MockPlatform;

    const URL: &str = "https://x.test/p?authkey=SECRETKEY&lang=vi-vn";

    fn url() -> GachaUrl {
        GachaUrl::parse(URL).unwrap()
    }

    fn items(code: u32, ids: std::ops::RangeInclusive<u64>) -> Vec<super::super::store::GachaItem> {
        ids.map(|i| item(i, code, 3)).collect()
    }

    fn run(server: &FakeServer, store: &GachaStore) -> SyncReport {
        let game = game_by_key("hk4e").unwrap();
        sync_once(server, store, game, &url(), Some("en-us"), &mut |_, _| true)
    }

    #[test]
    fn first_sync_then_incremental_sync() {
        let dir = tempfile::tempdir().unwrap();
        let store = GachaStore::new(dir.path());
        let server = FakeServer::new("812345678")
            .with(200, items(200, 1..=30))
            .with(301, items(301, 100..=150))
            .with(302, items(302, 200..=205));
        let r = run(&server, &store);
        assert_eq!(r.outcome, SyncOutcome::Done);
        assert_eq!(r.uid.as_deref(), Some("812345678"));
        assert_eq!(r.added, 30 + 51 + 6);
        let a = store.load("hk4e", "812345678").unwrap();
        assert_eq!(a.items.len(), 87);
        assert_eq!(a.timezone, 8);
        assert_eq!(a.lang, "en-us");
        assert!(a.items.windows(2).all(|w| w[0].id_num() < w[1].id_num()));

        // New pulls on 301 only: one request per banner plus the uid probe, nothing re-read.
        let mut more = items(301, 100..=150);
        more.extend(items(301, 151..=153));
        let server = FakeServer::new("812345678")
            .with(200, items(200, 1..=30))
            .with(301, more)
            .with(302, items(302, 200..=205));
        let r = run(&server, &store);
        assert_eq!(r.added, 3);
        assert_eq!(store.load("hk4e", "812345678").unwrap().items.len(), 90);
        // Syncing again changes nothing.
        let r = run(&server, &store);
        assert_eq!((r.added, r.outcome), (0, SyncOutcome::Done));
    }

    #[test]
    fn no_pulls_at_all_is_no_records_and_writes_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let store = GachaStore::new(dir.path());
        let r = run(&FakeServer::new("812345678"), &store);
        assert_eq!(r.outcome, SyncOutcome::NoRecords);
        assert!(store.uids("hk4e").is_empty());
    }

    #[test]
    fn key_expiring_midway_keeps_finished_banners_only() {
        let dir = tempfile::tempdir().unwrap();
        let store = GachaStore::new(dir.path());
        // Requests: 1 uid probe, 2 banner 100, 3 banner 200 (empty), 4 and 5 pages of 301.
        let server = FakeServer::new("812345678")
            .with(100, items(100, 1..=5))
            .with(301, items(301, 100..=140))
            .fail_on_request(
                5,
                r#"{"retcode":-101,"message":"authkey timeout","data":null}"#,
            );
        let r = run(&server, &store);
        assert!(
            matches!(r.outcome, SyncOutcome::KeyExpired(_)),
            "{:?}",
            r.outcome
        );
        let a = store.load("hk4e", "812345678").unwrap();
        // Banner 100 was complete; 301 was cut off on its second page: none of it is stored,
        // or the missing older pulls could never be filled in later.
        assert_eq!(a.items.len(), 5);
        assert!(a.items.iter().all(|i| i.gacha_type == 100));
        if let SyncOutcome::KeyExpired(m) = &r.outcome {
            assert!(!m.contains("SECRETKEY"));
        }
    }

    #[test]
    fn server_refusing_one_banner_skips_only_that_banner() {
        let dir = tempfile::tempdir().unwrap();
        let store = GachaStore::new(dir.path());
        let server = FakeServer::new("812345678")
            .with(100, items(100, 1..=3))
            .with(200, items(200, 10..=12))
            // Requests: 1 uid probe, 2 banner 100, 3 banner 200.
            .fail_on_request(3, r#"{"retcode":-1,"message":"param error","data":null}"#);
        let r = run(&server, &store);
        assert_eq!(r.outcome, SyncOutcome::Done);
        assert_eq!(r.banners.iter().filter(|b| b.error.is_some()).count(), 1);
        assert_eq!(r.added, 3);
        let a = store.load("hk4e", "812345678").unwrap();
        assert!(a.items.iter().all(|i| i.gacha_type == 100));
        // All banners refused is a failure, not a quiet success.
        let all_bad = FakeServer::new("812345678")
            .with(100, items(100, 1..=3))
            .fail_on_request(2, r#"{"retcode":-1,"message":"x","data":null}"#);
        let dir2 = tempfile::tempdir().unwrap();
        let r = run(&all_bad, &GachaStore::new(dir2.path()));
        assert!(r.banners.iter().any(|b| b.error.is_some()));
    }

    #[test]
    fn network_failure_is_failed_and_cancel_stops_cleanly() {
        let dir = tempfile::tempdir().unwrap();
        let store = GachaStore::new(dir.path());
        let r = run(&FakeServer::new("1").network_down(), &store);
        match r.outcome {
            SyncOutcome::Failed(m) => assert!(!m.contains("SECRETKEY") && m.contains("network")),
            other => panic!("{other:?}"),
        }
        let server = FakeServer::new("812345678").with(100, items(100, 1..=50));
        let game = game_by_key("hk4e").unwrap();
        let mut calls = 0;
        let r = sync_once(&server, &store, game, &url(), None, &mut |_, _| {
            calls += 1;
            calls < 2
        });
        assert_eq!(r.outcome, SyncOutcome::Failed("cancelled".into()));
        assert!(store.uids("hk4e").is_empty());
    }

    #[test]
    fn zzz_rerun_banners_are_queried_and_merged() {
        let dir = tempfile::tempdir().unwrap();
        let store = GachaStore::new(dir.path());
        let game = game_by_key("nap").unwrap();
        let server = FakeServer::new("1500000001")
            .with(2, items(2, 1..=3))
            .with(102, items(102, 10..=12));
        let r = sync_once(&server, &store, game, &url(), None, &mut |_, _| true);
        assert_eq!(r.added, 6);
        assert!(
            server
                .requests()
                .iter()
                .any(|u| u.contains("real_gacha_type=102"))
        );
    }

    // --- hub ---

    struct HubRig {
        hub: GachaHub,
        rx: Receiver<GachaEvent>,
        install: PathBuf,
        server: Arc<FakeServer>,
        now: Arc<std::sync::atomic::AtomicU64>,
        _dir: tempfile::TempDir,
    }

    fn write_cache(install: &std::path::Path, key: &str) {
        let game = game_by_key("hk4e").unwrap();
        let dir = install
            .join(game.data_dir)
            .join("webCaches/2.0/Cache/Cache_Data");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("data_2"),
            format!("\0https://gs.hoyoverse.com/genshin/event/e20190909gacha-v3/index.html?authkey={key}&lang=en#/log\0"),
        )
        .unwrap();
    }

    fn hub_rig(with_cache: bool) -> HubRig {
        let dir = tempfile::tempdir().unwrap();
        let game = game_by_key("hk4e").unwrap();
        let install = dir.path().join("Genshin Impact game");
        std::fs::create_dir_all(install.join(game.data_dir)).unwrap();
        if with_cache {
            write_cache(&install, "KEY1");
        }
        let server = Arc::new(
            FakeServer::new("812345678")
                .with(301, items(301, 1..=45))
                .with(200, items(200, 100..=110)),
        );
        let platform = Arc::new(
            MockPlatform::new()
                .with_data_dir(dir.path())
                .without_gacha_seed()
                .with_gacha_install("hk4e", install.clone())
                .with_gacha_http(server.clone()),
        );
        let now = Arc::new(std::sync::atomic::AtomicU64::new(1_000_000));
        let c = now.clone();
        let (tx, rx) = mpsc::channel();
        let tx = Mutex::new(tx);
        let hub = GachaHub::new(
            platform,
            dir.path(),
            Arc::new(move || c.load(Ordering::SeqCst)),
            move |e| {
                let _ = tx.lock().unwrap().send(e);
            },
        );
        HubRig {
            hub,
            rx,
            install,
            server,
            now,
            _dir: dir,
        }
    }

    impl HubRig {
        fn wait_for<T>(&self, mut f: impl FnMut(&GachaEvent) -> Option<T>) -> T {
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
            loop {
                let left = deadline.saturating_duration_since(std::time::Instant::now());
                match self.rx.recv_timeout(left) {
                    Ok(e) => {
                        if let Some(v) = f(&e) {
                            return v;
                        }
                    }
                    Err(_) => panic!("timed out waiting for a gacha event"),
                }
            }
        }

        fn wait_done(&self) -> GachaGameStatus {
            self.wait_for(|e| match e {
                GachaEvent::Status(s)
                    if s.game == "hk4e" && matches!(s.state, GachaSyncState::Done { .. }) =>
                {
                    Some(s.clone())
                }
                _ => None,
            })
        }

        fn drain(&self) -> Vec<GachaEvent> {
            std::thread::sleep(std::time::Duration::from_millis(50));
            self.rx.try_iter().collect()
        }
    }

    #[test]
    fn hub_syncs_a_new_key_once_and_stores_only_its_hash() {
        let mut rig = hub_rig(true);
        rig.hub.refresh_all(&[]);
        let status = rig.wait_done();
        assert_eq!(status.install_dir.as_deref(), Some(rig.install.as_path()));
        assert_eq!(status.install_source, Some(InstallSource::Registry));
        assert_eq!(status.uids, ["812345678"]);
        assert!(status.last_ok.is_some());
        assert!(!status.reminder_due);
        let a = rig.hub.store().load("hk4e", "812345678").unwrap();
        assert_eq!(a.items.len(), 56);
        // The state file has the hash, not the key.
        let text = std::fs::read_to_string(rig.hub.store().dir().join("state.json")).unwrap();
        assert!(!text.contains("KEY1"));
        assert!(text.contains("last_key_hash"));
        // Same key again (auto): nothing new is asked.
        let before = rig.server.request_count();
        rig.drain();
        rig.now.fetch_add(1000, Ordering::SeqCst);
        rig.hub.refresh_all(&[]);
        rig.drain();
        assert_eq!(rig.server.request_count(), before);
        // "Sync now" goes ahead with the same key.
        rig.hub.sync_now("hk4e", &[]);
        rig.wait_done();
        assert!(rig.server.request_count() > before);
        // No event carries the key.
        for e in rig.drain() {
            assert!(!format!("{e:?}").contains("KEY1"));
        }
    }

    #[test]
    fn hub_syncs_when_the_cache_file_changes_and_when_the_game_exits() {
        let mut rig = hub_rig(true);
        rig.hub.refresh_all(&[]);
        rig.wait_done();
        rig.drain();
        // The game writes a new key: mtime changes (force it into the future).
        write_cache(&rig.install, "KEY2");
        let game = game_by_key("hk4e").unwrap();
        let (file, _) = locate::newest_data2(&rig.install, game).unwrap();
        let later = std::time::SystemTime::now() + std::time::Duration::from_secs(60);
        std::fs::File::options()
            .write(true)
            .open(file)
            .unwrap()
            .set_modified(later)
            .unwrap();
        rig.now.fetch_add(1000, Ordering::SeqCst);
        let t = rig.now.load(Ordering::SeqCst);
        rig.hub.poll(t, &[], &[]);
        rig.wait_done();

        // Game exit: running then gone.
        rig.drain();
        let before = rig.server.request_count();
        let proc = ProcInfo {
            pid: 1,
            exe: rig.install.join("GenshinImpact.exe"),
        };
        rig.hub.poll(t + 1, &[proc], &[]);
        assert_eq!(
            rig.drain()
                .iter()
                .filter(|e| matches!(e, GachaEvent::Updated { .. }))
                .count(),
            0
        );
        assert_eq!(rig.server.request_count(), before);
        rig.now.fetch_add(1000, Ordering::SeqCst);
        rig.hub.poll(t + 2, &[], &[]);
        rig.wait_done();
        assert!(rig.server.request_count() > before);
    }

    #[test]
    fn hub_reports_missing_url_and_reminds_once_a_week() {
        let mut rig = hub_rig(false);
        rig.hub.refresh_all(&[]);
        let st = rig.wait_for(|e| match e {
            GachaEvent::Status(s) if s.game == "hk4e" && s.state == GachaSyncState::NoUrl => {
                Some(s.clone())
            }
            _ => None,
        });
        assert!(st.reminder_due);
        let t = rig.now.load(Ordering::SeqCst);
        rig.hub.poll(t, &[], &[]);
        let reminders = |evs: Vec<GachaEvent>| {
            evs.iter()
                .filter(|e| matches!(e, GachaEvent::Reminder { game: "hk4e" }))
                .count()
        };
        assert_eq!(reminders(rig.drain()), 1);
        rig.hub.poll(t + 3 * 86_400, &[], &[]);
        assert_eq!(reminders(rig.drain()), 0);
        rig.hub.poll(t + 8 * 86_400, &[], &[]);
        assert_eq!(reminders(rig.drain()), 1);
        // Games that are not installed never nag.
        let nap_reminders = rig.drain();
        assert!(
            !nap_reminders
                .iter()
                .any(|e| matches!(e, GachaEvent::Reminder { game: "nap" }))
        );
    }

    #[test]
    fn hub_user_dir_validation_and_clearing() {
        let mut rig = hub_rig(true);
        let bad = rig._dir.path().join("empty");
        std::fs::create_dir_all(&bad).unwrap();
        rig.hub.set_install_dir("hk4e", Some(bad), &[]);
        rig.wait_for(|e| match e {
            GachaEvent::Status(s) if s.state == GachaSyncState::BadDir => Some(()),
            _ => None,
        });
        // The bad choice was not stored.
        assert_eq!(rig.hub.statuses()[0].user_dir, None);
        rig.hub
            .set_install_dir("hk4e", Some(rig.install.clone()), &[]);
        let st = rig.wait_done();
        assert_eq!(st.install_source, Some(InstallSource::User));
        assert_eq!(st.user_dir.as_deref(), Some(rig.install.as_path()));
        rig.hub.set_install_dir("hk4e", None, &[]);
        rig.drain();
        assert_eq!(rig.hub.statuses()[0].user_dir, None);
    }
}
