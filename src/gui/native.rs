//! USER32 owns all child windows. No reference to Rust application state escapes
//! into a window procedure or nested modal message loop.
mod graph;
mod paint;
mod taskbar;
use super::*;
use std::{
    cell::{Cell, RefCell},
    collections::VecDeque,
};
use windows_sys::Win32::{
    Foundation::RECT,
    Graphics::{
        Dwm::{DWMWA_USE_IMMERSIVE_DARK_MODE, DwmSetWindowAttribute},
        Gdi::*,
    },
    System::{
        LibraryLoader::GetModuleHandleW,
        Registry::{HKEY_CURRENT_USER, RRF_RT_REG_DWORD, RegGetValueW},
    },
    UI::{
        Controls::*,
        HiDpi::*,
        Input::KeyboardAndMouse::*,
        Shell::{DragAcceptFiles, SetWindowSubclass},
        WindowsAndMessaging::*,
    },
};

const FRAME: u32 = WS_CAPTION | WS_SYSMENU | WS_MINIMIZEBOX | WS_CLIPCHILDREN;
const CLASS: *const u16 = w!("BlinkCopy.Main");
const PROGRESS: *const u16 = w!("BlinkCopy.Progress");
const FIRST_ID: usize = 100;
pub(super) const WIDTH: i32 = 520;
pub(super) const PROGRESS_WIDTH: i32 = 448;
pub(super) const TICK: usize = 1;
const MOTION: usize = 2;
// Application-defined system menu commands. The low four bits are reserved.
const NEW_JOB: usize = 0x1100;
const CANCEL_ONE: usize = 0x1110;

#[derive(Debug, PartialEq, Eq, Clone, Copy)]
enum Kind {
    Text,
    Head,
    Label,
    Graphic,
    Menu,
    Button,
    Check,
    Edit,
    Multi,
    Info,
    Error,
    Combo,
    Bar,
}

macro_rules! controls {
    ($($id:ident: $kind:ident = $caption:literal),* $(,)?) => {
        #[derive(Debug, PartialEq, Eq, Clone, Copy)]
        #[repr(usize)]
        pub(super) enum Id { $($id),* }
        const CONTROLS: &[(Id, Kind, &str)] = &[$((Id::$id,Kind::$kind,$caption)),*];
    };
}
controls! {
    Heading: Head = "",
    NewJob: Menu = "새 작업\tCtrl+N",
    Jobs: Button = "작업 목록",
    Settings: Button = "설정",
    SourceLabel: Label = "원본",
    Sources: Multi = "",
    AddFiles: Button = "파일 추가",
    AddFolder: Button = "폴더 추가",
    Paste: Button = "붙여넣기",
    Clear: Button = "비우기",
    DestLabel: Label = "대상 폴더",
    Destination: Edit = "",
    Browse: Button = "찾아보기",
    Operation: Combo = "",
    Hint: Text = "",
    Start: Button = "복사 시작",
    Selector: Combo = "",
    Summary: Head = "",
    Bar: Bar = "",
    Count: Text = "",
    WaitingJob: Button = "결정 대기",
    Source: Info = "",
    Target: Info = "",
    From: Text = "원본",
    To: Text = "대상",
    Current: Info = "",
    FileRate: Text = "",
    FileBar: Bar = "",
    Timing: Text = "",
    Results: Text = "",
    SourceMeta: Text = "",
    TargetMeta: Text = "",
    ConflictHint: Text = "",
    All: Check = "이 작업의 남은 중복 항목에 모두 적용",
    Keep: Button = "둘 다 유지",
    Skip: Button = "건너뛰기",
    Replace: Button = "덮어쓰기",
    ErrorText: Error = "",
    Details: Button = "상세 보기",
    History: Button = "이력 저장",
    Pause: Button = "일시정지",
    Cancel: Menu = "선택한 작업 취소",
    Retry: Button = "실패 항목 재시도",
    Close: Button = "닫기",
    Verify: Check = "복사 후 파일 내용 검증",
    VerifyNote: Text = "OneDrive 복사와 드라이브 간 이동은 추가 스트림까지 항상 검증합니다.",
    ThemeLabel: Label = "화면 테마",
    Theme: Combo = "",
    Session: Text = "저장하면 다음 실행에도 테마와 검증 설정을 유지합니다.",
    DefaultCopy: Check = "기본 복사를 Blink Copy로 변경",
    ShellNote: Text = "탐색기 붙여넣기와 왼쪽 드래그 시 복사와 볼륨 간 이동에 적용됩니다.",
    ShellState: Text = "",
    UndoNote: Text = "Ctrl+Z는 Blink 복사·이동 대신 이전 Windows 작업을 취소할 수 있습니다.",
    Brand: Graphic = "",
    Back: Button = "돌아가기",
    Save: Button = "설정 저장",
    Graph: Graphic = "",
    DurationLabel: Text = "",
    Version: Label = "",
    Update: Button = "버전 확인",
}

impl Id {
    fn is_toggle(self) -> bool {
        matches!(self, Id::Verify | Id::DefaultCopy)
    }

    fn in_progress_window(self) -> bool {
        (Id::Selector as usize..=Id::Close as usize).contains(&(self as usize))
            || matches!(self, Id::NewJob | Id::Graph | Id::DurationLabel)
    }
}

