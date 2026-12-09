use std::collections::{BTreeMap, BTreeSet};

use tokio::{
    sync::{mpsc, watch},
    time::sleep,
};

use crate::{
    activitywatch::ActivityWatchClient,
    config::{ActivityWatchConfig, AppConfig},
    dashboard::DashboardPolicy,
    enforcement::{
        budget::{BUDGET_POLL_INTERVAL, apps_over_budget, local_day_bounds},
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

    fn active(&self) -> bool {
        self.enabled() || !self.site_limits.is_empty()
    }

    async fn evaluate(
        &self,
        client: &Result<ActivityWatchClient>,
    ) -> (Result<BTreeSet<String>>, Result<BTreeSet<String>>) {
        if !self.enabled() && self.site_limits.is_empty() {
            return (Ok(BTreeSet::new()), Ok(BTreeSet::new()));
        }
        let client = client
            .as_ref()
            .map_err(|error| Error::ActivityWatchUnavailable(error.to_string()));
        let client = match client {
            Ok(client) => client,
            Err(error) => {
                let message = error.to_string();
                return (
                    Err(Error::ActivityWatchUnavailable(message.clone())),
                    Err(Error::ActivityWatchUnavailable(message)),
                );
            }
        };
        let bounds = local_day_bounds(chrono::Local::now());
        let (start, end) = match bounds {
            Ok(bounds) => bounds,
            Err(error) => {
                let message = error.to_string();
                return (
                    Err(Error::BudgetPeriod(message.clone())),
                    Err(Error::BudgetPeriod(message)),
                );
            }
        };
        let apps = if self.apps.is_empty() {
            Ok(BTreeSet::new())
        } else {
            match client.app_usage(&start, &end).await {
                Ok((_, usage)) => {
                    let matcher = ApplicationMatcher::new(
                        self.apps
                            .iter()
                            .map(|(key, app)| (key.clone(), app.aliases.clone()))
                            .collect(),
                    );
                    Ok(apps_over_budget(&self.apps, &matcher, &usage))
                }
                Err(error) => Err(error),
            }
        };
        let sites = if self.site_limits.is_empty() {
            Ok(BTreeSet::new())
        } else {
            match client.website_usage(&start, &end).await {
                Ok((_, usage)) => Ok(crate::website::over_limit(&self.site_limits, &usage)),
                Err(error) => Err(error),
            }
        };
        (apps, sites)
    }
}

pub(super) struct BudgetEvaluation {
    pub revision: u64,
    pub enabled: bool,
    pub blocked: Result<BTreeSet<String>>,
    pub blocked_sites: Result<BTreeSet<String>>,
}

pub(super) async fn monitor(
    mut rules: watch::Receiver<BudgetRules>,
    evaluations: mpsc::Sender<BudgetEvaluation>,
) {
    let mut config = rules.borrow().activitywatch.clone();
    let mut client = ActivityWatchClient::new(&config);

    loop {
        let current = rules.borrow_and_update().clone();
        if current.activitywatch != config {
            config = current.activitywatch.clone();
            client = ActivityWatchClient::new(&config);
        }

        let blocked = tokio::select! {
            changed = rules.changed() => {
                if changed.is_err() { return; }
                continue;
            }
            blocked = current.evaluate(&client) => blocked,
        };
        let evaluation = BudgetEvaluation {
            revision: current.revision,
            enabled: current.enabled(),
            blocked: blocked.0,
            blocked_sites: blocked.1,
        };
        if evaluations.send(evaluation).await.is_err() {
            return;
        }
        tokio::select! {
            changed = rules.changed() => {
                if changed.is_err() { return; }
            }
            _ = sleep(BUDGET_POLL_INTERVAL), if current.active() => {}
        }
    }
}
