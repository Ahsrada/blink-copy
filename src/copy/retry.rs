//! A retry is a new, single-file job. Never replay a directory, a completed
//! move, or a cleanup operation after a file may already have been published.
use super::*;
use win32::FileId;
use windows_sys::Win32::Storage::FileSystem::{FILE_READ_ATTRIBUTES, FILE_SHARE_DELETE};

#[derive(PartialEq, Eq, Clone)]
struct Stamp {
    id: FileId,
    size: u64,
    write: u64,
    created: u64,
    attrs: u32,
}

fn stamp(path: &Path, protect: bool) -> io::Result<(Stamp, File)> {
    let sharing = if protect {
        FILE_SHARE_READ | FILE_SHARE_DELETE
    } else {
        FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE
    };
    let mut options = File::options();
    if protect {
        options.read(true);
    } else {
        options.access_mode(FILE_READ_ATTRIBUTES);
    }
    let file = options
        .share_mode(sharing)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
        .open(path)?;
    let m = file.metadata()?;
    supported(path, &m)?;
    if !m.is_file() {
        return Err(ErrorKind::InvalidInput.into());
    }
    let info = Stamp {
        id: win32::handle_id(&file)?,
        size: m.len(),
        write: m.last_write_time(),
        created: m.creation_time(),
        attrs: m.file_attributes(),
    };
    Ok((info, file))
}

#[derive(Clone)]
pub(crate) struct Retry {
    pub source: PathBuf,
    pub destination: PathBuf,
    before: Stamp,
    parent: FileId,
    previous: Option<Stamp>,
}

impl Retry {
    pub fn source_id(&self) -> FileId {
        self.before.id
    }

    pub fn needs_consent(&self) -> bool {
        self.previous.is_some()
    }

    pub fn validate(&self) -> io::Result<Vec<File>> {
        let changed = || {
            Error::new(
                ErrorKind::InvalidData,
                "원본 또는 대상이 변경되어 재시도를 중단했습니다. 항목을 다시 선택하세요.",
            )
        };
        let mut guards = Vec::new();
        for path in [&self.source, &self.destination] {
            if checked_root(path)? != *path {
                return Err(changed());
            }
        }
        let dest = pin_destination(&self.destination)?;
        if win32::handle_id(&dest)? != self.parent {
            return Err(changed());
        }
        guards.push(dest);
        let (new, src) = stamp(&self.source, true)?;
        if new != self.before {
            return Err(changed());
        }
        guards.push(src);
        let target = self.destination.join(self.source.file_name().unwrap());
        match (stamp(&target, true), &self.previous) {
            (Ok((stamp, guard)), Some(old)) if &stamp == old => guards.push(guard),
            (Err(e), None) if e.kind() == ErrorKind::NotFound => {}
            _ => return Err(changed()),
        }
        Ok(guards)
    }
}

impl Progress {
    pub(crate) fn keep_retry(&self, retry: Retry) {
        self.retry
            .lock()
            .unwrap()
            .entry(retry.source.clone())
            .or_insert(retry);
    }

    pub(crate) fn remember_failure(
        &self,
        source: &Path,
        target: &Path,
        source_id: Option<FileId>,
        approved: Option<FileId>,
        error: &Error,
    ) {
        if matches!(
            error.kind(),
            ErrorKind::Interrupted
                | ErrorKind::InvalidInput
                | ErrorKind::InvalidData
                | ErrorKind::Unsupported
                | ErrorKind::AlreadyExists
        ) {
            return;
        }
        let Some(destination) = target.parent() else {
            return;
        };
        if source.file_name() != target.file_name() {
            return;
        }
        let Ok((before, _)) = stamp(source, false) else {
            return;
        };
        if source_id.is_some_and(|id| id != before.id) {
            return;
        }
        let previous = match (stamp(target, false), approved) {
            (Ok((s, _)), Some(id)) if id == s.id => Some(s),
            (Err(e), None) if e.kind() == ErrorKind::NotFound => None,
            _ => return,
        };
        let Ok(parent) = win32::file_id(destination) else {
            return;
        };
        self.keep_retry(Retry {
            source: source.to_owned(),
            destination: destination.to_owned(),
            before,
            previous,
            parent,
        });
    }
}
