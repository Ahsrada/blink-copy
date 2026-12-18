@echo off
setlocal EnableExtensions DisableDelayedExpansion
cd /d "%~dp0" || exit /b 1
set "RUSTUP_HOME=%CD%\.tools\rustup"
set "CARGO_HOME=%CD%\.tools\cargo"
set "CARGO_TARGET_DIR=%CD%\target"
set "TEMP=%CD%\.tools\tmp"
set "TMP=%TEMP%"
if not exist "%TEMP%\" mkdir "%TEMP%" || exit /b 1

rem Do not inherit compiler or linker overrides from another Rust environment.
for %%V in (
    RUSTUP_TOOLCHAIN RUSTC RUSTDOC RUSTC_WRAPPER RUSTC_WORKSPACE_WRAPPER
    RUSTFLAGS CARGO_ENCODED_RUSTFLAGS CARGO_BUILD_RUSTFLAGS CARGO_BUILD_RUSTC
    CARGO_BUILD_RUSTC_WRAPPER CARGO_BUILD_RUSTC_WORKSPACE_WRAPPER
    CARGO_BUILD_TARGET CARGO_BUILD_TARGET_DIR CARGO_BUILD_BUILD_DIR
    CARGO_TARGET_X86_64_PC_WINDOWS_GNU_RUNNER CARGO_TARGET_X86_64_PC_WINDOWS_GNU_RUSTFLAGS
) do set "%%V="

if /i "%~1"=="setup" goto setup
if "%~1"=="" goto usage
if not exist "%CARGO_HOME%\bin\rustup.exe" goto usage
set "RUSTUP_AUTO_INSTALL=0"
set "RUST_BIN="
for /f "delims=" %%I in ('.tools\cargo\bin\rustup.exe which rustc') do set "RUST_BIN=%%~dpI"
if not defined RUST_BIN goto usage
set "MINGW_BIN=%RUST_BIN%..\lib\rustlib\x86_64-pc-windows-gnu\bin\self-contained"
set "CARGO_TARGET_X86_64_PC_WINDOWS_GNU_LINKER=%MINGW_BIN%\x86_64-w64-mingw32-gcc.exe"
set "PATH=%RUST_BIN%;%MINGW_BIN%;%CARGO_HOME%\bin;%PATH%"
%*
exit /b %errorlevel%

:setup
rem Use standalone rustup without running the user-wide Windows installer.
set "SHA256=0dc87b5146cae6cc2f7dd73ba0c44d5937cdbb50b3937d6a5bb3b9a8f303876b"
set "URL=https://static.rust-lang.org/rustup/archive/1.29.4/x86_64-pc-windows-msvc/rustup-init.exe"
if not exist ".tools\cargo\bin\" mkdir ".tools\cargo\bin" || exit /b 1
if exist ".tools\cargo\bin\rustup.exe" (
    call :verify .tools\cargo\bin\rustup.exe && goto install
)
curl.exe --fail --silent --show-error --location "%URL%" -o .tools\cargo\bin\rustup.download || exit /b 1
call :verify .tools\cargo\bin\rustup.download || (
    echo Rustup SHA-256 verification failed. 1>&2
    exit /b 1
)
move /y .tools\cargo\bin\rustup.download .tools\cargo\bin\rustup.exe >nul || exit /b 1

:install
.tools\cargo\bin\rustup.exe set default-host x86_64-pc-windows-gnu || exit /b 1
.tools\cargo\bin\rustup.exe toolchain install --no-self-update
exit /b %errorlevel%

:verify
certutil.exe -hashfile "%~1" SHA256 | findstr.exe /i /x "%SHA256%" >nul
exit /b %errorlevel%

:usage
echo Run .\rust.cmd setup, then .\rust.cmd cargo build 1>&2
exit /b 1
