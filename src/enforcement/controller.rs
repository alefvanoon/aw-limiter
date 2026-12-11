use std::{
    collections::BTreeSet,
    sync::{Arc, Mutex, RwLock},
};

use futures_util::stream::{self, StreamExt};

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

const SHUTDOWN_RESTORE_CONCURRENCY: usize = 32;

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
        let app = normalize(app);
        if app.is_empty() {
            return Err(Error::Config("application key must not be empty".into()));
        }
        if active {
            self.validate_targets(reason, [&app])?;
        }
        {
            let mut state = self.lock_state()?;
            if active {
                state
                    .block_reasons
                    .entry(app.clone())
                    .or_default()
                    .insert(reason);
            } else {
                state.block_reasons.retain(|key, reasons| {
                    if key == &app {
                        reasons.remove(&reason);
                    }
                    !reasons.is_empty()
                });
                if reason == BlockReason::Focus {
                    state.close_requested.retain(|_, apps| {
                        apps.remove(&app);
                        !apps.is_empty()
                    });
                }
            }
        }
        self.reconcile_locked().await
    }

    pub async fn replace_reason_apps(
        &self,
        reason: BlockReason,
        applications: &BTreeSet<String>,
    ) -> Result<usize> {
        let _policy_guard = self.policy_ops.lock().await;
        self.update_reason_apps(reason, applications)?;
        self.reconcile_locked().await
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
        let obsolete = {
            let mut state = self.lock_state()?;
            state.block_reasons.retain(|app, reasons| {
                if !focus.contains(app) {
                    reasons.remove(&BlockReason::Focus);
                }
                if !budgets.contains(app) {
                    reasons.remove(&BlockReason::Budget);
                }
                !reasons.is_empty()
            });
            state.close_requested.retain(|_, apps| {
                apps.retain(|app| focus.contains(app));
                !apps.is_empty()
            });
            state
                .restricted_windows
                .iter()
                .filter(|(_, restricted)| {
                    restricted
                        .app_keys
                        .iter()
                        .all(|app| !state.block_reasons.contains_key(app))
                })
                .map(|(_, restricted)| restricted.receipt.clone())
                .collect::<Vec<_>>()
        };
        if self.enforcement_snapshot()?.restore_on_unblock {
            let mut first_error = None;
            for receipt in obsolete {
                if let Err(error) = self.restore_owned_window(&receipt).await {
                    tracing::warn!(window = %receipt.window_id, %error, "could not restore window after removing its rule");
                    first_error.get_or_insert(error);
                }
            }
            if let Some(error) = first_error {
                return Err(error);
            }
        }
        Ok(())
    }

    fn validate_targets<'a>(
        &self,
        reason: BlockReason,
        applications: impl IntoIterator<Item = &'a String>,
    ) -> Result<()> {
        let mut applications = applications.into_iter().peekable();
        if applications.peek().is_none() {
            return Ok(());
        }
        if reason == BlockReason::Focus {
            self.check_focus_capabilities()?;
        } else {
            self.check_backend_capabilities()?;
        }
        let matcher = self.matcher_snapshot()?;
        for app in applications {
            if !matcher.contains_app(app) {
                return Err(Error::Config(format!(
                    "application `{app}` has no configured match aliases"
                )));
            }
        }
        Ok(())
    }

    fn update_reason_apps(
        &self,
        reason: BlockReason,
        applications: &BTreeSet<String>,
    ) -> Result<()> {
        let applications = applications
            .iter()
            .map(|app| normalize(app))
            .collect::<BTreeSet<_>>();
        self.validate_targets(reason, &applications)?;
        let mut state = self.lock_state()?;
        state.block_reasons.retain(|app, reasons| {
            if !applications.contains(app) {
                reasons.remove(&reason);
            }
            !reasons.is_empty()
        });
        if reason == BlockReason::Focus {
            state.close_requested.retain(|_, targets| {
                targets.retain(|app| applications.contains(app));
                !targets.is_empty()
            });
        }
        for app in applications {
            state.block_reasons.entry(app).or_default().insert(reason);
        }
        Ok(())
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

    fn update_focus_targets(&self, enabled: bool, applications: &BTreeSet<String>) -> Result<()> {
        let empty = BTreeSet::new();
        self.update_reason_apps(
            BlockReason::Focus,
            if enabled { applications } else { &empty },
        )?;
        self.lock_state()?.focus_enabled = enabled;
        Ok(())
    }

    pub(crate) async fn set_focus_targets(
        &self,
        enabled: bool,
        applications: &BTreeSet<String>,
    ) -> Result<usize> {
        let _policy_guard = self.policy_ops.lock().await;
        self.update_focus_targets(enabled, applications)?;
        self.reconcile_locked().await
    }

    pub(crate) async fn set_focus_targets_with_windows(
        &self,
        enabled: bool,
        applications: &BTreeSet<String>,
        windows: &[Window],
    ) -> Result<usize> {
        let _policy_guard = self.policy_ops.lock().await;
        self.update_focus_targets(enabled, applications)?;
        self.enforce_snapshot(windows).await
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
                self.enforce_window(&window, false).await?;
            }
            WindowEvent::FocusChanged(Some(window)) => {
                {
                    let mut state = self.lock_state()?;
                    if state.focused_window.as_ref() != Some(&window.id) {
                        if let Some(previous) = state.focused_window.replace(window.id.clone()) {
                            state.close_requested.remove(&previous);
                        }
                    }
                }
                self.enforce_window(&window, false).await?;
            }
            WindowEvent::FocusChanged(None) => {
                let mut state = self.lock_state()?;
                if let Some(previous) = state.focused_window.take() {
                    state.close_requested.remove(&previous);
                }
            }
            WindowEvent::Closed(id) => {
                let mut state = self.lock_state()?;
                state.restricted_windows.remove(&id);
                state.close_requested.remove(&id);
                if state.focused_window.as_ref() == Some(&id) {
                    state.focused_window = None;
                }
            }
            WindowEvent::BackendDisconnected => {
                let mut state = self.lock_state()?;
                state.connected = false;
                state.restricted_windows.clear();
                state.close_requested.clear();
                state.focused_window = None;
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
        {
            let state = self.lock_state()?;
            if !state.connected
                || (state.block_reasons.is_empty() && state.restricted_windows.is_empty())
            {
                return Ok(0);
            }
        }
        let windows = self.backend.list_windows().await?;
        self.enforce_snapshot(&windows).await
    }

    pub(crate) async fn reconcile_windows(&self, windows: Vec<Window>) -> Result<()> {
        let _policy_guard = self.policy_ops.lock().await;
        self.enforce_snapshot(&windows).await.map(|_| ())
    }

    async fn enforce_snapshot(&self, windows: &[Window]) -> Result<usize> {
        let present = windows
            .iter()
            .map(|window| &window.id)
            .collect::<BTreeSet<_>>();
        {
            let mut state = self.lock_state()?;
            if !state.connected {
                return Ok(0);
            }
            state
                .restricted_windows
                .retain(|id, _| present.contains(id));
            state.close_requested.retain(|id, _| present.contains(id));
        }
        let mut changed = 0;
        let mut first_error = None;
        for window in windows {
            match self.enforce_window(window, true).await {
                Ok(true) => changed += 1,
                Ok(false) => {}
                Err(error) => {
                    tracing::warn!(window = %window.id, %error, "could not enforce window restriction");
                    first_error.get_or_insert(error);
                }
            }
        }
        first_error.map_or(Ok(changed), Err)
    }

    pub async fn restore_on_shutdown(&self) -> Result<()> {
        let settings = self.enforcement_snapshot()?;
        let _policy_guard = self.policy_ops.lock().await;
        if !settings.restore_on_shutdown {
            return Ok(());
        }
        let receipts: Vec<RestrictionReceipt> = {
            let state = self.lock_state()?;
            state
                .restricted_windows
                .values()
                .map(|entry| entry.receipt.clone())
                .collect()
        };
        // A stalled bridge should consume one request timeout, not one timeout
        // per restricted window. Keep concurrent compositor commands bounded.
        let results = stream::iter(receipts)
            .map(|receipt| {
                let controller = self;
                async move {
                    let id = receipt.window_id.clone();
                    (id, controller.restore_owned_window(&receipt).await)
                }
            })
            .buffer_unordered(SHUTDOWN_RESTORE_CONCURRENCY)
            .collect::<Vec<_>>()
            .await;
        let mut first_error = None;
        for (window_id, result) in results {
            if let Err(error) = result {
                tracing::warn!(window = %window_id, %error, "could not restore window during shutdown");
                first_error.get_or_insert(error);
            }
        }
        self.lock_state()?.close_requested.clear();
        first_error.map_or(Ok(()), Err)
    }

    async fn enforce_window(&self, window: &Window, from_snapshot: bool) -> Result<bool> {
        let id = &window.id;
        let matcher = self.matcher_snapshot()?;
        let settings = self.enforcement_snapshot()?;
        let (mut hide_targets, focus_target, previous, close_requested) = {
            let state = self.lock_state()?;
            if !state.connected {
                return Ok(false);
            }
            let matched_apps = matcher.matching_apps(window);
            let mut hide_targets = matched_apps.clone();
            hide_targets.retain(|app| {
                state.block_reasons.get(app).is_some_and(|reasons| {
                    reasons.iter().any(|&reason| reason != BlockReason::Focus)
                })
            });
            let focus_target = matched_apps
                .iter()
                .find(|app| {
                    state
                        .block_reasons
                        .get(*app)
                        .is_some_and(|reasons| reasons.contains(&BlockReason::Focus))
                })
                .cloned();
            let previous = state.restricted_windows.get(id).cloned();
            let close_requested = focus_target.as_ref().is_some_and(|app| {
                state
                    .close_requested
                    .get(id)
                    .is_some_and(|targets| targets.contains(app))
            });
            (hide_targets, focus_target, previous, close_requested)
        };
        if window.scratchpad && !window.is_owned_scratchpad() && previous.is_none() {
            if focus_target.is_some() {
                // Focus uses a graceful close request. This does not change the
                // user's scratchpad placement before the application exits.
                hide_targets.clear();
            } else {
                return Ok(false);
            }
        }
        if !hide_targets.is_empty() {
            let strategy = resolve_strategy(settings.strategy, self.backend.capabilities())?;
            let mut target_window = window.clone();
            if let Some(entry) = &previous {
                let mut old_strategy_active = restriction_is_active(window, entry.receipt.strategy);
                if !from_snapshot
                    && !old_strategy_active
                    && let Some(current) = self
                        .backend
                        .list_windows()
                        .await?
                        .into_iter()
                        .find(|current| current.id == *id)
                {
                    old_strategy_active = restriction_is_active(&current, entry.receipt.strategy);
                    if old_strategy_active {
                        target_window = current;
                    }
                }

                if old_strategy_active && entry.receipt.strategy == strategy {
                    if let Some(current) = self.lock_state()?.restricted_windows.get_mut(id) {
                        current.app_keys = hide_targets;
                    }
                    return Ok(false);
                }

                if old_strategy_active {
                    // A setting change must migrate the existing owned window.
                    // Restore first so the new backend operation can capture the
                    // original user state in its own receipt.
                    self.restore_owned_window(&entry.receipt).await?;
                    if from_snapshot {
                        let Some(current) = self
                            .backend
                            .list_windows()
                            .await?
                            .into_iter()
                            .find(|current| current.id == *id)
                        else {
                            return Ok(false);
                        };
                        target_window = current;
                    }
                } else if entry.receipt.strategy != strategy {
                    // The user already changed this window after its old
                    // restriction disappeared; the next receipt must preserve
                    // that current state rather than restoring stale metadata.
                    self.lock_state()?.restricted_windows.remove(id);
                }
            }
            let result = if from_snapshot {
                self.backend
                    .restrict_snapshot_window(&target_window, strategy)
                    .await
            } else {
                self.backend.restrict_window(id, strategy).await
            };
            match result {
                Ok(receipt) => {
                    let receipt = previous
                        .filter(|entry| entry.receipt.strategy == receipt.strategy)
                        .map_or(receipt, |entry| entry.receipt);
                    self.lock_state()?.restricted_windows.insert(
                        id.clone(),
                        RestrictedWindow {
                            app_keys: hide_targets,
                            receipt,
                        },
                    );
                    return Ok(true);
                }
                Err(Error::WindowGone(_)) => return Ok(false),
                Err(error) => return Err(error),
            }
        }
        let mut restored = false;
        if let Some(entry) = previous {
            if settings.restore_on_unblock || focus_target.is_some() {
                restored = self.restore_owned_window(&entry.receipt).await?;
            }
        }
        if let Some(app) = focus_target.filter(|_| !close_requested) {
            match self.backend.request_close_snapshot_window(window).await {
                Ok(()) => {
                    self.lock_state()?
                        .close_requested
                        .entry(id.clone())
                        .or_default()
                        .insert(app);
                    return Ok(true);
                }
                Err(Error::WindowGone(_)) => {}
                Err(error) => return Err(error),
            }
        }
        Ok(restored)
    }

    async fn restore_owned_window(&self, receipt: &RestrictionReceipt) -> Result<bool> {
        let restored = match self.backend.restore_window(receipt).await {
            Ok(()) => true,
            Err(Error::WindowGone(_)) => false,
            Err(error) => return Err(error),
        };
        self.lock_state()?
            .restricted_windows
            .remove(&receipt.window_id);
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
        RestrictionStrategy::Hide => window.managed_hidden,
        RestrictionStrategy::Minimize => window.minimized == Some(true),
        RestrictionStrategy::Auto => false,
    }
}

fn normalize(value: &str) -> String {
    value.trim().to_lowercase()
}
