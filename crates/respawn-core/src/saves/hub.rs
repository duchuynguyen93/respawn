//! What the service owns for save backups. It keeps the config, decides when to refresh the
//! manifest and when a stopped game is backed up (15 seconds after it stops), and runs the
//! slow work (download, YAML filter, zip, restore) on one worker thread so the service loop
//! never waits for the disk or the network. Jobs run in order; a manifest download in progress
//! delays a backup queued behind it.
//!
//! Files in `<data>/saves/`: `config.json`, `manifest.yaml` (the downloaded file, kept so a
//! game added later can be matched without downloading again), `manifest-subset.json` (the
//! games of the library, with the ETag).

use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File};
use std::io::{self, BufWriter, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use serde::Serialize;
use serde::de::DeserializeOwned;

use super::backup::{self, BackupKind, BackupOutcome, BackupRequest};
use super::manifest::{LibraryKey, MANIFEST_URL, Subset, filter_file};
use super::resolve::{SaveEnv, SaveScan, patterns_for, scan};
use super::restore::{RestoreRequest, restore};
use super::{
    AUTO_BACKUP_DELAY_SECS, BackupFileInfo, MANIFEST_MAX_AGE_SECS, ManifestState, ManifestStatus,
    SavesConfig, SavesError, SavesErrorKind, SavesEvent, SavesLocations, SavesStatus,
};
use crate::covers::safe_file_stem;
use crate::model::{Game, GameId};
use crate::platform::Platform;
use crate::service::Clock;

const CONFIG_FILE: &str = "config.json";
const RAW_FILE: &str = "manifest.yaml";
const SUBSET_FILE: &str = "manifest-subset.json";
/// After a failed download the next try waits this long.
const RETRY_SECS: u64 = 3600;
const MAX_DOWNLOAD_BYTES: u64 = 200 * 1024 * 1024;

pub enum Download {
    NotModified,
    Fetched { etag: Option<String> },
}

/// How long [`SavesHub::shutdown`] waits for the job that is running.
pub const SHUTDOWN_WAIT: Duration = Duration::from_secs(5);

/// Fetches the manifest. `etag` is the one of the copy the caller already has.
pub trait ManifestHttp: Send + Sync {
    /// Writes the body to `dest` (the caller renames it). Errors are text for the user.
    /// `cancel` is set when Respawn quits: stop between two chunks, remove `dest` and return an
    /// error.
    fn download(
        &self,
        url: &str,
        etag: Option<&str>,
        dest: &Path,
        cancel: &AtomicBool,
    ) -> Result<Download, String>;
}

pub struct UreqManifestHttp {
    agent: ureq::Agent,
}

impl UreqManifestHttp {
    pub fn new() -> UreqManifestHttp {
        let builder = ureq::Agent::config_builder()
            .timeout_connect(Some(Duration::from_secs(15)))
            .timeout_global(Some(Duration::from_secs(300)))
            .user_agent(concat!("Respawn/", env!("CARGO_PKG_VERSION")))
            .http_status_as_error(false);
        #[cfg(windows)]
        let builder = builder.tls_config(
            ureq::tls::TlsConfig::builder()
                .provider(ureq::tls::TlsProvider::NativeTls)
                .root_certs(ureq::tls::RootCerts::PlatformVerifier)
                .build(),
        );
        UreqManifestHttp {
            agent: builder.build().into(),
        }
    }
}

impl Default for UreqManifestHttp {
    fn default() -> Self {
        Self::new()
    }
}

impl ManifestHttp for UreqManifestHttp {
    fn download(
        &self,
        url: &str,
        etag: Option<&str>,
        dest: &Path,
        cancel: &AtomicBool,
    ) -> Result<Download, String> {
        let mut req = self.agent.get(url);
        if let Some(e) = etag {
            req = req.header("If-None-Match", e);
        }
        let mut resp = req.call().map_err(|e| e.to_string())?;
        match resp.status().as_u16() {
            304 => Ok(Download::NotModified),
            200 => {
                let etag = resp
                    .headers()
                    .get("etag")
                    .and_then(|v| v.to_str().ok())
                    .map(str::to_string);
                let mut body = resp
                    .body_mut()
                    .with_config()
                    .limit(MAX_DOWNLOAD_BYTES)
                    .reader();
                let mut out = BufWriter::new(File::create(dest).map_err(|e| e.to_string())?);
                let mut buf = vec![0u8; 64 * 1024];
                loop {
                    if cancel.load(Ordering::SeqCst) {
                        drop(out);
                        let _ = fs::remove_file(dest);
                        return Err("cancelled".into());
                    }
                    let n = body.read(&mut buf).map_err(|e| e.to_string())?;
                    if n == 0 {
                        break;
                    }
                    out.write_all(&buf[..n]).map_err(|e| e.to_string())?;
                }
                out.flush().map_err(|e| e.to_string())?;
                Ok(Download::Fetched { etag })
            }
            s => Err(format!("HTTP {s}")),
        }
    }
}

type Sink = Arc<dyn Fn(SavesEvent) + Send + Sync>;

struct Shared {
    config: SavesConfig,
    manifest: ManifestStatus,
    default_root: PathBuf,
}

fn lock(s: &Mutex<Shared>) -> MutexGuard<'_, Shared> {
    s.lock().unwrap_or_else(|p| p.into_inner())
}

