//! Custom painting for native controls. The standard control procedures retain
//! keyboard, accessibility, selection, edit, and drop-down behaviour.
use super::*;
use windows_sys::Win32::{
    Foundation::SIZE,
    UI::Shell::{DefSubclassProc, RemoveWindowSubclass},
};

thread_local! {
    // Borrowed from Window and replaced as a group before old fonts are freed.
    pub(super) static FONTS: Cell<[HFONT; 4]> = const { Cell::new([null_mut(); 4]) };
    static HOT: Cell<HWND> = const { Cell::new(null_mut()) };
}

pub(super) fn ink(child: HWND, colors: Colors) -> u32 {
    let index = (unsafe { GetDlgCtrlID(child) } as usize).wrapping_sub(FIRST_ID);
    match CONTROLS.get(index).map(|c| c.0) {
        Some(
            Id::DurationLabel
            | Id::Hint
            | Id::Session
            | Id::ShellNote
            | Id::ShellState
            | Id::VerifyNote
            | Id::SourceMeta
            | Id::TargetMeta
            | Id::From
            | Id::To
            | Id::Timing
            | Id::FileRate,
        ) => colors.muted,
        _ => colors.text,
    }
}

fn rounded(dc: HDC, r: RECT, diameter: i32, fill: u32, edge: u32) {
    unsafe {
        SelectObject(dc, brush(dc, fill));
        SelectObject(dc, GetStockObject(DC_PEN));
        SetDCPenColor(dc, edge);
        RoundRect(dc, r.left, r.top, r.right, r.bottom, diameter, diameter);
    }
}

pub(super) fn background(hwnd: HWND, dc: HDC, c: Colors) {
    // Use the actual child bounds. This also works when a DPI change rounds
    // the left and right gutters to different physical pixel widths.
    unsafe {
        let saved = SaveDC(dc);
        let dpi = GetDpiForWindow(hwnd);
        for (id, padding) in [(Id::Sources, 10), (Id::Destination, 8)] {
            let child = GetDlgItem(hwnd, (FIRST_ID + id as usize) as i32);
            let mut r = RECT::default();
            if child.is_null() || IsWindowVisible(child) == 0 || GetWindowRect(child, &mut r) == 0 {
                continue;
            }
            MapWindowPoints(null_mut(), hwnd, (&mut r as *mut RECT).cast(), 2);
            InflateRect(&mut r, scale(12, dpi), scale(padding, dpi));
            let edge = if GetFocus() == child {
                c.highlight
            } else {
                c.line
            };
            rounded(dc, r, scale(14, dpi), c.field, edge);
        }
        let visible = |id| {
            let child = GetDlgItem(hwnd, (FIRST_ID + id as usize) as i32);
            !child.is_null() && IsWindowVisible(child) != 0
        };
        let lines: &[i32] = if visible(Id::Back) {
            &[58, 133, 211, 318, 374]
        } else if visible(Id::Start) {
            &[318]
        } else {
            &[]
        };
        for &y in lines {
            let r = RECT {
                left: scale(22, dpi),
                top: scale(y, dpi),
                right: scale(WIDTH - 22, dpi),
                bottom: scale(y, dpi) + 1,
            };
            FillRect(dc, &r, brush(dc, c.line));
        }
        if saved != 0 {
            RestoreDC(dc, saved);
        }
    }
}

pub(super) fn text(dc: HDC, mut r: RECT, value: &[u16], color: u32, align: u32) {
    unsafe {
        SetBkMode(dc, TRANSPARENT as i32);
        SetTextColor(dc, color);
        DrawTextW(
            dc,
            value.as_ptr(),
            value.len() as i32,
            &mut r,
            DT_SINGLELINE | DT_VCENTER | DT_NOPREFIX | DT_END_ELLIPSIS | align,
        );
    }
}

fn icon(dc: HDC, r: RECT, glyph: u16, color: u32) {
    unsafe {
        let old = SelectObject(dc, FONTS.get()[3]);
        text(dc, r, &[glyph], color, DT_CENTER);
        SelectObject(dc, old);
    }
}

