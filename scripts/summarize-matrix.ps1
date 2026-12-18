<#
.SYNOPSIS
    Validate explicitly selected compare-large and matrix CSVs and write a new report.
.EXAMPLE
    $files = @('target\matrix-fixed-1797597397037578900.csv',
               'target\matrix-fixed-1797598088972493600.csv',
               'target\matrix-fixed-1797598260647203100.csv')
    .\scripts\summarize-matrix.ps1 -CsvPath $files -OutDir target\fixed-report -Partial
.EXAMPLE
    .\scripts\summarize-matrix.ps1 -CsvPath $standardCsv -OutDir target\standard-report -FixedOnly
.DESCRIPTION
    Omit -Partial for a complete report. The full matrix has 126 runs.
    -FixedOnly reports the 72 D/E runs, including those from older mixed logs.
    All supplied USB large runs must use the same size (750 MiB or legacy 2 GiB).
    Include each rerun only once.
    Supply a PowerShell string array, including when calling via -Command.
    Resource logs are optional siblings of their corresponding input files.
#>
[CmdletBinding()]
param(
    [Parameter(Mandatory)][Alias('Csv', 'InputCsv')][string[]]$CsvPath,
    [Parameter(Mandatory)][Alias('OutputDirectory', 'OutputDir')][string]$OutDir,
    [switch]$Partial,
    [switch]$FixedOnly
)
Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'
$invariant = [Globalization.CultureInfo]::InvariantCulture
$utf8 = [Text.UTF8Encoding]::new($false, $true)
$output = $ExecutionContext.SessionState.Path.GetUnresolvedProviderPathFromPSPath($OutDir)
if (Test-Path -LiteralPath $output) { throw "Output directory must be new: $output" }

# Keep this order in sync with Case::order in examples/matrix.rs. The first
# three drives also match the alternating order in examples/compare.rs.
$routes = @('DD','EE','FF','DE','ED','EF','FE')
$planRoutes = @($routes | Where-Object { !$FixedOnly -or !$_.Contains('F') })
$layouts = [ordered]@{
    large = @(1, 0, 2147483648L)
    mixed = @(145, 0, 151519232)
    tree  = @(256, 56, 1048576)
}
$expectedSeries = $layouts.Count * $planRoutes.Count
$usbLargeBytes = $null
$usbReducedBytes = [string](750 * 1MB)
$phases = @('prepare_ms','source_flush_ms','copy_ms','target_flush_ms','copy_flush_ms','target_verify_ms','source_verify_ms')
$shared = @('prepare_ms','source_flush_ms','source_verify_ms')
$counters = @('cpu_100ns','peak_ws_kib','private_bytes','handles','read_bytes','write_bytes','read_ops','write_ops','threads')
$resourceMetrics = @('cpu_ms','peak_ws_mib','private_mib','read_mib','write_mib')
$timingHeader = 'round,route,mode,position,engine,files,dirs,bytes,prepare_ms,source_flush_ms,copy_ms,target_flush_ms,target_verify_ms,source_verify_ms,mib_per_second,mib_per_second_with_flush,saetta_internal_s,blake3'
$compareHeader = $timingHeader.Replace('route','base').Replace('dirs,','').Replace('source_verify_ms,','source_verify_ms,files_per_second,')
$resourceHeader = 'kst,case,app,pid,' + ($counters -join ',')

function Read-Snapshot([string]$Path, [string]$Header) {
    # The runner and sampler may still hold their files open during diagnostics.
    # Read once, never mutate the log, and ignore a partial final line only in
    # diagnostic mode. All three writers terminate every record with LF.
    $file = [IO.File]::Open($Path, 'Open', 'Read', 'ReadWrite')
    try {
        $reader = [IO.StreamReader]::new($file, $utf8, $true)
        try { $text = $reader.ReadToEnd() } finally { $reader.Dispose() }
    } finally { $file.Dispose() }
    $end = $text.LastIndexOf([char]10)
    if ($end -lt 0) { throw "Missing CSV header: $Path" }
    if ($end -ne $text.Length - 1) {
        if (!$Partial) { throw "Unfinished final CSV record: $Path" }
        Write-Warning "Ignoring unfinished final line in $Path"
        $text = $text.Substring(0, $end + 1)
    }
    $first = $text.Substring(0, $text.IndexOf([char]10)).TrimEnd([char]13)
    if ($first -cne $Header) { throw "Unexpected CSV header: $Path" }
    ConvertFrom-Csv -InputObject $text
}