fn status_of(s: &Shared) -> SavesStatus {
    SavesStatus {
        config: s.config.clone(),
        backup_root: s
            .config
            .backup_root
            .clone()
            .unwrap_or_else(|| s.default_root.clone()),
        manifest: s.manifest.clone(),
    }
}

fn read_json<T: DeserializeOwned>(path: &Path) -> Option<T> {
    let text = fs::read_to_string(path).ok()?;
    match serde_json::from_str(&text) {
        Ok(v) => Some(v),
        Err(e) => {
            log::warn!("saves: {} is corrupt ({e}); ignored", path.display());
            let _ = fs::rename(path, path.with_extension("json.bak"));
            None
        }
    }
}

fn write_json<T: Serialize>(path: &Path, value: &T) -> io::Result<()> {
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir)?;
    }
    let tmp = path.with_extension("json.tmp");
    fs::write(
        &tmp,
        serde_json::to_vec_pretty(value).map_err(io::Error::other)?,
    )?;
    fs::rename(&tmp, path)
}

/// Everything a job needs from the service thread, copied at the time it is queued.
struct Ctx {
    config: SavesConfig,
    env: SaveEnv,
    /// `<backup root>`.
    root: PathBuf,
    offset: i64,
    now: u64,
    games: Vec<Game>,
}

enum Job {
    Load(Vec<Game>),
    Update {
        games: Vec<Game>,
        now: u64,
    },
    Scan {
        game: Game,
        ctx: Ctx,
    },
    Backup {
        game: Game,
        ctx: Ctx,
        auto: bool,
    },
    Restore {
        game: Game,
        backup: PathBuf,
        ctx: Ctx,
    },
    Inspect {
        game: Game,
        backup: PathBuf,
        ctx: Ctx,
    },
    Shutdown,
}

pub struct SavesHub {
    platform: Arc<dyn Platform>,
    clock: Clock,
    dir: PathBuf,
    shared: Arc<Mutex<Shared>>,
    sink: Sink,
    tx: Sender<Job>,
    join: Option<JoinHandle<()>>,
    /// Ids of the games running now, shared with the worker so a restore queued behind other
    /// work still sees a game that started in the meantime.
    running: Arc<Mutex<BTreeSet<GameId>>>,
    steam_root: Option<PathBuf>,
    /// Set by `shutdown`: queued jobs are skipped and a manifest download stops.
    cancel: Arc<AtomicBool>,
    /// A restore is writing files; `shutdown` waits for it however long it takes.
    restoring: Arc<AtomicBool>,
    /// Games waiting for their backup: `(game, unix time it is due)`.
    pending: BTreeMap<GameId, u64>,
    retry_at: u64,
}

