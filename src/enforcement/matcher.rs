use std::collections::{BTreeMap, HashSet};

use crate::desktop::model::Window;

#[derive(Clone, Debug, Default)]
pub struct ApplicationMatcher {
    aliases: BTreeMap<String, HashSet<String>>,
}

impl ApplicationMatcher {
    pub fn new(applications: BTreeMap<String, Vec<String>>) -> Self {
        let aliases = applications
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
        Self { aliases }
    }

    pub fn matches(&self, app_key: &str, window: &Window) -> bool {
        let Some(aliases) = self.aliases.get(&normalize(app_key)) else {
            return false;
        };

        [
            window.app_id.as_deref(),
            window.class.as_deref(),
            window.instance.as_deref(),
            window.desktop_app_id.as_deref(),
        ]
        .into_iter()
        .flatten()
        .map(normalize)
        .any(|candidate| aliases.contains(&candidate))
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
