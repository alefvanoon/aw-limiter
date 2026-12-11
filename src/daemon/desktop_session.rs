use std::{sync::Arc, time::Duration};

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

pub(super) async fn connect(requested_backend: BackendKind) -> Result<Arc<dyn DesktopBackend>> {
    let (_, backend) = detect_backend(DetectionOptions::current(requested_backend)).await?;
    Ok(Arc::from(backend))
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
