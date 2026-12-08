//! Save backup views: the "Saves" block of the game panel and the "Save backup" card of Settings.

use std::path::{Path, PathBuf};

use gpui_kit::component::switch::Switch;
use gpui_kit::prelude::*;
use gpui_kit::*;
use respawn_core::GameId;
use respawn_core::saves::{BackupInfo, BackupKind, ManifestState};

use super::widgets::{card, icon, mono, overline, pill_button};
use crate::app::{RespawnApp, now_secs};
use crate::saves::format_bytes;
use crate::theme;

/// Files listed under an opened backup before "and N more".
const FILES_SHOWN: usize = 8;
/// Backups listed in the panel before "N older".
const BACKUPS_SHOWN: usize = 6;

/// `Saves/Slot1/file.sav` of a long path: the last three parts.
fn short_path(p: &Path) -> String {
    let parts: Vec<_> = p
        .components()
        .filter_map(|c| match c {
            std::path::Component::Normal(s) => Some(s.to_string_lossy().into_owned()),
            _ => None,
        })
        .collect();
    parts[parts.len().saturating_sub(3)..].join("/")
}

/// Small button inside a surface-2 block.
fn mini_button(id: impl Into<ElementId>, label: &str, color: u32) -> Stateful<Div> {
    div()
        .id(id)
        .h(px(28.))
        .px(px(10.))
        .flex()
        .flex_none()
        .items_center()
        .justify_center()
        .rounded(px(8.))
        .bg(theme::color(theme::SURFACE_3))
        .text_size(px(12.))
        .font_weight(FontWeight::MEDIUM)
        .text_color(theme::color(color))
        .cursor_pointer()
        .hover(|s| s.bg(theme::color(theme::BORDER)))
        .child(label.to_string())
}

fn caption(text: String, color: u32) -> Div {
    div()
        .text_size(px(12.))
        .line_height(relative(1.35))
        .text_color(theme::color(color))
        .child(text)
}

impl RespawnApp {
    /// "just now", "5 min ago", "3 h ago", "yesterday", "9 days ago".
    pub(super) fn ago(&self, at: u64) -> String {
        let secs = now_secs().saturating_sub(at);
        let n = |v: u64| v.to_string();
        match secs {
            0..=59 => self.tr("saves.ago.now"),
            60..=3599 => self.trf("saves.ago.min", &[("n", &n(secs / 60))]),
            3600..=86_399 => self.trf("saves.ago.hour", &[("n", &n(secs / 3600))]),
            86_400..=172_799 => self.tr("detail.yesterday"),
            _ => self.trf("detail.days_ago", &[("n", &n(secs / 86_400))]),
        }
    }

    /// The "Saves" block of the game panel.
    pub(super) fn saves_section(&self, id: &GameId, cx: &mut Context<Self>) -> Div {
        let head = div()
            .flex()
            .flex_col()
            .gap(px(8.))
            .child(overline(&self.tr("saves.overline")));
        if !self.saves.enabled() {
            return head.child(
                div()
                    .id("saves-off")
                    .p(px(12.))
                    .rounded(px(10.))
                    .bg(theme::color(theme::SURFACE_2))
                    .cursor_pointer()
                    .hover(|s| s.bg(theme::color(theme::SURFACE_3)))
                    .on_click(
                        cx.listener(|this, _, _, cx| this.set_page(crate::app::Page::Settings, cx)),
                    )
                    .child(caption(self.tr("saves.off"), theme::TEXT_2)),
            );
        }
        let cfg = self.saves.status.as_ref().map(|s| &s.config);
        let game_on = cfg.is_none_or(|c| !c.disabled.contains(id.as_str()));
        let busy = self.saves.busy.contains(id);
        let toggle_id = id.clone();
        let switch = Switch::new("saves-game")
            .checked(game_on)
            .color(theme::color(theme::ACCENT))
            .on_change(cx.listener(move |this, v: &bool, _, cx| {
                this.saves_set_game_enabled(&toggle_id, *v, cx)
            }));
        let toggle_row = div()
            .flex()
            .flex_row()
            .items_center()
            .justify_between()
            .gap(px(12.))
            .child(
                div()
                    .text_size(px(13.))
                    .text_color(theme::color(theme::TEXT))
                    .child(self.tr("saves.game_on")),
            )
            .child(switch);

        let mut block = div()
            .p(px(12.))
            .rounded(px(10.))
            .bg(theme::color(theme::SURFACE_2))
            .flex()
            .flex_col()
            .gap(px(12.))
            .child(toggle_row);

        if game_on {
            block = block.child(self.saves_locations(id, busy, cx));
            block = block.child(self.saves_extra_paths(id, cx));
            block = block.child(self.saves_backup_list(id, cx));
        }
        head.child(block)
    }

