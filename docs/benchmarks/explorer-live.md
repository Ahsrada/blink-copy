# Windows 10 탐색기 연동 실기 검증

2026-12-19 · [측정값과 해시](explorer-live.json) · [설치본 정적 분석](saetta-1.4.9-shell.md) · [현재 제품 동작](../explorer-integration.md)

> [후속 셸 복사 시험](ifileoperation-copy.md)에서 단일 파일의 Ctrl+Z, 보호 핸들, 기본 데이터와 보조 스트림 검증, 콜백의 적용 범위를 확인했다. 아래 내용은 첫 실기 검증 당시의 기록이다.

**Windows 기본 Ctrl+Z를 지키려면 Blink Copy가 키를 가로채지 않는 편이 안전하다.** Saetta와 Windows 작업을 섞었을 때 취소 순서가 달랐다. 현재 Blink Copy 엔진으로 복사한 직후에는 이전 탐색기 작업이 취소됐다. 따라서 기본 붙여넣기를 Blink로 전환하기 전에 실행 취소를 어떻게 처리할지 결정해야 한다.

## 1. 어떤 입력이 Saetta에 기록되는가

Windows 10 Enterprise 22H2 x64 빌드 19045.6456, explorer.exe 10.0.19041.4522, Saetta 1.4.9.0 x64에서 확인했다. 실제 탐색기 창에 자동화 입력을 보냈다. D 드라이브의 NTFS 볼륨에서 경로마다 고유한 64 KiB 파일 하나와 빈 대상 폴더를 사용했다. 연동을 끈 상태와 켠 상태에서 각 경로를 한 번씩 시험했다. 속도 측정에는 쓰지 않았다.

아래 숫자는 작업 직후 새로 추가된 Saetta 이력 중 시험 폴더와 파일명이 모두 맞는 행의 수다. 메뉴 시험은 Windows의 **붙여넣기**를 골랐다.

| 입력 | 연동 꺼짐 | 연동 켜짐 | 디스크에서 확인한 결과 |
|---|---:|---:|---|
| Ctrl+C → 대상 파일 목록에서 Ctrl+V | 0 | 1 | 복사 |
| Ctrl+X → 대상 파일 목록에서 Ctrl+V | 0 | 1 | 이동 |
| Ctrl+C → 대상 폴더 자체의 우클릭 메뉴 | 0 | 0 | 복사 |
| Ctrl+C → 빈 대상 폴더 배경 메뉴(Shift+F10) | 0 | 0 | 복사 |
| Ctrl+C → 홈 리본의 붙여넣기 버튼 | 0 | 0 | 복사 |
| 파일 행에서 같은 볼륨의 폴더 행으로 왼쪽 드래그 | 0 | 0 | 이동 |

12건 모두 대상 파일의 SHA-256이 원본과 같았다. 복사 8건은 원본도 일치했고 이동 4건은 원래 위치에서 사라졌다. 켜짐 상태의 Ctrl+C/V에서는 새 Saetta 및 SaettaCopy 프로세스도 관측했다. 두 이력은 각각 파일 1개, 65,536바이트, 오류 0건이었다. 이력이 없는 경로는 처리 주체를 단정할 수 없다.

