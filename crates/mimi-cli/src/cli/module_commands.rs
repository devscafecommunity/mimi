//! `mimi modules`: the addons that give MiMi tools, and what they can do.

use mimi_core::circuit_breakers;
use mimi_modules::{search_roots, Catalog, Module, ModuleError, Session, Tool, ToolOutcome};
use serde_json::{json, Value};

use crate::ai::{decide, structured_ai_with_fallback, AiRequest};
use crate::cli::commands::ModulesSubcommand;
use crate::cli::error::{CliError, CliResult, EXIT_GENERAL_ERROR, EXIT_SUCCESS};
use crate::cli::{CommandHandler, OutputFormat};

/// What a command found, to be printed in the output format.
struct Report {
    /// What a person reads.
    lines: Vec<String>,
    /// The same as a document.
    document: Value,
    exit_code: i32,
}

impl From<ModuleError> for CliError {
    fn from(error: ModuleError) -> Self {
        let message = error.to_string();
        match error {
            ModuleError::NotFound { .. } => CliError::NotFound(format!(
                "{message}; `mimi modules list` shows the ones there are"
            )),
            ModuleError::Manifest { .. } => CliError::ConfigError(message),
            ModuleError::Spawn { .. }
            | ModuleError::Timeout { .. }
            | ModuleError::Exited { .. }
            | ModuleError::Protocol { .. }
            | ModuleError::Version { .. }
            | ModuleError::Refused { .. } => CliError::ExecutionError(message),
        }
    }
}

pub(crate) async fn run(handler: &CommandHandler, command: ModulesSubcommand) -> CliResult<i32> {
    let catalog = Catalog::load(search_roots());

    let report = match command {
        ModulesSubcommand::List => listed(&catalog),
        ModulesSubcommand::Tools { module } => {
            let module = catalog.find(&module)?;
            let mut session = Session::start(module).await?;
            let tools = session.tools().await;
            session.close().await;
            offered(module, &tools?)
        },
        ModulesSubcommand::Call {
            module,
            tool,
            arguments,
        } => {
            let arguments = arguments_of(arguments.as_deref())?;
            let module = catalog.find(&module)?;
            let mut session = Session::start(module).await?;
            let outcome = session.call(&tool, arguments).await;
            session.close().await;
            answered(outcome?)
        },
        ModulesSubcommand::Ask { module, task } => {
            let module = catalog.find(&module)?;
            let mut session = Session::start(module).await?;
            let outcome = asked(handler, &mut session, &task).await;
            session.close().await;
            outcome?
        },
    };

    print(handler.output(), &report)?;
    Ok(report.exit_code)
}

/// The arguments of a tool: a JSON object, or nothing.
fn arguments_of(given: Option<&str>) -> CliResult<Value> {
    let Some(given) = given else {
        return Ok(json!({}));
    };
    match serde_json::from_str::<Value>(given) {
        Ok(arguments @ Value::Object(_)) => Ok(arguments),
        Ok(other) => Err(CliError::UsageError(format!(
            "the arguments of a tool are a JSON object, like '{{\"text\": \"olá\"}}'; got {other}"
        ))),
        Err(error) => Err(CliError::UsageError(format!(
            "the arguments of a tool are a JSON object, like '{{\"text\": \"olá\"}}': {error}"
        ))),
    }
}

fn listed(catalog: &Catalog) -> Report {
    let width = catalog.modules.iter().map(|module| module.name.len()).max();
    let mut lines: Vec<String> = match width {
        None => {
            let roots: Vec<String> = catalog
                .roots
                .iter()
                .map(|root| root.display().to_string())
                .collect();
            vec![format!("There are no modules in {}.", roots.join(" or "))]
        },
        Some(width) => catalog
            .modules
            .iter()
            .map(|module| format!("{:width$}  {}", module.name, module.description))
            .collect(),
    };
    let broken: Vec<String> = catalog.broken.iter().map(ModuleError::to_string).collect();
    lines.extend(
        broken
            .iter()
            .map(|reason| format!("Not a module: {reason}")),
    );

    let modules: Vec<Value> = catalog
        .modules
        .iter()
        .map(|module| {
            json!({
                "name": module.name,
                "description": module.description,
                "dir": module.dir,
                "command": module.command,
            })
        })
        .collect();
    Report {
        lines,
        document: json!({ "modules": modules, "broken": broken }),
        exit_code: EXIT_SUCCESS,
    }
}

