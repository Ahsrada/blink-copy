# Loaded by guest.ps1 only. Never send input to an unidentified window.
if ($PSScriptRoot -ne 'C:\BlinkTools' -or $env:USERNAME -ne 'WDAGUtilityAccount' -or
    $guestData -ne 'C:\Users\WDAGUtilityAccount\BlinkFixtures') { throw 'Expected isolated test guest' }

Add-Type -AssemblyName System.Windows.Forms, UIAutomationClient, UIAutomationTypes, WindowsBase
Add-Type -TypeDefinition @'
using System;
using System.Runtime.InteropServices;
public static class GuestWindow {
    [DllImport("user32.dll")] public static extern IntPtr GetForegroundWindow();
    [DllImport("user32.dll")] public static extern bool SetForegroundWindow(IntPtr window);
    [DllImport("user32.dll")] public static extern bool ShowWindow(IntPtr h, int command);
    [DllImport("user32.dll")] public static extern bool MoveWindow(IntPtr h, int left, int top, int w, int height, bool repaint);
    [DllImport("user32.dll")] public static extern bool SetCursorPos(int x, int y);
    [DllImport("user32.dll")] public static extern void mouse_event(uint flags, uint dx, uint dy, uint data, UIntPtr info);
    [DllImport("user32.dll")] public static extern void keybd_event(byte key, byte scan, uint flags, UIntPtr info);
    [DllImport("shell32.dll")] public static extern void SHChangeNotify(int eventId, uint flags, IntPtr a, IntPtr b);
}
'@
$shell = New-Object -ComObject Shell.Application

function Wait-GuestCondition([scriptblock]$Condition, [string]$Message, [int]$TimeoutMs = 12000) {
    $timer = [Diagnostics.Stopwatch]::StartNew()
    while (!(& $Condition)) {
        if ($timer.ElapsedMilliseconds -ge $TimeoutMs) { throw $Message }
        Start-Sleep -Milliseconds 80
    }
}

function Open-GuestFolder([string]$Path) {
    if (![IO.Directory]::Exists($Path)) { throw "Missing guest folder $Path" }
    $shell.Open($Path)
    for ($i = 0; $i -lt 80; $i++) {
        Start-Sleep -Milliseconds 200
        $window = $shell.Windows() | Where-Object { $_.Document.Folder.Self.Path -eq $Path } | Select-Object -First 1
        if ($window) {
            Start-Sleep -Milliseconds 500
            return $window
        }
    }
    throw "Explorer did not open $Path"
}

function Select-GuestItems($View, [string]$Path, [string[]]$Names) {
    if ($View.Document.Folder.Self.Path -ne $Path -or !$Names.Count) { throw "Invalid selection for $Path" }
    $flags = 29  # select, deselect others, ensure visible, focus
    foreach ($name in $Names) {
        $item = $View.Document.Folder.ParseName($name)
        if (!$item -or $item.Path -ne (Join-Path $Path $name)) { throw "Unexpected source item $name" }
        $View.Document.SelectItem($item, $flags)
        $flags = 1
    }
    Start-Sleep -Milliseconds 300
    $selected = $View.Document.SelectedItems()
    $paths = for ($i = 0; $i -lt $selected.Count; $i++) { $selected.Item($i).Path }
    if ($selected.Count -ne $Names.Count) { throw "Wrong selection size in $Path" }
    foreach ($name in $Names) {
        if ((Join-Path $Path $name) -notin $paths) { throw "Missing selection $name" }
    }
}

function Set-GuestFocus($View, [string]$Path) {
    $handle = [IntPtr]$View.HWND
    [void][GuestWindow]::SetForegroundWindow($handle)
    Start-Sleep -Milliseconds 600
    if ([GuestWindow]::GetForegroundWindow() -ne $handle) {
        $activate = New-Object -ComObject WScript.Shell
        [void]$activate.AppActivate($View.LocationName)
        [void][GuestWindow]::SetForegroundWindow($handle)
        Start-Sleep -Milliseconds 550
    }
    if ($View.Document.Folder.Self.Path -ne $Path -or [GuestWindow]::GetForegroundWindow() -ne $handle) {
        throw "Explorer lost focus at $Path"
    }
}

function Invoke-GuestShortcut($View, [string]$Path, [ValidateSet('^c','^x','^v','^z','^a')][string]$Key) {
    Write-ProbeLog "Explorer $Path $Key"
    Set-GuestFocus $View $Path
    [Windows.Forms.SendKeys]::SendWait($Key)
}

