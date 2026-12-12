use std::{
    collections::BTreeMap,
    fmt::Display,
    io,
    os::fd::{AsRawFd, RawFd},
    sync::Arc,
};

use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::{
    io::{Interest, unix::AsyncFd},
    sync::mpsc,
};
use uuid::Uuid;
use x11rb::{
    CURRENT_TIME, NONE,
    connection::Connection,
    errors::ReplyError,
    protocol::xproto::{
        Atom, AtomEnum, ClientMessageEvent, ConnectionExt as _, EventMask, PropMode,
        Window as XWindow,
    },
    rust_connection::RustConnection,
    wrapper::ConnectionExt as _,
    x11_utils::X11Error,
};

use crate::{
    desktop::{
        backend::{DesktopBackend, RestrictionReceipt, RestrictionStrategy, WindowEventStream},
        capabilities::Capabilities,
        model::{Window, WindowEvent, WindowId},
    },
    error::{Error, Result},
};

const EVENT_QUEUE_CAPACITY: usize = 128;
const MAX_PROPERTY_ITEMS: u32 = 65_536;
const ICONIC_STATE: u32 = 3;
const BAD_WINDOW_ERROR_CODE: u8 = 3;

#[derive(Clone, Copy)]
struct Atoms {
    net_supporting_wm_check: Atom,
    net_client_list: Atom,
    net_active_window: Atom,
    net_current_desktop: Atom,
    net_desktop_names: Atom,
    net_wm_desktop: Atom,
    net_wm_name: Atom,
    net_wm_pid: Atom,
    net_wm_state: Atom,
    net_wm_state_hidden: Atom,
    net_wm_allowed_actions: Atom,
    net_wm_action_minimize: Atom,
    gtk_application_id: Atom,
    utf8_string: Atom,
    wm_class: Atom,
    wm_name: Atom,
    wm_state: Atom,
    wm_protocols: Atom,
    wm_delete_window: Atom,
    wm_change_state: Atom,
    aw_limiter_restriction: Atom,
}

const MAX_RESTRICTION_MARKER_BYTES: usize = 4096;

struct X11EventFd(Arc<X11Connection>);

impl AsRawFd for X11EventFd {
    fn as_raw_fd(&self) -> RawFd {
        self.0.connection.stream().as_raw_fd()
    }
}

async fn io_or_closed<T, R, F>(
    descriptor: &AsyncFd<T>,
    sender: &mpsc::Sender<WindowEvent>,
    mut operation: F,
) -> Result<Option<R>>
where
    T: AsRawFd + Send + Sync,
    R: Send,
    F: FnMut(&T) -> io::Result<R> + Send,
{
    loop {
        // x11rb may read unsolicited events while a synchronous snapshot waits
        // for its replies. Such events are already in its internal queue, so
        // inspect that queue before sleeping on the socket descriptor again.
        if sender.is_closed() {
            return Ok(None);
        }
        match operation(descriptor.get_ref()) {
            Ok(value) => return Ok(Some(value)),
            Err(error) if error.kind() == io::ErrorKind::WouldBlock => {}
            Err(error) => {
                return Err(backend_error(
                    "reading from the X11 event connection",
                    error,
                ));
            }
        }

        let mut readiness = tokio::select! {
            biased;
            _ = sender.closed() => return Ok(None),
            readiness = descriptor.readable() => readiness
                .map_err(|error| backend_error("waiting for X11 event readiness", error))?,
        };
        match readiness.try_io(|inner| operation(inner.get_ref())) {
            Ok(Ok(value)) => return Ok(Some(value)),
            Ok(Err(error)) => {
                return Err(backend_error(
                    "reading from the X11 event connection",
                    error,
                ));
            }
            Err(_) => continue,
        }
    }
}

#[derive(Clone, Debug, Deserialize, Serialize)]
struct RestrictionMarker {
    version: u8,
    app_id: Option<String>,
    class: Option<String>,
    instance: Option<String>,
    desktop_app_id: Option<String>,
    pid: Option<u32>,
}

impl RestrictionMarker {
    fn from_window(window: &Window) -> Self {
        Self {
            version: 1,
            app_id: window.app_id.clone(),
            class: window.class.clone(),
            instance: window.instance.clone(),
            desktop_app_id: window.desktop_app_id.clone(),
            pid: window.pid,
        }
    }

    fn matches(&self, window: &Window) -> bool {
        if self.version != 1 {
            return false;
        }
        let expected = [
            (&self.desktop_app_id, &window.desktop_app_id),
            (&self.app_id, &window.app_id),
            (&self.class, &window.class),
            (&self.instance, &window.instance),
        ];
        let mut identity_present = false;
        for (expected, current) in expected {
            if let Some(expected) = expected.as_deref().filter(|value| !value.trim().is_empty()) {
                identity_present = true;
                if current.as_deref() != Some(expected) {
                    return false;
                }
            }
        }
        if let Some(pid) = self.pid {
            identity_present = true;
            if window.pid != Some(pid) {
                return false;
            }
        }
        identity_present
    }
}

struct X11Connection {
    connection: RustConnection,
    root: XWindow,
    display: Option<String>,
    session_id: String,
    atoms: Atoms,
    supported: Vec<Atom>,
    wm_supporting_window: Option<XWindow>,
}

pub struct X11Backend {
    connection: Arc<X11Connection>,
}

