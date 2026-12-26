//! A local stand-in for the mimi-gateway Mindustry mod's TCP socket: streams one
//! state JSON line repeatedly, like the real mod does, records what a client sends
//! back (its `MSG;...` and query lines), and can answer `GET_BUILD_CANDIDATES` with a
//! scripted reply, the way a query command gets one JSON line mixed in with the state.

#![allow(dead_code)]

use std::io::{BufRead, BufReader, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

pub struct MockMindustry {
    pub port: u16,
    received: Arc<Mutex<Vec<String>>>,
}

impl MockMindustry {
    /// Streams `state` (one JSON line, repeated every 50ms) to whoever connects.
    /// `GET_BUILD_CANDIDATES` answers with an empty list, fast -- `state` itself
    /// asks for one live build spot on every call now, best-effort; without some
    /// answer here every `state` call would wait out a full read timeout for
    /// nothing. Use [`with_candidates`](Self::with_candidates) for a scripted,
    /// non-empty reply.
    pub fn start(state: &serde_json::Value) -> Self {
        Self::with_candidates(
            state,
            Some(serde_json::json!({"cmd": "GET_BUILD_CANDIDATES", "data": []})),
        )
    }

    /// Like [`start`](Self::start), and answers any line starting with
    /// `GET_BUILD_CANDIDATES;` with `reply`, verbatim.
    pub fn with_candidates(state: &serde_json::Value, reply: Option<serde_json::Value>) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind a free local port");
        let port = listener.local_addr().expect("local address").port();
        let received = Arc::new(Mutex::new(Vec::new()));
        let seen = Arc::clone(&received);
        let line = format!("{state}\n");

        thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                let seen = Arc::clone(&seen);
                let line = line.clone();
                let reply = reply.clone();
                thread::spawn(move || serve(stream, &line, reply, &seen));
            }
        });

        Self { port, received }
    }

    /// Every line (without the newline) a client sent so far.
    pub fn received(&self) -> Vec<String> {
        self.received.lock().expect("mutex poisoned").clone()
    }
}

/// A port nothing listens on: bound then released, like `mock_ollama::closed_port_url`.
pub fn closed_port() -> u16 {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind a free local port");
    listener.local_addr().expect("local address").port()
}

fn serve(
    stream: TcpStream,
    line: &str,
    reply: Option<serde_json::Value>,
    seen: &Arc<Mutex<Vec<String>>>,
) {
    let mut writer = stream.try_clone().expect("clone the stream for writing");
    let line = line.to_string();
    let streaming = thread::spawn(move || loop {
        if writer.write_all(line.as_bytes()).is_err() {
            return;
        }
        thread::sleep(Duration::from_millis(50));
    });

    let mut replier = stream.try_clone().expect("clone the stream for replying");
    for received in BufReader::new(stream).lines().map_while(Result::ok) {
        if let Some(reply) = &reply {
            if received.starts_with("GET_BUILD_CANDIDATES;") {
                let _ = writer_write(&mut replier, &reply.to_string());
            }
        }
        seen.lock().expect("mutex poisoned").push(received);
    }
    let _ = streaming.join();
}

fn writer_write(stream: &mut TcpStream, line: &str) -> std::io::Result<()> {
    stream.write_all(line.as_bytes())?;
    stream.write_all(b"\n")
}
