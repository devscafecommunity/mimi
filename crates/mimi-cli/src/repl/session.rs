//! The loop of an interactive session.

use std::io::{IsTerminal, Write};
use std::ops::ControlFlow;

use clap::{CommandFactory, Parser};

use super::completion::CommandCompleter;
use super::{Conversation, Editor, Input, Interrupt, Line, ReplConfig, SpecialCommand};
use crate::ai::{AdapterConfig, AiRequest, Exchange};
use crate::cli::error::{
    CliError, CliResult, EXIT_GENERAL_ERROR, EXIT_INTERRUPTED, EXIT_SUCCESS, EXIT_USAGE_ERROR,
};
use crate::cli::{CommandHandler, Commands};
use crate::memory::{self, RecallSettings};
use mimi_core::PandoraClient;

const PROMPT: &str = "mimi> ";
const CONTINUATION_PROMPT: &str = "... ";

/// The conversation so far may take one part in this many of the model's context. The
/// rest is for the next question and its answer.
const CONTEXT_PARTS_PER_HISTORY: u32 = 2;

/// Subcommands that run a loop of their own and cannot start inside a session.
const NOT_IN_A_SESSION: [&str; 2] = ["daemon", "repl"];

/// The system shell and the flag that hands it one command.
const SHELL: (&str, &str) = if cfg!(windows) {
    ("cmd", "/C")
} else {
    ("sh", "-c")
};

/// A `mimi` command typed inside the session: the words after the program name.
#[derive(Parser)]
#[command(name = "mimi", no_binary_name = true)]
struct TypedCommand {
    #[command(subcommand)]
    command: Commands,
}

/// What running a line led to.
enum Outcome {
    /// The line ran and this is its exit status.
    Status(i32),
    /// The user asked to leave.
    Leave,
}

/// Runs the session until the input ends or the user leaves. Returns the exit status
/// of the last line that ran, as a shell does.
pub async fn run(handler: &CommandHandler, config: ReplConfig) -> CliResult<i32> {
    let interactive = std::io::stdin().is_terminal();
    let script = startup_lines(&config)?;
    let cli_commands = cli_commands();
    let completer = CommandCompleter::new(completions(&cli_commands));

    let mut session = Session {
        handler,
        editor: Editor::open(&config, completer, interactive)?,
        conversation: Conversation::default(),
        interrupt: Interrupt::listen(),
        cli_commands,
        interactive,
        status: EXIT_SUCCESS,
        pandora: None,
        recall: RecallSettings::from_env(),
    };

    let ended = session.run(script).await;
    session.editor.close();
    ended.map(|()| session.status)
}

struct Session<'a> {
    handler: &'a CommandHandler,
    editor: Editor,
    conversation: Conversation,
    interrupt: Interrupt,
    /// The words that start a `mimi` command.
    cli_commands: Vec<String>,
    /// A person is typing: show prompts and the banner.
    interactive: bool,
    status: i32,
    /// Where memories are kept. Opened with the first line that needs it.
    pandora: Option<PandoraClient>,
    recall: RecallSettings,
}

