use std::collections::BTreeMap;
use std::time::Duration;

use aw_limiter::activitywatch::{
    ActivityWatchClient, ActivityWatchEvent, BucketMetadata, aggregate_app_usage,
    select_afk_bucket, select_window_bucket,
};
use aw_limiter::config::ActivityWatchConfig;
use serde_json::json;

fn metadata(client: &str, bucket_type: &str, hostname: &str) -> BucketMetadata {
    BucketMetadata {
        client: client.into(),
        bucket_type: bucket_type.into(),
        hostname: Some(hostname.into()),
    }
}

#[test]
fn discovers_window_bucket_for_server_hostname() {
    let buckets = BTreeMap::from([
        (
            "aw-watcher-window-other".into(),
            metadata("aw-watcher-window", "currentwindow", "other"),
        ),
        (
            "aw-watcher-window-boqche".into(),
            metadata("aw-watcher-window", "currentwindow", "boqche"),
        ),
        (
            "custom".into(),
            metadata("another-client", "currentwindow", "boqche"),
        ),
    ]);

    let bucket = select_window_bucket(&buckets, "boqche", "auto")
        .expect("the local host's window bucket should be discovered");

    assert_eq!(bucket, "aw-watcher-window-boqche");
}

#[test]
fn explicit_bucket_override_must_exist_and_be_a_window_bucket() {
    let buckets = BTreeMap::from([
        (
            "aw-watcher-window-boqche".into(),
            metadata("aw-watcher-window", "currentwindow", "boqche"),
        ),
        (
            "aw-watcher-afk-boqche".into(),
            metadata("aw-watcher-afk", "afkstatus", "boqche"),
        ),
    ]);

    let selected = select_window_bucket(&buckets, "boqche", "aw-watcher-window-boqche")
        .expect("explicit window bucket should be accepted");
    assert_eq!(selected, "aw-watcher-window-boqche");
    assert!(select_window_bucket(&buckets, "boqche", "aw-watcher-afk-boqche").is_err());
}

#[test]
fn remote_window_buckets_are_not_used_for_local_auto_selection() {
    let buckets = BTreeMap::from([
        (
            "window-a".into(),
            metadata("aw-watcher-window", "currentwindow", "host-a"),
        ),
        (
            "window-b".into(),
            metadata("aw-watcher-window", "currentwindow", "host-b"),
        ),
    ]);

    let error = select_window_bucket(&buckets, "unknown-host", "auto")
        .expect_err("ambiguous discovery should not pick an arbitrary history bucket");

    assert!(error.to_string().contains("not found"));
}

#[test]
fn multiple_local_window_buckets_require_explicit_selection() {
    let buckets = BTreeMap::from([
        (
            "window-a".into(),
            metadata("custom-window-a", "currentwindow", "local"),
        ),
        (
            "window-b".into(),
            metadata("custom-window", "currentwindow", "local"),
        ),
    ]);

    let error = select_window_bucket(&buckets, "local", "auto")
        .expect_err("ambiguous local histories should require an explicit choice");
    assert!(error.to_string().contains("ambiguous"));
}

#[test]
fn discovers_afk_bucket_for_server_hostname() {
    let buckets = BTreeMap::from([
        (
            "aw-watcher-afk-other".into(),
            metadata("aw-watcher-afk", "afkstatus", "other"),
        ),
        (
            "aw-watcher-afk-boqche".into(),
            metadata("aw-watcher-afk", "afkstatus", "boqche"),
        ),
    ]);

    let bucket = select_afk_bucket(&buckets, "boqche", "auto")
        .expect("AFK bucket should be discoverable")
        .expect("matching host has an AFK bucket");

    assert_eq!(bucket, "aw-watcher-afk-boqche");
}

#[test]
fn missing_afk_bucket_is_explicit_for_active_time_budgets() {
    let buckets = BTreeMap::from([(
        "aw-watcher-window-boqche".into(),
        metadata("aw-watcher-window", "currentwindow", "boqche"),
    )]);

    assert_eq!(select_afk_bucket(&buckets, "boqche", "auto").unwrap(), None);
}

