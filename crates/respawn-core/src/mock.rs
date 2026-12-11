//! Fake platform for developing off Windows and for tests.

use std::path::PathBuf;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use crate::audio::{
    AudioAction, AudioBackend, AudioDevice, AudioError, AudioSession, AudioState, Flow,
};
use crate::gacha::{Archive, GachaGame, GachaHttp, HttpResponse};
use crate::gamemode::{MockSystem, SystemBackend};
use crate::hoyolab::{HoyoHttp, MemorySecretStore, MockHoyoHttp, SecretStore, mock_cookie};
use crate::model::{Cover, Game, GameId, Launch, Source};
use crate::platform::{Platform, PlatformError};
use crate::playtime::Session;
use crate::saves::mock::MockManifestHttp;
use crate::saves::{ManifestHttp, SaveEnv};
use crate::scan::ScanOutcome;
use crate::store::{Settings, Store};
use crate::watch::ProcInfo;

const COVERS_ENV: &str = "RESPAWN_MOCK_COVERS";
const DATA_DIR_ENV: &str = "RESPAWN_DATA_DIR";
const DEFAULT_PROCESS_LIFETIME: Duration = Duration::from_secs(90);

/// (source, key, title, exe slug)
const TABLE: &[(Source, &str, &str, &str)] = &[
    (Source::Steam, "1245620", "Elden Ring", "eldenring"),
    (Source::Steam, "730", "Counter-Strike 2", "cs2"),
    (Source::Steam, "1086940", "Baldur's Gate 3", "bg3"),
    (Source::Steam, "1091500", "Cyberpunk 2077", "cyberpunk2077"),
    (Source::Steam, "1145350", "Hades II", "hades2"),
    (
        Source::Steam,
        "292030",
        "The Witcher 3: Wild Hunt",
        "witcher3",
    ),
    (Source::Steam, "413150", "Stardew Valley", "stardewvalley"),
    (Source::Steam, "570", "Dota 2", "dota2"),
    (Source::Steam, "367520", "Hollow Knight", "hollowknight"),
    (Source::Steam, "620", "Portal 2", "portal2"),
    (Source::Steam, "105600", "Terraria", "terraria"),
    (Source::Steam, "553850", "Helldivers 2", "helldivers2"),
    (
        Source::Steam,
        "814380",
        "Sekiro: Shadows Die Twice",
        "sekiro",
    ),
    (Source::Steam, "1174180", "Red Dead Redemption 2", "rdr2"),
    (
        Source::Epic,
        "Fortnite",
        "Fortnite",
        "fortniteclient-win64-shipping",
    ),
    (Source::Epic, "Sugar", "Rocket League", "rocketleague"),
    (Source::Epic, "AlanWake2", "Alan Wake 2", "alanwake2"),
    (Source::Epic, "Control", "Control", "control_dx12"),
    (Source::Epic, "FallGuys", "Fall Guys", "fallguys_client"),
    (Source::Epic, "Celeste", "Celeste", "celeste"),
    (Source::Gog, "1771291483", "Disco Elysium", "discoelysium"),
    (
        Source::Gog,
        "1584823040",
        "Divinity: Original Sin 2",
        "eocapp",
    ),
    (
        Source::Gog,
        "1207658787",
        "Heroes of Might and Magic 3",
        "homm3hd",
    ),
    (Source::Gog, "1740143251", "Stray", "stray-win64-shipping"),
];

fn root_dir(source: Source) -> &'static str {
    match source {
        Source::Steam => r"C:\Program Files (x86)\Steam\steamapps\common",
        Source::Epic => r"C:\Program Files\Epic Games",
        Source::Gog => r"C:\GOG Games",
        Source::Ubisoft => r"C:\Program Files (x86)\Ubisoft\Ubisoft Game Launcher\games",
        Source::Battlenet => r"C:\Program Files (x86)",
        Source::Manual => r"C:\Games",
    }
}

