use std::{
    fs::{self, File, OpenOptions},
    os::{
        fd::AsRawFd,
        unix::{
            fs::{FileTypeExt, MetadataExt, OpenOptionsExt, PermissionsExt},
            net::UnixStream as StdUnixStream,
        },
    },
    path::{Path, PathBuf},
};

use std::time::Duration;
use tokio::{
    io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, split},
    net::{UnixListener, UnixStream},
    sync::{broadcast, mpsc, oneshot},
    time::timeout,
};

use crate::{
    desktop::model::WindowEvent,
    error::{Error, Result},
    ipc::protocol::{
        Command, DesktopEventMessage, MAX_MESSAGE_BYTES, PROTOCOL_VERSION, Reply, ReplyData,
        Request, decode_request_frame, encode_reply_frame, read_bounded_line,
    },
    website::bridge::{RuleAcknowledgement, RuleSnapshot, VERSION, WebsiteBridge},
};

#[derive(Debug)]
pub struct BoundSocket {
    pub listener: UnixListener,
    path: PathBuf,
    _lock_file: File,
}

impl BoundSocket {
    pub(crate) fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for BoundSocket {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.path);
    }
}

pub struct ServerRequest {
    pub request: Request,
    pub responder: oneshot::Sender<Reply>,
}

pub fn socket_path() -> Result<PathBuf> {
    let runtime_dir = std::env::var_os("XDG_RUNTIME_DIR").map(PathBuf::from);
    let state_home = std::env::var_os("XDG_STATE_HOME").map(PathBuf::from);
    let home = std::env::var_os("HOME").map(PathBuf::from);
    resolve_socket_path(
        runtime_dir.as_deref(),
        state_home.as_deref(),
        home.as_deref(),
    )
}

fn resolve_socket_path(
    runtime_dir: Option<&Path>,
    state_home: Option<&Path>,
    home: Option<&Path>,
) -> Result<PathBuf> {
    if let Some(runtime_dir) = runtime_dir.filter(|path| path.is_absolute()) {
        return Ok(runtime_dir.join("aw-limiter/control.sock"));
    }
    let state_home = state_home
        .filter(|path| path.is_absolute())
        .map(Path::to_path_buf)
        .or_else(|| {
            home.filter(|path| path.is_absolute())
                .map(|path| path.join(".local/state"))
        })
        .ok_or_else(|| {
            Error::Config(
                "cannot determine daemon socket path: set XDG_RUNTIME_DIR, XDG_STATE_HOME, or an absolute HOME".into(),
            )
        })?;
    Ok(state_home.join("aw-limiter/runtime/control.sock"))
}

pub fn bind_control_socket() -> Result<BoundSocket> {
    bind_control_socket_at(&socket_path()?)
}

