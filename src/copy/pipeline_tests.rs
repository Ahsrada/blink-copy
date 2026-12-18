use super::*;
use crate::copy::tests::{small_files, with_paths};

fn entries(folder: &Path, dest: &Path, n: usize) -> Vec<Item> {
    let paths: Vec<_> = (0..n).map(|i| folder.join(format!("{i:04}.bin"))).collect();
    plan(&paths, dest, &Progress::default()).unwrap()
}

#[test]
fn full_queue_pins_sources_then_cancellation_releases_every_handle() {
    check_full_queue(&mut []);
    check_full_queue(&mut vec![0; SMALL_LIMIT as usize]);
}

fn check_full_queue(buffer: &mut [u8]) {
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
            let file = prepare(item, buffer, &Progress::default()).unwrap();
            if i == 0 && !buffer.is_empty() {
                assert!(buffer.iter().all(|&b| b == 0xab));
            }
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
fn pool_survives_group_barriers_with_and_without_prefetch() {
    for (limits, prefetch) in [
        (Limits::PARALLEL, false),
        (Limits::PARALLEL, true),
        (Limits::USB, false),
        (
            Limits {
                workers: 8,
                copies: 2,
            },
            false,
        ),
        (Limits::SERIAL, false),
    ] {
        with_paths(|source, dest| {
            let progress = Progress::default();
            let folder = small_files(source, START_AT * 3);
            let mut items = entries(&folder, dest, START_AT * 3).into_iter();
            thread::scope(|scope| {
                let mut pipeline = Pipeline::new(scope, &progress, true, limits, prefetch);
                let mut address = None;
                for _ in 0..3 {
                    for item in items.by_ref().take(START_AT) {
                        pipeline.push(item).unwrap();
                    }
                    pipeline.flush().unwrap();
                    assert_eq!(pipeline.starts, 1);
                    assert_eq!(
                        pipeline.buffer.len(),
                        if prefetch { SMALL_LIMIT as usize } else { 0 }
                    );
                    if !prefetch {
                        assert_eq!(pipeline.buffer.capacity(), 0);
                    }
                    assert_eq!(
                        *address.get_or_insert(pipeline.buffer.as_ptr()),
                        pipeline.buffer.as_ptr()
                    );
                }
                pipeline.finish(Ok(())).unwrap();
            });
            assert_eq!(progress.files.load(Relaxed), (START_AT * 3) as u64);
        });
    }
}

#[test]
fn cancellation_while_waiting_for_a_copy_slot_releases_the_source() {
    use std::time::{Duration, Instant};

    with_paths(|source, dest| {
        let item = plan(&[source.to_owned()], dest, &Progress::default())
            .unwrap()
            .pop()
            .unwrap();
        let (errors, result) = mpsc::channel();
        let mut task = (
            prepare(item, &mut [], &Progress::default()).unwrap(),
            errors,
        );
        let slots = Arc::new(slots::Slots::new(1));
        let busy = slots.acquire();
        let waiting = Arc::clone(&slots);
        let progress = Arc::new(Progress::default());
        let state = Arc::clone(&progress);
        let (send, jobs) = mpsc::sync_channel(0);
        let (done, finished) = mpsc::channel();
        let worker = thread::spawn(move || {
            let stopped = AtomicBool::new(false);
            work(&Mutex::new(jobs), &stopped, &state, true, Some(&waiting));
            done.send(stopped.load(Relaxed)).unwrap();
        });

        // A zero-capacity send succeeds only once the worker takes this job.
        let timeout = Duration::from_secs(5);
        let deadline = Instant::now() + timeout;
        loop {
            match send.try_send(task) {
                Ok(()) => break,
                Err(mpsc::TrySendError::Full(job)) if Instant::now() < deadline => {
                    task = job;
                    thread::yield_now();
                }
                Err(_) => panic!("worker did not receive the pinned source"),
            }
        }
        drop(send);
        assert!(File::options().write(true).open(source).is_err());
        assert_eq!(finished.try_recv(), Err(mpsc::TryRecvError::Empty));
        progress.cancelled.store(true, Relaxed);
        drop(busy);
        assert!(finished.recv_timeout(timeout).unwrap());
        worker.join().unwrap();
        assert_eq!(result.try_recv().unwrap().kind(), ErrorKind::Interrupted);
        assert_eq!(progress.files.load(Relaxed), 0);
        assert_eq!(progress.bytes.load(Relaxed), 0);
        assert_eq!(progress.current_bytes.load(Relaxed), 0);
        assert_eq!(fs::read_dir(dest).unwrap().count(), 0);
        File::options().write(true).open(source).unwrap();
        assert_eq!(fs::read(source).unwrap(), b"original");
    });
}