pub(super) enum Event {
    Close(HWND),
    Menu(HWND, Id),
    Command(HWND, u32),
    Drop(io::Result<Vec<PathBuf>>),
    Theme,
    TaskbarCreated(HWND),
    Rescale,
}

pub(super) enum Shortcut {
    Command(Id),
    SelectedText,
}

thread_local! {
    static TASKBAR_CREATED: Cell<u32> = const {Cell::new(0)};
    static EVENTS: RefCell<VecDeque<Event>> = const { RefCell::new(VecDeque::new()) };
    static COLORS: Cell<Colors> = const { Cell::new(LIGHT) };
}

pub(super) fn next_event() -> Option<Event> {
    EVENTS.with_borrow_mut(VecDeque::pop_front)
}

#[derive(Clone, Copy)]
struct Colors {
    bg: u32,
    text: u32,
    field: u32,
    button: u32,
    line: u32,
    accent: u32,
    pressed: u32,
    highlight: u32,
    hover: u32,
    muted: u32,
    done: u32,
}

const fn rgb(hex: u32) -> u32 {
    hex.swap_bytes() >> 8
}

const LIGHT: Colors = Colors {
    bg: rgb(0xf6f8fb),
    text: rgb(0x172637),
    field: rgb(0xffffff),
    button: rgb(0xffffff),
    line: rgb(0xd2dce6),
    accent: rgb(0x007968),
    pressed: rgb(0x005b50),
    highlight: rgb(0x008775),
    hover: rgb(0xe6f3f2),
    muted: rgb(0x53677c),
    done: rgb(0x1fce74),
};
const DARK: Colors = Colors {
    bg: rgb(0x1b2028),
    text: rgb(0xf2f6fc),
    field: rgb(0x141920),
    button: rgb(0x272f3a),
    line: rgb(0x394553),
    accent: rgb(0x008370),
    pressed: rgb(0x006354),
    highlight: rgb(0x43dfc2),
    hover: rgb(0x31434b),
    muted: rgb(0xaabacd),
    done: rgb(0x9dff8a),
};

fn system_dark() -> bool {
    let mut light = 1u32;
    let mut size = size_of::<u32>() as u32;
    let result = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            w!("Software\\Microsoft\\Windows\\CurrentVersion\\Themes\\Personalize"),
            w!("AppsUseLightTheme"),
            RRF_RT_REG_DWORD,
            null_mut(),
            (&mut light as *mut u32).cast(),
            &mut size,
        )
    };
    result == 0 && light == 0
}

fn brush(dc: HDC, color: u32) -> HBRUSH {
    // DC_BRUSH is a stock object. No brush allocation or ownership transfer.
    unsafe {
        SetDCBrushColor(dc, color);
        GetStockObject(DC_BRUSH)
    }
}

unsafe extern "system" fn procedure(hwnd: HWND, msg: u32, wp: usize, lp: isize) -> isize {
    let colors = COLORS.get();
    let event = match msg {
        WM_TIMER if wp == MOTION => {
            unsafe {
                if !graph::advance() {
                    KillTimer(hwnd, MOTION);
                }
                for id in [Id::Graph, Id::Bar] {
                    let child = GetDlgItem(hwnd, (FIRST_ID + id as usize) as i32);
                    InvalidateRect(child, null(), 0);
                }
            }
            return 0;
        }
        WM_CLOSE => Event::Close(hwnd),
        id if id >= 0xc000 && id == TASKBAR_CREATED.get() => Event::TaskbarCreated(hwnd),
        WM_SYSCOMMAND if wp & !15 == NEW_JOB => Event::Menu(hwnd, Id::NewJob),
        WM_SYSCOMMAND if wp & !15 == CANCEL_ONE => Event::Menu(hwnd, Id::Cancel),
        WM_COMMAND
            if lp != 0 && matches!((wp >> 16) as u32, BN_CLICKED | CBN_SELCHANGE | EN_MAXTEXT) =>
        {
            Event::Command(lp as HWND, (wp >> 16) as u32)
        }
        WM_DROPFILES => Event::Drop(dialogs::dropped(wp as _)),
        WM_SETTINGCHANGE => Event::Theme,
        WM_DPICHANGED if lp != 0 => {
            // Windows provides a suggested outer rectangle for this callback.
            let rect = unsafe { &*(lp as *const RECT) };
            unsafe {
                SetWindowPos(
                    hwnd,
                    null_mut(),
                    rect.left,
                    rect.top,
                    rect.right - rect.left,
                    rect.bottom - rect.top,
                    SWP_NOZORDER | SWP_NOACTIVATE,
                )
            };
            Event::Rescale
        }
        WM_ERASEBKGND => {
            let mut rect = RECT::default();
            unsafe {
                GetClientRect(hwnd, &mut rect);
                FillRect(wp as HDC, &rect, brush(wp as HDC, colors.bg));
                paint::background(hwnd, wp as HDC, colors);
            }
            return 1;
        }
        WM_COMMAND if lp != 0 && (wp >> 16) as u32 == EN_CHANGE => {
            // The native edit can invalidate just the current line. Remove all
            // of the empty-input hint, including its icon, on first insertion.
            let id = (wp & 0xffff).wrapping_sub(FIRST_ID);
            if matches!(
                CONTROLS.get(id).map(|v| v.1),
                Some(Kind::Multi | Kind::Edit)
            ) {
                unsafe {
                    InvalidateRect(lp as HWND, null(), 1);
                }
            }
            return 0;
        }
        WM_CTLCOLORSTATIC | WM_CTLCOLOREDIT | WM_CTLCOLORLISTBOX | WM_CTLCOLORBTN => {
            let dc = wp as HDC;
            let bg = if matches!(msg, WM_CTLCOLOREDIT | WM_CTLCOLORLISTBOX) {
                colors.field
            } else {
                colors.bg
            };
            unsafe {
                SetTextColor(dc, paint::ink(lp as HWND, colors));
                SetBkColor(dc, bg);
            }
            return brush(dc, bg) as isize;
        }
        WM_DRAWITEM if lp != 0 => {
            let item = unsafe { &*(lp as *const DRAWITEMSTRUCT) };
            if item.CtlType == ODT_BUTTON {
                paint::button(item, colors);
                return 1;
            } else if item.CtlType == ODT_STATIC
                && item.CtlID as usize == FIRST_ID + Id::Graph as usize
            {
                graph::draw(item, colors);
                return 1;
            } else if item.CtlType == ODT_STATIC
                && item.CtlID as usize == FIRST_ID + Id::Brand as usize
            {
                unsafe {
                    let r = item.rcItem;
                    FillRect(item.hDC, &r, brush(item.hDC, colors.bg));
                    DrawIconEx(
                        item.hDC,
                        r.left,
                        r.top,
                        GetClassLongPtrW(hwnd, GCLP_HICON) as HICON,
                        r.right - r.left,
                        r.bottom - r.top,
                        0,
                        null_mut(),
                        DI_NORMAL,
                    );
                }
                return 1;
            }
            return unsafe { DefWindowProcW(hwnd, msg, wp, lp) };
        }
        _ => return unsafe { DefWindowProcW(hwnd, msg, wp, lp) },
    };
    // No Win32 calls while the queue is borrowed. A modal dialog may re-enter.
    EVENTS.with_borrow_mut(|events| events.push_back(event));
    0
}

