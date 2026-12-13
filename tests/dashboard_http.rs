use std::collections::{BTreeMap, BTreeSet};

use aw_limiter::{
    dashboard::{DashboardAppProfile, DashboardPolicy, DashboardStatus, ManagedAppProfile},
    dashboard_server::{
        DashboardHttpState, DashboardOperation, PolicyWriteError, authorize_mutating_request,
        router,
    },
    timer::{
        DayView, Durations, FocusModeKind, FocusModeView, TimerCommand, TimerMode, TimerPhase,
        TimerScreen, TimerView,
    },
};
use axum::{
    body::{Body, to_bytes},
    http::{Request, StatusCode},
};
use tokio::sync::{mpsc, watch};
use tower::ServiceExt;

const AUTHORITY: &str = "127.0.0.1:49152";
const ORIGIN: &str = "http://127.0.0.1:49152";
const TOKEN: &str = "test-session-token";

#[test]
fn same_origin_request_with_session_cookie_is_authorized() {
    assert!(authorize_mutating_request(
        Some(AUTHORITY),
        Some(ORIGIN),
        Some("aw_limiter_session=test-session-token"),
        AUTHORITY,
        ORIGIN,
        TOKEN,
    ));
}

#[test]
fn mutating_request_rejects_foreign_origin_or_host() {
    assert!(!authorize_mutating_request(
        Some(AUTHORITY),
        Some("http://evil.example"),
        Some("aw_limiter_session=test-session-token"),
        AUTHORITY,
        ORIGIN,
        TOKEN,
    ));
    assert!(!authorize_mutating_request(
        Some("localhost:49152"),
        Some(ORIGIN),
        Some("aw_limiter_session=test-session-token"),
        AUTHORITY,
        ORIGIN,
        TOKEN,
    ));
}

#[test]
fn mutating_request_requires_exact_session_cookie() {
    for cookie in [None, Some("aw_limiter_session=wrong"), Some("other=x")] {
        assert!(!authorize_mutating_request(
            Some(AUTHORITY),
            Some(ORIGIN),
            cookie,
            AUTHORITY,
            ORIGIN,
            TOKEN,
        ));
    }
}

fn app() -> (axum::Router, mpsc::Receiver<DashboardOperation>) {
    app_with(test_status(), "http://localhost:5600/")
}

fn app_with(
    status: DashboardStatus,
    aw_url: &str,
) -> (axum::Router, mpsc::Receiver<DashboardOperation>) {
    let (operations, receiver) = mpsc::channel(2);
    let mut policy = DashboardPolicy {
        version: 1,
        focus_apps: BTreeSet::from(["firefox".into()]),
        daily_limits: BTreeMap::new(),
        focus_sites: BTreeSet::new(),
        daily_site_limits: BTreeMap::new(),
        app_profiles: BTreeMap::from([(
            "firefox".into(),
            ManagedAppProfile {
                name: "Firefox".into(),
                aliases: vec!["firefox".into()],
            },
        )]),
        settings: Default::default(),
    };
    policy.settings.activitywatch.base_url = aw_url.to_owned();
    let (_, status_receiver) = watch::channel(status);
    let (_, policy_receiver) = watch::channel(aw_limiter::dashboard_server::PublishedPolicy {
        revision: 0,
        policy,
    });
    let state = DashboardHttpState::new(
        operations,
        status_receiver,
        policy_receiver,
        aw_limiter::website::bridge::WebsiteBridge::default(),
        AUTHORITY.into(),
        TOKEN.into(),
    );
    (router(state), receiver)
}

#[tokio::test]
async fn installed_icons_are_served_only_for_known_profile_keys() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("app.svg");
    std::fs::write(&path, "<svg/>").unwrap();
    let mut status = test_status();
    status.app_profiles[0].icon_path = Some(path);
    let (app, _) = app_with(status, "http://localhost:5600/");
    for (key, expected) in [
        ("firefox", StatusCode::OK),
        ("unknown", StatusCode::NOT_FOUND),
    ] {
        let response = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri(format!("/api/icons/{key}"))
                    .header("host", AUTHORITY)
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), expected);
        if expected == StatusCode::OK {
            assert_eq!(response.headers()["content-type"], "image/svg+xml");
            assert!(
                response.headers()["content-security-policy"]
                    .to_str()
                    .unwrap()
                    .contains("sandbox")
            );
        }
    }
}

