"""Windows 上的冒烟测试（build.yml 用安装包里的 Python 跑）：工具都能起来、x265 管道能压、VMAF 走 ffmpeg libvmaf、
OCR 组件在、整个后台能用桌面版配置起来并响应 /login。

用法：python -X utf8 scripts/smoke.py <runtime 目录> <临时目录> <config.toml>
"""
import json
import os
import shutil
import socket
import subprocess
import sys
import time
import urllib.error
import urllib.request
from pathlib import Path
from types import SimpleNamespace

RT, TMP = Path(sys.argv[1]).resolve(), Path(sys.argv[2]).resolve()
TMP.mkdir(parents=True, exist_ok=True)
os.environ["PATH"] = os.pathsep.join([str(RT / "tools" / "bin"), str(RT / "tools" / "tesseract"), os.environ["PATH"]])
os.environ["TESSDATA_PREFIX"] = str(RT / "tools" / "tesseract" / "tessdata")
sys.path.insert(0, str(RT / "encode" / "src"))


def step(name):
    print(f"\n== {name}", flush=True)


step("工具")
for exe, args in [("ffmpeg", ["-version"]), ("ffprobe", ["-version"]), ("x264", ["--version"]), ("x265", ["--version"]),
                  ("mkvmerge", ["--version"]), ("mkvextract", ["--version"]), ("mediainfo", ["--version"]),
                  ("dovi_tool", ["--version"]), ("hdr10plus_tool", ["--version"]), ("ssimulacra2_rs", ["--version"]),
                  ("7z", []), ("tesseract", ["--version"])]:
    path = shutil.which(exe)
    assert path, f"找不到 {exe}"
    r = subprocess.run([path, *args], capture_output=True, text=True, timeout=60)
    first = ((r.stdout or "") + (r.stderr or "")).strip().splitlines()
    print(f"{exe:16} {first[0][:90] if first else '?'}")
filters = subprocess.run(["ffmpeg", "-hide_banner", "-filters"], capture_output=True, text=True).stdout
assert " libvmaf " in filters and " subtitles " in filters, "ffmpeg 缺 libvmaf / subtitles 滤镜"

step("Python 依赖")
import numpy, PIL, psutil, pytesseract, rapidocr_onnxruntime  # noqa: E401,F401
import reelcore_encode.cli  # noqa: F401
print("ok")

step("x265 管道（ffmpeg 解码 | x265）")
from reelcore_encode import tools
log = TMP / "smoke.log"
out = TMP / "t.hevc"
tools.pipeline(["ffmpeg", "-nostdin", "-v", "error", "-f", "lavfi", "-i", "testsrc2=s=1920x1080:r=24:d=2",
                "-pix_fmt", "yuv420p10le", "-f", "yuv4mpegpipe", "-strict", "-1", "-"],
               ["x265", "--y4m", "-", "--preset", "ultrafast", "--output-depth", "10", "-o", str(out)],
               log, total_frames=48)
assert out.stat().st_size > 1000
print(f"ok {out.stat().st_size} 字节")

step("VMAF + CAMBI（ffmpeg libvmaf，Windows 没有命名管道）")
from reelcore_encode.video import params, quality
ref, dist = TMP / "ref.mkv", TMP / "dist.mkv"
subprocess.run(["ffmpeg", "-nostdin", "-v", "error", "-y", "-f", "lavfi", "-i", "testsrc2=s=1920x1080:r=24:d=2",
                "-pix_fmt", "yuv420p10le", "-c:v", "ffv1", ref], check=True)
subprocess.run(["ffmpeg", "-nostdin", "-v", "error", "-y", "-i", ref, "-c:v", "libx264", "-crf", "30", "-pix_fmt", "yuv420p10le", dist],
               check=True)
params.out_size = lambda plan: (1920, 1080)
params.pix_fmt = lambda plan: "yuv420p10le"
res = quality.vmaf_cambi(SimpleNamespace(tool=lambda n: n, get=lambda *a: None), SimpleNamespace(encoder="x265"), ref, dist, log, 2)
print(json.dumps(res))
assert 50 < res["vmaf_neg"]["mean"] <= 100 and res["vmaf_neg"]["n"] >= 20 and "cambi" in res

step("后台：外壳生成的配置（cargo test 写出的 config.toml）起 worker，/login 能进")
import tomllib
cfg = Path(sys.argv[3]).resolve()
port = tomllib.loads(cfg.read_text(encoding="utf-8"))["web"]["port"]
env = dict(os.environ, RCE_CONFIG=str(cfg), RCE_SECRETS=str(TMP / "none.env"), PYTHONPATH=str(RT / "encode" / "src"),
           PYTHONUTF8="1", WEB_TOKEN="smoke-token-0123456789")
p = subprocess.Popen([sys.executable, "-X", "utf8", "-m", "reelcore_encode.cli", "worker"], env=env,
                     stdout=open(TMP / "worker.log", "wb"), stderr=subprocess.STDOUT)
try:
    t0 = time.time()
    while True:
        assert p.poll() is None, "worker 退出了：\n" + (TMP / "worker.log").read_text(errors="replace")[-3000:]
        try:
            socket.create_connection(("127.0.0.1", port), 0.5).close()
            break
        except OSError:
            assert time.time() - t0 < 60, "worker 网页端口一直没通"
            time.sleep(0.5)

    class NoRedirect(urllib.request.HTTPRedirectHandler):
        def redirect_request(self, *a, **k):
            return None
    try:
        urllib.request.build_opener(NoRedirect).open(f"http://127.0.0.1:{port}/login?token=smoke-token-0123456789")
        raise AssertionError("/login 应该 303")
    except urllib.error.HTTPError as e:
        assert e.code == 303, e.code
    html = urllib.request.urlopen(f"http://127.0.0.1:{port}/").read()
    assert b"<html" in html.lower()
    print("ok")
finally:
    p.kill()
print("\n冒烟测试全部通过")
