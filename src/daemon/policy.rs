use std::collections::{BTreeMap, BTreeSet};

use crate::{
    dashboard::{DashboardAppProfile, DashboardPolicy},
    desktop::app_catalog::DiscoveredApplication,
    enforcement::matcher::ApplicationMatcher,
    error::Result,
};

pub(super) fn prepare_policy(
    policy: DashboardPolicy,
    discovered: &[DiscoveredApplication],
) -> Result<DashboardPolicy> {
    let keys = policy.app_profiles.keys().cloned().collect();
    let mut policy = policy.canonicalized(&keys)?;
    sync_policy_aliases(&mut policy, discovered);
    policy.validate_settings()?;
    policy.validate_against_profiles()?;
    Ok(policy)
}

pub(super) fn matcher_for_policy(
    policy: &DashboardPolicy,
    discovered: &[DiscoveredApplication],
) -> ApplicationMatcher {
    ApplicationMatcher::new(
        dashboard_app_profiles(policy, discovered)
            .into_iter()
            .map(|profile| (profile.key, profile.aliases))
            .collect(),
    )
}

fn matches_profile(app: &DiscoveredApplication, key: &str, aliases: &BTreeSet<String>) -> bool {
    app.key.eq_ignore_ascii_case(key)
        || app
            .aliases
            .iter()
            .chain(&app.ambiguous_aliases)
            .any(|alias| aliases.contains(&alias.trim().to_lowercase()))
}

pub(super) fn sync_policy_aliases(
    policy: &mut DashboardPolicy,
    discovered: &[DiscoveredApplication],
) -> bool {
    let ambiguous_aliases = discovered
        .iter()
        .flat_map(|app| &app.ambiguous_aliases)
        .map(|alias| alias.trim().to_lowercase())
        .collect::<BTreeSet<_>>();
    let mut changed = false;
    for (key, profile) in &mut policy.app_profiles {
        let previous_aliases = profile.aliases.clone();
        profile
            .aliases
            .retain(|alias| !ambiguous_aliases.contains(&alias.trim().to_lowercase()));
        let existing_aliases = previous_aliases
            .iter()
            .map(|alias| alias.trim().to_lowercase())
            .collect::<BTreeSet<_>>();
        let mut matches = discovered
            .iter()
            .filter(|app| matches_profile(app, key, &existing_aliases));
        if let (Some(app), None) = (matches.next(), matches.next()) {
            for alias in &app.aliases {
                if !profile
                    .aliases
                    .iter()
                    .any(|existing| existing.eq_ignore_ascii_case(alias))
                {
                    profile.aliases.push(alias.clone());
                }
            }
        }
        changed |= previous_aliases != profile.aliases;
    }
    policy.app_profiles.retain(|key, profile| {
        if profile.aliases.is_empty() {
            policy.focus_apps.remove(key);
            policy.daily_limits.remove(key);
            changed = true;
            return false;
        }
        true
    });
    changed
}

pub(super) fn dashboard_app_profiles(
    policy: &DashboardPolicy,
    discovered: &[DiscoveredApplication],
) -> Vec<DashboardAppProfile> {
    let mut discovered = discovered.to_vec();
    let mut used = vec![false; discovered.len()];
    let mut profiles = Vec::new();
    for (key, saved) in &policy.app_profiles {
        let aliases = saved
            .aliases
            .iter()
            .map(|alias| alias.trim().to_lowercase())
            .collect::<BTreeSet<_>>();
        let matches = discovered
            .iter()
            .enumerate()
            .filter(|(_, app)| matches_profile(app, key, &aliases))
            .map(|(index, _)| index)
            .collect::<Vec<_>>();

        if matches.len() == 1 {
            let index = matches[0];
            let app = &mut discovered[index];
            used[index] = true;
            app.key = key.clone();
            if saved.name != *key {
                app.name = saved.name.clone();
            }
            let ambiguous_aliases = app
                .ambiguous_aliases
                .iter()
                .map(|alias| alias.trim().to_lowercase())
                .collect::<BTreeSet<_>>();
            for alias in &saved.aliases {
                if !ambiguous_aliases.contains(&alias.trim().to_lowercase())
                    && !app
                        .aliases
                        .iter()
                        .any(|existing| existing.eq_ignore_ascii_case(alias))
                {
                    app.aliases.push(alias.clone());
                }
            }
            profiles.push(DashboardAppProfile {
                key: key.clone(),
                name: app.name.clone(),
                aliases: app.aliases.clone(),
                daily_limit_seconds: policy.daily_limits.get(key).copied(),
                icon_path: app.icon_path.clone(),
                installed: app.installed,
                running: app.running,
                ambiguous: app.ambiguous,
                ambiguous_aliases: app.ambiguous_aliases.clone(),
            });
        } else {
            let mut ambiguous_aliases = BTreeMap::new();
            if matches.len() > 1 {
                for index in &matches {
                    discovered[*index].ambiguous = true;
                    for alias in &discovered[*index].ambiguous_aliases {
                        ambiguous_aliases
                            .entry(alias.trim().to_lowercase())
                            .or_insert_with(|| alias.clone());
                    }
                }
            }
            let aliases = saved
                .aliases
                .iter()
                .filter(|alias| !ambiguous_aliases.contains_key(&alias.trim().to_lowercase()))
                .cloned()
                .collect();
            profiles.push(DashboardAppProfile {
                key: key.clone(),
                name: saved.name.clone(),
                aliases,
                daily_limit_seconds: policy.daily_limits.get(key).copied(),
                icon_path: None,
                installed: false,
                running: false,
                ambiguous: matches.len() > 1,
                ambiguous_aliases: ambiguous_aliases.into_values().collect(),
            });
        }
    }
    profiles.extend(
        discovered
            .into_iter()
            .enumerate()
            .filter(|(index, _)| !used[*index])
            .map(|(_, app)| DashboardAppProfile {
                key: app.key.clone(),
                name: app.name,
                aliases: app.aliases,
                daily_limit_seconds: policy.daily_limits.get(&app.key).copied(),
                icon_path: app.icon_path.clone(),
                installed: app.installed,
                running: app.running,
                ambiguous: app.ambiguous,
                ambiguous_aliases: app.ambiguous_aliases,
            }),
    );
    profiles.sort_by_key(|profile| profile.key.to_lowercase());
    profiles
}

