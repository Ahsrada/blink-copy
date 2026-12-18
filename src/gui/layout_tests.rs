//! Exercise the real layout functions without opening windows, using clipboard
//! data, or applying any Explorer settings.
use super::*;
use crate::transfer::Conflict;
use native::{WIDTH, scale};

struct Layout {
    dpi: u32,
    boxes: Vec<(Id, [i32; 4])>,
    disabled: Vec<Id>,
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
    }
    fn caption(&mut self, _: &str) {}
    fn text(&mut self, _: Id, _: &str) {}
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
            27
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
        for (id, [x, y, w, h]) in &self.boxes {
            assert!(
                x + w <= scale(WIDTH, self.dpi) && y + h <= scale(height, self.dpi),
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
        total_files: 8,
        total_bytes: 100,
        skipped: 1,
        skipped_bytes: 20,
        failed: 0,
        totals_known: true,
        current_file: Some(("file.bin".into(), 10, 20)),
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
        };
        header(&mut ui, Page::New, false, None, 0);
        new_job(&mut ui, false, false)?;
        assert!(ui.disabled.contains(&Jobs));
        header(&mut ui, Page::Settings, true, Some(2), 1);
        settings(&mut ui)?;
        let mut s = sample();
        for expanded in [false, true] {
            header(&mut ui, Page::Jobs, true, Some(2), 1);
            job(&mut ui, &s, expanded, false)?;
            let pause = ui.rect(Pause).unwrap();
            let cancel = ui.rect(Cancel).unwrap();
            assert!(ui.rect(Jobs).is_some());
            let file = s.current_file.take();
            header(&mut ui, Page::Jobs, true, None, 1);
            job(&mut ui, &s, expanded, false)?;
            assert_eq!(ui.rect(Pause), Some(pause));
            assert_eq!(ui.rect(Cancel), Some(cancel));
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
        header(&mut ui, Page::Jobs, true, Some(1), 1);
        job(&mut ui, &s, true, false)?;
        assert!(ui.disabled.contains(&Replace));
        assert!(ui.rect(Keep).is_some() && ui.rect(Skip).is_some() && ui.rect(All).is_some());
        let c = &mut s.conflict.as_mut().unwrap().1;
        c.source_dir = false;
        c.protected = Some("이미 반영한 대상입니다.");
        header(&mut ui, Page::Jobs, true, Some(1), 1);
        job(&mut ui, &s, true, false)?;
        assert!(ui.disabled.contains(&Replace));
        s.conflict = None;
        s.status = Status::Failed;
        s.error = Some("액세스 거부".into());
        s.retryable = true;
        header(&mut ui, Page::Jobs, true, None, 1);
        job(&mut ui, &s, true, true)?;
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
