# Blink Copy

Windows 10·11 x64용 파일 복사·이동 프로그램입니다. 기능과 안전 규칙은 [초기 설계 사양](docs/rust-win32-file-copy.md)에 정리했습니다.

**[사용 설명서](docs/guide.md)** · [진행 상황](docs/roadmap.md) · [복사·이동과 검증](docs/transfer.md) · [탐색기 연동](docs/explorer-integration.md) · [안전성 시험](docs/safety.md) · [제3자 고지](docs/third-party.md)

## 시작하기

배포 ZIP을 풀고 `blink-copy.exe`를 실행합니다. 파일이나 폴더를 창에 끌어 놓고 기존 대상 폴더를 지정한 뒤 복사 또는 이동을 시작합니다. 실행만으로 탐색기 메뉴나 기본 동작이 바뀌지 않습니다. 설정에서 현재 사용자 메뉴를 추가한 경우 실행 파일을 옮기거나 삭제하기 전에 같은 위치에서 메뉴를 제거하세요.

작업 목록에서 일시정지·재개·취소, 중복 처리, 실패 항목 재시도와 TSV 이력 내보내기를 지원합니다. 짧은 작업의 조용한 종료는 탐색기 명령이나 `gui copy`처럼 작업을 지정해 시작한 경우에 적용됩니다.

```powershell
.\blink-copy.exe copy --verify "D:\자료\사진" "D:\백업"
.\blink-copy.exe move --keep-both "D:\자료\도면" "E:\백업"
.\blink-copy.exe copy-here "D:\백업"
.\blink-copy.exe gui paste "E:\백업"
```

- CLI는 기본적으로 기존 대상을 교체하지 않습니다. `--overwrite`, `--skip`, `--keep-both` 중 하나를 선택할 수 있습니다. GUI는 중복이 있을 때 묻습니다.
- `copy-here`는 복사만 허용합니다. `paste`는 잘라낸 항목을 이동합니다. GUI 붙여넣기는 잘라내기 이동 전에 확인합니다.
- 다른 볼륨으로 이동할 때는 쓰기 완료 후 파일 내용과 NTFS 스트림을 대조합니다. 반영된 결과와 원본을 다시 확인한 뒤 원본을 삭제합니다. 취소해도 앞서 완료한 항목이 되돌아가지는 않습니다.
- 기본 소형 파일 경로는 장치에 따라 HDD 1개, SSD 8개, USB 이동식 NTFS 32개의 작업자를 재사용합니다. 대기열을 제한하고 원본 잠금과 임시 파일을 유지합니다. 명시적 선행 읽기는 꺼져 있습니다.

## 프로젝트 전용 Rust 환경

처음 복제한 뒤 프로젝트 루트의 PowerShell에서 한 번 실행합니다. Windows의 `curl.exe`와 `certutil.exe`를 사용해 공식 rustup을 내려받고 SHA-256을 확인합니다.

```powershell
.\rust.cmd setup
```

이후에는 개발 명령 앞에 `.\rust.cmd`를 붙입니다.

```powershell
.\rust.cmd cargo run -- --help
.\rust.cmd cargo test --frozen --all-targets --all-features
.\rust.cmd cargo fmt --check
.\rust.cmd cargo clippy --frozen --all-targets --all-features -- -D warnings
.\rust.cmd cargo build --frozen --release
.\rust.cmd cargo build --frozen --release --features desktop --target-dir target\desktop
```

Rust 버전과 구성 요소는 [rust-toolchain.toml](rust-toolchain.toml)에 고정합니다. [rust.cmd](rust.cmd)는 Windows x64 GNU 툴체인과 함께 제공되는 링커를 사용합니다. 버전을 변경했다면 `.\rust.cmd setup`을 다시 실행합니다.

| 경로 | 용도 |
| --- | --- |
| `.tools\rustup` | 컴파일러, 표준 라이브러리, 링커, rustfmt, Clippy |
| `.tools\cargo` | rustup 실행 파일, Cargo 패키지와 Git 의존성 캐시 |
| `.tools\tmp` | 명령 실행 중 사용하는 임시 폴더 |
| `target` | 빌드 결과물 |

위 경로는 Git에서 제외됩니다. `.\rust.cmd rustc --print sysroot`로 현재 컴파일러가 이 프로젝트의 `.tools`를 사용하는지 확인할 수 있습니다.

환경 변수는 명령 실행 중에만 바뀝니다. 직접 실행한 `cargo`나 IDE에는 이 설정이 자동으로 적용되지 않습니다. Windows 시스템 도구와 Git, 상위 폴더의 Cargo 설정은 공유될 수 있습니다.

기본 빌드는 콘솔에서 종료를 기다리는 CLI와 GUI를 함께 지원합니다. `desktop` 빌드는 콘솔 창이 뜨지 않게 Windows 하위 시스템을 사용합니다. GUI와 명령줄은 같은 엔진을 사용합니다.

배포용 ZIP은 `.\scripts\package.ps1`로 생성합니다. `target\dist` 아래 새 폴더에 실행 파일, 사용 설명서, 의존성 고지, ZIP과 체크섬이 만들어집니다. [평가판 검증 기록](docs/release.md)에서 실제 응답 시간과 지원 한계를 확인할 수 있습니다.

## Saetta와 Blink Copy 비교

