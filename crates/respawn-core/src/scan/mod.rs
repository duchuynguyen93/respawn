//! Library parsers. Pure: they take text or paths, never the registry. Lenient by design: a
//! field that is missing drops that game (or entry), it never panics.

pub mod epic;
pub mod gog;
pub mod steam;

use serde::{Deserialize, Serialize};

use crate::model::Game;

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct ScanOutcome {
    pub games: Vec<Game>,
    pub warnings: Vec<String>,
}
