use aw_limiter::desktop::backends::gnome::{parse_focused_json, parse_windows_json};

const SESSION: &str = "session-uuid";

fn window(id: &str, app_id: &str) -> String {
    format!(
        r#"{{
            "id":"{id}",
            "app_id":{app_id},
            "class":"Firefox",
            "instance":"firefox",
            "desktop_app_id":{app_id},
            "title":"private page title",
            "pid":1234,
            "workspace":"Workspace 1",
            "focused":true,
            "minimized":false,
            "floating":true,
            "scratchpad":true,
            "managed_hidden":true,
            "backend_tag":"internal"
        }}"#
    )
}

#[test]
fn normalizes_window_without_assuming_an_application_id() {
    let raw = format!("[{}]", window("gnome:session-uuid:42", "null"));
    let windows = parse_windows_json(&raw, SESSION).expect("valid bridge window");

    assert_eq!(windows.len(), 1);
    assert_eq!(windows[0].id.as_str(), "gnome:session-uuid:42");
    assert_eq!(windows[0].app_id, None);
    assert_eq!(windows[0].desktop_app_id, None);
    assert_eq!(windows[0].class.as_deref(), Some("Firefox"));
    assert_eq!(windows[0].instance.as_deref(), Some("firefox"));
    assert_eq!(windows[0].title, None);
    assert_eq!(windows[0].workspace, None);
    assert_eq!(windows[0].floating, None);
    assert!(!windows[0].scratchpad);
    assert!(!windows[0].managed_hidden);
    assert_eq!(windows[0].backend_tag, None);
}

#[test]
fn normalizes_known_application_identity_and_minimized_state() {
    let raw = format!(
        "[{}]",
        window("gnome:session-uuid:5", r#""org.mozilla.firefox""#)
    );
    let windows = parse_windows_json(&raw, SESSION).expect("valid bridge window");

    assert_eq!(windows[0].app_id.as_deref(), Some("org.mozilla.firefox"));
    assert_eq!(
        windows[0].desktop_app_id.as_deref(),
        Some("org.mozilla.firefox")
    );
    assert_eq!(windows[0].minimized, Some(false));
}

#[test]
fn rejects_ids_from_an_old_or_different_gnome_session() {
    let raw = format!("[{}]", window("gnome:old-session:42", "null"));
    assert!(parse_windows_json(&raw, SESSION).is_err());
}

#[test]
fn rejects_non_numeric_and_duplicate_window_sequences() {
    let invalid = format!("[{}]", window("gnome:session-uuid:main", "null"));
    assert!(parse_windows_json(&invalid, SESSION).is_err());

    let repeated = window("gnome:session-uuid:9", "null");
    let raw = format!("[{repeated},{repeated}]");
    assert!(parse_windows_json(&raw, SESSION).is_err());
}

#[test]
fn parses_no_focus_and_valid_focus_event() {
    assert_eq!(parse_focused_json("null", SESSION).unwrap(), None);

    let raw = window("gnome:session-uuid:7", r#""org.mozilla.firefox""#);
    let focused = parse_focused_json(&raw, SESSION)
        .unwrap()
        .expect("focused window");
    assert!(focused.focused);
    assert_eq!(focused.app_id.as_deref(), Some("org.mozilla.firefox"));
}

#[test]
fn rejects_malformed_payloads() {
    assert!(parse_windows_json("{broken", SESSION).is_err());
    assert!(parse_focused_json("{broken", SESSION).is_err());
}
