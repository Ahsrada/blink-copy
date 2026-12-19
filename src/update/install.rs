use super::{
    CURRENT, EXE, HELPER, PROBE, RESTART, WORK,
    archive::FILES,
    sha256,
    state::{Digest, Phase, State},
};
use crate::{
    copy, default_copy,
    shell::registration::DLL,
    storage,
    transfer::fsops::{check_replacement, delete_verified},
    win32,
};
use std::{
    fs::{self, File, OpenOptions},
    io::{self, Read, Write},
    os::windows::{
        ffi::OsStrExt,
        fs::OpenOptionsExt,
        io::{FromRawHandle, OwnedHandle},
    },
    path::{Path, PathBuf},
    process::{self, Command},
    ptr::null,
    sync::Mutex,
};
use windows_sys::Win32::{
    Foundation::{ERROR_ALREADY_EXISTS, GENERIC_READ, GENERIC_WRITE, GetLastError},
    Storage::FileSystem::{
        DELETE, FILE_FLAG_OPEN_REPARSE_POINT, FILE_SHARE_READ, MOVEFILE_WRITE_THROUGH, MoveFileExW,
        ReplaceFileW,
    },
    System::Threading::{CreateEventW, CreateMutexW},
};

const LIMIT: u64 = 32 * 1024 * 1024;

pub(super) fn invalid() -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidData,
        "업데이트 기록 또는 파일이 일치하지 않습니다.",
    )
}

pub(super) fn busy() -> io::Error {
    io::Error::other("다른 Blink Copy 작업이 끝나면 다시 시도하세요.")
}

pub(super) fn active(exe: &Path) -> io::Result<bool> {
    static ACTIVE: Mutex<Option<OwnedHandle>> = Mutex::new(None);
    let id = win32::file_id(exe.parent().ok_or_else(invalid)?)?;
    let name: Vec<_> = format!(r"Global\BlinkCopy.Active.{id:?}")
        .encode_utf16()
        .chain([0])
        .collect();
    let mut slot = ACTIVE.lock().unwrap();
    slot.take();
    let handle = unsafe { CreateEventW(null(), 1, 0, name.as_ptr()) };
    if handle.is_null() {
        return Err(io::Error::last_os_error());
    }
    let exists = unsafe { GetLastError() } == ERROR_ALREADY_EXISTS;
    *slot = Some(unsafe { OwnedHandle::from_raw_handle(handle) });
    Ok(exists)
}

fn gate(root: &Path) -> io::Result<OwnedHandle> {
    let name: Vec<_> = format!(r"Global\BlinkCopy.Update.{:?}", win32::file_id(root)?)
        .encode_utf16()
        .chain([0])
        .collect();
    let handle = unsafe { CreateMutexW(null(), 0, name.as_ptr()) };
    if handle.is_null() {
        return Err(io::Error::last_os_error());
    }
    let exists = unsafe { GetLastError() } == ERROR_ALREADY_EXISTS;
    let guard = unsafe { OwnedHandle::from_raw_handle(handle) };
    if exists { Err(busy()) } else { Ok(guard) }
}

pub(super) fn read(path: &Path, max: u64) -> io::Result<Vec<u8>> {
    let (file, _) = copy::pin(path, FILE_SHARE_READ)?;
    contents(&file, max)
}

fn contents(file: &File, max: u64) -> io::Result<Vec<u8>> {
    let meta = file.metadata()?;
    if !meta.is_file() || meta.len() > max {
        return Err(invalid());
    }
    let mut data = Vec::with_capacity(meta.len() as usize);
    file.take(max + 1).read_to_end(&mut data)?;
    if data.len() as u64 != meta.len() {
        return Err(invalid());
    }
    Ok(data)
}

