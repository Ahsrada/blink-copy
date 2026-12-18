//! Run compare.exe [small|large] [--usb] [--from-round N]. Default drives are D and E.
mod common;
#[path = "compare/runner.rs"]
mod runner;
#[cfg(test)]
#[path = "common/tests.rs"]
mod verification;
use common::{
    Manifest, Result, SMALL_BYTES, SMALL_COUNT, SOURCE, check_dir, create_source, verify,
    verify_output,
};
use runner::{Engine, Tools};
use std::{
    collections::BTreeMap,
    env,
    fs::{self, File},
    io::{self, Write},
    os::windows::{
        ffi::OsStrExt,
        fs::{MetadataExt, OpenOptionsExt},
    },
    path::Path,
    ptr::null_mut,
    thread::sleep,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};
use windows_sys::Win32::Storage::FileSystem::{
    FILE_ATTRIBUTE_REPARSE_POINT, FILE_FLAG_OPEN_REPARSE_POINT, GetDiskFreeSpaceExW,
};

#[derive(Clone, Copy)]
struct Dataset {
    name: &'static str,
    count: usize,
    file_size: u64,
}

const SMALL: Dataset = Dataset {
    name: "small",
    count: SMALL_COUNT,
    file_size: SMALL_BYTES,
};
const LARGE: Dataset = Dataset {
    name: "large",
    count: 1,
    file_size: runner::FIXED_LARGE_BYTES,
};

impl Dataset {
    fn bytes(self) -> u64 {
        self.count as u64 * self.file_size
    }

    // We retain one verified copy at most. Leave extra space for metadata.
    fn check_space(self, base: &Path) -> Result<()> {
        let path: Vec<u16> = base.as_os_str().encode_wide().chain([0]).collect();
        let mut free = 0;
        // SAFETY: path is NUL-terminated and free is writable until the call returns.
        let ok = unsafe { GetDiskFreeSpaceExW(path.as_ptr(), &mut free, null_mut(), null_mut()) };
        if ok == 0 {
            return Err(io::Error::last_os_error().into());
        }
        if free < self.bytes() * 2 + 256 * 1024 * 1024 {
            return Err(format!("대상 여유 공간 부족  {free} bytes").into());
        }
        Ok(())
    }

    fn flush_ms(self, dir: &Path) -> Result<f64> {
        if self.count != 1 {
            return Ok(0.);
        }
        check_dir(dir)?;
        let start = Instant::now();
        let file = File::options()
            .write(true)
            .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
            .open(dir.join("00000.bin"))?;
        let meta = file.metadata()?;
        if !meta.is_file() || meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
            return Err("일반 파일이 아닙니다.".into());
        }
        file.sync_all()?;
        Ok(start.elapsed().as_secs_f64() * 1000.)
    }
}

// Never recursively delete a tree on a user's drive. Only the verified names
// in our fresh directory may be removed, and unknown entries prevent rmdir.
fn remove_verified(dir: &Path, expected: &Manifest) -> Result<()> {
    check_dir(dir)?;
    for name in expected.files.keys() {
        fs::remove_file(dir.join(name))?;
    }
    fs::remove_dir(dir)?;
    Ok(())
}

struct Measurement {
    engine: Engine,
    copy_ms: f64,
    flush_ms: f64,
    verify_ms: f64,
    internal_s: Option<f64>,
}

fn run(
    tools: &Tools,
    engine: Engine,
    root: &Path,
    data: Dataset,
    manifest: &Manifest,
) -> Result<Measurement> {
    let source = root.join(SOURCE);
    let dest = root.join(format!("{engine:?}"));
    check_dir(root)?;
    check_dir(&source)?;
    fs::create_dir(&dest)?;
    let (copy_ms, internal_s) =
        runner::execute(tools, engine, &source, &dest, data.count, data.bytes())?;
    check_dir(root)?;
    check_dir(&dest)?;
    let output = dest.join(SOURCE);
    let flush_ms = data.flush_ms(&output)?;
    println!("  {engine:?} copy {copy_ms:.3} ms, flush {flush_ms:.3} ms, verifying");
    let start = Instant::now();
    verify_output(&dest, manifest)?;
    let verify_ms = start.elapsed().as_secs_f64() * 1000.;
    println!("  {engine:?} target OK {verify_ms:.3} ms");
    check_dir(root)?;
    check_dir(&dest)?;
    remove_verified(&output, manifest)?;
    fs::remove_dir(dest)?;
    Ok(Measurement {
        engine,
        copy_ms,
        flush_ms,
        verify_ms,
        internal_s,
    })
}

