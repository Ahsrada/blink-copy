//! Print the probe's own top-level window into a private bitmap. Never sample
//! display pixels or fall back to a desktop capture if printing fails.
use super::Result;
use std::{fs::File, io::Write, path::Path, ptr::null_mut, sync::mpsc, thread, time::Duration};
use windows_sys::Win32::{
    Foundation::{HWND, RECT},
    Graphics::Gdi::{
        BI_RGB, BITMAPINFO, BITMAPINFOHEADER, CreateCompatibleDC, CreateDIBSection, DIB_RGB_COLORS,
        DeleteDC, DeleteObject, GdiFlush, SelectObject,
    },
    Storage::Xps::PrintWindow,
    UI::{
        HiDpi::{DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, SetThreadDpiAwarenessContext},
        WindowsAndMessaging::{
            GetClassNameW, GetWindowRect, GetWindowThreadProcessId, IsWindowVisible,
        },
    },
};

pub(super) fn save(pid: u32, hwnd: HWND, path: &Path) -> Result<()> {
    // PrintWindow is synchronous. A hung UI must not block the probe indefinitely.
    let (tx, rx) = mpsc::sync_channel(1);
    let raw = hwnd as usize;
    thread::spawn(move || {
        let _ = tx.send(bitmap(pid, raw as HWND));
    });
    let bytes = rx.recv_timeout(Duration::from_secs(4))??;
    File::create_new(path)?.write_all(&bytes)?;
    eprintln!("GUI 시험 화면  {}", path.display());
    Ok(())
}

fn owned(pid: u32, hwnd: HWND) -> bool {
    let mut actual = 0;
    let mut class = [0u16; 64];
    // SAFETY: outputs are stack buffers. Read the class only for our own PID.
    unsafe {
        if GetWindowThreadProcessId(hwnd, &mut actual) == 0
            || actual != pid
            || IsWindowVisible(hwnd) == 0
        {
            return false;
        }
        let count = GetClassNameW(hwnd, class.as_mut_ptr(), class.len() as i32);
        String::from_utf16_lossy(&class[..count as usize]) == "BlinkCopy.Main"
    }
}

fn bitmap(pid: u32, hwnd: HWND) -> Result<Vec<u8>> {
    let mut rect = RECT::default();
    // SAFETY: the DPI context is local to this short-lived capture thread.
    unsafe {
        SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
    }
    if !owned(pid, hwnd) || unsafe { GetWindowRect(hwnd, &mut rect) } == 0 {
        return Err("시험 프로세스의 표시 창을 확인할 수 없습니다.".into());
    }
    let (width, height) = (rect.right - rect.left, rect.bottom - rect.top);
    if !(1..=4096).contains(&width) || !(1..=4096).contains(&height) {
        return Err("지원하지 않는 창 크기입니다.".into());
    }
    let size = (width * height * 4) as u32;
    let info = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: width,
            biHeight: -height,
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB,
            biSizeImage: size,
            ..Default::default()
        },
        ..Default::default()
    };
    let mut bytes = vec![0u8; 54 + size as usize];
    // SAFETY: 32 bpp entails no row padding. Initialize every pixel before
    // printing, flush GDI before reading the DIB and release both GDI handles.
    let ok = unsafe {
        let dc = CreateCompatibleDC(null_mut());
        if dc.is_null() {
            return Err("메모리 DC 생성 실패".into());
        }
        let mut pixels = null_mut();
        let dib = CreateDIBSection(dc, &info, DIB_RGB_COLORS, &mut pixels, null_mut(), 0);
        if dib.is_null() {
            DeleteDC(dc);
            return Err("창 비트맵 생성 실패".into());
        }
        let old = SelectObject(dc, dib);
        let mut ok = false;
        if !old.is_null() && !pixels.is_null() {
            pixels.cast::<u8>().write_bytes(0, size as usize);
            ok = owned(pid, hwnd)
                && PrintWindow(hwnd, dc, 0) != 0
                && GdiFlush() != 0
                && owned(pid, hwnd);
            if ok {
                bytes[54..].copy_from_slice(std::slice::from_raw_parts(
                    pixels.cast::<u8>(),
                    size as usize,
                ));
            }
            SelectObject(dc, old);
        }
        DeleteDC(dc);
        DeleteObject(dib);
        ok
    };
    if !ok
        || bytes[54..]
            .as_chunks::<4>()
            .0
            .iter()
            .all(|p| p[..3] == bytes[54..57])
    {
        return Err("시험 창 그리기에 실패했습니다.".into());
    }
    // BITMAPFILEHEADER followed by a top-down BITMAPINFOHEADER and BGRX data.
    bytes[..2].copy_from_slice(b"BM");
    bytes[2..6].copy_from_slice(&(54 + size).to_le_bytes());
    bytes[10..14].copy_from_slice(&54u32.to_le_bytes());
    bytes[14..18].copy_from_slice(&40u32.to_le_bytes());
    bytes[18..22].copy_from_slice(&width.to_le_bytes());
    bytes[22..26].copy_from_slice(&(-height).to_le_bytes());
    bytes[26..28].copy_from_slice(&1u16.to_le_bytes());
    bytes[28..30].copy_from_slice(&32u16.to_le_bytes());
    bytes[34..38].copy_from_slice(&size.to_le_bytes());
    for pixel in bytes[54..].as_chunks_mut::<4>().0 {
        pixel[3] = 255;
    }
    Ok(bytes)
}
