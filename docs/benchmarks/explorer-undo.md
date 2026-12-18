# 탐색기에서 복사와 이동을 한 작업씩 취소할 수 있는가

2026-12-19 · [실측 로그 발췌](explorer-undo.json) · [단일 복사](ifileoperation-copy.md) · [단일 이동과 작업 순서](explorer-live.md#3-ctrlz가-어느-작업을-되돌리는가)

**Windows 셸에 실제 복사와 이동을 맡기면 가능하다.** Windows 10의 격리된 탐색기에서 파일 두 개씩 묶은 복사와 이동이 Ctrl+Z 두 번으로 역순 취소됐고 Ctrl+Y 두 번으로 재실행됐다. **이미 Blink 엔진으로 끝낸 작업을 사후 등록하는 공개 API는 확인되지 않았다.** 0.1.2부터는 탐색기에서 같은 볼륨 안의 이동을 Windows에 맡긴다. Blink 엔진이 직접 처리한 작업은 여전히 탐색기에서 취소할 수 없다.

## 기록을 만드는 지점

- Blink가 [탐색기 요청을 받은 뒤](../../src/drop_handler.rs) 사용자 요청 한 건마다 [IFileOperation](https://learn.microsoft.com/en-us/windows/win32/api/shobjidl_core/nn-shobjidl_core-ifileoperation) 객체 하나를 만들고 [FOFX_ADDUNDORECORD](https://learn.microsoft.com/en-us/windows/win32/api/shobjidl_core/nf-shobjidl_core-ifileoperation-setoperationflags)를 켜는 방식이다. 사용자 원본과 실제 대상 폴더를 지정해 각 파일을 `CopyItem` 또는 `MoveItem`으로 큐에 넣고 [PerformOperations](https://learn.microsoft.com/en-us/windows/win32/api/shobjidl_core/nf-shobjidl_core-ifileoperation-performoperations)를 한 번 호출한다. 여기까지는 별도 Rust 시험 EXE로 검증했다. 제품의 탐색기 확장과 연결한 상태는 시험하지 않았다.
- [현재 Blink의 변경 통지](../../src/gui/changes.rs)는 [SHChangeNotify](https://learn.microsoft.com/en-us/windows/win32/api/shlobj_core/nf-shlobj_core-shchangenotify)로 탐색기에 갱신을 요청한다. 앞선 대조 시험에서 Blink 복사 이후 Ctrl+Z는 앞서 실행한 Windows 이동을 취소했다. 이미 처리한 요청을 큐에 넣고 실행 없이 해제해도 파일 작업이 일어나지 않는다.
- [Blink의 임시 파일](../../src/transfer/staged.rs)을 최종 이름으로 옮기는 단계만 셸에 맡기면 셸에 요청한 이동의 원래 위치는 임시 경로다. 사용자 원본의 복사·이동 이력을 올바르게 나타내지 못한다. 보호 핸들을 유지한 셸 이동은 공유 위반으로 실패했다.

## 일괄 취소와 다시 실행

[Windows Sandbox](https://learn.microsoft.com/en-us/windows/security/application-security/application-isolation/windows-sandbox/windows-sandbox-configure-using-wsb-file)의 탐색기 10.0.19041.6159에서 시험했다. 네트워크와 클립보드 공유를 끄고 실행 파일과 시험 스크립트는 읽기 전용으로 연결했다. 별도 출력 폴더에는 로그만 기록했다. 모든 시험 파일은 게스트의 임시 폴더에 만들었다. 호스트 탐색기에는 키를 보내지 않았다.

[시험 프로그램](../../examples/undo_probe/history.rs)은 `from`에 고유한 파일 네 개를 만들었다. 두 파일은 원본 쓰기·삭제를 막고 복사한 후 대조했고, 다른 두 파일은 보호 핸들 없이 같은 볼륨에서 이동했다. 두 요청 모두 플래그는 `0x20900604`이고, 각각 두 개의 항목 완료 콜백을 확인했다. 작업 객체와 개별 파일 핸들을 해제한 후 게스트 스크립트가 매번 대상 경로와 전경 창을 확인하고 실제 탐색기에 단축키를 한 번씩 보냈다. 시험 EXE는 검사하기 위해 대기했다.

| 단계 | 원본 폴더 | 대상 폴더 | 관측한 변화 |
|---|---:|---:|---|
| 초기 상태 | 4 | 0 | 복사용 2개, 이동용 2개 |
| 복사 | 4 | 2 | 별도 ID의 복사본 2개 생성 |
| 이동 | 2 | 4 | 이동 파일의 ID 유지 |
| Ctrl+Z | 4 | 2 | 이동한 2개가 처음 위치로 복귀 |
| Ctrl+Z | 4 | 0 | 복사본 2개 제거, 원본 유지 |
| Ctrl+Y | 4 | 2 | 복사본 2개 재생성 |
| Ctrl+Y | 2 | 4 | 이동 파일 2개가 다시 대상으로 이동 |

각 단계에서 폴더별 개수와 이름, 원본 및 이동 파일의 NTFS 파일 인덱스, 본문과 `:blink-note` 데이터 스트림을 확인했다. 복사본은 원본과 다른 ID여야 하며 다시 생성된 복사본이 이전 복사본과 같은 ID일 필요는 없다. 복사본이 있는 단계마다 [Blink의 검증기](../../src/verify.rs)로 두 파일의 스트림을 원본과 대조했다. 로그의 `undo_invoked: false`는 셸 호출 직후 시험 EXE가 직접 취소를 실행하지 않았다는 뜻이다. 이후 키 입력과 결과는 `Guest Explorer key` 뒤에 있다.

## 완료 뒤 파일이 바뀌는 경우

각각 새 게스트에서 같은 두 작업을 실행했다. 복사 시험은 이동 취소를 먼저 완료했다. 취소할 쌍의 A는 제자리에서 첫 바이트만 바꿨고, B는 다른 위치에 보관한 뒤 같은 이름으로 새 파일을 만들었다. A와 새 B 모두 기존과 같은 44바이트였다. 준비 단계는 .NET 파일 I/O로 수행해 셸 기록을 만들지 않았다.

| 실제 탐색기 조작 | 수정된 A | 같은 이름의 새 B |
|---|---|---|
| 복사 취소 | 대상에서 사라짐 | 대상에서 사라짐 |
| 이동 취소 | 수정한 내용 그대로 원래 경로로 이동 | 교체 파일이 원래 경로로 이동 |

두 경우 모두 별도 승인 입력 없이 작업이 진행됐다. 따로 보관한 기존 B는 남았다. 복사 취소 이후 휴지통이나 다른 위치에서 복원할 수 있는지는 확인하지 않았다. 이 Windows 빌드에서는 취소 대상의 ID와 내용이 최초 결과물과 일치한다는 보장을 둘 수 없다.

## 이동할 때 원본 보호

호스트 Windows 10 19045, 탐색기 10.0.19041.4522, D 드라이브 NTFS에서 [세 가지 잠금 조건](../../examples/undo_probe/move_safety.rs)을 비교했다. 셸 플래그 `0x00900604`는 취소 기록을 요청하지 않는다. 별도의 핸들로 쓰기와 삭제 권한을 요청하고 즉시 닫았다. 이 권한 검사로 실제 변경이나 삭제를 수행하지 않았다.

| 조건 | 본문 및 ADS 쓰기 | 삭제 권한 요청 | 셸 이동 |
|---|---|---|---|
| [Blink 이동 핸들](../../src/transfer/fsops.rs)과 같은 접근·공유 모드에 ADS 보호 추가 | 거부 | 거부 | 공유 위반 `0x80270027` |
| 읽기와 [삭제 공유](https://learn.microsoft.com/en-us/windows/win32/api/fileapi/nf-fileapi-createfilew)를 허용하고 ADS 보호 | 거부 | 허용 | 성공 |
| 잠금 없음 | 허용 | 허용 | 성공 |

실패한 파일은 원래 위치에 남았고 성공한 파일은 대상으로 옮겨졌다. 모두 ID, 본문과 ADS가 보존됐다. 이동 성공 시 전체 호출은 `S_OK`, 항목 결과는 `0x00270008`(`COPYENGINE_S_DONT_PROCESS_CHILDREN`)이었다. 실패한 경우에도 중단 플래그는 거짓이었다. 항목 결과, 호출 결과, 중단 여부와 실제 파일 상태를 함께 확인했다.

## 적용 판단

Windows 기본 취소 방식은 사용자가 명시적으로 고를 수 있는 셸 위임 경로에 적합하다. 이때 Blink의 자체 복사 엔진 성능, 최종 파일 공개 전 검증, 교체 전 보호와 동일한 동작을 보장할 수 없다. 특히 앱이 종료된 뒤 Windows가 수행하는 취소에 Blink가 매번 원본과 결과물의 ID를 대조한다고 가정할 수 없다.

기본 경로의 보호 조건을 유지하려면 Blink가 별도로 작업 기록을 저장하고 직접 취소할 때 파일 ID와 내용, 복귀 경로의 충돌을 검사해야 한다. 이 기록만으로 탐색기 Ctrl+Z에 통합되지는 않는다. 다른 작업과 순서가 섞일 수 있으므로 전역 단축키 가로채기는 피한다. 폴더 병합, 덮어쓰기 복구, 부분 실패, 다른 볼륨 이동, Windows 11은 이번 결과의 범위 밖이다.

## 재현

아래 두 명령행 시험은 프로젝트 `target\undo-…` 안에 새 파일을 만들고 결과를 보존한다. Windows 실행 취소 기록은 요청하지 않는다.

```powershell
.\rust.cmd cargo build --frozen --release --example undo_probe --target-dir target\shell-build
.\target\shell-build\release\examples\undo_probe.exe --move-safety
.\target\shell-build\release\examples\undo_probe.exe --batch
```

실제 실행 취소를 확인하는 `undo_probe.exe --history`는 **격리된 게스트에서만** 실행한다. 호스트의 프로젝트 폴더가 없는 환경에서는 게스트 임시 폴더에 시험 파일이 생긴다. 출력된 `to` 폴더를 탐색기에서 열고 `y`를 입력한다. 작업 완료 후 표의 단축키를 한 번씩 누르고 매번 시험 도구에서 Enter를 눌러 검사한다. 검사가 실패하거나 다른 작업이 섞이면 더 이상 키를 보내지 않는다. 파일을 수정·교체하는 시험은 별도 게스트에서 해당 취소 직전에만 변경하고, 취소 후 경로와 내용을 독립적으로 기록한 뒤 `q`로 종료한다.
