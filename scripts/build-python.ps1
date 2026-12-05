# 自带的 Python（python-build-standalone，固定版本）+ encode 的依赖（pyproject 的 dependencies + zh-ocr），
# encode 源码复制到 <Out>\encode（不 pip 安装：encode 按 src 的相对位置找 presets / templates）。
param(
    [Parameter(Mandatory)] [string] $Encode,
    [Parameter(Mandatory)] [string] $Out,
    [string] $Cache = "$PSScriptRoot\..\.cache"
)
$ErrorActionPreference = "Stop"
$ProgressPreference = "SilentlyContinue"
$PBS_TAG = "20241016"
$PY = "3.12"

New-Item -ItemType Directory -Force $Cache | Out-Null
$rel = Invoke-RestMethod "https://api.github.com/repos/astral-sh/python-build-standalone/releases/tags/$PBS_TAG" `
    -Headers @{ Authorization = "Bearer $env:GITHUB_TOKEN" }
$asset = $rel.assets | Where-Object { $_.name -match "^cpython-$([regex]::Escape($PY))\.\d+\+$PBS_TAG-x86_64-pc-windows-msvc(-shared)?-install_only\.tar\.gz$" } | Select-Object -First 1
if (-not $asset) { throw "python-build-standalone $PBS_TAG 里没找到 Windows $PY install_only 包" }
$tgz = Join-Path $Cache $asset.name
if (-not (Test-Path $tgz)) { Invoke-WebRequest $asset.browser_download_url -OutFile $tgz -UseBasicParsing }
Write-Host "Python：$($asset.name) SHA256 $((Get-FileHash $tgz -Algorithm SHA256).Hash.ToLower())"

Remove-Item -Recurse -Force "$Out\python" -ErrorAction SilentlyContinue
New-Item -ItemType Directory -Force $Out | Out-Null
tar -xzf $tgz -C $Out          # 解出 python\
$python = "$Out\python\python.exe"
& $python --version

# 依赖：pyproject 的 dependencies + 中文 OCR（优先用 uv pip install，无 uv 时回退 pip）
$deps = & $python -X utf8 -c "import tomllib,sys; d=tomllib.load(open(sys.argv[1],'rb'))['project']; print('\n'.join(d['dependencies'] + d['optional-dependencies']['zh-ocr']))" "$Encode\pyproject.toml"
$depList = @($deps -split "`n" | Where-Object { $_ })
$uv = "$Out\tools\bin\uv.exe"
if (Test-Path $uv) {
    & $uv pip install --python $python --no-cache @depList
} else {
    & $python -X utf8 -m pip install --no-cache-dir --disable-pip-version-check --no-warn-script-location @depList
}
if ($LASTEXITCODE) { throw "装 Python 依赖失败" }
# RapidOCR 第一次用会去下载模型：现在就初始化一次，模型落进安装包
& $python -X utf8 -c "from rapidocr_onnxruntime import RapidOCR; RapidOCR(); print('RapidOCR 就绪')"
if ($LASTEXITCODE) { throw "RapidOCR 初始化失败" }

# encode 源码 + 预设 + 模板 + 配置样例 + 网页（build.yml 先 npm run build 过）
$e = New-Item -ItemType Directory -Force "$Out\encode"
foreach ($d in "src", "presets", "templates") { Copy-Item -Recurse -Force "$Encode\$d" $e }
Copy-Item "$Encode\config.example.toml" $e
Get-ChildItem -Recurse -Directory "$e\src" -Filter "__pycache__" | Remove-Item -Recurse -Force
if (-not (Test-Path "$e\src\reelcore_encode\web\dist\index.html")) { throw "encode 网页没构建（web\dist 不存在）" }
Copy-Item "$Encode\assets\fonts\lxgw.ttf" "$Out\fonts\" -ErrorAction Stop
Write-Host "encode 就绪：$((Get-Content "$Encode\.git\HEAD" -ErrorAction SilentlyContinue))"