function Invoke-GuestClipboard($View, [string]$Path, [string[]]$Names, [ValidateSet('Copy','Move')][string]$Action) {
    Select-GuestItems $View $Path $Names
    $key = if ($Action -eq 'Move') { '^x' } else { '^c' }
    Invoke-GuestShortcut $View $Path $key
    # Explorer can still be retiring the previous (possibly huge) selection.
    # Never paste until both the count and every path match this fixture.
    Wait-GuestCondition {
        try {
            $paths = [Windows.Forms.Clipboard]::GetFileDropList()
            if ($paths.Count -ne $Names.Count) { return $false }
            foreach ($name in $Names) {
                if ((Join-Path $Path $name) -notin $paths) { return $false }
            }
            return $true
        } catch [System.Runtime.InteropServices.ExternalException] {
            return $false
        }
    } "Guest clipboard did not match $Path ($($Names.Count) items)"
}

function Get-GuestPoint($View, [string]$Name) {
    $top = [Windows.Automation.AutomationElement]::FromHandle([IntPtr]$View.HWND)
    $condition = New-Object System.Windows.Automation.PropertyCondition([Windows.Automation.AutomationElement]::ControlTypeProperty,[Windows.Automation.ControlType]::ListItem)
    $items = $top.FindAll([Windows.Automation.TreeScope]::Descendants, $condition)
    $matches = @($items | Where-Object { $_.Current.Name -eq $Name -or ($_.Current.Name + '.txt') -eq $Name })
    if ($matches.Count -ne 1) { throw "No distinct visible item $Name" }
    $box = $matches[0].Current.BoundingRectangle
    if ($box.Width -lt 10 -or $box.Height -lt 10) { throw "Item not visible: $Name" }
    return [Windows.Point]::new(($box.X + [Math]::Min(18.0, $box.Width/2)), ($box.Y + $box.Height/2))
}

function Invoke-GuestDrag($FromView, $From, $Name, $ToView, $Parent, $Folder,
                          [ValidateSet('Ctrl','Shift','None')][string]$Modifier) {
    $area = [Windows.Forms.Screen]::PrimaryScreen.WorkingArea
    $half = [int]($area.Width/2)
    [void][GuestWindow]::ShowWindow([IntPtr]$ToView.HWND, 9)
    [void][GuestWindow]::ShowWindow([IntPtr]$FromView.HWND, 9)
    [void][GuestWindow]::MoveWindow([IntPtr]$ToView.HWND, $half, 0, $half, $area.Height, $true)
    [void][GuestWindow]::MoveWindow([IntPtr]$FromView.HWND, 0, 0, $half, $area.Height, $true)
    Set-GuestFocus $FromView $From
    $a = Get-GuestPoint $FromView $Name
    $b = Get-GuestPoint $ToView $Folder
    Write-ProbeLog "Left drag $From\$Name -> $Parent\$Folder modifier=$Modifier"
    if (![GuestWindow]::SetCursorPos($a.X, $a.Y)) { throw 'Guest cursor unavailable' }
    Start-Sleep -Milliseconds 200
    if ($FromView.Document.Folder.Self.Path -ne $From -or $ToView.Document.Folder.Self.Path -ne $Parent -or
        [GuestWindow]::GetForegroundWindow() -ne [IntPtr]$FromView.HWND) { throw 'Unexpected guest windows' }
    $key = switch ($Modifier) { 'Ctrl' { 17 } 'Shift' { 16 } default { 0 } }
    if ($key) { [GuestWindow]::keybd_event($key, 0, 0, [UIntPtr]::Zero) }
    try {
        [GuestWindow]::mouse_event(2, 0, 0, 0, [UIntPtr]::Zero)
        Start-Sleep -Milliseconds 100
        for ($i = 1; $i -le 20; $i++) {
            if (![GuestWindow]::SetCursorPos(($a.X + ($b.X-$a.X)*$i/20), ($a.Y + ($b.Y-$a.Y)*$i/20))) {
                throw 'Guest mouse movement failed'
            }
            Start-Sleep -Milliseconds 25
        }
        Start-Sleep -Milliseconds 500
    } finally {
        [GuestWindow]::mouse_event(4, 0, 0, 0, [UIntPtr]::Zero)
        if ($key) {
            Start-Sleep -Milliseconds 50
            [GuestWindow]::keybd_event($key, 0, 2, [UIntPtr]::Zero)
        }
    }
}

