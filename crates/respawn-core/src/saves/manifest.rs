//! The Ludusavi manifest: download target, streaming parse and the subset kept on disk.
//!
//! The manifest is ~18 MB of YAML with ~53k games. It is never parsed as one document. The
//! file is cut into one chunk per top-level key (the generator writes sorted, two-space
//! indented YAML, so every game starts on a line in column 0) and each chunk is parsed on its
//! own, so memory stays at one game's worth. Only games that match the library are kept:
//! Steam by `steam.id` / `id.steamExtra`, GOG by `gog.id` / `id.gogExtra`, anything else by
//! normalised title or `alias`.
//!
//! Data: Ludusavi manifest (code MIT) built from PCGamingWiki (CC BY-NC-SA). It is fetched at
//! run time and never shipped with the repo.

use std::collections::{BTreeMap, HashSet};
use std::fs::File;
use std::io::{BufRead, BufReader};
use std::path::Path;

use saphyr::{LoadableYamlNode, ScalarOwned, YamlOwned};
use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::library::fold;
use crate::model::{Game, GameId, Source};

pub const MANIFEST_URL: &str = "https://raw.githubusercontent.com/mtkennerly/ludusavi-manifest/refs/heads/data/data/manifest.yaml";
pub const SUBSET_VERSION: u32 = 1;

