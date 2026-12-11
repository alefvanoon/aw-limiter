use std::{
    collections::BTreeMap,
    sync::{
        Arc, Mutex,
        atomic::{AtomicUsize, Ordering},
    },
};

use async_trait::async_trait;
use serde_json::json;
use tokio::sync::mpsc;

use crate::{
    desktop::{
        backend::{DesktopBackend, RestrictionReceipt, RestrictionStrategy, WindowEventStream},
        capabilities::Capabilities,
        model::{Window, WindowEvent, WindowId},
    },
    error::{Error, Result},
};

const MOCK_EVENT_CAPACITY: usize = 128;

#[derive(Clone)]
pub struct MockBackend {
    windows: Arc<Mutex<BTreeMap<WindowId, Window>>>,
    subscribers: Arc<Mutex<Vec<mpsc::Sender<WindowEvent>>>>,
    capabilities: Arc<Mutex<Capabilities>>,
    available: Arc<Mutex<bool>>,
    restriction_failures: Arc<Mutex<usize>>,
    restoration_failures: Arc<Mutex<usize>>,
    restore_barrier: Arc<Mutex<Option<Arc<tokio::sync::Barrier>>>>,
    close_requests: Arc<Mutex<Vec<WindowId>>>,
    recovery_calls: Arc<AtomicUsize>,
    recovery_result: Arc<Mutex<usize>>,
    reconnect_preparations: Arc<AtomicUsize>,
}

impl MockBackend {
    pub fn new(windows: Vec<Window>) -> Self {
        let windows = windows
            .into_iter()
            .map(|window| (window.id.clone(), window))
            .collect();
        Self {
            windows: Arc::new(Mutex::new(windows)),
            subscribers: Arc::new(Mutex::new(Vec::new())),
            capabilities: Arc::new(Mutex::new(Capabilities {
                list_windows: true,
                focused_window: true,
                window_events: true,
                hide: true,
                minimize: true,
                restore: true,
                close: true,
            })),
            available: Arc::new(Mutex::new(true)),
            restriction_failures: Arc::new(Mutex::new(0)),
            restoration_failures: Arc::new(Mutex::new(0)),
            restore_barrier: Arc::new(Mutex::new(None)),
            close_requests: Arc::new(Mutex::new(Vec::new())),
            recovery_calls: Arc::new(AtomicUsize::new(0)),
            recovery_result: Arc::new(Mutex::new(0)),
            reconnect_preparations: Arc::new(AtomicUsize::new(0)),
        }
    }

    pub fn fail_next_restrictions(&self, count: usize) {
        if let Ok(mut failures) = self.restriction_failures.lock() {
            *failures = count;
        }
    }

    pub fn fail_next_restorations(&self, count: usize) {
        if let Ok(mut failures) = self.restoration_failures.lock() {
            *failures = count;
        }
    }

    pub fn synchronize_restorations(&self, participants: usize) {
        if let Ok(mut barrier) = self.restore_barrier.lock() {
            *barrier = Some(Arc::new(tokio::sync::Barrier::new(participants)));
        }
    }

    pub fn set_capabilities(&self, capabilities: Capabilities) {
        if let Ok(mut current) = self.capabilities.lock() {
            *current = capabilities;
        }
    }

    pub fn set_available(&self, available: bool) {
        if let Ok(mut current) = self.available.lock() {
            *current = available;
        }
    }

    pub fn close_requests(&self) -> Vec<WindowId> {
        self.close_requests
            .lock()
            .map(|requests| requests.clone())
            .unwrap_or_default()
    }

    pub fn set_recovery_result(&self, recovered: usize) {
        if let Ok(mut result) = self.recovery_result.lock() {
            *result = recovered;
        }
    }

    pub fn recovery_calls(&self) -> usize {
        self.recovery_calls.load(Ordering::Relaxed)
    }

    pub fn reconnect_preparations(&self) -> usize {
        self.reconnect_preparations.load(Ordering::Relaxed)
    }

    pub fn replace_windows(&self, windows: Vec<Window>) {
        if let Ok(mut current) = self.windows.lock() {
            *current = windows
                .into_iter()
                .map(|window| (window.id.clone(), window))
                .collect();
        }
    }

    pub async fn emit(&self, event: WindowEvent) {
        if let Ok(mut windows) = self.windows.lock() {
            update_snapshot(&mut windows, &event);
        }
        let senders = self
            .subscribers
            .lock()
            .map(|senders| senders.clone())
            .unwrap_or_default();
        for sender in &senders {
            let _ = sender.send(event.clone()).await;
        }
        if let Ok(mut subscribers) = self.subscribers.lock() {
            subscribers.retain(|sender| !sender.is_closed());
        }
    }
}

