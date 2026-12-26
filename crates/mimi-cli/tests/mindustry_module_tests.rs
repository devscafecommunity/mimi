//! `mimi modules`, against the `mindustry` module shipped in `modules/`.

mod mock_bot_client;
mod mock_mindustry;

use std::path::{Path, PathBuf};

use assert_cmd::Command;
use mock_bot_client::MockBotClient;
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
    pointed_at_host("127.0.0.1", port)
}

fn pointed_at_host(host: &str, port: u16) -> PathBuf {
    pointed_at_host_and_player(host, port, None)
}

/// Like [`pointed_at_host`], also pointing `MINDUSTRY_PLAYER_PORT` at a mock
/// bot-client control port, for the `move`/`build_live`/`player_status` tools.
fn pointed_at_host_and_player(host: &str, port: u16, player_port: Option<u16>) -> PathBuf {
    let root = tempfile::tempdir().unwrap().keep();
    let dir = root.join("mindustry");
    std::fs::create_dir_all(&dir).unwrap();
    let server = shipped().join("mindustry/server.py");
    let player_lines = match player_port {
        Some(player_port) => format!(
            "MINDUSTRY_PLAYER_HOST = '127.0.0.1'\n\
             MINDUSTRY_PLAYER_PORT = '{player_port}'\n"
        ),
        None => String::new(),
    };
    let manifest = format!(
        "description = 'Reads the Mindustry game state (mimi-gateway mod) and talks in its chat'\n\
         command = ['python3', {:?}]\n\
         [env]\n\
         MINDUSTRY_HOST = {host:?}\n\
         MINDUSTRY_PORT = '{port}'\n\
         MINDUSTRY_CONNECT_TIMEOUT = '2'\n\
         MINDUSTRY_READ_TIMEOUT = '1'\n\
         MINDUSTRY_BOT_CACHE = {:?}\n\
         {player_lines}",
        server.to_str().unwrap(),
        root.join("bot-cache").to_str().unwrap()
    );
    std::fs::write(dir.join("module.toml"), manifest).unwrap();
    root
}

/// A `mindustry` module pointed at a mock gateway on `port` and a mock bot-client
/// control port on `player_port`.
fn pointed_at_player(port: u16, player_port: u16) -> PathBuf {
    pointed_at_host_and_player("127.0.0.1", port, Some(player_port))
}

/// `mimi modules ...` against a `mindustry` module pointed at a mock mod on `port`.
fn modules(port: u16, args: &[&str]) -> Command {
    modules_pointed_at(pointed_at(port), args)
}

