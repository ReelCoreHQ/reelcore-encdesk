# 下载核心工具（固定版本）到 <Out>\tools\bin、<Out>\tools\tesseract、<Out>\fonts。
# 每个下载都核对 scripts\checksums.json 里的 SHA256；没登记的打印出来并失败（-Record 时写进文件，用于升级版本）。
param(
    [Parameter(Mandatory)] [string] $Out,
    [string] $Cache = "$PSScriptRoot\..\.cache",
    [switch] $Record
)
$ErrorActionPreference = "Stop"
$ProgressPreference = "SilentlyContinue"

$sums = @{}
$sumFile = "$PSScriptRoot\checksums.json"
if (Test-Path $sumFile) { (Get-Content $sumFile -Raw | ConvertFrom-Json).PSObject.Properties | ForEach-Object { $sums[$_.Name] = $_.Value } }
$missing = @()

function Get-File([string] $Url) {
    New-Item -ItemType Directory -Force $Cache | Out-Null
    $name = [IO.Path]::GetFileName(([Uri]$Url).AbsolutePath)
    $f = Join-Path $Cache $name
    if (-not (Test-Path $f)) {
        Write-Host "下载 $Url"
        Invoke-WebRequest -Uri $Url -OutFile "$f.part" -UseBasicParsing
        Move-Item "$f.part" $f
    }
    $h = (Get-FileHash $f -Algorithm SHA256).Hash.ToLower()
    if ($sums.ContainsKey($name)) {
        if ($sums[$name] -ne $h) { throw "$name 校验不对：$h，应为 $($sums[$name])" }
    } else {
        Write-Host "未登记的校验值：$name $h"
        $script:sums[$name] = $h
        $script:missing += $name
    }
    return $f
}

$bin = New-Item -ItemType Directory -Force "$Out\tools\bin"
$tmp = New-Item -ItemType Directory -Force "$Cache\x"

# 7-Zip：先拿 7zr（只认 .7z）解开完整版安装包，得到能解 UDF（原盘 ISO）/ RAR5（字幕组的包）的 7z.exe + 7z.dll。
# Windows 不带 bsdtar：libarchive 没有官方 Windows 版，RAR5 由 7z 解（encode 的 assrt.fetch 先用 7z）
$7zr = Get-File "https://www.7-zip.org/a/7zr.exe"
$7zi = Get-File "https://www.7-zip.org/a/7z2409-x64.exe"
& $7zr x -y "-o$tmp\7z" $7zi | Out-Null
Copy-Item "$tmp\7z\7z.exe", "$tmp\7z\7z.dll" $bin
$7z = "$bin\7z.exe"

# ffmpeg（gyan.dev full build：带 libvmaf、libass）
$f = Get-File "https://github.com/GyanD/codexffmpeg/releases/download/7.1/ffmpeg-7.1-full_build.zip"
& $7z x -y "-o$tmp\ffmpeg" $f | Out-Null
Copy-Item "$tmp\ffmpeg\ffmpeg-7.1-full_build\bin\ffmpeg.exe", "$tmp\ffmpeg\ffmpeg-7.1-full_build\bin\ffprobe.exe" $bin

# mkvtoolnix（便携版）
$f = Get-File "https://mkvtoolnix.download/windows/releases/88.0/mkvtoolnix-64-bit-88.0.7z"
& $7z x -y "-o$tmp\mkv" $f | Out-Null
Copy-Item "$tmp\mkv\mkvtoolnix\mkvmerge.exe", "$tmp\mkv\mkvtoolnix\mkvextract.exe", "$tmp\mkv\mkvtoolnix\mkvinfo.exe", "$tmp\mkv\mkvtoolnix\mkvpropedit.exe" $bin

