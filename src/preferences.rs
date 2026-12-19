//! Only an explicit Save action writes user preferences. We accept the small
//! TOML subset emitted here and never replace a foreign or newer format.
use crate::{copy, transfer::fsops, win32};
use std::{
    env,
    fs::{self, File},
    hash::{BuildHasher, RandomState},
    io::{self, Error, ErrorKind, Read, Write},
    os::windows::fs::OpenOptionsExt,
    path::{Path, PathBuf},
};
use windows_sys::Win32::{
    Foundation::{GENERIC_READ, GENERIC_WRITE},
    Storage::FileSystem::{DELETE, FILE_SHARE_DELETE, FILE_SHARE_READ},
};

#[derive(Default, Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Settings {
    pub theme: usize,
    pub verify: bool,
}

const THEMES: [&str; 3] = ["system", "light", "dark"];

fn invalid() -> Error {
    Error::new(
        ErrorKind::InvalidData,
        "Blink Copy 설정 형식을 확인할 수 없습니다. 기존 settings.toml을 보존합니다.",
    )
}

impl Settings {
    fn encode(self) -> io::Result<String> {
        let theme = THEMES.get(self.theme).ok_or_else(invalid)?;
        Ok(format!(
            "# Blink Copy 1\ntheme = \"{theme}\"\nverify = {}\n",
            self.verify
        ))
    }
    fn decode(text: &str) -> io::Result<Self> {
        let text = text.replace("\r\n", "\n");
        for theme in 0..THEMES.len() {
            for verify in [false, true] {
                let s = Self { theme, verify };
                if text == s.encode()? {
                    return Ok(s);
                }
            }
        }
        Err(invalid())
    }
}

fn config_dir() -> io::Result<PathBuf> {
    let local = env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .ok_or_else(|| Error::other("사용자 설정 폴더를 찾을 수 없습니다."))?;
    Ok(local.join("Blink Copy"))
}

const SETTINGS: &str = "settings.toml";
const POSITION: &str = "progress-position.txt";

fn read(path: &Path) -> io::Result<Option<(String, File)>> {
    let (file, meta) = match copy::pin(path, FILE_SHARE_READ | FILE_SHARE_DELETE) {
        Ok(pair) => pair,
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e),
    };
    if !meta.is_file() || meta.len() > 512 {
        return Err(invalid());
    }
    let mut text = String::new();
    (&file).take(513).read_to_string(&mut text)?;
    Ok(Some((text, file)))
}

fn load_text(dir: &Path, name: &str) -> io::Result<Option<String>> {
    if !dir.try_exists()? {
        return Ok(None);
    }
    let dir = copy::checked_root(dir)?;
    let _guard = copy::pin_destination(&dir)?;
    Ok(read(&dir.join(name))?.map(|(text, _)| text))
}

fn load_in(dir: &Path) -> io::Result<Settings> {
    load_text(dir, SETTINGS)?
        .as_deref()
        .map(Settings::decode)
        .transpose()
        .map(Option::unwrap_or_default)
}

fn coordinates(text: &str) -> Option<(i32, i32)> {
    let (x, y) = text
        .strip_prefix("Blink Copy 1\n")?
        .trim_end()
        .split_once(' ')?;
    Some((x.parse().ok()?, y.parse().ok()?))
}

pub(crate) fn progress_position() -> Option<(i32, i32)> {
    coordinates(&load_text(&config_dir().ok()?, POSITION).ok()??)
}

pub(crate) fn save_progress_position(x: i32, y: i32) -> io::Result<()> {
    let data = format!("Blink Copy 1\n{x} {y}\n");
    save_text(&config_dir()?, POSITION, &data, |old| {
        coordinates(old).map(drop).ok_or_else(invalid)
    })
}

pub(crate) fn load() -> io::Result<Settings> {
    load_in(&config_dir()?)
}
pub(crate) fn save(settings: Settings) -> io::Result<()> {
    save_in(&config_dir()?, settings)
}

fn save_in(dir: &Path, preferences: Settings) -> io::Result<()> {
    save_text(dir, SETTINGS, &preferences.encode()?, |old| {
        Settings::decode(old).map(drop)
    })
}

fn save_text(
    dir: &Path,
    name: &str,
    data: &str,
    validate: impl FnOnce(&str) -> io::Result<()>,
) -> io::Result<()> {
    let base = copy::checked_root(dir.parent().ok_or_else(invalid)?)?;
    let _parent = copy::pin_destination(&base)?;
    let dir = base.join(dir.file_name().ok_or_else(invalid)?);
    match fs::create_dir(&dir) {
        Ok(()) => {}
        Err(e) if e.kind() == ErrorKind::AlreadyExists => {}
        Err(e) => return Err(e),
    }
    let _guard = copy::pin_destination(&dir)?;
    let target = dir.join(name);
    let old = read(&target)?;
    if let Some((text, _)) = &old {
        if text == data {
            return Ok(());
        }
        validate(text)?;
    }
    let id = old.as_ref().map(|(_, f)| win32::handle_id(f)).transpose()?;
    let nonce = RandomState::new().hash_one(&dir);
    let temp = dir.join(format!(".blink-{nonce:016x}.part"));
    let mut file = File::options()
        .access_mode(GENERIC_READ | GENERIC_WRITE | DELETE)
        .share_mode(FILE_SHARE_READ)
        .write(true)
        .create_new(true)
        .open(&temp)?;
    let result = file
        .write_all(data.as_bytes())
        .and_then(|()| file.sync_all())
        .and_then(|()| fsops::publish(&file, &target, id.as_ref()));
    if let Err(e) = &result
        && !fsops::preserve_on_error(e)
        && let Err(cleanup) = win32::discard(&file)
    {
        return Err(Error::other(format!(
            "{e} · 설정 임시 파일 정리 실패 {} {cleanup}",
            temp.display()
        )));
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn settings_only_written_on_save_and_never_replace_unknown_contents() {
        let dir = env::temp_dir().join(format!(
            "blink-settings-{:016x}",
            RandomState::new().hash_one(std::process::id())
        ));
        assert_eq!(load_in(&dir).unwrap(), Settings::default());
        assert!(!dir.exists());
        for theme in [2, 1, 0] {
            let option = Settings {
                theme,
                verify: theme != 1,
            };
            save_in(&dir, option).unwrap();
            assert_eq!(load_in(&dir).unwrap(), option);
            assert_eq!(fs::read_dir(&dir).unwrap().count(), 1);
        }
        let file = dir.join("settings.toml");
        fs::write(&file, "# belongs to someone else\n").unwrap();
        assert!(load_in(&dir).is_err());
        assert!(save_in(&dir, Settings::default()).is_err());
        assert_eq!(
            fs::read_to_string(&file).unwrap(),
            "# belongs to someone else\n"
        );
        fs::remove_file(&file).unwrap();
        fs::remove_dir(dir).unwrap();
    }
}
