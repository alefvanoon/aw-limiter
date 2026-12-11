use std::{
    fs,
    os::unix::fs::MetadataExt,
    path::{Path, PathBuf},
    time::Duration,
};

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
    socket_identity: Option<(u64, u64)>,
    command_stream: Mutex<Option<UnixStream>>,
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
        let socket_identity = socket_identity(&path);
        let mut stream = connect_socket(&path).await?;
        let payload = request_with_timeout(&mut stream, GET_VERSION, &[]).await?;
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
            socket_identity,
            command_stream: Mutex::new(Some(stream)),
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
            socket_identity: socket_identity(&path),
            path,
            kind,
            session_id: Uuid::new_v4().to_string(),
            command_stream: Mutex::new(Some(stream)),
        })
    }

    async fn command_request(&self, message_type: u32, payload: &[u8]) -> Result<Vec<u8>> {
        // Taking the stream out means a timed-out, failed, or canceled request
        // drops its socket before another caller can consume a partial reply.
        let mut slot = self.command_stream.lock().await;
        let mut stream = match slot.take() {
            Some(stream) => stream,
            None => {
                if self.socket_identity.is_none()
                    || socket_identity(&self.path) != self.socket_identity
                {
                    return Err(Error::BackendUnavailable(
                        "compositor socket changed during the session".into(),
                    ));
                }
                let mut stream = connect_socket(&self.path).await?;
                let response = request_with_timeout(&mut stream, GET_VERSION, &[]).await?;
                let version: VersionReply = serde_json::from_slice(&response)?;
                if version_kind(version.variant.as_deref())? != self.kind
                    || socket_identity(&self.path) != self.socket_identity
                {
                    return Err(Error::BackendUnavailable(
                        "compositor changed during the session".into(),
                    ));
                }
                stream
            }
        };
        let response = request_with_timeout(&mut stream, message_type, payload).await?;
        *slot = Some(stream);
        Ok(response)
    }

    async fn command(&self, command: &str) -> Result<Vec<CommandReply>> {
        let response = self
            .command_request(RUN_COMMAND, command.as_bytes())
            .await?;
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
        let payload = self.command_request(GET_TREE, &[]).await?;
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
        let payload = self.command_request(GET_VERSION, &[]).await?;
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
        let response = request_with_timeout(&mut stream, SUBSCRIBE, &subscriptions).await?;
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
        self.parse_id(id)?;
        let window = self
            .list_windows()
            .await?
            .into_iter()
            .find(|window| &window.id == id)
            .ok_or_else(|| Error::WindowGone(id.to_string()))?;
        self.hide_window(&window, strategy).await
    }

    async fn restrict_snapshot_window(
        &self,
        window: &Window,
        strategy: RestrictionStrategy,
    ) -> Result<RestrictionReceipt> {
        if window.workspace.is_none()
            || window.floating.is_none()
            || window.scratchpad && !window.is_owned_scratchpad()
        {
            // A standalone event can omit workspace and the i3 floating wrapper.
            return self.restrict_window(&window.id, strategy).await;
        }
        self.hide_window(window, strategy).await
    }

    async fn request_close_window(&self, id: &WindowId) -> Result<()> {
        self.close_window(id, None).await
    }

    async fn request_close_snapshot_window(&self, window: &Window) -> Result<()> {
        self.close_window(&window.id, Some(window)).await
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
        // Moving a container out of the scratchpad leaves i3's floating
        // wrapper marked as a scratchpad member. Make it an ordinary tiled
        // window first, then restore its original floating state if needed.
        self.command(&format!("[con_id={target}] floating disable"))
            .await?;
        if receipt
            .backend_data
            .get("was_floating")
            .and_then(Value::as_bool)
            .unwrap_or(false)
        {
            self.command(&format!("[con_id={target}] floating enable"))
                .await?;
        }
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
        let mut first_error = None;
        for window in windows.into_iter().filter(|window| window.managed_hidden) {
            let Some(mark) = window.backend_tag else {
                continue;
            };
            let Ok(target) = self.parse_id(&window.id) else {
                continue;
            };
            let Some((workspace, was_floating)) = marked_window_state(&mark, target) else {
                continue;
            };
            let receipt = hide_receipt(window.id, &workspace, &mark, was_floating);
            match self.restore_window(&receipt).await {
                Ok(()) => restored += 1,
                Err(Error::WindowGone(_)) => {}
                Err(error) => {
                    tracing::warn!(window = %receipt.window_id, %error, "could not restore orphaned window");
                    first_error.get_or_insert(error);
                }
            }
        }
        first_error.map_or(Ok(restored), Err)
    }
}

