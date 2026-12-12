mod budget_monitor;
mod desktop_session;
mod policy;

use std::{
    collections::BTreeSet,
    io,
    net::SocketAddr,
    path::PathBuf,
    process::{ExitStatus, Stdio},
    sync::Arc,
    time::Duration,
};

use jiff::Timestamp;
use tokio::{
    net::TcpListener,
    process::{Child, Command as ProcessCommand},
    sync::{Semaphore, broadcast, mpsc, oneshot, watch},
    time::timeout,
};
use tracing::{error, info, warn};

use crate::{
    dashboard::{DASHBOARD_SCHEMA_VERSION, DashboardPolicy, DashboardStatus},
    dashboard_server::{
        self, DashboardHttpState, DashboardOperation, PolicyWriteError, PublishedPolicy,
    },
    desktop::{
        app_catalog::{DiscoveredApplication, InstalledApplications},
        backend::DesktopBackend,
        detection::BackendKind,
        model::{Window, WindowEvent},
    },
    enforcement::{
        budget::local_now,
        controller::{BlockReason, EnforcementController},
        strategy::resolve_strategy,
    },
    error::{Error, Result},
    ipc::{
        protocol::{Command, Reply, ReplyData},
        server::{
            ServerRequest, bind_control_socket, serve_connection_with_streams,
            serve_startup_connection,
        },
    },
    timer::{Timer, TimerCommand, TimerMode, TimerView},
    website::{bridge::WebsiteBridge, effective_rules},
};

use self::{
    budget_monitor::{BudgetEvaluation, BudgetRules},
    desktop_session::DesktopEvent,
    policy::{dashboard_app_profiles, matcher_for_policy, prepare_policy, sync_policy_aliases},
};

const EVENT_QUEUE_CAPACITY: usize = 128;
const CONTROL_QUEUE_CAPACITY: usize = 32;
const DASHBOARD_QUEUE_CAPACITY: usize = 16;
const MAX_CLIENT_TASKS: usize = 32;

struct Daemon {
    controller: EnforcementController,
    manual_focus: bool,
    timer: Timer,
    timer_path: PathBuf,
    timer_dirty: bool,
    desktop_connected: bool,
    focus_error: Option<String>,
    policy: DashboardPolicy,
    policy_path: PathBuf,
    catalog: Vec<DiscoveredApplication>,
    budget_rules: watch::Sender<BudgetRules>,
    published_policy: watch::Sender<PublishedPolicy>,
    published_status: watch::Sender<DashboardStatus>,
    published_site_rules: WebsiteBridge,
    site_budget_blocked: BTreeSet<String>,
    site_budget_healthy: bool,
    installed: InstalledApplications,
    windows: Vec<Window>,
}

pub async fn run() -> Result<()> {
    run_with_backend(BackendKind::Auto).await
}

pub async fn run_with_backend(requested_backend: BackendKind) -> Result<()> {
    let bound = bind_control_socket()?;
    let policy_path = DashboardPolicy::path()?;
    let policy = DashboardPolicy::load_or_seed(&policy_path, DashboardPolicy::default())?;
    policy.validate_settings()?;
    policy.validate_against_profiles()?;

    let mut terminate =
        tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
            .map_err(|error| Error::Backend(format!("failed to listen for SIGTERM: {error}")))?;
    let ctrl_c = tokio::signal::ctrl_c();
    tokio::pin!(ctrl_c);
    let (startup_stop, mut startup_stop_rx) = mpsc::channel(1);
    let startup_client_limit = Arc::new(Semaphore::new(MAX_CLIENT_TASKS));
    let initialization = desktop_session::initialize(
        requested_backend,
        policy.settings.enforcement.restore_on_shutdown,
    );
    tokio::pin!(initialization);
    let session = loop {
        tokio::select! {
            result = &mut initialization => break result?,
            Some(()) = startup_stop_rx.recv() => {
                info!("daemon shutdown requested during desktop initialization");
                return Ok(());
            },
            accepted = bound.listener.accept() => match accepted {
                Ok((stream, _)) => {
                    let Ok(permit) = startup_client_limit.clone().try_acquire_owned() else {
                        warn!("too many active IPC clients during startup; rejecting connection");
                        continue;
                    };
                    let stop_request = startup_stop.clone();
                    tokio::spawn(async move {
                        let _permit = permit;
                        match serve_startup_connection(stream).await {
                            Ok(true) => { let _ = stop_request.try_send(()); }
                            Ok(false) => {}
                            Err(error) => warn!(%error, "failed to serve startup IPC request"),
                        }
                    });
                }
                Err(error) => {
                    warn!(%error, "failed to accept startup IPC client");
                    tokio::time::sleep(Duration::from_millis(100)).await;
                }
            },
            signal = &mut ctrl_c => {
                if let Err(error) = signal {
                    warn!(%error, "failed to listen for Ctrl-C during desktop initialization");
                }
                return Ok(());
            },
            _ = terminate.recv() => {
                info!("received SIGTERM during desktop initialization");
                return Ok(());
            },
        }
    };
    let backend = session.backend;
    let event_stream = session.events;
    let windows = session.windows;
    let installed = InstalledApplications::discover();
    let catalog = installed.with_windows(&windows);
    let policy = prepare_policy(policy, &catalog)?;
    let event_backend = Arc::clone(&backend);
    let mut daemon = Daemon::new(backend, policy, policy_path, catalog)?;
    daemon.installed = installed;
    daemon.windows = windows;
    let (timer, quarantined_timer_path) = Timer::load_for_daemon(&daemon.timer_path)?;
    daemon.timer = timer;
    if let Some(path) = quarantined_timer_path {
        warn!(
            path = %path.display(),
            "invalid timer state was preserved; continuing with a fresh timer"
        );
    }
    daemon.settle_timer().await;
    if daemon.timer.enforcing_focus()
        && let Err(error) = daemon.sync_focus().await
    {
        warn!(%error, "could not fully reapply the running Focus timer");
    }
    daemon.publish_site_rules();
    daemon.publish_status();

    let listener = TcpListener::bind(SocketAddr::from(([127, 0, 0, 1], 0))).await?;
    let authority = listener.local_addr()?.to_string();
    let dashboard_url = format!("http://{authority}/");
    let (dashboard_requests, mut dashboard_rx) = mpsc::channel(DASHBOARD_QUEUE_CAPACITY);
    let dashboard_state = DashboardHttpState::new(
        dashboard_requests,
        daemon.published_status.subscribe(),
        daemon.published_policy.subscribe(),
        daemon.published_site_rules.clone(),
        authority,
        uuid::Uuid::new_v4().simple().to_string(),
    );
    let (dashboard_shutdown, dashboard_shutdown_rx) = oneshot::channel();
    let mut dashboard_task = tokio::spawn(async move {
        if let Err(error) = dashboard_server::serve(listener, dashboard_state, async move {
            let _ = dashboard_shutdown_rx.await;
        })
        .await
        {
            warn!(%error, "standalone dashboard server stopped unexpectedly");
        }
    });
    let (events, mut event_rx) = mpsc::channel(EVENT_QUEUE_CAPACITY);
    let event_task = tokio::spawn(desktop_session::supervise(
        event_stream,
        events,
        requested_backend,
        event_backend,
    ));
    let (evaluations, mut budget_rx) = mpsc::channel(1);
    let budget_task = tokio::spawn(budget_monitor::monitor(
        daemon.budget_rules.subscribe(),
        evaluations,
    ));
    let (requests, mut request_rx) = mpsc::channel(CONTROL_QUEUE_CAPACITY);
    let client_limit = Arc::new(Semaphore::new(MAX_CLIENT_TASKS));
    let (desktop_event_tx, _) = broadcast::channel(EVENT_QUEUE_CAPACITY);

    info!(backend = daemon.controller.backend().name(), socket = %crate::ipc::server::socket_path()?.display(), dashboard = %dashboard_url, "daemon started");
    loop {
        let timer_wait = daemon.timer_wait();
        tokio::select! {
            _ = tokio::time::sleep(timer_wait.unwrap_or_default()), if timer_wait.is_some() => {
                daemon.settle_timer().await;
                if daemon.timer_dirty {
                    daemon.persist_expiry();
                }
            },
            accepted = bound.listener.accept() => match accepted {
                Ok((stream, _)) => {
                    let Ok(permit) = client_limit.clone().try_acquire_owned() else {
                        warn!("too many active IPC clients; rejecting connection");
                        continue;
                    };
                    let requests = requests.clone();
                    let website_rules = daemon.published_site_rules.clone();
                    let desktop_events = desktop_event_tx.clone();
                    tokio::spawn(async move {
                        let _permit = permit;
                        if let Err(error) = serve_connection_with_streams(stream, requests, website_rules, desktop_events).await {
                            warn!(%error, "failed to serve local IPC client");
                        }
                    });
                }
                Err(error) => warn!(%error, "failed to accept local IPC client"),
            },
            Some(request) = request_rx.recv() => {
                daemon.settle_timer().await;
                let changes_status = matches!(
                    request.request.command,
                    Command::Block { .. } | Command::Unblock { .. } | Command::SetFocus { .. }
                );
                if handle_request(request, &mut daemon, &dashboard_url).await {
                    break;
                }
                if changes_status {
                    daemon.publish_status();
                }
            },
            Some(operation) = dashboard_rx.recv() => {
                daemon.settle_timer().await;
                daemon.handle_dashboard(operation).await;
            },
            Some(event) = event_rx.recv() => {
                daemon.settle_timer().await;
                let watch_event = match &event {
                    DesktopEvent::Window(event) => Some(event.clone()),
                    DesktopEvent::Reconnected { .. } => Some(WindowEvent::BackendReconnected),
                };
                daemon.handle_desktop(event).await;
                if let Some(event) = watch_event {
                    let _ = desktop_event_tx.send(event);
                }
            },
            Some(evaluation) = budget_rx.recv() => {
                daemon.settle_timer().await;
                if let Err(error) = daemon.apply_budget(evaluation).await {
                    warn!(%error, "could not update budget restrictions");
                }
            },
            Some(()) = startup_stop_rx.recv() => {
                info!("daemon shutdown requested during desktop initialization");
                break;
            },
            signal = &mut ctrl_c => {
                if let Err(error) = signal {
                    warn!(%error, "failed to listen for Ctrl-C");
                }
                break;
            },
            _ = terminate.recv() => break,
        }
    }

    event_task.abort();
    budget_task.abort();
    drop(dashboard_rx);
    let _ = dashboard_shutdown.send(());
    match timeout(Duration::from_secs(3), &mut dashboard_task).await {
        Ok(Ok(())) => {}
        Ok(Err(error)) => warn!(%error, "standalone dashboard server did not stop cleanly"),
        Err(_) => {
            warn!("forcing dashboard server shutdown after timeout");
            dashboard_task.abort();
            let _ = dashboard_task.await;
        }
    }
    if let Err(error) = daemon.controller.restore_on_shutdown().await {
        warn!(%error, "failed to restore every window during shutdown");
    }
    drop(bound);
    info!(
        backend = daemon.controller.backend().name(),
        "daemon stopped"
    );
    Ok(())
}