impl Session<'_> {
    async fn run(&mut self, script: Vec<String>) -> CliResult<()> {
        if self.interactive {
            println!("{}", self.banner());
        }

        for line in script {
            if self.interactive {
                println!("{PROMPT}{line}");
            }
            if self.feed(&line).await.is_break() {
                return Ok(());
            }
        }

        while let Some(line) = self.next_line()? {
            self.editor.remember(&line);
            if self.feed(&line).await.is_break() {
                break;
            }
        }
        Ok(())
    }

    /// What a person sees first: the model they are about to talk to, when it is known.
    fn banner(&self) -> String {
        let model = self
            .handler
            .adapter_chain()
            .ok()
            .and_then(|adapters| adapters.first().map(described))
            .map_or(String::new(), |model| format!(" with {model}"));

        format!(
            "MiMi {}{model}\nType a message for the model, .help for the commands, .exit to leave.",
            env!("CARGO_PKG_VERSION")
        )
    }

    /// The next line to run, or `None` at the end of the input. A line that ends in a
    /// backslash continues on the next one.
    fn next_line(&mut self) -> CliResult<Option<String>> {
        let mut line = String::new();
        loop {
            let prompt = if line.is_empty() {
                PROMPT
            } else {
                CONTINUATION_PROMPT
            };

            let typed = match self.editor.read(prompt)? {
                Input::Line(typed) => typed,
                Input::End => {
                    return Ok(Some(line.trim().to_string()).filter(|line| !line.is_empty()))
                },
                Input::Interrupted => {
                    eprintln!("(.exit or Ctrl-D to leave)");
                    line.clear();
                    continue;
                },
            };

            let (text, continues) = continuation(&typed);
            line.push_str(text);
            match (continues, line.trim().is_empty()) {
                (true, _) => line.push(' '),
                (false, true) => line.clear(),
                (false, false) => return Ok(Some(line.trim().to_string())),
            }
        }
    }

    /// Runs one line. Its exit status becomes the session's; an error is shown and the
    /// session goes on.
    async fn feed(&mut self, text: &str) -> ControlFlow<()> {
        let outcome = match Line::parse(text, &self.cli_commands) {
            Ok(line) => self.run_until_interrupted(line).await,
            Err(mistake) => Ok(Outcome::Status(refused(&mistake))),
        };

        self.status = match outcome {
            Ok(Outcome::Leave) => return ControlFlow::Break(()),
            Ok(Outcome::Status(status)) => status,
            Err(error) => {
                eprintln!("{}", error.user_message());
                error.exit_code()
            },
        };
        ControlFlow::Continue(())
    }

    /// Ctrl-C drops whatever the line was doing: an answer being written stops there
    /// and is not remembered.
    async fn run_until_interrupted(&mut self, line: Line) -> CliResult<Outcome> {
        let interrupt = self.interrupt.clone();
        tokio::select! {
            outcome = self.execute(line) => outcome,
            () = interrupt.pressed() => {
                eprintln!("\n(interrupted)");
                Ok(Outcome::Status(EXIT_INTERRUPTED))
            },
        }
    }

    async fn execute(&mut self, line: Line) -> CliResult<Outcome> {
        let status = match line {
            Line::Special(command) => return self.special(command).await,
            Line::Shell(command) => shell(&command).await?,
            Line::Cli(words) => self.cli(words).await?,
            Line::Chat(message) => self.chat(message).await?,
        };
        Ok(Outcome::Status(status))
    }

    async fn special(&mut self, command: SpecialCommand) -> CliResult<Outcome> {
        let status = match command {
            SpecialCommand::Exit => return Ok(Outcome::Leave),
            SpecialCommand::Help(None) => self.help(),
            SpecialCommand::Help(Some(command)) => {
                self.cli(vec!["help".to_string(), command]).await?
            },
            SpecialCommand::Status => self.show_status().await?,
            SpecialCommand::Reset => self.reset(),
            SpecialCommand::Clear => clear_screen(),
            SpecialCommand::Config(args) => self.cli(with_first("config", args)).await?,
            SpecialCommand::History(count) => self.show_history(count),
            SpecialCommand::Remember(text) => {
                self.cli(vec!["memory".to_string(), "add".to_string(), text])
                    .await?
            },
        };
        Ok(Outcome::Status(status))
    }

    /// Sends a message to the model together with the conversation so far. The answer
    /// is printed as it arrives and then becomes part of the conversation.
    async fn chat(&mut self, message: String) -> CliResult<i32> {
        let adapters = self.handler.adapter_chain()?;
        let remembered = self.remembered(&adapters, &message).await?;
        let request = AiRequest {
            history: self.conversation.history(),
            system_context: remembered,
            ..AiRequest::new(message.as_str())
        };
        let response = self.handler.converse(&adapters, request).await?;

        let exchange = Exchange {
            user: message,
            assistant: response.content,
        };
        let forgotten =
            self.conversation
                .record(exchange, response.tokens_used, history_budget(&adapters));
        if forgotten > 0 {
            eprintln!(
                "(to stay within the model's context, the oldest part of the conversation was \
                 forgotten: {forgotten} of {} exchanges)",
                forgotten + self.conversation.len()
            );
        }
        Ok(EXIT_SUCCESS)
    }

    /// What the memories add to the system context of `message`.
    async fn remembered(
        &mut self,
        adapters: &[AdapterConfig],
        message: &str,
    ) -> CliResult<Option<String>> {
        let recall = self.recall;
        if !recall.enabled {
            return Ok(None);
        }
        Ok(memory::for_prompt(self.pandora().await?, adapters, message, recall).await)
    }

    /// Pandora, opened once per session. Without Neo4j it holds nothing and costs nothing.
    async fn pandora(&mut self) -> CliResult<&PandoraClient> {
        if self.pandora.is_none() {
            let opened = PandoraClient::new()
                .await
                .map_err(|error| CliError::ExecutionError(error.to_string()))?;
            self.pandora = Some(opened);
        }
        Ok(self.pandora.as_ref().expect("opened above"))
    }

    /// Runs a `mimi` command in this process, the way a shell would start it.
    async fn cli(&self, words: Vec<String>) -> CliResult<i32> {
        let command = match TypedCommand::try_parse_from(words) {
            Ok(typed) => typed.command,
            // A usage mistake, or the text `help` and `--help` ask for.
            Err(told) => {
                told.print()?;
                return Ok(told.exit_code());
            },
        };
        if matches!(command, Commands::Repl { .. } | Commands::Daemon) {
            return Ok(refused(
                "`daemon` and `repl` run a loop of their own: start them from a shell",
            ));
        }

        // Boxed: the handler that started this session is being entered again.
        Box::pin(self.handler.handle(Some(command))).await
    }

    async fn show_status(&mut self) -> CliResult<i32> {
        let adapters = self.handler.adapter_chain()?;
        let (primary, stand_ins) = adapters
            .split_first()
            .ok_or_else(|| CliError::ConfigError("no AI adapter is configured".to_string()))?;

        let reachable = match CommandHandler::adapter_health(primary).await {
            Ok(()) => "reachable".to_string(),
            Err(error) => format!("unreachable: {error}"),
        };
        let model = format!("{} ({reachable})", described(primary));
        let stand_ins = match stand_ins {
            [] => "none".to_string(),
            several => several.iter().map(described).collect::<Vec<_>>().join(", "),
        };
        let conversation = format!(
            "exchanges: {}, tokens: {} of {}",
            self.conversation.len(),
            self.conversation.tokens(),
            history_budget(&adapters)
        );

        let recall = self.recall;
        let memory = memory::status_line(self.pandora().await?, &adapters, recall).await;

        let rows = [
            ("Model", model.as_str()),
            ("Stand-ins", stand_ins.as_str()),
            ("Conversation", conversation.as_str()),
            ("Memory", memory.as_str()),
        ];
        println!("{}", self.handler.formatter().format_kv(&rows).trim_end());
        Ok(EXIT_SUCCESS)
    }

    fn show_history(&self, count: usize) -> i32 {
        for (index, line) in self.editor.recent(count).iter().enumerate() {
            println!("{:>4}  {line}", index + 1);
        }
        EXIT_SUCCESS
    }

    fn reset(&mut self) -> i32 {
        self.conversation.clear();
        println!("Conversation forgotten.");
        EXIT_SUCCESS
    }

    fn help(&self) -> i32 {
        let commands: Vec<&str> = self
            .cli_commands
            .iter()
            .map(String::as_str)
            .filter(|command| !NOT_IN_A_SESSION.contains(command))
            .collect();

        println!("Type a message to talk to the model. It remembers the conversation.\n");
        println!("Session commands:\n{}", SpecialCommand::summaries());
        println!(
            "mimi commands, typed without the program name: {}",
            commands.join(", ")
        );
        println!("  For example: config get adapter.default, or query \"two words\" --no-stream");
        EXIT_SUCCESS
    }
}

