//! Exercise the public command line, including operations that must fail before
//! touching the first of several inputs.
use std::{
    fs::{self, File},
    hash::{BuildHasher, RandomState},
    io,
    os::windows::{fs::OpenOptionsExt, io::AsRawHandle},
    path::{Path, PathBuf},
    process::Command,
};
use windows_sys::Win32::Storage::FileSystem::{
    BY_HANDLE_FILE_INFORMATION, FILE_ATTRIBUTE_REPARSE_POINT, FILE_FLAG_BACKUP_SEMANTICS,
    FILE_FLAG_OPEN_REPARSE_POINT, FILE_READ_ATTRIBUTES, FILE_SHARE_READ, FILE_SHARE_WRITE,
    GetFileInformationByHandle,
};

fn fresh_dir(parent: &Path) -> io::Result<PathBuf> {
    let nonce = RandomState::new().hash_one(std::process::id());
    let path = parent.join(format!("blink-transfer-{nonce:016x}"));
    fs::create_dir(&path)?;
    Ok(path)
}

struct Temp(PathBuf);

impl Temp {
    fn new() -> io::Result<Self> {
        Ok(Self(fresh_dir(&std::env::temp_dir())?))
    }

    fn dir(&self, name: &str) -> io::Result<PathBuf> {
        let path = self.0.join(name);
        fs::create_dir(&path)?;
        Ok(path)
    }
}

impl Drop for Temp {
    fn drop(&mut self) {
        if let Err(e) = fs::remove_dir_all(&self.0)
            && !std::thread::panicking()
        {
            panic!("cleanup {}: {e}", self.0.display());
        }
    }
}

fn invoke(args: &[&str], sources: &[&Path], dest: &Path, expected: i32) -> io::Result<()> {
    let output = Command::new(env!("CARGO_BIN_EXE_blink-copy"))
        .args(args)
        .args(sources)
        .arg(dest)
        .output()?;
    assert_eq!(
        output.status.code(),
        Some(expected),
        "{args:?} {sources:?} -> {dest:?}\n{}",
        String::from_utf8_lossy(&output.stderr)
    );
    if expected != 0 {
        assert!(!output.stderr.is_empty());
    }
    Ok(())
}

// A real volume and file index distinguishes a rename from copy-and-delete.
#[derive(Debug, PartialEq, Eq)]
struct Id(u32, u64);

fn pin(path: &Path) -> io::Result<(File, Id)> {
    let file = File::options()
        .access_mode(FILE_READ_ATTRIBUTES)
        .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
        .open(path)?;
    let mut info = BY_HANDLE_FILE_INFORMATION::default();
    // SAFETY: file owns the live handle, info is writable for the whole call.
    if unsafe { GetFileInformationByHandle(file.as_raw_handle(), &mut info) } == 0 {
        return Err(io::Error::last_os_error());
    }
    if info.dwFileAttributes & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
        return Err(io::Error::other(format!(
            "unexpected reparse point {path:?}"
        )));
    }
    let index = (u64::from(info.nFileIndexHigh) << 32) | u64::from(info.nFileIndexLow);
    Ok((file, Id(info.dwVolumeSerialNumber, index)))
}

fn id(path: &Path) -> io::Result<Id> {
    Ok(pin(path)?.1)
}

fn stream(path: &Path) -> PathBuf {
    let mut name = path.as_os_str().to_owned();
    name.push(":보조 스트림");
    name.into()
}

const FILE: &str = "보고서 🦀.bin";
const TREE: &str = "tree";
const LEAF: &str = "tree/inner/leaf.txt";
const EMPTY: &str = "tree/empty";

fn seed(root: &Path) -> io::Result<()> {
    fs::create_dir_all(root.join("tree/inner"))?;
    fs::create_dir(root.join(EMPTY))?;
    fs::write(root.join(FILE), vec![42; 524_311])?;
    fs::write(stream(&root.join(FILE)), b"file stream")?;
    fs::write(root.join(LEAF), [])?;
    fs::write(stream(&root.join(LEAF)), vec![123; 262_147])?;
    Ok(())
}

