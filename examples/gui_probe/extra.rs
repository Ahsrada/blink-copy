//! Optional functional checks, kept out of the timed "all" comparisons.
use super::*;

const JOB_LIST: i32 = 102;
const SETTINGS: i32 = 103;
const SOURCES: i32 = 105;
const DEST: i32 = 111;
const OP: i32 = 113;
const START: i32 = 115;
const JOBS: i32 = 116;
const COUNT: i32 = 119;
const KEEP: i32 = 134;
const REPLACE: i32 = 136;
const ERROR: i32 = 137;
const RETRY: i32 = 142;
const VERIFY: i32 = 144;
const THEME: i32 = 147;
const BACK: i32 = 154;
const SAVE: i32 = 155;

impl Driver {
    fn item(&self, main: HWND, id: i32, class: &str) -> Result<HWND> {
        self.control(main, id, class)?
            .ok_or_else(|| format!("컨트롤 확인 실패 {id}").into())
    }

    // Messages below WM_USER are marshalled by USER32. No remote memory,
    // simulated input, clipboard or desktop-wide event is used.
    fn send(&self, hwnd: HWND, message: u32, wp: usize, lp: isize) -> Result<usize> {
        let mut result = 0;
        if !self.owns(hwnd) {
            return Err("시험 프로세스 소유 창이 아닙니다.".into());
        }
        // SAFETY: Only synchronous standard control messages. WM_SETTEXT's
        // NUL-terminated buffer is owned by the caller through this call.
        if unsafe {
            SendMessageTimeoutW(
                hwnd,
                message,
                wp,
                lp,
                SMTO_BLOCK | SMTO_ABORTIFHUNG | SMTO_ERRORONEXIT,
                PING_TIMEOUT_MS,
                &mut result,
            )
        } == 0
        {
            return Err(io::Error::last_os_error().into());
        }
        Ok(result)
    }

    fn preferences(&self, main: HWND) -> Result<(usize, usize)> {
        let theme = self.item(main, THEME, "ComboBox")?;
        let verify = self.item(main, VERIFY, "Button")?;
        Ok((
            self.send(theme, CB_GETCURSEL, 0, 0)?,
            self.send(verify, BM_GETCHECK, 0, 0)?,
        ))
    }

    fn edit(&self, main: HWND, id: i32, text: &str) -> Result<()> {
        let field = self.item(main, id, "Edit")?;
        let value: Vec<_> = text.encode_utf16().chain([0]).collect();
        if self.text(field).as_deref() != Some("")
            || value.len() > 512
            || self.send(field, WM_SETTEXT, 0, value.as_ptr() as isize)? == 0
            || self.text(field).as_deref() != Some(text)
        {
            return Err(format!("시험 입력란 검증 실패 {id}").into());
        }
        Ok(())
    }

    fn capture_extra(&mut self, main: HWND, data: &Fixture) -> Result<()> {
        if !self.captured {
            let path = data.capture.as_deref().ok_or("화면 기록 경로 누락")?;
            super::super::capture::save(self.pid, main, path)?;
            self.captured = true;
        }
        Ok(())
    }

    fn selected_job(&self, main: HWND, index: usize) -> Result<HWND> {
        let selector = self.item(main, JOBS, "ComboBox")?;
        if self.send(selector, CB_GETCOUNT, 0, 0)? != 2
            || self.send(selector, CB_GETCURSEL, 0, 0)? != index
        {
            return Err(
                format!("작업 두 개 중 {}번 작업이 선택되지 않았습니다.", index + 1).into(),
            );
        }
        Ok(selector)
    }

