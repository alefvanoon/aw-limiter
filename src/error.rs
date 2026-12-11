use std::{io, path::PathBuf};

use thiserror::Error;

#[derive(Debug, Error)]
pub enum Error {
    #[error("unsupported desktop environment: {0}")]
    UnsupportedDesktop(String),
    #[error("desktop backend is unavailable: {0}")]
    BackendUnavailable(String),
    #[error("GNOME Shell extension is missing or unavailable")]
    MissingGnomeExtension,
    #[error("KWin scripting bridge is unavailable")]
    MissingKWinScript,
    #[error("desktop backend operation is unsupported: {0}")]
    UnsupportedOperation(String),
    #[error("invalid window identifier: {0}")]
    InvalidWindowId(String),
    #[error("window no longer exists: {0}")]
    WindowGone(String),
    #[error("configuration error: {0}")]
    Config(String),
    #[error("desktop IPC failed: {0}")]
    Backend(String),
    #[error("daemon is not available at {0}")]
    DaemonUnavailable(PathBuf),
    #[error("invalid daemon protocol message: {0}")]
    Protocol(String),
    #[error("ActivityWatch server is unavailable: {0}")]
    ActivityWatchUnavailable(String),
    #[error("invalid response from ActivityWatch: {0}")]
    ActivityWatchResponse(String),
    #[error("ActivityWatch response from {endpoint} exceeded the {limit_bytes} byte limit")]
    ActivityWatchResponseTooLarge {
        endpoint: String,
        limit_bytes: usize,
    },
    #[error("{0}")]
    Remote(String),
    #[error("ActivityWatch window bucket was not found: {0}")]
    ActivityWatchBucketNotFound(String),
    #[error(
        "ActivityWatch window bucket discovery is ambiguous; choose a bucket in dashboard Settings"
    )]
    ActivityWatchBucketAmbiguous,
    #[error("could not determine local budget period: {0}")]
    BudgetPeriod(String),
    #[error("I/O error: {0}")]
    Io(#[from] io::Error),
    #[error("JSON error: {0}")]
    Json(#[from] serde_json::Error),
}

impl Error {
    pub(crate) fn ipc_message(&self) -> String {
        match self {
            Self::UnsupportedDesktop(message)
            | Self::BackendUnavailable(message)
            | Self::UnsupportedOperation(message)
            | Self::InvalidWindowId(message)
            | Self::WindowGone(message)
            | Self::Config(message)
            | Self::Backend(message)
            | Self::Protocol(message)
            | Self::ActivityWatchUnavailable(message)
            | Self::ActivityWatchResponse(message)
            | Self::ActivityWatchBucketNotFound(message)
            | Self::BudgetPeriod(message)
            | Self::Remote(message) => message.clone(),
            Self::MissingGnomeExtension
            | Self::MissingKWinScript
            | Self::ActivityWatchBucketAmbiguous
            | Self::ActivityWatchResponseTooLarge { .. } => self.to_string(),
            Self::DaemonUnavailable(path) => path.display().to_string(),
            Self::Io(error) => error.to_string(),
            Self::Json(error) => error.to_string(),
        }
    }
}

pub type Result<T> = std::result::Result<T, Error>;
