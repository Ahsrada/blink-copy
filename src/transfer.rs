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
    id: FileId,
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
        if let Some(selection) = selected {
            let index = roots.len();
            if selection.sources.get(index) != Some(&Selected::new(id, &m)) {
                return Err(issue(
                    ErrorKind::InvalidData,
                    &path,
                    "대기 중 원본이 바뀌었습니다. 다시 선택하세요.",
                ));
            }
            if let Some(previous) = selection.targets.get(index)
                && &target_stamp(&target)? != previous
            {
                return Err(issue(
                    ErrorKind::InvalidData,
                    &target,
                    "대기 중 대상이 바뀌었습니다. 다시 선택하세요.",
                ));
            }
        }
        if req.policy != Policy::KeepBoth && !names.insert(name.to_string_lossy().to_lowercase()) {
            return Err(issue(
                ErrorKind::AlreadyExists,
                &target,
                "선택한 항목의 이름이 중복됩니다. 두 항목 모두 유지를 선택하세요.",
            ));
        }
        match fs::symlink_metadata(&target) {
            Ok(_) if win32::file_id(&target)? == id => {
                return Err(issue(
                    ErrorKind::AlreadyExists,
                    &target,
                    "원본과 대상이 같습니다.",
                ));
            }
            Ok(_) if req.policy == Policy::Refuse => {
                return Err(issue(ErrorKind::AlreadyExists, &target, "이미 존재합니다."));
            }
            Ok(_) => {
                existing.insert(win32::file_id(&target)?);
            }
            Err(e) if e.kind() == ErrorKind::NotFound => {}
            Err(e) => return Err(e),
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
            id,
            files,
            bytes,
        });
    }
    for root in &roots {
        if existing.contains(&root.id) {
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
}

struct Job<'a, F> {
    req: &'a Request,
    state: &'a Progress,
    policy: Policy,
    ask: F,
    destination_id: FileId,
    pending: Vec<staged::Removal>,
    published: HashSet<FileId>,
}

