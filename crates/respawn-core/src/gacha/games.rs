//! The per-game table. Adding a HoYo game means one more entry here plus its off-banner table in
//! `gacha_noup.json`. URL prefixes, endpoints and banner codes follow Starward
//! (MIT, Copyright (c) 2023 Scighost): `Starward.Core/Gacha/GachaLogClient.cs` and the
//! `*GachaType.cs` files.

/// One banner (wish / warp / channel) the history API can be asked for.
#[derive(Debug, PartialEq, Eq)]
pub struct Banner {
    /// The `gacha_type` / `real_gacha_type` query value.
    pub code: u32,
    /// Localisation key for the banner name, e.g. `gacha.banner.hk4e.301`.
    pub name_key: &'static str,
    /// Banners with the same group share one pity counter (and one stats card). The group is
    /// the code of the first banner that names it.
    pub pity_group: u32,
    /// Pull on which the top rank is guaranteed.
    pub hard_pity_5: u32,
    /// First pull with a raised top-rank rate (only for drawing the progress bar).
    pub soft_pity_5: u32,
    /// The banner has a rate-up, so "won / lost the 50-50" means something. True exactly when
    /// the group has an off-banner table.
    pub has_5050: bool,
}

#[derive(Debug, PartialEq, Eq)]
pub struct GachaGame {
    /// Same as the UIGF section name: `hk4e`, `hkrpg`, `nap`.
    pub key: &'static str,
    pub name: &'static str,
    pub data_dir: &'static str,
    /// Start of the history page URL that sits in the webview cache.
    pub url_prefix: &'static str,
    /// History API endpoint.
    pub api: &'static str,
    /// Banners served by another endpoint.
    pub api_alt: &'static [(u32, &'static str)],
    /// Query parameter that carries the banner code.
    pub type_param: &'static str,
    pub banners: &'static [Banner],
    /// Item `gacha_type` values that belong to another banner's query (Genshin 400 is listed
    /// under 301).
    pub aliases: &'static [(u32, u32)],
    /// `rank_type` of the top rarity (5 stars; ZZZ S rank is 4) and of the one below it.
    pub top_rank: u8,
    pub mid_rank: u8,
    /// `HKCU\...` keys that may hold the install path (read by `respawn-win`).
    pub registry: &'static [&'static str],
    /// Folder under `%USERPROFILE%\AppData\LocalLow` holding `Player.log`.
    pub log_dir: &'static str,
    pub exe_names: &'static [&'static str],
}

const fn banner(
    code: u32,
    name_key: &'static str,
    pity_group: u32,
    hard_pity_5: u32,
    soft_pity_5: u32,
    has_5050: bool,
) -> Banner {
    Banner {
        code,
        name_key,
        pity_group,
        hard_pity_5,
        soft_pity_5,
        has_5050,
    }
}

// Pity numbers: character banners 90 / 74 are the well known values. Everything marked TODO
// below was written from memory of the community wikis, not checked against the game or
// Starward (which has no pity numbers); only the progress bar depends on them.
/// Keys of the HoYoPlay launcher (shared by all games); `respawn-win` reads every string value
/// under them that looks like a path. Which of them carry a game folder is not verified: the
/// probe prints them raw.
pub const HOYOPLAY_REGISTRY: &[&str] = &[
    r"HKCU\Software\Cognosphere\HYP\1_0",
    r"HKLM\SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall\HYP_1_0_global",
    r"HKLM\SOFTWARE\WOW6432Node\Microsoft\Windows\CurrentVersion\Uninstall\HYP_1_0_global",
];

