#![cfg_attr(
    all(target_os = "windows", not(debug_assertions)),
    windows_subsystem = "windows"
)]

mod app;
mod assets;
mod covers;
mod gacha;
mod hoyolab;
mod i18n;
mod logging;
mod saves;
mod theme;
mod ui;

use gpui_kit::*;

const FONTS: [(&str, &[u8]); 2] = [
    ("Inter", include_bytes!("../assets/fonts/Inter.ttf")),
    (
        "JetBrains Mono",
        include_bytes!("../assets/fonts/JetBrainsMono.ttf"),
    ),
];

/// Registers the bundled fonts; a failure is logged and GPUI falls back to a system font.
fn load_fonts(cx: &mut App) {
    for (name, bytes) in FONTS {
        if let Err(e) = cx
            .text_system()
            .add_fonts(vec![std::borrow::Cow::Borrowed(bytes)])
        {
            log::warn!("cannot load font {name}: {e}");
        }
    }
}

fn main() {
    // First, before any window or service: one Respawn per user. A second launch has already
    // asked the first to show itself, so it just ends.
    let _instance = match respawn_win::single_instance::acquire() {
        respawn_win::single_instance::Instance::First(guard) => guard,
        respawn_win::single_instance::Instance::AlreadyRunning => return,
    };
    respawn_win::set_dpi_awareness();
    let minimized = std::env::args().any(|a| a == "--minimized");

    let boot = app::Boot::new();
    logging::init(&boot.store);

    gpui_kit::application()
        .with_assets(assets::Assets)
        // Closing the window must not end the app by itself: with the tray on it only hides.
        // `RespawnApp::on_window_closed` decides.
        .with_quit_mode(QuitMode::Explicit)
        .run(move |cx| {
            gpui_kit::init(cx);
            load_fonts(cx);
            theme::apply(cx);
            let focus_search = if cfg!(target_os = "macos") {
                "cmd-k"
            } else {
                "ctrl-k"
            };
            cx.bind_keys([KeyBinding::new(focus_search, ui::FocusSearch, None)]);

            let app = cx.new(|cx| app::RespawnApp::new(boot, cx));
            let for_close = app.clone();
            cx.on_window_closed(move |cx, id| {
                for_close.update(cx, |a, cx| a.on_window_closed(id, cx));
            })
            .detach();

            // `--minimized` (autostart) stays in the tray; with no tray icon there is no way back,
            // so the window opens anyway.
            if minimized && app.read(cx).has_tray() {
                return;
            }
            app::show_window(&app, cx);
        });
}
