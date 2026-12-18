use super::*;
use std::os::windows::ffi::OsStringExt;
use windows_sys::Win32::{
    System::Com::{COINIT_APARTMENTTHREADED, CoInitializeEx, CoTaskMemFree, CoUninitialize},
    UI::{
        Controls::Dialogs::*,
        Shell::{
            BIF_EDITBOX, BIF_NEWDIALOGSTYLE, BIF_RETURNONLYFSDIRS, BROWSEINFOW, DragFinish,
            DragQueryFileW, GPFIDL_DEFAULT, HDROP, SHBrowseForFolderW, SHGetPathFromIDListEx,
        },
    },
};

const MAX_PATH_UNITS: usize = 32_767;
pub(super) const MAX_INPUT: usize = 8 * 1024 * 1024;

fn invalid_path() -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidInput,
        "파일 또는 폴더의 전체 경로를 확인하세요. 원본은 한 줄에 하나씩 입력하세요.",
    )
}

pub(super) fn path(units: &[u16]) -> io::Result<PathBuf> {
    // Preserve UTF-16 exactly, including unusual names and significant spaces.
    let units = match units {
        [34, inside @ .., 34] => inside,
        other => other,
    };
    let path = PathBuf::from(OsString::from_wide(units));
    if units.len() > MAX_PATH_UNITS
        || units.iter().any(|c| matches!(c, 0 | 10 | 13 | 34))
        || !path.is_absolute()
    {
        return Err(invalid_path());
    }
    Ok(path)
}

pub(super) fn sources(input: &[u16]) -> io::Result<Vec<PathBuf>> {
    let names = input
        .split(|&c| c == 10)
        .map(|line| line.strip_suffix(&[13]).unwrap_or(line))
        .filter(|line| !line.is_empty())
        .map(path)
        .collect::<io::Result<Vec<_>>>()?;
    if names.is_empty() {
        return Err(invalid_path());
    }
    Ok(names)
}

pub(super) fn encode_paths(paths: &[PathBuf]) -> io::Result<Vec<u16>> {
    let mut result = Vec::new();
    for p in paths {
        if !result.is_empty() {
            result.extend([13, 10]);
        }
        let start = result.len();
        result.extend(p.as_os_str().encode_wide());
        if result.len() > MAX_INPUT {
            return Err(io::Error::other("선택 항목이 많습니다. 나눠서 추가하세요."));
        }
        // A line break in a drag payload must never split it into more paths.
        if path(&result[start..])?.as_os_str() != p.as_os_str() {
            return Err(invalid_path());
        }
    }
    if result.is_empty() {
        return Err(invalid_path());
    }
    Ok(result)
}

struct Apartment;
impl Drop for Apartment {
    fn drop(&mut self) {
        // Balance both S_OK and S_FALSE on the calling thread.
        unsafe { CoUninitialize() };
    }
}

pub(crate) fn pick_folder(owner: HWND) -> io::Result<Option<PathBuf>> {
    if owner.is_null() {
        // Explorer's pick-copy and pick-move can open this before the main window.
        native::set_dpi_awareness();
    }
    let hr = unsafe { CoInitializeEx(null(), COINIT_APARTMENTTHREADED as u32) };
    if hr < 0 {
        return Err(io::Error::other(format!(
            "폴더 선택 창 초기화 실패  {hr:#x}"
        )));
    }
    let _com = Apartment;
    let mut buffer = vec![0u16; MAX_PATH_UNITS + 1];
    let mut display = [0u16; 260];
    let info = BROWSEINFOW {
        hwndOwner: owner,
        pszDisplayName: display.as_mut_ptr(),
        lpszTitle: w!("파일 시스템의 폴더를 선택하세요."),
        ulFlags: BIF_RETURNONLYFSDIRS | BIF_NEWDIALOGSTYLE | BIF_EDITBOX,
        ..Default::default()
    };
    let item = unsafe { SHBrowseForFolderW(&info) };
    if item.is_null() {
        return Ok(None);
    }
    // The shell allocates a PIDL. Release it even if conversion fails.
    let ok = unsafe {
        let ok = SHGetPathFromIDListEx(
            item,
            buffer.as_mut_ptr(),
            buffer.len() as u32,
            GPFIDL_DEFAULT,
        );
        CoTaskMemFree(item.cast());
        ok
    };
    if ok == 0 {
        return Err(invalid_path());
    }
    let end = buffer
        .iter()
        .position(|&n| n == 0)
        .ok_or_else(invalid_path)?;
    path(&buffer[..end]).map(Some)
}

fn selected_paths(buffer: &[u16]) -> io::Result<Vec<PathBuf>> {
    let mut names = buffer
        .split(|&n| n == 0)
        .take_while(|name| !name.is_empty());
    let first = path(names.next().ok_or_else(invalid_path)?)?;
    let mut paths = Vec::new();
    for name in names {
        let name = OsString::from_wide(name);
        let leaf = Path::new(&name);
        if leaf.file_name() != Some(name.as_os_str()) {
            return Err(invalid_path());
        }
        paths.push(first.join(leaf));
    }
    if paths.is_empty() {
        paths.push(first);
    }
    Ok(paths)
}

