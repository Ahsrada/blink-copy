//! Bounded, job-scoped handoff of files to CopyFile2 workers.
use super::*;
#[cfg(test)]
#[path = "pipeline_tests.rs"]
mod pipeline_tests;
use std::sync::{Arc, Mutex, mpsc};

pub(super) const QUEUE_DEPTH: usize = 64;
const SERIAL_DEPTH: usize = 4;
pub(super) struct Prepared {
    pub(super) item: Item,
    pub(super) len: u64,
    pub(super) source: Option<File>,
}

pub(super) fn prepare(item: Item, progress: &Progress) -> io::Result<Prepared> {
    if item.direct
        && let Some(len) = item.len
    {
        return Ok(Prepared {
            item,
            len,
            source: None,
        });
    }
    let (source, metadata) = peek(&item.source).inspect_err(|e| {
        progress.remember_failure(&item.source, &item.target, None, None, e);
    })?;
    let len = metadata.len();
    if !metadata.is_file() {
        return Err(at(
            &item.source,
            Error::new(ErrorKind::InvalidData, "대기 중 원본이 변경되었습니다."),
        ));
    }
    Ok(Prepared {
        item,
        len,
        source: Some(source),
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
    published: Option<&mpsc::Sender<Item>>,
) {
    loop {
        // Release the receiver mutex before starting any file I/O.
        let task = jobs.lock().unwrap().recv();
        let Ok((job, errors)) = task else { break };
        if !stop.load(Relaxed) {
            let result = progress.check().and_then(|_| {
                copy_file(
                    &job.item,
                    job.len,
                    job.source.as_ref(),
                    progress,
                    local_ntfs,
                )
            });
            if let Err(error) = result {
                stop.store(true, Relaxed);
                let _ = errors.send(error);
            } else if let Some(tx) = published {
                let _ = tx.send(job.item);
            }
        }
        drop(errors);
    }
}

pub(super) struct Pipeline<'s, 'env> {
    scope: &'s thread::Scope<'s, 'env>,
    progress: &'env Progress,
    local_ntfs: bool,
    workers: usize,
    queue: Option<mpsc::SyncSender<Task>>,
    stopped: Arc<AtomicBool>,
    waiting: Vec<Item>,
    group: Option<Group>,
    #[cfg(test)]
    starts: usize,
}

impl<'s, 'env> Pipeline<'s, 'env> {
    pub(super) fn new(
        scope: &'s thread::Scope<'s, 'env>,
        progress: &'env Progress,
        local_ntfs: bool,
        workers: usize,
    ) -> Self {
        Self {
            scope,
            progress,
            local_ntfs,
            workers,
            queue: None,
            stopped: Arc::new(AtomicBool::new(false)),
            waiting: Vec::new(),
            group: None,
            #[cfg(test)]
            starts: 0,
        }
    }

    fn start(&mut self, published: Option<mpsc::Sender<Item>>) {
        #[cfg(test)]
        {
            self.starts += 1;
        }
        let workers = self.workers;
        let depth = if workers == 1 {
            SERIAL_DEPTH
        } else {
            QUEUE_DEPTH
        };
        let (send, receive) = mpsc::sync_channel::<Task>(depth);
        let receive = Arc::new(Mutex::new(receive));
        let (progress, local_ntfs) = (self.progress, self.local_ntfs);
        for _ in 0..workers {
            let (jobs, stop) = (Arc::clone(&receive), Arc::clone(&self.stopped));
            let published = published.clone();
            let worker = move || work(&jobs, &stop, progress, local_ntfs, published.as_ref());
            if thread::Builder::new()
                .spawn_scoped(self.scope, worker)
                .is_err()
            {
                break;
            }
            self.queue.get_or_insert_with(|| send.clone());
        }
        if self.queue.is_none() {
            self.workers = 0;
        }
    }

    pub(super) fn push(&mut self, item: Item) -> io::Result<()> {
        if self.group.is_none() {
            self.waiting.push(item);
            if self.waiting.len() < BATCH_MIN {
                return Ok(());
            }
            if self.queue.is_none() && self.workers != 0 {
                self.start(None);
            }
            if self.workers == 0 {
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
        self.enqueue(prepare(item, self.progress)?)
    }

    fn enqueue(&self, job: Prepared) -> io::Result<()> {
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
                errors
                    .iter()
                    .map(Error::kind)
                    .find(|&k| k != ErrorKind::Interrupted)
                    .unwrap_or(ErrorKind::Interrupted),
                errors
                    .iter()
                    .map(ToString::to_string)
                    .collect::<Vec<_>>()
                    .join("\n"),
            )),
        }
    }

    // Directory and large-file boundaries drain the queue without tearing
    // down workers. Short runs never start a worker.
    pub(super) fn flush(&mut self) -> io::Result<()> {
        self.drain(None)?;
        for item in self.waiting.drain(..) {
            self.progress.check()?;
            let job = prepare(item, self.progress)?;
            self.progress.check()?;
            copy_file(
                &job.item,
                job.len,
                job.source.as_ref(),
                self.progress,
                self.local_ntfs,
            )?;
        }
        Ok(())
    }

    pub(super) fn finish(mut self, result: io::Result<()>) -> io::Result<()> {
        if result.is_err() {
            self.stopped.store(true, Relaxed);
        }
        self.queue.take();
        self.drain(result.err())
    }
}

impl Destination {
    // A selected file arrives with a validated, pinned source. Return the
    // first unsubmitted index so a new conflict can use normal resolution.
    pub(crate) fn copy_selection(
        &self,
        count: usize,
        progress: &Progress,
        mut prepare_next: impl FnMut(usize) -> io::Result<Option<(PathBuf, File, u64)>>,
        mut notify: impl FnMut(&Path, &Path),
    ) -> io::Result<usize> {
        let (_, workers) = self.worker_count(storage::parallel_small_files);
        thread::scope(|scope| {
            let mut pipe = Pipeline::new(scope, progress, self.local_ntfs(), workers);
            let (tx, rx) = mpsc::channel();
            pipe.start(Some(tx));
            if pipe.queue.is_none() {
                return Ok(0);
            }
            pipe.group = Some(mpsc::channel());
            let mut submitted = 0;
            let mut announce = || {
                for item in rx.try_iter() {
                    notify(&item.source, &item.target);
                }
            };
            let result = (|| {
                while submitted < count && !pipe.stopped.load(Relaxed) {
                    announce();
                    progress.check()?;
                    let Some((path, source, len)) = prepare_next(submitted)? else {
                        break;
                    };
                    let target = self.path.join(path.file_name().unwrap());
                    let item = Item {
                        source: path,
                        target,
                        len: Some(len),
                        _guard: None,
                        direct: false,
                    };
                    pipe.enqueue(Prepared {
                        item,
                        len,
                        source: Some(source),
                    })?;
                    submitted += 1;
                }
                Ok(())
            })();
            let result = pipe.finish(result);
            announce();
            result.map(|()| submitted)
        })
    }
}

#[cfg(test)]
pub(super) fn run_test(items: Vec<Item>, state: &Progress, local_ntfs: bool) -> io::Result<()> {
    thread::scope(|scope| {
        let mut pipe = Pipeline::new(scope, state, local_ntfs, 32);
        let result = items
            .into_iter()
            .try_for_each(|item| pipe.push(item))
            .and_then(|_| pipe.flush());
        pipe.finish(result)
    })
}
