//! Audio page: output devices, live mixer, profile list, and the profile editor panel.

use std::rc::Rc;

use gpui_kit::component::input::Input;
use gpui_kit::component::switch::Switch;
use gpui_kit::prelude::*;
use gpui_kit::*;
use respawn_core::{AudioProfile, Flow, Trigger};

use super::PANEL_W;
use super::widgets::{
    ChangeFn, ClickHandler, ReleaseFn, Segment, card, icon, icon_button, live_dot, mono, overline,
    pill_button, segmented, slider, slider_key,
};
use crate::app::{EditorPick, RespawnApp};
use crate::theme;

/// `discord.exe` -> `Discord` when the mixer does not know a nicer name.
fn pretty_exe(exe: &str) -> String {
    let stem = exe.strip_suffix(".exe").unwrap_or(exe);
    let mut chars = stem.chars();
    chars
        .next()
        .map(|c| c.to_uppercase().collect::<String>() + chars.as_str())
        .unwrap_or_default()
}

fn percent(v: f32) -> String {
    format!("{}", (v * 100.0).round() as i32)
}

impl RespawnApp {
    pub(super) fn app_label(&self, exe: &str) -> String {
        self.audio
            .sessions
            .iter()
            .find(|s| s.exe_name == exe)
            .map(|s| s.display_name.clone())
            .filter(|n| !n.is_empty())
            .unwrap_or_else(|| pretty_exe(exe))
    }

    fn device_name(&self, id: &str) -> String {
        self.audio
            .devices
            .iter()
            .find(|d| d.id == id)
            .map_or_else(|| id.to_string(), |d| d.name.clone())
    }

    fn trigger_label(&self, trigger: &Trigger) -> String {
        match trigger {
            Trigger::Game(id) => self.library.get(id).map_or_else(
                || id.as_str().to_string(),
                |g| self.library.display_title(g).to_string(),
            ),
            Trigger::Exe(e) if e.is_empty() => self.tr("editor.no_trigger"),
            Trigger::Exe(e) => e.clone(),
        }
    }

