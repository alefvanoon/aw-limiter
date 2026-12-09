use std::{
    collections::BTreeSet,
    sync::{Arc, Mutex, RwLock},
};

use crate::{
    config::EnforcementConfig,
    desktop::{
        backend::{DesktopBackend, RestrictionReceipt, RestrictionStrategy},
        model::{Window, WindowEvent},
    },
    enforcement::{
        matcher::ApplicationMatcher,
        state::{ControllerState, RestrictedWindow},
        strategy::resolve_strategy,
    },
    error::{Error, Result},
};

pub use crate::enforcement::state::BlockReason;

#[derive(Clone, Debug, Default)]
pub struct PolicyStatus {
    pub focus_enabled: bool,
    pub budget_monitor_enabled: bool,
    pub budget_monitor_healthy: bool,
    pub budget_blocked: Vec<String>,
}

pub struct EnforcementController {
    backend: Arc<dyn DesktopBackend>,
    matcher: RwLock<Arc<ApplicationMatcher>>,
    enforcement: RwLock<EnforcementConfig>,
    state: Mutex<ControllerState>,
    policy_ops: tokio::sync::Mutex<()>,
}

impl EnforcementController {
    pub fn new(
        backend: Arc<dyn DesktopBackend>,
        matcher: ApplicationMatcher,
        strategy: RestrictionStrategy,
        restore_on_unblock: bool,
        restore_on_shutdown: bool,
    ) -> Self {
        Self {
            backend,
            matcher: RwLock::new(Arc::new(matcher)),
            enforcement: RwLock::new(EnforcementConfig {
                strategy,
                restore_on_unblock,
                restore_on_shutdown,
            }),
            state: Mutex::new(ControllerState {
                connected: true,
                ..ControllerState::default()
            }),
            policy_ops: tokio::sync::Mutex::new(()),
        }
    }

    pub fn replace_matcher(&self, matcher: ApplicationMatcher) -> Result<()> {
        *self
            .matcher
            .write()
            .map_err(|_| Error::Backend("application matcher lock is poisoned".into()))? =
            Arc::new(matcher);
        Ok(())
    }

    pub(crate) fn backend(&self) -> &dyn DesktopBackend {
        self.backend.as_ref()
    }

    pub(crate) fn replace_backend(&mut self, backend: Arc<dyn DesktopBackend>) -> Result<()> {
        self.state
            .get_mut()
            .map_err(|_| Error::Backend("enforcement state lock was poisoned".into()))?
            .connected = true;
        self.backend = backend;
        Ok(())
    }

    pub fn replace_enforcement_settings(&self, settings: EnforcementConfig) -> Result<()> {
        *self
            .enforcement
            .write()
            .map_err(|_| Error::Backend("enforcement settings lock was poisoned".into()))? =
            settings;
        Ok(())
    }

    fn enforcement_snapshot(&self) -> Result<EnforcementConfig> {
        self.enforcement
            .read()
            .map(|settings| settings.clone())
            .map_err(|_| Error::Backend("enforcement settings lock was poisoned".into()))
    }

    fn matcher_snapshot(&self) -> Result<Arc<ApplicationMatcher>> {
        self.matcher
            .read()
            .map(|matcher| matcher.clone())
            .map_err(|_| Error::Backend("application matcher lock is poisoned".into()))
    }

    pub async fn block(&self, app: &str) -> Result<usize> {
        self.set_reason(app, BlockReason::Manual, true).await
    }

    pub async fn unblock(&self, app: &str) -> Result<usize> {
        self.set_reason(app, BlockReason::Manual, false).await
    }

    pub async fn set_reason(&self, app: &str, reason: BlockReason, active: bool) -> Result<usize> {
        let _policy_guard = self.policy_ops.lock().await;
        self.set_reason_locked(app, reason, active).await
    }

