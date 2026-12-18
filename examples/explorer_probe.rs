//! Read-only Explorer destination probe. No hooks, clipboard access or transfers.
//! A candidate is a snapshot of an ordinary local folder with file-list focus.
//! It grants no permission to start work or assume the target is still current.
//! explorer_probe.exe [absolute-test-directory] prints aggregate counts, never paths.
use serde_json::json;
use std::{
    env,
    ffi::c_void,
    io,
    os::windows::ffi::OsStrExt,
    path::Path,
    ptr::{null, null_mut},
};
use windows_sys::{
    Win32::{
        Foundation::HWND,
        Storage::FileSystem::{
            FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_OFFLINE, FILE_ATTRIBUTE_REPARSE_POINT,
            GetDriveTypeW, GetFileAttributesW, INVALID_FILE_ATTRIBUTES,
        },
        System::{
            Com::{
                CLSCTX_LOCAL_SERVER, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx,
                CoTaskMemFree, CoUninitialize,
            },
            WindowsProgramming::{DRIVE_FIXED, DRIVE_REMOVABLE},
        },
        UI::{
            Shell::{
                Common::ITEMIDLIST, GPFIDL_DEFAULT, ILIsEqual, IUnknown_AtomicRelease,
                IUnknown_GetWindow, IUnknown_QueryService, SHGetIDListFromObject,
                SHGetPathFromIDListEx, SHParseDisplayName, SID_STopLevelBrowser, ShellWindows,
            },
            WindowsAndMessaging::{
                GA_ROOT, GUITHREADINFO, GetAncestor, GetClassNameW, GetForegroundWindow,
                GetGUIThreadInfo, IsChild, IsWindowVisible,
            },
        },
    },
    core::{GUID, HRESULT},
};

type Ptr = *mut c_void;
const SHELL_WINDOWS: GUID = GUID::from_u128(0x85cb6900_4d95_11cf_960c_0080c7f4ee85);
const BROWSER: GUID = GUID::from_u128(0x000214e2_0000_0000_c000_000000000046);
const FOLDER_VIEW: GUID = GUID::from_u128(0xcde725b0_ccc9_4519_917e_325d72fab4ce);
const FOLDER: GUID = GUID::from_u128(0x000214e6_0000_0000_c000_000000000046);

// SDK exdisp.h, shobjidl_core.h. Only the prefixes we call are needed.
// VARIANT with VT_I4 and its inline 32-bit index has no owned data.
#[repr(C, align(8))]
struct Index {
    vt: u16,
    reserved: [u16; 3],
    index: i32,
    padding: [u8; size_of::<Ptr>() * 2 - 4],
}
#[repr(C)]
struct ShellWindowsTable {
    dispatch: [Ptr; 7],
    count: unsafe extern "system" fn(Ptr, *mut i32) -> HRESULT,
    item: unsafe extern "system" fn(Ptr, Index, *mut Ptr) -> HRESULT,
}
#[repr(C)]
struct BrowserTable {
    through_send_control_msg: [Ptr; 15],
    active_view: unsafe extern "system" fn(Ptr, *mut Ptr) -> HRESULT,
}
type Query = unsafe extern "system" fn(Ptr, *const GUID, *mut Ptr) -> HRESULT;
#[repr(C)]
struct FolderViewTable {
    through_set_current_view_mode: [Ptr; 5],
    folder: Query,
}

struct Apartment;
impl Drop for Apartment {
    fn drop(&mut self) {
        unsafe { CoUninitialize() }
    }
}
struct Interface(Ptr);
impl Drop for Interface {
    fn drop(&mut self) {
        unsafe { IUnknown_AtomicRelease(&mut self.0) }
    }
}
struct Pidl(*mut ITEMIDLIST);
impl Drop for Pidl {
    fn drop(&mut self) {
        unsafe { CoTaskMemFree(self.0.cast()) }
    }
}

fn check(what: &str, hr: HRESULT) -> io::Result<()> {
    if hr < 0 {
        Err(io::Error::other(format!("{what} HRESULT 0x{hr:08X}")))
    } else {
        Ok(())
    }
}
fn get(what: &str, call: impl FnOnce(*mut Ptr) -> HRESULT) -> io::Result<Interface> {
    let mut out = null_mut();
    check(what, call(&mut out))?;
    if out.is_null() {
        return Err(io::Error::other(format!("{what} unavailable")));
    }
    Ok(Interface(out))
}

fn test_folder(path: &Path) -> io::Result<Pidl> {
    if !path.is_absolute() || !path.is_dir() {
        return Err(io::Error::other("Expected an absolute test directory"));
    }
    let name: Vec<_> = path.as_os_str().encode_wide().chain([0]).collect();
    let mut id = Pidl(null_mut());
    check("SHParseDisplayName", unsafe {
        SHParseDisplayName(name.as_ptr(), null_mut(), &mut id.0, 0, null_mut())
    })?;
    if id.0.is_null() {
        return Err(io::Error::other("No test folder identifier"));
    }
    Ok(id)
}

