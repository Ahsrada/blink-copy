//! Apartment-threaded Explorer drop handler. Inspect selection metadata only.
//! The EXE owns each accepted transfer. No keyboard hook or clipboard listener.
#[allow(dead_code)] // Process-wide compatibility settings are EXE-only.
mod cloud;
#[path = "drop_handler/data.rs"]
mod data;
#[path = "drop_handler/launch.rs"]
mod launch;
#[cfg(test)]
#[path = "drop_handler/tests.rs"]
mod tests;

use std::{
    cell::RefCell,
    ffi::c_void,
    panic::{AssertUnwindSafe, catch_unwind},
    ptr::{self, null_mut},
    sync::atomic::{AtomicU32, Ordering::SeqCst},
};
use windows_sys::{
    Win32::{
        Foundation::*,
        System::Registry::HKEY,
        UI::{
            Shell::{
                CMF_DEFAULTONLY, CMF_DONOTPICKDEFAULT, CMF_NODEFAULT, CMF_NOVERBS,
                CMINVOKECOMMANDINFO, Common::ITEMIDLIST,
            },
            WindowsAndMessaging::*,
        },
    },
    core::{GUID, HRESULT, IID_IUnknown, IUnknown_Vtbl, w},
};

const CLASS: GUID = GUID::from_u128(0xa87b7b76_6c8b_4417_a42b_c43d21124497);
const FACTORY_ID: GUID = GUID::from_u128(0x00000001_0000_0000_c000_000000000046);
const INIT_ID: GUID = GUID::from_u128(0x000214e8_0000_0000_c000_000000000046);
const MENU_ID: GUID = GUID::from_u128(0x000214e4_0000_0000_c000_000000000046);
static BUSY: AtomicU32 = AtomicU32::new(0);
type Ptr = *mut c_void;

fn is(a: GUID, b: GUID) -> bool {
    (a.data1, a.data2, a.data3, a.data4) == (b.data1, b.data2, b.data3, b.data4)
}
fn boundary(f: impl FnOnce() -> HRESULT) -> HRESULT {
    catch_unwind(AssertUnwindSafe(f)).unwrap_or(E_UNEXPECTED)
}

#[repr(C)]
struct Factory {
    base: IUnknown_Vtbl,
    create: unsafe extern "system" fn(Ptr, Ptr, *const GUID, *mut Ptr) -> HRESULT,
    lock: extern "system" fn(Ptr, i32) -> HRESULT,
}
#[repr(C)]
struct Init {
    base: IUnknown_Vtbl,
    initialize: unsafe extern "system" fn(Ptr, *const ITEMIDLIST, Ptr, HKEY) -> HRESULT,
}
#[repr(C)]
struct Menu {
    base: IUnknown_Vtbl,
    query: unsafe extern "system" fn(Ptr, HMENU, u32, u32, u32, u32) -> HRESULT,
    invoke: unsafe extern "system" fn(Ptr, *const CMINVOKECOMMANDINFO) -> HRESULT,
    command: extern "system" fn(Ptr, usize, u32, *mut u32, *mut u8, u32) -> HRESULT,
}

#[repr(C)]
struct Handler {
    init: &'static Init,
    menu: &'static Menu,
    refs: AtomicU32,
    job: RefCell<Option<(launch::Job, data::Effects)>>,
    armed: std::cell::Cell<Option<bool>>,
}

#[unsafe(no_mangle)]
extern "system" fn DllCanUnloadNow() -> HRESULT {
    if BUSY.load(SeqCst) == 0 {
        S_OK
    } else {
        S_FALSE
    }
}

#[unsafe(no_mangle)]
unsafe extern "system" fn DllGetClassObject(
    class: *const GUID,
    id: *const GUID,
    out: *mut Ptr,
) -> HRESULT {
    if out.is_null() || id.is_null() || class.is_null() {
        return E_POINTER;
    }
    // SAFETY: COM provides the requested CLSID, IID and a writable out pointer.
    unsafe {
        *out = null_mut();
        let class = *class;
        if !is(
            GUID {
                data4: CLASS.data4,
                ..class
            },
            CLASS,
        ) {
            return CLASS_E_CLASSNOTAVAILABLE;
        }
        factory_query(ptr::addr_of!(FACTORY).cast_mut().cast(), id, out)
    }
}

