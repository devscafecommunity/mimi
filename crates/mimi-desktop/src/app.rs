//! The window's state and what each message does to it.

use std::sync::Arc;

use iced::keyboard::{self, key::Named, Key};
use iced::widget::{markdown, operation, scrollable, text_editor};
use iced::{clipboard, task, Element, Subscription, Task, Theme};
use mimi_cli::ai::Exchange;
use mimi_cli::repl::Conversation;

use crate::brain::{Brain, Event, Status, Turn};
use crate::tools::PlayControl;
use crate::{style, view};

/// The scrolling list of messages.
pub(crate) const TRANSCRIPT: &str = "transcript";
/// Where the next message is typed.
pub(crate) const DRAFT: &str = "draft";

#[derive(Debug, Clone)]
pub enum Message {
    /// Ask the brain again which model answers and whether it can be reached.
    Refresh,
    StatusChecked(Status),
    /// Something was typed, pasted or moved in the composer.
    Draft(text_editor::Action),
    /// Send what is in the composer.
    Send,
    /// Send this text, whatever is in the composer.
    Ask(String),
    /// News of the answer to the turn with this number.
    Answer(u64, Event),
    /// Stop the answer being written.
    Stop,
    NewConversation,
    /// Copy the text of the entry at this position.
    Copy(usize),
    /// Copy a listing out of an answer.
    CopyCode(String),
    /// A link in an answer was clicked.
    Link(markdown::Uri),
    /// A key was pressed while no widget wanted it.
    Key(keyboard::Event),
    /// A moment to try another turn of play, if it is on and the last one is done.
    PlayTick,
    /// A turn of play finished, with the line to show for it.
    PlayTurnDone(String),
}

/// One thing in the list of messages.
pub(crate) enum Entry {
    Said(String),
    Answered(Answer),
    Note(Note),
}

/// An answer, as text and as the Markdown drawn from it.
#[derive(Default)]
pub(crate) struct Answer {
    pub(crate) text: String,
    pub(crate) shown: markdown::Content,
}

impl Answer {
    fn push(&mut self, piece: &str) {
        self.text.push_str(piece);
        self.shown.push_str(piece);
    }
}

/// A line from the window itself.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Note {
    pub(crate) kind: NoteKind,
    pub(crate) text: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum NoteKind {
    Info,
    Trouble,
    /// A turn of playing the game together, said on its own between messages.
    Played,
}

impl Entry {
    fn note(kind: NoteKind, text: impl Into<String>) -> Self {
        Entry::Note(Note {
            kind,
            text: text.into(),
        })
    }

    /// What copying this entry puts on the clipboard.
    fn text(&self) -> &str {
        match self {
            Entry::Said(text) => text,
            Entry::Answered(answer) => &answer.text,
            Entry::Note(note) => &note.text,
        }
    }
}

/// The turn being answered.
struct Answering {
    turn: u64,
    question: String,
    /// Stops the answer when the user asks, and when this is dropped.
    _stream: task::Handle,
}

pub struct App {
    brain: Arc<dyn Brain>,
    /// `None` until the brain has said which model answers.
    pub(crate) status: Option<Status>,
    pub(crate) conversation: Conversation,
    pub(crate) entries: Vec<Entry>,
    pub(crate) draft: text_editor::Content,
    answering: Option<Answering>,
    /// Turns asked so far. Events of an earlier turn are told apart by it.
    turns: u64,
    /// The entry whose text was copied last.
    pub(crate) copied: Option<usize>,
    /// Whether the "play together" loop is on.
    pub(crate) playing: bool,
    /// A turn of play is running: a tick while this is set does not start another.
    play_turn_in_flight: bool,
    /// The game's host/port, when the conversation named one for the loop.
    play_host: Option<String>,
    play_port: Option<u16>,
}

const STOPPED: &str = "Stopped. The unfinished answer is not part of the conversation.";
const EMPTY_ANSWER: &str = "The model returned an empty answer.";
const LINK_COPIED: &str = "Link copied";
/// How long between turns of play, while it is on.
const PLAY_INTERVAL: std::time::Duration = std::time::Duration::from_secs(4);

impl App {
    /// A window on `brain` and the first tasks of its life. With an `opening` message
    /// the conversation starts with it.
    pub fn boot(brain: Arc<dyn Brain>, opening: Option<String>) -> (Self, Task<Message>) {
        let app = App {
            brain,
            status: None,
            conversation: Conversation::default(),
            entries: Vec::new(),
            draft: text_editor::Content::new(),
            answering: None,
            turns: 0,
            copied: None,
            playing: false,
            play_turn_in_flight: false,
            play_host: None,
            play_port: None,
        };
        let opening = opening.map_or_else(Task::none, |text| Task::done(Message::Ask(text)));
        let first = Task::batch([app.check(), operation::focus(DRAFT), opening]);
        (app, first)
    }

