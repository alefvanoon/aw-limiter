use crate::{
    desktop::{
        capabilities::Capabilities,
        model::{Window, WindowEvent},
    },
    error::{Error, Result},
};
use serde::{Deserialize, Serialize};
use tokio::io::{AsyncRead, AsyncReadExt};

pub const PROTOCOL_VERSION: u16 = 1;
pub const MAX_MESSAGE_BYTES: usize = 64 * 1024;

pub async fn read_bounded_line<R: AsyncRead + Unpin>(reader: &mut R) -> Result<Vec<u8>> {
    let mut line = Vec::new();
    loop {
        let byte = reader.read_u8().await?;
        if byte == b'\n' {
            return Ok(line);
        }
        if line.len() == MAX_MESSAGE_BYTES {
            return Err(Error::Protocol(format!(
                "message size exceeds {MAX_MESSAGE_BYTES} bytes"
            )));
        }
        line.push(byte);
    }
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct Request {
    pub version: u16,
    pub id: u64,
    pub command: Command,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(tag = "command", rename_all = "snake_case")]
pub enum Command {
    Block { app: String },
    Unblock { app: String },
    SetFocus { enabled: bool },
    Blocked,
    PolicyStatus,
    DashboardUrl,
    Status,
    DesktopWindows,
    DesktopFocused,
    SubscribeDesktopEvents,
    SubscribeWebsiteRules,
    Stop,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Reply {
    pub version: u16,
    pub id: u64,
    pub ok: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub data: Option<ReplyData>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error_code: Option<ReplyErrorCode>,
}

/// Machine-readable error kind for CLI behavior and diagnostics.
///
/// This field is optional so clients can continue to read replies from older
/// version-1 daemons. New clients preserve valid legacy failure text as an
/// untyped remote error.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReplyErrorCode {
    UnsupportedDesktop,
    BackendUnavailable,
    MissingGnomeExtension,
    MissingKWinScript,
    UnsupportedOperation,
    InvalidWindowId,
    WindowGone,
    Config,
    Backend,
    DaemonUnavailable,
    Protocol,
    ActivityWatchUnavailable,
    ActivityWatchResponse,
    ActivityWatchBucketNotFound,
    ActivityWatchBucketAmbiguous,
    BudgetPeriod,
    Io,
    Remote,
}

impl From<&Error> for ReplyErrorCode {
    fn from(error: &Error) -> Self {
        match error {
            Error::UnsupportedDesktop(_) => Self::UnsupportedDesktop,
            Error::BackendUnavailable(_) => Self::BackendUnavailable,
            Error::MissingGnomeExtension => Self::MissingGnomeExtension,
            Error::MissingKWinScript => Self::MissingKWinScript,
            Error::UnsupportedOperation(_) => Self::UnsupportedOperation,
            Error::InvalidWindowId(_) => Self::InvalidWindowId,
            Error::WindowGone(_) => Self::WindowGone,
            Error::Config(_) => Self::Config,
            Error::Backend(_) => Self::Backend,
            Error::DaemonUnavailable(_) => Self::DaemonUnavailable,
            Error::Protocol(_) => Self::Protocol,
            Error::ActivityWatchUnavailable(_) => Self::ActivityWatchUnavailable,
            Error::ActivityWatchResponse(_) | Error::ActivityWatchResponseTooLarge { .. } => {
                Self::ActivityWatchResponse
            }
            Error::ActivityWatchBucketNotFound(_) => Self::ActivityWatchBucketNotFound,
            Error::ActivityWatchBucketAmbiguous => Self::ActivityWatchBucketAmbiguous,
            Error::BudgetPeriod(_) => Self::BudgetPeriod,
            Error::Io(_) => Self::Io,
            Error::Json(_) | Error::Remote(_) => Self::Remote,
        }
    }
}

impl ReplyErrorCode {
    pub(crate) fn into_error(self, message: String) -> Error {
        match self {
            Self::UnsupportedDesktop => Error::UnsupportedDesktop(message),
            Self::BackendUnavailable => Error::BackendUnavailable(message),
            Self::MissingGnomeExtension => Error::MissingGnomeExtension,
            Self::MissingKWinScript => Error::MissingKWinScript,
            Self::UnsupportedOperation => Error::UnsupportedOperation(message),
            Self::InvalidWindowId => Error::InvalidWindowId(message),
            Self::WindowGone => Error::WindowGone(message),
            Self::Config => Error::Config(message),
            Self::Backend => Error::Backend(message),
            Self::DaemonUnavailable => Error::DaemonUnavailable(message.into()),
            Self::Protocol => Error::Protocol(message),
            Self::ActivityWatchUnavailable => Error::ActivityWatchUnavailable(message),
            Self::ActivityWatchResponse => Error::ActivityWatchResponse(message),
            Self::ActivityWatchBucketNotFound => Error::ActivityWatchBucketNotFound(message),
            Self::ActivityWatchBucketAmbiguous => Error::ActivityWatchBucketAmbiguous,
            Self::BudgetPeriod => Error::BudgetPeriod(message),
            Self::Io => Error::Io(std::io::Error::other(message)),
            Self::Remote => Error::Remote(message),
        }
    }
}

impl Reply {
    pub fn success(id: u64, data: ReplyData) -> Self {
        Self {
            version: PROTOCOL_VERSION,
            id,
            ok: true,
            data: Some(data),
            error: None,
            error_code: None,
        }
    }

    pub fn failure(id: u64, error: impl Into<String>) -> Self {
        Self {
            version: PROTOCOL_VERSION,
            id,
            ok: false,
            data: None,
            error: Some(error.into()),
            error_code: Some(ReplyErrorCode::Remote),
        }
    }

    pub fn failure_with_error(id: u64, error: &Error) -> Self {
        Self {
            version: PROTOCOL_VERSION,
            id,
            ok: false,
            data: None,
            error: Some(error.ipc_message()),
            error_code: Some(ReplyErrorCode::from(error)),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ReplyData {
    Restricted {
        count: usize,
    },
    Restored {
        count: usize,
    },
    Blocked {
        applications: Vec<String>,
    },
    PolicyStatus {
        focus_enabled: bool,
        focus_apps: Vec<String>,
        budget_monitor_enabled: bool,
        budget_monitor_healthy: bool,
        budget_blocked: Vec<String>,
    },
    DashboardUrl {
        url: String,
    },
    Status {
        backend: String,
        healthy: bool,
        capabilities: Capabilities,
        blocked: Vec<String>,
    },
    DesktopWindows {
        windows: Vec<Window>,
    },
    DesktopFocused {
        window: Option<Window>,
    },
    DesktopEventSubscription,
    Stopping,
}

/// A framed event delivered after the daemon acknowledges a desktop watch
/// subscription. `Lagged` makes bounded broadcast backpressure visible.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum DesktopEventMessage {
    Event { event: Box<WindowEvent> },
    Lagged { skipped: u64 },
}

pub fn encode_request_frame(request: &Request) -> Result<Vec<u8>> {
    if request.version != PROTOCOL_VERSION {
        return Err(Error::Protocol(format!(
            "unsupported protocol version {}",
            request.version
        )));
    }
    validate_command(&request.command)?;
    let mut encoded = serde_json::to_vec(request)?;
    if encoded.len() > MAX_MESSAGE_BYTES {
        return Err(Error::Protocol(format!(
            "message size {} exceeds limit",
            encoded.len()
        )));
    }
    encoded.push(b'\n');
    Ok(encoded)
}

pub fn decode_request_frame(frame: &[u8]) -> Result<Request> {
    if frame.len() > MAX_MESSAGE_BYTES + 1 {
        return Err(Error::Protocol(format!(
            "message size {} exceeds limit",
            frame.len()
        )));
    }
    let payload = frame.strip_suffix(b"\n").unwrap_or(frame);
    if payload.len() > MAX_MESSAGE_BYTES {
        return Err(Error::Protocol(format!(
            "message size {} exceeds limit",
            payload.len()
        )));
    }
    if payload.is_empty() {
        return Err(Error::Protocol("empty request".into()));
    }
    let request: Request = serde_json::from_slice(payload)?;
    if request.version != PROTOCOL_VERSION {
        return Err(Error::Protocol(format!(
            "unsupported protocol version {}",
            request.version
        )));
    }
    validate_command(&request.command)?;
    Ok(request)
}

pub fn encode_reply_frame(reply: &Reply) -> Result<Vec<u8>> {
    let mut encoded = serde_json::to_vec(reply)?;
    if encoded.len() > MAX_MESSAGE_BYTES {
        return Err(Error::Protocol(format!(
            "reply size {} exceeds limit",
            encoded.len()
        )));
    }
    encoded.push(b'\n');
    Ok(encoded)
}

pub fn decode_reply_frame(frame: &[u8]) -> Result<Reply> {
    if frame.len() > MAX_MESSAGE_BYTES + 1 {
        return Err(Error::Protocol(format!(
            "reply size {} exceeds limit",
            frame.len()
        )));
    }
    let payload = frame.strip_suffix(b"\n").unwrap_or(frame);
    let reply: Reply = serde_json::from_slice(payload)?;
    if reply.version != PROTOCOL_VERSION {
        return Err(Error::Protocol(format!(
            "unsupported protocol version {}",
            reply.version
        )));
    }
    Ok(reply)
}

fn validate_command(command: &Command) -> Result<()> {
    let app = match command {
        Command::Block { app } | Command::Unblock { app } => Some(app),
        Command::Blocked
        | Command::PolicyStatus
        | Command::DashboardUrl
        | Command::DesktopWindows
        | Command::DesktopFocused
        | Command::SubscribeDesktopEvents
        | Command::SetFocus { .. }
        | Command::Status
        | Command::SubscribeWebsiteRules
        | Command::Stop => None,
    };
    if app.is_some_and(|app| app.trim().is_empty()) {
        return Err(Error::Protocol("application name must not be empty".into()));
    }
    Ok(())
}

pub fn status_data(
    backend: &str,
    healthy: bool,
    capabilities: Capabilities,
    blocked: Vec<String>,
) -> ReplyData {
    ReplyData::Status {
        backend: backend.to_owned(),
        healthy,
        capabilities,
        blocked,
    }
}
