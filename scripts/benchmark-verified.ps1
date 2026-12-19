[CmdletBinding()]
param(
    [Parameter(Mandatory)][string]$BuildRoot,
    [ValidatePattern('^[A-Za-z]:\\test$')][string]$SourceRoot = 'D:\test',
    [ValidatePattern('^[A-Za-z]:\\test$')][string]$TargetRoot = 'F:\test',
    [ValidateRange(1,10000)][int]$Count = 10000,
    [ValidateRange(1,10)][int]$Rounds = 2,
    [ValidateSet('copy','verify','move')][string[]]$Cases = @('copy','verify','move'),
    [ValidateSet('014','015','w2','w4','w8')][string[]]$Builds = @('014','015','w2','w4','w8'),
    [ValidateSet('w2','w4','w8')][string]$DefaultBuild = 'w8'
)

Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'
if ($PSVersionTable.PSVersion.Major -lt 7) { throw 'Use PowerShell 7.' }
. "$PSScriptRoot\build-paths.ps1"
$project = [IO.Path]::GetFullPath("$PSScriptRoot\..")
$BuildRoot = [IO.Path]::GetFullPath($BuildRoot, $project)
$run = [guid]::NewGuid().ToString('N')
$csv = "$project\target\verified-$run.csv"
Assert-OrdinaryDirectory "$project\target"
Assert-OrdinaryDirectory $BuildRoot
$sourceDrive = [IO.DriveInfo]::new($SourceRoot.Substring(0,3))
$targetDrive = [IO.DriveInfo]::new($TargetRoot.Substring(0,3))
foreach ($drive in $sourceDrive,$targetDrive) {
    if (!$drive.IsReady -or $drive.DriveType -notin 'Fixed','Removable' -or
        $drive.DriveFormat -notin 'NTFS','exFAT' -or $drive.AvailableFreeSpace -lt 2GB) {
        throw "Expected a ready local NTFS or exFAT drive with 2 GiB free: $drive"
    }
}
if ($sourceDrive.DriveFormat -ne 'NTFS' -or $targetDrive.DriveFormat -ne 'NTFS') {
    $Builds = @($Builds | Where-Object { $_ -ne '014' })
    if (!$Builds.Count) { throw '0.1.4 requires NTFS on both sides of this comparison.' }
}
$hashes = @{}
foreach ($build in $Builds) {
    Assert-OrdinaryDirectory "$BuildRoot\$build"
    $exe = Get-Item -LiteralPath "$BuildRoot\$build\blink-copy.exe" -Force
    if ($exe.PSIsContainer -or ($exe.Attributes -band [IO.FileAttributes]::ReparsePoint)) { throw "Unexpected executable $exe" }
    $hashes[$build] = (Get-FileHash -LiteralPath $exe.FullName -Algorithm SHA256).Hash
}

