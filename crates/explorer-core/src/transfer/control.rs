//! Pause, resume, and cancellation primitives for transfer workers.

use crate::CancelToken;
use std::sync::{
    Arc, Condvar, Mutex,
    atomic::{AtomicU8, Ordering},
};
use std::time::{Duration, Instant};

const STATE_RUNNING: u8 = 0;
const STATE_PAUSE_REQUESTED: u8 = 1;
const STATE_PAUSED: u8 = 2;
const STATE_CANCELLED: u8 = 3;

/// Polling timeout while paused so external `CancelToken::cancel()` calls also wake the worker.
const PAUSE_WAIT_SLICE: Duration = Duration::from_millis(50);

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ControlState {
    Running,
    PauseRequested,
    Paused,
    Cancelled,
}

impl ControlState {
    fn from_u8(raw: u8) -> Self {
        match raw {
            STATE_RUNNING => Self::Running,
            STATE_PAUSE_REQUESTED => Self::PauseRequested,
            STATE_PAUSED => Self::Paused,
            _ => Self::Cancelled,
        }
    }
}

/// Shared execution gate coordinating Pause, Resume, and Cancel across worker threads.
///
/// Cancel always takes precedence over Pause and any waiting prompt.
#[derive(Clone)]
pub struct ControlGate {
    inner: Arc<Inner>,
}

struct Inner {
    state: AtomicU8,
    cancel: CancelToken,
    mu: Mutex<ClockState>,
    cv: Condvar,
}

struct ClockState {
    started_at: Instant,
    paused_since: Option<Instant>,
    paused_total: Duration,
    prompt_wait_since: Option<Instant>,
    prompt_wait_total: Duration,
}

/// RAII guard that excludes user-prompt wait time from active throughput elapsed time.
pub struct PromptWaitGuard<'a> {
    gate: &'a ControlGate,
}

impl Drop for PromptWaitGuard<'_> {
    fn drop(&mut self) {
        let mut clock = self.gate.inner.mu.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(since) = clock.prompt_wait_since.take() {
            clock.prompt_wait_total = clock.prompt_wait_total.saturating_add(since.elapsed());
        }
    }
}

impl ControlGate {
    pub fn new(cancel: CancelToken) -> Self {
        let initial = if cancel.is_cancelled() {
            STATE_CANCELLED
        } else {
            STATE_RUNNING
        };
        Self {
            inner: Arc::new(Inner {
                state: AtomicU8::new(initial),
                cancel,
                mu: Mutex::new(ClockState {
                    started_at: Instant::now(),
                    paused_since: None,
                    paused_total: Duration::ZERO,
                    prompt_wait_since: None,
                    prompt_wait_total: Duration::ZERO,
                }),
                cv: Condvar::new(),
            }),
        }
    }

    pub fn cancel_token(&self) -> &CancelToken {
        &self.inner.cancel
    }

    pub fn state(&self) -> ControlState {
        if self.inner.cancel.is_cancelled() {
            return ControlState::Cancelled;
        }
        ControlState::from_u8(self.inner.state.load(Ordering::Acquire))
    }

    pub fn is_cancelled(&self) -> bool {
        self.inner.cancel.is_cancelled()
            || self.inner.state.load(Ordering::Acquire) == STATE_CANCELLED
    }

    pub fn is_pause_requested(&self) -> bool {
        matches!(
            self.state(),
            ControlState::PauseRequested | ControlState::Paused
        )
    }

