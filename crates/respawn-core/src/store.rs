//! JSON files in the data directory. Writes go to a temp file then rename; a file that does
//! not parse is renamed to `.bak` and the defaults are used.

use std::collections::HashMap;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};

use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::audio::{AudioProfile, RestorePoint};
use crate::gamemode::{GameModeConfig, GameModeRestore};
use crate::library::Sort;
use crate::model::{Game, GameId, GameMeta, Source};
use crate::playtime::Session;
use crate::scan::ScanOutcome;

const SETTINGS: &str = "settings.json";
const META: &str = "library-meta.json";
const CACHE: &str = "library-cache.json";
const PROFILES: &str = "profiles.json";
const RESTORE: &str = "restore-point.json";
const SESSIONS: &str = "sessions.jsonl";
const MANUAL_GAMES: &str = "manual-games.json";
const GAME_MODE: &str = "game-mode.json";
const GAME_MODE_RESTORE: &str = "game-mode-restore.json";

pub const POLL_SECS_RANGE: std::ops::RangeInclusive<u32> = 2..=10;

#[derive(Debug, Error)]
pub enum StoreError {
    #[error("io: {0}")]
    Io(#[from] std::io::Error),
    #[error("json: {0}")]
    Json(#[from] serde_json::Error),
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub version: u32,
    /// `None` follows the system language.
    pub language: Option<String>,
    pub steam_root: Option<PathBuf>,
    /// Process poll interval, 2..=10.
    pub poll_secs: u32,
    pub close_to_tray: bool,
    pub start_with_windows: bool,
    pub sort: Sort,
    pub filter_source: Option<Source>,
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            version: 1,
            language: None,
            steam_root: None,
            poll_secs: 3,
            close_to_tray: true,
            start_with_windows: false,
            sort: Sort::Recent,
            filter_source: None,
        }
    }
}

impl Settings {
    pub fn sanitized(mut self) -> Self {
        self.poll_secs = self
            .poll_secs
            .clamp(*POLL_SECS_RANGE.start(), *POLL_SECS_RANGE.end());
        self
    }
}

#[derive(Clone, Debug)]
pub struct Store {
    dir: PathBuf,
}

impl Store {
    pub fn new(dir: impl Into<PathBuf>) -> Self {
        Store { dir: dir.into() }
    }

