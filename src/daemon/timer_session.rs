use super::{
    Daemon,
    notifications::{notify_completion, notify_focus_mode_completion},
};
use crate::{
    error::{Error, Result},
    timer::{TimerCommand, TimerView},
};
use jiff::Timestamp;
use std::time::Duration;
use tokio::time::Instant;
use tracing::warn;

impl Daemon {
    pub(super) fn timer_wait(&self) -> Option<Duration> {
        let retry = self
            .expiry_retry
            .map(|at| at.saturating_duration_since(Instant::now()));
        let tick = self.timer.next_deadline_ms().map(|deadline| {
            // Recheck the wall clock after suspend/resume and clock adjustments.
            let ms = (deadline - Timestamp::now().as_millisecond()).clamp(0, 1000);
            Duration::from_millis(ms as u64)
        });
        retry.into_iter().chain(tick).min()
    }

    pub(super) fn persist_expiry(&mut self) {
        match self.timer.save(&self.timer_path) {
            Ok(()) => self.expiry_retry = None,
            Err(error) => {
                self.expiry_retry = Some(Instant::now() + Duration::from_secs(5));
                warn!(%error, "could not save timer completion");
            }
        }
    }

    pub(super) async fn settle_timer(&mut self) {
        let now = Timestamp::now().as_millisecond();
        let was_focusing = self.timer.enforcing_focus();
        let completed = self.timer.expire(now);
        let focus_mode_completed = self.timer.expire_focus_mode(now).is_some();
        if completed.is_some() || focus_mode_completed {
            self.persist_expiry();
            if was_focusing != self.timer.enforcing_focus()
                && let Err(error) = self.sync_focus().await
            {
                warn!(%error, "could not fully release completed Focus countdown");
            }
            if was_focusing != self.timer.enforcing_focus() {
                self.publish_site_rules();
            }
            self.publish_status();
            if let Some(mode) = completed {
                notify_completion(mode);
            }
            if focus_mode_completed {
                notify_focus_mode_completion();
            }
        }
    }

    pub(super) async fn timer_request(
        &mut self,
        command: Option<TimerCommand>,
    ) -> Result<TimerView> {
        self.settle_timer().await;
        let now = Timestamp::now().as_millisecond();
        if let Some(command) = command {
            let mut next = self.timer.clone();
            next.apply(command, now)?;
            let focus_changed = self.timer.enforcing_focus() != next.enforcing_focus();
            if !self.timer.focus_mode_running() && next.focus_mode_running() {
                if self.policy.focus_apps.is_empty() && self.policy.focus_sites.is_empty() {
                    return Err(Error::Config(
                        "Focus Mode has no applications or websites selected".into(),
                    ));
                }
                if !self.policy.focus_apps.is_empty() {
                    self.controller.check_focus_capabilities()?;
                }
            }
            if focus_changed && next.enforcing_focus() && !self.policy.focus_apps.is_empty() {
                self.controller.check_focus_capabilities()?;
            }
            // A close request cannot be reversed. Commit the timer before applying it.
            next.save(&self.timer_path)?;
            self.timer = next;
            self.expiry_retry = None;
            if focus_changed {
                if let Err(error) = self.sync_focus().await {
                    warn!(%error, "timer updated but Focus could not be fully applied");
                }
                self.publish_status();
                self.publish_site_rules();
            }
        }
        Ok(self.timer.view(now))
    }
}
