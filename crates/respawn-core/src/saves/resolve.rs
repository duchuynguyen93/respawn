//! From a manifest entry to real files: placeholders, `when`, tags, globs.
//!
//! A path template is expanded (several values for `<root>` and `<storeUserId>` give several
//! paths), then read as a glob: `*` and `?` inside a component, `**` as a whole component for
//! "any depth". A match that is a folder means everything below it. Matching is case
//! insensitive, as on Windows. Symbolic links are never followed.

use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

use super::SavesConfig;
use super::manifest::{Entry, FileRule, When};
use crate::model::{Game, Source};

/// Largest save set, in bytes, that is backed up in one go.
pub const MAX_TOTAL_BYTES: u64 = 2 * 1024 * 1024 * 1024;
/// A match inside the game's install folder bigger than this is not a save folder.
pub const MAX_INSTALL_MATCH_BYTES: u64 = 500 * 1024 * 1024;
/// Stop walking after this many files (a pattern like `<home>/**`).
pub const MAX_FILES: usize = 100_000;

/// The folders the placeholders stand for. `None` leaves out every path that needs it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SaveEnv {
    pub home: Option<PathBuf>,
    pub win_app_data: Option<PathBuf>,
    pub win_local_app_data: Option<PathBuf>,
    pub win_local_app_data_low: Option<PathBuf>,
    pub win_documents: Option<PathBuf>,
    pub win_public: Option<PathBuf>,
    pub win_program_data: Option<PathBuf>,
    pub win_dir: Option<PathBuf>,
    pub os_user_name: Option<String>,
    /// Where Steam is installed (`userdata/<id>` lives there).
    pub steam_root: Option<PathBuf>,
}

impl SaveEnv {
    /// Best guess from the `dirs` crate and the environment (known folders on Windows).
    pub fn from_system() -> SaveEnv {
        let home = dirs::home_dir();
        let env_dir = |name: &str| std::env::var_os(name).map(PathBuf::from);
        SaveEnv {
            win_local_app_data_low: home.as_ref().map(|h| h.join("AppData").join("LocalLow")),
            home,
            win_app_data: dirs::data_dir(),
            win_local_app_data: dirs::data_local_dir(),
            win_documents: dirs::document_dir(),
            win_public: dirs::public_dir(),
            win_program_data: env_dir("ProgramData"),
            win_dir: env_dir("windir"),
            os_user_name: std::env::var("USERNAME")
                .or_else(|_| std::env::var("USER"))
                .ok(),
            steam_root: None,
        }
    }

    /// `<Documents>/Respawn Backups`.
    pub fn default_backup_root(&self) -> PathBuf {
        self.win_documents
            .clone()
            .or_else(|| self.home.clone())
            .unwrap_or_else(std::env::temp_dir)
            .join("Respawn Backups")
    }

    fn steam_user_ids(&self) -> Vec<String> {
        let Some(root) = &self.steam_root else {
            return Vec::new();
        };
        let mut ids: Vec<String> = fs::read_dir(root.join("userdata"))
            .into_iter()
            .flatten()
            .flatten()
            .filter(|e| e.file_type().is_ok_and(|t| t.is_dir()))
            .filter_map(|e| e.file_name().into_string().ok())
            .filter(|n| n != "0" && n.chars().all(|c| c.is_ascii_digit()))
            .collect();
        ids.sort();
        ids
    }
}

/// The Ludusavi store name of a source, `None` when the source has none.
fn store_name(source: Source) -> Option<&'static str> {
    match source {
        Source::Steam => Some("steam"),
        Source::Gog => Some("gog"),
        Source::Epic => Some("epic"),
        Source::Ubisoft => Some("uplay"),
        Source::Battlenet | Source::Manual => None,
    }
}

/// An entry applies when `when` is empty or one constraint fits: Windows (or no OS) and the
/// game's store (or no store). Manual games have no known store, so they accept any.
pub fn when_applies(when: &[When], source: Source) -> bool {
    when.is_empty()
        || when.iter().any(|w| {
            let os_ok =
                w.os.as_deref()
                    .is_none_or(|o| o.eq_ignore_ascii_case("windows"));
            let store_ok = match (&w.store, source) {
                (None, _) | (Some(_), Source::Manual) => true,
                (Some(s), src) => store_name(src).is_some_and(|n| n.eq_ignore_ascii_case(s)),
            };
            os_ok && store_ok
        })
}

