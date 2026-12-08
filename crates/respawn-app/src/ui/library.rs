//! Library page: filter chips, sort control, cover grid and the detail panel.

use std::ops::Range;

use gpui_kit::prelude::*;
use gpui_kit::*;
use respawn_core::{Game, GameId, GameModeOverride, Sort, Source, format_duration};

use super::PANEL_W;
use super::widgets::{
    ClickHandler, Segment, icon, icon_button, live_dot, mono, overline, pill_button, segmented,
};
use crate::app::{RespawnApp, now_secs};
use crate::covers::{Lookup, placeholder_colors};
use crate::theme;

const GRID_PAD: f32 = 24.0;
const GRID_GAP: f32 = 16.0;
const CARD_MIN: f32 = 156.0;
/// Gap between cover and text plus the two text lines.
const CARD_TEXT_H: f32 = 8.0 + 18.0 + 16.0;

/// `(columns, card width)` for a content area `content_w` wide (DESIGN: `floor((w + 16) / 172)`).
pub fn grid_metrics(content_w: f32) -> (usize, f32) {
    let avail = (content_w - 2. * GRID_PAD).max(CARD_MIN);
    let cols = (((avail + GRID_GAP) / (CARD_MIN + GRID_GAP)).floor() as usize).max(1);
    let card = (avail - GRID_GAP * (cols - 1) as f32) / cols as f32;
    (cols, card)
}

fn source_letter(source: Source) -> &'static str {
    match source {
        Source::Steam => "S",
        Source::Epic => "E",
        Source::Gog => "G",
        Source::Ubisoft => "U",
        Source::Battlenet => "B",
        Source::Manual => "M",
    }
}

/// First letter or digit of a title, upper-cased; `?` when there is none.
fn initial(title: &str) -> String {
    title
        .chars()
        .find(|c| c.is_alphanumeric())
        .map_or_else(|| "?".to_string(), |c| c.to_uppercase().to_string())
}

/// The cover at exactly `w` x `h`: the image when it is ready, otherwise the placeholder
/// (deterministic dark gradient, large faint initial, source mark top-right). `text_size` of 0
/// leaves the placeholder without text, for the tiny rail thumbnails.
pub fn cover_fill(
    game: &Game,
    title: &str,
    lookup: Lookup,
    w: f32,
    h: f32,
    radius: f32,
    text_size: f32,
) -> AnyElement {
    if let Lookup::Ready(image) = lookup {
        return img(image)
            .w(px(w))
            .h(px(h))
            .rounded(px(radius))
            .object_fit(ObjectFit::Cover)
            .into_any_element();
    }
    let (top, bottom) = placeholder_colors(game.id.as_str(), &game.title);
    let mut d = div()
        .relative()
        .w(px(w))
        .h(px(h))
        .flex_none()
        .rounded(px(radius))
        .overflow_hidden()
        .bg(linear_gradient(
            155.,
            linear_color_stop(top, 0.),
            linear_color_stop(bottom, 1.),
        ));
    if text_size > 0. {
        d = d
            .child(
                div()
                    .absolute()
                    .top(px(8.))
                    .right(px(8.))
                    .size(px(text_size * 1.35))
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(px(text_size * 0.4))
                    .bg(gpui_kit::black().opacity(0.35))
                    .text_size(px(text_size * 0.75))
                    .font_weight(FontWeight::BOLD)
                    .text_color(gpui_kit::white().opacity(0.75))
                    .child(source_letter(game.source)),
            )
            .child(
                // The title is written under the card; here only a large faint initial.
                div()
                    .absolute()
                    .inset_0()
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_size(px(text_size * 4.))
                    .font_weight(FontWeight::BOLD)
                    .text_color(gpui_kit::white().opacity(0.16))
                    .child(initial(title)),
            );
    }
    d.into_any_element()
}

impl RespawnApp {
    fn relative_day(&self, last: Option<u64>) -> String {
        let Some(last) = last else {
            return self.tr("detail.never");
        };
        let days = self.stats.local_day(now_secs()) - self.stats.local_day(last);
        match days {
            i64::MIN..=0 => self.tr("detail.today"),
            1 => self.tr("detail.yesterday"),
            n => self.trf("detail.days_ago", &[("n", &n.to_string())]),
        }
    }