fn check_payload(root: &Path) -> io::Result<()> {
    assert!(fs::read(root.join(FILE))? == vec![42; 524_311]);
    assert_eq!(fs::read(stream(&root.join(FILE)))?, b"file stream");
    assert!(fs::read(root.join(LEAF))?.is_empty());
    assert!(fs::read(stream(&root.join(LEAF)))? == vec![123; 262_147]);
    assert_eq!(fs::read_dir(root.join(EMPTY))?.count(), 0);
    assert_eq!(fs::read_dir(root.join(TREE))?.count(), 2);
    assert_eq!(fs::read_dir(root.join("tree/inner"))?.count(), 1);
    Ok(())
}

#[test]
fn same_volume_move_preserves_file_and_directory_identity() -> io::Result<()> {
    let tmp = Temp::new()?;
    let source = tmp.dir("source")?;
    let dest = tmp.dir("dest")?;
    seed(&source)?;
    let identities = |root: &Path| {
        [FILE, TREE, LEAF, EMPTY]
            .iter()
            .map(|name| id(&root.join(name)))
            .collect::<io::Result<Vec<_>>>()
    };
    let before = identities(&source)?;
    invoke(
        &["move"],
        &[&source.join(FILE), &source.join(TREE)],
        &dest,
        0,
    )?;
    assert_eq!(fs::read_dir(source)?.count(), 0);
    assert_eq!(fs::read_dir(&dest)?.count(), 2);
    assert_eq!(before, identities(&dest)?);
    check_payload(&dest)
}

#[test]
fn verified_multi_copy_preserves_empty_files_and_large_named_streams() -> io::Result<()> {
    let tmp = Temp::new()?;
    let source = tmp.dir("source")?;
    let dest = tmp.dir("dest")?;
    seed(&source)?;
    invoke(
        &["copy", "--verify"],
        &[&source.join(TREE), &source.join(FILE)],
        &dest,
        0,
    )?;
    for root in [&source, &dest] {
        check_payload(root)?;
        assert_eq!(fs::read_dir(root)?.count(), 2);
    }
    for name in [FILE, TREE, LEAF, EMPTY] {
        assert_ne!(id(&source.join(name))?, id(&dest.join(name))?);
    }
    Ok(())
}

#[test]
fn default_policy_refuses_the_whole_selection_and_skip_moves_only_new_items() -> io::Result<()> {
    let tmp = Temp::new()?;
    let source = tmp.dir("source")?;
    let dest = tmp.dir("dest")?;
    let new = source.join("new");
    let clash = source.join("clash");
    let existing = dest.join("clash");
    fs::write(&new, b"new")?;
    fs::write(&clash, b"source")?;
    fs::write(&existing, b"existing")?;
    let original = id(&existing)?;
    for args in [
        &["move"][..],
        &["copy", "--verify"],
        &["move", "--skip", "--overwrite"],
    ] {
        invoke(args, &[&new, &clash], &dest, 1)?;
        assert!(!dest.join("new").try_exists()?);
        assert_eq!(fs::read(&new)?, b"new");
    }
    invoke(&["move", "--skip"], &[&clash, &new], &dest, 0)?;
    assert!(!new.try_exists()?);
    assert_eq!(fs::read(dest.join("new"))?, b"new");
    assert_eq!(fs::read(clash)?, b"source");
    assert_eq!(id(&existing)?, original);
    assert_eq!(fs::read(existing)?, b"existing");
    Ok(())
}

#[test]
fn keep_both_preserves_existing_files_and_numbers_dotted_folder_names() -> io::Result<()> {
    let tmp = Temp::new()?;
    let dest = tmp.dir("dest")?;
    let file = tmp.0.join("report.final.txt");
    let folder = tmp.dir("archive.v1")?;
    fs::write(&file, b"input")?;
    fs::write(folder.join("item"), b"nested")?;
    fs::create_dir(dest.join("archive.v1"))?;
    fs::write(dest.join("report.final.txt"), b"keep")?;
    fs::write(dest.join("report.final (2).txt"), b"also keep")?;
    invoke(&["move", "--keep-both"], &[&file, &folder], &dest, 0)?;
    assert!(!file.try_exists()? && !folder.try_exists()?);
    assert_eq!(fs::read_dir(dest.join("archive.v1"))?.count(), 0);
    assert_eq!(fs::read(dest.join("archive.v1 (2)/item"))?, b"nested");
    assert_eq!(fs::read(dest.join("report.final.txt"))?, b"keep");
    assert_eq!(fs::read(dest.join("report.final (2).txt"))?, b"also keep");
    assert_eq!(fs::read(dest.join("report.final (3).txt"))?, b"input");
    assert_eq!(fs::read_dir(dest)?.count(), 5);
    Ok(())
}

