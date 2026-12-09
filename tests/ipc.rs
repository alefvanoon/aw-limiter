use aw_limiter::ipc::{
    protocol::{
        Command, Reply, ReplyData, Request, decode_reply_frame, decode_request_frame,
        encode_reply_frame, encode_request_frame,
    },
    server::bind_control_socket_at,
};
use tokio::net::UnixListener;

#[test]
fn newline_json_round_trips() {
    let request = Request {
        version: 1,
        id: 8,
        command: Command::Block {
            app: "firefox".into(),
        },
    };

    let encoded = encode_request_frame(&request).expect("request should encode");
    let decoded = decode_request_frame(&encoded).expect("request should decode");

    assert_eq!(decoded, request);
    assert_eq!(encoded.last(), Some(&b'\n'));
}

#[test]
fn focus_command_round_trips_over_ipc() {
    let request = Request {
        version: 1,
        id: 9,
        command: Command::SetFocus { enabled: true },
    };

    let frame = encode_request_frame(&request).expect("Focus request should encode");
    assert_eq!(decode_request_frame(&frame).unwrap(), request);
}

#[test]
fn dashboard_url_reply_round_trips_over_ipc() {
    let request = Request {
        version: 1,
        id: 11,
        command: Command::DashboardUrl,
    };
    let response = Reply::success(
        11,
        ReplyData::DashboardUrl {
            url: "http://127.0.0.1:49152/".into(),
        },
    );

    assert_eq!(
        decode_request_frame(&encode_request_frame(&request).unwrap()).unwrap(),
        request
    );
    assert_eq!(
        decode_reply_frame(&encode_reply_frame(&response).unwrap()).unwrap(),
        response
    );
}

#[test]
fn policy_status_reply_round_trips_over_ipc() {
    let reply = Reply::success(
        10,
        ReplyData::PolicyStatus {
            focus_enabled: true,
            focus_apps: vec!["chat".into()],
            budget_monitor_enabled: true,
            budget_monitor_healthy: false,
            budget_blocked: vec!["browser".into()],
        },
    );

    let frame = encode_reply_frame(&reply).expect("policy status should encode");
    assert_eq!(decode_reply_frame(&frame).unwrap(), reply);
}

#[test]
fn oversized_frame_is_rejected() {
    let frame = vec![b'x'; aw_limiter::ipc::protocol::MAX_MESSAGE_BYTES + 1];

    let error = decode_request_frame(&frame).expect_err("oversized frame must fail");

    assert!(error.to_string().contains("size"));
}

#[test]
fn malformed_json_is_rejected() {
    let error = decode_request_frame(b"{bad json}\n").expect_err("malformed JSON must fail");
    assert!(error.to_string().contains("JSON"));
}

#[test]
fn wrong_protocol_version_is_rejected() {
    let error = decode_request_frame(br#"{"version":99,"id":1,"command":{"command":"blocked"}}"#)
        .expect_err("wrong protocol version must fail");
    assert!(error.to_string().contains("version"), "{error:?}");
}

#[test]
fn unknown_command_is_rejected() {
    let error = decode_request_frame(br#"{"version":1,"id":1,"command":{"command":"dance"}}"#)
        .expect_err("unknown command must fail");
    assert!(error.to_string().contains("JSON"));
}

#[tokio::test]
async fn stale_socket_is_replaced_only_when_unowned() {
    let temp = tempfile::tempdir().expect("temporary directory should be available");
    let stale_path = temp.path().join("stale.sock");
    let stale = UnixListener::bind(&stale_path).expect("stale socket should bind");
    drop(stale);
    let bound = bind_control_socket_at(&stale_path).expect("stale socket should be replaced");
    drop(bound);

    let active_path = temp.path().join("active.sock");
    let active = UnixListener::bind(&active_path).expect("active socket should bind");
    let error = bind_control_socket_at(&active_path).expect_err("live socket must not be removed");

    assert!(error.to_string().contains("already running"));
    drop(active);
}
