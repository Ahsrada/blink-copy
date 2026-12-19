# Blink Copy 성능 비교

> [!IMPORTANT]
> 측정 도구의 D·E·F 드라이브와 Saetta 경로는 기존 Windows 10 시험기의 구성입니다. 새 PC에서는 [비교 도구](../examples/compare.rs)와 [확장 비교 도구](../examples/matrix.rs)의 경로, 실제 디스크 종류, 쓰기 가능한 시험 폴더와 여유 공간을 먼저 확인하세요. 기본 Windows 11 호환성 검증에는 성능 비교가 필요하지 않습니다.

## 잡종풀

크기가 섞인 대량 파일은 **잡종풀**로 시험합니다. 이름이 무작위인 파일 10,000개를 폴더 40개에 나눈 자료이며, 크기는 1 KiB~40 MiB이고 합계는 2,052,180,343바이트입니다. [생성 도구](../examples/pool.rs)는 항상 같은 이름과 내용을 만듭니다. Git에서 제외되는 `test\pool`에 두고 계속 재사용합니다.

```powershell
.\rust.cmd cargo build --release --frozen --example pool
.\target\release\examples\pool.exe test\pool
```

| 크기 | 파일 수 |
| --- | ---: |
| 1~4 KiB | 3,000 |
| 4~64 KiB | 4,755 |
| 64 KiB~1 MiB | 2,000 |
| 1~8 MiB | 220 |
| 8~40 MiB | 25 |

## 0.1.6 검증 복사와 볼륨 간 이동

[작업자 수와 버전별 측정](benchmarks/verified-016.md)은 같은 폴더에 64 KiB 파일 10,000개를 만들고 조건당 2회 비교합니다. [빌드 스크립트](../scripts/build-verified.ps1)가 태그와 작업 트리에서 별도 실행 파일을 만듭니다. [측정 스크립트](../scripts/benchmark-verified.ps1)는 원본과 대상이 모두 NTFS일 때만 0.1.4를 실행합니다. 이 비교에는 Saetta나 탐색기 연동이 필요하지 않습니다.

## Saetta 비교 조건과 기존 결과

[7개 방향의 최초 비교 결과](benchmarks/matrix/README.md)에서 Blink 기준본과 Saetta의 복사 126건을 확인할 수 있습니다. [상세 표](benchmarks/matrix/report.md)는 원본 준비와 검증, 복사, 대상 쓰기 완료 대기를 구분합니다. 이 자료의 단일 파일은 USB까지 모두 2 GiB였습니다. [이전 평가판과 기준본의 1만 파일 비교](benchmarks/regression.md)는 별도로 진행했습니다.

[USB 핸들 닫기와 동시 복사 수 분석](benchmarks/copy-usb.md)과 [드라이브별 측정값 CSV](benchmarks/copy-usb.csv)를 확인할 수 있습니다. 이전 [선행 읽기 해제](benchmarks/copy-no-prefetch.md), [선행 읽기 사용](benchmarks/copy-prefetch.md), [임시 파일 처리 개선](benchmarks/copy-publish.md), [병렬 처리 측정](benchmarks/copy-parallel.md), [순차 처리 기준](benchmarks/copy-10000.md)도 보관합니다.

기본 시험은 **HDD와 SSD에서만** 실행합니다. USB는 사용자가 요청하거나 USB 관련 문제를 재현할 때만 별도로 실행합니다. 소형 파일은 4 KiB 10,000개, 단일 대용량 파일은 D·E 사이에서 2 GiB, F가 포함된 모든 방향에서 750 MiB입니다. 프로그램별 3회씩 같은 원본으로 측정합니다. D·F에서는 Saetta, E에서는 Blink Copy가 1·3회차에 먼저 실행되며 두 번째 회차는 순서를 바꿉니다. 탐색기와 예열 복사는 제외합니다.

## 소형 파일 측정

```powershell
.\rust.cmd cargo build --release --locked --bins --example compare
.\target\release\examples\compare.exe small
```

0.1.3부터 `baseline.exe`, `compare.exe`, `matrix.exe`는 자신이 있는 `examples` 폴더의 바로 위에서 `blink-copy.exe`를 찾습니다. `--target-dir`을 바꾸면 제품과 측정 도구를 함께 빌드하고 새 경로에서 실행하세요. 해당 위치에 제품이 없으면 중단합니다. 이전 기준본을 지정하는 `matrix.exe --baseline standard`는 `target\bench-e8cd6c4\blink-copy.exe`를 사용합니다.

