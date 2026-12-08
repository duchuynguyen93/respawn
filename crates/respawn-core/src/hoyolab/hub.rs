//! What the service owns for HoYoLAB: it keeps the cookie, decides when to ask for notes and
//! when to check in (with [`schedule`]), and runs the requests on its own worker thread so the
//! service loop never waits for the network. At most one note request and one check-in per
//! game run at a time.
//!
//! The cookie lives in memory here and, through the platform's [`SecretStore`], on disk
//! (DPAPI on Windows). Events never carry it. A job remembers the sign-in it started under
//! (`generation`): if the user signs out or pastes another cookie meanwhile, its result is
//! dropped.

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex, MutexGuard};

use super::checkin::{CheckInResult, run_check_in};
use super::client::{ErrorClass, HoyoError, HoyoHttp, Role, Variant, fetch_note, fetch_roles};
use super::cookie::{Cookie, mask};
use super::games::{GAMES, game_by_key};
use super::notes::Note;
use super::schedule::{
    self, NotePlan, NoticeKind, NotifyState, checkin_due, checkin_retry_at, day_string, evaluate,
    server_day,
};
use super::secret::{Secret, SecretStore};
use super::store::{CheckInRecord, GameConfig, HoyolabStore, ROLES_KEY, StateFile};
use crate::gacha::client::SplitMix;
use crate::platform::Platform;
use crate::service::Clock;
use crate::watch::ProcInfo;