struct Fonts(HFONT, HFONT, HFONT, HFONT, HFONT);
impl Fonts {
    fn new(dpi: u32) -> io::Result<Self> {
        let make = |family: &str, height, weight| {
            let mut font = LOGFONTW {
                lfHeight: -scale(height, dpi),
                lfWeight: weight,
                lfQuality: CLEARTYPE_QUALITY,
                lfCharSet: DEFAULT_CHARSET,
                ..Default::default()
            };
            for (c, u) in font.lfFaceName.iter_mut().zip(family.encode_utf16()) {
                *c = u;
            }
            unsafe { CreateFontIndirectW(&font) }
        };
        let result = Self(
            make("Malgun Gothic", 13, 400),
            make("Malgun Gothic", 21, 700),
            make("Malgun Gothic", 15, 700),
            make("Segoe MDL2 Assets", 15, 400),
            make("Malgun Gothic", 11, 400),
        );
        if [result.0, result.1, result.2, result.3, result.4]
            .iter()
            .any(|f| f.is_null())
        {
            return Err(io::Error::other("시스템 글꼴을 만들 수 없습니다."));
        }
        Ok(result)
    }
}
impl Drop for Fonts {
    fn drop(&mut self) {
        for font in [self.0, self.1, self.2, self.3, self.4] {
            if !font.is_null() {
                unsafe {
                    DeleteObject(font);
                }
            }
        }
    }
}

pub(super) fn scale(n: i32, dpi: u32) -> i32 {
    (n * dpi as i32 + 48) / 96
}

// Both controls use the same physical pixel edge, including fractional DPI.
fn progress_width(width: i32, position: u32) -> i32 {
    if position == 0 {
        return 0;
    }
    (width * position.min(1000) as i32 / 1000).max(1)
}

// Round shared edges once. Rounding widths separately can overlap adjacent
// controls by one pixel at fractional DPI settings.
pub(super) fn scaled_rect(x: i32, y: i32, w: i32, h: i32, dpi: u32) -> [i32; 4] {
    let left = scale(x, dpi);
    let top = scale(y, dpi);
    [left, top, scale(x + w, dpi) - left, scale(y + h, dpi) - top]
}

struct Child {
    hwnd: HWND,
    text: String,
    rect: Option<[i32; 4]>,
    shown: bool,
    enabled: bool,
    meter: Option<u32>,
}

fn placement(hwnd: HWND) -> Option<WINDOWPLACEMENT> {
    let mut result = WINDOWPLACEMENT {
        length: size_of::<WINDOWPLACEMENT>() as u32,
        ..Default::default()
    };
    (unsafe { GetWindowPlacement(hwnd, &mut result) } != 0).then_some(result)
}

pub(super) struct Window {
    pub(super) hwnd: HWND,
    main: HWND,
    progress: HWND,
    taskbar: taskbar::Taskbar,
    taskbar_ready: bool,
    children: Vec<Child>,
    fonts: Fonts,
    detail_style: Option<bool>,
    buffered_paint: bool,
    dpi: u32,
    height: i32,
    caption: String,
}

