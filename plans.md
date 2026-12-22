# Blink Copy 개발 현황과 Windows 11 인계

**현재 배포 버전은 [0.2.5](https://github.com/Ahsrada/blink-copy/releases/tag/0.2.5)이다.** 개발 현황과 우선순위는 이 파일에서 관리한다.

[사용 방법](README.md) · [문서 안내](docs/README.md) · [빌드와 진단](docs/development.md) · [탐색기 자동 시험](docs/explorer-sandbox.md) · [버전별 검증 기록](docs/release.md)

## Windows 11 에이전트 시작 지시

> GitHub 원본 저장소의 `main`에서 시작한다. [연동 코드](src/drop_handler.rs)와 [실행 경로](src/drop_handler/launch.rs)를 먼저 확인한다. Windows 11에서 아직 확인하지 못한 동작만 좁혀서 검증한다. 시험 도구의 실패와 제품 오류를 구분한다. CLI와 스크립트로 가능한 검증은 직접 수행한다. 실제 사용자 조작이 필요한 항목만 시험 환경, 조작 순서와 기대 결과를 정리해 요청한다. 결과와 남은 문제를 이 문서에 반영한다.

### 1. 새 PC에서 원본 저장소 받기

로컬 NTFS의 쓰기 가능한 일반 폴더에서 PowerShell을 연다. 클라우드 동기화 폴더나 정션은 피한다. 이미 클론했다면 저장소 루트에서 `git remote get-url origin`부터 확인한다.

```powershell
git clone --branch main https://github.com/Ahsrada/blink-copy.git
Set-Location .\blink-copy
git remote get-url origin
git status --short --branch
git rev-parse HEAD
Get-CimInstance Win32_OperatingSystem | Select-Object Caption, Version, BuildNumber, OSArchitecture
(Get-Item "$env:windir\explorer.exe").VersionInfo.FileVersion
Get-Volume | Select-Object DriveLetter, FileSystem, DriveType, SizeRemaining
Test-Path "$env:SystemRoot\System32\WindowsSandbox.exe"
```

`origin`은 `https://github.com/Ahsrada/blink-copy.git`, 시작 브랜치는 `main`이다. 시험한 커밋과 호스트 정보를 기록한다. 기존 작업 트리에 변경이 있으면 보존한다. 이전 PC의 `.tools`, `target`, 설정과 시험 데이터는 가져오지 않는다.

### 2. 프로젝트 도구 설치와 첫 검증

저장소 루트에서 다음 명령을 한 줄씩 실행한다. 설치나 빌드에 실패하면 해당 단계의 출력과 종료 코드를 먼저 확인한다. 처음 두 단계에는 네트워크가 필요하다.

```powershell
.\rust.cmd setup
.\rust.cmd cargo fetch --locked
.\rust.cmd rustc -Vv
.\rust.cmd rustc --print sysroot
```

`sysroot`는 이 저장소의 `.tools\rustup` 아래, 호스트는 `x86_64-pc-windows-gnu`여야 한다. 첫 검증은 Windows 버전에 따라 달라질 수 있는 붙여넣기·드래그와 연동 해제에 집중한다. Windows Sandbox를 사용할 수 있고 다른 Sandbox가 열려 있지 않으면 다음 명령으로 빌드와 해당 시험을 한 번에 진행한다.

```powershell
.\scripts\test-explorer.ps1 -Suite Routes -RequireAll -TimeoutSeconds 480
```

실행 결과는 `target\explorer-tests\<실행 폴더>\result`에 남는다. `status.txt`의 `PASS`, `history.log`의 `END PASS`, 실행기의 정상 종료를 함께 확인한다. `Routes`의 결과는 해당 범위에만 적용한다.

Sandbox가 없으면 `.\scripts\test-explorer.ps1 -Suite Routes -PrepareOnly`로 빌드와 설정까지만 확인하고 탐색기 실기 시험은 미실행으로 기록한다. 호스트에서 게스트 스크립트를 직접 실행하거나 기본 복사 설정을 변경하지 않는다.

## 구현 및 검증 현황

| 버전 | 구현한 기능 | 확인 근거 |
| --- | --- | --- |
| 0.1.0 | Rust와 Win32 기반 GUI·CLI, 복사·이동, 임시 파일 반영, 선택 검증, 대기열·재시도·이력, 탐색기 붙여넣기와 왼쪽 드래그 | [초기 평가판](docs/archive/release-0.1.0.md) · [복사·이동 규칙](docs/transfer.md) |
| 0.1.1 | 새 작업·설정 창과 분리된 진행 창에 높이 80px 그래프와 전체 진행 막대를 같은 진행률로 표시 | [기본 화면](docs/images/progress.png) · [검증 기록](docs/release.md#011-진행-창-크기-조정) |
| 0.1.2 | 탐색기에서 같은 볼륨 이동을 Windows에 위임하고 모든 원본이 대상과 다른 볼륨일 때만 이동 인수 | [연동 조건](docs/explorer-integration.md#기본-복사와-이동-전환) |
| 0.1.3 | Windows Sandbox 자동 시험, 다중 선택 개선, 이름 충돌 대기 중 다른 파일 처리, 덮어쓰기 승인 재검사 | [탐색기 시험](docs/explorer-sandbox.md#013-검증-결과) · [데이터 보호](docs/safety.md) |
| 0.1.4 | OneDrive 원본 복사, 이미 내려받은 파일 재사용, 다운로드와 복사 진행률 분리, 본문·추가 스트림 필수 검증 | [시험 공급자 결과](docs/explorer-sandbox.md#014-onedrive-시험) · [실행 로그](docs/benchmarks/explorer-sandbox-014.txt) |
| 0.1.5 | exFAT 검증 복사와 이동, 읽기 전용 항목의 볼륨 간 이동, 폴더 안의 링크 건너뛰기, 이동 시간 단축, 설치 경로 전환 수정 | [검증 기록](docs/release.md#015-exfat-지원과-볼륨-간-이동-개선) · [Windows 11 시험](docs/benchmarks/windows-11-014.md) |
| 0.1.6 | 복사 기반 덮어쓰기에서 쓰기·검증 완료까지 백업 보존, 소형 파일 검증 복사와 볼륨 간 이동의 복사 단계 병렬화 | [검증 기록](docs/release.md#016-덮어쓰기-보호와-소형-파일-전송-개선) · [작업자 수와 버전별 측정](docs/benchmarks/verified-016.md) |
| 0.1.7 | [설정에서 수동 업데이트](docs/update.md), 이동·삭제된 설치의 탐색기 연동 정보 자동 정리, 그래프 속도선 1px | [동작과 보호 조건](docs/explorer-integration.md#017-연동-정보-자동-복구) · [Sandbox 시험](docs/explorer-sandbox.md#017-연동-정보-복구) |
| 0.1.8 | 최소화 중에도 작업 표시줄에 진행률 표시, 진행 창 위치 저장과 복원 | [사용 설명서](docs/guide.md) · [배포 기록](docs/release.md) |
| 0.2.0 | MIT 라이선스 적용, ZIP 루트에 `LICENSE`와 제3자 고지 `third-party.html`을 넣고 `licenses` 폴더 제거 | [MIT 원문](LICENSE) · [제3자 고지](docs/third-party.md) · [패키지 구성](scripts/package.ps1) |
| 0.2.1 | 사용 중인 DLL도 로그아웃 없이 업데이트, 검증까지 포함한 남은 시간, 파일별 검증 진행률과 보조 막대, 부드러운 그래프와 얇은 진행 막대 | [배포 기록](docs/release.md#021-업데이트와-진행-창-개선) · [Windows 11 시험](docs/benchmarks/windows-11-020.md#021-배포본) |
| 0.2.2 | SSD에서 모든 크기의 파일 병렬 복사, 새 폴더를 한 번에 반영, 백신 검사 대기 제거, 이동 원본 삭제 전 디스크에서 재검증 | [배포 기록](docs/release.md#022-복사와-이동-속도-개선) · [측정](docs/research.md) |
| 0.2.3 | 새 폴더 복사가 일부 실패하거나 취소돼도 완료한 파일 보존, 실패한 파일 한 번에 재시도, 완료 색상 전환 | [배포 기록](docs/release.md#023-실패와-취소-처리-개선) |
| 0.2.4 | 막대가 다 찬 뒤 완료 색으로 전환, 완료 화면 표시 시간 조정 | [배포 기록](docs/release.md#024-완료-표시-시간-조정) |
| 0.2.5 | 잠긴 파일만 남기고 합치기·검증 복사·여러 파일 복사와 볼륨 간 이동을 계속, SSD에서 합치기에 추가되는 파일 병렬 복사 | [배포 기록](docs/release.md#025-잠긴-파일이-있어도-나머지-처리) |

소형 파일은 [대상 장치 판정](src/storage.rs)에 따라 [작업자](src/copy.rs)를 재사용한다. 기존 시험기에서 HDD 1개, SSD 8개, USB 이동식 NTFS 32개였다. 대기열 크기를 제한하고 선행 읽기는 끈 상태다.

**기존 검증 범위**는 Windows 10 22H2 빌드 19045.6456과 로컬 NTFS다. 0.1.4에서 디버그·릴리스 각각 187건 통과, 환경별 9건 기본 제외, D·E 볼륨 간 시험 3건 별도 통과, Sandbox 전체 `PASS`를 기록했다. 수치는 당시 비교 기준이다. Windows 11에서는 [자동 시험과 GUI 진단](docs/benchmarks/windows-11-014.md), 탐색기의 같은 볼륨 복사와 연동 해제까지 확인했다. [exFAT](docs/benchmarks/windows-11-014.md#exfat-지원)·[NTFS USB](docs/benchmarks/windows-11-014.md#ntfs-볼륨-간-이동)와의 이동도 확인했다. 이어서 [코드 점검에서 찾은 문제](docs/benchmarks/windows-11-014.md#코드-점검-뒤-수정)를 고쳤다. 이 변경은 [0.1.5](docs/release.md#015-exfat-지원과-볼륨-간-이동-개선)에 들어 있다. FAT32는 [0.2.0에서 가상 디스크로](docs/benchmarks/windows-11-020.md) 확인했다. 실제 OneDrive 계정은 아직 검증하지 않았다.

## 0.2.1 이후 성능과 무결성

[선행연구에서 고른 후보](docs/research.md)를 실제 제품으로 측정해 효과가 분명한 것만 남겼다. 적용한 항목은 0.2.2에 들어 있다.

- [x] **1. 디스크에서 다시 읽는 검증**　적용했다. 볼륨 간 이동에서 원본을 지우기 직전에 대상을 Windows 캐시 없이 읽는다. `copy --verify`와 반영 전 검증은 기존처럼 캐시를 거친다.
- [x] **2. 모든 크기의 파일 병렬 복사**　적용했다. 원본과 대상이 모두 SSD이면 크기와 관계없이 최대 8개씩 복사한다. 작업자 2~32개의 차이가 측정 오차 안이어서 자동 조정은 넣지 않았다.
- [x] **3. 동시에 실행한 작업 조율**　넣지 않는다. SSD에서는 두 작업을 함께 실행한 쪽이 차례로 실행한 쪽보다 36% 빨랐다. HDD는 측정하지 못했다. HDD에서 실제로 느려진다는 보고가 있을 때만 다시 검토한다.
- [x] **4. 강제 종료 시험**　덮어쓰기와 볼륨 간 이동을 250회 강제 종료했고 잃은 파일이 없었다. 코드 변경은 없다.
- [x] **볼륨 간 이동 속도**　적용했다. SSD 사이에서는 64 MiB 미만 파일의 검증과 원본 삭제도 최대 8개씩 처리한다. 파일 1,486개(352 MB)가 9.8초에서 2.8초로 줄었다. 하드링크로 연결된 원본이 있으면 차례로 삭제한다.
- [x] **백신 검사 대기**　적용했다. 일반 복사에서 원본을 읽기용으로 먼저 열지 않는다. 방금 만든 같은 파일의 복사가 8.6초에서 0.95초로 줄었다. [원인과 측정](docs/research.md#백신-검사-대기)을 기록했다.

## 남은 작업

### 1순위 · Windows 11 호환성

[NTFS 볼륨 간 이동](docs/benchmarks/windows-11-014.md#ntfs-볼륨-간-이동)은 USB로 확인했다. [설치 경로 전환 문제](docs/benchmarks/windows-11-014.md#설치-경로-전환-수정)는 수정했다. 키보드, 충돌, 취소와 탐색기 처리 주체는 [호스트 시험 스크립트](scripts/test-host.ps1)로 확인했다. 첫 검증을 진행한 PC는 Windows 11 Home이라 Sandbox가 없고 모니터가 하나다. `Routes`와 `Transfers`는 Sandbox를 지원하는 Windows 11 Pro 등에서 실행해야 한다.

- [ ] **탐색기 동작**　위 `Routes` 결과를 아래 표와 비교한다. 파일 결과와 처리 주체를 함께 판정한다. 실패하면 [Windows 11 진단 순서](docs/explorer-sandbox.md#windows-11에서-실패를-분류하는-순서)를 참고한다.
- [ ] **볼륨과 데이터 보호**　볼륨 간 이동 코드를 바꾸면 [볼륨 간 시험 스크립트](scripts/test-volumes.ps1)를 실행한다. 0.1.5는 exFAT와 NTFS USB에서 통과했다. 0.2.0은 Windows 11에서 [가상 디스크의 exFAT·NTFS 이동과 같은 볼륨·다른 볼륨의 충돌·취소](docs/benchmarks/windows-11-020.md)를 통과했다. 대상과 다른 볼륨으로 이동하는 경우는 `-Suite Transfers`로 확인한다. 실제 디스크에서만 재현되는 문제는 [볼륨과 경로 조건](docs/explorer-sandbox.md#두-볼륨을-사용하는-별도-시험)을 확인하고 필요한 항목만 실행한다. 충돌 대기·취소·검증 오류에서 기존 대상과 삭제 전 원본, 추가 스트림이 보존되는지 확인한다.
- [ ] **일반 사용자와 화면**　[GUI 진단](docs/development.md#배포본과-창-진단) 후 사용자에게 일반 권한의 탐색기에서 붙여넣기·왼쪽 드래그·연동 해제, 배율이 다른 모니터 사이의 창 이동, 키보드만으로 설정·충돌·일시정지·취소를 확인할 절차를 전달한다. 실제 결과를 받아 판정한다. 사용자 시험에서는 전용 사본을 사용하고 시작 전 설정으로 복원한다. Sandbox의 등록 방식과 실제 사용자 결과를 구분한다.

| 탐색기에서 확인할 조건 | 기대 결과 |
| --- | --- |
| 일반 로컬 복사, Ctrl+C → Ctrl+V 또는 Ctrl+왼쪽 드래그 | Blink Copy가 한 번 처리한다. 짧은 작업은 진행 창이 보이지 않을 수 있다. |
| 같은 볼륨의 잘라내기·붙여넣기 또는 기본 왼쪽 드래그 | Windows가 이동한다. 다른 볼륨으로 기본 드래그하면 Blink Copy가 복사한다. |
| 모든 원본이 대상과 다른 볼륨에 있을 때 Ctrl+X → Ctrl+V 또는 Shift+왼쪽 드래그 | Blink Copy가 검증하고 반영한 뒤 원본을 삭제한다. 같은 볼륨 원본이 섞이면 Windows가 전체 이동을 처리한다. |
| 충돌 3건과 일반 파일 2건 | 답을 기다리는 동안 일반 파일 2건은 완료된다. 덮어쓰기·건너뛰기·둘 다 유지·취소 결과를 각각 확인한다. |
| 연동 해제 후 붙여넣기, 새 폴더에서 다시 등록 | 해제 후 Blink 실행 0회, 재등록 후 새 경로의 EXE만 실행된다. [이전 DLL이 메모리에 남는 경우](docs/explorer-integration.md#연동-해제와-dll-수명)도 구분한다. |

### 2순위 · 실제 사용 환경과 후속 개선

- [ ] **OneDrive**　허용된 개인용·회사 시험 계정에서 로컬 파일, 온라인 전용 파일, 혼합 폴더를 붙여넣기와 Ctrl+드래그로 복사한다. 건너뛰기 시 다운로드 요청 유무, 오프라인·재연결·취소 시 원본과 기존 대상 보존, 재복사와 진행률을 확인한다. OneDrive가 포함된 이동과 OneDrive 대상으로의 전송은 탐색기에 맡긴다.
- [x] **첫 공개 업데이트**　Windows 10 Sandbox에서 [공개판 0.1.7 → 0.1.8 업데이트](docs/update.md#017에서-018로-공개-업데이트)를 확인했다. 탐색기 연동을 끈 상태와 켠 상태, DLL 잠금 해제 후 재시도 모두 같은 폴더에서 새 버전으로 재시작했다.
- [ ] **업데이트와 제거**　버전이 다른 두 설치 경로에서 연동 전환, 구 DLL 잠금과 재로그인 후 제거를 확인한다. 0.1.7에서는 Windows 10 Sandbox에서 설치 폴더 이동·삭제 후 기본 복사와 연동 복구를 확인했다. 0.2.0은 Windows 11에서 [같은 절차와 DLL 잠금 시 중단·재시도](docs/benchmarks/windows-11-020.md#업데이트와-설치-폴더)를 확인했다. 이후 코드에서는 [사용 중인 DLL도 로그아웃 없이 교체](docs/update.md#중단과-복구)한다. 재로그인 후 제거가 남았다.
- [ ] **보조 조작**　오른쪽 드래그와 별도 우클릭 메뉴의 표시·실행·해제를 따로 기록한다. 기본 붙여넣기와 왼쪽 드래그에는 별도 메뉴 등록이 필요 없다.

### 보류한 범위

- Blink 작업을 탐색기 Ctrl+Z 이력에 넣는 기능은 [기존 검토](docs/benchmarks/ifileoperation-copy.md)에 따라 보류한다. 호스트에서 Ctrl+Z를 누르면 무관한 Windows 작업이 취소될 수 있다.
- 소형 파일 최적화는 재현 가능한 회귀가 있을 때 재개한다. [기존 비교 126건](docs/benchmarks/matrix/README.md)을 반복할 필요는 없다. 비교가 필요하면 [측정 조건](docs/benchmarking.md)에 따라 HDD·SSD에서만 Saetta와 각 3회 비교한다. USB는 명시적 요청이나 관련 문제 재현 시에만 사용하고 단일 파일은 750 MiB로 제한한다.
- 실제 SMB 단절·장치 분리·전원 손실, 비정상 종료 후 자동 이어받기와 코드 서명은 현재 보장 범위 밖이다. 평가판을 정식 배포하기 전에 검증 범위와 배포 조건을 별도로 결정한다.

## 변경 시 지킬 기준

- 순수 Rust와 Win32 API, 프로젝트 전용 `rust.cmd`를 사용한다. 별도 UI 프레임워크, 상주 에이전트, 키보드 훅을 추가하지 않는다. 셸에서 명령이나 대상이 불분명하면 Windows에 맡긴다.
- 일반 로컬 복사의 내용 검증은 선택 사항이다. OneDrive 원본과 볼륨 간 이동은 검증을 생략하지 않는다. 교체 승인과 삭제 직전에 파일 식별자를 재확인한다. 취소해도 이미 완료한 항목은 유지하며 소유권이 불분명한 임시 파일과 백업은 보존한다.
- 단순하거나 결과가 명확한 변경에는 테스트를 생략한다. [전체 시험 명령](docs/development.md#빌드와-자동-시험)은 참고용이다. 대량 선택에 문제가 있을 때만 `-Suite Large`로 파일 1만 개의 대조 결과와 실제 Blink 실행 횟수를 확인한다.
- 새 버전 번호와 배포 시점은 미정이다. 배포본을 만들 때는 [패키지](scripts/package.ps1)의 EXE·DLL 해시를 해당 게스트 실행 기록과 대조한다. 푸시·태그·릴리스는 사용자가 요청한 범위에서 진행한다.

## 검증 결과 남기기

Windows 11 첫 실행 후 `docs/benchmarks/`에 개인 경로를 가린 결과를 추가하고 [시험 기록 목록](docs/benchmarks/README.md)과 이 문서의 해당 항목에서 연결한다. 검증한 항목만 체크한다.

| 기록할 내용 | 필요한 정보 |
| --- | --- |
| 환경 | 시험 날짜, Git 커밋, 호스트와 게스트 OS·탐색기 버전, Rust 버전, 볼륨 종류·파일 시스템, 화면 배율 |
| 재현 | 실행 명령, EXE·DLL 해시, 조작 순서, 기대 결과와 실제 처리 주체, 파일·스트림 대조 결과 |
| 판정 | 통과·실패·생략 건수와 이유, 로그 위치, 수정 커밋과 재시험 결과, 다음에 확인할 한 가지 |