    /// `<config dir>/Respawn`.
    pub fn default_dir() -> PathBuf {
        dirs::config_dir()
            .unwrap_or_else(std::env::temp_dir)
            .join("Respawn")
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    fn path(&self, name: &str) -> PathBuf {
        self.dir.join(name)
    }

    fn read<T: DeserializeOwned + Default>(&self, name: &str) -> T {
        self.read_opt(name).unwrap_or_default()
    }

    fn read_opt<T: DeserializeOwned>(&self, name: &str) -> Option<T> {
        let path = self.path(name);
        let text = match fs::read_to_string(&path) {
            Ok(t) => t,
            Err(e) => {
                if e.kind() != std::io::ErrorKind::NotFound {
                    log::warn!("cannot read {}: {e}", path.display());
                }
                return None;
            }
        };
        match serde_json::from_str(&text) {
            Ok(v) => Some(v),
            Err(e) => {
                let bak = path.with_extension("json.bak");
                log::warn!(
                    "{} is corrupt ({e}); moved to {}",
                    path.display(),
                    bak.display()
                );
                let _ = fs::rename(&path, &bak);
                None
            }
        }
    }

    fn write<T: Serialize + ?Sized>(&self, name: &str, value: &T) -> Result<(), StoreError> {
        fs::create_dir_all(&self.dir)?;
        let tmp = self.path(&format!("{name}.tmp"));
        fs::write(&tmp, serde_json::to_vec_pretty(value)?)?;
        fs::rename(&tmp, self.path(name))?;
        Ok(())
    }

    pub fn load_settings(&self) -> Settings {
        self.read::<Settings>(SETTINGS).sanitized()
    }
    pub fn save_settings(&self, s: &Settings) -> Result<(), StoreError> {
        self.write(SETTINGS, s)
    }

    pub fn load_meta(&self) -> HashMap<GameId, GameMeta> {
        self.read(META)
    }
    pub fn save_meta(&self, m: &HashMap<GameId, GameMeta>) -> Result<(), StoreError> {
        self.write(META, m)
    }

    /// Result of the last scan, so the app can show the library at once.
    pub fn load_library_cache(&self) -> Vec<ScanOutcome> {
        self.read(CACHE)
    }
    pub fn save_library_cache(&self, scans: &[ScanOutcome]) -> Result<(), StoreError> {
        self.write(CACHE, scans)
    }

    pub fn load_profiles(&self) -> Vec<AudioProfile> {
        self.read(PROFILES)
    }
    pub fn save_profiles(&self, p: &[AudioProfile]) -> Result<(), StoreError> {
        self.write(PROFILES, p)
    }

    pub fn load_restore_point(&self) -> Option<RestorePoint> {
        self.read_opt(RESTORE)
    }
    pub fn save_restore_point(&self, r: &RestorePoint) -> Result<(), StoreError> {
        self.write(RESTORE, r)
    }
    pub fn clear_restore_point(&self) {
        let _ = fs::remove_file(self.path(RESTORE));
    }

    /// Games the user added by hand; the service merges them into every scan.
    pub fn load_manual_games(&self) -> Vec<Game> {
        self.read(MANUAL_GAMES)
    }
    pub fn save_manual_games(&self, g: &[Game]) -> Result<(), StoreError> {
        self.write(MANUAL_GAMES, g)
    }

    pub fn load_game_mode(&self) -> GameModeConfig {
        self.read(GAME_MODE)
    }
    pub fn save_game_mode(&self, c: &GameModeConfig) -> Result<(), StoreError> {
        self.write(GAME_MODE, c)
    }

    /// Present only while Game Mode has changed something that is not undone yet.
    pub fn load_game_mode_restore(&self) -> Option<GameModeRestore> {
        self.read_opt(GAME_MODE_RESTORE)
    }
    pub fn save_game_mode_restore(&self, r: &GameModeRestore) -> Result<(), StoreError> {
        self.write(GAME_MODE_RESTORE, r)
    }
    pub fn clear_game_mode_restore(&self) {
        let _ = fs::remove_file(self.path(GAME_MODE_RESTORE));
    }

    pub fn append_session(&self, s: &Session) -> Result<(), StoreError> {
        fs::create_dir_all(&self.dir)?;
        let mut f = OpenOptions::new()
            .create(true)
            .append(true)
            .open(self.path(SESSIONS))?;
        let mut line = serde_json::to_string(s)?;
        line.push('\n');
        f.write_all(line.as_bytes())?;
        Ok(())
    }

    /// Bad lines are skipped.
    pub fn load_sessions(&self) -> Vec<Session> {
        let Ok(text) = fs::read_to_string(self.path(SESSIONS)) else {
            return Vec::new();
        };
        text.lines()
            .filter_map(|l| serde_json::from_str(l).ok())
            .collect()
    }

    /// Whether `sessions.jsonl` exists (the app seeds mock history only on a fresh dir).
    pub fn has_sessions_file(&self) -> bool {
        self.path(SESSIONS).exists()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::audio::{AppVolume, Trigger};

    #[test]
    fn settings_round_trip_and_defaults() {
        let t = tempfile::tempdir().unwrap();
        let s = Store::new(t.path().join("nested"));
        assert_eq!(s.load_settings(), Settings::default());
        let x = Settings {
            language: Some("vi".into()),
            sort: Sort::Playtime,
            filter_source: Some(Source::Gog),
            steam_root: Some(PathBuf::from("/s")),
            ..Default::default()
        };
        s.save_settings(&x).unwrap();
        assert_eq!(s.load_settings(), x);
        assert!(!t.path().join("nested/settings.json.tmp").exists());
    }

    #[test]
    fn poll_secs_is_clamped_and_partial_files_fill_defaults() {
        let t = tempfile::tempdir().unwrap();
        fs::write(
            t.path().join(SETTINGS),
            r#"{"poll_secs": 99, "language": "en"}"#,
        )
        .unwrap();
        let st = Store::new(t.path()).load_settings();
        assert_eq!(st.poll_secs, 10);
        assert_eq!(st.language.as_deref(), Some("en"));
        assert!(st.close_to_tray);
    }

    #[test]
    fn corrupt_file_goes_to_bak() {
        let t = tempfile::tempdir().unwrap();
        fs::write(t.path().join(PROFILES), "{{{").unwrap();
        let s = Store::new(t.path());
        assert!(s.load_profiles().is_empty());
        assert!(t.path().join("profiles.json.bak").exists());
        assert!(!t.path().join(PROFILES).exists());
    }

    #[test]
    fn meta_profiles_cache_restore_round_trip() {
        let t = tempfile::tempdir().unwrap();
        let s = Store::new(t.path());
        let mut m = HashMap::new();
        m.insert(
            GameId("steam:1".into()),
            GameMeta {
                favorite: true,
                ..Default::default()
            },
        );
        s.save_meta(&m).unwrap();
        assert_eq!(s.load_meta(), m);

        let p = vec![AudioProfile {
            id: "p".into(),
            name: "P".into(),
            enabled: true,
            trigger: Trigger::Game(GameId("steam:1".into())),
            output: Some("d".into()),
            input: None,
            volumes: vec![AppVolume {
                exe_name: "a.exe".into(),
                volume: 0.5,
                muted: Some(true),
            }],
            restore_on_exit: true,
        }];
        s.save_profiles(&p).unwrap();
        assert_eq!(s.load_profiles(), p);

        let c = vec![ScanOutcome {
            games: vec![],
            warnings: vec!["w".into()],
        }];
        s.save_library_cache(&c).unwrap();
        assert_eq!(s.load_library_cache(), c);

        assert!(s.load_restore_point().is_none());
        let rp = RestorePoint {
            default_render: crate::audio::RoleDefaults::all("x"),
            ..Default::default()
        };
        s.save_restore_point(&rp).unwrap();
        assert_eq!(s.load_restore_point(), Some(rp));
        s.clear_restore_point();
        assert!(s.load_restore_point().is_none());
    }

    #[test]
    fn manual_games_and_game_mode_round_trip() {
        use crate::gamemode::HdrChoice;
        let t = tempfile::tempdir().unwrap();
        let s = Store::new(t.path());
        assert!(s.load_manual_games().is_empty());
        let games = vec![
            crate::manual_game_from_exe(Path::new(r"C:\G\a.exe"), Some("A".into())),
            crate::manual_game_from_exe(Path::new(r"C:\G\b.exe"), None),
        ];
        s.save_manual_games(&games).unwrap();
        assert_eq!(s.load_manual_games(), games);

        assert_eq!(s.load_game_mode(), GameModeConfig::default());
        let c = GameModeConfig {
            enabled: true,
            hdr: HdrChoice::On,
            close_apps: vec!["chrome.exe".into()],
            ..Default::default()
        };
        s.save_game_mode(&c).unwrap();
        assert_eq!(s.load_game_mode(), c);

        assert!(s.load_game_mode_restore().is_none());
        let r = GameModeRestore {
            power_plan: Some("g".into()),
            hdr: vec![("d".into(), true)],
            closed: vec![PathBuf::from("x.exe")],
            throttled: vec![7],
        };
        s.save_game_mode_restore(&r).unwrap();
        assert_eq!(s.load_game_mode_restore(), Some(r));
        s.clear_game_mode_restore();
        assert!(s.load_game_mode_restore().is_none());
    }

    #[test]
    fn sessions_append_and_skip_bad_lines() {
        let t = tempfile::tempdir().unwrap();
        let s = Store::new(t.path());
        assert!(!s.has_sessions_file());
        let a = Session {
            game: GameId("a".into()),
            start: 1,
            end: 2,
        };
        let b = Session {
            game: GameId("b".into()),
            start: 3,
            end: 4,
        };
        s.append_session(&a).unwrap();
        fs::OpenOptions::new()
            .append(true)
            .open(t.path().join(SESSIONS))
            .unwrap()
            .write_all(b"garbage\n")
            .unwrap();
        s.append_session(&b).unwrap();
        assert_eq!(s.load_sessions(), [a, b]);
        assert!(s.has_sessions_file());
    }
}
