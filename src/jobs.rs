//! One FIFO worker per queue. The UI polls snapshots and replies to individual
//! conflicts without executing filesystem work or joining a running copy.
use crate::{
    copy::{Progress, retry::Retry},
    transfer::{self, Conflict, Decision, Request},
};
use std::{
    fs::File,
    io::{self, BufWriter, Write},
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex,
        atomic::{
            AtomicBool,
            Ordering::{Acquire, Relaxed, Release},
        },
        mpsc,
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

pub type JobId = u64;

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum Status {
    #[default]
    Queued,
    Running,
    Paused,
    Waiting,
    Cancelling,
    Cancelled,
    Failed,
    Completed,
}

impl Status {
    pub fn is_finished(self) -> bool {
        matches!(self, Self::Cancelled | Self::Failed | Self::Completed)
    }
}

#[derive(Clone, Debug)]
pub struct Snapshot {
    pub id: JobId,
    pub identifying: bool,
    pub request: Arc<Request>,
    pub status: Status,
    /// Reply with the same job ID and token. Each prompt gets a new token.
    pub conflict: Option<(u64, Conflict)>,
    pub files: u64,
    pub bytes: u64,
    pub current_bytes: u64,
    pub verifying: bool,
    pub checking: Option<(PathBuf, u64, u64)>,
    pub total_files: u64,
    pub total_bytes: u64,
    pub skipped: u64,
    pub skipped_bytes: u64,
    pub failed: u64,
    pub totals_known: bool,
    pub current_file: Option<(PathBuf, u64, u64)>,
    pub has_onedrive_source: bool,
    /// Source, logical bytes available locally, and file size during hydration.
    pub download: Option<(PathBuf, u64, u64)>,
    pub download_elapsed: Duration,
    /// Copy rates exclude time spent downloading the source.
    pub speed: f64,
    pub average_speed: f64,
    pub elapsed: Duration,
    pub eta: Option<Duration>,
    pub error: Option<String>,
    pub retryable: bool,
}

#[derive(Clone, Copy, Default)]
struct Checks {
    done: u64,
    total: u64,
    active: bool,
    alone: Duration,
}

#[derive(Default)]
struct Meter {
    running_since: Option<Instant>,
    accumulated: Duration,
    sample_at: Duration,
    sample_bytes: u64,
    speed: f64,
    polled: Duration,
    verifying: Duration,
}

impl Meter {
    fn elapsed(&self, now: Instant) -> Duration {
        self.accumulated + self.running_since.map_or(Duration::ZERO, |t| now - t)
    }

    fn set_running(&mut self, running: bool, now: Instant, bytes: u64, downloading: Duration) {
        self.accumulated = self.elapsed(now);
        self.running_since = running.then_some(now);
        self.sample_at = self.accumulated.saturating_sub(downloading);
        self.sample_bytes = bytes;
        self.speed = 0.;
    }

    fn rates(
        &mut self,
        now: Instant,
        bytes: u64,
        total: Option<u64>,
        checks: Checks,
        downloading: Duration,
    ) -> (Duration, f64, f64, Option<Duration>) {
        let elapsed = self.elapsed(now);
        let copying = elapsed.saturating_sub(downloading);
        if checks.active {
            self.verifying += copying.saturating_sub(self.polled);
        }
        self.polled = copying;
        let sampling = copying.saturating_sub(checks.alone);
        let interval = sampling.saturating_sub(self.sample_at);
        if self.running_since.is_some() && interval >= Duration::from_millis(250) {
            // The engine retires in-flight bytes just before publication.
            // A poll between the two counter updates must not underflow.
            self.speed = bytes.saturating_sub(self.sample_bytes) as f64 / interval.as_secs_f64();
            self.sample_at = sampling;
            self.sample_bytes = self.sample_bytes.max(bytes);
        }
        let average = if copying.is_zero() {
            0.
        } else {
            bytes as f64 / copying.as_secs_f64()
        };
        let eta = total
            .filter(|_| self.running_since.is_some() && average > 0.)
            .and_then(|n| {
                let left = n.saturating_sub(bytes);
                let unchecked = checks.total.saturating_sub(checks.done);
                if left == 0 && unchecked == 0 {
                    return None;
                }
                let pace = |done: u64, time: Duration, other: f64| {
                    if done == 0 || time < Duration::from_secs(1) {
                        other
                    } else {
                        time.as_secs_f64() / done as f64
                    }
                };
                let copy = pace(bytes, copying.saturating_sub(self.verifying), 1. / average);
                let check = pace(checks.done, self.verifying, copy);
                Duration::try_from_secs_f64(left as f64 * copy + unchecked as f64 * check).ok()
            });
        (elapsed, self.speed, average, eta)
    }
}

struct Prompt {
    conflict: Conflict,
    reply: mpsc::Sender<Decision>,
}

#[derive(Default)]
struct State {
    status: Status,
    has_onedrive_source: bool,
    started: bool,
    admitted: bool,
    retried: bool,
    token: u64,
    prompt: Option<Prompt>,
    meter: Meter,
    error: Option<String>,
}

impl State {
    fn transition(&mut self, next: Status, progress: &Progress) {
        let (bytes, current) = progress.byte_counts();
        let transferred = bytes.saturating_add(current);
        self.meter.set_running(
            next == Status::Running,
            Instant::now(),
            transferred,
            progress.download_elapsed() + progress.checking().1,
        );
        self.status = next;
        if next.is_finished() || next == Status::Cancelling {
            // On cancellation this disconnects the conflict waiter immediately.
            self.prompt = None;
        }
    }
}

fn retry_request(request: &Request, retry: &[Retry]) -> Request {
    Request {
        sources: retry.iter().map(|r| r.source.clone()).collect(),
        destination: retry[0].destination.clone(),
        policy: if retry.iter().any(Retry::needs_consent) {
            transfer::Policy::Ask
        } else {
            transfer::Policy::Refuse
        },
        ..request.clone()
    }
}

struct Job {
    id: JobId,
    request: Arc<Request>,
    progress: Progress,
    retry: Vec<Retry>,
    state: Mutex<State>,
}

impl Job {
    fn execute(
        &self,
        selection: &transfer::Selection,
        mut changed: impl FnMut(transfer::Change<'_>),
    ) {
        {
            let mut state = self.state.lock().unwrap();
            if state.status.is_finished() {
                return;
            }
            state.started = true;
            if state.status == Status::Queued {
                state.transition(Status::Running, &self.progress);
            }
        }
        // Never hold the state lock across pause, I/O, or a user decision.
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            self.progress.check()?;
            if self.retry.len() > 1 {
                return self.retry_each(&mut changed);
            }
            let result = transfer::run_resolved(
                &self.request,
                &self.progress,
                self.retry.first(),
                Some(selection),
                self,
                &mut changed,
            );
            if let (Err(error), Some(retry)) = (&result, self.retry.first()) {
                self.keep_retry(retry, error);
            }
            result
        }))
        .unwrap_or_else(|_| {
            Err(io::Error::other(
                "작업이 예기치 않게 중단되었습니다. 원본과 대상을 확인하세요.",
            ))
        });
        self.finish(result);
    }

    fn retry_each(&self, changed: &mut impl FnMut(transfer::Change<'_>)) -> io::Result<()> {
        let mut failures = Vec::new();
        let mut result = Ok(());
        for retry in &self.retry {
            let request = retry_request(&self.request, std::slice::from_ref(retry));
            match transfer::run_resolved(
                &request,
                &self.progress,
                Some(retry),
                None,
                self,
                &mut *changed,
            ) {
                Ok(()) => {}
                Err(error) if error.kind() == io::ErrorKind::Interrupted => {
                    result = Err(error);
                    break;
                }
                Err(error) => {
                    self.keep_retry(retry, &error);
                    failures.push(error);
                }
            }
        }
        let failed = self.progress.failed.load(Relaxed);
        for error in failures {
            self.progress.fail(error);
        }
        let result = self.progress.report(result);
        self.progress.failed.store(failed, Relaxed);
        result
    }

    fn keep_retry(&self, retry: &Retry, error: &io::Error) {
        if self.request.operation == transfer::Operation::Copy
            && !retry.needs_consent()
            && !matches!(
                error.kind(),
                io::ErrorKind::Interrupted | io::ErrorKind::InvalidData
            )
        {
            self.progress.keep_retry(retry.clone());
        }
    }

    fn finish(&self, result: io::Result<()>) {
        let mut state = self.state.lock().unwrap();
        if state.status == Status::Cancelled {
            return;
        }
        // A late cancel cannot undo an already successful final publication.
        let status = match result {
            Ok(()) if self.progress.failed.load(Relaxed) == 0 => Status::Completed,
            Ok(()) => {
                state.error = Some("일부 항목을 처리하지 못했습니다.".into());
                Status::Failed
            }
            Err(e) => {
                state.error = Some(e.to_string());
                if e.kind() == io::ErrorKind::Interrupted {
                    Status::Cancelled
                } else {
                    Status::Failed
                }
            }
        };
        state.transition(status, &self.progress);
    }

    fn cancel(&self) -> bool {
        let mut state = self.state.lock().unwrap();
        if state.status.is_finished() || state.status == Status::Cancelling {
            return false;
        }
        let status = if state.started {
            Status::Cancelling
        } else {
            Status::Cancelled
        };
        state.transition(status, &self.progress);
        self.progress.cancel();
        true
    }

    fn snapshot(&self) -> Snapshot {
        let mut state = self.state.lock().unwrap();
        let progress = &self.progress;
        let (bytes, current_bytes) = progress.byte_counts();
        let totals_known = progress.totals_known.load(Acquire);
        let total_bytes = progress.total_bytes.load(Relaxed);
        let skipped_bytes = progress.skipped_bytes.load(Relaxed);
        let download = progress.download();
        let download_elapsed = progress.download_elapsed();
        let verifying = progress.verifying.load(Relaxed) != 0;
        let (checking, alone) = progress.checking();
        let (elapsed, speed, average_speed, eta) = state.meter.rates(
            Instant::now(),
            bytes.saturating_add(current_bytes),
            (totals_known && download.is_none())
                .then_some(total_bytes.saturating_sub(skipped_bytes)),
            Checks {
                done: progress.verified_bytes.load(Relaxed),
                total: progress.verify_bytes.load(Relaxed),
                active: verifying,
                alone,
            },
            download_elapsed,
        );
        Snapshot {
            id: self.id,
            identifying: !state.admitted && state.status == Status::Queued,
            request: self.request.clone(),
            status: state.status,
            conflict: state
                .prompt
                .as_ref()
                .map(|p| (state.token, p.conflict.clone())),
            files: progress.files.load(Relaxed),
            bytes,
            current_bytes,
            verifying,
            checking,
            total_files: progress.total_files.load(Relaxed),
            total_bytes,
            totals_known,
            skipped: progress.skipped.load(Relaxed),
            skipped_bytes,
            failed: progress
                .failed
                .load(Relaxed)
                .max(u64::from(state.status == Status::Failed)),
            current_file: if state.status.is_finished() {
                None
            } else {
                progress.current_file()
            },
            has_onedrive_source: state.has_onedrive_source,
            speed: if download.is_some() { 0. } else { speed },
            download,
            download_elapsed,
            average_speed,
            elapsed,
            eta,
            error: state.error.clone(),
            retryable: state.status == Status::Failed
                && !state.retried
                && !progress.retry.lock().unwrap().is_empty(),
        }
    }
}

