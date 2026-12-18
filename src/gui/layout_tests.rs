//! Exercise the real layout functions without opening windows, using clipboard
//! data, or applying any Explorer settings.
use super::*;
use crate::transfer::Conflict;
use native::{PROGRESS_WIDTH, WIDTH, scale};

struct Layout {
    dpi: u32,
    boxes: Vec<(Id, [i32; 4])>,
    disabled: Vec<Id>,
    chart_text: String,
    current_file: String,
}
impl Layout {
    fn rect(&self, id: Id) -> Option<[i32; 4]> {
        self.boxes
            .iter()
            .find(|(key, _)| *key == id)
            .map(|(_, rect)| *rect)
    }
}
impl Frame for Layout {
    fn begin(&mut self) {
        self.boxes.clear();
        self.disabled.clear();
        self.chart_text.clear();
        self.current_file.clear();
    }
    fn caption(&mut self, _: &str) {}
    fn text(&mut self, id: Id, value: &str) {
        match id {
            Graph => self.chart_text = value.into(),
            Current => self.current_file = value.into(),
            _ => {}
        }
    }
    fn bar(&mut self, _: Id, p: u32) {
        assert!(p <= 1000);
    }
    fn enable(&mut self, id: Id, enable: bool) {
        if !enable {
            self.disabled.push(id);
        }
    }
    fn place(&mut self, id: Id, x: i32, y: i32, w: i32, h: i32) {
        // The height passed to the Win32 combo includes its hidden drop-down.
        let h = if matches!(id, Operation | Selector | Theme) {
            36
        } else {
            h
        };
        let [x, y, w, h] = native::scaled_rect(x, y, w, h, self.dpi);
        assert!(x >= 0 && y >= 0 && w > 0 && h > 0);
        for (other, [left, top, width, height]) in &self.boxes {
            assert!(
                x + w <= *left || y + h <= *top || x >= left + width || y >= top + height,
                "{id:?} overlaps {other:?} at {} DPI",
                self.dpi
            );
        }
        self.boxes.push((id, [x, y, w, h]));
    }
    fn end(&mut self, height: i32) -> io::Result<()> {
        if let Some([x, y, w, h]) = self.rect(Graph) {
            assert_eq!(h, scale(80, self.dpi));
            let [left, top, width, bar_height] = self.rect(Bar).unwrap();
            assert_eq!((left, width), (x, w));
            assert!((top - y - h - scale(8, self.dpi)).abs() <= 1);
            assert!(top + bar_height <= self.rect(Count).unwrap()[1]);
        }
        let width = if self.rect(Summary).is_some() || self.rect(Graph).is_some() {
            PROGRESS_WIDTH
        } else {
            WIDTH
        };
        for (id, [x, y, w, h]) in &self.boxes {
            assert!(
                x + w <= scale(width, self.dpi) && y + h <= scale(height, self.dpi),
                "{id:?} outside frame"
            );
        }
        Ok(())
    }
}

fn sample() -> Snapshot {
    Snapshot {
        identifying: false,
        id: 1,
        request: std::sync::Arc::new(Request {
            sources: vec![r"D:\한글 🗂️".into(), r"D:\두 번째".into()],
            destination: r"E:\dest".into(),
            operation: Op::Copy,
            policy: Policy::Ask,
            verify: true,
        }),
        status: Status::Running,
        conflict: None,
        files: 2,
        bytes: 20,
        current_bytes: 10,
        verifying: false,
        total_files: 8,
        total_bytes: 100,
        skipped: 1,
        skipped_bytes: 20,
        failed: 0,
        totals_known: true,
        current_file: Some((r"\\?\D:\한글 🗂️\하위 폴더\사진 🏞️.bin".into(), 10, 20)),
        speed: 100.,
        average_speed: 50.,
        elapsed: Duration::from_secs(3),
        eta: Some(Duration::from_secs(1)),
        error: None,
        retryable: false,
    }
}

