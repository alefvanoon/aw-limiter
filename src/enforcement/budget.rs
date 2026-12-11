use std::{
    collections::{BTreeMap, BTreeSet},
    time::Duration,
};

use jiff::{ZonedDateTime, civil::Date, tz::TimeZone};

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

pub fn local_day_bounds(now: &ZonedDateTime) -> Result<(String, String)> {
    let start = local_day_start(now.date())
        .ok_or_else(|| Error::BudgetPeriod("local day has no representable start".into()))?;
    Ok((start.timestamp().to_string(), now.timestamp().to_string()))
}

pub(crate) fn local_now() -> ZonedDateTime {
    ZonedDateTime::now()
}

pub(crate) fn local_day_start(date: Date) -> Option<ZonedDateTime> {
    // Jiff resolves skipped midnight to the first valid instant of that day.
    date.to_zoned_datetime(TimeZone::system())
        .ok()?
        .start_of_day()
        .ok()
}
