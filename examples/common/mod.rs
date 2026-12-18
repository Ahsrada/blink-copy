use std::{
    collections::BTreeMap,
    ffi::OsString,
    fs::{self, File},
    io::{self, Read, Write},
    os::windows::fs::{MetadataExt, OpenOptionsExt},
    path::Path,
    thread,
};
use windows_sys::Win32::Storage::FileSystem::{
    FILE_ATTRIBUTE_REPARSE_POINT, FILE_FLAG_OPEN_REPARSE_POINT, FILE_SHARE_READ,
};

#[cfg(test)]
pub(crate) mod temp;

pub type Result<T> = std::result::Result<T, Box<dyn std::error::Error + Send + Sync>>;
pub const SOURCE: &str = "source";
pub const SMALL_BYTES: u64 = 4096;
pub const SMALL_COUNT: usize = 10_000;
pub(crate) const BUFFER_SIZE: usize = 1024 * 1024;
const VERIFY_WORKERS: usize = 4;

pub struct Manifest {
    pub files: BTreeMap<OsString, blake3::Hash>,
    pub file_size: u64,
}

pub fn check_dir(path: &Path) -> Result<()> {
    let info = path.symlink_metadata()?;
    if !info.is_dir() || info.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
        return Err(format!("일반 폴더가 아닙니다. {}", path.display()).into());
    }
    Ok(())
}

pub fn create_source(source: &Path, count: usize, file_size: u64) -> Result<Manifest> {
    if count == 0 || file_size == 0 {
        return Err("빈 데이터 세트는 측정할 수 없습니다.".into());
    }
    fs::create_dir(source)?;
    let mut files = BTreeMap::new();
    let mut buf = vec![0; file_size.min(BUFFER_SIZE as u64) as usize];
    for i in 0..count {
        let name = OsString::from(format!("{i:05}.bin"));
        let mut file = File::create_new(source.join(&name))?;
        let mut data = blake3::Hasher::new()
            .update(&(i as u64).to_le_bytes())
            .finalize_xof();
        let mut hash = blake3::Hasher::new();
        let mut remaining = file_size;
        while remaining > 0 {
            let len = remaining.min(buf.len() as u64) as usize;
            data.fill(&mut buf[..len]);
            file.write_all(&buf[..len])?;
            hash.update(&buf[..len]);
            remaining -= len as u64;
        }
        files.insert(name, hash.finalize());
    }
    Ok(Manifest { files, file_size })
}

pub fn verify(dir: &Path, expected: &Manifest) -> Result<()> {
    check_dir(dir)?;
    let mut entries = Vec::with_capacity(expected.files.len());
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let info = entry.metadata()?;
        let name = entry.file_name();
        let Some(&hash) = expected.files.get(&name) else {
            return Err(format!("예상하지 않은 항목  {}", entry.path().display()).into());
        };
        if !info.is_file()
            || info.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0
            || info.len() != expected.file_size
        {
            return Err(format!("파일 형식 또는 크기 불일치  {}", entry.path().display()).into());
        }
        entries.push((name, hash));
    }
    if entries.len() != expected.files.len() {
        return Err(format!(
            "{} 파일 수 불일치  {}/{}",
            dir.display(),
            entries.len(),
            expected.files.len()
        )
        .into());
    }

    // Keep a fixed upper bound on handles and buffers. A single large file gets one reader.
    thread::scope(|scope| -> Result<()> {
        let mut handles = Vec::new();
        for batch in entries.chunks(entries.len().div_ceil(VERIFY_WORKERS)) {
            handles.push(scope.spawn(move || -> Result<()> {
                let mut buf = vec![0; expected.file_size.min(BUFFER_SIZE as u64) as usize];
                for (name, expected_hash) in batch {
                    let path = dir.join(name);
                    let mut file = File::options()
                        .read(true)
                        .share_mode(FILE_SHARE_READ)
                        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
                        .open(&path)?;
                    let mut hasher = blake3::Hasher::new();
                    let mut remaining = expected.file_size;
                    while remaining > 0 {
                        let n = remaining.min(buf.len() as u64) as usize;
                        file.read_exact(&mut buf[..n])?;
                        hasher.update(&buf[..n]);
                        remaining -= n as u64;
                    }
                    if hasher.finalize() != *expected_hash
                        || file.metadata()?.len() != expected.file_size
                    {
                        return Err(format!("파일 검증 실패  {}", path.display()).into());
                    }
                }
                Ok(())
            }));
        }
        for handle in handles {
            handle
                .join()
                .map_err(|_| io::Error::other("검증 스레드 비정상 종료"))??;
        }
        Ok(())
    })
}

pub fn verify_output(dest: &Path, expected: &Manifest) -> Result<()> {
    check_dir(dest)?;
    let mut entries = fs::read_dir(dest)?;
    let first = entries.next().transpose()?.map(|e| e.file_name());
    if first.as_deref() != Some(SOURCE.as_ref()) || entries.next().transpose()?.is_some() {
        return Err(format!("대상 폴더 구성 불일치  {}", dest.display()).into());
    }
    verify(&dest.join(SOURCE), expected)
}
