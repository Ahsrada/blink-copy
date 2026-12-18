//! USER32 owns all child windows. No reference to Rust application state escapes
//! into a window procedure or nested modal message loop.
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
        Controls::*, HiDpi::*, Input::KeyboardAndMouse::*, Shell::DragAcceptFiles,
        WindowsAndMessaging::*,
    },
};

const FRAME: u32 = WS_CAPTION | WS_SYSMENU | WS_MINIMIZEBOX | WS_CLIPCHILDREN;
const CLASS: *const u16 = w!("BlinkCopy.Main");
const FIRST_ID: usize = 100;
pub(super) const WIDTH: i32 = 566;
const TICK: usize = 1;

#[derive(Debug, PartialEq, Eq, Clone, Copy)]
enum Kind {
    Text,
    Head,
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
    NewJob: Button = "새 작업",
    Jobs: Button = "작업 목록",
    Settings: Button = "설정",
    SourceLabel: Text = "원본   ·   파일이나 폴더를 여기에 놓거나 한 줄에 하나씩 입력하세요.",
    Sources: Multi = "",
    AddFiles: Button = "파일 추가…",
    AddFolder: Button = "폴더 추가…",
    Paste: Button = "붙여넣기",
    Clear: Button = "목록 비우기",
    DestLabel: Text = "대상 폴더",
    Destination: Edit = "",
    Browse: Button = "찾아보기…",
    Operation: Combo = "",
    Hint: Text = "",
    Start: Button = "복사 시작",
    Selector: Combo = "",
    Summary: Head = "",
    Bar: Bar = "",
    Count: Text = "",
    Rate: Text = "",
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
    History: Button = "이력 저장…",
    Pause: Button = "일시정지",
    Cancel: Button = "작업 취소",
    Retry: Button = "실패 항목 재시도",
    Close: Button = "닫기",
    Verify: Check = "새 복사 작업에서 파일 내용과 추가 스트림 검증",
    VerifyNote: Text = "다른 드라이브로 이동할 때는 항상 검증합니다.",
    ThemeLabel: Text = "화면 테마",
    Theme: Combo = "",
    Session: Text = "검증 옵션과 테마를 저장하면 다음 실행에도 적용됩니다.",
    ShellLabel: Head = "탐색기 메뉴",
    ShellNote: Text = "현재 사용자의 우클릭 메뉴에 Blink Copy 명령을 추가하거나 제거합니다.",
    Enable: Button = "메뉴 추가…",
    Disable: Button = "메뉴 제거…",
    Keys: Text = "Ctrl+N  새 작업       Ctrl+J  작업 목록       Ctrl+P  일시정지·재개",
    Back: Button = "돌아가기",
    Save: Button = "설정 저장",
}

pub(super) enum Event {
    Close,
    Command(HWND, u32),
    Drop(io::Result<Vec<PathBuf>>),
    Theme,
    Rescale,
}

pub(super) enum Shortcut {
    Command(Id),
    SelectedText,
}

thread_local! {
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
    muted: u32,
}

const fn rgb(hex: u32) -> u32 {
    hex.swap_bytes() >> 8
}