impl X11Backend {
    /// Connect to the selected X display and require the EWMH client-list
    /// contract before advertising this backend. `display` is normally the
    /// session's `DISPLAY` value; it is passed explicitly for deterministic
    /// backend detection and tests.
    pub async fn connect(display: Option<String>) -> Result<Self> {
        let session_id = Uuid::new_v4().to_string();
        let connection = tokio::task::spawn_blocking(move || {
            let connection = X11Connection::connect(display, session_id)?;
            connection.health_check()?;
            Ok::<_, Error>(connection)
        })
        .await
        .map_err(|error| Error::Backend(format!("X11 connection task failed: {error}")))??;
        Ok(Self {
            connection: Arc::new(connection),
        })
    }

    async fn run<T, F>(&self, action: F) -> Result<T>
    where
        T: Send + 'static,
        F: FnOnce(Arc<X11Connection>) -> Result<T> + Send + 'static,
    {
        let connection = self.connection.clone();
        tokio::task::spawn_blocking(move || action(connection))
            .await
            .map_err(|error| Error::Backend(format!("X11 operation task failed: {error}")))?
    }
}

impl X11Connection {
    fn connect(display: Option<String>, session_id: String) -> Result<Self> {
        if display.as_deref().is_none_or(str::is_empty) {
            return Err(Error::BackendUnavailable("DISPLAY is unset".into()));
        }
        let (connection, screen_num) = x11rb::connect(display.as_deref()).map_err(|error| {
            Error::BackendUnavailable(format!("could not connect to X11: {error}"))
        })?;
        let screen =
            connection.setup().roots.get(screen_num).ok_or_else(|| {
                Error::BackendUnavailable("X11 reported no default screen".into())
            })?;
        let root = screen.root;
        let atoms = Atoms::intern(&connection)?;
        let net_supported = intern_atom(&connection, b"_NET_SUPPORTED")?;
        let supported = property_u32(&connection, root, net_supported, AtomEnum::ATOM.into())?;
        let supporting_window = property_u32(
            &connection,
            root,
            atoms.net_supporting_wm_check,
            AtomEnum::WINDOW.into(),
        )?
        .first()
        .copied()
        .filter(|window| *window != NONE);

        Ok(Self {
            connection,
            root,
            display,
            session_id,
            atoms,
            supported,
            wm_supporting_window: supporting_window,
        })
    }

    fn health_check(&self) -> Result<()> {
        if !self.supports(self.atoms.net_client_list) {
            return Err(Error::BackendUnavailable(
                "the X11 window manager does not advertise EWMH _NET_CLIENT_LIST; generic X11 window discovery is unavailable".into(),
            ));
        }
        if let Some(window) = self.wm_supporting_window {
            let check = property_u32(
                &self.connection,
                window,
                self.atoms.net_supporting_wm_check,
                AtomEnum::WINDOW.into(),
            )?;
            if check.first().copied() != Some(window) {
                return Err(Error::BackendUnavailable(
                    "the X11 window manager's EWMH support window is invalid".into(),
                ));
            }
        }
        Ok(())
    }

    fn capabilities(&self) -> Capabilities {
        let wm_supports_icccm = self.wm_supporting_window.is_some();
        Capabilities {
            list_windows: self.supports(self.atoms.net_client_list),
            focused_window: self.supports(self.atoms.net_active_window),
            window_events: window_events_supported(
                &self.supported,
                self.atoms.net_client_list,
                self.atoms.net_active_window,
            ),
            hide: false,
            // EWMH-compatible WMs implement the ICCCM WM_CHANGE_STATE request.
            minimize: wm_supports_icccm && self.supports(self.atoms.net_wm_allowed_actions),
            restore: wm_supports_icccm,
            close: wm_supports_icccm,
        }
    }

    fn supports(&self, atom: Atom) -> bool {
        self.supported.contains(&atom)
    }

    fn list_windows(&self) -> Result<Vec<Window>> {
        if !self.supports(self.atoms.net_client_list) {
            return Err(Error::UnsupportedOperation(
                "window listing requires EWMH _NET_CLIENT_LIST support".into(),
            ));
        }
        let active = self.active_window();
        let desktop_names = self.desktop_names()?;
        let client_ids = property_u32(
            &self.connection,
            self.root,
            self.atoms.net_client_list,
            AtomEnum::WINDOW.into(),
        )?;
        let mut windows = Vec::with_capacity(client_ids.len());
        for xid in client_ids.into_iter().filter(|window| *window != NONE) {
            match self.read_window(xid, active, &desktop_names) {
                Ok(window) => windows.push(window),
                // EWMH's client list and property reads are separate requests. A client can
                // disappear between them, which is an ordinary window-close race.
                Err(Error::WindowGone(_)) => continue,
                Err(error) => return Err(error),
            }
        }
        Ok(windows)
    }

    fn focused_window(&self) -> Result<Option<Window>> {
        if !self.supports(self.atoms.net_active_window) {
            return Err(Error::UnsupportedOperation(
                "focused-window discovery requires EWMH _NET_ACTIVE_WINDOW support".into(),
            ));
        }
        let Some(active) = self.active_window() else {
            return Ok(None);
        };
        let active_id = self.window_id(active);
        self.list_windows()
            .map(|windows| windows.into_iter().find(|window| window.id == active_id))
    }

    fn active_window(&self) -> Option<XWindow> {
        if !self.supports(self.atoms.net_active_window) {
            return None;
        }
        property_u32(
            &self.connection,
            self.root,
            self.atoms.net_active_window,
            AtomEnum::WINDOW.into(),
        )
        .ok()?
        .first()
        .copied()
        .filter(|window| *window != NONE)
    }

