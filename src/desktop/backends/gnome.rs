use std::collections::HashSet;

use async_trait::async_trait;
use futures_util::StreamExt;
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::Value;
use tokio::sync::mpsc;
use zbus::{Connection, Proxy};

use crate::{
    desktop::{
        backend::{DesktopBackend, RestrictionReceipt, RestrictionStrategy, WindowEventStream},
        capabilities::Capabilities,
        model::{Window, WindowEvent, WindowId},
    },
    error::{Error, Result},
};

const SERVICE_NAME: &str = "org.awlimiter.Gnome";
const OBJECT_PATH: &str = "/org/awlimiter/Gnome";
const INTERFACE_NAME: &str = "org.awlimiter.Gnome1";
const DBUS_NAME: &str = "org.freedesktop.DBus";
const DBUS_PATH: &str = "/org/freedesktop/DBus";
const DBUS_INTERFACE: &str = "org.freedesktop.DBus";
const PROTOCOL_VERSION: u32 = 1;
const EVENT_QUEUE_CAPACITY: usize = 128;

pub struct GnomeBackend {
    connection: Connection,
    session_id: String,
}

#[derive(Debug, Deserialize)]
#[serde(bound(deserialize = "T: Deserialize<'de>"))]
struct BridgeReply<T> {
    version: u32,
    ok: bool,
    #[serde(default)]
    value: Option<T>,
    #[serde(default)]
    error: Option<String>,
    #[serde(default)]
    message: Option<String>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
struct GnomeReceipt {
    protocol_version: u32,
    session_id: String,
    window_id: String,
    prior_minimized: bool,
    changed: bool,
}

#[derive(Debug, Deserialize)]
struct RecoveryResult {
    restored: usize,
}

impl GnomeBackend {
    pub async fn connect() -> Result<Self> {
        let connection = Connection::session().await.map_err(|error| {
            Error::BackendUnavailable(format!("cannot connect to the session D-Bus: {error}"))
        })?;
        let proxy = bridge_proxy(&connection)
            .await
            .map_err(|_| Error::MissingGnomeExtension)?;
        let version: u32 = proxy
            .call("GetProtocolVersion", &())
            .await
            .map_err(|_| Error::MissingGnomeExtension)?;
        if version != PROTOCOL_VERSION {
            return Err(Error::Protocol(format!(
                "GNOME bridge protocol version {version} is unsupported (expected {PROTOCOL_VERSION})"
            )));
        }
        let session_id: String = proxy
            .call("GetSessionId", &())
            .await
            .map_err(|_| Error::MissingGnomeExtension)?;
        validate_session_id(&session_id)?;

        Ok(Self {
            connection,
            session_id,
        })
    }

    fn validate_id(&self, id: &WindowId) -> Result<()> {
        validate_window_id(id.as_str(), &self.session_id)
    }

    async fn bridge_proxy(&self) -> Result<Proxy<'_>> {
        bridge_proxy(&self.connection)
            .await
            .map_err(|error| dbus_error("GNOME bridge", error))
    }

    async fn call_string<B>(&self, method: &str, body: &B) -> Result<String>
    where
        B: Serialize + zbus::zvariant::DynamicType,
    {
        let proxy = self.bridge_proxy().await?;
        proxy
            .call(method, body)
            .await
            .map_err(|error| dbus_error(method, error))
    }

    async fn ensure_current_session(&self) -> Result<()> {
        let proxy = self.bridge_proxy().await?;
        let version: u32 = proxy
            .call("GetProtocolVersion", &())
            .await
            .map_err(|error| dbus_error("GetProtocolVersion", error))?;
        let session_id: String = proxy
            .call("GetSessionId", &())
            .await
            .map_err(|error| dbus_error("GetSessionId", error))?;
        if version != PROTOCOL_VERSION || session_id != self.session_id {
            return Err(Error::BackendUnavailable(
                "GNOME Shell extension restarted; window identifiers are no longer valid".into(),
            ));
        }
        Ok(())
    }
}

