use std::{
    ffi::{OsString, c_void},
    fs::{File, OpenOptions},
    io,
    mem::offset_of,
    os::windows::{
        ffi::{OsStrExt, OsStringExt},
        fs::OpenOptionsExt,
        io::{AsRawHandle, FromRawHandle, RawHandle},
    },
    path::Path,
    sync::{
        OnceLock,
        atomic::{AtomicU64, Ordering::Relaxed},
    },
};
use windows_sys::Wdk::Storage::FileSystem::{
    FILE_RENAME_INFORMATION, FileRenameInformation, NtSetInformationFile,
};
use windows_sys::Win32::{
    Foundation::{
        DuplicateHandle, ERROR_REQUEST_ABORTED, FILETIME, GENERIC_READ, GENERIC_WRITE,
        RtlNtStatusToDosError, STATUS_PENDING, WAIT_OBJECT_0,
    },
    Storage::FileSystem::{
        BY_HANDLE_FILE_INFORMATION, COPY_FILE_FAIL_IF_EXISTS, COPYFILE2_CALLBACK_CHUNK_FINISHED,
        COPYFILE2_CALLBACK_STREAM_FINISHED, COPYFILE2_CALLBACK_STREAM_STARTED,
        COPYFILE2_EXTENDED_PARAMETERS, COPYFILE2_MESSAGE, COPYFILE2_MESSAGE_ACTION,
        COPYFILE2_PROGRESS_CANCEL, COPYFILE2_PROGRESS_CONTINUE, CopyFile2, DELETE,
        FILE_ATTRIBUTE_NORMAL, FILE_ATTRIBUTE_READONLY, FILE_ATTRIBUTE_REPARSE_POINT,
        FILE_BASIC_INFO, FILE_DISPOSITION_FLAG_DELETE,
        FILE_DISPOSITION_FLAG_IGNORE_READONLY_ATTRIBUTE, FILE_DISPOSITION_INFO,
        FILE_DISPOSITION_INFO_EX, FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT,
        FILE_NAME_NORMALIZED, FILE_READ_ATTRIBUTES, FILE_RENAME_INFO, FILE_SHARE_READ,
        FILE_WRITE_ATTRIBUTES, FileBasicInfo, FileDispositionInfo, FileDispositionInfoEx,
        FileRenameInfo, GetFileInformationByHandle, GetFileTime, GetFinalPathNameByHandleW,
        SYNCHRONIZE, SetFileInformationByHandle, SetFileTime,
    },
    System::{
        IO::IO_STATUS_BLOCK,
        Threading::{GetCurrentProcess, INFINITE, WaitForSingleObject},
    },
};

use crate::copy::Progress;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct FileId(u32, u32, u32);

pub(crate) fn handle_id(file: &File) -> io::Result<FileId> {
    id_for_handle(file.as_raw_handle())
}

pub(crate) fn same_volume(a: &FileId, b: &FileId) -> bool {
    a.0 == b.0
}

pub fn file_id(path: &Path) -> io::Result<FileId> {
    let file = OpenOptions::new()
        .access_mode(FILE_READ_ATTRIBUTES)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
        .open(path)?;
    id_for_handle(file.as_raw_handle())
}

fn information(handle: RawHandle) -> io::Result<BY_HANDLE_FILE_INFORMATION> {
    let mut info = BY_HANDLE_FILE_INFORMATION::default();
    // The owning File or CopyFile2 callback keeps this handle open.
    if unsafe { GetFileInformationByHandle(handle, &mut info) } == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(info)
}

fn id_for_handle(handle: RawHandle) -> io::Result<FileId> {
    let info = information(handle)?;
    if info.dwFileAttributes & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
        return Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "재분석 지점은 지원하지 않습니다.",
        ));
    }
    Ok(identity(info))
}

// Only an authenticated source placeholder may bypass the general reparse ban.
pub(crate) fn source_info(path: &Path, file: &File) -> io::Result<(FileId, crate::cloud::State)> {
    let state = crate::cloud::classify(path, file)?;
    Ok((identity(information(file.as_raw_handle())?), state))
}

