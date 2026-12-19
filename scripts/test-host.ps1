[CmdletBinding()]
param(
    [string]$BuildDir = 'target\candidate\release',
    [ValidateSet('All','Keyboard','Explorer')][string]$Suite = 'All'
)

Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'
$project = [IO.Path]::GetFullPath((Join-Path $PSScriptRoot '..'))
$build = [IO.Path]::GetFullPath($BuildDir, $project)
$run = Join-Path $project "test\host-$(Get-Date -Format yyyyMMdd-HHmmss-fff)"
$log = Join-Path $run 'result.log'
$old = [datetime]'2001-01-01'
$classes = 'HKCU:\Software\Classes'
$keys = "$classes\Directory\shellex\DragDropHandlers\Ahsrada.BlinkCopy", "$classes\Drive\shellex\DragDropHandlers\Ahsrada.BlinkCopy"
[void](New-Item -ItemType Directory -Path $run)

Add-Type -AssemblyName System.Windows.Forms
Add-Type -TypeDefinition @'
using System;
using System.Runtime.InteropServices;
using System.Text;
public static class HostUi {
    [StructLayout(LayoutKind.Sequential)]
    struct ThreadInfo {
        public int size, flags;
        public IntPtr active, focus, capture, menu, move, caret;
        public int left, top, right, bottom;
    }
    [DllImport("user32.dll")] static extern bool GetGUIThreadInfo(uint thread, ref ThreadInfo info);
    [DllImport("user32.dll")] static extern uint GetWindowThreadProcessId(IntPtr h, out uint pid);
    [DllImport("user32.dll")] static extern bool PostMessageW(IntPtr h, uint msg, IntPtr w, IntPtr l);
    [DllImport("user32.dll", CharSet = CharSet.Unicode)]
    static extern IntPtr SendMessageTimeoutW(IntPtr h, uint msg, IntPtr w, StringBuilder text, uint flags, uint ms, out IntPtr result);
    [DllImport("user32.dll", CharSet = CharSet.Unicode)]
    static extern IntPtr FindWindowExW(IntPtr parent, IntPtr after, string kind, string title);
    [DllImport("user32.dll")] static extern bool IsWindowVisible(IntPtr h);
    [DllImport("user32.dll")] static extern IntPtr GetWindow(IntPtr h, uint kind);
    [DllImport("user32.dll")] static extern int GetDlgCtrlID(IntPtr h);
    [DllImport("user32.dll")] public static extern uint GetClipboardSequenceNumber();
    public static string Text(IntPtr h) {
        var text = new StringBuilder(4096);
        IntPtr result;
        SendMessageTimeoutW(h, 13, (IntPtr)text.Capacity, text, 2, 1000, out result);
        return text.ToString();
    }
    public static IntPtr Main(uint pid) {
        foreach (var kind in new[] { "BlinkCopy.Progress", "BlinkCopy.Main" }) {
            IntPtr h = IntPtr.Zero;
            while ((h = FindWindowExW(IntPtr.Zero, h, kind, null)) != IntPtr.Zero) {
                uint owner;
                GetWindowThreadProcessId(h, out owner);
                if (owner == pid && IsWindowVisible(h)) return h;
            }
        }
        return IntPtr.Zero;
    }
    public static IntPtr Focus(IntPtr h) {
        uint pid;
        var info = new ThreadInfo();
        info.size = Marshal.SizeOf(info);
        return GetGUIThreadInfo(GetWindowThreadProcessId(h, out pid), ref info) ? info.focus : IntPtr.Zero;
    }
    public static IntPtr Popup(IntPtr h) {
        IntPtr popup = GetWindow(h, 6);
        return popup != IntPtr.Zero && popup != h && GetWindow(popup, 4) == h ? popup : IntPtr.Zero;
    }
    public static int Id(IntPtr h) { return GetDlgCtrlID(h); }
    public static bool HasText(IntPtr parent, string text) {
        IntPtr child = IntPtr.Zero;
        while ((child = FindWindowExW(parent, child, null, null)) != IntPtr.Zero)
            if (IsWindowVisible(child) && Text(child).Contains(text)) return true;
        return false;
    }
    public static void Key(IntPtr h, int key) {
        if (!PostMessageW(h, 0x100, (IntPtr)key, (IntPtr)1) ||
            !PostMessageW(h, 0x101, (IntPtr)key, (IntPtr)unchecked((int)0xC0000001)))
            throw new InvalidOperationException("Key not delivered");
    }
}
'@

