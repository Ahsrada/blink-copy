use std::{
    ffi::OsString,
    io::{self, Error, ErrorKind},
    mem::offset_of,
    os::windows::ffi::OsStringExt,
    path::{Component, PathBuf, Prefix},
    ptr, slice,
};
use windows_sys::Win32::{
    System::{
        DataExchange::{
            CloseClipboard, GetClipboardData, IsClipboardFormatAvailable, OpenClipboard,
            RegisterClipboardFormatW,
        },
        Memory::{GlobalLock, GlobalSize, GlobalUnlock},
        Ole::{CF_HDROP, DROPEFFECT_COPY, DROPEFFECT_LINK, DROPEFFECT_MOVE},
    },
    UI::Shell::{CFSTR_PREFERREDDROPEFFECT, DROPFILES},
};

pub(crate) fn copy_sources() -> io::Result<Vec<PathBuf>> {
    // Read both formats under the same clipboard lock. Never acknowledge a move.
    let effect = unsafe { RegisterClipboardFormatW(CFSTR_PREFERREDDROPEFFECT) };
    if effect == 0 || unsafe { OpenClipboard(ptr::null_mut()) } == 0 {
        return Err(Error::last_os_error());
    }
    let clipboard = Clipboard;
    let files = u32::from(CF_HDROP);
    if unsafe { IsClipboardFormatAvailable(files) } == 0 {
        return Err(Error::new(
            ErrorKind::Unsupported,
            "클립보드에 파일 경로가 없습니다. 가상 항목은 탐색기에서 붙여넣으세요.",
        ));
    }
    if unsafe { IsClipboardFormatAvailable(effect) } == 0 {
        return Err(Error::new(
            ErrorKind::Unsupported,
            "복사와 잘라내기를 구분할 수 없습니다. 탐색기에서 Ctrl+C로 다시 복사하세요.",
        ));
    }
    require_copy(&clipboard.read(effect)?)?;
    let data = clipboard.read(files)?;
    drop(clipboard);
    parse_paths(&data)
}

struct Clipboard;

impl Drop for Clipboard {
    fn drop(&mut self) {
        unsafe { CloseClipboard() };
    }
}

impl Clipboard {
    fn read(&self, format: u32) -> io::Result<Vec<u8>> {
        // Both requested formats use clipboard-owned HGLOBAL blocks.
        let handle = unsafe { GetClipboardData(format) };
        if handle.is_null() {
            return Err(Error::last_os_error());
        }
        let len = unsafe { GlobalSize(handle) };
        // Bound the allocation before copying an untrusted clipboard payload.
        if len == 0 {
            return Err(invalid());
        }
        if len > 16 * 1024 * 1024 {
            return Err(Error::new(
                ErrorKind::Unsupported,
                "클립보드 파일 정보가 16 MiB를 넘습니다. 항목을 나눠서 복사하세요.",
            ));
        }
        let data = unsafe { GlobalLock(handle) };
        if data.is_null() {
            return Err(Error::last_os_error());
        }
        // The lock keeps the block valid until the owned copy is complete.
        let bytes = unsafe { slice::from_raw_parts(data.cast::<u8>(), len) }.to_vec();
        unsafe { GlobalUnlock(handle) };
        Ok(bytes)
    }
}

fn invalid() -> Error {
    Error::new(
        ErrorKind::InvalidData,
        "클립보드의 파일 정보가 올바르지 않습니다.",
    )
}

fn dword(bytes: &[u8], offset: usize) -> io::Result<u32> {
    let bytes = bytes
        .get(offset..)
        .and_then(|b| b.first_chunk())
        .ok_or_else(invalid)?;
    Ok(u32::from_le_bytes(*bytes))
}

fn require_copy(data: &[u8]) -> io::Result<()> {
    let effect = dword(data, 0)?;
    if effect & DROPEFFECT_MOVE != 0 {
        return Err(Error::new(
            ErrorKind::Unsupported,
            "잘라낸 파일은 탐색기에서 이동하세요. 원본을 유지하려면 Ctrl+C로 복사하세요.",
        ));
    }
    // Explorer may offer creating a link alongside copying.
    if effect & !DROPEFFECT_LINK != DROPEFFECT_COPY {
        return Err(Error::new(
            ErrorKind::Unsupported,
            "파일 복사 요청만 지원합니다.",
        ));
    }
    Ok(())
}

