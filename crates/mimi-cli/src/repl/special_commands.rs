//! The session's own commands, the ones that start with a dot.

/// A parsed `.command`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SpecialCommand {
    /// The list of commands, or the help of one `mimi` command.
    Help(Option<String>),
    Status,
    Clear,
    /// Forget the conversation so far.
    Reset,
    /// The arguments of `mimi config`: `get KEY` or `set KEY VALUE`.
    Config(Vec<String>),
    /// Show this many of the last lines typed.
    History(usize),
    /// Keep a text for later sessions.
    Remember(String),
    Exit,
}

/// Lines `.history` shows when no number is given.
const DEFAULT_HISTORY_LINES: usize = 20;

/// One command: how it is typed, what it does, and how its arguments are read.
struct Spec {
    names: &'static [&'static str],
    usage: &'static str,
    summary: &'static str,
    /// `None` when the arguments are not the ones in `usage`.
    build: fn(&[&str]) -> Option<SpecialCommand>,
}

const SPECS: &[Spec] = &[
    Spec {
        names: &[".help"],
        usage: ".help [COMMAND]",
        summary: "Show this list, or the help of a mimi command",
        build: |args| match args {
            [] => Some(SpecialCommand::Help(None)),
            [command] => Some(SpecialCommand::Help(Some(command.to_string()))),
            _ => None,
        },
    },
    Spec {
        names: &[".status"],
        usage: ".status",
        summary: "Show the model in use and the size of the conversation",
        build: |args| args.is_empty().then_some(SpecialCommand::Status),
    },
    Spec {
        names: &[".reset"],
        usage: ".reset",
        summary: "Forget the conversation and start a new one",
        build: |args| args.is_empty().then_some(SpecialCommand::Reset),
    },
    Spec {
        names: &[".clear"],
        usage: ".clear",
        summary: "Clear the screen",
        build: |args| args.is_empty().then_some(SpecialCommand::Clear),
    },
    Spec {
        names: &[".config"],
        usage: ".config get|set <KEY> [VALUE]",
        summary: "Read or change a setting",
        build: |args| {
            matches!(args, ["get", _] | ["set", _, _])
                .then(|| SpecialCommand::Config(args.iter().map(|arg| arg.to_string()).collect()))
        },
    },
    Spec {
        names: &[".history"],
        usage: ".history [N]",
        summary: "Show the last N lines typed (20 without N)",
        build: |args| match args {
            [] => Some(SpecialCommand::History(DEFAULT_HISTORY_LINES)),
            [count] => count.parse().ok().map(SpecialCommand::History),
            _ => None,
        },
    },
    Spec {
        names: &[".remember"],
        usage: ".remember <TEXT>",
        summary: "Keep a text for later sessions (see also: memory --help)",
        build: |args| (!args.is_empty()).then(|| SpecialCommand::Remember(args.join(" "))),
    },
    Spec {
        names: &[".exit", ".quit"],
        usage: ".exit | .quit",
        summary: "Leave the session (also Ctrl-D)",
        build: |args| args.is_empty().then_some(SpecialCommand::Exit),
    },
];

/// The shell escape is typed with a `!` instead of a dot, and is listed with the rest.
const SHELL_ESCAPE: (&str, &str) = ("!<COMMAND>", "Run a command in the system shell");

impl SpecialCommand {
    /// Reads a line that starts with a dot. The error is the message for the user.
    pub fn parse(line: &str) -> Result<Self, String> {
        let mut words = line.split_whitespace();
        let name = words.next().unwrap_or_default();
        let args: Vec<&str> = words.collect();

        let spec = SPECS
            .iter()
            .find(|spec| spec.names.contains(&name))
            .ok_or_else(|| format!("unknown command `{name}`; .help lists the commands"))?;

        (spec.build)(&args).ok_or_else(|| format!("usage: {}", spec.usage))
    }

    /// Every name a command can be typed as.
    pub fn names() -> impl Iterator<Item = &'static str> {
        SPECS.iter().flat_map(|spec| spec.names.iter().copied())
    }

    /// One line per command: how to type it and what it does.
    pub fn summaries() -> String {
        let rows: Vec<(&str, &str)> = SPECS
            .iter()
            .map(|spec| (spec.usage, spec.summary))
            .chain([SHELL_ESCAPE])
            .collect();
        let width = rows.iter().map(|(usage, _)| usage.len()).max().unwrap_or(0);

        rows.iter()
            .map(|(usage, summary)| format!("  {usage:<width$}  {summary}\n"))
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_every_command_is_read_with_its_arguments() {
        let cases = [
            (".help", SpecialCommand::Help(None)),
            (
                ".help query",
                SpecialCommand::Help(Some("query".to_string())),
            ),
            (".status", SpecialCommand::Status),
            (".reset", SpecialCommand::Reset),
            (".clear", SpecialCommand::Clear),
            (
                ".config get adapter.default",
                SpecialCommand::Config(vec!["get".to_string(), "adapter.default".to_string()]),
            ),
            (
                ".config set log.level debug",
                SpecialCommand::Config(vec![
                    "set".to_string(),
                    "log.level".to_string(),
                    "debug".to_string(),
                ]),
            ),
            (".history", SpecialCommand::History(20)),
            (".history 30", SpecialCommand::History(30)),
            (
                ".remember  The door code   is 5829.",
                SpecialCommand::Remember("The door code is 5829.".to_string()),
            ),
            (".exit", SpecialCommand::Exit),
            (".quit", SpecialCommand::Exit),
            ("  .status  ", SpecialCommand::Status),
        ];

        for (line, expected) in cases {
            assert_eq!(SpecialCommand::parse(line), Ok(expected), "{line}");
        }
    }

    #[test]
    fn test_an_unknown_command_is_named_in_the_error() {
        let error = SpecialCommand::parse(".unknown now").unwrap_err();

        assert_eq!(
            error,
            "unknown command `.unknown`; .help lists the commands"
        );
    }

    #[test]
    fn test_wrong_arguments_answer_with_the_usage() {
        let cases = [
            (".status now", "usage: .status"),
            (".history many", "usage: .history [N]"),
            (".history 1 2", "usage: .history [N]"),
            (".config", "usage: .config get|set <KEY> [VALUE]"),
            (".config get", "usage: .config get|set <KEY> [VALUE]"),
            (".config drop key", "usage: .config get|set <KEY> [VALUE]"),
            (".remember", "usage: .remember <TEXT>"),
            (".exit now", "usage: .exit | .quit"),
        ];

        for (line, expected) in cases {
            assert_eq!(
                SpecialCommand::parse(line),
                Err(expected.to_string()),
                "{line}"
            );
        }
    }

    #[test]
    fn test_the_help_lists_every_command_once() {
        let summaries = SpecialCommand::summaries();

        assert_eq!(summaries.lines().count(), SPECS.len() + 1);
        for name in SpecialCommand::names().chain(["!<COMMAND>"]) {
            assert!(summaries.contains(name), "{name} is missing from the help");
        }
    }
}