function Write-Result([string]$Text) {
    $line = "$(Get-Date -Format HH:mm:ss.fff) $Text"
    Add-Content -LiteralPath $log -Value $line -Encoding utf8
    Write-Host $line
}

function Wait-For([scriptblock]$Condition, [string]$Message, [int]$Ms = 10000) {
    $timer = [Diagnostics.Stopwatch]::StartNew()
    while (!(& $Condition)) {
        if ($timer.ElapsedMilliseconds -gt $Ms) { throw "Timeout: $Message" }
        Start-Sleep -Milliseconds 15
    }
}

function Wait-Window($Process) {
    Wait-For { [HostUi]::Main($Process.Id) -ne 0 } 'Blink Copy window'
    [HostUi]::Main($Process.Id)
}

function Send-Control($Process, [string]$Label, [int]$Key = 13) {
    $window = Wait-Window $Process
    $seen = @()
    for ($i = 0; $i -lt 30; $i++) {
        Wait-For { [HostUi]::Focus($window) -ne 0 } "focus before $Label"
        $focus = [HostUi]::Focus($window)
        $text = [HostUi]::Text($focus)
        if ($text -ceq $Label) { [HostUi]::Key($focus, $Key); return }
        $seen += $text
        [HostUi]::Key($focus, 9)
        $timer = [Diagnostics.Stopwatch]::StartNew()
        while ([HostUi]::Focus($window) -eq $focus -and $timer.ElapsedMilliseconds -lt 400) { Start-Sleep -Milliseconds 10 }
    }
    throw "Tab never reached '$Label'. Visited: $($seen -join ' | ')"
}

function Confirm-Yes($Process, [string]$Question) {
    $window = Wait-Window $Process
    Wait-For { $p = [HostUi]::Popup($window); $p -ne 0 -and [HostUi]::HasText($p, $Question) } "confirmation $Question"
    $popup = [HostUi]::Popup($window)
    Wait-For { [HostUi]::Id([HostUi]::Focus($popup)) -in 6, 7 } 'confirmation focus'
    if ([HostUi]::Id([HostUi]::Focus($popup)) -ne 7) { throw 'The confirmation must default to No' }
    [HostUi]::Key([HostUi]::Focus($popup), 9)
    Wait-For { [HostUi]::Id([HostUi]::Focus($popup)) -eq 6 } 'Tab to Yes'
    [HostUi]::Key([HostUi]::Focus($popup), 13)
}

function Start-App([string]$Exe, [string[]]$Arguments) {
    $info = [Diagnostics.ProcessStartInfo]::new($Exe)
    foreach ($argument in $Arguments) { $info.ArgumentList.Add($argument) }
    $info.UseShellExecute = $false
    $info.WorkingDirectory = $run
    $info.Environment['LOCALAPPDATA'] = "$run\profile"
    $process = [Diagnostics.Process]::Start($info)
    $script:started += $process
    $process
}

function Invoke-Registration([string]$Exe, [string]$Verb, [int]$Expected = 0) {
    $process = Start-Process -FilePath $Exe -ArgumentList "default-copy $Verb" -WindowStyle Hidden -PassThru
    [void]$process.Handle
    if (!$process.WaitForExit(15000)) { throw "default-copy $Verb timed out" }
    if ($process.ExitCode -ne $Expected) { throw "default-copy $Verb exit=$($process.ExitCode), expected $Expected" }
}

function Get-ClassKey([string]$Exe) {
    $hash = [bigint]::Parse('14695981039346656037')
    foreach ($byte in [Text.Encoding]::UTF8.GetBytes($Exe.ToLowerInvariant())) {
        $hash = (($hash -bxor [bigint]$byte) * [bigint]1099511628211) % [bigint]::Pow(2, 64)
    }
    $hex = ([uint64]$hash).ToString('X16')
    "$classes\CLSID\{A87B7B76-6C8B-4417-$($hex.Substring(0,4))-$($hex.Substring(4))}"
}

function Get-Registered { @($keys | Where-Object { Test-Path -LiteralPath $_ }).Count }

function New-Conflict([string]$Name) {
    $root = "$run\$Name"
    foreach ($side in 'from','to') { [void](New-Item -ItemType Directory -Path "$root\$side") }
    foreach ($file in '01-skip.txt','02-keep.txt','80-free.txt','81-free.txt','99-replace.txt') {
        foreach ($side in 'from','to') {
            if ($side -eq 'to' -and $file -like '*free*') { continue }
            [IO.File]::WriteAllText("$root\$side\$file", "$side $file")
            Set-Content -LiteralPath "$root\$side\$file" -Stream BlinkCheck -Value "$side $file" -NoNewline
        }
    }
    $root
}

