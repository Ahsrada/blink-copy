mod clipboard;
mod copy;
mod jobs;
mod storage;
mod transfer;
mod verify;
mod win32;

use std::{
    env,
    io::{self, IsTerminal, Write},
    path::PathBuf,
    process::ExitCode,
    sync::{LazyLock, atomic::Ordering::Relaxed, mpsc},
    thread,
    time::{Duration, Instant},
};
use transfer::{Operation, Policy, Request};
use windows_sys::Win32::System::Console::{CTRL_BREAK_EVENT, CTRL_C_EVENT, SetConsoleCtrlHandler};

const HELP: &str = "Blink Copy — 파일과 폴더 복사·이동

  blink-copy copy [옵션] <원본...> <기존 대상 폴더>
  blink-copy move [옵션] <원본...> <기존 대상 폴더>
  blink-copy copy-here <기존 대상 폴더>
  blink-copy paste [옵션] <기존 대상 폴더>

--verify  파일 내용과 추가 스트림을 검증합니다. 다른 볼륨으로 이동할 때는 항상 검증합니다.
--skip, --keep-both, --overwrite 중 하나로 충돌 정책을 정합니다. 기본은 중단입니다.
--overwrite는 파일을 교체하고 같은 이름의 폴더를 병합합니다.
copy-here는 복사만 허용합니다. paste는 잘라낸 항목을 이동합니다.
Ctrl+C로 취소하면 이미 완료된 파일은 남습니다.";

static PROGRESS: LazyLock<copy::Progress> = LazyLock::new(copy::Progress::default);

unsafe extern "system" fn interrupt(event: u32) -> i32 {
    if matches!(event, CTRL_C_EVENT | CTRL_BREAK_EVENT) {
        PROGRESS.cancelled.store(true, Relaxed);
        return 1;
    }
    0
}

fn report_until_done(done: mpsc::Receiver<()>) {
    let start = Instant::now();
    while let Err(mpsc::RecvTimeoutError::Timeout) = done.recv_timeout(Duration::from_millis(500)) {
        let files = PROGRESS.files.load(Relaxed);
        let bytes = PROGRESS.bytes.load(Relaxed) + PROGRESS.current_bytes.load(Relaxed);
        let speed = bytes as f64 / 1_048_576.0 / start.elapsed().as_secs_f64();
        let _ = write!(
            io::stderr(),
            "\r처리 중  {files}개 완료  {speed:.1} MiB/s     "
        );
    }
}

fn parse(args: &[std::ffi::OsString]) -> io::Result<Request> {
    let invalid = || io::Error::new(io::ErrorKind::InvalidInput, HELP);
    let (command, mut paths) = args.split_first().ok_or_else(invalid)?;
    let mut policy = Policy::Refuse;
    let mut verify = false;
    while let Some((arg, rest)) = paths.split_first() {
        match arg.to_str() {
            Some("--") => {
                paths = rest;
                break;
            }
            Some("--verify") => verify = true,
            Some("--skip") if policy == Policy::Refuse => policy = Policy::Skip,
            Some("--keep-both") if policy == Policy::Refuse => policy = Policy::KeepBoth,
            Some("--overwrite") if policy == Policy::Refuse => policy = Policy::Overwrite,
            Some(s) if s.starts_with("--") => return Err(invalid()),
            _ => break,
        }
        paths = rest;
    }
    let (dest, inputs) = paths.split_last().ok_or_else(invalid)?;
    let (operation, sources) = match command.to_str() {
        Some("copy" | "move") if !inputs.is_empty() => (
            if command == "move" {
                Operation::Move
            } else {
                Operation::Copy
            },
            inputs.iter().map(PathBuf::from).collect(),
        ),
        Some("copy-here") if inputs.is_empty() && policy == Policy::Refuse => {
            (Operation::Copy, clipboard::copy_sources()?)
        }
        Some("paste") if inputs.is_empty() => {
            let (verb, sources) = clipboard::selection()?;
            (
                if verb == clipboard::ClipboardAction::Move {
                    Operation::Move
                } else {
                    Operation::Copy
                },
                sources,
            )
        }
        _ => return Err(invalid()),
    };
    Ok(Request {
        sources,
        operation,
        destination: dest.into(),
        policy,
        verify,
    })
}

fn run() -> io::Result<()> {
    let args: Vec<_> = env::args_os().skip(1).collect();
    if args.is_empty() || matches!(args.as_slice(),[arg] if arg=="-h" || arg=="--help") {
        return writeln!(io::stdout(), "{HELP}");
    }
    let request = parse(&args)?;
    let execute = || {
        if request.operation == Operation::Copy
            && !request.verify
            && request.policy == Policy::Refuse
        {
            copy::copy(&request.sources, &request.destination, &PROGRESS)
        } else {
            transfer::run(&request, &PROGRESS, |_| {
                Err(io::Error::new(
                    io::ErrorKind::AlreadyExists,
                    "충돌 정책을 지정하세요.",
                ))
            })
        }
    };
    LazyLock::force(&PROGRESS);
    // This process handles one request. The handler only touches process-lifetime state.
    if unsafe { SetConsoleCtrlHandler(Some(interrupt), 1) } == 0 {
        return Err(io::Error::last_os_error());
    }
    if !io::stderr().is_terminal() {
        return execute();
    }
    thread::scope(|scope| {
        let (sender, receiver) = mpsc::channel();
        scope.spawn(move || report_until_done(receiver));
        let result = execute();
        drop(sender);
        result
    })?;
    let _ = writeln!(
        io::stderr(),
        "\r작업 완료  {}개  {} 바이트  건너뜀 {}개             ",
        PROGRESS.files.load(Relaxed),
        PROGRESS.bytes.load(Relaxed),
        PROGRESS.skipped.load(Relaxed)
    );
    Ok(())
}

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            let _ = writeln!(
                io::stderr(),
                "\r작업 중단  {e}\n완료된 파일 {}개는 유지됩니다.",
                PROGRESS.files.load(Relaxed)
            );
            if e.kind() == io::ErrorKind::Interrupted {
                ExitCode::from(130)
            } else {
                ExitCode::FAILURE
            }
        }
    }
}
