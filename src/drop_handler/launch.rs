//! The shell passes a bounded, private memory mapping to the sibling EXE.
//! No user path is interpreted as an option, script or named IPC endpoint.
use std::{
    ffi::OsString,
    io,
    os::windows::{
        ffi::{OsStrExt, OsStringExt},
        io::{FromRawHandle, OwnedHandle},
        process::CommandExt,
    },
    path::{Path, PathBuf},
    process::{Command, Stdio},
    ptr::{null, null_mut},
};
use windows_sys::Win32::{
    Foundation::{HMODULE, INVALID_HANDLE_VALUE},
    System::{
        LibraryLoader::{
            GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS, GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT,
            GetModuleFileNameW, GetModuleHandleExW,
        },
        Memory::{
            CreateFileMappingW, FILE_MAP_WRITE, MapViewOfFile, PAGE_READWRITE, UnmapViewOfFile,
        },
        Registry::HKEY_CURRENT_USER,
        Threading::CREATE_NO_WINDOW,
    },
};

fn filename(module: HMODULE) -> Option<PathBuf> {
    let mut buf = vec![0u16; 32768];
    let n = unsafe { GetModuleFileNameW(module, buf.as_mut_ptr(), buf.len() as u32) } as usize;
    (n > 0 && n < buf.len()).then(|| PathBuf::from(OsString::from_wide(&buf[..n])))
}

#[path = "../shell/registration.rs"]
mod registration;

// Explorer can keep a handler loaded after unregistration. Recheck registration
// both before offering the verb and before launching. Never launch a registry path.
pub(super) fn registered_app() -> Option<PathBuf> {
    if !filename(null_mut())?
        .file_name()?
        .eq_ignore_ascii_case("explorer.exe")
    {
        return None;
    }
    let mut module = null_mut();
    // SAFETY: this function belongs to the module while the host holds a ref.
    unsafe {
        if GetModuleHandleExW(
            GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS | GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT,
            registered_app as *const () as *const u16,
            &mut module,
        ) == 0
        {
            return None;
        }
    }
    let library = filename(module)?;
    let app = library.with_file_name("blink-copy.exe");
    if library != app.with_file_name(registration::DLL) {
        return None;
    }
    for key in registration::current_keys(&app).ok()? {
        let opened = registration::open(HKEY_CURRENT_USER, &key.path).ok()??;
        if !opened.matches(&key).ok()? {
            return None;
        }
    }
    app.is_file().then_some(app)
}

pub(super) struct Job {
    app: PathBuf,
    words: Vec<u16>,
}
impl Job {
    pub(super) fn new(app: PathBuf, files: &[PathBuf], dest: &Path) -> Option<Self> {
        if files.is_empty() || files.len() > 10000 {
            return None;
        }
        let mut words = Vec::new();
        for path in files.iter().map(PathBuf::as_path).chain([dest]) {
            let start = words.len();
            words.extend(path.as_os_str().encode_wide());
            if words.len() - start > 32767 || words[start..].contains(&0) {
                return None;
            }
            words.push(0);
            if words.len() > 8 * 1024 * 1024 {
                return None;
            }
        }
        Some(Self { app, words })
    }
    fn mapping(&self) -> io::Result<OwnedHandle> {
        let bytes = self.words.len() * 2;
        // SAFETY: an unnamed page-file-backed section of exactly bytes. The
        // initialized view is unmapped before the handle is passed to the child.
        unsafe {
            let raw = CreateFileMappingW(
                INVALID_HANDLE_VALUE,
                null(),
                PAGE_READWRITE,
                0,
                bytes as u32,
                null(),
            );
            if raw.is_null() {
                return Err(io::Error::last_os_error());
            }
            let handle = OwnedHandle::from_raw_handle(raw);
            let view = MapViewOfFile(raw, FILE_MAP_WRITE, 0, 0, bytes);
            if view.Value.is_null() {
                return Err(io::Error::last_os_error());
            }
            std::ptr::copy_nonoverlapping(
                self.words.as_ptr(),
                view.Value.cast::<u16>(),
                self.words.len(),
            );
            UnmapViewOfFile(view);
            Ok(handle)
        }
    }
    pub(super) fn start(self, moving: bool) -> io::Result<()> {
        if registered_app().as_ref() != Some(&self.app) {
            return Err(io::Error::other("Integration disabled"));
        }
        let mapping = self.mapping()?;
        // The drop command decides the verb. No clipboard lookup or synthetic
        // key is needed. Only the child reads this anonymous mapping.
        Command::new(&self.app)
            .args(["gui", if moving { "shell-move" } else { "shell-copy" }])
            .arg((self.words.len() * 2).to_string())
            .stdin(Stdio::from(mapping))
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .creation_flags(CREATE_NO_WINDOW)
            .spawn()?;
        Ok(())
    }
}

#[cfg(test)]
#[path = "../shell_input.rs"]
mod input;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn large_selection_round_trips_through_a_child_without_the_clipboard() {
        const MARKER: &str = "BLINK_COPY_MAPPING_TEST_SIZE";
        let files: Vec<_> = (0..10_000)
            .map(|n| PathBuf::from(format!(r"D:\테스트\file {n}.bin")))
            .collect();
        let dest = Path::new(r"E:\파일");
        if let Some(size) = std::env::var_os(MARKER) {
            let (received, to) = input::receive(&size).unwrap();
            assert_eq!(received, files);
            assert_eq!(to, dest);
            return;
        }
        let job = Job::new(std::env::current_exe().unwrap(), &files, dest).unwrap();
        let result = Command::new(&job.app)
            .args([
                "--exact",
                "launch::tests::large_selection_round_trips_through_a_child_without_the_clipboard",
            ])
            .env(MARKER, (job.words.len() * 2).to_string())
            .stdin(Stdio::from(job.mapping().unwrap()))
            .output()
            .unwrap();
        assert!(
            result.status.success() && String::from_utf8_lossy(&result.stdout).contains("1 passed"),
            "{result:?}"
        );
    }
}