function Assert-Folder([string]$Folder, [hashtable]$Expected) {
    $names = @(Get-ChildItem -LiteralPath $Folder -Force | ForEach-Object Name)
    if (($names | Sort-Object) -join '|' -cne (($Expected.Keys | Sort-Object) -join '|')) { throw "Files in ${Folder}: $names" }
    foreach ($name in $names) {
        if ([IO.File]::ReadAllText("$Folder\$name") -cne $Expected[$name] -or
            (Get-Content -LiteralPath "$Folder\$name" -Stream BlinkCheck -Raw) -cne $Expected[$name]) { throw "Content mismatch $Folder\$name" }
    }
}

function Test-Conflict($Process, [string]$Root, [bool]$Cancel, [string]$Label) {
    $source = @{}
    foreach ($file in '01-skip.txt','02-keep.txt','80-free.txt','81-free.txt','99-replace.txt') { $source[$file] = "from $file" }
    $target = @{ '80-free.txt' = 'from 80-free.txt'; '81-free.txt' = 'from 81-free.txt' }
    foreach ($file in '01-skip.txt','02-keep.txt','99-replace.txt') { $target[$file] = "to $file" }
    [void]$Process.Handle
    $window = Wait-Window $Process
    Wait-For { [HostUi]::HasText($window, '같은 이름의 항목이 있습니다') } 'conflict prompt'
    Wait-For { [IO.File]::Exists("$Root\to\80-free.txt") -and [IO.File]::Exists("$Root\to\81-free.txt") } 'free files while waiting'
    Wait-For { [HostUi]::Text($window).StartsWith('중복 항목 확인') } 'waiting state'
    Assert-Folder "$Root\to" $target
    if ($Cancel) {
        [HostUi]::Key([HostUi]::Focus($window), 27)
        Confirm-Yes $Process '작업을 취소하고 창을 닫을까요?'
    } else {
        $answers = @{ '01-skip.txt' = '건너뛰기'; '02-keep.txt' = '둘 다 유지'; '99-replace.txt' = '덮어쓰기' }
        while ($answers.Count) {
            $current = @{}
            Wait-For {
                foreach ($file in $answers.Keys) {
                    if ([HostUi]::HasText($window, "$Root\to\$file")) { $current.Name = $file; return $true }
                }
                $false
            } "prompt for $($answers.Keys -join ', ')"
            Send-Control $Process $answers[$current.Name]
            if ($current.Name -eq '99-replace.txt') { Confirm-Yes $Process '기존 파일을 덮어쓸까요?' }
            $answers.Remove($current.Name)
        }
        $target['02-keep (2).txt'] = $source['02-keep.txt']
        $target['99-replace.txt'] = $source['99-replace.txt']
        Wait-For { [HostUi]::Text($window).StartsWith('완료') } 'completion'
        if (![HostUi]::HasText($window, '건너뜀 1개')) { throw 'Expected one skipped file' }
        Send-Control $Process '닫기'
    }
    if (!$Process.WaitForExit(10000) -or $Process.ExitCode -ne 0) { throw "$Label did not close cleanly" }
    Assert-Folder "$Root\from" $source
    Assert-Folder "$Root\to" $target
    Write-Result "PASS $Label"
}