impl transfer::Resolver for &Job {
    fn ask(&mut self, conflict: &Conflict) -> io::Result<transfer::Reply> {
        let interrupted = || io::Error::new(io::ErrorKind::Interrupted, "작업을 취소했습니다.");
        loop {
            self.progress.check()?;
            let mut state = self.state.lock().unwrap();
            match state.status {
                Status::Paused => continue, // paused between check and lock
                Status::Running => {}
                _ => return Err(interrupted()),
            }
            let (reply, response) = mpsc::channel();
            state.token += 1;
            state.prompt = Some(Prompt {
                conflict: conflict.clone(),
                reply,
            });
            return Ok(transfer::Reply::Pending(response));
        }
    }

    fn idle(&self) {
        let mut state = self.state.lock().unwrap();
        // An answer or cancellation can race the final poll.
        if state.prompt.is_some() && state.status == Status::Running {
            state.transition(Status::Waiting, &self.progress);
        }
    }
}

pub struct Queue {
    jobs: Vec<Arc<Job>>,
    sender: Option<mpsc::Sender<Arc<Job>>>,
    closing: Arc<AtomicBool>,
    worker: Option<JoinHandle<()>>,
    admission: Option<JoinHandle<()>>,
}

impl Queue {
    // Each job owns its observer, including the final flush on errors and cancellation.
    pub fn new<C: FnMut(transfer::Change<'_>)>(
        observer: impl Fn() -> C + Send + 'static,
    ) -> io::Result<Self> {
        let (sender, pending) = mpsc::channel::<Arc<Job>>();
        let (prepared, receiver) = mpsc::channel::<(Arc<Job>, transfer::Selection)>();
        let closing = Arc::new(AtomicBool::new(false));
        let stopped = Arc::clone(&closing);
        // Do not query even a single network path on the GUI thread. This
        // worker only identifies explicitly selected items, never their trees.
        let admission = thread::Builder::new()
            .name("blink-selection".into())
            .spawn(move || {
                for job in pending {
                    if stopped.load(Acquire) {
                        break;
                    }
                    if job.progress.cancelled.load(Acquire) {
                        continue;
                    }
                    let result = if job.retry.len() > 1 {
                        let request = Request {
                            sources: Vec::new(),
                            ..job.request.as_ref().clone()
                        };
                        transfer::capture(&request, &job.progress)
                    } else {
                        transfer::capture(&job.request, &job.progress)
                    };
                    let has_onedrive_source = result.is_ok()
                        && job
                            .request
                            .sources
                            .iter()
                            .any(|path| crate::cloud::in_onedrive(path));
                    {
                        let mut state = job.state.lock().unwrap();
                        if state.status.is_finished() {
                            continue;
                        }
                        state.admitted = true;
                        state.has_onedrive_source = has_onedrive_source;
                    }
                    match result {
                        Err(e) => job.finish(Err(e)),
                        Ok(selection) => {
                            if prepared.send((job, selection)).is_err() {
                                break;
                            }
                        }
                    }
                }
            })?;
        let stopped = Arc::clone(&closing);
        let worker = thread::Builder::new()
            .name("blink-jobs".into())
            .spawn(move || {
                for (job, selection) in receiver {
                    if stopped.load(Acquire) {
                        break;
                    }
                    job.execute(&selection, observer());
                }
            })?;
        Ok(Self {
            jobs: Vec::new(),
            sender: Some(sender),
            closing,
            worker: Some(worker),
            admission: Some(admission),
        })
    }