#[test]
fn buttons_stay_in_bounds_and_still_between_files() -> io::Result<()> {
    for dpi in [96, 120, 144, 168, 192, 240, 288, 384] {
        let mut ui = Layout {
            dpi,
            boxes: vec![],
            disabled: vec![],
            chart_text: String::new(),
            current_file: String::new(),
        };
        header(&mut ui, Page::New, false, false);
        new_job(&mut ui, false, false)?;
        assert!(ui.rect(Jobs).is_none() && ui.rect(Graph).is_none());
        for (registered, available, disabled) in [
            (Ok(false), true, false),
            (Ok(true), true, false),
            (Ok(false), false, true),
            (Ok(true), false, false),
            (Err(io::ErrorKind::AlreadyExists), true, true),
            (Err(io::ErrorKind::PermissionDenied), true, true),
        ] {
            header(&mut ui, Page::Settings, true, true);
            default_copy_status(&mut ui, registered, available);
            settings(&mut ui)?;
            assert_eq!(ui.disabled.contains(&DefaultCopy), disabled);
            for id in [DefaultCopy, ShellNote, ShellState, UndoNote] {
                assert!(ui.rect(id).is_some());
            }
        }
        let mut s = sample();
        for state in [Status::Running, Status::Paused, Status::Completed] {
            s.status = state;
            header(&mut ui, Page::Jobs, true, false);
            job(&mut ui, &s, false, std::slice::from_ref(&s))?;
            for id in [Graph, Bar, Count, DurationLabel, Details] {
                assert!(ui.rect(id).is_some());
            }
            for id in [
                Selector, Settings, Heading, Sources, FileBar, NewJob, Cancel, Summary,
            ] {
                assert!(ui.rect(id).is_none());
            }
            if state == Status::Running {
                assert_eq!(
                    ui.chart_text,
                    "복사 중   50%\n한글 🗂️ 외 1개   →   dest\n100 B/s"
                );
            }
            if !state.is_finished() {
                for id in [Details, Pause] {
                    let [_, _, w, h] = ui.rect(id).unwrap();
                    assert!(w <= scale(94, dpi) + 1 && h <= scale(28, dpi) + 1);
                }
            }
        }
        s.status = Status::Running;
        let mut other = sample();
        other.id = 2;
        for expanded in [false, true] {
            header(&mut ui, Page::Jobs, true, true);
            other.status = Status::Waiting;
            job(&mut ui, &s, expanded, &[s.clone(), other.clone()])?;
            assert_eq!(ui.current_file, if expanded { "사진 🏞️.bin" } else { "" });
            let pause = ui.rect(Pause).unwrap();
            let details = ui.rect(Details).unwrap();
            assert!(ui.rect(Cancel).is_none() && ui.rect(NewJob).is_none());
            assert!(ui.rect(WaitingJob).is_some() && ui.rect(Selector).is_some());
            let file = s.current_file.take();
            header(&mut ui, Page::Jobs, true, false);
            other.status = Status::Queued;
            job(&mut ui, &s, expanded, &[s.clone(), other.clone()])?;
            assert!(ui.current_file.is_empty());
            assert_eq!(ui.rect(Pause), Some(pause));
            assert_eq!(ui.rect(Details), Some(details));
            s.current_file = file;
        }
        s.current_file = None;
        s.status = Status::Waiting;
        s.conflict = Some((
            1,
            Conflict {
                source: r"D:\a".into(),
                target: r"E:\dest\a".into(),
                source_bytes: 0,
                target_bytes: 2,
                source_modified: None,
                target_modified: None,
                source_dir: true,
                target_dir: false,
                protected: None,
            },
        ));
        header(&mut ui, Page::Jobs, true, true);
        job(&mut ui, &s, true, std::slice::from_ref(&s))?;
        assert!(ui.disabled.contains(&Replace));
        assert!(ui.rect(Cancel).is_none() && ui.rect(NewJob).is_none());
        assert!(ui.rect(Keep).is_some() && ui.rect(Skip).is_some() && ui.rect(All).is_some());
        assert!(ui.rect(Graph).is_some() && ui.rect(Bar).is_some() && ui.rect(Count).is_some());
        s.status = Status::Running;
        header(&mut ui, Page::Jobs, true, true);
        job(&mut ui, &s, false, std::slice::from_ref(&s))?;
        assert!(ui.rect(Graph).is_some() && ui.rect(Replace).is_some());
        let c = &mut s.conflict.as_mut().unwrap().1;
        c.source_dir = false;
        c.protected = Some("이미 반영한 대상입니다.");
        header(&mut ui, Page::Jobs, true, true);
        job(&mut ui, &s, true, std::slice::from_ref(&s))?;
        assert!(ui.disabled.contains(&Replace));
        s.conflict = None;
        s.status = Status::Failed;
        s.error = Some("액세스 거부".into());
        s.retryable = true;
        header(&mut ui, Page::Jobs, true, false);
        job(&mut ui, &s, true, &[s.clone(), other])?;
        assert!(ui.rect(Retry).is_some() && ui.rect(ErrorText).is_some());
    }
    Ok(())
}

#[test]
fn no_completion_before_publication_or_silent_exit_on_skips() {
    let mut s = sample();
    assert_eq!(position(&s), 500);
    s.current_bytes = 80;
    assert_eq!(position(&s), 999);
    s.status = Status::Failed;
    assert!(!clean_success(&s));
    s.status = Status::Completed;
    assert_eq!(position(&s), 1000);
    assert!(!clean_success(&s));
    s.skipped = 0;
    s.skipped_bytes = 0;
    assert!(clean_success(&s));
}