impl SavesHub {
    pub fn new(
        platform: Arc<dyn Platform>,
        data_dir: &Path,
        clock: Clock,
        games: &[Game],
        sink: impl Fn(SavesEvent) + Send + Sync + 'static,
    ) -> SavesHub {
        let dir = data_dir.join("saves");
        let config: SavesConfig = read_json(&dir.join(CONFIG_FILE)).unwrap_or_default();
        let shared = Arc::new(Mutex::new(Shared {
            config: config.sanitized(),
            manifest: ManifestStatus {
                state: ManifestState::Unknown,
                fetched_at: None,
                matched_games: 0,
                entries: 0,
                error: None,
            },
            default_root: platform.saves_default_root(),
        }));
        let sink: Sink = Arc::new(sink);
        let (tx, rx) = mpsc::channel();
        let running = Arc::new(Mutex::new(BTreeSet::new()));
        let cancel = Arc::new(AtomicBool::new(false));
        let restoring = Arc::new(AtomicBool::new(false));
        let worker = Worker {
            cancel: cancel.clone(),
            restoring: restoring.clone(),
            running: running.clone(),
            http: platform.saves_http(),
            dir: dir.clone(),
            shared: shared.clone(),
            sink: sink.clone(),
            subset: None,
        };
        let join = thread::Builder::new()
            .name("respawn-saves".into())
            .spawn(move || worker.run(rx))
            .ok();
        let hub = SavesHub {
            platform,
            clock,
            dir,
            shared,
            sink,
            tx,
            join,
            running,
            steam_root: None,
            cancel,
            restoring,
            pending: BTreeMap::new(),
            retry_at: 0,
        };
        let _ = hub.tx.send(Job::Load(games.to_vec()));
        hub
    }

    /// The Steam folder the user chose in Settings, if any (else the platform finds it).
    pub fn set_steam_root(&mut self, root: Option<PathBuf>) {
        self.steam_root = root;
    }

    /// Sends the first `Status`; call once the service runs.
    pub fn announce(&self) {
        self.emit(SavesEvent::Status(self.status()));
    }

    pub fn status(&self) -> SavesStatus {
        status_of(&lock(&self.shared))
    }

    fn emit(&self, ev: SavesEvent) {
        (self.sink)(ev);
    }

    fn error(&self, game: Option<&GameId>, kind: SavesErrorKind, message: impl Into<String>) {
        self.emit(SavesEvent::Error {
            game: game.cloned(),
            kind,
            message: message.into(),
        });
    }

    fn ctx(&self, games: &[Game]) -> Ctx {
        let mut env = self.platform.saves_env();
        if let Some(s) = self.steam_root.clone().filter(|p| p.is_dir()) {
            env.steam_root = Some(s);
        }
        let config = lock(&self.shared).config.clone();
        let root = config
            .backup_root
            .clone()
            .unwrap_or_else(|| self.platform.saves_default_root());
        Ctx {
            config,
            env,
            root,
            offset: self.platform.utc_offset_secs(),
            now: (self.clock)(),
            games: games.to_vec(),
        }
    }

    /// A game the commands can work on: the feature is on, the game is known and not switched off.
    fn target(&self, id: &GameId, games: &[Game], need_enabled: bool) -> Option<Game> {
        let Some(game) = games.iter().find(|g| &g.id == id) else {
            self.error(Some(id), SavesErrorKind::UnknownGame, id.as_str());
            return None;
        };
        let cfg = lock(&self.shared).config.clone();
        if need_enabled && !cfg.game_enabled(id) {
            self.error(
                Some(id),
                SavesErrorKind::Disabled,
                "save backup is off for this game",
            );
            return None;
        }
        Some(game.clone())
    }

    pub fn set_config(&mut self, config: SavesConfig, games: &[Game]) {
        let config = config.sanitized();
        if let Err(e) = write_json(&self.dir.join(CONFIG_FILE), &config) {
            self.error(
                None,
                SavesErrorKind::Io,
                format!("cannot save the config: {e}"),
            );
        }
        {
            let mut s = lock(&self.shared);
            s.config = config.clone();
        }
        self.pending.retain(|g, _| config.game_enabled(g));
        let _ = games;
        self.emit(SavesEvent::Status(self.status()));
    }

    /// Download the manifest now (the Settings button), whatever its age.
    pub fn update_manifest(&mut self, games: &[Game]) {
        if !lock(&self.shared).config.enabled {
            return self.error(None, SavesErrorKind::Disabled, "save backup is off");
        }
        self.queue_update(games);
    }

