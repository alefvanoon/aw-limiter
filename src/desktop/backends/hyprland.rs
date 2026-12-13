use std::{
    collections::HashMap,
    env, fs,
    io::{Read, Write},
    os::unix::fs::{FileTypeExt, MetadataExt, OpenOptionsExt, PermissionsExt},
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};

use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt, BufReader},
    net::UnixStream,
    sync::{Mutex, mpsc},
    time::timeout,
};
use uuid::Uuid;

use crate::{
    desktop::{
        backend::{DesktopBackend, RestrictionReceipt, RestrictionStrategy, WindowEventStream},
        capabilities::Capabilities,
        model::{Window, WindowEvent, WindowId},
    },
    error::{Error, Result},
};

const EVENT_QUEUE_CAPACITY: usize = 128;
const MAX_COMMAND_RESPONSE: usize = 16 * 1024 * 1024;
const MAX_EVENT_LINE: usize = 1024 * 1024;
const MAX_PERSISTED_STATE_BYTES: usize = 256 * 1024;
const MAX_PERSISTED_RESTRICTIONS: usize = 256;
const MAX_IDENTITY_VALUE_BYTES: usize = 1024;
const PERSISTED_STATE_VERSION: u8 = 1;
const IPC_TIMEOUT: Duration = Duration::from_secs(3);

/// Hyprland's IPC is compositor-specific. Each command uses a new, short-lived
/// connection; the event socket is kept open only for its subscription stream.
pub struct HyprlandBackend {
    command_socket: PathBuf,
    event_socket: PathBuf,
    command_socket_identity: (u64, u64),
    event_socket_identity: (u64, u64),
    session_id: String,
    instance_signature: String,
    special_workspace: String,
    receipts: Arc<Mutex<HashMap<WindowId, RestrictionReceipt>>>,
    state_path: PathBuf,
    orphan_records: Arc<Mutex<HashMap<String, OrphanRestriction>>>,
}

#[derive(Debug, Deserialize)]
struct ClientData {
    #[serde(default)]
    address: Option<String>,
    #[serde(default, rename = "class")]
    class_name: Option<String>,
    #[serde(default, rename = "initialClass")]
    initial_class: Option<String>,
    #[serde(default)]
    title: Option<String>,
    #[serde(default)]
    pid: Option<u32>,
    #[serde(default)]
    workspace: Option<WorkspaceData>,
    #[serde(default)]
    floating: Option<bool>,
}

