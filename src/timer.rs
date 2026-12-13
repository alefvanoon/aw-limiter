use std::{
    collections::BTreeMap,
    ffi::OsStr,
    fs,
    io::Read,
    path::{Path, PathBuf},
};

use jiff::{Span, Timestamp, civil::Date, tz::TimeZone};
use serde::{Deserialize, Serialize};

use crate::{
    dashboard::save_json_atomic,
    error::{Error, Result},
};

const MINUTE_MS: i64 = 60_000;
const MAX_TIMER_STATE_BYTES: usize = 4 * 1024 * 1024;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TimerMode {
    #[default]
    Focus,
    ShortBreak,
    LongBreak,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TimerPhase {
    Idle,
    Running,
    Paused,
    Completed,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FocusModeKind {
    #[default]
    Timer,
    Countdown,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TimerScreen {
    #[default]
    Pomodoro,
    FocusMode,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Durations {
    pub focus: u16,
    pub short_break: u16,
    pub long_break: u16,
    #[serde(default = "default_focus_mode_minutes")]
    pub focus_mode: u16,
}

fn default_focus_mode_minutes() -> u16 {
    60
}

impl Default for Durations {
    fn default() -> Self {
        Self {
            focus: 25,
            short_break: 5,
            long_break: 15,
            focus_mode: 60,
        }
    }
}

impl Durations {
    fn validate(self) -> Result<()> {
        if [self.focus, self.short_break, self.long_break]
            .into_iter()
            .all(|n| (1..=180).contains(&n))
            && (1..=720).contains(&self.focus_mode)
        {
            Ok(())
        } else {
            Err(Error::Config(
                "Pomodoro durations must be 1–180 minutes and Focus Mode 1–720 minutes".into(),
            ))
        }
    }

    fn milliseconds(self, mode: TimerMode) -> i64 {
        let minutes = match mode {
            TimerMode::Focus => self.focus,
            TimerMode::ShortBreak => self.short_break,
            TimerMode::LongBreak => self.long_break,
        };
        i64::from(minutes) * MINUTE_MS
    }
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
pub enum TimerCommand {
    SelectView {
        view: TimerScreen,
    },
    Select {
        mode: TimerMode,
    },
    Start {
        mode: TimerMode,
    },
    Pause,
    Resume,
    Reset,
    ResetFocusMode,
    End,
    SelectFocusMode {
        mode: FocusModeKind,
    },
    StartFocusMode,
    PauseFocusMode,
    ResumeFocusMode,
    EndFocusMode,
    Configure {
        focus: u16,
        short_break: u16,
        long_break: u16,
        #[serde(default = "default_focus_mode_minutes")]
        focus_mode: u16,
    },
}

#[derive(Clone, Debug, Serialize)]
pub struct DayView {
    pub date: String,
    pub focus_seconds: i64,
    pub completed: u32,
}

#[derive(Clone, Debug, Serialize)]
pub struct TimerView {
    pub sampled_at_ms: i64,
    pub selected_view: TimerScreen,
    pub mode: TimerMode,
    pub phase: TimerPhase,
    pub deadline_ms: Option<i64>,
    pub remaining_ms: i64,
    pub duration_ms: i64,
    pub durations: Durations,
    pub focus_mode: FocusModeView,
    pub week: Vec<DayView>,
    pub today: DayView,
}

#[derive(Clone, Copy, Debug, Serialize)]
pub struct FocusModeView {
    pub mode: FocusModeKind,
    pub phase: TimerPhase,
    pub deadline_ms: Option<i64>,
    pub remaining_ms: i64,
    pub elapsed_ms: i64,
    pub duration_ms: i64,
}

#[derive(Clone, Copy, Serialize, Deserialize)]
struct FocusModeState {
    #[serde(default)]
    mode: FocusModeKind,
    interval: Interval,
    session_ms: i64,
    #[serde(default)]
    timer_elapsed_ms: i64,
}

impl Default for FocusModeState {
    fn default() -> Self {
        Self {
            mode: FocusModeKind::Timer,
            interval: Interval::Idle,
            session_ms: 0,
            timer_elapsed_ms: 0,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize)]
enum Interval {
    #[default]
    Idle,
    Running {
        started_ms: i64,
        deadline_ms: i64,
    },
    Paused {
        remaining_ms: i64,
    },
    Completed,
}

fn interval_is_active(interval: Interval) -> bool {
    matches!(interval, Interval::Running { .. } | Interval::Paused { .. })
}

#[derive(Clone, Copy, Default, Serialize, Deserialize)]
struct DayTotal {
    focus_ms: i64,
    completed: u32,
}

#[derive(Clone, Default, Serialize, Deserialize)]
pub(crate) struct Timer {
    #[serde(default)]
    selected_view: TimerScreen,
    durations: Durations,
    mode: TimerMode,
    interval: Interval,
    // Keep the selected session's original length when settings change during it.
    session_ms: i64,
    days: BTreeMap<String, DayTotal>,
    #[serde(default)]
    focus_mode: FocusModeState,
}

impl Timer {
    pub(crate) fn path() -> Result<PathBuf> {
        let xdg_state_home = std::env::var_os("XDG_STATE_HOME");
        let home = std::env::var_os("HOME");
        Ok(
            resolve_state_directory(xdg_state_home.as_deref(), home.as_deref())?
                .join("aw-limiter/timer.json"),
        )
    }

    pub(crate) fn load(path: &Path) -> Result<Self> {
        let file = match fs::File::open(path) {
            Ok(file) => file,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                return Ok(Self::default());
            }
            Err(error) => return Err(error.into()),
        };
        let mut contents = Vec::new();
        file.take(MAX_TIMER_STATE_BYTES as u64 + 1)
            .read_to_end(&mut contents)?;
        if contents.len() > MAX_TIMER_STATE_BYTES {
            return Err(Error::Config(
                "persisted timer state exceeds the 4 MiB size limit".into(),
            ));
        }
        let timer: Self = serde_json::from_slice(&contents)?;
        timer.durations.validate()?;
        let daily_totals_valid = timer.days.iter().all(|(date, total)| {
            date.parse::<Date>()
                .is_ok_and(|parsed| parsed.to_string() == *date)
                && total.focus_ms >= 0
        });
        if !daily_totals_valid {
            return Err(Error::Config("invalid persisted daily timer totals".into()));
        }
        let session_valid = (MINUTE_MS..=180 * MINUTE_MS).contains(&timer.session_ms);
        let valid = match timer.interval {
            Interval::Idle => true,
            Interval::Paused { remaining_ms } => {
                session_valid && (1..=timer.session_ms).contains(&remaining_ms)
            }
            Interval::Running {
                started_ms,
                deadline_ms,
            } => {
                session_valid
                    && Timestamp::from_millisecond(started_ms).is_ok()
                    && Timestamp::from_millisecond(deadline_ms).is_ok()
                    && deadline_ms
                        .checked_sub(started_ms)
                        .is_some_and(|span| (1..=timer.session_ms).contains(&span))
            }
            Interval::Completed => session_valid,
        };
        let countdown_valid = (MINUTE_MS..=720 * MINUTE_MS).contains(&timer.focus_mode.session_ms);
        let stopwatch_elapsed_valid =
            (0..=100 * 365 * 24 * 60 * MINUTE_MS).contains(&timer.focus_mode.timer_elapsed_ms);
        let focus_valid = match (timer.focus_mode.mode, timer.focus_mode.interval) {
            (FocusModeKind::Countdown, Interval::Idle) => {
                (timer.focus_mode.session_ms == 0 || countdown_valid)
                    && timer.focus_mode.timer_elapsed_ms == 0
            }
            (FocusModeKind::Countdown, Interval::Paused { remaining_ms }) => {
                countdown_valid
                    && (1..=timer.focus_mode.session_ms).contains(&remaining_ms)
                    && timer.focus_mode.timer_elapsed_ms.checked_add(remaining_ms)
                        == Some(timer.focus_mode.session_ms)
            }
            (
                FocusModeKind::Countdown,
                Interval::Running {
                    started_ms,
                    deadline_ms,
                },
            ) => {
                countdown_valid
                    && Timestamp::from_millisecond(started_ms).is_ok()
                    && Timestamp::from_millisecond(deadline_ms).is_ok()
                    && deadline_ms.checked_sub(started_ms).is_some_and(|span| {
                        (1..=timer.focus_mode.session_ms).contains(&span)
                            && timer.focus_mode.timer_elapsed_ms.checked_add(span)
                                == Some(timer.focus_mode.session_ms)
                    })
            }
            (FocusModeKind::Countdown, Interval::Completed) => {
                countdown_valid
                    && (0..=timer.focus_mode.session_ms)
                        .contains(&timer.focus_mode.timer_elapsed_ms)
            }
            (FocusModeKind::Timer, Interval::Idle) => {
                stopwatch_elapsed_valid
                    && timer.focus_mode.session_ms == 0
                    && timer.focus_mode.timer_elapsed_ms == 0
            }
            (FocusModeKind::Timer, Interval::Paused { remaining_ms }) => {
                stopwatch_elapsed_valid
                    && (0..=100 * 365 * 24 * 60 * MINUTE_MS).contains(&remaining_ms)
                    && remaining_ms == timer.focus_mode.timer_elapsed_ms
            }
            (
                FocusModeKind::Timer,
                Interval::Running {
                    started_ms,
                    deadline_ms,
                },
            ) => {
                stopwatch_elapsed_valid
                    && timer.focus_mode.session_ms == 0
                    && Timestamp::from_millisecond(started_ms).is_ok()
                    && Timestamp::from_millisecond(deadline_ms).is_ok()
                    && deadline_ms == started_ms
            }
            (FocusModeKind::Timer, Interval::Completed) => {
                stopwatch_elapsed_valid && timer.focus_mode.session_ms == 0
            }
        };
        if !valid || !focus_valid {
            return Err(Error::Config("invalid persisted timer interval".into()));
        }
        Ok(timer)
    }

    pub(crate) fn load_for_daemon(path: &Path) -> Result<(Self, Option<PathBuf>)> {
        match Self::load(path) {
            Ok(timer) => Ok((timer, None)),
            Err(Error::Json(_)) | Err(Error::Config(_)) => {
                let file_stem = path.file_stem().and_then(OsStr::to_str).unwrap_or("timer");
                let quarantined_path = path
                    .with_file_name(format!("{file_stem}.corrupt-{}.json", uuid::Uuid::new_v4()));
                fs::rename(path, &quarantined_path)?;
                Ok((Self::default(), Some(quarantined_path)))
            }
            Err(error) => Err(error),
        }
    }

    pub(crate) fn save(&self, path: &Path) -> Result<()> {
        save_json_atomic(path, self)
    }

    pub(crate) fn deadline_ms(&self) -> Option<i64> {
        match self.interval {
            Interval::Running { deadline_ms, .. } => Some(deadline_ms),
            _ => None,
        }
    }

    pub(crate) fn next_deadline_ms(&self) -> Option<i64> {
        [self.deadline_ms(), self.focus_mode_deadline_ms()]
            .into_iter()
            .flatten()
            .min()
    }

    pub(crate) fn focus_mode_deadline_ms(&self) -> Option<i64> {
        if self.focus_mode.mode != FocusModeKind::Countdown {
            return None;
        }
        match self.focus_mode.interval {
            Interval::Running { deadline_ms, .. } => Some(deadline_ms),
            _ => None,
        }
    }

    /// Returns whether a timed focus session should currently enforce its
    /// application restrictions. A paused session remains active for timer
    /// lifecycle purposes, but does not keep restrictions enabled.
    pub(crate) fn enforcing_focus(&self) -> bool {
        (self.mode == TimerMode::Focus && matches!(self.interval, Interval::Running { .. }))
            || matches!(self.focus_mode.interval, Interval::Running { .. })
    }

    fn remaining(&self, now: i64) -> i64 {
        remaining(self.interval, self.durations.milliseconds(self.mode), now)
    }

    fn record_elapsed(&mut self, now: i64) {
        let Interval::Running {
            started_ms,
            deadline_ms,
        } = self.interval
        else {
            return;
        };
        if self.mode == TimerMode::Focus {
            add_elapsed(&mut self.days, started_ms, now.min(deadline_ms));
        }
    }

    pub(crate) fn expire(&mut self, now: i64) -> Option<TimerMode> {
        let deadline = self.deadline_ms()?;
        if now < deadline {
            return None;
        }
        self.record_elapsed(deadline);
        if self.mode == TimerMode::Focus {
            let day = self
                .days
                .entry(local_date(deadline).to_string())
                .or_default();
            day.completed = day.completed.saturating_add(1);
        }
        self.interval = Interval::Completed;
        Some(self.mode)
    }

    pub(crate) fn expire_focus_mode(&mut self, now: i64) -> Option<()> {
        let deadline = self.focus_mode_deadline_ms()?;
        if now < deadline {
            return None;
        }
        let elapsed = self.focus_mode_elapsed(deadline);
        self.record_focus_mode_elapsed(deadline);
        self.focus_mode.interval = Interval::Completed;
        self.focus_mode.timer_elapsed_ms = elapsed;
        let day = self
            .days
            .entry(local_date(deadline).to_string())
            .or_default();
        day.completed = day.completed.saturating_add(1);
        Some(())
    }

    pub(crate) fn focus_mode_running(&self) -> bool {
        matches!(self.focus_mode.interval, Interval::Running { .. })
    }

    pub(crate) fn apply(&mut self, command: TimerCommand, now: i64) -> Result<()> {
        self.validate_command(&command)?;
        match command {
            TimerCommand::SelectView { view } => {
                self.selected_view = view;
                Ok(())
            }
            TimerCommand::SelectFocusMode { .. }
            | TimerCommand::StartFocusMode
            | TimerCommand::PauseFocusMode
            | TimerCommand::ResumeFocusMode
            | TimerCommand::EndFocusMode
            | TimerCommand::ResetFocusMode => self.apply_focus_mode_command(command, now),
            _ => self.apply_pomodoro_command(command, now),
        }
    }

    fn validate_command(&self, command: &TimerCommand) -> Result<()> {
        let active = interval_is_active(self.interval);
        let focus_mode_active = interval_is_active(self.focus_mode.interval);
        match command {
            TimerCommand::Start {
                mode: TimerMode::Focus,
            } if focus_mode_active => Err(Error::Config(
                "end Focus Mode before starting a Pomodoro session".into(),
            )),
            TimerCommand::StartFocusMode if focus_mode_active => Err(Error::Config(
                "Focus Mode is already active; resume it if paused or end it before starting again"
                    .into(),
            )),
            TimerCommand::StartFocusMode if active && self.mode == TimerMode::Focus => Err(
                Error::Config("end the Pomodoro session before starting Focus Mode".into()),
            ),
            TimerCommand::SelectFocusMode { .. } if focus_mode_active => Err(Error::Config(
                "pause and end Focus Mode before changing its timer mode".into(),
            )),
            TimerCommand::Select { .. } | TimerCommand::Start { .. } if active => {
                Err(Error::Config(
                    "end the current session before starting or selecting another".into(),
                ))
            }
            _ => Ok(()),
        }
    }

    fn apply_pomodoro_command(&mut self, command: TimerCommand, now: i64) -> Result<()> {
        match command {
            TimerCommand::Select { mode } => {
                self.mode = mode;
                self.interval = Interval::Idle;
            }
            TimerCommand::Start { mode } => {
                self.mode = mode;
                self.session_ms = self.durations.milliseconds(mode);
                self.interval = Interval::Running {
                    started_ms: now,
                    deadline_ms: now + self.session_ms,
                };
            }
            TimerCommand::Pause if self.deadline_ms().is_some() => {
                self.record_elapsed(now);
                self.interval = Interval::Paused {
                    remaining_ms: self.remaining(now),
                };
            }
            TimerCommand::Resume if matches!(self.interval, Interval::Paused { .. }) => {
                self.interval = Interval::Running {
                    started_ms: now,
                    deadline_ms: now + self.remaining(now),
                };
            }
            TimerCommand::Reset | TimerCommand::End => {
                self.record_elapsed(now);
                self.interval = Interval::Idle;
            }
            TimerCommand::ResetFocusMode => {
                self.record_focus_mode_elapsed(now);
                self.focus_mode.interval = Interval::Idle;
                self.focus_mode.session_ms = 0;
                self.focus_mode.timer_elapsed_ms = 0;
            }
            TimerCommand::Configure {
                focus,
                short_break,
                long_break,
                focus_mode,
            } => {
                let durations = Durations {
                    focus,
                    short_break,
                    long_break,
                    focus_mode,
                };
                durations.validate()?;
                self.durations = durations;
            }
            TimerCommand::Pause => {
                return Err(Error::Config("only a running timer can be paused".into()));
            }
            TimerCommand::Resume => {
                return Err(Error::Config("only a paused timer can be resumed".into()));
            }
            _ => return Err(Error::Config("invalid Pomodoro timer command".into())),
        }
        Ok(())
    }

    fn apply_focus_mode_command(&mut self, command: TimerCommand, now: i64) -> Result<()> {
        match command {
            TimerCommand::SelectFocusMode { mode } => {
                self.focus_mode.mode = mode;
                self.focus_mode.interval = Interval::Idle;
                self.focus_mode.session_ms = 0;
                self.focus_mode.timer_elapsed_ms = 0;
            }
            TimerCommand::ResetFocusMode => {
                self.record_focus_mode_elapsed(now);
                self.focus_mode.interval = Interval::Idle;
                self.focus_mode.session_ms = 0;
                self.focus_mode.timer_elapsed_ms = 0;
            }
            TimerCommand::StartFocusMode => {
                self.focus_mode.timer_elapsed_ms = 0;
                self.focus_mode.session_ms = if self.focus_mode.mode == FocusModeKind::Countdown {
                    i64::from(self.durations.focus_mode) * MINUTE_MS
                } else {
                    0
                };
                self.focus_mode.interval = Interval::Running {
                    started_ms: now,
                    deadline_ms: now + self.focus_mode.session_ms,
                };
            }
            TimerCommand::PauseFocusMode
                if matches!(self.focus_mode.interval, Interval::Running { .. }) =>
            {
                let elapsed = self.focus_mode_elapsed(now);
                let remaining_ms = if self.focus_mode.mode == FocusModeKind::Countdown {
                    self.focus_mode_remaining(now)
                } else {
                    elapsed
                };
                self.record_focus_mode_elapsed(now);
                self.focus_mode.interval = Interval::Paused { remaining_ms };
                self.focus_mode.timer_elapsed_ms = elapsed;
            }
            TimerCommand::ResumeFocusMode
                if matches!(self.focus_mode.interval, Interval::Paused { .. }) =>
            {
                let remaining_ms = match self.focus_mode.interval {
                    Interval::Paused { remaining_ms } => remaining_ms,
                    _ => {
                        return Err(Error::Config(
                            "only a paused Focus Mode can be resumed".into(),
                        ));
                    }
                };
                if self.focus_mode.mode == FocusModeKind::Countdown {
                    self.focus_mode.interval = Interval::Running {
                        started_ms: now,
                        deadline_ms: now + remaining_ms,
                    };
                } else {
                    self.focus_mode.interval = Interval::Running {
                        started_ms: now,
                        deadline_ms: now,
                    };
                }
            }
            TimerCommand::EndFocusMode => match self.focus_mode.interval {
                Interval::Running { .. } => {
                    self.focus_mode.timer_elapsed_ms = self.focus_mode_elapsed(now);
                    self.record_focus_mode_elapsed(now);
                    self.focus_mode.interval = Interval::Completed;
                }
                Interval::Paused { remaining_ms } => {
                    self.focus_mode.timer_elapsed_ms =
                        if self.focus_mode.mode == FocusModeKind::Countdown {
                            self.focus_mode.session_ms - remaining_ms
                        } else {
                            remaining_ms
                        };
                    self.focus_mode.interval = Interval::Completed;
                }
                Interval::Idle | Interval::Completed => {
                    self.focus_mode.interval = Interval::Idle;
                    self.focus_mode.timer_elapsed_ms = 0;
                }
            },
            TimerCommand::PauseFocusMode => {
                return Err(Error::Config(
                    "only a running Focus Mode can be paused".into(),
                ));
            }
            TimerCommand::ResumeFocusMode => {
                return Err(Error::Config(
                    "only a paused Focus Mode can be resumed".into(),
                ));
            }
            _ => return Err(Error::Config("invalid Focus Mode timer command".into())),
        }
        Ok(())
    }

    pub(crate) fn view(&self, now: i64) -> TimerView {
        let mut live_days = BTreeMap::new();
        if let Interval::Running {
            started_ms,
            deadline_ms,
        } = self.interval
            && self.mode == TimerMode::Focus
        {
            add_elapsed(&mut live_days, started_ms, now.min(deadline_ms));
        }
        if let Interval::Running {
            started_ms,
            deadline_ms,
        } = self.focus_mode.interval
        {
            let end = if self.focus_mode.mode == FocusModeKind::Countdown {
                now.min(deadline_ms)
            } else {
                now
            };
            add_elapsed(&mut live_days, started_ms, end);
        }
        let today = local_date(now);
        let week: Vec<_> = (0..7)
            .rev()
            .map(|ago| {
                let date = (today - Span::new().days(i64::from(ago))).to_string();
                let stored = self.days.get(&date).copied().unwrap_or_default();
                let live = live_days.get(&date).copied().unwrap_or_default();
                DayView {
                    date,
                    focus_seconds: stored.focus_ms.saturating_add(live.focus_ms) / 1000,
                    completed: stored.completed,
                }
            })
            .collect();
        TimerView {
            sampled_at_ms: now,
            selected_view: self.selected_view,
            mode: self.mode,
            phase: match self.interval {
                Interval::Idle => TimerPhase::Idle,
                Interval::Running { .. } => TimerPhase::Running,
                Interval::Paused { .. } => TimerPhase::Paused,
                Interval::Completed => TimerPhase::Completed,
            },
            deadline_ms: self.deadline_ms(),
            remaining_ms: self.remaining(now),
            duration_ms: if matches!(self.interval, Interval::Idle) {
                self.durations.milliseconds(self.mode)
            } else {
                self.session_ms
            },
            durations: self.durations,
            focus_mode: self.focus_mode_view(now),
            today: week[6].clone(),
            week,
        }
    }

    fn focus_mode_remaining(&self, now: i64) -> i64 {
        remaining(
            self.focus_mode.interval,
            i64::from(self.durations.focus_mode) * MINUTE_MS,
            now,
        )
    }

    fn focus_mode_elapsed(&self, now: i64) -> i64 {
        match self.focus_mode.interval {
            Interval::Idle => 0,
            Interval::Running { started_ms, .. } => self
                .focus_mode
                .timer_elapsed_ms
                .saturating_add(now.saturating_sub(started_ms).max(0)),
            Interval::Paused { remaining_ms } => match self.focus_mode.mode {
                FocusModeKind::Countdown => self
                    .focus_mode
                    .session_ms
                    .saturating_sub(remaining_ms)
                    .max(0),
                FocusModeKind::Timer => remaining_ms,
            },
            Interval::Completed => self.focus_mode.timer_elapsed_ms,
        }
    }

    fn record_focus_mode_elapsed(&mut self, now: i64) {
        if let Interval::Running {
            started_ms,
            deadline_ms,
        } = self.focus_mode.interval
        {
            let end = if self.focus_mode.mode == FocusModeKind::Countdown {
                now.min(deadline_ms)
            } else {
                now
            };
            add_elapsed(&mut self.days, started_ms, end);
        }
    }

    fn focus_mode_view(&self, now: i64) -> FocusModeView {
        let interval = self.focus_mode.interval;
        FocusModeView {
            mode: self.focus_mode.mode,
            phase: match interval {
                Interval::Idle => TimerPhase::Idle,
                Interval::Running { .. } => TimerPhase::Running,
                Interval::Paused { .. } => TimerPhase::Paused,
                Interval::Completed => TimerPhase::Completed,
            },
            deadline_ms: self.focus_mode_deadline_ms(),
            remaining_ms: if self.focus_mode.mode == FocusModeKind::Countdown {
                self.focus_mode_remaining(now)
            } else {
                0
            },
            elapsed_ms: self.focus_mode_elapsed(now),
            duration_ms: if matches!(interval, Interval::Idle) {
                if self.focus_mode.mode == FocusModeKind::Countdown {
                    i64::from(self.durations.focus_mode) * MINUTE_MS
                } else {
                    0
                }
            } else {
                self.focus_mode.session_ms
            },
        }
    }
}

fn resolve_state_directory(
    xdg_state_home: Option<&OsStr>,
    home: Option<&OsStr>,
) -> Result<PathBuf> {
    if let Some(path) = xdg_state_home
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
    {
        return Ok(path);
    }
    if let Some(path) = home.map(PathBuf::from).filter(|path| path.is_absolute()) {
        return Ok(path.join(".local/state"));
    }
    Err(Error::Config(
        "cannot determine timer state directory: XDG_STATE_HOME or HOME must be an absolute path"
            .into(),
    ))
}

fn remaining(interval: Interval, idle_ms: i64, now: i64) -> i64 {
    match interval {
        Interval::Idle => idle_ms,
        Interval::Running {
            started_ms,
            deadline_ms,
        } => deadline_ms - now.clamp(started_ms, deadline_ms),
        Interval::Paused { remaining_ms } => remaining_ms,
        Interval::Completed => 0,
    }
}

fn local_date(ms: i64) -> Date {
    let timestamp = Timestamp::from_millisecond(ms).unwrap_or_else(|_| {
        if ms.is_negative() {
            Timestamp::MIN
        } else {
            Timestamp::MAX
        }
    });
    timestamp.to_zoned_datetime(TimeZone::system()).date()
}

fn add_elapsed(days: &mut BTreeMap<String, DayTotal>, mut start: i64, end: i64) {
    while start < end {
        let date = local_date(start);
        let mut boundary = end;
        if local_date(end - 1) != date {
            // Find the actual local date change, including zones which skip midnight.
            let mut last = start;
            while boundary - last > 1 {
                let mid = last + (boundary - last) / 2;
                if local_date(mid) == date {
                    last = mid;
                } else {
                    boundary = mid;
                }
            }
        }
        let day = days.entry(date.to_string()).or_default();
        day.focus_ms = day.focus_ms.saturating_add(boundary - start);
        start = boundary;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pause_reload_and_finish_count_only_running_focus() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("timer.json");
        let mut timer = Timer::default();
        let start = Timestamp::now().as_millisecond();
        timer
            .apply(
                TimerCommand::Start {
                    mode: TimerMode::Focus,
                },
                start,
            )
            .unwrap();
        timer.apply(TimerCommand::Pause, start + 10_400).unwrap();
        timer.save(&path).unwrap();
        let mut timer = Timer::load(&path).unwrap();
        let resume = start + 30_000;
        assert_eq!(timer.view(resume).today.focus_seconds, 10);
        assert_eq!(timer.view(resume).remaining_ms, 25 * 60_000 - 10_400);
        timer.apply(TimerCommand::Resume, resume).unwrap();
        assert_eq!(timer.view(resume + 700).today.focus_seconds, 11);
        let deadline = timer.deadline_ms().unwrap();
        assert_eq!(timer.expire(deadline + 123_000), Some(TimerMode::Focus));
        assert_eq!(timer.expire(deadline + 124_000), None);
        let view = timer.view(deadline);
        // Per-day display values are floored separately if the session crosses midnight.
        assert!(
            (1499..=1500).contains(&view.week.iter().map(|day| day.focus_seconds).sum::<i64>())
        );
        assert_eq!(
            timer.days.values().map(|total| total.focus_ms).sum::<i64>(),
            1500 * 1000
        );
        assert_eq!(view.today.completed, 1);
        assert_eq!(view.phase, TimerPhase::Completed);
    }

    #[test]
    fn midnight_splits_focus_and_early_end_does_not_count_a_completion() {
        let mut timer = Timer::default();
        let midnight = jiff::civil::date(2026, 12, 8)
            .to_zoned_datetime(TimeZone::system())
            .unwrap()
            .start_of_day()
            .unwrap()
            .timestamp()
            .as_millisecond();
        timer
            .apply(
                TimerCommand::Start {
                    mode: TimerMode::Focus,
                },
                midnight - 60_000,
            )
            .unwrap();
        timer.apply(TimerCommand::End, midnight + 10_000).unwrap();
        timer
            .apply(
                TimerCommand::Start {
                    mode: TimerMode::LongBreak,
                },
                midnight + 50_000,
            )
            .unwrap();
        timer.expire(midnight + 999_999);
        let view = timer.view(midnight + 999_999);
        assert_eq!(view.today.completed, 0);
        assert_eq!(view.week[5].focus_seconds, 60);
        assert_eq!(view.today.focus_seconds, 10);
    }

    #[test]
    fn a_running_legacy_focus_countdown_still_expires_after_loading() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("timer.json");
        let mut timer = Timer::default();
        timer.focus_mode.mode = FocusModeKind::Countdown;
        let start = Timestamp::now().as_millisecond();
        timer
            .apply(
                TimerCommand::Configure {
                    focus: 25,
                    short_break: 5,
                    long_break: 15,
                    focus_mode: 60,
                },
                start,
            )
            .unwrap();
        timer.focus_mode.session_ms = 60 * MINUTE_MS;
        timer.focus_mode.interval = Interval::Running {
            started_ms: start,
            deadline_ms: start + timer.focus_mode.session_ms,
        };
        timer.save(&path).unwrap();

        let mut timer = Timer::load(&path).unwrap();
        assert!(timer.enforcing_focus());
        let focus_mode = timer.view(start).focus_mode;
        assert_eq!(focus_mode.phase, TimerPhase::Running);
        assert_eq!(focus_mode.remaining_ms, 60 * MINUTE_MS);

        let deadline = timer.focus_mode_deadline_ms().unwrap();
        assert!(timer.expire_focus_mode(deadline - 1).is_none());
        assert_eq!(timer.expire_focus_mode(deadline), Some(()));
        assert!(!timer.enforcing_focus());
        assert_eq!(timer.view(deadline).focus_mode.phase, TimerPhase::Completed);
        assert!(timer.deadline_ms().is_none());
    }

    #[test]
    fn older_timer_state_defaults_focus_mode_to_count_up() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("timer.json");
        std::fs::write(
            &path,
            r#"{"durations":{"focus":25,"short_break":5,"long_break":15},"mode":"focus","interval":"Idle","session_ms":0,"days":{}}"#,
        )
        .unwrap();
        let timer = Timer::load(&path).unwrap();
        let view = timer.view(Timestamp::now().as_millisecond());
        assert_eq!(view.durations.focus_mode, 60);
        assert_eq!(view.focus_mode.mode, FocusModeKind::Timer);
        assert_eq!(view.focus_mode.remaining_ms, 0);
    }

    #[test]
    fn idle_legacy_countdown_state_migrates_to_count_up() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("timer.json");
        std::fs::write(
            &path,
            r#"{"durations":{"focus":25,"short_break":5,"long_break":15,"focus_mode":60},"mode":"focus","interval":"Idle","session_ms":0,"days":{},"focus_mode":{"interval":"Idle","session_ms":0}}"#,
        )
        .unwrap();
        let timer = Timer::load(&path).unwrap();
        let view = timer.view(Timestamp::now().as_millisecond());
        assert_eq!(view.focus_mode.mode, FocusModeKind::Timer);
        assert_eq!(view.focus_mode.phase, TimerPhase::Idle);
        assert_eq!(view.focus_mode.remaining_ms, 0);
    }

    #[test]
    fn focus_mode_timer_counts_up_across_pause_and_persistence() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("timer.json");
        let mut timer = Timer::default();
        let start = Timestamp::now().as_millisecond();
        timer.apply(TimerCommand::StartFocusMode, start).unwrap();
        assert_eq!(timer.view(start + 42_000).focus_mode.elapsed_ms, 42_000);
        assert_eq!(timer.focus_mode_deadline_ms(), None);
        timer
            .apply(TimerCommand::PauseFocusMode, start + 42_000)
            .unwrap();
        timer.save(&path).unwrap();

        let mut timer = Timer::load(&path).unwrap();
        assert_eq!(timer.view(start + 90_000).focus_mode.elapsed_ms, 42_000);
        timer
            .apply(TimerCommand::ResumeFocusMode, start + 90_000)
            .unwrap();
        assert_eq!(timer.view(start + 110_000).focus_mode.elapsed_ms, 62_000);
        timer
            .apply(TimerCommand::EndFocusMode, start + 110_000)
            .unwrap();
        let view = timer.view(start + 150_000).focus_mode;
        assert_eq!(view.phase, TimerPhase::Completed);
        assert_eq!(view.elapsed_ms, 62_000);
        assert_eq!(timer.view(start + 150_000).today.focus_seconds, 62);
        assert!(!timer.enforcing_focus());
    }

    #[test]
    fn focus_mode_starts_as_an_unlimited_count_up_timer() {
        let mut timer = Timer::default();
        let start = Timestamp::now().as_millisecond();

        timer.apply(TimerCommand::StartFocusMode, start).unwrap();

        let view = timer.view(start + 90_000).focus_mode;
        assert_eq!(view.mode, FocusModeKind::Timer);
        assert_eq!(view.phase, TimerPhase::Running);
        assert_eq!(view.elapsed_ms, 90_000);
        assert_eq!(timer.focus_mode_deadline_ms(), None);
    }

    #[test]
    fn starting_focus_mode_twice_preserves_running_session() {
        let mut timer = Timer::default();
        let start = Timestamp::now().as_millisecond();
        timer.apply(TimerCommand::StartFocusMode, start).unwrap();

        let repeated_start = start + 42_000;
        assert!(
            timer
                .apply(TimerCommand::StartFocusMode, repeated_start)
                .is_err()
        );

        let view = timer.view(repeated_start);
        assert_eq!(view.focus_mode.phase, TimerPhase::Running);
        assert_eq!(view.focus_mode.elapsed_ms, 42_000);
        assert_eq!(view.today.focus_seconds, 42);
        assert!(timer.enforcing_focus());
    }

    #[test]
    fn starting_focus_mode_again_while_paused_preserves_accumulated_time() {
        let mut timer = Timer::default();
        let start = Timestamp::now().as_millisecond();
        timer.apply(TimerCommand::StartFocusMode, start).unwrap();
        timer
            .apply(TimerCommand::PauseFocusMode, start + 30_000)
            .unwrap();

        let repeated_start = start + 120_000;
        assert!(
            timer
                .apply(TimerCommand::StartFocusMode, repeated_start)
                .is_err()
        );

        let view = timer.view(repeated_start).focus_mode;
        assert_eq!(view.phase, TimerPhase::Paused);
        assert_eq!(view.elapsed_ms, 30_000);
        assert_eq!(timer.view(repeated_start).today.focus_seconds, 30);
        assert!(!timer.enforcing_focus());
    }

    #[test]
    fn focus_mode_can_switch_between_timer_and_countdown() {
        let select: TimerCommand =
            serde_json::from_str(r#"{"action":"select_focus_mode","mode":"countdown"}"#).unwrap();
        let start = Timestamp::now().as_millisecond();
        let mut timer = Timer::default();
        timer.apply(select, start).unwrap();
        timer.apply(TimerCommand::StartFocusMode, start).unwrap();
        let view = timer.view(start + 12_000).focus_mode;
        assert_eq!(view.mode, FocusModeKind::Countdown);
        assert_eq!(view.remaining_ms, 60 * MINUTE_MS - 12_000);
        assert_eq!(view.elapsed_ms, 12_000);
    }

    #[test]
    fn paused_focus_mode_countdown_reports_elapsed_and_remaining_time() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("timer.json");
        let start = Timestamp::now().as_millisecond();
        let session_ms = 60 * MINUTE_MS;
        let mut timer = Timer::default();

        timer
            .apply(
                TimerCommand::SelectFocusMode {
                    mode: FocusModeKind::Countdown,
                },
                start,
            )
            .unwrap();
        timer.apply(TimerCommand::StartFocusMode, start).unwrap();
        timer
            .apply(TimerCommand::PauseFocusMode, start + 10_000)
            .unwrap();

        let paused = timer.view(start + 10_000).focus_mode;
        assert_eq!(paused.phase, TimerPhase::Paused);
        assert_eq!(paused.elapsed_ms, 10_000);
        assert_eq!(paused.remaining_ms, session_ms - 10_000);

        timer.save(&path).unwrap();
        let mut timer = Timer::load(&path).unwrap();
        let restored = timer.view(start + 120_000).focus_mode;
        assert_eq!(restored.elapsed_ms, 10_000);
        assert_eq!(restored.remaining_ms, session_ms - 10_000);

        timer
            .apply(TimerCommand::ResumeFocusMode, start + 120_000)
            .unwrap();
        let resumed = timer.view(start + 125_000).focus_mode;
        assert_eq!(resumed.elapsed_ms, 15_000);
        assert_eq!(resumed.remaining_ms, session_ms - 15_000);
    }

    #[test]
    fn focus_mode_cannot_overlap_a_pomodoro_and_double_count_activity() {
        let start = Timestamp::now().as_millisecond();
        let mut timer = Timer::default();
        timer.apply(TimerCommand::StartFocusMode, start).unwrap();
        assert!(
            timer
                .apply(
                    TimerCommand::Start {
                        mode: TimerMode::Focus
                    },
                    start
                )
                .is_err()
        );
        timer
            .apply(TimerCommand::PauseFocusMode, start + 2_000)
            .unwrap();
        assert_eq!(timer.view(start + 30_000).today.focus_seconds, 2);
        assert!(
            timer
                .apply(
                    TimerCommand::Start {
                        mode: TimerMode::Focus
                    },
                    start + 30_000
                )
                .is_err()
        );
        timer
            .apply(TimerCommand::EndFocusMode, start + 30_000)
            .unwrap();
        assert_eq!(timer.view(start + 40_000).today.focus_seconds, 2);
    }

    #[test]
    fn paused_focus_sessions_remain_resumable_without_enforcement() {
        let start = Timestamp::now().as_millisecond();
        let mut pomodoro = Timer::default();
        pomodoro
            .apply(
                TimerCommand::Start {
                    mode: TimerMode::Focus,
                },
                start,
            )
            .unwrap();
        assert!(pomodoro.enforcing_focus());
        pomodoro.apply(TimerCommand::Pause, start + 5_000).unwrap();
        assert_eq!(pomodoro.view(start + 5_000).phase, TimerPhase::Paused);
        assert!(!pomodoro.enforcing_focus());
        pomodoro
            .apply(TimerCommand::Resume, start + 10_000)
            .unwrap();
        assert!(pomodoro.enforcing_focus());
        pomodoro.apply(TimerCommand::End, start + 10_000).unwrap();
        assert!(!pomodoro.enforcing_focus());

        let mut focus_mode = Timer::default();
        focus_mode
            .apply(TimerCommand::StartFocusMode, start)
            .unwrap();
        assert!(focus_mode.enforcing_focus());
        focus_mode
            .apply(TimerCommand::PauseFocusMode, start + 5_000)
            .unwrap();
        assert_eq!(
            focus_mode.view(start + 5_000).focus_mode.phase,
            TimerPhase::Paused
        );
        assert!(!focus_mode.enforcing_focus());
        focus_mode
            .apply(TimerCommand::ResumeFocusMode, start + 10_000)
            .unwrap();
        assert!(focus_mode.enforcing_focus());
        focus_mode
            .apply(TimerCommand::EndFocusMode, start + 15_000)
            .unwrap();
        assert!(!focus_mode.enforcing_focus());
    }

    #[test]
    fn focus_mode_can_run_alongside_a_break_timer() {
        let start = Timestamp::now().as_millisecond();
        let mut timer = Timer::default();
        timer
            .apply(
                TimerCommand::Start {
                    mode: TimerMode::ShortBreak,
                },
                start,
            )
            .unwrap();
        timer.apply(TimerCommand::StartFocusMode, start).unwrap();
        assert!(timer.enforcing_focus());
        assert_eq!(timer.view(start + 5_000).phase, TimerPhase::Running);
        assert_eq!(
            timer.view(start + 5_000).focus_mode.phase,
            TimerPhase::Running
        );
    }

    #[test]
    fn completed_countdown_records_elapsed_focus_and_one_session() {
        // Keep the full countdown within one local day so this assertion does
        // not depend on the machine's time zone or the time the test runs.
        let start = "2026-12-10T12:00:00Z"
            .parse::<Timestamp>()
            .unwrap()
            .as_millisecond();
        let mut timer = Timer::default();
        timer
            .apply(
                TimerCommand::SelectFocusMode {
                    mode: FocusModeKind::Countdown,
                },
                start,
            )
            .unwrap();
        timer.apply(TimerCommand::StartFocusMode, start).unwrap();
        let deadline = timer.focus_mode_deadline_ms().unwrap();
        assert_eq!(timer.expire_focus_mode(deadline), Some(()));
        assert_eq!(timer.view(deadline).today.focus_seconds, 60 * 60);
        assert_eq!(timer.view(deadline).today.completed, 1);
    }

    #[test]
    fn persisted_daily_totals_reject_invalid_dates_and_negative_time() {
        let mut rejected = Vec::new();
        for (date, focus_ms) in [("2026-02-30", 0), ("2026-12-11", -1)] {
            let directory = tempfile::tempdir().unwrap();
            let path = directory.path().join("timer.json");
            let mut persisted = serde_json::to_value(Timer::default()).unwrap();
            let mut days = serde_json::Map::new();
            days.insert(
                date.to_owned(),
                serde_json::json!({"focus_ms": focus_ms, "completed": 0}),
            );
            persisted["days"] = serde_json::Value::Object(days);
            fs::write(&path, serde_json::to_vec(&persisted).unwrap()).unwrap();

            rejected.push(matches!(Timer::load(&path), Err(Error::Config(_))));
        }
        assert_eq!(rejected, [true, true]);
    }

    #[test]
    fn daemon_timer_load_quarantines_corrupt_state_and_starts_fresh() {
        let directory = tempfile::tempdir().unwrap();
        let mut invalid_state = serde_json::to_value(Timer::default()).unwrap();
        invalid_state["durations"]["focus"] = serde_json::json!(0);
        let cases = [
            ("malformed", b"{".to_vec()),
            ("invalid", serde_json::to_vec(&invalid_state).unwrap()),
        ];
        let default_state = serde_json::to_value(Timer::default()).unwrap();

        for (name, contents) in cases {
            let path = directory.path().join(format!("{name}.json"));
            fs::write(&path, &contents).unwrap();

            let (timer, quarantined_path) = Timer::load_for_daemon(&path).unwrap();
            assert_eq!(serde_json::to_value(timer).unwrap(), default_state);
            assert!(!path.exists(), "invalid state should be moved aside");
            let quarantined_path = quarantined_path.expect("recovery should report the backup");
            assert!(quarantined_path.exists());
            assert_eq!(fs::read(quarantined_path).unwrap(), contents);
        }
    }

    #[test]
    fn selected_timer_view_survives_reload_and_legacy_state_defaults_to_pomodoro() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("timer.json");
        let mut timer = Timer::default();
        let command = serde_json::to_vec(&TimerCommand::SelectView {
            view: TimerScreen::FocusMode,
        })
        .unwrap();
        timer
            .apply(serde_json::from_slice(&command).unwrap(), 0)
            .unwrap();
        timer.save(&path).unwrap();

        let restored = Timer::load(&path).unwrap();
        assert_eq!(restored.view(0).selected_view, TimerScreen::FocusMode);

        let mut legacy_state = serde_json::to_value(Timer::default()).unwrap();
        legacy_state
            .as_object_mut()
            .unwrap()
            .remove("selected_view");
        let migrated: Timer = serde_json::from_value(legacy_state).unwrap();
        assert_eq!(migrated.view(0).selected_view, TimerScreen::Pomodoro);
    }

    #[test]
    fn oversized_timer_state_is_bounded_and_quarantined() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("timer.json");
        let contents = vec![b' '; MAX_TIMER_STATE_BYTES + 1];
        fs::write(&path, &contents).unwrap();

        assert!(matches!(
            Timer::load(&path),
            Err(Error::Config(message)) if message.contains("size limit")
        ));

        let (timer, quarantined_path) = Timer::load_for_daemon(&path).unwrap();
        assert_eq!(
            serde_json::to_value(timer).unwrap(),
            serde_json::to_value(Timer::default()).unwrap()
        );
        let quarantined_path = quarantined_path.expect("oversized state should be preserved");
        assert_eq!(
            fs::metadata(quarantined_path).unwrap().len(),
            contents.len() as u64
        );
    }

    #[test]
    fn daemon_timer_load_reports_file_access_errors_without_quarantine() {
        let directory = tempfile::tempdir().unwrap();
        let parent = directory.path().join("not-a-directory");
        fs::write(&parent, b"keep this file").unwrap();
        let path = parent.join("timer.json");

        assert!(matches!(Timer::load_for_daemon(&path), Err(Error::Io(_))));
        assert_eq!(fs::read(parent).unwrap(), b"keep this file");
    }

    #[test]
    fn persisted_focus_mode_elapsed_must_match_its_interval() {
        let directory = tempfile::tempdir().unwrap();
        let mut countdown = Timer::default();
        countdown.focus_mode.mode = FocusModeKind::Countdown;
        countdown.focus_mode.session_ms = 60 * MINUTE_MS;
        countdown.focus_mode.timer_elapsed_ms = 30 * MINUTE_MS + 1;
        countdown.focus_mode.interval = Interval::Paused {
            remaining_ms: 30 * MINUTE_MS,
        };

        let mut running_countdown = Timer::default();
        running_countdown.focus_mode.mode = FocusModeKind::Countdown;
        running_countdown.focus_mode.session_ms = 60 * MINUTE_MS;
        running_countdown.focus_mode.timer_elapsed_ms = 10 * MINUTE_MS;
        running_countdown.focus_mode.interval = Interval::Running {
            started_ms: 0,
            deadline_ms: 49 * MINUTE_MS,
        };

        let mut stopwatch = Timer::default();
        stopwatch.focus_mode.timer_elapsed_ms = 30 * MINUTE_MS - 1;
        stopwatch.focus_mode.interval = Interval::Paused {
            remaining_ms: 30 * MINUTE_MS,
        };

        for (index, timer) in [countdown, running_countdown, stopwatch]
            .into_iter()
            .enumerate()
        {
            let path = directory.path().join(format!("invalid-{index}.json"));
            timer.save(&path).unwrap();
            assert!(
                matches!(Timer::load(&path), Err(Error::Config(_))),
                "inconsistent timer state {index} should be rejected"
            );
        }
    }

    #[test]
    fn state_directory_never_falls_back_to_a_relative_path() {
        use std::ffi::OsStr;

        assert_eq!(
            resolve_state_directory(Some(OsStr::new("/var/lib/user")), None).unwrap(),
            PathBuf::from("/var/lib/user")
        );
        assert_eq!(
            resolve_state_directory(Some(OsStr::new("relative")), Some(OsStr::new("/home/user")))
                .unwrap(),
            PathBuf::from("/home/user/.local/state")
        );
        assert!(resolve_state_directory(None, None).is_err());
        assert!(resolve_state_directory(None, Some(OsStr::new("relative"))).is_err());
    }
}
