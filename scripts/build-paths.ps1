# Both the packaging and Sandbox scripts build into the same candidate tree.
function Assert-OrdinaryDirectory([string]$Path) {
    $entry = Get-Item -LiteralPath $Path -Force
    if (!$entry.PSIsContainer -or ($entry.Attributes -band [IO.FileAttributes]::ReparsePoint)) {
        throw "Expected a normal directory at $Path"
    }
}

function Assert-CandidateDirectories([string]$Target) {
    $release = Join-Path $Target 'candidate\release'
    foreach ($path in $Target, "$Target\candidate", $release, "$release\examples", "$release\deps", "$release\build") {
        if (Test-Path -LiteralPath $path) { Assert-OrdinaryDirectory $path }
    }
}