#[derive(Debug, Deserialize)]
struct WorkspaceData {
    #[serde(default)]
    id: Option<i64>,
    #[serde(default)]
    name: Option<String>,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct PersistedState {
    schema_version: u8,
    restrictions: Vec<OrphanRestriction>,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct OrphanRestriction {
    instance_signature: String,
    address: String,
    special_workspace: String,
    original_workspace: String,
    identity: PersistedIdentity,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct PersistedIdentity {
    app_id: Option<String>,
    class: Option<String>,
    instance: Option<String>,
    pid: Option<u32>,
}

impl PersistedIdentity {
    fn from_window(window: &Window) -> Result<Self> {
        let identity = Self {
            app_id: window.app_id.clone(),
            class: window.class.clone(),
            instance: window.instance.clone(),
            pid: window.pid,
        };
        validate_identity(&identity)?;
        Ok(identity)
    }

    fn matches(&self, window: &Window) -> bool {
        let mut has_identity = false;
        for (expected, actual) in [
            (self.app_id.as_deref(), window.app_id.as_deref()),
            (self.class.as_deref(), window.class.as_deref()),
            (self.instance.as_deref(), window.instance.as_deref()),
        ] {
            if let Some(expected) = expected {
                has_identity = true;
                if actual != Some(expected) {
                    return false;
                }
            }
        }
        if let Some(pid) = self.pid {
            has_identity = true;
            if window.pid != Some(pid) {
                return false;
            }
        }
        has_identity
    }
}

#[derive(Debug, Eq, PartialEq)]
enum ParsedEvent {
    Opened {
        address: String,
        workspace: Option<String>,
        class_name: Option<String>,
        title: Option<String>,
    },
    Closed {
        address: String,
    },
    Focused {
        address: Option<String>,
    },
    TitleUpdated {
        address: String,
        title: String,
    },
    Moved {
        address: String,
        workspace: Option<String>,
    },
    FloatingChanged {
        address: String,
        floating: bool,
    },
}

impl HyprlandBackend {
    /// Connect using the compositor instance advertised by the current session.
    pub async fn connect() -> Result<Self> {
        let runtime_dir = env::var_os("XDG_RUNTIME_DIR")
            .filter(|value| !value.is_empty())
            .map(PathBuf::from)
            .ok_or_else(|| Error::BackendUnavailable("XDG_RUNTIME_DIR is not set".into()))?;
        let signature = env::var("HYPRLAND_INSTANCE_SIGNATURE").map_err(|_| {
            Error::BackendUnavailable("HYPRLAND_INSTANCE_SIGNATURE is not set".into())
        })?;
        Self::connect_at(runtime_dir, &signature).await
    }

    /// Connect to a specific runtime directory and Hyprland instance. Keeping
    /// this constructor explicit makes socket behavior testable without a live
    /// compositor.
    pub async fn connect_at(runtime_dir: impl AsRef<Path>, signature: &str) -> Result<Self> {
        let runtime_dir = runtime_dir.as_ref();
        validate_runtime_dir(runtime_dir)?;
        validate_signature(signature)?;

        let instance_dir = runtime_dir.join("hypr").join(signature);
        let command_socket = instance_dir.join(".socket.sock");
        let event_socket = instance_dir.join(".socket2.sock");
        let command_socket_identity = checked_socket_identity(&command_socket)?;
        let event_socket_identity = checked_socket_identity(&event_socket)?;
        let state_path = state_file_path(signature)?;
        let orphan_records = read_persisted_state_file(&state_path, signature)?;

        let session_id = Uuid::new_v4().simple().to_string();
        let special_workspace = format!("special:aw-limiter-{session_id}");
        let backend = Self {
            command_socket,
            event_socket,
            command_socket_identity,
            event_socket_identity,
            session_id,
            instance_signature: signature.to_owned(),
            special_workspace,
            receipts: Arc::new(Mutex::new(HashMap::new())),
            state_path,
            orphan_records: Arc::new(Mutex::new(orphan_records)),
        };

        // A syntactically valid socket path is not proof that the IPC endpoint
        // is usable. Probe both sockets before advertising this backend.
        backend.request_json("j/version").await?;
        backend.connect_event_socket().await?;
        Ok(backend)
    }

    async fn request(&self, command: &str) -> Result<Vec<u8>> {
        request_path(&self.command_socket, self.command_socket_identity, command).await
    }

    async fn request_json(&self, command: &str) -> Result<Value> {
        let response = self.request(command).await?;
        serde_json::from_slice(&response).map_err(|error| {
            Error::Backend(format!(
                "Hyprland returned invalid JSON for `{command}`: {error}"
            ))
        })
    }

    async fn dispatch(&self, command: &str) -> Result<()> {
        let mut response = self.request(&format!("dispatch {command}")).await?;
        // Only retry an explicit syntax rejection, never an ambiguous timeout.
        if String::from_utf8_lossy(&response).contains("dispatch in lua is a shorthand") {
            let lua = lua_dispatch(command)?;
            response = self.request(&format!("dispatch {lua}")).await?;
        }
        let response = String::from_utf8_lossy(&response);
        if response.trim().eq_ignore_ascii_case("ok") {
            Ok(())
        } else {
            Err(Error::Backend(format!(
                "Hyprland rejected dispatcher `{command}`: {}",
                response.trim()
            )))
        }
    }

    async fn connect_event_socket(&self) -> Result<UnixStream> {
        if socket_identity(&self.event_socket) != Some(self.event_socket_identity) {
            return Err(Error::BackendUnavailable(
                "Hyprland event socket changed during the session".into(),
            ));
        }
        let stream = timeout(IPC_TIMEOUT, UnixStream::connect(&self.event_socket))
            .await
            .map_err(|_| {
                Error::BackendUnavailable("timed out connecting to Hyprland event socket".into())
            })?
            .map_err(|error| {
                Error::BackendUnavailable(format!(
                    "cannot connect to Hyprland event socket: {error}"
                ))
            })?;
        if socket_identity(&self.event_socket) != Some(self.event_socket_identity) {
            return Err(Error::BackendUnavailable(
                "Hyprland event socket changed during the session".into(),
            ));
        }
        Ok(stream)
    }

    fn parse_id(&self, id: &WindowId) -> Result<String> {
        let prefix = format!("hyprland:{}:", self.session_id);
        let address = id
            .as_str()
            .strip_prefix(&prefix)
            .ok_or_else(|| Error::InvalidWindowId(id.to_string()))?;
        normalize_address(address).ok_or_else(|| Error::InvalidWindowId(id.to_string()))
    }

    async fn load_windows(&self) -> Result<Vec<Window>> {
        load_windows(
            &self.command_socket,
            self.command_socket_identity,
            &self.session_id,
            &self.special_workspace,
        )
        .await
    }

    async fn current_window(&self, id: &WindowId) -> Result<Window> {
        self.parse_id(id)?;
        self.load_windows()
            .await?
            .into_iter()
            .find(|window| &window.id == id)
            .ok_or_else(|| Error::WindowGone(id.to_string()))
    }

    async fn hide_window(&self, current: &Window) -> Result<RestrictionReceipt> {
        let address = self.parse_id(&current.id)?;

        let mut receipts = self.receipts.lock().await;
        if current.workspace.as_deref() == Some(self.special_workspace.as_str()) {
            return receipts.get(&current.id).cloned().ok_or_else(|| {
                Error::UnsupportedOperation(
                    "window is already in aw-limiter's special workspace but has no safe restore receipt".into(),
                )
            });
        }
        let original_workspace = current
            .workspace
            .as_deref()
            .filter(|workspace| !workspace.is_empty())
            .ok_or_else(|| {
                Error::UnsupportedOperation(
                    "Hyprland did not report an original workspace for this window".into(),
                )
            })?;
        if original_workspace.starts_with("special:") {
            return Err(Error::UnsupportedOperation(
                "windows already in a special workspace are left untouched".into(),
            ));
        }
        validate_workspace_name(original_workspace)?;

        let persisted = OrphanRestriction {
            instance_signature: self.instance_signature.clone(),
            address: address.clone(),
            special_workspace: self.special_workspace.clone(),
            original_workspace: original_workspace.to_owned(),
            identity: PersistedIdentity::from_window(current)?,
        };
        validate_persisted_restriction(&persisted, &self.instance_signature)?;

        let receipt = if let Some(mut receipt) = receipts.get(&current.id).cloned() {
            let previous_identity: Window =
                serde_json::from_value(receipt.backend_data.get("identity").cloned().ok_or_else(
                    || Error::Backend("Hyprland restriction receipt has no identity".into()),
                )?)?;
            if !previous_identity.same_application_identity(current) {
                return Err(Error::WindowGone(current.id.to_string()));
            }
            receipt.backend_data["original_workspace"] = json!(original_workspace);
            receipt.backend_data["identity"] = serde_json::to_value(current)?;
            receipt
        } else {
            RestrictionReceipt {
                window_id: current.id.clone(),
                strategy: RestrictionStrategy::Hide,
                backend_data: json!({
                    "session_id": self.session_id,
                    "special_workspace": self.special_workspace,
                    "original_workspace": original_workspace,
                    "identity": current,
                }),
            }
        };

        let mut orphan_records = self.orphan_records.lock().await;
        let previous_orphan = orphan_records.insert(address.clone(), persisted);
        if let Err(error) =
            persist_orphan_records(&self.state_path, &self.instance_signature, &orphan_records)
                .await
        {
            if let Some(previous) = previous_orphan {
                orphan_records.insert(address.clone(), previous);
            } else {
                orphan_records.remove(&address);
            }
            return Err(error);
        }

        let target = move_to_workspace_command(&self.special_workspace, &address)?;
        self.dispatch(&target).await?;
        receipts.insert(current.id.clone(), receipt.clone());
        Ok(receipt)
    }

    async fn close_window(&self, id: &WindowId, expected: Option<&Window>) -> Result<()> {
        let current = self.current_window(id).await?;
        if let Some(expected) = expected
            && (expected.id != current.id || !expected.same_application_identity(&current))
        {
            return Err(Error::WindowGone(id.to_string()));
        }
        let address = self.parse_id(id)?;
        self.dispatch(&close_window_command(&address)).await
    }
}

#[async_trait]
impl DesktopBackend for HyprlandBackend {
    fn name(&self) -> &'static str {
        "hyprland"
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
        let version = self.request_json("j/version").await?;
        if version.is_object() {
            Ok(())
        } else {
            Err(Error::BackendUnavailable(
                "Hyprland returned an unexpected version response".into(),
            ))
        }
    }

    async fn list_windows(&self) -> Result<Vec<Window>> {
        self.load_windows().await
    }

    async fn focused_window(&self) -> Result<Option<Window>> {
        let active = self.request_json("j/activewindow").await?;
        let Some(client) = parse_client(&active)? else {
            return Ok(None);
        };
        Ok(Some(client_to_window(
            client,
            &self.session_id,
            &self.special_workspace,
            true,
        )?))
    }

    async fn subscribe(&self) -> Result<WindowEventStream> {
        // Connect before taking the seed snapshot. Events generated during the
        // snapshot remain queued by the socket and are applied after the seed.
        let stream = self.connect_event_socket().await?;
        let initial_windows = self.load_windows().await?;
        let cache = initial_windows
            .into_iter()
            .map(|window| (window.id.clone(), window))
            .collect::<HashMap<_, _>>();
        let (sender, receiver) = mpsc::channel(EVENT_QUEUE_CAPACITY);
        let command_socket = self.command_socket.clone();
        let command_socket_identity = self.command_socket_identity;
        let session_id = self.session_id.clone();
        let instance_signature = self.instance_signature.clone();
        let special_workspace = self.special_workspace.clone();
        let receipts = self.receipts.clone();
        let state_path = self.state_path.clone();
        let orphan_records = self.orphan_records.clone();
        let context = EventLoopContext {
            sender,
            cache,
            command_socket,
            command_socket_identity,
            session_id,
            instance_signature,
            special_workspace,
            receipts,
            state_path,
            orphan_records,
        };

        tokio::spawn(async move { event_loop(stream, context).await });
        Ok(receiver)
    }

    async fn restrict_window(
        &self,
        id: &WindowId,
        strategy: RestrictionStrategy,
    ) -> Result<RestrictionReceipt> {
        if strategy == RestrictionStrategy::Minimize {
            return Err(Error::UnsupportedOperation(
                "Hyprland does not expose a general per-window minimize operation".into(),
            ));
        }
        self.parse_id(id)?;
        let current = self.current_window(id).await?;
        self.hide_window(&current).await
    }

    async fn restrict_snapshot_window(
        &self,
        window: &Window,
        strategy: RestrictionStrategy,
    ) -> Result<RestrictionReceipt> {
        if strategy == RestrictionStrategy::Minimize {
            return Err(Error::UnsupportedOperation(
                "Hyprland does not expose a general per-window minimize operation".into(),
            ));
        }
        self.parse_id(&window.id)?;
        let current = self.current_window(&window.id).await?;
        if !window.same_application_identity(&current) {
            return Err(Error::WindowGone(window.id.to_string()));
        }
        self.hide_window(&current).await
    }

    async fn request_close_window(&self, id: &WindowId) -> Result<()> {
        self.close_window(id, None).await
    }

    async fn request_close_snapshot_window(&self, window: &Window) -> Result<()> {
        self.close_window(&window.id, Some(window)).await
    }

    async fn restore_window(&self, receipt: &RestrictionReceipt) -> Result<()> {
        if receipt.strategy != RestrictionStrategy::Hide {
            return Err(Error::UnsupportedOperation(
                "Hyprland can restore only special-workspace restrictions".into(),
            ));
        }
        let address = self.parse_id(&receipt.window_id)?;
        if receipt
            .backend_data
            .get("session_id")
            .and_then(Value::as_str)
            != Some(self.session_id.as_str())
            || receipt
                .backend_data
                .get("special_workspace")
                .and_then(Value::as_str)
                != Some(self.special_workspace.as_str())
        {
            return Err(Error::InvalidWindowId(receipt.window_id.to_string()));
        }
        let original_workspace = receipt
            .backend_data
            .get("original_workspace")
            .and_then(Value::as_str)
            .ok_or_else(|| {
                Error::Backend("Hyprland restore receipt has no original workspace".into())
            })?;
        validate_workspace_name(original_workspace)?;
        let expected: Window =
            serde_json::from_value(receipt.backend_data.get("identity").cloned().ok_or_else(
                || Error::Backend("Hyprland restore receipt has no window identity".into()),
            )?)?;
        if expected.id != receipt.window_id {
            return Err(Error::InvalidWindowId(receipt.window_id.to_string()));
        }

        let current = match self.current_window(&receipt.window_id).await {
            Ok(current) => current,
            Err(Error::WindowGone(_)) => {
                self.receipts.lock().await.remove(&receipt.window_id);
                remove_orphan_record(
                    &self.orphan_records,
                    &self.state_path,
                    &self.instance_signature,
                    &address,
                )
                .await?;
                return Ok(());
            }
            Err(error) => return Err(error),
        };
        if !expected.same_application_identity(&current) {
            return Err(Error::WindowGone(receipt.window_id.to_string()));
        }
        // If the user moved the window out of our hidden workspace, that move
        // wins. Never pull it back during unblock or shutdown.
        if current.workspace.as_deref() != Some(self.special_workspace.as_str()) {
            self.receipts.lock().await.remove(&receipt.window_id);
            remove_orphan_record(
                &self.orphan_records,
                &self.state_path,
                &self.instance_signature,
                &address,
            )
            .await?;
            return Ok(());
        }

        self.dispatch(&move_to_workspace_command(original_workspace, &address)?)
            .await?;
        self.receipts.lock().await.remove(&receipt.window_id);
        remove_orphan_record(
            &self.orphan_records,
            &self.state_path,
            &self.instance_signature,
            &address,
        )
        .await?;
        Ok(())
    }

    async fn recover_orphaned_restrictions(&self) -> Result<usize> {
        let saved = self.orphan_records.lock().await.clone();
        if saved.is_empty() {
            return Ok(0);
        }

        // A successful snapshot can prove that a saved receipt belongs to a
        // different window or that the user moved the window. An absent
        // address is inconclusive, so keep its receipt for the next recovery.
        let latest_windows = self.load_windows().await?;
        let mut plan = plan_orphan_recovery(&saved, &self.instance_signature, &latest_windows);
        let mut restored = 0;
        let mut first_error = None;
        for (record, original_workspace) in plan.restore {
            let address = record.address.clone();
            match self
                .dispatch(&move_to_workspace_command(
                    &original_workspace,
                    &record.address,
                )?)
                .await
            {
                Ok(()) => restored += 1,
                Err(error) => {
                    tracing::warn!(address = %address, %error, "could not restore orphaned Hyprland window");
                    plan.retain.insert(address, record.clone());
                    first_error.get_or_insert(error);
                }
            }
        }

        let mut current = self.orphan_records.lock().await;
        *current = plan.retain;
        persist_orphan_records(&self.state_path, &self.instance_signature, &current).await?;
        if let Some(error) = first_error {
            return Err(error);
        }
        Ok(restored)
    }
}

async fn request_path(path: &Path, identity: (u64, u64), command: &str) -> Result<Vec<u8>> {
    if socket_identity(path) != Some(identity) {
        return Err(Error::BackendUnavailable(
            "Hyprland command socket changed during the session".into(),
        ));
    }

    let response = timeout(IPC_TIMEOUT, async {
        let mut stream = UnixStream::connect(path).await?;
        if socket_identity(path) != Some(identity) {
            return Err(std::io::Error::other("Hyprland command socket changed"));
        }
        stream.write_all(command.as_bytes()).await?;
        // Hyprland treats each request as a short-lived connection. Half-close
        // the request side, read to EOF, and drop the stream immediately after.
        stream.shutdown().await?;

        let mut response = Vec::new();
        let mut chunk = [0_u8; 8192];
        loop {
            let count = stream.read(&mut chunk).await?;
            if count == 0 {
                break;
            }
            if response.len().saturating_add(count) > MAX_COMMAND_RESPONSE {
                return Err(std::io::Error::other(
                    "Hyprland command response exceeded the size limit",
                ));
            }
            response.extend_from_slice(&chunk[..count]);
        }
        Ok::<_, std::io::Error>(response)
    })
    .await
    .map_err(|_| Error::BackendUnavailable(format!("Hyprland command `{command}` timed out")))?
    .map_err(|error| Error::Backend(format!("Hyprland command `{command}` failed: {error}")))?;

    if socket_identity(path) != Some(identity) {
        return Err(Error::BackendUnavailable(
            "Hyprland command socket changed during the request".into(),
        ));
    }
    Ok(response)
}

async fn load_windows(
    command_socket: &Path,
    command_socket_identity: (u64, u64),
    session_id: &str,
    special_workspace: &str,
) -> Result<Vec<Window>> {
    let clients: Vec<ClientData> = serde_json::from_slice(
        &request_path(command_socket, command_socket_identity, "j/clients").await?,
    )
    .map_err(|error| Error::Backend(format!("invalid Hyprland clients response: {error}")))?;
    let active = request_path(command_socket, command_socket_identity, "j/activewindow").await?;
    let active: Value = serde_json::from_slice(&active).map_err(|error| {
        Error::Backend(format!("invalid Hyprland active window response: {error}"))
    })?;
    let active_address = parse_client(&active)?
        .and_then(|client| client.address)
        .as_deref()
        .and_then(normalize_address);

    clients
        .into_iter()
        .map(|client| {
            let address = client
                .address
                .as_deref()
                .and_then(normalize_address)
                .ok_or_else(|| Error::Backend("Hyprland client has an invalid address".into()))?;
            let focused = active_address.as_deref() == Some(address.as_str());
            client_to_window(client, session_id, special_workspace, focused)
        })
        .collect()
}

fn parse_client(value: &Value) -> Result<Option<ClientData>> {
    if value.is_null() || value.as_object().is_some_and(|object| object.is_empty()) {
        return Ok(None);
    }
    let Some(address) = value.get("address").and_then(Value::as_str) else {
        return Ok(None);
    };
    if normalize_address(address).is_none() {
        return Err(Error::Backend(
            "Hyprland active window has an invalid address".into(),
        ));
    }
    serde_json::from_value(value.clone())
        .map(Some)
        .map_err(|error| Error::Backend(format!("invalid Hyprland active window: {error}")))
}

fn client_to_window(
    client: ClientData,
    session_id: &str,
    special_workspace: &str,
    focused: bool,
) -> Result<Window> {
    let address = client
        .address
        .as_deref()
        .and_then(normalize_address)
        .ok_or_else(|| Error::Backend("Hyprland client has an invalid address".into()))?;
    let workspace = client.workspace.and_then(|workspace| {
        workspace
            .name
            .filter(|name| !name.is_empty())
            .or_else(|| workspace.id.map(|id| id.to_string()))
    });
    let managed_hidden = workspace.as_deref() == Some(special_workspace);
    let class_name = client
        .class_name
        .filter(|class| !class.is_empty())
        .or_else(|| {
            client
                .initial_class
                .as_ref()
                .filter(|class| !class.is_empty())
                .cloned()
        });
    Ok(Window {
        id: WindowId::new(format!("hyprland:{session_id}:{address}")),
        app_id: class_name.clone(),
        class: class_name,
        instance: client.initial_class.filter(|class| !class.is_empty()),
        desktop_app_id: None,
        title: client.title,
        pid: client.pid,
        scratchpad: workspace
            .as_deref()
            .is_some_and(|name| name.starts_with("special:")),
        workspace,
        focused,
        minimized: None,
        floating: client.floating,
        managed_hidden,
        backend_tag: managed_hidden.then(|| special_workspace.to_owned()),
    })
}

struct EventLoopContext {
    sender: mpsc::Sender<WindowEvent>,
    cache: HashMap<WindowId, Window>,
    command_socket: PathBuf,
    command_socket_identity: (u64, u64),
    session_id: String,
    instance_signature: String,
    special_workspace: String,
    receipts: Arc<Mutex<HashMap<WindowId, RestrictionReceipt>>>,
    state_path: PathBuf,
    orphan_records: Arc<Mutex<HashMap<String, OrphanRestriction>>>,
}

async fn event_loop(stream: UnixStream, context: EventLoopContext) {
    let EventLoopContext {
        sender,
        mut cache,
        command_socket,
        command_socket_identity,
        session_id,
        instance_signature,
        special_workspace,
        receipts,
        state_path,
        orphan_records,
    } = context;
    let mut reader = BufReader::new(stream);
    loop {
        let next_line = tokio::select! {
            _ = sender.closed() => return,
            result = read_event_line(&mut reader) => result,
        };
        let line = match next_line {
            Ok(Some(line)) => line,
            Ok(None) => break,
            Err(error) => {
                tracing::debug!(%error, "Hyprland event stream ended");
                break;
            }
        };
        let Some(event) = parse_event_line(&line) else {
            continue;
        };
        let event = match event {
            ParsedEvent::Opened {
                address,
                workspace,
                class_name,
                title,
            } => {
                let id = WindowId::new(format!("hyprland:{session_id}:{address}"));
                let managed_hidden = workspace.as_deref() == Some(special_workspace.as_str());
                let window = Window {
                    id: id.clone(),
                    app_id: class_name.clone(),
                    class: class_name,
                    instance: None,
                    desktop_app_id: None,
                    title,
                    pid: None,
                    workspace: workspace.clone(),
                    focused: false,
                    minimized: None,
                    floating: None,
                    scratchpad: workspace
                        .as_deref()
                        .is_some_and(|name| name.starts_with("special:")),
                    managed_hidden,
                    backend_tag: managed_hidden.then(|| special_workspace.clone()),
                };
                cache.insert(id, window.clone());
                Some(WindowEvent::Opened(window))
            }
            ParsedEvent::Closed { address } => {
                let id = WindowId::new(format!("hyprland:{session_id}:{address}"));
                cache.remove(&id);
                receipts.lock().await.remove(&id);
                if let Err(error) = remove_orphan_record(
                    &orphan_records,
                    &state_path,
                    &instance_signature,
                    &address,
                )
                .await
                {
                    tracing::warn!(%error, "could not remove closed Hyprland window recovery record");
                }
                Some(WindowEvent::Closed(id))
            }
            ParsedEvent::Focused { address } => {
                for window in cache.values_mut() {
                    window.focused = false;
                }
                match address {
                    None => Some(WindowEvent::FocusChanged(None)),
                    Some(address) => {
                        let id = WindowId::new(format!("hyprland:{session_id}:{address}"));
                        if !cache.contains_key(&id) {
                            match load_windows(
                                &command_socket,
                                command_socket_identity,
                                &session_id,
                                &special_workspace,
                            )
                            .await
                            {
                                Ok(windows) => {
                                    cache = windows
                                        .into_iter()
                                        .map(|window| (window.id.clone(), window))
                                        .collect();
                                }
                                Err(error) => {
                                    tracing::debug!(%error, "could not refresh Hyprland clients after focus event");
                                    let _ = sender.send(WindowEvent::BackendDisconnected).await;
                                    return;
                                }
                            }
                        }
                        cache
                            .get_mut(&id)
                            .map(|window| {
                                window.focused = true;
                                WindowEvent::FocusChanged(Some(window.clone()))
                            })
                            .or(Some(WindowEvent::FocusChanged(None)))
                    }
                }
            }
            ParsedEvent::TitleUpdated { address, title } => {
                let id = WindowId::new(format!("hyprland:{session_id}:{address}"));
                cache.get_mut(&id).map(|window| {
                    window.title = Some(title);
                    WindowEvent::Updated(window.clone())
                })
            }
            ParsedEvent::Moved { address, workspace } => {
                let id = WindowId::new(format!("hyprland:{session_id}:{address}"));
                cache.get_mut(&id).map(|window| {
                    if let Some(workspace) = workspace {
                        window.scratchpad = workspace.starts_with("special:");
                        window.managed_hidden = workspace == special_workspace;
                        window.backend_tag =
                            window.managed_hidden.then(|| special_workspace.clone());
                        window.workspace = Some(workspace);
                    }
                    WindowEvent::Updated(window.clone())
                })
            }
            ParsedEvent::FloatingChanged { address, floating } => {
                let id = WindowId::new(format!("hyprland:{session_id}:{address}"));
                cache.get_mut(&id).map(|window| {
                    window.floating = Some(floating);
                    WindowEvent::Updated(window.clone())
                })
            }
        };
        if let Some(event) = event
            && sender.send(event).await.is_err()
        {
            return;
        }
    }
    let _ = sender.send(WindowEvent::BackendDisconnected).await;
}

async fn read_event_line(reader: &mut BufReader<UnixStream>) -> std::io::Result<Option<String>> {
    let mut bytes = Vec::with_capacity(256);
    loop {
        let byte = match reader.read_u8().await {
            Ok(byte) => byte,
            Err(error) if error.kind() == std::io::ErrorKind::UnexpectedEof && bytes.is_empty() => {
                return Ok(None);
            }
            Err(error) if error.kind() == std::io::ErrorKind::UnexpectedEof => {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::InvalidData,
                    "Hyprland event ended before its newline",
                ));
            }
            Err(error) => return Err(error),
        };
        if byte == b'\n' {
            break;
        }
        if bytes.len() == MAX_EVENT_LINE {
            return Err(std::io::Error::other(
                "Hyprland event exceeded the line size limit",
            ));
        }
        bytes.push(byte);
    }
    let line = String::from_utf8(bytes)
        .map_err(|error| std::io::Error::new(std::io::ErrorKind::InvalidData, error))?;
    Ok(Some(line.trim_end_matches('\r').to_owned()))
}