function Get-Engine([string]$Route, [int]$Round, [int]$Position) {
    if (([array]::IndexOf($routes, $Route) + $Round + $Position) % 2 -eq 0) { 'Saetta' } else { 'Blink' }
}

function Read-Time([string]$Value, [string]$Field, [string]$Location) {
    if ($Value -cnotmatch '^[0-9]+(?:\.[0-9]+)?$') { throw "Invalid $Field at $Location" }
    [decimal]::Parse($Value, $invariant)
}

function Format-Number($Value, [string]$Pattern = '0.000') {
    if ($null -ne $Value) { $Value.ToString($Pattern, $invariant) }
}

function Get-Stats([decimal[]]$Values) {
    $sorted = @($Values | Sort-Object)
    $count = $sorted.Count
    $middle = [int][Math]::Floor($count / 2)
    $median = $sorted[$middle]
    if ($count % 2 -eq 0) { $median = ($median + $sorted[$middle - 1]) / 2 }
    [pscustomobject]@{
        median = $median
        min = $sorted[0]
        max = $sorted[-1]
    }
}

function Format-Stats($Stats) {
    "$(Format-Number $Stats.median) [$(Format-Number $Stats.min)–$(Format-Number $Stats.max)]"
}

function Write-Table([string]$Name, $Rows, [string]$EmptyHeader) {
    $lines = if (!$Rows.Count) {
        $EmptyHeader
    } elseif ($PSVersionTable.PSVersion.Major -lt 6) {
        $Rows | ConvertTo-Csv -NoTypeInformation
    } else {
        $Rows | ConvertTo-Csv
    }
    [IO.File]::WriteAllLines((Join-Path $output $Name), [string[]]$lines, $utf8)
}

# Match both possible drive prefixes. The sampler can see the source or the
# destination first on the command line, but the case tag contains both drives.
function Add-Samples($Log, $Samples, $Lookup) {
    foreach ($sample in $Samples) {
        $engine = switch ($sample.app) {
            'SaettaCopy.exe' { 'Saetta' }
            'blink-copy.exe' { 'Blink' }
            default { '' }
        }
        $key = "$($sample.case)|$engine"
        if (!$Lookup.ContainsKey($key)) {
            $Log.unmatched++
            continue
        }
        # A known run outside the selected plan is not an unmatched sample.
        if ($null -eq $Lookup[$key]) { continue }
        if ($sample.pid -notmatch '^[1-9][0-9]*$' -or
            $sample.kst -notmatch '^\d{4}-\d\d-\d\dT\d\d:\d\d:\d\d\.\d{3}[+-]\d\d:\d\d$') {
            $Log.invalid++
            continue
        }
        $valid = $true
        foreach ($name in $counters) {
            if ($sample.$name -notmatch '^[0-9]+$') { $valid = $false; break }
        }
        if (!$valid) { $Log.invalid++; continue }
        $Log.matched++
        $run = $Lookup[$key]
        if ($run.samples -eq 0) {
            $run.pid = $sample.pid
            $run.first_kst = $sample.kst
            $run.resource_status = 'sampled'
        } elseif ($run.pid -ne $sample.pid) {
            # Two processes for a single case cannot be safely added together.
            $run.resource_status = 'ambiguous_pid'
        }
        $run.last_kst = $sample.kst
        $run.samples++
        foreach ($name in $counters) {
            $value = [uint64]$sample.$name
            if ($null -eq $run.$name -or $value -gt $run.$name) { $run.$name = $value }
        }
    }
}

