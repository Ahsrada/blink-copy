# 개발 환경과 검증 방법

새 Windows 11 PC에서는 [원본 저장소 클론과 첫 검증](../plans.md#windows-11-에이전트-시작-지시)부터 진행합니다. 아래 명령은 용도별로 다시 실행할 때 사용합니다.

## 프로젝트 전용 Rust 환경

처음 복제한 뒤 프로젝트 루트의 PowerShell에서 한 번 실행합니다. Windows의 `curl.exe`와 `certutil.exe`를 사용해 공식 rustup을 내려받고 SHA-256을 확인합니다.

```powershell
.\rust.cmd setup
.\rust.cmd cargo fetch --locked
```

`cargo fetch --locked`는 [Cargo.lock](../Cargo.lock)에 고정한 의존성을 내려받습니다. 이후 명령은 프로젝트 안의 툴체인을 사용합니다.

```powershell
.\rust.cmd rustc -Vv
.\rust.cmd rustc --print sysroot
```

Rust 버전과 구성 요소는 [rust-toolchain.toml](../rust-toolchain.toml)에 고정합니다. [rust.cmd](../rust.cmd)는 Windows x64 GNU 툴체인과 함께 제공되는 링커를 사용합니다. 버전을 변경했다면 `.\rust.cmd setup`을 다시 실행합니다.

| 경로 | 용도 |
| --- | --- |
| `.tools\rustup` | 컴파일러, 표준 라이브러리, 링커, rustfmt, Clippy |
| `.tools\cargo` | rustup 실행 파일, Cargo 패키지와 Git 의존성 캐시 |
| `.tools\tmp` | 명령 실행 중 사용하는 임시 폴더 |
| `target` | 빌드 결과물 |

위 경로는 Git에서 제외됩니다. `.\rust.cmd rustc --print sysroot`로 현재 컴파일러가 이 프로젝트의 `.tools`를 사용하는지 확인할 수 있습니다.

환경 변수는 명령 실행 중에만 바뀝니다. 직접 실행한 `cargo`나 IDE에는 이 설정이 자동으로 적용되지 않습니다. Windows 시스템 도구와 Git, 상위 폴더의 Cargo 설정은 공유될 수 있습니다.

## 빌드와 자동 시험

```powershell
.\rust.cmd cargo fmt --all -- --check
.\rust.cmd cargo clippy --frozen --all-targets --all-features -- -D warnings
.\rust.cmd cargo test --frozen --all-targets --all-features
.\rust.cmd cargo test --release --frozen --all-targets --all-features
```

`--frozen`은 잠금 파일 변경과 네트워크 접근을 막습니다. 의존성이 누락됐다면 저장소 루트에서 `.\rust.cmd cargo fetch --locked`를 다시 실행합니다. 일반 콘솔 빌드는 `.\rust.cmd cargo build --frozen --release`, 도움말은 `.\rust.cmd cargo run --frozen -- --help`로 확인합니다. 예제만 빌드할 때는 `.\rust.cmd cargo build --frozen --examples --all-features`를 사용합니다.

0.1.4 기준으로 일반 시험에서 제외되는 9건은 각각 실행 조건이 다릅니다. `--ignored` 전체 실행은 피하고 필요한 시험만 선택합니다.

| 시험 | 건수 | 실행 조건 |
| --- | ---: | --- |
| 볼륨 간 CLI·작업 대기열·셸 선택 | 3 | [볼륨과 경로 제약](explorer-sandbox.md#두-볼륨을-사용하는-별도-시험)을 확인한 뒤 `cross_volume`만 선택 |
| 실제 심볼릭 링크와 경합 | 2 | Windows Sandbox의 `-Suite Links` |
| 시험용 Cloud Files 공급자와 셸 | 2 | Windows Sandbox의 `-Suite Cloud`. 호스트에서 시험 공급자를 등록하지 않음 |
| 대량 선택과 폴더 복사 비용 | 1 | [선택 측정](benchmarks/selection-013.md)의 전용 시험 폴더 필요 |
| 장치 판정 | 1 | [기존 시험기의 D·E·F 경로](../src/storage.rs)를 사용하므로 새 PC에서는 드라이브 구성을 먼저 확인 |

## 배포본과 창 진단

[패키지 스크립트](../scripts/package.ps1)는 `desktop` 기능을 켜고 `target\candidate\release`에 EXE와 DLL을 함께 빌드합니다. `target\dist\<시각>` 아래에 사용 설명서와 의존성 고지를 포함한 ZIP을 만들고 모든 항목을 대조합니다. `SHA256SUMS.txt`에는 ZIP·EXE·DLL의 해시가 있습니다. 패키지 작성만으로 탐색기 연동이나 GitHub 배포가 이루어지지 않습니다.

```powershell
.\scripts\package.ps1
```

GitHub 정식 릴리스에는 `blink-copy-<버전>-windows-x64.zip`과 `SHA256SUMS.txt`를 올립니다. ZIP의 최상위에 `blink-copy.exe`, `blink_copy_shell.dll`, `guide.md`, `LICENSE`, `third-party.html`을 넣습니다. [앱 내 업데이트](update.md)는 GitHub 릴리스 API에서 ZIP의 이름과 크기, SHA-256을 확인합니다. 배포한 ZIP의 크기와 GitHub에 표시된 해시가 로컬 패키지와 일치하는지 확인하세요.

[탐색기 자동 시험](explorer-sandbox.md)과 같은 소스·툴체인으로 빌드했다면 이번 패키지의 EXE·DLL 해시를 해당 실행의 `history.log` 첫 부분과 대조합니다. ZIP에는 설명서도 포함되므로 이전 배포 ZIP의 해시와 다를 수 있습니다.

대화형 시험 데스크톱에서 [GUI 진단 도구](../examples/gui_probe.rs)를 실행합니다. 이 도구는 자체 시험용 창과 설정을 사용합니다. 사용자에게 보이는 창이 열립니다.

```powershell
.\rust.cmd cargo build --frozen --release --target-dir target\candidate --example gui_probe
.\target\candidate\release\examples\gui_probe.exe .\target\candidate\release\blink-copy.exe all
```

`all`에는 짧은 작업, 완료, 취소, 건너뛰기, 오류가 포함됩니다. 마지막 인자를 바꿔 `extra`로 설정·재시도, `duplicate`로 동명 원본 보호, `queue`로 대기열을 확인합니다. `capture`는 화면을 저장합니다. `details`는 [1 GiB 파일 3개](../examples/gui_probe/fixture.rs)를 실제로 만들고 복사하므로 원본과 사본을 합해 6 GiB 이상의 여유 공간을 확보한 뒤 별도로 실행합니다.

## 수정할 코드 찾기

| 작업 | 시작 파일 |
| --- | --- |
| EXE와 탐색기 DLL의 빌드 경계 | [Cargo.toml](../Cargo.toml) · [CLI와 GUI 진입점](../src/main.rs) · [COM 진입점](../src/drop_handler.rs) |
| 연동 켜기와 끄기, 명령 선택과 실행 | [등록](../src/default_copy.rs) · [등록 검사](../src/shell/registration.rs) · [선택 목록](../src/drop_handler/data.rs) · [EXE 실행](../src/drop_handler/launch.rs) |
| 복사 성능과 드라이브 판정 | [복사](../src/copy.rs) · [작업자와 대기열](../src/copy/pipeline.rs) · [저장 장치](../src/storage.rs) · [Win32 파일 처리](../src/win32.rs) |
| 이동·교체·검증 | [전송 계획](../src/transfer.rs) · [볼륨 간 이동](../src/transfer/staged.rs) · [교체](../src/transfer/fsops.rs) · [본문과 추가 스트림](../src/verify.rs) |
| OneDrive와 이름 충돌 | [동기화 루트 판별](../src/cloud.rs) · [다운로드](../src/transfer/onedrive.rs) · [시험 공급자](../src/transfer/cloud_tests.rs) · [충돌 대기열](../src/transfer/conflicts.rs) |
| 작업과 화면 | [작업 대기열](../src/jobs.rs) · [창 전환](../src/gui.rs) · [화면 구성](../src/gui/view.rs) · [네이티브 컨트롤](../src/gui/native.rs) · [설정](../src/preferences.rs) |
