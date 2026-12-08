//! Finding the game folder and the history URL on disk. Pure functions over paths and bytes:
//! the registry part lives in `respawn-win` and arrives as plain path hints.
//!
//! The webview cache is only read (`std::fs` opens files with all share modes on Windows, so a
//! running game is not disturbed).

use std::io::Read;
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

use super::games::GachaGame;
use super::url::{GachaUrl, find_gacha_url};

/// How much of `Player.log` to look at: the install path is printed in the first lines.
const LOG_HEAD: u64 = 1024 * 1024;
/// Folders to look into under a hint (`HoYoPlay\games\<one folder per game>`).
const MAX_CHILDREN: usize = 64;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InstallSource {
    /// The folder the user picked.
    User,
    /// A game of the Respawn library or a running process.
    Library,
    /// HoYoPlay / launcher registry keys.
    Registry,
    /// `Player.log` of the game.
    PlayerLog,
}

fn mtime_secs(path: &Path) -> Option<u64> {
    let t = std::fs::metadata(path).ok()?.modified().ok()?;
    t.duration_since(UNIX_EPOCH).ok().map(|d| d.as_secs())
}

/// Every webview cache file of the game with its mtime (unix seconds): the default profile and
/// one per sub-folder of `webCaches`.
pub fn webcache_files(install: &Path, game: &GachaGame) -> Vec<(PathBuf, u64)> {
    let root = install.join(game.data_dir).join("webCaches");
    let tail = Path::new("Cache").join("Cache_Data").join("data_2");
    let mut out = Vec::new();
    let mut add = |p: PathBuf| {
        if let Some(t) = mtime_secs(&p) {
            out.push((p, t));
        }
    };
    add(root.join(&tail));
    if let Ok(rd) = std::fs::read_dir(&root) {
        for entry in rd.filter_map(Result::ok) {
            if entry.path().is_dir() {
                add(entry.path().join(&tail));
            }
        }
    }
    out
}

/// The most recently written cache file.
pub fn newest_data2(install: &Path, game: &GachaGame) -> Option<(PathBuf, u64)> {
    webcache_files(install, game)
        .into_iter()
        .max_by_key(|(_, t)| *t)
}

/// Reads a cache file and returns the newest history URL in it.
pub fn read_url(path: &Path, game: &GachaGame) -> std::io::Result<Option<GachaUrl>> {
    let bytes = std::fs::read(path)?;
    Ok(find_gacha_url(&bytes, game))
}

fn is_drive_start(b: &[u8], i: usize) -> bool {
    b[i].is_ascii_alphabetic()
        && b.get(i + 1) == Some(&b':')
        && b.get(i + 2) == Some(&b'/')
        && (i == 0 || !b[i - 1].is_ascii_alphanumeric())
}

/// The game folder named by a line of `Player.log`, e.g.
/// `Loading player data from C:/Games/Genshin Impact game/GenshinImpact_Data/data.unity3d` gives
/// `C:\Games\Genshin Impact game`. Slashes of either kind work.
pub fn install_from_log_line(line: &str, game: &GachaGame) -> Option<PathBuf> {
    let norm = line.replace('\\', "/");
    let lower = norm.to_ascii_lowercase();
    let needle = game.data_dir.to_ascii_lowercase();
    let mut from = 0;
    while let Some(found) = lower[from..].find(&needle) {
        let at = from + found;
        from = at + needle.len();
        // Must be a whole path segment.
        if at == 0 || norm.as_bytes()[at - 1] != b'/' {
            continue;
        }
        let prefix = &norm[..at - 1];
        let b = prefix.as_bytes();
        let start = (0..b.len())
            .rev()
            .find(|&i| is_drive_start(b, i))
            .or_else(|| prefix.rfind(" /").map(|i| i + 1));
        let Some(start) = start else {
            continue;
        };
        let path = prefix[start..].trim();
        if path.is_empty() {
            continue;
        }
        let windows_style = path.as_bytes().get(1) == Some(&b':');
        return Some(PathBuf::from(if windows_style {
            path.replace('/', "\\")
        } else {
            path.to_string()
        }));
    }
    None
}

/// First line of a log that names the game folder.
pub fn install_from_log_text(text: &str, game: &GachaGame) -> Option<PathBuf> {
    text.lines()
        .find_map(|line| install_from_log_line(line, game))
}

/// Log files to look at, newest session first: `<home>\AppData\LocalLow\<log_dir>\...`.
pub fn log_files(home: &Path, game: &GachaGame) -> Vec<PathBuf> {
    let dir = home
        .join("AppData")
        .join("LocalLow")
        .join(game.log_dir.replace('\\', std::path::MAIN_SEPARATOR_STR));
    ["Player.log", "output_log.txt", "Player-prev.log"]
        .iter()
        .map(|n| dir.join(n))
        .collect()
}

fn read_head(path: &Path) -> Option<String> {
    let mut buf = Vec::new();
    std::fs::File::open(path)
        .ok()?
        .take(LOG_HEAD)
        .read_to_end(&mut buf)
        .ok()?;
    Some(String::from_utf8_lossy(&buf).into_owned())
}