#[derive(Debug, Error)]
pub enum ManifestError {
    #[error("io: {0}")]
    Io(#[from] std::io::Error),
    #[error("not a Ludusavi manifest: {0}")]
    Format(String),
}

/// One `when` constraint. `None` means "any".
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct When {
    pub os: Option<String>,
    pub store: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileRule {
    /// With placeholders, `/` separators.
    pub path: String,
    pub tags: Vec<String>,
    pub when: Vec<When>,
}

/// Kept for the registry part (M5b); nothing reads it yet.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RegistryRule {
    pub path: String,
    pub tags: Vec<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Entry {
    pub name: String,
    /// First `installDir` key (the `<game>` placeholder).
    pub install_dir: Option<String>,
    pub steam_id: Option<u64>,
    pub steam_extra: Vec<u64>,
    pub gog_id: Option<u64>,
    pub gog_extra: Vec<u64>,
    pub files: Vec<FileRule>,
    pub registry: Vec<RegistryRule>,
}

/// What is kept on disk: `<data>/saves/manifest-subset.json`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Subset {
    pub version: u32,
    pub etag: Option<String>,
    /// Unix seconds of the last successful check (download or `304`).
    pub fetched_at: u64,
    /// Ids of the library games the filter looked at; a game outside it needs a new filter pass.
    pub considered: Vec<String>,
    /// `normalised alias -> normalised target name`, for aliases that matter to the library.
    pub aliases: BTreeMap<String, String>,
    pub entries: Vec<Entry>,
}

impl Default for Subset {
    fn default() -> Self {
        Subset {
            version: SUBSET_VERSION,
            etag: None,
            fetched_at: 0,
            considered: Vec::new(),
            aliases: BTreeMap::new(),
            entries: Vec::new(),
        }
    }
}

/// Lowercase, no diacritics, only letters and digits: `Baldur's Gate 3™` -> `baldursgate3`.
pub fn normalize_name(s: &str) -> String {
    fold(s).chars().filter(|c| c.is_alphanumeric()).collect()
}

/// What the filter needs to know about a library game.
#[derive(Clone, Debug)]
pub struct LibraryKey {
    pub id: GameId,
    pub steam_id: Option<u64>,
    pub gog_id: Option<u64>,
    pub name: String,
}

impl LibraryKey {
    pub fn of(game: &Game) -> LibraryKey {
        let key = game.id.as_str().split_once(':').map_or("", |(_, k)| k);
        let num = key.parse::<u64>().ok();
        LibraryKey {
            id: game.id.clone(),
            steam_id: (game.source == Source::Steam).then_some(num).flatten(),
            gog_id: (game.source == Source::Gog).then_some(num).flatten(),
            name: normalize_name(&game.title),
        }
    }
}

/// Cut `path` into chunks, parse each and keep the ones `keep` accepts. Returns the kept
/// entries and every alias seen as `(normalised alias, target name)`.
fn stream(
    path: &Path,
    mut keep: impl FnMut(&Entry) -> bool,
    mut alias_seen: impl FnMut(&str, &str),
) -> Result<Vec<Entry>, ManifestError> {
    let mut reader = BufReader::with_capacity(256 * 1024, File::open(path)?);
    let mut out = Vec::new();
    let mut chunk = String::new();
    let mut line = String::new();
    let mut games = 0usize;
    let mut flush = |chunk: &mut String, out: &mut Vec<Entry>| -> Result<(), ManifestError> {
        if chunk.is_empty() {
            return Ok(());
        }
        let parsed = parse_chunk(chunk);
        chunk.clear();
        games += 1;
        match parsed {
            Some((entry, alias)) => {
                if let Some(target) = alias {
                    alias_seen(&normalize_name(&entry.name), &target);
                } else if keep(&entry) {
                    out.push(entry);
                }
                Ok(())
            }
            // One broken game must not lose the other 53k.
            None => Ok(()),
        }
    };
    loop {
        line.clear();
        if reader.read_line(&mut line)? == 0 {
            break;
        }
        let first = line.as_bytes().first().copied().unwrap_or(b'\n');
        let continues = matches!(first, b' ' | b'\t' | b'\n' | b'\r' | b'#') && !chunk.is_empty();
        let skip = matches!(first, b'#' | b'\n' | b'\r') && chunk.is_empty()
            || line.starts_with("---") && chunk.is_empty();
        if skip {
            continue;
        }
        if !continues {
            flush(&mut chunk, &mut out)?;
            if matches!(first, b' ' | b'\t') {
                return Err(ManifestError::Format("indented first line".into()));
            }
        }
        chunk.push_str(&line);
    }
    flush(&mut chunk, &mut out)?;
    if games == 0 {
        return Err(ManifestError::Format("no games".into()));
    }
    Ok(out)
}

fn scalar_text(y: &YamlOwned) -> Option<String> {
    match y {
        YamlOwned::Value(ScalarOwned::String(s)) => Some(s.clone()),
        YamlOwned::Value(ScalarOwned::Integer(i)) => Some(i.to_string()),
        YamlOwned::Value(ScalarOwned::Boolean(b)) => Some(b.to_string()),
        YamlOwned::Value(ScalarOwned::FloatingPoint(f)) => Some(f.to_string()),
        YamlOwned::Representation(s, _, _) => Some(s.clone()),
        _ => None,
    }
}

fn int(y: &YamlOwned) -> Option<u64> {
    match y {
        YamlOwned::Value(ScalarOwned::Integer(i)) => u64::try_from(*i).ok(),
        other => scalar_text(other)?.parse().ok(),
    }
}

fn ints(y: Option<&YamlOwned>) -> Vec<u64> {
    y.and_then(YamlOwned::as_sequence)
        .map(|s| s.iter().filter_map(int).collect())
        .unwrap_or_default()
}

fn strings(y: Option<&YamlOwned>) -> Vec<String> {
    y.and_then(YamlOwned::as_sequence)
        .map(|s| s.iter().filter_map(scalar_text).collect())
        .unwrap_or_default()
}

fn whens(y: Option<&YamlOwned>) -> Vec<When> {
    y.and_then(YamlOwned::as_sequence)
        .map(|s| {
            s.iter()
                .map(|w| When {
                    os: w.as_mapping_get("os").and_then(scalar_text),
                    store: w.as_mapping_get("store").and_then(scalar_text),
                })
                .collect()
        })
        .unwrap_or_default()
}

/// One top-level game. The second value is the `alias` target, if the game is only a nickname.
fn parse_chunk(text: &str) -> Option<(Entry, Option<String>)> {
    let docs = YamlOwned::load_from_str(text).ok()?;
    let map = docs.first()?.as_mapping()?;
    let (key, body) = map.iter().next()?;
    let name = scalar_text(key)?;
    let mut e = Entry {
        name,
        ..Entry::default()
    };
    if let Some(alias) = body.as_mapping_get("alias").and_then(scalar_text) {
        return Some((e, Some(alias)));
    }
    e.install_dir = body
        .as_mapping_get("installDir")
        .and_then(YamlOwned::as_mapping)
        .and_then(|m| m.keys().next())
        .and_then(scalar_text);
    e.steam_id = body
        .as_mapping_get("steam")
        .and_then(|s| s.as_mapping_get("id"))
        .and_then(int);
    e.gog_id = body
        .as_mapping_get("gog")
        .and_then(|s| s.as_mapping_get("id"))
        .and_then(int);
    if let Some(id) = body.as_mapping_get("id") {
        e.steam_extra = ints(id.as_mapping_get("steamExtra"));
        e.gog_extra = ints(id.as_mapping_get("gogExtra"));
    }
    if let Some(files) = body.as_mapping_get("files").and_then(YamlOwned::as_mapping) {
        for (p, rule) in files {
            if let Some(path) = scalar_text(p) {
                e.files.push(FileRule {
                    path,
                    tags: strings(rule.as_mapping_get("tags")),
                    when: whens(rule.as_mapping_get("when")),
                });
            }
        }
    }
    if let Some(reg) = body
        .as_mapping_get("registry")
        .and_then(YamlOwned::as_mapping)
    {
        for (p, rule) in reg {
            if let Some(path) = scalar_text(p) {
                e.registry.push(RegistryRule {
                    path,
                    tags: strings(rule.as_mapping_get("tags")),
                });
            }
        }
    }
    Some((e, None))
}

/// Keeps the entries that belong to `keys` (see the module docs). Entries are in manifest order.
pub fn filter_file(path: &Path, keys: &[LibraryKey]) -> Result<Subset, ManifestError> {
    let steam: HashSet<u64> = keys.iter().filter_map(|k| k.steam_id).collect();
    let gog: HashSet<u64> = keys.iter().filter_map(|k| k.gog_id).collect();
    let mut names: HashSet<String> = keys.iter().map(|k| k.name.clone()).collect();
    let mut aliases: BTreeMap<String, String> = BTreeMap::new();
    let mut seen_aliases: Vec<(String, String)> = Vec::new();

    let by_id = |e: &Entry| {
        e.steam_id.is_some_and(|i| steam.contains(&i))
            || e.steam_extra.iter().any(|i| steam.contains(i))
            || e.gog_id.is_some_and(|i| gog.contains(&i))
            || e.gog_extra.iter().any(|i| gog.contains(i))
    };
    let mut kept = stream(
        path,
        |e| by_id(e) || names.contains(&normalize_name(&e.name)),
        |alias, target| seen_aliases.push((alias.to_string(), target.to_string())),
    )?;
    // A library title that is only a nickname: pull in the game it points at.
    let mut wanted: HashSet<String> = HashSet::new();
    for (alias, target) in &seen_aliases {
        if names.contains(alias) {
            let target = normalize_name(target);
            aliases.insert(alias.clone(), target.clone());
            if !kept.iter().any(|e| normalize_name(&e.name) == target) {
                wanted.insert(target);
            }
        }
    }
    if !wanted.is_empty() {
        names = wanted;
        kept.extend(stream(
            path,
            |e| names.contains(&normalize_name(&e.name)),
            |_, _| {},
        )?);
    }
    Ok(Subset {
        version: SUBSET_VERSION,
        etag: None,
        fetched_at: 0,
        considered: keys.iter().map(|k| k.id.as_str().to_string()).collect(),
        aliases,
        entries: kept,
    })
}

impl Subset {
    /// The entries that describe `game`: by store id first, by name (or alias) otherwise.
    pub fn entries_for(&self, game: &Game) -> Vec<&Entry> {
        let key = LibraryKey::of(game);
        let by_id: Vec<&Entry> = self
            .entries
            .iter()
            .filter(|e| {
                key.steam_id
                    .is_some_and(|i| e.steam_id == Some(i) || e.steam_extra.contains(&i))
                    || key
                        .gog_id
                        .is_some_and(|i| e.gog_id == Some(i) || e.gog_extra.contains(&i))
            })
            .collect();
        if !by_id.is_empty() {
            return by_id;
        }
        let mut wanted = vec![key.name.clone()];
        if let Some(t) = self.aliases.get(&key.name) {
            wanted.push(t.clone());
        }
        self.entries
            .iter()
            .filter(|e| wanted.contains(&normalize_name(&e.name)))
            .collect()
    }

