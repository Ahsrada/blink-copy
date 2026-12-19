use super::*;
use native::Id::*;
use std::time::{SystemTime, UNIX_EPOCH};
use windows_sys::Win32::{
    Foundation::{FILETIME, SYSTEMTIME},
    System::Time::{FileTimeToSystemTime, SystemTimeToTzSpecificLocalTimeEx},
};

pub(super) trait Frame {
    fn begin(&mut self);
    fn place(&mut self, id: Id, x: i32, y: i32, width: i32, height: i32);
    fn text(&mut self, id: Id, text: &str);
    fn caption(&mut self, text: &str);
    fn bar(&mut self, id: Id, position: u32);
    fn enable(&mut self, id: Id, enable: bool);
    fn end(&mut self, height: i32) -> io::Result<()>;
}

pub(super) fn header(ui: &mut impl Frame, page: Page, has_jobs: bool, waiting: bool) {
    ui.begin();
    if page == Page::Jobs {
        return;
    }
    if page == Page::New {
        ui.place(Brand, 22, 18, 30, 30);
        ui.place(Heading, 62, 16, 222, 34);
    } else {
        ui.place(Heading, 22, 16, 238, 34);
    }
    if has_jobs {
        ui.text(
            Jobs,
            if waiting {
                "결정 대기"
            } else {
                "작업 목록"
            },
        );
        ui.place(Jobs, if page == Page::New { 304 } else { 394 }, 16, 104, 34);
    }
    if page == Page::New {
        ui.place(Settings, 420, 16, 78, 34);
    }
}

fn size(n: u64) -> String {
    if n < 1024 {
        return format!("{n} B");
    }
    let mut v = n as f64;
    for unit in ["KiB", "MiB", "GiB", "TiB", "PiB", "EiB"] {
        v /= 1024.;
        if v < 1024. {
            return format!("{v:.1} {unit}");
        }
    }
    format!("{n} B")
}

fn time(t: Duration) -> String {
    let n = t.as_secs();
    if n >= 3600 {
        format!("{}:{:02}:{:02}", n / 3600, n / 60 % 60, n % 60)
    } else {
        format!("{}:{:02}", n / 60, n % 60)
    }
}

fn modified(t: SystemTime) -> Option<String> {
    // FILETIME units are 100 ns since 1601. Convert with the local time zone
    // active at the given date, including its historic daylight saving offset.
    const EPOCH_100NS: u128 = 116_444_736_000_000_000;
    let ticks = u64::try_from(match t.duration_since(UNIX_EPOCH) {
        Ok(d) => EPOCH_100NS + d.as_nanos() / 100,
        Err(e) => EPOCH_100NS.checked_sub(e.duration().as_nanos() / 100)?,
    })
    .ok()?;
    let ft = FILETIME {
        dwLowDateTime: ticks as u32,
        dwHighDateTime: (ticks >> 32) as u32,
    };
    let mut utc = SYSTEMTIME::default();
    let mut local = SYSTEMTIME::default();
    if unsafe { FileTimeToSystemTime(&ft, &mut utc) } == 0
        || unsafe { SystemTimeToTzSpecificLocalTimeEx(null(), &utc, &mut local) } == 0
    {
        return None;
    }
    Some(format!(
        "{:04}-{:02}-{:02} {:02}:{:02}:{:02}",
        local.wYear, local.wMonth, local.wDay, local.wHour, local.wMinute, local.wSecond
    ))
}

fn metadata(dir: bool, bytes: u64, t: Option<SystemTime>) -> String {
    let kind = if dir {
        "폴더".to_string()
    } else {
        format!("파일  ·  {bytes} 바이트")
    };
    let date = t.and_then(modified).unwrap_or_else(|| "알 수 없음".into());
    format!("{kind}     수정  {date}")
}

fn fraction(value: u64, total: u64) -> u32 {
    if total == 0 {
        0
    } else {
        (u128::from(value.min(total)) * 1000 / u128::from(total)) as u32
    }
}

