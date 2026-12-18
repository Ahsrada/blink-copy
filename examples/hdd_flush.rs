//! Reproduce the per-file sync cost on SSD -> HDD. The experimental flag
//! is selected only inside this isolated example, never by the application.
#![cfg(not(test))]
#[allow(dead_code)]
#[path = "../src/cloud.rs"]
mod cloud;
#[allow(dead_code)]
mod common;
#[allow(dead_code)]
#[path = "../src/storage.rs"]
mod storage;
#[allow(dead_code)]
#[path = "../src/transfer.rs"]
mod transfer;
#[allow(dead_code)]
#[path = "compare/tree.rs"]
mod tree;
#[allow(dead_code)]
#[path = "../src/verify.rs"]
mod verify;
#[allow(dead_code)]
mod copy {
    include!("../src/copy.rs");
}
#[allow(dead_code)]
mod native {
    include!("../src/win32.rs");

    pub(super) fn direct<'a>(
        source: &Path,
        target: &Path,
        state: &'a Progress,
        retain: bool,
        planned: u64,
    ) -> io::Result<(File, Context<'a>)> {
        use windows_sys::Win32::Storage::FileSystem::COPY_FILE_NO_BUFFERING;
        let (created, pending) = stage_with_options(
            source,
            target,
            state,
            retain,
            planned,
            COPY_FILE_NO_BUFFERING,
        )?;
        Ok((take_staged(target, created)?, pending))
    }
}
mod win32 {
    pub(crate) use super::native::{
        FileId, RenameError, discard, file_id, handle_id, publish_absolute, publish_new,
        same_volume, source_info,
    };
    use super::{DIRECT, File, Ordering, Path, copy::Progress, io, native};

    pub fn copy_pending<'a>(
        source: &Path,
        target: &Path,
        state: &'a Progress,
        retain: bool,
        planned: u64,
    ) -> io::Result<(File, native::Context<'a>)> {
        if DIRECT.load(Ordering::Relaxed) {
            native::direct(source, target, state, retain, planned)
        } else {
            native::copy_pending(source, target, state, retain, planned)
        }
    }
}

use common::{Result, SOURCE, check_dir};
use std::{
    fs::{self, File},
    io::{self, Write},
    os::windows::ffi::OsStrExt,
    path::{Path, PathBuf},
    ptr::null_mut,
    sync::atomic::{AtomicBool, Ordering},
    thread::sleep,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};
use tree::Kind;
use windows_sys::Win32::Storage::FileSystem::GetDiskFreeSpaceExW;

static DIRECT: AtomicBool = AtomicBool::new(false);

fn space(path: &Path, required: u64) -> Result<()> {
    check_dir(path)?;
    let wide: Vec<_> = path.as_os_str().encode_wide().chain([0]).collect();
    let mut free = 0;
    // SAFETY: the path is NUL terminated and the output buffer is writable.
    if unsafe { GetDiskFreeSpaceExW(wide.as_ptr(), &mut free, null_mut(), null_mut()) } == 0 {
        return Err(io::Error::last_os_error().into());
    }
    if free < required + 256 * 1024 * 1024 {
        return Err(format!(
            "Insufficient space at {} ({free} bytes free)",
            path.display()
        )
        .into());
    }
    Ok(())
}

fn output_path(dest: &Path) -> Result<PathBuf> {
    check_dir(dest)?;
    let mut children = fs::read_dir(dest)?;
    let first = children.next().transpose()?.map(|x| x.file_name());
    if first.as_deref() != Some(SOURCE.as_ref()) || children.next().transpose()?.is_some() {
        return Err(format!("Unexpected output at {}", dest.display()).into());
    }
    Ok(dest.join(SOURCE))
}

fn ms(start: Instant) -> f64 {
    start.elapsed().as_secs_f64() * 1000.
}

