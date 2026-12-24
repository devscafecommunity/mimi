//! `mimi repl` driven through the built binary, with lines piped in and a local stand-in
//! for the model server.

mod mock_ollama;

use assert_cmd::Command;
use mock_ollama::{closed_port_url, messages, MockOllama, NO_GRAPH};
use predicates::prelude::*;
use std::fs;
use tempfile::tempdir;

const REPLY: &str = "pong from the mock model";

/// The variables that point a session at one Ollama endpoint and nothing else.
fn model_at(endpoint: &str) -> [(&'static str, String); 6] {
    [
        (NO_GRAPH.0, NO_GRAPH.1.to_string()),
        ("MIMI_ADAPTER_TYPE", "ollama".to_string()),
        ("MIMI_ADAPTER_ENDPOINT", endpoint.to_string()),
        ("OLLAMA_MODEL", "mock-model".to_string()),
        ("OLLAMA_NUM_CTX", "8192".to_string()),
        ("MIMI_ADAPTER_FALLBACK", "off".to_string()),
    ]
}

/// A session whose model is the stand-in at `endpoint`, fed `lines` as if typed.
fn session(endpoint: &str, lines: &str) -> Command {
    let mut command = Command::cargo_bin("mimi").unwrap();
    command
        .arg("repl")
        .envs(model_at(endpoint))
        .write_stdin(lines);
    command
}

fn user(text: &str) -> (String, String) {
    ("user".to_string(), text.to_string())
}

fn assistant(text: &str) -> (String, String) {
    ("assistant".to_string(), text.to_string())
}

#[test]
fn test_a_message_goes_to_the_model_and_its_answer_is_printed() {
    let ollama = MockOllama::start(REPLY);

    session(&ollama.url, "olá, quem és tu?\n")
        .assert()
        .success()
        .stdout(format!("{REPLY}\n"));

    let chats = ollama.chats();
    assert_eq!(chats.len(), 1, "one message, one call: {chats:?}");
    assert_eq!(messages(&chats[0]), [user("olá, quem és tu?")]);
    assert_eq!(chats[0]["stream"], true, "answers are streamed");
}

#[test]
fn test_the_model_is_sent_the_conversation_so_far() {
    let ollama = MockOllama::start(REPLY);

    session(&ollama.url, "first question\nsecond question\n")
        .assert()
        .success();

    let chats = ollama.chats();
    assert_eq!(chats.len(), 2);
    assert_eq!(
        messages(&chats[1]),
        [
            user("first question"),
            assistant(REPLY),
            user("second question")
        ]
    );
}

#[test]
fn test_reset_starts_a_new_conversation() {
    let ollama = MockOllama::start(REPLY);

    session(&ollama.url, "one\n.reset\ntwo\n")
        .assert()
        .success()
        .stdout(predicate::str::contains("Conversation forgotten."));

    assert_eq!(messages(&ollama.chats()[1]), [user("two")]);
}

#[test]
fn test_the_oldest_exchanges_are_forgotten_to_stay_within_the_context() {
    let ollama = MockOllama::start(REPLY);

    // The stand-in counts 10 tokens per message, so an exchange costs 20, and half of
    // a context of 100 holds two of them.
    session(&ollama.url, "one\ntwo\nthree\nfour\n")
        .env("OLLAMA_NUM_CTX", "100")
        .assert()
        .success()
        .stderr(predicate::str::contains("forgotten: 1 of 3 exchanges"));

    assert_eq!(
        messages(&ollama.chats()[3]),
        [
            user("two"),
            assistant(REPLY),
            user("three"),
            assistant(REPLY),
            user("four")
        ]
    );
}

#[test]
fn test_status_shows_the_model_and_the_size_of_the_conversation() {
    let ollama = MockOllama::start(REPLY);

    session(&ollama.url, "one\n.status\n")
        .assert()
        .success()
        .stdout(
            predicate::str::contains(format!("mock-model at ollama ({}) (reachable)", ollama.url))
                .and(predicate::str::contains("exchanges: 1, tokens: 20 of 4096")),
        );
}

#[test]
fn test_status_says_why_there_is_no_memory() {
    let ollama = MockOllama::start(REPLY);

    session(&ollama.url, ".status\n")
        .assert()
        .success()
        .stdout(predicate::str::contains(format!(
            "Memory        off: Neo4j does not answer at {}",
            NO_GRAPH.1
        )));
    session(&ollama.url, ".status\n")
        .env("MIMI_MEMORY", "off")
        .assert()
        .success()
        .stdout(predicate::str::contains(
            "Memory        off (MIMI_MEMORY=off)",
        ));
}

#[test]
fn test_without_the_graph_a_message_is_sent_as_it_is() {
    let ollama = MockOllama::start(REPLY);

    session(&ollama.url, "What is the door code?\n")
        .assert()
        .success()
        .stdout(predicate::str::contains(REPLY));

    let chats = ollama.chats();
    assert_eq!(messages(&chats[0]), [user("What is the door code?")]);
    assert_eq!(ollama.embedded(), Vec::<String>::new());
}

#[test]
fn test_remember_needs_a_text_and_the_graph() {
    let ollama = MockOllama::start(REPLY);

    session(&ollama.url, ".remember\n")
        .assert()
        .code(2)
        .stderr(predicate::str::contains("usage: .remember <TEXT>"));
    // The failure is reported and the session goes on to the next line.
    session(
        &ollama.url,
        ".remember The door code is 5829.\nversion --short\n",
    )
    .assert()
    .success()
    .stdout(predicate::str::starts_with("v"))
    .stderr(predicate::str::contains("memories are kept in Neo4j"));
    session(&ollama.url, ".remember The door code is 5829.\n")
        .assert()
        .code(4);
}

#[test]
fn test_status_says_when_the_model_server_does_not_answer() {
    session(&closed_port_url(), ".status\n")
        .assert()
        .success()
        .stdout(predicate::str::contains("(unreachable: "));
}

#[test]
fn test_a_message_that_fails_is_reported_and_the_session_goes_on() {
    let endpoint = closed_port_url();

    session(&endpoint, "olá\nversion --short\n")
        .assert()
        .success()
        .stdout(predicate::str::starts_with("v"))
        .stderr(predicate::str::contains("E_NETWORK").and(predicate::str::contains(&endpoint)));
}

#[test]
fn test_the_session_ends_with_the_status_of_its_last_line() {
    session(&closed_port_url(), "version --short\nolá\n")
        .assert()
        .code(4);
}

#[test]
fn test_mimi_commands_run_inside_the_session() {
    let ollama = MockOllama::start(REPLY);

    session(
        &ollama.url,
        "config get adapter.default\n.config get log.level\nversion --short\n",
    )
    .assert()
    .success()
    .stdout(
        predicate::str::contains("adapter.default: ollama")
            .and(predicate::str::contains("log.level: "))
            .and(predicate::str::contains(concat!(
                "v",
                env!("CARGO_PKG_VERSION")
            ))),
    );

    assert!(ollama.chats().is_empty(), "commands are not messages");
}

#[test]
fn test_a_mistyped_command_is_refused_and_never_reaches_the_model() {
    let ollama = MockOllama::start(REPLY);

    session(&ollama.url, ".stauts\n")
        .assert()
        .code(2)
        .stdout(predicate::str::is_empty())
        .stderr(predicate::str::contains("unknown command `.stauts`"));

    assert!(ollama.chats().is_empty());
}

#[test]
fn test_a_mimi_command_with_wrong_arguments_shows_its_usage() {
    let ollama = MockOllama::start(REPLY);

    session(&ollama.url, "config get\n")
        .assert()
        .code(2)
        .stderr(predicate::str::contains("Usage: config get"));

    assert!(ollama.chats().is_empty());
}

#[test]
fn test_daemon_and_repl_do_not_start_inside_a_session() {
    for line in ["daemon\n", "repl\n"] {
        session(&closed_port_url(), line)
            .assert()
            .code(2)
            .stderr(predicate::str::contains("a loop of their own"));
    }
}

#[test]
fn test_shell_commands_run_and_their_status_counts() {
    session(&closed_port_url(), "!echo from-the-shell\n!exit 3\n")
        .assert()
        .code(3)
        .stdout(predicate::str::contains("from-the-shell"));
}

#[test]
fn test_a_line_ending_in_a_backslash_continues_on_the_next() {
    let ollama = MockOllama::start(REPLY);

    session(&ollama.url, "first half \\\nsecond half\n")
        .assert()
        .success();

    assert_eq!(
        messages(&ollama.chats()[0]),
        [user("first half second half")]
    );
}

#[test]
fn test_the_startup_script_runs_before_the_typed_lines() {
    let ollama = MockOllama::start(REPLY);
    let home = tempdir().unwrap();
    let script = home.path().join("startup.mimi");
    fs::write(
        &script,
        "# what every session starts with\n\nfrom the script\n",
    )
    .unwrap();

    session(&ollama.url, "typed\n")
        .arg("--startup-script")
        .arg(&script)
        .assert()
        .success();

    let chats = ollama.chats();
    assert_eq!(messages(&chats[0]), [user("from the script")]);
    assert_eq!(
        messages(&chats[1]),
        [user("from the script"), assistant(REPLY), user("typed")]
    );
}

#[test]
fn test_a_startup_script_that_cannot_be_read_stops_the_session() {
    session(&closed_port_url(), "never run\n")
        .args(["--startup-script", "/no/such/startup.mimi"])
        .assert()
        .code(64)
        .stderr(predicate::str::contains("/no/such/startup.mimi"));
}

#[test]
fn test_structured_output_prints_one_document_per_answer() {
    let ollama = MockOllama::start(REPLY);

    let output = session(&ollama.url, "olá\n")
        .args(["--output", "json"])
        .assert()
        .success()
        .get_output()
        .stdout
        .clone();

    let document: serde_json::Value =
        serde_json::from_slice(&output).expect("stdout should be one JSON document");
    assert_eq!(document["content"], REPLY);
    assert_eq!(ollama.chats()[0]["stream"], false);
}

#[test]
fn test_help_lists_the_session_commands_and_the_mimi_commands() {
    session(&closed_port_url(), ".help\n")
        .assert()
        .success()
        .stdout(
            predicate::str::contains(".reset")
                .and(predicate::str::contains("!<COMMAND>"))
                .and(predicate::str::contains("exec, query, config, debug")),
        );
}

#[test]
fn test_help_of_a_mimi_command_is_its_usage() {
    session(&closed_port_url(), ".help query\n")
        .assert()
        .success()
        .stdout(predicate::str::contains("Usage: query"));
}

#[test]
fn test_exit_and_quit_leave_at_once() {
    for leave in [".exit", ".quit"] {
        let ollama = MockOllama::start(REPLY);

        session(&ollama.url, &format!("{leave}\nnever sent\n"))
            .assert()
            .success()
            .stdout(predicate::str::is_empty());

        assert!(ollama.chats().is_empty(), "{leave} should end the session");
    }
}

#[test]
fn test_history_lists_the_lines_typed() {
    let ollama = MockOllama::start(REPLY);

    session(&ollama.url, "one\n.history\n")
        .assert()
        .success()
        .stdout(predicate::str::contains("   1  one\n   2  .history\n"));
}

#[test]
fn test_piped_output_gets_no_prompt_banner_or_screen_codes() {
    session(&closed_port_url(), ".clear\n")
        .assert()
        .success()
        .stdout(predicate::str::is_empty())
        .stderr(predicate::str::is_empty());
}

#[test]
fn test_the_documented_flags_are_accepted() {
    let home = tempdir().unwrap();
    let history = home.path().join("history");
    let cases: [&[&str]; 5] = [
        &["--max-history", "500"],
        &["--no-history"],
        &["--history-file", history.to_str().unwrap()],
        &["--completion"],
        &["--no-completion"],
    ];

    for flags in cases {
        session(&closed_port_url(), ".exit\n")
            .args(flags)
            .assert()
            .success();
    }
    assert!(
        !history.exists(),
        "piped lines are not written to the history"
    );
}

#[test]
fn test_completion_cannot_be_both_on_and_off() {
    session(&closed_port_url(), ".exit\n")
        .args(["--completion", "--no-completion"])
        .assert()
        .failure()
        .stderr(predicate::str::contains("cannot be used with"));
}

/// Ctrl-C, sent the way a terminal sends it: as SIGINT.
#[cfg(unix)]
mod interrupted {
    use super::*;
    use std::io::Write;
    use std::process::{Command as Process, Output, Stdio};
    use std::time::{Duration, Instant};

    /// Starts a session whose answer never ends, interrupts it once the question has
    /// reached the model, then types `afterwards`.
    fn interrupt_an_answer_then(afterwards: &str) -> Output {
        let ollama = MockOllama::stalled("Once ");
        let mut child = Process::new(assert_cmd::cargo::cargo_bin("mimi"))
            .arg("repl")
            .envs(model_at(&ollama.url))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("mimi starts");
        let mut stdin = child.stdin.take().expect("stdin is piped");
        stdin.write_all(b"tell me a story\n").unwrap();

        let asked = Instant::now();
        while ollama.chats().is_empty() {
            assert!(
                asked.elapsed() < Duration::from_secs(20),
                "the question never left"
            );
            std::thread::sleep(Duration::from_millis(20));
        }

        let interrupt = Process::new("kill")
            .args(["-INT", &child.id().to_string()])
            .status()
            .expect("kill should be runnable");
        assert!(interrupt.success());

        stdin.write_all(afterwards.as_bytes()).unwrap();
        drop(stdin);

        // A session that ignored the interrupt would wait for the answer forever.
        let interrupted = Instant::now();
        while child.try_wait().expect("mimi can be waited for").is_none() {
            if interrupted.elapsed() > Duration::from_secs(20) {
                child.kill().expect("mimi can be stopped");
                panic!("the session was still waiting for the answer 20 s after Ctrl-C");
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        child.wait_with_output().expect("mimi ends")
    }

    #[test]
    fn test_ctrl_c_stops_the_answer_and_not_the_session() {
        let output = interrupt_an_answer_then(".status\n");

        let stdout = String::from_utf8_lossy(&output.stdout);
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(stderr.contains("(interrupted)"), "stderr: {stderr}");
        assert!(
            stdout.contains("exchanges: 0"),
            "an interrupted answer is not remembered, and the session still runs: {stdout}"
        );
        assert_eq!(output.status.code(), Some(0));
    }

    #[test]
    fn test_an_interrupted_line_ends_with_status_130() {
        let output = interrupt_an_answer_then(".exit\n");

        assert_eq!(output.status.code(), Some(130));
    }
}