impl<F: FnMut(&Conflict) -> io::Result<Decision>> Job<'_, F> {
    fn decide(
        &mut self,
        src: &Path,
        target: &Path,
        source: &Metadata,
        existing: &Metadata,
    ) -> io::Result<Policy> {
        if self.policy != Policy::Ask {
            return Ok(self.policy);
        }
        let decision = (self.ask)(&Conflict {
            source: src.to_path_buf(),
            target: target.to_path_buf(),
            source_bytes: source.len(),
            target_bytes: existing.len(),
            source_modified: source.modified().ok(),
            target_modified: existing.modified().ok(),
            source_dir: source.is_dir(),
            target_dir: existing.is_dir(),
        })?;
        self.state.check()?;
        if decision.all {
            self.policy = decision.action;
        }
        Ok(decision.action)
    }

    fn transfer_root(&mut self, root: &Root, dest: &Path) -> io::Result<()> {
        let mut stack = Vec::new();
        let mut current = Some((root.path.clone(), dest.to_owned(), Some(root)));
        while let Some((src, parent, selection)) = current.take() {
            self.state.check()?;
            let (id, meta) = inspect(&src)?;
            if selection.is_some_and(|r| r.id != id) {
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
                        let (pin, existing) = copy::pin(
                            &target,
                            FILE_SHARE_READ
                                | FILE_SHARE_DELETE
                                | if meta.is_dir() { FILE_SHARE_WRITE } else { 0 },
                        )?;
                        let target_id = win32::handle_id(&pin)?;
                        if target_id == id {
                            return Err(issue(
                                ErrorKind::AlreadyExists,
                                &target,
                                "원본과 대상이 같습니다.",
                            ));
                        }
                        let displayed = if self.policy == Policy::Ask {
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
                            &consent_source.insert(guard).1
                        } else {
                            &meta
                        };
                        match self.decide(&src, &target, displayed, &existing)? {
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
                            Policy::Overwrite if meta.is_dir() == existing.is_dir() => {
                                // A case-sensitive source or a short-name alias can
                                // map two different inputs to one destination.
                                if self.published.contains(&target_id) {
                                    return Err(issue(
                                        ErrorKind::AlreadyExists,
                                        &target,
                                        "이 작업에서 이미 반영한 항목입니다. 중복 원본을 보존했습니다.",
                                    ));
                                }
                                approved = Some(Approval {
                                    id: target_id,
                                    _pin: pin,
                                });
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
                match result {
                    Ok(Some(frame)) => stack.push(frame),
                    Ok(None) => {}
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
        let dest_parent = target
            .parent()
            .ok_or_else(|| Error::other("대상 폴더 없음"))?;
        let approved = approval.map(|a| &a.id);
        let moving = self.req.operation == Operation::Move;
        let merging = meta.is_dir() && approved.is_some();
        if moving && !merging && win32::same_volume(&id, &self.destination_id) {
            let (files, bytes) = match root {
                Some(r) => (r.files, r.bytes),
                None if meta.is_dir() => count(src, self.state)?,
                None => (1, meta.len()),
            };
            let handle = fsops::for_rename(src, &id, meta.is_dir())?;
            self.state.check()?;
            fsops::publish(&handle, target, approved)?;
            self.published.insert(id);
            self.state.files.fetch_add(files, Relaxed);
            self.state.bytes.fetch_add(bytes, Relaxed);
            return Ok(None);
        }
        let (pin, info) = copy::pin(
            src,
            FILE_SHARE_READ | if meta.is_dir() { FILE_SHARE_WRITE } else { 0 },
        )?;
        if win32::handle_id(&pin)? != id || info.is_dir() != meta.is_dir() {
            return Err(issue(ErrorKind::InvalidData, src, "원본이 변경되었습니다."));
        }
        if !moving
            && !self.req.verify
            && approved.is_none()
            && target.file_name() == src.file_name()
            && root.is_some()
        {
            copy::copy(&[src.to_owned()], dest_parent, self.state)?;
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
            if approved.is_some_and(|expected| *expected != dest_id) {
                return Err(issue(
                    ErrorKind::InvalidData,
                    target,
                    "병합할 대상 폴더가 변경되었습니다.",
                ));
            }
            return Ok(Some(Frame {
                entries: fs::read_dir(src)?,
                target: target.to_owned(),
                _source: pin,
                _dest: dest_pin,
                skipped: self.state.skipped.load(Relaxed),
                removal: staged::Removal::new(src, id, target, dest_id, true),
            }));
        }
        let dest_id = staged::publish_copy(
            src,
            target,
            approved,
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
    _source: File,
    _dest: File,
    skipped: u64,
    removal: staged::Removal,
}

pub(crate) fn run(
    req: &Request,
    state: &Progress,
    resolve: impl FnMut(&Conflict) -> io::Result<Decision>,
) -> io::Result<()> {
    run_checked(req, state, None, None, resolve)
}

pub(crate) fn run_checked(
    req: &Request,
    state: &Progress,
    retry: Option<&copy::retry::Retry>,
    selected: Option<&Selection>,
    resolve: impl FnMut(&Conflict) -> io::Result<Decision>,
) -> io::Result<()> {
    let outcome = (|| {
        state.check()?;
        let _guards = retry.map(copy::retry::Retry::validate).transpose()?;
        let dest = copy::checked_root(&req.destination)?;
        let destination = copy::pin_destination(&dest)?;
        let destination_id = win32::handle_id(&destination)?;
        if selected.is_some_and(|s| s.dest != destination_id) {
            return Err(issue(
                ErrorKind::InvalidData,
                &dest,
                "대기 중 대상 폴더가 바뀌었습니다. 다시 선택하세요.",
            ));
        }
        let roots = plan(req, &dest, state, selected)?;
        if let Some(retry) = retry
            && !matches!(roots.as_slice(),[root] if root.id==retry.source_id() && root.path==retry.source && dest==retry.destination)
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
            destination_id,
            pending: Vec::new(),
            published: HashSet::new(),
        };
        for (index, root) in roots.iter().enumerate() {
            let result = job.transfer_root(root, &dest);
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
