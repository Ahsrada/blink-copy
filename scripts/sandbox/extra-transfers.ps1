param(
    [Parameter(Mandatory)][string]$Exe,
    [Parameter(Mandatory)][string]$WorkRoot
)

$ErrorActionPreference = 'Stop'
Assert-GuestPaths $Exe $WorkRoot

function Assert-GuestMove($Source, $Target, $Names, $Mode) {
    if ([IO.Directory]::GetFileSystemEntries($Source).Length -ne 0) {
        throw "$Mode left source items behind."
    }
    foreach ($name in $Names) {
        $path = Join-Path $Target $name
        if ([IO.File]::ReadAllText($path) -cne "data $Mode $name" -or
            (Get-Content -LiteralPath $path -Stream BlinkCheck -Raw) -cne "stream $Mode $name") {
            throw "$Mode changed file or stream data in $name."
        }
    }
    if ($Mode -eq 'ShiftDrag' -and -not [IO.Directory]::Exists("$Target\tree\empty")) {
        throw 'ShiftDrag lost the empty folder.'
    }
    $expectedCount = if ($Mode -eq 'ShiftDrag') { 4 } else { 2 }
    if (@(Get-ChildItem -LiteralPath $Target -Recurse -Force).Count -ne $expectedCount) {
        throw "$Mode left unexpected items at the destination."
    }
}

# A Sandbox build may expose the writable result mount as a distinct
# volume. Never traverse a reparse point or accept a same-volume alias.
function Get-MappedTestVolume {
    Add-Type -TypeDefinition @'
using System;
using System.Runtime.InteropServices;
using Microsoft.Win32.SafeHandles;
public static class GuestVolumeId {
    [DllImport("kernel32.dll", CharSet = CharSet.Unicode, SetLastError = true)]
    static extern SafeFileHandle CreateFile(string name, uint rights, uint share, IntPtr security,
                                          uint disposition, uint flags, IntPtr template);
    [DllImport("kernel32.dll", SetLastError = true)]
    static extern bool GetFileInformationByHandle(SafeFileHandle h, [Out] uint[] info);
    public static uint Read(string name) {
        using (var file = CreateFile(name, 128, 7, IntPtr.Zero, 3, 0x02200000, IntPtr.Zero)) {
            uint[] info = new uint[13];
            if (file.IsInvalid || !GetFileInformationByHandle(file, info))
                throw new System.ComponentModel.Win32Exception(Marshal.GetLastWin32Error());
            if ((info[0] & 0x410) != 0x10) throw new Exception("Unsupported volume root");
            return info[7];
        }
    }
}
'@
    $mount = 'C:\BlinkResult'
    if ([IO.File]::GetAttributes($mount) -band [IO.FileAttributes]::ReparsePoint) {
        Write-ProbeLog 'Guest result mount is a reparse point.'
        return
    }
    $homeVolume = [GuestVolumeId]::Read($WorkRoot)
    $mappedVolume = [GuestVolumeId]::Read($mount)
    Write-ProbeLog "Guest volume IDs: local=$homeVolume result=$mappedVolume"
    if ($homeVolume -ne $mappedVolume) {
        $scratch = Join-Path $mount ('volume-' + [guid]::NewGuid().ToString('N'))
        [void](New-Item -ItemType Directory -Path $scratch)
        if ([GuestVolumeId]::Read($scratch) -ne $homeVolume) { return $scratch }
    }
}

$secondRoot = Get-MappedTestVolume
if (!$secondRoot) {
    Write-ProbeLog 'SKIP cross-volume Explorer moves: no supported second guest volume.'
    return
}

foreach ($mode in 'CutPaste', 'ShiftDrag') {
    Write-ProbeLog "Cross-volume $mode starting"
    $sentinel = New-UndoFixture
    $source = Join-Path $sentinel 'cross-source'
    $parent = Join-Path $secondRoot "Blink-$mode"
    $target = Join-Path $parent 'to'
    [void][IO.Directory]::CreateDirectory($source)
    [void][IO.Directory]::CreateDirectory($target)
    $opened = $target
    $names = @('a.bin', 'b.bin')
    if ($mode -eq 'ShiftDrag') {
        $opened = $parent
        [void][IO.Directory]::CreateDirectory("$source\tree\empty")
        $names = @('tree\a.bin', 'tree\b.bin')
    }
    foreach ($name in $names) {
        $path = Join-Path $source $name
        [IO.File]::WriteAllText($path, "data $mode $name")
        Set-Content -LiteralPath $path -Stream BlinkCheck -Value "stream $mode $name" -Encoding Ascii -NoNewline
    }
    $before = Get-LaunchCount
    $dstView = Open-GuestFolder $opened
    $srcView = Open-GuestFolder $source
    if ($mode -eq 'CutPaste') {
        Invoke-GuestClipboard $srcView $source $names 'Move'
        Invoke-GuestShortcut $dstView $opened '^v'
    } else {
        Invoke-GuestDrag $srcView $source 'tree' $dstView $opened 'to' 'Shift'
    }
    $deadline = [DateTime]::UtcNow.AddSeconds(12)
    while ([IO.Directory]::GetFileSystemEntries($source).Length -and [DateTime]::UtcNow -lt $deadline) {
        Start-Sleep -Milliseconds 100
    }
    Assert-GuestMove $source $target $names $mode
    # A move performed by Explorer would itself be undone before the sentinel.
    Start-Sleep -Milliseconds 600
    Invoke-GuestShortcut $dstView $opened '^z'
    Assert-UndoSentinel $sentinel $true
    Assert-GuestMove $source $target $names $mode
    Assert-GuestLaunches $before 1 $mode
    $srcView.Quit()
    $dstView.Quit()
    Write-ProbeLog "PASS cross-volume $mode preserved both files and streams; Ctrl+Z undid the prior Explorer move."
}

& "$PSScriptRoot\conflicts.ps1" -Exe $Exe -WorkRoot $WorkRoot -MoveDestination $secondRoot
