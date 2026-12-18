# Windows x64 평가판 검증 기록

2026-12-18에 Windows 10 22H2 빌드 19045.6456과 NTFS에서 확인했다. 이 문서의 수치는 0.1.0 평가용 ZIP 안의 실행 파일에 대한 관측값이다. 새 빌드에서는 실행 파일과 ZIP의 체크섬이 달라질 수 있다.

## 배포본 식별

| 항목 | 결과 |
|---|---|
| 실행 파일 | `blink-copy.exe` · 1,908,331바이트 |
| EXE SHA-256 | `14AA11D1BE19DB0154B13AC8F134EACA342EEFAB1EAF40A2101345FABFD7206D` |
| 압축 파일 | `blink-copy-0.1.0-windows-x64.zip` · 883,940바이트 |
| ZIP SHA-256 | `D55840F77B7AE9E010AE8D9663E74C65D42ABE564F90C7B8A9497743CC7EA487` |
| 형식 | x86_64-pc-windows-gnu · Windows 하위 시스템 · 서명 없음 |

[패키지 스크립트](../scripts/package.ps1)는 고정된 로컬 툴체인으로 `desktop` 기능을 켠 릴리스 빌드를 만든다. 프로젝트 아래 `target\dist\날짜-시각`에 압축 전 폴더, 동일 내용의 ZIP과 `SHA256SUMS.txt`를 새로 생성한다. 압축된 모든 파일의 SHA-256과 목록을 압축 전 폴더에 대조한다. 실행 파일, [사용 설명서](guide.md), [제3자 고지](third-party.md)와 원문을 포함한다. 사용자 설정과 탐색기 메뉴는 패키지 제작 중 변경하지 않는다.

```powershell
.\scripts\package.ps1
```

## 자동화 시험

| 구분 | 결과 |
|---|---|
| 디버그, 기본 기능, 모든 대상 | 127 통과, 0 실패, 환경별 3개 제외 |
| 릴리스, desktop, 모든 대상 | 127 통과, 0 실패, 환경별 3개 제외 |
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

[GUI 진단 원자료](benchmarks/gui-0.1.0.jsonl)는 `all`, `extra`, `capture` 순서의 11개 자식 프로세스 기록이다. 각 프로세스가 만든 창만 조작했고 사용자 프로필과 분리된 시험 경로에 설정을 저장했다. 진단 중 지정한 작업이 있는 8건에서 생성 요청 직전부터 최초 대기열 등록 직후까지의 시간을 같은 고해상도 카운터로 측정했다. 파일 탐색 완료, 첫 파일 생성이나 화면 표시까지의 시간과 구분한다.

| 설계 목표 | 측정 결과 | 판정 |
|---|---|---|
| EXE 5 MB 이하 | 1.91 MB | 충족 |
| 요청 접수 100ms 이내 | 8.81~70.23ms | 8건 충족 |
| 일반 작업 전용 작업 집합 50 MB 이하 | 11개 프로세스 관측 최대 2.21 MiB | 표본 기준 충족 |
| 종료 뒤 유휴 프로세스 0개 | 11개 자식 프로세스 모두 정상 종료. 강제 종료 없음 | 충족 |
| 500ms 미만 성공 작업의 조용한 종료 | 4 KiB 1개 작업, 프로세스 수명 27.87ms. 표시 창 미관측 | 표본 기준 충족 |

- 1만 파일 작업은 21.22ms에 접수하고 약 556ms에 진행 창을 표시했다. 1만 개 결과가 모두 일치했다. 430회 창 응답 측정에서 95백분위 0.053ms, 최대 20.26ms였다.
- 취소 시험은 645개에서 일시정지 후 재개해 673개까지 진행한 것을 확인했다. 취소 확인 뒤 43.04ms에 취소 상태를 관측했고, 그 사이에 완료된 항목까지 총 720개를 검증했다. 진행 중인 파일을 정상 완료 결과로 표시하지 않았다.
- 11개 프로세스에서 응답 확인 메시지 `WM_NULL` 총 756회에 250ms 시간 초과가 없었다. 메시지 왕복 지연은 UI 전체 렌더링 지연과 다르다. 짧은 활동과 순간적인 메모리 최고치는 표본 사이에 놓칠 수 있다.
- 밝은 테마와 검증을 저장한 뒤 같은 시험 프로필에서 재실행해 복원을 확인했다. 다중 파일 검증 복사와 상세 보기, 중복 건너뛰기·둘 다 유지, 잠긴 원본의 오류 화면과 잠금 해제 후 재시도까지 확인했다. 기본 창과 중복 확인 창은 어두운 테마에서도 확인했다.
- 96~384 DPI의 배치 계산은 자동 시험으로 확인했다. 실제 혼합 배율 모니터, Windows 11의 화면과 메뉴, 물리 키보드·마우스의 모든 조합은 미검증이다. 실사용 계정에 셸 명령을 등록하거나 실제 장치를 분리하지 않았다.

```powershell
.\rust.cmd cargo build --frozen --release --target-dir target\candidate --example gui_probe
.\target\candidate\release\examples\gui_probe.exe <배포본의-실행-파일-경로> all
.\target\candidate\release\examples\gui_probe.exe <배포본의-실행-파일-경로> extra
.\target\candidate\release\examples\gui_probe.exe <배포본의-실행-파일-경로> capture
```

진단 도구는 시험 폴더에 실제 창 캡처를 남긴다. 실패한 실행의 자료는 보존한다. 일반 설정 저장이나 메뉴 등록을 자동화하지 않는다.
