use std::path::PathBuf;

use serde_json::Value;

use super::ScanOutcome;
use crate::model::{Cover, Game, GameId, Launch, Source};

// Format knowledge (rules follow Playnite's Epic library plugin).
const LAUNCH_URI: &str =
    "com.epicgames.launcher://apps/{ns}%3A{item}%3A{app}?action=launch&silent=true";
const ITEM_EXTENSION: &str = "item";
const CATEGORY_GAMES: &str = "games";
const CATEGORY_ADDONS: &str = "addons";
const CATEGORY_ADDONS_LAUNCHABLE: &str = "addons/launchable";
const CATEGORY_PLUGINS: &[&str] = &["plugins", "plugins/engine"];
const ENGINE_COMPATIBLE_PREFIX: &str = "UE_";

fn str_field<'a>(v: &'a Value, key: &str) -> Option<&'a str> {
    v.get(key)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
}

fn string_list(v: &Value, key: &str) -> Vec<String> {
    match v.get(key) {
        Some(Value::Array(a)) => a
            .iter()
            .filter_map(Value::as_str)
            .map(str::to_lowercase)
            .collect(),
        Some(Value::String(s)) => vec![s.to_lowercase()],
        _ => Vec::new(),
    }
}

pub fn parse_epic_item(json: &str) -> Option<Game> {
    let v: Value = serde_json::from_str(json).ok()?;
    let app = str_field(&v, "AppName")?;
    let name = str_field(&v, "DisplayName")?;
    let location = str_field(&v, "InstallLocation")?;

    if v.get("bIsIncompleteInstall").and_then(Value::as_bool) == Some(true) {
        return None;
    }
    // DLC: only when the field is present and differs.
    if let Some(main) = str_field(&v, "MainGameAppName")
        && main != app
    {
        return None;
    }
    let cats = string_list(&v, "AppCategories");
    if !cats.is_empty() {
        let has = |c: &str| cats.iter().any(|x| x == c);
        if !has(CATEGORY_GAMES) {
            return None;
        }
        if has(CATEGORY_ADDONS) && !has(CATEGORY_ADDONS_LAUNCHABLE) {
            return None;
        }
        if CATEGORY_PLUGINS.iter().any(|p| has(p)) {
            return None;
        }
    }
    let prefix = ENGINE_COMPATIBLE_PREFIX.to_lowercase();
    if string_list(&v, "CompatibleApps")
        .iter()
        .any(|c| c.starts_with(&prefix))
    {
        return None;
    }
    if string_list(&v, "TechnicalType")
        .iter()
        .any(|t| t == "plugins/engine")
    {
        return None;
    }

    let install_dir = PathBuf::from(location);
    let exe = str_field(&v, "LaunchExecutable").map(|e| install_dir.join(e));
    let launch = match (
        str_field(&v, "CatalogNamespace"),
        str_field(&v, "CatalogItemId"),
    ) {
        (Some(ns), Some(item)) => Launch::Uri(
            LAUNCH_URI
                .replace("{ns}", ns)
                .replace("{item}", item)
                .replace("{app}", app),
        ),
        // Cannot build the launcher URI: start the executable directly if we know it.
        _ => Launch::Exe {
            path: exe.clone()?,
            args: Vec::new(),
            cwd: Some(install_dir.clone()),
        },
    };
    Some(Game {
        id: GameId::new(Source::Epic, app),
        source: Source::Epic,
        title: name.to_string(),
        install_dir: Some(install_dir),
        exe,
        launch,
        cover: Cover::default(),
        size_bytes: v.get("InstallSize").and_then(Value::as_u64),
    })
}