function Test-Keyboard([string]$Exe) {
    foreach ($cancel in $false, $true) {
        $root = New-Conflict "keyboard-cancel-$cancel"
        $arguments = @('gui','copy') + @(Get-ChildItem -LiteralPath "$root\from" | ForEach-Object FullName) + "$root\to"
        Test-Conflict (Start-App $Exe $arguments) $root $cancel "keyboard conflicts cancel=$cancel"
    }

    $root = "$run\pause"
    foreach ($side in 'from','to') { [void](New-Item -ItemType Directory -Path "$root\$side") }
    $bytes = [byte[]]::new(4096)
    foreach ($i in 1..6000) { [IO.File]::WriteAllBytes("$root\from\$i.bin", $bytes) }
    $process = Start-App $Exe 'gui','copy',"$root\from","$root\to"
    $window = Wait-Window $process
    Wait-For { [HostUi]::Text($window).StartsWith('복사 중') } 'copying'
    Send-Control $process '일시정지'
    Wait-For { [HostUi]::Text($window).StartsWith('일시정지') } 'paused'
    Start-Sleep -Milliseconds 300
    $first = [IO.Directory]::GetFiles("$root\to", '*.bin', 'AllDirectories').Length
    Start-Sleep -Milliseconds 700
    $second = [IO.Directory]::GetFiles("$root\to", '*.bin', 'AllDirectories').Length
    if ($first -ne $second -or $second -ge 6000) { throw "Pause did not hold: $first -> $second" }
    Send-Control $process '재개'
    Wait-For { $process.HasExited -or [HostUi]::Text($window).StartsWith('완료') } 'resumed completion' 60000
    if (!$process.HasExited) { try { Send-Control $process '닫기' } catch { if (!$process.HasExited) { throw } } }
    if (!$process.WaitForExit(10000) -or $process.ExitCode -ne 0) { throw 'Paused copy did not close' }
    $final = [IO.Directory]::GetFiles("$root\to\from", '*.bin').Length
    if ($final -ne 6000) { throw "Copied $final of 6000" }
    Write-Result "PASS keyboard pause held at $first files, resume completed $final"

    $process = Start-App $Exe @()
    $window = Wait-Window $process
    Send-Control $process '설정'
    Wait-For { [HostUi]::Text($window).StartsWith('설정') } 'settings page'
    Send-Control $process '복사 후 파일 내용 검증' 32
    Send-Control $process '설정 저장'
    Wait-For { [IO.File]::Exists("$run\profile\Blink Copy\settings.toml") } 'saved settings'
    Wait-For { [HostUi]::Popup($window) -ne 0 } 'saved notice'
    $popup = [HostUi]::Popup($window)
    Wait-For { [HostUi]::Focus($popup) -ne 0 } 'notice focus'
    [HostUi]::Key([HostUi]::Focus($popup), 13)
    Wait-For { [HostUi]::Popup($window) -eq 0 } 'notice closed'
    if ([IO.File]::ReadAllText("$run\profile\Blink Copy\settings.toml") -notmatch 'verify = true') { throw 'Verification was not saved' }
    Send-Control $process '돌아가기'
    Wait-For { [HostUi]::Text($window).StartsWith('새 작업') } 'new job page'
    [HostUi]::Key([HostUi]::Focus($window), 27)
    if (!$process.WaitForExit(10000)) { throw 'Settings window did not close' }
    Write-Result 'PASS keyboard settings saved in the isolated profile'
}

function Get-App([string]$Exe) {
    Get-Process -Name blink-copy -ErrorAction SilentlyContinue | Where-Object { $_.Path -eq $Exe } | Select-Object -First 1
}

function Invoke-Paste([string]$Root, [string]$Verb) {
    $shell.NameSpace("$Root\from").Items().InvokeVerbEx($Verb)
    $count = [IO.Directory]::GetFileSystemEntries("$Root\from").Length
    Wait-For {
        $list = [Windows.Forms.Clipboard]::GetFileDropList()
        $list.Count -eq $count -and !@($list | Where-Object { (Split-Path -Parent $_) -ne "$Root\from" }).Count
    } "clipboard $Verb"
    $script:sequence = [HostUi]::GetClipboardSequenceNumber()
    $shell.NameSpace("$Root\to").Self.InvokeVerb('paste')
}

function Test-Route([string]$Exe, [string]$Verb, [bool]$Blink, [string]$Label) {
    $root = "$run\route-$([guid]::NewGuid().ToString('N').Substring(0,8))"
    foreach ($side in 'from','to') { [void](New-Item -ItemType Directory -Path "$root\$side") }
    [IO.File]::WriteAllText("$root\from\route.txt", $Label)
    [IO.File]::WriteAllBytes("$root\from\fill.bin", [byte[]]::new(256MB))
    [IO.File]::SetCreationTime("$root\from\route.txt", $old)
    Invoke-Paste $root $Verb
    $seen = $false
    $timer = [Diagnostics.Stopwatch]::StartNew()
    while ($timer.ElapsedMilliseconds -lt 10000) {
        if (Get-App $Exe) { $seen = $true }
        if ([IO.File]::Exists("$root\to\route.txt") -and $timer.ElapsedMilliseconds -gt 1500) { break }
    }
    if ([IO.File]::ReadAllText("$root\to\route.txt") -cne $Label) { throw "$Label content mismatch" }
    if ([IO.File]::Exists("$root\from\route.txt") -ne ($Verb -eq 'copy')) { throw "$Label source state mismatch" }
    $kept = [IO.File]::GetCreationTime("$root\to\route.txt") -eq $old
    if ($seen -ne $Blink -or ($Verb -eq 'copy' -and $kept -ne $Blink)) { throw "$Label handled by the wrong engine. process=$seen creation-kept=$kept" }
    Remove-Item -Path "$root\*\fill.bin"
    Write-Result "PASS $Label process=$seen creation-kept=$kept"
}

