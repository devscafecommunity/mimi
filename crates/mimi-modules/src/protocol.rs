//! The messages of the Model Context Protocol that MiMi uses, as plain data.
//!
//! Nothing here reads or writes a stream: these are the shapes of the lines, so they can
//! be tested without a process.

use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};

/// The version in which every request says its own version.
pub const MODERN: &str = "2026-07-28";
/// Versions that start with an `initialize` handshake, newest first.
pub const LEGACY: [&str; 4] = ["2025-11-25", "2025-06-18", "2025-03-26", "2024-11-05"];
/// Every version MiMi can speak, newest first.
pub const KNOWN_VERSIONS: [&str; 5] = [MODERN, LEGACY[0], LEGACY[1], LEGACY[2], LEGACY[3]];

const CLIENT_NAME: &str = "mimi";
const META: &str = "_meta";
const VERSION_KEY: &str = "io.modelcontextprotocol/protocolVersion";
const CLIENT_KEY: &str = "io.modelcontextprotocol/clientInfo";
const CAPABILITIES_KEY: &str = "io.modelcontextprotocol/clientCapabilities";

/// Errors only a server of the modern era answers with.
const UNSUPPORTED_VERSION: i64 = -32022;
const MODERN_ERRORS: [i64; 3] = [-32020, -32021, UNSUPPORTED_VERSION];
pub const METHOD_NOT_FOUND: i64 = -32601;

/// How a module is spoken to, once that is known.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Dialect {
    /// Each request carries the version and who asks.
    Modern,
    /// The version was agreed in a handshake.
    Legacy,
}

fn client_info() -> Value {
    json!({ "name": CLIENT_NAME, "version": env!("CARGO_PKG_VERSION") })
}

/// A request line. In the modern dialect it says its version and who asks.
pub fn request(id: u64, method: &str, params: Value, dialect: Dialect) -> Value {
    let mut params = match params {
        Value::Object(fields) => fields,
        _ => Map::new(),
    };
    if dialect == Dialect::Modern {
        params.insert(
            META.to_string(),
            json!({ VERSION_KEY: MODERN, CLIENT_KEY: client_info(), CAPABILITIES_KEY: {} }),
        );
    }
    json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params })
}

pub fn notification(method: &str, params: Value) -> Value {
    json!({ "jsonrpc": "2.0", "method": method, "params": params })
}

/// The answer to a request the module made of MiMi, which answers none.
pub fn refusal(id: &Value, method: &str) -> Value {
    json!({
        "jsonrpc": "2.0",
        "id": id,
        "error": { "code": METHOD_NOT_FOUND, "message": format!("mimi does not answer {method}") },
    })
}

/// The parameters of the legacy handshake.
pub fn initialize_params() -> Value {
    json!({ "protocolVersion": LEGACY[0], "capabilities": {}, "clientInfo": client_info() })
}

/// An error a module answered a request with.
#[derive(Debug, Clone, PartialEq)]
pub struct Refusal {
    pub code: i64,
    pub message: String,
    pub data: Value,
}

/// One line from a module.
#[derive(Debug, Clone, PartialEq)]
pub enum Incoming {
    /// The answer to the request with this id.
    Answer(u64, Result<Value, Refusal>),
    /// Something the module asks of MiMi.
    Request { id: Value, method: String },
    /// Something the module tells, expecting no answer.
    Notification,
}

/// Reads one line. `Err` says what is wrong with it.
pub fn incoming(line: &str) -> Result<Incoming, String> {
    let message: Value =
        serde_json::from_str(line).map_err(|error| format!("a line that is not JSON ({error})"))?;
    let fields = message
        .as_object()
        .filter(|fields| fields.get("jsonrpc") == Some(&json!("2.0")))
        .ok_or("a line that is not a JSON-RPC 2.0 message")?;

    let method = fields.get("method").and_then(Value::as_str);
    let id = fields.get("id").filter(|id| !id.is_null());
    match (method, id) {
        (Some(method), Some(id)) => Ok(Incoming::Request {
            id: id.clone(),
            method: method.to_string(),
        }),
        (Some(_), None) => Ok(Incoming::Notification),
        (None, Some(id)) => {
            let id = id
                .as_u64()
                .ok_or("an answer to a request MiMi did not make")?;
            Ok(Incoming::Answer(id, answer(fields)?))
        },
        (None, None) => Err("a message that is neither a request nor an answer".to_string()),
    }
}