    fn queue(&mut self, main: HWND, state: &str, data: &Fixture, stats: &mut Sample) -> Result<()> {
        use Phase::*;
        let settled = self.since.elapsed() >= Duration::from_millis(200);
        match (self.phase, state) {
            (Start, "복사 중")
                if stats.first_output_ms.is_some()
                    && self.click(main, PAUSE, Some("일시정지"))? =>
            {
                self.transition(Pausing)
            }
            (Pausing, "일시정지") => self.transition(Paused(Instant::now())),
            (Paused(_), "일시정지") if settled => {
                stats.paused_files = Some(data.completed()?.files.len());
                self.post_progress(main, ProgressCommand::NewJob)?;
                self.transition(Form);
            }
            (CheckPaused, "일시정지") if settled => {
                self.post_progress(main, ProgressCommand::NewJob)?;
                self.transition(CheckDraft);
            }
            (CheckDraft, "새 작업") if settled => {
                if self.text(self.item(main, SOURCES, "Edit")?).as_deref()
                    != Some(data.batch_input()?.as_str())
                    || self.text(self.item(main, DEST, "Edit")?).as_deref()
                        != data.destination.to_str()
                    || self.send(self.item(main, OP, "ComboBox")?, CB_GETCURSEL, 0, 0)? != 0
                {
                    return Err("진행 창을 거친 후 새 작업의 입력값이 달라졌습니다.".into());
                }
                if self.click(main, START, Some("복사 시작"))? {
                    self.transition(Copying);
                }
            }
            (Copying, "대기 중") if settled => {
                self.selected_job(main, 1)?;
                let graph = self.item(main, GRAPH, "Static")?;
                if self.text(graph).as_deref().and_then(|s| s.lines().next()) != Some("대기 중")
                {
                    return Err("두 번째 작업의 그래프에 대기 중 표시가 없습니다.".into());
                }
                data.check_queue_target()?;
                self.post_progress(main, ProgressCommand::CancelSelection)?;
                self.transition(Confirming);
            }
            // Answer only a cancellation prompt that identifies the queued
            // second copy. Never confirm a general cancellation of both jobs.
            (Confirming, "대기 중")
                if self.dialog(main, "2    복사    대기 중    00000.bin", IDYES)? =>
            {
                self.transition(Cancelling(Instant::now()))
            }
            (Cancelling(t), "취소됨") => {
                stats.cancel_to_stopped_ms = Some(ms(t.elapsed()));
                data.check_queue_target()?;
                let jobs = self.selected_job(main, 1)?;
                if self.send(jobs, CB_SETCURSEL, 0, 0)? != 0 {
                    return Err("첫 작업으로 돌아갈 수 없습니다.".into());
                }
                self.send(
                    main,
                    WM_COMMAND,
                    ((CBN_SELCHANGE as usize) << 16) | JOBS as usize,
                    jobs as isize,
                )?;
                self.transition(SelectingFirst);
            }
            (SelectingFirst, "일시정지") if settled => {
                self.selected_job(main, 0)?;
                if Some(data.completed()?.files.len()) != stats.paused_files {
                    return Err("두 번째 작업 대기·취소 중 첫 작업이 진행됐습니다.".into());
                }
                if self.click(main, PAUSE, Some("재개"))? {
                    self.transition(Resuming);
                }
            }
            (Resuming, "완료") => {
                self.selected_job(main, 0)?;
                let n = data.completed()?.files.len();
                if Some(n) <= stats.paused_files {
                    return Err("재개 후 첫 작업의 진행을 확인하지 못했습니다.".into());
                }
                stats.resumed_files = Some(n);
                if self.click(main, CLOSE, Some("닫기"))? {
                    self.transition(Closing);
                }
            }
            _ => {}
        }
        Ok(())
    }

