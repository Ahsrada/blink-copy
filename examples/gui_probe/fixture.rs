use super::{
    Case,
    common::{self, Manifest, Result, SOURCE},
};
use std::{
    collections::BTreeMap,
    fs::{self, File},
    io::{Read, Write},
    os::windows::fs::{MetadataExt, OpenOptionsExt},
    path::{Path, PathBuf},
    process::Command,
};
use windows_sys::Win32::Storage::FileSystem::{
    FILE_ATTRIBUTE_REPARSE_POINT, FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT,
    FILE_SHARE_READ, FILE_SHARE_WRITE,
};

const SINGLE: &str = "00000.bin";
const OLD: &[u8] = b"Keep this original destination";
const KEEP_OLD: &[u8] = &[0x76; common::SMALL_BYTES as usize];
const SECOND: &str = "second";
const SECOND_BYTES: &[u8] = &[0xd3; common::SMALL_BYTES as usize];
const LIGHT: &[u8] = b"# Blink Copy 1\ntheme = \"light\"\nverify = true\n";

pub(super) fn pin(path: &Path) -> Result<File> {
    let file = File::options()
        .read(true)
        .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT | FILE_FLAG_BACKUP_SEMANTICS)
        .open(path)?;
    let meta = file.metadata()?;
    if !meta.is_dir() || meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
        return Err(format!("일반 시험 폴더가 아닙니다. {}", path.display()).into());
    }
    Ok(file)
}

// The caller created and pinned root, profile and the settings directory.
// Refuse to launch a settings driver on an unconfirmed environment.
pub(super) fn isolate(command: &mut Command, root: &Path, data: &Fixture) -> Result<()> {
    let profile = root.join("profile");
    let dir = profile.join("Blink Copy");
    common::check_dir(&profile)?;
    common::check_dir(&dir)?;
    let canonical = fs::canonicalize(root)?;
    if !root.is_absolute()
        || fs::canonicalize(&dir)? != canonical.join(r"profile\Blink Copy")
        || fs::canonicalize(&data.root)? != canonical.join(data.case.name())
        || (data.case == Case::Settings && fs::read_dir(&dir)?.next().is_some())
    {
        return Err("설정 시험 생략. 비어 있는 전용 시험 경로를 확인할 수 없습니다.".into());
    }
    command
        .env("APPDATA", &profile)
        .env("LOCALAPPDATA", &profile);
    for (key, expected) in [
        ("LOCALAPPDATA", &profile),
        ("APPDATA", &profile),
        ("TEMP", &data.root),
        ("TMP", &data.root),
    ] {
        if !command
            .get_envs()
            .any(|(k, v)| k == key && v == Some(expected.as_os_str()))
        {
            return Err(
                format!("설정 시험 생략. 자식 환경 변수 {key}를 격리하지 못했습니다.").into(),
            );
        }
    }
    Ok(())
}

pub(super) fn check_settings(root: &Path) -> Result<File> {
    let path = root.join(r"profile\Blink Copy\settings.toml");
    let file = File::options()
        .read(true)
        .share_mode(FILE_SHARE_READ)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
        .open(path)?;
    let meta = file.metadata()?;
    if !meta.is_file()
        || meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0
        || meta.len() != LIGHT.len() as u64
    {
        return Err("임시 설정 파일의 형식 또는 크기가 다릅니다.".into());
    }
    let mut contents = Vec::new();
    (&file).read_to_end(&mut contents)?;
    if contents != LIGHT {
        return Err("밝은 테마와 검증 설정이 저장되지 않았습니다.".into());
    }
    Ok(file)
}

pub(super) struct Fixture {
    pub(super) case: Case,
    pub(super) root: PathBuf,
    pub(super) input: PathBuf,
    pub(super) destination: PathBuf,
    pub(super) capture: Option<PathBuf>,
    original: Manifest,
    lock: Option<File>,
    guards: Vec<File>,
}

