use std::{path::PathBuf, time::Duration};

use async_trait::async_trait;
use serde::Deserialize;
use serde_json::{Value, json};
use tokio::{
    io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt},
    net::UnixStream,
    sync::Mutex,
    time::timeout,
};
use uuid::Uuid;
use x11rb::{
    connection::Connection,
    protocol::xproto::{
        AtomEnum, ClientMessageEvent, ConnectionExt as X11ConnectionExt, EventMask,
    },
};

use crate::{
    desktop::{
        backend::{DesktopBackend, RestrictionReceipt, RestrictionStrategy, WindowEventStream},
        capabilities::Capabilities,
        detection::BackendKind,
        model::{Window, WindowEvent, WindowId},
    },
    error::{Error, Result},
};

const MAGIC: &[u8; 6] = b"i3-ipc";
const GET_VERSION: u32 = 7;
const GET_TREE: u32 = 4;
const RUN_COMMAND: u32 = 0;
const SUBSCRIBE: u32 = 2;
const EVENT_WINDOW: u32 = 3;
const EVENT_SHUTDOWN: u32 = 6;
pub const MAX_IPC_FRAME: usize = 8 * 1024 * 1024;
const EVENT_QUEUE_CAPACITY: usize = 128;
const IPC_TIMEOUT: Duration = Duration::from_secs(3);

pub struct I3SwayBackend {
    path: PathBuf,
    kind: BackendKind,
    session_id: String,
    command_stream: Mutex<UnixStream>,
}

#[derive(Deserialize)]
struct VersionReply {
    #[serde(default)]
    variant: Option<String>,
}

#[derive(Deserialize)]
struct CommandReply {
    success: bool,
    #[serde(default)]
    error: Option<String>,
}

impl I3SwayBackend {
    pub fn kind(&self) -> BackendKind {
        self.kind
    }

    pub async fn connect(path: PathBuf, expected: BackendKind) -> Result<Self> {
        let mut stream = connect_socket(&path).await?;
        let (_, payload) = request_with_timeout(&mut stream, GET_VERSION, &[]).await?;
        let version: VersionReply = serde_json::from_slice(&payload)?;
        let kind = version_kind(version.variant.as_deref())?;
        if expected != BackendKind::Auto && expected != kind {
            return Err(Error::BackendUnavailable(format!(
                "requested {} but socket belongs to {}",
                expected.as_str(),
                kind.as_str()
            )));
        }
        Ok(Self {
            path,
            kind,
            session_id: Uuid::new_v4().to_string(),
            command_stream: Mutex::new(stream),
        })
    }

    pub fn from_version(path: PathBuf, variant: &str, stream: UnixStream) -> Result<Self> {
        let kind = match variant.to_lowercase().as_str() {
            "i3" => BackendKind::I3,
            "sway" => BackendKind::Sway,
            other => {
                return Err(Error::BackendUnavailable(format!(
                    "unknown IPC variant `{other}`"
                )));
            }
        };
        Ok(Self {
            path,
            kind,
            session_id: Uuid::new_v4().to_string(),
            command_stream: Mutex::new(stream),
        })
    }

    async fn command(&self, command: &str) -> Result<Vec<CommandReply>> {
        let mut stream = self.command_stream.lock().await;
        let (_, response) =
            request_with_timeout(&mut *stream, RUN_COMMAND, command.as_bytes()).await?;
        let replies: Vec<CommandReply> = serde_json::from_slice(&response)?;
        if let Some(failed) = replies.iter().find(|reply| !reply.success) {
            return Err(Error::Backend(
                failed
                    .error
                    .clone()
                    .unwrap_or_else(|| "window command failed".into()),
            ));
        }
        Ok(replies)
    }

    async fn tree(&self) -> Result<Value> {
        let mut stream = self.command_stream.lock().await;
        let (_, payload) = request_with_timeout(&mut *stream, GET_TREE, &[]).await?;
        Ok(serde_json::from_slice(&payload)?)
    }

    fn parse_id(&self, id: &WindowId) -> Result<u64> {
        let prefix = format!("{}:{}:", self.kind.as_str(), self.session_id);
        let raw = id
            .as_str()
            .strip_prefix(&prefix)
            .ok_or_else(|| Error::InvalidWindowId(id.to_string()))?;
        raw.parse()
            .map_err(|_| Error::InvalidWindowId(id.to_string()))
    }
}

