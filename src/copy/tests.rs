use super::*;

pub(super) fn with_paths(test: impl FnOnce(&Path, &Path)) {
    let root = std::env::temp_dir().join(format!(
        "blink-engine-{:016x}",
        RandomState::new().hash_one(std::process::id())
    ));
    fs::create_dir(&root).unwrap();
    let source = root.join("file.bin");
    let dest = root.join("dest");
    fs::create_dir(&dest).unwrap();
    fs::write(&source, b"original").unwrap();
    test(&source, &dest);
    fs::remove_dir_all(root).unwrap();
}

pub(super) fn small_files(source: &Path, count: usize) -> PathBuf {
    let folder = source.with_file_name("batch");
    fs::create_dir(&folder).unwrap();
    let mut block = [0u8; 4096];
    for index in 0..count {
        block[..8].copy_from_slice(&(index as u64).to_le_bytes());
        fs::write(folder.join(format!("{index:04}.bin")), block).unwrap();
    }
    folder
}

#[test]
fn pipeline_copies_a_mixed_tree_and_counts_each_file_once() {
    with_paths(|source, dest| {
        let count = 600 + pipeline::QUEUE_DEPTH;
        let folder = small_files(source, count);
        let large = vec![0x5a; 64 * 1024 + 1];
        fs::write(folder.join("large.bin"), &large).unwrap();
        fs::write(folder.join("empty.bin"), []).unwrap();
        let nested = folder.join("nested");
        let nested_count = pipeline::QUEUE_DEPTH + 5;
        fs::create_dir(&nested).unwrap();
        for index in 0..nested_count {
            fs::write(
                nested.join(format!("{index:04}.bin")),
                (index as u64).to_le_bytes(),
            )
            .unwrap();
        }
        fs::write(nested.join("0016.bin:details"), b"metadata").unwrap();
        let readonly = nested.join("0016.bin");
        let mut permissions = readonly.metadata().unwrap().permissions();
        permissions.set_readonly(true);
        fs::set_permissions(readonly, permissions).unwrap();

        let state = Progress::default();
        copy_with_policy(std::slice::from_ref(&folder), dest, &state, |_| true).unwrap();
        let output = dest.join("batch");
        assert_eq!(fs::read_dir(&output).unwrap().count(), count + 3);
        for index in 0..count {
            let name = format!("{index:04}.bin");
            assert_eq!(
                fs::read(output.join(&name)).unwrap(),
                fs::read(folder.join(name)).unwrap()
            );
        }
        assert_eq!(fs::read(output.join("large.bin")).unwrap(), large);
        assert!(fs::read(output.join("empty.bin")).unwrap().is_empty());
        let copied = output.join("nested");
        assert_eq!(fs::read_dir(&copied).unwrap().count(), nested_count);
        for index in 0..nested_count {
            assert_eq!(
                fs::read(copied.join(format!("{index:04}.bin"))).unwrap(),
                (index as u64).to_le_bytes()
            );
        }
        for dir in [&nested, &copied] {
            assert!(
                dir.join("0016.bin")
                    .metadata()
                    .unwrap()
                    .permissions()
                    .readonly()
            );
            assert_eq!(fs::read(dir.join("0016.bin:details")).unwrap(), b"metadata");
        }
        assert_eq!(state.files.load(Relaxed), (count + nested_count + 2) as u64);
        assert_eq!(
            state.bytes.load(Relaxed),
            (count * 4096 + large.len() + nested_count * 8) as u64
        );
        assert_eq!(state.current_bytes.load(Relaxed), 0);
    });
}

#[test]
fn locked_pipeline_member_reports_the_cause_and_only_counts_committed_files() {
    use windows_sys::Win32::Foundation::ERROR_SHARING_VIOLATION;

    with_paths(|source, dest| {
        let folder = small_files(source, 64);
        let locked = folder.join("0032.bin");
        let lock = OpenOptions::new()
            .read(true)
            .share_mode(0)
            .open(&locked)
            .unwrap();
        let state = Progress::default();
        let error =
            copy_with_policy(std::slice::from_ref(&folder), dest, &state, |_| true).unwrap_err();
        drop(lock);
        assert_eq!(
            error.kind(),
            Error::from_raw_os_error(ERROR_SHARING_VIOLATION as i32).kind(),
            "{error}"
        );
        assert!(error.to_string().contains("0032.bin"), "{error}");
        let output = dest.join("batch");
        assert!(!output.join("0032.bin").exists());
        assert_eq!(fs::read_dir(output).unwrap().count(), 63);
        assert_eq!(fs::read_dir(dest).unwrap().count(), 1);
        assert_eq!(state.files.load(Relaxed), 63);
        assert_eq!(state.bytes.load(Relaxed), 63 * 4096);
        assert_eq!(state.current_bytes.load(Relaxed), 0);
        assert_eq!(state.failed.load(Relaxed), 1);
    });
}