impl Daemon {
    fn new(
        backend: Arc<dyn DesktopBackend>,
        policy: DashboardPolicy,
        policy_path: PathBuf,
        catalog: Vec<DiscoveredApplication>,
    ) -> Result<Self> {
        let enforcement = &policy.settings.enforcement;
        let controller = EnforcementController::new(
            backend,
            matcher_for_policy(&policy, &catalog),
            enforcement.strategy,
            enforcement.restore_on_unblock,
            enforcement.restore_on_shutdown,
        );
        let rules = BudgetRules::from_policy(0, &policy);
        controller.set_budget_monitor_status(rules.enabled(), false)?;
        let status = dashboard_status(&policy, &catalog, &controller, true, false, None)?;
        Ok(Self {
            controller,
            timer: Timer::default(),
            timer_path: Timer::path()?,
            timer_dirty: false,
            manual_focus: false,
            desktop_connected: true,
            focus_error: None,
            published_policy: watch::Sender::new(PublishedPolicy {
                revision: 0,
                policy: policy.clone(),
            }),
            published_status: watch::Sender::new(status),
            published_site_rules: WebsiteBridge::default(),
            site_budget_blocked: BTreeSet::new(),
            site_budget_healthy: false,
            installed: InstalledApplications::default(),
            windows: Vec::new(),
            budget_rules: watch::Sender::new(rules),
            policy,
            policy_path,
            catalog,
        })
    }

    async fn handle_dashboard(&mut self, operation: DashboardOperation) {
        match operation {
            DashboardOperation::Timer { command, responder } => {
                if responder.is_closed() {
                    return;
                }
                let result = self.timer_request(command).await;
                let _ = responder.send(result.map_err(|error| error.to_string()));
            }
            DashboardOperation::SetPolicy {
                policy,
                retain_api_key,
                expected_revision,
                responder,
            } => {
                if responder.is_closed() {
                    return;
                }
                if expected_revision != self.published_policy.borrow().revision {
                    let _ = responder.send(Err(PolicyWriteError::Conflict));
                    return;
                }
                let mut policy = *policy;
                let next = &mut policy.settings.activitywatch;
                let current = &self.policy.settings.activitywatch;
                if retain_api_key && next.api_key.is_none() && next.base_url == current.base_url {
                    next.api_key.clone_from(&current.api_key);
                }
                let result = self.save_policy(policy).await;
                self.publish_status();
                let _ = responder.send(
                    result
                        .map(|_| self.published_policy.borrow().clone())
                        .map_err(|error| PolicyWriteError::Invalid(error.to_string())),
                );
            }
            DashboardOperation::SetFocus { enabled, responder } => {
                if responder.is_closed() {
                    return;
                }
                let result = self.set_focus(enabled).await;
                let status = self.publish_status();
                let _ = responder.send(result.map(|_| status).map_err(|error| error.to_string()));
            }
            DashboardOperation::RefreshApps { responder } => {
                let result = async {
                    self.installed = InstalledApplications::discover();
                    self.windows = self.controller.backend().list_windows().await?;
                    let catalog = self.installed.with_windows(&self.windows);
                    self.refresh_catalog(catalog, self.windows.clone()).await
                }
                .await;
                let status = self.publish_status();
                let _ = responder.send(result.map(|_| status).map_err(|error| error.to_string()));
            }
        }
    }

    async fn save_policy(&mut self, policy: DashboardPolicy) -> Result<DashboardPolicy> {
        let next = prepare_policy(policy, &self.catalog)?;
        let strategy_changed =
            next.settings.enforcement.strategy != self.policy.settings.enforcement.strategy;
        if strategy_changed {
            resolve_strategy(
                next.settings.enforcement.strategy,
                self.controller.backend().capabilities(),
            )?;
        }
        let focus_enabled = self.manual_focus || self.timer.enforcing_focus();
        if focus_enabled && !next.focus_apps.is_empty() {
            self.controller.check_focus_capabilities()?;
        }

        // Closing a window cannot be rolled back if saving fails.
        next.save_atomic(&self.policy_path)?;
        self.policy = next;
        self.site_budget_blocked
            .retain(|host| self.policy.daily_site_limits.contains_key(host));
        if self.policy.focus_apps.is_empty() && self.policy.focus_sites.is_empty() {
            self.manual_focus = false;
        }
        self.controller
            .replace_enforcement_settings(self.policy.settings.enforcement.clone())?;
        self.remove_obsolete_reasons().await;
        self.update_matcher()?;
        if focus_enabled {
            if let Err(error) = self.sync_focus().await {
                warn!(%error, "saved policy, but could not fully apply active Focus rules");
            }
        } else if strategy_changed && let Err(error) = self.controller.reconcile().await {
            warn!(%error, "saved policy, but could not migrate active window restrictions to the new strategy");
        }
        self.publish_policy()?;
        Ok(self.policy.clone())
    }

