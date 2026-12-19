//! Data verification and replacement guards. The caller pins the main files
//! and checks their identities. Windows sharing applies per named stream.
use std::{
    collections::BTreeMap,
    ffi::{OsStr, OsString},
    fs::File,
    io::{self, Error, ErrorKind, Read},
    os::windows::{
        ffi::{OsStrExt, OsStringExt},
        fs::{MetadataExt, OpenOptionsExt},
        io::AsRawHandle,
    },
    path::{Component, Path, PathBuf},
};
use windows_sys::Win32::{
    Foundation::{ERROR_HANDLE_EOF, ERROR_INVALID_PARAMETER, HANDLE, INVALID_HANDLE_VALUE},
    Storage::FileSystem::{
        FILE_ATTRIBUTE_REPARSE_POINT, FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_NO_BUFFERING,
        FILE_FLAG_OPEN_REPARSE_POINT, FILE_READ_ATTRIBUTES, FILE_SHARE_DELETE, FILE_SHARE_READ,
        FindClose, FindFirstStreamW, FindNextStreamW, FindStreamInfoStandard,
        GetVolumeInformationByHandleW, WIN32_FIND_STREAM_DATA,
    },
    System::SystemServices::FILE_NAMED_STREAMS,
};

const CHUNK: usize = 1024 * 1024;

const PAGE: usize = 4096;
type Streams = BTreeMap<OsString, u64>;

#[must_use = "Keep verified stream handles alive until source disposition completes"]
pub(crate) struct VerifiedStreams {
    source: Streams,
    target: Streams,
    _handles: Vec<(File, File)>,
}

impl VerifiedStreams {
    // Sharing protects open streams but cannot prevent a new name appearing.
    pub(crate) fn recheck(&self, source: &Path, target: &Path) -> io::Result<()> {
        if self.target != list(target, false)? || self.source != list(source, false)? {
            return Err(mismatch(
                "검증 중 데이터 스트림 구성이 변경되었습니다.",
                source,
            ));
        }
        Ok(())
    }
}

struct Search(HANDLE);

impl Drop for Search {
    fn drop(&mut self) {
        // SAFETY: only a successful FindFirstStreamW constructs this owner.
        unsafe { FindClose(self.0) };
    }
}

fn mismatch(reason: &str, path: &Path) -> Error {
    Error::new(
        ErrorKind::InvalidData,
        format!("{reason}  {}", path.display()),
    )
}

fn open(path: &Path, directory: bool) -> io::Result<File> {
    open_checked(path, directory, None, 0)
}

fn open_checked(
    path: &Path,
    directory: bool,
    source_base: Option<&Path>,
    flags: u32,
) -> io::Result<File> {
    let file = File::options()
        .read(true)
        .share_mode(FILE_SHARE_READ | FILE_SHARE_DELETE)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT | FILE_FLAG_BACKUP_SEMANTICS | flags)
        .open(path)?;
    let meta = file.metadata()?;
    let expected_type = if directory {
        meta.is_dir()
    } else {
        meta.is_file()
    };
    let supported = if let Some(base) = source_base.filter(|p| crate::cloud::in_onedrive(p)) {
        let state = crate::cloud::classify(base, &file)?;
        directory || state != crate::cloud::State::Online
    } else {
        meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT == 0
    };
    if !supported || !expected_type {
        return Err(mismatch("검증할 항목의 형식이 올바르지 않습니다.", path));
    }
    Ok(file)
}

// Keep the original UTF-16 name, including unpaired code units. The empty key
// denotes the unnamed stream, which is opened using the base path itself.
fn stream_name(raw: &[u16]) -> io::Result<OsString> {
    let invalid = || {
        Error::new(
            ErrorKind::InvalidData,
            "데이터 스트림 이름이 잘못되었습니다.",
        )
    };
    let end = raw.iter().position(|&unit| unit == 0).ok_or_else(invalid)?;
    let name = OsString::from_wide(&raw[..end]);
    let key = name
        .as_encoded_bytes()
        .strip_prefix(b":")
        .and_then(|s| s.strip_suffix(b":$DATA"))
        .ok_or_else(invalid)?;
    if key.iter().any(|b| matches!(b, b':' | b'/' | b'\\')) {
        return Err(invalid());
    }
    Ok(if key.is_empty() {
        OsString::new()
    } else {
        name
    })
}

