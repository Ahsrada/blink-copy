use super::{
    Case,
    common::{Manifest, Result},
};
use serde_json::{Value, json};
use std::{
    io,
    os::windows::io::AsRawHandle,
    process::Child,
    ptr,
    time::{Duration, Instant},
};
use windows_sys::Win32::{
    Foundation::{FILETIME, WAIT_OBJECT_0, WAIT_TIMEOUT},
    System::{
        Performance::{QueryPerformanceCounter, QueryPerformanceFrequency},
        ProcessStatus::{
            K32GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS_EX, PROCESS_MEMORY_COUNTERS_EX2,
        },
        Threading::{GetProcessHandleCount, GetProcessTimes, WaitForSingleObject},
    },
};

pub(super) fn ms(duration: Duration) -> f64 {
    duration.as_secs_f64() * 1000.
}

pub(super) fn counter() -> io::Result<i64> {
    let mut ticks = 0;
    // SAFETY: the counter output slot is live until return.
    if unsafe { QueryPerformanceCounter(&mut ticks) } == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(ticks)
}

pub(super) fn lifetime(child: &Child) -> Result<f64> {
    let mut start = FILETIME::default();
    let mut end = FILETIME::default();
    let mut kernel = FILETIME::default();
    let mut user = FILETIME::default();
    // SAFETY: the Child retains its process handle after termination.
    if unsafe {
        GetProcessTimes(
            child.as_raw_handle(),
            &mut start,
            &mut end,
            &mut kernel,
            &mut user,
        )
    } == 0
    {
        return Err(io::Error::last_os_error().into());
    }
    let ticks = |v: FILETIME| (u64::from(v.dwHighDateTime) << 32) | u64::from(v.dwLowDateTime);
    Ok(ticks(end)
        .checked_sub(ticks(start))
        .ok_or("시스템 시각 변경")? as f64
        / 10_000.)
}

#[derive(Default)]
pub(super) struct Sample {
    pub(super) before_spawn: i64,
    pub(super) lifetime_ms: Option<f64>,
    pub(super) exit_code: Option<i32>,
    pub(super) forced_stop: bool,
    pub(super) first_visible_ms: Option<f64>,
    pub(super) first_output_ms: Option<f64>,
    pub(super) wm_null_ms: Vec<f64>,
    pub(super) failed_pings: usize,
    pub(super) overwrite_disabled: Option<bool>,
    pub(super) paused_files: Option<usize>,
    pub(super) paused_close_declined: bool,
    pub(super) close_confirmed_at: Option<Instant>,
    confirm_to_exit_ms: Option<f64>,
    pub(super) resumed_files: Option<usize>,
    pub(super) cancel_to_stopped_ms: Option<f64>,
    pub(super) titles: Vec<String>,
    pub(super) windows: Vec<&'static str>,
    pub(super) progress_capture: Option<Value>,
    accepted_ms: Option<f64>,
    samples: usize,
    peak_handles: u32,
    private_ws: Option<usize>,
    private_bytes: usize,
}

impl Sample {
    pub(super) fn wait_for_close(&mut self, child: &Child, confirmed: Instant) -> Result<()> {
        // SAFETY: Child keeps its process handle alive. The bounded wait
        // avoids adding the usual 12 ms polling delay to cancellation.
        match unsafe { WaitForSingleObject(child.as_raw_handle(), 10_000) } {
            WAIT_OBJECT_0 => {
                self.confirm_to_exit_ms = Some(ms(confirmed.elapsed()));
                Ok(())
            }
            WAIT_TIMEOUT => {
                Err("취소 확인 후 10초 안에 시험 프로세스가 종료되지 않았습니다.".into())
            }
            _ => Err(io::Error::last_os_error().into()),
        }
    }