    fn desktop_names(&self) -> Result<Vec<String>> {
        let value = self.property_bytes(
            self.root,
            self.atoms.net_desktop_names,
            self.atoms.utf8_string,
        )?;
        Ok(value
            .split(|byte| *byte == 0)
            .map(|name| String::from_utf8_lossy(name).trim().to_owned())
            .collect())
    }

    fn read_window(
        &self,
        xid: XWindow,
        active: Option<XWindow>,
        desktop_names: &[String],
    ) -> Result<Window> {
        let class_data = self.property_bytes(xid, self.atoms.wm_class, AtomEnum::STRING.into())?;
        let (instance, class) = parse_wm_class(&class_data);
        let gtk_app_id = nonempty_text(self.property_bytes(
            xid,
            self.atoms.gtk_application_id,
            self.atoms.utf8_string,
        )?);
        let title = self.window_title(xid)?;
        let pid = property_u32(
            &self.connection,
            xid,
            self.atoms.net_wm_pid,
            AtomEnum::CARDINAL.into(),
        )?
        .first()
        .copied()
        .filter(|pid| *pid != 0);
        let desktop = property_u32(
            &self.connection,
            xid,
            self.atoms.net_wm_desktop,
            AtomEnum::CARDINAL.into(),
        )?
        .first()
        .copied();
        let workspace = desktop.and_then(|number| {
            if number == u32::MAX {
                Some("all workspaces".to_owned())
            } else {
                desktop_names
                    .get(number as usize)
                    .filter(|name| !name.is_empty())
                    .cloned()
                    .or_else(|| Some(format!("Workspace {}", number + 1)))
            }
        });
        let minimized = self.minimized_state(xid)?;
        let id = self.window_id(xid);
        Ok(Window {
            id,
            app_id: gtk_app_id,
            class,
            instance,
            desktop_app_id: None,
            title,
            pid,
            workspace,
            focused: active == Some(xid),
            minimized,
            floating: None,
            scratchpad: false,
            managed_hidden: false,
            backend_tag: None,
        })
    }

    fn window_title(&self, xid: XWindow) -> Result<Option<String>> {
        let ewmh = self.property_bytes(xid, self.atoms.net_wm_name, self.atoms.utf8_string)?;
        if let Some(title) = nonempty_text(ewmh) {
            return Ok(Some(title));
        }
        Ok(nonempty_text(self.property_bytes(
            xid,
            self.atoms.wm_name,
            AtomEnum::STRING.into(),
        )?))
    }

    fn minimized_state(&self, xid: XWindow) -> Result<Option<bool>> {
        let net_states = property_u32(
            &self.connection,
            xid,
            self.atoms.net_wm_state,
            AtomEnum::ATOM.into(),
        )?;
        let icccm_state = property_u32(
            &self.connection,
            xid,
            self.atoms.wm_state,
            self.atoms.wm_state,
        )?;
        if !net_states.is_empty() || !icccm_state.is_empty() {
            return Ok(Some(
                net_states.contains(&self.atoms.net_wm_state_hidden)
                    || icccm_state.first() == Some(&ICONIC_STATE),
            ));
        }
        Ok(None)
    }

    fn property_bytes(&self, window: XWindow, property: Atom, type_: Atom) -> Result<Vec<u8>> {
        property_bytes(&self.connection, window, property, type_)
    }

    fn window_id(&self, xid: XWindow) -> WindowId {
        WindowId::new(format!("x11:{}:{xid:x}", self.session_id))
    }

    fn xid(&self, id: &WindowId) -> Result<XWindow> {
        let prefix = format!("x11:{}:", self.session_id);
        parse_window_id(&prefix, id)
    }

    fn revalidate(&self, expected: &Window) -> Result<Window> {
        let xid = self.xid(&expected.id)?;
        let current = self
            .read_window(xid, self.active_window(), &self.desktop_names()?)
            .map_err(|error| match error {
                Error::WindowGone(_) => Error::WindowGone(expected.id.to_string()),
                other => other,
            })?;
        if !expected.same_application_identity(&current) {
            return Err(Error::WindowGone(expected.id.to_string()));
        }
        Ok(current)
    }

    fn request_iconify(&self, xid: XWindow, state: u32) -> Result<()> {
        if !self.capabilities().minimize {
            return Err(Error::UnsupportedOperation(
                "the active X11 window manager does not support ICCCM iconification".into(),
            ));
        }
        if state == ICONIC_STATE {
            let allowed = property_u32(
                &self.connection,
                xid,
                self.atoms.net_wm_allowed_actions,
                AtomEnum::ATOM.into(),
            )?;
            if !allowed.contains(&self.atoms.net_wm_action_minimize) {
                return Err(Error::UnsupportedOperation(
                    "the X11 window manager does not allow minimizing this window".into(),
                ));
            }
        }
        let event = ClientMessageEvent::new(
            32,
            xid,
            self.atoms.wm_change_state,
            [state, CURRENT_TIME, 0, 0, 0],
        );
        self.connection
            .send_event(
                false,
                self.root,
                EventMask::SUBSTRUCTURE_NOTIFY | EventMask::SUBSTRUCTURE_REDIRECT,
                event,
            )
            .map_err(|error| backend_error("sending WM_CHANGE_STATE", error))?
            .check()
            .map_err(|error| backend_error("sending WM_CHANGE_STATE", error))?;
        self.connection
            .flush()
            .map_err(|error| backend_error("flushing WM_CHANGE_STATE", error))
    }