const LIGHT: Colors = Colors {
    bg: rgb(0xf7f8fa),
    text: rgb(0x162235),
    field: rgb(0xffffff),
    button: rgb(0xffffff),
    line: rgb(0xcad2dd),
    accent: rgb(0x005eaf),
    pressed: rgb(0x004681),
    muted: rgb(0x69737f),
};
const DARK: Colors = Colors {
    bg: rgb(0x1f2227),
    text: rgb(0xf3f5f9),
    field: rgb(0x171a1f),
    button: rgb(0x303640),
    line: rgb(0x515967),
    accent: rgb(0x1268b6),
    pressed: rgb(0x004681),
    muted: rgb(0xb4bdc9),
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

fn button(item: &DRAWITEMSTRUCT, colors: Colors) {
    let disabled = item.itemState & ODS_DISABLED != 0;
    let pressed = item.itemState & ODS_SELECTED != 0;
    let primary = item.CtlID as usize == FIRST_ID + Id::Start as usize;
    let (fill, ink) = if disabled {
        (colors.bg, colors.muted)
    } else if pressed {
        (colors.pressed, rgb(0xffffff))
    } else if primary {
        (colors.accent, rgb(0xffffff))
    } else {
        (colors.button, colors.text)
    };
    let mut r = item.rcItem;
    let dc = item.hDC;
    let mut label = [0u16; 96];
    // All DC and HWND values are borrowed for this WM_DRAWITEM only.
    unsafe {
        let saved = SaveDC(dc);
        FillRect(dc, &r, brush(dc, fill));
        FrameRect(
            dc,
            &r,
            brush(
                dc,
                if primary && !disabled {
                    fill
                } else {
                    colors.line
                },
            ),
        );
        let font = SendMessageW(item.hwndItem, WM_GETFONT, 0, 0);
        if font != 0 {
            SelectObject(dc, font as HFONT);
        }
        SetBkMode(dc, TRANSPARENT as i32);
        SetTextColor(dc, ink);
        let len = GetWindowTextW(item.hwndItem, label.as_mut_ptr(), label.len() as i32);
        DrawTextW(
            dc,
            label.as_ptr(),
            len,
            &mut r,
            DT_SINGLELINE | DT_VCENTER | DT_CENTER | DT_END_ELLIPSIS,
        );
        if item.itemState & (ODS_FOCUS | ODS_NOFOCUSRECT) == ODS_FOCUS {
            InflateRect(&mut r, -3, -3);
            DrawFocusRect(dc, &r);
        }
        if saved != 0 {
            RestoreDC(dc, saved);
        }
    }
}

unsafe extern "system" fn procedure(hwnd: HWND, msg: u32, wp: usize, lp: isize) -> isize {
    let colors = COLORS.get();
    let event = match msg {
        WM_CLOSE => Event::Close,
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
            }
            return 1;
        }
        WM_CTLCOLORSTATIC | WM_CTLCOLOREDIT | WM_CTLCOLORLISTBOX | WM_CTLCOLORBTN => {
            let dc = wp as HDC;
            let bg = if matches!(msg, WM_CTLCOLOREDIT | WM_CTLCOLORLISTBOX) {
                colors.field
            } else {
                colors.bg
            };
            unsafe {
                SetTextColor(dc, colors.text);
                SetBkColor(dc, bg);
            }
            return brush(dc, bg) as isize;
        }
        WM_DRAWITEM if lp != 0 => {
            let item = unsafe { &*(lp as *const DRAWITEMSTRUCT) };
            if item.CtlType == ODT_BUTTON {
                button(item, colors);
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

struct Fonts(HFONT, HFONT);
impl Fonts {
    fn new(dpi: u32) -> io::Result<Self> {
        let size = size_of::<NONCLIENTMETRICSW>() as u32;
        let mut metrics = NONCLIENTMETRICSW {
            cbSize: size,
            ..Default::default()
        };
        let ok = unsafe {
            SystemParametersInfoForDpi(
                SPI_GETNONCLIENTMETRICS,
                size,
                (&mut metrics as *mut NONCLIENTMETRICSW).cast(),
                0,
                dpi,
            )
        };
        if ok == 0 {
            return Err(io::Error::last_os_error());
        }
        let mut font = metrics.lfMessageFont;
        let mut result = Self(unsafe { CreateFontIndirectW(&font) }, null_mut());
        font.lfWeight = 600;
        font.lfHeight = -scale(18, dpi);
        result.1 = unsafe { CreateFontIndirectW(&font) };
        if result.0.is_null() || result.1.is_null() {
            return Err(io::Error::other("시스템 글꼴을 만들 수 없습니다."));
        }
        Ok(result)
    }
}
impl Drop for Fonts {
    fn drop(&mut self) {
        for font in [self.0, self.1] {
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

pub(super) struct Window {
    pub(super) hwnd: HWND,
    children: Vec<Child>,
    fonts: Fonts,
    dpi: u32,
    height: i32,
    caption: String,
}

impl Drop for Window {
    fn drop(&mut self) {
        // Destroy the children while their fonts are still alive.
        unsafe {
            KillTimer(self.hwnd, TICK);
            DestroyWindow(self.hwnd);
        }
    }
}

impl Window {
    pub(super) fn new(theme: usize) -> io::Result<Self> {
        let instance = unsafe { GetModuleHandleW(null()) };
        // MAKEINTRESOURCEW(101) names the executable's shared group icon.
        let icon = unsafe { LoadIconW(instance, 101usize as *const u16) };
        let class = WNDCLASSW {
            hInstance: instance,
            lpszClassName: CLASS,
            lpfnWndProc: Some(procedure),
            hCursor: unsafe { LoadCursorW(null_mut(), IDC_ARROW) },
            hIcon: if icon.is_null() {
                unsafe { LoadIconW(null_mut(), IDI_APPLICATION) }
            } else {
                icon
            },
            ..Default::default()
        };
        let init = INITCOMMONCONTROLSEX {
            dwSize: size_of::<INITCOMMONCONTROLSEX>() as u32,
            dwICC: ICC_PROGRESS_CLASS,
        };
        if unsafe { InitCommonControlsEx(&init) } == 0 {
            return Err(io::Error::other("진행 표시줄 초기화 실패"));
        }
        if unsafe { RegisterClassW(&class) } == 0 {
            let error = io::Error::last_os_error();
            if error.raw_os_error() != Some(1410) {
                return Err(error);
            }
        }
        let fonts = Fonts::new(unsafe { GetDpiForSystem() })?;
        let hwnd = unsafe {
            CreateWindowExW(
                WS_EX_CONTROLPARENT,
                CLASS,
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
        let mut ui = Self {
            hwnd,
            children: Vec::new(),
            fonts,
            dpi: 0,
            height: 0,
            caption: String::new(),
        };
        for &(id, kind, label) in CONTROLS {
            let (class, style) = match kind {
                // SS_NOPREFIX | SS_CENTERIMAGE | SS_ENDELLIPSIS
                Kind::Text | Kind::Head => (w!("STATIC"), 0x80 | 0x200 | 0x4000),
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
                        | WS_BORDER
                        | WS_VSCROLL
                        | WS_HSCROLL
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
                Kind::Edit => (w!("EDIT"), WS_TABSTOP | WS_BORDER | ES_AUTOHSCROLL as u32),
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
            match kind {
                Kind::Bar => {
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
            DragAcceptFiles(hwnd, 1);
        }
        if unsafe { SetTimer(hwnd, TICK, 125, None) } == 0 {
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

    pub(super) fn show(&self) {
        unsafe {
            ShowWindow(self.hwnd, SW_SHOWNORMAL);
            UpdateWindow(self.hwnd);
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
        unsafe {
            SetFocus(self.handle(id));
        }
    }

    pub(super) fn update_dpi(&mut self) -> io::Result<()> {
        let dpi = unsafe { GetDpiForWindow(self.hwnd) }.max(96);
        if self.dpi != dpi {
            let fonts = Fonts::new(dpi)?;
            for &(id, kind, _) in CONTROLS {
                let font = if kind == Kind::Head { fonts.1 } else { fonts.0 };
                self.send(id, WM_SETFONT, font as usize, 1);
            }
            self.dpi = dpi;
            self.fonts = fonts;
            self.height = 0;
        }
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
        unsafe {
            DwmSetWindowAttribute(
                self.hwnd,
                DWMWA_USE_IMMERSIVE_DARK_MODE as u32,
                (&dark_mode as *const i32).cast(),
                size_of::<i32>() as u32,
            );
        }
        for &(id, kind, _) in CONTROLS {
            if matches!(kind, Kind::Bar | Kind::Check) {
                unsafe {
                    SetWindowTheme(self.handle(id), w!(""), w!(""));
                }
            }
            if kind == Kind::Bar {
                self.send(id, PBM_SETBKCOLOR, 0, palette.line as isize);
                self.send(
                    id,
                    PBM_SETBARCOLOR,
                    0,
                    if dark { rgb(0x58afff) } else { palette.accent } as isize,
                );
            }
        }
        unsafe {
            RedrawWindow(
                self.hwnd,
                null(),
                null_mut(),
                RDW_INVALIDATE | RDW_ERASE | RDW_ALLCHILDREN,
            );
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
                EnableWindow(c.hwnd, enable.into());
            }
            c.enabled = enable;
        }
    }
    fn caption(&mut self, text: &str) {
        if self.caption != text {
            unsafe {
                SetWindowTextW(self.hwnd, wide(text).as_ptr());
            }
            self.caption = text.to_owned();
        }
    }
    fn text(&mut self, id: Id, text: &str) {
        let child = &mut self.children[id as usize];
        if child.text != text {
            unsafe {
                SetWindowTextW(child.hwnd, wide(text).as_ptr());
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
                right: scale(WIDTH, self.dpi),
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
        }
        Ok(())
    }
}