impl Fixture {
    pub(super) fn new(parent: &Path, case: Case) -> Result<Self> {
        // Both detail paths should exceed the width of their edit controls.
        let root = parent.join(if case == Case::Details {
            "프로젝트별 원본 자료와 최종 산출물 백업 및 정리 작업"
        } else {
            case.name()
        });
        fs::create_dir(&root)?;
        let mut guards = vec![pin(&root)?];
        let source = root.join(SOURCE);
        let (n, file_size) = match case {
            Case::Details => (3, 1024 * 1024 * 1024),
            Case::Complete | Case::Cancel | Case::Queue => {
                (common::SMALL_COUNT, common::SMALL_BYTES)
            }
            Case::Batch => (2, common::SMALL_BYTES),
            _ => (1, common::SMALL_BYTES),
        };
        let original = common::create_source(&source, n, file_size)?;
        guards.push(pin(&source)?);
        let input = if case.large() {
            source
        } else {
            source.join(SINGLE)
        };
        let destination = root.join("destination");
        fs::create_dir(&destination)?;
        guards.push(pin(&destination)?);
        if case == Case::Skip {
            File::create_new(destination.join(SINGLE))?.write_all(OLD)?;
        } else if case == Case::Keep {
            File::create_new(destination.join(SINGLE))?.write_all(KEEP_OLD)?;
        } else if case == Case::Duplicate {
            let second = root.join(SECOND);
            fs::create_dir(&second)?;
            guards.push(pin(&second)?);
            File::create_new(second.join(SINGLE))?.write_all(SECOND_BYTES)?;
        }
        let lock = if case == Case::Error {
            Some(File::options().write(true).share_mode(0).open(&input)?)
        } else if case == Case::Retry {
            Some(File::options().read(true).share_mode(0).open(&input)?)
        } else {
            None
        };
        Ok(Self {
            capture: None,
            case,
            root,
            input,
            destination,
            original,
            lock,
            guards,
        })
    }

    pub(super) fn unlock(&mut self) {
        self.lock.take();
    }

    pub(super) fn is_source_name(&self, name: &str) -> bool {
        self.original.files.contains_key(std::ffi::OsStr::new(name))
    }

    pub(super) fn batch_input(&self) -> Result<String> {
        let source = self.root.join(SOURCE);
        if self.case == Case::Queue {
            // Job 1 writes destination/source/00000.bin. Job 2 would write
            // destination/00000.bin. Neither input is outside this fixture.
            self.check_queue_target()?;
            return source
                .join(SINGLE)
                .into_os_string()
                .into_string()
                .map_err(|_| "대기 작업의 원본 경로 인코딩 오류".into());
        }
        let mut lines = Vec::new();
        for name in self.original.files.keys() {
            lines.push(
                source
                    .join(name)
                    .into_os_string()
                    .into_string()
                    .map_err(|_| "원본 경로 인코딩 오류")?,
            );
        }
        if self.case == Case::Duplicate {
            if fs::read_dir(&self.destination)?.next().is_some() {
                return Err("동명 파일 시험의 초기 대상 폴더가 비어 있지 않습니다.".into());
            }
            lines.push(
                self.root
                    .join(SECOND)
                    .join(SINGLE)
                    .into_os_string()
                    .into_string()
                    .map_err(|_| "두 번째 원본 경로 인코딩 오류")?,
            );
        }
        Ok(lines.join("\r\n"))
    }

