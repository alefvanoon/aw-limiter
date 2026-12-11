use aw_limiter::desktop::backends::i3_sway::{
    MAX_IPC_FRAME, decode_header, encode_request, parse_tree, parse_window_event,
};
use aw_limiter::desktop::model::WindowEvent;
use aw_limiter::desktop::{
    backend::DesktopBackend, backends::i3_sway::I3SwayBackend, detection::BackendKind,
};
use aw_limiter::enforcement::matcher::ApplicationMatcher;
use serde_json::json;
use std::{collections::BTreeMap, time::Duration};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{UnixListener, UnixStream},
};

async fn request_type(stream: &mut UnixStream) -> u32 {
    let mut header = [0; 14];
    stream.read_exact(&mut header).await.unwrap();
    let (kind, len) = decode_header(&header).unwrap();
    let mut payload = vec![0; len as usize];
    stream.read_exact(&mut payload).await.unwrap();
    kind
}

#[tokio::test]
async fn mismatched_i3_response_retires_the_command_connection() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("i3.sock");
    let listener = UnixListener::bind(&path).unwrap();
    let server = tokio::spawn(async move {
        let (mut original, _) = listener.accept().await.unwrap();
        assert_eq!(request_type(&mut original).await, 7);
        original.write_all(&encode_request(7, b"{}")).await.unwrap();
        assert_eq!(request_type(&mut original).await, 4);
        original.write_all(&encode_request(0, b"{}")).await.unwrap();

        let (mut replacement, _) = listener.accept().await.unwrap();
        assert_eq!(request_type(&mut replacement).await, 7);
        replacement
            .write_all(&encode_request(7, b"{}"))
            .await
            .unwrap();
        assert_eq!(request_type(&mut replacement).await, 4);
        replacement
            .write_all(&encode_request(4, br#"{"type":"root","nodes":[]}"#))
            .await
            .unwrap();
    });
    let backend = I3SwayBackend::connect(path, BackendKind::I3).await.unwrap();
    assert!(
        backend
            .list_windows()
            .await
            .unwrap_err()
            .to_string()
            .contains("expected 4")
    );
    let windows = tokio::time::timeout(Duration::from_secs(2), backend.list_windows())
        .await
        .unwrap()
        .unwrap();
    assert!(windows.is_empty());
    server.await.unwrap();
}

#[test]
fn rejects_bad_i3_magic() {
    let error = decode_header(b"wrong!\0\0\0\0\0\0\0\0").expect_err("bad magic must fail");
    assert!(error.to_string().contains("magic"));
}

#[test]
fn rejects_oversized_ipc_frame() {
    let mut header = b"i3-ipc".to_vec();
    header.extend_from_slice(&((MAX_IPC_FRAME + 1) as u32).to_le_bytes());
    header.extend_from_slice(&4_u32.to_le_bytes());

    let error = decode_header(&header).expect_err("oversized frame must fail");
    assert!(error.to_string().contains("size"));
}

#[test]
fn request_header_uses_i3_wire_format() {
    let request = encode_request(4, b"{}");

    assert_eq!(&request[..6], b"i3-ipc");
    assert_eq!(u32::from_le_bytes(request[6..10].try_into().unwrap()), 2);
    assert_eq!(u32::from_le_bytes(request[10..14].try_into().unwrap()), 4);
    assert_eq!(&request[14..], b"{}");
}

#[test]
fn tree_parser_finds_tiled_and_floating_windows() {
    let tree = json!({
        "type": "root", "nodes": [{
            "type": "output", "name": "HDMI-A-1", "nodes": [{
                "type": "workspace", "name": "2:web", "nodes": [{
                    "id": 11, "type": "con", "name": "Browser", "pid": 101,
                    "focused": true, "app_id": "firefox", "nodes": [], "floating_nodes": [],
                    "scratchpad_state": "none"
                }], "floating_nodes": [{
                    "id": 12, "type": "floating_con", "name": "Mail", "pid": 202,
                    "focused": false, "window_properties": {"class": "Mail", "instance": "mail"},
                    "nodes": [], "floating_nodes": [], "scratchpad_state": "none"
                }]
            }]
        }]
    });

    let windows = parse_tree(&tree, "session-a", "i3").expect("tree should parse");

    assert_eq!(windows.len(), 2);
    assert_eq!(windows[0].id.as_str(), "i3:session-a:11");
    assert_eq!(windows[0].app_id.as_deref(), Some("firefox"));
    assert_eq!(windows[0].workspace.as_deref(), Some("2:web"));
    assert!(windows[0].focused);
    assert_eq!(windows[0].floating, Some(false));
    assert_eq!(windows[1].class.as_deref(), Some("Mail"));
    assert_eq!(windows[1].instance.as_deref(), Some("mail"));
    assert_eq!(windows[1].floating, Some(true));
}

#[test]
fn tree_parser_keeps_unidentified_leaf_windows_without_matching_their_titles() {
    let tree = json!({
        "type": "root", "nodes": [{
            "type": "workspace", "name": "1:main", "nodes": [{
                "id": 20, "type": "con", "name": "structural container",
                "nodes": [{
                    "id": 21, "type": "con", "name": "Private document title",
                    "window": 901, "nodes": [], "floating_nodes": []
                }, {
                    "id": 23, "type": "con", "name": "Private Wayland title",
                    "window": null, "shell": "xdg_shell", "nodes": [], "floating_nodes": []
                }], "floating_nodes": []
            }, {
                "id": 22, "type": "con", "name": "empty structural node",
                "nodes": [], "floating_nodes": []
            }], "floating_nodes": []
        }]
    });

    let windows = parse_tree(&tree, "session-unknown", "i3").expect("tree should parse");

    let matcher = ApplicationMatcher::new(BTreeMap::from([(
        "private-document-title".to_owned(),
        vec![
            "Private document title".to_owned(),
            "Private Wayland title".to_owned(),
        ],
    )]));

    assert_eq!(windows.len(), 2, "structural containers must not be listed");
    for (window, (id, title)) in windows.iter().zip([
        ("i3:session-unknown:21", "Private document title"),
        ("i3:session-unknown:23", "Private Wayland title"),
    ]) {
        assert_eq!(window.id.as_str(), id);
        assert_eq!(window.title.as_deref(), Some(title));
        assert_eq!(window.app_id, None);
        assert_eq!(window.class, None);
        assert_eq!(window.instance, None);
        assert_eq!(window.desktop_app_id, None);
        assert_eq!(window.pid, None);
        assert!(
            !matcher.matches("private-document-title", window),
            "a window title must never identify the application"
        );
    }
}

#[test]
fn tree_parser_preserves_user_scratchpad_state() {
    let tree = json!({
        "type": "root", "nodes": [{
            "type": "workspace", "name": "__i3_scratch", "nodes": [{
                "id": 55, "type": "con", "name": "Terminal", "app_id": "terminal",
                "nodes": [], "floating_nodes": [], "scratchpad_state": "changed"
            }], "floating_nodes": []
        }]
    });

    let windows = parse_tree(&tree, "session-b", "i3").expect("tree should parse");

    assert_eq!(windows.len(), 1);
    assert!(windows[0].scratchpad);
}

#[test]
fn tree_parser_recognizes_aw_limiter_scratchpad_and_original_workspace() {
    let tree = json!({
        "type": "root", "nodes": [{
            "type": "workspace", "name": "__i3_scratch", "nodes": [], "floating_nodes": [{
                "id": 50, "type": "floating_con", "scratchpad_state": "changed", "nodes": [{
                    "id": 56, "type": "con", "name": "Browser", "app_id": "firefox", "pid": 303,
                    "nodes": [], "floating_nodes": [], "scratchpad_state": "none",
                    "marks": ["aw-limiter:9a51039b-51b6-4e56-a221-81b7b7f5ebc3:56:74657374"]
                }]
            }]
        }]
    });

    let windows = parse_tree(&tree, "session-new", "i3").expect("tree should parse");

    assert!(windows[0].scratchpad);
    assert!(windows[0].managed_hidden);
    assert_eq!(windows[0].workspace.as_deref(), Some("__i3_scratch"));
    assert_eq!(windows[0].floating, Some(true));
    assert!(
        windows[0]
            .backend_tag
            .as_deref()
            .unwrap()
            .ends_with(":74657374")
    );
}

#[test]
fn sway_shown_scratchpad_member_is_owned_but_not_hidden() {
    let tree = json!({
        "type": "root", "nodes": [{
            "type": "workspace", "name": "other", "floating_nodes": [{
                "id": 56, "type": "floating_con", "app_id": "firefox",
                "scratchpad_state": "fresh", "focused": true,
                "marks": ["aw-limiter:9a51039b-51b6-4e56-a221-81b7b7f5ebc3:56:74657374"]
            }]
        }]
    });
    let windows = parse_tree(&tree, "session", "sway").unwrap();
    assert!(windows[0].scratchpad);
    assert!(!windows[0].managed_hidden);
    assert_eq!(windows[0].floating, Some(true));
    assert!(windows[0].backend_tag.is_some());
    assert_eq!(windows[0].workspace.as_deref(), Some("other"));
}

#[test]
fn tree_parser_does_not_claim_user_mark_with_aw_limiter_prefix() {
    let tree = json!({
        "type": "root", "nodes": [{
            "type": "workspace", "name": "__i3_scratch", "nodes": [{
                "id": 57, "type": "con", "name": "Terminal", "app_id": "terminal",
                "nodes": [], "floating_nodes": [], "scratchpad_state": "changed",
                "marks": ["aw-limiter:user-created:57:74657374"]
            }], "floating_nodes": []
        }]
    });

    let windows = parse_tree(&tree, "session-new", "i3").expect("tree should parse");

    assert!(windows[0].scratchpad);
    assert!(!windows[0].managed_hidden);
    assert!(windows[0].backend_tag.is_none());
}

#[test]
fn event_parser_normalizes_focus_and_close() {
    let focus = json!({
        "change": "focus",
        "container": {"id": 77, "type": "con", "name": "Browser", "app_id": "firefox", "nodes": [], "floating_nodes": []}
    });
    let close = json!({
        "change": "close",
        "container": {"id": 77, "type": "con", "name": "Browser", "app_id": "firefox", "nodes": [], "floating_nodes": []}
    });

    assert!(matches!(
        parse_window_event(&focus, "s", "i3"),
        Some(WindowEvent::FocusChanged(Some(_)))
    ));
    assert!(matches!(
        parse_window_event(&close, "s", "i3"),
        Some(WindowEvent::Closed(_))
    ));
}
