use std::{future::Future, sync::Arc, time::Duration};

use axum::{
    Router,
    body::Bytes,
    extract::{Path, State},
    http::{HeaderMap, HeaderValue, StatusCode, header},
    response::{IntoResponse, Response},
    routing::{get, post},
};
use serde::{Deserialize, Serialize};
use tokio::{
    net::TcpListener,
    sync::{mpsc, oneshot, watch},
    time::timeout,
};

use crate::{
    activitywatch::ActivityWatchClient,
    dashboard::{DASHBOARD_SCHEMA_VERSION, DashboardPolicy, DashboardStatus},
    enforcement::budget::local_day_bounds,
    timer::{TimerCommand, TimerView},
    website::bridge::WebsiteBridge,
};

const SESSION_COOKIE: &str = "aw_limiter_session";
const OPERATION_TIMEOUT: Duration = Duration::from_secs(30);

pub enum DashboardOperation {
    Timer {
        command: Option<TimerCommand>,
        responder: oneshot::Sender<std::result::Result<TimerView, String>>,
    },
    SetPolicy {
        retain_api_key: bool,
        expected_revision: u64,
        policy: Box<DashboardPolicy>,
        responder: oneshot::Sender<std::result::Result<PublishedPolicy, PolicyWriteError>>,
    },
    SetFocus {
        enabled: bool,
        responder: oneshot::Sender<std::result::Result<DashboardStatus, String>>,
    },
    RefreshApps {
        responder: oneshot::Sender<std::result::Result<DashboardStatus, String>>,
    },
}

#[derive(Clone, Debug)]
pub struct PublishedPolicy {
    pub revision: u64,
    pub policy: DashboardPolicy,
}

#[derive(Debug)]
pub enum PolicyWriteError {
    Conflict,
    Invalid(String),
}

#[derive(Clone)]
pub struct DashboardHttpState {
    operations: mpsc::Sender<DashboardOperation>,
    status: watch::Receiver<DashboardStatus>,
    policy: watch::Receiver<PublishedPolicy>,
    website_rules: WebsiteBridge,
    authority: Arc<str>,
    origin: Arc<str>,
    session: Arc<str>,
}

impl DashboardHttpState {
    pub fn new(
        operations: mpsc::Sender<DashboardOperation>,
        status: watch::Receiver<DashboardStatus>,
        policy: watch::Receiver<PublishedPolicy>,
        website_rules: WebsiteBridge,
        authority: String,
        session: String,
    ) -> Self {
        let origin = format!("http://{authority}");
        Self {
            operations,
            status,
            policy,
            website_rules,
            authority: Arc::from(authority),
            origin: Arc::from(origin),
            session: Arc::from(session),
        }
    }
}

pub fn router(state: DashboardHttpState) -> Router {
    Router::new()
        .route("/", get(index))
        .route("/{asset}", get(asset))
        .route("/api/timer", get(timer).post(update_timer))
        .route("/api/usage", get(usage))
        .route("/api/websites", get(websites))
        .route("/api/icons/{app}", get(icon))
        .route("/api/status", get(status))
        .route("/api/policy", get(policy).put(update_policy))
        .route("/api/focus", post(set_focus))
        .route("/api/apps/refresh", post(refresh_apps))
        .layer(axum::extract::DefaultBodyLimit::max(64 * 1024))
        .with_state(state)
}

pub async fn serve<F>(
    listener: TcpListener,
    state: DashboardHttpState,
    shutdown: F,
) -> std::io::Result<()>
where
    F: Future<Output = ()> + Send + 'static,
{
    axum::serve(listener, router(state))
        .with_graceful_shutdown(shutdown)
        .await
}

async fn index(State(state): State<DashboardHttpState>, headers: HeaderMap) -> Response {
    if !host_matches(&headers, &state.authority) {
        return forbidden();
    }
    let mut response = asset_response(
        "text/html; charset=utf-8",
        include_str!("../integrations/aw-limiter/dashboard/index.html"),
    );
    if let Ok(cookie) = HeaderValue::from_str(&format!(
        "{SESSION_COOKIE}={}; Path=/; HttpOnly; SameSite=Strict",
        state.session
    )) {
        response.headers_mut().insert(header::SET_COOKIE, cookie);
    }
    add_security_headers(&mut response);
    response
}

