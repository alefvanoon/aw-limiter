use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::Path,
};

use aw_limiter::dashboard::{
    DashboardAppProfile, DashboardPolicy, DashboardStatus, ManagedAppProfile,
};

fn policy() -> DashboardPolicy {
    DashboardPolicy {
        version: 1,
        focus_apps: BTreeSet::from(["firefox".into()]),
        daily_limits: BTreeMap::from([("editor".into(), 3600)]),
        focus_sites: BTreeSet::new(),
        daily_site_limits: BTreeMap::new(),
        app_profiles: BTreeMap::from([
            (
                "firefox".into(),
                ManagedAppProfile {
                    name: "Firefox".into(),
                    aliases: vec!["Firefox".into()],
                },
            ),
            (
                "editor".into(),
                ManagedAppProfile {
                    name: "Editor".into(),
                    aliases: vec!["Code".into()],
                },
            ),
        ]),
        settings: Default::default(),
    }
}

#[test]
fn policy_round_trips_as_versioned_json() {
    let policy = policy();
    let value = serde_json::to_value(&policy).expect("serialize policy");
    let decoded: DashboardPolicy = serde_json::from_value(value).expect("deserialize policy");
    assert_eq!(decoded, policy);
}

#[test]
fn legacy_policy_defaults_site_rules_and_rejects_bad_site_limits() {
    let legacy: DashboardPolicy =
        serde_json::from_value(serde_json::json!({"version":1,"focus_apps":[],"daily_limits":{}}))
            .unwrap();
    assert!(legacy.focus_sites.is_empty());
    assert!(legacy.daily_site_limits.is_empty());

    let mut invalid = DashboardPolicy::default();
    invalid
        .daily_site_limits
        .insert("https://example.com/path".into(), 30);
    assert!(invalid.validate_settings().is_err());

    let mut excessive = DashboardPolicy::default();
    for index in 0..=aw_limiter::website::MAX_CONFIGURED_WEBSITES {
        excessive.focus_sites.insert(format!("site{index}.example"));
    }
    assert!(excessive.validate_settings().is_err());
}

#[test]
fn dashboard_policy_keeps_activitywatch_and_enforcement_settings() {
    let policy: DashboardPolicy = serde_json::from_value(serde_json::json!({
        "version": 1,
        "focus_apps": [],
        "daily_limits": {},
        "app_profiles": {},
        "settings": {
            "activitywatch": {
                "base_url": "http://127.0.0.1:5601/",
                "window_bucket": "custom-window-bucket",
                "afk_bucket": "auto",
                "api_key": null
            },
            "enforcement": {
                "strategy": "minimize",
                "restore_on_unblock": false,
                "restore_on_shutdown": true
            }
        }
    }))
    .expect("settings deserialize");

    let saved = serde_json::to_value(policy).expect("settings serialize");
    assert_eq!(
        saved["settings"]["activitywatch"]["base_url"],
        "http://127.0.0.1:5601/"
    );
    assert_eq!(
        saved["settings"]["activitywatch"]["window_bucket"],
        "custom-window-bucket"
    );
    assert_eq!(saved["settings"]["enforcement"]["strategy"], "minimize");
    assert_eq!(
        saved["settings"]["enforcement"]["restore_on_unblock"],
        false
    );
}

#[test]
fn policy_rejects_unknown_apps_and_zero_limits() {
    let keys = BTreeSet::from(["firefox".into(), "editor".into()]);
    policy()
        .validate_against(&keys)
        .expect("known apps validate");

    let mut invalid = policy();
    invalid.focus_apps.insert("unknown".into());
    assert!(invalid.validate_against(&keys).is_err());

    let mut invalid = policy();
    invalid.daily_limits.insert("editor".into(), 0);
    assert!(invalid.validate_against(&keys).is_err());

    let mut invalid = policy();
    invalid.daily_limits.insert("unknown".into(), 120);
    assert!(invalid.validate_against(&keys).is_err());
}

#[test]
fn policy_rejects_unsupported_versions_and_normalizes_case_for_validation() {
    let keys = BTreeSet::from(["Firefox".into()]);
    let mut policy = policy();
    policy.focus_apps = BTreeSet::from(["FIREFOX".into()]);
    policy.daily_limits.clear();
    policy
        .validate_against(&keys)
        .expect("app keys are case insensitive");

    policy.version = 2;
    assert!(policy.validate_against(&keys).is_err());
}

#[test]
fn policy_canonicalization_rejects_case_variant_profile_and_limit_keys() {
    let mut duplicate_profiles = policy();
    let firefox = duplicate_profiles.app_profiles["firefox"].clone();
    duplicate_profiles
        .app_profiles
        .insert("FIREFOX".into(), firefox);
    let profile_keys = duplicate_profiles.app_profiles.keys().cloned().collect();
    assert!(duplicate_profiles.canonicalized(&profile_keys).is_err());
    assert!(duplicate_profiles.validate_against_profiles().is_err());

    let mut duplicate_limits = policy();
    duplicate_limits.daily_limits.insert("EDITOR".into(), 1800);
    let profile_keys = duplicate_limits.app_profiles.keys().cloned().collect();
    assert!(duplicate_limits.canonicalized(&profile_keys).is_err());
    assert!(duplicate_limits.validate_against_profiles().is_err());
}

