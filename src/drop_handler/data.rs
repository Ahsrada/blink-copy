//! Only read the shell operation's own data object. The clipboard can describe
//! an unrelated job and must never be used to infer drop inputs.
use crate::cloud;
use std::{
    ffi::{OsString, c_void},
    fs::File,
    os::windows::{
        ffi::{OsStrExt, OsStringExt},
        fs::OpenOptionsExt,
        io::AsRawHandle,
    },
    path::{Component, Path, PathBuf},
    slice,
    time::{Duration, Instant},
};
use windows_sys::{
    Win32::{
        Foundation::{DV_E_CLIPFORMAT, DV_E_FORMATETC, HGLOBAL, S_FALSE, S_OK},
        Storage::FileSystem::{
            BY_HANDLE_FILE_INFORMATION, FILE_ATTRIBUTE_DEVICE, FILE_ATTRIBUTE_DIRECTORY,
            FILE_ATTRIBUTE_OFFLINE, FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS,
            FILE_ATTRIBUTE_RECALL_ON_OPEN, FILE_ATTRIBUTE_REPARSE_POINT,
            FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT, FILE_READ_ATTRIBUTES,
            GetDriveTypeW, GetFileAttributesW, GetFileInformationByHandle, INVALID_FILE_ATTRIBUTES,
        },
        System::{
            Com::{DVASPECT_CONTENT, FORMATETC, STGMEDIUM, TYMED_HGLOBAL},
            DataExchange::RegisterClipboardFormatW,
            Memory::{GlobalLock, GlobalSize, GlobalUnlock},
            Ole::{CF_HDROP, DROPEFFECT_COPY, DROPEFFECT_LINK, DROPEFFECT_MOVE, ReleaseStgMedium},
            WindowsProgramming::{DRIVE_FIXED, DRIVE_REMOVABLE},
        },
        UI::Shell::{
            CFSTR_FILENAMEMAPA, CFSTR_FILENAMEMAPW, CFSTR_PREFERREDDROPEFFECT, CFSTR_SHELLIDLIST,
            CFSTR_UNTRUSTEDDRAGDROP, Common::ITEMIDLIST, GPFIDL_DEFAULT, SHGetPathFromIDListEx,
        },
    },
    core::{HRESULT, IUnknown_Vtbl, PCWSTR},
};

#[path = "../shell/dropfiles.rs"]
mod dropfiles;
use dropfiles::{MAX_BYTES, MAX_PATH_UNITS, dword};
const MAX_FILES: usize = 10_000;
const SELECTION_BUDGET: Duration = Duration::from_millis(200);
type Ptr = *mut c_void;

// IDataObject (ObjIdl.h), through QueryGetData.
#[repr(C)]
struct Table {
    unknown: IUnknown_Vtbl,
    get: unsafe extern "system" fn(Ptr, *mut FORMATETC, *mut STGMEDIUM) -> HRESULT,
    get_here: Ptr,
    query: unsafe extern "system" fn(Ptr, *mut FORMATETC) -> HRESULT,
}

struct Medium(STGMEDIUM);
impl Drop for Medium {
    fn drop(&mut self) {
        // SAFETY: only a successful GetData creates Medium. Honor pUnkForRelease.
        unsafe { ReleaseStgMedium(&mut self.0) }
    }
}
struct Locked(HGLOBAL);
impl Drop for Locked {
    fn drop(&mut self) {
        unsafe { GlobalUnlock(self.0) };
    }
}

fn format(id: u16) -> FORMATETC {
    FORMATETC {
        cfFormat: id,
        dwAspect: DVASPECT_CONTENT,
        lindex: -1,
        tymed: TYMED_HGLOBAL as u32,
        ..Default::default()
    }
}

// The OLE clipboard wrapper returns DV_E_CLIPFORMAT where the folder drag
// object returns DV_E_FORMATETC for an absent optional format. A transport
// failure must not be mistaken for an absent safety marker.
fn availability(hr: HRESULT, id: u16) -> Option<Option<u16>> {
    match hr {
        S_OK => Some(Some(id)),
        DV_E_CLIPFORMAT | DV_E_FORMATETC | S_FALSE => Some(None),
        _ => None,
    }
}

struct Data(Ptr);
impl Data {
    fn table(&self) -> &Table {
        // SAFETY: constructed only during Initialize from a live IDataObject.
        unsafe { &**self.0.cast::<*const Table>() }
    }