fn identity(info: BY_HANDLE_FILE_INFORMATION) -> FileId {
    FileId(
        info.dwVolumeSerialNumber,
        info.nFileIndexHigh,
        info.nFileIndexLow,
    )
}

pub(crate) struct Context<'a> {
    state: &'a Progress,
    retain: bool,
    planned: u64,
    created: OnceLock<io::Result<Created>>,
    transferred: AtomicU64,
    tracked: Option<crate::copy::progress::TrackedFile<'a>>,
    lock: Option<File>,
}

impl Context<'_> {
    pub(crate) fn commit(mut self) {
        self.state
            .commit(self.planned, std::mem::take(self.transferred.get_mut()));
    }

    fn verify_lock(&self, source: RawHandle) -> io::Result<()> {
        if let Some(lock) = &self.lock
            && handle_id(lock)? != id_for_handle(source)?
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "복사를 시작하는 중 원본이 변경되었습니다.",
            ));
        }
        Ok(())
    }

    fn record(&self, total: u64, size: u64) {
        // Aggregate totals are based on metadata.len() (the unnamed
        // stream). Keep full per-file progress for named streams too.
        let counted = total.min(self.planned);
        let previous = self.transferred.fetch_max(counted, Relaxed);
        if counted > previous {
            self.state
                .current_bytes
                .fetch_add(counted - previous, Relaxed);
        }
        if let Some(tracked) = &self.tracked {
            tracked.observe(total, size);
        }
    }
}

impl Drop for Context<'_> {
    fn drop(&mut self) {
        let pending = *self.transferred.get_mut();
        if pending != 0 {
            self.state.current_bytes.fetch_sub(pending, Relaxed);
        }
    }
}

struct Created {
    id: FileId,
    retained: Option<File>,
    // Keep the staging identity even if reading the source times failed.
    times: io::Result<SourceTimes>,
}

#[derive(Default)]
struct SourceTimes {
    created: FILETIME,
    modified: FILETIME,
}

const CLEANUP_ACCESS: u32 = DELETE | FILE_READ_ATTRIBUTES | SYNCHRONIZE;
const STAGE_ACCESS: u32 = CLEANUP_ACCESS | FILE_WRITE_ATTRIBUTES;

impl SourceTimes {
    fn read(source: RawHandle) -> io::Result<Self> {
        let mut times = Self::default();
        // CopyFile2 owns the source handle for the duration of this callback.
        if unsafe {
            GetFileTime(
                source,
                &mut times.created,
                std::ptr::null_mut(),
                &mut times.modified,
            )
        } == 0
        {
            return Err(io::Error::last_os_error());
        }
        Ok(times)
    }

