//! Paint a top-down DIB in one blit. Only plain values survive WM_DRAWITEM,
//! never the borrowed DC or a reference to the queue.
use super::*;
use history::Sample;
use std::time::Instant;
use view::GRAPH_HEIGHT;

const PLOT_TOP: i32 = 38;

const PACE: f64 = 14.;

#[derive(Clone, Copy, Default)]
struct Ease {
    value: f64,
    velocity: f64,
}

impl Ease {
    fn at(value: f64) -> Self {
        Self {
            value,
            velocity: 0.,
        }
    }

    fn step(&mut self, target: f64, seconds: f64, close: f64) -> bool {
        let offset = self.value - target;
        if offset.abs() <= close && self.velocity.abs() <= close * PACE {
            *self = Self::at(target);
            return false;
        }
        let drift = (self.velocity + PACE * offset) * seconds;
        let fade = (-PACE * seconds).exp();
        let next = (offset + drift) * fade;
        if next * offset < 0. {
            *self = Self::at(target);
        } else {
            self.value = target + next;
            self.velocity = (self.velocity - PACE * drift) * fade;
        }
        true
    }
}

#[derive(Default)]
struct Plot {
    job: JobId,
    samples: Vec<Sample>,
    note: &'static str,
    position: u32,
    tip: Ease,
    peak: Ease,
    levels: Vec<Ease>,
    work: Option<(u32, Ease)>,
    done: bool,
    glow: Ease,
    frame: Option<Instant>,
}

impl Plot {
    fn top(&self) -> f64 {
        self.samples.iter().map(|p| p.speed).fold(0., f64::max)
    }

    fn full(&self) -> bool {
        self.done && self.tip.value >= 995.
    }

    fn settle(&mut self) {
        self.tip = Ease::at(self.position.into());
        self.peak = Ease::at(self.top());
        self.levels.clear();
        self.levels
            .extend(self.samples.iter().map(|p| Ease::at(p.speed)));
        if let Some((target, shown)) = &mut self.work {
            *shown = Ease::at((*target).into());
        }
        self.glow = Ease::at(self.done.into());
        self.frame = None;
    }

    fn step(&mut self, seconds: f64) -> bool {
        let top = self.top();
        let close = top * 0.002;
        let fill = if self.done { seconds * 2. } else { seconds };
        let mut moving = self.tip.step(self.position.into(), fill, 0.05);
        moving |= self.peak.step(top, seconds, close);
        moving |= self.glow.step(self.full().into(), seconds, 0.002);
        for (level, sample) in self.levels.iter_mut().zip(&self.samples) {
            moving |= level.step(sample.speed, seconds, close);
        }
        if let Some((target, shown)) = &mut self.work {
            moving |= shown.step((*target).into(), seconds, 0.05);
        }
        moving
    }

    fn shown(&self) -> Vec<Sample> {
        self.samples
            .iter()
            .zip(&self.levels)
            .map(|(sample, level)| Sample {
                speed: level.value,
                ..*sample
            })
            .collect()
    }
}

thread_local! {
    static PLOT: RefCell<Plot> = RefCell::default();
    static BUFFER: Cell<Vec<u32>> = const { Cell::new(Vec::new()) };
}

pub(super) fn update(
    job: JobId,
    samples: &[Sample],
    status: Status,
    position: u32,
    downloading: bool,
    work: Option<u32>,
    done: bool,
) -> bool {
    let note = match status {
        Status::Queued => "작업 시작 대기 중",
        Status::Running if downloading => "다운로드 후 복사 속도를 표시합니다.",
        Status::Running => "전송 속도 측정 중",
        Status::Paused => "일시정지",
        _ => "기록된 전송 속도가 없습니다.",
    };
    // Cancellation can retire in-flight bytes between meter samples.
    let samples = &samples[..samples.partition_point(|p| p.position <= position)];
    PLOT.with_borrow_mut(|plot| {
        let changed = plot.job != job
            || plot.position != position
            || plot.done != done
            || plot.note != note
            || plot.samples != samples
            || plot.work.map(|(target, _)| target) != work;
        if !changed {
            return false;
        }
        plot.position = position;
        plot.done = done;
        plot.note = note;
        plot.work = work.map(|target| {
            let shown = match plot.work {
                Some((before, shown)) if before <= target => shown,
                _ => Ease::default(),
            };
            (target, shown)
        });
        plot.samples.clear();
        plot.samples.extend_from_slice(samples);
        if plot.job != job {
            plot.job = job;
            plot.settle();
        } else {
            if plot.peak.value == 0. {
                plot.peak = Ease::at(plot.top());
            }
            let level = plot.levels.last().copied().unwrap_or_default();
            plot.levels.resize(samples.len(), level);
        }
        true
    })
}

