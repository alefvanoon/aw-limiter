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

pub type Result<T> = std::result::Result<T, Error>;