    async fn set_reason_locked(
        &self,
        app: &str,
        reason: BlockReason,
        active: bool,
    ) -> Result<usize> {
        let app_key = normalize(app);
        if app_key.is_empty() {
            return Err(Error::Config("application key must not be empty".into()));
        }
        let matcher = self.matcher_snapshot()?;
        let known_app = matcher.application_keys().any(|key| key == app_key);
        if active && !known_app {
            return Err(Error::Config(format!(
                "application `{app}` has no configured match aliases"
            )));
        }
        if active {
            if reason == BlockReason::Focus {
                self.check_focus_capabilities()?;
            } else {
                self.check_backend_capabilities()?;
            }
        }

        let (effective_changed, is_blocked) = {
            let mut state = self.lock_state()?;
            let was_blocked = state
                .block_reasons
                .get(&app_key)
                .is_some_and(|reasons| !reasons.is_empty());
            if active {
                state
                    .block_reasons
                    .entry(app_key.clone())
                    .or_default()
                    .insert(reason);
            } else if let Some(reasons) = state.block_reasons.get_mut(&app_key) {
                reasons.remove(&reason);
                if reasons.is_empty() {
                    state.block_reasons.remove(&app_key);
                }
            }
            if !active && reason == BlockReason::Focus {
                state.close_requested.retain(|_, apps| {
                    apps.remove(&app_key);
                    !apps.is_empty()
                });
            }
            let is_blocked = state
                .block_reasons
                .get(&app_key)
                .is_some_and(|reasons| !reasons.is_empty());
            (was_blocked != is_blocked, is_blocked)
        };

        if !effective_changed {
            return if active || is_blocked {
                self.restrict_application(&app_key).await
            } else {
                self.restore_application(&app_key).await
            };
        }
        if active {
            self.restrict_application(&app_key).await
        } else if reason == BlockReason::Focus {
            self.reconcile_locked().await
        } else {
            self.restore_application(&app_key).await
        }
    }

    pub async fn replace_reason_apps(
        &self,
        reason: BlockReason,
        applications: &BTreeSet<String>,
    ) -> Result<usize> {
        let _policy_guard = self.policy_ops.lock().await;
        self.replace_reason_apps_locked(reason, applications).await
    }

    pub(crate) async fn remove_unconfigured_rules(
        &self,
        focus: &BTreeSet<String>,
        budgets: &BTreeSet<String>,
    ) -> Result<()> {
        let _policy_guard = self.policy_ops.lock().await;
        let focus = focus
            .iter()
            .map(|app| normalize(app))
            .collect::<BTreeSet<_>>();
        let budgets = budgets
            .iter()
            .map(|app| normalize(app))
            .collect::<BTreeSet<_>>();
        let mut removed_budgets = Vec::new();
        {
            let mut state = self.lock_state()?;
            state.block_reasons.retain(|app, reasons| {
                if !focus.contains(app) {
                    reasons.remove(&BlockReason::Focus);
                }
                if !budgets.contains(app) && reasons.remove(&BlockReason::Budget) {
                    removed_budgets.push(app.clone());
                }
                !reasons.is_empty()
            });
            state.close_requested.retain(|_, apps| {
                apps.retain(|app| focus.contains(app));
                !apps.is_empty()
            });
        }

        let mut first_error = None;
        for app in removed_budgets {
            if let Err(error) = self.restore_application(&app).await {
                first_error.get_or_insert(error);
            }
        }
        first_error.map_or(Ok(()), Err)
    }

    async fn replace_reason_apps_locked(
        &self,
        reason: BlockReason,
        applications: &BTreeSet<String>,
    ) -> Result<usize> {
        let applications = applications
            .iter()
            .map(|app| normalize(app))
            .collect::<BTreeSet<_>>();
        let current = {
            let state = self.lock_state()?;
            state
                .block_reasons
                .iter()
                .filter(|(_, reasons)| reasons.contains(&reason))
                .map(|(app, _)| app.clone())
                .collect::<BTreeSet<_>>()
        };
        let mut changed_windows = 0;
        let mut first_error = None;
        for app in current.difference(&applications) {
            match self.set_reason_locked(app, reason, false).await {
                Ok(count) => changed_windows += count,
                Err(error) if first_error.is_none() => first_error = Some(error),
                Err(_) => {}
            }
        }
        for app in &applications {
            match self.set_reason_locked(app, reason, true).await {
                Ok(count) => changed_windows += count,
                Err(error) if first_error.is_none() => first_error = Some(error),
                Err(_) => {}
            }
        }
        if let Some(error) = first_error {
            return Err(error);
        }
        Ok(changed_windows)
    }

    pub async fn set_focus_enabled(
        &self,
        enabled: bool,
        applications: &BTreeSet<String>,
    ) -> Result<usize> {
        if enabled && applications.is_empty() {
            return Err(Error::Config(
                "Focus mode has no applications selected".into(),
            ));
        }
        self.set_focus_targets(enabled, applications).await
    }

