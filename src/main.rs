#![cfg_attr(feature = "desktop", windows_subsystem = "windows")]

mod clipboard;
mod cloud;
mod copy;
mod default_copy;
mod gui;
mod jobs;
mod preferences;
mod shell;
mod shell_input;
mod storage;
mod transfer;
mod update;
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

  blink-copy [gui]
  blink-copy gui copy|move [옵션] <원본...> <기존 대상 폴더>
  blink-copy gui paste <기존 대상 폴더의 전체 경로>
  blink-copy copy [옵션] <원본...> <기존 대상 폴더>
  blink-copy move [옵션] <원본...> <기존 대상 폴더>
  blink-copy copy-here <기존 대상 폴더>
  blink-copy paste [옵션] <기존 대상 폴더>
  blink-copy shell enable | disable
  blink-copy default-copy enable | disable | status

--verify  파일 내용과 추가 스트림을 검증합니다. OneDrive 복사와 다른 볼륨 이동은 항상 검증합니다.
--skip, --keep-both, --overwrite 중 하나로 충돌 정책을 정합니다. 기본은 중단입니다.
--overwrite는 파일을 교체하고 같은 이름의 폴더를 병합합니다.
copy-here는 복사만 허용합니다. paste는 잘라낸 항목을 이동합니다.
Ctrl+C로 취소하면 이미 완료된 파일은 남습니다. 새로 만들던 폴더는 남지 않습니다.";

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
        if let Some((_, received, total)) = PROGRESS.download() {
            let _ = write!(
                io::stderr(),
                "\rOneDrive 다운로드 중  {received} / {total} 바이트     "
            );
            continue;
        }
        let files = PROGRESS.files.load(Relaxed);
        let bytes = PROGRESS.bytes.load(Relaxed) + PROGRESS.current_bytes.load(Relaxed);
        let copying = start.elapsed().saturating_sub(PROGRESS.download_elapsed());
        let speed = bytes as f64 / 1_048_576.0 / copying.as_secs_f64().max(0.001);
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

fn shell_path(value: &std::ffi::OsStr) -> io::Result<PathBuf> {
    let path = PathBuf::from(value);
    if !path.is_absolute() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "탐색기에서 전체 파일 경로를 받지 못했습니다.",
        ));
    }
    Ok(path)
}

fn desktop(args: &[std::ffi::OsString]) -> io::Result<()> {
    if args.is_empty() {
        return gui::run(None);
    }
    if let [verb, bytes] = args
        && (verb == "shell-copy" || verb == "shell-move")
    {
        let (sources, destination) = shell_input::receive(bytes)?;
        return gui::run(Some(Request {
            sources,
            destination,
            operation: if verb == "shell-move" {
                Operation::Move
            } else {
                Operation::Copy
            },
            policy: Policy::Ask,
            verify: false,
        }));
    }
    if let [verb, source] = args
        && (verb == "pick-copy" || verb == "pick-move")
    {
        let source = shell_path(source)?;
        let Some(destination) = gui::pick_folder(std::ptr::null_mut())? else {
            return Ok(());
        };
        return gui::run(Some(Request {
            operation: if verb == "pick-copy" {
                Operation::Copy
            } else {
                Operation::Move
            },
            sources: vec![source],
            destination,
            verify: false,
            policy: Policy::Ask,
        }));
    }
    if args[0] == "paste" || args[0] == "copy-here" {
        shell_path(args.last().unwrap())?;
    }
    let mut request = parse(args)?;
    if args[0] == "paste" && request.operation == Operation::Move && !gui::confirm_move(&request) {
        return Ok(());
    }
    if request.policy == Policy::Refuse {
        request.policy = Policy::Ask;
    }
    gui::run(Some(request))
}

