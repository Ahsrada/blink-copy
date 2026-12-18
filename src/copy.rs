use std::{
    cell::OnceCell,
    collections::HashSet,
    fs::{self, File, Metadata, OpenOptions},
    hash::{BuildHasher, RandomState},
    io::{self, Error, ErrorKind},
    os::windows::fs::{MetadataExt, OpenOptionsExt},
    path::{self, Component, Path, PathBuf, Prefix},
    sync::atomic::{AtomicBool, Ordering::Relaxed},
    thread,
};

use windows_sys::Win32::Storage::FileSystem::{
    FILE_ATTRIBUTE_OFFLINE, FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS, FILE_ATTRIBUTE_RECALL_ON_OPEN,
    FILE_ATTRIBUTE_REPARSE_POINT, FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT,
    FILE_SHARE_READ, FILE_SHARE_WRITE,
};

use crate::{storage, win32};

#[path = "copy/pipeline.rs"]
mod pipeline;
#[path = "copy/progress.rs"]
pub(crate) mod progress;
#[path = "copy/retry.rs"]
pub(crate) mod retry;
#[path = "copy/slots.rs"]
pub(crate) mod slots;

pub use self::progress::Progress;

#[cfg(test)]
mod tests;

fn at(path: &Path, error: Error) -> Error {
    Error::new(error.kind(), format!("{}  {error}", path.display()))
}

pub(crate) fn supported(path: &Path, metadata: &Metadata) -> io::Result<()> {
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
            supported(&current, &meta)?;
        }
    }
    fs::canonicalize(&full).map_err(|e| at(path, e))
}

struct Item {
    source: PathBuf,
    target: PathBuf,
    small: bool,
}

impl Item {
    fn new(source: PathBuf, target: PathBuf, metadata: &Metadata) -> Self {
        Self {
            source,
            target,
            small: metadata.is_file() && metadata.len() <= SMALL_LIMIT,
        }
    }
}

