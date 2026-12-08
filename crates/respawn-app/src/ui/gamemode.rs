//! Game Mode page: master switch, power plan, HDR, and the close / throttle app lists.

use gpui_kit::component::switch::Switch;
use gpui_kit::prelude::*;
use gpui_kit::*;
use respawn_core::gamemode::norm_exe;
use respawn_core::{GameModeConfig, HdrChoice, blocked_reason};

use super::widgets::{
    ClickHandler, Segment, card, icon, icon_button, live_dot, mono, overline, pill_button,
    segmented,
};
use crate::app::{AppList, GmList, RespawnApp};
use crate::theme;

fn same_guid(a: &str, b: &str) -> bool {
    a.trim_matches(['{', '}'])
        .eq_ignore_ascii_case(b.trim_matches(['{', '}']))
}

impl RespawnApp {
    fn experimental_badge(&self) -> Div {
        div()
            .h(px(20.))
            .px(px(8.))
            .flex()
            .items_center()
            .rounded_full()
            .bg(theme::color(theme::SURFACE_3))
            .text_size(px(11.))
            .font_weight(FontWeight::SEMIBOLD)
            .text_color(theme::color(theme::TEXT_2))
            .child(self.tr("gm.experimental"))
    }

    fn gm_status_row(&self, cx: &mut Context<Self>) -> Div {
        let (key, live) = match (self.gm_active, self.gm_manual, self.game_mode.enabled) {
            (true, true, _) => ("gm.status_try", true),
            (true, false, _) => ("gm.status_game", true),
            (false, _, true) => ("gm.status_ready", false),
            (false, _, false) => ("gm.status_off", false),
        };
        let button = if self.gm_active && self.gm_manual {
            Some(
                pill_button("gm-stop", Some("x"), &self.tr("gm.stop"))
                    .on_click(cx.listener(|this, _, _, cx| this.game_mode_try(false, cx)))
                    .into_any_element(),
            )
        } else if !self.gm_active {
            Some(
                pill_button("gm-try", Some("play"), &self.tr("gm.try"))
                    .on_click(cx.listener(|this, _, _, cx| this.game_mode_try(true, cx)))
                    .into_any_element(),
            )
        } else {
            None
        };
        div()
            .min_h(px(60.))
            .px(px(20.))
            .py(px(12.))
            .flex()
            .flex_row()
            .items_center()
            .justify_between()
            .gap(px(16.))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(10.))
                    .when(live, |d| d.child(live_dot(8.)))
                    .child(
                        div()
                            .text_size(px(13.))
                            .text_color(theme::color(if live {
                                theme::LIVE
                            } else {
                                theme::TEXT_2
                            }))
                            .child(self.tr(key)),
                    ),
            )
            .children(button)
    }

    fn power_row(&self, cx: &mut Context<Self>) -> Div {
        let current = self.game_mode.power_plan.clone();
        let name = current.as_deref().map_or_else(
            || self.tr("gm.keep"),
            |guid| {
                self.sys
                    .power_plans
                    .iter()
                    .find(|p| same_guid(&p.guid, guid))
                    .map_or_else(|| guid.to_string(), |p| p.name.clone())
            },
        );
        let mut options: Vec<(String, bool, ClickHandler)> = vec![(
            self.tr("gm.keep"),
            current.is_none(),
            Box::new(cx.listener(|this, _, _, cx| this.set_power_plan(None, cx))),
        )];
        for p in &self.sys.power_plans {
            let guid = p.guid.clone();
            let selected = current.as_deref().is_some_and(|c| same_guid(c, &p.guid));
            options.push((
                p.name.clone(),
                selected,
                Box::new(
                    cx.listener(move |this, _, _, cx| this.set_power_plan(Some(guid.clone()), cx)),
                ),
            ));
        }
        let picker = self.picker(
            "gm-pick-power",
            name,
            self.gm_open == Some(GmList::Power),
            Box::new(cx.listener(|this, _, _, cx| this.set_gm_open(GmList::Power, cx))),
            options,
        );
        self.setting_row(
            &self.tr("gm.power"),
            Some(self.tr("gm.power_note")),
            div().w(px(280.)).child(picker),
        )
    }

    fn hdr_section(&self, cx: &mut Context<Self>) -> Div {
        let supported: Vec<(String, String)> = self
            .sys
            .displays
            .iter()
            .filter(|d| d.hdr_supported)
            .map(|d| (d.id.clone(), d.name.clone()))
            .collect();
        let choice = self.game_mode.hdr;
        let seg = |c: HdrChoice, key: &str, cx: &mut Context<Self>| Segment {
            label: self.tr(key).into(),
            selected: choice == c,
            on_click: Box::new(cx.listener(move |this, _, _, cx| this.set_hdr(c, cx))),
        };
        let control = if supported.is_empty() {
            self.experimental_badge().into_any_element()
        } else {
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap(px(12.))
                .child(self.experimental_badge())
                .child(segmented(
                    "gm-hdr",
                    vec![
                        seg(HdrChoice::Keep, "gm.hdr_keep", cx),
                        seg(HdrChoice::On, "gm.hdr_on", cx),
                        seg(HdrChoice::Off, "gm.hdr_off", cx),
                    ],
                    32.,
                    false,
                ))
                .into_any_element()
        };
        let note = if supported.is_empty() {
            self.tr("gm.hdr_none")
        } else {
            self.tr("gm.hdr_note")
        };
        let mut section = div().flex().flex_col().child(self.setting_row(
            &self.tr("gm.hdr"),
            Some(note),
            control,
        ));
        if supported.len() > 1 && choice != HdrChoice::Keep {
            let chosen = &self.game_mode.hdr_displays;
            let chips = supported.iter().enumerate().map(|(i, (id, name))| {
                let on = chosen.is_empty() || chosen.contains(id);
                let id = id.clone();
                div()
                    .id(("gm-display", i))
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
                    .when(on, |d| {
                        d.bg(theme::color(theme::SURFACE_3))
                            .text_color(theme::color(theme::TEXT))
                    })
                    .when(!on, |d| {
                        d.bg(theme::color(theme::SURFACE_2))
                            .text_color(theme::color(theme::TEXT_2))
                            .hover(|s| s.bg(theme::color(theme::SURFACE_3)))
                    })
                    .on_click(cx.listener(move |this, _, _, cx| this.toggle_hdr_display(&id, cx)))
                    .when(on, |d| {
                        d.child(icon("check", 13., theme::color(theme::TEXT)))
                    })
                    .child(name.clone())
            });
            section = section.child(self.hairline()).child(
                div()
                    .px(px(20.))
                    .py(px(14.))
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(12.))
                    .child(
                        div()
                            .text_size(px(14.))
                            .text_color(theme::color(theme::TEXT))
                            .child(self.tr("gm.hdr_displays")),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .flex_wrap()
                            .gap(px(8.))
                            .children(chips),
                    ),
            );
        }
        section
    }

    /// Title, note, the chosen apps with a remove button, and the two ways to add one.
    fn app_list(&self, list: AppList, cx: &mut Context<Self>) -> Div {
        let (title_key, note_key, row_id, pick_id, pick, apps, input) = match list {
            AppList::Close => (
                "gm.close_apps",
                "gm.close_note",
                "gm-close-row",
                "gm-pick-close",
                GmList::CloseApp,
                &self.game_mode.close_apps,
                self.inputs.as_ref().map(|i| &i.gm_close),
            ),
            AppList::Throttle => (
                "gm.throttle",
                "gm.throttle_note",
                "gm-throttle-row",
                "gm-pick-throttle",
                GmList::ThrottleApp,
                &self.game_mode.throttle_apps,
                self.inputs.as_ref().map(|i| &i.gm_throttle),
            ),
        };
        let rows = apps.iter().enumerate().map(|(i, exe)| {
            let label = self.app_label(exe);
            let show_exe = norm_exe(&label) != norm_exe(exe);
            div()
                .id((row_id, i))
                .h(px(40.))
                .pl(px(12.))
                .pr(px(4.))
                .flex()
                .flex_row()
                .items_center()
                .justify_between()
                .gap(px(8.))
                .rounded(px(10.))
                .bg(theme::color(theme::SURFACE_2))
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
                                .truncate()
                                .text_size(px(13.))
                                .text_color(theme::color(theme::TEXT))
                                .child(label),
                        )
                        .when(show_exe, |d| d.child(mono(exe.clone(), 12., theme::TEXT_3))),
                )
                .child(
                    icon_button(
                        ("gm-del", i + if list == AppList::Close { 0 } else { 1000 }),
                        "x",
                        12.,
                        theme::TEXT_3,
                    )
                    .on_click(cx.listener(move |this, _, _, cx| this.remove_gm_app(list, i, cx))),
                )
        });

        // Open apps that are not listed yet and may be touched at all.
        let mut seen: Vec<String> = Vec::new();
        let options: Vec<(String, bool, ClickHandler)> = self
            .sys
            .ui_view()
            .processes
            .iter()
            .filter(|p| {
                blocked_reason(&p.exe_name).is_none()
                    && !apps.iter().any(|a| norm_exe(a) == norm_exe(&p.exe_name))
            })
            .filter(|p| {
                let fresh = !seen.contains(&p.exe_name);
                seen.push(p.exe_name.clone());
                fresh
            })
            .map(|p| {
                let exe = p.exe_name.clone();
                let label = format!("{} ({exe})", self.app_label(&exe));
                let handler: ClickHandler = Box::new(cx.listener(move |this, _, _, cx| {
                    this.add_gm_app(list, &exe, cx);
                }));
                (label, false, handler)
            })
            .collect();
        let empty_options = options.is_empty();
        let picker = self.picker(
            pick_id,
            self.tr("gm.add_open"),
            self.gm_open == Some(pick) && !empty_options,
            Box::new(cx.listener(move |this, _, _, cx| this.set_gm_open(pick, cx))),
            options,
        );
        div()
            .p(px(20.))
            .flex()
            .flex_col()
            .gap(px(12.))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(3.))
                    .child(
                        div()
                            .text_size(px(14.))
                            .text_color(theme::color(theme::TEXT))
                            .child(self.tr(title_key)),
                    )
                    .child(
                        div()
                            .text_size(px(12.))
                            .text_color(theme::color(theme::TEXT_3))
                            .child(self.tr(note_key)),
                    ),
            )
            .child(div().flex().flex_col().gap(px(6.)).children(rows))
            .when(apps.is_empty(), |d| {
                d.child(
                    div()
                        .text_size(px(12.))
                        .text_color(theme::color(theme::TEXT_3))
                        .child(self.tr("gm.empty_list")),
                )
            })
            .child(picker)
            .when(empty_options, |d| {
                d.child(
                    div()
                        .text_size(px(11.))
                        .text_color(theme::color(theme::TEXT_3))
                        .child(self.tr("gm.none_open")),
                )
            })
            .child(self.field(input))
    }

    pub(super) fn game_mode_page(&mut self, cx: &mut Context<Self>) -> impl IntoElement {
        let GameModeConfig {
            enabled,
            reopen_closed,
            ..
        } = self.game_mode;
        let master = Switch::new("gm-enabled")
            .checked(enabled)
            .color(theme::color(theme::ACCENT))
            .on_change(cx.listener(|this, v: &bool, _, cx| {
                let v = *v;
                this.edit_game_mode(cx, |c| c.enabled = v)
            }));
        let top = card()
            .child(self.setting_row(
                &self.tr("gm.master"),
                Some(self.tr("gm.master_note")),
                master,
            ))
            .child(self.hairline())
            .child(self.gm_status_row(cx));
        let system = card()
            .child(self.power_row(cx))
            .child(self.hairline())
            .child(self.hdr_section(cx));
        let reopen = Switch::new("gm-reopen")
            .checked(reopen_closed)
            .color(theme::color(theme::ACCENT))
            .on_change(cx.listener(|this, v: &bool, _, cx| {
                let v = *v;
                this.edit_game_mode(cx, |c| c.reopen_closed = v)
            }));
        let close = card()
            .child(self.app_list(AppList::Close, cx))
            .child(self.hairline())
            .child(self.setting_row(
                &self.tr("gm.reopen"),
                Some(self.tr("gm.reopen_note")),
                reopen,
            ));
        let throttle = card().child(self.app_list(AppList::Throttle, cx));
        let section = |key: &str, body: Div| {
            div()
                .flex()
                .flex_col()
                .gap(px(12.))
                .child(overline(&self.tr(key)))
                .child(body)
        };
        div()
            .id("gm-page")
            .size_full()
            .overflow_y_scroll()
            .track_scroll(&self.page_scroll)
            .p(px(24.))
            .child(
                div()
                    .max_w(px(760.))
                    .flex()
                    .flex_col()
                    .gap(px(24.))
                    .child(section("gm.overline", top))
                    .child(section("gm.display", system))
                    .child(section("gm.close_apps", close))
                    .child(section("gm.throttle", throttle)),
            )
    }
}