    fn offered(&self, name: PCWSTR) -> Option<Option<u16>> {
        // Only obtain format IDs for constant shell names. Never open the clipboard.
        let id = u16::try_from(unsafe { RegisterClipboardFormatW(name) }).ok()?;
        if id == 0 {
            return None;
        }
        availability(unsafe { (self.table().query)(self.0, &mut format(id)) }, id)
    }

    fn read(&self, id: u16, limit: usize) -> Option<Vec<u8>> {
        let mut out = STGMEDIUM::default();
        if unsafe { (self.table().get)(self.0, &mut format(id), &mut out) } != S_OK {
            return None;
        }
        let medium = Medium(out);
        if medium.0.tymed != TYMED_HGLOBAL as u32 {
            return None;
        }
        let handle = unsafe { medium.0.u.hGlobal };
        if handle.is_null() {
            return None;
        }
        let len = unsafe { GlobalSize(handle) };
        if len == 0 || len > limit {
            return None;
        }
        let ptr = unsafe { GlobalLock(handle) };
        if ptr.is_null() {
            return None;
        }
        let _lock = Locked(handle);
        // SAFETY: GlobalSize bounds the locked block. Drop the lock before
        // releasing the medium, including on an early exit.
        Some(unsafe { slice::from_raw_parts(ptr.cast::<u8>(), len) }.to_vec())
    }
}

// A Shell IDList Array (CIDA) contains one absolute parent followed by
// relative children. Validate offsets, item sizes and the terminators before
// passing a combined, owned PIDL to the shell.
fn pidl(data: &[u8], offset: usize, header: usize) -> Option<&[u8]> {
    if offset < header {
        return None;
    }
    let rest = data.get(offset..)?;
    let mut pos = 0;
    loop {
        let size = u16::from_le_bytes(*rest.get(pos..)?.first_chunk()?) as usize;
        match size {
            0 => return rest.get(..pos + 2),
            1 | 2 => return None,
            _ => pos += size,
        }
        if pos > u16::MAX as usize {
            return None;
        }
    }
}

fn matching_selection(data: &[u8], sources: &[PathBuf], start: Instant) -> Option<()> {
    if dword(data, 0)? as usize != sources.len() {
        return None;
    }
    let header = (sources.len() + 2) * 4;
    let parent = pidl(data, dword(data, 4)? as usize, header)?;
    let mut absolute = parent[..parent.len() - 2].to_vec();
    let mut buffer = vec![0u16; MAX_PATH_UNITS + 1];
    for (i, src) in sources.iter().enumerate() {
        if start.elapsed() > SELECTION_BUDGET {
            return None;
        }
        let child = pidl(data, dword(data, 8 + i * 4)? as usize, header)?;
        absolute.truncate(parent.len() - 2);
        if child.len() == 2 || absolute.len() + child.len() > u16::MAX as usize {
            return None;
        }
        absolute.extend_from_slice(child);
        // SAFETY: both lists are bounded above, the combined list has a final
        // zero USHORT, and buffer is writable for its full declared capacity.
        if unsafe {
            SHGetPathFromIDListEx(
                absolute.as_ptr().cast(),
                buffer.as_mut_ptr(),
                buffer.len() as u32,
                GPFIDL_DEFAULT,
            )
        } == 0
        {
            return None;
        }
        let end = buffer.iter().position(|ch| *ch == 0)?;
        if !src
            .as_os_str()
            .encode_wide()
            .eq(buffer[..end].iter().copied())
        {
            return None;
        }
    }
    Some(())
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) struct Effects(u32);

impl Effects {
    fn from_preference(effect: u32, shell_items: bool) -> Option<Self> {
        const BOTH: u32 = DROPEFFECT_COPY | DROPEFFECT_MOVE;
        const COPY_LINK: u32 = DROPEFFECT_COPY | DROPEFFECT_LINK;
        const ALL: u32 = BOTH | DROPEFFECT_LINK;
        let requested = match effect {
            0 | BOTH | ALL => BOTH,
            DROPEFFECT_COPY | COPY_LINK => DROPEFFECT_COPY,
            DROPEFFECT_MOVE => DROPEFFECT_MOVE,
            _ => return None,
        };
        // Bare HDROP providers can have their own source-disposition logic.
        // Never turn a rejected Move into Copy, or signal deletion via SetData.
        if shell_items {
            Some(Self(requested))
        } else {
            Self(requested).without_move()
        }
    }

