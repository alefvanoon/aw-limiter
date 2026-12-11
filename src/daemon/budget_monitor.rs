use std::collections::{BTreeMap, BTreeSet};

use jiff::{ZonedDateTime, civil::Date};
use tokio::{
    sync::{mpsc, watch},
    time::{Instant, sleep_until},
};

use crate::{
    activitywatch::ActivityWatchClient,
    config::{ActivityWatchConfig, AppConfig},
    dashboard::DashboardPolicy,
    enforcement::{
        budget::{
            BUDGET_POLL_INTERVAL, apps_over_budget, local_day_bounds, local_day_start, local_now,
        },
        matcher::ApplicationMatcher,
    },
    error::{Error, Result},
};

#[derive(Clone)]
pub(super) struct BudgetRules {
    pub revision: u64,
    apps: BTreeMap<String, AppConfig>,
    activitywatch: ActivityWatchConfig,
    site_limits: BTreeMap<String, u64>,
}

impl BudgetRules {
    pub fn from_policy(revision: u64, policy: &DashboardPolicy) -> Self {
        let apps = policy
            .daily_limits
            .iter()
            .filter_map(|(key, limit)| {
                let profile = policy.app_profiles.get(key)?;
                Some((
                    key.clone(),
                    AppConfig {
                        aliases: profile.aliases.clone(),
                        daily_limit_seconds: Some(*limit),
                    },
                ))
            })
            .collect();
        Self {
            revision,
            apps,
            activitywatch: policy.settings.activitywatch.clone(),
            site_limits: policy.daily_site_limits.clone(),
        }
    }

    pub fn enabled(&self) -> bool {
        !self.apps.is_empty()
    }

    pub fn website_enabled(&self) -> bool {
        !self.site_limits.is_empty()
    }

    fn enabled_for(&self, kind: BudgetKind) -> bool {
        match kind {
            BudgetKind::Apps => self.enabled(),
            BudgetKind::Websites => self.website_enabled(),
        }
    }