    pub fn enqueue(&mut self, request: Request) -> JobId {
        self.schedule(request, Vec::new())
    }

    fn schedule(&mut self, request: Request, retry: Vec<Retry>) -> JobId {
        let id = self.jobs.len() as u64 + 1;
        let job = Arc::new(Job {
            id,
            request: Arc::new(request),
            retry,
            progress: Progress::default(),
            state: Mutex::default(),
        });
        job.progress.enable_tracking();
        if self.sender.as_ref().unwrap().send(job.clone()).is_err() {
            job.finish(Err(io::Error::other("작업 스레드가 종료되었습니다.")));
        }
        self.jobs.push(job);
        id
    }

    fn job(&self, id: JobId) -> Option<&Job> {
        self.jobs.get(id.checked_sub(1)? as usize).map(Arc::as_ref)
    }

    pub fn snapshot(&self, id: JobId) -> Option<Snapshot> {
        self.job(id).map(Job::snapshot)
    }

    pub fn snapshots(&self) -> Vec<Snapshot> {
        self.jobs.iter().map(|job| job.snapshot()).collect()
    }

    pub fn retry(&mut self, id: JobId) -> io::Result<JobId> {
        let invalid = || io::Error::other("이 작업에는 안전하게 재시도할 파일이 없습니다.");
        let job = self.job(id).ok_or_else(invalid)?;
        let mut state = job.state.lock().unwrap();
        if state.status != Status::Failed || state.retried {
            return Err(invalid());
        }
        let retry: Vec<_> = job
            .progress
            .retry
            .lock()
            .unwrap()
            .values()
            .cloned()
            .collect();
        if retry.is_empty() {
            return Err(invalid());
        }
        let request = retry_request(&job.request, &retry);
        state.retried = true;
        drop(state);
        Ok(self.schedule(request, retry))
    }

