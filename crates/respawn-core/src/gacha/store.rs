//! Wish history on disk: `<data>/gacha/<game>-<uid>.json` per account and
//! `<data>/gacha/state.json` for the sync bookkeeping. Writes go to a temp file, then rename.
//! The state file keeps the hash of the last authkey used, never the key.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use super::games::{GachaGame, game_by_key};
use crate::store::StoreError;

const STATE: &str = "state.json";
const SCHEMA: u32 = 1;

/// One pull as the history API returns it. Numbers that the API sends as strings are kept as
/// strings where they are only identifiers (`id`, `item_id`, `gacha_id`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct GachaItem {
    /// Unique per pull, ascending in time. A decimal string; compare with [`GachaItem::id_num`].
    pub id: String,
    pub gacha_type: u32,
    /// Empty for Genshin: its API does not send it.
    #[serde(default)]
    pub item_id: String,
    pub name: String,
    #[serde(default)]
    pub item_type: String,
    pub rank_type: u8,
    /// `YYYY-MM-DD HH:MM:SS` in the server's time zone, exactly as received.
    pub time: String,
    /// Star Rail only.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gacha_id: Option<String>,
}

impl GachaItem {
    pub fn id_num(&self) -> u64 {
        self.id.parse().unwrap_or(0)
    }
}

/// All pulls of one account of one game.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Archive {
    pub schema: u32,
    pub game: String,
    pub uid: String,
    /// Server time zone, hours from UTC (see [`timezone_for_uid`]).
    pub timezone: i32,
    pub lang: String,
    /// Sorted by id, no duplicates.
    pub items: Vec<GachaItem>,
}

impl Archive {
    pub fn new(game: &str, uid: &str, lang: &str) -> Archive {
        Archive {
            schema: SCHEMA,
            game: game.to_string(),
            uid: uid.to_string(),
            timezone: timezone_for_uid(uid),
            lang: lang.to_string(),
            items: Vec::new(),
        }
    }

    /// Adds the items that are not stored yet and keeps the list sorted. Returns how many were
    /// new. An item with a known id is left as it is.
    pub fn merge(&mut self, incoming: impl IntoIterator<Item = GachaItem>) -> usize {
        let before = self.items.len();
        let mut seen: std::collections::HashSet<u64> =
            self.items.iter().map(GachaItem::id_num).collect();
        for item in incoming {
            if seen.insert(item.id_num()) {
                self.items.push(item);
            }
        }
        self.items.sort_by_key(GachaItem::id_num);
        self.items.len() - before
    }

    /// Largest stored id among the items that `game` asks for with banner `code`.
    pub fn max_id_for(&self, game: &GachaGame, code: u32) -> u64 {
        self.items
            .iter()
            .filter(|i| game.query_code(i.gacha_type) == code)
            .map(GachaItem::id_num)
            .max()
            .unwrap_or(0)
    }
}

/// Server time zone by the first digit of the UID: 6 America, 7 Europe, anything else Asia
/// (Starward `GenshinGachaService.cs:143-149`; the SAR/TW server shares Asia).
pub fn timezone_for_uid(uid: &str) -> i32 {
    match uid.chars().next() {
        Some('6') => -5,
        Some('7') => 1,
        _ => 8,
    }
}

/// A UID from the API goes into a file name: digits only.
pub fn valid_uid(uid: &str) -> bool {
    (1..=16).contains(&uid.len()) && uid.bytes().all(|b| b.is_ascii_digit())
}

/// Bookkeeping for one game.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct GameState {
    /// Folder the user picked; wins over auto-detection.
    pub user_dir: Option<PathBuf>,
    /// Folder auto-detection found last time.
    pub install_dir: Option<PathBuf>,
    /// Unix seconds of the `data_2` file when the URL was last read.
    pub last_mtime: Option<u64>,
    /// Hash of the authkey of the last sync attempt that got an answer from the server.
    pub last_key_hash: Option<String>,
    /// Unix seconds of the last successful sync.
    pub last_ok: Option<u64>,
    pub last_error: Option<String>,
    /// Unix seconds of the last "open the history page" tray reminder.
    pub last_reminder: Option<u64>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct StateFile {
    pub schema: u32,
    pub games: BTreeMap<String, GameState>,
}

