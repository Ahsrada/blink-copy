//! Process-lifetime IFileOperationProgressSink. Test jobs run serially.
//! In --safety only, query the visibility of one fixed test path.
use super::{GUID, HRESULT, Ptr};
use std::{
    io,
    ptr::null_mut,
    sync::{
        OnceLock,
        atomic::{AtomicI32, AtomicU32, Ordering::Relaxed},
    },
};
use windows_sys::{
    Win32::{
        Foundation::{E_ABORT, E_NOINTERFACE, E_POINTER},
        Storage::FileSystem::{GetFileAttributesW, INVALID_FILE_ATTRIBUTES},
        UI::Shell::COPYENGINE_S_DONT_PROCESS_CHILDREN,
    },
    core::{IID_IUnknown, IUnknown_Vtbl},
};

const IID: GUID = GUID::from_u128(0x04b0f1a7_9490_44bc_96e1_4296a31252e2);
static MASK: AtomicU32 = AtomicU32::new(0);
static MOVE_RESULT: AtomicI32 = AtomicI32::new(0);
static COPY_RESULT: AtomicI32 = AtomicI32::new(0);
static POSTS: AtomicU32 = AtomicU32::new(0);
static POSTS_OK: AtomicU32 = AtomicU32::new(0);
static VETO: AtomicU32 = AtomicU32::new(0);
static WATCH: OnceLock<Vec<u16>> = OnceLock::new();
static VISIBLE: AtomicU32 = AtomicU32::new(0);
const PRE_COPY: u32 = 128;
const BEGIN: u32 = 1;
const FINISH: u32 = 2;
const COPY: u32 = 4;
const MOVE: u32 = 8;
const RENAME: u32 = 16;
const FAILED: u32 = 32;
const OTHER: u32 = 64;

type Simple = extern "system" fn(Ptr) -> HRESULT;
type Pre = extern "system" fn(Ptr, u32, Ptr, Ptr, Ptr) -> HRESULT;
type Post = extern "system" fn(Ptr, u32, Ptr, Ptr, Ptr, HRESULT, Ptr) -> HRESULT;
#[repr(C)]
struct Table {
    base: IUnknown_Vtbl,
    start: Simple,
    finish: extern "system" fn(Ptr, HRESULT) -> HRESULT,
    pre_rename: extern "system" fn(Ptr, u32, Ptr, Ptr) -> HRESULT,
    post_rename: extern "system" fn(Ptr, u32, Ptr, Ptr, HRESULT, Ptr) -> HRESULT,
    pre_move: Pre,
    post_move: Post,
    pre_copy: Pre,
    post_copy: Post,
    pre_delete: extern "system" fn(Ptr, u32, Ptr) -> HRESULT,
    post_delete: extern "system" fn(Ptr, u32, Ptr, HRESULT, Ptr) -> HRESULT,
    pre_new: extern "system" fn(Ptr, u32, Ptr, Ptr) -> HRESULT,
    post_new: extern "system" fn(Ptr, u32, Ptr, Ptr, Ptr, u32, HRESULT, Ptr) -> HRESULT,
    progress: extern "system" fn(Ptr, u32, u32) -> HRESULT,
    reset: Simple,
    pause: Simple,
    resume: Simple,
}