pub static GAMES: &[GachaGame] = &[
    GachaGame {
        key: "hk4e",
        name: "Genshin Impact",
        data_dir: "GenshinImpact_Data",
        url_prefix: "https://gs.hoyoverse.com/genshin/event/e20190909gacha",
        api: "https://public-operation-hk4e-sg.hoyoverse.com/gacha_info/api/getGachaLog",
        api_alt: &[],
        type_param: "gacha_type",
        banners: &[
            // TODO(pity): novice wish values unchecked.
            banner(100, "gacha.banner.hk4e.100", 100, 90, 74, false),
            banner(200, "gacha.banner.hk4e.200", 200, 90, 74, false),
            banner(301, "gacha.banner.hk4e.301", 301, 90, 74, true),
            // TODO(pity): weapon banner 80 / 63 unchecked.
            banner(302, "gacha.banner.hk4e.302", 302, 80, 63, false),
            // TODO(pity): Chronicled Wish values unchecked.
            banner(500, "gacha.banner.hk4e.500", 500, 90, 74, false),
        ],
        aliases: &[(400, 301)],
        top_rank: 5,
        mid_rank: 4,
        registry: &[
            r"HKCU\Software\miHoYo\Genshin Impact",
            r"HKLM\SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall\Genshin Impact",
        ],
        log_dir: r"miHoYo\Genshin Impact",
        exe_names: &["GenshinImpact.exe"],
    },
    GachaGame {
        key: "hkrpg",
        name: "Honkai: Star Rail",
        data_dir: "StarRail_Data",
        url_prefix: "https://gs.hoyoverse.com/hkrpg/event/e20211215gacha",
        api: "https://public-operation-hkrpg-sg.hoyoverse.com/common/hkrpg_gacha_record/api/getGachaLog",
        api_alt: &[
            (
                21,
                "https://public-operation-hkrpg-sg.hoyoverse.com/common/hkrpg_gacha_record/api/getLdGachaLog",
            ),
            (
                22,
                "https://public-operation-hkrpg-sg.hoyoverse.com/common/hkrpg_gacha_record/api/getLdGachaLog",
            ),
        ],
        type_param: "gacha_type",
        banners: &[
            banner(1, "gacha.banner.hkrpg.1", 1, 90, 74, false),
            // TODO(pity): departure warp guarantee (50) unchecked.
            banner(2, "gacha.banner.hkrpg.2", 2, 50, 50, false),
            banner(11, "gacha.banner.hkrpg.11", 11, 90, 74, true),
            // TODO(pity): light cone 80 / 66 unchecked.
            banner(12, "gacha.banner.hkrpg.12", 12, 80, 66, true),
            banner(21, "gacha.banner.hkrpg.21", 21, 90, 74, true),
            banner(22, "gacha.banner.hkrpg.22", 22, 80, 66, true),
        ],
        aliases: &[],
        top_rank: 5,
        mid_rank: 4,
        registry: &[
            r"HKCU\Software\Cognosphere\Star Rail",
            r"HKLM\SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall\Star Rail",
        ],
        log_dir: r"Cognosphere\Star Rail",
        exe_names: &["StarRail.exe"],
    },
    GachaGame {
        key: "nap",
        name: "Zenless Zone Zero",
        data_dir: "ZenlessZoneZero_Data",
        url_prefix: "https://gs.hoyoverse.com/nap/event/e20230424gacha",
        api: "https://public-operation-nap-sg.hoyoverse.com/common/gacha_record/api/getGachaLog",
        api_alt: &[],
        type_param: "real_gacha_type",
        banners: &[
            banner(1, "gacha.banner.nap.1", 1, 90, 74, false),
            banner(2, "gacha.banner.nap.2", 2, 90, 74, true),
            // TODO(pity): W-Engine 80 / 65 unchecked.
            banner(3, "gacha.banner.nap.3", 3, 80, 65, true),
            // TODO(pity): Bangboo 80 / 65 unchecked.
            banner(5, "gacha.banner.nap.5", 5, 80, 65, false),
            // Re-runs share the pity of the banner they re-run (plan M3, GachaNoUp.cs:460-526).
            banner(102, "gacha.banner.nap.102", 2, 90, 74, true),
            banner(103, "gacha.banner.nap.103", 3, 80, 65, true),
        ],
        aliases: &[],
        top_rank: 4,
        mid_rank: 3,
        registry: &[r"HKCU\Software\miHoYo\ZenlessZoneZero"],
        log_dir: r"miHoYo\ZenlessZoneZero",
        exe_names: &["ZenlessZoneZero.exe"],
    },
];

