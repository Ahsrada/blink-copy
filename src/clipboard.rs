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

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum ClipboardAction {
    Copy,
    Move,
}

pub(crate) fn copy_sources() -> io::Result<Vec<PathBuf>> {
    let (action, paths) = selection()?;
    require_copy(action)?;
    Ok(paths)
}

pub(crate) fn selection() -> io::Result<(ClipboardAction, Vec<PathBuf>)> {
    // Read both formats under the same clipboard lock. Never acknowledge a move.
    let effect = unsafe { RegisterClipboardFormatW(CFSTR_PREFERREDDROPEFFECT) };
    if effect == 0 || unsafe { OpenClipboard(ptr::null_mut()) } == 0 {
        return Err(Error::last_os_error());
    }
    let clipboard = Clipboard;
    let files = u32::from(CF_HDROP);
    require_formats(
        unsafe { IsClipboardFormatAvailable(files) } != 0,
        unsafe { IsClipboardFormatAvailable(effect) } != 0,
    )?;
    let action = parse_action(&clipboard.read(effect)?)?;
    let data = clipboard.read(files)?;
    drop(clipboard);
    Ok((action, parse_paths(&data)?))
}

fn require_formats(has_files: bool, has_effect: bool) -> io::Result<()> {
    if !has_files {
        return Err(Error::new(
            ErrorKind::Unsupported,
            "클립보드에 파일 경로가 없습니다. 가상 항목은 탐색기에서 붙여넣으세요.",
        ));
    }
    if !has_effect {
        return Err(Error::new(
            ErrorKind::Unsupported,
            "복사와 잘라내기를 구분할 수 없습니다. 탐색기에서 항목을 다시 선택하세요.",
        ));
    }
    Ok(())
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

fn parse_action(data: &[u8]) -> io::Result<ClipboardAction> {
    // Explorer can offer links alongside copies. Never infer a move from
    // a combined effect or accept flags that we do not understand.
    const COPY_OR_LINK: u32 = DROPEFFECT_COPY | DROPEFFECT_LINK;
    match dword(data, 0)? {
        DROPEFFECT_COPY | COPY_OR_LINK => Ok(ClipboardAction::Copy),
        DROPEFFECT_MOVE => Ok(ClipboardAction::Move),
        _ => Err(Error::new(
            ErrorKind::Unsupported,
            "클립보드의 복사 또는 이동 요청이 명확하지 않습니다.",
        )),
    }
}

fn require_copy(action: ClipboardAction) -> io::Result<()> {
    if action == ClipboardAction::Move {
        return Err(Error::new(
            ErrorKind::Unsupported,
            "copy-here는 잘라낸 파일을 이동하지 않습니다. 복사하려면 Ctrl+C로 다시 선택하세요.",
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
    fn rejects_virtual_items_and_missing_preferred_effect() {
        for (files, effect) in [(false, false), (false, true), (true, false)] {
            assert_eq!(
                require_formats(files, effect).unwrap_err().kind(),
                ErrorKind::Unsupported
            );
        }
        require_formats(true, true).unwrap();
    }

    #[test]
    fn explicit_paste_distinguishes_cut_but_copy_here_rejects_it() {
        for effect in [DROPEFFECT_COPY, DROPEFFECT_COPY | DROPEFFECT_LINK] {
            let action = parse_action(&effect.to_le_bytes()).unwrap();
            assert_eq!(action, ClipboardAction::Copy);
            require_copy(action).unwrap();
        }
        let cut = parse_action(&DROPEFFECT_MOVE.to_le_bytes()).unwrap();
        assert_eq!(cut, ClipboardAction::Move);
        assert_eq!(
            require_copy(cut).unwrap_err().kind(),
            ErrorKind::Unsupported
        );
    }

    #[test]
    fn rejects_ambiguous_unknown_and_truncated_effects() {
        for effect in [
            0,
            DROPEFFECT_COPY | DROPEFFECT_MOVE,
            DROPEFFECT_MOVE | DROPEFFECT_LINK,
            DROPEFFECT_COPY | DROPEFFECT_MOVE | DROPEFFECT_LINK,
            DROPEFFECT_LINK,
            DROPEFFECT_COPY | 8,
            DROPEFFECT_MOVE | 8,
            u32::MAX,
        ] {
            assert_eq!(
                parse_action(&effect.to_le_bytes()).unwrap_err().kind(),
                ErrorKind::Unsupported
            );
        }
        for len in 0..4 {
            assert_eq!(
                parse_action(&DROPEFFECT_MOVE.to_le_bytes()[..len])
                    .unwrap_err()
                    .kind(),
                ErrorKind::InvalidData
            );
        }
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
            "C:\\first\0shell:Downloads\0\0",
            "::{00000000-0000-0000-0000-000000000000}\0\0",
            "C:relative\0\0",
            "\\\\.\\pipe\\name\0\0",
        ] {
            assert!(parse_paths(&drop_files(names)).is_err());
        }
    }
}