    fn apply(self, file: &File) -> io::Result<()> {
        // All streams are complete. The verified staging handle has
        // FILE_WRITE_ATTRIBUTES, so no path lookup or read-only toggle is needed.
        if unsafe {
            SetFileTime(
                file.as_raw_handle(),
                &self.created,
                std::ptr::null(),
                &self.modified,
            )
        } == 0
        {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }
}

fn duplicate_staged(handle: RawHandle) -> Option<File> {
    let mut duplicate = std::ptr::null_mut();
    // CopyFile2 owns the borrowed stream handle. Keep our own reference with
    // only the rights needed for metadata, rename, waiting and cleanup.
    unsafe {
        let process = GetCurrentProcess();
        if DuplicateHandle(process, handle, process, &mut duplicate, STAGE_ACCESS, 0, 0) == 0 {
            return None;
        }
        Some(File::from_raw_handle(duplicate))
    }
}

fn wide(path: &Path) -> Vec<u16> {
    // The caller builds paths from canonicalized roots and filesystem entry names.
    path.as_os_str().encode_wide().chain([0]).collect()
}

unsafe extern "system" fn progress(
    message: *const COPYFILE2_MESSAGE,
    context: *const c_void,
) -> COPYFILE2_MESSAGE_ACTION {
    // The context is borrowed for this synchronous call, including all callbacks.
    let context = unsafe { &*context.cast::<Context>() };
    let message = unsafe { &*message };
    if message.Type == COPYFILE2_CALLBACK_STREAM_STARTED {
        // Remember the actual object opened by CopyFile2, not just its pathname.
        let source = unsafe { message.Info.StreamStarted.hSourceFile };
        let handle = unsafe { message.Info.StreamStarted.hDestinationFile };
        let result = context.created.get_or_init(|| {
            Ok(Created {
                id: id_for_handle(handle)?,
                times: context
                    .verify_lock(source)
                    .and_then(|()| SourceTimes::read(source)),
                retained: if context.retain {
                    duplicate_staged(handle)
                } else {
                    None
                },
            })
        });
        if !matches!(result, Ok(created) if created.times.is_ok()) {
            return COPYFILE2_PROGRESS_CANCEL;
        }
        if let Some(tracked) = &context.tracked {
            tracked.observe(0, unsafe { message.Info.StreamStarted.uliTotalFileSize });
        }
    } else if message.Type == COPYFILE2_CALLBACK_CHUNK_FINISHED {
        // The message type selects the active member of this union.
        let chunk = unsafe { &message.Info.ChunkFinished };
        context.record(chunk.uliTotalBytesTransferred, chunk.uliTotalFileSize);
    } else if message.Type == COPYFILE2_CALLBACK_STREAM_FINISHED && context.tracked.is_some() {
        let stream = unsafe { &message.Info.StreamFinished };
        context.record(stream.uliTotalBytesTransferred, stream.uliTotalFileSize);
    }
    // Wait in this callback so CopyFile2 keeps its original handles and position.
    if context.state.may_continue() {
        COPYFILE2_PROGRESS_CONTINUE
    } else {
        COPYFILE2_PROGRESS_CANCEL
    }
}

// Keep this file's bytes and active-file entry until publication or rollback.
pub(crate) fn copy_pending<'a>(
    source: &Path,
    target: &Path,
    state: &'a Progress,
    retain: bool,
    planned: u64,
    lock: Option<File>,
) -> io::Result<(File, Context<'a>)> {
    let (created, context) = stage_with_options(source, target, state, retain, planned, lock, 0)?;
    Ok((take_staged(target, created)?, context))
}

pub(crate) fn copy_direct<'a>(
    source: &Path,
    target: &Path,
    state: &'a Progress,
    retain: bool,
    planned: u64,
    lock: Option<File>,
) -> io::Result<Context<'a>> {
    let (created, context) = stage_with_options(source, target, state, retain, planned, lock, 0)?;
    drop(take_staged(target, created)?);
    Ok(context)
}

pub(crate) fn copy_replacement<'a>(
    source: &Path,
    target: &Path,
    state: &'a Progress,
    planned: u64,
) -> io::Result<(File, Context<'a>)> {
    let (mut created, context) =
        stage_with_options(source, target, state, false, planned, None, 0)?;
    let open = || {
        let readonly = clear_readonly(&reopen_staged(target, &created.id, FILE_READ_ATTRIBUTES)?)?;
        let file = reopen_staged(
            target,
            &created.id,
            STAGE_ACCESS | GENERIC_READ | GENERIC_WRITE,
        );
        if let Some(readonly) = readonly {
            readonly.restore()?;
        }
        file
    };
    created.retained = Some(open().map_err(|e| clean_failed_stage(target, &created.id, e))?);
    Ok((take_staged(target, created)?, context))
}

#[cfg(test)]
pub fn copy_new(source: &Path, target: &Path, state: &Progress, retain: bool) -> io::Result<File> {
    Ok(copy_pending(source, target, state, retain, u64::MAX, None)?.0)
}

#[cfg(test)]
fn stage(source: &Path, target: &Path, state: &Progress, retain: bool) -> io::Result<Created> {
    Ok(stage_with_options(source, target, state, retain, u64::MAX, None, 0)?.0)
}

