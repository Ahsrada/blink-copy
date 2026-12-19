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

fn flush(path: &Path, id: &FileId) -> io::Result<()> {
    let writer = File::options()
        .write(true)
        .share_mode(FILE_SHARE_READ)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
        .open(path)?;
    if win32::handle_id(&writer)? != *id {
        return Err(issue(
            ErrorKind::InvalidData,
            path,
            "파일이 교체되었습니다.",
        ));
    }
    writer.sync_all()
}

fn flush_for_move(file: File, path: &Path, id: &FileId) -> io::Result<File> {
    // The normal copy handle has metadata and delete rights only. Re-check
    // identity after both open transitions. Never flush or delete a substitute.
    drop(file);
    let flushed = flush(path, id);
    let guard = fsops::for_rename(path, id, false).map_err(|e| {
        issue(
            e.kind(),
            path,
            &format!("임시 파일 확인 실패로 원본 보존  {e}"),
        )
    })?;
    if let Err(e) = flushed {
        return Err(cleanup(&guard, path, e));
    }
    Ok(guard)
}

fn verified(source: &Path, target: &Path, state: &Progress) -> io::Result<verify::VerifiedStreams> {
    state
        .verifying
        .store(true, std::sync::atomic::Ordering::Relaxed);
    let result = verify::verify_file(source, target, || state.check());
    state
        .verifying
        .store(false, std::sync::atomic::Ordering::Relaxed);
    let streams = result?;
    #[cfg(test)]
    if super::tests::PAUSE_AFTER_VERIFY.take() {
        state.set_paused(true);
    }
    // A pause can start during the final enumeration. No unchecked wait
    // may separate stream validation from publication or source deletion.
    while state.is_paused() {
        state.check()?;
        streams.recheck(source, target)?;
    }
    if state.cancelled.load(std::sync::atomic::Ordering::Acquire) {
        return Err(ErrorKind::Interrupted.into());
    }
    Ok(streams)
}

pub(super) fn publish_copy(
    source: &Path,
    target: &Path,
    approved: Option<(&FileId, &verify::ReplacementStreams)>,
    state: &Progress,
    verify: bool,
    moving: bool,
    bytes: u64,
) -> io::Result<FileId> {
    let nonce = RandomState::new().hash_one(source);
    let path = target.with_file_name(format!(".blink-{nonce:016x}.part"));
    state.check()?;
    // Reopen the completed stage with read-sharing only after CopyFile2
    // releases its write access, so another read can check every stream.
    let (mut file, pending) = win32::copy_pending(source, &path, state, false, bytes)?;
    let id = win32::handle_id(&file).map_err(|e| cleanup(&file, &path, e))?;
    if moving {
        file = flush_for_move(file, &path, &id)?;
    }
    let result = (|| {
        let _verified = if verify {
            Some(verified(source, &path, state)?)
        } else {
            state.check()?;
            None
        };
        fsops::publish_guarded(&file, target, approved)
    })();
    let published = result.map_err(|error| {
        if fsops::preserve_on_error(&error) {
            return issue(
                ErrorKind::Other,
                &path,
                &format!("반영 상태 확인 필요  {error}"),
            );
        }
        cleanup(&file, &path, error)
    })?;
    pending.commit();
    Ok(published)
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
        let _parents =
            super::pin_parents([self.source.parent().unwrap(), self.target.parent().unwrap()])?;
        let (mut target, mut meta) = copy::pin(&self.target, FILE_SHARE_READ)?;
        if !self.dir && !verify::named_streams(&target)? {
            drop(target);
            flush(&self.target, &self.target_id)?;
            (target, meta) = copy::pin(&self.target, FILE_SHARE_READ)?;
        }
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
            let _streams = verified(&self.source, &self.target, state)?;
            fsops::delete_verified(&source)
        }
    }
}