fn inspect(shell: &Interface, index: i32) -> io::Result<(HWND, Pidl)> {
    let index = Index {
        vt: 3,
        reserved: [0; 3],
        index,
        padding: [0; size_of::<Ptr>() * 2 - 4],
    };
    // The caller owns IShellWindows. Each following table matches its requested
    // IID. IUnknown::QueryInterface is the first slot of every COM interface.
    unsafe {
        let windows = &**shell.0.cast::<*const ShellWindowsTable>();
        let entry = get("Item", |out| (windows.item)(shell.0, index, out))?;
        let browser = get("QueryService", |out| {
            IUnknown_QueryService(entry.0, &SID_STopLevelBrowser, &BROWSER, out)
        })?;
        let table = &**browser.0.cast::<*const BrowserTable>();
        let view = get("QueryActiveShellView", |out| {
            (table.active_view)(browser.0, out)
        })?;
        let mut hwnd = null_mut();
        check("GetWindow", IUnknown_GetWindow(view.0, &mut hwnd))?;
        let query = **view.0.cast::<*const Query>();
        let fv = get("IFolderView", |out| query(view.0, &FOLDER_VIEW, out))?;
        let table = &**fv.0.cast::<*const FolderViewTable>();
        let folder = get("GetFolder", |out| (table.folder)(fv.0, &FOLDER, out))?;
        let mut id = Pidl(null_mut());
        check(
            "SHGetIDListFromObject",
            SHGetIDListFromObject(folder.0, &mut id.0),
        )?;
        if hwnd.is_null() || id.0.is_null() {
            return Err(io::Error::other("No view or folder"));
        }
        Ok((hwnd, id))
    }
}

fn class(hwnd: HWND, expected: &[&str]) -> bool {
    let mut name = [0; 64];
    let n = unsafe { GetClassNameW(hwnd, name.as_mut_ptr(), name.len() as i32) };
    n > 0
        && expected
            .iter()
            .any(|s| s.encode_utf16().eq(name[..n as usize].iter().copied()))
}

fn focus() -> Result<(HWND, HWND), &'static str> {
    let mut gui = GUITHREADINFO {
        cbSize: size_of::<GUITHREADINFO>() as u32,
        ..Default::default()
    };
    if unsafe { GetGUIThreadInfo(0, &mut gui) } == 0
        || gui.hwndActive != unsafe { GetForegroundWindow() }
        || gui.hwndFocus.is_null()
    {
        return Err("unstable_or_unavailable");
    }
    if !class(gui.hwndActive, &["CabinetWClass", "ExploreWClass"]) {
        return Err("outside_explorer");
    }
    if gui.flags != 0
        || !gui.hwndCaret.is_null()
        || !class(gui.hwndFocus, &["DirectUIHWND", "SysListView32"])
    {
        return Err("not_file_list");
    }
    Ok((gui.hwndActive, gui.hwndFocus))
}

// A filesystem path alone can name a ZIP file being browsed as a folder.
// Only query attributes for the focused local view, never for remote shares.
fn local_directory(path: &[u16]) -> bool {
    let [letter, 58, 92, ..] = *path else {
        return false;
    };
    if !matches!(letter, 65..=90 | 97..=122) || !path.contains(&0) {
        return false;
    }
    let drive = [letter, 58, 92, 0];
    if !matches!(
        unsafe { GetDriveTypeW(drive.as_ptr()) },
        DRIVE_FIXED | DRIVE_REMOVABLE
    ) {
        return false;
    }
    let attr = unsafe { GetFileAttributesW(path.as_ptr()) };
    attr != INVALID_FILE_ATTRIBUTES
        && attr & (FILE_ATTRIBUTE_DIRECTORY | FILE_ATTRIBUTE_OFFLINE | FILE_ATTRIBUTE_REPARSE_POINT)
            == FILE_ATTRIBUTE_DIRECTORY
}

fn main() -> io::Result<()> {
    let args: Vec<_> = env::args_os().skip(1).collect();
    if args.len() > 1 {
        return Err(io::Error::other(
            "explorer_probe.exe [absolute-test-directory]",
        ));
    }
    check("CoInitializeEx", unsafe {
        CoInitializeEx(null(), COINIT_APARTMENTTHREADED as u32)
    })?;
    let _apartment = Apartment;
    let expected = args
        .first()
        .map(|p| test_folder(Path::new(p)))
        .transpose()?;
    let before = focus();
    let shell = get("IShellWindows", |out| unsafe {
        CoCreateInstance(
            &ShellWindows,
            null_mut(),
            CLSCTX_LOCAL_SERVER,
            &SHELL_WINDOWS,
            out,
        )
    })?;
    let mut count = 0;
    let table = unsafe { &**shell.0.cast::<*const ShellWindowsTable>() };
    check("get_Count", unsafe { (table.count)(shell.0, &mut count) })?;
    let (mut filesystem, mut non_path, mut errors, mut matches, mut focused) = (0, 0, 0, 0, 0);
    let mut candidate = false;
    let mut path = vec![0u16; 32768];
    for i in 0..count {
        let (view, folder) = match inspect(&shell, i) {
            Ok(pair) => pair,
            Err(e) => {
                eprintln!("{e}");
                errors += 1;
                continue;
            }
        };
        if unsafe {
            SHGetPathFromIDListEx(
                folder.0,
                path.as_mut_ptr(),
                path.len() as u32,
                GPFIDL_DEFAULT,
            )
        } == 0
        {
            non_path += 1;
            continue;
        }
        filesystem += 1;
        let same = expected
            .as_ref()
            .is_some_and(|id| unsafe { ILIsEqual(id.0, folder.0) != 0 });
        matches += i32::from(same);
        if before.is_ok_and(|(root, focused)| unsafe {
            GetAncestor(view, GA_ROOT) == root
                && IsWindowVisible(view) != 0
                && IsChild(view, focused) != 0
        }) {
            focused += 1;
            candidate = (same || expected.is_none()) && local_directory(&path);
        }
    }
    let stable = before.is_ok() && before == focus();
    println!(
        "{}",
        json!({
            "shell_entries":count, "filesystem_views":filesystem, "no_path":non_path, "errors":errors,
            "test_folder_matches":expected.as_ref().map(|_|matches), "focused_views":focused,
            "focus":before.err().unwrap_or("file_list_class"), "stable_focus":stable,
            "candidate":candidate && stable && focused==1 && errors==0,
        })
    );
    Ok(())
}