#[async_trait]
impl DesktopBackend for I3SwayBackend {
    fn name(&self) -> &'static str {
        self.kind.as_str()
    }

    fn capabilities(&self) -> Capabilities {
        Capabilities {
            list_windows: true,
            focused_window: true,
            window_events: true,
            hide: true,
            minimize: false,
            restore: true,
            close: true,
        }
    }

    async fn health_check(&self) -> Result<()> {
        let mut stream = connect_socket(&self.path).await?;
        let (_, payload) = request_with_timeout(&mut stream, GET_VERSION, &[]).await?;
        let version: VersionReply = serde_json::from_slice(&payload)?;
        if version_kind(version.variant.as_deref())? == self.kind {
            Ok(())
        } else {
            Err(Error::BackendUnavailable(
                "i3 IPC backend changed since connection".into(),
            ))
        }
    }

    async fn list_windows(&self) -> Result<Vec<Window>> {
        let tree = self.tree().await?;
        parse_tree(&tree, &self.session_id, self.kind.as_str())
    }

    async fn focused_window(&self) -> Result<Option<Window>> {
        Ok(self
            .list_windows()
            .await?
            .into_iter()
            .find(|window| window.focused))
    }

    async fn subscribe(&self) -> Result<WindowEventStream> {
        let mut stream = connect_socket(&self.path).await?;
        let subscriptions = serde_json::to_vec(&["window", "shutdown"])?;
        let (_, response) = request_with_timeout(&mut stream, SUBSCRIBE, &subscriptions).await?;
        let reply: Value = serde_json::from_slice(&response)?;
        if reply.get("success").and_then(Value::as_bool) != Some(true) {
            return Err(Error::Backend("i3 IPC rejected event subscription".into()));
        }

        let session_id = self.session_id.clone();
        let backend_name = self.kind.as_str().to_owned();
        let (sender, receiver) = tokio::sync::mpsc::channel(EVENT_QUEUE_CAPACITY);
        tokio::spawn(async move {
            loop {
                let message = read_message(&mut stream).await;
                let Ok((message_type, payload)) = message else {
                    let _ = sender.send(WindowEvent::BackendDisconnected).await;
                    break;
                };
                let event_type = message_type & 0x7fff_ffff;
                if message_type & 0x8000_0000 == 0 {
                    continue;
                }
                if event_type == EVENT_WINDOW {
                    if let Ok(value) = serde_json::from_slice::<Value>(&payload) {
                        if let Some(event) = parse_window_event(&value, &session_id, &backend_name)
                        {
                            if sender.send(event).await.is_err() {
                                break;
                            }
                        }
                    }
                } else if event_type == EVENT_SHUTDOWN {
                    let _ = sender.send(WindowEvent::BackendDisconnected).await;
                    break;
                }
            }
        });
        Ok(receiver)
    }

    async fn restrict_window(
        &self,
        id: &WindowId,
        strategy: RestrictionStrategy,
    ) -> Result<RestrictionReceipt> {
        let target = self.parse_id(id)?;
        let window = self
            .list_windows()
            .await?
            .into_iter()
            .find(|window| &window.id == id)
            .ok_or_else(|| Error::WindowGone(id.to_string()))?;
        if window.scratchpad {
            if window.managed_hidden {
                let workspace = window
                    .workspace
                    .as_deref()
                    .filter(|value| !value.is_empty())
                    .ok_or_else(|| {
                        Error::Backend(
                            "aw-limiter scratchpad mark has no original workspace".into(),
                        )
                    })?;
                return Ok(RestrictionReceipt {
                    window_id: id.clone(),
                    strategy: RestrictionStrategy::Hide,
                    backend_data: json!({ "workspace": workspace, "mark": window.backend_tag }),
                });
            }
            return Err(Error::UnsupportedOperation(
                "window is already in the user's scratchpad".into(),
            ));
        }
        if strategy == RestrictionStrategy::Minimize {
            return Err(Error::UnsupportedOperation(
                "i3/Sway backend supports scratchpad hiding, not minimize".into(),
            ));
        }
        let workspace = window
            .workspace
            .as_deref()
            .filter(|value| !value.is_empty())
            .ok_or_else(|| Error::Backend("window has no original workspace to restore".into()))?;
        let mark = window
            .backend_tag
            .clone()
            .unwrap_or_else(|| make_aw_limiter_mark(&self.session_id, target, workspace));
        let quoted_mark = serde_json::to_string(&mark)?;
        if !window.managed_hidden {
            self.command(&format!("[con_id={target}] mark --add {quoted_mark}"))
                .await?;
        }
        self.command(&format!("[con_id={target}] move scratchpad"))
            .await?;
        Ok(RestrictionReceipt {
            window_id: id.clone(),
            strategy: RestrictionStrategy::Hide,
            backend_data: json!({ "workspace": workspace, "mark": mark }),
        })
    }

    async fn request_close_window(&self, id: &WindowId) -> Result<()> {
        let target = self.parse_id(id)?;
        let tree = self.tree().await?;
        let node =
            find_tree_node(&tree, target).ok_or_else(|| Error::WindowGone(id.to_string()))?;

        if let Some(x11_window) = node
            .get("window")
            .and_then(Value::as_u64)
            .and_then(|window| u32::try_from(window).ok())
        {
            return tokio::task::spawn_blocking(move || send_wm_delete_window(x11_window))
                .await
                .map_err(|error| {
                    Error::Backend(format!("X11 close request task failed: {error}"))
                })?;
        }

        if self.kind == BackendKind::Sway
            && node.get("shell").and_then(Value::as_str) == Some("xdg_shell")
        {
            self.command(&format!("[con_id={target}] kill")).await?;
            return Ok(());
        }

        Err(Error::UnsupportedOperation(
            "this window has no supported graceful close protocol".into(),
        ))
    }

    async fn restore_window(&self, receipt: &RestrictionReceipt) -> Result<()> {
        let target = self.parse_id(&receipt.window_id)?;
        let workspace = receipt
            .backend_data
            .get("workspace")
            .and_then(Value::as_str)
            .ok_or_else(|| Error::Backend("i3 restore receipt has no original workspace".into()))?;
        let quoted_workspace = serde_json::to_string(workspace)?;
        self.command(&format!(
            "[con_id={target}] move container to workspace {quoted_workspace}"
        ))
        .await?;
        if let Some(mark) = receipt.backend_data.get("mark").and_then(Value::as_str) {
            let quoted_mark = serde_json::to_string(mark)?;
            self.command(&format!("[con_id={target}] unmark {quoted_mark}"))
                .await?;
        }
        Ok(())
    }

    async fn recover_orphaned_restrictions(&self) -> Result<usize> {
        let windows = self.list_windows().await?;
        let mut restored = 0;
        for window in windows {
            if !window.scratchpad || !window.managed_hidden {
                continue;
            }
            let (Some(workspace), Some(mark)) = (window.workspace, window.backend_tag) else {
                continue;
            };
            let receipt = RestrictionReceipt {
                window_id: window.id,
                strategy: RestrictionStrategy::Hide,
                backend_data: json!({ "workspace": workspace, "mark": mark }),
            };
            self.restore_window(&receipt).await?;
            restored += 1;
        }
        Ok(restored)
    }
}

