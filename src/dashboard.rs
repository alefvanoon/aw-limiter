use std::{
    collections::{BTreeMap, BTreeSet},
    fs::{self, OpenOptions},
    io::Write,
    path::{Path, PathBuf},
};

use jiff::Timestamp;
use serde::{Deserialize, Serialize};

use crate::{
    config::{ActivityWatchConfig, EnforcementConfig},
    error::{Error, Result},
};

pub const DASHBOARD_SCHEMA_VERSION: u16 = 1;

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct DashboardPolicy {
    pub version: u16,
    #[serde(default)]
    pub focus_apps: BTreeSet<String>,
    #[serde(default)]
    pub daily_limits: BTreeMap<String, u64>,
    #[serde(default)]
    pub app_profiles: BTreeMap<String, ManagedAppProfile>,
    #[serde(default)]
    pub focus_sites: BTreeSet<String>,
    #[serde(default)]
    pub daily_site_limits: BTreeMap<String, u64>,
    #[serde(default)]
    pub settings: DashboardSettings,
}

#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct DashboardSettings {
    pub activitywatch: ActivityWatchConfig,
    pub enforcement: EnforcementConfig,
}

impl Default for DashboardPolicy {
    fn default() -> Self {
        Self {
            version: DASHBOARD_SCHEMA_VERSION,
            focus_apps: BTreeSet::new(),
            daily_limits: BTreeMap::new(),
            app_profiles: BTreeMap::new(),
            focus_sites: BTreeSet::new(),
            daily_site_limits: BTreeMap::new(),
            settings: DashboardSettings::default(),
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct ManagedAppProfile {
    pub name: String,
    #[serde(default)]
    pub aliases: Vec<String>,
}

impl DashboardPolicy {
    pub fn load_or_seed(path: &Path, fallback: Self) -> Result<Self> {
        match fs::read(path) {
            Ok(contents) => Ok(serde_json::from_slice(&contents)?),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(fallback),
            Err(error) => Err(Error::Config(format!(
                "could not read dashboard policy at {}: {error}",
                path.display()
            ))),
        }
    }

    pub fn path() -> Result<PathBuf> {
        let xdg_config_home = std::env::var_os("XDG_CONFIG_HOME").map(PathBuf::from);
        let home = std::env::var_os("HOME").map(PathBuf::from);
        resolve_policy_path(xdg_config_home.as_deref(), home.as_deref())
    }

    pub fn save_atomic(&self, path: &Path) -> Result<()> {
        save_json_atomic(path, self)
    }

    pub fn validate_settings(&self) -> Result<()> {
        self.settings.activitywatch.validate()?;
        let configured_sites = self
            .focus_sites
            .iter()
            .chain(self.daily_site_limits.keys())
            .collect::<BTreeSet<_>>();
        if configured_sites.len() > crate::website::MAX_CONFIGURED_WEBSITES {
            return Err(Error::Config(format!(
                "configure at most {} website rules",
                crate::website::MAX_CONFIGURED_WEBSITES
            )));
        }
        for host in &self.focus_sites {
            if crate::website::normalize_host(host)? != *host {
                return Err(Error::Config(format!(
                    "website domain `{host}` is not canonical"
                )));
            }
        }
        for (host, seconds) in &self.daily_site_limits {
            if crate::website::normalize_host(host)? != *host {
                return Err(Error::Config(format!(
                    "website domain `{host}` is not canonical"
                )));
            }
            if *seconds == 0 {
                return Err(Error::Config(format!(
                    "daily website limit for `{host}` must be positive"
                )));
            }
        }
        Ok(())
    }

    pub fn validate_against(&self, app_keys: &BTreeSet<String>) -> Result<()> {
        if self.version != DASHBOARD_SCHEMA_VERSION {
            return Err(Error::Config(format!(
                "unsupported aw-limiter dashboard policy version {}",
                self.version
            )));
        }
        let configured = app_keys
            .iter()
            .map(|key| normalize(key))
            .collect::<BTreeSet<_>>();
        for app in &self.focus_apps {
            let key = normalize(app);
            if !configured.contains(&key) {
                return Err(Error::Config(format!(
                    "dashboard Focus app `{app}` is missing from the application profiles"
                )));
            }
        }
        for (app, seconds) in &self.daily_limits {
            let key = normalize(app);
            if !configured.contains(&key) {
                return Err(Error::Config(format!(
                    "dashboard daily-limit app `{app}` is missing from the application profiles"
                )));
            }
            if *seconds == 0 {
                return Err(Error::Config(format!(
                    "dashboard daily limit for `{app}` must be positive"
                )));
            }
        }
        Ok(())
    }

    pub fn validate_against_profiles(&self) -> Result<()> {
        self.validate_unique_case_insensitive_keys()?;
        let keys = self.app_profiles.keys().cloned().collect::<BTreeSet<_>>();
        self.validate_against(&keys)?;
        for app in self.focus_apps.iter().chain(self.daily_limits.keys()) {
            let profile = self
                .app_profiles
                .iter()
                .find(|(key, _)| normalize(key) == normalize(app))
                .map(|(_, profile)| profile);
            if profile.is_none_or(|profile| profile.aliases.is_empty()) {
                return Err(Error::Config(format!(
                    "dashboard app `{app}` needs at least one detected match identifier"
                )));
            }
        }
        for (key, profile) in &self.app_profiles {
            if key.trim().is_empty() || profile.name.trim().is_empty() {
                return Err(Error::Config(
                    "application profile names must not be empty".into(),
                ));
            }
            if profile.aliases.iter().any(|alias| alias.trim().is_empty()) {
                return Err(Error::Config(format!(
                    "application profile `{key}` contains an empty match identifier"
                )));
            }
        }
        Ok(())
    }

    pub fn canonicalized(&self, app_keys: &BTreeSet<String>) -> Result<Self> {
        self.validate_against(app_keys)?;
        self.validate_unique_case_insensitive_keys()?;
        let canonical = app_keys
            .iter()
            .map(|key| (normalize(key), key.clone()))
            .collect::<BTreeMap<_, _>>();
        let app_name = |key: &str| canonical.get(&normalize(key)).cloned().unwrap_or_default();
        Ok(Self {
            version: self.version,
            focus_apps: self.focus_apps.iter().map(|key| app_name(key)).collect(),
            daily_limits: self
                .daily_limits
                .iter()
                .map(|(key, limit)| (app_name(key), *limit))
                .collect(),
            app_profiles: self
                .app_profiles
                .iter()
                .map(|(key, profile)| (app_name(key), profile.clone()))
                .collect(),
            focus_sites: self.focus_sites.clone(),
            daily_site_limits: self.daily_site_limits.clone(),
            settings: self.settings.clone(),
        })
    }

    fn validate_unique_case_insensitive_keys(&self) -> Result<()> {
        let mut profile_keys = BTreeSet::new();
        for key in self.app_profiles.keys() {
            if !profile_keys.insert(normalize(key)) {
                return Err(Error::Config(format!(
                    "application profile `{key}` duplicates another profile name"
                )));
            }
        }

        let mut limit_keys = BTreeSet::new();
        for key in self.daily_limits.keys() {
            if !limit_keys.insert(normalize(key)) {
                return Err(Error::Config(format!(
                    "daily limit for `{key}` duplicates another case-insensitive app key"
                )));
            }
        }
        Ok(())
    }
}

fn resolve_policy_path(xdg_config_home: Option<&Path>, home: Option<&Path>) -> Result<PathBuf> {
    let base = xdg_config_home
        .filter(|path| path.is_absolute())
        .map(Path::to_path_buf)
        .or_else(|| {
            home.filter(|path| path.is_absolute())
                .map(|path| path.join(".config"))
        })
        .ok_or_else(|| {
            Error::Config(
                "cannot determine dashboard policy path: XDG_CONFIG_HOME or HOME must be an absolute path"
                    .into(),
            )
        })?;
    Ok(base.join("aw-limiter").join("dashboard-policy.json"))
}

#[cfg(test)]
mod policy_path_tests {
    use super::*;

    #[test]
    fn policy_path_prefers_an_absolute_xdg_config_home() {
        assert_eq!(
            resolve_policy_path(Some(Path::new("/config")), None).unwrap(),
            Path::new("/config/aw-limiter/dashboard-policy.json")
        );
    }

    #[test]
    fn relative_xdg_config_home_falls_back_to_an_absolute_home() {
        assert_eq!(
            resolve_policy_path(Some(Path::new("relative")), Some(Path::new("/home/user")))
                .unwrap(),
            Path::new("/home/user/.config/aw-limiter/dashboard-policy.json")
        );
    }

    #[test]
    fn policy_path_rejects_missing_or_relative_home_fallbacks() {
        assert!(resolve_policy_path(None, None).is_err());
        assert!(resolve_policy_path(None, Some(Path::new("relative-home"))).is_err());
    }
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct DashboardAppProfile {
    #[serde(skip)]
    pub icon_path: Option<std::path::PathBuf>,
    pub key: String,
    pub name: String,
    pub aliases: Vec<String>,
    pub daily_limit_seconds: Option<u64>,
    pub installed: bool,
    pub running: bool,
    pub ambiguous: bool,
    pub ambiguous_aliases: Vec<String>,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct DashboardStatus {
    pub version: u16,
    pub daemon_running: bool,
    pub backend: String,
    pub backend_healthy: bool,
    pub enforcement_available: bool,
    #[serde(default)]
    pub focus_enforcement_available: bool,
    #[serde(default)]
    pub capabilities: crate::desktop::capabilities::Capabilities,
    pub focus_enabled: bool,
    #[serde(default)]
    pub manual_focus_enabled: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub focus_error: Option<String>,
    pub focus_apps: Vec<String>,
    pub app_profiles: Vec<DashboardAppProfile>,
    pub blocked_apps: Vec<String>,
    pub budget_monitor_enabled: bool,
    pub budget_monitor_healthy: bool,
    pub budget_blocked: Vec<String>,
    #[serde(default)]
    pub website_budget_enabled: bool,
    #[serde(default)]
    pub website_budget_healthy: bool,
    #[serde(default)]
    pub website_budget_blocked: Vec<String>,
    pub updated_at: String,
}

impl DashboardStatus {
    pub fn timestamp_now() -> String {
        format!("{:.0}", Timestamp::now())
    }
}

pub(crate) fn save_json_atomic(path: &Path, value: &impl Serialize) -> Result<()> {
    let parent = path
        .parent()
        .ok_or_else(|| Error::Config("JSON path must have a parent directory".into()))?;
    fs::create_dir_all(parent)?;
    #[cfg(unix)]
    let directory = fs::File::open(parent)?;

    let temporary = path.with_extension(format!("tmp-{}", uuid::Uuid::new_v4()));
    let write_result = (|| -> Result<()> {
        let mut options = OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let mut file = options.open(&temporary)?;
        serde_json::to_writer_pretty(&mut file, value)?;
        file.write_all(b"\n")?;
        file.sync_all()?;
        fs::rename(&temporary, path)?;
        #[cfg(unix)]
        if let Err(error) = directory.sync_all() {
            tracing::warn!(%error, "JSON was saved but directory sync failed");
        }
        Ok(())
    })();
    if write_result.is_err() {
        let _ = fs::remove_file(&temporary);
    }
    write_result
}

fn normalize(key: &str) -> String {
    key.trim().to_lowercase()
}
