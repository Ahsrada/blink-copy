# Entrypoint for test-explorer.ps1. All data and registrations are disposable.
param(
    [Parameter(Mandatory)][ValidatePattern('^[a-f0-9]{32}$')][string]$RunId,
    [Parameter(Mandatory)][ValidateSet('All','Routes','Transfers','Links','Conflicts','Large')][string]$Suite,
    [Parameter(Mandatory)][ValidateRange(30,3600)][int]$TimeoutSeconds,
    [switch]$Watchdog
)

$ErrorActionPreference = 'Stop'
function Assert-TestGuest {
    if ($env:USERNAME -ne 'WDAGUtilityAccount' -or $env:USERPROFILE -ne 'C:\Users\WDAGUtilityAccount' -or
        $PSScriptRoot -ne 'C:\BlinkTools' -or ![IO.Directory]::Exists('C:\BlinkResult') -or
        [IO.File]::ReadAllText('C:\BlinkTools\run-id.txt') -cne $RunId) {
        throw 'Expected the isolated Windows Sandbox created by test-explorer.ps1.'
    }
}

function Assert-GuestPaths([string]$Exe, [string]$WorkRoot) {
    Assert-TestGuest
    if ($WorkRoot -ne "$env:USERPROFILE\BlinkFixtures" -or
        $Exe -notin "$env:USERPROFILE\BlinkRoute\blink-copy.exe","$env:USERPROFILE\BlinkUpgrade\blink-copy.exe") {
        throw 'Expected local test fixtures and executable in the guest profile.'
    }
    foreach ($path in $env:USERPROFILE, $WorkRoot, (Split-Path -Parent $Exe), $Exe) {
        if ([IO.File]::GetAttributes($path) -band [IO.FileAttributes]::ReparsePoint) {
            throw "Unexpected redirected guest path: $path"
        }
    }
}

function Write-ProbeLog([string]$Message) {
    Add-Content -LiteralPath 'C:\BlinkResult\history.log' -Encoding UTF8 -Value ("{0:HH:mm:ss.fff} {1}" -f (Get-Date), $Message)
}

function Assert-Registration($Hive, [bool]$Enabled) {
    foreach ($path in $registration.Keys) {
        $key = $Hive.OpenSubKey($path)
        try {
            if (!$Enabled) {
                if ($key) { throw "Unexpected registration in $Hive\$path" }
                continue
            }
            $values = $registration[$path]
            if (!$key -or $key.ValueCount -ne $values.Count) { throw "Invalid registration in $Hive\$path" }
            foreach ($name in $values.Keys) {
                if ($key.GetValue($name) -ne $values[$name] -or $key.GetValueKind($name) -ne 'String') {
                    throw "Unexpected value '$name' in $Hive\$path"
                }
            }
        } finally { if ($key) { $key.Close() } }
    }
}

function Set-GuestRegistration([bool]$Enabled) {
    $verb = if ($Enabled) { 'enable' } else { 'disable' }
    $prior = Get-LaunchCount
    $child = Start-Process -FilePath $exe -ArgumentList "default-copy $verb" -WorkingDirectory $product -WindowStyle Hidden -PassThru
    try {
        if (!$child.WaitForExit(15000) -or $child.ExitCode -ne 0) { throw "default-copy $verb failed" }
    } finally { $child.Dispose() }
    Assert-GuestLaunches $prior 1 "default-copy $verb"
    Assert-Registration ([Microsoft.Win32.Registry]::CurrentUser) $Enabled
    Write-ProbeLog "PASS default-copy $verb verified all four guest HKCU keys"
}