$records = @{}
$logs = [ordered]@{}
foreach ($path in $CsvPath) {
    $file = Get-Item -LiteralPath $path
    if ($file.Name -cnotmatch '^(compare-large|matrix-(?:standard|fixed|usb|all|DD|EE|FF|DE|ED|EF|FE))-([0-9]{16,22})\.csv$') {
        throw "Expected a stamped compare-large or matrix CSV: $path"
    }
    $runner = $Matches[1]
    $stamp = $Matches[2]
    if ($logs.Contains($stamp)) { throw "Duplicate input stamp $stamp" }
    $compare = $runner -eq 'compare-large'
    $header = if ($compare) { $compareHeader } else { $timingHeader }
    $rows = @(Read-Snapshot $file.FullName $header)
    $resourcePath = Join-Path $file.DirectoryName "resources-$stamp.csv"
    $hasLog = Test-Path -LiteralPath $resourcePath -PathType Leaf
    $log = [pscustomobject][ordered]@{
        csv = $file.Name
        stamp = $stamp
        rows = 0
        resource_csv = if ($hasLog) { "resources-$stamp.csv" } else { '' }
        matched = 0
        unmatched = 0
        invalid = 0
    }
    $logs[$stamp] = $log
    $lookup = @{}
    $previous = $null
    for ($i = 0; $i -lt $rows.Count; $i++) {
        $row = $rows[$i]
        $where = "$($file.Name) line $($i+2)"
        $mode = $row.mode
        if ($compare) {
            if ($row.base -cnotmatch '^([DEF]):\\test$' -or $mode -cne 'large') {
                throw "Unexpected compare case at $where"
            }
            $route = $Matches[1] * 2
            $dirs = '0'
        } else {
            $route = $row.route
            $dirs = $row.dirs
        }
        if ($routes -cnotcontains $route -or $layouts.Keys -cnotcontains $mode -or
            $row.round -cnotmatch '^[123]$' -or $row.position -cnotmatch '^[12]$') {
            throw "Invalid route, dataset, round or position at $where"
        }
        if ($runner -eq 'matrix-standard' -and $route.Contains('F')) {
            throw "Unexpected USB route $route in a standard run at $where"
        }
        $round = [int]$row.round
        $position = [int]$row.position
        $engine = Get-Engine $route $round $position
        $case = "$mode/$route/$round"
        $key = "$case/$engine"
        if ($row.engine -cne $engine -or $position -ne (1 + $i % 2)) {
            throw "Wrong execution order at $where, expected position $(1 + $i % 2) and $engine for $case"
        }
        if ($row.blake3 -cne 'ok') { throw "BLAKE3 check failed at $where" }
        $layout = $layouts[$mode]
        $bytes = [string]$layout[2]
        if ($mode -eq 'large' -and $route.Contains('F')) {
            if ($row.bytes -notin @($bytes, $usbReducedBytes)) {
                throw "Unexpected USB large byte count at $where"
            }
            if ($null -ne $usbLargeBytes -and $row.bytes -ne $usbLargeBytes) {
                throw "Mixed USB large sizes ($usbLargeBytes and $($row.bytes) bytes) at $where"
            }
            $usbLargeBytes = $row.bytes
            $bytes = $usbLargeBytes
        }
        if ($row.files -ne [string]$layout[0] -or $dirs -ne [string]$layout[1] -or $row.bytes -ne $bytes) {
            throw "Unexpected file, directory or byte count for $mode at $where"
        }
        if ($records.ContainsKey($key)) { throw "Duplicate run $key at $where" }
        $run = [ordered]@{
            csv = $file.Name; stamp = $stamp; mode = $mode; route = $route
            round = $round; position = $position; engine = $engine
            files = $row.files; dirs = $dirs; bytes = $row.bytes; blake3 = $row.blake3
        }
        foreach ($phase in $phases) {
            if ($phase -eq 'copy_flush_ms') { $run[$phase] = $run.copy_ms + $run.target_flush_ms }
            else { $run[$phase] = Read-Time $row.$phase $phase $where }
        }
        if ($run.copy_ms -le 0) { throw "Nonpositive copy duration at $where" }
        if ($position -eq 2) {
            if ($previous.mode -ne $mode -or $previous.route -ne $route -or $previous.round -ne $round) {
                throw "Unpaired timing records at $where"
            }
            foreach ($phase in $shared) {
                if ($previous.$phase -ne $run.$phase) { throw "Shared $phase differs at $where" }
            }
        }
        if ($engine -eq 'Saetta') {
            $null = Read-Time $row.saetta_internal_s 'saetta_internal_s' $where
        } elseif ($row.saetta_internal_s) {
            throw "Unexpected Saetta timer on a Blink row at $where"
        }
        $run.saetta_internal_s = $row.saetta_internal_s
        $run.resource_status = if ($hasLog) { 'no_sample' } else { 'no_log' }
        $run.samples = 0
        foreach ($field in (@('pid','first_kst','last_kst') + $counters + $resourceMetrics)) {
            $run[$field] = $null
        }
        $previous = [pscustomobject]$run
        $records[$key] = $previous
        $selected = $route -in $planRoutes
        if ($selected) { $log.rows++ }
        $tag = if ($compare) { "blink-copy-large-$stamp-r$round" } else { "blink-matrix-$stamp-$mode-$route-r$round" }
        foreach ($drive in $route.ToCharArray()) {
            $lookup["$($drive):\test\$tag|$engine"] = if ($selected) { $previous } else { $null }
        }
    }
    if ($hasLog) { Add-Samples $log @(Read-Snapshot $resourcePath $resourceHeader) $lookup }
}