오른쪽 버튼을 누른 채 끄는 입력은 시험 도구가 지원하지 않아 직접 재현하지 못했다. 폴더 우클릭 붙여넣기와 구분한다. [드래그 메뉴 확장](https://learn.microsoft.com/en-us/windows/win32/shell/handlers)은 오른쪽 드래그에 명령을 추가한다. Saetta가 선언한 [패키지의 기존 드래그 메뉴 확장](https://learn.microsoft.com/en-us/uwp/schemas/appxpackage/uapmanifestschema/element-desktop9-fileexplorerclassicdragdropcontextmenuhandler)의 문서상 최소 버전은 Windows 11 21H2다. 다른 볼륨, Windows 11, 여러 파일, 물리 마우스 드래그로 결과를 일반화하지 않는다.

시험 전후 **Saetta로 붙여넣기 및 끌기**와 Delete 연동은 꺼짐, 로그인 작업 상태는 0, Saetta 및 SaettaCopy 프로세스는 0개였다. 꺼짐 상태에서도 기존 Saetta 메뉴와 `dllhost.exe`에 로드된 셸 DLL은 남았다. 자동 연동 스위치와 메뉴 설치 상태는 따로 봐야 한다. 시험용 탐색기 창을 닫고 두 작업 폴더에서 내용이 확인된 파일 22개와 빈 폴더를 정리했다. 클립보드는 시험 파일로 교체했고 Windows 실행 취소·다시 실행 이력과 Saetta의 시험 이력은 원복하지 않았다.

## 2. 단일 Rust EXE가 확인할 수 있는 범위

[explorer_probe](https://github.com/Ahsrada/blink-copy/blob/693676d/examples/explorer_probe.rs)는 Windows의 COM 클라이언트로 실행된다. 별도 DLL, COM 서버 등록, 메뉴, 상주 프로세스 없이 `IShellWindows → IShellBrowser → IFolderView`로 현재 폴더를 조회했다. 전경 창과 포커스를 조회 전후에 대조하고 파일 목록의 포커스가 한 뷰에만 속하는지 검사했다. 경로와 클립보드 내용은 출력하지 않는다.

| 탐색기 2개가 열린 상황 | 지정한 폴더와 일치하는 뷰 | 포커스를 인정한 뷰 | 대상 후보 |
|---|---:|---:|---|
| 시험 폴더의 파일 목록 | 1 | 1 | 예 |
| 같은 폴더에서 Ctrl+L로 주소창 편집 | 1 | 0 | 아니요 |
| 파일 목록에 포커스를 둔 채 다른 폴더를 지정 | 0 | 1 | 아니요 |

이 결과는 **실행된 EXE가 대상을 찾는 단계**까지다. Ctrl+V로 EXE가 저절로 실행되지는 않는다. 포커스가 같은 상태에서도 탐색 경로가 바뀔 수 있다. 실제 인수 시에는 대상 폴더의 동일성, 클립보드 일련번호와 파일 형식, 복사·이동 의도를 다시 확인해야 한다. 판정이 모호하면 Windows에 맡기고, 한 번 쓰기를 시작한 뒤에는 Windows로 재실행하지 않는다.

[drop_probe](https://github.com/Ahsrada/blink-copy/blob/693676d/examples/drop_probe.rs)는 자체 비표시 창 하나에 서로 다른 두 폴더의 `IDropTarget`을 차례로 등록했다. 첫 등록은 성공했고 두 번째는 `DRAGDROP_E_ALREADYREGISTERED`(`0x80040101`)였다. 기존 등록을 해제한 뒤 재등록은 성공했다. 마지막 해제 후 창을 파괴했다. [RegisterDragDrop 사양](https://learn.microsoft.com/en-us/windows/win32/api/ole2/nf-ole2-registerdragdrop)과 일치한다. 탐색기 창의 등록은 건드리지 않았다.

기존 드롭 대상 위에 하나를 추가 등록하는 방식은 쓸 수 없다. 레지스트리의 정적 명령만으로 기본 붙여넣기와 좌우 드래그를 일괄 전환하거나, 상주 EXE 하나로 모든 입력을 안전하게 처리할 수 있다는 근거도 얻지 못했다. Blink의 전역 키보드 훅, 입력 차단, 기본값 변경은 시험하지 않았다.

## 3. Ctrl+Z가 어느 작업을 되돌리는가

### Saetta 이동 → Windows 셸 이동

1. 연동을 켜고 Ctrl+X/V로 A를 이동했다. Saetta의 `undo.txt`에서 A의 시험 이름을 확인했다. 탐색기 메뉴에는 앞선 작업의 **복사 취소**가 남았다.
2. 별도 Rust 프로세스에서 [IFileOperation의 FOFX_ADDUNDORECORD](https://learn.microsoft.com/en-us/windows/win32/api/shobjidl_core/nf-shobjidl_core-ifileoperation-setoperationflags)를 지정하고 B를 실제로 이동했다. 프로세스 종료 후 탐색기 메뉴가 **이동 취소**로 바뀌었다.
3. A의 대상 폴더에서 Ctrl+Z를 한 번 눌렀다. A가 원래 위치로 돌아왔고 SHA-256이 같았다. 더 최근에 이동한 B는 대상에 그대로 있었고 파일 ID와 내용도 같았다.
4. Saetta 연동을 끄고 같은 탐색기 창에서 Ctrl+Z를 한 번 더 눌렀다. B가 원본 위치로 돌아왔고 바이트와 NTFS 파일 ID가 처음과 같았다.

이 조건에서는 Saetta가 자체 작업을 먼저 취소했다. 두 프로그램의 기록을 하나의 시간순 목록으로 취급하면 사용자가 예상한 것과 다른 파일을 되돌릴 수 있다.

[REA 6.4.0 분석 기록](saetta-1.4.9-shell.json)의 설치 파일 5개를 현재 SHA-256과 재대조했다. 설정 메타데이터 근거는 `ev_23e852b7be93…`, 네이티브 경계는 `ev_2bcfa19d78d3…`다. REA 네이티브 디컴파일러가 연결되지 않아 아래 부분은 별도 iced-x86 1.21.0으로 확인했다. 주소는 동일 버전 Saetta.exe의 RVA다.

- `0x24af21`에서 Z 키 값(`0x5a`)을 비교하고 이어서 보조 키를 확인한다. 작업 창 처리 중 `0x2549cd → 0x24f550`, `0x24f709 → 0x24e930`, `0x24e976 → 0x23f9c0` 호출을 확인했다.
- `0x23fa61`과 `0x23ff5c`는 각각 기록을 읽지 못한 경우와 현재 폴더에서 되돌릴 Saetta 작업이 없는 경우에 Explorer Ctrl+Z로 넘긴다는 문자열을 참조한다. `0x24c2fb`에는 `SendInput` 호출이 있다. 이 정적 단서만으로 모든 분기의 실제 실행을 단정하지 않는다.

### 탐색기 이동 → Blink Copy 복사

Saetta를 끈 채 탐색기에서 C를 잘라내어 붙여넣고 **이동 취소**를 확인했다. 같은 사용자 세션에서 현재 릴리스의 `blink-copy.exe copy --verify`로 다른 파일 D를 새 폴더에 복사했다. 복사본의 SHA-256은 일치했고 탐색기 메뉴는 여전히 **이동 취소**였다. Ctrl+Z 한 번으로 C가 원래 위치로 돌아왔다. D의 원본과 복사본은 모두 그대로였고 해시도 일치했다.

### 마지막 이름 변경만 Windows에 맡길 수 있는가

[undo_probe](../../examples/undo_probe.rs)와 [작업별 콜백](../../examples/undo_probe/sink.rs)으로 확인했다. 기본 모드는 취소 기록을 요청한 객체를 큐 등록 후 실행 없이 해제한다. 이어서 별도 객체로 기록 플래그 없이 실제 작업을 수행한다.

| 실제 요청 | 결과 |
|---|---|
| 원본 → 대상 `CopyItem` | `PostCopyItem`, 새 파일 ID, 내용 일치, 원본 유지 |
| [Blink 임시 파일 보호 조건](../../src/win32.rs)으로 핸들을 유지한 채 `MoveItem` | `0x80270027` 원본 공유 위반. 임시 파일의 내용과 ID 유지, 최종 파일 없음 |
| 같은 임시 파일의 보호 핸들을 닫은 뒤 `MoveItem` | `PostMoveItem`, 같은 파일 ID로 최종 이름에 반영 |

공유 위반 때 `GetAnyOperationsAborted`는 거짓이었다. `PerformOperations`와 항목 콜백의 HRESULT도 확인해야 한다. 보호 핸들을 닫으면 교체 방지 조건이 달라지고, 셸이 보는 작업은 임시 파일의 이동이다. 이 방법은 사용자의 복사 의미와 기존 보호 조건을 함께 유지하지 못한다. 기본 모드에서 셸 복사와 임시 파일 이동의 Ctrl+Z는 실행하지 않았다.

## 적용 판단

- Windows 기본 모드는 입력과 취소를 그대로 탐색기에 맡긴다. 자동 연동이 꺼졌을 때 Blink가 상주하거나 메뉴를 추가할 이유가 없다.
- 기본 Ctrl+Z가 필수라면 사용자 요청 전체를 셸에 위임하는 방법부터 별도로 검증한다. 이번에 실제 취소까지 확인한 작업은 같은 볼륨의 이동이다. 셸 복사, 충돌·부분 실패, 다른 볼륨, 기존 검증·원본 보호와의 동등성은 남아 있다.
- 현재 엔진을 유지하는 경로에서는 전역 Ctrl+Z를 가로채지 않는다. 자체 기록으로 Windows의 다른 작업과 정확히 섞인 순서를 보장할 수 없으므로 기본 붙여넣기 자동 전환은 보류한다.

### 재현

`explorer_probe`와 `drop_probe`는 저장소에서 제거했다. 커밋 `693676d`의 프로젝트 루트에서 다음 명령으로 세 예제를 빌드할 수 있다. 배포 EXE와 별개이며 추가 의존성은 없다.

```powershell
.\rust.cmd cargo build --frozen --example explorer_probe --example drop_probe --example undo_probe
.\target\debug\examples\drop_probe.exe
.\target\debug\examples\undo_probe.exe
```

`explorer_probe.exe [기존 시험 폴더 절대 경로]`는 조회 순간의 전경 창을 읽는다. 터미널이 전경이면 파일 목록을 인식하지 않는다. 같은 로그인 세션에서 지연 실행을 예약하고 시험 폴더의 파일 목록과 주소창에 각각 포커스를 둔다.

`undo_probe.exe --record-move`는 Windows 실행 취소 기록을 실제로 변경하며 `target\undo-…`에 시험 파일을 남긴다. 자동으로 키를 보내지 않는다. 재현 시 별도 시험 세션에서 출력된 파일명, ID와 최신 이동을 먼저 확인한다. 다른 작업이 끼어들었다면 Ctrl+Z를 보내지 않는다.