fn find_tree_node(node: &Value, id: u64) -> Option<&Value> {
    if node.get("id").and_then(Value::as_u64) == Some(id) {
        return Some(node);
    }
    ["nodes", "floating_nodes"]
        .into_iter()
        .filter_map(|key| node.get(key).and_then(Value::as_array))
        .flatten()
        .find_map(|child| find_tree_node(child, id))
}

fn send_wm_delete_window(window: u32) -> Result<()> {
    let (connection, _) = x11rb::connect(None)
        .map_err(|error| Error::Backend(format!("cannot connect to X11: {error}")))?;
    let protocols = connection
        .intern_atom(false, b"WM_PROTOCOLS")
        .map_err(|error| Error::Backend(format!("cannot query X11 atoms: {error}")))?
        .reply()
        .map_err(|error| Error::Backend(format!("cannot query X11 atoms: {error}")))?
        .atom;
    let delete_window = connection
        .intern_atom(false, b"WM_DELETE_WINDOW")
        .map_err(|error| Error::Backend(format!("cannot query X11 atoms: {error}")))?
        .reply()
        .map_err(|error| Error::Backend(format!("cannot query X11 atoms: {error}")))?
        .atom;
    let properties = connection
        .get_property(false, window, protocols, AtomEnum::ATOM, 0, 1024)
        .map_err(|error| Error::Backend(format!("cannot inspect X11 close support: {error}")))?
        .reply()
        .map_err(|error| Error::Backend(format!("cannot inspect X11 close support: {error}")))?;
    let supports_delete = properties
        .value32()
        .is_some_and(|atoms| atoms.into_iter().any(|atom| atom == delete_window));
    if !supports_delete {
        return Err(Error::UnsupportedOperation(
            "X11 window does not advertise WM_DELETE_WINDOW; leaving it untouched".into(),
        ));
    }

    let event = ClientMessageEvent::new(32, window, protocols, [delete_window, 0, 0, 0, 0]);
    connection
        .send_event(false, window, EventMask::NO_EVENT, event)
        .map_err(|error| Error::Backend(format!("cannot send X11 close request: {error}")))?
        .check()
        .map_err(|error| Error::Backend(format!("cannot send X11 close request: {error}")))?;
    connection
        .flush()
        .map_err(|error| Error::Backend(format!("cannot flush X11 close request: {error}")))?;
    Ok(())
}

