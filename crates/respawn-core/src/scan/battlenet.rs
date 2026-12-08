use std::path::{Path, PathBuf};

use super::{ScanOutcome, UninstallEntry};
use crate::model::{Cover, Game, GameId, Launch, Source};

// Product table and detection rules: Playnite PlayniteExtensions (BattleNetLibrary), MIT,
// Copyright (c) 2020 Josef Nemec. Only products of `BNetAppType.Default` are kept (the
// Classic ones are found by display name, not supported yet). Each game's Uninstall entry has
// an `UninstallString` holding `... Battle.net ... --uid=<InternalId>... ...`, and the game
// starts through the client with `--exec="launch <ProductId>"`.

/// (ProductId, InternalId, name), in the order Playnite matches them: the first product whose
/// InternalId is a case-insensitive prefix of the uid wins.
const PRODUCTS: &[(&str, &str, &str)] = &[
    ("WoW", "wow", "World of Warcraft"),
    ("D3", "diablo3", "Diablo III"),
    ("S2", "s2", "StarCraft II"),
    ("S1", "s1", "StarCraft"),
    ("WTCG", "hs_beta", "Hearthstone"),
    ("Hero", "heroes", "Heroes of the Storm"),
    ("Pro", "prometheus", "Overwatch 2"),
    ("VIPR", "viper", "Call of Duty: Black Ops 4"),
    ("ODIN", "odin", "Call of Duty: Modern Warfare"),
    ("W3", "w3", "Warcraft III: Reforged"),
    (
        "LAZR",
        "lazarus",
        "Call of Duty: Modern Warfare 2 Campaign Remastered",
    ),
    ("ZEUS", "zeus", "Call of Duty: Black Ops Cold War"),
    ("WLBY", "wlby", "Crash Bandicoot 4"),
    ("OSI", "osi", "Diablo II: Resurrected"),
    ("RTRO", "rtro", "Blizzard Arcade Collection"),
    ("FORE", "fore", "Call of Duty: Vanguard"),
    ("ANBS", "anbs", "Diablo Immortal"),
    ("AUKS", "auks", "Call of Duty: Modern Warfare II"),
    ("Fen", "Fen", "Diablo IV"),
    ("D1", "D1", "Diablo"),
    ("W1R", "w1r", "Warcraft: Remastered"),
    ("W2R", "w2r", "Warcraft II: Remastered"),
    ("W1", "w1", "Warcraft: Orcs & Humans"),
    ("W2", "w2", "Warcraft II: Battle.net Edition"),
    ("GRY", "gryphon", "Warcraft Rumble"),
    ("ARIS", "aris", "Doom: The Dark Ages"),
    ("SCOR", "scorpio", "Sea of Thieves"),
    ("ARK", "arkansas", "The Outer Worlds 2"),
    ("LBRA", "libra", "Tony Hawk's Pro Skater 3 + 4"),
    ("PNTA", "pinta", "Call of Duty: Modern Warfare III"),
    ("AQUA", "aqua", "Avowed"),
];

const CLIENT_DISPLAY_NAME: &str = "Battle.net";
const CLIENT_EXE: &str = "Battle.net.exe";
const UID_FLAG: &str = "--uid=";

/// The `--uid=` value of an Uninstall string that belongs to Battle.net.
pub fn parse_uid(uninstall_string: &str) -> Option<String> {
    let at = uninstall_string.find(CLIENT_DISPLAY_NAME)?;
    let rest = &uninstall_string[at..];
    let value = &rest[rest.find(UID_FLAG)? + UID_FLAG.len()..];
    let end = value.find(char::is_whitespace).unwrap_or(value.len());
    let uid = value[..end].trim_matches('"');
    (!uid.is_empty()).then(|| uid.to_string())
}

/// (ProductId, name) of the product a uid belongs to.
pub fn product_for_uid(uid: &str) -> Option<(&'static str, &'static str)> {
    let uid = uid.to_lowercase();
    PRODUCTS
        .iter()
        .find(|(_, internal, _)| uid.starts_with(&internal.to_lowercase()))
        .map(|(product, _, name)| (*product, *name))
}

/// `Battle.net.exe` inside the install location of the client's own Uninstall entry.
pub fn client_exe_from_entries(entries: &[UninstallEntry]) -> Option<PathBuf> {
    entries
        .iter()
        .find(|e| e.display_name.as_deref() == Some(CLIENT_DISPLAY_NAME))
        .and_then(|e| e.install_location.as_deref())
        .map(|dir| dir.join(CLIENT_EXE))
}

