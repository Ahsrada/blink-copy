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

pub(super) fn header(
    ui: &mut impl Frame,
    page: Page,
    has_jobs: bool,
    waiting: Option<JobId>,
    selected: JobId,
) {
    ui.begin();
    ui.place(Id::Heading, 18, 15, 213, 32);
    if page != Page::New {
        ui.place(Id::NewJob, 239, 15, 96, 31);
    }
    if page != Page::Jobs || waiting.is_some_and(|s| s != selected) {
        ui.text(
            Id::Jobs,
            if waiting.is_some() {
                "결정 대기"
            } else {
                "작업 목록"
            },
        );
        ui.enable(Id::Jobs, has_jobs);
        ui.place(Id::Jobs, 343, 15, 107, 31);
    }
    if page != Page::Settings {
        ui.place(Id::Settings, 458, 15, 90, 31);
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

fn position(s: &Snapshot) -> u32 {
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
        Status::Running if !s.totals_known => "원본 확인 중",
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
    ui.text(Heading, "새 작업");
    ui.place(SourceLabel, 18, 66, 530, 22);
    ui.place(Sources, 18, 94, 530, 102);
    ui.place(AddFiles, 18, 205, 116, 30);
    ui.place(AddFolder, 142, 205, 116, 30);
    ui.place(Paste, 266, 205, 116, 30);
    ui.place(Clear, 432, 205, 116, 30);
    ui.place(DestLabel, 18, 252, 530, 22);
    ui.place(Destination, 18, 279, 411, 28);
    ui.place(Browse, 437, 277, 111, 31);
    ui.place(Operation, 18, 336, 94, 100);

    let hint = if moving {
        "이동한 항목은 원본 위치에서 사라집니다."
    } else if verify {
        "내용 검증 켜짐    ·    Ctrl+Enter 시작"
    } else {
        "중복 항목은 확인 후 처리합니다."
    };
    ui.text(Hint, hint);
    ui.place(Hint, 124, 336, 288, 25);
    ui.text(
        Start,
        if moving {
            "이동 시작"
        } else {
            "복사 시작"
        },
    );
    ui.place(Start, 420, 332, 128, 34);
    ui.end(385)
}

pub(super) fn settings(ui: &mut impl Frame) -> io::Result<()> {
    ui.caption("설정  ·  Blink Copy");
    ui.text(Heading, "설정");
    ui.place(Verify, 18, 65, 530, 26);
    ui.place(VerifyNote, 38, 92, 506, 23);
    ui.place(ThemeLabel, 18, 135, 100, 24);
    ui.place(Theme, 125, 135, 213, 160);
    ui.place(Save, 412, 131, 136, 32);
    ui.place(Session, 18, 169, 530, 23);
    ui.place(ShellLabel, 18, 216, 530, 27);
    ui.place(ShellNote, 18, 247, 530, 23);
    ui.place(Enable, 18, 280, 130, 31);
    ui.place(Disable, 157, 280, 130, 31);
    ui.place(Keys, 18, 331, 530, 24);
    ui.place(Hint, 18, 365, 404, 24);
    ui.text(Hint, "Ctrl+Shift+V  파일 붙여넣기       Ctrl+D  상세 보기");
    ui.place(Back, 434, 361, 114, 32);
    ui.end(412)
}

fn compare(ui: &mut impl Frame, c: &crate::transfer::Conflict) -> io::Result<()> {
    let same = c.source_dir == c.target_dir;
    ui.text(Summary, "대상에 같은 이름의 항목이 있습니다");
    ui.place(Summary, 18, 105, 530, 32);
    ui.text(From, "원본");
    ui.place(From, 18, 153, 50, 22);
    ui.place(To, 18, 215, 50, 22);
    ui.text(Source, &display_path(&c.source));
    ui.text(Target, &display_path(&c.target));
    ui.place(Source, 74, 155, 474, 22);
    ui.place(Target, 74, 217, 474, 22);
    ui.text(
        SourceMeta,
        &metadata(c.source_dir, c.source_bytes, c.source_modified),
    );
    ui.text(
        TargetMeta,
        &metadata(c.target_dir, c.target_bytes, c.target_modified),
    );
    ui.place(SourceMeta, 74, 177, 474, 22);
    ui.place(TargetMeta, 74, 239, 474, 22);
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
    ui.place(ConflictHint, 18, 277, 530, 23);
    ui.place(All, 18, 309, 530, 25);
    ui.place(Keep, 18, 356, 117, 32);
    ui.place(Skip, 143, 356, 117, 32);
    ui.text(
        Replace,
        if c.source_dir && same {
            "폴더 병합"
        } else {
            "덮어쓰기"
        },
    );
    ui.enable(Replace, same && c.protected.is_none());
    ui.place(Replace, 268, 356, 117, 32);
    ui.enable(Cancel, true);
    ui.place(Cancel, 431, 356, 117, 32);
    ui.end(406)
}

fn details(ui: &mut impl Frame, s: &Snapshot, y: i32) -> i32 {
    ui.text(
        From,
        if s.request.sources.len() > 1 {
            "첫 원본"
        } else {
            "원본"
        },
    );
    ui.place(From, 18, y, 48, 21);
    ui.place(To, 18, y + 26, 48, 21);
    let source = s
        .request
        .sources
        .first()
        .map(|p| display_path(p))
        .unwrap_or_default();
    ui.text(Source, &source);
    ui.text(Target, &display_path(&s.request.destination));
    ui.place(Source, 70, y + 2, 478, 21);
    ui.place(Target, 70, y + 28, 478, 21);
    let mut top = y + 55;
    if let Some((name, sent, total)) = &s.current_file {
        ui.text(Current, &display_path(name));
        ui.place(Current, 18, top, 530, 21);
        let percent = fraction(*sent, *total);
        ui.bar(FileBar, percent);
        ui.place(FileBar, 18, top + 24, 530, 6);
        ui.text(
            FileRate,
            &format!(
                "현재 파일   {}%     {} / {}",
                percent / 10,
                size(*sent),
                size(*total)
            ),
        );
        ui.place(FileRate, 18, top + 34, 530, 21);
    } else if !s.status.is_finished() {
        ui.text(FileRate, "현재 전송 중인 파일 없음");
        ui.place(FileRate, 18, top + 15, 530, 21);
    }
    // A gap between files must not move the buttons under a user's pointer.
    if !s.status.is_finished() {
        top += 59;
    }
    let verification = if s.request.operation == crate::transfer::Operation::Move {
        "다른 드라이브 이동 시 필수"
    } else if s.request.verify {
        "켜짐"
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
    ui.place(Timing, 18, top, 530, 22);
    top + 27
}

pub(super) fn job(
    ui: &mut impl Frame,
    s: &Snapshot,
    expanded: bool,
    finished: bool,
) -> io::Result<()> {
    let name = status(s);
    ui.caption(&format!("{name}  ·  Blink Copy"));
    ui.text(Heading, "작업 목록");
    ui.place(Selector, 18, 61, 530, 232);
    if let Some((_, c)) = &s.conflict {
        return compare(ui, c);
    }
    let pct = position(s);
    let summary = if s.totals_known && !matches!(s.status, Status::Cancelled | Status::Failed) {
        format!("{name}    {}%", pct / 10)
    } else {
        name.into()
    };
    ui.text(Summary, &summary);
    ui.place(Summary, 18, 100, 530, 30);
    ui.bar(Bar, pct);
    ui.place(Bar, 18, 140, 530, 12);
    let count = if s.totals_known {
        format!(
            "{} / {}개 완료      {} / {}",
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
    ui.place(Count, 18, 162, 530, 23);
    let rate = if s.status.is_finished() {
        format!(
            "경과 {}     평균 {}/s     실패 {}개     건너뜀 {}개",
            time(s.elapsed),
            size(s.average_speed as u64),
            s.failed,
            s.skipped
        )
    } else {
        let eta = s.eta.map(time).unwrap_or_else(|| "—".into());
        format!("현재 {}/s     남은 시간 {eta}", size(s.speed as u64))
    };
    ui.text(Rate, &rate);
    ui.place(Rate, 18, 187, 530, 23);
    let mut top = 220;
    if let Some(error) = &s.error {
        // Keep the exact verbatim path in the exported diagnostic record.
        let detail = error.replace(r"\\?\UNC\", r"\\").replace(r"\\?\", "");
        ui.text(ErrorText, &detail);
        ui.place(ErrorText, 18, top, 530, 61);
        top += 67;
    }
    if expanded {
        top = details(ui, s, top);
        if !s.status.is_finished() {
            ui.text(
                Results,
                &format!("실패 {}개     건너뜀 {}개", s.failed, s.skipped),
            );
            ui.place(Results, 18, top, 530, 22);
            top += 25;
        }
    }
    top += 6;
    ui.text(
        Details,
        if expanded {
            "간단히 보기"
        } else {
            "상세 보기"
        },
    );
    ui.place(Details, 18, top, 111, 32);
    ui.place(History, 137, top, 105, 32);
    ui.enable(History, finished);
    if s.status.is_finished() {
        if s.retryable {
            ui.place(Retry, 278, top, 148, 32);
        }
        ui.place(Close, 434, top, 114, 32);
    } else {
        ui.text(
            Pause,
            if s.status == Status::Paused {
                "재개"
            } else {
                "일시정지"
            },
        );
        ui.place(Pause, 312, top, 114, 32);
        ui.place(Cancel, 434, top, 114, 32);
        ui.enable(Pause, s.status != Status::Cancelling);
        ui.enable(Cancel, s.status != Status::Cancelling);
    }
    ui.end(top + 50)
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
