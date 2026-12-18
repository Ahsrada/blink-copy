//! Fallback for systems without a working registry transaction manager.
//! Writes are visible one at a time. Compensate in reverse order on error.
use super::{Key, Registry, conflict, needs_change, registered};
use crate::shell::registry::{OpenKey, check, wide};
use std::{io, ptr::null_mut};
use windows_sys::Win32::{
    Foundation::{
        ERROR_CALL_NOT_IMPLEMENTED, ERROR_FILE_NOT_FOUND, ERROR_NOT_SUPPORTED,
        ERROR_PATH_NOT_FOUND, ERROR_RM_NOT_ACTIVE, ERROR_SUCCESS,
    },
    System::Registry::{
        HKEY, HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, KEY_QUERY_VALUE, KEY_SET_VALUE,
        KEY_WOW64_64KEY, REG_CREATED_NEW_KEY, REG_OPTION_OPEN_LINK, RegCreateKeyExW,
        RegDeleteKeyExW, RegOpenKeyExW,
    },
};

// The transaction and every transacted key have been dropped before retry.
// Never retry a permission, ownership, sharing or transaction conflict.
pub(super) fn if_unsupported(
    result: io::Result<bool>,
    retry: impl FnOnce() -> io::Result<bool>,
) -> io::Result<bool> {
    match result {
        Err(e)
            if matches!(
                e.raw_os_error().map(|n| n as u32),
                Some(ERROR_RM_NOT_ACTIVE | ERROR_NOT_SUPPORTED | ERROR_CALL_NOT_IMPLEMENTED)
            ) =>
        {
            retry()
        }
        other => other,
    }
}

pub(super) struct Current;

fn open(root: HKEY, path: &str) -> io::Result<Option<OpenKey>> {
    let mut handle = null_mut();
    // SAFETY: root is a predefined hive. Inspect the leaf itself, not a link target.
    let result = unsafe {
        RegOpenKeyExW(
            root,
            wide(path).as_ptr(),
            REG_OPTION_OPEN_LINK,
            KEY_QUERY_VALUE | KEY_WOW64_64KEY,
            &mut handle,
        )
    };
    match result {
        ERROR_SUCCESS => Ok(Some(OpenKey(handle))),
        ERROR_FILE_NOT_FOUND | ERROR_PATH_NOT_FOUND => Ok(None),
        other => Err(io::Error::from_raw_os_error(other as i32)),
    }
}

fn recovery_error(error: io::Error, recovery: io::Error) -> io::Error {
    io::Error::other(format!(
        "탐색기 연동 실패  {error} · 이전 상태 복구 실패  {recovery}"
    ))
}

impl Registry for Current {
    fn machine_exists(&self, path: &str) -> io::Result<bool> {
        Ok(open(HKEY_LOCAL_MACHINE, path)?.is_some())
    }

    fn matches(&self, key: &Key) -> io::Result<Option<bool>> {
        open(HKEY_CURRENT_USER, &key.path)?
            .map(|k| k.matches(key))
            .transpose()
    }

    fn create(&mut self, key: &Key) -> io::Result<()> {
        let mut handle = null_mut();
        let mut disposition = 0;
        // SAFETY: output slots and the UTF-16 path are live throughout this call.
        check(unsafe {
            RegCreateKeyExW(
                HKEY_CURRENT_USER,
                wide(&key.path).as_ptr(),
                0,
                std::ptr::null(),
                0,
                KEY_QUERY_VALUE | KEY_SET_VALUE | KEY_WOW64_64KEY,
                std::ptr::null(),
                &mut handle,
                &mut disposition,
            )
        })?;
        let opened = OpenKey(handle);
        if disposition != REG_CREATED_NEW_KEY {
            return Err(conflict(&key.path));
        }
        // Only remove a partially written key when its exact contents still
        // match the prefix that this call successfully wrote.
        let mut written = Key {
            path: key.path.clone(),
            children: 0,
            values: Vec::new(),
        };
        for (name, value) in &key.values {
            let write = opened.matches(&written).and_then(|ours| {
                if !ours {
                    return Err(conflict(&key.path));
                }
                opened.set_string(name, value)
            });
            if let Err(error) = write {
                return Err(match self.remove(&written) {
                    Ok(()) => error,
                    Err(undo) => recovery_error(error, undo),
                });
            }
            written.values.push((name, value.clone()));
        }
        Ok(())
    }

    fn remove(&mut self, key: &Key) -> io::Result<()> {
        let opened = open(HKEY_CURRENT_USER, &key.path)?.ok_or_else(|| conflict(&key.path))?;
        if key.children != 0 || !opened.matches(key)? {
            return Err(conflict(&key.path));
        }
        // SAFETY: only the exact leaf just checked, never a recursive delete.
        check(unsafe {
            RegDeleteKeyExW(
                HKEY_CURRENT_USER,
                wide(&key.path).as_ptr(),
                KEY_WOW64_64KEY,
                0,
            )
        })
    }

    fn commit(self) -> io::Result<()> {
        Ok(())
    }
}

fn step(tx: &mut impl Registry, keys: &[Key; 4], index: usize, create: bool) -> io::Result<()> {
    let key = &keys[index];
    if create {
        if index != 0 {
            // Never attach our server to a foreign CLSID, or a handler to a
            // replaced server, including while restoring a failed removal.
            let mut class = keys[0].clone();
            class.children = u32::from(index != 1);
            if tx.matches(&class)? != Some(true)
                || (index > 1 && tx.matches(&keys[1])? != Some(true))
            {
                return Err(conflict(&class.path));
            }
        }
        tx.create(key)
    } else {
        let mut leaf = key.clone();
        // The class server is removed before the class key.
        leaf.children = 0;
        tx.remove(&leaf)
    }
}

pub(super) fn change(tx: &mut impl Registry, keys: &[Key; 4], enable: bool) -> io::Result<bool> {
    if !needs_change(tx, keys, enable)? {
        return Ok(false);
    }
    let mut order = [0, 1, 2, 3];
    if !enable {
        order.reverse();
    }
    let mut completed = 0;
    let result = (|| {
        for index in order {
            step(tx, keys, index, enable)?;
            completed += 1;
        }
        if registered(tx, keys)? != enable {
            return Err(conflict(&keys[0].path));
        }
        Ok(true)
    })();
    if let Err(error) = result {
        let mut failed = None;
        for &index in order[..completed].iter().rev() {
            if let Err(e) = step(tx, keys, index, !enable) {
                failed.get_or_insert(e);
            }
        }
        return Err(match failed {
            None => error,
            Some(e) => recovery_error(error, e),
        });
    }
    result
}
