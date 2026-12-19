# Windows x64 평가판 검증 기록

2026-12-18~19에 Windows 10 22H2 빌드 19045.6456과 NTFS에서 확인했다. 새 환경에서 검증할 절차는 [Windows 11 인계](../plans.md)와 [개발 환경](development.md)을 따른다.

현재 [패키지 스크립트](../scripts/package.ps1)는 `blink-copy.exe`와 탐색기 복사·이동 연동용 `blink_copy_shell.dll`을 함께 빌드한다. ZIP에 두 파일을 나란히 넣고 `SHA256SUMS.txt`에 ZIP·EXE·DLL의 해시를 기록한다. 패키지를 만들 때 탐색기에 등록하지 않는다. 아래 과거 빌드의 크기와 해시는 해당 시점의 구성에만 적용된다.

## 0.2.1 업데이트와 진행 창 개선

[배포 파일과 체크섬](https://github.com/Ahsrada/blink-copy/releases/tag/0.2.1) · [교체와 복구](update.md#중단과-복구) · [Windows 11 시험](benchmarks/windows-11-020.md#021-배포본)

탐색기가 DLL을 사용 중이어도 로그아웃 없이 업데이트한다. 0.2.0 이하에서 시작하는 업데이트에는 적용되지 않는다. 남은 시간에 검증 시간을 포함하고, 큰 파일을 검증하는 시간은 속도 그래프에서 제외한다. 64 MiB 이상인 파일의 검증과 OneDrive 다운로드는 진행 막대 아래의 보조 막대로 표시한다. 그래프와 진행 막대는 60Hz 안팎으로 부드럽게 움직이며 Windows의 애니메이션 효과 설정을 따른다.

자동 시험 181건, 포맷과 Clippy 검사를 통과했다. 배포 EXE로 exFAT·NTFS·FAT32 볼륨 시험 53건과 탐색기·키보드 시험 12건을 통과했다. ZIP의 파일 5개를 패키징 전 원본과 대조했다. Windows 10, Sandbox, 실제 OneDrive 계정은 이번 배포에서 시험하지 않았다. 코드 서명은 포함하지 않았다.

- EXE SHA-256 `EE3D85747158592AF3C40E7806ED6D8C9203BA78A8D0E5C37C0CABF31F0773C4`
- DLL SHA-256 `72710B878225CD34DE225D335D17EE5D30FFCED03A53F470410E2F6C38B3778A`
- ZIP SHA-256 `13B3B42BF19149C3E19ABE5017D3555494E38D27D89248F518E8F39A65D1A681`

## 0.2.0 MIT 라이선스와 배포 구성

[배포 파일과 체크섬](https://github.com/Ahsrada/blink-copy/releases/tag/0.2.0) · [MIT 라이선스](../LICENSE) · [제3자 고지](third-party.md) · [샌드박스 시험](benchmarks/update-sandbox-020.txt)

ZIP 최상위 파일은 `blink-copy.exe`, `blink_copy_shell.dll`, `guide.md`, `LICENSE`, `third-party.html`이다. ZIP의 파일 5개를 패키징 전 원본과 대조했다. 제3자 고지 11개의 텍스트와 Rust 표준 라이브러리의 HTML 본문을 원본과 비교했다.

Windows 10 Sandbox에서 새 ZIP 형식을 사용하는 시험 빌드로 0.2.0 배포본을 설치했다. 시험 빌드의 버전은 0.1.99로 지정했고 릴리스 정보와 ZIP은 로컬에서 공급했다. 재시작 후 파일 5개의 SHA-256, 탐색기 연동, 다크 테마, 파일 검증 설정과 개인 파일이 유지됐는지 확인했다. 설치 폴더에 `licenses`와 `.blink-update`가 남지 않았다.

- EXE SHA-256 `B68EE3B827E27D1F340C287907C78B4E81E0A48E0C31A02221495C6CE801CDC8`
- DLL SHA-256 `3B78900852F8A7844FCF4A13D6BD5EB19801A022E4489D7A12DCD5DDAA4ACD77`
- ZIP SHA-256 `A0D19563379A053A2D16F3A123B5F58780A982AB829038BB163A42F4934A4D24`

## 0.1.8 작업 표시줄 진행률과 진행 창 위치 복원

[0.1.8 소스](https://github.com/Ahsrada/blink-copy/tree/0.1.8) · [당시 업데이트 시험](update.md#017에서-018로-공개-업데이트)

작업 표시줄의 Blink Copy 버튼에 복사·이동 진행률을 막대로 표시한다. 창을 최소화해도 막대가 갱신된다. 진행 창을 닫을 때 위치를 저장하고 다음 작업에서 복원한다. 최소화 상태로 작업이 끝나면 최소화 전 좌표를 사용하고, 저장 위치가 화면 밖이면 현재 모니터의 작업 영역 안으로 조정한다.

Windows 10에서 배포 빌드와 포맷·Clippy 검사, 기존 설정 파일 보호 시험을 통과했다. 배포 ZIP에 포함된 파일 16개를 압축 전 원본과 SHA-256으로 대조했다. Windows 코드 서명은 포함하지 않았다.

배포 후 Windows 10 Sandbox에서 [공식 0.1.7에서 0.1.8로 업데이트](update.md#017에서-018로-공개-업데이트)했다. 탐색기 연동을 끄거나 켠 경우와 DLL 잠금 해제 후 재시도한 경우 모두 같은 위치에서 재시작하고 설치된 파일 16개와 설정 보존을 확인했다. [실행 로그](benchmarks/update-sandbox-018.txt)

- EXE SHA-256 `05317AEB86EFA2CD388F363CB60C07056D0261277C6C5A9537186FE0DF5B2138`
- DLL SHA-256 `5F78F1D872B4AD1C3443359E41DAE97564AFCD1800AF86161925D9658CD17F4C`
- ZIP SHA-256 `52A04B496246A820FF88FCAC75A4D1C8CF6BDB11D70E70B4718C077E18A2250C`

## 0.1.7 수동 업데이트와 탐색기 연동 복구

[0.1.7 소스](https://github.com/Ahsrada/blink-copy/tree/0.1.7) · [업데이트 절차](update.md) · [업데이트 시험](benchmarks/update-sandbox-017.txt) · [연동 복구 시험](explorer-sandbox.md#017-연동-정보-복구)

설정의 **버전 확인**을 눌러 최신 정식 버전을 조회하고 **업데이트**를 눌러 기존 폴더에 설치한다. GitHub의 ZIP 파일명, 크기, SHA-256을 확인한다. 0.1.6 이하에서 처음 업데이트할 때는 새 ZIP을 직접 설치한다. 설치 위치를 옮겼을 때 이전 등록이 남아 있으면 앱을 직접 실행해 정리할 수 있다. 진행 그래프의 속도선은 1px로 조정했다.

Windows 10 Sandbox에서 0.1.7 배포 ZIP으로 변조 거부, 취소와 재시도, 잠긴 DLL 보호, 교체 실패와 강제 종료 후 복구, 연동 유지와 재시작을 확인했다. 시작 버전은 로컬 응답을 사용하는 시험 빌드다. 설치 위치 이동·삭제 후 탐색기 기본 동작은 앞선 개발 빌드로 별도 확인했다. ZIP의 파일 16개를 원본과 대조했다. Windows 11은 이번 시험에 포함하지 않았다.

## 0.1.6 덮어쓰기 보호와 소형 파일 전송 개선

[0.1.6 소스](https://github.com/Ahsrada/blink-copy/tree/0.1.6) · [보호 절차와 한계](transfer.md) · [벤치마크와 재현 방법](benchmarks/verified-016.md)

복사로 기존 파일을 교체할 때는 검증 설정을 꺼도 임시 사본의 쓰기 완료를 요청하고 원본과 대조한다. 새 파일을 최종 이름으로 옮긴 뒤 쓰기 완료와 스트림 구성을 다시 확인할 때까지 기존 파일의 백업을 유지한다. 교체에 실패하면 복원을 시도하고 상태가 불확실하면 파일과 백업을 남긴다. 이미 교체가 끝난 다른 파일은 되돌리지 않는다.

검증 복사와 볼륨 간 이동 시 SSD 또는 이동식 대상에 쓸 64 KiB 이하의 새 파일을 최대 8개씩 병렬 처리한다. 덮어쓰기와 OneDrive 복사는 별도로 처리한다. 볼륨 간 이동 원본은 모든 복사본을 반영한 뒤 파일별로 쓰기 완료를 요청하고 다시 대조한 후 삭제한다.

2026-12-19에 Windows 10 22H2 x64에서 전송·검증·CLI 릴리스 시험 58건, D·E 양방향 이동 시험 1건, 포맷과 Clippy 검사를 통과했다. 8개 작업자 빌드로 exFAT 19건과 NTFS 17건의 볼륨 간 보호 시험을 통과했다. 64 KiB 파일 10,000개씩 전송한 비교 38건에서 대상의 이름·개수·크기와 SHA-256이 일치했다. 0.1.4는 NTFS 결과만 비교했다.

ZIP의 파일 15개를 원본과 대조했다. 이번 버전에서는 Windows 11 탐색기 연동, Windows Sandbox, 실제 OneDrive 계정과 FAT32를 재검증하지 않았다. 코드 서명은 포함하지 않았다.

- EXE SHA-256 `B10EEE25958FFCAC059917213AAB72E7CCA256AAF228937ED4F78CEF42CC1721`
- DLL SHA-256 `FAAD37287874262A1AAD82F362F57D3A7A07581536570DCFF47FD073B7BB47D7`
- ZIP SHA-256 `B71EEEF80F36490322358FF76F0FD644F8D4BED6C70462599DF1458F4D7020C7`

## 0.1.5 exFAT 지원과 볼륨 간 이동 개선

[0.1.5 소스](https://github.com/Ahsrada/blink-copy/tree/0.1.5)

2026-12-19에 Windows 11에서 확인했다. 시험 조건과 결과는 [Windows 11 검증](benchmarks/windows-11-014.md)에 있다.

| 영역 | 0.1.4 | 0.1.5 |
| --- | --- | --- |
| exFAT 등 추가 스트림이 없는 드라이브 | 검증 복사와 이동이 오류 87로 중단 | 본문을 대조하고 완료 |
| 읽기 전용 파일과 폴더의 볼륨 간 이동 | 액세스 거부로 중단. exFAT에는 임시 파일이 남음 | 이동하고 파일의 읽기 전용 속성 유지 |
| 폴더 안의 정션·심볼릭 링크 | 그 자리에서 전체 작업 중단 | 링크는 원본에 남기고 나머지를 처리한 뒤 오류로 목록 표시. 같은 볼륨에서 폴더를 통째로 이동하면 링크도 함께 이동 |
| 볼륨 간 이동의 쓰기 완료 요청 | 파일마다 이름을 반영하기 전에 요청 | 원본을 지우기 직전에 한 번 요청 |
| 다른 설치 경로로 연동 전환 | 탐색기가 이전 DLL을 재사용해 Windows가 복사 | 새 설치본이 바로 처리 |
| 설치 경로의 대소문자만 다를 때 | 다른 설치로 판단 | 같은 설치로 판단 |

쓰기 완료 요청이 실패하면 원본과 이미 반영된 사본이 모두 남는다. 커밋 `3be4508`부터 `2cdafd7`까지의 개발 빌드로 연동을 켰다면 새 빌드로 바꾸기 전에 해제한다. 연동 ID 계산이 달라 새 빌드가 이전 등록을 해제할 수 없다. 배포된 0.1.4의 등록은 같은 경로에서 그대로 인식한다.

전체 대상·기능 릴리스 시험 187건(제품 172건, 예제 15건), 포맷과 Clippy 검사를 통과했다. 이 패키지의 EXE와 DLL로 Windows 11 호스트 시험 스크립트(키보드 4건, 탐색기 8건)를 통과했고 등록 키는 남지 않았다. 같은 제품 코드 빌드에서 exFAT SSD와 NTFS USB 볼륨 간 시험 각 13건을 통과했다.

ZIP의 파일 15개를 원본과 대조했다. 이 패키지로 탐색기에서 다른 볼륨으로 옮기는 시험과 FAT32, 실제 OneDrive 계정, Windows Sandbox, 배율이 다른 모니터 시험은 포함하지 않았다. 코드 서명은 포함하지 않았다.

- EXE SHA-256 `2F6A3082ACE5E90DCCAC2CBB74F7FD0BF434B146EF1D9C3CDF839D8D3A32EF3E`
- DLL SHA-256 `E1467DD5F172CA1D36EFC96882A833CF46292AC740E38406C63D6DD7584226DC`
- ZIP SHA-256 `4D67A263BE100DE77E0FD85BF74B41A710B36D69042BD822BEDED4A5AA0C0DBF`

## 0.1.4 OneDrive 파일과 폴더 복사

[0.1.4 소스](https://github.com/Ahsrada/blink-copy/tree/0.1.4) · [사용 방법](guide.md#onedrive에서-복사하기) · [Windows Sandbox 실행 기록](benchmarks/explorer-sandbox-014.txt)

OneDrive에서 일반 로컬 폴더로 복사할 때 PC에 있는 파일은 바로 복사하고 온라인 전용 파일은 다운로드와 복사 진행률을 따로 표시한다. OneDrive 원본의 본문과 추가 데이터 스트림은 검증 설정에 관계없이 대조한다. OneDrive 항목이 포함된 이동과 OneDrive가 대상인 작업은 탐색기에 맡긴다.

전체 대상·기능 테스트가 디버그와 릴리스에서 각각 187건 통과했다. D·E 볼륨 간 시험 3건과 Windows Sandbox 전체 시험도 통과했다. 게스트의 Cloud Files 시험 공급자로 부분 다운로드, 재복사, 충돌 건너뛰기, 취소와 공급자 오류 시 기존 대상 보존을 확인했다. 일반 파일 1만 개는 탐색기에서 한 번에 선택해 복사하고 이름과 내용을 대조했다.

ZIP의 파일 15개를 원본과 대조했다. EXE와 DLL의 SHA-256은 게스트에서 실행한 파일과 일치한다. 실제 OneDrive 계정과 Windows 11에서는 시험하지 않았다. 코드 서명은 포함하지 않았다.

- EXE SHA-256 `7F403F15E96E9256E5EE3026F96AC6F13D57EA67BC52BA7C227A10DC5E3B3D2B`
- DLL SHA-256 `AD00C085FFD7402A4D4BC95CEFF85810108EC60ABF27D57126F9F8F08DA46A5E`
- ZIP SHA-256 `185FB24A8BA1A89EB5551E231D6FC83D21983EA5FCA488F5000500684186EAFC`

## 0.1.3 탐색기 연동 안정화

[0.1.3 소스](https://github.com/Ahsrada/blink-copy/tree/0.1.3) · [Windows Sandbox 실행 기록](explorer-sandbox.md) · [데이터 보호 시험](safety.md) · [다중 선택 측정](benchmarks/selection-013.md)

같은 이름의 항목을 확인하는 동안 다른 파일을 계속 처리한다. 검증 중 진행률을 유지하며, 검증 직후 일시정지한 경우 스트림 목록을 재확인한다. 마지막 반영 뒤의 취소와 정리 실패를 구분한다. 탐색기 연동은 상위 경로의 정션과 불완전한 등록을 감지하면 Windows에 작업을 맡긴다.

디버그와 릴리스 전체 대상·기능 테스트가 각각 171건 통과했다. 실제 D·E 사이의 셸 선택 판정과 양방향 이동 등 3건을 별도로 확인했다. ZIP 파일 15개를 원본과 대조했다. EXE와 DLL의 SHA-256은 Sandbox 게스트가 실행한 파일과 일치한다. Windows 11, USB 재측정과 코드 서명은 이번 배포에 포함하지 않았다.

- EXE SHA-256 `CE6EAA4ADE6829423B9FAE746B11A461B34256D4175E35223C99C5D4D370B5AF`
- DLL SHA-256 `6BA9FB52F27A499B730CF3515D553881750B2132683BB0F096BE7AB0CB89D82C`
- ZIP SHA-256 `AAC6AF24413EB0C111E9644F562F713B88528AA3AC1770228A9FBBC4E1F40E6C`

## 0.1.2 탐색기의 같은 볼륨 이동

탐색기 연동에서 같은 볼륨의 이동은 Windows에 맡긴다. Blink Copy는 복사와 볼륨 간 이동을 처리한다. 여러 원본 중 하나라도 대상과 같은 볼륨이거나 판단이 불가능하면 탐색기가 전체 이동을 처리한다. [실행 취소 시험](benchmarks/explorer-undo.md)과 [탐색기 연동 범위](explorer-integration.md)에 근거와 제한을 기록했다.

배포 ZIP의 파일 15개를 압축 전 원본과 대조했다. ZIP에서 꺼낸 EXE와 DLL의 해시를 확인하고 Windows Sandbox의 탐색기 10.0.19041.6159에서 아래 네 작업을 시험했다. 게스트에서는 사용자 등록을 확인한 후 같은 항목을 게스트 시스템 범위에도 등록했다. 호스트에는 등록하지 않았다.

| 같은 볼륨에서 수행한 동작 | 처리 프로그램 | 직후 탐색기에서 Ctrl+Z 한 번 |
|---|---|---|
| Ctrl+C 후 Ctrl+V | Blink Copy | 복사본 유지, 앞선 Windows 시험 작업 취소 |
| Ctrl+X 후 Ctrl+V | Windows 탐색기 | 방금 이동한 파일만 원래 경로로 복귀 |
| Ctrl을 누르고 왼쪽 드래그 | Blink Copy | 복사본 유지, 앞선 Windows 시험 작업 취소 |
| 왼쪽 드래그 | Windows 탐색기 | 방금 이동한 파일만 원래 경로로 복귀 |

D 드라이브에서 E 드라이브로의 실제 셸 선택 데이터 검사를 포함해 셸 확장 테스트 15개와 화면 배치 테스트 2개가 통과했다. 포맷과 전체 대상 Clippy 검사도 통과했다. Windows 11은 시험하지 않았다.

- EXE SHA-256 `F97FCD4D70D99A3525736F6927D53AAA40769D873F643A668811E6279C035428`
- DLL SHA-256 `CBF091A970CC7D8A2ACC0A30DE455B95EA8F102763B24348EBF689ADC365B5B6`
- ZIP SHA-256 `D4000CD9ADCDED37DBDFBAAB7F0C4114A258DBB45B2403336CDDE4C51C4610FE`

## 0.1.1 진행 창 크기 조정

96 DPI에서 그래프를 408×80px로 조정했다. 기본 진행 창의 내용 영역은 448×196px다. [그래프 미리보기](images/progress.png)는 실제 렌더링 코드에 예시 데이터를 넣어 그렸다. 그래프와 레이아웃 테스트 4개, 포맷과 Clippy 검사를 통과했다. 탐색기에서의 복사·이동은 이번 패치에서 다시 시험하지 않았다.

배포 ZIP과 체크섬의 버전은 실행 파일의 제품 버전과 일치한다. 패키지의 파일 15개를 압축 전 원본과 대조했다.

- EXE SHA-256 `114E0189826DD332F82B46D5F54D2CAA4A35967EE6ED8545504182FA844BA5F5`
- DLL SHA-256 `70C226E1F086F1651111918453675A490EFE68C8DA77F67FDB4A50939C5F1F73`
- ZIP SHA-256 `F741B6A6D329C16FFA2F94989BFB23C770CFC1F26528EBC3510B1780BB7DCF79`

## 0.1.0 초기 평가판

[0.1.0 소스](https://github.com/Ahsrada/blink-copy/tree/0.1.0) · [빌드별 검증 기록](archive/release-0.1.0.md)

초기 평가판의 탐색기 표시 지연, 진행 창 변경, 메모리·핸들 사용량과 소형 파일 비교는 같은 버전 안에서 여러 차례 측정했다. 당시 기록은 실행 파일의 SHA-256으로 구분한다.