# WDAG can run elevated Explorer, which ignores per-user COM activation.
# Mirror only the four verified keys in this disposable guest.
function Set-GuestMirror([bool]$Enabled) {
    Assert-GuestPaths $exe $guestData
    $machine = [Microsoft.Win32.Registry]::LocalMachine
    Assert-Registration $machine (!$Enabled)
    if ($Enabled) {
        Assert-Registration ([Microsoft.Win32.Registry]::CurrentUser) $true
        foreach ($path in $registration.Keys) {
            $key = $machine.CreateSubKey($path)
            try {
                foreach ($name in $registration[$path].Keys) { $key.SetValue($name, $registration[$path][$name]) }
            } finally { $key.Close() }
        }
    } else {
        $paths = @($registration.Keys)
        [array]::Reverse($paths)
        foreach ($path in $paths) { $machine.DeleteSubKey($path, $true) }
    }
    Assert-Registration $machine $Enabled
    [GuestWindow]::SHChangeNotify(0x08000000, 0, [IntPtr]::Zero, [IntPtr]::Zero)
    Start-Sleep -Seconds 1
    Write-ProbeLog "Guest-only HKLM mirror enabled=$Enabled"
}

function Install-GuestBuild([ValidateSet('BlinkRoute','BlinkUpgrade')][string]$Folder) {
    $script:product = Join-Path $env:USERPROFILE $Folder
    $script:exe = Join-Path $product 'blink-copy.exe'
    $script:dll = Join-Path $product 'blink_copy_shell.dll'
    [void](New-Item -ItemType Directory -Path $product)
    $files = @($exe)
    if ($Suite -ne 'Links') { $files += $dll }
    foreach ($path in $files) {
        [IO.File]::Copy((Join-Path $PSScriptRoot (Split-Path -Leaf $path)), $path)
        Write-ProbeLog "$path SHA256=$((Get-FileHash -LiteralPath $path).Hash)"
    }
    Assert-GuestPaths $exe $guestData
    if ($Suite -eq 'Links') { return }
    $clsid = '{A87B7B76-6C8B-4417-A42B-C43D21124497}'
    $class = "Software\Classes\CLSID\$clsid"
    $script:registration = [ordered]@{
        $class = @{ '' = 'Blink Copy'; 'BlinkCopy.Owner' = $exe }
        "$class\InprocServer32" = @{ '' = $dll; ThreadingModel = 'Apartment' }
    }
    foreach ($kind in 'Directory','Drive') {
        $registration["Software\Classes\$kind\shellex\DragDropHandlers\Ahsrada.BlinkCopy"] = @{
            '' = $clsid; 'BlinkCopy.Owner' = $exe
        }
    }
    Assert-Registration ([Microsoft.Win32.Registry]::CurrentUser) $false
}

function Complete-GuestRun([string]$Result) {
    Assert-TestGuest
    try {
        Write-ProbeLog "END $Result"
        [IO.File]::WriteAllText("C:\BlinkResult\status-$PID.tmp", $Result)
        [IO.File]::Move("C:\BlinkResult\status-$PID.tmp", 'C:\BlinkResult\status.txt')
    } finally {
        # Both this process and the timeout helper run in the same disposable VM.
        & "$env:SystemRoot\System32\shutdown.exe" /s /t 0
    }
}

