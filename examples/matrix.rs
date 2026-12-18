//! Cross-volume and nested-tree comparisons, using only the three test roots.
#[allow(dead_code)]
mod common;
#[path = "compare/runner.rs"]
mod runner;
#[path = "compare/tree.rs"]
mod tree;

use common::{Result, SOURCE, check_dir};
use runner::{Engine, Tools};
use std::{
    collections::BTreeMap,
    env,
    fs::{self, File},
    io::{self, Write},
    os::windows::ffi::OsStrExt,
    path::{Path, PathBuf},
    ptr::null_mut,
    thread::sleep,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};
use tree::Kind;
use windows_sys::Win32::Storage::FileSystem::GetDiskFreeSpaceExW;

const ROUTES: [&str; 7] = ["DD", "EE", "FF", "DE", "ED", "EF", "FE"];
const KINDS: [Kind; 3] = [
    Kind::Tree,
    Kind::Mixed,
    Kind::Large(runner::FIXED_LARGE_BYTES),
];
const HEADER: &str = "round,route,mode,position,engine,files,dirs,bytes,prepare_ms,source_flush_ms,copy_ms,target_flush_ms,target_verify_ms,source_verify_ms,mib_per_second,mib_per_second_with_flush,saetta_internal_s,blake3";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Case {
    route: &'static str,
    kind: Kind,
    round: u8,
}

impl Case {
    fn order(self) -> [Engine; 2] {
        let mut order = [Engine::Saetta, Engine::Blink];
        let index = ROUTES.iter().position(|&s| s == self.route).unwrap();
        if (index + usize::from(self.round)).is_multiple_of(2) {
            order.reverse();
        }
        order
    }

    fn roots(self) -> (PathBuf, PathBuf) {
        let base = |c: u8| PathBuf::from(format!(r"{}:\test", char::from(c)));
        let route = self.route.as_bytes();
        (base(route[0]), base(route[1]))
    }
}

fn cases(group: &str, filter: Option<&str>, round: Option<u8>) -> Result<Vec<Case>> {
    let mut list = Vec::new();
    for r in 1..=3 {
        for kind in KINDS {
            for route in ROUTES {
                let usb = route.contains('F');
                let kind = match kind {
                    Kind::Large(_) if usb => Kind::Large(runner::USB_LARGE_BYTES),
                    other => other,
                };
                let in_group = match group {
                    "all" => true,
                    "standard" => !usb,
                    // compare.exe large already handles the three same-volume cases.
                    "fixed" | "usb" => {
                        (usb == (group == "usb"))
                            && (!matches!(kind, Kind::Large(_))
                                || route.as_bytes()[0] != route.as_bytes()[1])
                    }
                    single => single == route,
                };
                if in_group
                    && filter.is_none_or(|f| f == "all" || f == kind.name())
                    && round.is_none_or(|n| n == r)
                {
                    list.push(Case {
                        route,
                        kind,
                        round: r,
                    });
                }
            }
        }
    }
    if list.is_empty() {
        return Err("No matching route, dataset or round".into());
    }
    Ok(list)
}

fn space(path: &Path, required: u64) -> Result<()> {
    check_dir(path)?;
    let wide: Vec<_> = path.as_os_str().encode_wide().chain([0]).collect();
    let mut free = 0;
    // SAFETY: the path is NUL terminated and the output buffer is writable.
    if unsafe { GetDiskFreeSpaceExW(wide.as_ptr(), &mut free, null_mut(), null_mut()) } == 0 {
        return Err(io::Error::last_os_error().into());
    }
    if free < required + 256 * 1024 * 1024 {
        return Err(format!(
            "Insufficient space at {} ({free} bytes free)",
            path.display()
        )
        .into());
    }
    Ok(())
}

fn output_path(dest: &Path) -> Result<PathBuf> {
    check_dir(dest)?;
    let mut children = fs::read_dir(dest)?;
    let first = children.next().transpose()?.map(|x| x.file_name());
    if first.as_deref() != Some(SOURCE.as_ref()) || children.next().transpose()?.is_some() {
        return Err(format!("Unexpected output at {}", dest.display()).into());
    }
    Ok(dest.join(SOURCE))
}

struct Measurement {
    engine: Engine,
    copy: f64,
    flush: f64,
    verify: f64,
    internal: Option<f64>,
}

fn ms(start: Instant) -> f64 {
    start.elapsed().as_secs_f64() * 1000.
}