fn parse_event_line(line: &str) -> Option<ParsedEvent> {
    let (kind, payload) = line.trim_end_matches(['\r', '\n']).split_once(">>")?;
    match kind {
        "openwindow" => {
            let mut fields = payload.splitn(4, ',');
            let address = normalize_address(fields.next()?)?;
            let workspace = fields
                .next()
                .filter(|value| !value.is_empty())
                .map(str::to_owned);
            let class_name = fields
                .next()
                .filter(|value| !value.is_empty())
                .map(str::to_owned);
            let title = fields.next().map(str::to_owned);
            Some(ParsedEvent::Opened {
                address,
                workspace,
                class_name,
                title,
            })
        }
        "closewindow" => Some(ParsedEvent::Closed {
            address: normalize_address(payload.split(',').next()?)?,
        }),
        "activewindowv2" => {
            let payload = payload.trim();
            let address = if payload.is_empty() {
                None
            } else {
                Some(normalize_address(payload.split(',').next()?)?)
            };
            Some(ParsedEvent::Focused { address })
        }
        "windowtitlev2" => {
            let (address, title) = payload.split_once(',')?;
            Some(ParsedEvent::TitleUpdated {
                address: normalize_address(address)?,
                title: title.to_owned(),
            })
        }
        "movewindowv2" => {
            let mut fields = payload.splitn(3, ',');
            let address = normalize_address(fields.next()?)?;
            let workspace_id = fields.next().unwrap_or_default();
            let workspace_name = fields.next().unwrap_or_default();
            let workspace = if !workspace_name.is_empty() {
                Some(workspace_name.to_owned())
            } else if !workspace_id.is_empty() {
                Some(workspace_id.to_owned())
            } else {
                None
            };
            Some(ParsedEvent::Moved { address, workspace })
        }
        "changefloatingmode" => {
            let mut fields = payload.splitn(2, ',');
            let address = normalize_address(fields.next()?)?;
            let floating = match fields.next()?.trim() {
                "1" => true,
                "0" => false,
                _ => return None,
            };
            Some(ParsedEvent::FloatingChanged { address, floating })
        }
        _ => None,
    }
}