fn glyph(id: Id, label: &[u16]) -> Option<u16> {
    use Id::*;
    let first = label.first().copied()?;
    Some(match id {
        AddFiles => 0xe710,
        AddFolder | Browse => 0xe838,
        Paste => 0xe77f,
        Clear => 0xe74d,
        Settings => 0xe713,
        Jobs => 0xe8fd,
        Back => 0xe72b,
        Start => 0xe72a,
        Details if first == '상' as u16 => 0xe70d,
        Details => 0xe70e,
        Pause if first == '재' as u16 => 0xe768,
        Pause => 0xe769,
        Save => 0xe74e,
        Update if first == '업' as u16 => 0xe896,
        Update if first == '취' as u16 => 0xe711,
        Update => 0xe72c,
        Retry => 0xe72c,
        _ => return None,
    })
}

pub(super) fn button(item: &DRAWITEMSTRUCT, c: Colors) {
    let Some(&(id, _, _)) = CONTROLS.get((item.CtlID as usize).wrapping_sub(FIRST_ID)) else {
        return;
    };
    let dc = item.hDC;
    let hwnd = item.hwndItem;
    let primary = matches!(id, Id::Start | Id::Keep | Id::Close | Id::Save | Id::Retry);
    let flat = matches!(
        id,
        Id::Settings | Id::Jobs | Id::Details | Id::Clear | Id::Back
    );
    let hot = HOT.get() == hwnd;
    let (fill, edge, ink) = if item.itemState & ODS_DISABLED != 0 {
        (c.line, c.line, c.muted)
    } else if item.itemState & ODS_SELECTED != 0 || (primary && hot) {
        (c.pressed, c.pressed, rgb(0xffffff))
    } else if primary {
        (c.accent, c.accent, rgb(0xffffff))
    } else if hot {
        (c.hover, c.highlight, c.text)
    } else if flat {
        (c.bg, c.bg, if id == Id::Clear { c.muted } else { c.text })
    } else {
        (c.button, c.line, c.text)
    };
    let mut r = item.rcItem;
    unsafe {
        let saved = SaveDC(dc);
        let dpi = GetDpiForWindow(hwnd);
        FillRect(dc, &r, brush(dc, c.bg));
        let focus = item.itemState & (ODS_FOCUS | ODS_NOFOCUSRECT) == ODS_FOCUS;
        let border = if focus && !primary { c.highlight } else { edge };
        rounded(dc, r, scale(14, dpi), fill, border);
        if focus && primary {
            let mut inner = r;
            let inset = scale(3, dpi);
            InflateRect(&mut inner, -inset, -inset);
            rounded(dc, inner, scale(9, dpi), fill, ink);
        }
        SelectObject(dc, SendMessageW(hwnd, WM_GETFONT, 0, 0) as HFONT);
        let mut label = [0u16; 96];
        let n = GetWindowTextW(hwnd, label.as_mut_ptr(), label.len() as i32);
        let label = &label[..n.max(0) as usize];
        let mut sz = SIZE::default();
        GetTextExtentPoint32W(dc, label.as_ptr(), n, &mut sz);
        let gap = scale(22, dpi);
        if let Some(g) = glyph(id, label)
            && sz.cx + gap + scale(6, dpi) <= r.right - r.left
        {
            let mut glyph_box = r;
            glyph_box.left += (r.right - r.left - sz.cx - gap) / 2;
            glyph_box.right = glyph_box.left + scale(16, dpi);
            icon(
                dc,
                glyph_box,
                g,
                if id == Id::Details && fill == c.bg {
                    c.highlight
                } else {
                    ink
                },
            );
            r.left += gap;
        }
        text(dc, r, label, ink, DT_CENTER);
        if saved != 0 {
            RestoreDC(dc, saved);
        }
    }
}

fn toggle(hwnd: HWND, dc: HDC, mut r: RECT, c: Colors, dpi: u32) {
    unsafe {
        let checked = SendMessageW(hwnd, BM_GETCHECK, 0, 0) == BST_CHECKED as isize;
        let enabled = IsWindowEnabled(hwnd) != 0;
        let mut label = [0u16; 128];
        let n = GetWindowTextW(hwnd, label.as_mut_ptr(), label.len() as i32);
        let h = scale(22, dpi);
        let w = scale(42, dpi);
        let y = (r.bottom - h) / 2;
        let track = RECT {
            left: r.right - w,
            right: r.right,
            top: y,
            bottom: y + h,
        };
        let track_color = if enabled && checked { c.accent } else { c.line };
        let focus = GetFocus() == hwnd
            && SendMessageW(hwnd, WM_QUERYUISTATE, 0, 0) & UISF_HIDEFOCUS as isize == 0;
        rounded(
            dc,
            track,
            h,
            track_color,
            if focus { c.text } else { track_color },
        );
        let inset = scale(3, dpi);
        let x = if checked { track.right - h } else { track.left };
        let knob = RECT {
            left: x + inset,
            right: x + h - inset,
            top: y + inset,
            bottom: y + h - inset,
        };
        let fill = if !enabled {
            c.bg
        } else if checked {
            rgb(0xffffff)
        } else {
            c.muted
        };
        rounded(dc, knob, h, fill, fill);
        r.right = track.left - scale(8, dpi);
        text(
            dc,
            r,
            &label[..n.max(0) as usize],
            if enabled { c.text } else { c.muted },
            DT_LEFT,
        );
    }
}