if (!('BlinkBenchmark' -as [type])) {
    Add-Type -TypeDefinition @'
using System;
using System.ComponentModel;
using System.IO;
using System.Runtime.InteropServices;
using System.Security.Cryptography;
using Microsoft.Win32.SafeHandles;

public static class BlinkBenchmark {
    [DllImport("kernel32.dll", CharSet = CharSet.Unicode, SetLastError = true)]
    static extern bool CreateDirectory(string path, IntPtr security);
    [DllImport("kernel32.dll", CharSet = CharSet.Unicode, SetLastError = true)]
    static extern SafeFileHandle CreateFile(string path, uint access, uint share, IntPtr security, uint disposition, uint flags, IntPtr template);
    [DllImport("kernel32.dll", SetLastError = true)]
    static extern bool GetFileInformationByHandle(SafeFileHandle file, [Out] uint[] info);
    [DllImport("kernel32.dll", SetLastError = true)]
    static extern bool SetFileInformationByHandle(SafeFileHandle file, int type, ref int data, int size);

    public static SafeFileHandle DirectoryGuard(string path, bool create) {
        if (create && !CreateDirectory(path, IntPtr.Zero)) throw new Win32Exception();
        var guard = CreateFile(path, 128, 3, IntPtr.Zero, 3, 0x02200000, IntPtr.Zero);
        try {
            if ((Info(guard)[0] & 0x410) != 0x10) throw new IOException("Unexpected directory " + path);
            return guard;
        } catch { guard.Dispose(); throw; }
    }

    public static uint[] Info(SafeFileHandle handle) {
        var fields = new uint[13];
        if (handle.IsInvalid || !GetFileInformationByHandle(handle, fields)) throw new Win32Exception();
        return fields;
    }

    public static string[] Fill(string folder, int count) {
        var random = new Random(70823);
        var data = new byte[65536];
        var hashes = new string[count];
        using (var sha = SHA256.Create())
        using (DirectoryGuard(folder, true)) {
            for (int i = 0; i < count; i++) {
                random.NextBytes(data);
                using (var output = File.Open(Path.Combine(folder, $"f{i:D4}.dat"), FileMode.CreateNew, FileAccess.Write, FileShare.None))
                    output.Write(data, 0, data.Length);
                hashes[i] = Convert.ToBase64String(sha.ComputeHash(data));
            }
        }
        return hashes;
    }

    static ulong Id(uint[] info) { return ((ulong)info[11] << 32) | info[12]; }

    public static ulong[] Check(string folder, string[] hashes, ulong[] ids, bool cleanup) {
        if (cleanup && ids == null) throw new IOException("Unverified folder " + folder);
        using (var parent = DirectoryGuard(folder, false))
        using (var sha = SHA256.Create()) {
            var files = Directory.GetFileSystemEntries(folder);
            if (files.Length != hashes.Length) throw new IOException("Unexpected count " + folder);
            var current = new ulong[files.Length + 1];
            current[files.Length] = Id(Info(parent));
            if (ids != null && ids[files.Length] != current[files.Length]) throw new IOException("Folder changed " + folder);
            Array.Sort(files, StringComparer.Ordinal);
            for (int i = 0; i < files.Length; i++) {
                string name = files[i];
                if (Path.GetFileName(name) != $"f{i:D4}.dat") throw new IOException("Unexpected name " + name);
                using (var h = CreateFile(name, cleanup ? 0x80010000u : 0x80000000u, 1, IntPtr.Zero, 3, 0x00200000, IntPtr.Zero)) {
                    var info = Info(h);
                    current[i] = Id(info);
                    if (ids != null && ids[i] != current[i]) throw new IOException("File changed " + name);
                    if ((info[0] & 0x410) != 0 || info[8] != 0 || info[9] != 65536 || info[10] != 1)
                        throw new IOException("Unexpected file " + name);
                    using (var input = new FileStream(h, FileAccess.Read)) {
                        if (Convert.ToBase64String(sha.ComputeHash(input)) != hashes[i])
                            throw new IOException("Hash mismatch " + name);
                        int delete = 1;
                        if (cleanup && !SetFileInformationByHandle(h, 4, ref delete, 4)) throw new Win32Exception();
                    }
                }
            }
            if (!cleanup) return current;
        }
        Directory.Delete(folder, false);
        return null;
    }
}
'@
}

