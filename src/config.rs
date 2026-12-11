use std::net::IpAddr;

use serde::{Deserialize, Serialize};

use crate::{
    desktop::backend::RestrictionStrategy,
    error::{Error, Result},
};

#[derive(Clone, Debug, Eq, PartialEq, Deserialize, Serialize)]
#[serde(default)]
pub struct ActivityWatchConfig {
    pub base_url: String,
    pub window_bucket: String,
    pub afk_bucket: String,
    pub api_key: Option<String>,
}

impl Default for ActivityWatchConfig {
    fn default() -> Self {
        Self {
            base_url: "http://localhost:5600/".into(),
            window_bucket: "auto".into(),
            afk_bucket: "auto".into(),
            api_key: None,
        }
    }
}

impl ActivityWatchConfig {
    pub fn validate(&self) -> Result<()> {
        let url = reqwest::Url::parse(&self.base_url)
            .map_err(|error| Error::Config(format!("invalid ActivityWatch base URL: {error}")))?;
        validate_activitywatch_url(&url)?;
        if self.window_bucket.trim().is_empty() || self.afk_bucket.trim().is_empty() {
            return Err(Error::Config(
                "ActivityWatch bucket settings must be `auto` or a bucket id".into(),
            ));
        }
        Ok(())
    }
}

pub(crate) fn validate_activitywatch_url(url: &reqwest::Url) -> Result<()> {
    let Some(host) = url.host_str() else {
        return Err(Error::Config(
            "ActivityWatch base URL must be an absolute HTTP or HTTPS URL".into(),
        ));
    };
    if !matches!(url.scheme(), "http" | "https") {
        return Err(Error::Config(
            "ActivityWatch base URL must be an absolute HTTP or HTTPS URL".into(),
        ));
    }
    let loopback = host.eq_ignore_ascii_case("localhost")
        || host
            .trim_start_matches('[')
            .trim_end_matches(']')
            .parse::<IpAddr>()
            .is_ok_and(|address| address.is_loopback());
    if url.scheme() == "http" && !loopback {
        return Err(Error::Config(
            "ActivityWatch must use HTTPS unless the server is on localhost or a loopback address"
                .into(),
        ));
    }
    Ok(())
}

#[derive(Clone, Debug, Eq, PartialEq, Deserialize, Serialize)]
#[serde(default)]
pub struct EnforcementConfig {
    pub strategy: RestrictionStrategy,
    pub restore_on_unblock: bool,
    pub restore_on_shutdown: bool,
}

impl Default for EnforcementConfig {
    fn default() -> Self {
        Self {
            strategy: RestrictionStrategy::Auto,
            restore_on_unblock: true,
            restore_on_shutdown: true,
        }
    }
}

#[derive(Clone, Debug, Deserialize)]
pub struct AppConfig {
    #[serde(rename = "match", default)]
    pub aliases: Vec<String>,
    pub daily_limit_seconds: Option<u64>,
}