    fn without_move(self) -> Option<Self> {
        self.accepts(false).then_some(Self(DROPEFFECT_COPY))
    }

    pub(super) fn accepts(self, moving: bool) -> bool {
        let chosen = if moving {
            DROPEFFECT_MOVE
        } else {
            DROPEFFECT_COPY
        };
        self.0 & chosen != 0
    }
}

fn paths(data: &[u8]) -> Option<Vec<PathBuf>> {
    dropfiles::decode(data, MAX_FILES).ok()
}

fn drive(path: &Path) -> Option<u8> {
    let [letter, b':', b'\\', rest @ ..] = path.as_os_str().as_encoded_bytes() else {
        return None;
    };
    if !letter.is_ascii_alphabetic()
        || (!rest.is_empty()
            && rest.split(|c| *c == b'\\').any(|part| {
                part.is_empty()
                    || matches!(part.last(), Some(b' ' | b'.'))
                    || part.iter().any(|c| {
                        matches!(
                            c,
                            0..=31 | b':' | b'/' | b'?' | b'*' | b'"' | b'<' | b'>' | b'|'
                        )
                    })
            }))
    {
        return None;
    }
    Some(letter.to_ascii_uppercase())
}

fn inspect(
    path: &Path,
    drives: &mut u32,
    previous: Option<&Path>,
    accounts: Option<&cloud::Accounts>,
    start: Instant,
) -> Option<bool> {
    let letter = drive(path)?;
    let bit = 1 << (letter - b'A');
    if *drives & bit == 0 {
        let root = [letter as u16, 58, 92, 0];
        if !matches!(
            unsafe { GetDriveTypeW(root.as_ptr()) },
            DRIVE_FIXED | DRIVE_REMOVABLE
        ) {
            return None;
        }
        *drives |= bit;
    }
    // Check root to leaf before any lookup can follow a junction. Adjacent
    // items from one Explorer folder share the same parent check.
    if let Some(parent) = path.parent()
        && Some(parent) != previous
    {
        let mut folder = PathBuf::new();
        for part in parent.components() {
            folder.push(part);
            if !matches!(part, Component::Prefix(_)) && !directory(&folder, accounts, start)? {
                return None;
            }
        }
    }
    directory(path, accounts, start)
}

fn directory(path: &Path, accounts: Option<&cloud::Accounts>, start: Instant) -> Option<bool> {
    if start.elapsed() > SELECTION_BUDGET {
        return None;
    }
    let wide: Vec<_> = path.as_os_str().encode_wide().chain([0]).collect();
    let attr = unsafe { GetFileAttributesW(wide.as_ptr()) };
    if attr == INVALID_FILE_ATTRIBUTES || attr & FILE_ATTRIBUTE_DEVICE != 0 {
        return None;
    }
    if attr
        & (FILE_ATTRIBUTE_REPARSE_POINT
            | FILE_ATTRIBUTE_OFFLINE
            | FILE_ATTRIBUTE_RECALL_ON_OPEN
            | FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS)
        != 0
    {
        let accounts = accounts?;
        // No read access, enumeration, hydration or following a reparse point
        // in Explorer. The EXE revalidates all metadata before copying.
        let file = File::options()
            .access_mode(FILE_READ_ATTRIBUTES)
            .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
            .open(path)
            .ok()?;
        if accounts.classify(path, &file).ok()? == cloud::State::Local {
            return None;
        }
    }
    Some(attr & FILE_ATTRIBUTE_DIRECTORY != 0)
}

// Account for SUBST aliases. Compare the same volume
// serial as the transfer engine; equal or unavailable IDs stay with Explorer.
fn volume(directory: &Path) -> Option<u32> {
    let dir = File::options()
        .access_mode(0)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS)
        .open(directory)
        .ok()?;
    let mut info = BY_HANDLE_FILE_INFORMATION::default();
    // SAFETY: the directory handle and writable output live through the call.
    if unsafe { GetFileInformationByHandle(dir.as_raw_handle(), &mut info) } == 0
        || info.dwFileAttributes & FILE_ATTRIBUTE_DIRECTORY == 0
    {
        return None;
    }
    Some(info.dwVolumeSerialNumber)
}

