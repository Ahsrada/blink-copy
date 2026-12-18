//! Real CfApi placeholders backed by memory. Only the disposable Windows
//! Sandbox guest may register this provider (scripts/test-explorer.ps1).
use super::*;
use std::{
    hash::{BuildHasher, RandomState},
    mem::offset_of,
    os::windows::{ffi::OsStrExt, fs::MetadataExt, io::AsRawHandle},
    process::Command,
    sync::{
        LazyLock,
        atomic::{AtomicBool, AtomicUsize},
    },
    thread,
    time::{Duration, Instant},
};
use windows_sys::{
    Win32::{
        Foundation::STATUS_CLOUD_FILE_NETWORK_UNAVAILABLE,
        Storage::{
            CloudFilters::*,
            FileSystem::{
                FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_NORMAL, FILE_ATTRIBUTE_REPARSE_POINT,
                FILE_BASIC_INFO,
            },
        },
    },
    core::{GUID, w},
};

// Cross a hydration range boundary and include a non-page-aligned tail.
static DATA: LazyLock<Vec<u8>> = LazyLock::new(|| {
    (0..9 * 1024 * 1024 + 37)
        .map(|i| (i ^ (i >> 12) ^ (i >> 20)) as u8)
        .collect()
});
static FETCHES: AtomicUsize = AtomicUsize::new(0);
static HOLD_FROM: AtomicUsize = AtomicUsize::new(usize::MAX);
static FAIL: AtomicBool = AtomicBool::new(false);

unsafe extern "system" fn fetch(
    info: *const CF_CALLBACK_INFO,
    params: *const CF_CALLBACK_PARAMETERS,
) {
    // Only registered for FETCH_DATA. CfApi owns these pointers until return.
    let (info, request) = unsafe { (&*info, (*params).Anonymous.FetchData) };
    FETCHES.fetch_add(1, Relaxed);
    let mut offset = request.RequiredFileOffset as usize;
    let end = offset
        .saturating_add(request.RequiredLength as usize)
        .min(DATA.len());
    let op = CF_OPERATION_INFO {
        StructSize: size_of::<CF_OPERATION_INFO>() as u32,
        Type: CF_OPERATION_TYPE_TRANSFER_DATA,
        ConnectionKey: info.ConnectionKey,
        TransferKey: info.TransferKey,
        CorrelationVector: info.CorrelationVector,
        RequestKey: info.RequestKey,
        ..Default::default()
    };
    // Return a prefix and stall the rest so an async progress sample sees
    // a real, partially present file even if Windows requested all bytes.
    let boundary = HOLD_FROM.load(Relaxed);
    if offset < boundary && boundary < end {
        transfer(&op, offset, boundary);
        offset = boundary;
    }
    let start = Instant::now();
    while offset >= HOLD_FROM.load(Relaxed) && start.elapsed() < Duration::from_secs(5) {
        thread::sleep(Duration::from_millis(5));
    }
    transfer(&op, offset, end);
}

fn transfer(op: &CF_OPERATION_INFO, offset: usize, end: usize) {
    let bytes = DATA.get(offset..end).filter(|_| !FAIL.load(Relaxed));
    let transfer = CF_OPERATION_PARAMETERS_0_0 {
        Flags: CF_OPERATION_TRANSFER_DATA_FLAG_NONE,
        CompletionStatus: if bytes.is_some() {
            0
        } else {
            STATUS_CLOUD_FILE_NETWORK_UNAVAILABLE
        },
        Buffer: bytes.map_or(std::ptr::null(), |b| b.as_ptr().cast()),
        Offset: offset as i64,
        Length: end.saturating_sub(offset) as i64,
    };
    let mut response = CF_OPERATION_PARAMETERS {
        ParamSize: (offset_of!(CF_OPERATION_PARAMETERS, Anonymous) + size_of_val(&transfer)) as u32,
        Anonymous: CF_OPERATION_PARAMETERS_0 {
            TransferData: transfer,
        },
    };
    // The request may already have been cancelled. Never panic across FFI.
    unsafe { CfExecute(op, &mut response) };
}

