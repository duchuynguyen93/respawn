//! The HoYoLAB login cookie, as the user pastes it. Everything in it is a secret: `Debug` and
//! error texts show key names only, and only the keys the API calls need are kept.

use std::collections::BTreeMap;

/// The only keys kept; everything else in a pasted cookie is dropped.
pub const KEEP: &[&str] = &[
    "ltoken_v2",
    "ltuid_v2",
    "ltmid_v2",
    "cookie_token_v2",
    "account_mid_v2",
    "account_id_v2",
];
const MAX_VALUE: usize = 4096;
const MAX_INPUT: usize = 64 * 1024;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CookieError {
    Empty,
    /// None of the keys in [`KEEP`] was found.
    NoKnownKeys,
    /// Some keys were found but not a usable pair: names of what is missing.
    Incomplete(Vec<&'static str>),
    /// The value of this key has characters that cannot go into a header.
    BadValue(&'static str),
}

impl std::fmt::Display for CookieError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            CookieError::Empty => write!(f, "the cookie is empty"),
            CookieError::NoKnownKeys => {
                write!(
                    f,
                    "no ltoken_v2 / ltuid_v2 / ltmid_v2 found in the pasted text"
                )
            }
            CookieError::Incomplete(missing) => {
                write!(f, "the cookie is missing {}", missing.join(", "))
            }
            CookieError::BadValue(k) => write!(f, "the value of {k} has invalid characters"),
        }
    }
}

impl std::error::Error for CookieError {}

#[derive(Clone, PartialEq, Eq)]
pub struct Cookie {
    pairs: BTreeMap<&'static str, String>,
}

impl std::fmt::Debug for Cookie {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let keys: Vec<&str> = self.pairs.keys().copied().collect();
        write!(f, "Cookie({})", keys.join(","))
    }
}

fn known(name: &str) -> Option<&'static str> {
    KEEP.iter().copied().find(|k| k.eq_ignore_ascii_case(name))
}

fn clean_value(raw: &str) -> &str {
    let v = raw.trim();
    v.strip_prefix('"')
        .and_then(|v| v.strip_suffix('"'))
        .unwrap_or(v)
}

fn value_ok(v: &str) -> bool {
    !v.is_empty() && v.len() <= MAX_VALUE && v.bytes().all(|b| b.is_ascii_graphic() && b != b';')
}

impl Cookie {
    /// Reads either form the guide offers: the `Cookie` header (`a=b; c=d`, with or without the
    /// `Cookie:` prefix), one `name=value` per line, or rows copied from the browser's cookie
    /// table (`name<TAB>value<TAB>domain...`). Values may contain `=`.
    pub fn parse(text: &str) -> Result<Cookie, CookieError> {
        let text = text.trim();
        if text.is_empty() {
            return Err(CookieError::Empty);
        }
        if text.len() > MAX_INPUT {
            return Err(CookieError::NoKnownKeys);
        }
        let text = match text.get(..7) {
            Some(p) if p.eq_ignore_ascii_case("cookie:") => &text[7..],
            _ => text,
        };
        let mut pairs: BTreeMap<&'static str, String> = BTreeMap::new();
        for line in text.lines() {
            let items: Vec<(&str, &str)> = if line.contains('\t') {
                let mut cols = line.split('\t');
                match (cols.next(), cols.next()) {
                    (Some(n), Some(v)) => vec![(n.trim(), v)],
                    _ => Vec::new(),
                }
            } else {
                line.split(';').filter_map(|i| i.split_once('=')).collect()
            };
            for (name, raw) in items {
                let Some(key) = known(name.trim()) else {
                    continue;
                };
                let value = clean_value(raw);
                if !value_ok(value) {
                    return Err(CookieError::BadValue(key));
                }
                pairs.insert(key, value.to_string());
            }
        }
        if pairs.is_empty() {
            return Err(CookieError::NoKnownKeys);
        }
        let cookie = Cookie { pairs };
        let missing = cookie.missing();
        if cookie.has("ltoken_v2") && cookie.has("ltuid_v2")
            || cookie.has("cookie_token_v2") && cookie.has("account_id_v2")
        {
            Ok(cookie)
        } else {
            Err(CookieError::Incomplete(missing))
        }
    }

    fn has(&self, k: &str) -> bool {
        self.pairs.contains_key(k)
    }

    /// What the user should add: the ltoken pair, unless the cookie_token pair is half there.
    fn missing(&self) -> Vec<&'static str> {
        let lt = ["ltoken_v2", "ltuid_v2"];
        let ct = ["cookie_token_v2", "account_id_v2"];
        let want = if ct.iter().any(|k| self.has(k)) && !lt.iter().any(|k| self.has(k)) {
            ct
        } else {
            lt
        };
        want.into_iter().filter(|k| !self.has(k)).collect()
    }

    /// `name=value; name=value`, for the `Cookie` request header.
    pub fn header(&self) -> String {
        self.pairs
            .iter()
            .map(|(k, v)| format!("{k}={v}"))
            .collect::<Vec<_>>()
            .join("; ")
    }

    /// The user id in the cookie, only for showing it masked (see [`mask`]).
    pub fn uid(&self) -> Option<&str> {
        self.pairs
            .get("ltuid_v2")
            .or_else(|| self.pairs.get("account_id_v2"))
            .map(String::as_str)
    }

    /// Names of the keys the cookie holds (never the values).
    pub fn keys(&self) -> Vec<&'static str> {
        self.pairs.keys().copied().collect()
    }
}

