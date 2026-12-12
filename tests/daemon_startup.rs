use std::{
    os::unix::fs::{MetadataExt, PermissionsExt},
    process::Stdio,
    time::Duration,
};

use aw_limiter::ipc::{
    client,
    protocol::{Command, ReplyData},
};
use tempfile::tempdir;
use tokio::{process::Command as ProcessCommand, time::Instant};

#[tokio::test]
async fn stop_command_shuts_down_daemon_while_i3_ipc_is_unavailable() {
    let temp = tempdir().unwrap();
    let runtime_dir = temp.path().join("runtime");
    let config_dir = temp.path().join("config");
    let state_dir = temp.path().join("state");
    std::fs::create_dir_all(&runtime_dir).unwrap();

    let control_socket = runtime_dir.join("aw-limiter/control.sock");
    let mut daemon = ProcessCommand::new(env!("CARGO_BIN_EXE_aw-limiter"));
    daemon
        .args(["daemon", "--backend", "i3"])
        .env("XDG_RUNTIME_DIR", &runtime_dir)
        .env("XDG_CONFIG_HOME", &config_dir)
        .env("XDG_STATE_HOME", &state_dir)
        .env("I3SOCK", temp.path().join("missing-i3.sock"))
        .env_remove("SWAYSOCK")
        .env_remove("WAYLAND_DISPLAY")
        .env_remove("DISPLAY")
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .kill_on_drop(true);
    let mut daemon = daemon.spawn().unwrap();

    let deadline = Instant::now() + Duration::from_secs(5);
    while !control_socket.exists() {
        if let Some(status) = daemon.try_wait().unwrap() {
            panic!("daemon exited before accepting startup IPC: {status}");
        }
        assert!(
            Instant::now() < deadline,
            "daemon did not bind its control socket"
        );
        tokio::time::sleep(Duration::from_millis(25)).await;
    }

    let reply = tokio::time::timeout(
        Duration::from_secs(2),
        client::send_to(&control_socket, Command::Stop),
    )
    .await
    .expect("startup stop request should receive a prompt reply")
    .unwrap();
    assert!(matches!(reply.data, Some(ReplyData::Stopping)));

    let status = tokio::time::timeout(Duration::from_secs(2), daemon.wait())
        .await
        .expect("daemon should stop after acknowledging the request")
        .unwrap();
    assert!(status.success(), "daemon exited unsuccessfully: {status}");
}

#[tokio::test]
async fn cli_and_daemon_use_private_state_socket_when_runtime_dir_is_unset() {
    let temp = tempdir().unwrap();
    let home = temp.path().join("home");
    let config_dir = temp.path().join("config");
    let state_dir = temp.path().join("state");
    std::fs::create_dir_all(&home).unwrap();

    let socket_parent = state_dir.join("aw-limiter/runtime");
    let control_socket = socket_parent.join("control.sock");
    let mut daemon = ProcessCommand::new(env!("CARGO_BIN_EXE_aw-limiter"));
    daemon
        .args(["daemon", "--backend", "i3"])
        .env_remove("XDG_RUNTIME_DIR")
        .env("HOME", &home)
        .env("XDG_CONFIG_HOME", &config_dir)
        .env("XDG_STATE_HOME", &state_dir)
        .env("I3SOCK", temp.path().join("missing-i3.sock"))
        .env_remove("SWAYSOCK")
        .env_remove("WAYLAND_DISPLAY")
        .env_remove("DISPLAY")
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .kill_on_drop(true);
    let mut daemon = daemon.spawn().unwrap();

    let deadline = Instant::now() + Duration::from_secs(5);
    while !control_socket.exists() {
        if let Some(status) = daemon.try_wait().unwrap() {
            panic!("daemon exited before creating its fallback socket: {status}");
        }
        assert!(
            Instant::now() < deadline,
            "daemon did not bind its fallback control socket"
        );
        tokio::time::sleep(Duration::from_millis(25)).await;
    }

    let parent_metadata = std::fs::symlink_metadata(&socket_parent).unwrap();
    assert!(parent_metadata.file_type().is_dir());
    assert_eq!(parent_metadata.uid(), unsafe { libc::getuid() });
    assert_eq!(parent_metadata.permissions().mode() & 0o777, 0o700);
    assert_eq!(
        std::fs::metadata(&control_socket)
            .unwrap()
            .permissions()
            .mode()
            & 0o777,
        0o600
    );

    let status = ProcessCommand::new(env!("CARGO_BIN_EXE_aw-limiter"))
        .arg("stop")
        .env_remove("XDG_RUNTIME_DIR")
        .env("HOME", &home)
        .env("XDG_STATE_HOME", &state_dir)
        .status()
        .await
        .unwrap();
    assert!(
        status.success(),
        "CLI failed to reach fallback socket: {status}"
    );

    let status = tokio::time::timeout(Duration::from_secs(2), daemon.wait())
        .await
        .expect("daemon should stop after acknowledging the request")
        .unwrap();
    assert!(status.success(), "daemon exited unsuccessfully: {status}");
}
