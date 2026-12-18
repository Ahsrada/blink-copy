use super::{Case, Fixture, Result, Sample, metrics::ms};
use std::{
    io,
    ptr::null_mut,
    time::{Duration, Instant},
};
use windows_sys::{
    Win32::{
        Foundation::HWND,
        UI::{Input::KeyboardAndMouse::IsWindowEnabled, WindowsAndMessaging::*},
    },
    core::w,
};

#[path = "extra.rs"]
mod extra;
#[path = "progress.rs"]
mod progress;

pub(super) const MAIN: &str = "BlinkCopy.Main";
pub(super) const PROGRESS: &str = "BlinkCopy.Progress";
const PING_TIMEOUT_MS: u32 = 250;
// See src/gui/native.rs. Require both the expected ID and caption before a click.
const NEW_JOB: i32 = 101;
const SUMMARY: i32 = 117;
const SOURCE_PATH: i32 = 121;
const TARGET_PATH: i32 = 122;
const TIMING: i32 = 128;
const SKIP: i32 = 135;
const DETAILS: i32 = 138;
const PAUSE: i32 = 140;
const CANCEL: i32 = 141;
const CLOSE: i32 = 143;
const GRAPH: i32 = 156;
const CLOSE_PROMPT: &str = "작업을 취소하고 창을 닫을까요?";

enum ProgressCommand {
    Close,
    NewJob,
    CancelSelection,
}

#[derive(Debug, Clone, Copy)]
enum Phase {
    Start,
    Pausing,
    Paused(Instant),
    Stable(Instant, usize),
    DecliningClose,
    CheckDeclined,
    Resuming,
    Confirming,
    Cancelling(Instant),
    Skipping,
    SettingsPage,
    Configured,
    Saving,
    Saved,
    Form,
    CheckPaused,
    CheckDraft,
    Copying,
    CheckingDuplicate,
    SelectingFirst,
    Expanded,
    Retrying,
    Keeping,
    Closing,
}

pub(super) struct Driver {
    captured: bool,
    overlap: Option<Instant>,
    pid: u32,
    phase: Phase,
    since: Instant,
}

impl Driver {
    pub(super) fn new(pid: u32) -> Self {
        Self {
            captured: false,
            overlap: None,
            pid,
            phase: Phase::Start,
            since: Instant::now(),
        }
    }

    fn transition(&mut self, next: Phase) {
        self.phase = next;
        self.since = Instant::now();
    }

    fn owns(&self, hwnd: HWND) -> bool {
        let mut pid = 0;
        // SAFETY: this only obtains the PID, even for an invalidated handle.
        !hwnd.is_null()
            && unsafe { GetWindowThreadProcessId(hwnd, &mut pid) } != 0
            && pid == self.pid
    }

    fn find(
        &self,
        parent: HWND,
        class: *const u16,
        mut accept: impl FnMut(HWND) -> bool,
    ) -> Option<HWND> {
        if !parent.is_null() && !self.owns(parent) {
            return None;
        }
        let mut hwnd = null_mut();
        for _ in 0..256 {
            // SAFETY: class is a static NUL-terminated string. Do not inspect
            // captions or send messages until ownership has been established.
            hwnd = unsafe { FindWindowExW(parent, hwnd, class, std::ptr::null()) };
            if hwnd.is_null() {
                break;
            }
            if self.owns(hwnd) && unsafe { IsWindowVisible(hwnd) } != 0 && accept(hwnd) {
                return Some(hwnd);
            }
        }
        None
    }

    fn text(&self, hwnd: HWND) -> Option<String> {
        if !self.owns(hwnd) {
            return None;
        }
        let mut buf = [0u16; 512];
        let mut len = 0;
        // SAFETY: USER32 marshals WM_GETTEXT across processes. The writable
        // buffer stays live during the bounded synchronous call.
        let ok = unsafe {
            SendMessageTimeoutW(
                hwnd,
                WM_GETTEXT,
                buf.len(),
                buf.as_mut_ptr() as isize,
                SMTO_BLOCK | SMTO_ABORTIFHUNG | SMTO_ERRORONEXIT,
                PING_TIMEOUT_MS,
                &mut len,
            )
        };
        if ok == 0 {
            return None;
        }
        Some(String::from_utf16_lossy(buf.get(..len)?))
    }

