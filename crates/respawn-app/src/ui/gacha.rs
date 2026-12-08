//! Gacha page: game tabs, sync status, one card per banner and the history table.

use std::ops::Range;

use gpui_kit::component::input::Input;
use gpui_kit::prelude::*;
use gpui_kit::*;
use respawn_core::gacha::locate::InstallSource;
use respawn_core::gacha::{
    BannerStats, GachaGame, GachaGameStatus, GachaSyncState, Outcome, game_by_key,
};

use super::widgets::{Segment, card, icon, mono, overline, pill_button, segmented};
use crate::app::{RespawnApp, now_secs};
use crate::gacha::{
    GachaData, HistRow, RankFilter, ago_parts, main_group, rank_label, visible_stats,
};
use crate::theme;

const GAP: f32 = 16.;
const CARD_MIN_W: f32 = 300.;
const TABLE_BODY_H: f32 = 400.;
const ROW_H: f32 = 36.;
const COL_TIME: f32 = 160.;
const COL_KIND: f32 = 110.;
const COL_RANK: f32 = 52.;
const COL_BANNER: f32 = 190.;
const COL_PITY: f32 = 56.;

fn rank_color(game: &GachaGame, rank: u8) -> u32 {
    if rank == game.top_rank {
        theme::RANK_TOP
    } else if rank == game.mid_rank {
        theme::RANK_MID
    } else {
        theme::TEXT_2
    }
}

fn percent(v: Option<f64>) -> String {
    v.map_or_else(|| "\u{2014}".into(), |v| format!("{:.0}%", v * 100.))
}

impl RespawnApp {
    fn banner_name(&self, game: &GachaGame, group: u32) -> String {
        game.banner(group)
            .map_or_else(|| group.to_string(), |b| self.tr(b.name_key))
    }

    /// "3 days ago", "just now" ...
    fn ago_text(&self, secs: u64) -> String {
        let (key, n) = ago_parts(secs);
        self.trf(key, &[("n", &n.to_string())])
    }

    fn accent_button(
        &self,
        id: &'static str,
        glyph: &str,
        label: &str,
        enabled: bool,
    ) -> Stateful<Div> {
        div()
            .id(id)
            .h(px(36.))
            .px(px(16.))
            .flex()
            .flex_none()
            .flex_row()
            .items_center()
            .justify_center()
            .gap(px(8.))
            .rounded(px(10.))
            .bg(theme::color(theme::ACCENT))
            .text_size(px(13.))
            .font_weight(FontWeight::SEMIBOLD)
            .text_color(theme::color(theme::BG))
            .when(enabled, |d| {
                d.cursor_pointer()
                    .hover(|s| s.bg(theme::color(theme::ACCENT_HOVER)))
            })
            .when(!enabled, |d| d.opacity(0.45))
            .child(icon(glyph, 15., theme::color(theme::BG)))
            .child(label.to_string())
    }

    /// Status line under the sync button: text, colour, and whether it is "live".
    fn gacha_status_line(
        &self,
        game: &GachaGame,
        status: Option<&GachaGameStatus>,
    ) -> (String, u32, bool) {
        let state = status.map_or(&GachaSyncState::Idle, |s| &s.state);
        match state {
            GachaSyncState::Idle => {
                let synced = status.is_some_and(|s| s.last_ok.is_some());
                if let Some(err) = status.and_then(|s| s.last_error.as_deref()) {
                    (
                        self.trf("gacha.st.failed", &[("err", &short(err))]),
                        theme::DANGER,
                        false,
                    )
                } else if synced {
                    (self.tr("gacha.st.ok"), theme::TEXT_2, false)
                } else {
                    (self.tr("gacha.st.never"), theme::TEXT_3, false)
                }
            }
            GachaSyncState::NoInstall => (self.tr("gacha.st.no_install"), theme::WARN, false),
            GachaSyncState::BadDir => (self.tr("gacha.st.bad_dir"), theme::WARN, false),
            GachaSyncState::NoUrl => (self.tr("gacha.st.no_url"), theme::WARN, false),
            GachaSyncState::Running { code, page } => {
                let text = if *code == 0 {
                    self.tr("gacha.st.running")
                } else {
                    self.trf(
                        "gacha.st.running_page",
                        &[
                            ("banner", &self.banner_name(game, *code)),
                            ("page", &page.to_string()),
                        ],
                    )
                };
                (text, theme::LIVE, true)
            }
            GachaSyncState::Done { added } => (
                self.trf("gacha.st.done", &[("n", &added.to_string())]),
                theme::LIVE,
                false,
            ),
            GachaSyncState::KeyExpired => (self.tr("gacha.st.expired"), theme::WARN, false),
            GachaSyncState::NoRecords => (self.tr("gacha.st.no_records"), theme::TEXT_2, false),
            GachaSyncState::Failed(e) => (
                self.trf("gacha.st.failed", &[("err", &short(e))]),
                theme::DANGER,
                false,
            ),
        }
    }