fn measure(tools: &Tools, case: Case, stamp: u128, log: &mut File) -> Result<Vec<Measurement>> {
    let Case { route, kind, round } = case;
    let mode = kind.name();
    let bytes = kind.bytes();
    let files = kind.files();
    let dirs = kind.dirs();
    let (from, to) = case.roots();
    let same = from == to;
    space(&from, if same { 2 * bytes } else { bytes })?;
    space(&to, bytes)?;
    let name = format!("blink-matrix-{stamp}-{mode}-{route}-r{round}");
    let src_root = from.join(&name);
    let dst_root = to.join(&name);
    println!("{name} preparing {files} files, {dirs} directories, {bytes} bytes");
    fs::create_dir(&src_root)?;
    if !same {
        fs::create_dir(&dst_root)?;
    }
    let src = src_root.join(SOURCE);
    let start = Instant::now();
    let manifest = kind.create(&src)?;
    let prep = ms(start);
    let src_flush = manifest.flush_ms(&src)?;
    println!("  prepared {prep:.3} ms, flush {src_flush:.3} ms");
    let mut results = Vec::new();
    for engine in case.order() {
        check_dir(&from)?;
        check_dir(&src_root)?;
        check_dir(&src)?;
        space(&to, bytes)?;
        check_dir(&dst_root)?;
        let dest = dst_root.join(format!("{engine:?}"));
        fs::create_dir(&dest)?;
        sleep(Duration::from_secs(2));
        let (copy, internal) = runner::execute(tools, engine, &src, &dest, files, bytes)?;
        let output = output_path(&dest)?;
        let flush = manifest.flush_ms(&output)?;
        let start = Instant::now();
        manifest.verify(&output)?;
        let verify = ms(start);
        println!("  {engine:?} copy {copy:.3} ms, flush {flush:.3} ms, verify {verify:.3} ms");
        manifest.remove_verified(&output)?;
        fs::remove_dir(&dest)?;
        results.push(Measurement {
            engine,
            copy,
            flush,
            verify,
            internal,
        });
    }
    let start = Instant::now();
    manifest.verify(&src)?;
    let src_verify = ms(start);
    let mib = bytes as f64 / 1048576.;
    let mut rows = String::new();
    for (i, m) in results.iter().enumerate() {
        let Measurement {
            engine,
            copy,
            flush,
            verify,
            internal,
        } = m;
        rows.push_str(&format!("{round},{route},{mode},{},{engine:?},{files},{dirs},{bytes},{prep:.3},{src_flush:.3},{copy:.3},{flush:.3},{verify:.3},{src_verify:.3},{:.2},{:.2},{},ok\n",
            i+1,1000.*mib/copy,1000.*mib/(copy+flush),internal.map(|s|s.to_string()).unwrap_or_default()));
    }
    log.write_all(rows.as_bytes())?;
    log.sync_all()?;
    manifest.remove_verified(&src)?;
    fs::remove_dir(&src_root)?;
    if !same {
        fs::remove_dir(&dst_root)?;
    }
    println!("  source verified {src_verify:.3} ms, cleaned {name}");
    Ok(results)
}

fn main() -> Result<()> {
    let mut args = env::args().skip(1).peekable();
    let baseline = args.next_if(|x| x == "--baseline").is_some();
    let group = args.next().ok_or(
        "matrix.exe [--baseline] standard|fixed|usb|all|DD|EE|FF|DE|ED|EF|FE [all|large|mixed|tree [1|2|3]]",
    )?;
    let filter = args.next();
    let round = args.next().map(|x| x.parse()).transpose()?;
    if args.next().is_some() {
        return Err("unexpected extra arguments".into());
    }
    let plan = cases(&group, filter.as_deref(), round)?;
    let target = Path::new(env!("CARGO_MANIFEST_DIR")).join("target");
    let bin = target.join(if baseline { "bench-e8cd6c4" } else { "release" });
    check_dir(&target)?;
    check_dir(&bin)?;
    let tools = Tools::locate(&bin)?;
    let stamp = SystemTime::now().duration_since(UNIX_EPOCH)?.as_nanos();
    let csv = target.join(format!("matrix-{group}-{stamp}.csv"));
    let mut log = File::create_new(&csv)?;
    writeln!(log, "{HEADER}")?;
    println!("{} pairs, {}, {}", plan.len(), bin.display(), csv.display());
    let mut timings = BTreeMap::<_, Vec<f64>>::new();
    for case in plan {
        for row in measure(&tools, case, stamp, &mut log)? {
            timings
                .entry((case.route, case.kind, row.engine))
                .or_default()
                .push(row.copy);
        }
    }
    for ((route, kind, engine), mut values) in timings {
        if values.len() == 3 {
            values.sort_unstable_by(f64::total_cmp);
            println!(
                "{route} {kind:?} {engine:?} median {:.3} ms, range {:.3}..{:.3} ms",
                values[1], values[0], values[2]
            );
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn matrix_coverage_and_order() {
        let standard = cases("standard", None, None).unwrap();
        assert_eq!(standard.len(), 36);
        assert!(standard.iter().all(|c| !c.route.contains('F')));
        let all = cases("all", None, None).unwrap();
        let mut parts = cases("fixed", None, None).unwrap();
        assert_eq!(parts.len(), 30);
        parts.extend(cases("usb", None, None).unwrap());
        assert_eq!(parts.len(), 54);
        for route in ["DD", "EE", "FF"] {
            parts.extend(cases(route, Some("large"), None).unwrap());
        }
        assert_eq!(all.len(), 63);
        for case in all {
            if matches!(case.kind, Kind::Large(_)) {
                assert_eq!(
                    case.kind.bytes(),
                    if case.route.contains('F') {
                        786_432_000
                    } else {
                        2_147_483_648
                    }
                );
            }
            assert_eq!(parts.iter().filter(|c| **c == case).count(), 1);
            assert_ne!(
                case.order(),
                Case {
                    round: case.round + 1,
                    ..case
                }
                .order()
            );
        }
        assert!(cases("FE", Some("mixed"), Some(0)).is_err());
        assert!(cases("XX", None, None).is_err());
    }
}