    fn visible_window(&mut self) -> Result<Option<(HWND, &'static str)>> {
        // No cached HWND survives a switch. A window can hide between the
        // two searches, so recheck before diagnosing simultaneous windows.
        let main = self.find(null_mut(), w!("BlinkCopy.Main"), |_| true);
        let progress = self.find(null_mut(), w!("BlinkCopy.Progress"), |_| true);
        let visible = |hwnd: &HWND| self.owns(*hwnd) && unsafe { IsWindowVisible(*hwnd) } != 0;
        let active = match (main.filter(visible), progress.filter(visible)) {
            (None, None) => None,
            (Some(h), None) => Some((h, MAIN)),
            (None, Some(h)) => Some((h, PROGRESS)),
            (Some(_), Some(_)) => {
                if self.overlap.get_or_insert_with(Instant::now).elapsed()
                    > Duration::from_millis(150)
                {
                    return Err("실행창과 진행창이 함께 표시됩니다.".into());
                }
                return Ok(None);
            }
        };
        self.overlap = None;
        Ok(active)
    }

    fn control(&self, owner: HWND, id: i32, expected: &str) -> Result<Option<HWND>> {
        Ok(self
            .visible_control(owner, id, expected)?
            .filter(|h| self.owns(*h) && unsafe { IsWindowEnabled(*h) } != 0))
    }

    fn visible_control(&self, owner: HWND, id: i32, expected: &str) -> Result<Option<HWND>> {
        if !self.owns(owner) {
            return Ok(None);
        }
        // SAFETY: GetDlgItem returns a borrowed HWND or null.
        let button = unsafe { GetDlgItem(owner, id) };
        if !self.owns(button) || unsafe { IsWindowVisible(button) == 0 } {
            return Ok(None);
        }
        let mut class = [0u16; 32];
        let len = unsafe { GetClassNameW(button, class.as_mut_ptr(), class.len() as i32) };
        if !String::from_utf16_lossy(&class[..len as usize]).eq_ignore_ascii_case(expected) {
            return Err(format!("GUI 컨트롤 형식 불일치 {id}").into());
        }
        Ok(Some(button))
    }

    fn click(&self, owner: HWND, id: i32, caption: Option<&str>) -> Result<bool> {
        let Some(button) = self.control(owner, id, "Button")? else {
            return Ok(false);
        };
        if caption.is_some_and(|s| self.text(button).as_deref() != Some(s)) {
            return Err(format!("버튼 식별자 또는 문구 불일치 {id}").into());
        }
        if !self.owns(owner) || !self.owns(button) || unsafe { GetDlgItem(owner, id) } != button {
            return Ok(false);
        }
        // SAFETY: no pointers are posted. Only the child process's own button
        // receives the event, without manipulating focus or system input.
        if unsafe { PostMessageW(button, BM_CLICK, 0, 0) } == 0 {
            return Err(io::Error::last_os_error().into());
        }
        Ok(true)
    }

    fn post_progress(&self, main: HWND, command: ProgressCommand) -> Result<()> {
        let (message, wp) = match command {
            ProgressCommand::Close => (WM_CLOSE, 0),
            ProgressCommand::NewJob => (WM_SYSCOMMAND, 0x1100),
            ProgressCommand::CancelSelection => (WM_SYSCOMMAND, 0x1110),
        };
        // Only the visible progress window of the spawned test process may
        // receive close or system-menu commands. Never send desktop input.
        if self.find(null_mut(), w!("BlinkCopy.Progress"), |h| h == main) != Some(main)
            || !self.owns(main)
            || unsafe { IsWindowEnabled(main) } == 0
        {
            return Err("시험 프로세스의 진행창을 확인하지 못했습니다.".into());
        }
        // SAFETY: the posted commands carry no pointers.
        if unsafe { PostMessageW(main, message, wp, 0) } == 0 {
            return Err(io::Error::last_os_error().into());
        }
        Ok(())
    }

    fn dialog(&self, main: HWND, message: &str, id: i32) -> Result<bool> {
        let Some(dialog) = self.find(null_mut(), w!("#32770"), |h| unsafe {
            GetWindow(h, GW_OWNER) == main
        }) else {
            return Ok(false);
        };
        // The static control may insert line breaks. Keep the entire expected
        // notice as our guard and never answer a different prompt.
        let compact = |s: &str| s.split_whitespace().collect::<String>();
        if self.text(dialog).as_deref() != Some("Blink Copy")
            || self
                .find(dialog, w!("Static"), |h| {
                    self.text(h).is_some_and(|s| {
                        if id == IDOK {
                            compact(&s) == compact(message)
                        } else {
                            s.contains(message)
                        }
                    })
                })
                .is_none()
        {
            return Ok(false);
        }
        if id == IDOK {
            // Dismiss only the positively identified save notice. Closing a
            // one-button message box does not depend on its command ID.
            if self.owns(dialog)
                && unsafe { GetWindow(dialog, GW_OWNER) } == main
                && unsafe { PostMessageW(dialog, WM_CLOSE, 0, 0) } != 0
            {
                return Ok(true);
            }
            return Ok(false);
        }
        self.click(dialog, id, None)
    }