fn version_kind(variant: Option<&str>) -> Result<BackendKind> {
    match variant {
        None => Ok(BackendKind::I3),
        Some(value) if value.eq_ignore_ascii_case("i3") => Ok(BackendKind::I3),
        Some(value) if value.eq_ignore_ascii_case("sway") => Ok(BackendKind::Sway),
        Some(other) => Err(Error::BackendUnavailable(format!(
            "IPC socket reported unknown i3-compatible variant `{other}`"
        ))),
    }
}

pub fn encode_request(message_type: u32, payload: &[u8]) -> Vec<u8> {
    let mut frame = Vec::with_capacity(14 + payload.len());
    frame.extend_from_slice(MAGIC);
    frame.extend_from_slice(&(payload.len() as u32).to_le_bytes());
    frame.extend_from_slice(&message_type.to_le_bytes());
    frame.extend_from_slice(payload);
    frame
}

pub fn decode_header(header: &[u8]) -> Result<(u32, u32)> {
    if header.len() < 14 {
        return Err(Error::Protocol("truncated i3 IPC header".into()));
    }
    if &header[..6] != MAGIC {
        return Err(Error::Protocol("invalid i3 IPC magic".into()));
    }
    let length = u32::from_le_bytes(
        header[6..10]
            .try_into()
            .map_err(|_| Error::Protocol("truncated i3 IPC length".into()))?,
    );
    if length as usize > MAX_IPC_FRAME {
        return Err(Error::Protocol(format!(
            "i3 IPC frame size {length} exceeds limit"
        )));
    }
    let message_type = u32::from_le_bytes(
        header[10..14]
            .try_into()
            .map_err(|_| Error::Protocol("truncated i3 IPC type".into()))?,
    );
    Ok((message_type, length))
}

async fn connect_socket(path: &PathBuf) -> Result<UnixStream> {
    timeout(IPC_TIMEOUT, UnixStream::connect(path))
        .await
        .map_err(|_| {
            Error::BackendUnavailable(format!("connection to {} timed out", path.display()))
        })?
        .map_err(|error| {
            Error::BackendUnavailable(format!("cannot connect to {}: {error}", path.display()))
        })
}

async fn request<S>(stream: &mut S, message_type: u32, payload: &[u8]) -> Result<(u32, Vec<u8>)>
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    stream
        .write_all(&encode_request(message_type, payload))
        .await?;
    stream.flush().await?;
    read_message(stream).await
}

async fn request_with_timeout<S>(
    stream: &mut S,
    message_type: u32,
    payload: &[u8],
) -> Result<(u32, Vec<u8>)>
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    timeout(IPC_TIMEOUT, request(stream, message_type, payload))
        .await
        .map_err(|_| Error::Backend("i3 IPC request timed out".into()))?
}

async fn read_message<S>(stream: &mut S) -> Result<(u32, Vec<u8>)>
where
    S: AsyncRead + Unpin,
{
    let mut header = [0_u8; 14];
    stream.read_exact(&mut header).await?;
    let (message_type, length) = decode_header(&header)?;
    let mut payload = vec![0_u8; length as usize];
    stream.read_exact(&mut payload).await?;
    Ok((message_type, payload))
}

pub fn parse_tree(tree: &Value, session_id: &str, backend_name: &str) -> Result<Vec<Window>> {
    let mut result = Vec::new();
    collect_tree_windows(tree, session_id, backend_name, None, &mut result)?;
    result.sort_by(|left, right| left.id.cmp(&right.id));
    Ok(result)
}

fn collect_tree_windows(
    node: &Value,
    session_id: &str,
    backend_name: &str,
    inherited_workspace: Option<&str>,
    result: &mut Vec<Window>,
) -> Result<()> {
    let node_type = node.get("type").and_then(Value::as_str).unwrap_or_default();
    let workspace = if node_type == "workspace" {
        node.get("name")
            .and_then(Value::as_str)
            .or(inherited_workspace)
    } else {
        inherited_workspace
    };

    if matches!(node_type, "con" | "floating_con") {
        if let Some(window) = parse_node(node, session_id, backend_name, workspace)? {
            result.push(window);
        }
    }
    for key in ["nodes", "floating_nodes"] {
        if let Some(children) = node.get(key).and_then(Value::as_array) {
            for child in children {
                collect_tree_windows(child, session_id, backend_name, workspace, result)?;
            }
        }
    }
    Ok(())
}

