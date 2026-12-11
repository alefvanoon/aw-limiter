//! KDE Plasma 6 / KWin scripting bridge.
//!
//! KWin scripts do not expose arbitrary JavaScript methods over D-Bus. Instead,
//! this module owns a per-user D-Bus service and the KWin script initiates
//! versioned registration, event delivery, command polling, and acknowledgments.

use std::{
    collections::{HashMap, HashSet},
    sync::Arc,
    time::{Duration, Instant},
};

use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use serde_json::json;
use tokio::{
    sync::{Mutex, Notify, mpsc, oneshot},
    time::{interval, timeout},
};
use uuid::Uuid;
use zbus::{Connection, interface};

use crate::{
    desktop::{
        backend::{DesktopBackend, RestrictionReceipt, RestrictionStrategy, WindowEventStream},
        capabilities::Capabilities,
        model::{Window, WindowEvent, WindowId},
    },
    error::{Error, Result},
};

pub const PROTOCOL_VERSION: u32 = 1;
pub const DBUS_NAME: &str = "org.awlimiter.Desktop";
pub const DBUS_PATH: &str = "/org/awlimiter/Desktop";
pub const DBUS_INTERFACE: &str = "org.awlimiter.Desktop1";

const EVENT_CAPACITY: usize = 128;
const COMMAND_CAPACITY: usize = 32;
const MAX_SNAPSHOT_BYTES: usize = 2 * 1024 * 1024;
const MAX_EVENT_BYTES: usize = 64 * 1024;
const MAX_REPLY_BYTES: usize = 64 * 1024;
const REGISTRATION_TIMEOUT: Duration = Duration::from_secs(8);
const BRIDGE_STALE_AFTER: Duration = Duration::from_secs(40);
const COMMAND_WAIT: Duration = Duration::from_secs(12);
const COMMAND_RESULT_WAIT: Duration = Duration::from_secs(22);
const COMMAND_QUEUE_WAIT: Duration = Duration::from_secs(2);
const EVENT_REQUEST_ID_MAX: usize = 128;

#[derive(Clone)]
pub struct KdeBackend {
    state: Arc<Mutex<BridgeState>>,
    commands_tx: mpsc::Sender<QueuedCommand>,
    events_rx: Arc<Mutex<Option<mpsc::Receiver<WindowEvent>>>>,
    _connection: Arc<Connection>,
}

struct BridgeState {
    script_session_id: Option<String>,
    last_sequence: u64,
    windows: HashMap<String, Window>,
    owner_tokens: HashMap<String, String>,
    adoption_required: HashSet<String>,
    last_seen: Option<Instant>,
    disconnected: bool,
    awaiting_command: Option<String>,
    pending_commands: HashMap<String, oneshot::Sender<CommandResult>>,
    events_tx: mpsc::Sender<WindowEvent>,
    registered: Arc<Notify>,
}

impl BridgeState {
    fn new(events_tx: mpsc::Sender<WindowEvent>) -> Self {
        Self {
            script_session_id: None,
            last_sequence: 0,
            windows: HashMap::new(),
            owner_tokens: HashMap::new(),
            adoption_required: HashSet::new(),
            last_seen: None,
            disconnected: false,
            awaiting_command: None,
            pending_commands: HashMap::new(),
            events_tx,
            registered: Arc::new(Notify::new()),
        }
    }

    fn session_is_current(&self, session_id: &str) -> bool {
        self.script_session_id.as_deref() == Some(session_id)
    }

    fn is_healthy(&self) -> bool {
        self.script_session_id.is_some()
            && self
                .last_seen
                .is_some_and(|last_seen| last_seen.elapsed() <= BRIDGE_STALE_AFTER)
            && !self.disconnected
    }
}