    pub fn theme(&self) -> Theme {
        style::theme()
    }

    pub fn view(&self) -> Element<'_, Message> {
        view::window(self)
    }

    pub(crate) fn is_answering(&self) -> bool {
        self.answering.is_some()
    }

    /// Whether `text` would be sent now.
    pub(crate) fn can_ask(&self, text: &str) -> bool {
        !self.is_answering() && !text.trim().is_empty()
    }

    pub fn update(&mut self, message: Message) -> Task<Message> {
        match message {
            Message::Refresh => self.check(),
            Message::StatusChecked(status) => {
                self.status = Some(status);
                Task::none()
            },
            Message::Draft(action) => {
                self.draft.perform(action);
                Task::none()
            },
            Message::Send => self.send(),
            Message::Ask(text) => self.ask(&text),
            Message::Answer(turn, event) => self.hear(turn, event),
            Message::Stop => self.stop(),
            Message::Key(event) if is_escape(&event) => self.stop(),
            Message::NewConversation => self.start_over(),
            Message::Copy(index) => self.copy(index),
            Message::CopyCode(code) => clipboard::write(code),
            Message::Link(uri) => {
                self.entries.push(Entry::note(NoteKind::Info, LINK_COPIED));
                clipboard::write(uri.to_string())
            },
            Message::Key(_) => Task::none(),
            Message::PlayTick => self.play_tick(),
            Message::PlayTurnDone(text) => self.play_turn_done(text),
        }
    }

    /// Escape is listened for only while there is an answer to stop; a tick to try
    /// another turn of play only while it is on.
    pub fn subscription(&self) -> Subscription<Message> {
        let mut subscriptions = Vec::new();
        if self.is_answering() {
            subscriptions.push(keyboard::listen().map(Message::Key));
        }
        if self.playing {
            subscriptions.push(iced::time::every(PLAY_INTERVAL).map(|_| Message::PlayTick));
        }
        Subscription::batch(subscriptions)
    }

    fn check(&self) -> Task<Message> {
        Task::perform(self.brain.status(), Message::StatusChecked)
    }

    fn send(&mut self) -> Task<Message> {
        let text = self.draft.text();
        if !self.can_ask(&text) {
            return Task::none();
        }
        self.draft = text_editor::Content::new();
        self.ask(&text)
    }

    fn ask(&mut self, text: &str) -> Task<Message> {
        if !self.can_ask(text) {
            return Task::none();
        }
        let question = text.trim().to_string();
        let turn = Turn {
            message: question.clone(),
            history: self.conversation.history(),
        };

        self.turns += 1;
        let number = self.turns;
        self.copied = None;
        self.entries.push(Entry::Said(question.clone()));
        self.entries.push(Entry::Answered(Answer::default()));

        let (answer, stream) = Task::run(self.brain.answer(turn), move |event| {
            Message::Answer(number, event)
        })
        .abortable();
        self.answering = Some(Answering {
            turn: number,
            question,
            _stream: stream.abort_on_drop(),
        });
        Task::batch([answer, to_latest()])
    }

    fn hear(&mut self, turn: u64, event: Event) -> Task<Message> {
        let current = self.answering.as_ref().map(|answering| answering.turn);
        // What is left of a turn that was stopped, or of an earlier conversation.
        if current != Some(turn) {
            return Task::none();
        }

        match event {
            Event::Piece(piece) => {
                if let Some(Entry::Answered(answer)) = self.entries.last_mut() {
                    answer.push(&piece);
                }
                Task::none()
            },
            Event::Done {
                tokens_used,
                budget,
            } => {
                self.finish(tokens_used, budget);
                Task::none()
            },
            Event::Failed(reason) => {
                self.answering = None;
                self.drop_empty_answer();
                self.entries.push(Entry::note(NoteKind::Trouble, reason));
                // The model server may be the reason: look again.
                self.check()
            },
            Event::PlayControl(control) => self.apply_play_control(control),
        }
    }

    /// The answer is complete: it joins the conversation, which may forget its oldest
    /// part to stay within the model's context.
    fn finish(&mut self, tokens_used: u32, budget: u32) {
        let Some(answering) = self.answering.take() else {
            return;
        };
        let Some(Entry::Answered(answer)) = self.entries.last() else {
            return;
        };
        if answer.text.trim().is_empty() {
            self.drop_empty_answer();
            self.entries
                .push(Entry::note(NoteKind::Trouble, EMPTY_ANSWER));
            return;
        }

        let exchange = Exchange {
            user: answering.question,
            assistant: answer.text.clone(),
        };
        let forgotten = self.conversation.record(exchange, tokens_used, budget);
        if forgotten > 0 {
            let remembered = forgotten + self.conversation.len();
            self.entries.push(Entry::note(
                NoteKind::Info,
                format!(
                    "To stay within the model's context, the oldest part of the conversation \
                     was forgotten: {forgotten} of {remembered} exchanges."
                ),
            ));
        }
    }

    fn stop(&mut self) -> Task<Message> {
        // Dropping the turn stops its stream.
        if self.answering.take().is_none() {
            return Task::none();
        }
        self.drop_empty_answer();
        self.entries.push(Entry::note(NoteKind::Info, STOPPED));
        Task::none()
    }

    fn start_over(&mut self) -> Task<Message> {
        self.answering = None;
        self.conversation.clear();
        self.entries.clear();
        self.copied = None;
        operation::focus(DRAFT)
    }

    fn copy(&mut self, index: usize) -> Task<Message> {
        let Some(entry) = self.entries.get(index) else {
            return Task::none();
        };
        self.copied = Some(index);
        clipboard::write(entry.text().to_string())
    }

    /// An answer that never got a word leaves no empty bubble behind.
    fn drop_empty_answer(&mut self) {
        let empty = matches!(
            self.entries.last(),
            Some(Entry::Answered(answer)) if answer.text.trim().is_empty()
        );
        if empty {
            self.entries.pop();
        }
    }

    /// Reacts to a turn's own message starting or stopping the loop. Starting it
    /// again while it already runs only updates the host/port for ticks from now on;
    /// a game named mid-game does not restart anything already running.
    fn apply_play_control(&mut self, control: PlayControl) -> Task<Message> {
        match control {
            PlayControl::Start { host, port } => {
                self.play_host = host;
                self.play_port = port;
                match self.playing {
                    true => Task::none(),
                    false => {
                        self.playing = true;
                        self.play_tick()
                    },
                }
            },
            PlayControl::Stop => {
                self.playing = false;
                Task::none()
            },
        }
    }

    /// Starts a turn of play, unless it is off or one is already running: a tick that
    /// arrives before the last turn is done is not stacked onto it.
    fn play_tick(&mut self) -> Task<Message> {
        if !self.playing || self.play_turn_in_flight {
            return Task::none();
        }
        self.play_turn_in_flight = true;
        let host = self.play_host.clone();
        let port = self.play_port;
        Task::perform(self.brain.play_turn(host, port), Message::PlayTurnDone)
    }

    fn play_turn_done(&mut self, said: String) -> Task<Message> {
        self.play_turn_in_flight = false;
        self.entries.push(Entry::note(NoteKind::Played, said));
        to_latest()
    }
}

