//! Register two different drop targets on our own hidden window. No input,
//! visible UI, other window handles, clipboard, or actual drops are involved.
use serde_json::json;
use std::{
    ffi::c_void,
    io,
    os::windows::ffi::OsStrExt,
    path::Path,
    ptr::{null, null_mut},
};
use windows_sys::{
    Win32::{
        Foundation::{DRAGDROP_E_ALREADYREGISTERED, DRAGDROP_E_NOTREGISTERED, S_OK},
        System::{
            LibraryLoader::GetModuleHandleW,
            Ole::{OleInitialize, OleUninitialize, RegisterDragDrop, RevokeDragDrop},
        },
        UI::{
            Shell::{BHID_SFUIObject, IUnknown_AtomicRelease, SHCreateItemFromParsingName},
            WindowsAndMessaging::{CreateWindowExW, DestroyWindow, IsWindow, WS_POPUP},
        },
    },
    core::{GUID, HRESULT, IUnknown_Vtbl, w},
};

type Ptr = *mut c_void;
const ITEM: GUID = GUID::from_u128(0x43826d1e_e718_42ee_bc55_a1e261c37bfe);
const DROP_TARGET: GUID = GUID::from_u128(0x00000122_0000_0000_c000_000000000046);

// IShellItem prefix in ShObjIdl_core.h.
#[repr(C)]
struct ItemTable {
    unknown: IUnknown_Vtbl,
    bind: unsafe extern "system" fn(Ptr, Ptr, *const GUID, *const GUID, *mut Ptr) -> HRESULT,
}

struct Interface(Ptr);
impl Drop for Interface {
    fn drop(&mut self) {
        unsafe { IUnknown_AtomicRelease(&mut self.0) }
    }
}

struct Ole;
impl Drop for Ole {
    fn drop(&mut self) {
        unsafe { OleUninitialize() }
    }
}

fn target(path: &Path) -> io::Result<Interface> {
    let wide: Vec<_> = path.as_os_str().encode_wide().chain([0]).collect();
    let mut item = Interface(null_mut());
    let hr = unsafe { SHCreateItemFromParsingName(wide.as_ptr(), null_mut(), &ITEM, &mut item.0) };
    if hr < 0 || item.0.is_null() {
        return Err(io::Error::other(format!("IShellItem 0x{hr:08X}")));
    }
    let mut target = Interface(null_mut());
    // The requested IShellItem provides a folder's ordinary IDropTarget.
    let hr = unsafe {
        let table = &**item.0.cast::<*const ItemTable>();
        (table.bind)(
            item.0,
            null_mut(),
            &BHID_SFUIObject,
            &DROP_TARGET,
            &mut target.0,
        )
    };
    if hr < 0 || target.0.is_null() {
        return Err(io::Error::other(format!("IDropTarget 0x{hr:08X}")));
    }
    Ok(target)
}

fn main() -> io::Result<()> {
    let hr = unsafe { OleInitialize(null()) };
    if hr < 0 {
        return Err(io::Error::other(format!("OleInitialize 0x{hr:08X}")));
    }
    let _ole = Ole;
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let first = target(root)?;
    let second = target(&root.join("examples"))?;
    // No WS_VISIBLE. Only the just-created window is registered or revoked.
    // Finish cleanup synchronously on this STA before inspecting any HRESULT.
    let (results, destroyed) = unsafe {
        let hwnd = CreateWindowExW(
            0,
            w!("STATIC"),
            null(),
            WS_POPUP,
            0,
            0,
            1,
            1,
            null_mut(),
            null_mut(),
            GetModuleHandleW(null()),
            null(),
        );
        if hwnd.is_null() {
            return Err(io::Error::last_os_error());
        }
        let results = [
            RegisterDragDrop(hwnd, first.0),
            RegisterDragDrop(hwnd, second.0),
            RevokeDragDrop(hwnd),
            RegisterDragDrop(hwnd, second.0),
            RevokeDragDrop(hwnd),
            RevokeDragDrop(hwnd),
        ];
        (results, DestroyWindow(hwnd) != 0 && IsWindow(hwnd) == 0)
    };
    let [initial, duplicate, revoke, retry, release, absent] =
        results.map(|v| format!("0x{v:08X}"));
    println!(
        "{}",
        json!({
            "initial":initial, "duplicate":duplicate, "revoke":revoke,
            "retry":retry, "release":release, "absent":absent, "destroyed":destroyed,
        })
    );
    if !destroyed
        || results
            != [
                S_OK,
                DRAGDROP_E_ALREADYREGISTERED,
                S_OK,
                S_OK,
                S_OK,
                DRAGDROP_E_NOTREGISTERED,
            ]
    {
        return Err(io::Error::other(
            "Unexpected drop target registration result",
        ));
    }
    Ok(())
}