fn measure(
    tools: &Tools,
    data: Dataset,
    base: &Path,
    root: &Path,
    mut order: [Engine; 2],
    round: u8,
    log: &mut File,
) -> Result<Vec<Measurement>> {
    check_dir(base)?;
    data.check_space(base)?;
    fs::create_dir(root)?;
    let source = root.join(SOURCE);
    println!("{}  preparing", root.display());
    let start = Instant::now();
    let manifest = create_source(&source, data.count, data.file_size)?;
    let prepare_ms = start.elapsed().as_secs_f64() * 1000.;
    let source_flush_ms = data.flush_ms(&source)?;
    println!("  prepared {prepare_ms:.3} ms, flush {source_flush_ms:.3} ms");
    let mut measurements = Vec::new();
    if round.is_multiple_of(2) {
        order.reverse();
    }
    for engine in order {
        sleep(Duration::from_secs(2));
        measurements.push(run(tools, engine, root, data, &manifest)?);
    }

    // Publish both measurements only once the shared source is verified.
    check_dir(base)?;
    check_dir(root)?;
    let start = Instant::now();
    verify(&source, &manifest)?;
    let source_ms = start.elapsed().as_secs_f64() * 1000.;
    println!("  source OK {source_ms:.3} ms");
    let mib = data.bytes() as f64 / (1024. * 1024.);
    for (i, r) in measurements.iter().enumerate() {
        let seconds = r.copy_ms / 1000.;
        let flushed = (r.copy_ms + r.flush_ms) / 1000.;
        writeln!(
            log,
            "{round},{},{},{},{:?},{},{},{prepare_ms:.3},{source_flush_ms:.3},{:.3},{:.3},{:.3},{source_ms:.3},{:.2},{:.2},{:.2},{},ok",
            base.display(),
            data.name,
            i + 1,
            r.engine,
            data.count,
            data.bytes(),
            r.copy_ms,
            r.flush_ms,
            r.verify_ms,
            data.count as f64 / seconds,
            mib / seconds,
            mib / flushed,
            r.internal_s.map(|t| t.to_string()).unwrap_or_default()
        )?;
    }
    log.flush()?;
    check_dir(base)?;
    check_dir(root)?;
    remove_verified(&source, &manifest)?;
    fs::remove_dir(root)?;
    Ok(measurements)
}

const ROUNDS: u8 = 3;

fn summary(times: &mut [f64]) -> Option<(f64, f64, f64)> {
    if times.len() != usize::from(ROUNDS) {
        return None;
    }
    times.sort_unstable_by(f64::total_cmp);
    Some((times[times.len() / 2], times[0], times[times.len() - 1]))
}