fn moves(from: &Path, to: &Path, dir: &Path, stamp: u128) -> Result<()> {
    use transfer::{Operation, Policy, Request};
    let path = dir.join(format!("hdd-moves-{stamp}.csv"));
    let mut log = File::create_new(&path)?;
    println!("{}", path.display());
    writeln!(
        log,
        "round,mode,position,policy,files,bytes,prepare_ms,source_flush_ms,source_verify_ms,move_ms,flush_ms,target_verify_ms,blake3"
    )?;
    for round in 1..=3 {
        for kind in [Kind::Tree, Kind::Mixed] {
            let (mode, files, bytes) = (kind.name(), kind.files(), kind.bytes());
            let first = (round == 2) ^ (kind == Kind::Mixed);
            for (index, direct) in [first, !first].into_iter().enumerate() {
                space(from, bytes)?;
                space(to, bytes)?;
                let policy = if direct { "direct" } else { "buffered" };
                DIRECT.store(direct, Ordering::Relaxed);
                let name = format!("blink-moves-{stamp}-{mode}-r{round}-{policy}");
                let parent = from.join(&name);
                let destination = to.join(&name);
                fs::create_dir(&parent)?;
                fs::create_dir(&destination)?;
                let src = parent.join(SOURCE);
                let request = Request {
                    sources: vec![src.clone()],
                    destination: destination.clone(),
                    verify: true,
                    operation: Operation::Move,
                    policy: Policy::Refuse,
                };
                let start = Instant::now();
                let manifest = kind.create(&src)?;
                let prep = ms(start);
                let source_flush = manifest.flush_ms(&src)?;
                sleep(Duration::from_secs(2));
                let start = Instant::now();
                manifest.release_source_for_move()?;
                let source_verify = ms(start);
                let start = Instant::now();
                transfer::run(&request, &copy::Progress::default(), |_| {
                    Err(io::ErrorKind::AlreadyExists.into())
                })?;
                let moved = ms(start);
                if src.try_exists()? {
                    return Err("source was not moved".into());
                }
                let output = output_path(&destination)?;
                let flush = manifest.flush_ms(&output)?;
                let start = Instant::now();
                manifest.verify(&output)?;
                let verify = ms(start);
                let row = format!(
                    "{round},{mode},{},{policy},{files},{bytes},{prep:.3},{source_flush:.3},{source_verify:.3},{moved:.3},{flush:.3},{verify:.3},ok",
                    index + 1
                );
                println!("{row}");
                writeln!(log, "{row}")?;
                log.sync_all()?;
                manifest.remove_verified(&output)?;
                fs::remove_dir(&destination)?;
                fs::remove_dir(&parent)?;
            }
        }
    }
    Ok(())
}

fn main() -> Result<()> {
    let from = Path::new(r"E:\test");
    let to = Path::new(r"D:\test");
    let stamp = SystemTime::now().duration_since(UNIX_EPOCH)?.as_nanos();
    let log_dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("target");
    check_dir(&log_dir)?;
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    match args.as_slice() {
        [operation] if operation == "move" => return moves(from, to, &log_dir, stamp),
        [] => {}
        _ => return Err("hdd_flush.exe [move]".into()),
    }
    let log_path = log_dir.join(format!("hdd-flush-{stamp}.csv"));
    let mut log = File::create_new(&log_path)?;
    println!("{}", log_path.display());
    writeln!(
        log,
        "round,mode,position,policy,files,bytes,prepare_ms,source_flush_ms,copy_ms,flush_ms,total_ms,repeat_flush_ms,target_verify_ms,source_verify_ms,blake3"
    )?;
    for round in 1..=3 {
        for kind in [Kind::Tree, Kind::Mixed] {
            let (mode, files, bytes) = (kind.name(), kind.files(), kind.bytes());
            space(from, bytes)?;
            space(to, bytes)?;
            let name = format!("blink-flush-{stamp}-{mode}-r{round}");
            let src_root = from.join(&name);
            let dst_root = to.join(&name);
            fs::create_dir(&src_root)?;
            fs::create_dir(&dst_root)?;
            let src = src_root.join(SOURCE);
            let start = Instant::now();
            let manifest = kind.create(&src)?;
            let prep = ms(start);
            let source_flush = manifest.flush_ms(&src)?;
            let mut rows = vec![];
            let first = (round == 2) ^ (kind == Kind::Mixed);
            for (index, direct) in [first, !first].into_iter().enumerate() {
                check_dir(&src_root)?;
                check_dir(&src)?;
                check_dir(&dst_root)?;
                space(to, bytes)?;
                DIRECT.store(direct, Ordering::Relaxed);
                let policy = if direct { "direct" } else { "buffered" };
                let dest = dst_root.join(policy);
                fs::create_dir(&dest)?;
                sleep(Duration::from_secs(2));
                let start = Instant::now();
                let state = copy::Progress::default();
                copy::copy(std::slice::from_ref(&src), &dest, &state)?;
                let copy = ms(start);
                let output = output_path(&dest)?;
                let flush = manifest.flush_ms(&output)?;
                let repeat = manifest.flush_ms(&output)?;
                let start = Instant::now();
                manifest.verify(&output)?;
                let verify = ms(start);
                let total = copy + flush;
                let row = format!(
                    "{round},{mode},{},{policy},{files},{bytes},{prep:.3},{source_flush:.3},{copy:.3},{flush:.3},{total:.3},{repeat:.3},{verify:.3}",
                    index + 1
                );
                println!("{row}");
                rows.push(row);
                manifest.remove_verified(&output)?;
                fs::remove_dir(&dest)?;
            }
            let start = Instant::now();
            manifest.verify(&src)?;
            let source_verify = ms(start);
            for row in rows {
                writeln!(log, "{row},{source_verify:.3},ok")?;
            }
            log.sync_all()?;
            manifest.remove_verified(&src)?;
            fs::remove_dir(&src_root)?;
            fs::remove_dir(&dst_root)?;
        }
    }
    Ok(())
}
