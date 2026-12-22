use super::*;
use std::{
    cell::Cell,
    hash::{BuildHasher, RandomState},
    sync::mpsc,
};

thread_local! {
    pub(super) static PREPARED: Cell<usize> = const { Cell::new(0) };
    pub(super) static PAUSE_AFTER_VERIFY: Cell<bool> = const { Cell::new(false) };
}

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
fn onedrive_plain_files_obey_source_only_rules_even_in_mixed_jobs() -> io::Result<()> {
    let dir = Temp::new();
    let root = dir.0.join("OneDrive");
    fs::create_dir(&root)?;
    cloud::set_test_root(&root);
    let managed = root.join("photo.bin");
    let local = dir.0.join("local.txt");
    fs::write(&managed, b"managed")?;
    fs::write(root.join("photo.bin:notes"), b"metadata")?;
    fs::write(&local, b"local")?;
    let mut req = Request {
        sources: vec![local.clone(), managed.clone()],
        destination: dir.0.join("dest"),
        operation: Operation::Move,
        verify: false,
        policy: Policy::Refuse,
    };
    assert!(capture(&req, &Progress::default()).is_err());
    assert!(run(&req, &Progress::default(), |_| panic!()).is_err());
    assert!(local.exists() && managed.exists());
    assert_eq!(fs::read_dir(&req.destination)?.count(), 0);

    req.operation = Operation::Copy;
    let state = Progress::default();
    run(&req, &state, |_| panic!())?;
    assert_eq!(state.download_elapsed(), std::time::Duration::ZERO);
    assert_eq!(fs::read(req.destination.join("photo.bin"))?, b"managed");
    assert_eq!(
        fs::read(req.destination.join("photo.bin:notes"))?,
        b"metadata"
    );
    assert_eq!(fs::read(req.destination.join("local.txt"))?, b"local");

    req.sources.truncate(1);
    req.destination = root;
    assert!(run(&req, &Progress::default(), |_| panic!()).is_err());
    assert!(!req.destination.join("local.txt").exists());
    Ok(())
}

#[test]
fn ordinary_directory_does_not_bypass_cloud_verification() -> io::Result<()> {
    let dir = Temp::new();
    let parent = dir.0.join("parent");
    let sync = parent.join("sync");
    fs::create_dir_all(&sync)?;
    cloud::set_test_root(&sync);
    fs::write(sync.join("photo.bin"), b"protected")?;
    let dest = dir.0.join("dest");
    let err = copy::copy(&[parent], &dest, &Progress::default()).unwrap_err();
    assert_eq!(err.kind(), ErrorKind::Unsupported);
    assert!(!dest.join("parent/sync/photo.bin").exists());
    assert_eq!(fs::read(sync.join("photo.bin"))?, b"protected");
    Ok(())
}

#[test]
fn ordinary_copy_never_creates_a_missing_sync_root() -> io::Result<()> {
    let dir = Temp::new();
    let parent = dir.0.join("parent");
    fs::create_dir_all(parent.join("sync"))?;
    fs::write(parent.join("sync/photo.bin"), b"photo")?;
    let dest = dir.0.join("dest");
    let sync = dest.join("parent/sync");
    cloud::set_test_root(&sync);
    let err = copy::copy(&[parent], &dest, &Progress::default()).unwrap_err();
    assert_eq!(err.kind(), ErrorKind::Unsupported);
    assert!(!sync.exists());
    Ok(())
}

#[test]
fn stale_onedrive_selection_never_replaces_an_existing_file() -> io::Result<()> {
    let dir = Temp::new();
    let root = dir.0.join("sync");
    fs::create_dir(&root)?;
    cloud::set_test_root(&root);
    let mut req = dir.request();
    req.sources = vec![root.join("a")];
    req.policy = Policy::Overwrite;
    fs::write(&req.sources[0], b"approved")?;
    let state = Progress::default();
    let selection = capture(&req, &state)?;
    fs::rename(&req.sources[0], root.join("old"))?;
    fs::write(&req.sources[0], b"replaced")?;
    assert!(run_checked(&req, &state, None, Some(&selection), |_| panic!(), |_| {}).is_err());
    assert_eq!(fs::read(req.destination.join("a"))?, b"unrelated");
    assert_eq!(fs::read(root.join("old"))?, b"approved");
    Ok(())
}

