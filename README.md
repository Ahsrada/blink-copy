# Blink Copy

**Windows 탐색기에서 평소처럼 복사하고, 필요할 때 파일 내용까지 확인하세요.**

Blink Copy는 Rust와 Win32로 만든 Windows x64용 파일 복사·이동 프로그램입니다. ZIP을 풀어 바로 실행할 수 있고, 탐색기에 연동하면 기존 붙여넣기와 왼쪽 드래그로 작업을 시작할 수 있습니다. 별도 상주 프로그램이나 키보드 훅을 사용하지 않습니다.

**[Windows x64 다운로드 · 0.1.3](https://github.com/Ahsrada/blink-copy/releases/download/0.1.3/blink-copy-0.1.3-windows-x64.zip)**　·　[릴리스 노트](https://github.com/Ahsrada/blink-copy/releases/tag/0.1.3)　·　[SHA-256](https://github.com/Ahsrada/blink-copy/releases/download/0.1.3/SHA256SUMS.txt)　·　[사용 설명서](docs/guide.md)

![Blink Copy의 80px 높이 전송 속도 그래프 미리보기](docs/images/progress.png)

## 처음 사용하기

1. 다운로드한 ZIP을 계속 사용할 로컬 폴더에 풉니다. `blink-copy.exe`와 `blink_copy_shell.dll`을 같은 폴더에 두세요.
2. `blink-copy.exe`를 열고 원본 파일이나 폴더를 창에 끌어 놓습니다.
3. 대상 폴더를 선택하고 **복사** 또는 **이동**을 시작합니다. 예를 들어 `D:\사진\여행`을 `E:\백업`으로 복사하면 `E:\백업\여행`이 만들어집니다.

<details>
<summary>새 작업 창 보기</summary>

![파일·폴더 추가, 붙여넣기, 대상 폴더 선택과 복사 시작 버튼이 있는 새 작업 창](docs/images/new-job.png)

</details>

## 탐색기에서 사용하기

**설정 → 기본 복사를 Blink Copy로 변경**을 켜세요. 처음에는 꺼져 있으며 현재 사용자에게 즉시 적용됩니다. 다른 복사 프로그램의 자동 연동은 먼저 꺼 두세요.

0.1.2부터 **같은 볼륨 안의 이동은 Windows 탐색기가 처리합니다.** Blink Copy는 복사와 다른 볼륨으로의 이동을 맡습니다.

| 탐색기 조작 | 같은 볼륨 안에서 | 다른 볼륨으로 |
| --- | --- | --- |
| Ctrl+C → Ctrl+V 또는 Ctrl+왼쪽 드래그 | 복사 (Blink Copy) | 복사 (Blink Copy) |
| Ctrl+X → Ctrl+V 또는 Shift+왼쪽 드래그 | 이동 (탐색기) | 이동 (Blink Copy) |
| 왼쪽 드래그 기본 동작 | 이동 (탐색기) | 복사 (Blink Copy) |

여러 항목을 이동할 때는 모든 원본이 대상과 다른 볼륨에 있을 때만 Blink Copy가 처리합니다. 그 외의 이동과 지원하지 않는 작업은 탐색기에 맡깁니다. Blink Copy의 짧은 작업은 진행 창 없이 끝납니다.

> [!WARNING]
> **Blink Copy가 처리한 작업은 탐색기의 Ctrl+Z로 되돌릴 수 없습니다.** Ctrl+Z를 누르면 앞서 Windows에서 수행한 다른 작업이 취소될 수 있습니다. Windows가 처리한 작업은 탐색기의 실행 취소 메뉴에서 확인하세요.

창을 닫아도 연동 설정은 유지됩니다. Windows 기본 복사로 돌아가거나 프로그램을 업데이트·이동·삭제하려면 **기존 실행 파일에서 먼저 연동을 끄세요.** [연동 해제와 제거 방법](docs/guide.md#연동-해제와-제거)

## 작업 관리와 데이터 보호

- **진행 상황**　속도 그래프와 진행 막대를 한 창에서 확인합니다. **상세 보기**를 펼치면 현재 파일명, 파일별 진행률, 원본과 대상 경로가 표시됩니다.
- **대기열**　복사 중에도 Ctrl+N으로 작업을 추가할 수 있습니다. Ctrl+P로 일시정지하거나 재개합니다. 작업을 취소해도 이미 완료한 항목은 유지됩니다.
- **이름 충돌**　같은 이름이 있으면 **둘 다 유지**, **건너뛰기**, **덮어쓰기** 중에서 고릅니다. 둘 다 유지하면 새 이름에 번호가 붙습니다. 결정하는 동안 같은 작업의 다른 파일을 계속 처리합니다.
- **파일 내용 검증**　설정에서 **복사 후 파일 내용 검증**을 켜고 저장하면 임시 파일을 최종 이름으로 반영하기 전에 원본과 대조합니다. NTFS의 추가 데이터 스트림도 검사합니다.
- **드라이브 간 이동**　검증 설정과 관계없이 쓰기 완료를 요청하고 내용을 대조합니다. 원본을 삭제하기 직전에도 원본과 대상의 식별자와 내용을 다시 확인합니다.

## 지원 환경

Windows 10·11 x64용입니다. 주요 복사·이동 기능은 Windows 10 22H2와 로컬 NTFS에서 검증했습니다. **0.1.3는 코드 서명이 없는 평가판**입니다. Windows 11의 탐색기 연동은 추가 검증이 필요합니다.

정션과 심볼릭 링크, 온라인 전용 파일, 압축 파일 내부와 가상 폴더는 탐색기에서 처리하세요. 폴더의 추가 스트림, 소유권, 접근 권한과 하드링크 관계까지 보존해야 하는 백업에는 적합하지 않습니다. [지원 제한](docs/guide.md#지원-제한) · [데이터 보호 방식](docs/transfer.md)

## 명령줄에서 사용하기

대상 폴더는 미리 만들어 둡니다. 다음은 각각 독립적인 PowerShell 예시입니다.

```powershell
# 파일 내용을 검증하며 복사
.\blink-copy.exe copy --verify "D:\사진" "E:\백업"

# 이름이 겹치면 두 파일을 모두 유지하며 이동
.\blink-copy.exe move --keep-both "D:\자료\보고서.pdf" "E:\문서"

# 탐색기에서 Ctrl+C로 복사한 항목을 지정한 폴더에 붙여넣기
.\blink-copy.exe copy-here "E:\백업"
```

명령줄의 기본 동작은 이름 충돌 시 중단입니다. `--skip`, `--keep-both`, `--overwrite` 중 하나를 지정할 수 있습니다. 자동화할 때는 [종료 코드와 콘솔 빌드 안내](docs/guide.md#명령줄)를 참고하세요.

## 소스에서 빌드하기

Windows x64의 PowerShell에서 저장소 루트로 이동한 뒤 실행합니다. 프로젝트 전용 Rust 도구와 캐시는 `.tools` 아래에 설치됩니다.

```powershell
.\rust.cmd setup
.\rust.cmd cargo fetch --locked
.\scripts\package.ps1
```

결과물은 `target\dist` 아래에 생성됩니다. [빌드 및 테스트](docs/development.md) · [벤치마크](docs/benchmarking.md) · [검증 기록](docs/release.md) · [설계 사양](docs/rust-win32-file-copy.md) · [개발 현황](docs/roadmap.md) · [제3자 고지](docs/third-party.md)

문제가 발생하면 [GitHub 이슈](https://github.com/Ahsrada/blink-copy/issues)에 Windows 버전, 사용한 복사·이동 방법, 재현 순서와 오류 메시지를 남겨 주세요. 화면이나 이력 파일에 포함된 개인 경로는 가려 주세요.