fn meter(dc: HDC, r: RECT, position: u32, track: u32, fill: u32) {
    let radius = r.bottom - r.top;
    rounded(dc, r, radius, track, track);
    if position > 0 {
        let right = progress_width(r.right, position);
        rounded(dc, RECT { right, ..r }, radius, fill, fill);
    }
}

fn field(hwnd: HWND, dc: HDC, r: RECT, id: Id, c: Colors) {
    unsafe {
        let dpi = GetDpiForWindow(hwnd);
        let mut label = [0u16; 512];
        match id {
            id if id.is_toggle() => toggle(hwnd, dc, r, c, dpi),
            Id::Source | Id::Target => {
                // Keep the full text in the read-only edit for selection and accessibility.
                let mut path = vec![0u16; GetWindowTextLengthW(hwnd) as usize + 1];
                let n = GetWindowTextW(hwnd, path.as_mut_ptr(), path.len() as i32);
                let mut area = r;
                SendMessageW(hwnd, EM_GETRECT, 0, (&mut area as *mut RECT) as isize);
                SetBkMode(dc, TRANSPARENT as i32);
                SetTextColor(dc, c.text);
                DrawTextW(
                    dc,
                    path.as_ptr(),
                    n,
                    &mut area,
                    DT_SINGLELINE | DT_NOPREFIX | DT_PATH_ELLIPSIS,
                );
            }
            Id::Bar => {
                let (whole, work) = graph::bars();
                let ink = graph::ink(c);
                let split = scale(view::BAR_HEIGHT, dpi).min(r.bottom);
                meter(dc, RECT { bottom: split, ..r }, whole, c.line, ink);
                if let Some(v) = work {
                    let track = graph::mix(c.bg, c.line, 0.6);
                    let fill = graph::mix(c.bg, ink, 0.55);
                    meter(dc, RECT { top: split, ..r }, v, track, fill);
                }
            }
            Id::FileBar => {
                let v = SendMessageW(hwnd, PBM_GETPOS, 0, 0).clamp(0, 1000) as u32;
                meter(dc, r, v, c.line, c.highlight);
            }
            _ => {
                let edge = if GetFocus() == hwnd {
                    c.highlight
                } else {
                    c.line
                };
                rounded(dc, r, scale(14, dpi), c.field, edge);
                let n = GetWindowTextW(hwnd, label.as_mut_ptr(), label.len() as i32);
                let arrow = RECT {
                    left: r.right - scale(34, dpi),
                    ..r
                };
                icon(dc, arrow, 0xe70d, c.muted);
                let area = RECT {
                    left: scale(12, dpi),
                    right: arrow.left,
                    ..r
                };
                text(dc, area, &label[..n.max(0) as usize], c.text, DT_LEFT);
            }
        }
    }
}

fn cue(dc: HDC, mut r: RECT, id: Id, c: Colors, dpi: u32) {
    if id == Id::Sources {
        let center = r.bottom / 2;
        icon(
            dc,
            RECT {
                bottom: center - scale(6, dpi),
                top: center - scale(30, dpi),
                ..r
            },
            0xe898,
            c.highlight,
        );
        r.top = center;
        r.bottom = center + scale(26, dpi);
        let msg = "파일이나 폴더를 끌어 놓거나 경로를 한 줄씩 입력하세요.";
        text(
            dc,
            r,
            &msg.encode_utf16().collect::<Vec<_>>(),
            c.muted,
            DT_CENTER,
        );
    } else {
        let msg = "폴더 경로를 입력하세요.";
        text(
            dc,
            r,
            &msg.encode_utf16().collect::<Vec<_>>(),
            c.muted,
            DT_LEFT,
        );
    }
}

