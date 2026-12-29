//! The error type shared by every HOSTRIX crate.
//!
//! An error has a [`ErrorKind`] (what went wrong, which the API turns into an
//! HTTP status) and can carry context added on its way up:
//!
//! ```
//! use hostrix_core::prelude::*;
//!
//! fn read(path: &str) -> HostrixResult<String> {
//!     std::fs::read_to_string(path).context(format!("reading {path}"))
//! }
//!
//! let err = read("/does/not/exist").unwrap_err();
//! assert_eq!(err.kind(), ErrorKind::NotFound);
//! assert!(err.to_string().starts_with("reading /does/not/exist: "));
//! ```

use std::fmt;

use thiserror::Error;

/// What kind of failure an error is, independently of where it happened.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ErrorKind {
    /// Reading or writing a file, a socket or a pipe failed.
    Io,
    /// The configuration is missing or invalid.
    Config,
    /// The input (a request, a manifest, a parameter) is invalid.
    InvalidInput,
    /// The caller is not authenticated.
    Unauthenticated,
    /// The caller is authenticated but not allowed to do this.
    PermissionDenied,
    /// The requested thing does not exist.
    NotFound,
    /// The thing already exists, or changed in the meantime.
    Conflict,
    /// A limit was reached (rate, quota, size).
    LimitExceeded,
    /// The operation took longer than allowed.
    Timeout,
    /// A dependency (GitHub, Docker…) is unavailable for now.
    Unavailable,
    /// The disk of the server is full: nothing more can be written until
    /// room is made.
    StorageFull,
    /// The operation was cancelled.
    Cancelled,
    /// The feature is not implemented yet.
    NotImplemented,
    /// A bug or an unexpected state.
    Internal,
}

impl ErrorKind {
    /// The HTTP status code the API answers with for this kind of error.
    pub const fn http_status(self) -> u16 {
        match self {
            ErrorKind::InvalidInput | ErrorKind::Config => 400,
            ErrorKind::Unauthenticated => 401,
            ErrorKind::PermissionDenied => 403,
            ErrorKind::NotFound => 404,
            ErrorKind::Conflict => 409,
            ErrorKind::LimitExceeded => 429,
            ErrorKind::Cancelled => 499,
            ErrorKind::NotImplemented => 501,
            ErrorKind::Unavailable => 503,
            ErrorKind::Timeout => 504,
            ErrorKind::StorageFull => 507,
            ErrorKind::Io | ErrorKind::Internal => 500,
        }
    }

    /// Whether trying again later may succeed.
    pub const fn is_retryable(self) -> bool {
        matches!(
            self,
            ErrorKind::Unavailable
                | ErrorKind::Timeout
                | ErrorKind::LimitExceeded
                | ErrorKind::Io
                | ErrorKind::StorageFull
        )
    }

    /// A stable, machine-readable name (`not_found`, `timeout`…), used in API errors.
    pub const fn code(self) -> &'static str {
        match self {
            ErrorKind::Io => "io",
            ErrorKind::Config => "config",
            ErrorKind::InvalidInput => "invalid_input",
            ErrorKind::Unauthenticated => "unauthenticated",
            ErrorKind::PermissionDenied => "permission_denied",
            ErrorKind::NotFound => "not_found",
            ErrorKind::Conflict => "conflict",
            ErrorKind::LimitExceeded => "limit_exceeded",
            ErrorKind::Timeout => "timeout",
            ErrorKind::Unavailable => "unavailable",
            ErrorKind::StorageFull => "storage_full",
            ErrorKind::Cancelled => "cancelled",
            ErrorKind::NotImplemented => "not_implemented",
            ErrorKind::Internal => "internal",
        }
    }
}

impl fmt::Display for ErrorKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.code())
    }
}

