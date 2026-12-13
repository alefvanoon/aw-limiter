use crate::timer::TimerMode;
use std::{
    io,
    process::{ExitStatus, Stdio},
    time::Duration,
};
use tokio::{
    process::{Child, Command as ProcessCommand},
    time::timeout,
};
use tracing::warn;

const NOTIFICATION_TIMEOUT: Duration = Duration::from_secs(3);

pub(super) fn notify_completion(mode: TimerMode) {
    let message = match mode {
        TimerMode::Focus => "Your focus session is complete. Time for a break.",
        TimerMode::ShortBreak | TimerMode::LongBreak => "Your break is complete. Ready to focus?",
    };
    spawn_notification(message, "desktop timer notification");
}

pub(super) fn notify_focus_mode_completion() {
    spawn_notification(
        "Focus Mode ended. Your selected apps are available again.",
        "Focus Mode notification",
    );
}

fn spawn_notification(message: &'static str, description: &'static str) {
    tokio::spawn(async move {
        let mut command = ProcessCommand::new("notify-send");
        command
            .args(["--app-name=aw-limiter", "aw-limiter", message])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .kill_on_drop(true);

        let mut child = match command.spawn() {
            Ok(child) => child,
            Err(error) => {
                warn!(%error, notification = description, "could not send desktop notification");
                return;
            }
        };
        match wait_for_notification(&mut child, NOTIFICATION_TIMEOUT).await {
            Ok(status) if status.success() => {}
            Ok(status) => warn!(%status, notification = description, "desktop notification failed"),
            Err(error) => warn!(%error, notification = description, "desktop notification failed"),
        }
    });
}

async fn wait_for_notification(child: &mut Child, wait_limit: Duration) -> io::Result<ExitStatus> {
    match timeout(wait_limit, child.wait()).await {
        Ok(result) => result,
        Err(_) => {
            // `kill_on_drop` also covers task cancellation during shutdown. Kill and reap here
            // when the timeout itself fires so a hung notification helper cannot linger.
            if let Err(error) = child.start_kill()
                && error.kind() != io::ErrorKind::InvalidInput
            {
                warn!(%error, "could not stop timed-out notification process");
            }
            if let Err(error) = child.wait().await {
                warn!(%error, "could not reap timed-out notification process");
            }
            Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "notification process exceeded its time limit",
            ))
        }
    }
}

#[cfg(test)]
mod notification_tests {
    use super::*;

    #[tokio::test]
    async fn hung_notification_helper_is_killed_and_reaped() {
        let mut child = ProcessCommand::new("sleep")
            .arg("30")
            .kill_on_drop(true)
            .spawn()
            .expect("Linux test environment provides sleep");

        let result = wait_for_notification(&mut child, Duration::from_millis(20)).await;

        assert_eq!(result.unwrap_err().kind(), io::ErrorKind::TimedOut);
        assert!(child.try_wait().unwrap().is_some());
    }
}
