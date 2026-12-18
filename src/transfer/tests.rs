use super::*;
use std::hash::{BuildHasher, RandomState};

struct Temp(PathBuf);
impl Temp {
    fn new() -> Self {
        let nonce = RandomState::new().hash_one(std::process::id());
        let root = std::env::temp_dir().join(format!("blink-transfer-unit-{nonce:016x}"));
        fs::create_dir(&root).unwrap();
        fs::create_dir(root.join("dest")).unwrap();
        Self(root)
    }
    fn request(&self) -> Request {
        let sources = ["a", "b"].map(|s| self.0.join(s));
        for src in &sources {
            fs::write(src, b"source").unwrap();
            fs::write(
                self.0.join("dest").join(src.file_name().unwrap()),
                b"unrelated",
            )
            .unwrap();
        }
        Request {
            operation: Operation::Copy,
            policy: Policy::Ask,
            verify: true,
            sources: sources.into(),
            destination: self.0.join("dest"),
        }
    }
}
impl Drop for Temp {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn applies_one_conflict_answer_to_the_remaining_items_of_one_job() {
    for policy in [Policy::Skip, Policy::KeepBoth, Policy::Overwrite] {
        let dir = Temp::new();
        let req = dir.request();
        let mut count = 0;
        let state = Progress::default();
        run(&req, &state, |c| {
            count += 1;
            assert!(!c.source_dir && !c.target_dir);
            assert_eq!((c.source_bytes, c.target_bytes), (6, 9));
            assert!(c.source_modified.is_some() && c.target_modified.is_some());
            assert!(c.source.ends_with("a") && c.target.ends_with("dest/a"));
            Ok(Decision {
                action: policy,
                all: true,
            })
        })
        .unwrap();
        assert_eq!(count, 1);
        for name in ["a", "b"] {
            let target = req.destination.join(name);
            let expected: &[u8] = if policy == Policy::Overwrite {
                b"source"
            } else {
                b"unrelated"
            };
            assert_eq!(fs::read(&target).unwrap(), expected);
            if policy == Policy::KeepBoth {
                assert_eq!(
                    fs::read(req.destination.join(format!("{name} (2)"))).unwrap(),
                    b"source"
                );
            }
        }
        assert_eq!(
            state.skipped_bytes.load(Relaxed),
            if policy == Policy::Skip { 12 } else { 0 }
        );
    }
}

#[test]
fn a_second_alias_cannot_replace_an_item_just_moved_by_the_same_job() {
    let dir = Temp::new();
    let mut request = dir.request();
    request.operation = Operation::Move;
    request.policy = Policy::Overwrite;
    let state = Progress::default();
    let target = copy::checked_root(&request.destination).unwrap();
    // Simulate a second directory entry resolving to an earlier output on
    // the destination volume. Do not require a case-sensitive test volume.
    let mut job = Job {
        req: &request,
        state: &state,
        policy: Policy::Overwrite,
        ask: |_: &Conflict| -> io::Result<Decision> { panic!() },
        destination_id: win32::file_id(&target).unwrap(),
        pending: Vec::new(),
        published: HashSet::new(),
    };
    fs::create_dir(dir.0.join("second")).unwrap();
    fs::write(dir.0.join("second/a"), b"second").unwrap();
    let process = |job: &mut Job<'_, _>, name: &str| {
        let path = copy::checked_root(&dir.0.join(name)).unwrap();
        let (id, meta) = inspect(&path).unwrap();
        job.transfer_root(
            &Root {
                path,
                id,
                files: 1,
                bytes: meta.len(),
            },
            &target,
        )
    };
    process(&mut job, "a").unwrap();
    assert_eq!(
        process(&mut job, "second/a").unwrap_err().kind(),
        ErrorKind::AlreadyExists
    );
    assert_eq!(fs::read(dir.0.join("second/a")).unwrap(), b"second");
    assert_eq!(fs::read(dir.0.join("dest/a")).unwrap(), b"source");
    assert!(!dir.0.join("a").exists());
}