#[async_trait]
impl DesktopBackend for MockBackend {
    fn name(&self) -> &'static str {
        "mock"
    }

    fn capabilities(&self) -> Capabilities {
        self.capabilities
            .lock()
            .map(|value| *value)
            .unwrap_or_default()
    }

    async fn health_check(&self) -> Result<()> {
        if self.available.lock().map(|value| *value).unwrap_or(false) {
            Ok(())
        } else {
            Err(Error::BackendUnavailable(
                "mock backend disconnected".into(),
            ))
        }
    }

    async fn list_windows(&self) -> Result<Vec<Window>> {
        self.health_check().await?;
        Ok(self
            .windows
            .lock()
            .map_err(|_| Error::Backend("mock window state poisoned".into()))?
            .values()
            .cloned()
            .collect())
    }

    async fn focused_window(&self) -> Result<Option<Window>> {
        Ok(self
            .list_windows()
            .await?
            .into_iter()
            .find(|window| window.focused))
    }

    async fn subscribe(&self) -> Result<WindowEventStream> {
        self.health_check().await?;
        let (sender, receiver) = mpsc::channel(MOCK_EVENT_CAPACITY);
        self.subscribers
            .lock()
            .map_err(|_| Error::Backend("mock subscriber state poisoned".into()))?
            .push(sender);
        Ok(receiver)
    }

    async fn prepare_for_reconnect(&self) -> Result<()> {
        self.reconnect_preparations.fetch_add(1, Ordering::Relaxed);
        Ok(())
    }

    async fn restrict_window(
        &self,
        id: &WindowId,
        requested: RestrictionStrategy,
    ) -> Result<RestrictionReceipt> {
        {
            let mut failures = self
                .restriction_failures
                .lock()
                .map_err(|_| Error::Backend("mock failure state poisoned".into()))?;
            if *failures > 0 {
                *failures -= 1;
                return Err(Error::Backend("mock restriction failure".into()));
            }
        }
        let capabilities = self.capabilities();
        let strategy = match requested {
            RestrictionStrategy::Auto if capabilities.hide => RestrictionStrategy::Hide,
            RestrictionStrategy::Auto if capabilities.minimize => RestrictionStrategy::Minimize,
            RestrictionStrategy::Hide if capabilities.hide => RestrictionStrategy::Hide,
            RestrictionStrategy::Minimize if capabilities.minimize => RestrictionStrategy::Minimize,
            _ => {
                return Err(Error::UnsupportedOperation(
                    "mock backend has no requested restriction operation".into(),
                ));
            }
        };
        let mut windows = self
            .windows
            .lock()
            .map_err(|_| Error::Backend("mock window state poisoned".into()))?;
        let window = windows
            .get_mut(id)
            .ok_or_else(|| Error::WindowGone(id.to_string()))?;
        if window.scratchpad {
            return Err(Error::UnsupportedOperation(
                "window is already hidden".into(),
            ));
        }
        let receipt = RestrictionReceipt {
            window_id: id.clone(),
            strategy,
            backend_data: json!({ "was_minimized": window.minimized, "was_scratchpad": window.scratchpad, "was_managed_hidden": window.managed_hidden }),
        };
        match strategy {
            RestrictionStrategy::Hide => {
                window.scratchpad = true;
                window.managed_hidden = true;
            }
            RestrictionStrategy::Minimize => window.minimized = Some(true),
            RestrictionStrategy::Auto => {
                return Err(Error::Backend(
                    "mock backend failed to resolve auto strategy".into(),
                ));
            }
        }
        Ok(receipt)
    }

    async fn restore_window(&self, receipt: &RestrictionReceipt) -> Result<()> {
        let barrier = self
            .restore_barrier
            .lock()
            .map_err(|_| Error::Backend("mock restore barrier state poisoned".into()))?
            .clone();
        if let Some(barrier) = barrier {
            barrier.wait().await;
        }
        {
            let mut failures = self
                .restoration_failures
                .lock()
                .map_err(|_| Error::Backend("mock failure state poisoned".into()))?;
            if *failures > 0 {
                *failures -= 1;
                return Err(Error::Backend("mock restoration failure".into()));
            }
        }
        if !self.capabilities().restore {
            return Err(Error::UnsupportedOperation(
                "mock backend cannot restore windows".into(),
            ));
        }
        let mut windows = self
            .windows
            .lock()
            .map_err(|_| Error::Backend("mock window state poisoned".into()))?;
        let window = windows
            .get_mut(&receipt.window_id)
            .ok_or_else(|| Error::WindowGone(receipt.window_id.to_string()))?;
        window.minimized = receipt
            .backend_data
            .get("was_minimized")
            .and_then(serde_json::Value::as_bool);
        window.scratchpad = receipt
            .backend_data
            .get("was_scratchpad")
            .and_then(serde_json::Value::as_bool)
            .unwrap_or(false);
        window.managed_hidden = receipt
            .backend_data
            .get("was_managed_hidden")
            .and_then(serde_json::Value::as_bool)
            .unwrap_or(false);
        Ok(())
    }

    async fn request_close_window(&self, id: &WindowId) -> Result<()> {
        if !self.capabilities().close {
            return Err(Error::UnsupportedOperation(
                "mock backend cannot request window close".into(),
            ));
        }
        self.health_check().await?;
        if !self
            .windows
            .lock()
            .map_err(|_| Error::Backend("mock window state poisoned".into()))?
            .contains_key(id)
        {
            return Err(Error::WindowGone(id.to_string()));
        }
        self.close_requests
            .lock()
            .map_err(|_| Error::Backend("mock close request state poisoned".into()))?
            .push(id.clone());
        Ok(())
    }

    async fn recover_orphaned_restrictions(&self) -> Result<usize> {
        self.recovery_calls.fetch_add(1, Ordering::Relaxed);
        Ok(*self
            .recovery_result
            .lock()
            .map_err(|_| Error::Backend("mock recovery state poisoned".into()))?)
    }
}

fn update_snapshot(windows: &mut BTreeMap<WindowId, Window>, event: &WindowEvent) {
    match event {
        WindowEvent::Opened(window) | WindowEvent::Updated(window) => {
            windows.insert(window.id.clone(), window.clone());
        }
        WindowEvent::Closed(id) => {
            windows.remove(id);
        }
        WindowEvent::FocusChanged(focused) => {
            for window in windows.values_mut() {
                window.focused = false;
            }
            if let Some(window) = focused {
                windows.insert(window.id.clone(), window.clone());
            }
        }
        WindowEvent::BackendDisconnected | WindowEvent::BackendReconnected => {}
    }
}
