# 탐색기 연동 자동 시험

[시험 실행기](../scripts/test-explorer.ps1)는 저장소의 `rust.cmd`로 Windows x64 배포 빌드와 시험용 실행 파일을 만든다. Windows Sandbox가 설치되고 로컬 스크립트를 실행할 수 있는 PowerShell에서 프로젝트 루트를 기준으로 실행한다. 한 번에 하나의 Sandbox만 사용한다. 이미 열린 Sandbox가 있으면 실행을 중단한다.

```powershell
.\scripts\test-explorer.ps1 -RequireAll
```

| 선택 | 시험 범위 |
|---|---|
| `-PrepareOnly` | 빌드, PowerShell 구문과 WSB 구성 확인, 입력 파일 준비까지만 실행 |
| `-Suite Routes` | 붙여넣기, 왼쪽 드래그, 다중 파일·폴더, 이름 충돌, 설정 해제와 재등록, 설치 경로 변경 |
| `-Suite Recovery` | 연동을 켜고 설치 폴더를 이동하거나 삭제한 뒤 Windows 복사·실행 취소, 기존 등록 정리와 재등록 확인 |
| `-Suite Conflicts` | 실제 Ctrl+V로 이름 충돌 3건과 일반 파일 2건을 한 작업으로 처리하고 취소도 시험 |
| `-Suite Transfers` | 서로 다른 볼륨 사이의 Ctrl+X·V, Shift 드래그, 충돌 대기 중 이동 취소 |
| `-Suite Cloud` | 게스트의 임시 Cloud Files 공급자로 온라인 전용 파일, 다운로드 후 재복사, 셸 선택과 이동 위임, 실패·취소 검사 |
| `-Suite Links` | 실제 심볼릭 링크·정션과 복사 중 링크 생성 경합. 탐색기 연동 등록 생략 |
| `-Suite Large` | 실제 파일 1만 개를 한 번에 붙여넣고 양쪽의 이름·개수·내용 검사 |
| `-Suite All` | 기본값. 위 시험을 한 세션에서 실행 |

자동 빌드 전에 출력 폴더와 기존 하위 빌드 경로에 정션 등 재분석 지점이 있는지 확인한다. 검사에 실패하면 빌드를 시작하지 않는다.

기존 빌드는 `-BuildDir`로 지정한다. 이 경우 자동 빌드를 생략한다. 일반 시험은 같은 폴더의 EXE와 DLL, 경로 판별 시험은 `examples\undo_probe.exe`를 사용한다. 다른 위치의 기록 도구는 `-ProbePath`로 지정한다. 기존 빌드에 링크 경합 시험도 포함하려면 `cargo test --no-run --test safety_cli`로 만든 테스트 실행 파일을 `-SafetyProbePath`로 전달한다. Cloud 시험을 기존 빌드로 실행하려면 `cargo test --no-run --bin blink-copy --lib`로 만든 두 시험 파일을 각각 `-CloudProbePath`와 `-ShellProbePath`로 지정한다. 자동 빌드에서는 Cargo가 보고한 경로를 사용한다.

[시험 공급자](../src/transfer/cloud_tests.rs)는 게스트의 임시 폴더만 등록한다. 메모리에서 생성한 데이터를 Windows Cloud Files API로 공급한다. 셸의 실제 항목 목록과 복사 엔진, 배포 EXE의 명령줄을 확인한다. 실제 OneDrive 계정, 인터넷 연결과 동기화 클라이언트의 동작은 이 시험에 포함되지 않는다.

## 격리와 결과 판정

