//! Look and feel: dark, quiet surfaces, colour used only where it means
//! something. The three mode colours follow the power-button light on the
//! machine itself — blue, white, red — so the window and the hardware agree.

use iced::theme::Palette;
use iced::widget::{button, container, progress_bar, slider};
use iced::{Background, Border, Color, Font, Theme};

pub const BG: Color = Color::from_rgb8(0x0c, 0x0d, 0x10);
pub const CARD: Color = Color::from_rgb8(0x15, 0x17, 0x1c);
pub const CARD_HOVER: Color = Color::from_rgb8(0x1c, 0x1f, 0x25);
pub const LINE: Color = Color::from_rgb8(0x25, 0x28, 0x30);
pub const TEXT: Color = Color::from_rgb8(0xec, 0xed, 0xf0);
pub const MUTED: Color = Color::from_rgb8(0x86, 0x8c, 0x97);
pub const FAINT: Color = Color::from_rgb8(0x55, 0x5a, 0x64);

pub const QUIET: Color = Color::from_rgb8(0x3f, 0x8c, 0xff);
pub const BALANCED: Color = Color::from_rgb8(0xf2, 0xf3, 0xf5);
pub const PERFORMANCE: Color = Color::from_rgb8(0xe8, 0x2c, 0x2c);
pub const GOOD: Color = Color::from_rgb8(0x34, 0xc7, 0x59);
pub const WARN: Color = Color::from_rgb8(0xff, 0xb3, 0x20);

pub const FAMILY: &str = "Noto Sans";

pub fn font() -> Font {
    Font::with_name(FAMILY)
}

pub fn bold() -> Font {
    Font {
        weight: iced::font::Weight::Bold,
        ..font()
    }
}

pub fn semibold() -> Font {
    Font {
        weight: iced::font::Weight::Semibold,
        ..font()
    }
}

pub fn theme() -> Theme {
    Theme::custom(
        "Legion Center",
        Palette {
            background: BG,
            text: TEXT,
            primary: PERFORMANCE,
            success: GOOD,
            warning: WARN,
            danger: PERFORMANCE,
        },
    )
}

pub fn card(_: &Theme) -> container::Style {
    container::Style {
        text_color: Some(TEXT),
        background: Some(Background::Color(CARD)),
        border: Border {
            color: LINE,
            width: 1.0,
            radius: 16.0.into(),
        },
        ..Default::default()
    }
}

/// A mode tile: the mode's colour shows only as a thin rim and a tint when it
/// is the active one, so the screen does not shout.
pub fn mode_tile(accent: Color, active: bool) -> impl Fn(&Theme, button::Status) -> button::Style {
    move |_, status| {
        let hovered = matches!(status, button::Status::Hovered | button::Status::Pressed);
        let background = if active {
            accent.scale_alpha(0.13)
        } else if hovered {
            CARD_HOVER
        } else {
            CARD
        };
        button::Style {
            background: Some(Background::Color(background)),
            text_color: TEXT,
            border: Border {
                color: if active { accent } else { LINE },
                width: if active { 2.0 } else { 1.0 },
                radius: 16.0.into(),
            },
            ..Default::default()
        }
    }
}

/// A small segmented choice, used for the charging policy.
pub fn chip(active: bool) -> impl Fn(&Theme, button::Status) -> button::Style {
    move |_, status| {
        let hovered = matches!(status, button::Status::Hovered | button::Status::Pressed);
        button::Style {
            background: Some(Background::Color(if active {
                TEXT
            } else if hovered {
                CARD_HOVER
            } else {
                Color::TRANSPARENT
            })),
            text_color: if active { BG } else { TEXT },
            border: Border {
                color: if active { TEXT } else { LINE },
                width: 1.0,
                radius: 999.0.into(),
            },
            ..Default::default()
        }
    }
}

pub fn meter(colour: Color) -> impl Fn(&Theme) -> progress_bar::Style {
    move |_| progress_bar::Style {
        background: Background::Color(LINE),
        bar: Background::Color(colour),
        border: Border {
            radius: 999.0.into(),
            ..Default::default()
        },
    }
}

/// Green while there is room, amber when close, red at the edge.
pub fn heat(value: f64, limit: f64) -> Color {
    let frac = if limit > 0.0 { value / limit } else { 0.0 };
    if frac >= 0.95 {
        PERFORMANCE
    } else if frac >= 0.85 {
        WARN
    } else {
        GOOD
    }
}

/// The one strong action on a page.
pub fn primary(_: &Theme, status: button::Status) -> button::Style {
    let base = match status {
        button::Status::Hovered | button::Status::Pressed => Color::from_rgb8(0xf0, 0x3a, 0x3a),
        button::Status::Disabled => LINE,
        button::Status::Active => PERFORMANCE,
    };
    button::Style {
        background: Some(Background::Color(base)),
        text_color: if matches!(status, button::Status::Disabled) {
            FAINT
        } else {
            TEXT
        },
        border: Border {
            radius: 999.0.into(),
            ..Default::default()
        },
        ..Default::default()
    }
}

pub fn slider_style(_: &Theme, status: slider::Status) -> slider::Style {
    let handle = match status {
        slider::Status::Active => TEXT,
        slider::Status::Hovered | slider::Status::Dragged => Color::WHITE,
    };
    slider::Style {
        rail: slider::Rail {
            backgrounds: (Background::Color(TEXT), Background::Color(LINE)),
            width: 4.0,
            border: Border {
                radius: 999.0.into(),
                ..Default::default()
            },
        },
        handle: slider::Handle {
            shape: slider::HandleShape::Circle { radius: 8.0 },
            background: Background::Color(handle),
            border_width: 2.0,
            border_color: BG,
        },
    }
}