$coverage = [Collections.Generic.List[object]]::new()
$runs = [Collections.Generic.List[object]]::new()
$timings = [Collections.Generic.List[object]]::new()
$resources = [Collections.Generic.List[object]]::new()
$overview = [Collections.Generic.List[string]]::new()
$details = [Collections.Generic.List[string]]::new()
$sources = [Collections.Generic.List[string]]::new()
$usage = [Collections.Generic.List[string]]::new()
$missing = [Collections.Generic.List[string]]::new()
$sampled = 0
$ambiguous = 0

# Validate against the selected plan rather than inferring the plan from the CSV.
# Only summarize datasets with all three paired rounds. Missing runs remain
# visible in coverage.csv even if an entire route was never started.
foreach ($mode in $layouts.Keys) {
    foreach ($route in $planRoutes) {
        $pair = @{ Blink = @(); Saetta = @() }
        $label = "$mode | $($route[0])→$($route[1])"
        $absent = @()
        foreach ($round in 1..3) {
            foreach ($position in 1..2) {
                $engine = Get-Engine $route $round $position
                $run = $records["$mode/$route/$round/$engine"]
                $coverage.Add([pscustomobject][ordered]@{
                    mode = $mode; route = $route; round = $round; position = $position; engine = $engine
                    status = if ($run) { 'present' } else { 'missing' }
                    csv = if ($run) { $run.csv } else { '' }
                })
                if (!$run) {
                    $absent += "$round $engine"
                    continue
                }
                if ($run.resource_status -eq 'sampled') {
                    $sampled++
                    $run.cpu_ms = [decimal]$run.cpu_100ns / 10000
                    $run.peak_ws_mib = [decimal]$run.peak_ws_kib / 1024
                    $run.private_mib = [decimal]$run.private_bytes / 1048576
                    $run.read_mib = [decimal]$run.read_bytes / 1048576
                    $run.write_mib = [decimal]$run.write_bytes / 1048576
                } elseif ($run.resource_status -eq 'ambiguous_pid') {
                    $ambiguous++
                    foreach ($field in (@('pid') + $counters)) { $run.$field = $null }
                }
                $pair[$engine] += $run
                $runs.Add($run)
            }
        }
        if ($absent.Count) {
            $missing.Add("| $label | $($absent -join ', ') |")
            continue
        }
        $stats = @{}
        foreach ($phase in $phases) {
            $b = Get-Stats $pair.Blink.$phase
            $s = Get-Stats $pair.Saetta.$phase
            $ratio = if ($s.median -gt 0 -and $phase -notin $shared) { $b.median / $s.median }
            $timings.Add([pscustomobject][ordered]@{
                mode = $mode; route = $route; phase = $phase; rounds = 3
                shared = [int]($phase -in $shared)
                blink_median_ms = Format-Number $b.median
                blink_min_ms = Format-Number $b.min
                blink_max_ms = Format-Number $b.max
                saetta_median_ms = Format-Number $s.median
                saetta_min_ms = Format-Number $s.min
                saetta_max_ms = Format-Number $s.max
                blink_over_saetta = Format-Number $ratio '0.000000'
            })
            $stats[$phase] = [pscustomobject]@{
                blink = Format-Stats $b
                saetta = Format-Stats $s
                ratio = if ($null -ne $ratio) { Format-Number $ratio } else { '—' }
            }
        }
        $copy = $stats.copy_ms
        $total = $stats.copy_flush_ms
        $overview.Add("| $label | $($copy.blink) | $($copy.saetta) | $($copy.ratio) | $($total.blink) | $($total.saetta) | $($total.ratio) |")
        $sources.Add("| $label | $($stats.prepare_ms.blink) | $($stats.source_flush_ms.blink) | $($stats.source_verify_ms.blink) |")
        $flush = $stats.target_flush_ms
        $verify = $stats.target_verify_ms
        $details.Add("| $label | $($flush.blink) | $($flush.saetta) | $($flush.ratio) | $($verify.blink) | $($verify.saetta) | $($verify.ratio) |")
        foreach ($engine in 'Blink','Saetta') {
            $observed = @($pair[$engine] | Where-Object { $_.resource_status -eq 'sampled' })
            $single = @($observed | Where-Object { $_.samples -eq 1 }).Count
            $summary = [ordered]@{
                mode = $mode; route = $route; engine = $engine
                sampled_runs = $observed.Count; single_sample_runs = $single
                samples = if ($observed.Count) { [int](($observed | Measure-Object samples -Sum).Sum) } else { 0 }
            }
            $cells = @()
            foreach ($metric in $resourceMetrics) {
                $values = if ($observed.Count) { Get-Stats $observed.$metric }
                foreach ($stat in 'median','min','max') {
                    $summary["$($metric)_$stat"] = if ($values) { Format-Number $values.$stat '0.000000' }
                }
                $cells += if ($values) { Format-Number $values.median } else { '—' }
            }
            $resources.Add([pscustomobject]$summary)
            $usage.Add("| $label | $engine | $($observed.Count)/3 | $single | $($summary.samples) | $($cells -join ' | ') |")
        }
    }
}

