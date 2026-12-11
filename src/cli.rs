use std::{
    collections::HashMap, env, fs, os::unix::net::UnixStream as StdUnixStream, path::PathBuf,
    str::FromStr, time::Duration,
};

use clap::{Args, Parser, Subcommand, ValueEnum};
use serde::Serialize;
use tokio::{
    io::{AsyncWriteExt, BufReader},
    net::UnixStream,
    time::timeout,
};
use tracing_subscriber::EnvFilter;

use crate::{
    activitywatch::{ActivityWatchClient, ActivityWatchStatus, AppUsage},
    daemon,
    dashboard::DashboardPolicy,
    desktop::{
        backend::DesktopBackend,
        capabilities::Capabilities,
        detection::{BackendKind, DetectionOptions, candidates_for_environment, detect_backend},
        model::Window,
    },
    error::{Error, Result},
    ipc::{
        client,
        protocol::{
            Command as IpcCommand, DesktopEventMessage, PROTOCOL_VERSION, Reply, ReplyData,
            Request, decode_reply_frame, encode_request_frame, read_bounded_line,
        },
        server::socket_path,
    },
};

const DESKTOP_WATCH_TIMEOUT: Duration = Duration::from_secs(5);

#[derive(Debug, Parser)]
#[command(
    name = "aw-limiter",
    version,
    about = "Cross-desktop application window limiter"
)]
pub struct Cli {
    #[command(subcommand)]
    command: TopCommand,
}

#[derive(Debug, Subcommand)]
enum TopCommand {
    /// Run the session daemon in the foreground.
    Daemon(DaemonArgs),
    /// Show the local dashboard URL served by the running daemon.
    Dashboard(JsonArgs),
    /// Inspect and control desktop windows.
    Desktop {
        #[command(subcommand)]
        command: DesktopCommand,
    },
    /// Show daemon and enforcement health.
    Status(JsonArgs),
    /// Diagnose configuration, desktop support, and daemon availability.
    Doctor(JsonArgs),
    /// Toggle or inspect application Focus mode.
    Focus {
        #[command(subcommand)]
        command: FocusCommand,
    },
    /// Read usage history from the local ActivityWatch server.
    Aw {
        #[command(subcommand)]
        command: AwCommand,
    },
    /// Install or diagnose the Brave website enforcement extension bridge.
    Browser {
        #[command(subcommand)]
        command: BrowserCommand,
    },
    /// Ask the daemon to shut down gracefully.
    Stop,
}

#[derive(Clone, Debug, Args)]
struct DaemonArgs {
    /// Select a desktop backend explicitly; auto detects the active session.
    #[arg(
        long,
        value_name = "BACKEND",
        value_parser = ["auto", "i3", "sway", "x11", "kde", "gnome", "hyprland"],
        default_value = "auto"
    )]
    backend: String,
}

#[derive(Debug, Subcommand)]
enum FocusCommand {
    /// Enable restrictions for the configured Focus applications.
    On(JsonArgs),
    /// Disable only Focus-mode restrictions.
    Off(JsonArgs),
    /// Show Focus and budget policy state.
    Status(JsonArgs),
}

#[derive(Debug, Subcommand)]
enum AwCommand {
    /// Check ActivityWatch and discover its window watcher bucket.
    Status(JsonArgs),
    /// Aggregate window watcher durations by application.
    Usage {
        /// RFC 3339 start timestamp, for example 2026-12-04T00:00:00Z.
        #[arg(long)]
        start: String,
        /// RFC 3339 end timestamp.
        #[arg(long)]
        end: String,
        /// Print machine-readable JSON.
        #[arg(long)]
        json: bool,
    },
}

#[derive(Debug, Subcommand)]
enum BrowserCommand {
    /// Register the native messaging host for a loaded Brave extension.
    Install {
        extension_id: String,
        #[arg(long, value_enum, default_value_t = BraveChannel::Stable)]
        channel: BraveChannel,
    },
}

#[derive(Clone, Copy, Debug, ValueEnum)]
enum BraveChannel {
    Stable,
    Beta,
    Nightly,
    Dev,
    Origin,
}

impl BraveChannel {
    fn directory(self) -> &'static str {
        match self {
            Self::Stable => "Brave-Browser",
            Self::Beta => "Brave-Browser-Beta",
            Self::Nightly => "Brave-Browser-Nightly",
            Self::Dev => "Brave-Browser-Dev",
            Self::Origin => "Brave-Origin",
        }
    }
}

