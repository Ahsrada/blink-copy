use std::{
    cell::OnceCell,
    collections::{BTreeSet, HashSet},
    fs::{self, File, Metadata, OpenOptions},
    hash::{BuildHasher, RandomState},
    io::{self, Error, ErrorKind},
    os::windows::{
        ffi::OsStrExt,
        fs::{MetadataExt, OpenOptionsExt},
    },
    path::{self, Component, Path, PathBuf, Prefix},
    sync::atomic::{AtomicBool, Ordering::Relaxed},
    thread,
};

use windows_sys::Win32::Foundation::GENERIC_READ;
use windows_sys::Win32::Storage::FileSystem::{
    DELETE, FILE_ATTRIBUTE_OFFLINE, FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS,
    FILE_ATTRIBUTE_RECALL_ON_OPEN, FILE_ATTRIBUTE_REPARSE_POINT, FILE_FLAG_BACKUP_SEMANTICS,
    FILE_FLAG_OPEN_REPARSE_POINT, FILE_READ_ATTRIBUTES, FILE_SHARE_DELETE, FILE_SHARE_READ,
    FILE_SHARE_WRITE,
};

const SHARE_ALL: u32 = FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE;

use crate::{storage, win32};

#[path = "copy/pipeline.rs"]
mod pipeline;
#[path = "copy/progress.rs"]
pub(crate) mod progress;
#[path = "copy/retry.rs"]
pub(crate) mod retry;

pub use self::progress::Progress;

#[cfg(test)]
mod tests;

fn at(path: &Path, error: Error) -> Error {
    Error::new(error.kind(), format!("{}  {error}", path.display()))
}

// Compare native names without folding unpaired UTF-16 units into U+FFFD.
pub(crate) struct Name(Vec<u16>);

impl Name {
    pub(crate) fn of(name: &std::ffi::OsStr) -> Self {
        Self(name.encode_wide().collect())
    }
}

impl Ord for Name {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        use windows_sys::Win32::Globalization::{CSTR_EQUAL, CompareStringOrdinal};
        // Both are live Windows file-name components with explicit UTF-16 lengths.
        let order = unsafe {
            CompareStringOrdinal(
                self.0.as_ptr(),
                self.0.len() as i32,
                other.0.as_ptr(),
                other.0.len() as i32,
                1,
            )
        };
        if order == 0 {
            self.0.cmp(&other.0)
        } else {
            order.cmp(&CSTR_EQUAL)
        }
    }
}
impl PartialOrd for Name {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}
impl PartialEq for Name {
    fn eq(&self, other: &Self) -> bool {
        self.cmp(other).is_eq()
    }
}
impl Eq for Name {}

pub(crate) fn supported(path: &Path, metadata: &Metadata) -> io::Result<()> {
    // An ordinary parent selection must never feed a nested sync root into
    // the unverified worker pipeline, even when the root has no reparse tag.
    if metadata.is_dir() && crate::cloud::in_onedrive(path) {
        return Err(at(
            path,
            Error::new(ErrorKind::Unsupported, "OneDrive 폴더를 따로 선택하세요."),
        ));
    }
    let excluded = FILE_ATTRIBUTE_REPARSE_POINT
        | FILE_ATTRIBUTE_OFFLINE
        | FILE_ATTRIBUTE_RECALL_ON_OPEN
        | FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS;
    if metadata.file_attributes() & excluded != 0 || !(metadata.is_file() || metadata.is_dir()) {
        return Err(at(
            path,
            Error::new(
                ErrorKind::Unsupported,
                "링크, 오프라인 파일, 특수 항목은 탐색기에서 처리하세요.",
            ),
        ));
    }
    Ok(())
}

pub(crate) fn checked_root(path: &Path) -> io::Result<PathBuf> {
    checked_path(path, supported)
}

pub(crate) fn checked_path(
    path: &Path,
    validate: impl Fn(&Path, &Metadata) -> io::Result<()>,
) -> io::Result<PathBuf> {
    let full = path::absolute(path)?;
    let mut components = full.components();
    if !matches!(components.next(), Some(Component::Prefix(p)) if matches!(p.kind(),
        Prefix::Disk(_) | Prefix::VerbatimDisk(_) | Prefix::UNC(..) | Prefix::VerbatimUNC(..)))
        || components
            .any(|c| matches!(c, Component::Normal(s) if s.as_encoded_bytes().contains(&b':')))
    {
        return Err(at(
            path,
            Error::new(
                ErrorKind::InvalidInput,
                "일반 파일 시스템 경로만 지원합니다.",
            ),
        ));
    }

    // Check every component before canonicalization can resolve a junction.
    let mut current = PathBuf::new();
    for part in full.components() {
        current.push(part);
        if !matches!(part, Component::Prefix(_)) {
            let meta = fs::symlink_metadata(&current).map_err(|e| at(&current, e))?;
            validate(&current, &meta)?;
        }
    }
    fs::canonicalize(&full).map_err(|e| at(path, e))
}

