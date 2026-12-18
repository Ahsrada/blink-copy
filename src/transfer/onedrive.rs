//! OneDrive is a source-only exception. Never follow a link or call the
//! provider for file data while planning, queueing or resolving a conflict.
use super::*;
use cloud::State;
use std::{
    ffi::c_void,
    mem::transmute,
    os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle},
    ptr::{null, null_mut},
};
use windows_sys::Win32::{
    Foundation::{HANDLE, S_OK, WAIT_TIMEOUT},
    Storage::{
        CloudFilters::{
            CF_HYDRATE_FLAG_NONE, CF_PLACEHOLDER_INFO_STANDARD,
            CF_PLACEHOLDER_MAX_FILE_IDENTITY_LENGTH, CF_PLACEHOLDER_STANDARD_INFO,
        },
        FileSystem::FILE_FLAG_OVERLAPPED,
    },
    System::{
        IO::{CancelIoEx, GetOverlappedResult, OVERLAPPED},
        Threading::{CreateEventW, WaitForSingleObject},
    },
};

const NO_FOLLOW: u32 = FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT;
const SHARED: u32 = FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE;

pub(super) fn move_error(path: &Path) -> Error {
    issue(
        ErrorKind::Unsupported,
        path,
        "OneDrive 파일 이동은 탐색기를 사용하세요.",
    )
}

pub(super) fn checked_source(path: &Path, operation: Operation) -> io::Result<PathBuf> {
    let synced = cloud::in_onedrive(path);
    if synced && operation == Operation::Move {
        return Err(move_error(path));
    }
    let full = if synced {
        copy::checked_path(path, supported)?
    } else {
        copy::checked_root(path)?
    };
    if cloud::in_onedrive(&full) != synced {
        return Err(issue(
            ErrorKind::InvalidInput,
            path,
            "OneDrive 원본 경로를 확인할 수 없습니다.",
        ));
    }
    Ok(full)
}

pub(super) fn supported(path: &Path, metadata: &Metadata) -> io::Result<()> {
    if cloud::in_onedrive(path) {
        inspect(path).map(|_| ())
    } else {
        copy::supported(path, metadata)
    }
}

fn attributes(path: &Path, sharing: u32) -> io::Result<(File, Metadata, FileId)> {
    let file = File::options()
        .access_mode(FILE_READ_ATTRIBUTES)
        .share_mode(sharing)
        .custom_flags(NO_FOLLOW)
        .open(path)?;
    let (id, _) = win32::source_info(path, &file)?;
    let m = file.metadata()?;
    if !m.is_file() && !m.is_dir() {
        return Err(issue(
            ErrorKind::Unsupported,
            path,
            "지원하지 않는 원본입니다.",
        ));
    }
    Ok((file, m, id))
}

pub(super) fn inspect(path: &Path) -> io::Result<(FileId, Metadata)> {
    if !cloud::in_onedrive(path) {
        return super::inspect(path);
    }
    let (_, meta, id) = attributes(path, SHARED)?;
    Ok((id, meta))
}

pub(super) fn parent_id(path: &Path) -> io::Result<FileId> {
    if cloud::in_onedrive(path) {
        Ok(inspect(path)?.0)
    } else {
        win32::file_id(path)
    }
}

pub(super) fn pin_for_prompt(path: &Path, sharing: u32) -> io::Result<(File, Metadata, FileId)> {
    if cloud::in_onedrive(path) {
        return attributes(path, sharing);
    }
    let (file, m) = copy::pin(path, sharing)?;
    let id = win32::handle_id(&file)?;
    Ok((file, m, id))
}

pub(super) fn pin_directory(path: &Path) -> io::Result<File> {
    if !cloud::in_onedrive(path) {
        return copy::pin_destination(path);
    }
    // Attribute-only handles need not participate in Windows share checks.
    // Request list access on the directory to deny renames during traversal.
    let file = File::options()
        .access_mode(windows_sys::Win32::Storage::FileSystem::FILE_LIST_DIRECTORY)
        .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
        .custom_flags(NO_FOLLOW)
        .open(path)?;
    cloud::classify(path, &file)?;
    if !file.metadata()?.is_dir() {
        return Err(ErrorKind::NotADirectory.into());
    }
    Ok(file)
}