/// The error type of HOSTRIX.
#[derive(Debug, Error)]
pub enum HostrixError {
    /// A wrapped [`std::io::Error`].
    #[error("io error: {}", with_causes(.0))]
    Io(#[from] std::io::Error),
    /// The configuration is missing or invalid.
    #[error("config error: {0}")]
    Config(String),
    /// The input is invalid.
    #[error("invalid input: {0}")]
    InvalidInput(String),
    /// The caller is not authenticated.
    #[error("unauthenticated: {0}")]
    Unauthenticated(String),
    /// The caller is not allowed to do this.
    #[error("permission denied: {0}")]
    Permission(String),
    /// Something does not exist.
    #[error("{what} not found: {id}")]
    NotFound {
        /// What was looked for (`application`, `deployment`…).
        what: &'static str,
        /// Its identifier or name.
        id: String,
    },
    /// Something already exists or changed in the meantime.
    #[error("conflict: {0}")]
    Conflict(String),
    /// A limit was reached.
    #[error("limit exceeded: {0}")]
    LimitExceeded(String),
    /// The operation took too long.
    #[error("timed out: {0}")]
    Timeout(String),
    /// A dependency is unavailable for now.
    #[error("unavailable: {0}")]
    Unavailable(String),
    /// The disk of the server is full.
    #[error("the disk of the server is full: {0}")]
    StorageFull(String),
    /// The operation was cancelled.
    #[error("cancelled: {0}")]
    Cancelled(String),
    /// The feature is not implemented yet.
    #[error("not implemented: {0}")]
    NotImplemented(String),
    /// A bug or an unexpected state.
    #[error("internal error: {0}")]
    Other(String),
    /// An error with a sentence saying what was being done.
    #[error("{context}: {source}")]
    Context {
        /// What was being done.
        context: String,
        /// The error that happened.
        #[source]
        source: Box<HostrixError>,
    },
}

impl HostrixError {
    /// An internal error.
    pub fn other(msg: impl Into<String>) -> Self {
        HostrixError::Other(msg.into())
    }

    /// An invalid input.
    pub fn invalid(msg: impl Into<String>) -> Self {
        HostrixError::InvalidInput(msg.into())
    }

    /// Something that does not exist.
    pub fn not_found(what: &'static str, id: impl fmt::Display) -> Self {
        HostrixError::NotFound {
            what,
            id: id.to_string(),
        }
    }

    /// The kind of the error, through any context added to it.
    pub fn kind(&self) -> ErrorKind {
        match self {
            HostrixError::Io(e) => match e.kind() {
                std::io::ErrorKind::NotFound => ErrorKind::NotFound,
                std::io::ErrorKind::PermissionDenied => ErrorKind::PermissionDenied,
                std::io::ErrorKind::AlreadyExists => ErrorKind::Conflict,
                std::io::ErrorKind::TimedOut => ErrorKind::Timeout,
                std::io::ErrorKind::StorageFull | std::io::ErrorKind::QuotaExceeded => {
                    ErrorKind::StorageFull
                }
                std::io::ErrorKind::InvalidInput | std::io::ErrorKind::InvalidData => {
                    ErrorKind::InvalidInput
                }
                _ => ErrorKind::Io,
            },
            HostrixError::Config(_) => ErrorKind::Config,
            HostrixError::InvalidInput(_) => ErrorKind::InvalidInput,
            HostrixError::Unauthenticated(_) => ErrorKind::Unauthenticated,
            HostrixError::Permission(_) => ErrorKind::PermissionDenied,
            HostrixError::NotFound { .. } => ErrorKind::NotFound,
            HostrixError::Conflict(_) => ErrorKind::Conflict,
            HostrixError::LimitExceeded(_) => ErrorKind::LimitExceeded,
            HostrixError::Timeout(_) => ErrorKind::Timeout,
            HostrixError::Unavailable(_) => ErrorKind::Unavailable,
            HostrixError::StorageFull(_) => ErrorKind::StorageFull,
            HostrixError::Cancelled(_) => ErrorKind::Cancelled,
            HostrixError::NotImplemented(_) => ErrorKind::NotImplemented,
            HostrixError::Other(_) => ErrorKind::Internal,
            HostrixError::Context { source, .. } => source.kind(),
        }
    }

    /// The error with a sentence saying what was being done.
    pub fn context(self, context: impl Into<String>) -> Self {
        HostrixError::Context {
            context: context.into(),
            source: Box::new(self),
        }
    }

