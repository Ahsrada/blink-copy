[CmdletBinding()]
param(
    [ValidateSet('014','015','w2','w4','w8')][string[]]$Builds = @('014','015','w2','w4','w8'),
    [ValidatePattern('^[A-Za-z0-9_-]+$')][string]$Folder = 'bench016'
)

Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'
. "$PSScriptRoot\build-paths.ps1"
$project = [IO.Path]::GetFullPath("$PSScriptRoot\..")
$root = "$project\target\$Folder"
foreach ($dir in "$project\target",$root) {
    if (!(Test-Path -LiteralPath $dir)) { [void](New-Item -ItemType Directory -Path $dir) }
    Assert-OrdinaryDirectory $dir
}
foreach ($build in $Builds) {
    $out = "$root\$build"
    [void](New-Item -ItemType Directory -Path $out)
    $src = "$out\source"
    if ($build -in '014','015') {
        $tag = '0.1.' + $build[-1]
        git -C $project archive --format=zip "--output=$out\source.zip" $tag Cargo.lock Cargo.toml build.rs packaging/windows src
        if ($LASTEXITCODE) { throw "Cannot archive $tag" }
        [IO.Compression.ZipFile]::ExtractToDirectory("$out\source.zip", $src)
    } else {
        [void](New-Item -ItemType Directory -Path "$src\packaging")
        Copy-Item -LiteralPath "$project\Cargo.toml","$project\Cargo.lock","$project\build.rs" -Destination $src
        Copy-Item -LiteralPath "$project\src" -Destination $src -Recurse
        Copy-Item -LiteralPath "$project\packaging\windows" -Destination "$src\packaging" -Recurse
        $path = "$src\src\transfer\parallel.rs"
        $text = [IO.File]::ReadAllText($path)
        $pattern = 'const WORKERS: usize = [248];'
        if ([regex]::Matches($text,$pattern).Count -ne 1) { throw 'Worker setting changed.' }
        [IO.File]::WriteAllText($path, ($text -replace $pattern, "const WORKERS: usize = $($build[1]);"))
    }
    & "$project\rust.cmd" cargo build --frozen --release --features desktop --target-dir "$out\build" --manifest-path "$src\Cargo.toml" --bin blink-copy
    if ($LASTEXITCODE) { throw "Cannot build $build" }
    Copy-Item -LiteralPath "$out\build\release\blink-copy.exe" -Destination $out
    Get-FileHash -LiteralPath "$out\blink-copy.exe"
}
