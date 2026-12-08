use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use crate::gamemode::GameModeOverride;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Source {
    Steam,
    Epic,
    Gog,
    Ubisoft,
    Battlenet,
    Manual,
}

impl Source {
    pub fn label(self) -> &'static str {
        match self {
            Source::Steam => "Steam",
            Source::Epic => "Epic",
            Source::Gog => "GOG",
            Source::Ubisoft => "Ubisoft",
            Source::Battlenet => "Battle.net",
            Source::Manual => "Manual",
        }
    }
}

/// `steam:1245620`, `epic:<AppName>`, `gog:<id>`, `ubisoft:<id>`, `battlenet:<productId>`,
/// `manual:<hash>`.
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(transparent)]
pub struct GameId(pub String);

impl GameId {
    pub fn new(source: Source, key: &str) -> Self {
        let prefix = match source {
            Source::Steam => "steam",
            Source::Epic => "epic",
            Source::Gog => "gog",
            Source::Ubisoft => "ubisoft",
            Source::Battlenet => "battlenet",
            Source::Manual => "manual",
        };
        GameId(format!("{prefix}:{key}"))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum Launch {
    Uri(String),
    Exe {
        path: PathBuf,
        args: Vec<String>,
        cwd: Option<PathBuf>,
    },
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Cover {
    pub local: Option<PathBuf>,
    pub remote: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Game {
    pub id: GameId,
    pub source: Source,
    pub title: String,
    pub install_dir: Option<PathBuf>,
    pub exe: Option<PathBuf>,
    pub launch: Launch,
    pub cover: Cover,
    pub size_bytes: Option<u64>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct GameMeta {
    pub favorite: bool,
    pub hidden: bool,
    pub custom_title: Option<String>,
    /// Id of the audio profile attached to this game.
    pub audio_profile: Option<String>,
    /// Game Mode for this game: follow the global switch, force on, or force off.
    pub game_mode: GameModeOverride,
}