#[test]
fn mixed_roots_publish_once_and_folders_appear_before_their_children() {
    let dir = Temp::new();
    let mut req = dir.request();
    req.verify = false;
    req.destination = dir.0.join("empty");
    fs::create_dir(&req.destination).unwrap();
    let bytes = vec![0xa5; 128 * 1024];
    fs::write(&req.sources[1], &bytes).unwrap();
    for name in ["first", "second"] {
        let path = dir.0.join(name);
        fs::create_dir(&path).unwrap();
        for n in 0..24u8 {
            fs::write(path.join(format!("{n}")), [n]).unwrap();
        }
        req.sources.push(path);
    }
    let state = Progress::default();
    let mut seen = Vec::new();
    run_checked(
        &req,
        &state,
        None,
        Some(&capture(&req, &state).unwrap()),
        |_| panic!(),
        |event| {
            let Change::Published {
                source,
                target,
                directory,
                replaced,
                renamed,
            } = event
            else {
                panic!()
            };
            assert!(!renamed && !replaced);
            assert!(source.exists() && target.exists());
            assert_eq!(target.file_name(), source.file_name());
            if directory {
                assert_eq!(fs::read_dir(target).unwrap().count(), 24);
            } else {
                assert_eq!(fs::read(target).unwrap(), fs::read(source).unwrap());
            }
            seen.push(target.file_name().unwrap().to_owned());
        },
    )
    .unwrap();
    assert_eq!(seen, ["a", "b", "first", "second"].map(OsString::from));
    assert_eq!(state.files.load(Relaxed), 50);
    assert_eq!(state.bytes.load(Relaxed), 6 + bytes.len() as u64 + 48);
    for name in ["first", "second"] {
        for n in 0..24u8 {
            assert_eq!(
                fs::read(req.destination.join(name).join(format!("{n}"))).unwrap(),
                [n]
            );
        }
    }
}

#[test]
fn publish_only_the_actual_name_and_only_after_a_successful_operation() {
    for operation in [Operation::Copy, Operation::Move] {
        for policy in [Policy::Skip, Policy::KeepBoth, Policy::Overwrite] {
            let dir = Temp::new();
            let mut req = dir.request();
            req.operation = operation;
            let state = Progress::default();
            let mut events = 0;
            run_checked(
                &req,
                &state,
                None,
                None,
                |_| {
                    Ok(Decision {
                        action: policy,
                        all: true,
                    })
                },
                |event| {
                    let Change::Published {
                        source,
                        target,
                        directory,
                        replaced,
                        renamed,
                    } = event
                    else {
                        panic!()
                    };
                    assert_eq!(source.exists(), operation == Operation::Copy);
                    assert_eq!(renamed, operation == Operation::Move);
                    assert!(!directory);
                    assert_eq!(replaced, policy == Policy::Overwrite);
                    let natural = req.destination.join(source.file_name().unwrap());
                    assert_eq!(
                        target.file_name(),
                        if replaced {
                            natural
                        } else {
                            numbered(&natural, 2, false)
                        }
                        .file_name()
                    );
                    assert_eq!(fs::read(target).unwrap(), b"source");
                    events += 1;
                },
            )
            .unwrap();
            assert_eq!(events, if policy == Policy::Skip { 0 } else { 2 });
        }
    }
}

