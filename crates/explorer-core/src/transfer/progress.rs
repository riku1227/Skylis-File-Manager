//! Lock-free transfer progress accounting with pause- and prompt-excluded EWMA throughput.

use std::sync::{
    Mutex,
    atomic::{AtomicBool, AtomicU64, Ordering},
};
use std::time::Duration;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum TotalBound {
    Counting { lower_bound: u64 },
    Known(u64),
    Unknown,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ProgressSnapshot {
    /// Logical bytes completed (includes skipped/cloned/renamed bytes for progress bar continuity).
    pub bytes_done: u64,
    pub bytes_total: TotalBound,
    pub items_done: u64,
    pub items_total: TotalBound,
    /// Actual physical bytes transferred over I/O (excludes skips, instant renames, and CoW clones).
    pub actual_bytes_transferred: u64,
    pub bytes_per_sec: Option<u64>,
    pub eta_seconds: Option<u64>,
    pub current_item: Option<String>,
    pub hydrating_cloud_likely: bool,
}

struct SpeedState {
    io_started: bool,
    last_active: Duration,
    last_actual_bytes: u64,
    ewma_bps: Option<f64>,
}

/// Time constant for time-weighted EWMA smoothing (seconds).
const EWMA_TAU_SECS: f64 = 1.5;

/// Tracks both logical completion and actual I/O throughput without locking the I/O hot path.
pub struct ProgressTracker {
    bytes_done: AtomicU64,
    bytes_total: AtomicU64,
    bytes_total_known: AtomicBool,
    items_done: AtomicU64,
    items_total: AtomicU64,
    items_total_known: AtomicBool,
    actual_bytes: AtomicU64,
    hydrating_cloud: AtomicBool,
    current_item: Mutex<Option<String>>,
    speed: Mutex<SpeedState>,
}

impl ProgressTracker {
    pub fn new() -> Self {
        Self {
            bytes_done: AtomicU64::new(0),
            bytes_total: AtomicU64::new(0),
            bytes_total_known: AtomicBool::new(false),
            items_done: AtomicU64::new(0),
            items_total: AtomicU64::new(0),
            items_total_known: AtomicBool::new(false),
            actual_bytes: AtomicU64::new(0),
            hydrating_cloud: AtomicBool::new(false),
            current_item: Mutex::new(None),
            speed: Mutex::new(SpeedState {
                io_started: false,
                last_active: Duration::ZERO,
                last_actual_bytes: 0,
                ewma_bps: None,
            }),
        }
    }

    pub fn set_totals(&self, items: u64, bytes: u64, known: bool) {
        self.items_total.store(items, Ordering::Release);
        self.bytes_total.store(bytes, Ordering::Release);
        self.items_total_known.store(known, Ordering::Release);
        self.bytes_total_known.store(known, Ordering::Release);
    }

    /// Sets known item totals while keeping byte totals `Unknown` (e.g. for permanent deletion).
    pub fn set_item_totals_only(&self, items: u64, known: bool) {
        self.items_total.store(items, Ordering::Release);
        self.items_total_known.store(known, Ordering::Release);
        self.bytes_total.store(0, Ordering::Release);
        self.bytes_total_known.store(false, Ordering::Release);
    }

    pub fn add_discovered(&self, items: u64, bytes: u64) {
        self.items_total.fetch_add(items, Ordering::Relaxed);
        self.bytes_total.fetch_add(bytes, Ordering::Relaxed);
    }

    pub fn mark_totals_known(&self) {
        self.items_total_known.store(true, Ordering::Release);
        self.bytes_total_known.store(true, Ordering::Release);
    }

    /// Records bytes actually copied over I/O (updates both logical completion and throughput).
    pub fn record_io_bytes(&self, bytes: u64) {
        if bytes > 0 {
            self.bytes_done.fetch_add(bytes, Ordering::Relaxed);
            self.actual_bytes.fetch_add(bytes, Ordering::Relaxed);
        }
    }

    /// Records logical completion for skipped, renamed, or CoW-cloned items without inflating speed.
    pub fn record_logical_bytes(&self, bytes: u64) {
        if bytes > 0 {
            self.bytes_done.fetch_add(bytes, Ordering::Relaxed);
        }
    }

    pub fn record_items_done(&self, count: u64) {
        if count > 0 {
            self.items_done.fetch_add(count, Ordering::Relaxed);
        }
    }

    pub fn record_item_done(&self) {
        self.items_done.fetch_add(1, Ordering::Relaxed);
    }

    pub fn set_current_item(&self, item: Option<String>) {
        *self.current_item.lock().unwrap_or_else(|e| e.into_inner()) = item;
    }

    pub fn set_hydrating_cloud(&self, hydrating: bool) {
        self.hydrating_cloud.store(hydrating, Ordering::Release);
    }

    pub fn snapshot(&self, active_elapsed: Duration) -> ProgressSnapshot {
        let bytes_done = self.bytes_done.load(Ordering::Acquire);
        let items_done = self.items_done.load(Ordering::Acquire);
        let actual_bytes_transferred = self.actual_bytes.load(Ordering::Acquire);
        let raw_bytes_total = self.bytes_total.load(Ordering::Acquire);
        let raw_items_total = self.items_total.load(Ordering::Acquire);
        let hydrating_cloud_likely = self.hydrating_cloud.load(Ordering::Acquire);

        let bytes_total = if self.bytes_total_known.load(Ordering::Acquire) {
            TotalBound::Known(raw_bytes_total.max(bytes_done))
        } else if raw_bytes_total > 0 || bytes_done > 0 {
            TotalBound::Counting {
                lower_bound: raw_bytes_total.max(bytes_done),
            }
        } else {
            TotalBound::Unknown
        };

        let items_total = if self.items_total_known.load(Ordering::Acquire) {
            TotalBound::Known(raw_items_total.max(items_done))
        } else if raw_items_total > 0 || items_done > 0 {
            TotalBound::Counting {
                lower_bound: raw_items_total.max(items_done),
            }
        } else {
            TotalBound::Unknown
        };

        let bytes_per_sec = {
            let mut speed = self.speed.lock().unwrap_or_else(|e| e.into_inner());
            if !speed.io_started {
                if actual_bytes_transferred == 0 {
                    // Advance baseline while prescanning/skipping so prescan time never distorts speed.
                    speed.last_active = active_elapsed;
                } else {
                    speed.io_started = true;
                }
            }
            let dt = active_elapsed.saturating_sub(speed.last_active);
            let db = actual_bytes_transferred.saturating_sub(speed.last_actual_bytes);
            if dt >= Duration::from_millis(100) && db > 0 {
                let dt_secs = dt.as_secs_f64();
                let instant_bps = db as f64 / dt_secs;
                let alpha = 1.0 - (-dt_secs / EWMA_TAU_SECS).exp();
                let smoothed = match speed.ewma_bps {
                    Some(prev) => prev + alpha * (instant_bps - prev),
                    None => instant_bps,
                };
                speed.ewma_bps = Some(smoothed);
                speed.last_active = active_elapsed;
                speed.last_actual_bytes = actual_bytes_transferred;
            } else if dt >= Duration::from_secs(1) && db == 0 && speed.ewma_bps.is_some() {
                let dt_secs = dt.as_secs_f64();
                let decay = (-dt_secs / EWMA_TAU_SECS).exp();
                let decayed = speed.ewma_bps.unwrap_or(0.0) * decay;
                speed.ewma_bps = if decayed >= 1.0 { Some(decayed) } else { None };
                speed.last_active = active_elapsed;
            }
            speed
                .ewma_bps
                .filter(|&bps| bps >= 1.0 && actual_bytes_transferred > 0)
                .map(|bps| bps.round() as u64)
        };

        let eta_seconds = if hydrating_cloud_likely {
            None
        } else if let (TotalBound::Known(total), Some(bps)) = (bytes_total, bytes_per_sec) {
            if bps > 0 && total > bytes_done {
                let remaining = total - bytes_done;
                Some(remaining.div_ceil(bps))
            } else {
                None
            }
        } else {
            None
        };

        let current_item = self
            .current_item
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();

        ProgressSnapshot {
            bytes_done,
            bytes_total,
            items_done,
            items_total,
            actual_bytes_transferred,
            bytes_per_sec,
            eta_seconds,
            current_item,
            hydrating_cloud_likely,
        }
    }
}

impl Default for ProgressTracker {
    fn default() -> Self {
        Self::new()
    }
}
