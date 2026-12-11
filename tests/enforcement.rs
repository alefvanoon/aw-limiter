use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};

use aw_limiter::{
    config::EnforcementConfig,
    desktop::backends::mock::MockBackend,
    desktop::{
        backend::{DesktopBackend, RestrictionStrategy},
        capabilities::Capabilities,
        model::{Window, WindowEvent, WindowId},
    },
    enforcement::controller::{BlockReason, EnforcementController},
    enforcement::matcher::ApplicationMatcher,
};

fn window(id: &str, app_id: &str) -> Window {
    Window {
        id: WindowId::new(id),
        app_id: Some(app_id.into()),
        class: None,
        instance: None,
        desktop_app_id: None,
        title: Some("not an identity".into()),
        pid: Some(44),
        workspace: Some("1".into()),
        focused: false,
        minimized: Some(false),
        floating: None,
        scratchpad: false,
        managed_hidden: false,
        backend_tag: None,
    }
}

#[tokio::test]
async fn changing_strategy_migrates_an_existing_restricted_window() {
    let backend = Arc::new(MockBackend::new(vec![window("a", "firefox")]));
    let controller = controller(backend.clone());
    controller.block("firefox").await.unwrap();

    controller
        .replace_enforcement_settings(EnforcementConfig {
            strategy: RestrictionStrategy::Minimize,
            restore_on_unblock: true,
            restore_on_shutdown: true,
        })
        .unwrap();
    controller.reconcile().await.unwrap();

    let restricted = backend.list_windows().await.unwrap().remove(0);
    assert!(!restricted.scratchpad);
    assert_eq!(restricted.minimized, Some(true));

    controller.unblock("firefox").await.unwrap();
    let restored = backend.list_windows().await.unwrap().remove(0);
    assert!(!restored.scratchpad);
    assert_eq!(restored.minimized, Some(false));
}

fn matcher() -> ApplicationMatcher {
    ApplicationMatcher::new(BTreeMap::from([
        (
            "firefox".into(),
            vec!["firefox".into(), "org.mozilla.firefox".into()],
        ),
        ("editor".into(), vec!["code".into()]),
    ]))
}

fn controller(backend: Arc<MockBackend>) -> EnforcementController {
    EnforcementController::new(backend, matcher(), RestrictionStrategy::Auto, true, true)
}

#[tokio::test]
async fn block_restricts_existing_matching_windows() {
    let backend = Arc::new(MockBackend::new(vec![
        window("a", "firefox"),
        window("b", "code"),
    ]));
    let controller = controller(backend.clone());

    assert_eq!(
        controller
            .block("firefox")
            .await
            .expect("block should succeed"),
        1
    );
    let windows = backend.list_windows().await.expect("list should succeed");

    assert!(
        windows
            .iter()
            .find(|window| window.id.as_str() == "a")
            .unwrap()
            .scratchpad
    );
    assert!(
        !windows
            .iter()
            .find(|window| window.id.as_str() == "b")
            .unwrap()
            .scratchpad
    );
}

#[tokio::test]
async fn block_restricts_future_matching_window() {
    let backend = Arc::new(MockBackend::new(vec![]));
    let controller = controller(backend.clone());
    controller
        .block("firefox")
        .await
        .expect("block should succeed");

    backend
        .emit(WindowEvent::Opened(window("new", "org.mozilla.firefox")))
        .await;
    controller
        .handle_event(WindowEvent::Opened(window("new", "org.mozilla.firefox")))
        .await
        .expect("open event should be enforced");

    assert!(backend.list_windows().await.unwrap()[0].scratchpad);
}

#[tokio::test]
async fn replacing_matcher_applies_to_later_window_events() {
    let backend = Arc::new(MockBackend::new(vec![]));
    let controller = controller(backend.clone());
    controller.block("firefox").await.unwrap();
    controller
        .replace_matcher(ApplicationMatcher::new(BTreeMap::from([(
            "firefox".into(),
            vec!["org.mozilla.firefox".into()],
        )])))
        .unwrap();
    backend
        .emit(WindowEvent::Opened(window("new", "org.mozilla.firefox")))
        .await;

    controller
        .handle_event(WindowEvent::Opened(window("new", "org.mozilla.firefox")))
        .await
        .expect("new matcher alias should be enforced");

    assert!(backend.list_windows().await.unwrap()[0].scratchpad);
}