pub fn scan_epic(manifest_dir: &std::path::Path) -> ScanOutcome {
    let mut out = ScanOutcome::default();
    let Ok(rd) = std::fs::read_dir(manifest_dir) else {
        out.warnings
            .push(format!("epic: cannot read {}", manifest_dir.display()));
        return out;
    };
    let mut files: Vec<PathBuf> = rd
        .flatten()
        .map(|e| e.path())
        .filter(|p| {
            p.extension()
                .is_some_and(|x| x.to_string_lossy().eq_ignore_ascii_case(ITEM_EXTENSION))
        })
        .collect();
    files.sort();
    for f in files {
        match std::fs::read_to_string(&f) {
            Ok(text) => {
                if let Some(g) = parse_epic_item(&text) {
                    out.games.push(g);
                }
            }
            Err(e) => out.warnings.push(format!("epic: {}: {e}", f.display())),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const GAME: &str = r#"{
        "FormatVersion": 0, "bIsIncompleteInstall": false,
        "AppName": "Sugar", "DisplayName": "Rocket League",
        "InstallLocation": "C:\\Program Files\\Epic Games\\rocketleague",
        "LaunchExecutable": "Binaries\\Win64\\RocketLeague.exe",
        "CatalogNamespace": "9773aa", "CatalogItemId": "8d6f", "MainGameAppName": "Sugar",
        "AppCategories": ["public", "games", "applications"], "InstallSize": 123456
    }"#;

    #[test]
    fn game_ok() {
        let g = parse_epic_item(GAME).unwrap();
        assert_eq!(g.id, GameId("epic:Sugar".into()));
        assert_eq!(g.title, "Rocket League");
        assert_eq!(g.size_bytes, Some(123456));
        assert_eq!(
            g.launch,
            Launch::Uri(
                "com.epicgames.launcher://apps/9773aa%3A8d6f%3ASugar?action=launch&silent=true"
                    .into()
            )
        );
        assert!(
            g.exe
                .unwrap()
                .to_string_lossy()
                .ends_with("RocketLeague.exe")
        );
    }

    fn with(extra: &str) -> String {
        GAME.replacen('{', &format!("{{ {extra},"), 1)
    }

    #[test]
    fn filters() {
        assert!(
            parse_epic_item(&GAME.replace(
                "\"MainGameAppName\": \"Sugar\"",
                "\"MainGameAppName\": \"Other\""
            ))
            .is_none()
        );
        assert!(parse_epic_item(&GAME.replace("false", "true")).is_none());
        assert!(parse_epic_item(&GAME.replace("\"games\", ", "")).is_none());
        // Absent / empty categories are fine.
        assert!(
            parse_epic_item(&GAME.replace(
                "\"AppCategories\": [\"public\", \"games\", \"applications\"],",
                ""
            ))
            .is_some()
        );
        assert!(
            parse_epic_item(&GAME.replace("[\"public\", \"games\", \"applications\"]", "[]"))
                .is_some()
        );
        // Playnite rules.
        assert!(parse_epic_item(&GAME.replace("\"applications\"", "\"addons\"")).is_none());
        assert!(
            parse_epic_item(&GAME.replace("\"applications\"", "\"addons\", \"addons/launchable\""))
                .is_some()
        );
        assert!(parse_epic_item(&GAME.replace("\"applications\"", "\"plugins\"")).is_none());
        assert!(parse_epic_item(&GAME.replace("\"applications\"", "\"plugins/engine\"")).is_none());
        assert!(parse_epic_item(&with("\"CompatibleApps\": [\"UE_4.27\"]")).is_none());
        assert!(parse_epic_item(&with("\"TechnicalType\": \"plugins/engine\"")).is_none());
    }

    #[test]
    fn missing_fields_and_garbage() {
        assert!(parse_epic_item(&GAME.replace("\"DisplayName\"", "\"Other\"")).is_none());
        assert!(parse_epic_item(&GAME.replace("\"InstallLocation\"", "\"Other\"")).is_none());
        assert!(parse_epic_item("not json").is_none());
        // No namespace: falls back to the executable.
        let g = parse_epic_item(&GAME.replace("\"CatalogNamespace\"", "\"X\"")).unwrap();
        assert!(matches!(g.launch, Launch::Exe { .. }));
    }

    #[test]
    fn scan_dir() {
        let t = tempfile::tempdir().unwrap();
        std::fs::write(t.path().join("a.item"), GAME).unwrap();
        std::fs::write(t.path().join("b.item"), "{").unwrap();
        std::fs::write(t.path().join("c.txt"), GAME).unwrap();
        let out = scan_epic(t.path());
        assert_eq!(out.games.len(), 1);
        assert_eq!(scan_epic(&t.path().join("nope")).warnings.len(), 1);
    }
}
