//! Capture both views while the same folder copy is still transferring.
use super::*;
use serde_json::json;
use windows_sys::Win32::{
    Foundation::{POINT, RECT},
    Graphics::Gdi::ClientToScreen,
    UI::HiDpi::{
        DPI_AWARENESS_CONTEXT, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, GetDpiForWindow,
        SetThreadDpiAwarenessContext,
    },
};

const BAR: i32 = 118;
const COUNT: i32 = 119;
const CURRENT: i32 = 125;
const FILE_RATE: i32 = 126;
const FILE_BAR: i32 = 127;
const FORMER_RATE: i32 = 120;
const SS_TYPEMASK: isize = 0x1f;
const SS_OWNERDRAW: isize = 0x0d;

struct DpiScope(DPI_AWARENESS_CONTEXT);
impl DpiScope {
    fn enter() -> Result<Self> {
        // Use physical coordinates, like the separate PrintWindow thread.
        let previous =
            unsafe { SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) };
        if previous.is_null() {
            return Err(io::Error::last_os_error().into());
        }
        Ok(Self(previous))
    }
}

impl Drop for DpiScope {
    fn drop(&mut self) {
        // SAFETY: this is the previous context for this probe thread only.
        unsafe {
            SetThreadDpiAwarenessContext(self.0);
        }
    }
}

impl Driver {
    fn screen_bounds(&self, child: HWND) -> Result<RECT> {
        let mut r = RECT::default();
        // SAFETY: only query visible controls that belong to the spawned child.
        if !self.owns(child)
            || unsafe { IsWindowVisible(child) == 0 || GetWindowRect(child, &mut r) == 0 }
        {
            return Err("진행 화면의 표시 영역을 확인할 수 없습니다.".into());
        }
        Ok(r)
    }

