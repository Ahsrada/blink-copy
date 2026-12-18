//! Probe the small-file NTFS path, including the final releases of both handles.
use super::*;
use crate::common::{Manifest, SMALL_COUNT};
use crate::slots::Slots;
use std::sync::{Arc, mpsc};

const SWEEP: &[(usize, usize)] = &[
    (8, 8),
    (16, 4),
    (32, 32),
    (4, 4),
    (16, 16),
    (8, 2),
    (32, 8),
    (16, 8),
    (8, 4),
    (32, 4),
];

pub(super) fn probe(mut args: impl Iterator<Item = String>) -> Result<()> {
    let mut configurations = Vec::new();
    let count = if let Some(n) = args.next() {
        for pair in args {
            let (w, c) = pair.split_once('/').ok_or("expected workers/copies")?;
            configurations.push((w.parse()?, c.parse()?));
        }
        n.parse()?
    } else {
        configurations.extend_from_slice(SWEEP);
        configurations.extend(SWEEP.iter().rev().copied());
        1024
    };
    if !(16..=SMALL_COUNT).contains(&count)
        || !(1..=32).contains(&configurations.len())
        || configurations
            .iter()
            .any(|&(w, c)| w > 32 || c == 0 || c > w)
    {
        return Err(
            "stages.exe usb [16..10000 workers/copies ...] (1 <= copies <= workers <= 32)".into(),
        );
    }
    let base = Path::new(r"F:\test");
    check_dir(base)?;
    let stamp = SystemTime::now().duration_since(UNIX_EPOCH)?.as_nanos();
    let root = base.join(format!("blink-usb-{stamp}"));
    fs::create_dir(&root)?;
    eprintln!("{}  preparing {count} files", root.display());
    let src = root.join("source");
    let manifest = create_source(&src, count, SMALL_BYTES)?;
    let clean = |dir: &Path| -> Result<()> {
        check_dir(base)?;
        check_dir(&root)?;
        check_dir(dir)?;
        for name in manifest.files.keys() {
            fs::remove_file(dir.join(name))?;
        }
        fs::remove_dir(dir)?;
        Ok(())
    };
    println!(
        "position,files,workers,copy_limit,wall_ms,files_sec,peak_copies,retained,wait_us,copy_us,rename_us,target_close_us,target_p50_us,target_p95_us,target_p99_us,target_max_us,source_close_us,source_p50_us,source_p95_us,source_p99_us,source_max_us,target_busy_workers,source_busy_workers,blake3"
    );
    let mut rows = Vec::with_capacity(configurations.len());
    for (index, (workers, limit)) in configurations.into_iter().enumerate() {
        check_dir(base)?;
        check_dir(&root)?;
        check_dir(&src)?;
        let dest = root.join(format!("run-{index}"));
        fs::create_dir(&dest)?;
        let row = measure(&src, &dest, &manifest, workers, limit)?;
        verify(&dest, &manifest)?;
        eprintln!("{}  {workers}/{limit} target OK", index + 1);
        rows.push(row);
        clean(&dest)?;
    }
    verify(&src, &manifest)?;
    for (index, row) in rows.iter().enumerate() {
        println!("{},{row},ok", index + 1);
    }
    clean(&src)?;
    fs::remove_dir(&root)?;
    eprintln!("source OK, cleaned {}", root.display());
    Ok(())
}

fn measure(
    src: &Path,
    dest: &Path,
    manifest: &Manifest,
    workers: usize,
    limit: usize,
) -> Result<String> {
    let count = manifest.files.len();
    let slots = Slots::new(limit);
    let active = AtomicUsize::new(0);
    let peak = AtomicUsize::new(0);
    let retained = AtomicUsize::new(0);
    let progress = copy::Progress::default();
    let (send, recv) = mpsc::sync_channel::<(std::path::PathBuf, fs::File)>(32);
    let jobs = Arc::new(Mutex::new(recv));
    let start = Instant::now();
    let samples = thread::scope(|s| -> Result<_> {
        let mut handles = Vec::new();
        for _ in 0..workers {
            let jobs = Arc::clone(&jobs);
            let (slots, active, peak, progress, retained) =
                (&slots, &active, &peak, &progress, &retained);
            handles.push(s.spawn(move || -> Result<Vec<[u128; 5]>> {
                let mut samples = Vec::with_capacity(count.div_ceil(workers));
                loop {
                    let next = jobs.lock().unwrap().recv();
                    let Ok((source, guard)) = next else { break };
                    let target = dest.join(source.file_name().unwrap());
                    let temp = dest.join(format!(
                        ".blink-{:016x}.part",
                        RandomState::new().hash_one(&source)
                    ));
                    let t0 = Instant::now();
                    let permit = (limit < workers).then(|| slots.acquire());
                    let t1 = Instant::now();
                    peak.fetch_max(active.fetch_add(1, Relaxed) + 1, Relaxed);
                    let result = win32::acquire(&source, &temp, progress, true);
                    active.fetch_sub(1, Relaxed);
                    let t2 = Instant::now();
                    drop(permit);
                    let (staged, kept, _) = result?;
                    let t3 = Instant::now();
                    win32::leaf(&staged, &target)?;
                    let t4 = Instant::now();
                    drop(staged);
                    let t5 = Instant::now();
                    drop(guard);
                    let t6 = Instant::now();
                    samples
                        .push([t1 - t0, t2 - t1, t4 - t3, t5 - t4, t6 - t5].map(|d| d.as_nanos()));
                    retained.fetch_add(usize::from(kept), Relaxed);
                }
                Ok(samples)
            }));
        }
        drop(jobs);
        for name in manifest.files.keys() {
            let source = src.join(name);
            let guard = copy::pin_file(&source)?;
            send.send((source, guard)).map_err(|_| "worker stopped")?;
        }
        drop(send);
        let mut all = Vec::with_capacity(count);
        for h in handles {
            all.extend(h.join().map_err(|_| "worker panicked")??);
        }
        Ok(all)
    })?;
    let elapsed = start.elapsed().as_secs_f64();
    assert_eq!(samples.len(), count);
    let peak = peak.load(Relaxed);
    assert!(peak <= limit);
    let kept = retained.load(Relaxed);
    let mean = |i: usize| samples.iter().map(|s| s[i]).sum::<u128>() as f64 / count as f64 / 1000.;
    let stats = |i: usize| {
        let mut values: Vec<_> = samples.iter().map(|s| s[i]).collect();
        values.sort_unstable();
        let q = |p: usize| values[(count * p).div_ceil(100) - 1] as f64 / 1000.;
        format!(
            "{:.2},{:.2},{:.2},{:.2},{:.2}",
            mean(i),
            q(50),
            q(95),
            q(99),
            q(100)
        )
    };
    let busy = |i| mean(i) * count as f64 / (elapsed * 1e6);
    Ok(format!(
        "{count},{workers},{limit},{:.3},{:.2},{peak},{kept},{:.2},{:.2},{:.2},{},{},{:.3},{:.3}",
        elapsed * 1000.,
        count as f64 / elapsed,
        mean(0),
        mean(1),
        mean(2),
        stats(3),
        stats(4),
        busy(3),
        busy(4)
    ))
}
