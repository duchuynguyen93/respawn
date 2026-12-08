use std::path::{Path, PathBuf};

use serde_json::Value;

use super::ScanOutcome;
use crate::model::{Cover, Game, GameId, Launch, Source};

// Format knowledge (GOG Galaxy installs register `<id>_is1` Uninstall keys and drop
// `goggame-<id>.info` into the install folder).
const UNINSTALL_KEY_SUFFIX: &str = "_is1";
const PUBLISHER: &str = "GOG.com";
const IGNORED_DISPLAY_PREFIX: &str = "GOGPACK";
const INFO_FILE_PREFIX: &str = "goggame-";
const INFO_FILE_SUFFIX: &str = ".info";
const TASK_FILE_TYPE: &str = "FileTask";

/// One Uninstall registry key (HKLM/HKCU, including WOW6432Node), read by the Windows backend.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct GogUninstallEntry {
    pub key_name: String,
    pub publisher: Option<String>,
    pub install_location: Option<PathBuf>,
    pub display_name: Option<String>,
}

/// Game id when the entry looks like a GOG install: key `^(\d+)_is1$`, publisher `GOG.com`,
/// display name not starting with `GOGPACK`.
pub fn gog_id_from_entry(e: &GogUninstallEntry) -> Option<String> {
    let digits = e.key_name.strip_suffix(UNINSTALL_KEY_SUFFIX)?;
    if digits.is_empty() || !digits.chars().all(|c| c.is_ascii_digit()) {
        return None;
    }
    if e.publisher.as_deref()? != PUBLISHER {
        return None;
    }
    if e.display_name
        .as_deref()
        .is_some_and(|n| n.starts_with(IGNORED_DISPLAY_PREFIX))
    {
        return None;
    }
    Some(digits.to_string())
}

/// Splits on whitespace, keeping double-quoted runs together (quotes removed).
pub fn split_args(s: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut in_quotes = false;
    let mut has = false;
    for c in s.chars() {
        match c {
            '"' => {
                in_quotes = !in_quotes;
                has = true;
            }
            c if c.is_whitespace() && !in_quotes => {
                if has {
                    out.push(std::mem::take(&mut cur));
                    has = false;
                }
            }
            c => {
                cur.push(c);
                has = true;
            }
        }
    }
    if has {
        out.push(cur);
    }
    out
}

fn id_value(v: &Value, key: &str) -> Option<String> {
    match v.get(key)? {
        Value::String(s) if !s.trim().is_empty() => Some(s.trim().to_string()),
        Value::Number(n) => Some(n.to_string()),
        _ => None,
    }
}

fn join_rel(base: &Path, rel: &str) -> PathBuf {
    // Task paths use `\`; normalise so joining behaves on any host.
    let mut p = base.to_path_buf();
    for part in rel.split(['\\', '/']).filter(|c| !c.is_empty()) {
        p.push(part);
    }
    p
}

pub fn parse_goggame_info(json: &str, install_dir: &Path) -> Option<Game> {
    let v: Value = serde_json::from_str(json).ok()?;
    let id = id_value(&v, "gameId")?;
    if let Some(root) = id_value(&v, "rootGameId")
        && root != id
    {
        return None;
    }
    let name = v
        .get("name")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())?;
    let tasks = v.get("playTasks").and_then(Value::as_array)?;
    let task = tasks.iter().find(|t| {
        t.get("isPrimary").and_then(Value::as_bool) == Some(true)
            && t.get("type").and_then(Value::as_str) == Some(TASK_FILE_TYPE)
            && t.get("path")
                .and_then(Value::as_str)
                .is_some_and(|p| !p.is_empty())
    })?;
    let exe = join_rel(install_dir, task.get("path").and_then(Value::as_str)?);
    let args = task
        .get("arguments")
        .and_then(Value::as_str)
        .map(split_args)
        .unwrap_or_default();
    let cwd = match task
        .get("workingDir")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
    {
        Some(w) => join_rel(install_dir, w),
        None => install_dir.to_path_buf(),
    };
    Some(Game {
        id: GameId::new(Source::Gog, &id),
        source: Source::Gog,
        title: name.to_string(),
        install_dir: Some(install_dir.to_path_buf()),
        exe: Some(exe.clone()),
        launch: Launch::Exe {
            path: exe,
            args,
            cwd: Some(cwd),
        },
        cover: Cover::default(),
        size_bytes: None,
    })
}

