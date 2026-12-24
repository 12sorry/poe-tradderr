//! Visual palette, typography, and iced widget styles for the overlay panel.
//!
//! Styled after Tuff Mono brutalism (`~/mdpad-gpui/examples/tuff/DESIGN.md`):
//! flat opaque surfaces, 0px corner radius, 1px borders, single monospace font
//! (`JetBrains Mono`), hover/active/selected via `fg <-> bg` inversion, and one
//! accent color (`#e0875a`) for focus, warnings, errors, and active highlights.

use iced::font::Weight;
use iced::widget::{button, checkbox, container, scrollable, text_input};
use iced::{Border, Color, Font};

/// Tuff Mono Dark palette (exact HEX values from `examples/tuff/colors.toml`), with quiet
/// internal borders and subtle surfaces so primary content and active filters stand out cleanly.
pub(crate) const BG: Color = Color::from_rgb8(0x1c, 0x1d, 0x1b);
pub(crate) const CARD: Color = Color::from_rgb8(0x24, 0x25, 0x23);
pub(crate) const SURFACE_ACTIVE: Color = Color::from_rgb8(0x2d, 0x2f, 0x2b);
pub(crate) const BORDER_SUBTLE: Color = Color::from_rgb8(0x36, 0x38, 0x34);
pub(crate) const BORDER: Color = Color::from_rgb8(0x75, 0x78, 0x71);
pub(crate) const BORDER_STRONG: Color = Color::from_rgb8(0xc9, 0xcb, 0xc4);
pub(crate) const TEXT: Color = Color::from_rgb8(0xc9, 0xcb, 0xc4);
pub(crate) const TEXT_SUBTLE: Color = Color::from_rgb8(0x69, 0x6c, 0x65);
pub(crate) const MUTED: Color = Color::from_rgb8(0x8d, 0x90, 0x88);
pub(crate) const DIM: Color = Color::from_rgb8(0x8d, 0x90, 0x88);
pub(crate) const SELECT_BG: Color = Color::from_rgb8(0xc9, 0xcb, 0xc4);
pub(crate) const SELECT_FG: Color = Color::from_rgb8(0x1c, 0x1d, 0x1b);
pub(crate) const SELECTION: Color = Color::from_rgb8(0x4a, 0x4c, 0x47);
pub(crate) const ACCENT: Color = Color::from_rgb8(0xe0, 0x87, 0x5a);
/// Tuff Mono uses a single accent for focus, errors, warnings, and links.
pub(crate) const DANGER: Color = ACCENT;

pub(crate) const MONO: Font = Font::with_name("JetBrains Mono");
pub(crate) const SEMIBOLD: Font = Font {
    weight: Weight::Bold,
    ..MONO
};

/// Fresh listings are bright, older ones step down to `fg_dim`.
pub(crate) fn age_color(age: Option<i64>) -> Color {
    match age {
        Some(seconds) if seconds < 3_600 => TEXT,
        _ => DIM,
    }
}

pub(crate) fn panel_style(_theme: &iced::Theme) -> container::Style {
    container::Style {
        background: Some(BG.into()),
        border: Border {
            color: BORDER,
            width: 1.0,
            radius: 0.0.into(),
        },
        ..container::Style::default()
    }
}

pub(crate) fn card_style(_theme: &iced::Theme) -> container::Style {
    container::Style {
        background: Some(CARD.into()),
        border: Border {
            color: BORDER_SUBTLE,
            width: 1.0,
            radius: 0.0.into(),
        },
        ..container::Style::default()
    }
}

pub(crate) fn filter_row_active_style(_theme: &iced::Theme) -> container::Style {
    container::Style {
        background: Some(SURFACE_ACTIVE.into()),
        border: Border::default(),
        ..container::Style::default()
    }
}

pub(crate) fn rule_style(_theme: &iced::Theme) -> container::Style {
    container::Style {
        background: Some(BORDER_SUBTLE.into()),
        ..container::Style::default()
    }
}

pub(crate) fn rule_strong_style(_theme: &iced::Theme) -> container::Style {
    container::Style {
        background: Some(BORDER.into()),
        ..container::Style::default()
    }
}

