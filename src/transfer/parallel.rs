use super::*;
use std::{
    collections::BTreeSet,
    sync::{Arc, Mutex, atomic::AtomicBool, mpsc},
    thread,
};

const WORKERS: usize = 8;
const CAPACITY: usize = 32;

struct Pinned {
    source: PathBuf,
    target: PathBuf,
    id: FileId,
    bytes: u64,
    root: bool,
    _guard: File,
}

impl Pinned {
    fn publish(&self, state: &Progress) -> io::Result<FileId> {
        staged::publish_copy(&self.source, &self.target, None, state, true, self.bytes).map_err(
            |e| {
                if !fsops::preserve_on_error(&e) {
                    state.remember_failure(&self.source, &self.target, Some(self.id), None, &e);
                }
                issue(e.kind(), &self.source, &e.to_string())
            },
        )
    }

    fn committed(self, job: &mut Job<'_, impl Resolver>, id: FileId) {
        job.published.insert(id);
        if job.req.operation == Operation::Move {
            job.pending.push(staged::Removal::new(
                &self.source,
                self.id,
                &self.target,
                id,
                false,
            ));
        }
        if self.root {
            (job.changed)(Change::Published {
                source: &self.source,
                target: &self.target,
                directory: false,
                replaced: false,
                renamed: false,
            });
        }
    }
}

type Task = (Pinned, mpsc::Sender<(Pinned, io::Result<FileId>)>);

pub(super) struct Pool<'s, 'env> {
    scope: &'s thread::Scope<'s, 'env>,
    state: &'env Progress,
    queue: Option<mpsc::SyncSender<Task>>,
    files: Vec<Pinned>,
    names: BTreeSet<copy::Name>,
    parents: Vec<File>,
    parallel: Option<bool>,
}

impl<'s, 'env> Pool<'s, 'env> {
    pub fn new(scope: &'s thread::Scope<'s, 'env>, state: &'env Progress) -> Self {
        Self {
            scope,
            state,
            queue: None,
            files: Vec::new(),
            names: BTreeSet::new(),
            parents: Vec::new(),
            parallel: None,
        }
    }

    #[cfg(test)]
    pub fn enable(&mut self) {
        self.parallel = Some(true);
    }

    pub fn eligible(&mut self, job: &Job<'_, impl Resolver>, src: &Path, item: &Selected) -> bool {
        !item.directory
            && item.len <= copy::SMALL_LIMIT
            && match job.req.operation {
                Operation::Move => !win32::same_volume(&item.id, &job.destination.id),
                Operation::Copy => job.req.verify,
            }
            && self.state.total_files.load(Relaxed) >= copy::BATCH_MIN as u64
            && !cloud::in_onedrive(src)
            && *self
                .parallel
                .get_or_insert_with(|| crate::storage::parallel_small_files(&job.destination.path))
    }

    pub fn overlaps(&self, src: &Path, target: &Path) -> bool {
        self.files.first().is_some_and(|first| {
            first.source.parent() != src.parent()
                || first.target.parent() != target.parent()
                || self
                    .names
                    .contains(&copy::Name::of(target.file_name().unwrap()))
        })
    }

    pub fn push(
        &mut self,
        job: &mut Job<'_, impl Resolver>,
        source: PathBuf,
        target: PathBuf,
        selected: Selected,
        root: bool,
    ) -> io::Result<()> {
        copy::local_target(&target)?;
        if self.files.is_empty() {
            self.parents = pin_parents([source.parent().unwrap(), target.parent().unwrap()])?;
            if root && win32::file_id(&job.destination.path)? != job.destination.id {
                return Err(issue(
                    ErrorKind::InvalidData,
                    &target,
                    "대상 폴더가 변경되었습니다.",
                ));
            }
        }
        let (guard, meta) = copy::pin(&source, FILE_SHARE_READ).inspect_err(|e| {
            self.state
                .remember_failure(&source, &target, Some(selected.id), None, e);
        })?;
        if Selected::new(win32::handle_id(&guard)?, &meta) != selected {
            return Err(issue(
                ErrorKind::InvalidData,
                &source,
                "선택한 원본이 변경되었습니다.",
            ));
        }
        self.names
            .insert(copy::Name::of(target.file_name().unwrap()));
        self.files.push(Pinned {
            source,
            target,
            id: selected.id,
            bytes: selected.len,
            root,
            _guard: guard,
        });
        if self.files.len() == CAPACITY {
            self.drain(job)?;
        }
        Ok(())
    }

    fn start(&mut self) {
        let (send, receive) = mpsc::sync_channel::<Task>(CAPACITY);
        let receive = Arc::new(Mutex::new(receive));
        let stop = Arc::new(AtomicBool::new(false));
        let state = self.state;
        for _ in 0..WORKERS {
            let receive = Arc::clone(&receive);
            let stop = Arc::clone(&stop);
            let worker = move || loop {
                let next = receive
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .recv();
                let Ok((file, reply)) = next else { break };
                if stop.load(Relaxed) {
                    continue;
                }
                let result = file.publish(state);
                if result.is_err() {
                    stop.store(true, Relaxed);
                }
                let _ = reply.send((file, result));
            };
            if thread::Builder::new()
                .spawn_scoped(self.scope, worker)
                .is_err()
            {
                break;
            }
            self.queue.get_or_insert_with(|| send.clone());
        }
    }

    pub fn drain(&mut self, job: &mut Job<'_, impl Resolver>) -> io::Result<()> {
        if self.files.is_empty() {
            return Ok(());
        }
        if self.queue.is_none() && self.files.len() >= copy::BATCH_MIN {
            self.start();
        }
        self.names.clear();
        if let Some(queue) = &self.queue {
            let (reply, results) = mpsc::channel();
            for file in self.files.drain(..) {
                queue
                    .send((file, reply.clone()))
                    .map_err(|_| Error::other("검증 작업자가 종료되었습니다."))?;
            }
            drop(reply);
            let mut errors = Vec::new();
            for (file, result) in results {
                match result {
                    Ok(id) => file.committed(job, id),
                    Err(e) => errors.push(e),
                }
            }
            if !errors.is_empty() {
                let kind = errors
                    .iter()
                    .map(Error::kind)
                    .find(|kind| *kind != ErrorKind::Interrupted)
                    .unwrap_or(ErrorKind::Interrupted);
                return Err(Error::new(
                    kind,
                    errors
                        .iter()
                        .map(ToString::to_string)
                        .collect::<Vec<_>>()
                        .join("\n"),
                ));
            }
        } else {
            for file in self.files.drain(..) {
                let id = file.publish(self.state)?;
                file.committed(job, id);
            }
        }
        self.parents.clear();
        Ok(())
    }
}
