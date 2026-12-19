use super::*;
use crate::shell::registration::keys;
use crate::shell::tests::{Keys, Mock};

const APP: &str = r"D:\유틸 📂\Blink Copy\blink-copy.exe";

#[test]
fn only_registers_the_sibling_dll_and_two_drop_targets() -> io::Result<()> {
    let [class, server, folder, drive] = keys(Path::new(APP))?;
    let clsid = class.path.strip_prefix(r"Software\Classes\CLSID\").unwrap();
    assert_eq!(clsid, "{A87B7B76-6C8B-4417-69C8-1F16D449A064}");
    assert_ne!(
        class.path,
        keys(Path::new(r"D:\other\blink-copy.exe"))?[0].path
    );
    assert_eq!(class.path, keys(Path::new(&APP.to_lowercase()))?[0].path);
    assert_eq!(server.path, format!(r"{}\InprocServer32", class.path));
    assert_eq!(
        server.values,
        [
            ("", r"D:\유틸 📂\Blink Copy\blink_copy_shell.dll".into()),
            ("ThreadingModel", "Apartment".into())
        ]
    );
    for (key, kind) in [(folder, "Directory"), (drive, "Drive")] {
        assert_eq!(
            key.path,
            format!(r"Software\Classes\{kind}\shellex\DragDropHandlers\Ahsrada.BlinkCopy")
        );
        assert_eq!(
            key.values,
            [("", clsid.into()), ("BlinkCopy.Owner", APP.into())]
        );
    }
    for path in [
        "blink-copy.exe",
        r"D:\other.exe",
        r"D:\blink-copy.exe:stream",
    ] {
        assert!(keys(Path::new(path)).is_err());
    }
    Ok(())
}

#[test]
fn repeatable_and_independent_of_static_verbs() -> io::Result<()> {
    let keys = keys(Path::new(APP))?;
    let prior = Key {
        path: r"Software\Classes\Directory\shell\Ahsrada.BlinkCopy.Copy".into(),
        children: 1,
        values: vec![],
    };
    let initial = Keys::from([(prior.path.clone(), prior)]);
    let mut actual = initial.clone();
    assert!(!registered(&Mock::begin(&mut actual), &keys)?);
    assert!(!apply(Mock::begin(&mut actual), &keys, false)?);
    assert!(apply(Mock::begin(&mut actual), &keys, true)?);
    assert!(registered(&Mock::begin(&mut actual), &keys)?);
    assert!(!apply(Mock::begin(&mut actual), &keys, true)?);
    assert_eq!(actual.len(), initial.len() + 4);
    let mut tx = Mock::begin(&mut actual);
    tx.machine = Some(&keys[0].path);
    assert!(apply(tx, &keys, false)?);
    assert_eq!(actual, initial);
    Ok(())
}

fn assert_protected(mut actual: Keys, expected: &[Key; 4]) {
    let prior = actual.clone();
    assert!(registered(&Mock::begin(&mut actual), expected).is_err());
    for enable in [true, false] {
        assert!(apply(Mock::begin(&mut actual), expected, enable).is_err());
        assert_eq!(actual, prior);
    }
}

#[test]
fn protects_machine_foreign_and_incomplete_registrations() -> io::Result<()> {
    let ours = keys(Path::new(APP))?;
    let mut actual = Keys::new();
    apply(Mock::begin(&mut actual), &ours, true)?;
    assert_protected(
        actual.clone(),
        &keys(Path::new(r"C:\Other\blink-copy.exe"))?,
    );
    for key in &ours {
        let mut empty = Keys::new();
        let mut tx = Mock::begin(&mut empty);
        tx.machine = Some(&key.path);
        assert!(apply(tx, &ours, true).is_err());
        assert!(empty.is_empty());

        let mut modified = actual.clone();
        modified.remove(&key.path);
        assert_protected(modified, &ours);
        let mut modified = actual.clone();
        modified.get_mut(&key.path).unwrap().children += 1;
        assert_protected(modified, &ours);
        let mut modified = actual.clone();
        modified.get_mut(&key.path).unwrap().values[0].1.push('!');
        assert_protected(modified, &ours);
    }
    Ok(())
}

#[test]
fn rolls_back_every_failed_write_delete_and_commit() -> io::Result<()> {
    let keys = keys(Path::new(APP))?;
    let mut actual = Keys::new();
    for enable in [true, false] {
        let prior = actual.clone();
        for fail_at in 1..=keys.len() + 1 {
            let mut tx = Mock::begin(&mut actual);
            tx.fail_at = fail_at;
            assert!(apply(tx, &keys, enable).is_err());
            assert_eq!(actual, prior);
        }
        assert!(apply(Mock::begin(&mut actual), &keys, enable)?);
    }
    Ok(())
}

#[test]
fn falls_back_only_when_registry_transactions_are_unavailable() {
    for code in [6801, 50, 120] {
        let error = io::Error::from_raw_os_error(code);
        assert!(direct::if_unsupported(Err(error), || Ok(true)).unwrap());
    }
    for code in [5, 87, 183, 6800] {
        let result = direct::if_unsupported(Err(io::Error::from_raw_os_error(code)), || panic!());
        assert_eq!(result.unwrap_err().raw_os_error(), Some(code));
    }
    assert!(!direct::if_unsupported(Ok(false), || panic!()).unwrap());
}

// Unlike Mock, every successful mutation is immediately visible. Model the
// CLSID's changing child count and a possible unrelated edit during recovery.
#[derive(Default)]
struct Immediate {
    map: Keys,
    calls: usize,
    fail_at: usize,
    edit: Option<Key>,
}

impl Immediate {
    fn mutate(&mut self) -> io::Result<()> {
        self.calls += 1;
        if self.calls == self.fail_at {
            if let Some(foreign) = self.edit.take() {
                self.map.insert(foreign.path.clone(), foreign);
            }
            return Err(io::ErrorKind::PermissionDenied.into());
        }
        Ok(())
    }
}

impl Registry for Immediate {
    fn machine_exists(&self, _: &str) -> io::Result<bool> {
        Ok(false)
    }
    fn matches(&self, key: &Key) -> io::Result<Option<bool>> {
        Ok(self.map.get(&key.path).map(|actual| {
            let prefix = format!(r"{}\", key.path);
            let children = self.map.keys().filter(|p| p.starts_with(&prefix)).count();
            children == key.children as usize && actual.values == key.values
        }))
    }
    fn create(&mut self, key: &Key) -> io::Result<()> {
        self.mutate()?;
        if self.map.contains_key(&key.path) {
            return Err(conflict(&key.path));
        }
        self.map.insert(key.path.clone(), key.clone());
        Ok(())
    }
    fn remove(&mut self, key: &Key) -> io::Result<()> {
        self.mutate()?;
        if key.children != 0 || self.matches(key)? != Some(true) {
            return Err(conflict(&key.path));
        }
        self.map.remove(&key.path);
        Ok(())
    }
    fn commit(self) -> io::Result<()> {
        panic!("nontransactional changes must not rely on commit")
    }
}

#[test]
fn direct_writes_compensate_each_intermediate_failure() -> io::Result<()> {
    let keys = keys(Path::new(APP))?;
    let mut live = Immediate::default();
    for enable in [true, false] {
        let prior = live.map.clone();
        for failure in 1..=keys.len() {
            live.calls = 0;
            live.fail_at = failure;
            assert!(direct::change(&mut live, &keys, enable).is_err());
            assert_eq!(live.map, prior);
        }
        live.fail_at = 0;
        assert!(direct::change(&mut live, &keys, enable)?);
        assert!(!direct::change(&mut live, &keys, enable)?);
        assert_eq!(registered(&live, &keys)?, enable);
    }
    Ok(())
}

#[test]
fn direct_rollback_never_removes_or_overwrites_concurrent_edits() -> io::Result<()> {
    let keys = keys(Path::new(APP))?;
    for enable in [true, false] {
        let mut live = Immediate::default();
        if !enable {
            direct::change(&mut live, &keys, true)?;
        }
        let mut foreign = keys[if enable { 2 } else { 3 }].clone();
        foreign.values.push(("Other", "untouched".into()));
        live.calls = 0;
        live.fail_at = if enable { 4 } else { 2 };
        live.edit = Some(foreign.clone());
        assert!(direct::change(&mut live, &keys, enable).is_err());
        assert_eq!(live.map[&foreign.path], foreign);
        let prior = live.map.clone();
        for retry in [true, false] {
            assert!(direct::change(&mut live, &keys, retry).is_err());
            assert_eq!(live.map, prior);
        }
    }
    Ok(())
}

#[test]
fn recovery_requires_a_missing_file_on_a_known_local_path() -> io::Result<()> {
    use std::fs;
    let root = env::temp_dir().join(format!("blink-recovery-{}", std::process::id()));
    fs::create_dir(&root)?;
    let app = root.join("blink-copy.exe");
    let dll = root.join(DLL);
    fs::write(&app, b"application")?;
    fs::write(&dll, b"library")?;
    assert!(!recovery::missing(&app));
    assert!(!recovery::missing(&root.join(r"..\missing\blink-copy.exe")));
    assert!(!recovery::missing(Path::new(
        r"\\server\share\blink-copy.exe"
    )));
    fs::remove_file(&dll)?;
    assert!(recovery::missing(&app));
    fs::create_dir(&dll)?;
    fs::remove_file(&app)?;
    assert!(!recovery::missing(&app));
    fs::remove_dir(&dll)?;
    fs::remove_dir(&root)?;
    assert!(recovery::missing(&app));
    Ok(())
}
