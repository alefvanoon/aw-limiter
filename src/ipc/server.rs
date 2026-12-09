use std::{
    fs::{self, File, OpenOptions},
    os::{
        fd::AsRawFd,
        unix::{
            fs::{FileTypeExt, OpenOptionsExt, PermissionsExt},
            net::UnixStream as StdUnixStream,
        },
    },
    path::{Path, PathBuf},
};

use std::time::Duration;
use tokio::{
    io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, split},
    net::{UnixListener, UnixStream},
    sync::watch,
    sync::{mpsc, oneshot},
    time::timeout,
};

use crate::{
    error::{Error, Result},
    ipc::protocol::{
        PROTOCOL_VERSION, Reply, Request, decode_request_frame, encode_reply_frame,
        read_bounded_line,
    },
    website::WebsiteBlockRule,
};

#[derive(Debug)]
pub struct BoundSocket {
    pub listener: UnixListener,
    path: PathBuf,
    _lock_file: File,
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

pub fn socket_path() -> PathBuf {
    let runtime_dir = std::env::var_os("XDG_RUNTIME_DIR")
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
        .unwrap_or_else(|| {
            std::env::temp_dir().join(format!("aw-limiter-{}", unsafe { libc::getuid() }))
        });
    runtime_dir.join("aw-limiter").join("control.sock")
}

pub fn bind_control_socket() -> Result<BoundSocket> {
    bind_control_socket_at(&socket_path())
}

pub fn bind_control_socket_at(path: &Path) -> Result<BoundSocket> {
    let parent = path
        .parent()
        .ok_or_else(|| Error::Protocol("socket path has no parent directory".into()))?;
    fs::create_dir_all(parent)?;
    fs::set_permissions(parent, fs::Permissions::from_mode(0o700))?;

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

    match fs::symlink_metadata(path) {
        Ok(metadata) => {
            if !metadata.file_type().is_socket() {
                return Err(Error::Protocol(format!(
                    "refusing to replace non-socket path {}",
                    path.display()
                )));
            }
            match StdUnixStream::connect(path) {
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
                    fs::remove_file(path)?
                }
                Err(error) => return Err(Error::Io(error)),
            }
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => return Err(Error::Io(error)),
    }

    let listener = UnixListener::bind(path)?;
    fs::set_permissions(path, fs::Permissions::from_mode(0o600))?;
    Ok(BoundSocket {
        listener,
        path: path.to_path_buf(),
        _lock_file: lock_file,
    })
}

pub async fn serve_connection(
    stream: UnixStream,
    requests: mpsc::Sender<ServerRequest>,
) -> Result<()> {
    serve_connection_inner(stream, requests, None).await
}

pub async fn serve_connection_with_site_rules<S: AsyncRead + AsyncWrite + Unpin>(
    stream: S,
    requests: mpsc::Sender<ServerRequest>,
    rules: watch::Sender<Vec<WebsiteBlockRule>>,
) -> Result<()> {
    serve_connection_inner(stream, requests, Some(rules)).await
}

async fn serve_connection_inner<S: AsyncRead + AsyncWrite + Unpin>(
    stream: S,
    requests: mpsc::Sender<ServerRequest>,
    mut rules: Option<watch::Sender<Vec<WebsiteBlockRule>>>,
) -> Result<()> {
    let (read_half, mut write_half) = split(stream);
    let mut reader = tokio::io::BufReader::new(read_half);
    let frame = match timeout(Duration::from_secs(30), read_bounded_line(&mut reader)).await {
        Ok(Ok(frame)) => frame,
        Ok(Err(error)) => {
            let reply = Reply::failure(0, error.to_string());
            write_half.write_all(&encode_reply_frame(&reply)?).await?;
            return Ok(());
        }
        Err(_) => return Ok(()),
    };
    let request = match decode_request_frame(&frame) {
        Ok(request) => request,
        Err(error) => {
            let reply = Reply::failure(0, error.to_string());
            write_half.write_all(&encode_reply_frame(&reply)?).await?;
            return Ok(());
        }
    };
    if matches!(
        request.command,
        crate::ipc::protocol::Command::SubscribeWebsiteRules
    ) {
        let Some(mut rules) = rules.take().map(|sender| sender.subscribe()) else {
            let reply = Reply::failure(request.id, "website rule subscription is unavailable");
            write_half.write_all(&encode_reply_frame(&reply)?).await?;
            return Ok(());
        };
        loop {
            let payload =
                serde_json::to_vec(&serde_json::json!({"version": 1, "rules": *rules.borrow()}))?;
            let mut line = payload;
            line.push(b'\n');
            write_half.write_all(&line).await?;
            let mut probe = [0; 1];
            tokio::select! {
                changed = rules.changed() => {
                    if changed.is_err() { break; }
                }
                read = reader.read(&mut probe) => {
                    match read {
                        Ok(0) => break,
                        Ok(_) => return Err(Error::Protocol("unexpected data on website rule subscription".into())),
                        Err(error) => return Err(Error::Io(error)),
                    }
                }
            }
        }
        return Ok(());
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
        let reply = Reply::failure(request.id, "daemon is shutting down");
        write_half.write_all(&encode_reply_frame(&reply)?).await?;
        return Ok(());
    }
    let reply = response
        .await
        .unwrap_or_else(|_| Reply::failure(request.id, "daemon stopped before replying"));
    write_half.write_all(&encode_reply_frame(&reply)?).await?;
    write_half.shutdown().await?;
    Ok(())
}

pub fn protocol_version() -> u16 {
    PROTOCOL_VERSION
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        ipc::protocol::{Command, Request, encode_request_frame},
        website::WebsiteBlockRule,
    };

    #[tokio::test]
    async fn website_rule_subscription_sends_initial_state_and_updates() {
        let (mut client, server) = tokio::io::duplex(64 * 1024);
        let (requests, _receiver) = mpsc::channel(1);
        let (rules, receiver) = watch::channel(Vec::new());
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
        rules.send_replace(vec![WebsiteBlockRule {
            host: "example.com".into(),
            reason: "focus".into(),
        }]);
        let update: serde_json::Value =
            serde_json::from_slice(&read_bounded_line(&mut reader).await.unwrap()).unwrap();
        assert_eq!(update["rules"][0]["host"], "example.com");
        task.abort();
        drop(receiver);
    }

    #[tokio::test]
    async fn website_rule_subscription_ends_when_client_closes() {
        let (mut client, server) = tokio::io::duplex(64 * 1024);
        let (requests, _receiver) = mpsc::channel(1);
        let (rules, receiver) = watch::channel(Vec::new());
        drop(receiver);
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
        assert_eq!(rules.receiver_count(), 0);
    }
}
