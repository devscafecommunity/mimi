mod mock_ollama;

use assert_cmd::Command;
use mock_ollama::{closed_port_url, MockOllama, NO_GRAPH};
use predicates::prelude::*;

#[test]
fn test_help_flag() {
    Command::cargo_bin("mimi")
        .unwrap()
        .arg("--help")
        .assert()
        .success()
        .stdout(predicate::str::contains(
            "Multimodal Instruction Master Interface",
        ));
}

#[test]
fn test_version_command() {
    Command::cargo_bin("mimi")
        .unwrap()
        .arg("version")
        .assert()
        .success()
        .stdout(predicate::str::contains("v"));
}

#[test]
fn test_version_json_format() {
    Command::cargo_bin("mimi")
        .unwrap()
        .args(["version", "--json"])
        .assert()
        .success()
        .stdout(predicate::str::contains("version"));
}

#[test]
fn test_invalid_command_fails() {
    Command::cargo_bin("mimi")
        .unwrap()
        .arg("invalid-command")
        .assert()
        .failure()
        .code(2);
}

#[test]
fn test_exec_with_dry_run() {
    Command::cargo_bin("mimi")
        .unwrap()
        .args(["exec", "--dry-run", "test task"])
        .assert()
        .success();
}

#[test]
fn test_query_command() {
    let ollama = MockOllama::start("pong from the mock model");

    Command::cargo_bin("mimi")
        .unwrap()
        .args(["query", "test query"])
        .env("MIMI_ADAPTER_TYPE", "ollama")
        .env("MIMI_ADAPTER_ENDPOINT", &ollama.url)
        .env("OLLAMA_MODEL", "mock-model")
        .assert()
        .success()
        .stdout(predicate::str::contains("pong from the mock model"));

    let chats: Vec<String> = ollama
        .requests()
        .into_iter()
        .filter(|request| request.starts_with("POST /api/chat"))
        .collect();
    assert_eq!(chats.len(), 1, "expected one chat call, got {chats:?}");
    assert!(
        chats[0].contains("test query") && chats[0].contains("mock-model"),
        "prompt and model should reach the backend: {}",
        chats[0]
    );
    assert!(
        chats[0].contains(r#""stream":false"#),
        "output that is not a terminal gets the whole answer at once: {}",
        chats[0]
    );
}

#[test]
fn test_query_stream_prints_the_streamed_answer_once() {
    let ollama = MockOllama::start("pong from the mock model");

    query_only(&ollama.url)
        .arg("--stream")
        .assert()
        .success()
        .stdout("pong from the mock model\n");

    let chats = ollama.requests();
    assert!(
        chats
            .iter()
            .any(|request| request.contains(r#""stream":true"#)),
        "the backend should be asked to stream: {chats:?}"
    );
}

#[test]
fn test_query_stream_is_ignored_for_structured_output() {
    let ollama = MockOllama::start("pong from the mock model");

    let output = query_only(&ollama.url)
        .args(["--stream", "--output", "json"])
        .assert()
        .success()
        .get_output()
        .stdout
        .clone();

    let document: serde_json::Value =
        serde_json::from_slice(&output).expect("stdout should be one JSON document");
    assert_eq!(document["content"], "pong from the mock model");
}

#[test]
fn test_adapter_test_checks_chat_and_embeddings() {
    let ollama = MockOllama::start("ready");

    Command::cargo_bin("mimi")
        .unwrap()
        .args(["debug", "adapter-test", "ollama"])
        .env("MIMI_ADAPTER_TYPE", "ollama")
        .env("MIMI_ADAPTER_ENDPOINT", &ollama.url)
        .env("OLLAMA_MODEL", "mock-model")
        .env("OLLAMA_EMBED_MODEL", "mock-embedding-model")
        .assert()
        .success()
        .stdout(
            predicate::str::contains("mock-model")
                .and(predicate::str::contains("Embeddings OK: 512 dimensions")),
        );

    let embeds: Vec<String> = ollama
        .requests()
        .into_iter()
        .filter(|request| request.starts_with("POST /api/embed"))
        .collect();
    assert_eq!(embeds.len(), 1, "expected one embed call, got {embeds:?}");
    assert!(
        embeds[0].contains("mock-embedding-model") && embeds[0].contains(r#""input":["ready"]"#),
        "model and input should reach the backend: {}",
        embeds[0]
    );
}

#[test]
fn test_a_cloud_key_in_the_environment_is_not_sent_to_another_server() {
    let ollama = MockOllama::start("pong from the mock model");

    // The stand-in plays a self-hosted server; the key belongs to Ollama Cloud.
    query_only(&ollama.url)
        .env("OLLAMA_API_KEY", "cloud-secret")
        .env("MIMI_API_KEY", "other-secret")
        .assert()
        .success();

    let headers = ollama.headers();
    assert!(
        !headers.is_empty(),
        "the request should have reached the stand-in"
    );
    let leaked: Vec<&String> = headers
        .iter()
        .filter(|header| header.starts_with("authorization") || header.contains("secret"))
        .collect();
    assert!(
        leaked.is_empty(),
        "sent to a server that is not the cloud: {leaked:?}"
    );
}

#[test]
fn test_a_local_model_is_asked_with_the_tuned_temperature() {
    let ollama = MockOllama::start("pong from the mock model");

    query_only(&ollama.url).assert().success();

    assert_eq!(ollama.chats()[0]["options"]["temperature"], 0.4);
}

#[test]
fn test_the_temperature_in_the_environment_reaches_the_model_server() {
    let ollama = MockOllama::start("pong from the mock model");

    query_only(&ollama.url)
        .env("OLLAMA_TEMPERATURE", "0.9")
        .assert()
        .success();

    assert_eq!(ollama.chats()[0]["options"]["temperature"], 0.9);
}

#[test]
fn test_query_stream_and_no_stream_cannot_be_combined() {
    Command::cargo_bin("mimi")
        .unwrap()
        .args(["query", "test query", "--stream", "--no-stream"])
        .assert()
        .failure()
        .stderr(predicate::str::contains("cannot be used with"));
}

/// `query` against one Ollama endpoint and nothing else to fall back on.
fn query_only(endpoint: &str) -> Command {
    let mut command = mimi_at(endpoint);
    command.args(["query", "test query"]);
    command
}

/// `mimi` with the stand-in at `endpoint` as its only model server, and no graph.
fn mimi_at(endpoint: &str) -> Command {
    let mut command = Command::cargo_bin("mimi").unwrap();
    command
        .env("MIMI_ADAPTER_TYPE", "ollama")
        .env("MIMI_ADAPTER_ENDPOINT", endpoint)
        .env("OLLAMA_MODEL", "mock-model")
        .env("MIMI_ADAPTER_FALLBACK", "off")
        .env(NO_GRAPH.0, NO_GRAPH.1);
    command
}

#[test]
fn test_query_fails_when_the_backend_is_down_instead_of_inventing_an_answer() {
    let endpoint = closed_port_url();

    query_only(&endpoint)
        .assert()
        .code(4)
        .stdout(predicate::str::is_empty())
        .stderr(
            predicate::str::contains("E_NETWORK")
                .and(predicate::str::contains(&endpoint))
                .and(predicate::str::contains("ollama serve")),
        );
}

#[test]
fn test_query_says_which_model_to_pull_when_it_is_missing() {
    let ollama = MockOllama::failing("404 Not Found", "model 'mock-model' not found");

    query_only(&ollama.url)
        .assert()
        .code(6)
        .stdout(predicate::str::is_empty())
        .stderr(predicate::str::contains("ollama pull mock-model"));
}

#[test]
fn test_query_reports_a_rejected_key_as_an_authentication_error() {
    let ollama = MockOllama::failing("401 Unauthorized", "invalid api key");

    query_only(&ollama.url).assert().code(5).stderr(
        predicate::str::contains("E_AUTH").and(predicate::str::contains("invalid api key")),
    );
}

#[test]
fn test_config_list() {
    Command::cargo_bin("mimi")
        .unwrap()
        .args(["config", "list"])
        .assert()
        .success();
}

#[test]
fn test_verbose_flag() {
    Command::cargo_bin("mimi")
        .unwrap()
        .args(["-v", "version"])
        .assert()
        .success();
}

#[test]
fn test_quiet_flag() {
    Command::cargo_bin("mimi")
        .unwrap()
        .args(["-q", "version"])
        .assert()
        .success();
}

#[test]
fn test_output_format_json() {
    Command::cargo_bin("mimi")
        .unwrap()
        .args(["--output", "json", "debug", "status"])
        .assert()
        .success();
}

#[test]
fn test_memory_commands_need_the_graph_and_say_so() {
    let ollama = MockOllama::start("unused");
    let commands: [&[&str]; 4] = [
        &["memory", "add", "The door code is 5829."],
        &["memory", "search", "door code"],
        &["memory", "list"],
        &["memory", "reembed"],
    ];

    for command in commands {
        mimi_at(&ollama.url)
            .args(command)
            .assert()
            .code(4)
            .stdout(predicate::str::is_empty())
            .stderr(
                predicate::str::contains("memories are kept in Neo4j")
                    .and(predicate::str::contains(NO_GRAPH.1)),
            );
    }
    // Nothing was embedded for a store that is not there.
    assert_eq!(ollama.embedded(), Vec::<String>::new());
}

#[test]
fn test_memory_help_lists_what_can_be_done_with_memories() {
    Command::cargo_bin("mimi")
        .unwrap()
        .args(["memory", "--help"])
        .assert()
        .success()
        .stdout(
            predicate::str::contains("add")
                .and(predicate::str::contains("search"))
                .and(predicate::str::contains("list"))
                .and(predicate::str::contains("forget"))
                .and(predicate::str::contains("reembed")),
        );
}

#[test]
fn test_exec_without_the_graph_answers_and_asks_for_no_embedding() {
    let ollama = MockOllama::start("pong from the mock model");

    mimi_at(&ollama.url)
        .args(["exec", "What is the door code?"])
        .assert()
        .success()
        .stdout(predicate::str::contains("pong from the mock model"));

    assert_eq!(ollama.embedded(), Vec::<String>::new());
}