fn normalize_address(address: &str) -> Option<String> {
    let address = address.trim();
    let address = address
        .strip_prefix("0x")
        .or_else(|| address.strip_prefix("0X"))
        .unwrap_or(address);
    if address.is_empty()
        || address.len() > 16
        || !address.bytes().all(|byte| byte.is_ascii_hexdigit())
    {
        return None;
    }
    let value = u64::from_str_radix(address, 16).ok()?;
    (value != 0).then(|| format!("0x{value:x}"))
}

fn lua_dispatch(command: &str) -> Result<String> {
    let invalid = || Error::UnsupportedOperation("invalid Hyprland dispatcher".into());
    if let Some(address) = command.strip_prefix("closewindow address:") {
        let address = normalize_address(address).ok_or_else(invalid)?;
        return Ok(format!(
            "hl.dsp.window.close({{ window = 'address:{address}' }})"
        ));
    }
    let (workspace, address) = command
        .strip_prefix("movetoworkspacesilent ")
        .and_then(|args| args.split_once(",address:"))
        .ok_or_else(invalid)?;
    validate_workspace_target(workspace)?;
    let address = normalize_address(address).ok_or_else(invalid)?;
    Ok(format!(
        "hl.dsp.window.move({{ workspace = '{workspace}', follow = false, window = 'address:{address}' }})"
    ))
}