#[tokio::test]
async fn duplicate_focus_is_idempotent() {
    let backend = Arc::new(MockBackend::new(vec![window("a", "firefox")]));
    let controller = controller(backend.clone());
    controller.block("firefox").await.unwrap();
    let focused = Window {
        focused: true,
        ..window("a", "firefox")
    };

    controller
        .handle_event(WindowEvent::FocusChanged(Some(focused.clone())))
        .await
        .unwrap();
    controller
        .handle_event(WindowEvent::FocusChanged(Some(focused)))
        .await
        .unwrap();

    assert_eq!(controller.unblock("firefox").await.unwrap(), 1);
    assert!(!backend.list_windows().await.unwrap()[0].scratchpad);
}

#[tokio::test]
async fn visible_restricted_window_is_hidden_again() {
    let backend = Arc::new(MockBackend::new(vec![window("a", "firefox")]));
    let controller = controller(backend.clone());
    controller.block("firefox").await.unwrap();

    backend
        .emit(WindowEvent::Updated(window("a", "firefox")))
        .await;
    controller
        .handle_event(WindowEvent::Updated(window("a", "firefox")))
        .await
        .expect("an accessible restricted window should be hidden again");

    let windows = backend.list_windows().await.unwrap();
    assert!(windows[0].scratchpad);
    assert!(windows[0].managed_hidden);
}

#[tokio::test]
async fn blocking_tracks_multiple_windows() {
    let backend = Arc::new(MockBackend::new(vec![
        window("a", "firefox"),
        window("b", "firefox"),
    ]));
    let controller = controller(backend.clone());

    assert_eq!(controller.block("firefox").await.unwrap(), 2);
    assert_eq!(controller.unblock("firefox").await.unwrap(), 2);
}

#[tokio::test]
async fn focus_policy_app_selection_updates_while_focus_is_active() {
    let backend = Arc::new(MockBackend::new(vec![
        window("firefox-window", "firefox"),
        window("editor-window", "code"),
    ]));
    let controller = controller(backend.clone());

    controller
        .set_focus_enabled(true, &BTreeSet::from(["firefox".into()]))
        .await
        .unwrap();
    controller
        .set_focus_enabled(true, &BTreeSet::from(["editor".into()]))
        .await
        .unwrap();

    let windows = backend.list_windows().await.unwrap();
    assert!(
        !windows
            .iter()
            .find(|item| item.id.as_str() == "firefox-window")
            .unwrap()
            .scratchpad
    );
    assert!(
        !windows
            .iter()
            .find(|item| item.id.as_str() == "editor-window")
            .unwrap()
            .scratchpad
    );
    assert_eq!(backend.close_requests().len(), 2);
    assert_eq!(controller.blocked_apps(), vec!["editor"]);
}

#[tokio::test]
async fn focus_mode_does_not_hide_the_window_while_requesting_close() {
    let backend = Arc::new(MockBackend::new(vec![window("focus-window", "firefox")]));
    let controller = controller(backend.clone());

    controller
        .set_focus_enabled(true, &BTreeSet::from(["firefox".into()]))
        .await
        .unwrap();

    let windows = backend.list_windows().await.unwrap();
    assert!(!windows[0].scratchpad);
    assert_eq!(
        backend.close_requests(),
        vec![WindowId::new("focus-window")]
    );

    controller
        .set_focus_enabled(false, &BTreeSet::new())
        .await
        .unwrap();
    assert_eq!(backend.close_requests().len(), 1);
    assert!(!backend.list_windows().await.unwrap()[0].scratchpad);
}

#[tokio::test]
async fn focus_mode_requests_close_for_all_existing_matching_windows() {
    let backend = Arc::new(MockBackend::new(vec![
        window("first", "firefox"),
        window("second", "org.mozilla.firefox"),
    ]));
    let controller = controller(backend.clone());

    controller
        .set_focus_enabled(true, &BTreeSet::from(["firefox".into()]))
        .await
        .unwrap();

    assert_eq!(backend.close_requests().len(), 2);
    assert!(
        backend
            .list_windows()
            .await
            .unwrap()
            .iter()
            .all(|window| !window.scratchpad)
    );
}

#[tokio::test]
async fn focus_mode_does_not_repeat_close_requests_for_window_events() {
    let backend = Arc::new(MockBackend::new(vec![window("focus-window", "firefox")]));
    let controller = controller(backend.clone());

    controller
        .set_focus_enabled(true, &BTreeSet::from(["firefox".into()]))
        .await
        .unwrap();
    for _ in 0..3 {
        controller
            .handle_event(WindowEvent::Updated(window("focus-window", "firefox")))
            .await
            .unwrap();
    }

    let focused = window("focus-window", "firefox");
    controller
        .handle_event(WindowEvent::FocusChanged(Some(focused.clone())))
        .await
        .unwrap();
    controller
        .handle_event(WindowEvent::FocusChanged(None))
        .await
        .unwrap();
    controller
        .handle_event(WindowEvent::FocusChanged(Some(focused)))
        .await
        .unwrap();

    assert_eq!(backend.close_requests().len(), 2);
}

