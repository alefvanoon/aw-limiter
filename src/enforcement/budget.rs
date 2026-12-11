use std::{
    collections::{BTreeMap, BTreeSet},
    time::Duration,
};

use chrono::{DateTime, Local, NaiveDate, TimeZone};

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
    let start = local_day_start(now.date_naive())
        .ok_or_else(|| Error::BudgetPeriod("local day has no representable start".into()))?;
    Ok((start.to_rfc3339(), now.to_rfc3339()))
}

pub(crate) fn local_day_start(date: NaiveDate) -> Option<DateTime<Local>> {
    let center = date.and_hms_opt(12, 0, 0)?.and_utc().timestamp_millis();
    let start = center.checked_sub(48 * 60 * 60 * 1000)?;
    let end = center.checked_add(48 * 60 * 60 * 1000)?;
    let is_date = |at_ms| {
        Local
            .timestamp_millis_opt(at_ms)
            .single()
            .is_some_and(|at| at.date_naive() == date)
    };

    // Search actual instants instead of constructing local midnight: some
    // time zones skip midnight, and chrono can resolve that gap to the old
    // offset. The broad range covers every UTC offset; the interval is then
    // narrowed to the exact first millisecond of this local date.
    let step = 15 * 60 * 1000;
    let mut previous = start;
    while previous < end {
        let current = previous.saturating_add(step).min(end);
        if is_date(current) {
            let mut lower = previous;
            let mut upper = current;
            while upper - lower > 1 {
                let middle = lower + (upper - lower) / 2;
                if is_date(middle) {
                    upper = middle;
                } else {
                    lower = middle;
                }
            }
            return Local.timestamp_millis_opt(upper).single();
        }
        previous = current;
    }
    None
}
