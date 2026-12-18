//! Run after building the release binary: cargo run --release --example baseline -- [files] [runs]
mod common;
use common::{
    Result, SMALL_BYTES, SMALL_COUNT, SOURCE, check_dir, create_source, verify, verify_output,
};
use std::fs;
use std::path::Path;
use std::process::{self, Command};
use std::time::{Instant, SystemTime, UNIX_EPOCH};

fn main() -> Result<()> {
    let mut args = std::env::args().skip(1);
    let count = args
        .next()
        .map_or(Ok(SMALL_COUNT), |s| s.parse::<usize>())?;
    let runs = args.next().map_or(Ok(1), |s| s.parse::<usize>())?;
    if count == 0 || runs == 0 || args.next().is_some() {
        return Err("사용법  baseline [파일 수 > 0] [반복 수 > 0]".into());
    }

    let target = Path::new(env!("CARGO_MANIFEST_DIR")).join("target");
    check_dir(&target)?;
    let exe = target.join("release/blink-copy.exe");
    if !exe.is_file() {
        return Err("먼저 .\\rust.cmd cargo build --release를 실행하세요.".into());
    }
    let stamp = SystemTime::now().duration_since(UNIX_EPOCH)?.as_nanos();
    let root = target.join(format!("baseline-{}-{stamp}", process::id()));
    fs::create_dir(&root)?;
    let result = measure(&exe, &root, count, runs);
    // Only remove the fresh tree after checking its parents again.
    check_dir(&target)?;
    check_dir(&root)?;
    fs::remove_dir_all(&root)?;
    result
}

fn measure(exe: &Path, root: &Path, count: usize, runs: usize) -> Result<()> {
    let source = root.join(SOURCE);
    println!("4 KiB × {count}개, {runs}회. 프로세스 시작부터 종료까지 측정합니다.");
    let expected = create_source(&source, count, SMALL_BYTES)?;
    let mut times = Vec::new();
    for run in 1..=runs {
        let dest = root.join(format!("run-{run}"));
        fs::create_dir(&dest)?;
        let mut command = Command::new(exe);
        command.arg("copy").arg(&source).arg(&dest);
        let start = Instant::now();
        let status = command.status()?;
        let seconds = start.elapsed().as_secs_f64();
        if !status.success() {
            return Err(format!("{run}회차 복사 실패  {status}").into());
        }
        verify_output(&dest, &expected)?;
        println!(
            "{run}회차  {:.3} ms  {:.1} 파일/초  BLAKE3 검증 통과",
            seconds * 1000.0,
            count as f64 / seconds
        );
        times.push(seconds);
        fs::remove_dir_all(&dest)?;
    }
    verify(&source, &expected)?;
    times.sort_by(f64::total_cmp);
    let (a, b) = (times[(runs - 1) / 2], times[runs / 2]);
    println!(
        "중앙값  {:.3} ms  {:.1} 파일/초",
        a.midpoint(b) * 1000.0,
        (count as f64 / a).midpoint(count as f64 / b)
    );
    Ok(())
}
