//! Windows filesystem safety checks in unique, disposable NTFS directories.
use std::{
    cell::UnsafeCell,
    ffi::OsString,
    fs::{self, File, FileTimes},
    hash::{BuildHasher, RandomState},
    io::{self, Write},
    os::windows::{
        ffi::OsStringExt,
        fs::{FileTimesExt, MetadataExt, OpenOptionsExt, symlink_dir, symlink_file},
        io::AsRawHandle,
    },
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    ptr::{null, null_mut},
    time::{Duration, UNIX_EPOCH},
};
use windows_sys::Win32::{
    Foundation::ERROR_IO_PENDING,
    Storage::FileSystem::{FILE_ATTRIBUTE_HIDDEN, FILE_ATTRIBUTE_READONLY, FILE_FLAG_OVERLAPPED},
    System::{
        IO::{CancelIoEx, DeviceIoControl, GetOverlappedResult, GetOverlappedResultEx, OVERLAPPED},
        Ioctl::FSCTL_REQUEST_OPLOCK_LEVEL_1,
    },
};

struct Fixture(PathBuf);

impl Fixture {
    fn new() -> io::Result<Self> {
        let nonce = RandomState::new().hash_one(std::process::id());
        let root = std::env::temp_dir().join(format!("blink-safety-{nonce:016x}"));
        fs::create_dir(&root)?;
        Ok(Self(root))
    }

    fn dir(&self, name: &str) -> io::Result<PathBuf> {
        let dir = self.0.join(name);
        fs::create_dir(&dir)?;
        Ok(dir)
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        if let Err(e) = fs::remove_dir_all(&self.0)
            && !std::thread::panicking()
        {
            panic!("cleanup {}: {e}", self.0.display());
        }
    }
}

fn cli() -> Command {
    // A staged test executable must not use Cargo's build-machine path.
    const GUEST_EXE: &str = r"C:\Users\WDAGUtilityAccount\BlinkRoute\blink-copy.exe";
    if let Some(exe) = std::env::var_os("BLINK_SANDBOX_EXE") {
        assert_eq!(exe, GUEST_EXE);
        assert_eq!(
            std::env::var("USERNAME").as_deref(),
            Ok("WDAGUtilityAccount")
        );
        assert_eq!(
            std::env::var("USERPROFILE").as_deref(),
            Ok(r"C:\Users\WDAGUtilityAccount")
        );
        return Command::new(GUEST_EXE);
    }
    Command::new(env!("CARGO_BIN_EXE_blink-copy"))
}

fn command(source: &Path, dest: &Path) -> Command {
    let mut command = cli();
    command.arg("copy").arg(source).arg(dest);
    command
}

