//! Run compare.exe [small|large] [--from-round N] after building the release binaries.
mod common;
use common::{
    Manifest, Result, SMALL_BYTES, SMALL_COUNT, SOURCE, check_dir, create_source, verify,
    verify_output,
};
use std::{
    collections::BTreeMap,
    env,
    fs::{self, File},
    io::{self, Read, Seek, SeekFrom, Write},
    os::windows::{
        ffi::OsStrExt,
        fs::{MetadataExt, OpenOptionsExt},
    },
    path::{Path, PathBuf},
    process::{Command, Stdio},
    ptr::null_mut,
    thread::sleep,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};
use windows_sys::Win32::Storage::FileSystem::{
    FILE_ATTRIBUTE_REPARSE_POINT, FILE_FLAG_OPEN_REPARSE_POINT, GetDiskFreeSpaceExW,
};

#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd)]
enum Engine {
    Saetta,
    Blink,
}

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
    file_size: 2 * 1024 * 1024 * 1024,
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

struct Tools {
    saetta: PathBuf,
    history: PathBuf,
    blink: PathBuf,
}

impl Tools {
    fn locate(target: &Path) -> Result<Self> {
        let local = PathBuf::from(env::var_os("LOCALAPPDATA").ok_or("LOCALAPPDATA missing")?);
        let tools = Self {
            blink: target.join("release/blink-copy.exe"),
            saetta: local.join("Microsoft/WindowsApps/Saetta.exe"),
            history: local.join(
                "Packages/WumingDev.SaettaFastFileCopy_k4ca12ffk73qa/LocalState/history.jsonl",
            ),
        };
        for path in [&tools.blink, &tools.saetta, &tools.history] {
            // The Saetta app execution alias is a Windows reparse point.
            fs::symlink_metadata(path).map_err(|e| format!("{}  {e}", path.display()))?;
        }
        Ok(tools)
    }
}

// The launch process may still be running after the copy. Match only a new
// entry for the exact destination. Do not export any other history entries.
fn wait_saetta(history: &Path, dest: &Path, data: Dataset, start: Instant) -> Result<(f64, f64)> {
    let mut last_len = None;
    while start.elapsed() < Duration::from_secs(3600) {
        if let Ok(mut f) = File::open(history) {
            let len = f.metadata()?.len();
            if last_len != Some(len) {
                // A small tail also handles rotation or rewriting the history file.
                f.seek(SeekFrom::Start(len.saturating_sub(65536)))?;
                let mut buffer = Vec::new();
                f.read_to_end(&mut buffer)?;
                let tail = String::from_utf8_lossy(&buffer);
                for line in tail.lines().rev() {
                    let Ok(job) = serde_json::from_str::<serde_json::Value>(line) else {
                        continue;
                    };
                    if job["dst"].as_str().map(Path::new) != Some(dest) {
                        continue;
                    }
                    let elapsed = start.elapsed().as_secs_f64();
                    if job["r"] != 0
                        || job["err"] != 0
                        || job["files"] != data.count
                        || job["bytes"] != data.bytes()
                        || job["ver"] != false
                        || job["item"] != SOURCE
                        || job["k"] != 0
                    {
                        return Err(format!("Saetta result or settings mismatch: {job}").into());
                    }
                    return Ok((
                        elapsed,
                        job["secs"].as_f64().ok_or("missing Saetta seconds")?,
                    ));
                }
                last_len = Some(len);
            }
        }
        sleep(Duration::from_millis(10));
    }
    Err("No matching Saetta completion in 3600 s. Check history settings.".into())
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
    let mut command = match engine {
        Engine::Saetta => {
            let mut cmd = Command::new(&tools.saetta);
            cmd.arg("--copy").arg(&source).arg("--to").arg(&dest);
            cmd
        }
        Engine::Blink => {
            let mut cmd = Command::new(&tools.blink);
            cmd.arg("copy").arg(&source).arg(&dest);
            cmd
        }
    };
    command.stdin(Stdio::null()).stdout(Stdio::null());
    println!("  {engine:?} starting");
    let start = Instant::now();
    let mut child = command.spawn()?;
    let (seconds, internal_s) = match engine {
        Engine::Saetta => {
            let (elapsed, internal) = wait_saetta(&tools.history, &dest, data, start)?;
            (elapsed, Some(internal))
        }
        Engine::Blink => {
            let status = child.wait()?;
            let elapsed = start.elapsed().as_secs_f64();
            if !status.success() {
                return Err(format!("{engine:?} {status}").into());
            }
            (elapsed, None)
        }
    };
    let copy_ms = seconds * 1000.;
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

fn options(mut args: impl Iterator<Item = String>) -> Result<(Dataset, u8)> {
    const USAGE: &str = "compare.exe [small|large] [--from-round 1|2|3]";
    let data = match args.next().as_deref() {
        None | Some("small") => SMALL,
        Some("large") => LARGE,
        _ => return Err(USAGE.into()),
    };
    let first = match (args.next().as_deref(), args.next(), args.next()) {
        (None, None, None) => 1,
        (Some("--from-round"), Some(n), None) => n.parse::<u8>()?,
        _ => return Err(USAGE.into()),
    };
    if !(1..=ROUNDS).contains(&first) {
        return Err(USAGE.into());
    }
    Ok((data, first))
}

fn main() -> Result<()> {
    let (data, first) = options(env::args().skip(1))?;
    let target = Path::new(env!("CARGO_MANIFEST_DIR")).join("target");
    check_dir(&target)?;
    let tools = Tools::locate(&target)?;
    let stamp = SystemTime::now().duration_since(UNIX_EPOCH)?.as_nanos();
    let csv = target.join(format!("compare-{}-{stamp}.csv", data.name));
    let mut log = File::create_new(&csv)?;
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
    use Engine::*;
    let mut failed = false;
    let mut timings = BTreeMap::<_, Vec<f64>>::new();
    for round in first..=ROUNDS {
        println!("Round {round}/{ROUNDS}");
        for (base, order) in [
            (r"D:\test", [Saetta, Blink]),
            (r"E:\test", [Blink, Saetta]),
            (r"F:\test", [Saetta, Blink]),
        ] {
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
    use common::tests::TempDir;

    #[test]
    fn summarize_only_complete_series() {
        assert_eq!(summary(&mut [18., 3., 4.]), Some((4., 3., 18.)));
        assert_eq!(summary(&mut [3., 4.]), None);
    }

    #[test]
    fn default_rounds_and_resuming() {
        let (data, first) = options(std::iter::empty()).unwrap();
        assert_eq!((data.count, first, ROUNDS), (10_000, 1, 3));
        let parse = |s: &str| options(s.split_whitespace().map(str::to_owned));
        assert_eq!(parse("small --from-round 2").unwrap().1, 2);
        for bad in [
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
        let (_, internal) = wait_saetta(&history, &dest, LARGE, Instant::now())?;
        assert_eq!(internal, 4.5);
        job["bytes"] = (LARGE.bytes() - 1).into();
        fs::write(&history, job.to_string())?;
        assert!(wait_saetta(&history, &dest, LARGE, Instant::now()).is_err());
        Ok(())
    }
}
