use std::{
    collections::BTreeMap,
    io,
    path::{Path, PathBuf},
    sync::{
        Arc, Condvar, Mutex, OnceLock, PoisonError,
        atomic::{
            AtomicBool, AtomicU64,
            Ordering::{Acquire, Relaxed, Release},
        },
    },
    time::{Duration, Instant},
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
    pub verifying: AtomicU64,
    pub verified_bytes: AtomicU64,
    pub verify_bytes: AtomicU64,
    pub(crate) retry: Mutex<BTreeMap<PathBuf, super::retry::Retry>>,
    paused: AtomicBool,
    pause_lock: Mutex<()>,
    resumed: Condvar,
    tracking: OnceLock<Mutex<Vec<Arc<ActiveFile>>>>,
    downloads: Mutex<Downloads>,
    checks: Mutex<Downloads>,
    links: Mutex<Vec<PathBuf>>,
    failures: Mutex<Vec<io::Error>>,
}

impl Progress {
    pub(crate) fn skip_link(&self, path: PathBuf) {
        self.links
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(path);
    }

    pub(crate) fn fail(&self, error: io::Error) {
        self.failures
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(error);
    }

    pub(crate) fn skip_failure(
        &self,
        source: &Path,
        target: &Path,
        error: io::Error,
    ) -> io::Result<()> {
        use io::ErrorKind::*;
        let reachable = |path: &Path| {
            path.parent()
                .is_some_and(|parent| std::fs::symlink_metadata(parent).is_ok())
        };
        if matches!(
            error.kind(),
            Interrupted
                | StorageFull
                | AlreadyExists
                | InvalidData
                | InvalidInput
                | Unsupported
                | Other
        ) || !reachable(source)
            || !reachable(target)
        {
            return Err(error);
        }
        self.fail(error);
        Ok(())
    }

    pub(crate) fn report(&self, result: io::Result<()>) -> io::Result<()> {
        let failures = self.failures.lock().unwrap_or_else(PoisonError::into_inner);
        let links = self.links.lock().unwrap_or_else(PoisonError::into_inner);
        let listed = failures.len() as u64;
        let stopped = matches!(&result, Err(e) if e.kind() != io::ErrorKind::Interrupted);
        let linked = result.is_ok() && listed == 0 && !links.is_empty();
        self.failed
            .fetch_add(listed + u64::from(stopped || linked), Relaxed);
        let kind = match (&result, failures.first()) {
            (Err(e), _) => e.kind(),
            (Ok(()), Some(e)) => e.kind(),
            (Ok(()), None) if links.is_empty() => return Ok(()),
            _ => io::ErrorKind::Unsupported,
        };
        if failures.is_empty() && result.is_err() {
            return result;
        }
        let mut parts = Vec::new();
        if let Err(e) = &result {
            parts.push(e.to_string());
        }
        let list = |mut message: String, items: Vec<String>, total: usize| {
            for item in items {
                message.push('\n');
                message.push_str(&item);
            }
            if total > 10 {
                message.push_str(&format!("\n외 {}개", total - 10));
            }
            message
        };
        if !failures.is_empty() {
            parts.push(list(
                format!("{}개 항목을 처리하지 못했습니다.", failures.len()),
                failures.iter().take(10).map(ToString::to_string).collect(),
                failures.len(),
            ));
        }
        if !links.is_empty() {
            parts.push(list(
                format!(
                    "{}링크 {}개는 원본에 남겼습니다. 필요한 링크는 탐색기에서 처리하세요.",
                    if linked {
                        "나머지 항목은 처리했고 "
                    } else {
                        ""
                    },
                    links.len()
                ),
                links
                    .iter()
                    .take(10)
                    .map(|p| p.display().to_string())
                    .collect(),
                links.len(),
            ));
        }
        Err(io::Error::new(kind, parts.join("\n")))
    }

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
        for clock in [&self.downloads, &self.checks] {
            clock
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .set_running(!paused && !self.cancelled.load(Acquire));
        }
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

    // Hydration runs serially, before the source enters the copy engine.
    // Downloaded ranges are local source data, never bytes written to a target.
    pub(crate) fn begin_download(&self, source: &Path, total: u64) -> Download<'_> {
        self.begin(&self.downloads, source, total)
    }

    pub(crate) fn begin_check(&self, source: &Path, total: u64) -> Download<'_> {
        self.begin(&self.checks, source, total)
    }

    fn begin<'a>(&self, clock: &'a Mutex<Downloads>, source: &Path, total: u64) -> Download<'a> {
        let mut active = clock.lock().unwrap_or_else(PoisonError::into_inner);
        debug_assert!(active.file.is_none());
        active.file = Some((source.to_owned(), 0, total));
        active.set_running(!self.is_paused() && !self.cancelled.load(Acquire));
        Download(clock)
    }

    pub(crate) fn checking(&self) -> (Option<(PathBuf, u64, u64)>, Duration) {
        let checks = self.checks.lock().unwrap_or_else(PoisonError::into_inner);
        (checks.file.clone(), checks.total_elapsed())
    }

    pub(crate) fn download(&self) -> Option<(PathBuf, u64, u64)> {
        self.downloads
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .file
            .clone()
    }

    pub(crate) fn download_elapsed(&self) -> Duration {
        let downloads = self
            .downloads
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        downloads.total_elapsed()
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

#[derive(Default)]
struct Downloads {
    file: Option<(PathBuf, u64, u64)>,
    since: Option<Instant>,
    elapsed: Duration,
}

impl Downloads {
    fn total_elapsed(&self) -> Duration {
        self.elapsed + self.since.map_or(Duration::ZERO, |t| t.elapsed())
    }

    fn set_running(&mut self, running: bool) {
        if let Some(since) = self.since.take() {
            self.elapsed += since.elapsed();
        }
        if running && self.file.is_some() {
            self.since = Some(Instant::now());
        }
    }
}

#[must_use]
pub(crate) struct Download<'a>(&'a Mutex<Downloads>);

impl Download<'_> {
    pub(crate) fn update(&self, completed: u64) {
        let mut downloads = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some((_, present, total)) = &mut downloads.file {
            *present = completed.min(*total);
        }
    }
}

impl Drop for Download<'_> {
    fn drop(&mut self) {
        let mut downloads = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        downloads.set_running(false);
        downloads.file = None;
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
    fn download_does_not_change_copy_counts_and_clears_on_cancel() {
        let state = Progress::default();
        let path = Path::new("test.bin");
        state.commit(20, 0);
        {
            let download = state.begin_download(path, 100);
            assert_eq!(state.download(), Some((path.into(), 0, 100)));
            download.update(60);
            assert_eq!(state.download(), Some((path.into(), 60, 100)));
            state.set_paused(true);
            let paused = state.download_elapsed();
            assert_eq!(state.download_elapsed(), paused);
            state.set_paused(false);
            download.update(u64::MAX);
            assert_eq!(state.download(), Some((path.into(), 100, 100)));
            state.cancel();
            assert_eq!(
                state.check().unwrap_err().kind(),
                io::ErrorKind::Interrupted
            );
        }
        assert_eq!(state.download(), None);
        assert_eq!(state.byte_counts(), (20, 0));
        assert_eq!(state.files.load(Relaxed), 1);
        assert!(state.current_file().is_none());
    }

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