    fn chip(
        &self,
        id: impl Into<ElementId>,
        label: &str,
        count: usize,
        selected: bool,
        glyph: Option<&'static str>,
        on_click: ClickHandler,
    ) -> impl IntoElement {
        div()
            .id(id)
            .h(px(32.))
            .px(px(14.))
            .flex()
            .flex_row()
            .items_center()
            .gap(px(8.))
            .rounded_full()
            .cursor_pointer()
            .text_size(px(13.))
            .font_weight(FontWeight::MEDIUM)
            .when(selected, |d| {
                d.bg(theme::color(theme::SURFACE_3))
                    .text_color(theme::color(theme::TEXT))
            })
            .when(!selected, |d| {
                d.bg(theme::color(theme::SURFACE))
                    .text_color(theme::color(theme::TEXT_2))
                    .hover(|s| s.bg(theme::color(theme::SURFACE_2)))
            })
            .on_click(on_click)
            .when_some(glyph, |d, g| {
                d.child(icon(
                    if selected { "star-fill" } else { g },
                    13.,
                    theme::color(if selected { theme::TEXT } else { theme::TEXT_3 }),
                ))
            })
            .when(!label.is_empty(), |d| d.child(label.to_string()))
            .child(mono(count.to_string(), 12., theme::TEXT_3))
    }