    fn queue_update(&mut self, games: &[Game]) {
        {
            let mut s = lock(&self.shared);
            if s.manifest.state == ManifestState::Updating {
                return;
            }
            s.manifest.state = ManifestState::Updating;
        }
        self.emit(SavesEvent::Status(self.status()));
        let _ = self.tx.send(Job::Update {
            games: games.to_vec(),
            now: (self.clock)(),
        });
    }

    /// Save locations and backups of a game, for its detail panel.
    pub fn refresh(&mut self, id: &GameId, games: &[Game]) {
        let (enabled, game_on) = {
            let s = lock(&self.shared);
            (s.config.enabled, s.config.game_enabled(id))
        };
        if !enabled {
            return self.emit(SavesEvent::Status(self.status()));
        }
        let Some(game) = games.iter().find(|g| &g.id == id) else {
            return self.error(Some(id), SavesErrorKind::UnknownGame, id.as_str());
        };
        // A switched-off game still lists what it has; only the backups stop.
        let _ = game_on;
        let _ = self.tx.send(Job::Scan {
            game: game.clone(),
            ctx: self.ctx(games),
        });
    }

    pub fn backup_now(&mut self, id: &GameId, games: &[Game]) {
        if let Some(game) = self.target(id, games, true) {
            let _ = self.tx.send(Job::Backup {
                game,
                ctx: self.ctx(games),
                auto: false,
            });
        }
    }

    pub fn restore(&mut self, id: &GameId, backup: PathBuf, games: &[Game]) {
        let Some(game) = self.target(id, games, false) else {
            return;
        };
        if !lock(&self.shared).config.enabled {
            return self.error(Some(id), SavesErrorKind::Disabled, "save backup is off");
        }
        if self.running.lock().is_ok_and(|r| r.contains(id)) {
            return self.error(
                Some(id),
                SavesErrorKind::GameRunning,
                "close the game before restoring",
            );
        }
        let _ = self.tx.send(Job::Restore {
            game,
            backup,
            ctx: self.ctx(games),
        });
    }

    pub fn inspect(&mut self, id: &GameId, backup: PathBuf, games: &[Game]) {
        if let Some(game) = self.target(id, games, false) {
            let _ = self.tx.send(Job::Inspect {
                game,
                backup,
                ctx: self.ctx(games),
            });
        }
    }

    /// A game stopped: back it up in [`AUTO_BACKUP_DELAY_SECS`].
    pub fn on_stopped(&mut self, id: &GameId, now: u64) {
        if lock(&self.shared).config.game_enabled(id) {
            self.pending
                .insert(id.clone(), now + AUTO_BACKUP_DELAY_SECS);
        }
    }

    /// Called on every service poll.
    pub fn poll(&mut self, now: u64, running: &[GameId], games: &[Game]) {
        if let Ok(mut r) = self.running.lock() {
            *r = running.iter().cloned().collect();
        }
        let due: Vec<GameId> = self
            .pending
            .iter()
            .filter(|(_, at)| **at <= now)
            .map(|(g, _)| g.clone())
            .collect();
        for id in due {
            self.pending.remove(&id);
            // Started again: its own stop will schedule the backup.
            if running.contains(&id) {
                continue;
            }
            let Some(game) = games.iter().find(|g| g.id == id) else {
                continue;
            };
            if lock(&self.shared).config.game_enabled(&id) {
                let _ = self.tx.send(Job::Backup {
                    game: game.clone(),
                    ctx: self.ctx(games),
                    auto: true,
                });
            }
        }
        let wanted = {
            let s = lock(&self.shared);
            s.config.enabled
                && now >= self.retry_at
                && match s.manifest.state {
                    ManifestState::Missing => true,
                    ManifestState::Ready => s
                        .manifest
                        .fetched_at
                        .is_none_or(|t| now.saturating_sub(t) >= MANIFEST_MAX_AGE_SECS),
                    ManifestState::Unknown | ManifestState::Updating => false,
                }
        };
        if wanted {
            // A failure puts the state back to Missing/Ready; wait before asking again.
            self.retry_at = now + RETRY_SECS;
            self.queue_update(games);
        }
    }

