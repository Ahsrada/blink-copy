//! Optional per-user verbs for Explorer's classic context menu.
pub(crate) mod registry;
#[cfg(test)]
pub(crate) mod tests;

use std::{env, io, path::Path};

pub(crate) fn enable() -> io::Result<()> {
    configure(true)
}

pub(crate) fn disable() -> io::Result<()> {
    configure(false)
}

fn configure(enabled: bool) -> io::Result<()> {
    let exe = env::current_exe()?;
    let entries = entries(&exe)?;
    if apply(registry::Transaction::begin()?, &entries, enabled)? {
        registry::notify();
    }
    Ok(())
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct Key {
    pub(crate) path: String,
    pub(crate) children: u32,
    pub(crate) values: Vec<(&'static str, String)>,
}

fn entries(exe: &Path) -> io::Result<Vec<[Key; 2]>> {
    // A percent in the application path could be parsed as another Shell
    // substitution. Never assemble a command from a lossy path conversion.
    let exe = exe
        .to_str()
        .filter(|s| exe.is_absolute() && !s.contains(['%', '"', '\0']))
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "탐색기 메뉴에 사용할 수 없는 실행 파일 경로입니다. 경로에 % 문자가 있는지 확인하세요."))?;
    let mut entries = Vec::new();
    let mut add = |class: &str, verb: &str, title: &str, action: &str, argument: &str| {
        let path = format!(r"Software\Classes\{class}\shell\Ahsrada.BlinkCopy.{verb}");
        let command = Key {
            path: format!(r"{path}\command"),
            children: 0,
            values: vec![("", format!(r#""{exe}" gui {action} "{argument}""#))],
        };
        let menu = Key {
            path,
            children: 1,
            values: vec![
                ("", format!("Blink Copy로 {title}")),
                ("BlinkCopy.Owner", exe.into()),
                ("MultiSelectModel", "Single".into()),
                ("NeverDefault", String::new()),
            ],
        };
        entries.push([menu, command]);
    };
    for class in ["*", "Directory"] {
        add(class, "Copy", "복사…", "pick-copy", "%1");
        add(class, "Move", "이동…", "pick-move", "%1");
    }
    add("Directory", "Paste", "여기에 붙여넣기", "paste", "%1");
    // At a drive root %V can end in a backslash. A final dot prevents that
    // backslash from escaping the closing quote in the Windows argv parser.
    add(
        r"Directory\Background",
        "Paste",
        "여기에 붙여넣기",
        "paste",
        r"%V\.",
    );
    Ok(entries)
}

pub(crate) trait Registry {
    fn machine_exists(&self, path: &str) -> io::Result<bool>;
    fn matches(&self, key: &Key) -> io::Result<Option<bool>>;
    fn create(&mut self, key: &Key) -> io::Result<()>;
    fn remove(&mut self, key: &Key) -> io::Result<()>;
    fn commit(self) -> io::Result<()>;
}

fn conflict(path: &str) -> io::Error {
    io::Error::new(
        io::ErrorKind::AlreadyExists,
        format!("기존 메뉴 또는 다른 설치의 설정을 보호하기 위해 변경을 중단했습니다. {path}"),
    )
}

// Only a complete, byte-for-byte match is owned by this executable. Do not
// repair partial keys. Dropping the transaction aborts every pending change.
fn apply(mut tx: impl Registry, entries: &[[Key; 2]], enabled: bool) -> io::Result<bool> {
    let mut changed = false;
    for [menu, command] in entries {
        if enabled && tx.machine_exists(&menu.path)? {
            return Err(conflict(&menu.path));
        }
        match tx.matches(menu)? {
            None if enabled => {
                tx.create(menu)?;
                tx.create(command)?;
                changed = true;
            }
            None => {}
            Some(true) if tx.matches(command)? == Some(true) => {
                if !enabled {
                    tx.remove(command)?;
                    tx.remove(menu)?;
                    changed = true;
                }
            }
            Some(_) => return Err(conflict(&menu.path)),
        }
    }
    if changed {
        tx.commit()?;
    }
    Ok(changed)
}
