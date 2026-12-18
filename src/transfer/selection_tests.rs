use super::*;
use std::time::{Instant, UNIX_EPOCH};

// Exercise the same capture and Ask path as the GUI without opening windows.
#[test]
#[ignore = "compares individual selection with folder copy in BLINK_BENCH_DIR"]
fn measure_selection() -> io::Result<()> {
    let base = copy::checked_root(&PathBuf::from(std::env::var_os("BLINK_BENCH_DIR").unwrap()))?;
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let root = base.join(format!("blink-selection-{stamp}"));
    fs::create_dir(&root)?;
    let folder = root.join("input");
    fs::create_dir(&folder)?;
    let mut sources = Vec::new();
    let block = |i: usize| [i.to_le_bytes(); 512].as_flattened().to_vec();
    for i in 0..512 {
        let path = folder.join(format!("{i:04}.bin"));
        fs::write(&path, block(i))?;
        sources.push(path);
    }
    for (round, individual) in [true, false, false, true, true, false]
        .into_iter()
        .enumerate()
    {
        let destination = root.join(format!("dest-{round}"));
        fs::create_dir(&destination)?;
        let req = Request {
            sources: if individual {
                sources.clone()
            } else {
                vec![folder.clone()]
            },
            destination: destination.clone(),
            operation: Operation::Copy,
            policy: Policy::Ask,
            verify: false,
        };
        let state = Progress::default();
        state.enable_tracking();
        let start = Instant::now();
        let selection = capture(&req, &state)?;
        run_checked(&req, &state, None, Some(&selection), |_| panic!(), |_| {})?;
        let ms = start.elapsed().as_secs_f64() * 1000.;
        let out = if individual {
            destination.clone()
        } else {
            destination.join("input")
        };
        assert_eq!(state.files.load(Relaxed), sources.len() as u64);
        for (i, path) in sources.iter().enumerate() {
            let target = out.join(path.file_name().unwrap());
            assert_eq!(fs::read(&target)?, block(i));
            fs::remove_file(target)?;
        }
        fs::remove_dir(&out)?;
        if !individual {
            fs::remove_dir(&destination)?;
        }
        println!("round={round} individual={individual} files=512 ms={ms:.3}");
    }
    for (i, path) in sources.iter().enumerate() {
        assert_eq!(fs::read(path)?, block(i));
        fs::remove_file(path)?;
    }
    fs::remove_dir(folder)?;
    fs::remove_dir(root)
}