/// Untagged paths count as saves, as in Ludusavi.
pub fn tags_apply(tags: &[String], include_config: bool) -> bool {
    tags.is_empty()
        || tags.iter().any(|t| t == "save")
        || (include_config && tags.iter().any(|t| t == "config"))
}

fn rule_applies(rule: &FileRule, game: &Game, include_config: bool) -> bool {
    tags_apply(&rule.tags, include_config) && when_applies(&rule.when, game.source)
}

/// The library root a game sits in: for Steam `<lib>` of `<lib>/steamapps/common/<game>`,
/// otherwise the parent folder.
fn library_root(game: &Game) -> Option<PathBuf> {
    let dir = game.install_dir.as_ref()?;
    if game.source == Source::Steam {
        let common = dir.parent()?;
        let steamapps = common.parent()?;
        if common
            .file_name()
            .is_some_and(|n| n.eq_ignore_ascii_case("common"))
            && steamapps
                .file_name()
                .is_some_and(|n| n.eq_ignore_ascii_case("steamapps"))
        {
            return steamapps.parent().map(Path::to_path_buf);
        }
    }
    dir.parent().map(Path::to_path_buf)
}

pub(super) fn text(p: &Path) -> String {
    p.to_string_lossy().replace('\\', "/")
}

/// `in_userdata`: the placeholder sits right after `<root>/userdata/` in the template.
fn values(name: &str, game: &Game, entry: &Entry, env: &SaveEnv, in_userdata: bool) -> Vec<String> {
    let one = |p: &Option<PathBuf>| p.iter().map(|p| text(p)).collect::<Vec<_>>();
    match name {
        "home" => one(&env.home),
        "winAppData" => one(&env.win_app_data),
        "winLocalAppData" => one(&env.win_local_app_data),
        "winLocalAppDataLow" => one(&env.win_local_app_data_low),
        "winDocuments" => one(&env.win_documents),
        "winPublic" => one(&env.win_public),
        "winProgramData" => one(&env.win_program_data),
        "winDir" => one(&env.win_dir),
        "osUserName" => env.os_user_name.iter().cloned().collect(),
        "game" => vec![
            entry
                .install_dir
                .clone()
                .unwrap_or_else(|| entry.name.clone()),
        ],
        "base" => one(&game.install_dir),
        "root" => {
            let mut v = one(&library_root(game));
            if game.source == Source::Steam {
                for s in one(&env.steam_root) {
                    if !v.contains(&s) {
                        v.push(s);
                    }
                }
            }
            v
        }
        "storeGameId" => game
            .id
            .as_str()
            .split_once(':')
            .filter(|_| matches!(game.source, Source::Steam | Source::Gog))
            .map(|(_, k)| k.to_string())
            .into_iter()
            .collect(),
        // Steam's `userdata` folders are named with the 32-bit account id. Anywhere else the
        // manifest means whatever the game names its per-user folder (Elden Ring uses the
        // 17-digit SteamID64 under AppData), so any single folder name matches.
        "storeUserId" => {
            let ids = if in_userdata && game.source == Source::Steam {
                env.steam_user_ids()
            } else {
                Vec::new()
            };
            if ids.is_empty() {
                vec!["*".into()]
            } else {
                ids
            }
        }
        // <xdgData>, <xdgConfig> and anything new: not for Windows.
        _ => Vec::new(),
    }
}

/// Every concrete path template `template` stands for. Empty when a placeholder has no value.
pub fn expand(template: &str, game: &Game, entry: &Entry, env: &SaveEnv) -> Vec<String> {
    let template = template.replace('\\', "/");
    let mut out = vec![String::new()];
    let mut rest = template.as_str();
    while let Some(start) = rest.find('<') {
        let Some(len) = rest[start..].find('>') else {
            break;
        };
        let name = &rest[start + 1..start + len];
        let literal = &rest[..start];
        // `rest` is a tail of `template`, so what lies before the `<` is known.
        let before = &template[..template.len() - rest.len() + start];
        let in_userdata = before.to_ascii_lowercase().ends_with("<root>/userdata/");
        let vals = values(name, game, entry, env, in_userdata);
        if vals.is_empty() {
            return Vec::new();
        }
        out = out
            .iter()
            .flat_map(|o| vals.iter().map(move |v| format!("{o}{literal}{v}")))
            .collect();
        rest = &rest[start + len + 1..];
    }
    for o in &mut out {
        o.push_str(rest);
    }
    // `<winLocalAppData>/../LocalLow/x` is `<home>/AppData/LocalLow/x`: keep no `..` in what is
    // recorded, restore refuses paths that have one. A `..` that cannot be collapsed drops
    // the template.
    let mut out: Vec<String> = out.iter().filter_map(|o| collapse_parent(o)).collect();
    out.sort();
    out.dedup();
    out
}

