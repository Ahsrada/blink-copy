use super::{Key, Registry, conflict};
use std::{
    io,
    os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle},
    ptr::{null, null_mut},
};
use windows_sys::Win32::{
    Foundation::{
        ERROR_FILE_NOT_FOUND, ERROR_MORE_DATA, ERROR_PATH_NOT_FOUND, ERROR_SUCCESS,
        INVALID_HANDLE_VALUE,
    },
    Storage::FileSystem::{CommitTransaction, CreateTransaction},
    System::Registry::{
        HKEY, HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, KEY_READ, KEY_SET_VALUE, KEY_WOW64_64KEY,
        REG_CREATED_NEW_KEY, REG_SZ, RegCloseKey, RegCreateKeyTransactedW, RegDeleteKeyTransactedW,
        RegOpenKeyTransactedW, RegQueryInfoKeyW, RegQueryValueExW, RegSetValueExW,
    },
    UI::Shell::{SHCNE_ASSOCCHANGED, SHCNF_IDLIST, SHChangeNotify},
};

pub(crate) fn wide(value: &str) -> Vec<u16> {
    value.encode_utf16().chain([0]).collect()
}

pub(crate) fn check(code: u32) -> io::Result<()> {
    match code {
        ERROR_SUCCESS => Ok(()),
        _ => Err(io::Error::from_raw_os_error(code as i32)),
    }
}

pub(crate) struct OpenKey(pub(crate) HKEY);

impl Drop for OpenKey {
    fn drop(&mut self) {
        // SAFETY: only successful registry opens and creates yield an OpenKey.
        unsafe { RegCloseKey(self.0) };
    }
}

impl OpenKey {
    pub(crate) fn set_string(&self, name: &str, content: &str) -> io::Result<()> {
        let data = wide(content);
        // SAFETY: the byte length includes exactly one NUL code unit.
        check(unsafe {
            RegSetValueExW(
                self.0,
                wide(name).as_ptr(),
                0,
                REG_SZ,
                data.as_ptr().cast(),
                size_of_val(data.as_slice()) as u32,
            )
        })
    }

    pub(crate) fn matches(&self, key: &Key) -> io::Result<bool> {
        let (mut children, mut values) = (0, 0);
        // SAFETY: the two requested counts have live output slots.
        check(unsafe {
            RegQueryInfoKeyW(
                self.0,
                null_mut(),
                null_mut(),
                null(),
                &mut children,
                null_mut(),
                null_mut(),
                &mut values,
                null_mut(),
                null_mut(),
                null_mut(),
                null_mut(),
            )
        })?;
        if children != key.children || values as usize != key.values.len() {
            return Ok(false);
        }
        for (name, expected) in &key.values {
            let expected = wide(expected);
            let mut data = vec![0u16; expected.len()];
            let mut bytes = size_of_val(data.as_slice()) as u32;
            let mut kind = 0;
            // SAFETY: the buffer is sized for the exact UTF-16 REG_SZ including
            // its terminator. A larger or malformed value cannot match.
            let status = unsafe {
                RegQueryValueExW(
                    self.0,
                    wide(name).as_ptr(),
                    null(),
                    &mut kind,
                    data.as_mut_ptr().cast(),
                    &mut bytes,
                )
            };
            if matches!(status, ERROR_FILE_NOT_FOUND | ERROR_MORE_DATA) {
                return Ok(false);
            }
            check(status)?;
            if kind != REG_SZ || bytes as usize != size_of_val(data.as_slice()) || data != expected
            {
                return Ok(false);
            }
        }
        Ok(true)
    }
}

// KTM aborts the pending registry transaction when its last handle closes.
// The static verbs always require this transaction.
pub(crate) struct Transaction(OwnedHandle);

impl Transaction {
    pub(crate) fn begin() -> io::Result<Self> {
        // SAFETY: all optional inputs are null and KTM supplies the defaults.
        let raw = unsafe { CreateTransaction(null_mut(), null_mut(), 0, 0, 0, 0, null()) };
        if raw == INVALID_HANDLE_VALUE {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: CreateTransaction transfers ownership of a CloseHandle handle.
        Ok(Self(unsafe { OwnedHandle::from_raw_handle(raw) }))
    }

    fn open(&self, root: HKEY, path: &str) -> io::Result<Option<OpenKey>> {
        let mut key = null_mut();
        // SAFETY: root is a predefined key. The path, transaction and output
        // slot remain valid for the call. No handle escapes the transaction.
        let status = unsafe {
            RegOpenKeyTransactedW(
                root,
                wide(path).as_ptr(),
                0,
                KEY_READ | KEY_WOW64_64KEY,
                &mut key,
                self.0.as_raw_handle(),
                null(),
            )
        };
        match status {
            ERROR_FILE_NOT_FOUND | ERROR_PATH_NOT_FOUND => Ok(None),
            ERROR_SUCCESS => Ok(Some(OpenKey(key))),
            _ => Err(io::Error::from_raw_os_error(status as i32)),
        }
    }
}

impl Registry for Transaction {
    fn machine_exists(&self, path: &str) -> io::Result<bool> {
        Ok(self.open(HKEY_LOCAL_MACHINE, path)?.is_some())
    }

    fn matches(&self, key: &Key) -> io::Result<Option<bool>> {
        self.open(HKEY_CURRENT_USER, &key.path)?
            .map(|opened| opened.matches(key))
            .transpose()
    }

    fn create(&mut self, key: &Key) -> io::Result<()> {
        let mut handle = null_mut();
        let mut disposition = 0;
        // SAFETY: both output slots are writable. Only the current user's
        // explicit path is opened and the default security descriptor is used.
        check(unsafe {
            RegCreateKeyTransactedW(
                HKEY_CURRENT_USER,
                wide(&key.path).as_ptr(),
                0,
                null(),
                0,
                KEY_SET_VALUE | KEY_WOW64_64KEY,
                null(),
                &mut handle,
                &mut disposition,
                self.0.as_raw_handle(),
                null(),
            )
        })?;
        let opened = OpenKey(handle);
        if disposition != REG_CREATED_NEW_KEY {
            return Err(conflict(&key.path));
        }
        for (name, content) in &key.values {
            opened.set_string(name, content)?;
        }
        Ok(())
    }

    fn remove(&mut self, key: &Key) -> io::Result<()> {
        // SAFETY: the path is NUL-terminated and this is a nonrecursive delete
        // within the same transaction that checked the complete key.
        check(unsafe {
            RegDeleteKeyTransactedW(
                HKEY_CURRENT_USER,
                wide(&key.path).as_ptr(),
                KEY_WOW64_64KEY,
                0,
                self.0.as_raw_handle(),
                null(),
            )
        })
    }

    fn commit(self) -> io::Result<()> {
        // SAFETY: the transaction is owned until the synchronous call returns.
        if unsafe { CommitTransaction(self.0.as_raw_handle()) } == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }
}

pub(crate) fn notify() {
    // SAFETY: association change notifications require two null item pointers.
    unsafe { SHChangeNotify(SHCNE_ASSOCCHANGED as i32, SHCNF_IDLIST, null(), null()) };
}
