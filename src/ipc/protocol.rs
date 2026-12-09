use crate::{
    desktop::capabilities::Capabilities,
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
}

impl Reply {
    pub fn success(id: u64, data: ReplyData) -> Self {
        Self {
            version: PROTOCOL_VERSION,
            id,
            ok: true,
            data: Some(data),
            error: None,
        }
    }

    pub fn failure(id: u64, error: impl Into<String>) -> Self {
        Self {
            version: PROTOCOL_VERSION,
            id,
            ok: false,
            data: None,
            error: Some(error.into()),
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
    Stopping,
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
