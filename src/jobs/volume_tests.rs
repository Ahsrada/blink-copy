//! Opt-in checks through the same queue and conflict tokens as the desktop UI.
use super::*;
use crate::{
    copy,
    transfer::{Operation, Policy},
    win32::{self, FileId},
};
use std::{
    fs,
    hash::{BuildHasher, RandomState},
    os::windows::fs::OpenOptionsExt,
};
use windows_sys::Win32::Storage::FileSystem::{
    DELETE, FILE_FLAG_OPEN_REPARSE_POINT, FILE_READ_ATTRIBUTES, FILE_SHARE_READ,
};

const NAMES: [&str; 3] = ["replace.bin", "skip.bin", "free.bin"];

struct Scratch {
    root: PathBuf,
    nonce: u64,
    _parent: File,
    guard: Option<File>,
}

impl Scratch {
    fn new(parent: &str, nonce: u64) -> io::Result<Self> {
        let parent = Path::new(parent);
        let parent_guard = copy::pin_destination(parent)?;
        let root = parent.join(format!("blink-ask-{nonce:016x}"));
        fs::create_dir(&root)?;
        let guard = copy::pin_destination(&root)?;
        Ok(Self {
            root,
            nonce,
            _parent: parent_guard,
            guard: Some(guard),
        })
    }

    fn seed(&self, name: &str, version: &str) -> io::Result<FileId> {
        let data = format!("{} {name} {version}", self.nonce);
        let mut file = File::create_new(self.root.join(name))?;
        file.write_all(data.as_bytes())?;
        fs::write(
            self.root.join(format!("{name}:check")),
            format!("ads {data}"),
        )?;
        win32::handle_id(&file)
    }

    fn check(&self, name: &str, version: &str) -> io::Result<FileId> {
        let path = self.root.join(name);
        let id = win32::file_id(&path)?;
        let expected = format!("{} {name} {version}", self.nonce);
        assert_eq!(fs::read_to_string(path)?, expected);
        assert_eq!(
            fs::read_to_string(self.root.join(format!("{name}:check")))?,
            format!("ads {expected}")
        );
        Ok(id)
    }

    fn cleanup(&mut self) -> io::Result<()> {
        // Never follow a link or recursively delete from a shared test volume.
        // Discard only the verified handle of a file with this run's nonce.
        for name in NAMES {
            let path = self.root.join(name);
            if !path.try_exists()? {
                continue;
            }
            let file = File::options()
                .access_mode(DELETE | FILE_READ_ATTRIBUTES)
                .share_mode(FILE_SHARE_READ)
                .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
                .open(&path)?;
            win32::handle_id(&file)?;
            let data = fs::read_to_string(&path)?;
            if !["old", "new"]
                .iter()
                .any(|v| data == format!("{} {name} {v}", self.nonce))
                || fs::read_to_string(self.root.join(format!("{name}:check")))?
                    != format!("ads {data}")
            {
                return Err(io::Error::other(format!("unexpected fixture at {path:?}")));
            }
            win32::discard(&file)?;
        }
        drop(self.guard.take());
        fs::remove_dir(&self.root)
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        if let Err(e) = self.cleanup() {
            if thread::panicking() {
                eprintln!("preserved {:?}: {e}", self.root);
            } else {
                panic!("preserved {:?}: {e}", self.root);
            }
        }
    }
}

fn exercise(from: &str, to: &str, cancel: bool) -> io::Result<()> {
    let nonce = RandomState::new().hash_one(std::process::id());
    let src = Scratch::new(from, nonce)?;
    let dst = Scratch::new(to, nonce)?;
    assert!(!win32::same_volume(
        &win32::file_id(&src.root)?,
        &win32::file_id(&dst.root)?
    ));
    let [replace, skip, free] = NAMES;
    let sources = [
        src.seed(replace, "new")?,
        src.seed(skip, "new")?,
        src.seed(free, "new")?,
    ];
    let old_replace = dst.seed(replace, "old")?;
    let old_skip = dst.seed(skip, "old")?;
    let mut queue = Queue::new(|| |_: transfer::Change<'_>| {})?;
    let id = queue.enqueue(Request {
        operation: Operation::Move,
        sources: NAMES.iter().map(|name| src.root.join(name)).collect(),
        destination: dst.root.clone(),
        policy: Policy::Ask,
        verify: false, // Cross-volume moves must always verify.
    });
    let wait = |ready: fn(&Snapshot) -> bool| {
        let deadline = Instant::now() + Duration::from_secs(15);
        loop {
            let snapshot = queue.snapshot(id).unwrap();
            if ready(&snapshot) {
                break snapshot;
            }
            assert!(
                !snapshot.status.is_finished() && Instant::now() < deadline,
                "{snapshot:?}"
            );
            thread::sleep(Duration::from_millis(5));
        }
    };
    let check_sources = || -> io::Result<()> {
        for (name, original) in NAMES.into_iter().zip(sources) {
            assert_eq!(src.check(name, "new")?, original);
        }
        Ok(())
    };

    // Both conflicts precede the unrelated file. Leave the first prompt
    // unanswered until the entire unrelated file and ADS are visible.
    let (token, prompt) = wait(|s| s.conflict.is_some() && s.files == 1)
        .conflict
        .unwrap();
    assert!(prompt.source.ends_with(replace));
    let published = dst.check(free, "new")?;
    assert_eq!(dst.check(replace, "old")?, old_replace);
    check_sources()?;
    if cancel {
        assert!(queue.cancel(id));
        let done = wait(|s| s.status == Status::Cancelled);
        assert_eq!((done.files, done.skipped, done.failed), (1, 0, 0));
        assert!(done.conflict.is_none());
        assert_eq!(dst.check(replace, "old")?, old_replace);
        check_sources()?;
    } else {
        let decide =
            |token, action| assert!(queue.decide(id, token, Decision { action, all: false }));
        decide(token, Policy::Overwrite);
        let (next, prompt) = wait(|s| s.conflict.is_some() && s.files == 2)
            .conflict
            .unwrap();
        assert!(prompt.source.ends_with(skip));
        assert_ne!(dst.check(replace, "new")?, old_replace);
        check_sources()?;
        decide(next, Policy::Skip);
        let done = wait(|s| s.status == Status::Completed);
        assert_eq!((done.files, done.skipped, done.failed), (2, 1, 0));
        assert!(!src.root.join(replace).try_exists()?);
        assert!(!src.root.join(free).try_exists()?);
        assert_eq!(src.check(skip, "new")?, sources[1]);
        dst.check(replace, "new")?;
    }
    assert_eq!(dst.check(free, "new")?, published);
    assert_eq!(dst.check(skip, "old")?, old_skip);
    assert_eq!(fs::read_dir(&dst.root)?.count(), 3);
    assert_eq!(fs::read_dir(&src.root)?.count(), if cancel { 3 } else { 1 });
    Ok(())
}

#[test]
#[ignore = "requires writable D:\\test and E:\\test on distinct NTFS volumes"]
fn cross_volume_cancel_and_mixed_conflict_decisions() -> io::Result<()> {
    for (from, to) in [(r"D:\test", r"E:\test"), (r"E:\test", r"D:\test")] {
        exercise(from, to, true)?;
        exercise(from, to, false)?;
    }
    Ok(())
}
