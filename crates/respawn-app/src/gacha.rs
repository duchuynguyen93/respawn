//! State behind the Gacha page: which game / account is open, its statistics and the history
//! table rows. Pure data (no GPUI); the page itself is in `ui/gacha.rs`.

use std::collections::HashMap;

use respawn_core::gacha::stats::compute;
use respawn_core::gacha::{
    Archive, BannerStats, GAMES, GachaGame, GachaGameStatus, GachaStore, game_by_key,
};

/// Rank filter of the history table. `High` / `Mid` are the game's top and second rank
/// (5 / 4 stars, or S / A for Zenless Zone Zero), `Low` is everything below.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum RankFilter {
    All,
    High,
    Mid,
    Low,
}

/// One line of the history table.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HistRow {
    pub time: String,
    pub name: String,
    pub kind: String,
    pub rank: u8,
    /// Pity group, to look the banner name up and to filter.
    pub group: u32,
    /// Pulls since the last item of the same rank at this pull: 5-star pity on a top-rank row,
    /// 4-star pity on a second-rank row, none below.
    pub pity: Option<u32>,
}

/// Everything shown for one account.
pub struct GachaData {
    pub game: &'static GachaGame,
    pub uid: String,
    /// One per pity group, table order, including groups with no pulls.
    pub stats: Vec<BannerStats>,
    /// Newest first.
    pub rows: Vec<HistRow>,
}

/// The pity group the page shows even with no pulls: the first one with a rate-up (the
/// character banner), else the first.
pub fn main_group(game: &GachaGame) -> u32 {
    let groups = game.groups();
    groups
        .iter()
        .find(|b| b.has_5050)
        .or_else(|| groups.first())
        .map_or(0, |b| b.pity_group)
}

/// Stat cards to draw: groups with pulls, plus the main one.
pub fn visible_stats(game: &GachaGame, stats: &[BannerStats]) -> Vec<usize> {
    let main = main_group(game);
    stats
        .iter()
        .enumerate()
        .filter(|(_, s)| s.total > 0 || s.group == main)
        .map(|(i, _)| i)
        .collect()
}

/// Table rows of an archive, newest first, with the pity at each pull.
pub fn history_rows(game: &GachaGame, archive: &Archive) -> Vec<HistRow> {
    let mut items: Vec<_> = archive.items.iter().collect();
    items.sort_by_key(|i| i.id_num());
    let mut counters: HashMap<u32, (u32, u32)> = HashMap::new();
    let mut rows: Vec<HistRow> = items
        .into_iter()
        .map(|i| {
            let group = game.pity_group(i.gacha_type);
            let (c5, c4) = counters.entry(group).or_default();
            *c5 += 1;
            *c4 += 1;
            let pity = if i.rank_type == game.top_rank {
                let p = *c5;
                *c5 = 0;
                Some(p)
            } else if i.rank_type == game.mid_rank {
                let p = *c4;
                *c4 = 0;
                Some(p)
            } else {
                None
            };
            HistRow {
                time: i.time.clone(),
                name: i.name.clone(),
                kind: i.item_type.clone(),
                rank: i.rank_type,
                group,
                pity,
            }
        })
        .collect();
    rows.reverse();
    rows
}

/// Indices of the rows that pass the filters. `query` matches names, case-insensitively.
pub fn filter_rows(
    game: &GachaGame,
    rows: &[HistRow],
    group: Option<u32>,
    rank: RankFilter,
    query: &str,
) -> Vec<usize> {
    let query = query.trim().to_lowercase();
    rows.iter()
        .enumerate()
        .filter(|(_, r)| group.is_none_or(|g| r.group == g))
        .filter(|(_, r)| match rank {
            RankFilter::All => true,
            RankFilter::High => r.rank == game.top_rank,
            RankFilter::Mid => r.rank == game.mid_rank,
            RankFilter::Low => r.rank != game.top_rank && r.rank != game.mid_rank,
        })
        .filter(|(_, r)| query.is_empty() || r.name.to_lowercase().contains(&query))
        .map(|(i, _)| i)
        .collect()
}

