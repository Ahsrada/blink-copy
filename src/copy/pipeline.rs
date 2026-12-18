//! Bounded, job-scoped handoff of pinned small files to CopyFile2 workers.
use super::*;
#[cfg(test)]
#[path = "pipeline_tests.rs"]
mod pipeline_tests;
use std::{
    io::Read,
    sync::{Arc, Mutex, mpsc},
};

pub(super) const QUEUE_DEPTH: usize = 32;
const SERIAL_DEPTH: usize = 4;
const START_AT: usize = 16;

#[derive(Clone, Copy)]
pub(super) struct Limits {
    workers: usize,
    copies: usize,
}

impl Limits {
    pub(super) const SERIAL: Self = Self {
        workers: 1,
        copies: 1,
    };
    pub(super) const PARALLEL: Self = Self {
        workers: 8,
        copies: 8,
    };
    // The 10,000-file removable NTFS probe favored 32/32 over 32/4 and
    // 32/8. Equal limits use the worker bound without a second semaphore.
    pub(super) const USB: Self = Self {
        workers: 32,
        copies: 32,
    };
}

struct Prepared {
    item: Item,
    len: u64,
    _source: File,
}

// Hold the source open from preflight through the non-replacing rename. Reads
// warm the system cache; only CopyFile2 moves the streams and file metadata.
fn prepare(item: Item, buffer: &mut [u8], progress: &Progress) -> io::Result<Prepared> {
    let (mut source, metadata) = pin(&item.source, FILE_SHARE_READ).inspect_err(|e| {
        progress.remember_failure(&item.source, &item.target, None, None, e);
    })?;
    let len = metadata.len();
    if !metadata.is_file() || len > SMALL_LIMIT {
        return Err(at(
            &item.source,
            Error::new(ErrorKind::InvalidData, "대기 중 원본이 변경되었습니다."),
        ));
    }
    if !buffer.is_empty() && len != 0 {
        source
            .read_exact(&mut buffer[..len as usize])
            .map_err(|e| at(&item.source, e))?;
    }
    Ok(Prepared {
        item,
        len,
        _source: source,
    })
}

// Each in-flight job holds a sender. Closing the producer's copy and waiting
// for disconnect drains the whole group, including jobs skipped after failure.
type Task = (Prepared, mpsc::Sender<io::Error>);
type Group = (mpsc::Sender<io::Error>, mpsc::Receiver<io::Error>);

fn work(
    jobs: &Mutex<mpsc::Receiver<Task>>,
    stop: &AtomicBool,
    progress: &Progress,
    local_ntfs: bool,
    slots: Option<&slots::Slots>,
) {
    loop {
        // Release the receiver mutex before starting any file I/O.
        let task = jobs.lock().unwrap().recv();
        let Ok((job, errors)) = task else { break };
        // Do not hold the job mutex while waiting. A different worker may
        // have failed, or the user may have cancelled, during that wait.
        let permit = slots
            .filter(|_| !stop.load(Relaxed))
            .map(slots::Slots::acquire);
        if stop.load(Relaxed) {
            drop(permit);
        } else {
            let result = progress
                .check()
                .and_then(|_| copy_file(&job.item, job.len, progress, local_ntfs, permit));
            if let Err(error) = result {
                stop.store(true, Relaxed);
                let _ = errors.send(error);
            }
        }
        drop(job);
        drop(errors);
    }
}

pub(super) struct Pipeline<'s, 'env> {
    scope: &'s thread::Scope<'s, 'env>,
    progress: &'env Progress,
    local_ntfs: bool,
    read_ahead: bool,
    limits: Limits,
    queue: Option<mpsc::SyncSender<Task>>,
    stopped: Arc<AtomicBool>,
    waiting: Vec<Item>,
    group: Option<Group>,
    buffer: Vec<u8>,
    #[cfg(test)]
    starts: usize,
}

impl<'s, 'env> Pipeline<'s, 'env> {
    pub(super) fn new(
        scope: &'s thread::Scope<'s, 'env>,
        progress: &'env Progress,
        local_ntfs: bool,
        limits: Limits,
        read_ahead: bool,
    ) -> Self {
        Self {
            scope,
            progress,
            local_ntfs,
            read_ahead,
            limits,
            queue: None,
            stopped: Arc::new(AtomicBool::new(false)),
            waiting: Vec::new(),
            group: None,
            buffer: Vec::new(),
            #[cfg(test)]
            starts: 0,
        }
    }