function Test-Explorer {
    if (Get-Registered) { throw 'Explorer integration is already enabled. Disable it first.' }
    $formats = [Windows.Forms.Clipboard]::GetDataObject()
    $formats = @(if ($formats) { $formats.GetFormats($false) })
    $files = $text = $null
    $effect = 5
    if ('FileDrop' -in $formats) {
        $files = [Windows.Forms.Clipboard]::GetFileDropList()
        $stream = [Windows.Forms.Clipboard]::GetData('Preferred DropEffect')
        if ($stream) { $effect = $stream.ReadByte() }
    } elseif ([Windows.Forms.Clipboard]::ContainsText() -and !@($formats | Where-Object { $_ -in 'Rich Text Format','HTML Format','Bitmap','DeviceIndependentBitmap' }).Count) {
        $text = [Windows.Forms.Clipboard]::GetText()
    } elseif ($formats.Count) { throw 'The clipboard holds data this test cannot restore. Copy plain text first.' }

    $a, $b = foreach ($name in 'install-a','install-b') {
        [void](New-Item -ItemType Directory -Path "$run\$name")
        foreach ($file in 'blink-copy.exe','blink_copy_shell.dll') { Copy-Item -LiteralPath "$build\$file" -Destination "$run\$name" }
        "$run\$name\blink-copy.exe"
    }
    foreach ($exe in $a, $b) {
        $class = Get-ClassKey $exe
        $script:keys += $class, "$class\InprocServer32"
    }
    $handle = 0
    $desktop = (New-Object -ComObject Shell.Application).Windows().FindWindowSW(0, $null, 8, [ref]$handle, 1)
    $script:shell = $desktop.Document.Application
    $script:sequence = [uint32]0
    try {
        Test-Route $a copy $false 'explorer copy before registration'
        Invoke-Registration $a enable
        if ((Get-Registered) -ne 4) { throw 'Expected four registration keys' }
        Test-Route $a copy $true 'explorer copy with install A'
        Test-Route $a cut $false 'explorer same-volume move stays with Windows'
        Invoke-Registration $b enable 1
        Invoke-Registration $b disable 1
        if ((Get-Registered) -ne 4) { throw 'Another installation changed the registration' }
        Write-Result 'PASS install B cannot take over or remove install A'
        Invoke-Registration $a disable
        if (Get-Registered) { throw 'Registration keys remain' }
        Test-Route $a copy $false 'explorer copy after disable'
        Invoke-Registration $b enable
        Test-Route $b copy $true 'explorer copy with install B'
        foreach ($cancel in $false, $true) {
            $root = New-Conflict "explorer-cancel-$cancel"
            Invoke-Paste $root copy
            Wait-For { Get-App $b } 'install B process'
            $process = Get-App $b
            $script:started += $process
            Test-Conflict $process $root $cancel "explorer paste conflicts cancel=$cancel"
        }
    } finally {
        foreach ($exe in $a, $b) {
            if ((Get-Registered) -and (Get-ItemProperty -LiteralPath $keys[0]).'BlinkCopy.Owner' -eq $exe) { Invoke-Registration $exe disable }
        }
        if ($script:sequence -and [HostUi]::GetClipboardSequenceNumber() -eq $script:sequence) {
            if ($files) {
                $data = [Windows.Forms.DataObject]::new()
                $data.SetFileDropList($files)
                $data.SetData('Preferred DropEffect', [IO.MemoryStream]::new([BitConverter]::GetBytes([int]$effect)))
                [Windows.Forms.Clipboard]::SetDataObject($data, $true)
            } elseif ($text) { [Windows.Forms.Clipboard]::SetText($text) } else { [Windows.Forms.Clipboard]::Clear() }
        }
        Write-Result "registration keys remaining=$(Get-Registered)"
    }
}

$started = @()
try {
    $exe = Join-Path $build 'blink-copy.exe'
    [void](New-Item -ItemType Directory -Path "$run\profile")
    Write-Result "Suite=$Suite OS=$([Environment]::OSVersion.Version) EXE=$((Get-FileHash -LiteralPath $exe).Hash)"
    if ($Suite -in 'All','Keyboard') { Test-Keyboard $exe }
    if ($Suite -ne 'Keyboard') { Test-Explorer }
    Write-Result 'END PASS'
} catch {
    Write-Result "END FAIL $_ at $($_.InvocationInfo.ScriptLineNumber)"
    throw
} finally {
    foreach ($process in $started) { if (!$process.HasExited) { $process.Kill() } }
}
