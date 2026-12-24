//! A module that does very little, to show what a module is and to test MiMi against.
//!
//! It reads one JSON-RPC message per line and answers on standard output. With
//! `--legacy` it speaks as servers did before protocol 2026-07-28: nothing is answered
//! until an `initialize` handshake.

use std::io::{BufRead, Write};

use serde_json::{json, Value};

const MODERN: &str = "2026-07-28";
const LEGACY: &str = "2025-11-25";
const METHOD_NOT_FOUND: i64 = -32601;
const INVALID_PARAMS: i64 = -32602;

type Answer = Result<Value, (i64, String)>;

fn tools() -> Value {
    json!([
        {
            "name": "echo",
            "description": "Says the text back.",
            "inputSchema": {
                "type": "object",
                "properties": { "text": { "type": "string", "description": "What to say back" } },
                "required": ["text"],
            },
        },
        {
            "name": "add",
            "description": "Adds two numbers.",
            "inputSchema": {
                "type": "object",
                "properties": { "a": { "type": "number" }, "b": { "type": "number" } },
                "required": ["a", "b"],
            },
        },
    ])
}

fn text(text: String, is_error: bool) -> Value {
    json!({ "resultType": "complete", "content": [{ "type": "text", "text": text }], "isError": is_error })
}

fn echo(arguments: &Value) -> Value {
    match arguments["text"].as_str() {
        Some(said) => text(said.to_string(), false),
        None => text("echo needs a `text`".to_string(), true),
    }
}

fn add(arguments: &Value) -> Value {
    match (arguments["a"].as_f64(), arguments["b"].as_f64()) {
        (Some(a), Some(b)) => text((a + b).to_string(), false),
        _ => text("add needs the numbers `a` and `b`".to_string(), true),
    }
}

fn call(params: &Value) -> Answer {
    let run: fn(&Value) -> Value = match params["name"].as_str() {
        Some("echo") => echo,
        Some("add") => add,
        other => return Err((INVALID_PARAMS, format!("there is no tool named {other:?}"))),
    };
    Ok(run(&params["arguments"]))
}

fn answer(method: &str, params: &Value, legacy: bool) -> Answer {
    match (method, legacy) {
        ("server/discover", false) => Ok(json!({
            "resultType": "complete",
            "supportedVersions": [MODERN],
            "capabilities": { "tools": {} },
        })),
        ("initialize", true) => Ok(json!({
            "protocolVersion": LEGACY,
            "capabilities": { "tools": {} },
            "serverInfo": { "name": "mimi-example-module", "version": env!("CARGO_PKG_VERSION") },
        })),
        ("tools/list", _) => Ok(json!({ "resultType": "complete", "tools": tools() })),
        ("tools/call", _) => call(params),
        _ => Err((METHOD_NOT_FOUND, format!("unknown method {method}"))),
    }
}

fn main() {
    let legacy = match std::env::args().nth(1).as_deref() {
        None => false,
        Some("--legacy") => true,
        Some(other) => {
            eprintln!("mimi-example-module: unknown argument {other}; the only one is --legacy");
            std::process::exit(2);
        },
    };

    let mut out = std::io::stdout().lock();
    // The loop ends when MiMi closes the input: that is how a module is told to leave.
    for line in std::io::stdin().lock().lines().map_while(Result::ok) {
        let Ok(message) = serde_json::from_str::<Value>(&line) else {
            continue;
        };
        // A message without an id is a notification, and gets no answer.
        let (Some(id), Some(method)) = (message.get("id"), message["method"].as_str()) else {
            continue;
        };
        let reply = match answer(method, &message["params"], legacy) {
            Ok(result) => json!({ "jsonrpc": "2.0", "id": id, "result": result }),
            Err((code, message)) => {
                json!({ "jsonrpc": "2.0", "id": id, "error": { "code": code, "message": message } })
            },
        };
        if writeln!(out, "{reply}").and_then(|()| out.flush()).is_err() {
            return;
        }
    }
}
