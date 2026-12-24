//! The window's real brain against the local stand-in for the model server: the whole
//! path from a turn to its events, without a model, a GPU or a graph database.
//!
//! One test, because the brain is configured by the environment of the process.

#[path = "../../mimi-cli/tests/mock_ollama/mod.rs"]
mod mock_ollama;

use iced::futures::StreamExt;
use mimi_cli::ai::Exchange;
use mimi_desktop::{Brain, Event, Mimi, Turn};
use mock_ollama::{closed_port_url, messages, MockOllama, NO_GRAPH};

const REPLY: &str = "pong from the mock model";

fn point_at(endpoint: &str) {
    let variables = [
        ("MIMI_ADAPTER_TYPE", "ollama"),
        ("MIMI_ADAPTER_ENDPOINT", endpoint),
        ("OLLAMA_MODEL", "mock-model"),
        ("OLLAMA_NUM_CTX", "8192"),
        ("MIMI_ADAPTER_FALLBACK", "off"),
        ("MIMI_MEMORY", "off"),
        NO_GRAPH,
    ];
    for (name, value) in variables {
        std::env::set_var(name, value);
    }
    for name in [
        "OLLAMA_API_KEY",
        "MIMI_API_KEY",
        "GEMINI_API_KEY",
        "OLLAMA_ENDPOINT",
    ] {
        std::env::remove_var(name);
    }
}

fn turn(message: &str, history: &[(&str, &str)]) -> Turn {
    Turn {
        message: message.to_string(),
        history: history
            .iter()
            .map(|(user, assistant)| Exchange {
                user: user.to_string(),
                assistant: assistant.to_string(),
            })
            .collect(),
    }
}

/// The text of the pieces, and the event that ended the turn.
fn told(events: &[Event]) -> (String, &Event) {
    let (last, pieces) = events.split_last().expect("a turn ends with an event");
    let text = pieces
        .iter()
        .map(|event| match event {
            Event::Piece(piece) => piece.as_str(),
            other => panic!("only the last event ends a turn, got {other:?}"),
        })
        .collect();
    (text, last)
}

#[tokio::test(flavor = "multi_thread")]
async fn a_turn_becomes_pieces_and_an_ending() {
    let ollama = MockOllama::start(REPLY);
    point_at(&ollama.url);
    let brain = Mimi::from_env();

    // The model that answers, and that it can be asked.
    let status = brain.status().await;
    assert_eq!(
        status.model,
        format!("mock-model at ollama ({})", ollama.url)
    );
    assert_eq!(status.trouble, None);
    assert_eq!(status.memory, "off (MIMI_MEMORY=off)");

    // The pieces of an answer arrive in order, and then it ends.
    let events: Vec<Event> = brain
        .answer(turn("ping", &[("earlier question", "earlier answer")]))
        .collect()
        .await;
    let (text, ending) = told(&events);
    assert_eq!(text, REPLY);
    assert!(
        matches!(ending, Event::Done { tokens_used, budget: 4096 } if *tokens_used > 0),
        "{ending:?}"
    );

    // The model server was sent the conversation before the new message.
    let chats = ollama.chats();
    let sent: Vec<(String, String)> = messages(chats.last().unwrap());
    let expected = [
        ("user", "earlier question"),
        ("assistant", "earlier answer"),
        ("user", "ping"),
    ]
    .map(|(role, content)| (role.to_string(), content.to_string()));
    assert_eq!(sent, expected);
    assert_eq!(chats.last().unwrap()["stream"], true);

    // A server that is not there ends the turn with the reason, and the status says so.
    let nowhere = closed_port_url();
    point_at(&nowhere);
    let events: Vec<Event> = brain.answer(turn("ping", &[])).collect().await;
    let (text, ending) = told(&events);
    assert_eq!(text, "");
    assert!(
        matches!(ending, Event::Failed(reason) if reason.contains(&nowhere)),
        "{ending:?}"
    );
    let status = brain.status().await;
    assert!(
        status
            .trouble
            .as_deref()
            .is_some_and(|trouble| trouble.contains(&nowhere)),
        "{status:?}"
    );
}
