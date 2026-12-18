use super::*;
use crate::copy::tests::{small_files, with_paths};

fn entries(folder: &Path, dest: &Path, n: usize) -> Vec<Item> {
    let paths: Vec<_> = (0..n).map(|i| folder.join(format!("{i:04}.bin"))).collect();
    plan(&paths, dest, &Progress::default()).unwrap()
}

#[test]
fn full_queue_pins_sources_then_cancellation_releases_every_handle() {
    with_paths(|source, dest| {
        let folder = small_files(source, QUEUE_DEPTH + 1);
        let first = folder.join("0000.bin");
        fs::write(&first, vec![0xab; SMALL_LIMIT as usize]).unwrap();
        let progress = Progress::default();
        let (send, jobs) = mpsc::sync_channel(QUEUE_DEPTH);
        let (errors, receive) = mpsc::channel();
        for (i, item) in entries(&folder, dest, QUEUE_DEPTH + 1)
            .into_iter()
            .enumerate()
        {
            let file = prepare(item, &progress).unwrap();
            let result = send.try_send((file, errors.clone()));
            if i == QUEUE_DEPTH {
                assert!(matches!(result, Err(mpsc::TrySendError::Full(_))));
            } else {
                assert!(result.is_ok());
            }
        }
        assert!(File::options().write(true).open(&first).is_err());
        assert!(fs::rename(&first, folder.join("other")).is_err());
        drop((send, errors));
        progress.cancelled.store(true, Relaxed);
        work(
            &Mutex::new(jobs),
            &AtomicBool::new(false),
            &progress,
            true,
            None,
        );
        assert_eq!(receive.recv().unwrap().kind(), ErrorKind::Interrupted);
        assert!(receive.recv().is_err());
        assert_eq!(progress.files.load(Relaxed), 0);
        assert_eq!(fs::read_dir(dest).unwrap().count(), 0);
        for entry in fs::read_dir(&folder).unwrap() {
            File::options()
                .write(true)
                .open(entry.unwrap().path())
                .unwrap();
        }
        fs::rename(&first, folder.join("other")).unwrap();
    });
}

#[test]
fn pool_survives_group_barriers() {
    for workers in [8, 32, 1] {
        with_paths(|source, dest| {
            let progress = Progress::default();
            let folder = small_files(source, BATCH_MIN * 3);
            let mut items = entries(&folder, dest, BATCH_MIN * 3).into_iter();
            thread::scope(|scope| {
                let mut pipeline = Pipeline::new(scope, &progress, true, workers);
                for _ in 0..3 {
                    for item in items.by_ref().take(BATCH_MIN) {
                        pipeline.push(item).unwrap();
                    }
                    pipeline.flush().unwrap();
                    assert_eq!(pipeline.starts, 1);
                }
                pipeline.finish(Ok(())).unwrap();
            });
            assert_eq!(progress.files.load(Relaxed), (BATCH_MIN * 3) as u64);
        });
    }
}

#[test]
fn cleanup_errors_take_priority_over_cancellation_in_either_order() {
    let progress = Progress::default();
    thread::scope(|scope| {
        for cleanup_first in [false, true] {
            let mut pipe = Pipeline::new(scope, &progress, true, 1);
            let (tx, rx) = mpsc::channel();
            let mut errors = [
                Error::new(ErrorKind::Interrupted, "cancelled"),
                Error::other("cleanup failed"),
            ];
            if cleanup_first {
                errors.reverse();
            }
            for e in errors {
                tx.send(e).unwrap();
            }
            pipe.group = Some((tx, rx));
            let e = pipe.drain(None).unwrap_err();
            assert_eq!(e.kind(), ErrorKind::Other);
            assert!(
                e.to_string().contains("cleanup failed") && e.to_string().contains("cancelled")
            );
        }
    });
}
