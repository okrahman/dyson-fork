//! One error type for every ledger operation. Each variant maps to one HTTP
//! status ([`LedgerError::status`]) so the router needs no knowledge of the
//! ledger's rules. Another user's investigation and an ID that does not
//! exist are both [`LedgerError::NotFound`]; nothing distinguishes them.

use std::fmt;

/// Which ledger quota a write would exceed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum QuotaScope {
    /// 32 MiB of segments in one investigation.
    Investigation,
    /// 128 MiB of ledger on this VM.
    Root,
}

impl fmt::Display for QuotaScope {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Investigation => "investigation",
            Self::Root => "ledger",
        })
    }
}

#[derive(Debug, thiserror::Error)]
pub enum LedgerError {
    /// No such investigation, event, target or finding visible to the
    /// viewer (404). Also another user's.
    #[error("not found")]
    NotFound,
    /// The request is malformed or names something it may not (400).
    #[error("{0}")]
    Invalid(String),
    /// The actor may not write this (403).
    #[error("{0}")]
    Forbidden(String),
    /// The write conflicts with the record, e.g. a finding key that exists (409).
    #[error("{0}")]
    Conflict(String),
    /// The gate is closed: the ledger accepts no write yet (409).
    #[error("the board is read-only: {0}")]
    ReadOnly(String),
    /// Over a size limit: body, line or refs (413).
    #[error("{0}")]
    TooLarge(String),
    /// The capability's write budget is spent (429).
    #[error("write budget exhausted")]
    BudgetExhausted,
    /// Over a per-kind limit, e.g. an attachment's run requests (429).
    #[error("{0}")]
    Limited(String),
    /// Over a ledger quota (507). Nothing is dropped or pruned.
    #[error("ledger quota exceeded ({0})")]
    QuotaExceeded(QuotaScope),
    #[error("ledger I/O: {0}")]
    Io(#[from] std::io::Error),
    #[error("ledger index: {0}")]
    Index(#[from] sqlx::Error),
}

impl LedgerError {
    /// The HTTP status the router answers with.
    pub fn status(&self) -> u16 {
        match self {
            Self::NotFound => 404,
            Self::Invalid(_) => 400,
            Self::Forbidden(_) => 403,
            Self::Conflict(_) | Self::ReadOnly(_) => 409,
            Self::TooLarge(_) => 413,
            Self::BudgetExhausted | Self::Limited(_) => 429,
            Self::QuotaExceeded(_) => 507,
            Self::Io(_) | Self::Index(_) => 500,
        }
    }

    pub(crate) fn invalid(message: impl Into<String>) -> Self {
        Self::Invalid(message.into())
    }

    pub(crate) fn forbidden(message: impl Into<String>) -> Self {
        Self::Forbidden(message.into())
    }
}

impl From<serde_json::Error> for LedgerError {
    fn from(error: serde_json::Error) -> Self {
        Self::Io(error.into())
    }
}

pub type Result<T, E = LedgerError> = std::result::Result<T, E>;