    fn device_pills(&self, flow: Flow, cx: &mut Context<Self>) -> Div {
        let pills = self
            .audio
            .devices
            .iter()
            .filter(|d| d.flow == flow)
            .enumerate()
            .map(|(i, d)| {
                let id = d.id.clone();
                let is_default = d.is_default;
                div()
                    .id((if flow == Flow::Render { "out" } else { "in" }, i))
                    .h(px(36.))
                    .px(px(16.))
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(8.))
                    .rounded_full()
                    .cursor_pointer()
                    .text_size(px(13.))
                    .font_weight(FontWeight::MEDIUM)
                    .when(is_default, |s| {
                        s.bg(theme::color(theme::SURFACE_3))
                            .text_color(theme::color(theme::TEXT))
                    })
                    .when(!is_default, |s| {
                        s.bg(theme::color(theme::SURFACE))
                            .text_color(theme::color(theme::TEXT_2))
                            .hover(|s| s.bg(theme::color(theme::SURFACE_2)))
                    })
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.set_default_device(&id, flow);
                        cx.notify();
                    }))
                    .when(is_default, |s| s.child(live_dot(8.)))
                    .child(d.name.clone())
                    .when(is_default, |s| {
                        s.child(
                            div()
                                .text_size(px(11.))
                                .text_color(theme::color(theme::TEXT_3))
                                .child(self.tr("audio.default")),
                        )
                    })
            });
        div()
            .flex()
            .flex_row()
            .flex_wrap()
            .gap(px(8.))
            .children(pills)
    }

    fn mixer(&self, cx: &mut Context<Self>) -> Div {
        let mut seen = Vec::new();
        let sessions: Vec<_> = self
            .audio
            .sessions
            .iter()
            .filter(|s| {
                let fresh = !seen.contains(&s.exe_name);
                seen.push(s.exe_name.clone());
                fresh
            })
            .collect();
        if sessions.is_empty() {
            return card().p(px(20.)).child(
                div()
                    .text_size(px(13.))
                    .text_color(theme::color(theme::TEXT_3))
                    .child(self.tr("audio.mixer_empty")),
            );
        }
        let me = cx.entity();
        card()
            .py(px(6.))
            .children(sessions.into_iter().enumerate().map(|(i, s)| {
                let exe = s.exe_name.clone();
                let name = if s.display_name.is_empty() {
                    pretty_exe(&exe)
                } else {
                    s.display_name.clone()
                };
                let (volume, muted) = (s.volume, s.muted);
                let change: ChangeFn = {
                    let (me, exe) = (me.clone(), exe.clone());
                    Rc::new(move |r, _, cx| {
                        me.update(cx, |app, cx| {
                            app.set_session_volume(&exe, r);
                            cx.notify();
                        })
                    })
                };
                let release: ReleaseFn = {
                    let (me, exe) = (me.clone(), exe.clone());
                    Rc::new(move |_, cx| me.update(cx, |app, _| app.finish_session_volume(&exe)))
                };
                let mute_exe = exe.clone();
                div()
                    .id(("mix", i))
                    .h(px(56.))
                    .px(px(16.))
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(14.))
                    .child(
                        div()
                            .size(px(32.))
                            .flex_none()
                            .flex()
                            .items_center()
                            .justify_center()
                            .rounded(px(8.))
                            .bg(theme::color(theme::SURFACE_2))
                            .text_size(px(13.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(theme::color(theme::TEXT_2))
                            .child(
                                name.chars()
                                    .next()
                                    .map(|c| c.to_uppercase().to_string())
                                    .unwrap_or_default(),
                            ),
                    )
                    .child(
                        div()
                            .w(px(150.))
                            .flex_none()
                            .flex()
                            .flex_col()
                            .child(
                                div()
                                    .truncate()
                                    .text_size(px(14.))
                                    .text_color(theme::color(theme::TEXT))
                                    .child(name),
                            )
                            .child(mono(exe.clone(), 11., theme::TEXT_3).truncate()),
                    )
                    .child(div().flex_1().child(slider(
                        ("mix-slider", i),
                        slider_key(&format!("mix:{exe}")),
                        volume,
                        muted,
                        change,
                        release,
                    )))
                    .child(
                        div()
                            .w(px(36.))
                            .flex_none()
                            .flex()
                            .justify_end()
                            .child(mono(
                                percent(volume),
                                13.,
                                if muted { theme::TEXT_3 } else { theme::TEXT },
                            )),
                    )
                    .child(
                        icon_button(
                            ("mix-mute", i),
                            if muted { "volume-x" } else { "volume-2" },
                            16.,
                            if muted { theme::DANGER } else { theme::TEXT_2 },
                        )
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.toggle_session_mute(&mute_exe);
                            cx.notify();
                        })),
                    )
            }))
    }

    fn profile_summary(&self, p: &AudioProfile) -> String {
        let mut parts = vec![format!(
            "{}: {}",
            self.tr("audio.trigger"),
            self.trigger_label(&p.trigger)
        )];
        parts.push(format!(
            "{}: {}",
            self.tr("audio.output"),
            p.output
                .as_deref()
                .map_or_else(|| self.tr("editor.keep"), |d| self.device_name(d))
        ));
        if let Some(v) = p.volumes.first() {
            let mut s = format!("{} {}%", self.app_label(&v.exe_name), percent(v.volume));
            if p.volumes.len() > 1 {
                s.push_str(&format!(" +{}", p.volumes.len() - 1));
            }
            parts.push(s);
        }
        parts.join(" \u{b7} ")
    }

    fn profile_card(&self, i: usize, p: &AudioProfile, cx: &mut Context<Self>) -> impl IntoElement {
        let editing = self.editor.as_ref().is_some_and(|e| e.id == p.id);
        let active = self.active_profiles.contains(&p.id);
        let (open_id, switch_id) = (p.id.clone(), p.id.clone());
        div()
            .id(("profile", i))
            .w_full()
            .rounded(px(14.))
            .border_2()
            .border_color(if editing {
                theme::color(theme::ACCENT)
            } else {
                theme::color(theme::SURFACE)
            })
            .bg(theme::color(theme::SURFACE))
            .hover(|s| s.bg(theme::color(theme::SURFACE_2)))
            .flex()
            .flex_row()
            .items_center()
            .child(
                div()
                    .id(("profile-open", i))
                    .flex_1()
                    .min_w_0()
                    .px(px(18.))
                    .py(px(14.))
                    .flex()
                    .flex_col()
                    .gap(px(5.))
                    .cursor_pointer()
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.open_editor(&open_id, window, cx)
                    }))
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(px(10.))
                            .child(
                                div()
                                    .truncate()
                                    .text_size(px(15.))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(theme::color(if p.enabled {
                                        theme::TEXT
                                    } else {
                                        theme::TEXT_3
                                    }))
                                    .child(p.name.clone()),
                            )
                            .when(active, |d| {
                                d.child(live_dot(8.)).child(
                                    div()
                                        .text_size(px(12.))
                                        .text_color(theme::color(theme::LIVE))
                                        .child(self.tr("audio.active")),
                                )
                            }),
                    )
                    .child(
                        div()
                            .truncate()
                            .text_size(px(12.))
                            .text_color(theme::color(theme::TEXT_3))
                            .child(self.profile_summary(p)),
                    ),
            )
            .child(
                div().pr(px(18.)).child(
                    Switch::new(("profile-switch", i))
                        .checked(p.enabled)
                        .color(theme::color(theme::ACCENT))
                        .on_change(cx.listener(move |this, v: &bool, _, cx| {
                            this.set_profile_enabled(&switch_id, *v, cx)
                        })),
                ),
            )
    }

    pub(super) fn audio_page(&mut self, cx: &mut Context<Self>) -> impl IntoElement {
        let mixer = self.mixer(cx);
        let cards: Vec<AnyElement> = self
            .profiles
            .iter()
            .enumerate()
            .map(|(i, p)| self.profile_card(i, p, cx).into_any_element())
            .collect();
        let has_input = self.audio.devices.iter().any(|d| d.flow == Flow::Capture);
        div()
            .id("audio-page")
            .size_full()
            .overflow_y_scroll()
            .track_scroll(&self.page_scroll)
            .p(px(24.))
            .flex()
            .flex_col()
            .gap(px(28.))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(12.))
                    .child(overline(&self.tr("audio.outputs")))
                    .child(self.device_pills(Flow::Render, cx)),
            )
            .when(has_input, |d| {
                d.child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(12.))
                        .child(overline(&self.tr("audio.inputs")))
                        .child(self.device_pills(Flow::Capture, cx)),
                )
            })
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(12.))
                    .child(overline(&self.tr("audio.mixer")))
                    .child(mixer),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(12.))
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .justify_between()
                            .child(overline(&self.tr("audio.profiles")))
                            .child(
                                pill_button(
                                    "new-profile",
                                    Some("plus"),
                                    &self.tr("audio.new_profile"),
                                )
                                .on_click(
                                    cx.listener(|this, _, window, cx| this.new_profile(window, cx)),
                                ),
                            ),
                    )
                    .child(div().flex().flex_col().gap(px(10.)).children(cards))
                    .when(self.profiles.is_empty(), |d| {
                        d.child(
                            div()
                                .text_size(px(13.))
                                .text_color(theme::color(theme::TEXT_3))
                                .child(self.tr("audio.no_profiles")),
                        )
                    }),
            )
    }

    /// A button that opens an inline list of choices; `options` are `(label, selected, handler)`.
    pub(super) fn picker(
        &self,
        id: &'static str,
        current: String,
        open: bool,
        on_toggle: ClickHandler,
        options: Vec<(String, bool, ClickHandler)>,
    ) -> Div {
        let toggle = div()
            .id(id)
            .h(px(40.))
            .px(px(12.))
            .flex()
            .flex_row()
            .items_center()
            .justify_between()
            .gap(px(8.))
            .rounded(px(10.))
            .bg(theme::color(theme::SURFACE_2))
            .cursor_pointer()
            .hover(|s| s.bg(theme::color(theme::SURFACE_3)))
            .on_click(on_toggle)
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_size(px(13.))
                    .text_color(theme::color(theme::TEXT))
                    .child(current),
            )
            .child(icon("chevron-down", 15., theme::color(theme::TEXT_3)));
        let list =
            div()
                .id((id, 1usize))
                .max_h(px(220.))
                .overflow_y_scroll()
                .p(px(4.))
                .rounded(px(10.))
                .bg(theme::color(theme::SURFACE_2))
                .flex()
                .flex_col()
                .children(options.into_iter().enumerate().map(
                    |(i, (label, selected, on_click))| {
                        div()
                            .id((id, 100 + i))
                            .h(px(34.))
                            .flex_none()
                            .px(px(10.))
                            .flex()
                            .flex_row()
                            .items_center()
                            .justify_between()
                            .gap(px(8.))
                            .rounded(px(7.))
                            .cursor_pointer()
                            .text_size(px(13.))
                            .text_color(theme::color(if selected {
                                theme::TEXT
                            } else {
                                theme::TEXT_2
                            }))
                            .hover(|s| s.bg(theme::color(theme::SURFACE_3)))
                            .on_click(on_click)
                            .child(div().min_w_0().truncate().child(label))
                            .when(selected, |d| {
                                d.child(icon("check", 14., theme::color(theme::TEXT)))
                            })
                    },
                ));
        div()
            .flex()
            .flex_col()
            .gap(px(6.))
            .child(toggle)
            .when(open, |d| d.child(list))
    }

    pub(super) fn field(
        &self,
        input: Option<&Entity<gpui_kit::component::input::InputState>>,
    ) -> Div {
        div()
            .h(px(40.))
            .px(px(12.))
            .flex()
            .items_center()
            .rounded(px(10.))
            .bg(theme::color(theme::SURFACE_2))
            .child(div().w_full().children(input.map(|input| {
                Input::new(input)
                    .appearance(false)
                    .bordered(false)
                    .focus_bordered(false)
            })))
    }

    fn device_picker(
        &self,
        flow: Flow,
        p: &AudioProfile,
        pick: EditorPick,
        open: bool,
        cx: &mut Context<Self>,
    ) -> Div {
        let (id, selected_id): (&'static str, Option<String>) = if flow == Flow::Render {
            ("pick-output", p.output.clone())
        } else {
            ("pick-input", p.input.clone())
        };
        let set = move |v: Option<String>| -> Box<dyn Fn(&mut AudioProfile)> {
            Box::new(move |p| {
                if flow == Flow::Render {
                    p.output = v.clone();
                } else {
                    p.input = v.clone();
                }
            })
        };
        let mut options: Vec<(String, bool, ClickHandler)> = Vec::new();
        let keep = set(None);
        options.push((
            self.tr("editor.keep"),
            selected_id.is_none(),
            Box::new(cx.listener(move |this, _, _, cx| {
                this.edit_profile(cx, |p| keep(p));
                this.set_editor_pick(None, cx);
            })),
        ));
        for d in self.audio.devices.iter().filter(|d| d.flow == flow) {
            let apply = set(Some(d.id.clone()));
            options.push((
                d.name.clone(),
                selected_id.as_deref() == Some(d.id.as_str()),
                Box::new(cx.listener(move |this, _, _, cx| {
                    this.edit_profile(cx, |p| apply(p));
                    this.set_editor_pick(None, cx);
                })),
            ));
        }
        let current = selected_id.map_or_else(|| self.tr("editor.keep"), |d| self.device_name(&d));
        self.picker(
            id,
            current,
            open,
            Box::new(cx.listener(move |this, _, _, cx| this.set_editor_pick(Some(pick), cx))),
            options,
        )
    }

    fn trigger_section(
        &self,
        p: &AudioProfile,
        pick: Option<EditorPick>,
        cx: &mut Context<Self>,
    ) -> Div {
        let is_game = matches!(p.trigger, Trigger::Game(_));
        let kind = segmented(
            "trigger-kind",
            vec![
                Segment {
                    label: self.tr("editor.trigger_game").into(),
                    selected: is_game,
                    on_click: Box::new(
                        cx.listener(|this, _, _, cx| this.set_trigger_kind_game(cx)),
                    ),
                },
                Segment {
                    label: self.tr("editor.trigger_app").into(),
                    selected: !is_game,
                    on_click: Box::new(
                        cx.listener(|this, _, window, cx| this.set_trigger_kind_exe(window, cx)),
                    ),
                },
            ],
            32.,
            true,
        );
        let body = match &p.trigger {
            Trigger::Game(current) => {
                let mut games: Vec<(String, respawn_core::GameId)> = self
                    .library
                    .games()
                    .iter()
                    .map(|g| (self.library.display_title(g).to_string(), g.id.clone()))
                    .collect();
                games.sort_by_key(|(t, _)| respawn_core::fold(t));
                let options = games
                    .into_iter()
                    .map(|(title, id)| {
                        let selected = &id == current;
                        let handler: ClickHandler =
                            Box::new(cx.listener(move |this, _, _, cx| {
                                this.set_trigger_game(id.clone(), cx)
                            }));
                        (title, selected, handler)
                    })
                    .collect();
                self.picker(
                    "pick-game",
                    self.trigger_label(&p.trigger),
                    pick == Some(EditorPick::TriggerGame),
                    Box::new(cx.listener(|this, _, _, cx| {
                        this.set_editor_pick(Some(EditorPick::TriggerGame), cx)
                    })),
                    options,
                )
            }
            Trigger::Exe(_) => div()
                .flex()
                .flex_col()
                .gap(px(6.))
                .child(self.field(self.inputs.as_ref().map(|i| &i.exe)))
                .child(
                    div()
                        .text_size(px(11.))
                        .text_color(theme::color(theme::TEXT_3))
                        .child(self.tr("editor.exe_hint")),
                ),
        };
        div()
            .flex()
            .flex_col()
            .gap(px(8.))
            .child(overline(&self.tr("editor.trigger")))
            .child(kind)
            .child(body)
    }

    fn apps_section(
        &self,
        p: &AudioProfile,
        pick: Option<EditorPick>,
        cx: &mut Context<Self>,
    ) -> Div {
        let me = cx.entity();
        let rows = p.volumes.iter().enumerate().map(|(i, v)| {
            let exe = v.exe_name.clone();
            let muted = v.muted == Some(true);
            let change: ChangeFn = {
                let me = me.clone();
                Rc::new(move |r, _, cx| {
                    me.update(cx, |app, cx| {
                        app.edit_profile_live(cx, |p| {
                            if let Some(v) = p.volumes.get_mut(i) {
                                v.volume = r;
                            }
                        })
                    })
                })
            };
            let release: ReleaseFn = {
                let me = me.clone();
                Rc::new(move |_, cx| me.update(cx, |app, _| app.finish_profile_edit()))
            };
            div()
                .id(("app-row", i))
                .p(px(12.))
                .flex()
                .flex_col()
                .gap(px(6.))
                .rounded(px(10.))
                .bg(theme::color(theme::SURFACE_2))
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .justify_between()
                        .child(
                            div()
                                .truncate()
                                .text_size(px(13.))
                                .text_color(theme::color(theme::TEXT))
                                .child(self.app_label(&exe)),
                        )
                        .child(
                            icon_button(("app-del", i), "x", 12., theme::TEXT_3).on_click(
                                cx.listener(move |this, _, _, cx| {
                                    this.edit_profile(cx, |p| {
                                        if i < p.volumes.len() {
                                            p.volumes.remove(i);
                                        }
                                    })
                                }),
                            ),
                        ),
                )
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap(px(10.))
                        .child(div().flex_1().child(slider(
                            ("app-slider", i),
                            slider_key(&format!("pv:{}:{exe}", p.id)),
                            v.volume,
                            muted,
                            change,
                            release,
                        )))
                        .child(div().w(px(30.)).flex().justify_end().child(mono(
                            percent(v.volume),
                            12.,
                            theme::TEXT,
                        )))
                        .child(
                            icon_button(
                                ("app-mute", i),
                                if muted { "volume-x" } else { "volume-2" },
                                15.,
                                if muted { theme::DANGER } else { theme::TEXT_2 },
                            )
                            .on_click(cx.listener(
                                move |this, _, _, cx| {
                                    this.edit_profile(cx, |p| {
                                        if let Some(v) = p.volumes.get_mut(i) {
                                            v.muted = if v.muted == Some(true) {
                                                None
                                            } else {
                                                Some(true)
                                            };
                                        }
                                    })
                                },
                            )),
                        ),
                )
        });
        let known: Vec<String> = {
            let mut seen: Vec<String> = Vec::new();
            for s in &self.audio.sessions {
                if !p.volumes.iter().any(|v| v.exe_name == s.exe_name)
                    && !seen.contains(&s.exe_name)
                {
                    seen.push(s.exe_name.clone());
                }
            }
            seen
        };
        let options = known
            .into_iter()
            .map(|exe| {
                let label = format!("{} ({exe})", self.app_label(&exe));
                let handler: ClickHandler =
                    Box::new(cx.listener(move |this, _, _, cx| this.add_profile_app(&exe, cx)));
                (label, false, handler)
            })
            .collect();
        div()
            .flex()
            .flex_col()
            .gap(px(8.))
            .child(overline(&self.tr("editor.apps")))
            .children(rows)
            .child(self.picker(
                "pick-app",
                self.tr("editor.add_app"),
                pick == Some(EditorPick::AddApp),
                Box::new(
                    cx.listener(|this, _, _, cx| {
                        this.set_editor_pick(Some(EditorPick::AddApp), cx)
                    }),
                ),
                options,
            ))
            .child(self.field(self.inputs.as_ref().map(|i| &i.app)))
    }

    pub(super) fn editor_panel(&mut self, cx: &mut Context<Self>) -> Option<Div> {
        let editor = self.editor.as_ref()?;
        let pick = editor.pick;
        let confirm = editor.confirm_delete;
        let p = self.profile(&editor.id)?.clone();
        let restore_id = p.id.clone();
        let _ = restore_id;
        let body = div()
            .id("editor-body")
            .track_scroll(&self.editor_scroll)
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .p(px(20.))
            .pt(px(8.))
            .flex()
            .flex_col()
            .gap(px(20.))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(8.))
                    .child(overline(&self.tr("editor.name")))
                    .child(self.field(self.inputs.as_ref().map(|i| &i.name))),
            )
            .child(self.trigger_section(&p, pick, cx))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(8.))
                    .child(overline(&self.tr("audio.output")))
                    .child(self.device_picker(
                        Flow::Render,
                        &p,
                        EditorPick::Output,
                        pick == Some(EditorPick::Output),
                        cx,
                    )),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(8.))
                    .child(overline(&self.tr("audio.input")))
                    .child(self.device_picker(
                        Flow::Capture,
                        &p,
                        EditorPick::Input,
                        pick == Some(EditorPick::Input),
                        cx,
                    )),
            )
            .child(self.apps_section(&p, pick, cx))
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .text_size(px(13.))
                            .text_color(theme::color(theme::TEXT))
                            .child(self.tr("editor.restore")),
                    )
                    .child(
                        Switch::new("editor-restore")
                            .checked(p.restore_on_exit)
                            .color(theme::color(theme::ACCENT))
                            .on_change(cx.listener(|this, v: &bool, _, cx| {
                                let v = *v;
                                this.edit_profile(cx, |p| p.restore_on_exit = v)
                            })),
                    ),
            )
            .child(
                div()
                    .id("delete-profile")
                    .h(px(40.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .gap(px(8.))
                    .rounded(px(10.))
                    .cursor_pointer()
                    .text_size(px(13.))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(theme::color(theme::DANGER))
                    .bg(gpui_kit::black().opacity(0.0))
                    .border_1()
                    .border_color(theme::color(if confirm {
                        theme::DANGER
                    } else {
                        theme::BORDER
                    }))
                    .hover(|s| s.bg(theme::color(theme::SURFACE_2)))
                    .on_click(cx.listener(|this, _, _, cx| this.request_delete(cx)))
                    .child(icon("trash", 14., theme::color(theme::DANGER)))
                    .child(self.tr(if confirm {
                        "editor.delete_confirm"
                    } else {
                        "editor.delete"
                    })),
            );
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
                        .child(overline(&self.tr("editor.overline")))
                        .child(
                            icon_button("editor-close", "x", 14., theme::TEXT_3)
                                .on_click(cx.listener(|this, _, _, cx| this.close_editor(cx))),
                        ),
                )
                .child(body),
        )
    }
}