    fn request_close(&self, xid: XWindow) -> Result<()> {
        let protocols = property_u32(
            &self.connection,
            xid,
            self.atoms.wm_protocols,
            AtomEnum::ATOM.into(),
        )?;
        if protocols.contains(&self.atoms.wm_delete_window) {
            let event = ClientMessageEvent::new(
                32,
                xid,
                self.atoms.wm_protocols,
                [self.atoms.wm_delete_window, CURRENT_TIME, 0, 0, 0],
            );
            self.connection
                .send_event(false, xid, EventMask::NO_EVENT, event)
                .map_err(|error| backend_error("sending WM_DELETE_WINDOW", error))?
                .check()
                .map_err(|error| backend_error("sending WM_DELETE_WINDOW", error))?;
            return self
                .connection
                .flush()
                .map_err(|error| backend_error("flushing WM_DELETE_WINDOW", error));
        }
        Err(Error::UnsupportedOperation(
            "window does not advertise ICCCM WM_DELETE_WINDOW; refusing a less graceful close request".into(),
        ))
    }

    fn prepare_subscription(&self) -> Result<BTreeMap<WindowId, Window>> {
        self.connection
            .change_window_attributes(
                self.root,
                &x11rb::protocol::xproto::ChangeWindowAttributesAux::new().event_mask(
                    EventMask::PROPERTY_CHANGE
                        | EventMask::SUBSTRUCTURE_NOTIFY
                        | EventMask::STRUCTURE_NOTIFY,
                ),
            )
            .map_err(|error| backend_error("subscribing to the X11 root window", error))?
            .check()
            .map_err(|error| backend_error("subscribing to the X11 root window", error))?;
        self.connection
            .flush()
            .map_err(|error| backend_error("flushing X11 event subscription", error))?;

        let previous = self
            .list_windows()?
            .into_iter()
            .map(|window| (window.id.clone(), window))
            .collect::<BTreeMap<_, _>>();
        self.watch_window_properties(&previous);
        Ok(previous)
    }

    fn watch_window_properties(&self, windows: &BTreeMap<WindowId, Window>) {
        for window in windows.values() {
            if let Ok(xid) = self.xid(&window.id) {
                let _ = self.connection.change_window_attributes(
                    xid,
                    &x11rb::protocol::xproto::ChangeWindowAttributesAux::new()
                        .event_mask(EventMask::PROPERTY_CHANGE),
                );
            }
        }
        let _ = self.connection.flush();
    }

    async fn run_subscription(
        self: Arc<Self>,
        descriptor: AsyncFd<X11EventFd>,
        sender: mpsc::Sender<WindowEvent>,
        mut previous: BTreeMap<WindowId, Window>,
    ) -> Result<()> {
        loop {
            let event = io_or_closed(&descriptor, &sender, |descriptor| {
                match descriptor.0.connection.poll_for_event() {
                    Ok(Some(event)) => Ok(event),
                    Ok(None) => Err(io::Error::from(io::ErrorKind::WouldBlock)),
                    Err(error) => Err(io::Error::other(error)),
                }
            })
            .await?;
            let Some(event) = event else {
                return Ok(());
            };
            if !self.relevant_event(&event) {
                continue;
            }

            let connection = self.clone();
            let windows = tokio::select! {
                biased;
                _ = sender.closed() => return Ok(()),
                result = tokio::task::spawn_blocking(move || connection.list_windows()) => {
                    match result {
                        Ok(Ok(windows)) => windows,
                        Ok(Err(error)) => {
                            let _ = sender.send(WindowEvent::BackendDisconnected).await;
                            return Err(error);
                        }
                        Err(error) => {
                            let _ = sender
                                .send(WindowEvent::BackendDisconnected)
                                .await;
                            return Err(Error::Backend(format!(
                                "X11 event snapshot task failed: {error}"
                            )));
                        }
                    }
                }
            };
            let current = windows
                .into_iter()
                .map(|window| (window.id.clone(), window))
                .collect::<BTreeMap<_, _>>();
            self.emit_changes(&sender, &previous, &current).await?;
            previous = current;
            self.watch_window_properties(&previous);
        }
    }

    fn relevant_event(&self, event: &x11rb::protocol::Event) -> bool {
        use x11rb::protocol::Event;
        match event {
            Event::PropertyNotify(event) if event.window == self.root => {
                event.atom == self.atoms.net_client_list
                    || event.atom == self.atoms.net_active_window
                    || event.atom == self.atoms.net_current_desktop
                    || event.atom == self.atoms.net_desktop_names
            }
            Event::PropertyNotify(event) => {
                event.atom == self.atoms.net_wm_name
                    || event.atom == self.atoms.wm_name
                    || event.atom == self.atoms.wm_class
                    || event.atom == self.atoms.net_wm_pid
                    || event.atom == self.atoms.net_wm_desktop
                    || event.atom == self.atoms.net_wm_state
                    || event.atom == self.atoms.wm_state
                    || event.atom == self.atoms.gtk_application_id
            }
            Event::CreateNotify(event) => event.parent == self.root,
            Event::DestroyNotify(event) => event.event == self.root,
            Event::MapNotify(event) => event.event == self.root,
            Event::UnmapNotify(event) => event.event == self.root,
            Event::ReparentNotify(event) => event.event == self.root,
            _ => false,
        }
    }

