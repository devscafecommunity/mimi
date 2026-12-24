//! `mimi play <module>`: lets the model decide which of a module's tools to use,
//! turn after turn, instead of a human naming one each time.

use std::time::Duration;

use mimi_modules::{search_roots, Catalog};
use tokio::time::sleep;

use crate::ai::play_turn;
use crate::cli::error::{CliResult, EXIT_SUCCESS};
use crate::cli::CommandHandler;

/// Used when `--task` is not given.
const DEFAULT_TASK: &str =
    "Decide the single most useful thing to do right now, and do it with one of the tools you have.";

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
    let adapters = handler.adapter_chain()?;
    let interval = Duration::from_secs(interval);

    let mut turn = 0u32;
    loop {
        turn += 1;
        println!("Turn {turn}: {}", play_turn(module, task, &adapters).await);

        let more_turns = turns == 0 || turn < turns;
        if !more_turns {
            return Ok(EXIT_SUCCESS);
        }
        sleep(interval).await;
    }
}
