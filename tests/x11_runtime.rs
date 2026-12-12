use std::{error::Error, process, process::Stdio, time::Duration};

use aw_limiter::desktop::{
    backend::{DesktopBackend, RestrictionStrategy, WindowEventStream},
    backends::i3_sway::I3SwayBackend,
    backends::x11::X11Backend,
    detection::BackendKind,
    model::{Window, WindowEvent, WindowId},
};
use aw_limiter::error::Error as BackendError;
use aw_limiter::ipc::{
    client,
    protocol::{Command, ReplyData},
};
use tempfile::tempdir;
use tokio::{
    process::Command as ProcessCommand,
    time::{sleep, timeout},
};
use x11rb::{
    COPY_FROM_PARENT,
    connection::Connection,
    protocol::xproto::{AtomEnum, ConnectionExt, CreateWindowAux, PropMode, WindowClass},
    rust_connection::RustConnection,
    wrapper::ConnectionExt as _,
};

const TEST_INSTANCE: &str = "aw-limiter-runtime-test";
const TEST_CLASS: &str = "AwLimiterRuntimeTest";

struct TestWindow {
    connection: RustConnection,
    id: u32,
}

impl TestWindow {
    fn create() -> Result<Self, Box<dyn Error>> {
        let (connection, screen_num) = x11rb::connect(None)?;
        let screen = &connection.setup().roots[screen_num];
        let id = connection.generate_id()?;
        connection
            .create_window(
                COPY_FROM_PARENT as u8,
                id,
                screen.root,
                20,
                20,
                320,
                180,
                0,
                WindowClass::INPUT_OUTPUT,
                0,
                &CreateWindowAux::new().background_pixel(screen.white_pixel),
            )?
            .check()?;

        let class = format!("{TEST_INSTANCE}\0{TEST_CLASS}\0");
        connection
            .change_property8(
                PropMode::REPLACE,
                id,
                AtomEnum::WM_CLASS,
                AtomEnum::STRING,
                class.as_bytes(),
            )?
            .check()?;
        connection
            .change_property8(
                PropMode::REPLACE,
                id,
                AtomEnum::WM_NAME,
                AtomEnum::STRING,
                b"aw-limiter disposable X11 integration window",
            )?
            .check()?;
        let net_wm_pid = connection.intern_atom(false, b"_NET_WM_PID")?.reply()?.atom;
        connection
            .change_property32(
                PropMode::REPLACE,
                id,
                net_wm_pid,
                AtomEnum::CARDINAL,
                &[process::id()],
            )?
            .check()?;
        connection.map_window(id)?.check()?;
        connection.flush()?;

        Ok(Self { connection, id })
    }
}

impl Drop for TestWindow {
    fn drop(&mut self) {
        let _ = self.connection.destroy_window(self.id);
        let _ = self.connection.flush();
    }
}