fn answer(fields: &Map<String, Value>) -> Result<Result<Value, Refusal>, String> {
    match (fields.get("result"), fields.get("error")) {
        (Some(result), None) => Ok(Ok(result.clone())),
        (None, Some(error)) => Ok(Err(Refusal {
            code: error["code"].as_i64().ok_or("an error without a code")?,
            message: error["message"].as_str().unwrap_or_default().to_string(),
            data: error.get("data").cloned().unwrap_or(Value::Null),
        })),
        _ => Err("an answer needs a result or an error, and not both".to_string()),
    }
}

/// What the first request told about a module.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Era {
    Modern,
    /// Start the handshake.
    Legacy,
    /// The module speaks only these versions, none of which MiMi knows.
    Unknown(Vec<String>),
}

/// Reads the answer to `server/discover`; `None` is a module that did not answer in time.
///
/// A list of versions, or an error only the modern era has, is a modern module. Anything
/// else is a legacy one: they answer a request before the handshake each in its own way,
/// or not at all.
pub fn era_of(reply: Option<&Result<Value, Refusal>>) -> Era {
    let offered = match reply {
        Some(Ok(result)) => result.get("supportedVersions"),
        Some(Err(refusal)) if refusal.code == UNSUPPORTED_VERSION => refusal.data.get("supported"),
        Some(Err(refusal)) if MODERN_ERRORS.contains(&refusal.code) => return Era::Modern,
        _ => None,
    };
    let Some(offered) = offered.and_then(Value::as_array) else {
        return Era::Legacy;
    };

    let offered: Vec<&str> = offered.iter().filter_map(Value::as_str).collect();
    let speaks = |version: &&str| offered.contains(version);
    match (speaks(&MODERN), LEGACY.iter().any(speaks)) {
        (true, _) => Era::Modern,
        (false, true) => Era::Legacy,
        (false, false) => Era::Unknown(offered.iter().map(|version| version.to_string()).collect()),
    }
}

/// The version a legacy module agreed to in the handshake, when MiMi speaks it.
pub fn agreed_version(result: &Value) -> Result<&str, String> {
    let version = result["protocolVersion"].as_str().unwrap_or_default();
    match LEGACY.contains(&version) {
        true => Ok(version),
        false => Err(version.to_string()),
    }
}

/// Something a module can do.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Tool {
    pub name: String,
    #[serde(default)]
    pub description: String,
    /// JSON Schema of the arguments.
    #[serde(rename = "inputSchema", default)]
    pub input_schema: Value,
}

/// One page of `tools/list`: the tools, and where the next page starts.
pub fn tools_page(result: &Value) -> Result<(Vec<Tool>, Option<String>), String> {
    let tools = result
        .get("tools")
        .cloned()
        .ok_or("the list of tools has no `tools`")?;
    let tools: Vec<Tool> =
        serde_json::from_value(tools).map_err(|error| format!("a tool is malformed ({error})"))?;
    let next = result["nextCursor"].as_str().map(str::to_string);
    Ok((tools, next))
}

/// What a tool answered.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ToolOutcome {
    /// The text of the answer. Content that is not text is named, not shown.
    pub text: String,
    /// The tool ran and reports that it failed.
    pub is_error: bool,
    /// The answer as data, when the tool gives one.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub structured: Option<Value>,
}