#[test]
fn collision_dialog_holds_the_source_and_move_rechecks_its_identity() {
    for operation in [Operation::Copy, Operation::Move] {
        let dir = Temp::new();
        let mut request = dir.request();
        request.operation = operation;
        request.sources.truncate(1);
        run(&request, &Progress::default(), |c| {
            assert!(fs::write(&c.source, b"changed").is_err());
            Ok(Decision {
                action: Policy::Overwrite,
                all: false,
            })
        })
        .unwrap();
        assert_eq!(fs::read(dir.0.join("dest/a")).unwrap(), b"source");
        assert_eq!(dir.0.join("a").exists(), operation == Operation::Copy);
    }
}

#[test]
fn verified_copy_never_succeeds_when_a_directory_stream_would_be_lost() {
    let dir = Temp::new();
    let src = dir.0.join("tree");
    fs::create_dir(&src).unwrap();
    fs::write(dir.0.join("tree:comment"), b"notes").unwrap();
    let req = Request {
        operation: Operation::Copy,
        policy: Policy::Ask,
        verify: true,
        sources: vec![src],
        destination: dir.0.join("dest"),
    };
    run(&req, &Progress::default(), |_| panic!()).unwrap_err();
    assert!(!dir.0.join("dest/tree").exists());
    assert_eq!(fs::read(dir.0.join("tree:comment")).unwrap(), b"notes");
}

#[test]
fn replacement_during_consent_never_inherits_the_approval() {
    let dir = Temp::new();
    let req = dir.request();
    let state = Progress::default();
    run(&req, &state, |c| {
        assert!(fs::write(&c.target, b"unexpected write").is_err());
        fs::rename(&c.target, dir.0.join("old"))?;
        fs::write(&c.target, b"race")?;
        Ok(Decision {
            action: Policy::Overwrite,
            all: true,
        })
    })
    .unwrap_err();
    assert_eq!(fs::read(dir.0.join("old")).unwrap(), b"unrelated");
    assert_eq!(fs::read(dir.0.join("dest/a")).unwrap(), b"race");
    assert_eq!(fs::read(dir.0.join("a")).unwrap(), b"source");
    assert_eq!(state.files.load(Relaxed), 0);
}

#[test]
fn delayed_deletion_rejects_cancel_replacement_or_modified_bytes_and_streams() {
    for cause in ["cancel", "source", "target", "same bytes", "stream", "ok"] {
        let dir = Temp::new();
        let src = dir.0.join("input");
        let target = dir.0.join("dest/input");
        let ads = dir.0.join("input:extra");
        fs::write(&src, b"input").unwrap();
        fs::write(&ads, b"extra").unwrap();
        let state = Progress::default();
        let source_id = win32::file_id(&src).unwrap();
        let target_id = staged::publish_copy(&src, &target, None, &state, true, true).unwrap();
        let removal = staged::Removal::new(&src, source_id, &target, target_id, false);
        match cause {
            "cancel" => state.cancel(),
            "source" => fs::write(&src, b"other").unwrap(),
            "target" => fs::write(&target, b"other").unwrap(),
            "stream" => fs::write(&ads, b"other").unwrap(),
            "same bytes" => {
                fs::rename(&target, dir.0.join("previous")).unwrap();
                fs::copy(&src, &target).unwrap();
            }
            _ => {}
        }
        let result = removal.finish(&state);
        if cause == "ok" {
            result.unwrap();
            assert!(!src.exists());
            assert_eq!(fs::read(dir.0.join("dest/input:extra")).unwrap(), b"extra");
        } else {
            assert!(result.is_err(), "{cause}");
            assert!(src.exists() && target.exists(), "{cause}");
        }
    }
}

#[test]
fn unexpected_child_or_directory_stream_prevents_source_removal() {
    for extra in ["folder:private", "folder/new"] {
        let dir = Temp::new();
        let src = dir.0.join("folder");
        let dest = dir.0.join("dest/folder");
        fs::create_dir(&src).unwrap();
        fs::create_dir(&dest).unwrap();
        let item = staged::Removal::new(
            &src,
            win32::file_id(&src).unwrap(),
            &dest,
            win32::file_id(&dest).unwrap(),
            true,
        );
        fs::write(dir.0.join(extra), b"private").unwrap();
        item.finish(&Progress::default()).unwrap_err();
        assert_eq!(fs::read(dir.0.join(extra)).unwrap(), b"private");
    }
}
