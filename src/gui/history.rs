//! Sample speed in active time, keyed by the same progress as the main bar.
use super::*;
use std::collections::BTreeMap;

const INTERVAL: Duration = Duration::from_millis(250);
const MAX_JOBS: usize = 8;

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Sample {
    pub(super) position: u32,
    pub(super) speed: f64,
}

#[derive(Default)]
pub(super) struct History {
    jobs: BTreeMap<JobId, Series>,
}

#[derive(Default)]
struct Series {
    interval_start: Duration,
    samples: Vec<Sample>,
}

impl History {
    pub(super) fn update(&mut self, snapshots: &[Snapshot], selected: JobId) {
        // Queue snapshots are in FIFO order. Paused jobs that have never
        // started have no active time and need no history.
        let Some(s) = snapshots.iter().find(|s| {
            !s.elapsed.is_zero()
                && matches!(s.status, Status::Running | Status::Paused | Status::Waiting)
        }) else {
            return;
        };
        self.jobs.entry(s.id).or_default().observe(s);

        // Queue assigns increasing IDs. Retain the displayed graph even when
        // the worker has moved on to many later jobs.
        if self.jobs.len() > MAX_JOBS
            && let Some(oldest) = self
                .jobs
                .keys()
                .copied()
                .find(|&id| id != selected && id != s.id)
        {
            self.jobs.remove(&oldest);
        }
    }

    pub(super) fn samples(&self, job: JobId) -> &[Sample] {
        self.jobs.get(&job).map_or(&[], |s| s.samples.as_slice())
    }
}

impl Series {
    fn observe(&mut self, s: &Snapshot) {
        let copying = s.elapsed.saturating_sub(s.download_elapsed);
        if s.status != Status::Running {
            // Meter resets on resume. Keep the graph, but wait for a fresh
            // measurement instead of plotting the reset value.
            self.interval_start = self.interval_start.max(copying);
            return;
        }
        if s.download.is_some()
            || !s.totals_known
            || copying.saturating_sub(self.interval_start) < INTERVAL
            || !s.speed.is_finite()
            || s.speed < 0.
        {
            return;
        }
        self.interval_start = copying;

        // Retain the full job without growing with elapsed time. Repeated
        // positions replace the previous point. A rollback discards its tail.
        let position = view::position(s);
        let keep = self.samples.partition_point(|p| p.position < position);
        self.samples.truncate(keep);
        self.samples.push(Sample {
            position,
            speed: s.speed,
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn snapshot(id: JobId, status: Status, ms: u64, speed: f64) -> Snapshot {
        Snapshot {
            id,
            identifying: false,
            request: std::sync::Arc::new(Request {
                sources: vec!["file.bin".into()],
                destination: "dest".into(),
                operation: Op::Copy,
                policy: Policy::Ask,
                verify: false,
            }),
            status,
            conflict: None,
            files: 0,
            bytes: ms.min(999),
            current_bytes: 0,
            verifying: false,
            checking: false,
            total_files: 1,
            total_bytes: 1000,
            skipped: 0,
            skipped_bytes: 0,
            failed: 0,
            totals_known: true,
            current_file: None,
            has_onedrive_source: false,
            download: None,
            download_elapsed: Duration::ZERO,
            speed,
            average_speed: 999.,
            elapsed: Duration::from_millis(ms),
            eta: None,
            error: None,
            retryable: false,
        }
    }

    #[test]
    fn downloads_neither_replace_copy_samples_nor_advance_the_copy_clock() {
        let mut history = History::default();
        let mut s = snapshot(1, Status::Running, 250, 12.);
        history.update(std::slice::from_ref(&s), 1);
        s.download = Some(("cloud.bin".into(), 500, 1000));
        s.download_elapsed = Duration::from_secs(30);
        s.elapsed += s.download_elapsed;
        s.speed = 0.;
        history.update(std::slice::from_ref(&s), 1);
        s.download = None;
        s.bytes = 300;
        history.update(std::slice::from_ref(&s), 1);
        assert_eq!(
            history.samples(1),
            [Sample {
                position: 250,
                speed: 12.
            }]
        );
        s.elapsed += INTERVAL;
        s.speed = 20.;
        history.update(&[s], 1);
        assert_eq!(
            history.samples(1)[1],
            Sample {
                position: 300,
                speed: 20.
            }
        );
    }

    #[test]
    fn records_only_observed_intervals_and_keeps_real_stalls() {
        let mut history = History::default();
        for ms in [0, 125, 249] {
            history.update(&[snapshot(1, Status::Running, ms, 0.)], 1);
        }
        assert!(history.samples(1).is_empty());
        for (ms, speed) in [(250, 12.), (250, 13.), (499, 14.), (500, 0.), (1670, 24.)] {
            history.update(&[snapshot(1, Status::Running, ms, speed)], 1);
        }
        let samples = history.samples(1);
        assert_eq!(
            samples
                .iter()
                .map(|v| (v.position, v.speed))
                .collect::<Vec<_>>(),
            [(250, 12.), (500, 0.), (999, 24.)]
        );
    }

    #[test]
    fn pauses_and_prompts_preserve_the_graph_across_resume_and_completion() {
        for status in [Status::Paused, Status::Waiting] {
            let mut history = History::default();
            for (state, ms, speed) in [
                (Status::Running, 250, 8.),
                (status, 450, 0.),
                (status, 450, 0.),
                (Status::Running, 600, 0.),
                (Status::Running, 700, 16.),
                (Status::Completed, 1000, 0.),
            ] {
                history.update(&[snapshot(1, state, ms, speed)], 1);
            }
            assert_eq!(
                history
                    .samples(1)
                    .iter()
                    .map(|v| v.speed)
                    .collect::<Vec<_>>(),
                [8., 16.]
            );
        }
    }

    #[test]
    fn long_jobs_retain_early_progress_and_bound_repeated_positions() {
        let mut history = History::default();
        for i in 1..=5000 {
            let mut s = snapshot(1, Status::Running, i * 250, i as f64);
            s.bytes = i / 5;
            history.update(&[s], 1);
        }
        let samples = history.samples(1);
        assert_eq!(samples.len(), 1000);
        assert_eq!(samples[0].position, 0);
        assert_eq!(samples[999].speed, 5000.);
        let mut s = snapshot(1, Status::Running, 1_251_000, 12.);
        s.bytes = 450;
        history.update(&[s], 1);
        assert_eq!(history.samples(1).len(), 451);
        assert_eq!(history.samples(1)[450].speed, 12.);
    }

    #[test]
    fn bounded_job_history_keeps_selection_and_samples_the_worker() {
        let mut history = History::default();
        for id in 1..=100 {
            let jobs = [
                snapshot(id, Status::Running, 250, id as f64),
                snapshot(id + 1, Status::Queued, 0, 0.),
            ];
            history.update(&jobs, 1);
            assert_eq!(history.samples(id)[0].speed, id as f64);
            assert_eq!(history.samples(1)[0].speed, 1.);
            assert!(history.samples(id + 1).is_empty());
            assert!(history.jobs.len() <= MAX_JOBS);
        }
        assert!(history.samples(2).is_empty());
        assert_eq!(history.samples(99)[0].speed, 99.);
        history.update(&[snapshot(101, Status::Running, 250, 101.)], 100);
        assert!(history.samples(1).is_empty());
        assert_eq!(history.samples(100)[0].speed, 100.);
    }
}
