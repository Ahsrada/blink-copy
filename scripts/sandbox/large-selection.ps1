# Exercise the actual Explorer data object once. Both the engine and the
# native fallback must transfer the whole selection exactly once.
Assert-GuestPaths $exe $guestData
$large = Join-Path $guestData 'large-selection'
$src = Join-Path $large 'from'
$dst = Join-Path $large 'to'
[void][IO.Directory]::CreateDirectory($src)
[void][IO.Directory]::CreateDirectory($dst)
$count = 10000
Write-ProbeLog "Preparing $count small files for one Explorer selection."
for ($i = 0; $i -lt $count; $i++) {
    [IO.File]::WriteAllBytes(("$src\{0:d5}.bin" -f $i), [BitConverter]::GetBytes($i))
}
$dstView = Open-GuestFolder $dst
$srcView = Open-GuestFolder $src
try {
    Wait-GuestCondition { $srcView.Document.Folder.Items().Count -eq $count } 'Large folder did not load.' 45000
    Select-GuestItems $srcView $src @('00000.bin')
    Invoke-GuestShortcut $srcView $src '^a'
    Wait-GuestCondition { $srcView.Document.SelectedItems().Count -eq $count } 'Incomplete selection.' 20000
    Invoke-GuestShortcut $srcView $src '^c'
    Wait-GuestCondition { [Windows.Forms.Clipboard]::GetFileDropList().Count -eq $count } 'Incomplete clipboard.' 20000
    $before = Get-LaunchCount
    Invoke-GuestShortcut $dstView $dst '^v'
    Wait-GuestCondition {
        [IO.Directory]::GetFiles($dst).Length -ge $count -and
            !(Get-Process -Name blink-copy -ErrorAction SilentlyContinue)
    } 'Large selection transfer did not complete.' 100000
    foreach ($dir in $src, $dst) {
        if ([IO.Directory]::GetFileSystemEntries($dir).Length -ne $count) {
            throw "Unexpected count in $dir"
        }
        for ($i = 0; $i -lt $count; $i++) {
            $file = "$dir\{0:d5}.bin" -f $i
            $data = [IO.File]::ReadAllBytes($file)
            if ($data.Length -ne 4 -or [BitConverter]::ToInt32($data,0) -ne $i) {
                throw "Invalid payload at $file."
            }
        }
    }
    $started = (Get-LaunchCount) - $before
    if ($started -notin 0,1) { throw "Repeated Blink launches for large selection ($started)" }
    $route = if ($started) { 'Blink Copy' } else { 'Windows fallback' }
    [Windows.Forms.Clipboard]::Clear()
    Write-ProbeLog "PASS $count selected files copied with exact names and bytes, route=$route, Blink launches=$started"
} finally {
    $srcView.Quit()
    $dstView.Quit()
}
