use super::*;
use std::{
    fs,
    hash::{BuildHasher, RandomState},
    path::PathBuf,
    time::{Duration, UNIX_EPOCH},
};

struct TempDir(PathBuf);

impl TempDir {
    fn new() -> io::Result<Self> {
        let nonce = RandomState::new().hash_one(std::process::id());
        let dir = std::env::temp_dir().join(format!("blink-retained-{nonce:016x}"));
        fs::create_dir(&dir)?;
        Ok(Self(dir))
    }

    fn paths(&self) -> [PathBuf; 3] {
        ["input.bin", "copy.part", "output.bin"].map(|name| self.0.join(name))
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn staged_handle_blocks_outside_writes_deletion_and_rename() -> io::Result<()> {
    let root = TempDir::new()?;
    let [source, temp, target] = root.paths();
    fs::write(&source, b"original")?;
    let created = stage(&source, &temp, &Progress::default(), true)?;
    assert!(
        created.retained.is_some(),
        "expected a duplicate of the actual CopyFile2 handle"
    );
    let staged = take_staged(&temp, created)?;
    assert!(File::options().write(true).open(&temp).is_err());
    assert!(fs::remove_file(&temp).is_err());
    assert!(fs::rename(&temp, root.0.join("moved.bin")).is_err());
    publish_new(&staged, &target).unwrap();
    drop(staged);
    assert!(!temp.try_exists()?);
    assert_eq!(fs::read(target)?, b"original");
    Ok(())
}

#[test]
fn fallback_rechecks_identity_and_preserves_a_replacement() -> io::Result<()> {
    let root = TempDir::new()?;
    let [source, temp, target] = root.paths();
    fs::write(&source, b"original")?;
    let created = stage(&source, &temp, &Progress::default(), false)?;
    assert!(created.retained.is_none());
    let moved = root.0.join("moved");
    fs::rename(&temp, &moved)?;
    fs::write(&temp, b"someone else")?;
    assert!(take_staged(&temp, created).is_err());
    assert_eq!(fs::read(&temp)?, b"someone else");
    assert_eq!(fs::read(&moved)?, b"original");
    assert!(!target.try_exists()?);
    Ok(())
}

#[test]
fn late_conflict_discards_only_the_owned_stage() -> io::Result<()> {
    let root = TempDir::new()?;
    let [source, temp, target] = root.paths();
    let other = root.0.join("other.part");
    fs::write(&source, b"original")?;
    fs::write(&other, b"unrelated")?;
    let staged = copy_new(&source, &temp, &Progress::default(), true)?;
    fs::write(&target, b"winner")?;
    let Err(RenameError::Failed(err)) = publish_new(&staged, &target) else {
        panic!("expected an unambiguous conflict");
    };
    assert_eq!(err.kind(), io::ErrorKind::AlreadyExists, "{err}");
    discard(&staged)?;
    drop(staged);
    assert!(!temp.try_exists()?);
    assert_eq!(fs::read(source)?, b"original");
    assert_eq!(fs::read(target)?, b"winner");
    assert_eq!(fs::read(other)?, b"unrelated");
    Ok(())
}

#[test]
fn publication_preserves_ntfs_streams_readonly_and_modified_time() -> io::Result<()> {
    for contents in [b"".as_slice(), b"primary"] {
        let root = TempDir::new()?;
        let [source, temp, target] = root.paths();
        fs::write(&source, contents)?;
        fs::write(root.0.join("input.bin:details"), b"metadata")?;
        let modified = UNIX_EPOCH + Duration::from_secs(1_600_000_000);
        File::options()
            .write(true)
            .open(&source)?
            .set_modified(modified)?;
        let mut permissions = source.metadata()?.permissions();
        permissions.set_readonly(true);
        fs::set_permissions(&source, permissions)?;

        let staged = copy_new(&source, &temp, &Progress::default(), true)?;
        publish_new(&staged, &target).unwrap();
        drop(staged);
        assert!(!temp.try_exists()?);
        for path in [&source, &target] {
            assert_eq!(fs::read(path)?, contents);
            let metadata = path.metadata()?;
            assert!(metadata.permissions().readonly());
            assert_eq!(metadata.modified()?, modified);
        }
        assert_eq!(fs::read(root.0.join("input.bin:details"))?, b"metadata");
        assert_eq!(fs::read(root.0.join("output.bin:details"))?, b"metadata");
    }
    Ok(())
}