    async fn emit_changes(
        &self,
        sender: &mpsc::Sender<WindowEvent>,
        previous: &BTreeMap<WindowId, Window>,
        current: &BTreeMap<WindowId, Window>,
    ) -> Result<()> {
        for id in previous.keys().filter(|id| !current.contains_key(*id)) {
            sender
                .send(WindowEvent::Closed(id.clone()))
                .await
                .map_err(|_| Error::Backend("X11 event subscriber closed".into()))?;
        }
        for (id, window) in current {
            match previous.get(id) {
                None => sender
                    .send(WindowEvent::Opened(window.clone()))
                    .await
                    .map_err(|_| Error::Backend("X11 event subscriber closed".into()))?,
                Some(old) => {
                    let mut old_without_focus = old.clone();
                    let mut new_without_focus = window.clone();
                    old_without_focus.focused = false;
                    new_without_focus.focused = false;
                    if old_without_focus != new_without_focus {
                        sender
                            .send(WindowEvent::Updated(window.clone()))
                            .await
                            .map_err(|_| Error::Backend("X11 event subscriber closed".into()))?;
                    }
                }
            }
        }
        let old_focus = previous.values().find(|window| window.focused);
        let new_focus = current.values().find(|window| window.focused);
        if old_focus.map(|window| &window.id) != new_focus.map(|window| &window.id) {
            sender
                .send(WindowEvent::FocusChanged(new_focus.cloned()))
                .await
                .map_err(|_| Error::Backend("X11 event subscriber closed".into()))?;
        }
        Ok(())
    }
}

impl Atoms {
    fn intern(connection: &RustConnection) -> Result<Self> {
        Ok(Self {
            net_supporting_wm_check: intern_atom(connection, b"_NET_SUPPORTING_WM_CHECK")?,
            net_client_list: intern_atom(connection, b"_NET_CLIENT_LIST")?,
            net_active_window: intern_atom(connection, b"_NET_ACTIVE_WINDOW")?,
            net_current_desktop: intern_atom(connection, b"_NET_CURRENT_DESKTOP")?,
            net_desktop_names: intern_atom(connection, b"_NET_DESKTOP_NAMES")?,
            net_wm_desktop: intern_atom(connection, b"_NET_WM_DESKTOP")?,
            net_wm_name: intern_atom(connection, b"_NET_WM_NAME")?,
            net_wm_pid: intern_atom(connection, b"_NET_WM_PID")?,
            net_wm_state: intern_atom(connection, b"_NET_WM_STATE")?,
            net_wm_state_hidden: intern_atom(connection, b"_NET_WM_STATE_HIDDEN")?,
            net_wm_allowed_actions: intern_atom(connection, b"_NET_WM_ALLOWED_ACTIONS")?,
            net_wm_action_minimize: intern_atom(connection, b"_NET_WM_ACTION_MINIMIZE")?,
            gtk_application_id: intern_atom(connection, b"_GTK_APPLICATION_ID")?,
            utf8_string: intern_atom(connection, b"UTF8_STRING")?,
            wm_class: AtomEnum::WM_CLASS.into(),
            wm_name: AtomEnum::WM_NAME.into(),
            wm_state: intern_atom(connection, b"WM_STATE")?,
            wm_protocols: intern_atom(connection, b"WM_PROTOCOLS")?,
            wm_delete_window: intern_atom(connection, b"WM_DELETE_WINDOW")?,
            wm_change_state: intern_atom(connection, b"WM_CHANGE_STATE")?,
            aw_limiter_restriction: intern_atom(connection, b"_AW_LIMITER_RESTRICTION_V1")?,
        })
    }
}