pub(super) fn position(s: &Snapshot) -> u32 {
    if s.status == Status::Completed {
        return 1000;
    }
    if !s.totals_known {
        return 0;
    }
    let done = s
        .bytes
        .saturating_add(s.current_bytes)
        .saturating_add(s.skipped_bytes);
    let value = if s.total_bytes == 0 {
        fraction(s.files.saturating_add(s.skipped), s.total_files)
    } else {
        fraction(done, s.total_bytes)
    };
    // The staged file may still need verification or publication.
    value.min(999)
}

pub(super) fn status(s: &Snapshot) -> &'static str {
    match s.status {
        Status::Queued if s.identifying => "선택 확인 중",
        Status::Queued => "대기 중",
        Status::Running if s.download.is_some() => "OneDrive 다운로드 중",
        Status::Running if !s.totals_known => "원본 확인 중",
        Status::Running if s.verifying => "검증 중",
        Status::Running if s.request.operation == crate::transfer::Operation::Move => "이동 중",
        Status::Running => "복사 중",
        Status::Paused => "일시정지",
        Status::Waiting => "중복 항목 확인",
        Status::Cancelling => "취소 및 정리 중",
        Status::Cancelled => "취소됨",
        Status::Failed => "오류 발생",
        Status::Completed if s.skipped != 0 => "완료 · 건너뛴 항목 있음",
        Status::Completed => "완료",
    }
}

// For presentation only. Never use the shortened representation as input
// to the transfer engine, especially for long paths and verbatim components.
fn display_path(path: &Path) -> String {
    let text = path.to_string_lossy();
    if let Some(rest) = text.strip_prefix(r"\\?\") {
        if let Some(unc) = rest.strip_prefix(r"UNC\") {
            return format!(r"\\{unc}");
        }
        if matches!(rest.as_bytes(), [drive, b':', b'\\', ..] if drive.is_ascii_alphabetic()) {
            return rest.to_owned();
        }
    }
    text.into_owned()
}

pub(super) fn move_prompt(request: &Request) -> String {
    let first = request
        .sources
        .first()
        .map(|source| display_path(source))
        .unwrap_or_default();
    let more = match request.sources.len() {
        0 | 1 => String::new(),
        n => format!(" 외 {}개", n - 1),
    };
    let dest = display_path(&request.destination);
    format!(
        "선택한 항목을 이동할까요?\n\n원본    {first}{more}\n대상    {dest}\n\n이동한 항목은 원본 위치에서 사라집니다."
    )
}

pub(super) fn label(s: &Snapshot) -> String {
    let operation = if s.request.operation == crate::transfer::Operation::Copy {
        "복사"
    } else {
        "이동"
    };
    let name = s
        .request
        .sources
        .first()
        .and_then(|p| p.file_name())
        .unwrap_or_default()
        .to_string_lossy();
    let others = match s.request.sources.len() {
        0 | 1 => String::new(),
        n => format!(" 외 {}개", n - 1),
    };
    format!(
        "{}    {}    {}    {name}{others}",
        s.id,
        operation,
        status(s)
    )
}

pub(super) fn new_job(ui: &mut impl Frame, moving: bool, verify: bool) -> io::Result<()> {
    ui.caption("새 작업  ·  Blink Copy");
    ui.text(Heading, "Blink Copy");
    ui.place(SourceLabel, 22, 66, 74, 32);
    ui.place(AddFiles, 102, 66, 92, 32);
    ui.place(AddFolder, 202, 66, 92, 32);
    ui.place(Paste, 302, 66, 96, 32);
    ui.place(Clear, 406, 66, 92, 32);
    // Leave a gutter around both edit controls for their focus borders.
    ui.place(Sources, 34, 120, 452, 91);
    ui.place(DestLabel, 22, 238, 476, 22);
    ui.place(Destination, 34, 276, 345, 20);
    ui.place(Browse, 401, 268, 97, 36);
    ui.place(Operation, 22, 335, 94, 112);
    ui.text(
        Hint,
        if moving {
            "이동하면 원본 위치에서 사라집니다."
        } else if verify {
            "복사 후 파일 내용을 검증합니다."
        } else {
            "중복 항목은 확인 후 처리합니다."
        },
    );
    ui.place(Hint, 130, 336, 232, 32);
    ui.text(
        Start,
        if moving {
            "이동 시작"
        } else {
            "복사 시작"
        },
    );
    ui.place(Start, 370, 332, 128, 40);
    ui.end(394)
}

