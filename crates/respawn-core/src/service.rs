//! Background loop shared by the app and the tests: polls processes, records play sessions,
//! switches Game Mode and audio profiles on and off, and executes commands from the UI.
//!
//! On start the thread restores audio and Game Mode from leftover `restore-point.json` /
//! `game-mode-restore.json` files (the app died), loads `manual-games.json` and the game
//! metadata, then scans the platform once. Manual games are kept across rescans; the UI
//! saves `manual-games.json` itself and sends the merged list with `SetGames`. Likewise
//! `game-mode.json` and `library-meta.json` are saved by the UI, which tells the service
//! with `SetGameMode` / `SetMeta`.

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use crate::audio::{
    AudioAction, AudioBackend, AudioProfile, AudioState, Flow, ProfileEngine, RestorePoint, Trigger,
};
use crate::gacha::{GachaEvent, GachaHub};
use crate::gamemode::{
    GameModeConfig, GameModeEngine, GameModeRestore, Protect, SysAction, SysState, SystemBackend,
    game_mode_wanted,
};
use crate::hoyolab::{GameConfig, HoyolabEvent, HoyolabHub, Secret};
use crate::model::{Game, GameId, GameMeta, Launch, Source};
use crate::platform::Platform;
use crate::playtime::Session;
use crate::saves::{SavesConfig, SavesEvent, SavesHub};
use crate::scan::ScanOutcome;
use crate::store::{Settings, Store};
use crate::watch::{Tracker, WatchEvent};

/// Unix seconds. Injectable so tests can move time.
pub type Clock = Arc<dyn Fn() -> u64 + Send + Sync>;

pub fn system_clock() -> Clock {
    Arc::new(|| {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_secs())
    })
}

#[derive(Clone)]
pub struct ServiceConfig {
    /// Fixed poll interval; `None` follows `Settings::poll_secs`.
    pub poll_interval: Option<Duration>,
    pub clock: Clock,
    pub debounce_polls: u32,
    pub min_session_secs: u64,
}

impl Default for ServiceConfig {
    fn default() -> Self {
        ServiceConfig {
            poll_interval: None,
            clock: system_clock(),
            debounce_polls: 2,
            min_session_secs: 30,
        }
    }
}

