//! Bounded Unicode DROPFILES decoding shared by the clipboard and Explorer.
use std::{
    ffi::OsString,
    io::ErrorKind,
    mem::offset_of,
    os::windows::ffi::OsStringExt,
    path::{Component, PathBuf, Prefix},
};
use windows_sys::Win32::UI::Shell::DROPFILES;

pub(super) const MAX_BYTES: usize = 16 * 1024 * 1024;
pub(super) const MAX_PATH_UNITS: usize = 32_767;

pub(super) fn dword(data: &[u8], offset: usize) -> Option<u32> {
    Some(u32::from_le_bytes(*data.get(offset..)?.first_chunk()?))
}

pub(super) fn decode(data: &[u8], limit: usize) -> Result<Vec<PathBuf>, ErrorKind> {
    use ErrorKind::InvalidData;
    let start = dword(data, offset_of!(DROPFILES, pFiles)).ok_or(InvalidData)? as usize;
    if data.len() > MAX_BYTES || start < size_of::<DROPFILES>() || !start.is_multiple_of(2) {
        return Err(InvalidData);
    }
    if dword(data, offset_of!(DROPFILES, fWide)).ok_or(InvalidData)? == 0 {
        return Err(ErrorKind::Unsupported);
    }

    let mut paths = Vec::new();
    let mut name = Vec::new();
    for bytes in data.get(start..).ok_or(InvalidData)?.as_chunks::<2>().0 {
        let unit = u16::from_le_bytes(*bytes);
        if unit != 0 {
            if name.len() == MAX_PATH_UNITS {
                return Err(InvalidData);
            }
            name.push(unit);
        } else if name.is_empty() {
            // A second NUL ends the list. GlobalSize can include allocator padding.
            return if paths.is_empty() {
                Err(InvalidData)
            } else {
                Ok(paths)
            };
        } else {
            if paths.len() == limit {
                return Err(InvalidData);
            }
            let path = PathBuf::from(OsString::from_wide(&name));
            let Some(Component::Prefix(prefix)) = path.components().next() else {
                return Err(InvalidData);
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
                return Err(InvalidData);
            }
            paths.push(path);
            name.clear();
        }
    }
    Err(InvalidData)
}
