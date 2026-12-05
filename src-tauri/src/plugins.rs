//! 可选插件与基础运行库：plugins.json 声明极简依赖（provides / requires / group 互斥组），
//! 支持 pip（Python 运行库与插件）和 zip（原生二进制插件）两种安装方式。
//! 装到 <数据目录>\plugins\<名字>\：bin\ 加进 PATH，site-packages\ 加进 PYTHONPATH（backend.rs）。

use crate::backend::{clean_path, Runtime};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::HashSet;
use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;

#[derive(Default)]
pub struct CancelHandle {
    canceled: AtomicBool,
    pid: Mutex<Option<u32>>,
}

impl CancelHandle {
    pub fn reset(&self) {
        self.canceled.store(false, Ordering::SeqCst);
        *self.pid.lock().unwrap() = None;
    }

    pub fn is_canceled(&self) -> bool {
        self.canceled.load(Ordering::SeqCst)
    }

    fn set_pid(&self, pid: Option<u32>) {
        *self.pid.lock().unwrap() = pid;
    }

    pub fn cancel(&self) {
        self.canceled.store(true, Ordering::SeqCst);
        if let Some(pid) = *self.pid.lock().unwrap() {
            #[cfg(windows)]
            {
                use std::os::windows::process::CommandExt;
                let _ = Command::new("taskkill")
                    .args(["/PID", &pid.to_string(), "/T", "/F"])
                    .creation_flags(0x0800_0000)
                    .stdin(Stdio::null())
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .status();
            }
        }
    }
}