type Drive = (&'static str, [Engine; 2]);
const FIXED: &[Drive] = &[
    (r"D:\test", [Engine::Saetta, Engine::Blink]),
    (r"E:\test", [Engine::Blink, Engine::Saetta]),
];
const USB: &[Drive] = &[(r"F:\test", [Engine::Saetta, Engine::Blink])];

fn options(args: impl Iterator<Item = String>) -> Result<(Dataset, u8, &'static [Drive])> {
    const USAGE: &str = "compare.exe [small|large] [--usb] [--from-round 1|2|3]";
    let mut args = args.peekable();
    let large = args.next_if(|v| v == "large").is_some();
    if !large {
        args.next_if(|v| v == "small");
    }
    let mut usb = false;
    let mut start = None;
    while let Some(flag) = args.next() {
        match flag.as_str() {
            "--usb" if !usb => usb = true,
            "--from-round" if start.is_none() => {
                start = Some(args.next().ok_or(USAGE)?.parse::<u8>()?)
            }
            _ => return Err(USAGE.into()),
        }
    }
    let first = start.unwrap_or(1);
    if !(1..=ROUNDS).contains(&first) {
        return Err(USAGE.into());
    }
    let data = match (large, usb) {
        (false, _) => SMALL,
        (true, false) => LARGE,
        (true, true) => Dataset {
            file_size: runner::USB_LARGE_BYTES,
            ..LARGE
        },
    };
    Ok((data, first, if usb { USB } else { FIXED }))
}

fn main() -> Result<()> {
    let (data, first, drives) = options(env::args().skip(1))?;
    let target = Path::new(env!("CARGO_MANIFEST_DIR")).join("target");
    check_dir(&target)?;
    let tools = Tools::locate(None)?;
    let stamp = SystemTime::now().duration_since(UNIX_EPOCH)?.as_nanos();
    let csv = target.join(format!("compare-{}-{stamp}.csv", data.name));
    let mut log = tools.blink.create_log(&csv)?;
    writeln!(
        log,
        "round,base,mode,position,engine,files,bytes,prepare_ms,source_flush_ms,copy_ms,target_flush_ms,target_verify_ms,source_verify_ms,files_per_second,mib_per_second,mib_per_second_with_flush,saetta_internal_s,blake3"
    )?;
    println!(
        "{} files x {} bytes, {}",
        data.count,
        data.file_size,
        csv.display()
    );
    let mut failed = false;
    let mut timings = BTreeMap::<_, Vec<f64>>::new();
    for round in first..=ROUNDS {
        println!("Round {round}/{ROUNDS}");
        for &(base, order) in drives {
            let base = Path::new(base);
            let root = base.join(format!("blink-copy-{}-{stamp}-r{round}", data.name));
            match measure(&tools, data, base, &root, order, round, &mut log) {
                Ok(rows) => {
                    for row in rows {
                        timings
                            .entry((base, row.engine))
                            .or_default()
                            .push(row.copy_ms);
                    }
                    println!("  {} complete", base.display());
                }
                Err(err) => {
                    eprintln!("{}  {err}", root.display());
                    failed = true;
                }
            }
        }
    }
    for ((base, engine), mut times) in timings {
        if let Some((median, min, max)) = summary(&mut times) {
            println!(
                "{} {engine:?}  median {median:.3} ms  min {min:.3} ms  max {max:.3} ms",
                base.display()
            );
        }
    }
    if failed {
        return Err("시험 실패 경로와 로그를 확인하세요.".into());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use common::temp::TempDir;

    #[test]
    fn summarize_only_complete_series() {
        assert_eq!(summary(&mut [18., 3., 4.]), Some((4., 3., 18.)));
        assert_eq!(summary(&mut [3., 4.]), None);
    }

    #[test]
    fn timing_log_identifies_and_pins_the_selected_binary() -> Result<()> {
        let root = TempDir::new()?;
        let exe = root.0.join("blink-copy.exe");
        fs::write(&exe, b"chosen")?;
        let blink = runner::Binary::load("baseline", Some(root.0.clone()))?;
        let csv = root.0.join("matrix-standard-123.csv");
        blink.create_log(&csv)?;
        let metadata: serde_json::Value =
            serde_json::from_reader(File::open(csv.with_extension("blink.json"))?)?;
        assert_eq!(metadata["build"], "baseline");
        assert_eq!(metadata["exe"], exe.to_str().unwrap());
        assert_eq!(metadata["exe_blake3"], blake3::hash(b"chosen").to_string());
        assert!(fs::write(&exe, b"changed").is_err());
        drop(blink);
        fs::write(&exe, b"changed")?;
        Ok(())
    }

    #[test]
    fn default_rounds_and_resuming() {
        let (data, first, drives) = options(std::iter::empty()).unwrap();
        assert_eq!(drives, FIXED);
        assert!(drives.iter().all(|(path, _)| !path.starts_with("F:")));
        assert_eq!((data.count, first, ROUNDS), (10_000, 1, 3));
        let parse = |s: &str| options(s.split_whitespace().map(str::to_owned));
        assert_eq!(parse("small --from-round 2").unwrap().1, 2);
        let (usb, first, drives) = parse("large --usb --from-round 3").unwrap();
        assert_eq!((usb.bytes(), first, drives), (786_432_000, 3, USB));
        assert_eq!(parse("large").unwrap().0.bytes(), 2_147_483_648);
        assert_eq!(parse("small --usb").unwrap().0.bytes(), SMALL.bytes());
        assert_eq!(parse("--usb").unwrap().2, USB);
        for bad in [
            "large --usb --usb",
            "large --from-round 2 --from-round 3",
            "small --from-round 0",
            "small --from-round 4",
            "large --from-round",
            "small 1 2",
        ] {
            assert!(parse(bad).is_err());
        }
    }

    #[test]
    fn only_single_file_measurements_flush_and_cleanup_keeps_unknown_files() -> Result<()> {
        let root = TempDir::new()?;
        let source = root.0.join(SOURCE);
        assert_eq!(SMALL.flush_ms(&source)?, 0.);
        assert_eq!(LARGE.bytes(), 2_147_483_648);
        let expected = create_source(&source, LARGE.count, 4097)?;
        LARGE.flush_ms(&source)?;
        verify(&source, &expected)?;
        let other = source.join("other.bin");
        fs::write(&other, b"untouched")?;
        assert!(remove_verified(&source, &expected).is_err());
        assert_eq!(fs::read(other)?, b"untouched");
        Ok(())
    }

    #[test]
    fn saetta_history_requires_correct_destination_and_full_byte_count() -> Result<()> {
        let root = TempDir::new()?;
        let history = root.0.join("history.jsonl");
        let dest = root.0.join("Saetta");
        let mut job = serde_json::json!({
            "dst": dest, "files": LARGE.count, "bytes": LARGE.bytes(), "item": SOURCE,
            "ver": false, "r": 0, "err": 0, "k": 0, "secs": 4.5
        });
        let mut unrelated = job.clone();
        unrelated["dst"] = "another run".into();
        unrelated["secs"] = 9.5.into();
        fs::write(&history, format!("{job}\n{unrelated}\n"))?;
        let (_, internal) =
            runner::wait_saetta(&history, &dest, LARGE.count, LARGE.bytes(), Instant::now())?;
        assert_eq!(internal, 4.5);
        job["bytes"] = (LARGE.bytes() - 1).into();
        fs::write(&history, job.to_string())?;
        assert!(
            runner::wait_saetta(&history, &dest, LARGE.count, LARGE.bytes(), Instant::now())
                .is_err()
        );
        Ok(())
    }
}