fn parse_node(
    node: &Value,
    session_id: &str,
    backend_name: &str,
    workspace: Option<&str>,
) -> Result<Option<Window>> {
    let Some(container_id) = node.get("id").and_then(Value::as_u64) else {
        return Ok(None);
    };
    let app_id = nonempty(node.get("app_id").and_then(Value::as_str));
    let class = nonempty(
        node.get("window_properties")
            .and_then(|value| value.get("class"))
            .and_then(Value::as_str),
    );
    let instance = nonempty(
        node.get("window_properties")
            .and_then(|value| value.get("instance"))
            .and_then(Value::as_str),
    );
    let pid = node
        .get("pid")
        .and_then(Value::as_u64)
        .and_then(|value| u32::try_from(value).ok());
    let scratchpad = node
        .get("scratchpad_state")
        .and_then(Value::as_str)
        .is_some_and(|state| state != "none");
    let backend_tag =
        node.get("marks")
            .and_then(Value::as_array)
            .and_then(|marks| {
                marks.iter().filter_map(Value::as_str).find(|mark| {
                    mark.starts_with("aw-limiter:") && workspace_from_mark(mark).is_some()
                })
            })
            .map(str::to_owned);
    let managed_hidden = backend_tag.is_some();
    let effective_workspace = if let Some(mark) = backend_tag.as_deref() {
        workspace_from_mark(mark)
    } else {
        workspace.map(str::to_owned)
    };
    if app_id.is_none() && class.is_none() && instance.is_none() && pid.is_none() {
        return Ok(None);
    }
    Ok(Some(Window {
        id: WindowId::new(format!("{backend_name}:{session_id}:{container_id}")),
        app_id,
        class,
        instance,
        desktop_app_id: None,
        title: nonempty(node.get("name").and_then(Value::as_str)),
        pid,
        workspace: effective_workspace,
        focused: node
            .get("focused")
            .and_then(Value::as_bool)
            .unwrap_or(false),
        minimized: None,
        scratchpad,
        managed_hidden,
        backend_tag,
    }))
}

pub fn parse_window_event(
    value: &Value,
    session_id: &str,
    backend_name: &str,
) -> Option<crate::desktop::model::WindowEvent> {
    let change = value.get("change")?.as_str()?;
    let container = value.get("container")?;
    if change == "close" {
        let container_id = container.get("id")?.as_u64()?;
        let id = WindowId::new(format!("{backend_name}:{session_id}:{container_id}"));
        return Some(crate::desktop::model::WindowEvent::Closed(id));
    }
    let window = parse_node(
        container,
        session_id,
        backend_name,
        container.get("workspace").and_then(Value::as_str),
    )
    .ok()??;
    match change {
        "new" => Some(crate::desktop::model::WindowEvent::Opened(window)),
        "focus" => Some(crate::desktop::model::WindowEvent::FocusChanged(Some(
            Window {
                focused: true,
                ..window
            },
        ))),
        "title" | "move" | "floating" | "fullscreen_mode" => {
            Some(crate::desktop::model::WindowEvent::Updated(window))
        }
        _ => None,
    }
}

fn make_aw_limiter_mark(session_id: &str, window_id: u64, workspace: &str) -> String {
    let workspace_hex = workspace
        .as_bytes()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect::<String>();
    format!("aw-limiter:{session_id}:{window_id}:{workspace_hex}")
}

fn workspace_from_mark(mark: &str) -> Option<String> {
    let mut parts = mark.splitn(4, ':');
    if parts.next()? != "aw-limiter" {
        return None;
    }
    let session = parts.next()?;
    if Uuid::parse_str(session).is_err() || parts.next()?.parse::<u64>().is_err() {
        return None;
    }
    let hex = parts.next()?;
    if hex.is_empty() || hex.len() % 2 != 0 {
        return None;
    }
    let bytes = (0..hex.len())
        .step_by(2)
        .map(|index| u8::from_str_radix(&hex[index..index + 2], 16).ok())
        .collect::<Option<Vec<_>>>()?;
    String::from_utf8(bytes).ok()
}

fn nonempty(value: Option<&str>) -> Option<String> {
    value
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_owned)
}