pub(super) fn files(owner: HWND, save: bool) -> io::Result<Vec<PathBuf>> {
    let mut buffer = vec![0u16; if save { MAX_PATH_UNITS + 1 } else { 512 * 1024 }];
    let mut info = OPENFILENAMEW {
        lStructSize: size_of::<OPENFILENAMEW>() as u32,
        hwndOwner: owner,
        lpstrFile: buffer.as_mut_ptr(),
        nMaxFile: buffer.len() as u32,
        Flags: OFN_EXPLORER
            | OFN_NOCHANGEDIR
            | OFN_PATHMUSTEXIST
            | OFN_HIDEREADONLY
            | OFN_DONTADDTORECENT
            | OFN_NODEREFERENCELINKS,
        ..Default::default()
    };
    let ok = if save {
        info.lpstrTitle = w!("작업 이력을 새 파일로 저장");
        info.lpstrFilter = w!("작업 이력 (*.tsv)\0*.tsv\0");
        info.lpstrDefExt = w!("tsv");
        info.Flags |= OFN_NOTESTFILECREATE;
        // Queue::save_history creates exclusively. Never offer to overwrite.
        unsafe { GetSaveFileNameW(&mut info) }
    } else {
        info.lpstrTitle = w!("복사하거나 이동할 원본 파일 선택");
        info.lpstrFilter = w!("모든 파일 (*.*)\0*.*\0");
        info.Flags |= OFN_FILEMUSTEXIST | OFN_ALLOWMULTISELECT;
        unsafe { GetOpenFileNameW(&mut info) }
    };
    if ok == 0 {
        let code = unsafe { CommDlgExtendedError() };
        return match code {
            0 => Ok(Vec::new()),
            FNERR_BUFFERTOOSMALL => Err(io::Error::other("선택 항목을 나눠서 추가하세요.")),
            _ => Err(io::Error::other(format!("파일 선택 창 오류  {code:#x}"))),
        };
    }
    if save {
        let end = buffer
            .iter()
            .position(|&n| n == 0)
            .ok_or_else(invalid_path)?;
        return Ok(vec![path(&buffer[..end])?]);
    }
    selected_paths(&buffer)
}

pub(super) fn dropped(handle: HDROP) -> io::Result<Vec<PathBuf>> {
    if handle.is_null() {
        return Err(invalid_path());
    }
    struct DropHandle(HDROP);
    impl Drop for DropHandle {
        fn drop(&mut self) {
            unsafe { DragFinish(self.0) };
        }
    }
    let _owned = DropHandle(handle);
    let count = unsafe { DragQueryFileW(handle, u32::MAX, null_mut(), 0) };
    if count == 0 || count > 100_000 {
        return Err(invalid_path());
    }
    let mut total = 0;
    let mut paths = Vec::new();
    for index in 0..count {
        let len = unsafe { DragQueryFileW(handle, index, null_mut(), 0) } as usize;
        total += len + 2;
        if len == 0 || len > MAX_PATH_UNITS || total > MAX_INPUT {
            return Err(invalid_path());
        }
        let mut buffer = vec![0u16; len + 1];
        let copied =
            unsafe { DragQueryFileW(handle, index, buffer.as_mut_ptr(), buffer.len() as u32) };
        if copied as usize != len || buffer[len] != 0 {
            return Err(invalid_path());
        }
        paths.push(path(&buffer[..len])?);
    }
    Ok(paths)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn windows_drop_handle_delivers_multiple_unicode_paths_without_clipboard_access() {
        use windows_sys::Win32::{
            Foundation::GlobalFree,
            System::Memory::{GMEM_MOVEABLE, GlobalAlloc, GlobalLock, GlobalUnlock},
            UI::Shell::DROPFILES,
        };
        let paths = [r"D:\한글 🙂\a.txt", r"E:\folder name"];
        let mut data = vec![0u8; size_of::<DROPFILES>()];
        data[..4].copy_from_slice(&(size_of::<DROPFILES>() as u32).to_le_bytes());
        data[std::mem::offset_of!(DROPFILES, fWide)] = 1;
        for name in paths {
            data.extend(name.encode_utf16().chain([0]).flat_map(u16::to_le_bytes));
        }
        data.extend([0, 0]);
        // SAFETY: this synthetic HDROP owns an HGLOBAL with a complete
        // DROPFILES header and a double-NUL-terminated UTF-16 file list.
        let handle = unsafe {
            let handle = GlobalAlloc(GMEM_MOVEABLE, data.len());
            assert!(!handle.is_null());
            let ptr = GlobalLock(handle);
            if ptr.is_null() {
                GlobalFree(handle);
                panic!("GlobalLock failed");
            }
            std::ptr::copy_nonoverlapping(data.as_ptr(), ptr.cast(), data.len());
            GlobalUnlock(handle);
            handle
        };
        // dropped takes ownership and calls DragFinish exactly once.
        assert_eq!(dropped(handle).unwrap(), paths.map(PathBuf::from));
    }

    #[test]
    fn paths_round_trip_without_splitting_or_replacing_utf16() {
        let paths = vec![
            PathBuf::from(r"D:\한글 🗂️\a&b"),
            PathBuf::from(OsString::from_wide(&[68, 58, 92, 0xd800])),
            PathBuf::from(r"\\server\share\folder"),
        ];
        assert_eq!(sources(&encode_paths(&paths).unwrap()).unwrap(), paths);
        assert!(encode_paths(&["D:\\a\r\nD:\\b".into()]).is_err());
        for bad in ["", "D:file", "a.txt", "\\file", "D:\\a\nrelative"] {
            assert!(sources(&bad.encode_utf16().collect::<Vec<_>>()).is_err());
        }
    }

    #[test]
    fn dialog_returns_one_full_path_or_a_directory_and_leaves() {
        let parse = |s: &str| selected_paths(&s.encode_utf16().collect::<Vec<_>>());
        assert_eq!(parse("D:\\a\0\0").unwrap(), [PathBuf::from(r"D:\a")]);
        assert_eq!(
            parse("D:\\folder\0a\0b\0\0").unwrap(),
            [PathBuf::from(r"D:\folder\a"), PathBuf::from(r"D:\folder\b")]
        );
        assert!(parse("D:\\folder\0..\\other\0\0").is_err());
    }
}
