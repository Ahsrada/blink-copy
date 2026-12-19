//! Native progress window. Only this thread touches HWNDs. Queue's worker owns
//! the transfer and observes pause, cancel and individual conflict replies.
mod changes;
mod dialogs;
mod history;
mod native;
mod updater;
mod view;

use crate::{
    clipboard::{self, ClipboardAction},
    jobs::{JobId, Queue, Snapshot, Status},
    transfer::{Decision, Operation as Op, Policy, Request},
};
pub(crate) use dialogs::pick_folder;
use native::{Event, Id, Window, confirm, notice};
use std::{
    ffi::OsString,
    io,
    os::windows::ffi::OsStrExt,
    path::{Path, PathBuf},
    ptr::{null, null_mut},
    time::{Duration, Instant},
};
use windows_sys::{
    Win32::{
        Foundation::HWND,
        UI::{
            Input::KeyboardAndMouse::VK_ESCAPE,
            WindowsAndMessaging::{
                DispatchMessageW, GetMessageW, IsDialogMessageW, IsIconic, MSG, TranslateMessage,
                WM_KEYDOWN, WM_TIMER,
            },
        },
    },
    core::w,
};

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain([0]).collect()
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Page {
    New,
    Jobs,
    Settings,
}

struct App {
    ui: Window,
    queue: Queue,
    updater: updater::Updater,
    history: history::History,
    page: Page,
    previous: Page,
    selected: JobId,
    // Job requests never change. Only rebuild the selector on a state change.
    listed: Vec<&'static str>,
    expanded: bool,
    // Never reply to a newer prompt with an action from the previous one.
    prompt: Option<(JobId, u64)>,
    standalone: bool,
    completed_at: Option<Instant>,
    closing: Option<Vec<JobId>>,
    polling: bool,
    focus: Option<Id>,
    truncated: bool,
    // A cut operation only authorizes the exact list read from the clipboard.
    cut_input: Option<Vec<u16>>,
}

const COMPLETION_SHOWN: Duration = Duration::from_millis(700);

fn clean_success(s: &Snapshot) -> bool {
    s.status == Status::Completed && s.skipped == 0 && s.failed == 0 && s.error.is_none()
}

pub(crate) fn confirm_move(request: &Request) -> bool {
    native::set_dpi_awareness();
    confirm(null_mut(), &view::move_prompt(request))
}

pub(crate) fn update_probe() -> io::Result<()> {
    native::set_dpi_awareness();
    let settings = crate::preferences::load()?;
    Window::new(settings.theme).map(drop)
}

fn form_operation(selection: usize, cut: Option<&[u16]>, input: &[u16]) -> io::Result<Op> {
    match selection {
        0 => Ok(Op::Copy),
        1 if cut.is_some_and(|original| original != input) => Err(io::Error::other(
            "잘라낸 목록이 수정되어 작업을 시작하지 않았습니다.\n원본을 확인하고 이동하려면 ‘이동’을 다시 선택하세요.",
        )),
        1 => Ok(Op::Move),
        _ => Err(io::Error::other("복사 또는 이동을 선택하세요.")),
    }
}