    async fn handle_desktop(&mut self, event: DesktopEvent) {
        let result = match event {
            DesktopEvent::Window(WindowEvent::BackendDisconnected) => {
                self.desktop_connected = false;
                self.controller
                    .handle_event(WindowEvent::BackendDisconnected)
                    .await
            }
            DesktopEvent::Window(WindowEvent::BackendReconnected) => {
                async {
                    self.controller
                        .handle_event(WindowEvent::BackendReconnected)
                        .await?;
                    self.desktop_connected = true;
                    self.windows = self.controller.backend().list_windows().await?;
                    self.installed = InstalledApplications::discover();
                    let catalog = self.installed.with_windows(&self.windows);
                    self.refresh_catalog(catalog, self.windows.clone()).await
                }
                .await
            }
            DesktopEvent::Window(event) => {
                match &event {
                    WindowEvent::Opened(window)
                    | WindowEvent::Updated(window)
                    | WindowEvent::FocusChanged(Some(window)) => {
                        if let Some(existing) =
                            self.windows.iter_mut().find(|item| item.id == window.id)
                        {
                            *existing = window.clone();
                        } else {
                            self.windows.push(window.clone());
                        }
                    }
                    WindowEvent::Closed(id) => self.windows.retain(|window| &window.id != id),
                    WindowEvent::FocusChanged(None) => {}
                    WindowEvent::BackendDisconnected | WindowEvent::BackendReconnected => {
                        unreachable!("handled by dedicated daemon event arms")
                    }
                }
                let catalog = self.installed.with_windows(&self.windows);
                if let Err(error) = self.refresh_catalog(catalog, self.windows.clone()).await {
                    warn!(%error, "could not reconcile app state after a window change");
                }
                // Refreshing the catalog also reconciles enforcement, but it
                // does not update the controller's focus-transition state.
                // Forward the event afterward so a blur clears a pending
                // graceful-close request and a later refocus can retry it.
                if let Err(error) = self.controller.handle_event(event).await {
                    if self.manual_focus || self.timer.enforcing_focus() {
                        self.focus_error = Some(error.to_string());
                    }
                    warn!(%error, "could not update enforcement event state");
                }
                self.publish_status();
                return;
            }
            DesktopEvent::Reconnected { backend, windows } => {
                async {
                    if let Err(error) = backend.recover_orphaned_restrictions().await {
                        warn!(%error, "could not recover owned restrictions after desktop reconnect");
                    }
                    let windows = match backend.list_windows().await {
                        Ok(windows) => windows,
                        Err(error) => {
                            warn!(%error, "could not refresh desktop snapshot after restriction recovery");
                            windows
                        }
                    };
                    self.controller.replace_backend(backend)?;
                    self.desktop_connected = true;
                    self.installed = InstalledApplications::discover();
                    self.windows = windows;
                    let catalog = self.installed.with_windows(&self.windows);
                    self.refresh_catalog(catalog, self.windows.clone()).await
                }
                .await
            }
        };
        if let Err(error) = result {
            error!(%error, "could not update enforcement after desktop session change");
        }
        self.publish_status();
    }

    async fn refresh_catalog(
        &mut self,
        catalog: Vec<DiscoveredApplication>,
        windows: Vec<Window>,
    ) -> Result<()> {
        self.catalog = catalog;
        let policy_changed = sync_policy_aliases(&mut self.policy, &self.catalog);
        if policy_changed {
            self.remove_obsolete_reasons().await;
        }
        self.update_matcher()?;
        let reconciliation = if self.manual_focus || self.timer.enforcing_focus() {
            if self.policy.focus_apps.is_empty() && self.policy.focus_sites.is_empty() {
                self.manual_focus = false;
            }
            let focus = self
                .controller
                .set_focus_targets_with_windows(
                    self.manual_focus || self.timer.enforcing_focus(),
                    &self.policy.focus_apps,
                    &windows,
                )
                .await;
            self.focus_error = focus.as_ref().err().map(ToString::to_string);
            focus.map(|_| ())
        } else {
            self.controller.reconcile_windows(windows).await
        };
        if policy_changed {
            self.publish_policy()?;
        }
        reconciliation
    }

    fn update_matcher(&self) -> Result<()> {
        self.controller
            .replace_matcher(matcher_for_policy(&self.policy, &self.catalog))
    }

    async fn set_focus(&mut self, enabled: bool) -> Result<usize> {
        if enabled {
            if self.policy.focus_apps.is_empty() && self.policy.focus_sites.is_empty() {
                return Err(Error::Config(
                    "Focus mode has no applications or websites selected".into(),
                ));
            }
            if !self.policy.focus_apps.is_empty() {
                self.controller.check_focus_capabilities()?;
            }
        }
        self.manual_focus = enabled;
        let result = self.sync_focus().await;
        self.publish_site_rules();
        result
    }

    async fn sync_focus(&mut self) -> Result<usize> {
        let result = self
            .controller
            .set_focus_targets(
                self.manual_focus || self.timer.enforcing_focus(),
                &self.policy.focus_apps,
            )
            .await;
        self.focus_error = result.as_ref().err().map(ToString::to_string);
        result
    }

    fn timer_wait(&self) -> Option<Duration> {
        if self.timer_dirty {
            return Some(Duration::from_secs(5));
        }
        self.timer.next_deadline_ms().map(|deadline| {
            // Recheck the wall clock after suspend/resume and clock adjustments.
            let ms = (deadline - Timestamp::now().as_millisecond()).clamp(0, 1000);
            Duration::from_millis(ms as u64)
        })
    }

    fn persist_expiry(&mut self) {
        match self.timer.save(&self.timer_path) {
            Ok(()) => self.timer_dirty = false,
            Err(error) => {
                self.timer_dirty = true;
                warn!(%error, "could not save timer completion");
            }
        }
    }

    async fn settle_timer(&mut self) {
        let now = Timestamp::now().as_millisecond();
        let was_focusing = self.timer.enforcing_focus();
        let completed = self.timer.expire(now);
        let focus_mode_completed = self.timer.expire_focus_mode(now).is_some();
        if completed.is_some() || focus_mode_completed {
            self.persist_expiry();
            if was_focusing != self.timer.enforcing_focus()
                && let Err(error) = self.sync_focus().await
            {
                warn!(%error, "could not fully release completed Focus countdown");
            }
            if was_focusing != self.timer.enforcing_focus() {
                self.publish_site_rules();
            }
            self.publish_status();
            if let Some(mode) = completed {
                notify_completion(mode);
            }
            if focus_mode_completed {
                notify_focus_mode_completion();
            }
        }
    }

    async fn timer_request(&mut self, command: Option<TimerCommand>) -> Result<TimerView> {
        self.settle_timer().await;
        let now = Timestamp::now().as_millisecond();
        if let Some(command) = command {
            let mut next = self.timer.clone();
            next.apply(command, now)?;
            let focus_changed = self.timer.enforcing_focus() != next.enforcing_focus();
            if !self.timer.focus_mode_running() && next.focus_mode_running() {
                if self.policy.focus_apps.is_empty() && self.policy.focus_sites.is_empty() {
                    return Err(Error::Config(
                        "Focus Mode has no applications or websites selected".into(),
                    ));
                }
                if !self.policy.focus_apps.is_empty() {
                    self.controller.check_focus_capabilities()?;
                }
            }
            if focus_changed && next.enforcing_focus() && !self.policy.focus_apps.is_empty() {
                self.controller.check_focus_capabilities()?;
            }
            // A close request cannot be reversed. Commit the timer before applying it.
            next.save(&self.timer_path)?;
            self.timer = next;
            self.timer_dirty = false;
            if focus_changed {
                if let Err(error) = self.sync_focus().await {
                    warn!(%error, "timer updated but Focus could not be fully applied");
                }
                self.publish_status();
                self.publish_site_rules();
            }
        }
        Ok(self.timer.view(now))
    }

