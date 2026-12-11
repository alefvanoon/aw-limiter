use aw_limiter::{
    config::{ActivityWatchConfig, EnforcementConfig},
    desktop::backend::RestrictionStrategy,
};

#[test]
fn dashboard_settings_have_local_activitywatch_and_safe_enforcement_defaults() {
    let activitywatch = ActivityWatchConfig::default();
    assert_eq!(activitywatch.base_url, "http://localhost:5600/");
    assert_eq!(activitywatch.window_bucket, "auto");
    assert_eq!(activitywatch.afk_bucket, "auto");
    assert!(activitywatch.api_key.is_none());
    activitywatch
        .validate()
        .expect("default ActivityWatch settings validate");

    let enforcement = EnforcementConfig::default();
    assert_eq!(enforcement.strategy, RestrictionStrategy::Auto);
    assert!(enforcement.restore_on_unblock);
    assert!(enforcement.restore_on_shutdown);
}

#[test]
fn dashboard_activitywatch_settings_validate_urls_and_buckets() {
    let mut settings = ActivityWatchConfig {
        base_url: "file:///tmp/aw".into(),
        ..ActivityWatchConfig::default()
    };
    assert!(settings.validate().is_err());

    settings.base_url = "http://127.0.0.1:5601".into();
    settings.validate().expect("custom HTTP server validates");

    settings.window_bucket.clear();
    assert!(settings.validate().is_err());
}

#[test]
fn activitywatch_plain_http_is_limited_to_loopback_hosts() {
    for base_url in [
        "http://localhost:5600/",
        "http://127.0.0.1:5600/",
        "http://[::1]:5600/",
        "https://activitywatch.example/",
    ] {
        let config = ActivityWatchConfig {
            base_url: base_url.into(),
            ..ActivityWatchConfig::default()
        };
        assert!(config.validate().is_ok(), "expected {base_url} to be valid");
    }

    let remote_http = ActivityWatchConfig {
        base_url: "http://activitywatch.example:5600/".into(),
        ..ActivityWatchConfig::default()
    };
    assert!(remote_http.validate().is_err());
}