    /// Drops the queued jobs, stops a manifest download and waits up to [`SHUTDOWN_WAIT`] for the
    /// job that runs; after that the worker thread is left behind (the process is ending). A
    /// restore in progress is always waited for: it must not stop half way.
    pub fn shutdown(&mut self) {
        self.cancel.store(true, Ordering::SeqCst);
        let _ = self.tx.send(Job::Shutdown);
        let Some(j) = self.join.take() else {
            return;
        };
        let started = Instant::now();
        loop {
            if j.is_finished() {
                let _ = j.join();
                return;
            }
            if started.elapsed() >= SHUTDOWN_WAIT && !self.restoring.load(Ordering::SeqCst) {
                log::warn!("saves: the worker is still busy; left running");
                return;
            }
            thread::sleep(Duration::from_millis(10));
        }
    }
}

impl Drop for SavesHub {
    fn drop(&mut self) {
        self.shutdown();
    }
}

struct Worker {
    cancel: Arc<AtomicBool>,
    restoring: Arc<AtomicBool>,
    running: Arc<Mutex<BTreeSet<GameId>>>,
    http: Arc<dyn ManifestHttp>,
    dir: PathBuf,
    shared: Arc<Mutex<Shared>>,
    sink: Sink,
    subset: Option<Subset>,
}

impl Worker {
    fn run(mut self, rx: Receiver<Job>) {
        while let Ok(job) = rx.recv() {
            if self.cancel.load(Ordering::SeqCst) {
                break;
            }
            match job {
                Job::Shutdown => break,
                Job::Load(games) => self.load(&games),
                Job::Update { games, now } => self.update(&games, now),
                Job::Scan { game, ctx } => self.scan_game(&game, &ctx),
                Job::Backup { game, ctx, auto } => self.backup_game(&game, &ctx, auto),
                Job::Restore { game, backup, ctx } => self.restore_game(&game, &backup, &ctx),
                Job::Inspect { game, backup, ctx } => self.inspect(&game, &backup, &ctx),
            }
        }
    }

    fn emit(&self, ev: SavesEvent) {
        (self.sink)(ev);
    }

    fn emit_status(&self) {
        let st = status_of(&lock(&self.shared));
        self.emit(SavesEvent::Status(st));
    }

    fn error(&self, game: Option<&Game>, kind: SavesErrorKind, message: impl Into<String>) {
        self.emit(SavesEvent::Error {
            game: game.map(|g| g.id.clone()),
            kind,
            message: message.into(),
        });
    }

    fn set_manifest(&self, state: ManifestState, games: &[Game], error: Option<String>) {
        let mut s = lock(&self.shared);
        s.manifest = ManifestStatus {
            state,
            fetched_at: self
                .subset
                .as_ref()
                .map(|x| x.fetched_at)
                .filter(|t| *t > 0),
            matched_games: self.subset.as_ref().map_or(0, |x| x.matched(games)),
            entries: self.subset.as_ref().map_or(0, |x| x.entries.len()),
            error,
        };
    }

    fn load(&mut self, games: &[Game]) {
        self.subset = read_json::<Subset>(&self.dir.join(SUBSET_FILE))
            .filter(|s| s.version == super::manifest::SUBSET_VERSION);
        let state = if self.subset.is_some() {
            ManifestState::Ready
        } else {
            ManifestState::Missing
        };
        self.set_manifest(state, games, None);
        self.emit_status();
    }

    /// Filters the file on disk for `games`, keeping the ETag and date of the last check.
    fn refilter(
        &mut self,
        games: &[Game],
        etag: Option<String>,
        fetched_at: u64,
    ) -> Result<(), String> {
        let keys: Vec<LibraryKey> = games.iter().map(LibraryKey::of).collect();
        let mut subset = filter_file(&self.dir.join(RAW_FILE), &keys).map_err(|e| e.to_string())?;
        subset.etag = etag;
        subset.fetched_at = fetched_at;
        write_json(&self.dir.join(SUBSET_FILE), &subset).map_err(|e| e.to_string())?;
        self.subset = Some(subset);
        Ok(())
    }