    /// The error under every context added to it.
    pub fn root(&self) -> &HostrixError {
        match self {
            HostrixError::Context { source, .. } => source.root(),
            other => other,
        }
    }
}

/// The `Result` of HOSTRIX.
pub type HostrixResult<T> = Result<T, HostrixError>;

/// Adds context to the errors of a `Result`.
pub trait ResultExt<T> {
    /// Says what was being done when the error happened.
    fn context(self, context: impl Into<String>) -> HostrixResult<T>;

    /// Like [`ResultExt::context`], with a sentence built only on error.
    fn with_context<C: Into<String>>(self, f: impl FnOnce() -> C) -> HostrixResult<T>;
}

impl<T, E: Into<HostrixError>> ResultExt<T> for Result<T, E> {
    fn context(self, context: impl Into<String>) -> HostrixResult<T> {
        self.map_err(|e| e.into().context(context))
    }

    fn with_context<C: Into<String>>(self, f: impl FnOnce() -> C) -> HostrixResult<T> {
        self.map_err(|e| e.into().context(f()))
    }
}

/// `error`, and why: an archive that cannot be unpacked says which file, and
/// only its cause says that the disk is full.
fn with_causes(error: &std::io::Error) -> String {
    let mut text = error.to_string();
    let mut cause = std::error::Error::source(error);
    while let Some(why) = cause {
        let said = why.to_string();
        if !text.contains(&said) {
            text.push_str(": ");
            text.push_str(&said);
        }
        cause = why.source();
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn context_keeps_the_kind_and_reads_well() {
        let err = HostrixError::not_found("application", "shop")
            .context("loading the release")
            .context("deploying shop");
        assert_eq!(err.kind(), ErrorKind::NotFound);
        assert_eq!(
            err.to_string(),
            "deploying shop: loading the release: application not found: shop"
        );
        assert!(matches!(err.root(), HostrixError::NotFound { .. }));
    }

    #[test]
    fn io_errors_map_to_kinds() {
        let err: HostrixError = std::io::Error::from(std::io::ErrorKind::NotFound).into();
        assert_eq!(err.kind(), ErrorKind::NotFound);
        let err: HostrixError = std::io::Error::other("disk").into();
        assert_eq!(err.kind(), ErrorKind::Io);
        assert!(err.kind().is_retryable());
    }

    #[test]
    fn kinds_have_statuses_and_codes() {
        assert_eq!(ErrorKind::NotFound.http_status(), 404);
        assert_eq!(ErrorKind::Unavailable.http_status(), 503);
        assert_eq!(ErrorKind::PermissionDenied.code(), "permission_denied");
        assert!(!ErrorKind::InvalidInput.is_retryable());
        assert_eq!(ErrorKind::StorageFull.http_status(), 507);
        assert_eq!(ErrorKind::StorageFull.code(), "storage_full");
        assert!(ErrorKind::StorageFull.is_retryable());
        let full: HostrixError = std::io::Error::from(std::io::ErrorKind::StorageFull).into();
        assert_eq!(full.kind(), ErrorKind::StorageFull);
        let quota: HostrixError = std::io::Error::from(std::io::ErrorKind::QuotaExceeded).into();
        assert_eq!(quota.kind(), ErrorKind::StorageFull);
    }

    #[test]
    fn result_ext_adds_context_lazily() {
        let r: Result<(), std::io::Error> = Err(std::io::Error::other("boom"));
        let err = r.with_context(|| "writing the manifest").unwrap_err();
        assert_eq!(err.to_string(), "writing the manifest: io error: boom");
    }

    #[test]
    fn an_io_error_says_its_cause() {
        #[derive(Debug, thiserror::Error)]
        #[error("failed to unpack `java`")]
        struct Unpack(#[source] std::io::Error);

        let full = std::io::Error::from(std::io::ErrorKind::StorageFull);
        let why = full.to_string();
        let error = HostrixError::from(std::io::Error::other(Unpack(full)));
        assert_eq!(
            error.to_string(),
            format!("io error: failed to unpack `java`: {why}")
        );
    }
}