pub(crate) fn named_streams(file: &File) -> io::Result<bool> {
    let mut flags = 0;
    // SAFETY: the file stays open and flags is writable for the whole call.
    if unsafe {
        GetVolumeInformationByHandleW(
            file.as_raw_handle(),
            std::ptr::null_mut(),
            0,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            &mut flags,
            std::ptr::null_mut(),
            0,
        )
    } == 0
    {
        return Err(Error::last_os_error());
    }
    Ok(flags & FILE_NAMED_STREAMS != 0)
}

fn storable(mut streams: Streams, source: &Path) -> io::Result<Streams> {
    streams.retain(|name, _| !name.eq_ignore_ascii_case(":Zone.Identifier:$DATA"));
    if let Some(name) = streams.keys().find(|name| !name.is_empty()) {
        return Err(Error::new(
            ErrorKind::Unsupported,
            format!(
                "대상 드라이브에 저장할 수 없는 추가 데이터가 있어 중단했습니다. NTFS 드라이브를 사용하세요. {}{}",
                source.display(),
                name.display()
            ),
        ));
    }
    Ok(streams)
}

fn list(path: &Path, directory: bool) -> io::Result<Streams> {
    let mut streams = Streams::new();
    let wide: Vec<_> = path.as_os_str().encode_wide().chain([0]).collect();
    let mut data = WIN32_FIND_STREAM_DATA::default();
    // SAFETY: the input is NUL-terminated, and the standard info level writes
    // WIN32_FIND_STREAM_DATA. The file or directory is open during enumeration.
    let handle = unsafe {
        FindFirstStreamW(
            wide.as_ptr(),
            FindStreamInfoStandard,
            std::ptr::from_mut(&mut data).cast(),
            0,
        )
    };
    if handle == INVALID_HANDLE_VALUE {
        let error = Error::last_os_error();
        // An ordinary NTFS directory has no default stream.
        if directory && error.raw_os_error() == Some(ERROR_HANDLE_EOF as i32) {
            return Ok(streams);
        }
        if error.raw_os_error() == Some(ERROR_INVALID_PARAMETER as i32) {
            let file = File::options()
                .access_mode(FILE_READ_ATTRIBUTES)
                .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT | FILE_FLAG_BACKUP_SEMANTICS)
                .open(path)?;
            if !named_streams(&file)? {
                if !directory {
                    streams.insert(OsString::new(), file.metadata()?.len());
                }
                return Ok(streams);
            }
        }
        return Err(error);
    }
    let search = Search(handle);
    loop {
        let name = stream_name(&data.cStreamName)?;
        let size = u64::try_from(data.StreamSize)
            .map_err(|_| mismatch("데이터 스트림 크기가 잘못되었습니다.", path))?;
        if streams.insert(name, size).is_some() {
            return Err(mismatch("중복된 데이터 스트림입니다.", path));
        }
        // SAFETY: the search handle remains valid and the output buffer is live.
        if unsafe { FindNextStreamW(search.0, std::ptr::from_mut(&mut data).cast()) } == 0 {
            let error = Error::last_os_error();
            if error.raw_os_error() != Some(ERROR_HANDLE_EOF as i32) {
                return Err(error);
            }
            break;
        }
    }
    if !directory && !streams.contains_key(OsStr::new("")) {
        return Err(mismatch("기본 데이터 스트림이 없습니다.", path));
    }
    Ok(streams)
}

fn validate_base(path: &Path) -> io::Result<()> {
    if !path.is_absolute() || path.components().any(|part| {
        matches!(part, Component::Normal(name) if name.as_encoded_bytes().contains(&b':'))
    }) {
        return Err(Error::new(ErrorKind::InvalidInput, "파일의 절대 경로가 필요합니다."));
    }
    Ok(())
}

pub(crate) fn ensure_plain_directory(dir: &Path) -> io::Result<()> {
    validate_base(dir)?;
    let _guard = open_checked(dir, true, Some(dir), 0)?;
    if !list(dir, true)?.is_empty() {
        return Err(mismatch(
            "추가 데이터 스트림이 있는 폴더는 검증 복사 또는 병합 이동을 지원하지 않습니다.",
            dir,
        ));
    }
    Ok(())
}