#[test]
fn overwrite_merges_nested_folders_without_removing_unrelated_children() -> io::Result<()> {
    for op in ["copy", "move"] {
        let tmp = Temp::new()?;
        let tree = tmp.dir("tree")?;
        let dest = tmp.dir("dest")?;
        let target = dest.join("tree");
        for root in [&tree, &target] {
            fs::create_dir_all(root.join("one/two"))?;
        }
        let input = tree.join("one/two/data");
        let output = target.join("one/two/data");
        fs::write(&input, b"replacement")?;
        fs::write(stream(&input), b"replacement stream")?;
        fs::write(tree.join("one/new"), b"addition")?;
        fs::write(&output, b"old")?;
        fs::write(stream(&output), b"old stream")?;
        fs::write(target.join("one/two/other"), b"unrelated")?;
        let old_dir = id(&target)?;
        let incoming = id(&input)?;
        invoke(&[op, "--verify", "--overwrite"], &[&tree], &dest, 0)?;
        assert_eq!(id(&target)?, old_dir);
        assert_eq!(fs::read(&output)?, b"replacement");
        assert_eq!(fs::read(stream(&output))?, b"replacement stream");
        assert_eq!(fs::read(target.join("one/new"))?, b"addition");
        assert_eq!(fs::read(target.join("one/two/other"))?, b"unrelated");
        assert_eq!(fs::read_dir(target.join("one/two"))?.count(), 2);
        if op == "move" {
            assert!(!tree.try_exists()?);
            assert_eq!(id(&output)?, incoming);
        } else {
            assert_eq!(id(&input)?, incoming);
            assert_ne!(id(&output)?, incoming);
            assert_eq!(fs::read(input)?, b"replacement");
        }
    }
    Ok(())
}

#[test]
fn overwrite_cannot_replace_a_hard_link_an_alias_or_a_different_entry_type() -> io::Result<()> {
    let tmp = Temp::new()?;
    let source = tmp.0.join("item");
    let linked = tmp.dir("linked")?;
    let same = tmp.dir("same")?;
    let conflict = tmp.dir("conflict")?;
    fs::write(&source, b"incoming")?;
    fs::write(linked.join("item"), b"previous")?;
    fs::hard_link(linked.join("item"), tmp.0.join("alias"))?;
    fs::hard_link(&source, same.join("item"))?;
    fs::create_dir(conflict.join("item"))?;
    fs::write(conflict.join("item/child"), b"keep")?;
    for op in ["move", "copy"] {
        for dest in [&linked, &same, &conflict] {
            invoke(&[op, "--overwrite"], &[&source], dest, 1)?;
            assert_eq!(fs::read_dir(dest)?.count(), 1);
        }
        let inverse = tmp.dir(&format!("inverse-{op}"))?;
        fs::write(inverse.join("item"), b"file")?;
        invoke(&[op, "--overwrite"], &[&conflict.join("item")], &inverse, 1)?;
        assert_eq!(fs::read(inverse.join("item"))?, b"file");
        assert_eq!(fs::read(conflict.join("item/child"))?, b"keep");
        assert_eq!(fs::read(&source)?, b"incoming");
        assert_eq!(id(&source)?, id(&same.join("item"))?);
        assert_eq!(fs::read(linked.join("item"))?, b"previous");
        assert_eq!(id(&linked.join("item"))?, id(&tmp.0.join("alias"))?);
    }
    Ok(())
}

