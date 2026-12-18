//! Per-user registration of our Explorer drop handler. The registry is the
//! source of truth, independent of the optional static context menu commands.
mod direct;

use crate::{
    copy,
    shell::{Key, Registry, registry},
    storage,
};
use std::{env, fs::File, io, path::Path};
use windows_sys::Win32::Storage::FileSystem::FILE_SHARE_READ;

const CLSID: &str = "{A87B7B76-6C8B-4417-A42B-C43D21124497}";
const DLL: &str = "blink_copy_shell.dll";

fn is_app(exe: &Path) -> bool {
    exe.is_absolute()
        && exe
            .file_name()
            .is_some_and(|name| name.eq_ignore_ascii_case("blink-copy.exe"))
        && exe.to_str().is_some_and(|s| !s.contains(['"', '\0']))
}

// Only enable from a local installation. Pin the actual library against
// replacement during registration, without loading it into the GUI process.
fn library(exe: &Path) -> io::Result<File> {
    let unavailable = || {
        io::Error::new(
            io::ErrorKind::Unsupported,
            "로컬 폴더에 blink-copy.exe와 blink_copy_shell.dll을 함께 두세요.",
        )
    };
    if !is_app(exe) || !storage::local_drive(exe) {
        return Err(unavailable());
    }
    let dll = copy::checked_root(&exe.with_file_name(DLL))?;
    let (file, metadata) = copy::pin(&dll, FILE_SHARE_READ)?;
    if !metadata.is_file() || metadata.len() == 0 {
        return Err(unavailable());
    }
    Ok(file)
}

pub(crate) fn available() -> bool {
    env::current_exe().and_then(|exe| library(&exe)).is_ok()
}

// Missing files must not prevent unregistering an existing owned entry.
pub(crate) fn enabled() -> io::Result<bool> {
    let exe = env::current_exe()?;
    if !is_app(&exe) {
        return Ok(false);
    }
    let keys = keys(&exe)?;
    direct::if_unsupported(
        registry::Transaction::begin().and_then(|tx| registered(&tx, &keys)),
        || registered(&direct::Current, &keys),
    )
}

pub(crate) fn set_enabled(enabled: bool) -> io::Result<()> {
    let exe = env::current_exe()?;
    let keys = keys(&exe)?;
    let _library = enabled.then(|| library(&exe)).transpose()?;
    let changed = direct::if_unsupported(
        registry::Transaction::begin().and_then(|tx| apply(tx, &keys, enabled)),
        || direct::change(&mut direct::Current, &keys, enabled),
    )?;
    if changed {
        registry::notify();
    }
    Ok(())
}

fn keys(exe: &Path) -> io::Result<[Key; 4]> {
    let owner = exe.to_str().filter(|_| is_app(exe)).ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::InvalidInput,
            "blink-copy.exe 경로를 확인하세요.",
        )
    })?;
    let class = format!(r"Software\Classes\CLSID\{CLSID}");
    let handler = |kind: &str| Key {
        path: format!(r"Software\Classes\{kind}\shellex\DragDropHandlers\Ahsrada.BlinkCopy"),
        children: 0,
        values: vec![("", CLSID.into()), ("BlinkCopy.Owner", owner.into())],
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

fn conflict(path: &str) -> io::Error {
    io::Error::new(
        io::ErrorKind::AlreadyExists,
        format!("다른 설치 또는 변경된 탐색기 연동 설정을 보호하기 위해 중단했습니다. {path}"),
    )
}

// Partial sets are not ours to repair or remove. Each match checks all values,
// their types, and the number of children in this transaction.
fn registered(tx: &impl Registry, keys: &[Key; 4]) -> io::Result<bool> {
    let mut present = 0;
    for key in keys {
        match tx.matches(key)? {
            Some(true) => present += 1,
            Some(false) => return Err(conflict(&key.path)),
            None => {}
        }
    }
    if present != 0 && present != keys.len() {
        return Err(conflict(&keys[0].path));
    }
    Ok(present != 0)
}

fn needs_change(tx: &impl Registry, keys: &[Key; 4], enable: bool) -> io::Result<bool> {
    let current = registered(tx, keys)?;
    if current == enable {
        return Ok(false);
    }
    if enable {
        // Never shadow a machine-wide handler or COM class. A later HKLM
        // registration must not block removal of our exact HKCU entries.
        for key in keys {
            if tx.machine_exists(&key.path)? {
                return Err(conflict(&key.path));
            }
        }
    }
    Ok(true)
}

fn apply(mut tx: impl Registry, keys: &[Key; 4], enable: bool) -> io::Result<bool> {
    if !needs_change(&tx, keys, enable)? {
        return Ok(false);
    }
    if enable {
        for key in keys {
            tx.create(key)?;
        }
    } else {
        for key in keys.iter().rev() {
            tx.remove(key)?;
        }
    }
    tx.commit()?;
    Ok(true)
}

#[cfg(test)]
mod tests;