impl StateFile {
    pub fn game(&self, key: &str) -> GameState {
        self.games.get(key).cloned().unwrap_or_default()
    }

    pub fn game_mut(&mut self, key: &str) -> &mut GameState {
        self.games.entry(key.to_string()).or_default()
    }
}

#[derive(Clone, Debug)]
pub struct GachaStore {
    dir: PathBuf,
}

impl GachaStore {
    /// `data_dir` is the app data folder; files go in its `gacha` subfolder.
    pub fn new(data_dir: &Path) -> GachaStore {
        GachaStore {
            dir: data_dir.join("gacha"),
        }
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    fn archive_path(&self, game: &str, uid: &str) -> PathBuf {
        self.dir.join(format!("{game}-{uid}.json"))
    }

    fn write<T: Serialize + ?Sized>(&self, path: &Path, value: &T) -> Result<(), StoreError> {
        fs::create_dir_all(&self.dir)?;
        let mut tmp = path.as_os_str().to_owned();
        tmp.push(".tmp");
        let tmp = PathBuf::from(tmp);
        fs::write(&tmp, serde_json::to_vec(value)?)?;
        fs::rename(&tmp, path)?;
        Ok(())
    }

    fn read<T: serde::de::DeserializeOwned>(&self, path: &Path) -> Option<T> {
        let text = match fs::read_to_string(path) {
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
                let mut bak = path.as_os_str().to_owned();
                bak.push(".bak");
                log::warn!("{} is corrupt ({e}); moved aside", path.display());
                let _ = fs::rename(path, PathBuf::from(bak));
                None
            }
        }
    }

    /// UIDs that have a file for `game`, sorted.
    pub fn uids(&self, game: &str) -> Vec<String> {
        let Ok(rd) = fs::read_dir(&self.dir) else {
            return Vec::new();
        };
        let prefix = format!("{game}-");
        let mut out: Vec<String> = rd
            .filter_map(Result::ok)
            .filter_map(|e| {
                let name = e.file_name().into_string().ok()?;
                let uid = name.strip_prefix(&prefix)?.strip_suffix(".json")?;
                valid_uid(uid).then(|| uid.to_string())
            })
            .collect();
        out.sort();
        out
    }

    pub fn load(&self, game: &str, uid: &str) -> Option<Archive> {
        if !valid_uid(uid) || game_by_key(game).is_none() {
            return None;
        }
        let mut a: Archive = self.read(&self.archive_path(game, uid))?;
        // A hand-edited or old file: keep the invariant the stats rely on.
        a.items.sort_by_key(GachaItem::id_num);
        a.items.dedup_by_key(|i| i.id_num());
        Some(a)
    }

