//! Deterministic benchmark trees. Only delete the objects actually verified.
use crate::common::{Result, check_dir};
use std::{
    cell::RefCell,
    collections::BTreeMap,
    fs::{self, File},
    io::{self, Read, Write},
    os::windows::{fs::OpenOptionsExt, io::AsRawHandle},
    path::{Component, Path, PathBuf},
    time::Instant,
};
use windows_sys::Win32::Storage::FileSystem::{
    BY_HANDLE_FILE_INFORMATION, DELETE, FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_REPARSE_POINT,
    FILE_DISPOSITION_INFO, FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT,
    FILE_GENERIC_READ, FILE_GENERIC_WRITE, FILE_READ_ATTRIBUTES, FILE_SHARE_READ, FILE_SHARE_WRITE,
    FileDispositionInfo, GetFileInformationByHandle, SetFileInformationByHandle,
};

const MIB: u64 = 1024 * 1024;
const SMALL: u64 = 4096;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Kind {
    Large(u64),
    Mixed,
    Tree,
}

impl Kind {
    pub fn name(self) -> &'static str {
        match self {
            Self::Large(_) => "large",
            Self::Mixed => "mixed",
            Self::Tree => "tree",
        }
    }

    // Empty relative path represents the root. BTreeMap visits parents first.
    fn layout(self) -> BTreeMap<PathBuf, Option<u64>> {
        let mut entries = BTreeMap::from([(PathBuf::new(), None)]);
        match self {
            Self::Large(bytes) => {
                entries.insert("00000.bin".into(), Some(bytes));
            }
            Self::Mixed => {
                for n in 0..128 {
                    entries.insert(format!("small-{n:03}.bin").into(), Some(SMALL));
                }
                for n in 0..16 {
                    entries.insert(format!("medium-{n:02}.bin").into(), Some(MIB));
                }
                entries.insert("large.bin".into(), Some(128 * MIB));
            }
            Self::Tree => {
                for group in 0..4 {
                    let top = PathBuf::from(format!("group-{group}"));
                    entries.insert(top.clone(), None);
                    entries.insert(top.join("empty"), None);
                    for n in 0..4 {
                        let sub = top.join(format!("sub-{n}"));
                        entries.insert(sub.clone(), None);
                        entries.insert(sub.join("empty"), None);
                        let leaf = sub.join("leaf");
                        entries.insert(leaf.clone(), None);
                        for i in 0..16 {
                            entries.insert(leaf.join(format!("{i:02}.bin")), Some(SMALL));
                        }
                    }
                }
            }
        }
        entries
    }

    pub fn bytes(self) -> u64 {
        self.layout().values().flatten().sum()
    }

    pub fn files(self) -> usize {
        self.layout().values().flatten().count()
    }

    pub fn dirs(self) -> usize {
        self.layout().values().filter(|v| v.is_none()).count() - 1
    }

    pub fn create(self, dir: &Path) -> Result<Manifest> {
        let _parents = pin_parents(dir)?;
        let mut directories = Vec::new();
        let mut source = Snapshot::new(dir);
        let mut entries = BTreeMap::new();
        let mut buf = vec![0; MIB as usize];
        let mut index = 0_u64;
        for (name, size) in self.layout() {
            let path = absolute(dir, &name);
            let Some(size) = size else {
                fs::create_dir(&path)?;
                let file = open_dir(&path)?;
                source.ids.push(identity(&file, true)?);
                directories.push(file);
                entries.insert(name, None);
                continue;
            };
            let mut file = File::options()
                .write(true)
                .create_new(true)
                .share_mode(FILE_SHARE_READ)
                .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
                .open(&path)?;
            source.ids.push(identity(&file, false)?);
            let mut data = blake3::Hasher::new()
                .update(&index.to_le_bytes())
                .finalize_xof();
            index += 1;
            let mut hash = blake3::Hasher::new();
            let mut left = size;
            while left > 0 {
                let chunk = &mut buf[..left.min(MIB) as usize];
                data.fill(chunk);
                file.write_all(chunk)?;
                hash.update(chunk);
                left -= chunk.len() as u64;
            }
            entries.insert(name, Some((size, hash.finalize())));
        }
        Ok(Manifest {
            entries,
            source,
            flushed: RefCell::new(None),
            verified: RefCell::new(None),
        })
    }
}

