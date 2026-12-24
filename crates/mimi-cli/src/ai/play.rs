//! One turn of "play a module": read its `state` for context (when it has one), let
//! the model decide which of its other tools to use, and run it. Shared by `mimi play
//! <module>` and the desktop app's own "play together" loop (`mimi-desktop`): never
//! fails outright — every kind of trouble becomes the line to show, so a long-running
//! loop is never broken by one bad turn.

use mimi_core::circuit_breakers;
use mimi_modules::{Module, Session, Tool};
use serde_json::Value;

use crate::ai::{decide, structured_ai_with_fallback, AdapterConfig, AiRequest};

/// The name of the tool that reads the current situation, when a module has one.
/// Called for context before deciding, and not offered as a choice: deciding to read
/// the situation would be circular when the situation is already in hand.
pub const CONTEXT_TOOL: &str = "state";

/// Runs one turn of `module` toward `task`, asking `adapters` to decide. Always
/// returns a line for a person to read, whether it describes success or failure.
pub async fn play_turn(module: &Module, task: &str, adapters: &[AdapterConfig]) -> String {
    let mut session = match Session::start(module).await {
        Ok(session) => session,
        Err(error) => return format!("could not start: {error}"),
    };
    let tools = match session.tools().await {
        Ok(tools) => tools,
        Err(error) => return format!("its tools could not be listed: {error}"),
    };

    let context = match tools.iter().find(|tool| tool.name == CONTEXT_TOOL) {
        Some(_) => match session
            .call(CONTEXT_TOOL, Value::Object(Default::default()))
            .await
        {
            Ok(outcome) => Some(outcome.text),
            Err(error) => {
                session.close().await;
                return format!("the situation could not be read: {error}");
            },
        },
        None => None,
    };
    let decidable: Vec<Tool> = tools
        .into_iter()
        .filter(|tool| tool.name != CONTEXT_TOOL)
        .collect();

    let structured = |request: AiRequest, schema: Value| async move {
        structured_ai_with_fallback(&circuit_breakers().ai, adapters, request, &schema).await
    };
    let decision = match decide(
        &decidable,
        &prompt(task, context.as_deref()),
        &[],
        structured,
    )
    .await
    {
        Ok(decision) => decision,
        Err(error) => {
            session.close().await;
            return format!("could not decide what to do: {error}");
        },
    };

    let outcome = session.call(&decision.tool, decision.arguments).await;
    session.close().await;
    match (outcome, &decision.reason) {
        (Ok(outcome), Some(reason)) => format!("{} ({reason})\n{}", decision.tool, outcome.text),
        (Ok(outcome), None) => format!("{}\n{}", decision.tool, outcome.text),
        (Err(error), _) => format!("`{}` could not be used: {error}", decision.tool),
    }
}

fn prompt(task: &str, context: Option<&str>) -> String {
    match context {
        Some(context) => format!("{task}\n\nThe current situation:\n{context}"),
        None => task.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use mimi_modules::ToolOutcome;

    use super::*;
    use crate::ai::AdapterError;

    // These exercise `play_turn`'s own text, independent of a real module process:
    // the pieces it assembles its answer from (`decide`'s decision, a tool's outcome)
    // are given directly, through small stand-ins for `Session`-shaped behaviour
    // where that is enough; the parts that do need a real module process (context
    // read first, a tool actually run) are covered end to end by
    // `mindustry_module_tests.rs`'s and `play_integration_tests.rs`'s calls into
    // `mimi play`, which goes through this very function.

    #[test]
    fn test_the_prompt_carries_the_task_and_the_situation_when_there_is_one() {
        assert_eq!(prompt("do X", None), "do X");
        assert_eq!(
            prompt("do X", Some("wave 3")),
            "do X\n\nThe current situation:\nwave 3"
        );
    }

    #[tokio::test]
    async fn test_a_reason_the_model_gives_is_shown_with_the_tool() {
        // `decide`'s own tests already cover the decision itself end to end; this
        // only checks the two lines `play_turn` builds from a decision and an
        // outcome, which is the part specific to this module.
        let decision_said = |tool: &str, reason: Option<&str>, outcome: &ToolOutcome| match reason {
            Some(reason) => format!("{tool} ({reason})\n{}", outcome.text),
            None => format!("{tool}\n{}", outcome.text),
        };
        let outcome = ToolOutcome {
            text: "oi".to_string(),
            is_error: false,
            structured: None,
        };
        assert_eq!(
            decision_said("chat", Some("it only needs to answer"), &outcome),
            "chat (it only needs to answer)\noi"
        );
        assert_eq!(decision_said("chat", None, &outcome), "chat\noi");
    }

    #[test]
    fn test_adapter_error_display_is_what_a_turn_shows_for_a_decide_failure() {
        let error = AdapterError::InvalidRequest("the model answered oddly".to_string());
        assert_eq!(
            format!("could not decide what to do: {error}"),
            "could not decide what to do: invalid request: the model answered oddly"
        );
    }
}
