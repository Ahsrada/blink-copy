//! Exercise real staging and cleanup without filling a disk or unplugging it.
use super::*;
use std::{
    cell::Cell,
    fs,
    hash::{BuildHasher, RandomState},
    path::PathBuf,
};
use windows_sys::Win32::Foundation::{
    ERROR_ACCESS_DENIED, ERROR_DEVICE_NOT_CONNECTED, ERROR_DISK_FULL, ERROR_NETNAME_DELETED,
};

const FAILURES: [u32; 4] = [
    ERROR_DISK_FULL,
    ERROR_ACCESS_DENIED,
    ERROR_DEVICE_NOT_CONNECTED,
    ERROR_NETNAME_DELETED,
];

#[derive(Clone, Copy)]
enum Fault {
    Fail(u32),
    Cancel,
    LateWinner,
    ReplacedStage,
}

// These single-file tests run the synchronous copy on the calling thread.
// No other concurrent test or worker can consume the pending fault.
thread_local! {
    static NEXT: Cell<Option<Fault>> = const { Cell::new(None) };
}

pub(super) fn after_copy(hr: i32, temp: &Path, context: &Context<'_>) -> i32 {
    let Some(fault) = NEXT.take() else { return hr };
    assert!(hr >= 0, "real CopyFile2 failed before injection: {hr:#x}");
    let created = context.created.get().unwrap().as_ref().unwrap();
    assert_eq!(context.retain, created.retained.is_some());
    let code = match fault {
        Fault::Fail(code) => {
            // The non-retained path permits a genuinely short staging file.
            if created.retained.is_none() {
                File::options()
                    .write(true)
                    .open(temp)
                    .unwrap()
                    .set_len(1)
                    .unwrap();
            }
            code
        }
        Fault::Cancel => {
            context.state.cancelled.store(true, Relaxed);
            ERROR_REQUEST_ABORTED
        }
        Fault::LateWinner => {
            fs::write(temp.with_file_name("input.bin"), b"winner").unwrap();
            ERROR_ACCESS_DENIED
        }
        Fault::ReplacedStage => {
            fs::rename(temp, temp.with_file_name("moved.part")).unwrap();
            fs::write(temp, b"not ours").unwrap();
            ERROR_NETNAME_DELETED
        }
    };
    // HRESULT_FROM_WIN32 for a nonzero Win32 error.
    (0x8007_0000 | code) as i32
}

struct Fixture(PathBuf);

