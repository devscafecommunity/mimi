//! What the window looks like.

use iced::widget::{
    button, column, container, markdown, row, scrollable, space, text, text_editor, Column,
};
use iced::{keyboard, Center, Color, Element, Fill, Font};

use crate::app::{Answer, App, Entry, Message, Note, NoteKind, DRAFT, TRANSCRIPT};
use crate::brain::Status;
use crate::style;

/// Questions offered while the conversation is empty.
const SUGGESTIONS: [&str; 3] = [
    "What can you help me with?",
    "Explain what a mutex is in two sentences.",
    "Write a haiku about a quiet server room.",
];

const BOLD: Font = Font {
    weight: iced::font::Weight::Bold,
    ..Font::DEFAULT
};

pub(crate) fn window(app: &App) -> Element<'_, Message> {
    let body = match app.entries.is_empty() {
        true => welcome(app),
        false => transcript(app),
    };

    container(column![header(app), body, composer(app)])
        .width(Fill)
        .height(Fill)
        .style(style::window)
        .into()
}

// ---- the bar at the top --------------------------------------------------

fn header(app: &App) -> Element<'_, Message> {
    let new_conversation = button(text("New conversation").size(13))
        .padding([6, 12])
        .style(style::quiet())
        .on_press_maybe((!app.entries.is_empty()).then_some(Message::NewConversation));

    let bar = row![
        text("MiMi").size(18).font(BOLD),
        model(app.status.as_ref()),
        space::horizontal(),
        modules(app.status.as_ref()),
        memory(app.status.as_ref()),
        play_button(app),
        new_conversation,
    ]
    .spacing(14)
    .align_y(Center);

    let trouble = app
        .status
        .as_ref()
        .and_then(|status| status.trouble.as_deref())
        .map(unreachable);

    container(column![bar].push(trouble).spacing(10))
        .padding([12, 18])
        .width(Fill)
        .style(style::bar)
        .into()
}

/// Lets the game be played together, between messages. Shown only once a module that
/// can be played was found: there is nothing to offer otherwise.
fn play_button(app: &App) -> Element<'_, Message> {
    let can_play = app.status.as_ref().is_some_and(|status| status.can_play);
    if !can_play {
        return space::horizontal().width(0).into();
    }
    let label = match app.playing {
        true => "Stop playing",
        false => "Play Mindustry",
    };
    match app.playing {
        true => button(text(label).size(13))
            .padding([6, 12])
            .style(style::stop())
            .on_press(Message::TogglePlay),
        false => button(text(label).size(13))
            .padding([6, 12])
            .style(style::quiet())
            .on_press(Message::TogglePlay),
    }
    .into()
}

/// The model in use, with a dot that says whether it can be asked.
fn model(status: Option<&Status>) -> Element<'_, Message> {
    let (tint, label) = match status {
        None => (style::TEXT_FAINT, "Looking for the model…"),
        Some(status) if status.trouble.is_some() => (style::FAIL, status.model.as_str()),
        Some(status) => (style::OK, status.model.as_str()),
    };
    let dot = container(space::horizontal().width(8))
        .height(8)
        .style(style::dot(tint));

    container(
        row![dot, text(label).size(13).color(style::TEXT_DIM)]
            .spacing(8)
            .align_y(Center),
    )
    .padding([5, 12])
    .style(style::pill)
    .into()
}

fn memory(status: Option<&Status>) -> Element<'_, Message> {
    let line = status.map_or(String::new(), |status| format!("Memory: {}", status.memory));
    text(line).size(12).color(style::TEXT_FAINT).into()
}

/// Which modules were found, so the user knows what MiMi can be asked to use.
fn modules(status: Option<&Status>) -> Element<'_, Message> {
    let line = status.map_or(String::new(), |status| {
        format!("Modules: {}", status.modules)
    });
    text(line).size(12).color(style::TEXT_FAINT).into()
}

/// Why the model cannot be asked, and a way to look again.
fn unreachable(trouble: &str) -> Element<'_, Message> {
    let retry = button(text("Try again").size(13))
        .padding([4, 10])
        .style(style::quiet())
        .on_press(Message::Refresh);

    container(
        row![
            text(format!("The model cannot be asked: {trouble}")).size(13),
            space::horizontal(),
            retry
        ]
        .spacing(12)
        .align_y(Center),
    )
    .padding([8, 12])
    .width(Fill)
    .style(style::note(style::FAIL))
    .into()
}

// ---- the conversation ----------------------------------------------------

fn welcome(app: &App) -> Element<'_, Message> {
    let offered = SUGGESTIONS.iter().map(|question| {
        button(text(*question).size(14))
            .padding([10, 14])
            .width(Fill)
            .style(style::suggestion())
            .on_press_maybe(
                app.can_ask(question)
                    .then(|| Message::Ask((*question).to_string())),
            )
            .into()
    });

    let greeting = column![
        text("What shall we talk about?").size(28).font(BOLD),
        text("The answers come from a model running on this machine.")
            .size(14)
            .color(style::TEXT_DIM),
    ]
    .spacing(8)
    .align_x(Center);

    let page = column![greeting, Column::with_children(offered).spacing(8)]
        .spacing(28)
        .align_x(Center)
        .max_width(520);

    container(page).center(Fill).padding(24).into()
}

fn transcript(app: &App) -> Element<'_, Message> {
    let last = app.entries.len().saturating_sub(1);
    let entries = app.entries.iter().enumerate().map(|(index, entry)| {
        let being_written = app.is_answering() && index == last;
        let copied = app.copied == Some(index);
        match entry {
            Entry::Said(said) => question(said),
            Entry::Answered(answer) => reply(index, answer, being_written, copied),
            Entry::Note(shown) => note(shown),
        }
    });

    let list = Column::with_children(entries)
        .spacing(14)
        .max_width(style::COLUMN);

    scrollable(container(list).center_x(Fill).padding([18, 24]))
        .id(TRANSCRIPT)
        .anchor_bottom()
        .height(Fill)
        .style(style::scroll)
        .into()
}