pub(super) fn default_copy_status(
    ui: &mut impl Frame,
    registered: Result<bool, io::ErrorKind>,
    available: bool,
) {
    // A missing DLL must not prevent removal of an existing registration.
    let (enabled, note) = match (registered, available) {
        (Err(io::ErrorKind::AlreadyExists), _) => (
            false,
            "다른 설치나 변경된 등록 정보가 있습니다. 기존 설치를 확인하세요.",
        ),
        (Err(_), _) => (
            false,
            "탐색기 연동 상태를 확인할 수 없어 변경할 수 없습니다.",
        ),
        (Ok(false), false) => (
            false,
            "blink-copy.exe와 blink_copy_shell.dll을 같은 로컬 폴더에 두세요.",
        ),
        (Ok(true), false) => (
            true,
            "연동 파일을 열 수 없습니다. 스위치를 끄면 등록을 해제합니다.",
        ),
        (Ok(_), true) => (
            true,
            "같은 볼륨 안의 이동과 OneDrive 이동은 Windows 탐색기가 처리합니다.",
        ),
    };
    ui.enable(DefaultCopy, enabled);
    ui.text(ShellState, note);
}

pub(super) fn settings(ui: &mut impl Frame, updater: &updater::Updater) -> io::Result<()> {
    ui.caption("설정  ·  Blink Copy");
    ui.text(Heading, "설정");
    ui.place(Verify, 22, 67, 476, 28);
    ui.place(VerifyNote, 22, 97, 476, 22);
    ui.place(ThemeLabel, 22, 142, 170, 32);
    ui.place(Theme, 304, 141, 194, 154);
    ui.place(Session, 22, 178, 476, 22);
    ui.place(DefaultCopy, 22, 218, 476, 28);
    ui.place(ShellNote, 22, 247, 476, 21);
    ui.place(ShellState, 22, 268, 476, 21);
    ui.place(UndoNote, 22, 289, 476, 21);
    let (version, button, enabled) = updater.display();
    ui.text(Version, &version);
    ui.text(Update, button);
    ui.enable(Update, enabled);
    ui.place(Version, 22, 329, 338, 34);
    ui.place(Update, 370, 329, 128, 34);
    ui.place(Back, 22, 390, 106, 36);
    ui.place(Save, 370, 388, 128, 40);
    ui.end(450)
}