impl Drop for Window {
    fn drop(&mut self) {
        self.remember_progress();
        self.taskbar.update(self.hwnd, None);
        // Destroy the children while their fonts are still alive.
        unsafe {
            KillTimer(self.main, TICK);
            DestroyWindow(self.progress);
            DestroyWindow(self.main);
            paint::FONTS.set([null_mut(); 4]);
            if self.buffered_paint {
                BufferedPaintUnInit();
            }
        }
    }
}

impl Window {
    pub(super) fn new(theme: usize) -> io::Result<Self> {
        let instance = unsafe { GetModuleHandleW(null()) };
        // MAKEINTRESOURCEW(101) names the executable's shared group icon.
        let icon = unsafe { LoadIconW(instance, 101usize as *const u16) };
        let init = INITCOMMONCONTROLSEX {
            dwSize: size_of::<INITCOMMONCONTROLSEX>() as u32,
            dwICC: ICC_PROGRESS_CLASS,
        };
        if unsafe { InitCommonControlsEx(&init) } == 0 {
            return Err(io::Error::other("진행 표시줄 초기화 실패"));
        }
        let fonts = Fonts::new(unsafe { GetDpiForSystem() })?;
        let create = |name| -> io::Result<HWND> {
            let class = WNDCLASSW {
                hInstance: instance,
                lpszClassName: name,
                lpfnWndProc: Some(procedure),
                hCursor: unsafe { LoadCursorW(null_mut(), IDC_ARROW) },
                hIcon: if icon.is_null() {
                    unsafe { LoadIconW(null_mut(), IDI_APPLICATION) }
                } else {
                    icon
                },
                ..Default::default()
            };
            if unsafe { RegisterClassW(&class) } == 0 {
                let error = io::Error::last_os_error();
                if error.raw_os_error() != Some(1410) {
                    return Err(error);
                }
            }
            let hwnd = unsafe {
                CreateWindowExW(
                    WS_EX_CONTROLPARENT,
                    name,
                    w!("Blink Copy"),
                    FRAME,
                    CW_USEDEFAULT,
                    CW_USEDEFAULT,
                    WIDTH,
                    360,
                    null_mut(),
                    null_mut(),
                    instance,
                    null(),
                )
            };
            if hwnd.is_null() {
                return Err(io::Error::last_os_error());
            }
            Ok(hwnd)
        };
        TASKBAR_CREATED.set(unsafe { RegisterWindowMessageW(w!("TaskbarButtonCreated")) });
        let main = create(CLASS)?;
        let progress = create(PROGRESS).inspect_err(|_| unsafe {
            DestroyWindow(main);
        })?;
        let mut ui = Self {
            hwnd: main,
            main,
            progress,
            taskbar: taskbar::Taskbar::default(),
            taskbar_ready: false,
            children: Vec::new(),
            fonts,
            detail_style: None,
            buffered_paint: unsafe { BufferedPaintInit() >= 0 },
            dpi: 0,
            height: 0,
            caption: String::new(),
        };
        for &(id, kind, label) in CONTROLS {
            let hwnd = if id.in_progress_window() {
                progress
            } else {
                main
            };
            let align = if id == Id::DurationLabel { 2 } else { 0 };
            let (class, style) = match kind {
                Kind::Menu => {
                    // Keep command IDs stable without creating hidden buttons.
                    ui.children.push(Child {
                        hwnd: null_mut(),
                        text: label.into(),
                        rect: None,
                        shown: false,
                        enabled: false,
                        meter: None,
                    });
                    continue;
                }
                // SS_NOPREFIX | SS_CENTERIMAGE | SS_ENDELLIPSIS
                Kind::Text | Kind::Head | Kind::Label => {
                    (w!("STATIC"), 0x80 | 0x200 | 0x4000 | align)
                }
                Kind::Graphic => (w!("STATIC"), 13), // SS_OWNERDRAW
                Kind::Button => (w!("BUTTON"), WS_TABSTOP | BS_OWNERDRAW as u32),
                Kind::Check => (w!("BUTTON"), WS_TABSTOP | BS_AUTOCHECKBOX as u32),
                Kind::Combo => (
                    w!("COMBOBOX"),
                    WS_TABSTOP | WS_VSCROLL | CBS_DROPDOWNLIST as u32,
                ),
                Kind::Bar => (PROGRESS_CLASSW, PBS_SMOOTH),
                Kind::Multi => (
                    w!("EDIT"),
                    WS_TABSTOP
                        | (ES_MULTILINE | ES_AUTOHSCROLL | ES_AUTOVSCROLL | ES_WANTRETURN) as u32,
                ),
                Kind::Error => (
                    w!("EDIT"),
                    WS_TABSTOP | WS_VSCROLL | (ES_MULTILINE | ES_AUTOVSCROLL | ES_READONLY) as u32,
                ),
                Kind::Info => (
                    w!("EDIT"),
                    WS_TABSTOP | (ES_READONLY | ES_AUTOHSCROLL) as u32,
                ),
                Kind::Edit => (w!("EDIT"), WS_TABSTOP | ES_AUTOHSCROLL as u32),
            };
            let child = unsafe {
                CreateWindowExW(
                    0,
                    class,
                    wide(label).as_ptr(),
                    WS_CHILD | style,
                    0,
                    0,
                    0,
                    0,
                    hwnd,
                    (FIRST_ID + id as usize) as HMENU,
                    instance,
                    null(),
                )
            };
            if child.is_null() {
                return Err(io::Error::last_os_error());
            }
            ui.children.push(Child {
                hwnd: child,
                text: label.into(),
                rect: None,
                shown: false,
                enabled: true,
                meter: None,
            });
            if matches!(
                kind,
                Kind::Multi | Kind::Edit | Kind::Combo | Kind::Check | Kind::Bar | Kind::Button
            ) && unsafe { SetWindowSubclass(child, Some(paint::control), id as usize, 0) } == 0
            {
                return Err(io::Error::other("창 컨트롤 초기화 실패"));
            }
            match kind {
                Kind::Bar => {
                    // The classic progress control adds a sunken non-client edge.
                    unsafe {
                        let style = GetWindowLongW(child, GWL_EXSTYLE) as u32;
                        SetWindowLongW(
                            child,
                            GWL_EXSTYLE,
                            (style & !(WS_EX_STATICEDGE | WS_EX_CLIENTEDGE)) as i32,
                        );
                        SetWindowPos(
                            child,
                            null_mut(),
                            0,
                            0,
                            0,
                            0,
                            SWP_FRAMECHANGED
                                | SWP_NOMOVE
                                | SWP_NOSIZE
                                | SWP_NOACTIVATE
                                | SWP_NOZORDER,
                        );
                    }
                    ui.send(id, PBM_SETRANGE32, 0, 1000);
                }
                Kind::Edit | Kind::Multi => {
                    ui.send(id, EM_SETLIMITTEXT, dialogs::MAX_INPUT, 0);
                }
                _ => {}
            }
        }
        ui.combo(Id::Operation, &["복사", "이동"], 0)?;
        ui.combo(Id::Theme, &["Windows 설정 사용", "밝게", "어둡게"], theme)?;
        ui.apply_theme();
        ui.update_dpi()?;
        unsafe {
            if SetWindowPos(
                ui.handle(Id::Update),
                ui.handle(Id::DefaultCopy),
                0,
                0,
                0,
                0,
                SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
            ) == 0
            {
                return Err(io::Error::last_os_error());
            }
            let menu = GetSystemMenu(progress, 0);
            if menu.is_null()
                || AppendMenuW(menu, MF_SEPARATOR, 0, null()) == 0
                || AppendMenuW(
                    menu,
                    MF_STRING,
                    NEW_JOB,
                    wide(CONTROLS[Id::NewJob as usize].2).as_ptr(),
                ) == 0
            {
                return Err(io::Error::other("진행 창 메뉴 초기화 실패"));
            }
            DragAcceptFiles(main, 1);
            DragAcceptFiles(progress, 1);
        }
        if unsafe { SetTimer(main, TICK, 125, None) } == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(ui)
    }