struct Item {
    source: PathBuf,
    target: PathBuf,
    len: Option<u64>,
}

impl Item {
    fn new(source: PathBuf, target: PathBuf, metadata: &Metadata) -> Self {
        Self {
            source,
            target,
            len: metadata.is_file().then_some(metadata.len()),
        }
    }
}

// Reopen without following links and keep the entry from being renamed while
// CopyFile2 or directory enumeration is using its path.
pub(crate) fn pin(path: &Path, sharing: u32) -> io::Result<(File, Metadata)> {
    open_supported(path, GENERIC_READ, sharing)
}

pub(crate) fn peek(path: &Path) -> io::Result<(File, Metadata)> {
    open_supported(path, FILE_READ_ATTRIBUTES, SHARE_ALL)
}

fn open_supported(path: &Path, access: u32, sharing: u32) -> io::Result<(File, Metadata)> {
    let file = OpenOptions::new()
        .access_mode(access)
        .share_mode(sharing)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT | FILE_FLAG_BACKUP_SEMANTICS)
        .open(path)
        .map_err(|e| at(path, e))?;
    let metadata = file.metadata()?;
    supported(path, &metadata)?;
    Ok((file, metadata))
}

fn lock(path: &Path, expected: &File) -> io::Result<File> {
    let open = |access| open_supported(path, access, FILE_SHARE_READ | FILE_SHARE_DELETE);
    let (file, _) = open(DELETE | FILE_READ_ATTRIBUTES).or_else(|_| open(GENERIC_READ))?;
    unchanged(path, expected)?;
    Ok(file)
}

fn unchanged(path: &Path, expected: &File) -> io::Result<()> {
    match win32::file_id(path) {
        Ok(id) if id == win32::handle_id(expected)? => Ok(()),
        Err(e) if e.kind() != ErrorKind::NotFound => Err(e),
        _ => Err(at(
            path,
            Error::new(ErrorKind::InvalidData, "복사 중 원본이 변경되었습니다."),
        )),
    }
}

pub(crate) fn pin_destination(path: &Path) -> io::Result<File> {
    // Renaming a child needs write sharing on the directory. Deny deletion.
    let (guard, metadata) = pin(path, FILE_SHARE_READ | FILE_SHARE_WRITE)?;
    if !metadata.is_dir() {
        return Err(at(path, Error::from(ErrorKind::NotADirectory)));
    }
    Ok(guard)
}

fn plan(sources: &[PathBuf], dest: &Path, state: &Progress) -> io::Result<Vec<Item>> {
    let mut items = Vec::new();
    let mut names = BTreeSet::new();
    let mut parents = Vec::new();
    for input in sources {
        state.check()?;
        let source = checked_root(input)?;
        if crate::cloud::in_onedrive(&source) {
            return Err(at(
                input,
                Error::new(
                    ErrorKind::Unsupported,
                    "OneDrive 원본의 실제 경로를 선택하세요.",
                ),
            ));
        }
        let metadata = fs::symlink_metadata(&source)?;
        supported(&source, &metadata)?;
        let name = source
            .file_name()
            .ok_or_else(|| at(input, Error::from(ErrorKind::InvalidInput)))?;
        let target = dest.join(name);
        local_target(&target)?;
        if metadata.is_dir() {
            // Volume and file IDs also catch different case, short names and aliases.
            if parents.is_empty() {
                parents = dest
                    .ancestors()
                    .map(win32::file_id)
                    .collect::<io::Result<_>>()?;
            }
            if parents.contains(&win32::file_id(&source)?) {
                return Err(at(
                    input,
                    Error::new(
                        ErrorKind::InvalidInput,
                        "원본 폴더 내부로 복사할 수 없습니다.",
                    ),
                ));
            }
        }
        if !names.insert(Name::of(name)) {
            return Err(at(
                &target,
                Error::new(ErrorKind::AlreadyExists, "선택한 항목의 이름이 중복됩니다."),
            ));
        }
        match fs::symlink_metadata(&target) {
            Ok(_) => {
                let same = win32::file_id(&source)? == win32::file_id(&target)?;
                let reason = if same {
                    "원본과 대상이 같습니다."
                } else {
                    "같은 이름의 항목이 있습니다. 덮어쓰지 않았습니다."
                };
                return Err(at(&target, Error::new(ErrorKind::AlreadyExists, reason)));
            }
            Err(e) if e.kind() == ErrorKind::NotFound => {}
            Err(e) => return Err(at(&target, e)),
        }
        items.push(Item::new(source, target, &metadata));
    }
    if items.len() > 1 {
        let ids = items
            .iter()
            .map(|item| win32::file_id(&item.source))
            .collect::<io::Result<HashSet<_>>>()?;
        if ids.len() != items.len() {
            return Err(Error::new(
                ErrorKind::InvalidInput,
                "같은 원본을 두 번 선택했습니다.",
            ));
        }
        let mut previous = None;
        for item in &items {
            state.check()?;
            if previous == item.source.parent() {
                continue;
            }
            previous = item.source.parent();
            for path in item.source.ancestors().skip(1) {
                if ids.contains(&win32::file_id(path)?) {
                    return Err(at(
                        &item.source,
                        Error::new(
                            ErrorKind::InvalidInput,
                            "상위 폴더와 하위 항목을 함께 선택할 수 없습니다.",
                        ),
                    ));
                }
            }
        }
    }
    Ok(items)
}

