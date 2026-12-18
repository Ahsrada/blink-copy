//! Verified publication and delayed, identity-checked cross-volume deletion.
use super::{FileId, Progress, copy, fsops, issue, verify, win32};
use std::{
    fs::File,
    hash::{BuildHasher, RandomState},
    io::{self, Error, ErrorKind},
    os::windows::fs::OpenOptionsExt,
    path::{Path, PathBuf},
};
use windows_sys::Win32::Storage::FileSystem::{FILE_FLAG_OPEN_REPARSE_POINT, FILE_SHARE_READ};

fn cleanup(file: &File, path: &Path, error: Error) -> Error {
    match win32::discard(file) {
        Ok(()) => error,
        Err(e) => issue(
            ErrorKind::Other,
            path,
            &format!("{error} · 임시 파일 정리 실패  {e}"),
        ),
    }
}

fn flush_for_move(file: File, path: &Path, id: &FileId) -> io::Result<File> {
    // The normal copy handle has metadata and delete rights only. Re-check
    // identity after both open transitions. Never flush or delete a substitute.
    drop(file);
    let flush = (|| {
        let writer = File::options()
            .write(true)
            .share_mode(FILE_SHARE_READ)
            .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
            .open(path)?;
        if win32::handle_id(&writer)? != *id {
            return Err(issue(
                ErrorKind::InvalidData,
                path,
                "임시 파일이 교체되었습니다.",
            ));
        }
        writer.sync_all()
    })();
    let guard = fsops::for_rename(path, id, false).map_err(|e| {
        issue(
            e.kind(),
            path,
            &format!("임시 파일 확인 실패로 원본 보존  {e}"),
        )
    })?;
    if let Err(e) = flush {
        return Err(cleanup(&guard, path, e));
    }
    Ok(guard)
}

pub(super) fn publish_copy(
    source: &Path,
    target: &Path,
    approved: Option<(&FileId, &verify::ReplacementStreams)>,
    state: &Progress,
    verify: bool,
    moving: bool,
) -> io::Result<FileId> {
    let nonce = RandomState::new().hash_one(source);
    let path = target.with_file_name(format!(".blink-{nonce:016x}.part"));
    state.check()?;
    // Reopen the completed stage with read-sharing only after CopyFile2
    // releases its write access, so another read can check every stream.
    let mut file = win32::copy_new(source, &path, state, false)?;
    let id = win32::handle_id(&file).map_err(|e| cleanup(&file, &path, e))?;
    if moving {
        file = flush_for_move(file, &path, &id)?;
    }
    let result = (|| {
        let _verified = if verify {
            Some(verify::verify_file(source, &path, || state.check())?)
        } else {
            None
        };
        state.check()?;
        fsops::publish_guarded(&file, target, approved)
    })();
    if let Err(error) = result {
        if fsops::preserve_on_error(&error) {
            return Err(issue(
                ErrorKind::Other,
                &path,
                &format!("반영 상태 확인 필요  {error}"),
            ));
        }
        return Err(cleanup(&file, &path, error));
    }
    Ok(id)
}

pub(super) struct Removal {
    pub(super) source: PathBuf,
    source_id: FileId,
    pub(super) target: PathBuf,
    target_id: FileId,
    pub(super) dir: bool,
}

impl Removal {
    pub(super) fn new(
        source: &Path,
        source_id: FileId,
        target: &Path,
        target_id: FileId,
        dir: bool,
    ) -> Self {
        Self {
            source: source.to_owned(),
            source_id,
            target: target.to_owned(),
            target_id,
            dir,
        }
    }

    pub(super) fn finish(&self, state: &Progress) -> io::Result<()> {
        self.remove(state).map_err(|e| {
            issue(
                e.kind(),
                &self.source,
                &format!(
                    "복사 완료, 원본 삭제 중단  {e} · 대상 {}",
                    self.target.display()
                ),
            )
        })
    }

    fn remove(&self, state: &Progress) -> io::Result<()> {
        state.check()?;
        // No directory traversal handle from the copy pass survives here.
        // Pin parents again before revalidating either pathname.
        let mut parents = Vec::new();
        for path in [&self.source, &self.target] {
            let ancestors: Vec<_> = path
                .ancestors()
                .skip(1)
                .filter(|p| p.parent().is_some())
                .collect();
            for dir in ancestors.into_iter().rev() {
                parents.push(copy::pin_destination(dir)?);
            }
        }
        let (target, meta) = copy::pin(&self.target, FILE_SHARE_READ)?;
        if win32::handle_id(&target)? != self.target_id || meta.is_dir() != self.dir {
            return Err(issue(
                ErrorKind::InvalidData,
                &self.target,
                "확인한 대상이 변경되었습니다.",
            ));
        }
        let source = fsops::for_rename(&self.source, &self.source_id, self.dir)?;
        // Only explicitly planned files are removed. The OS rejects removal
        // of a directory that has acquired any unplanned children.
        if self.dir {
            verify::ensure_plain_directory(&self.source)?;
            fsops::delete_verified(&source)
        } else {
            let _streams = verify::verify_file(&self.source, &self.target, || state.check())?;
            fsops::delete_verified(&source)
        }
    }
}
