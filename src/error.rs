use std::fmt;

#[derive(Debug)]
pub enum Error {
    Io(std::io::Error),
    /// Checksum mismatch or structurally invalid on-disk data.
    Corruption(String),
    /// Every cache frame is pinned; nothing can be evicted.
    CacheFull,
    /// Caller misuse (bad page id, bad argument).
    Invalid(String),
    /// Syntax error or unsupported syntax, with 0-based byte offset into the SQL text.
    Parse { pos: usize, msg: String },
    /// Semantic SQL error (unknown table/column, wrong arity, ...).
    Sql(String),
    /// PRIMARY KEY / UNIQUE / NOT NULL / type violation.
    Constraint(String),
    /// Write-write conflict or writer already active: the transaction is aborted.
    Conflict(String),
}

pub type Result<T> = std::result::Result<T, Error>;

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::Io(e) => write!(f, "io error: {e}"),
            Error::Corruption(s) => write!(f, "corruption: {s}"),
            Error::CacheFull => write!(f, "page cache full: all pages pinned"),
            Error::Invalid(s) => write!(f, "invalid: {s}"),
            Error::Parse { pos, msg } => write!(f, "syntax error at position {pos}: {msg}"),
            Error::Sql(s) => write!(f, "error: {s}"),
            Error::Constraint(s) => write!(f, "constraint failed: {s}"),
            Error::Conflict(s) => write!(f, "conflict: {s}"),
        }
    }
}

impl std::error::Error for Error {}

impl From<std::io::Error> for Error {
    fn from(e: std::io::Error) -> Self {
        Error::Io(e)
    }
}
