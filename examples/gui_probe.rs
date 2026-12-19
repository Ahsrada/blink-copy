//! Usage: gui_probe.exe <blink-copy.exe> [all|quiet|complete|details|cancel|skip|error|capture|extra|duplicate|queue]
//! Run interactively on a test desktop. No mouse, keyboard, shell registration,
//! clipboard, or foreground-window automation. Failure retains the fixture.
//! "capture" is separate from "all": it saves only the two child window BMPs.
//! "all" and "complete" keep progress.bmp and details.bmp from the same copy.
//! "details" is opt-in. It verifies three 1 GiB files and captures a partially
//! filled file-progress bar. The source and destination together use 2.25 GiB.
//! Printing briefly adds work on the UI thread. Do not use this run to time
//! uninstrumented file transfers.
//! "extra" checks settings persistence, two-input verified copy, keep-both,
//! and retry. Its child windows share only the probe's private profile.
//! "duplicate" submits two different files with one name to an empty folder
//! and checks that the second conflict cannot overwrite the first result.
//! "queue" pauses a folder copy, checks the draft survives switching windows,
//! queues and cancels one file, then resumes and verifies the complete folder.
//! "cancel" declines close while paused, resumes, and accepts close. Its
//! interval runs from posting the Yes click to observing process termination.
//! QPC starts immediately before spawn, so acceptance includes process startup.
//! Polling may miss short-lived windows and memory peaks. WM_NULL measures a
//! round trip through the UI thread, not time to paint. A failed send while
//! the window still exists counts as a failure, including the 250 ms timeout.
#![cfg(not(test))]
#[path = "gui_probe/capture.rs"]
mod capture;
mod common;
#[path = "gui_probe/fixture.rs"]
mod fixture;
#[path = "gui_probe/metrics.rs"]
mod metrics;
#[path = "gui_probe/window.rs"]
mod window;

use common::Result;
use fixture::Fixture;
use metrics::Sample;
use std::{
    env, fs,
    hash::{BuildHasher, RandomState},
    io::Read,
    os::windows::process::CommandExt,
    path::Path,
    process::{Child, Command, Stdio},
    thread,
    time::{Duration, Instant},
};
use windows_sys::Win32::System::Threading::CREATE_NO_WINDOW;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Case {
    Quiet,
    Complete,
    Details,
    Cancel,
    Skip,
    Error,
    Home,
    Settings,
    Batch,
    Duplicate,
    Queue,
    Keep,
    Retry,
}

impl Case {
    fn name(self) -> &'static str {
        match self {
            Self::Quiet => "quiet",
            Self::Complete => "complete",
            Self::Details => "details",
            Self::Cancel => "cancel",
            Self::Skip => "skip",
            Self::Error => "error",
            Self::Home => "home",
            Self::Settings => "settings",
            Self::Batch => "batch",
            Self::Duplicate => "duplicate",
            Self::Queue => "queue",
            Self::Keep => "keep",
            Self::Retry => "retry",
        }
    }
    fn large(self) -> bool {
        self.progress_capture() || matches!(self, Self::Cancel | Self::Queue)
    }
    fn progress_capture(self) -> bool {
        matches!(self, Self::Complete | Self::Details)
    }
    fn form(self) -> bool {
        matches!(
            self,
            Self::Home | Self::Settings | Self::Batch | Self::Duplicate
        )
    }
    fn extra(self) -> bool {
        matches!(
            self,
            Self::Settings | Self::Batch | Self::Keep | Self::Retry
        )
    }
}

fn observe(
    child: &mut Child,
    data: &mut Fixture,
    start: Instant,
    stats: &mut Sample,
) -> Result<()> {
    let mut ui = window::Driver::new(child.id());
    loop {
        if let Some(status) = child.try_wait()? {
            stats.exit_code = status.code();
            stats.lifetime_ms = Some(metrics::lifetime(child)?);
            let mut output = String::new();
            child
                .stdout
                .take()
                .unwrap()
                .take(8192)
                .read_to_string(&mut output)?;
            if !data.case.form() {
                let marker: i64 = output
                    .lines()
                    .find_map(|line| line.strip_prefix("BLINK_COPY_ACCEPTED "))
                    .ok_or("접수 시각이 없습니다. GUI 계측을 지원하는 실행 파일이 필요합니다.")?
                    .parse()?;
                stats.accept(marker)?;
            }
            if !status.success() {
                return Err(format!("창 종료 코드 불일치 {status}").into());
            }
            return ui.finish(data.case, stats);
        }
        if start.elapsed() > Duration::from_secs(90) {
            return Err("작업 제한 시간 90초 초과".into());
        }
        // The process can disappear between try_wait and either sampled API.
        if let Err(error) = stats.resources(child) {
            if child.try_wait()?.is_some() {
                continue;
            }
            return Err(error.into());
        }
        if data.case.large() && stats.first_output_ms.is_none() && data.output_dir().try_exists()? {
            stats.first_output_ms = Some(metrics::ms(start.elapsed()));
        }
        ui.tick(data, start, stats)?;
        if let Some(confirmed) = stats.close_confirmed_at.take() {
            stats.wait_for_close(child, confirmed)?;
            continue;
        }
        thread::sleep(Duration::from_millis(
            if stats.first_visible_ms.is_some() && data.case != Case::Details {
                12
            } else {
                2
            },
        ));
    }
}

