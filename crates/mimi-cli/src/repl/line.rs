//! What a typed line means.

use super::SpecialCommand;

/// A complete line, sorted by who handles it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Line {
    /// A `.command` of the session itself.
    Special(SpecialCommand),
    /// `!command`, handed to the system shell.
    Shell(String),
    /// A `mimi` subcommand and its arguments, as typed after `mimi` in a shell.
    Cli(Vec<String>),
    /// Anything else: a message for the model.
    Chat(String),
}

impl Line {
    /// Sorts a line. `cli_commands` are the words that start a `mimi` command. The
    /// error is the message for the user.
    pub fn parse(line: &str, cli_commands: &[String]) -> Result<Self, String> {
        let line = line.trim();

        if is_special(line) {
            return SpecialCommand::parse(line).map(Line::Special);
        }
        if let Some(command) = line.strip_prefix('!') {
            return shell(command.trim());
        }

        let first_word = line.split_whitespace().next().unwrap_or_default();
        if cli_commands.iter().any(|command| command == first_word) {
            return split_words(line).map(Line::Cli);
        }
        Ok(Line::Chat(line.to_string()))
    }
}

/// A dot followed by a letter. "...and then?" and ".5 is a half" are messages.
fn is_special(line: &str) -> bool {
    let mut chars = line.chars();
    chars.next() == Some('.') && chars.next().is_some_and(char::is_alphabetic)
}

fn shell(command: &str) -> Result<Line, String> {
    if command.is_empty() {
        return Err("usage: !<COMMAND>".to_string());
    }
    Ok(Line::Shell(command.to_string()))
}

/// Splits a command line into words. A word that starts with a quote runs to the
/// matching quote, where a backslash keeps the next character as it is. A quote
/// inside a word is just a character, so `what's` is one word.
pub fn split_words(line: &str) -> Result<Vec<String>, String> {
    let mut words = Vec::new();
    let mut rest = line.trim_start();

    while let Some(first) = rest.chars().next() {
        let (word, after) = match first {
            '"' | '\'' => quoted(&rest[1..], first)?,
            _ => bare(rest),
        };
        words.push(word);
        rest = after.trim_start();
    }
    Ok(words)
}

/// The word up to the next whitespace, and what follows it.
fn bare(text: &str) -> (String, &str) {
    let end = text.find(char::is_whitespace).unwrap_or(text.len());
    (text[..end].to_string(), &text[end..])
}

/// The text up to the closing `quote`, and what follows it.
fn quoted(text: &str, quote: char) -> Result<(String, &str), String> {
    let mut word = String::new();
    let mut chars = text.char_indices();

    while let Some((index, current)) = chars.next() {
        if current == quote {
            return Ok((word, &text[index + current.len_utf8()..]));
        }
        let kept = match current {
            '\\' => chars.next().map_or(current, |(_, escaped)| escaped),
            _ => current,
        };
        word.push(kept);
    }
    Err(format!("a {quote} is opened and never closed"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cli_commands() -> Vec<String> {
        ["exec", "query", "config", "debug", "version", "help"]
            .map(str::to_string)
            .to_vec()
    }

    fn words(line: &str) -> Vec<String> {
        split_words(line).unwrap()
    }

    #[test]
    fn test_lines_are_sorted_by_how_they_start() {
        let cases = [
            (".status", Line::Special(SpecialCommand::Status)),
            ("!ls -la", Line::Shell("ls -la".to_string())),
            ("!  echo hi ", Line::Shell("echo hi".to_string())),
            (
                "config get adapter.default",
                Line::Cli(vec![
                    "config".to_string(),
                    "get".to_string(),
                    "adapter.default".to_string(),
                ]),
            ),
            (
                "query \"what is this\"",
                Line::Cli(vec!["query".to_string(), "what is this".to_string()]),
            ),
            (
                "Olá, como estás?",
                Line::Chat("Olá, como estás?".to_string()),
            ),
            (
                "  what does the config file hold?  ",
                Line::Chat("what does the config file hold?".to_string()),
            ),
        ];

        for (line, expected) in cases {
            assert_eq!(Line::parse(line, &cli_commands()), Ok(expected), "{line}");
        }
    }

    #[test]
    fn test_a_dot_only_starts_a_command_before_a_letter() {
        for message in ["...and then?", ".5 is a half, right?", "."] {
            assert_eq!(
                Line::parse(message, &cli_commands()),
                Ok(Line::Chat(message.to_string()))
            );
        }
    }

    #[test]
    fn test_a_mistyped_command_is_an_error_and_not_a_message_for_the_model() {
        let cases = [
            (
                ".stauts",
                "unknown command `.stauts`; .help lists the commands",
            ),
            ("!", "usage: !<COMMAND>"),
            ("query \"never closed", "a \" is opened and never closed"),
        ];

        for (line, expected) in cases {
            assert_eq!(
                Line::parse(line, &cli_commands()),
                Err(expected.to_string()),
                "{line}"
            );
        }
    }

    #[test]
    fn test_words_are_split_on_whitespace_and_quotes_keep_them_together() {
        assert_eq!(words("config  get   key"), ["config", "get", "key"]);
        assert_eq!(
            words("query \"two words\" --limit 3"),
            ["query", "two words", "--limit", "3"]
        );
        assert_eq!(words("query 'single quoted'"), ["query", "single quoted"]);
        assert_eq!(words("query \"\""), ["query", ""]);
        assert_eq!(words("   "), Vec::<String>::new());
    }

    #[test]
    fn test_a_quote_inside_a_word_is_a_character() {
        assert_eq!(words("query what's"), ["query", "what's"]);
        assert_eq!(words("exec say\"hi\""), ["exec", "say\"hi\""]);
    }

    #[test]
    fn test_a_backslash_keeps_the_next_character_inside_quotes() {
        assert_eq!(
            words(r#"query "say \"hi\" twice""#),
            ["query", r#"say "hi" twice"#]
        );
        assert_eq!(words(r#"query "back\\slash""#), ["query", r"back\slash"]);
        assert_eq!(words("query \"ação 🚀\""), ["query", "ação 🚀"]);
    }
}
