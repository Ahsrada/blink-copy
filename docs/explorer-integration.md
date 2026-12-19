# 탐색기 연동 범위

**설정 → 기본 복사를 Blink Copy로 변경**은 기본적으로 꺼져 있다. 0.1.2부터 연동을 켜면 일반 로컬 폴더에서 붙여넣기와 왼쪽 드래그로 시작한 복사와 볼륨 간 이동을 Blink Copy가 처리한다. 같은 볼륨 안의 이동은 Windows 탐색기에 맡긴다. [버전별 검증 기록](release.md)에서 운영체제와 시험 범위를 확인할 수 있다.

[Windows 10 실기 검증](benchmarks/explorer-live.md)에서 Blink Copy로 복사한 직후 Ctrl+Z를 누르니 앞선 탐색기 이동이 취소됐다. Blink 복사본은 그대로 남았다. 현재 Windows의 기본 실행 취소가 필요하면 탐색기에서 직접 처리하고 다른 복사 앱의 자동 연동을 끈다.

[셸 복사와 Ctrl+Z 후속 시험](benchmarks/ifileoperation-copy.md)에서 별도 EXE가 `IFileOperation`으로 복사한 파일은 탐색기에서 정상 취소됐다. 복사 직전 콜백은 연결한 작업에만 적용됐다. 사후 콜백에서 거부하더라도 이미 최종 이름으로 생성된 파일은 남았다. Blink의 반영 전 검증 방식은 유지한다.

0.1.4의 [Windows Sandbox 자동 시험](explorer-sandbox.md)은 탐색기 입력, 연동 해제·재등록, 설치 경로 변경, 파일 보호와 Cloud Files 공급자 동작을 검사한다. 일반 복사와 볼륨 간 이동에서 같은 이름의 항목을 발견하면 원본과 대상 정보를 표시하고, 선택하는 동안 같은 작업의 다른 파일을 계속 처리한다.

## OneDrive 원본

