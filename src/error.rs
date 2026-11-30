//! Unified error type for DDF.
//!
//! Every fallible operation in the crate returns [`Result`]. The error carries
//! enough context to print a friendly message (the CLI decorates it with the
//! same `❌` emoji and colors as the original Python tool) and maps to a
//! process exit code via [`DdfError::exit_code`].

use std::fmt;
use std::io;

/// Crate-wide result alias.
pub type Result<T> = std::result::Result<T, DdfError>;

/// All failure modes of DDF.
#[derive(Debug)]
pub enum DdfError {
    /// An I/O failure with a human readable context ("reading /x/y").
    Io {
        /// What we were doing when the failure happened.
        context: String,
        /// The underlying OS error.
        source: io::Error,
    },
    /// The compose file (or an edited snippet) is not valid YAML.
    Yaml(String),
    /// Invalid or unreadable configuration.
    Config(String),
    /// A service, file or other entity could not be found.
    NotFound(String),
    /// User supplied invalid input (bad service name, bad port, ...).
    Invalid(String),
    /// No usable editor, editor crashed, ...
    Editor(String),
    /// Server mode / socket / notification related failure.
    Server(String),
    /// The user cancelled an interactive operation.
    Cancelled,
}

impl DdfError {
    /// Build an [`DdfError::Io`] with context.
    pub fn io(context: impl Into<String>, source: io::Error) -> Self {
        Self::Io { context: context.into(), source }
    }

    /// Build a [`DdfError::NotFound`].
    pub fn not_found(msg: impl Into<String>) -> Self {
        Self::NotFound(msg.into())
    }

    /// Build a [`DdfError::Invalid`].
    pub fn invalid(msg: impl Into<String>) -> Self {
        Self::Invalid(msg.into())
    }

    /// Build a [`DdfError::Config`].
    pub fn config(msg: impl Into<String>) -> Self {
        Self::Config(msg.into())
    }

    /// Build a [`DdfError::Editor`].
    pub fn editor(msg: impl Into<String>) -> Self {
        Self::Editor(msg.into())
    }

    /// Build a [`DdfError::Server`].
    pub fn server(msg: impl Into<String>) -> Self {
        Self::Server(msg.into())
    }

    /// Process exit code for this error (`130` for user cancellation, like SIGINT).
    pub fn exit_code(&self) -> i32 {
        match self {
            Self::Cancelled => 130,
            _ => 1,
        }
    }
}

impl fmt::Display for DdfError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io { context, source } => write!(f, "{context}: {source}"),
            Self::Yaml(m)
            | Self::Config(m)
            | Self::NotFound(m)
            | Self::Invalid(m)
            | Self::Editor(m)
            | Self::Server(m) => f.write_str(m),
            Self::Cancelled => f.write_str("Operation cancelled by user."),
        }
    }
}

impl std::error::Error for DdfError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Io { source, .. } => Some(source),
            _ => None,
        }
    }
}

impl From<io::Error> for DdfError {
    fn from(e: io::Error) -> Self {
        Self::Io { context: "I/O error".to_string(), source: e }
    }
}

/// Extension trait to attach context to `io::Result`.
pub trait IoContext<T> {
    /// Attach a lazily-built context string.
    fn ctx<F: FnOnce() -> String>(self, f: F) -> Result<T>;
}

impl<T> IoContext<T> for io::Result<T> {
    fn ctx<F: FnOnce() -> String>(self, f: F) -> Result<T> {
        self.map_err(|e| DdfError::io(f(), e))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn display_and_exit_codes() {
        let e = DdfError::not_found("service 'x' not found");
        assert_eq!(e.to_string(), "service 'x' not found");
        assert_eq!(e.exit_code(), 1);
        assert_eq!(DdfError::Cancelled.exit_code(), 130);
    }

    #[test]
    fn io_context_is_included() {
        let r: io::Result<()> = Err(io::Error::new(io::ErrorKind::NotFound, "boom"));
        let e = r.ctx(|| "reading file".to_string()).unwrap_err();
        assert!(e.to_string().starts_with("reading file: "));
        assert!(std::error::Error::source(&e).is_some());
    }
}
