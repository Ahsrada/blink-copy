//! Explicit copy/move operations. Ordinary, conflict-free copies keep the bounded pipeline.
#[path = "transfer/fsops.rs"]
pub(crate) mod fsops;
#[path = "transfer/staged.rs"]
mod staged;
#[cfg(test)]
#[path = "transfer/tests.rs"]
mod tests;
use crate::{
    copy::{self, Progress},
    verify,
    win32::{self, FileId},
};
use std::{
    collections::HashSet,
    ffi::OsString,
    fs::{self, File, Metadata},
    io::{self, Error, ErrorKind},
    os::windows::fs::OpenOptionsExt,
    path::{Path, PathBuf},
    sync::atomic::Ordering::Relaxed,
    time::SystemTime,
};
use windows_sys::Win32::Storage::FileSystem::{
    FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT, FILE_READ_ATTRIBUTES,
    FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Operation {
    Copy,
    Move,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Policy {
    Refuse,
    Ask,
    Skip,
    KeepBoth,
    Overwrite,
}

#[derive(Clone, Debug)]
pub(crate) struct Request {
    pub sources: Vec<PathBuf>,
    pub destination: PathBuf,
    pub operation: Operation,
    pub policy: Policy,
    pub verify: bool,
}

#[derive(Clone, Debug)]
pub(crate) struct Conflict {
    pub source: PathBuf,
    pub target: PathBuf,
    pub source_bytes: u64,
    pub target_bytes: u64,
    pub source_modified: Option<SystemTime>,
    pub target_modified: Option<SystemTime>,
    pub source_dir: bool,
    pub target_dir: bool,
    pub protected: Option<&'static str>,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Decision {
    pub action: Policy,
    pub all: bool,
}

fn issue(kind: ErrorKind, path: &Path, message: &str) -> Error {
    let path = path.display().to_string();
    if message.contains(&path) {
        Error::new(kind, message.to_owned())
    } else {
        Error::new(kind, format!("{message}  {path}"))
    }
}

fn inspect(path: &Path) -> io::Result<(FileId, Metadata)> {
    let file = File::options()
        .access_mode(FILE_READ_ATTRIBUTES)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
        .open(path)?;
    let meta = file.metadata()?;
    copy::supported(path, &meta)?;
    Ok((win32::handle_id(&file)?, meta))
}

// The user can choose multiple roots. Validate the entire selection before
// starting any writes, including nested selections and destinations via aliases.
struct Root {
    path: PathBuf,
    source: Selected,
    target: Option<Selected>,
    files: u64,
    bytes: u64,
}

// A second worker captures selected roots before a job waits behind a
// potentially long transfer. Paths alone cannot identify a queued move.
#[derive(PartialEq, Eq)]
struct Selected {
    id: FileId,
    len: u64,
    modified: Option<SystemTime>,
    created: Option<SystemTime>,
}

impl Selected {
    fn new(id: FileId, m: &Metadata) -> Self {
        Self {
            id,
            len: m.len(),
            modified: m.modified().ok(),
            created: m.created().ok(),
        }
    }
}

pub(crate) struct Selection {
    dest: FileId,
    sources: Vec<Selected>,
    targets: Vec<Option<Selected>>,
}

fn target_stamp(target: &Path) -> io::Result<Option<Selected>> {
    match inspect(target) {
        Ok((id, m)) => Ok(Some(Selected::new(id, &m))),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
    }
}

pub(crate) fn capture(req: &Request, state: &Progress) -> io::Result<Selection> {
    let path = copy::checked_root(&req.destination)?;
    let dest = win32::file_id(&path)?;
    let mut sources = Vec::with_capacity(req.sources.len());
    let mut targets = Vec::new();
    for source in &req.sources {
        if state.cancelled.load(Relaxed) {
            return Err(ErrorKind::Interrupted.into());
        }
        let source = copy::checked_root(source)?;
        let (id, meta) = inspect(&source)?;
        sources.push(Selected::new(id, &meta));
        if req.policy == Policy::Overwrite {
            let name = source
                .file_name()
                .ok_or_else(|| Error::from(ErrorKind::InvalidInput))?;
            targets.push(target_stamp(&path.join(name))?);
        }
    }
    Ok(Selection {
        dest,
        sources,
        targets,
    })
}

fn count(path: &Path, state: &Progress) -> io::Result<(u64, u64)> {
    let mut stack: Vec<(File, fs::ReadDir)> = Vec::new();
    let mut next = Some(path.to_path_buf());
    let mut files = 0u64;
    let mut bytes = 0u64;
    while let Some(item) = next.take() {
        state.check()?;
        let m = fs::symlink_metadata(&item)?;
        copy::supported(&item, &m)?;
        if m.is_file() {
            files += 1;
            bytes = bytes
                .checked_add(m.len())
                .ok_or_else(|| Error::other("파일 크기 합계 초과"))?;
        } else {
            stack.push((copy::pin_destination(&item)?, fs::read_dir(&item)?));
        }
        while let Some((_, entries)) = stack.last_mut() {
            if let Some(entry) = entries.next() {
                next = Some(entry?.path());
                break;
            }
            stack.pop();
        }
    }
    Ok((files, bytes))
}

fn plan(
    req: &Request,
    dest: &Path,
    state: &Progress,
    selected: Option<&Selection>,
) -> io::Result<Vec<Root>> {
    if req.sources.is_empty() {
        return Err(Error::new(
            ErrorKind::InvalidInput,
            "선택한 파일이 없습니다.",
        ));
    }
    let parents = dest
        .ancestors()
        .map(win32::file_id)
        .collect::<io::Result<HashSet<_>>>()?;
    let mut roots = Vec::new();
    let mut ids = HashSet::new();
    let mut names = HashSet::new();
    let mut existing = HashSet::new();
    for input in &req.sources {
        state.check()?;
        let path = copy::checked_root(input)?;
        let (id, m) = inspect(&path)?;
        if path.file_name().is_none() || parents.contains(&id) || !ids.insert(id) {
            return Err(issue(
                ErrorKind::InvalidInput,
                &path,
                "루트, 중복 선택 또는 원본 내부의 대상입니다.",
            ));
        }
        let name = path.file_name().unwrap();
        let target = dest.join(name);
        let source = Selected::new(id, &m);
        let prior = target_stamp(&target)?;
        if let Some(selection) = selected {
            let index = roots.len();
            if selection.sources.get(index) != Some(&source) {
                return Err(issue(
                    ErrorKind::InvalidData,
                    &path,
                    "대기 중 원본이 바뀌었습니다. 다시 선택하세요.",
                ));
            }
            if let Some(previous) = selection.targets.get(index)
                && &prior != previous
            {
                return Err(issue(
                    ErrorKind::InvalidData,
                    &target,
                    "대기 중 대상이 바뀌었습니다. 다시 선택하세요.",
                ));
            }
        }
        if !matches!(req.policy, Policy::KeepBoth | Policy::Ask)
            && !names.insert(name.to_string_lossy().to_lowercase())
        {
            return Err(issue(
                ErrorKind::AlreadyExists,
                &target,
                "선택한 항목의 이름이 중복됩니다. 두 항목 모두 유지를 선택하세요.",
            ));
        }
        match &prior {
            Some(item) if item.id == id => {
                return Err(issue(
                    ErrorKind::AlreadyExists,
                    &target,
                    "원본과 대상이 같습니다.",
                ));
            }
            Some(_) if req.policy == Policy::Refuse => {
                return Err(issue(ErrorKind::AlreadyExists, &target, "이미 존재합니다."));
            }
            Some(item) => {
                existing.insert(item.id);
            }
            None => {}
        }
        let (files, bytes) = if m.is_dir() {
            count(&path, state)?
        } else {
            (1, m.len())
        };
        state.total_files.fetch_add(files, Relaxed);
        state.total_bytes.fetch_add(bytes, Relaxed);
        roots.push(Root {
            path,
            source,
            target: prior,
            files,
            bytes,
        });
    }
    for root in &roots {
        if existing.contains(&root.source.id) {
            return Err(issue(
                ErrorKind::InvalidInput,
                &root.path,
                "다른 선택 항목이 이 원본을 덮어쓸 수 있습니다.",
            ));
        }
        for ancestor in root.path.ancestors().skip(1) {
            let parent_id = win32::file_id(ancestor)?;
            if ids.contains(&parent_id) || existing.contains(&parent_id) {
                return Err(issue(
                    ErrorKind::InvalidInput,
                    &root.path,
                    "상위 폴더와 그 안의 항목을 동시에 선택했습니다.",
                ));
            }
        }
    }
    state
        .totals_known
        .store(true, std::sync::atomic::Ordering::Release);
    Ok(roots)
}

fn numbered(path: &Path, n: u32, folder: bool) -> PathBuf {
    let mut name = OsString::from(
        if folder {
            path.file_name()
        } else {
            path.file_stem()
        }
        .unwrap(),
    );
    name.push(format!(" ({n})"));
    if !folder && let Some(suffix) = path.extension() {
        name.push(".");
        name.push(suffix);
    }
    path.with_file_name(name)
}

struct Approval {
    id: FileId,
    _pin: File,
    streams: Option<verify::ReplacementStreams>,
}

impl Approval {
    fn file(&self) -> io::Result<(&FileId, &verify::ReplacementStreams)> {
        Ok((
            &self.id,
            self.streams.as_ref().ok_or(ErrorKind::InvalidInput)?,
        ))
    }
}

// Non-destructive choices only need identity and metadata. An active writer
// must never turn a failed write-exclusion lock into replacement consent.
struct Existing {
    id: FileId,
    meta: Metadata,
    approval: Result<Approval, &'static str>,
}

// Only committed top-level changes escape the engine. Observers cannot
// authorize writes, acknowledge a move, or turn a notification into failure.
#[derive(Clone, Copy, Debug)]
pub(crate) enum Change<'a> {
    Published {
        source: &'a Path,
        target: &'a Path,
        directory: bool,
        replaced: bool,
        renamed: bool,
    },
    Removed {
        source: &'a Path,
        directory: bool,
    },
}

struct Job<'a, F> {
    req: &'a Request,
    state: &'a Progress,
    policy: Policy,
    ask: F,
    destination: &'a copy::Destination,
    changed: &'a mut dyn FnMut(Change<'_>),
    pending: Vec<staged::Removal>,
    published: HashSet<FileId>,
}