0.1.4의 [판별 코드](../src/cloud.rs)는 OneDrive 환경 변수와 현재 사용자의 계정별 동기화 폴더를 사용한다. 클라우드 재분석 지점은 Windows Cloud Files 태그와 동기화 루트 파일 ID가 모두 일치해야 한다. 셸에서는 메타데이터를 확인하고 [파일 다운로드와 검증](transfer.md#onedrive-원본-처리)은 EXE에서 진행한다. 지원하지 않는 태그, 정션과 심볼릭 링크는 계속 거부한다.

OneDrive 항목이 포함된 선택에서는 복사만 허용한다. 이동이 기본 동작인 드래그와 잘라내기는 선택 전체를 Windows에 맡긴다. 사용자가 Ctrl을 눌러 복사를 지정한 경우에는 일반 로컬 폴더에 복사할 수 있다. OneDrive가 대상이면 셸 확장이 작업을 맡지 않는다.

## 기본 복사와 이동 전환

같은 로컬 폴더에 `blink-copy.exe`와 `blink_copy_shell.dll`을 둔다. Saetta의 **붙여넣기 및 끌기**를 먼저 끈다. Blink Copy의 설정을 바꾸면 현재 사용자에게 즉시 적용된다. 원래 위치에서 연동을 끈 뒤 파일을 옮기거나 삭제한다. 명령줄에서는 `blink-copy.exe default-copy enable`, `disable`, `status`로 변경하거나 확인한다.

[등록 코드](../src/default_copy.rs)는 현재 사용자의 COM 클래스와 `Directory` 및 `Drive`의 `DragDropHandlers`에만 등록한다. 다른 정상 설치의 등록이나 일부만 남은 등록은 변경하지 않는다. 레지스트리 트랜잭션을 지원하지 않는 경우에만 [직접 변경과 실패 시 역순 복구](../src/default_copy/direct.rs)를 사용한다.

[셸 확장](../src/drop_handler.rs)은 탐색기가 전달한 대상과 [파일 목록](../src/drop_handler/data.rs)을 읽는다. 기본 명령이 복사 또는 이동이고 원본의 허용 동작과 일치할 때만 Blink 명령을 제시한다. 이동을 허용하려면 [셸 항목 목록](https://learn.microsoft.com/en-us/windows/win32/api/shlobj_core/ns-shlobj_core-cida)과 파일 경로 목록의 수, 순서, 경로가 일치해야 한다. 원본과 같은 폴더, 원본이나 대상 상위의 정션·심볼릭 링크, 링크 동작, 지원하지 않는 형식 등은 탐색기에 맡긴다. 명령이 실행되면 [익명 메모리 매핑](../src/drop_handler/launch.rs)으로 요청을 EXE에 전달한다. 상주 에이전트와 키보드 훅은 사용하지 않는다.

이동 후보는 대상 폴더와 원본의 부모 폴더를 열어 볼륨 일련번호를 비교한다. 모든 원본의 볼륨이 대상과 다르다고 확인할 때만 이동을 인수한다. 같은 볼륨이 하나라도 섞이거나 판별할 수 없으면 전체 이동을 탐색기에 맡긴다. 이때 Ctrl을 누른 채 끌어 명시적으로 복사를 선택할 수 있지만 잘라낸 항목을 임의로 복사하지 않는다.

이 방법은 시험한 탐색기가 붙여넣기와 드롭에 같은 메뉴 처리 절차를 쓰고 기본 명령 ID 1과 2를 각각 복사와 이동으로 사용하는 동작에 의존한다. Windows의 모든 버전과 대상에 보장된 계약은 아니다.

## 0.1.7 연동 정보 자동 복구

[복구 코드](../src/default_copy/recovery.rs)는 새 작업 창을 직접 열 때, 설정 화면에 진입할 때, `default-copy enable`을 실행할 때 기존 등록을 확인한다. 탐색기가 요청한 개별 복사·이동, 명령줄의 `default-copy status`와 부팅 시에는 정리를 실행하지 않는다.

1. 현재 사용자 `Directory` 핸들러의 `BlinkCopy.Owner`에서 경로를 읽는다. 이 경로로 실행 파일을 실행하지 않는다. 소유자 경로로 만든 COM 클래스, DLL 경로, 폴더와 드라이브 핸들러의 네 키가 모두 기존 등록 형식과 일치해야 한다. 0.1.4의 고정 클래스 ID도 인식한다.
2. 로컬 드라이브의 루트와 경로 구성 요소를 검사한다. 폴더, EXE 또는 DLL이 없고 검사 전후 드라이브 루트의 ID가 일치할 때만 [등록 해제](../src/default_copy.rs)를 시도한다. 접근 거부, 분리된 드라이브, 재분석 지점, 예기치 않은 파일 형식과 불완전하거나 수정된 등록은 보존한다.
3. 해제 전에 네 키를 다시 확인한다. 다른 셸 메뉴나 시스템 전체 등록은 지우지 않는다. 새 위치에서 앱을 여는 것만으로 연동을 켜지 않는다. 설정에서 연동을 켜거나 `default-copy enable`을 실행하면 현재 경로를 등록한다.

[폴더 이동·삭제 시험](explorer-sandbox.md#017-연동-정보-복구)에서는 등록을 그대로 둔 상태의 Windows 복사와 다음 앱 실행 시점의 정리를 구분한다.

## 연동 해제와 DLL 수명

[연동 상태](../src/shell/registration.rs)는 현재 사용자 등록 네 키로 판정한다. COM 클래스 소유자, DLL 경로, 스레딩 모델과 두 핸들러가 이 설치본과 일치해야 한다. [명령을 제시할 때](../src/drop_handler.rs)와 [EXE를 실행하기 직전](../src/drop_handler/launch.rs)에 각각 확인한다. 중간에 연동을 끄거나 다른 경로로 다시 등록하면 이전 DLL은 새 작업을 시작하지 않는다. COM 클래스 ID는 소문자로 바꾼 설치 경로에서 계산하고 등록 정보는 대소문자를 무시해 비교한다. 설치 경로마다 ID가 다르므로 이전 DLL이 남아 있어도 새 설치본의 DLL이 로드된다. 0.1.4 이하의 고정 ID로 등록된 같은 경로의 설치본은 기존 ID로 인식하고 해제한다.

연동을 끄면 등록을 해제한다. DLL의 `DllCanUnloadNow`는 사용 중인 객체와 잠금이 없을 때 `S_OK`를 반환한다. Blink Copy는 탐색기에서 강제로 DLL을 내리거나 탐색기를 재시작하지 않는다. 파일 교체가 필요하면 [설치 경로를 분리해 업데이트](guide.md#연동-해제와-제거)한다.

[0.1.4 게스트 로그](benchmarks/explorer-sandbox-014.txt#L159-L169)에서 네 키가 제거된 뒤에도 탐색기에 DLL이 보였다. 그 상태에서 붙여넣기로 시작된 Blink 프로세스는 0개였고 Windows 복사와 실행 취소가 동작했다. [새 경로로 재등록한 시험](benchmarks/explorer-sandbox-014.txt#L170-L211)에서는 충돌 창을 연 EXE의 경로까지 확인했다.

## 복사 완료와 탐색기 표시

[작업 계획](../src/transfer.rs)은 대기 중 원본과 대상의 변경 여부를 다시 확인한다. 충돌이 없고 별도 내용 검증이 꺼진 일반 복사에서는 선택 항목마다 새 복사 작업을 만들던 단계를 없앴다. [복사 엔진](../src/copy.rs)은 작업 내에서 대상 폴더의 핸들과 장치 정보를 재사용한다. 선택한 일반 파일은 이미 잠근 원본을 사용하며, 폴더를 순회할 때만 필요한 작업자 설정은 작업당 한 번 조회한다. 파일 수에 따른 별도 처리 경로는 없다.

[변경 알림](../src/gui/changes.rs)은 GUI 작업에서 최상위 항목이 최종 이름으로 반영된 뒤에만 전송한다. 폴더는 생성된 시점부터 보일 수 있다. 처음 8개 알림은 즉시 요청하고 이후 변경은 최대 32개 폴더로 묶어 작업을 마칠 때 요청한다. 중복으로 건너뛴 파일과 임시 파일은 알리지 않는다. 다른 볼륨으로 이동한 원본은 검증과 삭제가 성공한 뒤에만 삭제를 알린다.

[SHChangeNotify](https://learn.microsoft.com/en-us/windows/win32/api/shlobj_core/nf-shlobj_core-shchangenotify)에 `SHCNF_FLUSHNOWAIT`를 사용한다. 알림을 요청한 시점과 탐색기가 실제로 목록을 그리는 시점은 다르다. 긴 경로 등 표준 셸 경로로 안전하게 표현할 수 없는 경우에는 상위 폴더의 갱신을 요청하거나 탐색기의 자체 감지에 맡긴다. 기존 5건의 기능 시험은 이 변경 전 기록이다.

## 별도 우클릭 메뉴 켜기와 해제

계속 사용할 위치에 EXE를 둔 다음 현재 사용자 계정에서 설정을 변경한다. 명령줄에서는 `blink-copy.exe shell enable`로 등록하고 같은 위치의 `blink-copy.exe shell disable`로 해제한다. **파일을 이동하거나 삭제하기 전에 먼저 해제한다.** EXE 경로에 `%`가 있으면 셸의 인수 치환과 충돌할 수 있어 등록하지 않는다.

| 우클릭 위치 | 메뉴 | 전달하는 인수 |
|---|---|---|
| 일반 파일 하나 또는 폴더 하나 | Blink Copy로 복사… | `gui pick-copy "%1"` |
| 일반 파일 하나 또는 폴더 하나 | Blink Copy로 이동… | `gui pick-move "%1"` |
| 대상 폴더 하나 | Blink Copy로 여기에 붙여넣기 | `gui paste "%1"` |
| 대상 폴더 빈 곳 | Blink Copy로 여기에 붙여넣기 | `gui paste "%V\."` |

복사와 이동은 대상 선택 창을 연다. 붙여넣기는 클립보드의 복사·잘라내기 구분을 따른다. [정적 메뉴 명령](https://learn.microsoft.com/en-us/windows/win32/shell/context)에서 실행 파일과 경로 인수를 각각 큰따옴표로 감싸며 명령 프롬프트나 PowerShell을 통하지 않는다. 폴더 배경의 `%V` 치환은 이 구현의 호환성 가정이다. Microsoft 문서에서 `%1`과 같은 보장을 확인하지 못했다. 루트 경로의 마지막 역슬래시가 닫는 따옴표를 이스케이프하지 않도록 `\.`을 덧붙인다. 드라이브 루트와 공유 폴더에서의 동작은 별도 확인이 필요하다.

[선택 모델](https://learn.microsoft.com/en-us/windows/win32/shell/how-to-employ-the-verb-selection-model)은 `MultiSelectModel=Single`로 제한한다. 여러 원본을 한 번에 복사·이동하려면 탐색기에서 함께 선택해 Ctrl+C 또는 Ctrl+X를 누른 다음 대상에서 **Blink Copy로 여기에 붙여넣기**를 고른다.

### 등록 범위와 복구

- [메뉴 등록 코드](../src/shell.rs)는 [사용자별 연결 정보](https://learn.microsoft.com/en-us/windows/win32/sysinfo/merged-view-of-hkey-classes-root)인 `HKCU\Software\Classes` 아래에 쓴다. `*\shell`에는 `Ahsrada.BlinkCopy.Copy`와 `Ahsrada.BlinkCopy.Move`를 추가한다. `Directory\shell`에는 두 명령과 `Ahsrada.BlinkCopy.Paste`를, `Directory\Background\shell`에는 붙여넣기만 추가한다. 각 명령에는 `command` 하위 키가 하나 있다. `HKLM`의 같은 이름은 충돌 여부만 읽는다.
- 기본 명령과 다른 프로그램의 값은 변경하지 않는다. 기존 항목의 소유 경로, 메뉴명, 선택 모델, `NeverDefault`, 명령문, 값 형식·개수와 하위 키 구성을 확인한다. 다른 설치나 수동 수정 흔적이 있으면 전체 작업을 중단한다. 이때 오류에 표시된 키와 원래 등록한 EXE의 경로를 확인한다. 경로를 옮겼다면 원래 위치에서 해제한 뒤 새 위치에서 등록한다.
- [레지스트리 구현](../src/shell/registry.rs)은 [트랜잭션으로 열기](https://learn.microsoft.com/en-us/windows/win32/api/winreg/nf-winreg-regopenkeytransactedw), [생성](https://learn.microsoft.com/en-us/windows/win32/api/winreg/nf-winreg-regcreatekeytransactedw), [삭제](https://learn.microsoft.com/en-us/windows/win32/api/winreg/nf-winreg-regdeletekeytransactedw)를 한 묶음으로 처리한다. 중간에 실패하면 [마지막 트랜잭션 핸들을 닫아 미확정 변경을 취소](https://learn.microsoft.com/en-us/windows/win32/api/ktmw32/nf-ktmw32-createtransaction)한다. 트랜잭션을 사용할 수 없으면 등록·해제를 중단한다. 변경이 확정된 뒤 [셸에 갱신을 알린다](https://learn.microsoft.com/en-us/windows/win32/api/shlobj_core/nf-shlobj_core-shchangenotify).
- 해제할 때는 확인된 `command` 키와 바로 위 명령 키만 차례로 지운다. 공용 상위 키는 비어 있어도 보존한다. 처음 등록하면서 생긴 빈 상위 키는 남을 수 있다. 등록과 해제는 반복할 수 있다.

## 동작별 판정

| 사용자가 하는 일 | Blink Copy의 처리 범위와 근거 |
|---|---|
| 탐색기에서 Ctrl+C 후 `blink-copy.exe copy-here <대상 폴더>` 실행 | 기존 폴더를 대상으로 클립보드의 파일 경로 목록(`CF_HDROP`)을 읽는 명시적 복사다. [셸 클립보드 형식](https://learn.microsoft.com/en-us/windows/win32/shell/clipboard) |
| Ctrl+C 또는 Ctrl+X 후 탐색기에서 Ctrl+V | 연동을 켜면 Blink Copy가 복사와 볼륨 간 이동을 처리한다. 같은 볼륨 안의 이동은 탐색기가 처리한다. |
| Windows 10 또는 11의 탐색기에서 Blink Copy 명령 선택 | [기존 메뉴](https://learn.microsoft.com/en-us/windows/win32/shell/reg-shell-exts)의 `*`, `Directory`, `Directory\Background`를 사용한다. Windows 11은 [더 많은 옵션 표시](https://blogs.windows.com/windowsdeveloper/2021/07/19/extending-the-context-menu-and-share-dialog-in-windows-11/)를 대상으로 한다. [새 메뉴](https://learn.microsoft.com/en-us/windows/apps/desktop/modernize/integrate-packaged-app-with-file-explorer)에 필요한 `IExplorerCommand`와 앱 ID는 제공하지 않는다. |
| 왼쪽 버튼으로 탐색기 폴더에 끌어놓기 | 탐색기가 정한 동작에 따라 붙여넣기와 같은 규칙을 적용한다. 같은 볼륨에서도 Ctrl을 누르고 끌면 Blink Copy가 복사한다. |
| 오른쪽 버튼으로 끌어놓기 | [드래그 메뉴 확장](https://learn.microsoft.com/en-us/windows/win32/shell/handlers)에 Blink 명령이 표시될 수 있다. 실제 선택 동작은 미확인이다. |
| 복사 후 탐색기에서 Ctrl+Z | 지원을 약속하지 않는다. [셸의 실행 취소 기록](https://learn.microsoft.com/en-us/windows/win32/api/shobjidl_core/nf-shobjidl_core-ifileoperation-setoperationflags)은 `IFileOperation` 작업에 관한 기능이다. [CopyFile2](https://learn.microsoft.com/en-us/windows/win32/api/winbase/nf-winbase-copyfile2)로 직접 쓴 파일에 같은 기록이 생긴다고 가정할 수 없다. |

[IFileOperationProgressSink](https://learn.microsoft.com/en-us/windows/win32/api/shobjidl_core/nn-shobjidl_core-ifileoperationprogresssink)는 호출자가 연결한 `IFileOperation` 작업의 진행 상황을 알려 준다. 검토한 Microsoft 공개 API에서 탐색기의 기본 붙여넣기와 드롭 전체를 다른 엔진으로 넘기는 방법은 확인하지 못했다. 후킹과 프로세스 주입은 사용하지 않는다.

## Windows 10에서 확인한 Saetta 등록 방식

2026-12-18에 Windows 10 Enterprise 22H2(19045.6456)에서 설치된 Saetta의 패키지 선언 파일 `AppxManifest.xml`을 읽었다. 패키지 이름은 `WumingDev.SaettaFastFileCopy`, 버전은 1.4.9.0 x64였다.

| 선언한 확장 | 대상 |
|---|---|
| `windows.fileExplorerContextMenus` | 폴더, 일반 파일, 폴더 빈 곳 |
| `windows.fileExplorerClassicContextMenuHandler` | 폴더, 폴더 빈 곳, 드라이브, 일반 파일 |
| `windows.fileExplorerClassicDragDropContextMenuHandler` | 폴더, 드라이브 |

2026-12-19 [첫 조사](benchmarks/saetta-1.4.9-shell.md) 당시 **Saetta로 붙여넣기 및 끌기**는 켜져 있었다. 상주 에이전트가 Ctrl+V를 처리하며 셸 확장에는 드롭 메뉴의 기본 항목을 조건부로 바꾸는 코드가 있다.

같은 날 [후속 비교](benchmarks/explorer-live.md)는 꺼짐 상태에서 시작해 잠시 켠 뒤 꺼짐으로 복원했다. 켠 상태에서 키보드 복사·잘라내기 후 Ctrl+V 두 건만 Saetta 이력에 나타났다. 폴더·배경 메뉴와 홈 리본 붙여넣기, 같은 볼륨 왼쪽 드래그에는 시험 이력이 없었다. 오른쪽 드래그는 실측하지 않았다.

Saetta의 자동 연동을 유지할 때는 Blink의 기본 복사 전환을 끄고 새 작업 창이나 별도 우클릭 메뉴를 사용한다. 두 제품의 연동을 함께 켠 상태는 시험하지 않았다.

## 명시적 메뉴와 클립보드 명령의 처리 기준

1. 명시적 명령을 실행했을 때만 [클립보드 데이터](https://learn.microsoft.com/en-us/windows/win32/api/winuser/nf-winuser-getclipboarddata)를 검증하고, 경로를 읽은 뒤 복사 시작 전에 클립보드를 닫는다. 탐색기 메뉴에서 호출할 때도 대상 폴더를 명시적으로 전달한다.
2. `copy-here`는 복사만 허용한다. `paste`와 메뉴의 붙여넣기는 `CFSTR_PREFERREDDROPEFFECT`가 복사 또는 복사와 링크의 조합이면 복사하고, 이동만 표시하면 이동한다. 표시가 없거나 모호하면 중단한다. 원본 삭제는 엔진이 담당하므로 [잘라내기 완료 통지](https://learn.microsoft.com/en-us/windows/win32/shell/datascenarios)를 보내지 않는다. 파일 경로를 제공하지 않는 가상 항목과 지원하지 않는 클라우드 항목은 탐색기에서 처리한다.
3. 최상위 선택 항목과 대상은 쓰기 전에 검사한다. 하위 항목은 탐색하면서 검사하므로 중간에 지원하지 않는 항목을 만나면 먼저 완료된 파일과 생성한 폴더가 남는다. 오류나 취소 뒤에 탐색기 붙여넣기를 자동으로 호출하지 않는다.

## Windows 10에서 기본 복사 전환 검증

아래는 0.1.0 개발 당시의 결과다. 0.1.2에서 같은 볼륨 이동의 처리 주체가 바뀌었다.

2026-12-19에 사용자가 Windows 10 Enterprise x64 19045.6456의 탐색기 10.0.19041.4522에서 항목별로 한 번씩 직접 수행했다. D와 E 모두 NTFS다. 시험 전 각 원본의 SHA-256을 저장했다. 시험 EXE가 셸 요청을 읽을 때 파일 번호와 동작만 기록했다. [원본·대상 해시와 호출 기록](benchmarks/explorer-default.json)에 시험 빌드 식별값도 포함했다.

| 연동 | 동작 | Blink 접수 | 원본 | 대상 SHA-256 |
|---|---|---|---|---|
| 켬 | D → E, Ctrl+C 후 Ctrl+V | 복사 1회 | 유지 | 일치 |
| 켬 | D → E, Ctrl+X 후 Ctrl+V | 이동 1회 | 없음 | 일치 |
| 켬 | D → E, 왼쪽 드래그 | 복사 1회 | 유지 | 일치 |
| 켬 | D → D의 하위 폴더, 왼쪽 드래그 | 이동 1회 | 없음 | 일치 |
| 끔 | D → E, Ctrl+C 후 Ctrl+V | 없음 | 유지 | 일치 |

남은 원본 세 개도 시험 전 해시와 일치했다. 추가 파일은 없었다. Blink 처리분은 생성 시각이 유지됐고, 해제 후 복사본에는 새 생성 시각이 기록됐다. 시험 종료 후 현재 사용자 계정에 Blink의 시험·배포용 COM 클래스나 두 드롭 핸들러 등록은 없었다. 각 입력은 약 2 MiB의 단일 파일이었다. 이 결과는 처리 속도나 여러 파일을 한꺼번에 이동할 때의 동작을 평가하지 않는다.

## 별도 우클릭 메뉴 검증 현황

`.\rust.cmd cargo test --frozen --bin blink-copy shell::tests`로 [메모리상의 모의 레지스트리 테스트](../src/shell/tests.rs) 6개를 통과했다. 명령문과 인수 인용, 실행 파일 경로 거부, 반복 등록·해제, 다른 설치와 시스템 항목 보존, 수정된 항목의 처리, 키별 생성·삭제 및 최종 확정 실패를 확인했다. 실제 레지스트리와 탐색기 설정은 변경하지 않았다. 이 테스트는 Win32 트랜잭션의 실제 동작이나 메뉴 노출을 검증하지 않는다.

| 운영체제 | 실제 등록·해제 | 메뉴 선택 및 기본 동작 |
|---|---|---|
| Windows 10 x64 | 미검증 | 미검증 |
| Windows 11 x64 | 미검증 | 기존 메뉴·새 메뉴 모두 미검증 |

### 직접 확인할 항목

각 OS에서 빌드 번호, 탐색기 버전, 설치된 다른 복사 확장, 파일 시스템을 기록한다. 매 시험마다 새 원본과 빈 대상 폴더를 사용한다. 실행 취소 시험은 이전 작업에 영향을 주지 않도록 별도 테스트 계정에서 진행한다.

| 시험 | 확인할 결과 |
|---|---|
| 격리된 계정에서 등록 전과 등록·해제 후의 셸 키 및 메뉴 비교 | 등록한 명령만 추가·제거되며 기본 열기·붙여넣기와 다른 메뉴가 유지되는지 확인한다. |
| 한글·공백·이모지가 든 파일과 폴더 하나에서 각각 복사·이동 선택 | 대상 선택 창을 취소하면 쓰기가 없어야 한다. 선택 시 한 번만 실행되는지 확인한다. |
| Ctrl+C·Ctrl+X 후 폴더와 배경 메뉴로 붙여넣기 | 드라이브 루트, 공유 폴더, 공백이 든 경로에서 대상 해석과 원본 보존·삭제 결과를 확인한다. |
| 일반 파일, 폴더, 혼합 선택을 각각 Ctrl+C 후 `copy-here`로 복사 | 원본 보존, 대상 경로·개수·해시 일치, 클립보드 변경 없음, 중복 복사 없음을 확인한다. 복사만 허용한 경우와 복사·링크를 함께 허용한 경우의 동작을 각각 기록한다. |
| Ctrl+X, 텍스트, ZIP 내부 항목, 지원하지 않는 클라우드 항목으로 같은 명령 실행 | 거부 사유, 쓰기 발생 여부, 원본 유지 여부를 기록한다. ZIP과 클라우드는 제공자가 실제 파일 경로를 내주는 경우도 따로 기록한다. |
| Ctrl+V, 우클릭 붙여넣기, 왼쪽·오른쪽 드래그를 같은 볼륨과 다른 볼륨에서 각각 실행 | 다른 복사 프로그램의 연동 상태를 먼저 기록한다. Blink Copy 명시 메뉴의 등록 전·후와 제거 후에 기본 동작이 유지되는지 비교한다. Windows 11은 새 메뉴와 ‘더 많은 옵션 표시’를 따로 확인한다. |
| 탐색기 복사와 Blink Copy 복사 후 각각 실행 취소 메뉴 확인 | 메뉴가 가리키는 작업을 먼저 확인한다. 시험 파일에 해당할 때만 Ctrl+Z를 누르고 복구된 경로와 내용을 비교한다. |
