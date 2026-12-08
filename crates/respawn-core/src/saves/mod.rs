//! Save game backup (M5). The manifest says where each game keeps its saves ([`manifest`]),
//! [`resolve`] turns that into files, [`backup`] zips them, [`restore`] puts them back, and the
//! [`SavesHub`] runs it all on a worker thread for the service.
//!
//! Off by default: nothing is downloaded or copied until the user switches it on
//! (`SavesConfig::enabled`).
//!
//! Credits: save locations come from the Ludusavi manifest (mtkennerly/ludusavi-manifest, MIT),
//! whose data comes from PCGamingWiki (CC BY-NC-SA 3.0). It is downloaded at run time, never
//! shipped with Respawn.

pub mod backup;
pub mod hub;
pub mod manifest;
pub mod mock;
pub mod resolve;
pub mod restore;

use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;

use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::model::GameId;

pub use backup::{BackupInfo, BackupKind, BackupOutcome, FileRecord};
pub use hub::{Download, ManifestHttp, SavesHub, UreqManifestHttp};
pub use manifest::{MANIFEST_URL, normalize_name};
pub use resolve::SaveEnv;
pub use restore::RestoreReport;

/// Seconds between a game stopping and its automatic backup (cloud sync may still be writing).
pub const AUTO_BACKUP_DELAY_SECS: u64 = 15;
/// The manifest is checked again after this long.
pub const MANIFEST_MAX_AGE_SECS: u64 = 7 * 24 * 3600;
pub const KEEP_RANGE: std::ops::RangeInclusive<u32> = 1..=100;

#[derive(Debug, Error)]
pub enum SavesError {
    #[error("io: {0}")]
    Io(#[from] std::io::Error),
    #[error("zip: {0}")]
    Zip(#[from] zip::result::ZipError),
    #[error("json: {0}")]
    Json(#[from] serde_json::Error),
    #[error("{0}")]
    Format(String),
    #[error("refused: {0}")]
    Unsafe(String),
    #[error("the game is running")]
    GameRunning,
    #[error("the save files are too large to back up")]
    TooLarge,
}

/// `<data>/saves/config.json`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct SavesConfig {
    /// Off until the user switches it on.
    pub enabled: bool,
    /// `None`: `<Documents>\Respawn Backups` (see [`SavesStatus::backup_root`]).
    pub backup_root: Option<PathBuf>,
    /// Backups kept per game, [`KEEP_RANGE`].
    pub keep: u32,
    /// Also back up files the manifest tags `config`.
    pub include_config: bool,
    /// Games (ids such as `steam:1245620`) that are not backed up.
    pub disabled: BTreeSet<String>,
    /// Paths the user added for a game (files, folders or globs), by game id.
    pub extra_paths: BTreeMap<String, Vec<PathBuf>>,
}

impl Default for SavesConfig {
    fn default() -> Self {
        SavesConfig {
            enabled: false,
            backup_root: None,
            keep: 10,
            include_config: false,
            disabled: BTreeSet::new(),
            extra_paths: BTreeMap::new(),
        }
    }
}

impl SavesConfig {
    pub fn sanitized(mut self) -> Self {
        self.keep = self.keep.clamp(*KEEP_RANGE.start(), *KEEP_RANGE.end());
        self.extra_paths.retain(|_, v| !v.is_empty());
        self
    }

    pub fn game_enabled(&self, id: &GameId) -> bool {
        self.enabled && !self.disabled.contains(id.as_str())
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ManifestState {
    /// Not looked at yet (the service has just started).
    Unknown,
    /// No manifest on disk.
    Missing,
    Updating,
    Ready,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ManifestStatus {
    pub state: ManifestState,
    /// Unix seconds of the last successful check.
    pub fetched_at: Option<u64>,
    /// Library games that have a save entry.
    pub matched_games: usize,
    /// Entries kept after filtering.
    pub entries: usize,
    /// Why the last update failed (cleared by the next success).
    pub error: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SavesStatus {
    pub config: SavesConfig,
    /// The folder backups go to (the default when `config.backup_root` is `None`).
    pub backup_root: PathBuf,
    pub manifest: ManifestStatus,
}

/// Where a game keeps its saves, as found on disk now.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SavesLocations {
    pub game: GameId,
    /// The manifest knows the game, or the user gave paths.
    pub known: bool,
    pub files: u32,
    pub bytes: u64,
    /// Existing folders / files the save paths matched; what "open folder" opens.
    pub folders: Vec<PathBuf>,
    /// Every path pattern after placeholders (also those that match nothing yet).
    pub patterns: Vec<String>,
    pub warnings: Vec<String>,
    pub over_limit: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BackupFileInfo {
    pub path: PathBuf,
    pub size: u64,
    pub mtime: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SavesErrorKind {
    /// The feature is off, or the game is switched off.
    Disabled,
    UnknownGame,
    /// Restore refused: the game is running.
    GameRunning,
    /// The manifest could not be downloaded or read.
    Manifest,
    /// Restore refused because the backup names paths that are not this game's saves.
    Unsafe,
    TooLarge,
    Io,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SavesEvent {
    /// Config and manifest state; sent on every change.
    Status(SavesStatus),
    Locations(SavesLocations),
    /// All backups of a game, newest first (after each backup, restore and refresh).
    Backups {
        game: GameId,
        backups: Vec<BackupInfo>,
    },
    /// The files in one backup (answer to `SavesInspect`).
    BackupContents {
        game: GameId,
        backup: PathBuf,
        files: Vec<BackupFileInfo>,
    },
    BackupDone {
        game: GameId,
        outcome: BackupOutcome,
        /// Started by the "game stopped" timer, not by the user.
        auto: bool,
    },
    RestoreDone {
        game: GameId,
        report: RestoreReport,
    },
    Error {
        game: Option<GameId>,
        kind: SavesErrorKind,
        message: String,
    },
}
