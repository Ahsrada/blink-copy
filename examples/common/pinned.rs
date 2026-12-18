//! Pin the measured binary and compute its identity from the same handle.
use crate::common::{Result, check_dir};
use std::{
    env,
    fs::File,
    io,
    os::windows::{fs::OpenOptionsExt, io::AsRawHandle},
    path::{Path, PathBuf},
};
use windows_sys::Win32::Storage::FileSystem::{
    BY_HANDLE_FILE_INFORMATION, DELETE, FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_REPARSE_POINT,
    FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT, FILE_GENERIC_READ, FILE_SHARE_READ,
    FILE_SHARE_WRITE, GetFileInformationByHandle,
};

pub(crate) type FileId = (u32, u32, u32);

pub(crate) fn open(path: &Path, directory: bool, delete: bool) -> Result<(File, FileId)> {
    let share = if directory {
        FILE_SHARE_READ | FILE_SHARE_WRITE
    } else {
        FILE_SHARE_READ
    };
    let file = File::options()
        .access_mode(FILE_GENERIC_READ | if delete { DELETE } else { 0 })
        .share_mode(share)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
        .open(path)?;
    let mut info = BY_HANDLE_FILE_INFORMATION::default();
    // SAFETY: file owns the handle and info is an initialized output buffer.
    if unsafe { GetFileInformationByHandle(file.as_raw_handle(), &mut info) } == 0 {
        return Err(io::Error::last_os_error().into());
    }
    if info.dwFileAttributes & FILE_ATTRIBUTE_REPARSE_POINT != 0
        || (info.dwFileAttributes & FILE_ATTRIBUTE_DIRECTORY != 0) != directory
        // Cargo may hard-link a binary. Multiple links are unsafe for cleanup.
        || (delete && !directory && info.nNumberOfLinks != 1)
    {
        return Err(format!("Unexpected type or link at {}", path.display()).into());
    }
    Ok((
        file,
        (
            info.dwVolumeSerialNumber,
            info.nFileIndexHigh,
            info.nFileIndexLow,
        ),
    ))
}

pub(crate) struct Binary {
    pub label: &'static str,
    pub path: PathBuf,
    pub hash: blake3::Hash,
    _guard: File,
}

impl Binary {
    pub fn load(label: &'static str, directory: Option<PathBuf>) -> Result<Self> {
        let dir = match directory {
            Some(path) => path,
            None => profile(&env::current_exe()?)?.to_owned(),
        };
        for parent in dir.ancestors() {
            check_dir(parent)?;
        }
        let path = dir.join("blink-copy.exe");
        let (mut guard, _) =
            open(&path, false, false).map_err(|e| format!("{}  {e}", path.display()))?;
        let hash = blake3::Hasher::new().update_reader(&mut guard)?.finalize();
        let binary = Self {
            label,
            path,
            hash,
            _guard: guard,
        };
        println!(
            "{}  {}  BLAKE3 {}",
            binary.label,
            binary.path.display(),
            binary.hash
        );
        Ok(binary)
    }
}

// Cargo places examples in <target>/<profile>/examples, even with --target-dir.
// Refuse unknown layouts rather than falling back to a different installation.
pub(crate) fn profile(example: &Path) -> Result<&Path> {
    example
        .parent()
        .filter(|p| p.ends_with("examples"))
        .and_then(Path::parent)
        .ok_or_else(|| {
            format!(
                "Expected a Cargo examples directory for {}",
                example.display()
            )
            .into()
        })
}