pub(crate) fn run(initial: Option<Request>) -> io::Result<()> {
    native::set_dpi_awareness();
    // A malformed preference file must never silently switch off verification.
    let settings = crate::preferences::load().map_err(|error| {
        io::Error::new(
            error.kind(),
            format!("저장된 설정을 읽을 수 없어 작업을 시작하지 않았습니다.\n{error}"),
        )
    })?;
    let mut queue = Queue::new(|| {
        let mut changes = changes::Changes::default();
        move |event: crate::transfer::Change<'_>| changes.notify(event)
    })?;
    let verify = settings.verify || initial.as_ref().is_some_and(|r| r.verify);
    let standalone = initial.is_none();
    if standalone {
        let _ = crate::default_copy::recover();
    }
    let mut history = history::History::default();
    let selected = if let Some(mut request) = initial {
        request.verify = verify;
        let start = Instant::now();
        let id = queue.enqueue(request);
        // The local GUI probe measures admission separately from window display.
        if std::env::var_os("BLINK_COPY_GUI_PROBE").as_deref() == Some(std::ffi::OsStr::new("1")) {
            use std::io::Write;
            let mut ticks = 0i64;
            if unsafe {
                windows_sys::Win32::System::Performance::QueryPerformanceCounter(&mut ticks)
            } != 0
            {
                let _ = writeln!(std::io::stdout(), "BLINK_COPY_ACCEPTED {ticks}");
            }
        }
        // Don't even create child windows for a short successful shell request.
        loop {
            let Some(s) = queue.snapshot(id) else {
                return Err(io::Error::other("작업 접수 실패"));
            };
            if clean_success(&s) && s.elapsed < Duration::from_millis(500) {
                return Ok(());
            }
            history.update(std::slice::from_ref(&s), id);
            if s.status.is_finished()
                || s.conflict.is_some()
                || s.download.is_some()
                || start.elapsed() >= Duration::from_millis(500)
            {
                break;
            }
            std::thread::sleep(Duration::from_millis(15));
        }
        id
    } else {
        0
    };
    let ui = Window::new(settings.theme)?;
    ui.check(Id::Verify, verify);
    let mut app = App {
        ui,
        queue,
        updater: updater::Updater::default(),
        history,
        selected,
        standalone,
        listed: Vec::new(),
        previous: Page::New,
        page: if standalone { Page::New } else { Page::Jobs },
        expanded: false,
        prompt: None,
        completed_at: None,
        closing: None,
        polling: false,
        focus: Some(if standalone {
            Id::Sources
        } else {
            Id::Selector
        }),
        truncated: false,
        cut_input: None,
    };
    app.refresh()?;
    app.messages()
}

impl App {
    fn messages(&mut self) -> io::Result<()> {
        let mut msg = MSG::default();
        loop {
            match unsafe { GetMessageW(&mut msg, null_mut(), 0, 0) } {
                -1 => return Err(io::Error::last_os_error()),
                0 => return Ok(()),
                _ => {}
            }
            let mut update = msg.message == WM_TIMER && msg.wParam == native::TICK && self.polling;
            if let Some(shortcut) = self.ui.key(&msg) {
                // Ignore auto-repeat for operations such as Start and Cancel.
                if let native::Shortcut::Command(id) = shortcut
                    && msg.lParam & (1 << 30) == 0
                {
                    self.dispatch(id);
                }
                update = true;
            } else if msg.message == WM_KEYDOWN
                && msg.wParam == VK_ESCAPE as usize
                && ![Id::Selector, Id::Operation, Id::Theme]
                    .into_iter()
                    .any(|id| self.ui.open_combo(id))
            {
                if self.page == Page::Settings {
                    self.dispatch(Id::Back);
                } else if self.page == Page::New && self.selected != 0 {
                    self.dispatch(Id::Jobs);
                } else {
                    self.close();
                }
                update = true;
            } else {
                // IsDialogMessage implements Tab/Shift+Tab and button navigation.
                unsafe {
                    if IsDialogMessageW(self.ui.hwnd, &msg) == 0 {
                        TranslateMessage(&msg);
                        DispatchMessageW(&msg);
                    }
                }
            }
            while let Some(event) = native::next_event() {
                update = true;
                match event {
                    Event::Close(hwnd) if self.ui.hwnd == hwnd => self.close(),
                    Event::Close(_) => {}
                    Event::Menu(hwnd, id) if self.page == Page::Jobs && self.ui.hwnd == hwnd => {
                        self.dispatch(id)
                    }
                    Event::Menu(_, _) => {}
                    Event::Command(hwnd, code) => {
                        if let Some(id) = self.ui.command(hwnd, code) {
                            self.dispatch(id);
                        }
                    }
                    Event::Drop(paths) if self.closing.is_none() => {
                        if let Err(e) = paths.and_then(|p| self.fill(&p, Some(Op::Copy))) {
                            notice(self.ui.hwnd, &e.to_string(), true);
                        }
                    }
                    Event::Drop(_) => {}
                    Event::Theme => self.ui.apply_theme(),
                    Event::TaskbarCreated(hwnd) => self.ui.taskbar_created(hwnd),
                    Event::Rescale => {}
                }
            }
            if update && self.refresh()? {
                return Ok(());
            }
        }
    }

