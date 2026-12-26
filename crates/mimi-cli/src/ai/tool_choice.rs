//! Letting the model choose which tool of a module to call, and with what arguments.

use mimi_modules::Tool;
use serde::Deserialize;
use serde_json::{json, Value};

use crate::ai::{AdapterError, AdapterResult, AiRequest};

/// What the model is asked, and what it answered.
#[derive(Debug, Clone, PartialEq)]
pub struct Decision {
    pub tool: String,
    pub arguments: Value,
    /// What the model said moved it, when it was asked to say.
    pub reason: Option<String>,
}

const SYSTEM_CONTEXT: &str = "You are choosing one tool to call for MiMi. Answer only the \
document asked for: the name of the tool and the arguments it needs, following the \
arguments' schema. `arguments` must be the actual values for this call (e.g. \
{\"host\": \"localhost\", \"port\": 9000}), never the schema itself (never answer \
something shaped like {\"properties\": ..., \"type\": \"object\"} -- that describes \
the shape of a valid answer, it is not one).";

/// The schema the model's answer must follow: `tool` is one of the tools offered, and
/// `arguments` is left open because each tool has its own.
fn schema(tools: &[Tool]) -> Value {
    let names: Vec<&str> = tools.iter().map(|tool| tool.name.as_str()).collect();
    json!({
        "type": "object",
        "properties": {
            "tool": { "type": "string", "enum": names },
            "arguments": { "type": "object" },
            "reason": { "type": "string", "description": "Why this tool, in one sentence" },
        },
        "required": ["tool", "arguments"],
    })
}

/// What the model is told about the tools and the task, to answer with one of them.
fn prompt(tools: &[Tool], task: &str) -> String {
    let offered: Vec<String> = tools
        .iter()
        .map(|tool| {
            format!(
                "- {}: {}\n  arguments: {}",
                tool.name, tool.description, tool.input_schema
            )
        })
        .collect();
    format!(
        "The tools you can call:\n{}\n\nThe task:\n{task}",
        offered.join("\n")
    )
}

#[derive(Deserialize)]
struct Answer {
    tool: String,
    #[serde(default = "empty_object")]
    arguments: Value,
    reason: Option<String>,
}

fn empty_object() -> Value {
    json!({})
}

/// Asks `structured` to choose one of `tools` for `task`. `history` is what was said
/// before, for a `decide` call inside a conversation (empty for a one-off task).
/// `structured` is the structured call of the adapter chain, taken as a closure so
/// this does not depend on the chain itself.
pub async fn decide<F, Fut>(
    tools: &[Tool],
    task: &str,
    history: &[crate::ai::Exchange],
    structured: F,
) -> AdapterResult<Decision>
where
    F: FnOnce(AiRequest, Value) -> Fut,
    Fut: std::future::Future<Output = AdapterResult<Value>>,
{
    if tools.is_empty() {
        return Err(AdapterError::InvalidRequest(
            "the module has no tools to choose from".to_string(),
        ));
    }

    let mut request = AiRequest::new(prompt(tools, task));
    request.system_context = Some(SYSTEM_CONTEXT.to_string());
    request.history = history.to_vec();
    let document = structured(request, schema(tools)).await?;

    let Answer {
        tool,
        arguments,
        reason,
    } = serde_json::from_value(document).map_err(|error| {
        AdapterError::InvalidRequest(format!(
            "the model's answer is not the document asked for: {error}"
        ))
    })?;

    if !tools.iter().any(|offered| offered.name == tool) {
        return Err(AdapterError::InvalidRequest(format!(
            "the model chose `{tool}`, which is not one of the tools offered"
        )));
    }
    Ok(Decision {
        tool,
        arguments: sane_arguments(arguments),
        reason,
    })
}