    fn describe_dialogs(&self) {
        // Inspect only owned windows if a modal transition has timed out.
        let mut found = false;
        self.find(null_mut(), w!("#32770"), |dialog| {
            found = true;
            let owner = unsafe { GetWindow(dialog, GW_OWNER) };
            eprintln!(
                "GUI PID {}  대화상자 {:?}  소유 창 {:?}",
                self.pid,
                self.text(dialog),
                self.text(owner)
            );
            self.find(dialog, std::ptr::null(), |control| {
                let mut class = [0u16; 64];
                let n = unsafe { GetClassNameW(control, class.as_mut_ptr(), class.len() as i32) };
                eprintln!(
                    "  {}  ID {}  활성 {}  {:?}",
                    String::from_utf16_lossy(&class[..n as usize]),
                    unsafe { GetDlgCtrlID(control) },
                    unsafe { IsWindowEnabled(control) },
                    self.text(control)
                );
                false
            });
            false
        });
        if !found {
            eprintln!("GUI PID {}  표시된 #32770 대화상자 없음", self.pid);
        }
    }

    pub(super) fn tick(
        &mut self,
        data: &mut Fixture,
        start: Instant,
        stats: &mut Sample,
    ) -> Result<()> {
        use Phase::*;
        let copying = data.case.progress_capture()
            || (data.case.large() && matches!(self.phase, Start))
            || (data.case == Case::Queue && matches!(self.phase, Resuming));
        if !copying && self.since.elapsed() > Duration::from_secs(10) {
            if matches!(self.phase, Saving | Saved | DecliningClose | Confirming) {
                self.describe_dialogs();
            }
            return Err(format!("창 상태 전환 시간 초과 {:?}", self.phase).into());
        }
        let Some((main, class)) = self.visible_window()? else {
            return Ok(());
        };
        let elapsed = ms(start.elapsed());
        let visible = *stats.first_visible_ms.get_or_insert(elapsed);
        if !self.owns(main) {
            return Ok(());
        }
        let ping = Instant::now();
        // SAFETY: WM_NULL carries no data. Bound the synchronous wait even if
        // the UI has stopped consuming messages.
        let ok = unsafe {
            SendMessageTimeoutW(
                main,
                WM_NULL,
                0,
                0,
                SMTO_BLOCK | SMTO_ABORTIFHUNG | SMTO_ERRORONEXIT,
                PING_TIMEOUT_MS,
                null_mut(),
            )
        };
        let latency = ms(ping.elapsed());
        if ok == 0 {
            if self.owns(main) && unsafe { IsWindowVisible(main) } != 0 {
                stats.failed_pings += 1;
            }
            return Ok(());
        }
        stats.wm_null_ms.push(latency);
        let Some(title) = self.text(main) else {
            return Ok(());
        };
        let Some(state) = title.strip_suffix("  ·  Blink Copy") else {
            return Ok(());
        };
        if !self.owns(main) || unsafe { IsWindowVisible(main) } == 0 {
            return Ok(());
        }
        if matches!(state, "새 작업" | "설정") != (class == MAIN) {
            return Err(format!("창 종류와 표시 내용 불일치  {class}  {state}").into());
        }
        if stats.windows.last().copied() != Some(class) {
            stats.windows.push(class);
        }
        if stats.titles.last().map(String::as_str) != Some(state) {
            stats.titles.push(state.to_owned());
        }
        if data.case.extra() || matches!(data.case, Case::Duplicate | Case::Queue) {
            return self.extra(main, state, data, elapsed - visible, stats);
        }
        if data.case.progress_capture() {
            if state == "복사 중" && !self.captured {
                self.record_progress(main, data, elapsed, stats)?;
            }
            return Ok(());
        }
        if let Some(path) = &data.capture
            && !self.captured
        {
            if elapsed - visible < 250.
                || !matches!(
                    (data.case, state),
                    (Case::Home, "새 작업") | (Case::Skip, "중복 항목 확인")
                )
            {
                return Ok(());
            }
            super::capture::save(self.pid, main, path)?;
            self.captured = true;
        }
        match (data.case, self.phase, state) {
            (Case::Home, Start, "새 작업") if self.captured && self.owns(main) => {
                // SAFETY: the empty test window has no queued work.
                if unsafe { PostMessageW(main, WM_CLOSE, 0, 0) } == 0 {
                    return Err(io::Error::last_os_error().into());
                }
                self.transition(Closing);
            }
            (Case::Cancel, Start, "복사 중")
                if elapsed - visible >= 100. && stats.first_output_ms.is_some() =>
            {
                if self.click(main, PAUSE, Some("일시정지"))? {
                    self.transition(Pausing);
                }
            }
            (Case::Cancel, Pausing, "일시정지") => self.transition(Paused(Instant::now())),
            (Case::Cancel, Paused(t), "일시정지") if t.elapsed() >= Duration::from_millis(150) =>
            {
                let count = data.completed()?.files.len();
                self.transition(Stable(Instant::now(), count));
            }
            (Case::Cancel, Stable(t, n), "일시정지")
                if t.elapsed() >= Duration::from_millis(300) =>
            {
                if data.completed()?.files.len() != n {
                    return Err("일시정지 중 완료 파일 수가 바뀌었습니다.".into());
                }
                stats.paused_files = Some(n);
                self.post_progress(main, ProgressCommand::Close)?;
                self.transition(DecliningClose);
            }
            (Case::Cancel, DecliningClose, "일시정지") => {
                if self.dialog(main, CLOSE_PROMPT, IDNO)? {
                    self.transition(CheckDeclined);
                }
            }
            (Case::Cancel, CheckDeclined, "일시정지")
                if self.since.elapsed() >= Duration::from_millis(150)
                    && self.owns(main)
                    && unsafe { IsWindowEnabled(main) } != 0 =>
            {
                if Some(data.completed()?.files.len()) != stats.paused_files {
                    return Err("닫기 거절 후 일시정지 중인 작업이 진행됐습니다.".into());
                }
                if self.click(main, PAUSE, Some("재개"))? {
                    stats.paused_close_declined = true;
                    self.transition(Resuming);
                }
            }
            (Case::Cancel, Resuming, "복사 중") => {
                let count = data.completed()?.files.len();
                if Some(count) > stats.paused_files {
                    self.post_progress(main, ProgressCommand::Close)?;
                    stats.resumed_files = Some(count);
                    self.transition(Confirming);
                }
            }
            (Case::Cancel, Confirming, _) => {
                if self.dialog(main, CLOSE_PROMPT, IDYES)? {
                    stats.close_confirmed_at = Some(Instant::now());
                    self.transition(Closing);
                }
            }
            (Case::Skip, Start, "중복 항목 확인") => {
                if self.click(main, SKIP, Some("건너뛰기"))? {
                    self.transition(Skipping);
                }
            }
            (Case::Skip, Skipping, "완료 · 건너뛴 항목 있음")
            | (Case::Error, Start, "오류 발생")
                if self.click(main, CLOSE, Some("닫기"))? =>
            {
                self.transition(Closing)
            }
            _ => {}
        }
        Ok(())
    }