#[derive(Debug, Subcommand)]
enum DesktopCommand {
    /// Detect and verify the active desktop backend.
    Detect(DetectArgs),
    /// List application windows.
    Windows(JsonArgs),
    /// Show the focused window.
    Focused(JsonArgs),
    /// Print desktop window events until interrupted.
    Watch,
    /// Continuously restrict an application through the daemon.
    Block { app: String },
    /// Remove an application restriction through the daemon.
    Unblock { app: String },
    /// List applications currently restricted by the daemon.
    Blocked(JsonArgs),
}

#[derive(Clone, Copy, Debug, Args)]
struct JsonArgs {
    /// Print machine-readable JSON.
    #[arg(long)]
    json: bool,
}

#[derive(Clone, Debug, Args)]
struct DetectArgs {
    /// Force a backend for this diagnostic command instead of automatic detection.
    #[arg(long, value_parser = ["auto", "i3", "sway", "x11", "kde", "gnome", "hyprland"])]
    backend: Option<String>,
    /// Print machine-readable JSON.
    #[arg(long)]
    json: bool,
}

#[derive(Serialize)]
struct DetectionReport {
    backend: String,
    kind: BackendKind,
    protocol: String,
    capabilities: Capabilities,
    healthy: bool,
}

#[derive(Serialize)]
struct StatusReport {
    backend: String,
    healthy: bool,
    protected: bool,
    capabilities: Capabilities,
    blocked: Vec<String>,
    focus_enabled: bool,
    focus_apps: Vec<String>,
    budget_monitor_enabled: bool,
    budget_monitor_healthy: bool,
    budget_blocked: Vec<String>,
}

#[derive(Serialize)]
struct PolicyStatusReport {
    focus_enabled: bool,
    focus_apps: Vec<String>,
    budget_monitor_enabled: bool,
    budget_monitor_healthy: bool,
    budget_blocked: Vec<String>,
}

#[derive(Serialize)]
struct BlockedReport {
    applications: Vec<String>,
}

#[derive(Serialize)]
struct DoctorReport {
    settings_path: String,
    settings_valid: bool,
    backend_candidates: Vec<BackendKind>,
    backend: Option<String>,
    capabilities: Option<Capabilities>,
    daemon_available: bool,
    activitywatch: Option<ActivityWatchStatus>,
    budget_limits_configured: bool,
    policy: Option<PolicyStatusReport>,
    problems: Vec<String>,
}

#[derive(Serialize)]
struct AwUsageReport {
    start: String,
    end: String,
    window_bucket: String,
    afk_bucket: String,
    applications: Vec<AppUsage>,
}

#[derive(Serialize)]
struct DashboardReport {
    url: String,
}

pub async fn run(cli: Cli) -> Result<()> {
    match cli.command {
        TopCommand::Daemon(args) => {
            init_logging()?;
            daemon::run_with_backend(BackendKind::from_str(&args.backend)?).await
        }
        TopCommand::Dashboard(args) => show_dashboard(args.json).await,
        TopCommand::Status(args) => show_status(args.json).await,
        TopCommand::Doctor(args) => doctor(args.json).await,
        TopCommand::Focus { command } => run_focus(command).await,
        TopCommand::Aw { command } => run_aw(command).await,
        TopCommand::Browser { command } => run_browser(command),
        TopCommand::Stop => {
            client::send(IpcCommand::Stop).await?;
            println!("daemon shutdown requested");
            Ok(())
        }
        TopCommand::Desktop { command } => run_desktop(command).await,
    }
}

fn run_browser(command: BrowserCommand) -> Result<()> {
    match command {
        BrowserCommand::Install {
            extension_id,
            channel,
        } => {
            let origin = format!("chrome-extension://{extension_id}/");
            if !crate::native_host::valid_extension_origin(&origin) {
                return Err(Error::Config(
                    "Brave extension ID must be exactly 32 letters from a through p".into(),
                ));
            }
            let executable = env::current_exe()?.with_file_name("aw-limiter-native-host");
            if !executable.is_file() {
                return Err(Error::Config(format!(
                    "native host binary was not found at {}; build all binaries with `cargo build --release --bins`",
                    executable.display()
                )));
            }
            let directory = crate::native_host::manifest_dir(channel.directory())?;
            fs::create_dir_all(&directory)?;
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                fs::set_permissions(&directory, fs::Permissions::from_mode(0o700))?;
            }
            let manifest = serde_json::json!({
                "name": "org.aw_limiter",
                "description": "aw-limiter website restriction bridge",
                "path": executable,
                "type": "stdio",
                "allowed_origins": [origin],
            });
            let path: PathBuf = directory.join("org.aw_limiter.json");
            let temporary = path.with_extension("json.tmp");
            let mut options = fs::OpenOptions::new();
            options.write(true).create(true).truncate(true);
            #[cfg(unix)]
            {
                use std::os::unix::fs::OpenOptionsExt;
                options.mode(0o600);
            }
            let mut file = options.open(&temporary)?;
            serde_json::to_writer_pretty(&mut file, &manifest)?;
            use std::io::Write;
            file.write_all(b"\n")?;
            file.sync_all()?;
            fs::rename(temporary, &path)?;
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                fs::set_permissions(&path, fs::Permissions::from_mode(0o600))?;
            }
            println!("Installed Brave native messaging host: {}", path.display());
            println!("Restart Brave after loading the aw-limiter extension.");
            Ok(())
        }
    }
}

