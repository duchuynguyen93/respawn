//! The real-time note ("daily note") of the three games as one model, plus the parsers.
//! Field names follow genshin.py `models/*/chronicle/notes.py`; only the stamina numbers are
//! required, everything else is taken when the response has it.
//!
//! All times the API sends are "seconds from now"; the parser turns them into unix seconds with
//! the time of the request, so the UI can count down without asking again.

use serde_json::Value;

/// Star Rail backup power cap. Not in the genshin.py model (it only has the current value):
/// taken from the game, UNVERIFIED against a live response.
pub const HSR_RESERVE_MAX: u32 = 2400;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Expedition {
    pub done: bool,
    /// Seconds left at `Note::raw_ok_at`; 0 when done.
    pub remaining_secs: u64,
}

/// Game specific numbers worth showing, only the ones the response had.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Extra {
    /// Genshin realm currency.
    RealmCurrency {
        cur: u32,
        max: u32,
        full_at: Option<u64>,
    },
    /// Genshin Parametric Transformer; `ready_at` is unix seconds (not after the note time when
    /// it can be used now).
    Transformer { ready_at: u64 },
    /// Genshin weekly boss resin discounts left.
    ResinDiscounts { left: u32, max: u32 },
    /// Star Rail Echo of War weekly rewards left.
    EchoOfWar { left: u32, max: u32 },
    /// Star Rail Simulated Universe weekly points.
    SimulatedUniverse { cur: u32, max: u32 },
    /// ZZZ video store state as the API names it (`SaleStateDone`, ...).
    VideoStore { state: String },
    /// ZZZ scratch card done today.
    ScratchCard { done: bool },
    /// ZZZ bounty commissions.
    Bounty { cur: u32, max: u32 },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Note {
    /// `hk4e`, `hkrpg`, `nap`.
    pub game: &'static str,
    pub uid: String,
    /// Resin / trailblaze power / battery charge.
    pub stamina: (u32, u32),
    /// Unix seconds when the stamina is full; `None` when it already is.
    pub full_at: Option<u64>,
    /// Star Rail backup power.
    pub reserve: Option<(u32, u32)>,
    /// Daily commissions / training / engagement: done and total.
    pub daily: Option<(u32, u32)>,
    pub expeditions: Vec<Expedition>,
    pub extras: Vec<Extra>,
    /// Unix seconds of the request that produced this note.
    pub raw_ok_at: u64,
}

impl Note {
    /// Every expedition is done (and there is at least one).
    pub fn expeditions_all_done(&self) -> bool {
        !self.expeditions.is_empty() && self.expeditions.iter().all(|e| e.done)
    }

    /// Stamina at `now`, counting what has regenerated since the note was taken. Regeneration
    /// is linear between the note and `full_at`.
    pub fn stamina_at(&self, now: u64) -> u32 {
        let (cur, max) = self.stamina;
        let Some(full) = self.full_at else {
            return cur;
        };
        if now >= full {
            return max;
        }
        let total = full.saturating_sub(self.raw_ok_at);
        if total == 0 || now <= self.raw_ok_at {
            return cur;
        }
        let missing = u64::from(max.saturating_sub(cur));
        let left = full - now;
        let still_missing = (missing * left).div_ceil(total);
        max.saturating_sub(still_missing as u32).max(cur)
    }
}

fn get<'a>(v: &'a Value, path: &[&str]) -> Option<&'a Value> {
    let mut cur = v;
    for key in path {
        cur = cur.get(*key)?;
    }
    Some(cur)
}

/// A number the API sent as a JSON number or as a string.
fn int(v: &Value, path: &[&str]) -> Option<i64> {
    match get(v, path)? {
        Value::Number(n) => n.as_i64(),
        Value::String(s) => s.trim().parse().ok(),
        _ => None,
    }
}

fn uint(v: &Value, path: &[&str]) -> Option<u32> {
    int(v, path).and_then(|n| u32::try_from(n).ok())
}

fn secs(v: &Value, path: &[&str]) -> Option<u64> {
    int(v, path).map(|n| n.max(0) as u64)
}

fn text<'a>(v: &'a Value, path: &[&str]) -> Option<&'a str> {
    get(v, path)?.as_str()
}