fn mock_game(index: usize, covers: Option<&PathBuf>) -> Game {
    let (source, key, title, slug) = TABLE[index];
    let dir = format!(r"{}\{}", root_dir(source), title.replace(':', ""));
    let exe = format!(r"{dir}\{slug}.exe");
    let id = GameId::new(source, key);
    let launch = match source {
        Source::Steam => Launch::Uri(format!("steam://rungameid/{key}")),
        Source::Epic => Launch::Uri(format!(
            "com.epicgames.launcher://apps/mock%3A{key}%3A{key}?action=launch&silent=true"
        )),
        _ => Launch::Exe {
            path: PathBuf::from(&exe),
            args: Vec::new(),
            cwd: Some(PathBuf::from(&dir)),
        },
    };
    let local = covers
        .map(|d| d.join(format!("{}.jpg", id.as_str().replace(':', "_"))))
        .filter(|p| p.is_file());
    Game {
        id,
        source,
        title: title.to_string(),
        install_dir: Some(PathBuf::from(&dir)),
        exe: (source != Source::Steam).then(|| PathBuf::from(&exe)),
        launch,
        cover: Cover {
            local,
            remote: None,
        },
        size_bytes: Some((8 + (index as u64 * 37) % 90) * 1_000_000_000),
    }
}

/// 60 deterministic sessions inside the 30 days before `now`.
pub fn mock_sessions(now: u64) -> Vec<Session> {
    let mut out = Vec::with_capacity(60);
    let mut x: u64 = 0x2545_F491_4F6C_DD1D;
    for _ in 0..60 {
        x = x
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        let r = x >> 33;
        // Weighted towards the first few games.
        let idx = ((r % 24) * (r / 24 % 24) / 24) as usize;
        let (source, key, _, _) = TABLE[idx];
        let dur = 1200 + (r / 576) % (4 * 3600 - 1200);
        let back = (r / 7) % (30 * 86_400 - 5 * 3600) + 5 * 3600;
        let end = now.saturating_sub(back);
        out.push(Session {
            game: GameId::new(source, key),
            start: end.saturating_sub(dur),
            end,
        });
    }
    out.sort_by_key(|s| s.start);
    out
}

fn mock_audio_state() -> AudioState {
    let dev = |id: &str, name: &str, flow, is_default| AudioDevice {
        id: id.into(),
        name: name.into(),
        flow,
        is_default,
    };
    let sess = |pid, exe: &str, name: &str, volume| AudioSession {
        pid,
        exe_name: exe.into(),
        display_name: name.into(),
        device_id: "hs80".into(),
        volume,
        muted: false,
    };
    AudioState {
        devices: vec![
            dev("hs80", "HS80 RGB Wireless", Flow::Render, true),
            dev(
                "realtek",
                "Speakers (Realtek(R) Audio)",
                Flow::Render,
                false,
            ),
            dev(
                "nvidia",
                "ASUS VG27AQ (NVIDIA High Definition Audio)",
                Flow::Render,
                false,
            ),
            dev("hs80-mic", "HS80 Microphone", Flow::Capture, true),
        ],
        sessions: vec![
            sess(4001, "discord.exe", "Discord", 0.62),
            sess(4002, "chrome.exe", "Google Chrome", 0.8),
            sess(4003, "spotify.exe", "Spotify", 0.5),
            sess(4004, "steam.exe", "Steam", 1.0),
        ],
        ..AudioState::default()
    }
}

/// In-memory backend; clones share one state (see [`MockPlatform::audio`]).
pub struct MockAudio {
    state: Arc<Mutex<AudioState>>,
}

impl MockAudio {
    pub fn new(state: Arc<Mutex<AudioState>>) -> Self {
        MockAudio { state }
    }

    pub fn standalone(state: AudioState) -> Self {
        MockAudio {
            state: Arc::new(Mutex::new(state)),
        }
    }
}

impl AudioBackend for MockAudio {
    fn state(&mut self) -> Result<AudioState, AudioError> {
        Ok(self.state.lock().unwrap().clone())
    }

    fn apply(&mut self, action: &AudioAction) -> Result<(), AudioError> {
        self.state.lock().unwrap().apply_action(action)
    }
}

/// The mock platform never reaches the network.
struct NoNet;

impl GachaHttp for NoNet {
    fn get(&self, _url: &str) -> Result<HttpResponse, String> {
        Err("mock platform: no network".into())
    }
}

