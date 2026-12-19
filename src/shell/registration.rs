//! The executable and Explorer's loaded DLL must agree on every owned key.
use std::{
    io,
    path::Path,
    ptr::{null, null_mut},
};
use windows_sys::Win32::{
    Foundation::{ERROR_FILE_NOT_FOUND, ERROR_MORE_DATA, ERROR_PATH_NOT_FOUND, ERROR_SUCCESS},
    System::Registry::{
        HKEY, HKEY_CURRENT_USER, KEY_QUERY_VALUE, KEY_WOW64_64KEY, REG_OPTION_OPEN_LINK, REG_SZ,
        RegCloseKey, RegOpenKeyExW, RegQueryInfoKeyW, RegQueryValueExW,
    },
};

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct Key {
    pub(crate) path: String,
    pub(crate) children: u32,
    pub(crate) values: Vec<(&'static str, String)>,
}

const LEGACY: u64 = 0xa42b_c43d_2112_4497;
pub(crate) const DLL: &str = "blink_copy_shell.dll";

pub(crate) fn is_app(exe: &Path) -> bool {
    exe.is_absolute()
        && exe
            .file_name()
            .is_some_and(|name| name.eq_ignore_ascii_case("blink-copy.exe"))
        && exe.to_str().is_some_and(|s| !s.contains(['"', '\0']))
}

fn clsid(id: u64) -> String {
    format!(
        "{{A87B7B76-6C8B-4417-{:04X}-{:012X}}}",
        id >> 48,
        id & 0xffff_ffff_ffff
    )
}

pub(crate) fn keys(exe: &Path) -> io::Result<[Key; 4]> {
    let id = exe
        .to_string_lossy()
        .to_lowercase()
        .bytes()
        .fold(0xcbf2_9ce4_8422_2325, |hash: u64, byte| {
            (hash ^ u64::from(byte)).wrapping_mul(0x0100_0000_01b3)
        });
    keys_for(exe, id)
}

pub(crate) fn current_keys(exe: &Path) -> io::Result<[Key; 4]> {
    let legacy = keys_for(exe, LEGACY)?;
    match open(HKEY_CURRENT_USER, &legacy[0].path)? {
        Some(key) if key.matches(&legacy[0])? => Ok(legacy),
        _ => keys(exe),
    }
}

pub(crate) fn handler_path(kind: &str) -> String {
    format!(r"Software\Classes\{kind}\shellex\DragDropHandlers\Ahsrada.BlinkCopy")
}

fn keys_for(exe: &Path, id: u64) -> io::Result<[Key; 4]> {
    let owner = exe.to_str().filter(|_| is_app(exe)).ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::InvalidInput,
            "blink-copy.exe 경로를 확인하세요.",
        )
    })?;
    let clsid = clsid(id);
    let class = format!(r"Software\Classes\CLSID\{clsid}");
    let handler = |kind: &str| Key {
        path: handler_path(kind),
        children: 0,
        values: vec![("", clsid.clone()), ("BlinkCopy.Owner", owner.into())],
    };
    Ok([
        Key {
            path: class.clone(),
            children: 1,
            values: vec![("", "Blink Copy".into()), ("BlinkCopy.Owner", owner.into())],
        },
        Key {
            path: format!(r"{class}\InprocServer32"),
            children: 0,
            values: vec![
                ("", exe.with_file_name(DLL).to_str().unwrap().into()),
                ("ThreadingModel", "Apartment".into()),
            ],
        },
        handler("Directory"),
        handler("Drive"),
    ])
}

pub(crate) fn wide(value: &str) -> Vec<u16> {
    value.encode_utf16().chain([0]).collect()
}

pub(crate) fn check(code: u32) -> io::Result<()> {
    match code {
        ERROR_SUCCESS => Ok(()),
        _ => Err(io::Error::from_raw_os_error(code as i32)),
    }
}

pub(crate) struct OpenKey(pub(crate) HKEY);

impl Drop for OpenKey {
    fn drop(&mut self) {
        // SAFETY: only successful registry opens and creates yield an OpenKey.
        unsafe { RegCloseKey(self.0) };
    }
}

impl OpenKey {
    pub(crate) fn matches(&self, key: &Key) -> io::Result<bool> {
        let (mut children, mut values) = (0, 0);
        // SAFETY: the two requested counts have live output slots.
        check(unsafe {
            RegQueryInfoKeyW(
                self.0,
                null_mut(),
                null_mut(),
                null(),
                &mut children,
                null_mut(),
                null_mut(),
                &mut values,
                null_mut(),
                null_mut(),
                null_mut(),
                null_mut(),
            )
        })?;
        if children != key.children || values as usize != key.values.len() {
            return Ok(false);
        }
        for (name, expected) in &key.values {
            let expected = wide(expected);
            let mut data = vec![0u16; expected.len()];
            let mut bytes = size_of_val(data.as_slice()) as u32;
            let mut kind = 0;
            // SAFETY: the buffer is sized for the exact UTF-16 REG_SZ including
            // its terminator. A larger or malformed value cannot match.
            let status = unsafe {
                RegQueryValueExW(
                    self.0,
                    wide(name).as_ptr(),
                    null(),
                    &mut kind,
                    data.as_mut_ptr().cast(),
                    &mut bytes,
                )
            };
            if matches!(status, ERROR_FILE_NOT_FOUND | ERROR_MORE_DATA) {
                return Ok(false);
            }
            check(status)?;
            if kind != REG_SZ
                || bytes as usize != size_of_val(data.as_slice())
                || String::from_utf16(&data)
                    .ok()
                    .map(|value| value.to_lowercase())
                    != String::from_utf16(&expected)
                        .ok()
                        .map(|value| value.to_lowercase())
            {
                return Ok(false);
            }
        }
        Ok(true)
    }
}

pub(crate) fn open(root: HKEY, path: &str) -> io::Result<Option<OpenKey>> {
    let mut handle = null_mut();
    // SAFETY: root is a predefined hive. Inspect the leaf itself, not a link target.
    let result = unsafe {
        RegOpenKeyExW(
            root,
            wide(path).as_ptr(),
            REG_OPTION_OPEN_LINK,
            KEY_QUERY_VALUE | KEY_WOW64_64KEY,
            &mut handle,
        )
    };
    match result {
        ERROR_SUCCESS => Ok(Some(OpenKey(handle))),
        ERROR_FILE_NOT_FOUND | ERROR_PATH_NOT_FOUND => Ok(None),
        other => Err(io::Error::from_raw_os_error(other as i32)),
    }
}