$gaps = $coverage.Count - $runs.Count
if ($gaps -and !$Partial) {
    throw "Incomplete matrix: $($runs.Count)/$($coverage.Count) records, $gaps missing. Use -Partial for coverage.csv and complete three-round series."
}
foreach ($run in $runs) {
    foreach ($phase in $phases) { $run.$phase = Format-Number $run.$phase }
    foreach ($metric in $resourceMetrics) { $run.$metric = Format-Number $run.$metric '0.000000' }
}

$status = if ($gaps) { '부분 집계' } else { '전체 집계' }
$markdown = @(
    "# Blink Copy와 Saetta 파일 복사 비교 · $status"
    ''
    "계획한 실행 $($coverage.Count)건 중 $($runs.Count)건을 확인했습니다. 3회씩 두 프로그램을 모두 측정한 조건은 $($overview.Count)/$($expectedSeries)개입니다."
    if ($FixedOnly) {
        'D(HDD)와 E(SSD) 사이 및 각 드라이브 내부의 네 방향만 집계했습니다. 화살표는 원본에서 대상으로의 복사 방향입니다.'
        if ($records.Count -gt $runs.Count) {
            "입력에서 USB가 포함된 실행 $($records.Count - $runs.Count)건과 해당 자원 표본을 제외했습니다."
        }
    } else {
        'D는 HDD, E는 SSD, F는 USB 드라이브입니다. 화살표는 원본에서 대상으로의 복사 방향입니다.'
    }
    ''
    '| 유형 | 구성 | 파일 수 | 하위 폴더 수 | 데이터 |'
    '|---|---|---:|---:|---:|'
    if ($FixedOnly -or $usbLargeBytes -eq [string]$layouts.large[2]) {
        '| large | 단일 대용량 파일 | 1 | 0 | 2 GiB |'
    } else {
        '| large | 단일 대용량 파일 · D와 E만 사용 | 1 | 0 | 2 GiB |'
        $usbSize = if ($usbLargeBytes -eq $usbReducedBytes) { '750 MiB' } else { '미측정' }
        "| large | 단일 대용량 파일 · F 포함(F→F, E→F, F→E) | 1 | 0 | $usbSize |"
    }
    '| mixed | 4 KiB 128개, 1 MiB 16개, 128 MiB 1개 | 145 | 0 | 144.5 MiB |'
    '| tree | 여러 단계의 폴더와 빈 폴더 20개 | 256 | 56 | 1 MiB |'
    ''
    '회차마다 두 프로그램이 원본을 공유하며 선후 순서를 교대했습니다. 파일 수, 폴더 수, 바이트 수 및 원본·대상 BLAKE3 검증 성공 기록을 확인했습니다.'
    '시간은 밀리초 단위의 중앙값 [최소–최대]입니다. B/S는 Blink Copy 중앙값을 Saetta 중앙값으로 나눈 시간 비율입니다. 1보다 작으면 Blink Copy가 더 빨랐습니다.'
    ''
    '## 복사와 대상 쓰기 완료'
    ''
    '복사는 프로세스를 시작하기 직전부터 Blink Copy가 정상 종료하거나 Saetta가 해당 작업의 완료 내역을 기록한 것을 확인할 때까지입니다. Saetta 내부 시간은 비교에 사용하지 않았습니다.'
    '복사와 쓰기 완료를 합친 시간은 각 회차의 복사 시간에 그 회차의 대상 flush 시간을 더한 뒤 집계했습니다. 준비와 원본·대상 검증은 별도로 측정했습니다.'
    ''
    '| 유형 | 경로 | Blink 복사 | Saetta 복사 | B/S | Blink 복사+flush | Saetta 복사+flush | B/S |'
    '|---|---|---:|---:|---:|---:|---:|---:|'
    $overview
    ''
    '## 대상 쓰기 완료와 무결성 검증'
    ''
    'flush는 시험 도구가 복사 후 파일을 열고 운영체제에 쓰기 완료를 요청해 반환될 때까지의 시간입니다. 장치 내부 캐시 상태에 따라 실제 저장 시점은 다를 수 있습니다.'
    ''
    '| 유형 | 경로 | Blink 대상 flush | Saetta 대상 flush | B/S | Blink 대상 검증 | Saetta 대상 검증 | B/S |'
    '|---|---|---:|---:|---:|---:|---:|---:|'
    $details
    ''
    '## 공통 원본 준비와 검증'
    ''
    '원본 준비와 flush는 두 프로그램 실행 전에 한 번, 원본 재검증은 두 프로그램 실행 후 한 번 수행했습니다. 두 행에 반복되는 공통 측정값은 회차마다 한 번만 반영했습니다.'
    ''
    '| 유형 | 경로 | 원본 준비 | 원본 flush | 원본 검증 |'
    '|---|---|---:|---:|---:|'
    $sources
    ''
    '## 프로그램별 자원 표본'
    ''
    "전체 $($runs.Count)건 중 $($sampled)건에 단일 프로세스의 표본을 연결했습니다. 여러 프로세스가 겹쳐 제외한 실행은 $($ambiguous)건입니다."
    '표본은 Windows 프로세스 조회 후 약 700 ms씩 기다리며 수집했습니다. 짧은 실행은 누락되거나 한 번만 관측될 수 있습니다. 실행 수는 표본이 있는 회차, 단일은 한 번만 관측된 회차, 표본은 관측 횟수의 합입니다.'
    '각 실행에서 관측한 최댓값을 구한 뒤 표본이 있는 회차의 중앙값을 표시합니다. 누락은 —로 표시했고 관측된 0은 그대로 두었습니다. 실행 종료 직전 값이나 실제 최댓값을 놓칠 수 있어 프로그램 간 자원 효율 판단에는 한계가 있습니다.'
    'CPU는 누적 사용자·커널 시간입니다. 작업 집합은 Windows가 보고한 최대 작업 집합, 전용은 프로세스 전용 바이트입니다. 읽기·쓰기는 프로세스가 요청한 누적 논리 I/O이며 물리 디스크 전송량은 수집하지 않았습니다.'
    ''
    '| 유형 | 경로 | 프로그램 | 실행 수 | 단일 | 표본 | CPU ms | 작업 집합 MiB | 전용 MiB | 읽기 MiB | 쓰기 MiB |'
    '|---|---|---|---:|---:|---:|---:|---:|---:|---:|---:|'
    $usage
    ''
    '## 측정 파일과 표본 연결'
    ''
    '입력과 동일한 폴더에서 같은 식별자의 자원 로그를 찾아 유형, 경로, 회차, 프로그램을 대조했습니다. 아직 측정 결과가 없는 표본은 미연결로 집계했습니다.'
    ''
    '| 측정 파일 | 실행 수 | 자원 로그 | 연결 | 미연결 | 형식 오류 |'
    '|---|---:|---|---:|---:|---:|'
    foreach ($log in $logs.Values) {
        $name = if ($log.resource_csv) { $log.resource_csv } else { '없음' }
        "| $($log.csv) | $($log.rows) | $name | $($log.matched) | $($log.unmatched) | $($log.invalid) |"
    }
    ''
    '[실행 계획과 누락 여부](coverage.csv) · [회차별 시간과 프로세스 카운터](runs.csv) · [단계별 시간](timings.csv) · [자원별 중앙값과 범위](resources.csv) · [입력 내역](inputs.csv)'
    if ($gaps) {
        ''
        "## 미완료 조건과 누락된 실행 $($gaps)건"
        ''
        '아래 조건은 시간과 자원 비교표에서 제외했습니다. 숫자는 회차입니다.'
        ''
        '| 유형 | 경로 | 누락된 회차와 프로그램 |'
        '|---|---|---|'
        $missing
    }
)

