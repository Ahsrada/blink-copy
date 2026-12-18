# Saetta 1.4.9의 탐색기 연동과 Blink Copy 적용 범위

2026-12-19 · Windows 10 Enterprise 22H2 x64, 빌드 19045 · Microsoft Store 설치본 1.4.9.0 x64

[판정 근거와 주소 목록](saetta-1.4.9-shell.json) · [이전 복사 엔진 분석](saetta-1.4.9.md) · [Blink Copy 탐색기 연동](../explorer-integration.md)

> [후속 실기 검증](explorer-live.md)에서 Saetta 연동을 잠시 켜고 끈 뒤 원래 꺼짐 상태로 복원했다. 아래 설정과 미확인 항목은 첫 조사 당시의 기록이다. 이후 설계에서는 탐색기 메뉴를 추가하지 않는 방향으로 검토한다.

## 첫 조사 당시의 상태

**Saetta를 유지하고 Blink Copy는 명시적으로 선택해 쓰는 방법을 권장한다.** Windows 앱 설정 API로 읽은 `KeyboardPaste`는 켜짐, `KeyboardDelete`는 꺼짐이었다. `Saetta.exe --agent`가 실행 중이었고 같은 PID에서 `SaettaKeyboardAgentWorker` 창을 찾았다. `dllhost.exe`에서도 패키지의 `SaettaShellExtension.dll`을 확인했다. 모듈 로드만으로 특정 작업을 어느 프로그램이 처리했는지 판정할 수는 없다.

| 목적 | 조작 |
|---|---|
| 지금 바로 Blink Copy로 복사 | Blink Copy 새 작업 창에 원본을 끌어 놓거나, 탐색기에서 Ctrl+C 후 Blink Copy의 **붙여넣기**를 누른다. 대상 폴더를 지정하고 시작한다. |
| 두 프로그램을 함께 사용 | 계속 사용할 위치에 Blink Copy를 둔 뒤 필요할 때만 설정의 **메뉴 추가**를 선택한다. 여러 파일은 탐색기에서 Ctrl+C 또는 Ctrl+X 후 대상 폴더나 빈 곳의 **Blink Copy로 여기에 붙여넣기**를 고른다. 이동할 때는 대상과 원본을 다시 확인한다. |
| 기본 동작으로 비교하거나 담당 프로그램 전환 | 진행 중인 작업을 끝내고 Saetta → **개요** → **Saetta로 붙여넣기 및 끌기**(`Overview` → `Paste and drag with Saetta`)를 끈다. 새 시험 파일을 Ctrl+C로 다시 선택하고 일반 Ctrl+V, 메뉴 붙여넣기, 드래그를 각각 확인한다. 현재 Blink Copy가 이 입력을 자동으로 넘겨받지는 않는다. |
| 원복 | Blink Copy 메뉴를 추가했다면 **같은 경로의 EXE**로 **메뉴 제거**를 실행한다. 위에서 끈 Saetta 스위치를 다시 켠다. 원래 꺼져 있던 Delete 기능은 그대로 둔다. |

한 번 잘라낸 항목을 두 프로그램에서 연달아 붙여넣지 않는다. 새 시험마다 새로 선택하고, Ctrl+Z로 다른 프로그램의 작업까지 취소될 것으로 기대하지 않는다. Saetta의 자동 연동을 끈 후에도 명시적 메뉴가 남을 수 있다. 앱 삭제, 레지스트리 직접 편집, 프로세스 강제 종료는 이 전환 절차에 필요하지 않다. 이 조사 중 어느 앱의 설정도 변경하지 않았다.

## 입력을 처리하는 경로