fn stream_path(base: &Path, suffix: &OsStr) -> PathBuf {
    let mut path = base.as_os_str().to_owned();
    path.push(suffix);
    path.into()
}

#[must_use = "Keep the old file's stream handles alive through backup disposition"]
pub(crate) struct ReplacementStreams {
    streams: Streams,
    _handles: Vec<File>,
}

/// The caller already holds the default stream. Deny writes to each existing
/// named stream but allow the whole file to be renamed to its backup path.
pub(crate) fn pin_replacement(path: &Path) -> io::Result<ReplacementStreams> {
    validate_base(path)?;
    let streams = list(path, false)?;
    let mut handles = Vec::new();
    for name in streams.keys().filter(|name| !name.is_empty()) {
        handles.push(open(&stream_path(path, name), false)?);
    }
    let pinned = ReplacementStreams {
        streams,
        _handles: handles,
    };
    // The set may have changed while we were opening the stream handles.
    pinned.recheck(path)?;
    Ok(pinned)
}

impl ReplacementStreams {
    /// A new stream can appear despite the handles above. Check the current
    /// name of the pinned file, including after the original name was reused.
    pub(crate) fn recheck(&self, path: &Path) -> io::Result<()> {
        validate_base(path)?;
        if list(path, false)? != self.streams {
            return Err(mismatch(
                "교체할 파일의 데이터 스트림 구성이 변경되었습니다.",
                path,
            ));
        }
        Ok(())
    }
}

pub(crate) fn verify_file(
    source: &Path,
    target: &Path,
    check: impl FnMut(u64) -> io::Result<()>,
) -> io::Result<VerifiedStreams> {
    verify_pinned(source, target, None, check)
}

pub(crate) fn verify_stored(
    source: &Path,
    target: &Path,
    check: impl FnMut(u64) -> io::Result<()>,
) -> io::Result<VerifiedStreams> {
    compare(source, target, None, FILE_FLAG_NO_BUFFERING, check)
}

pub(crate) fn verify_pinned(
    source: &Path,
    target: &Path,
    staged: Option<&File>,
    check: impl FnMut(u64) -> io::Result<()>,
) -> io::Result<VerifiedStreams> {
    compare(source, target, staged, 0, check)
}

