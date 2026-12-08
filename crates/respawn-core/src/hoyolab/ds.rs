//! The `DS` request signature: `<t>,<r>,<md5 of "salt=..&t=..&r=..">`. Two flavours exist and
//! both are used, because the two reference clients disagree on what the server wants:
//!
//! - [`genshinpy`]: genshin.py `utility/ds.py` `generate_dynamic_secret` with the overseas salt
//!   (`r` is six ASCII letters, no body or query part).
//! - [`web2`]: Starward `Passport/DynamicSecret.cs` `CreateWebDS2` with the overseas web salt
//!   (`r` is 100000..=200000 and the sorted query goes into `q`; Starward sends this for the
//!   Star Rail note only).
//!
//! Salts are public constants of the HoYoLAB web client, copied from those two sources.

use md5::{Digest, Md5};

use crate::gacha::client::SplitMix;

/// genshin.py `constants.DS_SALT[Region.OVERSEAS]`.
pub const SALT_GENSHINPY: &str = "6s25p5ox5y14umn1p61aqyyvbvvl3lrt";
/// Starward `DynamicSecret.WebSalt2_OS`.
pub const SALT_WEB2: &str = "h4c1d6ywfq5bsbnbhm1bzq7bxzzv6srt";

pub fn md5_hex(text: &str) -> String {
    let digest = Md5::digest(text.as_bytes());
    let mut out = String::with_capacity(32);
    for b in digest {
        out.push_str(&format!("{b:02x}"));
    }
    out
}

/// `t,r,md5(salt=..&t=..&r=..)`.
pub fn ds1(salt: &str, t: u64, r: &str) -> String {
    format!("{t},{r},{}", md5_hex(&format!("salt={salt}&t={t}&r={r}")))
}

/// `t,r,md5(salt=..&t=..&r=..&b=&q=<query sorted>)`. The query is whatever follows `?` in `url`.
pub fn ds2(salt: &str, t: u64, r: u32, url: &str) -> String {
    let q = match url.split_once('?') {
        Some((_, query)) if !query.is_empty() => {
            let mut parts: Vec<&str> = query.split('&').collect();
            parts.sort_unstable();
            parts.join("&")
        }
        _ => String::new(),
    };
    format!(
        "{t},{r},{}",
        md5_hex(&format!("salt={salt}&t={t}&r={r}&b=&q={q}"))
    )
}

/// genshin.py flavour for the request time `now` (unix seconds).
pub fn genshinpy(now: u64, rng: &mut SplitMix) -> String {
    const LETTERS: &[u8] = b"abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ";
    let r: String = (0..6)
        .map(|_| LETTERS[rng.range(0, LETTERS.len() as u64 - 1) as usize] as char)
        .collect();
    ds1(SALT_GENSHINPY, now, &r)
}

/// Starward web flavour for a request to `url`.
pub fn web2(now: u64, rng: &mut SplitMix, url: &str) -> String {
    ds2(SALT_WEB2, now, rng.range(100_000, 200_000) as u32, url)
}

#[cfg(test)]
mod tests {
    use super::*;

    // Expected values come from Python's hashlib, not from this code.
    #[test]
    fn md5_known_vectors() {
        assert_eq!(md5_hex(""), "d41d8cd98f00b204e9800998ecf8427e");
        assert_eq!(md5_hex("abc"), "900150983cd24fb0d6963f7d28e17f72");
    }

    #[test]
    fn genshinpy_formula() {
        assert_eq!(
            ds1(SALT_GENSHINPY, 1_700_000_000, "abcdef"),
            "1700000000,abcdef,52ac4768378434146675f980be7d092a"
        );
    }

    #[test]
    fn web2_formula_sorts_the_query() {
        // `server` comes first in the URL, `role_id` first in the signed string.
        let url = "https://sg-act-public-api.hoyolab.com/event/game_record/app/hkrpg/api/note?server=prod_official_asia&role_id=800000001";
        assert_eq!(
            ds2(SALT_WEB2, 1_700_000_000, 123_456, url),
            "1700000000,123456,69c4c62aaaba4cd4db06937aaad04eae"
        );
    }

    #[test]
    fn generated_values_have_the_right_shape() {
        let mut rng = SplitMix::seeded(7);
        let a = genshinpy(1_700_000_000, &mut rng);
        let parts: Vec<&str> = a.split(',').collect();
        assert_eq!(parts.len(), 3);
        assert_eq!(parts[0], "1700000000");
        assert_eq!(parts[1].len(), 6);
        assert!(parts[1].chars().all(|c| c.is_ascii_alphabetic()));
        assert_eq!(parts[2].len(), 32);
        let b = web2(1_700_000_000, &mut rng, "https://h/p?a=1");
        let r: u32 = b.split(',').nth(1).unwrap().parse().unwrap();
        assert!((100_000..=200_000).contains(&r));
        // No query: `q=` is empty and the signature still has the same shape.
        assert_eq!(ds2("s", 1, 2, "https://h/p").split(',').count(), 3);
    }
}