#[async_trait]
impl DesktopBackend for X11Backend {
    fn name(&self) -> &'static str {
        "x11"
    }

    fn capabilities(&self) -> Capabilities {
        self.connection.capabilities()
    }

    async fn health_check(&self) -> Result<()> {
        self.run(|connection| connection.health_check()).await
    }

    async fn list_windows(&self) -> Result<Vec<Window>> {
        self.run(|connection| connection.list_windows()).await
    }

    async fn focused_window(&self) -> Result<Option<Window>> {
        self.run(|connection| connection.focused_window()).await
    }

    async fn subscribe(&self) -> Result<WindowEventStream> {
        if !self.capabilities().window_events {
            return Err(Error::UnsupportedOperation(
                "window events require EWMH _NET_CLIENT_LIST and _NET_ACTIVE_WINDOW support".into(),
            ));
        }
        let (sender, receiver) = mpsc::channel(EVENT_QUEUE_CAPACITY);
        let display = self.connection.display.clone();
        let session_id = self.connection.session_id.clone();
        let event_connection = tokio::task::spawn_blocking(move || {
            X11Connection::connect(display, session_id).map(Arc::new)
        })
        .await
        .map_err(|error| Error::Backend(format!("X11 event connection task failed: {error}")))??;

        // SAFETY: x11rb's Unix DefaultStream sets this descriptor nonblocking;
        // X11EventFd retains the connection and its descriptor stays stable for
        // the connection's lifetime. poll_for_event is nonblocking as well.
        let descriptor = unsafe {
            AsyncFd::register_with_interest(
                X11EventFd(event_connection.clone()),
                Interest::READABLE,
            )
        }
        .map_err(|error| backend_error("registering the X11 event connection", error))?;
        let connection_for_setup = event_connection.clone();
        let previous =
            tokio::task::spawn_blocking(move || connection_for_setup.prepare_subscription())
                .await
                .map_err(|error| {
                    Error::Backend(format!("X11 event setup task failed: {error}"))
                })??;

        let connection_for_task = event_connection.clone();
        tokio::spawn(async move {
            if let Err(error) = connection_for_task
                .run_subscription(descriptor, sender, previous)
                .await
            {
                tracing::debug!(%error, "X11 event subscription ended");
            }
        });
        Ok(receiver)
    }

    async fn restrict_window(
        &self,
        id: &WindowId,
        strategy: RestrictionStrategy,
    ) -> Result<RestrictionReceipt> {
        let id = id.clone();
        self.run(move |connection| {
            let current = connection
                .list_windows()?
                .into_iter()
                .find(|window| window.id == id)
                .ok_or_else(|| Error::WindowGone(id.to_string()))?;
            connection.restrict(&current, strategy)
        })
        .await
    }

    async fn restrict_snapshot_window(
        &self,
        window: &Window,
        strategy: RestrictionStrategy,
    ) -> Result<RestrictionReceipt> {
        let window = window.clone();
        self.run(move |connection| {
            let current = connection.revalidate(&window)?;
            connection.restrict(&current, strategy)
        })
        .await
    }

    async fn request_close_window(&self, id: &WindowId) -> Result<()> {
        let id = id.clone();
        self.run(move |connection| {
            let xid = connection.xid(&id)?;
            connection.request_close(xid)
        })
        .await
    }

    async fn request_close_snapshot_window(&self, window: &Window) -> Result<()> {
        let window = window.clone();
        self.run(move |connection| {
            let current = connection.revalidate(&window)?;
            connection.request_close(connection.xid(&current.id)?)
        })
        .await
    }

    async fn restore_window(&self, receipt: &RestrictionReceipt) -> Result<()> {
        let receipt = receipt.clone();
        self.run(move |connection| connection.restore(&receipt))
            .await
    }

    async fn recover_orphaned_restrictions(&self) -> Result<usize> {
        self.run(|connection| connection.recover_orphaned_restrictions())
            .await
    }
}

impl X11Connection {
    fn restrict(
        &self,
        window: &Window,
        requested: RestrictionStrategy,
    ) -> Result<RestrictionReceipt> {
        let strategy = match requested {
            RestrictionStrategy::Auto if self.capabilities().minimize => {
                RestrictionStrategy::Minimize
            }
            RestrictionStrategy::Auto => {
                return Err(Error::UnsupportedOperation(
                    "the active X11 window manager cannot minimize windows".into(),
                ));
            }
            RestrictionStrategy::Hide => {
                return Err(Error::UnsupportedOperation(
                    "generic X11 does not provide a reversible hide operation".into(),
                ));
            }
            RestrictionStrategy::Minimize if self.capabilities().minimize => {
                RestrictionStrategy::Minimize
            }
            RestrictionStrategy::Minimize => {
                return Err(Error::UnsupportedOperation(
                    "the active X11 window manager cannot minimize windows".into(),
                ));
            }
        };
        let xid = self.xid(&window.id)?;
        let current = self.revalidate(window)?;
        let changed = current.minimized != Some(true);
        let owned_marker = self
            .read_restriction_marker(xid)?
            .is_some_and(|marker| marker.matches(&current));
        if changed {
            self.write_restriction_marker(xid, &RestrictionMarker::from_window(&current))?;
            self.request_iconify(xid, ICONIC_STATE)?;
        }
        Ok(RestrictionReceipt {
            window_id: window.id.clone(),
            strategy,
            backend_data: json!({ "changed": changed || owned_marker, "identity": current }),
        })
    }

    fn restore(&self, receipt: &RestrictionReceipt) -> Result<()> {
        if receipt.strategy != RestrictionStrategy::Minimize {
            return Err(Error::UnsupportedOperation(
                "generic X11 can restore only windows it minimized".into(),
            ));
        }
        if !receipt
            .backend_data
            .get("changed")
            .and_then(Value::as_bool)
            .unwrap_or(false)
        {
            return Ok(());
        }
        let expected = receipt
            .backend_data
            .get("identity")
            .cloned()
            .ok_or_else(|| {
                Error::Backend("X11 restore receipt is missing window identity".into())
            })?;
        let expected: Window = serde_json::from_value(expected)?;
        if expected.id != receipt.window_id {
            return Err(Error::InvalidWindowId(receipt.window_id.to_string()));
        }
        let current = self.revalidate(&expected)?;
        let xid = self.xid(&current.id)?;
        let marker = self.read_restriction_marker(xid)?.ok_or_else(|| {
            Error::UnsupportedOperation(
                "the X11 aw-limiter ownership marker is missing; refusing to restore an unowned window".into(),
            )
        })?;
        if !marker.matches(&current) {
            return Err(Error::UnsupportedOperation(
                "the X11 aw-limiter ownership marker does not match this window; refusing to restore it".into(),
            ));
        }
        if current.minimized == Some(true) {
            self.connection
                .map_window(xid)
                .map_err(|error| backend_error("requesting X11 window restoration", error))?
                .check()
                .map_err(|error| backend_error("requesting X11 window restoration", error))?;
            self.connection
                .flush()
                .map_err(|error| backend_error("flushing X11 window restoration", error))?;
        }
        self.clear_restriction_marker(xid)
    }

