//! RTT-aware input-budget pacer and pause/resume gate for background file transfers.

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::Duration;

use tokio::sync::Notify;

/// RTT inflation threshold in microseconds (2 ms) before pacing throttles file chunks.
pub const RTT_INFLATION_THRESHOLD_US: u64 = 2_000;

/// Adaptive transfer pacer ensuring bulk file streams never starve interactive mouse/keyboard traffic.
#[derive(Debug, Default)]
pub struct TransferPacer {
    baseline_rtt_us: AtomicU64,
    latest_rtt_us: AtomicU64,
    input_active: AtomicBool,
    paused: AtomicBool,
    resume_notify: Notify,
}

impl TransferPacer {
    /// Creates an active, unpaused transfer pacer.
    #[must_use]
    pub const fn new() -> Self {
        Self {
            baseline_rtt_us: AtomicU64::new(500),
            latest_rtt_us: AtomicU64::new(500),
            input_active: AtomicBool::new(false),
            paused: AtomicBool::new(false),
            resume_notify: Notify::const_new(),
        }
    }

    /// Pauses or resumes all transfers sharing this pacer.
    pub fn set_paused(&self, paused: bool) {
        self.paused.store(paused, Ordering::Release);
        if !paused {
            self.resume_notify.notify_waiters();
        }
    }

    /// Returns `true` if transfers are currently paused.
    #[must_use]
    pub fn is_paused(&self) -> bool {
        self.paused.load(Ordering::Acquire)
    }

    /// Updates observed link RTT and whether interactive input was active recently.
    pub fn update_link_metrics(
        &self,
        baseline_rtt_us: u64,
        latest_rtt_us: u64,
        input_active: bool,
    ) {
        self.baseline_rtt_us
            .store(baseline_rtt_us, Ordering::Relaxed);
        self.latest_rtt_us.store(latest_rtt_us, Ordering::Relaxed);
        self.input_active.store(input_active, Ordering::Relaxed);
    }

    /// Waits for pause state and input-latency budget before transmitting the next 32 KiB chunk.
    pub async fn wait_for_chunk_budget(&self) {
        while self.paused.load(Ordering::Acquire) {
            self.resume_notify.notified().await;
        }

        let base = self.baseline_rtt_us.load(Ordering::Relaxed);
        let latest = self.latest_rtt_us.load(Ordering::Relaxed);
        if latest > base.saturating_add(RTT_INFLATION_THRESHOLD_US) {
            tokio::time::sleep(Duration::from_millis(2)).await;
        } else if self.input_active.load(Ordering::Relaxed) {
            tokio::task::yield_now().await;
        }
    }
}
