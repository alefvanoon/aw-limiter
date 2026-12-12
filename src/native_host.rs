use std::{io, path::PathBuf};

use tokio::{
    io::{AsyncRead, AsyncReadExt, AsyncWriteExt, BufReader},
    net::UnixStream,
};

use crate::{
    error::{Error, Result},
    ipc::{
        protocol::{Command, PROTOCOL_VERSION, Request, encode_request_frame},
        server::socket_path,
    },
    website::bridge::{RuleAcknowledgement, RuleSnapshot, VERSION},
};

const MAX_FRAME: usize = 64 * 1024;

pub fn manifest_dir(browser_directory: &str) -> Result<PathBuf> {
    let config = std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
        .or_else(|| {
            std::env::var_os("HOME")
                .map(PathBuf::from)
                .filter(|path| path.is_absolute())
                .map(|home| home.join(".config"))
        })
        .ok_or_else(|| {
            Error::Config("set XDG_CONFIG_HOME or HOME to locate Brave's configuration".into())
        })?;
    Ok(config
        .join("BraveSoftware")
        .join(browser_directory)
        .join("NativeMessagingHosts"))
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

    let path = socket_path()?;
    let mut socket = UnixStream::connect(&path)
        .await
        .map_err(|_error| Error::DaemonUnavailable(path))?;
    let request = Request {
        version: PROTOCOL_VERSION,
        id: 1,
        command: Command::SubscribeWebsiteRules,
    };
    socket.write_all(&encode_request_frame(&request)?).await?;
    let (socket_read, mut socket_write) = socket.into_split();
    let mut socket_read = BufReader::new(socket_read);
    let mut stdout = tokio::io::stdout();
    let browser_to_daemon = async {
        while let Some(payload) = read_frame(&mut stdin).await? {
            let acknowledgement: RuleAcknowledgement = serde_json::from_slice(&payload)?;
            if acknowledgement.version != VERSION {
                return Err(Error::Protocol(
                    "unsupported extension acknowledgement version".into(),
                ));
            }
            let mut line = serde_json::to_vec(&acknowledgement)?;
            line.push(b'\n');
            socket_write.write_all(&line).await?;
        }
        Ok(())
    };
    let daemon_to_browser = async {
        loop {
            let line = match crate::ipc::protocol::read_bounded_line(&mut socket_read).await {
                Ok(line) => line,
                Err(Error::Io(error)) if error.kind() == io::ErrorKind::UnexpectedEof => {
                    return Ok(());
                }
                Err(error) => return Err(error),
            };
            let snapshot: RuleSnapshot = serde_json::from_slice(&line)?;
            if snapshot.version != VERSION {
                return Err(Error::Protocol(
                    "unsupported daemon website rule version".into(),
                ));
            }
            write_frame(&mut stdout, &serde_json::to_vec(&snapshot)?).await?;
        }
    };
    tokio::select! {
        result = browser_to_daemon => result,
        result = daemon_to_browser => result,
    }
}

async fn read_frame<R: AsyncRead + Unpin>(reader: &mut R) -> io::Result<Option<Vec<u8>>> {
    let mut length = [0; 4];
    if reader.read(&mut length[..1]).await? == 0 {
        return Ok(None);
    }
    reader.read_exact(&mut length[1..]).await.map_err(|error| {
        if error.kind() == io::ErrorKind::UnexpectedEof {
            io::Error::new(
                io::ErrorKind::InvalidData,
                "truncated native message header",
            )
        } else {
            error
        }
    })?;
    let length = u32::from_ne_bytes(length) as usize;
    if length == 0 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "native message must not be empty",
        ));
    }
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
        .write_all(&(payload.len() as u32).to_ne_bytes())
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
    async fn native_frames_use_native_byte_lengths() {
        let (mut writer, mut reader) = tokio::io::duplex(16);
        writer.write_all(&3_u32.to_ne_bytes()).await.unwrap();
        writer.write_all(b"{}!").await.unwrap();
        assert_eq!(
            read_frame(&mut reader).await.unwrap(),
            Some(b"{}!".to_vec())
        );
    }

    #[tokio::test]
    async fn native_frame_writer_uses_native_byte_order() {
        let (mut writer, mut reader) = tokio::io::duplex(16);
        write_frame(&mut writer, b"{} ").await.unwrap();

        let mut header = [0; 4];
        reader.read_exact(&mut header).await.unwrap();
        assert_eq!(header, 3_u32.to_ne_bytes());
        let mut payload = vec![0; 3];
        reader.read_exact(&mut payload).await.unwrap();
        assert_eq!(payload, b"{} ");
    }

    #[tokio::test]
    async fn clean_eof_before_a_header_is_normal() {
        let (writer, mut reader) = tokio::io::duplex(16);
        drop(writer);
        assert_eq!(read_frame(&mut reader).await.unwrap(), None);
    }

    #[tokio::test]
    async fn partial_native_frame_headers_are_rejected() {
        let (mut writer, mut reader) = tokio::io::duplex(16);
        writer.write_all(&[3, 0]).await.unwrap();
        drop(writer);
        let error = read_frame(&mut reader).await.unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::InvalidData);
    }

    #[tokio::test]
    async fn empty_native_frames_are_rejected() {
        let (mut writer, mut reader) = tokio::io::duplex(16);
        writer.write_all(&[0; 4]).await.unwrap();
        let error = read_frame(&mut reader).await.unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::InvalidData);
    }

    #[tokio::test]
    async fn oversized_native_frames_are_rejected_before_allocation() {
        let (mut writer, mut reader) = tokio::io::duplex(16);
        writer
            .write_all(&((MAX_FRAME as u32) + 1).to_ne_bytes())
            .await
            .unwrap();
        let error = read_frame(&mut reader).await.unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::InvalidData);
    }
}
