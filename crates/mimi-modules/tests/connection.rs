//! A connection against peers that are scripted in memory: what MiMi writes, and what
//! it makes of what a module answers.

use std::time::Duration;

use mimi_modules::{Connection, Era, ModuleError};
use serde_json::{json, Value};
use tokio::io::{
    duplex, split, AsyncBufReadExt, AsyncWriteExt, BufReader, DuplexStream, ReadHalf, WriteHalf,
};

const SOON: Duration = Duration::from_millis(300);
const PATIENT: Duration = Duration::from_secs(5);

type Mimi = Connection<BufReader<ReadHalf<DuplexStream>>, WriteHalf<DuplexStream>>;

/// The module's side of the stream: reads what MiMi writes and answers as scripted.
struct Peer {
    lines: tokio::io::Lines<BufReader<ReadHalf<DuplexStream>>>,
    out: WriteHalf<DuplexStream>,
}

impl Peer {
    /// The next message MiMi wrote. A test fails, and does not hang, when none comes.
    async fn heard(&mut self) -> Value {
        let line = tokio::time::timeout(PATIENT, self.lines.next_line())
            .await
            .expect("MiMi wrote nothing more");
        let line = line.unwrap().expect("MiMi closed the stream");
        serde_json::from_str(&line).unwrap()
    }

    async fn say(&mut self, message: Value) {
        self.write(&message.to_string()).await;
    }

    async fn write(&mut self, line: &str) {
        self.out
            .write_all(format!("{line}\n").as_bytes())
            .await
            .unwrap();
    }

    async fn answer(&mut self, request: &Value, result: Value) {
        self.say(json!({ "jsonrpc": "2.0", "id": request["id"], "result": result }))
            .await;
    }

    async fn refuse(&mut self, request: &Value, code: i64, message: &str) {
        let error = json!({ "code": code, "message": message });
        self.say(json!({ "jsonrpc": "2.0", "id": request["id"], "error": error }))
            .await;
    }

    /// Answers the first request as a module of the modern era.
    async fn discovered(&mut self) -> Value {
        let request = self.heard().await;
        assert_eq!(request["method"], "server/discover");
        self.answer(
            &request,
            json!({ "supportedVersions": ["2026-07-28"], "capabilities": {} }),
        )
        .await;
        request
    }
}

fn pair() -> (Mimi, Peer) {
    let (ours, theirs) = duplex(64 * 1024);
    let (from, to) = split(ours);
    let (their_from, their_to) = split(theirs);
    let peer = Peer {
        lines: BufReader::new(their_from).lines(),
        out: their_to,
    };
    (Connection::new("scripted", BufReader::new(from), to), peer)
}

fn text(text: &str) -> Value {
    json!({ "content": [{ "type": "text", "text": text }] })
}

#[tokio::test]
async fn a_modern_module_is_asked_with_the_version_in_every_request() {
    let (mimi, mut peer) = pair();
    let module = tokio::spawn(async move {
        let discover = peer.discovered().await;
        let list = peer.heard().await;
        peer.answer(
            &list,
            json!({ "tools": [{ "name": "echo", "inputSchema": { "type": "object" } }] }),
        )
        .await;
        let call = peer.heard().await;
        peer.answer(&call, text("olá")).await;
        (discover, list, call)
    });

    let mut mimi = mimi.open(Era::Auto, PATIENT).await.unwrap();
    let tools = mimi.tools(PATIENT).await.unwrap();
    let outcome = mimi
        .call("echo", json!({ "text": "olá" }), PATIENT)
        .await
        .unwrap();
    let (discover, list, call) = module.await.unwrap();

    assert_eq!(tools[0].name, "echo");
    assert_eq!(outcome.text, "olá");
    for request in [&discover, &list, &call] {
        let meta = &request["params"]["_meta"];
        assert_eq!(
            meta["io.modelcontextprotocol/protocolVersion"], "2026-07-28",
            "{request}"
        );
        assert_eq!(
            meta["io.modelcontextprotocol/clientInfo"]["name"], "mimi",
            "{request}"
        );
    }
    assert_eq!(list["method"], "tools/list");
    assert_eq!(call["method"], "tools/call");
    assert_eq!(call["params"]["name"], "echo");
    assert_eq!(call["params"]["arguments"], json!({ "text": "olá" }));
    let ids = [&discover["id"], &list["id"], &call["id"]];
    assert!(
        ids[0] != ids[1] && ids[1] != ids[2],
        "each request has its own id: {ids:?}"
    );
}

