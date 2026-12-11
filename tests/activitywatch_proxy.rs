use std::{ffi::OsString, time::Duration};

use aw_limiter::{activitywatch::ActivityWatchClient, config::ActivityWatchConfig};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpListener,
    time::timeout,
};

struct RestoreProxyEnvironment(Vec<(&'static str, Option<OsString>)>);

impl RestoreProxyEnvironment {
    fn set(proxy: &str) -> Self {
        const KEYS: &[&str] = &[
            "HTTP_PROXY",
            "http_proxy",
            "HTTPS_PROXY",
            "https_proxy",
            "ALL_PROXY",
            "all_proxy",
            "NO_PROXY",
            "no_proxy",
        ];
        let previous = KEYS
            .iter()
            .map(|&key| (key, std::env::var_os(key)))
            .collect();
        for key in ["HTTP_PROXY", "http_proxy", "ALL_PROXY", "all_proxy"] {
            // This integration test runs in its own process and is the only
            // test in the target, so the temporary proxy configuration is
            // isolated from the rest of the test suite.
            unsafe { std::env::set_var(key, proxy) };
        }
        for key in ["HTTPS_PROXY", "https_proxy", "NO_PROXY", "no_proxy"] {
            unsafe { std::env::remove_var(key) };
        }
        Self(previous)
    }
}

impl Drop for RestoreProxyEnvironment {
    fn drop(&mut self) {
        for (key, value) in self.0.drain(..) {
            if let Some(value) = value {
                unsafe { std::env::set_var(key, value) };
            } else {
                unsafe { std::env::remove_var(key) };
            }
        }
    }
}

#[tokio::test]
async fn activitywatch_loopback_ignores_system_proxy_environment() {
    let proxy_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let proxy_address = proxy_listener.local_addr().unwrap();
    let proxy_hit = tokio::spawn(async move {
        if let Ok(Ok((mut stream, _))) =
            timeout(Duration::from_secs(2), proxy_listener.accept()).await
        {
            let mut request = [0; 1024];
            let _ = stream.read(&mut request).await;
            let _ = stream
                .write_all(
                    b"HTTP/1.1 502 Bad Gateway\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                )
                .await;
            true
        } else {
            false
        }
    });

    let activitywatch = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let activitywatch_address = activitywatch.local_addr().unwrap();
    let activitywatch_requests = tokio::spawn(async move {
        let mut requests = Vec::new();
        for _ in 0..2 {
            let (mut stream, _) = timeout(Duration::from_secs(2), activitywatch.accept())
                .await
                .unwrap()
                .unwrap();
            let mut request = [0; 2048];
            let size = stream.read(&mut request).await.unwrap();
            let request = String::from_utf8_lossy(&request[..size]).to_string();
            let body = if request.starts_with("GET /api/0/info ") {
                r#"{"hostname":"test-host","version":"test"}"#
            } else {
                r#"{"aw-watcher-window_test":{"client":"aw-watcher-window","type":"currentwindow","hostname":"test-host"},"aw-watcher-afk_test":{"client":"aw-watcher-afk","type":"afkstatus","hostname":"test-host"}}"#
            };
            let response = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len(),
            );
            stream.write_all(response.as_bytes()).await.unwrap();
            requests.push(request);
        }
        requests
    });

    let proxy_url = format!("http://{proxy_address}");
    let _restore_environment = RestoreProxyEnvironment::set(&proxy_url);
    let config = ActivityWatchConfig {
        base_url: format!("http://{activitywatch_address}/"),
        api_key: Some("local-test-key".into()),
        ..ActivityWatchConfig::default()
    };
    let status = ActivityWatchClient::new(&config)
        .unwrap()
        .status()
        .await
        .unwrap();

    assert_eq!(status.hostname, "test-host");
    let requests = activitywatch_requests.await.unwrap();
    assert_eq!(requests.len(), 2);
    assert!(
        requests
            .iter()
            .all(|request| request.starts_with("GET /api/0/"))
    );
    assert!(
        requests
            .iter()
            .all(|request| request.contains("authorization: Bearer local-test-key"))
    );
    assert!(
        !proxy_hit.await.unwrap(),
        "loopback requests must bypass HTTP_PROXY"
    );
}
