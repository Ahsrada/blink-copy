mod archive;
mod install;
mod network;
mod state;

use crate::{copy, shell::registration::is_app, storage};
use install::{Installation, busy, invalid};
use std::{
    env,
    ffi::OsString,
    io,
    os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle},
    path::{Path, PathBuf},
    process,
    sync::atomic::{AtomicBool, Ordering},
};
use windows_sys::Win32::{
    Foundation::{ERROR_INVALID_PARAMETER, WAIT_OBJECT_0},
    Security::Cryptography::{BCRYPT_SHA256_ALG_HANDLE, BCryptHash},
    Storage::FileSystem::SYNCHRONIZE,
    System::Threading::{OpenProcess, WaitForSingleObject},
};

const CURRENT: &str = env!("CARGO_PKG_VERSION");
const WORK: &str = ".blink-update";
const HELPER: &str = "apply.exe";
const EXE: &str = "blink-copy.exe";
const APPLY: &str = "--update-apply";
const UNDO: &str = "--update-undo";
const RESTART: &str = "--update-restart";
const PROBE: &str = "--update-probe";

fn sha256(bytes: &[u8]) -> io::Result<[u8; 32]> {
    let mut hash = [0; 32];
    let status = unsafe {
        BCryptHash(
            BCRYPT_SHA256_ALG_HANDLE,
            std::ptr::null(),
            0,
            bytes.as_ptr(),
            bytes.len().try_into().map_err(|_| invalid())?,
            hash.as_mut_ptr(),
            hash.len() as u32,
        )
    };
    if status != 0 {
        return Err(io::Error::other("SHA-256을 계산할 수 없습니다."));
    }
    Ok(hash)
}

fn version(input: &str) -> Option<[u32; 3]> {
    let mut parts = input.split('.');
    let mut nums = [0; 3];
    for n in &mut nums {
        let v = parts.next()?;
        if v.len() > 9
            || (v.len() > 1 && v.starts_with('0'))
            || !v.bytes().all(|b| b.is_ascii_digit())
        {
            return None;
        }
        *n = v.parse().ok()?;
    }
    parts.next().is_none().then_some(nums)
}

pub(crate) fn latest() -> io::Result<Option<String>> {
    network::latest()
}

pub(crate) struct Prepared {
    folder: Installation,
    handed_off: bool,
}

impl Drop for Prepared {
    fn drop(&mut self) {
        if !self.handed_off {
            let _ = self.folder.cleanup();
        }
    }
}

impl Prepared {
    pub(crate) fn launch(mut self) -> io::Result<()> {
        self.folder.spawn_helper(APPLY)?;
        self.handed_off = true;
        Ok(())
    }
}

fn executable() -> io::Result<PathBuf> {
    let exe = env::current_exe()?;
    if !is_app(&exe) || !storage::local_drive(&exe) {
        return Err(io::Error::other(
            "로컬 폴더에서 blink-copy.exe를 실행하세요.",
        ));
    }
    copy::checked_root(&exe)?;
    Ok(exe)
}

pub(crate) fn prepare(
    version: &str,
    cancel: &AtomicBool,
    progress: &dyn Fn(u8),
) -> io::Result<Prepared> {
    let exe = executable()?;
    if install::active(&exe)? {
        return Err(busy());
    }
    let zip = network::download(version, cancel, progress)?;
    stage(&exe, version, &zip, cancel)
}

fn stage(exe: &Path, target: &str, zip: &[u8], cancel: &AtomicBool) -> io::Result<Prepared> {
    if version(target) <= version(CURRENT) {
        return Err(invalid());
    }
    let files = archive::unpack(zip)?;
    let check = || {
        if cancel.load(Ordering::Relaxed) {
            Err(io::Error::from(io::ErrorKind::Interrupted))
        } else {
            Ok(())
        }
    };
    check()?;
    let folder = Installation::begin(exe, target, &files)?;
    let prepared = Prepared {
        folder,
        handed_off: false,
    };
    prepared.folder.prepare(&files, check)?;
    Ok(prepared)
}

fn wait_for(pid: &OsString) -> io::Result<()> {
    let id = pid
        .to_str()
        .and_then(|s| s.parse::<u32>().ok())
        .filter(|&n| n != 0 && n != process::id())
        .ok_or_else(invalid)?;
    let handle = unsafe { OpenProcess(SYNCHRONIZE, 0, id) };
    if handle.is_null() {
        let e = io::Error::last_os_error();
        return if e.raw_os_error() == Some(ERROR_INVALID_PARAMETER as i32) {
            Ok(())
        } else {
            Err(e)
        };
    }
    let process = unsafe { OwnedHandle::from_raw_handle(handle) };
    if unsafe { WaitForSingleObject(process.as_raw_handle(), 15000) } != WAIT_OBJECT_0 {
        return Err(busy());
    }
    Ok(())
}

fn helper(mode: &str, parent: &OsString) -> io::Result<()> {
    let path = env::current_exe()?;
    let work = path
        .parent()
        .filter(|_| path.file_name().is_some_and(|s| s == HELPER))
        .ok_or_else(invalid)?;
    if !work.file_name().is_some_and(|s| s == WORK) {
        return Err(invalid());
    }
    let exe = work.with_file_name(EXE);
    copy::checked_root(&path)?;
    wait_for(parent)?;
    let mut folder = Installation::open(&exe)?;
    folder.require_helper(&path)?;
    if mode == APPLY {
        folder.apply().map_err(|e| folder.report(e))
    } else {
        folder.recover().map_err(|e| folder.report(e))?;
        folder.restart().map(drop)
    }
}

pub(super) fn interactive(args: &[OsString]) -> bool {
    matches!(
        args.first().and_then(|arg| arg.to_str()),
        Some(APPLY | UNDO | RESTART)
    )
}

pub(super) fn startup(args: &[OsString]) -> io::Result<bool> {
    if let [mode, arg] = args {
        match mode.to_str() {
            Some(action @ (APPLY | UNDO)) => return helper(action, arg).map(|()| false),
            Some(PROBE) => {
                if arg != CURRENT {
                    return Err(invalid());
                }
                let folder = Installation::for_probe(&executable()?)?;
                folder.probe()?;
                return Ok(false);
            }
            Some(RESTART) => wait_for(arg)?,
            _ => (),
        }
    } else if interactive(args) {
        return Err(invalid());
    }
    let exe = env::current_exe()?;
    if !is_app(&exe) {
        return Ok(true);
    }
    let _ = install::active(&exe);
    let Some(mut folder) = Installation::resume(&exe)? else {
        return Ok(true);
    };
    if folder.pending() {
        if folder.needs_helper()? {
            folder.spawn_helper(UNDO)?;
            if args.is_empty() || args == ["gui"] {
                return Ok(false);
            }
            return Err(busy());
        }
        folder.recover().map_err(|e| folder.report(e))?;
    }
    if let Err(e) = folder.cleanup() {
        if folder.preparing() {
            folder.safe_to_run().map_err(|err| folder.report(err))?;
        }
        eprintln!("{}", folder.report(e));
    }
    Ok(true)
}
