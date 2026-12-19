# Build the GUI executable and its optional Explorer extension together.
# No installation, registry updates, execution of the package or network access.
[CmdletBinding()]
param()

Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'
$project = [System.IO.Path]::GetFullPath((Join-Path $PSScriptRoot '..'))
$target = Join-Path $project 'target'

. "$PSScriptRoot\build-paths.ps1"

function Copy-PackageFile([string]$source, [string]$destination) {
    $entry = Get-Item -LiteralPath $source -Force
    if ($entry.PSIsContainer -or ($entry.Attributes -band [IO.FileAttributes]::ReparsePoint)) {
        throw "Expected a normal file at $source"
    }
    [IO.File]::Copy($entry.FullName, $destination, $false)
}

function Write-ThirdPartyNotices([string]$destination) {
    $notices = Join-Path $project 'docs\licenses'
    Assert-OrdinaryDirectory $notices
    $index = [IO.File]::ReadAllText("$project\docs\third-party.md")
    $links = [regex]::Matches($index, '\(licenses/([^)]+)\)')
    $names = @($links | ForEach-Object { $_.Groups[1].Value } | Sort-Object -Unique)
    $files = @(Get-ChildItem -LiteralPath $notices -Force)
    if (!$names.Count -or $files.Count -ne $names.Count) { throw 'Check third-party notice list' }
    $sections = foreach ($file in $files) {
        $name = $file.Name
        if ($name -cnotin $names -or $file.PSIsContainer -or ($file.Attributes -band [IO.FileAttributes]::ReparsePoint)) {
            throw "Unexpected third-party notice: $name"
        }
        $text = [IO.File]::ReadAllText($file.FullName)
        if (!$text.Trim()) { throw "Empty third-party notice: $name" }
        if ($name -ceq 'rust-COPYRIGHT-library.html') {
            $library = $text
        } elseif ($name -cmatch '\A[A-Za-z0-9_.-]+\.txt\z') {
            "<details><summary>$name</summary><pre>$([Net.WebUtility]::HtmlEncode($text))</pre></details>"
        } else { throw "Unexpected third-party notice: $name" }
    }
    if (!$library.Contains('<body>')) { throw 'Invalid Rust library notices' }
    $title = 'Blink Copy third-party notices'
    $library = $library.Replace('<title>Copyright notices for The Rust Standard Library</title>',"<title>$title</title>")
    $header = "<body><h1>$title</h1><style>pre{white-space:pre-wrap}summary{cursor:pointer}</style>"
    $html = $library.Replace('<body>', $header + ($sections -join [Environment]::NewLine))
    [IO.File]::WriteAllText($destination, $html, [Text.UTF8Encoding]::new($false))
}

function Test-PackageArchive([string]$archive, [string]$directory) {
    $files = [Collections.Generic.Dictionary[string,string]]::new([StringComparer]::Ordinal)
    foreach ($file in Get-ChildItem -LiteralPath $directory -Recurse -File) {
        $key = $file.FullName.Substring($directory.Length+1).Replace('\','/')
        $files.Add($key, (Get-FileHash -LiteralPath $file.FullName -Algorithm SHA256).Hash)
    }
    $zip = [IO.Compression.ZipFile]::OpenRead($archive)
    $sha = [Security.Cryptography.SHA256]::Create()
    try {
        foreach ($entry in $zip.Entries) {
            $key = $entry.FullName.Replace('\','/')
            if (-not $files.ContainsKey($key)) { throw "Unexpected ZIP entry $key" }
            $stream = $entry.Open()
            try {
                $digest = [BitConverter]::ToString($sha.ComputeHash($stream)).Replace('-','')
            } finally { $stream.Dispose() }
            if ($digest -cne $files[$key]) { throw "ZIP checksum mismatch for $key" }
            [void] $files.Remove($key)
        }
        if ($files.Count -ne 0) { throw 'Missing files from the ZIP archive' }
    } finally {
        $sha.Dispose()
        $zip.Dispose()
    }
}

Push-Location -LiteralPath $project
try {
    Assert-CandidateDirectories $target
    if (Test-Path -LiteralPath "$target\dist") { Assert-OrdinaryDirectory "$target\dist" }
    & .\rust.cmd cargo build --frozen --release --target-dir target\candidate --bin blink-copy --lib --features desktop
    if ($LASTEXITCODE -ne 0) { throw 'Release build failed' }
    $exe = Get-Item -LiteralPath "$target\candidate\release\blink-copy.exe"
    $dll = Get-Item -LiteralPath "$target\candidate\release\blink_copy_shell.dll"
    if ($dll.Length -eq 0) { throw 'The Explorer extension is empty' }
    $version = $exe.VersionInfo.ProductVersion
    if ($exe.VersionInfo.ProductName -cne 'Blink Copy' -or $version -notmatch '^\d+\.\d+\.\d+$') {
        throw 'Expected Blink Copy Windows version information'
    }
    if ($exe.Length -gt 5000000) { Write-Warning 'The 5 MB executable size target was exceeded' }
    $output = Join-Path $target 'dist'
    if (-not (Test-Path -LiteralPath $output)) { [void](New-Item -ItemType Directory -Path $output) }
    Assert-OrdinaryDirectory $output
    $base = "blink-copy-$version-windows-x64"
    $release = Join-Path $output (Get-Date -Format 'yyyyMMdd-HHmmss-fff')
    [void](New-Item -ItemType Directory -Path $release)
    $folder = Join-Path $release $base
    [void](New-Item -ItemType Directory -Path $folder)
    $packed = Join-Path $folder 'blink-copy.exe'
    $packedDll = Join-Path $folder 'blink_copy_shell.dll'
    Copy-PackageFile $exe.FullName $packed
    Copy-PackageFile $dll.FullName $packedDll
    Copy-PackageFile "$project\docs\guide.md" "$folder\guide.md"
    Copy-PackageFile "$project\LICENSE" "$folder\LICENSE"
    Write-ThirdPartyNotices "$folder\third-party.html"
    Add-Type -AssemblyName System.IO.Compression.FileSystem
    $zip = Join-Path $release "$base.zip"
    [IO.Compression.ZipFile]::CreateFromDirectory($folder, $zip, [IO.Compression.CompressionLevel]::Optimal, $false)
    $archive = [IO.File]::OpenRead($zip)
    try {
        Test-PackageArchive $zip $folder
        $exeDigest = (Get-FileHash -LiteralPath $packed -Algorithm SHA256).Hash
        $dllDigest = (Get-FileHash -LiteralPath $packedDll -Algorithm SHA256).Hash
        $zipDigest = (Get-FileHash -InputStream $archive -Algorithm SHA256).Hash
    } finally { $archive.Dispose() }
    $lines = @("$zipDigest  $base.zip","$exeDigest  $base/blink-copy.exe","$dllDigest  $base/blink_copy_shell.dll")
    [IO.File]::WriteAllLines("$release\SHA256SUMS.txt", [string[]]$lines, [Text.Encoding]::ASCII)
    [pscustomobject]@{
        Version = $version
        Exe = $packed
        ExeBytes = $exe.Length
        ExeSHA256 = $exeDigest
        Dll = $packedDll
        DllBytes = $dll.Length
        DllSHA256 = $dllDigest
        Zip = $zip
        ZipBytes = (Get-Item -LiteralPath $zip).Length
        ZipSHA256 = $zipDigest
    } | ConvertTo-Json
} finally {
    Pop-Location
}
