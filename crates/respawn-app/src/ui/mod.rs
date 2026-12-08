//! Window chrome (title bar, rail, banner, toast) and the page switch.

mod audio;
mod gacha;
mod gamemode;
mod hoyolab;
mod library;
mod saves;
mod settings;
pub mod widgets;

use gpui_kit::Focusable as _;
use gpui_kit::component::TitleBar;
use gpui_kit::component::input::Input;
use gpui_kit::prelude::*;
use gpui_kit::*;
use respawn_core::{GameId, format_duration};

use crate::app::{Page, RespawnApp, now_secs};
use crate::theme;
use widgets::{icon, live_dot, mono, overline};

pub const TITLE_BAR_H: f32 = 44.0;
pub const RAIL_W: f32 = 216.0;
pub const PANEL_W: f32 = 360.0;

actions!(respawn, [FocusSearch]);

/// `H:MM:SS` for the playing clock.
fn clock(secs: u64) -> String {
    format!("{}:{:02}:{:02}", secs / 3600, secs % 3600 / 60, secs % 60)
}

impl RespawnApp {
    fn title_bar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let hint = if cfg!(target_os = "macos") {
            "\u{2318}K"
        } else {
            "Ctrl K"
        };
        let search = div()
            .w(px(320.))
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
                        Input::new(&i.search)
                            .appearance(false)
                            .bordered(false)
                            .focus_bordered(false)
                            .cleanable(true)
                    })),
            )
            .child(
                div()
                    .px(px(6.))
                    .h(px(18.))
                    .flex()
                    .items_center()
                    .rounded(px(5.))
                    .bg(theme::color(theme::SURFACE_3))
                    .text_size(px(10.))
                    .text_color(theme::color(theme::TEXT_3))
                    .child(hint),
            );
        TitleBar::new()
            .h(px(TITLE_BAR_H))
            .bg(theme::color(theme::BG))
            .child(
                div()
                    .w(px(300.))
                    .flex_none()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(8.))
                    .child(
                        div()
                            .ml(px(12.))
                            .size(px(10.))
                            .rounded(px(2.))
                            .bg(theme::color(theme::ACCENT)),
                    )
                    .child(
                        div()
                            .text_size(px(13.))
                            .font_weight(FontWeight::BOLD)
                            .text_color(theme::color(theme::TEXT))
                            .child("RESPAWN"),
                    ),
            )
            .child(div().flex_1())
            .child(search)
            .child(
                div()
                    .flex_1()
                    .flex()
                    .flex_row()
                    .justify_end()
                    .items_center()
                    .pr(px(12.))
                    .gap(px(8.))
                    .children(self.game_mode_tag())
                    .child(self.playing_banner(cx)),
            )
    }

    /// "Game Mode" pill with a live dot, while Game Mode is on (by a game or by "Try now").
    fn game_mode_tag(&self) -> Option<Div> {
        self.gm_active.then(|| {
            div()
                .h(px(30.))
                .px(px(12.))
                .flex()
                .flex_none()
                .flex_row()
                .items_center()
                .gap(px(8.))
                .rounded_full()
                .bg(theme::color(theme::SURFACE_2))
                .child(live_dot(8.))
                .child(
                    div()
                        .text_size(px(12.))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(theme::color(theme::TEXT))
                        .child(self.tr("nav.gamemode")),
                )
        })
    }

    fn playing_banner(&self, cx: &mut Context<Self>) -> AnyElement {
        let Some((id, start)) = self.running.first().cloned() else {
            return div().into_any_element();
        };
        let name = self
            .library
            .get(&id)
            .map(|g| self.library.display_title(g).to_string())
            .unwrap_or_default();
        let more = self.running.len() - 1;
        let label = self.trf("banner.playing", &[("name", &name)]);
        div()
            .id("banner")
            .h(px(30.))
            .max_w(px(360.))
            .pl(px(12.))
            .pr(px(12.))
            .flex()
            .flex_row()
            .items_center()
            .gap(px(8.))
            .rounded_full()
            .bg(theme::color(theme::SURFACE_2))
            .cursor_pointer()
            .hover(|s| s.bg(theme::color(theme::SURFACE_3)))
            .on_click(cx.listener(move |this, _, _, cx| this.open_game(id.clone(), cx)))
            .child(live_dot(8.))
            .child(
                div()
                    .min_w_0()
                    .truncate()
                    .text_size(px(12.))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(theme::color(theme::TEXT))
                    .child(label),
            )
            .when(more > 0, |d| {
                d.child(mono(format!("+{more}"), 11., theme::TEXT_3))
            })
            .child(mono(
                clock(now_secs().saturating_sub(start)),
                12.,
                theme::TEXT_2,
            ))
            .into_any_element()
    }

    fn nav_item(
        &self,
        page: Page,
        glyph: &'static str,
        label_key: &str,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let selected = self.page == page;
        div()
            .id(("nav", page as usize))
            .h(px(40.))
            .px(px(12.))
            .flex()
            .flex_row()
            .items_center()
            .gap(px(12.))
            .rounded(px(10.))
            .cursor_pointer()
            .text_size(px(14.))
            .font_weight(FontWeight::MEDIUM)
            .when(selected, |d| {
                d.bg(theme::color(theme::SURFACE_2))
                    .text_color(theme::color(theme::TEXT))
            })
            .when(!selected, |d| {
                d.text_color(theme::color(theme::TEXT_2))
                    .hover(|s| s.bg(theme::color(theme::SURFACE)))
            })
            .on_click(cx.listener(move |this, _, _, cx| this.set_page(page, cx)))
            .child(icon(
                glyph,
                18.,
                theme::color(if selected { theme::TEXT } else { theme::TEXT_3 }),
            ))
            .child(self.tr(label_key))
    }

    fn recent_games(&self) -> Vec<GameId> {
        let mut played: Vec<(&GameId, u64)> = self
            .library
            .games()
            .iter()
            .filter(|g| !self.library.meta(&g.id).hidden)
            .filter_map(|g| self.stats.last_played(&g.id).map(|t| (&g.id, t)))
            .collect();
        played.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(b.0)));
        played
            .into_iter()
            .take(3)
            .map(|(id, _)| id.clone())
            .collect()
    }

    fn rail(&mut self, cx: &mut Context<Self>) -> impl IntoElement {
        let recent = self.recent_games();
        let rows: Vec<AnyElement> = recent
            .into_iter()
            .enumerate()
            .filter_map(|(i, id)| {
                let game = self.library.get(&id)?.clone();
                let title = self.library.display_title(&game).to_string();
                let running = self.is_running(&id).is_some();
                let total = self.stats.total(&id);
                let cover = self.cover(&game, cx);
                let thumb = library::cover_fill(&game, &title, cover, 22., 33., 5., 0.);
                let open = id.clone();
                Some(
                    div()
                        .id(("recent", i))
                        .h(px(48.))
                        .px(px(8.))
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap(px(10.))
                        .rounded(px(10.))
                        .cursor_pointer()
                        .hover(|s| s.bg(theme::color(theme::SURFACE)))
                        .on_click(
                            cx.listener(move |this, _, _, cx| this.open_game(open.clone(), cx)),
                        )
                        .child(
                            div()
                                .relative()
                                .w(px(32.))
                                .h(px(32.))
                                .flex_none()
                                .flex()
                                .items_center()
                                .justify_center()
                                .child(div().w(px(22.)).h(px(33.)).flex_none().child(thumb)),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .flex()
                                .flex_col()
                                .child(
                                    div()
                                        .truncate()
                                        .text_size(px(13.))
                                        .text_color(theme::color(theme::TEXT))
                                        .child(title),
                                )
                                .child(if running {
                                    div()
                                        .flex()
                                        .flex_row()
                                        .items_center()
                                        .gap(px(5.))
                                        .child(live_dot(6.))
                                        .child(
                                            div()
                                                .text_size(px(11.))
                                                .text_color(theme::color(theme::LIVE))
                                                .child(self.tr("card.playing")),
                                        )
                                } else {
                                    div().child(mono(format_duration(total), 11., theme::TEXT_3))
                                }),
                        )
                        .into_any_element(),
                )
            })
            .collect();
        div()
            .w(px(RAIL_W))
            .h_full()
            .flex_none()
            .flex()
            .flex_col()
            .gap(px(4.))
            .p(px(12.))
            .bg(theme::color(theme::RAIL))
            .child(self.nav_item(Page::Library, "library-big", "nav.library", cx))
            .child(self.nav_item(Page::Audio, "volume-2", "nav.audio", cx))
            .child(self.nav_item(Page::GameMode, "zap", "nav.gamemode", cx))
            .child(self.nav_item(Page::Gacha, "sparkles", "nav.hoyo", cx))
            .child(self.nav_item(Page::Settings, "settings", "nav.settings", cx))
            .child(
                div()
                    .w_full()
                    .h(px(1.))
                    .my(px(12.))
                    .bg(theme::color(theme::BORDER)),
            )
            .child(
                div()
                    .px(px(12.))
                    .pb(px(4.))
                    .child(overline(&self.tr("nav.recent"))),
            )
            .children(rows)
    }

    fn toast_layer(&self) -> Option<Div> {
        let (text, _) = self.toast.as_ref()?;
        Some(
            div()
                .absolute()
                .bottom(px(24.))
                .left_0()
                .right_0()
                .flex()
                .justify_center()
                .child(
                    div()
                        .h(px(36.))
                        .max_w(px(760.))
                        .px(px(16.))
                        .flex()
                        .items_center()
                        .rounded_full()
                        .bg(theme::color(theme::SURFACE_3))
                        .text_size(px(13.))
                        .text_color(theme::color(theme::TEXT))
                        .child(div().truncate().child(text.clone())),
                ),
        )
    }
}