fn pair(v: &Value, cur: &[&str], max: &[&str]) -> Option<(u32, u32)> {
    Some((uint(v, cur)?, uint(v, max)?))
}

fn expeditions(v: &Value, secs_key: &str) -> Vec<Expedition> {
    let Some(Value::Array(list)) = v.get("expeditions") else {
        return Vec::new();
    };
    list.iter()
        .map(|e| {
            let remaining = secs(e, &[secs_key]).unwrap_or(0);
            let finished = text(e, &["status"]) == Some("Finished");
            Expedition {
                done: finished || remaining == 0,
                remaining_secs: if finished { 0 } else { remaining },
            }
        })
        .collect()
}

fn need_stamina(data: &Value, cur: &[&str], max: &[&str]) -> Result<(u32, u32), String> {
    let (c, m) = pair(data, cur, max).ok_or_else(|| "note without stamina numbers".to_string())?;
    if m == 0 {
        return Err("note with a zero stamina cap".into());
    }
    Ok((c, m))
}

fn full_at(cur: u32, max: u32, recover: Option<u64>, now: u64) -> Option<u64> {
    (cur < max).then(|| now + recover.unwrap_or(0))
}

fn genshin(data: &Value, now: u64) -> Result<Note, String> {
    let stamina = need_stamina(data, &["current_resin"], &["max_resin"])?;
    let mut extras = Vec::new();
    if let Some((cur, max)) = pair(data, &["current_home_coin"], &["max_home_coin"]) {
        extras.push(Extra::RealmCurrency {
            cur,
            max,
            full_at: full_at(cur, max, secs(data, &["home_coin_recovery_time"]), now),
        });
    }
    if let Some((left, max)) = pair(
        data,
        &["remain_resin_discount_num"],
        &["resin_discount_num_limit"],
    ) {
        extras.push(Extra::ResinDiscounts { left, max });
    }
    if get(data, &["transformer", "obtained"]) == Some(&Value::Bool(true)) {
        let t = |k: &str| secs(data, &["transformer", "recovery_time", k]).unwrap_or(0);
        let wait = t("Day") * 86_400 + t("Hour") * 3600 + t("Minute") * 60 + t("Second");
        extras.push(Extra::Transformer {
            ready_at: now + wait,
        });
    }
    Ok(Note {
        game: "hk4e",
        uid: String::new(),
        stamina,
        full_at: full_at(
            stamina.0,
            stamina.1,
            secs(data, &["resin_recovery_time"]),
            now,
        ),
        reserve: None,
        daily: pair(data, &["finished_task_num"], &["total_task_num"]),
        expeditions: expeditions(data, "remained_time"),
        extras,
        raw_ok_at: now,
    })
}

fn star_rail(data: &Value, now: u64) -> Result<Note, String> {
    let stamina = need_stamina(data, &["current_stamina"], &["max_stamina"])?;
    let mut extras = Vec::new();
    if let Some((left, max)) = pair(data, &["weekly_cocoon_cnt"], &["weekly_cocoon_limit"]) {
        extras.push(Extra::EchoOfWar { left, max });
    }
    if let Some((cur, max)) = pair(data, &["current_rogue_score"], &["max_rogue_score"]) {
        extras.push(Extra::SimulatedUniverse { cur, max });
    }
    let reserve = uint(data, &["current_reserve_stamina"]).map(|c| (c, HSR_RESERVE_MAX.max(c)));
    Ok(Note {
        game: "hkrpg",
        uid: String::new(),
        stamina,
        full_at: full_at(
            stamina.0,
            stamina.1,
            secs(data, &["stamina_recover_time"]),
            now,
        ),
        reserve,
        daily: pair(data, &["current_train_score"], &["max_train_score"]),
        expeditions: expeditions(data, "remaining_time"),
        extras,
        raw_ok_at: now,
    })
}

