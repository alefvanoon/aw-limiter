use std::{
    path::Path,
    sync::atomic::{AtomicU64, Ordering},
    time::Duration,
};

use tokio::{io::AsyncWriteExt, net::UnixStream, time::timeout};

use crate::{
    error::{Error, Result},
    ipc::{
        protocol::{
            Command, PROTOCOL_VERSION, Request, decode_reply_frame, encode_request_frame,
            read_bounded_line,
        },
        server::socket_path,
    },
};

static NEXT_REQUEST_ID: AtomicU64 = AtomicU64::new(1);
const IPC_TIMEOUT: Duration = Duration::from_secs(5);

pub async fn send(command: Command) -> Result<crate::ipc::protocol::Reply> {
    let path = socket_path()?;
    send_to(&path, command).await
}

pub async fn send_to(path: &Path, command: Command) -> Result<crate::ipc::protocol::Reply> {
    let id = NEXT_REQUEST_ID.fetch_add(1, Ordering::Relaxed);
    let request = Request {
        version: PROTOCOL_VERSION,
        id,
        command,
    };
    let frame = encode_request_frame(&request)?;
    let mut stream = timeout(IPC_TIMEOUT, UnixStream::connect(path))
        .await
        .map_err(|_| Error::DaemonUnavailable(path.to_path_buf()))?
        .map_err(|_| Error::DaemonUnavailable(path.to_path_buf()))?;
    stream.write_all(&frame).await?;
    stream.flush().await?;
    let mut reader = tokio::io::BufReader::new(stream);
    let response = timeout(IPC_TIMEOUT, read_bounded_line(&mut reader))
        .await
        .map_err(|_| Error::Protocol("daemon response timed out".into()))??;
    let reply = decode_reply_frame(&response)?;
    validate_reply_id(&reply, id)?;
    if !reply.ok {
        let message = reply
            .error
            .unwrap_or_else(|| "daemon rejected request".into());
        return Err(match reply.error_code {
            Some(code) => code.into_error(message),
            None => Error::Remote(message),
        });
    }
    Ok(reply)
}

pub(crate) fn validate_reply_id(
    reply: &crate::ipc::protocol::Reply,
    expected_id: u64,
) -> Result<()> {
    if reply.id == 0 {
        return Err(Error::Protocol(
            "the running daemon could not decode this command; restart it with the installed aw-limiter version".into(),
        ));
    }
    if reply.id != expected_id {
        return Err(Error::Protocol(format!(
            "response id {} does not match request id {expected_id}",
            reply.id
        )));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use tokio::{
        io::{AsyncWriteExt, BufReader},
        net::UnixListener,
    };

    use super::*;
    use crate::ipc::protocol::{
        Reply, decode_request_frame, encode_reply_frame, read_bounded_line,
    };

    #[tokio::test]
    async fn remote_unsupported_operation_keeps_its_typed_error() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("control.sock");
        let listener = UnixListener::bind(&path).unwrap();
        let server = tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.unwrap();
            let mut reader = BufReader::new(&mut stream);
            let request =
                decode_request_frame(&read_bounded_line(&mut reader).await.unwrap()).unwrap();
            drop(reader);
            let error = Error::UnsupportedOperation("minimize is unavailable".into());
            let reply = Reply::failure_with_error(request.id, &error);
            stream
                .write_all(&encode_reply_frame(&reply).unwrap())
                .await
                .unwrap();
        });

        let error = send_to(&path, Command::Block { app: "chat".into() })
            .await
            .expect_err("daemon rejection should be returned to the CLI");
        assert!(
            matches!(error, Error::UnsupportedOperation(message) if message == "minimize is unavailable")
        );
        server.await.unwrap();
    }

    #[tokio::test]
    async fn legacy_failure_without_error_code_remains_readable() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("control.sock");
        let listener = UnixListener::bind(&path).unwrap();
        let server = tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.unwrap();
            let mut reader = BufReader::new(&mut stream);
            let request =
                decode_request_frame(&read_bounded_line(&mut reader).await.unwrap()).unwrap();
            drop(reader);
            let reply = serde_json::json!({
                "version": PROTOCOL_VERSION,
                "id": request.id,
                "ok": false,
                "error": "legacy daemon error"
            });
            stream
                .write_all(&[serde_json::to_vec(&reply).unwrap(), vec![b'\n']].concat())
                .await
                .unwrap();
        });

        let error = send_to(&path, Command::PolicyStatus)
            .await
            .expect_err("legacy daemon rejection should remain an error");
        assert!(matches!(error, Error::Remote(message) if message == "legacy daemon error"));
        server.await.unwrap();
    }

    #[tokio::test]
    async fn legacy_daemon_decode_failure_explains_that_restart_is_required() {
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

        let error = send_to(&path, Command::DesktopWindows)
            .await
            .expect_err("an old daemon cannot decode newer desktop commands");
        assert!(
            matches!(&error, Error::Protocol(message) if message.contains("restart it with the installed aw-limiter version")),
            "got {error}"
        );
        server.await.unwrap();
    }
}