/// Removes `x/..` pairs from a `/`-separated path, textually (no disk access). `None` when a
/// `..` is left over (above the root, or after a wildcard, where it would mean something else).
fn collapse_parent(p: &str) -> Option<String> {
    let mut out: Vec<&str> = Vec::new();
    for (i, c) in p.split('/').enumerate() {
        if c == ".." {
            match out.last() {
                // The first component is the root (`""` for `/`, `C:`): it stays.
                Some(prev)
                    if out.len() > 1 && *prev != ".." && !has_wild(prev) && *prev != "**" =>
                {
                    out.pop();
                }
                _ => return None,
            }
        } else if c == "." && i > 0 {
            continue;
        } else {
            out.push(c);
        }
    }
    Some(out.join("/"))
}

/// All save path patterns for `game`: manifest rules that apply, plus the user's own paths.
pub fn patterns_for(
    game: &Game,
    entries: &[&Entry],
    config: &SavesConfig,
    env: &SaveEnv,
) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for entry in entries {
        for rule in &entry.files {
            if rule_applies(rule, game, config.include_config) {
                out.extend(expand(&rule.path, game, entry, env));
            }
        }
    }
    if let Some(extra) = config.extra_paths.get(game.id.as_str()) {
        out.extend(extra.iter().map(|p| text(p)));
    }
    out.retain(|p| split_root(p).is_some());
    let mut seen = BTreeSet::new();
    out.retain(|p| seen.insert(p.to_lowercase()));
    out
}