fn stage_with_options<'a>(
    source: &Path,
    target: &Path,
    state: &'a Progress,
    retain: bool,
    planned: u64,
    lock: Option<File>,
    options: u32,
) -> io::Result<(Created, Context<'a>)> {
    let mut context = Context {
        state,
        retain,
        planned,
        created: OnceLock::new(),
        transferred: AtomicU64::new(0),
        tracked: state.track(source),
        lock,
    };
    let params = COPYFILE2_EXTENDED_PARAMETERS {
        dwSize: size_of::<COPYFILE2_EXTENDED_PARAMETERS>() as u32,
        dwCopyFlags: COPY_FILE_FAIL_IF_EXISTS | options,
        pProgressRoutine: Some(progress),
        pvCallbackContext: std::ptr::from_ref(&context).cast_mut().cast(),
        ..Default::default()
    };
    let (from, to) = (wide(source), wide(target));
    // Both NUL-terminated buffers, the parameters and state outlive the call.
    let hr = unsafe { CopyFile2(from.as_ptr(), to.as_ptr(), &params) };
    #[cfg(test)]
    let hr = fault_tests::after_copy(hr, target, &context);
    let created = context.created.take().transpose()?;
    if hr < 0 {
        // Windows normally removes cancelled copies itself. Clean up remaining
        // fragments only if the callback proved ownership of this exact file.
        if let Some(Created {
            id,
            retained,
            times,
        }) = created
        {
            drop(retained);
            let error = times.err().unwrap_or_else(|| copy_error(hr, state));
            return Err(clean_failed_stage(target, &id, error));
        }
        return Err(copy_error(hr, state));
    }
    let created =
        created.ok_or_else(|| io::Error::other("임시 파일의 식별자를 확인할 수 없습니다."))?;
    Ok((created, context))
}

fn take_staged(target: &Path, created: Created) -> io::Result<File> {
    let file = match created.retained {
        Some(file) => file,
        None => reopen_staged(target, &created.id, STAGE_ACCESS).map_err(|e| {
            if e.kind() == io::ErrorKind::PermissionDenied {
                // An ACL can allow deletion but deny FILE_WRITE_ATTRIBUTES.
                clean_failed_stage(target, &created.id, e)
            } else {
                io::Error::new(e.kind(), format!("{}  {e}", target.display()))
            }
        })?,
    };
    if let Err(error) = created.times.and_then(|times| times.apply(&file)) {
        if let Err(cleanup) = discard(&file) {
            return Err(cleanup_error(target, error, cleanup));
        }
        return Err(error);
    }
    Ok(file)
}

fn clean_failed_stage(target: &Path, id: &FileId, error: io::Error) -> io::Error {
    match reopen_staged(target, id, CLEANUP_ACCESS).and_then(|file| discard(&file)) {
        Ok(()) => error,
        Err(e) if e.kind() == io::ErrorKind::NotFound => error,
        Err(e) => cleanup_error(target, error, e),
    }
}

fn cleanup_error(target: &Path, error: io::Error, cleanup: io::Error) -> io::Error {
    let kind = if error.kind() == io::ErrorKind::Interrupted {
        io::ErrorKind::Other
    } else {
        error.kind()
    };
    io::Error::new(
        kind,
        format!(
            "{error} 임시 파일 정리 실패  {}  {cleanup}",
            target.display()
        ),
    )
}

fn copy_error(hr: i32, state: &Progress) -> io::Error {
    // CopyFile2 returns HRESULT_FROM_WIN32, not GetLastError().
    if (hr as u32) >> 16 != 0x8007 {
        return io::Error::other(format!("CopyFile2 HRESULT 0x{hr:08X}"));
    }
    let code = hr as u32 & 0xffff;
    if code == ERROR_REQUEST_ABORTED && state.cancelled.load(Relaxed) {
        io::Error::new(io::ErrorKind::Interrupted, "복사를 취소했습니다.")
    } else {
        io::Error::from_raw_os_error(code as i32)
    }
}

fn reopen_staged(target: &Path, created: &FileId, access: u32) -> io::Result<File> {
    let file = OpenOptions::new()
        .access_mode(access)
        .share_mode(FILE_SHARE_READ)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
        .open(target)?;
    if id_for_handle(file.as_raw_handle())? != *created {
        return Err(io::Error::other(
            "임시 파일의 식별자가 바뀌었거나 확인할 수 없습니다.",
        ));
    }
    Ok(file)
}

