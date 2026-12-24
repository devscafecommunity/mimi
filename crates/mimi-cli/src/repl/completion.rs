//! Tab completion of command names.

use rustyline::completion::Completer;
use rustyline::highlight::Highlighter;
use rustyline::hint::Hinter;
use rustyline::validate::Validator;
use rustyline::{Context, Helper};

/// Completes the first word of a line from a list of command names.
#[derive(Debug, Clone)]
pub struct CommandCompleter {
    names: Vec<String>,
}

impl CommandCompleter {
    pub fn new(names: Vec<String>) -> Self {
        Self { names }
    }

    /// The names that continue `typed`. Only the first word of a line is a command,
    /// so nothing is offered once a second word has started.
    pub fn candidates(&self, typed: &str) -> Vec<String> {
        if typed.contains(char::is_whitespace) {
            return Vec::new();
        }
        self.names
            .iter()
            .filter(|name| name.starts_with(typed))
            .cloned()
            .collect()
    }
}

impl Completer for CommandCompleter {
    type Candidate = String;

    fn complete(
        &self,
        line: &str,
        pos: usize,
        _ctx: &Context<'_>,
    ) -> rustyline::Result<(usize, Vec<String>)> {
        Ok((0, self.candidates(&line[..pos])))
    }
}

impl Hinter for CommandCompleter {
    type Hint = String;
}

impl Highlighter for CommandCompleter {}

impl Validator for CommandCompleter {}

impl Helper for CommandCompleter {}

#[cfg(test)]
mod tests {
    use super::*;

    fn completer() -> CommandCompleter {
        CommandCompleter::new(
            [".help", ".history", ".status", "config", "query"]
                .map(str::to_string)
                .to_vec(),
        )
    }

    #[test]
    fn test_names_that_continue_what_was_typed_are_offered() {
        assert_eq!(completer().candidates(".h"), [".help", ".history"]);
        assert_eq!(completer().candidates(".hi"), [".history"]);
        assert_eq!(completer().candidates("q"), ["query"]);
        assert!(completer().candidates("x").is_empty());
    }

    #[test]
    fn test_an_empty_line_offers_every_command() {
        assert_eq!(completer().candidates("").len(), 5);
    }

    #[test]
    fn test_nothing_is_offered_after_the_first_word() {
        assert!(completer().candidates("query .h").is_empty());
        assert!(completer().candidates("config ").is_empty());
    }
}
