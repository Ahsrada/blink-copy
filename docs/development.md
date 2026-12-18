# 프로젝트 전용 Rust 환경

처음 복제한 뒤 프로젝트 루트의 PowerShell에서 한 번 실행합니다. Windows의 `curl.exe`와 `certutil.exe`를 사용해 공식 rustup을 내려받고 SHA-256을 확인합니다.

```powershell
.\rust.cmd setup
.\rust.cmd cargo fetch --locked
```

두 번째 명령은 첫 빌드에 필요한 의존성을 고정된 버전으로 받습니다. 이후에는 개발 명령 앞에 `.\rust.cmd`를 붙입니다.

```powershell
.\rust.cmd cargo run -- --help
.\rust.cmd cargo test --frozen --all-targets --all-features
.\rust.cmd cargo build --frozen --examples --all-features
.\rust.cmd cargo fmt --check
.\rust.cmd cargo clippy --frozen --all-targets --all-features -- -D warnings
.\rust.cmd cargo build --frozen --release
.\rust.cmd cargo build --frozen --release --features desktop --target-dir target\desktop
```

공용 벤치마크 검증 시험은 `compare` 예제에서, 데이터 스트림 검증 시험은 제품에서 한 번씩 실행합니다. `cargo build --examples`는 자체 시험이 없는 GUI·실행 취소 진단 도구까지 빌드합니다. 이 명령으로 진단 도구가 실행되지는 않습니다. [벤치마크](benchmarking.md)를 실행할 때는 제품과 측정 도구를 같은 프로필과 `--target-dir`로 빌드합니다.

Rust 버전과 구성 요소는 [rust-toolchain.toml](../rust-toolchain.toml)에 고정합니다. [rust.cmd](../rust.cmd)는 Windows x64 GNU 툴체인과 함께 제공되는 링커를 사용합니다. 버전을 변경했다면 `.\rust.cmd setup`을 다시 실행합니다.

| 경로 | 용도 |
| --- | --- |
| `.tools\rustup` | 컴파일러, 표준 라이브러리, 링커, rustfmt, Clippy |
| `.tools\cargo` | rustup 실행 파일, Cargo 패키지와 Git 의존성 캐시 |
| `.tools\tmp` | 명령 실행 중 사용하는 임시 폴더 |
| `target` | 빌드 결과물 |

위 경로는 Git에서 제외됩니다. `.\rust.cmd rustc --print sysroot`로 현재 컴파일러가 이 프로젝트의 `.tools`를 사용하는지 확인할 수 있습니다.

환경 변수는 명령 실행 중에만 바뀝니다. 직접 실행한 `cargo`나 IDE에는 이 설정이 자동으로 적용되지 않습니다. Windows 시스템 도구와 Git, 상위 폴더의 Cargo 설정은 공유될 수 있습니다.

기본 빌드는 콘솔에서 종료를 기다리는 CLI와 GUI를 함께 지원합니다. `desktop` 빌드는 콘솔 창이 뜨지 않게 Windows 하위 시스템을 사용합니다. GUI와 명령줄은 같은 엔진을 사용합니다.

배포용 ZIP은 `.\scripts\package.ps1`로 생성합니다. `target\dist` 아래 새 폴더에 실행 파일, 탐색기 연동 DLL, 사용 설명서, 의존성 고지, ZIP과 체크섬이 만들어집니다. [평가판 검증 기록](release.md)에서 실제 응답 시간과 지원 한계를 확인할 수 있습니다.

## 탐색기 회귀 시험

Windows Sandbox가 설치된 PC에서는 프로젝트 루트에서 `.\scripts\test-explorer.ps1 -RequireAll` 명령으로 빌드부터 게스트 종료까지 자동화할 수 있습니다. `-PrepareOnly` 옵션은 실행할 파일과 설정만 준비합니다. [시험 범위와 결과 판정](explorer-sandbox.md)을 확인하세요.
