use std::collections::{BTreeMap, BTreeSet, HashSet};

use crate::desktop::model::Window;

#[derive(Clone, Debug, Default)]
pub struct ApplicationMatcher {
    aliases: BTreeMap<String, HashSet<String>>,
    owners: BTreeMap<String, BTreeSet<String>>,
}

impl ApplicationMatcher {
    pub fn new(applications: BTreeMap<String, Vec<String>>) -> Self {
        let aliases: BTreeMap<String, HashSet<String>> = applications
            .into_iter()
            .map(|(key, values)| {
                let values = values
                    .into_iter()
                    .map(|value| normalize(&value))
                    .filter(|value| !value.is_empty())
                    .collect();
                (normalize(&key), values)
            })
            .collect();
        let mut owners = BTreeMap::<String, BTreeSet<String>>::new();
        for (app, identities) in &aliases {
            for identity in identities {
                owners
                    .entry(identity.clone())
                    .or_default()
                    .insert(app.clone());
            }
        }
        Self { aliases, owners }
    }

    pub fn matches(&self, app_key: &str, window: &Window) -> bool {
        self.matching_apps(window).contains(&normalize(app_key))
    }

    pub(crate) fn matching_apps(&self, window: &Window) -> BTreeSet<String> {
        let strong = [
            window.desktop_app_id.as_deref(),
            window.app_id.as_deref(),
            window.class.as_deref(),
        ];
        let identities = strong
            .into_iter()
            .flatten()
            .filter(|id| !id.trim().is_empty())
            .collect::<Vec<_>>();
        let mut matches = BTreeSet::new();
        for identity in &identities {
            if let Some(owners) = self.owners.get(&normalize(identity)) {
                matches.extend(owners.iter().cloned());
            }
        }
        if matches.is_empty()
            && identities.is_empty()
            && let Some(instance) = window.instance.as_deref()
            && let Some(owners) = self.owners.get(&normalize(instance))
        {
            matches.extend(owners.iter().cloned());
        }
        matches
    }

    pub(crate) fn contains_app(&self, app: &str) -> bool {
        self.aliases.contains_key(app)
    }

    pub fn matches_app_identifier(&self, app_key: &str, identifier: &str) -> bool {
        self.aliases
            .get(&normalize(app_key))
            .is_some_and(|aliases| aliases.contains(&normalize(identifier)))
    }

    pub fn application_keys(&self) -> impl Iterator<Item = &str> {
        self.aliases.keys().map(String::as_str)
    }
}

fn normalize(value: &str) -> String {
    value.trim().to_lowercase()
}
