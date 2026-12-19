//! Small independent phase probe. Uses exclusively created test directories only.
#![cfg(not(test))]
#[allow(dead_code)]
#[path = "../src/cloud.rs"]
mod cloud;
#[path = "stages/slots.rs"]
mod slots;
#[allow(dead_code)]
#[path = "../src/storage.rs"]
mod storage;
#[allow(dead_code)]
mod copy {
    include!("../src/copy.rs");
    pub fn pin_file(path: &Path) -> io::Result<File> {
        pin(path, FILE_SHARE_READ).map(|(f, _)| f)
    }

    pub fn probe(source: &Path, dest: &Path, prefetch: bool) -> io::Result<()> {
        use std::io::Read;
        let source = checked_root(source)?;
        let _source = pin_destination(&source)?;
        let folder = dest.join(source.file_name().unwrap());
        fs::create_dir(&folder)?;
        let output = Destination::open(&folder)?;
        let inputs = fs::read_dir(&source)?
            .map(|entry| entry.map(|e| e.path()))
            .collect::<io::Result<Vec<_>>>()?;
        let mut buffer = [0u8; SMALL_LIMIT as usize];
        let count = output.copy_selection(
            inputs.len(),
            &Progress::default(),
            |index| {
                let path = &inputs[index];
                let (mut guard, meta) = pin(path, FILE_SHARE_READ)?;
                if !meta.is_file() || meta.len() > SMALL_LIMIT {
                    return Err(Error::other("unexpected input in prefetch experiment"));
                }
                if prefetch {
                    guard.read_exact(&mut buffer[..meta.len() as usize])?;
                }
                Ok(Some((path.clone(), guard, meta.len())))
            },
            |_, _| {},
        )?;
        if count != inputs.len() {
            return Err(Error::other("incomplete prefetch experiment"));
        }
        Ok(())
    }
}
#[allow(dead_code)]
mod win32 {
    include!("../src/win32.rs");

    pub fn acquire(
        src: &Path,
        dest: &Path,
        progress: &Progress,
        retain: bool,
    ) -> io::Result<(File, bool, std::time::Instant)> {
        let (created, _pending) =
            stage_with_options(src, dest, progress, retain, u64::MAX, None, 0)?;
        let copied = std::time::Instant::now();
        let retained = created.retained.is_some();
        Ok((take_staged(dest, created)?, retained, copied))
    }

    pub fn absolute(file: &File, dest: &Path) -> io::Result<()> {
        publish_absolute(file, dest)
    }

    pub fn leaf(file: &File, dest: &Path) -> io::Result<()> {
        publish_new(file, dest).map_err(|e| match e {
            RenameError::Failed(error) | RenameError::Unconfirmed(error) => error,
        })
    }
}
#[allow(dead_code)]
mod common;
#[path = "stages/usb.rs"]
mod usb;
use common::{Result, SMALL_BYTES, check_dir, create_source, verify};
use std::{
    fs,
    hash::{BuildHasher, RandomState},
    path::Path,
    sync::{
        Mutex,
        atomic::{AtomicUsize, Ordering::Relaxed},
    },
    thread,
    time::{Instant, SystemTime, UNIX_EPOCH},
};
#[derive(Clone, Copy)]
struct Mode {
    label: &'static str,
    width: usize,
}