- `target\explorer-tests\<시각>-<실행 ID>` 안에 매번 새 폴더를 만든다. `input`은 읽기 전용이며 `result`만 게스트가 쓸 수 있다. 네트워크와 클립보드 공유를 끈다. 게스트가 바꾸는 클립보드, 실행 취소 기록과 레지스트리는 호스트와 분리된다. 호스트의 D·E 드라이브를 게스트에 통째로 공유하지 않는다.
- [게스트 스크립트](../scripts/sandbox/guest.ps1)는 시험 계정과 경로, 실행 ID를 검사한다. 기본 복사 명령으로 실제 사용자 등록 4개를 검증한다. 게스트의 상승된 탐색기가 사용자별 COM 등록을 무시할 수 있어 검증된 값만 게스트 시스템 범위에도 복제한다. 해제 직후에는 DLL이 아직 로드된 상태에서 Windows 복사와 실행 취소 복귀를 확인한다. 같은 빌드를 다른 폴더에도 풀어 새 DLL 경로가 적용되는지 확인한다. 충돌 창을 연 프로세스의 실제 EXE 경로도 확인한다.
- [입력 도구](../scripts/sandbox/explorer.ps1)는 폴더·선택·포커스를 확인하고 게스트에만 입력한다. 탐색기 작업 직전 Windows 이동 기록을 만든다. Ctrl+Z 한 번으로 어느 파일이 돌아오는지, Blink 프로세스 시작 이벤트와 파일 결과를 함께 검사한다. 1만 개 시험은 프로세스 수와 파일 결과로 판정한다.
- [볼륨 간 시험](../scripts/sandbox/extra-transfers.ps1)은 게스트의 로컬 폴더와 결과 폴더의 볼륨 ID가 다르고 재분석 지점이 없을 때만 실행한다. 결과 폴더 아래 새 시험 사본을 남긴다. 별도 디스크 생성이나 포맷은 하지 않는다.
- 시작·종료 대기와 별도로 게스트 제한 시간은 기본 300초다. `-TimeoutSeconds`로 변경할 수 있다. 종료 후 `result\history.log`와 `result\status.txt`가 남는다. `PASS`는 선택한 범위 통과, `PASS_WITH_SKIPS`는 일부 생략이며 `-RequireAll`을 지정하면 생략도 실패로 처리한다. 오류나 시간 초과는 실패다. 입력을 바꿔 재사용하지 말고 새 실행을 시작한다.

## Windows 11에서 실패를 분류하는 순서

