//! Respawn core: models, library parsers, play-time tracking, audio profile engine, storage and
//! the background service. No UI and no Windows dependency; platforms plug in through
//! [`platform::Platform`].

pub mod audio;
pub mod covers;
pub mod gacha;
pub mod gamemode;
pub mod hoyolab;
pub mod library;
pub mod mock;
pub mod model;
pub mod pathutil;
pub mod platform;
pub mod playtime;
pub mod saves;
pub mod scan;
pub mod service;
pub mod store;
pub mod vdf;
pub mod watch;

pub use audio::{
    AppVolume, AudioAction, AudioBackend, AudioDevice, AudioError, AudioProfile, AudioSession,
    AudioState, Flow, ProfileEngine, RestorePoint, Role, RoleDefaults, Trigger, plan_role_restore,
};
pub use gamemode::{
    Display, GameModeConfig, GameModeEngine, GameModeOverride, GameModeRestore, HdrChoice,
    MockSystem, NullSystem, PowerPlan, Protect, SysAction, SysError, SysProc, SysState,
    SystemBackend, blocked_reason, game_mode_wanted,
};
pub use library::{Filter, Library, Sort, fold};
pub use mock::{MockAudio, MockPlatform, mock_sessions};
pub use model::{Cover, Game, GameId, GameMeta, Launch, Source};
pub use platform::{Platform, PlatformError};
pub use playtime::{PlayStats, Session, format_duration};
pub use scan::manual::manual_game_from_exe;
pub use scan::{ScanOutcome, UninstallEntry};
pub use service::{Clock, Service, ServiceCommand, ServiceConfig, ServiceEvent, ServiceHandle};
pub use store::{Settings, Store, StoreError};
pub use watch::{ProcInfo, Tracker, WatchEvent};