struct MockProc {
    info: ProcInfo,
    until: Instant,
}

pub struct MockPlatform {
    games: Vec<Game>,
    audio: Arc<Mutex<AudioState>>,
    system: MockSystem,
    procs: Mutex<Vec<MockProc>>,
    lifetime: Duration,
    data_dir: PathBuf,
    next_pid: AtomicU32,
    gacha_seed: bool,
    gacha_hints: Vec<(String, PathBuf)>,
    gacha_http: Arc<dyn GachaHttp>,
    hoyolab_http: Arc<dyn HoyoHttp>,
    hoyolab_secrets: Arc<dyn SecretStore>,
    saves_http: Arc<dyn ManifestHttp>,
    saves_env: Mutex<Option<SaveEnv>>,
}

impl Default for MockPlatform {
    fn default() -> Self {
        Self::new()
    }
}

impl MockPlatform {
    /// 24 games, fake audio devices, data dir from `RESPAWN_DATA_DIR` or the usual config dir.
    /// Covers come from `RESPAWN_MOCK_COVERS=<dir>` (`<id with ':' as '_'>.jpg`).
    pub fn new() -> Self {
        let covers = std::env::var_os(COVERS_ENV).map(PathBuf::from);
        let data_dir = std::env::var_os(DATA_DIR_ENV)
            .map(PathBuf::from)
            .unwrap_or_else(Store::default_dir);
        MockPlatform {
            games: (0..TABLE.len())
                .map(|i| mock_game(i, covers.as_ref()))
                .collect(),
            audio: Arc::new(Mutex::new(mock_audio_state())),
            system: MockSystem::new(),
            procs: Mutex::new(Vec::new()),
            lifetime: DEFAULT_PROCESS_LIFETIME,
            data_dir,
            next_pid: AtomicU32::new(9000),
            gacha_seed: true,
            gacha_hints: Vec::new(),
            gacha_http: Arc::new(NoNet),
            hoyolab_http: Arc::new(MockHoyoHttp::new()),
            hoyolab_secrets: Arc::new(MemorySecretStore::with(mock_cookie())),
            saves_http: Arc::new(MockManifestHttp::new()),
            saves_env: Mutex::new(None),
        }
    }

    /// Do not store the fake Gacha history (it is on by default so the UI has data).
    pub fn without_gacha_seed(mut self) -> Self {
        self.gacha_seed = false;
        self
    }

    /// Report `dir` as a place where Gacha folder detection may find game `key`.
    pub fn with_gacha_install(mut self, key: &str, dir: impl Into<PathBuf>) -> Self {
        self.gacha_hints.push((key.to_string(), dir.into()));
        self
    }

    /// Answer history API requests with `http` instead of failing (tests).
    pub fn with_gacha_http(mut self, http: Arc<dyn GachaHttp>) -> Self {
        self.gacha_http = http;
        self
    }

    /// Start signed out of HoYoLAB (it is signed in with a fake cookie by default so the UI has
    /// data).
    pub fn without_hoyolab_seed(mut self) -> Self {
        self.hoyolab_secrets = Arc::new(MemorySecretStore::new());
        self
    }

    /// Answer HoYoLAB requests with `http` instead of the built-in fake account (tests).
    pub fn with_hoyolab_http(mut self, http: Arc<dyn HoyoHttp>) -> Self {
        self.hoyolab_http = http;
        self
    }

    /// Use these folders for save paths instead of the fake ones under `<data dir>/mock-saves`.
    pub fn with_saves_env(mut self, env: SaveEnv) -> Self {
        self.saves_env = Mutex::new(Some(env));
        self
    }

    /// Answer manifest downloads with `http` instead of the built-in fake manifest (tests).
    pub fn with_saves_http(mut self, http: Arc<dyn ManifestHttp>) -> Self {
        self.saves_http = http;
        self
    }

    pub fn with_data_dir(mut self, dir: impl Into<PathBuf>) -> Self {
        self.data_dir = dir.into();
        self
    }

    /// How long a launched fake game keeps running (default 90 s).
    pub fn with_process_lifetime(mut self, d: Duration) -> Self {
        self.lifetime = d;
        self
    }

