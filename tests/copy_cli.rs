#[path = "../examples/stages/slots.rs"]
mod slots;

use std::{
    env,
    fs::{self, OpenOptions},
    hash::{BuildHasher, RandomState},
    os::windows::{ffi::OsStrExt, fs::OpenOptionsExt},
    path::{Path, PathBuf},
    process::Command,
};

struct Fixture(PathBuf);

impl Fixture {
    fn new() -> Self {
        let nonce = RandomState::new().hash_one(std::process::id());
        let path = env::temp_dir().join(format!("blink-copy-test-{nonce:016x}"));
        fs::create_dir(&path).unwrap();
        Self(path)
    }

    fn dir(&self, name: &str) -> PathBuf {
        let path = self.0.join(name);
        fs::create_dir(&path).unwrap();
        path
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.0).unwrap();
    }
}

fn copy(source: &Path, destination: &Path, expected_exit: i32) {
    let output = Command::new(env!("CARGO_BIN_EXE_blink-copy"))
        .arg("copy")
        .arg(source)
        .arg(destination)
        .output()
        .unwrap();
    assert_eq!(
        output.status.code(),
        Some(expected_exit),
        "{} -> {}  {}",
        source.display(),
        destination.display(),
        String::from_utf8_lossy(&output.stderr)
    );
    if expected_exit != 0 {
        assert!(!output.stderr.is_empty());
    }
}

fn assert_empty(dir: &Path) {
    assert!(
        fs::read_dir(dir).unwrap().next().is_none(),
        "{}",
        dir.display()
    );
}

#[test]
fn copies_a_unicode_tree_with_empty_entries_and_long_paths() {
    let fixture = Fixture::new();
    let source = fixture.dir("원본 📂");
    let dest = fixture.dir("복사 대상");
    let section = "경로".repeat(65);
    let deep = Path::new(&section).join(&section).join("자료 🦀.bin");
    let file = source.join(&deep);
    assert!(file.as_os_str().encode_wide().count() > 260);
    fs::create_dir_all(file.parent().unwrap()).unwrap();
    fs::create_dir(source.join("빈 폴더")).unwrap();
    fs::write(source.join("zero.txt"), []).unwrap();
    let bytes: Vec<_> = (0..=255u8).cycle().take(1_048_583).collect();
    fs::write(&file, &bytes).unwrap();

    copy(&source, &dest, 0);
    let result = dest.join("원본 📂");
    for root in [&source, &result] {
        assert_empty(&root.join("빈 폴더"));
        assert!(fs::read(root.join("zero.txt")).unwrap().is_empty());
        assert!(fs::read(root.join(&deep)).unwrap() == bytes);
    }
    fs::write(source.join("new.txt"), b"do not merge").unwrap();
    copy(&source, &dest, 1);
    assert!(!result.join("new.txt").try_exists().unwrap());
}

#[test]
fn refuses_to_overwrite_existing_files_or_hard_links() {
    let fixture = Fixture::new();
    let source = fixture.0.join("same.txt");
    let existing = fixture.dir("existing");
    let linked = fixture.dir("linked");
    fs::write(&source, b"original").unwrap();
    fs::write(existing.join("same.txt"), b"keep").unwrap();
    fs::hard_link(&source, linked.join("same.txt")).unwrap();

    copy(&source, &existing, 1);
    copy(&source, &linked, 1);
    copy(&source, &fixture.0, 1);
    assert_eq!(fs::read(&source).unwrap(), b"original");
    assert_eq!(fs::read(existing.join("same.txt")).unwrap(), b"keep");
    // The alias must still refer to the same file, even if its contents matched.
    fs::write(&source, b"changed").unwrap();
    assert_eq!(fs::read(linked.join("same.txt")).unwrap(), b"changed");
    for dir in [existing, linked] {
        assert_eq!(fs::read_dir(dir).unwrap().count(), 1);
    }
}

#[test]
fn rejects_copying_a_directory_to_itself_or_its_descendant() {
    let fixture = Fixture::new();
    let source = fixture.dir("source");
    let child = source.join("child");
    fs::create_dir(&child).unwrap();
    copy(&source, &source, 1);
    copy(&source, &child, 1);
    assert_eq!(fs::read_dir(&source).unwrap().count(), 1);
    assert_empty(&child);
}

#[test]
fn locked_source_leaves_no_final_or_temporary_file_and_can_be_retried() {
    let fixture = Fixture::new();
    let source = fixture.0.join("locked.bin");
    let dest = fixture.dir("dest");
    fs::write(&source, b"retained").unwrap();
    let lock = OpenOptions::new()
        .read(true)
        .share_mode(0)
        .open(&source)
        .unwrap();
    copy(&source, &dest, 1);
    assert_empty(&dest);
    drop(lock);
    assert_eq!(fs::read(&source).unwrap(), b"retained");
    copy(&source, &dest, 0);
    assert_eq!(fs::read(dest.join("locked.bin")).unwrap(), b"retained");
    assert_eq!(fs::read_dir(dest).unwrap().count(), 1);
}

#[test]
fn does_not_follow_junctions_in_roots_ancestors_or_walked_trees() {
    let fixture = Fixture::new();
    let source = fixture.dir("source");
    fs::write(source.join("zz.txt"), b"after").unwrap();
    let dest = fixture.dir("dest");
    let regular = fixture.dir("regular");
    let link = source.join("junction");
    fs::write(regular.join("data.txt"), b"private").unwrap();
    // Only fixed literals enter cmd.exe. The absolute fixture path is the working directory.
    let status = Command::new("cmd.exe")
        .current_dir(&fixture.0)
        .args(["/d", "/c", "mklink", "/J", r"source\junction", "regular"])
        .output()
        .unwrap();
    assert!(status.status.success(), "{status:?}");
    assert_eq!(fs::read(link.join("data.txt")).unwrap(), b"private");

    copy(&link, &dest, 1);
    copy(&link.join("data.txt"), &dest, 1);
    assert_empty(&dest);
    let file = fixture.0.join("item.txt");
    fs::write(&file, b"item").unwrap();
    copy(&file, &link, 1);
    assert!(!regular.join("item.txt").try_exists().unwrap());
    copy(&source, &dest, 1);
    assert!(!dest.join("source/junction").try_exists().unwrap());
    assert_eq!(fs::read(dest.join("source/zz.txt")).unwrap(), b"after");
    assert_eq!(fs::read(regular.join("data.txt")).unwrap(), b"private");
    fs::remove_dir(link).unwrap();
}