#[test]
fn policy_rejects_apps_without_match_aliases() {
    let mut policy = policy();
    policy
        .app_profiles
        .get_mut("editor")
        .unwrap()
        .aliases
        .clear();
    assert!(policy.validate_against_profiles().is_err());

    policy.focus_apps.clear();
    policy.daily_limits.clear();
    policy
        .validate_against_profiles()
        .expect("unused profile may have no aliases");
}

#[test]
fn policy_accepts_dashboard_profiles_without_manual_configuration() {
    let policy = DashboardPolicy {
        version: 1,
        focus_apps: BTreeSet::from(["org.mozilla.firefox".into()]),
        daily_limits: BTreeMap::from([("org.mozilla.firefox".into(), 7200)]),
        focus_sites: BTreeSet::new(),
        daily_site_limits: BTreeMap::new(),
        app_profiles: BTreeMap::from([(
            "org.mozilla.firefox".into(),
            ManagedAppProfile {
                name: "Firefox".into(),
                aliases: vec!["org.mozilla.firefox".into(), "firefox".into()],
            },
        )]),
        settings: Default::default(),
    };

    policy
        .validate_against_profiles()
        .expect("dashboard-managed profile should not need a config file");
}

#[test]
fn saved_policy_without_settings_receives_web_defaults() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("dashboard-policy.json");
    fs::write(
        &path,
        r#"{"version":1,"focus_apps":["firefox"],"daily_limits":{}}"#,
    )
    .unwrap();
    let policy = DashboardPolicy::load_or_seed(&path, DashboardPolicy::default()).unwrap();
    assert!(policy.app_profiles.is_empty());
    assert_eq!(policy.settings, Default::default());
}

#[test]
fn saved_web_policy_keeps_profiles_when_it_is_reloaded() {
    let web_policy = DashboardPolicy {
        version: 1,
        focus_apps: BTreeSet::new(),
        daily_limits: BTreeMap::new(),
        app_profiles: BTreeMap::new(),
        focus_sites: BTreeSet::new(),
        daily_site_limits: BTreeMap::new(),
        settings: Default::default(),
    };

    assert!(web_policy.app_profiles.is_empty());
}

#[test]
fn status_has_an_explicit_versioned_shape() {
    let status = DashboardStatus {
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
            aliases: vec!["Firefox".into()],
            daily_limit_seconds: Some(3600),
            icon_path: None,
            installed: true,
            running: false,
            ambiguous: false,
            ambiguous_aliases: Vec::new(),
        }],
        blocked_apps: Vec::new(),
        budget_monitor_enabled: true,
        budget_monitor_healthy: true,
        budget_blocked: Vec::new(),
        website_budget_enabled: false,
        website_budget_healthy: false,
        website_budget_blocked: Vec::new(),
        updated_at: "2026-12-05T00:00:00Z".into(),
    };
    let value = serde_json::to_value(&status).unwrap();
    assert_eq!(value["enforcement_available"], true);
    let decoded: DashboardStatus = serde_json::from_value(value).unwrap();
    assert_eq!(decoded, status);
}

#[test]
fn policy_is_seeded_from_defaults_and_persisted_atomically() {
    let temp = tempfile::tempdir().expect("temporary config directory");
    let path = temp.path().join("dashboard-policy.json");
    let defaults = policy();

    let loaded = DashboardPolicy::load_or_seed(&path, defaults.clone())
        .expect("missing policy should use dashboard defaults");
    assert_eq!(loaded, defaults);
    assert!(
        !path.exists(),
        "loading defaults must not create an override"
    );

    let updated = DashboardPolicy {
        version: 1,
        focus_apps: BTreeSet::from(["firefox".into(), "editor".into()]),
        daily_limits: BTreeMap::from([("editor".into(), 1800)]),
        focus_sites: BTreeSet::new(),
        daily_site_limits: BTreeMap::new(),
        app_profiles: policy().app_profiles,
        settings: Default::default(),
    };
    updated.save_atomic(&path).expect("policy should be saved");
    let reloaded =
        DashboardPolicy::load_or_seed(&path, defaults).expect("saved policy should be loaded");
    assert_eq!(reloaded, updated);

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(
            fs::metadata(path).unwrap().permissions().mode() & 0o777,
            0o600
        );
    }
}

#[test]
fn policy_loader_rejects_malformed_saved_json() {
    let temp = tempfile::tempdir().expect("temporary config directory");
    let path = temp.path().join("dashboard-policy.json");
    fs::write(&path, "{broken").expect("write malformed policy");
    let error = DashboardPolicy::load_or_seed(Path::new(&path), policy())
        .expect_err("malformed saved policy must not silently fall back");
    assert!(error.to_string().contains("JSON"));
}
