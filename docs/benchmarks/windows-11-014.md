# Windows 11 첫 검증

2026-12-19에 0.1.4를 시험했다. **자동 시험, 탐색기의 같은 볼륨 복사와 연동 해제는 통과했다.** 이 PC는 Windows 11 Home이라 Windows Sandbox가 없다.

| 환경 | 값 |
| --- | --- |
| 커밋 | `c2781c1bb29495246cac3c4af0477ecea6689fb3` |
| 호스트 | Windows 11 Home x64 26H2, 빌드 26300.10253, 탐색기 파일 버전 10.0.26100.10068 |
| Rust | 1.100.1, `x86_64-pc-windows-gnu` |
| 볼륨 | NVMe SSD의 NTFS `C:` 하나. 문자가 할당된 다른 볼륨 없음 |
| 화면 | 모니터 1대, 144 DPI(150%) |
| 다른 드래그 확장 | 7-Zip. Saetta와 Blink Copy 등록 없음 |
| EXE SHA-256 | `CB4E1DB1765DFEA01A7596E158E29DCB08986FE57F0A0A16DF8DA23E4D15B6BA` |
| DLL SHA-256 | `A8E634BB444BEAAF7745FEF9B4C6EEBA503626D4F7E3CE99CD6492B6BF9F3D72` |

## 결과