세 도구 모두 측정할 EXE의 전체 경로와 BLAKE3를 출력합니다. 새 `compare`와 `matrix` 결과에는 CSV와 함께 실행 대상과 해시를 담은 JSON 파일이 생깁니다. 예를 들어 `matrix-standard-123.csv`의 실행 정보는 `matrix-standard-123.blink.json`의 `build`, `exe`, `exe_blake3`에서 확인할 수 있습니다. 결과를 보관할 때 두 파일을 함께 복사합니다.

## 대용량 파일과 혼합 폴더 측정

드라이브별 대용량 시험과 혼합 폴더·트리까지 포함하는 확장 시험은 아래에서 하나를 선택합니다.

| 명령 | 범위 |
|---|---|
| `compare.exe large` | D→D, E→E 각 2 GiB. 같은 드라이브에 여유 공간 4.25 GiB 이상 필요 |
| `matrix.exe standard` | D→D, E→E, D↔E 양방향의 3개 유형 전부. 두 프로그램 각 3회, 총 72건 |
| `compare.exe large --usb` | F→F 단일 750 MiB. 여유 공간 1,756 MiB 이상 필요 |
| `compare.exe small --usb` | F→F 소형 파일 1만 개 |
| `matrix.exe EF large` 또는 `matrix.exe FE large` | 지정한 방향만 750 MiB로 비교 |
| `matrix.exe all` | USB를 명시적으로 포함한 전체 7방향, 총 126건 |

`matrix.exe`를 사용하려면 `.\rust.cmd cargo build --release --frozen --bins --example matrix`로 빌드합니다. 결과는 `target`에 남습니다. `scripts\summarize-matrix.ps1`의 `-FixedOnly` 옵션으로 D·E의 72건을 집계할 수 있습니다. 이전 USB 2 GiB 결과와 750 MiB 결과를 하나의 표본으로 합치지 않습니다. `stages.exe`의 일반·반영·선행 읽기 진단에서도 F를 기본 제외합니다. USB를 검사할 때만 `--usb`를 붙이거나 USB 전용 `stages.exe usb`를 사용합니다.

## 시험 폴더와 결과 판정

- 선택한 드라이브에 일반 폴더 `test`가 있어야 합니다. 설치된 [Saetta 1.4.9.0](benchmarks/saetta-1.4.9.md)의 실행 별칭을 사용하며 경로를 포함한 이력이 켜져 있고 복사 중 해시 검증이 꺼져 있어야 합니다. 앱 설정은 그대로 두고 Saetta에 작업 이력이 남습니다.
- `test\blink-copy-<모드>-<번호>-r<회차>`에만 시험 데이터를 만듭니다. 복사본은 검증 직후, 공통 원본은 두 복사와 원본 검증이 끝난 뒤 정리합니다. 실패한 드라이브의 미검증 자료는 남기고 다음 드라이브를 진행합니다.
- [측정 기준](rust-win32-file-copy.md#드라이브별-복사-비교)에 따라 원본과 복사본이 모두 검증된 회차·드라이브만 `target\compare-<모드>-<번호>.csv`에 기록합니다. 준비·원본 검증은 회차별로 드라이브당 한 번만 잰 공통값입니다. 복사·대상 검증은 프로그램별로 따로 잽니다. `compare.exe`의 대용량 시험과 `matrix.exe`의 모든 시험에서 원본과 대상의 쓰기 완료 대기 시간도 잽니다. 소형 시험의 flush 열은 0으로 기록합니다.
- 이미 1회차가 끝났다면 `compare.exe small --from-round 2`로 2·3회차만 실행할 수 있습니다. 별도 CSV를 만들며 이전 CSV와 자동으로 합산하지 않습니다.

프로젝트 내부에서 Blink Copy만 점검하려면 `.\rust.cmd cargo build --release --frozen --bins --example baseline`으로 빌드한 뒤 `.\target\release\examples\baseline.exe`를 실행합니다. 기본값은 10,000개 1회입니다. 매회 원본과 복사본을 검증하고 실패한 자료는 남깁니다. 이전 [Blink Copy 기준 측정](benchmarks/copyfile2-baseline.md)과 [탐색기 포함 30,000개 비교](benchmarks/copy-30000.md)는 당시 조건으로 남겨 두었습니다.