fn default_kind() -> String {
    "plugin".into()
}
fn default_mode() -> String {
    "zip".into()
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Plugin {
    pub name: String,
    pub title: String,
    pub description: String,
    #[serde(default = "default_kind")]
    pub kind: String,
    #[serde(default = "default_mode")]
    pub mode: String,
    pub version: String,
    #[serde(default)]
    pub url: String,
    #[serde(default)]
    pub sha256: String,
    #[serde(default)]
    pub size: u64,
    #[serde(default)]
    pub size_hint: String,
    #[serde(default)]
    pub group: String,
    #[serde(default)]
    pub provides: Vec<String>,
    #[serde(default)]
    pub requires: Vec<String>,
    #[serde(default)]
    pub pip_args: Vec<String>,
    #[serde(default)]
    pub pip_steps: Vec<Vec<String>>,
    #[serde(default)]
    pub flatten_bin: bool,
    #[serde(default)]
    pub keep_override: bool,
    #[serde(default)]
    pub verify_py: String,
}

impl Plugin {
    fn pip_batches(&self) -> Vec<Vec<String>> {
        if !self.pip_steps.is_empty() {
            self.pip_steps.clone()
        } else if !self.pip_args.is_empty() {
            vec![self.pip_args.clone()]
        } else {
            vec![]
        }
    }

    fn available(&self) -> bool {
        if self.mode == "pip" {
            !self.pip_batches().is_empty()
        } else {
            !self.url.is_empty()
        }
    }
}

#[derive(Deserialize)]
struct Manifest {
    plugins: Vec<Plugin>,
}

#[derive(Serialize)]
pub struct Info {
    #[serde(flatten)]
    pub plugin: Plugin,
    pub installed: Option<String>,
    pub missing_deps: Vec<String>,
    pub dependents: Vec<String>,
}

pub fn manifest(file: &Path) -> anyhow::Result<Vec<Plugin>> {
    let m: Manifest = serde_json::from_str(&std::fs::read_to_string(file)?)?;
    Ok(m.plugins)
}

pub fn root(data: &Path) -> PathBuf {
    data.join("plugins")
}

fn installed_version(data: &Path, name: &str) -> Option<String> {
    std::fs::read_to_string(root(data).join(name).join(".version")).ok().map(|s| s.trim().to_string())
}

pub fn list(data: &Path, manifest_file: &Path) -> anyhow::Result<Vec<Info>> {
    let all: Vec<Plugin> = manifest(manifest_file)?.into_iter().filter(|p| p.available()).collect();
    let mut provided: HashSet<String> = HashSet::new();
    let mut installed_map: Vec<(Plugin, Option<String>)> = Vec::with_capacity(all.len());
    for p in all {
        let ver = installed_version(data, &p.name);
        if ver.is_some() {
            for cap in &p.provides {
                provided.insert(cap.clone());
            }
        }
        installed_map.push((p, ver));
    }
    let out = installed_map
        .iter()
        .map(|(p, ver)| {
            let missing_deps = p.requires.iter().filter(|r| !provided.contains(*r)).cloned().collect();
            let dependents = if ver.is_some() && !p.provides.is_empty() {
                installed_map
                    .iter()
                    .filter(|(other, over)| {
                        over.is_some()
                            && other.name != p.name
                            && other.requires.iter().any(|r| p.provides.contains(r))
                    })
                    .map(|(other, _)| other.title.clone())
                    .collect()
            } else {
                vec![]
            };
            Info {
                plugin: p.clone(),
                installed: ver.clone(),
                missing_deps,
                dependents,
            }
        })
        .collect();
    Ok(out)
}

/// 已装插件的目录（给 backend 拼 PATH / PYTHONPATH）
pub fn dirs(data: &Path) -> Vec<PathBuf> {
    let mut out = vec![];
    if let Ok(rd) = std::fs::read_dir(root(data)) {
        for e in rd.flatten() {
            let p = e.path();
            if p.is_dir() && p.join(".version").exists() {
                out.push(p);
            }
        }
    }
    out.sort();
    out
}

/// 安装插件：检查依赖 → 在临时目录下载/安装/校验（期间不中断后台）→ 仅在最后替换目录时停后台。
pub fn install(
    data: &Path,
    rt: &Runtime,
    manifest_file: &Path,
    p: &Plugin,
    proxy: Option<&str>,
    cancel: &CancelHandle,
    before_swap: &dyn Fn(),
    progress: &dyn Fn(u64, u64, &str),
) -> anyhow::Result<()> {
    cancel.reset();
    let all = manifest(manifest_file)?;
    if !p.requires.is_empty() {
        let mut provided: HashSet<String> = HashSet::new();
        for other in &all {
            if installed_version(data, &other.name).is_some() {
                for cap in &other.provides {
                    provided.insert(cap.clone());
                }
            }
        }
        let missing: Vec<&String> = p.requires.iter().filter(|r| !provided.contains(*r)).collect();
        if !missing.is_empty() {
            anyhow::bail!("请先安装前置依赖：{}", missing.iter().map(|s| s.as_str()).collect::<Vec<_>>().join("、"));
        }
    }

    let dir = root(data);
    std::fs::create_dir_all(&dir)?;
    let staging = dir.join(format!("{}.new", p.name));
    let _ = std::fs::remove_dir_all(&staging);
    std::fs::create_dir_all(&staging)?;

    let res = if p.mode == "pip" {
        install_pip(data, rt, p, &staging, proxy, cancel, progress)
    } else {
        install_zip(&dir, p, &staging, proxy, cancel, progress)
    };
    cancel.set_pid(None);
    if let Err(e) = res {
        let _ = std::fs::remove_dir_all(&staging);
        return Err(e);
    }
    if cancel.is_canceled() {
        let _ = std::fs::remove_dir_all(&staging);
        anyhow::bail!("已取消安装");
    }

    progress(95, 100, "应用更改并重启后台…");
    before_swap();

    // 互斥组（如 torch-cpu / torch-cuda）：新包就绪后再移除同组旧包
    if !p.group.is_empty() {
        for other in &all {
            if other.name != p.name && other.group == p.group && installed_version(data, &other.name).is_some() {
                let _ = remove(data, &other.name);
            }
        }
    }

    std::fs::write(staging.join(".version"), &p.version)?;
    let target = dir.join(&p.name);
    if target.exists() {
        std::fs::remove_dir_all(&target)?;
    }
    std::fs::rename(&staging, &target)?;
    progress(100, 100, "完成");
    Ok(())
}

fn install_pip(
    data: &Path,
    rt: &Runtime,
    p: &Plugin,
    staging: &Path,
    proxy: Option<&str>,
    cancel: &CancelHandle,
    progress: &dyn Fn(u64, u64, &str),
) -> anyhow::Result<()> {
    let py = clean_path(&rt.python());
    if !py.is_file() {
        anyhow::bail!("找不到自带 Python：{}", py.display());
    }
    let sp = staging.join("site-packages");
    std::fs::create_dir_all(&sp)?;

    let uv = clean_path(&rt.root.join("tools").join("bin").join("uv.exe"));
    let use_uv = uv.is_file();

    let raw_proxy = proxy.map(str::trim).filter(|s| !s.is_empty());
    let (http_proxy, _bridge) = match raw_proxy {
        Some(raw) if use_uv => (Some(raw.to_string()), None),
        Some(raw) => {
            let (hp, b) = crate::proxy::for_python(raw)?;
            (Some(hp), b)
        }
        None => (None, None),
    };

    let batches = p.pip_batches();
    let _ = std::fs::create_dir_all(data.join("logs"));
    let log_path = data.join("logs").join("plugin.log");
    let mut log_fh = std::fs::OpenOptions::new().create(true).append(true).open(&log_path).ok();
    if let Some(ref mut f) = log_fh {
        let _ = writeln!(f, "\n===== 安装插件 {} ({}) =====", p.name, if use_uv { "uv" } else { "pip" });
    }

    progress(5, 100, "解析依赖…");
    let mut collected: u64 = 0;
    let mut downloaded: u64 = 0;
    let mut last_pct: u64 = 5;
    let mut emit_mono = |pct: u64, msg: &str| {
        let p = pct.max(last_pct).min(99);
        last_pct = p;
        progress(p, 100, msg);
    };
    for batch in &batches {
        if cancel.is_canceled() {
            anyhow::bail!("已取消安装");
        }
        let mut cmd = if use_uv {
            let mut c = Command::new(&uv);
            c.args(["pip", "install", "--python"])
                .arg(&py)
                .args(["--target"])
                .arg(&sp)
                .args(["--no-cache", "--color", "never", "--no-progress"])
                .args(batch);
            c
        } else {
            let mut c = Command::new(&py);
            c.args([
                "-X", "utf8", "-m", "pip", "install",
                "--no-cache-dir", "--disable-pip-version-check", "--no-warn-script-location",
                "--progress-bar", "off",
                "--target",
            ])
            .arg(&sp)
            .args(batch);
            c
        };
        cmd.env("PYTHONUTF8", "1")
            .env("PYTHONNOUSERSITE", "1")
            .env("PYTHONUNBUFFERED", "1")
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());

        for k in ["HTTP_PROXY", "HTTPS_PROXY", "ALL_PROXY", "http_proxy", "https_proxy", "all_proxy"] {
            cmd.env_remove(k);
        }
        if let Some(ref hp) = http_proxy {
            cmd.env("HTTP_PROXY", hp)
                .env("HTTPS_PROXY", hp)
                .env("ALL_PROXY", hp)
                .env("http_proxy", hp)
                .env("https_proxy", hp)
                .env("all_proxy", hp);
        }
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            cmd.creation_flags(0x0800_0000);
        }

        let mut child = cmd.spawn()?;
        cancel.set_pid(Some(child.id()));
        if use_uv {
            // uv 把解析/下载/安装进度写到 stderr
            let stdout = child.stdout.take();
            let out_thread = std::thread::spawn(move || {
                let mut s = String::new();
                if let Some(mut o) = stdout {
                    let _ = o.read_to_string(&mut s);
                }
                s
            });
            let mut err_lines: Vec<String> = Vec::new();
            let mut uv_total: u64 = 0;
            if let Some(err) = child.stderr.take() {
                for line in BufReader::new(err).lines().map_while(Result::ok) {
                    if cancel.is_canceled() {
                        break;
                    }
                    if let Some(ref mut f) = log_fh {
                        let _ = writeln!(f, "{line}");
                    }
                    let t = line.trim();
                    if t.is_empty() {
                        continue;
                    }
                    err_lines.push(t.to_string());
                    if let Some(rest) = t.strip_prefix("Resolved ") {
                        if let Some(n) = rest.split_whitespace().next().and_then(|s| s.parse::<u64>().ok()) {
                            uv_total = n;
                            emit_mono(15, &format!("已解析 {n} 个包，正在下载…"));
                        }
                    } else if t.starts_with("Downloading ") || t.starts_with("Downloaded ") {
                        downloaded += 1;
                        let tot = uv_total.max(downloaded);
                        let pct = (18 + downloaded * 54 / tot.max(1)).min(74);
                        emit_mono(pct, &format!("下载组件 {downloaded} / {tot} 个包…"));
                    } else if let Some(rest) = t.strip_prefix("Prepared ") {
                        if let Some(n) = rest.split_whitespace().next().and_then(|s| s.parse::<u64>().ok()) {
                            emit_mono(76, &format!("已准备 {n} 个包，正在安装…"));
                        }
                    } else if let Some(rest) = t.strip_prefix("Installed ") {
                        if let Some(n) = rest.split_whitespace().next().and_then(|s| s.parse::<u64>().ok()) {
                            emit_mono(85, &format!("已安装 {n} 个包…"));
                        }
                    }
                }
            }
            let status = child.wait()?;
            cancel.set_pid(None);
            let _ = out_thread.join();
            if cancel.is_canceled() {
                anyhow::bail!("已取消安装");
            }
            if !status.success() {
                let detail = err_lines
                    .iter()
                    .rev()
                    .find(|l| l.starts_with("error:") || l.starts_with("  ×") || l.starts_with("×"))
                    .or_else(|| err_lines.last())
                    .map(|s| s.as_str())
                    .unwrap_or("uv 安装失败");
                anyhow::bail!("安装失败（详见 logs/plugin.log）：{detail}");
            }
        } else {
            let stderr = child.stderr.take();
            let err_thread = std::thread::spawn(move || {
                let mut s = String::new();
                if let Some(mut e) = stderr {
                    let _ = e.read_to_string(&mut s);
                }
                s
            });
            let mut tail = String::new();
            if let Some(out) = child.stdout.take() {
                for line in BufReader::new(out).lines().map_while(Result::ok) {
                    if cancel.is_canceled() {
                        break;
                    }
                    if let Some(ref mut f) = log_fh {
                        let _ = writeln!(f, "{line}");
                    }
                    let t = line.trim();
                    if t.is_empty() {
                        continue;
                    }
                    tail = t.to_string();
                    if t.starts_with("Collecting ") {
                        collected += 1;
                        let pct = (10 + downloaded * 60 / collected.max(1)).min(72);
                        emit_mono(pct, &format!("下载组件 {downloaded} / {collected} 个包…"));
                    } else if t.starts_with("Downloading ") {
                        downloaded += 1;
                        let total = collected.max(downloaded);
                        let pct = (10 + downloaded * 62 / total.max(1)).min(74);
                        emit_mono(pct, &format!("下载组件 {downloaded} / {total} 个包…"));
                    } else if let Some(rest) = t.strip_prefix("Installing collected packages:") {
                        let n = rest.split(',').filter(|s| !s.trim().is_empty()).count();
                        emit_mono(80, &format!("正在安装 {n} 个包…"));
                    }
                }
            }
            let status = child.wait()?;
            cancel.set_pid(None);
            let err_text = err_thread.join().unwrap_or_default();
            if let Some(ref mut f) = log_fh {
                if !err_text.trim().is_empty() {
                    let _ = writeln!(f, "[stderr]\n{err_text}");
                }
            }
            if cancel.is_canceled() {
                anyhow::bail!("已取消安装");
            }
            if !status.success() {
                let detail = err_text
                    .lines()
                    .rev()
                    .find(|l| l.trim().starts_with("ERROR:"))
                    .or_else(|| err_text.lines().rev().find(|l| !l.trim().is_empty() && !l.trim().starts_with("[notice]")))
                    .unwrap_or(tail.as_str())
                    .trim();
                anyhow::bail!("安装失败（详见 logs/plugin.log）：{detail}");
            }
        }
    }

    // 去掉与核心 Python 重复的包（按分发名与实际顶层导入名，如 pillow → PIL），避免版本打架
    // keep_override=true 时允许故意覆盖核心包（如 onnxruntime-directml）
    emit_mono(90, "校验运行环境…");
    if !p.keep_override {
        let prune_py = concat!(
            "import importlib.metadata as m, pathlib, shutil, sys\n",
            "sp = pathlib.Path(sys.argv[1])\n",
            "core_dists, core_tops = set(), set()\n",
            "for d in m.distributions():\n",
            "    name = (d.metadata['Name'] or '').lower().replace('-', '_')\n",
            "    if name:\n",
            "        core_dists.add(name)\n",
            "        core_tops.add(name)\n",
            "    for line in (d.read_text('top_level.txt') or '').splitlines():\n",
            "        t = line.strip().lower()\n",
            "        if t:\n",
            "            core_tops.add(t)\n",
            "    for f in (d.files or ()):\n",
            "        top = f.parts[0].lower() if f.parts else ''\n",
            "        if top and top != '..' and not top.endswith(('.dist-info', '.data', '.egg-info')):\n",
            "            core_tops.add(top[:-3] if top.endswith('.py') else top)\n",
            "for p in list(sp.iterdir()):\n",
            "    low = p.name.lower()\n",
            "    if p.is_dir():\n",
            "        if low in core_tops or (low.endswith('.dist-info') and low.split('-', 1)[0].replace('-', '_') in core_dists):\n",
            "            shutil.rmtree(p, ignore_errors=True)\n",
            "    elif p.is_file() and low.endswith('.py') and low[:-3] in core_tops:\n",
            "        p.unlink(missing_ok=True)\n",
        );
        let mut prune = Command::new(&py);
        prune.args(["-X", "utf8", "-c", prune_py])
            .arg(&sp)
            .env("PYTHONNOUSERSITE", "1")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            prune.creation_flags(0x0800_0000);
        }
        let _ = prune.status();
    }

    // 导入校验
    if !p.verify_py.trim().is_empty() {
        let mut pypath = vec![sp.to_string_lossy().into_owned()];
        for d in dirs(data) {
            if d.file_name().and_then(|s| s.to_str()) == Some(p.name.as_str()) {
                continue;
            }
            let osp = d.join("site-packages");
            if osp.is_dir() {
                pypath.push(osp.to_string_lossy().into_owned());
            }
        }
        let mut vcmd = Command::new(&py);
        vcmd.args(["-X", "utf8", "-c", &p.verify_py])
            .env("PYTHONPATH", pypath.join(";"))
            .env("PYTHONUTF8", "1")
            .env("PYTHONNOUSERSITE", "1")
            .stdin(Stdio::null());
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            vcmd.creation_flags(0x0800_0000);
        }
        let out = vcmd.output()?;
        if !out.status.success() {
            let msg = String::from_utf8_lossy(&out.stderr);
            let last = msg.lines().rev().find(|l| !l.trim().is_empty()).unwrap_or("导入校验失败");
            anyhow::bail!("安装后校验失败：{last}");
        }
    }
    Ok(())
}

