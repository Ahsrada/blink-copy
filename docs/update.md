# Blink Copy 수동 업데이트

0.1.7부터 [설정에서 버전을 확인하고 업데이트](guide.md#설정에서-업데이트하기)한다. 0.1.6 이하에는 이 기능이 없어 처음 한 번은 공식 릴리스의 ZIP을 직접 설치해야 한다.

## 조회와 설치

- **버전 확인**을 누르면 [WinHTTP 클라이언트](../src/update/network.rs)가 GitHub의 [최신 정식 릴리스](https://docs.github.com/en/rest/releases/releases#get-the-latest-release)를 조회한다. 숫자 세 개로 구성된 태그를 비교한다. 시작, 설정 진입, 복사·이동, 복구 시에는 조회하지 않는다.
- **업데이트**를 누르면 사용자가 확인한 버전이 여전히 최신인지 다시 확인한다. 다른 버전으로 바뀌면 재확인을 요청한다. 다운로드와 준비는 별도 스레드에서 수행한다. 준비 중 취소하거나 설정을 떠나면 교체하지 않는다. 상주 서비스나 예약 작업은 없다.
- GitHub의 릴리스 정보에서 해당 버전의 Windows x64 ZIP을 찾는다. 정확한 이름으로 업로드가 끝난 파일이 하나여야 하며 크기와 SHA-256이 있어야 한다. 고정된 GitHub 다운로드 주소에서 HTTPS로 받아 크기와 SHA-256이 일치할 때만 압축을 푼다. ZIP과 압축 해제 결과는 각각 최대 32 MiB다. [허용 목록](../src/update/archive.rs)에 있는 EXE, DLL, 설명서, 고지와 라이선스만 설치한다. 중복, 링크, 경로 이탈, 누락과 예상하지 않은 파일은 거부한다.
- [교체 작업](../src/update/install.rs)은 설치 폴더 아래 `.blink-update`를 사용한다. 현재 앱의 임시 사본이 앱 종료를 기다린다. 다른 창이나 CLI 작업이 남았거나 바꿀 파일이 잠겨 있으면 진행하지 않는다. 내용이 같은 DLL은 탐색기에 로드돼 있어도 교체하지 않는다.
- 이 설치의 기본 복사 연동이 켜져 있을 때만 잠시 해제한다. 기존 파일은 [ReplaceFileW](https://learn.microsoft.com/en-us/windows/win32/api/winbase/nf-winbase-replacefilew)로 원본을 백업하며 교체한다. 없던 파일은 덮어쓰기 없이 추가한다. EXE를 마지막에 교체한다. 설치한 파일 전체와 새 버전의 설정 읽기, 창 초기화를 확인한 뒤 연동을 복원하고 앱을 다시 실행한다. 정상 완료 시 설치 경로와 바로가기를 유지하고 임시 파일을 지운다.

## 중단과 복구

[복구 기록](../src/update/state.rs)에는 설치 위치와 임시 폴더 식별자, 두 버전, 연동 상태, 파일별 이전·새 SHA-256을 넣고 현재 사용자의 [Windows DPAPI](https://learn.microsoft.com/en-us/windows/win32/api/dpapi/nf-dpapi-cryptprotectdata)로 보호한다. 기록 파일명은 `ready`, `applying`, `installed`, `restored` 중 하나다. 파일별 상태는 실제 파일과 백업의 해시로 다시 판정한다.

1. DLL이 잠긴 경우 작업을 저장하고 필요하면 로그아웃한 뒤 다시 로그인한다. 탐색기를 강제 종료하지 않는다.
2. 교체 도중 중단되면 같은 Windows 계정과 경로에서 앱을 다시 실행한다. 복사나 이전 설치의 연동 정보 정리보다 먼저 복구한다. 복원할 대상과 백업, 잠금을 검사한 뒤 변경분을 역순으로 복원한다. 완료 후 삭제하지 못한 임시 파일은 다음 실행에 다시 정리한다.
3. 파일이나 등록이 외부에서 바뀌어 복구할 수 없으면 `.blink-update`와 설치 폴더 전체를 보존한다. `*.bak`는 기존 파일이고 `*.new`는 교체용 파일이다. EXE가 실행되지 않으면 기존 버전의 공식 ZIP을 별도 폴더에 풀어 사용하고 백업을 대조한다. 서로 다른 버전의 EXE와 DLL을 섞지 않는다. 사용자가 추가한 파일이나 확인되지 않은 백업을 일괄 삭제하지 않는다.

## 배포하기

1. `pwsh -NoProfile -File .\scripts\package.ps1`로 Windows x64 ZIP과 `SHA256SUMS.txt`를 만든다. 패키지 생성만으로는 게시되지 않는다.
2. 버전 번호와 같은 태그를 사용한다. 예를 들어 `0.1.7` 태그의 정식 릴리스에 `blink-copy-0.1.7-windows-x64.zip`과 `SHA256SUMS.txt`를 함께 올린다. 이후 패키지 구성을 바꿀 때는 이미 설치된 버전의 허용 목록과 호환되는지 먼저 확인한다.
3. GitHub에 표시된 ZIP 크기와 SHA-256을 로컬 빌드와 대조한다. `.\rust.cmd cargo test --frozen --bin blink-copy update::network::tests::github_latest -- --ignored --nocapture`는 최신 공개 ZIP을 메모리에 내려받아 검증한다. 현재 빌드와 같은 버전이면 ZIP 내부 구조도 확인한다.

앱은 GitHub API가 제공하는 `digest`를 사용한다. `SHA256SUMS.txt`는 직접 내려받은 사용자가 ZIP·EXE·DLL을 대조할 때 쓴다. 파일과 해시 모두 같은 배포처에서 받으므로 저장소의 배포 권한이 침해되어 둘 다 바뀌면 이 검사로는 감지할 수 없다. 릴리스 게시 권한과 GitHub 계정을 보호해야 한다.

## 0.1.7 검증 범위

[Windows 10 Sandbox 시험](benchmarks/update-sandbox-017.txt)에서 시험용 이전 버전에 0.1.7 배포 ZIP을 적용했다. 다른 프로세스, 사용 중인 DLL, 잠긴 백업, 교체 실패와 강제 종료를 재현했다. 연동 켜짐과 꺼짐, 개인 파일 유지 및 정상 재시작 후 정리를 확인했다. 로컬 응답을 사용한 설정 창 시험에서는 버튼 클릭 전 조회가 없었고, 다운로드 취소와 재시도 후 교체도 정상 동작했다. GitHub를 통한 조회와 다운로드는 별도로 확인했다.
