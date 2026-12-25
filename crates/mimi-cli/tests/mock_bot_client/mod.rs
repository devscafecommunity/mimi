//! A local stand-in for the bot-client's own control TCP port: answers every line
//! with one scripted reply (or an echo), and records what was sent — enough to test
//! the `move`, `build_live` and `player_status` tools without a real bot-client.

#![allow(dead_code)]

use std::io::{BufRead, BufReader, Write};
use std::net::TcpListener;
use std::sync::{Arc, Mutex};
use std::thread;

pub struct MockBotClient {
    pub port: u16,
    received: Arc<Mutex<Vec<String>>>,
}

impl MockBotClient {
    /// Answers every received line with `reply`, verbatim, on its own line.
    pub fn start(reply: &str) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind a free local port");
        let port = listener.local_addr().expect("local address").port();
        let received = Arc::new(Mutex::new(Vec::new()));
        let seen = Arc::clone(&received);
        let reply = reply.to_string();

        thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                let seen = Arc::clone(&seen);
                let reply = reply.clone();
                thread::spawn(move || {
                    let mut writer = stream.try_clone().expect("clone the stream for writing");
                    for line in BufReader::new(stream).lines().map_while(Result::ok) {
                        seen.lock().expect("mutex poisoned").push(line);
                        if writer.write_all(reply.as_bytes()).is_err() {
                            return;
                        }
                        let _ = writer.write_all(b"\n");
                    }
                });
            }
        });

        Self { port, received }
    }

    /// Every line (without the newline) a client sent so far.
    pub fn received(&self) -> Vec<String> {
        self.received.lock().expect("mutex poisoned").clone()
    }
}