#[tokio::test]
async fn focus_mode_requests_close_for_new_matching_windows() {
    let backend = Arc::new(MockBackend::new(vec![]));
    let controller = controller(backend.clone());
    controller
        .set_focus_enabled(true, &BTreeSet::from(["firefox".into()]))
        .await
        .unwrap();

    let opened = window("new-firefox", "org.mozilla.firefox");
    backend.emit(WindowEvent::Opened(opened.clone())).await;
    controller
        .handle_event(WindowEvent::Opened(opened))
        .await
        .unwrap();

    assert_eq!(backend.close_requests(), vec![WindowId::new("new-firefox")]);
    assert!(!backend.list_windows().await.unwrap()[0].scratchpad);
}

#[tokio::test]
async fn a_closed_focus_window_can_be_restricted_if_it_reopens() {
    let backend = Arc::new(MockBackend::new(vec![window("a", "firefox")]));
    let controller = controller(backend.clone());
    controller
        .set_focus_enabled(true, &BTreeSet::from(["firefox".into()]))
        .await
        .unwrap();

    backend.emit(WindowEvent::Closed(WindowId::new("a"))).await;
    controller
        .handle_event(WindowEvent::Closed(WindowId::new("a")))
        .await
        .unwrap();
    let reopened = window("a", "firefox");
    backend.emit(WindowEvent::Opened(reopened.clone())).await;
    controller
        .handle_event(WindowEvent::Opened(reopened))
        .await
        .unwrap();

    assert_eq!(backend.close_requests().len(), 2);
}

#[tokio::test]
async fn does_not_take_user_scratchpad_window() {
    let mut existing = window("user-hidden", "firefox");
    existing.scratchpad = true;
    let backend = Arc::new(MockBackend::new(vec![existing]));
    let controller = controller(backend.clone());

    assert_eq!(controller.block("firefox").await.unwrap(), 0);
    assert_eq!(controller.unblock("firefox").await.unwrap(), 0);
    assert!(backend.list_windows().await.unwrap()[0].scratchpad);
}

#[tokio::test]
async fn unblock_restores_only_owned_windows() {
    let mut user_window = window("user", "firefox");
    user_window.scratchpad = true;
    let backend = Arc::new(MockBackend::new(vec![
        window("managed", "firefox"),
        user_window,
    ]));
    let controller = controller(backend.clone());
    controller.block("firefox").await.unwrap();

    assert_eq!(controller.unblock("firefox").await.unwrap(), 1);
    let windows = backend.list_windows().await.unwrap();
    assert!(
        !windows
            .iter()
            .find(|window| window.id.as_str() == "managed")
            .unwrap()
            .scratchpad
    );
    assert!(
        windows
            .iter()
            .find(|window| window.id.as_str() == "user")
            .unwrap()
            .scratchpad
    );
}

#[tokio::test]
async fn closed_window_discards_its_receipt() {
    let backend = Arc::new(MockBackend::new(vec![window("a", "firefox")]));
    let controller = controller(backend.clone());
    controller.block("firefox").await.unwrap();

    controller
        .handle_event(WindowEvent::Closed(WindowId::new("a")))
        .await
        .unwrap();

    assert_eq!(controller.unblock("firefox").await.unwrap(), 0);
}

#[tokio::test]
async fn reconnect_reconciles_a_fresh_snapshot() {
    let backend = Arc::new(MockBackend::new(vec![window("a", "firefox")]));
    let controller = controller(backend.clone());
    controller.block("firefox").await.unwrap();
    controller
        .handle_event(WindowEvent::BackendDisconnected)
        .await
        .unwrap();
    backend.replace_windows(vec![window("a-new-session", "firefox")]);

    controller
        .handle_event(WindowEvent::BackendReconnected)
        .await
        .unwrap();

    assert!(backend.list_windows().await.unwrap()[0].scratchpad);
}

#[tokio::test]
async fn shutdown_restores_owned_windows() {
    let backend = Arc::new(MockBackend::new(vec![window("a", "firefox")]));
    let controller = controller(backend.clone());
    controller.block("firefox").await.unwrap();

    controller.restore_on_shutdown().await.unwrap();

    assert!(!backend.list_windows().await.unwrap()[0].scratchpad);
}