    fn close(&mut self) {
        if self.closing.is_some() {
            return;
        }
        let jobs = self.queue.snapshots();
        if jobs.iter().any(|s| !s.status.is_finished()) {
            let question = if jobs.len() == 1 {
                "작업을 취소하고 창을 닫을까요?"
            } else {
                "처리 중인 작업과 대기 중인 작업을 모두 취소하고 닫을까요?"
            };
            if !confirm(
                self.ui.hwnd,
                &format!("{question}\n이미 완료한 복사·이동과 덮어쓰기는 되돌리지 않습니다."),
            ) {
                return;
            }
            // Cancel from the tail so the worker cannot start another queued job.
            for s in jobs.iter().rev() {
                self.queue.cancel(s.id);
            }
        }
        self.updater.leave();
        self.closing = Some(
            jobs.iter()
                .filter(|s| !s.status.is_finished())
                .map(|s| s.id)
                .collect(),
        );
    }

    fn go(&mut self, page: Page) {
        if self.page == Page::Settings {
            self.updater.leave();
        }
        self.standalone = true;
        if self.completed_at.take().is_some() {
            self.ui.refresh_every(125);
        }
        self.page = page;
        self.focus = Some(match page {
            Page::New => Id::Sources,
            Page::Jobs => Id::Selector,
            Page::Settings => Id::Verify,
        });
    }

    fn fill(&mut self, paths: &[PathBuf], replace: Option<Op>) -> io::Result<()> {
        if paths.is_empty() {
            return Ok(());
        }
        let mut text = self.ui.input(Id::Sources)?;
        let added = dialogs::encode_paths(paths)?;
        if let Some(operation) = replace {
            if !text.is_empty()
                && !confirm(self.ui.hwnd, "작성 중인 원본 목록을 새 선택으로 바꿀까요?")
            {
                return Ok(());
            }
            let cut_input = (operation == Op::Move).then(|| added.clone());
            self.ui.set_input(Id::Sources, added)?;
            self.cut_input = cut_input;
            self.ui
                .select(Id::Operation, usize::from(operation == Op::Move));
        } else {
            if self.cut_input.is_some()
                && self.ui.selection(Id::Operation) == 1
                && !confirm(
                    self.ui.hwnd,
                    "잘라낸 목록에 항목을 추가하면 작업이 ‘복사’로 바뀝니다.\n추가할까요?",
                )
            {
                return Ok(());
            }
            if !text.is_empty() {
                text.extend([13, 10]);
            }
            text.extend(added);
            self.ui.set_input(Id::Sources, text)?;
            if self.cut_input.take().is_some() {
                self.ui.select(Id::Operation, 0);
            }
        }
        self.go(Page::New);
        self.focus = Some(Id::Destination);
        Ok(())
    }

    fn start(&mut self) -> io::Result<()> {
        if self.truncated {
            return Err(io::Error::other(
                "입력이 잘렸습니다. 목록을 비우고 경로를 다시 확인하세요.",
            ));
        }
        let input = self.ui.input(Id::Sources)?;
        let operation = form_operation(
            self.ui.selection(Id::Operation),
            self.cut_input.as_deref(),
            &input,
        )
        .inspect_err(|_| {
            self.ui.select(Id::Operation, 0);
            self.cut_input = None;
        })?;
        let req = Request {
            sources: dialogs::sources(&input)?,
            destination: dialogs::path(&self.ui.input(Id::Destination)?)?,
            operation,
            policy: Policy::Ask,
            verify: self.ui.checked(Id::Verify),
        };
        if operation == Op::Move && !confirm(self.ui.hwnd, &view::move_prompt(&req)) {
            return Ok(());
        }
        self.cut_input = None;
        self.selected = self.queue.enqueue(req);
        self.go(Page::Jobs);
        self.ui.select(Id::Operation, 0);
        self.ui.set_input(Id::Sources, Vec::new())
    }

