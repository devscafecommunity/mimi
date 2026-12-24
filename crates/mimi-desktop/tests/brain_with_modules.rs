//! The real brain's module-tool-use path: with modules found, the model is asked
//! whether to use one before the answer is written; with none, nothing changes from
//! the plain conversation (`brain_with_stand_in.rs`).

#[path = "../../mimi-cli/tests/mock_ollama/mod.rs"]
mod mock_ollama;

use iced::futures::StreamExt;
use mimi_desktop::{Brain, Event, Mimi, Turn};
use mock_ollama::{MockOllama, NO_GRAPH};

/// The repository's `modules/` folder, which ships `example` (and `mindustry`).
fn shipped_modules() -> std::path::PathBuf {
    std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../modules")
}

fn point_at(endpoint: &str, modules_dir: &std::path::Path) {
    let variables = [
        ("MIMI_ADAPTER_TYPE", "ollama"),
        ("MIMI_ADAPTER_ENDPOINT", endpoint),
        ("OLLAMA_MODEL", "mock-model"),
        ("OLLAMA_NUM_CTX", "8192"),
        ("MIMI_ADAPTER_FALLBACK", "off"),
        ("MIMI_MEMORY", "off"),
        ("MIMI_MODULES_DIR", modules_dir.to_str().unwrap()),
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

fn turn(message: &str) -> Turn {
    Turn {
        message: message.to_string(),
        history: Vec::new(),
    }
}

async fn ask(brain: &Mimi, message: &str) -> Vec<Event> {
    brain.answer(turn(message)).collect().await
}

#[tokio::test(flavor = "multi_thread")]
async fn a_turn_may_use_a_module_tool_before_it_is_answered() {
    let empty = tempfile::tempdir().unwrap();

    // No module is found: the model is asked once, for the answer itself, same as
    // without this feature at all.
    let ollama = MockOllama::start("hi there");
    point_at(&ollama.url, empty.path());
    let brain = Mimi::from_env();
    let _: Vec<Event> = ask(&brain, "hello").await;
    let chats = ollama.chats();
    assert_eq!(chats.len(), 1, "no modules: decide is never asked");
    assert!(
        mock_ollama::messages(&chats[0])
            .iter()
            .all(|(_, content)| !content.contains("able to use the tools")),
        "no modules means no capability note either"
    );

    // A module is found and the model chooses one of its tools: it is run for real
    // (the module is the shipped `example`, so `42` can only come from it actually
    // running), and what it answered is given to the model before the final answer.
    let reply = r#"{"tool": "example.add", "arguments": {"a": 2, "b": 40}}"#;
    let ollama = MockOllama::start(reply);
    point_at(&ollama.url, &shipped_modules());
    let brain = Mimi::from_env();
    let _: Vec<Event> = ask(&brain, "what is 2 plus 40? use a tool for it").await;

    let chats = ollama.chats();
    assert_eq!(chats.len(), 2, "one to decide, one for the answer");
    let final_messages = mock_ollama::messages(&chats[1]);
    assert!(
        final_messages
            .iter()
            .any(|(_, content)| content.contains("You just used `example.add`. It answered:\n42")),
        "{final_messages:?}"
    );

    // The model decides against any tool: the decide call still happens, but nothing
    // about a tool is told to the model that writes the answer.
    let ollama = MockOllama::start(r#"{"tool": "none", "arguments": {}}"#);
    point_at(&ollama.url, &shipped_modules());
    let brain = Mimi::from_env();
    let _: Vec<Event> = ask(&brain, "hello, how are you?").await;

    let chats = ollama.chats();
    assert_eq!(
        chats.len(),
        2,
        "decide is still asked, a tool is just not chosen"
    );
    let final_messages = mock_ollama::messages(&chats[1]);
    assert!(
        final_messages
            .iter()
            .all(|(_, content)| !content.contains("You just used")),
        "{final_messages:?}"
    );

    // A tool that runs and reports it failed is said to have failed, not succeeded.
    let reply = r#"{"tool": "example.echo", "arguments": {}}"#;
    let ollama = MockOllama::start(reply);
    point_at(&ollama.url, &shipped_modules());
    let brain = Mimi::from_env();
    let _: Vec<Event> = ask(&brain, "say something back using a tool").await;

    let chats = ollama.chats();
    let final_messages = mock_ollama::messages(&chats[1]);
    assert!(
        final_messages
            .iter()
            .any(|(_, content)| content.contains("You just tried `example.echo`. It failed:")),
        "{final_messages:?}"
    );

    // A question about MiMi's own abilities is answered knowing what tools it has,
    // even when none is used for it: the capability note is standing context, not
    // something that only appears after a tool runs.
    let final_messages = mock_ollama::messages(&chats[1]);
    assert!(
        final_messages.iter().any(
            |(_, content)| content.contains("able to use the tools below")
                && content.contains("example.add")
                && content.contains("mindustry.chat")
        ),
        "{final_messages:?}"
    );

    // What modules were found is shown.
    let status = brain.status().await;
    assert_eq!(status.modules, "2 (example, mindustry)");
}
