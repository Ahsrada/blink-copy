//! Only the inherited anonymous mapping names the files, never the clipboard.
//! The shell sends a UTF-16 list of sources and the destination, each NUL-terminated.
use std::{
    ffi::{OsStr, OsString},
    io,
    os::windows::ffi::OsStringExt,
    path::PathBuf,
};
use windows_sys::Win32::System::{
    Console::{GetStdHandle, STD_INPUT_HANDLE},
    Memory::{FILE_MAP_READ, MapViewOfFile, UnmapViewOfFile},
};

fn invalid() -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidData,
        "탐색기에서 전달한 복사 경로를 확인할 수 없습니다.",
    )
}

pub(crate) fn receive(length: &OsStr) -> io::Result<(Vec<PathBuf>, PathBuf)> {
    let bytes = length
        .to_str()
        .and_then(|s| s.parse::<usize>().ok())
        .filter(|n| (4..=16 * 1024 * 1024).contains(n) && n.is_multiple_of(2))
        .ok_or_else(invalid)?;
    let mut data = vec![0u16; bytes / 2];
    // SAFETY: the inherited handle stays owned by the process. Map exactly the
    // advertised size. Take an owned snapshot before interpreting any lengths.
    unsafe {
        let view = MapViewOfFile(GetStdHandle(STD_INPUT_HANDLE), FILE_MAP_READ, 0, 0, bytes);
        if view.Value.is_null() {
            return Err(invalid());
        }
        std::ptr::copy_nonoverlapping(view.Value.cast::<u16>(), data.as_mut_ptr(), data.len());
        UnmapViewOfFile(view);
    }
    decode(&data)
}

fn decode(data: &[u16]) -> io::Result<(Vec<PathBuf>, PathBuf)> {
    let mut paths = Vec::new();
    for raw in data
        .strip_suffix(&[0])
        .ok_or_else(invalid)?
        .split(|&u| u == 0)
    {
        if !(3..=32767).contains(&raw.len())
            || paths.len() >= 10001
            || !matches!(raw, [65..=90 | 97..=122, 58, 92, ..])
            || raw[2..].contains(&58)
        {
            return Err(invalid());
        }
        let path = PathBuf::from(OsString::from_wide(raw));
        if !path.is_absolute() {
            return Err(invalid());
        }
        paths.push(path);
    }
    let destination = paths.pop().ok_or_else(invalid)?;
    if paths.is_empty() {
        return Err(invalid());
    }
    Ok((paths, destination))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn accepts_only_complete_copy_lists() {
        let parse = |s: &str| decode(&s.encode_utf16().collect::<Vec<_>>());
        let (src, dst) = parse("D:\\파일 a\0E:\\b\0D:\\대상\0").unwrap();
        assert_eq!(src.len(), 2);
        assert_eq!(dst, PathBuf::from("D:\\대상"));
        for s in [
            "",
            "D:\\a\0",
            "--move\0D:\\b\0",
            "D:\\a\0\0D:\\b\0",
            "D:\\a\0D:\\b",
            "D:\\a:x\0D:\\b\0",
        ] {
            assert!(parse(s).is_err());
        }
    }
    #[test]
    fn accepts_more_than_a_command_line() {
        let text = "D:\\file.bin\0".repeat(10000) + "D:\\folder\0";
        let data: Vec<_> = text.encode_utf16().collect();
        assert_eq!(decode(&data).unwrap().0.len(), 10000);
    }
}