    pub(super) fn record_progress(
        &mut self,
        main: HWND,
        data: &Fixture,
        elapsed: f64,
        stats: &mut Sample,
    ) -> Result<()> {
        let path = data.capture.as_deref().ok_or("진행 화면 기록 경로 누락")?;
        if matches!(self.phase, Phase::Expanded) {
            let Some(toggle) = self.control(main, DETAILS, "Button")? else {
                return Ok(());
            };
            if self.text(toggle).as_deref() != Some("간단히 보기")
                || self.visible_control(main, TIMING, "Static")?.is_none()
            {
                return Ok(());
            }
            let (Some(source), Some(target)) = (
                self.visible_control(main, SOURCE_PATH, "Edit")?,
                self.visible_control(main, TARGET_PATH, "Edit")?,
            ) else {
                return Ok(());
            };
            // There can be a short gap between two tracked files.
            let file_bar = self.visible_control(main, FILE_BAR, "msctls_progress32")?;
            let _scope = DpiScope::enter()?;
            let mut file_percent = None;
            let mut current_file = None;
            let mut bounds = None;
            if data.case == Case::Details {
                let Some(bar) = file_bar else {
                    return Ok(());
                };
                // Only the percentage is stable across size units. File and
                // transfer speeds can fluctuate independently between ticks.
                let rate = self
                    .visible_control(main, FILE_RATE, "Static")?
                    .and_then(|h| self.text(h));
                file_percent = rate
                    .as_deref()
                    .and_then(|s| s.strip_prefix("현재 파일"))
                    .and_then(|s| s.split_once('%'))
                    .and_then(|(n, _)| n.trim().parse::<u32>().ok())
                    .filter(|pct| (1..100).contains(pct));
                if file_percent.is_none() {
                    return Ok(());
                }
                let Some(name) = self
                    .visible_control(main, CURRENT, "Edit")?
                    .and_then(|h| self.text(h))
                    .filter(|s| !s.is_empty())
                else {
                    return Ok(());
                };
                // Compare the entire control text against the source manifest.
                // Taking file_name() here would let a full path pass unnoticed.
                if !data.is_source_name(&name) {
                    return Err("현재 파일에 시험 파일명만 표시되어야 합니다.".into());
                }
                current_file = Some(name);
                // Ellipses belong only to painting. WM_GETTEXT must still
                // return each full path for selection and accessibility.
                for (control, expected) in [(source, &data.input), (target, &data.destination)] {
                    let path = expected.to_str().ok_or("시험 경로 인코딩 오류")?;
                    if !self
                        .text(control)
                        .is_some_and(|s| s.eq_ignore_ascii_case(path))
                    {
                        return Err(format!(
                            "상세 보기에서 전체 경로가 유지되지 않았습니다. {path}"
                        )
                        .into());
                    }
                }
                bounds = Some(self.screen_bounds(bar)?);
            } else if file_bar.is_none() && self.since.elapsed() < Duration::from_millis(400) {
                return Ok(());
            }
            let frame = crate::capture::print(self.pid, main)?;
            // A new file can start between WM_GETTEXT and PrintWindow. Retry
            // without writing a blank or completely filled file-progress bar.
            if bounds.is_some_and(|r| !frame.painted(&r)) {
                return Ok(());
            }
            frame.save(&path.with_file_name("details.bmp"))?;
            if let Some(record) = &mut stats.progress_capture {
                record["details"] = json!({
                    "file":"details.bmp","elapsed_ms":elapsed,"file_bar_visible":file_bar.is_some(),
                    "file_percent":file_percent,
                });
                if let Some(name) = current_file {
                    record["details"]["current_file"] = json!(name);
                    record["details"]["full_paths_retained"] = json!(true);
                }
            }
            self.captured = true;
            return Ok(());
        }
        let Some(count) = self
            .visible_control(main, COUNT, "Static")?
            .and_then(|h| self.text(h))
        else {
            return Ok(());
        };
        let Some(completed) = count
            .split_once('/')
            .and_then(|(n, _)| n.trim().replace(',', "").parse::<usize>().ok())
        else {
            return Ok(());
        };
        let total = crate::common::SMALL_COUNT;
        if data.case == Case::Complete
            && (!(1..total).contains(&completed)
                || (elapsed < 2700. && completed * 100 < total * 55))
        {
            return Ok(());
        }
        let graph = self
            .visible_control(main, GRAPH, "Static")?
            .ok_or("속도 그래프가 보이지 않습니다.")?;
        let text = self
            .text(graph)
            .ok_or("그래프의 텍스트를 읽지 못했습니다.")?;
        let mut lines = text.split('\n').map(str::trim);
        let (Some(summary), Some(route), Some(rate), None) =
            (lines.next(), lines.next(), lines.next(), lines.next())
        else {
            return Err(format!("그래프의 상태·경로·속도 3줄이 잘못되었습니다. {text:?}").into());
        };
        let percent = summary
            .strip_prefix("복사 중")
            .and_then(|s| s.trim().strip_suffix('%'))
            .and_then(|s| s.parse::<usize>().ok())
            .filter(|pct| *pct <= 100)
            .ok_or_else(|| format!("그래프에 진행 상태와 백분율이 없습니다. {summary:?}"))?;
        if !route.split_once('→').is_some_and(|(from, to)| {
            data.input.file_name() == Some(from.trim().as_ref())
                && data.destination.file_name() == Some(to.trim().as_ref())
        }) {
            return Err(format!("그래프의 복사 경로 불일치 {route:?}").into());
        }
        // A fast transfer can skip past 55% between two UI samples. Take
        // the first available frame from 45% so there is time to expand.
        if !(1..100).contains(&percent)
            || (data.case == Case::Details && percent < 45)
            || rate.is_empty()
        {
            return Ok(());
        }
        let speed = rate
            .split_whitespace()
            .next()
            .and_then(|n| n.parse::<f64>().ok());
        if !rate.ends_with("/s") || !speed.is_some_and(|n| n.is_finite() && n > 0.) {
            return Ok(());
        }

        let _scope = DpiScope::enter()?;
        let bar = self
            .visible_control(main, BAR, "msctls_progress32")?
            .ok_or("진행 막대가 보이지 않습니다.")?;
        if !self.owns(graph)
            || unsafe { GetWindowLongPtrW(graph, GWL_STYLE) } & SS_TYPEMASK != SS_OWNERDRAW
        {
            return Err("속도 그래프가 직접 그리는 Static 컨트롤이 아닙니다.".into());
        }
        let bar = self.screen_bounds(bar)?;
        let graph = self.screen_bounds(graph)?;
        let footer = |id, caption| -> Result<RECT> {
            let button = self
                .control(main, id, "Button")?
                .ok_or_else(|| format!("진행창에 {caption} 버튼이 없습니다."))?;
            if self.text(button).as_deref() != Some(caption) {
                return Err(format!("진행창 버튼 문구 불일치 {id}").into());
            }
            self.screen_bounds(button)
        };
        let details = footer(DETAILS, "상세 보기")?;
        let pause = footer(PAUSE, "일시정지")?;
        // Include disabled controls. The compact single-job layout has only
        // two visible buttons and no separate status / transfer rate labels.
        if let Some(extra) = self
            .find(main, std::ptr::null(), |h| {
                matches!(
                    unsafe { GetDlgCtrlID(h) },
                    NEW_JOB | CANCEL | SUMMARY | FORMER_RATE
                )
            })
            .or_else(|| {
                self.find(main, w!("Button"), |h| {
                    !matches!(unsafe { GetDlgCtrlID(h) }, DETAILS | PAUSE)
                })
            })
        {
            return Err(format!(
                "진행창에 불필요한 컨트롤이 보입니다. ID {}",
                unsafe { GetDlgCtrlID(extra) }
            )
            .into());
        }
        let mut client = RECT::default();
        let mut origin = POINT::default();
        // SAFETY: all output slots remain live for these synchronous queries.
        if !self.owns(main)
            || unsafe {
                GetClientRect(main, &mut client) == 0 || ClientToScreen(main, &mut origin) == 0
            }
        {
            return Err("진행창 클라이언트 크기를 읽지 못했습니다.".into());
        }
        let dpi = unsafe { GetDpiForWindow(main) } as i32;
        if dpi <= 0 {
            return Err("진행창 DPI 확인 실패".into());
        }
        let logical = |px: i32| (px * 96 + dpi / 2) / dpi;
        let width = logical(client.right);
        let height = logical(client.bottom);
        let rect = |r: &RECT| {
            [
                r.left - origin.x,
                r.top - origin.y,
                r.right - r.left,
                r.bottom - r.top,
            ]
        };
        let inside = |r: &RECT| {
            let [x, y, w, h] = rect(r);
            x >= 0 && y >= 0 && w > 2 && h > 2 && x + w <= client.right && y + h <= client.bottom
        };
        let frame = crate::capture::save(self.pid, main, path)?;
        let bar_painted = frame.painted(&bar);
        let graph_painted = frame.painted(&graph);
        stats.progress_capture = Some(json!({
            "file":"progress.bmp","elapsed_ms":elapsed,"files":completed,"speed":rate,
            "status":summary,"percent":percent,"route":route,
            "dpi":dpi,"client_96dpi":[width,height],"bar_xywh_px":rect(&bar),
            "graph_xywh_px":rect(&graph),"bar_painted":bar_painted,"graph_painted":graph_painted,
            "details_xywh_px":rect(&details),"pause_xywh_px":rect(&pause),
        }));
        if !(447..=449).contains(&width) || !(228..=250).contains(&height) {
            return Err(format!("진행창 크기 불일치  96 DPI 기준 {width}×{height}").into());
        }
        let near_size = |r: &RECT, w: i32, h: i32| {
            (logical(r.right - r.left) - w).abs() <= 1 && (logical(r.bottom - r.top) - h).abs() <= 1
        };
        if !inside(&bar)
            || !inside(&graph)
            || (logical(bar.top - graph.bottom) - 8).abs() > 1
            || bar.left != graph.left
            || bar.right != graph.right
            || !near_size(&bar, 408, 8)
            || !near_size(&graph, 408, 124)
        {
            return Err("진행 막대와 그래프의 위치 또는 크기가 맞지 않습니다.".into());
        }
        if details.right > pause.left
            || [&details, &pause].iter().any(|r| {
                !inside(r)
                    || r.top < bar.bottom
                    || logical(r.right - r.left) > 94
                    || logical(r.bottom - r.top) > 28
            })
        {
            return Err("진행창 하단 버튼의 위치 또는 크기가 맞지 않습니다.".into());
        }
        if !bar_painted || !graph_painted {
            return Err("진행 화면에서 막대 또는 그래프의 내부가 단색입니다.".into());
        }
        if !self.click(main, DETAILS, Some("상세 보기"))? {
            return Err("진행 창에서 상세 보기를 열 수 없습니다.".into());
        }
        self.transition(Phase::Expanded);
        Ok(())
    }
}