pub(super) fn prepare(
    path: &Path,
    expected: &Selected,
    state: &Progress,
) -> io::Result<(File, Metadata)> {
    let sharing = FILE_SHARE_READ
        | if expected.directory {
            FILE_SHARE_WRITE
        } else {
            0
        };
    let guard = File::options()
        .access_mode(FILE_READ_ATTRIBUTES)
        .share_mode(sharing)
        .custom_flags(NO_FOLLOW | FILE_FLAG_OVERLAPPED)
        .open(path)?;
    let (id, before) = win32::source_info(path, &guard)?;
    if *expected != Selected::new(id, &guard.metadata()?) {
        return Err(issue(
            ErrorKind::InvalidData,
            path,
            "다운로드 전 원본이 변경되었습니다.",
        ));
    }
    if before == State::Online && !expected.directory {
        hydrate(&guard, path, expected.len, state)?;
    }
    state.check()?;
    // Hold a read handle through CopyFile2, stream verification and publication.
    // A provider may have replaced the placeholder while fulfilling the request.
    let pin = File::options()
        .read(true)
        .share_mode(sharing)
        .custom_flags(NO_FOLLOW)
        .open(path)?;
    let (id, after) = win32::source_info(path, &pin)?;
    let meta = pin.metadata()?;
    if *expected != Selected::new(id, &meta)
        || (!expected.directory && after == State::Online)
        || (before != State::Local && after == State::Local)
    {
        return Err(issue(
            ErrorKind::InvalidData,
            path,
            "OneDrive 원본이 바뀌었거나 다운로드가 완료되지 않았습니다.",
        ));
    }
    Ok((pin, meta))
}

type Hydrate = unsafe extern "system" fn(HANDLE, i64, i64, i32, *mut OVERLAPPED) -> i32;
type GetInfo = unsafe extern "system" fn(HANDLE, i32, *mut c_void, u32, *mut u32) -> i32;

fn on_disk(handle: HANDLE, get: GetInfo) -> u64 {
    #[repr(C)]
    struct Buffer {
        info: CF_PLACEHOLDER_STANDARD_INFO,
        tail: [u64; CF_PLACEHOLDER_MAX_FILE_IDENTITY_LENGTH as usize / 8],
    }
    let mut data = Buffer {
        info: Default::default(),
        tail: [0; _],
    };
    // SAFETY: buffer is aligned and covers the variable-length identity as well.
    let hr = unsafe {
        get(
            handle,
            CF_PLACEHOLDER_INFO_STANDARD,
            (&raw mut data).cast(),
            size_of::<Buffer>() as u32,
            null_mut(),
        )
    };
    if hr == S_OK {
        data.info.OnDiskDataSize.max(0) as u64
    } else {
        0
    }
}

