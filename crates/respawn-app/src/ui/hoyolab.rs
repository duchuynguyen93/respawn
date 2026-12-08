//! HoYoverse page: the tab bar, and the Daily notes tab (HoYoLAB sign-in, one card per game with
//! stamina, expeditions, check-in and notification switches). The Gacha tab is in `gacha.rs`.

use gpui_kit::component::input::Input;
use gpui_kit::component::switch::Switch;
use gpui_kit::prelude::*;
use gpui_kit::*;
use respawn_core::hoyolab::{
    CheckInResult, ErrorKind, Extra, HoyolabGame, HoyolabGameStatus, Note, game_by_key,
};

use super::gacha::short;
use super::widgets::{Segment, card, icon, live_dot, mono, overline, pill_button, segmented};
use crate::app::{RespawnApp, now_secs};
use crate::hoyolab::{HoyoTab, duration_text, stamina_color};
use crate::theme;

/// Longest the sign-in card grows; wider windows leave the rest empty rather than stretch lines.
const LOGIN_MAX_W: f32 = 760.;
const THRESHOLD_STEP: u32 = 10;

fn text(size: f32, color: u32, s: impl Into<SharedString>) -> Div {
    div()
        .text_size(px(size))
        .text_color(theme::color(color))
        .child(s.into())
}

