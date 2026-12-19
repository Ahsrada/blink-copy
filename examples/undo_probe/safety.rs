//! Direct Shell copies into private folders. No Undo records or UI.
use super::{Mode, identity, pin, run, verify::verify_file};
use serde_json::json;
use std::{
    fs::{self, File},
    io::{self, Read, Seek, Write},
    os::windows::fs::OpenOptionsExt,
    path::{Path, PathBuf},
};
use windows_sys::Win32::{
    Foundation::ERROR_SHARING_VIOLATION,
    Storage::FileSystem::{
        DELETE, FILE_FLAG_OPEN_REPARSE_POINT, FILE_SHARE_READ, FILE_SHARE_WRITE, FILE_WRITE_DATA,
    },
};

fn note(path: &Path) -> PathBuf {
    let mut name = path.as_os_str().to_owned();
    name.push(":blink-note");
    name.into()
}

fn guard(path: &Path, share: u32) -> io::Result<File> {
    File::options()
        .read(true)
        .share_mode(share)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
        .open(path)
}

// Request access only. Never use delete-on-close, truncate or create.
fn check_blocked(path: &Path, access: u32) -> io::Result<()> {
    match File::options()
        .access_mode(access)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
        .open(path)
    {
        Err(e) if e.raw_os_error() == Some(ERROR_SHARING_VIOLATION as i32) => Ok(()),
        Err(e) => Err(e),
        Ok(_) => Err(io::Error::other("Unexpected access to guarded file")),
    }
}

// The caller pins the result against replacement. Check the expected payload
// through the same non-truncating handle used for the one-byte fault.
fn flip(path: &Path, expected: &[u8]) -> io::Result<()> {
    let mut f = File::options()
        .read(true)
        .write(true)
        .share_mode(FILE_SHARE_READ)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
        .open(path)?;
    let mut actual = vec![0; expected.len()];
    f.read_exact(&mut actual)?;
    if actual != expected || f.read(&mut [0])? != 0 {
        return Err(io::Error::other("Unexpected fault injection target"));
    }
    f.rewind()?;
    f.write_all(&[expected[0] ^ 1])
}

fn faults(src: &Path, output: &Path, bytes: &[u8], ads: &[u8], id: u64) -> io::Result<()> {
    let _pin = guard(output, FILE_SHARE_READ | FILE_SHARE_WRITE)?;
    if identity(output, bytes)? != id {
        return Err(io::Error::other("Copy replaced before fault injection"));
    }
    let stream = note(output);
    for (path, expected, label) in [
        (stream.as_path(), ads, ":blink-note"),
        (output, bytes, "default"),
    ] {
        let handles = verify_file(src, output, |_| Ok(()))?;
        check_blocked(path, FILE_WRITE_DATA)?;
        drop(handles);
        flip(path, expected)?;
        let mut changed = expected.to_vec();
        changed[0] ^= 1;
        match verify_file(src, output, |_| Ok(())) {
            Err(e) if e.kind() == io::ErrorKind::InvalidData => (),
            Err(e) => return Err(e),
            Ok(_) => return Err(io::Error::other("Undetected byte change")),
        }
        if fs::read(path)? != changed || !output.try_exists()? {
            return Err(io::Error::other(
                "Unexpected result after failed verification",
            ));
        }
        println!(
            "{}",
            json!({
                "case":"post_copy_fault","stream":label,"same_size":true,
                "writes_blocked_during_verify":true,"mismatch_detected":true,
                "published_file_still_present":true
            })
        );
        flip(path, &changed)?;
    }
    drop(verify_file(src, output, |_| Ok(()))?);
    Ok(())
}

pub(super) fn probe(root: &Path, token: u128) -> io::Result<()> {
    let src = root.join("source.bin");
    let bytes = token.to_le_bytes().repeat(4096);
    let ads = token.to_be_bytes();
    File::create_new(&src)?.write_all(&bytes)?;
    let source = guard(&src, FILE_SHARE_READ)?;
    File::create_new(note(&src))?.write_all(&ads)?;
    let source_ads = guard(&note(&src), FILE_SHARE_READ)?;
    let src_id = identity(&src, &bytes)?;
    check_blocked(&src, FILE_WRITE_DATA)?;
    check_blocked(&src, DELETE)?;

    for collision in [false, true] {
        let dir = root.join(if collision { "collision" } else { "direct" });
        fs::create_dir(&dir)?;
        let lock = pin(&dir)?;
        let original = dir.join("final.bin");
        let existing = format!("Existing probe payload {token}");
        let old = if collision {
            File::create_new(&original)?.write_all(existing.as_bytes())?;
            Some((
                guard(&original, FILE_SHARE_READ)?,
                identity(&original, existing.as_bytes())?,
            ))
        } else {
            None
        };
        let mode = if collision {
            Mode::RenameCollision
        } else {
            Mode::PerformWithoutUndo
        };
        run(&src, &dir, false, mode)?;

        // The shell chooses a localized collision name. Accept exactly one new file.
        let mut paths = fs::read_dir(&dir)?
            .map(|entry| entry.map(|e| e.path()))
            .collect::<io::Result<Vec<_>>>()?;
        paths.retain(|p| !collision || *p != original);
        let [output] = paths.as_slice() else {
            return Err(io::Error::other("Expected exactly one new copy"));
        };
        let id = identity(output, &bytes)?;
        if id == src_id || identity(&src, &bytes)? != src_id || fs::read(note(&src))? != ads {
            return Err(io::Error::other(
                "Unexpected source or destination identity",
            ));
        }
        drop(verify_file(&src, output, |_| Ok(()))?);
        if let Some((protected, old_id)) = old {
            if id == old_id || identity(&original, existing.as_bytes())? != old_id {
                return Err(io::Error::other("Collision changed the existing file"));
            }
            println!(
                "{}",
                json!({
                    "case":"rename_collision","existing_preserved":true,
                    "existing_id":format!("{old_id:016X}"),"new_id":format!("{id:016X}"),
                    "new_name":output.file_name().and_then(|s| s.to_str()),"verified":true
                })
            );
            drop(protected);
            fs::remove_file(&original)?;
        } else {
            if *output != original {
                return Err(io::Error::other("Unexpected direct copy name"));
            }
            println!(
                "{}",
                json!({
                    "case":"guarded_source","write_and_delete_blocked":true,
                    "source_id":format!("{src_id:016X}"),"new_id":format!("{id:016X}"),
                    "source_preserved":true,"verified":true,"bytes":bytes.len(),
                    "blake3":blake3::hash(&bytes).to_hex().to_string(),
                    "note_blake3":blake3::hash(&ads).to_hex().to_string()
                })
            );
            faults(&src, output, &bytes, &ads, id)?;
        }
        if identity(output, &bytes)? != id || fs::read(note(output))? != ads {
            return Err(io::Error::other("Unexpected result before cleanup"));
        }
        fs::remove_file(output)?;
        drop(lock);
        fs::remove_dir(dir)?;
    }
    drop((source_ads, source));
    fs::remove_file(src)
}