/// The part after the disk of a Windows absolute path: a disk letter, `:` and a separator
/// (`C:\a`, `C:/a`), or the same behind `\\?\` (`\\?\C:\a`). `None` for everything else, notably
/// the drive-relative `C:a` (which Windows resolves against the current folder of drive C:),
/// `/a` (no disk) and UNC paths. Pure text, so it can be checked on any OS.
pub fn windows_disk_rest(p: &str) -> Option<&str> {
    let p = p.strip_prefix(r"\\?\").unwrap_or(p);
    let b = p.as_bytes();
    (b.len() >= 3 && b[0].is_ascii_alphabetic() && b[1] == b':' && matches!(b[2], b'/' | b'\\'))
        .then(|| &p[3..])
}

/// True when `p` is an absolute path as restore accepts it: on Windows a disk and a root
/// ([`windows_disk_rest`]); elsewhere (tests, the Mac build) also `/`-rooted.
pub fn is_absolute_path_text(p: &str) -> bool {
    windows_disk_rest(p).is_some() || (!cfg!(windows) && p.starts_with('/') && !p.starts_with("//"))
}

/// `/a/b` -> (`/`, [a, b]); `C:/a` -> (`C:/`, [a]). Relative paths, drive-relative ones
/// (`C:a`) and, on Windows, `/`-rooted ones are refused.
fn split_root(p: &str) -> Option<(PathBuf, Vec<String>)> {
    let p = p.replace('\\', "/");
    let comps = |s: &str| -> Vec<String> {
        s.split('/')
            .filter(|c| !c.is_empty() && *c != ".")
            .map(str::to_string)
            .collect()
    };
    let b = p.as_bytes();
    if p.starts_with("//") {
        None // UNC paths are not supported.
    } else if p.starts_with('/') {
        (!cfg!(windows)).then(|| (PathBuf::from("/"), comps(&p)))
    } else {
        windows_disk_rest(&p)
            .map(|rest| (PathBuf::from(format!("{}:/", b[0] as char)), comps(rest)))
    }
}

fn has_wild(c: &str) -> bool {
    c.contains(['*', '?'])
}

/// `*` and `?`, case insensitive.
pub fn wild_match(pat: &str, text: &str) -> bool {
    let p: Vec<char> = pat.chars().flat_map(char::to_lowercase).collect();
    let t: Vec<char> = text.chars().flat_map(char::to_lowercase).collect();
    let (mut pi, mut ti) = (0usize, 0usize);
    let (mut star, mut mark) = (None::<usize>, 0usize);
    while ti < t.len() {
        if pi < p.len() && (p[pi] == '?' || p[pi] == t[ti]) && p[pi] != '*' {
            pi += 1;
            ti += 1;
        } else if pi < p.len() && p[pi] == '*' {
            star = Some(pi);
            mark = ti;
            pi += 1;
        } else if let Some(s) = star {
            pi = s + 1;
            mark += 1;
            ti = mark;
        } else {
            return false;
        }
    }
    while pi < p.len() && p[pi] == '*' {
        pi += 1;
    }
    pi == p.len()
}

/// True when `path` is one of the places `pattern` names, or inside one.
pub fn covers(pattern: &str, path: &Path) -> bool {
    let Some((proot, pcomps)) = split_root(pattern) else {
        return false;
    };
    let Some((root, comps)) = split_root(&text(path)) else {
        return false;
    };
    if !text(&proot).eq_ignore_ascii_case(&text(&root)) {
        return false;
    }
    fn go(pat: &[String], path: &[String]) -> bool {
        match pat.first() {
            None => true,
            Some(p) if p == "**" => {
                go(&pat[1..], path) || (!path.is_empty() && go(pat, &path[1..]))
            }
            Some(p) => !path.is_empty() && wild_match(p, &path[0]) && go(&pat[1..], &path[1..]),
        }
    }
    go(&pcomps, &comps)
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct ScannedFile {
    pub path: PathBuf,
    pub size: u64,
    /// Unix seconds.
    pub mtime: u64,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SaveScan {
    /// Sorted by path, each file once.
    pub files: Vec<ScannedFile>,
    pub total_bytes: u64,
    /// The existing folders and files the patterns matched (what "open folder" shows).
    pub roots: Vec<PathBuf>,
    pub warnings: Vec<String>,
    /// More than [`MAX_TOTAL_BYTES`] or [`MAX_FILES`]: nothing should be backed up.
    pub over_limit: bool,
}

/// Folders and files `walk` may still look at; `cut` is set when it ran out.
struct Budget {
    left: usize,
    cut: bool,
}

fn walk(dir: &Path, comps: &[String], out: &mut Vec<PathBuf>, budget: &mut Budget) {
    if budget.left == 0 {
        budget.cut = true;
        return;
    }
    budget.left -= 1;
    let Some((c, rest)) = comps.split_first() else {
        out.push(dir.to_path_buf());
        return;
    };
    let subdirs = |dir: &Path| -> Vec<PathBuf> {
        fs::read_dir(dir)
            .into_iter()
            .flatten()
            .flatten()
            .filter(|e| e.file_type().is_ok_and(|t| t.is_dir()))
            .map(|e| e.path())
            .collect()
    };
    if c == "**" {
        walk(dir, rest, out, budget);
        for d in subdirs(dir) {
            walk(&d, comps, out, budget);
        }
    } else if has_wild(c) {
        for e in fs::read_dir(dir).into_iter().flatten().flatten() {
            let name = e.file_name().to_string_lossy().into_owned();
            if wild_match(c, &name) {
                walk(&e.path(), rest, out, budget);
            }
        }
    } else {
        let p = dir.join(c);
        if fs::symlink_metadata(&p).is_ok() {
            walk(&p, rest, out, budget);
        }
    }
}

fn unix_secs(m: &fs::Metadata) -> u64 {
    m.modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map_or(0, |d| d.as_secs())
}

/// Files under `root` (or `root` itself), without following links. Stops at `limit` files.
fn files_under(root: &Path, limit: usize) -> Vec<ScannedFile> {
    let mut out = Vec::new();
    let mut stack = vec![root.to_path_buf()];
    while let Some(p) = stack.pop() {
        let Ok(meta) = fs::symlink_metadata(&p) else {
            continue;
        };
        let ft = meta.file_type();
        if ft.is_symlink() {
            continue;
        }
        if ft.is_file() {
            out.push(ScannedFile {
                path: p,
                size: meta.len(),
                mtime: unix_secs(&meta),
            });
            if out.len() >= limit {
                break;
            }
        } else if ft.is_dir() {
            stack.extend(
                fs::read_dir(&p)
                    .into_iter()
                    .flatten()
                    .flatten()
                    .map(|e| e.path()),
            );
        }
    }
    out
}

/// Folders and files looked at before `scan` gives up.
const WALK_BUDGET: usize = 200_000;

/// Looks at the disk. `install_dir` is the game's folder: a big folder inside it is skipped.
pub fn scan(patterns: &[String], install_dir: Option<&Path>) -> SaveScan {
    scan_with_budget(patterns, install_dir, WALK_BUDGET)
}

fn scan_with_budget(
    patterns: &[String],
    install_dir: Option<&Path>,
    walk_budget: usize,
) -> SaveScan {
    let mut result = SaveScan::default();
    let mut all: BTreeSet<ScannedFile> = BTreeSet::new();
    let mut roots: BTreeSet<PathBuf> = BTreeSet::new();
    let mut budget = Budget {
        left: walk_budget,
        cut: false,
    };
    for pat in patterns {
        let Some((start, comps)) = split_root(pat) else {
            continue;
        };
        let mut matches = Vec::new();
        walk(&start, &comps, &mut matches, &mut budget);
        for m in matches {
            let found = files_under(&m, MAX_FILES + 1);
            if found.is_empty() {
                continue;
            }
            let bytes: u64 = found.iter().map(|f| f.size).sum();
            let inside = install_dir.is_some_and(|d| {
                let (a, b) = (text(&m).to_lowercase(), text(d).to_lowercase());
                a == b || a.starts_with(&format!("{}/", b.trim_end_matches('/')))
            });
            if inside && bytes > MAX_INSTALL_MATCH_BYTES {
                result.warnings.push(format!(
                    "skipped {} ({} MB inside the game folder)",
                    m.display(),
                    bytes / 1_000_000
                ));
                continue;
            }
            roots.insert(m);
            all.extend(found);
            if all.len() > MAX_FILES {
                result.over_limit = true;
                break;
            }
        }
        if result.over_limit {
            break;
        }
    }
    if budget.cut {
        // Files may be missing from the result: not a complete set, so not safe to back up.
        result.over_limit = true;
        result
            .warnings
            .push("stopped looking: the save patterns match too many folders".into());
    }
    result.total_bytes = all.iter().map(|f| f.size).sum();
    if result.total_bytes > MAX_TOTAL_BYTES {
        result.over_limit = true;
    }
    if result.over_limit {
        result.warnings.push(format!(
            "save set too large to back up (limit {} GB, {} files)",
            MAX_TOTAL_BYTES >> 30,
            MAX_FILES
        ));
    }
    result.files = all.into_iter().collect();
    result.roots = roots.into_iter().collect();
    result
}

#[cfg(test)]
mod tests {
    use super::super::manifest::test_game as game;
    use super::*;
    use std::collections::BTreeMap;

    fn env(base: &Path) -> SaveEnv {
        SaveEnv {
            home: Some(base.join("home")),
            win_app_data: Some(base.join("home/AppData/Roaming")),
            win_local_app_data: Some(base.join("home/AppData/Local")),
            win_local_app_data_low: Some(base.join("home/AppData/LocalLow")),
            win_documents: Some(base.join("home/Documents")),
            win_public: None,
            win_program_data: None,
            win_dir: None,
            os_user_name: Some("tester".into()),
            steam_root: Some(base.join("Steam")),
        }
    }

    fn entry(files: &[(&str, &[&str], Vec<When>)]) -> Entry {
        Entry {
            name: "Test Game".into(),
            install_dir: Some("TestDir".into()),
            files: files
                .iter()
                .map(|(p, t, w)| FileRule {
                    path: (*p).into(),
                    tags: t.iter().map(|s| (*s).to_string()).collect(),
                    when: w.clone(),
                })
                .collect(),
            ..Entry::default()
        }
    }

    fn touch(p: &Path, body: &str) {
        fs::create_dir_all(p.parent().unwrap()).unwrap();
        fs::write(p, body).unwrap();
    }

    #[test]
    fn wildcards() {
        assert!(wild_match("*.sav", "Slot1.SAV"));
        assert!(wild_match("slot?.sav", "slot1.sav"));
        assert!(!wild_match("slot?.sav", "slot12.sav"));
        assert!(wild_match("a*b*c", "aXXbYYc"));
        assert!(!wild_match("a*b*c", "aXXbYY"));
        assert!(wild_match("*", ""));
        assert!(wild_match("[x]*", "[x]1"));
    }

    #[test]
    fn placeholders_expand_with_several_values() {
        let d = tempfile::tempdir().unwrap();
        let e = env(d.path());
        touch(&d.path().join("Steam/userdata/111/x"), "");
        touch(&d.path().join("Steam/userdata/222/x"), "");
        touch(&d.path().join("Steam/userdata/0/x"), "");
        let mut g = game(Source::Steam, "730", "CS");
        g.install_dir = Some(PathBuf::from("/lib/steamapps/common/CS"));
        let en = entry(&[]);
        let got = expand(
            "<root>/userdata/<storeUserId>/<storeGameId>/remote",
            &g,
            &en,
            &e,
        );
        let steam = text(&d.path().join("Steam"));
        assert_eq!(
            got,
            [
                "/lib/userdata/111/730/remote".to_string(),
                "/lib/userdata/222/730/remote".to_string(),
                format!("{steam}/userdata/111/730/remote"),
                format!("{steam}/userdata/222/730/remote"),
            ]
        );
        assert_eq!(
            expand(r"<base>\Saves\<game>-<osUserName>", &g, &en, &e),
            ["/lib/steamapps/common/CS/Saves/TestDir-tester"]
        );
        // No value (winPublic, xdg, unknown): the template is dropped.
        assert!(expand("<winPublic>/x", &g, &en, &e).is_empty());
        assert!(expand("<xdgConfig>/x", &g, &en, &e).is_empty());
        assert!(expand("<nope>/x", &g, &en, &e).is_empty());
        // A non-Steam game has no user folders: `*`.
        let g2 = game(Source::Gog, "5", "G");
        assert_eq!(expand("/a/<storeUserId>/b", &g2, &en, &e), ["/a/*/b"]);
        assert_eq!(expand("/a/<storeGameId>", &g2, &en, &e), ["/a/5"]);
    }

    #[test]
    fn when_and_tags_select_rules() {
        let win = When {
            os: Some("windows".into()),
            store: None,
        };
        let linux = When {
            os: Some("linux".into()),
            store: None,
        };
        let steam = When {
            os: None,
            store: Some("steam".into()),
        };
        let gog_win = When {
            os: Some("windows".into()),
            store: Some("gog".into()),
        };
        assert!(when_applies(&[], Source::Epic));
        assert!(when_applies(std::slice::from_ref(&win), Source::Epic));
        assert!(!when_applies(std::slice::from_ref(&linux), Source::Steam));
        assert!(when_applies(&[linux, win], Source::Steam));
        assert!(when_applies(std::slice::from_ref(&steam), Source::Steam));
        assert!(!when_applies(std::slice::from_ref(&steam), Source::Gog));
        assert!(!when_applies(
            std::slice::from_ref(&steam),
            Source::Battlenet
        ));
        assert!(when_applies(&[steam], Source::Manual));
        assert!(when_applies(&[gog_win], Source::Gog));
        let t = |v: &[&str]| v.iter().map(|s| (*s).to_string()).collect::<Vec<_>>();
        assert!(tags_apply(&[], false));
        assert!(tags_apply(&t(&["save"]), false));
        assert!(tags_apply(&t(&["config", "save"]), false));
        assert!(!tags_apply(&t(&["config"]), false));
        assert!(tags_apply(&t(&["config"]), true));
    }

    #[test]
    fn patterns_follow_when_tags_config_and_manual_paths() {
        let d = tempfile::tempdir().unwrap();
        let e = env(d.path());
        let win = vec![When {
            os: Some("windows".into()),
            store: None,
        }];
        let linux = vec![When {
            os: Some("linux".into()),
            store: None,
        }];
        let en = entry(&[
            ("<winAppData>/G/saves", &["save"], win.clone()),
            ("<winAppData>/G/settings.ini", &["config"], win),
            ("<xdgConfig>/G", &["save"], vec![]),
            ("<home>/.g", &["save"], linux),
        ]);
        let g = game(Source::Steam, "1", "Test Game");
        let mut cfg = SavesConfig::default();
        let roam = text(&d.path().join("home/AppData/Roaming"));
        assert_eq!(
            patterns_for(&g, &[&en], &cfg, &e),
            [format!("{roam}/G/saves")]
        );
        cfg.include_config = true;
        cfg.extra_paths = BTreeMap::from([(
            "steam:1".to_string(),
            vec![
                PathBuf::from("C:/my/own/saves"),
                PathBuf::from("relative/x"),
            ],
        )]);
        assert_eq!(
            patterns_for(&g, &[&en], &cfg, &e),
            [
                format!("{roam}/G/saves"),
                format!("{roam}/G/settings.ini"),
                "C:/my/own/saves".to_string()
            ]
        );
    }

    #[test]
    fn scan_globs_folders_and_dedupes() {
        let d = tempfile::tempdir().unwrap();
        let b = d.path();
        touch(&b.join("s/slot1.sav"), "1");
        touch(&b.join("s/slot2.sav"), "22");
        touch(&b.join("s/readme.txt"), "x");
        touch(&b.join("s/deep/a/b/c.sav"), "333");
        touch(&b.join("dir/one"), "a");
        touch(&b.join("dir/sub/two"), "bb");
        let base = text(b);
        let sc = scan(
            &[
                format!("{base}/s/*.SAV"),
                format!("{base}/s/**/*.sav"),
                format!("{base}/dir"),
                format!("{base}/dir/one"),
                format!("{base}/nothing/here/*"),
                "relative/x".into(),
            ],
            None,
        );
        let names: Vec<String> = sc
            .files
            .iter()
            .map(|f| {
                f.path
                    .strip_prefix(b)
                    .unwrap()
                    .to_string_lossy()
                    .replace('\\', "/")
            })
            .collect();
        assert_eq!(
            names,
            [
                "dir/one",
                "dir/sub/two",
                "s/deep/a/b/c.sav",
                "s/slot1.sav",
                "s/slot2.sav"
            ]
        );
        assert_eq!(sc.total_bytes, 1 + 2 + 3 + 1 + 2);
        assert!(!sc.over_limit);
        assert!(sc.files.iter().all(|f| f.mtime > 0));
        assert!(sc.roots.contains(&b.join("dir")));
    }

    #[test]
    fn symlinks_are_not_followed() {
        #[cfg(unix)]
        {
            let d = tempfile::tempdir().unwrap();
            touch(&d.path().join("real/a"), "x");
            std::os::unix::fs::symlink(d.path().join("real"), d.path().join("saves/link"))
                .unwrap_or_else(|_| {
                    fs::create_dir_all(d.path().join("saves")).unwrap();
                    std::os::unix::fs::symlink(d.path().join("real"), d.path().join("saves/link"))
                        .unwrap();
                });
            let sc = scan(&[format!("{}/saves", text(d.path()))], None);
            assert!(sc.files.is_empty());
        }
    }

    #[test]
    fn big_folder_inside_the_install_dir_is_skipped_with_a_warning() {
        let d = tempfile::tempdir().unwrap();
        let game_dir = d.path().join("game");
        touch(&game_dir.join("data/huge.bin"), "x");
        touch(&game_dir.join("Saves/a.sav"), "y");
        // Pretend `data` is huge by lowering the bar through a sparse file.
        let f = fs::OpenOptions::new()
            .write(true)
            .open(game_dir.join("data/huge.bin"))
            .unwrap();
        f.set_len(MAX_INSTALL_MATCH_BYTES + 1).unwrap();
        let base = text(&game_dir);
        let sc = scan(
            &[format!("{base}/data"), format!("{base}/Saves")],
            Some(&game_dir),
        );
        assert_eq!(sc.files.len(), 1);
        assert!(sc.files[0].path.ends_with("a.sav"));
        assert_eq!(sc.warnings.len(), 1);
        // The same folder outside the install dir is accepted.
        let sc = scan(&[format!("{base}/data")], None);
        assert_eq!(sc.files.len(), 1);
    }

    #[test]
    fn covers_matches_patterns_and_their_children() {
        let p = "C:/Users/u/AppData/Roaming/G/*/saves";
        assert!(covers(
            p,
            Path::new("C:/Users/u/AppData/Roaming/G/slot1/saves/a.sav")
        ));
        assert!(covers(p, Path::new("C:/USERS/u/appdata/roaming/g/x/SAVES")));
        assert!(!covers(
            p,
            Path::new("C:/Users/u/AppData/Roaming/G/x/other/a")
        ));
        assert!(!covers(p, Path::new("C:/Users/u/AppData/Roaming/G/saves")));
        assert!(covers("C:/a/**/c", Path::new("C:/a/b/b/c/d")));
        assert!(covers("C:/a/**/c", Path::new("C:/a/c")));
        assert!(!covers("C:/a/b", Path::new("C:/a")));
        assert!(!covers("C:/a/b", Path::new("C:/other/a/b")));
        assert!(covers(
            "C:/Users/u/Saves",
            Path::new(r"c:\users\U\saves\x.sav")
        ));
        assert!(!covers("relative", Path::new("relative/x")));
    }

    /// SB-2: only `<root>/userdata/<storeUserId>` holds Steam's 32-bit account ids.
    #[test]
    fn store_user_id_outside_userdata_is_a_wildcard() {
        let d = tempfile::tempdir().unwrap();
        let e = env(d.path());
        touch(&d.path().join("Steam/userdata/39734721/x"), "");
        let mut g = game(Source::Steam, "1245620", "Elden Ring");
        g.install_dir = Some(PathBuf::from("/lib/steamapps/common/ELDEN RING"));
        let en = entry(&[]);
        let got = expand("<winAppData>/EldenRing/<storeUserId>", &g, &en, &e);
        assert_eq!(got.len(), 1);
        assert!(got[0].ends_with("/AppData/Roaming/EldenRing/*"), "{got:?}");
        // Inside userdata the account ids are still used.
        let got = expand("<root>/userdata/<storeUserId>/1245620/remote", &g, &en, &e);
        assert!(
            got.iter().any(|p| p.contains("/userdata/39734721/")),
            "{got:?}"
        );
        assert!(got.iter().all(|p| !p.contains('*')), "{got:?}");

        // End to end: the game keeps its saves in a SteamID64 folder under AppData.
        let id64 = d
            .path()
            .join("home/AppData/Roaming/EldenRing/76561198000000001");
        touch(&id64.join("ER0000.sl2"), "save");
        let sc = scan(&got_patterns(&g, &en, &e), None);
        assert_eq!(sc.files.len(), 1);
        assert!(sc.files[0].path.ends_with("ER0000.sl2"));
    }

    fn got_patterns(g: &Game, en: &Entry, e: &SaveEnv) -> Vec<String> {
        let en = Entry {
            files: vec![FileRule {
                path: "<winAppData>/EldenRing/<storeUserId>".into(),
                tags: vec!["save".into()],
                when: Vec::new(),
            }],
            ..en.clone()
        };
        patterns_for(g, &[&en], &SavesConfig::default(), e)
    }

    /// SB-3.
    #[test]
    fn parent_components_are_collapsed_when_expanding() {
        let d = tempfile::tempdir().unwrap();
        let e = env(d.path());
        let g = game(Source::Gog, "5", "G");
        let en = entry(&[]);
        let low = text(&d.path().join("home/AppData/LocalLow"));
        assert_eq!(
            expand("<winLocalAppData>/../LocalLow/Co/G", &g, &en, &e),
            [format!("{low}/Co/G")]
        );
        assert_eq!(collapse_parent("/a/b/../c/./d").as_deref(), Some("/a/c/d"));
        assert_eq!(collapse_parent("C:/a/b/../../c").as_deref(), Some("C:/c"));
        // Above the root, or after a wildcard: not a path we can name.
        assert_eq!(collapse_parent("/../a"), None);
        assert_eq!(collapse_parent("C:/.."), None);
        assert_eq!(collapse_parent("/a/*/../b"), None);
    }

    /// SB-1: running out of walk budget is not silent.
    #[test]
    fn running_out_of_walk_budget_sets_over_limit() {
        let d = tempfile::tempdir().unwrap();
        for i in 0..6 {
            touch(&d.path().join(format!("s/d{i}/f")), "x");
        }
        let pat = format!("{}/s/**", text(d.path()));
        let sc = scan_with_budget(std::slice::from_ref(&pat), None, 3);
        assert!(sc.over_limit);
        assert!(
            sc.warnings.iter().any(|w| w.contains("too many")),
            "{:?}",
            sc.warnings
        );
        let full = scan(&[pat], None);
        assert!(!full.over_limit);
        assert_eq!(full.files.len(), 6);
    }

    /// SB-5.
    #[test]
    fn windows_absolute_paths_need_a_disk_and_a_root() {
        for ok in [
            r"C:\Users\a",
            "C:/Users/a",
            "d:/x",
            r"\\?\C:\Users\a",
            "C:/",
        ] {
            assert!(windows_disk_rest(ok).is_some(), "{ok}");
        }
        for bad in [
            r"C:Users\a",
            "C:a",
            "C:",
            "/Users/a",
            r"\Users\a",
            r"\\server\share\a",
            r"\\?\UNC\server\share",
            "relative/a",
            "",
        ] {
            assert!(windows_disk_rest(bad).is_none(), "{bad}");
        }
        assert_eq!(windows_disk_rest(r"C:\Users\a"), Some(r"Users\a"));
        // The pattern side agrees: `C:Users` is not read as `C:/Users`.
        assert!(split_root("C:Users/a").is_none());
        assert!(!covers("C:/Users", Path::new("C:Users/a")));
        assert!(split_root("C:/Users/a").is_some());
    }
}