fn copy(source: &Path, dest: &Path, expected: i32) -> io::Result<()> {
    let result = command(source, dest).output()?;
    assert_eq!(
        result.status.code(),
        Some(expected),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    Ok(())
}

fn stream(file: &Path) -> PathBuf {
    let mut name = file.as_os_str().to_owned();
    name.push(":메타데이터");
    name.into()
}

#[test]
fn preserves_streams_attributes_and_times_on_both_sides_of_the_fast_path() -> io::Result<()> {
    let fixture = Fixture::new()?;
    let dest = fixture.dir("dest")?;
    let created = UNIX_EPOCH + Duration::new(1_600_000_000, 111_222_300);
    let modified = created + Duration::new(12_345, 123_456_700);
    for len in [0, 65_536, 65_537] {
        let name = format!("한글 [% #&] 🦀 {len}.bin");
        let file = fixture.0.join(&name);
        let data = vec![0x7b; len];
        let mut handle = File::options()
            .write(true)
            .create_new(true)
            .attributes(FILE_ATTRIBUTE_HIDDEN)
            .open(&file)?;
        handle.write_all(&data)?;
        fs::write(stream(&file), b"private stream")?;
        handle.set_times(FileTimes::new().set_created(created).set_modified(modified))?;
        let mut permissions = handle.metadata()?.permissions();
        permissions.set_readonly(true);
        handle.set_permissions(permissions)?;
        drop(handle);
        assert_eq!(file.metadata()?.created()?, created);

        copy(&file, &dest, 0)?;
        for path in [file, dest.join(name)] {
            let info = path.metadata()?;
            let attrs = FILE_ATTRIBUTE_HIDDEN | FILE_ATTRIBUTE_READONLY;
            assert_eq!(info.file_attributes() & attrs, attrs);
            assert_eq!(info.modified()?, modified, "{}", path.display());
            assert_eq!(info.created()?, created, "{}", path.display());
            assert!(fs::read(&path)? == data);
            assert_eq!(fs::read(stream(&path))?, b"private stream");
        }
    }
    Ok(())
}

#[test]
fn deep_tree_keeps_distinct_utf16_names_and_never_aliases_the_source() -> io::Result<()> {
    let fixture = Fixture::new()?;
    let source = fixture.dir("input")?;
    let dest = fixture.dir("dest")?;
    let deep: PathBuf = (0..32).map(|i| format!("{i:02}-📁-긴-디렉터리")).collect();
    let leaf = source.join(&deep);
    fs::create_dir_all(&leaf)?;
    let mut raw = OsString::from("native-");
    raw.push(OsString::from_wide(&[0xd800]));
    let names = [OsString::from("é"), OsString::from("e\u{301}"), raw];
    for (i, name) in names.iter().enumerate() {
        fs::write(leaf.join(name), [i as u8])?;
    }
    fs::hard_link(leaf.join("é"), leaf.join("alias"))?;

    copy(&source, &dest, 0)?;
    let target = dest.join("input").join(deep);
    assert_eq!(fs::read_dir(&target)?.count(), 4);
    for (i, name) in names.iter().enumerate() {
        assert_eq!(fs::read(target.join(name))?, [i as u8]);
    }
    fs::write(leaf.join("alias"), b"changed")?;
    assert_eq!(fs::read(leaf.join("é"))?, b"changed");
    assert_eq!(fs::read(target.join("alias"))?, [0]);
    assert_eq!(fs::read(target.join("é"))?, [0]);
    Ok(())
}

#[test]
#[ignore = "requires Windows symbolic link creation privileges or Developer Mode"]
fn refuses_file_and_directory_symlinks_including_ancestors() -> io::Result<()> {
    let fixture = Fixture::new()?;
    let source = fixture.dir("input")?;
    let real = fixture.dir("real")?;
    let dest = fixture.dir("dest")?;
    let file = real.join("data");
    fs::write(&file, b"untouched")?;
    let link = source.join("link");
    symlink_file(&file, &link)?;
    let dir = source.join("linked-dir");
    symlink_dir(&real, &dir)?;
    copy(&link, &dest, 1)?;
    copy(&dir, &dest, 1)?;
    copy(&dir.join("data"), &dest, 1)?;
    assert_eq!(fs::read_dir(&dest)?.count(), 0);
    copy(&source, &dest, 1)?;
    if dest.join("input").try_exists()? {
        assert_eq!(fs::read_dir(dest.join("input"))?.count(), 0);
    }
    let incoming = fixture.0.join("link");
    fs::write(&incoming, b"incoming")?;
    for operation in ["copy", "move"] {
        let result = cli()
            .args([operation, "--overwrite"])
            .arg(&incoming)
            .arg(&source)
            .output()?;
        assert_eq!(result.status.code(), Some(1), "{operation} --overwrite");
        assert_eq!(fs::read(&incoming)?, b"incoming");
        assert!(link.symlink_metadata()?.is_symlink());
        assert_eq!(fs::read(&link)?, b"untouched");
    }
    assert_eq!(fs::read(file)?, b"untouched");
    Ok(())
}

// The kernel can retain the OVERLAPPED until cancellation completes, including
// when a process cannot be launched or a test times out.
struct Pending<'a>(&'a File, &'a UnsafeCell<OVERLAPPED>);

impl Drop for Pending<'_> {
    fn drop(&mut self) {
        let mut bytes = 0;
        // SAFETY: both borrows are valid until this request has completed.
        unsafe {
            CancelIoEx(self.0.as_raw_handle(), self.1.get());
            GetOverlappedResult(self.0.as_raw_handle(), self.1.get(), &mut bytes, 1);
        }
    }
}

// Stall the child at its first read of a named stream. This avoids relying
// on sleep timing or a giant fixture to catch an in-flight CopyFile2.
fn pause_on_stream(source: &Path, dest: &Path) -> io::Result<(File, Child)> {
    let mut child = command(source, dest);
    child.stderr(Stdio::null());
    let stream = File::options()
        .read(true)
        .custom_flags(FILE_FLAG_OVERLAPPED)
        .open(stream(source))?;
    let handle = stream.as_raw_handle();
    let op = UnsafeCell::new(OVERLAPPED::default());
    let mut bytes = 0;
    // SAFETY: only one operation uses this private handle. Its file object
    // signals completion. All paths wait for the kernel to release op.
    let ok = unsafe {
        DeviceIoControl(
            handle,
            FSCTL_REQUEST_OPLOCK_LEVEL_1,
            null(),
            0,
            null_mut(),
            0,
            &mut bytes,
            op.get(),
        )
    };
    if ok != 0 {
        return Err(io::Error::other("expected pending oplock"));
    }
    let error = io::Error::last_os_error();
    if error.raw_os_error() != Some(ERROR_IO_PENDING as i32) {
        return Err(error);
    }
    let pending = Pending(&stream, &op);
    let mut child = child.spawn()?;
    // SAFETY: pending keeps the operation and handle alive across the wait.
    if unsafe { GetOverlappedResultEx(handle, op.get(), &mut bytes, 5_000, 0) } == 0 {
        let error = io::Error::last_os_error();
        drop(pending);
        drop(stream);
        let _ = child.kill();
        child.wait()?;
        return Err(error);
    }
    drop(pending);
    Ok((stream, child))
}

