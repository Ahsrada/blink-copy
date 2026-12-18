//! regression.exe fixed | usb
//! Compare two pinned Blink Copy binaries on the same small-file fixture.
mod common;

use common::{
    Manifest, Result, SMALL_BYTES, SMALL_COUNT, SOURCE, check_dir, create_source, verify,
    verify_output,
};
use std::{
    env,
    fs::{self, File},
    io::{self, Read, Write},
    os::windows::{ffi::OsStrExt, fs::OpenOptionsExt, io::AsRawHandle},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    ptr, thread,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};
use windows_sys::Win32::Storage::FileSystem::{
    BY_HANDLE_FILE_INFORMATION, DELETE, FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_REPARSE_POINT,
    FILE_DISPOSITION_INFO, FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT,
    FILE_GENERIC_READ, FILE_SHARE_READ, FILE_SHARE_WRITE, FileDispositionInfo, GetDiskFreeSpaceExW,
    GetDiskFreeSpaceW, GetFileInformationByHandle, SetFileInformationByHandle,
};

const TOTAL: u64 = SMALL_BYTES * SMALL_COUNT as u64;
type FileId = (u32, u32, u32);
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

// Keep every enclosing directory open without delete sharing. For cleanup,
// transition to a delete-capable handle and recheck identity before using it.
fn open(path: &Path, directory: bool, delete: bool) -> Result<(File, FileId)> {
    let share = if directory {
        FILE_SHARE_READ | FILE_SHARE_WRITE
    } else {
        FILE_SHARE_READ
    };
    let file = File::options()
        .access_mode(FILE_GENERIC_READ | if delete { DELETE } else { 0 })
        .share_mode(share)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
        .open(path)?;
    let mut info = BY_HANDLE_FILE_INFORMATION::default();
    // SAFETY: file owns the handle and info is an initialized output buffer.
    if unsafe { GetFileInformationByHandle(file.as_raw_handle(), &mut info) } == 0 {
        return Err(io::Error::last_os_error().into());
    }
    if info.dwFileAttributes & FILE_ATTRIBUTE_REPARSE_POINT != 0
        || (info.dwFileAttributes & FILE_ATTRIBUTE_DIRECTORY != 0) != directory
        // Cargo may hard-link a binary. Multiple links are unsafe for cleanup.
        || (delete && !directory && info.nNumberOfLinks != 1)
    {
        return Err(format!("Unexpected type or link at {}", path.display()).into());
    }
    Ok((
        file,
        (
            info.dwVolumeSerialNumber,
            info.nFileIndexHigh,
            info.nFileIndexLow,
        ),
    ))
}

fn remove(file: File) -> Result<()> {
    let disposition = FILE_DISPOSITION_INFO { DeleteFile: true };
    // SAFETY: this exact handle was checked and remains live until return.
    if unsafe {
        SetFileInformationByHandle(
            file.as_raw_handle(),
            FileDispositionInfo,
            ptr::from_ref(&disposition).cast(),
            size_of_val(&disposition) as u32,
        )
    } == 0
    {
        return Err(io::Error::last_os_error().into());
    }
    Ok(())
}

struct Directory {
    path: PathBuf,
    guard: File,
    id: FileId,
}

impl Directory {
    fn pin(path: PathBuf) -> Result<Self> {
        let (guard, id) = open(&path, true, false)?;
        Ok(Self { path, guard, id })
    }

    fn create(path: PathBuf) -> Result<Self> {
        fs::create_dir(&path)?;
        Self::pin(path)
    }

    fn remove_empty(self) -> Result<()> {
        drop(self.guard);
        let (file, id) = open(&self.path, true, true)?;
        if self.id != id {
            return Err(format!("Directory changed at {}", self.path.display()).into());
        }
        remove(file)
    }

    fn inventory(&self, manifest: &Manifest) -> Result<Vec<FileId>> {
        // Preflight delete access and link counts for all three copies before
        // deleting anything. Requesting DELETE alone does not mark a file.
        manifest
            .files
            .keys()
            .map(|name| open(&self.path.join(name), false, true).map(|(_, id)| id))
            .collect()
    }

    fn remove_data(self, manifest: &Manifest, ids: Vec<FileId>) -> Result<()> {
        // Outside the measured intervals. Re-read on the same handle we will
        // delete through so that a late replacement cannot redirect cleanup.
        let mut data = [0; SMALL_BYTES as usize];
        for ((name, expected), before) in manifest.files.iter().zip(ids) {
            let path = self.path.join(name);
            let (mut file, id) = open(&path, false, true)?;
            if id != before {
                return Err(format!("File replaced at {}", path.display()).into());
            }
            file.read_exact(&mut data)?;
            if file.metadata()?.len() != SMALL_BYTES || blake3::hash(&data) != *expected {
                return Err(format!("File changed at {}", path.display()).into());
            }
            remove(file)?;
        }
        // The OS refuses to remove a directory containing an unknown entry.
        self.remove_empty()
    }
}

struct Binary {
    label: &'static str,
    path: PathBuf,
    hash: blake3::Hash,
    _guard: File,
}

impl Binary {
    fn load(target: &Path, label: &'static str, folder: &str) -> Result<Self> {
        let mut path = target.to_owned();
        for part in Path::new(folder) {
            path.push(part);
            check_dir(&path)?;
        }
        path.push("blink-copy.exe");
        let (mut guard, _) = open(&path, false, false)?;
        let hash = blake3::Hasher::new().update_reader(&mut guard)?.finalize();
        println!("{label}  {}  {hash}", path.display());
        Ok(Self {
            label,
            path,
            hash,
            _guard: guard,
        })
    }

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
    let baseline = Binary::load(&target, "baseline", "bench-e8cd6c4")?;
    let candidate = Binary::load(&target, "candidate", "candidate/release")?;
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
    use common::tests::TempDir;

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