#[test]
fn overlapping_inputs_and_destinations_are_rejected_before_any_writes() -> io::Result<()> {
    let tmp = Temp::new()?;
    let first = tmp.0.join("first");
    let tree = tmp.dir("tree")?;
    let child = tmp.dir("tree/child")?;
    let leaf = child.join("leaf");
    let dest = tmp.dir("dest")?;
    fs::write(&first, b"first")?;
    fs::write(&leaf, b"inside")?;
    for args in [
        &["copy"][..],
        &["copy", "--verify"],
        &["move"],
        &["move", "--overwrite"],
    ] {
        invoke(args, &[&first, &tree], &child, 1)?;
        invoke(args, &[&first, &tree, &leaf], &dest, 1)?;
        invoke(args, &[&first, &child, &tree], &dest, 1)?;
        assert_eq!(fs::read(&first)?, b"first");
        assert_eq!(fs::read(&leaf)?, b"inside");
        assert_eq!(fs::read_dir(&dest)?.count(), 0);
        assert_eq!(fs::read_dir(&child)?.count(), 1);
    }
    Ok(())
}

#[test]
fn two_inputs_must_not_publish_over_each_other_even_with_overwrite() -> io::Result<()> {
    for name in ["item.txt", "ITEM.txt"] {
        for args in [
            &["move", "--overwrite"][..],
            &["move"],
            &["copy", "--verify"],
            &["copy", "--overwrite"],
        ] {
            let tmp = Temp::new()?;
            let first = tmp.dir("one")?.join("item.txt");
            let second = tmp.dir("two")?.join(name);
            let dest = tmp.dir("dest")?;
            fs::write(&first, b"first")?;
            fs::write(&second, b"second")?;
            invoke(args, &[&first, &second], &dest, 1)?;
            assert_eq!(fs::read(first)?, b"first");
            assert_eq!(fs::read(second)?, b"second");
            assert_eq!(fs::read_dir(dest)?.count(), 0);
        }
    }
    Ok(())
}

#[test]
fn explicit_keep_both_can_copy_distinct_inputs_with_the_same_name() -> io::Result<()> {
    let tmp = Temp::new()?;
    let first = tmp.dir("one")?.join("item.txt");
    let second = tmp.dir("two")?.join("item.txt");
    let dest = tmp.dir("dest")?;
    fs::write(&first, b"first")?;
    fs::write(&second, b"second")?;
    invoke(
        &["copy", "--verify", "--keep-both"],
        &[&first, &second],
        &dest,
        0,
    )?;
    assert_eq!(fs::read(dest.join("item.txt"))?, fs::read(first)?);
    assert_eq!(fs::read(dest.join("item (2).txt"))?, fs::read(second)?);
    assert_eq!(fs::read_dir(dest)?.count(), 2);
    Ok(())
}

#[test]
fn a_merge_must_not_replace_another_selected_source() -> io::Result<()> {
    let tmp = Temp::new()?;
    let tree = tmp.dir("tree")?;
    let dest = tmp.dir("dest")?;
    let previous = tmp.dir("dest/tree")?.join("item");
    fs::write(tree.join("item"), b"new")?;
    fs::write(&previous, b"selected")?;
    for op in ["copy", "move"] {
        for inputs in [
            [tree.as_path(), previous.as_path()],
            [previous.as_path(), tree.as_path()],
        ] {
            invoke(&[op, "--overwrite"], &inputs, &dest, 1)?;
            assert_eq!(fs::read(tree.join("item"))?, b"new");
            assert_eq!(fs::read(&previous)?, b"selected");
            assert!(!dest.join("item").try_exists()?);
        }
    }
    Ok(())
}

// Hold the pre-existing test directory and the exclusive scratch child against
// rename. Never traverse a junction or recursively clean a shared test drive.
struct DriveScratch {
    root: PathBuf,
    _parent: File,
    guard: Option<File>,
    volume: u32,
}

impl DriveScratch {
    fn new(parent: &Path) -> io::Result<Self> {
        let (parent_guard, _) = pin(parent)?;
        let root = fresh_dir(parent)?;
        let (guard, identity) = pin(&root)?;
        Ok(Self {
            root,
            _parent: parent_guard,
            guard: Some(guard),
            volume: identity.0,
        })
    }