/// The folder the game logged, if it still has `<data_dir>`.
pub fn install_from_player_logs(home: &Path, game: &GachaGame) -> Option<PathBuf> {
    log_files(home, game).iter().find_map(|f| {
        let dir = install_from_log_text(&read_head(f)?, game)?;
        resolve_install(&dir, game)
    })
}

/// `candidate` as an install folder: it holds `<data_dir>`, or is `<data_dir>` itself, or one
/// of its sub-folders (or of its `games` folder, HoYoPlay's layout) does.
pub fn resolve_install(candidate: &Path, game: &GachaGame) -> Option<PathBuf> {
    if candidate.join(game.data_dir).is_dir() {
        return Some(candidate.to_path_buf());
    }
    if candidate
        .file_name()
        .is_some_and(|n| n.eq_ignore_ascii_case(game.data_dir))
        && candidate.is_dir()
    {
        return candidate.parent().map(Path::to_path_buf);
    }
    for base in [
        candidate.to_path_buf(),
        candidate.join("games"),
        candidate.join("Games"),
    ] {
        let Ok(rd) = std::fs::read_dir(&base) else {
            continue;
        };
        for child in rd.filter_map(Result::ok).take(MAX_CHILDREN) {
            let p = child.path();
            if p.join(game.data_dir).is_dir() {
                return Some(p);
            }
        }
    }
    None
}

/// Where to look, in the order they are tried.
#[derive(Default)]
pub struct Sources<'a> {
    pub user_dir: Option<&'a Path>,
    /// Folders of library games / running game processes.
    pub library: &'a [PathBuf],
    /// Paths from the registry and the HoYoPlay config.
    pub hints: &'a [PathBuf],
    /// The user's home folder, for `Player.log`.
    pub home: Option<&'a Path>,
}

/// The first source that leads to a folder holding `<data_dir>`. A folder the user chose wins
/// over everything so a wrong guess can always be corrected by hand.
pub fn discover(game: &GachaGame, src: &Sources<'_>) -> Option<(PathBuf, InstallSource)> {
    if let Some(dir) = src.user_dir.and_then(|d| resolve_install(d, game)) {
        return Some((dir, InstallSource::User));
    }
    if let Some(dir) = src.library.iter().find_map(|d| resolve_install(d, game)) {
        return Some((dir, InstallSource::Library));
    }
    if let Some(dir) = src.hints.iter().find_map(|d| resolve_install(d, game)) {
        return Some((dir, InstallSource::Registry));
    }
    let dir = install_from_player_logs(src.home?, game)?;
    Some((dir, InstallSource::PlayerLog))
}

#[cfg(test)]
mod tests {
    use super::super::games::game_by_key;
    use super::*;

    fn make_install(root: &Path, game: &GachaGame) -> PathBuf {
        let install = root.join("Genshin Impact game");
        std::fs::create_dir_all(install.join(game.data_dir)).unwrap();
        install
    }

    fn write_cache(install: &Path, game: &GachaGame, sub: Option<&str>, body: &[u8]) -> PathBuf {
        let mut dir = install.join(game.data_dir).join("webCaches");
        if let Some(s) = sub {
            dir = dir.join(s);
        }
        dir = dir.join("Cache").join("Cache_Data");
        std::fs::create_dir_all(&dir).unwrap();
        let f = dir.join("data_2");
        std::fs::write(&f, body).unwrap();
        f
    }

    #[test]
    fn player_log_line_gives_the_install_folder() {
        let game = game_by_key("hk4e").unwrap();
        let line = "Loading player data from C:/Program Files/HoYoPlay/games/Genshin Impact game/GenshinImpact_Data/data.unity3d";
        assert_eq!(
            install_from_log_line(line, game),
            Some(PathBuf::from(
                r"C:\Program Files\HoYoPlay\games\Genshin Impact game"
            ))
        );
        // Backslashes, different case, text before the path.
        let line = r"[Subsystems] Discovering subsystems at path D:\Games\Star Rail Game\starrail_data\UnitySubsystems";
        let hsr = game_by_key("hkrpg").unwrap();
        assert_eq!(
            install_from_log_line(line, hsr),
            Some(PathBuf::from(r"D:\Games\Star Rail Game"))
        );
        assert_eq!(install_from_log_line("nothing here", game), None);
        // The folder name inside another word is not a segment.
        assert_eq!(
            install_from_log_line("C:/x/NotGenshinImpact_Data/y", game),
            None
        );
    }

    #[test]
    fn player_log_text_takes_the_first_matching_line() {
        let game = game_by_key("nap").unwrap();
        let text = "Initialize engine\r\nSomething else\r\nLoading player data from E:/ZZZ/ZenlessZoneZero Game/ZenlessZoneZero_Data/data.unity3d\r\nlater E:/other/ZenlessZoneZero_Data/x\r\n";
        assert_eq!(
            install_from_log_text(text, game),
            Some(PathBuf::from(r"E:\ZZZ\ZenlessZoneZero Game"))
        );
    }

