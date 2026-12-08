//! UIGF v4 export (https://uigf.org), the common wish-history file other tools read.
//! Layout follows Starward (`UIGFGachaService.ExportUIGF4Async`): `info` plus one list of
//! accounts per game (`hk4e`, `hkrpg`, `nap`); every pull carries its ids and times as strings.
//! Import is not implemented.

use std::path::{Path, PathBuf};

use serde_json::{Map, Value, json};

use super::store::{Archive, GachaItem};

pub const UIGF_VERSION: &str = "v4.2";
const EXPORT_APP: &str = "Respawn";

/// The UIGF section of `game` is the game key itself.
fn item_json(game: &str, item: &GachaItem) -> Value {
    let mut o = Map::new();
    o.insert("id".into(), json!(item.id));
    o.insert("gacha_type".into(), json!(item.gacha_type.to_string()));
    o.insert("item_id".into(), json!(item.item_id));
    o.insert("time".into(), json!(item.time));
    o.insert("count".into(), json!("1"));
    o.insert("name".into(), json!(item.name));
    o.insert("item_type".into(), json!(item.item_type));
    o.insert("rank_type".into(), json!(item.rank_type.to_string()));
    match game {
        // The second Genshin character banner (400) is the first one for UIGF.
        "hk4e" => {
            let uigf = if item.gacha_type == 400 {
                301
            } else {
                item.gacha_type
            };
            o.insert("uigf_gacha_type".into(), json!(uigf.to_string()));
        }
        "hkrpg" => {
            o.insert(
                "gacha_id".into(),
                json!(item.gacha_id.clone().unwrap_or_else(|| "0".into())),
            );
        }
        _ => {}
    }
    Value::Object(o)
}

fn archive_json(a: &Archive) -> Value {
    let mut o = Map::new();
    o.insert("uid".into(), json!(a.uid));
    o.insert("timezone".into(), json!(a.timezone));
    // The schema has an enum for `lang`: an empty string is not valid, so leave it out.
    if !a.lang.is_empty() {
        o.insert("lang".into(), json!(a.lang));
    }
    o.insert(
        "list".into(),
        Value::Array(a.items.iter().map(|i| item_json(&a.game, i)).collect()),
    );
    Value::Object(o)
}

/// The export of `archives` (any mix of games and accounts) as a JSON value.
pub fn export_value(archives: &[Archive], now_unix: u64, app_version: &str) -> Value {
    let section = |key: &str| -> Value {
        Value::Array(
            archives
                .iter()
                .filter(|a| a.game == key)
                .map(archive_json)
                .collect(),
        )
    };
    json!({
        "info": {
            "export_timestamp": now_unix,
            "export_app": EXPORT_APP,
            "export_app_version": app_version,
            "version": UIGF_VERSION,
        },
        "hk4e": section("hk4e"),
        "hkrpg": section("hkrpg"),
        "nap": section("nap"),
    })
}

pub fn export_string(archives: &[Archive], now_unix: u64, app_version: &str) -> String {
    serde_json::to_string_pretty(&export_value(archives, now_unix, app_version))
        .unwrap_or_else(|_| "{}".into())
}

/// `respawn-uigf-<unix seconds>.json`.
pub fn export_file_name(now_unix: u64) -> String {
    format!("respawn-uigf-{now_unix}.json")
}