    fn cleanup(&mut self) -> io::Result<()> {
        // Unlink only our named fixtures, after checking their contents. Any
        // unexpected entry survives and makes non-recursive remove_dir fail.
        let mut guards = Vec::new();
        for name in [TREE, "tree/inner", EMPTY] {
            let path = self.root.join(name);
            if path.try_exists()? {
                guards.push(pin(&path)?.0);
            }
        }
        for name in [FILE, LEAF, "first", "blocked", "alias"] {
            let path = self.root.join(name);
            if !path.try_exists()? {
                continue;
            }
            let (guard, _) = pin(&path)?;
            let data = fs::read(&path)?;
            let ours = match name {
                FILE => data == vec![42; 524_311] && fs::read(stream(&path))? == b"file stream",
                LEAF => data.is_empty() && fs::read(stream(&path))? == vec![123; 262_147],
                "first" => data == b"first source" && fs::read(stream(&path))? == b"first stream",
                "blocked" | "alias" => data == b"blocked source" || data == b"protected target",
                _ => false,
            };
            if !ours {
                return Err(io::Error::other(format!("unexpected contents at {path:?}")));
            }
            drop(guard);
            fs::remove_file(path)?;
        }
        drop(guards);
        for name in [EMPTY, "tree/inner", TREE] {
            let path = self.root.join(name);
            if path.try_exists()? {
                fs::remove_dir(path)?;
            }
        }
        drop(self.guard.take());
        fs::remove_dir(&self.root)
    }
}

impl Drop for DriveScratch {
    fn drop(&mut self) {
        if let Err(e) = self.cleanup() {
            if std::thread::panicking() {
                eprintln!("preserved scratch {:?}: {e}", self.root);
            } else {
                panic!("preserved scratch {:?}: {e}", self.root);
            }
        }
    }
}

#[test]
#[ignore = "requires writable D:\\test and E:\\test on distinct NTFS volumes"]
fn cross_volume_move_verifies_both_directions_and_retains_sources_on_failure() -> io::Result<()> {
    let d = Path::new(r"D:\test");
    let e = Path::new(r"E:\test");
    for (from, to) in [(d, e), (e, d)] {
        let input = DriveScratch::new(from)?;
        let output = DriveScratch::new(to)?;
        assert_ne!(input.volume, output.volume);
        let source = &input.root;
        let dest = &output.root;
        seed(source)?;
        let first = source.join("first");
        let blocked = source.join("blocked");
        fs::write(&first, b"first source")?;
        fs::write(stream(&first), b"first stream")?;
        fs::write(&blocked, b"blocked source")?;
        fs::write(dest.join("blocked"), b"protected target")?;
        fs::hard_link(dest.join("blocked"), dest.join("alias"))?;
        let previous = id(&dest.join("blocked"))?;

        // The second publication is forbidden. Even if the first is already
        // visible, neither original may be removed on this failed batch.
        invoke(&["move", "--overwrite"], &[&first, &blocked], dest, 1)?;
        assert_eq!(fs::read(&first)?, b"first source");
        assert_eq!(fs::read(stream(&first))?, b"first stream");
        assert_eq!(fs::read(&blocked)?, b"blocked source");
        let published = dest.join("first");
        if published.try_exists()? {
            assert_eq!(fs::read(&published)?, b"first source");
            assert_eq!(fs::read(stream(&published))?, b"first stream");
        }
        check_payload(source)?;
        invoke(
            &["move", "--skip"],
            &[&blocked, &source.join(FILE), &source.join(TREE)],
            dest,
            0,
        )?;
        check_payload(dest)?;
        assert!(!source.join(FILE).try_exists()?);
        assert!(!source.join(TREE).try_exists()?);
        assert_eq!(fs::read(blocked)?, b"blocked source");
        assert_eq!(fs::read_dir(source)?.count(), 2);
        assert_eq!(
            fs::read_dir(dest)?.count(),
            4 + usize::from(published.try_exists()?)
        );
        for name in ["blocked", "alias"] {
            assert_eq!(id(&dest.join(name))?, previous);
            assert_eq!(fs::read(dest.join(name))?, b"protected target");
        }
    }
    Ok(())
}
