//! A HoYoLAB that needs no network, for the mock platform: the same three accounts and notes
//! every time, so the UI can be developed and photographed off Windows. Numbers are relative
//! ("recovers in N seconds"), so they read right at any time of day.

use std::collections::HashSet;
use std::sync::Mutex;

use serde_json::{Value, json};

use super::client::{HoyoHttp, HoyoRequest, Method};
use super::secret::Secret;
use crate::gacha::client::HttpResponse;

/// A cookie that has the right keys and no meaning.
pub fn mock_cookie() -> Secret {
    Secret::new("ltoken_v2=mock-ltoken; ltuid_v2=10000001; ltmid_v2=mock-mid")
}

fn envelope(data: Value) -> Result<HttpResponse, String> {
    Ok(HttpResponse {
        status: 200,
        body: json!({"retcode": 0, "message": "OK", "data": data}).to_string(),
    })
}

fn query<'a>(url: &'a str, key: &str) -> Option<&'a str> {
    url.split_once('?')?.1.split('&').find_map(|p| {
        let (k, v) = p.split_once('=')?;
        (k == key).then_some(v)
    })
}

fn roles(biz: &str) -> Value {
    let (region, uid, nick, level) = match biz {
        "hk4e_global" => ("os_asia", "800000001", "Traveler", 60),
        "hkrpg_global" => ("prod_official_asia", "800000002", "Trailblazer", 70),
        "nap_global" => ("prod_gf_jp", "1500000001", "Proxy", 50),
        _ => return json!({"list": []}),
    };
    json!({"list": [{
        "game_biz": biz, "region": region, "game_uid": uid,
        "nickname": nick, "level": level, "region_name": "Mock"
    }]})
}

fn genshin_note() -> Value {
    json!({
        "current_resin": 158, "max_resin": 200, "resin_recovery_time": "20160",
        "finished_task_num": 3, "total_task_num": 4, "is_extra_task_reward_received": false,
        "remain_resin_discount_num": 2, "resin_discount_num_limit": 3,
        "current_expedition_num": 3, "max_expedition_num": 5,
        "expeditions": [
            {"avatar_side_icon": "", "status": "Ongoing", "remained_time": "13500"},
            {"avatar_side_icon": "", "status": "Ongoing", "remained_time": "2400"},
            {"avatar_side_icon": "", "status": "Finished", "remained_time": "0"}
        ],
        "current_home_coin": 1480, "max_home_coin": 2400, "home_coin_recovery_time": "38000",
        "transformer": {"obtained": true, "recovery_time": {"Day": 0, "Hour": 5, "Minute": 20, "Second": 0, "reached": false}}
    })
}

fn star_rail_note() -> Value {
    json!({
        "current_stamina": 183, "max_stamina": 240, "stamina_recover_time": 20520,
        "accepted_epedition_num": 3, "total_expedition_num": 4,
        "expeditions": [
            {"avatars": [], "status": "Ongoing", "remaining_time": 28800, "name": "Mock", "item_url": ""},
            {"avatars": [], "status": "Ongoing", "remaining_time": 5400, "name": "Mock", "item_url": ""},
            {"avatars": [], "status": "Finished", "remaining_time": 0, "name": "Mock", "item_url": ""}
        ],
        "current_train_score": 300, "max_train_score": 500,
        "current_rogue_score": 9000, "max_rogue_score": 14000,
        "weekly_cocoon_cnt": 1, "weekly_cocoon_limit": 3,
        "current_reserve_stamina": 640, "is_reserve_stamina_full": false
    })
}

fn zzz_note() -> Value {
    json!({
        "energy": {"progress": {"max": 240, "current": 214}, "restore": 9360},
        "vitality": {"max": 400, "current": 250},
        "card_sign": "CardSignDone",
        "vhs_sale": {"sale_state": "SaleStateDoing"},
        "bounty_commission": {"num": 1, "total": 3, "refresh_time": 40000}
    })
}

/// Which game a check-in URL is for, by its `x-rpc-signgame` header.
fn signgame(req: &HoyoRequest) -> String {
    req.header("x-rpc-signgame").unwrap_or_default().to_string()
}

pub struct MockHoyoHttp {
    /// Games whose check-in is done today. Star Rail starts done so the UI shows both states.
    signed: Mutex<HashSet<String>>,
}

impl MockHoyoHttp {
    pub fn new() -> MockHoyoHttp {
        MockHoyoHttp {
            signed: Mutex::new(HashSet::from(["hkrpg".to_string()])),
        }
    }
}

impl Default for MockHoyoHttp {
    fn default() -> Self {
        Self::new()
    }
}

impl HoyoHttp for MockHoyoHttp {
    fn send(&self, req: &HoyoRequest) -> Result<HttpResponse, String> {
        let url = req.url.as_str();
        if url.contains("getUserGameRoles") {
            return envelope(roles(query(url, "game_biz").unwrap_or_default()));
        }
        if url.contains("/dailyNote") {
            return envelope(genshin_note());
        }
        if url.contains("/hkrpg/api/note") {
            return envelope(star_rail_note());
        }
        if url.contains("/zzz/note") {
            return envelope(zzz_note());
        }
        let key = signgame(req);
        let mut signed = self.signed.lock().unwrap_or_else(|e| e.into_inner());
        match (req.method, url.split('?').next().unwrap_or_default()) {
            (Method::Get, p) if p.ends_with("/info") => envelope(json!({
                "total_sign_day": 4, "today": "mock", "is_sign": signed.contains(&key)
            })),
            (Method::Post, p) if p.ends_with("/sign") => {
                signed.insert(key);
                envelope(json!({"code": "ok"}))
            }
            _ => Err("mock hoyolab: no such endpoint".into()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::checkin::{CheckInResult, run_check_in};
    use super::super::client::{Variant, fetch_note, fetch_roles};
    use super::super::cookie::Cookie;
    use super::super::games::GAMES;
    use super::*;
    use crate::gacha::client::SplitMix;

    #[test]
    fn gives_roles_and_a_note_for_each_game_without_a_network() {
        let http = MockHoyoHttp::new();
        let cookie = Cookie::parse(mock_cookie().expose()).unwrap();
        let mut rng = SplitMix::seeded(1);
        for g in GAMES {
            let (roles, v) = fetch_roles(&http, g, &cookie, None, 1000, &mut rng).unwrap();
            assert_eq!(roles.len(), 1, "{}", g.key);
            assert_eq!(v, Variant::Starward);
            let (note, _) = fetch_note(&http, g, &roles[0], &cookie, None, 1000, &mut rng).unwrap();
            assert_eq!(note.game, g.key);
            assert!(note.stamina.0 < note.stamina.1);
            assert!(note.full_at.is_some());
        }
    }

    #[test]
    fn check_in_goes_from_open_to_done() {
        let http = MockHoyoHttp::new();
        let cookie = Cookie::parse(mock_cookie().expose()).unwrap();
        let hk4e = &GAMES[0];
        assert!(matches!(
            run_check_in(&http, hk4e, &cookie),
            CheckInResult::Done { .. }
        ));
        assert_eq!(
            run_check_in(&http, hk4e, &cookie),
            CheckInResult::AlreadyDone
        );
        // Star Rail starts done.
        assert_eq!(
            run_check_in(&http, &GAMES[1], &cookie),
            CheckInResult::AlreadyDone
        );
    }
}
