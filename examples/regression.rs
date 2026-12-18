//! regression.exe fixed | usb
//! Compare two pinned Blink Copy binaries on the same small-file fixture.
#[path = "common/cleanup.rs"]
mod cleanup;
mod common;
#[path = "common/pinned.rs"]
mod pinned;

use cleanup::Directory;
use common::{
    Result, SMALL_BYTES, SMALL_COUNT, SOURCE, check_dir, create_source, verify, verify_output,
};
use pinned::Binary;
use std::{
    env,
    fs::{self, File},
    io::{self, Write},
    os::windows::ffi::OsStrExt,
    path::Path,
    process::{Command, Stdio},
    ptr, thread,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};
use windows_sys::Win32::Storage::FileSystem::{GetDiskFreeSpaceExW, GetDiskFreeSpaceW};

const TOTAL: u64 = SMALL_BYTES * SMALL_COUNT as u64;
const ROUNDS: usize = 3;
const HEADER: &str = "round,base,mode,position,engine,files,bytes,prepare_ms,copy_ms,target_verify_ms,source_verify_ms,files_per_second,mib_per_second,blake3,exe_blake3";

fn space(base: &Path, copies: u64) -> Result<()> {
    check_dir(base)?;
    let root = base.ancestors().last().ok_or("Missing drive root")?;
    let path: Vec<_> = root.as_os_str().encode_wide().chain([0]).collect();
    let mut free = 0;
    let (mut sectors, mut size, mut available, mut total) = (0, 0, 0, 0);
    // SAFETY: path is NUL-terminated and each output is writable.
    unsafe {
        if GetDiskFreeSpaceExW(path.as_ptr(), &mut free, ptr::null_mut(), ptr::null_mut()) == 0
            || GetDiskFreeSpaceW(
                path.as_ptr(),
                &mut sectors,
                &mut size,
                &mut available,
                &mut total,
            ) == 0
        {
            return Err(io::Error::last_os_error().into());
        }
    }
    // On removable media one small file can consume a much larger cluster.
    let cluster = u64::from(sectors) * u64::from(size);
    if cluster == 0 {
        return Err("Invalid volume allocation unit".into());
    }
    let per_file = SMALL_BYTES.div_ceil(cluster) * cluster;
    if free < per_file * SMALL_COUNT as u64 * copies + 256 * 1024 * 1024 {
        return Err(format!(
            "Insufficient space at {} ({free} bytes free)",
            base.display()
        )
        .into());
    }
    Ok(())
}

impl Binary {
    fn run(&self, source: &Path, dest: &Path) -> Result<f64> {
        let mut command = Command::new(&self.path);
        command
            .arg("copy")
            .arg(source)
            .arg(dest)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        thread::sleep(Duration::from_secs(2));
        if fs::read_dir(dest)?.next().transpose()?.is_some() {
            return Err(format!("Destination not empty: {}", dest.display()).into());
        }
        let start = Instant::now();
        let status = command.status()?;
        let copy_ms = ms(start);
        if !status.success() {
            return Err(format!("{} failed: {status}", self.path.display()).into());
        }
        Ok(copy_ms)
    }
}

fn ms(start: Instant) -> f64 {
    start.elapsed().as_secs_f64() * 1000.
}