fn run(args: &[std::ffi::OsString]) -> io::Result<()> {
    #[cfg(feature = "desktop")]
    {
        use windows_sys::Win32::System::Console::{ATTACH_PARENT_PROCESS, AttachConsole};
        // Piped stdio also works when the invoking process has no console.
        unsafe { AttachConsole(ATTACH_PARENT_PROCESS) };
    }
    if matches!(args,[arg] if arg=="-h" || arg=="--help") {
        return writeln!(io::stdout(), "{HELP}");
    }
    if let [command, action] = args
        && command == "default-copy"
    {
        return match action.to_str() {
            Some("enable") => default_copy::set_enabled(true),
            Some("disable") => default_copy::set_enabled(false),
            Some("status") => writeln!(
                io::stdout(),
                "{}",
                if default_copy::enabled()? {
                    "enabled"
                } else {
                    "disabled"
                }
            ),
            _ => Err(io::Error::new(io::ErrorKind::InvalidInput, HELP)),
        };
    }
    if let [command, action] = args
        && command == "shell"
    {
        return match action.to_str() {
            Some("enable") => shell::enable(),
            Some("disable") => shell::disable(),
            _ => Err(io::Error::new(io::ErrorKind::InvalidInput, HELP)),
        };
    }
    let request = parse(args)?;
    let execute = || {
        if request.operation == Operation::Copy
            && !request.verify
            && request.policy == Policy::Refuse
            && !request.sources.iter().any(|p| cloud::in_onedrive(p))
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
        let e = io::Error::last_os_error();
        if !cfg!(feature = "desktop")
            || e.raw_os_error() != Some(windows_sys::Win32::Foundation::ERROR_INVALID_HANDLE as i32)
        {
            return Err(e);
        }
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
    cloud::expose_placeholders();
    let args: Vec<_> = env::args_os().skip(1).collect();
    let startup = update::startup(&args);
    if matches!(startup, Ok(false)) {
        return ExitCode::SUCCESS;
    }
    if args.is_empty() || args[0] == "gui" || update::interactive(&args) {
        let gui_args = if update::interactive(&args) {
            &[][..]
        } else {
            args.get(1..).unwrap_or_default()
        };
        return match startup.and_then(|_| desktop(gui_args)) {
            Ok(()) => ExitCode::SUCCESS,
            Err(error) => {
                use windows_sys::Win32::UI::WindowsAndMessaging::{
                    MB_ICONERROR, MB_OK, MessageBoxW,
                };
                let message: Vec<_> = error.to_string().encode_utf16().chain([0]).collect();
                // Both strings are NUL-terminated and live until the message box closes.
                unsafe {
                    MessageBoxW(
                        std::ptr::null_mut(),
                        message.as_ptr(),
                        windows_sys::core::w!("Blink Copy"),
                        MB_OK | MB_ICONERROR,
                    );
                }
                ExitCode::FAILURE
            }
        };
    }
    match startup.and_then(|_| run(&args)) {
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

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn shell_placeholder_or_current_drive_is_not_a_destination() {
        for invalid in [r"%V\.", r"\.", r"test", r"D:relative", ""] {
            assert!(shell_path(invalid.as_ref()).is_err());
        }
        for valid in [r"D:\.", r"E:\한글 자료", r"\\server\share\folder"] {
            assert!(shell_path(valid.as_ref()).is_ok());
        }
    }
    #[test]
    fn destructive_policies_require_an_explicit_unambiguous_option() {
        let call = |params: &[&str]| {
            parse(
                &params
                    .iter()
                    .map(std::ffi::OsString::from)
                    .collect::<Vec<_>>(),
            )
        };
        assert!(call(&["move", "--overwrite", "--skip", "a", "dest"]).is_err());
        assert_eq!(call(&["move", "a", "dest"]).unwrap().policy, Policy::Refuse);
        assert!(call(&["paste", "--overwrite", "extra", "dest"]).is_err());
        assert!(call(&["copy", "--", "--overwrite", "dest"]).unwrap().policy == Policy::Refuse);
    }
}
