//! Deterministic fake history for the mock platform (UI work and screenshots off Windows):
//! one account per game, 300-600 pulls over several banners, with rate-up wins, losses and
//! guaranteed pulls. No network. Names and ids are plausible, not authoritative.

use super::client::SplitMix;
use super::games::{GachaGame, game_by_key};
use super::stats::{format_time, parse_time};
use super::store::{Archive, GachaItem};

const BASE_TIME: &str = "2026-06-15 20:00:00";
const FIRST_ID: u64 = 1_000_000_000;

#[derive(Clone, Copy)]
struct E {
    id: &'static str,
    name: &'static str,
}

macro_rules! e {
    ($id:expr, $name:expr) => {
        E {
            id: $id,
            name: $name,
        }
    };
}

/// What a banner hands out, by rarity.
struct Pools {
    up_char: &'static [E],
    std_char: &'static [E],
    up_weapon: &'static [E],
    std_weapon: &'static [E],
    four_char: &'static [E],
    four_weapon: &'static [E],
    three: &'static [E],
    /// ZZZ Bangboo: S, A, B.
    alt: [&'static [E]; 3],
    char_type: &'static str,
    weapon_type: &'static str,
    alt_type: &'static str,
}

#[derive(Clone, Copy, PartialEq)]
enum Kind {
    Char,
    Weapon,
    Standard,
    Alt,
}

/// One pity group: the banner types it goes through in order, and how many pulls each.
struct Stream {
    kind: Kind,
    segments: &'static [(u32, usize)],
}

fn pools(game: &str) -> Pools {
    match game {
        "hk4e" => Pools {
            up_char: &[
                e!("", "Furina"),
                e!("", "Neuvillette"),
                e!("", "Navia"),
                e!("", "Arlecchino"),
                e!("", "Raiden Shogun"),
            ],
            std_char: &[
                e!("", "Jean"),
                e!("", "Diluc"),
                e!("", "Qiqi"),
                e!("", "Mona"),
                e!("", "Keqing"),
                e!("", "Tighnari"),
            ],
            up_weapon: &[
                e!("", "Staff of Homa"),
                e!("", "Mistsplitter Reforged"),
                e!("", "Splendor of Tranquil Waters"),
            ],
            std_weapon: &[
                e!("", "Skyward Blade"),
                e!("", "Amos' Bow"),
                e!("", "Aquila Favonia"),
                e!("", "Lost Prayer to the Sacred Winds"),
            ],
            four_char: &[
                e!("", "Bennett"),
                e!("", "Xingqiu"),
                e!("", "Xiangling"),
                e!("", "Fischl"),
                e!("", "Sucrose"),
                e!("", "Layla"),
            ],
            four_weapon: &[
                e!("", "Favonius Sword"),
                e!("", "Sacrificial Fragments"),
                e!("", "The Stringless"),
                e!("", "Favonius Codex"),
            ],
            three: &[
                e!("", "Slingshot"),
                e!("", "Raven Bow"),
                e!("", "Debate Club"),
                e!("", "Cool Steel"),
                e!("", "Harbinger of Dawn"),
                e!("", "Emerald Orb"),
            ],
            alt: [&[], &[], &[]],
            char_type: "Character",
            weapon_type: "Weapon",
            alt_type: "Weapon",
        },
        "hkrpg" => Pools {
            up_char: &[
                e!("1308", "Acheron"),
                e!("1310", "Firefly"),
                e!("1212", "Jingliu"),
                e!("1220", "Feixiao"),
                e!("1407", "Castorice"),
            ],
            std_char: &[
                e!("1003", "Himeko"),
                e!("1004", "Welt"),
                e!("1101", "Bronya"),
                e!("1104", "Gepard"),
                e!("1107", "Clara"),
                e!("1209", "Yanqing"),
                e!("1211", "Bailu"),
            ],
            up_weapon: &[
                e!("23025", "Along the Passing Shore"),
                e!("23037", "Flowing Nightglow"),
                e!("23042", "Dream's Montage"),
            ],
            std_weapon: &[
                e!("23000", "Night on the Milky Way"),
                e!("23002", "Something Irreplaceable"),
                e!("23003", "But the Battle Isn't Over"),
                e!("23004", "In the Name of the World"),
                e!("23005", "Moment of Victory"),
                e!("23012", "Sleep Like the Dead"),
                e!("23013", "Time Waits for No One"),
            ],
            four_char: &[
                e!("1001", "March 7th"),
                e!("1002", "Dan Heng"),
                e!("1109", "Hook"),
                e!("1105", "Natasha"),
                e!("1103", "Serval"),
                e!("1013", "Herta"),
            ],
            four_weapon: &[
                e!("21001", "Void"),
                e!("21010", "Defense"),
                e!("21020", "Subscribe for More!"),
                e!("21030", "Post-Op Conversation"),
            ],
            three: &[
                e!("20000", "Arrows"),
                e!("20001", "Cornucopia"),
                e!("20003", "Collapsing Sky"),
                e!("20004", "Amber"),
                e!("20005", "Void"),
                e!("20010", "Mediation"),
            ],
            alt: [&[], &[], &[]],
            char_type: "Character",
            weapon_type: "Light Cone",
            alt_type: "Light Cone",
        },
        _ => Pools {
            up_char: &[
                e!("1191", "Ellen"),
                e!("1131", "Zhu Yuan"),
                e!("1251", "Jane Doe"),
                e!("1261", "Miyabi"),
                e!("1371", "Yixuan"),
            ],
            std_char: &[
                e!("1021", "Nekomata"),
                e!("1041", "Soldier 11"),
                e!("1101", "Koleda"),
                e!("1141", "Lycaon"),
                e!("1181", "Grace"),
                e!("1211", "Rina"),
            ],
            up_weapon: &[
                e!("14109", "Deep Sea Visitor"),
                e!("14120", "Cinder Cobalt"),
                e!("14125", "Tusks of Fury"),
            ],
            std_weapon: &[
                e!("14102", "Steel Cushion"),
                e!("14104", "The Brimstone"),
                e!("14110", "Hellfire Gears"),
                e!("14114", "The Restrained"),
                e!("14118", "Fusion Compiler"),
                e!("14121", "Weeping Cradle"),
            ],
            four_char: &[
                e!("1011", "Anby"),
                e!("1061", "Corin"),
                e!("1081", "Billy"),
                e!("1091", "Nicole"),
                e!("1111", "Anton"),
            ],
            four_weapon: &[
                e!("14001", "Demara Battery Mark II"),
                e!("14002", "Street Superstar"),
                e!("14003", "Starlight Engine"),
                e!("14004", "Bashful Demon"),
            ],
            three: &[
                e!("13001", "Precious Fossilized Core"),
                e!("13002", "Hormone Punk"),
                e!("13003", "Spring Embrace"),
                e!("13004", "The Vault"),
            ],
            alt: [
                &[e!("53001", "Paperboy"), e!("53002", "Sumo Bangboo")],
                &[
                    e!("54001", "Butler"),
                    e!("54002", "Plugboo"),
                    e!("54003", "Bangboo Cat"),
                ],
                &[
                    e!("55001", "Carrier"),
                    e!("55002", "Safety"),
                    e!("55003", "Pinboo"),
                ],
            ],
            char_type: "Agents",
            weapon_type: "W-Engines",
            alt_type: "Bangboo",
        },
    }
}

fn streams(game: &str) -> Vec<Stream> {
    use Kind::*;
    match game {
        "hk4e" => vec![
            Stream {
                kind: Standard,
                segments: &[(100, 12)],
            },
            Stream {
                kind: Standard,
                segments: &[(200, 70)],
            },
            Stream {
                kind: Char,
                segments: &[(301, 120), (400, 52)],
            },
            Stream {
                kind: Weapon,
                segments: &[(302, 90)],
            },
            Stream {
                kind: Standard,
                segments: &[(500, 40)],
            },
        ],
        "hkrpg" => vec![
            Stream {
                kind: Standard,
                segments: &[(1, 60)],
            },
            Stream {
                kind: Standard,
                segments: &[(2, 30)],
            },
            Stream {
                kind: Char,
                segments: &[(11, 190)],
            },
            Stream {
                kind: Weapon,
                segments: &[(12, 110)],
            },
            Stream {
                kind: Char,
                segments: &[(21, 40)],
            },
            Stream {
                kind: Weapon,
                segments: &[(22, 20)],
            },
        ],
        _ => vec![
            Stream {
                kind: Standard,
                segments: &[(1, 70)],
            },
            Stream {
                kind: Char,
                segments: &[(2, 160), (102, 40)],
            },
            Stream {
                kind: Weapon,
                segments: &[(3, 100), (103, 20)],
            },
            Stream {
                kind: Alt,
                segments: &[(5, 30)],
            },
        ],
    }
}

fn pick(rng: &mut SplitMix, list: &[E]) -> E {
    list[(rng.next_u64() % list.len() as u64) as usize]
}

fn roll(rng: &mut SplitMix, per_mille_hundred: u64) -> bool {
    // `per_mille_hundred` is in units of 0.01 %.
    rng.next_u64() % 10_000 < per_mille_hundred
}

fn make_stream(
    game: &GachaGame,
    stream: &Stream,
    pools: &Pools,
    rng: &mut SplitMix,
    seq: &mut u64,
    out: &mut Vec<GachaItem>,
) {
    let group_code = stream.segments[0].0;
    let banner = game.banner(group_code).expect("mock banner in table");
    let (hard, soft) = (banner.hard_pity_5, banner.soft_pity_5);
    let rate_up = banner.has_5050;
    let (top, mid, low) = (game.top_rank, game.mid_rank, game.mid_rank - 1);
    let mut t = parse_time(BASE_TIME).unwrap_or(0) + (group_code as i64 % 7) * 3600;
    let (mut pity5, mut pity4) = (0u32, 0u32);
    let mut fives = 0usize;
    let mut batch_left = 0;
    for &(gacha_type, count) in stream.segments {
        for _ in 0..count {
            if batch_left == 0 {
                // A new session: a few hours to two days later, ten pulls or one.
                t += 6 * 3600 + (rng.next_u64() % (42 * 3600)) as i64;
                batch_left = if rng.next_u64().is_multiple_of(3) {
                    1
                } else {
                    10
                };
            }
            batch_left -= 1;
            t += 1;
            pity5 += 1;
            pity4 += 1;
            let p = pity5;
            let top_rate = if p >= hard {
                10_000
            } else if p >= soft {
                200 + 600 * u64::from(p - soft + 1)
            } else {
                200
            };
            let (rank, entry, kind_text) = if roll(rng, top_rate) {
                pity5 = 0;
                fives += 1;
                let (up, std, ty) = match stream.kind {
                    Kind::Char => (pools.up_char, pools.std_char, pools.char_type),
                    Kind::Weapon => (pools.up_weapon, pools.std_weapon, pools.weapon_type),
                    Kind::Alt => (pools.alt[0], pools.alt[0], pools.alt_type),
                    Kind::Standard => (pools.std_char, pools.std_char, pools.char_type),
                };
                let entry = if stream.kind == Kind::Standard {
                    // Standard banners hand out characters and weapons alike.
                    if fives.is_multiple_of(2) {
                        pick(rng, pools.std_char)
                    } else {
                        pick(rng, pools.std_weapon)
                    }
                } else if rate_up {
                    // A fixed script (win, loss, guaranteed) so every kind shows up in short
                    // histories; a loss is followed by the guaranteed rate-up, as in the game.
                    let lose = fives % 3 == 2;
                    if lose {
                        pick(rng, std)
                    } else {
                        up[(fives - 1) % up.len()]
                    }
                } else {
                    pick(rng, std)
                };
                let ty = if stream.kind == Kind::Standard && !fives.is_multiple_of(2) {
                    pools.weapon_type
                } else {
                    ty
                };
                (top, entry, ty)
            } else if pity4 >= 10 || roll(rng, 510) {
                pity4 = 0;
                match stream.kind {
                    Kind::Alt => (mid, pick(rng, pools.alt[1]), pools.alt_type),
                    _ if rng.next_u64().is_multiple_of(2) => {
                        (mid, pick(rng, pools.four_char), pools.char_type)
                    }
                    _ => (mid, pick(rng, pools.four_weapon), pools.weapon_type),
                }
            } else {
                match stream.kind {
                    Kind::Alt => (low, pick(rng, pools.alt[2]), pools.alt_type),
                    _ => (low, pick(rng, pools.three), pools.weapon_type),
                }
            };
            *seq += 1;
            out.push(GachaItem {
                id: ((t as u64) * 1_000_000_000 + FIRST_ID + *seq).to_string(),
                gacha_type,
                item_id: entry.id.to_string(),
                name: entry.name.to_string(),
                item_type: kind_text.to_string(),
                rank_type: rank,
                time: format_time(t),
                gacha_id: (game.key == "hkrpg").then(|| match gacha_type {
                    11 => "2001".to_string(),
                    12 => "3001".to_string(),
                    _ => "1001".to_string(),
                }),
            });
        }
    }
}

/// The fake account of one game, or `None` for an unknown key.
pub fn mock_archive(game_key: &str) -> Option<Archive> {
    let game = game_by_key(game_key)?;
    let (uid, seed) = match game.key {
        "hk4e" => ("812345678", 0x5eed_0001),
        "hkrpg" => ("712345678", 0x5eed_0002),
        _ => ("1500012345", 0x5eed_0003),
    };
    let pools = pools(game.key);
    let mut rng = SplitMix::seeded(seed);
    let mut seq = 0;
    let mut items = Vec::new();
    for stream in streams(game.key) {
        make_stream(game, &stream, &pools, &mut rng, &mut seq, &mut items);
    }
    let mut archive = Archive::new(game.key, uid, "en-us");
    archive.merge(items);
    Some(archive)
}

/// One fake account for each game, in table order.
pub fn mock_archives() -> Vec<Archive> {
    super::games::GAMES
        .iter()
        .filter_map(|g| mock_archive(g.key))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::super::games::GAMES;
    use super::super::stats::{Outcome, compute};
    use super::*;

    #[test]
    fn deterministic_and_between_300_and_600_pulls() {
        assert_eq!(mock_archives(), mock_archives());
        for a in mock_archives() {
            assert!(
                (300..=600).contains(&a.items.len()),
                "{}: {}",
                a.game,
                a.items.len()
            );
            assert!(super::super::store::valid_uid(&a.uid));
        }
        assert!(mock_archive("nope").is_none());
    }

    #[test]
    fn data_is_well_formed() {
        for a in mock_archives() {
            let game = game_by_key(&a.game).unwrap();
            let mut last = 0;
            for i in &a.items {
                assert!(i.id_num() > last, "ids ascend and are unique");
                last = i.id_num();
                assert!(parse_time(&i.time).is_some(), "{}", i.time);
                assert!(
                    game.banner(game.query_code(i.gacha_type)).is_some(),
                    "type {}",
                    i.gacha_type
                );
                assert!((game.mid_rank - 1..=game.top_rank).contains(&i.rank_type));
                assert!(!i.name.is_empty());
            }
            // Every banner of the game has pulls.
            for b in game.banners {
                assert!(
                    a.items.iter().any(|i| i.gacha_type == b.code),
                    "{} banner {}",
                    a.game,
                    b.code
                );
            }
        }
    }

    #[test]
    fn stats_show_every_kind_of_5050_result_and_pity_is_sane() {
        let mut outcomes = std::collections::HashSet::new();
        for a in mock_archives() {
            let game = game_by_key(&a.game).unwrap();
            for s in compute(game, &a.items) {
                assert!(s.pity5 < s.hard_pity_5.max(1) + 1);
                assert!(s.fives.iter().all(|f| f.pulls <= s.hard_pity_5));
                for f in &s.fives {
                    if let Some(o) = f.outcome {
                        outcomes.insert((a.game.clone(), o as u8));
                    }
                }
            }
        }
        // Each game shows wins, losses and guaranteed pulls on at least one banner.
        for g in GAMES {
            for o in [Outcome::Won, Outcome::Lost, Outcome::Guaranteed] {
                assert!(
                    outcomes.contains(&(g.key.to_string(), o as u8)),
                    "{} {o:?}",
                    g.key
                );
            }
        }
    }

    #[test]
    fn mock_five_stars_agree_with_the_off_banner_table() {
        // Generator "loses" by picking a standard character; the stats must call it a loss.
        let a = mock_archive("hkrpg").unwrap();
        let game = game_by_key("hkrpg").unwrap();
        let stats = compute(game, &a.items);
        let s = stats.iter().find(|s| s.group == 11).unwrap();
        for f in &s.fives {
            let std_ids = ["1003", "1004", "1101", "1104", "1107", "1209", "1211"];
            let is_std = std_ids.contains(&f.item_id.as_str());
            match f.outcome.unwrap() {
                Outcome::Lost => assert!(is_std),
                Outcome::Won => assert!(!is_std),
                Outcome::Guaranteed => {}
            }
        }
    }
}