fn hydrate(file: &File, path: &Path, total: u64, state: &Progress) -> io::Result<()> {
    const IO_PENDING: i32 = 0x800703E5u32 as i32; // HRESULT_FROM_WIN32(ERROR_IO_PENDING)
    // SAFETY: exact Windows SDK signatures. cloud::api keeps cldapi loaded.
    let request: Hydrate =
        unsafe { transmute(cloud::api(b"CfHydratePlaceholder\0").ok_or(ErrorKind::Unsupported)?) };
    let get: GetInfo =
        unsafe { transmute(cloud::api(b"CfGetPlaceholderInfo\0").ok_or(ErrorKind::Unsupported)?) };
    let handle = file.as_raw_handle();
    // Poll through a different handle so synchronous metadata queries cannot
    // signal the event used to drain a pending hydration.
    let (probe, _, _) = attributes(path, SHARED)?;
    ranges(
        path,
        total,
        state,
        on_disk(probe.as_raw_handle(), get),
        |offset, len, update| {
            let event = unsafe { CreateEventW(null(), 1, 0, null()) };
            if event.is_null() {
                return Err(Error::last_os_error());
            }
            // SAFETY: this scope owns the event and drains every asynchronous
            // operation before dropping either the event or the OVERLAPPED.
            let _event = unsafe { OwnedHandle::from_raw_handle(event) };
            let mut io = OVERLAPPED {
                hEvent: event,
                ..Default::default()
            };
            let hr = unsafe {
                request(
                    handle,
                    offset as i64,
                    if len == 0 { -1 } else { len as i64 },
                    CF_HYDRATE_FLAG_NONE,
                    &raw mut io,
                )
            };
            if hr == IO_PENDING {
                while unsafe { WaitForSingleObject(event, 100) } == WAIT_TIMEOUT {
                    if state.cancelled.load(Relaxed) {
                        unsafe { CancelIoEx(handle, &raw const io) };
                        break;
                    }
                    update(on_disk(probe.as_raw_handle(), get));
                }
                let mut bytes = 0;
                if unsafe { GetOverlappedResult(handle, &raw const io, &mut bytes, 1) } == 0 {
                    let error = Error::last_os_error();
                    state.check()?;
                    return Err(Error::new(
                        error.kind(),
                        format!("OneDrive 다운로드 실패 · {error}"),
                    ));
                }
            } else if hr != S_OK {
                state.check()?;
                return Err(Error::other(format!("OneDrive 다운로드 실패 (0x{hr:08X})")));
            }
            Ok(())
        },
    )
}

const RANGE: u64 = 8 * 1024 * 1024;

fn ranges(
    path: &Path,
    total: u64,
    state: &Progress,
    mut present: u64,
    mut fetch: impl FnMut(u64, u64, &mut dyn FnMut(u64)) -> io::Result<()>,
) -> io::Result<()> {
    let download = state.begin_download(path, total);
    download.update(present);
    let mut offset = 0;
    loop {
        state.check()?;
        let len = (total - offset).min(RANGE);
        fetch(offset, len, &mut |n| {
            present = present.max(n);
            download.update(present);
        })?;
        state.check()?;
        offset += len;
        present = present.max(offset);
        download.update(present);
        if offset == total {
            return Ok(());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn partial_ranges_are_monotonic_and_do_not_advance_the_copy() -> io::Result<()> {
        let state = Progress::default();
        let path = Path::new("example.bin");
        let total = RANGE * 2 + 37;
        let mut seen = Vec::new();
        ranges(path, total, &state, 65536, |offset, len, update| {
            seen.push((offset, len));
            let snapshot = || state.download().unwrap().1;
            assert_eq!(snapshot(), offset.max(65536));
            update(offset + len / 2);
            update(0);
            assert_eq!(snapshot(), offset + len / 2);
            assert_eq!(state.byte_counts(), (0, 0));
            Ok(())
        })?;
        assert_eq!(seen, [(0, RANGE), (RANGE, RANGE), (RANGE * 2, 37)]);
        assert!(state.download().is_none());
        assert_eq!(state.byte_counts(), (0, 0));
        Ok(())
    }

    #[test]
    fn failed_or_cancelled_download_exits_before_the_next_range() {
        for cancel in [true, false] {
            let state = Progress::default();
            let result = ranges(
                Path::new("file"),
                RANGE + 1,
                &state,
                0,
                |offset, _, update| {
                    assert_eq!(offset, 0);
                    update(123);
                    if cancel {
                        state.cancel();
                        Ok(())
                    } else {
                        Err(ErrorKind::NotConnected.into())
                    }
                },
            );
            assert_eq!(
                result.unwrap_err().kind(),
                if cancel {
                    ErrorKind::Interrupted
                } else {
                    ErrorKind::NotConnected
                }
            );
            assert!(state.download().is_none());
            assert_eq!(state.byte_counts(), (0, 0));
            assert_eq!(state.files.load(Relaxed), 0);
        }
    }
}