    fn handle(&self, id: Id) -> HWND {
        self.children[id as usize].hwnd
    }

    fn send(&self, id: Id, msg: u32, wp: usize, lp: isize) -> isize {
        unsafe { SendMessageW(self.handle(id), msg, wp, lp) }
    }

    pub(super) fn taskbar_created(&mut self, hwnd: HWND) {
        if self.hwnd == hwnd {
            self.taskbar.recreated();
            self.taskbar_ready = true;
        }
    }

    pub(super) fn taskbar_progress(&mut self, job: Option<&Snapshot>) {
        if self.taskbar_ready {
            self.taskbar.update(self.hwnd, job);
        }
    }

    fn remember_progress(&self) {
        if self.hwnd == self.progress
            && unsafe { IsWindowVisible(self.progress) } != 0
            && let Some(placement) = placement(self.progress)
        {
            let r = placement.rcNormalPosition;
            let _ = crate::preferences::save_progress_position(r.left, r.top);
        }
    }

    pub(super) fn activate(&mut self, progress: bool) {
        let next = if progress { self.progress } else { self.main };
        if self.hwnd == next {
            return;
        }
        self.remember_progress();
        self.taskbar.update(self.hwnd, None);
        self.taskbar_ready = false;
        let saved = if progress {
            crate::preferences::progress_position()
        } else {
            None
        };
        let origin = saved.or_else(|| {
            if unsafe { IsWindowVisible(self.hwnd) } == 0 {
                return None;
            }
            let r = placement(self.hwnd)?.rcNormalPosition;
            Some((r.left, r.top))
        });
        if let Some((left, top)) = origin
            && let Some(mut next_pos) = placement(next)
        {
            let r = next_pos.rcNormalPosition;
            if let (Some(right), Some(bottom)) = (
                left.checked_add(r.right - r.left),
                top.checked_add(r.bottom - r.top),
            ) {
                next_pos.rcNormalPosition = RECT {
                    left,
                    top,
                    right,
                    bottom,
                };
                next_pos.showCmd = SW_HIDE as u32;
                next_pos.flags = 0;
                unsafe {
                    SetWindowPlacement(next, &next_pos);
                }
            }
        }
        self.hwnd = next;
        self.height = 0;
        self.caption.clear();
    }

