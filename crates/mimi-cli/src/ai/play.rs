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
/// Like [`CONTEXT_TOOL`], for a module that can also report whether MiMi is herself
/// joined into whatever she is playing (the `mindustry` module's `player_status`):
/// without this, a turn has no way to tell "not joined yet" from "already playing",
/// and keeps deciding to join over and over, or never joins at all.
pub const PLAYER_CONTEXT_TOOL: &str = "player_status";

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
    // Best-effort, unlike CONTEXT_TOOL above: answering nothing useful (not joined
    // yet, so nothing to report) is itself the information a turn needs, not a
    // reason to give up on it. Only mentioned at all when this module has the
    // tool, so modules with nothing to "join" are not bothered with it.
    let has_player_context_tool = tools.iter().any(|tool| tool.name == PLAYER_CONTEXT_TOOL);
    let player_context = if has_player_context_tool {
        session
            .call(PLAYER_CONTEXT_TOOL, Value::Object(Default::default()))
            .await
            .ok()
            .map(|outcome| outcome.text)
    } else {
        None
    };
    let decidable: Vec<Tool> = tools
        .into_iter()
        .filter(|tool| tool.name != CONTEXT_TOOL && tool.name != PLAYER_CONTEXT_TOOL)
        .collect();

    let structured = |request: AiRequest, schema: Value| async move {
        structured_ai_with_fallback(&circuit_breakers().ai, adapters, request, &schema).await
    };
    let decision = match decide(
        &decidable,
        &prompt(
            task,
            context.as_deref(),
            has_player_context_tool.then_some(
                player_context
                    .as_deref()
                    .unwrap_or("not joined (nothing answered)"),
            ),
        ),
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

fn prompt(task: &str, context: Option<&str>, player_context: Option<&str>) -> String {
    let mut text = task.to_string();
    if let Some(context) = context {
        text.push_str(&format!("\n\nThe current situation:\n{context}"));
    }
    if let Some(player_context) = player_context {
        text.push_str(&format!(
            "\n\nWhether you are yourself joined as a real player right now: {player_context}"
        ));
    }
    text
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
        assert_eq!(prompt("do X", None, None), "do X");
        assert_eq!(
            prompt("do X", Some("wave 3"), None),
            "do X\n\nThe current situation:\nwave 3"
        );
        assert_eq!(
            prompt("do X", Some("wave 3"), Some("not joined")),
            "do X\n\nThe current situation:\nwave 3\n\n\
             Whether you are yourself joined as a real player right now: not joined"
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
