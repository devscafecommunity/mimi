//! The window's brain against the real local model.
//!
//! ```bash
//! ollama serve & ollama pull qwen3.5:4b-q4_K_M
//! cargo test -p mimi-desktop --test brain_live -- --ignored --nocapture
//! ```

use std::time::Instant;

use iced::futures::StreamExt;
use mimi_cli::ai::Exchange;
use mimi_desktop::{Brain, Event, Mimi, Turn};

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs a local Ollama server with the default model pulled"]
async fn the_local_model_answers_in_pieces_and_uses_the_conversation() {
    for name in [
        "OLLAMA_API_KEY",
        "MIMI_API_KEY",
        "GEMINI_API_KEY",
        "OLLAMA_ENDPOINT",
        "MIMI_ADAPTER_ENDPOINT",
        "MIMI_ADAPTER_TYPE",
        "OLLAMA_MODEL",
    ] {
        std::env::remove_var(name);
    }
    std::env::set_var("MIMI_MEMORY", "off");
    let brain = Mimi::from_env();

    let status = brain.status().await;
    assert_eq!(status.trouble, None, "{status:?}");

    let turn = Turn {
        message: "Em que cidade fica esse escritório? Responde numa frase.".to_string(),
        history: vec![Exchange {
            user: "O meu escritório fica em Braga.".to_string(),
            assistant: "Entendido.".to_string(),
        }],
    };
    let started = Instant::now();
    let mut first_piece = None;
    let mut pieces = Vec::new();
    let mut ending = None;
    let mut events = brain.answer(turn);
    while let Some(event) = events.next().await {
        match event {
            Event::Piece(piece) => {
                first_piece.get_or_insert_with(|| started.elapsed());
                pieces.push(piece);
            },
            other => ending = Some(other),
        }
    }

    let answer = pieces.concat();
    println!(
        "{} pieces, first after {:?}, all after {:?}: {answer}",
        pieces.len(),
        first_piece,
        started.elapsed()
    );
    assert!(pieces.len() > 1, "the answer came in one piece: {answer}");
    assert!(answer.contains("Braga"), "{answer}");
    assert!(
        matches!(ending, Some(Event::Done { tokens_used, .. }) if tokens_used > 0),
        "{ending:?}"
    );
}