    fn decide(&mut self, action: Policy) -> io::Result<()> {
        let Some((id, token)) = self.prompt else {
            return Ok(());
        };
        let Some((current, c)) = self.queue.snapshot(id).and_then(|s| s.conflict) else {
            return Ok(());
        };
        if id != self.selected || token != current {
            return Ok(());
        }
        let all = self.ui.checked(Id::All);
        if action == Policy::Overwrite {
            if c.protected.is_some() || c.source_dir != c.target_dir {
                return Ok(());
            }
            let text = if all {
                "이 작업의 남은 중복 파일을 모두 덮어쓰고 같은 이름의 폴더를 병합할까요?\n덮어쓴 파일은 실행 취소로 복구할 수 없습니다."
            } else if c.source_dir {
                "대상 폴더에 원본 항목을 병합할까요?\n같은 이름의 하위 항목은 다시 확인합니다."
            } else {
                "기존 파일을 덮어쓸까요?\n덮어쓴 파일은 실행 취소로 복구할 수 없습니다."
            };
            if !confirm(self.ui.hwnd, text) {
                return Ok(());
            }
        }
        self.prompt = None;
        if !self.queue.decide(id, token, Decision { action, all }) {
            return Err(io::Error::other(
                "중복 항목 상태가 변경되었습니다. 다시 확인하세요.",
            ));
        }
        Ok(())
    }

    fn dispatch(&mut self, id: Id) {
        if self.closing.is_none()
            && let Err(e) = self.action(id)
        {
            notice(self.ui.hwnd, &e.to_string(), true);
        }
    }

    // Explorer registration belongs to this installation and user. Do not
    // restore it from settings.toml or query the registry on every timer tick.
    fn sync_default_copy(&mut self) {
        let state = crate::default_copy::enabled().map_err(|error| error.kind());
        if let Ok(enabled) = state {
            self.ui.check(Id::DefaultCopy, enabled);
        }
        view::default_copy_status(&mut self.ui, state, crate::default_copy::available());
    }

