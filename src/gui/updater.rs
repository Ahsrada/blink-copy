use crate::update::{self, Prepared};
use std::{
    io,
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU8, Ordering::Relaxed},
    },
    thread::{Builder, JoinHandle},
};

pub(super) enum Updater {
    Idle(&'static str),
    Checking(JoinHandle<io::Result<Option<String>>>),
    Available(String),
    Preparing {
        cancel: Arc<AtomicBool>,
        percent: Arc<AtomicU8>,
        task: JoinHandle<io::Result<Prepared>>,
    },
}

impl Default for Updater {
    fn default() -> Self {
        Self::Idle("")
    }
}

fn require_idle(busy: bool) -> io::Result<()> {
    if busy {
        return Err(io::Error::other(
            "진행 중이거나 대기 중인 작업이 있습니다. 모든 작업이 끝난 후 다시 시도하세요.",
        ));
    }
    Ok(())
}

fn finish<T>(task: JoinHandle<io::Result<T>>) -> io::Result<T> {
    task.join()
        .map_err(|_| io::Error::other("업데이트 작업이 중단되었습니다."))?
}

impl Updater {
    pub(super) fn display(&self) -> (String, &'static str, bool) {
        let current = concat!("현재 버전 ", env!("CARGO_PKG_VERSION"));
        match self {
            Self::Idle("") => (current.to_owned(), "버전 확인", true),
            Self::Idle(status) => (format!("{current}  ·  {status}"), "버전 확인", true),
            Self::Checking(_) => (format!("{current}  ·  확인 중"), "버전 확인", false),
            Self::Available(version) => (
                format!("{current}  →  {version}  ·  설치 후 다시 시작"),
                "업데이트",
                true,
            ),
            Self::Preparing {
                cancel, percent, ..
            } => {
                if cancel.load(Relaxed) {
                    return (format!("{current}  ·  취소 중"), "취소", false);
                }
                let percent = percent.load(Relaxed);
                let text = match percent {
                    0 => format!("{current}  ·  다운로드 준비 중"),
                    100 => format!("{current}  ·  설치 준비 중"),
                    _ => format!("{current}  ·  다운로드 중 {percent}%"),
                };
                (text, "취소", true)
            }
        }
    }

    pub(super) fn click(&mut self, busy: bool) -> io::Result<()> {
        match self {
            Self::Idle(_) => {
                require_idle(busy)?;
                *self = Self::Checking(Builder::new().spawn(update::latest)?);
            }
            Self::Checking(_) => {}
            Self::Available(version) => {
                require_idle(busy)?;
                let version = version.clone();
                let cancel = Arc::new(AtomicBool::new(false));
                let percent = Arc::new(AtomicU8::new(0));
                let task = {
                    let cancel = cancel.clone();
                    let percent = percent.clone();
                    Builder::new().spawn(move || {
                        update::prepare(&version, &cancel, &|n| percent.store(n, Relaxed))
                    })?
                };
                *self = Self::Preparing {
                    cancel,
                    percent,
                    task,
                };
            }
            Self::Preparing { .. } => self.leave(),
        }
        Ok(())
    }

    pub(super) fn leave(&mut self) {
        if let Self::Preparing { cancel, .. } = self {
            cancel.store(true, Relaxed);
        } else {
            *self = Self::default();
        }
    }

    pub(super) fn working(&self) -> bool {
        matches!(self, Self::Checking(_) | Self::Preparing { .. })
    }

    pub(super) fn poll(&mut self, busy: bool) -> io::Result<bool> {
        let done = match self {
            Self::Checking(task) => task.is_finished(),
            Self::Preparing { task, .. } => task.is_finished(),
            _ => false,
        };
        if !done {
            return Ok(false);
        }
        match std::mem::take(self) {
            Self::Checking(task) => {
                *self = Self::Idle("버전 확인 실패");
                *self = match finish(task)? {
                    Some(version) => Self::Available(version),
                    None => Self::Idle("최신 버전입니다"),
                };
            }
            Self::Preparing { task, cancel, .. } => {
                let result = finish(task);
                if cancel.load(Relaxed) {
                    *self = Self::Idle("업데이트 취소됨");
                } else {
                    *self = Self::Idle("업데이트 실패");
                    require_idle(busy)?;
                    result?.launch()?;
                    return Ok(true);
                }
            }
            _ => unreachable!(),
        }
        Ok(false)
    }
}