/// Writes the export into `dir` (created if missing) and returns the file's path.
pub fn write_export(
    dir: &Path,
    archives: &[Archive],
    now_unix: u64,
    app_version: &str,
) -> std::io::Result<PathBuf> {
    std::fs::create_dir_all(dir)?;
    let path = dir.join(export_file_name(now_unix));
    let mut tmp = path.clone().into_os_string();
    tmp.push(".tmp");
    let tmp = PathBuf::from(tmp);
    std::fs::write(&tmp, export_string(archives, now_unix, app_version))?;
    std::fs::rename(&tmp, &path)?;
    Ok(path)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gacha::testutil::item;

    fn has_all(obj: &Value, fields: &[&str]) {
        for f in fields {
            assert!(obj.get(f).is_some(), "missing {f} in {obj}");
        }
    }

    fn sample() -> Vec<Archive> {
        let mut gi = Archive::new("hk4e", "812345678", "en-us");
        let mut four_hundred = item(2, 400, 4);
        four_hundred.name = "Bennett".into();
        gi.merge([item(1, 301, 3), four_hundred]);
        let mut hsr = Archive::new("hkrpg", "712345678", "");
        let mut h = item(3, 11, 5);
        h.item_id = "1003".into();
        h.gacha_id = Some("2001".into());
        hsr.merge([h]);
        let mut zzz = Archive::new("nap", "1500000001", "en-us");
        let mut z = item(4, 102, 4);
        z.item_id = "1021".into();
        zzz.merge([z]);
        vec![gi, hsr, zzz]
    }

    #[test]
    fn has_the_required_fields_for_every_game() {
        let v = export_value(&sample(), 1_800_000_000, "0.1.0");
        let info = &v["info"];
        has_all(
            info,
            &[
                "export_timestamp",
                "export_app",
                "export_app_version",
                "version",
            ],
        );
        assert_eq!(info["export_timestamp"], 1_800_000_000u64);
        assert_eq!(info["export_app"], "Respawn");
        assert_eq!(info["version"], "v4.2");
        for key in ["hk4e", "hkrpg", "nap"] {
            let accounts = v[key].as_array().unwrap();
            assert_eq!(accounts.len(), 1, "{key}");
            has_all(&accounts[0], &["uid", "timezone", "list"]);
            for it in accounts[0]["list"].as_array().unwrap() {
                has_all(
                    it,
                    &[
                        "id",
                        "gacha_type",
                        "item_id",
                        "time",
                        "count",
                        "name",
                        "item_type",
                        "rank_type",
                    ],
                );
                // The API sends everything as strings, so the file does too.
                assert!(
                    it["id"].is_string()
                        && it["gacha_type"].is_string()
                        && it["rank_type"].is_string()
                );
            }
        }
        let gi = &v["hk4e"][0];
        assert_eq!(gi["uid"], "812345678");
        assert_eq!(gi["timezone"], 8);
        assert_eq!(gi["lang"], "en-us");
        has_all(&gi["list"][0], &["uigf_gacha_type"]);
        has_all(&v["hkrpg"][0]["list"][0], &["gacha_id"]);
        assert_eq!(v["hkrpg"][0]["list"][0]["gacha_id"], "2001");
        assert_eq!(v["hkrpg"][0]["timezone"], 1);
        assert!(v["nap"][0]["list"][0].get("gacha_id").is_none());
        assert!(v["nap"][0]["list"][0].get("uigf_gacha_type").is_none());
    }

    #[test]
    fn genshin_400_is_301_for_uigf_but_keeps_its_own_type() {
        let v = export_value(&sample(), 0, "0.1.0");
        let list = v["hk4e"][0]["list"].as_array().unwrap();
        assert_eq!(list[1]["gacha_type"], "400");
        assert_eq!(list[1]["uigf_gacha_type"], "301");
        assert_eq!(list[0]["uigf_gacha_type"], "301");
    }

    #[test]
    fn empty_lang_is_omitted_not_written_as_empty_string() {
        let v = export_value(&sample(), 0, "0.1.0");
        assert!(v["hkrpg"][0].get("lang").is_none());
    }

    #[test]
    fn games_without_archives_export_empty_lists() {
        let only_zzz = vec![sample().remove(2)];
        let v = export_value(&only_zzz, 5, "0.1.0");
        assert_eq!(v["hk4e"], json!([]));
        assert_eq!(v["hkrpg"], json!([]));
        assert_eq!(v["nap"].as_array().unwrap().len(), 1);
    }

    #[test]
    fn writes_a_parsable_file_with_the_agreed_name() {
        let dir = tempfile::tempdir().unwrap();
        let out = dir.path().join("exports");
        let path = write_export(&out, &sample(), 1_800_000_123, "0.1.0").unwrap();
        assert_eq!(path.file_name().unwrap(), "respawn-uigf-1800000123.json");
        let back: Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(back, export_value(&sample(), 1_800_000_123, "0.1.0"));
        assert!(!out.join("respawn-uigf-1800000123.json.tmp").exists());
    }
}
