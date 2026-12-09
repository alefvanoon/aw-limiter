use std::{sync::Arc, time::Duration};

use tokio::{sync::mpsc, time::sleep};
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

pub(super) async fn connect() -> Result<Arc<dyn DesktopBackend>> {
    let (_, backend) = detect_backend(DetectionOptions::current(BackendKind::Auto)).await?;
    Ok(Arc::from(backend))
}

async fn reconnect() -> Result<(DesktopEvent, WindowEventStream)> {
    let backend = connect().await?;
    // Subscribe before listing so changes during the snapshot are queued.
    let stream = backend.subscribe().await?;
    let windows = backend.list_windows().await?;
    Ok((DesktopEvent::Reconnected { backend, windows }, stream))
}

pub(super) async fn supervise(mut stream: WindowEventStream, events: mpsc::Sender<DesktopEvent>) {
    loop {
        while let Some(event) = stream.recv().await {
            if matches!(event, WindowEvent::BackendDisconnected) {
                break;
            }
            if events.send(DesktopEvent::Window(event)).await.is_err() {
                return;
            }
        }
        if events
            .send(DesktopEvent::Window(WindowEvent::BackendDisconnected))
            .await
            .is_err()
        {
            return;
        }

        let mut backoff = 1;
        loop {
            sleep(Duration::from_secs(backoff)).await;
            match reconnect().await {
                Ok((session, next_stream)) => {
                    if events.send(session).await.is_err() {
                        return;
                    }
                    stream = next_stream;
                    break;
                }
                Err(error) => warn!(%error, "desktop backend reconnect failed"),
            }
            backoff = (backoff * 2).min(30);
        }
    }
}
