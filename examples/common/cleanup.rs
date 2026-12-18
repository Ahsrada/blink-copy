//! Only remove verified small-file fixtures by their original identities.
use crate::{
    common::{Manifest, Result, SMALL_BYTES},
    pinned::{FileId, open},
};
use std::{
    fs::{self, File},
    io::{self, Read},
    os::windows::io::AsRawHandle,
    path::PathBuf,
    ptr,
};
use windows_sys::Win32::Storage::FileSystem::{
    FILE_DISPOSITION_INFO, FileDispositionInfo, SetFileInformationByHandle,
};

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

// Pin directories without delete sharing. For cleanup, transition to a
// delete-capable handle and recheck identity before using it.
pub(crate) struct Directory {
    pub path: PathBuf,
    guard: File,
    id: FileId,
}

impl Directory {
    pub fn pin(path: PathBuf) -> Result<Self> {
        let (guard, id) = open(&path, true, false)?;
        Ok(Self { path, guard, id })
    }

    pub fn create(path: PathBuf) -> Result<Self> {
        fs::create_dir(&path)?;
        Self::pin(path)
    }

    pub fn remove_empty(self) -> Result<()> {
        drop(self.guard);
        let (file, id) = open(&self.path, true, true)?;
        if self.id != id {
            return Err(format!("Directory changed at {}", self.path.display()).into());
        }
        remove(file)
    }

    pub fn inventory(&self, manifest: &Manifest) -> Result<Vec<FileId>> {
        // Preflight delete access and link counts for the whole data set before
        // deleting anything. Requesting DELETE alone does not mark a file.
        manifest
            .files
            .keys()
            .map(|name| open(&self.path.join(name), false, true).map(|(_, id)| id))
            .collect()
    }

    pub fn remove_data(self, manifest: &Manifest, ids: Vec<FileId>) -> Result<()> {
        if manifest.file_size != SMALL_BYTES || manifest.files.len() != ids.len() {
            return Err("Unexpected benchmark inventory".into());
        }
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