#[tokio::test]
async fn todays_usage_uses_configured_aw_and_returns_only_app_totals() {
    use axum::{
        Json,
        routing::{get, post},
    };
    use serde_json::json;
    let aw = axum::Router::new()
        .route(
            "/api/0/info",
            get(|| async { Json(json!({"hostname": "test"})) }),
        )
        .route(
            "/api/0/buckets/",
            get(|| async {
                Json(json!({
                    "window-test": {"type":"currentwindow","hostname":"test"},
                    "afk-test": {"type":"afkstatus","hostname":"test"}
                }))
            }),
        )
        .route(
            "/api/0/query/",
            post(|Json(query): Json<serde_json::Value>| async move {
                assert!(
                    query["query"]
                        .as_array()
                        .unwrap()
                        .iter()
                        .any(|q| q.as_str().unwrap().contains("filter_period_intersect"))
                );
                Json(json!([[{"timestamp":"2026-01-01T10:00:00Z","duration":36,
                "data":{"app":"Firefox","title":"private"}}]]))
            }),
        );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let service = tokio::spawn(async move { axum::serve(listener, aw).await.unwrap() });
    let (app, _) = app_with(test_status(), &format!("http://{address}"));
    let request = || {
        Request::builder()
            .uri("/api/usage")
            .header("host", AUTHORITY)
            .body(Body::empty())
            .unwrap()
    };
    let result = app.clone().oneshot(request()).await.unwrap();
    assert_eq!(result.status(), StatusCode::OK);
    let body = axum::body::to_bytes(result.into_body(), 4096)
        .await
        .unwrap();
    assert_eq!(
        serde_json::from_slice::<serde_json::Value>(&body).unwrap(),
        json!({"usage":[{"app":"Firefox","seconds":36.0}]})
    );
    service.abort();
    let _ = service.await;
    assert_eq!(
        app.oneshot(request()).await.unwrap().status(),
        StatusCode::SERVICE_UNAVAILABLE
    );
}

fn test_status() -> DashboardStatus {
    DashboardStatus {
        manual_focus_enabled: false,
        version: 1,
        daemon_running: true,
        backend: "i3".into(),
        backend_healthy: true,
        enforcement_available: true,
        focus_enforcement_available: true,
        capabilities: Default::default(),
        focus_enabled: false,
        focus_error: None,
        focus_apps: vec!["firefox".into()],
        app_profiles: vec![DashboardAppProfile {
            key: "firefox".into(),
            name: "Firefox".into(),
            aliases: vec!["firefox".into()],
            daily_limit_seconds: None,
            icon_path: None,
            installed: true,
            running: false,
            ambiguous: false,
            ambiguous_aliases: Vec::new(),
        }],
        blocked_apps: Vec::new(),
        budget_monitor_enabled: false,
        budget_monitor_healthy: false,
        budget_blocked: Vec::new(),
        website_budget_enabled: false,
        website_budget_healthy: false,
        website_budget_blocked: Vec::new(),
        updated_at: "2026-12-07T00:00:00Z".into(),
    }
}

#[tokio::test]
async fn dashboard_serves_the_page_and_its_local_module_assets() {
    let (app, _) = app();
    let response = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/")
                .header("host", AUTHORITY)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let cookie = response
        .headers()
        .get("set-cookie")
        .unwrap()
        .to_str()
        .unwrap();
    assert!(cookie.contains("HttpOnly"));
    assert!(cookie.contains("SameSite=Strict"));
    let html = to_bytes(response.into_body(), 64 * 1024).await.unwrap();
    let html = String::from_utf8_lossy(&html);
    assert!(html.contains("data-timer-view=\"focus_mode\""));
    assert!(html.contains("data-focus-mode=\"timer\""));
    assert!(html.contains("data-focus-mode=\"countdown\""));
    assert!(!html.contains("focus-mode-countdown"));

    for asset in [
        "/styles.css",
        "/pages.css",
        "/pages.mjs",
        "/dashboard.mjs",
        "/dashboard-core.mjs",
    ] {
        let response = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri(asset)
                    .header("host", AUTHORITY)
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK, "asset route {asset}");
    }
}