fn copy_file(
    item: &Item,
    bytes: u64,
    source: &File,
    state: &Progress,
    local_ntfs: bool,
) -> io::Result<()> {
    let parent = item
        .target
        .parent()
        .expect("target is always a child of the destination");
    let nonce = RandomState::new().hash_one(&item.source);
    let temp = parent.join(format!(".blink-{nonce:016x}.part"));

    // Never remove a path after a failed exclusive create. It may predate this job.
    let fast = local_ntfs && bytes <= SMALL_LIMIT;
    let (staged, pending) = lock(&item.source, source)
        .and_then(|lock| win32::copy_pending(&item.source, &temp, state, fast, bytes, Some(lock)))
        .map_err(|e| {
            state.remember_failure(&item.source, &item.target, None, None, &e);
            at(&item.source, e)
        })?;
    let outcome = state
        .check()
        .and_then(|()| unchanged(&item.source, source))
        .map_err(win32::RenameError::Failed)
        .and_then(|_| {
            if fast {
                win32::publish_new(&staged, &item.target)
            } else {
                win32::publish_absolute(&staged, &item.target).map_err(Into::into)
            }
        });
    finish_publication(outcome, &staged, &temp, &item.target)?;
    pending.commit();
    Ok(())
}

fn finish_publication(
    outcome: Result<(), win32::RenameError>,
    staged: &File,
    temp: &Path,
    target: &Path,
) -> io::Result<()> {
    match outcome {
        Ok(()) => Ok(()),
        // A remote server can commit a rename before reporting a failure.
        // Discard only when the staging name still identifies this handle.
        Err(win32::RenameError::Failed(e))
            if matches!((win32::handle_id(staged), win32::file_id(temp)),
                (Ok(held), Ok(named)) if held == named) =>
        {
            if let Err(cleanup) = win32::discard(staged) {
                return Err(at(
                    temp,
                    Error::other(format!("{e} 임시 파일 정리 실패  {cleanup}")),
                ));
            }
            Err(at(target, e))
        }
        Err(win32::RenameError::Unconfirmed(e) | win32::RenameError::Failed(e)) => Err(at(
            target,
            Error::other(format!(
                "이름 변경 결과를 확인할 수 없어 파일을 보존했습니다. 임시 경로 {}  {e}",
                temp.display()
            )),
        )),
    }
}

pub(crate) const SMALL_LIMIT: u64 = 64 * 1024;
pub(crate) const BATCH_MIN: usize = 16;

pub fn copy(sources: &[PathBuf], destination: &Path, state: &Progress) -> io::Result<()> {
    copy_with_policy(sources, destination, state, storage::parallel_small_files)
}

fn copy_with_policy(
    sources: &[PathBuf],
    destination: &Path,
    state: &Progress,
    policy: impl FnOnce(&Path) -> bool,
) -> io::Result<()> {
    state.check()?;
    let dest = Destination::open(destination)?;
    let roots = plan(sources, &dest.path, state)?;
    dest.walk(roots, Vec::new(), state, policy)?;
    state.links_result()
}

// One destination per job. Only directory traversal or a batch of planned
// items needs the device's worker policy. A pin lives through all publications.
pub(crate) struct Destination {
    pub(crate) path: PathBuf,
    pub(crate) id: win32::FileId,
    guard: File,
    ntfs: OnceCell<bool>,
    workers: OnceCell<(bool, usize)>,
}

pub(crate) type Directory = (fs::ReadDir, PathBuf, File, File);

pub(crate) fn local_target(path: &Path) -> io::Result<()> {
    if crate::cloud::in_onedrive(path) {
        return Err(at(
            path,
            Error::new(
                ErrorKind::Unsupported,
                "OneDrive로 복사하거나 이동할 때는 탐색기를 사용하세요.",
            ),
        ));
    }
    Ok(())
}

