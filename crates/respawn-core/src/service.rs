//! Background loop shared by the app and the tests: polls processes, records play sessions,
//! switches audio profiles on and off, and executes commands from the UI.
//!
//! On start the thread restores audio from a leftover `restore-point.json` (the app died),
//! then scans the platform once. The UI keeps manual games itself: after every
//! `ServiceEvent::Library` it merges and sends `SetGames`.

use std::collections::HashSet;
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use crate::audio::{
    AudioAction, AudioBackend, AudioProfile, AudioState, Flow, ProfileEngine, RestorePoint, Trigger,
};
use crate::model::{Game, GameId, Source};
use crate::platform::Platform;
use crate::playtime::Session;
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
    settings: Settings,
    games: Vec<Game>,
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
        let settings = store.load_settings();
        let games = flatten(&store.load_library_cache());
        let profiles = store.load_profiles();
        let tracker = Tracker::new(config.debounce_polls, config.min_session_secs);
        Worker {
            platform,
            store,
            config,
            events,
            audio,
            settings,
            games,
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
        self.update_watch_names();
        self.rescan();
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
            ServiceCommand::SetSettings(s) => self.settings = s.sanitized(),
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
        for ev in self.tracker.feed(now, &procs, &self.games) {
            match ev {
                WatchEvent::Started { .. } => {}
                WatchEvent::Stopped { game, session } => self.record(game, session),
                WatchEvent::AppStarted { exe_name } => {
                    self.apps_running.insert(exe_name);
                }
                WatchEvent::AppStopped { exe_name } => {
                    self.apps_running.remove(&exe_name);
                }
            }
        }
        let running = self.tracker.running();
        if running != self.last_running {
            self.last_running = running.clone();
            self.emit(ServiceEvent::Running(running));
        }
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
        if let Some(state) = self.read_audio() {
            let actions = self.engine.deactivate_all(&state, &self.profiles);
            self.apply(&actions);
        }
        self.store.clear_restore_point();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::audio::AppVolume;
    use crate::mock::MockPlatform;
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
                default_render: Some("hs80".into()),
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
}