#[tokio::test]
async fn x11_backend_discovers_events_and_capability_aware_restriction() {
    if std::env::var_os("AW_LIMITER_X11_RUNTIME_TEST").is_none() {
        eprintln!("skipping X11 runtime test; use scripts/test-x11-runtime.sh to enable it");
        return;
    }

    let display = std::env::var("DISPLAY").ok();
    let backend = X11Backend::connect(display)
        .await
        .expect("connect to the EWMH-managed X11 display");
    assert!(backend.capabilities().list_windows);
    assert!(backend.capabilities().window_events);
    assert!(backend.capabilities().restore);
    let require_minimize = std::env::var_os("AW_LIMITER_X11_REQUIRE_MINIMIZE").is_some();
    if require_minimize {
        assert!(
            backend.capabilities().minimize,
            "the Openbox runtime job must advertise ICCCM minimize support"
        );
    }

    let mut events = backend.subscribe().await.expect("subscribe to X11 events");
    let test_window = TestWindow::create().expect("create a disposable X11 window");
    let discovered = wait_for_opened_test_window(&mut events, "X11").await;

    assert_eq!(discovered.instance.as_deref(), Some(TEST_INSTANCE));
    assert_eq!(discovered.class.as_deref(), Some(TEST_CLASS));
    assert_eq!(discovered.pid, Some(process::id()));
    let listed = backend
        .list_windows()
        .await
        .expect("list EWMH application windows");
    assert!(listed.iter().any(|window| window.id == discovered.id));

    let restriction = backend
        .restrict_snapshot_window(&discovered, RestrictionStrategy::Auto)
        .await;
    if backend.capabilities().minimize {
        let receipt = restriction.expect("minimize the discovered test window");
        wait_for_minimized(&backend, &discovered.id, true).await;

        backend
            .restore_window(&receipt)
            .await
            .expect("restore the window owned by the restriction receipt");
        wait_for_minimized(&backend, &discovered.id, false).await;
    } else {
        assert!(
            matches!(restriction, Err(BackendError::UnsupportedOperation(_))),
            "a WM without minimize support must report an explicit unsupported-operation error"
        );
        assert_ne!(
            backend
                .list_windows()
                .await
                .expect("list X11 windows after unsupported restriction")
                .into_iter()
                .find(|window| window.id == discovered.id)
                .and_then(|window| window.minimized),
            Some(true),
            "an unsupported restriction must not minimize the window"
        );
    }

    drop(test_window);
}

#[tokio::test]
async fn i3_hides_and_restores_a_disposable_window_to_its_original_state() {
    if std::env::var_os("AW_LIMITER_I3_RUNTIME_TEST").is_none() {
        eprintln!("skipping i3 runtime test; use scripts/test-i3-runtime.sh to enable it");
        return;
    }

    let socket = std::env::var_os("I3SOCK").expect("I3SOCK must identify the active i3 session");
    let backend = I3SwayBackend::connect(socket.into(), BackendKind::I3)
        .await
        .expect("connect to the active i3 IPC socket");
    assert!(backend.capabilities().list_windows);
    assert!(backend.capabilities().window_events);
    assert!(backend.capabilities().hide);
    assert!(backend.capabilities().restore);

    let mut events = backend
        .subscribe()
        .await
        .expect("subscribe to i3 window events");
    let test_window = TestWindow::create().expect("create a disposable X11 window");
    let opened = wait_for_opened_test_window(&mut events, "i3").await;
    let discovered = backend
        .list_windows()
        .await
        .expect("take a fresh i3 tree snapshot")
        .into_iter()
        .find(|window| window.id == opened.id)
        .expect("the opened test window should exist in the current tree");
    let original_workspace = discovered
        .workspace
        .clone()
        .expect("i3 test window should belong to a workspace");
    let original_floating = discovered
        .floating
        .expect("i3 test window should report its floating state");
    assert!(!discovered.scratchpad);
    assert!(!discovered.managed_hidden);

    let receipt = backend
        .restrict_snapshot_window(&discovered, RestrictionStrategy::Auto)
        .await
        .expect("move the test window into i3's scratchpad");
    wait_for_scratchpad_window(&backend, &discovered.id, true).await;

    backend
        .restore_window(&receipt)
        .await
        .expect("restore the test window using its ownership receipt");
    let restored = wait_for_scratchpad_window(&backend, &discovered.id, false).await;
    assert_eq!(
        restored.workspace.as_deref(),
        Some(original_workspace.as_str())
    );
    assert_eq!(restored.floating, Some(original_floating));

    drop(test_window);
}

