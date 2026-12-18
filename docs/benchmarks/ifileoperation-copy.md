# IFileOperation 복사와 탐색기 Ctrl+Z 검증

2026-12-19 · Windows 10 Enterprise 22H2 x64 19045.6456 · 탐색기 10.0.19041.4522 · D 드라이브 NTFS

[원자료](ifileoperation-copy.json) · [검증 프로그램](../../examples/undo_probe.rs) · [앞선 탐색기 실기 검증](explorer-live.md)

후속 시험에서 [여러 파일의 일괄 취소와 다시 실행, 완료 후 수정·교체된 파일의 처리](explorer-undo.md)를 확인했다.

**셸에 직접 맡긴 복사는 탐색기 Ctrl+Z로 취소됐다.** 같은 복사에 Blink의 검증기를 사용할 수 있지만 최종 경로에 결과가 나타나는 시점이 다르다. 현행 엔진의 반영 전 보호를 유지하려면 직접 복사를 일괄 교체해서는 안 된다. 또 셸에 복사를 요청하는 API만으로 탐색기가 시작하는 일반 파일 복사를 넘겨받을 수는 없었다.

## 1. 실제 복사 취소

Saetta 에이전트가 없는 상태에서 탐색기와 같은 사용자 세션의 별도 Rust EXE로 실행했다. 원본과 빈 대상 폴더를 전용 디렉터리에 만들고 원본의 기본 데이터와 NTFS 보조 데이터 스트림(ADS) `:blink-note`를 준비했다.