fn measure(
    base: &Path,
    root: &Path,
    round: usize,
    order: [&Binary; 2],
    log: &mut File,
) -> Result<()> {
    let _base = Directory::pin(base.to_owned())?;
    // Keep the original and both outputs until the whole pair is verified.
    space(base, 3)?;
    let root = Directory::create(root.to_owned())?;
    let path = root.path.join(SOURCE);
    let start = Instant::now();
    let manifest = create_source(&path, SMALL_COUNT, SMALL_BYTES)?;
    let prep = ms(start);
    let source = Directory::pin(path)?;
    let mut outputs = Vec::new();
    for (i, binary) in order.iter().enumerate() {
        space(base, 2 - i as u64)?;
        let dest = Directory::create(root.path.join(binary.label))?;
        let copy = binary.run(&source.path, &dest.path)?;
        let output = Directory::pin(dest.path.join(SOURCE))?;
        println!("  {} copy {copy:.3} ms", binary.label);
        outputs.push((dest, output, copy));
    }

    // Neither a verifier read nor cleanup from the first output warms the
    // second copy. Only verified pairs are published to the CSV.
    let source_ids = source.inventory(&manifest)?;
    let target_ids = outputs
        .iter()
        .map(|(_, output, _)| output.inventory(&manifest))
        .collect::<Result<Vec<_>>>()?;
    let start = Instant::now();
    verify(&source.path, &manifest)?;
    let src_verify = ms(start);
    let mut rows = String::new();
    for (i, (dest, _, copy)) in outputs.iter().enumerate() {
        let start = Instant::now();
        verify_output(&dest.path, &manifest)?;
        let target_verify = ms(start);
        let seconds = copy / 1000.;
        rows.push_str(&format!(
            "{round},{},small,{},{},{SMALL_COUNT},{TOTAL},{prep:.3},{copy:.3},{target_verify:.3},{src_verify:.3},{:.2},{:.2},ok,{}\n",
            base.display(), i + 1, order[i].label, SMALL_COUNT as f64 / seconds,
            TOTAL as f64 / 1_048_576. / seconds, order[i].hash
        ));
    }
    log.write_all(rows.as_bytes())?;
    log.sync_all()?;
    for ((dest, output, _), ids) in outputs.into_iter().zip(target_ids) {
        output.remove_data(&manifest, ids)?;
        dest.remove_empty()?;
    }
    source.remove_data(&manifest, source_ids)?;
    root.remove_empty()
}

fn main() -> Result<()> {
    let mut args = env::args().skip(1);
    let (group, bases): (_, &[_]) = match (args.next().as_deref(), args.next()) {
        (Some("fixed"), None) => ("fixed", &[r"D:\test", r"E:\test"]),
        (Some("usb"), None) => ("usb", &[r"F:\test"]),
        _ => return Err("regression.exe fixed|usb".into()),
    };
    let target = Path::new(env!("CARGO_MANIFEST_DIR")).join("target");
    check_dir(&target)?;
    let baseline = Binary::load("baseline", Some(target.join("bench-e8cd6c4")))?;
    let candidate = Binary::load("candidate", Some(target.join("candidate/release")))?;
    if baseline.hash == candidate.hash {
        return Err("The two executables are identical".into());
    }
    let stamp = SystemTime::now().duration_since(UNIX_EPOCH)?.as_nanos();
    let csv = target.join(format!("regression-{group}-{stamp}.csv"));
    let mut log = File::create_new(&csv)?;
    writeln!(log, "{HEADER}")?;
    println!("{}", csv.display());
    for round in 1..=ROUNDS {
        for (i, base) in bases.iter().enumerate() {
            let base = Path::new(base);
            let root = base.join(format!("blink-regression-{stamp}-r{round}"));
            println!("{}", root.display());
            let mut order = [&baseline, &candidate];
            if (round + i).is_multiple_of(2) {
                order.reverse();
            }
            measure(base, &root, round, order, &mut log)
                .map_err(|e| format!("{}  {e}", root.display()))?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use common::temp::TempDir;

    #[test]
    fn cleanup_refuses_aliases_and_identical_replacements() -> Result<()> {
        let temp = TempDir::new()?;
        let path = temp.0.join(SOURCE);
        let manifest = create_source(&path, 1, SMALL_BYTES)?;
        let item = path.join("00000.bin");
        let directory = Directory::pin(path)?;
        let alias = temp.0.join("alias");
        fs::hard_link(&item, &alias)?;
        assert!(directory.inventory(&manifest).is_err());
        fs::remove_file(alias)?;
        let ids = directory.inventory(&manifest)?;
        let original = temp.0.join("original");
        fs::rename(&item, &original)?;
        fs::copy(&original, &item)?;
        assert!(directory.remove_data(&manifest, ids).is_err());
        assert_eq!(fs::read(item)?, fs::read(original)?);
        Ok(())
    }
}
