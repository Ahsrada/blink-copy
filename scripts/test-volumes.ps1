[CmdletBinding()]
param(
    [Parameter(Mandatory)][ValidatePattern('^[A-Za-z]$')][string]$Drive,
    [string]$BuildDir = 'target\candidate\release'
)

Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'
. "$PSScriptRoot\build-paths.ps1"
$project = [IO.Path]::GetFullPath((Join-Path $PSScriptRoot '..'))
if ($project.Substring(0, 1) -eq $Drive) { throw 'Choose a drive other than the project drive.' }
$name = 'volumes-' + [guid]::NewGuid().ToString('N')
$local = Join-Path $project "test\$name"
$parent = "${Drive}:\test"
$remote = Join-Path $parent $name
$volume = [IO.DriveInfo]::new($Drive)
if (!$volume.IsReady -or $volume.DriveType -notin 'Fixed','Removable') { throw 'Choose a ready local drive.' }
$format = $volume.DriveFormat
$createdParents = [Collections.Generic.List[string]]::new()
$owner = [guid]::NewGuid().ToString('N')
$exe = Join-Path $local 'blink-copy.exe'
$script:failed = 0
$script:index = 0

function Invoke-Copy([string[]]$Arguments) {
    $start = [Diagnostics.ProcessStartInfo]::new($exe)
    foreach ($argument in $Arguments) { $start.ArgumentList.Add($argument) }
    $start.UseShellExecute = $false
    $start.RedirectStandardError = $true
    $start.StandardErrorEncoding = [Text.Encoding]::UTF8
    $process = [Diagnostics.Process]::Start($start)
    try {
        $message = $process.StandardError.ReadToEndAsync()
        if (!$process.WaitForExit(60000)) { $process.Kill(); throw "Timed out: $Arguments" }
        $script:message = $message.Result.Trim()
        $process.ExitCode
    } finally { $process.Dispose() }
}

function Assert-Case([string]$Label, [hashtable]$Checks) {
    $bad = @($Checks.Keys | Where-Object { !$Checks[$_] })
    if ($bad) {
        $script:failed++
        "FAIL $Label [$($bad -join ', ')] $script:message"
    } else { "PASS $Label" }
}

function New-Case([string]$From, [string]$To) {
    $script:index++
    $script:source = "$From\s$script:index"
    $script:target = "$To\t$script:index"
    [void](New-Item -ItemType Directory -Path $script:source, $script:target)
}

function Get-Hashes([string]$Path) {
    @(Get-ChildItem -LiteralPath $Path -Recurse -File -Force | ForEach-Object { (Get-FileHash -LiteralPath $_.FullName).Hash })
}

function Get-Stages { @(Get-ChildItem -LiteralPath $script:target -Recurse -Force -Filter '.blink-*').Count }

function Assert-VolumePath([string]$Path) {
    $dir = [IO.DirectoryInfo]::new($Path)
    if ($dir.Parent) { Assert-VolumePath $dir.Parent.FullName }
    Assert-OrdinaryDirectory $dir.FullName
}

function Get-FixtureEntries([string]$Path) {
    Assert-OrdinaryDirectory $Path
    foreach ($entry in Get-ChildItem -LiteralPath $Path -Force) {
        if ($entry.Attributes -band [IO.FileAttributes]::ReparsePoint) { throw "Unexpected link: $entry" }
        if ($entry.PSIsContainer) { Get-FixtureEntries $entry.FullName }
        $entry
    }
}