/// Installed Default-type products. `client_exe` starts them; without it nothing can be
/// launched, so the games are dropped with one warning.
pub fn scan_battlenet(entries: &[UninstallEntry], client_exe: Option<&Path>) -> ScanOutcome {
    let mut out = ScanOutcome::default();
    for e in entries {
        let (Some(uninstall), Some(location)) =
            (e.uninstall_string.as_deref(), e.install_location.as_deref())
        else {
            continue;
        };
        let Some(uid) = parse_uid(uninstall) else {
            continue;
        };
        let name = e.display_name.as_deref().unwrap_or_default();
        if name.ends_with("Test") || name.ends_with("Beta") {
            continue;
        }
        let Some((product, title)) = product_for_uid(&uid) else {
            continue;
        };
        if !location.is_dir() {
            continue;
        }
        let id = GameId::new(Source::Battlenet, product);
        if out.games.iter().any(|g| g.id == id) {
            continue;
        }
        let Some(client) = client_exe else {
            if out.warnings.is_empty() {
                out.warnings
                    .push("battle.net: games found but the client is not installed".into());
            }
            continue;
        };
        out.games.push(Game {
            id,
            source: Source::Battlenet,
            title: title.to_string(),
            install_dir: Some(location.to_path_buf()),
            exe: None,
            launch: Launch::Exe {
                path: client.to_path_buf(),
                args: vec![format!("--exec=launch {product}")],
                cwd: client.parent().map(Path::to_path_buf),
            },
            cover: Cover::default(),
            size_bytes: None,
        });
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(name: &str, uninstall: Option<&str>, loc: Option<&Path>) -> UninstallEntry {
        UninstallEntry {
            key_name: name.into(),
            display_name: Some(name.into()),
            publisher: Some("Blizzard Entertainment".into()),
            install_location: loc.map(Path::to_path_buf),
            uninstall_string: uninstall.map(Into::into),
        }
    }

    const D4: &str = r#""C:\ProgramData\Battle.net\Agent\Blizzard Uninstaller.exe" --lang=enUS --uid=fen --displayname="Diablo IV""#;

    #[test]
    fn uid_parsing() {
        assert_eq!(parse_uid(D4).as_deref(), Some("fen"));
        assert_eq!(
            parse_uid(r"C:\x\Battle.net\u.exe --uid=wow_classic --lang=x").as_deref(),
            Some("wow_classic")
        );
        assert_eq!(
            parse_uid(r"Battle.net --uid=s2").as_deref(),
            Some("s2"),
            "uid at the end of the string"
        );
        assert_eq!(parse_uid(r"C:\Other\u.exe --uid=fen"), None);
        assert_eq!(parse_uid("Battle.net --lang=x"), None);
        assert_eq!(parse_uid("Battle.net --uid= --lang=x"), None);
        assert_eq!(parse_uid(""), None);
    }

    #[test]
    fn products_match_by_prefix_ignoring_case() {
        assert_eq!(product_for_uid("FEN"), Some(("Fen", "Diablo IV")));
        assert_eq!(
            product_for_uid("wow_classic"),
            Some(("WoW", "World of Warcraft"))
        );
        // W1R is listed before W1, so it wins for its own uid.
        assert_eq!(
            product_for_uid("w1r"),
            Some(("W1R", "Warcraft: Remastered"))
        );
        assert_eq!(product_for_uid("nothing"), None);
        // Classic products are not in the table.
        assert!(PRODUCTS.iter().all(|(p, _, _)| *p != "D2" && *p != "W3C"));
    }

    #[test]
    fn client_is_found_by_display_name() {
        let dir = PathBuf::from(r"C:\Program Files (x86)\Battle.net");
        let entries = [
            entry("Other", None, Some(Path::new("/o"))),
            entry("Battle.net", None, Some(&dir)),
        ];
        assert_eq!(
            client_exe_from_entries(&entries),
            Some(dir.join("Battle.net.exe"))
        );
        assert_eq!(client_exe_from_entries(&entries[..1]), None);
    }

    #[test]
    fn scan_builds_games_with_the_launch_command() {
        let t = tempfile::tempdir().unwrap();
        let d4 = t.path().join("Diablo IV");
        let wow = t.path().join("World of Warcraft");
        for d in [&d4, &wow] {
            std::fs::create_dir_all(d).unwrap();
        }
        let mut beta = entry("Diablo IV Beta", Some(D4), Some(&d4));
        beta.display_name = Some("Diablo IV Beta".into());
        let entries = [
            entry("Diablo IV", Some(D4), Some(&d4)),
            // The same product twice (two installs): one game.
            entry("Diablo IV", Some(D4), Some(&d4)),
            entry(
                "World of Warcraft",
                Some("Battle.net --uid=wow_classic"),
                Some(&wow),
            ),
            beta,
            entry(
                "Gone",
                Some("Battle.net --uid=osi"),
                Some(&t.path().join("gone")),
            ),
            entry("Unknown", Some("Battle.net --uid=zzz"), Some(&d4)),
            entry("No string", None, Some(&d4)),
            entry("No location", Some(D4), None),
        ];
        let client = Path::new("/bnet/Battle.net.exe");
        let out = scan_battlenet(&entries, Some(client));
        assert!(out.warnings.is_empty());
        assert_eq!(out.games.len(), 2);
        let g = &out.games[0];
        assert_eq!(g.id, GameId("battlenet:Fen".into()));
        assert_eq!(g.title, "Diablo IV");
        assert_eq!(g.source, Source::Battlenet);
        assert_eq!(g.install_dir.as_deref(), Some(d4.as_path()));
        assert_eq!(
            g.launch,
            Launch::Exe {
                path: client.to_path_buf(),
                args: vec!["--exec=launch Fen".into()],
                cwd: Some(PathBuf::from("/bnet")),
            }
        );
        assert_eq!(out.games[1].id, GameId("battlenet:WoW".into()));
    }

    #[test]
    fn scan_without_client_warns_once() {
        let t = tempfile::tempdir().unwrap();
        let entries = [
            entry("Diablo IV", Some(D4), Some(t.path())),
            entry(
                "World of Warcraft",
                Some("Battle.net --uid=wow"),
                Some(t.path()),
            ),
        ];
        let out = scan_battlenet(&entries, None);
        assert!(out.games.is_empty());
        assert_eq!(out.warnings.len(), 1);
        // No games at all: no warning either.
        assert!(scan_battlenet(&[], None).warnings.is_empty());
    }
}
