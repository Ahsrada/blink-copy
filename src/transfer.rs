//! Explicit copy/move operations. Ordinary, conflict-free copies keep the bounded pipeline.
#[cfg(test)]
#[path = "transfer/cloud_tests.rs"]
mod cloud_tests;
#[path = "transfer/conflicts.rs"]
mod conflicts;
use conflicts::{Conflicts, Item, Work};
pub(crate) use conflicts::{Reply, Resolver};
#[path = "transfer/fsops.rs"]
pub(crate) mod fsops;
#[path = "transfer/onedrive.rs"]
mod onedrive;
#[path = "transfer/parallel.rs"]
mod parallel;
pub(crate) const LARGE: u64 = 64 << 20;
#[cfg(test)]
#[path = "transfer/selection_tests.rs"]
mod selection_tests;
#[path = "transfer/staged.rs"]
mod staged;
#[cfg(test)]
#[path = "transfer/tests.rs"]
mod tests;
use crate::{
    cloud,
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

// Traversal handles may have closed during a conflict wait or delayed move.
// Reopen both parent chains from the root without following reparse points.
fn pin_parents(parents: [&Path; 2]) -> io::Result<Vec<File>> {
    let mut guards = Vec::new();
    for (index, parent) in parents.into_iter().enumerate() {
        for dir in parent
            .ancestors()
            .filter(|d| d.parent().is_some())
            .collect::<Vec<_>>()
            .into_iter()
            .rev()
        {
            guards.push(if index == 0 {
                onedrive::pin_directory(dir)?
            } else {
                copy::pin_destination(dir)?
            });
        }
    }
    Ok(guards)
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
    directory: bool,
    len: u64,
    modified: Option<SystemTime>,
    created: Option<SystemTime>,
}

impl Selected {
    fn new(id: FileId, m: &Metadata) -> Self {
        Self {
            id,
            directory: m.is_dir(),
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
    let path = copy::destination_root(&req.destination)?;
    let dest = win32::file_id(&path)?;
    let mut sources = Vec::with_capacity(req.sources.len());
    let mut targets = Vec::new();
    for source in &req.sources {
        if state.cancelled.load(Relaxed) {
            return Err(ErrorKind::Interrupted.into());
        }
        let source = onedrive::checked_source(source, req.operation)?;
        let (id, meta) = onedrive::inspect(&source)?;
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
    let synced = cloud::in_onedrive(path);
    let check = |p: &Path, m: &Metadata| {
        if synced {
            onedrive::supported(p, m)
        } else {
            copy::supported(p, m)
        }
    };
    let m = fs::symlink_metadata(path)?;
    check(path, &m)?;
    if m.is_file() {
        return Ok((1, m.len()));
    }
    let mut stack = vec![(onedrive::pin_directory(path)?, fs::read_dir(path)?)];
    let mut files = 0u64;
    let mut bytes = 0u64;
    while let Some((_, entries)) = stack.last_mut() {
        state.check()?;
        let Some(entry) = entries.next() else {
            stack.pop();
            continue;
        };
        let entry = entry?;
        if entry.file_type()?.is_symlink() {
            continue;
        }
        let m = entry.metadata()?;
        if m.is_file() {
            if synced {
                onedrive::supported(&entry.path(), &m)?;
            } else if copy::supported(path, &m).is_err() {
                copy::supported(&entry.path(), &m)?;
            }
            files += 1;
            bytes = bytes
                .checked_add(m.len())
                .ok_or_else(|| Error::other("파일 크기 합계 초과"))?;
        } else {
            let p = entry.path();
            check(&p, &m)?;
            stack.push((onedrive::pin_directory(&p)?, fs::read_dir(&p)?));
        }
    }
    Ok((files, bytes))
}

fn verify_passes(req: &Request, dest: &FileId, source: &Path, id: &FileId) -> u64 {
    match req.operation {
        Operation::Move if win32::same_volume(id, dest) => 0,
        Operation::Move => 2,
        Operation::Copy => u64::from(req.verify || cloud::in_onedrive(source)),
    }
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
    let dest_id = win32::file_id(dest)?;
    let mut roots = Vec::new();
    let mut ids = HashSet::new();
    let mut names = std::collections::BTreeSet::new();
    let mut existing = HashSet::new();
    for input in &req.sources {
        state.check()?;
        let path = onedrive::checked_source(input, req.operation)?;
        let (id, m) = onedrive::inspect(&path)?;
        if path.file_name().is_none() || parents.contains(&id) || !ids.insert(id) {
            return Err(issue(
                ErrorKind::InvalidInput,
                &path,
                "루트, 중복 선택 또는 원본 내부의 대상입니다.",
            ));
        }
        let name = path.file_name().unwrap();
        let target = dest.join(name);
        copy::local_target(&target)?;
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
            && !names.insert(copy::Name::of(name))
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
            count(&path, state).map_err(|e| match e.kind() {
                ErrorKind::Interrupted => e,
                kind => issue(
                    kind,
                    &path,
                    &format!(
                        "작업을 시작하지 않았습니다. 다음 항목의 권한과 상태를 확인하거나 빼고 다시 선택하세요.\n{e}"
                    ),
                ),
            })?
        } else {
            (1, m.len())
        };
        state.total_files.fetch_add(files, Relaxed);
        state.total_bytes.fetch_add(bytes, Relaxed);
        state.verify_bytes.fetch_add(
            bytes.saturating_mul(verify_passes(req, &dest_id, &path, &id)),
            Relaxed,
        );
        roots.push(Root {
            path,
            source,
            target: prior,
            files,
            bytes,
        });
    }
    let mut previous = None;
    for root in &roots {
        state.check()?;
        if existing.contains(&root.source.id) {
            return Err(issue(
                ErrorKind::InvalidInput,
                &root.path,
                "다른 선택 항목이 이 원본을 덮어쓸 수 있습니다.",
            ));
        }
        if previous == root.path.parent() {
            continue;
        }
        previous = root.path.parent();
        for ancestor in root.path.ancestors().skip(1) {
            let parent_id = onedrive::parent_id(ancestor)?;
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

impl<F: Resolver> Job<'_, F> {
    fn skippable(&self, src: &Path, root: bool) -> bool {
        self.req.operation == Operation::Copy
            && !cloud::in_onedrive(src)
            && !(root && self.req.sources.len() == 1)
    }

    fn existing(
        &self,
        path: &Path,
        directory: bool,
        root: Option<&Root>,
        prepare: bool,
    ) -> io::Result<Existing> {
        let sharing =
            FILE_SHARE_READ | FILE_SHARE_DELETE | if directory { FILE_SHARE_WRITE } else { 0 };
        let (file, id, meta) = if prepare && let Ok((pin, meta)) = copy::pin(path, sharing) {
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
            #[cfg(test)]
            tests::PREPARED.set(tests::PREPARED.get() + 1);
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

    // Only a flat selection of independent new files can bypass per-item
    // conflict resolution. Keep source and destination parents pinned until
    // all workers finish, including on cancellation and partial failure.
    fn batch(&mut self, roots: &[Root]) -> io::Result<usize> {
        if self.req.operation != Operation::Copy || self.req.verify || roots.len() < copy::BATCH_MIN
        {
            return Ok(0);
        }
        let parent = roots[0].path.parent().unwrap();
        let limit = self.destination.pool_limit(&roots[0].path);
        let mut names = std::collections::BTreeSet::new();
        for root in roots {
            if root.source.directory
                || cloud::in_onedrive(&root.path)
                || root.bytes > limit
                || root.target.is_some()
                || root.path.parent() != Some(parent)
                || !names.insert(copy::Name::of(root.path.file_name().unwrap()))
            {
                return Ok(0);
            }
        }
        let dest = &self.destination.path;
        let Ok(_parents) = pin_parents([parent, dest]) else {
            return Ok(0);
        };
        if win32::file_id(dest)? != self.destination.id {
            return Err(issue(
                ErrorKind::InvalidData,
                dest,
                "대상 폴더가 변경되었습니다.",
            ));
        }
        let submitted = self.destination.copy_selection(
            roots.len(),
            self.state,
            |index| {
                let root = &roots[index];
                let source = &root.path;
                let target = dest.join(source.file_name().unwrap());
                copy::local_target(&target)?;
                match fs::symlink_metadata(&target) {
                    Ok(_) => return Ok(None),
                    Err(e) if e.kind() == ErrorKind::NotFound => {}
                    Err(e) => return Err(issue(e.kind(), &target, &e.to_string())),
                }
                let (pin, info) = copy::peek(source).inspect_err(|e| {
                    self.state
                        .remember_failure(source, &target, Some(root.source.id), None, e);
                })?;
                if Selected::new(win32::handle_id(&pin)?, &info) != root.source {
                    return Err(issue(
                        ErrorKind::InvalidData,
                        source,
                        "선택한 원본이 변경되었습니다.",
                    ));
                }
                Ok(Some((source.clone(), pin, info.len())))
            },
            |source, target| {
                (self.changed)(Change::Published {
                    source,
                    target,
                    directory: false,
                    replaced: false,
                    renamed: false,
                })
            },
        )?;
        // A late collision falls back to the ordinary resolver. Already
        // published files must remain protected from subsequent overwrites.
        if submitted < roots.len() {
            for root in &roots[..submitted] {
                match win32::file_id(&dest.join(root.path.file_name().unwrap())) {
                    Ok(id) => {
                        self.published.insert(id);
                    }
                    Err(e) if e.kind() == ErrorKind::NotFound => {}
                    Err(e) => return Err(e),
                }
            }
        }
        Ok(submitted)
    }

    fn transfer(&mut self, roots: &[Root]) -> io::Result<()> {
        let first = self.batch(roots)?;
        let state = self.state;
        std::thread::scope(|scope| {
            let mut pool = parallel::Pool::new(scope, state);
            self.walk(&roots[first..], &mut pool)
        })
    }

    fn walk(&mut self, roots: &[Root], pool: &mut parallel::Pool<'_, '_>) -> io::Result<()> {
        let mut roots = roots.iter();
        let mut stack = Vec::<Frame>::new();
        let mut conflicts = Conflicts::default();
        let mut preserve = HashSet::new();
        let mut directories = Vec::new();
        loop {
            let idle = stack.is_empty() && roots.len() == 0;
            if idle {
                pool.drain(self)?;
            }
            let work = if (stack.is_empty() || !conflicts.directory_next())
                && let Some(work) = conflicts.next(idle, &self.ask, self.state)?
            {
                work
            } else if let Some(frame) = stack.last_mut() {
                let Some(entry) = frame.entries.next() else {
                    pool.drain(self)?;
                    stack.pop();
                    continue;
                };
                let entry = entry?;
                let source = entry.path();
                if entry.file_type()?.is_symlink() {
                    if self.req.operation == Operation::Move {
                        preserve.extend(source.ancestors().skip(1).map(Path::to_owned));
                    }
                    self.state.skip_link(source);
                    continue;
                }
                Item {
                    source,
                    parent: frame.target.clone(),
                    root: None,
                }
                .into()
            } else if let Some(root) = roots.next() {
                Item {
                    source: root.path.clone(),
                    parent: self.destination.path.clone(),
                    root: Some(root),
                }
                .into()
            } else {
                break;
            };
            // A cancellation after the final publication cannot undo it.
            self.state.check()?;
            let mut frame = match self.transfer_item(work, &mut conflicts, &mut preserve, pool) {
                Ok(Some(frame)) => frame,
                Ok(None) => continue,
                Err(e) => {
                    let mut message = e.to_string();
                    if roots.len() > 0 {
                        message.push_str(&format!(
                            " · 이후 선택 항목 {}개는 시작하지 않았습니다.",
                            roots.len()
                        ));
                    }
                    if !self.pending.is_empty() && self.req.operation == Operation::Move {
                        message.push_str(" · 반영된 사본과 삭제 대기 중인 원본은 보존했습니다.");
                    }
                    return Err(Error::new(e.kind(), message));
                }
            };
            if let Some(removal) = frame.removal.take() {
                directories.push(removal);
            }
            stack.push(frame);
        }
        // A deferred child may finish long after its parent's iterator.
        // Reverse creation order still puts children before their parents.
        self.pending.extend(
            directories
                .into_iter()
                .rev()
                .filter(|d| !preserve.contains(&d.source)),
        );
        Ok(())
    }

    fn skip(
        &self,
        src: &Path,
        id: &FileId,
        root: Option<&Root>,
        preserve: &mut HashSet<PathBuf>,
    ) -> io::Result<()> {
        let (skipped, size) = if let Some(root) = root {
            (root.files, root.bytes)
        } else {
            count(src, self.state)?
        };
        self.state.skipped_bytes.fetch_add(size, Relaxed);
        let unchecked = size.saturating_mul(verify_passes(self.req, &self.destination.id, src, id));
        let _ = self
            .state
            .verify_bytes
            .try_update(Relaxed, Relaxed, |n| Some(n.saturating_sub(unchecked)));
        self.state.skipped.fetch_add(skipped.max(1), Relaxed);
        if self.req.operation == Operation::Move && root.is_none() {
            preserve.extend(src.ancestors().skip(1).map(Path::to_owned));
        }
        Ok(())
    }

    fn transfer_item<'r>(
        &mut self,
        work: Work<'r>,
        conflicts: &mut Conflicts<'r>,
        preserve: &mut HashSet<PathBuf>,
        pool: &mut parallel::Pool<'_, '_>,
    ) -> io::Result<Option<Frame>> {
        let Work {
            item:
                Item {
                    source: src,
                    parent,
                    root: selection,
                },
            mut consent,
            mut guards,
            expected,
        } = work;
        if selection.is_some() && guards.is_empty() && cloud::in_onedrive(&src) {
            guards = pin_parents([src.parent().unwrap(), &parent])?;
        }
        let (id, meta) = onedrive::inspect(&src)?;
        let source = Selected::new(id, &meta);
        if selection.is_some_and(|r| r.source != source)
            || expected
                .as_ref()
                .is_some_and(|(original, _)| *original != source)
        {
            return Err(issue(
                ErrorKind::InvalidData,
                &src,
                "선택한 원본이 변경되었습니다.",
            ));
        }
        let natural = parent.join(src.file_name().ok_or_else(|| Error::other("잘못된 이름"))?);
        if expected.is_none()
            && pool.eligible(self, &src, &source)
            && !pool.overlaps(&src, &natural)
            && matches!(fs::symlink_metadata(&natural), Err(e) if e.kind() == ErrorKind::NotFound)
            && pool.pin(self, &src, &natural)?
        {
            pool.push(self, src, natural, source, selection.is_some())?;
            return Ok(None);
        }
        pool.drain(self)?;
        // Neither non-destructive answer depends on the old target still
        // being present. Never grant replacement consent to its successor.
        let mut keep_both = false;
        if let Some(answer) = &consent {
            if answer.decision.all {
                self.policy = answer.decision.action;
            }
            match answer.decision.action {
                Policy::Skip => {
                    self.skip(&src, &id, selection, preserve)?;
                    return Ok(None);
                }
                Policy::KeepBoth => keep_both = true,
                _ => {}
            }
        }
        let mut suffix = if keep_both { 2 } else { 1 };
        let mut target = if keep_both {
            numbered(&natural, suffix, meta.is_dir())
        } else {
            natural.clone()
        };
        // Keep the exact source shown to the user pinned until publication,
        // even if a numbered target has to be tried more than once.
        let mut _consent_source = None;
        loop {
            self.state.check()?;
            let mut approved = None;
            if cloud::in_onedrive(&target) {
                return Err(issue(
                    ErrorKind::Unsupported,
                    &target,
                    "OneDrive 대상은 탐색기를 사용하세요.",
                ));
            }
            match fs::symlink_metadata(&target) {
                Ok(_) if keep_both => {
                    suffix += 1;
                    target = numbered(&natural, suffix, meta.is_dir());
                    continue;
                }
                Ok(_) => {
                    let waiting =
                        conflicts.busy() || (expected.is_none() && conflicts.directory_next());
                    let (existing, mut decision) = if let Some(answer) = consent.take() {
                        _consent_source = Some(answer.source);
                        if target_stamp(&target)?.as_ref() != expected.as_ref().map(|(_, t)| t) {
                            return Err(issue(
                                ErrorKind::InvalidData,
                                &target,
                                "확인 중 대상이 변경되었습니다.",
                            ));
                        }
                        (answer.existing, Some(answer.decision))
                    } else {
                        // An unshown collision needs only an identity stamp.
                        // Acquire replacement locks when it can be decided.
                        let prepare = self.policy == Policy::Overwrite
                            || (self.policy == Policy::Ask && !waiting);
                        let mut existing =
                            self.existing(&target, meta.is_dir(), selection, prepare)?;
                        if expected
                            .as_ref()
                            .is_some_and(|(_, t)| *t != Selected::new(existing.id, &existing.meta))
                        {
                            existing.approval = Err("대기 중 대상이 변경되어 덮어쓸 수 없습니다.");
                        }
                        (existing, None)
                    };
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
                    if decision.is_none() && ask {
                        let item = || Item {
                            source: src.clone(),
                            parent: parent.clone(),
                            root: selection,
                        };
                        if waiting {
                            conflicts.defer(item(), source, existing, None)?;
                            return Ok(None);
                        }
                        let sharing = FILE_SHARE_READ
                            | FILE_SHARE_DELETE
                            | if meta.is_dir() { FILE_SHARE_WRITE } else { 0 };
                        let (guard, displayed, displayed_id) =
                            match onedrive::pin_for_prompt(&src, sharing) {
                                Ok(pinned) => pinned,
                                Err(e)
                                    if meta.is_file()
                                        && self.skippable(&src, selection.is_some()) =>
                                {
                                    self.state.skip_failure(&src, &target, e)?;
                                    return Ok(None);
                                }
                                Err(e) => return Err(e),
                            };
                        if Selected::new(displayed_id, &displayed) != source {
                            return Err(issue(
                                ErrorKind::InvalidData,
                                &src,
                                "확인할 원본이 바뀌었습니다.",
                            ));
                        }
                        let reply = self.ask.ask(&Conflict {
                            source: src.clone(),
                            target: target.clone(),
                            source_bytes: displayed.len(),
                            target_bytes: existing.meta.len(),
                            source_modified: displayed.modified().ok(),
                            target_modified: existing.meta.modified().ok(),
                            source_dir: displayed.is_dir(),
                            target_dir: existing.meta.is_dir(),
                            protected: existing.approval.as_ref().err().copied(),
                        })?;
                        self.state.check()?;
                        match reply {
                            Reply::Ready(d) => {
                                _consent_source = Some(guard);
                                decision = Some(d);
                            }
                            Reply::Pending(rx) => {
                                conflicts.defer(item(), source, existing, Some((guard, rx)))?;
                                return Ok(None);
                            }
                        }
                    }
                    if let Some(d) = decision
                        && d.all
                    {
                        self.policy = d.action;
                    }
                    match decision.map_or(self.policy, |d| d.action) {
                        Policy::Skip => {
                            self.skip(&src, &id, selection, preserve)?;
                            return Ok(None);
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
                // An unshown collision may have disappeared. Publish without
                // replacement, never inheriting consent for a missing target.
                Err(e) if e.kind() == ErrorKind::NotFound && (keep_both || consent.is_none()) => {}
                Err(e) => return Err(issue(e.kind(), &target, &e.to_string())),
            }
            let result = self.apply(
                &src,
                id,
                &meta,
                &natural,
                &mut target,
                &mut suffix,
                keep_both,
                selection,
                approved.as_ref(),
            );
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
                    let error = issue(e.kind(), &src, &e.to_string());
                    if meta.is_dir() || !self.skippable(&src, selection.is_some()) {
                        return Err(error);
                    }
                    self.state.skip_failure(&src, &target, error)?;
                    return Ok(None);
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
            if let Some(mut frame) = frame {
                frame._parents = guards;
                return Ok(Some(frame));
            }
            return Ok(None);
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn apply(
        &mut self,
        src: &Path,
        id: FileId,
        meta: &Metadata,
        natural: &Path,
        target: &mut PathBuf,
        suffix: &mut u32,
        keep_both: bool,
        root: Option<&Root>,
        approval: Option<&Approval>,
    ) -> io::Result<Option<Frame>> {
        let moving = self.req.operation == Operation::Move;
        let synced = cloud::in_onedrive(src);
        if moving && synced {
            return Err(onedrive::move_error(src));
        }
        let merging = meta.is_dir() && approval.is_some();
        if moving && !merging && win32::same_volume(&id, &self.destination.id) {
            let (files, bytes) = match root {
                Some(r) => (r.files, r.bytes),
                None if meta.is_dir() => count(src, self.state)?,
                None => (1, meta.len()),
            };
            let handle = fsops::for_rename(src, &id, meta.is_dir())?;
            self.state.check()?;
            let published =
                fsops::publish_guarded(&handle, target, approval.map(Approval::file).transpose()?)?;
            self.published.insert(published);
            self.state.files.fetch_add(files, Relaxed);
            self.state.bytes.fetch_add(bytes, Relaxed);
            return Ok(None);
        }
        let planned_copy =
            root.is_some() && !synced && !moving && !self.req.verify && approval.is_none();
        let (pin, info) = if synced {
            onedrive::prepare(src, &Selected::new(id, meta), self.state)?
        } else {
            let (pin, info) = if planned_copy && meta.is_file() {
                copy::peek(src)?
            } else {
                let sharing = if meta.is_dir() && !planned_copy {
                    FILE_SHARE_WRITE
                } else {
                    0
                };
                copy::pin(src, FILE_SHARE_READ | sharing)?
            };
            if win32::handle_id(&pin)? != id
                || info.is_dir() != meta.is_dir()
                || root.is_some_and(|r| r.source != Selected::new(id, &info))
            {
                return Err(issue(ErrorKind::InvalidData, src, "원본이 변경되었습니다."));
            }
            (pin, info)
        };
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
            if planned_copy {
                let entries = fs::read_dir(src)?;
                let staged = self
                    .destination
                    .stage_directory(src, pin, entries, target, self.state)?;
                let local_ntfs = self.destination.local_ntfs();
                loop {
                    match staged.publish_at(target, local_ntfs) {
                        Ok(dest_id) => {
                            self.published.insert(dest_id);
                            break;
                        }
                        Err(win32::RenameError::Failed(e))
                            if keep_both
                                && e.kind() == ErrorKind::AlreadyExists
                                && staged.is_unmoved() =>
                        {
                            *suffix += 1;
                            *target = numbered(natural, *suffix, true);
                        }
                        Err(error) => return Err(staged.finish_error(error, target, self.state)),
                    }
                }
                let settled = staged.settle(target, self.state);
                if settled.is_err() {
                    (self.changed)(Change::Published {
                        source: src,
                        target,
                        directory: true,
                        replaced: false,
                        renamed: false,
                    });
                }
                return settled.map(|()| None);
            }
            if moving || synced || self.req.verify {
                verify::ensure_plain_directory(src)?;
            }
            if !merging {
                fs::create_dir(&*target)?;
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
                target: target.clone(),
                _source_guard: pin,
                _target_guard: dest_pin,
                _parents: Vec::new(),
                removal: moving.then(|| staged::Removal::new(src, id, target, dest_id, true)),
            }));
        }
        let dest_id = staged::publish_copy(
            src,
            target,
            approval.map(Approval::file).transpose()?,
            self.state,
            moving || synced || self.req.verify,
            false,
            info.len(),
        )?;
        self.published.insert(dest_id);
        if moving {
            self.pending
                .push(staged::Removal::new(src, id, target, dest_id, false));
        }
        Ok(None)
    }
}

struct Frame {
    entries: fs::ReadDir,
    target: PathBuf,
    _source_guard: File,
    _target_guard: File,
    _parents: Vec<File>,
    removal: Option<staged::Removal>,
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
    changed: impl FnMut(Change<'_>),
) -> io::Result<()> {
    run_resolved(req, state, retry, selected, resolve, changed)
}

pub(crate) fn run_resolved(
    req: &Request,
    state: &Progress,
    retry: Option<&copy::retry::Retry>,
    selected: Option<&Selection>,
    resolve: impl Resolver,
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
        job.transfer(&roots)?;
        // Cross-volume files and merged directories retain their sources until
        // every selected item is safely published. Children precede directories.
        let files = job.pending.partition_point(|item| !item.dir);
        let (files, directories) = job.pending.split_at(files);
        let mut kept = HashSet::new();
        let mut settle = |item: &staged::Removal, removed: bool, kept: &mut HashSet<PathBuf>| {
            if !removed {
                kept.extend(item.source.ancestors().skip(1).map(Path::to_owned));
            } else if item.target.parent() == Some(dest.as_path()) {
                (job.changed)(Change::Removed {
                    source: &item.source,
                    directory: item.dir,
                });
            }
        };
        if parallel::independent(files) && destination.pool_limit(&files[0].source) == u64::MAX {
            parallel::remove(files, state, |item, removed| {
                settle(item, removed, &mut kept)
            })?;
        } else {
            for item in files {
                settle(item, item.finish(false, state)?, &mut kept);
            }
        }
        for item in directories {
            if !kept.contains(&item.source) {
                settle(item, item.finish(false, state)?, &mut kept);
            }
        }
        Ok(())
    })();
    state.report(outcome)
}
