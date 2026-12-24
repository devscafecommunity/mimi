//! The interactive session: a conversation with the model, plus the `mimi` commands.

pub mod completion;
pub mod conversation;
pub mod editor;
pub mod interrupt;
pub mod line;
pub mod session;
pub mod special_commands;

use std::path::PathBuf;

pub use conversation::Conversation;
pub use editor::{Editor, Input};
pub use interrupt::Interrupt;
pub use line::Line;
pub use session::run;
pub use special_commands::SpecialCommand;

/// How `mimi repl` was asked to run.
#[derive(Debug, Clone)]
pub struct ReplConfig {
    pub history_file: PathBuf,
    pub max_history: usize,
    /// Neither read nor write the history file.
    pub no_history: bool,
    /// Lines to run before the first prompt.
    pub startup_script: Option<PathBuf>,
    /// Complete command names with Tab.
    pub completion: bool,
}

impl ReplConfig {
    /// `~/.mimi/repl_history`, or the same under the current directory without a home.
    pub fn default_history_file() -> PathBuf {
        std::env::home_dir()
            .unwrap_or_else(|| PathBuf::from("."))
            .join(".mimi")
            .join("repl_history")
    }
}

impl Default for ReplConfig {
    fn default() -> Self {
        Self {
            history_file: Self::default_history_file(),
            max_history: 1000,
            no_history: false,
            startup_script: None,
            completion: true,
        }
    }
}

/// A directory for a unit test that writes files.
///
/// Such tests run one at a time. Saving the history narrows the umask of the whole
/// process for a moment (rustyline does it to keep the file private), and a directory
/// that another thread creates in that moment cannot be entered.
#[cfg(test)]
pub(crate) mod scratch {
    use std::path::Path;
    use std::sync::{Mutex, MutexGuard, PoisonError};

    use tempfile::TempDir;

    static ONE_AT_A_TIME: Mutex<()> = Mutex::new(());

    /// Removed, and the next test let in, when it goes out of scope.
    pub(crate) struct Scratch {
        dir: TempDir,
        _alone: MutexGuard<'static, ()>,
    }

    impl Scratch {
        pub(crate) fn new() -> Self {
            // A test that failed while it held the lock does not stop the others.
            let alone = ONE_AT_A_TIME.lock().unwrap_or_else(PoisonError::into_inner);
            Self {
                dir: tempfile::tempdir().expect("a scratch directory can be created"),
                _alone: alone,
            }
        }

        pub(crate) fn path(&self) -> &Path {
            self.dir.path()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_default_config() {
        let config = ReplConfig::default();

        assert_eq!(config.max_history, 1000);
        assert!(!config.no_history);
        assert!(config.completion);
        assert!(config.history_file.ends_with(".mimi/repl_history"));
    }
}