fn move_to_workspace_command(workspace: &str, address: &str) -> Result<String> {
    validate_workspace_target(workspace)?;
    let address =
        normalize_address(address).ok_or_else(|| Error::InvalidWindowId(address.to_owned()))?;
    Ok(format!(
        "movetoworkspacesilent {workspace},address:{address}"
    ))
}

fn close_window_command(address: &str) -> String {
    format!("closewindow address:{address}")
}

fn validate_workspace_name(workspace: &str) -> Result<()> {
    validate_workspace_component(workspace)?;
    if workspace.starts_with("special:") {
        return Err(Error::UnsupportedOperation(
            "workspace name cannot be safely used as a Hyprland dispatcher target".into(),
        ));
    }
    Ok(())
}

fn validate_workspace_target(workspace: &str) -> Result<()> {
    validate_workspace_component(workspace)?;
    if workspace.starts_with("special:") && !workspace.starts_with("special:aw-limiter-") {
        return Err(Error::UnsupportedOperation(
            "only aw-limiter-owned special workspaces can be targeted safely".into(),
        ));
    }
    Ok(())
}

fn validate_workspace_component(workspace: &str) -> Result<()> {
    if workspace.is_empty()
        || !workspace
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"._:-".contains(&byte))
    {
        return Err(Error::UnsupportedOperation(
            "workspace name cannot be safely used as a Hyprland dispatcher target".into(),
        ));
    }
    Ok(())
}

fn validate_runtime_dir(runtime_dir: &Path) -> Result<()> {
    if !runtime_dir.is_absolute() {
        return Err(Error::BackendUnavailable(
            "XDG_RUNTIME_DIR must be an absolute path".into(),
        ));
    }
    Ok(())
}

fn validate_signature(signature: &str) -> Result<()> {
    if signature.is_empty()
        || signature.len() > 128
        || !signature
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_' || byte == b'-')
    {
        return Err(Error::BackendUnavailable(
            "HYPRLAND_INSTANCE_SIGNATURE contains invalid path characters".into(),
        ));
    }
    Ok(())
}

