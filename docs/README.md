# Blink Copy 문서 안내

**처음 사용한다면 [설치와 첫 작업](guide.md#설치와-첫-작업)부터, Windows 11에서 개발을 이어간다면 [루트의 plans.md](../plans.md)부터 읽으세요.** 개발 현황과 남은 작업은 `plans.md` 한 곳에서 갱신합니다.

## 사용과 문제 해결

| 궁금한 점 | 읽을 문서 |
| --- | --- |
| 설치, OneDrive 복사, 충돌 처리, 설정과 명령줄 | [사용 설명서](guide.md) |
| 탐색기에서 누가 복사하고 이동하는가 | [연동 조건](explorer-integration.md) · [Ctrl+Z 시험](benchmarks/explorer-undo.md) |
| 연동을 껐는데 DLL이 사용 중이라고 나오는 경우 | [업데이트와 제거](guide.md#연동-해제와-제거) · [등록과 DLL 수명](explorer-integration.md#연동-해제와-dll-수명) |
| 오류·취소 후 원본, 대상과 백업의 상태 | [파일 반영과 복구](transfer.md#반영-순서) · [보호 시험](safety.md#실패와-복구) |
| 배포 파일의 버전, 해시와 고지 | [버전별 검증 기록](release.md) · [제3자 고지](third-party.md) |

## 개발과 검증

| 작업 | 시작 문서 |
| --- | --- |
| 새 PC 준비, 구현 현황과 다음 작업 | [개발 원칙](../AGENTS.md) · [Windows 11 인계](../plans.md) |
| Rust 도구 설치, 빌드, 자동 시험과 패키지 생성 | [개발 환경](development.md) · [소스 위치](development.md#수정할-코드-찾기) |
| 탐색기 붙여넣기, 드래그와 Cloud Files 시험 | [Windows Sandbox 실행과 판정](explorer-sandbox.md) |
| 설정에서 수동 업데이트하기 | [사용 방법](guide.md#설정에서-업데이트하기) · [파일 검증과 복구](update.md) |
| 이동·덮어쓰기·검증·재시도 로직 변경 | [복사·이동 규칙](transfer.md) · [데이터 보호 시험](safety.md) |
| 성능 비교와 기존 결과 확인 | [벤치마크 실행 조건](benchmarking.md) · [시험 기록과 원자료](benchmarks/README.md) · [선행연구와 적용 후보](research.md) |

## 과거 설계와 이력

[초기 설계 사양](rust-win32-file-copy.md), [초기 목표](archive/goal.md), [0.1.4까지의 진행표](archive/roadmap.md), [0.1.0 빌드별 검증 기록](archive/release-0.1.0.md)은 당시 의사 결정과 수치를 추적하기 위해 보관합니다. 문서 안의 PC별 경로와 명령은 당시 시험 환경을 기준으로 합니다.
