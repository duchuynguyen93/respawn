//! The per-game table. Adding a HoYo game means one more entry here (plus a note parser in
//! `notes.rs`). Keys are the same as `gacha::GachaGame::key`.
//!
//! Sources: check-in base URLs and act ids from genshin.py `client/routes.py` `REWARD_URL`;
//! note URLs and headers from genshin.py (`RECORD_URL`, `utility/ds.py`) and Starward
//! (`HoyolabGenshinClient`, `HoyolabStarRailClient`, `HoyolabZZZClient`), both MIT.

/// How a request is signed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DsKind {
    None,
    /// genshin.py: `ds::genshinpy`.
    GenshinPy,
    /// Starward `CreateWebDS2`: `ds::web2`.
    Web2,
}

/// One way to ask for the real-time note.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct NoteRoute {
    /// No query: `server` and `role_id` are appended.
    pub url: &'static str,
    pub ds: DsKind,
    pub app_version: &'static str,
    /// `x-rpc-client_type`; Starward sends none for ZZZ.
    pub client_type: Option<&'static str>,
}

#[derive(Debug, PartialEq, Eq)]
pub struct HoyolabGame {
    /// `hk4e`, `hkrpg`, `nap`.
    pub key: &'static str,
    pub name: &'static str,
    pub game_biz: &'static str,
    /// Check-in endpoint without `/info` or `/sign` and without the query.
    pub sign_base: &'static str,
    pub act_id: &'static str,
    /// `x-rpc-signgame` header value.
    pub signgame: &'static str,
    /// The check-in page the user opens when HoYoLAB asks for a verification. UNVERIFIED: written
    /// from memory of the HoYoLAB site, not read from a source; the act id is the checked one.
    pub checkin_page: &'static str,
    /// Highest stamina value (resin 200, trailblaze power 240, battery 240).
    pub stamina_max: u32,
    /// Default tray notification threshold.
    pub default_threshold: u32,
    /// Starward first, genshin.py second.
    pub starward: NoteRoute,
    pub genshinpy: NoteRoute,
}

pub const STARWARD_APP_VERSION: &str = "4.24.0";
pub const GENSHINPY_APP_VERSION: &str = "1.5.0";

pub static GAMES: &[HoyolabGame] = &[
    HoyolabGame {
        key: "hk4e",
        name: "Genshin Impact",
        game_biz: "hk4e_global",
        sign_base: "https://sg-hk4e-api.hoyolab.com/event/sol",
        act_id: "e202102251931481",
        signgame: "hk4e",
        checkin_page: "https://act.hoyolab.com/ys/event/signin-sea-v3/index.html?act_id=e202102251931481",
        stamina_max: 200,
        default_threshold: 180,
        starward: NoteRoute {
            url: "https://sg-act-public-api.hoyolab.com/event/game_record/app/genshin/api/dailyNote",
            ds: DsKind::None,
            app_version: STARWARD_APP_VERSION,
            client_type: Some("5"),
        },
        genshinpy: NoteRoute {
            url: "https://sg-public-api.hoyolab.com/event/game_record/genshin/api/dailyNote",
            ds: DsKind::GenshinPy,
            app_version: GENSHINPY_APP_VERSION,
            client_type: Some("5"),
        },
    },
    HoyolabGame {
        key: "hkrpg",
        name: "Honkai: Star Rail",
        game_biz: "hkrpg_global",
        sign_base: "https://sg-public-api.hoyolab.com/event/luna/hkrpg/os",
        act_id: "e202303301540311",
        signgame: "hkrpg",
        checkin_page: "https://act.hoyolab.com/bbs/event/signin/hkrpg/index.html?act_id=e202303301540311",
        stamina_max: 240,
        default_threshold: 220,
        starward: NoteRoute {
            url: "https://sg-act-public-api.hoyolab.com/event/game_record/app/hkrpg/api/note",
            // Starward signs this one with the web DS2, unlike its Genshin and ZZZ requests.
            ds: DsKind::Web2,
            app_version: STARWARD_APP_VERSION,
            client_type: Some("5"),
        },
        genshinpy: NoteRoute {
            url: "https://bbs-api-os.hoyolab.com/game_record/hkrpg/api/note",
            ds: DsKind::GenshinPy,
            app_version: GENSHINPY_APP_VERSION,
            client_type: Some("5"),
        },
    },
    HoyolabGame {
        key: "nap",
        name: "Zenless Zone Zero",
        game_biz: "nap_global",
        sign_base: "https://sg-public-api.hoyolab.com/event/luna/zzz/os",
        act_id: "e202406031448091",
        signgame: "zzz",
        checkin_page: "https://act.hoyolab.com/bbs/event/signin/zzz/e202406031448091.html?act_id=e202406031448091",
        stamina_max: 240,
        default_threshold: 220,
        starward: NoteRoute {
            url: "https://sg-act-public-api.hoyolab.com/event/game_record_zzz/api/zzz/note",
            ds: DsKind::None,
            app_version: STARWARD_APP_VERSION,
            client_type: None,
        },
        genshinpy: NoteRoute {
            url: "https://sg-act-public-api.hoyolab.com/event/game_record_zzz/api/zzz/note",
            ds: DsKind::GenshinPy,
            app_version: GENSHINPY_APP_VERSION,
            client_type: Some("5"),
        },
    },
];

pub fn game_by_key(key: &str) -> Option<&'static HoyolabGame> {
    GAMES.iter().find(|g| g.key == key)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys_match_the_gacha_table() {
        for g in GAMES {
            assert!(crate::gacha::game_by_key(g.key).is_some(), "{}", g.key);
            assert!(g.default_threshold < g.stamina_max);
            assert!(g.checkin_page.contains(g.act_id));
        }
        assert_eq!(GAMES.len(), crate::gacha::GAMES.len());
        assert!(game_by_key("nope").is_none());
    }
}