fn absolute(dir: &Path, name: &Path) -> PathBuf {
    if name.as_os_str().is_empty() {
        dir.to_owned()
    } else {
        dir.join(name)
    }
}

fn open_dir(path: &Path) -> Result<File> {
    check_dir(path)?;
    Ok(File::options()
        .access_mode(FILE_READ_ATTRIBUTES)
        .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
        .open(path)?)
}

fn pin_parents(root: &Path) -> Result<Vec<File>> {
    if !root.is_absolute() || root.components().any(|p| p == Component::ParentDir) {
        return Err("시험 폴더에 절대 경로가 필요합니다.".into());
    }
    let mut parents: Vec<_> = root
        .ancestors()
        .skip(1)
        .filter(|p| p.parent().is_some())
        .collect();
    parents.reverse();
    parents
        .into_iter()
        .map(|p| {
            let file = open_dir(p)?;
            identity(&file, true)?;
            Ok(file)
        })
        .collect()
}

type Id = (u32, u32, u32);

fn identity(file: &File, directory: bool) -> Result<Id> {
    let mut info = BY_HANDLE_FILE_INFORMATION::default();
    // SAFETY: the borrowed File outlives this call and info is writable.
    if unsafe { GetFileInformationByHandle(file.as_raw_handle(), &mut info) } == 0 {
        return Err(io::Error::last_os_error().into());
    }
    if info.dwFileAttributes & FILE_ATTRIBUTE_REPARSE_POINT != 0
        || (info.dwFileAttributes & FILE_ATTRIBUTE_DIRECTORY != 0) != directory
        || (!directory && info.nNumberOfLinks != 1)
    {
        return Err("시험 폴더에서 링크 또는 잘못된 파일 형식을 발견했습니다.".into());
    }
    Ok((
        info.dwVolumeSerialNumber,
        info.nFileIndexHigh,
        info.nFileIndexLow,
    ))
}

struct Snapshot {
    root: PathBuf,
    ids: Vec<Id>,
}

impl Snapshot {
    fn new(dir: &Path) -> Self {
        Self {
            root: dir.to_owned(),
            ids: Vec::new(),
        }
    }
}

struct Verified {
    root: PathBuf,
    _parents: Vec<File>,
    handles: Vec<File>,
}

pub struct Manifest {
    entries: BTreeMap<PathBuf, Option<(u64, blake3::Hash)>>,
    source: Snapshot,
    flushed: RefCell<Option<Snapshot>>,
    verified: RefCell<Option<Verified>>,
}

impl Manifest {
    /// Starting a move requires releasing the preflight handles. This consumes
    /// all authority to remove the source through the benchmark cleaner.
    #[allow(dead_code)]
    pub fn release_source_for_move(&self) -> Result<()> {
        self.verify(&self.source.root)?;
        self.verified.take();
        Ok(())
    }

    pub fn flush_ms(&self, dir: &Path) -> Result<f64> {
        let start = Instant::now();
        let _parents = pin_parents(dir)?;
        let mut directories = Vec::new();
        let mut snapshot = Snapshot::new(dir);
        for (name, entry) in &self.entries {
            let path = absolute(dir, name);
            if let Some((size, _)) = entry {
                let file = File::options()
                    .access_mode(FILE_GENERIC_WRITE | FILE_READ_ATTRIBUTES)
                    .share_mode(FILE_SHARE_READ)
                    .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
                    .open(&path)?;
                snapshot.ids.push(identity(&file, false)?);
                if file.metadata()?.len() != *size {
                    return Err(format!("파일 크기 불일치  {}", path.display()).into());
                }
                file.sync_all()?;
            } else {
                let file = open_dir(&path)?;
                snapshot.ids.push(identity(&file, true)?);
                directories.push(file);
            }
        }
        if dir == self.source.root {
            if snapshot.ids != self.source.ids {
                return Err("생성한 원본이 변경되었습니다.".into());
            }
        } else {
            self.flushed.replace(Some(snapshot));
        }
        Ok(start.elapsed().as_secs_f64() * 1000.)
    }