async fn show_dashboard(json: bool) -> Result<()> {
    let reply = client::send(IpcCommand::DashboardUrl).await?;
    let url = match reply.data {
        Some(ReplyData::DashboardUrl { url }) => url,
        _ => {
            return Err(Error::Protocol(
                "daemon returned an unexpected dashboard URL response".into(),
            ));
        }
    };
    if json {
        print_json(&DashboardReport { url })?;
    } else {
        println!("aw-limiter dashboard: {url}");
        println!("Open this address in your browser.");
    }
    Ok(())
}

async fn run_focus(command: FocusCommand) -> Result<()> {
    let (active, json) = match command {
        FocusCommand::On(args) => (Some(true), args.json),
        FocusCommand::Off(args) => (Some(false), args.json),
        FocusCommand::Status(args) => (None, args.json),
    };
    let reply = match active {
        Some(enabled) => client::send(IpcCommand::SetFocus { enabled }).await?,
        None => client::send(IpcCommand::PolicyStatus).await?,
    };
    let report = policy_status_from_reply(reply)?;
    if json {
        print_json(&report)?;
    } else {
        print_policy_status(&report);
    }
    Ok(())
}

async fn run_aw(command: AwCommand) -> Result<()> {
    let policy = load_dashboard_policy()?;
    let client = ActivityWatchClient::new(&policy.settings.activitywatch)?;
    match command {
        AwCommand::Status(args) => {
            let status = client.status().await?;
            if args.json {
                print_json(&status)?;
            } else {
                print_aw_status(&status);
            }
            Ok(())
        }
        AwCommand::Usage { start, end, json } => {
            let (status, applications) = client.app_usage(&start, &end).await?;
            let report = AwUsageReport {
                start,
                end,
                window_bucket: status.window_bucket,
                afk_bucket: status.afk_bucket.ok_or_else(|| {
                    Error::ActivityWatchBucketNotFound(
                        "AFK watcher bucket is required for active-time totals".into(),
                    )
                })?,
                applications,
            };
            if json {
                print_json(&report)?;
            } else if report.applications.is_empty() {
                println!("No window usage found in the requested interval.");
            } else {
                println!(
                    "Active application usage from {} to {}:",
                    report.start, report.end
                );
                for usage in report.applications {
                    println!("{}\t{:.1}s", usage.app, usage.seconds);
                }
            }
            Ok(())
        }
    }
}

fn print_aw_status(status: &ActivityWatchStatus) {
    println!("ActivityWatch: available");
    println!("Server: {}", status.server_url);
    println!("Hostname: {}", status.hostname);
    println!("Version: {}", status.version);
    println!("Window bucket: {}", status.window_bucket);
    println!(
        "AFK bucket: {}",
        status.afk_bucket.as_deref().unwrap_or("not found")
    );
}

