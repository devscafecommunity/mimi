//! A local stand-in for the Ollama HTTP API, so the CLI's whole path to a model runs
//! without a model, a GPU or the network.

// Shared by several test binaries, and each uses its own part of it.
#![allow(dead_code)]

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::{Arc, Mutex};
use std::thread;

use serde_json::{json, Value};

/// Tokens the stand-in counts per message it is sent, and for each of its answers.
/// A request with a longer history costs more, as on a real server.
pub const TOKENS_PER_MESSAGE: u64 = 10;

pub struct MockOllama {
    pub url: String,
    requests: Arc<Mutex<Vec<String>>>,
    headers: Arc<Mutex<Vec<String>>>,
}

/// How `/api/chat` is answered.
#[derive(Clone)]
enum Chat {
    /// With this text: whole, or one word per line when a stream is asked for.
    Reply(String),
    /// With an HTTP error.
    Failure {
        status: &'static str,
        message: String,
    },
    /// With this first piece of a streamed answer, and then nothing until the client
    /// hangs up.
    Stalled(String),
}

impl MockOllama {
    /// Answers every `/api/chat` call with `reply`.
    pub fn start(reply: &str) -> Self {
        Self::serve(Chat::Reply(reply.to_string()))
    }

    /// Answers every `/api/chat` call with an HTTP error carrying `message`.
    pub fn failing(status: &'static str, message: &str) -> Self {
        Self::serve(Chat::Failure {
            status,
            message: message.to_string(),
        })
    }

    /// Starts every streamed answer with `first_piece` and never finishes it.
    pub fn stalled(first_piece: &str) -> Self {
        Self::serve(Chat::Stalled(first_piece.to_string()))
    }

    fn serve(chat: Chat) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind a free local port");
        let url = format!("http://{}", listener.local_addr().expect("local address"));
        let requests = Arc::new(Mutex::new(Vec::new()));

        let headers = Arc::new(Mutex::new(Vec::new()));

        let seen = Seen {
            requests: Arc::clone(&requests),
            headers: Arc::clone(&headers),
        };
        thread::spawn(move || {
            for connection in listener.incoming().flatten() {
                // A client that hangs up early shows up as a failed assertion in the test.
                let _ = answer(connection, &chat, &seen);
            }
        });

        Self {
            url,
            requests,
            headers,
        }
    }

    /// Every header line of every request received so far, in lower case.
    pub fn headers(&self) -> Vec<String> {
        self.headers.lock().unwrap().clone()
    }

    /// Every request received so far, as `"<request line>\n<body>"`.
    pub fn requests(&self) -> Vec<String> {
        self.requests.lock().unwrap().clone()
    }

    /// Every text the stand-in was asked to embed so far, in order.
    pub fn embedded(&self) -> Vec<String> {
        self.requests()
            .iter()
            .filter(|request| request.starts_with("POST /api/embed"))
            .filter_map(|request| request.split_once('\n'))
            .map(|(_, body)| serde_json::from_str::<Value>(body).expect("embed body is JSON"))
            .flat_map(|body| body["input"].as_array().cloned().unwrap_or_default())
            .filter_map(|input| input.as_str().map(str::to_string))
            .collect()
    }

    /// The JSON bodies of the `/api/chat` calls received so far.
    pub fn chats(&self) -> Vec<Value> {
        self.requests()
            .iter()
            .filter(|request| request.starts_with("POST /api/chat"))
            .filter_map(|request| request.split_once('\n'))
            .map(|(_, body)| serde_json::from_str(body).expect("chat body is JSON"))
            .collect()
    }
}

/// What the stand-in notes down about the requests it receives.
struct Seen {
    requests: Arc<Mutex<Vec<String>>>,
    headers: Arc<Mutex<Vec<String>>>,
}

/// Points the binary at a graph database that is not there, whatever runs on this
/// machine: a test without Neo4j must not find one.
pub const NO_GRAPH: (&str, &str) = ("NEO4J_URI", "bolt://127.0.0.1:1");

/// Size of the stand-in's embedding vectors.
pub const EMBEDDING_DIMENSIONS: usize = 512;
/// The largest prime below the size of the vector.
const BUCKETS: u64 = 509;