#[derive(Debug)]
pub enum RenameError {
    Failed(io::Error),
    Unconfirmed(io::Error),
}

impl From<io::Error> for RenameError {
    fn from(error: io::Error) -> Self {
        Self::Failed(error)
    }
}

pub fn publish_new(temp: &File, target: &Path) -> Result<(), RenameError> {
    let leaf = target
        .file_name()
        .ok_or_else(|| io::Error::from(io::ErrorKind::InvalidInput))?;
    if leaf
        .as_encoded_bytes()
        .iter()
        .any(|b| matches!(b, 0 | b':' | b'/' | b'\\'))
    {
        return Err(io::Error::from(io::ErrorKind::InvalidInput).into());
    }
    // NtSetInformationFile accepts a bare leaf within the same directory.
    // A zeroed header leaves RootDirectory null and ReplaceIfExists false.
    let name: Vec<u16> = leaf.encode_wide().collect();
    let bytes = size_of::<FILE_RENAME_INFORMATION>() + size_of_val(name.as_slice());
    let mut storage = vec![0u64; bytes.div_ceil(size_of::<u64>())];
    let ptr = storage.as_mut_ptr().cast::<FILE_RENAME_INFORMATION>();
    let mut result = Box::<IO_STATUS_BLOCK>::default();
    // The aligned allocation holds both header and UTF-16 suffix. No other
    // I/O is issued on this file between CopyFile2 returning and publication.
    let status = unsafe {
        (*ptr).FileNameLength = size_of_val(name.as_slice()) as u32;
        ptr.byte_add(offset_of!(FILE_RENAME_INFORMATION, FileName))
            .cast::<u16>()
            .copy_from_nonoverlapping(name.as_ptr(), name.len());
        let status = NtSetInformationFile(
            temp.as_raw_handle(),
            &mut *result,
            ptr.cast(),
            bytes as u32,
            FileRenameInformation,
        );
        if status == STATUS_PENDING {
            if WaitForSingleObject(temp.as_raw_handle(), INFINITE) != WAIT_OBJECT_0 {
                // The kernel may still own both buffers if the wait itself failed.
                let error = io::Error::last_os_error();
                std::mem::forget((storage, result));
                return Err(RenameError::Unconfirmed(error));
            }
            result.Anonymous.Status
        } else {
            status
        }
    };
    if status >= 0 {
        return Ok(());
    }
    let error = io::Error::from_raw_os_error(unsafe { RtlNtStatusToDosError(status) } as i32);
    if matches!(
        error.kind(),
        io::ErrorKind::Unsupported | io::ErrorKind::InvalidInput
    ) {
        return publish_absolute(temp, target).map_err(Into::into);
    }
    Err(error.into())
}

pub fn publish_absolute(temp: &File, target: &Path) -> io::Result<()> {
    let name = wide(target);
    let name_bytes = (name.len() - 1) * size_of::<u16>();
    let bytes = size_of::<FILE_RENAME_INFO>() + name_bytes;
    // The Win32 variable-length struct must be aligned. A zero header means
    // ReplaceIfExists = FALSE, including when a conflict appeared during copy.
    let mut storage = vec![0u64; bytes.div_ceil(size_of::<u64>())];
    let ptr = storage.as_mut_ptr().cast::<FILE_RENAME_INFO>();
    // The allocation covers the header, full UTF-16 name, NUL and trailing padding.
    unsafe {
        (*ptr).FileNameLength = name_bytes as u32;
        let tail = ptr
            .byte_add(offset_of!(FILE_RENAME_INFO, FileName))
            .cast::<u16>();
        tail.copy_from_nonoverlapping(name.as_ptr(), name.len());
        if SetFileInformationByHandle(
            temp.as_raw_handle(),
            FileRenameInfo,
            ptr.cast(),
            bytes as u32,
        ) == 0
        {
            return Err(io::Error::last_os_error());
        }
    }
    Ok(())
}