    pub(crate) async fn set_focus_targets(
        &self,
        enabled: bool,
        applications: &BTreeSet<String>,
    ) -> Result<usize> {
        let _policy_guard = self.policy_ops.lock().await;
        if enabled && !applications.is_empty() {
            self.check_focus_capabilities()?;
        }
        self.lock_state()?.focus_enabled = enabled;
        let targets = if enabled {
            applications.clone()
        } else {
            BTreeSet::new()
        };
        self.replace_reason_apps_locked(BlockReason::Focus, &targets)
            .await
    }

    pub fn set_budget_monitor_status(&self, enabled: bool, healthy: bool) -> Result<()> {
        let mut state = self.lock_state()?;
        state.budget_monitor_enabled = enabled;
        state.budget_monitor_healthy = healthy;
        Ok(())
    }

    pub fn policy_status(&self) -> Result<PolicyStatus> {
        let state = self.lock_state()?;
        let budget_blocked = state
            .block_reasons
            .iter()
            .filter(|(_, reasons)| reasons.contains(&BlockReason::Budget))
            .map(|(app, _)| app.clone())
            .collect();
        Ok(PolicyStatus {
            focus_enabled: state.focus_enabled,
            budget_monitor_enabled: state.budget_monitor_enabled,
            budget_monitor_healthy: state.budget_monitor_healthy,
            budget_blocked,
        })
    }

    pub fn blocked_apps(&self) -> Vec<String> {
        self.state
            .lock()
            .map(|state| {
                state
                    .block_reasons
                    .iter()
                    .filter(|(_, reasons)| !reasons.is_empty())
                    .map(|(app, _)| app.clone())
                    .collect()
            })
            .unwrap_or_default()
    }

    pub async fn handle_event(&self, event: WindowEvent) -> Result<()> {
        let _policy_guard = self.policy_ops.lock().await;
        match event {
            WindowEvent::Opened(window) | WindowEvent::Updated(window) => {
                self.enforce_window(window).await?;
            }
            WindowEvent::FocusChanged(Some(window)) => {
                self.enforce_window(window).await?;
            }
            WindowEvent::FocusChanged(None) => {}
            WindowEvent::Closed(id) => {
                let mut state = self.lock_state()?;
                state.restricted_windows.remove(&id);
                state.close_requested.remove(&id);
                state.in_flight.remove(&id);
            }
            WindowEvent::BackendDisconnected => {
                let mut state = self.lock_state()?;
                state.connected = false;
                state.restricted_windows.clear();
                state.close_requested.clear();
                state.in_flight.clear();
            }
            WindowEvent::BackendReconnected => {
                self.lock_state()?.connected = true;
                self.reconcile_locked().await?;
            }
        }
        Ok(())
    }

    pub async fn reconcile(&self) -> Result<()> {
        let _policy_guard = self.policy_ops.lock().await;
        self.reconcile_locked().await.map(|_| ())
    }

    async fn reconcile_locked(&self) -> Result<usize> {
        let windows = self.backend.list_windows().await?;
        self.enforce_snapshot(windows).await
    }

    pub(crate) async fn reconcile_windows(&self, windows: Vec<Window>) -> Result<()> {
        let _policy_guard = self.policy_ops.lock().await;
        self.enforce_snapshot(windows).await.map(|_| ())
    }

    async fn enforce_snapshot(&self, windows: Vec<Window>) -> Result<usize> {
        let present = windows
            .iter()
            .map(|window| window.id.clone())
            .collect::<BTreeSet<_>>();
        {
            let mut state = self.lock_state()?;
            state.connected = true;
            state
                .restricted_windows
                .retain(|id, _| present.contains(id));
            state.close_requested.retain(|id, _| present.contains(id));
        }
        let mut restricted = 0;
        for window in windows {
            if self.enforce_window(window).await? {
                restricted += 1;
            }
        }
        Ok(restricted)
    }

    pub async fn restore_on_shutdown(&self) -> Result<()> {
        let settings = self.enforcement_snapshot()?;
        let _policy_guard = self.policy_ops.lock().await;
        let receipts = {
            let mut state = self.lock_state()?;
            let receipts = state
                .restricted_windows
                .drain()
                .map(|(_, entry)| entry.receipt)
                .collect();
            state.in_flight.clear();
            state.close_requested.clear();
            receipts
        };
        if !settings.restore_on_shutdown {
            return Ok(());
        }
        restore_receipts(self.backend.as_ref(), receipts)
            .await
            .map(|_| ())
    }

