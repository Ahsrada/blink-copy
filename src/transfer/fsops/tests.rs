use super::*;
use std::{cell::Cell, fs, path::PathBuf};
use windows_sys::Win32::Storage::FileSystem::FILE_SHARE_DELETE;

struct Fixture(PathBuf);

impl Fixture {
    fn new() -> io::Result<Self> {
        let nonce = RandomState::new().hash_one(std::process::id());
        let dir = std::env::temp_dir().join(format!("blink-fsops-{nonce:016x}"));
        fs::create_dir(&dir)?;
        Ok(Self(dir))
    }

    fn pair(&self) -> io::Result<(PathBuf, PathBuf)> {
        let new = self.0.join("input");
        let old = self.0.join("output");
        fs::write(&new, b"new")?;
        fs::write(&old, b"old")?;
        Ok((new, old))
    }

    fn backup(&self) -> PathBuf {
        fs::read_dir(&self.0)
            .unwrap()
            .map(|e| e.unwrap().path())
            .find(|p| p.extension().is_some_and(|ext| ext == "bak"))
            .unwrap()
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

thread_local! {
    static LATE_WRITER: Cell<bool> = const { Cell::new(false) };
    static DENY_CLEANUP: Cell<bool> = const { Cell::new(false) };
}

pub(super) fn after_backup(target: &Path) {
    if LATE_WRITER.take() {
        fs::write(target, b"arrived after approval").unwrap();
    }
}

pub(super) fn deny_cleanup() -> bool {
    DENY_CLEANUP.take()
}

#[test]
fn moving_a_directory_keeps_its_identity_and_children() -> io::Result<()> {
    let root = Fixture::new()?;
    let src = root.0.join("폴더");
    let dst = root.0.join("other").join("폴더");
    fs::create_dir(&src)?;
    fs::create_dir(dst.parent().unwrap())?;
    fs::write(src.join("x"), b"child")?;
    let id = file_id(&src)?;
    assert!(for_rename(&src, &id, false).is_err());
    let dir = for_rename(&src, &id, true)?;
    publish(&dir, &dst, None)?;
    assert!(!src.try_exists()?);
    assert_eq!(file_id(&dst)?, id);
    assert!(delete_verified(&dir).is_err());
    drop(dir);
    assert_eq!(fs::read(dst.join("x"))?, b"child");
    Ok(())
}

#[test]
fn source_pin_handoff_preserves_identity_and_blocks_modification() -> io::Result<()> {
    let root = Fixture::new()?;
    let (src, _) = root.pair()?;
    let id = file_id(&src)?;
    let original = File::options()
        .read(true)
        .share_mode(FILE_SHARE_READ)
        .open(&src)?;
    let bridge = File::options()
        .read(true)
        .share_mode(FILE_SHARE_READ | FILE_SHARE_DELETE)
        .open(&src)?;
    assert!(for_rename(&src, &id, false).is_err());
    drop(original);
    assert!(File::options().write(true).open(&src).is_err());
    let pinned = for_rename(&src, &id, false)?;
    drop(bridge);
    assert!(fs::rename(&src, root.0.join("moved")).is_err());
    assert!(File::options().write(true).open(&src).is_err());
    delete_verified(&pinned)?;
    drop(pinned);
    assert!(!src.try_exists()?);
    Ok(())
}

#[test]
fn overwrite_requires_the_approved_file_and_keeps_the_incoming_id() -> io::Result<()> {
    let root = Fixture::new()?;
    let (src, dst) = root.pair()?;
    let incoming = file_id(&src)?;
    let approved = file_id(&dst)?;
    let file = for_rename(&src, &incoming, false)?;
    assert!(publish(&file, &dst, None).is_err());
    assert!(publish(&file, &src, Some(&incoming)).is_err());
    let moved = root.0.join("renamed");
    fs::rename(&dst, &moved)?;
    fs::write(&dst, b"later")?;
    assert!(publish(&file, &dst, Some(&approved)).is_err());
    assert_eq!(fs::read(&dst)?, b"later");
    assert_eq!(fs::read(&moved)?, b"old");
    publish(&file, &dst, Some(&file_id(&dst)?))?;
    drop(file);
    assert_eq!(file_id(&dst)?, incoming);
    assert_eq!(fs::read(&dst)?, b"new");
    assert_eq!(fs::read_dir(&root.0)?.count(), 2);
    Ok(())
}

#[test]
fn rejects_readonly_and_hard_link_targets_without_moving_either_file() -> io::Result<()> {
    let root = Fixture::new()?;
    let (src, dst) = root.pair()?;
    let file = for_rename(&src, &file_id(&src)?, false)?;
    let approved = file_id(&dst)?;
    let original = dst.metadata()?.permissions();
    let mut readonly = original.clone();
    readonly.set_readonly(true);
    fs::set_permissions(&dst, readonly)?;
    let result = publish(&file, &dst, Some(&approved));
    fs::set_permissions(&dst, original)?;
    assert!(result.is_err());
    fs::hard_link(&dst, root.0.join("alias"))?;
    assert!(publish(&file, &dst, Some(&approved)).is_err());
    drop(file);
    assert_eq!(fs::read(&src)?, b"new");
    assert_eq!(fs::read(&dst)?, b"old");
    Ok(())
}

#[test]
fn failed_install_restores_the_previous_target_by_handle() -> io::Result<()> {
    let root = Fixture::new()?;
    let (src, dst) = root.pair()?;
    let approved = file_id(&dst)?;
    // No DELETE access on the incoming handle. Its rename must fail after backup.
    let error = publish(&File::open(&src)?, &dst, Some(&approved)).unwrap_err();
    assert!(!preserve_on_error(&error));
    assert_eq!(file_id(&dst)?, approved);
    assert_eq!(fs::read(&dst)?, b"old");
    assert_eq!(fs::read(&src)?, b"new");
    assert_eq!(fs::read_dir(&root.0)?.count(), 2);
    Ok(())
}

#[test]
fn failed_final_flush_restores_the_approved_file_and_streams() -> io::Result<()> {
    let root = Fixture::new()?;
    let (stage, dst) = root.pair()?;
    let old_stream = root.0.join("output:extra");
    fs::write(&old_stream, b"old stream")?;
    let original = file_id(&dst)?;
    let approved = verify::pin_replacement(&dst)?;
    let incoming = file_id(&stage)?;
    let file = for_rename(&stage, &incoming, false)?;
    let mut installed = false;
    let err = replace_staged(&file, &stage, &dst, (&original, &approved), || {
        assert_eq!(file_id(&dst)?, incoming);
        assert_eq!(file_id(&root.backup())?, original);
        installed = true;
        file.sync_all()
    })
    .unwrap_err();
    assert!(installed);
    assert!(!preserve_on_error(&err));
    assert_eq!(file_id(&dst)?, original);
    assert_eq!(file_id(&stage)?, incoming);
    assert_eq!(fs::read(&dst)?, b"old");
    assert_eq!(fs::read(&old_stream)?, b"old stream");
    assert_eq!(fs::read_dir(&root.0)?.count(), 2);
    Ok(())
}

#[test]
fn readonly_incoming_replaces_a_writable_target_without_losing_attributes() -> io::Result<()> {
    let root = Fixture::new()?;
    let (src, dst) = root.pair()?;
    let previous = src.metadata()?.permissions();
    let mut readonly = previous.clone();
    readonly.set_readonly(true);
    fs::set_permissions(&src, readonly)?;
    let replacement = super::super::staged::publish_copy(
        &src,
        &dst,
        Some((&file_id(&dst)?, &verify::pin_replacement(&dst)?)),
        &crate::copy::Progress::default(),
        false,
        false,
        3,
    );
    let protected = dst.metadata()?.permissions().readonly();
    fs::set_permissions(&src, previous.clone())?;
    fs::set_permissions(&dst, previous)?;
    assert_eq!(replacement?, file_id(&dst)?);
    assert!(protected);
    assert_eq!(fs::read(&dst)?, b"new");
    assert_eq!(fs::read_dir(&root.0)?.count(), 2);
    Ok(())
}

#[test]
fn a_late_winner_keeps_the_backup_and_the_incoming_file() -> io::Result<()> {
    let root = Fixture::new()?;
    let (src, dst) = root.pair()?;
    let file = for_rename(&src, &file_id(&src)?, false)?;
    let approved = file_id(&dst)?;
    LATE_WRITER.set(true);
    let error = publish(&file, &dst, Some(&approved)).unwrap_err();
    drop(file);
    assert!(preserve_on_error(&error));
    let backup = root.backup();
    assert!(error.to_string().contains(&backup.display().to_string()));
    assert_eq!(file_id(&backup)?, approved);
    assert_eq!(fs::read(backup)?, b"old");
    assert_eq!(fs::read(&dst)?, b"arrived after approval");
    assert_eq!(fs::read(&src)?, b"new");
    Ok(())
}

#[test]
fn cleanup_failure_must_not_trigger_discard_of_the_published_file() -> io::Result<()> {
    let root = Fixture::new()?;
    let (src, dst) = root.pair()?;
    let file = for_rename(&src, &file_id(&src)?, false)?;
    let approved = file_id(&dst)?;
    DENY_CLEANUP.set(true);
    let error = publish(&file, &dst, Some(&approved)).unwrap_err();
    assert!(preserve_on_error(&error));
    assert_eq!(handle_id(&file)?, file_id(&dst)?);
    drop(file);
    assert_eq!(fs::read(&dst)?, b"new");
    assert_eq!(fs::read(root.backup())?, b"old");
    Ok(())
}