/// Scrolls the conversation to its newest message. The list is anchored at the bottom,
/// where offsets are counted from, so the newest message is at the start.
fn to_latest() -> Task<Message> {
    operation::snap_to(TRANSCRIPT, scrollable::RelativeOffset::START)
}

fn is_escape(event: &keyboard::Event) -> bool {
    matches!(
        event,
        keyboard::Event::KeyPressed {
            key: Key::Named(Named::Escape),
            ..
        }
    )
}

#[cfg(test)]
mod tests {
    use std::collections::VecDeque;
    use std::sync::Mutex;

    use iced::futures::future::BoxFuture;
    use iced::futures::stream::{self, BoxStream};
    use iced::futures::{FutureExt, StreamExt};
    use iced_test::simulator::Simulator;

    use super::*;

    const MODEL: &str = "test-model at ollama (http://localhost:11434)";

    /// Answers every turn with the same events and notes what it was asked.
    struct Scripted {
        events: Vec<Event>,
        trouble: Option<String>,
        turns: Mutex<Vec<Turn>>,
        checks: Mutex<usize>,
        /// What `play_turn()` answers.
        play_said: String,
        /// Every (host, port) `play_turn()` was called with, in order.
        plays: Mutex<Vec<(Option<String>, Option<u16>)>>,
    }

    impl Scripted {
        fn saying(events: impl IntoIterator<Item = Event>) -> Arc<Self> {
            Arc::new(Scripted {
                events: events.into_iter().collect(),
                trouble: None,
                turns: Mutex::default(),
                checks: Mutex::default(),
                play_said: String::new(),
                plays: Mutex::default(),
            })
        }

        /// A brain whose model server does not answer.
        fn unreachable(trouble: &str) -> Arc<Self> {
            Arc::new(Scripted {
                events: vec![Event::Failed(trouble.to_string())],
                trouble: Some(trouble.to_string()),
                turns: Mutex::default(),
                checks: Mutex::default(),
                play_said: String::new(),
                plays: Mutex::default(),
            })
        }