/// Tells the user what was wrong with the line. Nothing ran.
fn refused(mistake: &str) -> i32 {
    eprintln!("{mistake}");
    EXIT_USAGE_ERROR
}

/// A line that ends in a backslash goes on: the text before it, and whether it does.
fn continuation(typed: &str) -> (&str, bool) {
    match typed.trim_end().strip_suffix('\\') {
        Some(text) => (text.trim_end(), true),
        None => (typed, false),
    }
}

/// How an adapter is named to the user: its model and where it runs.
fn described(adapter: &AdapterConfig) -> String {
    format!("{} at {}", adapter.model, adapter.label())
}

/// Tokens the conversation may take before its oldest exchanges are forgotten.
fn history_budget(adapters: &[AdapterConfig]) -> u32 {
    adapters.first().map_or(u32::MAX, |primary| {
        primary.context_window() / CONTEXT_PARTS_PER_HISTORY
    })
}

fn with_first(first: &str, rest: Vec<String>) -> Vec<String> {
    std::iter::once(first.to_string()).chain(rest).collect()
}

/// Hands `command` to the system shell, which writes straight to the terminal.
async fn shell(command: &str) -> CliResult<i32> {
    let (program, flag) = SHELL;
    let status = tokio::process::Command::new(program)
        .arg(flag)
        .arg(command)
        .kill_on_drop(true)
        .status()
        .await?;
    // No code means a signal ended it.
    Ok(status.code().unwrap_or(EXIT_GENERAL_ERROR))
}