fn check(call: &str, hr: i32) -> io::Result<()> {
    if hr < 0 {
        return Err(Error::other(format!("{call} failed: 0x{hr:08X}")));
    }
    Ok(())
}

struct Provider {
    base: PathBuf,
    root: Vec<u16>,
    registered: bool,
    connection: Option<CF_CONNECTION_KEY>,
}

impl Provider {
    fn new() -> io::Result<Self> {
        assert_eq!(std::env::var("BLINK_TEST_CLOUD").as_deref(), Ok("1"));
        assert_eq!(
            std::env::var("USERNAME").as_deref(),
            Ok("WDAGUtilityAccount")
        );
        assert_eq!(
            std::env::var("USERPROFILE").as_deref(),
            Ok(r"C:\Users\WDAGUtilityAccount")
        );
        let parent = Path::new(r"C:\");
        crate::cloud::expose_placeholders();
        let nonce = RandomState::new().hash_one(std::process::id());
        let base = parent.join(format!("blink-cloud-{nonce:016x}"));
        eprintln!("Cloud Files fixture {}", base.display());
        fs::create_dir(&base)?;
        let root = base.join("source");
        let mut provider = Self {
            base,
            root: root.as_os_str().encode_wide().chain([0]).collect(),
            registered: false,
            connection: None,
        };
        fs::create_dir(&root)?;
        fs::create_dir(provider.base.join("dest"))?;
        let reg = CF_SYNC_REGISTRATION {
            StructSize: size_of::<CF_SYNC_REGISTRATION>() as u32,
            ProviderName: w!("Blink Copy Sandbox"),
            ProviderVersion: w!("1.0"),
            ProviderId: GUID::from_u128(0x69bc88c2_08dc_4f19_81b5_afd63e29a59d),
            SyncRootIdentity: b"blink".as_ptr().cast(),
            SyncRootIdentityLength: 5,
            ..Default::default()
        };
        let policies = CF_SYNC_POLICIES {
            StructSize: size_of::<CF_SYNC_POLICIES>() as u32,
            Hydration: CF_HYDRATION_POLICY {
                Primary: CF_HYDRATION_POLICY_PROGRESSIVE,
                Modifier: 0,
            },
            Population: CF_POPULATION_POLICY {
                Primary: CF_POPULATION_POLICY_ALWAYS_FULL,
                Modifier: 0,
            },
            ..Default::default()
        };
        let path = provider.root.as_ptr();
        check("CfRegisterSyncRoot", unsafe {
            CfRegisterSyncRoot(
                path,
                &reg,
                &policies,
                CF_REGISTER_FLAG_DISABLE_ON_DEMAND_POPULATION_ON_ROOT,
            )
        })?;
        provider.registered = true;
        static CALLBACKS: [CF_CALLBACK_REGISTRATION; 2] = [
            CF_CALLBACK_REGISTRATION {
                Type: CF_CALLBACK_TYPE_FETCH_DATA,
                Callback: Some(fetch),
            },
            CF_CALLBACK_REGISTRATION {
                Type: CF_CALLBACK_TYPE_NONE,
                Callback: None,
            },
        ];
        let mut key = 0;
        check("CfConnectSyncRoot", unsafe {
            CfConnectSyncRoot(
                path,
                CALLBACKS.as_ptr(),
                std::ptr::null(),
                CF_CONNECT_FLAG_NONE,
                &mut key,
            )
        })?;
        provider.connection = Some(key);
        crate::cloud::set_test_root(&root);
        Ok(provider)
    }

    fn create(&self, name: &str, directory: bool) -> io::Result<PathBuf> {
        eprintln!("Creating placeholder {name}");
        let path = self.base.join("source").join(name);
        let parent: Vec<u16> = path
            .parent()
            .unwrap()
            .as_os_str()
            .encode_wide()
            .chain([0])
            .collect();
        let wide: Vec<u16> = path.file_name().unwrap().encode_wide().chain([0]).collect();
        let mut item = CF_PLACEHOLDER_CREATE_INFO {
            RelativeFileName: wide.as_ptr(),
            FsMetadata: CF_FS_METADATA {
                BasicInfo: FILE_BASIC_INFO {
                    FileAttributes: if directory {
                        FILE_ATTRIBUTE_DIRECTORY
                    } else {
                        FILE_ATTRIBUTE_NORMAL
                    },
                    ..Default::default()
                },
                FileSize: if directory { 0 } else { DATA.len() as i64 },
            },
            FileIdentity: name.as_ptr().cast(),
            FileIdentityLength: name.len() as u32,
            Flags: CF_PLACEHOLDER_CREATE_FLAG_MARK_IN_SYNC
                | if directory {
                    CF_PLACEHOLDER_CREATE_FLAG_DISABLE_ON_DEMAND_POPULATION
                } else {
                    0
                },
            ..Default::default()
        };
        let mut processed = 0;
        check("CfCreatePlaceholders", unsafe {
            CfCreatePlaceholders(
                parent.as_ptr(),
                &mut item,
                1,
                CF_CREATE_FLAG_STOP_ON_ERROR,
                &mut processed,
            )
        })?;
        check("placeholder", item.Result)?;
        assert_eq!(processed, 1);
        Ok(path)
    }

    fn placeholder(&self, name: &str) -> io::Result<Request> {
        Ok(Request {
            operation: Operation::Copy,
            policy: Policy::Overwrite,
            verify: true,
            sources: vec![self.create(name, false)?],
            destination: self.base.join("dest"),
        })
    }
}

impl Drop for Provider {
    fn drop(&mut self) {
        if let Some(key) = self.connection
            && let Err(e) = check("CfDisconnectSyncRoot", unsafe { CfDisconnectSyncRoot(key) })
        {
            eprintln!("{e}");
        }
        if self.registered
            && let Err(e) = check("CfUnregisterSyncRoot", unsafe {
                CfUnregisterSyncRoot(self.root.as_ptr())
            })
        {
            eprintln!("{e}");
            return;
        }
        let _ = fs::remove_dir_all(&self.base);
    }
}

fn checked_copy(req: &Request, state: &Progress) -> io::Result<()> {
    eprintln!("{:?} {:?} {:?}", req.operation, req.policy, req.sources);
    state.enable_tracking();
    let selection = capture(req, state)?;
    run_checked(
        req,
        state,
        None,
        Some(&selection),
        |_| panic!("unexpected prompt"),
        |_| {},
    )
}

// Observe the actual transfer while the provider holds the requested range.
fn delayed_copy(req: &Request, cancel: bool) -> io::Result<()> {
    let state = Progress::default();
    let before = FETCHES.load(Relaxed);
    let boundary = if cancel { 0 } else { 65536 };
    HOLD_FROM.store(boundary, Relaxed);
    let (result, download, counts) = thread::scope(|scope| {
        let worker = scope.spawn(|| checked_copy(req, &state));
        let start = Instant::now();
        while !worker.is_finished()
            && (FETCHES.load(Relaxed) == before
                || state.download().is_none_or(|(_, n, _)| n < boundary as u64))
            && start.elapsed() < Duration::from_secs(3)
        {
            thread::sleep(Duration::from_millis(5));
        }
        let download = state.download();
        let counts = state.byte_counts();
        if cancel {
            state.cancel();
            // Keep provider data unavailable through a cancellation poll.
            thread::sleep(Duration::from_millis(250));
            eprintln!(
                "cancel drained before provider resumed: {}",
                worker.is_finished()
            );
        }
        HOLD_FROM.store(usize::MAX, Relaxed);
        (worker.join().unwrap(), download, counts)
    });
    if cancel {
        assert_eq!(result.unwrap_err().kind(), ErrorKind::Interrupted);
        assert_eq!(state.byte_counts(), (0, 0));
    } else {
        result?;
        assert_eq!(state.byte_counts(), (DATA.len() as u64, 0));
    }
    let (path, present, total) = download.expect("missing separate download progress");
    eprintln!("Observed download {present}/{total} with {counts:?} copy bytes");
    assert_eq!(path.file_name(), req.sources[0].file_name());
    assert!(present >= boundary as u64 && present < total && total == DATA.len() as u64);
    assert_eq!(counts, (0, 0));
    assert!(state.download().is_none());
    Ok(())
}

fn hydrate(path: &Path, length: i64) -> io::Result<()> {
    let source = File::options()
        .access_mode(FILE_READ_ATTRIBUTES)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
        .open(path)?;
    check("CfHydratePlaceholder", unsafe {
        CfHydratePlaceholder(
            source.as_raw_handle(),
            0,
            length,
            CF_HYDRATE_FLAG_NONE,
            std::ptr::null_mut(),
        )
    })
}

fn mixed_selection(provider: &Provider) -> io::Result<()> {
    let mut req = provider.placeholder("other.bin")?;
    let folder = provider.create("folder", true)?;
    fs::write(folder.join("plain.txt"), b"text")?;
    hydrate(&provider.create("folder/local.bin", false)?, -1)?;
    provider.create("folder/remote.bin", false)?;
    req.sources.push(folder);
    req.verify = false;
    req.policy = Policy::Refuse;

    // Force the post-verification pause on the first file. A non-overwrite
    // selection with optional verification off must still reach this point.
    let state = Progress::default();
    thread::scope(|scope| {
        let worker = scope.spawn(|| {
            tests::PAUSE_AFTER_VERIFY.set(true);
            checked_copy(&req, &state)
        });
        let start = Instant::now();
        while !state.is_paused()
            && !worker.is_finished()
            && start.elapsed() < Duration::from_secs(10)
        {
            thread::sleep(Duration::from_millis(5));
        }
        let verified = state.is_paused();
        if verified {
            state.set_paused(false);
        } else {
            state.cancel();
        }
        worker.join().unwrap()?;
        assert!(verified);
        Ok::<_, Error>(())
    })?;
    assert_eq!(state.files.load(Relaxed), 4);
    assert_eq!(state.byte_counts(), (3 * DATA.len() as u64 + 4, 0));
    for file in ["other.bin", "folder/local.bin", "folder/remote.bin"] {
        assert!(fs::read(req.destination.join(file))? == *DATA, "{file}");
    }
    assert_eq!(fs::read(req.destination.join("folder/plain.txt"))?, b"text");
    Ok(())
}

fn shell_probe(req: &Request) -> io::Result<()> {
    eprintln!("Probing shell selection");
    let source = &req.sources[0];
    let output = Command::new(std::env::current_exe()?.with_file_name("shell_probe.exe"))
        .args([
            "--ignored",
            "--exact",
            "data::tests::shell_cloud_probe",
            "--nocapture",
        ])
        .env("OneDrive", source.parent().unwrap())
        .env("BLINK_TEST_SRC", source)
        .env("BLINK_TEST_DEST", &req.destination)
        .output()?;
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        output.status.success() && stdout.contains("1 passed"),
        "{stdout}\n{}",
        String::from_utf8_lossy(&output.stderr)
    );
    Ok(())
}