fn modules_pointed_at(root: PathBuf, args: &[&str]) -> Command {
    let mut command = Command::cargo_bin("mimi").unwrap();
    command
        .env("MIMI_MODULES_DIR", root)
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
        // Chosen apart from the grid offset of 15 the module adds for BUILD, so a
        // build_candidates tile that lost the "- core + 15" conversion lands on the
        // wrong number, not merely a coincidence of the fixture's own numbers.
        "core": { "hp": 0.95, "x": 50, "y": 60, "size": 3 },
        "player": { "x": 50, "y": 60, "alive": true, "hp": 1.0 },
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
fn test_the_module_offers_eight_tools() {
    modules(closed_port(), &["tools", "mindustry"])
        .assert()
        .success()
        .stdout(
            "state([host], [port])  A summary of the Mindustry game: wave, core health, power, resources held, \
             building and unit counts, with the mod's full state as data.\n\
             chat([host], [port], text)  Says a text in the game's chat.\n\
             build_candidates(block, [host], [port])  Where a block could be built near the core, closest first. \
             Use the (x, y) it gives with the `build` tool.\n\
             build(block, [host], [port], [rotation], x, y)  Builds a block at (x, y) from build_candidates. Costs \
             the block's resources at once; it takes a moment to finish.\n\
             join_game([game_host], [game_jar], [game_port], [player_host], [player_port])  Starts (or notices it \
             is already running) a real networked player and has it join the game, so MiMi is actually in it, not \
             just reading its state through the gateway mod. Builds and launches the bot-client itself the first \
             time; later calls are fast. Use move/build_live/player_status afterward to play.\n\
             move([player_host], [player_port], x, y)  Walks MiMi's own in-game character toward a world position \
             (not a tile). Needs the bot-client already running and joined as a real player -- separate from the \
             mimi-gateway mod the other tools use.\n\
             build_live(block, [player_host], [player_port], x, y)  Has MiMi's own in-game character queue a real \
             build plan at a tile, the same way a human player clicking to build would. Needs the bot-client \
             already running and joined as a real player, standing close enough to the tile -- use move first if \
             it is not.\n\
             player_status([player_host], [player_port])  MiMi's own in-game character's position and building \
             state, from the bot-client directly (not the gateway mod).\n",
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
             Core at (50, 60): 95% health.\n\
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
fn test_state_names_a_few_free_spots_ready_for_live_play_move_and_build_live() {
    // Core at (50, 60) (the shared `state()` fixture); one free tile 5 east of it,
    // in the mod's own absolute-tile reply -- distinct from both the gateway's own
    // grid-offset coordinate (20, 15) and the core's own position, so a mix-up
    // between the three coordinate spaces cannot pass by coincidence.
    let candidates_reply = json!({
        "cmd": "GET_BUILD_CANDIDATES",
        "block": "copper-wall",
        "data": [{ "x": 55, "y": 60, "score": 1.0 }],
    });
    let mock = MockMindustry::with_candidates(&state(json!({})), Some(candidates_reply));

    let output = modules(
        mock.port,
        &["--output", "json", "call", "mindustry", "state"],
    )
    .output()
    .unwrap();

    let document: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    // Player is at the core's own position in the shared fixture (tiles_from_player
    // = |55-50| + |60-60| = 5): given as information, not used to drop the option.
    assert_eq!(
        document["structured"]["summary"]["live_build_options"],
        json!([{"tile_x": 55, "tile_y": 60, "world_x": 444.0, "world_y": 484.0, "tiles_from_player": 5}])
    );
    assert!(
        document["text"]
            .as_str()
            .unwrap()
            .contains("move world (444.0, 484.0) / build_live tile (55, 60), 5 tiles from where the player is"),
        "{}",
        document["text"]
    );
}

#[test]
fn test_state_gives_distance_from_the_player_as_information_not_a_verdict() {
    // Two candidates, one right on the player's own tile -- both come back, with
    // their own distance, so the model can judge for itself what fits, instead of
    // one being silently dropped by a hardcoded rule.
    let candidates_reply = json!({
        "cmd": "GET_BUILD_CANDIDATES",
        "block": "copper-wall",
        "data": [
            { "x": 55, "y": 60, "score": 1.0 },
            { "x": 80, "y": 60, "score": 0.2 },
        ],
    });
    let mock = MockMindustry::with_candidates(
        &state(json!({ "player": { "x": 55, "y": 60, "alive": true, "hp": 1.0 } })),
        Some(candidates_reply),
    );

    let output = modules(
        mock.port,
        &["--output", "json", "call", "mindustry", "state"],
    )
    .output()
    .unwrap();

    let document: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    let options = document["structured"]["summary"]["live_build_options"]
        .as_array()
        .unwrap();
    assert_eq!(options.len(), 2, "{options:?}");
    assert_eq!(options[0]["tile_x"], 55);
    assert_eq!(options[0]["tiles_from_player"], 0);
    assert_eq!(options[1]["tile_x"], 80);
    assert_eq!(options[1]["tiles_from_player"], 25);
}

#[test]
fn test_state_has_no_live_build_options_when_the_mod_does_not_answer_the_query() {
    // The default `start()` mock does answer with an empty list (fast); this one
    // does not answer at all -- the read_command_reply error path, still folded
    // into a plain empty list instead of failing `state` itself.
    let mock = MockMindustry::with_candidates(&state(json!({})), None);

    let output = modules(
        mock.port,
        &["--output", "json", "call", "mindustry", "state"],
    )
    .output()
    .unwrap();

    let document: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(
        document["structured"]["summary"]["live_build_options"],
        json!([])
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

/// `build_candidates` and `build` against a mock that also answers
/// `GET_BUILD_CANDIDATES`, pointed at by its own `module()` since they need the mock
/// built with `MockMindustry::with_candidates`.
fn module_pointed_at(port: u16, args: &[&str]) -> Command {
    let mut command = Command::cargo_bin("mimi").unwrap();
    command
        .env("MIMI_MODULES_DIR", pointed_at(port))
        .arg("modules")
        .args(args);
    command
}

#[test]
fn test_build_candidates_are_given_in_the_coordinates_build_itself_expects() {
    // World tile (55, 60): 5 tiles east of the core at (50, 60), so its grid
    // coordinate (tile - core + 15) is (20, 15) — different from the world tile in
    // both numbers, so a mistaken pass-through of the world tile cannot pass by luck.
    let reply = json!({
        "cmd": "GET_BUILD_CANDIDATES",
        "block": "copper-wall",
        "data": [
            { "x": 55, "y": 60, "score": 1.0 },
            { "x": 45, "y": 60, "score": 0.5 },
        ],
    });
    let mock = MockMindustry::with_candidates(&state(json!({})), Some(reply));

    let output = module_pointed_at(
        mock.port,
        &[
            "--output",
            "json",
            "call",
            "mindustry",
            "build_candidates",
            r#"{"block": "copper-wall"}"#,
        ],
    )
    .output()
    .unwrap();

    let document: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    let candidates = document["structured"]["candidates"].as_array().unwrap();
    assert_eq!(
        candidates[0],
        json!({ "x": 20, "y": 15, "score": 1.0, "tile_x": 55, "tile_y": 60, "world_x": 444.0, "world_y": 484.0 })
    );
    assert_eq!(
        candidates[1],
        json!({ "x": 10, "y": 15, "score": 0.5, "tile_x": 45, "tile_y": 60, "world_x": 364.0, "world_y": 484.0 })
    );
    assert_eq!(
        document["text"],
        "2 places to build copper-wall, closest to the core first: (20, 15), (10, 15)"
    );
    assert!(mock
        .received()
        .iter()
        .any(|line| line == "GET_BUILD_CANDIDATES;copper-wall"));
}

#[test]
fn test_build_candidates_passes_on_the_error_the_mod_answers_with() {
    let reply =
        json!({ "cmd": "GET_BUILD_CANDIDATES", "block": "x", "error": "missing block name" });
    let mock = MockMindustry::with_candidates(&state(json!({})), Some(reply));

    module_pointed_at(
        mock.port,
        &["call", "mindustry", "build_candidates", r#"{"block": "x"}"#],
    )
    .assert()
    .code(1)
    .stdout("build_candidates: missing block name\n");
}

#[test]
fn test_no_place_found_is_said_without_an_empty_structured_list_being_mistaken_for_one() {
    let reply = json!({ "cmd": "GET_BUILD_CANDIDATES", "block": "duo", "data": [] });
    let mock = MockMindustry::with_candidates(&state(json!({})), Some(reply));

    module_pointed_at(
        mock.port,
        &[
            "call",
            "mindustry",
            "build_candidates",
            r#"{"block": "duo"}"#,
        ],
    )
    .assert()
    .success()
    .stdout("No place found to build duo near the core.\n");
}

#[test]
fn test_build_sends_build_with_the_coordinates_given_and_reports_success() {
    let mock = MockMindustry::start(&state(json!({})));

    module_pointed_at(
        mock.port,
        &[
            "call",
            "mindustry",
            "build",
            r#"{"block": "copper-wall", "x": 20, "y": 15}"#,
        ],
    )
    .assert()
    .success()
    .stdout("Asked to build copper-wall at (20, 15); it takes a moment.\n");

    assert!(mock
        .received()
        .iter()
        .any(|line| line == "BUILD;copper-wall;20;15;0"));
}

#[test]
fn test_build_reports_a_refusal_the_mod_flags_in_the_next_state() {
    let mock = MockMindustry::start(&state(json!({ "actionFailed": true })));

    module_pointed_at(
        mock.port,
        &[
            "call",
            "mindustry",
            "build",
            r#"{"block": "copper-wall", "x": 20, "y": 15}"#,
        ],
    )
    .assert()
    .code(1)
    .stdout("build copper-wall at (20, 15) was refused (bad tile, or not enough resources)\n");
}

#[test]
fn test_build_without_coordinates_fails_without_reaching_the_mod() {
    let mock = MockMindustry::start(&state(json!({})));

    module_pointed_at(
        mock.port,
        &["call", "mindustry", "build", r#"{"block": "copper-wall"}"#],
    )
    .assert()
    .code(1)
    .stdout("build needs integer `x` and `y`, as given by build_candidates\n");

    assert!(mock.received().is_empty());
}

fn closed_port() -> u16 {
    mock_mindustry::closed_port()
}

#[test]
fn test_an_argument_port_overrides_the_manifest_s_default_for_that_call_only() {
    // The manifest points at a port nothing listens on; the call itself names the
    // real one, the way a model told of a game started on another port would.
    let mock = MockMindustry::start(&state(json!({})));

    modules(
        closed_port(),
        &[
            "call",
            "mindustry",
            "chat",
            &format!(r#"{{"text": "oi", "port": {}}}"#, mock.port),
        ],
    )
    .assert()
    .success()
    .stdout("Sent to the game's chat: oi\n");

    assert_eq!(mock.received(), ["MSG;oi"]);
}

#[test]
fn test_an_argument_host_overrides_the_manifest_s_default_for_that_call_only() {
    // The manifest points at a host that cannot be resolved; the call itself gives the
    // real one. A host that fails to resolve is refused at once, without a network wait.
    let mock = MockMindustry::start(&state(json!({})));

    modules_pointed_at(
        pointed_at_host("no-such-host.invalid", closed_port()),
        &[
            "call",
            "mindustry",
            "chat",
            &format!(
                r#"{{"text": "oi", "host": "127.0.0.1", "port": {}}}"#,
                mock.port
            ),
        ],
    )
    .assert()
    .success()
    .stdout("Sent to the game's chat: oi\n");
}

#[test]
fn test_without_an_argument_port_the_manifest_s_default_is_used() {
    let mock = MockMindustry::start(&state(json!({})));

    modules(
        mock.port,
        &["call", "mindustry", "chat", r#"{"text": "oi"}"#],
    )
    .assert()
    .success()
    .stdout("Sent to the game's chat: oi\n");
}

/// Binds a port that, on connect, streams bytes that are neither valid UTF-8 nor ever
/// contain a newline: what talking to the game's own binary network protocol, instead
/// of the gateway mod's line protocol, looks like from this end.
fn binary_noise_port() -> u16 {
    use std::io::Write;
    use std::net::TcpListener;
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    std::thread::spawn(move || {
        for mut stream in listener.incoming().flatten() {
            std::thread::spawn(move || {
                // Not a state line: no newline, not UTF-8, and it never sends one.
                let _ = stream.write_all(&[0xFE, 0x01, 0x02, 0x03, 0x04]);
                std::thread::sleep(std::time::Duration::from_secs(3));
            });
        }
    });
    port
}

#[test]
fn test_a_socket_that_is_not_the_mod_s_protocol_is_refused_without_a_crash() {
    modules(binary_noise_port(), &["call", "mindustry", "state"])
        .assert()
        .code(1)
        .stdout(predicate::str::contains(
            "connected, but the mod did not answer in time",
        ))
        .stdout(predicate::str::contains("mimi-gateway port"))
        .stdout(predicate::str::is_match("Traceback").unwrap().not());
}

#[test]
fn test_move_sends_the_target_to_the_bot_client_s_control_port() {
    let bot = MockBotClient::start("OK moving to 10.0,20.0");

    modules_pointed_at(
        pointed_at_player(closed_port(), bot.port),
        &["call", "mindustry", "move", r#"{"x": 10, "y": 20}"#],
    )
    .assert()
    .success()
    .stdout("Moving toward (10.0, 20.0): OK moving to 10.0,20.0\n");

    assert_eq!(bot.received(), vec!["MOVE 10.0 20.0"]);
}

#[test]
fn test_build_live_sends_the_plan_to_the_bot_client_s_control_port() {
    let bot = MockBotClient::start("OK build queued");

    modules_pointed_at(
        pointed_at_player(closed_port(), bot.port),
        &[
            "call",
            "mindustry",
            "build_live",
            r#"{"block": "copper-wall", "x": 5, "y": 6}"#,
        ],
    )
    .assert()
    .success()
    .stdout("Queued copper-wall at tile (5, 6): OK build queued\n");

    assert_eq!(bot.received(), vec!["BUILD copper-wall 5 6"]);
}

#[test]
fn test_player_status_reports_the_bot_client_s_own_reply() {
    let bot = MockBotClient::start("OK x=10.0 y=20.0 building=false plans=0");

    modules_pointed_at(
        pointed_at_player(closed_port(), bot.port),
        &["call", "mindustry", "player_status", "{}"],
    )
    .assert()
    .success()
    .stdout("OK x=10.0 y=20.0 building=false plans=0\n");

    assert_eq!(bot.received(), vec!["STATUS"]);
}

#[test]
fn test_move_passes_on_an_error_the_bot_client_answers_with() {
    let bot = MockBotClient::start("ERR unknown command FOO");

    modules_pointed_at(
        pointed_at_player(closed_port(), bot.port),
        &["call", "mindustry", "move", r#"{"x": 1, "y": 2}"#],
    )
    .assert()
    .code(1)
    .stdout("move: ERR unknown command FOO\n");
}

#[test]
fn test_move_needs_numeric_x_and_y() {
    modules_pointed_at(
        pointed_at_player(closed_port(), closed_port()),
        &["call", "mindustry", "move", r#"{"x": "nope"}"#],
    )
    .assert()
    .code(1)
    .stdout("move needs numeric `x` and `y` (world position, not a tile)\n");
}

#[test]
fn test_join_game_notices_an_already_running_bot_client_without_launching_java() {
    let bot = MockBotClient::start("OK x=1.0 y=2.0 building=false plans=0");

    modules_pointed_at(
        pointed_at_player(closed_port(), bot.port),
        &[
            "call",
            "mindustry",
            "join_game",
            &format!(r#"{{"player_port": {}}}"#, bot.port),
        ],
    )
    .assert()
    .success()
    .stdout(format!(
        "Already running on the control port {}: OK x=1.0 y=2.0 building=false plans=0\n",
        bot.port
    ));

    // Only STATUS, never a java/javac subprocess: nothing else was sent.
    assert_eq!(bot.received(), vec!["STATUS"]);
}

#[test]
fn test_join_game_fails_without_a_java_or_game_jar_to_launch_with() {
    modules_pointed_at(
        pointed_at_player(closed_port(), closed_port()),
        &[
            "call",
            "mindustry",
            "join_game",
            r#"{"game_jar": "/no/such/path.jar"}"#,
        ],
    )
    .assert()
    .code(1)
    .stdout("game_jar '/no/such/path.jar' does not exist\n");
}

#[test]
fn test_join_game_refuses_the_gateway_s_own_port_as_the_game_port() {
    let gateway_port = closed_port();

    modules_pointed_at(
        pointed_at_player(gateway_port, closed_port()),
        &[
            "call",
            "mindustry",
            "join_game",
            &format!(r#"{{"game_port": {gateway_port}}}"#),
        ],
    )
    .assert()
    .code(1)
    .stdout(predicate::str::contains(
        "looks like the gateway's own port (MINDUSTRY_PORT)",
    ));
}

#[test]
fn test_join_game_does_not_launch_a_second_process_for_the_same_target() {
    // A real PID this very test process owns, so os.kill(pid, 0) finds it alive
    // without needing to actually spawn anything -- the exact signal a bot-client
    // stuck mid-handshake (no control port yet, but still a live process) gives.
    let my_pid = std::process::id();

    let player_port = closed_port();
    let root = pointed_at_player(closed_port(), player_port);
    let bot_cache = root.join("bot-cache");
    // The manifest always sets MINDUSTRY_BOT_CACHE to <root>/bot-cache; this test
    // reaches into it directly to plant a PID file ahead of the call, the same
    // shape join_game itself writes after a real launch.
    let pids_dir = bot_cache.join("pids");
    std::fs::create_dir_all(&pids_dir).unwrap();
    std::fs::write(
        pids_dir.join(format!("127.0.0.1_{player_port}.pid")),
        my_pid.to_string(),
    )
    .unwrap();

    modules_pointed_at(root, &["call", "mindustry", "join_game", "{}"])
        .assert()
        .success()
        .stdout(predicate::str::contains(
            "Already trying to join 127.0.0.1:6567",
        ));
}

#[test]
fn test_player_status_says_not_joined_yet_when_nothing_was_ever_launched() {
    modules_pointed_at(
        pointed_at_player(closed_port(), closed_port()),
        &["call", "mindustry", "player_status", "{}"],
    )
    .assert()
    .success()
    .stdout("Not joined yet (nothing to connect to).\n");
}

#[test]
fn test_player_status_says_still_starting_up_when_the_process_is_alive_but_not_answering_yet() {
    let my_pid = std::process::id();
    let player_port = closed_port();
    let root = pointed_at_player(closed_port(), player_port);
    let pids_dir = root.join("bot-cache").join("pids");
    std::fs::create_dir_all(&pids_dir).unwrap();
    std::fs::write(
        pids_dir.join(format!("127.0.0.1_{player_port}.pid")),
        my_pid.to_string(),
    )
    .unwrap();

    modules_pointed_at(root, &["call", "mindustry", "player_status", "{}"])
        .assert()
        .success()
        .stdout(predicate::str::contains("Still starting up"));
}

#[test]
fn test_player_status_says_connection_was_lost_when_the_recorded_process_has_died() {
    // A PID essentially guaranteed not to be any live process right now.
    let player_port = closed_port();
    let root = pointed_at_player(closed_port(), player_port);
    let pids_dir = root.join("bot-cache").join("pids");
    std::fs::create_dir_all(&pids_dir).unwrap();
    std::fs::write(
        pids_dir.join(format!("127.0.0.1_{player_port}.pid")),
        "999999",
    )
    .unwrap();

    modules_pointed_at(root, &["call", "mindustry", "player_status", "{}"])
        .assert()
        .success()
        .stdout(predicate::str::contains("Lost the connection"));
}
