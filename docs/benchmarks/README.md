# 시험 기록과 원자료

[현재 계획](../../plans.md) · [벤치마크 실행 조건](../benchmarking.md) · [탐색기 시험 방법](../explorer-sandbox.md) · [버전별 검증](../release.md)

아래 기록은 별도 표시가 없으면 Windows 10에서 얻었다. 측정할 때의 코드, 파일 구성과 볼륨이 결과마다 다르다. 새 환경의 결과는 기존 파일을 덮어쓰지 않고 별도로 추가한다.

## 기능과 호환성

| 확인할 내용 | 기록 |
| --- | --- |
| 수동 업데이트 | [0.1.7 ZIP 검증, DLL 잠금, 복구와 재실행](update-sandbox-017.txt) |
| 탐색기 자동 시험 | [0.1.7 연동 정보 복구](explorer-sandbox-017.txt) · [0.1.4 전체 로그와 Cloud Files](explorer-sandbox-014.txt) · [0.1.3 전체 로그](explorer-sandbox-013.txt) · [시험 결과 해설](../explorer-sandbox.md#014-onedrive-시험) |
| Windows 11 | [0.2.0 볼륨·탐색기·업데이트](windows-11-020.md) · [0.1.4 첫 검증과 사용자 확인 절차](windows-11-014.md) |
| 복사·이동 처리 주체와 실행 취소 | [탐색기 실기](explorer-live.md) · [실행 취소](explorer-undo.md) · [IFileOperation](ifileoperation-copy.md) |
| 탐색기에서의 표시 지연과 다중 선택 | [지연 시간 원자료](explorer-latency.json) · [파일 1만 개와 폴더 선택](selection-013.md) |
| 실제 진행 창과 반복 작업 자원 사용량 | [빌드별 측정 조건과 원자료](../archive/release-0.1.0.md#실제-창과-작업-제어) · [메모리와 핸들](../archive/release-0.1.0.md#반복-복사-시-메모리와-핸들) |
| Saetta 비교 환경 | [1.4.9 동작 조사](saetta-1.4.9.md) · [탐색기 연동 조사](saetta-1.4.9-shell.md) |

## 복사 성능

- [0.1.7과 Windows 탐색기의 exFAT 복사](exfat-017.md)에서 64 KiB 파일 10,000개와 750 MiB 파일 1개의 [회차별 기록](exfat-017.csv)을 확인할 수 있다. [세 프로그램의 NTFS 비교](copy-30000.md)는 0.1.0 개발 당시의 별도 시험이다.
- [0.1.6 검증 복사·이동과 작업자 수](verified-016.md)에서 exFAT와 NTFS의 64 KiB 파일 10,000개 측정 결과 및 [회차별 원자료](verified-016.csv)를 확인할 수 있다.

- [7방향 126건의 최초 비교](matrix/README.md)와 [상세 표](matrix/report.md)에는 대용량 파일, 혼합 크기와 폴더 트리 시험이 있다. 당시 USB 단일 파일은 2 GiB였다. 후속 USB 시험의 750 MiB 결과와 구분한다.
- [소형 파일 회귀](regression.md)와 [HDD 쓰기 완료 대기](hdd-flush.md)에서 기존 기준본과 후속 측정의 차이를 확인할 수 있다.
- 소형 파일 최적화 기록은 [CopyFile2 기준](copyfile2-baseline.md), [초기 3만 개](copy-30000.md), [1만 개](copy-10000.md), [병렬 처리](copy-parallel.md), [임시 파일 반영](copy-publish.md), [선행 읽기 적용](copy-prefetch.md), [선행 읽기 해제](copy-no-prefetch.md), [USB 핸들 닫기와 동시 쓰기](copy-usb.md) 순이다.
