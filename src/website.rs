use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::net::IpAddr;

use reqwest::Url;

use crate::error::{Error, Result};

pub mod bridge;

pub const MAX_CONFIGURED_WEBSITES: usize = 128;

pub fn normalize_host(input: &str) -> Result<String> {
    let input = input.trim();
    if input.is_empty() || input.contains(['/', '?', '#', '@', ':', ' ']) || input.contains("%") {
        return Err(Error::Config(format!("invalid website domain `{input}`")));
    }
    let url = Url::parse(&format!("https://{input}/"))
        .map_err(|_| Error::Config(format!("invalid website domain `{input}`")))?;
    let original_host = url
        .host_str()
        .ok_or_else(|| Error::Config(format!("invalid website domain `{input}`")))?;
    let host = original_host
        .strip_suffix('.')
        .unwrap_or(original_host)
        .to_ascii_lowercase();
    let valid_dns_name = host.len() <= 253
        && host.split('.').all(|label| {
            !label.is_empty()
                && label.len() <= 63
                && label.as_bytes()[0].is_ascii_alphanumeric()
                && label.as_bytes()[label.len() - 1].is_ascii_alphanumeric()
                && label
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
        });
    if host.is_empty() || !valid_dns_name || host.parse::<IpAddr>().is_ok() {
        return Err(Error::Config(format!(
            "website must be a DNS hostname: `{input}`"
        )));
    }
    Ok(host)
}

pub fn host_matches(candidate: &str, configured: &str) -> bool {
    candidate.eq_ignore_ascii_case(configured)
        || candidate
            .strip_suffix(configured)
            .is_some_and(|prefix| prefix.ends_with('.'))
}

pub fn over_limit(
    limits: &BTreeMap<String, u64>,
    usage: &[crate::activitywatch::WebsiteUsage],
) -> BTreeSet<String> {
    limits
        .iter()
        .filter_map(|(host, limit)| {
            let used = usage
                .iter()
                .filter(|item| host_matches(&item.host, host))
                .map(|item| item.seconds)
                .sum::<f64>();
            (used >= *limit as f64).then(|| host.clone())
        })
        .collect()
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct WebsiteBlockRule {
    pub host: String,
    pub reason: String,
}

pub fn effective_rules(
    policy: &crate::dashboard::DashboardPolicy,
    focus_enabled: bool,
    budget_blocked: &BTreeSet<String>,
) -> Vec<WebsiteBlockRule> {
    let mut rules = BTreeMap::<String, BTreeSet<&str>>::new();
    if focus_enabled {
        for host in &policy.focus_sites {
            rules.entry(host.clone()).or_default().insert("focus");
        }
    }
    for host in budget_blocked {
        rules.entry(host.clone()).or_default().insert("daily_limit");
    }
    rules
        .into_iter()
        .map(|(host, reasons)| WebsiteBlockRule {
            host,
            reason: reasons.into_iter().collect::<Vec<_>>().join(","),
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalizes_domains_and_rejects_urls_or_ip_addresses() {
        assert_eq!(
            normalize_host(" WWW.YouTube.com ").unwrap(),
            "www.youtube.com"
        );
        assert!(normalize_host("https://youtube.com/watch").is_err());
        assert!(normalize_host("127.0.0.1").is_err());
        assert!(normalize_host("bad_label.example").is_err());
        assert!(normalize_host(&format!("{}.example", "a".repeat(64))).is_err());
        assert!(normalize_host("example.com.").is_ok());
        assert!(normalize_host("example.com..").is_err());
    }
}

#[cfg(test)]
mod enforcement_tests {
    use super::*;
    use std::collections::{BTreeMap, BTreeSet};

    #[test]
    fn matching_includes_subdomains_without_matching_lookalikes() {
        assert!(host_matches("www.youtube.com", "youtube.com"));
        assert!(!host_matches("youtube.com.example.org", "youtube.com"));
    }

    #[test]
    fn focus_and_daily_rules_compose_without_coupling() {
        let mut policy = crate::dashboard::DashboardPolicy::default();
        policy.focus_sites.insert("youtube.com".into());
        let daily = BTreeSet::from(["reddit.com".to_owned()]);
        assert_eq!(effective_rules(&policy, true, &daily).len(), 2);
        let rules = effective_rules(&policy, false, &daily);
        assert_eq!(rules.len(), 1);
        assert_eq!(rules[0].reason, "daily_limit");
    }

    #[test]
    fn site_limit_counts_configured_domain_subdomains() {
        let limits = BTreeMap::from([("example.com".to_owned(), 60)]);
        let usage = [
            crate::activitywatch::WebsiteUsage {
                host: "example.com".into(),
                seconds: 30.0,
            },
            crate::activitywatch::WebsiteUsage {
                host: "www.example.com".into(),
                seconds: 30.0,
            },
        ];
        assert_eq!(
            over_limit(&limits, &usage),
            BTreeSet::from(["example.com".to_owned()])
        );
    }
}