fn cross_volume_move(
    sources: &[PathBuf],
    dest: &Path,
    start: Instant,
    mut lookup: impl FnMut(&Path) -> Option<u32>,
) -> bool {
    if sources.is_empty() || start.elapsed() > SELECTION_BUDGET {
        return false;
    }
    let Some(target) = lookup(dest) else {
        return false;
    };
    // Moves exclude reparse points. A regular selection
    // from one folder therefore needs just one source directory lookup.
    let mut previous = None;
    for source in sources {
        let Some(parent) = source.parent() else {
            return false;
        };
        if previous == Some(parent) {
            continue;
        }
        if start.elapsed() > SELECTION_BUDGET || lookup(parent).is_none_or(|id| id == target) {
            return false;
        }
        previous = Some(parent);
    }
    start.elapsed() <= SELECTION_BUDGET
}

/// # Safety
/// The PIDL and IDataObject must be borrowed from this IShellExtInit::Initialize
/// call, on its apartment thread. No borrowed data escapes.
pub(super) unsafe fn extract(
    folder: *const ITEMIDLIST,
    data: Ptr,
) -> Option<(Vec<PathBuf>, PathBuf, Effects)> {
    // Include shell format negotiation, HDROP decoding and destination checks.
    // A slow external call cannot be interrupted. Check again before handoff.
    unsafe { extract_since(folder, data, Instant::now()) }
}

