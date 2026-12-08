//! The history page URL carries an `authkey` that anyone holding it can use to read the
//! account's wish history. It is a secret: it lives in memory, never in a log, a file or a probe
//! line. Everything that prints a URL or an error that may contain one goes through [`redact`].

use super::games::GachaGame;

const AUTHKEY: &str = "authkey=";
/// How many candidate URLs to try, newest first, before giving up.
const MAX_CANDIDATES: usize = 16;
/// A real URL is about 2 KB; anything longer is cache garbage.
const MAX_URL_LEN: usize = 16 * 1024;

/// Replaces every `authkey=<value>` in `text` with `authkey=***`. The value ends at `&`, a
/// quote, whitespace, `#` or the end. Works on a single URL as well as on an error message.
pub fn redact(text: &str) -> String {
    let lower = text.to_ascii_lowercase();
    let mut out = String::with_capacity(text.len());
    let mut at = 0;
    while let Some(found) = lower[at..].find(AUTHKEY) {
        let value_start = at + found + AUTHKEY.len();
        out.push_str(&text[at..value_start]);
        out.push_str("***");
        let rest = &text[value_start..];
        let end = rest
            .find(|c: char| c == '&' || c == '#' || c == '"' || c == '\'' || c.is_whitespace())
            .unwrap_or(rest.len());
        at = value_start + end;
    }
    out.push_str(&text[at..]);
    out
}

fn fnv1a64(s: &str) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for b in s.bytes() {
        h ^= u64::from(b);
        h = h.wrapping_mul(0x0000_0100_0000_01b3);
    }
    h
}

/// A history URL from the webview cache, reduced to its query. Holds the authkey, so `Debug`
/// shows it redacted.
#[derive(Clone, PartialEq, Eq)]
pub struct GachaUrl {
    /// Everything after `?`, without the `#...` fragment.
    query: String,
    /// `scheme://host` of the cached URL (not secret; shown by the probe).
    host: String,
}

impl std::fmt::Debug for GachaUrl {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "GachaUrl({}?{})", self.host, redact(&self.query))
    }
}

impl GachaUrl {
    /// Parses a cached URL. `None` when it has no query or no `authkey`.
    pub fn parse(url: &str) -> Option<GachaUrl> {
        let url = url.split('#').next().unwrap_or(url);
        let (base, query) = url.split_once('?')?;
        let query = query.trim_matches('&');
        if param(query, "authkey").is_none_or(str::is_empty) {
            return None;
        }
        let after_scheme = base.find("://").map_or(0, |i| i + 3);
        let host_end = base[after_scheme..]
            .find('/')
            .map_or(base.len(), |i| after_scheme + i);
        Some(GachaUrl {
            query: query.to_string(),
            host: base[..host_end].to_string(),
        })
    }

    pub fn host(&self) -> &str {
        &self.host
    }

    /// Value of one query parameter (not decoded).
    pub fn param(&self, key: &str) -> Option<&str> {
        param(&self.query, key)
    }

    /// Hash of the authkey: enough to tell whether it changed, useless as a key. This is the
    /// only form that may be written to disk.
    pub fn key_hash(&self) -> String {
        format!(
            "{:016x}",
            fnv1a64(param(&self.query, "authkey").unwrap_or(""))
        )
    }

    /// The request for one page of one banner: the cached query with the banner, `page`, `size`
    /// and `end_id` replaced (and `lang` when given), on the banner's endpoint. Contains the
    /// authkey: pass it to the HTTP client, never print it.
    pub fn request_url(
        &self,
        game: &GachaGame,
        code: u32,
        page: u32,
        size: u32,
        end_id: &str,
        lang: Option<&str>,
    ) -> String {
        let mut url = String::from(game.api_for(code));
        url.push('?');
        for pair in self.query.split('&').filter(|p| !p.is_empty()) {
            let key = pair.split('=').next().unwrap_or("");
            let replaced = matches!(
                key,
                "gacha_type" | "real_gacha_type" | "page" | "size" | "end_id"
            ) || (lang.is_some() && key == "lang");
            if !replaced {
                url.push_str(pair);
                url.push('&');
            }
        }
        if let Some(lang) = lang {
            url.push_str("lang=");
            url.push_str(lang);
            url.push('&');
        }
        url.push_str(&format!(
            "{}={code}&page={page}&size={size}&end_id={end_id}",
            game.type_param
        ));
        url
    }
}