fn main() -> Result<()> {
    let mut args = std::env::args().skip(1).peekable();
    if args.next_if(|s| s == "usb").is_some() {
        return usb::probe(args);
    }
    let experiment = args.next_if(|s| s != "--usb");
    let usb_only = args.next_if(|s| s == "--usb").is_some();
    const USAGE: &str = "stages.exe [publish|prefetch] [--usb] | workers | usb";
    if args.next().is_some() || (usb_only && experiment.as_deref() == Some("workers")) {
        return Err(USAGE.into());
    }
    if experiment.as_deref() == Some("prefetch") {
        return prefetch_probe(usb_only);
    }
    let publication = match experiment.as_deref() {
        Some("publish" | "workers") => true,
        None => false,
        _ => return Err(USAGE.into()),
    };
    let stamp = SystemTime::now().duration_since(UNIX_EPOCH)?.as_nanos();
    println!(
        "drive,files,workers,mode,wall_ms,files_sec,pin_us,copy_us,acquire_us,rename_us,drop_us,retained"
    );
    let workers = experiment.as_deref() == Some("workers");
    for (drive, count, widths) in [
        (
            r"E:\test",
            if publication { 2048 } else { 1024 },
            &[1, 2, 4, 8, 16][..],
        ),
        (r"F:\test", 384, &[1, 2, 4, 8][..]),
    ] {
        if drive.starts_with("F:") != usb_only {
            continue;
        }
        let base = Path::new(drive);
        check_dir(base)?;
        let dir = base.join(format!("blink-probe-{stamp}"));
        fs::create_dir(&dir)?;
        let src = dir.join("src");
        let manifest = create_source(&src, count, SMALL_BYTES)?;
        let modes: Vec<_> = if workers {
            [4, 8, 12, 16, 24, 32]
                .into_iter()
                .map(|width| Mode {
                    label: "leaf",
                    width,
                })
                .collect()
        } else if publication {
            ["reopen", "retain", "leaf", "short", "gate"]
                .into_iter()
                .map(|label| Mode { label, width: 8 })
                .collect()
        } else {
            widths
                .iter()
                .map(|&width| Mode {
                    label: "reopen",
                    width,
                })
                .chain([1, 4].map(|width| Mode {
                    label: "direct",
                    width,
                }))
                .collect()
        };
        for Mode { label, width } in modes {
            let retain = !matches!(label, "reopen" | "direct");
            let gate = Mutex::new(());
            let retained = AtomicUsize::new(0);
            check_dir(base)?;
            check_dir(&dir)?;
            let dest = dir.join(format!("w{width}-{label}"));
            fs::create_dir(&dest)?;
            let next = AtomicUsize::new(0);
            let start = Instant::now();
            let results = thread::scope(|s| -> Result<[u128; 5]> {
                let mut threads = vec![];
                for _ in 0..width {
                    threads.push(s.spawn(|| -> Result<[u128; 5]> {
                        let progress = copy::Progress::default();
                        let mut times = [0; 5];
                        loop {
                            let i = next.fetch_add(1, Relaxed);
                            if i >= count {
                                break;
                            }
                            let name = format!("{i:05}.bin");
                            let source = src.join(&name);
                            let target = dest.join(&name);
                            let temp = if label == "short" {
                                dest.join(format!(
                                    "~{:07X}.TMP",
                                    RandomState::new().hash_one(&source) & 0x0fff_ffff
                                ))
                            } else if label != "direct" {
                                dest.join(format!(
                                    ".blink-{:016x}.part",
                                    RandomState::new().hash_one(&source)
                                ))
                            } else {
                                target.clone()
                            };
                            let t0 = Instant::now();
                            let guard = copy::pin_file(&source)?;
                            let t1 = Instant::now();
                            let (staged, kept, copied) =
                                win32::acquire(&source, &temp, &progress, retain)?;
                            let t2 = Instant::now();
                            match label {
                                "direct" => {}
                                "reopen" | "retain" => win32::absolute(&staged, &target)?,
                                "gate" => {
                                    let _guard = gate.lock().unwrap();
                                    win32::leaf(&staged, &target)?;
                                }
                                _ => win32::leaf(&staged, &target)?,
                            }
                            let t3 = Instant::now();
                            drop((staged, guard));
                            let t4 = Instant::now();
                            if kept {
                                retained.fetch_add(1, Relaxed);
                            }
                            for (acc, dt) in times.iter_mut().zip([
                                t1 - t0,
                                copied - t1,
                                t2 - copied,
                                t3 - t2,
                                t4 - t3,
                            ]) {
                                *acc += dt.as_nanos();
                            }
                        }
                        Ok(times)
                    }));
                }
                let mut totals = [0; 5];
                for t in threads {
                    for (a, x) in totals.iter_mut().zip(t.join().unwrap()?) {
                        *a += x;
                    }
                }
                Ok(totals)
            })?;
            let elapsed = start.elapsed().as_secs_f64();
            let [a, b, c, d, e] = results.map(|x| x as f64 / count as f64 / 1000.);
            verify(&dest, &manifest)?;
            println!(
                "{drive},{count},{width},{label},{:.3},{:.1},{a:.1},{b:.1},{c:.1},{d:.1},{e:.1},{}",
                elapsed * 1000.,
                count as f64 / elapsed,
                retained.load(Relaxed)
            );
            check_dir(base)?;
            check_dir(&dir)?;
            check_dir(&dest)?;
            for name in manifest.files.keys() {
                fs::remove_file(dest.join(name))?;
            }
            fs::remove_dir(dest)?;
        }
        verify(&src, &manifest)?;
        check_dir(base)?;
        check_dir(&dir)?;
        check_dir(&src)?;
        for name in manifest.files.keys() {
            fs::remove_file(src.join(name))?;
        }
        fs::remove_dir(src)?;
        fs::remove_dir(dir)?;
    }
    Ok(())
}

fn prefetch_probe(usb_only: bool) -> Result<()> {
    use common::{SOURCE, verify_output};
    let stamp = SystemTime::now().duration_since(UNIX_EPOCH)?.as_nanos();
    println!("base,files,position,prefetch,wall_ms,files_sec,blake3");
    for (base, count) in [(r"D:\test", 1024), (r"E:\test", 2048), (r"F:\test", 384)] {
        if base.starts_with("F:") != usb_only {
            continue;
        }
        let base = Path::new(base);
        check_dir(base)?;
        let root = base.join(format!("blink-prefetch-{stamp}"));
        fs::create_dir(&root)?;
        let source = root.join(SOURCE);
        let manifest = create_source(&source, count, SMALL_BYTES)?;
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
        for (i, prefetch) in [false, true, true, false].into_iter().enumerate() {
            check_dir(base)?;
            check_dir(&root)?;
            let dest = root.join(format!("run-{i}"));
            fs::create_dir(&dest)?;
            let start = Instant::now();
            copy::probe(&source, &dest, prefetch)?;
            let seconds = start.elapsed().as_secs_f64();
            verify_output(&dest, &manifest)?;
            println!(
                "{},{count},{},{prefetch},{:.3},{:.1},ok",
                base.display(),
                i + 1,
                seconds * 1e3,
                count as f64 / seconds
            );
            check_dir(&dest)?;
            clean(&dest.join(SOURCE))?;
            fs::remove_dir(&dest)?;
        }
        verify(&source, &manifest)?;
        clean(&source)?;
        fs::remove_dir(root)?;
    }
    Ok(())
}