pub(super) fn write(path: &Path, data: &[u8]) -> io::Result<()> {
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .share_mode(0)
        .open(path)?;
    if let Err(e) = file.write_all(data).and_then(|_| file.sync_all()) {
        drop(file);
        let _ = fs::remove_file(path);
        return Err(e);
    }
    Ok(())
}

fn digest(path: &Path) -> io::Result<Option<Digest>> {
    match read(path, LIMIT) {
        Ok(data) => sha256(&data).map(Some),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
    }
}

fn expect(path: &Path, want: Option<Digest>) -> io::Result<()> {
    if digest(path)? != want {
        return Err(io::Error::other(format!(
            "파일이 변경되었습니다. {}",
            path.display()
        )));
    }
    Ok(())
}

fn writable(path: &Path) -> io::Result<File> {
    let file = OpenOptions::new()
        .access_mode(GENERIC_READ | GENERIC_WRITE | DELETE)
        .share_mode(0)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
        .open(path)
        .map_err(|e| {
            io::Error::other(format!(
                "{} 파일을 교체할 수 없습니다. 사용 중인 창을 닫고 계속 잠겨 있으면 로그아웃 후 다시 시도하세요.\n{e}",
                path.display()
            ))
        })?;
    copy::supported(path, &file.metadata()?)?;
    check_replacement(&file)?;
    Ok(file)
}

fn remove(path: &Path, expected: Option<Digest>) -> io::Result<()> {
    if path.try_exists()? {
        let file = writable(path)?;
        if Some(sha256(&contents(&file, LIMIT)?)?) != expected {
            return Err(invalid());
        }
        delete_verified(&file)?;
    }
    Ok(())
}

fn replace(target: &Path, source: &Path, backup: Option<&Path>) -> io::Result<()> {
    let wide = |p: &Path| p.as_os_str().encode_wide().chain([0]).collect::<Vec<u16>>();
    let (dest, src) = (wide(target), wide(source));
    let result = if let Some(backup) = backup {
        expect(backup, None)?;
        unsafe {
            ReplaceFileW(
                dest.as_ptr(),
                src.as_ptr(),
                wide(backup).as_ptr(),
                0,
                null(),
                null(),
            )
        }
    } else {
        unsafe { MoveFileExW(src.as_ptr(), dest.as_ptr(), MOVEFILE_WRITE_THROUGH) }
    };
    if result == 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(())
    }
}

pub(super) struct Installation {
    root: PathBuf,
    work: PathBuf,
    state: State,
    _gate: Option<OwnedHandle>,
    _root: File,
    _licenses: Option<File>,
    directory: Option<File>,
}

impl Installation {
    pub(super) fn begin(exe: &Path, to: &str, files: &[(&str, Vec<u8>)]) -> io::Result<Self> {
        let root = exe.parent().ok_or_else(invalid)?;
        let guard = gate(root)?;
        let work = root.join(WORK);
        let _root = copy::pin_destination(root)?;
        let licenses = root.join("licenses");
        let _licenses = licenses
            .try_exists()?
            .then(|| copy::pin_destination(&licenses))
            .transpose()?;
        let enabled = default_copy::enabled_at(exe)?;
        let mut entries = Vec::new();
        for (name, data) in files {
            let target = root.join(name);
            let old = digest(&target)?;
            let new = sha256(data)?;
            if old.is_some() && old != Some(new) && *name != EXE {
                writable(&target)?;
            }
            entries.push((old, new));
        }
        if !matches!(entries.last(), Some((Some(old), new)) if old != new) {
            return Err(invalid());
        }
        let state = State {
            from: CURRENT.into(),
            to: to.into(),
            enabled,
            licenses: _licenses.is_some(),
            entries,
            phase: Phase::Ready,
        };
        match fs::create_dir(&work) {
            Ok(()) => (),
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {
                copy::checked_root(&work)?;
                if fs::read_dir(&work)?.next().is_some() {
                    return Err(io::Error::other(format!(
                        "이전 업데이트 파일을 확인하세요. {}",
                        work.display()
                    )));
                }
            }
            Err(e) => return Err(e),
        }
        let directory = Some(copy::pin_destination(&work)?);
        if let Err(e) = state.save(&work) {
            drop(directory);
            let _ = fs::remove_dir(&work);
            return Err(e);
        }
        Ok(Self {
            root: root.into(),
            work,
            state,
            _gate: Some(guard),
            _root,
            _licenses,
            directory,
        })
    }