async fn asset(
    State(state): State<DashboardHttpState>,
    headers: HeaderMap,
    Path(asset): Path<String>,
) -> Response {
    if !host_matches(&headers, &state.authority) {
        return forbidden();
    }
    const JS: &str = "text/javascript; charset=utf-8";
    const CSS: &str = "text/css; charset=utf-8";
    macro_rules! bundled {
        ($file:literal) => {
            include_str!(concat!("../integrations/aw-limiter/dashboard/", $file))
        };
    }
    let (mime, source) = match asset.as_str() {
        "styles.css" => (CSS, bundled!("styles.css")),
        "pages.css" => (CSS, bundled!("pages.css")),
        "pages.mjs" => (JS, bundled!("pages.mjs")),
        "dashboard.mjs" => (JS, bundled!("dashboard.mjs")),
        "dashboard-core.mjs" => (JS, bundled!("dashboard-core.mjs")),
        _ => return StatusCode::NOT_FOUND.into_response(),
    };
    let mut response = asset_response(mime, source);
    add_security_headers(&mut response);
    response
}

async fn icon(
    State(state): State<DashboardHttpState>,
    headers: HeaderMap,
    Path(app): Path<String>,
) -> Response {
    if !host_matches(&headers, &state.authority) {
        return forbidden();
    }
    let path = state
        .status
        .borrow()
        .app_profiles
        .iter()
        .find(|profile| profile.key == app)
        .and_then(|profile| profile.icon_path.clone());
    let Some(path) = path else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let result = tokio::task::spawn_blocking(move || {
        use std::{fs::File, io::Read};
        const MAX_BYTES: u64 = 2 * 1024 * 1024;
        let mime = match path.extension()?.to_str()? {
            "svg" => "image/svg+xml",
            "png" => "image/png",
            _ => return None,
        };
        let file = File::open(path).ok()?;
        let meta = file.metadata().ok()?;
        if !meta.is_file() || meta.len() > MAX_BYTES {
            return None;
        }
        let mut bytes = Vec::new();
        file.take(MAX_BYTES + 1).read_to_end(&mut bytes).ok()?;
        (bytes.len() <= MAX_BYTES as usize).then_some((mime, bytes))
    })
    .await;
    let Ok(Some((mime, bytes))) = result else {
        return StatusCode::NOT_FOUND.into_response();
    };
    (
        [
            (header::CONTENT_TYPE, mime),
            (header::CACHE_CONTROL, "private, max-age=300"),
            (
                header::CONTENT_SECURITY_POLICY,
                "sandbox; default-src 'none'; style-src 'unsafe-inline'",
            ),
            (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
        ],
        bytes,
    )
        .into_response()
}

async fn usage(State(state): State<DashboardHttpState>, headers: HeaderMap) -> Response {
    if !host_matches(&headers, &state.authority) {
        return forbidden();
    }
    // ActivityWatch latency must not stall the daemon's enforcement loop.
    let config = state.policy.borrow().policy.settings.activitywatch.clone();
    let result = async {
        let client = ActivityWatchClient::new(&config)?;
        let (start, end) = local_day_bounds(&crate::enforcement::budget::local_now())?;
        client.app_usage(&start, &end).await
    }
    .await;
    match result {
        Ok((_, usage)) => {
            no_store(axum::Json(serde_json::json!({ "usage": usage })).into_response())
        }
        Err(error) => api_error(StatusCode::SERVICE_UNAVAILABLE, error.to_string()),
    }
}

async fn websites(State(state): State<DashboardHttpState>, headers: HeaderMap) -> Response {
    if !host_matches(&headers, &state.authority) {
        return forbidden();
    }
    let config = state.policy.borrow().policy.settings.activitywatch.clone();
    let result = async {
        let client = ActivityWatchClient::new(&config)?;
        let (start, end) = local_day_bounds(&crate::enforcement::budget::local_now())?;
        client.website_usage(&start, &end).await
    }
    .await;
    match result {
        Ok((status, sites)) => no_store(axum::Json(serde_json::json!({"available": true, "sites": sites, "web_buckets": status.web_buckets, "extension_connected": state.website_rules.connected()})).into_response()),
        Err(error) => no_store(axum::Json(serde_json::json!({"available": false, "sites": [], "error": error.to_string(), "extension_connected": state.website_rules.connected()})).into_response()),
    }
}

async fn timer(State(state): State<DashboardHttpState>, headers: HeaderMap) -> Response {
    if !host_matches(&headers, &state.authority) {
        return forbidden();
    }
    timer_operation(&state, None).await
}

async fn update_timer(
    State(state): State<DashboardHttpState>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    if !authorize_headers(&headers, &state) {
        return forbidden();
    }
    match serde_json::from_slice::<TimerCommand>(&body) {
        Ok(command) => timer_operation(&state, Some(command)).await,
        Err(error) => api_error(
            StatusCode::BAD_REQUEST,
            format!("invalid timer request: {error}"),
        ),
    }
}

async fn timer_operation(state: &DashboardHttpState, command: Option<TimerCommand>) -> Response {
    let (responder, response) = oneshot::channel();
    let request = async {
        state
            .operations
            .send(DashboardOperation::Timer { command, responder })
            .await
            .ok()?;
        response.await.ok()
    };
    match timeout(OPERATION_TIMEOUT, request).await {
        Ok(Some(Ok(view))) => no_store(axum::Json(view).into_response()),
        Ok(Some(Err(error))) => api_error(StatusCode::BAD_REQUEST, error),
        _ => api_error(
            StatusCode::SERVICE_UNAVAILABLE,
            "daemon did not respond to timer request",
        ),
    }
}

async fn status(State(state): State<DashboardHttpState>, headers: HeaderMap) -> Response {
    if !host_matches(&headers, &state.authority) {
        return forbidden();
    }
    status_response(
        state.status.borrow().clone(),
        &state.website_rules,
        state.policy.borrow().revision,
    )
}

async fn policy(State(state): State<DashboardHttpState>, headers: HeaderMap) -> Response {
    if !host_matches(&headers, &state.authority) {
        return forbidden();
    }
    policy_response(state.policy.borrow().clone())
}

#[derive(Deserialize)]
struct PolicyUpdate {
    #[serde(flatten)]
    policy: DashboardPolicy,
    #[serde(default)]
    retain_api_key: bool,
    expected_revision: u64,
}

fn policy_response(
    PublishedPolicy {
        revision,
        mut policy,
    }: PublishedPolicy,
) -> Response {
    #[derive(Serialize)]
    struct WebPolicy {
        #[serde(flatten)]
        policy: DashboardPolicy,
        revision: u64,
        retain_api_key: bool,
    }
    let retain_api_key = policy.settings.activitywatch.api_key.take().is_some();
    no_store(
        axum::Json(WebPolicy {
            policy,
            revision,
            retain_api_key,
        })
        .into_response(),
    )
}

fn status_response(
    status: DashboardStatus,
    bridge: &WebsiteBridge,
    policy_revision: u64,
) -> Response {
    #[derive(Serialize)]
    struct WebStatus {
        #[serde(flatten)]
        status: DashboardStatus,
        policy_revision: u64,
        website_enforcement: crate::website::bridge::BridgeStatus,
    }
    no_store(
        axum::Json(WebStatus {
            status,
            policy_revision,
            website_enforcement: bridge.status(),
        })
        .into_response(),
    )
}

async fn update_policy(
    State(state): State<DashboardHttpState>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    if !authorize_headers(&headers, &state) {
        return forbidden();
    }
    let PolicyUpdate {
        policy,
        retain_api_key,
        expected_revision,
    } = match serde_json::from_slice::<PolicyUpdate>(&body) {
        Ok(policy) => policy,
        Err(error) => {
            return api_error(
                StatusCode::BAD_REQUEST,
                format!("invalid policy JSON: {error}"),
            );
        }
    };
    let (responder, response) = oneshot::channel();
    let operation = DashboardOperation::SetPolicy {
        policy: Box::new(policy),
        retain_api_key,
        expected_revision,
        responder,
    };
    if timeout(OPERATION_TIMEOUT, state.operations.send(operation))
        .await
        .is_err()
    {
        return api_error(
            StatusCode::SERVICE_UNAVAILABLE,
            "daemon request queue timed out",
        );
    }
    match timeout(OPERATION_TIMEOUT, response).await {
        Ok(Ok(Ok(policy))) => policy_response(policy),
        Ok(Ok(Err(PolicyWriteError::Conflict))) => api_error(
            StatusCode::CONFLICT,
            "The policy changed. Review the current rules before saving again.",
        ),
        Ok(Ok(Err(PolicyWriteError::Invalid(error)))) => api_error(StatusCode::BAD_REQUEST, error),
        _ => api_error(
            StatusCode::SERVICE_UNAVAILABLE,
            "The policy save outcome is unknown. Reload the current policy before retrying.",
        ),
    }
}

#[derive(Deserialize)]
struct FocusRequest {
    version: u16,
    enabled: bool,
}

#[derive(Serialize)]
struct ApiError {
    error: String,
}

async fn set_focus(
    State(state): State<DashboardHttpState>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    if !authorize_headers(&headers, &state) {
        return forbidden();
    }
    let request = match serde_json::from_slice::<FocusRequest>(&body) {
        Ok(request) => request,
        Err(error) => {
            return api_error(
                StatusCode::BAD_REQUEST,
                format!("invalid Focus request: {error}"),
            );
        }
    };
    if request.version != DASHBOARD_SCHEMA_VERSION {
        return api_error(
            StatusCode::BAD_REQUEST,
            format!("unsupported dashboard API version {}", request.version),
        );
    }
    let (responder, response) = oneshot::channel();
    let operation = DashboardOperation::SetFocus {
        enabled: request.enabled,
        responder,
    };
    if timeout(OPERATION_TIMEOUT, state.operations.send(operation))
        .await
        .is_err()
    {
        return api_error(
            StatusCode::SERVICE_UNAVAILABLE,
            "daemon request queue timed out",
        );
    }
    match timeout(OPERATION_TIMEOUT, response).await {
        Ok(Ok(Ok(status))) => {
            status_response(status, &state.website_rules, state.policy.borrow().revision)
        }
        Ok(Ok(Err(error))) => api_error(StatusCode::BAD_REQUEST, error),
        _ => api_error(
            StatusCode::SERVICE_UNAVAILABLE,
            "daemon did not apply Focus state",
        ),
    }
}

async fn refresh_apps(State(state): State<DashboardHttpState>, headers: HeaderMap) -> Response {
    if !authorize_headers(&headers, &state) {
        return forbidden();
    }
    let (responder, response) = oneshot::channel();
    let operation = DashboardOperation::RefreshApps { responder };
    if timeout(OPERATION_TIMEOUT, state.operations.send(operation))
        .await
        .is_err()
    {
        return api_error(
            StatusCode::SERVICE_UNAVAILABLE,
            "daemon request queue timed out",
        );
    }
    match timeout(OPERATION_TIMEOUT, response).await {
        Ok(Ok(Ok(status))) => {
            status_response(status, &state.website_rules, state.policy.borrow().revision)
        }
        Ok(Ok(Err(error))) => api_error(StatusCode::SERVICE_UNAVAILABLE, error),
        _ => api_error(
            StatusCode::SERVICE_UNAVAILABLE,
            "daemon did not refresh the application catalog",
        ),
    }
}

pub fn authorize_mutating_request(
    host: Option<&str>,
    origin: Option<&str>,
    cookie: Option<&str>,
    expected_authority: &str,
    expected_origin: &str,
    expected_session: &str,
) -> bool {
    if host != Some(expected_authority) || origin != Some(expected_origin) {
        return false;
    }
    let mut matches = cookie
        .unwrap_or_default()
        .split(';')
        .filter_map(|part| part.trim().split_once('='))
        .filter(|(name, _)| *name == SESSION_COOKIE)
        .map(|(_, value)| value == expected_session);
    matches.next() == Some(true) && matches.next().is_none()
}

fn host_matches(headers: &HeaderMap, authority: &str) -> bool {
    headers
        .get(header::HOST)
        .and_then(|value| value.to_str().ok())
        == Some(authority)
}

fn authorize_headers(headers: &HeaderMap, state: &DashboardHttpState) -> bool {
    authorize_mutating_request(
        headers
            .get(header::HOST)
            .and_then(|value| value.to_str().ok()),
        headers
            .get(header::ORIGIN)
            .and_then(|value| value.to_str().ok()),
        headers
            .get(header::COOKIE)
            .and_then(|value| value.to_str().ok()),
        &state.authority,
        &state.origin,
        &state.session,
    )
}

fn asset_response(content_type: &'static str, content: &'static str) -> Response {
    let mut response = content.into_response();
    response
        .headers_mut()
        .insert(header::CONTENT_TYPE, HeaderValue::from_static(content_type));
    no_store(response)
}

fn add_security_headers(response: &mut Response) {
    response.headers_mut().insert(
        "content-security-policy",
        HeaderValue::from_static("default-src 'self'; script-src 'self'; style-src 'self'; connect-src 'self'; object-src 'none'; base-uri 'none'; frame-ancestors 'none'"),
    );
    response.headers_mut().insert(
        "x-content-type-options",
        HeaderValue::from_static("nosniff"),
    );
    response
        .headers_mut()
        .insert("referrer-policy", HeaderValue::from_static("no-referrer"));
}

fn no_store(mut response: Response) -> Response {
    response
        .headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    response
}

fn forbidden() -> Response {
    api_error(
        StatusCode::FORBIDDEN,
        "request host, origin, or session is not authorized",
    )
}

fn api_error(status: StatusCode, message: impl Into<String>) -> Response {
    let response = (
        status,
        axum::Json(ApiError {
            error: message.into(),
        }),
    )
        .into_response();
    no_store(response)
}