#[test]
fn cancellation_after_publication_keeps_only_the_committed_event() {
    let dir = Temp::new();
    let mut req = dir.request();
    req.verify = false;
    req.destination = dir.0.join("empty");
    fs::create_dir(&req.destination).unwrap();
    let state = Progress::default();
    let mut events = 0;
    let result = run_checked(
        &req,
        &state,
        None,
        None,
        |_| panic!(),
        |event| {
            let Change::Published { target, .. } = event else {
                panic!()
            };
            assert!(target.ends_with("a") && target.exists());
            events += 1;
            state.cancel();
        },
    );
    assert_eq!(result.unwrap_err().kind(), ErrorKind::Interrupted);
    assert_eq!(events, 1);
    assert_eq!(fs::read_dir(req.destination).unwrap().count(), 1);
}

#[test]
fn cancellation_after_the_final_publication_preserves_success() {
    for operation in [Operation::Copy, Operation::Move] {
        let dir = Temp::new();
        let mut req = dir.request();
        req.sources.truncate(1);
        req.operation = operation;
        req.policy = Policy::Overwrite;
        let state = Progress::default();
        state.enable_tracking();
        run_checked(&req, &state, None, None, |_| panic!(), |_| state.cancel()).unwrap();
        assert!(state.cancelled.load(Relaxed));
        assert_eq!(state.files.load(Relaxed), 1);
        assert_eq!(state.byte_counts(), (6, 0));
        assert_eq!(state.current_file(), None);
        assert_eq!(req.sources[0].exists(), operation == Operation::Copy);
        assert_eq!(fs::read(req.destination.join("a")).unwrap(), b"source");
    }
}

#[test]
fn recheck_unshown_collisions_before_applying_an_answer() {
    struct Pending {
        first: Decision,
        remove: PathBuf,
        reply: Cell<Option<mpsc::Sender<Decision>>>,
    }
    impl Resolver for Pending {
        fn ask(&mut self, c: &Conflict) -> io::Result<Reply> {
            assert!(c.target.ends_with("a"));
            let (tx, rx) = mpsc::channel();
            self.reply.set(Some(tx));
            Ok(Reply::Pending(rx))
        }
        fn idle(&self) {
            // The second target is waiting, with no replacement guards opened.
            assert_eq!(PREPARED.get(), 1);
            fs::rename(&self.remove, self.remove.with_extension("old")).unwrap();
            self.reply.take().unwrap().send(self.first).unwrap();
        }
    }
    for (name, action, all) in [
        ("b", Policy::Skip, false),
        ("b", Policy::Skip, true),
        ("b", Policy::KeepBoth, true),
        ("b", Policy::Overwrite, true),
        ("a", Policy::Overwrite, false),
    ] {
        PREPARED.set(0);
        let dir = Temp::new();
        let req = dir.request();
        let pending = Pending {
            first: Decision { action, all },
            remove: req.destination.join(name),
            reply: Cell::default(),
        };
        let result = run_resolved(&req, &Progress::default(), None, None, pending, |_| {});
        if name == "b" {
            result.unwrap();
            assert_eq!(fs::read(req.destination.join("b")).unwrap(), b"source");
            assert!(!req.destination.join("b (2)").exists());
        } else {
            // A displayed approval must never be transferred to another entry.
            assert!(result.is_err());
            assert!(!req.destination.join("a").exists());
        }
        assert_eq!(
            fs::read(req.destination.join(format!("{name}.old"))).unwrap(),
            b"unrelated"
        );
    }
}