async fn run_desktop(command: DesktopCommand) -> Result<()> {
    match command {
        DesktopCommand::Detect(args) => {
            let requested = args
                .backend
                .as_deref()
                .map(BackendKind::from_str)
                .transpose()?;
            let report = match client::send(IpcCommand::Status).await {
                Ok(reply) => {
                    let daemon_report = detection_report_from_daemon(reply)?;
                    if should_probe_explicit_backend(requested, daemon_report.kind) {
                        let requested = requested.unwrap_or(BackendKind::Auto);
                        detection_report_from_backend(
                            detect_backend(DetectionOptions::current(requested)).await?,
                        )
                        .await?
                    } else {
                        daemon_report
                    }
                }
                Err(error) if can_fallback_to_direct_backend(&error) => {
                    detection_report_from_backend(
                        detect_backend(DetectionOptions::current(
                            requested.unwrap_or(BackendKind::Auto),
                        ))
                        .await?,
                    )
                    .await?
                }
                Err(error) => return Err(error),
            };
            if args.json {
                print_json(&report)?;
            } else {
                println!("Backend: {} ({})", report.backend, report.protocol);
                println!(
                    "Health: {}",
                    if report.healthy {
                        "healthy"
                    } else {
                        "unhealthy"
                    }
                );
                print_capabilities(report.capabilities);
            }
            Ok(())
        }
        DesktopCommand::Windows(args) => {
            let windows = match client::send(IpcCommand::DesktopWindows).await {
                Ok(reply) => match reply.data {
                    Some(ReplyData::DesktopWindows { windows }) => windows,
                    _ => return Err(unexpected_desktop_response("window list")),
                },
                Err(error) if can_fallback_to_direct_backend(&error) => {
                    let (_, backend) = connect_configured_backend().await?;
                    backend.list_windows().await?
                }
                Err(error) => return Err(error),
            };
            if args.json {
                print_json(&windows)?;
            } else if windows.is_empty() {
                println!("No application windows found.");
            } else {
                for window in windows {
                    print_window(&window);
                }
            }
            Ok(())
        }
        DesktopCommand::Focused(args) => {
            let window = match client::send(IpcCommand::DesktopFocused).await {
                Ok(reply) => match reply.data {
                    Some(ReplyData::DesktopFocused { window }) => window,
                    _ => return Err(unexpected_desktop_response("focused window")),
                },
                Err(error) if can_fallback_to_direct_backend(&error) => {
                    let (_, backend) = connect_configured_backend().await?;
                    backend.focused_window().await?
                }
                Err(error) => return Err(error),
            };
            if args.json {
                print_json(&window)?;
            } else if let Some(window) = window {
                print_window(&window);
            } else {
                println!("No focused application window.");
            }
            Ok(())
        }
        DesktopCommand::Watch => match connect_daemon_event_stream().await {
            Ok(mut reader) => watch_daemon_events(&mut reader).await,
            Err(error) if can_fallback_to_direct_backend(&error) => watch_direct_backend().await,
            Err(error) => Err(error),
        },
        DesktopCommand::Block { app } => {
            show_action_result(client::send(IpcCommand::Block { app }).await?, "restricted")
        }
        DesktopCommand::Unblock { app } => {
            show_action_result(client::send(IpcCommand::Unblock { app }).await?, "restored")
        }
        DesktopCommand::Blocked(args) => {
            let reply = client::send(IpcCommand::Blocked).await?;
            let applications = match reply.data {
                Some(ReplyData::Blocked { applications }) => applications,
                _ => {
                    return Err(Error::Protocol(
                        "daemon returned an unexpected blocked-applications response".into(),
                    ));
                }
            };
            if args.json {
                print_json(&BlockedReport { applications })?;
            } else if applications.is_empty() {
                println!("No applications are restricted.");
            } else {
                for application in applications {
                    println!("{application}");
                }
            }
            Ok(())
        }
    }
}

async fn connect_configured_backend() -> Result<(BackendKind, Box<dyn DesktopBackend>)> {
    let selected = detect_backend(DetectionOptions::current(BackendKind::Auto)).await?;
    selected.1.health_check().await?;
    Ok(selected)
}

async fn detection_report_from_backend(
    (kind, backend): (BackendKind, Box<dyn DesktopBackend>),
) -> Result<DetectionReport> {
    backend.health_check().await?;
    Ok(DetectionReport {
        backend: backend.name().to_owned(),
        kind,
        protocol: protocol_for(kind).into(),
        capabilities: backend.capabilities(),
        healthy: true,
    })
}

fn detection_report_from_daemon(reply: Reply) -> Result<DetectionReport> {
    let Some(ReplyData::Status {
        backend,
        healthy,
        capabilities,
        ..
    }) = reply.data
    else {
        return Err(unexpected_desktop_response("daemon desktop status"));
    };
    let kind = backend_kind_from_name(&backend)?;
    Ok(DetectionReport {
        backend,
        kind,
        protocol: protocol_for(kind).into(),
        capabilities,
        healthy,
    })
}

fn backend_kind_from_name(name: &str) -> Result<BackendKind> {
    let kind = if name.starts_with("KDE Plasma") {
        BackendKind::Kde
    } else {
        BackendKind::from_str(name)?
    };
    if kind == BackendKind::Auto {
        return Err(Error::Protocol(
            "daemon status did not include a selected desktop backend".into(),
        ));
    }
    Ok(kind)
}

fn should_probe_explicit_backend(requested: Option<BackendKind>, daemon_kind: BackendKind) -> bool {
    requested.is_some_and(|kind| kind != BackendKind::Auto && kind != daemon_kind)
}

