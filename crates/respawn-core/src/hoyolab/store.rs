//! Settings and bookkeeping on disk: `<data>/hoyolab-state.json`. The cookie is not in it (see
//! `secret.rs`); this file holds only what is safe to read: per-game switches, which request
//! variant worked, and the last check-in result of each game. Writes go to a temp file, then
//! rename.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use super::checkin::CheckInResult;
use super::client::Variant;
use super::games::HoyolabGame;
use super::schedule::NotifyConfig;
use crate::store::StoreError;

const FILE: &str = "hoyolab-state.json";
const SCHEMA: u32 = 1;
/// The key of the variant that fetched the account list (the games use their own key).
pub const ROLES_KEY: &str = "roles";

/// The switches of one game. Every automatic action except the tray notice on stamina is off
/// until the user turns it on.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct GameConfig {
    /// Tray notice when stamina reaches the threshold.
    pub notify_stamina: bool,
    /// The threshold; `None` is the game's default (180 / 220 / 220).
    pub threshold: Option<u32>,
    /// Tray notice when every expedition is done.
    pub notify_expeditions: bool,
    /// Tray notice at 20:00 local time when the daily tasks are not done.
    pub daily_reminder: bool,
    /// Check in by itself every day. Off by default: HoYoverse is strict about automation.
    pub auto_checkin: bool,
}

impl Default for GameConfig {
    fn default() -> Self {
        GameConfig {
            notify_stamina: true,
            threshold: None,
            notify_expeditions: false,
            daily_reminder: false,
            auto_checkin: false,
        }
    }
}

impl GameConfig {
    /// The threshold in use: the chosen one, kept between 1 and the stamina cap.
    pub fn threshold_for(&self, game: &HoyolabGame) -> u32 {
        self.threshold
            .unwrap_or(game.default_threshold)
            .clamp(1, game.stamina_max)
    }

    pub fn notify_config(&self, game: &HoyolabGame) -> NotifyConfig {
        NotifyConfig {
            threshold: self.notify_stamina.then(|| self.threshold_for(game)),
            expeditions: self.notify_expeditions,
            daily_reminder: self.daily_reminder,
        }
    }

    /// Puts a threshold from the outside inside the allowed range.
    pub fn sanitized(mut self, game: &HoyolabGame) -> GameConfig {
        if let Some(t) = self.threshold {
            self.threshold = Some(t.clamp(1, game.stamina_max));
        }
        self
    }
}

/// The last result that settled a server day.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CheckInRecord {
    /// Server day number (see `schedule::server_day`).
    pub day: i64,
    /// The same day as `YYYY-MM-DD`, for people reading the file.
    pub date: String,
    pub result: CheckInResult,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct StateFile {
    pub schema: u32,
    pub config: BTreeMap<String, GameConfig>,
    /// The request variant that worked, per game (and [`ROLES_KEY`]).
    pub variants: BTreeMap<String, Variant>,
    pub checkin: BTreeMap<String, CheckInRecord>,
}

impl StateFile {
    pub fn config(&self, key: &str) -> GameConfig {
        self.config.get(key).cloned().unwrap_or_default()
    }
}

#[derive(Clone, Debug)]
pub struct HoyolabStore {
    path: PathBuf,
}

impl HoyolabStore {
    pub fn new(data_dir: &Path) -> HoyolabStore {
        HoyolabStore {
            path: data_dir.join(FILE),
        }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn load(&self) -> StateFile {
        let text = match fs::read_to_string(&self.path) {
            Ok(t) => t,
            Err(e) => {
                if e.kind() != std::io::ErrorKind::NotFound {
                    log::warn!("cannot read {}: {e}", self.path.display());
                }
                return StateFile::default();
            }
        };
        match serde_json::from_str(&text) {
            Ok(f) => f,
            Err(e) => {
                let mut bak = self.path.as_os_str().to_owned();
                bak.push(".bak");
                log::warn!("{} is corrupt ({e}); moved aside", self.path.display());
                let _ = fs::rename(&self.path, PathBuf::from(bak));
                StateFile::default()
            }
        }
    }

    pub fn save(&self, file: &StateFile) -> Result<(), StoreError> {
        if let Some(dir) = self.path.parent() {
            fs::create_dir_all(dir)?;
        }
        let mut tmp = self.path.as_os_str().to_owned();
        tmp.push(".tmp");
        let tmp = PathBuf::from(tmp);
        let mut file = file.clone();
        file.schema = SCHEMA;
        fs::write(&tmp, serde_json::to_vec_pretty(&file)?)?;
        fs::rename(&tmp, &self.path)?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::super::games::game_by_key;
    use super::*;

    #[test]
    fn defaults_follow_the_plan() {
        let c = GameConfig::default();
        assert!(c.notify_stamina && !c.auto_checkin && !c.daily_reminder && !c.notify_expeditions);
        for (key, th) in [("hk4e", 180), ("hkrpg", 220), ("nap", 220)] {
            let g = game_by_key(key).unwrap();
            assert_eq!(c.threshold_for(g), th);
            assert_eq!(c.notify_config(g).threshold, Some(th));
        }
    }

    #[test]
    fn threshold_is_kept_in_range_and_can_be_off() {
        let g = game_by_key("hk4e").unwrap();
        let c = GameConfig {
            threshold: Some(500),
            ..GameConfig::default()
        }
        .sanitized(g);
        assert_eq!(c.threshold, Some(200));
        let c = GameConfig {
            threshold: Some(0),
            ..GameConfig::default()
        }
        .sanitized(g);
        assert_eq!(c.threshold_for(g), 1);
        let off = GameConfig {
            notify_stamina: false,
            ..GameConfig::default()
        };
        assert_eq!(off.notify_config(g).threshold, None);
    }

    #[test]
    fn state_round_trip_and_missing_fields() {
        let dir = tempfile::tempdir().unwrap();
        let store = HoyolabStore::new(dir.path());
        assert_eq!(store.load(), StateFile::default());
        let mut f = StateFile::default();
        f.config.insert(
            "hk4e".into(),
            GameConfig {
                auto_checkin: true,
                ..GameConfig::default()
            },
        );
        f.variants.insert("hk4e".into(), Variant::GenshinPy);
        f.checkin.insert(
            "hk4e".into(),
            CheckInRecord {
                day: 20_000,
                date: "2024-10-04".into(),
                result: CheckInResult::NeedsVerification,
            },
        );
        store.save(&f).unwrap();
        let back = store.load();
        assert!(back.config("hk4e").auto_checkin);
        assert_eq!(back.variants["hk4e"], Variant::GenshinPy);
        assert_eq!(
            back.checkin["hk4e"].result,
            CheckInResult::NeedsVerification
        );
        // Unknown game: defaults. An older file without some fields still loads.
        assert_eq!(back.config("nap"), GameConfig::default());
        fs::write(store.path(), r#"{"config":{"nap":{"auto_checkin":true}}}"#).unwrap();
        let old = store.load();
        assert!(old.config("nap").auto_checkin && old.config("nap").notify_stamina);
    }

    #[test]
    fn corrupt_file_is_moved_aside() {
        let dir = tempfile::tempdir().unwrap();
        let store = HoyolabStore::new(dir.path());
        fs::write(store.path(), "{nope").unwrap();
        assert_eq!(store.load(), StateFile::default());
        assert!(dir.path().join("hoyolab-state.json.bak").exists());
    }

    #[test]
    fn the_file_never_holds_cookie_text() {
        // Structural check: nothing in the model can carry a cookie.
        let json = serde_json::to_string(&StateFile::default()).unwrap();
        assert!(!json.contains("ltoken") && !json.contains("cookie"));
    }
}