/// The stand-in's embedding of a text: its words counted into buckets, so two texts
/// that share words are close and the same text always gets the same vector.
pub fn word_vector(text: &str) -> Vec<f32> {
    let mut vector = vec![0.0; EMBEDDING_DIMENSIONS];
    let lowered = text.to_lowercase();
    let words = lowered
        .split(|letter: char| !letter.is_alphanumeric())
        .filter(|word| word.chars().count() > 2);
    for word in words {
        let hash = word.bytes().fold(0xcbf2_9ce4_8422_2325_u64, |hash, byte| {
            (hash ^ u64::from(byte)).wrapping_mul(0x0000_0100_0000_01b3)
        });
        // The low bits of this hash repeat between short words ("door" and "dog"): the
        // high bits are folded in and the bucket is taken modulo a prime.
        let mixed = hash ^ (hash >> 29);
        vector[(mixed % BUCKETS) as usize] += 1.0;
    }
    vector
}

/// The answer to an `/api/embed` request: one vector per input, in order.
fn embeddings(request: &str) -> Value {
    let request: Value = serde_json::from_str(request).unwrap_or_default();
    let vectors: Vec<Vec<f32>> = request["input"]
        .as_array()
        .map(|inputs| {
            inputs
                .iter()
                .map(|input| word_vector(input.as_str().unwrap_or_default()))
                .collect()
        })
        .unwrap_or_default();
    json!({ "embeddings": vectors })
}

/// A local address nothing listens on: reserved by binding it, then released.
pub fn closed_port_url() -> String {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind a free local port");
    format!("http://{}", listener.local_addr().expect("local address"))
}

/// The `(role, content)` pairs of a chat request body.
pub fn messages(chat: &Value) -> Vec<(String, String)> {
    chat["messages"]
        .as_array()
        .expect("a chat has messages")
        .iter()
        .map(|message| {
            (
                message["role"].as_str().unwrap_or_default().to_string(),
                message["content"].as_str().unwrap_or_default().to_string(),
            )
        })
        .collect()
}

/// Reads one HTTP request, records it and replies.
fn answer(mut connection: TcpStream, chat: &Chat, seen: &Seen) -> std::io::Result<()> {
    let mut reader = BufReader::new(connection.try_clone()?);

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
    let body = String::from_utf8_lossy(&body).to_string();
    seen.requests
        .lock()
        .unwrap()
        .push(format!("{request_line}\n{body}"));
    seen.headers
        .lock()
        .unwrap()
        .extend(head.iter().skip(1).map(|line| line.to_ascii_lowercase()));

    let is_chat = request_line.contains("/api/chat");
    let is_embed = request_line.contains("/api/embed");
    match (is_chat, is_embed) {
        (true, _) => chat.respond(&mut connection, &mut reader, &body),
        (_, true) => send(&mut connection, "200 OK", &embeddings(&body).to_string()),
        _ => send(&mut connection, "200 OK", r#"{"models":[]}"#),
    }
}

impl Chat {
    fn respond(
        &self,
        connection: &mut TcpStream,
        hung_up: &mut impl Read,
        request: &str,
    ) -> std::io::Result<()> {
        let request: Value = serde_json::from_str(request).unwrap_or_default();
        let wants_stream = request["stream"] == json!(true);
        let sent = request["messages"].as_array().map_or(0, Vec::len) as u64;
        let usage = json!({
            "done": true,
            "prompt_eval_count": sent * TOKENS_PER_MESSAGE,
            "eval_count": TOKENS_PER_MESSAGE,
        });

        match (self, wants_stream) {
            (Chat::Failure { status, message }, _) => {
                send(connection, status, &json!({ "error": message }).to_string())
            },
            (Chat::Reply(reply), false) => {
                let mut whole = usage;
                whole["model"] = json!("mock-model");
                whole["message"] = json!({ "role": "assistant", "content": reply });
                send(connection, "200 OK", &whole.to_string())
            },
            (Chat::Reply(reply), true) => {
                let lines: String = reply
                    .split_inclusive(' ')
                    .map(piece)
                    .chain([usage.to_string() + "\n"])
                    .collect();
                send(connection, "200 OK", &lines)
            },
            (Chat::Stalled(first), _) => {
                // No length: the body runs until the connection closes, and it never does
                // from this side.
                write!(
                    connection,
                    "HTTP/1.1 200 OK\r\nContent-Type: application/x-ndjson\r\n\
                     Connection: close\r\n\r\n{}",
                    piece(first)
                )?;
                connection.flush()?;
                let _ = hung_up.read(&mut [0]);
                Ok(())
            },
        }
    }
}

/// One line of a streamed answer.
fn piece(text: &str) -> String {
    json!({ "message": { "role": "assistant", "content": text }, "done": false }).to_string() + "\n"
}

fn send(connection: &mut TcpStream, status: &str, payload: &str) -> std::io::Result<()> {
    write!(
        connection,
        "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\
         Connection: close\r\n\r\n{payload}",
        payload.len()
    )
}