$completed = $false
try {
    foreach ($path in $local, $remote) {
        $base = Split-Path -LiteralPath $path
        Assert-VolumePath (Split-Path -LiteralPath $base)
        if (!(Test-Path -LiteralPath $base)) {
            [void](New-Item -ItemType Directory -Path $base)
            $createdParents.Add($base)
        }
        Assert-OrdinaryDirectory $base
        [void](New-Item -ItemType Directory -Path $path)
        Assert-OrdinaryDirectory $path
        [void](New-Item -ItemType File -Path "$path\$owner")
    }
    Copy-Item -LiteralPath (Join-Path ([IO.Path]::GetFullPath($BuildDir, $project)) 'blink-copy.exe') -Destination $exe
    foreach ($route in @("out", $local, $remote), @("back", $remote, $local)) {
        $way, $from, $to = $route
        foreach ($mode in 'copy --verify --overwrite', 'copy --overwrite', 'move --overwrite', 'move --keep-both') {
            New-Case $from $to
            [void](New-Item -ItemType Directory -Path "$source\tree\sub", "$target\tree\sub")
            $long = ('긴이름' * 15) + '.bin'
            $files = [ordered]@{ 'a.bin' = 9437221; $long = 70001; 'tree\b.bin' = 70002; 'tree\sub\c.bin' = 5; 'tree\zero.bin' = 0 }
            foreach ($file in $files.Keys) {
                $bytes = [byte[]]::new($files[$file])
                [Random]::Shared.NextBytes($bytes)
                [IO.File]::WriteAllBytes("$source\$file", $bytes)
            }
            $new = @(Get-Hashes $source)
            foreach ($file in 'a.bin', $long, 'tree\sub\keep.txt') { [IO.File]::WriteAllText("$target\$file", "old $file") }
            $old = @(Get-Hashes $target)
            $code = Invoke-Copy (@($mode -split ' ') + "$source\a.bin", "$source\$long", "$source\tree", $target)
            $all = @(Get-Hashes $target)
            $expected = if ($mode -like '*overwrite') { 1 } else { 3 }
            $remaining = @(Get-Hashes $source)
            Assert-Case "$way $mode" @{
                exit = $code -eq 0
                content = $all.Count -eq ($new.Count + $expected) -and !@($new | Where-Object { $_ -notin $all })
                existing = @($old | Where-Object { $_ -in $all }).Count -eq $expected
                source = if ($mode -like 'copy*') {
                    $remaining.Count -eq $new.Count -and !@($new | Where-Object { $_ -notin $remaining })
                } else { $remaining.Count -eq 0 }
                stages = (Get-Stages) -eq 0
            }
        }

        New-Case $from $to
        [void](New-Item -ItemType Directory -Path "$source\tree")
        foreach ($file in 'a.txt', 'b.txt') { [IO.File]::WriteAllText("$source\tree\$file", $file) }
        foreach ($path in "$source\tree\a.txt", "$source\tree") { (Get-Item -LiteralPath $path).Attributes = 'ReadOnly' }
        $code = Invoke-Copy 'move', "$source\tree", $target
        Assert-Case "$way move read-only" @{
            exit = $code -eq 0
            source = !(Test-Path -LiteralPath "$source\tree")
            content = @(Get-Hashes $target).Count -eq 2
            attribute = (Test-Path -LiteralPath "$target\tree\a.txt") -and (Get-Item -LiteralPath "$target\tree\a.txt").IsReadOnly -and !(Get-Item -LiteralPath "$target\tree\b.txt").IsReadOnly
            stages = (Get-Stages) -eq 0
        }

        New-Case $from $to
        [IO.File]::WriteAllText("$source\a.txt", 'read-only replacement')
        (Get-Item -LiteralPath "$source\a.txt").IsReadOnly = $true
        [IO.File]::WriteAllText("$target\a.txt", 'old')
        $code = Invoke-Copy 'move', '--overwrite', "$source\a.txt", $target
        Assert-Case "$way move --overwrite read-only" @{
            exit = $code -eq 0
            source = !(Test-Path -LiteralPath "$source\a.txt")
            content = (Test-Path -LiteralPath "$target\a.txt") -and [IO.File]::ReadAllText("$target\a.txt") -ceq 'read-only replacement'
            attribute = (Test-Path -LiteralPath "$target\a.txt") -and (Get-Item -LiteralPath "$target\a.txt").IsReadOnly
            stages = (Get-Stages) -eq 0
        }
    }

    foreach ($mode in 'copy', 'copy --verify', 'move') {
        New-Case $local $remote
        [void](New-Item -ItemType Directory -Path "$source\tree\links", "$source\tree\z", "$source\real")
        [IO.File]::WriteAllText("$source\real\private.txt", 'private')
        [IO.File]::WriteAllText("$source\tree\z\after.txt", 'after')
        [void](New-Item -ItemType Junction -Path "$source\tree\links\junction" -Target "$source\real")
        $code = Invoke-Copy (@($mode -split ' ') + "$source\tree", $target)
        Assert-Case "out $mode with junction" @{
            exit = $code -eq 1
            listed = $script:message.Contains('links\junction')
            link = (Get-Item -LiteralPath "$source\tree\links\junction").LinkType -eq 'Junction'
            referent = [IO.File]::ReadAllText("$source\real\private.txt") -eq 'private'
            notFollowed = !(Test-Path -LiteralPath "$target\tree\links\junction")
            content = (Test-Path -LiteralPath "$target\tree\z\after.txt") -and [IO.File]::ReadAllText("$target\tree\z\after.txt") -eq 'after'
            source = (Test-Path -LiteralPath "$source\tree\z") -eq ($mode -ne 'move')
        }
        [IO.Directory]::Delete("$source\tree\links\junction")
    }

    foreach ($stream in 'Zone.Identifier', 'note') {
        New-Case $local $remote
        Set-Content -LiteralPath "$source\a.txt" -Value body
        Set-Content -LiteralPath "$source\a.txt" -Stream $stream -Value extra
        $code = Invoke-Copy 'move', "$source\a.txt", $target
        $moves = $format -eq 'NTFS' -or $stream -eq 'Zone.Identifier'
        Assert-Case "out move stream $stream" @{
            exit = $code -eq $(if ($moves) { 0 } else { 1 })
            source = (Test-Path -LiteralPath "$source\a.txt") -ne $moves
            target = (Test-Path -LiteralPath "$target\a.txt") -eq $moves
            stages = (Get-Stages) -eq 0
        }
    }
    if ($format -eq 'exFAT') {
        New-Case $local $remote
        [IO.File]::WriteAllText("$source\a.txt", 'new')
        Set-Content -LiteralPath "$source\a.txt" -Stream note -Value 'must survive' -NoNewline
        [IO.File]::WriteAllText("$target\a.txt", 'original')
        $code = Invoke-Copy 'move', '--overwrite', "$source\a.txt", $target
        Assert-Case 'out move --overwrite unsupported stream' @{
            exit = $code -eq 1
            source = (Test-Path -LiteralPath "$source\a.txt") -and [IO.File]::ReadAllText("$source\a.txt") -ceq 'new'
            stream = (Get-Content -LiteralPath "$source\a.txt" -Stream note -Raw -ErrorAction SilentlyContinue) -ceq 'must survive'
            target = (Test-Path -LiteralPath "$target\a.txt") -and [IO.File]::ReadAllText("$target\a.txt") -ceq 'original'
            stages = (Get-Stages) -eq 0
        }

        New-Case $local $remote
        [void](New-Item -ItemType Directory -Path "$source\batch")
        foreach ($n in 0..39) {
            [IO.File]::WriteAllText(("$source\batch\f{0:D2}" -f $n), "file $n")
        }
        $bad = "$source\batch\f39"
        Set-Content -LiteralPath $bad -Stream note -Value 'must survive' -NoNewline
        $before = @(Get-Hashes "$source\batch")
        $code = Invoke-Copy 'move', "$source\batch", $target
        $after = @(Get-Hashes "$source\batch")
        $copied = @(Get-ChildItem -LiteralPath "$target\batch" -Force -File)
        Assert-Case 'out failed parallel move keeps every source' @{
            exit = $code -eq 1
            sources = ($after.Count -eq 40) -and !@($before | Where-Object { $_ -notin $after })
            stream = (Get-Content -LiteralPath $bad -Stream note -Raw -ErrorAction SilentlyContinue) -ceq 'must survive'
            target = !(Test-Path -LiteralPath "$target\batch\f39") -and $copied.Count -gt 0 -and !@($copied | Where-Object {
                (Get-FileHash -LiteralPath $_.FullName).Hash -ne (Get-FileHash -LiteralPath "$source\batch\$($_.Name)").Hash
            })
            stages = (Get-Stages) -eq 0
        }
    }
    $completed = $script:failed -eq 0
} finally {
    if ($completed) {
        foreach ($path in $local, $remote) {
            Assert-VolumePath $path
            if (!(Test-Path -LiteralPath "$path\$owner" -PathType Leaf)) { throw "Unknown test directory: $path" }
            $entries = @(Get-FixtureEntries $path)
            foreach ($item in $entries) {
                if ($item.Attributes -band [IO.FileAttributes]::ReadOnly) { $item.Attributes = 'Normal' }
                if ($item.PSIsContainer) { [IO.Directory]::Delete($item.FullName, $false) }
                else { [IO.File]::Delete($item.FullName) }
            }
            [IO.Directory]::Delete($path, $false)
        }
        foreach ($base in $createdParents) {
            Assert-VolumePath $base
            if (![IO.Directory]::GetFileSystemEntries($base).Length) { [IO.Directory]::Delete($base, $false) }
        }
    } else {
        Write-Warning "Inspect failed test directories before cleanup: $local, $remote"
    }
}
"$format failed=$script:failed"
if ($script:failed) { exit 1 }
