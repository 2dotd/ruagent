//! CLI error types. `StatusError` mirrors docker `cli.StatusError` (custom exit
//! code), `RuntimeError` mirrors `cmd/root.RuntimeError`.

use std::fmt;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StatusError {
    pub code: i32,
    pub status: String,
}

impl fmt::Display for StatusError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.status)
    }
}

impl std::error::Error for StatusError {}

#[derive(Debug, thiserror::Error)]
pub enum CliError {
    /// Usage / validation errors (bad flags, bad arguments).
    #[error("{0}")]
    Usage(String),
    #[error(transparent)]
    Status(#[from] StatusError),
    /// The command exists but its backend has not been ported yet.
    #[error("{command}: not implemented yet ({reason})")]
    NotImplemented { command: String, reason: String },
    /// Errors raised while running an agent (Go `RuntimeError`).
    #[error("{0}")]
    Runtime(String),
    #[error(transparent)]
    Io(#[from] std::io::Error),
    #[error(transparent)]
    Other(#[from] anyhow::Error),
    /// A failure the command already rendered on stderr (Go sets
    /// `cmd.SilenceErrors` and returns a `cli.StatusError`): `main` exits
    /// with `code` without printing it again.
    #[error("{message}")]
    Reported { code: i32, message: String },
}

impl CliError {
    pub fn usage(msg: impl Into<String>) -> Self {
        Self::Usage(msg.into())
    }

    /// True when the failure was already printed by the command.
    pub fn is_reported(&self) -> bool {
        matches!(self, Self::Reported { .. })
    }

    pub fn not_implemented(command: &str, reason: &str) -> Self {
        Self::NotImplemented {
            command: command.into(),
            reason: reason.into(),
        }
    }

    /// Process exit code (Go main: StatusError code, otherwise 1).
    pub fn exit_code(&self) -> i32 {
        match self {
            Self::Status(s) => s.code,
            Self::Reported { code, .. } => *code,
            _ => 1,
        }
    }
}

pub type Result<T> = std::result::Result<T, CliError>;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exit_codes() {
        let s = CliError::from(StatusError {
            code: 3,
            status: "conflict".into(),
        });
        assert_eq!(s.exit_code(), 3);
        assert_eq!(s.to_string(), "conflict");
        assert_eq!(CliError::usage("x").exit_code(), 1);
        let ni = CliError::not_implemented("serve api", "requires ruagent-server");
        assert_eq!(
            ni.to_string(),
            "serve api: not implemented yet (requires ruagent-server)"
        );
    }
}