    async fn enforce_window(&self, window: Window) -> Result<bool> {
        let id = window.id.clone();
        let matcher = self.matcher_snapshot()?;
        let (target_app, previous, close_for_focus) = {
            let mut state = self.lock_state()?;
            if !state.connected {
                return Ok(false);
            }
            let targets = state
                .block_reasons
                .iter()
                .filter(|(_, reasons)| !reasons.is_empty())
                .map(|(app, _)| app)
                .filter(|app| matcher.matches(app, &window))
                .cloned()
                .collect::<BTreeSet<_>>();
            let focus_active = targets.iter().any(|app| {
                state
                    .block_reasons
                    .get(app)
                    .is_some_and(|reasons| reasons.contains(&BlockReason::Focus))
            });
            let other_reason_active = targets.iter().any(|app| {
                state.block_reasons.get(app).is_some_and(|reasons| {
                    reasons.iter().any(|reason| *reason != BlockReason::Focus)
                })
            });
            let close_for_focus = focus_active && !other_reason_active;
            let previous = state.restricted_windows.get(&id).cloned();
            if let Some(entry) = &previous {
                if !close_for_focus
                    && !targets.is_empty()
                    && restriction_is_active(&window, entry.receipt.strategy)
                {
                    if let Some(current) = state.restricted_windows.get_mut(&id) {
                        current.app_keys = targets;
                    }
                    return Ok(false);
                }
                state.restricted_windows.remove(&id);
            }
            if targets.is_empty() {
                (None, previous, close_for_focus)
            } else if (window.scratchpad && !window.managed_hidden)
                || !state.in_flight.insert(id.clone())
            {
                return Ok(false);
            } else {
                (Some(targets), previous, close_for_focus)
            }
        };

        if let Some(previous) = previous {
            if let Err(error) = restore_one(self.backend.as_ref(), &previous.receipt).await {
                self.lock_state()?.in_flight.remove(&id);
                if !matches!(&error, Error::WindowGone(_)) {
                    self.lock_state()?
                        .restricted_windows
                        .insert(id.clone(), previous);
                    return Err(error);
                }
            }
        }
        let Some(app_keys) = target_app else {
            return Ok(false);
        };
        if close_for_focus {
            let already_requested = self
                .lock_state()?
                .close_requested
                .get(&id)
                .is_some_and(|apps| apps.iter().any(|app| app_keys.contains(app)));
            if already_requested {
                self.lock_state()?.in_flight.remove(&id);
                return Ok(false);
            }
            if let Err(error) = self.backend.request_close_window(&id).await {
                self.lock_state()?.in_flight.remove(&id);
                if matches!(&error, Error::WindowGone(_)) {
                    return Ok(false);
                }
                return Err(error);
            }
            let mut state = self.lock_state()?;
            state.in_flight.remove(&id);
            let focus_keys = app_keys
                .into_iter()
                .filter(|app_key| {
                    state
                        .block_reasons
                        .get(app_key)
                        .is_some_and(|reasons| reasons.contains(&BlockReason::Focus))
                })
                .collect::<BTreeSet<_>>();
            if !focus_keys.is_empty() {
                state.close_requested.insert(id, focus_keys);
            }
            return Ok(true);
        }
        let selected_strategy = self.enforcement_snapshot()?.strategy;
        let strategy = match resolve_strategy(selected_strategy, self.backend.capabilities()) {
            Ok(strategy) => strategy,
            Err(error) => {
                self.lock_state()?.in_flight.remove(&id);
                return Err(error);
            }
        };
        let receipt = match self.backend.restrict_window(&id, strategy).await {
            Ok(receipt) => receipt,
            Err(error) => {
                self.lock_state()?.in_flight.remove(&id);
                return Err(error);
            }
        };
        let should_keep = {
            let mut state = self.lock_state()?;
            state.in_flight.remove(&id);
            let active_app_keys = app_keys
                .into_iter()
                .filter(|app_key| {
                    state
                        .block_reasons
                        .get(app_key)
                        .is_some_and(|reasons| !reasons.is_empty())
                })
                .collect::<BTreeSet<_>>();
            if !active_app_keys.is_empty() {
                state
                    .restricted_windows
                    .entry(id.clone())
                    .or_insert_with(|| RestrictedWindow {
                        app_keys: active_app_keys,
                        receipt: receipt.clone(),
                    });
                true
            } else {
                false
            }
        };
        if !should_keep {
            match restore_one(self.backend.as_ref(), &receipt).await {
                Err(Error::WindowGone(_)) => {}
                result => result?,
            }
        }
        Ok(should_keep)
    }