pub fn game_by_key(key: &str) -> Option<&'static GachaGame> {
    GAMES.iter().find(|g| g.key == key)
}

impl GachaGame {
    pub fn banner(&self, code: u32) -> Option<&Banner> {
        self.banners.iter().find(|b| b.code == code)
    }

    /// The banner code whose query returns items of this `gacha_type`.
    pub fn query_code(&self, gacha_type: u32) -> u32 {
        self.aliases
            .iter()
            .find(|(from, _)| *from == gacha_type)
            .map_or(gacha_type, |(_, to)| *to)
    }

    /// The pity group an item of this `gacha_type` counts in.
    pub fn pity_group(&self, gacha_type: u32) -> u32 {
        let code = self.query_code(gacha_type);
        self.banner(code).map_or(code, |b| b.pity_group)
    }

    /// One banner per pity group, in table order: the stats cards.
    pub fn groups(&self) -> Vec<&Banner> {
        let mut out: Vec<&Banner> = Vec::new();
        for b in self.banners {
            if !out.iter().any(|g| g.pity_group == b.pity_group) {
                out.push(b);
            }
        }
        out
    }

    pub fn is_game_exe(&self, file_name: &str) -> bool {
        self.exe_names
            .iter()
            .any(|e| e.eq_ignore_ascii_case(file_name))
    }

    /// Endpoint to ask for this banner.
    pub fn api_for(&self, code: u32) -> &'static str {
        self.api_alt
            .iter()
            .find(|(c, _)| *c == code)
            .map_or(self.api, |(_, url)| *url)
    }

    /// `scheme://host` of the history API, used to find API-form URLs in the cache.
    pub fn api_host_prefix(&self) -> &'static str {
        let after_scheme = self.api.find("://").map_or(0, |i| i + 3);
        let end = self.api[after_scheme..]
            .find('/')
            .map_or(self.api.len(), |i| after_scheme + i);
        &self.api[..end]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys_are_unique_and_lookup_works() {
        assert_eq!(GAMES.len(), 3);
        assert_eq!(game_by_key("nap").unwrap().name, "Zenless Zone Zero");
        assert!(game_by_key("bh3").is_none());
    }

    #[test]
    fn groups_merge_rerun_banners_and_genshin_400() {
        let zzz = game_by_key("nap").unwrap();
        assert_eq!(zzz.pity_group(102), 2);
        assert_eq!(zzz.pity_group(103), 3);
        let codes: Vec<u32> = zzz.groups().iter().map(|b| b.code).collect();
        assert_eq!(codes, [1, 2, 3, 5]);
        let gi = game_by_key("hk4e").unwrap();
        assert_eq!(gi.pity_group(400), 301);
        assert_eq!(gi.query_code(400), 301);
        assert_eq!(gi.query_code(302), 302);
        // An unknown type is its own group rather than a panic.
        assert_eq!(gi.pity_group(999), 999);
    }

    #[test]
    fn alt_endpoint_only_for_collab_warps() {
        let hsr = game_by_key("hkrpg").unwrap();
        assert!(hsr.api_for(11).ends_with("/getGachaLog"));
        assert!(hsr.api_for(21).ends_with("/getLdGachaLog"));
        assert!(hsr.api_for(22).ends_with("/getLdGachaLog"));
    }

    #[test]
    fn api_host_prefix_is_scheme_and_host() {
        assert_eq!(
            game_by_key("hk4e").unwrap().api_host_prefix(),
            "https://public-operation-hk4e-sg.hoyoverse.com"
        );
    }

    #[test]
    fn soft_pity_never_above_hard() {
        for g in GAMES {
            for b in g.banners {
                assert!(b.soft_pity_5 <= b.hard_pity_5, "{} {}", g.key, b.code);
            }
        }
    }
}
