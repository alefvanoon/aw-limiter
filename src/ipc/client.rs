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
    send_to(&socket_path(), command).await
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
    if reply.id != id {
        return Err(Error::Protocol(format!(
            "response id {} does not match request id {id}",
            reply.id
        )));
    }
    if !reply.ok {
        return Err(Error::Protocol(
            reply
                .error
                .unwrap_or_else(|| "daemon rejected request".into()),
        ));
    }
    Ok(reply)
}
