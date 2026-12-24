//! `mimi play <module>`: lets the model decide which of a module's tools to use,
//! turn after turn, instead of a human naming one each time.

use std::time::Duration;

use mimi_core::circuit_breakers;
use mimi_modules::{search_roots, Catalog, Session, Tool};
use serde_json::Value;
use tokio::time::sleep;

use crate::ai::{decide, structured_ai_with_fallback, AiRequest};
use crate::cli::error::{CliResult, EXIT_SUCCESS};
use crate::cli::CommandHandler;

/// Used when `--task` is not given.
const DEFAULT_TASK: &str =
    "Decide the single most useful thing to do right now, and do it with one of the tools you have.";

/// The name of the tool that reads the current situation, when a module has one.
/// Called for context before deciding, and not offered as a choice: deciding to read
/// the situation would be circular when the situation is already in hand.
const CONTEXT_TOOL: &str = "state";

pub(crate) async fn run(
    handler: &CommandHandler,
    module_name: &str,
    task: Option<&str>,
    turns: u32,
    interval: u64,
) -> CliResult<i32> {
    let catalog = Catalog::load(search_roots());
    let module = catalog.find(module_name)?;
    let task = task.unwrap_or(DEFAULT_TASK);
    let interval = Duration::from_secs(interval);

    let mut turn = 0u32;
    loop {
        turn += 1;
        match play_turn(handler, module, task).await {
            Ok(said) => println!("Turn {turn}: {said}"),
            Err(error) => println!("Turn {turn}: failed — {error}"),
        }

        let more_turns = turns == 0 || turn < turns;
        if !more_turns {
            return Ok(EXIT_SUCCESS);
        }
        sleep(interval).await;
    }
}

/// One turn: read the situation (when the module offers it), let the model choose a
/// tool for `task`, and run it. Returns what to tell the person watching.
async fn play_turn(
    handler: &CommandHandler,
    module: &mimi_modules::Module,
    task: &str,
) -> CliResult<String> {
    let mut session = Session::start(module).await?;
    let tools = session.tools().await?;

    let context = match tools.iter().find(|tool| tool.name == CONTEXT_TOOL) {
        Some(_) => Some(
            session
                .call(CONTEXT_TOOL, serde_json::json!({}))
                .await?
                .text,
        ),
        None => None,
    };
    let decidable: Vec<Tool> = tools
        .into_iter()
        .filter(|tool| tool.name != CONTEXT_TOOL)
        .collect();

    let breakers = circuit_breakers();
    let adapters = handler.adapter_chain()?;
    let structured = |request: AiRequest, schema: Value| async move {
        structured_ai_with_fallback(&breakers.ai, &adapters, request, &schema).await
    };
    let decision = decide(
        &decidable,
        &prompt(task, context.as_deref()),
        &[],
        structured,
    )
    .await
    .map_err(crate::ai::adapter_to_cli)?;

    let outcome = session.call(&decision.tool, decision.arguments).await?;
    session.close().await;

    let said = match &decision.reason {
        Some(reason) => format!("{} ({reason})\n{}", decision.tool, outcome.text),
        None => format!("{}\n{}", decision.tool, outcome.text),
    };
    Ok(said)
}

fn prompt(task: &str, context: Option<&str>) -> String {
    match context {
        Some(context) => format!("{task}\n\nThe current situation:\n{context}"),
        None => task.to_string(),
    }
}
