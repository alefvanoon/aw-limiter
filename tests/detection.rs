use std::collections::HashMap;

use aw_limiter::desktop::{
    backends::i3_sway::encode_request,
    detection::{BackendKind, DetectionOptions, candidates_for_environment, detect_backend},
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::UnixListener,
};

#[test]
fn wayland_display_does_not_select_x11() {
    let env = HashMap::from([
        ("XDG_SESSION_TYPE".to_owned(), "wayland".to_owned()),
        ("WAYLAND_DISPLAY".to_owned(), "wayland-0".to_owned()),
        ("DISPLAY".to_owned(), ":0".to_owned()),
    ]);

    let candidates = candidates_for_environment(&env);

    assert!(!candidates.contains(&BackendKind::X11));
}

#[test]
fn explicit_x11_session_ignores_a_stale_wayland_display_hint() {
    let env = HashMap::from([
        ("XDG_SESSION_TYPE".to_owned(), "x11".to_owned()),
        ("WAYLAND_DISPLAY".to_owned(), "stale-wayland-0".to_owned()),
        ("DISPLAY".to_owned(), ":0".to_owned()),
    ]);

    let candidates = candidates_for_environment(&env);

    assert!(candidates.contains(&BackendKind::X11));
}

#[test]
fn native_socket_candidates_precede_x11() {
    let env = HashMap::from([
        ("XDG_SESSION_TYPE".to_owned(), "x11".to_owned()),
        ("DISPLAY".to_owned(), ":0".to_owned()),
        ("I3SOCK".to_owned(), "/run/user/1000/i3/ipc".to_owned()),
    ]);

    let candidates = candidates_for_environment(&env);

    assert_eq!(candidates.first(), Some(&BackendKind::I3));
    assert_eq!(candidates.last(), Some(&BackendKind::X11));
}

#[test]
fn plasma_x11_prefers_kwin_before_generic_x11() {
    let env = HashMap::from([
        ("XDG_CURRENT_DESKTOP".to_owned(), "KDE".to_owned()),
        ("XDG_SESSION_TYPE".to_owned(), "x11".to_owned()),
        ("DISPLAY".to_owned(), ":0".to_owned()),
    ]);

    let candidates = candidates_for_environment(&env);

    assert_eq!(candidates.first(), Some(&BackendKind::Kde));
    assert_eq!(candidates.last(), Some(&BackendKind::X11));
}

#[test]
fn gnome_wayland_never_falls_back_to_generic_x11() {
    let env = HashMap::from([
        ("XDG_CURRENT_DESKTOP".to_owned(), "GNOME".to_owned()),
        ("XDG_SESSION_TYPE".to_owned(), "wayland".to_owned()),
        ("WAYLAND_DISPLAY".to_owned(), "wayland-0".to_owned()),
        ("DISPLAY".to_owned(), ":0".to_owned()),
    ]);

    let candidates = candidates_for_environment(&env);

    assert!(candidates.contains(&BackendKind::Gnome));
    assert!(!candidates.contains(&BackendKind::X11));
}

#[tokio::test]
async fn native_socket_probe_beats_environment_hint() {
    let temp = tempfile::tempdir().expect("temporary directory should be available");
    let socket_path = temp.path().join("ipc.sock");
    let listener = UnixListener::bind(&socket_path).expect("socket should bind");
    let server = tokio::spawn(async move {
        let (mut stream, _) = listener.accept().await.expect("client should connect");
        let mut header = [0_u8; 14];
        stream
            .read_exact(&mut header)
            .await
            .expect("request header should arrive");
        let reply = encode_request(
            7,
            br#"{"major":4,"minor":22,"patch":1,"human_readable":"i3"}"#,
        );
        stream
            .write_all(&reply)
            .await
            .expect("version reply should be sent");
    });
    let environment = HashMap::from([
        ("XDG_SESSION_TYPE".to_owned(), "wayland".to_owned()),
        ("WAYLAND_DISPLAY".to_owned(), "wayland-0".to_owned()),
        ("DISPLAY".to_owned(), ":0".to_owned()),
        (
            "I3SOCK".to_owned(),
            socket_path.to_string_lossy().to_string(),
        ),
    ]);

    let (kind, backend) = detect_backend(DetectionOptions {
        requested: BackendKind::Auto,
        environment,
    })
    .await
    .expect("a live i3 IPC socket should be selected");

    assert_eq!(kind, BackendKind::I3);
    assert_eq!(backend.name(), "i3");
    server.await.expect("fake compositor should exit");
}

#[tokio::test]
async fn explicit_x11_backend_requires_a_display_connection() {
    let result = detect_backend(DetectionOptions {
        requested: BackendKind::X11,
        environment: HashMap::new(),
    })
    .await;
    let error = match result {
        Err(error) => error,
        Ok((kind, _)) => panic!("expected X11 connection failure, selected {kind:?}"),
    };

    assert!(error.to_string().contains("DISPLAY is unset"));
}