    fn publish_policy(&self) -> Result<()> {
        let revision = self.budget_rules.borrow().revision + 1;
        let rules = BudgetRules::from_policy(revision, &self.policy);
        self.controller
            .set_budget_monitor_status(rules.enabled(), false)?;
        self.published_policy.send_if_modified(|published| {
            if published.policy == self.policy {
                return false;
            }
            published.revision += 1;
            published.policy = self.policy.clone();
            true
        });
        self.budget_rules.send_replace(rules);
        self.publish_site_rules();
        Ok(())
    }

    fn publish_site_rules(&self) {
        self.published_site_rules.update(effective_rules(
            &self.policy,
            self.manual_focus || self.timer.enforcing_focus(),
            &self.site_budget_blocked,
        ));
    }

    async fn remove_obsolete_reasons(&self) {
        // Clear obsolete reasons before the new matcher can act on them.
        let configured = self
            .policy
            .daily_limits
            .keys()
            .map(|app| app.trim().to_lowercase())
            .collect::<BTreeSet<_>>();
        if let Err(error) = self
            .controller
            .remove_unconfigured_rules(&self.policy.focus_apps, &configured)
            .await
        {
            warn!(%error, "could not fully restore windows after removing restrictions");
        }
    }

    async fn apply_budget(&mut self, evaluation: BudgetEvaluation) -> Result<()> {
        // A slow query from yesterday must not reinstate yesterday's restrictions
        // after the monitor has already advanced to today's local date.
        if evaluation.date != local_now().date() {
            return Ok(());
        }

        let rules = self.budget_rules.borrow().clone();
        // Ignore query results made under an old policy. A queued reset is
        // different: it marks the current local day and must still clear
        // yesterday's blocks even if a policy edit advanced the revision while
        // the reset was waiting in the daemon queue.
        if evaluation.blocked.is_some() && evaluation.revision != rules.revision {
            return Ok(());
        }
        match evaluation.kind {
            budget_monitor::BudgetKind::Apps => {
                let enabled = rules.enabled();
                let healthy = match evaluation.blocked {
                    None => {
                        // The `None` notification marks local midnight. Remove
                        // yesterday's app blocks while today's query runs.
                        self.controller
                            .replace_reason_apps(BlockReason::Budget, &BTreeSet::new())
                            .await?;
                        false
                    }
                    Some(Ok(apps)) => match self
                        .controller
                        .replace_reason_apps(BlockReason::Budget, &apps)
                        .await
                    {
                        Ok(_) => enabled,
                        Err(error) => {
                            warn!(%error, "AW budget restrictions could not be fully applied");
                            false
                        }
                    },
                    Some(Err(error)) => {
                        warn!(%error, "AW app budget query failed; retaining known blocks");
                        false
                    }
                };
                self.controller
                    .set_budget_monitor_status(enabled, healthy)?;
            }
            budget_monitor::BudgetKind::Websites => {
                match evaluation.blocked {
                    None => {
                        // Site restrictions expire at the day boundary too.
                        self.site_budget_blocked.clear();
                        self.site_budget_healthy = false;
                    }
                    Some(Ok(blocked)) => {
                        self.site_budget_blocked = blocked;
                        self.site_budget_healthy = rules.website_enabled();
                    }
                    Some(Err(error)) if rules.website_enabled() => {
                        self.site_budget_healthy = false;
                        warn!(%error, "AW website budget query failed; retaining known blocks");
                    }
                    Some(Err(_)) => {
                        self.site_budget_healthy = false;
                    }
                }
                self.publish_site_rules();
            }
        }
        self.publish_status();
        Ok(())
    }

    fn publish_status(&self) -> DashboardStatus {
        match dashboard_status(
            &self.policy,
            &self.catalog,
            &self.controller,
            self.desktop_connected,
            self.manual_focus,
            self.focus_error.clone(),
        ) {
            Ok(mut status) => {
                status.website_budget_enabled = !self.policy.daily_site_limits.is_empty();
                status.website_budget_healthy = self.site_budget_healthy;
                status.website_budget_blocked = self.site_budget_blocked.iter().cloned().collect();
                self.published_status.send_replace(status.clone());
                status
            }
            Err(error) => {
                warn!(%error, "could not update dashboard status");
                self.published_status.borrow().clone()
            }
        }
    }
}

fn dashboard_status(
    policy: &DashboardPolicy,
    catalog: &[DiscoveredApplication],
    controller: &EnforcementController,
    connected: bool,
    manual_focus_enabled: bool,
    focus_error: Option<String>,
) -> Result<DashboardStatus> {
    let status = controller.policy_status()?;
    let backend = controller.backend();
    let caps = backend.capabilities();
    let enforcement = &policy.settings.enforcement;
    Ok(DashboardStatus {
        version: DASHBOARD_SCHEMA_VERSION,
        daemon_running: true,
        backend: backend.name().into(),
        backend_healthy: connected,
        enforcement_available: connected
            && caps.list_windows
            && caps.window_events
            && (caps.restore
                || !(enforcement.restore_on_unblock || enforcement.restore_on_shutdown))
            && resolve_strategy(enforcement.strategy, caps).is_ok(),
        focus_enforcement_available: connected
            && caps.list_windows
            && caps.window_events
            && caps.close,
        capabilities: caps,
        focus_enabled: status.focus_enabled,
        manual_focus_enabled,
        focus_error,
        focus_apps: policy.focus_apps.iter().cloned().collect(),
        app_profiles: dashboard_app_profiles(policy, catalog),
        blocked_apps: controller.blocked_apps(),
        budget_monitor_enabled: status.budget_monitor_enabled,
        budget_monitor_healthy: status.budget_monitor_healthy,
        budget_blocked: status.budget_blocked,
        website_budget_enabled: !policy.daily_site_limits.is_empty(),
        website_budget_healthy: false,
        website_budget_blocked: Vec::new(),
        updated_at: DashboardStatus::timestamp_now(),
    })
}
const NOTIFICATION_TIMEOUT: Duration = Duration::from_secs(3);

fn notify_completion(mode: TimerMode) {
    let message = match mode {
        TimerMode::Focus => "Your focus session is complete. Time for a break.",
        TimerMode::ShortBreak | TimerMode::LongBreak => "Your break is complete. Ready to focus?",
    };
    spawn_notification(message, "desktop timer notification");
}

fn notify_focus_mode_completion() {
    spawn_notification(
        "Focus Mode ended. Your selected apps are available again.",
        "Focus Mode notification",
    );
}

fn spawn_notification(message: &'static str, description: &'static str) {
    tokio::spawn(async move {
        let mut command = ProcessCommand::new("notify-send");
        command
            .args(["--app-name=aw-limiter", "aw-limiter", message])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .kill_on_drop(true);

        let mut child = match command.spawn() {
            Ok(child) => child,
            Err(error) => {
                warn!(%error, notification = description, "could not send desktop notification");
                return;
            }
        };
        match wait_for_notification(&mut child, NOTIFICATION_TIMEOUT).await {
            Ok(status) if status.success() => {}
            Ok(status) => warn!(%status, notification = description, "desktop notification failed"),
            Err(error) => warn!(%error, notification = description, "desktop notification failed"),
        }
    });
}