/// "5★" for most games, "S" / "A" / "B" for Zenless Zone Zero (ranks 4 / 3 / 2).
pub fn rank_label(game: &GachaGame, rank: u8) -> String {
    if game.key == "nap" {
        match rank {
            4 => "S".into(),
            3 => "A".into(),
            2 => "B".into(),
            n => n.to_string(),
        }
    } else {
        format!("{rank}\u{2605}")
    }
}

pub struct GachaState {
    /// Key of the open game, if any game has data or a folder.
    pub game: Option<&'static str>,
    pub uid: Option<String>,
    pub status: HashMap<&'static str, GachaGameStatus>,
    /// Accounts with stored history, per game key.
    pub uids: HashMap<&'static str, Vec<String>>,
    pub data: Option<GachaData>,
    pub group: Option<u32>,
    pub rank: RankFilter,
    pub query: String,
    /// Indices into `data.rows`.
    pub shown: Vec<usize>,
    pub history_scroll: gpui_kit::UniformListScrollHandle,
}

impl GachaState {
    pub fn new() -> Self {
        GachaState {
            game: None,
            uid: None,
            status: HashMap::new(),
            uids: HashMap::new(),
            data: None,
            group: None,
            rank: RankFilter::All,
            query: String::new(),
            shown: Vec::new(),
            history_scroll: gpui_kit::UniformListScrollHandle::new(),
        }
    }

    /// Games that get a tab: the ones with stored history or a game folder.
    pub fn tabs(&self) -> Vec<&'static GachaGame> {
        GAMES
            .iter()
            .filter(|g| {
                self.uids.get(g.key).is_some_and(|u| !u.is_empty())
                    || self
                        .status
                        .get(g.key)
                        .is_some_and(|s| s.install_dir.is_some())
            })
            .collect()
    }

    pub fn accounts(&self) -> &[String] {
        self.game
            .and_then(|g| self.uids.get(g))
            .map_or(&[], Vec::as_slice)
    }

    /// Re-reads the account lists from disk and keeps the open game / account when they still
    /// exist, else picks the first game with data.
    pub fn reload(&mut self, store: &GachaStore) {
        for g in GAMES {
            self.uids.insert(g.key, store.uids(g.key));
        }
        let tabs = self.tabs();
        if !self.game.is_some_and(|k| tabs.iter().any(|g| g.key == k)) {
            self.game = tabs.first().map(|g| g.key);
            self.uid = None;
        }
        let accounts: Vec<String> = self.accounts().to_vec();
        if !self.uid.as_ref().is_some_and(|u| accounts.contains(u)) {
            self.uid = accounts.first().cloned();
        }
        self.reload_data(store);
    }

    /// Reads the archive of the open account and recomputes statistics and table.
    pub fn reload_data(&mut self, store: &GachaStore) {
        self.data = None;
        if let (Some(key), Some(uid)) = (self.game, self.uid.clone())
            && let Some(game) = game_by_key(key)
            && let Some(archive) = store.load(key, &uid)
        {
            let stats = compute(game, &archive.items);
            let rows = history_rows(game, &archive);
            self.data = Some(GachaData {
                game,
                uid,
                stats,
                rows,
            });
        }
        if let Some(data) = &self.data
            && self
                .group
                .is_some_and(|g| !data.stats.iter().any(|s| s.group == g))
        {
            self.group = None;
        }
        self.refilter();
    }

    pub fn refilter(&mut self) {
        self.shown = match &self.data {
            Some(d) => filter_rows(d.game, &d.rows, self.group, self.rank, &self.query),
            None => Vec::new(),
        };
    }

    pub fn select_game(&mut self, key: &'static str, store: &GachaStore) {
        if self.game == Some(key) {
            return;
        }
        self.game = Some(key);
        self.uid = self.uids.get(key).and_then(|u| u.first().cloned());
        self.group = None;
        self.reload_data(store);
    }

    pub fn select_uid(&mut self, uid: String, store: &GachaStore) {
        if self.uid.as_deref() == Some(uid.as_str()) {
            return;
        }
        self.uid = Some(uid);
        self.group = None;
        self.reload_data(store);
    }
}