impl<F: FnMut(&Conflict) -> io::Result<Decision>> Job<'_, F> {
    fn existing(&self, path: &Path, directory: bool, root: Option<&Root>) -> io::Result<Existing> {
        let sharing =
            FILE_SHARE_READ | FILE_SHARE_DELETE | if directory { FILE_SHARE_WRITE } else { 0 };
        let (file, id, meta) = if matches!(self.policy, Policy::Ask | Policy::Overwrite)
            && let Ok((pin, meta)) = copy::pin(path, sharing)
        {
            let id = win32::handle_id(&pin)?;
            (Some(pin), id, meta)
        } else {
            let (id, meta) = inspect(path)?;
            (None, id, meta)
        };
        let approval = if self.published.contains(&id) {
            Err("이 작업에서 이미 반영한 항목입니다. 둘 다 유지하거나 건너뛰세요.")
        } else if directory != meta.is_dir() {
            Err("파일과 폴더는 서로 덮어쓸 수 없습니다.")
        } else if root.is_some_and(|r| r.target.as_ref() != Some(&Selected::new(id, &meta))) {
            Err("작업 준비 후 대상이 변경되어 덮어쓸 수 없습니다.")
        } else if !directory
            && file
                .as_ref()
                .is_some_and(|f| fsops::check_replacement(f).is_err())
        {
            Err("대상의 읽기 전용 속성 또는 하드링크를 확인할 수 없거나 교체가 제한됩니다.")
        } else if let Some(pin) = file {
            (!directory)
                .then(|| verify::pin_replacement(path))
                .transpose()
                .map(|streams| Approval {
                    id,
                    _pin: pin,
                    streams,
                })
                .map_err(|_| "대상의 데이터 스트림을 보호할 수 없어 덮어쓸 수 없습니다.")
        } else {
            Err("대상을 잠글 수 없어 덮어쓸 수 없습니다.")
        };
        Ok(Existing { id, meta, approval })
    }

    fn decide(
        &mut self,
        src: &Path,
        target: &Path,
        source: &Metadata,
        target_info: &Existing,
    ) -> io::Result<Policy> {
        let existing = &target_info.meta;
        let decision = (self.ask)(&Conflict {
            source: src.to_path_buf(),
            target: target.to_path_buf(),
            source_bytes: source.len(),
            target_bytes: existing.len(),
            source_modified: source.modified().ok(),
            target_modified: existing.modified().ok(),
            source_dir: source.is_dir(),
            target_dir: existing.is_dir(),
            protected: target_info.approval.as_ref().err().copied(),
        })?;
        self.state.check()?;
        if decision.all {
            self.policy = decision.action;
        }
        Ok(decision.action)
    }

    fn transfer_root(&mut self, root: &Root) -> io::Result<()> {
        let dest = &self.destination.path;
        let mut stack = Vec::new();
        let mut current = Some((root.path.clone(), dest.to_owned(), Some(root)));
        while let Some((src, parent, selection)) = current.take() {
            self.state.check()?;
            let (id, meta) = inspect(&src)?;
            if selection.is_some_and(|r| r.source != Selected::new(id, &meta)) {
                return Err(issue(
                    ErrorKind::InvalidData,
                    &src,
                    "선택한 원본이 변경되었습니다.",
                ));
            }
            let natural = parent.join(src.file_name().ok_or_else(|| Error::other("잘못된 이름"))?);
            let mut target = natural.clone();
            let mut suffix = 1;
            let mut keep_both = false;
            // Keep the exact source shown to the user pinned until publication,
            // even if a numbered target has to be tried more than once.
            let mut consent_source = None;
            loop {
                self.state.check()?;
                let mut approved = None;
                match fs::symlink_metadata(&target) {
                    Ok(_) if keep_both => {
                        suffix += 1;
                        target = numbered(&natural, suffix, meta.is_dir());
                        continue;
                    }
                    Ok(_) => {
                        let existing = self.existing(&target, meta.is_dir(), selection)?;
                        if existing.id == id {
                            return Err(issue(
                                ErrorKind::AlreadyExists,
                                &target,
                                "원본과 대상이 같습니다.",
                            ));
                        }
                        let ask = self.policy == Policy::Ask
                            || (self.req.policy == Policy::Ask
                                && self.policy == Policy::Overwrite
                                && existing.approval.is_err());
                        let action = if ask {
                            let guard = copy::pin(
                                &src,
                                FILE_SHARE_READ
                                    | FILE_SHARE_DELETE
                                    | if meta.is_dir() { FILE_SHARE_WRITE } else { 0 },
                            )?;
                            if win32::handle_id(&guard.0)? != id {
                                return Err(issue(
                                    ErrorKind::InvalidData,
                                    &src,
                                    "확인할 원본이 바뀌었습니다.",
                                ));
                            }
                            let displayed = &consent_source.insert(guard).1;
                            self.decide(&src, &target, displayed, &existing)?
                        } else {
                            self.policy
                        };
                        match action {
                            Policy::Skip => {
                                let (skipped, size) = if let Some(root) = selection {
                                    (root.files, root.bytes)
                                } else {
                                    count(&src, self.state)?
                                };
                                self.state.skipped_bytes.fetch_add(size, Relaxed);
                                self.state.skipped.fetch_add(skipped.max(1), Relaxed);
                                break;
                            }
                            Policy::KeepBoth => {
                                keep_both = true;
                                suffix += 1;
                                target = numbered(&natural, suffix, meta.is_dir());
                                continue;
                            }
                            Policy::Overwrite => {
                                approved = Some(existing.approval.map_err(|reason| {
                                    issue(ErrorKind::AlreadyExists, &target, reason)
                                })?);
                            }
                            _ => {
                                return Err(issue(
                                    ErrorKind::AlreadyExists,
                                    &target,
                                    "대상을 덮어쓰지 않았습니다.",
                                ));
                            }
                        }
                    }
                    Err(e) if e.kind() == ErrorKind::NotFound => {}
                    Err(e) => return Err(e),
                }
                let result = self.apply(&src, id, &meta, &target, selection, approved.as_ref());
                let frame = match result {
                    Ok(frame) => frame,
                    Err(e)
                        if keep_both
                            && e.kind() == ErrorKind::AlreadyExists
                            && !fsops::preserve_on_error(&e) =>
                    {
                        suffix += 1;
                        target = numbered(&natural, suffix, meta.is_dir());
                        continue;
                    }
                    Err(e) => {
                        if meta.is_file() && !keep_both && !fsops::preserve_on_error(&e) {
                            self.state.remember_failure(
                                &src,
                                &target,
                                Some(id),
                                approved.as_ref().map(|a| a.id),
                                &e,
                            );
                        }
                        return Err(issue(e.kind(), &src, &e.to_string()));
                    }
                };
                if selection.is_some() {
                    let renamed = self.req.operation == Operation::Move
                        && frame.is_none()
                        && win32::same_volume(&id, &self.destination.id);
                    (self.changed)(Change::Published {
                        source: &src,
                        target: &target,
                        directory: meta.is_dir(),
                        replaced: approved.is_some(),
                        renamed,
                    });
                }
                if let Some(frame) = frame {
                    // The selected folder now exists. Hand its open guards and
                    // iterator to the bounded pipeline without planning it again.
                    if frame.planned_copy {
                        return self.destination.copy_contents(
                            (
                                frame.entries,
                                frame.target,
                                frame.source_guard,
                                frame.target_guard,
                            ),
                            self.state,
                        );
                    }
                    stack.push(frame);
                }
                break;
            }
            while let Some(frame) = stack.last_mut() {
                if let Some(entry) = frame.entries.next() {
                    current = Some((entry?.path(), frame.target.clone(), None));
                    break;
                }
                let frame = stack.pop().unwrap();
                if self.req.operation == Operation::Move
                    && frame.skipped == self.state.skipped.load(Relaxed)
                {
                    self.pending.push(frame.removal);
                }
            }
        }
        Ok(())
    }

    fn apply(
        &mut self,
        src: &Path,
        id: FileId,
        meta: &Metadata,
        target: &Path,
        root: Option<&Root>,
        approval: Option<&Approval>,
    ) -> io::Result<Option<Frame>> {
        let moving = self.req.operation == Operation::Move;
        let merging = meta.is_dir() && approval.is_some();
        if moving && !merging && win32::same_volume(&id, &self.destination.id) {
            let (files, bytes) = match root {
                Some(r) => (r.files, r.bytes),
                None if meta.is_dir() => count(src, self.state)?,
                None => (1, meta.len()),
            };
            let handle = fsops::for_rename(src, &id, meta.is_dir())?;
            self.state.check()?;
            fsops::publish_guarded(&handle, target, approval.map(Approval::file).transpose()?)?;
            self.published.insert(id);
            self.state.files.fetch_add(files, Relaxed);
            self.state.bytes.fetch_add(bytes, Relaxed);
            return Ok(None);
        }
        let planned_copy = root.is_some()
            && !moving
            && !self.req.verify
            && approval.is_none()
            && target.file_name() == src.file_name();
        let (pin, info) = copy::pin(
            src,
            FILE_SHARE_READ
                | if meta.is_dir() && !planned_copy {
                    FILE_SHARE_WRITE
                } else {
                    0
                },
        )?;
        if win32::handle_id(&pin)? != id
            || info.is_dir() != meta.is_dir()
            || root.is_some_and(|r| r.source != Selected::new(id, &info))
        {
            return Err(issue(ErrorKind::InvalidData, src, "원본이 변경되었습니다."));
        }
        // Recheck the paths after a possible queue or conflict wait. Holding
        // the leaf alone does not verify its ancestors or the destination path.
        if planned_copy {
            let dest = &self.destination.path;
            if copy::checked_root(src)? != src
                || copy::checked_root(dest)? != *dest
                || win32::file_id(dest)? != self.destination.id
            {
                return Err(issue(
                    ErrorKind::InvalidData,
                    src,
                    "원본 또는 대상 경로가 변경되었습니다.",
                ));
            }
        }
        if planned_copy && info.is_file() {
            self.destination
                .copy_pinned(src, target, (pin, info), self.state)?;
            self.published.insert(win32::file_id(target)?);
            return Ok(None);
        }
        if info.is_dir() {
            if moving || self.req.verify {
                verify::ensure_plain_directory(src)?;
            }
            if !merging {
                fs::create_dir(target)?;
            }
            let dest_pin = copy::pin_destination(target)?;
            let dest_id = win32::handle_id(&dest_pin)?;
            self.published.insert(dest_id);
            if approval.is_some_and(|expected| expected.id != dest_id) {
                return Err(issue(
                    ErrorKind::InvalidData,
                    target,
                    "병합할 대상 폴더가 변경되었습니다.",
                ));
            }
            return Ok(Some(Frame {
                entries: fs::read_dir(src)?,
                target: target.to_owned(),
                planned_copy,
                source_guard: pin,
                target_guard: dest_pin,
                skipped: self.state.skipped.load(Relaxed),
                removal: staged::Removal::new(src, id, target, dest_id, true),
            }));
        }
        let dest_id = staged::publish_copy(
            src,
            target,
            approval.map(Approval::file).transpose()?,
            self.state,
            moving || self.req.verify,
            moving,
        )?;
        self.published.insert(dest_id);
        if moving {
            self.pending
                .push(staged::Removal::new(src, id, target, dest_id, false));
        }
        self.state.files.fetch_add(1, Relaxed);
        self.state.bytes.fetch_add(info.len(), Relaxed);
        Ok(None)
    }
}