fn cli_copy(provider: &Provider) -> io::Result<()> {
    let source = provider.create("cli.bin", false)?;
    let destination = provider.base.join("dest");
    let output = Command::new(std::env::current_exe()?.with_file_name("blink-copy.exe"))
        .env("OneDrive", source.parent().unwrap())
        .arg("copy")
        .arg(&source)
        .arg(&destination)
        .output()?;
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(fs::read(destination.join("cli.bin"))? == *DATA);
    Ok(())
}

#[test]
#[ignore = "requires scripts/test-explorer.ps1 -Suite Cloud"]
fn cloud_provider() -> io::Result<()> {
    let provider = Provider::new()?;
    let mut req = provider.placeholder("online.bin")?;
    assert!(
        capture(
            &Request {
                operation: Operation::Move,
                ..req.clone()
            },
            &Progress::default()
        )
        .is_err()
    );
    assert_eq!(FETCHES.load(Relaxed), 0);
    shell_probe(&req)?;
    let target = req.destination.join("online.bin");
    fs::write(&target, b"old")?;
    req.policy = Policy::Skip;
    let state = Progress::default();
    checked_copy(&req, &state)?;
    assert_eq!(state.skipped.load(Relaxed), 1);
    assert_eq!(FETCHES.load(Relaxed), 0);
    assert_eq!(fs::read(&target)?, b"old");
    req.policy = Policy::Ask;
    run(&req, &Progress::default(), |_| {
        assert_eq!(FETCHES.load(Relaxed), 0);
        Ok(Decision {
            action: Policy::Skip,
            all: false,
        })
    })?;
    assert_eq!(FETCHES.load(Relaxed), 0);
    assert_eq!(fs::read(&target)?, b"old");
    req.policy = Policy::Overwrite;
    delayed_copy(&req, false)?;
    assert!(fs::read(&target)? == *DATA);
    assert_eq!(
        fs::symlink_metadata(&target)?.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT,
        0
    );

    let before = FETCHES.load(Relaxed);
    fs::remove_file(&target)?;
    shell_probe(&req)?;
    fs::write(req.sources[0].with_file_name("online.bin:tag"), b"stream")?;
    let state = Progress::default();
    checked_copy(&req, &state)?;
    assert_eq!(state.download_elapsed(), Duration::ZERO);
    assert!(fs::read(&target)? == *DATA);
    assert_eq!(fs::read(req.destination.join("online.bin:tag"))?, b"stream");
    assert_eq!(FETCHES.load(Relaxed), before);
    fs::remove_file(&target)?;
    req.operation = Operation::Move;
    assert!(checked_copy(&req, &Progress::default()).is_err());
    assert!(req.sources[0].try_exists()? && !target.try_exists()?);

    let req = provider.placeholder("partial.bin")?;
    hydrate(&req.sources[0], 65536)?;
    // PROGRESSIVE may hydrate the rest in the background before our open.
    let state = Progress::default();
    checked_copy(&req, &state)?;
    eprintln!(
        "After 64 KiB prefetch, download took {:?}",
        state.download_elapsed()
    );
    assert_eq!(state.byte_counts(), (DATA.len() as u64, 0));
    let partial = req.destination.join("partial.bin");
    assert!(fs::read(&partial)? == *DATA);
    fs::remove_file(partial)?;

    let req = provider.placeholder("protected.bin")?;
    let target = req.destination.join("protected.bin");
    fs::write(&target, b"unrelated")?;
    let before = FETCHES.load(Relaxed);
    FAIL.store(true, Relaxed);
    assert!(checked_copy(&req, &Progress::default()).is_err());
    FAIL.store(false, Relaxed);
    assert!(FETCHES.load(Relaxed) > before);
    assert_eq!(fs::read(&target)?, b"unrelated");
    delayed_copy(&req, true)?;
    assert_eq!(fs::read(&target)?, b"unrelated");
    assert_eq!(fs::read_dir(&req.destination)?.count(), 1);
    mixed_selection(&provider)?;
    cli_copy(&provider)?;
    let base = provider.base.clone();
    drop(provider);
    assert!(!base.try_exists()?, "provider cleanup failed");
    Ok(())
}