#[cfg(test)]
mod tests {
    use std::collections::{BTreeMap, BTreeSet};

    use super::{dashboard_app_profiles, matcher_for_policy, sync_policy_aliases};
    use crate::{
        dashboard::{DashboardPolicy, ManagedAppProfile},
        desktop::app_catalog::DiscoveredApplication,
    };

    #[test]
    fn ambiguous_legacy_alias_is_removed_from_active_rules_and_reported() {
        let mut policy = DashboardPolicy {
            version: 1,
            focus_apps: BTreeSet::from(["legacy-browser".into()]),
            daily_limits: BTreeMap::from([("legacy-browser".into(), 3600)]),
            app_profiles: BTreeMap::from([(
                "legacy-browser".into(),
                ManagedAppProfile {
                    name: "Legacy Browser".into(),
                    aliases: vec!["SharedClass".into()],
                },
            )]),
            focus_sites: BTreeSet::new(),
            daily_site_limits: BTreeMap::new(),
            settings: Default::default(),
        };
        let catalog = [
            DiscoveredApplication {
                key: "app-one".into(),
                name: "App One".into(),
                aliases: vec!["app-one".into()],
                icon_path: None,
                installed: true,
                running: false,
                ambiguous: true,
                ambiguous_aliases: vec!["SharedClass".into()],
            },
            DiscoveredApplication {
                key: "app-two".into(),
                name: "App Two".into(),
                aliases: vec!["app-two".into()],
                icon_path: None,
                installed: true,
                running: false,
                ambiguous: true,
                ambiguous_aliases: vec!["SharedClass".into()],
            },
        ];

        assert!(sync_policy_aliases(&mut policy, &catalog));
        assert!(policy.focus_apps.is_empty());
        assert!(policy.daily_limits.is_empty());
        let profiles = dashboard_app_profiles(&policy, &catalog);
        assert!(
            profiles
                .iter()
                .all(|profile| profile.key != "legacy-browser")
        );
        assert!(profiles.iter().all(|profile| profile.ambiguous));
        assert!(profiles.iter().all(|profile| !profile.aliases.is_empty()));
        assert!(
            profiles
                .iter()
                .all(|profile| profile.ambiguous_aliases == ["SharedClass"])
        );
    }

    #[test]
    fn refresh_learns_running_identifiers_and_makes_all_catalog_apps_blockable() {
        let mut policy = DashboardPolicy {
            version: 1,
            focus_apps: BTreeSet::from(["app-one".into()]),
            daily_limits: BTreeMap::new(),
            app_profiles: BTreeMap::from([(
                "app-one".into(),
                ManagedAppProfile {
                    name: "App One".into(),
                    aliases: vec!["app-one".into()],
                },
            )]),
            focus_sites: BTreeSet::new(),
            daily_site_limits: BTreeMap::new(),
            settings: Default::default(),
        };
        let catalog = [
            DiscoveredApplication {
                key: "app-one".into(),
                name: "App One".into(),
                aliases: vec!["app-one".into(), "ObservedClass".into()],
                icon_path: None,
                installed: true,
                running: true,
                ambiguous: false,
                ambiguous_aliases: Vec::new(),
            },
            DiscoveredApplication {
                key: "catalog-only".into(),
                name: "Catalog Only".into(),
                aliases: vec!["catalog-only".into()],
                icon_path: None,
                installed: true,
                running: false,
                ambiguous: false,
                ambiguous_aliases: Vec::new(),
            },
        ];

        assert!(sync_policy_aliases(&mut policy, &catalog));
        assert!(
            policy.app_profiles["app-one"]
                .aliases
                .iter()
                .any(|alias| alias == "ObservedClass")
        );
        let matcher = matcher_for_policy(&policy, &catalog);
        assert!(matcher.matches_app_identifier("catalog-only", "catalog-only"));
    }
}
