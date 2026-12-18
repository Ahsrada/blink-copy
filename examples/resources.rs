//! Same-process copy resource probe. Run resources.exe [files] [measured runs].
//! Run 0 warms up the engine and verifier. Compare cleaned samples across runs.
#![cfg(not(test))]
#[allow(dead_code)]
#[path = "../src/cloud.rs"]
mod cloud;
#[allow(dead_code)]
mod common;
#[allow(dead_code)]
mod copy {
    include!("../src/copy.rs");
}
#[allow(dead_code)]
#[path = "../src/storage.rs"]
mod storage;
#[allow(dead_code)]
mod win32 {
    include!("../src/win32.rs");
}

use common::{Manifest, Result, SMALL_BYTES, SOURCE, check_dir, create_source, verify};
use std::{
    collections::BTreeMap,
    ffi::OsString,
    fs,
    hash::{BuildHasher, RandomState},
    io,
    os::windows::ffi::OsStrExt,
    path::{Path, PathBuf},
    ptr,
    sync::{atomic::Ordering::Relaxed, mpsc},
    thread,
    time::{Duration, Instant},
};
use windows_sys::Win32::Storage::FileSystem::GetDiskFreeSpaceExW;
use windows_sys::Win32::System::{
    ProcessStatus::{
        K32GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS_EX, PROCESS_MEMORY_COUNTERS_EX2,
    },
    Threading::{GetCurrentProcess, GetProcessHandleCount},
};

struct Usage {
    handles: u32,
    private: usize,
    working_set: usize,
    private_working_set: Option<usize>,
}

impl Usage {
    fn current() -> io::Result<Self> {
        let mut handles = 0;
        let mut memory = PROCESS_MEMORY_COUNTERS_EX2 {
            cb: size_of::<PROCESS_MEMORY_COUNTERS_EX2>() as u32,
            PrivateWorkingSetSize: usize::MAX,
            ..Default::default()
        };
        // SAFETY: GetCurrentProcess returns a borrowed pseudo-handle. Both
        // counter layouts share a C prefix, and cb never exceeds the buffer.
        let private_working_set = unsafe {
            let process = GetCurrentProcess();
            if GetProcessHandleCount(process, &mut handles) == 0 {
                return Err(io::Error::last_os_error());
            }
            let buffer = ptr::from_mut(&mut memory).cast();
            if K32GetProcessMemoryInfo(process, buffer, memory.cb) == 0 {
                // Older Windows builds only know the EX prefix.
                memory.cb = size_of::<PROCESS_MEMORY_COUNTERS_EX>() as u32;
                if K32GetProcessMemoryInfo(process, buffer, memory.cb) == 0 {
                    return Err(io::Error::last_os_error());
                }
                None
            } else {
                let n = memory.PrivateWorkingSetSize;
                (n > 0 && n <= memory.WorkingSetSize).then_some(n)
            }
        };
        Ok(Self {
            handles,
            private: memory.PrivateUsage,
            working_set: memory.WorkingSetSize,
            private_working_set,
        })
    }

    fn fields(&self) -> String {
        format!(
            "{},{},{},{}",
            self.handles,
            self.private,
            self.working_set,
            self.private_working_set
                .map(|n| n.to_string())
                .unwrap_or_default()
        )
    }
}

// Each column is a separate sampled high-water mark. A process lifetime
// maximum would include the previous runs and the verification threads.
fn sample(stop: mpsc::Receiver<()>) -> io::Result<(usize, Usage)> {
    let mut peak = Usage::current()?;
    let mut samples = 1;
    while let Err(mpsc::RecvTimeoutError::Timeout) = stop.recv_timeout(Duration::from_millis(10)) {
        let now = Usage::current()?;
        samples += 1;
        peak.handles = peak.handles.max(now.handles);
        peak.private = peak.private.max(now.private);
        peak.working_set = peak.working_set.max(now.working_set);
        peak.private_working_set = peak.private_working_set.max(now.private_working_set);
    }
    Ok((samples, peak))
}

fn measure(sources: &[PathBuf], dest: &Path, count: usize) -> Result<(f64, usize, Usage)> {
    let progress = copy::Progress::default();
    let (done, stop) = mpsc::channel();
    let sampler = thread::spawn(move || sample(stop));
    let start = Instant::now();
    let copied = copy::copy(sources, dest, &progress);
    let ms = start.elapsed().as_secs_f64() * 1000.;
    drop(done);
    let (samples, peak) = sampler.join().map_err(|_| "resource sampler panicked")??;
    copied?;
    if progress.files.load(Relaxed) != count as u64
        || progress.bytes.load(Relaxed) != count as u64 * SMALL_BYTES
        || progress.current_bytes.load(Relaxed) != 0
    {
        return Err("inconsistent copy completion counters".into());
    }
    Ok((ms, samples, peak))
}

