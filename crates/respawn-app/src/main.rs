#![cfg_attr(
    all(target_os = "windows", not(debug_assertions)),
    windows_subsystem = "windows"
)]

mod app;
mod assets;
mod covers;
mod i18n;
mod logging;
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
    let boot = app::Boot::new();
    logging::init(&boot.store);

    gpui_kit::application()
        .with_assets(assets::Assets)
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
            cx.on_window_closed(|cx, _| {
                if cx.windows().is_empty() {
                    cx.quit();
                }
            })
            .detach();

            let bounds = Bounds::centered(None, size(px(1360.), px(860.)), cx);
            let options = WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                // The title bar draws itself (see `ui`); traffic lights stay on macOS.
                titlebar: Some(TitlebarOptions {
                    title: Some("Respawn".into()),
                    appears_transparent: true,
                    traffic_light_position: Some(point(px(16.), px(14.))),
                }),
                window_min_size: Some(size(px(1100.), px(720.))),
                ..component::TitleBar::window_options()
            };
            let opened = gpui_kit::open_window(options, cx, |window, cx| {
                cx.new(|cx| app::RespawnApp::new(boot, window, cx))
            });
            if let Err(e) = opened {
                log::error!("cannot open window: {e}");
                cx.quit();
                return;
            }
            cx.activate(true);
        });
}