fn checked_socket_identity(path: &Path) -> Result<(u64, u64)> {
    let metadata = fs::metadata(path).map_err(|error| {
        Error::BackendUnavailable(format!(
            "Hyprland socket {} is unavailable: {error}",
            path.display()
        ))
    })?;
    if !metadata.file_type().is_socket() {
        return Err(Error::BackendUnavailable(format!(
            "Hyprland IPC path {} is not a Unix socket",
            path.display()
        )));
    }
    Ok((metadata.dev(), metadata.ino()))
}

fn socket_identity(path: &Path) -> Option<(u64, u64)> {
    fs::metadata(path)
        .ok()
        .map(|metadata| (metadata.dev(), metadata.ino()))
}

fn state_file_path(instance_signature: &str) -> Result<PathBuf> {
    validate_signature(instance_signature)?;
    let state_home = if let Some(state_home) =
        env::var_os("XDG_STATE_HOME").filter(|value| !value.is_empty())
    {
        PathBuf::from(state_home)
    } else {
        let home = env::var_os("HOME")
            .filter(|value| !value.is_empty())
            .map(PathBuf::from)
            .ok_or_else(|| Error::BackendUnavailable("HOME and XDG_STATE_HOME are unset".into()))?;
        if !home.is_absolute() {
            return Err(Error::BackendUnavailable(
                "HOME must be an absolute path".into(),
            ));
        }
        home.join(".local").join("state")
    };
    if !state_home.is_absolute() {
        return Err(Error::BackendUnavailable(
            "XDG_STATE_HOME must be an absolute path".into(),
        ));
    }
    Ok(state_home
        .join("aw-limiter")
        .join(format!("hyprland-{instance_signature}.json")))
}

fn read_persisted_state_file(
    path: &Path,
    instance_signature: &str,
) -> Result<HashMap<String, OrphanRestriction>> {
    let state_dir = path
        .parent()
        .ok_or_else(|| Error::Backend("Hyprland recovery state has no parent directory".into()))?;
    ensure_secure_state_directory(state_dir)?;
    let file = match fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC)
        .open(path)
    {
        Ok(file) => file,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(HashMap::new()),
        Err(error) => {
            return Err(Error::Backend(format!(
                "cannot read Hyprland recovery state {}: {error}",
                path.display()
            )));
        }
    };
    let metadata = file.metadata()?;
    if !metadata.is_file() || metadata.uid() != unsafe { libc::geteuid() } {
        return Err(Error::Backend(
            "Hyprland recovery state is not a regular file owned by the current user".into(),
        ));
    }
    if metadata.mode() & 0o077 != 0 {
        file.set_permissions(fs::Permissions::from_mode(0o600))?;
    }

    let mut bytes = Vec::new();
    file.take((MAX_PERSISTED_STATE_BYTES + 1) as u64)
        .read_to_end(&mut bytes)?;
    let records = parse_persisted_state(&bytes, instance_signature)?;
    Ok(records
        .into_iter()
        .map(|record| (record.address.clone(), record))
        .collect())
}

fn parse_persisted_state(bytes: &[u8], instance_signature: &str) -> Result<Vec<OrphanRestriction>> {
    if bytes.len() > MAX_PERSISTED_STATE_BYTES {
        return Err(Error::Backend(
            "Hyprland recovery state exceeds the size limit".into(),
        ));
    }
    let state: PersistedState = serde_json::from_slice(bytes)
        .map_err(|error| Error::Backend(format!("invalid Hyprland recovery state: {error}")))?;
    if state.schema_version != PERSISTED_STATE_VERSION {
        return Err(Error::Backend(format!(
            "unsupported Hyprland recovery state version {}",
            state.schema_version
        )));
    }
    if state.restrictions.len() > MAX_PERSISTED_RESTRICTIONS {
        return Err(Error::Backend(
            "Hyprland recovery state contains too many windows".into(),
        ));
    }
    let mut addresses = HashMap::with_capacity(state.restrictions.len());
    for record in &state.restrictions {
        validate_persisted_restriction(record, instance_signature)?;
        if addresses.insert(record.address.as_str(), ()).is_some() {
            return Err(Error::Backend(
                "Hyprland recovery state contains duplicate window addresses".into(),
            ));
        }
    }
    Ok(state.restrictions)
}

fn serialize_persisted_state(
    instance_signature: &str,
    restrictions: &[OrphanRestriction],
) -> Result<Vec<u8>> {
    if restrictions.len() > MAX_PERSISTED_RESTRICTIONS {
        return Err(Error::Backend(
            "too many Hyprland windows to persist safely".into(),
        ));
    }
    let mut addresses = HashMap::with_capacity(restrictions.len());
    for record in restrictions {
        validate_persisted_restriction(record, instance_signature)?;
        if addresses.insert(record.address.as_str(), ()).is_some() {
            return Err(Error::Backend(
                "cannot persist duplicate Hyprland window addresses".into(),
            ));
        }
    }
    let mut restrictions = restrictions.to_vec();
    restrictions.sort_by(|left, right| left.address.cmp(&right.address));
    let bytes = serde_json::to_vec(&PersistedState {
        schema_version: PERSISTED_STATE_VERSION,
        restrictions,
    })?;
    if bytes.len() > MAX_PERSISTED_STATE_BYTES {
        return Err(Error::Backend(
            "Hyprland recovery state exceeds the size limit".into(),
        ));
    }
    Ok(bytes)
}

fn validate_persisted_restriction(
    record: &OrphanRestriction,
    instance_signature: &str,
) -> Result<()> {
    validate_signature(&record.instance_signature)?;
    if record.instance_signature != instance_signature {
        return Err(Error::Backend(
            "Hyprland recovery receipt belongs to a different compositor instance".into(),
        ));
    }
    if normalize_address(&record.address).as_deref() != Some(record.address.as_str()) {
        return Err(Error::Backend(
            "Hyprland recovery receipt contains an invalid window address".into(),
        ));
    }
    if !record.special_workspace.starts_with("special:aw-limiter-") {
        return Err(Error::Backend(
            "Hyprland recovery receipt contains a non-owned special workspace".into(),
        ));
    }
    validate_workspace_target(&record.special_workspace)?;
    validate_workspace_name(&record.original_workspace)?;
    validate_identity(&record.identity)
}

fn validate_identity(identity: &PersistedIdentity) -> Result<()> {
    let values = [
        identity.app_id.as_deref(),
        identity.class.as_deref(),
        identity.instance.as_deref(),
    ];
    let mut present = false;
    for value in values.into_iter().flatten() {
        present = true;
        if value.is_empty()
            || value.len() > MAX_IDENTITY_VALUE_BYTES
            || value.chars().any(char::is_control)
        {
            return Err(Error::Backend(
                "Hyprland recovery receipt contains invalid application identity data".into(),
            ));
        }
    }
    if identity.pid.is_some() {
        present = true;
    }
    if !present {
        return Err(Error::Backend(
            "Hyprland recovery receipt has no verifiable application identity".into(),
        ));
    }
    Ok(())
}

#[derive(Debug, Eq, PartialEq)]
enum RecoveryDecision {
    RetryLater,
    Forget,
    Restore(String),
}

#[derive(Default)]
struct OrphanRecoveryPlan {
    restore: Vec<(OrphanRestriction, String)>,
    retain: HashMap<String, OrphanRestriction>,
}