/// Why an [`HoyolabEvent::Error`] was sent; the UI picks the hint to show.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ErrorKind {
    /// What the user pasted is not a usable cookie.
    BadCookie,
    /// HoYoLAB rejected the cookie: expired or wrong.
    CookieRejected,
    RateLimited,
    /// Real-time notes are off: switch them on in the Battle Chronicle (HoYoLAB app or site).
    NotesNotPublic,
    NotesDenied,
    Network,
    /// Anything else the server said.
    Api,
    /// The cookie or the state file could not be saved.
    Storage,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Notice {
    pub game: &'static str,
    pub kind: NoticeKind,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HoyolabGameStatus {
    pub game: &'static str,
    /// The account used (the highest level one).
    pub role: Option<Role>,
    pub config: GameConfig,
    /// The request variant that worked last.
    pub variant: Option<Variant>,
    pub note: Option<Note>,
    /// The last result that settled a server day, as `(YYYY-MM-DD, result)`.
    pub checkin: Option<(String, CheckInResult)>,
    /// `checkin` is from today (server day).
    pub checkin_today: bool,
    pub next_note_at: Option<u64>,
    /// Paused until this time (rate limit, notes off, bad cookie).
    pub blocked_until: Option<u64>,
    pub note_busy: bool,
    pub checkin_busy: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HoyolabStatus {
    pub signed_in: bool,
    /// The cookie's user id with the middle hidden.
    pub masked_uid: Option<String>,
    /// The cookie is kept across restarts.
    pub persistent: bool,
    /// Looking up the accounts.
    pub signing_in: bool,
    pub games: Vec<HoyolabGameStatus>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum HoyolabEvent {
    /// The whole state; sent on every change.
    Status(HoyolabStatus),
    /// The accounts of a game (empty: none on this HoYoLAB account).
    Account {
        game: &'static str,
        roles: Vec<Role>,
    },
    Note(Note),
    CheckIn {
        game: &'static str,
        result: CheckInResult,
    },
    Error {
        game: Option<&'static str>,
        kind: ErrorKind,
        /// Already redacted.
        message: String,
    },
    /// Show a tray notification (`TrayCommand::Notify`).
    Notice(Notice),
}

type Sink = Arc<dyn Fn(HoyolabEvent) + Send + Sync>;

struct GameRt {
    roles: Vec<Role>,
    note: Option<Note>,
    plan: NotePlan,
    notify: NotifyState,
    checkin_retry: Option<u64>,
    checkin_failures: u32,
    note_busy: bool,
    checkin_busy: bool,
}

impl GameRt {
    fn new(now: u64) -> GameRt {
        GameRt {
            roles: Vec::new(),
            note: None,
            plan: NotePlan::new(now),
            notify: NotifyState::default(),
            checkin_retry: None,
            checkin_failures: 0,
            note_busy: false,
            checkin_busy: false,
        }
    }
}

struct Shared {
    cookie: Option<Cookie>,
    games: BTreeMap<&'static str, GameRt>,
    file: StateFile,
    login_busy: bool,
    /// Bumped by every sign-in and sign-out.
    generation: u64,
    cookie_notice_sent: bool,
}

struct Inner {
    store: HoyolabStore,
    secrets: Arc<dyn SecretStore>,
    shared: Mutex<Shared>,
    sink: Sink,
    clock: Clock,
    offset_secs: i64,
    rng: Mutex<SplitMix>,
    cancel: AtomicBool,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

impl Inner {
    fn with<R>(&self, f: impl FnOnce(&mut Shared) -> R) -> R {
        f(&mut lock(&self.shared))
    }

    fn emit(&self, e: HoyolabEvent) {
        (self.sink)(e);
    }

    fn error(&self, game: Option<&'static str>, kind: ErrorKind, message: String) {
        log::warn!("hoyolab {}: {kind:?}: {message}", game.unwrap_or("-"));
        self.emit(HoyolabEvent::Error {
            game,
            kind,
            message,
        });
    }

    fn save_file(&self, s: &Shared) {
        if let Err(e) = self.store.save(&s.file) {
            log::warn!("cannot save hoyolab state: {e}");
        }
    }

    fn status(&self) -> HoyolabStatus {
        let now = (self.clock)();
        let s = lock(&self.shared);
        HoyolabStatus {
            signed_in: s.cookie.is_some(),
            masked_uid: s.cookie.as_ref().and_then(Cookie::uid).map(mask),
            persistent: self.secrets.persistent(),
            signing_in: s.login_busy,
            games: GAMES
                .iter()
                .map(|g| {
                    let rt = &s.games[g.key];
                    let record = s.file.checkin.get(g.key);
                    HoyolabGameStatus {
                        game: g.key,
                        role: rt.roles.first().cloned(),
                        config: s.file.config(g.key),
                        variant: s.file.variants.get(g.key).copied(),
                        note: rt.note.clone(),
                        checkin: record.map(|r| (r.date.clone(), r.result.clone())),
                        checkin_today: record.is_some_and(|r| r.day == server_day(now)),
                        next_note_at: (s.cookie.is_some() && !rt.roles.is_empty())
                            .then(|| rt.plan.next_at()),
                        blocked_until: rt.plan.blocked_until().filter(|t| *t > now),
                        note_busy: rt.note_busy,
                        checkin_busy: rt.checkin_busy,
                    }
                })
                .collect(),
        }
    }

    fn emit_status(&self) {
        self.emit(HoyolabEvent::Status(self.status()));
    }

    fn jitter(&self) -> i64 {
        let n = lock(&self.rng).range(0, 2 * schedule::NOTE_JITTER_SECS as u64);
        n as i64 - schedule::NOTE_JITTER_SECS
    }

    /// The cookie, if `generation` is still the current sign-in.
    fn cookie_for(&self, generation: u64) -> Option<Cookie> {
        self.with(|s| {
            (s.generation == generation)
                .then(|| s.cookie.clone())
                .flatten()
        })
    }

    fn cookie_rejected(&self, generation: u64) {
        let first = self.with(|s| {
            let first = s.generation == generation && !s.cookie_notice_sent;
            if first {
                s.cookie_notice_sent = true;
            }
            first
        });
        if first {
            self.emit(HoyolabEvent::Notice(Notice {
                game: "",
                kind: NoticeKind::CookieExpired,
            }));
        }
    }
}

fn error_kind(e: &HoyoError) -> ErrorKind {
    match e.class() {
        ErrorClass::CookieInvalid => ErrorKind::CookieRejected,
        ErrorClass::RateLimited => ErrorKind::RateLimited,
        ErrorClass::NotesNotPublic => ErrorKind::NotesNotPublic,
        ErrorClass::NotesDenied => ErrorKind::NotesDenied,
        ErrorClass::Network => ErrorKind::Network,
        _ => ErrorKind::Api,
    }
}

enum Job {
    Login {
        generation: u64,
    },
    Note {
        game: &'static str,
        generation: u64,
    },
    CheckIn {
        game: &'static str,
        generation: u64,
        manual: bool,
    },
    Stop,
}

fn run_login(inner: &Inner, http: &dyn HoyoHttp, generation: u64) {
    let Some(cookie) = inner.cookie_for(generation) else {
        return;
    };
    let mut prefer = inner.with(|s| s.file.variants.get(ROLES_KEY).copied());
    let mut found: Vec<&'static str> = Vec::new();
    for game in GAMES {
        if inner.cancel.load(Ordering::Relaxed) {
            return;
        }
        let now = (inner.clock)();
        let result = {
            let mut rng = SplitMix::seeded(lock(&inner.rng).next_u64());
            fetch_roles(http, game, &cookie, prefer, now, &mut rng)
        };
        match result {
            Ok((roles, variant)) => {
                prefer = Some(variant);
                let applied = inner.with(|s| {
                    if s.generation != generation {
                        return false;
                    }
                    if s.file.variants.insert(ROLES_KEY.into(), variant) != Some(variant) {
                        inner.save_file(s);
                    }
                    if let Some(rt) = s.games.get_mut(game.key) {
                        rt.roles = roles.clone();
                        rt.plan.force(now);
                    }
                    true
                });
                if !applied {
                    return;
                }
                if !roles.is_empty() {
                    found.push(game.key);
                }
                inner.emit(HoyolabEvent::Account {
                    game: game.key,
                    roles,
                });
            }
            Err(e) => {
                let rejected = e.class() == ErrorClass::CookieInvalid;
                inner.error(Some(game.key), error_kind(&e), e.to_string());
                if rejected {
                    inner.cookie_rejected(generation);
                    break;
                }
                if matches!(e.class(), ErrorClass::Network | ErrorClass::RateLimited) {
                    break;
                }
            }
        }
    }
    // The notes of the accounts found are asked for right here; mark them so a poll in between
    // does not queue the same request again.
    inner.with(|s| {
        if s.generation == generation {
            s.login_busy = false;
            for key in &found {
                if let Some(rt) = s.games.get_mut(key) {
                    rt.note_busy = true;
                }
            }
        }
    });
    inner.emit_status();
    for key in found {
        run_note(inner, http, key, generation);
    }
}

fn run_note(inner: &Inner, http: &dyn HoyoHttp, key: &'static str, generation: u64) {
    let Some(game) = game_by_key(key) else {
        return;
    };
    let ctx = inner.with(|s| {
        if s.generation != generation {
            return None;
        }
        let cookie = s.cookie.clone()?;
        let rt = s.games.get_mut(key)?;
        let role = rt.roles.first().cloned()?;
        rt.note_busy = true;
        Some((cookie, role, s.file.variants.get(key).copied()))
    });
    let Some((cookie, role, prefer)) = ctx else {
        // Not signed in, or no account: nothing to ask. The flag may have been set by poll.
        inner.with(|s| {
            if s.generation == generation
                && let Some(rt) = s.games.get_mut(key)
            {
                rt.note_busy = false;
            }
        });
        return;
    };
    let now = (inner.clock)();
    let result = {
        let mut rng = SplitMix::seeded(lock(&inner.rng).next_u64());
        fetch_note(http, game, &role, &cookie, prefer, now, &mut rng)
    };
    match result {
        Ok((note, variant)) => {
            let jitter = inner.jitter();
            let notices = inner.with(|s| {
                if s.generation != generation {
                    return None;
                }
                let cfg = s.file.config(key).notify_config(game);
                if s.file.variants.insert(key.into(), variant) != Some(variant) {
                    inner.save_file(s);
                }
                let rt = s.games.get_mut(key)?;
                rt.plan.after_ok(now, jitter);
                rt.note = Some(note.clone());
                rt.note_busy = false;
                Some(evaluate(
                    &mut rt.notify,
                    &note,
                    &cfg,
                    now,
                    inner.offset_secs,
                ))
            });
            if let Some(notices) = notices {
                inner.emit(HoyolabEvent::Note(note));
                for kind in notices {
                    inner.emit(HoyolabEvent::Notice(Notice { game: key, kind }));
                }
            }
        }
        Err(e) => {
            let class = e.class();
            inner.with(|s| {
                if s.generation != generation {
                    return;
                }
                if let Some(rt) = s.games.get_mut(key) {
                    match class {
                        ErrorClass::RateLimited
                        | ErrorClass::NotesNotPublic
                        | ErrorClass::NotesDenied
                        | ErrorClass::CookieInvalid => rt.plan.after_blocked(now),
                        _ => rt.plan.after_error(now),
                    }
                    rt.note_busy = false;
                }
            });
            inner.error(Some(key), error_kind(&e), e.to_string());
            if class == ErrorClass::CookieInvalid {
                inner.cookie_rejected(generation);
            }
        }
    }
    inner.with(|s| {
        if s.generation == generation
            && let Some(rt) = s.games.get_mut(key)
        {
            rt.note_busy = false;
        }
    });
    inner.emit_status();
}

fn run_checkin(
    inner: &Inner,
    http: &dyn HoyoHttp,
    key: &'static str,
    generation: u64,
    manual: bool,
) {
    let Some(game) = game_by_key(key) else {
        return;
    };
    let Some(cookie) = inner.cookie_for(generation) else {
        return;
    };
    inner.emit_status();
    let result = run_check_in(http, game, &cookie);
    let now = (inner.clock)();
    let current = inner.with(|s| {
        if s.generation != generation {
            return false;
        }
        if result.settles_the_day() {
            let day = server_day(now);
            s.file.checkin.insert(
                key.into(),
                CheckInRecord {
                    day,
                    date: day_string(day),
                    result: result.clone(),
                },
            );
            inner.save_file(s);
        }
        if let Some(rt) = s.games.get_mut(key) {
            if result.settles_the_day() {
                rt.checkin_failures = 0;
                rt.checkin_retry = None;
            } else {
                rt.checkin_failures += 1;
                rt.checkin_retry = Some(checkin_retry_at(now, rt.checkin_failures));
            }
            rt.checkin_busy = false;
        }
        true
    });
    if current {
        log::info!("hoyolab {key}: check-in {}", describe(&result));
        inner.emit(HoyolabEvent::CheckIn {
            game: key,
            result: result.clone(),
        });
        if !manual {
            let kind = match &result {
                CheckInResult::Done { total_days } => Some(NoticeKind::CheckInDone {
                    total_days: *total_days,
                }),
                CheckInResult::NeedsVerification => Some(NoticeKind::CheckInNeedsVerification),
                _ => None,
            };
            if let Some(kind) = kind {
                inner.emit(HoyolabEvent::Notice(Notice { game: key, kind }));
            }
        }
        if result == CheckInResult::CookieExpired {
            inner.cookie_rejected(generation);
        }
    }
    inner.emit_status();
}

/// For the log: the variant name only, no text from the server.
fn describe(r: &CheckInResult) -> &'static str {
    match r {
        CheckInResult::Done { .. } => "done",
        CheckInResult::AlreadyDone => "already done",
        CheckInResult::NeedsVerification => "needs verification",
        CheckInResult::CookieExpired => "cookie rejected",
        CheckInResult::Failed(_) => "failed",
    }
}

fn worker(inner: Arc<Inner>, http: Arc<dyn HoyoHttp>, rx: Receiver<Job>) {
    while let Ok(job) = rx.recv() {
        if inner.cancel.load(Ordering::Relaxed) {
            break;
        }
        match job {
            Job::Stop => break,
            Job::Login { generation } => run_login(&inner, &*http, generation),
            Job::Note { game, generation } => run_note(&inner, &*http, game, generation),
            Job::CheckIn {
                game,
                generation,
                manual,
            } => {
                run_checkin(&inner, &*http, game, generation, manual);
            }
        }
    }
}

pub struct HoyolabHub {
    inner: Arc<Inner>,
    jobs: Sender<Job>,
    was_running: BTreeMap<&'static str, bool>,
}

impl HoyolabHub {
    /// State in `data_dir/hoyolab-state.json`; the cookie from the platform's secret store. A
    /// stored cookie is looked up (accounts, then notes) at once, on the worker thread.
    pub fn new(
        platform: Arc<dyn Platform>,
        data_dir: &Path,
        clock: Clock,
        sink: impl Fn(HoyolabEvent) + Send + Sync + 'static,
    ) -> HoyolabHub {
        let store = HoyolabStore::new(data_dir);
        let secrets = platform.hoyolab_secrets();
        let now = clock();
        let cookie = match secrets.load() {
            Ok(Some(secret)) => match Cookie::parse(secret.expose()) {
                Ok(c) => Some(c),
                Err(e) => {
                    log::warn!("stored HoYoLAB cookie is unusable: {e}");
                    None
                }
            },
            Ok(None) => None,
            Err(e) => {
                log::warn!("cannot read the stored HoYoLAB cookie: {e}");
                None
            }
        };
        let signed_in = cookie.is_some();
        let inner = Arc::new(Inner {
            store,
            secrets,
            shared: Mutex::new(Shared {
                cookie,
                games: GAMES.iter().map(|g| (g.key, GameRt::new(now))).collect(),
                file: HoyolabStore::new(data_dir).load(),
                login_busy: signed_in,
                generation: 1,
                cookie_notice_sent: false,
            }),
            sink: Arc::new(sink),
            clock,
            offset_secs: platform.utc_offset_secs(),
            rng: Mutex::new(SplitMix::from_time()),
            cancel: AtomicBool::new(false),
        });
        let (tx, rx) = mpsc::channel();
        let http = platform.hoyolab_http();
        let worker_inner = inner.clone();
        let spawned = std::thread::Builder::new()
            .name("respawn-hoyolab".into())
            .spawn(move || worker(worker_inner, http, rx));
        if let Err(e) = spawned {
            log::error!("cannot start the hoyolab thread: {e}");
        }
        if signed_in {
            let _ = tx.send(Job::Login { generation: 1 });
        }
        inner.emit_status();
        HoyolabHub {
            inner,
            jobs: tx,
            was_running: GAMES.iter().map(|g| (g.key, false)).collect(),
        }
    }

    pub fn status(&self) -> HoyolabStatus {
        self.inner.status()
    }

    /// The page the user opens to check in by hand.
    pub fn checkin_page(&self, key: &str) -> Option<&'static str> {
        game_by_key(key).map(|g| g.checkin_page)
    }

    /// The user pasted a cookie: keep it, look up the accounts, then the notes.
    pub fn set_cookie(&mut self, secret: &Secret) {
        let cookie = match Cookie::parse(secret.expose()) {
            Ok(c) => c,
            Err(e) => {
                self.inner.error(None, ErrorKind::BadCookie, e.to_string());
                return;
            }
        };
        // Only the keys that are used go to disk, not whatever else the user pasted.
        if let Err(e) = self.inner.secrets.save(&Secret::new(cookie.header())) {
            self.inner.error(
                None,
                ErrorKind::Storage,
                format!("cannot keep the cookie: {e}"),
            );
        }
        let now = (self.inner.clock)();
        let generation = self.inner.with(|s| {
            s.generation += 1;
            s.cookie = Some(cookie);
            s.login_busy = true;
            s.cookie_notice_sent = false;
            for rt in s.games.values_mut() {
                *rt = GameRt::new(now);
            }
            s.generation
        });
        self.inner.emit_status();
        self.send(Job::Login { generation });
    }

    /// Forgets the cookie, the accounts and the notes. Settings and check-in results stay.
    pub fn sign_out(&mut self) {
        if let Err(e) = self.inner.secrets.clear() {
            self.inner.error(
                None,
                ErrorKind::Storage,
                format!("cannot remove the cookie: {e}"),
            );
        }
        let now = (self.inner.clock)();
        self.inner.with(|s| {
            s.generation += 1;
            s.cookie = None;
            s.login_busy = false;
            for rt in s.games.values_mut() {
                *rt = GameRt::new(now);
            }
        });
        self.inner.emit_status();
    }

    /// The page opened (`force` false) or the user pressed refresh (`force` true): ask for the
    /// notes now. Without accounts yet, look them up first. A pause for a rate limit holds
    /// unless `force`.
    pub fn refresh(&mut self, force: bool) {
        let now = (self.inner.clock)();
        let plan = self.inner.with(|s| {
            s.cookie.as_ref()?;
            if s.login_busy {
                return None;
            }
            let any_roles = s.games.values().any(|rt| !rt.roles.is_empty());
            if !any_roles {
                s.login_busy = true;
                return Some((s.generation, true));
            }
            for rt in s.games.values_mut() {
                if force {
                    rt.plan.force(now);
                } else {
                    rt.plan.poke(now);
                }
            }
            Some((s.generation, false))
        });
        self.inner.emit_status();
        match plan {
            Some((generation, true)) => self.send(Job::Login { generation }),
            Some((_, false)) => self.dispatch(now),
            None => {}
        }
    }

    /// "Check in now" for one game, whatever the automatic setting says.
    pub fn check_in(&mut self, key: &str) {
        let Some(game) = game_by_key(key) else {
            return log::warn!("hoyolab: unknown game {key}");
        };
        let job = self.inner.with(|s| {
            s.cookie.as_ref()?;
            let generation = s.generation;
            let rt = s.games.get_mut(game.key)?;
            if rt.checkin_busy {
                return None;
            }
            rt.checkin_busy = true;
            Some(Job::CheckIn {
                game: game.key,
                generation,
                manual: true,
            })
        });
        if let Some(job) = job {
            self.send(job);
        }
        self.inner.emit_status();
    }

    pub fn set_config(&mut self, key: &str, config: GameConfig) {
        let Some(game) = game_by_key(key) else {
            return log::warn!("hoyolab: unknown game {key}");
        };
        self.inner.with(|s| {
            s.file
                .config
                .insert(game.key.into(), config.sanitized(game));
            self.inner.save_file(s);
        });
        self.inner.emit_status();
    }

    /// Called once per service poll with the process list that poll saw: starts the notes and
    /// check-ins that are due.
    pub fn poll(&mut self, now: u64, procs: &[ProcInfo]) {
        for game in GAMES {
            let running = crate::gacha::game_by_key(game.key).is_some_and(|g| {
                procs.iter().any(|p| {
                    p.exe
                        .file_name()
                        .is_some_and(|n| g.is_game_exe(&n.to_string_lossy()))
                })
            });
            let was = self.was_running.insert(game.key, running).unwrap_or(false);
            if was && !running {
                self.inner.with(|s| {
                    if let Some(rt) = s.games.get_mut(game.key) {
                        rt.plan.game_exited(now);
                    }
                });
            }
        }
        self.dispatch(now);
    }

    /// Queues what is due at `now`.
    fn dispatch(&mut self, now: u64) {
        let jobs: Vec<Job> = self.inner.with(|s| {
            let mut jobs = Vec::new();
            if s.cookie.is_none() || s.login_busy {
                return jobs;
            }
            let generation = s.generation;
            for game in GAMES {
                let auto = s.file.config(game.key).auto_checkin;
                let settled = s.file.checkin.get(game.key).map(|r| r.day);
                let Some(rt) = s.games.get_mut(game.key) else {
                    continue;
                };
                if !rt.roles.is_empty() && !rt.note_busy && rt.plan.due(now) {
                    rt.note_busy = true;
                    jobs.push(Job::Note {
                        game: game.key,
                        generation,
                    });
                }
                if auto && !rt.checkin_busy && checkin_due(now, game.key, settled, rt.checkin_retry)
                {
                    rt.checkin_busy = true;
                    jobs.push(Job::CheckIn {
                        game: game.key,
                        generation,
                        manual: false,
                    });
                }
            }
            jobs
        });
        for job in jobs {
            self.send(job);
        }
    }

    fn send(&self, job: Job) {
        let (note, checkin) = match &job {
            Job::Note { game, .. } => (Some(*game), None),
            Job::CheckIn { game, .. } => (None, Some(*game)),
            _ => (None, None),
        };
        if self.jobs.send(job).is_err() {
            // The worker is gone: do not leave the game marked busy forever.
            self.inner.with(|s| {
                s.login_busy = false;
                for (key, rt) in &mut s.games {
                    if note == Some(*key) {
                        rt.note_busy = false;
                    }
                    if checkin == Some(*key) {
                        rt.checkin_busy = false;
                    }
                }
            });
        }
    }

    /// Stops the worker without waiting for a request in flight.
    pub fn shutdown(&self) {
        self.inner.cancel.store(true, Ordering::Relaxed);
        let _ = self.jobs.send(Job::Stop);
    }
}

impl Drop for HoyolabHub {
    fn drop(&mut self) {
        self.shutdown();
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::AtomicU64;
    use std::sync::mpsc::Receiver;
    use std::time::Duration;

    use super::super::client::testutil::{Fake, ok};
    use super::super::client::{HoyoRequest, Method};
    use super::super::mock::{MockHoyoHttp, mock_cookie};
    use super::super::secret::MemorySecretStore;
    use super::*;
    use crate::mock::MockPlatform;
    use crate::model::Launch;

    const T0: u64 = 1_700_000_000;

    struct Rig {
        hub: HoyolabHub,
        rx: Receiver<HoyolabEvent>,
        clock: Arc<AtomicU64>,
        dir: tempfile::TempDir,
    }

    fn rig(platform: MockPlatform) -> Rig {
        let dir = tempfile::tempdir().unwrap();
        let clock = Arc::new(AtomicU64::new(T0));
        let c = clock.clone();
        let (tx, rx) = mpsc::channel();
        let tx = Mutex::new(tx);
        let hub = HoyolabHub::new(
            Arc::new(platform.with_data_dir(dir.path())),
            dir.path(),
            Arc::new(move || c.load(Ordering::Relaxed)),
            move |e| {
                let _ = lock(&tx).send(e);
            },
        );
        Rig {
            hub,
            rx,
            clock,
            dir,
        }
    }

    /// Collects events until `done` says so (or 5 s pass), returns all seen.
    fn collect_until(
        rx: &Receiver<HoyolabEvent>,
        done: impl Fn(&[HoyolabEvent]) -> bool,
    ) -> Vec<HoyolabEvent> {
        let mut seen = Vec::new();
        while !done(&seen) {
            match rx.recv_timeout(Duration::from_secs(5)) {
                Ok(e) => seen.push(e),
                Err(_) => panic!("timed out; saw {seen:#?}"),
            }
        }
        seen
    }

    fn count(seen: &[HoyolabEvent], f: impl Fn(&HoyolabEvent) -> bool) -> usize {
        seen.iter().filter(|e| f(e)).count()
    }

    fn quiet(rx: &Receiver<HoyolabEvent>) -> Vec<HoyolabEvent> {
        let mut out = Vec::new();
        while let Ok(e) = rx.recv_timeout(Duration::from_millis(300)) {
            out.push(e);
        }
        out
    }

    fn is_note(e: &HoyolabEvent) -> bool {
        matches!(e, HoyolabEvent::Note(_))
    }

    #[test]
    fn stored_cookie_signs_in_and_fetches_every_game() {
        let r = rig(MockPlatform::new());
        let seen = collect_until(&r.rx, |s| count(s, is_note) == 3);
        assert_eq!(
            count(
                &seen,
                |e| matches!(e, HoyolabEvent::Account { roles, .. } if roles.len() == 1)
            ),
            3
        );
        let st = r.hub.status();
        assert!(st.signed_in && !st.persistent);
        assert_eq!(st.masked_uid.as_deref(), Some("10••••01"));
        for g in &st.games {
            assert!(g.role.is_some() && g.note.is_some(), "{}", g.game);
            assert_eq!(g.variant, Some(Variant::Starward));
            // The next poll is a normal 15 minutes (+-60 s) away.
            let next = g.next_note_at.unwrap();
            assert!((T0 + 840..=T0 + 960).contains(&next), "{next}");
        }
        // The state file remembers the variant that worked.
        let file = HoyolabStore::new(r.dir.path()).load();
        assert_eq!(file.variants["hk4e"], Variant::Starward);
        assert_eq!(file.variants[ROLES_KEY], Variant::Starward);
    }

    #[test]
    fn no_event_ever_shows_the_cookie() {
        let r = rig(MockPlatform::new());
        let mut seen = collect_until(&r.rx, |s| count(s, is_note) == 3);
        seen.extend(quiet(&r.rx));
        let text = format!("{seen:?}");
        for secret in ["mock-ltoken", "mock-mid", "ltoken_v2"] {
            assert!(!text.contains(secret), "{secret}");
        }
        assert!(!format!("{:?}", mock_cookie()).contains("mock-ltoken"));
    }

    #[test]
    fn signed_out_start_then_paste_then_sign_out() {
        let mut r = rig(MockPlatform::new().without_hoyolab_seed());
        let first = collect_until(&r.rx, |s| !s.is_empty());
        assert!(matches!(&first[0], HoyolabEvent::Status(s) if !s.signed_in));
        // Not a cookie: an error, nothing else.
        r.hub.set_cookie(&Secret::new("hello"));
        let seen = collect_until(&r.rx, |s| !s.is_empty());
        assert!(matches!(
            seen[0],
            HoyolabEvent::Error {
                kind: ErrorKind::BadCookie,
                game: None,
                ..
            }
        ));
        assert!(quiet(&r.rx).is_empty());
        // A cookie with extra keys: only the needed ones are stored.
        r.hub.set_cookie(&Secret::new(
            "junk=1; ltoken_v2=LT; ltuid_v2=42; ltmid_v2=M",
        ));
        let seen = collect_until(&r.rx, |s| count(s, is_note) == 3);
        assert!(
            seen.iter()
                .any(|e| matches!(e, HoyolabEvent::Status(s) if s.signed_in))
        );
        r.hub.sign_out();
        let after = quiet(&r.rx);
        let st = match after.iter().rev().find_map(|e| match e {
            HoyolabEvent::Status(s) => Some(s.clone()),
            _ => None,
        }) {
            Some(s) => s,
            None => panic!("no status after sign out"),
        };
        assert!(
            !st.signed_in
                && st
                    .games
                    .iter()
                    .all(|g| g.role.is_none() && g.note.is_none())
        );
    }

    #[test]
    fn pasted_cookie_is_stored_filtered() {
        let store = Arc::new(MemorySecretStore::new());
        struct P(MockPlatform, Arc<MemorySecretStore>);
        // Only the secret store of the platform matters here.
        impl Platform for P {
            fn name(&self) -> &'static str {
                "t"
            }
            fn scan(&self, s: &crate::store::Settings) -> Vec<crate::scan::ScanOutcome> {
                self.0.scan(s)
            }
            fn launch(&self, l: &Launch) -> Result<(), crate::platform::PlatformError> {
                self.0.launch(l)
            }
            fn processes(&self) -> Vec<ProcInfo> {
                Vec::new()
            }
            fn audio(&self) -> Box<dyn crate::audio::AudioBackend> {
                self.0.audio()
            }
            fn hoyolab_http(&self) -> Arc<dyn HoyoHttp> {
                Arc::new(MockHoyoHttp::new())
            }
            fn hoyolab_secrets(&self) -> Arc<dyn SecretStore> {
                self.1.clone()
            }
            fn data_dir(&self) -> std::path::PathBuf {
                self.0.data_dir()
            }
        }
        let dir = tempfile::tempdir().unwrap();
        let (tx, rx) = mpsc::channel();
        let tx = Mutex::new(tx);
        let mut hub = HoyolabHub::new(
            Arc::new(P(
                MockPlatform::new().with_data_dir(dir.path()),
                store.clone(),
            )),
            dir.path(),
            Arc::new(|| T0),
            move |e| {
                let _ = lock(&tx).send(e);
            },
        );
        hub.set_cookie(&Secret::new("Cookie: junk=1; ltoken_v2=LT; ltuid_v2=42"));
        collect_until(&rx, |s| count(s, is_note) == 3);
        assert_eq!(
            store.load().unwrap().unwrap().expose(),
            "ltoken_v2=LT; ltuid_v2=42"
        );
        hub.sign_out();
        assert_eq!(store.load().unwrap(), None);
    }

    #[test]
    fn manual_check_in_runs_once_and_is_remembered() {
        let mut r = rig(MockPlatform::new());
        collect_until(&r.rx, |s| count(s, is_note) == 3);
        r.hub.check_in("hk4e");
        let seen = collect_until(&r.rx, |s| {
            s.iter().any(|e| matches!(e, HoyolabEvent::CheckIn { .. }))
        });
        assert!(seen.iter().any(|e| matches!(
            e,
            HoyolabEvent::CheckIn {
                game: "hk4e",
                result: CheckInResult::Done { .. }
            }
        )));
        // A manual check-in does not raise a tray notice.
        assert!(
            !quiet(&r.rx)
                .iter()
                .any(|e| matches!(e, HoyolabEvent::Notice(_)))
        );
        let st = r.hub.status();
        let g = st.games.iter().find(|g| g.game == "hk4e").unwrap();
        assert!(g.checkin_today && matches!(g.checkin, Some((_, CheckInResult::Done { .. }))));
        assert!(
            HoyolabStore::new(r.dir.path())
                .load()
                .checkin
                .contains_key("hk4e")
        );
        r.hub.check_in("hk4e");
        let seen = collect_until(&r.rx, |s| {
            s.iter().any(|e| matches!(e, HoyolabEvent::CheckIn { .. }))
        });
        assert!(seen.iter().any(|e| matches!(
            e,
            HoyolabEvent::CheckIn {
                result: CheckInResult::AlreadyDone,
                ..
            }
        )));
    }

    #[test]
    fn automatic_check_in_is_off_by_default_and_waits_for_the_hour() {
        let mut r = rig(MockPlatform::new());
        collect_until(&r.rx, |s| count(s, is_note) == 3);
        let day = schedule::server_day(T0);
        let ready = schedule::checkin_ready_at(day, "hk4e");
        // Default config: even long past the ready time nothing is signed.
        r.clock.store(ready + 10, Ordering::Relaxed);
        r.hub.poll(ready + 10, &[]);
        assert!(
            !quiet(&r.rx)
                .iter()
                .any(|e| matches!(e, HoyolabEvent::CheckIn { .. }))
        );
        // Switched on: due games sign (hk4e is open in the mock) and say so through a notice.
        r.hub.set_config(
            "hk4e",
            GameConfig {
                auto_checkin: true,
                ..GameConfig::default()
            },
        );
        r.hub.poll(ready + 10, &[]);
        let seen = collect_until(&r.rx, |s| {
            count(s, |e| matches!(e, HoyolabEvent::CheckIn { .. })) == 1
        });
        assert!(seen.iter().any(|e| matches!(
            e,
            HoyolabEvent::CheckIn {
                game: "hk4e",
                result: CheckInResult::Done { .. }
            }
        )));
        let rest = quiet(&r.rx);
        assert!(rest.iter().any(|e| matches!(
            e,
            HoyolabEvent::Notice(Notice {
                game: "hk4e",
                kind: NoticeKind::CheckInDone { .. }
            })
        )));
        // Settled for today: another poll does nothing.
        r.hub.poll(ready + 20, &[]);
        assert!(
            !quiet(&r.rx)
                .iter()
                .any(|e| matches!(e, HoyolabEvent::CheckIn { .. }))
        );
        // Tomorrow it is due again.
        let tomorrow = schedule::checkin_ready_at(day + 1, "hk4e") + 1;
        r.hub.poll(tomorrow, &[]);
        collect_until(&r.rx, |s| {
            s.iter().any(|e| matches!(e, HoyolabEvent::CheckIn { .. }))
        });
    }

    #[test]
    fn captcha_is_reported_not_solved_and_not_retried_the_same_day() {
        let posts = Arc::new(AtomicU64::new(0));
        let p = posts.clone();
        let fake = Arc::new(Fake::new(move |req: &HoyoRequest| {
            if req.url.contains("getUserGameRoles") {
                return ok(r#"{"retcode":0,"data":{"list":[]}}"#);
            }
            match req.method {
                Method::Get => ok(r#"{"retcode":0,"data":{"is_sign":false,"total_sign_day":1}}"#),
                Method::Post => {
                    p.fetch_add(1, Ordering::Relaxed);
                    ok(
                        r#"{"retcode":0,"data":{"risk_code":5001,"gt":"g","challenge":"c","success":1}}"#,
                    )
                }
            }
        }));
        let mut r = rig(MockPlatform::new().with_hoyolab_http(fake));
        collect_until(&r.rx, |s| {
            count(s, |e| matches!(e, HoyolabEvent::Account { .. })) == 3
        });
        let ready = schedule::checkin_ready_at(schedule::server_day(T0), "hkrpg") + 5;
        r.hub.set_config(
            "hkrpg",
            GameConfig {
                auto_checkin: true,
                ..GameConfig::default()
            },
        );
        r.hub.poll(ready, &[]);
        let seen = collect_until(&r.rx, |s| {
            s.iter().any(|e| matches!(e, HoyolabEvent::CheckIn { .. }))
        });
        assert!(seen.iter().any(|e| matches!(
            e,
            HoyolabEvent::CheckIn {
                result: CheckInResult::NeedsVerification,
                ..
            }
        )));
        assert!(quiet(&r.rx).iter().any(|e| matches!(
            e,
            HoyolabEvent::Notice(Notice {
                kind: NoticeKind::CheckInNeedsVerification,
                ..
            })
        )));
        r.hub.poll(ready + 600, &[]);
        r.hub.poll(ready + 7200, &[]);
        assert!(
            quiet(&r.rx)
                .iter()
                .all(|e| !matches!(e, HoyolabEvent::CheckIn { .. }))
        );
        assert_eq!(posts.load(Ordering::Relaxed), 1);
        assert_eq!(
            r.hub.checkin_page("hkrpg"),
            Some(
                super::super::games::game_by_key("hkrpg")
                    .unwrap()
                    .checkin_page
            )
        );
        assert_eq!(r.hub.checkin_page("nope"), None);
    }

    #[test]
    fn rate_limit_pauses_a_game_until_forced() {
        let requests = Arc::new(AtomicU64::new(0));
        let n = requests.clone();
        let fake = Arc::new(Fake::new(move |req: &HoyoRequest| {
            if req.url.contains("getUserGameRoles") {
                return MockHoyoHttp::new().send(req);
            }
            n.fetch_add(1, Ordering::Relaxed);
            ok(r#"{"retcode":10101,"message":"too many","data":null}"#)
        }));
        let mut r = rig(MockPlatform::new().with_hoyolab_http(fake));
        let seen = collect_until(&r.rx, |s| {
            count(s, |e| {
                matches!(
                    e,
                    HoyolabEvent::Error {
                        kind: ErrorKind::RateLimited,
                        ..
                    }
                )
            }) == 3
        });
        assert_eq!(count(&seen, is_note), 0);
        assert_eq!(requests.load(Ordering::Relaxed), 3);
        let st = r.hub.status();
        assert!(st.games.iter().all(|g| g.blocked_until == Some(T0 + 3600)));
        // Opening the page, or a poll 59 minutes later, asks nothing.
        r.hub.refresh(false);
        r.hub.poll(T0 + 3599, &[]);
        quiet(&r.rx);
        assert_eq!(requests.load(Ordering::Relaxed), 3);
        // The refresh button asks anyway.
        r.hub.refresh(true);
        collect_until(&r.rx, |s| {
            count(s, |e| {
                matches!(
                    e,
                    HoyolabEvent::Error {
                        kind: ErrorKind::RateLimited,
                        ..
                    }
                )
            }) == 3
        });
        assert_eq!(requests.load(Ordering::Relaxed), 6);
    }

    #[test]
    fn game_exit_brings_the_next_note_forward() {
        let mut r = rig(MockPlatform::new());
        collect_until(&r.rx, |s| count(s, is_note) == 3);
        let exe = crate::gacha::game_by_key("hk4e").unwrap().exe_names[0];
        let proc = ProcInfo {
            pid: 1,
            exe: std::path::PathBuf::from(format!("C:/Games/{exe}")),
        };
        r.hub.poll(T0 + 10, std::slice::from_ref(&proc));
        assert!(quiet(&r.rx).iter().all(|e| !is_note(e)));
        // The game closes: asked again within a minute, not after 15.
        r.clock.store(T0 + 70, Ordering::Relaxed);
        r.hub.poll(T0 + 20, &[]);
        r.hub.poll(T0 + 90, &[]);
        let seen = collect_until(&r.rx, |s| count(s, is_note) >= 1);
        assert!(
            seen.iter()
                .any(|e| matches!(e, HoyolabEvent::Note(n) if n.game == "hk4e"))
        );
    }

    #[test]
    fn stamina_notice_comes_once_per_crossing() {
        // The mock Genshin note is 158/200: a threshold of 150 fires on the first note.
        let mut r = rig(MockPlatform::new().without_hoyolab_seed());
        let cfg = GameConfig {
            threshold: Some(150),
            ..GameConfig::default()
        };
        r.hub.set_config("hk4e", cfg);
        r.hub.set_cookie(&mock_cookie());
        let mut seen = collect_until(&r.rx, |s| count(s, is_note) == 3);
        seen.extend(quiet(&r.rx));
        let all: Vec<&HoyolabEvent> = seen.iter().collect();
        let stamina = all
            .iter()
            .filter(|e| {
                matches!(
                    e,
                    HoyolabEvent::Notice(Notice {
                        game: "hk4e",
                        kind: NoticeKind::StaminaHigh { current: 158, .. }
                    })
                )
            })
            .count();
        assert_eq!(stamina, 1);
        // Another note while still above the threshold: silent.
        r.hub.refresh(true);
        let again = collect_until(&r.rx, |s| count(s, is_note) == 3);
        assert!(
            !again
                .iter()
                .any(|e| matches!(e, HoyolabEvent::Notice(Notice { game: "hk4e", .. })))
        );
    }
}