unsafe extern "system" fn query(this: Ptr, iid: *const GUID, out: *mut Ptr) -> HRESULT {
    if iid.is_null() || out.is_null() {
        return E_POINTER;
    }
    let id = unsafe { *iid };
    let accepts = [IID, IID_IUnknown].iter().any(|v| {
        v.data1 == id.data1 && v.data2 == id.data2 && v.data3 == id.data3 && v.data4 == id.data4
    });
    unsafe {
        *out = if accepts { this } else { null_mut() };
    }
    if accepts {
        retain(this);
        0
    } else {
        E_NOINTERFACE
    }
}
// The singleton is never deallocated, including on error unwind.
extern "system" fn retain(_: Ptr) -> u32 {
    2
}
extern "system" fn release(_: Ptr) -> u32 {
    1
}
fn record(bit: u32, hr: HRESULT) -> HRESULT {
    MASK.fetch_or(if hr < 0 { bit | FAILED } else { bit }, Relaxed);
    0
}
extern "system" fn start(_: Ptr) -> HRESULT {
    record(BEGIN, 0)
}
extern "system" fn finish(_: Ptr, h: HRESULT) -> HRESULT {
    record(FINISH, h)
}
extern "system" fn pre_name(_: Ptr, _: u32, _: Ptr, _: Ptr) -> HRESULT {
    0
}
extern "system" fn post_name(_: Ptr, _: u32, _: Ptr, _: Ptr, h: HRESULT, _: Ptr) -> HRESULT {
    record(RENAME, h)
}
extern "system" fn pre(_: Ptr, _: u32, _: Ptr, _: Ptr, _: Ptr) -> HRESULT {
    0
}
fn copy_callback(phase: u32) -> HRESULT {
    let gate = VETO.load(Relaxed);
    if gate != 0
        && let Some(path) = WATCH.get()
    {
        // SAFETY: the fixed test path is NUL-terminated and never freed.
        if unsafe { GetFileAttributesW(path.as_ptr()) } != INVALID_FILE_ATTRIBUTES {
            VISIBLE.fetch_or(phase, Relaxed);
        }
    }
    if gate == phase { E_ABORT } else { 0 }
}
extern "system" fn pre_copy(_: Ptr, _: u32, _: Ptr, _: Ptr, _: Ptr) -> HRESULT {
    record(PRE_COPY, 0);
    copy_callback(PRE_COPY)
}
extern "system" fn post<const FLAG: u32>(
    _: Ptr,
    _: u32,
    _: Ptr,
    _: Ptr,
    _: Ptr,
    h: HRESULT,
    _: Ptr,
) -> HRESULT {
    POSTS.fetch_add(1, Relaxed);
    // Same-volume file moves may report this success code instead of S_OK.
    // The probe also verifies both paths, the file ID and actual bytes.
    if h == 0 || (FLAG == MOVE && h == COPYENGINE_S_DONT_PROCESS_CHILDREN) {
        POSTS_OK.fetch_add(1, Relaxed);
    }
    if FLAG == MOVE {
        MOVE_RESULT.store(h, Relaxed);
    }
    if FLAG == COPY {
        COPY_RESULT.store(h, Relaxed);
        record(COPY, h);
        return copy_callback(COPY);
    }
    record(FLAG, h)
}
extern "system" fn pre_delete(_: Ptr, _: u32, _: Ptr) -> HRESULT {
    record(OTHER, 0)
}
extern "system" fn post_delete(_: Ptr, _: u32, _: Ptr, h: HRESULT, _: Ptr) -> HRESULT {
    record(OTHER, h)
}
extern "system" fn post_new(
    _: Ptr,
    _: u32,
    _: Ptr,
    _: Ptr,
    _: Ptr,
    _: u32,
    h: HRESULT,
    _: Ptr,
) -> HRESULT {
    record(OTHER, h)
}
extern "system" fn progress(_: Ptr, _: u32, _: u32) -> HRESULT {
    0
}
extern "system" fn timer(_: Ptr) -> HRESULT {
    0
}

static TABLE: Table = Table {
    base: IUnknown_Vtbl {
        QueryInterface: query,
        AddRef: retain,
        Release: release,
    },
    start,
    finish,
    pre_rename: pre_name,
    post_rename: post_name,
    pre_move: pre,
    post_move: post::<MOVE>,
    pre_copy,
    post_copy: post::<COPY>,
    pre_delete,
    post_delete,
    pre_new: pre_name,
    post_new,
    progress,
    reset: timer,
    pause: timer,
    resume: timer,
};
static INTERFACE: &Table = &TABLE;
pub(super) fn begin() -> Ptr {
    MASK.store(0, Relaxed);
    POSTS.store(0, Relaxed);
    POSTS_OK.store(0, Relaxed);
    VETO.store(0, Relaxed);
    VISIBLE.store(0, Relaxed);
    std::ptr::addr_of!(INTERFACE).cast_mut().cast()
}
pub(super) fn post_counts() -> (u32, u32) {
    (POSTS.load(Relaxed), POSTS_OK.load(Relaxed))
}
pub(super) fn reject_copy(path: &std::path::Path, before: bool) -> Ptr {
    use std::os::windows::ffi::OsStrExt;
    let sink = begin();
    let path: Vec<_> = path.as_os_str().encode_wide().chain([0]).collect();
    assert_eq!(WATCH.get_or_init(|| path.clone()), &path);
    VETO.store(if before { PRE_COPY } else { COPY }, Relaxed);
    sink
}
pub(super) fn final_name_visible(before: bool) -> bool {
    VISIBLE.load(Relaxed) & (if before { PRE_COPY } else { COPY }) != 0
}
pub(super) fn copy_result() -> Option<HRESULT> {
    (MASK.load(Relaxed) & COPY != 0).then(|| COPY_RESULT.load(Relaxed))
}
pub(super) fn move_result() -> Option<HRESULT> {
    (MASK.load(Relaxed) & MOVE != 0).then(|| MOVE_RESULT.load(Relaxed))
}
pub(super) fn events() -> Vec<&'static str> {
    let mask = MASK.load(Relaxed);
    [
        (BEGIN, "StartOperations"),
        (PRE_COPY, "PreCopyItem"),
        (COPY, "PostCopyItem"),
        (MOVE, "PostMoveItem"),
        (RENAME, "PostRenameItem"),
        (OTHER, "unexpected"),
        (FAILED, "failed"),
        (FINISH, "FinishOperations"),
    ]
    .into_iter()
    .filter_map(|(bit, name)| (mask & bit != 0).then_some(name))
    .collect()
}
pub(super) fn verify(moving: bool, performed: bool) -> io::Result<()> {
    let mask = MASK.load(Relaxed);
    let expected = if !performed {
        0
    } else {
        BEGIN | FINISH | if moving { MOVE } else { PRE_COPY | COPY }
    };
    if mask == expected || (moving && performed && mask == BEGIN | FINISH | RENAME) {
        Ok(())
    } else {
        Err(io::Error::other("Unexpected Shell callbacks"))
    }
}
