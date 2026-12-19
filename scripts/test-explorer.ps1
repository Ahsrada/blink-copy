<#
.SYNOPSIS
Run Blink Copy Explorer routing tests in a new offline Windows Sandbox.
.EXAMPLE
.\scripts\test-explorer.ps1
.EXAMPLE
.\scripts\test-explorer.ps1 -Suite Conflicts -BuildDir target\candidate\release
.DESCRIPTION
Without -BuildDir, build the project and test probes locally using rust.cmd.
An explicit -BuildDir must contain blink-copy.exe and blink_copy_shell.dll. The probe
defaults to examples\undo_probe.exe under that directory. -PrepareOnly stages
the files and validates the configuration without launching Windows Sandbox.
-Suite Links only needs the CLI. -SafetyProbePath optionally supplies the
compiled safety_cli test binary for All and Links. For Cloud, an explicit
-BuildDir also needs -CloudProbePath and -ShellProbePath (the two test binaries). -TimeoutSeconds is the
guest's test budget, excluding startup and shutdown.
Only the run's new result directory is writable by the guest. All registration,
Explorer input, test data and shutdown commands run inside the guest.
#>
[CmdletBinding()]
param(
    [string]$BuildDir,
    [string]$ProbePath,
    [string]$SafetyProbePath,
    [string]$CloudProbePath,
    [string]$ShellProbePath,
    [ValidateSet('All','Routes','Recovery','Transfers','Links','Conflicts','Large','Cloud')][string]$Suite = 'All',
    [ValidateRange(30,3600)][int]$TimeoutSeconds = 300,
    [switch]$RequireAll,
    [switch]$PrepareOnly
)

Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'
$project = [IO.Path]::GetFullPath((Join-Path $PSScriptRoot '..'))
$runId = [guid]::NewGuid().ToString('N')
$target = Join-Path $project 'target'
$runs = Join-Path $target 'explorer-tests'
$run = Join-Path $runs "$(Get-Date -Format yyyyMMdd-HHmmss)-$runId"
$toolsDir = Join-Path $run 'input'
$result = Join-Path $run 'result'
$configPath = Join-Path $run 'check.wsb'
$logPath = Join-Path $result 'history.log'
$statusPath = Join-Path $result 'status.txt'
. "$PSScriptRoot\build-paths.ps1"

function Get-OrdinaryFile([string]$Path) {
    $file = Get-Item -LiteralPath $Path -Force
    if ($file.PSIsContainer -or ($file.Attributes -band [IO.FileAttributes]::ReparsePoint) -or !$file.Length) {
        throw "Expected a nonempty regular file at $Path"
    }
    return $file.FullName
}