fn unexpected_desktop_response(context: &str) -> Error {
    Error::Protocol(format!("daemon returned an unexpected {context} response"))
}

fn can_fallback_to_direct_backend(error: &Error) -> bool {
    let Error::DaemonUnavailable(path) = error else {
        return false;
    };
    // A failed IPC request can also mean a transient socket problem. Probe the
    // control socket before starting a second backend: a live daemon owns the
    // KWin D-Bus bridge and must remain the sole backend connection.
    StdUnixStream::connect(path).is_err()
}

async fn connect_daemon_event_stream() -> Result<tokio::io::BufReader<UnixStream>> {
    let path = socket_path();
    connect_daemon_event_stream_at(&path).await
}

async fn connect_daemon_event_stream_at(
    path: &std::path::Path,
) -> Result<tokio::io::BufReader<UnixStream>> {
    let mut stream = timeout(DESKTOP_WATCH_TIMEOUT, UnixStream::connect(path))
        .await
        .map_err(|_| Error::DaemonUnavailable(path.to_path_buf()))?
        .map_err(|_| Error::DaemonUnavailable(path.to_path_buf()))?;
    let request_id = 1;
    let frame = encode_request_frame(&Request {
        version: PROTOCOL_VERSION,
        id: request_id,
        command: IpcCommand::SubscribeDesktopEvents,
    })?;
    stream.write_all(&frame).await?;
    stream.flush().await?;

    let mut reader = BufReader::new(stream);
    let response = timeout(DESKTOP_WATCH_TIMEOUT, read_bounded_line(&mut reader))
        .await
        .map_err(|_| Error::Protocol("daemon did not acknowledge desktop event watch".into()))??;
    let reply = decode_reply_frame(&response)?;
    client::validate_reply_id(&reply, request_id)?;
    if !reply.ok {
        let message = reply
            .error
            .unwrap_or_else(|| "daemon rejected desktop event watch".into());
        return Err(match reply.error_code {
            Some(code) => code.into_error(message),
            None => Error::Remote(message),
        });
    }
    if !matches!(reply.data, Some(ReplyData::DesktopEventSubscription)) {
        return Err(unexpected_desktop_response("desktop event subscription"));
    }
    Ok(reader)
}

async fn watch_daemon_events(reader: &mut tokio::io::BufReader<UnixStream>) -> Result<()> {
    println!("Watching daemon desktop events; press Ctrl-C to stop.");
    let ctrl_c = tokio::signal::ctrl_c();
    tokio::pin!(ctrl_c);
    loop {
        tokio::select! {
            frame = read_bounded_line(reader) => {
                let frame = match frame {
                    Ok(frame) => frame,
                    Err(Error::Io(error)) if error.kind() == std::io::ErrorKind::UnexpectedEof => {
                        return Err(Error::BackendUnavailable("daemon desktop event stream closed".into()));
                    }
                    Err(error) => return Err(error),
                };
                let message: DesktopEventMessage = serde_json::from_slice(&frame)?;
                match message {
                    DesktopEventMessage::Event { event } => {
                        println!("{}", serde_json::to_string(&event)?);
                    }
                    DesktopEventMessage::Lagged { skipped } => {
                        eprintln!("Warning: skipped {skipped} desktop event(s) while the client was behind.");
                    }
                }
            }
            signal = &mut ctrl_c => {
                signal.map_err(|error| Error::Backend(format!("failed to listen for Ctrl-C: {error}")))?;
                return Ok(());
            }
        }
    }
}

async fn watch_direct_backend() -> Result<()> {
    let (_, backend) = connect_configured_backend().await?;
    let mut events = backend.subscribe().await?;
    println!(
        "Watching {} window events; press Ctrl-C to stop.",
        backend.name()
    );
    loop {
        tokio::select! {
            event = events.recv() => match event {
                Some(event) => println!("{}", serde_json::to_string(&event)?),
                None => return Err(Error::BackendUnavailable("desktop event stream closed".into())),
            },
            signal = tokio::signal::ctrl_c() => {
                signal.map_err(|error| Error::Backend(format!("failed to listen for Ctrl-C: {error}")))?;
                return Ok(());
            }
        }
    }
}

