//! Tiny hand-written i18n: flat `key = "text"` TOML files, `{name}` placeholders, and a fallback
//! chain Vietnamese -> English -> the key itself.

use std::borrow::Cow;
use std::collections::HashMap;
use std::sync::LazyLock;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Lang {
    En,
    Vi,
}

type Table = HashMap<String, String>;

static EN: LazyLock<Table> = LazyLock::new(|| parse("en", include_str!("../locales/en.toml")));
static VI: LazyLock<Table> = LazyLock::new(|| parse("vi", include_str!("../locales/vi.toml")));

fn parse(name: &str, src: &str) -> Table {
    toml::from_str(src).unwrap_or_else(|e| panic!("locale {name}: {e}"))
}

impl Lang {
    pub fn code(self) -> &'static str {
        match self {
            Lang::En => "en",
            Lang::Vi => "vi",
        }
    }

    pub fn from_code(code: &str) -> Option<Lang> {
        match code {
            "en" => Some(Lang::En),
            "vi" => Some(Lang::Vi),
            _ => None,
        }
    }

    /// Vietnamese when the system UI language starts with "vi", English otherwise.
    pub fn detect() -> Lang {
        match sys_locale::get_locale() {
            Some(l) if l.to_ascii_lowercase().starts_with("vi") => Lang::Vi,
            _ => Lang::En,
        }
    }

    fn table(self) -> &'static Table {
        match self {
            Lang::En => &EN,
            Lang::Vi => &VI,
        }
    }
}

/// Looks `key` up in `lang`, falls back to English, then to the key itself.
pub fn t(lang: Lang, key: &str) -> Cow<'static, str> {
    lookup(lang, key).map_or_else(|| Cow::Owned(key.to_string()), Cow::Borrowed)
}

fn lookup(lang: Lang, key: &str) -> Option<&'static str> {
    lang.table()
        .get(key)
        .or_else(|| EN.get(key))
        .map(String::as_str)
}

/// `t` plus `{name}` substitution from `args`.
pub fn tf(lang: Lang, key: &str, args: &[(&str, &str)]) -> String {
    let mut out = t(lang, key).into_owned();
    for (name, value) in args {
        out = out.replace(&format!("{{{name}}}"), value);
    }
    out
}

#[cfg(test)]
fn placeholders(text: &str) -> Vec<String> {
    let mut found = Vec::new();
    let mut rest = text;
    while let Some(start) = rest.find('{') {
        let Some(len) = rest[start..].find('}') else {
            break;
        };
        found.push(rest[start + 1..start + len].to_string());
        rest = &rest[start + len + 1..];
    }
    found.sort();
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn locales_have_identical_keys() {
        let mut en: Vec<_> = EN.keys().collect();
        let mut vi: Vec<_> = VI.keys().collect();
        en.sort();
        vi.sort();
        assert_eq!(en, vi);
    }

    #[test]
    fn placeholders_match() {
        for (key, en) in EN.iter() {
            let vi = &VI[key];
            assert_eq!(placeholders(en), placeholders(vi), "placeholders of {key}");
        }
    }

    #[test]
    fn every_gacha_banner_has_a_name() {
        for g in respawn_core::gacha::GAMES {
            for b in g.banners {
                assert!(EN.contains_key(b.name_key), "en {}", b.name_key);
                assert!(VI.contains_key(b.name_key), "vi {}", b.name_key);
            }
        }
    }

    #[test]
    fn no_empty_translations() {
        assert!(EN.values().chain(VI.values()).all(|v| !v.trim().is_empty()));
    }

    #[test]
    fn fallback_and_format() {
        assert_eq!(t(Lang::En, "no.such.key"), "no.such.key");
        assert_eq!(
            tf(Lang::En, "banner.playing", &[("name", "Zen")]),
            "Playing Zen"
        );
        assert_eq!(Lang::from_code("vi"), Some(Lang::Vi));
        assert_eq!(Lang::from_code("fr"), None);
    }
}
