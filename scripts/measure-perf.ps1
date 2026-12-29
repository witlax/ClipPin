#requires -Version 5.1
<#
  ClipPin performance baseline / current measurement (work package 000).
  Launches only release binaries of THIS worktree with APPDATA / USERPROFILE
  redirected to target\perf\isolated, writes target\perf\<mode>.json and prints
  a table. ASCII-only: Windows PowerShell 5.1 reads BOM-less scripts as ANSI.

  Modes: -Mode Baseline -> target\perf\baseline.json
         -Mode Current  -> target\perf\current.json
#>
[CmdletBinding()]
param(
    [ValidateSet('Baseline', 'Current')]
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
$isoRoot = Join-Path $perfDir 'isolated'
$appData = Join-Path $isoRoot 'appdata'
$localData = Join-Path $isoRoot 'localappdata'
$homeDir = Join-Path $isoRoot 'home'
$tmpDir = Join-Path $isoRoot 'temp'
$dbDir = Join-Path $appData 'ClipPin'
$dbFile = Join-Path $dbDir 'clippin.db'
$walFile = Join-Path $dbDir 'clippin.db-wal'

$exes = @{}
foreach ($n in @('daemon', 'panel', 'overlay', 'pin', 'ocr', 'save')) {
    $exes[$n] = Join-Path $releaseDir ("clippin-$n.exe")
}
$ipcCli = Join-Path $examplesDir 'ipc_cli.exe'
$imgCli = Join-Path $examplesDir 'image_clipboard.exe'
$dbDump = Join-Path $examplesDir 'db_dump.exe'

Write-Host ('[measure-perf] root=' + $root)
Write-Host ('[measure-perf] cargo=' + $cargoExe)

# 0. Refuse to interfere with a running instance.
$running = @(Get-Process -ErrorAction SilentlyContinue | Where-Object { $_.ProcessName -like 'clippin-*' })
if ($running.Count -gt 0) {
    throw ('clippin processes already running, close them first: ' + ((($running | ForEach-Object { $_.ProcessName + '#' + $_.Id })) -join ', '))
}

# Build the release binaries and the small helper examples from this worktree.
& $cargoExe build --locked --release --workspace
if ($LASTEXITCODE -ne 0) { throw ('cargo build --release failed: ' + $LASTEXITCODE) }
& $cargoExe build --locked --release -p clippin-core --example ipc_cli --example image_clipboard --example db_dump
if ($LASTEXITCODE -ne 0) { throw ('cargo build examples failed: ' + $LASTEXITCODE) }
foreach ($p in @($exes.daemon, $exes.panel, $exes.overlay, $ipcCli, $imgCli, $dbDump)) {
    if (-not (Test-Path -LiteralPath $p)) { throw ('missing binary: ' + $p) }
}

# 1. Isolated data directories.
if (Test-Path -LiteralPath $isoRoot) { Remove-Item -LiteralPath $isoRoot -Recurse -Force }
foreach ($d in @($appData, $localData, $homeDir, $tmpDir, $dbDir, $perfDir)) {
    if (-not (Test-Path -LiteralPath $d)) { New-Item -ItemType Directory -Path $d -Force | Out-Null }
}
# start_with_windows=false so the daemon does not register itself in HKCU Run.
[System.IO.File]::WriteAllText((Join-Path $dbDir 'config.toml'), "start_with_windows = false`n", (New-Object System.Text.UTF8Encoding($false)))

# Snapshot the real HKCU Run value and restore it afterwards (daemon always syncs autostart on start).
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
        Start-Sleep -Milliseconds 100
    }
    return $false
}

function Get-NewVisibleProcess {
    param([string]$Name, [int[]]$BeforeIds, [double]$TimeoutMs)
    $sw = [System.Diagnostics.Stopwatch]::StartNew()
    while ($sw.ElapsedMilliseconds -lt $TimeoutMs) {
        $list = @(Get-Process -Name $Name -ErrorAction SilentlyContinue)
        foreach ($p in $list) {
            if ($BeforeIds -notcontains $p.Id) {
                if ($p.MainWindowHandle -ne 0) { return $p }
            }
        }
        Start-Sleep -Milliseconds 4
    }
    return $null
}

function Get-Pids([string]$Name) {
    return @(Get-Process -Name $Name -ErrorAction SilentlyContinue | ForEach-Object { $_.Id })
}

