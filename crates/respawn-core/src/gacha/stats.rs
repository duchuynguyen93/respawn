//! Pity, 50-50 and totals per banner group. Pure functions over the stored items.
//!
//! A 5-star counts as "lost" the 50-50 when it is one of the game's standard characters /
//! weapons at the time it was pulled (the table in `gacha_noup.json`, from Starward's
//! `GachaNoUp.cs`). The 5-star right after a loss is guaranteed to be the rate-up one: it is
//! reported as `Guaranteed` and does not count towards the win rate. The history only reaches
//! back 6 months, so a first 5-star in the data is judged as a plain 50-50 even if the pull
//! before it (not stored) was a loss.

use std::collections::HashMap;
use std::sync::OnceLock;

use serde::Deserialize;

use super::games::GachaGame;
use super::store::GachaItem;

const NOUP_JSON: &str = include_str!("gacha_noup.json");

/// `YYYY-MM-DD HH:MM:SS` to seconds since 1970-01-01 as if it were UTC. Only the order and
/// differences matter: server time zones are not applied. `None` for anything else.
pub fn parse_time(s: &str) -> Option<i64> {
    let b = s.trim().as_bytes();
    if b.len() != 19
        || b[4] != b'-'
        || b[7] != b'-'
        || !matches!(b[10], b' ' | b'T')
        || b[13] != b':'
        || b[16] != b':'
    {
        return None;
    }
    let num = |from: usize, to: usize| -> Option<i64> {
        let part = std::str::from_utf8(&b[from..to]).ok()?;
        if !part.bytes().all(|c| c.is_ascii_digit()) {
            return None;
        }
        part.parse().ok()
    };
    let (y, mo, d) = (num(0, 4)?, num(5, 7)?, num(8, 10)?);
    let (h, mi, sec) = (num(11, 13)?, num(14, 16)?, num(17, 19)?);
    if !(1..=12).contains(&mo) || !(1..=31).contains(&d) || h > 23 || mi > 59 || sec > 60 {
        return None;
    }
    // Days from civil (Howard Hinnant).
    let y = if mo <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y.rem_euclid(400);
    let mp = (mo + 9) % 12;
    let doy = (153 * mp + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146_097 + doe - 719_468;
    Some(days * 86_400 + h * 3600 + mi * 60 + sec)
}

/// The reverse of [`parse_time`]: `YYYY-MM-DD HH:MM:SS` for seconds since 1970 (as if UTC).
pub fn format_time(secs: i64) -> String {
    let days = secs.div_euclid(86_400);
    let rem = secs.rem_euclid(86_400);
    // Civil from days (Howard Hinnant).
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    format!(
        "{y:04}-{m:02}-{d:02} {:02}:{:02}:{:02}",
        rem / 3600,
        rem % 3600 / 60,
        rem % 60
    )
}

#[derive(Deserialize)]
struct RawItem {
    id: u64,
    #[serde(default)]
    names: Vec<String>,
    periods: Vec<(String, Option<String>)>,
}

#[derive(Debug)]
struct NoUpItem {
    id: u64,
    names: Vec<String>,
    /// Inclusive `[start, end]`, `None` end = still standard.
    periods: Vec<(i64, Option<i64>)>,
}

/// `(game key, pity group)` to the standard 5-stars of that banner.
#[derive(Debug, Default)]
pub struct NoUpTable {
    groups: HashMap<(String, u32), Vec<NoUpItem>>,
}

impl NoUpTable {
    pub fn parse(json: &str) -> Result<NoUpTable, String> {
        let root: serde_json::Value = serde_json::from_str(json).map_err(|e| e.to_string())?;
        let obj = root.as_object().ok_or("root is not an object")?;
        let mut groups = HashMap::new();
        for (game, by_code) in obj.iter().filter(|(k, _)| !k.starts_with('_')) {
            let by_code = by_code.as_object().ok_or("game is not an object")?;
            for (code, items) in by_code {
                let code: u32 = code.parse().map_err(|_| format!("bad group {code}"))?;
                let raw: Vec<RawItem> =
                    serde_json::from_value(items.clone()).map_err(|e| e.to_string())?;
                let mut out = Vec::new();
                for r in raw {
                    let mut periods = Vec::new();
                    for (start, end) in r.periods {
                        let start =
                            parse_time(&start).ok_or_else(|| format!("bad time {start}"))?;
                        let end = match end {
                            Some(e) => Some(parse_time(&e).ok_or_else(|| format!("bad time {e}"))?),
                            None => None,
                        };
                        periods.push((start, end));
                    }
                    out.push(NoUpItem {
                        id: r.id,
                        names: r.names,
                        periods,
                    });
                }
                groups.insert((game.clone(), code), out);
            }
        }
        Ok(NoUpTable { groups })
    }

    pub fn has_group(&self, game: &str, group: u32) -> bool {
        self.groups.contains_key(&(game.to_string(), group))
    }

    /// `None` when the banner has no table; otherwise whether this 5-star was a standard one
    /// (not the rate-up) when it was pulled. Matched by `item_id`, or by name when the API
    /// sent no id (Genshin).
    pub fn is_off_banner(&self, game: &str, group: u32, item: &GachaItem) -> Option<bool> {
        let list = self.groups.get(&(game.to_string(), group))?;
        let at = parse_time(&item.time);
        let id: u64 = item.item_id.trim().parse().unwrap_or(0);
        let entry = list.iter().find(|e| {
            if id != 0 {
                e.id == id
            } else {
                e.names.iter().any(|n| n.eq_ignore_ascii_case(&item.name))
            }
        });
        let off = match (entry, at) {
            (Some(e), Some(t)) => e
                .periods
                .iter()
                .any(|(start, end)| t >= *start && end.is_none_or(|end| t <= end)),
            _ => false,
        };
        Some(off)
    }
}

/// The embedded table. A broken table is a build mistake caught by a test; at run time it
/// degrades to "no 50-50 information" instead of panicking.
pub fn noup_table() -> &'static NoUpTable {
    static TABLE: OnceLock<NoUpTable> = OnceLock::new();
    TABLE.get_or_init(|| {
        NoUpTable::parse(NOUP_JSON).unwrap_or_else(|e| {
            log::error!("gacha_noup.json: {e}");
            NoUpTable::default()
        })
    })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Outcome {
    Won,
    Lost,
    /// Came right after a loss, so it was certain; not part of the win rate.
    Guaranteed,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FiveStar {
    pub id: String,
    pub item_id: String,
    pub name: String,
    pub item_type: String,
    pub time: String,
    pub gacha_type: u32,
    /// Pulls since the previous top-rank item (1-based: pulled on the 73rd = 73).
    pub pulls: u32,
    /// `None` for banners without a rate-up.
    pub outcome: Option<Outcome>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct BannerStats {
    /// Pity group = code of the banner the card is named after.
    pub group: u32,
    pub name_key: &'static str,
    pub total: u32,
    pub five: u32,
    pub four: u32,
    pub three: u32,
    /// Pulls since the last top-rank item.
    pub pity5: u32,
    /// Pulls since the last second-rank item.
    pub pity4: u32,
    pub hard_pity_5: u32,
    pub soft_pity_5: u32,
    pub has_5050: bool,
    /// Mean pulls per top-rank item.
    pub avg_pulls_5: Option<f64>,
    pub won: u32,
    pub lost: u32,
    pub guaranteed: u32,
    /// `won / (won + lost)`, 0.0..=1.0.
    pub win_rate: Option<f64>,
    /// Oldest first.
    pub fives: Vec<FiveStar>,
}

/// One entry per pity group of `game`, in table order, also for groups with no pulls.
pub fn compute(game: &GachaGame, items: &[GachaItem]) -> Vec<BannerStats> {
    compute_with(game, items, noup_table())
}

pub fn compute_with(game: &GachaGame, items: &[GachaItem], table: &NoUpTable) -> Vec<BannerStats> {
    game.groups()
        .into_iter()
        .map(|banner| {
            let group = banner.pity_group;
            let mut mine: Vec<&GachaItem> = items
                .iter()
                .filter(|i| game.pity_group(i.gacha_type) == group)
                .collect();
            mine.sort_by_key(|i| i.id_num());
            let has_5050 = banner.has_5050 && table.has_group(game.key, group);
            let mut s = BannerStats {
                group,
                name_key: banner.name_key,
                total: mine.len() as u32,
                five: 0,
                four: 0,
                three: 0,
                pity5: 0,
                pity4: 0,
                hard_pity_5: banner.hard_pity_5,
                soft_pity_5: banner.soft_pity_5,
                has_5050,
                avg_pulls_5: None,
                won: 0,
                lost: 0,
                guaranteed: 0,
                win_rate: None,
                fives: Vec::new(),
            };
            let mut prev_lost = false;
            for item in mine {
                s.pity5 += 1;
                s.pity4 += 1;
                if item.rank_type == game.top_rank {
                    s.five += 1;
                    let outcome = if has_5050 {
                        let off = table.is_off_banner(game.key, group, item).unwrap_or(false);
                        let outcome = if prev_lost {
                            Outcome::Guaranteed
                        } else if off {
                            Outcome::Lost
                        } else {
                            Outcome::Won
                        };
                        match outcome {
                            Outcome::Won => s.won += 1,
                            Outcome::Lost => s.lost += 1,
                            Outcome::Guaranteed => s.guaranteed += 1,
                        }
                        prev_lost = outcome == Outcome::Lost;
                        Some(outcome)
                    } else {
                        None
                    };
                    s.fives.push(FiveStar {
                        id: item.id.clone(),
                        item_id: item.item_id.clone(),
                        name: item.name.clone(),
                        item_type: item.item_type.clone(),
                        time: item.time.clone(),
                        gacha_type: item.gacha_type,
                        pulls: s.pity5,
                        outcome,
                    });
                    s.pity5 = 0;
                } else if item.rank_type == game.mid_rank {
                    s.four += 1;
                    s.pity4 = 0;
                } else {
                    s.three += 1;
                }
            }
            if !s.fives.is_empty() {
                let sum: u32 = s.fives.iter().map(|f| f.pulls).sum();
                s.avg_pulls_5 = Some(f64::from(sum) / s.fives.len() as f64);
            }
            if s.won + s.lost > 0 {
                s.win_rate = Some(f64::from(s.won) / f64::from(s.won + s.lost));
            }
            s
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::super::games::game_by_key;
    use super::*;
    use crate::gacha::testutil::item;

    fn stat(stats: &[BannerStats], group: u32) -> &BannerStats {
        stats.iter().find(|s| s.group == group).unwrap()
    }

    #[test]
    fn parses_server_time_by_hand() {
        assert_eq!(parse_time("1970-01-01 00:00:00"), Some(0));
        assert_eq!(parse_time("1970-01-02 00:00:01"), Some(86_401));
        assert_eq!(parse_time("2000-03-01 00:00:00"), Some(951_868_800));
        assert_eq!(parse_time("2026-12-08 12:30:45"), Some(1_796_733_045));
        let a = parse_time("2021-02-17 17:59:59").unwrap();
        let b = parse_time("2021-02-17 18:00:00").unwrap();
        assert_eq!(b - a, 1);
        assert_eq!(parse_time("2021-13-01 00:00:00"), None);
        assert_eq!(parse_time("2021-02-17"), None);
        assert_eq!(parse_time("not a time at all"), None);
        assert_eq!(parse_time(""), None);
    }

    #[test]
    fn format_time_round_trips() {
        for t in [
            "1970-01-01 00:00:00",
            "2000-02-29 23:59:59",
            "2026-12-08 12:30:45",
            "2021-03-02 16:00:00",
        ] {
            assert_eq!(format_time(parse_time(t).unwrap()), t);
        }
    }

    #[test]
    fn embedded_table_parses_and_covers_exactly_the_5050_groups() {
        let table = NoUpTable::parse(NOUP_JSON).unwrap();
        for game in super::super::games::GAMES {
            for banner in game.banners {
                assert_eq!(
                    banner.has_5050,
                    table.has_group(game.key, banner.pity_group),
                    "{} banner {}",
                    game.key,
                    banner.code
                );
            }
        }
        assert!(
            NoUpTable::parse(
                "{ \"hk4e\": { \"301\": [ { \"id\": 1, \"periods\": [[\"bad\", null]] } ] } }"
            )
            .is_err()
        );
        assert!(NoUpTable::parse("[]").is_err());
        // The shared table is usable.
        assert!(noup_table().has_group("nap", 3));
    }

    #[test]
    fn current_pity_and_totals() {
        let game = game_by_key("hkrpg").unwrap();
        // 3 stars x4, 4 star, 3 stars x2, 5 star, 3 stars x3 (all banner 11).
        let mut items = Vec::new();
        let ranks = [3, 3, 3, 3, 4, 3, 3, 5, 3, 3, 3];
        for (i, r) in ranks.iter().enumerate() {
            items.push(item(i as u64 + 1, 11, *r));
        }
        let stats = compute(game, &items);
        let s = stat(&stats, 11);
        assert_eq!(s.total, 11);
        assert_eq!((s.five, s.four, s.three), (1, 1, 9));
        assert_eq!(s.pity5, 3);
        // The 5-star pull does not reset the 4-star counter: 4-star was pull 5, now pull 11.
        assert_eq!(s.pity4, 6);
        assert_eq!(s.fives[0].pulls, 8);
        assert_eq!(s.avg_pulls_5, Some(8.0));
        // Other groups exist and are empty.
        assert_eq!(stat(&stats, 1).total, 0);
        assert_eq!(stats.len(), game.groups().len());
    }

    #[test]
    fn zzz_top_rank_is_four_and_reruns_join_the_group() {
        let game = game_by_key("nap").unwrap();
        let items = vec![
            item(1, 2, 2),
            item(2, 102, 4),
            item(3, 2, 3),
            item(4, 102, 2),
            item(5, 3, 4),
        ];
        let stats = compute(game, &items);
        let ex = stat(&stats, 2);
        assert_eq!(ex.total, 4);
        assert_eq!(ex.five, 1);
        assert_eq!(ex.four, 1);
        assert_eq!(ex.pity5, 2);
        assert_eq!(ex.pity4, 1);
        assert_eq!(stat(&stats, 3).five, 1);
        assert!(stats.iter().all(|s| s.group != 102 && s.group != 103));
    }

    fn five(id: u64, game_type: u32, item_id: &str, time: &str) -> GachaItem {
        let mut i = item(id, game_type, 5);
        i.item_id = item_id.into();
        i.time = time.into();
        i
    }

    #[test]
    fn fifty_fifty_win_loss_and_guarantee_for_star_rail() {
        let game = game_by_key("hkrpg").unwrap();
        // 1003 Himeko is standard from 2023-04-01; 1102 Seele was rate-up when pulled in 2023
        // but standard after 2025-04-08.
        let t = "2025-06-01 12:00:00";
        let items = vec![
            item(1, 11, 3),
            five(2, 11, "1003", t),                     // lost
            five(3, 11, "9999", t),                     // guaranteed (not counted)
            five(4, 11, "9999", t),                     // won
            five(5, 11, "1102", t),                     // lost (standard since 2025-04-08)
            five(6, 11, "1102", t),                     // guaranteed
            five(7, 11, "1102", "2023-05-01 00:00:00"), // won: not standard back then
        ];
        let stats = compute(game, &items);
        let s = stat(&stats, 11);
        let outcomes: Vec<_> = s.fives.iter().map(|f| f.outcome.unwrap()).collect();
        assert_eq!(
            outcomes,
            [
                Outcome::Lost,
                Outcome::Guaranteed,
                Outcome::Won,
                Outcome::Lost,
                Outcome::Guaranteed,
                Outcome::Won
            ]
        );
        assert_eq!((s.won, s.lost, s.guaranteed), (2, 2, 2));
        assert_eq!(s.win_rate, Some(0.5));
        // Banner 1 (standard) has no 50-50 at all.
        let std = stat(&stats, 1);
        assert!(!std.has_5050);
        assert_eq!(std.win_rate, None);
    }

    #[test]
    fn period_edges_are_inclusive() {
        let game = game_by_key("hk4e").unwrap();
        // Keqing (10000042) was off the character banner until 2021-02-17 17:59:59, rate-up for
        // the 2021-02-17 banner, standard again from 2021-03-02 16:00:00. Genshin sends no
        // item id, so names decide.
        let mk = |id, name: &str, time: &str| {
            let mut i = five(id, 301, "", time);
            i.name = name.into();
            i
        };
        let items = vec![
            mk(1, "Keqing", "2021-02-17 17:59:59"),
            mk(2, "Keqing", "2021-02-17 18:00:00"),
            mk(3, "Keqing", "2021-03-02 15:59:59"),
            mk(4, "keqing", "2021-03-02 16:00:00"),
            mk(5, "Furina", "2024-01-01 00:00:00"),
        ];
        let stats = compute(game, &items);
        let s = stat(&stats, 301);
        let outs: Vec<_> = s.fives.iter().map(|f| f.outcome.unwrap()).collect();
        // 1 lost -> 2 guaranteed -> 3 won -> 4 lost -> 5 guaranteed
        assert_eq!(
            outs,
            [
                Outcome::Lost,
                Outcome::Guaranteed,
                Outcome::Won,
                Outcome::Lost,
                Outcome::Guaranteed
            ]
        );
    }

    #[test]
    fn genshin_400_counts_in_the_301_group() {
        let game = game_by_key("hk4e").unwrap();
        let items = vec![
            item(1, 301, 3),
            item(2, 400, 3),
            item(3, 400, 5),
            item(4, 301, 3),
        ];
        let stats = compute(game, &items);
        let s = stat(&stats, 301);
        assert_eq!(s.total, 4);
        assert_eq!(s.pity5, 1);
        assert_eq!(s.fives[0].pulls, 3);
        assert!(stats.iter().all(|s| s.group != 400));
    }

    #[test]
    fn weapon_banner_without_table_reports_no_50_50() {
        let game = game_by_key("hk4e").unwrap();
        let items = vec![item(1, 302, 5), item(2, 302, 3)];
        let stats = compute(game, &items);
        let s = stat(&stats, 302);
        assert!(!s.has_5050);
        assert_eq!(s.fives[0].outcome, None);
        assert_eq!((s.won, s.lost, s.guaranteed), (0, 0, 0));
    }

    #[test]
    fn unsorted_input_is_ordered_by_numeric_id() {
        let game = game_by_key("hkrpg").unwrap();
        // As text "100" < "9".
        let items = vec![item(100, 1, 5), item(9, 1, 3), item(10, 1, 3)];
        let stats = compute(game, &items);
        let s = stat(&stats, 1);
        assert_eq!(s.fives[0].pulls, 3);
        assert_eq!(s.pity5, 0);
    }
}