struct Frame {
    entries: fs::ReadDir,
    target: PathBuf,
    planned_copy: bool,
    source_guard: File,
    target_guard: File,
    skipped: u64,
    removal: staged::Removal,
}

pub(crate) fn run(
    req: &Request,
    state: &Progress,
    resolve: impl FnMut(&Conflict) -> io::Result<Decision>,
) -> io::Result<()> {
    run_checked(req, state, None, None, resolve, |_| {})
}

pub(crate) fn run_checked(
    req: &Request,
    state: &Progress,
    retry: Option<&copy::retry::Retry>,
    selected: Option<&Selection>,
    resolve: impl FnMut(&Conflict) -> io::Result<Decision>,
    mut changed: impl FnMut(Change<'_>),
) -> io::Result<()> {
    let outcome = (|| {
        state.check()?;
        let _guards = retry.map(copy::retry::Retry::validate).transpose()?;
        let destination = copy::Destination::open(&req.destination)?;
        let dest = &destination.path;
        if selected.is_some_and(|s| s.dest != destination.id) {
            return Err(issue(
                ErrorKind::InvalidData,
                dest,
                "대기 중 대상 폴더가 바뀌었습니다. 다시 선택하세요.",
            ));
        }
        let roots = plan(req, dest, state, selected)?;
        if let Some(retry) = retry
            && !matches!(roots.as_slice(),[root] if root.source.id==retry.source_id() && root.path==retry.source && *dest==retry.destination)
        {
            return Err(issue(
                ErrorKind::InvalidData,
                &retry.source,
                "재시도할 원본 또는 대상이 변경되었습니다.",
            ));
        }
        let mut job = Job {
            req,
            state,
            policy: req.policy,
            ask: resolve,
            destination: &destination,
            changed: &mut changed,
            pending: Vec::new(),
            published: HashSet::new(),
        };
        for (index, root) in roots.iter().enumerate() {
            let result = job.transfer_root(root);
            if let Err(e) = result {
                let remaining = roots.len() - index - 1;
                let mut message = format!("{e}");
                if remaining > 0 {
                    message.push_str(&format!(
                        " · 이후 선택 항목 {remaining}개는 시작하지 않았습니다."
                    ));
                }
                if !job.pending.is_empty() && req.operation == Operation::Move {
                    message.push_str(" · 반영된 사본과 삭제 대기 중인 원본은 보존했습니다.");
                }
                return Err(issue(e.kind(), &root.path, &message));
            }
        }
        // Cross-volume files and merged directories retain their sources until
        // every selected item is safely published. Children precede directories.
        for item in job.pending {
            item.finish(state)?;
            if item.target.parent() == Some(dest.as_path()) {
                (job.changed)(Change::Removed {
                    source: &item.source,
                    directory: item.dir,
                });
            }
        }
        Ok(())
    })();
    if let Err(e) = &outcome
        && e.kind() != ErrorKind::Interrupted
    {
        state.failed.fetch_add(1, Relaxed);
    }
    outcome
}
