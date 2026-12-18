param(
    [Parameter(Mandatory)][string]$Exe,
    [Parameter(Mandatory)][string]$WorkRoot,
    [string]$MoveDestination,
    [switch]$CancelOnly
)

$ErrorActionPreference = 'Stop'
Assert-GuestPaths $Exe $WorkRoot

# Read actual control text across process boundaries. Do not click by screen
# position, by ordinal button ID, or by whichever window currently has focus.
if (!('BlinkPrompt' -as [type])) {
Add-Type -TypeDefinition @'
using System;
using System.Runtime.InteropServices;
using System.Text;
public static class BlinkPrompt {
    [DllImport("user32.dll", CharSet = CharSet.Unicode)]
    static extern IntPtr FindWindowEx(IntPtr parent, IntPtr after, string kind, string title);
    [DllImport("user32.dll", CharSet = CharSet.Unicode)]
    static extern IntPtr SendMessageTimeout(IntPtr h, uint msg, IntPtr w, StringBuilder text,
                                            uint flags, uint timeout, out IntPtr result);
    [DllImport("user32.dll")] static extern bool IsWindowVisible(IntPtr h);
    [DllImport("user32.dll")] static extern bool IsWindowEnabled(IntPtr h);
    [DllImport("user32.dll")] static extern IntPtr GetWindow(IntPtr h, uint kind);
    [DllImport("user32.dll")] static extern IntPtr GetDlgItem(IntPtr h, int id);
    [DllImport("user32.dll")] static extern bool PostMessageW(IntPtr h, uint msg, IntPtr w, IntPtr l);

    public static IntPtr Child(IntPtr parent, string kind, string label) {
        if (parent == IntPtr.Zero) return IntPtr.Zero;
        IntPtr child = IntPtr.Zero, result;
        var text = new StringBuilder(1024);
        while ((child = FindWindowEx(parent, child, kind, null)) != IntPtr.Zero) {
            if (!IsWindowVisible(child) || !IsWindowEnabled(child)) continue;
            // WM_GETTEXT, SMTO_ABORTIFHUNG
            if (SendMessageTimeout(child, 13, (IntPtr)text.Capacity, text, 2, 500, out result) == IntPtr.Zero)
                continue;
            if (kind == "Static" ? text.ToString().StartsWith(label) : text.ToString() == label)
                return child;
        }
        return IntPtr.Zero;
    }

    public static IntPtr Confirmation(IntPtr owner, string question) {
        IntPtr popup = GetWindow(owner, 6); // GW_ENABLEDPOPUP
        if (popup == IntPtr.Zero || GetWindow(popup, 4) != owner ||
            Child(popup, "Static", question) == IntPtr.Zero) return IntPtr.Zero;
        return GetDlgItem(popup, 6); // IDYES, independent of the guest UI language
    }

    public static void Post(IntPtr h, uint message) {
        if (h == IntPtr.Zero || !IsWindowVisible(h) || !IsWindowEnabled(h) ||
            !PostMessageW(h, message, IntPtr.Zero, IntPtr.Zero))
            throw new InvalidOperationException("Missing or disabled Blink Copy control");
    }
}
'@
}

function Assert-ConflictFiles([string]$Directory, $Expected) {
    if ([IO.Directory]::GetFileSystemEntries($Directory).Length -ne $Expected.Count) {
        throw "Unexpected item count in $Directory."
    }
    foreach ($name in $Expected.Keys) {
        $file = Join-Path $Directory $name
        if ([IO.File]::ReadAllText($file) -cne $Expected[$name] -or
            (Get-Content -LiteralPath $file -Stream BlinkCheck -Raw) -cne "stream $($Expected[$name])") {
            throw "Content or stream mismatch in $file."
        }
    }
}

