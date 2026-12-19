//! Central error type for the whole Hostrix workspace.

use thiserror::Error;

/// The unified error type used across all Hostrix crates.
#[derive(Debug, Error)]
pub enum HostrixError {
    /// A wrapped [`std::io::Error`].
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
    /// A configuration-related error.
    #[error("config error: {0}")]
    Config(String),
    /// A permission/authorization error.
    #[error("permission denied: {0}")]
    Permission(String),
    /// A not-yet-implemented feature.
    #[error("not implemented: {0}")]
    NotImplemented(String),
    /// A generic internal error with a message.
    #[error("internal error: {0}")]
    Other(String),
}

impl HostrixError {
    /// Convenience constructor for the [`HostrixError::Other`] variant.
    pub fn other(msg: impl Into<String>) -> Self {
        HostrixError::Other(msg.into())
    }
}

/// The canonical `Result` alias used throughout Hostrix.
pub type HostrixResult<T> = Result<T, HostrixError>;
