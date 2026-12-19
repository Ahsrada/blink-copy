param(
    [Parameter(Mandatory)][string]$Exe,
    [Parameter(Mandatory)][string]$WorkRoot
)

$ErrorActionPreference = 'Stop'
Assert-GuestPaths $Exe $WorkRoot

function Invoke-LinkCase([string]$Operation, [string]$Source, [string]$Destination, [int]$Expected = 1) {
    $start = [Diagnostics.ProcessStartInfo]::new()
    $start.FileName = $Exe
    $start.Arguments = "$Operation ""$Source"" ""$Destination"""
    $start.UseShellExecute = $false
    $start.CreateNoWindow = $true
    $child = [Diagnostics.Process]::Start($start)
    try {
        if (-not $child.WaitForExit(10000)) {
            $child.Kill()
            throw "Link check timed out: $($start.Arguments)"
        }
        if ($child.ExitCode -ne $Expected) {
            throw "Expected exit $Expected, got $($child.ExitCode): $($start.Arguments)"
        }
    } finally {
        $child.Dispose()
    }
}

# Keep every path (including the referents) on the guest's local NTFS volume.
$root = Join-Path $WorkRoot ('links-' + [guid]::NewGuid().ToString('N'))
foreach ($dir in 'links', 'protected\child', 'out', 'control') {
    [void][IO.Directory]::CreateDirectory("$root\$dir")
}
$source = "$root\incoming.bin"
$guard = "$root\protected\guard.bin"
$fileLink = "$root\links\incoming.bin"
$dirLink = "$root\links\folder"
$junction = "$root\links\junction"
[IO.File]::WriteAllText($source, 'incoming')
[IO.File]::WriteAllText($guard, 'protected')
New-Item -ItemType SymbolicLink -Path $fileLink -Value $guard | Out-Null
New-Item -ItemType SymbolicLink -Path $dirLink -Value "$root\protected" | Out-Null
New-Item -ItemType Junction -Path $junction -Value "$root\protected" | Out-Null

# Confirm the packaged CLI actually works before treating exit 1 as a refusal.
Invoke-LinkCase 'copy --verify' $source "$root\control" 0
if ([IO.File]::ReadAllText("$root\control\incoming.bin") -cne 'incoming') {
    throw 'Link check control copy differs from source.'
}
foreach ($operation in 'copy', 'move') {
    Invoke-LinkCase $operation $fileLink "$root\out"
    Invoke-LinkCase $operation $dirLink "$root\out"
    Invoke-LinkCase $operation "$dirLink\guard.bin" "$root\out"
    Invoke-LinkCase $operation $source $dirLink
    Invoke-LinkCase $operation $source "$dirLink\child"
    Invoke-LinkCase $operation $source "$junction\child"
    Invoke-LinkCase "$operation --overwrite" $source "$root\links"
    Invoke-LinkCase "$operation --verify" "$root\links" "$root\out"
    [IO.Directory]::Delete("$root\out\links")

    if ((Get-Item -LiteralPath $fileLink).LinkType -ne 'SymbolicLink' -or
        (Get-Item -LiteralPath $dirLink).LinkType -ne 'SymbolicLink' -or
        (Get-Item -LiteralPath $junction).LinkType -ne 'Junction' -or
        [IO.File]::ReadAllText($source) -cne 'incoming' -or
        [IO.File]::ReadAllText($guard) -cne 'protected' -or
        [IO.File]::ReadAllText($fileLink) -cne 'protected' -or
        [IO.File]::ReadAllText("$dirLink\guard.bin") -cne 'protected') {
        throw "$operation changed a link, the source or the protected file."
    }
    foreach ($dir in 'out', 'protected\child') {
        if ([IO.Directory]::GetFileSystemEntries("$root\$dir").Length -ne 0) {
            throw "$operation left unexpected files in $dir."
        }
    }
    if ([IO.Directory]::GetFileSystemEntries("$root\protected").Length -ne 2 -or
        [IO.Directory]::GetFileSystemEntries("$root\links").Length -ne 3) {
        throw "$operation changed the protected or linked directory."
    }
    Write-ProbeLog "PASS $operation refused file and directory symlinks, linked ancestors, junctions and linked overwrite targets."
}

# Cargo embeds the host binary path. Override it only for this test process,
# and keep even the integration test's temporary files inside the guest.
$probe = Join-Path $PSScriptRoot 'safety_cli.exe'
if (![IO.File]::Exists($probe)) {
    Write-ProbeLog 'SKIP Rust symlink tests including the late-link race (supply -SafetyProbePath).'
    return
}
$start = [Diagnostics.ProcessStartInfo]::new()
$start.FileName = $probe
$start.Arguments = '--ignored symlink --test-threads=1'
$start.WorkingDirectory = $root
$start.UseShellExecute = $false
$start.CreateNoWindow = $true
$start.RedirectStandardOutput = $true
$start.RedirectStandardError = $true
$start.EnvironmentVariables['BLINK_SANDBOX_EXE'] = $Exe
$start.EnvironmentVariables['TEMP'] = $root
$start.EnvironmentVariables['TMP'] = $root
$child = [Diagnostics.Process]::Start($start)
try {
    $stdout = $child.StandardOutput.ReadToEndAsync()
    $stderr = $child.StandardError.ReadToEndAsync()
    if (!$child.WaitForExit(30000)) {
        $child.Kill()
        throw 'Rust symlink tests timed out.'
    }
    Write-ProbeLog ($stdout.Result + $stderr.Result).Trim()
    if ($child.ExitCode -ne 0 -or $stdout.Result -notmatch 'test result: ok\. 2 passed; 0 failed;') {
        throw "Expected both Rust symlink tests to pass (exit $($child.ExitCode))."
    }
    Write-ProbeLog 'PASS both Rust symlink tests including a link created while the copy was in flight.'
} finally {
    $child.Dispose()
}
