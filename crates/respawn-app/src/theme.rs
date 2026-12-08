//! Design tokens (docs/DESIGN.md). Hex values are 0xRRGGBB.

use gpui_kit::{App, Hsla, rgb};

pub const BG: u32 = 0x0A0B0E;
pub const RAIL: u32 = 0x0E1014;
pub const SURFACE: u32 = 0x14161B;
pub const SURFACE_2: u32 = 0x1B1E25;
pub const SURFACE_3: u32 = 0x252932;
pub const BORDER: u32 = 0x20242C;
pub const TEXT: u32 = 0xEDEFF3;
pub const TEXT_2: u32 = 0xA4ABB8;
pub const TEXT_3: u32 = 0x6A7280;
pub const ACCENT: u32 = 0xFF5A36;
pub const ACCENT_HOVER: u32 = 0xFF7452;
pub const LIVE: u32 = 0x3DDC97;
pub const DANGER: u32 = 0xF87171;
/// Warm tone for reminders and "needs your attention" lines (not an error).
pub const WARN: u32 = 0xE8A94B;
/// Cool end of the stamina bar; it warms to `WARN` as the bar fills.
pub const STAMINA_COOL: u32 = 0x6FA8DC;
/// Item ranks in the Gacha history: top rank and second rank.
pub const RANK_TOP: u32 = 0xF0C060;
pub const RANK_MID: u32 = 0xB79CF5;

pub const FONT: &str = "Inter";
pub const FONT_MONO: &str = "JetBrains Mono";

pub fn color(hex: u32) -> Hsla {
    rgb(hex).into()
}

/// Maps the tokens onto the gpui-component theme, whose widgets read their colours from it.
pub fn apply(cx: &mut App) {
    use gpui_kit::component::theme::{Theme, ThemeMode};

    Theme::change(ThemeMode::Dark, None, cx);
    Theme::update(cx, |t| {
        t.background = color(BG);
        t.foreground = color(TEXT);
        t.muted_foreground = color(TEXT_3);
        t.border = color(BORDER);
        t.input = color(BORDER);
        t.popover = color(SURFACE_3);
        t.popover_foreground = color(TEXT);
        t.secondary = color(SURFACE_3);
        t.muted = color(SURFACE_3);
        t.font_family = FONT.into();
        t.primary = color(ACCENT);
        t.ring = color(ACCENT);
        t.tokens.switch = color(SURFACE_3).into();
        t.tokens.switch_thumb = color(0xFFFFFF).into();
        t.tokens.slider_thumb = color(0xF5F6F8).into();
        t.tokens.slider_bar = color(ACCENT).into();
    });
}
