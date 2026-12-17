use thiserror::Error;

#[derive(Debug, Error)]
pub enum CoreError {
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
    #[error("json error: {0}")]
    Json(#[from] serde_json::Error),
    #[error("invalid preference: {0}")]
    InvalidPreference(String),
    #[error("invalid request: {0}")]
    InvalidRequest(String),
    #[error("settings error: {0}")]
    Settings(String),
}
