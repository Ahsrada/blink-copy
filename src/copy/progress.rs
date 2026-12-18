use std::{
    io,
    path::{Path, PathBuf},
    sync::{
        Arc, Condvar, Mutex, OnceLock, PoisonError,
        atomic::{
            AtomicBool, AtomicU64,
            Ordering::{Acquire, Relaxed, Release},
        },
    },
    time::Duration,
};

#[derive(Default)]
pub struct Progress {
    pub cancelled: AtomicBool,
    pub files: AtomicU64,
    pub bytes: AtomicU64,
    pub current_bytes: AtomicU64,
    pub total_files: AtomicU64,
    pub total_bytes: AtomicU64,
    pub skipped: AtomicU64,
    pub skipped_bytes: AtomicU64,
    pub failed: AtomicU64,
    pub totals_known: AtomicBool,
    pub verifying: AtomicBool,
    pub(crate) retry: OnceLock<super::retry::Retry>,
    paused: AtomicBool,
    pause_lock: Mutex<()>,
    resumed: Condvar,
    tracking: OnceLock<Mutex<Vec<Arc<ActiveFile>>>>,
}

impl Progress {
    // Snapshots and successful promotions share the tracking lock. A GUI tick
    // must never count one file as both in flight and published (or neither).
    pub(crate) fn commit(&self, bytes: u64, pending: u64) {
        let _guard = self
            .tracking
            .get()
            .map(|files| files.lock().unwrap_or_else(PoisonError::into_inner));
        self.bytes.fetch_add(bytes, Relaxed);
        self.current_bytes.fetch_sub(pending, Relaxed);
        self.files.fetch_add(1, Relaxed);
    }

    pub(crate) fn byte_counts(&self) -> (u64, u64) {
        let _guard = self
            .tracking
            .get()
            .map(|files| files.lock().unwrap_or_else(PoisonError::into_inner));
        (self.bytes.load(Relaxed), self.current_bytes.load(Relaxed))
    }

    pub(crate) fn check(&self) -> io::Result<()> {
        if self.may_continue() {
            Ok(())
        } else {
            Err(io::Error::new(
                io::ErrorKind::Interrupted,
                "복사를 취소했습니다.",
            ))
        }
    }

    pub(crate) fn set_paused(&self, paused: bool) {
        let _guard = self
            .pause_lock
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let paused = paused && !self.cancelled.load(Acquire);
        self.paused.store(paused, Release);
        if !paused {
            self.resumed.notify_all();
        }
    }

    pub(crate) fn is_paused(&self) -> bool {
        self.paused.load(Acquire) && !self.cancelled.load(Acquire)
    }

    pub(crate) fn cancel(&self) {
        self.cancelled.store(true, Release);
        self.set_paused(false);
    }

    pub(crate) fn may_continue(&self) -> bool {
        if self.paused.load(Acquire) {
            let mut guard = self
                .pause_lock
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            while self.is_paused() {
                // The console control handler can set cancelled without notifying us.
                (guard, _) = self
                    .resumed
                    .wait_timeout(guard, Duration::from_millis(100))
                    .unwrap_or_else(PoisonError::into_inner);
            }
        }
        !self.cancelled.load(Acquire)
    }

    pub(crate) fn enable_tracking(&self) {
        self.tracking.get_or_init(Mutex::default);
    }

    pub(crate) fn track(&self, source: &Path) -> Option<TrackedFile<'_>> {
        let files = self.tracking.get()?;
        let file = Arc::new(ActiveFile {
            source: source.to_owned(),
            transferred: AtomicU64::new(0),
            size: AtomicU64::new(0),
        });
        files
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(Arc::clone(&file));
        Some(TrackedFile { files, file })
    }

    pub(crate) fn current_file(&self) -> Option<(PathBuf, u64, u64)> {
        let files = self
            .tracking
            .get()?
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let file = files.last()?;
        let sent = file.transferred.load(Relaxed);
        Some((file.source.clone(), sent, file.size.load(Relaxed).max(sent)))
    }
}

struct ActiveFile {
    source: PathBuf,
    transferred: AtomicU64,
    size: AtomicU64,
}

pub(crate) struct TrackedFile<'a> {
    files: &'a Mutex<Vec<Arc<ActiveFile>>>,
    file: Arc<ActiveFile>,
}

impl TrackedFile<'_> {
    pub(crate) fn observe(&self, sent: u64, size: u64) {
        // CopyFile2 provides cumulative counts across all streams of one file.
        self.file.size.fetch_max(size, Relaxed);
        self.file.transferred.fetch_max(sent, Relaxed);
    }
}

impl Drop for TrackedFile<'_> {
    fn drop(&mut self) {
        // A concurrent copy can even have the same source path.
        self.files
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .retain(|active| !Arc::ptr_eq(active, &self.file));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{sync::mpsc, thread};

    #[test]
    fn tracking_is_optional_and_retires_only_its_own_transfer() {
        let state = Progress::default();
        let source = Path::new("a.bin");
        assert!(state.track(source).is_none());
        state.enable_tracking();
        let first = state.track(source).unwrap();
        first.observe(40, 80);
        let second = state.track(Path::new("b.bin")).unwrap();
        second.observe(8, 12);
        first.observe(60, 80);
        assert_eq!(state.current_file(), Some(("b.bin".into(), 8, 12)));
        drop(second);
        assert_eq!(state.current_file(), Some((source.to_owned(), 60, 80)));

        let third = state.track(source).unwrap();
        third.observe(20, 80);
        drop(first);
        assert_eq!(state.current_file(), Some((source.to_owned(), 20, 80)));
        drop(third);
        assert_eq!(state.current_file(), None);
        assert!(!state.totals_known.load(Relaxed));
        assert_eq!(state.total_files.load(Relaxed), 0);
        assert_eq!(state.total_bytes.load(Relaxed), 0);
    }

    #[test]
    fn paused_workers_wake_on_resume_cancel_or_console_interrupt() {
        for (resume, console) in [(true, false), (false, false), (false, true)] {
            let state = Arc::new(Progress::default());
            state.set_paused(true);
            assert!(state.is_paused());
            let (entered, ready) = mpsc::channel();
            let (finished, done) = mpsc::channel();
            let workers = [(); 2].map(|_| {
                let state = Arc::clone(&state);
                let entered = entered.clone();
                let finished = finished.clone();
                thread::spawn(move || {
                    entered.send(()).unwrap();
                    finished.send(state.check()).unwrap();
                })
            });
            let timeout = Duration::from_secs(5);
            for _ in &workers {
                ready.recv_timeout(timeout).unwrap();
            }
            assert!(matches!(
                done.recv_timeout(Duration::from_millis(20)),
                Err(mpsc::RecvTimeoutError::Timeout)
            ));
            if resume {
                state.set_paused(false);
            } else if console {
                state.cancelled.store(true, Relaxed);
            } else {
                state.cancel();
            }
            for _ in &workers {
                let result = done.recv_timeout(timeout).unwrap();
                if resume {
                    result.unwrap();
                } else {
                    assert_eq!(result.unwrap_err().kind(), io::ErrorKind::Interrupted);
                }
            }
            for worker in workers {
                worker.join().unwrap();
            }
            if !resume {
                state.set_paused(true);
            }
            assert!(!state.is_paused());
            assert_eq!(state.check().is_ok(), resume);
        }
    }
}