    pub fn set_paused(&self, id: JobId, paused: bool) -> bool {
        let Some(job) = self.job(id) else {
            return false;
        };
        let mut state = job.state.lock().unwrap();
        if !matches!(
            state.status,
            Status::Queued | Status::Running | Status::Paused
        ) {
            return false;
        }
        if job.progress.is_paused() != paused {
            job.progress.set_paused(paused);
            let next = if paused {
                Status::Paused
            } else if state.started {
                Status::Running
            } else {
                Status::Queued
            };
            state.transition(next, &job.progress);
        }
        true
    }

    pub fn cancel(&self, id: JobId) -> bool {
        self.job(id).is_some_and(Job::cancel)
    }

    pub fn decide(&self, id: JobId, token: u64, decision: Decision) -> bool {
        let Some(job) = self.job(id) else {
            return false;
        };
        let mut state = job.state.lock().unwrap();
        if state.token != token || job.progress.cancelled.load(Relaxed) {
            return false;
        }
        let Some(prompt) = state.prompt.take() else {
            return false;
        };
        let sent = prompt.reply.send(decision).is_ok();
        if state.status == Status::Waiting {
            state.transition(Status::Running, &job.progress);
        }
        sent
    }

    /// Export only on explicit request. Debug escaping keeps path and error
    /// text on a single line even when they contain tabs or line breaks.
    pub fn save_history(&self, path: &Path) -> io::Result<()> {
        let mut out = BufWriter::new(File::create_new(path)?);
        writeln!(
            out,
            "id\toperation\tstatus\tfiles\tbytes\tskipped\tfailed\telapsed_ms\tsources\tdestination\terror"
        )?;
        for s in self
            .snapshots()
            .into_iter()
            .filter(|s| s.status.is_finished())
        {
            writeln!(
                out,
                "{}\t{:?}\t{:?}\t{}\t{}\t{}\t{}\t{}\t{:?}\t{:?}\t{:?}",
                s.id,
                s.request.operation,
                s.status,
                s.files,
                s.bytes,
                s.skipped,
                s.failed,
                s.elapsed.as_millis(),
                s.request.sources,
                s.request.destination,
                s.error.as_deref().unwrap_or("")
            )?;
        }
        out.flush()
    }
}