    pub fn knows(&self, id: &GameId) -> bool {
        self.considered.iter().any(|c| c == id.as_str())
    }

    /// Number of library games with at least one entry.
    pub fn matched(&self, games: &[Game]) -> usize {
        games
            .iter()
            .filter(|g| !self.entries_for(g).is_empty())
            .count()
    }
}

#[cfg(test)]
pub(crate) const SAMPLE: &str = r#"# comment
---
"!Anyway!":
  cloud:
    steam: true
  files:
    "<winLocalAppData>/anyway":
      tags:
        - save
      when:
        - os: windows
  id:
    steamExtra:
      - 867990
  installDir:
    Anyway: {}
  steam:
    id: 866510
Elden Ring:
  cloud:
    steam: true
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
    "<root>/userdata/<storeUserId>/1245620/remote":
      tags:
        - save
      when:
        - store: steam
  id:
    steamExtra:
      - 2778580
  installDir:
    ELDEN RING: {}
  launch:
    "<base>/Game/start_protected_game.exe":
      - when:
          - store: steam
        workingDir: "<base>/Game"
  steam:
    id: 1245620
Stardew Valley:
  files:
    "<winAppData>/StardewValley/Saves":
      tags:
        - save
      when:
        - os: windows
        - os: linux
          store: gog
  registry:
    HKEY_CURRENT_USER/Software/Stardew:
      tags:
        - config
  steam:
    id: 413150
Disco Elysium:
  files:
    "<winLocalAppDataLow>/ZAUM Studio/Disco Elysium/SaveGames/*.sav":
      tags:
        - save
  gog:
    id: 1771291483
"Disco Elysium - The Final Cut":
  alias: Disco Elysium
"Celeste ™":
  files:
    "<base>/Saves":
      tags:
        - save
"Other Game":
  steam:
    id: 999999
  files:
    "<home>/x":
      tags:
        - save
"#;

#[cfg(test)]
pub(crate) fn test_game(source: Source, key: &str, title: &str) -> Game {
    use crate::model::{Cover, Launch};
    Game {
        id: GameId::new(source, key),
        source,
        title: title.into(),
        install_dir: None,
        exe: None,
        launch: Launch::Uri("x://".into()),
        cover: Cover::default(),
        size_bytes: None,
    }
}

#[cfg(test)]
mod tests {
    use super::test_game as game;
    use super::*;
    use std::path::PathBuf;