#[test]
fn pause_after_verification_cannot_publish_a_copy_missing_new_streams() {
    use std::time::{Duration, Instant};
    let dir = Temp::new();
    let mut req = dir.request();
    req.sources.truncate(1);
    req.policy = Policy::Overwrite;
    let state = Progress::default();
    state.enable_tracking();
    let ads = dir.0.join("./a:late");
    std::thread::scope(|scope| {
        let job = scope.spawn(|| {
            PAUSE_AFTER_VERIFY.set(true);
            run(&req, &state, |_| panic!())
        });
        let start = Instant::now();
        while !state.is_paused() && start.elapsed() < Duration::from_secs(5) && !job.is_finished() {
            std::thread::sleep(Duration::from_millis(1));
        }
        if !state.is_paused() {
            state.cancel();
            panic!("Expected to pause before publication");
        }
        let current = state.current_file();
        let counts = state.byte_counts();
        let written = fs::write(&ads, b"later");
        state.set_paused(false);
        assert_eq!(counts, (0, 6));
        assert_eq!(
            current,
            Some((fs::canonicalize(&req.sources[0]).unwrap(), 6, 6))
        );
        written.unwrap();
        assert_eq!(
            job.join().unwrap().unwrap_err().kind(),
            ErrorKind::InvalidData
        );
    });
    assert_eq!(state.byte_counts(), (0, 0));
    assert_eq!(state.current_file(), None);
    assert_eq!(state.files.load(Relaxed), 0);
    assert_eq!(fs::read(ads).unwrap(), b"later");
    assert_eq!(fs::read(req.destination.join("a")).unwrap(), b"unrelated");
    assert_eq!(fs::read_dir(&req.destination).unwrap().count(), 2);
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
fn same_name_inputs_allow_numbering_but_never_replace_an_earlier_move() {
    for operation in [Operation::Copy, Operation::Move] {
        for action in [Policy::KeepBoth, Policy::Skip, Policy::Overwrite] {
            let dir = Temp::new();
            let mut req = dir.request();
            req.operation = operation;
            req.verify = false;
            fs::remove_file(req.destination.join("a")).unwrap();
            fs::create_dir(dir.0.join("second")).unwrap();
            req.sources[1] = dir.0.join("second/a");
            fs::write(&req.sources[1], b"second").unwrap();
            let mut asked = false;
            let result = run(&req, &Progress::default(), |c| {
                asked = true;
                assert!(c.protected.is_some());
                Ok(Decision { action, all: true })
            });
            assert!(asked);
            assert_eq!(result.is_err(), action == Policy::Overwrite);
            assert_eq!(fs::read(req.destination.join("a")).unwrap(), b"source");
            assert_eq!(req.sources[0].exists(), operation == Operation::Copy);
            let numbered = req.destination.join("a (2)");
            if action == Policy::KeepBoth {
                assert_eq!(fs::read(numbered).unwrap(), b"second");
                assert_eq!(req.sources[1].exists(), operation == Operation::Copy);
            } else {
                assert!(!numbered.exists());
                assert_eq!(fs::read(&req.sources[1]).unwrap(), b"second");
            }
        }
    }
}

#[test]
fn active_target_writer_still_allows_non_destructive_choices() {
    for policy in [
        Policy::Skip,
        Policy::KeepBoth,
        Policy::Ask,
        Policy::Overwrite,
    ] {
        let dir = Temp::new();
        let mut req = dir.request();
        req.policy = policy;
        req.sources.truncate(1);
        let target = req.destination.join("a");
        let _writer = File::options().write(true).open(&target).unwrap();
        let mut asked = false;
        let result = run(&req, &Progress::default(), |c| {
            asked = true;
            assert!(c.protected.is_some());
            Ok(Decision {
                action: Policy::KeepBoth,
                all: false,
            })
        });
        assert_eq!(asked, policy == Policy::Ask);
        assert_eq!(result.is_err(), policy == Policy::Overwrite);
        assert_eq!(fs::read(target).unwrap(), b"unrelated");
        let numbered = req.destination.join("a (2)");
        if matches!(policy, Policy::KeepBoth | Policy::Ask) {
            assert_eq!(fs::read(numbered).unwrap(), b"source");
        } else {
            assert!(!numbered.exists());
        }
    }
}

#[test]
fn overwrite_all_does_not_cover_new_changed_or_replaced_selected_targets() {
    for change in ["new", "changed", "replaced"] {
        let dir = Temp::new();
        let mut req = dir.request();
        req.operation = Operation::Move;
        let second = req.destination.join("b");
        if change == "new" {
            fs::remove_file(&second).unwrap();
        }
        let mut prompts = 0;
        run(&req, &Progress::default(), |c| {
            prompts += 1;
            if prompts == 1 {
                assert!(c.protected.is_none());
                if change == "replaced" {
                    fs::rename(&second, dir.0.join("old"))?;
                }
                fs::write(&second, b"late writer")?;
                Ok(Decision {
                    action: Policy::Overwrite,
                    all: true,
                })
            } else {
                assert!(c.protected.is_some());
                Ok(Decision {
                    action: Policy::Skip,
                    all: false,
                })
            }
        })
        .unwrap();
        assert_eq!(prompts, 2);
        assert_eq!(fs::read(second).unwrap(), b"late writer");
        assert_eq!(fs::read(&req.sources[1]).unwrap(), b"source");
    }
}

#[test]
fn confirmed_replacement_with_named_streams_retires_only_the_old_file() {
    for operation in [Operation::Copy, Operation::Move] {
        let dir = Temp::new();
        let mut req = dir.request();
        req.operation = operation;
        req.sources.truncate(1);
        let previous = dir.0.join("dest/a:old");
        let incoming = dir.0.join("./a:new");
        fs::write(&previous, b"old stream").unwrap();
        fs::write(&incoming, b"new stream").unwrap();
        run(&req, &Progress::default(), |c| {
            assert!(c.protected.is_none());
            Ok(Decision {
                action: Policy::Overwrite,
                all: false,
            })
        })
        .unwrap();
        assert_eq!(fs::read(dir.0.join("dest/a:new")).unwrap(), b"new stream");
        assert!(!previous.try_exists().unwrap());
        assert_eq!(fs::read_dir(&req.destination).unwrap().count(), 2);
    }
}

#[test]
fn overwrite_checks_named_streams_from_consent_to_publication() {
    for operation in [Operation::Copy, Operation::Move] {
        let dir = Temp::new();
        let mut req = dir.request();
        req.operation = operation;
        req.sources.truncate(1);
        let pinned = dir.0.join("dest/a:original");
        let late = dir.0.join("dest/a:late");
        fs::write(&pinned, b"original").unwrap();
        let result = run(&req, &Progress::default(), |c| {
            assert!(c.protected.is_none());
            assert!(fs::write(&pinned, b"modified").is_err());
            fs::write(&late, b"late")?;
            Ok(Decision {
                action: Policy::Overwrite,
                all: false,
            })
        });
        assert!(result.is_err());
        assert_eq!(fs::read(&req.sources[0]).unwrap(), b"source");
        assert_eq!(fs::read(req.destination.join("a")).unwrap(), b"unrelated");
        assert_eq!(fs::read(pinned).unwrap(), b"original");
        assert_eq!(fs::read(late).unwrap(), b"late");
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
        destination: &copy::Destination::open(&target).unwrap(),
        changed: &mut |_| {},
        pending: Vec::new(),
        published: HashSet::new(),
    };
    fs::create_dir(dir.0.join("second")).unwrap();
    fs::write(dir.0.join("second/a"), b"second").unwrap();
    let process = |job: &mut Job<'_, _>, name: &str| {
        let path = copy::checked_root(&dir.0.join(name)).unwrap();
        let (id, meta) = inspect(&path).unwrap();
        job.transfer(&[Root {
            path,
            source: Selected::new(id, &meta),
            target: target_stamp(&target.join("a")).unwrap(),
            files: 1,
            bytes: meta.len(),
        }])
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
    for cause in [
        "cancel",
        "source",
        "target",
        "same bytes",
        "stream",
        "ok",
        "readonly",
    ] {
        let dir = Temp::new();
        let src = dir.0.join("input");
        let target = dir.0.join("dest/input");
        let ads = dir.0.join("input:extra");
        fs::write(&src, b"input").unwrap();
        fs::write(&ads, b"extra").unwrap();
        if cause == "readonly" {
            let mut permissions = src.metadata().unwrap().permissions();
            permissions.set_readonly(true);
            fs::set_permissions(&src, permissions).unwrap();
        }
        let state = Progress::default();
        let source_id = win32::file_id(&src).unwrap();
        let target_id = staged::publish_copy(&src, &target, None, &state, true, false, 5).unwrap();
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
        let result = removal.finish(false, &state);
        if matches!(cause, "ok" | "readonly") {
            result.unwrap();
            assert!(!src.exists());
            assert_eq!(
                target.metadata().unwrap().permissions().readonly(),
                cause == "readonly"
            );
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
        item.finish(false, &Progress::default()).unwrap_err();
        assert_eq!(fs::read(dir.0.join(extra)).unwrap(), b"private");
    }
}

#[test]
fn native_file_names_remain_distinct_in_a_multi_selection() {
    use std::os::windows::ffi::OsStringExt;
    let dir = Temp::new();
    let names = [0xd800, 0xd801].map(|c| dir.0.join(OsString::from_wide(&[0x61, c])));
    for (i, path) in names.iter().enumerate() {
        fs::write(path, [i as u8]).unwrap();
    }
    for verify in [false, true] {
        let dest = dir.0.join(format!("dest-{verify}"));
        fs::create_dir(&dest).unwrap();
        let state = Progress::default();
        if verify {
            let req = Request {
                sources: names.to_vec(),
                destination: dest.clone(),
                operation: Operation::Copy,
                policy: Policy::Refuse,
                verify,
            };
            run(&req, &state, |_| unreachable!()).unwrap();
        } else {
            copy::copy(&names, &dest, &state).unwrap();
        }
        for (i, path) in names.iter().enumerate() {
            assert_eq!(
                fs::read(dest.join(path.file_name().unwrap())).unwrap(),
                [i as u8]
            );
        }
    }
    assert!(copy::Name::of("À.txt".as_ref()) == copy::Name::of("à.TXT".as_ref()));
}

#[test]
fn a_late_collision_in_a_selection_drains_workers_then_resumes_the_resolver() {
    for verify in [false, true] {
        let dir = Temp::new();
        let sources = (0..32)
            .map(|i| dir.0.join(format!("{i}.bin")))
            .collect::<Vec<_>>();
        for (i, path) in sources.iter().enumerate() {
            fs::write(path, [i as u8]).unwrap();
        }
        let req = Request {
            sources,
            destination: dir.0.join("dest"),
            operation: Operation::Copy,
            policy: Policy::Ask,
            verify,
        };
        let state = Progress::default();
        let destination = copy::Destination::open(&req.destination).unwrap();
        if verify {
            fs::write(dir.0.join("1.bin:notes"), b"extra").unwrap();
        }
        let roots = plan(&req, &destination.path, &state, None).unwrap();
        fs::write(req.destination.join("20.bin"), b"existing").unwrap();
        let mut events = HashSet::new();
        let mut job = Job {
            req: &req,
            state: &state,
            policy: req.policy,
            destination: &destination,
            changed: &mut |change| {
                let Change::Published { target, .. } = change else {
                    unreachable!()
                };
                assert!(target.exists());
                assert!(events.insert(target.to_owned()));
            },
            ask: |c: &Conflict| {
                assert!(c.target.ends_with("20.bin"));
                assert_eq!(state.files.load(Relaxed), 20);
                Ok(Decision {
                    action: Policy::Skip,
                    all: false,
                })
            },
            pending: Vec::new(),
            published: HashSet::new(),
        };
        if verify {
            std::thread::scope(|scope| {
                let mut pool = parallel::Pool::new(scope, &state);
                pool.enable();
                job.walk(&roots, &mut pool).unwrap();
            });
            assert_eq!(
                fs::read(req.destination.join("1.bin:notes")).unwrap(),
                b"extra"
            );
            assert_eq!(state.verifying.load(Relaxed), 0);
        } else {
            let submitted = job.batch(&roots).unwrap();
            assert_eq!(submitted, 20);
            job.transfer(&roots[submitted..]).unwrap();
        }
        assert_eq!(state.byte_counts(), (31, 0));
        assert_eq!(state.skipped.load(Relaxed), 1);
        assert_eq!(events.len(), 31);
        for i in 0..32 {
            let data = fs::read(req.destination.join(format!("{i}.bin"))).unwrap();
            if i == 20 {
                assert_eq!(data, b"existing");
            } else {
                assert_eq!(data, [i]);
            }
        }
    }
}

#[test]
fn a_racing_target_stops_verified_workers_without_removing_sources() -> io::Result<()> {
    let dir = Temp::new();
    let req = Request {
        sources: (0..copy::BATCH_MIN)
            .map(|i| dir.0.join(format!("{i}.bin")))
            .collect(),
        destination: dir.0.join("dest"),
        operation: Operation::Move,
        policy: Policy::Refuse,
        verify: true,
    };
    for path in &req.sources {
        fs::write(path, b"source")?;
    }
    let state = Progress::default();
    let destination = copy::Destination::open(&req.destination)?;
    let roots = plan(&req, &destination.path, &state, None)?;
    let mut job = Job {
        req: &req,
        state: &state,
        policy: req.policy,
        destination: &destination,
        ask: |_: &Conflict| unreachable!(),
        changed: &mut |_| {},
        pending: Vec::new(),
        published: HashSet::new(),
    };
    let winner = req.destination.join("0.bin");
    std::thread::scope(|scope| -> io::Result<()> {
        let mut pool = parallel::Pool::new(scope, &state);
        for root in roots {
            let target = destination.path.join(root.path.file_name().unwrap());
            assert!(pool.pin(&job, &root.path, &target)?);
            pool.push(&mut job, root.path, target, root.source, true)?;
        }
        fs::write(&winner, b"other")?;
        assert_eq!(
            pool.drain(&mut job).unwrap_err().kind(),
            ErrorKind::AlreadyExists
        );
        Ok(())
    })?;
    assert_eq!(fs::read(winner)?, b"other");
    assert_eq!(state.verifying.load(Relaxed), 0);
    assert_eq!(state.current_bytes.load(Relaxed), 0);
    assert_eq!(
        fs::read_dir(&req.destination)?.count(),
        job.pending.len() + 1
    );
    for path in &req.sources {
        assert_eq!(fs::read(path)?, b"source");
    }
    Ok(())
}

#[test]
fn parallel_removal_keeps_a_changed_source_and_leaves_linked_sources_serial() -> io::Result<()> {
    let dir = Temp::new();
    let mut files = Vec::new();
    for i in 0..copy::BATCH_MIN {
        let source = dir.0.join(format!("{i}.bin"));
        let target = dir.0.join("dest").join(format!("{i}.bin"));
        fs::write(&source, b"source")?;
        fs::write(&target, if i == 3 { b"broken" } else { b"source" })?;
        files.push(staged::Removal::new(
            &source,
            win32::file_id(&source)?,
            &target,
            win32::file_id(&target)?,
            false,
        ));
    }
    assert!(parallel::independent(&files));
    let mut removed = 0;
    let error = parallel::remove(&files, &Progress::default(), |_, _| removed += 1).unwrap_err();
    assert!(error.to_string().contains("3.bin"), "{error}");
    assert!(files[3].source.exists());
    let left = files.iter().filter(|file| file.source.exists()).count();
    assert_eq!(left + removed, files.len());

    let first = &files[3];
    files.push(staged::Removal::new(
        &first.source,
        win32::file_id(&first.source)?,
        &first.target,
        win32::file_id(&first.target)?,
        false,
    ));
    assert!(!parallel::independent(&files));
    Ok(())
}

#[test]
fn a_locked_file_does_not_stop_the_rest_of_a_copy() -> io::Result<()> {
    const COUNT: usize = 40;
    for (selected, merge, verify) in [
        (false, true, false),
        (false, false, true),
        (true, false, false),
        (true, false, true),
    ] {
        let dir = Temp::new();
        let tree = dir.0.join("tree");
        fs::create_dir(&tree)?;
        let files: Vec<_> = (0..COUNT).map(|i| tree.join(format!("{i:02}"))).collect();
        for file in &files {
            fs::write(file, b"content")?;
        }
        let dest = dir.0.join("dest");
        let output = if selected {
            dest.clone()
        } else {
            dest.join("tree")
        };
        if merge {
            fs::create_dir(&output)?;
            fs::write(output.join("05"), b"previous")?;
        }
        let lock = File::options().read(true).share_mode(0).open(&files[5])?;
        let req = Request {
            sources: if selected { files } else { vec![tree] },
            destination: dest,
            operation: Operation::Copy,
            policy: if merge {
                Policy::Overwrite
            } else {
                Policy::Refuse
            },
            verify,
        };
        let state = Progress::default();
        let error = run(&req, &state, |_| panic!()).unwrap_err();
        drop(lock);
        assert!(error.to_string().contains("05"), "{error}");
        assert_eq!(state.failed.load(Relaxed), 1, "{error}");
        assert_eq!(state.files.load(Relaxed), COUNT as u64 - 1, "{error}");
        assert_eq!(state.retry.lock().unwrap().len(), 1);
        assert_eq!(state.verified_bytes.load(Relaxed) != 0, verify);
        assert_eq!(
            fs::read_dir(&output)?.count(),
            COUNT - usize::from(!merge),
            "{error}"
        );
        if merge {
            assert_eq!(fs::read(output.join("05"))?, b"previous");
        }
    }
    Ok(())
}

#[test]
fn a_locked_source_is_kept_while_the_other_moved_sources_are_removed() -> io::Result<()> {
    let dir = Temp::new();
    let mut files = Vec::new();
    for i in 0..copy::BATCH_MIN {
        let source = dir.0.join(format!("{i}.bin"));
        let target = dir.0.join("dest").join(format!("{i}.bin"));
        fs::write(&source, b"source")?;
        fs::write(&target, b"source")?;
        files.push(staged::Removal::new(
            &source,
            win32::file_id(&source)?,
            &target,
            win32::file_id(&target)?,
            false,
        ));
    }
    let _lock = File::options()
        .read(true)
        .share_mode(FILE_SHARE_READ)
        .open(&files[3].source)?;
    let state = Progress::default();
    let mut removed = 0;
    parallel::remove(&files, &state, |_, done| removed += usize::from(done))?;
    assert_eq!(removed, files.len() - 1);
    assert!(files[3].source.exists());
    assert!(
        state
            .report(Ok(()))
            .unwrap_err()
            .to_string()
            .contains("3.bin")
    );
    Ok(())
}

#[test]
fn a_parent_that_cannot_be_pinned_does_not_stop_an_unverified_copy() -> io::Result<()> {
    use windows_sys::Win32::Storage::FileSystem::DELETE;

    for merge in [true, false] {
        let dir = Temp::new();
        let gate = dir.0.join("gate");
        let tree = gate.join("tree");
        fs::create_dir_all(&tree)?;
        let files: Vec<_> = (0..20).map(|i| tree.join(format!("{i:02}"))).collect();
        for file in &files {
            fs::write(file, b"content")?;
        }
        let dest = dir.0.join("dest");
        let output = if merge {
            dest.join("tree")
        } else {
            dest.clone()
        };
        if merge {
            fs::create_dir(&output)?;
        }
        let _held = File::options()
            .access_mode(DELETE)
            .custom_flags(FILE_FLAG_BACKUP_SEMANTICS)
            .open(&gate)?;
        assert!(copy::pin_destination(&gate).is_err());
        let req = Request {
            sources: if merge { vec![tree] } else { files },
            destination: dest,
            operation: Operation::Copy,
            policy: Policy::Overwrite,
            verify: false,
        };
        run(&req, &Progress::default(), |_| panic!())?;
        assert_eq!(fs::read_dir(output)?.count(), 20);
    }
    Ok(())
}
