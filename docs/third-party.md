# Blink Copy 제3자 소프트웨어 고지

Blink Copy 자체 코드는 [MIT 라이선스](../LICENSE)를 따릅니다. 이 문서에는 Windows x64 실행 파일과 탐색기 연동 DLL에 사용하는 제3자 구성 요소와 원문 고지를 정리했습니다. 대상은 `x86_64-pc-windows-gnu`이며 기본 빌드와 `desktop` 빌드를 모두 포함합니다.

배포 ZIP의 `third-party.html`에는 아래의 원문 고지를 모아 두었습니다. 저장소의 [원본 파일](licenses/)은 패키지를 만들 때 사용합니다.

## Windows API

[Microsoft의 Rust for Windows](https://github.com/microsoft/windows-rs)에서 제공하는 다음 세 패키지는 모두 `MIT OR Apache-2.0`입니다. 세 패키지의 라이선스 파일이 동일하므로 [MIT 원문](licenses/windows-rs-MIT.txt)과 [Apache 2.0 원문](licenses/windows-rs-Apache-2.0.txt)을 한 부씩 수록했습니다.

| 패키지와 출처 | 버전 | 용도 |
|---|---|---|
| [windows-sys](https://crates.io/crates/windows-sys/0.60.2) | 0.60.2 | 파일 시스템, 클립보드, 셸, 창과 컨트롤 등 Windows API의 함수·자료형·상수 선언 |
| [windows-targets](https://crates.io/crates/windows-targets/0.53.5) | 0.53.5 | 대상 플랫폼에 맞는 Windows 가져오기 라이브러리 선택 |
| [windows_x86_64_gnu](https://crates.io/crates/windows_x86_64_gnu/0.53.1) | 0.53.1 | Windows x64 GNU용 가져오기 라이브러리 제공 |

## 수동 업데이트

다음 패키지에 적용한 [MIT 라이선스와 저작권 고지](licenses/rust-dependencies.txt)는 `Cargo.lock`에 기록된 각 배포본에서 가져왔습니다.

| 용도 | 패키지와 버전 |
|---|---|
| GitHub 릴리스 정보 읽기 | [serde_json 1.0.157](https://crates.io/crates/serde_json/1.0.157), [serde_core 1.0.230](https://crates.io/crates/serde_core/1.0.230), [itoa 1.0.19](https://crates.io/crates/itoa/1.0.19), [memchr 2.8.4](https://crates.io/crates/memchr/2.8.4), [zmij 1.0.23](https://crates.io/crates/zmij/1.0.23) |
| ZIP 구조 확인과 압축 해제 | [rawzip 0.5.3](https://crates.io/crates/rawzip/0.5.3), [miniz_oxide 0.8.9](https://crates.io/crates/miniz_oxide/0.8.9), [adler2 2.0.1](https://crates.io/crates/adler2/2.0.1) |

## 표준 라이브러리와 런타임

| 구성 요소 | 버전 | 용도와 원문 |
|---|---|---|
| [Rust 표준 라이브러리](https://rust-lang.org/policies/licenses/) | 1.100.1 (`20ddd0171`) | 파일 입출력, 메모리 관리, 스레드와 동기화에 사용합니다. 기본 조건은 [Apache 2.0](licenses/rust-Apache-2.0.txt) 또는 [MIT](licenses/rust-MIT.txt)입니다. [저작권자와 구성 요소별 고지](licenses/rust-COPYRIGHT-library.html), [Unicode 3.0](licenses/rust-Unicode-3.0.txt), [LLVM 예외](licenses/rust-LLVM-exception.txt)를 함께 수록했습니다. |
| [MinGW-w64 런타임](https://github.com/mingw-w64/mingw-w64/blob/v12.0.0/COPYING.MinGW-w64-runtime/COPYING.MinGW-w64-runtime.txt) | [rt_v12-rev2](https://github.com/niXman/mingw-builds-binaries/releases/tag/14.2.0-rt_v12-rev2) | Windows 실행 파일의 시작 코드와 C 런타임 지원에 사용합니다. [프로젝트의 런타임 고지 원문](licenses/COPYING.MinGW-w64-runtime.txt)에 부분별 조건이 실려 있습니다. |
| [GCC 런타임 라이브러리](https://github.com/gcc-mirror/gcc/blob/releases/gcc-14.2.0/COPYING.RUNTIME) | 14.2.0 | 예외 처리 중 호출 스택 정리에 사용합니다. [Rust 배포본의 GNU 구성 요소 안내](licenses/rust-mingw-README.txt), [GPL 버전 3](licenses/gcc-COPYING3.txt), [GCC 런타임 라이브러리 예외 3.1](licenses/gcc-COPYING.RUNTIME.txt)을 수록했습니다. |

Rust 표준 라이브러리의 기본 저작권자 표기는 [The Rust Project Developers](https://thanks.rust-lang.org)입니다. 동봉된 표준 라이브러리 고지는 해당 릴리스의 전체 표준 라이브러리와 그 빌드에 쓰인 외부 구성 요소를 다루므로 Windows 실행 파일에서 실제 사용하는 범위보다 넓습니다.

## 확인 기준

패키지 버전은 `Cargo.lock`과 아래 명령의 결과를 대조했습니다. 예제와 검증 도구에서만 사용하는 `blake3`는 배포용 Cargo 의존성에서 제외했습니다.

```powershell
.\rust.cmd cargo tree --frozen -e normal --target x86_64-pc-windows-gnu
.\rust.cmd cargo tree --frozen -e normal --target x86_64-pc-windows-gnu --features desktop
.\rust.cmd rustc -Vv
.\rust.cmd rustc --print sysroot
```

Rust와 GCC 고지는 프로젝트 전용 Rust 배포본의 `share/doc`에서 가져왔습니다. [Windows GNU 대상 설명](https://doc.rust-lang.org/rustc/platform-support/windows-gnu.html)과 동봉된 GCC의 `-v` 출력으로 런타임 계열을 확인했습니다. MinGW-w64 고지는 공식 v12.0.0 저장소의 원본 파일과 Git 객체 식별자 `ca6a077e24b81d4f0ae9b952b6fbcaf370a78d6a`를 대조했습니다.