// Reopen without following links and keep the entry from being renamed while
// CopyFile2 or directory enumeration is using its path.
pub(crate) fn pin(path: &Path, sharing: u32) -> io::Result<(File, Metadata)> {
    let file = OpenOptions::new()
        .read(true)
        .share_mode(sharing)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT | FILE_FLAG_BACKUP_SEMANTICS)
        .open(path)
        .map_err(|e| at(path, e))?;
    let metadata = file.metadata()?;
    supported(path, &metadata)?;
    Ok((file, metadata))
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
    let mut names = HashSet::new();
    let mut parents = Vec::new();
    for input in sources {
        state.check()?;
        let source = checked_root(input)?;
        let metadata = fs::symlink_metadata(&source)?;
        supported(&source, &metadata)?;
        let name = source
            .file_name()
            .ok_or_else(|| at(input, Error::from(ErrorKind::InvalidInput)))?;
        let target = dest.join(name);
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
        if !names.insert(name.to_string_lossy().to_lowercase()) {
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
        for item in &items {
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
    state: &Progress,
    local_ntfs: bool,
    permit: Option<slots::Permit<'_>>,
) -> io::Result<()> {
    let parent = item
        .target
        .parent()
        .expect("target is always a child of the destination");
    let nonce = RandomState::new().hash_one(&item.source);
    let temp = parent.join(format!(".blink-{nonce:016x}.part"));

    // Never remove a path after a failed exclusive create. It may predate this job.
    let fast = local_ntfs && bytes <= SMALL_LIMIT;
    let staged = win32::copy_new(&item.source, &temp, state, fast).map_err(|e| {
        state.remember_failure(&item.source, &item.target, None, None, &e);
        at(&item.source, e)
    })?;
    // Other workers can copy while this worker publishes and closes the file.
    // Both the original pin and our exclusive staging handle stay live.
    drop(permit);
    let outcome = state
        .check()
        .map_err(win32::RenameError::Failed)
        .and_then(|_| {
            if fast {
                win32::publish_new(&staged, &item.target)
            } else {
                win32::publish_absolute(&staged, &item.target).map_err(Into::into)
            }
        });
    finish_publication(outcome, &staged, &temp, &item.target)?;
    state.bytes.fetch_add(bytes, Relaxed);
    state.files.fetch_add(1, Relaxed);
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
        // If the wait failed, this handle might already refer to the final name.
        // Never issue a deletion while the result of the rename is unknown.
        Err(win32::RenameError::Unconfirmed(e)) => Err(at(
            target,
            Error::new(
                e.kind(),
                format!(
                    "이름 변경 결과를 확인할 수 없어 파일을 보존했습니다. 임시 경로 {}  {e}",
                    temp.display()
                ),
            ),
        )),
        Err(win32::RenameError::Failed(e)) => {
            if let Err(cleanup) = win32::discard(staged) {
                return Err(at(
                    temp,
                    Error::other(format!("{e} 임시 파일 정리 실패  {cleanup}")),
                ));
            }
            Err(at(target, e))
        }
    }
}

const SMALL_LIMIT: u64 = 64 * 1024;

pub fn copy(sources: &[PathBuf], destination: &Path, state: &Progress) -> io::Result<()> {
    copy_with_policy(sources, destination, state, storage::parallel_small_files)
}

fn copy_with_policy(
    sources: &[PathBuf],
    destination: &Path,
    state: &Progress,
    policy: impl FnOnce(&Path) -> bool,
) -> io::Result<()> {
    // Keep the producer and its pinned handles. Only CopyFile2 reads data
    // in normal operation. The stages example can still measure both policies.
    copy_configured(sources, destination, state, policy, false)
}

fn copy_configured(
    sources: &[PathBuf],
    destination: &Path,
    state: &Progress,
    policy: impl FnOnce(&Path) -> bool,
    allow_prefetch: bool,
) -> io::Result<()> {
    state.check()?;
    let dest = Destination::open(destination)?;
    let roots = plan(sources, &dest.path, state)?;
    let read_ahead = allow_prefetch && roots.iter().all(|root| storage::local_drive(&root.source));
    dest.walk(roots, Vec::new(), state, policy, read_ahead)
}

// One destination per job. Only directory traversal or a batch of planned
// items needs the device's worker policy. A pin lives through all publications.
pub(crate) struct Destination {
    pub(crate) path: PathBuf,
    pub(crate) id: win32::FileId,
    guard: File,
    ntfs: OnceCell<bool>,
    workers: OnceCell<(bool, pipeline::Limits)>,
}

pub(crate) type Directory = (fs::ReadDir, PathBuf, File, File);

impl Destination {
    pub(crate) fn open(path: &Path) -> io::Result<Self> {
        let path = checked_root(path)?;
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
        source: &Path,
        target: &Path,
        pinned: (File, Metadata),
        state: &Progress,
    ) -> io::Result<()> {
        let (_guard, info) = pinned;
        state.check()?;
        let item = Item::new(source.to_owned(), target.to_owned(), &info);
        copy_file(
            &item,
            info.len(),
            state,
            item.small && self.local_ntfs(),
            None,
        )
    }

    pub(crate) fn copy_contents(&self, directory: Directory, state: &Progress) -> io::Result<()> {
        self.walk(
            Vec::new(),
            vec![directory],
            state,
            storage::parallel_small_files,
            false,
        )
    }

    fn walk(
        &self,
        roots: Vec<Item>,
        mut stack: Vec<Directory>,
        state: &Progress,
        policy: impl FnOnce(&Path) -> bool,
        allow_prefetch: bool,
    ) -> io::Result<()> {
        let mut roots = roots.into_iter();
        let local_ntfs = self.local_ntfs();
        let (parallel, limits) = *self.workers.get_or_init(|| {
            let parallel = policy(&self.path);
            let limits = if !parallel {
                pipeline::Limits::SERIAL
            } else if local_ntfs && storage::usb_removable(&self.path) {
                pipeline::Limits::USB
            } else {
                pipeline::Limits::PARALLEL
            };
            (parallel, limits)
        });
        let read_ahead = allow_prefetch && local_ntfs;
        // The stack outlives the scope, even if enumeration fails midway.
        thread::scope(|scope| {
            let mut pipeline =
                pipeline::Pipeline::new(scope, state, local_ntfs, limits, read_ahead);
            let result = (|| loop {
                state.check()?;
                let item = if let Some((entries, dest, ..)) = stack.last_mut() {
                    let Some(entry) = entries.next() else {
                        pipeline.flush()?;
                        stack.pop();
                        continue;
                    };
                    let entry = entry?;
                    let source = entry.path();
                    let metadata = entry.metadata().map_err(|e| at(&source, e))?;
                    supported(&source, &metadata)?;
                    Item::new(source, dest.join(entry.file_name()), &metadata)
                } else if let Some(root) = roots.next() {
                    root
                } else {
                    return pipeline.flush();
                };

                if (parallel || local_ntfs) && item.small {
                    pipeline.push(item)?;
                    continue;
                }
                pipeline.flush()?;
                let (source_guard, metadata) =
                    pin(&item.source, FILE_SHARE_READ).inspect_err(|e| {
                        state.remember_failure(&item.source, &item.target, None, None, e);
                    })?;
                if metadata.is_dir() {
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
                    fs::create_dir(&item.target).map_err(|e| at(&item.target, e))?;
                    let target_guard = pin_destination(&item.target)?;
                    stack.push((entries, item.target, source_guard, target_guard));
                } else {
                    copy_file(&item, metadata.len(), state, local_ntfs, None)?;
                }
            })();
            pipeline.finish(result)
        })
    }
}