    pub fn save(&self, archive: &Archive) -> Result<(), StoreError> {
        let bad = || {
            StoreError::Io(std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                "bad game or uid",
            ))
        };
        if !valid_uid(&archive.uid) || game_by_key(&archive.game).is_none() {
            return Err(bad());
        }
        self.write(&self.archive_path(&archive.game, &archive.uid), archive)
    }

    pub fn load_state(&self) -> StateFile {
        self.read(&self.dir.join(STATE)).unwrap_or_default()
    }

    pub fn save_state(&self, state: &StateFile) -> Result<(), StoreError> {
        let mut s = state.clone();
        s.schema = SCHEMA;
        self.write(&self.dir.join(STATE), &s)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gacha::testutil::item;

    #[test]
    fn timezone_follows_first_uid_digit() {
        assert_eq!(timezone_for_uid("612345678"), -5);
        assert_eq!(timezone_for_uid("712345678"), 1);
        assert_eq!(timezone_for_uid("812345678"), 8);
        assert_eq!(timezone_for_uid("1012345678"), 8);
        assert_eq!(timezone_for_uid(""), 8);
    }

    #[test]
    fn merge_dedups_by_id_and_sorts_numerically() {
        let mut a = Archive::new("hk4e", "800000001", "en-us");
        assert_eq!(a.merge([item(9, 301, 3), item(100, 301, 3)]), 2);
        // 9 < 100 numerically although "100" < "9" as text.
        assert_eq!(a.items[0].id, "9");
        assert_eq!(a.merge([item(100, 301, 5), item(50, 301, 3)]), 1);
        let ids: Vec<&str> = a.items.iter().map(|i| i.id.as_str()).collect();
        assert_eq!(ids, ["9", "50", "100"]);
        // The stored copy of a known id is kept.
        assert_eq!(a.items[2].rank_type, 3);
        assert_eq!(a.merge([]), 0);
    }

    #[test]
    fn max_id_counts_genshin_400_under_301() {
        let game = game_by_key("hk4e").unwrap();
        let mut a = Archive::new("hk4e", "800000001", "en-us");
        a.merge([item(5, 301, 3), item(8, 400, 3), item(9, 302, 3)]);
        assert_eq!(a.max_id_for(game, 301), 8);
        assert_eq!(a.max_id_for(game, 302), 9);
        assert_eq!(a.max_id_for(game, 200), 0);
    }

    #[test]
    fn archive_round_trips_and_lists_uids() {
        let dir = tempfile::tempdir().unwrap();
        let store = GachaStore::new(dir.path());
        assert!(store.uids("hk4e").is_empty());
        let mut a = Archive::new("hk4e", "800000001", "en-us");
        a.merge([item(2, 301, 5), item(1, 301, 3)]);
        store.save(&a).unwrap();
        let mut b = Archive::new("hkrpg", "700000002", "en-us");
        b.merge([item(3, 11, 4)]);
        store.save(&b).unwrap();
        assert_eq!(store.uids("hk4e"), ["800000001"]);
        assert_eq!(store.uids("hkrpg"), ["700000002"]);
        assert_eq!(store.load("hk4e", "800000001").unwrap(), a);
        assert!(store.load("hk4e", "999").is_none());
        // No temp file left behind.
        let leftovers = std::fs::read_dir(store.dir())
            .unwrap()
            .filter_map(Result::ok)
            .filter(|e| e.file_name().to_string_lossy().ends_with(".tmp"))
            .count();
        assert_eq!(leftovers, 0);
    }

    #[test]
    fn uid_from_the_api_cannot_escape_the_folder() {
        let dir = tempfile::tempdir().unwrap();
        let store = GachaStore::new(dir.path());
        assert!(!valid_uid("../x"));
        assert!(!valid_uid(""));
        assert!(valid_uid("800000001"));
        let a = Archive::new("hk4e", "../evil", "en-us");
        assert!(store.save(&a).is_err());
        assert!(store.load("hk4e", "../evil").is_none());
    }

    #[test]
    fn corrupt_archive_is_set_aside() {
        let dir = tempfile::tempdir().unwrap();
        let store = GachaStore::new(dir.path());
        std::fs::create_dir_all(store.dir()).unwrap();
        std::fs::write(store.dir().join("hk4e-800000001.json"), "{ nope").unwrap();
        assert!(store.load("hk4e", "800000001").is_none());
        assert!(store.dir().join("hk4e-800000001.json.bak").is_file());
    }

    #[test]
    fn state_round_trips_and_stores_only_a_hash() {
        let dir = tempfile::tempdir().unwrap();
        let store = GachaStore::new(dir.path());
        assert_eq!(store.load_state(), StateFile::default());
        let mut s = StateFile::default();
        let g = s.game_mut("nap");
        g.last_key_hash = Some("00ff".into());
        g.last_ok = Some(5);
        g.user_dir = Some(PathBuf::from("D:/Games/ZZZ"));
        store.save_state(&s).unwrap();
        let back = store.load_state();
        assert_eq!(back.game("nap").last_ok, Some(5));
        assert_eq!(
            back.game("nap").user_dir,
            Some(PathBuf::from("D:/Games/ZZZ"))
        );
        assert_eq!(back.game("hk4e"), GameState::default());
    }
}
