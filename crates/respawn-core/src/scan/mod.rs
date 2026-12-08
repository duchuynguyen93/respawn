//! Library parsers. Pure: they take text or paths, never the registry. Lenient by design: a
//! field that is missing drops that game (or entry), it never panics.

pub mod battlenet;
pub mod epic;
pub mod gog;
pub mod manual;
pub mod steam;
pub mod ubisoft;

use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use crate::model::Game;

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct ScanOutcome {
    pub games: Vec<Game>,
    pub warnings: Vec<String>,
}

/// One Uninstall registry key (HKLM/HKCU, including WOW6432Node), read by the Windows backend.
/// GOG and Battle.net both pick their games out of this list.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct UninstallEntry {
    pub key_name: String,
    pub display_name: Option<String>,
    pub publisher: Option<String>,
    pub install_location: Option<PathBuf>,
    pub uninstall_string: Option<String>,
}