fn run(exe: &Path, root: &Path, case: Case, capture: bool) -> Result<()> {
    let mut data = Fixture::new(root, case)?;
    if case.progress_capture() {
        data.capture = Some(root.join("progress.bmp"));
    } else if capture {
        data.capture = Some(root.join(format!("{}.bmp", case.name())));
    }
    let mut command = Command::new(exe);
    if !case.form() {
        command.args(["gui", "copy"]);
        if case == Case::Details {
            command.arg("--verify");
        }
        command.arg(&data.input).arg(&data.destination);
    }
    command
        .current_dir(&data.root)
        .creation_flags(CREATE_NO_WINDOW)
        .env("BLINK_COPY_GUI_PROBE", "1")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    for key in ["TMP", "TEMP", "APPDATA", "LOCALAPPDATA"] {
        command.env(key, &data.root);
    }
    if case.extra() {
        fixture::isolate(&mut command, root, &data)?;
    }
    let mut stats = Sample::default();
    let start = Instant::now();
    stats.before_spawn = metrics::counter()?;
    let mut child = command.spawn()?;
    let result = observe(&mut child, &mut data, start, &mut stats);
    if result.is_err() && child.try_wait()?.is_none() {
        // A test process left blocked at a dialog must not outlive the probe.
        // The Child owns the original process handle even if a PID is reused.
        child.kill()?;
        child.wait()?;
        stats.forced_stop = true;
    }
    data.unlock();
    let verified = data.verify().and_then(|output| {
        if case.extra() {
            fixture::check_settings(root)?;
        }
        Ok(output)
    });
    println!("{}", stats.report(case, child.id(), &result, &verified));
    result?;
    data.cleanup(verified?)?;
    Ok(())
}

fn main() -> Result<()> {
    let args: Vec<_> = env::args_os().skip(1).collect();
    const USAGE: &str = "gui_probe.exe <blink-copy.exe> [all|quiet|complete|details|cancel|skip|error|capture|extra|duplicate|queue]";
    if !(1..=2).contains(&args.len()) {
        return Err(USAGE.into());
    }
    let exe = fs::canonicalize(&args[0])?;
    let cases = [
        Case::Quiet,
        Case::Complete,
        Case::Cancel,
        Case::Skip,
        Case::Error,
    ];
    let selected = match args.get(1) {
        Some(s) => s.to_str().ok_or(USAGE)?,
        None => "all",
    };
    if !exe.is_file()
        || !exe
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("exe"))
        || (!matches!(
            selected,
            "all" | "details" | "capture" | "extra" | "duplicate" | "queue"
        ) && !cases.iter().any(|c| c.name() == selected))
    {
        return Err(USAGE.into());
    }
    let target = Path::new(env!("CARGO_MANIFEST_DIR")).join("target");
    let _guard = fixture::pin(&target)?;
    let nonce = RandomState::new().hash_one(std::process::id());
    let root = target.join(if selected == "details" {
        format!("ui-{:08x}", nonce as u32)
    } else {
        format!("gui-probe-{nonce:016x}")
    });
    fs::create_dir(&root)?;
    let guard = fixture::pin(&root)?;
    eprintln!("GUI 시험 폴더  {}", root.display());
    if selected == "capture" {
        run(&exe, &root, Case::Home, true)?;
        run(&exe, &root, Case::Skip, true)?;
        return Ok(());
    }
    if selected == "extra" {
        let local = root.join("profile");
        fs::create_dir(&local)?;
        let _profile = fixture::pin(&local)?;
        let dir = local.join("Blink Copy");
        fs::create_dir(&dir)?;
        let settings = fixture::pin(&dir)?;
        run(&exe, &root, Case::Settings, true)?;
        // Keep the saved settings read-only to other processes across relaunch.
        let saved = fixture::check_settings(&root)?;
        for case in [Case::Batch, Case::Keep, Case::Retry] {
            run(&exe, &root, case, true)?;
        }
        drop(saved);
        fs::remove_file(dir.join("settings.toml"))?;
        fs::remove_file(dir.join("progress-position.txt"))?;
        drop(settings);
        fs::remove_dir(dir)?;
        drop(_profile);
        fs::remove_dir(local)?;
        return Ok(());
    }
    if selected == "duplicate" {
        run(&exe, &root, Case::Duplicate, false)?;
    } else if selected == "queue" {
        run(&exe, &root, Case::Queue, false)?;
    } else if selected == "details" {
        run(&exe, &root, Case::Details, false)?;
    }
    for case in cases {
        if selected == "all" || selected == case.name() {
            run(&exe, &root, case, false)?;
        }
    }
    if matches!(selected, "all" | "complete" | "details") {
        if fs::read_dir(&root)?.take(3).count() != 2
            || !root.join("progress.bmp").symlink_metadata()?.is_file()
            || !root.join("details.bmp").symlink_metadata()?.is_file()
        {
            return Err("시험 폴더에 기본·상세 화면 두 장만 있어야 합니다.".into());
        }
    } else {
        drop(guard);
        fs::remove_dir(root)?;
    }
    Ok(())
}