fn parse_paths(data: &[u8]) -> io::Result<Vec<PathBuf>> {
    let start = dword(data, offset_of!(DROPFILES, pFiles))? as usize;
    if start < size_of::<DROPFILES>() || !start.is_multiple_of(2) {
        return Err(invalid());
    }
    if dword(data, offset_of!(DROPFILES, fWide))? == 0 {
        return Err(Error::new(
            ErrorKind::Unsupported,
            "유니코드 파일 목록만 지원합니다.",
        ));
    }

    let mut paths = Vec::new();
    let mut name = Vec::new();
    for bytes in data.get(start..).ok_or_else(invalid)?.as_chunks::<2>().0 {
        let unit = u16::from_le_bytes(*bytes);
        if unit != 0 {
            if name.len() == 32_767 {
                return Err(invalid());
            }
            name.push(unit);
        } else if name.is_empty() {
            // A second NUL ends the list. GlobalSize can include allocator padding.
            return if paths.is_empty() {
                Err(invalid())
            } else {
                Ok(paths)
            };
        } else {
            let path = PathBuf::from(OsString::from_wide(&name));
            let Some(Component::Prefix(prefix)) = path.components().next() else {
                return Err(invalid());
            };
            if !path.is_absolute()
                || !matches!(
                    prefix.kind(),
                    Prefix::Disk(_)
                        | Prefix::VerbatimDisk(_)
                        | Prefix::UNC(..)
                        | Prefix::VerbatimUNC(..)
                )
            {
                return Err(invalid());
            }
            paths.push(path);
            name.clear();
        }
    }
    Err(invalid())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn drop_files(names: &str) -> Vec<u8> {
        let mut data = vec![0; size_of::<DROPFILES>()];
        data[..4].copy_from_slice(&(size_of::<DROPFILES>() as u32).to_le_bytes());
        data[offset_of!(DROPFILES, fWide)] = 1;
        data.extend(names.encode_utf16().flat_map(u16::to_le_bytes));
        data
    }

    #[test]
    fn accepts_only_copy_without_move() {
        for effect in [DROPEFFECT_COPY, DROPEFFECT_COPY | DROPEFFECT_LINK] {
            require_copy(&effect.to_le_bytes()).unwrap();
        }
        for effect in [
            0,
            DROPEFFECT_MOVE,
            DROPEFFECT_COPY | DROPEFFECT_MOVE,
            DROPEFFECT_LINK,
            9,
        ] {
            assert_eq!(
                require_copy(&effect.to_le_bytes()).unwrap_err().kind(),
                ErrorKind::Unsupported
            );
        }
        assert_eq!(
            require_copy(&[1, 0, 0]).unwrap_err().kind(),
            ErrorKind::InvalidData
        );
    }

    #[test]
    fn preserves_unicode_and_ignores_allocator_padding() {
        let mut data = drop_files("C:\\한글🦀.txt\0\\\\nas\\share\\folder\0\0");
        data.extend([0xff, 0xff, 0xff]);
        assert_eq!(
            parse_paths(&data).unwrap(),
            [
                PathBuf::from(r"C:\한글🦀.txt"),
                PathBuf::from(r"\\nas\share\folder")
            ]
        );
    }

    #[test]
    fn honors_the_byte_offset_and_preserves_long_paths() {
        let path = format!(r"\\?\C:\{}file.txt", "folder\\".repeat(50));
        let mut data = drop_files(&format!("{path}\0\0"));
        let header_size = size_of::<DROPFILES>();
        data.splice(header_size..header_size, [0; 4]);
        data[..4].copy_from_slice(&((header_size + 4) as u32).to_le_bytes());
        assert_eq!(parse_paths(&data).unwrap(), [PathBuf::from(path)]);
        let oversized = format!("C:\\{}\0\0", "a".repeat(32_767));
        assert!(parse_paths(&drop_files(&oversized)).is_err());
    }

    #[test]
    fn rejects_truncated_and_malformed_lists_in_full() {
        let mut data = drop_files("C:\\first\0D:\\second\0\0");
        for len in 0..data.len() {
            assert!(parse_paths(&data[..len]).is_err());
        }
        data[offset_of!(DROPFILES, fWide)] = 0;
        assert_eq!(
            parse_paths(&data).unwrap_err().kind(),
            ErrorKind::Unsupported
        );
        data[offset_of!(DROPFILES, fWide)] = 1;
        for offset in [0, 19, 21, u32::MAX] {
            data[..4].copy_from_slice(&offset.to_le_bytes());
            assert!(parse_paths(&data).is_err());
        }
        for names in [
            "\0\0",
            "C:\\first\0relative\0\0",
            "C:relative\0\0",
            "\\\\.\\pipe\\name\0\0",
        ] {
            assert!(parse_paths(&drop_files(names)).is_err());
        }
    }
}
