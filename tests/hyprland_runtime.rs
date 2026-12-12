use std::{process::Stdio, time::Duration};

use aw_limiter::desktop::{
    backend::{DesktopBackend, RestrictionStrategy, WindowEventStream},
    backends::hyprland::HyprlandBackend,
    model::{Window, WindowEvent, WindowId},
};
use tokio::{
    process::Command,
    time::{sleep, timeout},
};

const TEST_APP_ID: &str = "org.freedesktop.weston.simple-shm";

#[tokio::test]
async fn hyprland_manages_a_disposable_native_wayland_window() {
    if std::env::var_os("AW_LIMITER_HYPRLAND_RUNTIME_TEST").is_none() {
        eprintln!(
            "skipping Hyprland runtime test; use scripts/test-hyprland-runtime.sh to enable it"
        );
        return;
    }

    let backend = HyprlandBackend::connect()
        .await
        .expect("connect to the isolated Hyprland session");
    backend
        .health_check()
        .await
        .expect("probe the Hyprland command socket");
    assert!(backend.capabilities().list_windows);
    assert!(backend.capabilities().focused_window);
    assert!(backend.capabilities().window_events);
    assert!(backend.capabilities().hide);
    assert!(backend.capabilities().restore);
    assert!(backend.capabilities().close);
    assert!(!backend.capabilities().minimize);

    let mut events = backend
        .subscribe()
        .await
        .expect("subscribe to Hyprland window events");
    let client_path = std::env::var_os("AW_LIMITER_WAYLAND_TEST_CLIENT")
        .expect("the test script must provide weston-simple-shm");
    let mut client = Command::new(client_path)
        .stdin(Stdio::null())
        .kill_on_drop(true)
        .spawn()
        .expect("start the disposable native Wayland test client");

    let opened = wait_for_opened_window(&mut events).await;
    assert_eq!(opened.app_id.as_deref(), Some(TEST_APP_ID));
    let focused = wait_for_focused_window(&backend, &opened.id).await;
    assert_eq!(focused.app_id.as_deref(), Some(TEST_APP_ID));

    let visible = wait_for_window(&backend, &opened.id, false).await;
    let original_workspace = visible
        .workspace
        .clone()
        .expect("Hyprland should report the original workspace");
    assert!(!original_workspace.starts_with("special:"));
    let original_floating = visible.floating;

    let receipt = backend
        .restrict_snapshot_window(&visible, RestrictionStrategy::Auto)
        .await
        .expect("move the native Wayland window into aw-limiter's special workspace");
    let hidden = wait_for_window(&backend, &opened.id, true).await;
    assert!(
        hidden
            .workspace
            .as_deref()
            .is_some_and(|workspace| workspace.starts_with("special:aw-limiter-"))
    );

    backend
        .restore_window(&receipt)
        .await
        .expect("restore the window using its owned restriction receipt");
    let restored = wait_for_window(&backend, &opened.id, false).await;
    assert_eq!(
        restored.workspace.as_deref(),
        Some(original_workspace.as_str())
    );
    assert_eq!(restored.floating, original_floating);

    backend
        .request_close_snapshot_window(&restored)
        .await
        .expect("request a normal close from the native Wayland application");
    wait_for_closed_window(&mut events, &opened.id).await;
    let status = timeout(Duration::from_secs(5), client.wait())
        .await
        .expect("the Wayland client should exit after accepting the close request")
        .expect("wait for the Wayland client process");
    assert!(
        status.success(),
        "Wayland client exited unsuccessfully: {status}"
    );
}

async fn wait_for_opened_window(events: &mut WindowEventStream) -> Window {
    timeout(Duration::from_secs(10), async {
        loop {
            match events.recv().await {
                Some(WindowEvent::Opened(window))
                    if window.app_id.as_deref() == Some(TEST_APP_ID) =>
                {
                    break window;
                }
                Some(_) => {}
                None => panic!("Hyprland event subscription closed before the window opened"),
            }
        }
    })
    .await
    .unwrap_or_else(|_| panic!("Hyprland did not report the native Wayland test window"))
}

async fn wait_for_focused_window(backend: &HyprlandBackend, id: &WindowId) -> Window {
    timeout(Duration::from_secs(10), async {
        loop {
            if let Some(window) = backend
                .focused_window()
                .await
                .expect("query Hyprland's focused window")
                && &window.id == id
            {
                return window;
            }
            sleep(Duration::from_millis(25)).await;
        }
    })
    .await
    .unwrap_or_else(|_| panic!("Hyprland did not focus the native Wayland test window"))
}

async fn wait_for_window(backend: &HyprlandBackend, id: &WindowId, hidden: bool) -> Window {
    timeout(Duration::from_secs(10), async {
        loop {
            if let Some(window) = backend
                .list_windows()
                .await
                .expect("list Hyprland windows while waiting for workspace state")
                .into_iter()
                .find(|window| &window.id == id)
                && window.managed_hidden == hidden
            {
                return window;
            }
            sleep(Duration::from_millis(25)).await;
        }
    })
    .await
    .unwrap_or_else(|_| panic!("Hyprland did not reach managed_hidden={hidden}"))
}

async fn wait_for_closed_window(events: &mut WindowEventStream, id: &WindowId) {
    timeout(Duration::from_secs(10), async {
        loop {
            match events.recv().await {
                Some(WindowEvent::Closed(closed_id)) if &closed_id == id => break,
                Some(_) => {}
                None => panic!("Hyprland event subscription closed before the window closed"),
            }
        }
    })
    .await
    .unwrap_or_else(|_| panic!("Hyprland did not report the closed Wayland test window"));
}
