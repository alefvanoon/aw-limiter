use std::{error::Error, process, time::Duration};

use aw_limiter::desktop::{
    backend::{DesktopBackend, RestrictionStrategy},
    backends::x11::X11Backend,
    model::{Window, WindowEvent, WindowId},
};
use aw_limiter::error::Error as BackendError;
use tokio::time::{sleep, timeout};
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
    let discovered = timeout(Duration::from_secs(5), async {
        loop {
            match events.recv().await {
                Some(WindowEvent::Opened(window)) if is_test_window(&window) => break window,
                Some(_) => {}
                None => panic!("X11 event subscription closed before the window opened"),
            }
        }
    })
    .await
    .expect("Openbox should report the mapped test window");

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