# Validate and aggregate before creating anything. Never overwrite earlier
# reports or scan target for additional measurements on the caller's behalf.
$runHeader = (@('csv','stamp','mode','route','round','position','engine','files','dirs','bytes','blake3') +
    $phases + @('saetta_internal_s','resource_status','samples','pid','first_kst','last_kst') + $counters + $resourceMetrics) -join ','
$usageHeader = 'mode,route,engine,sampled_runs,single_sample_runs,samples'
foreach ($metric in $resourceMetrics) {
    $usageHeader += ",$($metric)_median,$($metric)_min,$($metric)_max"
}
$null = New-Item -ItemType Directory -Path $output
Write-Table 'inputs.csv' $logs.Values ''
Write-Table 'coverage.csv' $coverage ''
Write-Table 'runs.csv' $runs $runHeader
Write-Table 'timings.csv' $timings 'mode,route,phase,rounds,shared,blink_median_ms,blink_min_ms,blink_max_ms,saetta_median_ms,saetta_min_ms,saetta_max_ms,blink_over_saetta'
Write-Table 'resources.csv' $resources $usageHeader
[IO.File]::WriteAllLines((Join-Path $output 'report.md'), [string[]]$markdown, $utf8)
Write-Output "$($runs.Count)/$($coverage.Count) runs, $gaps missing, $($overview.Count)/$expectedSeries complete series, $sampled sampled runs. $output"