| 입력 | 확인한 사실 | 판정과 한계 |
|---|---|---|
| Ctrl+C / Ctrl+X | 설치본 안내문은 복사·잘라내기 뒤의 붙여넣기에서 처리를 시작한다고 설명한다. 확인한 키보드 처리 함수는 V, Delete, Z를 구분한다. | 이 경로에서 C와 X를 별도 복사 엔진 시작 키로 쓰는 근거는 없다. |
| 탐색기의 Ctrl+V | 저수준 키보드 훅, 전경 창과 포커스 검사, 파일 형식 검사, 작업 창 메시지 전송과 일반 처리로 넘기는 분기가 연결된다. | 구현과 활성 설정, 작업 창을 모두 확인했다. 사용자의 실제 키 입력은 수집하거나 재생하지 않았다. |
| Saetta의 명시적 우클릭 명령 | 패키지의 메뉴용 COM 클래스와 `IExplorerCommand` 조회 성공을 확인했다. | Windows 자체 **붙여넣기**와 별개로 선택할 수 있는 명령이다. |
| 오른쪽 버튼 드래그 | 별도의 드롭 메뉴 클래스, 데이터 객체 해석, 두 메뉴 항목 추가, 복사·이동 명령 이름을 확인했다. | 공식 드롭 메뉴 확장 용도와 일치한다. 이 PC의 실제 메뉴 노출은 미확인이다. |
| 왼쪽 버튼 드래그, 메뉴·도구 모음의 기본 붙여넣기 | 설치본 안내에 포함된 동작이다. 드롭 메뉴에서 기존 기본 명령을 읽고 조건부로 새 기본 명령을 지정하는 코드가 있다. | 이 셸 경로를 타는 경우를 설명할 유력한 단서다. 모든 입력이 이 경로를 지나거나 Windows 10에서 전부 전환된다는 증거는 없다. |