    pub(super) fn accept(&mut self, accepted: i64) -> Result<()> {
        let mut hz = 0;
        // SAFETY: the frequency output slot remains live for this call.
        if unsafe { QueryPerformanceFrequency(&mut hz) } == 0
            || hz <= 0
            || accepted < self.before_spawn
            || accepted > counter()?
        {
            return Err("잘못된 QPC 계측 구간".into());
        }
        self.accepted_ms = Some((accepted - self.before_spawn) as f64 * 1000. / hz as f64);
        Ok(())
    }

    pub(super) fn resources(&mut self, child: &Child) -> io::Result<()> {
        let process = child.as_raw_handle();
        let mut handles = 0;
        let mut memory = PROCESS_MEMORY_COUNTERS_EX2 {
            cb: size_of::<PROCESS_MEMORY_COUNTERS_EX2>() as u32,
            PrivateWorkingSetSize: usize::MAX,
            ..Default::default()
        };
        // SAFETY: this is the borrowed process handle of the spawned child.
        // EX2 and EX share the same prefix. Never report commit as resident RAM.
        unsafe {
            if GetProcessHandleCount(process, &mut handles) == 0 {
                return Err(io::Error::last_os_error());
            }
            let data = ptr::from_mut(&mut memory).cast();
            if K32GetProcessMemoryInfo(process, data, memory.cb) == 0 {
                memory.cb = size_of::<PROCESS_MEMORY_COUNTERS_EX>() as u32;
                if K32GetProcessMemoryInfo(process, data, memory.cb) == 0 {
                    return Err(io::Error::last_os_error());
                }
            } else if (1..=memory.WorkingSetSize).contains(&memory.PrivateWorkingSetSize) {
                self.private_ws = self.private_ws.max(Some(memory.PrivateWorkingSetSize));
            }
        }
        self.samples += 1;
        self.peak_handles = self.peak_handles.max(handles);
        self.private_bytes = self.private_bytes.max(memory.PrivateUsage);
        Ok(())
    }

    pub(super) fn report(
        &mut self,
        case: Case,
        pid: u32,
        ui: &Result<()>,
        verify: &Result<Manifest>,
    ) -> Value {
        self.wm_null_ms.sort_by(f64::total_cmp);
        let n = self.wm_null_ms.len();
        let mut report = json!({
            "case":case.name(),"pid":pid,"exit_code":self.exit_code,"forced_stop":self.forced_stop,
            "error":ui.as_ref().err().map(ToString::to_string),
            "verification_error":verify.as_ref().err().map(ToString::to_string),
            "verified_target_files":verify.as_ref().ok().map(|out| out.files.len()),
            "spawn_to_enqueued_ms":self.accepted_ms,"process_lifetime_ms":self.lifetime_ms,
            "first_output_dir_ms":self.first_output_ms,"first_visible_ms":self.first_visible_ms,
            "titles":self.titles,"windows":self.windows,
            "pause_samples_files":self.paused_files,"after_resume_files":self.resumed_files,
            "confirm_to_cancelled_ms":self.cancel_to_stopped_ms,
            "wm_null":{"samples":n,"timeouts_or_errors":self.failed_pings,
                "p95_ms":self.wm_null_ms.get((n*95).div_ceil(100).saturating_sub(1)),
                "max_ms":self.wm_null_ms.last()},
            "process_samples":self.samples,"sampled_peak_handles":self.peak_handles,
            "sampled_peak_private_working_set_bytes":self.private_ws,
            "sampled_peak_private_bytes":self.private_bytes
        });
        if case == Case::Duplicate {
            report["overwrite_disabled"] = json!(self.overwrite_disabled);
        }
        if case == Case::Cancel {
            report["paused_close_declined"] = json!(self.paused_close_declined);
            report["confirm_to_exit_ms"] = json!(self.confirm_to_exit_ms);
        }
        if case == Case::Queue && verify.is_ok() {
            report["queued_target_absent"] = json!(true);
        }
        if case.progress_capture() {
            report["progress_capture"] = self.progress_capture.take().unwrap_or(Value::Null);
        }
        report
    }
}
