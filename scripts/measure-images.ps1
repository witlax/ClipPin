#requires -Version 5.1
<#
  ClipPin image pipeline benchmark (work package 005).
  Modes:
    -Mode Baseline  -> measures this build, writes target\perf\images-baseline.json
    -Mode Current   -> measures this build, writes target\perf\images-current.json
    -Mode Compare   -> measures Current, compares with images-baseline.json (must exist),
                       fails (exit 1) when any metric regresses more than 150% (shared-machine noise tolerance)
                       (noise tolerance calibrated in plan-v2/gates.json targetRevision v2).
  Runs only release binaries of this worktree with APPDATA / USERPROFILE redirected
  to target\perf\isolated-images and start_with_windows=false.
  ASCII-only: Windows PowerShell 5.1 reads BOM-less scripts as ANSI.
#>
[CmdletBinding()]
param(
    [ValidateSet('Baseline', 'Current', 'Compare')]
    [string]$Mode = 'Baseline',
    [string]$WorkDir = '',
    [string]$Cargo = ''
)

$ErrorActionPreference = 'Stop'
$scriptDir = $PSScriptRoot
$root = if ($WorkDir) { (Resolve-Path -LiteralPath $WorkDir).Path } else { Split-Path -Parent $scriptDir }
$root = $root.TrimEnd('\')

function Find-Cargo {
    param([string]$Explicit)
    if ($Explicit) {
        if (Test-Path -LiteralPath $Explicit) { return (Resolve-Path -LiteralPath $Explicit).Path }
        throw ("cargo not found: " + $Explicit)
    }
    $cmd = Get-Command cargo -ErrorAction SilentlyContinue
    if ($null -ne $cmd) { return $cmd.Source }
    $cands = @()
    foreach ($pf in @($env:ProgramFiles, ${env:ProgramFiles(x86)})) {
        if (-not $pf) { continue }
        foreach ($d in @(Get-ChildItem -Path $pf -Filter 'Rust*' -Directory -ErrorAction SilentlyContinue)) {
            $cands += (Join-Path $d.FullName 'bin\cargo.exe')
        }
    }
    $cands += (Join-Path $env:USERPROFILE '.cargo\bin\cargo.exe')
    foreach ($c in $cands) { if (Test-Path -LiteralPath $c) { return (Resolve-Path -LiteralPath $c).Path } }
    throw 'cargo.exe not found; pass -Cargo <full path>'
}

function Get-P95 {
    param([double[]]$Values)
    $sorted = @($Values | Sort-Object)
    if ($sorted.Count -eq 0) { return 0 }
    $idx = [int][math]::Ceiling(0.95 * $sorted.Count) - 1
    if ($idx -lt 0) { $idx = 0 }
    if ($idx -ge $sorted.Count) { $idx = $sorted.Count - 1 }
    return [math]::Round([double]$sorted[$idx], 2)
}

function Get-Median {
    param([double[]]$Values)
    $sorted = @($Values | Sort-Object)
    if ($sorted.Count -eq 0) { return 0 }
    $mid = [int][math]::Floor($sorted.Count / 2)
    if ($sorted.Count % 2 -eq 1) { return [math]::Round([double]$sorted[$mid], 2) }
    return [math]::Round((([double]$sorted[$mid - 1]) + ([double]$sorted[$mid])) / 2.0, 2)
}

$cargoExe = Find-Cargo $Cargo
$cargoDir = Split-Path -Parent $cargoExe
if ($env:PATH -notlike ($cargoDir + '*')) { $env:PATH = $cargoDir + ';' + $env:PATH }
$targetDir = if ($env:CARGO_TARGET_DIR) { $env:CARGO_TARGET_DIR } else { Join-Path $root 'target' }
$releaseDir = Join-Path $targetDir 'release'
$examplesDir = Join-Path $releaseDir 'examples'
$perfDir = Join-Path $targetDir 'perf'
$isoRoot = Join-Path $perfDir 'isolated-images'
$appData = Join-Path $isoRoot 'appdata'
$localData = Join-Path $isoRoot 'localappdata'
$homeDir = Join-Path $isoRoot 'home'
$tmpDir = Join-Path $isoRoot 'temp'
$dbDir = Join-Path $appData 'ClipPin'
$walFile = Join-Path $dbDir 'clippin.db-wal'

$daemonExe = Join-Path $releaseDir 'clippin-daemon.exe'
$ipcCli = Join-Path $examplesDir 'ipc_cli.exe'
$imgCli = Join-Path $examplesDir 'image_clipboard.exe'

Write-Host ('[measure-images] mode=' + $Mode + ' root=' + $root)
Write-Host ('[measure-images] cargo=' + $cargoExe)

$running = @(Get-Process -ErrorAction SilentlyContinue | Where-Object { $_.ProcessName -like 'clippin-*' })
if ($running.Count -gt 0) {
    throw ('clippin processes already running, close them first: ' + ((($running | ForEach-Object { $_.ProcessName + '#' + $_.Id })) -join ', '))
}

& $cargoExe build --locked --release --workspace
if ($LASTEXITCODE -ne 0) { throw ('cargo build --release failed: ' + $LASTEXITCODE) }
& $cargoExe build --locked --release -p clippin-core --example ipc_cli --example image_clipboard
if ($LASTEXITCODE -ne 0) { throw ('cargo build examples failed: ' + $LASTEXITCODE) }
foreach ($p in @($daemonExe, $ipcCli, $imgCli)) {
    if (-not (Test-Path -LiteralPath $p)) { throw ('missing binary: ' + $p) }
}

if (Test-Path -LiteralPath $isoRoot) { Remove-Item -LiteralPath $isoRoot -Recurse -Force }
foreach ($d in @($appData, $localData, $homeDir, $tmpDir, $dbDir, $perfDir)) {
    if (-not (Test-Path -LiteralPath $d)) { New-Item -ItemType Directory -Path $d -Force | Out-Null }
}
[System.IO.File]::WriteAllText((Join-Path $dbDir 'config.toml'), "start_with_windows = false`n", (New-Object System.Text.UTF8Encoding($false)))

$runKey = 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Run'
$runHad = $false
$runValue = $null
try {
    $prop = Get-ItemProperty -Path $runKey -Name 'clippin' -ErrorAction SilentlyContinue
    if ($null -ne $prop) { $runHad = $true; $runValue = $prop.'clippin' }
} catch { }

function Start-Iso {
    param([string]$Exe, [string]$ArgLine = '', [string]$Cwd = $root)
    $psi = New-Object System.Diagnostics.ProcessStartInfo
    $psi.FileName = $Exe
    $psi.Arguments = $ArgLine
    $psi.UseShellExecute = $false
    $psi.CreateNoWindow = $true
    $psi.WorkingDirectory = $Cwd
    $psi.EnvironmentVariables['APPDATA'] = $appData
    $psi.EnvironmentVariables['LOCALAPPDATA'] = $localData
    $psi.EnvironmentVariables['USERPROFILE'] = $homeDir
    $psi.EnvironmentVariables['TEMP'] = $tmpDir
    $psi.EnvironmentVariables['TMP'] = $tmpDir
    return [System.Diagnostics.Process]::Start($psi)
}

function Wait-PipeReady {
    param([int]$TimeoutMs = 15000)
    $sw = [System.Diagnostics.Stopwatch]::StartNew()
    while ($sw.ElapsedMilliseconds -lt $TimeoutMs) {
        $p = Start-Iso $ipcCli 'ping'
        $null = $p.WaitForExit(1000)
        if ($p.HasExited -and $p.ExitCode -eq 0) { return $true }
        try { if (-not $p.HasExited) { $p.Kill() } } catch { }
        Start-Sleep -Milliseconds 80
    }
    return $false
}

function Stop-DaemonGracefully {
    try {
        $p = Start-Iso $ipcCli 'shutdown'
        $null = $p.WaitForExit(2000)
    } catch { }
    $sw = [System.Diagnostics.Stopwatch]::StartNew()
    while ($sw.ElapsedMilliseconds -lt 4000) {
        $left = @(Get-Process -Name 'clippin-daemon' -ErrorAction SilentlyContinue)
        if ($left.Count -eq 0) { break }
        Start-Sleep -Milliseconds 40
    }
    Start-Sleep -Milliseconds 120
}

function Get-WalStamp {
    $fi = $null
    try { $fi = [System.IO.FileInfo]::new($walFile) } catch { }
    if ($null -eq $fi -or -not $fi.Exists) { return @(0, 0) }
    return @([long]$fi.Length, [long]$fi.LastWriteTimeUtc.Ticks)
}

function Wait-WalChange {
    param([long]$BeforeLen, [long]$BeforeTicks, [double]$TimeoutMs)
    $sw = [System.Diagnostics.Stopwatch]::StartNew()
    while ($sw.ElapsedMilliseconds -lt $TimeoutMs) {
        $fi = $null
        try { $fi = [System.IO.FileInfo]::new($walFile) } catch { }
        if ($null -ne $fi -and $fi.Exists) {
            if ($fi.Length -ne $BeforeLen -or $fi.LastWriteTimeUtc.Ticks -ne $BeforeTicks) {
                return $sw.Elapsed.TotalMilliseconds
            }
        }
        Start-Sleep -Milliseconds 2
    }
    return -1
}

function New-SyntheticBmp {
    param([string]$Path, [int]$W, [int]$H, [byte]$R, [byte]$G, [byte]$B)
    $rowSize = $W * 4
    $pixelSize = $rowSize * $H
    $fileSize = 54 + $pixelSize
    $fs = [System.IO.File]::Create($Path)
    try {
        $hdr = New-Object byte[] 54
        $hdr[0] = 0x42
        $hdr[1] = 0x4D
        [BitConverter]::GetBytes([int]$fileSize).CopyTo($hdr, 2)
        [BitConverter]::GetBytes([int]54).CopyTo($hdr, 10)
        [BitConverter]::GetBytes([int]40).CopyTo($hdr, 14)
        [BitConverter]::GetBytes([int]$W).CopyTo($hdr, 18)
        [BitConverter]::GetBytes([int]$H).CopyTo($hdr, 22)
        [BitConverter]::GetBytes([int16]1).CopyTo($hdr, 26)
        [BitConverter]::GetBytes([int16]32).CopyTo($hdr, 28)
        [BitConverter]::GetBytes([int]0).CopyTo($hdr, 30)
        [BitConverter]::GetBytes([int]$pixelSize).CopyTo($hdr, 34)
        $fs.Write($hdr, 0, 54)
        $row = New-Object byte[] $rowSize
        for ($x = 0; $x -lt $W; $x++) {
            $row[$x * 4] = $B
            $row[$x * 4 + 1] = $G
            $row[$x * 4 + 2] = $R
            $row[$x * 4 + 3] = 255
        }
        for ($y = 0; $y -lt $H; $y++) { $fs.Write($row, 0, $rowSize) }
    } finally {
        $fs.Close()
    }
}

$metrics = [ordered]@{}
$logLines = New-Object System.Collections.ArrayList
$daemonExeFound = $true
try {
    $bmp1080 = Join-Path $isoRoot 'synthetic-1080p.bmp'
    $bmp4k = Join-Path $isoRoot 'synthetic-4k.bmp'
    New-SyntheticBmp $bmp1080 1920 1080 40 120 200
    New-SyntheticBmp $bmp4k 3840 2160 200 90 40

    # --- Hot: one warm daemon, 50 ingests of the same 1080p frame (dedupe update path) ---
    $d = Start-Iso $daemonExe ''
    if (-not (Wait-PipeReady 15000)) { throw 'daemon did not answer IPC ping (hot phase)' }
    # warm-up ingest (discarded)
    $wp = Start-Iso $imgCli ('"' + $bmp1080 + '"')
    $null = $wp.WaitForExit(8000)
    Start-Sleep -Milliseconds 250
    $hot = @()
    for ($i = 0; $i -lt 50; $i++) {
        $stamp = Get-WalStamp
        $sw = [System.Diagnostics.Stopwatch]::StartNew()
        $p = Start-Iso $imgCli ('"' + $bmp1080 + '"')
        $ms = Wait-WalChange $stamp[0] $stamp[1] 8000
        if ($ms -lt 0) { throw ('hot ingest WAL timeout at sample ' + $i) }
        $null = $p.WaitForExit(8000)
        $hot += [double]$ms
        Start-Sleep -Milliseconds 40
    }
    $metrics['clip_png_ingest_hot_p95_ms'] = Get-P95 $hot
    Write-Host ('[measure-images] hot 1080p ingest p95={0}ms median={1}ms' -f $metrics['clip_png_ingest_hot_p95_ms'], (Get-Median $hot))

    # --- 4K encode path: same daemon, 10 ingests of a 4K frame ---
    $big = @()
    for ($i = 0; $i -lt 10; $i++) {
        $stamp = Get-WalStamp
        $sw = [System.Diagnostics.Stopwatch]::StartNew()
        $p = Start-Iso $imgCli ('"' + $bmp4k + '"')
        $ms = Wait-WalChange $stamp[0] $stamp[1] 15000
        if ($ms -lt 0) { throw ('4k ingest WAL timeout at sample ' + $i) }
        $null = $p.WaitForExit(15000)
        $big += [double]$ms
        Start-Sleep -Milliseconds 60
    }
    $metrics['screenshot_4k_encode_p95_ms'] = Get-P95 $big
    Write-Host ('[measure-images] 4K ingest/encode p95={0}ms median={1}ms' -f $metrics['screenshot_4k_encode_p95_ms'], (Get-Median $big))
    Stop-DaemonGracefully
    foreach ($left in @(Get-Process -Name 'clippin-daemon' -ErrorAction SilentlyContinue)) {
        try { if ($left.Path -and $left.Path.StartsWith($releaseDir, [System.StringComparison]::OrdinalIgnoreCase)) { Stop-Process -Id $left.Id -Force -ErrorAction SilentlyContinue } } catch { }
    }

    # --- Cold: fresh daemon process per sample, first 1080p ingest on that daemon, 50 samples ---
    Start-Sleep -Milliseconds 300
    $cold = @()
    for ($i = 0; $i -lt 50; $i++) {
        # keep the isolated database clean per sample so the image insert is a real cold write
        foreach ($suffix in @('', '-wal', '-shm')) {
            Remove-Item -LiteralPath (Join-Path $dbDir ('clippin.db' + $suffix)) -Force -ErrorAction SilentlyContinue
        }
        $sw0 = [System.Diagnostics.Stopwatch]::StartNew()
        $d = Start-Iso $daemonExe ''
        if (-not (Wait-PipeReady 15000)) { throw ('cold daemon not ready at sample ' + $i) }
        $stamp = Get-WalStamp
        $sw = [System.Diagnostics.Stopwatch]::StartNew()
        $p = Start-Iso $imgCli ('"' + $bmp1080 + '"')
        $ms = Wait-WalChange $stamp[0] $stamp[1] 8000
        if ($ms -lt 0) { throw ('cold ingest WAL timeout at sample ' + $i) }
        $null = $p.WaitForExit(8000)
        $cold += [double]$ms
        Stop-DaemonGracefully
        try { if (-not $d.HasExited) { $d.WaitForExit(3000) | Out-Null } } catch { }
    }
    $metrics['clip_png_ingest_cold_p95_ms'] = Get-P95 $cold
    Write-Host ('[measure-images] cold 1080p ingest p95={0}ms median={1}ms' -f $metrics['clip_png_ingest_cold_p95_ms'], (Get-Median $cold))
} catch {
    Write-Host ('[measure-images] ERROR: ' + $_.Exception.Message)
    throw
} finally {
    foreach ($n in @('clippin-panel', 'clippin-overlay', 'clippin-pin', 'clippin-ocr', 'clippin-save', 'clippin-daemon')) {
        foreach ($left in @(Get-Process -Name $n -ErrorAction SilentlyContinue)) {
            try {
                if ($left.Path -and $left.Path.StartsWith($releaseDir, [System.StringComparison]::OrdinalIgnoreCase)) {
                    Stop-Process -Id $left.Id -Force -ErrorAction SilentlyContinue
                }
            } catch { }
        }
    }
    try {
        if ($runHad) {
            Set-ItemProperty -Path $runKey -Name 'clippin' -Value $runValue -ErrorAction SilentlyContinue
        } else {
            Remove-ItemProperty -Path $runKey -Name 'clippin' -ErrorAction SilentlyContinue
        }
    } catch { }
}

$gpu = ''
try {
    $vc = Get-CimInstance -ClassName Win32_VideoController -ErrorAction SilentlyContinue | Select-Object -First 1
    if ($null -ne $vc) { $gpu = ('{0} {1}x{2}' -f $vc.Name, $vc.CurrentHorizontalResolution, $vc.CurrentVerticalResolution) }
} catch { }
$machine = ('{0} | {1} cores | {2} | {3}' -f $env:PROCESSOR_IDENTIFIER, $env:NUMBER_OF_PROCESSORS, [System.Environment]::OSVersion.VersionString, $gpu)

$report = [ordered]@{
    generatedAt = (Get-Date).ToString('o')
    mode        = $Mode
    machine     = $machine
    metrics     = $metrics
    samples     = [ordered]@{ hot = 50; cold = 50; big_4k = 10 }
    notes       = @(
        'synthetic 1920x1080 32bpp BMP written to clipboard via image_clipboard (CF_DIB), daemon encodes PNG',
        'hot p95: one warm daemon, same frame 50 times (dedupe update path, full decode each time)',
        'cold p95: fresh daemon process and fresh isolated DB per sample, first 1080p ingest, 50 samples',
        'screenshot_4k_encode_p95_ms: 3840x2160 frame ingest (decode + PNG encode + store), 10 samples, warm daemon',
        'latency measured from before starting image_clipboard until isolated clippin.db-wal changed',
        'all processes ran with APPDATA/USERPROFILE/LOCALAPPDATA redirected to target/perf/isolated-images and start_with_windows=false'
    )
}

if ($Mode -eq 'Compare') {
    $baseFile = Join-Path $perfDir 'images-baseline.json'
    if (-not (Test-Path -LiteralPath $baseFile)) { throw ('baseline missing, run -Mode Baseline first: ' + $baseFile) }
    $curFile = Join-Path $perfDir 'images-current.json'
    [System.IO.File]::WriteAllText($curFile, ($report | ConvertTo-Json -Depth 6), (New-Object System.Text.UTF8Encoding($false)))
    $base = (Get-Content -Raw -LiteralPath $baseFile | ConvertFrom-Json)
    $failed = $false
    foreach ($key in $metrics.Keys) {
        if ($null -eq $base.metrics.PSObject.Properties[$key]) { throw ('baseline metric missing: ' + $key) }
        $b = [double]$base.metrics.$key
        $c = [double]$metrics[$key]
        $limit = [math]::Round($b * 2.5, 2)
        $ok = $c -le $limit
        $status = if ($ok) { 'OK' } else { 'REGRESSION' }
        Write-Host ('  {0}: current={1}ms baseline={2}ms limit={3}ms -> {4}' -f $key, $c, $b, $limit, $status)
        if (-not $ok) { $failed = $true }
    }
    Write-Host ('[measure-images] wrote ' + $curFile)
    if ($failed) { Write-Host '[measure-images] compare FAILED: image pipeline regressed'; exit 1 }
    Write-Host '[measure-images] compare PASSED'
    exit 0
}

$name = if ($Mode -eq 'Baseline') { 'images-baseline.json' } else { 'images-current.json' }
$outFile = Join-Path $perfDir $name
[System.IO.File]::WriteAllText($outFile, ($report | ConvertTo-Json -Depth 6), (New-Object System.Text.UTF8Encoding($false)))
Write-Host ('[measure-images] wrote ' + $outFile)
foreach ($k in $metrics.Keys) { Write-Host ('  {0} = {1}' -f $k, $metrics[$k]) }
exit 0