[개발자 설명](https://www.reddit.com/r/windowsapps/comments/1xgvtno/i_built_a_windows_utility_that_copies_20000_files/)과 설치본의 한국어·영어 문구를 대조했다. 기능 안내와 현재 OS에서의 실행 결과는 따로 판정했다.

### 1. 설치 선언과 로그인

- `AppxManifest.xml`의 일반 메뉴 클래스 `C1371848-5959-4157-855D-8FD4A29377F5`와 드롭 메뉴 클래스 `4B9979FD-EB54-481C-85EA-058B2A5A658C`는 같은 DLL의 STA COM 서로게이트에 등록된다. 드롭은 폴더와 드라이브를 대상으로 한다.
- 로그인 작업 `SaettaKeyboardAgent`의 선언 기본값은 꺼짐이다. 이 계정에서 읽은 상태는 2로 [StartupTaskState.Enabled](https://learn.microsoft.com/en-us/uwp/api/windows.applicationmodel.startuptaskstate)에 해당한다. 별도 앱 설정 `StartWithWindows` 키의 부재로 비활성이라고 판정하지 않았다.
- Microsoft가 명시한 [desktop4 메뉴](https://learn.microsoft.com/en-us/uwp/schemas/appxpackage/uapmanifestschema/element-desktop4-fileexplorercontextmenus) 최소 버전은 Windows 10 1803이다. [desktop9 기존 메뉴](https://learn.microsoft.com/en-us/uwp/schemas/appxpackage/uapmanifestschema/element-desktop9-fileexplorerclassiccontextmenuhandler) 및 [desktop9 드롭 메뉴](https://learn.microsoft.com/en-us/uwp/schemas/appxpackage/uapmanifestschema/element-desktop9-fileexplorerclassicdragdropcontextmenuhandler)는 Windows 11 21H2부터로 기재돼 있다. 패키지 선언만으로 이 Windows 10 장치의 지원을 확정할 수 없다.

### 2. 키보드 붙여넣기

주소는 이 버전의 이미지 기준 상대 주소(RVA)다. 아래 명령 분석은 REA와 별도로 PE 가져오기 표와 x64 명령을 대조한 결과다.

1. `Saetta.exe`의 `0x255530`에서 에이전트 이름의 뮤텍스와 메시지 루프를 확인했다. `0x255714`, `0x2557eb`의 [SetWindowsHookExW](https://learn.microsoft.com/en-us/windows/win32/api/winuser/nf-winuser-setwindowshookexw)에는 13(`WH_KEYBOARD_LL`)과 동일한 콜백이 전달된다. 별도의 직접 호출 두 곳은 현재 스레드의 5(`WH_CBT`)다. 확인한 직접 호출 네 곳에 14(`WH_MOUSE_LL`)는 없다. 동적 호출까지 배제하지 않는다.
2. `0x24b470`에서 키보드 설정을 읽는다. 콜백 `0x24ae10`은 Ctrl과 V, 다른 보조 키, 탐색기·바탕 화면 후보, 포커스가 있는 셸 뷰를 검사한다. `CF_HDROP` 또는 `Shell IDList Array`를 검사하는 분기도 있다. 일반 처리로 넘기는 `CallNextHookEx`와 내부 창에 메시지를 전달하고 입력을 소비하는 경로를 구분할 수 있다.
3. 작업 창 프로시저 `0x2546b0`에서 이어지는 `0x2565d0`은 클립보드 일련번호를 읽기 전후로 확인한다. `0x16880`은 파일 목록과 `Preferred DropEffect`를 읽는다. `0x24c910`에는 직접 프로세스 실행 경로와 `saetta://` 프로토콜을 통한 대체 경로가 있다. 모든 실패가 자동으로 기본 붙여넣기로 돌아간다고 보장할 수 없다.
4. [저수준 키보드 콜백](https://learn.microsoft.com/en-us/windows/win32/winmsg/lowlevelkeyboardproc)은 시간 제한을 받는다. 현재 Blink Copy의 [무상주·비후킹 설계](../rust-win32-file-copy.md)와 같은 조건으로 이 기능을 도입할 수는 없다.

### 3. 드롭과 일반 붙여넣기

`Saetta.exe`의 `0x2560a0`에서 `KeyboardPaste` 값을 읽어 `0x255e90`으로 전달한다. 이 함수는 `HKCU\Software\Saetta`의 `explorerPaste` 값을 기록한다. DLL의 `0x2d0f0`은 같은 이름의 설정을 읽는다. 외부에서 일반 HKCU 키가 보이지 않았으므로 이 값 자체는 판정에 쓰지 않았다. 앱의 실제 설정은 Windows 앱 데이터 API로 확인했다.

DLL의 `0x225b0`에는 셸 항목과 `FileNameMapW`를 검사하는 코드가 있다. `0x22d40`에서 [GetMenuDefaultItem](https://learn.microsoft.com/en-us/windows/win32/api/winuser/nf-winuser-getmenudefaultitem) 호출 뒤 두 항목을 삽입한다. 기존 ID가 1 또는 2이고 `0x231a0`의 설정·환경·경로 검사를 통과하면 [SetMenuDefaultItem](https://learn.microsoft.com/en-us/windows/win32/api/winuser/nf-winuser-setmenudefaultitem)으로 새 항목 중 하나를 기본값으로 지정한다. `SaettaCopyHere`와 `SaettaMoveHere`도 확인했다. **이 값은 전달받은 메뉴에 적용된다.** 1과 2를 모든 셸에서 동일한 의미로 사용할 수 있는 공개 규약으로 간주하지 않는다.

[Microsoft의 셸 확장 설명](https://learn.microsoft.com/en-us/windows/win32/shell/handlers)은 오른쪽 버튼 드래그 메뉴를 설명한다. [QueryContextMenu](https://learn.microsoft.com/en-us/windows/win32/api/shobjidl_core/nf-shobjidl_core-icontextmenu-querycontextmenu)에는 기본 동작만 요청했을 때의 제약도 있다. [셸 데이터 전송](https://learn.microsoft.com/en-us/windows/win32/shell/dragdrop)이 데이터 객체를 공유한다고 해서 일반 붙여넣기가 언제나 드롭 메뉴 확장을 호출한다는 뜻은 아니다.

### 4. 이 PC의 실행 관찰과 미확인 범위

- 설치된 클래스의 별도 프로세스 COM 활성화에서 일반 메뉴의 `IExplorerCommand`와 드롭 클래스의 `IUnknown` 조회가 성공했다. 후자의 `IShellExtInit`·`IContextMenu` 조회는 `E_NOINTERFACE`였다. 별도 시험 프로세스에서 패키지 경로의 DLL 직접 로드는 접근 거부였다. 따라서 실제 메뉴의 변경 전후 ID를 측정하지 못했다. 이 결과를 실제 탐색기가 같은 인터페이스를 얻지 못한다는 증거로 쓰지 않는다.
- 프로젝트 아래 고유 폴더에서 4KiB 파일 하나의 셸 데이터 객체를 만들었다. 같은 볼륨의 새 폴더에 [IDropTarget](https://learn.microsoft.com/en-us/windows/win32/api/oleidl/nf-oleidl-idroptarget-drop)으로 Ctrl 복사만 허용해 `DragEnter → DragOver → Drop`을 호출했다. `S_OK`, 효과 1, 원본과 대상의 바이트 일치를 확인하고 시험 자료를 정리했다. 완료 후 1.2초 시점까지 새 Saetta 이력에 고유 이름이 없었다. 호출자는 시험 프로세스였다. 이력 부재만으로 처리 주체를 확정하지 않는다.
- 사용 중인 클립보드의 내용을 읽거나 덮어쓰지 않았다. 사용자 창의 Ctrl+V, 기본 메뉴·도구 모음 붙여넣기, 양쪽 버튼 드래그, 두 앱의 동시 자동 연동과 Windows 11은 실측하지 않았다.

## 첫 조사 당시 검토한 적용안

1. **현재 동작을 먼저 검증한다.** [현재 셸 메뉴](../../src/shell.rs)는 `NeverDefault`로 등록하는 명시적 명령이다. [클립보드 처리](../../src/clipboard.rs)는 파일 경로와 효과를 함께 읽는다. Saetta 설정을 유지한 상태에서 별도 계정의 메뉴 등록·해제와 여러 파일의 복사·이동, 대상 지정, 한 번만 실행되는지 확인한다.
2. **오른쪽 드래그로 복사·이동을 추가한다.** Rust로 작은 COM 확장을 별도로 만들고 [드롭 메뉴](https://learn.microsoft.com/en-us/windows/win32/shell/reg-shell-exts)를 통해 사용자가 고른 경우에만 실행한다. 전달받은 데이터 객체와 대상 폴더를 사용한다. 기존 클립보드를 읽어 드롭 항목을 추정하지 않는다. 검증과 전송은 Blink Copy 프로세스가 맡는다. Windows 10과 11의 등록 방법을 분리하고 기본 메뉴는 보존한다.
3. **기본 Ctrl+V 전환은 별도 설계 결정이다.** 현재는 원본 입력란의 Ctrl+V와 앱 내 Ctrl+Shift+V를 지원한다. 데스크톱 전체의 Ctrl+V를 [RegisterHotKey](https://learn.microsoft.com/en-us/windows/win32/api/winuser/nf-winuser-registerhotkey)로 선점하면 다른 앱의 붙여넣기와 충돌한다. 향후 상주 연동을 허용할 경우에도 자동 처리는 한 앱만 켠다. 전경 탭, 실제 폴더, 입력 포커스, 파일 형식, 일련번호를 판정할 수 없으면 작업을 인수하지 않는다. 인수 후에는 원래 붙여넣기를 다시 실행하지 않는다.
4. **검증 기준을 입력별로 나눈다.** Windows 10과 11에서 Saetta 켬·끔, Blink 명시 메뉴 켬·끔을 구분한다. 각각 고유한 새 원본과 빈 대상을 쓰고 Ctrl+V, 메뉴·도구 모음, 왼쪽·오른쪽 드래그를 따로 관찰한다. 프로세스·이력·최종 파일 개수와 내용, 이동 시 원본 상태를 대조한다. 주소창·이름 바꾸기·텍스트·압축 폴더·지원하지 않는 가상 항목은 기본 앱에 남아야 한다.

## 근거 구분

REA CLI 6.4.0으로 기존 분석의 SHA-256을 설치본과 재대조했다. `Saetta.winmd`의 설정 선언은 `ev_23e852b7be93…`, 새 네이티브 경계 분석은 `ev_2bcfa19d78d3…`, 새 셸 DLL 인벤토리는 `ev_233fa599da9d…`다. [전체 ID와 파일별 SHA-256](saetta-1.4.9-shell.json)에 기록했다. REA 네이티브 디컴파일러 미연결로 함수 본문은 별도 x64 디코더 iced-x86 1.21.0으로 제한된 경로만 판독했다. 분석 도구는 프로젝트의 `target/rea/shell-tools`에만 두었다. 패키지 선언, 언어 리소스, 프로세스, 설정, COM 조회, 셸 복사 관찰은 REA 출력과 구별했다.