    pub(super) fn present(&self) {
        unsafe {
            if IsWindowVisible(self.hwnd) != 0 {
                return;
            }
            let other = if self.hwnd == self.main {
                self.progress
            } else {
                self.main
            };
            ShowWindow(self.hwnd, SW_SHOWNORMAL);
            ShowWindow(other, SW_HIDE);
            UpdateWindow(self.hwnd);
        }
    }

    pub(super) fn set_plot(&self, samples: &[history::Sample], s: &Snapshot) {
        if graph::update(
            s.id,
            samples,
            s.status,
            view::position(s),
            s.download.is_some(),
            view::side_work(s),
            clean_success(s),
        ) {
            unsafe {
                if graph::start() {
                    SetTimer(self.progress, MOTION, 10, None);
                }
                InvalidateRect(self.handle(Id::Graph), null(), 0);
            }
        }
    }

    pub(super) fn bar_settled(&self) -> bool {
        graph::full() || unsafe { IsIconic(self.hwnd) } != 0
    }

    pub(super) fn refresh_every(&self, milliseconds: u32) {
        unsafe { SetTimer(self.main, TICK, milliseconds, None) };
    }

    pub(super) fn allow_cancel_one(&mut self, allow: bool) {
        let c = &mut self.children[Id::Cancel as usize];
        if c.enabled == allow {
            return;
        }
        unsafe {
            let menu = GetSystemMenu(self.progress, 0);
            let changed = if allow {
                AppendMenuW(menu, MF_STRING, CANCEL_ONE, wide(&c.text).as_ptr())
            } else {
                RemoveMenu(menu, CANCEL_ONE as u32, MF_BYCOMMAND)
            };
            if changed != 0 {
                c.enabled = allow;
            }
        }
    }

    pub(super) fn command(&self, hwnd: HWND, notice: u32) -> Option<Id> {
        let index = self
            .children
            .iter()
            .position(|c| c.hwnd == hwnd && c.shown && c.enabled)?;
        let (id, kind, _) = CONTROLS[index];
        match (kind, notice) {
            (Kind::Button | Kind::Check, BN_CLICKED)
            | (Kind::Combo, CBN_SELCHANGE)
            | (Kind::Edit | Kind::Multi, EN_MAXTEXT) => Some(id),
            _ => None,
        }
    }

    pub(super) fn focus(&self, id: Id) {
        let id = if id == Id::Selector && !self.children[id as usize].shown {
            if self.children[Id::Keep as usize].shown {
                Id::Keep
            } else {
                Id::Details
            }
        } else {
            id
        };
        unsafe {
            SetFocus(self.handle(id));
        }
    }

    pub(super) fn update_dpi(&mut self) -> io::Result<()> {
        let dpi = unsafe { GetDpiForWindow(self.hwnd) }.max(96);
        if self.dpi != dpi {
            let fonts = Fonts::new(dpi)?;
            // Owner-drawn controls use the compact title, body, detail and icon fonts.
            paint::FONTS.set([fonts.2, fonts.0, fonts.4, fonts.3]);
            for &(id, kind, _) in CONTROLS {
                if kind == Kind::Menu {
                    continue;
                }
                let font = match kind {
                    Kind::Head => fonts.1,
                    Kind::Label => fonts.2,
                    _ if matches!(id, Id::Current | Id::FileRate) => fonts.4,
                    Kind::Check if id.is_toggle() => fonts.2,
                    _ => fonts.0,
                };
                self.send(id, WM_SETFONT, font as usize, 1);
                if kind == Kind::Combo {
                    self.send(id, CB_SETITEMHEIGHT, usize::MAX, scale(28, dpi) as isize);
                    self.send(id, CB_SETITEMHEIGHT, 0, scale(26, dpi) as isize);
                }
            }
            self.dpi = dpi;
            self.fonts = fonts;
            self.detail_style = None;
            self.height = 0;
        }
        Ok(())
    }

    // The conflict dialog reuses the source and target controls at normal size.
    pub(super) fn set_detail_style(&mut self, enabled: bool) -> io::Result<()> {
        if self.detail_style == Some(enabled) {
            return Ok(());
        }
        for id in [Id::Source, Id::Target] {
            if unsafe {
                SetWindowSubclass(
                    self.handle(id),
                    Some(paint::control),
                    id as usize,
                    usize::from(enabled),
                )
            } == 0
            {
                return Err(io::Error::other("경로 표시 초기화 실패"));
            }
        }
        let font = if enabled { self.fonts.4 } else { self.fonts.0 };
        for id in [Id::From, Id::To, Id::Source, Id::Target, Id::Timing] {
            self.send(id, WM_SETFONT, font as usize, 1);
        }
        self.detail_style = Some(enabled);
        Ok(())
    }