impl Fixture {
    fn new() -> io::Result<Self> {
        let nonce = RandomState::new().hash_one(std::process::id());
        let root = std::env::temp_dir().join(format!("blink-fault-{nonce:016x}"));
        fs::create_dir(&root)?;
        let fixture = Self(root);
        fs::write(fixture.0.join("input.bin"), b"original")?;
        fs::create_dir(fixture.0.join("dest"))?;
        Ok(fixture)
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        NEXT.take();
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn failed_staging_returns_the_win32_cause_and_releases_its_handles() -> io::Result<()> {
    for retain in [false, true] {
        for code in FAILURES {
            let dir = Fixture::new()?;
            let source = dir.0.join("input.bin");
            let temp = dir.0.join("dest/copy.part");
            let other = dir.0.join("dest/unknown.part");
            fs::write(&other, b"keep")?;
            let state = Progress::default();
            state.enable_tracking();
            state.current_bytes.store(123, Relaxed);
            NEXT.set(Some(Fault::Fail(code)));
            let err = copy_new(&source, &temp, &state, retain).unwrap_err();
            assert_eq!(err.raw_os_error(), Some(code as i32), "{err}");
            assert_eq!(state.current_bytes.load(Relaxed), 123);
            assert!(state.current_file().is_none());
            assert!(!temp.try_exists()?);
            assert_eq!(fs::read(&source)?, b"original");
            assert_eq!(fs::read(&other)?, b"keep");
            File::options().write(true).share_mode(0).open(&source)?;
            let retry = copy_new(&source, &temp, &state, retain)?;
            drop(retry);
            assert_eq!(fs::read(&temp)?, b"original");
        }
    }
    Ok(())
}

#[test]
fn cancellation_and_late_failures_do_not_commit_or_overwrite() -> io::Result<()> {
    for fault in FAILURES
        .into_iter()
        .map(Fault::Fail)
        .chain([Fault::Cancel, Fault::LateWinner])
    {
        let dir = Fixture::new()?;
        let source = dir.0.join("input.bin");
        let dest = dir.0.join("dest");
        let target = dest.join("input.bin");
        let winner = matches!(fault, Fault::LateWinner);
        // Force the large-file path for short-write faults. The other cases
        // exercise a small file whose retained handle blocks outside writes.
        if matches!(fault, Fault::Fail(_)) {
            fs::write(&source, vec![0x5a; 65537])?;
        }
        let before = fs::read(&source)?;
        let state = Progress::default();
        NEXT.set(Some(fault));
        let copy = |s| crate::copy::copy(std::slice::from_ref(&source), &dest, s);
        let error = copy(&state).unwrap_err();
        match fault {
            Fault::Fail(code) => {
                let cause = io::Error::from_raw_os_error(code as i32);
                assert_eq!(error.kind(), cause.kind());
                assert!(error.to_string().contains(&cause.to_string()), "{error}");
            }
            Fault::Cancel => assert_eq!(error.kind(), io::ErrorKind::Interrupted),
            Fault::LateWinner => assert_eq!(error.kind(), io::ErrorKind::PermissionDenied),
            Fault::ReplacedStage => unreachable!(),
        }
        assert!(NEXT.take().is_none());
        assert_eq!(state.files.load(Relaxed), 0);
        assert_eq!(state.bytes.load(Relaxed), 0);
        assert_eq!(state.current_bytes.load(Relaxed), 0);
        assert_eq!(fs::read(&source)?, before);
        File::options().write(true).share_mode(0).open(&source)?;
        assert_eq!(fs::read_dir(&dest)?.count(), usize::from(winner));
        if winner {
            assert_eq!(fs::read(&target)?, b"winner");
            fs::rename(&target, dest.join("winner.bin"))?;
        }
        let retry = Progress::default();
        copy(&retry)?;
        assert_eq!(retry.files.load(Relaxed), 1);
        assert_eq!(retry.bytes.load(Relaxed), before.len() as u64);
        assert_eq!(fs::read(&target)?, before);
    }
    Ok(())
}

#[test]
fn cancelled_job_with_a_cleanup_error_requires_user_attention() {
    let e = cleanup_error(
        Path::new("retained.part"),
        io::ErrorKind::Interrupted.into(),
        io::ErrorKind::PermissionDenied.into(),
    );
    assert_ne!(e.kind(), io::ErrorKind::Interrupted);
    assert!(e.to_string().contains("retained.part"));
}

#[test]
fn failed_cleanup_reports_the_path_and_preserves_a_substituted_file() -> io::Result<()> {
    let dir = Fixture::new()?;
    let source = dir.0.join("input.bin");
    let temp = dir.0.join("dest/copy.part");
    NEXT.set(Some(Fault::ReplacedStage));
    let error = copy_new(&source, &temp, &Progress::default(), false).unwrap_err();
    let original = io::Error::from_raw_os_error(ERROR_NETNAME_DELETED as i32);
    assert_eq!(error.kind(), io::ErrorKind::Other);
    assert!(error.to_string().contains(&original.to_string()));
    assert!(error.to_string().contains("copy.part"));
    assert_eq!(fs::read(&temp)?, b"not ours");
    assert_eq!(fs::read(dir.0.join("dest/moved.part"))?, b"original");
    assert_eq!(fs::read(&source)?, b"original");
    File::options().write(true).share_mode(0).open(&temp)?;
    Ok(())
}

#[test]
fn a_stage_held_by_another_program_is_a_cleanup_failure() -> io::Result<()> {
    let dir = Fixture::new()?;
    let source = dir.0.join("input.bin");
    let temp = dir.0.join("dest/copy.part");
    let created = stage(&source, &temp, &Progress::default(), false)?;
    let held = File::options().read(true).share_mode(0).open(&temp)?;
    let error = take_staged(&temp, created).unwrap_err();
    drop(held);
    assert_eq!(error.kind(), io::ErrorKind::Other, "{error}");
    assert!(error.to_string().contains("copy.part"), "{error}");
    Ok(())
}