async fn wait_for_notification(child: &mut Child, wait_limit: Duration) -> io::Result<ExitStatus> {
    match timeout(wait_limit, child.wait()).await {
        Ok(result) => result,
        Err(_) => {
            // `kill_on_drop` also covers task cancellation during shutdown. Kill and reap here
            // when the timeout itself fires so a hung notification helper cannot linger.
            if let Err(error) = child.start_kill()
                && error.kind() != io::ErrorKind::InvalidInput
            {
                warn!(%error, "could not stop timed-out notification process");
            }
            if let Err(error) = child.wait().await {
                warn!(%error, "could not reap timed-out notification process");
            }
            Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "notification process exceeded its time limit",
            ))
        }
    }
}

#[cfg(test)]
mod notification_tests {
    use super::*;

    #[tokio::test]
    async fn hung_notification_helper_is_killed_and_reaped() {
        let mut child = ProcessCommand::new("sleep")
            .arg("30")
            .kill_on_drop(true)
            .spawn()
            .expect("Linux test environment provides sleep");

        let result = wait_for_notification(&mut child, Duration::from_millis(20)).await;

        assert_eq!(result.unwrap_err().kind(), io::ErrorKind::TimedOut);
        assert!(child.try_wait().unwrap().is_some());
    }
}
async fn handle_request(request: ServerRequest, daemon: &mut Daemon, dashboard_url: &str) -> bool {
    let id = request.request.id;
    let mut stop = false;
    let controller = &daemon.controller;
    let response = match request.request.command {
        Command::Block { app } => controller
            .block(&app)
            .await
            .map(|count| Reply::success(id, ReplyData::Restricted { count })),
        Command::Unblock { app } => controller
            .unblock(&app)
            .await
            .map(|count| Reply::success(id, ReplyData::Restored { count })),
        Command::SetFocus { enabled } => daemon
            .set_focus(enabled)
            .await
            .and_then(|_| policy_status_reply(id, &daemon.controller, &daemon.policy.focus_apps)),
        Command::Blocked => Ok(Reply::success(
            id,
            ReplyData::Blocked {
                applications: controller.blocked_apps(),
            },
        )),
        Command::PolicyStatus => policy_status_reply(id, controller, &daemon.policy.focus_apps),
        Command::DashboardUrl => Ok(Reply::success(
            id,
            ReplyData::DashboardUrl {
                url: dashboard_url.to_owned(),
            },
        )),
        Command::Status => {
            let backend = controller.backend();
            let healthy = daemon.desktop_connected && backend.health_check().await.is_ok();
            Ok(Reply::success(
                id,
                ReplyData::Status {
                    backend: backend.name().into(),
                    healthy,
                    capabilities: backend.capabilities(),
                    blocked: controller.blocked_apps(),
                },
            ))
        }
        Command::DesktopWindows => controller
            .backend()
            .list_windows()
            .await
            .map(|windows| Reply::success(id, ReplyData::DesktopWindows { windows })),
        Command::DesktopFocused => controller
            .backend()
            .focused_window()
            .await
            .map(|window| Reply::success(id, ReplyData::DesktopFocused { window })),
        Command::SubscribeDesktopEvents => Err(Error::Protocol(
            "desktop event subscriptions are only accepted on streaming connections".into(),
        )),
        Command::SubscribeWebsiteRules => Err(Error::Protocol(
            "website subscriptions are only accepted on streaming connections".into(),
        )),
        Command::Stop => {
            stop = true;
            Ok(Reply::success(id, ReplyData::Stopping))
        }
    };
    let reply = response.unwrap_or_else(|error| Reply::failure_with_error(id, &error));
    let _ = request.responder.send(reply);
    stop
}

