//! Tuff Mono brutalist palette (matching `tuff-cpui`), typography, and `cpui::Theme` definition.

use cpui::{Color, FontSet, FontSpec, Theme};

pub(crate) const BG: Color = Color::hex(0x1c1c1c);
pub(crate) const CARD: Color = Color::hex(0x272727);
pub(crate) const SURFACE_ACTIVE: Color = Color::hex(0x333333);
pub(crate) const BORDER_SUBTLE: Color = Color::hex(0x3a3a3a);
pub(crate) const BORDER: Color = Color::hex(0x666666);
pub(crate) const TEXT: Color = Color::hex(0xd4d4d4);
pub(crate) const TEXT_SUBTLE: Color = Color::hex(0x767676);
pub(crate) const MUTED: Color = Color::hex(0xa0a0a0);
pub(crate) const ACCENT_FILL: Color = Color::hex(0x983145);
pub(crate) const ACCENT_FG: Color = Color::hex(0xe4e4e4);
pub(crate) const ACCENT: Color = Color::hex(0xd0566f);
pub(crate) const STATUS_ONLINE: Color = Color::hex(0x7cc48a);
pub(crate) const STATUS_AFK: Color = Color::hex(0xd7a86e);

pub(crate) fn tuff_mono_theme(scale: f32) -> Theme {
    let s = if scale.is_finite() {
        scale.clamp(0.85, 1.60)
    } else {
        1.0
    };
    let even = |v: f32| ((v * s) / 2.0).round().max(8.0) * 2.0;

    let mut theme = Theme::dark();
    theme.background = BG;
    theme.surface = CARD;
    theme.muted = SURFACE_ACTIVE;
    theme.foreground = TEXT;
    theme.muted_foreground = MUTED;
    theme.border = BORDER_SUBTLE;
    theme.border_strong = BORDER;
    theme.accent = ACCENT_FILL;
    theme.accent_hover = Color::hex(0xb03c53);
    theme.accent_active = Color::hex(0x822839);
    theme.accent_foreground = ACCENT_FG;
    theme.ring = ACCENT_FILL;
    theme.secondary = CARD;
    theme.secondary_foreground = TEXT;
    theme.selection = Color::hex(0x444444);
    theme.shadow = Color::hex(0x000000).alpha(0.0);
    theme.font_size = 11.5 * s;
    theme.font_size_sm = 10.0 * s;
    theme.font_size_heading = 15.0 * s;
    theme.font_size_title = 26.0 * s;
    theme.radius_sm = 0.0;
    theme.radius = 0.0;
    theme.radius_lg = 0.0;
    theme.control_height_sm = even(22.0);
    theme.control_height = even(24.0);
    theme.control_height_lg = even(28.0);
    theme.row_height = even(22.0);
    theme.spacing = (6.0 * s).round();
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