    fn recover_orphaned_restrictions(&self) -> Result<usize> {
        let mut restored = 0;
        for window in self.list_windows()? {
            let xid = self.xid(&window.id)?;
            let Some(marker) = self.read_restriction_marker(xid)? else {
                continue;
            };
            if !marker.matches(&window) {
                continue;
            }
            if window.minimized == Some(true) {
                self.connection
                    .map_window(xid)
                    .map_err(|error| {
                        backend_error("requesting orphaned X11 window restoration", error)
                    })?
                    .check()
                    .map_err(|error| {
                        backend_error("requesting orphaned X11 window restoration", error)
                    })?;
                self.connection.flush().map_err(|error| {
                    backend_error("flushing orphaned X11 window restoration", error)
                })?;
                restored += 1;
            }
            self.clear_restriction_marker(xid)?;
        }
        Ok(restored)
    }

    fn read_restriction_marker(&self, xid: XWindow) -> Result<Option<RestrictionMarker>> {
        let bytes = self.property_bytes(
            xid,
            self.atoms.aw_limiter_restriction,
            self.atoms.utf8_string,
        )?;
        if bytes.is_empty() || bytes.len() > MAX_RESTRICTION_MARKER_BYTES {
            return Ok(None);
        }
        Ok(serde_json::from_slice(&bytes).ok())
    }

    fn write_restriction_marker(&self, xid: XWindow, marker: &RestrictionMarker) -> Result<()> {
        let data = serde_json::to_vec(marker)?;
        if data.len() > MAX_RESTRICTION_MARKER_BYTES {
            return Err(Error::Backend(
                "X11 restriction marker exceeded its size limit".into(),
            ));
        }
        self.connection
            .change_property8(
                PropMode::REPLACE,
                xid,
                self.atoms.aw_limiter_restriction,
                self.atoms.utf8_string,
                &data,
            )
            .map_err(|error| backend_error("writing X11 aw-limiter ownership marker", error))?
            .check()
            .map_err(|error| backend_error("writing X11 aw-limiter ownership marker", error))?;
        self.connection
            .flush()
            .map_err(|error| backend_error("flushing X11 aw-limiter ownership marker", error))
    }

    fn clear_restriction_marker(&self, xid: XWindow) -> Result<()> {
        self.connection
            .delete_property(xid, self.atoms.aw_limiter_restriction)
            .map_err(|error| backend_error("clearing X11 aw-limiter ownership marker", error))?
            .check()
            .map_err(|error| backend_error("clearing X11 aw-limiter ownership marker", error))?;
        self.connection
            .flush()
            .map_err(|error| backend_error("flushing X11 ownership marker removal", error))
    }
}

fn intern_atom(connection: &RustConnection, name: &[u8]) -> Result<Atom> {
    connection
        .intern_atom(false, name)
        .map_err(|error| backend_error("interning X11 atom", error))?
        .reply()
        .map(|reply| reply.atom)
        .map_err(|error| backend_error("interning X11 atom", error))
}

fn property_u32(
    connection: &RustConnection,
    window: XWindow,
    property: Atom,
    type_: Atom,
) -> Result<Vec<u32>> {
    let reply = connection
        .get_property(false, window, property, type_, 0, MAX_PROPERTY_ITEMS)
        .map_err(|error| backend_error("reading X11 window property", error))?
        .reply()
        .map_err(|error| property_reply_error(window, error))?;
    Ok(reply
        .value32()
        .map(|values| values.collect())
        .unwrap_or_default())
}

fn property_bytes(
    connection: &RustConnection,
    window: XWindow,
    property: Atom,
    type_: Atom,
) -> Result<Vec<u8>> {
    let reply = connection
        .get_property(false, window, property, type_, 0, MAX_PROPERTY_ITEMS)
        .map_err(|error| backend_error("reading X11 window property", error))?
        .reply()
        .map_err(|error| property_reply_error(window, error))?;
    Ok(reply.value)
}

fn property_reply_error(window: XWindow, error: ReplyError) -> Error {
    match error {
        ReplyError::X11Error(error) if is_bad_window_error(&error) => window_gone(window),
        other => backend_error("reading X11 window property", other),
    }
}

fn is_bad_window_error(error: &X11Error) -> bool {
    error.error_code == BAD_WINDOW_ERROR_CODE
}

fn window_gone(window: XWindow) -> Error {
    Error::WindowGone(format!("X11 window {window:#x}"))
}

fn nonempty_text(value: impl AsRef<[u8]>) -> Option<String> {
    let text = String::from_utf8_lossy(value.as_ref())
        .trim_matches('\0')
        .trim()
        .to_owned();
    (!text.is_empty()).then_some(text)
}

fn parse_wm_class(value: &[u8]) -> (Option<String>, Option<String>) {
    let mut fields = value.split(|byte| *byte == 0);
    (
        nonempty_text(fields.next().unwrap_or_default()),
        nonempty_text(fields.next().unwrap_or_default()),
    )
}

fn parse_window_id(prefix: &str, id: &WindowId) -> Result<XWindow> {
    id.as_str()
        .strip_prefix(prefix)
        .and_then(|value| u32::from_str_radix(value, 16).ok())
        .ok_or_else(|| Error::InvalidWindowId(id.to_string()))
}

fn window_events_supported(supported: &[Atom], client_list: Atom, active_window: Atom) -> bool {
    supported.contains(&client_list) && supported.contains(&active_window)
}