    async fn evaluate(
        &self,
        client: &Result<ActivityWatchClient>,
        kind: BudgetKind,
        now: &ZonedDateTime,
    ) -> Result<BTreeSet<String>> {
        if !self.enabled_for(kind) {
            return Ok(BTreeSet::new());
        }
        let client = client
            .as_ref()
            .map_err(|error| Error::ActivityWatchUnavailable(error.to_string()))?;
        let (start, end) = local_day_bounds(now)?;
        match kind {
            BudgetKind::Apps => {
                let (_, usage) = client.app_usage(&start, &end).await?;
                let matcher = ApplicationMatcher::new(
                    self.apps
                        .iter()
                        .map(|(key, app)| (key.clone(), app.aliases.clone()))
                        .collect(),
                );
                Ok(apps_over_budget(&self.apps, &matcher, &usage))
            }
            BudgetKind::Websites => {
                let (_, usage) = client.website_usage(&start, &end).await?;
                Ok(crate::website::over_limit(&self.site_limits, &usage))
            }
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum BudgetKind {
    Apps,
    Websites,
}

pub(super) struct BudgetEvaluation {
    pub revision: u64,
    pub date: Date,
    pub kind: BudgetKind,
    /// Startup and local-day resets are delivered before the first query.
    pub blocked: Option<Result<BTreeSet<String>>>,
}

pub(super) async fn monitor(
    rules: watch::Receiver<BudgetRules>,
    evaluations: mpsc::Sender<BudgetEvaluation>,
) {
    tokio::join!(
        monitor_kind(BudgetKind::Apps, rules.clone(), evaluations.clone()),
        monitor_kind(BudgetKind::Websites, rules, evaluations),
    );
}

async fn monitor_kind(
    kind: BudgetKind,
    mut rules: watch::Receiver<BudgetRules>,
    evaluations: mpsc::Sender<BudgetEvaluation>,
) {
    let mut config = rules.borrow().activitywatch.clone();
    let mut client = ActivityWatchClient::new(&config);
    let mut announced_date = None;

    loop {
        let current = rules.borrow_and_update().clone();
        if current.activitywatch != config {
            config = current.activitywatch.clone();
            client = ActivityWatchClient::new(&config);
        }

        let now = local_now();
        let date = now.date();
        let enabled = current.enabled_for(kind);
        if enabled && announced_date != Some(date) {
            let evaluation = BudgetEvaluation {
                revision: current.revision,
                date,
                kind,
                blocked: None,
            };
            if evaluations.send(evaluation).await.is_err() {
                return;
            }
            announced_date = Some(date);
        }
        let next_day = date.tomorrow().ok().and_then(local_day_start);
        let rollover = next_day
            .and_then(|next_day| {
                std::time::Duration::try_from(next_day.timestamp() - now.timestamp()).ok()
            })
            .filter(|delay| !delay.is_zero())
            .map(|delay| Instant::now() + delay);

        let blocked = tokio::select! {
            changed = rules.changed() => {
                if changed.is_err() { return; }
                continue;
            }
            _ = sleep_until(rollover.unwrap_or_else(Instant::now)), if enabled && rollover.is_some() => {
                continue;
            }
            blocked = current.evaluate(&client, kind, &now) => blocked,
        };
        let evaluation = BudgetEvaluation {
            revision: current.revision,
            date,
            kind,
            blocked: Some(blocked),
        };
        if evaluations.send(evaluation).await.is_err() {
            return;
        }
        let next_poll = Instant::now() + BUDGET_POLL_INTERVAL;
        tokio::select! {
            changed = rules.changed() => {
                if changed.is_err() { return; }
            }
            _ = sleep_until(rollover.map_or(next_poll, |deadline| deadline.min(next_poll))), if enabled => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::{
        Json, Router,
        http::StatusCode,
        routing::{get, post},
    };
    use serde_json::{Value, json};
    use tokio::{net::TcpListener, time::timeout};

    use crate::dashboard::ManagedAppProfile;

    #[tokio::test]
    async fn website_daily_limit_blocks_matching_active_activitywatch_usage() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base_url = format!("http://{}/", listener.local_addr().unwrap());
        let now = local_now();
        let day_start = local_day_start(now.date()).unwrap();
        let timestamp = now
            .timestamp()
            .checked_sub(std::time::Duration::from_secs(90))
            .unwrap()
            .max(day_start.timestamp())
            .to_string();
        let app = Router::new()
            .route(
                "/api/0/info",
                get(|| async { Json(json!({"hostname": "test"})) }),
            )
            .route(
                "/api/0/buckets/",
                get(|| async {
                    Json(json!({
                        "window": {"type": "currentwindow", "hostname": "test"},
                        "afk": {"type": "afkstatus", "hostname": "test"},
                        "aw-watcher-web-brave_test": {"type": "web.tab.current", "hostname": "test"}
                    }))
                }),
            )
            .route(
                "/api/0/query/",
                post(move |Json(_query): Json<Value>| async move {
                    Json(json!([[{
                        "timestamp": timestamp,
                        "duration": 120,
                        "data": {"url": "https://news.example.org/article"}
                    }]]))
                }),
            );
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });

        let mut policy = DashboardPolicy::default();
        policy.settings.activitywatch.base_url = base_url;
        policy.daily_site_limits.insert("example.org".into(), 60);
        let rules = BudgetRules::from_policy(1, &policy);
        let client = ActivityWatchClient::new(&policy.settings.activitywatch);

        let blocked = rules
            .evaluate(&client, BudgetKind::Websites, &local_now())
            .await
            .unwrap();

        server.abort();
        assert_eq!(blocked, BTreeSet::from(["example.org".to_owned()]));
    }

    #[tokio::test]
    async fn same_day_policy_updates_do_not_clear_budget_blocks_when_activitywatch_is_down() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base_url = format!("http://{}/", listener.local_addr().unwrap());
        let app = Router::new()
            .route(
                "/api/0/info",
                get(|| async { Json(json!({"hostname": "test"})) }),
            )
            .route(
                "/api/0/buckets/",
                get(|| async {
                    Json(json!({
                        "window": {"type": "currentwindow", "hostname": "test"},
                        "afk": {"type": "afkstatus", "hostname": "test"},
                        "aw-watcher-web-brave_test": {"type": "web.tab.current", "hostname": "test"}
                    }))
                }),
            )
            .route(
                "/api/0/query/",
                post(|| async { StatusCode::SERVICE_UNAVAILABLE }),
            );
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });

        let mut policy = DashboardPolicy::default();
        policy.settings.activitywatch.base_url = base_url;
        policy.app_profiles.insert(
            "firefox".into(),
            ManagedAppProfile {
                name: "Firefox".into(),
                aliases: vec!["firefox".into()],
            },
        );
        policy.daily_limits.insert("firefox".into(), 60);
        policy.daily_site_limits.insert("example.org".into(), 60);
        let (rules_tx, rules_rx) = watch::channel(BudgetRules::from_policy(1, &policy));
        let (evaluations, mut results) = mpsc::channel(10);
        let monitor = tokio::spawn(monitor(rules_rx, evaluations));

        let mut initial_apps = Vec::new();
        let mut initial_websites = Vec::new();
        for _ in 0..4 {
            let evaluation = timeout(std::time::Duration::from_secs(2), results.recv())
                .await
                .expect("initial budget evaluation should arrive")
                .expect("monitor should stay alive");
            match evaluation.kind {
                BudgetKind::Apps => initial_apps.push(evaluation.blocked),
                BudgetKind::Websites => initial_websites.push(evaluation.blocked),
            }
        }
        for initial in [&initial_apps, &initial_websites] {
            assert_eq!(initial.len(), 2);
            assert!(initial[0].is_none(), "startup should clear stale blocks");
            assert!(matches!(initial[1], Some(Err(_))));
        }

        let mut updated_policy = policy;
        updated_policy.settings.enforcement.restore_on_shutdown = false;
        rules_tx.send_replace(BudgetRules::from_policy(2, &updated_policy));

        for _ in 0..2 {
            let evaluation = timeout(std::time::Duration::from_secs(2), results.recv())
                .await
                .expect("updated budget evaluation should arrive")
                .expect("monitor should stay alive");
            assert!(matches!(evaluation.blocked, Some(Err(_))));
        }

        monitor.abort();
        server.abort();
    }

    #[tokio::test]
    async fn a_slow_website_query_does_not_delay_app_budget_results() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base_url = format!("http://{}/", listener.local_addr().unwrap());
        let app = Router::new()
            .route(
                "/api/0/info",
                get(|| async { Json(json!({"hostname": "test"})) }),
            )
            .route(
                "/api/0/buckets/",
                get(|| async {
                    Json(json!({
                        "window": {"type": "currentwindow", "hostname": "test"},
                        "afk": {"type": "afkstatus", "hostname": "test"},
                        "aw-watcher-web-brave_test": {"type": "web.tab.current", "hostname": "test"}
                    }))
                }),
            )
            .route(
                "/api/0/query/",
                post(|Json(query): Json<Value>| async move {
                    if query.to_string().contains("aw-watcher-web-brave_test") {
                        std::future::pending::<()>().await;
                    }
                    Json(json!([[{
                        "timestamp": "2026-01-01T10:00:00Z",
                        "duration": 120,
                        "data": {"app": "Code"}
                    }]]))
                }),
            );
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });

        let mut policy = DashboardPolicy::default();
        policy.settings.activitywatch.base_url = base_url;
        policy.app_profiles.insert(
            "code".into(),
            ManagedAppProfile {
                name: "Code".into(),
                aliases: vec!["Code".into()],
            },
        );
        policy.daily_limits.insert("code".into(), 60);
        policy.daily_site_limits.insert("example.org".into(), 60);
        let (_rules, rules_rx) = watch::channel(BudgetRules::from_policy(0, &policy));
        let (evaluations, mut results) = mpsc::channel(10);
        let monitor = tokio::spawn(monitor(rules_rx, evaluations));

        let result = timeout(std::time::Duration::from_secs(2), async {
            while let Some(evaluation) = results.recv().await {
                if evaluation.kind == BudgetKind::Apps
                    && let Some(result) = evaluation.blocked
                {
                    return result;
                }
            }
            panic!("budget monitor exited");
        })
        .await;
        monitor.abort();
        server.abort();
        assert_eq!(
            result
                .expect("app result should arrive while the website request is stalled")
                .unwrap(),
            BTreeSet::from(["code".to_owned()])
        );
    }
}