    pub(super) fn extra(
        &mut self,
        main: HWND,
        state: &str,
        data: &mut Fixture,
        visible_ms: f64,
        stats: &mut Sample,
    ) -> Result<()> {
        use Phase::*;
        let settled = self.since.elapsed() >= Duration::from_millis(200);
        match (data.case, self.phase, state) {
            (Case::Settings | Case::Batch, Start, "새 작업")
                if self.click(main, SETTINGS, Some("설정"))? =>
            {
                self.transition(SettingsPage);
            }
            (Case::Settings, SettingsPage, "설정") if settled => {
                if self.preferences(main)? != (0, 0) {
                    return Err("빈 설정 폴더의 기본값이 아닙니다.".into());
                }
                let theme = self.item(main, THEME, "ComboBox")?;
                if self.send(theme, CB_SETCURSEL, 1, 0)? != 1 {
                    return Err("밝은 테마 선택 실패".into());
                }
                // CB_SETCURSEL does not itself generate a selection notification.
                self.send(
                    main,
                    WM_COMMAND,
                    ((CBN_SELCHANGE as usize) << 16) | THEME as usize,
                    theme as isize,
                )?;
                if !self.click(main, VERIFY, Some("복사 후 파일 내용 검증"))? {
                    return Err("검증 선택 실패".into());
                }
                self.transition(Configured);
            }
            (Case::Settings, Configured, "설정")
                if settled && self.preferences(main)? == (1, 1) =>
            {
                self.capture_extra(main, data)?;
                if self.click(main, SAVE, Some("설정 저장"))? {
                    self.transition(Saving);
                }
            }
            (Case::Settings, Saving, "설정")
                if self.dialog(
                    main,
                    "다음 실행에 사용할 검증 옵션과 테마를 저장했습니다.",
                    IDOK,
                )? =>
            {
                self.transition(Saved);
            }
            (Case::Settings, Saved, "설정")
                if self.owns(main) && unsafe { IsWindowEnabled(main) } != 0 =>
            {
                // No files were submitted to this window.
                if unsafe { PostMessageW(main, WM_CLOSE, 0, 0) } == 0 {
                    return Err(io::Error::last_os_error().into());
                }
                self.transition(Closing);
            }
            (Case::Batch, SettingsPage, "설정") if settled => {
                if self.preferences(main)? != (1, 1) {
                    return Err("다시 실행한 창에서 테마·검증 설정 복원 실패".into());
                }
                if self.click(main, BACK, Some("돌아가기"))? {
                    self.transition(Form);
                }
            }
            (Case::Batch | Case::Queue, Form, "새 작업") | (Case::Duplicate, Start, "새 작업")
                if settled =>
            {
                self.edit(main, SOURCES, &data.batch_input()?)?;
                self.edit(
                    main,
                    DEST,
                    data.destination.to_str().ok_or("대상 인코딩 오류")?,
                )?;
                if data.case == Case::Queue {
                    if !self.click(main, JOB_LIST, Some("작업 목록"))? {
                        return Err("새 작업에서 진행 창으로 돌아갈 수 없습니다.".into());
                    }
                    self.transition(CheckPaused);
                    return Ok(());
                }
                if self.send(self.item(main, OP, "ComboBox")?, CB_GETCURSEL, 0, 0)? != 0
                    || !self.click(main, START, Some("복사 시작"))?
                {
                    return Err("복사 모드를 확인할 수 없습니다.".into());
                }
                self.transition(Copying);
            }
            (Case::Queue, _, _) => self.queue(main, state, data, stats)?,
            (Case::Duplicate, Copying, "중복 항목 확인") => {
                self.transition(CheckingDuplicate)
            }
            (Case::Duplicate, CheckingDuplicate, "중복 항목 확인") if settled => {
                let source = self
                    .text(self.item(main, SOURCE_PATH, "Edit")?)
                    .ok_or("중복 원본 경로 확인 실패")?;
                let target = self
                    .text(self.item(main, TARGET_PATH, "Edit")?)
                    .ok_or("중복 대상 경로 확인 실패")?;
                data.verify_conflict(&source, &target)?;
                // control() rejects disabled buttons. Require this exact visible
                // button to exist, so hiding or removing it cannot pass the test.
                let replace = self
                    .find(main, w!("Button"), |h| unsafe {
                        GetDlgCtrlID(h) == REPLACE
                    })
                    .ok_or("덮어쓰기 버튼이 보이지 않습니다.")?;
                if self.text(replace).as_deref() != Some("덮어쓰기")
                    || !self.owns(replace)
                    || !self.owns(main)
                    || unsafe { IsWindowEnabled(main) } == 0
                {
                    return Err("중복 확인 창 또는 덮어쓰기 버튼 식별 실패".into());
                }
                // SAFETY: this is the visible button on the probe's child process.
                let disabled = unsafe { IsWindowEnabled(replace) } == 0;
                stats.overwrite_disabled = Some(disabled);
                if !disabled {
                    return Err("먼저 복사한 파일에 덮어쓰기가 허용되었습니다.".into());
                }
                if self.click(main, KEEP, Some("둘 다 유지"))? {
                    self.transition(Keeping);
                }
            }
            (Case::Duplicate, Keeping, "완료") if settled => {
                let count = self.item(main, COUNT, "Static")?;
                if !self.text(count).is_some_and(|s| s.contains("2 / 2개 완료")) {
                    return Err("동명 파일 2개가 모두 완료되지 않았습니다.".into());
                }
                if self.click(main, CLOSE, Some("닫기"))? {
                    self.transition(Closing);
                }
            }
            (Case::Batch, Copying, "완료") if self.click(main, DETAILS, Some("상세 보기"))? =>
            {
                self.transition(Expanded);
            }
            (Case::Batch, Expanded, "완료") if settled => {
                let count = self.item(main, COUNT, "Static")?;
                let timing = self.item(main, TIMING, "Static")?;
                if !self.text(count).is_some_and(|s| s.contains("2 / 2개 완료"))
                    || !self.text(timing).is_some_and(|s| s.contains("검증 켜짐"))
                {
                    return Err("다중 파일의 검증 복사 상세 상태 불일치".into());
                }
                self.capture_extra(main, data)?;
                if self.click(main, CLOSE, Some("닫기"))? {
                    self.transition(Closing);
                }
            }
            (Case::Keep, Start, "중복 항목 확인") if visible_ms >= 250. => {
                self.capture_extra(main, data)?;
                if self.click(main, KEEP, Some("둘 다 유지"))? {
                    self.transition(Keeping);
                }
            }
            (Case::Keep, Keeping, "완료") => self.transition(Closing),
            (Case::Retry, Start, "오류 발생") if visible_ms >= 250. => {
                let error = self.item(main, ERROR, "Edit")?;
                if !self.text(error).is_some_and(|s| s.contains("00000.bin"))
                    || std::fs::read_dir(&data.destination)?.next().is_some()
                {
                    return Err("잠금 오류의 대상과 실패 원본 확인 실패".into());
                }
                self.capture_extra(main, data)?;
                data.unlock();
                if self.click(main, RETRY, Some("실패 항목 재시도"))? {
                    self.transition(Retrying);
                }
            }
            (Case::Retry, Retrying, "완료") if settled => {
                if self.send(self.item(main, JOBS, "ComboBox")?, CB_GETCURSEL, 0, 0)? != 1 {
                    return Err("재시도 후 두 번째 작업 완료를 확인하지 못했습니다.".into());
                }
                if self.click(main, CLOSE, Some("닫기"))? {
                    self.transition(Closing);
                }
            }
            _ => {}
        }
        Ok(())
    }
}