struct BridgeInterface {
    state: Arc<Mutex<BridgeState>>,
    commands_rx: Arc<Mutex<mpsc::Receiver<QueuedCommand>>>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Snapshot {
    version: u32,
    session_id: String,
    sequence: u64,
    windows: Vec<WindowDto>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct WindowDto {
    internal_id: String,
    #[serde(default)]
    app_id: Option<String>,
    #[serde(default)]
    desktop_app_id: Option<String>,
    #[serde(default)]
    class: Option<String>,
    #[serde(default)]
    instance: Option<String>,
    #[serde(default)]
    pid: Option<u32>,
    #[serde(default)]
    focused: bool,
    #[serde(default)]
    minimized: Option<bool>,
    #[serde(default)]
    managed_hidden: bool,
    #[serde(default)]
    owner_token: Option<String>,
    #[serde(default)]
    minimizable: bool,
    #[serde(default)]
    closeable: bool,
}

#[derive(Debug, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
enum ScriptEvent {
    Opened { window: WindowDto },
    Closed { internal_id: String },
    Focus { window: Option<WindowDto> },
    Updated { window: WindowDto },
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(tag = "action", rename_all = "snake_case")]
enum CommandAction {
    Minimize { owner_token: String },
    Adopt { owner_token: String },
    Restore { owner_token: String },
    Close,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
struct CommandDto {
    version: u32,
    request_id: String,
    session_id: String,
    internal_id: String,
    expected: IdentityDto,
    command: CommandAction,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct IdentityDto {
    #[serde(default)]
    app_id: Option<String>,
    #[serde(default)]
    desktop_app_id: Option<String>,
    #[serde(default)]
    class: Option<String>,
    #[serde(default)]
    instance: Option<String>,
    #[serde(default)]
    pid: Option<u32>,
}

impl IdentityDto {
    fn from_window(window: &Window) -> Self {
        Self {
            app_id: window.app_id.clone(),
            desktop_app_id: window.desktop_app_id.clone(),
            class: window.class.clone(),
            instance: window.instance.clone(),
            pid: window.pid,
        }
    }

    fn has_any_identity(&self) -> bool {
        self.app_id.as_deref().is_some_and(non_empty)
            || self.desktop_app_id.as_deref().is_some_and(non_empty)
            || self.class.as_deref().is_some_and(non_empty)
            || self.instance.as_deref().is_some_and(non_empty)
            || self.pid.is_some()
    }

    fn matches(&self, other: &Self) -> bool {
        let fields = [
            (&self.app_id, &other.app_id),
            (&self.desktop_app_id, &other.desktop_app_id),
            (&self.class, &other.class),
            (&self.instance, &other.instance),
        ];
        fields.into_iter().all(|(expected, actual)| {
            expected
                .as_deref()
                .filter(|value| non_empty(value))
                .is_none_or(|value| actual.as_deref().is_some_and(|actual| actual == value))
        }) && self.pid.is_none_or(|pid| other.pid == Some(pid))
    }
}

struct QueuedCommand {
    dto: CommandDto,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct CommandResult {
    request_id: String,
    ok: bool,
    #[serde(default)]
    changed: bool,
    #[serde(default)]
    error: Option<String>,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
enum PollReply {
    Idle {
        request_id: String,
    },
    Command {
        request_id: String,
        command: Box<CommandDto>,
    },
    Resync {
        request_id: String,
    },
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct ReceiptData {
    session_id: String,
    owner_token: String,
    changed: bool,
    #[serde(default)]
    adoption_required: bool,
    identity: IdentityDto,
}

impl KdeBackend {
    /// Connect to the user's session bus and wait for an enabled KWin script to
    /// register. This does not start a script or run an external command.
    pub async fn connect() -> Result<Self> {
        let connection = Connection::session()
            .await
            .map_err(|error| Error::BackendUnavailable(format!("session D-Bus: {error}")))?;
        connection.request_name(DBUS_NAME).await.map_err(|error| {
            Error::BackendUnavailable(format!("D-Bus name {DBUS_NAME}: {error}"))
        })?;

        let (events_tx, events_rx) = mpsc::channel(EVENT_CAPACITY);
        let (commands_tx, commands_rx) = mpsc::channel(COMMAND_CAPACITY);
        let state = Arc::new(Mutex::new(BridgeState::new(events_tx)));
        let bridge = BridgeInterface {
            state: Arc::clone(&state),
            commands_rx: Arc::new(Mutex::new(commands_rx)),
        };
        connection
            .object_server()
            .at(DBUS_PATH, bridge)
            .await
            .map_err(|error| Error::BackendUnavailable(format!("register KWin bridge: {error}")))?;

        let backend = Self {
            state: Arc::clone(&state),
            commands_tx,
            events_rx: Arc::new(Mutex::new(Some(events_rx))),
            _connection: Arc::new(connection),
        };
        backend.wait_for_registration().await?;
        backend.start_health_monitor();
        Ok(backend)
    }

    async fn wait_for_registration(&self) -> Result<()> {
        let deadline = tokio::time::Instant::now() + REGISTRATION_TIMEOUT;
        loop {
            let registered = {
                let state = self.state.lock().await;
                state.script_session_id.is_some()
            };
            if registered {
                return Ok(());
            }
            let notifier = Arc::clone(&self.state.lock().await.registered);
            if timeout_at(deadline, notifier.notified()).await.is_err() {
                return Err(Error::MissingKWinScript);
            }
        }
    }

    fn start_health_monitor(&self) {
        let state = Arc::downgrade(&self.state);
        tokio::spawn(async move {
            let mut tick = interval(Duration::from_secs(10));
            loop {
                tick.tick().await;
                let Some(state) = state.upgrade() else {
                    break;
                };
                let mut state = state.lock().await;
                let stale = state.script_session_id.is_some()
                    && state
                        .last_seen
                        .is_some_and(|last_seen| last_seen.elapsed() > BRIDGE_STALE_AFTER);
                if stale && !state.disconnected {
                    state.disconnected = true;
                    let _ = state.events_tx.try_send(WindowEvent::BackendDisconnected);
                }
            }
        });
    }

    async fn current_session(&self) -> Result<String> {
        let state = self.state.lock().await;
        if !state.is_healthy() {
            return Err(Error::BackendUnavailable(
                "KWin script bridge is disconnected or stale".into(),
            ));
        }
        state
            .script_session_id
            .clone()
            .ok_or(Error::MissingKWinScript)
    }

    async fn lookup_window(&self, id: &WindowId) -> Result<(String, Window)> {
        let (session, internal_id) = parse_window_id(id)?;
        let state = self.state.lock().await;
        if !state.is_healthy() || !state.session_is_current(&session) {
            return Err(Error::WindowGone(id.to_string()));
        }
        state
            .windows
            .get(&internal_id)
            .cloned()
            .map(|window| (session, window))
            .ok_or_else(|| Error::WindowGone(id.to_string()))
    }

    async fn issue_command(
        &self,
        window: &Window,
        session_id: &str,
        action: CommandAction,
    ) -> Result<CommandResult> {
        let internal_id = internal_id_from_window_id(&window.id, session_id)?;
        let expected = IdentityDto::from_window(window);
        if !expected.has_any_identity() {
            return Err(Error::Backend(
                "KWin window has no stable application identity; refusing to alter it".into(),
            ));
        }
        let request_id = Uuid::new_v4().to_string();
        let dto = CommandDto {
            version: PROTOCOL_VERSION,
            request_id: request_id.clone(),
            session_id: session_id.to_string(),
            internal_id,
            expected,
            command: action,
        };
        let (reply_tx, reply_rx) = oneshot::channel();
        {
            let mut state = self.state.lock().await;
            if !state.is_healthy() || !state.session_is_current(session_id) {
                return Err(Error::BackendUnavailable(
                    "KWin script bridge disconnected before command".into(),
                ));
            }
            if state.pending_commands.len() >= COMMAND_CAPACITY {
                return Err(Error::Backend(
                    "KWin command queue is full; retry after the bridge catches up".into(),
                ));
            }
            state.pending_commands.insert(request_id.clone(), reply_tx);
        }

        let queued = QueuedCommand { dto };
        let send_result = timeout(COMMAND_QUEUE_WAIT, self.commands_tx.send(queued)).await;
        if !matches!(send_result, Ok(Ok(()))) {
            self.remove_pending(&request_id).await;
            return Err(Error::BackendUnavailable(
                "KWin script is not polling for commands".into(),
            ));
        }

        match timeout(COMMAND_RESULT_WAIT, reply_rx).await {
            Ok(Ok(result)) => Ok(result),
            Ok(Err(_)) => Err(Error::BackendUnavailable(
                "KWin script session ended while applying the command".into(),
            )),
            Err(_) => {
                self.remove_pending(&request_id).await;
                Err(Error::BackendUnavailable(
                    "KWin did not acknowledge the command before its deadline".into(),
                ))
            }
        }
    }

    async fn remove_pending(&self, request_id: &str) {
        self.state.lock().await.pending_commands.remove(request_id);
    }

    async fn run_minimize(&self, window: &Window, session: &str) -> Result<RestrictionReceipt> {
        let internal_id = internal_id_from_window_id(&window.id, session)?;
        let owner_token = {
            let mut state = self.state.lock().await;
            if !state.session_is_current(session) {
                return Err(Error::WindowGone(window.id.to_string()));
            }
            state
                .owner_tokens
                .entry(internal_id)
                .or_insert_with(|| Uuid::new_v4().to_string())
                .clone()
        };
        let result = self
            .issue_command(
                window,
                session,
                CommandAction::Minimize {
                    owner_token: owner_token.clone(),
                },
            )
            .await?;
        ensure_command_success(&result)?;
        if !result.changed {
            let mut state = self.state.lock().await;
            let internal_id = internal_id_from_window_id(&window.id, session)?;
            state.owner_tokens.remove(&internal_id);
            state.adoption_required.remove(&internal_id);
        }
        Ok(RestrictionReceipt {
            window_id: window.id.clone(),
            strategy: RestrictionStrategy::Minimize,
            backend_data: json!({
                "session_id": session,
                "owner_token": owner_token,
                "changed": result.changed,
                "identity": IdentityDto::from_window(window),
            }),
        })
    }

    async fn restore_receipt(&self, receipt: &RestrictionReceipt) -> Result<()> {
        if receipt.strategy != RestrictionStrategy::Minimize {
            return Err(Error::UnsupportedOperation(
                "KWin can restore only aw-limiter-owned minimized windows".into(),
            ));
        }
        let data: ReceiptData =
            serde_json::from_value(receipt.backend_data.clone()).map_err(|error| {
                Error::Backend(format!("invalid KWin restriction receipt: {error}"))
            })?;
        if !data.changed {
            return Ok(());
        }
        if !valid_request_id(&data.owner_token) || !data.identity.has_any_identity() {
            return Err(Error::Backend("invalid KWin ownership receipt".into()));
        }
        let (session, internal_id) = parse_window_id(&receipt.window_id)?;
        if session != data.session_id {
            return Err(Error::InvalidWindowId(receipt.window_id.to_string()));
        }
        let window = {
            let state = self.state.lock().await;
            if !state.is_healthy() || !state.session_is_current(&session) {
                return Err(Error::WindowGone(receipt.window_id.to_string()));
            }
            state
                .windows
                .get(&internal_id)
                .cloned()
                .ok_or_else(|| Error::WindowGone(receipt.window_id.to_string()))?
        };
        if !IdentityDto::from_window(&window).matches(&data.identity) {
            return Err(Error::WindowGone(receipt.window_id.to_string()));
        }
        let result = self
            .issue_command(
                &window,
                &session,
                CommandAction::Restore {
                    owner_token: data.owner_token,
                },
            )
            .await?;
        ensure_command_success(&result)?;
        let mut state = self.state.lock().await;
        state.owner_tokens.remove(&internal_id);
        state.adoption_required.remove(&internal_id);
        Ok(())
    }
}

#[async_trait]
impl DesktopBackend for KdeBackend {
    fn name(&self) -> &'static str {
        "KDE Plasma 6 (KWin script bridge)"
    }

    fn capabilities(&self) -> Capabilities {
        Capabilities {
            list_windows: true,
            focused_window: true,
            window_events: true,
            hide: false,
            minimize: true,
            restore: true,
            close: true,
        }
    }

    async fn health_check(&self) -> Result<()> {
        if self.state.lock().await.is_healthy() {
            Ok(())
        } else {
            Err(Error::BackendUnavailable(
                "KWin script bridge is disconnected or stale".into(),
            ))
        }
    }

    async fn list_windows(&self) -> Result<Vec<Window>> {
        let state = self.state.lock().await;
        if !state.is_healthy() {
            return Err(Error::BackendUnavailable(
                "KWin script bridge is disconnected or stale".into(),
            ));
        }
        let mut windows: Vec<_> = state.windows.values().cloned().collect();
        windows.sort_by(|left, right| left.id.cmp(&right.id));
        Ok(windows)
    }

    async fn focused_window(&self) -> Result<Option<Window>> {
        Ok(self
            .list_windows()
            .await?
            .into_iter()
            .find(|window| window.focused))
    }

    async fn prepare_for_reconnect(&self) -> Result<()> {
        match timeout(
            Duration::from_secs(3),
            self._connection.release_name(DBUS_NAME),
        )
        .await
        {
            Ok(Ok(_)) => Ok(()),
            Ok(Err(error)) => Err(Error::BackendUnavailable(format!(
                "could not release KWin bridge D-Bus name before reconnect: {error}"
            ))),
            Err(_) => Err(Error::BackendUnavailable(
                "timed out releasing KWin bridge D-Bus name before reconnect".into(),
            )),
        }
    }

    async fn subscribe(&self) -> Result<WindowEventStream> {
        self.events_rx
            .lock()
            .await
            .take()
            .ok_or_else(|| Error::Backend("KWin event stream was already subscribed".into()))
    }

    async fn restrict_window(
        &self,
        id: &WindowId,
        strategy: RestrictionStrategy,
    ) -> Result<RestrictionReceipt> {
        let (_, window) = self.lookup_window(id).await?;
        self.restrict_snapshot_window(&window, strategy)
            .await
            .map(|mut receipt| {
                if receipt.window_id != *id {
                    receipt.window_id = id.clone();
                }
                receipt
            })
    }

    async fn restrict_snapshot_window(
        &self,
        window: &Window,
        strategy: RestrictionStrategy,
    ) -> Result<RestrictionReceipt> {
        let (session, current) = self.lookup_window(&window.id).await?;
        if !IdentityDto::from_window(window).matches(&IdentityDto::from_window(&current)) {
            return Err(Error::WindowGone(window.id.to_string()));
        }
        if matches!(strategy, RestrictionStrategy::Hide) {
            return Err(Error::UnsupportedOperation(
                "KWin window.hidden is read-only; use minimize".into(),
            ));
        }
        self.run_minimize(&current, &session).await
    }

    async fn request_close_window(&self, id: &WindowId) -> Result<()> {
        let (session, window) = self.lookup_window(id).await?;
        let result = self
            .issue_command(&window, &session, CommandAction::Close)
            .await?;
        ensure_command_success(&result)
    }

    async fn request_close_snapshot_window(&self, window: &Window) -> Result<()> {
        let (session, current) = self.lookup_window(&window.id).await?;
        if !IdentityDto::from_window(window).matches(&IdentityDto::from_window(&current)) {
            return Err(Error::WindowGone(window.id.to_string()));
        }
        let result = self
            .issue_command(&current, &session, CommandAction::Close)
            .await?;
        ensure_command_success(&result)
    }

    async fn restore_window(&self, receipt: &RestrictionReceipt) -> Result<()> {
        self.restore_receipt(receipt).await
    }

    async fn recover_orphaned_restrictions(&self) -> Result<usize> {
        // A still-running script returns its ownership tokens in the
        // registration snapshot. After a script reload those tokens are gone,
        // so only positively identified windows are eligible for recovery.
        let session = self.current_session().await?;
        let receipts = {
            let state = self.state.lock().await;
            state
                .windows
                .values()
                .filter(|window| window.managed_hidden)
                .filter_map(|window| {
                    let internal_id = internal_id_from_window_id(&window.id, &session).ok()?;
                    let owner_token = state.owner_tokens.get(&internal_id)?.clone();
                    Some(RestrictionReceipt {
                        window_id: window.id.clone(),
                        strategy: RestrictionStrategy::Minimize,
                        backend_data: json!({
                            "session_id": session.clone(),
                            "owner_token": owner_token,
                            "changed": true,
                            "adoption_required": state.adoption_required.contains(&internal_id),
                            "identity": IdentityDto::from_window(window),
                        }),
                    })
                })
                .collect::<Vec<_>>()
        };
        let mut restored = 0;
        for receipt in receipts {
            let data: ReceiptData =
                serde_json::from_value(receipt.backend_data.clone()).map_err(|error| {
                    Error::Backend(format!("invalid KWin recovery receipt: {error}"))
                })?;
            let (session, window) = self.lookup_window(&receipt.window_id).await?;
            if !IdentityDto::from_window(&window).matches(&data.identity) {
                return Err(Error::WindowGone(receipt.window_id.to_string()));
            }
            if data.adoption_required {
                let adopted = self
                    .issue_command(
                        &window,
                        &session,
                        CommandAction::Adopt {
                            owner_token: data.owner_token,
                        },
                    )
                    .await?;
                ensure_command_success(&adopted)?;
            }
            self.restore_receipt(&receipt).await?;
            restored += 1;
        }
        Ok(restored)
    }
}

#[interface(name = "org.awlimiter.Desktop1")]
impl BridgeInterface {
    #[zbus(name = "Register")]
    async fn register(
        &self,
        version: u32,
        request_id: String,
        session_id: String,
        sequence: u64,
        snapshot_json: String,
    ) -> String {
        if version != PROTOCOL_VERSION
            || !valid_request_id(&request_id)
            || !valid_session_id(&session_id)
            || snapshot_json.len() > MAX_SNAPSHOT_BYTES
        {
            return status_json("error", "invalid registration envelope");
        }
        let snapshot: Snapshot = match serde_json::from_str(&snapshot_json) {
            Ok(snapshot) => snapshot,
            Err(error) => return status_json("error", &format!("invalid snapshot: {error}")),
        };
        if snapshot.version != PROTOCOL_VERSION
            || snapshot.session_id != session_id
            || snapshot.sequence != sequence
        {
            return status_json("error", "registration version/session/sequence mismatch");
        }
        let mut windows = match snapshot_windows(&session_id, &snapshot.windows) {
            Ok(windows) => windows,
            Err(error) => return status_json("error", &error),
        };
        let mut owner_tokens = snapshot_owner_tokens(&snapshot.windows);
        let mut adoption_required = HashSet::new();
        let notifier;
        let send_reconnected;
        {
            let mut state = self.state.lock().await;
            let session_changed = state.script_session_id.as_deref() != Some(&session_id);
            if session_changed {
                for (_, pending) in state.pending_commands.drain() {
                    let _ = pending.send(CommandResult {
                        request_id: String::new(),
                        ok: false,
                        changed: false,
                        error: Some("KWin script session restarted".into()),
                    });
                }
                state.awaiting_command = None;
                (owner_tokens, adoption_required) = rebind_script_ownership(
                    &state.windows,
                    &state.owner_tokens,
                    &mut windows,
                    owner_tokens,
                );
                state.disconnected = true;
            }
            send_reconnected = state.disconnected || state.script_session_id.is_none();
            if send_reconnected
                && state
                    .events_tx
                    .try_send(WindowEvent::BackendReconnected)
                    .is_err()
            {
                // Preserve bounded memory. The script retries registration and
                // gets a fresh full snapshot once the consumer drains the queue.
                return status_json("resync", "event queue is full");
            }
            state.script_session_id = Some(session_id.clone());
            state.last_sequence = snapshot.sequence;
            state.windows = windows;
            state.owner_tokens = owner_tokens;
            state.adoption_required = adoption_required;
            state.last_seen = Some(Instant::now());
            state.disconnected = false;
            notifier = Arc::clone(&state.registered);
        }
        notifier.notify_one();
        status_json("ok", "registered")
    }

    #[zbus(name = "Event")]
    async fn event(
        &self,
        session_id: String,
        request_id: String,
        sequence: u64,
        event_json: String,
    ) -> String {
        if !valid_request_id(&request_id) || event_json.len() > MAX_EVENT_BYTES {
            return status_json("error", "invalid event envelope");
        }
        let event: ScriptEvent = match serde_json::from_str(&event_json) {
            Ok(event) => event,
            Err(error) => return status_json("error", &format!("invalid event: {error}")),
        };
        let mut state = self.state.lock().await;
        if !state.session_is_current(&session_id) || !valid_session_id(&session_id) {
            return status_json("resync", "script session changed");
        }
        if sequence <= state.last_sequence {
            state.last_seen = Some(Instant::now());
            return status_json("duplicate", "event already applied");
        }
        if sequence != state.last_sequence.saturating_add(1) {
            return status_json("resync", "event sequence gap");
        }
        let applied = match apply_script_event(&state.windows, &session_id, event) {
            Ok(applied) => applied,
            Err(error) => return status_json("error", &error),
        };
        // `try_send` is non-blocking and the queue is bounded. If full, do not
        // advance sequence/state; the script will register a fresh snapshot.
        if state.events_tx.try_send(applied.event.clone()).is_err() {
            return status_json("resync", "event queue is full");
        }
        state.windows = applied.windows;
        state.last_sequence = sequence;
        state.last_seen = Some(Instant::now());
        if let Some(internal_id) = applied.closed_internal_id {
            state.owner_tokens.remove(&internal_id);
            state.adoption_required.remove(&internal_id);
        }
        if let Some((internal_id, owner_token)) = applied.ownership_update {
            if let Some(owner_token) = owner_token {
                state.owner_tokens.insert(internal_id.clone(), owner_token);
                state.adoption_required.remove(&internal_id);
            } else {
                state.owner_tokens.remove(&internal_id);
                state.adoption_required.remove(&internal_id);
            }
        }
        status_json("ok", "event applied")
    }

    #[zbus(name = "AwaitCommand")]
    async fn await_command(&self, session_id: String, request_id: String) -> String {
        if !valid_request_id(&request_id) {
            return poll_reply_json(PollReply::Resync { request_id });
        }
        {
            let mut state = self.state.lock().await;
            if !state.session_is_current(&session_id) || !valid_session_id(&session_id) {
                return poll_reply_json(PollReply::Resync { request_id });
            }
            if state.awaiting_command.is_some() {
                return poll_reply_json(PollReply::Resync { request_id });
            }
            state.awaiting_command = Some(request_id.clone());
            state.last_seen = Some(Instant::now());
        }

        let deadline = tokio::time::Instant::now() + COMMAND_WAIT;
        let command = loop {
            let mut receiver = self.commands_rx.lock().await;
            match timeout_at(deadline, receiver.recv()).await {
                Ok(Some(command)) if command.dto.session_id == session_id => break Some(command),
                Ok(Some(_stale_command)) => continue,
                Ok(None) | Err(_) => break None,
            }
        };
        let current = {
            let mut state = self.state.lock().await;
            if state.awaiting_command.as_deref() == Some(&request_id) {
                state.awaiting_command = None;
            }
            if state.session_is_current(&session_id) {
                state.last_seen = Some(Instant::now());
                true
            } else {
                false
            }
        };
        if !current {
            return poll_reply_json(PollReply::Resync { request_id });
        }
        match command {
            Some(command) => poll_reply_json(PollReply::Command {
                request_id,
                command: Box::new(command.dto),
            }),
            None => poll_reply_json(PollReply::Idle { request_id }),
        }
    }

    #[zbus(name = "Complete")]
    async fn complete(
        &self,
        session_id: String,
        request_id: String,
        result_json: String,
    ) -> String {
        if result_json.len() > MAX_REPLY_BYTES || !valid_request_id(&request_id) {
            return status_json("error", "invalid command result envelope");
        }
        let result: CommandResult = match serde_json::from_str(&result_json) {
            Ok(result) => result,
            Err(error) => return status_json("error", &format!("invalid command result: {error}")),
        };
        if result.request_id != request_id {
            return status_json("error", "command request ID mismatch");
        }
        let mut state = self.state.lock().await;
        if !state.session_is_current(&session_id) {
            return status_json("resync", "script session changed");
        }
        if let Some(reply) = state.pending_commands.remove(&request_id) {
            let _ = reply.send(result);
            state.last_seen = Some(Instant::now());
            status_json("ok", "command completed")
        } else {
            status_json("duplicate", "command no longer pending")
        }
    }
}

struct AppliedEvent {
    windows: HashMap<String, Window>,
    event: WindowEvent,
    closed_internal_id: Option<String>,
    ownership_update: Option<(String, Option<String>)>,
}

fn apply_script_event(
    old: &HashMap<String, Window>,
    session_id: &str,
    event: ScriptEvent,
) -> std::result::Result<AppliedEvent, String> {
    let mut windows = old.clone();
    let mut closed_internal_id = None;
    let mut ownership_update = None;
    let normalized = match event {
        ScriptEvent::Opened { window } => {
            ownership_update = Some(dto_owner_update(&window)?);
            let window = dto_to_window(session_id, window)?;
            windows.insert(
                internal_id_from_window_id(&window.id, session_id)
                    .map_err(|error| error.to_string())?,
                window.clone(),
            );
            WindowEvent::Opened(window)
        }
        ScriptEvent::Updated { window } => {
            ownership_update = Some(dto_owner_update(&window)?);
            let window = dto_to_window(session_id, window)?;
            windows.insert(
                internal_id_from_window_id(&window.id, session_id)
                    .map_err(|error| error.to_string())?,
                window.clone(),
            );
            WindowEvent::Updated(window)
        }
        ScriptEvent::Closed { internal_id } => {
            validate_internal_id(&internal_id)?;
            windows.remove(&internal_id);
            closed_internal_id = Some(internal_id.clone());
            WindowEvent::Closed(WindowId::new(window_id(session_id, &internal_id)))
        }
        ScriptEvent::Focus { window } => {
            for existing in windows.values_mut() {
                existing.focused = false;
            }
            match window {
                Some(dto) => {
                    ownership_update = Some(dto_owner_update(&dto)?);
                    let mut focused = dto_to_window(session_id, dto)?;
                    focused.focused = true;
                    windows.insert(
                        internal_id_from_window_id(&focused.id, session_id)
                            .map_err(|error| error.to_string())?,
                        focused.clone(),
                    );
                    WindowEvent::FocusChanged(Some(focused))
                }
                None => WindowEvent::FocusChanged(None),
            }
        }
    };
    Ok(AppliedEvent {
        windows,
        event: normalized,
        closed_internal_id,
        ownership_update,
    })
}

fn snapshot_windows(
    session_id: &str,
    dtos: &[WindowDto],
) -> std::result::Result<HashMap<String, Window>, String> {
    if dtos.len() > 4096 {
        return Err("snapshot contains too many windows".into());
    }
    let mut windows = HashMap::with_capacity(dtos.len());
    for dto in dtos.iter().cloned() {
        let window = dto_to_window(session_id, dto)?;
        let internal_id = internal_id_from_window_id(&window.id, session_id)
            .map_err(|error| error.to_string())?;
        if windows.insert(internal_id, window).is_some() {
            return Err("snapshot contains duplicate internal window IDs".into());
        }
    }
    Ok(windows)
}

fn snapshot_owner_tokens(dtos: &[WindowDto]) -> HashMap<String, String> {
    dtos.iter()
        .filter_map(|dto| {
            let (_, owner_token) = dto_owner_update(dto).ok()?;
            owner_token.map(|owner_token| (dto.internal_id.clone(), owner_token))
        })
        .collect()
}

fn rebind_script_ownership(
    old_windows: &HashMap<String, Window>,
    old_owner_tokens: &HashMap<String, String>,
    new_windows: &mut HashMap<String, Window>,
    mut new_owner_tokens: HashMap<String, String>,
) -> (HashMap<String, String>, HashSet<String>) {
    let mut adoption_required = HashSet::new();
    for (internal_id, owner_token) in old_owner_tokens {
        if new_owner_tokens.contains_key(internal_id) || !valid_request_id(owner_token) {
            continue;
        }
        let Some(old_window) = old_windows.get(internal_id) else {
            continue;
        };
        let Some(new_window) = new_windows.get_mut(internal_id) else {
            continue;
        };
        if old_window.managed_hidden
            && old_window.minimized == Some(true)
            && new_window.minimized == Some(true)
            && old_window.same_application_identity(new_window)
        {
            new_window.managed_hidden = true;
            new_owner_tokens.insert(internal_id.clone(), owner_token.clone());
            adoption_required.insert(internal_id.clone());
        }
    }
    (new_owner_tokens, adoption_required)
}

fn dto_owner_update(dto: &WindowDto) -> std::result::Result<(String, Option<String>), String> {
    validate_internal_id(&dto.internal_id)?;
    let owner_token = if dto.managed_hidden
        && dto.minimized == Some(true)
        && dto.owner_token.as_deref().is_some_and(valid_request_id)
    {
        dto.owner_token.clone()
    } else {
        None
    };
    Ok((dto.internal_id.clone(), owner_token))
}

fn dto_to_window(session_id: &str, dto: WindowDto) -> std::result::Result<Window, String> {
    validate_internal_id(&dto.internal_id)?;
    Ok(Window {
        id: WindowId::new(window_id(session_id, &dto.internal_id)),
        app_id: clean_optional(dto.app_id),
        class: clean_optional(dto.class),
        instance: clean_optional(dto.instance),
        desktop_app_id: clean_optional(dto.desktop_app_id),
        // KWin caption is intentionally not exported: window titles can
        // contain private document names and are not needed for enforcement.
        title: None,
        pid: dto.pid.filter(|pid| *pid > 0),
        workspace: None,
        focused: dto.focused,
        minimized: dto.minimized,
        floating: None,
        scratchpad: false,
        managed_hidden: dto.managed_hidden
            && dto.minimized == Some(true)
            && dto.owner_token.as_deref().is_some_and(valid_request_id),
        backend_tag: None,
    })
}

fn parse_window_id(id: &WindowId) -> Result<(String, String)> {
    let parts: Vec<_> = id.as_str().splitn(3, ':').collect();
    if parts.len() != 3 || parts[0] != "kwin" {
        return Err(Error::InvalidWindowId(id.to_string()));
    }
    if !valid_session_id(parts[1]) || validate_internal_id(parts[2]).is_err() {
        return Err(Error::InvalidWindowId(id.to_string()));
    }
    Ok((parts[1].to_string(), parts[2].to_string()))
}

fn internal_id_from_window_id(id: &WindowId, session_id: &str) -> Result<String> {
    let (session, internal_id) = parse_window_id(id)?;
    if session != session_id {
        return Err(Error::InvalidWindowId(id.to_string()));
    }
    Ok(internal_id)
}

fn window_id(session_id: &str, internal_id: &str) -> String {
    format!("kwin:{session_id}:{internal_id}")
}

fn validate_internal_id(value: &str) -> std::result::Result<(), String> {
    let raw = value
        .strip_prefix('{')
        .and_then(|value| value.strip_suffix('}'))
        .unwrap_or(value);
    if Uuid::parse_str(raw).is_err() {
        return Err("KWin internalId is not a UUID".into());
    }
    Ok(())
}

fn valid_session_id(value: &str) -> bool {
    (8..=96).contains(&value.len())
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
}

fn valid_request_id(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= EVENT_REQUEST_ID_MAX
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-' || byte == b'_')
}

fn clean_optional(value: Option<String>) -> Option<String> {
    value.and_then(|value| {
        let trimmed = value.trim();
        (!trimmed.is_empty()).then(|| trimmed.to_string())
    })
}

fn non_empty(value: &str) -> bool {
    !value.trim().is_empty()
}

fn ensure_command_success(result: &CommandResult) -> Result<()> {
    if result.ok {
        Ok(())
    } else {
        Err(Error::Backend(
            result
                .error
                .clone()
                .unwrap_or_else(|| "KWin rejected a window command".into()),
        ))
    }
}

fn status_json(status: &str, message: &str) -> String {
    json!({"status": status, "message": message}).to_string()
}

fn poll_reply_json(reply: PollReply) -> String {
    serde_json::to_string(&reply).unwrap_or_else(|_| "{}".into())
}

async fn timeout_at<T>(
    deadline: tokio::time::Instant,
    future: impl std::future::Future<Output = T>,
) -> std::result::Result<T, tokio::time::error::Elapsed> {
    timeout(
        deadline.saturating_duration_since(tokio::time::Instant::now()),
        future,
    )
    .await
}

#[cfg(test)]
mod tests {
    use super::*;

    const SESSION: &str = "kwin-session-1234";

    fn dto(id: &str) -> WindowDto {
        WindowDto {
            internal_id: id.into(),
            app_id: Some("org.mozilla.firefox".into()),
            desktop_app_id: Some("firefox.desktop".into()),
            class: Some("firefox".into()),
            instance: Some("Navigator".into()),
            pid: Some(1234),
            focused: false,
            minimized: Some(false),
            managed_hidden: false,
            owner_token: None,
            minimizable: true,
            closeable: true,
        }
    }

    fn valid_uuid() -> String {
        "a2d4d7fb-32a1-4f4d-8a11-0e571abb1340".into()
    }

    #[test]
    fn window_ids_include_session_and_reject_cross_session_or_malformed_ids() {
        let id = WindowId::new(window_id(SESSION, &valid_uuid()));
        assert_eq!(
            parse_window_id(&id).unwrap(),
            (SESSION.into(), valid_uuid())
        );
        assert!(parse_window_id(&WindowId::new("kwin:other:bad")).is_err());
        assert!(internal_id_from_window_id(&id, "another-session").is_err());
    }

    #[test]
    fn snapshots_reject_duplicates_and_omit_private_window_titles() {
        let uuid = valid_uuid();
        let windows = snapshot_windows(SESSION, &[dto(&uuid)]).unwrap();
        let window = windows.get(&uuid).unwrap();
        assert_eq!(window.desktop_app_id.as_deref(), Some("firefox.desktop"));
        assert_eq!(window.title, None);
        assert_eq!(window.id.as_str(), window_id(SESSION, &uuid));
        assert!(snapshot_windows(SESSION, &[dto(&uuid), dto(&uuid)]).is_err());
    }

    #[test]
    fn script_reload_rebinds_only_matching_aw_limiter_owned_minimized_windows() {
        let uuid = valid_uuid();
        let mut previously_owned = dto(&uuid);
        previously_owned.minimized = Some(true);
        previously_owned.managed_hidden = true;
        previously_owned.owner_token = Some("owner-token-1".into());
        let old_windows = snapshot_windows(SESSION, &[previously_owned.clone()]).unwrap();
        let old_owners = snapshot_owner_tokens(&[previously_owned]);

        let mut still_minimized = dto(&uuid);
        still_minimized.minimized = Some(true);
        let new_session = "kwin-session-5678";
        let mut new_windows = snapshot_windows(new_session, &[still_minimized]).unwrap();
        let (owners, adoption_required) =
            rebind_script_ownership(&old_windows, &old_owners, &mut new_windows, HashMap::new());
        assert_eq!(owners.get(&uuid).map(String::as_str), Some("owner-token-1"));
        assert!(adoption_required.contains(&uuid));
        assert!(new_windows.get(&uuid).unwrap().managed_hidden);

        let mut current_script_owner = dto(&uuid);
        current_script_owner.minimized = Some(true);
        current_script_owner.managed_hidden = true;
        current_script_owner.owner_token = Some("owner-token-1".into());
        let mut current_windows =
            snapshot_windows(new_session, &[current_script_owner.clone()]).unwrap();
        let current_tokens = snapshot_owner_tokens(&[current_script_owner]);
        let (owners, adoption_required) = rebind_script_ownership(
            &old_windows,
            &old_owners,
            &mut current_windows,
            current_tokens,
        );
        assert_eq!(owners.get(&uuid).map(String::as_str), Some("owner-token-1"));
        assert!(adoption_required.is_empty());

        let mut unrelated = dto(&uuid);
        unrelated.minimized = Some(true);
        unrelated.class = Some("different-app".into());
        let mut unrelated_windows = snapshot_windows(new_session, &[unrelated]).unwrap();
        let (owners, adoption_required) = rebind_script_ownership(
            &old_windows,
            &old_owners,
            &mut unrelated_windows,
            HashMap::new(),
        );
        assert!(owners.is_empty());
        assert!(adoption_required.is_empty());
        assert!(!unrelated_windows.get(&uuid).unwrap().managed_hidden);

        let mut user_minimized = dto(&uuid);
        user_minimized.minimized = Some(false);
        let mut visible_windows = snapshot_windows(new_session, &[user_minimized]).unwrap();
        let (owners, adoption_required) = rebind_script_ownership(
            &old_windows,
            &old_owners,
            &mut visible_windows,
            HashMap::new(),
        );
        assert!(owners.is_empty());
        assert!(adoption_required.is_empty());
    }

    #[test]
    fn event_application_is_ordered_deduplicable_and_focus_updates_snapshot() {
        let first = valid_uuid();
        let mut windows = snapshot_windows(SESSION, &[dto(&first)]).unwrap();
        let mut focus = dto(&first);
        focus.focused = true;
        let applied = apply_script_event(
            &windows,
            SESSION,
            ScriptEvent::Focus {
                window: Some(focus),
            },
        )
        .unwrap();
        windows = applied.windows;
        assert!(windows.get(&first).unwrap().focused);
        assert!(matches!(applied.event, WindowEvent::FocusChanged(Some(_))));

        let removed = apply_script_event(
            &windows,
            SESSION,
            ScriptEvent::Closed {
                internal_id: first.clone(),
            },
        )
        .unwrap();
        assert!(!removed.windows.contains_key(&first));
        assert!(matches!(removed.event, WindowEvent::Closed(_)));
    }

    #[test]
    fn identity_check_ignores_title_but_rejects_recycled_window_identity() {
        let mut expected = dto(&valid_uuid());
        let expected_window = dto_to_window(SESSION, expected.clone()).unwrap();
        let identity = IdentityDto::from_window(&expected_window);
        expected.class = Some("different-window-class".into());
        let current = dto_to_window(SESSION, expected).unwrap();
        assert!(!identity.matches(&IdentityDto::from_window(&current)));
    }

    #[test]
    fn request_and_session_ids_are_bounded_and_character_limited() {
        assert!(valid_request_id("req_123-abc"));
        assert!(!valid_request_id("bad id"));
        assert!(!valid_request_id(&"x".repeat(EVENT_REQUEST_ID_MAX + 1)));
        assert!(valid_session_id(SESSION));
        assert!(!valid_session_id("bad/session"));
    }
}
