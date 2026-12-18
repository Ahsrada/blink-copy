//! Compare a veto on one operation with a separate operation in the same STA.
use super::{FLAGS, Interface, Vtable, check, identity, item, operation, pin, sink};
use serde_json::json;
use std::{
    fs,
    io::{self, Write},
    path::Path,
    ptr::null_mut,
};
use windows_sys::{Win32::Foundation::E_ABORT, w};

fn table(op: &Interface) -> &Vtable {
    // SAFETY: only IFileOperation owners from operation() are passed here.
    unsafe { &**op.0.cast::<*const Vtable>() }
}

pub(super) fn probe(root: &Path, token: u128) -> io::Result<()> {
    let dir = root.join("callbacks");
    fs::create_dir(&dir)?;
    let guard = pin(&dir)?;
    let input = dir.join("source.bin");
    let output = dir.join("final.bin");
    let other = dir.join("other.bin");
    let next_input = dir.join("next-source.bin");
    let next_output = dir.join("next.bin");
    let bytes = token.to_le_bytes().repeat(1024);
    let next_bytes = token.to_be_bytes();
    fs::File::create_new(&input)?.write_all(&bytes)?;
    fs::File::create_new(&next_input)?.write_all(&next_bytes)?;
    let id = identity(&input, &bytes)?;
    let next_id = identity(&next_input, &next_bytes)?;
    let src = item(&input)?;
    let next = item(&next_input)?;
    let dest = item(&dir)?;
    for before in [true, false] {
        if output.try_exists()? || other.try_exists()? || next_output.try_exists()? {
            return Err(io::Error::other("Destination already exists"));
        }
        let op = operation(FLAGS)?;
        let vt = table(&op);
        let mut cookie = 0;
        let observer = sink::reject_copy(&output, before);
        let mut aborted = 0;
        // SAFETY: all objects are live on the same STA and both file names are
        // fixed, distinct, NUL-terminated children of the new test directory.
        let hr = unsafe {
            check("Advise", (vt.advise)(op.0, observer, &mut cookie))?;
            if before {
                // Keep A subscribed while B copies to a different name.
                let b = operation(FLAGS)?;
                let bv = table(&b);
                check(
                    "Queue B",
                    (bv.copy_item)(b.0, src.0, dest.0, w!("other.bin"), null_mut()),
                )?;
                check(
                    "Queue B second",
                    (bv.copy_item)(b.0, next.0, dest.0, w!("next.bin"), null_mut()),
                )?;
                check("Perform B", (bv.perform)(b.0))?;
                check("Aborted B", (bv.aborted)(b.0, &mut aborted))?;
                if aborted != 0
                    || !sink::events().is_empty()
                    || identity(&other, &bytes)? == id
                    || identity(&next_output, &next_bytes)? == next_id
                {
                    return Err(io::Error::other("Separate operation not isolated"));
                }
                println!(
                    "{}",
                    json!({"case":"separate_operation","files_copied":2,"callbacks_on_observer":sink::events()})
                );
                fs::remove_file(&other)?;
                fs::remove_file(&next_output)?;
            }
            check(
                "Queue A",
                (vt.copy_item)(op.0, src.0, dest.0, w!("final.bin"), null_mut()),
            )?;
            check(
                "Queue A second",
                (vt.copy_item)(op.0, next.0, dest.0, w!("next.bin"), null_mut()),
            )?;
            let result = (vt.perform)(op.0);
            check("Aborted A", (vt.aborted)(op.0, &mut aborted))?;
            check("Unadvise", (vt.unadvise)(op.0, cookie))?;
            result
        };
        let retained = output.try_exists()?;
        let second = next_output.try_exists()?;
        let events = sink::events();
        println!(
            "{}",
            json!({
                "case":if before {"veto_before"}else{"veto_after"},
                "second_file_created":second,
                "perform_result":format!("0x{hr:08X}"),"aborted":aborted!=0,"callbacks":events,
                "post_copy_result":sink::copy_result().map(|h|format!("0x{h:08X}")),
                "final_at_pre":sink::final_name_visible(true),
                "final_at_post":sink::final_name_visible(false),
                "final_after_return":retained
            })
        );
        if hr != E_ABORT
            || second
            || identity(&input, &bytes)? != id
            || identity(&next_input, &next_bytes)? != next_id
            || !events.contains(&"PreCopyItem")
            || (before && retained)
            || (!before
                && !(sink::copy_result().is_some_and(|h| h >= 0)
                    && sink::final_name_visible(false)))
        {
            return Err(io::Error::other("Unexpected veto behavior"));
        }
        if retained {
            if identity(&output, &bytes)? == id {
                return Err(io::Error::other("Unexpected file identity"));
            }
            fs::remove_file(&output)?;
        }
    }
    drop((src, next, dest));
    fs::remove_file(next_input)?;
    fs::remove_file(input)?;
    drop(guard);
    fs::remove_dir(dir)
}
