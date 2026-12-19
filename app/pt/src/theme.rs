//! Visual palette, typography, and iced widget styles for the overlay panel.

use iced::font::Weight;
use iced::widget::{button, checkbox, container, scrollable, text_input};
use iced::{Border, Color, Font};

/// The panel's colour scale: the dark surface the game shows through, three text levels and the
/// violet accent. The four text levels are the whole hierarchy — a value is either the answer, a
/// supporting fact, a label, or a highlight.
pub(crate) const BG: Color = Color::from_rgb(0.055, 0.063, 0.078);
pub(crate) const CARD: Color = Color::from_rgb(0.086, 0.098, 0.122);
pub(crate) const CARD_HOVER: Color = Color::from_rgb(0.114, 0.129, 0.161);
pub(crate) const BORDER: Color = Color::from_rgb(0.18, 0.20, 0.25);
pub(crate) const TEXT: Color = Color::from_rgb(0.91, 0.93, 0.96);
pub(crate) const MUTED: Color = Color::from_rgb(0.66, 0.70, 0.77);
/// Also used for disabled labels: still above 4.5:1 on [`BG`], so a dimmed control stays readable.
pub(crate) const DIM: Color = Color::from_rgb(0.54, 0.58, 0.66);
pub(crate) const ACCENT: Color = Color::from_rgb(0.68, 0.55, 0.99);
pub(crate) const ACCENT_INK: Color = Color::from_rgb(0.05, 0.05, 0.08);
pub(crate) const ACCENT_SOFT: Color = Color::from_rgb(0.22, 0.18, 0.34);
pub(crate) const DANGER: Color = Color::from_rgb(0.96, 0.53, 0.53);

pub(crate) const SEMIBOLD: Font = Font {
    weight: Weight::Semibold,
    ..Font::DEFAULT
};
pub(crate) const MONO: Font = Font::MONOSPACE;

/// Fresh listings are bright, a day-old one is muted, an old one is dim: the panel answers "can I
/// still buy this" as much as "what does it cost".
pub(crate) fn age_color(age: Option<i64>) -> Color {
    match age {
        Some(seconds) if seconds < 3_600 => TEXT,
        Some(seconds) if seconds < 86_400 => MUTED,
        _ => DIM,
    }
}

pub(crate) fn panel_style(_theme: &iced::Theme) -> container::Style {
    container::Style {
        background: Some(BG.into()),
        border: Border {
            color: BORDER,
            width: 1.0,
            radius: 10.0.into(),
        },
        ..container::Style::default()
    }
}

pub(crate) fn card_style(_theme: &iced::Theme) -> container::Style {
    container::Style {
        background: Some(CARD.into()),
        border: Border {
            color: BORDER,
            width: 1.0,
            radius: 8.0.into(),
        },
        ..container::Style::default()
    }
}

pub(crate) fn button_primary(_theme: &iced::Theme, status: button::Status) -> button::Style {
    let (background, text_color) = match status {
        button::Status::Hovered => (ACCENT, ACCENT_INK),
        button::Status::Pressed => (Color::from_rgb(0.58, 0.45, 0.90), ACCENT_INK),
        button::Status::Disabled => (CARD, DIM),
        button::Status::Active => (ACCENT, ACCENT_INK),
    };
    button::Style {
        background: Some(background.into()),
        text_color,
        border: Border {
            color: background,
            width: 0.0,
            radius: 6.0.into(),
        },
        ..button::Style::default()
    }
}

pub(crate) fn button_secondary(_theme: &iced::Theme, status: button::Status) -> button::Style {
    let (background, text_color, border) = match status {
        button::Status::Hovered => (CARD_HOVER, TEXT, MUTED),
        button::Status::Pressed => (CARD, TEXT, ACCENT),
        button::Status::Disabled => (Color::TRANSPARENT, DIM, BORDER),
        button::Status::Active => (Color::TRANSPARENT, MUTED, BORDER),
    };
    button::Style {
        background: Some(background.into()),
        text_color,
        border: Border {
            color: border,
            width: 1.0,
            radius: 6.0.into(),
        },
        ..button::Style::default()
    }
}

/// A button that is only a clickable line or chip; the colours live on its child text.
pub(crate) fn button_plain(_theme: &iced::Theme, status: button::Status) -> button::Style {
    let background = match status {
        button::Status::Hovered => CARD,
        _ => Color::TRANSPARENT,
    };
    button::Style {
        background: Some(background.into()),
        text_color: TEXT,
        border: Border::default(),
        ..button::Style::default()
    }
}

pub(crate) fn button_chip(_theme: &iced::Theme, status: button::Status) -> button::Style {
    let (background, border) = match status {
        button::Status::Hovered => (ACCENT_SOFT, ACCENT),
        _ => (
            Color::from_rgb(0.13, 0.12, 0.19),
            Color::from_rgb(0.30, 0.26, 0.44),
        ),
    };
    button::Style {
        background: Some(background.into()),
        text_color: ACCENT,
        border: Border {
            color: border,
            width: 1.0,
            radius: 6.0.into(),
        },
        ..button::Style::default()
    }
}

pub(crate) fn checkbox_style(_theme: &iced::Theme, status: checkbox::Status) -> checkbox::Style {
    let (is_checked, is_hovered, is_disabled) = match status {
        checkbox::Status::Active { is_checked } => (is_checked, false, false),
        checkbox::Status::Hovered { is_checked } => (is_checked, true, false),
        checkbox::Status::Disabled { is_checked } => (is_checked, false, true),
    };

    checkbox::Style {
        background: if is_checked {
            ACCENT.into()
        } else {
            Color::TRANSPARENT.into()
        },
        icon_color: ACCENT_INK,
        border: Border {
            color: match (is_checked, is_hovered, is_disabled) {
                (true, _, _) => ACCENT,
                (_, _, true) => BORDER,
                (_, true, _) => MUTED,
                _ => DIM,
            },
            width: 1.0,
            radius: 3.0.into(),
        },
        text_color: Some(if is_disabled { DIM } else { MUTED }),
    }
}

/// A min/max field; `valid` is false when the text is not a number, which turns the border red
/// instead of silently searching something else.
pub(crate) fn input_style(
    valid: bool,
) -> impl Fn(&iced::Theme, text_input::Status) -> text_input::Style {
    move |_theme, status| {
        let border = if !valid {
            DANGER
        } else {
            match status {
                text_input::Status::Focused { .. } => ACCENT,
                text_input::Status::Hovered => MUTED,
                _ => BORDER,
            }
        };

        text_input::Style {
            background: Color::from_rgb(0.035, 0.040, 0.050).into(),
            border: Border {
                color: border,
                width: 1.0,
                radius: 4.0.into(),
            },
            icon: MUTED,
            placeholder: DIM,
            value: TEXT,
            selection: ACCENT_SOFT,
        }
    }
}

/// Slim rounded vertical scrollbar sitting cleanly on a transparent rail.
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
        } => MUTED,
        _ => BORDER,
    };
    style.vertical_rail = scrollable::Rail {
        background: None,
        border: Border::default(),
        scroller: scrollable::Scroller {
            background: scroller_color.into(),
            border: Border {
                color: Color::TRANSPARENT,
                width: 0.0,
                radius: 3.0.into(),
            },
        },
    };
    style
}