#[tokio::test]
async fn sway_hides_and_restores_a_disposable_xwayland_window() {
    if std::env::var_os("AW_LIMITER_SWAY_RUNTIME_TEST").is_none() {
        eprintln!("skipping Sway runtime test; use scripts/test-sway-runtime.sh to enable it");
        return;
    }

    let socket =
        std::env::var_os("SWAYSOCK").expect("SWAYSOCK must identify the active Sway session");
    let backend = I3SwayBackend::connect(socket.into(), BackendKind::Sway)
        .await
        .expect("connect to the active Sway IPC socket");
    assert!(backend.capabilities().list_windows);
    assert!(backend.capabilities().window_events);
    assert!(backend.capabilities().hide);
    assert!(backend.capabilities().restore);

    let mut events = backend
        .subscribe()
        .await
        .expect("subscribe to Sway window events");
    let test_window = TestWindow::create().expect("create a disposable XWayland window");
    let opened = wait_for_opened_test_window(&mut events, "Sway").await;
    wait_for_focused_window(&backend, &opened.id, "Sway").await;
    let discovered = backend
        .list_windows()
        .await
        .expect("take a fresh Sway tree snapshot")
        .into_iter()
        .find(|window| window.id == opened.id)
        .expect("the opened XWayland test window should exist in the current tree");
    let original_workspace = discovered
        .workspace
        .clone()
        .expect("Sway test window should belong to a workspace");
    let original_floating = discovered
        .floating
        .expect("Sway test window should report its floating state");
    assert!(!discovered.scratchpad);
    assert!(!discovered.managed_hidden);

    let receipt = backend
        .restrict_snapshot_window(&discovered, RestrictionStrategy::Auto)
        .await
        .expect("move the test window into Sway's scratchpad");
    wait_for_scratchpad_window(&backend, &discovered.id, true).await;

    backend
        .restore_window(&receipt)
        .await
        .expect("restore the test window using its ownership receipt");
    let restored = wait_for_scratchpad_window(&backend, &discovered.id, false).await;
    assert_eq!(
        restored.workspace.as_deref(),
        Some(original_workspace.as_str())
    );
    assert_eq!(restored.floating, Some(original_floating));

    drop(test_window);
    wait_for_closed_window(&mut events, &discovered.id, "Sway").await;
}

#[tokio::test]
async fn i3_daemon_starts_and_preserves_corrupt_timer_state() {
    if std::env::var_os("AW_LIMITER_I3_RUNTIME_TEST").is_none() {
        eprintln!("skipping i3 daemon recovery test; use scripts/test-i3-runtime.sh to enable it");
        return;
    }

    let i3_socket = std::env::var_os("I3SOCK").expect("I3SOCK must identify the active i3 session");
    let temp = tempdir().expect("create isolated daemon directories");
    let home = temp.path().join("home");
    let config_dir = temp.path().join("config");
    let runtime_dir = temp.path().join("runtime");
    let state_dir = temp.path().join("state");
    let timer_dir = state_dir.join("aw-limiter");
    for directory in [&home, &config_dir, &runtime_dir, &timer_dir] {
        std::fs::create_dir_all(directory).expect("create isolated daemon directory");
    }

    let timer_path = timer_dir.join("timer.json");
    let corrupt_contents = b"{ invalid timer state";
    std::fs::write(&timer_path, corrupt_contents).expect("write corrupt timer fixture");
    let control_socket = runtime_dir.join("aw-limiter/control.sock");

    let mut daemon = ProcessCommand::new(env!("CARGO_BIN_EXE_aw-limiter"));
    daemon
        .args(["daemon", "--backend", "i3"])
        .env("HOME", &home)
        .env("XDG_CONFIG_HOME", &config_dir)
        .env("XDG_RUNTIME_DIR", &runtime_dir)
        .env("XDG_STATE_HOME", &state_dir)
        .env("I3SOCK", i3_socket)
        .env_remove("SWAYSOCK")
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .kill_on_drop(true);
    let mut daemon = daemon.spawn().expect("start an isolated aw-limiter daemon");

    timeout(Duration::from_secs(10), async {
        loop {
            if let Some(status) = daemon.try_wait().expect("check daemon process") {
                panic!("daemon exited before reporting healthy status: {status}");
            }
            if control_socket.exists()
                && let Ok(Ok(reply)) = timeout(
                    Duration::from_millis(250),
                    client::send_to(&control_socket, Command::Status),
                )
                .await
                && reply.ok
                && matches!(
                    reply.data,
                    Some(ReplyData::Status {
                        backend,
                        healthy: true,
                        ..
                    }) if backend == "i3"
                )
            {
                break;
            }
            sleep(Duration::from_millis(25)).await;
        }
    })
    .await
    .expect("daemon should become healthy with corrupt timer state");

    let quarantined_path = std::fs::read_dir(&timer_dir)
        .expect("list timer state directory")
        .filter_map(std::result::Result::ok)
        .map(|entry| entry.path())
        .find(|path| {
            path.file_name()
                .is_some_and(|name| name.to_string_lossy().starts_with("timer.corrupt-"))
        })
        .expect("daemon should quarantine the invalid timer file");
    assert_eq!(
        std::fs::read(quarantined_path).expect("read preserved timer state"),
        corrupt_contents
    );

    let reply = timeout(
        Duration::from_secs(2),
        client::send_to(&control_socket, Command::Stop),
    )
    .await
    .expect("daemon should acknowledge shutdown")
    .expect("send stop command");
    assert!(matches!(reply.data, Some(ReplyData::Stopping)));
    let status = timeout(Duration::from_secs(3), daemon.wait())
        .await
        .expect("daemon should shut down after stop request")
        .expect("wait for daemon process");
    assert!(status.success(), "daemon exited unsuccessfully: {status}");
}

