//! Settings page.

use std::rc::Rc;

use gpui_kit::component::Disableable as _;
use gpui_kit::component::input::Input;
use gpui_kit::component::switch::Switch;
use gpui_kit::prelude::*;
use gpui_kit::*;

use super::widgets::{
    ChangeFn, ReleaseFn, Segment, card, mono, overline, pill_button, segmented, slider, slider_key,
};
use crate::app::RespawnApp;
use crate::i18n::Lang;
use crate::theme;

const IS_WINDOWS: bool = cfg!(windows);

impl RespawnApp {
    /// Label (with optional note underneath) on the left, control on the right.
    pub(super) fn setting_row(
        &self,
        label: &str,
        note: Option<String>,
        control: impl IntoElement,
    ) -> Div {
        div()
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
                    .child(
                        div()
                            .text_size(px(14.))
                            .text_color(theme::color(theme::TEXT))
                            .child(label.to_string()),
                    )
                    .when_some(note, |d, n| {
                        d.child(
                            div()
                                .text_size(px(12.))
                                .text_color(theme::color(theme::TEXT_3))
                                .child(n),
                        )
                    }),
            )
            .child(div().flex_none().child(control))
    }

    pub(super) fn hairline(&self) -> Div {
        div().mx(px(20.)).h(px(1.)).bg(theme::color(theme::BORDER))
    }

    pub(super) fn settings_page(&mut self, cx: &mut Context<Self>) -> impl IntoElement {
        let lang_seg = |lang: Lang, label: &'static str, cx: &mut Context<Self>| Segment {
            label: label.into(),
            selected: self.lang == lang,
            on_click: Box::new(
                cx.listener(move |this, _, window, cx| this.set_lang(lang, window, cx)),
            ),
        };
        let language = segmented(
            "lang",
            vec![lang_seg(Lang::Vi, "VI", cx), lang_seg(Lang::En, "EN", cx)],
            32.,
            false,
        );
        let steam = div()
            .w(px(320.))
            .h(px(36.))
            .px(px(12.))
            .flex()
            .items_center()
            .rounded(px(8.))
            .bg(theme::color(theme::SURFACE_2))
            .child(div().w_full().children(self.inputs.as_ref().map(|i| {
                Input::new(&i.steam)
                    .appearance(false)
                    .bordered(false)
                    .focus_bordered(false)
            })));
        let rescan = pill_button("rescan", Some("refresh-cw"), &self.tr("settings.rescan"))
            .on_click(cx.listener(|this, _, _, cx| this.rescan(cx)));
        let hidden = self.hidden_count();
        let unhide = pill_button("unhide", Some("eye"), &self.tr("settings.unhide"))
            .when(hidden == 0, |d| d.opacity(0.4))
            .when(hidden > 0, |d| {
                d.on_click(cx.listener(|this, _, _, cx| this.unhide_all(cx)))
            });

        let me = cx.entity();
        let poll = self.settings.poll_secs;
        let poll_ratio = (poll as f32 - 2.0) / 8.0;
        let change: ChangeFn = {
            let me = me.clone();
            Rc::new(move |r, _, cx| {
                let secs = (2.0 + (r * 8.0).round()) as u32;
                me.update(cx, |app, cx| app.set_poll_secs(secs, cx))
            })
        };
        let release: ReleaseFn = Rc::new(move |_, cx| me.update(cx, |app, _| app.save_settings()));
        let poll_control = div()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(14.))
            .child(div().w(px(200.)).child(slider(
                "poll",
                slider_key("poll"),
                poll_ratio,
                false,
                change,
                release,
            )))
            .child(div().w(px(36.)).flex().justify_end().child(mono(
                format!("{poll} s"),
                13.,
                theme::TEXT,
            )));

        let windows_note = (!IS_WINDOWS).then(|| self.tr("settings.windows_only"));
        // Not available off Windows: dimmed so it reads as disabled, not merely off.
        let dim = |d: Div| d.when(!IS_WINDOWS, |d| d.opacity(0.4));
        let tray = Switch::new("tray")
            .checked(self.settings.close_to_tray)
            .color(theme::color(theme::ACCENT))
            .disabled(!IS_WINDOWS)
            .on_change(cx.listener(|this, v: &bool, _, cx| this.set_close_to_tray(*v, cx)));
        let tray = dim(div().child(tray));
        let autostart = Switch::new("autostart")
            .checked(self.settings.start_with_windows)
            .color(theme::color(theme::ACCENT))
            .disabled(!IS_WINDOWS)
            .on_change(cx.listener(|this, v: &bool, _, cx| this.set_start_with_windows(*v, cx)));
        let autostart = dim(div().child(autostart));

        let open_folder = pill_button(
            "open-data",
            Some("folder-open"),
            &self.tr("settings.open_data"),
        )
        .on_click(cx.listener(|this, _, _, cx| this.open_data_folder(cx)));
        let copy = pill_button("copy-diag", Some("copy"), &self.tr("settings.copy_diag"))
            .on_click(cx.listener(|this, _, _, cx| this.copy_diagnostics(cx)));

        let general = card()
            .child(self.setting_row(&self.tr("settings.language"), None, language))
            .child(self.hairline())
            .child(self.setting_row(
                &self.tr("settings.steam"),
                Some(self.tr("settings.steam_note")),
                steam,
            ))
            .child(self.hairline())
            .child(
                self.setting_row(
                    &self.tr("settings.library"),
                    Some(self.trf("settings.hidden_count", &[("n", &hidden.to_string())])),
                    div()
                        .flex()
                        .flex_row()
                        .gap(px(8.))
                        .child(unhide)
                        .child(rescan),
                ),
            );
        let tracking = card()
            .child(self.setting_row(
                &self.tr("settings.poll"),
                Some(self.tr("settings.poll_note")),
                poll_control,
            ))
            .child(self.hairline())
            .child(self.setting_row(&self.tr("settings.tray"), windows_note.clone(), tray))
            .child(self.hairline())
            .child(self.setting_row(&self.tr("settings.autostart"), windows_note, autostart));
        let about = card()
            .child(
                self.setting_row(
                    &self.tr("settings.data"),
                    Some(self.store.dir().display().to_string()),
                    div()
                        .flex()
                        .flex_row()
                        .gap(px(8.))
                        .child(open_folder)
                        .child(copy),
                ),
            )
            .child(self.hairline())
            .child(self.setting_row(
                &self.tr("settings.version"),
                None,
                mono(
                    format!(
                        "{} \u{b7} {}",
                        env!("CARGO_PKG_VERSION"),
                        self.platform.name()
                    ),
                    13.,
                    theme::TEXT_2,
                ),
            ));

        let saves = self.saves_settings(cx);
        div()
            .id("settings-page")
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
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(12.))
                            .child(overline(&self.tr("settings.general")))
                            .child(general),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(12.))
                            .child(overline(&self.tr("settings.tracking")))
                            .child(tracking),
                    )
                    .child(saves)
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(12.))
                            .child(overline(&self.tr("settings.about")))
                            .child(about),
                    ),
            )
    }
}