fn param<'a>(query: &'a str, key: &str) -> Option<&'a str> {
    query.split('&').find_map(|pair| {
        let (k, v) = pair.split_once('=')?;
        (k == key).then_some(v)
    })
}

/// Start offsets of `needle` in `hay`, last first, at most `limit`.
fn positions_desc(hay: &[u8], needle: &[u8], limit: usize) -> Vec<usize> {
    let mut out = Vec::new();
    let Some(&first) = needle.first() else {
        return out;
    };
    let mut end = hay.len();
    while out.len() < limit {
        let Some(i) = hay[..end].iter().rposition(|&b| b == first) else {
            break;
        };
        if hay[i..].starts_with(needle) {
            out.push(i);
        }
        end = i;
    }
    out
}

/// The text from `start` up to the first byte that cannot be part of a URL (`\0`, `"`, control
/// characters, space, non-ASCII).
fn take_url(hay: &[u8], start: usize) -> Option<&str> {
    let tail = &hay[start..];
    let len = tail
        .iter()
        .position(|&b| b <= 0x20 || b == b'"' || b >= 0x7f)
        .unwrap_or(tail.len())
        .min(MAX_URL_LEN);
    std::str::from_utf8(&tail[..len]).ok()
}

/// Finds the newest history URL in the bytes of a webview cache file (`data_2`). The newest is
/// the last one written; page URLs (`url_prefix`) and API URLs (the API host) both count. A
/// candidate without an authkey is skipped in favour of an older one that has it.
pub fn find_gacha_url(bytes: &[u8], game: &GachaGame) -> Option<GachaUrl> {
    let mut starts: Vec<usize> = Vec::new();
    for needle in [game.url_prefix, game.api_host_prefix()] {
        starts.extend(positions_desc(bytes, needle.as_bytes(), MAX_CANDIDATES));
    }
    starts.sort_unstable_by(|a, b| b.cmp(a));
    starts.dedup();
    starts
        .into_iter()
        .take(MAX_CANDIDATES)
        .filter_map(|s| take_url(bytes, s))
        .find_map(GachaUrl::parse)
}

#[cfg(test)]
mod tests {
    use super::super::games::game_by_key;
    use super::*;

    const KEY_A: &str = "AAAA%2BBBB%2FCCCC";
    const KEY_B: &str = "ZZZZ%2BYYYY";

    fn page_url(key: &str) -> String {
        format!(
            "https://gs.hoyoverse.com/genshin/event/e20190909gacha-v3/index.html?win_mode=fullscreen&authkey_ver=1&sign_type=2&auth_appid=webview_gacha&game_biz=hk4e_global&lang=vi-vn&authkey={key}&gacha_id=abc#/log"
        )
    }

    #[test]
    fn redact_masks_every_authkey_and_keeps_the_rest() {
        let s = redact(&page_url(KEY_A));
        assert!(!s.contains("AAAA"));
        assert!(s.contains("authkey=***&gacha_id=abc#/log"));
        assert!(s.contains("authkey_ver=1"));
        let two = format!("a authkey={KEY_A} b AUTHKEY={KEY_B}\"c");
        assert_eq!(redact(&two), "a authkey=*** b AUTHKEY=***\"c");
        assert_eq!(redact("no secret here"), "no secret here");
        assert_eq!(redact("authkey="), "authkey=***");
    }

    #[test]
    fn picks_the_last_url_and_stops_at_nul_or_quote() {
        let game = game_by_key("hk4e").unwrap();
        let mut bytes = b"junk\0".to_vec();
        bytes.extend_from_slice(page_url(KEY_A).as_bytes());
        bytes.extend_from_slice(b"\0more junk\0");
        bytes.extend_from_slice(page_url(KEY_B).as_bytes());
        bytes.extend_from_slice(b"\"trailing");
        let url = find_gacha_url(&bytes, game).unwrap();
        assert_eq!(url.param("authkey"), Some(KEY_B));
        assert_eq!(url.param("gacha_id"), Some("abc"));
        assert_eq!(url.host(), "https://gs.hoyoverse.com");
        // The fragment is gone.
        assert!(!url.query.contains('#'));
    }