    pub(super) fn apply_theme(&self) {
        let dark = match self.selection(Id::Theme) {
            1 => false,
            2 => true,
            _ => system_dark(),
        };
        let palette = if dark { DARK } else { LIGHT };
        COLORS.set(palette);
        let dark_mode = i32::from(dark);
        for hwnd in [self.main, self.progress] {
            unsafe {
                DwmSetWindowAttribute(
                    hwnd,
                    DWMWA_USE_IMMERSIVE_DARK_MODE as u32,
                    (&dark_mode as *const i32).cast(),
                    size_of::<i32>() as u32,
                );
                RedrawWindow(
                    hwnd,
                    null(),
                    null_mut(),
                    RDW_INVALIDATE | RDW_ERASE | RDW_ALLCHILDREN,
                );
            }
        }
    }

    pub(super) fn combo(
        &self,
        id: Id,
        labels: &[impl AsRef<str>],
        selection: usize,
    ) -> io::Result<()> {
        self.send(id, CB_RESETCONTENT, 0, 0);
        for label in labels {
            let value = wide(label.as_ref());
            if self.send(id, CB_ADDSTRING, 0, value.as_ptr() as isize) < 0 {
                return Err(io::Error::other("목록에 항목을 추가하지 못했습니다."));
            }
        }
        self.select(id, selection);
        Ok(())
    }
    pub(super) fn open_combo(&self, id: Id) -> bool {
        self.send(id, CB_GETDROPPEDSTATE, 0, 0) != 0
    }
    pub(super) fn select(&self, id: Id, index: usize) {
        self.send(id, CB_SETCURSEL, index, 0);
    }
    pub(super) fn selection(&self, id: Id) -> usize {
        self.send(id, CB_GETCURSEL, 0, 0) as usize
    }
    pub(super) fn checked(&self, id: Id) -> bool {
        self.send(id, BM_GETCHECK, 0, 0) == BST_CHECKED as isize
    }
    pub(super) fn check(&self, id: Id, checked: bool) {
        self.send(id, BM_SETCHECK, usize::from(checked), 0);
    }
    pub(super) fn input(&self, id: Id) -> io::Result<Vec<u16>> {
        let hwnd = self.handle(id);
        let len = unsafe { GetWindowTextLengthW(hwnd) };
        if len < 0 || len as usize > dialogs::MAX_INPUT {
            return Err(io::Error::other("입력 길이 초과"));
        }
        let mut value = vec![0u16; len as usize + 1];
        let n = unsafe { GetWindowTextW(hwnd, value.as_mut_ptr(), len + 1) };
        if n != len {
            return Err(io::Error::other("입력 경로를 끝까지 읽지 못했습니다."));
        }
        value.pop();
        Ok(value)
    }
    pub(super) fn set_input(&self, id: Id, mut value: Vec<u16>) -> io::Result<()> {
        if value.len() > dialogs::MAX_INPUT {
            return Err(io::Error::other("선택한 경로를 나눠서 추가하세요."));
        }
        value.push(0);
        let hwnd = self.handle(id);
        let ok = unsafe { SetWindowTextW(hwnd, value.as_ptr()) };
        value.pop();
        if ok == 0 || self.input(id)? != value {
            unsafe {
                SetWindowTextW(hwnd, w!(""));
            }
            return Err(io::Error::other(
                "경로를 입력란에 정확히 표시하지 못했습니다.",
            ));
        }
        Ok(())
    }
    pub(super) fn key(&self, msg: &MSG) -> Option<Shortcut> {
        if msg.message != WM_KEYDOWN {
            return None;
        }
        let ctrl = unsafe { GetKeyState(VK_CONTROL.into()) } < 0;
        let shift = unsafe { GetKeyState(VK_SHIFT.into()) } < 0;
        let key = msg.wParam as u16;
        if ctrl
            && key == VK_A
            && [
                Id::Sources,
                Id::Destination,
                Id::ErrorText,
                Id::Current,
                Id::Source,
                Id::Target,
            ]
            .iter()
            .any(|&id| self.handle(id) == msg.hwnd)
        {
            unsafe {
                SendMessageW(msg.hwnd, EM_SETSEL, 0, -1);
            }
            return Some(Shortcut::SelectedText);
        }
        if ctrl {
            return match key {
                VK_N => Some(Id::NewJob),
                VK_J => Some(Id::Jobs),
                VK_P => Some(Id::Pause),
                VK_D => Some(Id::Details),
                VK_V if shift => Some(Id::Paste),
                VK_V if self.handle(Id::Sources) == msg.hwnd
                    && unsafe {
                        windows_sys::Win32::System::DataExchange::IsClipboardFormatAvailable(
                            windows_sys::Win32::System::Ole::CF_HDROP as u32,
                        )
                    } != 0 =>
                {
                    Some(Id::Paste)
                }
                VK_RETURN => Some(Id::Start),
                _ => None,
            }
            .map(Shortcut::Command);
        }
        if key == VK_RETURN {
            return self
                .command(msg.hwnd, BN_CLICKED)
                .filter(|id| CONTROLS[*id as usize].1 == Kind::Button)
                .map(Shortcut::Command);
        }
        None
    }
}