if (!$BuildDir) {
    Assert-CandidateDirectories $target
    Push-Location -LiteralPath $project
    try {
        $BuildDir = Join-Path $target 'candidate\release'
        if (!$ProbePath -and $Suite -in 'All','Routes','Recovery','Transfers') {
            & .\rust.cmd cargo build --frozen --release --target-dir target\candidate --features desktop --example undo_probe
            if ($LASTEXITCODE -ne 0) { throw 'Failed to build the Explorer history probe' }
        }
        if (!$SafetyProbePath -and $Suite -in 'All','Links') {
            $output = & .\rust.cmd cargo test --frozen --release --target-dir target\candidate --features desktop --test safety_cli --no-run --message-format=json
            if ($LASTEXITCODE -ne 0) { throw 'Failed to build the link tests' }
            $probes = @(foreach ($line in $output) {
                $artifact = $line | ConvertFrom-Json
                if ($artifact.reason -eq 'compiler-artifact' -and $artifact.target.name -eq 'safety_cli' -and $artifact.executable) {
                    $artifact.executable
                }
            })
            if ($probes.Count -ne 1) { throw 'Could not identify the safety_cli test binary' }
            $SafetyProbePath = $probes[0]
        }
        if ($Suite -in 'All','Cloud' -and (!$CloudProbePath -or !$ShellProbePath)) {
            $output = & .\rust.cmd cargo test --frozen --release --target-dir target\candidate --features desktop --bin blink-copy --lib --no-run --message-format=json
            if ($LASTEXITCODE -ne 0) { throw 'Failed to build the Cloud Files tests' }
            $tests = @{}
            foreach ($line in $output) {
                $artifact = $line | ConvertFrom-Json
                if ($artifact.reason -eq 'compiler-artifact' -and $artifact.profile.test -and $artifact.executable) {
                    $tests[$artifact.target.name] = $artifact.executable
                }
            }
            if (!$CloudProbePath) { $CloudProbePath = $tests['blink-copy'] }
            if (!$ShellProbePath) { $ShellProbePath = $tests['blink_copy_shell'] }
            if (!$CloudProbePath -or !$ShellProbePath) { throw 'Missing Cloud Files test executable' }
        }
        # Build the product last, with the same feature set as package.ps1.
        # Compiling examples in this command would unify dev-dependency features.
        & .\rust.cmd cargo build --frozen --release --target-dir target\candidate --bin blink-copy --lib --features desktop
        if ($LASTEXITCODE -ne 0) { throw 'Failed to build Blink Copy' }
    } finally { Pop-Location }
}

$artifacts = @{ 'blink-copy.exe' = Get-OrdinaryFile (Join-Path $BuildDir 'blink-copy.exe') }
$scripts = @('guest.ps1')
if ($Suite -notin 'Links','Cloud') {
    $scripts += 'explorer.ps1'
    $artifacts['blink_copy_shell.dll'] = Get-OrdinaryFile (Join-Path $BuildDir 'blink_copy_shell.dll')
}
if ($Suite -in 'All','Routes','Recovery','Transfers') {
    if (!$ProbePath) { $ProbePath = Join-Path $BuildDir 'examples\undo_probe.exe' }
    $artifacts['undo_probe.exe'] = Get-OrdinaryFile $ProbePath
}
if ($SafetyProbePath -and $Suite -in 'All','Links') {
    $artifacts['safety_cli.exe'] = Get-OrdinaryFile $SafetyProbePath
}
if ($Suite -in 'All','Cloud') {
    if ($CloudProbePath -and $ShellProbePath) {
        $artifacts['cloud-test.exe'] = Get-OrdinaryFile $CloudProbePath
        $artifacts['shell_probe.exe'] = Get-OrdinaryFile $ShellProbePath
    } elseif ($Suite -eq 'Cloud') { throw 'Specify -CloudProbePath and -ShellProbePath with -BuildDir' }
}
if ($Suite -in 'All','Routes','Recovery') { $scripts += 'routes.ps1' }
if ($Suite -in 'All','Recovery') { $scripts += 'recovery.ps1' }
if ($Suite -in 'All','Routes','Conflicts','Transfers') { $scripts += 'conflicts.ps1' }
if ($Suite -in 'All','Transfers') { $scripts += 'extra-transfers.ps1' }
if ($Suite -in 'All','Links') { $scripts += 'link-checks.ps1' }
if ($Suite -in 'All','Large') { $scripts += 'large-selection.ps1' }