[7개 방향의 최초 비교 결과](docs/benchmarks/matrix/README.md)에서 Blink 기준본과 Saetta의 복사 126건을 확인할 수 있습니다. [상세 표](docs/benchmarks/matrix/report.md)는 원본 준비와 검증, 복사, 대상 쓰기 완료 대기를 구분합니다. 이 자료의 단일 파일은 USB까지 모두 2 GiB였습니다. [최종 배포본과 기준본의 1만 파일 비교](docs/benchmarks/regression.md)는 별도로 진행했습니다.

[USB 핸들 닫기와 동시 복사 수 분석](docs/benchmarks/copy-usb.md)과 [드라이브별 측정값 CSV](docs/benchmarks/copy-usb.csv)를 확인할 수 있습니다. 이전 [선행 읽기 해제](docs/benchmarks/copy-no-prefetch.md), [선행 읽기 사용](docs/benchmarks/copy-prefetch.md), [임시 파일 처리 개선](docs/benchmarks/copy-publish.md), [병렬 처리 측정](docs/benchmarks/copy-parallel.md), [순차 처리 기준](docs/benchmarks/copy-10000.md)도 보관합니다.

기본 시험은 **HDD와 SSD에서만** 실행합니다. USB는 사용자가 요청하거나 USB 관련 문제를 재현할 때만 별도로 실행합니다. 소형 파일은 4 KiB 10,000개, 단일 대용량 파일은 D·E 사이에서 2 GiB, F가 포함된 모든 방향에서 750 MiB입니다. 프로그램별 3회씩 같은 원본으로 측정합니다. D·F에서는 Saetta, E에서는 Blink Copy가 1·3회차에 먼저 실행되며 두 번째 회차는 순서를 바꿉니다. 탐색기와 예열 복사는 제외합니다.

```powershell
.\rust.cmd cargo build --release --locked --bins --example compare
.\target\release\examples\compare.exe small
```

드라이브별 대용량 시험과 혼합 폴더·트리까지 포함하는 확장 시험은 아래에서 하나를 선택합니다.

| 명령 | 범위 |
|---|---|
| `compare.exe large` | D→D, E→E 각 2 GiB. 같은 드라이브에 여유 공간 4.25 GiB 이상 필요 |
| `matrix.exe standard` | D→D, E→E, D↔E 양방향의 3개 유형 전부. 두 프로그램 각 3회, 총 72건 |
| `compare.exe large --usb` | F→F 단일 750 MiB. 여유 공간 1,756 MiB 이상 필요 |
| `compare.exe small --usb` | F→F 소형 파일 1만 개 |
| `matrix.exe EF large` 또는 `matrix.exe FE large` | 지정한 방향만 750 MiB로 비교 |
| `matrix.exe all` | USB를 명시적으로 포함한 전체 7방향, 총 126건 |

`matrix.exe`를 사용하려면 `.\rust.cmd cargo build --release --frozen --bins --example matrix`로 빌드합니다. 결과는 `target`에 남습니다. `scripts\summarize-matrix.ps1`의 `-FixedOnly` 옵션으로 D·E의 72건을 집계할 수 있습니다. 이전 USB 2 GiB 결과와 750 MiB 결과를 하나의 표본으로 합치지 않습니다. `stages.exe`의 일반·반영·선행 읽기 진단에서도 F를 기본 제외합니다. USB를 검사할 때만 `--usb`를 붙이거나 USB 전용 `stages.exe usb`를 사용합니다.

- 선택한 드라이브에 일반 폴더 `test`가 있어야 합니다. 설치된 [Saetta 1.4.9.0](docs/benchmarks/saetta-1.4.9.md)의 실행 별칭을 사용하며 경로를 포함한 이력이 켜져 있고 복사 중 해시 검증이 꺼져 있어야 합니다. 앱 설정은 그대로 두고 Saetta에 작업 이력이 남습니다.
- `test\blink-copy-<모드>-<번호>-r<회차>`에만 시험 데이터를 만듭니다. 복사본은 검증 직후, 공통 원본은 두 복사와 원본 검증이 끝난 뒤 정리합니다. 실패한 드라이브의 미검증 자료는 남기고 다음 드라이브를 진행합니다.
- [측정 기준](docs/rust-win32-file-copy.md#드라이브별-복사-비교)에 따라 원본과 복사본이 모두 검증된 회차·드라이브만 `target\compare-<모드>-<번호>.csv`에 기록합니다. 준비·원본 검증은 회차별로 드라이브당 한 번만 잰 공통값입니다. 복사·대상 검증은 프로그램별로 따로 잽니다. `compare.exe`의 대용량 시험과 `matrix.exe`의 모든 시험에서 원본과 대상의 쓰기 완료 대기 시간도 잽니다. 소형 시험의 flush 열은 0으로 기록합니다.
- 이미 1회차가 끝났다면 `compare.exe small --from-round 2`로 2·3회차만 실행할 수 있습니다. 별도 CSV를 만들며 이전 CSV와 자동으로 합산하지 않습니다.

프로젝트 내부에서 Blink Copy만 점검하려면 릴리스 빌드 후 `.\rust.cmd cargo run --release --example baseline`을 사용합니다. 기본값은 10,000개 1회입니다. 이전 [Blink Copy 기준 측정](docs/copyfile2-baseline.md)과 [탐색기 포함 30,000개 비교](docs/benchmarks/copy-30000.md)는 당시 조건으로 남겨 두었습니다.
