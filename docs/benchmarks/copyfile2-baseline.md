# CopyFile2 소형 파일 기준 측정

2026-12-18 · Blink Copy 0.1.0 · [설계 1단계](../rust-win32-file-copy.md)

같은 SATA HDD에서 **4 KiB 파일 10,000개**를 새 폴더에 한 번에 하나씩 복사했다. 5회 모두 원본과 복사본의 파일명, 개수, 크기, BLAKE3 해시가 예상값과 일치했다.

| 회차 | 소요 시간(ms) | 파일/초 |
|---:|---:|---:|
| 1 | 5,355.749 | 1,867.2 |
| 2 | 5,411.658 | 1,847.9 |
| 3 | 5,149.714 | 1,941.9 |
| 4 | 5,281.561 | 1,893.4 |
| 5 | 5,126.346 | 1,950.7 |
| **중앙값** | **5,281.561** | **1,893.4** |

## 측정 범위

- Windows 10 Enterprise 22H2 x64, 빌드 19045.6456. Windows Defender 실시간 보호 활성화. 기존 Saetta 1.4.9.0 프로세스는 실행 중이었다.
- 원본과 대상 모두 D 드라이브의 NTFS 볼륨에 두었다. 장치는 WDC WD20EZAZ-00GGJB0 SATA HDD다.
- Rust 1.100.1, `x86_64-pc-windows-gnu`, `windows-sys` 0.60.2, Cargo release. 측정 EXE는 1,319,376바이트다.
- 파일 번호를 바탕으로 서로 다른 데이터를 생성했다. 원본을 한 번 만든 뒤 재사용하고 매회 빈 대상 폴더를 새로 만들었다. OS 캐시를 비우지 않았고, 직전 검증 과정의 읽기가 후속 실행에 영향을 줄 수 있다.
- EXE 실행 요청 직전부터 프로세스 종료까지 쟀다. 폴더 탐색, 파일 열기, [CopyFile2](https://learn.microsoft.com/en-us/windows/win32/api/winbase/nf-winbase-copyfile2)와 진행 콜백, 임시 파일 ID 대조, [핸들 기반 이름 변경](https://learn.microsoft.com/en-us/windows/win32/api/fileapi/nf-fileapi-setfileinformationbyhandle)이 포함된다.
- 데이터 생성, 매회 원본·대상 검증과 시험 폴더 정리는 측정에서 제외했다. 해시 검증은 벤치마크에서만 수행한다. 실제 복사 중 처리량과 콜백 처리율을 별도로 계측하지 않았다.

## 재현

프로젝트 루트에서 다음 명령을 실행한다. [측정 예제](../../examples/baseline.rs)가 `target` 아래에 시험 데이터를 만든다. 기본값은 10,000개 1회다. 아래 명령은 과거 측정과 같은 수량과 반복 수를 지정한다.

```powershell
.\rust.cmd cargo build --release --locked --bins --example baseline
.\target\release\examples\baseline.exe 10000 5
```

0.1.3부터 측정 도구는 같은 빌드 폴더의 `blink-copy.exe`를 열고 전체 경로와 BLAKE3를 출력한다. 매회 원본과 복사본을 검증한 뒤 파일 ID와 해시까지 일치하는 시험 파일만 정리한다. 복사나 검증에 실패하면 해당 회차의 자료를 남기고 경로를 출력한다.

위 표의 5회 측정에 사용한 EXE의 SHA-256은 `7FFDC310FDF0D2425F3ED5B18B379DDB0F399970BEA48677A2F68415F2F9B495`이다. 측정 후 임시 파일 교체를 재현하는 테스트만 추가해 다시 빌드했다. 재빌드한 EXE는 전체 테스트 15개와 64개 파일 복사 2회의 해시 검증을 통과했다.

이 측정은 Blink Copy 단독 기준이다. 이후의 프로그램 간 비교는 [벤치마크 안내](../benchmarking.md)에서 확인할 수 있다.
