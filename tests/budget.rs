use std::collections::{BTreeMap, BTreeSet};

use aw_limiter::{
    activitywatch::AppUsage,
    config::AppConfig,
    enforcement::{
        budget::{apps_over_budget, local_day_bounds},
        matcher::ApplicationMatcher,
    },
};
use jiff::{Timestamp, ZonedDateTime, tz::TimeZone};

#[test]
fn blocks_an_app_when_active_usage_reaches_its_daily_limit() {
    let apps: BTreeMap<String, AppConfig> = BTreeMap::from([(
        "browser".into(),
        AppConfig {
            aliases: vec!["Firefox".into(), "org.mozilla.firefox".into()],
            daily_limit_seconds: Some(3600),
        },
    )]);
    let matcher = ApplicationMatcher::new(
        apps.iter()
            .map(|(key, config)| (key.clone(), config.aliases.clone()))
            .collect(),
    );
    let usage = vec![
        AppUsage {
            app: "ORG.MOZILLA.FIREFOX".into(),
            seconds: 2000.0,
        },
        AppUsage {
            app: "Firefox".into(),
            seconds: 1600.0,
        },
        AppUsage {
            app: "Firefox Developer Edition".into(),
            seconds: 8000.0,
        },
    ];

    assert_eq!(
        apps_over_budget(&apps, &matcher, &usage),
        BTreeSet::from(["browser".to_owned()])
    );
}

#[test]
fn does_not_block_when_usage_is_below_limit_or_unmatched() {
    let apps: BTreeMap<String, AppConfig> = BTreeMap::from([(
        "browser".into(),
        AppConfig {
            aliases: vec!["firefox".into()],
            daily_limit_seconds: Some(3600),
        },
    )]);
    let matcher =
        ApplicationMatcher::new(BTreeMap::from([("browser".into(), vec!["firefox".into()])]));
    let usage = vec![AppUsage {
        app: "unrelated".into(),
        seconds: 5000.0,
    }];

    assert!(apps_over_budget(&apps, &matcher, &usage).is_empty());
}

#[test]
fn budget_interval_uses_local_midnight_and_current_time() {
    let now = ZonedDateTime::now();
    let (start, end) = local_day_bounds(&now).expect("local day interval should be valid");
    let start = start
        .parse::<Timestamp>()
        .expect("start should be RFC 3339");
    let end = end.parse::<Timestamp>().expect("end should be RFC 3339");

    assert_eq!(start, now.start_of_day().unwrap().timestamp());
    assert_eq!(end, now.timestamp());
}

#[test]
fn budget_interval_starts_at_first_valid_local_time_when_midnight_is_skipped() {
    const CHILD: &str = "AW_LIMITER_TEST_HAVANA";
    if std::env::var_os(CHILD).is_none() {
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "budget_interval_starts_at_first_valid_local_time_when_midnight_is_skipped",
            ])
            .env(CHILD, "1")
            .env("TZ", "America/Havana")
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        return;
    }

    let now = "2026-03-08T06:30:00Z"
        .parse::<Timestamp>()
        .unwrap()
        .to_zoned_datetime(TimeZone::system());
    let (start, end) = local_day_bounds(&now).unwrap();
    let start = start
        .parse::<Timestamp>()
        .unwrap()
        .to_zoned_datetime(TimeZone::system());
    let end = end
        .parse::<Timestamp>()
        .unwrap()
        .to_zoned_datetime(TimeZone::system());
    assert!(start.to_string().starts_with("2026-03-08T01:00:00-04:00"));
    assert!(end.to_string().starts_with("2026-03-08T02:30:00-04:00"));
}
