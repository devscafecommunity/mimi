//! `mimi play <module>`, against the stand-in model server and the example module.

mod mock_bot_client;
mod mock_mindustry;
mod mock_ollama;

use std::path::Path;
use std::time::{Duration, Instant};

use assert_cmd::Command;
use mock_ollama::{MockOllama, NO_GRAPH};
use predicates::prelude::*;

/// The `modules/` folder of this repository.
fn shipped() -> std::path::PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../modules")
}

/// `mimi play ...` with the stand-in at `endpoint` as the only model server.
fn play(endpoint: &str, args: &[&str]) -> Command {
    let mut command = Command::cargo_bin("mimi").unwrap();
    command
        .env("MIMI_MODULES_DIR", shipped())
        .env("MIMI_ADAPTER_TYPE", "ollama")
        .env("MIMI_ADAPTER_ENDPOINT", endpoint)
        .env("OLLAMA_MODEL", "mock-model")
        .env("MIMI_ADAPTER_FALLBACK", "off")
        .env(NO_GRAPH.0, NO_GRAPH.1)
        .arg("play")
        .args(args);
    command
}

#[test]
fn test_each_turn_asks_the_model_and_runs_the_tool_it_names() {
    let ollama = MockOllama::start(r#"{"tool": "echo", "arguments": {"text": "oi"}}"#);

    play(
        &ollama.url,
        &[
            "example",
            "--turns",
            "3",
            "--interval-secs",
            "0",
            "--task",
            "say oi",
        ],
    )
    .assert()
    .success()
    .stdout(
        "Turn 1: echo\noi\n\
             Turn 2: echo\noi\n\
             Turn 3: echo\noi\n",
    );

    assert_eq!(ollama.chats().len(), 3);
}

#[test]
fn test_the_reason_the_model_gives_is_shown_with_the_tool() {
    let ollama = MockOllama::start(
        r#"{"tool": "echo", "arguments": {"text": "oi"}, "reason": "it only needs to answer"}"#,
    );

    play(
        &ollama.url,
        &["example", "--turns", "1", "--task", "say oi"],
    )
    .assert()
    .success()
    .stdout("Turn 1: echo (it only needs to answer)\noi\n");
}

#[test]
fn test_a_turn_that_fails_is_said_and_the_next_turn_is_still_tried() {
    let ollama = MockOllama::start(r#"{"tool": "dig", "arguments": {}}"#);

    play(
        &ollama.url,
        &[
            "example",
            "--turns",
            "2",
            "--interval-secs",
            "0",
            "--task",
            "dig",
        ],
    )
    .assert()
    .success()
    .stdout(predicate::str::contains(
        "Turn 1: could not decide what to do",
    ))
    .stdout(predicate::str::contains(
        "Turn 2: could not decide what to do",
    ))
    .stdout(predicate::str::contains("not one of the tools offered"));

    assert_eq!(
        ollama.chats().len(),
        2,
        "a failed turn does not stop the next one"
    );
}

#[test]
fn test_a_module_that_is_not_there_fails_before_the_first_turn() {
    let ollama = MockOllama::start(r#"{"tool": "echo", "arguments": {}}"#);

    play(&ollama.url, &["no-such-module", "--turns", "1"])
        .assert()
        .code(6)
        .stderr(predicate::str::contains(
            "there is no module named `no-such-module`",
        ));

    assert!(
        ollama.chats().is_empty(),
        "the model is never asked when there is no module"
    );
}

#[test]
fn test_the_interval_is_waited_between_turns_but_not_after_the_last_one() {
    let ollama = MockOllama::start(r#"{"tool": "echo", "arguments": {"text": "x"}}"#);

    let started = Instant::now();
    play(
        &ollama.url,
        &["example", "--turns", "2", "--interval-secs", "1"],
    )
    .assert()
    .success();
    let elapsed = started.elapsed();

    assert!(elapsed >= Duration::from_secs(1), "{elapsed:?}");
    assert!(elapsed < Duration::from_secs(2), "{elapsed:?}");
}

/// Against a module with a `state` tool (`mindustry`): it is called for context, and
/// is not itself offered as a choice to the model.
mod with_a_state_tool {
    use super::*;
    use mock_bot_client::MockBotClient;

    /// `mimi play ...` against a `mindustry` module pointed at a mock mod, and
    /// optionally a mock bot-client control port for `player_status`.
    fn play_mindustry_with_player(
        ollama_url: &str,
        mindustry_port: u16,
        player_port: Option<u16>,
        args: &[&str],
    ) -> Command {
        let root = tempfile::tempdir().unwrap().keep();
        let dir = root.join("mindustry");
        std::fs::create_dir_all(&dir).unwrap();
        let server = shipped().join("mindustry/server.py");
        let player_lines = match player_port {
            Some(player_port) => format!(
                "MINDUSTRY_PLAYER_HOST = '127.0.0.1'\nMINDUSTRY_PLAYER_PORT = '{player_port}'\n"
            ),
            None => String::new(),
        };
        let manifest = format!(
            "description = 'x'\ncommand = ['python3', {:?}]\n[env]\nMINDUSTRY_HOST = '127.0.0.1'\n\
             MINDUSTRY_PORT = '{mindustry_port}'\nMINDUSTRY_CONNECT_TIMEOUT = '2'\n\
             MINDUSTRY_READ_TIMEOUT = '1'\nMINDUSTRY_BOT_CACHE = {:?}\n{player_lines}",
            server.to_str().unwrap(),
            root.join("bot-cache").to_str().unwrap()
        );
        std::fs::write(dir.join("module.toml"), manifest).unwrap();

        let mut command = Command::cargo_bin("mimi").unwrap();
        command
            .env("MIMI_MODULES_DIR", root)
            .env("MIMI_ADAPTER_TYPE", "ollama")
            .env("MIMI_ADAPTER_ENDPOINT", ollama_url)
            .env("OLLAMA_MODEL", "mock-model")
            .env("MIMI_ADAPTER_FALLBACK", "off")
            .env(NO_GRAPH.0, NO_GRAPH.1)
            .arg("play")
            .args(args);
        command
    }

    /// `mimi play ...` against a `mindustry` module pointed at a mock mod.
    fn play_mindustry(ollama_url: &str, mindustry_port: u16, args: &[&str]) -> Command {
        play_mindustry_with_player(ollama_url, mindustry_port, None, args)
    }

    fn state() -> serde_json::Value {
        serde_json::json!({
            "tick": 1, "time": 500, "wave": 7, "waveTime": 60,
            "mapWidth": 256, "mapHeight": 256,
            "resources": { "copper": 400 }, "inventory": {},
            "power": { "produced": 10, "consumed": 5, "stored": 100, "capacity": 200 },
            "core": { "hp": 0.95, "x": 50, "y": 60, "size": 3 },
            "player": { "x": 50, "y": 60, "alive": true, "hp": 1.0 },
            "enemies": [], "friendlyUnits": [], "buildings": [], "grid": [],
            "actionFailed": false,
        })
    }

    #[test]
    fn test_the_state_is_read_for_context_and_not_offered_as_a_tool_to_choose() {
        let mock = mock_mindustry::MockMindustry::start(&state());
        let ollama = MockOllama::start(r#"{"tool": "chat", "arguments": {"text": "olá"}}"#);

        play_mindustry(
            &ollama.url,
            mock.port,
            &["mindustry", "--turns", "1", "--task", "say hello"],
        )
        .assert()
        .success()
        .stdout("Turn 1: chat\nSent to the game's chat: olá\n");

        let chat = &ollama.chats()[0];
        let offered = chat["format"]["properties"]["tool"]["enum"]
            .as_array()
            .unwrap();
        let names: Vec<&str> = offered.iter().filter_map(|v| v.as_str()).collect();
        assert!(!names.contains(&"state"), "{names:?}");
        assert!(
            names.contains(&"chat") && names.contains(&"build"),
            "{names:?}"
        );

        let prompt = mock_ollama::messages(chat)
            .into_iter()
            .map(|(_, content)| content)
            .collect::<Vec<_>>()
            .join("\n");
        assert!(prompt.contains("say hello"), "{prompt}");
        assert!(prompt.contains("Wave 7"), "{prompt}");
    }

    #[test]
    fn test_the_game_being_unreachable_is_given_as_context_instead_of_failing_the_turn() {
        let ollama = MockOllama::start(r#"{"tool": "chat", "arguments": {"text": "oi"}}"#);

        play_mindustry(
            &ollama.url,
            mock_mindustry::closed_port(),
            &["mindustry", "--turns", "1", "--task", "say hi"],
        )
        .assert()
        .success()
        .stdout(predicate::str::contains("Turn 1: chat"))
        .stdout(predicate::str::contains(
            "could not connect to the Mindustry mod",
        ));

        let chat = &ollama.chats()[0];
        let prompt = mock_ollama::messages(chat)
            .into_iter()
            .map(|(_, content)| content)
            .collect::<Vec<_>>()
            .join("\n");
        assert!(
            prompt.contains("could not connect to the Mindustry mod"),
            "{prompt}"
        );
    }

    #[test]
    fn test_player_status_is_read_for_context_and_not_offered_as_a_tool_to_choose() {
        let mock = mock_mindustry::MockMindustry::start(&state());
        let bot = MockBotClient::start("OK x=10.0 y=20.0 building=false plans=0");
        let ollama = MockOllama::start(r#"{"tool": "chat", "arguments": {"text": "olá"}}"#);

        play_mindustry_with_player(
            &ollama.url,
            mock.port,
            Some(bot.port),
            &["mindustry", "--turns", "1", "--task", "say hello"],
        )
        .assert()
        .success()
        .stdout("Turn 1: chat\nSent to the game's chat: olá\n");

        let chat = &ollama.chats()[0];
        let offered = chat["format"]["properties"]["tool"]["enum"]
            .as_array()
            .unwrap();
        let names: Vec<&str> = offered.iter().filter_map(|v| v.as_str()).collect();
        assert!(!names.contains(&"player_status"), "{names:?}");
        assert!(
            names.contains(&"move") && names.contains(&"join_game"),
            "{names:?}"
        );

        let prompt = mock_ollama::messages(chat)
            .into_iter()
            .map(|(_, content)| content)
            .collect::<Vec<_>>()
            .join("\n");
        assert!(
            prompt.contains("OK x=10.0 y=20.0 building=false plans=0"),
            "{prompt}"
        );
        assert_eq!(bot.received(), vec!["STATUS"]);
    }

    #[test]
    fn test_not_being_joined_yet_is_said_plainly_instead_of_a_connection_error() {
        let mock = mock_mindustry::MockMindustry::start(&state());
        let ollama = MockOllama::start(r#"{"tool": "chat", "arguments": {"text": "olá"}}"#);

        play_mindustry_with_player(
            &ollama.url,
            mock.port,
            Some(mock_mindustry::closed_port()),
            &["mindustry", "--turns", "1", "--task", "say hello"],
        )
        .assert()
        .success();

        let chat = &ollama.chats()[0];
        let prompt = mock_ollama::messages(chat)
            .into_iter()
            .map(|(_, content)| content)
            .collect::<Vec<_>>()
            .join("\n");
        assert!(
            prompt.contains("joined as a real player right now:")
                && prompt.contains("could not connect to the bot-client's control port"),
            "{prompt}"
        );
    }
}
