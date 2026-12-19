use super::{DLL, copy, is_app, storage};
use crate::{
    shell::registration::{handler_path, open},
    win32,
};
use std::{
    fs, io,
    path::{Component, Path, PathBuf},
    ptr::null_mut,
};
use windows_sys::{
    Win32::{
        Foundation::{ERROR_FILE_NOT_FOUND, ERROR_PATH_NOT_FOUND, ERROR_SUCCESS},
        System::Registry::{HKEY_CURRENT_USER, REG_SZ, RegQueryValueExW},
    },
    core::w,
};

pub(super) fn owner() -> io::Result<Option<PathBuf>> {
    let Some(key) = open(HKEY_CURRENT_USER, &handler_path("Directory"))? else {
        return Ok(None);
    };
    let mut data = vec![0u16; 32768];
    let mut bytes = size_of_val(data.as_slice()) as u32;
    let mut kind = 0;
    let result = unsafe {
        RegQueryValueExW(
            key.0,
            w!("BlinkCopy.Owner"),
            null_mut(),
            &mut kind,
            data.as_mut_ptr().cast(),
            &mut bytes,
        )
    };
    if result != ERROR_SUCCESS || kind != REG_SZ || !bytes.is_multiple_of(2) {
        return Ok(None);
    }
    Ok(data[..bytes as usize / 2]
        .strip_suffix(&[0])
        .and_then(|value| String::from_utf16(value).ok())
        .map(PathBuf::from)
        .filter(|path| is_app(path)))
}

fn absent(path: &Path, directory: bool) -> Option<bool> {
    match fs::symlink_metadata(path) {
        Ok(meta) if meta.is_dir() == directory && copy::supported(path, &meta).is_ok() => {
            Some(false)
        }
        Err(error)
            if matches!(
                error.raw_os_error().map(|n| n as u32),
                Some(ERROR_FILE_NOT_FOUND | ERROR_PATH_NOT_FOUND)
            ) =>
        {
            Some(true)
        }
        _ => None,
    }
}

pub(super) fn missing(exe: &Path) -> bool {
    if !is_app(exe) || !storage::local_drive(exe) || exe.components().skip(2).any(|part| {
        !matches!(part, Component::Normal(name) if !name.as_encoded_bytes().contains(&b':'))
    }) {
        return false;
    }
    let mut parents = exe.ancestors().skip(1).collect::<Vec<_>>();
    let Some(root) = parents.pop() else {
        return false;
    };
    let Ok(volume) = win32::file_id(root) else {
        return false;
    };
    let still_mounted = || win32::file_id(root).ok() == Some(volume);
    for parent in parents.into_iter().rev() {
        match absent(parent, true) {
            Some(false) => {}
            Some(true) => return still_mounted(),
            None => return false,
        }
    }
    matches!(
        (absent(exe, false), absent(&exe.with_file_name(DLL), false)),
        (Some(true), Some(_)) | (Some(false), Some(true))
    ) && still_mounted()
}