    pub(super) fn library_page(&mut self, content_w: f32, cx: &mut Context<Self>) -> Div {
        let total = self.visible.len();
        let sort = self.sort;
        let seg = |s: Sort, key: &str, cx: &mut Context<Self>| {
            let handler: ClickHandler =
                Box::new(cx.listener(move |this, _, _, cx| this.set_sort(s, cx)));
            Segment {
                label: self.tr(key).into(),
                selected: sort == s,
                on_click: handler,
            }
        };
        let sorter = segmented(
            "sort",
            vec![
                seg(Sort::Recent, "sort.recent", cx),
                seg(Sort::Title, "sort.title", cx),
                seg(Sort::Playtime, "sort.time", cx),
            ],
            32.,
            false,
        );
        let header = div()
            .px(px(GRID_PAD))
            .pt(px(20.))
            .flex()
            .flex_row()
            .items_center()
            .justify_between()
            .child(overline(
                &self.trf("library.overline", &[("n", &total.to_string())]),
            ))
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(12.))
                    .child(
                        pill_button("add-game", Some("plus"), &self.tr("library.add"))
                            .h(px(32.))
                            .rounded_full()
                            .on_click(cx.listener(|this, _, _, cx| this.add_game(cx))),
                    )
                    .child(sorter),
            );

        let current = self.settings.filter_source;
        let fav_only = self.filter.favorites_only;
        let mut chips: Vec<AnyElement> = vec![
            self.chip(
                "chip-all",
                &self.tr("chip.all"),
                self.library.count(None),
                current.is_none() && !fav_only,
                None,
                Box::new(cx.listener(|this, _, _, cx| this.set_source(None, cx))),
            )
            .into_any_element(),
        ];
        for (i, source) in [
            Source::Steam,
            Source::Epic,
            Source::Gog,
            Source::Ubisoft,
            Source::Battlenet,
            Source::Manual,
        ]
        .into_iter()
        .enumerate()
        {
            let n = self.library.count(Some(source));
            if n == 0 {
                continue;
            }
            chips.push(
                self.chip(
                    ("chip", i),
                    source.label(),
                    n,
                    current == Some(source) && !fav_only,
                    None,
                    Box::new(cx.listener(move |this, _, _, cx| this.set_source(Some(source), cx))),
                )
                .into_any_element(),
            );
        }
        chips.push(
            self.chip(
                "chip-fav",
                "",
                self.library.favorites_count(),
                fav_only,
                Some("star"),
                Box::new(cx.listener(move |this, _, _, cx| this.set_favorites_only(!fav_only, cx))),
            )
            .into_any_element(),
        );
        let chip_row = div()
            .px(px(GRID_PAD))
            .py(px(14.))
            .flex()
            .flex_row()
            .flex_wrap()
            .gap(px(8.))
            .children(chips);

        div()
            .size_full()
            .flex()
            .flex_col()
            .child(header)
            .child(chip_row)
            .child(self.grid(content_w, cx))
    }

    fn grid(&mut self, content_w: f32, cx: &mut Context<Self>) -> AnyElement {
        let count = self.visible.len();
        if count == 0 {
            let key = if self.library.games().is_empty() {
                "library.empty"
            } else {
                "library.no_match"
            };
            return div()
                .flex_1()
                .flex()
                .items_center()
                .justify_center()
                .text_size(px(14.))
                .text_color(theme::color(theme::TEXT_3))
                .child(self.tr(key))
                .into_any_element();
        }
        let (cols, card_w) = grid_metrics(content_w);
        let scroll = self.grid_scroll.clone();
        uniform_list(
            "grid",
            count.div_ceil(cols),
            cx.processor(move |this, range: Range<usize>, _, cx| {
                range
                    .map(|row| this.grid_row(row, cols, card_w, cx))
                    .collect::<Vec<_>>()
            }),
        )
        .track_scroll(&scroll)
        .flex_1()
        .min_h_0()
        .into_any_element()
    }

    fn grid_row(
        &mut self,
        row: usize,
        cols: usize,
        card_w: f32,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let ids: Vec<GameId> = self
            .visible
            .iter()
            .skip(row * cols)
            .take(cols)
            .cloned()
            .collect();
        let cards: Vec<AnyElement> = ids
            .into_iter()
            .enumerate()
            .filter_map(|(i, id)| self.card(row * cols + i, &id, card_w, cx))
            .collect();
        div()
            .w_full()
            .h(px(card_w * 1.5 + CARD_TEXT_H + GRID_GAP))
            .px(px(GRID_PAD))
            .flex()
            .flex_row()
            .items_start()
            .gap(px(GRID_GAP))
            .children(cards)
    }

    fn card(
        &mut self,
        ix: usize,
        id: &GameId,
        card_w: f32,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let game = self.library.get(id)?.clone();
        let title = self.library.display_title(&game).to_string();
        let selected = self.selected.as_ref() == Some(id);
        let playing = self.is_running(id).is_some();
        let total = self.stats.total(id);
        let favorite = self.library.meta(id).favorite;
        let card_h = card_w * 1.5;
        let lookup = self.cover(&game, cx);
        let cover = cover_fill(&game, &title, lookup, card_w, card_h, 10., 15.);
        let group: SharedString = format!("card-{ix}").into();
        let (pick, play) = (id.clone(), id.clone());

        let ring = div()
            .absolute()
            .top_0()
            .left_0()
            .size_full()
            .rounded(px(10.))
            .border_2()
            .border_color(if selected {
                theme::color(theme::ACCENT)
            } else {
                gpui_kit::transparent_black()
            })
            .when(!selected, |d| {
                d.group_hover(group.clone(), |s| {
                    s.border_color(theme::color(theme::TEXT_3))
                })
            });
        let play_btn = div()
            .id(("card-play", ix))
            .absolute()
            .right(px(10.))
            .bottom(px(10.))
            .size(px(40.))
            .flex()
            .items_center()
            .justify_center()
            .rounded_full()
            .bg(theme::color(theme::ACCENT))
            .opacity(0.)
            .group_hover(group.clone(), |s| s.opacity(1.))
            .hover(|s| s.bg(theme::color(theme::ACCENT_HOVER)))
            .on_click(cx.listener(move |this, _, _, cx| {
                cx.stop_propagation();
                this.select_game(Some(play.clone()), cx);
                this.launch(play.clone(), cx);
            }))
            .child(icon("play", 18., theme::color(theme::BG)));
        let badge = div()
            .absolute()
            .top(px(8.))
            .left(px(8.))
            .h(px(20.))
            .px(px(7.))
            .flex()
            .flex_row()
            .items_center()
            .gap(px(5.))
            .rounded(px(6.))
            .bg(gpui_kit::black().opacity(0.6))
            .child(live_dot(6.))
            .child(
                div()
                    .text_size(px(10.))
                    .font_weight(FontWeight::BOLD)
                    .text_color(theme::color(theme::TEXT))
                    .child(self.tr("card.playing").to_uppercase()),
            );

        let time_text = if total == 0 {
            self.tr("card.unplayed")
        } else {
            format_duration(total)
        };
        Some(
            div()
                .id(("card", ix))
                .group(group)
                .w(px(card_w))
                .flex_none()
                .flex()
                .flex_col()
                .gap(px(8.))
                .cursor_pointer()
                .on_click(
                    cx.listener(move |this, _, _, cx| this.select_game(Some(pick.clone()), cx)),
                )
                .child(
                    div()
                        .relative()
                        .w(px(card_w))
                        .h(px(card_h))
                        .child(cover)
                        .when(favorite, |d| {
                            d.child(div().absolute().right(px(8.)).bottom(px(8.)).child(icon(
                                "star-fill",
                                14.,
                                gpui_kit::white().opacity(0.9),
                            )))
                        })
                        .child(ring)
                        .when(playing, |d| d.child(badge))
                        .child(play_btn),
                )
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .child(
                            div()
                                .w_full()
                                .truncate()
                                .h(px(18.))
                                .text_size(px(13.))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(theme::color(theme::TEXT))
                                .child(title),
                        )
                        .child(div().h(px(16.)).child(mono(time_text, 11., theme::TEXT_3))),
                )
                .into_any_element(),
        )
    }

    fn stat(&self, label: &str, value: String) -> Div {
        div()
            .flex_1()
            .flex()
            .flex_col()
            .gap(px(4.))
            .child(overline(label))
            .child(
                div()
                    .font_family(theme::FONT_MONO)
                    .text_size(px(15.))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(theme::color(theme::TEXT))
                    .child(value),
            )
    }

    fn day_chart(&self, id: &GameId) -> Div {
        let today = self.stats.local_day(now_secs());
        let daily = self.stats.daily(id, today, 14);
        let max = daily.iter().copied().max().unwrap_or(0).max(1);
        const H: f32 = 48.;
        let last = daily.len() - 1;
        let bars = daily.iter().enumerate().map(|(i, &secs)| {
            let h = if secs == 0 {
                3.
            } else {
                (secs as f32 / max as f32 * H).max(6.)
            };
            let tone = if secs == 0 {
                theme::SURFACE_3
            } else if i == last {
                theme::TEXT
            } else {
                theme::TEXT_2
            };
            div()
                .flex_1()
                .h(px(H))
                .flex()
                .flex_col()
                .items_center()
                .justify_end()
                .child(
                    div()
                        .w(px(if secs == 0 { 10. } else { 6. }))
                        .h(px(h))
                        .rounded_full()
                        .bg(theme::color(tone)),
                )
        });
        div()
            .flex()
            .flex_col()
            .gap(px(8.))
            .child(overline(&self.tr("detail.last14")))
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_end()
                    .gap(px(4.))
                    .children(bars),
            )
    }

    fn profile_chooser(&self, game: &GameId, cx: &mut Context<Self>) -> Div {
        let current = self.library.meta(game).audio_profile;
        let current_name = current
            .as_ref()
            .and_then(|id| self.profile(id))
            .map_or_else(|| self.tr("detail.no_profile"), |p| p.name.clone());
        let open = self.detail_profile_open;
        let toggle = div()
            .id("profile-toggle")
            .h(px(40.))
            .px(px(12.))
            .flex()
            .flex_row()
            .items_center()
            .justify_between()
            .rounded(px(10.))
            .bg(theme::color(theme::SURFACE_2))
            .cursor_pointer()
            .hover(|s| s.bg(theme::color(theme::SURFACE_3)))
            .on_click(cx.listener(|this, _, _, cx| {
                this.detail_profile_open = !this.detail_profile_open;
                cx.notify();
            }))
            .child(
                div()
                    .truncate()
                    .text_size(px(13.))
                    .text_color(theme::color(if current.is_some() {
                        theme::TEXT
                    } else {
                        theme::TEXT_2
                    }))
                    .child(current_name),
            )
            .child(icon("chevron-down", 15., theme::color(theme::TEXT_3)));

        let mut options: Vec<(Option<String>, String)> = vec![(None, self.tr("detail.no_profile"))];
        options.extend(
            self.profiles
                .iter()
                .map(|p| (Some(p.id.clone()), p.name.clone())),
        );
        let list = div()
            .p(px(4.))
            .rounded(px(10.))
            .bg(theme::color(theme::SURFACE_2))
            .flex()
            .flex_col()
            .children(options.into_iter().enumerate().map(|(i, (pid, name))| {
                let selected = pid == current;
                let game = game.clone();
                let target = pid.clone();
                div()
                    .id(("profile-opt", i))
                    .h(px(34.))
                    .px(px(10.))
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .rounded(px(7.))
                    .cursor_pointer()
                    .text_size(px(13.))
                    .text_color(theme::color(if selected {
                        theme::TEXT
                    } else {
                        theme::TEXT_2
                    }))
                    .hover(|s| s.bg(theme::color(theme::SURFACE_3)))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.attach_profile(&game, target.clone(), cx)
                    }))
                    .child(div().truncate().child(name))
                    .when(selected, |d| {
                        d.child(icon("check", 14., theme::color(theme::TEXT)))
                    })
            }));
        div()
            .flex()
            .flex_col()
            .gap(px(8.))
            .child(overline(&self.tr("detail.audio_profile")))
            .child(toggle)
            .when(open, |d| d.child(list))
    }

    fn game_mode_chooser(&self, id: &GameId, cx: &mut Context<Self>) -> Div {
        let current = self.library.meta(id).game_mode;
        let seg = |choice: GameModeOverride, key: &str, cx: &mut Context<Self>| {
            let id = id.clone();
            Segment {
                label: self.tr(key).into(),
                selected: current == choice,
                on_click: Box::new(
                    cx.listener(move |this, _, _, cx| this.set_game_override(&id, choice, cx)),
                ),
            }
        };
        div()
            .flex()
            .flex_col()
            .gap(px(8.))
            .child(overline(&self.tr("detail.gamemode")))
            .child(segmented(
                "detail-gm",
                vec![
                    seg(GameModeOverride::Default, "detail.gm_default", cx),
                    seg(GameModeOverride::On, "detail.gm_on", cx),
                    seg(GameModeOverride::Off, "detail.gm_off", cx),
                ],
                32.,
                true,
            ))
    }

    fn rename_section(&self) -> Div {
        div()
            .flex()
            .flex_col()
            .gap(px(8.))
            .child(overline(&self.tr("detail.name")))
            .child(self.field(self.inputs.as_ref().map(|i| &i.rename)))
            .child(
                div()
                    .text_size(px(11.))
                    .text_color(theme::color(theme::TEXT_3))
                    .child(self.tr("detail.rename_hint")),
            )
    }

    pub(super) fn detail_panel(&mut self, id: &GameId, cx: &mut Context<Self>) -> Option<Div> {
        let game = self.library.get(id)?.clone();
        let title = self.library.display_title(&game).to_string();
        let meta = self.library.meta(id);
        let running = self.is_running(id);
        let total = self.stats.total(id);
        let lookup = self.cover(&game, cx);
        let cover = cover_fill(&game, &title, lookup, 240., 360., 14., 22.);
        let location = game
            .install_dir
            .as_ref()
            .map(|p| format!("{} \u{b7} {}", game.source.label(), p.display()))
            .unwrap_or_else(|| game.source.label().to_string());

        let play_id = id.clone();
        let play = if running.is_some() {
            div()
                .id("play")
                .h(px(48.))
                .w_full()
                .flex()
                .flex_row()
                .items_center()
                .justify_center()
                .gap(px(10.))
                .rounded(px(10.))
                .bg(theme::color(theme::SURFACE_2))
                .text_size(px(15.))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(theme::color(theme::LIVE))
                .child(live_dot(8.))
                .child(self.tr("detail.running"))
        } else {
            div()
                .id("play")
                .h(px(48.))
                .w_full()
                .flex()
                .flex_row()
                .items_center()
                .justify_center()
                .gap(px(10.))
                .rounded(px(10.))
                .bg(theme::color(theme::ACCENT))
                .text_size(px(15.))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(theme::color(theme::BG))
                .cursor_pointer()
                .hover(|s| s.bg(theme::color(theme::ACCENT_HOVER)))
                .on_click(cx.listener(move |this, _, _, cx| this.launch(play_id.clone(), cx)))
                .child(icon("play", 17., theme::color(theme::BG)))
                .child(self.tr("detail.play"))
        };

        let (fav_id, hide_id) = (id.clone(), id.clone());
        let fav = pill_button(
            "fav",
            Some(if meta.favorite { "star-fill" } else { "star" }),
            &self.tr(if meta.favorite {
                "detail.favorited"
            } else {
                "detail.favorite"
            }),
        )
        .flex_1()
        .on_click(cx.listener(move |this, _, _, cx| this.toggle_favorite(&fav_id, cx)));
        let hide = pill_button("hide", Some("eye-off"), &self.tr("detail.hide"))
            .flex_1()
            .on_click(cx.listener(move |this, _, _, cx| this.toggle_hidden(&hide_id, cx)));

        let confirm = self.confirm_remove;
        let remove = div()
            .id("remove-game")
            .h(px(40.))
            .flex_none()
            .flex()
            .items_center()
            .justify_center()
            .gap(px(8.))
            .rounded(px(10.))
            .cursor_pointer()
            .text_size(px(13.))
            .font_weight(FontWeight::MEDIUM)
            .text_color(theme::color(theme::DANGER))
            .border_1()
            .border_color(theme::color(if confirm {
                theme::DANGER
            } else {
                theme::BORDER
            }))
            .hover(|s| s.bg(theme::color(theme::SURFACE_2)))
            .on_click(cx.listener(|this, _, _, cx| this.request_remove(cx)))
            .child(icon("trash", 14., theme::color(theme::DANGER)))
            .child(self.tr(if confirm {
                "detail.remove_confirm"
            } else {
                "detail.remove"
            }));

        let body = div()
            .id("detail-body")
            .track_scroll(&self.detail_scroll)
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .p(px(20.))
            .pt(px(8.))
            .flex()
            .flex_col()
            .gap(px(18.))
            .child(
                div().w_full().flex().justify_center().child(
                    div()
                        .shadow(vec![BoxShadow {
                            color: gpui_kit::black().opacity(0.5),
                            offset: point(px(0.), px(16.)),
                            blur_radius: px(36.),
                            spread_radius: px(0.),
                            inset: false,
                        }])
                        .child(cover),
                ),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(4.))
                    .child(
                        div()
                            .text_size(px(18.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .line_height(relative(1.25))
                            .child(title),
                    )
                    .child(
                        div()
                            .truncate()
                            .text_size(px(12.))
                            .text_color(theme::color(theme::TEXT_3))
                            .child(location),
                    ),
            )
            .child(play)
            .child(
                div()
                    .flex()
                    .flex_row()
                    .gap(px(12.))
                    .child(self.stat(&self.tr("detail.total"), format_duration(total)))
                    .child(self.stat(
                        &self.tr("detail.last"),
                        self.relative_day(self.stats.last_played(id)),
                    )),
            )
            .child(self.day_chart(id))
            .child(self.profile_chooser(id, cx))
            .child(self.game_mode_chooser(id, cx))
            .child(self.saves_section(id, cx))
            .child(div().flex().flex_row().gap(px(8.)).child(fav).child(hide))
            .child(self.rename_section())
            .when(game.source == Source::Manual, |d| d.child(remove));

        Some(
            div()
                .w(px(PANEL_W))
                .h_full()
                .flex_none()
                .flex()
                .flex_col()
                .bg(theme::color(theme::SURFACE))
                .child(
                    div()
                        .px(px(20.))
                        .pt(px(16.))
                        .flex()
                        .flex_row()
                        .items_center()
                        .justify_between()
                        .child(overline(&self.tr("detail.overline")))
                        .child(
                            icon_button("detail-close", "x", 14., theme::TEXT_3)
                                .on_click(cx.listener(|this, _, _, cx| this.select_game(None, cx))),
                        ),
                )
                .child(body),
        )
    }
}
