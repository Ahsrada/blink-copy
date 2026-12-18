# Windows x64 평가판 검증 기록

2026-12-18~19에 Windows 10 22H2 빌드 19045.6456과 NTFS에서 확인했다. 창 진단은 동명 항목과 스트림 보호를 보강한 `8682e37`의 0.1.0 평가용 ZIP 안의 실행 파일로 측정했다. 새 빌드에서는 실행 파일과 ZIP의 체크섬이 달라질 수 있다.

## 배포본 식별

| 항목 | 결과 |
|---|---|
| 실행 파일 | `blink-copy.exe` · 1,920,331바이트 |
| EXE SHA-256 | `CC701B56339FE609042EB14766D57BF32FD19918C6B45F3EA54E15626A71C476` |
| 압축 파일 | `blink-copy-0.1.0-windows-x64.zip` · 888,873바이트 |
| ZIP SHA-256 | `5208A987370B63C2099E25E0D2F928700C0D83AFD9788153F1655BF111D36DDF` |
| 형식 | x86_64-pc-windows-gnu · Windows 하위 시스템 · 서명 없음 |

[패키지 스크립트](../scripts/package.ps1)는 고정된 로컬 툴체인으로 `desktop` 기능을 켠 릴리스 빌드를 만든다. 프로젝트 아래 `target\dist\날짜-시각`에 압축 전 폴더, 동일 내용의 ZIP과 `SHA256SUMS.txt`를 새로 생성한다. 압축된 모든 파일의 SHA-256과 목록을 압축 전 폴더에 대조한다. 실행 파일, [사용 설명서](guide.md), [제3자 고지](third-party.md)와 원문을 포함한다. 사용자 설정과 탐색기 메뉴는 패키지 제작 중 변경하지 않는다.

```powershell
.\scripts\package.ps1
```

## 자동화 시험

| 구분 | 결과 |
|---|---|
| 디버그, 기본 기능, 모든 대상 | 134 통과, 0 실패, 환경별 3개 제외 |
| 릴리스, desktop, 모든 대상 | 134 통과, 0 실패, 환경별 3개 제외 |
| 드라이브 자동 판정 | 별도 통과. D 순차, E 병렬, F USB 이동식 병렬로 판정했다. 세 드라이브가 모두 로컬 NTFS였다. |
| D↔E 파일·폴더 이동 | 별도 통과. 디버그와 릴리스에서 양방향 이동, 스트림과 빈 항목, 교체 거부 시 원본 보존을 확인했다. |
| 실제 심볼릭 링크 생성 | Windows 오류 1314로 생성 권한이 없어 미검증이다. 정션은 통과했다. |
| 코드 검사 | rustfmt 검사와 모든 대상·기능의 Clippy 경고 오류 처리가 통과했다. |

자동화 시험은 [데이터 보호](safety.md), [복사·이동](transfer.md), [네이티브 GUI](../examples/gui_probe.rs), [탐색기 연동](explorer-integration.md)에 나누어 기록했다. 라이브 클립보드를 바꾸지 않고 합성한 파일 목록과 요청 형식을 검사했다. Windows 메모리에 만든 HDROP으로 여러 유니코드 경로를 읽고 해제하는 시험도 통과했다.

```powershell
.\rust.cmd cargo fmt --check
.\rust.cmd cargo clippy --frozen --all-targets --all-features -- -D warnings
.\rust.cmd cargo test --frozen --all-targets
.\rust.cmd cargo test --frozen --release --features desktop --target-dir target\candidate --all-targets
.\rust.cmd cargo test --frozen --bin blink-copy storage::tests::show_storage_policy -- --ignored --nocapture
.\rust.cmd cargo test --frozen --release --target-dir target\quality --features desktop --test transfer_cli -- --ignored
```

## 실제 창과 작업 제어

[GUI 진단 원자료](benchmarks/gui-0.1.0.jsonl)는 `all`, `extra`, `capture`, `duplicate`, `queue` 순서의 13개 자식 프로세스 기록이다. 각 프로세스가 만든 창만 조작했고 사용자 프로필과 분리된 시험 경로에 설정을 저장했다. 진단 중 지정한 작업이 있는 9건에서 생성 요청 직전부터 최초 대기열 등록 직후까지의 시간을 같은 고해상도 카운터로 측정했다. 파일 탐색 완료, 첫 파일 생성이나 화면 표시까지의 시간과 구분한다.

| 설계 목표 | 측정 결과 | 판정 |
|---|---|---|
| EXE 5 MB 이하 | 1.92 MB | 충족 |
| 요청 접수 100ms 이내 | 8.65~31.96ms | 9건 충족 |
| 일반 작업 전용 작업 집합 50 MB 이하 | 13개 프로세스 관측 최대 2.26 MiB | 표본 기준 충족 |
| 종료 뒤 유휴 프로세스 0개 | 13개 자식 프로세스 모두 정상 종료. 강제 종료 없음 | 충족 |
| 500ms 미만 성공 작업의 조용한 종료 | 4 KiB 1개 작업, 프로세스 수명 24.55ms. 표시 창 미관측 | 표본 기준 충족 |

