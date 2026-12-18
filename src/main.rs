mod clipboard;
mod copy;
mod storage;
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
use windows_sys::Win32::System::Console::{CTRL_BREAK_EVENT, CTRL_C_EVENT, SetConsoleCtrlHandler};

const HELP: &str = "Blink Copy — 새 파일과 폴더 복사

  blink-copy copy <원본 파일 또는 폴더> <기존 대상 폴더>
  blink-copy copy-here <기존 대상 폴더>

copy-here는 탐색기에서 Ctrl+C로 복사한 항목을 읽습니다.
같은 이름이 있으면 중단합니다. Ctrl+C로 취소하면 이미 완료된 파일은 남습니다.";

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
            "\r복사 중  {files}개 완료  {speed:.1} MiB/s     "
        );
    }
}

fn run() -> io::Result<()> {
    let args: Vec<_> = env::args_os().skip(1).collect();
    let (sources, destination) = match args.as_slice() {
        [] => return writeln!(io::stdout(), "{HELP}"),
        [arg] if arg == "-h" || arg == "--help" => return writeln!(io::stdout(), "{HELP}"),
        [cmd, src, dest] if cmd == "copy" => (vec![PathBuf::from(src)], PathBuf::from(dest)),
        [cmd, dest] if cmd == "copy-here" => (clipboard::copy_sources()?, PathBuf::from(dest)),
        _ => return Err(io::Error::new(io::ErrorKind::InvalidInput, HELP)),
    };
    LazyLock::force(&PROGRESS);
    // This process handles one request. The handler only touches process-lifetime state.
    if unsafe { SetConsoleCtrlHandler(Some(interrupt), 1) } == 0 {
        return Err(io::Error::last_os_error());
    }
    if !io::stderr().is_terminal() {
        return copy::copy(&sources, &destination, &PROGRESS);
    }
    thread::scope(|scope| {
        let (sender, receiver) = mpsc::channel();
        scope.spawn(move || report_until_done(receiver));
        let result = copy::copy(&sources, &destination, &PROGRESS);
        drop(sender);
        result
    })?;
    let _ = writeln!(
        io::stderr(),
        "\r복사 완료  {}개  {} 바이트             ",
        PROGRESS.files.load(Relaxed),
        PROGRESS.bytes.load(Relaxed)
    );
    Ok(())
}

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            let _ = writeln!(
                io::stderr(),
                "\r복사 중단  {e}\n완료된 파일 {}개는 유지됩니다.",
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