fn policy_status_reply(
    id: u64,
    controller: &EnforcementController,
    focus_apps: &BTreeSet<String>,
) -> Result<Reply> {
    let status = controller.policy_status()?;
    Ok(Reply::success(
        id,
        ReplyData::PolicyStatus {
            focus_enabled: status.focus_enabled,
            focus_apps: focus_apps.iter().cloned().collect(),
            budget_monitor_enabled: status.budget_monitor_enabled,
            budget_monitor_healthy: status.budget_monitor_healthy,
            budget_blocked: status.budget_blocked,
        },
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        dashboard::ManagedAppProfile,
        desktop::{backends::mock::MockBackend, model::WindowId},
        ipc::{
            protocol::{
                Command as IpcCommand, PROTOCOL_VERSION, Request, encode_request_frame,
                read_bounded_line,
            },
            server::serve_connection_with_site_rules,
        },
        timer::TimerScreen,
        website::bridge::{RuleAcknowledgement, VERSION as WEBSITE_RULES_VERSION},
    };
    use axum::{
        Json, Router,
        routing::{get, post},
    };
    use serde_json::{Value, json};
    use tokio::{
        io::{AsyncBufRead, AsyncWrite, AsyncWriteExt, BufReader},
        net::TcpListener,
    };

    fn profile(policy: &mut DashboardPolicy, app: &str) {
        policy.app_profiles.insert(
            app.into(),
            ManagedAppProfile {
                name: app.into(),
                aliases: vec![app.into()],
            },
        );
    }

    fn window(app: &str) -> Window {
        Window {
            id: WindowId::new(app),
            app_id: Some(app.into()),
            class: None,
            instance: None,
            desktop_app_id: None,
            title: None,
            pid: None,
            workspace: None,
            focused: false,
            minimized: None,
            floating: None,
            scratchpad: false,
            managed_hidden: false,
            backend_tag: None,
        }
    }

    async fn read_website_snapshot<R: AsyncBufRead + Unpin>(reader: &mut R) -> Value {
        let payload = tokio::time::timeout(Duration::from_secs(5), read_bounded_line(reader))
            .await
            .expect("browser should receive a website-rule snapshot")
            .unwrap();
        serde_json::from_slice(&payload).unwrap()
    }

    async fn acknowledge_website_snapshot<W: AsyncWrite + Unpin>(writer: &mut W, revision: u64) {
        let mut acknowledgement = serde_json::to_vec(&RuleAcknowledgement {
            version: WEBSITE_RULES_VERSION,
            revision,
            error: None,
        })
        .unwrap();
        acknowledgement.push(b'\n');
        writer.write_all(&acknowledgement).await.unwrap();
    }

    #[tokio::test]
    async fn daemon_persists_selected_timer_screen() {
        let directory = tempfile::tempdir().unwrap();
        let backend = Arc::new(MockBackend::new(vec![]));
        let mut daemon = Daemon::new(
            backend,
            DashboardPolicy::default(),
            directory.path().join("policy.json"),
            vec![],
        )
        .unwrap();
        let timer_path = directory.path().join("timer.json");
        daemon.timer_path = timer_path.clone();

        let view = daemon
            .timer_request(Some(TimerCommand::SelectView {
                view: TimerScreen::FocusMode,
            }))
            .await
            .unwrap();

        assert_eq!(view.selected_view, TimerScreen::FocusMode);
        assert_eq!(
            Timer::load(&timer_path)
                .unwrap()
                .view(Timestamp::now().as_millisecond())
                .selected_view,
            TimerScreen::FocusMode
        );
    }

    async fn next_website_evaluation(
        evaluations: &mut mpsc::Receiver<BudgetEvaluation>,
    ) -> BudgetEvaluation {
        tokio::time::timeout(Duration::from_secs(8), async {
            loop {
                let evaluation = evaluations
                    .recv()
                    .await
                    .expect("budget monitor should remain connected");
                if evaluation.kind == budget_monitor::BudgetKind::Websites {
                    return evaluation;
                }
            }
        })
        .await
        .expect("website budget monitor should produce an evaluation")
    }

    #[tokio::test]
    async fn daemon_owned_backend_serves_desktop_snapshot_and_focus_queries() {
        let directory = tempfile::tempdir().unwrap();
        let mut focused = window("firefox");
        focused.focused = true;
        let windows = vec![focused.clone(), window("editor")];
        let backend = Arc::new(MockBackend::new(windows.clone()));
        let mut daemon = Daemon::new(
            backend,
            DashboardPolicy::default(),
            directory.path().join("policy.json"),
            vec![],
        )
        .unwrap();

        for (id, command) in [(1, Command::DesktopWindows), (2, Command::DesktopFocused)] {
            let (responder, response) = oneshot::channel();
            let request = ServerRequest {
                request: Request {
                    version: PROTOCOL_VERSION,
                    id,
                    command,
                },
                responder,
            };
            assert!(!handle_request(request, &mut daemon, "http://127.0.0.1:0/").await);
            let reply = response.await.unwrap();
            match id {
                1 => {
                    let Some(ReplyData::DesktopWindows { windows: actual }) = reply.data else {
                        panic!("desktop snapshot reply should contain windows");
                    };
                    let mut actual_ids = actual
                        .iter()
                        .map(|window| window.id.to_string())
                        .collect::<Vec<_>>();
                    let mut expected_ids = windows
                        .iter()
                        .map(|window| window.id.to_string())
                        .collect::<Vec<_>>();
                    actual_ids.sort();
                    expected_ids.sort();
                    assert_eq!(actual_ids, expected_ids);
                }
                2 => assert!(matches!(
                    reply.data,
                    Some(ReplyData::DesktopFocused { window: Some(actual) }) if actual == focused
                )),
                _ => unreachable!(),
            }
        }
    }

    #[tokio::test]
    async fn reconnect_recovers_owned_windows_before_reapplying_active_restrictions() {
        let directory = tempfile::tempdir().unwrap();
        let original_backend = Arc::new(MockBackend::new(vec![]));
        let reconnected_backend = Arc::new(MockBackend::new(vec![window("firefox")]));
        reconnected_backend.set_recovery_result(1);
        let mut policy = DashboardPolicy::default();
        profile(&mut policy, "firefox");
        let mut daemon = Daemon::new(
            original_backend,
            policy,
            directory.path().join("policy.json"),
            vec![],
        )
        .unwrap();
        daemon.controller.block("firefox").await.unwrap();
        daemon
            .handle_desktop(DesktopEvent::Window(WindowEvent::BackendDisconnected))
            .await;
        assert!(!daemon.desktop_connected);

        let backend: Arc<dyn DesktopBackend> = reconnected_backend.clone();
        daemon
            .handle_desktop(DesktopEvent::Reconnected {
                backend,
                // This snapshot was taken before orphan recovery. The daemon
                // must query again after recovery before reconciling policy.
                windows: vec![],
            })
            .await;

        assert!(daemon.desktop_connected);
        assert_eq!(reconnected_backend.recovery_calls(), 1);
        let windows = reconnected_backend.list_windows().await.unwrap();
        assert!(windows[0].managed_hidden);
    }

    #[tokio::test]
    async fn site_only_focus_publishes_and_releases_browser_rules() {
        let directory = tempfile::tempdir().unwrap();
        let backend = Arc::new(MockBackend::new(vec![]));
        let mut policy = DashboardPolicy::default();
        policy.focus_sites.insert("example.com".into());
        let mut daemon = Daemon::new(
            backend,
            policy,
            directory.path().join("policy.json"),
            vec![],
        )
        .unwrap();

        daemon.set_focus(true).await.unwrap();
        assert_eq!(daemon.published_site_rules.rules()[0].host, "example.com");
        daemon.set_focus(false).await.unwrap();
        assert!(daemon.published_site_rules.rules().is_empty());
    }

    #[tokio::test]
    async fn activitywatch_daily_site_budget_streams_a_browser_block_rule_and_clear_over_ipc() {
        let directory = tempfile::tempdir().unwrap();
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base_url = format!("http://{}/", listener.local_addr().unwrap());
        let now = local_now();
        let day_start = crate::enforcement::budget::local_day_start(now.date()).unwrap();
        let timestamp = now
            .timestamp()
            .checked_sub(Duration::from_secs(90))
            .unwrap()
            .max(day_start.timestamp())
            .to_string();
        let activitywatch = Router::new()
            .route(
                "/api/0/info",
                get(|| async { Json(json!({"hostname": "test"})) }),
            )
            .route(
                "/api/0/buckets/",
                get(|| async {
                    Json(json!({
                        "window": {"type": "currentwindow", "hostname": "test"},
                        "afk": {"type": "afkstatus", "hostname": "test"},
                        "aw-watcher-web-brave_test": {"type": "web.tab.current", "hostname": "test"}
                    }))
                }),
            )
            .route(
                "/api/0/query/",
                post(move |Json(_query): Json<Value>| async move {
                    Json(json!([[{
                        "timestamp": timestamp,
                        "duration": 120,
                        "data": {"url": "https://news.example.org/article"}
                    }]]))
                }),
            );
        let activitywatch_task = tokio::spawn(async move {
            axum::serve(listener, activitywatch).await.unwrap();
        });
        let mut policy = DashboardPolicy::default();
        policy.settings.activitywatch.base_url = base_url;
        policy.daily_site_limits.insert("example.org".into(), 60);
        let mut daemon = Daemon::new(
            Arc::new(MockBackend::new(vec![])),
            policy,
            directory.path().join("policy.json"),
            vec![],
        )
        .unwrap();

        let (mut browser, server) = tokio::io::duplex(64 * 1024);
        let (requests, _request_rx) = mpsc::channel(1);
        let bridge = daemon.published_site_rules.clone();
        let server_task = tokio::spawn(serve_connection_with_site_rules(
            server,
            requests,
            bridge.clone(),
        ));
        let request = Request {
            version: PROTOCOL_VERSION,
            id: 1,
            command: IpcCommand::SubscribeWebsiteRules,
        };
        browser
            .write_all(&encode_request_frame(&request).unwrap())
            .await
            .unwrap();
        let mut browser = BufReader::new(browser);

        let initial = read_website_snapshot(&mut browser).await;
        assert_eq!(initial["rules"], serde_json::json!([]));
        acknowledge_website_snapshot(browser.get_mut(), initial["revision"].as_u64().unwrap())
            .await;

        let (evaluations, mut evaluation_rx) = mpsc::channel(1);
        let monitor_task = tokio::spawn(budget_monitor::monitor(
            daemon.budget_rules.subscribe(),
            evaluations,
        ));
        let reset = next_website_evaluation(&mut evaluation_rx).await;
        assert!(reset.blocked.is_none());
        daemon.apply_budget(reset).await.unwrap();
        let blocked = next_website_evaluation(&mut evaluation_rx).await;
        assert_eq!(
            blocked.blocked.as_ref().unwrap().as_ref().unwrap(),
            &BTreeSet::from(["example.org".to_owned()])
        );
        daemon.apply_budget(blocked).await.unwrap();
        let blocked = read_website_snapshot(&mut browser).await;
        assert_eq!(
            blocked["rules"],
            serde_json::json!([{"host":"example.org","reason":"daily_limit"}])
        );
        acknowledge_website_snapshot(browser.get_mut(), blocked["revision"].as_u64().unwrap())
            .await;

        let mut updated_policy = daemon.policy.clone();
        updated_policy.daily_site_limits.clear();
        daemon.save_policy(updated_policy).await.unwrap();
        let cleared_evaluation = next_website_evaluation(&mut evaluation_rx).await;
        assert_eq!(
            cleared_evaluation
                .blocked
                .as_ref()
                .unwrap()
                .as_ref()
                .unwrap(),
            &BTreeSet::new()
        );
        daemon.apply_budget(cleared_evaluation).await.unwrap();
        let cleared = read_website_snapshot(&mut browser).await;
        assert_eq!(cleared["rules"], serde_json::json!([]));

        monitor_task.abort();
        let _ = monitor_task.await;
        activitywatch_task.abort();
        let _ = activitywatch_task.await;
        drop(browser);
        tokio::time::timeout(Duration::from_secs(2), server_task)
            .await
            .expect("closed browser connection should stop the rule stream")
            .unwrap()
            .unwrap();
    }

    #[tokio::test]
    async fn manual_and_timed_focus_release_independently() {
        let directory = tempfile::tempdir().unwrap();
        let backend = Arc::new(MockBackend::new(vec![window("editor")]));
        let mut daemon = Daemon::new(
            backend.clone(),
            DashboardPolicy::default(),
            directory.path().join("policy.json"),
            vec![],
        )
        .unwrap();
        daemon.timer_path = directory.path().join("timer.json");
        daemon
            .timer_request(Some(TimerCommand::Start {
                mode: TimerMode::Focus,
            }))
            .await
            .unwrap();
        assert!(backend.close_requests().is_empty());
        let mut policy = daemon.policy.clone();
        profile(&mut policy, "editor");
        policy.focus_apps.insert("editor".into());
        daemon.save_policy(policy).await.unwrap();
        assert_eq!(backend.close_requests().len(), 1);
        assert!(daemon.publish_status().focus_enabled);
        daemon.set_focus(true).await.unwrap();
        daemon
            .timer_request(Some(TimerCommand::Pause))
            .await
            .unwrap();
        assert!(daemon.publish_status().focus_enabled);
        daemon
            .timer_request(Some(TimerCommand::Resume))
            .await
            .unwrap();
        daemon.set_focus(false).await.unwrap();
        assert!(daemon.publish_status().focus_enabled);
        daemon.timer_request(Some(TimerCommand::End)).await.unwrap();
        assert!(!daemon.publish_status().focus_enabled);
        assert!(daemon.controller.blocked_apps().is_empty());
        assert_eq!(backend.close_requests().len(), 1);
    }

    #[tokio::test]
    async fn focus_mode_timer_restricts_selected_apps_and_releases_on_end() {
        let directory = tempfile::tempdir().unwrap();
        let backend = Arc::new(MockBackend::new(vec![window("editor")]));
        let mut policy = DashboardPolicy::default();
        profile(&mut policy, "editor");
        policy.focus_apps.insert("editor".into());
        let mut daemon = Daemon::new(
            backend.clone(),
            policy,
            directory.path().join("policy.json"),
            vec![],
        )
        .unwrap();
        daemon.timer_path = directory.path().join("timer.json");

        daemon
            .timer_request(Some(TimerCommand::StartFocusMode))
            .await
            .unwrap();
        assert!(daemon.publish_status().focus_enabled);
        assert_eq!(backend.close_requests().len(), 1);

        daemon
            .timer_request(Some(TimerCommand::PauseFocusMode))
            .await
            .unwrap();
        assert!(!daemon.publish_status().focus_enabled);
        assert_eq!(backend.close_requests().len(), 1);

        // A new matching window remains usable while the session is paused.
        let mut opened_while_paused = window("editor-paused");
        opened_while_paused.app_id = Some("editor".into());
        backend.replace_windows(vec![opened_while_paused.clone()]);
        daemon
            .handle_desktop(DesktopEvent::Window(WindowEvent::Opened(
                opened_while_paused,
            )))
            .await;
        assert_eq!(backend.close_requests().len(), 1);

        daemon
            .timer_request(Some(TimerCommand::ResumeFocusMode))
            .await
            .unwrap();
        assert!(daemon.publish_status().focus_enabled);
        assert_eq!(backend.close_requests().len(), 2);
        daemon
            .timer_request(Some(TimerCommand::EndFocusMode))
            .await
            .unwrap();
        assert!(!daemon.publish_status().focus_enabled);
        assert_eq!(backend.close_requests().len(), 2);

        daemon
            .timer_request(Some(TimerCommand::StartFocusMode))
            .await
            .unwrap();
        assert!(daemon.publish_status().focus_enabled);
        daemon
            .timer_request(Some(TimerCommand::EndFocusMode))
            .await
            .unwrap();
        assert!(!daemon.publish_status().focus_enabled);
    }

    #[tokio::test]
    async fn daemon_retries_graceful_close_after_blocked_window_is_refocused() {
        let directory = tempfile::tempdir().unwrap();
        let firefox = window("firefox");
        let backend = Arc::new(MockBackend::new(vec![firefox.clone()]));
        let mut policy = DashboardPolicy::default();
        profile(&mut policy, "firefox");
        policy.focus_apps.insert("firefox".into());
        let mut daemon = Daemon::new(
            backend.clone(),
            policy,
            directory.path().join("policy.json"),
            vec![],
        )
        .unwrap();

        daemon.set_focus(true).await.unwrap();
        assert_eq!(backend.close_requests().len(), 1);

        daemon
            .handle_desktop(DesktopEvent::Window(WindowEvent::FocusChanged(Some(
                Window {
                    focused: true,
                    ..firefox.clone()
                },
            ))))
            .await;
        daemon
            .handle_desktop(DesktopEvent::Window(WindowEvent::FocusChanged(None)))
            .await;
        assert_eq!(backend.close_requests().len(), 1);

        daemon
            .handle_desktop(DesktopEvent::Window(WindowEvent::FocusChanged(Some(
                Window {
                    focused: true,
                    ..firefox
                },
            ))))
            .await;

        assert_eq!(backend.close_requests().len(), 2);
    }

    #[tokio::test]
    async fn ending_a_timed_focus_keeps_daily_limit_restrictions_active() {
        let directory = tempfile::tempdir().unwrap();
        let backend = Arc::new(MockBackend::new(vec![window("editor")]));
        let mut policy = DashboardPolicy::default();
        profile(&mut policy, "editor");
        policy.focus_apps.insert("editor".into());
        policy.daily_limits.insert("editor".into(), 3600);
        let mut daemon = Daemon::new(
            backend.clone(),
            policy,
            directory.path().join("policy.json"),
            vec![],
        )
        .unwrap();
        daemon.timer_path = directory.path().join("timer.json");
        daemon
            .controller
            .replace_reason_apps(BlockReason::Budget, &BTreeSet::from(["editor".into()]))
            .await
            .unwrap();

        daemon
            .timer_request(Some(TimerCommand::Start {
                mode: TimerMode::Focus,
            }))
            .await
            .unwrap();
        daemon.timer_request(Some(TimerCommand::End)).await.unwrap();

        assert_eq!(daemon.controller.blocked_apps(), ["editor"]);
        assert!(backend.list_windows().await.unwrap()[0].managed_hidden);
    }

    #[tokio::test]
    async fn opening_and_closing_a_window_updates_the_running_app_indicator() {
        let directory = tempfile::tempdir().unwrap();
        let backend = Arc::new(MockBackend::new(vec![]));
        let mut policy = DashboardPolicy::default();
        profile(&mut policy, "editor");
        let mut daemon = Daemon::new(
            backend.clone(),
            policy,
            directory.path().join("policy.json"),
            vec![],
        )
        .unwrap();
        let editor = window("editor");

        backend.replace_windows(vec![editor.clone()]);
        daemon
            .handle_desktop(DesktopEvent::Window(WindowEvent::Opened(editor.clone())))
            .await;
        assert!(
            daemon
                .published_status
                .borrow()
                .app_profiles
                .iter()
                .any(|app| app.key == "editor" && app.running)
        );

        backend.replace_windows(vec![]);
        daemon
            .handle_desktop(DesktopEvent::Window(WindowEvent::Closed(editor.id)))
            .await;
        assert!(
            daemon
                .published_status
                .borrow()
                .app_profiles
                .iter()
                .any(|app| app.key == "editor" && !app.running)
        );
    }

    #[tokio::test]
    async fn dashboard_key_edits_are_applied_to_the_current_server_only() {
        let directory = tempfile::tempdir().unwrap();
        let mut daemon = Daemon::new(
            Arc::new(MockBackend::new(vec![])),
            DashboardPolicy::default(),
            directory.path().join("policy.json"),
            vec![],
        )
        .unwrap();
        let original = "http://localhost:5600/";
        let other = "http://localhost:5601/";
        for (url, input, retain, expected) in [
            (original, Some("first"), false, Some("first")),
            (original, None, true, Some("first")),
            (original, Some("replacement"), true, Some("replacement")),
            (other, None, true, None),
            (other, Some("new"), false, Some("new")),
            (other, None, false, None),
        ] {
            let mut policy = daemon.policy.clone();
            policy.settings.activitywatch.base_url = url.into();
            policy.settings.activitywatch.api_key = input.map(String::from);
            let (responder, result) = oneshot::channel();
            let current_revision = daemon.published_policy.borrow().revision;
            daemon
                .handle_dashboard(DashboardOperation::SetPolicy {
                    policy: Box::new(policy),
                    retain_api_key: retain,
                    expected_revision: current_revision,
                    responder,
                })
                .await;
            result.await.unwrap().unwrap();
            assert_eq!(
                daemon.policy.settings.activitywatch.api_key.as_deref(),
                expected
            );
        }
    }

    #[tokio::test]
    async fn stale_budget_result_cannot_reinstate_a_removed_block() {
        let directory = tempfile::tempdir().unwrap();
        let backend = Arc::new(MockBackend::new(vec![window("firefox")]));
        let mut policy = DashboardPolicy::default();
        profile(&mut policy, "firefox");
        policy.daily_limits.insert("firefox".into(), 60);
        let mut daemon = Daemon::new(
            backend.clone(),
            policy,
            directory.path().join("policy.json"),
            vec![],
        )
        .unwrap();
        let initial_evaluation = || BudgetEvaluation {
            revision: 0,
            date: local_now().date(),
            kind: budget_monitor::BudgetKind::Apps,
            blocked: Some(Ok(BTreeSet::from(["firefox".into()]))),
        };
        daemon.apply_budget(initial_evaluation()).await.unwrap();
        assert!(backend.list_windows().await.unwrap()[0].managed_hidden);

        daemon
            .save_policy(DashboardPolicy::default())
            .await
            .unwrap();
        daemon.apply_budget(initial_evaluation()).await.unwrap();
        assert!(!backend.list_windows().await.unwrap()[0].managed_hidden);
        assert!(daemon.controller.blocked_apps().is_empty());
        assert!(
            !daemon
                .controller
                .policy_status()
                .unwrap()
                .budget_monitor_enabled
        );
    }

    #[tokio::test]
    async fn budget_query_failures_keep_blocks_and_a_queued_day_reset_survives_policy_edits() {
        let directory = tempfile::tempdir().unwrap();
        let backend = Arc::new(MockBackend::new(vec![window("firefox")]));
        let mut policy = DashboardPolicy::default();
        profile(&mut policy, "firefox");
        policy.daily_limits.insert("firefox".into(), 60);
        policy.daily_site_limits.insert("example.org".into(), 60);
        let mut daemon = Daemon::new(
            backend.clone(),
            policy,
            directory.path().join("policy.json"),
            vec![],
        )
        .unwrap();
        let date = local_now().date();

        daemon
            .apply_budget(BudgetEvaluation {
                revision: 0,
                date,
                kind: budget_monitor::BudgetKind::Apps,
                blocked: Some(Ok(BTreeSet::from(["firefox".into()]))),
            })
            .await
            .unwrap();
        daemon
            .apply_budget(BudgetEvaluation {
                revision: 0,
                date,
                kind: budget_monitor::BudgetKind::Websites,
                blocked: Some(Ok(BTreeSet::from(["example.org".into()]))),
            })
            .await
            .unwrap();

        let unavailable = || Error::ActivityWatchUnavailable("offline".into());
        for kind in [
            budget_monitor::BudgetKind::Apps,
            budget_monitor::BudgetKind::Websites,
        ] {
            daemon
                .apply_budget(BudgetEvaluation {
                    revision: 0,
                    date,
                    kind,
                    blocked: Some(Err(unavailable())),
                })
                .await
                .unwrap();
        }
        assert!(backend.list_windows().await.unwrap()[0].managed_hidden);
        assert!(daemon.site_budget_blocked.contains("example.org"));

        let mut updated_policy = daemon.policy.clone();
        updated_policy.settings.enforcement.restore_on_shutdown = false;
        daemon.save_policy(updated_policy).await.unwrap();

        for kind in [
            budget_monitor::BudgetKind::Apps,
            budget_monitor::BudgetKind::Websites,
        ] {
            daemon
                .apply_budget(BudgetEvaluation {
                    revision: 0,
                    date,
                    kind,
                    blocked: None,
                })
                .await
                .unwrap();
        }
        assert!(!backend.list_windows().await.unwrap()[0].managed_hidden);
        assert!(daemon.controller.blocked_apps().is_empty());
        assert!(daemon.site_budget_blocked.is_empty());
    }

    #[tokio::test]
    async fn failed_policy_save_never_requests_a_new_focus_close() {
        let directory = tempfile::tempdir().unwrap();
        let backend = Arc::new(MockBackend::new(vec![window("editor")]));
        let mut policy = DashboardPolicy::default();
        profile(&mut policy, "firefox");
        policy.focus_apps.insert("firefox".into());
        let mut daemon = Daemon::new(
            backend.clone(),
            policy.clone(),
            directory.path().into(),
            vec![],
        )
        .unwrap();
        daemon
            .controller
            .set_focus_enabled(true, &policy.focus_apps)
            .await
            .unwrap();

        let mut next = policy.clone();
        profile(&mut next, "editor");
        next.focus_apps.insert("editor".into());
        assert!(daemon.save_policy(next).await.is_err());
        assert!(backend.close_requests().is_empty());
        assert_eq!(daemon.policy, policy);
        assert_eq!(daemon.controller.blocked_apps(), ["firefox"]);
    }

    #[tokio::test]
    async fn refreshing_a_catalog_prunes_obsolete_rules_before_enforcing_new_identities() {
        let directory = tempfile::tempdir().unwrap();
        let backend = Arc::new(MockBackend::new(vec![]));
        let mut policy = DashboardPolicy::default();
        policy.settings.enforcement.restore_on_unblock = false;
        profile(&mut policy, "editor");
        policy.app_profiles.get_mut("editor").unwrap().aliases = vec!["shared".into()];
        policy.daily_limits.insert("editor".into(), 60);
        let mut daemon = Daemon::new(
            backend.clone(),
            policy,
            directory.path().join("policy.json"),
            vec![],
        )
        .unwrap();
        daemon
            .apply_budget(BudgetEvaluation {
                revision: 0,
                date: local_now().date(),
                kind: budget_monitor::BudgetKind::Apps,
                blocked: Some(Ok(BTreeSet::from(["editor".into()]))),
            })
            .await
            .unwrap();
        let windows = vec![window("editor")];
        backend.replace_windows(windows.clone());
        let catalog = ["editor", "other"]
            .into_iter()
            .map(|app| DiscoveredApplication {
                key: app.into(),
                name: app.into(),
                aliases: vec![app.into()],
                icon_path: None,
                installed: true,
                running: app == "editor",
                ambiguous: true,
                ambiguous_aliases: vec!["shared".into()],
            })
            .collect();

        daemon.refresh_catalog(catalog, windows).await.unwrap();

        assert!(daemon.policy.daily_limits.is_empty());
        assert!(daemon.controller.blocked_apps().is_empty());
        assert!(!backend.list_windows().await.unwrap()[0].managed_hidden);
    }
}