function Invoke-VerifiedCase([string]$Build, [string]$Mode, [int]$Round) {
    $name = "blink-$run-$Round-$Mode-$Build"
    $from = "$SourceRoot\$name"
    $to = "$TargetRoot\$name"
    $src = "$from\files"
    $dst = "$to\files"
    $exe = "$BuildRoot\$Build\blink-copy.exe"
    $command = if ($Mode -eq 'verify') { 'copy --verify' } else { $Mode }
    $result = [ordered]@{
        run=$run; round=$Round; mode=$Mode; build=$Build; sha256=$hashes[$Build]
        source=$SourceRoot; source_fs=$sourceDrive.DriveFormat; target=$TargetRoot; target_fs=$targetDrive.DriveFormat
        files=$Count; file_bytes=65536; elapsed_ms=$null; exit_code=$null; status='failed'
        source_state='unchecked'; target_state='unchecked'; cleaned=$false; message=''
    }
    $guards = [Collections.Generic.List[IDisposable]]::new()
    try {
        Write-Host "$(Get-Date -Format HH:mm:ss) round=$Round mode=$Mode build=$Build preparing $name"
        $guards.Add([BlinkBenchmark]::DirectoryGuard($from, $true))
        $guards.Add([BlinkBenchmark]::DirectoryGuard($to, $true))
        $expected = [BlinkBenchmark]::Fill($src, $Count)
        $sourceIds = [BlinkBenchmark]::Check($src, $expected, $null, $false)
        if ((Get-FileHash -LiteralPath $exe -Algorithm SHA256).Hash -ne $hashes[$Build]) { throw "Build changed: $exe" }
        $start = [Diagnostics.ProcessStartInfo]::new($exe, "$command $src $to")
        $start.UseShellExecute = $false
        $start.CreateNoWindow = $true
        $start.RedirectStandardError = $true
        $start.StandardErrorEncoding = [Text.Encoding]::UTF8
        $clock = [Diagnostics.Stopwatch]::StartNew()
        $child = [Diagnostics.Process]::Start($start)
        try {
            $stderr = $child.StandardError.ReadToEndAsync()
            $child.WaitForExit()
            $clock.Stop()
            $result.elapsed_ms = [Math]::Round($clock.Elapsed.TotalMilliseconds, 3)
            $result.exit_code = $child.ExitCode
            $result.message = $stderr.Result.Trim() -replace '[\r\n]+',' '
        } finally { $child.Dispose() }
        Write-Host "$(Get-Date -Format HH:mm:ss) exit=$($result.exit_code) elapsed_ms=$($result.elapsed_ms) checking"
        $moved = $Mode -eq 'move' -and $result.exit_code -eq 0
        if ($moved) {
            if ([IO.Directory]::GetFileSystemEntries($from).Length) { throw "Move left source entries in $from" }
            $result.source_state = 'removed'
        } else {
            [void][BlinkBenchmark]::Check($src, $expected, $sourceIds, $false)
            $result.source_state = 'verified'
        }
        $entries = [IO.Directory]::GetFileSystemEntries($to)
        if ($entries.Length -and ($entries.Length -ne 1 -or $entries[0] -cne $dst)) { throw "Unexpected destination in $to" }
        if ($result.exit_code -eq 0) {
            $targetIds = [BlinkBenchmark]::Check($dst, $expected, $null, $false)
            $result.target_state = 'verified'
            $result.status = 'ok'
        } else { throw "Transfer failed: $($result.message)" }
        [void][BlinkBenchmark]::Check($dst, $expected, $targetIds, $true)
        if (!$moved) { [void][BlinkBenchmark]::Check($src, $expected, $sourceIds, $true) }
        foreach ($guard in $guards) { $guard.Dispose() }
        [IO.Directory]::Delete($to, $false)
        [IO.Directory]::Delete($from, $false)
        $result.cleaned = $true
    } catch {
        $result.message = "$($result.message) $_".Trim()
        $result.status = 'failed'
        throw
    } finally {
        foreach ($guard in $guards) { $guard.Dispose() }
        [pscustomobject]$result | Export-Csv -LiteralPath $csv -Encoding utf8 -Append
        Write-Host "$Mode $Build $($result.status) cleaned=$($result.cleaned)"
    }
}

$roots = [Collections.Generic.List[IDisposable]]::new()
try {
    $roots.Add([BlinkBenchmark]::DirectoryGuard($SourceRoot, $false))
    $roots.Add([BlinkBenchmark]::DirectoryGuard($TargetRoot, $false))
    if ([BlinkBenchmark]::Info($roots[0])[7] -eq [BlinkBenchmark]::Info($roots[1])[7]) { throw 'Choose distinct volumes.' }
    Write-Host "Results $csv"
    for ($round = 1; $round -le $Rounds; $round++) {
        $order = $Builds.Clone()
        if ($round % 2 -eq 0) { [Array]::Reverse($order) }
        foreach ($mode in $Cases) {
            foreach ($build in $order) {
                if ($mode -eq 'copy' -and $build -notin '014','015',$DefaultBuild) { continue }
                Invoke-VerifiedCase $build $mode $round
            }
        }
    }
} finally {
    foreach ($root in $roots) { $root.Dispose() }
}
