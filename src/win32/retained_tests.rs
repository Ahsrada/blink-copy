use super::*;
use std::{
    fs::{self, FileTimes},
    hash::{BuildHasher, RandomState},
    os::windows::fs::FileTimesExt,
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
fn cumulative_stream_counts_never_regress_or_double_count() {
    let state = Progress::default();
    state.enable_tracking();
    state.current_bytes.store(123, Relaxed);
    let context = Context {
        state: &state,
        retain: false,
        planned: 12,
        created: OnceLock::new(),
        transferred: AtomicU64::new(0),
        tracked: state.track(Path::new("input.bin")),
        lock: Cell::new(None),
    };
    for sent in [8, 8, 2, 12, 9] {
        context.record(sent, 16);
    }
    assert_eq!(state.current_bytes.load(Relaxed), 123 + 12);
    assert_eq!(state.current_file(), Some(("input.bin".into(), 12, 16)));
    context.record(16, 16);
    assert_eq!(state.current_file(), Some(("input.bin".into(), 16, 16)));
    assert_eq!(state.byte_counts(), (0, 123 + 12));
    context.commit();
    assert_eq!(state.byte_counts(), (12, 123));
}

#[test]
fn copyfile2_pause_can_resume_or_cancel_the_original_stage() -> io::Result<()> {
    for cancel in [false, true] {
        let root = TempDir::new()?;
        let [source, temp, target] = root.paths();
        let contents = b"original";
        fs::write(&source, contents)?;
        let state = Progress::default();
        state.enable_tracking();
        state.set_paused(true);
        // Call CopyFile2 directly through copy_new to bypass the pipeline's
        // pre-copy check and stop specifically inside the progress callback.
        let (snapshot, result) = std::thread::scope(|scope| {
            let worker = scope.spawn(|| copy_new(&source, &temp, &state, true));
            let start = std::time::Instant::now();
            let snapshot = loop {
                let current = state.current_file();
                if matches!(current, Some((_, _, 1..)))
                    || worker.is_finished()
                    || start.elapsed() >= Duration::from_secs(5)
                {
                    break current;
                }
                std::thread::sleep(Duration::from_millis(1));
            };
            // Always release the scoped worker before asserting on the snapshot.
            if cancel {
                state.cancel();
            } else {
                state.set_paused(false);
            }
            (snapshot, worker.join().unwrap())
        });
        assert_eq!(snapshot, Some((source.clone(), 0, contents.len() as u64)));
        assert!(state.current_file().is_none());
        assert_eq!(state.current_bytes.load(Relaxed), 0);
        if cancel {
            assert_eq!(result.unwrap_err().kind(), io::ErrorKind::Interrupted);
            assert!(!temp.try_exists()?);
        } else {
            drop(result?);
            assert_eq!(fs::read(&temp)?, contents);
        }
        assert!(!target.try_exists()?);
        assert_eq!(fs::read(&source)?, contents);
    }
    Ok(())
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
    let replacement = temp.metadata()?;
    assert!(take_staged(&temp, created).is_err());
    assert_eq!(fs::read(&temp)?, b"someone else");
    assert_eq!(temp.metadata()?.created()?, replacement.created()?);
    assert_eq!(temp.metadata()?.modified()?, replacement.modified()?);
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
fn publication_preserves_ntfs_streams_readonly_and_file_times() -> io::Result<()> {
    for (contents, retain) in [
        (b"".as_slice(), true),
        (b"primary", true),
        (b"primary", false),
    ] {
        let root = TempDir::new()?;
        let [source, temp, target] = root.paths();
        fs::write(&source, contents)?;
        fs::write(root.0.join("input.bin:details"), b"metadata")?;
        let created = UNIX_EPOCH + Duration::new(1_600_000_000, 111_222_300);
        let modified = created + Duration::new(12_345, 123_456_700);
        File::options()
            .write(true)
            .open(&source)?
            .set_times(FileTimes::new().set_created(created).set_modified(modified))?;
        let mut permissions = source.metadata()?.permissions();
        permissions.set_readonly(true);
        fs::set_permissions(&source, permissions)?;

        let staged = copy_new(&source, &temp, &Progress::default(), retain)?;
        publish_new(&staged, &target).unwrap();
        drop(staged);
        assert!(!temp.try_exists()?);
        for path in [&source, &target] {
            assert_eq!(fs::read(path)?, contents);
            let metadata = path.metadata()?;
            assert!(metadata.permissions().readonly());
            assert_eq!(metadata.created()?, created);
            assert_eq!(metadata.modified()?, modified);
        }
        assert_eq!(fs::read(root.0.join("input.bin:details"))?, b"metadata");
        assert_eq!(fs::read(root.0.join("output.bin:details"))?, b"metadata");
    }
    Ok(())
}

#[test]
fn denied_timestamp_write_discards_only_the_verified_readonly_stage() -> io::Result<()> {
    let root = TempDir::new()?;
    let [source, temp, target] = root.paths();
    fs::write(&source, b"original")?;
    let mut permissions = source.metadata()?.permissions();
    permissions.set_readonly(true);
    fs::set_permissions(&source, permissions)?;
    let metadata = source.metadata()?;

    let mut created = stage(&source, &temp, &Progress::default(), false)?;
    // Exercise a real SetFileTime denial without changing any ACL.
    created.retained = Some(reopen_staged(&temp, &created.id, CLEANUP_ACCESS)?);
    fs::write(&target, b"winner")?;
    let err = take_staged(&temp, created).unwrap_err();
    assert_eq!(err.kind(), io::ErrorKind::PermissionDenied, "{err}");
    assert!(!temp.try_exists()?);
    assert_eq!(fs::read(target)?, b"winner");
    assert_eq!(fs::read(&source)?, b"original");
    assert!(source.metadata()?.permissions().readonly());
    assert_eq!(source.metadata()?.created()?, metadata.created()?);
    assert_eq!(source.metadata()?.modified()?, metadata.modified()?);
    Ok(())
}
