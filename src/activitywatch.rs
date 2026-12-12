use std::{
    cmp::Reverse,
    collections::{BTreeMap, BTreeSet},
};

use jiff::Timestamp;
use reqwest::{Client, Url};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::time::Duration;

use crate::{
    config::{ActivityWatchConfig, validate_activitywatch_url},
    error::{Error, Result},
};

const API_PREFIX: &str = "api/0/";
const MAX_RESPONSE_BODY_BYTES: usize = 8 * 1024 * 1024;
const BRAVE_WINDOW_APP_PATTERN: &str = concat!(
    r"(?i)^(brave|brave-browser|brave-browser-stable|",
    r"brave-browser-beta|brave-browser-nightly|brave-browser-dev|",
    r"brave browser|com[.]brave[.]browser)$"
);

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
        validate_activitywatch_url(&base_url)?;
        if !base_url.path().ends_with('/') {
            let path = format!("{}/", base_url.path());
            base_url.set_path(&path);
        }
        let http = Client::builder()
            .timeout(Duration::from_secs(8))
            // ActivityWatch requests may carry a bearer key; do not follow
            // redirects with that credential attached or route localhost
            // traffic through system proxy environment variables.
            .redirect(reqwest::redirect::Policy::none())
            .no_proxy()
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
        let (info, buckets) =
            tokio::try_join!(self.get_json("api/0/info"), self.get_json("api/0/buckets/"))?;
        self.resolve_status(info, &buckets)
    }

    fn resolve_status(
        &self,
        info: ActivityWatchInfo,
        buckets: &BTreeMap<String, BucketMetadata>,
    ) -> Result<ActivityWatchStatus> {
        let window_bucket = select_window_bucket(buckets, &info.hostname, &self.window_bucket)?;
        let hostname = buckets
            .get(&window_bucket)
            .and_then(bucket_hostname)
            .ok_or_else(|| {
                Error::ActivityWatchResponse(format!(
                    "window bucket `{window_bucket}` has no device hostname; matching AFK and web buckets is unsafe"
                ))
            })?;
        let afk_bucket = select_afk_bucket(buckets, hostname, &self.afk_bucket)?;
        let web_buckets = select_web_buckets(buckets, hostname);
        Ok(ActivityWatchStatus {
            server_url: self.base_url.to_string(),
            hostname: hostname.to_owned(),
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
        let (start_micros, end_micros) = parse_usage_bounds(start, end)?;
        let query =
            build_website_usage_query(&status.web_buckets, &status.window_bucket, afk, start, end)?;
        let periods: Vec<Vec<ActivityWatchEvent>> = self.post_json("api/0/query/", &query).await?;
        let events = periods.into_iter().flatten().collect::<Vec<_>>();
        Ok((
            status,
            website_usage_within(&events, start_micros, end_micros),
        ))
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
        read_bounded_json(response, method, endpoint, MAX_RESPONSE_BODY_BYTES).await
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

async fn read_bounded_json<T: for<'de> Deserialize<'de>>(
    response: reqwest::Response,
    method: &str,
    endpoint: &str,
    limit_bytes: usize,
) -> Result<T> {
    let response_too_large = || Error::ActivityWatchResponseTooLarge {
        endpoint: format!("{method} {endpoint}"),
        limit_bytes,
    };
    if response
        .content_length()
        .is_some_and(|length| length > limit_bytes as u64)
    {
        return Err(response_too_large());
    }

    let mut response = response;
    let mut body = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(|error| {
        Error::ActivityWatchResponse(format!(
            "{method} {endpoint} response body could not be read: {error}"
        ))
    })? {
        if chunk.len() > limit_bytes.saturating_sub(body.len()) {
            return Err(response_too_large());
        }
        body.extend_from_slice(&chunk);
    }

    serde_json::from_slice(&body).map_err(|error| {
        Error::ActivityWatchResponse(format!(
            "{method} {endpoint} returned invalid JSON: {error}"
        ))
    })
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

    let candidates: Vec<_> = buckets
        .iter()
        .filter(|(_, metadata)| is_window_bucket(metadata))
        .collect();
    let selected = candidates
        .iter()
        .copied()
        .filter(|(_, metadata)| same_device(metadata, hostname))
        .collect::<Vec<_>>();
    // Prefer a watcher on the server's own device. A lone known remote
    // window bucket is also usable, provided all linked buckets follow it.
    if selected.is_empty() {
        return Err(Error::ActivityWatchBucketNotFound(
            "a local window watcher for auto selection".into(),
        ));
    }
    prefer_standard_watcher(&selected, is_activitywatch_window_watcher)?
        .ok_or_else(|| Error::ActivityWatchBucketNotFound("auto".into()))
}

pub fn select_afk_bucket(
    buckets: &BTreeMap<String, BucketMetadata>,
    hostname: &str,
    requested: &str,
) -> Result<Option<String>> {
    if requested != "auto" {
        return match buckets.get(requested) {
            Some(metadata) if is_afk_bucket(metadata) && same_device(metadata, hostname) => {
                Ok(Some(requested.to_owned()))
            }
            Some(metadata) if is_afk_bucket(metadata) => Err(Error::Config(format!(
                "ActivityWatch AFK bucket `{requested}` must belong to window device `{hostname}`"
            ))),
            _ => Err(Error::ActivityWatchBucketNotFound(requested.to_owned())),
        };
    }

    let local = buckets
        .iter()
        .filter(|(_, metadata)| is_afk_bucket(metadata) && same_device(metadata, hostname))
        .collect::<Vec<_>>();
    prefer_standard_watcher(&local, is_activitywatch_afk_watcher)
}

fn prefer_standard_watcher(
    candidates: &[(&String, &BucketMetadata)],
    is_standard: fn(&BucketMetadata) -> bool,
) -> Result<Option<String>> {
    let mut standard = candidates
        .iter()
        .filter(|(_, metadata)| is_standard(metadata));
    match (standard.next(), standard.next(), candidates) {
        (Some((id, _)), None, _) | (None, None, [(id, _)]) => Ok(Some((*id).clone())),
        (None, None, []) => Ok(None),
        _ => Err(Error::ActivityWatchBucketAmbiguous),
    }
}

fn bucket_hostname(metadata: &BucketMetadata) -> Option<&str> {
    metadata
        .hostname
        .as_deref()
        .map(str::trim)
        .filter(|hostname| !hostname.is_empty() && !hostname.eq_ignore_ascii_case("unknown"))
}

fn same_device(metadata: &BucketMetadata, hostname: &str) -> bool {
    bucket_hostname(metadata).is_some_and(|candidate| candidate.eq_ignore_ascii_case(hostname))
}

pub fn select_web_buckets(
    buckets: &BTreeMap<String, BucketMetadata>,
    hostname: &str,
) -> Vec<String> {
    let local_web_buckets = buckets
        .iter()
        .filter(|(_, meta)| {
            meta.bucket_type.eq_ignore_ascii_case("web.tab.current") && same_device(meta, hostname)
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
    // A generic Chromium bucket can contain Chrome events while Brave is
    // foreground, so it cannot safely support Brave-specific site limits.
    Vec::new()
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
    statements.push(format!(
        "brave_windows = filter_keyvals_regex(window_events, \"app\", \"{BRAVE_WINDOW_APP_PATTERN}\");"
    ));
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
    // Keep interval boundaries for overlap removal in the client. Merging
    // by URL here would turn several visits into one synthetic interval.
    statements.push("RETURN = web_events;".to_owned());
    Ok(json!({"timeperiods": [format!("{start}/{end}")], "query": statements}))
}

pub fn aggregate_website_usage(events: &[ActivityWatchEvent]) -> Vec<WebsiteUsage> {
    website_usage_within(events, i64::MIN, i64::MAX)
}

fn parse_usage_bounds(start: &str, end: &str) -> Result<(i64, i64)> {
    let parse = |value: &str| {
        value
            .parse::<Timestamp>()
            .map(|date| date.as_microsecond())
            .map_err(|error| {
                Error::Config(format!(
                    "invalid RFC 3339 ActivityWatch query time: {error}"
                ))
            })
    };
    let (start, end) = (parse(start)?, parse(end)?);
    if start > end {
        return Err(Error::Config(
            "ActivityWatch query start must not be after end".into(),
        ));
    }
    Ok((start, end))
}

fn website_usage_within(
    events: &[ActivityWatchEvent],
    period_start: i64,
    period_end: i64,
) -> Vec<WebsiteUsage> {
    let mut hosts = Vec::new();
    let mut boundaries = Vec::new();
    for event in events {
        let Ok(start) = event.timestamp.parse::<Timestamp>() else {
            continue;
        };
        let Some(duration) = Duration::try_from_secs_f64(event.duration).ok() else {
            continue;
        };
        let Ok(end) = start.checked_add(duration) else {
            continue;
        };
        let source_start = start.as_microsecond();
        let start = source_start.max(period_start);
        let end = end.as_microsecond().min(period_end);
        if start >= end {
            continue;
        }
        let host = event
            .data
            .get("url")
            .and_then(Value::as_str)
            .and_then(|url| Url::parse(url).ok())
            .filter(|url| matches!(url.scheme(), "http" | "https"))
            .and_then(|url| crate::website::normalize_host(url.host_str()?).ok());
        let index = hosts.len();
        hosts.push(host);
        // The newest observation wins. For equal timestamps, prefer the
        // earlier source in the query output (bucket IDs are sorted).
        let priority = (source_start, Reverse(index));
        boundaries.push((start, true, priority));
        boundaries.push((end, false, priority));
    }
    boundaries.sort_unstable();
    let mut active = BTreeSet::<(i64, Reverse<usize>)>::new();
    let mut previous = boundaries.first().map_or(0, |(time, _, _)| *time);
    let mut usage = BTreeMap::<&str, f64>::new();
    for (time, opens, priority) in boundaries {
        if time > previous
            && let Some((_, Reverse(index))) = active.last().copied()
            && let Some(host) = hosts[index].as_deref()
        {
            let seconds = (time as i128 - previous as i128) as f64 / 1_000_000.0;
            *usage.entry(host).or_default() += seconds;
        }
        previous = time;
        if opens {
            active.insert(priority);
        } else {
            active.remove(&priority);
        }
    }
    usage
        .into_iter()
        .map(|(host, seconds)| WebsiteUsage {
            host: host.to_owned(),
            seconds,
        })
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

    async fn local_http_response(response: Vec<u8>) -> reqwest::Response {
        use tokio::{
            io::{AsyncReadExt, AsyncWriteExt},
            net::TcpListener,
        };

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.unwrap();
            let mut request = [0; 1024];
            let _ = stream.read(&mut request).await;
            let _ = stream.write_all(&response).await;
        });
        Client::builder()
            .no_proxy()
            .build()
            .unwrap()
            .get(format!("http://{address}/"))
            .send()
            .await
            .unwrap()
    }

    #[tokio::test]
    async fn rejects_declared_activitywatch_response_over_limit() {
        let response = local_http_response(
            b"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: 17\r\nConnection: close\r\n\r\n"
                .to_vec(),
        )
        .await;
        let error = read_bounded_json::<Value>(response, "GET", "api/0/info", 16)
            .await
            .unwrap_err();

        assert!(matches!(
            error,
            Error::ActivityWatchResponseTooLarge {
                limit_bytes: 16,
                ..
            }
        ));
    }

    #[tokio::test]
    async fn rejects_chunked_activitywatch_response_over_limit() {
        let body = "x".repeat(17);
        let response = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n{:X}\r\n{body}\r\n0\r\n\r\n",
            body.len(),
        );
        let response = local_http_response(response.into_bytes()).await;
        let error = read_bounded_json::<Value>(response, "GET", "api/0/query/", 16)
            .await
            .unwrap_err();

        assert!(matches!(
            error,
            Error::ActivityWatchResponseTooLarge {
                limit_bytes: 16,
                ..
            }
        ));
    }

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
    fn does_not_use_generic_chromium_bucket_for_brave_site_limits() {
        let buckets = BTreeMap::from([(
            "aw-watcher-web-chrome_local".into(),
            BucketMetadata {
                client: "aw-watcher-web-chrome".into(),
                bucket_type: "web.tab.current".into(),
                hostname: Some("local".into()),
            },
        )]);
        assert!(select_web_buckets(&buckets, "local").is_empty());
    }

    #[test]
    fn website_query_uses_exact_brave_app_identities_and_excludes_afk_periods() {
        assert!(BRAVE_WINDOW_APP_PATTERN.starts_with("(?i)^("));
        assert!(BRAVE_WINDOW_APP_PATTERN.ends_with(")$"));
        assert!(BRAVE_WINDOW_APP_PATTERN.contains("brave-browser"));
        assert!(BRAVE_WINDOW_APP_PATTERN.contains("com[.]brave[.]browser"));
        assert!(!BRAVE_WINDOW_APP_PATTERN.contains(".*"));

        let query = build_website_usage_query(&["web".into()], "window", "afk", "a", "b").unwrap();
        let query = query["query"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(Value::as_str)
            .collect::<Vec<_>>()
            .join("\n");
        let expected_filter = format!(
            "filter_keyvals_regex(window_events, \"app\", \"{BRAVE_WINDOW_APP_PATTERN}\");"
        );
        assert!(query.contains(&expected_filter));
        assert!(query.contains("filter_period_intersect(brave_windows, not_afk)"));
        assert!(query.contains("split_url_events(web_0)"));
    }

    #[test]
    fn website_events_aggregate_by_hostname_not_full_url() {
        let events = vec![
            ActivityWatchEvent {
                timestamp: "2026-12-04T10:00:00Z".into(),
                duration: 10.0,
                data: json!({"url":"https://www.example.org/a?q=1"}),
            },
            ActivityWatchEvent {
                timestamp: "2026-12-04T10:00:12Z".into(),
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
    fn overlapping_website_observations_only_charge_one_site_at_a_time() {
        let event = |time: &str, duration: f64, url: &str| ActivityWatchEvent {
            timestamp: format!("2026-12-04T10:{time}Z"),
            duration,
            data: json!({"url": url}),
        };
        let events = [
            event("00:00", 60.0, "https://example.org/a"),
            event("00:30", 45.0, "https://example.org/b"),
            event("00:45", 10.0, "https://example.com/"),
            event("00:30", 45.0, "https://example.org/b"),
        ];
        assert_eq!(
            aggregate_website_usage(&events),
            [
                WebsiteUsage {
                    host: "example.com".into(),
                    seconds: 10.0
                },
                WebsiteUsage {
                    host: "example.org".into(),
                    seconds: 65.0
                },
            ],
        );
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