impl I3SwayBackend {
    async fn hide_window(
        &self,
        window: &Window,
        strategy: RestrictionStrategy,
    ) -> Result<RestrictionReceipt> {
        let target = self.parse_id(&window.id)?;
        if window.scratchpad && !window.is_owned_scratchpad() {
            return Err(Error::UnsupportedOperation(
                "window is already in the user's scratchpad".into(),
            ));
        }
        if strategy == RestrictionStrategy::Minimize {
            return Err(Error::UnsupportedOperation(
                "i3/Sway backend supports scratchpad hiding, not minimize".into(),
            ));
        }
        let marked_state = window
            .backend_tag
            .as_deref()
            .and_then(|mark| marked_window_state(mark, target));
        let has_marked_state = marked_state.is_some();
        let workspace = marked_state
            .as_ref()
            .map(|(workspace, _)| workspace.clone())
            .or_else(|| window.workspace.clone())
            .filter(|value| !value.is_empty() && !value.starts_with("__"))
            .ok_or_else(|| Error::Backend("window has no original workspace to restore".into()))?;
        let was_floating = if window.backend_tag.is_some() {
            marked_state.and_then(|(_, floating)| floating)
        } else {
            window.floating
        };
        let mark = window.backend_tag.clone().unwrap_or_else(|| {
            make_aw_limiter_mark(&self.session_id, target, &workspace, was_floating)
        });
        if window.managed_hidden {
            return Ok(hide_receipt(
                window.id.clone(),
                &workspace,
                &mark,
                was_floating,
            ));
        }
        if !has_marked_state {
            let quoted_mark = serde_json::to_string(&mark)?;
            self.command(&format!("[con_id={target}] mark --add {quoted_mark}"))
                .await?;
        }
        self.command(&format!("[con_id={target}] move scratchpad"))
            .await?;
        Ok(hide_receipt(
            window.id.clone(),
            &workspace,
            &mark,
            was_floating,
        ))
    }

    async fn close_window(&self, id: &WindowId, expected: Option<&Window>) -> Result<()> {
        let target = self.parse_id(id)?;
        let tree = self.tree().await?;
        let node =
            find_tree_node(&tree, target).ok_or_else(|| Error::WindowGone(id.to_string()))?;
        if let Some(expected) = expected {
            let current = parse_node(
                node,
                &self.session_id,
                self.kind.as_str(),
                None,
                false,
                None,
            )?;
            if !current.is_some_and(|window| window.same_application_identity(expected)) {
                return Err(Error::WindowGone(id.to_string()));
            }
        }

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
}

fn hide_receipt(
    window_id: WindowId,
    workspace: &str,
    mark: &str,
    was_floating: Option<bool>,
) -> RestrictionReceipt {
    RestrictionReceipt {
        window_id,
        strategy: RestrictionStrategy::Hide,
        backend_data: json!({ "workspace": workspace, "mark": mark, "was_floating": was_floating }),
    }
}

fn socket_identity(path: &Path) -> Option<(u64, u64)> {
    fs::metadata(path)
        .ok()
        .map(|metadata| (metadata.dev(), metadata.ino()))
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
) -> Result<Vec<u8>>
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    let (reply_type, reply) = timeout(IPC_TIMEOUT, request(stream, message_type, payload))
        .await
        .map_err(|_| Error::Backend("i3 IPC request timed out".into()))??;
    if reply_type != message_type {
        return Err(Error::Protocol(format!(
            "i3 IPC reply type {reply_type}, expected {message_type}"
        )));
    }
    Ok(reply)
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
    collect_tree_windows(
        tree,
        session_id,
        backend_name,
        None,
        false,
        false,
        &mut result,
    )?;
    result.sort_by(|left, right| left.id.cmp(&right.id));
    Ok(result)
}

