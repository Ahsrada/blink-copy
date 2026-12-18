use super::*;
use std::{
    path::PathBuf,
    sync::atomic::{AtomicUsize, Ordering},
};

pub(crate) struct TempDir(pub PathBuf);

impl TempDir {
    pub(crate) fn new() -> io::Result<Self> {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        loop {
            let id = NEXT.fetch_add(1, Ordering::Relaxed);
            let name = format!("blink-copy-verify-{}-{id}", std::process::id());
            let path = std::env::temp_dir().join(name);
            match fs::create_dir(&path) {
                Ok(()) => return Ok(Self(path)),
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
                Err(e) => return Err(e),
            }
        }
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn verifies_source_and_output_and_rejects_same_size_change() -> Result<()> {
    let root = TempDir::new()?;
    let source = root.0.join(SOURCE);
    let dest = root.0.join("dest");
    let copied = dest.join(SOURCE);
    let manifest = create_source(&source, 5, SMALL_BYTES)?;
    verify(&source, &manifest)?;
    fs::create_dir_all(&copied)?;
    for name in manifest.files.keys() {
        fs::copy(source.join(name), copied.join(name))?;
    }
    verify_output(&dest, &manifest)?;

    let path = copied.join(manifest.files.keys().next().unwrap());
    let mut bytes = fs::read(&path)?;
    bytes[0] ^= 1;
    fs::write(path, bytes)?;
    assert!(verify_output(&dest, &manifest).is_err());
    Ok(())
}

#[test]
fn rejects_extra_and_missing_files() -> Result<()> {
    let root = TempDir::new()?;
    let source = root.0.join(SOURCE);
    let manifest = create_source(&source, 3, SMALL_BYTES)?;
    let original = source.join(manifest.files.keys().next().unwrap());
    let extra = source.join("extra.bin");
    fs::copy(&original, &extra)?;
    assert!(verify(&source, &manifest).is_err());
    fs::remove_file(extra)?;
    verify(&source, &manifest)?;
    fs::remove_file(original)?;
    assert!(verify(&source, &manifest).is_err());
    Ok(())
}

#[test]
fn streaming_hash_includes_the_final_partial_buffer() -> Result<()> {
    let root = TempDir::new()?;
    let source = root.0.join(SOURCE);
    let size = BUFFER_SIZE + 17;
    let manifest = create_source(&source, 1, size as u64)?;
    let (name, hash) = manifest.files.first_key_value().unwrap();
    let path = source.join(name);
    let mut bytes = fs::read(&path)?;
    assert_eq!(bytes.len(), size);
    assert_eq!(blake3::hash(&bytes), *hash);
    verify(&source, &manifest)?;

    bytes[size - 1] ^= 1;
    fs::write(path, bytes)?;
    assert!(verify(&source, &manifest).is_err());
    Ok(())
}
