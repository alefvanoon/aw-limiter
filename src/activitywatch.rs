use std::collections::BTreeMap;

use reqwest::{Client, Url};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::time::Duration;

use crate::{
    config::ActivityWatchConfig,
    error::{Error, Result},
};

const API_PREFIX: &str = "api/0/";

#[derive(Clone)]
pub struct ActivityWatchClient {
    http: Client,
    base_url: Url,
    api_key: Option<String>,
    window_bucket: String,
    afk_bucket: String,
}

#[derive(Clone, Debug, Deserialize)]
pub struct ActivityWatchInfo {
    #[serde(default)]
    pub hostname: String,
    #[serde(default)]
    pub version: String,
}

#[derive(Clone, Debug, Deserialize)]
pub struct BucketMetadata {
    #[serde(default)]
    pub client: String,
    #[serde(rename = "type", default)]
    pub bucket_type: String,
    #[serde(default)]
    pub hostname: Option<String>,
}

#[derive(Clone, Debug, Deserialize)]
pub struct ActivityWatchEvent {
    pub timestamp: String,
    pub duration: f64,
    pub data: Value,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct AppUsage {
    pub app: String,
    pub seconds: f64,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct WebsiteUsage {
    pub host: String,
    pub seconds: f64,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct ActivityWatchStatus {
    pub server_url: String,
    pub hostname: String,
    pub version: String,
    pub window_bucket: String,
    pub afk_bucket: Option<String>,
    #[serde(default)]
    pub web_buckets: Vec<String>,
}

impl ActivityWatchClient {
    pub fn new(config: &ActivityWatchConfig) -> Result<Self> {
        let mut base_url = Url::parse(&config.base_url)
            .map_err(|error| Error::Config(format!("invalid ActivityWatch base URL: {error}")))?;
        if !matches!(base_url.scheme(), "http" | "https") || base_url.host_str().is_none() {
            return Err(Error::Config(
                "ActivityWatch base URL must be an absolute HTTP or HTTPS URL".into(),
            ));
        }
        if !base_url.path().ends_with('/') {
            let path = format!("{}/", base_url.path());
            base_url.set_path(&path);
        }
        let http = Client::builder()
            .timeout(Duration::from_secs(8))
            .build()
            .map_err(|error| Error::ActivityWatchUnavailable(error.to_string()))?;
        Ok(Self {
            http,
            base_url,
            api_key: config.api_key.clone(),
            window_bucket: config.window_bucket.clone(),
            afk_bucket: config.afk_bucket.clone(),
        })
    }

    pub async fn status(&self) -> Result<ActivityWatchStatus> {
        let info: ActivityWatchInfo = self.get_json("api/0/info").await?;
        let buckets: BTreeMap<String, BucketMetadata> = self.get_json("api/0/buckets/").await?;
        let window_bucket = select_window_bucket(&buckets, &info.hostname, &self.window_bucket)?;
        let afk_bucket = select_afk_bucket(&buckets, &info.hostname, &self.afk_bucket)?;
        let web_buckets = select_web_buckets(&buckets, &info.hostname);
        Ok(ActivityWatchStatus {
            server_url: self.base_url.to_string(),
            hostname: info.hostname,
            version: info.version,
            window_bucket,
            afk_bucket,
            web_buckets,
        })
    }

    pub async fn app_usage(
        &self,
        start: &str,
        end: &str,
    ) -> Result<(ActivityWatchStatus, Vec<AppUsage>)> {
        if start.trim().is_empty() || end.trim().is_empty() {
            return Err(Error::Config(
                "ActivityWatch usage requires non-empty RFC 3339 start and end times".into(),
            ));
        }
        let status = self.status().await?;
        let afk_bucket = status.afk_bucket.as_deref().ok_or_else(|| {
            Error::ActivityWatchBucketNotFound(
                "an AFK watcher bucket is required for active-time totals".into(),
            )
        })?;
        let query = build_active_usage_query(&status.window_bucket, afk_bucket, start, end)?;
        let periods: Vec<Vec<ActivityWatchEvent>> = self.post_json("api/0/query/", &query).await?;
        let events = periods.into_iter().flatten().collect::<Vec<_>>();
        Ok((status, aggregate_app_usage(&events)))
    }

    pub async fn website_usage(
        &self,
        start: &str,
        end: &str,
    ) -> Result<(ActivityWatchStatus, Vec<WebsiteUsage>)> {
        if start.trim().is_empty() || end.trim().is_empty() {
            return Err(Error::Config(
                "ActivityWatch website usage requires non-empty RFC 3339 start and end times"
                    .into(),
            ));
        }
        let status = self.status().await?;
        let afk = status.afk_bucket.as_deref().ok_or_else(|| {
            Error::ActivityWatchBucketNotFound(
                "an AFK watcher bucket is required for active-time totals".into(),
            )
        })?;
        if status.web_buckets.is_empty() {
            return Err(Error::ActivityWatchBucketNotFound(
                "aw-watcher-web bucket (web.tab.current)".into(),
            ));
        }
        let query =
            build_website_usage_query(&status.web_buckets, &status.window_bucket, afk, start, end)?;
        let periods: Vec<Vec<ActivityWatchEvent>> = self.post_json("api/0/query/", &query).await?;
        let events = periods.into_iter().flatten().collect::<Vec<_>>();
        Ok((status, aggregate_website_usage(&events)))
    }

    async fn get_json<T: for<'de> Deserialize<'de>>(&self, path: &str) -> Result<T> {
        let url = self.endpoint(path)?;
        self.get_url_json(url, path).await
    }

    async fn get_url_json<T: for<'de> Deserialize<'de>>(
        &self,
        url: Url,
        endpoint: &str,
    ) -> Result<T> {
        let request = self.http.get(url);
        self.send_json(request, "GET", endpoint).await
    }

    async fn post_json<T: for<'de> Deserialize<'de>>(&self, path: &str, body: &Value) -> Result<T> {
        let url = self.endpoint(path)?;
        let request = self.http.post(url).json(body);
        self.send_json(request, "POST", path).await
    }

    async fn send_json<T: for<'de> Deserialize<'de>>(
        &self,
        mut request: reqwest::RequestBuilder,
        method: &str,
        endpoint: &str,
    ) -> Result<T> {
        if let Some(api_key) = self.api_key.as_deref() {
            request = request.bearer_auth(api_key);
        }
        let response = request
            .send()
            .await
            .map_err(|error| Error::ActivityWatchUnavailable(error.to_string()))?;
        let status = response.status();
        if !status.is_success() {
            return Err(Error::ActivityWatchResponse(format!(
                "{method} {endpoint} returned HTTP {status}"
            )));
        }
        response.json().await.map_err(|error| {
            Error::ActivityWatchResponse(format!(
                "{method} {endpoint} returned invalid JSON: {error}"
            ))
        })
    }

    fn endpoint(&self, path: &str) -> Result<Url> {
        let path = path.strip_prefix(API_PREFIX).unwrap_or(path);
        self.base_url
            .join(API_PREFIX)
            .and_then(|base| base.join(path))
            .map_err(|error| {
                Error::ActivityWatchResponse(format!("could not construct API URL: {error}"))
            })
    }
}

fn build_active_usage_query(
    window_bucket: &str,
    afk_bucket: &str,
    start: &str,
    end: &str,
) -> Result<Value> {
    let window_bucket = serde_json::to_string(window_bucket)?;
    let afk_bucket = serde_json::to_string(afk_bucket)?;
    Ok(json!({
        "timeperiods": [format!("{start}/{end}")],
        "query": [
            format!("events = query_bucket({window_bucket});"),
            format!("afk_events = query_bucket({afk_bucket});"),
            "not_afk = filter_keyvals(afk_events, \"status\", [\"not-afk\"]);",
            "events = filter_period_intersect(events, not_afk);",
            "events = merge_events_by_keys(events, [\"app\"]);",
            "RETURN = events;"
        ]
    }))
}

pub fn select_window_bucket(
    buckets: &BTreeMap<String, BucketMetadata>,
    hostname: &str,
    requested: &str,
) -> Result<String> {
    if requested != "auto" {
        return match buckets.get(requested) {
            Some(metadata) if is_window_bucket(metadata) => Ok(requested.to_owned()),
            _ => Err(Error::ActivityWatchBucketNotFound(requested.to_owned())),
        };
    }

    let mut candidates = buckets
        .iter()
        .filter(|(_, metadata)| is_activitywatch_window_watcher(metadata))
        .collect::<Vec<_>>();
    // Older or third-party window watchers may use a different client name,
    // while still reporting the standard currentwindow bucket type. Only use
    // that broader signal when no canonical AW window watcher bucket exists.
    if candidates.is_empty() {
        candidates = buckets
            .iter()
            .filter(|(_, metadata)| metadata.bucket_type.eq_ignore_ascii_case("currentwindow"))
            .collect();
    }
    let local = candidates
        .iter()
        .filter(|(_, metadata)| metadata.hostname.as_deref() == Some(hostname))
        .collect::<Vec<_>>();
    let selected = match local.as_slice() {
        [(bucket_id, _)] => *bucket_id,
        [] => match candidates.as_slice() {
            [(bucket_id, _)] => *bucket_id,
            [] => return Err(Error::ActivityWatchBucketNotFound("auto".into())),
            _ => return Err(Error::ActivityWatchBucketAmbiguous),
        },
        _ => return Err(Error::ActivityWatchBucketAmbiguous),
    };
    Ok(selected.clone())
}

pub fn select_afk_bucket(
    buckets: &BTreeMap<String, BucketMetadata>,
    hostname: &str,
    requested: &str,
) -> Result<Option<String>> {
    if requested != "auto" {
        return match buckets.get(requested) {
            Some(metadata) if is_afk_bucket(metadata) => Ok(Some(requested.to_owned())),
            _ => Err(Error::ActivityWatchBucketNotFound(requested.to_owned())),
        };
    }

    let mut candidates = buckets
        .iter()
        .filter(|(_, metadata)| is_activitywatch_afk_watcher(metadata))
        .collect::<Vec<_>>();
    if candidates.is_empty() {
        candidates = buckets
            .iter()
            .filter(|(_, metadata)| metadata.bucket_type.eq_ignore_ascii_case("afkstatus"))
            .collect();
    }
    let local = candidates
        .iter()
        .filter(|(_, metadata)| metadata.hostname.as_deref() == Some(hostname))
        .collect::<Vec<_>>();
    let selected = match local.as_slice() {
        [(bucket_id, _)] => *bucket_id,
        [] => match candidates.as_slice() {
            [(bucket_id, _)] => *bucket_id,
            [] => return Ok(None),
            _ => return Err(Error::ActivityWatchBucketAmbiguous),
        },
        _ => return Err(Error::ActivityWatchBucketAmbiguous),
    };
    Ok(Some(selected.clone()))
}

pub fn select_web_buckets(
    buckets: &BTreeMap<String, BucketMetadata>,
    hostname: &str,
) -> Vec<String> {
    let local_web_buckets = buckets
        .iter()
        .filter(|(_, meta)| {
            meta.bucket_type.eq_ignore_ascii_case("web.tab.current")
                && meta.hostname.as_deref() == Some(hostname)
        })
        .map(|(id, _)| id.clone())
        .collect::<Vec<_>>();
    let brave = local_web_buckets
        .iter()
        .filter(|id| is_web_bucket_for(id, "brave"))
        .cloned()
        .collect::<Vec<_>>();
    if !brave.is_empty() {
        return brave;
    }
    // Older aw-watcher-web releases may identify Brave through the generic
    // Chromium bucket. Match only Brave foreground intervals in the query.
    local_web_buckets
        .into_iter()
        .filter(|id| is_web_bucket_for(id, "chrome"))
        .collect()
}

fn is_web_bucket_for(id: &str, browser: &str) -> bool {
    let prefix = format!("aw-watcher-web-{browser}");
    id == prefix
        || id.starts_with(&format!("{prefix}_"))
        || id.starts_with(&format!("{prefix}-synced-from-"))
}

fn build_website_usage_query(
    web_buckets: &[String],
    window_bucket: &str,
    afk_bucket: &str,
    start: &str,
    end: &str,
) -> Result<Value> {
    let mut statements = vec!["web_events = [];".to_owned()];
    let window_bucket = serde_json::to_string(window_bucket)?;
    let afk_bucket = serde_json::to_string(afk_bucket)?;
    statements.push(format!(
        "window_events = flood(query_bucket({window_bucket}));"
    ));
    statements.push(
        "brave_windows = filter_keyvals_regex(window_events, \"app\", \"(?i)(brave)\");".to_owned(),
    );
    statements.push(format!("afk_events = query_bucket({afk_bucket});"));
    statements.push("not_afk = filter_keyvals(afk_events, \"status\", [\"not-afk\"]);".to_owned());
    statements.push("active_brave = filter_period_intersect(brave_windows, not_afk);".to_owned());
    for (index, id) in web_buckets.iter().enumerate() {
        let id = serde_json::to_string(id)?;
        statements.push(format!("web_{index} = flood(query_bucket({id}));"));
        statements.push(format!(
            "web_{index} = filter_period_intersect(web_{index}, active_brave);"
        ));
        statements.push(format!("web_{index} = split_url_events(web_{index});"));
        statements.push(format!("web_events = concat(web_events, web_{index});"));
    }
    statements.push("web_events = merge_events_by_keys(web_events, [\"url\"]);".to_owned());
    statements.push("RETURN = web_events;".to_owned());
    Ok(json!({"timeperiods": [format!("{start}/{end}")], "query": statements}))
}

pub fn aggregate_website_usage(events: &[ActivityWatchEvent]) -> Vec<WebsiteUsage> {
    let mut usage = BTreeMap::<String, f64>::new();
    for event in events {
        if !event.duration.is_finite() || event.duration <= 0.0 {
            continue;
        }
        let Some(value) = event.data.get("url").and_then(Value::as_str) else {
            continue;
        };
        let Ok(url) = Url::parse(value) else {
            continue;
        };
        if !matches!(url.scheme(), "http" | "https") {
            continue;
        }
        if let Some(host) = url.host_str()
            && let Ok(host) = crate::website::normalize_host(host)
        {
            *usage.entry(host).or_default() += event.duration;
        }
    }
    usage
        .into_iter()
        .map(|(host, seconds)| WebsiteUsage { host, seconds })
        .collect()
}

fn is_activitywatch_window_watcher(metadata: &BucketMetadata) -> bool {
    metadata.client.eq_ignore_ascii_case("aw-watcher-window")
}

fn is_window_bucket(metadata: &BucketMetadata) -> bool {
    is_activitywatch_window_watcher(metadata)
        || metadata.bucket_type.eq_ignore_ascii_case("currentwindow")
}

fn is_activitywatch_afk_watcher(metadata: &BucketMetadata) -> bool {
    metadata.client.eq_ignore_ascii_case("aw-watcher-afk")
}

fn is_afk_bucket(metadata: &BucketMetadata) -> bool {
    is_activitywatch_afk_watcher(metadata) || metadata.bucket_type.eq_ignore_ascii_case("afkstatus")
}

pub fn aggregate_app_usage(events: &[ActivityWatchEvent]) -> Vec<AppUsage> {
    let mut usage = BTreeMap::<String, f64>::new();
    for event in events {
        if !event.duration.is_finite() || event.duration <= 0.0 {
            continue;
        }
        let Some(app) = event
            .data
            .get("app")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|app| !app.is_empty())
        else {
            continue;
        };
        *usage.entry(app.to_owned()).or_default() += event.duration;
    }
    usage
        .into_iter()
        .map(|(app, seconds)| AppUsage { app, seconds })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn selects_only_local_brave_web_buckets() {
        let buckets = BTreeMap::from([
            (
                "aw-watcher-web-brave_local".into(),
                BucketMetadata {
                    client: "aw-watcher-web-brave".into(),
                    bucket_type: "web.tab.current".into(),
                    hostname: Some("local".into()),
                },
            ),
            (
                "aw-watcher-web-firefox_local".into(),
                BucketMetadata {
                    client: "aw-watcher-web-firefox".into(),
                    bucket_type: "web.tab.current".into(),
                    hostname: Some("local".into()),
                },
            ),
            (
                "aw-watcher-web-chrome_local".into(),
                BucketMetadata {
                    client: "aw-watcher-web-chrome".into(),
                    bucket_type: "web.tab.current".into(),
                    hostname: Some("local".into()),
                },
            ),
            (
                "aw-watcher-web-brave_remote".into(),
                BucketMetadata {
                    client: "aw-watcher-web-brave".into(),
                    bucket_type: "web.tab.current".into(),
                    hostname: Some("remote".into()),
                },
            ),
        ]);
        assert_eq!(
            select_web_buckets(&buckets, "local"),
            vec!["aw-watcher-web-brave_local"]
        );
        assert!(select_web_buckets(&buckets, "unknown").is_empty());
        assert!(select_web_buckets(&BTreeMap::new(), "local").is_empty());
    }

    #[test]
    fn falls_back_to_generic_chromium_bucket_only_when_brave_bucket_is_missing() {
        let buckets = BTreeMap::from([(
            "aw-watcher-web-chrome_local".into(),
            BucketMetadata {
                client: "aw-watcher-web-chrome".into(),
                bucket_type: "web.tab.current".into(),
                hostname: Some("local".into()),
            },
        )]);
        assert_eq!(
            select_web_buckets(&buckets, "local"),
            vec!["aw-watcher-web-chrome_local"]
        );
    }

    #[test]
    fn website_query_intersects_brave_foreground_and_non_afk_periods() {
        let query = build_website_usage_query(&["web".into()], "window", "afk", "a", "b").unwrap();
        let query = query["query"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(Value::as_str)
            .collect::<Vec<_>>()
            .join("\n");
        assert!(query.contains("filter_keyvals_regex(window_events, \"app\", \"(?i)(brave)\")"));
        assert!(query.contains("filter_period_intersect(brave_windows, not_afk)"));
        assert!(query.contains("split_url_events(web_0)"));
    }

    #[test]
    fn website_events_aggregate_by_hostname_not_full_url() {
        let events = vec![
            ActivityWatchEvent {
                timestamp: "".into(),
                duration: 10.0,
                data: json!({"url":"https://www.example.org/a?q=1"}),
            },
            ActivityWatchEvent {
                timestamp: "".into(),
                duration: 5.0,
                data: json!({"url":"https://www.example.org/b"}),
            },
        ];
        assert_eq!(
            aggregate_website_usage(&events),
            vec![WebsiteUsage {
                host: "www.example.org".into(),
                seconds: 15.0
            }]
        );
    }

    #[test]
    fn query_endpoint_uses_expected_rest_path() {
        let client = ActivityWatchClient::new(&ActivityWatchConfig::default())
            .expect("default ActivityWatch config should be valid");
        let url = client
            .endpoint("api/0/query/")
            .expect("query API endpoint should be valid");

        assert_eq!(url.path(), "/api/0/query/");
    }

    #[test]
    fn active_usage_query_filters_afk_and_groups_only_by_app() {
        let query = build_active_usage_query(
            "window_bucket",
            "afk_bucket",
            "2026-12-04T00:00:00Z",
            "2026-12-04T12:00:00Z",
        )
        .expect("active usage query should serialize");
        let statements = query["query"].as_array().expect("query statements");

        assert!(statements.iter().any(|statement| {
            statement
                .as_str()
                .is_some_and(|text| text.contains("filter_period_intersect"))
        }));
        assert!(statements.iter().any(|statement| {
            statement
                .as_str()
                .is_some_and(|text| text.contains("[\"not-afk\"]"))
        }));
        assert!(statements.iter().any(|statement| {
            statement
                .as_str()
                .is_some_and(|text| text.contains("merge_events_by_keys(events, [\"app\"]"))
        }));
        assert_eq!(
            query["timeperiods"][0],
            "2026-12-04T00:00:00Z/2026-12-04T12:00:00Z"
        );
    }
}