fn compare(ui: &mut impl Frame, c: &crate::transfer::Conflict, y: i32) -> io::Result<()> {
    let same = c.source_dir == c.target_dir;
    ui.text(Summary, "같은 이름의 항목이 있습니다");
    ui.place(Summary, 20, y, 408, 32);
    ui.text(From, "원본");
    ui.text(Source, &display_path(&c.source));
    ui.text(Target, &display_path(&c.target));
    ui.text(
        SourceMeta,
        &metadata(c.source_dir, c.source_bytes, c.source_modified),
    );
    ui.text(
        TargetMeta,
        &metadata(c.target_dir, c.target_bytes, c.target_modified),
    );
    for (offset, label, path, meta) in [
        (52, From, Source, SourceMeta),
        (113, To, Target, TargetMeta),
    ] {
        ui.place(label, 20, y + offset, 42, 22);
        ui.place(path, 66, y + offset + 2, 362, 22);
        ui.place(meta, 66, y + offset + 25, 362, 22);
    }
    ui.text(
        ConflictHint,
        if let Some(reason) = c.protected {
            reason
        } else if !same {
            "파일과 폴더는 서로 덮어쓸 수 없습니다."
        } else if c.source_dir {
            "폴더 병합 시 기존 폴더 안에 원본 항목을 추가합니다."
        } else {
            "둘 다 유지하면 새 파일 이름에 번호가 붙습니다."
        },
    );
    ui.place(ConflictHint, 20, y + 180, 408, 23);
    ui.place(All, 20, y + 213, 408, 27);
    ui.text(
        Replace,
        if c.source_dir && same {
            "폴더 병합"
        } else {
            "덮어쓰기"
        },
    );
    ui.enable(Replace, same && c.protected.is_none());
    for (i, id) in [Keep, Skip, Replace].into_iter().enumerate() {
        ui.place(id, 20 + 140 * i as i32, y + 260, 128, 30);
    }
    ui.end(y + 306)
}

// Keep the row in place between files, including the switch from a OneDrive
// download to the corresponding copy. Neither changes the overall progress bar.
fn file_progress(ui: &mut impl Frame, s: &Snapshot, y: i32) -> i32 {
    if let Some((name, sent, total)) = s
        .download
        .as_ref()
        .or(s.checking.as_ref())
        .or(s.current_file.as_ref())
    {
        let file_name = name.file_name().unwrap_or_default().to_string_lossy();
        ui.text(Current, &file_name);
        ui.place(Current, 20, y, 408, 16);
        let percent = fraction(*sent, *total);
        ui.bar(FileBar, percent);
        ui.place(FileBar, 20, y + 18, 408, 5);
        let stage = if s.download.is_some() {
            "OneDrive 다운로드"
        } else if s.checking.is_some() {
            "현재 파일 검증"
        } else if !s.download_elapsed.is_zero() {
            "현재 파일 복사"
        } else {
            "현재 파일"
        };
        ui.text(
            FileRate,
            &format!(
                "{stage}   {}%     {} / {}",
                percent / 10,
                size(*sent),
                size(*total)
            ),
        );
        ui.place(FileRate, 20, y + 26, 408, 16);
    } else {
        ui.text(
            FileRate,
            if s.verifying {
                "복사한 파일 검증 중"
            } else {
                "현재 전송 중인 파일 없음"
            },
        );
        ui.place(FileRate, 20, y + 13, 408, 16);
    }
    y + 46
}

fn details(ui: &mut impl Frame, s: &Snapshot, y: i32) -> i32 {
    const ROW: i32 = 20;
    const LINE: i32 = 16;
    ui.text(
        From,
        if s.request.sources.len() > 1 {
            "첫 원본"
        } else {
            "원본"
        },
    );
    ui.place(From, 20, y, 40, LINE);
    ui.place(To, 20, y + ROW, 40, LINE);
    let source = s
        .request
        .sources
        .first()
        .map(|p| display_path(p))
        .unwrap_or_default();
    ui.text(Source, &source);
    ui.text(Target, &display_path(&s.request.destination));
    ui.place(Source, 62, y + 1, 366, LINE);
    ui.place(Target, 62, y + ROW + 1, 366, LINE);
    let mut top = y + 2 * ROW + 1;
    if !s.status.is_finished() && s.download.is_none() && s.download_elapsed.is_zero() {
        top = file_progress(ui, s, top);
    }
    let verification = if s.request.operation == crate::transfer::Operation::Move {
        "다른 드라이브 이동 시 필수"
    } else if s.request.verify {
        "켜짐"
    } else if s.has_onedrive_source {
        "OneDrive 파일만"
    } else {
        "꺼짐"
    };
    let timing = if s.status.is_finished() {
        format!(
            "선택한 원본 {}개     검증 {verification}",
            s.request.sources.len()
        )
    } else {
        format!(
            "경과 {}     평균 {}/s     검증 {verification}",
            time(s.elapsed),
            size(s.average_speed as u64)
        )
    };
    ui.text(Timing, &timing);
    ui.place(Timing, 20, top, 408, LINE);
    top + ROW + 1
}