pub(crate) fn destination_root(path: &Path) -> io::Result<PathBuf> {
    local_target(path)?;
    let path = checked_root(path)?;
    local_target(&path)?;
    Ok(path)
}

impl Destination {
    pub(crate) fn open(path: &Path) -> io::Result<Self> {
        let path = destination_root(path)?;
        let guard = pin_destination(&path)?;
        Ok(Self {
            id: win32::handle_id(&guard)?,
            path,
            guard,
            ntfs: OnceCell::new(),
            workers: OnceCell::new(),
        })
    }

    fn local_ntfs(&self) -> bool {
        *self
            .ntfs
            .get_or_init(|| storage::local_ntfs(&self.path, &self.guard))
    }

    // The conflict resolver has already planned this item and locked the
    // exact source. Do not recursively start a second copy job for each root.
    pub(crate) fn copy_pinned(
        &self,
        path: &Path,
        target: &Path,
        pinned: (File, Metadata),
        state: &Progress,
    ) -> io::Result<()> {
        let (source, info) = pinned;
        state.check()?;
        let item = Item::new(path.to_owned(), target.to_owned(), &info);
        copy_file(&item, info.len(), &source, state, self.local_ntfs())
    }

    pub(crate) fn copy_contents(&self, directory: Directory, state: &Progress) -> io::Result<()> {
        self.walk(
            Vec::new(),
            vec![directory],
            state,
            storage::parallel_small_files,
        )
    }

    fn worker_count(&self, policy: impl FnOnce(&Path) -> bool) -> (bool, usize) {
        *self.workers.get_or_init(|| {
            let parallel = policy(&self.path);
            let count = if !parallel {
                1
            } else if self.local_ntfs() && storage::usb_removable(&self.path) {
                32
            } else {
                8
            };
            (parallel, count)
        })
    }

    pub(crate) fn pool_limit(&self, source: &Path) -> u64 {
        if storage::solid_state(&self.path) && storage::solid_state(source) {
            u64::MAX
        } else {
            SMALL_LIMIT
        }
    }

    fn walk(
        &self,
        roots: Vec<Item>,
        mut stack: Vec<Directory>,
        state: &Progress,
        policy: impl FnOnce(&Path) -> bool,
    ) -> io::Result<()> {
        let mut roots = roots.into_iter();
        let local_ntfs = self.local_ntfs();
        let (parallel, workers) = self.worker_count(policy);
        let mut limit = None;
        // The stack outlives the scope, even if enumeration fails midway.
        thread::scope(|scope| {
            let mut pipeline = pipeline::Pipeline::new(scope, state, local_ntfs, workers);
            let result = (|| loop {
                let item = if let Some((entries, dest, ..)) = stack.last_mut() {
                    let Some(entry) = entries.next() else {
                        pipeline.flush()?;
                        stack.pop();
                        continue;
                    };
                    let entry = entry?;
                    let source = entry.path();
                    if entry.file_type()?.is_symlink() {
                        state.skip_link(source);
                        continue;
                    }
                    let metadata = entry.metadata().map_err(|e| at(&source, e))?;
                    supported(&source, &metadata)?;
                    Item::new(source, dest.join(entry.file_name()), &metadata)
                } else if let Some(root) = roots.next() {
                    root
                } else {
                    return pipeline.flush();
                };

                state.check()?;
                let pooled = (parallel || local_ntfs)
                    && item.len.is_some_and(|len| {
                        len <= SMALL_LIMIT
                            || len <= *limit.get_or_insert_with(|| self.pool_limit(&item.source))
                    });
                if pooled {
                    pipeline.push(item)?;
                    continue;
                }
                pipeline.flush()?;
                state.check()?;
                if item.len.is_some() {
                    let job = pipeline::prepare(item, state)?;
                    copy_file(&job.item, job.len, &job.source, state, local_ntfs)?;
                    continue;
                }
                let (source_guard, metadata) =
                    pin(&item.source, FILE_SHARE_READ).inspect_err(|e| {
                        state.remember_failure(&item.source, &item.target, None, None, e);
                    })?;
                if !metadata.is_dir() {
                    return Err(at(&item.source, Error::from(ErrorKind::NotADirectory)));
                }
                if win32::handle_id(&source_guard)? == self.id {
                    return Err(at(
                        &item.source,
                        Error::new(
                            ErrorKind::InvalidInput,
                            "대상 폴더로 되돌아가는 경로입니다.",
                        ),
                    ));
                }
                let entries = fs::read_dir(&item.source).map_err(|e| at(&item.source, e))?;
                local_target(&item.target)?;
                fs::create_dir(&item.target).map_err(|e| at(&item.target, e))?;
                let target_guard = pin_destination(&item.target)?;
                stack.push((entries, item.target, source_guard, target_guard));
            })();
            pipeline.finish(result)
        })
    }
}