    fn saves_locations(&self, id: &GameId, busy: bool, cx: &mut Context<Self>) -> Div {
        let loc = self.saves.locations.get(id);
        let summary: Div = match loc {
            None => caption(self.tr("saves.loading"), theme::TEXT_3),
            Some(l) if !l.known => caption(self.tr("saves.unknown"), theme::TEXT_2),
            Some(l) if l.files == 0 => caption(self.tr("saves.no_files"), theme::TEXT_2),
            Some(l) => div()
                .flex()
                .flex_row()
                .items_baseline()
                .gap(px(8.))
                .child(mono(
                    self.trf("saves.files", &[("n", &l.files.to_string())]),
                    13.,
                    theme::TEXT,
                ))
                .child(mono(format_bytes(l.bytes), 13., theme::TEXT_2)),
        };
        let can_open = loc.is_some_and(|l| !l.folders.is_empty());
        let (backup_id, open_id) = (id.clone(), id.clone());
        let backup = pill_button(
            "saves-backup",
            Some("download"),
            &self.tr("saves.backup_now"),
        )
        .h(px(32.))
        .flex_1()
        .bg(theme::color(theme::SURFACE_3))
        .when(busy, |d| d.opacity(0.5))
        .when(!busy, |d| {
            d.on_click(cx.listener(move |this, _, _, cx| this.saves_backup_now(&backup_id, cx)))
        });
        let open = pill_button("saves-open", Some("folder-open"), &self.tr("saves.open"))
            .h(px(32.))
            .flex_1()
            .bg(theme::color(theme::SURFACE_3))
            .when(!can_open, |d| d.opacity(0.4))
            .when(can_open, |d| {
                d.on_click(cx.listener(move |this, _, _, cx| this.saves_open_folder(&open_id, cx)))
            });
        div()
            .flex()
            .flex_col()
            .gap(px(8.))
            .child(summary)
            .children(
                loc.into_iter()
                    .flat_map(|l| l.warnings.iter())
                    .map(|w| caption(w.clone(), theme::WARN)),
            )
            .when(loc.is_some_and(|l| l.over_limit), |d| {
                d.child(caption(self.tr("saves.too_large"), theme::WARN))
            })
            .child(
                div()
                    .flex()
                    .flex_row()
                    .gap(px(8.))
                    .child(backup)
                    .child(open),
            )
    }

