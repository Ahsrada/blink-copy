[CmdletBinding()]
param(
    [Parameter(Mandatory)][ValidatePattern('^[A-Za-z]$')][string]$Drive,
    [string]$BuildDir = 'target\candidate\release'
)

Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'
$project = [IO.Path]::GetFullPath((Join-Path $PSScriptRoot '..'))
if ($project[0] -eq $Drive[0]) { throw 'Choose a drive other than the project drive.' }
$name = "volumes-$(Get-Date -Format yyyyMMdd-HHmmss-fff)"
$local = Join-Path $project "test\$name"
$parent = "${Drive}:\test"
$remote = Join-Path $parent $name
$format = (Get-Volume -DriveLetter $Drive).FileSystemType
$ownsParent = !(Test-Path -LiteralPath $parent)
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
    $message = $process.StandardError.ReadToEndAsync()
    if (!$process.WaitForExit(60000)) { $process.Kill(); throw "Timed out: $Arguments" }
    $script:message = $message.Result.Trim()
    $process.ExitCode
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

try {
    [void](New-Item -ItemType Directory -Path $local, $remote)
    Copy-Item -LiteralPath (Join-Path ([IO.Path]::GetFullPath($BuildDir, $project)) 'blink-copy.exe') -Destination $exe
    foreach ($route in @("out", $local, $remote), @("back", $remote, $local)) {
        $way, $from, $to = $route
        foreach ($mode in 'copy --verify --overwrite', 'move --overwrite', 'move --keep-both') {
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
            Assert-Case "$way $mode" @{
                exit = $code -eq 0
                content = !@($new | Where-Object { $_ -notin $all })
                existing = @($old | Where-Object { $_ -in $all }).Count -eq $expected
                source = @(Get-Hashes $source).Count -eq $(if ($mode -like 'copy*') { 5 } else { 0 })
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
} finally {
    foreach ($path in $local, $remote) {
        if (!(Test-Path -LiteralPath $path)) { continue }
        foreach ($item in Get-ChildItem -LiteralPath $path -Recurse -Force -Attributes ReadOnly) { $item.Attributes = 'Normal' }
        foreach ($link in Get-ChildItem -LiteralPath $path -Recurse -Force -Attributes ReparsePoint) { [IO.Directory]::Delete($link.FullName) }
        Remove-Item -LiteralPath $path -Recurse -Force -Confirm:$false
    }
    if ($ownsParent -and (Test-Path -LiteralPath $parent) -and !(Get-ChildItem -LiteralPath $parent -Force)) {
        Remove-Item -LiteralPath $parent -Confirm:$false
    }
}
"$format failed=$script:failed"
if ($script:failed) { exit 1 }