// Subclass data contains only the control index and a path display flag.
// Never borrow the application or retain a paint DC across messages.
pub(super) unsafe extern "system" fn control(
    hwnd: HWND,
    msg: u32,
    wp: usize,
    lp: isize,
    index: usize,
    compact_path: usize,
) -> isize {
    let (id, kind, _) = CONTROLS[index];
    let edit = matches!(kind, Kind::Multi | Kind::Edit);
    let path = compact_path != 0;
    let custom = matches!(kind, Kind::Bar | Kind::Combo)
        || id.is_toggle()
        || (path && unsafe { GetFocus() } != hwnd);
    unsafe {
        if msg == WM_NCDESTROY {
            if HOT.get() == hwnd {
                HOT.set(null_mut());
            }
            RemoveWindowSubclass(hwnd, Some(control), index);
            return DefSubclassProc(hwnd, msg, wp, lp);
        }
        if kind == Kind::Button {
            if msg == WM_MOUSEMOVE && HOT.get() != hwnd {
                let mut track = TRACKMOUSEEVENT {
                    cbSize: size_of::<TRACKMOUSEEVENT>() as u32,
                    dwFlags: TME_LEAVE,
                    hwndTrack: hwnd,
                    dwHoverTime: 0,
                };
                if TrackMouseEvent(&mut track) != 0 {
                    HOT.set(hwnd);
                    InvalidateRect(hwnd, null(), 0);
                }
            } else if msg == WM_MOUSELEAVE && HOT.get() == hwnd {
                HOT.set(null_mut());
                InvalidateRect(hwnd, null(), 0);
            }
        }
        if custom && msg == WM_ERASEBKGND {
            return 1;
        }
        if custom && matches!(msg, WM_PAINT | WM_PRINTCLIENT) {
            let mut ps = PAINTSTRUCT::default();
            let dc = if msg == WM_PAINT {
                BeginPaint(hwnd, &mut ps)
            } else {
                wp as HDC
            };
            let mut r = RECT::default();
            GetClientRect(hwnd, &mut r);
            let screen = dc;
            let mut dc = null_mut();
            let buffer = if kind == Kind::Bar {
                BeginBufferedPaint(screen, &r, BPBF_COMPATIBLEBITMAP, null(), &mut dc)
            } else {
                0
            };
            if buffer == 0 {
                dc = screen;
            }
            let saved = SaveDC(dc);
            let c = COLORS.get();
            FillRect(dc, &r, brush(dc, c.bg));
            SelectObject(dc, SendMessageW(hwnd, WM_GETFONT, 0, 0) as HFONT);
            field(hwnd, dc, r, id, c);
            if saved != 0 {
                RestoreDC(dc, saved);
            }
            if buffer != 0 {
                EndBufferedPaint(buffer, 1);
            }
            if msg == WM_PAINT {
                EndPaint(hwnd, &ps);
            }
            return 0;
        }
        let result = DefSubclassProc(hwnd, msg, wp, lp);
        if path && matches!(msg, WM_SETFOCUS | WM_KILLFOCUS | WM_SETTEXT) {
            InvalidateRect(hwnd, null(), 1);
        }
        if edit && matches!(msg, WM_PAINT | WM_PRINTCLIENT) && GetWindowTextLengthW(hwnd) == 0 {
            let dc = if msg == WM_PAINT {
                GetDC(hwnd)
            } else {
                wp as HDC
            };
            let saved = SaveDC(dc);
            let mut r = RECT::default();
            GetClientRect(hwnd, &mut r);
            SelectObject(dc, SendMessageW(hwnd, WM_GETFONT, 0, 0) as HFONT);
            cue(dc, r, id, COLORS.get(), GetDpiForWindow(hwnd));
            if saved != 0 {
                RestoreDC(dc, saved);
            }
            if msg == WM_PAINT {
                ReleaseDC(hwnd, dc);
            }
        }
        if matches!(msg, WM_SETFOCUS | WM_KILLFOCUS) && edit {
            InvalidateRect(GetParent(hwnd), null(), 1);
        }
        if (custom
            && matches!(
                msg,
                WM_SETFOCUS | WM_KILLFOCUS | WM_UPDATEUISTATE | WM_LBUTTONUP | WM_KEYUP
            ))
            || (id.is_toggle() && matches!(msg, BM_SETCHECK | WM_ENABLE))
            || (kind == Kind::Combo && msg == CB_SETCURSEL)
            || (kind == Kind::Bar && msg == PBM_SETPOS)
        {
            InvalidateRect(hwnd, null(), 0);
        }
        result
    }
}
