//! Bounded background work. Guard release and cancellation never wait for the worker.
use crate::commands::{CommandError, ErrorCode};
use serde::Deserialize;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Annotation {
    pub kind: String,
    pub offset_ms: i64,
    pub confidence: Option<u8>,
}

#[derive(Default)]
pub struct Review {
    pub scans: Arc<JobSlot>,
    still: Mutex<()>,
}

#[derive(Default)]
pub struct JobSlot {
    active: Mutex<Option<Arc<Worker>>>,
    closing: AtomicBool,
    idle: Condvar,
}

struct Worker {
    id: u32,
    cancelled: AtomicBool,
    interrupted: AtomicBool,
}

pub struct Job {
    slot: Arc<JobSlot>,
    worker: Arc<Worker>,
}

impl Job {
    pub fn cancelled(&self) -> &AtomicBool {
        &self.worker.cancelled
    }

    pub fn interrupted(&self) -> bool {
        self.worker.interrupted.load(Ordering::Acquire)
    }
}

impl JobSlot {
    pub fn begin(
        self: &Arc<Self>,
        job_id: u32,
        message: &'static str,
    ) -> Result<Job, CommandError> {
        let mut active = self.active.lock().unwrap_or_else(|e| e.into_inner());
        if self.closing.load(Ordering::Acquire) || active.is_some() {
            return Err(CommandError::new(ErrorCode::InvalidInput, message));
        }
        let worker = Arc::new(Worker {
            id: job_id,
            cancelled: AtomicBool::new(false),
            interrupted: AtomicBool::new(false),
        });
        *active = Some(worker.clone());
        Ok(Job {
            slot: self.clone(),
            worker,
        })
    }

    pub fn cancel(&self, job_id: Option<u32>) {
        if let Some(worker) = &*self.active.lock().unwrap_or_else(|e| e.into_inner()) {
            if job_id.is_none_or(|id| id == worker.id) {
                worker.cancelled.store(true, Ordering::Release);
            }
        }
    }

    /// The scanner must remember why it stopped even when the game ends before
    /// the webview gets another status poll.
    pub fn interrupt_for_recording(&self) {
        if let Some(worker) = &*self.active.lock().unwrap_or_else(|e| e.into_inner()) {
            if !worker.cancelled.load(Ordering::Acquire) {
                worker.interrupted.store(true, Ordering::Release);
                worker.cancelled.store(true, Ordering::Release);
            }
        }
    }

    /// Give an importer time to reap FFmpeg or a copy time to roll back.
    /// A native picker or a slow device must never block shutdown forever.
    pub fn close_and_wait(&self, timeout: Duration) -> bool {
        self.closing.store(true, Ordering::Release);
        let active = self.active.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(worker) = &*active {
            worker.cancelled.store(true, Ordering::Release);
        }
        let (remaining, _) = self
            .idle
            .wait_timeout_while(active, timeout, |job| job.is_some())
            .unwrap_or_else(|e| e.into_inner());
        remaining.is_none()
    }
}

impl Review {
    /// Keep a stream of scrub requests from spawning parallel copies of FFmpeg.
    pub fn still<T>(
        &self,
        work: impl FnOnce() -> Result<T, CommandError>,
    ) -> Result<T, CommandError> {
        let _guard = self.still.lock().unwrap_or_else(|e| e.into_inner());
        work()
    }
}

impl Drop for Job {
    fn drop(&mut self) {
        self.slot
            .active
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take();
        self.slot.idle.notify_all();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_a_recording_interruption_causes_a_retry() {
        let slot = Arc::<JobSlot>::default();
        let job = slot.begin(1, "busy").unwrap();
        slot.interrupt_for_recording();
        assert!(job.cancelled().load(Ordering::Acquire) && job.interrupted());
        drop(job);
        let user_cancelled = slot.begin(2, "busy").unwrap();
        slot.cancel(Some(2));
        slot.interrupt_for_recording();
        assert!(!user_cancelled.interrupted());
    }

    #[test]
    fn shutdown_waits_for_cleanup_and_never_admits_another_copy() {
        let slot = Arc::<JobSlot>::default();
        let job = slot.begin(2, "busy").unwrap();
        std::thread::scope(|scope| {
            let waiter = scope.spawn(|| slot.close_and_wait(Duration::from_secs(5)));
            while !job.cancelled().load(Ordering::Acquire) {
                std::thread::yield_now();
            }
            assert!(!waiter.is_finished());
            drop(job);
            assert!(waiter.join().unwrap());
        });
        assert!(slot.begin(3, "busy").is_err());
    }

    #[test]
    fn a_stalled_picker_cannot_block_quit_indefinitely() {
        let slot = Arc::<JobSlot>::default();
        let _picker = slot.begin(1, "busy").unwrap();
        assert!(!slot.close_and_wait(Duration::ZERO));
    }

    #[test]
    fn one_scan_at_a_time_and_late_cancel_never_stops_a_new_scan() {
        let review = Arc::<JobSlot>::default();
        let first = review.begin(4, "busy").unwrap();
        assert!(review.begin(5, "busy").is_err());
        review.cancel(Some(4));
        assert!(first.cancelled().load(Ordering::Acquire));
        assert!(review.begin(5, "busy").is_err());
        drop(first);
        let next = review.begin(5, "busy").unwrap();
        review.cancel(Some(4));
        assert!(!next.cancelled().load(Ordering::Acquire));
        review.cancel(None);
        assert!(next.cancelled().load(Ordering::Acquire));
    }
}