async fn show_status(json: bool) -> Result<()> {
    let reply = client::send(IpcCommand::Status).await?;
    let (backend, healthy, protected, capabilities, blocked) = match reply.data {
        Some(ReplyData::Status {
            backend,
            healthy,
            capabilities,
            blocked,
        }) => (
            backend,
            healthy,
            healthy
                && capabilities.list_windows
                && capabilities.window_events
                && capabilities.restore
                && capabilities.can_restrict(),
            capabilities,
            blocked,
        ),
        _ => {
            return Err(Error::Protocol(
                "daemon returned an unexpected status response".into(),
            ));
        }
    };
    let policy = policy_status_from_reply(client::send(IpcCommand::PolicyStatus).await?)?;
    let report = StatusReport {
        backend,
        healthy,
        protected,
        capabilities,
        blocked,
        focus_enabled: policy.focus_enabled,
        focus_apps: policy.focus_apps,
        budget_monitor_enabled: policy.budget_monitor_enabled,
        budget_monitor_healthy: policy.budget_monitor_healthy,
        budget_blocked: policy.budget_blocked,
    };
    if json {
        print_json(&report)?;
    } else {
        println!("Daemon: running");
        println!(
            "Backend: {} ({})",
            report.backend,
            if report.healthy {
                "healthy"
            } else {
                "unhealthy"
            }
        );
        println!(
            "Enforcement: {}",
            if report.protected {
                "available"
            } else {
                "unavailable"
            }
        );
        println!("Restricted applications: {}", report.blocked.len());
        print_policy_status(&PolicyStatusReport {
            focus_enabled: report.focus_enabled,
            focus_apps: report.focus_apps.clone(),
            budget_monitor_enabled: report.budget_monitor_enabled,
            budget_monitor_healthy: report.budget_monitor_healthy,
            budget_blocked: report.budget_blocked.clone(),
        });
        print_capabilities(report.capabilities);
    }
    if !report.healthy {
        return Err(Error::BackendUnavailable(
            "selected desktop backend is unhealthy".into(),
        ));
    }
    if !report.protected {
        return Err(Error::UnsupportedOperation(
            "selected backend cannot continuously restrict and restore windows".into(),
        ));
    }
    if report.budget_monitor_enabled && !report.budget_monitor_healthy {
        return Err(Error::ActivityWatchUnavailable(
            "the ActivityWatch budget monitor is unhealthy; budget restrictions may be stale"
                .into(),
        ));
    }
    Ok(())
}

fn policy_status_from_reply(reply: crate::ipc::protocol::Reply) -> Result<PolicyStatusReport> {
    match reply.data {
        Some(ReplyData::PolicyStatus {
            focus_enabled,
            focus_apps,
            budget_monitor_enabled,
            budget_monitor_healthy,
            budget_blocked,
        }) => Ok(PolicyStatusReport {
            focus_enabled,
            focus_apps,
            budget_monitor_enabled,
            budget_monitor_healthy,
            budget_blocked,
        }),
        _ => Err(Error::Protocol(
            "daemon returned an unexpected policy-status response".into(),
        )),
    }
}

fn print_policy_status(report: &PolicyStatusReport) {
    println!(
        "Focus mode: {}",
        if report.focus_enabled { "on" } else { "off" }
    );
    println!(
        "Focus applications: {}",
        if report.focus_apps.is_empty() {
            "none".into()
        } else {
            report.focus_apps.join(", ")
        }
    );
    let monitor = match (report.budget_monitor_enabled, report.budget_monitor_healthy) {
        (false, _) => "disabled",
        (true, true) => "healthy",
        (true, false) => "unhealthy",
    };
    println!("AW budget monitor: {monitor}");
    println!(
        "Apps blocked by AW budget: {}",
        if report.budget_blocked.is_empty() {
            "none".into()
        } else {
            report.budget_blocked.join(", ")
        }
    );
}