#[test]
fn cancelling_a_folder_publishes_only_complete_files() {
    with_paths(|source, dest| {
        let folder = source.with_extension("large");
        fs::create_dir(&folder).unwrap();
        let data = vec![7; 8 << 20];
        for i in 0..32 {
            fs::write(folder.join(i.to_string()), &data).unwrap();
        }
        let state = Progress::default();
        let error = thread::scope(|scope| {
            let copying = scope
                .spawn(|| copy_with_policy(std::slice::from_ref(&folder), dest, &state, |_| true));
            while !copying.is_finished()
                && (state.files.load(Relaxed) < 2 || state.current_bytes.load(Relaxed) == 0)
            {
                thread::yield_now();
            }
            state.cancel();
            copying.join().unwrap().unwrap_err()
        });
        assert_eq!(error.kind(), ErrorKind::Interrupted, "{error}");
        let files: Vec<_> = fs::read_dir(dest.join(folder.file_name().unwrap()))
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .collect();
        assert!(files.len() < 32);
        assert_eq!(files.len() as u64, state.files.load(Relaxed));
        assert!(files.iter().all(|file| fs::read(file).unwrap() == data));
        assert_eq!(fs::read_dir(dest).unwrap().count(), 1);
    });
}

fn planned_files(source: &Path, dest: &Path, state: &Progress) -> Vec<Item> {
    let count = pipeline::QUEUE_DEPTH * 3;
    let folder = small_files(source, count);
    let sources: Vec<_> = (0..count)
        .map(|i| folder.join(format!("{i:04}.bin")))
        .collect();
    plan(&sources, dest, state).unwrap()
}

#[test]
fn late_conflict_in_pipeline_preserves_the_winner_and_removes_staging() {
    with_paths(|source, dest| {
        let state = Progress::default();
        let items = planned_files(source, dest, &state);
        let winner = items[16].target.clone();
        let original = items[16].source.clone();
        let before = fs::read(&original).unwrap();
        fs::write(&winner, b"keep").unwrap();
        let error = pipeline::run_test(items, &state, true).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::AlreadyExists, "{error}");
        assert_eq!(fs::read(winner).unwrap(), b"keep");
        assert_eq!(fs::read(original).unwrap(), before);
        let committed = state.files.load(Relaxed);
        assert_eq!(fs::read_dir(dest).unwrap().count() as u64, committed + 1);
        assert_eq!(state.bytes.load(Relaxed), committed * 4096);
        assert_eq!(state.current_bytes.load(Relaxed), 0);
    });
}

#[test]
fn cancelling_after_planning_does_not_stage_any_files() {
    with_paths(|source, dest| {
        let state = Progress::default();
        let items = planned_files(source, dest, &state);
        state.cancelled.store(true, Relaxed);
        let error = pipeline::run_test(items, &state, true).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::Interrupted);
        assert_eq!(fs::read_dir(dest).unwrap().count(), 0);
        assert_eq!(state.files.load(Relaxed), 0);
        assert_eq!(state.bytes.load(Relaxed), 0);
        assert_eq!(state.current_bytes.load(Relaxed), 0);
    });
}

#[test]
fn unknown_rename_result_keeps_the_file_under_either_name() {
    for published in [false, true] {
        with_paths(|source, dest| {
            let temp = dest.join("retained.part");
            let target = dest.join("final.bin");
            let file = win32::copy_new(source, &temp, &Progress::default(), true).unwrap();
            if published {
                win32::publish_new(&file, &target).unwrap();
            }
            let unknown = win32::RenameError::Unconfirmed(Error::other("wait failed"));
            let err = finish_publication(Err(unknown), &file, &temp, &target).unwrap_err();
            drop(file);
            assert!(err.to_string().contains("retained.part"));
            assert!(err.to_string().contains("final.bin"));
            let saved = if published { target } else { temp };
            assert_eq!(fs::read(saved).unwrap(), b"original");
            assert_eq!(fs::read(source).unwrap(), b"original");
        });
    }
}

#[test]
fn finishing_a_file_keeps_other_workers_in_flight_bytes() {
    with_paths(|source, dest| {
        let state = Progress::default();
        state.current_bytes.store(123, Relaxed);
        let item = Item::new(
            source.to_owned(),
            dest.join("out"),
            &source.metadata().unwrap(),
        );
        copy_file(&item, 8, Some(&peek(source).unwrap().0), &state, true).unwrap();
        assert_eq!(state.current_bytes.load(Relaxed), 123);
        assert_eq!(state.bytes.load(Relaxed), 8);
        assert_eq!(state.files.load(Relaxed), 1);
    });
}