pub(super) fn start() -> bool {
    PLOT.with_borrow_mut(|plot| {
        let mut enabled = 1i32;
        unsafe {
            SystemParametersInfoW(SPI_GETCLIENTAREAANIMATION, 0, (&raw mut enabled).cast(), 0);
        }
        if enabled == 0 {
            plot.settle();
            return false;
        }
        plot.frame.replace(Instant::now()).is_none()
    })
}

pub(super) fn advance() -> bool {
    PLOT.with_borrow_mut(|plot| {
        let now = Instant::now();
        let Some(before) = plot.frame.replace(now) else {
            return false;
        };
        let moving = plot.step((now - before).as_secs_f64());
        if !moving {
            plot.frame = None;
        }
        moving
    })
}

pub(super) fn full() -> bool {
    PLOT.with_borrow(Plot::full)
}

pub(super) fn ink(colors: Colors) -> u32 {
    let glow = PLOT.with_borrow(|plot| plot.glow.value);
    mix(colors.highlight, colors.done, glow as f32)
}

pub(super) fn bars() -> (u32, Option<u32>) {
    PLOT.with_borrow(|plot| {
        let round = |shown: Ease| shown.value.round() as u32;
        (round(plot.tip), plot.work.map(|(_, shown)| round(shown)))
    })
}

pub(super) fn draw(item: &DRAWITEMSTRUCT, colors: Colors) {
    let r = item.rcItem;
    let w = r.right.saturating_sub(r.left);
    let h = r.bottom.saturating_sub(r.top);
    if w <= 0 || h <= 0 {
        return;
    }

    // Bound the reusable pixel buffer to 4 MiB even at very high scale.
    let width = w.clamp(16, 2048) as usize;
    let height = h.clamp(12, 512) as usize;
    let mut pixels = BUFFER.take();
    let count = width * height;
    if pixels
        .try_reserve_exact(count.saturating_sub(pixels.len()))
        .is_err()
    {
        BUFFER.set(pixels);
        return;
    }
    pixels.resize(count, 0);
    let plotted = Colors {
        highlight: ink(colors),
        ..colors
    };
    let empty = PLOT.with_borrow(|plot| {
        paint(
            &mut pixels,
            width,
            &plot.shown(),
            plot.peak.value,
            plot.tip.value,
            plotted,
        );
        plot.samples.is_empty().then_some(plot.note)
    });

    let info = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: width as i32,
            biHeight: -(height as i32),
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB,
            ..Default::default()
        },
        ..Default::default()
    };
    // Paint the line, grid and labels as a single frame, so the labels never
    // disappear between the background blit and the last text draw.
    let mut caption = [0u16; 512];
    unsafe {
        let len = GetWindowTextW(item.hwndItem, caption.as_mut_ptr(), caption.len() as i32);
        let dpi = GetDpiForWindow(item.hwndItem).max(96);
        let mut dc = null_mut();
        let buffer = BeginBufferedPaint(item.hDC, &r, BPBF_COMPATIBLEBITMAP, null(), &mut dc);
        if buffer == 0 {
            dc = item.hDC;
        }
        let saved = SaveDC(dc);
        // Each row is exactly width DWORDs, with no palette or padding.
        StretchDIBits(
            dc,
            r.left,
            r.top,
            w,
            h,
            0,
            0,
            width as i32,
            height as i32,
            pixels.as_ptr().cast(),
            &info,
            DIB_RGB_COLORS,
            SRCCOPY,
        );
        labels(dc, &caption[..len.max(0) as usize], colors, dpi, empty);
        if saved != 0 {
            RestoreDC(dc, saved);
        }
        if buffer != 0 {
            EndBufferedPaint(buffer, 1);
        }
    }
    BUFFER.set(pixels);
}

fn labels(dc: HDC, caption: &[u16], colors: Colors, dpi: u32, empty: Option<&str>) {
    let mut parts = caption.split(|&ch| ch == b'\n' as u16);
    let title = parts.next().unwrap_or_default();
    let route = parts.next().unwrap_or_default();
    let speed = parts.next().unwrap_or_default();
    let [heading, body, detail, _] = paint::FONTS.get();
    let rect = |x, y, right, bottom| RECT {
        left: scale(x, dpi),
        top: scale(y, dpi),
        right: scale(right, dpi),
        bottom: scale(bottom, dpi),
    };
    unsafe {
        SelectObject(dc, heading);
        paint::text(dc, rect(10, 2, 231, 22), title, colors.text, DT_LEFT);
        SelectObject(dc, body);
        paint::text(dc, rect(231, 2, 398, 22), speed, colors.highlight, DT_RIGHT);
        SelectObject(dc, detail);
        paint::text(
            dc,
            rect(10, 22, 398, PLOT_TOP),
            route,
            colors.muted,
            DT_LEFT,
        );
    }
    if let Some(note) = empty {
        paint::text(
            dc,
            rect(10, PLOT_TOP, 398, GRAPH_HEIGHT),
            &note.encode_utf16().collect::<Vec<_>>(),
            colors.muted,
            DT_CENTER,
        );
    }
}

