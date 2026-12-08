use std::path::PathBuf;
use std::sync::Arc;

use thiserror::Error;

use crate::audio::AudioBackend;
use crate::gacha::{Archive, GachaGame, GachaHttp, UreqHttp};
use crate::gamemode::{NullSystem, SystemBackend};
use crate::hoyolab::{HoyoHttp, MemorySecretStore, SecretStore, UreqHoyo};
use crate::model::Launch;
use crate::saves::{ManifestHttp, SaveEnv, UreqManifestHttp};
use crate::scan::ScanOutcome;
use crate::store::Settings;
use crate::watch::ProcInfo;

#[derive(Debug, Error)]
pub enum PlatformError {
    #[error("cannot launch: {0}")]
    Launch(String),
    #[error("unsupported: {0}")]
    Unsupported(String),
}

/// Everything that touches the OS. `MockPlatform` implements it for development off Windows.
pub trait Platform: Send + Sync {
    fn name(&self) -> &'static str;
    fn scan(&self, settings: &Settings) -> Vec<ScanOutcome>;
    fn launch(&self, launch: &Launch) -> Result<(), PlatformError>;
    fn processes(&self) -> Vec<ProcInfo>;
    /// A backend for the calling thread (on Windows, COM is per thread).
    fn audio(&self) -> Box<dyn AudioBackend>;
    /// Power plan, HDR, closing and throttling apps for Game Mode. Created on the service
    /// thread. Platforms without support keep the default, which does nothing.
    fn system(&self) -> Box<dyn SystemBackend> {
        Box::new(NullSystem)
    }
    /// Folders that may hold the game of `game` (registry keys, HoYoPlay config), for
    /// Gacha folder detection. They need not hold the game: the core checks. Platforms that
    /// know nothing keep the empty default.
    fn gacha_install_hints(&self, game: &'static GachaGame) -> Vec<PathBuf> {
        let _ = game;
        Vec::new()
    }
    /// The client for the wish history API.
    fn gacha_http(&self) -> Arc<dyn GachaHttp> {
        Arc::new(UreqHttp::new())
    }
    /// Fake history to store on first start, for platforms that have no game (mock only).
    fn gacha_mock_archives(&self) -> Vec<Archive> {
        Vec::new()
    }
    /// The client for the HoYoLAB API.
    fn hoyolab_http(&self) -> Arc<dyn HoyoHttp> {
        Arc::new(UreqHoyo::new())
    }
    /// Where the HoYoLAB cookie is kept between runs. Called once. The default keeps it in
    /// memory only; Windows encrypts it with DPAPI.
    fn hoyolab_secrets(&self) -> Arc<dyn SecretStore> {
        MemorySecretStore::shared()
    }
    /// The folders save paths are made from (Documents, AppData, Steam...). The default asks
    /// the `dirs` crate; Windows adds the Steam folder and the folders `dirs` lacks.
    fn saves_env(&self) -> SaveEnv {
        SaveEnv::from_system()
    }
    /// Where backups go unless the user picks a folder. The default is `<Documents>\Respawn
    /// Backups`; the mock overrides it so asking does not create fake saves.
    fn saves_default_root(&self) -> PathBuf {
        self.saves_env().default_backup_root()
    }
    /// The client that downloads the Ludusavi manifest.
    fn saves_http(&self) -> Arc<dyn ManifestHttp> {
        Arc::new(UreqManifestHttp::new())
    }
    fn data_dir(&self) -> PathBuf;
    /// Local time zone offset east of UTC, used to cut play-time days.
    fn utc_offset_secs(&self) -> i64 {
        0
    }
}
