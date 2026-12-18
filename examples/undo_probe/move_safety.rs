//! Same-volume MoveItem controls. Retain every fixture, without requesting Undo.
use super::{Mode, identity, pin, run, sink, verify};
use serde_json::json;
use std::{
    fs::{self, File},
    io::{self, Write},
    os::windows::fs::OpenOptionsExt,
    path::Path,
};
use windows_sys::Win32::{
    Foundation::ERROR_SHARING_VIOLATION,
    Storage::FileSystem::{
        DELETE, FILE_FLAG_OPEN_REPARSE_POINT, FILE_READ_ATTRIBUTES, FILE_SHARE_DELETE,
        FILE_SHARE_READ, FILE_SHARE_WRITE, FILE_WRITE_DATA, SYNCHRONIZE,
    },
    UI::Shell::COPYENGINE_E_SHARING_VIOLATION_SRC,
};

// Open and immediately close. No disposition, write, truncation or rename.
fn access_allowed(path: &Path, access: u32) -> io::Result<bool> {
    match File::options()
        .access_mode(access)
        .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
        .open(path)
    {
        Ok(_) => Ok(true),
        Err(e) if e.raw_os_error() == Some(ERROR_SHARING_VIOLATION as i32) => Ok(false),
        Err(e) => Err(e),
    }
}

pub(super) fn probe(root: &Path, token: u128) -> io::Result<()> {
    let name = format!("Blink-Move-{token}.bin");
    let stream = format!("{name}:blink-note");
    let mut unexpected = false;
    for (case, share) in [
        ("guarded", Some(FILE_SHARE_READ)),
        ("share_delete", Some(FILE_SHARE_READ | FILE_SHARE_DELETE)),
        ("unlocked", None),
    ] {
        let from = root.join(format!("{case}-from"));
        let to = root.join(format!("{case}-to"));
        fs::create_dir(&from)?;
        fs::create_dir(&to)?;
        let (_from, _to) = (pin(&from)?, pin(&to)?);
        let src = from.join(&name);
        let dest = to.join(&name);
        let bytes = format!("Blink Copy {case} {token}");
        let ads = format!("ADS {case} {token}");
        File::create_new(&src)?.write_all(bytes.as_bytes())?;
        File::create_new(from.join(&stream))?.write_all(ads.as_bytes())?;
        let id = identity(&src, bytes.as_bytes())?;

        let guard = if let Some(mask) = share {
            let mut options = File::options();
            if mask == FILE_SHARE_READ {
                // Match transfer::fsops::for_rename on an ordinary source file.
                options.access_mode(DELETE | FILE_READ_ATTRIBUTES | SYNCHRONIZE);
            } else {
                options.read(true);
            }
            let file = options
                .share_mode(mask)
                .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
                .open(&src)?;
            Some((file, verify::pin_replacement(&src)?))
        } else {
            None
        };
        let write = access_allowed(&src, FILE_WRITE_DATA)?;
        let ads_write = access_allowed(&from.join(&stream), FILE_WRITE_DATA)?;
        let delete = access_allowed(&src, DELETE)?;
        if fs::read_dir(&to)?.next().is_some() {
            return Err(io::Error::other("Expected an empty move destination"));
        }
        let result = run(&src, &to, true, Mode::KeepNameWithoutUndo);
        drop(guard);

        // Inspect disk state independently even if PerformOperations failed.
        let moved = dest.try_exists()?;
        let (current, empty) = if moved { (&to, &from) } else { (&from, &to) };
        if fs::read_dir(empty)?.next().is_some()
            || fs::read_dir(current)?.count() != 1
            || identity(&current.join(&name), bytes.as_bytes())? != id
            || fs::read(current.join(&stream))? != ads.as_bytes()
        {
            return Err(io::Error::other(format!("Unexpected {case} move contents")));
        }
        let status_ok = if moved {
            delete && result.is_ok()
        } else {
            share.is_some()
                && result.is_err()
                && sink::move_result() == Some(COPYENGINE_E_SHARING_VIOLATION_SRC)
        };
        let access_ok = write == share.is_none()
            && ads_write == share.is_none()
            && delete == (share != Some(FILE_SHARE_READ));
        unexpected |= !status_ok || !access_ok;
        println!(
            "{}",
            json!({
                "case":case, "moved":moved, "write_access":write, "ads_write_access":ads_write,
                "delete_access":delete, "file_index":format!("{id:016X}"), "verified":true,
                "access_ok":access_ok, "status_ok":status_ok,
                "shell_error":result.err().map(|e| e.to_string()), "retained":true
            })
        );
    }
    if unexpected {
        return Err(io::Error::other("Unexpected move or access result"));
    }
    Ok(())
}
