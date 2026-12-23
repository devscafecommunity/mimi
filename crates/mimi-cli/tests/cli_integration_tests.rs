use assert_cmd::Command;
use predicates::prelude::*;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::{Arc, Mutex};
use std::thread;

/// A local stand-in for the Ollama HTTP API, so the CLI's whole query path runs without a
/// model, a GPU or the network.
struct MockOllama {
    url: String,
    requests: Arc<Mutex<Vec<String>>>,
}

impl MockOllama {
    /// Answers every `/api/chat` call with `reply`.
    fn start(reply: &str) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind a free local port");
        let url = format!("http://{}", listener.local_addr().expect("local address"));
        let requests = Arc::new(Mutex::new(Vec::new()));
        let chat = serde_json::json!({
            "model": "mock-model",
            "message": { "role": "assistant", "content": reply },
            "done": true,
            "prompt_eval_count": 3,
            "eval_count": 4,
        })
        .to_string();

        let seen = Arc::clone(&requests);
        thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                // A client that hangs up early shows up as a failed assertion in the test.
                let _ = answer(stream, &chat, &seen);
            }
        });

        Self { url, requests }
    }

    /// Every request received so far, as `"<request line>\n<body>"`.
    fn requests(&self) -> Vec<String> {
        self.requests.lock().unwrap().clone()
    }
}

/// Reads one HTTP request, records it and replies with JSON.
fn answer(mut stream: TcpStream, chat: &str, seen: &Mutex<Vec<String>>) -> std::io::Result<()> {
    let mut reader = BufReader::new(stream.try_clone()?);

    let head: Vec<String> = reader
        .by_ref()
        .lines()
        .map_while(Result::ok)
        .take_while(|line| !line.is_empty())
        .collect();
    let request_line = head.first().cloned().unwrap_or_default();
    let content_length = head
        .iter()
        .filter_map(|line| line.split_once(':'))
        .find(|(name, _)| name.eq_ignore_ascii_case("content-length"))
        .and_then(|(_, value)| value.trim().parse().ok())
        .unwrap_or(0);

    let mut body = vec![0; content_length];
    reader.read_exact(&mut body)?;
    seen.lock().unwrap().push(format!(
        "{request_line}\n{}",
        String::from_utf8_lossy(&body)
    ));

    let payload = if request_line.contains("/api/chat") {
        chat
    } else {
        r#"{"models":[]}"#
    };
    write!(
        stream,
        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\
         Connection: close\r\n\r\n{payload}",
        payload.len()
    )
}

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
