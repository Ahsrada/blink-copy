//! Build the binary in the same profile and target directory as this example.
#[path = "common/cleanup.rs"]
mod cleanup;
mod common;
#[path = "common/pinned.rs"]
mod pinned;
use cleanup::Directory;
use common::{Result, SMALL_BYTES, SMALL_COUNT, SOURCE, create_source, verify, verify_output};
use pinned::Binary;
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

    let binary = Binary::load("current", None)?;
    let target = Directory::pin(Path::new(env!("CARGO_MANIFEST_DIR")).join("target"))?;
    let stamp = SystemTime::now().duration_since(UNIX_EPOCH)?.as_nanos();
    let root = Directory::create(
        target
            .path
            .join(format!("baseline-{}-{stamp}", process::id())),
    )?;
    measure(&binary.path, &root.path, count, runs)
        .map_err(|e| format!("{}  {e}", root.path.display()))?;
    root.remove_empty()
}

fn measure(exe: &Path, root: &Path, count: usize, runs: usize) -> Result<()> {
    let source = root.join(SOURCE);
    println!("4 KiB × {count}개, {runs}회. 프로세스 시작부터 종료까지 측정합니다.");
    let expected = create_source(&source, count, SMALL_BYTES)?;
    let source = Directory::pin(source)?;
    let source_ids = source.inventory(&expected)?;
    let mut times = Vec::new();
    for run in 1..=runs {
        let dest = Directory::create(root.join(format!("run-{run}")))?;
        let mut command = Command::new(exe);
        command.arg("copy").arg(&source.path).arg(&dest.path);
        let start = Instant::now();
        let status = command.status()?;
        let seconds = start.elapsed().as_secs_f64();
        if !status.success() {
            return Err(format!("{run}회차 복사 실패  {status}").into());
        }
        let output = Directory::pin(dest.path.join(SOURCE))?;
        let ids = output.inventory(&expected)?;
        verify_output(&dest.path, &expected)?;
        verify(&source.path, &expected)?;
        println!(
            "{run}회차  {:.3} ms  {:.1} 파일/초  BLAKE3 검증 통과",
            seconds * 1000.0,
            count as f64 / seconds
        );
        times.push(seconds);
        output.remove_data(&expected, ids)?;
        dest.remove_empty()?;
    }
    source.remove_data(&expected, source_ids)?;
    times.sort_by(f64::total_cmp);
    let (a, b) = (times[(runs - 1) / 2], times[runs / 2]);
    println!(
        "중앙값  {:.3} ms  {:.1} 파일/초",
        a.midpoint(b) * 1000.0,
        (count as f64 / a).midpoint(count as f64 / b)
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::common::temp::TempDir;

    #[test]
    fn binary_follows_the_example_profile_and_keeps_failed_measurements() -> Result<()> {
        let root = TempDir::new()?;
        let profile = root.0.join("custom").join("release");
        let example = profile.join("examples").join("baseline.exe");
        assert_eq!(pinned::profile(&example)?, profile);
        assert!(pinned::profile(&profile.join("baseline.exe")).is_err());
        assert!(measure(&profile.join("missing.exe"), &root.0, 1, 1).is_err());
        assert!(root.0.join(SOURCE).join("00000.bin").is_file());
        assert!(root.0.join("run-1").is_dir());
        Ok(())
    }
}