1. **시작과 종료**　[실행기](../scripts/test-explorer.ps1)는 `System32\WindowsSandbox.exe`를 시작한다. 첫 로그 대기 90초와 결과 기록 뒤 프로세스 종료 대기 120초는 `-TimeoutSeconds`와 별개다. 로그가 없으면 Sandbox 가용성, 게스트 시작과 실행 ID부터 확인한다. `END PASS` 후 실행기가 실패하면 게스트 결과와 종료 오류를 각각 적는다. 이전 세션을 임의로 종료하지 않는다.
2. **격리와 선택**　게스트는 `WDAGUtilityAccount`, 프로필, `C:\BlinkTools`와 실행 ID를 확인한다. 이 검사를 우회하지 않는다. [입력 도구](../scripts/sandbox/explorer.ps1)가 예상한 폴더와 창 핸들, 선택 항목, 포커스를 찾았는지 먼저 본다. Windows 11 탭에서 다른 창을 선택했다면 입력 도구의 재현 조건부터 기록한다.
3. **처리 주체**　`-Suite Routes`로 한정해 EXE 실행 수, 등록 경로와 파일 결과를 대조한다. [기본 명령 ID 1·2](explorer-integration.md#기본-복사와-이동-전환)는 Windows 10 관찰값이다. 알 수 없는 명령을 기본 복사로 간주하지 않는다. `-Suite Large`는 Windows에 위임해도 파일 대조가 통과할 수 있으므로 `route=`와 `Blink launches=`를 함께 남긴다.
4. **환경별 생략**　`-Suite Transfers`에서 별도 볼륨이 준비되지 않거나 Cloud Files 필터를 사용할 수 없으면 해당 로그와 조건을 남긴다. 게스트에서의 등록과 공급자 시험만으로 일반 사용자 권한의 Windows 11 연동 또는 실계정 동기화 확인을 완료 처리하지 않는다.

실패한 범위만 재현하고 확인한다. [Windows 11 첫 검증](../plans.md)은 아래처럼 `Routes`를 선택한다. 전체 범위가 필요할 때만 `All`을 실행한다.

```powershell
.\scripts\test-explorer.ps1 -Suite Routes -RequireAll -TimeoutSeconds 480
```

## 0.1.7 연동 정보 복구

2026-12-19 Windows 10 Sandbox에서 `.\scripts\test-explorer.ps1 -Suite Recovery -RequireAll -TimeoutSeconds 260`으로 확인했다. 탐색기는 `10.0.19041.6159`였다. [최종 게스트 기록](benchmarks/explorer-sandbox-017.txt)에는 실행 파일과 DLL의 SHA-256, 전송별 실행 횟수, 실행 취소 결과가 있다.

[복구 시험](../scripts/sandbox/recovery.ps1)은 등록한 네 키를 남긴 상태에서 아래 세 조건을 각각 확인한다. 같은 볼륨에서 복사를 지정하기 위해 왼쪽 드래그 시 Ctrl을 누른다.

| 상황 | Ctrl+V | Ctrl+왼쪽 드래그 | Blink Copy 실행 | Ctrl+Z |
|---|---|---|---|---|
| Blink Copy로 한 번 복사한 뒤 설치 폴더 이동 | Windows | Windows | 각 0회 | 두 복사 모두 취소 |
| 등록 직후 설치 폴더 이동 | Windows | Windows | 각 0회 | 두 복사 모두 취소 |
| 등록 직후 설치 폴더 삭제 | Windows | Windows | 각 0회 | 두 복사 모두 취소 |

각 복사 후 원본과 사본 내용을 확인했다. Ctrl+Z로 방금 만든 사본만 없어지고 기존 이동 기록이 유지됐다. 첫 조건에서는 폴더 이동에 성공했다. 복사 후 점검 시 DLL은 이미 모듈 목록에 없었다. DLL이 잠겨 EXE만 옮기는 대체 조건은 실행되지 않았다.

옮긴 폴더에서 앱을 열자 이전 사용자 등록 네 키가 사라졌고 새 위치의 연동은 꺼져 있었다. 삭제 후에는 다른 위치에서 `default-copy enable`을 실행해 이전 클래스를 지우고 새 경로로 등록했다. 정상 설치와 값이 추가된 등록은 보호했다. 재등록 후 붙여넣기는 Blink Copy가 한 번 처리했다.

게스트 탐색기의 권한 특성 때문에 시험 중에만 등록 네 키를 게스트 HKLM에도 복제했다. 자동 정리와 재등록은 이 복제본을 제거하고 HKCU만 남긴 상태에서 확인했다. 첫 실행은 게스트가 `END PASS`를 기록한 뒤 종료 대기 65초를 넘겼다. 자체 종료를 확인하고 대기 한도를 120초로 늘려 다시 실행했다. 최종 시험은 게스트와 실행기 모두 `PASS`로 종료됐다. Windows 11 호스트에서의 복구는 아직 확인하지 않았다.

## 0.1.4 OneDrive 시험

2026-12-19 Windows 10 Sandbox에서 [전체 시험](benchmarks/explorer-sandbox-014.txt)이 생략 없이 `PASS`로 끝났다. 클라우드 복사와 기존 탐색기 연동을 같은 세션에서 확인했다. 일반 파일 1만 개는 한 번의 Blink Copy 실행으로 이름과 내용이 모두 일치했다. 실행 파일과 DLL의 SHA-256은 로컬 0.1.4 패키지와 일치했다.

`.\scripts\test-explorer.ps1 -Suite Cloud -RequireAll`로 별도 실행할 수 있다. Windows 10 게스트에 Cloud Files 필터가 연결되어 있지 않으면 게스트의 `C:` 볼륨에만 `CldFlt`를 연결한다. 시험 프로세스가 고유한 임시 동기화 루트를 등록하고 종료 전에 연결 해제, 등록 해제와 폴더 삭제를 확인한다.

- 온라인 전용 파일의 첫 65,536바이트를 공급한 시점에 파일별 다운로드는 65,536 / 9,437,221바이트이고 대상 복사량은 0바이트였다. 완료한 파일을 같은 경로에서 다시 복사할 때 공급자에 데이터 요청이 없었고 추가 스트림도 일치했다.
- 이름 충돌을 건너뛸 때 다운로드 요청이 발생하지 않았다. 공급자 오류와 다운로드 중 취소 모두 기존 대상 내용을 보존했고 미완성 파일을 남기지 않았다.
- 내려받은 파일과 온라인 전용 파일이 섞인 폴더의 모든 파일을 비교했다. 검증 설정을 끈 작업에서도 임시 파일 검증 단계에 도달했다. 셸 선택 검사는 OneDrive 파일이 포함된 이동을 인수하지 않았고 명령줄 복사는 실제 배포 EXE로 확인했다.

## 0.1.3 검증 결과

2026-12-19 Windows 10 Sandbox의 탐색기 `10.0.19041.6159`에서 `.\scripts\test-explorer.ps1 -RequireAll`을 실행했다. [전체 실행 기록](benchmarks/explorer-sandbox-013.txt)의 최종 상태는 `PASS`다. 실행한 EXE와 DLL은 [배포 ZIP](release.md)에 포함된 파일과 SHA-256이 같다.

[이름 충돌 시험](../scripts/sandbox/conflicts.ps1)은 첫 번째 선택이 중복임을 확인한 뒤, 답을 보내기 전에 기존 세 파일과 별도의 두 사본이 모두 온전한지 검사한다. 덮어쓰기 확인, 건너뛰기, 둘 다 유지, 창을 닫아 취소하는 동작까지 확인했다. [링크와 스트림 결과](safety.md)도 기록했다.

| 작업 | 처리 및 검증 결과 |
|---|---|
| 같은 볼륨에서 Ctrl+C·V, Ctrl+왼쪽 드래그 | Blink Copy가 복사했다. Ctrl+Z로 앞선 Windows 시험 이동이 취소됐고 사본은 유지됐다. |
| 같은 볼륨에서 Ctrl+X·V, 왼쪽 드래그 | 탐색기가 이동했다. Ctrl+Z로 방금 이동한 파일이 복귀했다. |
| 다른 볼륨에서 Ctrl+X·V, Shift+왼쪽 드래그 | Blink Copy가 파일 2개와 폴더 트리를 각각 이동했다. 빈 폴더, 데이터와 NTFS 추가 스트림을 대조했다. |
| 다른 볼륨으로 이동 중 충돌 대기 상태에서 취소 | 이미 반영한 사본 2개, 원본 5개와 기존 대상 3개가 그대로 남았다. |
| 연동 해제·재등록·다른 경로에서 다시 등록 | 연동 해제 후 Windows 복귀, 다시 활성화한 뒤 Blink 복사, 새 경로의 DLL 로드와 EXE 실행을 확인했다. |
| 원본 또는 대상의 상위 폴더가 정션인 경우, COM 클래스 소유자 값이 누락된 경우 | 세 경우 모두 Blink 프로세스가 시작되지 않았다. 탐색기 복사와 Ctrl+Z를 확인했다. |
| 파일 1만 개 동시 선택 | Blink 프로세스 1개를 관측했다. 양쪽 파일명, 개수, 파일마다 다른 4바이트 내용을 전수 대조했다. |

[셸 선택 검사](../src/drop_handler/data.rs)의 200ms에는 대상 확인, 형식 조회, 파일 목록 해석을 포함한다. 완료 직전에도 시간을 확인한다. 개별 Windows 호출이 늦게 반환하면 200ms를 넘길 수 있다. 예산 초과 시 탐색기에 맡기는 동작은 경과 시간을 주입해 따로 검사했다. 1만 개가 매번 Blink로 전달된다는 보장은 없다.

## 두 볼륨을 사용하는 별도 시험

기존 Windows 10 시험기는 D에 저장소가 있고 `D:\test`와 `E:\test`가 서로 다른 쓰기 가능한 NTFS 볼륨에 있다. 새 PC에서 같은 문자가 같은 장치를 가리킨다고 가정하지 않는다. 두 폴더를 시험용으로 사용할 수 있고 저장소가 E와 다른 볼륨에 있을 때만 아래 세 시험을 함께 실행한다. 호스트 탐색기 설정과 클립보드는 바꾸지 않는다.

```powershell
$previousDest = $env:BLINK_TEST_DEST
try {
    $env:BLINK_TEST_DEST = 'E:\test'
    .\rust.cmd cargo test --frozen --release --target-dir target\shell-build --lib --bin blink-copy --test transfer_cli cross_volume -- --ignored
} finally {
    $env:BLINK_TEST_DEST = $previousDest
}
```

[셸 선택 시험](../src/drop_handler/data.rs)만 `BLINK_TEST_DEST`를 사용한다. 이 경로는 저장소와 다른 로컬 볼륨의 기존 폴더여야 한다. [CLI 시험](../tests/transfer_cli.rs)과 [대기열 시험](../src/jobs/volume_tests.rs)은 `D:\test`와 `E:\test`를 코드에서 직접 지정한다. 환경 변수로 두 시험의 경로를 바꿀 수 없다. 경로 구성이 다르면 `BLINK_TEST_DEST`에 조건에 맞는 기존 폴더를 지정하고 `.\rust.cmd cargo test --frozen --release --lib real_cross_volume_shell_selection -- --ignored`로 셸 시험만 실행할 수 있다. 실행 뒤에는 위 예시처럼 환경 변수를 복원한다. 적용할 수 없는 시험은 생략 사유를 기록한다.

Windows 10에서 실제 셸 데이터 개체를 사용해 D→E의 이동 허용과 D·E 혼합 선택 시 전체 이동을 Windows에 맡기는 판정을 확인했다. 혼합 시험에서는 붙여넣기를 실행하지 않는다. [CLI](../tests/transfer_cli.rs)와 [GUI 작업 대기열](../src/jobs/volume_tests.rs)은 각각 전용 시험 폴더를 만들어 실제 D→E와 E→D의 검증, 실패·취소 및 원본 보존을 확인한다. Windows 11과 물리적 다중 배율 화면은 별도 시험 대상이다.