    fn action(&mut self, id: Id) -> io::Result<()> {
        use Id::*;
        let owner = self.ui.hwnd;
        match id {
            NewJob => self.go(Page::New),
            Jobs | WaitingJob if self.selected != 0 => {
                if let Some(waiting) = self
                    .queue
                    .snapshots()
                    .into_iter()
                    .find(|s| s.conflict.is_some())
                {
                    self.selected = waiting.id;
                }
                self.go(Page::Jobs)
            }
            Settings if self.page != Page::Settings => {
                self.previous = self.page;
                let _ = crate::default_copy::recover();
                self.sync_default_copy();
                self.go(Page::Settings);
            }
            Back if self.page == Page::Settings => self.go(self.previous),
            Update if self.page == Page::Settings => {
                let busy = self
                    .queue
                    .snapshots()
                    .iter()
                    .any(|s| !s.status.is_finished());
                self.updater.click(busy)?;
            }
            Theme => self.ui.apply_theme(),
            Save if self.page == Page::Settings => {
                crate::preferences::save(crate::preferences::Settings {
                    theme: self.ui.selection(Theme),
                    verify: self.ui.checked(Verify),
                })?;
                notice(
                    owner,
                    "다음 실행에 사용할 검증 옵션과 테마를 저장했습니다.",
                    false,
                );
            }
            DefaultCopy if self.page == Page::Settings => {
                // BS_AUTOCHECKBOX changes the check before BN_CLICKED. Revert
                // on failure even when the subsequent status read also fails.
                let enable = self.ui.checked(DefaultCopy);
                let result = crate::default_copy::set_enabled(enable);
                if result.is_err() {
                    self.ui.check(DefaultCopy, !enable);
                }
                self.sync_default_copy();
                result?;
            }
            AddFiles => self.fill(&dialogs::files(owner, false)?, None)?,
            AddFolder => {
                if let Some(folder) = pick_folder(owner)? {
                    self.fill(&[folder], None)?;
                }
            }
            Browse => {
                if let Some(folder) = pick_folder(owner)? {
                    self.ui
                        .set_input(Destination, dialogs::encode_paths(&[folder])?)?;
                }
            }
            Paste => {
                let (action, paths) = clipboard::selection()?;
                self.fill(
                    &paths,
                    Some(if action == ClipboardAction::Move {
                        Op::Move
                    } else {
                        Op::Copy
                    }),
                )?;
            }
            Sources | Destination => {
                self.truncated = true;
                notice(
                    owner,
                    "입력할 수 있는 경로 길이를 초과했습니다. 목록을 비우고 다시 입력하세요.",
                    true,
                );
            }
            Clear => {
                self.ui.set_input(Sources, Vec::new())?;
                self.cut_input = None;
                if self.truncated {
                    self.ui.set_input(Destination, Vec::new())?;
                }
                self.truncated = false;
                self.ui.select(Operation, 0);
            }
            Start if self.page == Page::New => self.start()?,
            Selector => {
                let index = self.ui.selection(Selector);
                if index < self.listed.len() {
                    self.selected = index as JobId + 1;
                }
            }
            Details if self.page == Page::Jobs => self.expanded = !self.expanded,
            Pause if self.page == Page::Jobs => {
                if let Some(s) = self.queue.snapshot(self.selected) {
                    self.queue.set_paused(s.id, s.status != Status::Paused);
                }
            }
            Cancel if self.page == Page::Jobs && self.listed.len() > 1 => {
                if let Some(s) = self.queue.snapshot(self.selected)
                    && !s.status.is_finished()
                    && s.status != Status::Cancelling
                    && confirm(
                        owner,
                        &format!(
                            "선택한 작업을 취소할까요?\n{}\n\n이미 완료한 복사·이동과 덮어쓰기는 되돌리지 않습니다.",
                            view::label(&s)
                        ),
                    )
                {
                    self.queue.cancel(s.id);
                }
            }
            Keep => self.decide(Policy::KeepBoth)?,
            Skip => self.decide(Policy::Skip)?,
            Replace => self.decide(Policy::Overwrite)?,
            Retry => {
                self.selected = self.queue.retry(self.selected)?;
                self.go(Page::Jobs);
            }
            History => {
                self.standalone = true;
                if let Some(path) = dialogs::files(owner, true)?.first() {
                    self.queue.save_history(path)?;
                    notice(owner, "종료된 작업의 이력을 저장했습니다.", false);
                }
            }
            Close => self.close(),
            _ => {}
        }
        Ok(())
    }

