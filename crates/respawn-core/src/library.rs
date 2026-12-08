use std::collections::HashMap;

use serde::{Deserialize, Serialize};

use crate::model::{Game, GameId, GameMeta, Source};
use crate::playtime::PlayStats;
use crate::scan::ScanOutcome;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Sort {
    #[default]
    Recent,
    Title,
    Playtime,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Filter {
    pub source: Option<Source>,
    pub favorites_only: bool,
    /// Free text; matched without case or Vietnamese diacritics.
    pub query: String,
    pub show_hidden: bool,
}

#[derive(Clone, Debug, Default)]
pub struct Library {
    games: Vec<Game>,
    meta: HashMap<GameId, GameMeta>,
}

/// Lowercase and strip diacritics (Vietnamese plus the common Latin ones).
pub fn fold(s: &str) -> String {
    const GROUPS: &[(&str, char)] = &[
        ("àáạảãâầấậẩẫăằắặẳẵäå", 'a'),
        ("èéẹẻẽêềếệểễë", 'e'),
        ("ìíịỉĩï", 'i'),
        ("òóọỏõôồốộổỗơờớợởỡö", 'o'),
        ("ùúụủũưừứựửữü", 'u'),
        ("ỳýỵỷỹ", 'y'),
        ("đ", 'd'),
        ("ñ", 'n'),
        ("ç", 'c'),
    ];
    s.chars()
        .flat_map(char::to_lowercase)
        .filter(|c| !('\u{300}'..='\u{36f}').contains(c))
        .map(|c| {
            GROUPS
                .iter()
                .find(|(g, _)| g.contains(c))
                .map_or(c, |(_, r)| *r)
        })
        .collect()
}

impl Library {
    pub fn new() -> Self {
        Self::default()
    }

    /// Replaces the games with the union of the scans then `manual`, dropping duplicate ids
    /// (the later entry wins, keeping the first position). Metadata is kept.
    pub fn merge(&mut self, scans: Vec<ScanOutcome>, manual: Vec<Game>) {
        let mut games: Vec<Game> = Vec::new();
        let mut index: HashMap<GameId, usize> = HashMap::new();
        for g in scans.into_iter().flat_map(|s| s.games).chain(manual) {
            match index.get(&g.id) {
                Some(&i) => games[i] = g,
                None => {
                    index.insert(g.id.clone(), games.len());
                    games.push(g);
                }
            }
        }
        self.games = games;
    }

    pub fn games(&self) -> &[Game] {
        &self.games
    }

    pub fn get(&self, id: &GameId) -> Option<&Game> {
        self.games.iter().find(|g| &g.id == id)
    }

    pub fn set_meta_map(&mut self, meta: HashMap<GameId, GameMeta>) {
        self.meta = meta;
    }

    pub fn meta_map(&self) -> &HashMap<GameId, GameMeta> {
        &self.meta
    }

    pub fn meta(&self, id: &GameId) -> GameMeta {
        self.meta.get(id).cloned().unwrap_or_default()
    }

    pub fn meta_mut(&mut self, id: &GameId) -> &mut GameMeta {
        self.meta.entry(id.clone()).or_default()
    }

    pub fn display_title<'a>(&'a self, game: &'a Game) -> &'a str {
        self.meta
            .get(&game.id)
            .and_then(|m| m.custom_title.as_deref())
            .filter(|t| !t.trim().is_empty())
            .unwrap_or(&game.title)
    }

    fn is_hidden(&self, g: &Game) -> bool {
        self.meta.get(&g.id).is_some_and(|m| m.hidden)
    }

    fn is_favorite(&self, g: &Game) -> bool {
        self.meta.get(&g.id).is_some_and(|m| m.favorite)
    }

    /// Games per source among the non-hidden ones, for the filter chips; `None` counts all.
    pub fn count(&self, source: Option<Source>) -> usize {
        self.games
            .iter()
            .filter(|g| !self.is_hidden(g) && source.is_none_or(|s| g.source == s))
            .count()
    }

    pub fn favorites_count(&self) -> usize {
        self.games
            .iter()
            .filter(|g| !self.is_hidden(g) && self.is_favorite(g))
            .count()
    }

    pub fn visible(&self, filter: &Filter, sort: Sort, stats: &PlayStats) -> Vec<&Game> {
        let tokens: Vec<String> = fold(&filter.query)
            .split_whitespace()
            .map(str::to_string)
            .collect();
        let mut out: Vec<&Game> = self
            .games
            .iter()
            .filter(|g| filter.show_hidden || !self.is_hidden(g))
            .filter(|g| filter.source.is_none_or(|s| g.source == s))
            .filter(|g| !filter.favorites_only || self.is_favorite(g))
            .filter(|g| {
                let hay = format!("{} {}", fold(self.display_title(g)), fold(&g.title));
                tokens.iter().all(|t| hay.contains(t.as_str()))
            })
            .collect();
        let key = |g: &Game| (fold(self.display_title(g)), g.id.clone());
        match sort {
            Sort::Title => out.sort_by_key(|g| key(g)),
            Sort::Playtime => out.sort_by(|a, b| {
                stats
                    .total(&b.id)
                    .cmp(&stats.total(&a.id))
                    .then_with(|| key(a).cmp(&key(b)))
            }),
            Sort::Recent => out.sort_by(|a, b| {
                // Never-played sort after played ones, by title.
                stats
                    .last_played(&b.id)
                    .cmp(&stats.last_played(&a.id))
                    .then_with(|| key(a).cmp(&key(b)))
            }),
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{Cover, Launch};
    use crate::playtime::Session;

    fn game(src: Source, key: &str, title: &str) -> Game {
        Game {
            id: GameId::new(src, key),
            source: src,
            title: title.into(),
            install_dir: None,
            exe: None,
            launch: Launch::Uri(String::new()),
            cover: Cover::default(),
            size_bytes: None,
        }
    }

    fn lib() -> Library {
        let mut l = Library::new();
        l.merge(
            vec![
                ScanOutcome {
                    games: vec![
                        game(Source::Steam, "1", "Elden Ring"),
                        game(Source::Steam, "2", "Pokémon"),
                    ],
                    warnings: vec![],
                },
                ScanOutcome {
                    games: vec![
                        game(Source::Epic, "e", "Alan Wake"),
                        game(Source::Steam, "1", "Elden Ring v2"),
                    ],
                    warnings: vec![],
                },
            ],
            vec![game(Source::Manual, "m", "Đường Tăng")],
        );
        l
    }

    fn titles(v: Vec<&Game>) -> Vec<&str> {
        v.into_iter().map(|g| g.title.as_str()).collect()
    }

    #[test]
    fn merge_later_wins() {
        let l = lib();
        assert_eq!(l.games().len(), 4);
        assert_eq!(
            l.get(&GameId("steam:1".into())).unwrap().title,
            "Elden Ring v2"
        );
    }

    #[test]
    fn fold_diacritics() {
        assert_eq!(fold("Đường TĂNG Pokémon"), "duong tang pokemon");
        assert_eq!(fold("e\u{301}"), "e");
    }

    #[test]
    fn filter_and_search() {
        let mut l = lib();
        let st = PlayStats::default();
        let f = Filter {
            query: "duong".into(),
            ..Default::default()
        };
        assert_eq!(titles(l.visible(&f, Sort::Title, &st)), ["Đường Tăng"]);
        let f = Filter {
            query: "pokemon".into(),
            ..Default::default()
        };
        assert_eq!(titles(l.visible(&f, Sort::Title, &st)), ["Pokémon"]);
        let f = Filter {
            query: "ring elden".into(),
            ..Default::default()
        };
        assert_eq!(l.visible(&f, Sort::Title, &st).len(), 1);
        let f = Filter {
            source: Some(Source::Epic),
            ..Default::default()
        };
        assert_eq!(titles(l.visible(&f, Sort::Title, &st)), ["Alan Wake"]);

        let id = GameId::new(Source::Epic, "e");
        l.meta_mut(&id).favorite = true;
        let f = Filter {
            favorites_only: true,
            ..Default::default()
        };
        assert_eq!(titles(l.visible(&f, Sort::Title, &st)), ["Alan Wake"]);
        assert_eq!(l.favorites_count(), 1);

        l.meta_mut(&id).hidden = true;
        assert_eq!(l.count(None), 3);
        assert_eq!(l.count(Some(Source::Epic)), 0);
        assert_eq!(l.visible(&Filter::default(), Sort::Title, &st).len(), 3);
        let f = Filter {
            show_hidden: true,
            ..Default::default()
        };
        assert_eq!(l.visible(&f, Sort::Title, &st).len(), 4);
    }

    #[test]
    fn custom_title_used_for_display_and_search() {
        let mut l = lib();
        let id = GameId::new(Source::Steam, "2");
        l.meta_mut(&id).custom_title = Some("Mon Poke".into());
        let g = l.get(&id).unwrap();
        assert_eq!(l.display_title(g), "Mon Poke");
        let f = Filter {
            query: "mon po".into(),
            ..Default::default()
        };
        assert_eq!(l.visible(&f, Sort::Title, &PlayStats::default()).len(), 1);
    }

    #[test]
    fn sorts() {
        let l = lib();
        let s = |g: &str, a, b| Session {
            game: GameId(g.into()),
            start: a,
            end: b,
        };
        let st = PlayStats::from_sessions(&[
            s("epic:e", 0, 100),
            s("steam:2", 200, 250),
            s("steam:2", 300, 360),
        ]);
        let f = Filter::default();
        assert_eq!(
            titles(l.visible(&f, Sort::Title, &st)),
            ["Alan Wake", "Đường Tăng", "Elden Ring v2", "Pokémon"]
        );
        // Recent: last played desc (steam:2 ended 360, epic:e 100), then unplayed by title.
        assert_eq!(
            titles(l.visible(&f, Sort::Recent, &st)),
            ["Pokémon", "Alan Wake", "Đường Tăng", "Elden Ring v2"]
        );
        // Playtime: steam:2 = 110s, epic:e = 100s.
        assert_eq!(
            titles(l.visible(&f, Sort::Playtime, &st)),
            ["Pokémon", "Alan Wake", "Đường Tăng", "Elden Ring v2"]
        );
    }
}