#[tokio::test]
async fn dashboard_rejects_cross_origin_policy_write_without_enqueuing_it() {
    let (app, mut operations) = app();
    let response = app
        .oneshot(
            Request::builder()
                .method("PUT")
                .uri("/api/policy")
                .header("host", AUTHORITY)
                .header("origin", "http://evil.example")
                .header("cookie", "aw_limiter_session=test-session-token")
                .header("content-type", "application/json")
                .body(Body::from(
                    r#"{"version":1,"focus_apps":[],"daily_limits":{}}"#,
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::FORBIDDEN);
    assert!(operations.try_recv().is_err());
}

#[tokio::test]
async fn dashboard_rejects_policy_bodies_over_64_kib() {
    let (app, mut operations) = app();
    let response = app
        .oneshot(
            Request::builder()
                .method("PUT")
                .uri("/api/policy")
                .header("host", AUTHORITY)
                .header("origin", ORIGIN)
                .header("cookie", "aw_limiter_session=test-session-token")
                .header("content-type", "application/json")
                .body(Body::from(vec![b' '; 64 * 1024 + 1]))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::PAYLOAD_TOO_LARGE);
    assert!(operations.try_recv().is_err());
}

#[tokio::test]
async fn authorized_policy_write_waits_for_the_daemon_acknowledgement() {
    let (app, mut operations) = app();
    let policy = DashboardPolicy {
        version: 1,
        focus_apps: BTreeSet::from(["firefox".into()]),
        daily_limits: BTreeMap::from([("firefox".into(), 3600)]),
        focus_sites: BTreeSet::new(),
        daily_site_limits: BTreeMap::new(),
        app_profiles: BTreeMap::from([(
            "firefox".into(),
            ManagedAppProfile {
                name: "Firefox".into(),
                aliases: vec!["firefox".into()],
            },
        )]),
        settings: Default::default(),
    };
    let mut submitted = serde_json::to_value(&policy).unwrap();
    submitted["expected_revision"] = serde_json::json!(0);
    let request = Request::builder()
        .method("PUT")
        .uri("/api/policy")
        .header("host", AUTHORITY)
        .header("origin", ORIGIN)
        .header("cookie", "aw_limiter_session=test-session-token")
        .header("content-type", "application/json")
        .body(Body::from(serde_json::to_vec(&submitted).unwrap()))
        .unwrap();
    let response_task = tokio::spawn(async move { app.oneshot(request).await.unwrap() });
    match operations.recv().await.unwrap() {
        DashboardOperation::SetPolicy {
            retain_api_key: false,
            expected_revision: 0,
            policy: requested,
            responder,
        } => {
            assert_eq!(*requested, policy);
            let mut stored = *requested;
            stored.settings.activitywatch.api_key = Some("private-test-key".into());
            responder
                .send(Ok(aw_limiter::dashboard_server::PublishedPolicy {
                    revision: 1,
                    policy: stored,
                }))
                .unwrap();
        }
        _ => {
            panic!("policy route queued the wrong operation")
        }
    }
    let response = response_task.await.unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let bytes = axum::body::to_bytes(response.into_body(), 65536)
        .await
        .unwrap();
    let policy: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(policy["retain_api_key"], true);
    assert_eq!(policy["revision"], 1);
    assert!(policy["settings"]["activitywatch"]["api_key"].is_null());
}

#[tokio::test]
async fn stale_policy_revision_returns_a_conflict_response() {
    let (app, mut operations) = app();
    let request = Request::builder()
        .method("PUT")
        .uri("/api/policy")
        .header("host", AUTHORITY)
        .header("origin", ORIGIN)
        .header("cookie", "aw_limiter_session=test-session-token")
        .header("content-type", "application/json")
        .body(Body::from(
            r#"{"version":1,"focus_apps":["firefox"],"daily_limits":{},"expected_revision":0}"#,
        ))
        .unwrap();
    let response_task = tokio::spawn(async move { app.oneshot(request).await.unwrap() });
    match operations.recv().await.unwrap() {
        DashboardOperation::SetPolicy {
            expected_revision: 0,
            responder,
            ..
        } => responder
            .send(Err(PolicyWriteError::Conflict))
            .expect("the request is waiting for its daemon response"),
        _ => panic!("policy route queued the wrong operation"),
    }

    let response = response_task.await.unwrap();
    assert_eq!(response.status(), StatusCode::CONFLICT);
    let body = axum::body::to_bytes(response.into_body(), 4096)
        .await
        .unwrap();
    let error: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert!(error["error"].as_str().unwrap().contains("policy changed"));
}

#[tokio::test]
async fn authorized_application_refresh_waits_for_daemon_discovery() {
    let (app, mut operations) = app();
    let request = Request::builder()
        .method("POST")
        .uri("/api/apps/refresh")
        .header("host", AUTHORITY)
        .header("origin", ORIGIN)
        .header("cookie", "aw_limiter_session=test-session-token")
        .body(Body::empty())
        .unwrap();
    let response_task = tokio::spawn(async move { app.oneshot(request).await.unwrap() });
    match operations.recv().await.unwrap() {
        DashboardOperation::RefreshApps { responder } => {
            responder.send(Ok(test_status())).unwrap();
        }
        _ => {
            panic!("application refresh queued the wrong operation")
        }
    }
    let response = response_task.await.unwrap();
    assert_eq!(response.status(), StatusCode::OK);
}

#[tokio::test]
async fn application_refresh_rejects_cross_origin_requests() {
    let (app, mut operations) = app();
    let response = app
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/apps/refresh")
                .header("host", AUTHORITY)
                .header("origin", "http://evil.example")
                .header("cookie", "aw_limiter_session=test-session-token")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::FORBIDDEN);
    assert!(operations.try_recv().is_err());
}

#[tokio::test]
async fn timer_commands_require_session_and_valid_actions() {
    let (app, mut queue) = app();
    for (origin, body, expected) in [
        (
            "http://foreign.test",
            r#"{"action":"reset"}"#,
            StatusCode::FORBIDDEN,
        ),
        (ORIGIN, r#"{"action":"invalid"}"#, StatusCode::BAD_REQUEST),
    ] {
        let response = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/api/timer")
                    .header("host", AUTHORITY)
                    .header("origin", origin)
                    .header("cookie", "aw_limiter_session=test-session-token")
                    .body(Body::from(body))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), expected);
    }
    assert!(queue.try_recv().is_err());
}