    fn source_label(&self, source: Option<InstallSource>) -> Option<String> {
        let key = match source? {
            InstallSource::User => "gacha.src.user",
            InstallSource::Library => "gacha.src.library",
            InstallSource::Registry => "gacha.src.registry",
            InstallSource::PlayerLog => "gacha.src.log",
        };
        Some(self.tr(key))
    }

    fn gacha_tabs(&self, cx: &mut Context<Self>) -> Div {
        let tabs = self.gacha.tabs();
        let games = segmented(
            "gacha-game",
            tabs.iter()
                .map(|g| {
                    let key = g.key;
                    Segment {
                        label: g.name.into(),
                        selected: self.gacha.game == Some(key),
                        on_click: Box::new(cx.listener(move |this, _, _, cx| {
                            this.gacha.select_game(key, &this.gacha_store);
                            cx.notify();
                        })),
                    }
                })
                .collect(),
            36.,
            false,
        );
        let accounts = self.gacha.accounts();
        let uids = (accounts.len() > 1).then(|| {
            segmented(
                "gacha-uid",
                accounts
                    .iter()
                    .map(|uid| {
                        let pick = uid.clone();
                        Segment {
                            label: uid.clone().into(),
                            selected: self.gacha.uid.as_deref() == Some(uid.as_str()),
                            on_click: Box::new(cx.listener(move |this, _, _, cx| {
                                this.gacha.select_uid(pick.clone(), &this.gacha_store);
                                cx.notify();
                            })),
                        }
                    })
                    .collect(),
                36.,
                false,
            )
        });
        div()
            .flex()
            .flex_row()
            .flex_wrap()
            .items_center()
            .gap(px(12.))
            .child(games)
            .children(uids)
            .child(div().flex_1())
            .child(
                pill_button("gacha-export", Some("download"), &self.tr("gacha.export"))
                    .on_click(cx.listener(|this, _, _, cx| this.gacha_export(cx))),
            )
    }

