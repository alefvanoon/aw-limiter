use std::{
    io::{Read, Write},
    process::{Command, Stdio},
    time::Duration,
};

use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    net::UnixListener,
};

#[tokio::test]
async fn native_host_keeps_the_daemon_subscription_open_and_relays_updates() {
    let runtime = tempfile::tempdir().unwrap();
    let directory = runtime.path().join("aw-limiter");
    std::fs::create_dir(&directory).unwrap();
    let listener = UnixListener::bind(directory.join("control.sock")).unwrap();
    let mut child = Command::new(env!("CARGO_BIN_EXE_aw-limiter-native-host"))
        .arg("chrome-extension://aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa/")
        .env("XDG_RUNTIME_DIR", runtime.path())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut stdin = child.stdin.take().unwrap();
    let mut stdout = child.stdout.take().unwrap();
    let hello = b"{\"version\":1}";
    stdin
        .write_all(&(hello.len() as u32).to_le_bytes())
        .unwrap();
    stdin.write_all(hello).unwrap();

    let result = tokio::time::timeout(Duration::from_secs(3), async {
        let (socket, _) = listener.accept().await?;
        let mut reader = BufReader::new(socket);
        let mut request = String::new();
        reader.read_line(&mut request).await?;
        let mut probe = [0];
        let write_half_open =
            tokio::time::timeout(Duration::from_millis(100), reader.read(&mut probe))
                .await
                .is_err();
        let stdout_reader = tokio::task::spawn_blocking(move || {
            let mut snapshots = Vec::new();
            for _ in 0..2 {
                let mut header = [0; 4];
                stdout.read_exact(&mut header)?;
                let mut body = vec![0; u32::from_le_bytes(header) as usize];
                stdout.read_exact(&mut body)?;
                snapshots.push(
                    serde_json::from_slice::<serde_json::Value>(&body)
                        .map_err(std::io::Error::other)?,
                );
            }
            std::io::Result::Ok(snapshots)
        });
        for revision in 0..2 {
            let snapshot = format!("{{\"version\":1,\"revision\":{revision},\"rules\":[]}}\n");
            reader.get_mut().write_all(snapshot.as_bytes()).await?;
        }
        let snapshots = stdout_reader.await.map_err(std::io::Error::other)??;
        let acknowledgement = serde_json::json!({"version":1,"revision":1,"error":null});
        let acknowledgement = serde_json::to_vec(&acknowledgement).unwrap();
        stdin
            .write_all(&(acknowledgement.len() as u32).to_le_bytes())
            .unwrap();
        stdin.write_all(&acknowledgement).unwrap();
        let mut ack_line = String::new();
        reader.read_line(&mut ack_line).await?;
        std::io::Result::Ok((request, write_half_open, snapshots, ack_line))
    })
    .await;
    drop(stdin);
    let _ = child.kill();
    let _ = child.wait();
    let (request, write_half_open, snapshots, ack_line) = result
        .expect("native host should exchange messages within the timeout")
        .expect("native host stream should remain valid");
    assert!(request.contains("subscribe_website_rules"));
    assert!(write_half_open, "native host must keep its write half open");
    assert_eq!(snapshots[0]["revision"], 0);
    assert_eq!(snapshots[1]["revision"], 1);
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(&ack_line).unwrap()["revision"],
        1
    );
}