fn backend_error(context: &str, error: impl Display) -> Error {
    Error::Backend(format!("{context}: {error}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{os::unix::net::UnixStream, time::Duration};

    fn test_window() -> Window {
        Window {
            id: WindowId::new("x11:test:42"),
            app_id: None,
            class: Some("Firefox".into()),
            instance: Some("firefox".into()),
            desktop_app_id: None,
            title: Some("private title must not be stored".into()),
            pid: Some(1234),
            workspace: Some("1".into()),
            focused: false,
            minimized: Some(false),
            floating: Some(false),
            scratchpad: false,
            managed_hidden: false,
            backend_tag: None,
        }
    }

    #[test]
    fn parses_x11_ids_with_a_session_scoped_prefix() {
        let id = WindowId::new("x11:session-with-colons:ab12");
        assert!(matches!(
            parse_window_id("x11:session-with-colons:", &id),
            Ok(0xab12)
        ));
    }

    #[test]
    fn rejects_non_x11_or_malformed_ids() {
        assert!(parse_window_id("x11:session:", &WindowId::new("i3:session:42")).is_err());
        assert!(parse_window_id("x11:session:", &WindowId::new("x11:session:xyz")).is_err());
        assert!(parse_window_id("x11:other-session:", &WindowId::new("x11:session:42")).is_err());
    }

    #[test]
    fn window_events_require_both_client_list_and_active_window_support() {
        let client_list = 1;
        let active_window = 2;

        assert!(!window_events_supported(
            &[client_list],
            client_list,
            active_window,
        ));
        assert!(!window_events_supported(
            &[active_window],
            client_list,
            active_window,
        ));
        assert!(window_events_supported(
            &[client_list, active_window],
            client_list,
            active_window,
        ));
    }

    #[tokio::test]
    async fn idle_event_wait_returns_when_receiver_is_dropped() {
        let (stream, _peer) = UnixStream::pair().unwrap();
        stream.set_nonblocking(true).unwrap();
        // SAFETY: the AsyncFd owns the UnixStream, which keeps its descriptor open and stable.
        // SAFETY: this test stream is explicitly nonblocking and remains owned
        // by AsyncFd for the full lifetime of the registration.
        let descriptor =
            unsafe { AsyncFd::register_with_interest(stream, Interest::READABLE) }.unwrap();
        let (sender, receiver) = mpsc::channel(1);
        let (waiting_tx, waiting_rx) = tokio::sync::oneshot::channel();
        let waiter = tokio::spawn(async move {
            let wait = io_or_closed(&descriptor, &sender, |_| -> io::Result<()> {
                Err(io::Error::from(io::ErrorKind::WouldBlock))
            });
            tokio::pin!(wait);
            tokio::select! {
                biased;
                result = &mut wait => result,
                _ = async {
                    tokio::task::yield_now().await;
                    let _ = waiting_tx.send(());
                    std::future::pending::<()>().await;
                } => unreachable!("the readiness test signal only coordinates the test"),
            }
        });
        waiting_rx.await.unwrap();
        drop(receiver);

        let result = tokio::time::timeout(Duration::from_secs(1), waiter)
            .await
            .unwrap()
            .unwrap()
            .unwrap();

        assert!(result.is_none());
    }

    #[test]
    fn wm_class_fields_follow_icccm_instance_then_class_order() {
        let (instance, class) = parse_wm_class(b"firefox\0Firefox\0");
        assert_eq!(instance.as_deref(), Some("firefox"));
        assert_eq!(class.as_deref(), Some("Firefox"));
    }

    #[test]
    fn nonempty_text_handles_nuls_and_whitespace() {
        assert_eq!(nonempty_text(b"\0Firefox\0"), Some("Firefox".into()));
        assert_eq!(nonempty_text(b"\0  \0"), None);
    }

    #[test]
    fn stale_window_property_errors_are_distinguished_from_other_x11_errors() {
        let bad_window = X11Error {
            error_kind: x11rb::protocol::ErrorKind::Window,
            error_code: BAD_WINDOW_ERROR_CODE,
            sequence: 1,
            bad_value: 42,
            minor_opcode: 0,
            major_opcode: 20,
            extension_name: None,
            request_name: Some("GetProperty"),
        };
        assert!(matches!(
            property_reply_error(42, ReplyError::X11Error(bad_window)),
            Error::WindowGone(_)
        ));
        let other_error = X11Error {
            error_kind: x11rb::protocol::ErrorKind::Window,
            error_code: 4,
            sequence: 1,
            bad_value: 42,
            minor_opcode: 0,
            major_opcode: 20,
            extension_name: None,
            request_name: Some("GetProperty"),
        };
        assert!(matches!(
            property_reply_error(42, ReplyError::X11Error(other_error)),
            Error::Backend(message) if message.contains("error_code: 4")
        ));
    }

    #[test]
    fn restriction_marker_is_window_scoped_and_excludes_titles() {
        let window = test_window();
        let marker = RestrictionMarker::from_window(&window);
        assert!(marker.matches(&window));

        let serialized = serde_json::to_value(marker).unwrap();
        assert!(serialized.get("title").is_none());
        assert_eq!(serialized["version"], 1);
    }

    #[test]
    fn restriction_marker_rejects_reused_or_changed_window_identity() {
        let expected = test_window();
        let marker = RestrictionMarker::from_window(&expected);

        let mut reused = expected.clone();
        reused.pid = Some(5678);
        assert!(!marker.matches(&reused));

        let mut changed_app = expected;
        changed_app.class = Some("OtherApp".into());
        assert!(!marker.matches(&changed_app));
    }
}
