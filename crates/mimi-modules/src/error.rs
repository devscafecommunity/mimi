use std::path::PathBuf;

use thiserror::Error;

#[derive(Debug, Error)]
pub enum ModuleError {
    #[error("there is no module named `{name}`; looked in {}", searched(.roots))]
    NotFound { name: String, roots: Vec<PathBuf> },
    #[error("{}: {reason}", .path.display())]
    Manifest { path: PathBuf, reason: String },
    #[error("module `{module}` could not be started with `{command}`: {reason}")]
    Spawn {
        module: String,
        command: String,
        reason: String,
    },
    #[error("module `{module}` did not answer {what} within {seconds} s")]
    Timeout {
        module: String,
        what: String,
        seconds: u64,
    },
    #[error("module `{module}` stopped{}", stderr_tail(.stderr))]
    Exited { module: String, stderr: String },
    #[error("module `{module}` does not speak the protocol: {reason}")]
    Protocol { module: String, reason: String },
    #[error("module `{module}` speaks {offered}, and MiMi speaks {}", crate::protocol::KNOWN_VERSIONS.join(", "))]
    Version { module: String, offered: String },
    #[error("module `{module}` refused {method}: {message} (code {code})")]
    Refused {
        module: String,
        method: String,
        code: i64,
        message: String,
    },
}

pub type ModuleResult<T> = Result<T, ModuleError>;

fn searched(roots: &[PathBuf]) -> String {
    roots
        .iter()
        .map(|root| root.display().to_string())
        .collect::<Vec<_>>()
        .join(", ")
}

fn stderr_tail(stderr: &str) -> String {
    match stderr.trim() {
        "" => String::new(),
        said => format!("; it said:\n{said}"),
    }
}