impl RespawnApp {
    /// The rail page: tab bar on top, then the tab's content in one scroll area.
    pub(super) fn hoyoverse_page(
        &mut self,
        content_w: f32,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let seg = |tab: HoyoTab, label: String, cx: &mut Context<Self>| Segment {
            label: label.into(),
            selected: self.hoyo.tab == tab,
            on_click: Box::new(cx.listener(move |this, _, _, cx| this.set_hoyo_tab(tab, cx))),
        };
        let tabs = segmented(
            "hoyo-tab",
            vec![
                seg(HoyoTab::Gacha, self.tr("nav.gacha"), cx),
                seg(HoyoTab::Notes, self.tr("hoyo.tab.notes"), cx),
            ],
            36.,
            false,
        );
        let body = match self.hoyo.tab {
            HoyoTab::Gacha => self.gacha_body(content_w, cx),
            HoyoTab::Notes => self.hoyo_notes(cx),
        };
        div()
            .id("gacha-page")
            .size_full()
            .overflow_y_scroll()
            .track_scroll(&self.page_scroll)
            .p(px(24.))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(20.))
                    .child(div().flex().flex_row().child(tabs))
                    .child(body),
            )
    }

    fn hoyo_notes(&mut self, cx: &mut Context<Self>) -> Div {
        let mut col = div().flex().flex_col().gap(px(16.));
        if !self.hoyo.signed_in() {
            return col.child(self.hoyo_login_card(cx));
        }
        col = col.child(self.hoyo_account_bar(cx));
        if let Some((kind, msg)) = self.hoyo.errors.get(&None).cloned() {
            col = col.child(self.hoyo_error_line(kind, &msg));
        }
        let status = self.hoyo.status.clone();
        let games: Vec<HoyolabGameStatus> = status
            .iter()
            .flat_map(|s| s.games.iter())
            .filter(|g| g.role.is_some())
            .cloned()
            .collect();
        if games.is_empty() {
            let busy = status.as_ref().is_some_and(|s| s.signing_in);
            let key = if busy {
                "hoyo.loading"
            } else {
                "hoyo.no_roles"
            };
            return col.child(
                div()
                    .px(px(4.))
                    .child(text(13., theme::TEXT_3, self.tr(key))),
            );
        }
        for (i, g) in games.iter().enumerate() {
            col = col.child(self.hoyo_game_card(i, g, cx));
        }
        col
    }

    // ---- signed out ----------------------------------------------------------------------

    fn hoyo_login_card(&self, cx: &mut Context<Self>) -> Div {
        let busy = self.hoyo.status.as_ref().is_some_and(|s| s.signing_in);
        let mut button = self.accent_button(
            "hoyo-signin",
            "check",
            &self.tr(if busy {
                "hoyo.login.busy"
            } else {
                "hoyo.login.button"
            }),
            !busy,
        );
        if !busy {
            button =
                button.on_click(cx.listener(|this, _, window, cx| this.hoyo_sign_in(window, cx)));
        }
        let field = div()
            .flex_1()
            .min_w_0()
            .h(px(40.))
            .px(px(12.))
            .flex()
            .items_center()
            .rounded(px(10.))
            .bg(theme::color(theme::SURFACE_2))
            .child(div().w_full().children(self.inputs.as_ref().map(|i| {
                Input::new(&i.hoyo_cookie)
                    .appearance(false)
                    .bordered(false)
                    .focus_bordered(false)
            })));
        let steps = div().flex().flex_col().gap(px(6.)).children(
            [
                "hoyo.login.step1",
                "hoyo.login.step2",
                "hoyo.login.step3",
                "hoyo.login.step4",
            ]
            .map(|k| text(13., theme::TEXT_2, self.tr(k)).line_height(px(20.))),
        );
        div().w_full().max_w(px(LOGIN_MAX_W)).child(
            card()
                .p(px(24.))
                .gap(px(16.))
                .child(
                    div()
                        .text_size(px(18.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(self.tr("hoyo.login.title")),
                )
                .child(text(13., theme::TEXT_2, self.tr("hoyo.login.intro")).line_height(px(20.)))
                .child(steps)
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap(px(12.))
                        .child(field)
                        .child(button),
                )
                .children(
                    self.hoyo
                        .errors
                        .get(&None)
                        .map(|(k, m)| self.hoyo_error_line(*k, m)),
                )
                .child(text(12., theme::TEXT_3, self.tr("hoyo.login.safe"))),
        )
    }

    // ---- signed in -----------------------------------------------------------------------

    fn hoyo_account_bar(&self, cx: &mut Context<Self>) -> Div {
        let status = self.hoyo.status.as_ref();
        let uid = status
            .and_then(|s| s.masked_uid.clone())
            .unwrap_or_else(|| "\u{2014}".into());
        let persistent = status.is_some_and(|s| s.persistent);
        let busy = status.is_some_and(|s| s.signing_in);
        card()
            .px(px(20.))
            .py(px(12.))
            .flex_row()
            .items_center()
            .gap(px(12.))
            .child(live_dot(8.))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(12.))
                    .child(
                        div()
                            .flex_none()
                            .text_size(px(14.))
                            .child(self.trf("hoyo.account", &[("uid", &uid)])),
                    )
                    .child(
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
                            .child(self.tr(if persistent {
                                "hoyo.persist.yes"
                            } else {
                                "hoyo.persist.no"
                            })),
                    )
                    .when(busy, |d| {
                        d.child(text(12., theme::TEXT_3, self.tr("hoyo.loading")))
                    }),
            )
            .child(
                pill_button("hoyo-refresh", Some("refresh-cw"), &self.tr("hoyo.refresh"))
                    .on_click(cx.listener(|this, _, _, _| this.hoyo_refresh())),
            )
            .child(
                pill_button("hoyo-signout", None, &self.tr("hoyo.signout"))
                    .on_click(cx.listener(|this, _, _, cx| this.hoyo_sign_out(cx))),
            )
    }

    /// An explanation line with a warning glyph. Soft problems are amber, hard ones red.
    fn hoyo_error_line(&self, kind: ErrorKind, message: &str) -> Div {
        let (key, color) = match kind {
            ErrorKind::BadCookie => ("hoyo.err.bad_cookie", theme::DANGER),
            ErrorKind::CookieRejected => ("hoyo.err.cookie_rejected", theme::DANGER),
            ErrorKind::RateLimited => ("hoyo.err.rate_limited", theme::WARN),
            ErrorKind::NotesNotPublic => ("hoyo.err.not_public", theme::WARN),
            ErrorKind::NotesDenied => ("hoyo.err.denied", theme::WARN),
            ErrorKind::Network => ("hoyo.err.network", theme::DANGER),
            ErrorKind::Api => ("hoyo.err.api", theme::DANGER),
            ErrorKind::Storage => ("hoyo.err.storage", theme::DANGER),
        };
        let line = self.trf(key, &[("err", &short(message))]);
        div()
            .w_full()
            .px(px(14.))
            .py(px(10.))
            .flex()
            .flex_row()
            .items_start()
            .gap(px(10.))
            .rounded(px(10.))
            .bg(theme::color(theme::SURFACE_2))
            .child(
                div()
                    .mt(px(1.))
                    .child(icon("triangle-alert", 15., theme::color(color))),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .child(text(13., color, line).line_height(px(19.))),
            )
    }

    fn hoyo_game_card(&self, index: usize, g: &HoyolabGameStatus, cx: &mut Context<Self>) -> Div {
        let Some(game) = game_by_key(g.game) else {
            return div();
        };
        let key = g.game;
        let role = g.role.as_ref();
        let role_line = role.map_or_else(String::new, |r| {
            self.trf(
                "hoyo.role",
                &[
                    ("uid", &r.uid),
                    ("name", &r.nickname),
                    ("level", &r.level.to_string()),
                ],
            )
        });
        let now = now_secs();
        let updated = g.note.as_ref().map(|n| {
            self.trf(
                "hoyo.updated",
                &[("ago", &self.ago_text(now.saturating_sub(n.raw_ok_at)))],
            )
        });
        let header =
            div()
                .px(px(20.))
                .pt(px(18.))
                .pb(px(4.))
                .flex()
                .flex_row()
                .items_baseline()
                .gap(px(12.))
                .child(
                    div()
                        .text_size(px(18.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(game.name),
                )
                .child(div().flex_1().min_w_0().truncate().child(text(
                    12.,
                    theme::TEXT_3,
                    role_line,
                )))
                .children(updated.map(|u| text(12., theme::TEXT_3, u)));

        let error = self.hoyo.errors.get(&Some(key)).cloned();
        let body = match &g.note {
            Some(note) => self.hoyo_note_body(game, g, note, now),
            None => div().child(text(13., theme::TEXT_3, self.tr("hoyo.loading"))),
        };
        let hair = || div().mx(px(20.)).h(px(1.)).bg(theme::color(theme::BORDER));

        card()
            .child(header)
            .child(div().px(px(20.)).py(px(14.)).child(body))
            .children(error.map(|(k, m)| {
                div()
                    .px(px(20.))
                    .pb(px(14.))
                    .child(self.hoyo_error_line(k, &m))
            }))
            .child(hair())
            .child(self.hoyo_checkin_rows(index, game, g, cx))
            .child(hair())
            .child(self.hoyo_notify_rows(index, game, g, cx))
    }

    /// Stamina on the left, the smaller numbers on the right.
    fn hoyo_note_body(
        &self,
        game: &'static HoyolabGame,
        _g: &HoyolabGameStatus,
        note: &Note,
        now: u64,
    ) -> Div {
        let max = note.stamina.1;
        let cur = note.stamina_at(now).min(max);
        let color = stamina_color(cur, max);
        let ratio = if max == 0 {
            0.
        } else {
            cur as f32 / max as f32
        };
        let left = note.full_at.map(|t| t.saturating_sub(now)).unwrap_or(0);
        let countdown = if cur >= max || left == 0 {
            text(13., theme::WARN, self.tr("hoyo.full"))
        } else {
            text(
                13.,
                theme::TEXT_2,
                self.trf("hoyo.full_in", &[("t", &duration_text(left))]),
            )
        };
        let stamina = div()
            .flex_1()
            .min_w_0()
            .flex()
            .flex_col()
            .gap(px(10.))
            .child(overline(&self.tr(&format!("hoyo.stamina.{}", game.key))))
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_baseline()
                    .gap(px(6.))
                    .child(mono(cur.to_string(), 34., theme::TEXT))
                    .child(mono(format!("/ {max}"), 15., theme::TEXT_3)),
            )
            .child(
                div()
                    .relative()
                    .w_full()
                    .h(px(10.))
                    .rounded_full()
                    .bg(theme::color(theme::SURFACE_3))
                    .child(
                        div()
                            .absolute()
                            .left_0()
                            .top_0()
                            .h_full()
                            .w(relative(ratio.clamp(0., 1.)))
                            .rounded_full()
                            .bg(theme::color(color)),
                    ),
            )
            .child(countdown)
            .children(note.reserve.map(|(c, m)| {
                div()
                    .flex()
                    .flex_row()
                    .items_baseline()
                    .gap(px(8.))
                    .child(text(12., theme::TEXT_3, self.tr("hoyo.reserve")))
                    .child(mono(format!("{c} / {m}"), 13., theme::TEXT_2))
            }));

        let mut rows: Vec<(String, String, u32)> = Vec::new();
        if let Some((done, total)) = note.daily {
            let c = if done >= total {
                theme::LIVE
            } else {
                theme::TEXT
            };
            rows.push((self.tr("hoyo.daily"), format!("{done}/{total}"), c));
        }
        if !note.expeditions.is_empty() {
            let total = note.expeditions.len();
            let done = note.expeditions.iter().filter(|e| e.done).count();
            let longest = note
                .expeditions
                .iter()
                .filter(|e| !e.done)
                .map(|e| (note.raw_ok_at + e.remaining_secs).saturating_sub(now))
                .max();
            let (value, c) = match longest {
                Some(secs) => (
                    self.trf(
                        "hoyo.exp.value",
                        &[
                            ("done", &done.to_string()),
                            ("total", &total.to_string()),
                            ("t", &duration_text(secs)),
                        ],
                    ),
                    theme::TEXT,
                ),
                None => (
                    self.trf(
                        "hoyo.exp.done",
                        &[("done", &done.to_string()), ("total", &total.to_string())],
                    ),
                    theme::LIVE,
                ),
            };
            rows.push((self.tr("hoyo.expeditions"), value, c));
        }
        rows.extend(note.extras.iter().map(|e| self.hoyo_extra_row(e, now)));
        let details = div()
            .w(px(300.))
            .flex_none()
            .flex()
            .flex_col()
            .gap(px(4.))
            .children(rows.into_iter().map(|(label, value, c)| {
                div()
                    .h(px(34.))
                    .px(px(12.))
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(12.))
                    .rounded(px(8.))
                    .bg(theme::color(theme::SURFACE_2))
                    .child(div().flex_1().min_w_0().truncate().child(text(
                        12.,
                        theme::TEXT_3,
                        label,
                    )))
                    .child(div().flex_none().child(mono(value, 13., c)))
            }));

        div()
            .flex()
            .flex_row()
            .gap(px(32.))
            .child(stamina)
            .child(details)
    }

    fn hoyo_extra_row(&self, extra: &Extra, now: u64) -> (String, String, u32) {
        let frac = |c: &u32, m: &u32| format!("{c}/{m}");
        match extra {
            Extra::RealmCurrency { cur, max, .. } => {
                (self.tr("hoyo.extra.realm"), frac(cur, max), theme::TEXT)
            }
            Extra::Transformer { ready_at } => {
                let (value, c) = if *ready_at <= now {
                    (self.tr("hoyo.ready"), theme::LIVE)
                } else {
                    (
                        self.trf("hoyo.in", &[("t", &duration_text(*ready_at - now))]),
                        theme::TEXT,
                    )
                };
                (self.tr("hoyo.extra.transformer"), value, c)
            }
            Extra::ResinDiscounts { left, max } => (
                self.tr("hoyo.extra.discounts"),
                frac(left, max),
                theme::TEXT,
            ),
            Extra::EchoOfWar { left, max } => {
                (self.tr("hoyo.extra.echo"), frac(left, max), theme::TEXT)
            }
            Extra::SimulatedUniverse { cur, max } => {
                (self.tr("hoyo.extra.simuni"), frac(cur, max), theme::TEXT)
            }
            Extra::VideoStore { state } => (
                self.tr("hoyo.extra.video"),
                state.strip_prefix("SaleState").unwrap_or(state).to_string(),
                theme::TEXT,
            ),
            Extra::ScratchCard { done } => (
                self.tr("hoyo.extra.scratch"),
                self.tr(if *done { "hoyo.done" } else { "hoyo.not_done" }),
                if *done { theme::LIVE } else { theme::TEXT },
            ),
            Extra::Bounty { cur, max } => {
                (self.tr("hoyo.extra.bounty"), frac(cur, max), theme::TEXT)
            }
        }
    }

    /// Status line, Check in now / Open check-in page, auto switch and its warning.
    fn hoyo_checkin_rows(
        &self,
        index: usize,
        game: &'static HoyolabGame,
        g: &HoyolabGameStatus,
        cx: &mut Context<Self>,
    ) -> Div {
        let key = game.key;
        let (line, color) = self.hoyo_checkin_line(g);
        let needs_page =
            g.checkin_today && matches!(g.checkin, Some((_, CheckInResult::NeedsVerification)));
        let mut now_btn = pill_button(
            ("hoyo-ck-now", index),
            Some("check"),
            &self.tr("hoyo.ck.now"),
        );
        if g.checkin_busy {
            now_btn = now_btn.opacity(0.45);
        } else {
            now_btn = now_btn.on_click(cx.listener(move |this, _, _, _| this.hoyo_check_in(key)));
        }
        let controls = div()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(8.))
            .when(needs_page, |d| {
                d.child(
                    pill_button(
                        ("hoyo-ck-open", index),
                        Some("folder-open"),
                        &self.tr("hoyo.ck.open"),
                    )
                    .on_click(cx.listener(move |this, _, _, _| this.hoyo_open_check_in(key))),
                )
            })
            .child(now_btn);
        let row = div()
            .min_h(px(60.))
            .px(px(20.))
            .py(px(12.))
            .flex()
            .flex_row()
            .items_center()
            .justify_between()
            .gap(px(24.))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap(px(3.))
                    .child(div().text_size(px(14.)).child(self.tr("hoyo.checkin")))
                    .child(text(12., color, line).line_height(px(18.))),
            )
            .child(div().flex_none().child(controls));
        let auto = Switch::new(("hoyo-auto", index))
            .checked(g.config.auto_checkin)
            .color(theme::color(theme::ACCENT))
            .on_change(cx.listener(move |this, v: &bool, _, cx| {
                this.hoyo_edit_config(key, |c| c.auto_checkin = *v);
                cx.notify();
            }));
        div()
            .flex()
            .flex_col()
            .child(row)
            .child(self.hairline())
            .child(self.setting_row(&self.tr("hoyo.auto"), Some(self.tr("hoyo.auto.note")), auto))
    }

    fn hoyo_checkin_line(&self, g: &HoyolabGameStatus) -> (String, u32) {
        if g.checkin_busy {
            return (self.tr("hoyo.ck.busy"), theme::TEXT_2);
        }
        if let Some(err) = self.hoyo.checkin_failed.get(g.game) {
            return (
                self.trf("hoyo.ck.failed", &[("err", &short(err))]),
                theme::DANGER,
            );
        }
        match &g.checkin {
            Some((date, result)) if g.checkin_today => match result {
                CheckInResult::Done { .. } => {
                    (self.trf("hoyo.ck.done", &[("date", date)]), theme::LIVE)
                }
                CheckInResult::AlreadyDone => (
                    self.trf("hoyo.ck.already", &[("date", date)]),
                    theme::TEXT_2,
                ),
                CheckInResult::NeedsVerification => (self.tr("hoyo.ck.verify"), theme::WARN),
                CheckInResult::CookieExpired => (self.tr("hoyo.ck.expired"), theme::DANGER),
                CheckInResult::Failed(e) => (
                    self.trf("hoyo.ck.failed", &[("err", &short(e))]),
                    theme::DANGER,
                ),
            },
            Some((date, _)) => (
                self.trf("hoyo.ck.none_last", &[("date", date)]),
                theme::TEXT_3,
            ),
            None => (self.tr("hoyo.ck.none"), theme::TEXT_3),
        }
    }

    /// Stamina threshold, expeditions and daily reminder.
    fn hoyo_notify_rows(
        &self,
        index: usize,
        game: &'static HoyolabGame,
        g: &HoyolabGameStatus,
        cx: &mut Context<Self>,
    ) -> Div {
        let key = game.key;
        let cfg = &g.config;
        let threshold = cfg.threshold_for(game);
        let step = |id: &'static str, label: &'static str, up: bool, cx: &mut Context<Self>| {
            div()
                .id((id, index))
                .size(px(28.))
                .flex()
                .flex_none()
                .items_center()
                .justify_center()
                .rounded(px(8.))
                .bg(theme::color(theme::SURFACE_2))
                .text_size(px(15.))
                .text_color(theme::color(theme::TEXT))
                .cursor_pointer()
                .hover(|s| s.bg(theme::color(theme::SURFACE_3)))
                .child(label)
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.hoyo_edit_config(key, |c| {
                        let now = c.threshold_for(game);
                        let next = if up {
                            now + THRESHOLD_STEP
                        } else {
                            now.saturating_sub(THRESHOLD_STEP)
                        };
                        c.threshold = Some(next.clamp(THRESHOLD_STEP, game.stamina_max));
                    });
                    cx.notify();
                }))
        };
        let stamina_switch = Switch::new(("hoyo-n-stamina", index))
            .checked(cfg.notify_stamina)
            .color(theme::color(theme::ACCENT))
            .on_change(cx.listener(move |this, v: &bool, _, cx| {
                this.hoyo_edit_config(key, |c| c.notify_stamina = *v);
                cx.notify();
            }));
        let stamina_control = div()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(10.))
            .when(cfg.notify_stamina, |d| {
                d.child(step("hoyo-th-down", "\u{2212}", false, cx))
                    .child(div().w(px(64.)).flex().justify_center().child(mono(
                        format!("{threshold}/{}", game.stamina_max),
                        13.,
                        theme::TEXT,
                    )))
                    .child(step("hoyo-th-up", "+", true, cx))
            })
            .child(stamina_switch);
        let exp_switch = Switch::new(("hoyo-n-exp", index))
            .checked(cfg.notify_expeditions)
            .color(theme::color(theme::ACCENT))
            .on_change(cx.listener(move |this, v: &bool, _, cx| {
                this.hoyo_edit_config(key, |c| c.notify_expeditions = *v);
                cx.notify();
            }));
        let daily_switch = Switch::new(("hoyo-n-daily", index))
            .checked(cfg.daily_reminder)
            .color(theme::color(theme::ACCENT))
            .on_change(cx.listener(move |this, v: &bool, _, cx| {
                this.hoyo_edit_config(key, |c| c.daily_reminder = *v);
                cx.notify();
            }));
        let hair = || div().mx(px(20.)).h(px(1.)).bg(theme::color(theme::BORDER));
        div()
            .flex()
            .flex_col()
            .pb(px(6.))
            .child(
                div()
                    .px(px(20.))
                    .pt(px(14.))
                    .child(overline(&self.tr("hoyo.notify"))),
            )
            .child(self.setting_row(&self.tr("hoyo.n.stamina"), None, stamina_control))
            .child(hair())
            .child(self.setting_row(&self.tr("hoyo.n.exp"), None, exp_switch))
            .child(hair())
            .child(self.setting_row(&self.tr("hoyo.n.daily"), None, daily_switch))
    }
}