fn route(s: &Snapshot) -> String {
    let short = |p: &Path| {
        let name = p
            .file_name()
            .map(|v| v.to_string_lossy().into_owned())
            .unwrap_or_else(|| display_path(p));
        // Leave room for both endpoints, including on long Korean paths.
        if name.chars().count() <= 14 {
            name
        } else {
            let start: String = name.chars().take(7).collect();
            let tail = name.char_indices().rev().nth(4).map_or(name.len(), |v| v.0);
            format!("{start}…{}", &name[tail..])
        }
    };
    let mut from = s
        .request
        .sources
        .first()
        .map(|p| short(p))
        .unwrap_or_default();
    if s.request.sources.len() > 1 {
        from.push_str(&format!(" 외 {}개", s.request.sources.len() - 1));
    }
    format!("{from}   →   {}", short(&s.request.destination)).replace(['\r', '\n'], " ")
}

pub(super) const GRAPH_HEIGHT: i32 = 80;
pub(super) const BAR_HEIGHT: i32 = 4;

fn large_check(s: &Snapshot) -> Option<u32> {
    s.checking
        .as_ref()
        .filter(|(_, _, total)| *total >= crate::transfer::LARGE)
        .map(|(_, checked, total)| fraction(*checked, *total))
}

pub(super) fn side_work(s: &Snapshot) -> Option<u32> {
    if s.status.is_finished() {
        return None;
    }
    s.download
        .as_ref()
        .map(|(_, done, total)| fraction(*done, *total))
        .or_else(|| large_check(s))
}