fn collect_tree_windows(
    node: &Value,
    session_id: &str,
    backend_name: &str,
    inherited_workspace: Option<&str>,
    inherited_scratchpad: bool,
    inherited_floating: bool,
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
    let scratchpad =
        inherited_scratchpad || scratchpad_member(node) || workspace == Some("__i3_scratch");
    let floating = inherited_floating || node_type == "floating_con";

    if matches!(node_type, "con" | "floating_con") && is_window_leaf(node) {
        if let Some(window) = parse_node(
            node,
            session_id,
            backend_name,
            workspace,
            scratchpad,
            Some(floating),
        )? {
            result.push(window);
        }
    }
    for key in ["nodes", "floating_nodes"] {
        if let Some(children) = node.get(key).and_then(Value::as_array) {
            for child in children {
                collect_tree_windows(
                    child,
                    session_id,
                    backend_name,
                    workspace,
                    scratchpad,
                    floating,
                    result,
                )?;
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
    scratchpad: bool,
    floating: Option<bool>,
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
    let backend_tag = node
        .get("marks")
        .and_then(Value::as_array)
        .and_then(|marks| {
            marks
                .iter()
                .filter_map(Value::as_str)
                .find(|mark| workspace_from_mark(mark, container_id).is_some())
        })
        .map(str::to_owned);
    let managed_hidden = backend_tag.is_some() && workspace == Some("__i3_scratch");
    Ok(Some(Window {
        id: WindowId::new(format!("{backend_name}:{session_id}:{container_id}")),
        app_id,
        class,
        instance,
        desktop_app_id: None,
        title: nonempty(node.get("name").and_then(Value::as_str)),
        pid,
        workspace: workspace.map(str::to_owned),
        focused: node
            .get("focused")
            .and_then(Value::as_bool)
            .unwrap_or(false),
        minimized: None,
        floating,
        scratchpad,
        managed_hidden,
        backend_tag,
    }))
}

fn is_window_leaf(node: &Value) -> bool {
    let has_children = ["nodes", "floating_nodes"].into_iter().any(|key| {
        node.get(key)
            .and_then(Value::as_array)
            .is_some_and(|children| !children.is_empty())
    });
    if has_children {
        return false;
    }

    let has_identity = node
        .get("app_id")
        .and_then(Value::as_str)
        .is_some_and(|value| !value.trim().is_empty())
        || node
            .get("window_properties")
            .and_then(|value| value.get("class"))
            .and_then(Value::as_str)
            .is_some_and(|value| !value.trim().is_empty())
        || node
            .get("window_properties")
            .and_then(|value| value.get("instance"))
            .and_then(Value::as_str)
            .is_some_and(|value| !value.trim().is_empty())
        || node
            .get("pid")
            .and_then(Value::as_u64)
            .is_some_and(|pid| pid != 0);
    let has_window_handle = node
        .get("window")
        .and_then(Value::as_u64)
        .is_some_and(|window| window != 0)
        || node
            .get("shell")
            .and_then(Value::as_str)
            .is_some_and(|shell| !shell.trim().is_empty());

    has_identity || has_window_handle
}

fn scratchpad_member(node: &Value) -> bool {
    node.get("scratchpad_state")
        .and_then(Value::as_str)
        .is_some_and(|state| state != "none")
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
    let workspace = container.get("workspace").and_then(Value::as_str);
    let floating =
        (container.get("type").and_then(Value::as_str) == Some("floating_con")).then_some(true);
    let window = parse_node(
        container,
        session_id,
        backend_name,
        workspace,
        scratchpad_member(container) || workspace == Some("__i3_scratch"),
        floating,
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

fn make_aw_limiter_mark(
    session_id: &str,
    window_id: u64,
    workspace: &str,
    was_floating: Option<bool>,
) -> String {
    let workspace_hex = workspace
        .as_bytes()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect::<String>();
    let floating_state = match was_floating {
        Some(true) => 'f',
        Some(false) => 't',
        None => 'u',
    };
    format!("aw-limiter:{session_id}:{window_id}:{floating_state}:{workspace_hex}")
}

fn workspace_from_mark(mark: &str, container_id: u64) -> Option<String> {
    marked_window_state(mark, container_id).map(|(workspace, _)| workspace)
}

fn marked_window_state(mark: &str, container_id: u64) -> Option<(String, Option<bool>)> {
    let mut parts = mark.splitn(5, ':');
    if parts.next()? != "aw-limiter" {
        return None;
    }
    let session = parts.next()?;
    if Uuid::parse_str(session).is_err() || parts.next()?.parse::<u64>().ok()? != container_id {
        return None;
    }
    let state_or_hex = parts.next()?;
    let (was_floating, hex) = match state_or_hex {
        "f" => (Some(true), parts.next()?),
        "t" => (Some(false), parts.next()?),
        "u" => (None, parts.next()?),
        legacy_hex => (None, legacy_hex),
    };
    if hex.is_empty() || hex.len() % 2 != 0 {
        return None;
    }
    let bytes = hex
        .as_bytes()
        .chunks_exact(2)
        .map(|chunk| u8::from_str_radix(std::str::from_utf8(chunk).ok()?, 16).ok())
        .collect::<Option<Vec<_>>>()?;
    let workspace = String::from_utf8(bytes)
        .ok()
        .filter(|workspace| !workspace.starts_with("__"))?;
    Some((workspace, was_floating))
}

fn nonempty(value: Option<&str>) -> Option<String> {
    value
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_owned)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ownership_mark_preserves_original_workspace_and_floating_state() {
        let session = "9a51039b-51b6-4e56-a221-81b7b7f5ebc3";
        let tiled = make_aw_limiter_mark(session, 56, "2:web", Some(false));
        let floating = make_aw_limiter_mark(session, 57, "5:mail", Some(true));

        assert_eq!(
            marked_window_state(&tiled, 56),
            Some(("2:web".into(), Some(false)))
        );
        assert_eq!(
            marked_window_state(&floating, 57),
            Some(("5:mail".into(), Some(true)))
        );
    }

    #[test]
    fn ownership_mark_reads_previous_workspace_only_format() {
        let mark = "aw-limiter:9a51039b-51b6-4e56-a221-81b7b7f5ebc3:56:323a776562";
        assert_eq!(marked_window_state(mark, 56), Some(("2:web".into(), None)));
    }
}
