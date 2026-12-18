use super::*;
use std::collections::HashMap;

// No system keys or temporary hives. Only commit publishes the staged map.
pub(crate) type Keys = HashMap<String, Key>;

pub(crate) struct Mock<'a> {
    actual: &'a mut Keys,
    staged: Keys,
    pub(crate) machine: Option<&'a str>,
    pub(crate) fail_at: usize,
}

impl<'a> Mock<'a> {
    pub(crate) fn begin(actual: &'a mut Keys) -> Self {
        Self {
            staged: actual.clone(),
            actual,
            machine: None,
            fail_at: usize::MAX,
        }
    }

    fn step(&mut self) -> io::Result<()> {
        self.fail_at -= 1;
        if self.fail_at == 0 {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
        Ok(())
    }
}

impl Registry for Mock<'_> {
    fn machine_exists(&self, path: &str) -> io::Result<bool> {
        Ok(self.machine == Some(path))
    }

    fn matches(&self, key: &Key) -> io::Result<Option<bool>> {
        Ok(self.staged.get(&key.path).map(|actual| actual == key))
    }

    fn create(&mut self, key: &Key) -> io::Result<()> {
        self.step()?;
        assert!(self.staged.insert(key.path.clone(), key.clone()).is_none());
        Ok(())
    }

    fn remove(&mut self, key: &Key) -> io::Result<()> {
        self.step()?;
        let prefix = format!(r"{}\", key.path);
        assert!(!self.staged.keys().any(|path| path.starts_with(&prefix)));
        assert_eq!(self.staged.remove(&key.path).as_ref(), Some(key));
        Ok(())
    }

    fn commit(mut self) -> io::Result<()> {
        self.step()?;
        *self.actual = self.staged;
        Ok(())
    }
}

const EXE: &str = r"C:\도구 📂\Blink Copy\blink-copy.exe";

#[test]
fn quotes_application_and_single_selection_without_a_command_processor() {
    let entries = entries(Path::new(EXE)).unwrap();
    assert_eq!(entries.len(), 6);
    for ([menu, command], action) in entries.iter().zip([
        "pick-copy",
        "pick-move",
        "pick-copy",
        "pick-move",
        "paste",
        "paste",
    ]) {
        let arg = if menu.path.contains(r"\Background\") {
            r"%V\."
        } else {
            "%1"
        };
        assert!(menu.path.starts_with(r"Software\Classes\"));
        assert!(menu.values.contains(&("MultiSelectModel", "Single".into())));
        assert!(menu.values.contains(&("NeverDefault", String::new())));
        assert_eq!(
            command.values[0].1,
            format!(r#""{EXE}" gui {action} "{arg}""#)
        );
    }
}

#[test]
fn refuses_placeholder_and_quote_in_the_executable_path() {
    for exe in [r"C:\%1\app.exe", "C:\\a\"b.exe", "app.exe"] {
        assert!(entries(Path::new(exe)).is_err());
    }
}

#[test]
fn repeatable_enable_disable_preserves_unrelated_keys() -> io::Result<()> {
    let entries = entries(Path::new(EXE))?;
    let path = r"Software\Classes\Directory\shell\other".to_owned();
    let prior = Keys::from([(
        path.clone(),
        Key {
            path,
            children: 4,
            values: vec![("", "custom".into())],
        },
    )]);
    let mut actual = prior.clone();
    assert!(!apply(Mock::begin(&mut actual), &entries, false)?);
    assert!(apply(Mock::begin(&mut actual), &entries, true)?);
    assert_eq!(actual.len(), prior.len() + 12);
    assert!(!apply(Mock::begin(&mut actual), &entries, true)?);
    assert!(apply(Mock::begin(&mut actual), &entries, false)?);
    assert!(!apply(Mock::begin(&mut actual), &entries, false)?);
    assert_eq!(actual, prior);
    Ok(())
}

#[test]
fn machine_or_other_installation_cannot_be_shadowed_or_removed() -> io::Result<()> {
    let ours = entries(Path::new(EXE))?;
    let mut actual = Keys::new();
    let mut tx = Mock::begin(&mut actual);
    tx.machine = Some(&ours.last().unwrap()[0].path);
    assert!(apply(tx, &ours, true).is_err());
    assert!(actual.is_empty());
    apply(
        Mock::begin(&mut actual),
        &entries(Path::new(r"D:\Other\app.exe"))?,
        true,
    )?;
    let prior = actual.clone();
    for enabled in [true, false] {
        assert!(apply(Mock::begin(&mut actual), &ours, enabled).is_err());
        assert_eq!(actual, prior);
    }
    Ok(())
}

#[test]
fn altered_keys_abort_the_entire_batch_in_both_directions() -> io::Result<()> {
    let entries = entries(Path::new(EXE))?;
    let [menu, command] = entries.last().unwrap();
    for change in 0..5 {
        let mut actual = Keys::new();
        apply(Mock::begin(&mut actual), &entries, true)?;
        match change {
            0 => actual.get_mut(&menu.path).unwrap().values.clear(),
            1 => actual.get_mut(&command.path).unwrap().values[0]
                .1
                .push_str(" --unrecognized"),
            2 => actual.get_mut(&command.path).unwrap().children += 1,
            3 => actual
                .get_mut(&menu.path)
                .unwrap()
                .values
                .push(("Other", String::new())),
            _ => {
                actual.remove(&command.path);
            }
        }
        let prior = actual.clone();
        for enabled in [false, true] {
            assert!(apply(Mock::begin(&mut actual), &entries, enabled).is_err());
            assert_eq!(actual, prior);
        }
    }
    Ok(())
}

#[test]
fn failure_at_each_write_delete_or_commit_leaves_the_previous_state() -> io::Result<()> {
    let entries = entries(Path::new(EXE))?;
    for enabled in [true, false] {
        let mut actual = Keys::new();
        if !enabled {
            apply(Mock::begin(&mut actual), &entries, true)?;
        }
        let prior = actual.clone();
        for fail_at in 1..=2 * entries.len() + 1 {
            let mut tx = Mock::begin(&mut actual);
            tx.fail_at = fail_at;
            assert!(apply(tx, &entries, enabled).is_err());
            assert_eq!(actual, prior);
        }
    }
    Ok(())
}