- 1만 파일 작업은 31.35ms에 접수하고 약 563ms에 진행 창을 표시했다. 1만 개 결과가 모두 일치했다. 444회 창 응답 측정에서 95백분위 0.049ms, 최대 16.42ms였다.
- 취소 시험은 595개에서 일시정지 후 재개해 623개까지 진행한 것을 확인했다. 취소 확인 뒤 29.99ms에 취소 상태를 관측했고, 그 사이에 완료된 항목까지 총 671개를 검증했다. 진행 중인 파일을 정상 완료 결과로 표시하지 않았다.
- 13개 프로세스에서 응답 확인 메시지 `WM_NULL` 총 1,220회에 250ms 시간 초과가 없었다. 메시지 왕복 지연은 UI 전체 렌더링 지연과 다르다. 짧은 활동과 순간적인 메모리 최고치는 표본 사이에 놓칠 수 있다.
- 밝은 테마와 검증을 저장한 뒤 같은 시험 프로필에서 재실행해 복원을 확인했다. 다중 파일 검증 복사와 상세 보기, 중복 건너뛰기·둘 다 유지, 잠긴 원본의 오류 화면과 잠금 해제 후 재시도까지 확인했다. 기본 창과 중복 확인 창은 어두운 테마에서도 확인했다.
- 다른 경로의 동명 파일 두 개를 빈 대상에 복사했다. 첫 항목의 해시를 확인하고 실제 덮어쓰기 버튼이 비활성인지 검사한 뒤 둘 다 유지를 선택했다. 원본 두 개와 번호가 붙은 사본을 포함한 대상 두 개의 이름·크기·BLAKE3를 대조했다.
- 한 창에서 첫 작업을 896개 처리 시점에 일시정지하고 두 번째 작업을 등록했다. 대기 표시를 확인하고 두 번째 작업만 취소했다. 첫 작업 재개 후 1만 개의 결과가 모두 일치했고 취소한 작업은 대상 파일을 만들지 않았다.
- 96~384 DPI의 배치 계산은 자동 시험으로 확인했다. 실제 혼합 배율 모니터, Windows 11의 화면과 메뉴, 물리 키보드·마우스의 모든 조합은 미검증이다. 실사용 계정에 셸 명령을 등록하거나 실제 장치를 분리하지 않았다.

```powershell
.\rust.cmd cargo build --frozen --release --target-dir target\candidate --example gui_probe
.\target\candidate\release\examples\gui_probe.exe <배포본의-실행-파일-경로> all
.\target\candidate\release\examples\gui_probe.exe <배포본의-실행-파일-경로> extra
.\target\candidate\release\examples\gui_probe.exe <배포본의-실행-파일-경로> capture
.\target\candidate\release\examples\gui_probe.exe <배포본의-실행-파일-경로> duplicate
.\target\candidate\release\examples\gui_probe.exe <배포본의-실행-파일-경로> queue
```

진단 도구는 시험 폴더에 실제 창 캡처를 남긴다. 실패한 실행의 자료는 보존한다. 일반 설정 저장이나 메뉴 등록을 자동화하지 않는다.

## 반복 복사 시 메모리와 핸들

[복사 엔진 진단](../examples/resources.rs)은 배포본과 같은 복사 코드로 빌드한 별도 릴리스 프로세스에서 실행했다. 한 번 예열하고 동일 프로세스에서 4 KiB 파일을 반복 복사했다. 각 대상과 마지막 원본의 BLAKE3를 검증했다. 전용 바이트는 프로세스가 전용으로 할당받은 양이며 전용 작업 집합은 이 중 실제 메모리에 있는 양이다.

| 원자료 | 측정 횟수 | 매회 정리 후 핸들 | 예열 직후 → 마지막 정리 후 전용 바이트 | 복사 중 전용 작업 집합 관측 최대 |
|---|---:|---:|---:|---:|
| [4,096개](benchmarks/release-resource-4096.csv) | 6 | 74 | 2,020 → 2,184 KiB | 1.86 MiB |
| [512개](benchmarks/release-resource-512.csv) | 32 | 68 | 1,080 → 1,508 KiB | 1.21 MiB |

정리 후 핸들은 각 시험에서 일정했다. 512개 시험의 마지막 여섯 회에서 전용 바이트도 일정했다. 4,096개 시험의 마지막 세 회에서 전용 바이트는 2,180, 2,180, 2,184 KiB였다. 측정 기간에 핸들이 누적되거나 메모리가 같은 폭으로 계속 늘어나는 현상은 관측하지 못했다. 더 긴 작업의 누수 가능성과 이름·경로를 보관하는 대량 이동의 메모리 상한까지 검증한 결과는 아니다.

```powershell
.\rust.cmd cargo build --release --frozen --target-dir target\candidate --example resources
.\target\candidate\release\examples\resources.exe 4096 6
.\target\candidate\release\examples\resources.exe 512 32
```

## 복사 성능

[Saetta와의 최초 비교](benchmarks/matrix/README.md)는 기준 커밋의 실행 파일로 진행했다. 이후 이 ZIP 안의 EXE와 SHA-256이 일치하는 실행 파일로 [소형 파일 회귀 시험](benchmarks/regression.md)을 진행했다. 1만 개를 복사하는 시간 중앙값이 기준본보다 HDD에서 90ms(+2.44%), SSD에서 111ms(+7.00%) 늘었다. 12건 모두 무결성 검사를 통과했다. USB에 대한 추가 회귀 시험은 보류했다.
