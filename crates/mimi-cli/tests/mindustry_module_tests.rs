//! `mimi modules`, against the `mindustry` module shipped in `modules/`.

mod mock_mindustry;

use std::path::{Path, PathBuf};

use assert_cmd::Command;
use mock_mindustry::MockMindustry;
use predicates::prelude::*;
use serde_json::json;

/// The `modules/` folder of this repository.
fn shipped() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../modules")
}

/// A `mindustry` module in its own folder, its manifest pointing `MINDUSTRY_PORT` at
/// `port` instead of the shipped module's fixed `9000` — so each test gets its own
/// mock mod without two tests racing over one port (a module's env comes only from
/// its own manifest, never from the `mimi` process's own environment).
fn pointed_at(port: u16) -> PathBuf {
    let root = tempfile::tempdir().unwrap().keep();
    let dir = root.join("mindustry");
    std::fs::create_dir_all(&dir).unwrap();
    let server = shipped().join("mindustry/server.py");
    let manifest = format!(
        "description = 'Reads the Mindustry game state (mimi-gateway mod) and talks in its chat'\n\
         command = ['python3', {:?}]\n\
         [env]\n\
         MINDUSTRY_HOST = '127.0.0.1'\n\
         MINDUSTRY_PORT = '{port}'\n\
         MINDUSTRY_CONNECT_TIMEOUT = '2'\n",
        server.to_str().unwrap()
    );
    std::fs::write(dir.join("module.toml"), manifest).unwrap();
    root
}

/// `mimi modules ...` against a `mindustry` module pointed at a mock mod on `port`.
fn modules(port: u16, args: &[&str]) -> Command {
    let mut command = Command::cargo_bin("mimi").unwrap();
    command
        .env("MIMI_MODULES_DIR", pointed_at(port))
        .arg("modules")
        .args(args);
    command
}

fn state(overrides: serde_json::Value) -> serde_json::Value {
    let mut base = json!({
        "tick": 1, "time": 500, "wave": 3, "waveTime": 900,
        "mapWidth": 256, "mapHeight": 256,
        "resources": { "copper": 400, "lead": 0 },
        "inventory": {},
        "power": { "produced": 10, "consumed": 5, "stored": 100, "capacity": 200 },
        "core": { "hp": 0.95, "x": 15, "y": 15, "size": 3 },
        "player": { "x": 15, "y": 15, "alive": true, "hp": 1.0 },
        "enemies": [{ "distance": 10.0 }],
        "friendlyUnits": [{ "id": 1 }],
        "buildings": [
            { "block": "copper-wall" }, { "block": "copper-wall" }, { "block": "duo" },
        ],
        "grid": [],
        "actionFailed": false,
    });
    for (key, value) in overrides.as_object().unwrap() {
        base[key] = value.clone();
    }
    base
}

/// The shipped manifest, read directly: its defaults (host, port, description) are
/// checked here, where nothing needs a live socket.
#[test]
fn test_the_shipped_manifest_points_at_the_default_mod_address() {
    let manifest = std::fs::read_to_string(shipped().join("mindustry/module.toml")).unwrap();

    assert!(
        manifest.contains("command = [\"python3\", \"server.py\"]"),
        "{manifest}"
    );
    assert!(
        manifest.contains("MINDUSTRY_HOST = \"127.0.0.1\""),
        "{manifest}"
    );
    assert!(manifest.contains("MINDUSTRY_PORT = \"9000\""), "{manifest}");

    Command::cargo_bin("mimi")
        .unwrap()
        .env("MIMI_MODULES_DIR", shipped())
        .args(["modules", "list"])
        .assert()
        .success()
        .stdout(predicate::str::contains(
            "mindustry  Reads the Mindustry game state (mimi-gateway mod) and talks in its chat",
        ));
}

#[test]
fn test_the_module_offers_two_tools() {
    modules(closed_port(), &["tools", "mindustry"])
        .assert()
        .success()
        .stdout(
            "state()  A summary of the Mindustry game: wave, core health, power, resources held, \
             building and unit counts, with the mod's full state as data.\n\
             chat(text)  Says a text in the game's chat.\n",
        );
}

#[test]
fn test_state_summarises_the_game_the_mock_mod_sends() {
    let mock = MockMindustry::start(&state(json!({})));

    modules(mock.port, &["call", "mindustry", "state"])
        .assert()
        .success()
        .stdout(
            "Wave 3, next in 15.0s.\n\
             Core at (15, 15): 95% health.\n\
             3 buildings, 1 friendly units, 1 enemies nearby.\n\
             Resources: copper 400.\n",
        );
}

#[test]
fn test_state_as_json_carries_the_summary_and_the_full_state() {
    let mock = MockMindustry::start(&state(json!({})));

    let output = modules(
        mock.port,
        &["--output", "json", "call", "mindustry", "state"],
    )
    .output()
    .unwrap();

    let document: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    let structured = &document["structured"];
    assert_eq!(structured["summary"]["wave"], 3);
    assert_eq!(structured["summary"]["building_counts"]["copper-wall"], 2);
    assert_eq!(
        structured["full_state"]["buildings"]
            .as_array()
            .unwrap()
            .len(),
        3
    );
}

#[test]
fn test_an_action_the_mod_reports_failed_is_said() {
    let mock = MockMindustry::start(&state(json!({ "actionFailed": true })));

    modules(mock.port, &["call", "mindustry", "state"])
        .assert()
        .success()
        .stdout(predicate::str::contains(
            "The last action given to the mod failed.",
        ));
}

#[test]
fn test_chat_reaches_the_mock_mod_as_a_msg_command() {
    let mock = MockMindustry::start(&state(json!({})));

    modules(
        mock.port,
        &["call", "mindustry", "chat", r#"{"text": "olá da MiMi"}"#],
    )
    .assert()
    .success()
    .stdout("Sent to the game's chat: olá da MiMi\n");

    assert_eq!(mock.received(), vec!["MSG;olá da MiMi"]);
}

#[test]
fn test_chat_without_a_text_fails_without_reaching_the_mod() {
    let mock = MockMindustry::start(&state(json!({})));

    modules(mock.port, &["call", "mindustry", "chat"])
        .assert()
        .code(1)
        .stdout("chat needs a non-empty `text`\n");

    assert!(mock.received().is_empty());
}

#[test]
fn test_the_game_not_running_fails_the_tool_without_crashing_the_module() {
    modules(closed_port(), &["call", "mindustry", "state"])
        .assert()
        .code(1)
        .stdout(predicate::str::contains(
            "could not connect to the Mindustry mod",
        ))
        .stdout(predicate::str::contains("is the game"));
}

fn closed_port() -> u16 {
    mock_mindustry::closed_port()
}