type Tree = BTreeMap<OsString, Manifest>;

// Refuse unknown entries and reparse points. Verify the entire tree before
// deleting even one file, and remove only the manifest names in this fixture.
fn verify_and_remove(dir: &Path, expected: &Tree) -> Result<()> {
    check_dir(dir)?;
    let mut folders = 0;
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let manifest = expected
            .get(&entry.file_name())
            .ok_or("unexpected subdirectory")?;
        verify(&entry.path(), manifest)?;
        folders += 1;
    }
    if folders != expected.len() {
        return Err("missing subdirectory".into());
    }
    for (name, manifest) in expected {
        let folder = dir.join(name);
        check_dir(dir)?;
        check_dir(&folder)?;
        for file in manifest.files.keys() {
            fs::remove_file(folder.join(file))?;
        }
        fs::remove_dir(folder)?;
    }
    fs::remove_dir(dir)?;
    Ok(())
}

fn run(root: &Path, count: usize, runs: usize) -> Result<()> {
    let source = root.join(SOURCE);
    fs::create_dir(&source)?;
    let mut expected = Tree::new();
    for offset in (0..count).step_by(512) {
        let name = OsString::from(format!("folder-{offset:05}"));
        let manifest = create_source(&source.join(&name), (count - offset).min(512), SMALL_BYTES)?;
        expected.insert(name, manifest);
    }
    print!("run,phase,files,bytes,copy_ms,samples");
    for phase in ["before", "sampled_peak", "after_copy", "cleaned"] {
        print!(
            ",{phase}_handles,{phase}_private_bytes,{phase}_working_set_bytes,{phase}_private_working_set_bytes"
        );
    }
    println!(",target_blake3");
    for run in 0..=runs {
        check_dir(root)?;
        let dest = root.join(format!("run-{run}"));
        fs::create_dir(&dest)?;
        let before = Usage::current()?;
        let (ms, samples, peak) = measure(std::slice::from_ref(&source), &dest, count)?;
        let after = Usage::current()?;
        check_dir(root)?;
        check_dir(&dest)?;
        let mut entries = fs::read_dir(&dest)?;
        let first = entries.next().transpose()?.map(|entry| entry.file_name());
        if first.as_deref() != Some(SOURCE.as_ref()) || entries.next().transpose()?.is_some() {
            return Err("unexpected destination layout".into());
        }
        drop(entries);
        verify_and_remove(&dest.join(SOURCE), &expected)?;
        fs::remove_dir(dest)?;
        let cleaned = Usage::current()?;
        let phase = if run == 0 { "warmup" } else { "measured" };
        println!(
            "{run},{phase},{count},{},{ms:.3},{samples},{},{},{},{},ok",
            count as u64 * SMALL_BYTES,
            before.fields(),
            peak.fields(),
            after.fields(),
            cleaned.fields()
        );
    }
    check_dir(root)?;
    verify_and_remove(&source, &expected)?;
    fs::remove_dir(root)?;
    Ok(())
}

fn main() -> Result<()> {
    let mut args = std::env::args().skip(1);
    let count = args.next().map_or(Ok(4096), |n| n.parse::<usize>())?;
    let runs = args.next().map_or(Ok(6), |n| n.parse::<usize>())?;
    if !(1..=10_000).contains(&count) || !(1..=100).contains(&runs) || args.next().is_some() {
        return Err("resources.exe [files 1..10000] [measured runs 1..100]".into());
    }
    let tools = Path::new(env!("CARGO_MANIFEST_DIR")).join(".tools");
    check_dir(&tools)?;
    let temp = tools.join("tmp");
    check_dir(&temp)?;
    let path: Vec<u16> = temp.as_os_str().encode_wide().chain([0]).collect();
    let mut free = 0;
    // SAFETY: the path is NUL-terminated and the only output is writable.
    if unsafe { GetDiskFreeSpaceExW(path.as_ptr(), &mut free, ptr::null_mut(), ptr::null_mut()) }
        == 0
    {
        return Err(io::Error::last_os_error().into());
    }
    if free < 2 * count as u64 * SMALL_BYTES + 64 * 1024 * 1024 {
        return Err("insufficient space for both trees and metadata".into());
    }
    let nonce = RandomState::new().hash_one(std::process::id());
    let root = temp.join(format!("blink-resources-{nonce:016x}"));
    fs::create_dir(&root)?;
    if let Err(error) = run(&root, count, runs) {
        return Err(format!("{}  {error}", root.display()).into());
    }
    eprintln!("Source BLAKE3 OK, cleaned {}", root.display());
    Ok(())
}