/// Reads the result of `tools/call`.
pub fn outcome(result: &Value) -> Result<ToolOutcome, String> {
    // A modern module may ask for more input instead of answering; MiMi has none to give.
    if result["resultType"] == json!("input_required") {
        return Err("the tool asks for more input, which MiMi cannot give yet".to_string());
    }
    let content = result["content"]
        .as_array()
        .ok_or("the answer of the tool has no `content`")?;
    let parts: Vec<String> = content
        .iter()
        .map(
            |block| match (block["type"].as_str(), block["text"].as_str()) {
                (Some("text"), Some(text)) => text.to_string(),
                (Some(kind), _) => format!("[{kind}]"),
                (None, _) => "[content]".to_string(),
            },
        )
        .collect();

    Ok(ToolOutcome {
        text: parts.join("\n"),
        is_error: result["isError"] == json!(true),
        structured: result.get("structuredContent").cloned(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn refusal_of(code: i64, data: Value) -> Result<Value, Refusal> {
        Err(Refusal {
            code,
            message: "no".to_string(),
            data,
        })
    }

    #[test]
    fn test_a_modern_request_says_its_version_and_a_legacy_one_does_not() {
        let modern = request(7, "tools/call", json!({"name": "echo"}), Dialect::Modern);
        let legacy = request(7, "tools/call", json!({"name": "echo"}), Dialect::Legacy);

        assert_eq!(modern["jsonrpc"], "2.0");
        assert_eq!(modern["id"], 7);
        assert_eq!(modern["params"]["name"], "echo");
        assert_eq!(modern["params"][META][VERSION_KEY], MODERN);
        assert_eq!(modern["params"][META][CLIENT_KEY]["name"], "mimi");
        assert_eq!(modern["params"][META][CAPABILITIES_KEY], json!({}));
        assert_eq!(legacy["params"], json!({"name": "echo"}));
        // A request without parameters still has an object for them.
        assert_eq!(
            request(1, "tools/list", Value::Null, Dialect::Legacy)["params"],
            json!({})
        );
    }

    #[test]
    fn test_lines_are_told_apart() {
        let answer = incoming(r#"{"jsonrpc":"2.0","id":3,"result":{"tools":[]}}"#).unwrap();
        let refused =
            incoming(r#"{"jsonrpc":"2.0","id":4,"error":{"code":-32601,"message":"what?"}}"#)
                .unwrap();
        let asked = incoming(r#"{"jsonrpc":"2.0","id":"a1","method":"roots/list"}"#).unwrap();
        let told =
            incoming(r#"{"jsonrpc":"2.0","method":"notifications/progress","params":{}}"#).unwrap();

        assert_eq!(answer, Incoming::Answer(3, Ok(json!({"tools": []}))));
        assert_eq!(
            refused,
            Incoming::Answer(
                4,
                Err(Refusal {
                    code: -32601,
                    message: "what?".to_string(),
                    data: Value::Null
                })
            )
        );
        assert_eq!(
            asked,
            Incoming::Request {
                id: json!("a1"),
                method: "roots/list".to_string()
            }
        );
        assert_eq!(told, Incoming::Notification);
    }

    #[test]
    fn test_what_is_not_a_message_is_said() {
        let cases = [
            ("Starting server on stdio...", "not JSON"),
            ("[1, 2]", "not a JSON-RPC"),
            (r#"{"id":1,"result":{}}"#, "not a JSON-RPC"),
            (r#"{"jsonrpc":"2.0"}"#, "neither"),
            (r#"{"jsonrpc":"2.0","id":"x","result":{}}"#, "did not make"),
            (r#"{"jsonrpc":"2.0","id":1}"#, "result or an error"),
            (
                r#"{"jsonrpc":"2.0","id":1,"result":{},"error":{"code":1}}"#,
                "not both",
            ),
            (
                r#"{"jsonrpc":"2.0","id":1,"error":{"message":"x"}}"#,
                "without a code",
            ),
        ];

        for (line, expected) in cases {
            let error = incoming(line).unwrap_err();
            assert!(error.contains(expected), "{line}: {error}");
        }
    }

    #[test]
    fn test_the_first_answer_tells_the_era() {
        let versions = |list: &[&str]| Ok(json!({ "supportedVersions": list, "capabilities": {} }));
        let unsupported = |list: &[&str]| {
            refusal_of(
                UNSUPPORTED_VERSION,
                json!({ "supported": list, "requested": MODERN }),
            )
        };
        let cases = [
            (Some(versions(&[MODERN])), Era::Modern),
            (
                Some(versions(&["2027-01-01", MODERN, "2025-11-25"])),
                Era::Modern,
            ),
            // A server of both eras that has dropped the modern version MiMi knows.
            (Some(versions(&["2027-01-01", "2025-06-18"])), Era::Legacy),
            (
                Some(versions(&["2027-01-01"])),
                Era::Unknown(vec!["2027-01-01".to_string()]),
            ),
            (Some(unsupported(&["2027-01-01", MODERN])), Era::Modern),
            (Some(unsupported(&["2025-03-26"])), Era::Legacy),
            (
                Some(unsupported(&["2030-01-01"])),
                Era::Unknown(vec!["2030-01-01".to_string()]),
            ),
            (Some(refusal_of(-32021, Value::Null)), Era::Modern),
            // Legacy servers answer a request before the handshake each in its own way.
            (Some(refusal_of(-32601, Value::Null)), Era::Legacy),
            (
                Some(refusal_of(-32602, json!("not initialized"))),
                Era::Legacy,
            ),
            (Some(refusal_of(-32000, Value::Null)), Era::Legacy),
            (Some(Ok(json!({}))), Era::Legacy),
            (None, Era::Legacy),
        ];

        for (reply, expected) in cases {
            assert_eq!(era_of(reply.as_ref()), expected, "{reply:?}");
        }
    }

    #[test]
    fn test_the_handshake_agrees_on_a_version_mimi_speaks() {
        assert_eq!(
            agreed_version(&json!({"protocolVersion": "2025-06-18"})),
            Ok("2025-06-18")
        );
        assert_eq!(
            agreed_version(&json!({"protocolVersion": "2024-11-05"})),
            Ok("2024-11-05")
        );
        assert_eq!(
            agreed_version(&json!({"protocolVersion": "2023-01-01"})),
            Err("2023-01-01".to_string())
        );
        // The handshake is not where the modern version is agreed.
        assert_eq!(
            agreed_version(&json!({"protocolVersion": MODERN})),
            Err(MODERN.to_string())
        );
        assert_eq!(agreed_version(&json!({})), Err(String::new()));
    }

    #[test]
    fn test_tools_are_read_with_their_schema_and_the_next_page() {
        let result = json!({
            "tools": [
                { "name": "echo", "description": "Says it back",
                  "inputSchema": { "type": "object", "properties": { "text": { "type": "string" } } } },
                { "name": "bare" },
            ],
            "nextCursor": "page-2",
        });

        let (tools, next) = tools_page(&result).unwrap();

        assert_eq!(tools.len(), 2);
        assert_eq!(tools[0].name, "echo");
        assert_eq!(
            tools[0].input_schema["properties"]["text"]["type"],
            "string"
        );
        assert_eq!(tools[1].description, "");
        assert_eq!(next.as_deref(), Some("page-2"));
        assert_eq!(
            tools_page(&json!({"tools": []})).unwrap(),
            (Vec::new(), None)
        );
        assert!(tools_page(&json!({})).unwrap_err().contains("no `tools`"));
        assert!(tools_page(&json!({"tools": [{"description": "nameless"}]})).is_err());
    }

    #[test]
    fn test_the_answer_of_a_tool_is_its_text() {
        let plain = outcome(&json!({"content": [{"type": "text", "text": "4"}]})).unwrap();
        let mixed = outcome(&json!({
            "resultType": "complete",
            "content": [
                {"type": "text", "text": "Here is the map:"},
                {"type": "image", "data": "...", "mimeType": "image/png"},
                {"type": "text", "text": "Done."},
            ],
            "structuredContent": {"wave": 3},
        }))
        .unwrap();
        let failed = outcome(
            &json!({"content": [{"type": "text", "text": "no such tile"}], "isError": true}),
        )
        .unwrap();

        assert_eq!(
            (plain.text.as_str(), plain.is_error, &plain.structured),
            ("4", false, &None)
        );
        assert_eq!(mixed.text, "Here is the map:\n[image]\nDone.");
        assert_eq!(mixed.structured, Some(json!({"wave": 3})));
        assert!(failed.is_error);
        assert_eq!(failed.text, "no such tile");
    }

    #[test]
    fn test_an_answer_that_cannot_be_used_is_said() {
        let wants_input =
            outcome(&json!({"resultType": "input_required", "inputRequests": {}})).unwrap_err();
        let no_content = outcome(&json!({"isError": false})).unwrap_err();

        assert!(wants_input.contains("more input"), "{wants_input}");
        assert!(no_content.contains("no `content`"), "{no_content}");
    }

    #[test]
    fn test_a_request_from_the_module_is_refused_by_name() {
        let line = refusal(&json!("a1"), "sampling/createMessage");

        assert_eq!(line["id"], "a1");
        assert_eq!(line["error"]["code"], METHOD_NOT_FOUND);
        assert_eq!(
            line["error"]["message"],
            "mimi does not answer sampling/createMessage"
        );
    }
}
