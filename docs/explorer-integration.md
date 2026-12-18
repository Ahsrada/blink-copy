# 탐색기 연동 범위

[설계 1단계](rust-win32-file-copy.md)에서는 사용자가 직접 실행하는 **‘여기에 복사’** 명령부터 시험한다. 검토한 Microsoft 공개 API에서 일반 파일과 폴더의 기본 붙여넣기·끌어놓기 전체를 다른 복사 엔진으로 넘기는 방법은 확인하지 못했다. 아래 판정은 문서에 근거하며 Windows 10·11 탐색기에서의 실제 동작은 아직 검증하지 않았다.

## 동작별 판정

| 사용자가 하는 일 | Blink Copy의 처리 범위와 근거 |
|---|---|
| 탐색기에서 Ctrl+C 후 `blink-copy.exe copy-here <대상 폴더>` 실행 | 기존 폴더를 대상으로 클립보드의 파일 경로 목록(`CF_HDROP`)을 읽는 명시적 복사다. [셸 클립보드 형식](https://learn.microsoft.com/en-us/windows/win32/shell/clipboard) |
| Ctrl+C 또는 Ctrl+X 후 탐색기에서 Ctrl+V·우클릭 붙여넣기 | 탐색기에 맡긴다. [메뉴 확장](https://learn.microsoft.com/en-us/windows/win32/shell/context)은 명령을 추가한다. [ICopyHookW](https://learn.microsoft.com/en-us/windows/win32/api/shlobj/nn-shlobj-icopyhookw)는 폴더·프린터 작업을 사전 허가하거나 거부하며, 개별 파일의 복사나 완료 통지는 담당하지 않는다. |
| 폴더 또는 폴더 빈 곳에서 ‘여기에 복사’ 선택 | 추후 메뉴를 추가할 수 있다. [기존 메뉴](https://learn.microsoft.com/en-us/windows/win32/shell/reg-shell-exts)에서 `Directory`와 `Directory\Background`는 별도 대상이다. [Windows 11 새 메뉴](https://learn.microsoft.com/en-us/windows/apps/desktop/modernize/integrate-packaged-app-with-file-explorer)에는 `IExplorerCommand`와 앱 ID가 필요하다. 현재 CLI는 메뉴를 등록하지 않는다. |
| 왼쪽 버튼으로 탐색기 폴더에 끌어놓기 | 탐색기에 맡긴다. [IDropTarget과 RegisterDragDrop](https://learn.microsoft.com/en-us/windows/win32/shell/dragdrop)은 앱이 등록한 대상 창에서 드롭을 받게 한다. |
| 오른쪽 버튼으로 끌어놓기 | 추후 [드래그 메뉴 확장](https://learn.microsoft.com/en-us/windows/win32/shell/handlers)으로 별도 복사 명령을 추가할 수 있다. 사용자가 기본 명령을 선택하면 탐색기가 처리한다. |
| 복사 후 탐색기에서 Ctrl+Z | 지원을 약속하지 않는다. [셸의 실행 취소 기록](https://learn.microsoft.com/en-us/windows/win32/api/shobjidl_core/nf-shobjidl_core-ifileoperation-setoperationflags)은 `IFileOperation` 작업에 관한 기능이다. [CopyFile2](https://learn.microsoft.com/en-us/windows/win32/api/winbase/nf-winbase-copyfile2)로 직접 쓴 파일에 같은 기록이 생긴다고 가정할 수 없다. |

[IFileOperationProgressSink](https://learn.microsoft.com/en-us/windows/win32/api/shobjidl_core/nn-shobjidl_core-ifileoperationprogresssink)는 호출자가 연결한 `IFileOperation` 작업의 진행 상황을 알려 준다. 다른 프로세스에서 시작한 모든 탐색기 작업을 넘겨받는 용도로 사용할 근거도 없다.

## 이 PC에서 확인한 등록 방식

2026-12-18에 Windows 10 Enterprise 22H2(19045.6456)에서 설치된 Saetta의 패키지 선언 파일 `AppxManifest.xml`을 읽었다. 패키지 이름은 `WumingDev.SaettaFastFileCopy`, 버전은 1.4.9.0 x64였다.

| 선언한 확장 | 대상 |
|---|---|
| `windows.fileExplorerContextMenus` | 폴더, 일반 파일, 폴더 빈 곳 |
| `windows.fileExplorerClassicContextMenuHandler` | 폴더, 폴더 빈 곳, 드라이브, 일반 파일 |
| `windows.fileExplorerClassicDragDropContextMenuHandler` | 폴더, 드라이브 |

이 선언은 [메뉴 명령을 등록할 대상](https://learn.microsoft.com/en-us/uwp/schemas/appxpackage/uapmanifestschema/element-desktop4-itemtype)을 보여 준다. Saetta가 Ctrl+V나 왼쪽 버튼 드롭을 어떻게 처리하는지는 이 정보만으로 알 수 없다. Blink Copy의 첫 셸 연동 시험은 폴더와 폴더 빈 곳에서 같은 명시적 복사 명령을 호출하도록 구성한다.

## 작업을 넘기는 기준

1. 명시적 명령을 실행했을 때만 [클립보드 데이터](https://learn.microsoft.com/en-us/windows/win32/api/winuser/nf-winuser-getclipboarddata)를 검증하고, 경로를 읽은 뒤 복사 시작 전에 클립보드를 닫는다. 탐색기 메뉴에서 호출할 때도 대상 폴더를 명시적으로 전달한다.
2. `CFSTR_PREFERREDDROPEFFECT`가 잘라내기(`DROPEFFECT_MOVE`)를 포함하거나 링크 생성만 지정하면 거절한다. [잘라내기 완료 통지](https://learn.microsoft.com/en-us/windows/win32/shell/datascenarios)는 원본 삭제를 유발할 수 있으므로 보내지 않는다. 파일 경로를 제공하지 않는 가상 항목과 지원하지 않는 클라우드 항목은 탐색기에서 처리한다.
3. 최상위 선택 항목과 대상은 쓰기 전에 검사한다. 하위 항목은 탐색하면서 검사하므로 중간에 지원하지 않는 항목을 만나면 먼저 완료된 파일과 생성한 폴더가 남는다. 오류나 취소 뒤에 탐색기 붙여넣기를 자동으로 호출하지 않는다.

## Windows 10·11 x64에서 직접 확인할 항목

각 OS에서 빌드 번호, 탐색기 버전, 설치된 다른 복사 확장, 파일 시스템을 기록한다. 매 시험마다 새 원본과 빈 대상 폴더를 사용한다. 실행 취소 시험은 이전 작업에 영향을 주지 않도록 별도 테스트 계정에서 진행한다.

| 시험 | 확인할 결과 |
|---|---|
| 일반 파일, 폴더, 혼합 선택을 각각 Ctrl+C 후 `copy-here`로 복사 | 원본 보존, 대상 경로·개수·해시 일치, 클립보드 변경 없음, 중복 복사 없음을 확인한다. 복사만 허용한 경우와 복사·링크를 함께 허용한 경우의 동작을 각각 기록한다. |
| Ctrl+X, 텍스트, ZIP 내부 항목, 지원하지 않는 클라우드 항목으로 같은 명령 실행 | 거부 사유, 쓰기 발생 여부, 원본 유지 여부를 기록한다. ZIP과 클라우드는 제공자가 실제 파일 경로를 내주는 경우도 따로 기록한다. |
| Ctrl+V, 우클릭 붙여넣기, 왼쪽·오른쪽 드래그를 같은 볼륨과 다른 볼륨에서 각각 실행 | 기본 동작은 탐색기만 처리한다. 향후 확장을 켠 상태·끈 상태·제거 후에도 반복한다. Windows 11은 새 메뉴와 ‘더 많은 옵션 표시’를 따로 확인한다. |
| 탐색기 복사와 Blink Copy 복사 후 각각 실행 취소 메뉴 확인 | 메뉴가 가리키는 작업을 먼저 확인한다. 시험 파일에 해당할 때만 Ctrl+Z를 누르고 복구된 경로와 내용을 비교한다. |
