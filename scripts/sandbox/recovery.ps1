Assert-GuestPaths $exe $guestData
$originalExe = $exe
$user = [Microsoft.Win32.Registry]::CurrentUser

function Assert-NativeAfterLoss([string]$Case) {
    Assert-TestGuest
    if (Test-Path -LiteralPath $product) { throw "Still installed at $product" }
    Assert-Registration $user $true
    Assert-Registration ([Microsoft.Win32.Registry]::LocalMachine) $true
    Write-ProbeLog "Absent $product with all four keys intact ($Case)"
    Invoke-RouteTest Paste Copy -Fallback $Case
    Invoke-RouteTest Drag Copy -Fallback $Case
    Assert-Registration $user $true
    Set-GuestMirror $false $originalExe
}

Invoke-RouteTest Paste Copy
Assert-GuestPaths $exe $guestData
if ($product -ne "$env:USERPROFILE\BlinkRoute") { throw 'Unexpected loaded installation' }
$held = "$env:USERPROFILE\BlinkLoaded"
$relocated = $false
try {
    [IO.Directory]::Move($product, $held)
    $relocated = $true
    Write-ProbeLog 'Moved a previously loaded installation with all keys intact'
} catch {
    if ($_.Exception.GetBaseException().HResult -notin -2147024891,-2147024864) { throw }
    [IO.File]::Move($exe, "$exe.held")
    Write-ProbeLog 'Loaded DLL locked the folder, removed only the EXE from its registered path'
}
try {
    Assert-Registration $user $true
    if (Test-Path -LiteralPath $exe) { throw 'Registered EXE still exists' }
    Invoke-RouteTest Paste Copy -Fallback Loaded
    Invoke-RouteTest Drag Copy -Fallback Loaded
} finally {
    if ($relocated) { [IO.Directory]::Move($held, $product) }
    else { [IO.File]::Move("$exe.held", $exe) }
}
Set-GuestRegistration $false
Set-GuestMirror $false
Install-GuestBuild BlinkRecovery
Set-GuestRegistration $true
function Assert-EnableRejected([string]$Case) {
    $before = Get-LaunchCount
    $other = Start-Process -FilePath $originalExe -ArgumentList 'default-copy enable' -WorkingDirectory $guestData -WindowStyle Hidden -PassThru
    try {
        if (!$other.WaitForExit(15000) -or $other.ExitCode -ne 1) { throw 'Expected live installation conflict' }
    } finally { $other.Dispose() }
    Assert-GuestLaunches $before 1 $Case
}

Assert-EnableRejected 'protected existing installation'
Assert-Registration $user $true
Write-ProbeLog 'PASS valid installation protected'

Set-GuestMirror $true
$moved = "$env:USERPROFILE\BlinkMoved"
Assert-GuestPaths $exe $guestData
if ($product -ne "$env:USERPROFILE\BlinkRecovery") { throw 'Unexpected recovery source' }
[IO.Directory]::Move($product, $moved)
Assert-NativeAfterLoss Moved

$movedExe = "$moved\blink-copy.exe"
Assert-GuestPaths $movedExe $guestData
$before = Get-LaunchCount
$app = Start-Process -FilePath $movedExe -WorkingDirectory $moved -WindowStyle Hidden -PassThru
try {
    if (!$app.WaitForInputIdle(15000)) { throw 'GUI did not start' }
    Wait-GuestCondition {
        try { Assert-Registration $user $false; return $true } catch { return $false }
    } 'Standalone start did not clear all stale keys'
} finally {
    if (!$app.HasExited -and !$app.CloseMainWindow()) { $app.Kill() }
    if (!$app.WaitForExit(10000)) { throw 'Guest GUI did not close' }
    $app.Dispose()
}
Assert-GuestLaunches $before 1 'moved GUI'
Install-GuestBuild BlinkMoved -Existing
Assert-Registration $user $false
Write-ProbeLog 'PASS moved GUI removed stale registration and stayed disabled'

Set-GuestRegistration $true
Set-GuestMirror $true
Assert-GuestPaths $exe $guestData
if ($product -ne "$env:USERPROFILE\BlinkMoved") { throw 'Unexpected recovery directory' }
foreach ($path in $exe, $dll) {
    $item = Get-Item -LiteralPath $path
    $expected = Get-FileHash -LiteralPath (Join-Path $PSScriptRoot $item.Name)
    if (($item.Attributes -band [IO.FileAttributes]::ReparsePoint) -or
        (Get-FileHash -LiteralPath $path).Hash -ne $expected.Hash) { throw "Unexpected recovery file: $path" }
    [IO.File]::Delete($path)
}
[IO.Directory]::Delete($product, $false)
Assert-NativeAfterLoss Deleted

$oldClass = @($registration.Keys)[0]
$key = $user.OpenSubKey($oldClass, $true)
try {
    $key.SetValue('Unexpected', 'protected')
    Assert-EnableRejected 'modified stale registration'
    if ($key.GetValue('Unexpected') -ne 'protected') { throw 'Modified key was overwritten' }
    $key.DeleteValue('Unexpected')
} finally { $key.Close() }
Assert-Registration $user $true
Write-ProbeLog 'PASS modified stale registration protected'
Install-GuestBuild BlinkRoute -Existing
Set-GuestRegistration $true
if ($user.OpenSubKey($oldClass)) { throw 'Old COM class survived recovery' }
Set-GuestMirror $true
Invoke-RouteTest Paste Copy
Write-ProbeLog 'PASS explicit enable replaced stale registration and routed copy to Blink'
