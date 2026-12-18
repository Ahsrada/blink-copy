//! Metadata-only Cloud Files checks shared by Explorer and the copy engine.
//! A configured folder is sufficient to *exclude* a move. Accepting a cloud
//! reparse point additionally requires its live tag and the sync root's file ID.
use std::{
    ffi::{OsString, c_void},
    fs::File,
    io::{self, ErrorKind},
    mem::transmute,
    os::windows::{
        ffi::{OsStrExt, OsStringExt},
        fs::OpenOptionsExt,
        io::AsRawHandle,
    },
    path::{Component, Path, PathBuf, Prefix},
    ptr::{null, null_mut},
    sync::{LazyLock, OnceLock},
};
use windows_sys::{
    Win32::{
        Foundation::{ERROR_SUCCESS, FARPROC, HANDLE, S_OK},
        Globalization::{CSTR_EQUAL, CompareStringOrdinal},
        Storage::{
            CloudFilters::{
                CF_PLACEHOLDER_STATE_INVALID, CF_PLACEHOLDER_STATE_PARTIAL,
                CF_PLACEHOLDER_STATE_PARTIALLY_ON_DISK, CF_PLACEHOLDER_STATE_PLACEHOLDER,
                CF_PLACEHOLDER_STATE_SYNC_ROOT, CF_SYNC_ROOT_BASIC_INFO, CF_SYNC_ROOT_INFO_BASIC,
            },
            FileSystem::{
                BY_HANDLE_FILE_INFORMATION, FILE_ATTRIBUTE_DEVICE, FILE_ATTRIBUTE_DIRECTORY,
                FILE_ATTRIBUTE_OFFLINE, FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS,
                FILE_ATTRIBUTE_RECALL_ON_OPEN, FILE_ATTRIBUTE_REPARSE_POINT,
                FILE_ATTRIBUTE_TAG_INFO, FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT,
                FILE_READ_ATTRIBUTES, FileAttributeTagInfo, GetFileInformationByHandle,
                GetFileInformationByHandleEx,
            },
        },
        System::{
            LibraryLoader::{
                GetModuleHandleW, GetProcAddress, LOAD_LIBRARY_SEARCH_SYSTEM32, LoadLibraryExW,
            },
            Registry::{
                HKEY_CURRENT_USER, KEY_ENUMERATE_SUB_KEYS, RRF_RT_REG_SZ, RegCloseKey,
                RegEnumKeyExW, RegGetValueW, RegOpenKeyExW,
            },
            SystemServices::{IO_REPARSE_TAG_CLOUD, IO_REPARSE_TAG_CLOUD_MASK},
        },
    },
    core::{HRESULT, w},
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum State {
    Local,
    Ready,
    Online,
}

/// EXE only. Opt out of compatibility masking of Cloud Files attributes.
/// Never change the shell host's process-wide settings from our DLL.
pub(crate) fn expose_placeholders() {
    let module = unsafe { GetModuleHandleW(w!("ntdll.dll")) };
    if !module.is_null()
        && let Some(proc) = unsafe {
            GetProcAddress(
                module,
                c"RtlSetProcessPlaceholderCompatibilityMode".as_ptr().cast(),
            )
        }
    {
        const PHCM_EXPOSE_PLACEHOLDERS: i8 = 2;
        // SAFETY: ntdll stays mapped for the process lifetime. The optional
        // export has signature CHAR NTAPI (CHAR) on supported Windows.
        let set: unsafe extern "system" fn(i8) -> i8 = unsafe { transmute(proc) };
        unsafe { set(PHCM_EXPOSE_PLACEHOLDERS) };
    }
}

// CldApi is optional on older Windows. Keep one reference for the lifetime of
// the function pointers and never search the current directory or PATH.
pub(crate) fn api(name: &'static [u8]) -> FARPROC {
    static DLL: OnceLock<usize> = OnceLock::new();
    let module = *DLL.get_or_init(|| unsafe {
        LoadLibraryExW(w!("cldapi.dll"), null_mut(), LOAD_LIBRARY_SEARCH_SYSTEM32) as usize
    });
    if module == 0 || name.last() != Some(&0) {
        return None;
    }
    unsafe { GetProcAddress(module as _, name.as_ptr()) }
}

struct Root {
    path: PathBuf,
    id: OnceLock<Option<u64>>,
}

fn disk(path: &Path) -> Option<u8> {
    let Component::Prefix(prefix) = path.components().next()? else {
        return None;
    };
    match prefix.kind() {
        Prefix::Disk(d) | Prefix::VerbatimDisk(d) if path.has_root() => Some(d),
        _ => None,
    }
}

impl Root {
    fn new(path: PathBuf) -> Option<Self> {
        disk(&path)?;
        if path.file_name().is_none()
            || path.components().skip(2).any(|part| {
                !matches!(part, Component::Normal(name) if !name.as_encoded_bytes().contains(&b':'))
            })
        {
            return None;
        }
        Some(Self {
            path,
            id: OnceLock::new(),
        })
    }

    fn contains(&self, path: &Path) -> bool {
        if disk(path) != disk(&self.path) {
            return false;
        }
        let mut parts = path.components().skip(2);
        for root in self.path.components().skip(2) {
            let Some(Component::Normal(name)) = parts.next() else {
                return false;
            };
            let base = root.as_os_str();
            if name.eq_ignore_ascii_case(base) {
                continue;
            }
            if name.is_ascii() && base.is_ascii() {
                return false;
            }
            let a: Vec<_> = name.encode_wide().collect();
            let b: Vec<_> = base.encode_wide().collect();
            // Compare native components, including unpaired UTF-16 units.
            if unsafe {
                CompareStringOrdinal(a.as_ptr(), a.len() as i32, b.as_ptr(), b.len() as i32, 1)
            } != CSTR_EQUAL
            {
                return false;
            }
        }
        !parts.any(|c| matches!(c, Component::ParentDir))
    }

    fn file_id(&self) -> Option<u64> {
        *self.id.get_or_init(|| {
            let dir = File::options()
                .access_mode(FILE_READ_ATTRIBUTES)
                .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
                .open(&self.path)
                .ok()?;
            let mut info = BY_HANDLE_FILE_INFORMATION::default();
            if unsafe { GetFileInformationByHandle(dir.as_raw_handle(), &mut info) } == 0
                || info.dwFileAttributes & FILE_ATTRIBUTE_DIRECTORY == 0
            {
                return None;
            }
            Some((u64::from(info.nFileIndexHigh) << 32) | u64::from(info.nFileIndexLow))
        })
    }
}

/// Explorer takes a fresh snapshot per selection. The transfer EXE reuses its
/// snapshot across workers and repeated metadata checks during the job.
pub(crate) struct Accounts(Vec<Root>);

static ACCOUNTS: LazyLock<Accounts> = LazyLock::new(Accounts::load);

fn configured_roots() -> Vec<Root> {
    let mut roots: Vec<_> = ["OneDrive", "OneDriveConsumer", "OneDriveCommercial"]
        .into_iter()
        .filter_map(std::env::var_os)
        .filter_map(|p| Root::new(p.into()))
        .collect();
    // Commercial accounts can have distinct roots not present in the environment.
    let mut accounts = null_mut();
    if unsafe {
        RegOpenKeyExW(
            HKEY_CURRENT_USER,
            w!("Software\\Microsoft\\OneDrive\\Accounts"),
            0,
            KEY_ENUMERATE_SUB_KEYS,
            &mut accounts,
        )
    } != ERROR_SUCCESS
    {
        return roots;
    }
    let mut folder = vec![0u16; 32768];
    for index in 0..256 {
        let mut key = [0u16; 256];
        let mut len = key.len() as u32;
        if unsafe {
            RegEnumKeyExW(
                accounts,
                index,
                key.as_mut_ptr(),
                &mut len,
                null(),
                null_mut(),
                null_mut(),
                null_mut(),
            )
        } != ERROR_SUCCESS
        {
            break;
        }
        let mut bytes = (folder.len() * 2) as u32;
        if unsafe {
            RegGetValueW(
                accounts,
                key.as_ptr(),
                w!("UserFolder"),
                RRF_RT_REG_SZ,
                null_mut(),
                folder.as_mut_ptr().cast(),
                &mut bytes,
            )
        } == ERROR_SUCCESS
            && let Some(value) = folder[..bytes as usize / 2].strip_suffix(&[0])
            && !value.contains(&0)
            && let Some(root) = Root::new(OsString::from_wide(value).into())
            && !roots.iter().any(|r| r.path == root.path)
        {
            roots.push(root);
        }
    }
    unsafe { RegCloseKey(accounts) };
    roots
}

#[cfg(test)]
static TEST_ROOTS: std::sync::Mutex<Vec<Root>> = std::sync::Mutex::new(Vec::new());

#[cfg(test)]
pub(crate) fn set_test_root(path: &Path) {
    TEST_ROOTS
        .lock()
        .unwrap()
        .push(Root::new(path.to_owned()).unwrap());
}

impl Accounts {
    pub(crate) fn load() -> Self {
        Self(configured_roots())
    }

    fn matches_root(&self, path: &Path, id: Option<u64>) -> bool {
        if !path.is_absolute() {
            return std::path::absolute(path).is_ok_and(|full| self.matches_root(&full, id));
        }
        let matches = |r: &Root| r.contains(path) && (id.is_none() || r.file_id() == id);
        #[cfg(test)]
        if TEST_ROOTS.lock().unwrap().iter().any(matches) {
            return true;
        }
        self.0.iter().any(matches)
    }

    pub(crate) fn contains(&self, path: &Path) -> bool {
        self.matches_root(path, None)
    }

    /// Call on a no-follow handle, after validating its parents root-to-leaf.
    pub(crate) fn classify(&self, path: &Path, file: &File) -> io::Result<State> {
        let mut info = FILE_ATTRIBUTE_TAG_INFO::default();
        if unsafe {
            GetFileInformationByHandleEx(
                file.as_raw_handle(),
                FileAttributeTagInfo,
                (&raw mut info).cast(),
                size_of::<FILE_ATTRIBUTE_TAG_INFO>() as u32,
            )
        } == 0
        {
            return Err(io::Error::last_os_error());
        }
        let state = state(info.FileAttributes, info.ReparseTag)?;
        if state != State::Local
            && !sync_root_id(file).is_some_and(|id| self.matches_root(path, Some(id)))
        {
            return Err(ErrorKind::Unsupported.into());
        }
        Ok(state)
    }
}

pub(crate) fn in_onedrive(path: &Path) -> bool {
    ACCOUNTS.contains(path)
}

pub(crate) fn classify(path: &Path, file: &File) -> io::Result<State> {
    ACCOUNTS.classify(path, file)
}

fn sync_root_id(file: &File) -> Option<u64> {
    type GetRoot = unsafe extern "system" fn(HANDLE, i32, *mut c_void, u32, *mut u32) -> HRESULT;
    // SAFETY: exact CfGetSyncRootInfoByHandle signature. The handle only needs
    // FILE_READ_ATTRIBUTES and the result buffer matches the requested class.
    let get: GetRoot = unsafe { transmute(api(b"CfGetSyncRootInfoByHandle\0")?) };
    let mut info = CF_SYNC_ROOT_BASIC_INFO::default();
    let result = unsafe {
        get(
            file.as_raw_handle(),
            CF_SYNC_ROOT_INFO_BASIC,
            (&raw mut info).cast(),
            size_of::<CF_SYNC_ROOT_BASIC_INFO>() as u32,
            null_mut(),
        )
    };
    (result == S_OK && info.SyncRootFileId != 0).then_some(info.SyncRootFileId as u64)
}

const RECALL: u32 =
    FILE_ATTRIBUTE_OFFLINE | FILE_ATTRIBUTE_RECALL_ON_OPEN | FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS;

fn state(attr: u32, tag: u32) -> io::Result<State> {
    if attr & (FILE_ATTRIBUTE_DEVICE | FILE_ATTRIBUTE_REPARSE_POINT | RECALL) == 0 {
        return Ok(State::Local);
    }
    if attr & (FILE_ATTRIBUTE_DEVICE | FILE_ATTRIBUTE_REPARSE_POINT) != FILE_ATTRIBUTE_REPARSE_POINT
        || tag & !IO_REPARSE_TAG_CLOUD_MASK != IO_REPARSE_TAG_CLOUD
    {
        return Err(ErrorKind::Unsupported.into());
    }
    type GetState = unsafe extern "system" fn(u32, u32) -> u32;
    let proc = api(b"CfGetPlaceholderStateFromAttributeTag\0").ok_or(ErrorKind::Unsupported)?;
    // SAFETY: exact signature of CfGetPlaceholderStateFromAttributeTag.
    let get: GetState = unsafe { transmute(proc) };
    let flags = unsafe { get(attr, tag) };
    if flags == CF_PLACEHOLDER_STATE_INVALID
        || flags & CF_PLACEHOLDER_STATE_PLACEHOLDER == 0
        || (flags & CF_PLACEHOLDER_STATE_SYNC_ROOT != 0 && attr & FILE_ATTRIBUTE_DIRECTORY == 0)
    {
        return Err(ErrorKind::Unsupported.into());
    }
    if flags & (CF_PLACEHOLDER_STATE_PARTIAL | CF_PLACEHOLDER_STATE_PARTIALLY_ON_DISK) != 0
        || attr & RECALL != 0
    {
        Ok(State::Online)
    } else {
        Ok(State::Ready)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows_sys::Win32::System::SystemServices::{
        IO_REPARSE_TAG_CLOUD_6, IO_REPARSE_TAG_CLOUD_7, IO_REPARSE_TAG_MOUNT_POINT,
        IO_REPARSE_TAG_SYMLINK,
    };

    #[test]
    fn account_matching_uses_whole_native_path_components() {
        let root = Root::new(PathBuf::from(r"C:\Users\Å\내 파일")).unwrap();
        assert!(root.contains(Path::new(r"c:\users\å\내 파일")));
        assert!(root.contains(Path::new(r"\\?\C:\USERS\Å\내 파일\foo.bin")));
        for path in [
            r"C:\Users\Å\내 파일 copy\foo.bin",
            r"D:\Users\Å\내 파일",
            r"C:\Users\Å\내 파일\..\elsewhere",
            r"\\server\Users\Å\내 파일",
        ] {
            assert!(!root.contains(Path::new(path)));
        }
        for path in [r"C:\", r"C:relative", r"foo", r"C:\foo\..\bar", r"C:\a:ads"] {
            assert!(Root::new(path.into()).is_none());
        }
    }

    #[test]
    fn cloud_files_require_a_real_cloud_tag_and_readiness() {
        let point = FILE_ATTRIBUTE_REPARSE_POINT;
        assert_eq!(state(0, 0).unwrap(), State::Local);
        assert!(state(FILE_ATTRIBUTE_OFFLINE, 0).is_err());
        assert!(state(FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS, 0).is_err());
        for tag in [IO_REPARSE_TAG_SYMLINK, IO_REPARSE_TAG_MOUNT_POINT, 0] {
            assert!(state(point, tag).is_err());
        }
        if api(b"CfGetPlaceholderStateFromAttributeTag\0").is_none() {
            assert!(state(point, IO_REPARSE_TAG_CLOUD_6).is_err());
            return;
        }
        assert_eq!(state(point, IO_REPARSE_TAG_CLOUD_6).unwrap(), State::Ready);
        assert_eq!(
            state(point | FILE_ATTRIBUTE_DIRECTORY, IO_REPARSE_TAG_CLOUD_7).unwrap(),
            State::Ready
        );
        for recall in [
            FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS,
            FILE_ATTRIBUTE_RECALL_ON_OPEN,
            FILE_ATTRIBUTE_OFFLINE,
        ] {
            assert_eq!(
                state(point | recall, IO_REPARSE_TAG_CLOUD_6).unwrap(),
                State::Online
            );
        }
    }
}