    async fn restrict_application(&self, app_key: &str) -> Result<usize> {
        let windows = self.backend.list_windows().await?;
        let matcher = self.matcher_snapshot()?;
        let mut restricted = 0;
        for window in windows {
            if matcher.matches(app_key, &window) && self.enforce_window(window).await? {
                restricted += 1;
            }
        }
        Ok(restricted)
    }

    async fn restore_application(&self, app_key: &str) -> Result<usize> {
        let settings = self.enforcement_snapshot()?;
        let entries = {
            let mut state = self.lock_state()?;
            let ids = state
                .restricted_windows
                .iter()
                .filter(|(_, restricted)| {
                    restricted.app_keys.contains(app_key)
                        && restricted.app_keys.iter().all(|owner| {
                            !state
                                .block_reasons
                                .get(owner)
                                .is_some_and(|reasons| !reasons.is_empty())
                        })
                })
                .map(|(id, _)| id.clone())
                .collect::<Vec<_>>();
            ids.into_iter()
                .filter_map(|id| {
                    state
                        .restricted_windows
                        .remove(&id)
                        .map(|entry| (id, entry))
                })
                .collect::<Vec<_>>()
        };
        if !settings.restore_on_unblock {
            return Ok(0);
        }
        let mut restored = 0;
        let mut first_error = None;
        for (id, entry) in entries {
            match self.backend.restore_window(&entry.receipt).await {
                Ok(()) => restored += 1,
                Err(Error::WindowGone(_)) => {}
                Err(error) => {
                    self.lock_state()?.restricted_windows.insert(id, entry);
                    if first_error.is_none() {
                        first_error = Some(error);
                    }
                }
            }
        }
        if let Some(error) = first_error {
            return Err(error);
        }
        Ok(restored)
    }

    fn check_backend_capabilities(&self) -> Result<()> {
        let capabilities = self.backend.capabilities();
        if !capabilities.list_windows || !capabilities.window_events {
            return Err(Error::UnsupportedOperation(
                "continuous enforcement requires window listing and event support".into(),
            ));
        }
        let settings = self.enforcement_snapshot()?;
        resolve_strategy(settings.strategy, capabilities)?;
        if (settings.restore_on_unblock || settings.restore_on_shutdown) && !capabilities.restore {
            return Err(Error::UnsupportedOperation(
                "backend cannot restore restricted windows".into(),
            ));
        }
        Ok(())
    }

    pub(crate) fn check_focus_capabilities(&self) -> Result<()> {
        let capabilities = self.backend.capabilities();
        if !capabilities.list_windows || !capabilities.window_events {
            return Err(Error::UnsupportedOperation(
                "continuous Focus enforcement requires window listing and event support".into(),
            ));
        }
        if !capabilities.close {
            return Err(Error::UnsupportedOperation(
                "backend cannot send graceful window close requests".into(),
            ));
        }
        Ok(())
    }

    fn lock_state(&self) -> Result<std::sync::MutexGuard<'_, ControllerState>> {
        self.state
            .lock()
            .map_err(|_| Error::Backend("enforcement state lock was poisoned".into()))
    }
}

fn restriction_is_active(window: &Window, strategy: RestrictionStrategy) -> bool {
    match strategy {
        RestrictionStrategy::Hide => window.scratchpad && window.managed_hidden,
        RestrictionStrategy::Minimize => window.minimized == Some(true),
        RestrictionStrategy::Auto => false,
    }
}

async fn restore_receipts(
    backend: &dyn DesktopBackend,
    receipts: Vec<RestrictionReceipt>,
) -> Result<usize> {
    let mut restored = 0;
    let mut first_error = None;
    for receipt in receipts {
        match backend.restore_window(&receipt).await {
            Ok(()) => restored += 1,
            Err(Error::WindowGone(_)) => {}
            Err(error) => {
                if first_error.is_none() {
                    first_error = Some(error);
                }
            }
        }
    }
    if let Some(error) = first_error {
        return Err(error);
    }
    Ok(restored)
}

async fn restore_one(backend: &dyn DesktopBackend, receipt: &RestrictionReceipt) -> Result<()> {
    backend.restore_window(receipt).await
}

fn normalize(value: &str) -> String {
    value.trim().to_lowercase()
}