    pub fn games(&self) -> &[Game] {
        &self.games
    }

    /// Current fake audio state (for tests and the UI mock).
    pub fn audio_state(&self) -> AudioState {
        self.audio.lock().unwrap().clone()
    }

    /// The fake system the service sees through [`Platform::system`] (clones share state).
    pub fn mock_system(&self) -> MockSystem {
        self.system.clone()
    }

    /// Ends every fake game process now.
    pub fn stop_all(&self) {
        self.procs.lock().unwrap().clear();
        self.prune_sessions();
    }

    fn prune(&self) {
        let now = Instant::now();
        self.procs.lock().unwrap().retain(|p| p.until > now);
        self.prune_sessions();
    }

    /// Drops game audio sessions whose process is gone (pids >= 9000 are fake games).
    fn prune_sessions(&self) {
        let alive: Vec<u32> = self
            .procs
            .lock()
            .unwrap()
            .iter()
            .map(|p| p.info.pid)
            .collect();
        self.audio
            .lock()
            .unwrap()
            .sessions
            .retain(|s| s.pid < 9000 || alive.contains(&s.pid));
    }
}

impl Platform for MockPlatform {
    fn name(&self) -> &'static str {
        "mock"
    }

    fn scan(&self, _settings: &Settings) -> Vec<ScanOutcome> {
        [Source::Steam, Source::Epic, Source::Gog]
            .into_iter()
            .map(|s| ScanOutcome {
                games: self
                    .games
                    .iter()
                    .filter(|g| g.source == s)
                    .cloned()
                    .collect(),
                warnings: Vec::new(),
            })
            .collect()
    }

    fn launch(&self, launch: &Launch) -> Result<(), PlatformError> {
        let Some((index, game)) = self
            .games
            .iter()
            .enumerate()
            .find(|(_, g)| &g.launch == launch)
        else {
            return Err(PlatformError::Launch(format!(
                "unknown launch target {launch:?}"
            )));
        };
        log::info!("mock launch: {}", game.title);
        let slug = TABLE[index].3;
        let pid = self.next_pid.fetch_add(1, Ordering::Relaxed);
        let dir = game
            .install_dir
            .as_ref()
            .map(|d| d.to_string_lossy().into_owned())
            .unwrap_or_default();
        let exe = PathBuf::from(format!(r"{dir}\{slug}.exe"));
        self.procs.lock().unwrap().push(MockProc {
            info: ProcInfo { pid, exe },
            until: Instant::now() + self.lifetime,
        });
        let mut audio = self.audio.lock().unwrap();
        let device = audio
            .default_device(Flow::Render)
            .map(|d| d.id.clone())
            .unwrap_or_default();
        audio.sessions.push(AudioSession {
            pid,
            exe_name: format!("{slug}.exe"),
            display_name: game.title.clone(),
            device_id: device,
            volume: 1.0,
            muted: false,
        });
        Ok(())
    }

    fn processes(&self) -> Vec<ProcInfo> {
        self.prune();
        let mut v: Vec<ProcInfo> = self
            .procs
            .lock()
            .unwrap()
            .iter()
            .map(|p| p.info.clone())
            .collect();
        // A few ordinary processes so name watching has something to see.
        v.push(ProcInfo {
            pid: 4001,
            exe: PathBuf::from(r"C:\Users\me\AppData\Local\Discord\app\discord.exe"),
        });
        v.push(ProcInfo {
            pid: 4004,
            exe: PathBuf::from(r"C:\Program Files (x86)\Steam\steam.exe"),
        });
        v
    }

    fn audio(&self) -> Box<dyn AudioBackend> {
        Box::new(MockAudio::new(self.audio.clone()))
    }

    fn system(&self) -> Box<dyn SystemBackend> {
        Box::new(self.system.clone())
    }

    fn gacha_install_hints(&self, game: &'static GachaGame) -> Vec<PathBuf> {
        self.gacha_hints
            .iter()
            .filter(|(k, _)| k == game.key)
            .map(|(_, p)| p.clone())
            .collect()
    }

    fn gacha_http(&self) -> Arc<dyn GachaHttp> {
        self.gacha_http.clone()
    }

    fn hoyolab_http(&self) -> Arc<dyn HoyoHttp> {
        self.hoyolab_http.clone()
    }

    fn hoyolab_secrets(&self) -> Arc<dyn SecretStore> {
        self.hoyolab_secrets.clone()
    }

    fn gacha_mock_archives(&self) -> Vec<Archive> {
        if self.gacha_seed {
            crate::gacha::mock::mock_archives()
        } else {
            Vec::new()
        }
    }

    /// Fake folders with a few fake saves, made on first use under `<data dir>/mock-saves`.
    fn saves_env(&self) -> SaveEnv {
        self.saves_env
            .lock()
            .unwrap()
            .get_or_insert_with(|| crate::saves::mock::seed(&self.data_dir.join("mock-saves")))
            .clone()
    }

    fn saves_default_root(&self) -> PathBuf {
        match &*self.saves_env.lock().unwrap() {
            Some(env) => env.default_backup_root(),
            None => self
                .data_dir
                .join("mock-saves/home/Documents/Respawn Backups"),
        }
    }

    fn saves_http(&self) -> Arc<dyn ManifestHttp> {
        self.saves_http.clone()
    }

    fn data_dir(&self) -> PathBuf {
        self.data_dir.clone()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn has_24_unique_games() {
        let p = MockPlatform::new();
        assert_eq!(p.games().len(), 24);
        let mut ids: Vec<_> = p.games().iter().map(|g| g.id.clone()).collect();
        ids.sort();
        ids.dedup();
        assert_eq!(ids.len(), 24);
        assert_eq!(
            p.scan(&Settings::default())
                .iter()
                .map(|s| s.games.len())
                .sum::<usize>(),
            24
        );
    }

    #[test]
    fn sessions_are_deterministic_and_in_range() {
        let now = 1_800_000_000;
        let a = mock_sessions(now);
        assert_eq!(a, mock_sessions(now));
        assert_eq!(a.len(), 60);
        assert!(
            a.iter()
                .all(|s| s.start < s.end && s.end <= now && s.end >= now - 30 * 86_400)
        );
        let ids: std::collections::HashSet<_> = a.iter().map(|s| s.game.clone()).collect();
        assert!(ids.len() >= 4);
    }

    #[test]
    fn launch_adds_process_and_audio_session_until_stopped() {
        let p = MockPlatform::new();
        let g = p.games()[0].clone();
        p.launch(&g.launch).unwrap();
        let procs = p.processes();
        assert!(
            procs
                .iter()
                .any(|x| x.exe.to_string_lossy().ends_with("eldenring.exe"))
        );
        assert!(
            p.audio_state()
                .sessions
                .iter()
                .any(|s| s.exe_name == "eldenring.exe")
        );
        p.stop_all();
        assert!(
            !p.processes()
                .iter()
                .any(|x| x.exe.to_string_lossy().ends_with("eldenring.exe"))
        );
        assert!(
            !p.audio_state()
                .sessions
                .iter()
                .any(|s| s.exe_name == "eldenring.exe")
        );
        assert!(p.launch(&Launch::Uri("nope".into())).is_err());
    }

    #[test]
    fn process_expires() {
        let p = MockPlatform::new().with_process_lifetime(Duration::from_millis(0));
        p.launch(&p.games()[1].launch.clone()).unwrap();
        assert!(
            !p.processes()
                .iter()
                .any(|x| x.exe.to_string_lossy().ends_with("cs2.exe"))
        );
    }

    #[test]
    fn audio_backends_share_state() {
        let p = MockPlatform::new();
        let mut a = p.audio();
        a.apply(&AudioAction::SetDefault {
            device_id: "realtek".into(),
            flow: Flow::Render,
        })
        .unwrap();
        assert_eq!(
            p.audio()
                .state()
                .unwrap()
                .default_device(Flow::Render)
                .unwrap()
                .id,
            "realtek"
        );
        assert!(
            a.apply(&AudioAction::SetDefault {
                device_id: "zzz".into(),
                flow: Flow::Render
            })
            .is_err()
        );
    }
}