pub(super) fn set_dpi_awareness() {
    unsafe {
        SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
    }
}
pub(super) fn confirm(hwnd: HWND, text: &str) -> bool {
    unsafe {
        MessageBoxW(
            hwnd,
            wide(text).as_ptr(),
            w!("Blink Copy"),
            MB_YESNO | MB_ICONWARNING | MB_DEFBUTTON2,
        ) == IDYES
    }
}
pub(super) fn notice(hwnd: HWND, text: &str, error: bool) {
    let icon = if error {
        MB_ICONERROR
    } else {
        MB_ICONINFORMATION
    };
    unsafe {
        MessageBoxW(hwnd, wide(text).as_ptr(), w!("Blink Copy"), MB_OK | icon);
    }
}

fn show_file_name(hwnd: HWND) {
    // Leave the path selectable. Only scroll after a new value or layout, so
    // progress refreshes never override a user's text selection or scrolling.
    unsafe {
        let end = GetWindowTextLengthW(hwnd).max(0);
        SendMessageW(hwnd, EM_SETSEL, end as usize, end as isize);
        SendMessageW(hwnd, EM_SCROLLCARET, 0, 0);
    }
}

impl view::Frame for Window {
    fn enable(&mut self, id: Id, enable: bool) {
        let c = &mut self.children[id as usize];
        if c.enabled != enable {
            unsafe {
                if id == Id::Update && !enable && GetFocus() == c.hwnd {
                    SetFocus(self.hwnd);
                }
                EnableWindow(c.hwnd, enable.into());
                if id == Id::Update && enable && GetFocus() == self.hwnd {
                    SetFocus(c.hwnd);
                }
            }
            c.enabled = enable;
        }
    }
    fn caption(&mut self, text: &str) {
        if self.caption != text {
            unsafe {
                SetWindowTextW(self.hwnd, wide(text).as_ptr());
                if self.hwnd == self.main {
                    InvalidateRect(self.main, null(), 1);
                }
            }
            self.caption = text.to_owned();
        }
    }
    fn text(&mut self, id: Id, text: &str) {
        let child = &mut self.children[id as usize];
        if child.text != text {
            unsafe {
                SetWindowTextW(child.hwnd, wide(text).as_ptr());
                if id == Id::Graph {
                    InvalidateRect(child.hwnd, null(), 0);
                }
            }
            child.text = text.to_owned();
            if child.rect.is_some() && CONTROLS[id as usize].1 == Kind::Info {
                show_file_name(child.hwnd);
            }
        }
    }
    fn bar(&mut self, id: Id, position: u32) {
        if self.children[id as usize].meter != Some(position) {
            self.children[id as usize].meter = Some(position);
            self.send(id, PBM_SETPOS, position as usize, 0);
        }
    }

    fn begin(&mut self) {
        for c in &mut self.children {
            c.shown = false;
        }
    }
    fn place(&mut self, id: Id, x: i32, y: i32, w: i32, h: i32) {
        debug_assert_eq!(self.hwnd == self.progress, id.in_progress_window());
        let coords = scaled_rect(x, y, w, h, self.dpi);
        let c = &mut self.children[id as usize];
        c.shown = true;
        if c.rect != Some(coords) {
            let [left, top, width, height] = coords;
            unsafe {
                SetWindowPos(
                    c.hwnd,
                    null_mut(),
                    left,
                    top,
                    width,
                    height,
                    SWP_NOZORDER | SWP_NOACTIVATE | SWP_SHOWWINDOW,
                );
            }
            c.rect = Some(coords);
            if CONTROLS[id as usize].1 == Kind::Info {
                show_file_name(c.hwnd);
            }
        }
    }
    fn end(&mut self, height: i32) -> io::Result<()> {
        for c in &mut self.children {
            if !c.shown && c.rect.take().is_some() {
                unsafe {
                    ShowWindow(c.hwnd, SW_HIDE);
                }
            }
        }
        if self.height != height {
            let mut rect = RECT {
                right: scale(
                    if self.hwnd == self.main {
                        WIDTH
                    } else {
                        PROGRESS_WIDTH
                    },
                    self.dpi,
                ),
                bottom: scale(height, self.dpi),
                ..Default::default()
            };
            let mut current = RECT::default();
            let mut info = MONITORINFO {
                cbSize: size_of::<MONITORINFO>() as u32,
                ..Default::default()
            };
            unsafe {
                if AdjustWindowRectExForDpi(&mut rect, FRAME, 0, WS_EX_CONTROLPARENT, self.dpi) == 0
                    || GetWindowRect(self.hwnd, &mut current) == 0
                    || GetMonitorInfoW(
                        MonitorFromWindow(self.hwnd, MONITOR_DEFAULTTONEAREST),
                        &mut info,
                    ) == 0
                {
                    return Err(io::Error::last_os_error());
                }
            }
            let (width, height_px) = (rect.right - rect.left, rect.bottom - rect.top);
            let area = info.rcWork;
            let x = current.left.min(area.right - width).max(area.left);
            let y = current.top.min(area.bottom - height_px).max(area.top);
            if unsafe {
                SetWindowPos(
                    self.hwnd,
                    null_mut(),
                    x,
                    y,
                    width,
                    height_px,
                    SWP_NOZORDER | SWP_NOACTIVATE,
                )
            } == 0
            {
                return Err(io::Error::last_os_error());
            }
            self.height = height;
            unsafe {
                InvalidateRect(self.hwnd, null(), 1);
            }
        }
        Ok(())
    }
}