fn compare(
    source: &Path,
    target: &Path,
    staged: Option<&File>,
    flags: u32,
    mut check: impl FnMut(u64) -> io::Result<()>,
) -> io::Result<VerifiedStreams> {
    check(0)?;
    validate_base(source)?;
    validate_base(target)?;
    let mut handles = vec![(
        open_checked(source, false, Some(source), 0)?,
        match staged {
            Some(stage) => stage.try_clone()?,
            None => open_checked(target, false, None, flags)?,
        },
    )];
    let original = list(source, false)?;
    let mut streams = original.clone();
    if streams.len() > 1 && !named_streams(&handles[0].1)? {
        streams = storable(streams, source)?;
    }
    if streams != list(target, false)? {
        return Err(mismatch(
            "원본과 대상의 스트림 이름 또는 크기가 다릅니다.",
            target,
        ));
    }
    let largest = streams.values().copied().max().unwrap_or_default();
    let capacity = largest.min(CHUNK as u64) as usize;
    let mut left = vec![0; capacity];
    let room = capacity.next_multiple_of(PAGE).max(PAGE);
    let mut buffer = vec![0; room + PAGE];
    let start = buffer.as_ptr().align_offset(PAGE);
    let right = &mut buffer[start..start + room];
    for (name, &size) in &streams {
        check(0)?;
        let path = stream_path(target, name);
        let (a, b) = if name.is_empty() {
            &mut handles[0]
        } else {
            let pair = (
                open_checked(&stream_path(source, name), false, Some(source), 0)?,
                open_checked(&path, false, None, flags)?,
            );
            handles.push(pair);
            handles.last_mut().unwrap()
        };
        let mut remaining = size;
        let mut extra = false;
        while remaining > 0 {
            let n = remaining.min(CHUNK as u64) as usize;
            check(n as u64)?;
            a.read_exact(&mut left[..n])?;
            let mut filled = 0;
            while filled < n {
                match b.read(&mut right[filled..n.next_multiple_of(PAGE)])? {
                    0 => return Err(ErrorKind::UnexpectedEof.into()),
                    read => filled += read,
                }
            }
            if left[..n] != right[..n] {
                return Err(mismatch("원본과 대상의 데이터가 다릅니다.", &path));
            }
            extra |= filled > n;
            remaining -= n as u64;
        }
        let aligned = size.is_multiple_of(PAGE as u64);
        if extra || a.read(&mut [0])? != 0 || aligned && b.read(&mut right[..PAGE])? != 0 {
            return Err(mismatch("검증 중 스트림 크기가 변경되었습니다.", &path));
        }
    }
    let verified = VerifiedStreams {
        source: original,
        target: streams,
        _handles: handles,
    };
    check(0)?;
    verified.recheck(source, target)?;
    Ok(verified)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        fs,
        hash::{BuildHasher, RandomState},
    };
    use windows_sys::Win32::Storage::FileSystem::{DELETE, FILE_GENERIC_READ};

    struct Temp(PathBuf);

    impl Temp {
        fn new() -> io::Result<Self> {
            let id = RandomState::new().hash_one(std::process::id());
            let dir = std::env::temp_dir().join(format!("blink-verify-streams-{id:016x}"));
            fs::create_dir(&dir)?;
            Ok(Self(dir))
        }

        fn pair(&self, data: &[u8]) -> io::Result<(PathBuf, PathBuf)> {
            let source = self.0.join("원본.bin");
            let target = self.0.join("대상.bin");
            fs::write(&source, data)?;
            fs::write(&target, data)?;
            Ok((source, target))
        }
    }

    impl Drop for Temp {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn replacement_holds_named_streams_across_backup_rename() -> io::Result<()> {
        let temp = Temp::new()?;
        let (_, target) = temp.pair(b"old")?;
        let backup = temp.0.join("backup.bak");
        let notes = OsStr::new(":설명");
        fs::write(stream_path(&target, notes), b"notes")?;
        fs::write(stream_path(&target, OsStr::new(":empty")), [])?;
        let _main = open(&target, false)?;
        let pinned = pin_replacement(&target)?;
        assert!(
            File::options()
                .write(true)
                .open(stream_path(&target, notes))
                .is_err()
        );
        fs::rename(&target, &backup)?;
        fs::write(&target, b"new")?;
        pinned.recheck(&backup)?;
        for name in [notes, OsStr::new(":empty")] {
            assert!(
                File::options()
                    .write(true)
                    .open(stream_path(&backup, name))
                    .is_err()
            );
        }
        fs::write(stream_path(&backup, OsStr::new(":late")), b"preserve")?;
        assert_eq!(
            pinned.recheck(&backup).unwrap_err().kind(),
            ErrorKind::InvalidData
        );
        drop(pinned);
        File::options()
            .write(true)
            .open(stream_path(&backup, notes))?;
        assert_eq!(fs::read(stream_path(&backup, notes))?, b"notes");
        assert_eq!(fs::read(target)?, b"new");
        Ok(())
    }

    #[test]
    fn replacement_detects_first_added_stream_and_releases_handles_on_failure() -> io::Result<()> {
        let temp = Temp::new()?;
        let (_, target) = temp.pair(&[])?;
        let _main = open(&target, false)?;
        let initial = pin_replacement(&target)?;
        let first = stream_path(&target, OsStr::new(":a"));
        let last = stream_path(&target, OsStr::new(":z"));
        fs::write(&first, b"a")?;
        assert_eq!(
            initial.recheck(&target).unwrap_err().kind(),
            ErrorKind::InvalidData
        );
        fs::write(&last, b"z")?;
        let writer = File::options().write(true).open(&last)?;
        assert!(pin_replacement(&target).is_err());
        // A failed pin at :z must also release the earlier :a handle.
        File::options().write(true).open(&first)?;
        drop(writer);
        let pinned = pin_replacement(&target)?;
        pinned.recheck(&target)?;
        assert!(pinned.recheck(&first).is_err());
        assert!(pin_replacement(Path::new("relative.bin")).is_err());
        Ok(())
    }

    #[test]
    fn empty_data_and_named_streams_are_verified_under_delete_guard() -> io::Result<()> {
        let temp = Temp::new()?;
        let (source, target) = temp.pair(&[])?;
        for base in [&source, &target] {
            fs::write(stream_path(base, OsStr::new(":설명")), b"notes")?;
            fs::write(stream_path(base, OsStr::new(":empty")), [])?;
        }
        let _source_guard = File::options()
            .access_mode(FILE_GENERIC_READ | DELETE)
            .share_mode(FILE_SHARE_READ)
            .open(&source)?;
        let _target_guard = File::options()
            .read(true)
            .share_mode(FILE_SHARE_READ)
            .open(&target)?;
        let pinned = verify_file(&source, &target, |_| Ok(()))?;
        for base in [&source, &target] {
            let ads = stream_path(base, OsStr::new(":설명"));
            assert!(File::options().write(true).open(ads).is_err());
        }
        drop(pinned);
        File::options()
            .write(true)
            .open(stream_path(&target, OsStr::new(":설명")))?;
        Ok(())
    }

    #[test]
    fn detects_missing_extra_resized_and_changed_streams() -> io::Result<()> {
        let temp = Temp::new()?;
        let (source, target) = temp.pair(b"main")?;
        let from = stream_path(&source, OsStr::new(":notes"));
        let to = stream_path(&target, OsStr::new(":notes"));
        fs::write(&from, b"abc")?;
        assert!(verify_file(&source, &target, |_| Ok(())).is_err());
        fs::write(&to, b"abcd")?;
        assert!(verify_file(&source, &target, |_| Ok(())).is_err());
        fs::write(&to, b"abd")?;
        assert!(verify_file(&source, &target, |_| Ok(())).is_err());
        fs::write(&to, b"abc")?;
        drop(verify_file(&source, &target, |_| Ok(()))?);
        fs::write(stream_path(&target, OsStr::new(":extra")), [])?;
        assert!(verify_file(&source, &target, |_| Ok(())).is_err());
        assert_eq!(fs::read(from)?, b"abc");
        Ok(())
    }

    #[test]
    fn checks_last_partial_chunk_and_releases_handles_on_interrupt() -> io::Result<()> {
        let temp = Temp::new()?;
        let mut data = vec![0x71; CHUNK * 4 + 7];
        let (source, target) = temp.pair(&data)?;
        let mut checks = 0;
        let result = verify_file(&source, &target, |_| {
            checks += 1;
            if checks >= 4 {
                return Err(ErrorKind::Interrupted.into());
            }
            Ok(())
        });
        assert!(matches!(result, Err(e) if e.kind() == ErrorKind::Interrupted));
        *data.last_mut().unwrap() ^= 1;
        fs::write(&target, data)?;
        assert!(verify_file(&source, &target, |_| Ok(())).is_err());
        File::options().write(true).open(source)?;
        Ok(())
    }

    #[test]
    fn only_the_download_mark_may_be_dropped() {
        let mut streams =
            Streams::from([(OsString::new(), 4), (":Zone.Identifier:$DATA".into(), 26)]);
        let path = Path::new(r"C:\a");
        assert_eq!(
            storable(streams.clone(), path).unwrap(),
            Streams::from([(OsString::new(), 4)])
        );
        streams.insert(":notes:$DATA".into(), 1);
        assert_eq!(
            storable(streams, path).unwrap_err().kind(),
            ErrorKind::Unsupported
        );
    }

    #[test]
    fn detects_stream_added_during_verification() -> io::Result<()> {
        let temp = Temp::new()?;
        let (source, target) = temp.pair(b"main")?;
        let mut checks = 0;
        let result = verify_file(&source, &target, |_| {
            checks += 1;
            if checks == 3 {
                fs::write(stream_path(&source, OsStr::new(":late")), b"new")?;
            }
            Ok(())
        });
        assert!(matches!(result, Err(e) if e.kind() == ErrorKind::InvalidData));
        Ok(())
    }

    #[test]
    fn rejects_directory_ads_and_malformed_stream_names() -> io::Result<()> {
        let temp = Temp::new()?;
        ensure_plain_directory(&temp.0)?;
        fs::write(stream_path(&temp.0, OsStr::new(":notes")), b"keep")?;
        assert!(ensure_plain_directory(&temp.0).is_err());
        for name in [
            ":bad:$DATA",
            ":a/b:$DATA\0",
            ":..\\escape:$DATA\0",
            ":x:y:$DATA\0",
            ":x:$EA\0",
        ] {
            assert!(stream_name(&name.encode_utf16().collect::<Vec<_>>()).is_err());
        }
        Ok(())
    }
}