#[test]
fn killed_copy_never_publishes_partial_data_and_retry_keeps_unowned_stages() -> io::Result<()> {
    let fixture = Fixture::new()?;
    let source = fixture.0.join("original.bin");
    let dest = fixture.dir("dest")?;
    let target = dest.join("original.bin");
    let unknown = dest.join(".blink-0123456789abcdef.part");
    fs::write(&unknown, b"unrelated")?;
    fs::write(&source, b"primary")?;
    fs::write(stream(&source), b"secondary")?;

    let (pause, mut child) = pause_on_stream(&source, &dest)?;
    let in_flight = fs::read_dir(&dest).map(Iterator::count);
    let killed = child.kill();
    drop(pause);
    let status = child.wait()?;
    killed?;
    assert!(!status.success());
    assert_eq!(in_flight?, 2);
    assert!(!target.try_exists()?);
    assert_eq!(fs::read(&unknown)?, b"unrelated");
    let stages = fs::read_dir(&dest)?
        .map(|entry| {
            let path = entry?.path();
            let contents = fs::read(&path)?;
            Ok((path, contents))
        })
        .collect::<io::Result<Vec<_>>>()?;
    copy(&source, &dest, 0)?;
    assert_eq!(fs::read_dir(&dest)?.count(), stages.len() + 1);
    for file in [source, target] {
        assert_eq!(fs::read(&file)?, b"primary");
        assert_eq!(fs::read(stream(&file))?, b"secondary");
    }
    for (path, bytes) in stages {
        assert_eq!(fs::read(path)?, bytes);
    }
    Ok(())
}

#[test]
fn racing_destination_survives_and_active_source_denies_writers() -> io::Result<()> {
    let fixture = Fixture::new()?;
    let dest = fixture.dir("dest")?;
    for len in [16, 65_537] {
        let name = format!("{len}.bin");
        let source = fixture.0.join(&name);
        let target = dest.join(name);
        let data = vec![42; len];
        fs::write(&source, &data)?;
        fs::write(stream(&source), b"original stream")?;
        let (pause, mut child) = pause_on_stream(&source, &dest)?;
        let write = File::options().write(true).open(&source);
        let conflict = fs::write(&target, b"late").and_then(|()| fs::write(&target, b"newer"));
        drop(pause);
        let status = child.wait()?;
        conflict?;
        assert_eq!(status.code(), Some(1));
        assert!(write.is_err());
        assert_eq!(fs::read(&target)?, b"newer");
        assert!(fs::read(&source)? == data);
        assert_eq!(fs::read(stream(&source))?, b"original stream");
        File::options().write(true).open(source)?;
    }
    assert_eq!(fs::read_dir(dest)?.count(), 2);
    Ok(())
}

#[test]
fn source_renamed_or_replaced_during_copy_is_never_published() -> io::Result<()> {
    let fixture = Fixture::new()?;
    let dest = fixture.dir("dest")?;
    for (name, replaced) in [("renamed.bin", false), ("replaced.bin", true)] {
        let source = fixture.0.join(name);
        let moved = source.with_extension("other");
        fs::write(&source, vec![42; 65_537])?;
        fs::write(stream(&source), b"original stream")?;
        let (pause, mut child) = pause_on_stream(&source, &dest)?;
        let rename = fs::rename(&source, &moved);
        if replaced {
            fs::write(&source, vec![7; 65_537])?;
            fs::write(stream(&source), b"other stream")?;
        }
        drop(pause);
        let status = child.wait()?;
        rename?;
        assert_eq!(status.code(), Some(1));
        assert!(fs::read(&moved)? == vec![42; 65_537]);
        assert_eq!(fs::read(stream(&moved))?, b"original stream");
        assert_eq!(source.try_exists()?, replaced);
        assert_eq!(fs::read_dir(&dest)?.count(), 0);
    }
    Ok(())
}

#[test]
#[ignore = "requires Windows symbolic link creation privileges or Developer Mode"]
fn symlink_created_during_copy_is_neither_followed_nor_replaced() -> io::Result<()> {
    let fixture = Fixture::new()?;
    let dest = fixture.dir("dest")?;
    let source = fixture.0.join("data");
    let referent = fixture.0.join("protected");
    let target = dest.join("data");
    fs::write(&source, b"incoming")?;
    fs::write(stream(&source), b"original stream")?;
    fs::write(&referent, b"protected")?;
    fs::write(stream(&referent), b"protected stream")?;

    let (pause, mut child) = pause_on_stream(&source, &dest)?;
    let conflict = symlink_file(&referent, &target);
    drop(pause);
    let status = child.wait()?;
    conflict?;

    assert_eq!(status.code(), Some(1));
    assert!(target.symlink_metadata()?.is_symlink());
    assert_eq!(fs::read(&target)?, b"protected");
    assert_eq!(fs::read(&referent)?, b"protected");
    assert_eq!(fs::read(stream(&referent))?, b"protected stream");
    assert_eq!(fs::read(&source)?, b"incoming");
    assert_eq!(fs::read(stream(&source))?, b"original stream");
    assert_eq!(fs::read_dir(dest)?.count(), 1);
    Ok(())
}