/// Primary brutalist action button: subtle filled surface with accent border at rest.
pub(crate) fn button_primary(_theme: &iced::Theme, status: button::Status) -> button::Style {
    let (background, text_color, border) = match status {
        button::Status::Hovered => (SELECT_BG, SELECT_FG, SELECT_BG),
        button::Status::Pressed => (SELECT_BG, SELECT_FG, BORDER_STRONG),
        button::Status::Disabled => (BG, TEXT_SUBTLE, BORDER_SUBTLE),
        button::Status::Active => (SURFACE_ACTIVE, TEXT, ACCENT),
    };
    button::Style {
        background: Some(background.into()),
        text_color,
        border: Border {
            color: border,
            width: 1.0,
            radius: 0.0.into(),
        },
        ..button::Style::default()
    }
}

/// Secondary brutalist action button: quiet border at rest, crisper on hover, inverted on press.
pub(crate) fn button_secondary(_theme: &iced::Theme, status: button::Status) -> button::Style {
    let (background, text_color, border) = match status {
        button::Status::Hovered => (CARD, TEXT, BORDER),
        button::Status::Pressed => (SELECT_BG, SELECT_FG, BORDER_STRONG),
        button::Status::Disabled => (BG, TEXT_SUBTLE, BORDER_SUBTLE),
        button::Status::Active => (BG, MUTED, BORDER_SUBTLE),
    };
    button::Style {
        background: Some(background.into()),
        text_color,
        border: Border {
            color: border,
            width: 1.0,
            radius: 0.0.into(),
        },
        ..button::Style::default()
    }
}

/// Unbordered clickable line; brightens gently on hover and inverts on press.
pub(crate) fn button_plain(_theme: &iced::Theme, status: button::Status) -> button::Style {
    let (background, text_color) = match status {
        button::Status::Hovered => (CARD, TEXT),
        button::Status::Pressed => (SELECT_BG, SELECT_FG),
        _ => (Color::TRANSPARENT, TEXT),
    };
    button::Style {
        background: Some(background.into()),
        text_color,
        border: Border::default(),
        ..button::Style::default()
    }
}

/// Active/selected toggle chip: calm filled surface with accent text and border.
pub(crate) fn button_chip(_theme: &iced::Theme, status: button::Status) -> button::Style {
    let (background, text_color, border) = match status {
        button::Status::Hovered | button::Status::Pressed => (SELECT_BG, SELECT_FG, SELECT_BG),
        button::Status::Disabled => (BG, TEXT_SUBTLE, BORDER_SUBTLE),
        button::Status::Active => (SURFACE_ACTIVE, ACCENT, ACCENT),
    };
    button::Style {
        background: Some(background.into()),
        text_color,
        border: Border {
            color: border,
            width: 1.0,
            radius: 0.0.into(),
        },
        ..button::Style::default()
    }
}

/// Inactive toggle chip for filter headers and segmented controls.
pub(crate) fn button_chip_inactive(_theme: &iced::Theme, status: button::Status) -> button::Style {
    let (background, text_color, border) = match status {
        button::Status::Hovered | button::Status::Pressed => (CARD, TEXT, BORDER),
        button::Status::Disabled => (Color::TRANSPARENT, TEXT_SUBTLE, BORDER_SUBTLE),
        button::Status::Active => (Color::TRANSPARENT, TEXT_SUBTLE, BORDER_SUBTLE),
    };
    button::Style {
        background: Some(background.into()),
        text_color,
        border: Border {
            color: border,
            width: 1.0,
            radius: 0.0.into(),
        },
        ..button::Style::default()
    }
}

/// Calm summary chip for active filters when the filter editor is collapsed.
pub(crate) fn button_filter_summary(_theme: &iced::Theme, status: button::Status) -> button::Style {
    let (background, text_color, border) = match status {
        button::Status::Hovered | button::Status::Pressed => (SURFACE_ACTIVE, TEXT, ACCENT),
        button::Status::Disabled => (CARD, TEXT_SUBTLE, BORDER_SUBTLE),
        button::Status::Active => (CARD, TEXT, BORDER),
    };
    button::Style {
        background: Some(background.into()),
        text_color,
        border: Border {
            color: border,
            width: 1.0,
            radius: 0.0.into(),
        },
        ..button::Style::default()
    }
}