    #[test]
    fn skips_a_newer_candidate_without_authkey() {
        let game = game_by_key("hk4e").unwrap();
        let mut bytes = page_url(KEY_A).into_bytes();
        bytes.push(0);
        bytes.extend_from_slice(
            b"https://gs.hoyoverse.com/genshin/event/e20190909gacha-v3/index.html\0",
        );
        let url = find_gacha_url(&bytes, game).unwrap();
        assert_eq!(url.param("authkey"), Some(KEY_A));
    }

    #[test]
    fn api_form_url_is_found_too() {
        let game = game_by_key("hk4e").unwrap();
        let api = format!(
            "https://public-operation-hk4e-sg.hoyoverse.com/gacha_info/api/getGachaLog?authkey_ver=1&authkey={KEY_B}&gacha_type=301&page=3&size=20&end_id=99"
        );
        let mut bytes = page_url(KEY_A).into_bytes();
        bytes.push(0);
        bytes.extend_from_slice(api.as_bytes());
        bytes.push(0);
        let url = find_gacha_url(&bytes, game).unwrap();
        assert_eq!(url.param("authkey"), Some(KEY_B));
    }

    #[test]
    fn nothing_found_is_none() {
        let game = game_by_key("nap").unwrap();
        assert!(find_gacha_url(b"nothing to see\0", game).is_none());
        assert!(find_gacha_url(b"", game).is_none());
        // Another game's page does not count.
        assert!(find_gacha_url(page_url(KEY_A).as_bytes(), game).is_none());
    }

    #[test]
    fn request_replaces_parameters_and_keeps_authkey() {
        let game = game_by_key("hk4e").unwrap();
        let cached = format!(
            "https://x.test/p?authkey_ver=1&gacha_type=100&authkey={KEY_A}&page=7&lang=vi-vn&size=5&end_id=1&region=os_asia"
        );
        let url = GachaUrl::parse(&cached).unwrap();
        let req = url.request_url(game, 301, 2, 20, "555", Some("en-us"));
        assert_eq!(
            req,
            format!(
                "https://public-operation-hk4e-sg.hoyoverse.com/gacha_info/api/getGachaLog?authkey_ver=1&authkey={KEY_A}&region=os_asia&lang=en-us&gacha_type=301&page=2&size=20&end_id=555"
            )
        );
        // Without a language override the cached one stays.
        let req = url.request_url(game, 302, 1, 1, "0", None);
        assert!(req.contains("lang=vi-vn"));
        assert!(req.ends_with("gacha_type=302&page=1&size=1&end_id=0"));
        assert_eq!(req.matches("gacha_type=").count(), 1);
    }

    #[test]
    fn zzz_uses_real_gacha_type_and_hsr_collab_uses_ld_endpoint() {
        let zzz = game_by_key("nap").unwrap();
        let url = GachaUrl::parse("https://x.test/p?authkey=K&real_gacha_type=2&lang=en").unwrap();
        let req = url.request_url(zzz, 103, 1, 20, "0", None);
        assert!(req.contains("real_gacha_type=103&page=1"));
        assert!(!req.contains("real_gacha_type=2"));
        let hsr = game_by_key("hkrpg").unwrap();
        let req = url.request_url(hsr, 21, 1, 20, "0", None);
        assert!(req.contains("/getLdGachaLog?"));
        let req = url.request_url(hsr, 11, 1, 20, "0", None);
        assert!(req.contains("/getGachaLog?"));
    }

    #[test]
    fn parse_rejects_urls_without_authkey_and_hash_changes_with_key() {
        assert!(GachaUrl::parse("https://x.test/p").is_none());
        assert!(GachaUrl::parse("https://x.test/p?lang=en").is_none());
        assert!(GachaUrl::parse("https://x.test/p?authkey=&lang=en").is_none());
        let a = GachaUrl::parse("https://x.test/p?authkey=one").unwrap();
        let b = GachaUrl::parse("https://x.test/p?authkey=two&lang=en").unwrap();
        let a2 = GachaUrl::parse("https://other.test/q?lang=en&authkey=one#/log").unwrap();
        assert_ne!(a.key_hash(), b.key_hash());
        assert_eq!(a.key_hash(), a2.key_hash());
        assert_eq!(a.key_hash().len(), 16);
    }

    #[test]
    fn debug_never_shows_the_key() {
        let url = GachaUrl::parse(&page_url(KEY_A)).unwrap();
        let shown = format!("{url:?}");
        assert!(!shown.contains("AAAA"));
        assert!(shown.contains("authkey=***"));
    }
}