async fn doctor(json: bool) -> Result<()> {
    let policy = load_dashboard_policy()?;
    let requested = BackendKind::Auto;
    let environment = env::vars().collect::<HashMap<_, _>>();
    let candidates = candidates_for_environment(&environment);
    let mut problems = Vec::new();
    let (backend_name, capabilities) = match detect_backend(DetectionOptions {
        requested,
        environment,
    })
    .await
    {
        Ok((kind, backend)) => match backend.health_check().await {
            Ok(()) => (
                Some(format!("{} ({})", backend.name(), kind.as_str())),
                Some(backend.capabilities()),
            ),
            Err(error) => {
                problems.push(error.to_string());
                (
                    Some(backend.name().to_owned()),
                    Some(backend.capabilities()),
                )
            }
        },
        Err(error) => {
            problems.push(error.to_string());
            (None, None)
        }
    };
    let daemon_available = match client::send(IpcCommand::Status).await {
        Ok(_) => true,
        Err(error) => {
            problems.push(error.to_string());
            false
        }
    };
    let budget_limits_configured = !policy.daily_limits.is_empty();
    let activitywatch = if budget_limits_configured {
        let activitywatch_client = ActivityWatchClient::new(&policy.settings.activitywatch);
        match activitywatch_client {
            Ok(activitywatch_client) => match activitywatch_client.status().await {
                Ok(status) if status.afk_bucket.is_some() => Some(status),
                Ok(_) => {
                    problems.push(
                        "ActivityWatch has no AFK watcher bucket; active-time budgets cannot run"
                            .into(),
                    );
                    None
                }
                Err(error) => {
                    problems.push(format!("ActivityWatch is unavailable for budgets: {error}"));
                    None
                }
            },
            Err(error) => {
                problems.push(format!("ActivityWatch is unavailable for budgets: {error}"));
                None
            }
        }
    } else {
        None
    };
    let policy = if daemon_available {
        match client::send(IpcCommand::PolicyStatus).await {
            Ok(reply) => match policy_status_from_reply(reply) {
                Ok(policy) => {
                    if policy.budget_monitor_enabled && !policy.budget_monitor_healthy {
                        problems
                            .push("the daemon's ActivityWatch budget monitor is unhealthy".into());
                    }
                    Some(policy)
                }
                Err(error) => {
                    problems.push(error.to_string());
                    None
                }
            },
            Err(error) => {
                problems.push(error.to_string());
                None
            }
        }
    } else {
        None
    };
    if capabilities.is_some_and(|caps| {
        !caps.list_windows || !caps.can_restrict() || !caps.restore || !caps.window_events
    }) {
        problems
            .push("selected backend lacks one or more continuous enforcement capabilities".into());
    }
    let report = DoctorReport {
        settings_path: DashboardPolicy::path().display().to_string(),
        settings_valid: true,
        backend_candidates: candidates,
        backend: backend_name,
        capabilities,
        daemon_available,
        activitywatch,
        budget_limits_configured,
        policy,
        problems: problems.clone(),
    };
    if json {
        print_json(&report)?;
    } else {
        println!("Dashboard settings: valid ({})", report.settings_path);
        println!(
            "Backend candidates: {}",
            if report.backend_candidates.is_empty() {
                "none".into()
            } else {
                report
                    .backend_candidates
                    .iter()
                    .map(|kind| kind.as_str())
                    .collect::<Vec<_>>()
                    .join(", ")
            }
        );
        println!(
            "Backend: {}",
            report.backend.as_deref().unwrap_or("unavailable")
        );
        println!(
            "Daemon: {}",
            if report.daemon_available {
                "available"
            } else {
                "not running"
            }
        );
        if let Some(capabilities) = report.capabilities {
            print_capabilities(capabilities);
        }
        if report.budget_limits_configured {
            match &report.activitywatch {
                Some(status) => println!(
                    "ActivityWatch: available (window bucket {}, AFK bucket {})",
                    status.window_bucket,
                    status.afk_bucket.as_deref().unwrap_or("not found")
                ),
                None => println!("ActivityWatch: unavailable for active-time budgets"),
            }
        } else {
            println!("ActivityWatch budgets: not configured");
        }
        if let Some(policy) = &report.policy {
            print_policy_status(policy);
        }
        for problem in &report.problems {
            eprintln!("Problem: {problem}");
        }
    }
    if problems.is_empty() {
        Ok(())
    } else {
        Err(Error::BackendUnavailable(problems.join("; ")))
    }
}

fn show_action_result(reply: crate::ipc::protocol::Reply, action: &str) -> Result<()> {
    match reply.data {
        Some(ReplyData::Restricted { count }) => {
            println!("Restriction active; {count} existing window(s) affected.")
        }
        Some(ReplyData::Restored { count }) => {
            println!("Restriction removed; {count} window(s) restored.")
        }
        _ => {
            return Err(Error::Protocol(format!(
                "daemon returned an unexpected {action} response"
            )));
        }
    }
    Ok(())
}

fn init_logging() -> Result<()> {
    let filter = EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info"));
    tracing_subscriber::fmt()
        .with_env_filter(filter)
        .try_init()
        .map_err(|error| Error::Backend(format!("could not initialize logging: {error}")))
}

fn load_dashboard_policy() -> Result<DashboardPolicy> {
    let policy =
        DashboardPolicy::load_or_seed(&DashboardPolicy::path(), DashboardPolicy::default())?;
    policy.validate_settings()?;
    Ok(policy)
}