fn question(said: &str) -> Element<'_, Message> {
    let bubble = container(text(said).size(15))
        .padding([10, 14])
        .max_width(620)
        .style(style::said);

    row![space::horizontal(), bubble].into()
}

fn reply(index: usize, answer: &Answer, being_written: bool, copied: bool) -> Element<'_, Message> {
    let body: Element<'_, Message> = match answer.text.is_empty() {
        true => text("Thinking…").size(15).color(style::TEXT_FAINT).into(),
        false => markdown::view_with(answer.shown.items(), style::answer_text(), &Answered),
    };
    let copy = button(text(if copied { "Copied" } else { "Copy" }).size(12))
        .padding([3, 8])
        .style(style::bare())
        .on_press(Message::Copy(index));
    // An answer still being written has nothing final to copy.
    let footer = (!being_written).then(|| row![space::horizontal(), copy]);

    let bubble = container(column![body].push(footer).spacing(6))
        .padding([12, 16])
        .max_width(720)
        .style(style::answered);

    // No spacer beside it: a code block fills its bubble, and next to a spacer the
    // bubble would be given half of the column.
    container(bubble).align_left(Fill).into()
}

/// How the Markdown of an answer is drawn: as iced draws it, except for code.
struct Answered;

impl<'a> markdown::Viewer<'a, Message> for Answered {
    fn on_link_click(url: markdown::Uri) -> Message {
        Message::Link(url)
    }

    /// Code in a fixed-width font, with its language and a button that copies it.
    fn code_block(
        &self,
        settings: markdown::Settings,
        language: Option<&'a str>,
        code: &'a str,
        _lines: &'a [markdown::Text],
    ) -> Element<'a, Message> {
        let language = language.filter(|name| !name.is_empty()).unwrap_or("code");
        let copy = button(text("Copy code").size(12))
            .padding([2, 8])
            .style(style::bare())
            .on_press(Message::CopyCode(code.to_string()));
        let title = row![
            text(language).size(12).color(style::TEXT_FAINT),
            space::horizontal(),
            copy
        ]
        .align_y(Center);

        let lines = text(code.trim_end())
            .font(Font::MONOSPACE)
            .size(settings.code_size);
        let sideways = scrollable::Direction::Horizontal(
            scrollable::Scrollbar::new().width(4).scroller_width(4),
        );
        let listing = scrollable(container(lines).padding(iced::Padding {
            top: 2.0,
            right: 0.0,
            bottom: 12.0,
            left: 0.0,
        }))
        .direction(sideways)
        .style(style::scroll);

        container(column![title, listing].spacing(6))
            .padding([8, 12])
            .width(Fill)
            .style(style::code)
            .into()
    }
}

fn note(note: &Note) -> Element<'_, Message> {
    let tint: Color = match note.kind {
        NoteKind::Info => style::TEXT_FAINT,
        NoteKind::Trouble => style::FAIL,
        NoteKind::Played => style::OK,
    };
    container(text(note.text.as_str()).size(13).color(style::TEXT_DIM))
        .padding([8, 12])
        .width(Fill)
        .style(style::note(tint))
        .into()
}

// ---- where the next message is typed -------------------------------------

fn composer(app: &App) -> Element<'_, Message> {
    let draft = text_editor(&app.draft)
        .id(DRAFT)
        .placeholder("Message MiMi")
        .size(15)
        .padding(4)
        .min_height(26)
        .max_height(180)
        .style(style::draft)
        .on_action(Message::Draft)
        .key_binding(keys);

    let action = match app.is_answering() {
        true => button(text("Stop").size(14))
            .padding([8, 16])
            .style(style::stop())
            .on_press(Message::Stop),
        false => button(text("Send").size(14))
            .padding([8, 16])
            .style(style::primary())
            .on_press_maybe(app.can_ask(&app.draft.text()).then_some(Message::Send)),
    };

    let field = container(row![draft, action].spacing(10).align_y(iced::Bottom))
        .padding(10)
        .style(style::composer);

    let hint = row![
        text("Enter sends · Shift+Enter starts a new line · Esc stops an answer")
            .size(12)
            .color(style::TEXT_FAINT),
        space::horizontal(),
        text(remembered(app)).size(12).color(style::TEXT_FAINT),
    ];

    let column = column![field, hint].spacing(8).max_width(style::COLUMN);
    container(column)
        .center_x(Fill)
        .padding(iced::Padding {
            top: 6.0,
            right: 24.0,
            bottom: 14.0,
            left: 24.0,
        })
        .into()
}

/// How much of the conversation the model is still sent.
fn remembered(app: &App) -> String {
    match app.conversation.len() {
        0 => String::new(),
        1 => "1 exchange in the model's context".to_string(),
        count => format!("{count} exchanges in the model's context"),
    }
}

/// Enter sends, Shift+Enter breaks the line, Escape stops the answer.
fn keys(press: text_editor::KeyPress) -> Option<text_editor::Binding<Message>> {
    use keyboard::key::Named;
    use text_editor::Binding;

    match press.key.as_ref() {
        keyboard::Key::Named(Named::Enter) if press.modifiers.shift() => Some(Binding::Enter),
        keyboard::Key::Named(Named::Enter) => Some(Binding::Custom(Message::Send)),
        keyboard::Key::Named(Named::Escape) => Some(Binding::Custom(Message::Stop)),
        _ => Binding::from_key_press(press),
    }
}