    /// Marks the beginning of a blocking user-prompt wait so the idle time is excluded
    /// from throughput and ETA calculations.
    pub fn enter_prompt_wait(&self) -> PromptWaitGuard<'_> {
        let mut clock = self.inner.mu.lock().unwrap_or_else(|e| e.into_inner());
        if clock.prompt_wait_since.is_none() {
            clock.prompt_wait_since = Some(Instant::now());
        }
        PromptWaitGuard { gate: self }
    }

    /// Requests the worker to pause at the next safe point.
    /// Does not start `paused_since` until the worker actually reaches the safe point.
    pub fn request_pause(&self) -> bool {
        let _clock = self.inner.mu.lock().unwrap_or_else(|e| e.into_inner());
        if self.is_cancelled() {
            return false;
        }
        let current = self.inner.state.load(Ordering::Acquire);
        if current == STATE_RUNNING {
            self.inner
                .state
                .store(STATE_PAUSE_REQUESTED, Ordering::Release);
            self.inner.cv.notify_all();
        }
        true
    }

    /// Resumes a paused or pause-requested worker.
    /// Returns `false` if already cancelled.
    pub fn resume(&self) -> bool {
        let mut clock = self.inner.mu.lock().unwrap_or_else(|e| e.into_inner());
        if self.is_cancelled() {
            return false;
        }
        let current = self.inner.state.load(Ordering::Acquire);
        if current == STATE_PAUSE_REQUESTED || current == STATE_PAUSED {
            if let Some(since) = clock.paused_since.take() {
                clock.paused_total = clock.paused_total.saturating_add(since.elapsed());
            }
            self.inner.state.store(STATE_RUNNING, Ordering::Release);
            self.inner.cv.notify_all();
        }
        true
    }

    /// Cancels execution immediately and wakes every thread waiting on pause.
    pub fn cancel(&self) {
        self.inner.cancel.cancel();
        let mut clock = self.inner.mu.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(since) = clock.paused_since.take() {
            clock.paused_total = clock.paused_total.saturating_add(since.elapsed());
        }
        self.inner.state.store(STATE_CANCELLED, Ordering::Release);
        self.inner.cv.notify_all();
    }

    /// Safe-point check called by workers between files, prompts, publish steps, and I/O chunks.
    ///
    /// - Returns `false` if cancelled (never blocks).
    /// - Blocks while paused (transitioning `PauseRequested` -> `Paused`) until resumed or cancelled.
    /// - Returns `true` when execution should continue.
    pub fn check_or_wait(&self) -> bool {
        if self.is_cancelled() {
            return false;
        }
        if self.inner.state.load(Ordering::Acquire) == STATE_RUNNING {
            return true;
        }
        let mut clock = self.inner.mu.lock().unwrap_or_else(|e| e.into_inner());
        loop {
            if self.is_cancelled() {
                if let Some(since) = clock.paused_since.take() {
                    clock.paused_total = clock.paused_total.saturating_add(since.elapsed());
                }
                self.inner.state.store(STATE_CANCELLED, Ordering::Release);
                return false;
            }
            match self.inner.state.load(Ordering::Acquire) {
                STATE_RUNNING => return true,
                STATE_PAUSE_REQUESTED => {
                    self.inner.state.store(STATE_PAUSED, Ordering::Release);
                    if clock.paused_since.is_none() {
                        clock.paused_since = Some(Instant::now());
                    }
                    let (guard, _) = self
                        .inner
                        .cv
                        .wait_timeout(clock, PAUSE_WAIT_SLICE)
                        .unwrap_or_else(|e| e.into_inner());
                    clock = guard;
                }
                STATE_PAUSED => {
                    let (guard, _) = self
                        .inner
                        .cv
                        .wait_timeout(clock, PAUSE_WAIT_SLICE)
                        .unwrap_or_else(|e| e.into_inner());
                    clock = guard;
                }
                _ => return false,
            }
        }
    }

    /// Returns elapsed active duration excluding both paused windows and user-prompt waits.
    pub fn active_elapsed(&self) -> Duration {
        let clock = self.inner.mu.lock().unwrap_or_else(|e| e.into_inner());
        let now = Instant::now();
        let total = now.saturating_duration_since(clock.started_at);
        let current_pause = clock
            .paused_since
            .map_or(Duration::ZERO, |since| now.saturating_duration_since(since));
        let current_prompt = clock
            .prompt_wait_since
            .map_or(Duration::ZERO, |since| now.saturating_duration_since(since));
        let excluded = clock
            .paused_total
            .saturating_add(current_pause)
            .saturating_add(clock.prompt_wait_total)
            .saturating_add(current_prompt);
        total.saturating_sub(excluded)
    }
}
