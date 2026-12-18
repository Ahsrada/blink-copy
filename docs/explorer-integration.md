# 탐색기 연동 범위

[Blink Copy](rust-win32-file-copy.md)는 사용자가 직접 선택한 복사·이동·붙여넣기만 수행한다. **탐색기 메뉴는 기본적으로 꺼져 있다.** Windows 10·11의 실제 메뉴 등록과 클릭 동작은 아직 검증하지 않았다. 아래 범위는 구현과 Microsoft 문서를 기준으로 한다.

## 켜기와 해제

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
| Ctrl+C 또는 Ctrl+X 후 탐색기에서 Ctrl+V·우클릭 붙여넣기 | 탐색기에 맡긴다. [메뉴 확장](https://learn.microsoft.com/en-us/windows/win32/shell/context)은 명령을 추가한다. [ICopyHookW](https://learn.microsoft.com/en-us/windows/win32/api/shlobj/nn-shlobj-icopyhookw)는 폴더·프린터 작업을 사전 허가하거나 거부하며, 개별 파일의 복사나 완료 통지는 담당하지 않는다. |
| Windows 10 또는 11의 탐색기에서 Blink Copy 명령 선택 | [기존 메뉴](https://learn.microsoft.com/en-us/windows/win32/shell/reg-shell-exts)의 `*`, `Directory`, `Directory\Background`를 사용한다. Windows 11은 [더 많은 옵션 표시](https://blogs.windows.com/windowsdeveloper/2021/07/19/extending-the-context-menu-and-share-dialog-in-windows-11/)를 대상으로 한다. [새 메뉴](https://learn.microsoft.com/en-us/windows/apps/desktop/modernize/integrate-packaged-app-with-file-explorer)에 필요한 `IExplorerCommand`와 앱 ID는 제공하지 않는다. |
| 왼쪽 버튼으로 탐색기 폴더에 끌어놓기 | 탐색기에 맡긴다. [IDropTarget과 RegisterDragDrop](https://learn.microsoft.com/en-us/windows/win32/shell/dragdrop)은 앱이 등록한 대상 창에서 드롭을 받게 한다. |
| 오른쪽 버튼으로 끌어놓기 | 추후 [드래그 메뉴 확장](https://learn.microsoft.com/en-us/windows/win32/shell/handlers)으로 별도 복사 명령을 추가할 수 있다. 사용자가 기본 명령을 선택하면 탐색기가 처리한다. |
| 복사 후 탐색기에서 Ctrl+Z | 지원을 약속하지 않는다. [셸의 실행 취소 기록](https://learn.microsoft.com/en-us/windows/win32/api/shobjidl_core/nf-shobjidl_core-ifileoperation-setoperationflags)은 `IFileOperation` 작업에 관한 기능이다. [CopyFile2](https://learn.microsoft.com/en-us/windows/win32/api/winbase/nf-winbase-copyfile2)로 직접 쓴 파일에 같은 기록이 생긴다고 가정할 수 없다. |

[IFileOperationProgressSink](https://learn.microsoft.com/en-us/windows/win32/api/shobjidl_core/nn-shobjidl_core-ifileoperationprogresssink)는 호출자가 연결한 `IFileOperation` 작업의 진행 상황을 알려 준다. 검토한 Microsoft 공개 API에서 탐색기의 기본 붙여넣기와 드롭 전체를 다른 엔진으로 넘기는 방법은 확인하지 못했다. 후킹과 프로세스 주입은 사용하지 않는다.

## 이 PC에서 확인한 등록 방식

2026-12-18에 Windows 10 Enterprise 22H2(19045.6456)에서 설치된 Saetta의 패키지 선언 파일 `AppxManifest.xml`을 읽었다. 패키지 이름은 `WumingDev.SaettaFastFileCopy`, 버전은 1.4.9.0 x64였다.

| 선언한 확장 | 대상 |
|---|---|
| `windows.fileExplorerContextMenus` | 폴더, 일반 파일, 폴더 빈 곳 |
| `windows.fileExplorerClassicContextMenuHandler` | 폴더, 폴더 빈 곳, 드라이브, 일반 파일 |
| `windows.fileExplorerClassicDragDropContextMenuHandler` | 폴더, 드라이브 |

이 선언은 [메뉴 명령을 등록할 대상](https://learn.microsoft.com/en-us/uwp/schemas/appxpackage/uapmanifestschema/element-desktop4-itemtype)을 보여 준다. Saetta가 Ctrl+V나 왼쪽 버튼 드롭을 어떻게 처리하는지는 이 정보만으로 알 수 없다.

## 작업을 넘기는 기준

1. 명시적 명령을 실행했을 때만 [클립보드 데이터](https://learn.microsoft.com/en-us/windows/win32/api/winuser/nf-winuser-getclipboarddata)를 검증하고, 경로를 읽은 뒤 복사 시작 전에 클립보드를 닫는다. 탐색기 메뉴에서 호출할 때도 대상 폴더를 명시적으로 전달한다.
2. `copy-here`는 복사만 허용한다. `paste`와 메뉴의 붙여넣기는 `CFSTR_PREFERREDDROPEFFECT`가 복사 또는 복사와 링크의 조합이면 복사하고, 이동만 표시하면 이동한다. 표시가 없거나 모호하면 중단한다. 원본 삭제는 엔진이 담당하므로 [잘라내기 완료 통지](https://learn.microsoft.com/en-us/windows/win32/shell/datascenarios)를 보내지 않는다. 파일 경로를 제공하지 않는 가상 항목과 지원하지 않는 클라우드 항목은 탐색기에서 처리한다.
3. 최상위 선택 항목과 대상은 쓰기 전에 검사한다. 하위 항목은 탐색하면서 검사하므로 중간에 지원하지 않는 항목을 만나면 먼저 완료된 파일과 생성한 폴더가 남는다. 오류나 취소 뒤에 탐색기 붙여넣기를 자동으로 호출하지 않는다.

## 검증 현황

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
| Ctrl+V, 우클릭 붙여넣기, 왼쪽·오른쪽 드래그를 같은 볼륨과 다른 볼륨에서 각각 실행 | 기본 동작은 탐색기만 처리한다. 향후 확장을 켠 상태·끈 상태·제거 후에도 반복한다. Windows 11은 새 메뉴와 ‘더 많은 옵션 표시’를 따로 확인한다. |
| 탐색기 복사와 Blink Copy 복사 후 각각 실행 취소 메뉴 확인 | 메뉴가 가리키는 작업을 먼저 확인한다. 시험 파일에 해당할 때만 Ctrl+Z를 누르고 복구된 경로와 내용을 비교한다. |