#[tokio::test]
async fn a_legacy_module_gets_the_handshake_after_it_refuses_the_first_request() {
    let (mimi, mut peer) = pair();
    let module = tokio::spawn(async move {
        let discover = peer.heard().await;
        peer.refuse(&discover, -32601, "Method not found").await;
        let initialize = peer.heard().await;
        peer.answer(
            &initialize,
            json!({ "protocolVersion": "2025-06-18", "capabilities": {} }),
        )
        .await;
        let initialized = peer.heard().await;
        let list = peer.heard().await;
        peer.answer(&list, json!({ "tools": [] })).await;
        (initialize, initialized, list)
    });

    let mut mimi = mimi.open(Era::Auto, PATIENT).await.unwrap();
    let tools = mimi.tools(PATIENT).await.unwrap();
    let (initialize, initialized, list) = module.await.unwrap();

    assert!(tools.is_empty());
    assert_eq!(initialize["method"], "initialize");
    assert_eq!(initialize["params"]["protocolVersion"], "2025-11-25");
    assert_eq!(initialize["params"]["clientInfo"]["name"], "mimi");
    assert_eq!(initialized["method"], "notifications/initialized");
    assert!(initialized.get("id").is_none(), "a notification has no id");
    assert!(
        list["params"].get("_meta").is_none(),
        "the version was agreed in the handshake: {list}"
    );
}

#[tokio::test]
async fn a_module_that_ignores_the_first_request_gets_the_handshake_too() {
    let (mimi, mut peer) = pair();
    let module = tokio::spawn(async move {
        let _ignored = peer.heard().await;
        let initialize = peer.heard().await;
        peer.answer(&initialize, json!({ "protocolVersion": "2024-11-05" }))
            .await;
        peer.heard().await["method"].clone()
    });

    mimi.open(Era::Auto, SOON).await.unwrap();

    assert_eq!(module.await.unwrap(), "notifications/initialized");
}

#[tokio::test]
async fn a_manifest_that_names_the_era_skips_the_question() {
    let (mimi, mut peer) = pair();
    let module = tokio::spawn(async move {
        let first = peer.heard().await;
        peer.answer(&first, json!({ "protocolVersion": "2025-11-25" }))
            .await;
        peer.heard().await;
        first["method"].clone()
    });
    mimi.open(Era::Legacy, PATIENT).await.unwrap();
    assert_eq!(module.await.unwrap(), "initialize");

    let (mimi, mut peer) = pair();
    let mut mimi = mimi.open(Era::Modern, PATIENT).await.unwrap();
    let module = tokio::spawn(async move {
        let first = peer.heard().await;
        peer.answer(&first, json!({ "tools": [] })).await;
        first["method"].clone()
    });
    mimi.tools(PATIENT).await.unwrap();
    assert_eq!(module.await.unwrap(), "tools/list");
}

#[tokio::test]
async fn a_module_of_versions_mimi_does_not_speak_is_refused_with_them() {
    let (mimi, mut peer) = pair();
    tokio::spawn(async move {
        let discover = peer.heard().await;
        peer.answer(&discover, json!({ "supportedVersions": ["2031-01-01"] }))
            .await;
        peer.heard().await
    });
    let error = mimi.open(Era::Auto, PATIENT).await.err().unwrap();
    assert!(
        matches!(&error, ModuleError::Version { offered, .. } if offered == "2031-01-01"),
        "{error}"
    );
    assert!(
        error.to_string().contains("MiMi speaks 2026-07-28"),
        "{error}"
    );

    let (mimi, mut peer) = pair();
    tokio::spawn(async move {
        let initialize = peer.heard().await;
        peer.answer(&initialize, json!({ "protocolVersion": "2023-02-02" }))
            .await;
        peer.heard().await
    });
    let error = mimi.open(Era::Legacy, PATIENT).await.err().unwrap();
    assert!(
        matches!(&error, ModuleError::Version { offered, .. } if offered == "2023-02-02"),
        "{error}"
    );
}

#[tokio::test]
async fn tools_are_read_page_by_page() {
    let (mimi, mut peer) = pair();
    let module = tokio::spawn(async move {
        peer.discovered().await;
        let first = peer.heard().await;
        peer.answer(
            &first,
            json!({ "tools": [{ "name": "a" }], "nextCursor": "p2" }),
        )
        .await;
        let second = peer.heard().await;
        peer.answer(&second, json!({ "tools": [{ "name": "b" }] }))
            .await;
        (first, second)
    });

    let mut mimi = mimi.open(Era::Auto, PATIENT).await.unwrap();
    let tools = mimi.tools(PATIENT).await.unwrap();
    let (first, second) = module.await.unwrap();

    let names: Vec<&str> = tools.iter().map(|tool| tool.name.as_str()).collect();
    assert_eq!(names, ["a", "b"]);
    assert!(first["params"].get("cursor").is_none());
    assert_eq!(second["params"]["cursor"], "p2");
}

#[tokio::test]
async fn a_list_of_tools_that_never_ends_is_given_up_on() {
    let (mimi, mut peer) = pair();
    tokio::spawn(async move {
        peer.discovered().await;
        loop {
            let request = peer.heard().await;
            peer.answer(
                &request,
                json!({ "tools": [{ "name": "again" }], "nextCursor": "more" }),
            )
            .await;
        }
    });

    let mut mimi = mimi.open(Era::Auto, PATIENT).await.unwrap();
    let error = mimi.tools(PATIENT).await.unwrap_err();

    assert!(error.to_string().contains("does not end"), "{error}");
}

