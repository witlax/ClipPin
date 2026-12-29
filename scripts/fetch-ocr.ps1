#Requires -Version 5.1
<#
.SYNOPSIS
    下载并精简提取 PaddleOCR PP-OCRv4 离线高精度 OCR 引擎（RapidOCR-json，Apache-2.0）到 vendor\ocr。
#>
$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent $PSScriptRoot
$dst = Join-Path $root 'vendor\ocr'
$modelsDst = Join-Path $dst 'models'

if ((Test-Path (Join-Path $dst 'RapidOCR-json.exe')) -and (Test-Path (Join-Path $modelsDst 'rec_ch_PP-OCRv4_infer.onnx'))) {
    Write-Host "已存在高精度 OCR 引擎：$dst" -ForegroundColor Green
    exit 0
}

$tmp = Join-Path $env:TEMP 'clippin-rapidocr'
New-Item -ItemType Directory -Force -Path $tmp | Out-Null
$arc = Join-Path $tmp 'RapidOCR-json_v0.2.0.7z'
if (-not (Test-Path $arc)) {
    Write-Host '正在下载 RapidOCR-json v0.2.0 (PP-OCRv4)...' -ForegroundColor Cyan
    Invoke-WebRequest -Uri 'https://github.com/hiroi-sora/RapidOCR-json/releases/download/v0.2.0/RapidOCR-json_v0.2.0.7z' -OutFile $arc -UseBasicParsing
}

$sz = @(Get-Command 7z -ErrorAction SilentlyContinue | Select-Object -ExpandProperty Source; 'C:\Program Files\7-Zip\7z.exe') | Where-Object { $_ -and (Test-Path $_) } | Select-Object -First 1
if (-not $sz) {
    throw '未找到 7z.exe，请先安装 7-Zip（winget install 7zip.7zip）后再运行本脚本。'
}

$ext = Join-Path $tmp 'extracted'
if (-not (Test-Path $ext)) {
    & $sz x $arc "-o$ext" -y | Out-Null
}

$src = Join-Path $ext 'RapidOCR-json_v0.2.0'
New-Item -ItemType Directory -Force -Path $modelsDst | Out-Null
Copy-Item (Join-Path $src 'RapidOCR-json.exe') $dst -Force
foreach ($m in @(
    'ch_PP-OCRv4_det_infer.onnx',
    'rec_ch_PP-OCRv4_infer.onnx',
    'ch_ppocr_mobile_v2.0_cls_infer.onnx',
    'dict_chinese.txt'
)) {
    Copy-Item (Join-Path $src "models\$m") $modelsDst -Force
}

Write-Host "PP-OCRv4 精简离线引擎已就绪：$dst" -ForegroundColor Green