async fn wait_for_opened_test_window(events: &mut WindowEventStream, backend: &str) -> Window {
    timeout(Duration::from_secs(5), async {
        loop {
            match events.recv().await {
                Some(WindowEvent::Opened(window)) if is_test_window(&window) => break window,
                Some(_) => {}
                None => panic!("{backend} event subscription closed before the window opened"),
            }
        }
    })
    .await
    .unwrap_or_else(|_| panic!("{backend} did not report the mapped test window"))
}

async fn wait_for_closed_window(events: &mut WindowEventStream, id: &WindowId, backend: &str) {
    timeout(Duration::from_secs(5), async {
        loop {
            match events.recv().await {
                Some(WindowEvent::Closed(closed_id)) if &closed_id == id => break,
                Some(_) => {}
                None => panic!("{backend} event subscription closed before the window closed"),
            }
        }
    })
    .await
    .unwrap_or_else(|_| panic!("{backend} did not report the closed test window"));
}

async fn wait_for_focused_window(backend: &I3SwayBackend, id: &WindowId, name: &str) -> Window {
    timeout(Duration::from_secs(5), async {
        loop {
            if let Some(window) = backend
                .focused_window()
                .await
                .expect("query the compositor's focused window")
                && &window.id == id
            {
                return window;
            }
            sleep(Duration::from_millis(25)).await;
        }
    })
    .await
    .unwrap_or_else(|_| panic!("{name} did not focus the newly mapped test window"))
}

async fn wait_for_scratchpad_window(
    backend: &I3SwayBackend,
    id: &WindowId,
    hidden: bool,
) -> Window {
    timeout(Duration::from_secs(5), async {
        loop {
            if let Some(window) = backend
                .list_windows()
                .await
                .expect("list compositor windows while waiting for scratchpad state")
                .into_iter()
                .find(|window| &window.id == id)
                && window.managed_hidden == hidden
                && window.scratchpad == hidden
            {
                return window;
            }
            sleep(Duration::from_millis(25)).await;
        }
    })
    .await
    .unwrap_or_else(|_| panic!("compositor did not reach managed_hidden={hidden}"))
}

fn is_test_window(window: &Window) -> bool {
    window.instance.as_deref() == Some(TEST_INSTANCE) && window.class.as_deref() == Some(TEST_CLASS)
}

async fn wait_for_minimized(backend: &X11Backend, id: &WindowId, expected: bool) {
    timeout(Duration::from_secs(5), async {
        loop {
            if backend
                .list_windows()
                .await
                .expect("list X11 windows while waiting for window manager state")
                .into_iter()
                .find(|window| &window.id == id)
                .is_some_and(|window| window.minimized == Some(expected))
            {
                return;
            }
            sleep(Duration::from_millis(25)).await;
        }
    })
    .await
    .unwrap_or_else(|_| panic!("window manager did not set minimized={expected}"));
}