# MediaInfo 命令行版
$f = Get-File "https://mediaarea.net/download/binary/mediainfo/24.11/MediaInfo_CLI_24.11_Windows_x64.zip"
& $7z x -y "-o$tmp\mi" $f | Out-Null
Copy-Item "$tmp\mi\MediaInfo.exe" "$bin\mediainfo.exe"
Get-ChildItem "$tmp\mi\*.dll" -ErrorAction SilentlyContinue | Copy-Item -Destination $bin

# dovi_tool / hdr10plus_tool / uv（Python 包管理与插件极速安装）
foreach ($t in @(
    @{ n = "dovi_tool"; u = "https://github.com/quietvoid/dovi_tool/releases/download/2.1.2/dovi_tool-2.1.2-x86_64-pc-windows-msvc.zip" },
    @{ n = "hdr10plus_tool"; u = "https://github.com/quietvoid/hdr10plus_tool/releases/download/1.6.1/hdr10plus_tool-1.6.1-x86_64-pc-windows-msvc.zip" },
    @{ n = "uv"; u = "https://github.com/astral-sh/uv/releases/download/0.13.10/uv-x86_64-pc-windows-msvc.zip" })) {
    $f = Get-File $t.u
    & $7z x -y "-o$tmp\$($t.n)" $f | Out-Null
    Get-ChildItem -Recurse "$tmp\$($t.n)" -Filter "$($t.n).exe" | Select-Object -First 1 | Copy-Item -Destination $bin
}

# alass（无原盘英文字幕时按音频 VAD 自动对轴）
$f = Get-File "https://github.com/kaegi/alass/releases/download/v2.0.0/alass-windows64.zip"
& $7z x -y "-o$tmp\alass" $f | Out-Null
Get-ChildItem -Recurse "$tmp\alass" -Filter "alass-cli.exe" | Select-Object -First 1 | Copy-Item -Destination "$bin\alass.exe"

# Tesseract（UB Mannheim 的 NSIS 安装包，用 7z 解开；只留英文模型）
$f = Get-File "https://github.com/UB-Mannheim/tesseract/releases/download/v5.4.0.20240606/tesseract-ocr-w64-setup-5.4.0.20240606.exe"
& $7z x -y "-o$tmp\tess" $f | Out-Null
$tess = New-Item -ItemType Directory -Force "$Out\tools\tesseract"
Get-ChildItem "$tmp\tess" -File | Where-Object { $_.Extension -in ".exe", ".dll" -and $_.Name -notlike "*uninstall*" } | Copy-Item -Destination $tess
New-Item -ItemType Directory -Force "$tess\tessdata" | Out-Null
Copy-Item "$tmp\tess\tessdata\eng.traineddata", "$tmp\tess\tessdata\osd.traineddata" "$tess\tessdata"

# 字体：思源黑体（Noto Sans CJK SC）常规 + 粗体；霞鹜文楷在 encode 仓库里（build.yml 复制）
$f = Get-File "https://github.com/notofonts/noto-cjk/releases/download/Sans2.004/08_NotoSansCJKsc.zip"
& $7z x -y "-o$tmp\noto" $f | Out-Null
$fonts = New-Item -ItemType Directory -Force "$Out\fonts"
foreach ($w in "Regular", "Bold") {
    Get-ChildItem -Recurse "$tmp\noto" -Filter "NotoSansCJKsc-$w.otf" | Select-Object -First 1 | Copy-Item -Destination $fonts
}

if ($missing.Count) {
    if ($Record) {
        $sums.GetEnumerator() | Sort-Object Name | ForEach-Object -Begin { $o = [ordered]@{} } -Process { $o[$_.Name] = $_.Value } -End { $o | ConvertTo-Json | Set-Content $sumFile -Encoding utf8 }
        Write-Host "已写进 checksums.json：$($missing -join ', ')"
    } else {
        throw "这些下载没有登记校验值（核对来源后用 -Record 登记）：$($missing -join ', ')"
    }
}
Write-Host "核心工具就绪：$((Get-ChildItem $bin).Count) 个文件"