/// i18n key and argument for "x ago" of `secs` seconds.
pub fn ago_parts(secs: u64) -> (&'static str, u64) {
    match secs {
        0..=59 => ("gacha.ago.now", 0),
        60..=3599 => ("gacha.ago.min", secs / 60),
        3600..=86_399 => ("gacha.ago.hour", secs / 3600),
        _ => ("gacha.ago.day", secs / 86_400),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use respawn_core::gacha::GachaItem;

    fn item(id: u64, gacha_type: u32, rank: u8, name: &str) -> GachaItem {
        GachaItem {
            id: id.to_string(),
            gacha_type,
            item_id: String::new(),
            name: name.into(),
            item_type: "Character".into(),
            rank_type: rank,
            time: "2026-01-01 00:00:00".into(),
            gacha_id: None,
        }
    }

    fn archive() -> Archive {
        let mut a = Archive::new("hk4e", "800000001", "en-us");
        a.items = vec![
            item(1, 301, 3, "Slingshot"),
            item(2, 301, 4, "Amber"),
            item(3, 400, 5, "Furina"),
            item(4, 301, 3, "Slingshot"),
            item(5, 200, 3, "Raven Bow"),
            item(6, 301, 4, "Barbara"),
        ];
        a
    }

    #[test]
    fn pity_counts_per_group_and_alias_shares_it() {
        let game = game_by_key("hk4e").unwrap();
        let rows = history_rows(game, &archive());
        // Newest first: ids 6, 5, 4, 3, 2, 1.
        let pity: Vec<Option<u32>> = rows.iter().map(|r| r.pity).collect();
        // Group 301 (type 400 included): id 3 is the 5-star on pull 3, id 2 the 4-star on pull
        // 2, id 6 the next 4-star, 3 pulls after id 2 (ids 3, 4, 6).
        assert_eq!(pity, [Some(3), None, None, Some(3), Some(2), None]);
        assert_eq!(rows[3].group, 301, "type 400 is the character banner");
    }

    #[test]
    fn filters_combine() {
        let game = game_by_key("hk4e").unwrap();
        let rows = history_rows(game, &archive());
        assert_eq!(filter_rows(game, &rows, None, RankFilter::All, "").len(), 6);
        assert_eq!(
            filter_rows(game, &rows, Some(301), RankFilter::Mid, "").len(),
            2
        );
        assert_eq!(
            filter_rows(game, &rows, None, RankFilter::Low, "sling").len(),
            2
        );
        assert_eq!(
            filter_rows(game, &rows, Some(200), RankFilter::High, "").len(),
            0
        );
    }

    #[test]
    fn main_group_is_the_character_banner() {
        assert_eq!(main_group(game_by_key("hk4e").unwrap()), 301);
        assert_eq!(main_group(game_by_key("hkrpg").unwrap()), 11);
        assert_eq!(main_group(game_by_key("nap").unwrap()), 2);
    }

    #[test]
    fn labels_and_ago() {
        assert_eq!(rank_label(game_by_key("nap").unwrap(), 4), "S");
        assert_eq!(rank_label(game_by_key("hk4e").unwrap(), 5), "5\u{2605}");
        assert_eq!(ago_parts(30).0, "gacha.ago.now");
        assert_eq!(ago_parts(7200), ("gacha.ago.hour", 2));
        assert_eq!(ago_parts(3 * 86_400 + 5), ("gacha.ago.day", 3));
    }
}
