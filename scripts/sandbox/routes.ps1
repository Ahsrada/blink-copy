# Guest-only same-volume Explorer tests. Process polling alone can miss a short
# transfer, so verify routing against a known Windows undo record as well.
Assert-GuestPaths $exe $guestData

function Assert-RouteData($Folder, $Files, [bool]$Batch) {
    foreach ($file in $Files) {
        if ([IO.File]::ReadAllText("$Folder\$file") -cne "Route data $file") { throw "Data mismatch: $Folder\$file" }
    }
    if ($Batch -and (![IO.Directory]::Exists("$Folder\tree\empty") -or
        @(Get-ChildItem -LiteralPath "$Folder\tree" -Force -Recurse).Count -ne 2)) {
        throw "Incorrect folder contents at $Folder\tree"
    }
}

function Invoke-RouteTest(
    [ValidateSet('Paste','Drag')][string]$Gesture,
    [ValidateSet('Copy','Move')][string]$Action,
    [switch]$Batch,
    [ValidateSet('Disabled','MissingOwner','SourceJunction','TargetJunction','Moved','Deleted','Loaded')][string]$Fallback
) {
    $caseName = "same-volume $Gesture $Action batch=$Batch fallback=[$Fallback]"
    Write-ProbeLog "Starting $caseName"
    $root = New-UndoFixture
    $from = "$root\from"
    $to = "$root\to"
    if ($Fallback -in 'SourceJunction','TargetJunction') {
        # Only an ancestor is a junction. The selected file and its destination
        # are ordinary entries and must still be left to Explorer.
        $alias = "$root-junction"
        [void](New-Item -ItemType Junction -Path $alias -Value $root)
        if ($Fallback -eq 'SourceJunction') { $from = "$alias\from" } else { $to = "$alias\to" }
    }
    $names = @('route.txt')
    $files = $names
    if ($Batch) {
        $names += 'second file.txt','tree'
        $files += 'second file.txt','tree\nested.txt'
        [void][IO.Directory]::CreateDirectory("$from\tree\empty")
    }
    foreach ($file in $files) { [IO.File]::WriteAllText("$from\$file", "Route data $file") }
    $copying = $Action -eq 'Copy'
    $blink = $copying -and !$Fallback
    $opened = if ($Gesture -eq 'Paste') { $to } else { $root }
    $dstView = Open-GuestFolder $opened
    $srcView = Open-GuestFolder $from
    if ($Gesture -eq 'Paste') {
        Invoke-GuestClipboard $srcView $from $names $Action
    } else {
        Select-GuestItems $srcView $from $names
    }

    $before = Get-LaunchCount
    $prior = @(Get-Process -Name blink-copy -ErrorAction SilentlyContinue | Select-Object -ExpandProperty Id)
    $seen = $false
    if ($Gesture -eq 'Paste') {
        Invoke-GuestShortcut $dstView $opened '^v'
    } else {
        $modifier = if ($copying) { 'Ctrl' } else { 'None' }
        Invoke-GuestDrag $srcView $from $names[0] $dstView $opened 'to' $modifier
    }
    $last = $files[-1]
    for ($i = 0; $i -lt 300; $i++) {
        $apps = @(Get-Process -Name blink-copy -ErrorAction SilentlyContinue | Where-Object { $_.Id -notin $prior })
        if ($apps.Count) { $seen = $true }
        if (!$apps.Count -and [IO.File]::Exists("$to\$last") -and ([IO.File]::Exists("$from\$last") -eq $copying)) {
            break
        }
        Start-Sleep -Milliseconds 40
    }
    if ($i -eq 300) { throw "Guest transfer timeout: $caseName" }
    $modules = @(Get-Process -Name explorer | ForEach-Object {
        $_.Modules | Where-Object { $_.ModuleName -eq 'blink_copy_shell.dll' } | Select-Object -ExpandProperty FileName
    })
    Write-ProbeLog "Explorer DLLs=[$($modules -join ', ')] new Blink process observed=$seen"
    if (!$Fallback -and $dll -notin $modules) { throw "Explorer did not load the expected DLL at $dll" }
    if (!$blink -and $seen) { throw 'Blink launched during a native operation' }
    Assert-RouteData $to $files $Batch
    if ($copying) { Assert-RouteData $from $files $Batch }
    Start-Sleep -Milliseconds 700
    Invoke-GuestShortcut $dstView $opened '^z'
    if (!$blink) {
        Wait-GuestCondition { [IO.File]::Exists("$from\$last") -and ![IO.File]::Exists("$to\$last") } 'Native undo failed'
    }
    Assert-UndoSentinel $root $blink
    Assert-RouteData $from $files $Batch
    if ($blink) { Assert-RouteData $to $files $Batch }
    $sourceCount = if ($blink) { 4 + $names.Count } else { 2 + $names.Count }
    $targetCount = if ($blink) { 2 + $names.Count } else { 4 }
    if ([IO.Directory]::GetFileSystemEntries($from).Length -ne $sourceCount -or
        [IO.Directory]::GetFileSystemEntries($to).Length -ne $targetCount) {
        throw "Unexpected files after Ctrl+Z: $caseName"
    }
    Assert-GuestLaunches $before ([int]$blink) $caseName
    $srcView.Quit()
    $dstView.Quit()
    Write-ProbeLog "PASS $caseName"
}