/// The arguments of a tool as its schema names them: `text, [times]`.
fn signature(tool: &Tool) -> String {
    let required: Vec<&str> = tool.input_schema["required"]
        .as_array()
        .map(|names| names.iter().filter_map(Value::as_str).collect())
        .unwrap_or_default();
    let Some(properties) = tool.input_schema["properties"].as_object() else {
        return String::new();
    };
    let named: Vec<String> = properties
        .keys()
        .map(|name| match required.contains(&name.as_str()) {
            true => name.clone(),
            false => format!("[{name}]"),
        })
        .collect();
    named.join(", ")
}

fn one_line(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn offered(module: &Module, tools: &[Tool]) -> Report {
    let lines = match tools {
        [] => vec![format!("The module `{}` has no tools.", module.name)],
        tools => tools
            .iter()
            .map(|tool| {
                format!(
                    "{}({})  {}",
                    tool.name,
                    signature(tool),
                    one_line(&tool.description)
                )
            })
            .collect(),
    };
    Report {
        lines,
        document: json!({ "module": module.name, "tools": tools }),
        exit_code: EXIT_SUCCESS,
    }
}

/// A tool that ran and says it failed is shown as it answered, and the command fails.
fn answered(outcome: ToolOutcome) -> Report {
    let exit_code = match outcome.is_error {
        true => EXIT_GENERAL_ERROR,
        false => EXIT_SUCCESS,
    };
    Report {
        lines: vec![outcome.text.clone()],
        document: json!(outcome),
        exit_code,
    }
}

/// Lets the model choose a tool of `session` for `task`, and runs it.
async fn asked(handler: &CommandHandler, session: &mut Session, task: &str) -> CliResult<Report> {
    let tools = session.tools().await?;
    let breakers = circuit_breakers();
    let adapters = handler.adapter_chain()?;
    let structured = |request: AiRequest, schema: Value| async move {
        structured_ai_with_fallback(&breakers.ai, &adapters, request, &schema).await
    };
    let decision = decide(&tools, task, &[], structured)
        .await
        .map_err(crate::ai::adapter_to_cli)?;

    let outcome = session
        .call(&decision.tool, decision.arguments.clone())
        .await?;
    let exit_code = match outcome.is_error {
        true => EXIT_GENERAL_ERROR,
        false => EXIT_SUCCESS,
    };
    let mut lines = Vec::new();
    if let Some(reason) = &decision.reason {
        lines.push(format!("{} ({reason})", decision.tool));
    } else {
        lines.push(decision.tool.clone());
    }
    lines.push(outcome.text.clone());
    Ok(Report {
        lines,
        document: json!({ "tool": decision.tool, "arguments": decision.arguments, "reason": decision.reason, "outcome": outcome }),
        exit_code,
    })
}

fn print(output: OutputFormat, report: &Report) -> CliResult<()> {
    let text = match output {
        OutputFormat::Text => report.lines.join("\n"),
        // A JSON document is a YAML document as well.
        OutputFormat::Json | OutputFormat::Yaml => serde_json::to_string_pretty(&report.document)
            .map_err(|error| {
            CliError::UnknownError(format!("failed to encode the output: {error}"))
        })?,
    };
    println!("{text}");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn tool(name: &str, description: &str, schema: Value) -> Tool {
        serde_json::from_value(
            json!({ "name": name, "description": description, "inputSchema": schema }),
        )
        .unwrap()
    }

    fn module(name: &str, description: &str) -> Module {
        let dir = tempfile::tempdir().unwrap();
        let dir = dir.path().join(name);
        std::fs::create_dir_all(&dir).unwrap();
        let manifest = format!("description = '{description}'\ncommand = ['run-it']\n");
        std::fs::write(dir.join(mimi_modules::MANIFEST), manifest).unwrap();
        Module::load(&dir).unwrap()
    }

    #[test]
    fn test_modules_are_listed_in_a_column_with_what_is_broken_after() {
        let catalog = Catalog {
            roots: vec![PathBuf::from("/m")],
            modules: vec![
                module("example", "Echoes"),
                module("mindustry", "Plays Mindustry"),
            ],
            broken: vec![ModuleError::Manifest {
                path: PathBuf::from("/m/old/module.toml"),
                reason: "missing field `command`".to_string(),
            }],
        };

        let report = listed(&catalog);

        assert_eq!(
            report.lines,
            [
                "example    Echoes",
                "mindustry  Plays Mindustry",
                "Not a module: /m/old/module.toml: missing field `command`",
            ]
        );
        assert_eq!(report.document["modules"][1]["name"], "mindustry");
        assert_eq!(report.document["modules"][0]["command"], json!(["run-it"]));
        assert_eq!(report.document["broken"].as_array().unwrap().len(), 1);
    }

    #[test]
    fn test_no_modules_is_said_with_where_they_would_be() {
        let catalog = Catalog {
            roots: vec![
                PathBuf::from("/work/modules"),
                PathBuf::from("/home/me/.mimi/modules"),
            ],
            ..Catalog::default()
        };

        let report = listed(&catalog);

        assert_eq!(
            report.lines,
            ["There are no modules in /work/modules or /home/me/.mimi/modules."]
        );
        assert_eq!(report.document, json!({ "modules": [], "broken": [] }));
    }

    #[test]
    fn test_tools_are_shown_with_their_arguments_and_the_optional_ones_in_brackets() {
        let tools = [
            tool(
                "build",
                "Builds a block\n  on a tile.",
                json!({ "type": "object", "properties": { "block": {}, "rotation": {}, "x": {}, "y": {} },
                        "required": ["block", "x", "y"] }),
            ),
            tool("state", "", json!({ "type": "object" })),
        ];

        let report = offered(&module("game", "x"), &tools);

        assert_eq!(
            report.lines,
            [
                "build(block, [rotation], x, y)  Builds a block on a tile.",
                "state()  "
            ]
        );
        assert_eq!(report.document["module"], "game");
        assert_eq!(
            report.document["tools"][0]["inputSchema"]["required"],
            json!(["block", "x", "y"])
        );
        assert_eq!(
            offered(&module("idle", "x"), &[]).lines,
            ["The module `idle` has no tools."]
        );
    }

    #[test]
    fn test_a_tool_that_says_it_failed_fails_the_command_with_what_it_said() {
        let worked = answered(ToolOutcome {
            text: "42".to_string(),
            is_error: false,
            structured: None,
        });
        let failed = answered(ToolOutcome {
            text: "no ore there".to_string(),
            is_error: true,
            structured: Some(json!({ "x": 3 })),
        });

        assert_eq!(
            (worked.lines.as_slice(), worked.exit_code),
            (["42".to_string()].as_slice(), EXIT_SUCCESS)
        );
        assert_eq!(worked.document, json!({ "text": "42", "is_error": false }));
        assert_eq!(
            (failed.lines.as_slice(), failed.exit_code),
            (["no ore there".to_string()].as_slice(), EXIT_GENERAL_ERROR)
        );
        assert_eq!(failed.document["structured"], json!({ "x": 3 }));
    }

    #[test]
    fn test_the_arguments_of_a_tool_are_a_json_object_or_nothing() {
        assert_eq!(arguments_of(None).unwrap(), json!({}));
        assert_eq!(
            arguments_of(Some(r#"{"a": 1}"#)).unwrap(),
            json!({ "a": 1 })
        );

        for wrong in ["[1, 2]", "7", "a=1", "{\"a\": "] {
            let error = arguments_of(Some(wrong)).unwrap_err();
            assert!(matches!(error, CliError::UsageError(_)), "{wrong}: {error}");
            assert!(
                error.to_string().contains("JSON object"),
                "{wrong}: {error}"
            );
        }
    }

    #[test]
    fn test_each_failure_of_a_module_has_its_exit_code() {
        use crate::cli::error::{EXIT_CONFIG_ERROR, EXIT_NOT_FOUND};
        let name = || "m".to_string();
        let cases: [(ModuleError, i32); 5] = [
            (
                ModuleError::NotFound {
                    name: name(),
                    roots: vec![],
                },
                EXIT_NOT_FOUND,
            ),
            (
                ModuleError::Manifest {
                    path: PathBuf::from("x"),
                    reason: name(),
                },
                EXIT_CONFIG_ERROR,
            ),
            (
                ModuleError::Spawn {
                    module: name(),
                    command: name(),
                    reason: name(),
                },
                EXIT_GENERAL_ERROR,
            ),
            (
                ModuleError::Exited {
                    module: name(),
                    stderr: String::new(),
                },
                EXIT_GENERAL_ERROR,
            ),
            (
                ModuleError::Timeout {
                    module: name(),
                    what: name(),
                    seconds: 1,
                },
                EXIT_GENERAL_ERROR,
            ),
        ];

        for (error, expected) in cases {
            let said = error.to_string();
            let cli = CliError::from(error);
            assert_eq!(cli.exit_code(), expected, "{said}");
            assert!(cli.to_string().contains(&said), "{cli}");
        }
    }
}