    pub(super) fn check_queue_target(&self) -> Result<()> {
        match fs::symlink_metadata(self.destination.join(SINGLE)) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(e) => Err(e.into()),
            Ok(_) => Err("대기 중 취소할 두 번째 작업의 결과물이 존재합니다.".into()),
        }
    }

    pub(super) fn verify_conflict(&self, source: &str, target: &str) -> Result<()> {
        let second = self.root.join(SECOND).join(SINGLE);
        let first = self.destination.join(SINGLE);
        if !source.eq_ignore_ascii_case(second.to_str().ok_or("원본 경로 인코딩 오류")?)
            || !target.eq_ignore_ascii_case(first.to_str().ok_or("대상 경로 인코딩 오류")?)
        {
            return Err("두 번째 원본과 먼저 반영된 파일의 경로가 다릅니다.".into());
        }
        // Exactly one finished file must already be present, with the content
        // of the first input, before the probe answers the conflict.
        common::verify(&self.destination, &self.original)
    }

    pub(super) fn output_dir(&self) -> PathBuf {
        if self.case.large() {
            self.destination.join(SOURCE)
        } else {
            self.destination.clone()
        }
    }

    // Only count completed names, never .part files in flight.
    pub(super) fn completed(&self) -> Result<Manifest> {
        let folder = self.output_dir();
        let _pin = pin(&folder)?;
        let mut files = BTreeMap::new();
        for entry in fs::read_dir(folder)? {
            let name = entry?.file_name();
            if let Some(&hash) = self.original.files.get(&name) {
                files.insert(name, hash);
            }
        }
        Ok(Manifest {
            files,
            file_size: self.original.file_size,
        })
    }

    pub(super) fn verify(&self) -> Result<Manifest> {
        common::verify(&self.root.join(SOURCE), &self.original)?;
        if self.case == Case::Queue {
            self.check_queue_target()?;
        }
        let output = match self.case {
            Case::Duplicate => {
                let second = blake3::hash(SECOND_BYTES);
                common::verify(
                    &self.root.join(SECOND),
                    &Manifest {
                        files: BTreeMap::from([(SINGLE.into(), second)]),
                        file_size: common::SMALL_BYTES,
                    },
                )?;
                let mut files = self.original.files.clone();
                files.insert("00000 (2).bin".into(), second);
                Manifest {
                    files,
                    file_size: common::SMALL_BYTES,
                }
            }
            Case::Skip => Manifest {
                files: BTreeMap::from([(SINGLE.into(), blake3::hash(OLD))]),
                file_size: OLD.len() as u64,
            },
            Case::Keep => Manifest {
                files: BTreeMap::from([
                    (SINGLE.into(), blake3::hash(KEEP_OLD)),
                    (
                        "00000 (2).bin".into(),
                        self.original.files[std::ffi::OsStr::new(SINGLE)],
                    ),
                ]),
                file_size: common::SMALL_BYTES,
            },
            Case::Home | Case::Error | Case::Settings => {
                if fs::read_dir(&self.destination)?.next().is_some() {
                    return Err("실패한 작업에서 예상하지 않은 대상 파일 발견".into());
                }
                return Ok(Manifest {
                    files: BTreeMap::new(),
                    file_size: 0,
                });
            }
            Case::Cancel => {
                let output = self.completed()?;
                if output.files.is_empty() || output.files.len() >= self.original.files.len() {
                    return Err("부분 복사 상태에서 취소되지 않았습니다.".into());
                }
                output
            }
            Case::Complete
            | Case::Details
            | Case::Quiet
            | Case::Batch
            | Case::Retry
            | Case::Queue => Manifest {
                files: self.original.files.clone(),
                file_size: self.original.file_size,
            },
        };
        if self.case.large() {
            common::verify_output(&self.destination, &output)?;
        } else {
            common::verify(&self.destination, &output)?;
        }
        Ok(output)
    }

    // No recursive removal. Unexpected files or folders stop cleanup.
    pub(super) fn cleanup(self, output: Manifest) -> Result<()> {
        let dest = self.output_dir();
        let out_pin = pin(&dest)?;
        for name in output.files.keys() {
            fs::remove_file(dest.join(name))?;
        }
        drop(out_pin);
        if self.case.large() {
            fs::remove_dir(dest)?;
        }
        let src = self.root.join(SOURCE);
        for name in self.original.files.keys() {
            fs::remove_file(src.join(name))?;
        }
        if self.case == Case::Duplicate {
            fs::remove_file(self.root.join(SECOND).join(SINGLE))?;
        }
        drop(self.guards);
        if self.case == Case::Duplicate {
            fs::remove_dir(self.root.join(SECOND))?;
        }
        fs::remove_dir(self.destination)?;
        fs::remove_dir(src)?;
        let settings = self.root.join("Blink Copy");
        if settings.try_exists()? {
            fs::remove_file(settings.join("progress-position.txt"))?;
            fs::remove_dir(settings)?;
        }
        fs::remove_dir(self.root)?;
        Ok(())
    }
}
