param(
    [Parameter(Mandatory)][ValidatePattern('^\d{16,22}$')][string]$Stamp,
    [Parameter(Mandatory)][ValidateSet('compare','matrix')][string]$Runner
)
$ErrorActionPreference = "Stop"
$log = Join-Path $PSScriptRoot "..\target\resources-$Stamp.csv"
$out = [System.IO.StreamWriter]::new([System.IO.File]::Open($log, 'CreateNew','Write','Read'))
$out.AutoFlush = $true
try {
    $out.WriteLine("kst,case,app,pid,cpu_100ns,peak_ws_kib,private_bytes,handles,read_bytes,write_bytes,read_ops,write_ops,threads")
    while ([System.Diagnostics.Process]::GetProcessesByName($Runner).Length -gt 0) {
        $time = Get-Date -Format 'yyyy-MM-ddTHH:mm:ss.fffK'
        $processes = Get-CimInstance -ClassName Win32_Process -Filter "Name='SaettaCopy.exe' OR Name='blink-copy.exe'" -Property CommandLine,Name,ProcessId,KernelModeTime,UserModeTime,PeakWorkingSetSize,PrivatePageCount,HandleCount,ReadTransferCount,WriteTransferCount,ReadOperationCount,WriteOperationCount,ThreadCount
        foreach ($app in $processes) {
            if ($app.CommandLine -notlike "*$Stamp*") { continue }
            $case = [regex]::Match($app.CommandLine,"[DEF]:\\test\\blink-[a-zA-Z0-9-]+$Stamp[a-zA-Z0-9-]*").Value
            if (!$case) {continue}
            $cpu = [uint64]$app.KernelModeTime + [uint64]$app.UserModeTime
            $out.WriteLine((@($time,$case,$app.Name,$app.ProcessId,$cpu,$app.PeakWorkingSetSize,$app.PrivatePageCount,$app.HandleCount,$app.ReadTransferCount,$app.WriteTransferCount,$app.ReadOperationCount,$app.WriteOperationCount,$app.ThreadCount) -join ','))
        }
        Start-Sleep -Milliseconds 700
    }
} finally {
    $out.Dispose()
}
Write-Output $log
