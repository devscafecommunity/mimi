//! Visual design: palette and widget styles.

use iced::widget::{button, container, markdown, scrollable, text_editor};
use iced::{color, Background, Border, Color, Shadow, Theme, Vector};

pub const BG0: Color = color!(0x0b0d12); // window
pub const BG1: Color = color!(0x12151c); // bars, the composer
pub const BG2: Color = color!(0x191d27); // answers
pub const BG3: Color = color!(0x222835); // hover
pub const BORDER: Color = color!(0x262c39);
pub const TEXT: Color = color!(0xe8ecf2);
pub const TEXT_DIM: Color = color!(0x9aa4b4);
pub const TEXT_FAINT: Color = color!(0x687388);
pub const ACCENT: Color = color!(0x7c9cff);
pub const OK: Color = color!(0x3ddc97);
pub const WARN: Color = color!(0xffc857);
pub const FAIL: Color = color!(0xff5c7a);

pub const RADIUS: f32 = 14.0;
/// The conversation and the composer are a column of this width at most.
pub const COLUMN: f32 = 820.0;

pub fn with_alpha(color: Color, a: f32) -> Color {
    Color { a, ..color }
}

pub fn theme() -> Theme {
    Theme::custom(
        "mimi",
        iced::theme::Palette {
            background: BG0,
            text: TEXT,
            primary: ACCENT,
            success: OK,
            warning: WARN,
            danger: FAIL,
        },
    )
}

fn rounded(radius: f32, color: Color) -> Border {
    Border {
        radius: radius.into(),
        width: 1.0,
        color,
    }
}

// ---- containers ----------------------------------------------------------

pub fn window(_: &Theme) -> container::Style {
    container::Style {
        background: Some(BG0.into()),
        text_color: Some(TEXT),
        ..Default::default()
    }
}

pub fn bar(_: &Theme) -> container::Style {
    container::Style {
        background: Some(BG1.into()),
        border: Border {
            width: 0.0,
            ..Border::default()
        },
        ..Default::default()
    }
}

/// What the user said: tinted with the accent, on the right.
pub fn said(_: &Theme) -> container::Style {
    container::Style {
        background: Some(with_alpha(ACCENT, 0.16).into()),
        border: rounded(RADIUS, with_alpha(ACCENT, 0.35)),
        text_color: Some(TEXT),
        ..Default::default()
    }
}

/// What the model answered.
pub fn answered(_: &Theme) -> container::Style {
    container::Style {
        background: Some(BG2.into()),
        border: rounded(RADIUS, BORDER),
        text_color: Some(TEXT),
        ..Default::default()
    }
}

/// A line of the window itself between the messages, in the colour of its kind.
pub fn note(tint: Color) -> impl Fn(&Theme) -> container::Style {
    move |_| container::Style {
        background: Some(with_alpha(tint, 0.10).into()),
        border: rounded(10.0, with_alpha(tint, 0.35)),
        text_color: Some(TEXT),
        ..Default::default()
    }
}

/// A listing inside an answer.
pub fn code(_: &Theme) -> container::Style {
    container::Style {
        background: Some(BG0.into()),
        border: rounded(10.0, BORDER),
        text_color: Some(color!(0xd6deeb)),
        ..Default::default()
    }
}

pub fn pill(_: &Theme) -> container::Style {
    container::Style {
        background: Some(BG2.into()),
        border: rounded(999.0, BORDER),
        ..Default::default()
    }
}

pub fn dot(tint: Color) -> impl Fn(&Theme) -> container::Style {
    move |_| container::Style {
        background: Some(tint.into()),
        border: Border {
            radius: 999.0.into(),
            ..Border::default()
        },
        ..Default::default()
    }
}

pub fn composer(_: &Theme) -> container::Style {
    container::Style {
        background: Some(BG1.into()),
        border: rounded(RADIUS, BORDER),
        shadow: Shadow {
            color: with_alpha(Color::BLACK, 0.35),
            offset: Vector::new(0.0, 6.0),
            blur_radius: 24.0,
        },
        ..Default::default()
    }
}

// ---- buttons -------------------------------------------------------------

fn pressable(
    idle: Color,
    hovered: Color,
    text: Color,
    border: Color,
) -> impl Fn(&Theme, button::Status) -> button::Style {
    move |_, status| {
        let background = match status {
            button::Status::Hovered | button::Status::Pressed => hovered,
            button::Status::Active | button::Status::Disabled => idle,
        };
        let faded = matches!(status, button::Status::Disabled);
        button::Style {
            background: Some(Background::Color(background)),
            text_color: if faded { TEXT_FAINT } else { text },
            border: rounded(10.0, border),
            ..Default::default()
        }
    }
}

/// The one thing to do next: send.
pub fn primary() -> impl Fn(&Theme, button::Status) -> button::Style {
    let quiet = pressable(BG2, BG2, TEXT_FAINT, BORDER);
    let loud = pressable(ACCENT, color!(0x93adff), BG0, ACCENT);
    move |theme, status| match status {
        button::Status::Disabled => quiet(theme, status),
        _ => loud(theme, status),
    }
}

/// Stops the answer being written.
pub fn stop() -> impl Fn(&Theme, button::Status) -> button::Style {
    pressable(
        with_alpha(FAIL, 0.14),
        with_alpha(FAIL, 0.26),
        FAIL,
        with_alpha(FAIL, 0.45),
    )
}

pub fn quiet() -> impl Fn(&Theme, button::Status) -> button::Style {
    pressable(BG1, BG3, TEXT_DIM, BORDER)
}

/// A button that is only its label until the pointer is over it.
pub fn bare() -> impl Fn(&Theme, button::Status) -> button::Style {
    pressable(Color::TRANSPARENT, BG3, TEXT_FAINT, Color::TRANSPARENT)
}

/// A question offered on the empty window.
pub fn suggestion() -> impl Fn(&Theme, button::Status) -> button::Style {
    pressable(BG1, BG3, TEXT, BORDER)
}

// ---- the rest ------------------------------------------------------------

/// The composer's text: no frame of its own, the container around it draws one.
pub fn draft(_: &Theme, _: text_editor::Status) -> text_editor::Style {
    text_editor::Style {
        background: Background::Color(Color::TRANSPARENT),
        border: Border::default(),
        placeholder: TEXT_FAINT,
        value: TEXT,
        selection: with_alpha(ACCENT, 0.35),
    }
}

pub fn scroll(theme: &Theme, status: scrollable::Status) -> scrollable::Style {
    let mut style = scrollable::default(theme, status);
    let rail = |mut rail: scrollable::Rail| {
        rail.background = None;
        rail.border = Border::default();
        rail.scroller.background = Background::Color(BG3);
        rail.scroller.border = rounded(999.0, Color::TRANSPARENT);
        rail
    };
    style.vertical_rail = rail(style.vertical_rail);
    style.horizontal_rail = rail(style.horizontal_rail);
    style
}

/// How an answer's Markdown is drawn.
pub fn answer_text() -> markdown::Settings {
    let mut style = markdown::Style::from_palette(theme().palette());
    style.link_color = ACCENT;
    style.inline_code_color = color!(0xc8d3ff);
    markdown::Settings::with_text_size(15, style)
}