    pub(super) fn resume(exe: &Path) -> io::Result<Option<Self>> {
        let work = exe.with_file_name(WORK);
        if !work.try_exists()? {
            return Ok(None);
        }
        let guard = gate(exe.parent().ok_or_else(invalid)?)?;
        copy::checked_root(&work)?;
        let mut items = fs::read_dir(&work)?;
        let Some(first) = items.next().transpose()? else {
            return Ok(None);
        };
        let only_ready = first.file_name() == Phase::Ready.name() && items.next().is_none();
        match Self::load(exe, Some(guard)) {
            Ok(folder) => Ok(Some(folder)),
            Err(_) if only_ready => Ok(None),
            Err(e) => Err(e),
        }
    }

    pub(super) fn open(exe: &Path) -> io::Result<Self> {
        Self::load(exe, Some(gate(exe.parent().ok_or_else(invalid)?)?))
    }

    pub(super) fn for_probe(exe: &Path) -> io::Result<Self> {
        Self::load(exe, None)
    }

    fn load(exe: &Path, _gate: Option<OwnedHandle>) -> io::Result<Self> {
        let root = exe.parent().ok_or_else(invalid)?;
        let work = root.join(WORK);
        if !storage::local_drive(exe) {
            return Err(invalid());
        }
        copy::checked_root(&work)?;
        let _root = copy::pin_destination(root)?;
        let directory = Some(copy::pin_destination(&work)?);
        let licenses = root.join("licenses");
        let _licenses = licenses
            .try_exists()?
            .then(|| copy::pin_destination(&licenses))
            .transpose()?;
        let state = State::load(&work).map_err(|e| {
            io::Error::other(format!(
                "업데이트 기록을 확인할 수 없습니다. {}\n{e}",
                work.display()
            ))
        })?;
        Ok(Self {
            root: root.into(),
            work,
            state,
            _gate,
            _root,
            _licenses,
            directory,
        })
    }

    fn old_exe(&self) -> Option<Digest> {
        self.state.entries.last().unwrap().0
    }

    pub(super) fn prepare(
        &self,
        files: &[(&str, Vec<u8>)],
        check: impl Fn() -> io::Result<()>,
    ) -> io::Result<()> {
        for ((name, data), &(old, new)) in files.iter().zip(&self.state.entries) {
            check()?;
            if old != Some(new) {
                write(&self.new_path(name), data)?;
            }
        }
        let old = read(&self.root.join(EXE), LIMIT)?;
        if Some(sha256(&old)?) != self.old_exe() {
            return Err(invalid());
        }
        write(&self.work.join(HELPER), &old)?;
        check()
    }

    fn new_path(&self, name: &str) -> PathBuf {
        self.work
            .join(format!("{}.new", name.rsplit('/').next().unwrap()))
    }
    fn backup(&self, name: &str) -> PathBuf {
        self.work
            .join(format!("{}.bak", name.rsplit('/').next().unwrap()))
    }

    pub(super) fn preparing(&self) -> bool {
        self.state.phase == Phase::Ready
    }
    pub(super) fn safe_to_run(&self) -> io::Result<()> {
        self.check_files(false)?;
        if self.work.join(HELPER).try_exists()? {
            writable(&self.work.join(HELPER))?;
        }
        Ok(())
    }

    pub(super) fn pending(&self) -> bool {
        self.state.phase == Phase::Applying
    }
    pub(super) fn needs_helper(&self) -> io::Result<bool> {
        Ok(digest(&self.root.join(EXE))? != self.old_exe())
    }