    #[test]
    fn discovery_through_player_log_checks_the_folder_exists() {
        let game = game_by_key("hk4e").unwrap();
        let tmp = tempfile::tempdir().unwrap();
        let install = make_install(tmp.path(), game);
        let home = tmp.path().join("home");
        let log_dir = home.join("AppData/LocalLow/miHoYo/Genshin Impact");
        std::fs::create_dir_all(&log_dir).unwrap();
        let line = format!(
            "Loading player data from {}/GenshinImpact_Data/data.unity3d\n",
            install.display()
        );
        std::fs::write(log_dir.join("Player.log"), &line).unwrap();
        let found = discover(
            game,
            &Sources {
                home: Some(&home),
                ..Sources::default()
            },
        );
        assert_eq!(found, Some((install.clone(), InstallSource::PlayerLog)));
        // Folder gone: the stale log line does not count.
        std::fs::remove_dir_all(&install).unwrap();
        assert_eq!(
            discover(
                game,
                &Sources {
                    home: Some(&home),
                    ..Sources::default()
                }
            ),
            None
        );
    }

    #[test]
    fn resolve_accepts_root_games_folder_and_the_data_folder_itself() {
        let game = game_by_key("hk4e").unwrap();
        let tmp = tempfile::tempdir().unwrap();
        let hyp = tmp.path().join("HoYoPlay");
        let install = hyp.join("games").join("Genshin Impact game");
        std::fs::create_dir_all(install.join(game.data_dir)).unwrap();
        assert_eq!(resolve_install(&install, game), Some(install.clone()));
        assert_eq!(resolve_install(&hyp, game), Some(install.clone()));
        assert_eq!(
            resolve_install(&hyp.join("games"), game),
            Some(install.clone())
        );
        assert_eq!(
            resolve_install(&install.join(game.data_dir), game),
            Some(install.clone())
        );
        assert_eq!(resolve_install(&tmp.path().join("nope"), game), None);
        assert_eq!(resolve_install(tmp.path(), game), None);
    }

    #[test]
    fn discovery_order_is_user_library_registry() {
        let game = game_by_key("hk4e").unwrap();
        let tmp = tempfile::tempdir().unwrap();
        let mk = |n: &str| {
            let p = tmp.path().join(n);
            std::fs::create_dir_all(p.join(game.data_dir)).unwrap();
            p
        };
        let (user, lib, reg) = (mk("user"), mk("lib"), mk("reg"));
        let libs = [lib.clone()];
        let hints = [reg.clone()];
        let mut src = Sources {
            user_dir: Some(&user),
            library: &libs,
            hints: &hints,
            home: None,
        };
        assert_eq!(
            discover(game, &src),
            Some((user.clone(), InstallSource::User))
        );
        // A user folder that is wrong falls through instead of blocking detection.
        let bad = tmp.path().join("bad");
        src.user_dir = Some(&bad);
        assert_eq!(discover(game, &src), Some((lib, InstallSource::Library)));
        src.library = &[];
        assert_eq!(discover(game, &src), Some((reg, InstallSource::Registry)));
        src.hints = &[];
        assert_eq!(discover(game, &src), None);
    }

    #[test]
    fn newest_cache_file_wins_across_profiles() {
        let game = game_by_key("hk4e").unwrap();
        let tmp = tempfile::tempdir().unwrap();
        let install = make_install(tmp.path(), game);
        assert!(newest_data2(&install, game).is_none());
        let a = write_cache(&install, game, None, b"a");
        let b = write_cache(&install, game, Some("profile2"), b"b");
        let old = std::time::SystemTime::now() - std::time::Duration::from_secs(3600);
        std::fs::File::options()
            .write(true)
            .open(&a)
            .unwrap()
            .set_modified(old)
            .unwrap();
        assert_eq!(newest_data2(&install, game).unwrap().0, b);
        assert_eq!(webcache_files(&install, game).len(), 2);
    }

    #[test]
    fn read_url_finds_the_last_url_in_the_file() {
        let game = game_by_key("hk4e").unwrap();
        let tmp = tempfile::tempdir().unwrap();
        let install = make_install(tmp.path(), game);
        let mut body = b"\0\0junk".to_vec();
        for key in ["OLDKEY", "NEWKEY"] {
            body.extend_from_slice(
                format!("\0https://gs.hoyoverse.com/genshin/event/e20190909gacha-v3/index.html?authkey={key}&lang=en#/log\0")
                    .as_bytes(),
            );
        }
        let f = write_cache(&install, game, None, &body);
        let url = read_url(&f, game).unwrap().unwrap();
        assert_eq!(url.param("authkey"), Some("NEWKEY"));
        let f2 = write_cache(&install, game, Some("p"), b"no url in here");
        assert!(read_url(&f2, game).unwrap().is_none());
        assert!(read_url(&tmp.path().join("missing"), game).is_err());
    }
}