pub fn discard(temp: &File) -> io::Result<()> {
    // CopyFile2 preserves the read-only bit. Ignore it only on the verified
    // staging handle, without changing any attributes on the source.
    let info = FILE_DISPOSITION_INFO_EX {
        Flags: FILE_DISPOSITION_FLAG_DELETE | FILE_DISPOSITION_FLAG_IGNORE_READONLY_ATTRIBUTE,
    };
    if unsafe {
        SetFileInformationByHandle(
            temp.as_raw_handle(),
            FileDispositionInfoEx,
            std::ptr::from_ref(&info).cast(),
            size_of_val(&info) as u32,
        )
    } != 0
    {
        return Ok(());
    }
    let readonly = clear_readonly(temp)?;
    let info = FILE_DISPOSITION_INFO { DeleteFile: true };
    if unsafe {
        SetFileInformationByHandle(
            temp.as_raw_handle(),
            FileDispositionInfo,
            std::ptr::from_ref(&info).cast(),
            size_of_val(&info) as u32,
        )
    } == 0
    {
        let error = io::Error::last_os_error();
        if let Some(readonly) = readonly {
            readonly.restore()?;
        }
        return Err(error);
    }
    Ok(())
}

pub(crate) struct Readonly(File, u32);

impl Readonly {
    pub(crate) fn restore(self) -> io::Result<()> {
        set_attributes(&self.0, self.1)
    }
}

pub(crate) fn clear_readonly(file: &File) -> io::Result<Option<Readonly>> {
    let attributes = information(file.as_raw_handle())?.dwFileAttributes;
    if attributes & FILE_ATTRIBUTE_READONLY == 0 {
        return Ok(None);
    }
    let mut name = vec![0u16; 32768];
    let length = unsafe {
        GetFinalPathNameByHandleW(
            file.as_raw_handle(),
            name.as_mut_ptr(),
            name.len() as u32,
            FILE_NAME_NORMALIZED,
        )
    } as usize;
    if length == 0 || length >= name.len() {
        return Err(io::Error::last_os_error());
    }
    let editor = OpenOptions::new()
        .access_mode(FILE_READ_ATTRIBUTES | FILE_WRITE_ATTRIBUTES)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
        .open(OsString::from_wide(&name[..length]))?;
    if handle_id(&editor)? != handle_id(file)? {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "파일이 교체되었습니다.",
        ));
    }
    set_attributes(&editor, attributes & !FILE_ATTRIBUTE_READONLY)?;
    Ok(Some(Readonly(editor, attributes)))
}

fn set_attributes(file: &File, attributes: u32) -> io::Result<()> {
    let info = FILE_BASIC_INFO {
        FileAttributes: if attributes == 0 {
            FILE_ATTRIBUTE_NORMAL
        } else {
            attributes
        },
        ..Default::default()
    };
    if unsafe {
        SetFileInformationByHandle(
            file.as_raw_handle(),
            FileBasicInfo,
            std::ptr::from_ref(&info).cast(),
            size_of_val(&info) as u32,
        )
    } == 0
    {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

#[cfg(test)]
mod fault_tests;

#[cfg(test)]
mod retained_tests;

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        fs,
        hash::{BuildHasher, RandomState},
    };

    #[test]
    fn refuses_a_replacement_at_the_same_staging_path() {
        let nonce = RandomState::new().hash_one(std::process::id());
        let dir = std::env::temp_dir().join(format!("blink-id-{nonce:016x}"));
        fs::create_dir(&dir).unwrap();
        let temp = dir.join("copy.part");
        let moved = dir.join("moved");
        fs::write(&temp, b"ours").unwrap();
        let id = file_id(&temp).unwrap();
        fs::rename(&temp, &moved).unwrap();
        fs::write(&temp, b"someone else").unwrap();
        assert!(reopen_staged(&temp, &id, CLEANUP_ACCESS).is_err());
        assert_eq!(fs::read(&temp).unwrap(), b"someone else");
        assert_eq!(fs::read(&moved).unwrap(), b"ours");
        fs::remove_dir_all(dir).unwrap();
    }
}