unsafe fn extract_since(
    folder: *const ITEMIDLIST,
    data: Ptr,
    start: Instant,
) -> Option<(Vec<PathBuf>, PathBuf, Effects)> {
    if folder.is_null() || data.is_null() || start.elapsed() > SELECTION_BUDGET {
        return None;
    }
    let mut buffer = vec![0u16; MAX_PATH_UNITS + 1];
    if unsafe {
        SHGetPathFromIDListEx(
            folder,
            buffer.as_mut_ptr(),
            buffer.len() as u32,
            GPFIDL_DEFAULT,
        )
    } == 0
    {
        return None;
    }
    let len = buffer.iter().position(|u| *u == 0)?;
    let dest = PathBuf::from(OsString::from_wide(&buffer[..len]));
    let mut drives = 0;
    let accounts = cloud::Accounts::load();
    if accounts.contains(&dest) || !inspect(&dest, &mut drives, None, None, start)? {
        return None;
    }
    let object = Data(data);
    for name in [
        CFSTR_UNTRUSTEDDRAGDROP,
        CFSTR_FILENAMEMAPW,
        CFSTR_FILENAMEMAPA,
    ] {
        if object.offered(name)?.is_some() {
            return None;
        }
    }
    // The shell's active default command, never this preference by itself,
    // chooses between copying and moving an ordinary local selection.
    let effect = match object.offered(CFSTR_PREFERREDDROPEFFECT)? {
        Some(id) => dword(&object.read(id, 4096)?, 0)?,
        None => 0,
    };
    let shell_items = object.offered(CFSTR_SHELLIDLIST)?;
    let mut effects = Effects::from_preference(effect, shell_items.is_some())?;
    let sources = paths(&object.read(CF_HDROP, MAX_BYTES)?)?;
    let mut previous = None;
    for src in &sources {
        let parent = src.parent()?;
        // An ordinary, downloaded file under a sync root is still managed.
        // For mixed selections the shell must retain the whole Move.
        let onedrive = accounts.contains(src).then_some(&accounts);
        if onedrive.is_some() {
            effects = effects.without_move()?;
        }
        if start.elapsed() > SELECTION_BUDGET
            || parent.as_os_str().eq_ignore_ascii_case(dest.as_os_str())
            || (inspect(src, &mut drives, previous, onedrive, start)? && dest.starts_with(src))
        {
            return None;
        }
        previous = Some(parent);
    }
    if effects.accepts(true) {
        matching_selection(&object.read(shell_items?, MAX_BYTES)?, &sources, start)?;
        // Leave the entire Move to Explorer if any source is local to the
        // destination. Ctrl-drag may still explicitly select Copy.
        if !cross_volume_move(&sources, &dest, start, volume) {
            effects = effects.without_move()?;
        }
    }
    (start.elapsed() <= SELECTION_BUDGET).then_some((sources, dest, effects))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::mem::offset_of;
    use windows_sys::Win32::UI::Shell::DROPFILES;

    #[test]
    fn removing_move_never_turns_a_cut_into_a_copy() {
        let cut = Effects::from_preference(DROPEFFECT_MOVE, true).unwrap();
        assert_eq!(cut.without_move(), None);
        let drag = Effects::from_preference(0, true)
            .unwrap()
            .without_move()
            .unwrap();
        assert!(drag.accepts(false));
        assert!(!drag.accepts(true));
    }

    #[test]
    fn only_move_a_whole_selection_known_to_cross_volumes() {
        let dest = Path::new(r"D:\target");
        let lookup = |path: &Path| match path.to_str()? {
            r"D:\target" | r"Z:\alias" => Some(1),
            r"D:\mounted\data" => Some(2),
            r"E:\other" => Some(3),
            _ => None,
        };
        let cross = |files: &[&str]| {
            let files = files.iter().map(PathBuf::from).collect::<Vec<_>>();
            cross_volume_move(&files, dest, Instant::now(), lookup)
        };
        assert!(cross(&[r"D:\mounted\data\a", r"E:\other\b"]));
        assert!(!cross(&[r"Z:\alias\a"]));
        assert!(!cross(&[r"E:\other\a", r"Z:\alias\b"]));
        assert!(!cross(&[r"E:\other\a", r"F:\unknown\b"]));
        let files = [PathBuf::from(r"E:\other\a")];
        assert!(!cross_volume_move(
            &files,
            Path::new(r"F:\unknown"),
            Instant::now(),
            lookup
        ));
        assert!(!cross_volume_move(
            &files,
            dest,
            Instant::now() - Duration::from_secs(1),
            lookup
        ));
    }

    #[test]
    fn one_source_volume_lookup_per_folder_for_large_selections() {
        let files = (0..MAX_FILES)
            .map(|n| PathBuf::from(format!(r"D:\source\{n}.txt")))
            .collect::<Vec<_>>();
        let dest = Path::new(r"E:\target");
        let mut lookups = 0;
        assert!(cross_volume_move(&files, dest, Instant::now(), |dir| {
            lookups += 1;
            Some(u32::from(dir == dest))
        }));
        assert_eq!(lookups, 2);
    }

    #[test]
    fn invalid_pidls_cannot_authorize_moves() {
        let truncated = [0, 0, 3, 0, 1, 0];
        assert!(pidl(&truncated, 0, 2).is_none());
        assert!(pidl(&truncated, 2, 2).is_none());
        assert!(pidl(&truncated, 4, 2).is_none());
        assert!(pidl(&truncated, 128, 2).is_none());
        assert!(pidl(&[3, 0, 1, 0, 0], 0, 0).is_some());
    }

    #[test]
    fn missing_formats_in_clipboard_and_drag_objects_are_distinct_from_failure() {
        assert_eq!(availability(DV_E_CLIPFORMAT, 10), Some(None));
        assert_eq!(availability(DV_E_FORMATETC, 10), Some(None));
        assert_eq!(availability(S_OK, 10), Some(Some(10)));
        assert_eq!(
            availability(windows_sys::Win32::Foundation::E_FAIL, 10),
            None
        );
    }

    fn shell_selection(source: &Path, dest: &Path, mixed_with: Option<&Path>) -> Option<Effects> {
        use std::ptr::null_mut;
        use windows_sys::{
            Win32::{
                System::{
                    Com::CoTaskMemFree,
                    Ole::{OleInitialize, OleUninitialize},
                },
                UI::Shell::{
                    BHID_DataObject, IUnknown_AtomicRelease, SHCreateItemFromParsingName,
                    SHCreateShellItemArrayFromIDLists, SHParseDisplayName,
                },
            },
            core::GUID,
        };
        const ITEM: GUID = GUID::from_u128(0x43826d1e_e718_42ee_bc55_a1e261c37bfe);
        const DATA: GUID = GUID::from_u128(0x0000010e_0000_0000_c000_000000000046);
        #[repr(C)]
        struct Item {
            unknown: IUnknown_Vtbl,
            bind:
                unsafe extern "system" fn(Ptr, Ptr, *const GUID, *const GUID, *mut Ptr) -> HRESULT,
        }
        let wide = |p: &Path| p.as_os_str().encode_wide().chain([0]).collect::<Vec<_>>();
        let (mut pidl, mut item, mut data) = (null_mut(), null_mut(), null_mut());
        // SAFETY: all returned objects live on this test's STA until extraction
        // finishes. No drop, paste or registration is requested.
        let selection = unsafe {
            assert!(OleInitialize(null_mut()) >= 0);
            assert_eq!(
                SHParseDisplayName(wide(dest).as_ptr(), null_mut(), &mut pidl, 0, null_mut()),
                S_OK
            );
            if let Some(extra) = mixed_with {
                // IShellItemArray and IShellItem both expose BindToHandler
                // immediately after IUnknown. Use actual absolute PIDLs from
                // both drives without publishing anything to the clipboard.
                let mut ids = [null_mut(); 2];
                for (path, id) in [extra, source].into_iter().zip(&mut ids) {
                    assert_eq!(
                        SHParseDisplayName(wide(path).as_ptr(), null_mut(), id, 0, null_mut()),
                        S_OK
                    );
                }
                let pointers = ids.map(|p| p.cast_const());
                assert_eq!(
                    SHCreateShellItemArrayFromIDLists(2, pointers.as_ptr(), &mut item),
                    S_OK
                );
                for id in ids {
                    CoTaskMemFree(id.cast());
                }
            } else {
                assert_eq!(
                    SHCreateItemFromParsingName(
                        wide(source).as_ptr(),
                        null_mut(),
                        &ITEM,
                        &mut item
                    ),
                    S_OK
                );
            }
            let table = &**item.cast::<*const Item>();
            assert_eq!(
                (table.bind)(item, null_mut(), &BHID_DataObject, &DATA, &mut data),
                S_OK
            );
            let result = extract(pidl, data);
            assert!(extract_since(pidl, data, Instant::now() - Duration::from_secs(1)).is_none());
            let object = Data(data);
            let id = object.offered(CFSTR_SHELLIDLIST).unwrap().unwrap();
            let cida = object.read(id, MAX_BYTES).unwrap();
            if let Some(extra) = mixed_with {
                let files = paths(&object.read(CF_HDROP, MAX_BYTES).unwrap()).unwrap();
                assert_eq!(files, [extra, source]);
                assert_eq!(dword(&cida, 0), Some(2));
            }
            assert!(matching_selection(&cida, &[dest.join("wrong")], Instant::now()).is_none());
            IUnknown_AtomicRelease(&mut data);
            IUnknown_AtomicRelease(&mut item);
            CoTaskMemFree(pidl.cast());
            OleUninitialize();
            result
        };
        let (files, folder, effects) = selection?;
        if let Some(extra) = mixed_with {
            assert_eq!(files, [extra, source]);
        } else {
            assert_eq!(files, [source]);
        }
        assert_eq!(folder, dest);
        Some(effects)
    }

    #[test]
    fn real_shell_selection_without_clipboard_or_copy() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR"));
        let dest = root.join("src");
        assert_eq!(volume(&dest).unwrap(), volume(root).unwrap());
        let effects = shell_selection(&root.join("Cargo.toml"), &dest, None).unwrap();
        assert!(effects.accepts(false));
        assert!(!effects.accepts(true));
    }

    fn cloud_selection(source: &Path, dest: &Path) {
        let sync_root = source.parent().unwrap();
        let local = sync_root.with_file_name("local.bin");
        File::create_new(&local).unwrap();
        let single = shell_selection(source, dest, None);
        let mixed = shell_selection(source, dest, Some(&local));
        let folder = shell_selection(sync_root, dest, None);
        let target = shell_selection(&local, sync_root, None);
        std::fs::remove_file(local).unwrap();
        for (kind, effects) in [("file", single), ("mixed", mixed), ("folder", folder)] {
            assert_eq!(effects, Some(Effects(DROPEFFECT_COPY)), "{kind}");
        }
        assert!(target.is_none());
    }

    #[test]
    fn plain_files_in_a_configured_root_are_copy_only() {
        let base = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("target")
            .join(format!("shell-cloud-{}", std::process::id()));
        let root = base.join("source");
        let dest = base.join("dest");
        let source = root.join("file.bin");
        std::fs::create_dir(&base).unwrap();
        std::fs::create_dir(&root).unwrap();
        std::fs::create_dir(&dest).unwrap();
        File::create_new(&source).unwrap();
        cloud::set_test_root(&root);
        cloud_selection(&source, &dest);
        std::fs::remove_file(source).unwrap();
        for dir in [root, dest, base] {
            std::fs::remove_dir(dir).unwrap();
        }
    }

    // The guest provider passes its own root only to this child. Exercise the
    // product shell parser with real PIDLs and IDataObjects, without a drop.
    #[test]
    #[ignore = "requires the live provider in scripts/test-explorer.ps1 -Suite Cloud"]
    fn shell_cloud_probe() {
        assert_eq!(std::env::var("BLINK_TEST_CLOUD").as_deref(), Ok("1"));
        assert_eq!(
            std::env::var("USERNAME").as_deref(),
            Ok("WDAGUtilityAccount")
        );
        let source = PathBuf::from(std::env::var_os("BLINK_TEST_SRC").unwrap());
        let dest = PathBuf::from(std::env::var_os("BLINK_TEST_DEST").unwrap());
        assert_eq!(source.parent().unwrap().parent(), dest.parent());
        cloud::expose_placeholders();
        assert!(cloud::in_onedrive(&source));
        cloud_selection(&source, &dest);
    }

    #[test]
    #[ignore = "requires BLINK_TEST_DEST on a different local volume"]
    fn real_cross_volume_shell_selection() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR"));
        let dest = PathBuf::from(std::env::var_os("BLINK_TEST_DEST").unwrap());
        assert_ne!(volume(root).unwrap(), volume(&dest).unwrap());
        let source = root.join("Cargo.toml");
        let effects = shell_selection(&source, &dest, None).unwrap();
        assert!(effects.accepts(false));
        assert!(effects.accepts(true));
        let mixed = shell_selection(&source, &root.join("src"), Some(&dest));
        assert!(mixed.is_none_or(|effects| !effects.accepts(true)));
        assert!(!cross_volume_move(
            &[dest.clone(), source.clone()],
            &root.join("src"),
            Instant::now(),
            volume,
        ));

        // On this route ordinary sources would be eligible for Move. One
        // managed folder must instead leave the whole Move with Explorer.
        let managed = root.join("docs");
        cloud::set_test_root(&managed);
        for effects in [
            shell_selection(&managed, &dest, None),
            shell_selection(&source, &dest, Some(&managed)),
        ] {
            assert_eq!(effects, Some(Effects(DROPEFFECT_COPY)));
        }
    }

    fn block(names: &str) -> Vec<u8> {
        let mut data = vec![0; size_of::<DROPFILES>()];
        data[..4].copy_from_slice(&(size_of::<DROPFILES>() as u32).to_le_bytes());
        data[offset_of!(DROPFILES, fWide)] = 1;
        data.extend(names.encode_utf16().flat_map(u16::to_le_bytes));
        data
    }

    #[test]
    fn preferences_never_reverse_a_cut_or_claim_links() {
        for effect in 0u32..=9 {
            for shell_items in [false, true] {
                let available = Effects::from_preference(effect, shell_items);
                let copy = matches!(effect, 0 | 1 | 3 | 5 | 7);
                let moving = shell_items && matches!(effect, 0 | 2 | 3 | 7);
                assert_eq!(available.is_some(), copy || moving);
                assert_eq!(available.is_some_and(|e| e.accepts(false)), copy);
                assert_eq!(available.is_some_and(|e| e.accepts(true)), moving);
            }
        }
        assert_eq!(dword(&[1, 0], 0), None);
    }

    #[test]
    fn requires_a_bounded_unicode_list() {
        let mut data = block("D:\\한글\0E:\\two\0\0");
        assert_eq!(
            paths(&data).unwrap(),
            [PathBuf::from(r"D:\한글"), PathBuf::from(r"E:\two")]
        );
        assert!(paths(&block("D:\\one\0")).is_none());
        assert!(paths(&block("\0\0")).is_none());
        let full = block(&format!("{}\0", "D:\\one\0".repeat(MAX_FILES)));
        assert_eq!(paths(&full).unwrap().len(), MAX_FILES);
        assert!(paths(&block(&format!("{}\0", "D:\\one\0".repeat(MAX_FILES + 1)))).is_none());
        data[0] += 1;
        assert!(paths(&data).is_none());
        data[0] -= 1;
        data[offset_of!(DROPFILES, fWide)] = 0;
        assert!(paths(&data).is_none());
    }

    #[test]
    fn only_unambiguous_disk_paths() {
        for path in [
            r"C:foo",
            r"\\host\share",
            r"\\?\C:\foo",
            r"C:\..\file",
            r"C:\file:stream",
            r"D:\*.txt",
            r"C:\x.",
        ] {
            assert!(drive(Path::new(path)).is_none());
        }
        assert_eq!(drive(Path::new(r"d:\한글 🦀")), Some(b'D'));
        assert_eq!(drive(Path::new(r"F:\")), Some(b'F'));
    }
}