/// A smaller model sometimes echoes the schema it was shown back as if it were the
/// answer (`{"properties": {...}, "type": "object"}`), instead of real values for
/// those properties (`{"host": "localhost", "port": 9000}`) -- no real tool call ever
/// has literal keys named `properties`/`type` at its own top level, so this is an
/// unambiguous tell, treated as no arguments at all rather than passed through as if
/// they were real ones.
fn sane_arguments(arguments: Value) -> Value {
    match &arguments {
        Value::Object(map) if map.contains_key("properties") && map.contains_key("type") => {
            json!({})
        },
        _ => arguments,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tool(name: &str, description: &str, schema: Value) -> Tool {
        serde_json::from_value(
            json!({ "name": name, "description": description, "inputSchema": schema }),
        )
        .unwrap()
    }

    fn tools() -> Vec<Tool> {
        vec![
            tool(
                "echo",
                "Says it back",
                json!({ "type": "object", "properties": { "text": {} } }),
            ),
            tool(
                "add",
                "Adds two numbers",
                json!({ "type": "object", "properties": { "a": {}, "b": {} } }),
            ),
        ]
    }

    #[tokio::test]
    async fn the_model_is_asked_to_choose_among_the_tools_it_is_told_about() {
        let mut seen = None;
        let structured = |request: AiRequest, schema: Value| {
            seen = Some((request, schema));
            std::future::ready(Ok(
                json!({ "tool": "add", "arguments": { "a": 2, "b": 40 } }),
            ))
        };

        let decision = decide(&tools(), "What is 2 plus 40?", &[], structured)
            .await
            .unwrap();

        assert_eq!(decision.tool, "add");
        assert_eq!(decision.arguments, json!({ "a": 2, "b": 40 }));
        assert_eq!(decision.reason, None);
        let (request, schema) = seen.unwrap();
        assert!(
            request.prompt.contains("add: Adds two numbers"),
            "{}",
            request.prompt
        );
        assert!(request.prompt.contains("What is 2 plus 40?"));
        assert_eq!(request.system_context.as_deref(), Some(SYSTEM_CONTEXT));
        assert_eq!(schema["properties"]["tool"]["enum"], json!(["echo", "add"]));
    }

    #[tokio::test]
    async fn the_reason_is_kept_when_the_model_gives_one() {
        let structured = |_: AiRequest, _: Value| {
            std::future::ready(Ok(json!({
                "tool": "echo", "arguments": { "text": "hi" }, "reason": "it only needs to answer",
            })))
        };

        let decision = decide(&tools(), "say hi", &[], structured).await.unwrap();

        assert_eq!(decision.reason.as_deref(), Some("it only needs to answer"));
    }

    #[tokio::test]
    async fn a_tool_not_among_those_offered_is_refused() {
        let structured = |_: AiRequest, _: Value| {
            std::future::ready(Ok(json!({ "tool": "dig", "arguments": {} })))
        };

        let error = decide(&tools(), "dig a hole", &[], structured)
            .await
            .unwrap_err();

        assert!(error.to_string().contains("`dig`"), "{error}");
        assert!(
            error.to_string().contains("not one of the tools offered"),
            "{error}"
        );
    }

    #[tokio::test]
    async fn an_answer_that_is_not_the_document_asked_for_is_refused() {
        let missing_tool =
            |_: AiRequest, _: Value| std::future::ready(Ok(json!({ "arguments": {} })));
        let error = decide(&tools(), "x", &[], missing_tool).await.unwrap_err();
        assert!(
            error.to_string().contains("not the document asked for"),
            "{error}"
        );
    }

    #[tokio::test]
    async fn arguments_left_out_default_to_an_empty_object() {
        let structured = |_: AiRequest, _: Value| std::future::ready(Ok(json!({ "tool": "echo" })));

        let decision = decide(&tools(), "x", &[], structured).await.unwrap();

        assert_eq!(decision.arguments, json!({}));
    }

    #[tokio::test]
    async fn the_model_echoing_the_schema_as_its_answer_is_treated_as_no_arguments() {
        let structured = |_: AiRequest, _: Value| {
            std::future::ready(Ok(json!({
                "tool": "echo",
                "arguments": {
                    "properties": { "text": {} },
                    "type": "object",
                },
            })))
        };

        let decision = decide(&tools(), "x", &[], structured).await.unwrap();

        assert_eq!(decision.arguments, json!({}));
    }

    #[test]
    fn test_sane_arguments_only_replaces_an_actual_schema_echo() {
        assert_eq!(
            sane_arguments(json!({ "properties": {}, "type": "object" })),
            json!({})
        );
        // Real arguments that happen to be named "type" or "properties" (unlikely,
        // but not impossible) are left alone unless BOTH tells are present.
        assert_eq!(
            sane_arguments(json!({ "host": "localhost", "port": 9000 })),
            json!({ "host": "localhost", "port": 9000 })
        );
        assert_eq!(
            sane_arguments(json!({ "type": "fire" })),
            json!({ "type": "fire" })
        );
    }

    #[tokio::test]
    async fn a_module_with_no_tools_is_not_asked() {
        let structured = |_: AiRequest, _: Value| std::future::ready(Ok(json!({})));

        let error = decide(&[], "x", &[], structured).await.unwrap_err();

        assert!(
            error.to_string().contains("no tools to choose from"),
            "{error}"
        );
    }

    #[tokio::test]
    async fn the_adapter_s_own_failure_is_passed_through() {
        let structured = |_: AiRequest, _: Value| {
            std::future::ready(Err(AdapterError::NetworkError("down".to_string())))
        };

        let error = decide(&tools(), "x", &[], structured).await.unwrap_err();

        assert!(matches!(error, AdapterError::NetworkError(_)));
    }
}