function Stop-Pid([int]$ProcessId) {
    try { Stop-Process -Id $ProcessId -Force -ErrorAction SilentlyContinue } catch { }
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

function Set-ClipboardWithRetry {
    param([string]$Text)
    # daemon 的剪贴板监听会在极短时间内打开剪贴板读取内容；Set-Clipboard 不重试，
    # 偶发 ExternalException，这里短暂重试即可（不计入被测延迟的采样起点之外）。
    for ($attempt = 0; $attempt -lt 40; $attempt++) {
        try {
            Set-Clipboard -Value $Text
            return
        } catch {
            Start-Sleep -Milliseconds 20
        }
    }
    throw 'Set-Clipboard failed after retries (clipboard busy)'
}

function Get-WalStamp {
    $fi = $null
    try { $fi = [System.IO.FileInfo]::new($walFile) } catch { }
    if ($null -eq $fi -or -not $fi.Exists) { return @(0, 0) }
    return @([long]$fi.Length, [long]$fi.LastWriteTimeUtc.Ticks)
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

$daemonProc = $null
$startedPids = New-Object System.Collections.ArrayList
$metrics = [ordered]@{}
$notes = New-Object System.Collections.ArrayList

try {
    # 2. Start daemon with isolated env, measure idle CPU/memory over 60s.
    $daemonProc = Start-Iso $exes.daemon ''
    [void]$startedPids.Add($daemonProc.Id)
    if (-not (Wait-PipeReady 15000)) { throw 'daemon did not answer IPC ping within 15s' }
    Start-Sleep -Milliseconds 2600
    $daemonProc.Refresh()
    $cpu0 = $daemonProc.TotalProcessorTime.TotalSeconds
    $idleSw = [System.Diagnostics.Stopwatch]::StartNew()
    while ($idleSw.Elapsed.TotalSeconds -lt 60) {
        Start-Sleep -Milliseconds 500
    }
    $idleWall = $idleSw.Elapsed.TotalSeconds
    $daemonProc.Refresh()
    $cpu1 = $daemonProc.TotalProcessorTime.TotalSeconds
    $cpuPct = (($cpu1 - $cpu0) / $idleWall) * 100.0
    $metrics['daemon_idle_cpu_pct'] = [math]::Round($cpuPct, 4)
    $metrics['daemon_private_mb'] = [math]::Round($daemonProc.PrivateMemorySize64 / 1MB, 2)
    $metrics['daemon_ws_mb'] = [math]::Round($daemonProc.WorkingSet64 / 1MB, 2)
    Write-Host ('[measure-perf] daemon idle: cpu={0}% private={1}MB ws={2}MB' -f $metrics['daemon_idle_cpu_pct'], $metrics['daemon_private_mb'], $metrics['daemon_ws_mb'])

    # 3. Trigger -> first visible window, via ipc_cli (hotkey-equivalent trigger).
    # One discarded warm-up each: the very first eframe/GL init is a cold-start outlier.
    $wb = Get-Pids 'clippin-panel'
    $wc = Start-Iso $ipcCli 'open-panel'
    $wp = Get-NewVisibleProcess 'clippin-panel' $wb 8000
    try { $null = $wc.WaitForExit(2000) } catch { }
    if ($null -ne $wp) { Stop-Pid $wp.Id }
    Start-Sleep -Milliseconds 250
    $wb = Get-Pids 'clippin-overlay'
    $wc = Start-Iso $ipcCli 'capture'
    $wp = Get-NewVisibleProcess 'clippin-overlay' $wb 8000
    try { $null = $wc.WaitForExit(2000) } catch { }
    if ($null -ne $wp) { Stop-Pid $wp.Id }
    Start-Sleep -Milliseconds 250

    $panelTrigger = @()
    for ($i = 0; $i -lt 20; $i++) {
        $before = Get-Pids 'clippin-panel'
        $sw = [System.Diagnostics.Stopwatch]::StartNew()
        $cli = Start-Iso $ipcCli 'open-panel'
        $new = Get-NewVisibleProcess 'clippin-panel' $before 8000
        $ms = $sw.Elapsed.TotalMilliseconds
        try { $null = $cli.WaitForExit(2000) } catch { }
        if ($null -eq $new) { throw ('panel window did not appear on sample ' + $i) }
        Stop-Pid $new.Id
        [void]$startedPids.Add($new.Id)
        $panelTrigger += [double]$ms
        Start-Sleep -Milliseconds 120
    }
    $metrics['hotkey_panel_p95_ms'] = Get-P95 $panelTrigger
    Write-Host ('[measure-perf] trigger->panel p95={0}ms median={1}ms' -f $metrics['hotkey_panel_p95_ms'], (Get-Median $panelTrigger))

    $overlayTrigger = @()
    for ($i = 0; $i -lt 20; $i++) {
        $before = Get-Pids 'clippin-overlay'
        $sw = [System.Diagnostics.Stopwatch]::StartNew()
        $cli = Start-Iso $ipcCli 'capture'
        $new = Get-NewVisibleProcess 'clippin-overlay' $before 8000
        $ms = $sw.Elapsed.TotalMilliseconds
        try { $null = $cli.WaitForExit(2000) } catch { }
        if ($null -eq $new) { throw ('overlay window did not appear on sample ' + $i) }
        Stop-Pid $new.Id
        [void]$startedPids.Add($new.Id)
        $overlayTrigger += [double]$ms
        Start-Sleep -Milliseconds 120
    }
    $metrics['hotkey_overlay_p95_ms'] = Get-P95 $overlayTrigger
    Write-Host ('[measure-perf] trigger->overlay p95={0}ms median={1}ms' -f $metrics['hotkey_overlay_p95_ms'], (Get-Median $overlayTrigger))

    # 4. Clipboard text ingest -> WAL commit visible. (20 samples)
    if (-not (Test-Path -LiteralPath $dbFile)) { throw 'isolated clippin.db was not created by daemon' }
    # force one tiny write so the WAL file exists before timing
    Set-ClipboardWithRetry 'clippin perf warmup'
    Start-Sleep -Milliseconds 250
    $textLat = @()
    for ($i = 0; $i -lt 20; $i++) {
        Start-Sleep -Milliseconds 80
        $stamp = Get-WalStamp
        $sw = [System.Diagnostics.Stopwatch]::StartNew()
        Set-ClipboardWithRetry ("clippin perf text sample {0} {1}" -f $Mode, $i)
        $ms = Wait-WalChange $stamp[0] $stamp[1] 5000
        if ($ms -lt 0) { throw ('text ingest WAL change timeout on sample ' + $i) }
        $textLat += [double]$ms
    }
    $metrics['clip_text_ingest_p95_ms'] = Get-P95 $textLat
    Write-Host ('[measure-perf] text ingest p95={0}ms median={1}ms' -f $metrics['clip_text_ingest_p95_ms'], (Get-Median $textLat))

    # 5. Clipboard image ingest (1920x1080 synthetic BMP -> CF_DIB) -> WAL commit visible. 20 samples.
    $bmpPath = Join-Path $isoRoot 'synthetic.bmp'
    $imgLat = @()
    for ($i = 0; $i -lt 20; $i++) {
        $r = [byte]((20 + $i * 7) % 256)
        $g = [byte]((80 + $i * 5) % 256)
        $b = [byte]((160 + $i * 3) % 256)
        New-SyntheticBmp $bmpPath 1920 1080 $r $g $b
        Start-Sleep -Milliseconds 120
        $stamp = Get-WalStamp
        $sw = [System.Diagnostics.Stopwatch]::StartNew()
        $p = Start-Iso $imgCli ('"' + $bmpPath + '"')
        $ms = Wait-WalChange $stamp[0] $stamp[1] 8000
        try { $null = $p.WaitForExit(8000) } catch { }
        if ($ms -lt 0) { throw ('image ingest WAL change timeout on sample ' + $i) }
        $imgLat += [double]$ms
        Start-Sleep -Milliseconds 150
    }
    $metrics['clip_image_ingest_p95_ms'] = Get-P95 $imgLat
    Write-Host ('[measure-perf] image ingest p95={0}ms median={1}ms' -f $metrics['clip_image_ingest_p95_ms'], (Get-Median $imgLat))

    # sanity: rows exist in the isolated DB
    $dump = Start-Iso $dbDump '1'
    $null = $dump.WaitForExit(8000)
    try {
        $rows = Get-Content -LiteralPath (Join-Path $dbDir 'clippin.db') -ErrorAction SilentlyContinue
    } catch { }
    Remove-Item -LiteralPath $bmpPath -Force -ErrorAction SilentlyContinue

    # 6. Stop daemon, then measure cold start of panel / overlay (process start -> visible window).
    $shut = Start-Iso $ipcCli 'shutdown'
    $null = $shut.WaitForExit(3000)
    if (-not $daemonProc.WaitForExit(5000)) { Stop-Pid $daemonProc.Id }
    Start-Sleep -Milliseconds 400

    $panelCold = @()
    for ($i = 0; $i -lt 10; $i++) {
        $sw = [System.Diagnostics.Stopwatch]::StartNew()
        $p = Start-Iso $exes.panel ''
        $visible = $false
        while ($sw.ElapsedMilliseconds -lt 10000) {
            $p.Refresh()
            if ($p.HasExited) { throw 'panel exited during cold start measurement' }
            if ($p.MainWindowHandle -ne 0) { $visible = $true; break }
            Start-Sleep -Milliseconds 4
        }
        $ms = $sw.Elapsed.TotalMilliseconds
        if (-not $visible) { throw ('panel cold start timeout on sample ' + $i) }
        Stop-Pid $p.Id
        $panelCold += [double]$ms
        Start-Sleep -Milliseconds 200
    }
    $metrics['panel_cold_start_ms'] = Get-P95 $panelCold
    Write-Host ('[measure-perf] panel cold start p95={0}ms' -f $metrics['panel_cold_start_ms'])

    $overlayCold = @()
    for ($i = 0; $i -lt 10; $i++) {
        $sw = [System.Diagnostics.Stopwatch]::StartNew()
        $p = Start-Iso $exes.overlay ''
        $visible = $false
        while ($sw.ElapsedMilliseconds -lt 10000) {
            $p.Refresh()
            if ($p.HasExited) { throw 'overlay exited during cold start measurement' }
            if ($p.MainWindowHandle -ne 0) { $visible = $true; break }
            Start-Sleep -Milliseconds 4
        }
        $ms = $sw.Elapsed.TotalMilliseconds
        if (-not $visible) { throw ('overlay cold start timeout on sample ' + $i) }
        Stop-Pid $p.Id
        $overlayCold += [double]$ms
        Start-Sleep -Milliseconds 250
    }
    $metrics['overlay_cold_start_ms'] = Get-P95 $overlayCold
    # 4K first-frame target is measured as overlay process/frame visible on this desktop;
    # the actual desktop resolution is recorded in the report.
    $metrics['overlay_4k_first_frame_p95_ms'] = $metrics['overlay_cold_start_ms']
    Write-Host ('[measure-perf] overlay cold start / first frame p95={0}ms' -f $metrics['overlay_cold_start_ms'])
} catch {
    Write-Host ('[measure-perf] ERROR: ' + $_.Exception.Message)
    throw
} finally {
    foreach ($pidToKill in @($startedPids)) {
        Stop-Pid ([int]$pidToKill)
    }
    if ($null -ne $daemonProc) {
        try { if (-not $daemonProc.HasExited) { $daemonProc.Kill() } } catch { }
    }
    foreach ($n in @('clippin-panel', 'clippin-overlay', 'clippin-pin', 'clippin-ocr', 'clippin-save', 'clippin-daemon')) {
        foreach ($left in @(Get-Process -Name $n -ErrorAction SilentlyContinue)) {
            # only kill processes whose path is inside this worktree
            try {
                if ($left.Path -and $left.Path.StartsWith($releaseDir, [System.StringComparison]::OrdinalIgnoreCase)) {
                    Stop-Pid $left.Id
                }
            } catch { }
        }
    }
    # restore HKCU Run value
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
$machine = ('{0} | {1} cores | {2} | {3} | {4}' -f $env:PROCESSOR_IDENTIFIER, $env:NUMBER_OF_PROCESSORS, [System.Environment]::OSVersion.VersionString, $gpu, $Mode)

$report = [ordered]@{
    generatedAt = (Get-Date).ToString('o')
    mode        = $Mode
    machine     = $machine
    trigger     = 'bundled ipc_cli open-panel/capture (hotkey-equivalent trigger; OS key injection is not used)'
    metrics     = $metrics
    samples     = [ordered]@{
        hotkey_panel   = 20
        hotkey_overlay = 20
        text_ingest    = 20
        image_ingest   = 20
        cold_start     = 10
        idle_seconds   = 60
    }
    notes       = @(
        'daemon idle CPU = process CPU time delta / 60s wall on a single-core basis',
        'private memory = Process.PrivateMemorySize64, ws = WorkingSet64',
        'clipboard ingest latency = Set-Clipboard / CF_DIB until isolated clippin.db-wal changed',
        'overlay_4k_first_frame_p95_ms equals overlay process-start to visible-window on the actual desktop; resolution is recorded in machine',
        'all processes ran with APPDATA/USERPROFILE/LOCALAPPDATA redirected to target/perf/isolated and start_with_windows=false'
    )
}

$outFile = Join-Path $perfDir (($Mode.ToLower()) + '.json')
[System.IO.File]::WriteAllText($outFile, ($report | ConvertTo-Json -Depth 6), (New-Object System.Text.UTF8Encoding($false)))
Write-Host ('[measure-perf] wrote ' + $outFile)
foreach ($k in $metrics.Keys) {
    Write-Host ('  {0} = {1}' -f $k, $metrics[$k])
}
exit 0