impl Render for RespawnApp {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let viewport_w = f32::from(window.viewport_size().width);
        self.sync_rename_input(window, cx);
        let (content, panel): (AnyElement, Option<AnyElement>) = match self.page {
            Page::Library => {
                let panel = self
                    .selected
                    .clone()
                    .and_then(|id| self.detail_panel(&id, cx));
                let content_w = viewport_w - RAIL_W - if panel.is_some() { PANEL_W } else { 0. };
                (
                    self.library_page(content_w, cx).into_any_element(),
                    panel.map(IntoElement::into_any_element),
                )
            }
            Page::Audio => (
                self.audio_page(cx).into_any_element(),
                self.editor_panel(cx).map(IntoElement::into_any_element),
            ),
            Page::GameMode => (self.game_mode_page(cx).into_any_element(), None),
            Page::Gacha => (
                self.hoyoverse_page(viewport_w - RAIL_W, cx)
                    .into_any_element(),
                None,
            ),
            Page::Settings => (self.settings_page(cx).into_any_element(), None),
        };
        div()
            .id("root")
            .size_full()
            .relative()
            .flex()
            .flex_col()
            .bg(theme::color(theme::BG))
            .text_color(theme::color(theme::TEXT))
            .font_family(theme::FONT)
            .text_size(px(14.))
            .track_focus(&self.focus)
            .key_context("Respawn")
            .on_action(cx.listener(|this, _: &FocusSearch, window, cx| {
                if let Some(i) = &this.inputs {
                    let handle = i.search.read(cx).focus_handle(cx);
                    window.focus(&handle, cx);
                }
            }))
            .child(self.title_bar(cx))
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .flex_row()
                    .child(self.rail(cx))
                    .child(div().flex_1().min_w_0().h_full().child(content))
                    .children(panel),
            )
            .children(self.toast_layer())
    }
}