pub fn bind_control_socket_at(path: &Path) -> Result<BoundSocket> {
    if !path.is_absolute() {
        return Err(Error::Config("control socket path must be absolute".into()));
    }
    let file_name = path
        .file_name()
        .ok_or_else(|| Error::Protocol("socket path has no filename".into()))?;
    let parent = path
        .parent()
        .ok_or_else(|| Error::Protocol("socket path has no parent directory".into()))?;
    let path = secure_socket_parent(parent)?.join(file_name);

    let lock_path = path.with_extension("lock");
    let lock_file = OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .mode(0o600)
        .open(lock_path)?;
    let lock_result = unsafe { libc::flock(lock_file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) };
    if lock_result != 0 {
        return Err(Error::Backend(
            "another aw-limiter daemon already holds the runtime lock".into(),
        ));
    }

    match fs::symlink_metadata(&path) {
        Ok(metadata) => {
            if !metadata.file_type().is_socket() {
                return Err(Error::Protocol(format!(
                    "refusing to replace non-socket path {}",
                    path.display()
                )));
            }
            match StdUnixStream::connect(&path) {
                Ok(_) => {
                    return Err(Error::Backend(
                        "aw-limiter daemon is already running".into(),
                    ));
                }
                Err(error)
                    if matches!(
                        error.kind(),
                        std::io::ErrorKind::ConnectionRefused | std::io::ErrorKind::NotFound
                    ) =>
                {
                    fs::remove_file(&path)?
                }
                Err(error) => return Err(Error::Io(error)),
            }
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => return Err(Error::Io(error)),
    }

    let listener = UnixListener::bind(&path)?;
    fs::set_permissions(&path, fs::Permissions::from_mode(0o600))?;
    Ok(BoundSocket {
        listener,
        path: path.to_path_buf(),
        _lock_file: lock_file,
    })
}

fn secure_socket_parent(parent: &Path) -> Result<PathBuf> {
    fs::create_dir_all(parent)?;
    let metadata = fs::symlink_metadata(parent)?;
    if !metadata.file_type().is_dir() {
        return Err(Error::BackendUnavailable(format!(
            "runtime socket parent {} is not a real directory",
            parent.display()
        )));
    }
    if metadata.uid() != unsafe { libc::getuid() } {
        return Err(Error::BackendUnavailable(format!(
            "runtime socket parent {} is not owned by the current user",
            parent.display()
        )));
    }
    fs::set_permissions(parent, fs::Permissions::from_mode(0o700))?;

    // Bind through the canonical path after checking every ancestor. This
    // avoids a path swap through a custom XDG directory under a shared parent.
    let canonical_parent = fs::canonicalize(parent)?;
    let metadata = fs::symlink_metadata(&canonical_parent)?;
    if !metadata.file_type().is_dir() || metadata.uid() != unsafe { libc::getuid() } {
        return Err(Error::BackendUnavailable(format!(
            "runtime socket parent {} changed while it was being prepared",
            parent.display()
        )));
    }
    fs::set_permissions(&canonical_parent, fs::Permissions::from_mode(0o700))?;

    let mut ancestor = canonical_parent.as_path();
    loop {
        let metadata = fs::symlink_metadata(ancestor)?;
        let mode = metadata.permissions().mode();
        if mode & 0o022 != 0 && mode & 0o1000 == 0 {
            return Err(Error::BackendUnavailable(format!(
                "runtime socket ancestor {} is writable by other users without a sticky bit",
                ancestor.display()
            )));
        }
        if ancestor == Path::new("/") {
            break;
        }
        ancestor = ancestor.parent().unwrap_or(Path::new("/"));
    }
    Ok(canonical_parent)
}

#[cfg(test)]
mod socket_path_tests {
    use std::os::unix::fs::symlink;

    use super::*;

    #[test]
    fn socket_path_prefers_an_absolute_runtime_directory() {
        let path = resolve_socket_path(
            Some(Path::new("/run/user/1000")),
            Some(Path::new("/home/user/.local/state")),
            Some(Path::new("/home/user")),
        )
        .unwrap();
        assert_eq!(path, Path::new("/run/user/1000/aw-limiter/control.sock"));
    }

    #[test]
    fn socket_path_uses_private_state_fallback_without_runtime_directory() {
        let path = resolve_socket_path(
            Some(Path::new("relative-runtime")),
            None,
            Some(Path::new("/home/user")),
        )
        .unwrap();
        assert_eq!(
            path,
            Path::new("/home/user/.local/state/aw-limiter/runtime/control.sock")
        );
    }

    #[test]
    fn socket_path_requires_an_absolute_runtime_or_state_home() {
        let error = resolve_socket_path(
            None,
            Some(Path::new("relative-state")),
            Some(Path::new("relative-home")),
        )
        .expect_err("relative XDG paths and HOME must not produce a socket path");
        assert!(matches!(error, Error::Config(_)));
    }

    #[test]
    fn socket_binding_rejects_a_symlink_parent() {
        let directory = tempfile::tempdir().unwrap();
        let target = directory.path().join("target");
        let link = directory.path().join("linked");
        fs::create_dir(&target).unwrap();
        symlink(&target, &link).unwrap();
        let error = bind_control_socket_at(&link.join("control.sock"))
            .expect_err("socket parent symlinks must not be trusted");
        assert!(matches!(error, Error::BackendUnavailable(_)));
    }

    #[test]
    fn socket_binding_rejects_a_relative_path() {
        let error = bind_control_socket_at(Path::new("relative/control.sock"))
            .expect_err("socket paths must not be relative to the daemon's working directory");
        assert!(matches!(error, Error::Config(_)));
    }

    #[test]
    fn socket_binding_rejects_a_shared_writable_non_sticky_ancestor() {
        let directory = tempfile::tempdir().unwrap();
        let shared = directory.path().join("shared");
        fs::create_dir(&shared).unwrap();
        fs::set_permissions(&shared, fs::Permissions::from_mode(0o777)).unwrap();

        let error = bind_control_socket_at(&shared.join("aw-limiter/runtime/control.sock"))
            .expect_err("a shared writable ancestor could replace the socket directory");

        assert!(matches!(error, Error::BackendUnavailable(_)));
        assert!(error.to_string().contains("without a sticky bit"));
    }
}

pub async fn serve_connection(
    stream: UnixStream,
    requests: mpsc::Sender<ServerRequest>,
) -> Result<()> {
    serve_connection_inner(stream, requests, None, None).await
}

/// Serve control requests while the daemon is waiting for its desktop backend.
/// `Stop` is acknowledged immediately; all other commands receive an explicit
/// initializing error instead of connecting to an unserviced socket.
pub async fn serve_startup_connection<S: AsyncRead + AsyncWrite + Unpin>(
    stream: S,
) -> Result<bool> {
    let (read_half, mut write_half) = split(stream);
    let mut reader = tokio::io::BufReader::new(read_half);
    let frame = match timeout(Duration::from_secs(30), read_bounded_line(&mut reader)).await {
        Ok(Ok(frame)) => frame,
        Ok(Err(error)) => {
            let reply = Reply::failure_with_error(0, &error);
            write_half.write_all(&encode_reply_frame(&reply)?).await?;
            return Ok(false);
        }
        Err(_) => return Ok(false),
    };
    let request = match decode_request_frame(&frame) {
        Ok(request) => request,
        Err(error) => {
            let reply = Reply::failure_with_error(0, &error);
            write_half.write_all(&encode_reply_frame(&reply)?).await?;
            return Ok(false);
        }
    };
    let stopping = matches!(request.command, Command::Stop);
    let reply = if stopping {
        Reply::success(request.id, ReplyData::Stopping)
    } else {
        Reply::failure_with_error(
            request.id,
            &Error::BackendUnavailable("daemon is initializing its desktop backend".into()),
        )
    };
    write_half.write_all(&encode_reply_frame(&reply)?).await?;
    write_half.shutdown().await?;
    Ok(stopping)
}

pub async fn serve_connection_with_site_rules<S: AsyncRead + AsyncWrite + Unpin>(
    stream: S,
    requests: mpsc::Sender<ServerRequest>,
    rules: WebsiteBridge,
) -> Result<()> {
    serve_connection_inner(stream, requests, Some(rules), None).await
}

pub async fn serve_connection_with_streams<S: AsyncRead + AsyncWrite + Unpin>(
    stream: S,
    requests: mpsc::Sender<ServerRequest>,
    rules: WebsiteBridge,
    desktop_events: broadcast::Sender<WindowEvent>,
) -> Result<()> {
    serve_connection_inner(stream, requests, Some(rules), Some(desktop_events)).await
}

async fn serve_connection_inner<S: AsyncRead + AsyncWrite + Unpin>(
    stream: S,
    requests: mpsc::Sender<ServerRequest>,
    rules: Option<WebsiteBridge>,
    desktop_events: Option<broadcast::Sender<WindowEvent>>,
) -> Result<()> {
    let (read_half, mut write_half) = split(stream);
    let mut reader = tokio::io::BufReader::new(read_half);
    let frame = match timeout(Duration::from_secs(30), read_bounded_line(&mut reader)).await {
        Ok(Ok(frame)) => frame,
        Ok(Err(error)) => {
            let reply = Reply::failure_with_error(0, &error);
            write_half.write_all(&encode_reply_frame(&reply)?).await?;
            return Ok(());
        }
        Err(_) => return Ok(()),
    };
    let request = match decode_request_frame(&frame) {
        Ok(request) => request,
        Err(error) => {
            let reply = Reply::failure_with_error(0, &error);
            write_half.write_all(&encode_reply_frame(&reply)?).await?;
            return Ok(());
        }
    };
    if matches!(request.command, Command::SubscribeDesktopEvents) {
        let Some(desktop_events) = desktop_events else {
            let error =
                Error::UnsupportedOperation("desktop event subscription is unavailable".into());
            let reply = Reply::failure_with_error(request.id, &error);
            write_half.write_all(&encode_reply_frame(&reply)?).await?;
            return Ok(());
        };
        let mut events = desktop_events.subscribe();
        write_half
            .write_all(&encode_reply_frame(&Reply::success(
                request.id,
                ReplyData::DesktopEventSubscription,
            ))?)
            .await?;
        loop {
            tokio::select! {
                event = events.recv() => {
                    let message = match event {
                        Ok(event) => DesktopEventMessage::Event {
                            event: Box::new(event),
                        },
                        Err(broadcast::error::RecvError::Lagged(skipped)) => DesktopEventMessage::Lagged { skipped },
                        Err(broadcast::error::RecvError::Closed) => return Ok(()),
                    };
                    let mut frame = serde_json::to_vec(&message)?;
                    if frame.len() > MAX_MESSAGE_BYTES {
                        return Err(Error::Protocol(format!("desktop event exceeds {MAX_MESSAGE_BYTES} bytes")));
                    }
                    frame.push(b'\n');
                    write_half.write_all(&frame).await?;
                }
                input = reader.read_u8() => match input {
                    Err(error) if error.kind() == std::io::ErrorKind::UnexpectedEof => return Ok(()),
                    Err(error) => return Err(Error::Io(error)),
                    Ok(_) => return Err(Error::Protocol("unexpected data after desktop event subscription".into())),
                }
            }
        }
    }
    if matches!(request.command, Command::SubscribeWebsiteRules) {
        let Some(bridge) = rules else {
            let error =
                Error::UnsupportedOperation("website rule subscription is unavailable".into());
            let reply = Reply::failure_with_error(request.id, &error);
            write_half.write_all(&encode_reply_frame(&reply)?).await?;
            return Ok(());
        };
        let (mut rules, client) = bridge.subscribe();
        let latest = rules.clone();
        let send_rules = async {
            loop {
                let line = encode_website_rule_frame(&rules.borrow_and_update())?;
                write_half.write_all(&line).await?;
                if rules.changed().await.is_err() {
                    return Ok(());
                }
            }
        };
        let read_acknowledgements = async {
            loop {
                let frame = match read_bounded_line(&mut reader).await {
                    Ok(frame) => frame,
                    Err(Error::Io(error)) if error.kind() == std::io::ErrorKind::UnexpectedEof => {
                        return Ok(());
                    }
                    Err(error) => return Err(error),
                };
                let ack: RuleAcknowledgement = serde_json::from_slice(&frame)?;
                if ack.version != VERSION || ack.revision > latest.borrow().revision {
                    return Err(Error::Protocol(
                        "invalid website rule acknowledgement".into(),
                    ));
                }
                client.acknowledge(ack);
            }
        };
        return tokio::select! {
            result = send_rules => result,
            result = read_acknowledgements => result,
        };
    }
    let (responder, response) = oneshot::channel();
    if requests
        .send(ServerRequest {
            request: request.clone(),
            responder,
        })
        .await
        .is_err()
    {
        let error = Error::BackendUnavailable("daemon is shutting down".into());
        let reply = Reply::failure_with_error(request.id, &error);
        write_half.write_all(&encode_reply_frame(&reply)?).await?;
        return Ok(());
    }
    let reply = response.await.unwrap_or_else(|_| {
        Reply::failure_with_error(
            request.id,
            &Error::BackendUnavailable("daemon stopped before replying".into()),
        )
    });
    write_half.write_all(&encode_reply_frame(&reply)?).await?;
    write_half.shutdown().await?;
    Ok(())
}

pub fn protocol_version() -> u16 {
    PROTOCOL_VERSION
}

fn encode_website_rule_frame(snapshot: &RuleSnapshot) -> Result<Vec<u8>> {
    let mut frame = serde_json::to_vec(snapshot)?;
    if frame.len() > MAX_MESSAGE_BYTES {
        return Err(Error::Protocol(format!(
            "website rule snapshot exceeds {MAX_MESSAGE_BYTES} bytes"
        )));
    }
    frame.push(b'\n');
    Ok(frame)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        desktop::model::{Window, WindowEvent, WindowId},
        ipc::protocol::{
            Command, DesktopEventMessage, Request, decode_reply_frame, encode_request_frame,
        },
        website::{MAX_CONFIGURED_WEBSITES, WebsiteBlockRule},
    };

    fn maximum_legal_website_snapshot() -> RuleSnapshot {
        let rules = (0..MAX_CONFIGURED_WEBSITES)
            .map(|index| WebsiteBlockRule {
                host: format!(
                    "{}.{}.{}.x{index:0>60}",
                    "a".repeat(63),
                    "b".repeat(63),
                    "c".repeat(63)
                ),
                reason: "daily_limit,focus".into(),
            })
            .collect();
        RuleSnapshot {
            version: VERSION,
            revision: u64::MAX,
            rules,
        }
    }

    #[test]
    fn maximum_legal_website_snapshot_fits_both_stream_frames() {
        let frame = encode_website_rule_frame(&maximum_legal_website_snapshot()).unwrap();
        assert!(frame.len() <= MAX_MESSAGE_BYTES + 1);
        assert!(frame[..frame.len() - 1].len() <= MAX_MESSAGE_BYTES);
    }

    #[tokio::test]
    async fn startup_ipc_acknowledges_stop_and_rejects_other_commands_as_initializing() {
        let (mut client, server) = tokio::io::duplex(1024);
        let task = tokio::spawn(serve_startup_connection(server));
        let request = Request {
            version: PROTOCOL_VERSION,
            id: 17,
            command: Command::Stop,
        };
        client
            .write_all(&encode_request_frame(&request).unwrap())
            .await
            .unwrap();
        let reply = decode_reply_frame(&read_bounded_line(&mut client).await.unwrap()).unwrap();
        assert!(reply.ok);
        assert_eq!(reply.id, request.id);
        assert!(matches!(reply.data, Some(ReplyData::Stopping)));
        assert!(task.await.unwrap().unwrap());

        let (mut client, server) = tokio::io::duplex(1024);
        let task = tokio::spawn(serve_startup_connection(server));
        let request = Request {
            version: PROTOCOL_VERSION,
            id: 18,
            command: Command::Status,
        };
        client
            .write_all(&encode_request_frame(&request).unwrap())
            .await
            .unwrap();
        let reply = decode_reply_frame(&read_bounded_line(&mut client).await.unwrap()).unwrap();
        assert!(!reply.ok);
        assert_eq!(reply.id, request.id);
        assert!(reply.error.unwrap().contains("initializing"));
        assert!(!task.await.unwrap().unwrap());
    }

    #[test]
    fn oversized_website_snapshot_is_rejected_before_stream_write() {
        let mut snapshot = maximum_legal_website_snapshot();
        snapshot
            .rules
            .extend((0..MAX_CONFIGURED_WEBSITES).map(|_| WebsiteBlockRule {
                host: "a".repeat(253),
                reason: "daily_limit,focus".into(),
            }));
        let error = encode_website_rule_frame(&snapshot).unwrap_err();
        assert!(error.to_string().contains("website rule snapshot exceeds"));
    }

    #[tokio::test]
    async fn website_rule_subscription_sends_initial_state_and_updates() {
        let (mut client, server) = tokio::io::duplex(64 * 1024);
        let (requests, _receiver) = mpsc::channel(1);
        let rules = WebsiteBridge::default();
        let task = tokio::spawn(serve_connection_with_site_rules(
            server,
            requests,
            rules.clone(),
        ));
        let request = Request {
            version: PROTOCOL_VERSION,
            id: 1,
            command: Command::SubscribeWebsiteRules,
        };
        client
            .write_all(&encode_request_frame(&request).unwrap())
            .await
            .unwrap();
        let mut reader = tokio::io::BufReader::new(&mut client);
        let initial: serde_json::Value =
            serde_json::from_slice(&read_bounded_line(&mut reader).await.unwrap()).unwrap();
        assert_eq!(initial["rules"], serde_json::json!([]));
        rules.update(vec![WebsiteBlockRule {
            host: "example.com".into(),
            reason: "focus".into(),
        }]);
        let update: serde_json::Value =
            serde_json::from_slice(&read_bounded_line(&mut reader).await.unwrap()).unwrap();
        assert_eq!(update["rules"][0]["host"], "example.com");
        task.abort();
    }

    #[tokio::test]
    async fn website_rule_subscription_ends_when_client_closes() {
        let (mut client, server) = tokio::io::duplex(64 * 1024);
        let (requests, _receiver) = mpsc::channel(1);
        let rules = WebsiteBridge::default();
        let task = tokio::spawn(serve_connection_with_site_rules(
            server,
            requests,
            rules.clone(),
        ));
        let request = Request {
            version: PROTOCOL_VERSION,
            id: 1,
            command: Command::SubscribeWebsiteRules,
        };
        client
            .write_all(&encode_request_frame(&request).unwrap())
            .await
            .unwrap();
        let _snapshot = read_bounded_line(&mut client).await.unwrap();
        drop(client);
        tokio::time::timeout(Duration::from_secs(1), task)
            .await
            .expect("subscription should notice the closed peer")
            .unwrap()
            .unwrap();
        assert!(!rules.connected());
    }

    #[tokio::test]
    async fn daemon_desktop_event_subscription_acknowledges_and_streams_events() {
        let (mut client, server) = tokio::io::duplex(64 * 1024);
        let (requests, _receiver) = mpsc::channel(1);
        let (desktop_events, _) = broadcast::channel(4);
        let task = tokio::spawn(serve_connection_with_streams(
            server,
            requests,
            WebsiteBridge::default(),
            desktop_events.clone(),
        ));
        let request = Request {
            version: PROTOCOL_VERSION,
            id: 8,
            command: Command::SubscribeDesktopEvents,
        };
        client
            .write_all(&encode_request_frame(&request).unwrap())
            .await
            .unwrap();
        let mut reader = tokio::io::BufReader::new(&mut client);
        let ack = decode_reply_frame(&read_bounded_line(&mut reader).await.unwrap()).unwrap();
        assert_eq!(ack.id, request.id);
        assert!(matches!(
            ack.data,
            Some(ReplyData::DesktopEventSubscription)
        ));

        let window = Window {
            id: WindowId::new("kde:session:42"),
            app_id: Some("firefox".into()),
            class: None,
            instance: None,
            desktop_app_id: None,
            title: Some("Documentation".into()),
            pid: Some(42),
            workspace: Some("1".into()),
            focused: true,
            minimized: None,
            floating: None,
            scratchpad: false,
            managed_hidden: false,
            backend_tag: None,
        };
        desktop_events
            .send(WindowEvent::Opened(window.clone()))
            .unwrap();
        let event: DesktopEventMessage =
            serde_json::from_slice(&read_bounded_line(&mut reader).await.unwrap()).unwrap();
        assert_eq!(
            event,
            DesktopEventMessage::Event {
                event: Box::new(WindowEvent::Opened(window))
            }
        );

        drop(reader);
        drop(client);
        tokio::time::timeout(Duration::from_secs(1), task)
            .await
            .expect("watch server should notice the closed peer")
            .unwrap()
            .unwrap();
    }
}
