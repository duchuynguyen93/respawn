//! State behind the save backup UI: what the service last said about the feature, the open
//! game's save locations and backups. Pure data (no GPUI); the views are in `ui/saves.rs`.

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;

use respawn_core::GameId;
use respawn_core::saves::{
    BackupFileInfo, BackupInfo, RestoreReport, SavesEvent, SavesLocations, SavesStatus,
};

/// The files of one backup, as `SavesInspect` answered.
pub struct OpenFiles {
    pub backup: PathBuf,
    /// `None` until the answer arrives.
    pub files: Option<Vec<BackupFileInfo>>,
}

#[derive(Default)]
pub struct SavesState {
    pub status: Option<SavesStatus>,
    pub locations: HashMap<GameId, SavesLocations>,
    pub backups: HashMap<GameId, Vec<BackupInfo>>,
    /// Games with a backup or restore under way (buttons wait for the answer).
    pub busy: HashSet<GameId>,
    /// The backup whose file list is open in the panel.
    pub open_files: Option<OpenFiles>,
    /// The backup waiting for the second click on "Restore".
    pub confirm_restore: Option<PathBuf>,
    /// The last restore that lost files, shown under the backups until dismissed.
    pub failed_restore: Option<(GameId, RestoreReport)>,
}

impl SavesState {
    pub fn enabled(&self) -> bool {
        self.status.as_ref().is_some_and(|s| s.config.enabled)
    }

    /// Folds one service event in. Toasts are the app's business.
    pub fn apply(&mut self, ev: &SavesEvent) {
        match ev {
            SavesEvent::Status(s) => self.status = Some(s.clone()),
            SavesEvent::Locations(l) => {
                self.locations.insert(l.game.clone(), l.clone());
            }
            SavesEvent::Backups { game, backups } => {
                // A backup that was deleted (rotation) cannot stay open or armed.
                let gone = |p: &PathBuf| !backups.iter().any(|b| &b.path == p);
                if self.confirm_restore.as_ref().is_some_and(gone) {
                    self.confirm_restore = None;
                }
                if self.open_files.as_ref().is_some_and(|o| gone(&o.backup)) {
                    self.open_files = None;
                }
                self.backups.insert(game.clone(), backups.clone());
            }
            SavesEvent::BackupContents {
                backup, files: f, ..
            } => {
                if let Some(o) = self.open_files.as_mut().filter(|o| &o.backup == backup) {
                    o.files = Some(f.clone());
                }
            }
            SavesEvent::BackupDone { game, .. }
            | SavesEvent::Error {
                game: Some(game), ..
            } => {
                self.busy.remove(game);
            }
            SavesEvent::RestoreDone { game, report } => {
                self.busy.remove(game);
                self.confirm_restore = None;
                self.failed_restore =
                    (!report.failed.is_empty()).then(|| (game.clone(), report.clone()));
            }
            SavesEvent::Error { game: None, .. } => {}
        }
    }
}

/// "1.4 MB", "820 KB", "12 B".
pub fn format_bytes(n: u64) -> String {
    const KB: f64 = 1024.0;
    let f = n as f64;
    if f >= KB * KB * KB {
        format!("{:.1} GB", f / (KB * KB * KB))
    } else if f >= KB * KB {
        format!("{:.1} MB", f / (KB * KB))
    } else if f >= KB {
        format!("{:.0} KB", f / KB)
    } else {
        format!("{n} B")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bytes_read_short() {
        assert_eq!(format_bytes(12), "12 B");
        assert_eq!(format_bytes(2048), "2 KB");
        assert_eq!(format_bytes(3 * 1024 * 1024 + 400_000), "3.4 MB");
        assert_eq!(format_bytes(5 * 1024 * 1024 * 1024), "5.0 GB");
    }
}
