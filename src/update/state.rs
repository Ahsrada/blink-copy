use super::{
    CURRENT,
    archive::FILES,
    install::{invalid, read, write},
    version,
};
use crate::win32;
use std::{
    fs, io,
    path::Path,
    ptr::{null, null_mut},
};
use windows_sys::Win32::{
    Foundation::LocalFree,
    Security::Cryptography::{
        CRYPT_INTEGER_BLOB, CRYPTPROTECT_UI_FORBIDDEN, CryptProtectData, CryptUnprotectData,
    },
};

pub(super) type Digest = [u8; 32];
pub(super) type Entry = (Option<Digest>, Digest);
type Record = (String, String, String, bool, bool, Vec<Entry>);

#[derive(Clone, Copy, PartialEq)]
pub(super) enum Phase {
    Ready,
    Applying,
    Installed,
    Restored,
}

impl Phase {
    pub(super) fn name(self) -> &'static str {
        match self {
            Self::Ready => "ready",
            Self::Applying => "applying",
            Self::Installed => "installed",
            Self::Restored => "restored",
        }
    }
}

pub(super) struct State {
    pub from: String,
    pub to: String,
    pub enabled: bool,
    pub licenses: bool,
    pub entries: Vec<Entry>,
    pub phase: Phase,
}

fn binding(work: &Path) -> io::Result<String> {
    Ok(format!(
        "Blink Copy 1 {:?} {:?}",
        fs::canonicalize(work)?,
        win32::file_id(work)?
    ))
}

impl State {
    pub(super) fn save(&self, work: &Path) -> io::Result<()> {
        let data = serde_json::to_vec(&(
            binding(work)?,
            &self.from,
            &self.to,
            self.enabled,
            self.licenses,
            &self.entries,
        ))?;
        write(&work.join(self.phase.name()), &protect(data, true)?)
    }

    pub(super) fn load(work: &Path) -> io::Result<Self> {
        let mut found = None;
        for phase in [
            Phase::Ready,
            Phase::Applying,
            Phase::Installed,
            Phase::Restored,
        ] {
            if work.join(phase.name()).try_exists()? && found.replace(phase).is_some() {
                return Err(invalid());
            }
        }
        let phase = found.ok_or_else(invalid)?;
        let bytes = read(&work.join(phase.name()), 65536)?;
        let (id, from, to, enabled, licenses, entries): Record =
            serde_json::from_slice(&protect(bytes, false)?)?;
        if id != binding(work)?
            || (from != CURRENT && to != CURRENT)
            || version(&from).is_none()
            || version(&to) <= version(&from)
            || entries.len() != FILES.len()
            || !matches!(entries.last(), Some((Some(old), new)) if old != new)
        {
            return Err(invalid());
        }
        Ok(Self {
            from,
            to,
            enabled,
            licenses,
            entries,
            phase,
        })
    }

    pub(super) fn mark(&mut self, work: &Path, phase: Phase) -> io::Result<()> {
        let next = work.join(phase.name());
        if next.try_exists()? {
            return Err(invalid());
        }
        fs::rename(work.join(self.phase.name()), next)?;
        self.phase = phase;
        Ok(())
    }
}

fn protect(mut bytes: Vec<u8>, seal: bool) -> io::Result<Vec<u8>> {
    let input = CRYPT_INTEGER_BLOB {
        cbData: bytes.len() as u32,
        pbData: bytes.as_mut_ptr(),
    };
    let mut out = CRYPT_INTEGER_BLOB::default();
    let ok = unsafe {
        if seal {
            CryptProtectData(
                &input,
                null(),
                null(),
                null(),
                null(),
                CRYPTPROTECT_UI_FORBIDDEN,
                &mut out,
            )
        } else {
            CryptUnprotectData(
                &input,
                null_mut(),
                null(),
                null(),
                null(),
                CRYPTPROTECT_UI_FORBIDDEN,
                &mut out,
            )
        }
    };
    if ok == 0 {
        return Err(io::Error::last_os_error());
    }
    let result = unsafe { std::slice::from_raw_parts(out.pbData, out.cbData as usize).to_vec() };
    unsafe { LocalFree(out.pbData.cast()) };
    Ok(result)
}