    fn start(&mut self) {
        #[cfg(test)]
        {
            self.starts += 1;
        }
        let Limits { workers, copies } = self.limits;
        let depth = if workers == 1 {
            SERIAL_DEPTH
        } else {
            QUEUE_DEPTH
        };
        let (send, receive) = mpsc::sync_channel::<Task>(depth);
        let receive = Arc::new(Mutex::new(receive));
        let (progress, local_ntfs) = (self.progress, self.local_ntfs);
        let slots = (copies < workers).then(|| Arc::new(slots::Slots::new(copies)));
        for _ in 0..workers {
            let (jobs, stop) = (Arc::clone(&receive), Arc::clone(&self.stopped));
            let slots = slots.clone();
            let worker = move || work(&jobs, &stop, progress, local_ntfs, slots.as_deref());
            if thread::Builder::new()
                .spawn_scoped(self.scope, worker)
                .is_err()
            {
                break;
            }
            self.queue.get_or_insert_with(|| send.clone());
        }
        if self.queue.is_none() {
            self.limits.workers = 0;
        } else if self.read_ahead {
            self.buffer.resize(SMALL_LIMIT as usize, 0);
        }
    }

    pub(super) fn push(&mut self, item: Item) -> io::Result<()> {
        if self.group.is_none() {
            self.waiting.push(item);
            if self.waiting.len() < START_AT {
                return Ok(());
            }
            if self.queue.is_none() && self.limits.workers != 0 {
                self.start();
            }
            if self.limits.workers == 0 {
                return self.flush();
            }
            self.group = Some(mpsc::channel());
            let mut pending = std::mem::take(&mut self.waiting);
            for item in pending.drain(..) {
                self.submit(item)?;
            }
            self.waiting = pending;
            return Ok(());
        }
        self.submit(item)
    }

    fn submit(&mut self, item: Item) -> io::Result<()> {
        if self.stopped.load(Relaxed) {
            return self.drain(None);
        }
        self.progress.check()?;
        let job = prepare(item, &mut self.buffer, self.progress)?;
        self.progress.check()?;
        let errors = self.group.as_ref().unwrap().0.clone();
        self.queue
            .as_ref()
            .unwrap()
            .send((job, errors))
            .map_err(|_| Error::other("복사 작업자가 종료되었습니다."))?;
        Ok(())
    }

    fn drain(&mut self, cause: Option<Error>) -> io::Result<()> {
        let mut errors = Vec::new();
        if let Some((sender, receiver)) = self.group.take() {
            drop(sender);
            errors.extend(receiver);
        }
        errors.extend(cause);
        match errors.len() {
            0 => Ok(()),
            1 => Err(errors.pop().unwrap()),
            _ => Err(Error::new(
                errors[0].kind(),
                errors
                    .iter()
                    .map(ToString::to_string)
                    .collect::<Vec<_>>()
                    .join("\n"),
            )),
        }
    }

    // Directory and large-file boundaries drain the queue without tearing
    // down workers. Short runs never start a worker or issue prefetch reads.
    pub(super) fn flush(&mut self) -> io::Result<()> {
        self.drain(None)?;
        for item in self.waiting.drain(..) {
            self.progress.check()?;
            let job = prepare(item, &mut [], self.progress)?;
            self.progress.check()?;
            copy_file(&job.item, job.len, self.progress, self.local_ntfs, None)?;
        }
        self.progress.check()
    }

    pub(super) fn finish(mut self, result: io::Result<()>) -> io::Result<()> {
        if result.is_err() {
            self.stopped.store(true, Relaxed);
        }
        self.queue.take();
        self.drain(result.err())
    }
}

#[cfg(test)]
pub(super) fn run_test(items: Vec<Item>, state: &Progress, local_ntfs: bool) -> io::Result<()> {
    thread::scope(|scope| {
        let mut pipe = Pipeline::new(scope, state, local_ntfs, Limits::USB, false);
        let result = items
            .into_iter()
            .try_for_each(|item| pipe.push(item))
            .and_then(|_| pipe.flush());
        pipe.finish(result)
    })
}