#[async_trait]
impl DesktopBackend for GnomeBackend {
    fn name(&self) -> &'static str {
        "gnome"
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
        self.ensure_current_session().await
    }

    async fn list_windows(&self) -> Result<Vec<Window>> {
        let raw = self.call_string("ListWindows", &()).await?;
        parse_windows_json(&raw, &self.session_id)
    }

    async fn focused_window(&self) -> Result<Option<Window>> {
        let raw = self.call_string("GetFocusedWindow", &()).await?;
        parse_focused_json(&raw, &self.session_id)
    }

    async fn subscribe(&self) -> Result<WindowEventStream> {
        self.ensure_current_session().await?;
        let bridge = self.bridge_proxy().await?;
        let mut opened = bridge
            .receive_signal("WindowOpened")
            .await
            .map_err(|error| dbus_error("subscribe WindowOpened", error))?;
        let mut closed = bridge
            .receive_signal("WindowClosed")
            .await
            .map_err(|error| dbus_error("subscribe WindowClosed", error))?;
        let mut focused = bridge
            .receive_signal("FocusChanged")
            .await
            .map_err(|error| dbus_error("subscribe FocusChanged", error))?;
        let mut updated = bridge
            .receive_signal("WindowUpdated")
            .await
            .map_err(|error| dbus_error("subscribe WindowUpdated", error))?;

        let dbus = Proxy::new(&self.connection, DBUS_NAME, DBUS_PATH, DBUS_INTERFACE)
            .await
            .map_err(|error| dbus_error("session bus owner monitor", error))?;
        let mut owner_changes = dbus
            .receive_signal("NameOwnerChanged")
            .await
            .map_err(|error| dbus_error("subscribe NameOwnerChanged", error))?;

        let session_id = self.session_id.clone();
        let (sender, receiver) = mpsc::channel(EVENT_QUEUE_CAPACITY);
        tokio::spawn(async move {
            loop {
                tokio::select! {
                    message = opened.next() => {
                        if !forward_window_signal(message, "WindowOpened", &session_id, &sender).await {
                            disconnect(&sender).await;
                            break;
                        }
                    }
                    message = closed.next() => {
                        if !forward_window_signal(message, "WindowClosed", &session_id, &sender).await {
                            disconnect(&sender).await;
                            break;
                        }
                    }
                    message = focused.next() => {
                        if !forward_window_signal(message, "FocusChanged", &session_id, &sender).await {
                            disconnect(&sender).await;
                            break;
                        }
                    }
                    message = updated.next() => {
                        if !forward_window_signal(message, "WindowUpdated", &session_id, &sender).await {
                            disconnect(&sender).await;
                            break;
                        }
                    }
                    message = owner_changes.next() => {
                        match message {
                            Some(message) => {
                                let parsed = message.body().deserialize::<(String, String, String)>();
                                match parsed {
                                    Ok((name, old_owner, new_owner))
                                        if name == SERVICE_NAME
                                            && !old_owner.is_empty()
                                            && old_owner != new_owner =>
                                    {
                                        disconnect(&sender).await;
                                        break;
                                    }
                                    Ok(_) => {}
                                    Err(error) => tracing::debug!(%error, "ignored malformed D-Bus owner notification"),
                                }
                            }
                            None => {
                                disconnect(&sender).await;
                                break;
                            }
                        }
                    }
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
        self.validate_id(id)?;
        if !matches!(
            strategy,
            RestrictionStrategy::Auto | RestrictionStrategy::Minimize
        ) {
            return Err(Error::UnsupportedOperation(
                "GNOME supports minimize and close; it has no window hide or scratchpad operation"
                    .into(),
            ));
        }

        let raw = self.call_string("MinimizeWindow", &(id.as_str(),)).await?;
        let receipt: GnomeReceipt = decode_reply(&raw)?;
        self.validate_receipt(id, &receipt)?;
        Ok(RestrictionReceipt {
            window_id: id.clone(),
            strategy: RestrictionStrategy::Minimize,
            backend_data: serde_json::to_value(receipt)?,
        })
    }

    async fn restrict_snapshot_window(
        &self,
        window: &Window,
        strategy: RestrictionStrategy,
    ) -> Result<RestrictionReceipt> {
        self.validate_id(&window.id)?;
        if !matches!(
            strategy,
            RestrictionStrategy::Auto | RestrictionStrategy::Minimize
        ) {
            return Err(Error::UnsupportedOperation(
                "GNOME supports minimize and close; it has no window hide or scratchpad operation"
                    .into(),
            ));
        }
        let current = self
            .list_windows()
            .await?
            .into_iter()
            .find(|current| current.id == window.id)
            .ok_or_else(|| Error::WindowGone(window.id.to_string()))?;
        if !window.same_application_identity(&current) {
            return Err(Error::WindowGone(window.id.to_string()));
        }
        self.restrict_window(&window.id, strategy).await
    }

    async fn request_close_window(&self, id: &WindowId) -> Result<()> {
        self.validate_id(id)?;
        let raw = self.call_string("RequestClose", &(id.as_str(),)).await?;
        let _: Value = decode_reply(&raw)?;
        Ok(())
    }

    async fn request_close_snapshot_window(&self, window: &Window) -> Result<()> {
        self.validate_id(&window.id)?;
        let current = self
            .list_windows()
            .await?
            .into_iter()
            .find(|current| current.id == window.id)
            .ok_or_else(|| Error::WindowGone(window.id.to_string()))?;
        if !window.same_application_identity(&current) {
            return Err(Error::WindowGone(window.id.to_string()));
        }
        self.request_close_window(&window.id).await
    }

    async fn restore_window(&self, receipt: &RestrictionReceipt) -> Result<()> {
        if receipt.strategy != RestrictionStrategy::Minimize {
            return Err(Error::UnsupportedOperation(
                "GNOME restore requires a minimize receipt".into(),
            ));
        }
        self.validate_id(&receipt.window_id)?;
        let backend_receipt: GnomeReceipt = serde_json::from_value(receipt.backend_data.clone())
            .map_err(|error| Error::Protocol(format!("invalid GNOME restore receipt: {error}")))?;
        self.validate_receipt(&receipt.window_id, &backend_receipt)?;

        let raw = self
            .call_string(
                "RestoreWindow",
                &(serde_json::to_string(&backend_receipt)?,),
            )
            .await?;
        let _: Value = decode_reply(&raw)?;
        Ok(())
    }

    async fn recover_orphaned_restrictions(&self) -> Result<usize> {
        let raw = self.call_string("RecoverOrphanedRestrictions", &()).await?;
        let result: RecoveryResult = decode_reply(&raw)?;
        Ok(result.restored)
    }
}

impl GnomeBackend {
    fn validate_receipt(&self, id: &WindowId, receipt: &GnomeReceipt) -> Result<()> {
        if receipt.protocol_version != PROTOCOL_VERSION
            || receipt.session_id != self.session_id
            || receipt.window_id != id.as_str()
        {
            return Err(Error::Protocol(
                "GNOME returned a receipt for a different session or window".into(),
            ));
        }
        Ok(())
    }
}

async fn bridge_proxy(connection: &Connection) -> zbus::Result<Proxy<'_>> {
    Proxy::new(connection, SERVICE_NAME, OBJECT_PATH, INTERFACE_NAME).await
}

fn dbus_error(operation: &str, error: zbus::Error) -> Error {
    Error::BackendUnavailable(format!("GNOME {operation} failed: {error}"))
}

fn validate_session_id(session_id: &str) -> Result<()> {
    if session_id.is_empty()
        || session_id.len() > 128
        || session_id.contains(':')
        || session_id.chars().any(char::is_whitespace)
    {
        return Err(Error::Protocol(
            "GNOME extension returned an invalid session identifier".into(),
        ));
    }
    Ok(())
}

fn validate_window_id(id: &str, session_id: &str) -> Result<()> {
    let prefix = format!("gnome:{session_id}:");
    let sequence = id
        .strip_prefix(&prefix)
        .ok_or_else(|| Error::InvalidWindowId(id.to_owned()))?;
    if sequence.is_empty() || sequence.parse::<u64>().is_err() {
        return Err(Error::InvalidWindowId(id.to_owned()));
    }
    Ok(())
}

fn normalize_window(mut window: Window, session_id: &str) -> Result<Window> {
    validate_window_id(window.id.as_str(), session_id)?;
    window.app_id = nonempty(window.app_id);
    window.desktop_app_id = nonempty(window.desktop_app_id);
    window.class = nonempty(window.class);
    window.instance = nonempty(window.instance);
    // Keep document titles out of the daemon's event and diagnostics stream.
    window.title = None;
    window.workspace = None;
    window.floating = None;
    window.scratchpad = false;
    window.managed_hidden = false;
    window.backend_tag = None;
    Ok(window)
}

fn nonempty(value: Option<String>) -> Option<String> {
    value.filter(|value| !value.trim().is_empty())
}

pub fn parse_windows_json(raw: &str, session_id: &str) -> Result<Vec<Window>> {
    let windows: Vec<Window> = serde_json::from_str(raw)
        .map_err(|error| Error::Protocol(format!("invalid GNOME window list: {error}")))?;
    let mut ids = HashSet::with_capacity(windows.len());
    windows
        .into_iter()
        .map(|window| {
            let window = normalize_window(window, session_id)?;
            if !ids.insert(window.id.clone()) {
                return Err(Error::Protocol(format!(
                    "GNOME returned duplicate window identifier {}",
                    window.id
                )));
            }
            Ok(window)
        })
        .collect()
}

pub fn parse_focused_json(raw: &str, session_id: &str) -> Result<Option<Window>> {
    let window: Option<Window> = serde_json::from_str(raw)
        .map_err(|error| Error::Protocol(format!("invalid GNOME focused window: {error}")))?;
    window
        .map(|window| normalize_window(window, session_id))
        .transpose()
}

fn decode_reply<T: DeserializeOwned>(raw: &str) -> Result<T> {
    let reply: BridgeReply<T> = serde_json::from_str(raw)
        .map_err(|error| Error::Protocol(format!("invalid GNOME bridge response: {error}")))?;
    if reply.version != PROTOCOL_VERSION {
        return Err(Error::Protocol(format!(
            "GNOME bridge response version {} is unsupported",
            reply.version
        )));
    }
    if !reply.ok {
        let message = reply.message.unwrap_or_else(|| "operation failed".into());
        return match reply.error.as_deref() {
            Some("window_gone") => Err(Error::WindowGone(message)),
            Some("invalid_window_id") => Err(Error::InvalidWindowId(message)),
            Some("invalid_receipt") => Err(Error::Protocol(message)),
            Some("unsupported") | Some("not_minimizable") | Some("not_closeable") => {
                Err(Error::UnsupportedOperation(message))
            }
            Some(code) => Err(Error::Backend(format!("GNOME {code}: {message}"))),
            None => Err(Error::Backend(format!("GNOME operation failed: {message}"))),
        };
    }
    reply
        .value
        .ok_or_else(|| Error::Protocol("GNOME bridge response has no value".into()))
}

async fn forward_window_signal(
    message: Option<zbus::Message>,
    signal: &str,
    session_id: &str,
    sender: &mpsc::Sender<WindowEvent>,
) -> bool {
    let message = match message {
        Some(message) => message,
        None => return false,
    };
    let body = match message.body().deserialize::<String>() {
        Ok(body) => body,
        Err(error) => {
            tracing::warn!(%error, signal, "GNOME signal had an invalid body");
            return true;
        }
    };
    let event = match signal {
        "WindowOpened" => match parse_focused_json(&body, session_id) {
            Ok(Some(window)) => Some(WindowEvent::Opened(window)),
            Ok(None) => {
                tracing::warn!("GNOME emitted an empty WindowOpened event");
                None
            }
            Err(error) => {
                tracing::warn!(%error, "ignored invalid GNOME window-opened event");
                None
            }
        },
        "WindowUpdated" => match parse_focused_json(&body, session_id) {
            Ok(Some(window)) => Some(WindowEvent::Updated(window)),
            Ok(None) => None,
            Err(error) => {
                tracing::warn!(%error, "ignored invalid GNOME window-updated event");
                None
            }
        },
        "FocusChanged" => match parse_focused_json(&body, session_id) {
            Ok(window) => Some(WindowEvent::FocusChanged(window)),
            Err(error) => {
                tracing::warn!(%error, "ignored invalid GNOME focus event");
                None
            }
        },
        "WindowClosed" => match validate_window_id(&body, session_id) {
            Ok(()) => Some(WindowEvent::Closed(WindowId::new(body))),
            Err(error) => {
                tracing::warn!(%error, "ignored invalid GNOME window-closed event");
                None
            }
        },
        _ => None,
    };
    if let Some(event) = event {
        sender.send(event).await.is_ok()
    } else {
        true
    }
}

async fn disconnect(sender: &mpsc::Sender<WindowEvent>) {
    let _ = sender.send(WindowEvent::BackendDisconnected).await;
}
