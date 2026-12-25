//! Tuff Mono brutalist palette, typography, and `cpui::Theme` definition.

use cpui::{Color, FontSet, FontSpec, Theme};

pub(crate) const BG: Color = Color::hex(0x1c1d1b);
pub(crate) const CARD: Color = Color::hex(0x242523);
pub(crate) const SURFACE_ACTIVE: Color = Color::hex(0x2d2f2b);
pub(crate) const BORDER_SUBTLE: Color = Color::hex(0x363834);
pub(crate) const BORDER: Color = Color::hex(0x757871);
pub(crate) const TEXT: Color = Color::hex(0xc9cbc4);
pub(crate) const TEXT_SUBTLE: Color = Color::hex(0x696c65);
pub(crate) const MUTED: Color = Color::hex(0x8d9088);
pub(crate) const ACCENT: Color = Color::hex(0xe0875a);

pub(crate) fn tuff_mono_theme() -> Theme {
    let mut theme = Theme::dark();
    theme.background = BG;
    theme.surface = CARD;
    theme.muted = SURFACE_ACTIVE;
    theme.foreground = TEXT;
    theme.muted_foreground = MUTED;
    theme.border = BORDER_SUBTLE;
    theme.border_strong = BORDER;
    theme.accent = ACCENT;
    theme.accent_hover = Color::hex(0xea986f);
    theme.accent_active = Color::hex(0xcf7649);
    theme.accent_foreground = BG;
    theme.ring = ACCENT;
    theme.secondary = CARD;
    theme.secondary_foreground = TEXT;
    theme.selection = Color::hex(0x4a4c47);
    theme.font_size = 11.5;
    theme.font_size_sm = 10.0;
    theme.font_size_heading = 15.0;
    theme.font_size_title = 26.0;
    theme.radius_sm = 0.0;
    theme.radius = 0.0;
    theme.radius_lg = 0.0;
    theme.control_height_sm = 22.0;
    theme.control_height = 24.0;
    theme.control_height_lg = 28.0;
    theme.row_height = 22.0;
    theme.spacing = 6.0;
    theme.motion = 0.0;
    theme
}

pub(crate) fn mono_fonts() -> FontSet {
    let mut fonts = FontSet::default();
    fonts.ui = vec![FontSpec::Name(String::from("JetBrains Mono"))];
    fonts
}

pub(crate) fn age_color(age: Option<i64>) -> Color {
    match age {
        Some(seconds) if seconds < 3_600 => TEXT,
        _ => MUTED,
    }
}