#[tokio::test]
async fn timer_replies_reflect_daemon_validation() {
    let (app, mut queue) = app();
    let task = tokio::spawn(
        app.oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/timer")
                .header("host", AUTHORITY)
                .header("origin", ORIGIN)
                .header("cookie", "aw_limiter_session=test-session-token")
                .body(Body::from(r#"{"action":"resume"}"#))
                .unwrap(),
        ),
    );
    let DashboardOperation::Timer {
        command: Some(_),
        responder,
    } = queue.recv().await.unwrap()
    else {
        panic!("expected timer command")
    };
    responder.send(Err("Timer is idle".into())).unwrap();
    assert_eq!(
        task.await.unwrap().unwrap().status(),
        StatusCode::BAD_REQUEST
    );
}

#[tokio::test]
async fn timer_view_selection_is_persisted_through_the_dashboard_api() {
    let (app, mut queue) = app();
    let task = tokio::spawn(
        app.oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/timer")
                .header("host", AUTHORITY)
                .header("origin", ORIGIN)
                .header("cookie", "aw_limiter_session=test-session-token")
                .body(Body::from(
                    r#"{"action":"select_view","view":"focus_mode"}"#,
                ))
                .unwrap(),
        ),
    );

    let DashboardOperation::Timer {
        command: Some(command),
        responder,
    } = queue.recv().await.unwrap()
    else {
        panic!("expected timer view selection command");
    };
    assert!(matches!(
        command,
        TimerCommand::SelectView {
            view: TimerScreen::FocusMode
        }
    ));
    responder
        .send(Ok(TimerView {
            sampled_at_ms: 0,
            selected_view: TimerScreen::FocusMode,
            mode: TimerMode::Focus,
            phase: TimerPhase::Idle,
            deadline_ms: None,
            remaining_ms: 25 * 60_000,
            duration_ms: 25 * 60_000,
            durations: Durations::default(),
            focus_mode: FocusModeView {
                mode: FocusModeKind::Timer,
                phase: TimerPhase::Idle,
                deadline_ms: None,
                remaining_ms: 0,
                elapsed_ms: 0,
                duration_ms: 0,
            },
            week: Vec::new(),
            today: DayView {
                date: "2026-12-12".into(),
                focus_seconds: 0,
                completed: 0,
            },
        }))
        .unwrap();

    let response = task.await.unwrap().unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(json["selected_view"], "focus_mode");
}

#[tokio::test]
async fn focus_request_rejects_unsupported_api_versions() {
    let (app, mut operations) = app();
    let request = Request::builder()
        .method("POST")
        .uri("/api/focus")
        .header("host", AUTHORITY)
        .header("origin", ORIGIN)
        .header("cookie", "aw_limiter_session=test-session-token")
        .header("content-type", "application/json")
        .body(Body::from(r#"{"version":2,"enabled":false}"#))
        .unwrap();
    let response_task = tokio::spawn(async move { app.oneshot(request).await.unwrap() });
    if let Some(DashboardOperation::SetFocus { responder, .. }) = operations.recv().await {
        responder.send(Ok(test_status())).unwrap();
    }
    let response = response_task.await.unwrap();
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    assert!(operations.try_recv().is_err());
}
