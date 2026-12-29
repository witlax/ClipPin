#Requires -Version 5.1
<#
.SYNOPSIS
    构建并打包 ClipPin Windows x64 发行产物（标准版 ZIP、便携版 ZIP、可选 Inno Setup 安装包与 SHA256 校验清单）。
#>
[CmdletBinding()]
param(
    [switch]$SkipTests,
    [switch]$Offline
)

$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent $PSScriptRoot
Set-Location $root

# 自动补齐本机 Rust 工具链 PATH
foreach ($dir in @(
    'C:\Program Files\Rust stable MSVC 1.100\bin',
    (Join-Path $env:USERPROFILE '.cargo\bin')
)) {
    if ((Test-Path (Join-Path $dir 'cargo.exe')) -and ($env:PATH -notlike "*$dir*")) {
        $env:PATH = "$dir;$env:PATH"
    }
}

if ($Offline) {
    $env:CARGO_NET_OFFLINE = 'true'
}

# 读取工作区版本号
$cargoToml = Get-Content (Join-Path $root 'Cargo.toml') -Raw -Encoding UTF8
if ($cargoToml -match '(?m)^version\s*=\s*"([^"]+)"') {
    $version = $Matches[1]
} else {
    throw '无法从 Cargo.toml 解析版本号'
}

Write-Host "=== ClipPin v$version 发行构建 ===" -ForegroundColor Cyan

if (-not $SkipTests) {
    Write-Host '1/4 运行全工作区 release 测试...'
    & cargo test --locked --workspace --release
    if ($LASTEXITCODE -ne 0) { throw "测试失败，退出码 $LASTEXITCODE" }
}

Write-Host '2/4 编译 release 二进制...'
& cargo build --locked --release --workspace
if ($LASTEXITCODE -ne 0) { throw "构建失败，退出码 $LASTEXITCODE" }

$mainExe = 'ClipPin.exe'
$helperBins = @(
    'clippin-panel.exe',
    'clippin-overlay.exe',
    'clippin-pin.exe',
    'clippin-ocr.exe',
    'clippin-save.exe'
)
$releaseDir = Join-Path $root 'target\release'
foreach ($exe in @($mainExe) + $helperBins) {
    $p = Join-Path $releaseDir $exe
    if (-not (Test-Path $p)) {
        throw "缺少产物: $p"
    }
}

Write-Host '3/4 组装标准版与便携版 ZIP...'
$distDir = Join-Path $root 'dist'
$stageStd = Join-Path $distDir "stage-std-$version"
$stagePort = Join-Path $distDir "stage-portable-$version"
New-Item -ItemType Directory -Force -Path $distDir | Out-Null
Remove-Item -Recurse -Force -ErrorAction SilentlyContinue $stageStd, $stagePort
New-Item -ItemType Directory -Force -Path $stageStd, $stagePort, (Join-Path $stageStd 'bin'), (Join-Path $stagePort 'bin') | Out-Null

# 根目录只放主程序 ClipPin.exe，辅助子进程统一收进 bin\，便携版打开一眼认出主入口
Copy-Item (Join-Path $releaseDir $mainExe) $stageStd
Copy-Item (Join-Path $releaseDir $mainExe) $stagePort
foreach ($exe in $helperBins) {
    Copy-Item (Join-Path $releaseDir $exe) (Join-Path $stageStd 'bin')
    Copy-Item (Join-Path $releaseDir $exe) (Join-Path $stagePort 'bin')
}
foreach ($doc in @('README.md', 'THIRD-PARTY-NOTICES.md')) {
    $dp = Join-Path $root $doc
    if (Test-Path $dp) {
        Copy-Item $dp $stageStd
        Copy-Item $dp $stagePort
    }
}
$vendorOcr = Join-Path $root 'vendor\ocr'
if (Test-Path (Join-Path $vendorOcr 'RapidOCR-json.exe')) {
    Write-Host '  已附带 PP-OCRv4 高精度离线 OCR 引擎 (ocr\)' -ForegroundColor Cyan
    Copy-Item -Recurse -Force $vendorOcr (Join-Path $stageStd 'ocr')
    Copy-Item -Recurse -Force $vendorOcr (Join-Path $stagePort 'ocr')
    Copy-Item -Recurse -Force $vendorOcr (Join-Path $releaseDir 'ocr')
}
Set-Content -Path (Join-Path $stagePort 'portable.txt') -Value 'ClipPin 便携模式标记文件：删除此文件则恢复使用 %APPDATA%\ClipPin。' -Encoding UTF8

$stdZip = Join-Path $distDir "ClipPin-$version-win64.zip"
$portZip = Join-Path $distDir "ClipPin-$version-win64-portable.zip"
Remove-Item -Force -ErrorAction SilentlyContinue $stdZip, $portZip
Compress-Archive -Path (Join-Path $stageStd '*') -DestinationPath $stdZip -CompressionLevel Optimal -Force
Compress-Archive -Path (Join-Path $stagePort '*') -DestinationPath $portZip -CompressionLevel Optimal -Force
Remove-Item -Recurse -Force $stageStd, $stagePort

# 若本机装了 Inno Setup 6，同步打安装程序
$iscc = @(
    'C:\Program Files (x86)\Inno Setup 6\ISCC.exe',
    'C:\Program Files\Inno Setup 6\ISCC.exe'
) | Where-Object { Test-Path $_ } | Select-Object -First 1

if ($iscc) {
    Write-Host "4/4 使用 Inno Setup 编译安装包 ($iscc)..."
    & $iscc "/DAppVersion=$version" (Join-Path $root 'packaging\clippin.iss')
    if ($LASTEXITCODE -ne 0) { throw "ISCC 打包失败，退出码 $LASTEXITCODE" }
} else {
    Write-Host '4/4 未检测到 Inno Setup (ISCC.exe)，已跳过 setup.exe，可稍后单独运行 packaging\clippin.iss。' -ForegroundColor Yellow
}

# 生成 SHA256SUMS.txt
$artifacts = Get-ChildItem -Path $distDir -File | Where-Object {
    $_.Name -like "ClipPin-$version-*"
} | Sort-Object Name

$sums = foreach ($f in $artifacts) {
    $h = (Get-FileHash -Algorithm SHA256 -Path $f.FullName).Hash.ToLowerInvariant()
    "$h  $($f.Name)"
}
$sumPath = Join-Path $distDir 'SHA256SUMS.txt'
Set-Content -Path $sumPath -Value $sums -Encoding ASCII

Write-Host "`n发行产物已生成在 $distDir :" -ForegroundColor Green
$artifacts | Select-Object Name, @{Name='SizeMB';Expression={[math]::Round($_.Length / 1MB, 2)}} | Format-Table -AutoSize
Get-Content $sumPath