    fn update(&mut self, games: &[Game], now: u64) {
        let result = self.download_and_filter(games, now);
        let (state, error) = match result {
            Ok(()) => (ManifestState::Ready, None),
            Err(e) => {
                let state = if self.subset.is_some() {
                    ManifestState::Ready
                } else {
                    ManifestState::Missing
                };
                self.error(None, SavesErrorKind::Manifest, e.clone());
                (state, Some(e))
            }
        };
        self.set_manifest(state, games, error);
        self.emit_status();
    }

    fn download_and_filter(&mut self, games: &[Game], now: u64) -> Result<(), String> {
        fs::create_dir_all(&self.dir).map_err(|e| e.to_string())?;
        let raw = self.dir.join(RAW_FILE);
        let part = self.dir.join(format!("{RAW_FILE}.part"));
        // The ETag is only good while the file it belongs to is still there.
        let etag = self
            .subset
            .as_ref()
            .and_then(|s| s.etag.clone())
            .filter(|_| raw.is_file());
        let got = self
            .http
            .download(MANIFEST_URL, etag.as_deref(), &part, &self.cancel);
        match got {
            Err(e) => {
                let _ = fs::remove_file(&part);
                Err(format!("manifest download failed: {e}"))
            }
            Ok(Download::NotModified) => {
                let _ = fs::remove_file(&part);
                let complete = self
                    .subset
                    .as_ref()
                    .is_some_and(|s| games.iter().all(|g| s.knows(&g.id)));
                if complete {
                    if let Some(s) = self.subset.as_mut() {
                        s.fetched_at = now;
                        write_json(&self.dir.join(SUBSET_FILE), s).map_err(|e| e.to_string())?;
                    }
                    Ok(())
                } else {
                    self.refilter(games, etag, now)
                }
            }
            Ok(Download::Fetched { etag }) => {
                // Check that it is a manifest before it replaces the good copy.
                filter_file(&part, &[]).map_err(|e| {
                    let _ = fs::remove_file(&part);
                    e.to_string()
                })?;
                fs::rename(&part, &raw).map_err(|e| e.to_string())?;
                self.refilter(games, etag, now)
            }
        }
    }

    /// A game added to the library after the last filter pass: match it from the file on disk.
    fn ensure_known(&mut self, game: &Game, games: &[Game]) {
        let Some(s) = &self.subset else {
            return;
        };
        if s.knows(&game.id) || !self.dir.join(RAW_FILE).is_file() {
            return;
        }
        let (etag, at) = (s.etag.clone(), s.fetched_at);
        match self.refilter(games, etag, at) {
            Ok(()) => {
                self.set_manifest(ManifestState::Ready, games, None);
                self.emit_status();
            }
            Err(e) => log::warn!("saves: cannot filter the manifest again: {e}"),
        }
    }

    fn resolve(&mut self, game: &Game, ctx: &Ctx) -> (bool, Vec<String>, SaveScan) {
        self.resolve_with(game, ctx, ctx.config.include_config)
    }

    fn resolve_with(
        &mut self,
        game: &Game,
        ctx: &Ctx,
        include_config: bool,
    ) -> (bool, Vec<String>, SaveScan) {
        self.ensure_known(game, &ctx.games);
        let entries = self
            .subset
            .as_ref()
            .map(|s| s.entries_for(game))
            .unwrap_or_default();
        let known = !entries.is_empty() || ctx.config.extra_paths.contains_key(game.id.as_str());
        let config = SavesConfig {
            include_config,
            ..ctx.config.clone()
        };
        let patterns = patterns_for(game, &entries, &config, &ctx.env);
        let sc = scan(&patterns, game.install_dir.as_deref());
        (known, patterns, sc)
    }

    fn game_dir(ctx: &Ctx, game: &Game) -> PathBuf {
        ctx.root.join(safe_file_stem(game.id.as_str()))
    }

    fn send_backups(&self, game: &Game, ctx: &Ctx) {
        self.emit(SavesEvent::Backups {
            game: game.id.clone(),
            backups: backup::list(&Self::game_dir(ctx, game)),
        });
    }