pub(super) fn job(
    ui: &mut impl Frame,
    s: &Snapshot,
    expanded: bool,
    queue: &[Snapshot],
) -> io::Result<()> {
    let name = status(s);
    ui.caption(&format!("{name}  ·  Blink Copy"));
    let mut y = 16;
    if queue.len() > 1 {
        let waiting_elsewhere = queue
            .iter()
            .any(|j| j.id != s.id && (j.conflict.is_some() || j.status == Status::Waiting));
        ui.place(
            Selector,
            20,
            y,
            if waiting_elsewhere { 302 } else { 408 },
            232,
        );
        if waiting_elsewhere {
            ui.place(WaitingJob, 332, y, 96, 34);
        }
        y += 46;
    }
    let pct = position(s);
    let done = s.status.is_finished();
    let summary = if s.status == Status::Completed {
        if s.skipped != 0 {
            "작업 완료".to_owned()
        } else {
            "완료   100%".to_owned()
        }
    } else if s.status == Status::Running && s.download.is_some() {
        if s.totals_known {
            format!("전체 복사   {}%", pct / 10)
        } else {
            "원본 확인 중".to_owned()
        }
    } else if s.totals_known && !done {
        format!("{name}   {}%", pct / 10)
    } else {
        name.into()
    };
    let rate = if done {
        format!("평균 {}/s", size(s.average_speed as u64))
    } else if let Some(checked) = large_check(s).filter(|_| s.status == Status::Running) {
        format!("현재 파일 검증 {}%", checked / 10)
    } else if s.status == Status::Running && s.speed > 0. {
        format!("{}/s", size(s.speed as u64))
    } else {
        String::new()
    };
    // Keep the chart's native window text available to assistive technology.
    ui.text(Graph, &format!("{summary}\n{}\n{rate}", route(s)));
    ui.place(Graph, 20, y, 408, GRAPH_HEIGHT);
    y += GRAPH_HEIGHT;
    ui.bar(Bar, pct);
    ui.place(Bar, 20, y + 3, 408, BAR_HEIGHT + 3);
    let count = if s.totals_known {
        format!(
            "{} / {}개 완료  ·  {} / {}",
            s.files,
            s.total_files,
            size(
                s.bytes
                    .saturating_add(s.current_bytes)
                    .min(s.total_bytes.saturating_sub(s.skipped_bytes))
            ),
            size(s.total_bytes)
        )
    } else if s.status == Status::Queued {
        "앞선 작업을 기다리고 있습니다.".to_owned()
    } else {
        format!(
            "확인한 파일 {}개     {}",
            s.total_files,
            size(s.total_bytes)
        )
    };
    ui.text(Count, &count);
    ui.place(Count, 20, y + 16, 293, 24);
    let duration = if done {
        format!("경과 {}", time(s.elapsed))
    } else {
        s.eta
            .map(|v| format!("남은 시간 {}", time(v)))
            .unwrap_or_default()
    };
    ui.text(DurationLabel, &duration);
    ui.place(DurationLabel, 316, y + 16, 112, 24);
    let mut top = y + 46;
    if !done && (s.download.is_some() || !s.download_elapsed.is_zero()) {
        top = file_progress(ui, s, top);
    }
    if let Some((_, c)) = &s.conflict {
        return compare(ui, c, top);
    }
    if s.failed > 0 || s.skipped > 0 {
        ui.text(
            Results,
            &format!("실패 {}개     건너뜀 {}개", s.failed, s.skipped),
        );
        ui.place(Results, 20, top, 408, 22);
        top += 28;
    }
    if let Some(error) = &s.error {
        // Keep the exact verbatim path in the exported diagnostic record.
        let detail = error
            .replace(r"\\?\UNC\", r"\\")
            .replace(r"\\?\", "")
            .replace('\n', "\r\n");
        ui.text(ErrorText, &detail);
        ui.place(ErrorText, 20, top, 408, 61);
        top += 67;
    }
    if expanded {
        top = details(ui, s, top);
    }
    top += 4;
    ui.text(
        Details,
        if expanded {
            "간단히 보기"
        } else {
            "상세 보기"
        },
    );
    ui.place(Details, 20, top, 94, 28);
    if done || (expanded && queue.iter().any(|j| j.status.is_finished())) {
        ui.place(History, if s.retryable { 122 } else { 248 }, top, 82, 28);
    }
    if done {
        if s.retryable {
            ui.place(Retry, 212, top, 134, 28);
        }
        ui.place(Close, 354, top, 74, 28);
    } else {
        ui.text(
            Pause,
            if s.status == Status::Paused {
                "재개"
            } else {
                "일시정지"
            },
        );
        ui.place(Pause, 338, top, 90, 28);
        ui.enable(Pause, s.status != Status::Cancelling);
    }
    ui.end(top + 40)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn dos_and_unc_presentations_preserve_the_full_file_name() {
        for (input, display) in [
            (r"\\?\D:\한글\image.bin", r"D:\한글\image.bin"),
            (r"\\?\UNC\server\share\a", r"\\server\share\a"),
            (r"\\server\share\dir", r"\\server\share\dir"),
            (r"\\?\Volume{v}\a", r"\\?\Volume{v}\a"),
        ] {
            assert_eq!(display_path(Path::new(input)), display);
        }
    }
    #[test]
    fn progress_never_overflows_or_exceeds_the_display_range() {
        assert_eq!(fraction(u64::MAX, u64::MAX), 1000);
        assert_eq!(fraction(5, 4), 1000);
        assert_eq!(fraction(1, 3), 333);
        assert_eq!(fraction(0, 0), 0);
        assert_eq!(time(Duration::from_secs(3665)), "1:01:05");
        assert_eq!(size(1 << 31), "2.0 GiB");
    }
}
#[cfg(test)]
#[path = "layout_tests.rs"]
mod layout_tests;