#[test]
fn an_afk_bucket_from_another_device_is_not_a_fallback() {
    let buckets = BTreeMap::from([(
        "aw-watcher-afk-remote".into(),
        metadata("aw-watcher-afk", "afkstatus", "remote"),
    )]);

    assert_eq!(select_afk_bucket(&buckets, "local", "auto").unwrap(), None);
    assert!(select_afk_bucket(&buckets, "local", "aw-watcher-afk-remote").is_err());
}

#[test]
fn prefers_custom_local_window_watcher_over_remote_default() {
    let buckets = BTreeMap::from([
        (
            "aw-watcher-window-remote".into(),
            metadata("aw-watcher-window", "currentwindow", "remote"),
        ),
        (
            "custom-window".into(),
            metadata("aw-watcher-other", "currentwindow", "local"),
        ),
    ]);

    assert_eq!(
        select_window_bucket(&buckets, "local", "auto").unwrap(),
        "custom-window"
    );
}

#[test]
fn aggregates_durations_by_app_without_exposing_titles() {
    let events = vec![
        ActivityWatchEvent {
            timestamp: "2026-12-04T10:00:00Z".into(),
            duration: 12.5,
            data: json!({"app": "Firefox", "title": "private page"}),
        },
        ActivityWatchEvent {
            timestamp: "2026-12-04T10:00:12Z".into(),
            duration: 7.5,
            data: json!({"app": "Firefox", "title": "another page"}),
        },
        ActivityWatchEvent {
            timestamp: "2026-12-04T10:00:20Z".into(),
            duration: 4.0,
            data: json!({"app": "Code", "title": "editor"}),
        },
    ];

    let usage = aggregate_app_usage(&events);

    assert_eq!(usage.len(), 2);
    assert_eq!(usage[0].app, "Code");
    assert_eq!(usage[0].seconds, 4.0);
    assert_eq!(usage[1].app, "Firefox");
    assert_eq!(usage[1].seconds, 20.0);
}

#[test]
fn ignores_missing_app_and_invalid_durations() {
    let events = vec![
        ActivityWatchEvent {
            timestamp: "2026-12-04T10:00:00Z".into(),
            duration: 10.0,
            data: json!({"title": "not an app identity"}),
        },
        ActivityWatchEvent {
            timestamp: "2026-12-04T10:00:10Z".into(),
            duration: -1.0,
            data: json!({"app": "bad"}),
        },
        ActivityWatchEvent {
            timestamp: "2026-12-04T10:00:11Z".into(),
            duration: f64::INFINITY,
            data: json!({"app": "bad"}),
        },
    ];

    assert!(aggregate_app_usage(&events).is_empty());
}

#[tokio::test]
async fn activitywatch_client_does_not_follow_redirects() {
    use tokio::{
        io::{AsyncReadExt, AsyncWriteExt},
        net::TcpListener,
        time::timeout,
    };

    let redirected = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let redirected_address = redirected.local_addr().unwrap();
    let redirected_requests = tokio::spawn(async move {
        let mut requests = 0;
        while let Ok(Ok((mut stream, _))) =
            timeout(Duration::from_millis(200), redirected.accept()).await
        {
            let mut request = [0; 2048];
            let _ = stream.read(&mut request).await;
            requests += 1;
            stream
                .write_all(b"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{}")
                .await
                .unwrap();
        }
        requests
    });

    let source = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let source_address = source.local_addr().unwrap();
    let source_task = tokio::spawn(async move {
        while let Ok(Ok((mut stream, _))) =
            timeout(Duration::from_millis(200), source.accept()).await
        {
            let mut request = [0; 2048];
            let _ = stream.read(&mut request).await;
            let response = format!(
                "HTTP/1.1 302 Found\r\nLocation: http://{redirected_address}/collect\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
            );
            stream.write_all(response.as_bytes()).await.unwrap();
        }
    });

    let config = ActivityWatchConfig {
        base_url: format!("http://{source_address}/"),
        api_key: Some("do-not-forward".into()),
        ..ActivityWatchConfig::default()
    };
    let client = ActivityWatchClient::new(&config).unwrap();
    assert!(client.status().await.is_err());
    source_task.await.unwrap();
    assert_eq!(redirected_requests.await.unwrap(), 0);
}