pub(super) fn mix(base: u32, ink: u32, alpha: f32) -> u32 {
    let weight = (alpha.clamp(0., 1.) * 256.) as u32;
    // Red and blue have a spare byte between them for the intermediate sum.
    let blend = |mask: u32| (((base & mask) * (256 - weight) + (ink & mask) * weight) >> 8) & mask;
    blend(0xff00ff) | blend(0x00ff00)
}

type Point = (f32, f32);

fn paint(
    pixels: &mut [u32],
    width: usize,
    samples: &[Sample],
    peak: f64,
    position: f64,
    colors: Colors,
) {
    let height = pixels.len() / width;
    // rgb swaps red and blue in both directions: COLORREF to DIB here.
    let field = rgb(colors.field);
    let border = rgb(colors.line);
    let grid = |y: usize| {
        mix(
            field,
            border,
            0.12 + 0.26 * (y as f32 / (height as f32 * 0.5)).min(1.),
        )
    };
    let ink = rgb(colors.highlight);
    for (y, row) in pixels.chunks_exact_mut(width).enumerate() {
        if y == 0 || y == height - 1 {
            row.fill(border);
            continue;
        }
        row.fill(field);
        for i in 1..10 {
            row[i * (width - 1) / 10] = grid(y);
        }
        row[0] = border;
        row[width - 1] = border;
    }
    for i in 1..5 {
        let y = i * (height - 1) / 5;
        let offset = y * width;
        pixels[offset + 1..offset + width - 1].fill(grid(y));
    }
    if samples.is_empty() || position <= 0. {
        return;
    }

    let scale = (height as f32 / GRAPH_HEIGHT as f32)
        .min(width as f32 / 408.)
        .max(0.5);
    // Even a peak or a change of scale must leave both text rows legible.
    let ceiling = height as f32 * PLOT_TOP as f32 / GRAPH_HEIGHT as f32;
    let inset = 4.5 * scale;
    let bottom = height as f32 - 1. - inset;
    let x_at = |pos: f64| (width as f64 * pos / 1000.).clamp(1., width as f64 - 1.) as f32;

    // The first reading covers the initial interval. The UI refreshes more
    // often than the speed meter, so hold its latest reading up to the bar.
    let reached = samples.partition_point(|p| f64::from(p.position) < position);
    let before = samples[reached.saturating_sub(1)];
    let end_speed = match samples.get(reached) {
        Some(next) if reached > 0 => {
            let start = f64::from(before.position);
            let part = (position - start) / (f64::from(next.position) - start);
            before.speed + (next.speed - before.speed) * part
        }
        _ => before.speed,
    };
    let last = reached + 1;
    let point = |i: usize| {
        let (pos, speed) = if i == 0 {
            (0., samples[0].speed)
        } else if i == last {
            (position, end_speed)
        } else {
            (f64::from(samples[i - 1].position), samples[i - 1].speed)
        };
        let level = if peak > 0. {
            (speed / peak).min(1.) as f32
        } else {
            0.
        };
        (x_at(pos), bottom - level * (bottom - ceiling) * 0.92)
    };

    for i in 0..last {
        let (x0, y0) = point(i);
        let (x1, y1) = point(i + 1);
        for x in x0.ceil() as usize..x1.ceil() as usize {
            let top = y0 + (y1 - y0) * (x as f32 - x0) / (x1 - x0);
            for y in top.ceil() as usize..bottom.ceil() as usize {
                let alpha = 0.24 * (bottom - y as f32) / (bottom - ceiling);
                let pixel = &mut pixels[y * width + x];
                *pixel = mix(*pixel, ink, alpha);
            }
        }
    }
    for i in 0..last {
        stroke(pixels, width, point(i), point(i + 1), 0.5, ink);
    }
    let end = point(last);
    if position < 1000. {
        for y in end.1.ceil() as usize..height - 1 {
            let pixel = &mut pixels[y * width + end.0 as usize];
            *pixel = mix(*pixel, ink, 0.45);
        }
        stroke(pixels, width, end, end, 2.5 * scale, ink);
    }
}

