//! Give Explorer an immediate hint for committed roots. Shell delivery is
//! best-effort and never decides whether a transfer succeeded.
use crate::transfer::Change;
use std::{
    collections::HashSet,
    os::windows::ffi::OsStrExt,
    path::{Path, PathBuf},
};
use windows_sys::Win32::{
    Foundation::MAX_PATH,
    UI::Shell::{
        SHCNE_CREATE, SHCNE_DELETE, SHCNE_MKDIR, SHCNE_RENAMEFOLDER, SHCNE_RENAMEITEM, SHCNE_RMDIR,
        SHCNE_UPDATEDIR, SHCNE_UPDATEITEM,
    },
};

// SHCNF_PATHW takes ordinary, NUL-terminated paths of at most MAX_PATH
// units. Strip only the ASCII verbatim drive prefix, never truncate a name.
fn shell_path(path: &Path) -> Option<Vec<u16>> {
    let raw = path.as_os_str().as_encoded_bytes();
    let disk = raw.strip_prefix(br"\\?\").unwrap_or(raw);
    let [letter, b':', b'\\', rest @ ..] = disk else {
        return None;
    };
    // Win32 may strip trailing dots or spaces after removing the prefix.
    // Never notify about a different item that happens to normalize to it.
    if !letter.is_ascii_alphabetic()
        || rest
            .split(|c| *c == b'\\')
            .any(|part| matches!(part.last(), Some(b'.' | b' ')))
    {
        return None;
    }
    let mut wide: Vec<_> = path
        .as_os_str()
        .encode_wide()
        .skip(raw.len() - disk.len())
        .take(MAX_PATH as usize)
        .collect();
    if wide.len() == MAX_PATH as usize || wide.contains(&0) {
        return None;
    }
    wide.push(0);
    Some(wide)
}

const IMMEDIATE: usize = 8;
const MAX_FOLDERS: usize = 32;

#[cfg(test)]
type RecordedEvent = (u32, Vec<u16>, Option<Vec<u16>>);

#[derive(Default)]
pub(crate) struct Changes {
    sent: usize,
    pending: HashSet<PathBuf>,
    #[cfg(test)]
    events: Vec<RecordedEvent>,
}

impl Changes {
    pub(crate) fn notify(&mut self, event: Change<'_>) {
        match event {
            Change::Published {
                source,
                target,
                directory,
                replaced,
                renamed,
            } => {
                if renamed && !replaced {
                    let kind = if directory {
                        SHCNE_RENAMEFOLDER
                    } else {
                        SHCNE_RENAMEITEM
                    };
                    self.hint(kind, source, Some(target));
                    return;
                }
                match (directory, replaced) {
                    // A merge is visible only as its children are committed.
                    (true, true) => self.defer(target),
                    (true, false) => self.hint(SHCNE_MKDIR, target, None),
                    (false, true) => self.hint(SHCNE_UPDATEITEM, target, None),
                    (false, false) => self.hint(SHCNE_CREATE, target, None),
                }
                if renamed {
                    self.removed(source, directory);
                }
            }
            Change::Removed { source, directory } => self.removed(source, directory),
        }
    }

    fn removed(&mut self, source: &Path, directory: bool) {
        self.hint(
            if directory { SHCNE_RMDIR } else { SHCNE_DELETE },
            source,
            None,
        );
    }

    fn defer(&mut self, folder: &Path) {
        if self.pending.len() < MAX_FOLDERS && !self.pending.contains(folder) {
            self.pending.insert(folder.to_owned());
        }
    }

    fn hint(&mut self, kind: u32, first: &Path, second: Option<&Path>) {
        if self.sent < IMMEDIATE && self.send(kind, first, second).is_some() {
            self.sent += 1;
            return;
        }
        // A rename with an unrepresentable endpoint must refresh both parents.
        for parent in [Some(first), second]
            .into_iter()
            .flatten()
            .filter_map(Path::parent)
        {
            self.defer(parent);
        }
    }

    fn send(&mut self, kind: u32, first: &Path, second: Option<&Path>) -> Option<()> {
        let first = shell_path(first)?;
        let second = match second {
            Some(path) => Some(shell_path(path)?),
            None => None,
        };
        #[cfg(test)]
        self.events.push((kind, first, second));
        #[cfg(not(test))]
        {
            use windows_sys::Win32::UI::Shell::{SHCNF_FLUSHNOWAIT, SHCNF_PATHW, SHChangeNotify};
            // SAFETY: both buffers remain live throughout the call. Only
            // rename events have a second path. Do not wait for listeners.
            unsafe {
                SHChangeNotify(
                    kind as i32,
                    SHCNF_PATHW | SHCNF_FLUSHNOWAIT,
                    first.as_ptr().cast(),
                    second
                        .as_ref()
                        .map_or(std::ptr::null(), |p| p.as_ptr().cast()),
                )
            };
        }
        Some(())
    }

    fn flush(&mut self) {
        for folder in std::mem::take(&mut self.pending) {
            let _ = self.send(SHCNE_UPDATEDIR, &folder, None);
        }
    }
}

impl Drop for Changes {
    fn drop(&mut self) {
        self.flush();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn skip_ambiguous_or_nonlocal_shell_names() {
        for value in [r"\\?\D:\a.", r"\\?\D:\b \a", r"\\server\share\a", r"D:a"] {
            assert!(shell_path(Path::new(value)).is_none());
        }
    }

    #[test]
    fn only_announce_deletion_after_source_removal() {
        let source = Path::new(r"\\?\D:\원본\a");
        let target = Path::new(r"\\?\E:\대상\a");
        let mut changes = Changes::default();
        changes.notify(Change::Published {
            source,
            target,
            directory: false,
            replaced: false,
            renamed: false,
        });
        assert_eq!(changes.events.len(), 1);
        assert_eq!(changes.events[0].0, SHCNE_CREATE);
        assert_eq!(
            changes.events[0].1,
            shell_path(Path::new(r"E:\대상\a")).unwrap()
        );
        changes.notify(Change::Removed {
            source,
            directory: false,
        });
        assert_eq!(changes.events[1].0, SHCNE_DELETE);
    }

    #[test]
    fn coalesce_rename_bursts_and_never_truncate_long_items() {
        let source = Path::new(r"D:\a\old");
        let target = Path::new(r"D:\b\new");
        let mut changes = Changes::default();
        let long = Path::new(r"D:\b").join("x".repeat(MAX_PATH as usize));
        changes.hint(SHCNE_RENAMEITEM, source, Some(&long));
        assert!(changes.events.is_empty());
        assert_eq!(changes.pending.len(), 2);
        for _ in 0..100 {
            changes.notify(Change::Published {
                source,
                target,
                directory: true,
                replaced: false,
                renamed: true,
            });
        }
        assert_eq!(changes.events.len(), IMMEDIATE);
        assert_eq!(changes.events[0].0, SHCNE_RENAMEFOLDER);
        assert_eq!(changes.events[0].2, shell_path(target));
        changes.flush();
        assert_eq!(changes.events.len(), IMMEDIATE + 2);
        assert!(
            changes.events[IMMEDIATE..]
                .iter()
                .all(|e| e.0 == SHCNE_UPDATEDIR)
        );
    }
}