    // Refresh at most once per timer tick or user command, never per file.
    fn refresh(&mut self) -> io::Result<bool> {
        let snapshots = self.queue.snapshots();
        let busy = snapshots.iter().any(|s| !s.status.is_finished());
        match self.updater.poll(busy) {
            Ok(true) => return Ok(true),
            Ok(false) => {}
            Err(e) => notice(self.ui.hwnd, &e.to_string(), true),
        }
        if let Some(pending) = &self.closing
            && !busy
            && !self.updater.working()
        {
            // If cancelling exposed a cleanup error, leave the paths and cause
            // on screen instead of silently dismissing the failed operation.
            let Some(failed) = snapshots
                .iter()
                .find(|s| s.status == Status::Failed && pending.contains(&s.id))
            else {
                return Ok(true);
            };
            self.closing = None;
            self.selected = failed.id;
            self.go(Page::Jobs);
        }
        if !self.standalone && snapshots.first().is_some_and(clean_success) {
            let full_at = self.completed_at.get_or_insert_with(|| {
                self.ui.refresh_every(15);
                Instant::now()
            });
            if !self.ui.bar_settled() {
                *full_at = Instant::now();
            } else if full_at.elapsed() >= COMPLETION_SHOWN {
                return Ok(true);
            }
        }
        self.polling = self.completed_at.is_some() || busy || self.updater.working();
        self.history.update(&snapshots, self.selected);
        self.ui.activate(self.page == Page::Jobs);
        let selected = snapshots.iter().find(|s| s.id == self.selected);
        let active = snapshots
            .iter()
            .find(|s| matches!(s.status, Status::Running | Status::Cancelling))
            .or_else(|| snapshots.iter().find(|s| !s.status.is_finished()))
            .or(selected.filter(|_| self.page == Page::Jobs));
        self.ui.taskbar_progress(active);
        if unsafe { IsIconic(self.ui.hwnd) } != 0 {
            self.polling = true;
            return Ok(false);
        }
        self.ui.update_dpi()?;
        view::header(
            &mut self.ui,
            self.page,
            !snapshots.is_empty(),
            snapshots.iter().any(|s| s.conflict.is_some()),
        );
        match (self.page, selected) {
            (Page::Settings, _) => view::settings(&mut self.ui, &self.updater)?,
            (Page::Jobs, Some(s)) => {
                if snapshots.len() > 1 && !self.ui.open_combo(Id::Selector) {
                    let index = (s.id - 1) as usize;
                    let states = snapshots.iter().map(view::status);
                    if !states.clone().eq(self.listed.iter().copied()) {
                        let labels: Vec<_> = snapshots.iter().map(view::label).collect();
                        self.ui.combo(Id::Selector, &labels, index)?;
                        self.listed = states.collect();
                    } else if self.ui.selection(Id::Selector) != index {
                        self.ui.select(Id::Selector, index);
                    }
                }
                let prompt = s.conflict.as_ref().map(|(token, _)| (s.id, *token));
                if self.prompt != prompt {
                    self.prompt = prompt;
                    self.ui.check(Id::All, false);
                    self.focus = Some(if prompt.is_some() {
                        Id::Keep
                    } else {
                        Id::Selector
                    });
                }
                self.ui.allow_cancel_one(
                    snapshots.len() > 1
                        && !s.status.is_finished()
                        && s.status != Status::Cancelling,
                );
                self.ui.set_plot(self.history.samples(s.id), s);
                self.ui
                    .set_detail_style(self.expanded && s.conflict.is_none())?;
                view::job(&mut self.ui, s, self.expanded, &snapshots)?;
            }
            _ => {
                let moving = self.ui.selection(Id::Operation) == 1;
                let verify = self.ui.checked(Id::Verify);
                view::new_job(&mut self.ui, moving, verify)?;
            }
        }
        self.ui.present();
        if let Some(id) = self.focus.take() {
            self.ui.focus(id);
        }
        Ok(false)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_cut_list_cannot_authorize_moving_changed_or_extra_inputs() {
        let original = dialogs::encode_paths(&[r"D:\원본.txt".into()]).unwrap();
        let cut = Some(original.as_slice());
        let appended = dialogs::encode_paths(&[r"D:\원본.txt".into(), r"D:\other".into()]).unwrap();
        let replaced = dialogs::encode_paths(&[r"D:\replaced.txt".into()]).unwrap();
        assert_eq!(form_operation(1, cut, &original).unwrap(), Op::Move);
        for changed in [appended.as_slice(), replaced.as_slice(), &[]] {
            assert!(form_operation(1, cut, changed).is_err());
            assert_eq!(form_operation(0, cut, changed).unwrap(), Op::Copy);
        }
        assert_eq!(form_operation(1, None, &replaced).unwrap(), Op::Move);
        assert!(form_operation(usize::MAX, None, &original).is_err());
    }
}
