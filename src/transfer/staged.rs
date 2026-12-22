//! Verified publication and delayed, identity-checked cross-volume deletion.
use super::{FileId, Progress, copy, fsops, issue, verify, win32};
use std::{
    fs::File,
    hash::{BuildHasher, RandomState},
    io::{self, Error, ErrorKind},
    os::windows::fs::OpenOptionsExt,
    path::{Path, PathBuf},
};
use windows_sys::Win32::{
    Foundation::{ERROR_ACCESS_DENIED, ERROR_SHARING_VIOLATION, GENERIC_WRITE},
    Storage::FileSystem::{FILE_FLAG_OPEN_REPARSE_POINT, FILE_READ_ATTRIBUTES, FILE_SHARE_READ},
};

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
    let open = |access| {
        let file = File::options()
            .access_mode(access)
            .share_mode(FILE_SHARE_READ)
            .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
            .open(path)?;
        if win32::handle_id(&file)? != *id {
            return Err(issue(
                ErrorKind::InvalidData,
                path,
                "파일이 교체되었습니다.",
            ));
        }
        Ok(file)
    };
    let readonly = win32::clear_readonly(&open(FILE_READ_ATTRIBUTES)?)?;
    let writer = open(GENERIC_WRITE);
    if let Some(readonly) = readonly {
        readonly.restore()?;
    }
    writer?.sync_all()
}

fn verified(
    source: &Path,
    target: &Path,
    staged: Option<&File>,
    stored: bool,
    pooled: bool,
    state: &Progress,
) -> io::Result<verify::VerifiedStreams> {
    let size = staged
        .map_or_else(|| target.metadata(), File::metadata)?
        .len();
    state
        .verifying
        .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let clock = (!pooled && size > copy::SMALL_LIMIT).then(|| state.begin_check(source, size));
    let mut checked = 0;
    let check = |bytes| {
        state.check()?;
        checked += bytes;
        if let Some(clock) = &clock {
            clock.update(checked);
        }
        state
            .verified_bytes
            .fetch_add(bytes, std::sync::atomic::Ordering::Relaxed);
        Ok(())
    };
    let result = match staged {
        Some(file) => verify::verify_pinned(source, target, Some(file), check),
        None if stored => verify::verify_stored(source, target, check),
        None => verify::verify_file(source, target, check),
    };
    state
        .verifying
        .fetch_sub(1, std::sync::atomic::Ordering::Relaxed);
    drop(clock);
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
    pooled: bool,
    bytes: u64,
) -> io::Result<FileId> {
    let nonce = RandomState::new().hash_one(source);
    let path = target.with_file_name(format!(".blink-{nonce:016x}.part"));
    state.check()?;
    let (file, pending) = if approved.is_some() {
        win32::copy_replacement(source, &path, state, bytes)?
    } else {
        win32::copy_pending(source, &path, state, false, bytes, None)?
    };
    let result = (|| {
        if let Some(approval) = approved {
            if !verify {
                state
                    .verify_bytes
                    .fetch_add(bytes, std::sync::atomic::Ordering::Relaxed);
            }
            file.sync_all()?;
            let streams = verified(source, &path, Some(&file), false, pooled, state)?;
            return fsops::replace_staged(&file, &path, target, approval, || {
                let confirmation = file.sync_all().and_then(|()| state.check());
                streams.recheck(source, target).map_err(|error| {
                    fsops::preserve(format!("교체한 파일 보존  {}  {error}", target.display()))
                })?;
                confirmation
            });
        }
        let _verified = if verify {
            Some(verified(source, &path, None, false, pooled, state)?)
        } else {
            state.check()?;
            None
        };
        fsops::publish_guarded(&file, target, None)
    })();
    let published = result.map_err(|error| {
        if fsops::preserve_on_error(&error) {
            return fsops::preserve(format!(
                "반영 상태 확인 필요  {error}  임시 경로 {}",
                path.display()
            ));
        }
        cleanup(&file, &path, error)
    })?;
    pending.commit();
    Ok(published)
}

pub(super) struct Removal {
    pub(super) source: PathBuf,
    pub(super) source_id: FileId,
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

    pub(super) fn finish(&self, pooled: bool, state: &Progress) -> io::Result<bool> {
        let Err(e) = self.remove(pooled, state) else {
            return Ok(true);
        };
        let blocked = matches!(
            e.raw_os_error().map(|code| code as u32),
            Some(ERROR_ACCESS_DENIED | ERROR_SHARING_VIOLATION)
        );
        let error = issue(
            e.kind(),
            &self.source,
            &format!(
                "복사 완료, 원본 삭제 중단  {e} · 대상 {}",
                self.target.display()
            ),
        );
        if !blocked {
            return Err(error);
        }
        state
            .skip_failure(&self.source, &self.target, error)
            .map(|()| false)
    }

    fn remove(&self, pooled: bool, state: &Progress) -> io::Result<()> {
        state.check()?;
        let _parents =
            super::pin_parents([self.source.parent().unwrap(), self.target.parent().unwrap()])?;
        if !self.dir {
            flush(&self.target, &self.target_id)?;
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
            win32::discard(&source)
        } else {
            let _streams = verified(&self.source, &self.target, None, true, pooled, state)?;
            win32::discard(&source)
        }
    }
}
