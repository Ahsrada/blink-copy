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

const PING_TIMEOUT_MS: u32 = 250;
// See src/gui/native.rs. Require both the expected ID and caption before a click.
const SKIP: i32 = 135;
const PAUSE: i32 = 140;
const CANCEL: i32 = 141;
const CLOSE: i32 = 143;

#[derive(Debug, Clone, Copy)]
enum Phase {
    Start,
    Pausing,
    Paused(Instant),
    Stable(Instant, usize),
    Resuming,
    Confirming,
    Cancelling(Instant),
    Skipping,
    SettingsPage,
    Configured,
    Saving,
    Saved,
    Form,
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
    pid: u32,
    phase: Phase,
    since: Instant,
}

impl Driver {
    pub(super) fn new(pid: u32) -> Self {
        Self {
            captured: false,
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

    fn control(&self, owner: HWND, id: i32, expected: &str) -> Result<Option<HWND>> {
        if !self.owns(owner) {
            return Ok(None);
        }
        // SAFETY: GetDlgItem returns a borrowed HWND or null.
        let button = unsafe { GetDlgItem(owner, id) };
        if !self.owns(button)
            || unsafe { IsWindowVisible(button) == 0 || IsWindowEnabled(button) == 0 }
        {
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
        let copying = (data.case.large() && matches!(self.phase, Start))
            || (data.case == Case::Queue && matches!(self.phase, Resuming));
        if !copying && self.since.elapsed() > Duration::from_secs(10) {
            if matches!(self.phase, Saving | Saved | Confirming) {
                self.describe_dialogs();
            }
            return Err(format!("창 상태 전환 시간 초과 {:?}", self.phase).into());
        }
        let Some(main) = self.find(null_mut(), w!("BlinkCopy.Main"), |_| true) else {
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
            if self.owns(main) {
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
        if stats.titles.last().map(String::as_str) != Some(state) {
            stats.titles.push(state.to_owned());
        }
        if data.case.extra() || matches!(data.case, Case::Duplicate | Case::Queue) {
            return self.extra(main, state, data, elapsed - visible, stats);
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
                if self.click(main, PAUSE, Some("재개"))? {
                    self.transition(Resuming);
                }
            }
            (Case::Cancel, Resuming, "복사 중") => {
                let count = data.completed()?.files.len();
                if Some(count) > stats.paused_files
                    && self.click(main, CANCEL, Some("작업 취소"))?
                {
                    stats.resumed_files = Some(count);
                    self.transition(Confirming);
                }
            }
            (Case::Cancel, Confirming, _) => {
                if self.dialog(main, "선택한 작업을 취소할까요?", IDYES)? {
                    self.transition(Cancelling(Instant::now()));
                }
            }
            (Case::Cancel, Cancelling(t), "취소됨") => {
                stats.cancel_to_stopped_ms.get_or_insert(ms(t.elapsed()));
                if self.click(main, CLOSE, Some("닫기"))? {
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
        match case {
            Case::Quiet
                if stats.first_visible_ms.is_none()
                    && stats.lifetime_ms.is_some_and(|ms| ms < 500.) =>
            {
                Ok(())
            }
            Case::Complete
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