    // Every expected item has its own handle. Also enumerate to detect extra
    // entries, wrong case, and changes to the set of empty subdirectories.
    fn check_names(&self, root: &Path) -> Result<()> {
        let mut count = 1;
        for (name, entry) in &self.entries {
            if entry.is_some() {
                continue;
            }
            for child in fs::read_dir(absolute(root, name))? {
                let child = child?;
                if !self.entries.contains_key(&name.join(child.file_name())) {
                    return Err(format!("예상하지 않은 항목  {}", child.path().display()).into());
                }
                count += 1;
            }
        }
        if count != self.entries.len() {
            return Err(format!("시험 폴더의 항목 수 불일치  {}", root.display()).into());
        }
        Ok(())
    }

    pub fn verify(&self, dir: &Path) -> Result<()> {
        self.verified.take();
        let flushed = self.flushed.borrow();
        let expected = if dir == self.source.root {
            &self.source
        } else {
            flushed
                .as_ref()
                .filter(|s| s.root == dir)
                .ok_or("쓰기를 완료한 대상 경로가 아닙니다.")?
        };
        let mut verified = Verified {
            root: dir.to_owned(),
            _parents: pin_parents(dir)?,
            handles: Vec::with_capacity(self.entries.len()),
        };
        let mut buf = vec![0; MIB as usize];
        for ((name, entry), id) in self.entries.iter().zip(&expected.ids) {
            let path = absolute(dir, name);
            let mut file = File::options()
                .access_mode(FILE_GENERIC_READ | DELETE)
                .share_mode(FILE_SHARE_READ)
                .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT | FILE_FLAG_BACKUP_SEMANTICS)
                .open(&path)?;
            if identity(&file, entry.is_none())? != *id {
                return Err(format!("시험 항목이 교체되었습니다. {}", path.display()).into());
            }
            if let Some((size, hash)) = entry {
                if file.metadata()?.len() != *size {
                    return Err(format!("파일 크기 불일치  {}", path.display()).into());
                }
                let mut hasher = blake3::Hasher::new();
                let mut left = *size;
                while left > 0 {
                    let chunk = &mut buf[..left.min(MIB) as usize];
                    file.read_exact(chunk)?;
                    hasher.update(chunk);
                    left -= chunk.len() as u64;
                }
                if hasher.finalize() != *hash {
                    return Err(format!("BLAKE3 불일치  {}", path.display()).into());
                }
            }
            verified.handles.push(file);
        }
        self.check_names(dir)?;
        self.verified.replace(Some(verified));
        Ok(())
    }

    pub fn remove_verified(&self, dir: &Path) -> Result<()> {
        let verified = self
            .verified
            .take()
            .filter(|v| v.root == dir)
            .ok_or("검증한 시험 폴더만 정리할 수 있습니다.")?;
        self.check_names(dir)?;
        // Children close before parents. A racing extra item prevents rmdir.
        // Never resolve a path again to decide which object to delete.
        for file in verified.handles.into_iter().rev() {
            let info = FILE_DISPOSITION_INFO { DeleteFile: true };
            // SAFETY: we own the handle and pass exactly one valid disposition.
            if unsafe {
                SetFileInformationByHandle(
                    file.as_raw_handle(),
                    FileDispositionInfo,
                    std::ptr::from_ref(&info).cast(),
                    size_of_val(&info) as u32,
                )
            } == 0
            {
                return Err(io::Error::last_os_error().into());
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::common::tests::TempDir;

    #[test]
    fn dataset_sizes_and_empty_directories_are_reproducible() {
        for (kind, files, dirs, bytes) in [
            (Kind::Large(2048 * MIB), 1, 0, 2_147_483_648),
            (Kind::Large(750 * MIB), 1, 0, 786_432_000),
            (Kind::Mixed, 145, 0, 144 * MIB + 128 * SMALL),
            (Kind::Tree, 256, 56, MIB),
        ] {
            assert_eq!(
                (kind.files(), kind.dirs(), kind.bytes()),
                (files, dirs, bytes)
            );
        }
        assert_eq!(
            Kind::Tree
                .layout()
                .keys()
                .filter(|p| p.ends_with("empty"))
                .count(),
            20
        );
    }

    #[test]
    fn tree_cleanup_requires_verified_handles_and_preserves_unknown_files() -> Result<()> {
        let temp = TempDir::new()?;
        let source = temp.0.join("source");
        let manifest = Kind::Tree.create(&source)?;
        assert!(Kind::Tree.create(&source).is_err());
        assert!(manifest.remove_verified(&source).is_err());
        manifest.flush_ms(&source)?;
        manifest.verify(&source)?;
        let known = source.join("group-1/sub-2/leaf/03.bin");
        assert!(fs::rename(&known, temp.0.join("moved")).is_err());
        let extra = source.join("group-1/empty/keep");
        fs::write(&extra, b"preserve me")?;
        assert!(manifest.remove_verified(&source).is_err());
        assert_eq!(fs::read(&extra)?, b"preserve me");
        assert!(known.exists());
        assert!(manifest.verify(&source).is_err());
        fs::remove_file(extra)?;
        manifest.verify(&source)?;
        manifest.remove_verified(&source)?;
        assert!(!source.try_exists()?);
        Ok(())
    }

    #[test]
    fn verifies_hash_size_and_file_identity_in_separate_destination() -> Result<()> {
        let temp = TempDir::new()?;
        let source = temp.0.join("source");
        let dest = temp.0.join("copy");
        let manifest = Kind::Tree.create(&source)?;
        // Independent generation reproduces exactly the same names and bytes.
        Kind::Tree.create(&dest)?;
        let path = dest.join("group-0/sub-2/leaf/02.bin");
        let data = fs::read(&path)?;
        manifest.flush_ms(&dest)?;
        fs::write(&path, b"short")?;
        assert!(manifest.verify(&dest).is_err());
        let mut altered = data.clone();
        *altered.last_mut().unwrap() ^= 1;
        fs::write(&path, altered)?;
        assert!(manifest.verify(&dest).is_err());
        fs::rename(&path, temp.0.join("displaced"))?;
        fs::write(&path, &data)?;
        assert!(manifest.verify(&dest).is_err());
        assert!(manifest.remove_verified(&dest).is_err());
        assert_eq!(fs::read(&path)?, data);
        manifest.flush_ms(&dest)?;
        manifest.verify(&dest)?;
        manifest.remove_verified(&dest)?;
        manifest.verify(&source)?;
        manifest.remove_verified(&source)?;
        assert!(!dest.try_exists()?);
        Ok(())
    }

    #[test]
    fn missing_empty_folder_and_hard_links_fail_closed() -> Result<()> {
        let temp = TempDir::new()?;
        let source = temp.0.join("source");
        let manifest = Kind::Tree.create(&source)?;
        let alias = temp.0.join("outside");
        fs::hard_link(source.join("group-2/sub-3/leaf/15.bin"), &alias)?;
        assert!(manifest.verify(&source).is_err());
        fs::remove_file(alias)?;
        fs::remove_dir(source.join("group-3/sub-1/empty"))?;
        assert!(manifest.verify(&source).is_err());
        assert!(manifest.remove_verified(&source).is_err());
        assert!(source.exists());
        Ok(())
    }
}