    fn sample_file() -> (tempfile::TempDir, PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("manifest.yaml");
        std::fs::write(&p, SAMPLE).unwrap();
        (dir, p)
    }

    #[test]
    fn names_are_normalised() {
        assert_eq!(normalize_name("Baldur's Gate 3™"), "baldursgate3");
        assert_eq!(normalize_name("CELESTE ®"), "celeste");
        assert_eq!(normalize_name("Pokémon: Trận"), "pokemontran");
    }

    #[test]
    fn filter_keeps_steam_gog_name_and_alias_matches_only() {
        let (_d, p) = sample_file();
        let games = [
            game(Source::Steam, "2778580", "Elden Ring Nightreign"), // steamExtra
            game(Source::Steam, "866510", "Anyway"),
            game(Source::Gog, "1771291483", "Disco Elysium"),
            game(Source::Epic, "Celeste", "Celeste"),
            game(Source::Epic, "x", "Disco Elysium - The Final Cut"), // alias
        ];
        let keys: Vec<_> = games.iter().map(LibraryKey::of).collect();
        let s = filter_file(&p, &keys).unwrap();
        let names: Vec<&str> = s.entries.iter().map(|e| e.name.as_str()).collect();
        assert_eq!(
            names,
            ["!Anyway!", "Elden Ring", "Disco Elysium", "Celeste ™"]
        );
        assert_eq!(s.aliases["discoelysiumthefinalcut"], "discoelysium");
        assert!(s.considered.contains(&"gog:1771291483".to_string()));
        // Entries for games outside the library are gone.
        assert!(!names.contains(&"Other Game"));
        assert!(!names.contains(&"Stardew Valley"));
        let anyway = &s.entries[0];
        assert_eq!(anyway.steam_id, Some(866510));
        assert_eq!(anyway.steam_extra, [867990]);
        assert_eq!(anyway.install_dir.as_deref(), Some("Anyway"));
        let elden = &s.entries[1];
        assert_eq!(elden.files.len(), 3);
        assert_eq!(elden.files[1].tags, ["config"]);
        assert_eq!(elden.files[2].when[0].store.as_deref(), Some("steam"));
        // Lookup: the alias title finds the target entry, a Steam id beats the title.
        assert_eq!(s.entries_for(&games[4])[0].name, "Disco Elysium");
        assert_eq!(s.entries_for(&games[0])[0].name, "Elden Ring");
        assert_eq!(s.matched(&games), 5);
    }

    #[test]
    fn alias_target_is_pulled_in_when_the_target_is_not_in_the_library() {
        let (_d, p) = sample_file();
        let games = [game(Source::Epic, "x", "Disco Elysium - The Final Cut")];
        let keys: Vec<_> = games.iter().map(LibraryKey::of).collect();
        let s = filter_file(&p, &keys).unwrap();
        assert_eq!(s.entries.len(), 1);
        assert_eq!(s.entries[0].name, "Disco Elysium");
        assert_eq!(s.entries_for(&games[0]).len(), 1);
    }

    #[test]
    fn registry_and_no_match() {
        let (_d, p) = sample_file();
        let games = [game(Source::Steam, "413150", "Stardew Valley")];
        let keys: Vec<_> = games.iter().map(LibraryKey::of).collect();
        let s = filter_file(&p, &keys).unwrap();
        assert_eq!(s.entries[0].registry[0].tags, ["config"]);
        let none = filter_file(&p, &[]).unwrap();
        assert!(none.entries.is_empty());
    }

    #[test]
    fn garbage_is_an_error_not_a_panic() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("m.yaml");
        std::fs::write(&p, "  indented: true\n").unwrap();
        assert!(filter_file(&p, &[]).is_err());
        std::fs::write(&p, "").unwrap();
        assert!(filter_file(&p, &[]).is_err());
        // One broken game does not stop the rest.
        std::fs::write(&p, "Bad:\n  files: [\nGood:\n  steam:\n    id: 5\n").unwrap();
        let keys = [LibraryKey::of(&game(Source::Steam, "5", "Good"))];
        let s = filter_file(&p, &keys).unwrap();
        assert_eq!(s.entries.len(), 1);
    }
}
