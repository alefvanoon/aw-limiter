use std::collections::BTreeMap;

use aw_limiter::{
    desktop::model::{Window, WindowId},
    enforcement::matcher::ApplicationMatcher,
};

fn window() -> Window {
    Window {
        id: WindowId::new("session-1/test-window"),
        app_id: None,
        class: None,
        instance: None,
        desktop_app_id: None,
        title: Some("Private title".into()),
        pid: Some(101),
        workspace: Some("1".into()),
        focused: false,
        minimized: Some(false),
        floating: None,
        scratchpad: false,
        managed_hidden: false,
        backend_tag: None,
    }
}

fn matcher() -> ApplicationMatcher {
    ApplicationMatcher::new(BTreeMap::from([(
        "firefox".to_owned(),
        vec!["Firefox".to_owned(), "org.mozilla.firefox".to_owned()],
    )]))
}

#[test]
fn matching_is_case_insensitive_and_exact() {
    let mut window = window();
    window.app_id = Some("ORG.MOZILLA.FIREFOX".into());

    assert!(matcher().matches("firefox", &window));

    window.app_id = Some("firefox-developer-edition".into());
    assert!(!matcher().matches("firefox", &window));
}

#[test]
fn matches_any_identity_field() {
    let matcher = matcher();
    let mut window = window();

    window.class = Some("Firefox".into());
    assert!(matcher.matches("firefox", &window));

    window.class = None;
    window.instance = Some("firefox".into());
    assert!(matcher.matches("firefox", &window));

    window.instance = None;
    window.desktop_app_id = Some("org.mozilla.firefox".into());
    assert!(matcher.matches("firefox", &window));
}

#[test]
fn collects_exact_matches_from_each_strong_identity() {
    let matcher = ApplicationMatcher::new(BTreeMap::from([
        ("firefox".into(), vec!["firefox".into()]),
        ("mozilla".into(), vec!["org.mozilla.firefox".into()]),
    ]));
    let mut window = window();
    window.app_id = Some("firefox".into());
    window.desktop_app_id = Some("org.mozilla.firefox".into());

    assert!(matcher.matches("firefox", &window));
    assert!(matcher.matches("mozilla", &window));
}

#[test]
fn a_strong_identity_prevents_fallback_to_a_conflicting_instance() {
    let mut window = window();
    window.app_id = Some("unrecognized-browser".into());
    window.instance = Some("firefox".into());

    assert!(!matcher().matches("firefox", &window));
}

#[test]
fn missing_identity_never_matches() {
    assert!(!matcher().matches("firefox", &window()));
}

#[test]
fn rejects_unknown_application_key() {
    let window = window();
    assert!(!matcher().matches("not-configured", &window));
}

#[test]
fn matches_activitywatch_app_identifiers_exactly_and_case_insensitively() {
    let matcher = matcher();

    assert!(matcher.matches_app_identifier("firefox", "ORG.MOZILLA.FIREFOX"));
    assert!(matcher.matches_app_identifier("firefox", "Firefox"));
    assert!(!matcher.matches_app_identifier("firefox", "Firefox Developer Edition"));
}