$click = 0x00F5 # BM_CLICK
$modes = 'Resolve', 'Cancel'
if ($CancelOnly) { $modes = 'Cancel' }
$action = 'Copy'
if ($MoveDestination) {
    if ($MoveDestination -notmatch '^C:\\BlinkResult\\volume-[a-f0-9]{32}$' -or
        [IO.File]::GetAttributes($MoveDestination) -band [IO.FileAttributes]::ReparsePoint) {
        throw 'Expected a new cross-volume test directory in the result mount.'
    }
    $modes = 'Cancel'
    $action = 'Move'
}
foreach ($mode in $modes) {
    $root = Join-Path $WorkRoot ('conflicts-' + [guid]::NewGuid().ToString('N'))
    $src = "$root\from"
    $dst = if ($MoveDestination) { "$MoveDestination\cancel" } else { "$root\to" }
    [void][IO.Directory]::CreateDirectory($src)
    [void][IO.Directory]::CreateDirectory($dst)
    $pending = @{ '01-skip.txt' = '건너뛰기'; '02-keep.txt' = '둘 다 유지'; '99-replace.txt' = '덮어쓰기' }
    $free = @('80-free.txt', '81-free.txt')
    $names = @($pending.Keys + $free | Sort-Object)
    $original = @{}
    $expected = @{}
    foreach ($name in $names) {
        $original[$name] = "new $name"
        [IO.File]::WriteAllText("$src\$name", $original[$name])
        Set-Content -LiteralPath "$src\$name" -Stream BlinkCheck -Value "stream new $name" -Encoding Ascii -NoNewline
        if ($pending.ContainsKey($name)) {
            $expected[$name] = "old $name"
            [IO.File]::WriteAllText("$dst\$name", $expected[$name])
            Set-Content -LiteralPath "$dst\$name" -Stream BlinkCheck -Value "stream old $name" -Encoding Ascii -NoNewline
        } else {
            $expected[$name] = $original[$name]
        }
    }

    $before = Get-LaunchCount
    $targetView = Open-GuestFolder $dst
    $sourceView = Open-GuestFolder $src
    try {
        Invoke-GuestClipboard $sourceView $src $names $action
        $paths = [Windows.Forms.Clipboard]::GetFileDropList()
        if (!$pending.ContainsKey([IO.Path]::GetFileName($paths[0]))) {
            throw 'The first clipboard item must be a conflict to test continued copying.'
        }
        Invoke-GuestShortcut $targetView $dst '^v'
        $session = @{}
        while ($pending.Count) {
            Wait-GuestCondition {
                foreach ($client in Get-Process -Name blink-copy -ErrorAction SilentlyContinue) {
                    if ($client.Path -ne $Exe) { continue }
                    $window = $client.MainWindowHandle
                    foreach ($name in $pending.Keys) {
                        if ([BlinkPrompt]::Child($window, 'Edit', "$dst\$name") -ne [IntPtr]::Zero -and
                            [BlinkPrompt]::Child($window, 'Edit', "$src\$name") -ne [IntPtr]::Zero) {
                            # Keep the exit code available after Explorer's child exits.
                            [void]$client.Handle
                            $session.Client = $client
                            $session.Window = $window
                            $session.Name = $name
                            return $true
                        }
                    }
                }
                return $false
            } "Missing Blink Copy prompt for $($pending.Keys -join ', ')."
            $window = $session.Window
            $name = $session.Name
            if ($pending.Count -eq 3) {
                Write-ProbeLog "Conflict prompt executable=$($session.Client.Path)"
                Wait-GuestCondition {
                    [IO.File]::Exists("$dst\$($free[0])") -and [IO.File]::Exists("$dst\$($free[1])")
                } 'Independent files stalled while the first conflict was open.'
                Assert-ConflictFiles $dst $expected
                Write-ProbeLog "PASS $action $mode copied both independent files and kept three originals before any answer."
            }

            $question = $null
            if ($mode -eq 'Cancel') {
                [BlinkPrompt]::Post($window, 0x0010) # WM_CLOSE
                $question = '작업을 취소하고 창을 닫을까요?'
            } else {
                [BlinkPrompt]::Post([BlinkPrompt]::Child($window, 'Button', $pending[$name]), $click)
                if ($name -eq '99-replace.txt') { $question = '기존 파일을 덮어쓸까요?' }
            }
            if ($question) {
                Wait-GuestCondition {
                    [BlinkPrompt]::Confirmation($window, $question) -ne [IntPtr]::Zero
                } "Missing confirmation for $mode, $name."
                [BlinkPrompt]::Post([BlinkPrompt]::Confirmation($window, $question), $click)
            }
            if ($mode -eq 'Cancel') { break }
            $pending.Remove($name)
        }
        if ($mode -eq 'Resolve') {
            $expected['02-keep (2).txt'] = $original['02-keep.txt']
            $expected['99-replace.txt'] = $original['99-replace.txt']
            Wait-GuestCondition {
                [BlinkPrompt]::Child($window, 'Static', '실패 0개     건너뜀 1개') -ne [IntPtr]::Zero -and
                [BlinkPrompt]::Child($window, 'Button', '닫기') -ne [IntPtr]::Zero
            } 'Expected successful completion with exactly one skipped file.'
            [BlinkPrompt]::Post([BlinkPrompt]::Child($window, 'Button', '닫기'), $click)
        }
        if (!$session.Client.WaitForExit(10000) -or $session.Client.ExitCode -ne 0) {
            throw "$mode did not close cleanly."
        }
        Assert-ConflictFiles $src $original
        Assert-ConflictFiles $dst $expected
        Assert-GuestLaunches $before 1 "$action $mode"
        Write-ProbeLog "PASS conflict $action $mode verified all source and destination files and streams."
    } finally {
        $sourceView.Quit()
        $targetView.Quit()
    }
}
