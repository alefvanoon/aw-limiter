use std::{future::Future, sync::Arc, time::Duration};

use tokio::{
    sync::mpsc,
    time::{Instant, sleep},
};
use tracing::warn;

use crate::{
    desktop::{
        backend::{DesktopBackend, WindowEventStream},
        detection::{BackendKind, DetectionOptions, detect_backend},
        model::{Window, WindowEvent},
    },
    error::Result,
};

pub(super) enum DesktopEvent {
    Window(WindowEvent),
    Reconnected {
        backend: Arc<dyn DesktopBackend>,
        windows: Vec<Window>,
    },
}

pub(super) struct DesktopSession {
    pub backend: Arc<dyn DesktopBackend>,
    pub events: WindowEventStream,
    pub windows: Vec<Window>,
}

pub(super) async fn connect(requested_backend: BackendKind) -> Result<Arc<dyn DesktopBackend>> {
    let (_, backend) = detect_backend(DetectionOptions::current(requested_backend)).await?;
    Ok(Arc::from(backend))
}

pub(super) async fn initialize(
    requested_backend: BackendKind,
    restore_orphaned_restrictions: bool,
) -> Result<DesktopSession> {
    retry_until_ready(
        || async {
            let backend = connect(requested_backend).await?;
            backend.health_check().await?;
            if restore_orphaned_restrictions {
                let recovered = backend.recover_orphaned_restrictions().await?;
                if recovered > 0 {
                    tracing::info!(recovered, "restored restrictions left by a previous daemon");
                }
            }
            // Subscribe before listing so window changes during the snapshot are queued.
            let events = backend.subscribe().await?;
            let windows = backend.list_windows().await?;
            Ok(DesktopSession {
                backend,
                events,
                windows,
            })
        },
        Duration::from_secs(1),
        Duration::from_secs(30),
    )
    .await
}

async fn retry_until_ready<T, F, Fut>(
    mut operation: F,
    initial_delay: Duration,
    max_delay: Duration,
) -> Result<T>
where
    F: FnMut() -> Fut,
    Fut: Future<Output = Result<T>>,
{
    let mut delay = initial_delay.min(max_delay);
    loop {
        match operation().await {
            Ok(value) => return Ok(value),
            Err(error) if !is_retryable_initialization_error(&error) => return Err(error),
            Err(error) => {
                warn!(%error, retry_after_ms = delay.as_millis(), "desktop backend initialization failed; retrying");
                sleep(delay).await;
                delay = delay.saturating_mul(2).min(max_delay);
            }
        }
    }
}

fn is_retryable_initialization_error(error: &crate::error::Error) -> bool {
    use crate::error::Error;

    matches!(
        error,
        Error::BackendUnavailable(_)
            | Error::MissingGnomeExtension
            | Error::MissingKWinScript
            | Error::Backend(_)
            | Error::Io(_)
    )
}

async fn reconnect(requested_backend: BackendKind) -> Result<(DesktopEvent, WindowEventStream)> {
    let backend = connect(requested_backend).await?;
    // Subscribe before listing so changes during the snapshot are queued.
    let stream = backend.subscribe().await?;
    let windows = backend.list_windows().await?;
    Ok((DesktopEvent::Reconnected { backend, windows }, stream))
}

pub(super) async fn supervise(
    mut stream: WindowEventStream,
    events: mpsc::Sender<DesktopEvent>,
    requested_backend: BackendKind,
) {
    const STABLE_CONNECTION: Duration = Duration::from_secs(60);

    let mut backoff = ReconnectBackoff::default();
    let mut connected_at = Instant::now();
    loop {
        while let Some(event) = stream.recv().await {
            if matches!(event, WindowEvent::BackendDisconnected) {
                break;
            }
            if events.send(DesktopEvent::Window(event)).await.is_err() {
                return;
            }
        }
        backoff.on_disconnect(connected_at.elapsed() >= STABLE_CONNECTION);
        if events
            .send(DesktopEvent::Window(WindowEvent::BackendDisconnected))
            .await
            .is_err()
        {
            return;
        }

        loop {
            sleep(backoff.delay()).await;
            match reconnect(requested_backend).await {
                Ok((session, next_stream)) => {
                    if events.send(session).await.is_err() {
                        return;
                    }
                    stream = next_stream;
                    connected_at = Instant::now();
                    backoff.on_connected();
                    break;
                }
                Err(error) => {
                    warn!(%error, "desktop backend reconnect failed");
                    backoff.on_failure();
                }
            }
        }
    }
}

#[derive(Debug)]
struct ReconnectBackoff {
    seconds: u64,
    reconnected: bool,
}

impl Default for ReconnectBackoff {
    fn default() -> Self {
        Self {
            seconds: 1,
            reconnected: false,
        }
    }
}

impl ReconnectBackoff {
    fn delay(&self) -> Duration {
        Duration::from_secs(self.seconds)
    }

    fn on_disconnect(&mut self, stable_connection: bool) {
        if stable_connection {
            self.seconds = 1;
            self.reconnected = false;
        } else if self.reconnected {
            self.on_failure();
        }
    }

    fn on_connected(&mut self) {
        self.reconnected = true;
    }

    fn on_failure(&mut self) {
        self.seconds = (self.seconds * 2).min(30);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    use crate::error::Error;

    #[tokio::test]
    async fn startup_retries_unavailable_ipc_until_the_backend_recovers() {
        let attempts = Arc::new(AtomicUsize::new(0));
        let result = retry_until_ready(
            || {
                let attempt = attempts.fetch_add(1, Ordering::SeqCst);
                async move {
                    if attempt == 0 {
                        Err(Error::BackendUnavailable(
                            "compositor IPC is not ready yet".into(),
                        ))
                    } else {
                        Ok("connected")
                    }
                }
            },
            Duration::ZERO,
            Duration::ZERO,
        )
        .await
        .unwrap();

        assert_eq!(result, "connected");
        assert_eq!(attempts.load(Ordering::SeqCst), 2);
    }

    #[tokio::test]
    async fn startup_does_not_retry_permanent_environment_errors() {
        let attempts = Arc::new(AtomicUsize::new(0));
        let result = retry_until_ready(
            || {
                attempts.fetch_add(1, Ordering::SeqCst);
                async { Err::<(), _>(Error::UnsupportedDesktop("unsupported session".into())) }
            },
            Duration::ZERO,
            Duration::ZERO,
        )
        .await;

        assert!(matches!(result, Err(Error::UnsupportedDesktop(_))));
        assert_eq!(attempts.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn short_reconnect_flaps_increase_delay_and_stable_connections_reset_it() {
        let mut backoff = ReconnectBackoff::default();
        backoff.on_disconnect(false);
        assert_eq!(backoff.delay(), Duration::from_secs(1));

        backoff.on_connected();
        backoff.on_disconnect(false);
        assert_eq!(backoff.delay(), Duration::from_secs(2));
        backoff.on_connected();
        backoff.on_disconnect(false);
        assert_eq!(backoff.delay(), Duration::from_secs(4));

        backoff.on_failure();
        assert_eq!(backoff.delay(), Duration::from_secs(8));
        backoff.on_failure();
        assert_eq!(backoff.delay(), Duration::from_secs(16));
        backoff.on_failure();
        assert_eq!(backoff.delay(), Duration::from_secs(30));
        backoff.on_failure();
        assert_eq!(backoff.delay(), Duration::from_secs(30));

        backoff.on_disconnect(true);
        assert_eq!(backoff.delay(), Duration::from_secs(1));
    }
}