fn plan_orphan_recovery(
    records: &HashMap<String, OrphanRestriction>,
    instance_signature: &str,
    windows: &[Window],
) -> OrphanRecoveryPlan {
    let mut plan = OrphanRecoveryPlan::default();
    for (address, record) in records {
        match recovery_decision(record, instance_signature, windows) {
            RecoveryDecision::RetryLater => {
                plan.retain.insert(address.clone(), record.clone());
            }
            RecoveryDecision::Forget => {}
            RecoveryDecision::Restore(workspace) => {
                plan.restore.push((record.clone(), workspace));
            }
        }
    }
    plan
}

fn recovery_decision(
    record: &OrphanRestriction,
    instance_signature: &str,
    windows: &[Window],
) -> RecoveryDecision {
    if validate_persisted_restriction(record, instance_signature).is_err() {
        return RecoveryDecision::Forget;
    }
    let Some(current) = windows.iter().find(|window| {
        window.id.as_str().starts_with("hyprland:")
            && window
                .id
                .as_str()
                .rsplit(':')
                .next()
                .and_then(normalize_address)
                .as_deref()
                == Some(record.address.as_str())
    }) else {
        return RecoveryDecision::RetryLater;
    };
    if current.workspace.as_deref() != Some(record.special_workspace.as_str())
        || !record.identity.matches(current)
    {
        return RecoveryDecision::Forget;
    }
    RecoveryDecision::Restore(record.original_workspace.clone())
}

fn ensure_secure_state_directory(directory: &Path) -> Result<()> {
    fs::create_dir_all(directory)?;
    let metadata = fs::symlink_metadata(directory)?;
    if !metadata.file_type().is_dir() || metadata.uid() != unsafe { libc::geteuid() } {
        return Err(Error::Backend(
            "Hyprland recovery directory must be a real directory owned by the current user".into(),
        ));
    }
    fs::set_permissions(directory, fs::Permissions::from_mode(0o700))?;
    let metadata = fs::symlink_metadata(directory)?;
    if metadata.mode() & 0o077 != 0 {
        return Err(Error::Backend(
            "Hyprland recovery directory is accessible to other users".into(),
        ));
    }
    Ok(())
}

fn write_persisted_state_file(
    path: &Path,
    instance_signature: &str,
    restrictions: &[OrphanRestriction],
) -> Result<()> {
    let bytes = serialize_persisted_state(instance_signature, restrictions)?;
    let directory = path
        .parent()
        .ok_or_else(|| Error::Backend("Hyprland recovery state has no parent directory".into()))?;
    ensure_secure_state_directory(directory)?;
    if let Ok(metadata) = fs::symlink_metadata(path)
        && (metadata.file_type().is_symlink()
            || !metadata.is_file()
            || metadata.uid() != unsafe { libc::geteuid() })
    {
        return Err(Error::Backend(
            "Hyprland recovery state path is not a regular user-owned file".into(),
        ));
    }

    let file_name = path
        .file_name()
        .and_then(|name| name.to_str())
        .ok_or_else(|| Error::Backend("Hyprland recovery state has an invalid filename".into()))?;
    let temporary_path = directory.join(format!(
        ".{file_name}.{}.{}.tmp",
        std::process::id(),
        Uuid::new_v4().simple()
    ));
    let result = (|| {
        let mut file = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC)
            .open(&temporary_path)?;
        file.write_all(&bytes)?;
        file.sync_all()?;
        file.set_permissions(fs::Permissions::from_mode(0o600))?;
        drop(file);
        fs::rename(&temporary_path, path)?;
        fs::File::open(directory)?.sync_all()?;
        Ok::<(), Error>(())
    })();
    if result.is_err() {
        let _ = fs::remove_file(&temporary_path);
    }
    result
}

async fn persist_orphan_records(
    path: &Path,
    instance_signature: &str,
    records: &HashMap<String, OrphanRestriction>,
) -> Result<()> {
    let path = path.to_owned();
    let instance_signature = instance_signature.to_owned();
    let records = records.values().cloned().collect::<Vec<_>>();
    tokio::task::spawn_blocking(move || {
        write_persisted_state_file(&path, &instance_signature, &records)
    })
    .await
    .map_err(|error| Error::Backend(format!("Hyprland recovery file task failed: {error}")))?
}