unsafe extern "system" fn factory_query(this: Ptr, id: *const GUID, out: *mut Ptr) -> HRESULT {
    if out.is_null() || id.is_null() {
        return E_POINTER;
    }
    unsafe {
        *out = null_mut();
        if !is(*id, FACTORY_ID) && !is(*id, IID_IUnknown) {
            return E_NOINTERFACE;
        }
        *out = this;
    }
    factory_add(this);
    S_OK
}
extern "system" fn factory_add(_: Ptr) -> u32 {
    BUSY.fetch_add(1, SeqCst) + 1
}
extern "system" fn factory_release(_: Ptr) -> u32 {
    BUSY.fetch_sub(1, SeqCst) - 1
}
extern "system" fn lock(this: Ptr, take: i32) -> HRESULT {
    if take != 0 {
        factory_add(this);
    } else {
        factory_release(this);
    }
    S_OK
}
unsafe extern "system" fn create(_: Ptr, outer: Ptr, id: *const GUID, out: *mut Ptr) -> HRESULT {
    if out.is_null() || id.is_null() {
        return E_POINTER;
    }
    unsafe {
        *out = null_mut();
    }
    if !outer.is_null() {
        return CLASS_E_NOAGGREGATION;
    }
    boundary(|| {
        let p = Box::into_raw(Box::new(Handler {
            init: &INIT,
            menu: &MENU,
            refs: AtomicU32::new(1),
            job: RefCell::new(None),
            armed: std::cell::Cell::new(None),
        }))
        .cast();
        BUSY.fetch_add(1, SeqCst);
        // The first ref belongs to this constructor. QI returns its own ref.
        unsafe {
            let result = query::<false>(p, id, out);
            release::<false>(p);
            result
        }
    })
}

// Every COM entry receives either the first or second vtable field of a
// live Handler. Its owning STA serializes calls, but OLE can be reentrant.
unsafe fn owner<const MENU: bool>(p: Ptr) -> *mut Handler {
    if MENU {
        unsafe { p.byte_sub(std::mem::offset_of!(Handler, menu)).cast() }
    } else {
        p.cast()
    }
}
unsafe extern "system" fn query<const M: bool>(p: Ptr, id: *const GUID, out: *mut Ptr) -> HRESULT {
    if out.is_null() || id.is_null() {
        return E_POINTER;
    }
    unsafe {
        let h = owner::<M>(p);
        *out = if is(*id, INIT_ID) || is(*id, IID_IUnknown) {
            h.cast()
        } else if is(*id, MENU_ID) {
            ptr::addr_of_mut!((*h).menu).cast()
        } else {
            null_mut()
        };
        if (*out).is_null() {
            return E_NOINTERFACE;
        }
        add::<M>(p);
    }
    S_OK
}
unsafe extern "system" fn add<const M: bool>(p: Ptr) -> u32 {
    unsafe { (*owner::<M>(p)).refs.fetch_add(1, SeqCst) + 1 }
}
unsafe extern "system" fn release<const M: bool>(p: Ptr) -> u32 {
    unsafe {
        let h = owner::<M>(p);
        let remaining = (*h).refs.fetch_sub(1, SeqCst) - 1;
        if remaining == 0 {
            drop(Box::from_raw(h));
            BUSY.fetch_sub(1, SeqCst);
        }
        remaining
    }
}

unsafe extern "system" fn initialize(
    p: Ptr,
    folder: *const ITEMIDLIST,
    object: Ptr,
    _: HKEY,
) -> HRESULT {
    boundary(|| {
        let h = unsafe { &*owner::<false>(p) };
        h.armed.set(None);
        h.job.take();
        if folder.is_null() || object.is_null() {
            return E_INVALIDARG;
        }
        let Some(app) = launch::registered_app() else {
            return E_FAIL;
        };
        // No IDataObject, borrowed memory or clipboard reference survives this call.
        let Some((files, dest, effects)) = (unsafe { data::extract(folder, object) }) else {
            return E_FAIL;
        };
        let Some(job) = launch::Job::new(app, &files, &dest) else {
            return E_FAIL;
        };
        h.job.replace(Some((job, effects)));
        S_OK
    })
}