    pub(super) fn require_helper(&self, path: &Path) -> io::Result<()> {
        if self.state.from != CURRENT {
            return Err(invalid());
        }
        expect(path, self.old_exe())
    }

    pub(super) fn spawn_helper(&self, action: &str) -> io::Result<()> {
        if active(&self.root.join(EXE))? {
            return Err(busy());
        }
        let path = self.work.join(HELPER);
        let _pin = copy::pin(&path, FILE_SHARE_READ)?;
        expect(&path, self.old_exe())?;
        Command::new(path)
            .arg(action)
            .arg(process::id().to_string())
            .spawn()?;
        Ok(())
    }

    fn preflight(&self) -> io::Result<()> {
        if active(&self.root.join(EXE))? {
            return Err(busy());
        }
        if self.state.phase != Phase::Ready
            || self.state.enabled != default_copy::enabled_at(&self.root.join(EXE))?
            || self.state.licenses != self._licenses.is_some()
        {
            return Err(invalid());
        }
        for (name, &(old, new)) in FILES.iter().zip(&self.state.entries) {
            let dest = self.root.join(name);
            expect(&dest, old)?;
            if old != Some(new) {
                if old.is_some() {
                    writable(&dest)?;
                }
                expect(&self.new_path(name), Some(new))?;
                expect(&self.backup(name), None)?;
            }
        }
        Ok(())
    }

    fn install(&mut self) -> io::Result<()> {
        let exe = self.root.join(EXE);
        if self.state.enabled {
            default_copy::update_registration(&exe, false)?;
        }
        if !self.state.licenses {
            let folder = self.root.join("licenses");
            fs::create_dir(&folder)?;
            self._licenses = Some(copy::pin_destination(&folder)?);
        }
        for (name, &(old, new)) in FILES.iter().zip(&self.state.entries) {
            if old == Some(new) {
                continue;
            }
            let target = self.root.join(name);
            let stage = self.new_path(name);
            let bak = self.backup(name);
            expect(&target, old)?;
            if old.is_some() {
                writable(&target)?;
            }
            expect(&stage, Some(new))?;
            replace(&target, &stage, old.map(|_| bak.as_path()))?;
            expect(&target, Some(new))?;
            expect(&bak, old)?;
        }
        let _pin = copy::pin(&exe, FILE_SHARE_READ)?;
        let _dll = copy::pin(&self.root.join(DLL), FILE_SHARE_READ)?;
        self.check_files(true)?;
        let mut probe = Command::new(&exe).arg(PROBE).arg(&self.state.to).spawn()?;
        let start = std::time::Instant::now();
        let result = loop {
            if let Some(status) = probe.try_wait()? {
                break status;
            }
            if start.elapsed().as_secs() >= 15 {
                probe.kill()?;
                probe.wait()?;
                return Err(io::Error::other(
                    "새 버전의 시작 확인 시간이 초과되었습니다.",
                ));
            }
            std::thread::sleep(std::time::Duration::from_millis(30));
        };
        if !result.success() {
            return Err(io::Error::other("새 버전을 실행할 수 없습니다."));
        }
        if self.state.enabled {
            default_copy::update_registration(&exe, true)?;
        }
        let mut app = self.restart()?;
        if let Err(error) = self.state.mark(&self.work, Phase::Installed) {
            app.kill()?;
            app.wait()?;
            return Err(error);
        }
        Ok(())
    }

    pub(super) fn restart(&self) -> io::Result<process::Child> {
        let exe = self.root.join(EXE);
        let _pin = copy::pin(&exe, FILE_SHARE_READ)?;
        self.check_files(self.state.phase != Phase::Restored)?;
        Command::new(exe)
            .arg(RESTART)
            .arg(process::id().to_string())
            .spawn()
    }

