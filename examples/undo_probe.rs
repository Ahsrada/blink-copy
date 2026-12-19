//! Windows Shell undo feasibility probe. The default run discards undo-enabled
//! jobs after queueing and performs only separate no-undo operations.
//! --safety tests callback isolation, content checks and name collisions.
//! --move-safety compares sharing modes on new same-volume test files.
//! --batch checks both batches without requesting Undo or waiting for input.
//! --history, --record-move and --record-copy explicitly change Shell history
//! and leave fixtures for manual Undo in a test session. Never sends keys.
#![cfg(not(test))]
#[path = "undo_probe/callbacks.rs"]
mod callbacks;
#[allow(dead_code)]
#[path = "../src/cloud.rs"]
mod cloud;
#[path = "undo_probe/history.rs"]
mod history;
#[path = "undo_probe/move_safety.rs"]
mod move_safety;
#[path = "undo_probe/safety.rs"]
mod safety;
#[path = "undo_probe/sink.rs"]
mod sink;
#[allow(dead_code)]
#[path = "../src/verify.rs"]
mod verify;

use serde_json::json;
use std::{
    ffi::c_void,
    fs::{self, File},
    io::{self, Read, Write},
    os::windows::{
        ffi::OsStrExt,
        fs::{MetadataExt, OpenOptionsExt},
        io::AsRawHandle,
    },
    path::Path,
    ptr::{null, null_mut},
    time::{SystemTime, UNIX_EPOCH},
};
use windows_sys::{
    Win32::{
        Storage::FileSystem::{
            BY_HANDLE_FILE_INFORMATION, DELETE, FILE_ATTRIBUTE_REPARSE_POINT,
            FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT, FILE_READ_ATTRIBUTES,
            FILE_SHARE_READ, FILE_SHARE_WRITE, FILE_WRITE_ATTRIBUTES, GetFileInformationByHandle,
            SYNCHRONIZE,
        },
        System::Com::{
            CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE,
            CoCreateInstance, CoInitializeEx, CoUninitialize,
        },
        UI::Shell::{
            COPYENGINE_E_SHARING_VIOLATION_SRC, FOF_ALLOWUNDO, FOF_NOCONFIRMMKDIR, FOF_NOERRORUI,
            FOF_RENAMEONCOLLISION, FOF_SILENT, FOFX_ADDUNDORECORD, FOFX_EARLYFAILURE,
            FOFX_NOCOPYHOOKS, FileOperation, SHCreateItemFromParsingName,
        },
    },
    core::{GUID, HRESULT, IUnknown_Vtbl},
};

const FLAGS: u32 =
    FOF_SILENT | FOF_NOCONFIRMMKDIR | FOF_NOERRORUI | FOFX_EARLYFAILURE | FOFX_NOCOPYHOOKS;
const UNDO: u32 = FOF_ALLOWUNDO | FOFX_ADDUNDORECORD;
const _: () = assert!(FLAGS & UNDO == 0);
const ITEM: GUID = GUID::from_u128(0x43826d1e_e718_42ee_bc55_a1e261c37bfe);
const OPERATION: GUID = GUID::from_u128(0x947aab5f_0a5c_4c13_b4d6_4bf7836fc9f8);
type Ptr = *mut c_void;
type Queue = unsafe extern "system" fn(Ptr, Ptr, Ptr, *const u16, Ptr) -> HRESULT;

// IFileOperation in ShObjIdl_core.h. windows-sys supplies the shell entry points.
#[repr(C)]
struct Vtable {
    unknown: IUnknown_Vtbl,
    advise: unsafe extern "system" fn(Ptr, Ptr, *mut u32) -> HRESULT,
    unadvise: unsafe extern "system" fn(Ptr, u32) -> HRESULT,
    flags: unsafe extern "system" fn(Ptr, u32) -> HRESULT,
    progress_message_through_rename_items: [Ptr; 8],
    move_item: Queue,
    move_items: Ptr,
    copy_item: Queue,
    copy_items_through_new_item: [Ptr; 4],
    perform: unsafe extern "system" fn(Ptr) -> HRESULT,
    aborted: unsafe extern "system" fn(Ptr, *mut i32) -> HRESULT,
}

