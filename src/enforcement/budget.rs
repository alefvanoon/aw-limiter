use std::{
    collections::{BTreeMap, BTreeSet},
    time::Duration,
};

use chrono::{DateTime, Local, TimeZone};

use crate::{
    activitywatch::AppUsage,
    config::AppConfig,
    enforcement::matcher::ApplicationMatcher,
    error::{Error, Result},
};

pub const BUDGET_POLL_INTERVAL: Duration = Duration::from_secs(60);

pub fn apps_over_budget(
    apps: &BTreeMap<String, AppConfig>,
    matcher: &ApplicationMatcher,
    usage: &[AppUsage],
) -> BTreeSet<String> {
    apps.iter()
        .filter_map(|(app_key, config)| {
            let limit = config.daily_limit_seconds? as f64;
            let total = usage
                .iter()
                .filter(|entry| entry.seconds.is_finite() && entry.seconds > 0.0)
                .filter(|entry| matcher.matches_app_identifier(app_key, &entry.app))
                .map(|entry| entry.seconds)
                .sum::<f64>();
            (total >= limit).then(|| app_key.trim().to_lowercase())
        })
        .collect()
}

pub fn local_day_bounds(now: DateTime<Local>) -> Result<(String, String)> {
    let midnight = now
        .date_naive()
        .and_hms_opt(0, 0, 0)
        .ok_or_else(|| Error::BudgetPeriod("local midnight is not representable".into()))?;
    let start = Local
        .from_local_datetime(&midnight)
        .earliest()
        .ok_or_else(|| Error::BudgetPeriod("local midnight does not exist".into()))?;
    Ok((start.to_rfc3339(), now.to_rfc3339()))
}
