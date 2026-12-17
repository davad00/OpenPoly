use openpoly_core::CoreError;
use openpoly_fileops::FileOpError;
use openpoly_index::IndexError;
use thiserror::Error;

#[derive(Debug, Error)]
pub enum BackendError {
    #[error("{0}")]
    InvalidRequest(String),
    #[error("{0}")]
    InvalidPreference(String),
    #[error("Session ID is not registered")]
    UnknownSession,
    #[error("{0}")]
    Conflict(String),
    #[error("{0}")]
    NotImplemented(String),
    #[error("{0}")]
    SemanticUnavailable(String),
    #[error("{0}")]
    NotFound(String),
    #[error("{0}")]
    FileOp(#[from] FileOpError),
    #[error("{0}")]
    Index(IndexError),
    #[error("{0}")]
    Internal(String),
    /// Tray at its cap; rendered as the fail envelope with `results.user_message`.
    #[error("{0}")]
    TrayFull(String),
    #[error("{0}")]
    Install(String),
}

impl From<openpoly_dcc::TrayError> for BackendError {
    fn from(e: openpoly_dcc::TrayError) -> Self {
        match e {
            openpoly_dcc::TrayError::TrayFull => Self::TrayFull(e.to_string()),
            openpoly_dcc::TrayError::NotFound(_) => Self::NotFound(e.to_string()),
            openpoly_dcc::TrayError::Index(i) => i.into(),
        }
    }
}

impl From<openpoly_dcc::InstallError> for BackendError {
    fn from(e: openpoly_dcc::InstallError) -> Self {
        match e {
            openpoly_dcc::InstallError::Io(_) => Self::Internal(e.to_string()),
            other => Self::Install(other.to_string()),
        }
    }
}

impl From<IndexError> for BackendError {
    fn from(e: IndexError) -> Self {
        match e {
            IndexError::InvalidRequest(m) => Self::InvalidRequest(m),
            IndexError::NotFound(m) => Self::NotFound(m),
            other => Self::Index(other),
        }
    }
}

impl From<CoreError> for BackendError {
    fn from(e: CoreError) -> Self {
        match e {
            CoreError::InvalidPreference(m) => Self::InvalidPreference(m),
            CoreError::InvalidRequest(m) => Self::InvalidRequest(m),
            other => Self::Internal(other.to_string()),
        }
    }
}

impl BackendError {
    pub fn status_code(&self) -> u16 {
        match self {
            Self::InvalidRequest(_) | Self::InvalidPreference(_) | Self::SemanticUnavailable(_) => 422,
            Self::UnknownSession => 401,
            Self::Conflict(_) => 409,
            Self::NotImplemented(_) => 501,
            Self::TrayFull(_) => 200,
            Self::Install(_) => 422,
            Self::NotFound(_) => 404,
            Self::FileOp(FileOpError::NotFound(_)) => 404,
            Self::FileOp(FileOpError::InvalidName(_) | FileOpError::Exists(_) | FileOpError::IntoItself) => 422,
            Self::FileOp(FileOpError::PermissionDenied(_)) => 403,
            Self::FileOp(_) | Self::Index(_) | Self::Internal(_) => 500,
        }
    }

    pub fn error_code(&self) -> &'static str {
        match self {
            Self::InvalidRequest(_) => "invalid_request",
            Self::InvalidPreference(_) => "invalid_preference",
            Self::UnknownSession => "unknown_session",
            Self::Conflict(_) => "conflict",
            Self::NotImplemented(_) => "not_implemented",
            Self::TrayFull(_) => "tray_full",
            Self::Install(_) => "install_failed",
            Self::SemanticUnavailable(_) => "semantic_unavailable",
            Self::NotFound(_) => "not_found",
            Self::FileOp(FileOpError::NotFound(_)) => "not_found",
            Self::FileOp(FileOpError::InvalidName(_) | FileOpError::Exists(_) | FileOpError::IntoItself) => "invalid_request",
            Self::FileOp(FileOpError::PermissionDenied(_)) => "permission_denied",
            Self::FileOp(_) | Self::Index(_) | Self::Internal(_) => "server_error",
        }
    }
}
