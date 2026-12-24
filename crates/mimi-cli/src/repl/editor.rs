//! Reading lines: editing, completion and history on a terminal, plain lines from a pipe.

use std::path::PathBuf;

use rustyline::error::ReadlineError;
use rustyline::history::{DefaultHistory, History};
use rustyline::{CompletionType, Config};
use tracing::warn;

use super::completion::CommandCompleter;
use super::ReplConfig;
use crate::cli::error::{CliError, CliResult};

/// What came back from the keyboard or the pipe.
#[derive(Debug, PartialEq, Eq)]
pub enum Input {
    Line(String),
    /// Ctrl-C at the prompt.
    Interrupted,
    /// Ctrl-D, or the end of the piped input.
    End,
}

pub struct Editor {
    inner: rustyline::Editor<CommandCompleter, DefaultHistory>,
    /// Where the history lives between sessions. `None` keeps it in memory only.
    history_file: Option<PathBuf>,
}

impl Editor {
    /// `persistent` says whether this session's lines belong in the history file: they
    /// do when a person types them, not when a script pipes them in.
    pub fn open(
        config: &ReplConfig,
        completer: CommandCompleter,
        persistent: bool,
    ) -> CliResult<Self> {
        let settings = Config::builder()
            .max_history_size(config.max_history)
            .map_err(unusable)?
            .auto_add_history(false)
            // Tab completes as far as the candidates agree, then lists them.
            .completion_type(CompletionType::List)
            .build();
        let mut inner = rustyline::Editor::with_config(settings).map_err(unusable)?;
        inner.set_helper(config.completion.then_some(completer));

        let history_file = (persistent && !config.no_history).then(|| config.history_file.clone());
        let mut editor = Self {
            inner,
            history_file,
        };
        editor.load_history();
        Ok(editor)
    }

    /// Waits for a line. On a terminal the prompt is shown and the line can be edited;
    /// from a pipe the next line is taken as it is and no prompt is written.
    pub fn read(&mut self, prompt: &str) -> CliResult<Input> {
        // Blocking: the runtime is told, so its other tasks keep moving meanwhile.
        match tokio::task::block_in_place(|| self.inner.readline(prompt)) {
            Ok(line) => Ok(Input::Line(line)),
            Err(ReadlineError::Interrupted) => Ok(Input::Interrupted),
            Err(ReadlineError::Eof) => Ok(Input::End),
            Err(other) => Err(unusable(other)),
        }
    }

    /// Adds a line to the history.
    pub fn remember(&mut self, line: &str) {
        if let Err(error) = self.inner.add_history_entry(line) {
            warn!("could not add the line to the history: {error}");
        }
    }

    /// The last `count` lines of the history, oldest first.
    pub fn recent(&self, count: usize) -> Vec<String> {
        let history = self.inner.history();
        let older = history.len().saturating_sub(count);
        history.iter().skip(older).cloned().collect()
    }

    /// Writes the history file. A failure is reported and does not fail the session.
    pub fn close(&mut self) {
        let Some(path) = self.history_file.as_deref() else {
            return;
        };
        let saved = path
            .parent()
            .map_or(Ok(()), std::fs::create_dir_all)
            .map_err(ReadlineError::Io)
            .and_then(|()| self.inner.save_history(path));
        if let Err(error) = saved {
            warn!("could not write the history to {}: {error}", path.display());
        }
    }

    fn load_history(&mut self) {
        let Some(path) = self.history_file.as_deref().filter(|path| path.exists()) else {
            return;
        };
        if let Err(error) = self.inner.load_history(path) {
            warn!("could not read the history in {}: {error}", path.display());
        }
    }
}

fn unusable(error: ReadlineError) -> CliError {
    CliError::UnknownError(format!("the line editor failed: {error}"))
}

#[cfg(test)]
mod tests {
    use tempfile::tempdir;

    use super::*;

    fn config(history_file: PathBuf) -> ReplConfig {
        ReplConfig {
            history_file,
            ..ReplConfig::default()
        }
    }

    fn open(config: &ReplConfig, persistent: bool) -> Editor {
        Editor::open(config, CommandCompleter::new(Vec::new()), persistent).unwrap()
    }

    #[test]
    fn test_the_history_survives_from_one_session_to_the_next() {
        let home = tempdir().unwrap();
        // The directory does not exist yet, as on a first run.
        let config = config(home.path().join(".mimi").join("repl_history"));

        let mut first = open(&config, true);
        first.remember("first question");
        first.remember(".status");
        first.close();

        let second = open(&config, true);
        assert_eq!(second.recent(10), ["first question", ".status"]);
    }

    #[test]
    fn test_recent_gives_the_last_lines_oldest_first() {
        let home = tempdir().unwrap();
        let mut editor = open(&config(home.path().join("history")), true);
        for line in ["one", "two", "three"] {
            editor.remember(line);
        }

        assert_eq!(editor.recent(2), ["two", "three"]);
        assert_eq!(editor.recent(0), Vec::<String>::new());
    }

    #[test]
    fn test_only_the_newest_lines_are_kept_up_to_the_limit() {
        let home = tempdir().unwrap();
        let config = ReplConfig {
            max_history: 2,
            ..config(home.path().join("history"))
        };

        let mut first = open(&config, true);
        for line in ["one", "two", "three"] {
            first.remember(line);
        }
        first.close();

        assert_eq!(open(&config, true).recent(10), ["two", "three"]);
    }

    #[test]
    fn test_no_history_leaves_the_file_alone() {
        let home = tempdir().unwrap();
        let config = ReplConfig {
            no_history: true,
            ..config(home.path().join("history"))
        };

        let mut editor = open(&config, true);
        editor.remember("not for the file");
        editor.close();

        assert!(!config.history_file.exists());
        assert_eq!(editor.recent(10), ["not for the file"]);
    }

    #[test]
    fn test_piped_lines_do_not_reach_the_history_file() {
        let home = tempdir().unwrap();
        let config = config(home.path().join("history"));

        let mut editor = open(&config, false);
        editor.remember("from a script");
        editor.close();

        assert!(!config.history_file.exists());
    }
}
