//! Module tools woven into the conversation: the model decides, from what was said,
//! whether a module's tool is worth running right now, and the answer talks about
//! what happened. No separate panel for this: the user mentions what they did
//! ("entrei no jogo na porta 6859") and the model is the one that acts on it, the way
//! a friend asked to join a game figures out the details instead of being handed a form.

use mimi_cli::ai::{decide, structured_ai_with_fallback};
use mimi_cli::ai::{AdapterConfig, AiRequest, Exchange};
use mimi_core::circuit_breakers;
use mimi_modules::{search_roots, Catalog, Module, Session, Tool};
use serde_json::Value;

/// The choice offered alongside every module tool: do nothing with them, just answer.
const NONE: &str = "none";
const NONE_DESCRIPTION: &str =
    "No module action is needed for this message; just answer in the conversation.";

/// What a module tool, once run, adds to the conversation: told to the model as
/// context, so the final answer can describe what happened in its own words.
pub struct ToolUse {
    pub context: String,
}

/// The modules found, and their tools qualified with the module's name
/// (`"mindustry.chat"`), ready to offer to [`decide`] alongside [`NONE`].
pub struct ModuleTools {
    catalog: Catalog,
    tools: Vec<Tool>,
}

impl ModuleTools {
    /// Discovers the modules under the usual folders (or `MIMI_MODULES_DIR`) and asks
    /// each for its tools. A module that cannot be started or does not answer is
    /// skipped with a warning in the log: one broken module does not keep the others
    /// from being offered.
    pub async fn discover() -> Self {
        let catalog = Catalog::load(search_roots());
        let mut tools = Vec::new();
        for module in &catalog.modules {
            match list_tools(module).await {
                Ok(found) => {
                    tools.extend(found.into_iter().map(|tool| qualify(&module.name, tool)))
                },
                Err(error) => {
                    tracing::warn!("{}: its tools were not listed: {error}", module.name);
                },
            }
        }
        ModuleTools { catalog, tools }
    }

    /// One line for the window's header: how many modules, and which.
    pub fn summary(&self) -> String {
        match self.catalog.modules.len() {
            0 => "none found".to_string(),
            n => {
                let names: Vec<&str> = self
                    .catalog
                    .modules
                    .iter()
                    .map(|module| module.name.as_str())
                    .collect();
                format!("{n} ({})", names.join(", "))
            },
        }
    }

    /// The module named `name`, if it was found. For a loop that keeps running one
    /// module's tools on its own, outside the usual decide-per-message path.
    pub fn module(&self, name: &str) -> Option<&Module> {
        self.catalog.find(name).ok()
    }

    /// What MiMi can be told it is able to do, so a question about its own abilities
    /// ("you can play mindustry?") is not answered as a plain text model that knows
    /// nothing of its tools. Given to every turn, whether or not a tool is used in it.
    pub fn capability_note(&self) -> Option<String> {
        if self.tools.is_empty() {
            return None;
        }
        let lines: Vec<String> = self
            .tools
            .iter()
            .map(|tool| format!("- {}: {}", tool.name, tool.description))
            .collect();
        Some(format!(
            "You are able to use the tools below, through modules already installed. Using \
             one is automatic and silent to the person you are talking to: do not explain \
             how it works or ask permission, just use it when it helps, or say plainly that \
             you can when asked.\n{}",
            lines.join("\n")
        ))
    }

    /// Lets the model decide, from `message` and `history`, whether to run one of the
    /// tools now. `None` when it decides against it, the decision fails, or no module
    /// has a tool: the conversation goes on exactly as it would without modules.
    pub async fn maybe_use(
        &self,
        message: &str,
        history: &[Exchange],
        adapters: &[AdapterConfig],
    ) -> Option<ToolUse> {
        if self.tools.is_empty() {
            return None;
        }
        let offered: Vec<Tool> = std::iter::once(none_tool())
            .chain(self.tools.iter().cloned())
            .collect();
        let structured = |request: AiRequest, schema: Value| async move {
            structured_ai_with_fallback(&circuit_breakers().ai, adapters, request, &schema).await
        };
        let decision = match decide(&offered, message, history, structured).await {
            Ok(decision) => decision,
            Err(error) => {
                tracing::warn!("a module tool was not chosen: {error}");
                return None;
            },
        };
        if decision.tool == NONE {
            return None;
        }

        let (module_name, tool_name) = decision.tool.split_once('.')?;
        let module = self.catalog.find(module_name).ok()?;
        let label = decision.tool.clone();
        let context = match run(module, tool_name, decision.arguments).await {
            Ok(outcome) if outcome.is_error => {
                format!("You just tried `{label}`. It failed:\n{}", outcome.text)
            },
            Ok(outcome) => format!("You just used `{label}`. It answered:\n{}", outcome.text),
            Err(error) => format!("You just tried `{label}`, and it could not be used: {error}"),
        };
        Some(ToolUse { context })
    }
}

fn none_tool() -> Tool {
    Tool {
        name: NONE.to_string(),
        description: NONE_DESCRIPTION.to_string(),
        input_schema: serde_json::json!({ "type": "object", "properties": {} }),
    }
}

fn qualify(module: &str, tool: Tool) -> Tool {
    Tool {
        name: format!("{module}.{}", tool.name),
        ..tool
    }
}

async fn list_tools(module: &Module) -> mimi_modules::ModuleResult<Vec<Tool>> {
    let mut session = Session::start(module).await?;
    let tools = session.tools().await?;
    session.close().await;
    Ok(tools)
}

async fn run(
    module: &Module,
    tool: &str,
    arguments: Value,
) -> mimi_modules::ModuleResult<mimi_modules::ToolOutcome> {
    let mut session = Session::start(module).await?;
    let outcome = session.call(tool, arguments).await?;
    session.close().await;
    Ok(outcome)
}
