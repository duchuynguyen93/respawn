use std::path::PathBuf;

use super::ScanOutcome;
use crate::model::{Cover, Game, GameId, Launch, Source};

// Format knowledge: Ubisoft Connect writes `HKLM\SOFTWARE\(WOW6432Node\)ubisoft\Launcher\Installs\<id>`
// with an `InstallDir` value; the name of the game is the last folder of that path, and
// `uplay://launch/<id>` starts it.

/// One `Installs\<id>` registry key, read by the Windows backend (`InstallDir` with `/`
/// already turned into `\`).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct UbisoftEntry {
    pub id: String,
    pub install_dir: PathBuf,
}

/// Last folder name of the install dir, either separator.
fn folder_name(dir: &std::path::Path) -> Option<String> {
    let s = dir.to_string_lossy();
    s.split(['/', '\\'])
        .rfind(|c| !c.is_empty())
        .map(str::to_string)
}

pub fn ubisoft_to_game(e: &UbisoftEntry) -> Option<Game> {
    let id = e.id.trim();
    if id.is_empty() {
        return None;
    }
    Some(Game {
        id: GameId::new(Source::Ubisoft, id),
        source: Source::Ubisoft,
        title: folder_name(&e.install_dir)?,
        install_dir: Some(e.install_dir.clone()),
        exe: None,
        launch: Launch::Uri(format!("uplay://launch/{id}")),
        cover: Cover::default(),
        size_bytes: None,
    })
}

/// Entries whose folder is gone (uninstalled without Ubisoft Connect noticing) are dropped.
pub fn scan_ubisoft(entries: &[UbisoftEntry]) -> ScanOutcome {
    let mut out = ScanOutcome::default();
    for e in entries {
        if !e.install_dir.is_dir() {
            log::debug!("ubisoft {}: {} is gone", e.id, e.install_dir.display());
            continue;
        }
        match ubisoft_to_game(e) {
            Some(g) if !out.games.iter().any(|x| x.id == g.id) => out.games.push(g),
            Some(_) => {}
            None => out
                .warnings
                .push(format!("ubisoft {}: cannot read the entry", e.id)),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn game_from_entry() {
        let g = ubisoft_to_game(&UbisoftEntry {
            id: "5059".into(),
            install_dir: PathBuf::from(r"C:\Games\Ubisoft\Far Cry 6\"),
        })
        .unwrap();
        assert_eq!(g.id, GameId("ubisoft:5059".into()));
        assert_eq!(g.title, "Far Cry 6");
        assert_eq!(g.source, Source::Ubisoft);
        assert_eq!(g.launch, Launch::Uri("uplay://launch/5059".into()));
        assert_eq!(
            g.install_dir,
            Some(PathBuf::from(r"C:\Games\Ubisoft\Far Cry 6\"))
        );
        assert!(
            ubisoft_to_game(&UbisoftEntry {
                id: " ".into(),
                install_dir: PathBuf::from("/x"),
            })
            .is_none()
        );
    }

    #[test]
    fn scan_skips_missing_dirs_and_duplicates() {
        let t = tempfile::tempdir().unwrap();
        let a = t.path().join("Assassin's Creed");
        std::fs::create_dir_all(&a).unwrap();
        let entry = |id: &str, dir: PathBuf| UbisoftEntry {
            id: id.into(),
            install_dir: dir,
        };
        let out = scan_ubisoft(&[
            entry("1", a.clone()),
            entry("2", t.path().join("gone")),
            entry("1", a.clone()),
            entry("", a),
        ]);
        assert_eq!(out.games.len(), 1);
        assert_eq!(out.games[0].title, "Assassin's Creed");
        assert_eq!(out.warnings.len(), 1);
    }
}