fn zzz(data: &Value, now: u64) -> Result<Note, String> {
    // genshin.py flattens `energy.progress` into `energy`; accept both shapes.
    let stamina = need_stamina(
        data,
        &["energy", "progress", "current"],
        &["energy", "progress", "max"],
    )
    .or_else(|_| need_stamina(data, &["energy", "current"], &["energy", "max"]))?;
    let mut extras = Vec::new();
    let store =
        text(data, &["vhs_sale", "sale_state"]).or_else(|| text(data, &["video_store_state"]));
    if let Some(state) = store {
        extras.push(Extra::VideoStore {
            state: state.to_string(),
        });
    }
    if let Some(s) = text(data, &["card_sign"]) {
        extras.push(Extra::ScratchCard {
            done: s == "CardSignDone",
        });
    }
    if let Some((cur, max)) = pair(
        data,
        &["bounty_commission", "num"],
        &["bounty_commission", "total"],
    ) {
        extras.push(Extra::Bounty { cur, max });
    }
    Ok(Note {
        game: "nap",
        uid: String::new(),
        stamina,
        full_at: full_at(
            stamina.0,
            stamina.1,
            secs(data, &["energy", "restore"]),
            now,
        ),
        reserve: None,
        daily: pair(data, &["vitality", "current"], &["vitality", "max"]),
        expeditions: Vec::new(),
        extras,
        raw_ok_at: now,
    })
}