#[test]
fn copies_mixed_selection_and_counts_committed_files() {
    with_paths(|source, dest| {
        let folder = source.with_file_name("folder");
        fs::create_dir(&folder).unwrap();
        fs::write(folder.join("nested"), b"test").unwrap();
        let progress = Progress::default();
        copy(&[source.to_owned(), folder], dest, &progress).unwrap();
        assert_eq!(fs::read(dest.join("file.bin")).unwrap(), b"original");
        assert_eq!(fs::read(dest.join("folder/nested")).unwrap(), b"test");
        assert_eq!(progress.bytes.load(Relaxed), 12);
        assert_eq!(progress.files.load(Relaxed), 2);
    });
}

#[test]
fn validates_the_whole_selection_before_writing() {
    with_paths(|source, dest| {
        let progress = Progress::default();
        let missing = dest.join("absent");
        let error = copy(&[source.to_owned(), missing], dest, &progress).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::NotFound);
        let duplicate = [source.to_owned(), source.to_owned()];
        let error = copy(&duplicate, dest, &progress).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::AlreadyExists);
        assert_eq!(fs::read_dir(dest).unwrap().count(), 0);
    });
}

#[test]
fn cancelling_in_copyfile2_leaves_no_partial_file() {
    with_paths(|source, dest| {
        let progress = Progress::default();
        progress.cancelled.store(true, Relaxed);
        let partial = dest.join("cancel.part");
        // Bypass preflight cancellation to exercise the actual Win32 callback.
        let error = win32::copy_new(source, &partial, &progress, true).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::Interrupted);
        assert!(!partial.try_exists().unwrap());
        assert_eq!(fs::read(source).unwrap(), b"original");
    });
}

#[test]
fn refuses_a_source_that_is_open_for_writing_or_was_replaced() {
    with_paths(|source, dest| {
        let progress = Progress::default();
        let writer = OpenOptions::new().write(true).open(source).unwrap();
        copy(&[source.to_owned()], dest, &progress).unwrap_err();
        drop(writer);
        let item = Item::new(
            source.to_owned(),
            dest.join("out"),
            &source.metadata().unwrap(),
        );
        let (selected, _) = peek(source).unwrap();
        fs::rename(source, source.with_extension("old")).unwrap();
        fs::write(source, b"replaced").unwrap();
        let error = copy_file(&item, 8, Some(&selected), &progress, true).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::InvalidData, "{error}");
        let other = peek(&source.with_extension("old")).unwrap().0;
        let temp = dest.join("swap.part");
        let error = win32::copy_pending(source, &temp, &progress, false, 8, Some(other))
            .err()
            .unwrap();
        assert_eq!(error.kind(), ErrorKind::InvalidData, "{error}");
        assert_eq!(fs::read_dir(dest).unwrap().count(), 0);
    });
}

#[test]
fn never_replaces_an_existing_temporary_name() {
    with_paths(|source, dest| {
        let temp = dest.join("occupied.part");
        fs::write(&temp, b"keep me").unwrap();
        let error = win32::copy_new(source, &temp, &Progress::default(), true).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::AlreadyExists);
        assert_eq!(fs::read(temp).unwrap(), b"keep me");
    });
}

#[test]
fn a_late_conflict_preserves_both_files_and_cleans_up_staging() {
    for readonly in [false, true] {
        with_paths(|source, dest| {
            if readonly {
                let mut permissions = source.metadata().unwrap().permissions();
                permissions.set_readonly(true);
                fs::set_permissions(source, permissions).unwrap();
            }
            let progress = Progress::default();
            let item = plan(&[source.to_owned()], dest, &progress)
                .unwrap()
                .pop()
                .unwrap();
            fs::write(&item.target, b"winner").unwrap();
            let error =
                copy_file(&item, 8, Some(&peek(source).unwrap().0), &progress, true).unwrap_err();
            assert_eq!(error.kind(), ErrorKind::AlreadyExists, "{error}");
            assert_eq!(fs::read_dir(dest).unwrap().count(), 1, "{error}");
            assert_eq!(
                source.metadata().unwrap().permissions().readonly(),
                readonly
            );
            assert_eq!(fs::read(source).unwrap(), b"original");
            assert_eq!(fs::read(&item.target).unwrap(), b"winner");
            assert_eq!(progress.files.load(Relaxed), 0);
        });
    }
}

#[test]
fn a_failed_response_after_a_real_rename_never_deletes_the_published_file() {
    with_paths(|source, dest| {
        let temp = dest.join("owned.part");
        let target = dest.join("published.bin");
        let file = win32::copy_new(source, &temp, &Progress::default(), false).unwrap();
        win32::publish_absolute(&file, &target).unwrap();
        let failure = win32::RenameError::Failed(Error::other("late API error"));
        let error = finish_publication(Err(failure), &file, &temp, &target).unwrap_err();
        drop(file);
        assert!(error.to_string().contains("owned.part"));
        assert_eq!(fs::read(&target).unwrap(), b"original");
        assert_eq!(fs::read(source).unwrap(), b"original");
    });
}