1. 원본을 읽기 공유로 고정하고 기존 보조 스트림도 보호했다. [CopyItem](https://learn.microsoft.com/en-us/windows/win32/api/shobjidl_core/nf-shobjidl_core-ifileoperation-copyitem)에 원본과 대상 폴더를 지정하고 [FOFX_ADDUNDORECORD](https://learn.microsoft.com/en-us/windows/win32/api/shobjidl_core/nf-shobjidl_core-ifileoperation-setoperationflags)를 포함한 `0x20900604`로 `PerformOperations`를 실행했다.
2. 복사와 항목 콜백이 모두 성공했다. 원본과 복사본의 파일 ID가 달랐으며 [Blink의 verify_file](../../src/verify.rs)이 두 스트림 검증을 통과했다. EXE가 종료된 뒤 양쪽 파일과 ADS의 SHA-256을 별도로 대조했다.
3. 실제 탐색기의 대상 폴더에서 **복사 취소**를 확인하고 Ctrl+Z를 한 번 보냈다. 대상 폴더가 비었고 **복사 다시 실행**이 표시됐다. 원본 파일의 ID와 두 스트림의 내용이 그대로였다. Ctrl+Y는 실행하지 않았다.

| 관측값 | Ctrl+Z 직전 | Ctrl+Z 직후 |
|---|---|---|
| 원본 NTFS 파일 ID | `003D000000178918` | 동일 |
| 원본 기본 데이터 524,304바이트와 ADS 34바이트 | 생성한 값과 각각 일치 | ID, 내용과 두 SHA-256 모두 동일 |
| 대상 | `003D000000178919`, 두 스트림 일치 | 파일 없음 |

같은 원본을 현재 Blink Copy의 `copy --verify`로 별도 폴더에 복사했다. 두 엔진 모두 기본 데이터와 ADS의 SHA-256, 수정 시각은 원본과 일치했다. 생성 시각은 Blink가 보존했고 이 셸 복사본은 원본과 달랐다. 한 파일을 빈 폴더로 복사한 결과다. 덮어쓰기, 여러 파일의 일괄 취소, 복사 후 수정한 파일, 다른 볼륨 및 Windows 11은 이 결과에 포함하지 않는다.

## 2. 보호 핸들과 검증 시점

[안전성 시험](../../examples/undo_probe/safety.rs)은 실행 취소 이력을 요청하지 않고 수행했다. 64 KiB 파일과 16바이트 ADS를 새로 만들었다. 실제 제품의 [검증기](../../src/verify.rs)는 스트림 이름과 크기, 모든 바이트와 파일 끝, 마지막 스트림 목록까지 대조한다. 아래 오류는 시험 전용 복사본에서 만들었다.

| 시험 | 관측 결과 |
|---|---|
| 보호한 원본에 쓰기·삭제 권한으로 열기 시도 | 공유 위반으로 모두 거부됐다. 보호 상태에서 셸 복사와 검증은 성공했다. |
| 검증 핸들을 유지한 채 기본 데이터와 ADS에 쓰기 시도 | 두 요청 모두 거부됐다. |
| 핸들을 놓고 기본 데이터와 ADS에서 각각 같은 길이로 1바이트 변경 | 두 번 모두 검증기가 불일치를 검출했다. 각 시험에서 최종 파일이 남아 있었다. 복구 후 다시 검증했다. |
| 같은 이름의 보호된 기존 파일에 `FOF_RENAMEONCOLLISION` 지정 | 기존 내용과 ID를 보존하고 `final - 복사본.bin`을 새로 만들었다. 이 옵션은 기존 파일을 교체하지 않고 다른 이름을 고른다. |

[현행 반영 단계](../../src/transfer/staged.rs)는 검증 옵션이 켜져 있으면 고유 임시 파일에서 검증을 마치고 핸들을 유지한 채 최종 이름으로 바꾼다. [교체 단계](../../src/transfer/fsops.rs)는 승인된 파일의 ID와 스트림을 확인하고 백업 및 복구를 시도한다. 셸의 새 이름 선택만으로는 이 교체 절차를 검증할 수 없다. [기존 보호 핸들을 유지한 채 셸에 마지막 이동만 맡기는 시험](explorer-live.md)도 다시 수행했고 `0x80270027` 공유 위반을 재현했다.

## 3. 키 입력 대신 복사 시작 지점에서 개입할 수 있는가

셸 복사 요청을 직접 구성할 때는 `CopyItem`이 원본과 대상을 큐에 넣고 `PerformOperations`가 실행한다. [PreCopyItem](https://learn.microsoft.com/en-us/windows/win32/api/shobjidl_core/nf-shobjidl_core-ifileoperationprogresssink-precopyitem)이 항목 실행 직전에, [PostCopyItem](https://learn.microsoft.com/en-us/windows/win32/api/shobjidl_core/nf-shobjidl_core-ifileoperationprogresssink-postcopyitem)이 항목 처리 뒤에 호출된다. 이 두 콜백은 [Advise](https://learn.microsoft.com/en-us/windows/win32/api/shobjidl_core/nf-shobjidl_core-ifileoperation-advise)로 연결한 작업이나 개별 요청에 적용된다.

[콜백 대조 시험](../../examples/undo_probe/callbacks.rs)에서 같은 프로세스에 서로 다른 `IFileOperation` 객체 A와 B를 만들었다. A에만 콜백을 연결했다. 두 파일을 같은 순서로 요청하고, 거부하는 경우에는 첫 항목에서 `E_ABORT`를 반환했다.

| 실행 조건 | 첫 파일 | 두 번째 파일 | 결과 |
|---|---|---|---|
| A가 구독 중일 때 B로 복사 | 생성 | 생성 | A의 콜백 0건 |
| A에서 복사 직전 거부 | 없음 | 없음 | `PerformOperations`와 항목 결과 모두 `0x80004004` |
| A에서 복사 직후 거부 | 이미 최종 이름으로 존재, 반환 후에도 유지 | 없음 | 항목 복사는 성공, `PerformOperations`는 `0x80004004` |

두 실패 모두 `GetAnyOperationsAborted`는 거짓이었다. 전체 호출 결과와 각 항목 결과, 실제 파일을 함께 확인해야 한다. 사후 거부로 뒤의 작업은 멈출 수 있어도 이미 공개된 첫 파일은 자동 복구되지 않았다. 콜백 시험은 `0x00900604`를 사용했다. 여기에는 `FOFX_NOCOPYHOOKS`가 포함돼 있으므로 설치된 외부 폴더 훅의 호출 여부는 판정 대상이 아니다.

### 탐색기 전체에 적용할 때의 한계

| 공개 접점 | 가능한 범위 |
|---|---|
| [클립보드 변경 통지](https://learn.microsoft.com/en-us/windows/win32/api/winuser/nf-winuser-addclipboardformatlistener) | 파일을 복사 대상으로 선택하면서 클립보드가 바뀐 것을 감지한다. 어느 폴더로 몇 번 붙여넣을지는 정해지지 않았다. |
| [폴더 복사 훅](https://learn.microsoft.com/en-us/windows/win32/shell/how-to-create-copy-hook-handlers) | 폴더와 프린터 작업의 허용·거부를 담당한다. 일반 파일의 전송을 다른 엔진에 넘기거나 완료를 알리는 계약은 없다. |
| [폴더의 IDropTarget](https://learn.microsoft.com/en-us/windows/win32/api/shobjidl_core/nf-shobjidl_core-ishellfolder-createviewobject) 및 [전송 인터페이스](https://learn.microsoft.com/en-us/windows/win32/api/shobjidl_core/nf-shobjidl_core-ishellitem-bindtohandler) | Blink가 제공하는 대상 창이나 자체 셸 폴더에서는 개입할 수 있다. 일반 폴더 전체의 기본 처리기를 교체하는 등록점은 확인하지 못했다. |
| [Windows 11 22H2의 복사 의도 감지](https://learn.microsoft.com/en-us/windows-hardware/drivers/ifs/km-file-copy) | 커널 필터가 파일 I/O의 복사 의도를 감지하는 기능이다. 일반 데스크톱 EXE가 탐색기의 사용자 요청과 취소 이력을 넘겨받는 인터페이스는 아니다. |

**적용 판단** — 키를 가로채지 않고 새 메뉴도 만들지 않는 조건에서 Blink가 확실히 인수할 수 있는 지점은 자체 창이나 직접 제공하는 대상이다. 일반 탐색기의 붙여넣기, 리본 명령, 드롭을 일괄 인수하는 지원된 방법은 이번에 확인하지 못했다. Windows 기본 취소가 필요한 경로는 탐색기에 그대로 맡기고, Blink의 검증 복사는 기존 보호 절차를 유지한다. 제품 설정과 탐색기 등록은 변경하지 않았다.

## 재현

```powershell
.\rust.cmd cargo build --frozen --example undo_probe
.\target\debug\examples\undo_probe.exe --safety
```

`--safety`는 고유 폴더에서만 실행하고 성공하면 시험 자료를 정리한다. 기본 모드는 이전의 보호 핸들과 셸 이동 시험이다.

`--record-copy`는 별도의 수동 시험이다. 실행하면 현재 로그인 세션의 Windows 실행 취소 기록이 바뀌며 `target\undo-…`에 원본과 복사본이 남는다. 프로그램은 키를 보내지 않는다. 시험 세션에서 출력한 파일명·ID와 양쪽 데이터를 대조하고, 마지막 작업이 방금 만든 복사인지 확인한 후에만 대상 폴더에서 Ctrl+Z를 한 번 누른다. 다른 작업이 섞였거나 대상을 확인할 수 없으면 중단한다. 원자료의 `undo_invoked`와 `undo_tested`는 EXE 종료 전 상태이며 탐색기 조작 결과는 `explorer_after_exit`에 따로 기록했다.