/// The `data` object of a note response for `game_key`, requested at `now`.
pub fn parse_note(game_key: &str, uid: &str, data: &Value, now: u64) -> Result<Note, String> {
    let mut note = match game_key {
        "hk4e" => genshin(data, now)?,
        "hkrpg" => star_rail(data, now)?,
        "nap" => zzz(data, now)?,
        other => return Err(format!("no note parser for {other}")),
    };
    note.uid = uid.to_string();
    Ok(note)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const NOW: u64 = 1_700_000_000;

    fn genshin_json() -> Value {
        json!({
            "current_resin": 158, "max_resin": 200, "resin_recovery_time": "20160",
            "finished_task_num": 3, "total_task_num": 4, "is_extra_task_reward_received": false,
            "remain_resin_discount_num": 2, "resin_discount_num_limit": 3,
            "current_expedition_num": 2, "max_expedition_num": 5,
            "expeditions": [
                {"avatar_side_icon": "x", "status": "Ongoing", "remained_time": "3600"},
                {"avatar_side_icon": "y", "status": "Finished", "remained_time": "0"}
            ],
            "current_home_coin": 1200, "max_home_coin": 2400, "home_coin_recovery_time": "36000",
            "transformer": {"obtained": true, "recovery_time": {"Day": 1, "Hour": 2, "Minute": 3, "Second": 4, "reached": false}}
        })
    }

    #[test]
    fn genshin_note() {
        let n = parse_note("hk4e", "800000001", &genshin_json(), NOW).unwrap();
        assert_eq!(n.game, "hk4e");
        assert_eq!(n.uid, "800000001");
        assert_eq!(n.stamina, (158, 200));
        assert_eq!(n.full_at, Some(NOW + 20160));
        assert_eq!(n.daily, Some((3, 4)));
        assert_eq!(n.reserve, None);
        assert_eq!(
            n.expeditions,
            vec![
                Expedition {
                    done: false,
                    remaining_secs: 3600
                },
                Expedition {
                    done: true,
                    remaining_secs: 0
                }
            ]
        );
        assert!(!n.expeditions_all_done());
        assert!(n.extras.contains(&Extra::RealmCurrency {
            cur: 1200,
            max: 2400,
            full_at: Some(NOW + 36000)
        }));
        assert!(
            n.extras
                .contains(&Extra::ResinDiscounts { left: 2, max: 3 })
        );
        assert!(n.extras.contains(&Extra::Transformer {
            ready_at: NOW + 86_400 + 7200 + 180 + 4
        }));
        assert_eq!(n.raw_ok_at, NOW);
    }

    #[test]
    fn genshin_full_and_without_transformer() {
        let mut v = genshin_json();
        v["current_resin"] = json!(200);
        v["transformer"] = json!({"obtained": false});
        let n = parse_note("hk4e", "1", &v, NOW).unwrap();
        assert_eq!(n.full_at, None);
        assert!(
            !n.extras
                .iter()
                .any(|e| matches!(e, Extra::Transformer { .. }))
        );
    }

    fn star_rail_json() -> Value {
        json!({
            "current_stamina": 183, "max_stamina": 240, "stamina_recover_time": 20520,
            "stamina_full_ts": 1700020520u64,
            "accepted_epedition_num": 2, "total_expedition_num": 4,
            "expeditions": [
                {"avatars": [], "status": "Ongoing", "remaining_time": 7200, "name": "n", "item_url": ""},
                {"avatars": [], "status": "Ongoing", "remaining_time": 0, "name": "m", "item_url": ""}
            ],
            "current_train_score": 300, "max_train_score": 500,
            "current_rogue_score": 12000, "max_rogue_score": 14000,
            "weekly_cocoon_cnt": 1, "weekly_cocoon_limit": 3,
            "current_reserve_stamina": 640, "is_reserve_stamina_full": false
        })
    }

    #[test]
    fn star_rail_note() {
        let n = parse_note("hkrpg", "800000002", &star_rail_json(), NOW).unwrap();
        assert_eq!(n.stamina, (183, 240));
        assert_eq!(n.full_at, Some(NOW + 20520));
        assert_eq!(n.reserve, Some((640, HSR_RESERVE_MAX)));
        assert_eq!(n.daily, Some((300, 500)));
        // A zero timer counts as done even when the status string is not "Finished".
        assert_eq!(n.expeditions.len(), 2);
        assert!(!n.expeditions[0].done && n.expeditions[1].done);
        assert!(n.extras.contains(&Extra::EchoOfWar { left: 1, max: 3 }));
        assert!(n.extras.contains(&Extra::SimulatedUniverse {
            cur: 12000,
            max: 14000
        }));
    }

    fn zzz_json() -> Value {
        json!({
            "energy": {"progress": {"max": 240, "current": 214}, "restore": 9360},
            "vitality": {"max": 400, "current": 250},
            "card_sign": "CardSignDone",
            "vhs_sale": {"sale_state": "SaleStateDoing"},
            "bounty_commission": {"num": 1, "total": 3, "refresh_time": 100}
        })
    }

    #[test]
    fn zzz_note_nested_and_flat_energy() {
        let n = parse_note("nap", "1500000001", &zzz_json(), NOW).unwrap();
        assert_eq!(n.stamina, (214, 240));
        assert_eq!(n.full_at, Some(NOW + 9360));
        assert_eq!(n.daily, Some((250, 400)));
        assert!(n.expeditions.is_empty() && !n.expeditions_all_done());
        assert!(n.extras.contains(&Extra::ScratchCard { done: true }));
        assert!(n.extras.contains(&Extra::VideoStore {
            state: "SaleStateDoing".into()
        }));
        assert!(n.extras.contains(&Extra::Bounty { cur: 1, max: 3 }));
        let flat = json!({"energy": {"current": 240, "max": 240, "restore": 0}});
        let n = parse_note("nap", "1", &flat, NOW).unwrap();
        assert_eq!((n.stamina, n.full_at, n.daily), ((240, 240), None, None));
    }

    #[test]
    fn missing_stamina_or_unknown_game_is_an_error() {
        assert!(parse_note("hk4e", "1", &json!({}), NOW).is_err());
        assert!(parse_note("hkrpg", "1", &json!({"current_stamina": 1}), NOW).is_err());
        assert!(
            parse_note(
                "nap",
                "1",
                &json!({"energy": {"progress": {"current": 1, "max": 0}}}),
                NOW
            )
            .is_err()
        );
        assert!(parse_note("zzz", "1", &json!({}), NOW).is_err());
    }

    #[test]
    fn stamina_at_counts_regeneration() {
        let n = parse_note("hk4e", "1", &genshin_json(), NOW).unwrap();
        assert_eq!(n.stamina_at(NOW), 158);
        assert_eq!(n.stamina_at(NOW - 5), 158);
        // 42 missing over 20160 s: half way, 21 missing is left (rounded up).
        assert_eq!(n.stamina_at(NOW + 10_080), 179);
        assert_eq!(n.stamina_at(NOW + 20_160), 200);
        assert_eq!(n.stamina_at(NOW + 99_999), 200);
        let mut full = n.clone();
        full.full_at = None;
        full.stamina = (200, 200);
        assert_eq!(full.stamina_at(NOW + 5), 200);
    }
}