foreach ($folder in $target, $runs, $run, $toolsDir, $result) {
    if ($folder -notin $target, $runs -or !(Test-Path -LiteralPath $folder)) {
        [void](New-Item -ItemType Directory -Path $folder)
    }
    Assert-OrdinaryDirectory $folder
}
foreach ($name in $artifacts.Keys) {
    [IO.File]::Copy($artifacts[$name], (Join-Path $toolsDir $name), $false)
}
foreach ($name in $scripts) {
    $code = [IO.File]::ReadAllText((Get-OrdinaryFile "$PSScriptRoot\sandbox\$name"))
    [void][scriptblock]::Create($code)
    # Windows PowerShell 5.1 in the guest needs a BOM for UTF-8 sources.
    [IO.File]::WriteAllText((Join-Path $toolsDir $name), $code, [Text.Encoding]::UTF8)
}
[IO.File]::WriteAllText("$toolsDir\run-id.txt", $runId)
$configuration = @"
<Configuration>
  <VGpu>Disable</VGpu>
  <Networking>Disable</Networking>
  <ClipboardRedirection>Disable</ClipboardRedirection>
  <AudioInput>Disable</AudioInput>
  <VideoInput>Disable</VideoInput>
  <PrinterRedirection>Disable</PrinterRedirection>
  <MappedFolders>
    <MappedFolder>
      <HostFolder>$([Security.SecurityElement]::Escape($toolsDir))</HostFolder>
      <SandboxFolder>C:\BlinkTools</SandboxFolder>
      <ReadOnly>true</ReadOnly>
    </MappedFolder>
    <MappedFolder>
      <HostFolder>$([Security.SecurityElement]::Escape($result))</HostFolder>
      <SandboxFolder>C:\BlinkResult</SandboxFolder>
      <ReadOnly>false</ReadOnly>
    </MappedFolder>
  </MappedFolders>
  <LogonCommand>
    <Command>powershell.exe -NoProfile -STA -WindowStyle Hidden -ExecutionPolicy Bypass -File C:\BlinkTools\guest.ps1 -RunId $runId -Suite $Suite -TimeoutSeconds $TimeoutSeconds</Command>
  </LogonCommand>
</Configuration>
"@
[void][xml]$configuration
[IO.File]::WriteAllText($configPath, $configuration, [Text.Encoding]::UTF8)
Write-Host "Sandbox configuration: $configPath"
if ($PrepareOnly) { return }

$sandbox = "$env:SystemRoot\System32\WindowsSandbox.exe"
if (![IO.File]::Exists($sandbox)) { throw 'Windows Sandbox is required.' }
if (Get-Process -Name WindowsSandbox,WindowsSandboxClient -ErrorAction SilentlyContinue) {
    throw 'Close the existing Windows Sandbox before starting this test.'
}
Write-Host "Guest log: $logPath"
$child = Start-Process -FilePath $sandbox -ArgumentList ('"' + $configPath + '"') -WindowStyle Hidden -PassThru
$timer = [Diagnostics.Stopwatch]::StartNew()
try {
    while (![IO.File]::Exists($logPath)) {
        if ($child.HasExited) { throw 'Windows Sandbox exited before the guest script started.' }
        if ($timer.Elapsed.TotalSeconds -ge 90) { throw "No guest startup log at $logPath" }
        Start-Sleep -Milliseconds 500
    }
    $timer.Restart()
    do {
        Start-Sleep -Milliseconds 500
        if ($child.HasExited -and ![IO.File]::Exists($statusPath)) { throw 'Sandbox exited without a test result.' }
        if ($timer.Elapsed.TotalSeconds -ge ($TimeoutSeconds + 10)) {
            throw "Sandbox timed out. Check $logPath and close the test Sandbox if still running."
        }
    } until ([IO.File]::Exists($statusPath))
    $status = [IO.File]::ReadAllText((Get-OrdinaryFile $statusPath)).Trim()
    if (!$child.WaitForExit(120000)) { throw 'The test finished but Windows Sandbox did not exit.' }
} finally {
    $child.Dispose()
    if ([IO.File]::Exists($logPath)) { Get-Content -LiteralPath (Get-OrdinaryFile $logPath) -Encoding UTF8 }
}
switch ($status) {
    'PASS' { Write-Host "PASS Explorer sandbox ($Suite)" }
    'PASS_WITH_SKIPS' {
        if ($RequireAll) { throw "Explorer sandbox ($Suite) skipped required checks. See $logPath" }
        Write-Warning "Explorer sandbox ($Suite) finished with skipped checks. See $logPath"
    }
    default { throw "Explorer sandbox ($Suite) failed. See $logPath" }
}