    fn gacha_status_card(&self, game: &'static GachaGame, cx: &mut Context<Self>) -> Div {
        let status = self.gacha.status.get(game.key);
        let key = game.key;
        let running = status.is_some_and(|s| matches!(s.state, GachaSyncState::Running { .. }));
        let dir = status.and_then(|s| s.install_dir.as_ref());
        let label = |text: String| {
            div()
                .w(px(120.))
                .flex_none()
                .text_size(px(12.))
                .text_color(theme::color(theme::TEXT_3))
                .child(text)
        };
        let source = self.source_label(status.and_then(|s| s.install_source));
        let folder = div()
            .px(px(20.))
            .py(px(14.))
            .flex()
            .flex_row()
            .items_center()
            .gap(px(12.))
            .child(label(self.tr("gacha.folder")))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(10.))
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            .text_size(px(13.))
                            .text_color(theme::color(if dir.is_some() {
                                theme::TEXT
                            } else {
                                theme::TEXT_3
                            }))
                            .child(dir.map_or_else(
                                || self.tr("gacha.folder_none"),
                                |d| d.display().to_string(),
                            )),
                    )
                    .when_some(source.filter(|_| dir.is_some()), |d, s| {
                        d.child(
                            div()
                                .h(px(20.))
                                .px(px(8.))
                                .flex()
                                .flex_none()
                                .items_center()
                                .rounded_full()
                                .bg(theme::color(theme::SURFACE_3))
                                .text_size(px(11.))
                                .text_color(theme::color(theme::TEXT_2))
                                .child(s),
                        )
                    }),
            )
            .child(
                pill_button(
                    "gacha-change",
                    Some("folder-open"),
                    &self.tr("gacha.change"),
                )
                .on_click(cx.listener(move |this, _, _, cx| this.gacha_pick_dir(key, cx))),
            )
            .when(status.is_some_and(|s| s.user_dir.is_some()), |d| {
                d.child(
                    pill_button("gacha-auto", None, &self.tr("gacha.auto"))
                        .on_click(cx.listener(move |this, _, _, _| this.gacha_set_dir(key, None))),
                )
            });

        let last = status.and_then(|s| s.last_ok);
        let (line, color, live) = self.gacha_status_line(game, status);
        let mut sync =
            self.accent_button("gacha-sync", "refresh-cw", &self.tr("gacha.sync"), !running);
        if !running {
            sync = sync.on_click(cx.listener(move |this, _, _, _| this.gacha_sync(key)));
        }
        let sync_row = div()
            .px(px(20.))
            .py(px(14.))
            .flex()
            .flex_row()
            .items_center()
            .gap(px(12.))
            .child(label(self.tr("gacha.last_sync")))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(14.))
                    .child(
                        div()
                            .flex_none()
                            .text_size(px(13.))
                            .text_color(theme::color(theme::TEXT))
                            .child(last.map_or_else(
                                || self.tr("gacha.never"),
                                |t| self.ago_text(now_secs().saturating_sub(t)),
                            )),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(px(8.))
                            .when(live, |d| d.child(super::widgets::live_dot(8.)))
                            .child(
                                div()
                                    .min_w_0()
                                    .text_size(px(12.))
                                    .text_color(theme::color(color))
                                    .child(line),
                            ),
                    ),
            )
            .child(sync);
        card().child(folder).child(self.hairline()).child(sync_row)
    }

    fn reminder_banner(&self, game: &GachaGame) -> Div {
        div()
            .px(px(16.))
            .py(px(12.))
            .flex()
            .flex_row()
            .items_center()
            .gap(px(12.))
            .rounded(px(10.))
            .bg(theme::color(theme::WARN).opacity(0.13))
            .child(icon("triangle-alert", 18., theme::color(theme::WARN)))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .text_size(px(13.))
                    .text_color(theme::color(theme::TEXT))
                    .child(self.trf("gacha.reminder", &[("game", game.name)])),
            )
    }

    fn pity_bar(&self, s: &BannerStats) -> Div {
        let hard = s.hard_pity_5.max(1) as f32;
        let fill = (s.pity5 as f32 / hard).clamp(0., 1.);
        let soft_from = (s.soft_pity_5.saturating_sub(1) as f32 / hard).clamp(0., 1.);
        div()
            .relative()
            .w_full()
            .h(px(8.))
            .rounded_full()
            .overflow_hidden()
            .bg(theme::color(theme::SURFACE_3))
            .child(
                div()
                    .absolute()
                    .top_0()
                    .h_full()
                    .left(relative(soft_from))
                    .right_0()
                    .bg(theme::color(theme::ACCENT).opacity(0.28)),
            )
            .child(
                div()
                    .absolute()
                    .top_0()
                    .left_0()
                    .h_full()
                    .w(relative(fill))
                    .rounded_full()
                    .bg(theme::color(theme::ACCENT)),
            )
    }

    fn stat_cell(&self, value: String, label: String) -> Div {
        div()
            .flex_1()
            .min_w_0()
            .flex()
            .flex_col()
            .gap(px(2.))
            .child(mono(value, 16., theme::TEXT))
            .child(
                div()
                    .truncate()
                    .text_size(px(11.))
                    .text_color(theme::color(theme::TEXT_3))
                    .child(label),
            )
    }

    fn banner_card(&self, game: &'static GachaGame, s: &BannerStats, width: f32) -> Div {
        let top = rank_label(game, game.top_rank);
        let mid = rank_label(game, game.mid_rank);
        let name = game
            .banners
            .iter()
            .find(|b| b.pity_group == s.group)
            .map_or_else(|| s.group.to_string(), |b| self.tr(b.name_key));
        let mut cells = vec![
            self.stat_cell(
                s.five.to_string(),
                format!("{top} {}", self.tr("gacha.count")),
            ),
            self.stat_cell(
                s.four.to_string(),
                format!("{mid} {}", self.tr("gacha.count")),
            ),
            self.stat_cell(
                s.avg_pulls_5
                    .map_or_else(|| "\u{2014}".into(), |v| format!("{v:.1}")),
                self.trf("gacha.avg", &[("rank", &top)]),
            ),
        ];
        if s.has_5050 {
            cells.push(self.stat_cell(percent(s.win_rate), self.tr("gacha.win_rate")));
        }
        let recent: Vec<_> = s.fives.iter().rev().take(6).collect();
        let pills = recent.iter().map(|f| {
            let color = match f.outcome {
                Some(Outcome::Won) => theme::LIVE,
                Some(Outcome::Lost) => theme::DANGER,
                Some(Outcome::Guaranteed) => theme::TEXT_2,
                None => theme::TEXT,
            };
            div()
                .h(px(24.))
                .pl(px(10.))
                .pr(px(8.))
                .flex()
                .flex_none()
                .flex_row()
                .items_center()
                .gap(px(6.))
                .rounded_full()
                .bg(theme::color(color).opacity(0.14))
                .child(
                    div()
                        .max_w(px(width - 90.))
                        .truncate()
                        .text_size(px(12.))
                        .text_color(theme::color(color))
                        .child(f.name.clone()),
                )
                .child(mono(f.pulls.to_string(), 12., color))
        });
        card()
            .w(px(width))
            .flex_none()
            .p(px(20.))
            .gap(px(14.))
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .gap(px(8.))
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            .text_size(px(14.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(theme::color(theme::TEXT))
                            .child(name),
                    )
                    .child(
                        div()
                            .flex_none()
                            .flex()
                            .flex_row()
                            .items_baseline()
                            .gap(px(4.))
                            .child(mono(s.total.to_string(), 13., theme::TEXT_2))
                            .child(
                                div()
                                    .text_size(px(11.))
                                    .text_color(theme::color(theme::TEXT_3))
                                    .child(self.tr("gacha.pulls")),
                            ),
                    ),
            )
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_end()
                    .justify_between()
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .child(overline(&self.trf("gacha.pity", &[("rank", &top)])))
                            .child(
                                div()
                                    .flex()
                                    .flex_row()
                                    .items_baseline()
                                    .gap(px(6.))
                                    .child(mono(s.pity5.to_string(), 40., theme::TEXT))
                                    .child(mono(
                                        format!("/ {}", s.hard_pity_5),
                                        14.,
                                        theme::TEXT_3,
                                    )),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .items_end()
                            .gap(px(2.))
                            .child(overline(&self.trf("gacha.pity", &[("rank", &mid)])))
                            .child(mono(s.pity4.to_string(), 18., theme::TEXT_2)),
                    ),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(6.))
                    .child(self.pity_bar(s))
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .justify_end()
                            .text_size(px(11.))
                            .text_color(theme::color(theme::TEXT_3))
                            .child(self.trf(
                                "gacha.soft_hard",
                                &[
                                    ("soft", &s.soft_pity_5.to_string()),
                                    ("hard", &s.hard_pity_5.to_string()),
                                ],
                            )),
                    ),
            )
            .child(div().flex().flex_row().gap(px(10.)).children(cells))
            .when(s.has_5050, |d| {
                d.child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap(px(10.))
                        .child(
                            div()
                                .text_size(px(11.))
                                .text_color(theme::color(theme::TEXT_3))
                                .child(self.tr("gacha.5050")),
                        )
                        .child(mono(format!("W {}", s.won), 12., theme::LIVE))
                        .child(mono(format!("L {}", s.lost), 12., theme::DANGER))
                        .child(mono(format!("G {}", s.guaranteed), 12., theme::TEXT_2)),
                )
            })
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(8.))
                    .child(overline(&self.trf("gacha.recent", &[("rank", &top)])))
                    .child(if recent.is_empty() {
                        div()
                            .text_size(px(12.))
                            .text_color(theme::color(theme::TEXT_3))
                            .child(self.trf("gacha.none_yet", &[("rank", &top)]))
                    } else {
                        div()
                            .flex()
                            .flex_row()
                            .flex_wrap()
                            .gap(px(6.))
                            .children(pills)
                    }),
            )
    }

    fn filter_chip(
        &self,
        id: (&'static str, usize),
        label: String,
        selected: bool,
    ) -> Stateful<Div> {
        div()
            .id(id)
            .h(px(32.))
            .px(px(14.))
            .flex()
            .flex_none()
            .items_center()
            .rounded_full()
            .cursor_pointer()
            .text_size(px(13.))
            .font_weight(FontWeight::MEDIUM)
            .when(selected, |d| {
                d.bg(theme::color(theme::SURFACE_3))
                    .text_color(theme::color(theme::TEXT))
            })
            .when(!selected, |d| {
                d.bg(theme::color(theme::SURFACE_2))
                    .text_color(theme::color(theme::TEXT_2))
                    .hover(|s| s.bg(theme::color(theme::SURFACE_3)))
            })
            .child(label)
    }

    fn history_filters(&self, data: &GachaData, cx: &mut Context<Self>) -> Div {
        let game = data.game;
        let mut chips = vec![
            self.filter_chip(
                ("gacha-grp", 0),
                self.tr("chip.all"),
                self.gacha.group.is_none(),
            )
            .on_click(cx.listener(|this, _, _, cx| {
                this.gacha.group = None;
                this.gacha.refilter();
                cx.notify();
            })),
        ];
        for (i, s) in data.stats.iter().enumerate().filter(|(_, s)| s.total > 0) {
            let group = s.group;
            chips.push(
                self.filter_chip(
                    ("gacha-grp", i + 1),
                    self.banner_name(game, group),
                    self.gacha.group == Some(group),
                )
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.gacha.group = Some(group);
                    this.gacha.refilter();
                    cx.notify();
                })),
            );
        }
        let low = rank_label(game, game.mid_rank.saturating_sub(1));
        let rank_seg = |label: String, f: RankFilter, cx: &mut Context<Self>| Segment {
            label: label.into(),
            selected: self.gacha.rank == f,
            on_click: Box::new(cx.listener(move |this, _, _, cx| {
                this.gacha.rank = f;
                this.gacha.refilter();
                cx.notify();
            })),
        };
        let ranks = segmented(
            "gacha-rank",
            vec![
                rank_seg(self.tr("chip.all"), RankFilter::All, cx),
                rank_seg(rank_label(game, game.top_rank), RankFilter::High, cx),
                rank_seg(rank_label(game, game.mid_rank), RankFilter::Mid, cx),
                rank_seg(low, RankFilter::Low, cx),
            ],
            32.,
            false,
        );
        let search = div()
            .w(px(240.))
            .h(px(32.))
            .flex_none()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(8.))
            .pl(px(12.))
            .pr(px(10.))
            .rounded(px(10.))
            .bg(theme::color(theme::SURFACE_2))
            .child(icon("search", 14., theme::color(theme::TEXT_3)))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .children(self.inputs.as_ref().map(|i| {
                        Input::new(&i.gacha_search)
                            .appearance(false)
                            .bordered(false)
                            .focus_bordered(false)
                            .cleanable(true)
                    })),
            );
        div()
            .flex()
            .flex_row()
            .flex_wrap()
            .items_center()
            .gap(px(8.))
            .children(chips)
            .child(div().w(px(8.)))
            .child(ranks)
            .child(div().w(px(8.)))
            .child(search)
    }

    fn hist_cell(&self, w: Option<f32>, child: impl IntoElement) -> Div {
        let d = div().min_w_0().truncate();
        match w {
            Some(w) => d.w(px(w)).flex_none(),
            None => d.flex_1(),
        }
        .child(child)
    }

    fn hist_header(&self) -> Div {
        let head = |text: String| {
            div()
                .text_size(px(11.))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(theme::color(theme::TEXT_3))
                .child(text.to_uppercase())
        };
        div()
            .h(px(ROW_H))
            .px(px(16.))
            .flex()
            .flex_none()
            .flex_row()
            .items_center()
            .gap(px(12.))
            .child(self.hist_cell(Some(COL_TIME), head(self.tr("gacha.col.time"))))
            .child(self.hist_cell(None, head(self.tr("gacha.col.name"))))
            .child(self.hist_cell(Some(COL_KIND), head(self.tr("gacha.col.type"))))
            .child(self.hist_cell(Some(COL_RANK), head(self.tr("gacha.col.rank"))))
            .child(self.hist_cell(Some(COL_BANNER), head(self.tr("gacha.col.banner"))))
            .child(
                self.hist_cell(Some(COL_PITY), head(self.tr("gacha.col.pity")))
                    .flex()
                    .justify_end(),
            )
    }

    fn hist_row(&self, pos: usize) -> AnyElement {
        let Some(data) = &self.gacha.data else {
            return div().into_any_element();
        };
        let Some(row) = self
            .gacha
            .shown
            .get(pos)
            .and_then(|&i| data.rows.get(i))
            .cloned()
        else {
            return div().into_any_element();
        };
        let HistRow {
            time,
            name,
            kind,
            rank,
            group,
            pity,
        } = row;
        let color = rank_color(data.game, rank);
        let emphasised = rank == data.game.top_rank || rank == data.game.mid_rank;
        div()
            .id(("hist", pos))
            .w_full()
            .h(px(ROW_H))
            .px(px(16.))
            .flex()
            .flex_row()
            .items_center()
            .gap(px(12.))
            .hover(|s| s.bg(theme::color(theme::SURFACE_2)))
            .child(self.hist_cell(Some(COL_TIME), mono(time, 12., theme::TEXT_3)))
            .child(
                self.hist_cell(
                    None,
                    div()
                        .text_size(px(13.))
                        .font_weight(if emphasised {
                            FontWeight::MEDIUM
                        } else {
                            FontWeight::NORMAL
                        })
                        .text_color(theme::color(if emphasised { color } else { theme::TEXT }))
                        .child(name),
                ),
            )
            .child(
                self.hist_cell(
                    Some(COL_KIND),
                    div()
                        .text_size(px(12.))
                        .text_color(theme::color(theme::TEXT_2))
                        .child(kind),
                ),
            )
            .child(self.hist_cell(
                Some(COL_RANK),
                mono(rank_label(data.game, rank), 12., color),
            ))
            .child(
                self.hist_cell(
                    Some(COL_BANNER),
                    div()
                        .text_size(px(12.))
                        .text_color(theme::color(theme::TEXT_2))
                        .child(self.banner_name(data.game, group)),
                ),
            )
            .child(
                self.hist_cell(
                    Some(COL_PITY),
                    mono(
                        pity.map_or_else(String::new, |p| p.to_string()),
                        12.,
                        if emphasised { color } else { theme::TEXT_3 },
                    ),
                )
                .flex()
                .justify_end(),
            )
            .into_any_element()
    }

    fn history_table(&self, cx: &mut Context<Self>) -> Div {
        let body = if self.gacha.shown.is_empty() {
            div()
                .h(px(TABLE_BODY_H))
                .flex()
                .items_center()
                .justify_center()
                .text_size(px(13.))
                .text_color(theme::color(theme::TEXT_3))
                .child(self.tr("gacha.no_match"))
                .into_any_element()
        } else {
            uniform_list(
                "gacha-history",
                self.gacha.shown.len(),
                cx.processor(|this, range: Range<usize>, _, _| {
                    range.map(|i| this.hist_row(i)).collect::<Vec<_>>()
                }),
            )
            .track_scroll(&self.gacha.history_scroll)
            .h(px(TABLE_BODY_H))
            .into_any_element()
        };
        card()
            .overflow_hidden()
            .child(self.hist_header())
            .child(div().h(px(1.)).bg(theme::color(theme::BORDER)))
            .child(body)
    }

    fn gacha_empty(&self, cx: &mut Context<Self>) -> Div {
        let buttons = respawn_core::gacha::GAMES.iter().enumerate().map(|(i, g)| {
            let key = g.key;
            pill_button(
                ("gacha-pick", i),
                Some("folder-open"),
                &self.trf("gacha.pick_game", &[("game", g.name)]),
            )
            .on_click(cx.listener(move |this, _, _, cx| this.gacha_pick_dir(key, cx)))
        });
        card()
            .p(px(32.))
            .gap(px(14.))
            .items_start()
            .child(icon("sparkles", 28., theme::color(theme::TEXT_3)))
            .child(
                div()
                    .text_size(px(18.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(theme::color(theme::TEXT))
                    .child(self.tr("gacha.empty_title")),
            )
            .child(
                div()
                    .max_w(px(560.))
                    .text_size(px(14.))
                    .text_color(theme::color(theme::TEXT_2))
                    .child(self.tr("gacha.empty_hint")),
            )
            .child(
                div()
                    .text_size(px(12.))
                    .text_color(theme::color(theme::TEXT_3))
                    .child(self.tr("gacha.empty_folder")),
            )
            .child(
                div()
                    .flex()
                    .flex_row()
                    .flex_wrap()
                    .gap(px(8.))
                    .children(buttons),
            )
    }

    pub(super) fn gacha_page(
        &mut self,
        content_w: f32,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let mut col = div().flex().flex_col().gap(px(20.));
        let game = self.gacha.game.and_then(game_by_key);
        match game {
            None => col = col.child(self.gacha_empty(cx)),
            Some(game) => {
                let status = self.gacha.status.get(game.key);
                col = col.child(self.gacha_tabs(cx));
                if status.is_some_and(|s| s.reminder_due) {
                    col = col.child(self.reminder_banner(game));
                }
                col = col.child(self.gacha_status_card(game, cx));
                match &self.gacha.data {
                    None => {
                        col = col.child(
                            div()
                                .px(px(4.))
                                .text_size(px(13.))
                                .text_color(theme::color(theme::TEXT_3))
                                .child(self.tr("gacha.no_data")),
                        );
                    }
                    Some(data) => {
                        let avail = (content_w - 48.).max(CARD_MIN_W);
                        let cols = (((avail + GAP) / (CARD_MIN_W + GAP)).floor() as usize).max(1);
                        let width = (avail - GAP * (cols as f32 - 1.)) / cols as f32;
                        let main = main_group(game);
                        debug_assert!(data.stats.iter().any(|s| s.group == main));
                        let cards: Vec<Div> = visible_stats(game, &data.stats)
                            .into_iter()
                            .map(|i| self.banner_card(game, &data.stats[i], width))
                            .collect();
                        let total: u32 = data.stats.iter().map(|s| s.total).sum();
                        col = col
                            .child(overline(&self.trf(
                                "gacha.overline",
                                &[
                                    ("game", game.name),
                                    ("uid", &data.uid),
                                    ("n", &total.to_string()),
                                ],
                            )))
                            .child(
                                div()
                                    .flex()
                                    .flex_row()
                                    .flex_wrap()
                                    .gap(px(GAP))
                                    .children(cards),
                            )
                            .child(overline(&self.trf(
                                "gacha.history",
                                &[("n", &self.gacha.shown.len().to_string())],
                            )))
                            .child(self.history_filters(data, cx))
                            .child(self.history_table(cx));
                    }
                }
            }
        }
        div()
            .id("gacha-page")
            .size_full()
            .overflow_y_scroll()
            .track_scroll(&self.page_scroll)
            .p(px(24.))
            .child(col)
    }
}

/// First 120 characters of an error, so one long message cannot break the row.
fn short(text: &str) -> String {
    let mut out: String = text.chars().take(120).collect();
    if text.chars().count() > 120 {
        out.push('\u{2026}');
    }
    out
}