#[allow(dead_code)]
pub(crate) fn checkbox_style(_theme: &iced::Theme, status: checkbox::Status) -> checkbox::Style {
    let (is_checked, is_hovered, is_disabled) = match status {
        checkbox::Status::Active { is_checked } => (is_checked, false, false),
        checkbox::Status::Hovered { is_checked } => (is_checked, true, false),
        checkbox::Status::Disabled { is_checked } => (is_checked, false, true),
    };

    checkbox::Style {
        background: if is_checked {
            SELECT_BG.into()
        } else {
            BG.into()
        },
        icon_color: SELECT_FG,
        border: Border {
            color: match (is_checked, is_hovered, is_disabled) {
                (_, _, true) => BORDER,
                (_, true, _) => ACCENT,
                (true, _, _) => BORDER_STRONG,
                _ => BORDER,
            },
            width: 1.0,
            radius: 0.0.into(),
        },
        text_color: Some(if is_disabled { DIM } else { TEXT }),
    }
}

/// Square 1px input field; turns border to `ACCENT` on focus or invalid value.
pub(crate) fn input_style(
    valid: bool,
) -> impl Fn(&iced::Theme, text_input::Status) -> text_input::Style {
    move |_theme, status| {
        let border = if !valid {
            ACCENT
        } else {
            match status {
                text_input::Status::Focused { .. } => ACCENT,
                text_input::Status::Hovered => BORDER_STRONG,
                _ => BORDER,
            }
        };

        text_input::Style {
            background: BG.into(),
            border: Border {
                color: border,
                width: 1.0,
                radius: 0.0.into(),
            },
            icon: MUTED,
            placeholder: TEXT_SUBTLE,
            value: TEXT,
            selection: SELECTION,
        }
    }
}

/// Compact filter bound input: clear when its row is active, visually muted when inactive.
pub(crate) fn filter_input_style(
    valid: bool,
    active: bool,
) -> impl Fn(&iced::Theme, text_input::Status) -> text_input::Style {
    move |_theme, status| {
        let border = if !valid {
            ACCENT
        } else {
            match (status, active) {
                (text_input::Status::Focused { .. }, _) => ACCENT,
                (text_input::Status::Hovered, true) => BORDER_STRONG,
                (text_input::Status::Hovered, false) => BORDER,
                (_, true) => BORDER,
                (_, false) => BORDER_SUBTLE,
            }
        };

        text_input::Style {
            background: if active { BG.into() } else { CARD.into() },
            border: Border {
                color: border,
                width: 1.0,
                radius: 0.0.into(),
            },
            icon: MUTED,
            placeholder: TEXT_SUBTLE,
            value: if active { TEXT } else { TEXT_SUBTLE },
            selection: SELECTION,
        }
    }
}

/// Square 8px vertical scrollbar: `bg_alt` track, `border_strong` thumb, `accent` while dragged.
pub(crate) fn scrollable_style(
    theme: &iced::Theme,
    status: scrollable::Status,
) -> scrollable::Style {
    let mut style = scrollable::default(theme, status);
    let scroller_color = match status {
        scrollable::Status::Dragged {
            is_vertical_scrollbar_dragged: true,
            ..
        } => ACCENT,
        scrollable::Status::Hovered {
            is_vertical_scrollbar_hovered: true,
            ..
        } => TEXT,
        _ => BORDER_STRONG,
    };
    style.vertical_rail = scrollable::Rail {
        background: Some(CARD.into()),
        border: Border {
            color: BORDER_SUBTLE,
            width: 1.0,
            radius: 0.0.into(),
        },
        scroller: scrollable::Scroller {
            background: scroller_color.into(),
            border: Border {
                color: Color::TRANSPARENT,
                width: 0.0,
                radius: 0.0.into(),
            },
        },
    };
    style
}
