use std::io;

/// Errors from downloads and file parsing.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum Error {
    #[error("could not reach {url}: {reason}")]
    Network { url: String, reason: String },
    #[error("{url} answered with HTTP status {code}")]
    Status { url: String, code: u16 },
    #[error("refusing to download {url}: {reason}")]
    UrlRefused { url: String, reason: &'static str },
    #[error("{what} is larger than the {limit} byte limit")]
    TooLarge { what: String, limit: u64 },
    #[error("{what}: expected {expected} bytes, got {actual}")]
    SizeMismatch {
        what: String,
        expected: u64,
        actual: u64,
    },
    #[error("{what}: expected {expected}, got {actual}")]
    Mismatch {
        what: &'static str,
        expected: String,
        actual: String,
    },
    #[error("could not read {what}: {reason}")]
    Parse { what: &'static str, reason: String },
    #[error("not found: {0}")]
    NotFound(String),
    #[error("cancelled")]
    Cancelled,
    #[error(transparent)]
    Io(#[from] io::Error),
}

impl Error {
    pub(crate) fn parse(what: &'static str, reason: impl ToString) -> Self {
        Error::Parse {
            what,
            reason: reason.to_string(),
        }
    }
}