pub fn scan_gog(entries: &[GogUninstallEntry]) -> ScanOutcome {
    let mut out = ScanOutcome::default();
    for e in entries {
        let Some(id) = gog_id_from_entry(e) else {
            continue;
        };
        let Some(dir) = e.install_location.as_deref() else {
            out.warnings.push(format!("gog {id}: no install location"));
            continue;
        };
        let file = dir.join(format!("{INFO_FILE_PREFIX}{id}{INFO_FILE_SUFFIX}"));
        match std::fs::read_to_string(&file) {
            Ok(text) => match parse_goggame_info(&text, dir) {
                Some(g) => out.games.push(g),
                // DLC or no primary FileTask: not an error worth reporting.
                None => log::debug!("gog {id}: {} is not a launchable game", file.display()),
            },
            Err(err) => out
                .warnings
                .push(format!("gog {id}: {}: {err}", file.display())),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(key: &str, publisher: Option<&str>, name: Option<&str>) -> GogUninstallEntry {
        GogUninstallEntry {
            key_name: key.into(),
            publisher: publisher.map(Into::into),
            install_location: None,
            display_name: name.map(Into::into),
        }
    }

    #[test]
    fn id_from_entry() {
        let ok = entry("1207658924_is1", Some("GOG.com"), Some("Witcher"));
        assert_eq!(gog_id_from_entry(&ok), Some("1207658924".into()));
        assert_eq!(
            gog_id_from_entry(&entry("abc_is1", Some("GOG.com"), None)),
            None
        );
        assert_eq!(
            gog_id_from_entry(&entry("_is1", Some("GOG.com"), None)),
            None
        );
        assert_eq!(
            gog_id_from_entry(&entry("123", Some("GOG.com"), None)),
            None
        );
        assert_eq!(
            gog_id_from_entry(&entry("123_is1", Some("Other"), None)),
            None
        );
        assert_eq!(gog_id_from_entry(&entry("123_is1", None, None)), None);
        assert_eq!(
            gog_id_from_entry(&entry("123_is1", Some("GOG.com"), Some("GOGPACK x"))),
            None
        );
    }

    #[test]
    fn args_quotes() {
        assert_eq!(split_args(r#"-a "b c" d"#), ["-a", "b c", "d"]);
        assert_eq!(split_args(""), Vec::<String>::new());
        assert_eq!(split_args(r#""" x"#), ["", "x"]);
    }

    const INFO: &str = r#"{
        "gameId": "1207658924", "rootGameId": "1207658924", "name": "The Witcher",
        "playTasks": [
            { "isPrimary": false, "type": "FileTask", "path": "config.exe", "name": "Config" },
            { "isPrimary": true, "type": "FileTask", "path": "bin\\witcher.exe",
              "arguments": "--lang \"en us\"", "workingDir": "bin", "name": "Play" }
        ]
    }"#;

    #[test]
    fn info_ok() {
        let dir = Path::new("/games/Witcher");
        let g = parse_goggame_info(INFO, dir).unwrap();
        assert_eq!(g.id, GameId("gog:1207658924".into()));
        assert_eq!(g.exe, Some(dir.join("bin").join("witcher.exe")));
        match g.launch {
            Launch::Exe { path, args, cwd } => {
                assert_eq!(path, dir.join("bin").join("witcher.exe"));
                assert_eq!(args, ["--lang", "en us"]);
                assert_eq!(cwd, Some(dir.join("bin")));
            }
            _ => panic!("expected exe launch"),
        }
    }

    #[test]
    fn info_skips() {
        let dir = Path::new("/g");
        assert!(
            parse_goggame_info(
                &INFO.replace("\"rootGameId\": \"1207658924\"", "\"rootGameId\": \"1\""),
                dir
            )
            .is_none()
        );
        assert!(parse_goggame_info(&INFO.replace("\"FileTask\"", "\"URLTask\""), dir).is_none());
        assert!(
            parse_goggame_info(
                &INFO.replace("\"isPrimary\": true", "\"isPrimary\": false"),
                dir
            )
            .is_none()
        );
        assert!(parse_goggame_info("nope", dir).is_none());
        // No rootGameId, numeric gameId, no working dir.
        let g = parse_goggame_info(
            r#"{"gameId": 5, "name": "X", "playTasks": [{"isPrimary": true, "type": "FileTask", "path": "x.exe"}]}"#,
            dir,
        )
        .unwrap();
        assert_eq!(g.id, GameId("gog:5".into()));
    }

    #[test]
    fn scan_reads_info_files() {
        let t = tempfile::tempdir().unwrap();
        let good = t.path().join("Witcher");
        std::fs::create_dir_all(&good).unwrap();
        std::fs::write(good.join("goggame-1207658924.info"), INFO).unwrap();
        let mk = |key: &str, loc: Option<PathBuf>| GogUninstallEntry {
            key_name: key.into(),
            publisher: Some("GOG.com".into()),
            install_location: loc,
            display_name: Some("x".into()),
        };
        let entries = [
            mk("1207658924_is1", Some(good.clone())),
            mk("111_is1", Some(t.path().join("missing"))),
            mk("222_is1", None),
            entry("other", Some("Valve"), None),
        ];
        let out = scan_gog(&entries);
        assert_eq!(out.games.len(), 1);
        assert_eq!(out.warnings.len(), 2);
    }
}
