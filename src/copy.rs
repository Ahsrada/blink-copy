use std::{
    cell::OnceCell,
    collections::{BTreeSet, HashSet, VecDeque},
    fs::{self, File, Metadata, OpenOptions},
    hash::{BuildHasher, RandomState},
    io::{self, Error, ErrorKind},
    os::windows::{
        ffi::OsStrExt,
        fs::{MetadataExt, OpenOptionsExt},
    },
    path::{self, Component, Path, PathBuf, Prefix},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering::Relaxed},
    },
    thread,
    time::{Duration, Instant},
};

use windows_sys::Win32::Foundation::GENERIC_READ;
use windows_sys::Win32::Storage::FileSystem::{
    DELETE, FILE_ATTRIBUTE_OFFLINE, FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS,
    FILE_ATTRIBUTE_RECALL_ON_OPEN, FILE_ATTRIBUTE_REPARSE_POINT, FILE_FLAG_BACKUP_SEMANTICS,
    FILE_FLAG_OPEN_REPARSE_POINT, FILE_READ_ATTRIBUTES, FILE_SHARE_DELETE, FILE_SHARE_READ,
    FILE_SHARE_WRITE, SYNCHRONIZE,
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

pub(crate) fn combined(mut errors: Vec<Error>) -> io::Result<()> {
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

struct DirGuard {
    _source: File,
    _target: Option<File>,
    tree: Arc<Tree>,
}

struct Tree {
    source: PathBuf,
    stage: PathBuf,
    failures: Mutex<Vec<Failure>>,
    unclean: AtomicBool,
}

struct Failure {
    source: PathBuf,
    target: PathBuf,
    error: Error,
}

impl Tree {
    fn record(&self, source: &Path, target: &Path, error: Error) -> io::Result<()> {
        if matches!(
            error.kind(),
            ErrorKind::Interrupted | ErrorKind::StorageFull
        ) || fs::symlink_metadata(&self.source).is_err()
            || fs::symlink_metadata(&self.stage).is_err()
        {
            return Err(error);
        }
        self.failures.lock().unwrap().push(Failure {
            source: source.to_owned(),
            target: target.strip_prefix(&self.stage).unwrap().to_owned(),
            error,
        });
        Ok(())
    }

    fn fail(&self, source: &Path, target: &Path, error: Error) -> io::Result<()> {
        if error.kind() != ErrorKind::AlreadyExists
            && !matches!(fs::symlink_metadata(target), Err(e) if e.kind() == ErrorKind::NotFound)
        {
            self.unclean.store(true, Relaxed);
            return Err(error);
        }
        self.record(source, target, error)
    }
}

struct Folder {
    entries: fs::ReadDir,
    source: PathBuf,
    stage: PathBuf,
    target: PathBuf,
    guard: Arc<DirGuard>,
}

struct Item {
    source: PathBuf,
    target: PathBuf,
    len: Option<u64>,
    folder: Option<Arc<DirGuard>>,
}

impl Item {
    fn new(source: PathBuf, target: PathBuf, metadata: &Metadata) -> Self {
        Self {
            source,
            target,
            len: metadata.is_file().then_some(metadata.len()),
            folder: None,
        }
    }

    fn direct(source: PathBuf, target: PathBuf, len: u64, folder: Arc<DirGuard>) -> Self {
        Self {
            source,
            target,
            len: Some(len),
            folder: Some(folder),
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

fn lock(path: &Path, expected: Option<&File>) -> io::Result<File> {
    let open = |access| open_supported(path, access, FILE_SHARE_READ);
    let (file, meta) = open(DELETE | FILE_READ_ATTRIBUTES).or_else(|_| open(GENERIC_READ))?;
    if !meta.is_file() {
        return Err(at(
            path,
            Error::new(ErrorKind::InvalidData, "대기 중 원본이 변경되었습니다."),
        ));
    }
    if let Some(expected) = expected
        && win32::handle_id(&file)? != win32::handle_id(expected)?
    {
        return Err(at(
            path,
            Error::new(ErrorKind::InvalidData, "복사 중 원본이 변경되었습니다."),
        ));
    }
    Ok(file)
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
    expected: Option<&File>,
    state: &Progress,
    local_ntfs: bool,
) -> io::Result<()> {
    if let Some(folder) = &item.folder {
        let copied = lock(&item.source, expected).and_then(|guard| {
            win32::copy_direct(
                &item.source,
                &item.target,
                state,
                local_ntfs,
                bytes,
                Some(guard),
            )
            .map_err(|e| at(&item.source, e))
        });
        return match copied {
            Ok(pending) => {
                pending.commit();
                Ok(())
            }
            Err(e) => folder.tree.fail(&item.source, &item.target, e),
        };
    }
    let parent = item
        .target
        .parent()
        .expect("target is always a child of the destination");
    let nonce = RandomState::new().hash_one(&item.source);
    let temp = parent.join(format!(".blink-{nonce:016x}.part"));

    let (staged, pending) = lock(&item.source, expected)
        .and_then(|guard| {
            win32::copy_pending(&item.source, &temp, state, local_ntfs, bytes, Some(guard))
        })
        .map_err(|e| {
            state.remember_failure(&item.source, &item.target, None, None, &e);
            at(&item.source, e)
        })?;
    let outcome = state
        .check()
        .map_err(win32::RenameError::Failed)
        .and_then(|_| {
            if local_ntfs {
                win32::publish_new(&staged, &item.target)
            } else {
                win32::publish_absolute(&staged, &item.target).map_err(Into::into)
            }
        });
    finish_publication(outcome, &staged, &temp, &item.target)?;
    pending.commit();
    Ok(())
}

pub(crate) struct StagedDir {
    path: PathBuf,
    guard: File,
    failures: Vec<Failure>,
    stopped: Option<Error>,
}

impl StagedDir {
    fn create(parent: &Path, seed: &Path) -> io::Result<Self> {
        let nonce = RandomState::new().hash_one(seed);
        let path = parent.join(format!(".blink-{nonce:016x}.part"));
        fs::create_dir(&path).map_err(|e| at(&path, e))?;
        let open = OpenOptions::new()
            .access_mode(DELETE | FILE_READ_ATTRIBUTES | SYNCHRONIZE)
            .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
            .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT | FILE_FLAG_BACKUP_SEMANTICS)
            .open(&path)
            .map_err(|e| at(&path, e));
        let guard = match open {
            Ok(guard) => guard,
            Err(error) => {
                let _ = fs::remove_dir(&path);
                return Err(error);
            }
        };
        let meta = guard.metadata()?;
        if !meta.is_dir() || supported(&path, &meta).is_err() {
            let _ = win32::discard(&guard);
            return Err(at(&path, Error::from(ErrorKind::NotADirectory)));
        }
        Ok(Self {
            path,
            guard,
            failures: Vec::new(),
            stopped: None,
        })
    }

    pub(crate) fn publish_at(
        &self,
        target: &Path,
        local_ntfs: bool,
    ) -> Result<win32::FileId, win32::RenameError> {
        let deadline = Instant::now() + PUBLISH_WAIT;
        loop {
            let result = if local_ntfs {
                win32::publish_new(&self.guard, target)
            } else {
                win32::publish_absolute(&self.guard, target).map_err(Into::into)
            };
            match result {
                Ok(()) => break,
                Err(win32::RenameError::Failed(e))
                    if matches!(e.raw_os_error(), Some(5 | 32)) && self.is_unmoved() =>
                {
                    if Instant::now() >= deadline {
                        return Err(win32::RenameError::Unconfirmed(Error::new(
                            e.kind(),
                            format!("복사는 끝났지만 다른 프로그램이 사본을 사용 중입니다.  {e}"),
                        )));
                    }
                    thread::sleep(Duration::from_millis(50));
                }
                Err(e) => return Err(e),
            }
        }
        win32::handle_id(&self.guard).map_err(win32::RenameError::Unconfirmed)
    }

    pub(crate) fn is_unmoved(&self) -> bool {
        matches!(
            (win32::handle_id(&self.guard), win32::file_id(&self.path)),
            (Ok(held), Ok(named)) if held == named
        )
    }

    fn discard(self) -> io::Result<()> {
        discard_tree(&self.path, &self.guard)
    }

    pub(crate) fn settle(self, target: &Path, state: &Progress) -> io::Result<()> {
        for failure in self.failures {
            state.remember_failure(
                &failure.source,
                &target.join(failure.target),
                None,
                None,
                &failure.error,
            );
            state.fail(failure.error);
        }
        self.stopped.map_or(Ok(()), Err)
    }

    pub(crate) fn finish_error(
        self,
        error: win32::RenameError,
        target: &Path,
        state: &Progress,
    ) -> io::Error {
        for failure in self.failures {
            state.fail(failure.error);
        }
        let (win32::RenameError::Unconfirmed(e) | win32::RenameError::Failed(e)) = error;
        at(
            target,
            Error::other(format!(
                "폴더 이름을 확정하지 못해 복사한 파일을 임시 경로에 보존했습니다. {}  {e}",
                self.path.display()
            )),
        )
    }
}

fn open_for_discard(path: &Path) -> io::Result<(File, Metadata)> {
    let file = OpenOptions::new()
        .access_mode(DELETE | FILE_READ_ATTRIBUTES | SYNCHRONIZE)
        .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT | FILE_FLAG_BACKUP_SEMANTICS)
        .open(path)?;
    let meta = file.metadata()?;
    Ok((file, meta))
}

fn discard_tree(root: &Path, root_guard: &File) -> io::Result<()> {
    let mut stack: Vec<(Option<File>, fs::ReadDir)> = vec![(None, fs::read_dir(root)?)];
    while let Some((_, entries)) = stack.last_mut() {
        let Some(entry) = entries.next() else {
            let (guard, _) = stack.pop().unwrap();
            if let Some(guard) = guard {
                win32::discard(&guard)?;
            }
            continue;
        };
        let path = entry?.path();
        let (file, meta) = open_for_discard(&path)?;
        if meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT == 0 && meta.is_dir() {
            let children = fs::read_dir(&path)?;
            stack.push((Some(file), children));
        } else {
            win32::discard(&file)?;
        }
    }
    win32::discard(root_guard)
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
const MAX_OPEN_DIRS: usize = 48;
const PUBLISH_WAIT: Duration = Duration::from_secs(10);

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
    state.report(dest.walk(roots, state, policy))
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

    pub(crate) fn local_ntfs(&self) -> bool {
        *self
            .ntfs
            .get_or_init(|| storage::local_ntfs(&self.path, &self.guard))
    }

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
        copy_file(&item, info.len(), Some(&source), state, self.local_ntfs())
    }

    pub(crate) fn stage_directory(
        &self,
        source: &Path,
        source_guard: File,
        entries: fs::ReadDir,
        target: &Path,
        state: &Progress,
    ) -> io::Result<StagedDir> {
        self.stage_directory_with_policy(
            source,
            source_guard,
            entries,
            target,
            state,
            storage::parallel_small_files,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn stage_directory_with_policy(
        &self,
        source: &Path,
        source_guard: File,
        entries: fs::ReadDir,
        target: &Path,
        state: &Progress,
        policy: impl FnOnce(&Path) -> bool,
    ) -> io::Result<StagedDir> {
        let parent = target
            .parent()
            .ok_or_else(|| at(target, ErrorKind::InvalidInput.into()))?;
        let mut staged = StagedDir::create(parent, target)?;
        let before = state.files.load(Relaxed);
        let tree = Arc::new(Tree {
            source: source.to_owned(),
            stage: staged.path.clone(),
            failures: Mutex::default(),
            unclean: AtomicBool::new(false),
        });
        let root = Folder {
            entries,
            source: source.to_owned(),
            stage: staged.path.clone(),
            target: target.to_owned(),
            guard: Arc::new(DirGuard {
                _source: source_guard,
                _target: None,
                tree: Arc::clone(&tree),
            }),
        };
        let result = self.copy_tree(root, state, policy);
        staged.failures = std::mem::take(&mut tree.failures.lock().unwrap());
        if let Err(error) = result {
            if tree.unclean.load(Relaxed) {
                return Err(staged.finish_error(win32::RenameError::Failed(error), target, state));
            }
            if state.files.load(Relaxed) == before {
                let path = staged.path.clone();
                if let Err(cleanup) = staged.discard() {
                    return Err(at(
                        &path,
                        Error::other(format!("{error} 임시 파일 정리 실패  {cleanup}")),
                    ));
                }
                return Err(error);
            }
            staged.stopped = Some(error);
        }
        Ok(staged)
    }

    fn open_folder(
        &self,
        source: PathBuf,
        stage: PathBuf,
        target: PathBuf,
        tree: &Arc<Tree>,
    ) -> io::Result<Folder> {
        let (source_guard, metadata) = pin(&source, FILE_SHARE_READ)?;
        if !metadata.is_dir() {
            return Err(at(&source, Error::from(ErrorKind::NotADirectory)));
        }
        if win32::handle_id(&source_guard)? == self.id {
            return Err(at(
                &source,
                Error::new(
                    ErrorKind::InvalidInput,
                    "대상 폴더로 되돌아가는 경로입니다.",
                ),
            ));
        }
        let entries = fs::read_dir(&source).map_err(|e| at(&source, e))?;
        local_target(&target)?;
        local_target(&stage)?;
        fs::create_dir(&stage).map_err(|e| at(&stage, e))?;
        let target_guard = pin_destination(&stage)?;
        Ok(Folder {
            entries,
            source,
            stage,
            target,
            guard: Arc::new(DirGuard {
                _source: source_guard,
                _target: Some(target_guard),
                tree: Arc::clone(tree),
            }),
        })
    }

    fn copy_tree(
        &self,
        root: Folder,
        state: &Progress,
        policy: impl FnOnce(&Path) -> bool,
    ) -> io::Result<()> {
        let local_ntfs = self.local_ntfs();
        let (parallel, workers) = self.worker_count(policy);
        let mut limit = None;
        let tree = Arc::clone(&root.guard.tree);
        let mut active = VecDeque::from([root]);
        let mut pending_dirs: VecDeque<(PathBuf, PathBuf, PathBuf)> = VecDeque::new();
        thread::scope(|scope| {
            let mut pipeline = pipeline::Pipeline::new(scope, state, local_ntfs, workers);
            let result = (|| loop {
                while active.len() < MAX_OPEN_DIRS
                    && let Some((source, stage, target)) = pending_dirs.pop_front()
                {
                    state.check()?;
                    match self.open_folder(source.clone(), stage.clone(), target, &tree) {
                        Ok(folder) => active.push_back(folder),
                        Err(e) => tree.fail(&source, &stage, e)?,
                    }
                }
                let Some(mut folder) = active.pop_front() else {
                    return pipeline.flush();
                };
                let mut paused = false;
                for entry in folder.entries.by_ref() {
                    state.check()?;
                    let entry = match entry {
                        Ok(entry) => entry,
                        Err(e) => {
                            tree.record(&folder.source, &folder.stage, at(&folder.source, e))?;
                            break;
                        }
                    };
                    let source = entry.path();
                    let name = entry.file_name();
                    let target = folder.stage.join(&name);
                    let inspected = entry.file_type().and_then(|kind| {
                        if kind.is_symlink() {
                            return Ok(None);
                        }
                        let metadata = entry.metadata()?;
                        supported(&source, &metadata)?;
                        Ok(Some(metadata))
                    });
                    let metadata = match inspected {
                        Ok(Some(metadata)) => metadata,
                        Ok(None) => {
                            state.skip_link(source);
                            continue;
                        }
                        Err(e) => {
                            tree.record(&source, &target, at(&source, e))?;
                            continue;
                        }
                    };
                    if metadata.is_dir() {
                        pending_dirs.push_back((source, target, folder.target.join(&name)));
                        if active.len() + 1 < MAX_OPEN_DIRS {
                            paused = true;
                            break;
                        }
                        continue;
                    }
                    let len = metadata.len();
                    let item = Item::direct(source, target, len, Arc::clone(&folder.guard));
                    let pooled = (parallel || local_ntfs)
                        && (len <= SMALL_LIMIT
                            || len <= *limit.get_or_insert_with(|| self.pool_limit(&item.source)));
                    if pooled {
                        pipeline.push(item)?;
                    } else {
                        pipeline.flush()?;
                        state.check()?;
                        copy_file(&item, len, None, state, local_ntfs)?;
                    }
                    paused = true;
                    break;
                }
                if paused {
                    active.push_back(folder);
                }
            })();
            pipeline.finish(result)
        })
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
        state: &Progress,
        policy: impl FnOnce(&Path) -> bool,
    ) -> io::Result<()> {
        let local_ntfs = self.local_ntfs();
        let (parallel, workers) = self.worker_count(policy);
        let mut limit = None;
        thread::scope(|scope| {
            let mut pipeline = pipeline::Pipeline::new(scope, state, local_ntfs, workers);
            let result = (|| {
                for item in roots {
                    state.check()?;
                    let pooled = (parallel || local_ntfs)
                        && item.len.is_some_and(|len| {
                            len <= SMALL_LIMIT
                                || len
                                    <= *limit.get_or_insert_with(|| self.pool_limit(&item.source))
                        });
                    if pooled {
                        pipeline.push(item)?;
                        continue;
                    }
                    pipeline.flush()?;
                    state.check()?;
                    if item.len.is_some() {
                        let job = pipeline::prepare(item, state)?;
                        copy_file(&job.item, job.len, job.source.as_ref(), state, local_ntfs)?;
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
                    let staged = self.stage_directory_with_policy(
                        &item.source,
                        source_guard,
                        entries,
                        &item.target,
                        state,
                        |_| parallel,
                    )?;
                    if let Err(error) = staged.publish_at(&item.target, local_ntfs) {
                        return Err(staged.finish_error(error, &item.target, state));
                    }
                    staged.settle(&item.target, state)?;
                }
                pipeline.flush()
            })();
            pipeline.finish(result)
        })
    }
}