| 시험 | 판정 |
| --- | --- |
| 릴리스 전체 대상 | 187건 통과, 실패 0건, 9건 제외. 제외 조건은 [개발 문서](../development.md#빌드와-자동-시험)와 같다. 디버그 빌드는 실행하지 않았다. |
| `test-explorer.ps1 -Suite Routes -PrepareOnly` | 빌드와 WSB 구성 확인 통과. 게스트 시험은 미실행 |
| `package.ps1` | 통과. EXE와 DLL 해시가 위 탐색기 시험 입력과 일치 |
| `gui_probe` `all`·`extra`·`duplicate` | 통과. 설정, 진행, 상세, 충돌과 오류 화면에서 잘림 없음 |
| `gui_probe queue` | 4회 중 3회 통과. 아래 참고 |

`queue`는 다른 GUI 시험 3개와 동시에 실행했을 때 `WM_NULL` 확인 1회가 실패했다. 1만 개 파일의 내용은 모두 일치했다. 이어서 단독으로 실행한 3회는 통과했고 최대 응답 시간은 32ms, 47ms, 195ms였다. 시험 도구의 제한은 250ms다. 동시 실행의 부하로 추정하지만 원인을 확정하지 않았다.

## 탐색기 실기

사용자가 일반 권한의 탐색기에서 한 번씩 수행했다. 실행 뒤 등록 네 키가 모두 이 배포본을 가리켰고 탐색기에 같은 경로의 DLL이 로드돼 있었다. 같은 PC에서 셸의 `CopyHere`로 복사한 대조 파일은 새 생성 시각을 기록했다.

| 동작 | 결과 | 판정 |
| --- | --- | --- |
| Ctrl+C 후 Ctrl+V | 사본의 생성 시각 2001년 유지 | Blink Copy 처리 |
| Ctrl+왼쪽 드래그 | 사본의 생성 시각 2001년 유지 | Blink Copy 처리 |
| 같은 볼륨 Ctrl+X 후 Ctrl+V | `move`에만 존재 | 이동 결과 정상. 처리 주체는 구분 불가 |
| 중복 건너뛰기 | 기존 사본 유지 | 키보드 조작은 아래 자동 시험에서 확인 |
| 첫 번째 해제 후 복사 | 사본의 생성 시각 2001년 유지 | 무효. 해제 명령이 실행되지 않아 연동이 켜진 상태였다 |
| 연동 해제 후 다시 복사 | 상태 `disabled`, 탐색기에 DLL 없음. 사본에 시험 당일의 생성 시각 기록, SHA-256 일치 | Windows 처리 |

`target\dist`가 없는 다른 작업 트리에서 절차를 실행해 `$app`이 비었고 `default-copy` 명령이 모두 실패했다. 절차의 안내 문제이며 제품 오류가 아니다.

## 호스트 자동 시험

`pwsh -NoProfile -STA -File .\scripts\test-host.ps1`로 [시험 스크립트](../../scripts/test-host.ps1)를 실행한다. 모든 파일은 `test` 폴더에 만든다. 키 메시지는 Blink Copy 창에만 보낸다. 탐색기 시험은 탐색기 프로세스의 셸 개체에서 복사·잘라내기·붙여넣기 명령을 실행한다. 실제 Ctrl+V 키 입력은 아니다. 연동과 클립보드의 파일 목록 또는 일반 텍스트는 끝날 때 복원한다.

| 시험 | 결과 |
| --- | --- |
| 키보드만으로 충돌 3건 처리 | 통과. 답하기 전에 일반 파일 2건 완료. 건너뛰기·둘 다 유지·덮어쓰기 결과와 추가 스트림 일치 |
| 키보드로 충돌 대기 중 취소 | 통과. 확인 창의 기본값은 아니요. 원본 5개와 기존 대상 3개 보존 |
| 키보드로 일시정지와 재개 | 통과. 712개에서 멈춘 뒤 6,000개 완료 |
| 키보드로 검증 설정 저장 | 통과. 분리된 프로필 사용 |
| 탐색기 붙여넣기 충돌 처리와 취소 | 통과. 위와 같은 내용 대조 |
| 탐색기 복사, 등록 전·등록 중·해제 후 | 통과. 등록 중에만 Blink Copy가 처리 |
| 탐색기 같은 볼륨 이동 | 통과. 폴링에서 Blink Copy 프로세스 0개 |
| 다른 설치본의 등록 변경 | 통과. 등록과 해제 모두 거부, 기존 네 키 유지 |
| 다른 설치본으로 전환 | 0.1.4는 실패, 수정본은 통과. 아래 참고 |

### 설치 경로 전환 수정

A 설치본을 해제하고 B 설치본을 등록해도 탐색기가 이전 DLL을 재사용해 Windows가 복사했다. 파일 내용은 정상이었다. 탐색기를 새로 시작한 뒤 일반 창과 바탕화면에서 모두 재현됐다. 모든 설치본이 같은 COM 클래스 ID를 쓰고, 이전 DLL은 다른 경로의 등록을 거절하는 것이 원인이었다.

[등록 코드](../../src/shell/registration.rs)가 설치 경로마다 다른 클래스 ID를 사용하도록 바꿨다. 시험한 수정본 EXE와 DLL의 SHA-256은 `C3D54A27E89196717F057A580D358FA40ADBF90BBF9249549D9B1FA962CAEB1F`, `B0D7FBD10F943942A3D0F683797E48746EADB260D8FCDDBF9EDE8E820027B8A5`다.

| 수정본 시험 | 결과 |
| --- | --- |
| 열려 있던 창, 새 창, 바탕화면에서 A → B 전환 | 이전 DLL이 남은 상태에서도 즉시 B가 처리 |
| 0.1.4를 사용한 뒤 다른 폴더의 수정본으로 전환 | 통과. 0.1.4가 등록된 동안에는 수정본 등록 거부 |
| 0.1.4가 등록된 폴더의 파일을 수정본으로 교체 | 기존 등록으로 복사, 해제와 재등록 통과 |
| 호스트 자동 시험 전체, 릴리스 187건, Clippy | 통과 |

## exFAT 지원

USB로 연결한 exFAT SSD와 NTFS 사이에서 시험했다. 수정 전에는 검증 복사와 이동이 `os error 87`로 중단됐다. 원본은 보존됐다. 탐색기 연동을 켜면 Windows가 처리할 수 있는 이동도 같은 오류로 실패했다.

추가 스트림이 없는 볼륨에서는 [본문만 대조](../../src/verify.rs)한다. 이름을 바꾼 뒤 파일 ID가 달라질 수 있어 [반영 단계](../../src/transfer/fsops.rs)는 열린 핸들의 현재 ID와 비교한다. 이런 볼륨으로 옮길 때는 [원본을 지우기 전에](../../src/transfer/staged.rs) 최종 파일을 디스크에 한 번 더 기록한다.

| 수정본 시험 | 결과 |
| --- | --- |
| NTFS → exFAT, exFAT → NTFS 복사·검증 복사·이동 | 통과. 빈 폴더 포함 |
| 위 두 방향과 exFAT 안에서 덮어쓰기·둘 다 유지 | 9건 통과. 0바이트·약 9 MiB·긴 이름 파일의 SHA-256 대조, 기존 파일 보호 |
| `Zone.Identifier`가 있는 파일의 검증 복사와 이동 | 통과. 표시는 빠짐 |
| 다른 추가 스트림이 있는 파일의 검증 복사와 이동 | 이유를 알리고 중단. 원본 유지, 대상 없음 |
| 탐색기 연동을 켠 복사와 잘라내기 | 통과. Blink Copy가 처리 |

## NTFS 볼륨 간 이동

이동식 NTFS USB(SanDisk Cruzer Glide 16GB)의 `D:\test`와 내장 NTFS SSD 사이에서 같은 수정본으로 시험했다.

| 시험 | 결과 |
| --- | --- |
| 양방향 복사·검증 복사·이동 | 통과. 본문, `note`와 `Zone.Identifier` 스트림, 생성 시각, 빈 폴더 유지 |
| 양방향과 USB 안에서 덮어쓰기·둘 다 유지 | 9건 통과. SHA-256 대조, 기존 파일 보호 |
| 탐색기 연동을 켠 복사와 잘라내기, SSD → USB | 통과. Blink Copy가 처리 |
| 탐색기 선택의 볼륨 판정 | 통과. 다른 볼륨의 이동만 인수 |
| 60 MiB 이동 중 프로세스 강제 종료 | 원본 해시 유지, 최종 이름 파일 없음, 임시 파일 1개 남음. 다시 이동하면 완료 |

### 이동 중 USB 분리

사용자가 이동 중인 USB를 안전 제거 없이 직접 뽑았다가 다시 꽂았다. CLI로 방향마다 한 번씩 시험했고 원본과 최종 파일의 SHA-256을 대조했다.

| 방향 | 분리 직후 | 다시 연결한 뒤 |
| --- | --- | --- |
| SSD → USB, 300 MiB | 오류 1006으로 즉시 종료. 원본 일치 | 최종 이름 파일 없음, USB에 임시 파일 1개. 재시도 통과 |
| USB → SSD, 600 MiB | 오류 21로 즉시 종료. SSD의 임시 파일 정리됨 | 원본 일치. 재시도 통과 |

exFAT SSD에서도 SSD(NTFS) → exFAT 이동 중에 두 번 뽑았다.

| 시점 | 결과 |
| --- | --- |
| 8,000 MiB 파일 이동 시작 몇 초 뒤 | 오류 1117로 종료. 원본 일치, 최종 이름 파일 없음, 임시 파일 1개. 재시도 통과 |
| 64 KiB 파일 8,000개 복사 뒤 원본 삭제 중 | 오류 433으로 종료. 원본 1,832개가 삭제되고 6,168개가 남은 상태에서 사본 8,000개의 SHA-256이 모두 일치. 재시도 통과 |

분리 뒤 Windows는 exFAT 볼륨을 복구 필요 상태로 표시했다. 읽기 전용 `chkdsk`에서는 문제가 나오지 않았고 루트의 기존 파일 11개는 이름·크기·수정 시각이 같았다.

## 남은 시험

- FAT32 드라이브. exFAT와 같은 코드 경로를 쓰지만 실제 장치로 확인하지 않았다.

- 클래스 ID 계산을 반영한 Sandbox 게스트 스크립트의 실제 실행.
- 배율이 다른 모니터 사이의 창 이동. 두 번째 모니터가 필요하다.
- 심볼릭 링크와 Cloud Files 공급자. Windows Sandbox가 필요하다.

## 일반 사용자 확인 절차

배포본을 만든 작업 트리의 루트에서 일반 권한의 PowerShell을 연다. 다른 작업 트리에는 `target\dist`가 없다. 시험 파일은 Git에서 제외된 `test` 폴더 안에만 만든다. 시험 중에는 탐색기에서 Ctrl+Z를 누르지 않는다.

```powershell
$app = (Get-ChildItem .\target\dist -Recurse -Filter blink-copy.exe | Sort-Object LastWriteTime | Select-Object -Last 1).FullName
if (!$app) { throw "target\dist가 있는 작업 트리에서 실행해야 한다." }
$t = "$PWD\test\explorer-$(Get-Date -Format yyyyMMdd-HHmmss)"
New-Item -ItemType Directory $t -ErrorAction Stop
'from','paste','drag','move','off' | ForEach-Object { New-Item -ItemType Directory "$t\$_" }
'copy.txt','move.txt' | ForEach-Object { Set-Content "$t\from\$_" $_; (Get-Item "$t\from\$_").CreationTime = '2001-01-01' }
& $app default-copy enable
explorer $t
```

1. `from\copy.txt`를 Ctrl+C로 복사하고 `paste`에서 Ctrl+V를 누른다.
2. `from\copy.txt`를 Ctrl을 누른 채 왼쪽 버튼으로 `drag`에 끌어 놓는다.
3. `from\move.txt`를 Ctrl+X로 잘라내고 `move`에서 Ctrl+V를 누른다.
4. 1번을 한 번 더 한다. Blink Copy의 중복 확인 창이 뜨면 Tab과 Enter만으로 **건너뛰기**를 선택한다.
5. `& $app default-copy disable`을 실행한 뒤 `from\copy.txt`를 `off`에 Ctrl+C, Ctrl+V로 복사한다.

```powershell
Get-ChildItem $t -Recurse -File | Select-Object FullName, CreationTime
& $app default-copy status
```

Blink Copy는 원본의 생성 시각을 유지하고 탐색기 복사는 새 시각을 기록하므로 처리 주체를 구분할 수 있다. `paste`와 `drag`의 사본은 2001년, `off`의 사본은 시험 당일이어야 한다. `move.txt`는 `move`에만 있어야 한다. 같은 볼륨 이동은 생성 시각으로 처리 주체를 구분할 수 없다.