struct Interface(Ptr);
impl Drop for Interface {
    fn drop(&mut self) {
        // SAFETY: each successful factory call returns one owned COM reference.
        unsafe {
            ((**self.0.cast::<*const IUnknown_Vtbl>()).Release)(self.0);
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
fn item(path: &Path) -> io::Result<Interface> {
    let wide: Vec<_> = path.as_os_str().encode_wide().chain([0]).collect();
    let mut out = null_mut();
    check("SHCreateItemFromParsingName", unsafe {
        SHCreateItemFromParsingName(wide.as_ptr(), null_mut(), &ITEM, &mut out)
    })?;
    Ok(Interface(out))
}

#[derive(Copy, Clone)]
enum Mode {
    QueueWithUndo,
    PerformWithoutUndo,
    KeepNameWithoutUndo,
    RenameCollision,
    RecordMove,
    RecordCopy,
}

fn operation(flags: u32) -> io::Result<Interface> {
    let mut out = null_mut();
    check("CoCreateInstance", unsafe {
        CoCreateInstance(
            &FileOperation,
            null_mut(),
            CLSCTX_INPROC_SERVER,
            &OPERATION,
            &mut out,
        )
    })?;
    let op = Interface(out);
    // SAFETY: CoCreateInstance returned the requested IFileOperation.
    let vt = unsafe { &**op.0.cast::<*const Vtable>() };
    check("SetOperationFlags", unsafe { (vt.flags)(op.0, flags) })?;
    Ok(op)
}

fn run(source: &Path, folder: &Path, moving: bool, mode: Mode) -> io::Result<()> {
    run_many(&[source], folder, moving, mode)
}

fn run_many(sources: &[&Path], folder: &Path, moving: bool, mode: Mode) -> io::Result<()> {
    let flags = match mode {
        Mode::QueueWithUndo | Mode::RecordMove | Mode::RecordCopy => FLAGS | FOFX_ADDUNDORECORD,
        Mode::PerformWithoutUndo | Mode::KeepNameWithoutUndo => FLAGS,
        Mode::RenameCollision => FLAGS | FOF_RENAMEONCOLLISION,
    };
    let sink = sink::begin();
    let items = sources
        .iter()
        .map(|p| item(p))
        .collect::<io::Result<Vec<_>>>()?;
    let dest = item(folder)?;
    let op = operation(flags)?;
    let mut cookie = 0;
    let mut result = None;
    let mut aborted = 0;
    // SAFETY: the STA owns all interface references for the entire call. The
    // observer has process lifetime and operations never run concurrently.
    unsafe {
        let vt = &**op.0.cast::<*const Vtable>();
        check("Advise", (vt.advise)(op.0, sink, &mut cookie))?;
        let enqueue = if moving { vt.move_item } else { vt.copy_item };
        let name = match mode {
            Mode::RecordMove | Mode::RecordCopy => {
                assert_eq!(moving, matches!(mode, Mode::RecordMove));
                null()
            }
            Mode::KeepNameWithoutUndo => null(),
            _ => windows_sys::w!("final.bin"),
        };
        for src in &items {
            check("Queue", (enqueue)(op.0, src.0, dest.0, name, null_mut()))?;
        }
        // Queued operations on a separate object are discarded, never performed.
        if !matches!(mode, Mode::QueueWithUndo) {
            if !matches!(mode, Mode::RecordMove | Mode::RecordCopy) {
                assert_eq!(flags & UNDO, 0);
            }
            result = Some((vt.perform)(op.0));
            check("GetAnyOperationsAborted", (vt.aborted)(op.0, &mut aborted))?;
        }
        check("Unadvise", (vt.unadvise)(op.0, cookie))?;
    }
    drop(op);
    let events = sink::events();
    let (posted, succeeded) = sink::post_counts();
    println!(
        "{}",
        json!({
            "operation": if moving {"MoveItem"} else {"CopyItem"},
            "flags": format!("0x{flags:08x}"),
            "performed": result.is_some(),
            "perform_result": result.map(|hr|format!("0x{hr:08X}")),
            "aborted": result.map(|_| aborted!=0),
            "callbacks": events,
            "items_queued": items.len(),
            "items_posted": posted,
            "items_successful": succeeded,
            "post_copy_result": sink::copy_result().map(|hr|format!("0x{hr:08X}")),
            "post_move_result": sink::move_result().map(|hr|format!("0x{hr:08X}")),
            "undo_invoked":false
        })
    );
    if let Some(hr) = result {
        check("PerformOperations", hr)?;
        if aborted != 0 {
            return Err(io::Error::other("Shell operation aborted"));
        }
    }
    sink::verify(moving, result.is_some())?;
    if (items.len() > 1 || matches!(mode, Mode::KeepNameWithoutUndo))
        && (posted as usize != items.len() || succeeded != posted)
    {
        return Err(io::Error::other(
            "Expected one successful item callback per file",
        ));
    }
    Ok(())
}

fn pin(path: &Path) -> io::Result<File> {
    let f = File::options()
        .read(true)
        .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT | FILE_FLAG_BACKUP_SEMANTICS)
        .open(path)?;
    let m = f.metadata()?;
    if !m.is_dir() || m.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
        return Err(io::Error::other("Expected an ordinary test directory"));
    }
    Ok(f)
}
fn identity(path: &Path, bytes: &[u8]) -> io::Result<u64> {
    let mut f = File::options()
        .read(true)
        .share_mode(FILE_SHARE_READ)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
        .open(path)?;
    let m = f.metadata()?;
    let mut info = BY_HANDLE_FILE_INFORMATION::default();
    if unsafe { GetFileInformationByHandle(f.as_raw_handle(), &mut info) } == 0 {
        return Err(io::Error::last_os_error());
    }
    if !m.is_file()
        || m.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0
        || m.len() != bytes.len() as u64
        || info.nNumberOfLinks != 1
    {
        return Err(io::Error::other("Unexpected test file metadata"));
    }
    let mut found = vec![0; bytes.len()];
    f.read_exact(&mut found)?;
    if found != bytes {
        return Err(io::Error::other("Unexpected file contents"));
    }
    Ok((u64::from(info.nFileIndexHigh) << 32) | u64::from(info.nFileIndexLow))
}

fn guard_copy(path: &Path) -> io::Result<(File, verify::ReplacementStreams)> {
    let source = File::options()
        .read(true)
        .share_mode(FILE_SHARE_READ)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
        .open(path)?;
    Ok((source, verify::pin_replacement(path)?))
}

fn record(root: &Path, token: u128, moving: bool) -> io::Result<()> {
    let from = root.join("from");
    let to = root.join("to");
    fs::create_dir(&from)?;
    fs::create_dir(&to)?;
    let (_from_pin, _to_pin) = (pin(&from)?, pin(&to)?);
    let name = if moving {
        format!("Blink-Undo-{token}.txt")
    } else {
        format!("Blink-Copy-{token}.bin")
    };
    let src = from.join(&name);
    let dest = to.join(&name);
    let bytes = if moving {
        format!("Blink Copy Shell move probe {token}\r\n").into_bytes()
    } else {
        // Exercise multiple chunks and a short tail with the real verifier.
        token.to_le_bytes().repeat(32769)
    };
    File::create_new(&src)?.write_all(&bytes)?;
    let note = format!("Blink Copy ADS {token}");
    if !moving {
        File::create_new(from.join(format!("{name}:blink-note")))?.write_all(note.as_bytes())?;
    }
    let id = identity(&src, &bytes)?;
    if dest.try_exists()? {
        return Err(io::Error::other("Unexpected test destination"));
    }
    println!(
        "{}",
        json!({
            "root":root,
            "name":name,
            "from":src,
            "to":dest,
            "size":bytes.len(),
            "blake3":blake3::hash(&bytes).to_hex().to_string(),
            "file_index":format!("{id:016X}")
        })
    );
    io::stdout().flush()?;
    if !moving {
        let (_source, _streams) = guard_copy(&src)?;
        if identity(&src, &bytes)? != id {
            return Err(io::Error::other("Source changed before copy"));
        }
        run(&src, &to, false, Mode::RecordCopy)?;
        let _target = File::options()
            .read(true)
            .share_mode(FILE_SHARE_READ)
            .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
            .open(&dest)?;
        let _verified = verify::verify_file(&src, &dest, |_| Ok(()))?;
        let copied_id = identity(&dest, &bytes)?;
        if copied_id == id
            || identity(&src, &bytes)? != id
            || fs::read(from.join(format!("{name}:blink-note")))? != note.as_bytes()
        {
            return Err(io::Error::other("Unexpected copy identity or stream"));
        }
        let (a, b) = (_source.metadata()?, _target.metadata()?);
        println!(
            "{}",
            json!({"copied":true,"source_id_preserved":true,
            "target_file_index":format!("{copied_id:016X}"),"verified_streams":["::$DATA",":blink-note:$DATA"],
            "creation_time_equal":a.creation_time()==b.creation_time(),"last_write_time_equal":a.last_write_time()==b.last_write_time(),
            "undo_tested":false,"retained":true})
        );
        return Ok(());
    }
    run(&src, &to, true, Mode::RecordMove)?;
    if src.try_exists()? || identity(&dest, &bytes)? != id {
        return Err(io::Error::other("Unexpected move identity"));
    }
    println!(
        "{}",
        json!({"moved":true,"file_index_preserved":true,"undo_tested":false,"retained":true})
    );
    Ok(())
}

fn main() -> io::Result<()> {
    let args = std::env::args_os().skip(1).collect::<Vec<_>>();
    let option = match args.as_slice() {
        [] => "",
        [flag] if flag == "--record-move" => "--record-move",
        [flag] if flag == "--record-copy" => "--record-copy",
        [flag] if flag == "--history" => "--history",
        [flag] if flag == "--batch" => "--batch",
        [flag] if flag == "--move-safety" => "--move-safety",
        [flag] if flag == "--safety" => "--safety",
        _ => {
            return Err(io::Error::other(
                "usage: undo_probe.exe [--record-move | --record-copy | --history | --batch | --move-safety | --safety]",
            ));
        }
    };
    check("CoInitializeEx", unsafe {
        CoInitializeEx(
            null(),
            (COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE) as u32,
        )
    })?;
    let _sta = Apartment;
    // A standalone --history binary can run in Windows Sandbox with no
    // checkout or writable host data. Keep its files on the guest volume.
    let mut target = Path::new(env!("CARGO_MANIFEST_DIR")).join("target");
    if option == "--history" && !target.try_exists()? {
        target = std::env::temp_dir();
    }
    let _target = pin(&target)?;
    let token = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(io::Error::other)?
        .as_nanos();
    let root = target.join(format!("undo-{}-{token}", std::process::id()));
    fs::create_dir(&root)?;
    let guard = pin(&root)?;
    eprintln!("Probe directory {}", root.display());
    if matches!(option, "--history" | "--batch") {
        return history::probe(&root, token, option == "--history");
    }
    if option == "--move-safety" {
        return move_safety::probe(&root, token);
    }
    if option == "--record-move" || option == "--record-copy" {
        return record(&root, token, option == "--record-move");
    }
    if option == "--safety" {
        callbacks::probe(&root, token)?;
        safety::probe(&root, token)?;
        drop(guard);
        return fs::remove_dir(root);
    }
    let src = root.join("source.bin");
    let bytes = token.to_le_bytes().repeat(256);
    File::create_new(&src)?.write_all(&bytes)?;
    let src_id = identity(&src, &bytes)?;
    for staged in [false, true] {
        let folder = root.join(if staged { "publish" } else { "copy" });
        fs::create_dir(&folder)?;
        let lock = pin(&folder)?;
        let output = folder.join("final.bin");
        let input = if staged {
            let tmp = folder.join("staged.tmp");
            File::create_new(&tmp)?.write_all(&bytes)?;
            tmp
        } else {
            src.clone()
        };
        let before = identity(&input, &bytes)?;
        run(&input, &folder, staged, Mode::QueueWithUndo)?;
        if output.try_exists()? || identity(&input, &bytes)? != before {
            return Err(io::Error::other("Queued request changed files"));
        }
        if staged {
            // Match the guard retained by win32::reopen_staged. A second
            // path-based mover should be unable to publish this exact file.
            let retained = File::options()
                .access_mode(DELETE | FILE_READ_ATTRIBUTES | FILE_WRITE_ATTRIBUTES | SYNCHRONIZE)
                .share_mode(FILE_SHARE_READ)
                .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
                .open(&input)?;
            let guarded = run(&input, &folder, true, Mode::PerformWithoutUndo);
            drop(retained);
            if output.try_exists()? || identity(&input, &bytes)? != before {
                return Err(io::Error::other("Guarded stage was not preserved"));
            }
            // An unrelated failure must not count as a successful lock test.
            if sink::move_result() != Some(COPYENGINE_E_SHARING_VIOLATION_SRC) {
                guarded?;
                return Err(io::Error::other("Expected a source sharing violation"));
            }
            println!(
                "{}",
                json!({"case":"guarded_stage","rejected":"COPYENGINE_E_SHARING_VIOLATION_SRC","stage_preserved":true})
            );
        }
        run(&input, &folder, staged, Mode::PerformWithoutUndo)?;
        let after = identity(&output, &bytes)?;
        if identity(&src, &bytes)? != src_id
            || input.try_exists()? == staged
            || (before == after) != staged
        {
            return Err(io::Error::other(
                "Unexpected source or result file identity",
            ));
        }
        println!(
            "{}",
            json!({
                "case":if staged{"stage"}else{"copy"},
                "queued_only_unchanged":true,
                "source_preserved":true,
                "bytes_equal":true,
                "input_identity_retained_at_destination":before==after
            })
        );
        fs::remove_file(output)?;
        drop(lock);
        fs::remove_dir(folder)?;
    }
    if identity(&src, &bytes)? != src_id {
        return Err(io::Error::other("Source changed"));
    }
    fs::remove_file(src)?;
    drop(guard);
    fs::remove_dir(root)
}
