//! Fake saves for the mock platform and the tests: a manifest for four mock games and, under
//! `<dir>/mock-saves`, save files for three of them. Nothing leaves the machine.

use std::fs;
use std::path::Path;
use std::sync::Mutex;
use std::sync::atomic::AtomicBool;

use super::hub::{Download, ManifestHttp};
use super::resolve::SaveEnv;

/// A manifest in the real schema, for Elden Ring, Stardew Valley, Disco Elysium (GOG) and
/// Hades II (which has no save files on disk yet).
pub const MOCK_MANIFEST: &str = r#"Elden Ring:
  files:
    "<winAppData>/EldenRing/<storeUserId>":
      tags:
        - save
      when:
        - os: windows
    "<winAppData>/EldenRing/GraphicsConfig.xml":
      tags:
        - config
      when:
        - os: windows
  steam:
    id: 1245620
Stardew Valley:
  files:
    "<winAppData>/StardewValley/Saves":
      tags:
        - save
      when:
        - os: windows
  steam:
    id: 413150
Disco Elysium:
  files:
    "<winLocalAppDataLow>/ZAUM Studio/Disco Elysium/SaveGames/*.sav":
      tags:
        - save
  gog:
    id: 1771291483
Hades II:
  files:
    "<home>/Saved Games/Hades II":
      tags:
        - save
  steam:
    id: 1145350
Some Other Game:
  files:
    "<home>/other":
      tags:
        - save
  steam:
    id: 424242
"#;

/// Folders under `base` and fake save files in them; files that exist are left as they are.
pub fn seed(base: &Path) -> SaveEnv {
    let home = base.join("home");
    let env = SaveEnv {
        home: Some(home.clone()),
        win_app_data: Some(home.join("AppData/Roaming")),
        win_local_app_data: Some(home.join("AppData/Local")),
        win_local_app_data_low: Some(home.join("AppData/LocalLow")),
        win_documents: Some(home.join("Documents")),
        win_public: Some(base.join("Public")),
        win_program_data: Some(base.join("ProgramData")),
        win_dir: Some(base.join("Windows")),
        os_user_name: Some("player".into()),
        steam_root: Some(base.join("Steam")),
    };
    let file = |p: std::path::PathBuf, bytes: usize, tag: u8| {
        if p.exists() {
            return;
        }
        if let Some(d) = p.parent() {
            let _ = fs::create_dir_all(d);
        }
        let body: Vec<u8> = (0..bytes)
            .map(|i| (i as u8).wrapping_mul(7).wrapping_add(tag))
            .collect();
        let _ = fs::write(p, body);
    };
    // As on a real PC: `userdata` has the 32-bit account id, while Elden Ring names its folder
    // under AppData with the SteamID64.
    let user = "76561198000000001";
    let _ = fs::create_dir_all(base.join("Steam/userdata/39734721"));
    file(
        home.join("AppData/Roaming/EldenRing")
            .join(user)
            .join("ER0000.sl2"),
        28_000,
        1,
    );
    file(
        home.join("AppData/Roaming/EldenRing")
            .join(user)
            .join("ER0000.sl2.bak"),
        28_000,
        2,
    );
    file(
        home.join("AppData/Roaming/EldenRing/GraphicsConfig.xml"),
        700,
        6,
    );
    file(
        home.join("AppData/Roaming/StardewValley/Saves/Sunny_375123/Sunny_375123"),
        6_400,
        3,
    );
    file(
        home.join("AppData/Roaming/StardewValley/Saves/Sunny_375123/SaveGameInfo"),
        900,
        4,
    );
    file(
        home.join("AppData/LocalLow/ZAUM Studio/Disco Elysium/SaveGames/Harry-0001.sav"),
        3_000,
        5,
    );
    env
}

/// Serves [`MOCK_MANIFEST`] (or any text), with an ETag so a second download is `304`.
pub struct MockManifestHttp {
    yaml: String,
    etag: String,
    calls: Mutex<Vec<Option<String>>>,
}

impl MockManifestHttp {
    pub fn new() -> MockManifestHttp {
        Self::with_yaml(MOCK_MANIFEST, "\"mock-1\"")
    }

    pub fn with_yaml(yaml: &str, etag: &str) -> MockManifestHttp {
        MockManifestHttp {
            yaml: yaml.to_string(),
            etag: etag.to_string(),
            calls: Mutex::new(Vec::new()),
        }
    }

    /// The `If-None-Match` of every request so far.
    pub fn requests(&self) -> Vec<Option<String>> {
        self.calls.lock().unwrap().clone()
    }
}

impl Default for MockManifestHttp {
    fn default() -> Self {
        Self::new()
    }
}

impl ManifestHttp for MockManifestHttp {
    fn download(
        &self,
        _url: &str,
        etag: Option<&str>,
        dest: &Path,
        _cancel: &AtomicBool,
    ) -> Result<Download, String> {
        self.calls.lock().unwrap().push(etag.map(str::to_string));
        if etag == Some(self.etag.as_str()) {
            return Ok(Download::NotModified);
        }
        fs::write(dest, &self.yaml).map_err(|e| e.to_string())?;
        Ok(Download::Fetched {
            etag: Some(self.etag.clone()),
        })
    }
}

/// Always fails, like a machine without a network.
pub struct OfflineManifestHttp;

impl ManifestHttp for OfflineManifestHttp {
    fn download(
        &self,
        _: &str,
        _: Option<&str>,
        _: &Path,
        _: &AtomicBool,
    ) -> Result<Download, String> {
        Err("no network".into())
    }
}
