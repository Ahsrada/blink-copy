//! Benchmark helper. Copies a folder into a fresh empty parent using the Windows Shell.
use std::{
    env,
    ffi::c_void,
    fs, io,
    os::windows::{ffi::OsStrExt, fs::MetadataExt},
    path::{Path, PathBuf},
    ptr::{null, null_mut},
};
use windows_sys::{
    Win32::{
        Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT,
        System::Com::{
            CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE,
            CoCreateInstance, CoInitializeEx, CoUninitialize,
        },
        UI::Shell::{
            FOF_NOCONFIRMMKDIR, FOF_NOERRORUI, FOF_SILENT, FOFX_EARLYFAILURE, FOFX_NOCOPYHOOKS,
            FileOperation, SHCreateItemFromParsingName,
        },
    },
    core::{GUID, HRESULT},
};

// windows-sys exposes the shell functions but not the COM vtables.
// Layout from the Windows SDK's ShObjIdl_core.h, IUnknown and IFileOperation.
type Ptr = *mut c_void;
const ITEM: GUID = GUID::from_u128(0x43826d1e_e718_42ee_bc55_a1e261c37bfe);
const OPERATION: GUID = GUID::from_u128(0x947aab5f_0a5c_4c13_b4d6_4bf7836fc9f8);

#[repr(C)]
struct UnknownVtable {
    query_and_add_ref: [Ptr; 2],
    release: unsafe extern "system" fn(Ptr) -> u32,
}

#[repr(C)]
struct OperationVtable {
    unknown: UnknownVtable,
    advise_and_unadvise: [Ptr; 2],
    flags: unsafe extern "system" fn(Ptr, u32) -> HRESULT,
    progress_message_through_move_items: [Ptr; 10],
    copy: unsafe extern "system" fn(Ptr, Ptr, Ptr, *const u16, Ptr) -> HRESULT,
    copy_items_through_new_item: [Ptr; 4],
    perform: unsafe extern "system" fn(Ptr) -> HRESULT,
    aborted: unsafe extern "system" fn(Ptr, *mut i32) -> HRESULT,
}

struct Interface(Ptr);

impl Drop for Interface {
    fn drop(&mut self) {
        // All COM interfaces start with IUnknown. Each successful factory call
        // below transfers one reference, released before the STA shuts down.
        unsafe {
            let vtable = *self.0.cast::<*const UnknownVtable>();
            ((*vtable).release)(self.0);
        }
    }
}

struct Apartment;
impl Drop for Apartment {
    fn drop(&mut self) {
        unsafe { CoUninitialize() }
    }
}

fn check(name: &str, hr: HRESULT) -> io::Result<()> {
    if hr < 0 {
        return Err(io::Error::other(format!("{name} HRESULT 0x{hr:08X}")));
    }
    Ok(())
}

fn shell_item(path: &Path) -> io::Result<Interface> {
    let wide: Vec<_> = path.as_os_str().encode_wide().chain([0]).collect();
    let mut item = null_mut();
    check("SHCreateItemFromParsingName", unsafe {
        SHCreateItemFromParsingName(wide.as_ptr(), null_mut(), &ITEM, &mut item)
    })?;
    Ok(Interface(item))
}

fn copy_folder(source: &Path, dest: &Path) -> io::Result<()> {
    check("CoInitializeEx", unsafe {
        CoInitializeEx(
            null(),
            (COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE) as u32,
        )
    })?;
    let _apartment = Apartment;
    let mut ptr = null_mut();
    check("CoCreateInstance", unsafe {
        CoCreateInstance(
            &FileOperation,
            null_mut(),
            CLSCTX_INPROC_SERVER,
            &OPERATION,
            &mut ptr,
        )
    })?;
    let op = Interface(ptr);
    let source = shell_item(source)?;
    let dest = shell_item(dest)?;
    // No clipboard, UI, undo record, copy hooks, or automatic overwrites.
    let flags =
        FOF_SILENT | FOF_NOCONFIRMMKDIR | FOF_NOERRORUI | FOFX_EARLYFAILURE | FOFX_NOCOPYHOOKS;
    // The factory returned the requested IFileOperation interface. Keep every
    // reference alive until both completion checks have run on this same STA.
    unsafe {
        let table = &**op.0.cast::<*const OperationVtable>();
        check("SetOperationFlags", (table.flags)(op.0, flags))?;
        check(
            "CopyItem",
            (table.copy)(op.0, source.0, dest.0, null(), null_mut()),
        )?;
        let result = (table.perform)(op.0);
        let mut aborted = 0;
        let status = (table.aborted)(op.0, &mut aborted);
        check("PerformOperations", result)?;
        check("GetAnyOperationsAborted", status)?;
        if aborted != 0 {
            return Err(io::Error::other("Shell copy aborted"));
        }
    }
    Ok(())
}

fn main() -> io::Result<()> {
    let args: Vec<_> = env::args_os().skip(1).map(PathBuf::from).collect();
    let [source, dest] = args.as_slice() else {
        return Err(io::Error::other(
            "shell_copy.exe <absolute source folder> <empty destination folder>",
        ));
    };
    for path in [source, dest] {
        let meta = path.symlink_metadata()?;
        if !path.is_absolute()
            || !meta.is_dir()
            || meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0
        {
            return Err(io::Error::other(
                "Expected absolute, ordinary directory paths",
            ));
        }
    }
    let name = source
        .file_name()
        .ok_or_else(|| io::Error::other("Cannot copy a drive root"))?;
    if dest.canonicalize()?.starts_with(source.canonicalize()?)
        || fs::read_dir(dest)?.next().is_some()
    {
        return Err(io::Error::other(
            "Destination must be empty and outside the source",
        ));
    }
    copy_folder(source, dest)?;
    if !dest.join(name).is_dir() {
        return Err(io::Error::other("Missing destination folder"));
    }
    Ok(())
}
