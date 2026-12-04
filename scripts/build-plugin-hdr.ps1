# 插件 hdr-metric：torch（CPU）+ ColorVideoVDP，装进 site-packages\ 再打成 zip（外壳解到 plugins\hdr-metric\）。
# 和核心重复的包（numpy、pillow…）删掉，用核心那份，免得两份版本打架。
param(
    [Parameter(Mandatory)] [string] $Python,     # 打好的 runtime\python\python.exe
    [Parameter(Mandatory)] [string] $Out         # 输出 zip
)
$ErrorActionPreference = "Stop"
$stage = Join-Path ([IO.Path]::GetTempPath()) "hdr-metric"
Remove-Item -Recurse -Force $stage -ErrorAction SilentlyContinue
$sp = New-Item -ItemType Directory -Force "$stage\site-packages"
& $Python -X utf8 -m pip install --no-cache-dir --disable-pip-version-check --target $sp torch --index-url https://download.pytorch.org/whl/cpu
& $Python -X utf8 -m pip install --no-cache-dir --disable-pip-version-check --target $sp "cvvdp==0.5.7" --extra-index-url https://download.pytorch.org/whl/cpu
if ($LASTEXITCODE) { throw "pip 失败" }
$core = & $Python -X utf8 -c "import importlib.metadata as m; print('\n'.join(sorted({(d.metadata['Name'] or '').lower().replace('-', '_') for d in m.distributions()})))"
foreach ($name in ($core -split "`n" | Where-Object { $_ })) {
    Get-ChildItem $sp -Directory | Where-Object { $_.Name.ToLower() -eq $name -or $_.Name.ToLower() -like "$name-*.dist-info" } | Remove-Item -Recurse -Force
}
Remove-Item -Recurse -Force "$sp\bin" -ErrorAction SilentlyContinue
# 能 import、能用 HDR 模型
$env:PYTHONPATH = "$sp"
& $Python -X utf8 -c "import torch, pycvvdp; pycvvdp.cvvdp(display_name='standard_hdr_pq', device=torch.device('cpu')); print('torch', torch.__version__, 'cvvdp ok')"
if ($LASTEXITCODE) { throw "插件装好后 import 失败" }
Compress-Archive -Path "$stage\*" -DestinationPath $Out -Force
$h = (Get-FileHash $Out -Algorithm SHA256).Hash.ToLower()
Write-Host "hdr-metric：$Out $((Get-Item $Out).Length) 字节 SHA256 $h"