    pub(super) fn finish(&self, case: Case, stats: &Sample) -> Result<()> {
        if stats.failed_pings > 0 {
            return Err("WM_NULL 응답 시간 초과 또는 메시지 전송 실패".into());
        }
        let expected: &[&str] = match case {
            Case::Quiet => &[],
            Case::Home | Case::Settings => &[MAIN],
            Case::Batch | Case::Duplicate => &[MAIN, PROGRESS],
            Case::Queue => &[PROGRESS, MAIN, PROGRESS, MAIN, PROGRESS],
            _ => &[PROGRESS],
        };
        if stats.windows != expected {
            return Err(format!(
                "창 전환 순서 불일치  {:?}  예상 {expected:?}",
                stats.windows
            )
            .into());
        }
        if case.progress_capture() && !self.captured {
            return Err("복사 도중 기본 화면과 상세 화면을 모두 캡처하지 못했습니다.".into());
        }
        match case {
            Case::Quiet
                if stats.first_visible_ms.is_none()
                    && stats.lifetime_ms.is_some_and(|ms| ms < 500.) =>
            {
                Ok(())
            }
            Case::Complete | Case::Details
                if !stats.wm_null_ms.is_empty() && stats.titles.iter().any(|s| s == "복사 중") =>
            {
                Ok(())
            }
            Case::Home
            | Case::Cancel
            | Case::Skip
            | Case::Error
            | Case::Settings
            | Case::Batch
            | Case::Duplicate
            | Case::Queue
            | Case::Keep
            | Case::Retry
                if matches!(self.phase, Phase::Closing) =>
            {
                Ok(())
            }
            _ => Err(format!("기대한 창 동작을 확인하지 못했습니다. {:?}", self.phase).into()),
        }
    }
}
