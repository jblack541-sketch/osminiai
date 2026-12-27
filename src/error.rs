use thiserror::Error;

pub type Result<T> = std::result::Result<T, OsMiniError>;

#[derive(Debug, Error)]
pub enum OsMiniError {
    #[error("{0}")]
    BrowserInput(serde_json::Value),
    #[error("{0}")]
    Message(String),

    #[error("not found: {0}")]
    NotFound(String),

    #[error("permission denied: {0}")]
    Permission(String),

    #[error("path escapes workspace: {0}")]
    PathEscape(String),

    #[error("policy violation: {0}")]
    Policy(String),

    #[error("timeout after {0} ms")]
    Timeout(u64),

    #[error("fuel exhausted")]
    OutOfFuel,

    #[error("limit exceeded: {0}")]
    Limit(String),

    #[error("invalid argument: {0}")]
    Invalid(String),

    #[error("conflict: {0}")]
    Conflict(String),

    #[error("cancelled")]
    Cancelled,

    #[error(transparent)]
    Io(#[from] std::io::Error),

    #[error(transparent)]
    Json(#[from] serde_json::Error),

    #[error(transparent)]
    Http(#[from] reqwest::Error),

    #[error("{0}")]
    Wasm(String),

    #[error("{0}")]
    Other(String),
}

impl OsMiniError {
    pub fn msg(msg: impl Into<String>) -> Self {
        Self::Message(msg.into())
    }
}

impl From<walkdir::Error> for OsMiniError {
    fn from(value: walkdir::Error) -> Self {
        Self::Other(value.to_string())
    }
}

impl From<globset::Error> for OsMiniError {
    fn from(value: globset::Error) -> Self {
        Self::Invalid(value.to_string())
    }
}

impl From<wasmi::Error> for OsMiniError {
    fn from(value: wasmi::Error) -> Self {
        if matches!(value.as_trap_code(), Some(wasmi::TrapCode::OutOfFuel)) {
            Self::OutOfFuel
        } else {
            Self::Wasm(value.to_string())
        }
    }
}