        /// A brain whose turns answer `events`, and whose `play_turn()` answers
        /// `play_said` for every turn of the loop.
        fn saying_and_playing(
            events: impl IntoIterator<Item = Event>,
            play_said: &str,
        ) -> Arc<Self> {
            Arc::new(Scripted {
                events: events.into_iter().collect(),
                trouble: None,
                turns: Mutex::default(),
                checks: Mutex::default(),
                play_said: play_said.to_string(),
                plays: Mutex::default(),
            })
        }

        fn turns(&self) -> Vec<Turn> {
            self.turns.lock().unwrap().clone()
        }

        fn checks(&self) -> usize {
            *self.checks.lock().unwrap()
        }

        fn plays(&self) -> usize {
            self.plays.lock().unwrap().len()
        }

        fn play_args(&self) -> Vec<(Option<String>, Option<u16>)> {
            self.plays.lock().unwrap().clone()
        }
    }

    impl Brain for Scripted {
        fn status(&self) -> BoxFuture<'static, Status> {
            *self.checks.lock().unwrap() += 1;
            let status = Status {
                model: MODEL.to_string(),
                trouble: self.trouble.clone(),
                memory: "3 memories".to_string(),
                modules: "none found".to_string(),
            };
            async move { status }.boxed()
        }

        fn answer(&self, turn: Turn) -> BoxStream<'static, Event> {
            self.turns.lock().unwrap().push(turn);
            stream::iter(self.events.clone()).boxed()
        }

        fn play_turn(&self, host: Option<String>, port: Option<u16>) -> BoxFuture<'static, String> {
            self.plays.lock().unwrap().push((host, port));
            let said = self.play_said.clone();
            async move { said }.boxed()
        }
    }

    fn piece(text: &str) -> Event {
        Event::Piece(text.to_string())
    }

    /// The end of an answer that cost `tokens_used` with room for 4096.
    fn done(tokens_used: u32) -> Event {
        Event::Done {
            tokens_used,
            budget: 4096,
        }
    }

    fn hello() -> Arc<Scripted> {
        Scripted::saying([piece("Hello, "), piece("**world**."), done(30)])
    }

    /// Runs a task to its end and returns the messages it produced.
    fn run(task: Task<Message>) -> Vec<Message> {
        use iced_test::runtime::{task, Action};

        let Some(stream) = task::into_stream(task) else {
            return Vec::new();
        };
        let actions: Vec<Action<Message>> = iced::futures::executor::block_on(stream.collect());
        let output = |action| match action {
            Action::Output(message) => Some(message),
            _ => None,
        };
        actions.into_iter().filter_map(output).collect()
    }

    /// Sends `message` and everything it leads to, the way the runtime does.
    fn drive(app: &mut App, message: Message) {
        let mut pending = VecDeque::from([message]);
        while let Some(message) = pending.pop_front() {
            pending.extend(run(app.update(message)));
        }
    }

    /// Sends `message` and feeds every Answer event it leads to into `app.update`,
    /// one level deep only: unlike `drive`, it does not chase what THOSE updates
    /// return. A tick started as part of answering is left "in flight" instead of
    /// running to completion, so a test can prove nothing else stacks onto it.
    fn drive_one_level(app: &mut App, message: Message) {
        for message in run(app.update(message)) {
            let _ = app.update(message);
        }
    }

    /// A window on `brain`, after its first look at the model.
    fn app_on(brain: Arc<Scripted>) -> App {
        app_opening_with(brain, None)
    }

    fn app_opening_with(brain: Arc<Scripted>, opening: Option<&str>) -> App {
        let (mut app, first) = App::boot(brain, opening.map(str::to_string));
        for message in run(first) {
            drive(&mut app, message);
        }
        app
    }

    fn ask(text: &str) -> Message {
        Message::Ask(text.to_string())
    }

    /// The entries as short lines: who, and what.
    fn shown(app: &App) -> Vec<String> {
        app.entries
            .iter()
            .map(|entry| match entry {
                Entry::Said(text) => format!("said: {text}"),
                Entry::Answered(answer) => format!("answered: {}", answer.text),
                Entry::Note(note) => format!("{:?}: {}", note.kind, note.text),
            })
            .collect()
    }

    fn simulator(app: &App) -> Simulator<'_, Message> {
        Simulator::with_size(Default::default(), (980.0, 760.0), app.view())
    }

    fn exchange(user: &str, assistant: &str) -> Exchange {
        Exchange {
            user: user.to_string(),
            assistant: assistant.to_string(),
        }
    }

    // ---- asking and answering --------------------------------------------

    #[test]
    fn a_question_is_answered_with_the_pieces_in_order() {
        let brain = hello();
        let mut app = app_on(brain.clone());

        drive(&mut app, ask("  Say hello.  "));

        assert_eq!(
            shown(&app),
            ["said: Say hello.", "answered: Hello, **world**."]
        );
        assert!(!app.is_answering());
        assert_eq!(brain.turns()[0].message, "Say hello.");
        assert_eq!(
            app.conversation.history(),
            [exchange("Say hello.", "Hello, **world**.")]
        );
    }

    #[test]
    fn a_window_opened_with_a_message_starts_by_answering_it() {
        let brain = hello();

        let app = app_opening_with(brain.clone(), Some("Say hello."));

        assert_eq!(brain.turns()[0].message, "Say hello.");
        assert_eq!(
            shown(&app),
            ["said: Say hello.", "answered: Hello, **world**."]
        );
        assert!(app.status.is_some(), "the model was looked at as well");
    }

    #[test]
    fn the_next_question_carries_the_conversation_so_far() {
        let brain = hello();
        let mut app = app_on(brain.clone());

        drive(&mut app, ask("First"));
        drive(&mut app, ask("Second"));

        let turns = brain.turns();
        assert_eq!(turns[0].history, []);
        assert_eq!(turns[1].message, "Second");
        assert_eq!(turns[1].history, [exchange("First", "Hello, **world**.")]);
        assert_eq!(app.conversation.len(), 2);
    }

    #[test]
    fn sending_takes_what_is_in_the_composer() {
        let brain = hello();
        let mut app = app_on(brain.clone());
        app.draft = text_editor::Content::with_text("What is a mutex?\nIn one line.");

        drive(&mut app, Message::Send);

        assert_eq!(brain.turns()[0].message, "What is a mutex?\nIn one line.");
        assert!(
            app.draft.text().trim().is_empty(),
            "the composer is cleared"
        );
    }

    #[test]
    fn an_empty_message_is_not_sent() {
        let brain = hello();
        let mut app = app_on(brain.clone());
        app.draft = text_editor::Content::with_text("  \n ");

        drive(&mut app, Message::Send);
        drive(&mut app, ask(""));

        assert_eq!(brain.turns(), []);
        assert_eq!(shown(&app), Vec::<String>::new());
    }

    #[test]
    fn a_second_question_waits_for_the_answer_to_the_first() {
        let brain = hello();
        let mut app = app_on(brain.clone());
        // The task is not run: the answer has started and not arrived.
        let _ = app.update(ask("First"));
        app.draft = text_editor::Content::with_text("Second");

        let _ = app.update(Message::Send);
        let _ = app.update(ask("Third"));

        assert_eq!(brain.turns().len(), 1);
        assert_eq!(app.draft.text().trim(), "Second", "what was typed is kept");
        assert!(app.is_answering());
    }

    // ---- stopping --------------------------------------------------------

    #[test]
    fn stopping_keeps_what_was_written_and_leaves_it_out_of_the_conversation() {
        let brain = hello();
        let mut app = app_on(brain.clone());
        let _ = app.update(ask("Tell me a long story."));
        let _ = app.update(Message::Answer(1, piece("Once upon")));

        let _ = app.update(Message::Stop);
        // What the stream had already sent arrives after the stop.
        let _ = app.update(Message::Answer(1, piece(" a time")));
        let _ = app.update(Message::Answer(1, done(40)));

        assert_eq!(
            shown(&app),
            [
                "said: Tell me a long story.",
                "answered: Once upon",
                &format!("Info: {STOPPED}"),
            ]
        );
        assert!(!app.is_answering());
        assert!(app.conversation.is_empty());

        drive(&mut app, ask("Next"));
        assert_eq!(brain.turns()[1].history, []);
        assert_eq!(app.conversation.len(), 1);
    }

    #[test]
    fn what_is_left_of_a_stopped_answer_does_not_end_up_in_the_next_one() {
        let mut app = app_on(hello());
        let _ = app.update(ask("First"));
        let _ = app.update(Message::Stop);
        let _ = app.update(ask("Second"));

        let _ = app.update(Message::Answer(1, piece("late words of the first")));
        let _ = app.update(Message::Answer(1, done(40)));
        let _ = app.update(Message::Answer(2, piece("Fresh.")));

        assert_eq!(shown(&app).pop().unwrap(), "answered: Fresh.");
        assert!(
            app.is_answering(),
            "the second answer is still being written"
        );
        assert!(app.conversation.is_empty());
    }

    #[test]
    fn stopping_before_the_first_word_leaves_no_empty_answer() {
        let mut app = app_on(hello());
        let _ = app.update(ask("Hello?"));

        let _ = app.update(Message::Stop);

        assert_eq!(
            shown(&app),
            ["said: Hello?".to_string(), format!("Info: {STOPPED}")]
        );
    }

    #[test]
    fn escape_stops_the_answer() {
        let mut app = app_on(hello());
        let _ = app.update(ask("Hello?"));
        let escape = keyboard::Event::KeyPressed {
            key: Key::Named(Named::Escape),
            modified_key: Key::Named(Named::Escape),
            physical_key: keyboard::key::Physical::Code(keyboard::key::Code::Escape),
            location: keyboard::Location::Standard,
            modifiers: keyboard::Modifiers::empty(),
            text: None,
            repeat: false,
        };

        let _ = app.update(Message::Key(escape));

        assert!(!app.is_answering());
    }

    #[test]
    fn stopping_with_nothing_to_stop_changes_nothing() {
        let mut app = app_on(hello());
        drive(&mut app, ask("Hello?"));
        let before = shown(&app);

        let _ = app.update(Message::Stop);

        assert_eq!(shown(&app), before);
        assert_eq!(app.conversation.len(), 1);
    }

    // ---- when it goes wrong ----------------------------------------------

    #[test]
    fn a_failure_is_shown_with_its_reason_and_the_model_is_looked_at_again() {
        let brain = Scripted::unreachable("cannot reach Ollama at http://localhost:11434");
        let mut app = app_on(brain.clone());
        let checks = brain.checks();

        drive(&mut app, ask("Hello?"));

        assert_eq!(
            shown(&app),
            [
                "said: Hello?",
                "Trouble: cannot reach Ollama at http://localhost:11434",
            ]
        );
        assert!(!app.is_answering());
        assert!(app.conversation.is_empty());
        assert_eq!(brain.checks(), checks + 1);
    }

    #[test]
    fn an_answer_that_fails_halfway_stays_on_screen_and_is_not_remembered() {
        let brain = Scripted::saying([
            piece("The capital is"),
            Event::Failed("stream ended".to_string()),
        ]);
        let mut app = app_on(brain);

        drive(&mut app, ask("Capital of Portugal?"));

        assert_eq!(
            shown(&app),
            [
                "said: Capital of Portugal?",
                "answered: The capital is",
                "Trouble: stream ended",
            ]
        );
        assert!(app.conversation.is_empty());
    }

    #[test]
    fn an_empty_answer_is_said_to_be_empty() {
        let mut app = app_on(Scripted::saying([piece("  "), done(12)]));

        drive(&mut app, ask("Hello?"));

        assert_eq!(
            shown(&app),
            [
                "said: Hello?".to_string(),
                format!("Trouble: {EMPTY_ANSWER}")
            ]
        );
        assert!(app.conversation.is_empty());
    }

    // ---- the size of the conversation ------------------------------------

    #[test]
    fn the_oldest_exchanges_are_forgotten_and_a_note_says_so() {
        let small = |tokens_used| Event::Done {
            tokens_used,
            budget: 100,
        };
        let mut app = app_on(Scripted::saying([piece("Yes."), small(80)]));
        drive(&mut app, ask("One"));
        assert_eq!(app.conversation.len(), 1);

        // The second request costs 80 more tokens: 160 is over the 100 allowed.
        let _ = app.update(ask("Two"));
        let _ = app.update(Message::Answer(2, piece("No.")));
        let _ = app.update(Message::Answer(2, small(160)));

        assert_eq!(app.conversation.history(), [exchange("Two", "No.")]);
        let last = shown(&app).pop().unwrap();
        assert!(last.starts_with("Info: To stay within"), "{last}");
        assert!(last.ends_with("1 of 2 exchanges."), "{last}");
    }

    #[test]
    fn a_new_conversation_forgets_everything() {
        let brain = hello();
        let mut app = app_on(brain.clone());
        drive(&mut app, ask("First"));
        let _ = app.update(ask("Second"));
        let _ = app.update(Message::Answer(2, piece("Hel")));

        let _ = app.update(Message::NewConversation);
        // The answer that was being written is not shown in the new conversation.
        let _ = app.update(Message::Answer(2, piece("lo")));

        assert_eq!(shown(&app), Vec::<String>::new());
        assert!(app.conversation.is_empty());
        assert!(!app.is_answering());

        drive(&mut app, ask("Third"));
        assert_eq!(brain.turns()[2].history, []);
        assert_eq!(shown(&app).len(), 2);
    }

    #[test]
    fn copying_marks_the_entry_until_the_next_question() {
        let mut app = app_on(hello());
        drive(&mut app, ask("First"));

        let _ = app.update(Message::Copy(1));
        assert_eq!(app.copied, Some(1));
        let _ = app.update(Message::Copy(7));
        assert_eq!(app.copied, Some(1), "there is no entry 7");

        drive(&mut app, ask("Second"));
        assert_eq!(app.copied, None);
    }

    // ---- what is on screen -----------------------------------------------

    #[test]
    fn the_empty_window_shows_the_model_and_offers_questions() {
        let app = app_on(hello());
        let mut ui = simulator(&app);

        assert!(ui.find(MODEL).is_ok());
        assert!(ui.find("Memory: 3 memories").is_ok());
        assert!(ui.find("What shall we talk about?").is_ok());
        assert!(ui.find("Send").is_ok());
        assert!(ui.find("Stop").is_err());

        ui.click("Explain what a mutex is in two sentences.")
            .unwrap();
        let asked: Vec<Message> = ui.into_messages().collect();
        assert!(
            matches!(asked.as_slice(), [Message::Ask(text)] if text.contains("mutex")),
            "{asked:?}"
        );
    }

    #[test]
    fn before_the_first_look_the_window_says_it_is_looking_for_the_model() {
        let (app, _first) = App::boot(hello(), None);

        assert!(simulator(&app).find("Looking for the model…").is_ok());
    }

    #[test]
    fn while_an_answer_is_written_the_button_stops_it() {
        let mut app = app_on(hello());
        let _ = app.update(ask("Tell me a long story."));
        let mut ui = simulator(&app);

        assert!(ui.find("Tell me a long story.").is_ok());
        assert!(ui.find("Thinking…").is_ok());
        assert!(ui.find("Send").is_err());
        assert!(ui.find("Copy").is_err(), "nothing final to copy yet");

        ui.click("Stop").unwrap();
        let pressed: Vec<Message> = ui.into_messages().collect();
        assert!(matches!(pressed.as_slice(), [Message::Stop]), "{pressed:?}");
    }

    #[test]
    fn a_finished_answer_can_be_copied_and_the_conversation_started_over() {
        let mut app = app_on(hello());
        drive(&mut app, ask("Say hello."));

        let mut ui = simulator(&app);
        assert!(ui.find("1 exchange in the model's context").is_ok());
        ui.click("Copy").unwrap();
        ui.click("New conversation").unwrap();
        let pressed: Vec<Message> = ui.into_messages().collect();

        assert!(
            matches!(
                pressed.as_slice(),
                [Message::Copy(1), Message::NewConversation]
            ),
            "{pressed:?}"
        );
    }

    #[test]
    fn a_model_that_cannot_be_asked_is_said_so_with_a_way_to_look_again() {
        let app = app_on(Scripted::unreachable("connection refused"));
        let mut ui = simulator(&app);

        assert!(ui
            .find("The model cannot be asked: connection refused")
            .is_ok());
        ui.click("Try again").unwrap();
        let pressed: Vec<Message> = ui.into_messages().collect();
        assert!(
            matches!(pressed.as_slice(), [Message::Refresh]),
            "{pressed:?}"
        );
    }

    /// Draws the window to PNG files, to look at it without opening it:
    /// `MIMI_DESKTOP_SHOTS=/tmp/shots cargo test -p mimi-desktop -- --ignored draws`
    #[test]
    #[ignore = "writes images; set MIMI_DESKTOP_SHOTS to a directory"]
    fn draws_the_window_to_images() {
        let shots = std::env::var("MIMI_DESKTOP_SHOTS").expect("MIMI_DESKTOP_SHOTS is set");
        let shot = |name: &str, app: &App| {
            let path = std::path::Path::new(&shots).join(name);
            // The picture is compared with one already there, so the old one goes first.
            // The renderer's name is part of the file's.
            for renderer in ["tiny-skia", "wgpu"] {
                let _ = std::fs::remove_file(format!("{}-{renderer}.png", path.display()));
            }
            let snapshot = simulator(app).snapshot(&app.theme()).expect("a snapshot");
            assert!(snapshot.matches_image(&path).expect("an image"));
        };

        shot("welcome", &app_on(hello()));

        let answer = "A **mutex** lets one thread at a time into a piece of code.\n\n\
                      - `lock()` waits for its turn\n- dropping the guard lets the next one in\n\n\
                      ```rust\nlet guard = counter.lock().unwrap();\n```";
        let mut talking = app_on(Scripted::saying([piece(answer), done(120)]));
        drive(
            &mut talking,
            ask("Explain what a mutex is in two sentences."),
        );
        let _ = talking.update(ask("And a semaphore?"));
        let _ = talking.update(Message::Answer(2, piece("A semaphore lets")));
        shot("conversation", &talking);

        let mut down = app_on(Scripted::unreachable(
            "cannot reach Ollama at http://localhost:11434: connection refused",
        ));
        drive(&mut down, ask("Hello?"));
        shot("unreachable", &down);
    }

    // ---- playing together -------------------------------------------------

    /// A turn whose own message decides to start playing, with a host/port named.
    fn starts_playing(host: &str, port: u16) -> Event {
        Event::PlayControl(PlayControl::Start {
            host: Some(host.to_string()),
            port: Some(port),
        })
    }

    #[test]
    fn test_a_message_that_starts_playing_runs_a_turn_with_the_named_host_and_port() {
        let brain = Scripted::saying_and_playing(
            [
                starts_playing("localhost", 6567),
                piece("Let's go!"),
                done(10),
            ],
            "state\nwave 3, 100% health",
        );
        let mut app = app_on(brain.clone());

        drive(
            &mut app,
            ask("entra no jogo, host localhost porta 6567, e joga comigo"),
        );

        assert!(app.playing);
        assert_eq!(
            brain.play_args(),
            vec![(Some("localhost".to_string()), Some(6567))]
        );
        assert_eq!(
            shown(&app).last().unwrap(),
            "Played: state\nwave 3, 100% health"
        );
    }

    #[test]
    fn test_a_message_that_stops_playing_ends_the_loop() {
        let brain = Scripted::saying_and_playing(
            [starts_playing("localhost", 6567), piece("ok"), done(10)],
            "state\nwave 3",
        );
        let mut app = app_on(brain.clone());
        drive(&mut app, ask("joga comigo"));
        assert!(app.playing);

        let brain = {
            // The next turn's events answer with a stop control instead.
            let stopping = Scripted::saying_and_playing(
                [Event::PlayControl(PlayControl::Stop), piece("ok"), done(10)],
                "state\nwave 3",
            );
            app.brain = stopping.clone();
            stopping
        };
        drive(&mut app, ask("para de jogar"));

        assert!(!app.playing);
        // A tick that arrives after play was turned off starts no further turn.
        let plays_so_far = brain.plays();
        let _ = app.update(Message::PlayTick);
        assert_eq!(brain.plays(), plays_so_far);
    }

    #[test]
    fn test_a_tick_during_a_turn_does_not_start_another_one_on_top_of_it() {
        let brain = Scripted::saying_and_playing(
            [starts_playing("localhost", 6567), piece("ok"), done(10)],
            "state\nwave 3",
        );
        let mut app = app_on(brain.clone());
        // Starting play runs its first turn inline, which is "in flight" by the
        // time it returns: a tick right after must not stack on top of it.
        drive_one_level(&mut app, ask("joga comigo"));
        assert_eq!(brain.plays(), 1);

        let _ = app.update(Message::PlayTick);
        let _ = app.update(Message::PlayTick);

        assert_eq!(
            brain.plays(),
            1,
            "no new turn starts while one is still running"
        );
    }

    #[test]
    fn test_once_a_turn_finishes_the_next_tick_starts_another() {
        let brain = Scripted::saying_and_playing(
            [starts_playing("localhost", 6567), piece("ok"), done(10)],
            "state\nwave 3",
        );
        let mut app = app_on(brain.clone());
        drive_one_level(&mut app, ask("joga comigo"));

        let _ = app.update(Message::PlayTurnDone("state\nwave 3".to_string()));
        let _ = app.update(Message::PlayTick);

        assert_eq!(brain.plays(), 2);
    }

    #[test]
    fn test_starting_play_again_while_already_playing_only_updates_the_host_port() {
        let first = Scripted::saying_and_playing(
            [starts_playing("localhost", 6567), piece("ok"), done(10)],
            "state\nwave 3",
        );
        let mut app = app_on(first.clone());
        // The first turn runs fully, so the loop is steady (not "in flight") by
        // the time the second message arrives.
        drive(&mut app, ask("joga comigo, host localhost porta 6567"));
        assert_eq!(first.plays(), 1);

        // Asked again while it is already playing, naming a different game: the
        // host/port for ticks from now on changes, but this message itself does
        // not force an extra turn outside the usual tick interval.
        let second = Scripted::saying_and_playing(
            [starts_playing("otherhost", 7000), piece("ok"), done(10)],
            "state\nwave 9",
        );
        app.brain = second.clone();
        drive(
            &mut app,
            ask("entra na outra porta, 7000, e continua a jogar"),
        );

        assert_eq!(
            second.plays(),
            0,
            "being asked to play again while already playing starts no extra turn"
        );
        assert_eq!(app.play_host.as_deref(), Some("otherhost"));
        assert_eq!(app.play_port, Some(7000));

        // The next tick does use the new host/port.
        let _ = app.update(Message::PlayTick);
        assert_eq!(
            second.play_args().last(),
            Some(&(Some("otherhost".to_string()), Some(7000)))
        );
    }

    #[test]
    fn test_the_playing_indicator_is_shown_only_while_playing() {
        let brain = Scripted::saying_and_playing(
            [starts_playing("localhost", 6567), piece("ok"), done(10)],
            "state\nwave 3",
        );
        let mut app = app_on(brain);
        assert!(simulator(&app).find("● Playing").is_err());

        drive(&mut app, ask("joga comigo"));

        assert!(simulator(&app).find("● Playing").is_ok());
    }
}