#[tokio::test]
async fn shutdown_restores_multiple_windows_concurrently() {
    let backend = Arc::new(MockBackend::new(vec![
        window("a", "firefox"),
        window("b", "firefox"),
    ]));
    let controller = controller(backend.clone());
    controller.block("firefox").await.unwrap();
    backend.synchronize_restorations(2);

    tokio::time::timeout(
        std::time::Duration::from_secs(1),
        controller.restore_on_shutdown(),
    )
    .await
    .expect("shutdown restoration should not serialize slow desktop requests")
    .unwrap();

    assert!(
        backend
            .list_windows()
            .await
            .unwrap()
            .iter()
            .all(|window| !window.scratchpad)
    );
}

#[tokio::test]
async fn shutdown_retains_receipts_after_a_transient_restore_failure() {
    let backend = Arc::new(MockBackend::new(vec![window("a", "firefox")]));
    let controller = controller(backend.clone());
    controller.block("firefox").await.unwrap();
    backend.fail_next_restorations(1);

    assert!(controller.restore_on_shutdown().await.is_err());
    assert!(backend.list_windows().await.unwrap()[0].scratchpad);
    controller.restore_on_shutdown().await.unwrap();
    assert!(!backend.list_windows().await.unwrap()[0].scratchpad);
}

#[tokio::test]
async fn unsupported_restriction_fails_without_claiming_a_block() {
    let backend = Arc::new(MockBackend::new(vec![window("a", "firefox")]));
    backend.set_capabilities(Capabilities {
        list_windows: true,
        focused_window: true,
        window_events: true,
        hide: false,
        minimize: false,
        restore: false,
        close: false,
    });
    let controller = controller(backend);

    let error = controller
        .block("firefox")
        .await
        .expect_err("unsupported backend must fail");

    assert!(error.to_string().contains("supported"));
    assert!(controller.blocked_apps().is_empty());
    let focus_error = controller
        .set_focus_enabled(true, &BTreeSet::from(["firefox".into()]))
        .await
        .expect_err("Focus must fail clearly without close support");
    assert!(focus_error.to_string().contains("close"));
    assert!(!controller.policy_status().unwrap().focus_enabled);
}

#[tokio::test]
async fn removing_one_reason_keeps_window_restricted_until_last_reason_clears() {
    let backend = Arc::new(MockBackend::new(vec![window("a", "firefox")]));
    let controller = controller(backend.clone());

    controller
        .set_reason("firefox", BlockReason::Focus, true)
        .await
        .unwrap();
    controller
        .set_reason("firefox", BlockReason::Budget, true)
        .await
        .unwrap();
    assert_eq!(controller.blocked_apps(), vec!["firefox"]);

    assert_eq!(
        controller
            .set_reason("firefox", BlockReason::Focus, false)
            .await
            .unwrap(),
        0
    );
    assert!(backend.list_windows().await.unwrap()[0].scratchpad);
    assert_eq!(controller.blocked_apps(), vec!["firefox"]);

    assert_eq!(
        controller
            .set_reason("firefox", BlockReason::Budget, false)
            .await
            .unwrap(),
        1
    );
    assert!(!backend.list_windows().await.unwrap()[0].scratchpad);
    assert!(controller.blocked_apps().is_empty());
}

#[tokio::test]
async fn manual_unblock_does_not_clear_focus_reason() {
    let backend = Arc::new(MockBackend::new(vec![window("a", "firefox")]));
    let controller = controller(backend.clone());
    controller.block("firefox").await.unwrap();
    controller
        .set_reason("firefox", BlockReason::Focus, true)
        .await
        .unwrap();

    assert_eq!(controller.unblock("firefox").await.unwrap(), 1);
    assert!(!backend.list_windows().await.unwrap()[0].scratchpad);
    assert_eq!(backend.close_requests().len(), 1);

    assert_eq!(
        controller
            .set_reason("firefox", BlockReason::Focus, false)
            .await
            .unwrap(),
        0
    );
    assert!(!backend.list_windows().await.unwrap()[0].scratchpad);
}

#[tokio::test]
async fn repeated_policy_update_retries_windows_after_transient_failure() {
    let backend = Arc::new(MockBackend::new(vec![window("a", "firefox")]));
    backend.fail_next_restrictions(1);
    let controller = controller(backend.clone());
    let apps = std::collections::BTreeSet::from(["firefox".to_owned()]);

    assert!(
        controller
            .set_reason("firefox", BlockReason::Budget, true)
            .await
            .is_err()
    );
    assert!(controller.blocked_apps().contains(&"firefox".to_owned()));

    assert_eq!(
        controller
            .replace_reason_apps(BlockReason::Budget, &apps)
            .await
            .expect("a repeated policy update should retry enforcement"),
        1
    );
    assert!(backend.list_windows().await.unwrap()[0].scratchpad);
}

