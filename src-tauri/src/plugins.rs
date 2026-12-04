//! 可选插件：安装包里的 plugins.json 列出每个插件的下载地址、大小和 SHA256。
//! 装到 <数据目录>\plugins\<名字>\：bin\ 加进 PATH，site-packages\ 加进 PYTHONPATH（backend.rs）。

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Plugin {
    pub name: String,
    pub title: String,
    pub description: String,
    pub version: String,
    pub url: String,
    pub sha256: String,
    pub size: u64,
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
    Ok(manifest(manifest_file)?
        .into_iter()
        .filter(|p| !p.url.is_empty())          // 还没发布的不列
        .map(|p| {
            let installed = installed_version(data, &p.name);
            Info { plugin: p, installed }
        })
        .collect())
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

/// 下载 → 校验 SHA256 → 解压到临时目录 → 换上。progress(已下载, 总数, 阶段)
pub fn install(data: &Path, p: &Plugin, proxy: Option<&str>, progress: &dyn Fn(u64, u64, &str)) -> anyhow::Result<()> {
    let dir = root(data);
    std::fs::create_dir_all(&dir)?;
    let part = dir.join(format!("{}.zip.part", p.name));
    let mut builder = reqwest::blocking::Client::builder().timeout(None);
    if let Some(raw) = proxy.map(str::trim).filter(|s| !s.is_empty()) {
        let norm = crate::check::normalize_proxy(raw).map_err(anyhow::Error::msg)?;
        builder = builder.proxy(reqwest::Proxy::all(&norm)?);
    } else {
        builder = builder.no_proxy();
    }
    let mut resp = builder
        .build()?
        .get(&p.url)
        .send()?
        .error_for_status()?;
    let total = resp.content_length().unwrap_or(p.size);
    let mut f = std::fs::File::create(&part)?;
    let mut h = Sha256::new();
    let mut buf = vec![0u8; 1 << 20];
    let mut done = 0u64;
    let mut last = 0u64;
    loop {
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
    let staging = dir.join(format!("{}.new", p.name));
    let _ = std::fs::remove_dir_all(&staging);
    let mut zip = zip::ZipArchive::new(std::fs::File::open(&part)?)?;
    for i in 0..zip.len() {
        let mut ent = zip.by_index(i)?;
        let Some(rel) = ent.enclosed_name() else { continue };   // 防 ../ 穿越
        let out = staging.join(rel);
        if ent.is_dir() {
            std::fs::create_dir_all(&out)?;
            continue;
        }
        if let Some(parent) = out.parent() {
            std::fs::create_dir_all(parent)?;
        }
        std::io::copy(&mut ent, &mut std::fs::File::create(&out)?)?;
    }
    std::fs::write(staging.join(".version"), &p.version)?;
    let target = dir.join(&p.name);
    if target.exists() {
        std::fs::remove_dir_all(&target)?;
    }
    std::fs::rename(&staging, &target)?;
    let _ = std::fs::remove_file(&part);
    progress(done, total, "完成");
    Ok(())
}

pub fn remove(data: &Path, name: &str) -> anyhow::Result<()> {
    if name.is_empty() || name.contains(['/', '\\', '.']) {
        anyhow::bail!("插件名不对");
    }
    let target = root(data).join(name);
    if target.exists() {
        std::fs::remove_dir_all(target)?;
    }
    Ok(())
}
