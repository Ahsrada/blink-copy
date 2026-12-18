//! Shared file sizes and completion rules for flat and cross-volume benchmarks.
use crate::common::{Result, SOURCE};
use std::{
    env,
    fs::{self, File},
    io::{Read, Seek, SeekFrom},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    thread::sleep,
    time::{Duration, Instant},
};

pub(crate) const FIXED_LARGE_BYTES: u64 = 2 * 1024 * 1024 * 1024;
pub(crate) const USB_LARGE_BYTES: u64 = 750 * 1024 * 1024;

#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd)]
pub(crate) enum Engine {
    Saetta,
    Blink,
}

pub(crate) struct Tools {
    saetta: PathBuf,
    history: PathBuf,
    blink: PathBuf,
}

impl Tools {
    pub(crate) fn locate(bin_dir: &Path) -> Result<Self> {
        let local = PathBuf::from(env::var_os("LOCALAPPDATA").ok_or("LOCALAPPDATA missing")?);
        let tools = Self {
            blink: bin_dir.join("blink-copy.exe"),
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
pub(crate) fn wait_saetta(
    history: &Path,
    dest: &Path,
    files: usize,
    bytes: u64,
    start: Instant,
) -> Result<(f64, f64)> {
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
                        || job["files"] != files
                        || job["bytes"] != bytes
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

pub(crate) fn execute(
    tools: &Tools,
    engine: Engine,
    source: &Path,
    dest: &Path,
    files: usize,
    bytes: u64,
) -> Result<(f64, Option<f64>)> {
    let mut command = match engine {
        Engine::Saetta => {
            let mut cmd = Command::new(&tools.saetta);
            cmd.arg("--copy").arg(source).arg("--to").arg(dest);
            cmd
        }
        Engine::Blink => {
            let mut cmd = Command::new(&tools.blink);
            cmd.arg("copy").arg(source).arg(dest);
            cmd
        }
    };
    command.stdin(Stdio::null()).stdout(Stdio::null());
    println!("  {engine:?} starting");
    let start = Instant::now();
    let mut child = command.spawn()?;
    let (seconds, internal_s) = match engine {
        Engine::Saetta => {
            let (elapsed, internal) = wait_saetta(&tools.history, dest, files, bytes, start)?;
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
    Ok((copy_ms, internal_s))
}