#[tokio::test]
async fn overlapping_window_identities_remain_blocked_until_all_matching_apps_unblock() {
    let mut firefox = window("a", "firefox");
    firefox.desktop_app_id = Some("org.mozilla.firefox".into());
    let backend = Arc::new(MockBackend::new(vec![firefox]));
    let matcher = ApplicationMatcher::new(BTreeMap::from([
        ("browser-one".into(), vec!["firefox".into()]),
        ("browser-two".into(), vec!["org.mozilla.firefox".into()]),
    ]));
    let controller = EnforcementController::new(
        backend.clone(),
        matcher,
        RestrictionStrategy::Auto,
        true,
        true,
    );

    controller
        .set_reason("browser-one", BlockReason::Focus, true)
        .await
        .unwrap();
    controller
        .set_reason("browser-two", BlockReason::Budget, true)
        .await
        .unwrap();
    assert_eq!(
        controller
            .set_reason("browser-one", BlockReason::Focus, false)
            .await
            .unwrap(),
        0
    );
    assert!(backend.list_windows().await.unwrap()[0].scratchpad);
    assert_eq!(
        controller
            .set_reason("browser-two", BlockReason::Budget, false)
            .await
            .unwrap(),
        1
    );
    assert!(!backend.list_windows().await.unwrap()[0].scratchpad);
}

#[tokio::test]
async fn failed_restore_keeps_receipt_for_a_later_unblock_retry() {
    let backend = Arc::new(MockBackend::new(vec![window("a", "firefox")]));
    backend.fail_next_restorations(1);
    let controller = controller(backend.clone());
    controller.block("firefox").await.unwrap();

    assert!(controller.unblock("firefox").await.is_err());
    assert!(controller.blocked_apps().is_empty());
    assert!(backend.list_windows().await.unwrap()[0].scratchpad);

    assert_eq!(
        controller
            .unblock("firefox")
            .await
            .expect("a repeated unblock should retry restoration"),
        1
    );
    assert!(!backend.list_windows().await.unwrap()[0].scratchpad);
}

#[tokio::test]
async fn changing_budget_key_case_keeps_the_window_restricted() {
    let backend = Arc::new(MockBackend::new(vec![window("a", "firefox")]));
    let controller = controller(backend);
    for (app, expected_changes) in [("firefox", 1), ("Firefox", 0)] {
        let changes = controller
            .replace_reason_apps(BlockReason::Budget, &[app.to_owned()].into())
            .await
            .unwrap();
        assert_eq!(changes, expected_changes);
    }
}

#[tokio::test]
async fn focus_does_not_close_a_conflicting_strong_identity_with_a_shared_instance() {
    let mut other = window("other", "unselected-browser");
    other.instance = Some("firefox".into());
    let backend = Arc::new(MockBackend::new(vec![other]));
    let controller = controller(backend.clone());
    controller
        .set_focus_enabled(true, &["firefox".to_owned()].into())
        .await
        .unwrap();
    assert!(backend.close_requests().is_empty());
}

#[tokio::test]
async fn budget_sweep_attempts_later_windows_after_an_operation_fails() {
    let backend = Arc::new(MockBackend::new(vec![
        window("a", "firefox"),
        window("b", "firefox"),
        window("c", "code"),
    ]));
    backend.fail_next_restrictions(1);
    let controller = controller(backend.clone());
    let targets = ["firefox".into(), "editor".into()].into();
    assert!(
        controller
            .replace_reason_apps(BlockReason::Budget, &targets)
            .await
            .is_err()
    );
    let windows = backend.list_windows().await.unwrap();
    assert_eq!(windows[0].id.as_str(), "a");
    assert!(!windows[0].scratchpad);
    assert!(windows[1].scratchpad);
    assert!(windows[2].scratchpad);
}

#[tokio::test]
async fn windows_left_hidden_on_unblock_are_still_restored_on_shutdown() {
    let backend = Arc::new(MockBackend::new(vec![window("a", "firefox")]));
    let controller = EnforcementController::new(
        backend.clone(),
        matcher(),
        RestrictionStrategy::Auto,
        false,
        true,
    );
    controller.block("firefox").await.unwrap();
    assert_eq!(controller.unblock("firefox").await.unwrap(), 0);
    assert!(backend.list_windows().await.unwrap()[0].scratchpad);
    controller.reconcile().await.unwrap();
    assert!(backend.list_windows().await.unwrap()[0].scratchpad);
    controller.restore_on_shutdown().await.unwrap();
    assert!(!backend.list_windows().await.unwrap()[0].scratchpad);
}