impl Drop for Queue {
    fn drop(&mut self) {
        // Do not start another job while cancelling the active one.
        self.closing.store(true, Release);
        for job in &self.jobs {
            job.cancel();
        }
        drop(self.sender.take());
        if let Some(worker) = self.admission.take() {
            let _ = worker.join();
        }
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

#[cfg(test)]
mod volume_tests;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::transfer::{Operation, Policy};
    use std::{
        fs,
        hash::{BuildHasher, RandomState},
    };

    const TIMEOUT: Duration = Duration::from_secs(10);

    fn test_queue() -> Queue {
        Queue::new(|| |_: transfer::Change<'_>| {}).unwrap()
    }

    #[test]
    fn speed_and_eta_count_only_active_time() {
        let mut meter = Meter::default();
        let start = Instant::now();
        let t = |seconds| start + Duration::from_secs(seconds);
        let (idle, local) = (Checks::default(), Duration::ZERO);
        meter.set_running(true, start, 0, local);
        assert_eq!(meter.rates(t(1), 100, None, idle, local).3, None);
        assert_eq!(
            meter.rates(t(2), 200, Some(600), idle, local),
            (
                Duration::from_secs(2),
                100.,
                100.,
                Some(Duration::from_secs(4))
            )
        );
        meter.set_running(false, t(2), 200, local);
        assert_eq!(
            meter.rates(t(100), 200, Some(600), idle, local),
            (Duration::from_secs(2), 0., 100., None)
        );
        meter.set_running(true, t(100), 200, local);
        assert_eq!(
            meter.rates(t(101), 400, Some(600), idle, local),
            (
                Duration::from_secs(3),
                200.,
                400. / 3.,
                Some(Duration::from_millis(1500))
            )
        );
        assert_eq!(meter.rates(t(102), 300, Some(600), idle, local).1, 0.);
        assert_eq!(meter.rates(t(103), 600, Some(600), idle, local).3, None);
    }

    #[test]
    fn eta_includes_verification_at_its_own_speed() {
        let mut meter = Meter::default();
        let start = Instant::now();
        let mut eta = |seconds, bytes, done, active| {
            let checks = Checks {
                done,
                total: 400,
                active,
                alone: Duration::ZERO,
            };
            let now = start + Duration::from_secs(seconds);
            meter.set_running(true, now, bytes, Duration::ZERO);
            meter
                .rates(now, bytes, Some(400), checks, Duration::ZERO)
                .3
                .map(|time| time.as_secs_f64().round())
        };
        assert_eq!(eta(0, 0, 0, false), None);
        assert_eq!(eta(2, 200, 0, false), Some(6.));
        assert_eq!(eta(3, 200, 200, true), Some(3.));
        assert_eq!(eta(5, 400, 200, false), Some(1.));
        assert_eq!(eta(6, 400, 400, true), None);
    }

    #[test]
    fn verification_time_does_not_lower_the_copy_speed() {
        let mut meter = Meter::default();
        let start = Instant::now();
        meter.set_running(true, start, 0, Duration::ZERO);
        let mut speed = |seconds, bytes, alone| {
            let checks = Checks {
                alone: Duration::from_secs(alone),
                ..Checks::default()
            };
            let now = start + Duration::from_secs(seconds);
            meter.rates(now, bytes, None, checks, Duration::ZERO).1
        };
        assert_eq!(speed(1, 100, 0), 100.);
        assert_eq!(speed(4, 100, 3), 100.);
        assert_eq!(speed(5, 200, 3), 100.);
        assert_eq!(speed(6, 200, 3), 0.);
    }

    #[test]
    fn download_time_counts_toward_elapsed_but_never_copy_speed() {
        let mut meter = Meter::default();
        let start = Instant::now();
        let t = |seconds| start + Duration::from_secs(seconds);
        meter.set_running(true, start, 0, Duration::ZERO);
        meter.rates(t(1), 100, Some(500), Checks::default(), Duration::ZERO);
        let hydration = Duration::from_secs(30);
        assert_eq!(
            meter.rates(t(32), 300, Some(500), Checks::default(), hydration),
            (
                Duration::from_secs(32),
                200.,
                150.,
                Some(Duration::from_secs_f64(200. / 150.))
            )
        );
    }

    struct Fixture(PathBuf);

    impl Fixture {
        fn new() -> Self {
            let nonce = RandomState::new().hash_one(std::process::id());
            let path = std::env::temp_dir().join(format!("blink-jobs-{nonce:016x}"));
            fs::create_dir(&path).unwrap();
            let scratch = Self(path);
            fs::create_dir(scratch.0.join("dest")).unwrap();
            for name in ["one", "two", "new"] {
                fs::write(scratch.0.join(name), b"input").unwrap();
                if name != "new" {
                    fs::write(scratch.0.join("dest").join(name), b"keep").unwrap();
                }
            }
            scratch
        }

        fn request(&self, names: &[&str]) -> Request {
            Request {
                sources: names.iter().map(|name| self.0.join(name)).collect(),
                destination: self.0.join("dest"),
                operation: Operation::Copy,
                policy: Policy::Ask,
                verify: false,
            }
        }
    }

    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn wait(queue: &Queue, id: JobId, expected: Status) -> Snapshot {
        let deadline = Instant::now() + TIMEOUT;
        loop {
            let snapshot = queue.snapshot(id).unwrap();
            if snapshot.status == expected {
                return snapshot;
            }
            assert!(
                !snapshot.status.is_finished() && Instant::now() < deadline,
                "expected {expected:?}, got {snapshot:?}"
            );
            thread::sleep(Duration::from_millis(5));
        }
    }

    #[test]
    fn a_visible_prompt_does_not_stop_the_worker_or_reset_the_meter() {
        let dir = Fixture::new();
        let (tx, rx) = mpsc::channel();
        let (resume, gate) = mpsc::channel();
        let gate = Arc::new(Mutex::new(gate));
        let mut queue = Queue::new(move || {
            let gate = gate.clone();
            let tx = tx.clone();
            move |event| {
                if let transfer::Change::Published { target, .. } = event
                    && target.ends_with("new")
                {
                    tx.send(()).unwrap();
                    gate.lock().unwrap().recv_timeout(TIMEOUT).unwrap();
                }
            }
        })
        .unwrap();
        let id = queue.enqueue(dir.request(&["one", "two", "new"]));
        rx.recv_timeout(TIMEOUT).unwrap();
        let s = queue.snapshot(id).unwrap();
        assert_eq!(
            (s.status, s.files, s.bytes, s.total_files),
            (Status::Running, 1, 5, 3)
        );
        assert_eq!(fs::read(dir.0.join("dest/new")).unwrap(), b"input");
        let (token, c) = s.conflict.unwrap();
        assert!(c.source.ends_with("one"));
        assert!(fs::write(&c.source, b"edit").is_err());
        assert!(fs::write(&c.target, b"edit").is_err());
        assert!(queue.set_paused(id, true));
        assert_eq!(queue.snapshot(id).unwrap().conflict.unwrap().0, token);
        assert!(queue.decide(
            id,
            token,
            Decision {
                action: Policy::Overwrite,
                all: false
            }
        ));
        assert_eq!(queue.snapshot(id).unwrap().status, Status::Paused);
        resume.send(()).unwrap();
        assert!(queue.set_paused(id, false));
        let s = wait(&queue, id, Status::Waiting);
        assert_eq!((s.files, s.bytes), (2, 10));
        let (next, c) = s.conflict.unwrap();
        assert!(c.source.ends_with("two"));
        assert!(queue.decide(
            id,
            next,
            Decision {
                action: Policy::Skip,
                all: false
            }
        ));
        let s = wait(&queue, id, Status::Completed);
        assert_eq!((s.files, s.skipped, s.skipped_bytes), (2, 1, 5));
        assert_eq!(fs::read(dir.0.join("dest/one")).unwrap(), b"input");
        assert_eq!(fs::read(dir.0.join("dest/two")).unwrap(), b"keep");
    }

    #[test]
    fn non_destructive_answers_survive_a_changed_or_vanished_target() {
        for action in [Policy::Skip, Policy::KeepBoth] {
            let dir = Fixture::new();
            let mut queue = test_queue();
            let id = queue.enqueue(dir.request(&["one", "two", "new"]));
            let (token, _) = wait(&queue, id, Status::Waiting).conflict.unwrap();
            fs::rename(dir.0.join("dest/one"), dir.0.join("old")).unwrap();
            fs::write(dir.0.join("dest/two"), b"changed").unwrap();
            assert!(queue.decide(id, token, Decision { action, all: true }));
            let done = wait(&queue, id, Status::Completed);
            assert_eq!(done.files + done.skipped, 3);
            assert!(!dir.0.join("dest/one").exists());
            assert_eq!(fs::read(dir.0.join("dest/two")).unwrap(), b"changed");
            assert_eq!(fs::read(dir.0.join("old")).unwrap(), b"keep");
            for name in ["one (2)", "two (2)"] {
                assert_eq!(
                    dir.0.join("dest").join(name).exists(),
                    action == Policy::KeepBoth
                );
            }
        }
    }

    #[test]
    fn deferred_conflicts_recheck_both_paths_before_overwrite_all() {
        for changed in ["one", "dest/one", "two", "dest/two"] {
            let dir = Fixture::new();
            let mut queue = test_queue();
            let id = queue.enqueue(dir.request(&["one", "two", "new"]));
            let s = wait(&queue, id, Status::Waiting);
            assert_eq!(s.files, 1);
            let path = dir.0.join(changed);
            fs::rename(&path, dir.0.join("old")).unwrap();
            fs::write(&path, b"new object").unwrap();
            assert!(queue.decide(
                id,
                s.conflict.unwrap().0,
                Decision {
                    action: Policy::Overwrite,
                    all: true
                }
            ));
            if changed == "dest/two" {
                let (token, c) = wait(&queue, id, Status::Waiting).conflict.unwrap();
                assert!(c.protected.is_some());
                assert!(queue.decide(
                    id,
                    token,
                    Decision {
                        action: Policy::Skip,
                        all: false
                    }
                ));
                assert_eq!(wait(&queue, id, Status::Completed).skipped, 1);
            } else {
                assert!(wait(&queue, id, Status::Failed).conflict.is_none());
            }
            assert_eq!(fs::read(&path).unwrap(), b"new object");
            assert_eq!(fs::read(dir.0.join("dest/new")).unwrap(), b"input");
        }
    }

    #[test]
    fn merged_folder_processes_siblings_before_a_child_decision_and_keeps_skipped_sources() {
        for operation in [Operation::Copy, Operation::Move] {
            let dir = Fixture::new();
            for name in ["tree", "dest/tree"] {
                fs::create_dir(dir.0.join(name)).unwrap();
                fs::write(dir.0.join(name).join("a"), name.as_bytes()).unwrap();
            }
            fs::write(dir.0.join("tree/b"), b"unrelated").unwrap();
            let mut req = dir.request(&["tree", "new"]);
            req.operation = operation;
            let mut queue = test_queue();
            let id = queue.enqueue(req);
            let s = wait(&queue, id, Status::Waiting);
            assert_eq!(s.files, 1);
            assert!(queue.decide(
                id,
                s.conflict.unwrap().0,
                Decision {
                    action: Policy::Overwrite,
                    all: false
                }
            ));
            let s = wait(&queue, id, Status::Waiting);
            assert_eq!(s.files, 2);
            assert_eq!(fs::read(dir.0.join("dest/tree/b")).unwrap(), b"unrelated");
            let (token, c) = s.conflict.unwrap();
            assert!(c.source.ends_with("tree/a"));
            assert!(queue.decide(
                id,
                token,
                Decision {
                    action: Policy::Skip,
                    all: false
                }
            ));
            let s = wait(&queue, id, Status::Completed);
            assert_eq!((s.files, s.skipped, s.total_files), (2, 1, 3));
            assert_eq!(fs::read(dir.0.join("tree/a")).unwrap(), b"tree");
            assert_eq!(fs::read(dir.0.join("dest/tree/a")).unwrap(), b"dest/tree");
            assert_eq!(dir.0.join("tree/b").exists(), operation == Operation::Copy);
        }
    }

    #[test]
    fn overwrite_all_finishes_each_deferred_directory_before_opening_its_sibling() {
        let dir = Fixture::new();
        let mut req = dir.request(&["one"]);
        for n in 0..32 {
            let name = format!("tree{n}");
            let source = dir.0.join(&name);
            fs::create_dir(&source).unwrap();
            fs::create_dir(req.destination.join(name)).unwrap();
            fs::write(source.join("child"), b"data").unwrap();
            req.sources.push(source);
        }
        let mut queue = Queue::new(|| {
            let mut last = None::<PathBuf>;
            move |event| {
                if let transfer::Change::Published {
                    target,
                    directory: true,
                    ..
                } = event
                    && let Some(previous) = last.replace(target.to_owned())
                {
                    assert!(previous.join("child").is_file());
                }
            }
        })
        .unwrap();
        let id = queue.enqueue(req);
        let s = wait(&queue, id, Status::Waiting);
        assert_eq!(s.files, 0);
        assert!(queue.decide(
            id,
            s.conflict.unwrap().0,
            Decision {
                action: Policy::Overwrite,
                all: true
            }
        ));
        assert_eq!(wait(&queue, id, Status::Completed).files, 33);
    }

    #[test]
    fn cancelled_prompt_drops_guards_and_never_publishes_deferred_files() {
        let dir = Fixture::new();
        let mut queue = test_queue();
        let id = queue.enqueue(dir.request(&["one", "two", "new"]));
        let s = wait(&queue, id, Status::Waiting);
        assert_eq!(s.files, 1);
        assert!(queue.cancel(id));
        assert!(!queue.decide(
            id,
            s.conflict.unwrap().0,
            Decision {
                action: Policy::Overwrite,
                all: true
            }
        ));
        let result = wait(&queue, id, Status::Cancelled);
        assert_eq!(result.files, 1);
        assert!(result.conflict.is_none());
        for name in ["one", "two"] {
            let path = dir.0.join("dest").join(name);
            assert_eq!(fs::read(&path).unwrap(), b"keep");
            fs::write(path, b"unlocked").unwrap();
        }
    }

    #[test]
    fn conflicts_are_serial_and_stale_replies_are_rejected() {
        let dir = Fixture::new();
        let mut queue = test_queue();
        let first = queue.enqueue(dir.request(&["one", "two"]));
        let second = queue.enqueue(dir.request(&["one"]));
        let third = queue.enqueue(dir.request(&["new"]));
        let a = wait(&queue, first, Status::Waiting).conflict.unwrap();
        assert!(a.1.source.ends_with("one"));
        assert_eq!(queue.snapshot(second).unwrap().status, Status::Queued);
        assert!(queue.set_paused(second, true));
        assert!(queue.cancel(third));
        assert_eq!(queue.snapshot(third).unwrap().status, Status::Cancelled);

        let skip = Decision {
            action: Policy::Skip,
            all: false,
        };
        assert!(!queue.decide(second, a.0, skip));
        assert!(queue.decide(first, a.0, skip));
        let b = wait(&queue, first, Status::Waiting).conflict.unwrap();
        assert!(b.1.source.ends_with("two"));
        assert_ne!(a.0, b.0);
        assert!(!queue.decide(first, a.0, skip));
        assert!(queue.decide(first, b.0, skip));
        assert_eq!(wait(&queue, first, Status::Completed).skipped, 2);
        assert!(!queue.cancel(first));
        assert!(!queue.set_paused(first, true));

        assert_eq!(queue.snapshot(second).unwrap().status, Status::Paused);
        assert!(queue.set_paused(second, false));
        let c = wait(&queue, second, Status::Waiting).conflict.unwrap();
        assert!(queue.cancel(second));
        assert!(!queue.decide(second, c.0, skip));
        assert!(wait(&queue, second, Status::Cancelled).conflict.is_none());
        let ids: Vec<_> = queue.snapshots().iter().map(|s| s.id).collect();
        assert_eq!(ids, [first, second, third]);
        drop(queue);
        for name in ["one", "two"] {
            assert_eq!(fs::read(dir.0.join("dest").join(name)).unwrap(), b"keep");
        }
        assert!(!dir.0.join("dest/new").exists());
    }

    #[test]
    fn failure_does_not_block_next_job_and_history_never_overwrites() {
        let dir = Fixture::new();
        let mut queue = test_queue();
        let failed = queue.enqueue(dir.request(&["missing"]));
        let ok = queue.enqueue(dir.request(&["new"]));
        let failure = wait(&queue, failed, Status::Failed);
        assert!(failure.error.is_some());
        assert_eq!(failure.failed, 1);
        assert_eq!(failure.request.sources, [dir.0.join("missing")]);
        let copied = wait(&queue, ok, Status::Completed);
        assert!(copied.totals_known);
        assert_eq!((copied.files, copied.total_files), (1, 1));
        assert_eq!((copied.bytes, copied.total_bytes), (5, 5));
        assert!(queue.retry(ok).is_err());
        assert_eq!(fs::read(dir.0.join("dest/new")).unwrap(), b"input");
        let log = dir.0.join("history.tsv");
        queue.save_history(&log).unwrap();
        let report = fs::read_to_string(&log).unwrap();
        assert_eq!(report.lines().count(), 3);
        assert!(report.contains("\tFailed\t"));
        assert!(report.contains("\tCompleted\t"));
        assert_eq!(
            queue.save_history(&log).unwrap_err().kind(),
            io::ErrorKind::AlreadyExists
        );
        assert_eq!(report, fs::read_to_string(&log).unwrap());
    }

    #[test]
    fn queued_move_rejects_a_new_object_at_either_accepted_path() {
        for swap_dest in [false, true] {
            let dir = Fixture::new();
            let mut queue = test_queue();
            let first = queue.enqueue(dir.request(&["one"]));
            wait(&queue, first, Status::Waiting);
            let mut request = dir.request(&["new"]);
            request.operation = Operation::Move;
            request.destination = dir.0.join("other");
            fs::create_dir(&request.destination).unwrap();
            let id = queue.enqueue(request);
            let deadline = Instant::now() + TIMEOUT;
            while queue.snapshot(id).unwrap().identifying {
                assert!(Instant::now() < deadline);
                thread::sleep(Duration::from_millis(2));
            }
            assert_eq!(queue.snapshot(id).unwrap().status, Status::Queued);
            if swap_dest {
                fs::rename(dir.0.join("other"), dir.0.join("original")).unwrap();
                fs::create_dir(dir.0.join("other")).unwrap();
            } else {
                fs::rename(dir.0.join("new"), dir.0.join("original")).unwrap();
                fs::write(dir.0.join("new"), b"input").unwrap();
            }
            assert!(queue.cancel(first));
            let error = wait(&queue, id, Status::Failed);
            assert!(error.error.unwrap().contains("대기 중"));
            assert!(dir.0.join("original").exists());
            assert_eq!(fs::read(dir.0.join("new")).unwrap(), b"input");
            assert!(!dir.0.join("other/new").exists());
        }
    }

    #[test]
    fn retry_only_the_failed_source_and_never_replay_a_completed_move() {
        use std::os::windows::fs::OpenOptionsExt;
        let dir = Fixture::new();
        fs::write(dir.0.join("last"), b"later").unwrap();
        let lock = File::options()
            .read(true)
            .share_mode(0)
            .open(dir.0.join("last"))
            .unwrap();
        let mut req = dir.request(&["new", "last"]);
        req.operation = Operation::Move;
        let mut queue = test_queue();
        let id = queue.enqueue(req);
        let first = wait(&queue, id, Status::Failed);
        assert!(first.retryable, "{first:?}");
        assert_eq!(first.files, 1);
        drop(lock);
        fs::write(dir.0.join("new"), b"another").unwrap();
        let next = queue.retry(id).unwrap();
        assert!(queue.retry(id).is_err());
        assert_eq!(wait(&queue, next, Status::Completed).files, 1);
        assert_eq!(fs::read(dir.0.join("dest/last")).unwrap(), b"later");
        assert_eq!(fs::read(dir.0.join("new")).unwrap(), b"another");
    }

    #[test]
    fn retry_every_locked_file_and_keep_the_ones_still_locked() {
        use std::os::windows::fs::OpenOptionsExt;
        let dir = Fixture::new();
        let tree = dir.0.join("tree");
        fs::create_dir_all(tree.join("sub")).unwrap();
        for n in 0..50 {
            fs::write(tree.join(format!("{n:02}")), b"content").unwrap();
        }
        fs::write(tree.join("sub/leaf"), b"content").unwrap();
        let lock = |name: &str| {
            File::options()
                .read(true)
                .share_mode(0)
                .open(tree.join(name))
                .unwrap()
        };
        let (held, first, nested) = (lock("05"), lock("35"), lock("sub/leaf"));
        let mut queue = test_queue();
        let id = queue.enqueue(dir.request(&["tree"]));
        let failed = wait(&queue, id, Status::Failed);
        assert!(failed.retryable, "{failed:?}");
        assert_eq!((failed.files, failed.failed), (48, 3), "{failed:?}");
        drop((first, nested));
        let id = queue.retry(id).unwrap();
        let failed = wait(&queue, id, Status::Failed);
        assert!(failed.retryable, "{failed:?}");
        assert_eq!((failed.files, failed.failed), (2, 1), "{failed:?}");
        drop(held);
        let id = queue.retry(id).unwrap();
        assert_eq!(wait(&queue, id, Status::Completed).files, 1);
        for name in ["05", "35", "sub/leaf"] {
            assert_eq!(
                fs::read(dir.0.join("dest/tree").join(name)).unwrap(),
                b"content"
            );
        }
        assert_eq!(fs::read_dir(dir.0.join("dest/tree")).unwrap().count(), 51);
    }

    #[test]
    fn retry_refuses_source_edits_and_new_or_replaced_targets() {
        use std::os::windows::fs::OpenOptionsExt;
        for changed in ["new", "dest/new", "dest/one"] {
            let dir = Fixture::new();
            let input = if changed == "dest/one" { "one" } else { "new" };
            let lock = File::options()
                .read(true)
                .share_mode(0)
                .open(dir.0.join(input))
                .unwrap();
            let mut req = dir.request(&[input]);
            req.policy = Policy::Overwrite;
            let mut queue = test_queue();
            let id = queue.enqueue(req);
            let first = wait(&queue, id, Status::Failed);
            assert!(first.retryable, "{first:?}");
            drop(lock);
            fs::write(dir.0.join(changed), b"new content").unwrap();
            let next = queue.retry(id).unwrap();
            assert_eq!(wait(&queue, next, Status::Failed).files, 0);
            assert_eq!(fs::read(dir.0.join(changed)).unwrap(), b"new content");
        }
    }

    #[test]
    fn shutdown_joins_both_waiting_and_paused_workers_without_starting_pending_copies() {
        for paused in [false, true] {
            let dir = Fixture::new();
            let mut queue = test_queue();
            let first = queue.enqueue(dir.request(&["one"]));
            wait(&queue, first, Status::Waiting);
            let next = queue.enqueue(dir.request(&["new"]));
            if paused {
                assert!(queue.set_paused(next, true));
                assert!(queue.cancel(first));
                let deadline = Instant::now() + TIMEOUT;
                while !queue.job(next).unwrap().state.lock().unwrap().started {
                    assert!(Instant::now() < deadline);
                    thread::sleep(Duration::from_millis(5));
                }
            }
            let (done, joined) = mpsc::channel();
            let closer = thread::spawn(move || {
                drop(queue);
                done.send(()).unwrap();
            });
            joined.recv_timeout(TIMEOUT).unwrap();
            closer.join().unwrap();
            assert!(!dir.0.join("dest/new").exists());
            assert_eq!(fs::read(dir.0.join("dest/one")).unwrap(), b"keep");
        }
    }
}