/// Clears a terminal. Output that goes to a file or a pipe is left alone.
fn clear_screen() -> i32 {
    let mut stdout = std::io::stdout();
    if stdout.is_terminal() {
        print!("\x1B[2J\x1B[H");
        let _ = stdout.flush();
    }
    EXIT_SUCCESS
}

/// The lines of the startup script: blank lines and `#` comments are skipped.
fn startup_lines(config: &ReplConfig) -> CliResult<Vec<String>> {
    let Some(path) = &config.startup_script else {
        return Ok(Vec::new());
    };
    let script = std::fs::read_to_string(path).map_err(|error| {
        std::io::Error::new(
            error.kind(),
            format!("cannot read the startup script {}: {error}", path.display()),
        )
    })?;

    Ok(script
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty() && !line.starts_with('#'))
        .map(str::to_string)
        .collect())
}

/// The words that start a `mimi` command inside a session.
fn cli_commands() -> Vec<String> {
    TypedCommand::command()
        .get_subcommands()
        .map(|command| command.get_name().to_string())
        .chain(["help".to_string()])
        .collect()
}

/// What Tab completes: the session's commands and the `mimi` commands that run here.
fn completions(cli_commands: &[String]) -> Vec<String> {
    SpecialCommand::names()
        .map(str::to_string)
        .chain(cli_commands.iter().cloned())
        .filter(|name| !NOT_IN_A_SESSION.contains(&name.as_str()))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_a_trailing_backslash_continues_the_line() {
        assert_eq!(
            continuation("exec create skill \\"),
            ("exec create skill", true)
        );
        assert_eq!(
            continuation("exec create skill \\  "),
            ("exec create skill", true)
        );
        assert_eq!(
            continuation("a path like C:\\dir"),
            ("a path like C:\\dir", false)
        );
        assert_eq!(continuation(""), ("", false));
    }

    #[test]
    fn test_every_mimi_command_can_start_a_line() {
        let commands = cli_commands();

        for expected in ["exec", "query", "config", "debug", "version", "help"] {
            assert!(
                commands.iter().any(|command| command == expected),
                "{expected}"
            );
        }
    }

    #[test]
    fn test_completion_offers_what_runs_in_a_session() {
        let offered = completions(&cli_commands());

        assert!(offered.contains(&".status".to_string()));
        assert!(offered.contains(&"query".to_string()));
        assert!(!offered.contains(&"daemon".to_string()));
        assert!(!offered.contains(&"repl".to_string()));
    }

    #[test]
    fn test_the_startup_script_skips_blank_lines_and_comments() {
        let home = crate::repl::scratch::Scratch::new();
        let path = home.path().join("startup.mimi");
        std::fs::write(&path, "# setup\n\n  .status  \nOlá\n").unwrap();
        let config = ReplConfig {
            startup_script: Some(path),
            ..ReplConfig::default()
        };

        assert_eq!(startup_lines(&config).unwrap(), [".status", "Olá"]);
    }

    #[test]
    fn test_a_startup_script_that_cannot_be_read_is_an_error_naming_the_file() {
        let config = ReplConfig {
            startup_script: Some("/no/such/startup.mimi".into()),
            ..ReplConfig::default()
        };

        let error = startup_lines(&config).unwrap_err();

        assert!(
            error.to_string().contains("/no/such/startup.mimi"),
            "{error}"
        );
    }
}