    pub(super) fn probe(&self) -> io::Result<()> {
        if !self.pending() || self.state.to != CURRENT {
            return Err(invalid());
        }
        self.check_files(true)?;
        crate::gui::update_probe()
    }

    fn check_files(&self, installed: bool) -> io::Result<()> {
        for (name, &(old, new)) in FILES.iter().zip(&self.state.entries) {
            expect(
                &self.root.join(name),
                if installed { Some(new) } else { old },
            )?;
        }
        Ok(())
    }

    pub(super) fn apply(&mut self) -> io::Result<()> {
        self.preflight()?;
        self.state.mark(&self.work, Phase::Applying)?;
        if let Err(error) = self.install() {
            self.recover().map_err(|e| {
                io::Error::other(format!("{error}\n복원 중 오류가 발생했습니다. {e}"))
            })?;
            return Err(error);
        }
        Ok(())
    }

    pub(super) fn recover(&mut self) -> io::Result<()> {
        if !self.pending() {
            return Err(invalid());
        }
        let mut changes = Vec::new();
        for (name, &(old, new)) in FILES.iter().zip(&self.state.entries).rev() {
            let target = self.root.join(name);
            let actual = digest(&target)?;
            if actual == old {
                continue;
            }
            if old == Some(new) || (actual.is_some() && actual != Some(new)) {
                return Err(invalid());
            }
            let bak = self.backup(name);
            expect(&bak, old)?;
            if old.is_some() {
                writable(&bak)?;
            }
            if actual.is_some() {
                writable(&target)?;
                if old.is_some() {
                    expect(&self.new_path(name), None)?;
                }
            }
            changes.push((name, target, bak, actual, old));
        }
        if self.state.enabled && !changes.is_empty() {
            default_copy::update_registration(&self.root.join(EXE), false)?;
        }
        for (name, target, bak, actual, old) in changes {
            expect(&target, actual)?;
            expect(&bak, old)?;
            if old.is_some() {
                let stage = self.new_path(name);
                replace(&target, &bak, actual.map(|_| stage.as_path()))?;
            } else {
                remove(&target, actual)?;
            }
            expect(&target, old)?;
        }
        self.check_files(false)?;
        if self.state.enabled {
            default_copy::update_registration(&self.root.join(EXE), true)?;
        }
        self.state.mark(&self.work, Phase::Restored)
    }

    pub(super) fn cleanup(&mut self) -> io::Result<()> {
        if self.pending() {
            return Err(invalid());
        }
        if self.preparing() {
            for name in FILES {
                expect(&self.backup(name), None)?;
            }
        } else {
            self.check_files(self.state.phase == Phase::Installed)?;
        }
        remove(&self.work.join(HELPER), self.old_exe())?;
        for (name, &(old, new)) in FILES.iter().zip(&self.state.entries) {
            remove(&self.new_path(name), Some(new))?;
            if !self.preparing() {
                remove(&self.backup(name), old)?;
            }
        }
        if self.state.phase == Phase::Restored && !self.state.licenses {
            self._licenses.take();
            let _ = fs::remove_dir(self.root.join("licenses"));
        }
        let record = self.work.join(self.state.phase.name());
        for child in fs::read_dir(&self.work)? {
            if child?.path() != record {
                return Err(invalid());
            }
        }
        let record_file = writable(&record)?;
        delete_verified(&record_file)?;
        drop(record_file);
        self.directory.take();
        fs::remove_dir(&self.work)
    }

    pub(super) fn report(&self, e: io::Error) -> io::Error {
        if self.pending() {
            io::Error::other(format!(
                "{e}\n복구 파일을 보존했습니다. 다음 실행에서 다시 복구합니다.\n{}",
                self.work.display()
            ))
        } else {
            io::Error::other(format!(
                "{e}\n다시 실행하면 임시 파일 정리를 시도합니다.\n{}",
                self.work.display()
            ))
        }
    }
}