    fn saves_extra_paths(&self, id: &GameId, cx: &mut Context<Self>) -> Div {
        let paths: Vec<PathBuf> = self
            .saves
            .status
            .as_ref()
            .and_then(|s| s.config.extra_paths.get(id.as_str()).cloned())
            .unwrap_or_default();
        let add_id = id.clone();
        let add = mini_button("saves-add-path", &self.tr("saves.add_folder"), theme::TEXT)
            .on_click(cx.listener(move |this, _, _, cx| this.saves_pick_extra(&add_id, cx)));
        div()
            .flex()
            .flex_col()
            .gap(px(6.))
            .child(overline(&self.tr("saves.folders")))
            .children(paths.into_iter().enumerate().map(|(i, p)| {
                let (rm_id, rm_path) = (id.clone(), p.clone());
                div()
                    .h(px(28.))
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(8.))
                    .child(icon("folder-open", 14., theme::color(theme::TEXT_3)))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_size(px(12.))
                            .text_color(theme::color(theme::TEXT_2))
                            .child(p.display().to_string()),
                    )
                    .child(
                        div()
                            .id(("saves-rm-path", i))
                            .size(px(24.))
                            .flex_none()
                            .flex()
                            .items_center()
                            .justify_center()
                            .rounded_full()
                            .cursor_pointer()
                            .hover(|s| s.bg(theme::color(theme::SURFACE_3)))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.saves_remove_extra(&rm_id, &rm_path, cx)
                            }))
                            .child(icon("x", 13., theme::color(theme::TEXT_3))),
                    )
            }))
            .child(div().flex().child(add))
    }

    fn saves_backup_list(&self, id: &GameId, cx: &mut Context<Self>) -> Div {
        let backups: &[BackupInfo] = self.saves.backups.get(id).map_or(&[], Vec::as_slice);
        let busy = self.saves.busy.contains(id);
        let mut list = div()
            .flex()
            .flex_col()
            .gap(px(8.))
            .child(overline(&self.tr("saves.backups")));
        if backups.is_empty() {
            return list.child(caption(self.tr("saves.no_backups"), theme::TEXT_3));
        }
        for (i, b) in backups.iter().take(BACKUPS_SHOWN).enumerate() {
            list = list.child(self.saves_backup_row(id, i, b, busy, cx));
        }
        if backups.len() > BACKUPS_SHOWN {
            let n = (backups.len() - BACKUPS_SHOWN).to_string();
            list = list.child(caption(
                self.trf("saves.older", &[("n", &n)]),
                theme::TEXT_3,
            ));
        }
        if let Some((game, report)) = &self.saves.failed_restore
            && game == id
        {
            list = list.child(self.saves_failed_box(report, cx));
        }
        list
    }

    fn saves_backup_row(
        &self,
        id: &GameId,
        i: usize,
        b: &BackupInfo,
        busy: bool,
        cx: &mut Context<Self>,
    ) -> Div {
        let opened = self
            .saves
            .open_files
            .as_ref()
            .filter(|o| o.backup == b.path);
        let armed = self.saves.confirm_restore.as_ref() == Some(&b.path);
        let (files_id, files_path) = (id.clone(), b.path.clone());
        let arm_path = b.path.clone();
        let files = mini_button(
            ("saves-files", i),
            &self.tr("saves.files_btn"),
            theme::TEXT_2,
        )
        .when(opened.is_some(), |d| {
            d.text_color(theme::color(theme::TEXT))
        })
        .on_click(cx.listener(move |this, _, _, cx| {
            this.saves_toggle_files(&files_id, files_path.clone(), cx)
        }));
        let restore = mini_button(
            ("saves-restore", i),
            &self.tr("saves.restore_btn"),
            theme::TEXT,
        )
        .when(busy, |d| d.opacity(0.4))
        .when(!busy, |d| {
            d.on_click(
                cx.listener(move |this, _, _, cx| this.saves_arm_restore(arm_path.clone(), cx)),
            )
        });
        let sub = format!(
            "{} \u{b7} {}",
            self.trf("saves.files", &[("n", &b.files.to_string())]),
            format_bytes(b.zip_bytes)
        );
        let mut row = div().flex().flex_col().gap(px(8.)).child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap(px(8.))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .flex_col()
                        .gap(px(2.))
                        .child(
                            div()
                                .flex()
                                .flex_row()
                                .items_center()
                                .gap(px(6.))
                                .child(
                                    div()
                                        .text_size(px(13.))
                                        .text_color(theme::color(theme::TEXT))
                                        .child(self.ago(b.created)),
                                )
                                .when(b.kind == BackupKind::BeforeRestore, |d| {
                                    d.child(
                                        div()
                                            .px(px(6.))
                                            .rounded_full()
                                            .bg(theme::color(theme::SURFACE_3))
                                            .text_size(px(10.))
                                            .text_color(theme::color(theme::WARN))
                                            .child(self.tr("saves.before_restore")),
                                    )
                                }),
                        )
                        .child(mono(sub, 11., theme::TEXT_3)),
                )
                .child(files)
                .child(restore),
        );
        if let Some(o) = opened {
            row = row.child(self.saves_files_box(o.files.as_deref()));
        }
        if armed {
            row = row.child(self.saves_confirm_box(id, &b.path, cx));
        }
        row
    }

    fn saves_files_box(&self, files: Option<&[respawn_core::saves::BackupFileInfo]>) -> Div {
        let mut d = div()
            .p(px(10.))
            .rounded(px(8.))
            .bg(theme::color(theme::SURFACE))
            .flex()
            .flex_col()
            .gap(px(4.));
        let Some(files) = files else {
            return d.child(caption(self.tr("saves.loading"), theme::TEXT_3));
        };
        for f in files.iter().take(FILES_SHOWN) {
            d = d.child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(8.))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_size(px(12.))
                            .text_color(theme::color(theme::TEXT_2))
                            .child(short_path(&f.path)),
                    )
                    .child(mono(format_bytes(f.size), 11., theme::TEXT_3)),
            );
        }
        if files.len() > FILES_SHOWN {
            let n = (files.len() - FILES_SHOWN).to_string();
            d = d.child(caption(self.trf("saves.more", &[("n", &n)]), theme::TEXT_3));
        }
        d
    }

    /// Second step of a restore: says what will happen and waits for the click.
    fn saves_confirm_box(&self, id: &GameId, backup: &Path, cx: &mut Context<Self>) -> Div {
        let (go_id, go_path) = (id.clone(), backup.to_path_buf());
        let running = self.is_running(id).is_some();
        let go = mini_button(
            "saves-restore-go",
            &self.tr("saves.restore_go"),
            theme::DANGER,
        )
        .when(running, |d| d.opacity(0.4))
        .when(!running, |d| {
            d.on_click(
                cx.listener(move |this, _, _, cx| this.saves_restore(&go_id, go_path.clone(), cx)),
            )
        });
        let cancel = mini_button(
            "saves-restore-cancel",
            &self.tr("saves.cancel"),
            theme::TEXT_2,
        )
        .on_click(cx.listener(|this, _, _, cx| {
            this.saves.confirm_restore = None;
            cx.notify();
        }));
        div()
            .p(px(10.))
            .rounded(px(8.))
            .border_1()
            .border_color(theme::color(theme::DANGER).opacity(0.5))
            .flex()
            .flex_col()
            .gap(px(10.))
            .child(caption(self.tr("saves.restore_warn"), theme::TEXT))
            .when(running, |d| {
                d.child(caption(self.tr("saves.err.running"), theme::DANGER))
            })
            .child(div().flex().flex_row().gap(px(8.)).child(go).child(cancel))
    }

    fn saves_failed_box(
        &self,
        report: &respawn_core::saves::RestoreReport,
        cx: &mut Context<Self>,
    ) -> Div {
        let mut d = div()
            .p(px(10.))
            .rounded(px(8.))
            .bg(theme::color(theme::SURFACE))
            .flex()
            .flex_col()
            .gap(px(4.))
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .child(caption(
                        self.trf(
                            "saves.restore_failed",
                            &[("n", &report.failed.len().to_string())],
                        ),
                        theme::DANGER,
                    ))
                    .child(
                        div()
                            .id("saves-failed-close")
                            .size(px(24.))
                            .flex()
                            .items_center()
                            .justify_center()
                            .rounded_full()
                            .cursor_pointer()
                            .hover(|s| s.bg(theme::color(theme::SURFACE_3)))
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.saves.failed_restore = None;
                                cx.notify();
                            }))
                            .child(icon("x", 13., theme::color(theme::TEXT_3))),
                    ),
            );
        for (path, why) in report.failed.iter().take(FILES_SHOWN) {
            d = d.child(caption(
                format!("{}: {why}", short_path(path)),
                theme::TEXT_2,
            ));
        }
        d
    }

    // ---- Settings ------------------------------------------------------------------------

    /// The "Save backup" card of the Settings page and the credit line under it.
    pub(super) fn saves_settings(&self, cx: &mut Context<Self>) -> Div {
        let st = self.saves.status.as_ref();
        let enabled = st.is_some_and(|s| s.config.enabled);
        let switch = Switch::new("saves-on")
            .checked(enabled)
            .color(theme::color(theme::ACCENT))
            .on_change(cx.listener(|this, v: &bool, _, cx| this.saves_set_enabled(*v, cx)));
        let note = self.tr(if enabled {
            "saves.set.on_note"
        } else {
            "saves.set.off_note"
        });
        let mut c =
            card().child(self.setting_row(&self.tr("saves.set.enable"), Some(note), switch));
        if let Some(st) = st.filter(|s| s.config.enabled) {
            let custom = st.config.backup_root.is_some();
            let change = pill_button(
                "saves-root",
                Some("folder-open"),
                &self.tr("saves.set.change"),
            )
            .on_click(cx.listener(|this, _, _, cx| this.saves_pick_root(cx)));
            let reset = pill_button(
                "saves-root-reset",
                Some("rotate-ccw"),
                &self.tr("saves.set.reset"),
            )
            .on_click(cx.listener(|this, _, _, cx| this.saves_set_root(None, cx)));
            c = c.child(self.hairline()).child(
                self.setting_row(
                    &self.tr("saves.set.root"),
                    Some(st.backup_root.display().to_string()),
                    div()
                        .flex()
                        .flex_row()
                        .gap(px(8.))
                        .child(change)
                        .when(custom, |d| d.child(reset)),
                ),
            );

            let keep = st.config.keep;
            let step = |id: &'static str, glyph: &str, to: u32, cx: &mut Context<Self>| {
                div()
                    .id(id)
                    .size(px(32.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(px(10.))
                    .bg(theme::color(theme::SURFACE_2))
                    .cursor_pointer()
                    .hover(|s| s.bg(theme::color(theme::SURFACE_3)))
                    .on_click(cx.listener(move |this, _, _, cx| this.saves_set_keep(to, cx)))
                    .child(icon(glyph, 15., theme::color(theme::TEXT_2)))
            };
            let stepper = div()
                .flex()
                .flex_row()
                .items_center()
                .gap(px(10.))
                .child(step("saves-keep-less", "minus", keep.saturating_sub(1), cx))
                .child(div().w(px(32.)).flex().justify_center().child(mono(
                    keep.to_string(),
                    14.,
                    theme::TEXT,
                )))
                .child(step("saves-keep-more", "plus", keep + 1, cx));
            c = c.child(self.hairline()).child(self.setting_row(
                &self.tr("saves.set.keep"),
                Some(self.tr("saves.set.keep_note")),
                stepper,
            ));

            let cfg_switch = Switch::new("saves-config")
                .checked(st.config.include_config)
                .color(theme::color(theme::ACCENT))
                .on_change(cx.listener(|this, v: &bool, _, cx| {
                    let v = *v;
                    this.saves_edit(cx, |c| c.include_config = v);
                    this.saves_refresh_selected();
                }));
            c = c.child(self.hairline()).child(self.setting_row(
                &self.tr("saves.set.config"),
                Some(self.tr("saves.set.config_note")),
                cfg_switch,
            ));

            let m = &st.manifest;
            let updating = m.state == ManifestState::Updating;
            let state_text = match m.state {
                ManifestState::Unknown => self.tr("saves.manifest.unknown"),
                ManifestState::Missing => self.tr("saves.manifest.missing"),
                ManifestState::Updating => self.tr("saves.manifest.updating"),
                ManifestState::Ready => self.tr("saves.manifest.ready"),
            };
            let mut text = state_text;
            if let Some(t) = m.fetched_at.filter(|_| m.state == ManifestState::Ready) {
                text = format!(
                    "{text} \u{b7} {} \u{b7} {}",
                    self.trf("saves.manifest.checked", &[("when", &self.ago(t))]),
                    self.trf(
                        "saves.manifest.matched",
                        &[("n", &m.matched_games.to_string())]
                    )
                );
            }
            let update = pill_button(
                "saves-update",
                Some("refresh-cw"),
                &self.tr("saves.set.update"),
            )
            .when(updating, |d| d.opacity(0.4))
            .when(!updating, |d| {
                d.on_click(cx.listener(|this, _, _, cx| this.saves_update_manifest(cx)))
            });
            let row = self.setting_row(&self.tr("saves.set.manifest"), Some(text), update);
            c = c.child(self.hairline()).child(row);
            if let Some(e) = &m.error {
                c = c.child(
                    div()
                        .px(px(20.))
                        .pb(px(12.))
                        .child(caption(e.clone(), theme::DANGER)),
                );
            }
        }
        div()
            .flex()
            .flex_col()
            .gap(px(12.))
            .child(overline(&self.tr("saves.set.title")))
            .child(c)
            .child(
                div()
                    .px(px(4.))
                    .child(caption(self.tr("saves.credit"), theme::TEXT_3)),
            )
    }
}