#[tokio::test]
async fn what_the_module_says_in_between_is_passed_over() {
    let (mimi, mut peer) = pair();
    tokio::spawn(async move {
        peer.discovered().await;
        let call = peer.heard().await;
        peer.say(json!({ "jsonrpc": "2.0", "method": "notifications/progress", "params": { "progress": 1 } }))
            .await;
        peer.write("").await;
        // The answer to a request MiMi gave up on earlier.
        peer.say(json!({ "jsonrpc": "2.0", "id": 0, "result": text("stale") }))
            .await;
        peer.answer(&call, text("fresh")).await;
        peer.heard().await
    });

    let mut mimi = mimi.open(Era::Auto, PATIENT).await.unwrap();
    let outcome = mimi.call("slow", json!({}), PATIENT).await.unwrap();

    assert_eq!(outcome.text, "fresh");
}

#[tokio::test]
async fn a_legacy_module_that_asks_something_is_told_no_and_still_answered() {
    let (mimi, mut peer) = pair();
    let module = tokio::spawn(async move {
        let initialize = peer.heard().await;
        peer.answer(&initialize, json!({ "protocolVersion": "2025-11-25" }))
            .await;
        peer.heard().await;
        let call = peer.heard().await;
        peer.say(json!({ "jsonrpc": "2.0", "id": "q1", "method": "roots/list" }))
            .await;
        let refusal = peer.heard().await;
        peer.answer(&call, text("done")).await;
        refusal
    });

    let mut mimi = mimi.open(Era::Legacy, PATIENT).await.unwrap();
    let outcome = mimi.call("needs-roots", json!({}), PATIENT).await.unwrap();
    let refusal = module.await.unwrap();

    assert_eq!(outcome.text, "done");
    assert_eq!(refusal["id"], "q1");
    assert_eq!(refusal["error"]["code"], -32601);
}

#[tokio::test]
async fn a_tool_that_fails_is_an_outcome_and_a_refused_call_is_an_error() {
    let (mimi, mut peer) = pair();
    tokio::spawn(async move {
        peer.discovered().await;
        let failing = peer.heard().await;
        peer.answer(
            &failing,
            json!({ "content": [{ "type": "text", "text": "no ore there" }], "isError": true }),
        )
        .await;
        let unknown = peer.heard().await;
        peer.refuse(&unknown, -32602, "Unknown tool: dig").await;
        peer.heard().await
    });
    let mut mimi = mimi.open(Era::Auto, PATIENT).await.unwrap();

    let failed = mimi.call("mine", json!({}), PATIENT).await.unwrap();
    let refused = mimi.call("dig", json!({}), PATIENT).await.unwrap_err();

    assert!(failed.is_error);
    assert_eq!(failed.text, "no ore there");
    assert!(
        matches!(&refused, ModuleError::Refused { method, code: -32602, message, .. }
            if method == "tools/call" && message == "Unknown tool: dig"),
        "{refused}"
    );
}

#[tokio::test]
async fn a_call_that_takes_too_long_is_given_up_on_and_cancelled() {
    let (mimi, mut peer) = pair();
    let module = tokio::spawn(async move {
        peer.discovered().await;
        let call = peer.heard().await;
        let cancelled = peer.heard().await;
        (call, cancelled)
    });
    let mut mimi = mimi.open(Era::Auto, PATIENT).await.unwrap();

    let error = mimi.call("sleep", json!({}), SOON).await.unwrap_err();
    let (call, cancelled) = module.await.unwrap();

    assert!(
        matches!(&error, ModuleError::Timeout { what, .. } if what == "tools/call"),
        "{error}"
    );
    assert_eq!(cancelled["method"], "notifications/cancelled");
    assert_eq!(cancelled["params"]["requestId"], call["id"]);
}

#[tokio::test]
async fn a_module_that_writes_something_else_on_its_output_is_named_for_it() {
    let (mimi, mut peer) = pair();
    tokio::spawn(async move {
        peer.discovered().await;
        peer.heard().await;
        peer.write("Loading the world...").await;
        peer.heard().await
    });
    let mut mimi = mimi.open(Era::Auto, PATIENT).await.unwrap();

    let error = mimi.tools(PATIENT).await.unwrap_err();

    assert!(matches!(error, ModuleError::Protocol { .. }), "{error}");
    assert!(error.to_string().contains("not JSON"), "{error}");
}

#[tokio::test]
async fn a_module_that_goes_away_is_said_to_have_stopped() {
    let (mimi, mut peer) = pair();
    tokio::spawn(async move {
        peer.discovered().await;
        peer.heard().await;
    });
    let mut mimi = mimi.open(Era::Auto, PATIENT).await.unwrap();

    let error = mimi.tools(PATIENT).await.unwrap_err();

    assert!(matches!(error, ModuleError::Exited { .. }), "{error}");
    assert_eq!(error.to_string(), "module `scripted` stopped");
}
