//! Rename and delete through the exact handles that passed the identity checks.
use std::{
    fmt,
    fs::File,
    hash::{BuildHasher, RandomState},
    io,
    os::windows::{fs::OpenOptionsExt, io::AsRawHandle},
    path::Path,
};
use windows_sys::Win32::Storage::FileSystem::{
    BY_HANDLE_FILE_INFORMATION, DELETE, FILE_ATTRIBUTE_READONLY, FILE_DISPOSITION_INFO,
    FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT, FILE_READ_ATTRIBUTES,
    FILE_SHARE_READ, FileDispositionInfo, GetFileInformationByHandle, SYNCHRONIZE,
    SetFileInformationByHandle,
};

use crate::verify::{self, ReplacementStreams};
use crate::win32::{FileId, file_id, handle_id, publish_absolute};

pub(super) fn for_rename(path: &Path, expected: &FileId, directory: bool) -> io::Result<File> {
    let file = File::options()
        .access_mode(DELETE | FILE_READ_ATTRIBUTES | SYNCHRONIZE)
        .share_mode(FILE_SHARE_READ)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT | FILE_FLAG_BACKUP_SEMANTICS)
        .open(path)?;
    let meta = file.metadata()?;
    crate::copy::supported(path, &meta)?;
    if meta.is_dir() != directory || handle_id(&file)? != *expected {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!(
                "항목이 변경되었거나 지원하지 않는 형식입니다. {}",
                path.display()
            ),
        ));
    }
    Ok(file)
}

// Never bypass read-only protection on a user file, even during backup cleanup.
pub(super) fn delete_verified(file: &File) -> io::Result<()> {
    #[cfg(test)]
    if tests::deny_cleanup() {
        return Err(io::ErrorKind::PermissionDenied.into());
    }
    let info = FILE_DISPOSITION_INFO { DeleteFile: true };
    // SAFETY: the owned handle and input buffer live until this call returns.
    if unsafe {
        SetFileInformationByHandle(
            file.as_raw_handle(),
            FileDispositionInfo,
            std::ptr::from_ref(&info).cast(),
            size_of_val(&info) as u32,
        )
    } == 0
    {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

// The caller must not discard its staging handle on an uncertain or committed
// rename. It could already refer to the published file.
#[derive(Debug)]
struct Preserve(String);

impl fmt::Display for Preserve {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for Preserve {}

pub(crate) fn preserve_on_error(error: &io::Error) -> bool {
    error.get_ref().is_some_and(|e| e.is::<Preserve>())
}

pub(super) fn preserve(message: String) -> io::Error {
    io::Error::other(Preserve(message))
}

fn rename(file: &File, target: &Path) -> io::Result<FileId> {
    let id = handle_id(file)?;
    // The handle denies removal, so a completed rename must still name this
    // object. Never infer success solely from a path after an API error.
    let result = publish_absolute(file, target);
    let observed = file_id(target);
    match (&result, &observed) {
        (Ok(()), Ok(actual)) if handle_id(file).ok() == Some(*actual) => return Ok(*actual),
        (Err(_), Ok(actual)) if *actual != id && handle_id(file).ok() == Some(id) => {
            return Err(result.unwrap_err());
        }
        (Err(_), Err(e))
            if e.kind() == io::ErrorKind::NotFound && handle_id(file).ok() == Some(id) =>
        {
            return Err(result.unwrap_err());
        }
        _ => {}
    }
    let reason = match (result, observed) {
        (Err(e), _) | (_, Err(e)) => e.to_string(),
        _ => "대상 식별자 불일치".to_owned(),
    };
    Err(preserve(format!(
        "이름 변경 결과를 확인할 수 없어 파일을 보존했습니다. {}  {reason}",
        target.display(),
    )))
}

pub(super) fn check_replacement(old: &File) -> io::Result<()> {
    let mut info = BY_HANDLE_FILE_INFORMATION::default();
    // SAFETY: the file remains open and info is writable for the whole call.
    if unsafe { GetFileInformationByHandle(old.as_raw_handle(), &mut info) } == 0 {
        return Err(io::Error::last_os_error());
    }
    if info.dwFileAttributes & FILE_ATTRIBUTE_READONLY != 0 || info.nNumberOfLinks != 1 {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "읽기 전용 파일이나 하드 링크는 교체할 수 없습니다.",
        ));
    }
    Ok(())
}

pub(crate) fn publish(file: &File, target: &Path, approved: Option<&FileId>) -> io::Result<()> {
    let streams = approved
        .map(|_| verify::pin_replacement(target))
        .transpose()?;
    publish_guarded(file, target, approved.zip(streams.as_ref())).map(|_| ())
}

pub(super) fn publish_guarded(
    file: &File,
    target: &Path,
    approved: Option<(&FileId, &ReplacementStreams)>,
) -> io::Result<FileId> {
    let Some(approval) = approved else {
        return rename(file, target);
    };
    replace(file, target, approval, || rename(file, target))
}

pub(super) fn replace_staged(
    file: &File,
    stage: &Path,
    target: &Path,
    approval: (&FileId, &ReplacementStreams),
    confirm: impl FnOnce() -> io::Result<()>,
) -> io::Result<FileId> {
    replace(file, target, approval, || {
        let published = rename(file, target)?;
        if let Err(error) = confirm() {
            if preserve_on_error(&error) {
                return Err(error);
            }
            if let Err(rollback) = rename(file, stage) {
                return Err(preserve(format!(
                    "교체 확인 실패  {error}  새 파일 회수 실패  {rollback}  대상 {}",
                    target.display(),
                )));
            }
            return Err(error);
        }
        Ok(published)
    })
}

fn replace(
    file: &File,
    target: &Path,
    (&expected, streams): (&FileId, &ReplacementStreams),
    install: impl FnOnce() -> io::Result<FileId>,
) -> io::Result<FileId> {
    let incoming = handle_id(file)?;
    if incoming == expected || !file.metadata()?.is_file() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "같은 파일 또는 폴더로 기존 파일을 교체할 수 없습니다.",
        ));
    }
    let old = for_rename(target, &expected, false)?;
    check_replacement(&old)?;
    streams.recheck(target)?;
    let nonce = RandomState::new().hash_one(target);
    let backup = target.with_file_name(format!(".blink-{nonce:016x}.bak"));
    // These two renames are not atomic as a pair. Every rename, including
    // rollback, refuses to overwrite any file created during the gap.
    rename(&old, &backup)?;
    #[cfg(test)]
    tests::after_backup(target);
    let published = install().map_err(|error| {
        if preserve_on_error(&error) {
            return preserve(format!("{error}  기존 파일 백업 {}", backup.display()));
        }
        if let Err(restore) = rename(&old, target) {
            return preserve(format!(
                "교체 실패  {error}  복원 실패  {restore}  대상 {}  백업 {}",
                target.display(),
                backup.display(),
            ));
        }
        error
    })?;
    streams
        .recheck(&backup)
        .and_then(|()| delete_verified(&old))
        .map(|()| published)
        .map_err(|error| {
            preserve(format!(
                "대상 반영 완료  {}  기존 파일 백업을 지우지 못했습니다. {}  {error}",
                target.display(),
                backup.display(),
            ))
        })
}

#[cfg(test)]
#[path = "fsops/tests.rs"]
mod tests;