fn install_zip(
    dir: &Path,
    p: &Plugin,
    staging: &Path,
    proxy: Option<&str>,
    cancel: &CancelHandle,
    progress: &dyn Fn(u64, u64, &str),
) -> anyhow::Result<()> {
    let part = dir.join(format!("{}.zip.part", p.name));
    let mut builder = reqwest::blocking::Client::builder().timeout(None);
    if let Some(raw) = proxy.map(str::trim).filter(|s| !s.is_empty()) {
        let norm = crate::check::normalize_proxy(raw).map_err(anyhow::Error::msg)?;
        builder = builder.proxy(reqwest::Proxy::all(&norm)?);
    } else {
        builder = builder.no_proxy();
    }
    let mut resp = builder.build()?.get(&p.url).send()?.error_for_status()?;
    let total = resp.content_length().unwrap_or(p.size);
    let mut f = std::fs::File::create(&part)?;
    let mut h = Sha256::new();
    let mut buf = vec![0u8; 1 << 20];
    let mut done = 0u64;
    let mut last = 0u64;
    loop {
        if cancel.is_canceled() {
            drop(f);
            let _ = std::fs::remove_file(&part);
            anyhow::bail!("已取消安装");
        }
        let n = resp.read(&mut buf)?;
        if n == 0 {
            break;
        }
        f.write_all(&buf[..n])?;
        h.update(&buf[..n]);
        done += n as u64;
        if done - last >= 4 << 20 {
            progress(done, total, "下载");
            last = done;
        }
    }
    drop(f);
    let got = hex::encode(h.finalize());
    if !got.eq_ignore_ascii_case(&p.sha256) {
        let _ = std::fs::remove_file(&part);
        anyhow::bail!("{} 下载的文件校验不对（SHA256 {got}，应为 {}），请重试", p.title, p.sha256);
    }
    progress(done, total, "解压");
    let mut zip = zip::ZipArchive::new(std::fs::File::open(&part)?)?;
    for i in 0..zip.len() {
        let mut ent = zip.by_index(i)?;
        let Some(rel) = ent.enclosed_name() else { continue };   // 防 ../ 穿越
        if ent.is_dir() {
            if !p.flatten_bin {
                std::fs::create_dir_all(staging.join(rel))?;
            }
            continue;
        }
        let out = if p.flatten_bin {
            let Some(fname) = rel.file_name() else { continue };
            staging.join("bin").join(fname)
        } else {
            staging.join(rel)
        };
        if let Some(parent) = out.parent() {
            std::fs::create_dir_all(parent)?;
        }
        std::io::copy(&mut ent, &mut std::fs::File::create(&out)?)?;
    }
    let _ = std::fs::remove_file(&part);
    Ok(())
}

pub fn remove(data: &Path, name: &str) -> anyhow::Result<()> {
    let target = root(data).join(name);
    if target.exists() {
        std::fs::remove_dir_all(&target)?;
    }
    Ok(())
}
