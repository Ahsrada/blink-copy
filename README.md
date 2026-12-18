# Blink Copy

Windows 10·11 x64용 파일 복사·이동 프로그램입니다. 기능과 안전 규칙은 [초기 설계 사양](docs/rust-win32-file-copy.md)에 정리했습니다.

## 1단계에서 시험할 수 있는 기능

현재 버전은 `CopyFile2`로 새 파일과 폴더를 복사하는 콘솔 프로그램입니다. 아래 명령은 프로젝트 루트에서 빌드한 뒤 실행합니다. 대상 폴더는 미리 만들어 두세요.

```powershell
.\target\release\blink-copy.exe copy "D:\자료\사진" "D:\백업"
.\target\release\blink-copy.exe copy-here "D:\백업"
```

첫 명령은 `D:\백업\사진`을 만듭니다. 두 번째는 탐색기에서 Ctrl+C로 선택한 파일과 폴더를 복사합니다. 클립보드의 잘라내기 요청과 가상 항목은 거절합니다. [탐색기 연동 범위](docs/explorer-integration.md)에 기본 붙여넣기와 드래그의 지원 여부를 정리했습니다.

- 같은 이름이 있으면 덮어쓰기나 폴더 병합 없이 중단합니다. 원본 내부로의 복사와 정션·심볼릭 링크도 거절합니다.
- 각 파일을 대상 폴더의 고유한 임시 이름으로 복사한 뒤 최종 이름으로 변경합니다. 로컬 NTFS의 64 KiB 이하 파일은 `CopyFile2`가 연 대상 핸들을 복제해 같은 폴더에서 이름만 바꿉니다. 핸들을 복제하지 못했거나 기존 방식을 사용하는 경우에는 임시 파일을 다시 열어 ID를 대조합니다. 작업 중 같은 이름이 생겨도 기존 파일을 교체하지 않습니다.
- 64 KiB 이하의 파일이 16개 이상 이어지면 복사 작업이 끝날 때까지 작업자를 재사용합니다. USB 연결이 확인된 NTFS 이동식 드라이브에서는 최대 32개를 동시에 복사합니다. 그 밖의 이동식 드라이브와 탐색 지연이 없다고 보고한 고정 드라이브에서는 최대 8개, 일반 HDD에서는 한 번에 하나씩 복사합니다. 다른 폴더나 큰 파일로 넘어가기 전에 진행 중인 파일을 마칩니다.
- 소형 파일은 원본을 미리 열어 변경을 막고, 파일 내용은 작업자가 `CopyFile2`로 복사할 때 읽습니다. 대기열에는 열어 둔 원본 핸들과 경로를 병렬 처리 시 최대 32개, 순차 처리 시 최대 4개 보관합니다.
- 콘솔에서 Ctrl+C로 취소할 수 있습니다. 오류나 취소 이전에 완료한 파일과 만든 폴더는 남습니다. 하위 항목은 탐색 중 검사하므로 일부가 이미 복사됐을 수 있습니다.
- 이동, 중복 선택 창, GUI와 탐색기 메뉴 등록은 아직 지원하지 않습니다.

## 프로젝트 전용 Rust 환경

처음 복제한 뒤 프로젝트 루트의 PowerShell에서 한 번 실행합니다. Windows의 `curl.exe`와 `certutil.exe`를 사용해 공식 rustup을 내려받고 SHA-256을 확인합니다.

```powershell
.\rust.cmd setup
```

이후에는 개발 명령 앞에 `.\rust.cmd`를 붙입니다.

```powershell
.\rust.cmd cargo run -- --help
.\rust.cmd cargo test --all-targets
.\rust.cmd cargo fmt --check
.\rust.cmd cargo clippy --all-targets -- -D warnings
.\rust.cmd cargo build --release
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

## Saetta와 Blink Copy 비교

[USB 핸들 닫기와 동시 복사 수 분석](docs/benchmarks/copy-usb.md)과 [드라이브별 측정값 CSV](docs/benchmarks/copy-usb.csv)를 확인할 수 있습니다. 이전 [선행 읽기 해제](docs/benchmarks/copy-no-prefetch.md), [선행 읽기 사용](docs/benchmarks/copy-prefetch.md), [임시 파일 처리 개선](docs/benchmarks/copy-publish.md), [병렬 처리 측정](docs/benchmarks/copy-parallel.md), [순차 처리 기준](docs/benchmarks/copy-10000.md)도 보관합니다.

기본 시험은 **4 KiB 파일 10,000개를 장치별·프로그램별 3회** 복사합니다. 회차마다 `D:\test`(HDD), `E:\test`(SSD), `F:\test`(USB) 순으로 같은 드라이브 안에서 시험합니다. 1·3회차에는 D와 F에서 Saetta가 먼저, E에서 Blink Copy가 먼저입니다. 2회차에는 순서를 뒤집습니다. 세 번 모두 검증을 마치면 복사 시간의 중앙값과 최솟값·최댓값을 표시합니다. 탐색기와 예열 복사는 제외합니다.

```powershell
.\rust.cmd cargo build --release --locked --bins --example compare
.\target\release\examples\compare.exe small
```

대용량 시험은 별도로 `.\target\release\examples\compare.exe large`를 실행합니다. 회차마다 각 드라이브에 2 GiB 파일 한 개를 생성하며 원본과 복사본 한 개, 여유분을 합쳐 4.25 GiB 이상이 필요합니다. 3회 동안 장치별로 원본과 복사본 합계 18 GiB를 씁니다.

- 세 드라이브에 일반 폴더 `test`가 있어야 합니다. 설치된 [Saetta 1.4.9.0](docs/benchmarks/saetta-1.4.9.md)의 실행 별칭을 사용하며 경로를 포함한 이력이 켜져 있고 복사 중 해시 검증이 꺼져 있어야 합니다. 앱 설정은 그대로 두고 Saetta에 작업 이력이 남습니다.
- `test\blink-copy-<모드>-<번호>-r<회차>`에만 시험 데이터를 만듭니다. 복사본은 검증 직후, 공통 원본은 두 복사와 원본 검증이 끝난 뒤 정리합니다. 실패한 드라이브의 미검증 자료는 남기고 다음 드라이브를 진행합니다.
- [측정 기준](docs/rust-win32-file-copy.md#드라이브별-복사-비교)에 따라 원본과 복사본이 모두 검증된 회차·드라이브만 `target\compare-<모드>-<번호>.csv`에 기록합니다. 준비·원본 검증은 회차별로 드라이브당 한 번만 잰 공통값입니다. 복사·대상 검증은 프로그램별로 따로 잽니다. 대용량 시험에서만 원본과 대상의 쓰기 완료 대기 시간도 잽니다. 소형 시험의 flush 열은 0으로 기록합니다.
- 이미 1회차가 끝났다면 `compare.exe small --from-round 2`로 2·3회차만 실행할 수 있습니다. 별도 CSV를 만들며 이전 CSV와 자동으로 합산하지 않습니다.

프로젝트 내부에서 Blink Copy만 점검하려면 릴리스 빌드 후 `.\rust.cmd cargo run --release --example baseline`을 사용합니다. 기본값은 10,000개 1회입니다. 이전 [Blink Copy 기준 측정](docs/copyfile2-baseline.md)과 [탐색기 포함 30,000개 비교](docs/benchmarks/copy-30000.md)는 당시 조건으로 남겨 두었습니다.