async fn remove_orphan_record(
    records: &Arc<Mutex<HashMap<String, OrphanRestriction>>>,
    path: &Path,
    instance_signature: &str,
    address: &str,
) -> Result<()> {
    let mut records = records.lock().await;
    let Some(removed) = records.remove(address) else {
        return Ok(());
    };
    if let Err(error) = persist_orphan_records(path, instance_signature, &records).await {
        records.insert(address.to_owned(), removed);
        return Err(error);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::{io::AsyncReadExt, net::UnixListener};

    #[test]
    fn addresses_are_canonical_and_reject_invalid_or_null_values() {
        assert_eq!(normalize_address("0x0000AbC"), Some("0xabc".into()));
        assert_eq!(normalize_address("ABC"), Some("0xabc".into()));
        assert_eq!(normalize_address("0x0"), None);
        assert_eq!(normalize_address("not-an-address"), None);
        assert_eq!(normalize_address("0x10000000000000000"), None);
    }

    #[test]
    fn client_json_allows_missing_optional_fields_and_unknown_future_fields() {
        let client: ClientData = serde_json::from_value(json!({
            "address": "0xAbC",
            "class": "org.mozilla.firefox",
            "workspace": { "id": 4, "name": "4" },
            "visible": true,
            "xdgDescription": "future field"
        }))
        .unwrap();
        let window =
            client_to_window(client, "session", "special:aw-limiter-session", false).unwrap();
        assert_eq!(window.id.as_str(), "hyprland:session:0xabc");
        assert_eq!(window.app_id.as_deref(), Some("org.mozilla.firefox"));
        assert_eq!(window.workspace.as_deref(), Some("4"));
        assert_eq!(window.pid, None);
        assert_eq!(window.minimized, None);
    }

    #[test]
    fn events_parse_lifecycle_focus_move_and_titles_with_commas() {
        assert_eq!(
            parse_event_line("openwindow>>0xABC,2,firefox,Reading, later"),
            Some(ParsedEvent::Opened {
                address: "0xabc".into(),
                workspace: Some("2".into()),
                class_name: Some("firefox".into()),
                title: Some("Reading, later".into()),
            })
        );
        assert_eq!(
            parse_event_line("closewindow>>abc"),
            Some(ParsedEvent::Closed {
                address: "0xabc".into()
            })
        );
        assert_eq!(
            parse_event_line("activewindowv2>>"),
            Some(ParsedEvent::Focused { address: None })
        );
        assert_eq!(
            parse_event_line("windowtitlev2>>abc,one, two"),
            Some(ParsedEvent::TitleUpdated {
                address: "0xabc".into(),
                title: "one, two".into(),
            })
        );
        assert_eq!(
            parse_event_line("movewindowv2>>abc,3,work"),
            Some(ParsedEvent::Moved {
                address: "0xabc".into(),
                workspace: Some("work".into()),
            })
        );
    }

    #[test]
    fn generated_dispatchers_only_move_or_request_a_normal_close() {
        let hide = move_to_workspace_command("special:aw-limiter-test", "0x000A").unwrap();
        let restore = move_to_workspace_command("3", "0xa").unwrap();
        let close = close_window_command("0xa");
        assert_eq!(
            hide,
            "movetoworkspacesilent special:aw-limiter-test,address:0xa"
        );
        assert_eq!(restore, "movetoworkspacesilent 3,address:0xa");
        assert_eq!(close, "closewindow address:0xa");
        assert_eq!(
            lua_dispatch(&close).unwrap(),
            "hl.dsp.window.close({ window = 'address:0xa' })"
        );
        assert_eq!(
            lua_dispatch(&hide).unwrap(),
            "hl.dsp.window.move({ workspace = 'special:aw-limiter-test', follow = false, window = 'address:0xa' })"
        );
        assert!(lua_dispatch("movetoworkspacesilent bad'quote,address:0xa").is_err());
        for command in [hide, restore, close] {
            assert!(!command.contains("kill"));
            assert!(!command.contains("force"));
        }
    }

    #[test]
    fn workspace_names_that_break_dispatcher_framing_are_rejected() {
        assert!(move_to_workspace_command("work,dispatch exit", "0xa").is_err());
        assert!(move_to_workspace_command("work\ndispatch exit", "0xa").is_err());
        assert!(move_to_workspace_command("special:user", "0xa").is_err());
    }

    #[test]
    fn matching_orphan_restores_only_to_its_recorded_workspace() {
        let current = orphan_test_window("0xabc", "special:aw-limiter-old", "firefox");
        let saved = orphan_test_receipt(&current, "instance", "special:aw-limiter-old", "2");
        let records = HashMap::from([(saved.address.clone(), saved.clone())]);
        let plan = plan_orphan_recovery(&records, "instance", std::slice::from_ref(&current));

        assert_eq!(plan.restore, vec![(saved, "2".into())]);
        assert!(plan.retain.is_empty());
    }

    #[test]
    fn orphan_absent_from_successful_snapshot_is_retained_for_later_recovery() {
        let hidden = orphan_test_window("0xabc", "special:aw-limiter-old", "firefox");
        let saved = orphan_test_receipt(&hidden, "instance", "special:aw-limiter-old", "2");
        let records = HashMap::from([(saved.address.clone(), saved.clone())]);
        let plan = plan_orphan_recovery(&records, "instance", &[]);

        assert!(plan.restore.is_empty());
        assert_eq!(plan.retain.get("0xabc"), Some(&saved));
    }

    #[test]
    fn orphan_with_changed_application_identity_is_never_restored() {
        let expected = orphan_test_window("0xabc", "2", "firefox");
        let current = orphan_test_window("0xabc", "special:aw-limiter-old", "another-app");
        let saved = orphan_test_receipt(&expected, "instance", "special:aw-limiter-old", "2");
        let records = HashMap::from([(saved.address.clone(), saved)]);
        let plan = plan_orphan_recovery(&records, "instance", &[current]);

        assert!(plan.restore.is_empty());
        assert!(plan.retain.is_empty());
    }

    #[test]
    fn orphan_moved_by_user_is_never_restored_to_the_old_workspace() {
        let current = orphan_test_window("0xabc", "3", "firefox");
        let saved = orphan_test_receipt(&current, "instance", "special:aw-limiter-old", "2");
        let records = HashMap::from([(saved.address.clone(), saved)]);
        let plan = plan_orphan_recovery(&records, "instance", &[current]);

        assert!(plan.restore.is_empty());
        assert!(plan.retain.is_empty());
    }

    #[test]
    fn persisted_restrictions_round_trip_and_reject_wrong_or_oversized_state() {
        let window = orphan_test_window("0xabc", "special:aw-limiter-old", "firefox");
        let saved = orphan_test_receipt(&window, "instance", "special:aw-limiter-old", "2");
        let bytes = serialize_persisted_state("instance", std::slice::from_ref(&saved)).unwrap();

        let loaded = parse_persisted_state(&bytes, "instance").unwrap();
        assert_eq!(loaded, vec![saved]);
        assert!(parse_persisted_state(&bytes, "other-instance").is_err());
        assert!(
            parse_persisted_state(&vec![b' '; MAX_PERSISTED_STATE_BYTES + 1], "instance").is_err()
        );
    }

    #[test]
    fn persisted_state_file_is_private_and_loadable() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory
            .path()
            .join("aw-limiter")
            .join("hyprland-instance.json");
        let window = orphan_test_window("0xabc", "special:aw-limiter-old", "firefox");
        let saved = orphan_test_receipt(&window, "instance", "special:aw-limiter-old", "2");

        write_persisted_state_file(&path, "instance", std::slice::from_ref(&saved)).unwrap();

        let metadata = std::fs::metadata(&path).unwrap();
        assert_eq!(metadata.mode() & 0o777, 0o600);
        let loaded = read_persisted_state_file(&path, "instance").unwrap();
        assert_eq!(loaded.get("0xabc"), Some(&saved));
    }

    fn orphan_test_window(address: &str, workspace: &str, class: &str) -> Window {
        Window {
            id: WindowId::new(format!("hyprland:current:{address}")),
            app_id: Some(class.into()),
            class: Some(class.into()),
            instance: None,
            desktop_app_id: None,
            title: Some("not part of identity".into()),
            pid: Some(1234),
            workspace: Some(workspace.into()),
            focused: false,
            minimized: None,
            floating: Some(false),
            scratchpad: workspace.starts_with("special:"),
            managed_hidden: workspace.starts_with("special:aw-limiter-"),
            backend_tag: None,
        }
    }

    fn orphan_test_receipt(
        window: &Window,
        instance_signature: &str,
        special_workspace: &str,
        original_workspace: &str,
    ) -> OrphanRestriction {
        OrphanRestriction {
            instance_signature: instance_signature.into(),
            address: "0xabc".into(),
            special_workspace: special_workspace.into(),
            original_workspace: original_workspace.into(),
            identity: PersistedIdentity::from_window(window).unwrap(),
        }
    }

    #[tokio::test]
    async fn command_uses_one_connection_and_half_closes_before_reading_reply() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("command.sock");
        let listener = UnixListener::bind(&path).unwrap();
        let identity = checked_socket_identity(&path).unwrap();
        let server = tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.unwrap();
            let mut request = Vec::new();
            stream.read_to_end(&mut request).await.unwrap();
            assert_eq!(request, b"j/clients");
            stream.write_all(b"[]").await.unwrap();
        });

        let response = request_path(&path, identity, "j/clients").await.unwrap();
        assert_eq!(response, b"[]");
        server.await.unwrap();
    }

    #[tokio::test]
    async fn a_replaced_socket_is_rejected_before_sending_a_command() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("command.sock");
        let first = UnixListener::bind(&path).unwrap();
        let identity = checked_socket_identity(&path).unwrap();
        drop(first);
        std::fs::remove_file(&path).unwrap();
        let replacement = UnixListener::bind(&path).unwrap();
        let result = request_path(&path, identity, "j/clients").await;
        assert!(matches!(result, Err(Error::BackendUnavailable(_))));
        drop(replacement);
    }
}