Assert-TestGuest
if ($Watchdog) {
    Start-Sleep -Seconds $TimeoutSeconds
    if (![IO.File]::Exists('C:\BlinkResult\status.txt')) { Complete-GuestRun 'TIMEOUT' }
    return
}
if ([IO.Directory]::GetFileSystemEntries('C:\BlinkResult').Length) { throw 'Expected a fresh result folder' }
$status = 'FAIL'
try {
    Write-ProbeLog "Suite=$Suite run=$RunId OS=$([Environment]::OSVersion.Version)"
    # A blocked COM or storage call cannot prevent this independent timeout.
    $argsLine = "-NoProfile -ExecutionPolicy Bypass -File C:\BlinkTools\guest.ps1 -Watchdog -RunId $RunId -Suite $Suite -TimeoutSeconds $TimeoutSeconds"
    Start-Process -FilePath "$PSHOME\powershell.exe" -ArgumentList $argsLine -WindowStyle Hidden
    $guestData = Join-Path $env:USERPROFILE 'BlinkFixtures'
    [void](New-Item -ItemType Directory -Path $guestData)
    Install-GuestBuild BlinkRoute
    if ($Suite -in 'All','Links') {
        & "$PSScriptRoot\link-checks.ps1" -Exe $exe -WorkRoot $guestData
        Write-ProbeLog 'PASS link checks'
    }
    if ($Suite -ne 'Links') {
        Write-ProbeLog "Explorer=$((Get-Item $env:windir\explorer.exe).VersionInfo.FileVersion)"
        . "$PSScriptRoot\explorer.ps1"
        Set-GuestRegistration $true
        Set-GuestMirror $true
    }
    if ($Suite -in 'All','Routes') {
        . "$PSScriptRoot\routes.ps1"
        foreach ($gesture in 'Paste','Drag') {
            foreach ($action in 'Copy','Move') { Invoke-RouteTest $gesture $action }
        }
        Invoke-RouteTest Paste Copy -Batch
        Invoke-RouteTest Paste Copy -Fallback SourceJunction
        Invoke-RouteTest Paste Copy -Fallback TargetJunction

        # The DLL has already been loaded. Leave the server and both handler
        # entries intact, but remove the owner of the test CLSID temporarily.
        Assert-GuestPaths $exe $guestData
        $user = [Microsoft.Win32.Registry]::CurrentUser
        Assert-Registration $user $true
        $class = $user.OpenSubKey(@($registration.Keys)[0], $true)
        try {
            $class.DeleteValue('BlinkCopy.Owner')
            Invoke-RouteTest Paste Copy -Fallback MissingOwner
        } finally {
            try { $class.SetValue('BlinkCopy.Owner', $exe) } finally { $class.Close() }
        }
        Assert-Registration $user $true
    }
    if ($Suite -in 'All','Routes','Conflicts') {
        & "$PSScriptRoot\conflicts.ps1" -Exe $exe -WorkRoot $guestData
    }
    if ($Suite -in 'All','Transfers') {
        & "$PSScriptRoot\extra-transfers.ps1" -Exe $exe -WorkRoot $guestData
    }
    if ($Suite -in 'All','Large') {
        & "$PSScriptRoot\large-selection.ps1"
    }
    if ($Suite -ne 'Links') { Set-GuestRegistration $false }
    if ($Suite -in 'All','Routes') {
        # Explorer may still hold the DLL. With HKCU gone, native undo must work.
        Invoke-RouteTest Paste Copy -Fallback Disabled
        Set-GuestMirror $false
        Set-GuestRegistration $true
        Set-GuestMirror $true
        Invoke-RouteTest Paste Copy
        Set-GuestRegistration $false
        Write-ProbeLog 'PASS disable and re-register in the same Explorer session'
        Set-GuestMirror $false

        # An upgrade in a different folder must not run the old cached DLL.
        Install-GuestBuild BlinkUpgrade
        Set-GuestRegistration $true
        Set-GuestMirror $true
        Invoke-RouteTest Paste Copy
        # Hold the new process at a real prompt so its executable path can
        # be inspected even if the old DLL is still mapped in Explorer.
        & "$PSScriptRoot\conflicts.ps1" -Exe $exe -WorkRoot $guestData -CancelOnly
        Set-GuestRegistration $false
        Write-ProbeLog 'PASS re-register under a new path and use the new handler'
    }
    if ($Suite -ne 'Links') { Set-GuestMirror $false }
    $status = if (Select-String -LiteralPath 'C:\BlinkResult\history.log' -SimpleMatch 'SKIP ' -Quiet) {
        'PASS_WITH_SKIPS'
    } else { 'PASS' }
} catch {
    Write-ProbeLog "FAIL $_ $($_.ScriptStackTrace)"
    Get-Process | Where-Object { $_.MainWindowTitle } | ForEach-Object {
        Write-ProbeLog "Guest window $($_.ProcessName) $($_.MainWindowTitle)"
    }
} finally {
    if ($traceId) { Unregister-Event -SourceIdentifier $traceId -ErrorAction SilentlyContinue }
    Complete-GuestRun $status
}