# Add a known two-file native move to the top of Explorer's undo history.
# The probe validates both file IDs and ADS before accepting the quit command.
function New-UndoFixture {
    $start = New-Object Diagnostics.ProcessStartInfo
    $start.FileName = 'C:\BlinkTools\undo_probe.exe'
    $start.Arguments = '--history'
    $start.WorkingDirectory = $guestData
    $start.UseShellExecute = $false
    $start.RedirectStandardInput = $true
    $start.RedirectStandardOutput = $true
    $start.RedirectStandardError = $true
    $start.StandardOutputEncoding = [Text.Encoding]::UTF8
    $start.StandardErrorEncoding = [Text.Encoding]::UTF8
    $start.CreateNoWindow = $true
    $start.EnvironmentVariables['TEMP'] = $guestData
    $start.EnvironmentVariables['TMP'] = $guestData
    $job = [Diagnostics.Process]::Start($start)
    try {
        do {
            $pending = $job.StandardOutput.ReadLineAsync()
            if (!$pending.Wait(15000)) { throw 'Timed out waiting for the history probe' }
            $line = $pending.Result
            if ($null -eq $line) { throw "Early probe exit: $($job.StandardError.ReadToEnd())" }
        } until ($line -match '^C:\\.+\\undo-\d+-\d+\\to$')
        $root = Split-Path -Parent $line
        if ((Split-Path -Parent $root) -ne $guestData) { throw "Unexpected fixture at $root" }
        $output = $job.StandardOutput.ReadToEndAsync()
        $job.StandardInput.WriteLine('y')
        $job.StandardInput.WriteLine('q')
        $job.StandardInput.Close()
        if (!$job.WaitForExit(15000)) { throw 'Timed out recording Windows history' }
        if ($job.ExitCode -ne 0 -or $output.Result -notmatch 'Ctrl\+Z') {
            throw "History probe failed: $($job.StandardError.ReadToEnd())"
        }
        Assert-UndoSentinel $root $false
        return $root
    } finally { $job.Dispose() }
}

function Assert-UndoSentinel([string]$Root, [bool]$Reverted) {
    $token = ($Root -split '-')[-1]
    $expected, $other = if ($Reverted) { 'from','to' } else { 'to','from' }
    foreach ($label in 'Move-A','Move-B') {
        $leaf = "Blink-$label-$token.txt"
        $path = "$Root\$expected\$leaf"
        Wait-GuestCondition { [IO.File]::Exists($path) } "Undo sentinel not in $expected ($leaf)"
        if ([IO.File]::Exists("$Root\$other\$leaf") -or
            [IO.File]::ReadAllText($path) -cne ("Blink Copy test $label $token" + [Environment]::NewLine) -or
            (Get-Content -LiteralPath $path -Stream blink-note -Raw) -cne "ADS $label $token") {
            throw "Undo sentinel changed: $leaf"
        }
    }
    Write-ProbeLog "Prior Windows move reverted=$Reverted"
}

# Polling misses short-lived processes. Only observe process creation in
# this disposable PowerShell session, never on the host.
$traceId = "BlinkTest-$RunId"
Register-WmiEvent -Query "SELECT * FROM Win32_ProcessStartTrace WHERE ProcessName='blink-copy.exe'" -SourceIdentifier $traceId | Out-Null

function Get-LaunchCount {
    return @(Get-Event -SourceIdentifier $traceId -ErrorAction SilentlyContinue).Count
}

function Assert-GuestLaunches([int]$Before, [int]$Expected, [string]$Scenario) {
    # Delivery of a WMI trace event can trail the completed copy by seconds.
    $timer = [Diagnostics.Stopwatch]::StartNew()
    while ((Get-LaunchCount) -lt ($Before + $Expected) -and $timer.Elapsed.TotalSeconds -lt 6) {
        Start-Sleep -Milliseconds 150
    }
    Start-Sleep -Milliseconds 600
    $actual = (Get-LaunchCount) - $Before
    Write-ProbeLog "Blink launches for $Scenario = $actual (baseline $Before, expected $Expected)"
    if ($actual -ne $Expected) { throw "Unexpected Blink process count during $Scenario." }
}