// These IDs are observations on the tested shell, not a public contract.
// Never change Link, disabled items or another extension's default.
const COPY_ID: u32 = 1;
const MOVE_ID: u32 = 2;
fn offer(menu: HMENU, index: u32, first: u32, last: u32, flags: u32, default: u32) -> bool {
    if menu.is_null()
        || !matches!(default, COPY_ID | MOVE_ID)
        || first <= MOVE_ID
        || first > last
        || first > u16::MAX as u32
        || flags & (CMF_DEFAULTONLY | CMF_DONOTPICKDEFAULT | CMF_NOVERBS | CMF_NODEFAULT) != 0
    {
        return false;
    }
    // SAFETY: the shell owns this menu through QueryContextMenu. Do not keep
    // the handle or invoke any action during menu construction.
    unsafe {
        if GetMenuDefaultItem(menu, 0, 0) != default {
            return false;
        }
        let mut info = MENUITEMINFOW {
            cbSize: size_of::<MENUITEMINFOW>() as u32,
            fMask: MIIM_STATE | MIIM_FTYPE | MIIM_SUBMENU,
            ..Default::default()
        };
        if GetMenuItemInfoW(menu, default, 0, &mut info) == 0
            || info.fState & MFS_DISABLED != 0
            || info.fType & MFT_SEPARATOR != 0
            || !info.hSubMenu.is_null()
            || GetMenuItemInfoW(menu, first, 0, &mut info) != 0
        {
            return false;
        }
        if InsertMenuW(
            menu,
            index,
            MF_BYPOSITION | MF_STRING,
            first as usize,
            if default == MOVE_ID {
                w!("Blink Copy로 여기로 이동")
            } else {
                w!("Blink Copy로 여기에 복사")
            },
        ) == 0
        {
            return false;
        }
        if SetMenuDefaultItem(menu, first, 0) == 0 || GetMenuDefaultItem(menu, 0, 0) != first {
            RemoveMenu(menu, first, MF_BYCOMMAND);
            SetMenuDefaultItem(menu, default, 0);
            return false;
        }
    }
    true
}
unsafe extern "system" fn menu_query(
    p: Ptr,
    menu: HMENU,
    index: u32,
    first: u32,
    last: u32,
    flags: u32,
) -> HRESULT {
    boundary(|| {
        let h = unsafe { &*owner::<true>(p) };
        h.armed.set(None);
        let default = unsafe { GetMenuDefaultItem(menu, 0, 0) };
        let moving = default == MOVE_ID;
        if !h
            .job
            .borrow()
            .as_ref()
            .is_some_and(|(_, effects)| effects.accepts(moving))
            || !offer(menu, index, first, last, flags, default)
        {
            return S_OK;
        }
        h.armed.set(Some(moving));
        1 // successful HRESULT with one command ID consumed
    })
}
unsafe extern "system" fn invoke(p: Ptr, info: *const CMINVOKECOMMANDINFO) -> HRESULT {
    boundary(|| {
        let h = unsafe { &*owner::<true>(p) };
        // Only the numeric offset zero allocated above. Never accept other verbs.
        if info.is_null()
            || unsafe {
                (*info).cbSize < size_of::<CMINVOKECOMMANDINFO>() as u32
                    || !(*info).lpVerb.is_null()
            }
        {
            return E_INVALIDARG;
        }
        let Some(moving) = h.armed.take() else {
            return E_INVALIDARG;
        };
        let Some((job, _)) = h.job.take() else {
            return E_FAIL;
        };
        match job.start(moving) {
            Ok(()) => S_OK,
            Err(_) => E_FAIL,
        }
    })
}
extern "system" fn command(_: Ptr, _: usize, _: u32, _: *mut u32, _: *mut u8, _: u32) -> HRESULT {
    E_NOTIMPL
}

static FACTORY_TABLE: Factory = Factory {
    base: IUnknown_Vtbl {
        QueryInterface: factory_query,
        AddRef: factory_add,
        Release: factory_release,
    },
    create,
    lock,
};
static FACTORY: &Factory = &FACTORY_TABLE;
static INIT: Init = Init {
    base: IUnknown_Vtbl {
        QueryInterface: query::<false>,
        AddRef: add::<false>,
        Release: release::<false>,
    },
    initialize,
};
static MENU: Menu = Menu {
    base: IUnknown_Vtbl {
        QueryInterface: query::<true>,
        AddRef: add::<true>,
        Release: release::<true>,
    },
    query: menu_query,
    invoke,
    command,
};