#[derive(Clone, Debug)]
pub enum ServiceCommand {
    /// Scan again; answered by `ServiceEvent::Library`.
    Rescan,
    Launch(GameId),
    SetProfiles(Vec<AudioProfile>),
    /// The merged game list (scans + manual games) used to recognise running games.
    SetGames(Vec<Game>),
    SetSettings(Settings),
    /// Per-game metadata (only `game_mode` matters here).
    SetMeta(HashMap<GameId, GameMeta>),
    SetGameMode(GameModeConfig),
    /// Answered by `ServiceEvent::System`.
    RefreshSystem,
    /// "Try now": enter (true) or leave (false) Game Mode regardless of games. Leaving only
    /// ends a manual try; a game-driven Game Mode ends with its game.
    GameModeTry(bool),
    SetAppVolume {
        exe_name: String,
        volume: f32,
    },
    SetAppMute {
        exe_name: String,
        muted: bool,
    },
    SetDefaultDevice {
        device_id: String,
        flow: Flow,
    },
    RefreshAudio,
    /// Gacha: look for the game folder and the history URL again and sync, even if the key was
    /// used before. Answered by `ServiceEvent::Gacha`. The argument is `GachaGame::key`.
    GachaSync(&'static str),
    /// Gacha: the user picked the game folder (`None` forgets the choice).
    GachaSetInstallDir {
        game: &'static str,
        dir: Option<PathBuf>,
    },
    /// Gacha: find every game again (when the page opens); syncs games with a new key and sends
    /// a `GachaEvent::Status` for each game.
    GachaRefresh,
    /// HoYoLAB: the user pasted a cookie (header string, one pair per line or table rows).
    /// Answered by `ServiceEvent::Hoyolab`: `Error` when it is not a usable cookie, otherwise
    /// `Status`, then `Account` per game and `Note`s.
    HoyolabSetCookie(Secret),
    /// HoYoLAB: forget the cookie, the accounts and the notes.
    HoyolabSignOut,
    /// HoYoLAB: ask for the notes now (the page opened, `force` false: a rate-limit pause holds)
    /// or because the user pressed refresh (`force` true).
    HoyolabRefresh {
        force: bool,
    },
    /// HoYoLAB: check in now for one game (`HoyolabGame::key`), whatever the automatic setting.
    HoyolabCheckIn(&'static str),
    /// HoYoLAB: new switches for one game (stamina threshold, notices, automatic check-in).
    HoyolabSetConfig {
        game: &'static str,
        config: GameConfig,
    },
    /// HoYoLAB: open the check-in page of a game in the browser (for a captcha).
    HoyolabOpenCheckIn(&'static str),
    /// Saves: back the game up now (not when the feature or the game is switched off). Answered
    /// by `SavesEvent::BackupDone`.
    SavesBackupNow(GameId),
    /// Saves: put `backup` (a zip in the game's backup folder) back. Refused while the game runs.
    /// Answered by `SavesEvent::RestoreDone` or `SavesEvent::Error`.
    SavesRestore {
        game: GameId,
        backup: PathBuf,
    },
    /// Saves: replace the config (saved to disk). Answered by `SavesEvent::Status`.
    SavesSetConfig(SavesConfig),
    /// Saves: download the manifest now. Answered by `SavesEvent::Status` (twice: while
    /// updating, then done).
    SavesUpdateManifest,
    /// Saves: report the save locations and backups of a game (`Locations`, `Backups`).
    SavesRefresh(GameId),
    /// Saves: list the files inside one backup (`BackupContents`).
    SavesInspect {
        game: GameId,
        backup: PathBuf,
    },
    /// Ends running sessions, undoes active profiles, stops the thread.
    Shutdown,
}

#[derive(Clone, Debug, PartialEq)]
pub enum ServiceEvent {
    Library(Vec<ScanOutcome>),
    Audio(AudioState),
    /// Running games with their start time (unix seconds); sent when the set changes.
    Running(Vec<(GameId, u64)>),
    SessionRecorded(Session),
    /// Ids of active audio profiles; sent when the set changes.
    ProfileActive(Vec<String>),
    /// Sent when it changes. `manual`: started by `GameModeTry`, not by a game.
    GameMode {
        active: bool,
        manual: bool,
    },
    /// Power plans, displays and the apps with a window (one per exe name).
    System(SysState),
    /// Wish history: status of a game, new pulls stored, tray reminder.
    Gacha(GachaEvent),
    /// HoYoLAB notes, check-in and tray notices.
    Hoyolab(HoyolabEvent),
    /// Save backup: status, locations, backups, results.
    Saves(SavesEvent),
    Warning(String),
}

pub struct ServiceHandle {
    tx: Sender<ServiceCommand>,
    join: Mutex<Option<JoinHandle<()>>>,
}

impl ServiceHandle {
    /// Queues a command; ignored once the service has stopped.
    pub fn send(&self, cmd: ServiceCommand) {
        let _ = self.tx.send(cmd);
    }

    /// A sender other threads can keep.
    pub fn sender(&self) -> Sender<ServiceCommand> {
        self.tx.clone()
    }

    /// Sends `Shutdown` and waits until audio is restored. Safe to call twice.
    pub fn shutdown(&self) {
        let _ = self.tx.send(ServiceCommand::Shutdown);
        if let Some(j) = self.join.lock().unwrap().take() {
            let _ = j.join();
        }
    }
}

impl Drop for ServiceHandle {
    fn drop(&mut self) {
        self.shutdown();
    }
}

pub struct Service;

impl Service {
    pub fn spawn(
        platform: Arc<dyn Platform>,
        store: Store,
        config: ServiceConfig,
    ) -> (ServiceHandle, Receiver<ServiceEvent>) {
        let (cmd_tx, cmd_rx) = mpsc::channel();
        let (ev_tx, ev_rx) = mpsc::channel();
        let join = thread::Builder::new()
            .name("respawn-service".into())
            .spawn(move || Worker::new(platform, store, config, ev_tx).run(cmd_rx))
            .expect("cannot start the service thread");
        (
            ServiceHandle {
                tx: cmd_tx,
                join: Mutex::new(Some(join)),
            },
            ev_rx,
        )
    }
}

struct Worker {
    platform: Arc<dyn Platform>,
    store: Store,
    config: ServiceConfig,
    events: Sender<ServiceEvent>,
    audio: Box<dyn AudioBackend>,
    system: Box<dyn SystemBackend>,
    settings: Settings,
    games: Vec<Game>,
    meta: HashMap<GameId, GameMeta>,
    gm_config: GameModeConfig,
    gm_engine: GameModeEngine,
    gm_manual: bool,
    last_gm: (bool, bool),
    last_gm_restore: GameModeRestore,
    last_system_error: Option<String>,
    profiles: Vec<AudioProfile>,
    tracker: Tracker,
    engine: ProfileEngine,
    /// Watched exe names currently running.
    apps_running: HashSet<String>,
    last_running: Vec<(GameId, u64)>,
    last_active: Vec<String>,
    last_audio: Option<AudioState>,
    last_audio_error: Option<String>,
    last_restore: Option<RestorePoint>,
    poll_now: bool,
    gacha: GachaHub,
    hoyolab: HoyolabHub,
    saves: SavesHub,
}

fn flatten(scans: &[ScanOutcome]) -> Vec<Game> {
    scans.iter().flat_map(|s| s.games.iter().cloned()).collect()
}

impl Worker {
    fn new(
        platform: Arc<dyn Platform>,
        store: Store,
        config: ServiceConfig,
        events: Sender<ServiceEvent>,
    ) -> Self {
        let audio = platform.audio();
        let system = platform.system();
        let settings = store.load_settings();
        let mut games = flatten(&store.load_library_cache());
        games.extend(store.load_manual_games());
        let profiles = store.load_profiles();
        let meta = store.load_meta();
        let gm_config = store.load_game_mode();
        let tracker = Tracker::new(config.debounce_polls, config.min_session_secs);
        let gacha_events = events.clone();
        let gacha = GachaHub::new(
            platform.clone(),
            store.dir(),
            config.clock.clone(),
            move |e| {
                let _ = gacha_events.send(ServiceEvent::Gacha(e));
            },
        );
        let hoyolab_events = events.clone();
        let hoyolab = HoyolabHub::new(
            platform.clone(),
            store.dir(),
            config.clock.clone(),
            move |e| {
                let _ = hoyolab_events.send(ServiceEvent::Hoyolab(e));
            },
        );
        let saves_events = events.clone();
        let mut saves = SavesHub::new(
            platform.clone(),
            store.dir(),
            config.clock.clone(),
            &games,
            move |e| {
                let _ = saves_events.send(ServiceEvent::Saves(e));
            },
        );
        saves.set_steam_root(settings.steam_root.clone());
        Worker {
            platform,
            store,
            config,
            events,
            audio,
            system,
            settings,
            games,
            meta,
            gm_config,
            gm_engine: GameModeEngine::new(),
            gm_manual: false,
            last_gm: (false, false),
            last_gm_restore: GameModeRestore::default(),
            last_system_error: None,
            profiles,
            tracker,
            engine: ProfileEngine::new(),
            apps_running: HashSet::new(),
            last_running: Vec::new(),
            last_active: Vec::new(),
            last_audio: None,
            last_audio_error: None,
            last_restore: None,
            poll_now: false,
            gacha,
            hoyolab,
            saves,
        }
    }

    fn emit(&self, ev: ServiceEvent) {
        let _ = self.events.send(ev);
    }

    fn warn(&self, msg: String) {
        log::warn!("{msg}");
        self.emit(ServiceEvent::Warning(msg));
    }

    fn interval(&self) -> Duration {
        self.config
            .poll_interval
            .unwrap_or_else(|| Duration::from_secs(u64::from(self.settings.poll_secs)))
    }

    fn run(mut self, rx: Receiver<ServiceCommand>) {
        self.recover_after_crash();
        self.recover_game_mode();
        self.update_watch_names();
        self.rescan();
        self.gacha.refresh_all(&self.games);
        self.saves.announce();
        let mut next_poll = Instant::now();
        loop {
            if self.poll_now {
                self.poll_now = false;
                next_poll = Instant::now();
            }
            match rx.recv_timeout(next_poll.saturating_duration_since(Instant::now())) {
                Ok(ServiceCommand::Shutdown) | Err(RecvTimeoutError::Disconnected) => break,
                Ok(cmd) => self.handle(cmd),
                Err(RecvTimeoutError::Timeout) => {
                    self.poll();
                    next_poll = Instant::now() + self.interval();
                }
            }
        }
        self.finish();
    }

    fn recover_after_crash(&mut self) {
        let Some(point) = self.store.load_restore_point() else {
            return;
        };
        match self.audio.state() {
            Ok(state) => {
                let actions = point.restore_actions(&state);
                self.apply(&actions);
            }
            Err(e) => self.warn(format!("audio: cannot read state for recovery: {e}")),
        }
        self.store.clear_restore_point();
    }

    /// A leftover `game-mode-restore.json`: put things back, launch nothing.
    fn recover_game_mode(&mut self) {
        let Some(restore) = self.store.load_game_mode_restore() else {
            return;
        };
        match self.system.state() {
            Ok(state) => {
                let actions = crate::gamemode::recover(&restore, &state);
                self.apply_system(&actions);
            }
            Err(e) => self.warn(format!("game mode: cannot read state for recovery: {e}")),
        }
        self.store.clear_game_mode_restore();
    }

    fn update_watch_names(&mut self) {
        let names = self
            .profiles
            .iter()
            .filter(|p| p.enabled)
            .filter_map(|p| match &p.trigger {
                Trigger::Exe(n) => Some(n.to_lowercase()),
                Trigger::Game(_) => None,
            })
            .collect();
        self.tracker.watch_exe_names(names);
    }

    fn rescan(&mut self) {
        let scans = self.platform.scan(&self.settings);
        let manual: Vec<Game> = self
            .games
            .iter()
            .filter(|g| g.source == Source::Manual)
            .cloned()
            .collect();
        self.games = flatten(&scans);
        self.games.extend(manual);
        if let Err(e) = self.store.save_library_cache(&scans) {
            log::warn!("cannot save library cache: {e}");
        }
        self.emit(ServiceEvent::Library(scans));
    }

    fn apply(&mut self, actions: &[AudioAction]) {
        for a in actions {
            if let Err(e) = self.audio.apply(a) {
                self.warn(format!("audio: {a:?}: {e}"));
            }
        }
    }

    /// Fresh audio state, `None` (and one warning per distinct error) when unreadable.
    fn read_audio(&mut self) -> Option<AudioState> {
        match self.audio.state() {
            Ok(s) => {
                self.last_audio_error = None;
                Some(s)
            }
            Err(e) => {
                let msg = e.to_string();
                if self.last_audio_error.as_deref() != Some(msg.as_str()) {
                    self.warn(format!("audio: {msg}"));
                    self.last_audio_error = Some(msg);
                }
                None
            }
        }
    }

    fn publish_audio(&mut self) {
        if let Some(state) = self.read_audio()
            && self.last_audio.as_ref() != Some(&state)
        {
            self.last_audio = Some(state.clone());
            self.emit(ServiceEvent::Audio(state));
        }
    }

    fn handle(&mut self, cmd: ServiceCommand) {
        match cmd {
            ServiceCommand::Rescan => self.rescan(),
            ServiceCommand::Launch(id) => {
                let Some(game) = self.games.iter().find(|g| g.id == id) else {
                    return self.warn(format!("launch: unknown game {}", id.as_str()));
                };
                match self.platform.launch(&game.launch) {
                    Ok(()) => self.poll_now = true,
                    Err(e) => self.warn(format!("{}: {e}", game.title)),
                }
            }
            ServiceCommand::SetProfiles(p) => {
                self.profiles = p;
                self.update_watch_names();
                self.poll_now = true;
            }
            ServiceCommand::SetGames(g) => {
                self.games = g;
                self.poll_now = true;
            }
            ServiceCommand::SetSettings(s) => {
                self.settings = s.sanitized();
                self.saves.set_steam_root(self.settings.steam_root.clone());
            }
            ServiceCommand::SetMeta(m) => {
                self.meta = m;
                self.poll_now = true;
            }
            ServiceCommand::SetGameMode(c) => {
                self.gm_config = c;
                self.poll_now = true;
            }
            ServiceCommand::RefreshSystem => self.emit_system(),
            ServiceCommand::GameModeTry(on) => self.game_mode_try(on),
            ServiceCommand::SetAppVolume { exe_name, volume } => {
                self.apply(&[AudioAction::SetAppVolume { exe_name, volume }]);
                self.publish_audio();
            }
            ServiceCommand::SetAppMute { exe_name, muted } => {
                self.apply(&[AudioAction::SetAppMute { exe_name, muted }]);
                self.publish_audio();
            }
            ServiceCommand::SetDefaultDevice { device_id, flow } => {
                self.apply(&[AudioAction::SetDefault { device_id, flow }]);
                self.publish_audio();
            }
            ServiceCommand::RefreshAudio => {
                self.last_audio = None;
                self.publish_audio();
            }
            ServiceCommand::GachaSync(game) => self.gacha.sync_now(game, &self.games),
            ServiceCommand::GachaSetInstallDir { game, dir } => {
                self.gacha.set_install_dir(game, dir, &self.games);
            }
            ServiceCommand::GachaRefresh => self.gacha.refresh_all(&self.games),
            ServiceCommand::HoyolabSetCookie(secret) => self.hoyolab.set_cookie(&secret),
            ServiceCommand::HoyolabSignOut => self.hoyolab.sign_out(),
            ServiceCommand::HoyolabRefresh { force } => self.hoyolab.refresh(force),
            ServiceCommand::HoyolabCheckIn(game) => self.hoyolab.check_in(game),
            ServiceCommand::HoyolabSetConfig { game, config } => {
                self.hoyolab.set_config(game, config);
            }
            ServiceCommand::HoyolabOpenCheckIn(game) => match self.hoyolab.checkin_page(game) {
                Some(url) => {
                    if let Err(e) = self.platform.launch(&Launch::Uri(url.to_string())) {
                        self.warn(format!("cannot open the check-in page: {e}"));
                    }
                }
                None => log::warn!("hoyolab: unknown game {game}"),
            },
            ServiceCommand::SavesBackupNow(id) => self.saves.backup_now(&id, &self.games),
            ServiceCommand::SavesRestore { game, backup } => {
                self.saves.restore(&game, backup, &self.games);
            }
            ServiceCommand::SavesSetConfig(c) => self.saves.set_config(c, &self.games),
            ServiceCommand::SavesUpdateManifest => self.saves.update_manifest(&self.games),
            ServiceCommand::SavesRefresh(id) => self.saves.refresh(&id, &self.games),
            ServiceCommand::SavesInspect { game, backup } => {
                self.saves.inspect(&game, backup, &self.games);
            }
            ServiceCommand::Shutdown => {}
        }
    }

    fn record(&mut self, game: GameId, session: Option<Session>) {
        let _ = game;
        if let Some(s) = session {
            if let Err(e) = self.store.append_session(&s) {
                self.warn(format!("cannot save play session: {e}"));
            }
            self.emit(ServiceEvent::SessionRecorded(s));
        }
    }

    fn poll(&mut self) {
        let now = (self.config.clock)();
        let procs = self.platform.processes();
        self.gacha.poll(now, &procs, &self.games);
        self.hoyolab.poll(now, &procs);
        for ev in self.tracker.feed(now, &procs, &self.games) {
            match ev {
                WatchEvent::Started { .. } => {}
                WatchEvent::Stopped { game, session } => {
                    self.saves.on_stopped(&game, now);
                    self.record(game, session);
                }
                WatchEvent::AppStarted { exe_name } => {
                    self.apps_running.insert(exe_name);
                }
                WatchEvent::AppStopped { exe_name } => {
                    self.apps_running.remove(&exe_name);
                }
            }
        }
        let running = self.tracker.running();
        let running_ids: Vec<GameId> = running.iter().map(|(g, _)| g.clone()).collect();
        self.saves.poll(now, &running_ids, &self.games);
        if running != self.last_running {
            self.last_running = running.clone();
            self.emit(ServiceEvent::Running(running));
        }
        self.update_game_mode();
        self.update_profiles();
    }

    /// Profiles whose trigger is live right now, in list order.
    fn desired_profiles(&self) -> Vec<String> {
        self.profiles
            .iter()
            .filter(|p| p.enabled)
            .filter(|p| match &p.trigger {
                Trigger::Game(id) => self.tracker.is_running(id),
                Trigger::Exe(n) => self.apps_running.contains(&n.to_lowercase()),
            })
            .map(|p| p.id.clone())
            .collect()
    }

    fn update_profiles(&mut self) {
        let desired = self.desired_profiles();
        // Off first, then on in list order, so a later profile wins.
        for id in self.engine.active_ids() {
            if !desired.contains(&id) {
                self.run_engine(|e, s, p| e.deactivate(&id, s, p));
            }
        }
        for id in &desired {
            if !self.engine.is_active(id) {
                self.run_engine(|e, s, p| e.activate(id, s, p));
            }
        }
        if !self.engine.active_ids().is_empty() {
            self.run_engine(|e, s, p| e.reconcile(s, p));
        }
        // Persist before announcing, so whoever sees the event can rely on the file.
        self.save_restore_point();
        let active = self.engine.active_ids();
        if active != self.last_active {
            self.last_active = active.clone();
            self.emit(ServiceEvent::ProfileActive(active));
        }
        self.publish_audio();
    }

    /// Runs one engine step on a fresh state and applies its actions.
    fn run_engine(
        &mut self,
        step: impl FnOnce(&mut ProfileEngine, &AudioState, &[AudioProfile]) -> Vec<AudioAction>,
    ) {
        let Some(state) = self.read_audio() else {
            return;
        };
        let actions = step(&mut self.engine, &state, &self.profiles);
        self.apply(&actions);
    }

    fn apply_system(&mut self, actions: &[SysAction]) {
        for a in actions {
            if let Err(e) = self.system.apply(a) {
                self.warn(format!("game mode: {a:?}: {e}"));
            }
        }
    }

    /// Fresh system state, `None` (and one warning per distinct error) when unreadable.
    fn read_system(&mut self) -> Option<SysState> {
        match self.system.state() {
            Ok(s) => {
                self.last_system_error = None;
                Some(s)
            }
            Err(e) => {
                let msg = e.to_string();
                if self.last_system_error.as_deref() != Some(msg.as_str()) {
                    self.warn(format!("game mode: {msg}"));
                    self.last_system_error = Some(msg);
                }
                None
            }
        }
    }

    fn emit_system(&mut self) {
        if let Some(state) = self.read_system() {
            self.emit(ServiceEvent::System(state.ui_view()));
        }
    }

    /// The running games' exes and folders: never closed or throttled.
    fn protect(&self) -> Protect {
        let mut p = Protect::default();
        for (id, _) in self.tracker.running() {
            let Some(game) = self.games.iter().find(|g| g.id == id) else {
                continue;
            };
            if let Some(name) = game
                .exe
                .as_deref()
                .and_then(|e| e.file_name())
                .map(|n| n.to_string_lossy().into_owned())
            {
                p.exe_names.push(name);
            }
            if let Some(dir) = &game.install_dir {
                p.dirs.push(dir.clone());
            }
        }
        p
    }

    fn game_mode_wanted_now(&self) -> bool {
        let default = GameMeta::default();
        self.tracker
            .running()
            .iter()
            .any(|(id, _)| game_mode_wanted(&self.gm_config, self.meta.get(id).unwrap_or(&default)))
    }

    /// Persists what Game Mode would have to undo, before anything is applied.
    fn save_game_mode_restore(&mut self) {
        let now = self.gm_engine.restore().clone();
        if now == self.last_gm_restore {
            return;
        }
        if now.is_empty() {
            self.store.clear_game_mode_restore();
        } else if let Err(e) = self.store.save_game_mode_restore(&now) {
            log::warn!("cannot save game mode restore file: {e}");
        }
        self.last_gm_restore = now;
    }

    fn announce_game_mode(&mut self) {
        let now = (self.gm_engine.is_active(), self.gm_manual);
        if now != self.last_gm {
            self.last_gm = now;
            self.emit(ServiceEvent::GameMode {
                active: now.0,
                manual: now.1,
            });
            self.emit_system();
        }
    }

    fn enter_game_mode(&mut self, manual: bool) {
        let Some(state) = self.read_system() else {
            return;
        };
        let protect = self.protect();
        let actions = self.gm_engine.enter(&self.gm_config, &state, &protect);
        self.gm_manual = manual;
        self.save_game_mode_restore();
        self.apply_system(&actions);
        self.announce_game_mode();
    }

    fn exit_game_mode(&mut self) {
        // Unreadable state: assume nothing changed under us and undo blindly is impossible,
        // so keep the mode (and the restore file) for the next poll.
        let Some(state) = self.read_system() else {
            return;
        };
        let system = &self.system;
        let actions = self.gm_engine.exit(&state, &|p| system.exe_exists(p));
        self.gm_manual = false;
        self.apply_system(&actions);
        self.save_game_mode_restore();
        self.announce_game_mode();
    }

    fn game_mode_try(&mut self, on: bool) {
        if on {
            if !self.gm_engine.is_active() {
                self.enter_game_mode(true);
            }
        } else if self.gm_engine.is_active() && self.gm_manual {
            self.exit_game_mode();
        }
    }

    /// Enter with the first wanted game, leave with the last one, in between throttle what
    /// spawned meanwhile.
    fn update_game_mode(&mut self) {
        let wanted = self.game_mode_wanted_now();
        let active = self.gm_engine.is_active();
        if wanted && !active {
            self.enter_game_mode(false);
        } else if active && wanted && self.gm_manual {
            // A real game started during "Try now": from here on it follows the game.
            self.gm_manual = false;
            self.announce_game_mode();
        } else if active && !wanted && !self.gm_manual {
            self.exit_game_mode();
        } else if active && let Some(state) = self.read_system() {
            let protect = self.protect();
            let actions = self.gm_engine.reconcile(&self.gm_config, &state, &protect);
            self.save_game_mode_restore();
            self.apply_system(&actions);
        }
    }

    fn save_restore_point(&mut self) {
        let now = self.engine.restore_point().cloned();
        if now == self.last_restore {
            return;
        }
        match &now {
            Some(p) => {
                if let Err(e) = self.store.save_restore_point(p) {
                    log::warn!("cannot save restore point: {e}");
                }
            }
            None => self.store.clear_restore_point(),
        }
        self.last_restore = now;
    }

    fn finish(&mut self) {
        let now = (self.config.clock)();
        for ev in self.tracker.finish_all(now) {
            if let WatchEvent::Stopped { game, session } = ev {
                self.record(game, session);
            }
        }
        // Quitting must not open apps again, so this restores without launching.
        if self.gm_engine.is_active() {
            if let Some(state) = self.read_system() {
                let actions = self.gm_engine.shutdown(&state);
                self.apply_system(&actions);
            }
            self.store.clear_game_mode_restore();
        }
        if let Some(state) = self.read_audio() {
            let actions = self.engine.deactivate_all(&state, &self.profiles);
            self.apply(&actions);
        }
        self.store.clear_restore_point();
        self.gacha.shutdown();
        self.hoyolab.shutdown();
        self.saves.shutdown();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::audio::AppVolume;
    use crate::mock::MockPlatform;
    use std::path::{Path, PathBuf};
    use std::sync::atomic::{AtomicU64, Ordering};

    const ELDEN: &str = "steam:1245620";

    fn profile(id: &str, trigger: Trigger) -> AudioProfile {
        AudioProfile {
            id: id.into(),
            name: id.into(),
            enabled: true,
            trigger,
            output: Some("realtek".into()),
            input: None,
            volumes: vec![AppVolume {
                exe_name: "discord.exe".into(),
                volume: 0.3,
                muted: None,
            }],
            restore_on_exit: true,
        }
    }

    struct Rig {
        platform: Arc<MockPlatform>,
        store: Store,
        clock: Arc<AtomicU64>,
        handle: ServiceHandle,
        rx: Receiver<ServiceEvent>,
        _dir: tempfile::TempDir,
    }

    fn rig_with(setup: impl FnOnce(&MockPlatform, &Store)) -> Rig {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::new(dir.path());
        let platform = Arc::new(MockPlatform::new().with_data_dir(dir.path()));
        setup(&platform, &store);
        let clock = Arc::new(AtomicU64::new(1000));
        let c = clock.clone();
        let config = ServiceConfig {
            poll_interval: Some(Duration::from_millis(5)),
            clock: Arc::new(move || c.load(Ordering::SeqCst)),
            debounce_polls: 2,
            min_session_secs: 30,
        };
        let (handle, rx) = Service::spawn(platform.clone(), store.clone(), config);
        Rig {
            platform,
            store,
            clock,
            handle,
            rx,
            _dir: dir,
        }
    }

    impl Rig {
        fn wait<T>(&self, mut f: impl FnMut(&ServiceEvent) -> Option<T>) -> T {
            let deadline = Instant::now() + Duration::from_secs(5);
            loop {
                let left = deadline.saturating_duration_since(Instant::now());
                match self.rx.recv_timeout(left) {
                    Ok(ev) => {
                        if let Some(v) = f(&ev) {
                            return v;
                        }
                    }
                    Err(_) => panic!("timed out waiting for an event"),
                }
            }
        }

        fn default_render(&self) -> String {
            self.platform
                .audio_state()
                .default_device(Flow::Render)
                .unwrap()
                .id
                .clone()
        }
    }

    #[test]
    fn launch_runs_records_and_switches_profile() {
        let rig = rig_with(|_, store| {
            store
                .save_profiles(&[profile("p1", Trigger::Game(GameId(ELDEN.into())))])
                .unwrap();
        });
        rig.wait(|e| matches!(e, ServiceEvent::Library(s) if s.iter().map(|x| x.games.len()).sum::<usize>() == 24).then_some(()));
        rig.handle
            .send(ServiceCommand::Launch(GameId(ELDEN.into())));
        let running = rig.wait(|e| match e {
            ServiceEvent::Running(r) if !r.is_empty() => Some(r.clone()),
            _ => None,
        });
        assert_eq!(running, [(GameId(ELDEN.into()), 1000)]);
        rig.wait(|e| matches!(e, ServiceEvent::ProfileActive(a) if a == &["p1"]).then_some(()));
        assert_eq!(rig.default_render(), "realtek");
        let discord = |p: &MockPlatform| {
            p.audio_state()
                .sessions
                .iter()
                .find(|s| s.exe_name == "discord.exe")
                .unwrap()
                .volume
        };
        assert!((discord(&rig.platform) - 0.3).abs() < 1e-6);
        assert!(rig.store.load_restore_point().is_some());

        // Time passes while the game keeps running, then it exits.
        rig.clock.store(1060, Ordering::SeqCst);
        thread::sleep(Duration::from_millis(60));
        rig.clock.store(1120, Ordering::SeqCst);
        thread::sleep(Duration::from_millis(60));
        rig.platform.stop_all();
        let s = rig.wait(|e| match e {
            ServiceEvent::SessionRecorded(s) => Some(s.clone()),
            _ => None,
        });
        assert_eq!(s.game, GameId(ELDEN.into()));
        assert_eq!(s.start, 1000);
        assert!(s.end >= 1060 && s.end <= 1120, "end = {}", s.end);
        assert_eq!(rig.store.load_sessions(), [s]);
        rig.wait(|e| matches!(e, ServiceEvent::ProfileActive(a) if a.is_empty()).then_some(()));
        assert_eq!(rig.default_render(), "hs80");
        assert!((discord(&rig.platform) - 0.62).abs() < 1e-6);
        assert!(rig.store.load_restore_point().is_none());
    }

    #[test]
    fn shutdown_restores_audio() {
        let rig = rig_with(|_, store| {
            store
                .save_profiles(&[profile("p1", Trigger::Game(GameId(ELDEN.into())))])
                .unwrap();
        });
        rig.wait(|e| matches!(e, ServiceEvent::Library(_)).then_some(()));
        rig.handle
            .send(ServiceCommand::Launch(GameId(ELDEN.into())));
        rig.wait(|e| matches!(e, ServiceEvent::ProfileActive(a) if !a.is_empty()).then_some(()));
        assert_eq!(rig.default_render(), "realtek");
        rig.handle.shutdown();
        assert_eq!(rig.default_render(), "hs80");
        assert!(rig.store.load_restore_point().is_none());
    }

    #[test]
    fn leftover_restore_point_is_applied_on_start() {
        let rig = rig_with(|platform, store| {
            platform
                .audio()
                .apply(&AudioAction::SetDefault {
                    device_id: "realtek".into(),
                    flow: Flow::Render,
                })
                .unwrap();
            let point = RestorePoint {
                default_render: crate::audio::RoleDefaults::all("hs80"),
                ..Default::default()
            };
            store.save_restore_point(&point).unwrap();
        });
        rig.wait(|e| matches!(e, ServiceEvent::Library(_)).then_some(()));
        assert_eq!(rig.default_render(), "hs80");
        assert!(rig.store.load_restore_point().is_none());
    }

    #[test]
    fn exe_trigger_follows_a_running_app() {
        // The mock always reports discord.exe running.
        let rig = rig_with(|_, store| {
            store
                .save_profiles(&[profile("d", Trigger::Exe("Discord.exe".into()))])
                .unwrap();
        });
        rig.wait(|e| matches!(e, ServiceEvent::ProfileActive(a) if a == &["d"]).then_some(()));
        assert_eq!(rig.default_render(), "realtek");
        // Removing the profile turns it off and restores.
        rig.handle.send(ServiceCommand::SetProfiles(Vec::new()));
        rig.wait(|e| matches!(e, ServiceEvent::ProfileActive(a) if a.is_empty()).then_some(()));
        assert_eq!(rig.default_render(), "hs80");
    }

    #[test]
    fn commands_change_audio_and_unknown_launch_warns() {
        let rig = rig_with(|_, _| {});
        rig.wait(|e| matches!(e, ServiceEvent::Library(_)).then_some(()));
        rig.handle.send(ServiceCommand::SetDefaultDevice {
            device_id: "nvidia".into(),
            flow: Flow::Render,
        });
        rig.wait(|e| match e {
            ServiceEvent::Audio(s) => {
                (s.default_device(Flow::Render)?.id == "nvidia").then_some(())
            }
            _ => None,
        });
        rig.handle.send(ServiceCommand::SetAppVolume {
            exe_name: "chrome.exe".into(),
            volume: 0.1,
        });
        rig.wait(|e| match e {
            ServiceEvent::Audio(s) => s
                .sessions
                .iter()
                .any(|x| x.exe_name == "chrome.exe" && x.volume < 0.2)
                .then_some(()),
            _ => None,
        });
        rig.handle
            .send(ServiceCommand::Launch(GameId("steam:nope".into())));
        rig.wait(|e| matches!(e, ServiceEvent::Warning(_)).then_some(()));
        rig.handle.shutdown();
    }

    const BALANCED: &str = "381b4222-f694-41f0-9685-ff5bb260df2e";
    const HIGH: &str = "8c5e7fda-e8bf-4a96-9a85-a6e23a8c635c";

    fn gm_config() -> GameModeConfig {
        GameModeConfig {
            enabled: false,
            power_plan: Some(HIGH.into()),
            hdr: crate::gamemode::HdrChoice::On,
            close_apps: vec!["chrome.exe".into()],
            throttle_apps: vec!["discord.exe".into()],
            ..Default::default()
        }
    }

    fn meta_for(id: &str, o: crate::gamemode::GameModeOverride) -> HashMap<GameId, GameMeta> {
        HashMap::from([(
            GameId(id.into()),
            GameMeta {
                game_mode: o,
                ..Default::default()
            },
        )])
    }

    fn active_plan(p: &MockPlatform) -> String {
        p.mock_system()
            .snapshot()
            .power_plans
            .into_iter()
            .find(|x| x.active)
            .unwrap()
            .guid
    }

    fn has_proc(p: &MockPlatform, name: &str) -> bool {
        p.mock_system()
            .snapshot()
            .processes
            .iter()
            .any(|x| x.exe_name == name)
    }

    fn gm(active: bool, manual: bool) -> impl Fn(&ServiceEvent) -> Option<()> {
        move |e| {
            matches!(e, ServiceEvent::GameMode { active: a, manual: m } if *a == active && *m == manual).then_some(())
        }
    }

    #[test]
    fn game_mode_follows_the_game_and_runs_before_audio() {
        use crate::gamemode::GameModeOverride::On;
        let rig = rig_with(|_, store| {
            store.save_game_mode(&gm_config()).unwrap();
            store.save_meta(&meta_for(ELDEN, On)).unwrap();
            store
                .save_profiles(&[profile("p1", Trigger::Game(GameId(ELDEN.into())))])
                .unwrap();
        });
        rig.wait(|e| matches!(e, ServiceEvent::Library(_)).then_some(()));
        assert_eq!(active_plan(&rig.platform), BALANCED);
        rig.handle
            .send(ServiceCommand::Launch(GameId(ELDEN.into())));
        // Game Mode is announced before the audio profile.
        let mut seen_gm = false;
        rig.wait(|e| match e {
            ServiceEvent::GameMode { active: true, .. } => {
                seen_gm = true;
                None
            }
            ServiceEvent::ProfileActive(a) if !a.is_empty() => {
                assert!(seen_gm, "audio profile came before Game Mode");
                Some(())
            }
            _ => None,
        });
        let sys = rig.platform.mock_system();
        assert_eq!(active_plan(&rig.platform), HIGH);
        assert!(sys.snapshot().displays[0].hdr_on);
        assert!(!has_proc(&rig.platform, "chrome.exe"));
        assert_eq!(sys.throttled(), [5002]);
        let saved = rig.store.load_game_mode_restore().unwrap();
        assert_eq!(saved.power_plan.as_deref(), Some(BALANCED));

        rig.platform.stop_all();
        rig.wait(gm(false, false));
        assert_eq!(active_plan(&rig.platform), BALANCED);
        assert!(!sys.snapshot().displays[0].hdr_on);
        assert!(has_proc(&rig.platform, "chrome.exe"));
        assert!(sys.throttled().is_empty());
        assert!(rig.store.load_game_mode_restore().is_none());
    }

    #[test]
    fn override_and_global_switch_decide_per_game() {
        use crate::gamemode::GameModeOverride::{Default, Off};
        let rig = rig_with(|_, store| {
            let mut c = gm_config();
            c.enabled = true;
            store.save_game_mode(&c).unwrap();
            store.save_meta(&meta_for(ELDEN, Off)).unwrap();
        });
        rig.wait(|e| matches!(e, ServiceEvent::Library(_)).then_some(()));
        rig.handle
            .send(ServiceCommand::Launch(GameId(ELDEN.into())));
        rig.wait(|e| matches!(e, ServiceEvent::Running(r) if !r.is_empty()).then_some(()));
        thread::sleep(Duration::from_millis(80));
        assert_eq!(active_plan(&rig.platform), BALANCED);
        assert!(rig.store.load_game_mode_restore().is_none());

        // Back to the global switch (on): the running game now wants Game Mode.
        rig.handle
            .send(ServiceCommand::SetMeta(meta_for(ELDEN, Default)));
        rig.wait(gm(true, false));
        assert_eq!(active_plan(&rig.platform), HIGH);
        // Off again while the game still runs: leaves without waiting for the game.
        rig.handle
            .send(ServiceCommand::SetMeta(meta_for(ELDEN, Off)));
        rig.wait(gm(false, false));
        assert_eq!(active_plan(&rig.platform), BALANCED);

        // Global switch off, game on Default: not wanted.
        rig.handle
            .send(ServiceCommand::SetMeta(meta_for(ELDEN, Default)));
        rig.wait(gm(true, false));
        rig.handle
            .send(ServiceCommand::SetGameMode(GameModeConfig::default()));
        rig.wait(gm(false, false));
    }

    #[test]
    fn manual_try_then_a_game_starts_and_ends() {
        use crate::gamemode::GameModeOverride::On;
        let rig = rig_with(|_, store| {
            store.save_game_mode(&gm_config()).unwrap();
            store.save_meta(&meta_for(ELDEN, On)).unwrap();
        });
        rig.wait(|e| matches!(e, ServiceEvent::Library(_)).then_some(()));
        // Try and stop, no game involved.
        rig.handle.send(ServiceCommand::GameModeTry(true));
        rig.wait(gm(true, true));
        assert_eq!(active_plan(&rig.platform), HIGH);
        rig.handle.send(ServiceCommand::GameModeTry(false));
        rig.wait(gm(false, false));
        assert_eq!(active_plan(&rig.platform), BALANCED);

        // Try, then a game starts: it takes over, and the end of the game ends the mode.
        rig.handle.send(ServiceCommand::GameModeTry(true));
        rig.wait(gm(true, true));
        rig.handle
            .send(ServiceCommand::Launch(GameId(ELDEN.into())));
        rig.wait(gm(true, false));
        // "Stop" no longer applies: the game owns it now.
        rig.handle.send(ServiceCommand::GameModeTry(false));
        thread::sleep(Duration::from_millis(60));
        assert_eq!(active_plan(&rig.platform), HIGH);
        rig.platform.stop_all();
        rig.wait(gm(false, false));
        assert_eq!(active_plan(&rig.platform), BALANCED);
    }

    #[test]
    fn leftover_game_mode_restore_is_applied_without_launching() {
        let rig = rig_with(|platform, store| {
            let sys = platform.mock_system();
            sys.clone()
                .apply(&SysAction::SetPowerPlan(HIGH.into()))
                .unwrap();
            store
                .save_game_mode_restore(&GameModeRestore {
                    power_plan: Some(BALANCED.into()),
                    closed: vec![PathBuf::from(r"C:\Apps\gone.exe")],
                    throttled: vec![5002],
                    ..Default::default()
                })
                .unwrap();
        });
        rig.wait(|e| matches!(e, ServiceEvent::Library(_)).then_some(()));
        assert_eq!(active_plan(&rig.platform), BALANCED);
        assert!(rig.store.load_game_mode_restore().is_none());
        let actions = rig.platform.mock_system().actions();
        assert!(actions.contains(&SysAction::Throttle {
            pid: 5002,
            on: false
        }));
        assert!(
            !actions
                .iter()
                .any(|a| matches!(a, SysAction::Launch { .. }))
        );
        assert!(!has_proc(&rig.platform, "gone.exe"));
    }

    #[test]
    fn shutdown_during_game_mode_restores_without_reopening_apps() {
        let rig = rig_with(|_, store| store.save_game_mode(&gm_config()).unwrap());
        rig.wait(|e| matches!(e, ServiceEvent::Library(_)).then_some(()));
        rig.handle.send(ServiceCommand::GameModeTry(true));
        rig.wait(gm(true, true));
        assert!(!has_proc(&rig.platform, "chrome.exe"));
        assert!(rig.store.load_game_mode_restore().is_some());
        rig.handle.shutdown();
        assert_eq!(active_plan(&rig.platform), BALANCED);
        assert!(!has_proc(&rig.platform, "chrome.exe"));
        assert!(rig.platform.mock_system().throttled().is_empty());
        assert!(rig.store.load_game_mode_restore().is_none());
    }

    #[test]
    fn refresh_system_sends_windowed_apps_once_each() {
        let rig = rig_with(|platform, _| {
            let sys = platform.mock_system();
            sys.add_process(r"C:\Chrome\chrome.exe", true);
            sys.add_process(r"C:\Svc\background.exe", false);
        });
        rig.wait(|e| matches!(e, ServiceEvent::Library(_)).then_some(()));
        rig.handle.send(ServiceCommand::RefreshSystem);
        let s = rig.wait(|e| match e {
            ServiceEvent::System(s) => Some(s.clone()),
            _ => None,
        });
        let names: Vec<_> = s.processes.iter().map(|p| p.exe_name.as_str()).collect();
        assert_eq!(
            names,
            [
                "chrome.exe",
                "discord.exe",
                "spotify.exe",
                "obs64.exe",
                "onedrive.exe"
            ]
        );
        assert_eq!(s.power_plans.len(), 3);
        assert_eq!(s.displays.len(), 2);
    }

    #[test]
    fn manual_games_are_loaded_at_start_and_survive_rescans() {
        let game = crate::manual_game_from_exe(Path::new(r"C:\Games\Foo\foo.exe"), None);
        let id = game.id.clone();
        let rig = rig_with(|_, store| store.save_manual_games(&[game]).unwrap());
        rig.wait(|e| matches!(e, ServiceEvent::Library(_)).then_some(()));
        rig.handle.send(ServiceCommand::Rescan);
        rig.wait(|e| matches!(e, ServiceEvent::Library(_)).then_some(()));
        // The mock cannot start it, but the service knows the game: the error is the
        // platform's, not "unknown game".
        rig.handle.send(ServiceCommand::Launch(id));
        let w = rig.wait(|e| match e {
            ServiceEvent::Warning(w) => Some(w.clone()),
            _ => None,
        });
        assert!(!w.contains("unknown game"), "{w}");
    }
    #[test]
    fn mock_platform_seeds_gacha_history_and_reports_each_game() {
        let rig = rig_with(|_, _| {});
        let mut seen = std::collections::HashSet::new();
        rig.wait(|e| {
            if let ServiceEvent::Gacha(crate::gacha::GachaEvent::Status(s)) = e {
                assert_eq!(s.uids.len(), 1, "{}", s.game);
                assert!(s.last_ok.is_some());
                seen.insert(s.game);
            }
            (seen.len() == 3).then_some(())
        });
        let store = crate::gacha::GachaStore::new(rig.store.dir());
        for g in crate::gacha::GAMES {
            let uid = store.uids(g.key).remove(0);
            assert!(store.load(g.key, &uid).unwrap().items.len() >= 300);
        }
    }

    #[test]
    fn mock_platform_is_signed_in_to_hoyolab_and_commands_reach_the_hub() {
        use crate::hoyolab::{CheckInResult, HoyolabEvent, Secret};
        let rig = rig_with(|_, _| {});
        let mut notes = std::collections::HashSet::new();
        rig.wait(|e| {
            if let ServiceEvent::Hoyolab(HoyolabEvent::Note(n)) = e {
                notes.insert(n.game);
            }
            (notes.len() == 3).then_some(())
        });
        rig.handle.send(ServiceCommand::HoyolabCheckIn("hk4e"));
        rig.wait(|e| match e {
            ServiceEvent::Hoyolab(HoyolabEvent::CheckIn {
                game: "hk4e",
                result,
            }) => {
                assert!(matches!(result, CheckInResult::Done { .. }));
                Some(())
            }
            _ => None,
        });
        // A cookie in a command or event never shows in `{:?}`.
        let cmd = ServiceCommand::HoyolabSetCookie(Secret::new("ltoken_v2=TOPSECRET; ltuid_v2=1"));
        assert!(!format!("{cmd:?}").contains("TOPSECRET"));
        rig.handle.send(ServiceCommand::HoyolabSignOut);
        rig.wait(|e| match e {
            ServiceEvent::Hoyolab(HoyolabEvent::Status(s)) if !s.signed_in => Some(()),
            _ => None,
        });
    }

    #[test]
    fn gacha_sync_command_pulls_history_and_announces_it() {
        let dir = tempfile::tempdir().unwrap();
        let game = crate::gacha::game_by_key("nap").unwrap();
        let install = dir.path().join("ZenlessZoneZero Game");
        let cache = install
            .join(game.data_dir)
            .join("webCaches/2.0/Cache/Cache_Data");
        std::fs::create_dir_all(&cache).unwrap();
        std::fs::write(
            cache.join("data_2"),
            "\0https://gs.hoyoverse.com/nap/event/e20230424gacha/index.html?authkey=SECRET&lang=en#/log\0",
        )
        .unwrap();
        let server = Arc::new(
            crate::gacha::testutil::FakeServer::new("1500000001").with(
                2,
                (1..=25)
                    .map(|i| crate::gacha::testutil::item(i, 2, 3))
                    .collect(),
            ),
        );
        let platform = Arc::new(
            MockPlatform::new()
                .with_data_dir(dir.path())
                .without_gacha_seed()
                .with_gacha_install("nap", install)
                .with_gacha_http(server),
        );
        let store = Store::new(dir.path());
        let config = ServiceConfig {
            poll_interval: Some(Duration::from_millis(5)),
            ..ServiceConfig::default()
        };
        let (handle, rx) = Service::spawn(platform, store.clone(), config);
        handle.send(ServiceCommand::GachaSync("nap"));
        let deadline = Instant::now() + Duration::from_secs(5);
        let (uid, added) = loop {
            match rx.recv_timeout(deadline.saturating_duration_since(Instant::now())) {
                Ok(ServiceEvent::Gacha(crate::gacha::GachaEvent::Updated {
                    game: "nap",
                    uid,
                    added,
                })) => break (uid, added),
                Ok(ev) => assert!(!format!("{ev:?}").contains("SECRET")),
                Err(_) => panic!("no Gacha update"),
            }
        };
        assert_eq!((uid.as_str(), added), ("1500000001", 25));
        let archive = crate::gacha::GachaStore::new(store.dir())
            .load("nap", "1500000001")
            .unwrap();
        assert_eq!(archive.items.len(), 25);
        handle.shutdown();
    }

    mod saves_tests {
        use super::*;
        use crate::saves::mock::MockManifestHttp;
        use crate::saves::{
            BackupOutcome, ManifestState, SavesConfig, SavesErrorKind, SavesEvent, SavesStatus,
        };

        const ELDEN: &str = "steam:1245620";
        const STARDEW: &str = "steam:413150";
        const HADES: &str = "steam:1145350";

        fn saves_rig<H: crate::saves::ManifestHttp + 'static>(http: Arc<H>) -> Rig {
            let dir = tempfile::tempdir().unwrap();
            let store = Store::new(dir.path());
            let platform = Arc::new(
                MockPlatform::new()
                    .with_data_dir(dir.path())
                    .with_saves_http(http),
            );
            let clock = Arc::new(AtomicU64::new(1000));
            let c = clock.clone();
            let config = ServiceConfig {
                poll_interval: Some(Duration::from_millis(5)),
                clock: Arc::new(move || c.load(Ordering::SeqCst)),
                debounce_polls: 2,
                min_session_secs: 30,
            };
            let (handle, rx) = Service::spawn(platform.clone(), store.clone(), config);
            Rig {
                platform,
                store,
                clock,
                handle,
                rx,
                _dir: dir,
            }
        }

        impl Rig {
            fn saves_status(&self, f: impl Fn(&SavesStatus) -> bool) -> SavesStatus {
                self.wait(|e| match e {
                    ServiceEvent::Saves(SavesEvent::Status(s)) if f(s) => Some(s.clone()),
                    _ => None,
                })
            }

            fn enable_saves(&self) -> PathBuf {
                let root = self._dir.path().join("backups");
                self.handle
                    .send(ServiceCommand::SavesSetConfig(SavesConfig {
                        enabled: true,
                        backup_root: Some(root.clone()),
                        ..SavesConfig::default()
                    }));
                self.saves_status(|s| s.manifest.state == ManifestState::Ready);
                root
            }

            fn saves_dir(&self) -> PathBuf {
                self._dir
                    .path()
                    .join("mock-saves/home/AppData/Roaming/StardewValley/Saves")
            }
        }

        fn id(s: &str) -> GameId {
            GameId(s.into())
        }

        #[test]
        fn nothing_happens_until_the_user_switches_saves_on() {
            let http = Arc::new(MockManifestHttp::new());
            let rig = saves_rig(http.clone());
            let st = rig.saves_status(|_| true);
            assert!(!st.config.enabled);
            assert_eq!(st.config.keep, 10);
            rig.handle.send(ServiceCommand::SavesBackupNow(id(STARDEW)));
            let kind = rig.wait(|e| match e {
                ServiceEvent::Saves(SavesEvent::Error { kind, .. }) => Some(*kind),
                _ => None,
            });
            assert_eq!(kind, SavesErrorKind::Disabled);
            thread::sleep(Duration::from_millis(80));
            assert!(http.requests().is_empty(), "no download while off");
            assert!(!rig._dir.path().join("saves/manifest.yaml").exists());
            assert!(!rig._dir.path().join("backups").exists());
        }

        /// A download that takes 30 s. A polite one looks at `cancel`; the other one does not.
        struct SlowHttp {
            polite: bool,
        }

        impl crate::saves::ManifestHttp for SlowHttp {
            fn download(
                &self,
                _: &str,
                _: Option<&str>,
                dest: &std::path::Path,
                cancel: &std::sync::atomic::AtomicBool,
            ) -> Result<crate::saves::Download, String> {
                std::fs::write(dest, b"partial").unwrap();
                for _ in 0..600 {
                    std::thread::sleep(Duration::from_millis(50));
                    if self.polite && cancel.load(Ordering::SeqCst) {
                        let _ = std::fs::remove_file(dest);
                        return Err("cancelled".into());
                    }
                }
                Err("too slow".into())
            }
        }

        fn shutdown_while_downloading(polite: bool) -> (Duration, PathBuf) {
            let rig = saves_rig(Arc::new(SlowHttp { polite }));
            rig.handle.send(ServiceCommand::SavesSetConfig(SavesConfig {
                enabled: true,
                ..SavesConfig::default()
            }));
            rig.saves_status(|s| s.manifest.state == ManifestState::Updating);
            // Let the worker get into the download.
            std::thread::sleep(Duration::from_millis(300));
            let started = Instant::now();
            rig.handle.shutdown();
            (started.elapsed(), rig.store.dir().join("saves"))
        }

        #[test]
        fn shutdown_stops_a_manifest_download_and_removes_the_part_file() {
            let (took, dir) = shutdown_while_downloading(true);
            assert!(took < Duration::from_secs(2), "{took:?}");
            assert!(!dir.join("manifest.yaml.part").exists());
        }

        #[test]
        fn shutdown_does_not_wait_longer_than_six_seconds_for_a_stuck_download() {
            let (took, _) = shutdown_while_downloading(false);
            assert!(took < Duration::from_secs(6), "{took:?}");
        }

        #[test]
        fn manifest_is_downloaded_once_filtered_and_checked_with_the_etag() {
            let http = Arc::new(MockManifestHttp::new());
            let rig = saves_rig(http.clone());
            rig.handle.send(ServiceCommand::SavesSetConfig(SavesConfig {
                enabled: true,
                ..SavesConfig::default()
            }));
            let st = rig.saves_status(|s| s.manifest.state == ManifestState::Ready);
            // Elden Ring, Stardew Valley, Disco Elysium, Hades II are in the mock library; the
            // fifth manifest entry is not.
            assert_eq!(st.manifest.matched_games, 4);
            assert_eq!(st.manifest.entries, 4);
            assert!(st.manifest.fetched_at.is_some());
            let subset = rig.store.dir().join("saves/manifest-subset.json");
            let text = std::fs::read_to_string(subset).unwrap();
            assert!(text.contains("Stardew Valley") && !text.contains("Some Other Game"));
            rig.handle.send(ServiceCommand::SavesUpdateManifest);
            rig.saves_status(|s| s.manifest.state == ManifestState::Updating);
            rig.saves_status(|s| s.manifest.state == ManifestState::Ready);
            let reqs = http.requests();
            assert_eq!(reqs.len(), 2, "{reqs:?}");
            assert_eq!(reqs[0], None);
            assert_eq!(reqs[1].as_deref(), Some("\"mock-1\""));
            // The config is on disk for the next start.
            let text = std::fs::read_to_string(rig.store.dir().join("saves/config.json")).unwrap();
            assert!(text.contains("\"enabled\": true"), "{text}");
        }

        #[test]
        fn backup_now_restore_and_rotation_through_the_service() {
            let rig = saves_rig(Arc::new(MockManifestHttp::new()));
            let root = rig.enable_saves();
            rig.handle.send(ServiceCommand::SavesRefresh(id(STARDEW)));
            let loc = rig.wait(|e| match e {
                ServiceEvent::Saves(SavesEvent::Locations(l)) => Some(l.clone()),
                _ => None,
            });
            assert!(loc.known);
            assert_eq!(loc.files, 2);
            assert!(loc.bytes > 0);
            assert_eq!(loc.folders.len(), 1);
            rig.handle.send(ServiceCommand::SavesBackupNow(id(STARDEW)));
            let outcome = rig.wait(|e| match e {
                ServiceEvent::Saves(SavesEvent::BackupDone { outcome, auto, .. }) => {
                    assert!(!auto);
                    Some(outcome.clone())
                }
                _ => None,
            });
            let BackupOutcome::Created(info) = outcome else {
                panic!("{outcome:?}");
            };
            assert!(info.path.starts_with(root.join("steam_413150")));
            // Same files: nothing new.
            rig.handle.send(ServiceCommand::SavesBackupNow(id(STARDEW)));
            let again = rig.wait(|e| match e {
                ServiceEvent::Saves(SavesEvent::BackupDone { outcome, .. }) => {
                    Some(outcome.clone())
                }
                _ => None,
            });
            assert_eq!(again, BackupOutcome::Unchanged);
            let backups = rig.wait(|e| match e {
                ServiceEvent::Saves(SavesEvent::Backups { backups, .. }) if backups.len() == 1 => {
                    Some(backups.clone())
                }
                _ => None,
            });
            assert_eq!(backups[0].files, 2);
            // List the files inside.
            rig.handle.send(ServiceCommand::SavesInspect {
                game: id(STARDEW),
                backup: info.path.clone(),
            });
            let files = rig.wait(|e| match e {
                ServiceEvent::Saves(SavesEvent::BackupContents { files, .. }) => {
                    Some(files.clone())
                }
                _ => None,
            });
            assert_eq!(files.len(), 2);
            // The game ruins its save; restore brings it back and keeps a before-restore copy.
            let save = rig.saves_dir().join("Sunny_375123/Sunny_375123");
            let good = std::fs::read(&save).unwrap();
            std::fs::write(&save, b"corrupt").unwrap();
            rig.handle.send(ServiceCommand::SavesRestore {
                game: id(STARDEW),
                backup: info.path.clone(),
            });
            let report = rig.wait(|e| match e {
                ServiceEvent::Saves(SavesEvent::RestoreDone { report, .. }) => Some(report.clone()),
                _ => None,
            });
            assert_eq!(report.restored.len(), 2);
            assert!(report.failed.is_empty());
            assert!(report.before_restore.is_some());
            assert_eq!(std::fs::read(&save).unwrap(), good);
            // Keep only 2: more edits and backups rotate the oldest away.
            rig.handle.send(ServiceCommand::SavesSetConfig(SavesConfig {
                enabled: true,
                backup_root: Some(root.clone()),
                keep: 2,
                ..SavesConfig::default()
            }));
            for i in 0..3u8 {
                std::fs::write(&save, [i; 40]).unwrap();
                rig.clock.store(2000 + u64::from(i) * 10, Ordering::SeqCst);
                rig.handle.send(ServiceCommand::SavesBackupNow(id(STARDEW)));
                rig.wait(|e| {
                    matches!(
                        e,
                        ServiceEvent::Saves(SavesEvent::BackupDone {
                            outcome: BackupOutcome::Created(_),
                            ..
                        })
                    )
                    .then_some(())
                });
            }
            let zips: Vec<_> = std::fs::read_dir(root.join("steam_413150"))
                .unwrap()
                .flatten()
                .map(|e| e.file_name().to_string_lossy().into_owned())
                .filter(|n| !n.contains("before-restore"))
                .collect();
            assert_eq!(zips.len(), 2, "{zips:?}");
        }

        #[test]
        fn a_backup_with_config_files_stays_restorable_after_the_switch_is_turned_off() {
            let rig = saves_rig(Arc::new(MockManifestHttp::new()));
            let root = rig.enable_saves();
            let cfg = |include_config| {
                ServiceCommand::SavesSetConfig(SavesConfig {
                    enabled: true,
                    backup_root: Some(root.clone()),
                    include_config,
                    ..SavesConfig::default()
                })
            };
            rig.handle.send(cfg(true));
            rig.handle.send(ServiceCommand::SavesBackupNow(id(ELDEN)));
            let BackupOutcome::Created(info) = rig.wait(|e| match e {
                ServiceEvent::Saves(SavesEvent::BackupDone { outcome, .. }) => {
                    Some(outcome.clone())
                }
                _ => None,
            }) else {
                panic!()
            };
            assert_eq!(info.files, 3, "two saves and the config file");
            let ini = rig
                ._dir
                .path()
                .join("mock-saves/home/AppData/Roaming/EldenRing/GraphicsConfig.xml");
            let good = std::fs::read(&ini).unwrap();
            std::fs::write(&ini, b"broken").unwrap();
            rig.handle.send(cfg(false));
            rig.handle.send(ServiceCommand::SavesRestore {
                game: id(ELDEN),
                backup: info.path,
            });
            let report = rig.wait(|e| match e {
                ServiceEvent::Saves(SavesEvent::RestoreDone { report, .. }) => Some(report.clone()),
                ServiceEvent::Saves(SavesEvent::Error { message, .. }) => panic!("{message}"),
                _ => None,
            });
            assert_eq!(report.restored.len(), 3);
            assert_eq!(std::fs::read(&ini).unwrap(), good);
        }

        #[test]
        fn restore_is_refused_while_the_game_runs_and_for_foreign_zips() {
            let rig = saves_rig(Arc::new(MockManifestHttp::new()));
            rig.enable_saves();
            rig.handle.send(ServiceCommand::SavesBackupNow(id(STARDEW)));
            let BackupOutcome::Created(info) = rig.wait(|e| match e {
                ServiceEvent::Saves(SavesEvent::BackupDone { outcome, .. }) => {
                    Some(outcome.clone())
                }
                _ => None,
            }) else {
                panic!()
            };
            rig.handle.send(ServiceCommand::Launch(id(STARDEW)));
            rig.wait(|e| matches!(e, ServiceEvent::Running(r) if !r.is_empty()).then_some(()));
            let save = rig.saves_dir().join("Sunny_375123/Sunny_375123");
            std::fs::write(&save, b"newer").unwrap();
            rig.handle.send(ServiceCommand::SavesRestore {
                game: id(STARDEW),
                backup: info.path.clone(),
            });
            let kind = rig.wait(|e| match e {
                ServiceEvent::Saves(SavesEvent::Error { kind, .. }) => Some(*kind),
                _ => None,
            });
            assert_eq!(kind, SavesErrorKind::GameRunning);
            assert_eq!(std::fs::read(&save).unwrap(), b"newer");
            // A backup of another game is refused as unsafe.
            rig.platform.stop_all();
            rig.wait(|e| matches!(e, ServiceEvent::Running(r) if r.is_empty()).then_some(()));
            rig.handle.send(ServiceCommand::SavesRestore {
                game: id("steam:1245620"),
                backup: info.path.clone(),
            });
            let kind = rig.wait(|e| match e {
                ServiceEvent::Saves(SavesEvent::Error { kind, .. }) => Some(*kind),
                _ => None,
            });
            assert_eq!(kind, SavesErrorKind::Unsafe);
            assert_eq!(std::fs::read(&save).unwrap(), b"newer");
        }

        #[test]
        fn a_game_that_stopped_is_backed_up_fifteen_seconds_later() {
            let rig = saves_rig(Arc::new(MockManifestHttp::new()));
            rig.enable_saves();
            rig.handle.send(ServiceCommand::Launch(id(STARDEW)));
            rig.wait(|e| matches!(e, ServiceEvent::Running(r) if !r.is_empty()).then_some(()));
            rig.clock.store(1100, Ordering::SeqCst);
            thread::sleep(Duration::from_millis(60));
            rig.platform.stop_all();
            rig.wait(|e| matches!(e, ServiceEvent::SessionRecorded(_)).then_some(()));
            // 10 seconds on: not yet.
            rig.clock.store(1110, Ordering::SeqCst);
            thread::sleep(Duration::from_millis(80));
            assert!(
                rig.rx
                    .try_iter()
                    .all(|e| !matches!(e, ServiceEvent::Saves(SavesEvent::BackupDone { .. })))
            );
            rig.clock.store(1130, Ordering::SeqCst);
            let (outcome, auto) = rig.wait(|e| match e {
                ServiceEvent::Saves(SavesEvent::BackupDone { outcome, auto, .. }) => {
                    Some((outcome.clone(), *auto))
                }
                _ => None,
            });
            assert!(auto);
            assert!(matches!(outcome, BackupOutcome::Created(_)));
        }

        #[test]
        fn a_game_switched_off_is_not_backed_up_and_hades_has_no_files_yet() {
            let rig = saves_rig(Arc::new(MockManifestHttp::new()));
            let root = rig.enable_saves();
            rig.handle.send(ServiceCommand::SavesSetConfig(SavesConfig {
                enabled: true,
                backup_root: Some(root),
                disabled: [STARDEW.to_string()].into(),
                ..SavesConfig::default()
            }));
            rig.handle.send(ServiceCommand::SavesBackupNow(id(STARDEW)));
            let kind = rig.wait(|e| match e {
                ServiceEvent::Saves(SavesEvent::Error { kind, .. }) => Some(*kind),
                _ => None,
            });
            assert_eq!(kind, SavesErrorKind::Disabled);
            rig.handle.send(ServiceCommand::SavesBackupNow(id(HADES)));
            let outcome = rig.wait(|e| match e {
                ServiceEvent::Saves(SavesEvent::BackupDone { outcome, .. }) => {
                    Some(outcome.clone())
                }
                _ => None,
            });
            assert_eq!(outcome, BackupOutcome::NothingToBackUp);
            rig.handle
                .send(ServiceCommand::SavesBackupNow(id("steam:1")));
            let kind = rig.wait(|e| match e {
                ServiceEvent::Saves(SavesEvent::Error { kind, .. }) => Some(*kind),
                _ => None,
            });
            assert_eq!(kind, SavesErrorKind::UnknownGame);
        }
    }
}