// Distance to a finite segment gives round joins and equal stroke thickness
// on shallow and steep slopes. A dot has a == b.
fn stroke(pixels: &mut [u32], width: usize, a: Point, b: Point, radius: f32, ink: u32) {
    let (dx, dy) = (b.0 - a.0, b.1 - a.1);
    let length_sq = dx * dx + dy * dy;
    let edge = radius + 0.5;
    let x0 = (a.0.min(b.0) - edge).floor() as usize;
    let x1 = ((a.0.max(b.0) + edge).ceil() as usize).min(width);
    let y0 = (a.1.min(b.1) - edge).floor() as usize;
    let y1 = ((a.1.max(b.1) + edge).ceil() as usize).min(pixels.len() / width);
    for y in y0..y1 {
        for x in x0..x1 {
            let (px, py) = (x as f32 - a.0, y as f32 - a.1);
            let t = if length_sq == 0. {
                0.
            } else {
                ((px * dx + py * dy) / length_sq).clamp(0., 1.)
            };
            let (u, v) = (px - t * dx, py - t * dy);
            let distance_sq = u * u + v * v;
            if distance_sq < edge * edge {
                let pixel = &mut pixels[y * width + x];
                *pixel = mix(*pixel, ink, edge - distance_sq.sqrt());
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn graph_advances_with_the_bar_between_speed_samples() {
        let data = [
            Sample {
                position: 175,
                speed: 10.,
            },
            Sample {
                position: 400,
                speed: 5.,
            },
        ];
        assert!(update(1, &data, Status::Running, 400, false, None, false));
        assert!(update(1, &data, Status::Running, 500, false, None, false));
        assert!(!update(1, &data, Status::Running, 500, false, None, false));
        for colors in [LIGHT, DARK] {
            for (width, height) in [(408, 80), (510, 100), (612, 120), (816, 160)] {
                let mut grid = vec![0; width * height];
                paint(&mut grid, width, &[], 0., 0., colors);
                let mut plot = grid.clone();
                for pos in [400, 500, 768, 1000] {
                    paint(&mut plot, width, &data, 10., pos.into(), colors);
                    let edge = width * pos as usize / 1000;
                    let radius = width * 4 / 408;
                    let last = plot
                        .chunks_exact(width)
                        .zip(grid.chunks_exact(width))
                        .filter_map(|(row, background)| {
                            row.iter().zip(background).rposition(|(a, b)| a != b)
                        })
                        .max()
                        .unwrap();
                    assert!(last.abs_diff(edge) <= radius);
                    let header = width * (height * PLOT_TOP as usize / GRAPH_HEIGHT as usize);
                    assert_eq!(&plot[..header], &grid[..header]);
                    if pos < 1000 {
                        assert_ne!(
                            plot[(height - 2) * width + edge],
                            grid[(height - 2) * width + edge],
                            "guide missing at {pos}"
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn progress_corrections_clip_unpublished_history() {
        let samples = [
            Sample {
                position: 200,
                speed: 4.,
            },
            Sample {
                position: 600,
                speed: 100.,
            },
        ];
        update(1, &samples, Status::Cancelled, 300, false, None, false);
        PLOT.with_borrow(|plot| assert_eq!(plot.samples, &samples[..1]));
    }

    #[test]
    fn motion_is_gradual_and_settles_on_the_exact_values() {
        let mut data = vec![Sample {
            position: 100,
            speed: 10.,
        }];
        update(7, &data, Status::Running, 100, false, None, false);
        data.push(Sample {
            position: 300,
            speed: 40.,
        });
        update(7, &data, Status::Running, 300, false, None, false);
        PLOT.with_borrow_mut(|plot| {
            assert_eq!((plot.tip.value, plot.levels[1].value), (100., 10.));
            let mut before = 100.;
            let mut frames = 0;
            while plot.step(0.016) {
                assert!(plot.tip.value >= before && plot.tip.value <= 300.);
                assert!(plot.levels[1].value <= plot.peak.value + 0.1);
                assert!(plot.tip.value - before < 20.);
                before = plot.tip.value;
                frames += 1;
                assert!(frames < 60);
            }
            assert_eq!(plot.tip.value, 300.);
            assert_eq!(plot.shown(), data);
            assert_eq!(plot.peak.value, 40.);
        });
    }

    #[test]
    fn completion_color_fades_in_before_the_window_closes() {
        update(9, &[], Status::Running, 900, false, None, false);
        assert_eq!(ink(LIGHT), LIGHT.highlight);
        assert!(update(9, &[], Status::Completed, 1000, false, None, true));
        assert_eq!(ink(LIGHT), LIGHT.highlight);
        PLOT.with_borrow_mut(|plot| {
            while plot.tip.value < 995. {
                assert_eq!(plot.glow.value, 0.);
                plot.step(0.01);
            }
            let mut before = plot.glow.value;
            for _ in 0..35 {
                plot.step(0.01);
                assert!(plot.glow.value > before && plot.glow.value - before < 0.1);
                before = plot.glow.value;
            }
            assert!(before > 0.95);
            while plot.step(0.01) {}
        });
        assert_eq!(ink(LIGHT), LIGHT.done);
    }
}
