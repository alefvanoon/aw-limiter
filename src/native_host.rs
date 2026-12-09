use std::{io, path::PathBuf};

use serde::{Deserialize, Serialize};
use tokio::{
    io::{AsyncRead, AsyncReadExt, AsyncWriteExt},
    net::UnixStream,
};

use crate::{
    error::{Error, Result},
    ipc::{
        protocol::{Command, PROTOCOL_VERSION, Request, encode_request_frame},
        server::socket_path,
    },
    website::WebsiteBlockRule,
};

const MAX_FRAME: usize = 64 * 1024;

#[derive(Deserialize, Serialize)]
struct RuleSnapshot {
    version: u16,
    rules: Vec<WebsiteBlockRule>,
}

pub fn manifest_dir() -> Result<PathBuf> {
    let config = std::env::var_os("HOME")
        .map(|home| PathBuf::from(home).join(".config"))
        .unwrap_or_else(|| PathBuf::from(".config"));
    Ok(config.join("BraveSoftware/Brave-Browser/NativeMessagingHosts"))
}

pub fn valid_extension_origin(origin: &str) -> bool {
    let Some(id) = origin
        .strip_prefix("chrome-extension://")
        .and_then(|value| value.strip_suffix('/'))
    else {
        return false;
    };
    id.len() == 32 && id.bytes().all(|byte| (b'a'..=b'p').contains(&byte))
}

pub async fn run_from_args() -> Result<()> {
    let origin = std::env::args().nth(1).ok_or_else(|| {
        Error::Protocol("native host requires the browser extension origin".into())
    })?;
    if !valid_extension_origin(&origin) {
        return Err(Error::Protocol(
            "invalid native messaging extension origin".into(),
        ));
    }
    let mut stdin = tokio::io::stdin();
    let hello = read_frame(&mut stdin)
        .await?
        .ok_or_else(|| Error::Protocol("browser did not send extension handshake".into()))?;
    let hello: serde_json::Value = serde_json::from_slice(&hello)?;
    if hello.get("version").and_then(serde_json::Value::as_u64) != Some(1) {
        return Err(Error::Protocol(
            "unsupported extension bridge version".into(),
        ));
    }

    let path = socket_path();
    let mut socket = UnixStream::connect(&path)
        .await
        .map_err(|_error| Error::DaemonUnavailable(path))?;
    let request = Request {
        version: PROTOCOL_VERSION,
        id: 1,
        command: Command::SubscribeWebsiteRules,
    };
    socket.write_all(&encode_request_frame(&request)?).await?;
    let (mut socket_read, _) = socket.into_split();
    let mut stdout = tokio::io::stdout();
    loop {
        tokio::select! {
            frame = read_frame(&mut stdin) => {
                match frame {
                    Ok(Some(payload)) if payload.len() <= MAX_FRAME => {
                        if serde_json::from_slice::<serde_json::Value>(&payload).is_err() { return Err(Error::Protocol("invalid extension message".into())); }
                    }
                    Ok(None) => return Ok(()),
                    Ok(Some(_)) => return Err(Error::Protocol("extension message exceeds size limit".into())),
                    Err(error) if error.kind() == io::ErrorKind::UnexpectedEof => return Ok(()),
                    Err(error) => return Err(Error::Io(error)),
                }
            }
            line = crate::ipc::protocol::read_bounded_line(&mut socket_read) => {
                let line = line?;
                let snapshot: RuleSnapshot = serde_json::from_slice(&line)?;
                if snapshot.version != 1 { return Err(Error::Protocol("unsupported daemon website rule version".into())); }
                let payload = serde_json::to_vec(&snapshot)?;
                write_frame(&mut stdout, &payload).await?;
            }
        }
    }
}

async fn read_frame<R: AsyncRead + Unpin>(reader: &mut R) -> io::Result<Option<Vec<u8>>> {
    let mut length = [0; 4];
    match reader.read_exact(&mut length).await {
        Ok(_) => {}
        Err(error) if error.kind() == io::ErrorKind::UnexpectedEof => return Ok(None),
        Err(error) => return Err(error),
    }
    let length = u32::from_le_bytes(length) as usize;
    if length > MAX_FRAME {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "native message exceeds size limit",
        ));
    }
    let mut payload = vec![0; length];
    reader.read_exact(&mut payload).await?;
    Ok(Some(payload))
}

async fn write_frame<W: AsyncWriteExt + Unpin>(writer: &mut W, payload: &[u8]) -> Result<()> {
    if payload.len() > MAX_FRAME {
        return Err(Error::Protocol(
            "native host response exceeds size limit".into(),
        ));
    }
    writer
        .write_all(&(payload.len() as u32).to_le_bytes())
        .await?;
    writer.write_all(payload).await?;
    writer.flush().await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accepts_only_chromium_extension_origin_format() {
        assert!(valid_extension_origin(
            "chrome-extension://aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa/"
        ));
        assert!(!valid_extension_origin("https://example.com/"));
        assert!(!valid_extension_origin(
            "chrome-extension://aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaz/"
        ));
    }

    #[tokio::test]
    async fn native_frames_use_little_endian_byte_lengths() {
        let (mut writer, mut reader) = tokio::io::duplex(16);
        writer
            .write_all(&[3, 0, 0, 0, b'{', b'}', b'!'])
            .await
            .unwrap();
        assert_eq!(
            read_frame(&mut reader).await.unwrap(),
            Some(b"{}!".to_vec())
        );
    }
}