fn protocol_for(kind: BackendKind) -> &'static str {
    match kind {
        BackendKind::I3 | BackendKind::X11 => "x11",
        BackendKind::Sway | BackendKind::Hyprland => "wayland",
        BackendKind::Gnome | BackendKind::Kde => match env::var("XDG_SESSION_TYPE")
            .unwrap_or_default()
            .to_lowercase()
            .as_str()
        {
            "x11" => "x11",
            "wayland" => "wayland",
            _ => "unknown",
        },
        BackendKind::Auto => "unknown",
    }
}

fn print_capabilities(capabilities: Capabilities) {
    println!(
        "Capabilities: windows={}, focus={}, events={}, hide={}, minimize={}, close={}, restore={}",
        capabilities.list_windows,
        capabilities.focused_window,
        capabilities.window_events,
        capabilities.hide,
        capabilities.minimize,
        capabilities.close,
        capabilities.restore
    );
}

fn print_window(window: &Window) {
    let identity = window
        .app_id
        .as_deref()
        .or(window.desktop_app_id.as_deref())
        .or(window.class.as_deref())
        .or(window.instance.as_deref())
        .unwrap_or("unknown application");
    println!(
        "{}  {}  {}{}",
        window.id,
        identity,
        window.title.as_deref().unwrap_or("(untitled)"),
        if window.focused { "  [focused]" } else { "" }
    );
}

fn print_json(value: &impl Serialize) -> Result<()> {
    println!("{}", serde_json::to_string_pretty(value)?);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::{io::AsyncWriteExt, net::UnixListener};

    #[test]
    fn daemon_backend_defaults_to_automatic_detection() {
        let cli = Cli::try_parse_from(["aw-limiter", "daemon"])
            .expect("daemon without an override should parse");
        let TopCommand::Daemon(args) = cli.command else {
            panic!("expected daemon command");
        };

        assert_eq!(args.backend, BackendKind::Auto.as_str());
    }

    #[test]
    fn desktop_detection_uses_the_running_daemons_kde_backend() {
        let reply = Reply::success(
            1,
            ReplyData::Status {
                backend: "KDE Plasma 6 (KWin script bridge)".into(),
                healthy: true,
                capabilities: Capabilities {
                    list_windows: true,
                    focused_window: true,
                    window_events: true,
                    hide: false,
                    minimize: true,
                    restore: true,
                    close: true,
                },
                blocked: vec![],
            },
        );

        let report = detection_report_from_daemon(reply).unwrap();

        assert_eq!(report.kind, BackendKind::Kde);
        assert_eq!(report.backend, "KDE Plasma 6 (KWin script bridge)");
        assert!(report.healthy);
        assert!(report.capabilities.window_events);
    }

    #[test]
    fn explicit_desktop_detection_only_uses_the_daemon_when_it_matches() {
        assert!(!should_probe_explicit_backend(None, BackendKind::Kde));
        assert!(!should_probe_explicit_backend(
            Some(BackendKind::Auto),
            BackendKind::Kde
        ));
        assert!(!should_probe_explicit_backend(
            Some(BackendKind::Kde),
            BackendKind::Kde
        ));
        assert!(should_probe_explicit_backend(
            Some(BackendKind::X11),
            BackendKind::Kde
        ));
    }

    #[test]
    fn direct_backend_fallback_is_disabled_while_the_daemon_socket_is_live() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("control.sock");
        let _listener = std::os::unix::net::UnixListener::bind(&path).unwrap();

        assert!(!can_fallback_to_direct_backend(&Error::DaemonUnavailable(
            path
        )));
    }

    #[test]
    fn direct_backend_fallback_is_allowed_when_the_daemon_socket_is_absent() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("control.sock");

        assert!(can_fallback_to_direct_backend(&Error::DaemonUnavailable(
            path
        )));
    }

    #[tokio::test]
    async fn watch_on_legacy_daemon_explains_that_restart_is_required() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("control.sock");
        let listener = UnixListener::bind(&path).unwrap();
        let server = tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.unwrap();
            let mut reader = BufReader::new(&mut stream);
            let _request = read_bounded_line(&mut reader).await.unwrap();
            drop(reader);
            stream
                .write_all(br#"{"version":1,"id":0,"ok":false,"error":"unknown command"}"#)
                .await
                .unwrap();
            stream.write_all(b"\n").await.unwrap();
        });

        let error = connect_daemon_event_stream_at(&path)
            .await
            .expect_err("an old daemon cannot decode desktop event watch");
        assert!(
            matches!(&error, Error::Protocol(message) if message.contains("restart it with the installed aw-limiter version")),
            "got {error}"
        );
        server.await.unwrap();
    }
}