/// `12345678` becomes `12••••78`; short texts show nothing. For ids in the UI and the probe.
pub fn mask(id: &str) -> String {
    let chars: Vec<char> = id.chars().collect();
    if chars.len() <= 4 {
        return "••••".into();
    }
    let head: String = chars[..2].iter().collect();
    let tail: String = chars[chars.len() - 2..].iter().collect();
    format!("{head}{}{tail}", "•".repeat((chars.len() - 4).min(6)))
}

#[cfg(test)]
mod tests {
    use super::*;

    const HEADER: &str = "mi18nLang=en-us; _MHYUUID=abc; ltoken_v2=v2_AAA=BBB==; ltuid_v2=12345678; ltmid_v2=xyz; cookie_token_v2=ct; account_mid_v2=am; account_id_v2=777; other=1";

    #[test]
    fn header_string_keeps_only_known_keys_and_values_with_equals() {
        let c = Cookie::parse(HEADER).unwrap();
        assert_eq!(
            c.keys(),
            [
                "account_id_v2",
                "account_mid_v2",
                "cookie_token_v2",
                "ltmid_v2",
                "ltoken_v2",
                "ltuid_v2"
            ]
        );
        assert!(c.header().contains("ltoken_v2=v2_AAA=BBB=="));
        assert!(!c.header().contains("other"));
        assert!(!c.header().contains("_MHYUUID"));
        assert_eq!(c.uid(), Some("12345678"));
    }

    #[test]
    fn cookie_prefix_and_case_are_tolerated() {
        let c = Cookie::parse("Cookie: LTOKEN_V2=t; ltuid_v2=9").unwrap();
        assert_eq!(c.header(), "ltoken_v2=t; ltuid_v2=9");
        assert!(Cookie::parse("cookie:ltoken_v2=t;ltuid_v2=9").is_ok());
    }

    #[test]
    fn one_pair_per_line() {
        let c = Cookie::parse("ltoken_v2=t1\nltuid_v2=55\r\nltmid_v2=m\nfoo=bar\n").unwrap();
        assert_eq!(c.header(), "ltmid_v2=m; ltoken_v2=t1; ltuid_v2=55");
    }

    #[test]
    fn rows_copied_from_the_browser_table() {
        let text = "ltoken_v2\tv2_x=y\t.hoyolab.com\t/\t2027-01-01T00:00:00.000Z\t200\t✓\t✓\n\
                    ltuid_v2\t4242\t.hoyolab.com\t/\tSession\t12\n\
                    unrelated\tzzz\t.hoyolab.com\t/\n";
        let c = Cookie::parse(text).unwrap();
        assert_eq!(c.header(), "ltoken_v2=v2_x=y; ltuid_v2=4242");
    }

    #[test]
    fn last_value_wins_and_quotes_are_stripped() {
        let c = Cookie::parse("ltoken_v2=old; ltoken_v2=\"new\"; ltuid_v2=1").unwrap();
        assert_eq!(c.header(), "ltoken_v2=new; ltuid_v2=1");
    }

    #[test]
    fn problems_are_reported_without_values() {
        assert_eq!(Cookie::parse("  \n"), Err(CookieError::Empty));
        assert_eq!(Cookie::parse("a=b; c=d"), Err(CookieError::NoKnownKeys));
        assert_eq!(
            Cookie::parse("ltoken_v2=SECRET"),
            Err(CookieError::Incomplete(vec!["ltuid_v2"]))
        );
        assert_eq!(
            Cookie::parse("cookie_token_v2=SECRET"),
            Err(CookieError::Incomplete(vec!["account_id_v2"]))
        );
        assert_eq!(
            Cookie::parse("ltoken_v2=a\u{7f}b; ltuid_v2=1"),
            Err(CookieError::BadValue("ltoken_v2"))
        );
        let e = Cookie::parse("ltoken_v2=SECRET").unwrap_err();
        assert!(!e.to_string().contains("SECRET"));
    }

    #[test]
    fn the_cookie_token_pair_alone_is_enough() {
        assert!(Cookie::parse("cookie_token_v2=c; account_id_v2=3").is_ok());
    }

    #[test]
    fn header_injection_is_refused() {
        // A line break ends the value; the next line is just another (unknown) line.
        let c = Cookie::parse("ltoken_v2=a\r\nX-Evil: 1; ltuid_v2=1").unwrap();
        assert_eq!(c.header(), "ltoken_v2=a; ltuid_v2=1");
        assert_eq!(
            Cookie::parse("ltoken_v2=a b; ltuid_v2=1"),
            Err(CookieError::BadValue("ltoken_v2"))
        );
    }

    #[test]
    fn debug_and_mask_hide_values() {
        let c = Cookie::parse(HEADER).unwrap();
        assert!(!format!("{c:?}").contains("v2_AAA"));
        assert_eq!(mask("12345678"), "12••••78");
        assert_eq!(mask("1234"), "••••");
        assert_eq!(mask("800000001"), "80•••••01");
    }
}
