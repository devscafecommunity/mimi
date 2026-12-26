//! The real brain's module-tool-use path: with modules found, the model is asked
//! whether to use one before the answer is written; with none, nothing changes from
//! the plain conversation (`brain_with_stand_in.rs`). Also the "play together" loop:
//! one turn reads the state for context and runs a tool on its own.
//!
//! One test, because the brain is configured by the environment of the process.

#[path = "../../mimi-cli/tests/mock_ollama/mod.rs"]
mod mock_ollama;

use iced::futures::StreamExt;
use mimi_desktop::{Brain, Event, Mimi, PlayControl, Turn};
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
async fn a_turn_may_use_a_module_tool_and_play_a_turn_on_its_own() {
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

    // Playing together: one turn reads the state for context (not offered as a
    // choice), lets the model pick a real tool, and runs it for real.
    let mock = mock_mindustry::MockMindustry::start(&mindustry_state());
    let reply = r#"{"tool": "chat", "arguments": {"text": "oi"}}"#;
    let ollama = MockOllama::start(reply);
    point_at(&ollama.url, &with_only_mindustry_on(mock.port));
    let brain = Mimi::from_env();

    let said = brain.play_turn(None, None).await;

    assert_eq!(said, "chat\nSent to the game's chat: oi");
    assert!(mock.received().iter().any(|line| line == "MSG;oi"));
    let chat = &ollama.chats()[0];
    let prompt = mock_ollama::messages(chat)
        .into_iter()
        .map(|(_, content)| content)
        .collect::<Vec<_>>()
        .join("\n");
    assert!(prompt.contains("Wave 3"), "{prompt}");
    assert!(
        !prompt.contains("- state:"),
        "state is not offered as a choice: {prompt}"
    );

    // Without the module, playing says so plainly.
    let empty = tempfile::tempdir().unwrap();
    let ollama = MockOllama::start("x");
    point_at(&ollama.url, empty.path());
    let brain = Mimi::from_env();

    let said = brain.play_turn(None, None).await;
    assert!(said.contains("no `mindustry` module installed"), "{said}");
    assert!(
        ollama.chats().is_empty(),
        "the model is never asked without the module"
    );

    // Starting and stopping the loop is a conversation, not a button: the model
    // chooses `mindustry.play_together` or `mindustry.stop_playing` like any other
    // module tool, and the window is told through a `PlayControl` event, separate
    // from what is said back. A host/port named in the message is passed along.
    let mock = mock_mindustry::MockMindustry::start(&mindustry_state());
    let reply =
        r#"{"tool": "mindustry.play_together", "arguments": {"host": "127.0.0.1", "port": 6567}}"#;
    let ollama = MockOllama::start(reply);
    point_at(&ollama.url, &with_only_mindustry_on(mock.port));
    let brain = Mimi::from_env();

    let events = ask(&brain, "entra no jogo em 127.0.0.1:6567 e joga comigo").await;
    let control = events.iter().find_map(|event| match event {
        Event::PlayControl(control) => Some(control.clone()),
        _ => None,
    });
    assert_eq!(
        control,
        Some(PlayControl::Start {
            host: Some("127.0.0.1".to_string()),
            port: Some(6567),
        }),
        "{events:?}"
    );

    // The model says it in its own words too, through the usual system context.
    let answer_messages = mock_ollama::messages(&ollama.chats()[1]);
    assert!(
        answer_messages
            .iter()
            .any(|(_, content)| content.contains("You just started the automatic play loop")),
        "{answer_messages:?}"
    );

    // Stopping it is the same mechanism, the other way.
    let reply = r#"{"tool": "mindustry.stop_playing", "arguments": {}}"#;
    let ollama = MockOllama::start(reply);
    point_at(&ollama.url, &with_only_mindustry_on(mock.port));
    let brain = Mimi::from_env();
    let events = ask(&brain, "para de jogar").await;
    assert!(
        events
            .iter()
            .any(|event| matches!(event, Event::PlayControl(PlayControl::Stop))),
        "{events:?}"
    );
}

#[path = "../../mimi-cli/tests/mock_mindustry/mod.rs"]
mod mock_mindustry;

fn mindustry_state() -> serde_json::Value {
    serde_json::json!({
        "tick": 1, "time": 500, "wave": 3, "waveTime": 900,
        "mapWidth": 256, "mapHeight": 256,
        "resources": { "copper": 400 }, "inventory": {},
        "power": { "produced": 10, "consumed": 5, "stored": 100, "capacity": 200 },
        "core": { "hp": 0.95, "x": 15, "y": 15, "size": 3 },
        "player": { "x": 15, "y": 15, "alive": true, "hp": 1.0 },
        "enemies": [], "friendlyUnits": [], "buildings": [], "grid": [],
        "actionFailed": false,
    })
}

/// A `modules/` folder with only `mindustry`, pointed at a mock mod on `port`.
fn with_only_mindustry_on(port: u16) -> std::path::PathBuf {
    let root = tempfile::tempdir().unwrap().keep();
    let dir = root.join("mindustry");
    std::fs::create_dir_all(&dir).unwrap();
    let server = shipped_modules().join("mindustry/server.py");
    let manifest = format!(
        "description = 'x'\ncommand = ['python3', {:?}]\n[env]\nMINDUSTRY_HOST = '127.0.0.1'\n\
         MINDUSTRY_PORT = '{port}'\nMINDUSTRY_CONNECT_TIMEOUT = '2'\n",
        server.to_str().unwrap()
    );
    std::fs::write(dir.join("module.toml"), manifest).unwrap();
    root
}