    fn scan_game(&mut self, game: &Game, ctx: &Ctx) {
        self.send_locations(game, ctx);
        self.send_backups(game, ctx);
    }

    fn backup_game(&mut self, game: &Game, ctx: &Ctx, auto: bool) {
        let (_, _, sc) = self.resolve(game, ctx);
        let dir = Self::game_dir(ctx, game);
        let res = backup::backup(&BackupRequest {
            game_id: game.id.as_str(),
            title: &game.title,
            scan: &sc,
            dir: &dir,
            now: ctx.now,
            utc_offset: ctx.offset,
            keep: ctx.config.keep as usize,
            kind: BackupKind::Auto,
            force: false,
        });
        match res {
            Ok(outcome) => {
                if matches!(outcome, BackupOutcome::TooLarge) {
                    self.error(Some(game), SavesErrorKind::TooLarge, sc.warnings.join("; "));
                }
                self.emit(SavesEvent::BackupDone {
                    game: game.id.clone(),
                    outcome,
                    auto,
                });
            }
            Err(e) => self.error(Some(game), SavesErrorKind::Io, e.to_string()),
        }
        self.send_backups(game, ctx);
        // The panel shows "0 save files found" from this, also after an automatic backup.
        self.send_locations(game, ctx);
    }

    fn restore_game(&mut self, game: &Game, zip: &Path, ctx: &Ctx) {
        self.restoring.store(true, Ordering::SeqCst);
        self.restore_inner(game, zip, ctx);
        self.restoring.store(false, Ordering::SeqCst);
    }

    fn restore_inner(&mut self, game: &Game, zip: &Path, ctx: &Ctx) {
        // `include_config` is forced on: a backup made while it was on must stay restorable
        // after the user turns it off (the paths are checked against the game's save paths).
        let (_, patterns, _) = self.resolve_with(game, ctx, true);
        let dir = Self::game_dir(ctx, game);
        let res = restore(&RestoreRequest {
            game_id: game.id.as_str(),
            title: &game.title,
            zip,
            dir: &dir,
            patterns: &patterns,
            install_dir: game.install_dir.as_deref(),
            game_running: self.running.lock().is_ok_and(|r| r.contains(&game.id)),
            now: ctx.now,
            utc_offset: ctx.offset,
            keep: ctx.config.keep as usize,
        });
        match res {
            Ok(report) => self.emit(SavesEvent::RestoreDone {
                game: game.id.clone(),
                report,
            }),
            Err(e) => {
                let kind = match &e {
                    SavesError::GameRunning => SavesErrorKind::GameRunning,
                    SavesError::Unsafe(_) => SavesErrorKind::Unsafe,
                    SavesError::TooLarge => SavesErrorKind::TooLarge,
                    _ => SavesErrorKind::Io,
                };
                self.error(Some(game), kind, e.to_string());
            }
        }
        self.send_backups(game, ctx);
        self.send_locations(game, ctx);
    }

    fn send_locations(&mut self, game: &Game, ctx: &Ctx) {
        let (known, patterns, sc) = self.resolve(game, ctx);
        self.emit(SavesEvent::Locations(SavesLocations {
            game: game.id.clone(),
            known,
            files: sc.files.len() as u32,
            bytes: sc.total_bytes,
            folders: sc.roots,
            patterns,
            warnings: sc.warnings,
            over_limit: sc.over_limit,
        }));
    }

    fn inspect(&mut self, game: &Game, zip: &Path, ctx: &Ctx) {
        let dir = Self::game_dir(ctx, game);
        if zip.parent() != Some(dir.as_path()) {
            return self.error(Some(game), SavesErrorKind::Unsafe, "not this game's backup");
        }
        match backup::read_manifest(zip) {
            Ok(m) => self.emit(SavesEvent::BackupContents {
                game: game.id.clone(),
                backup: zip.to_path_buf(),
                files: m
                    .files
                    .into_iter()
                    .map(|f| BackupFileInfo {
                        path: PathBuf::from(f.path),
                        size: f.size,
                        mtime: f.mtime,
                    })
                    .collect(),
            }),
            Err(e) => self.error(Some(game), SavesErrorKind::Io, e.to_string()),
        }
    }
}
