//! 后台：生成 encode 的 config.toml，起 `python -m reelcore_encode.cli worker`，等网页端口通了交给窗口。
//!
//! 进程都放进一个 Windows 作业对象（关掉作业句柄 = 杀掉整棵树）：外壳退出时 worker 和它起的步骤子进程
//! （ffmpeg、x265…）一起结束，下次启动 encode 发现步骤进程没了就从这一步重来（encode docs/desktop.md §2）。

use crate::{plugins, proxy, secrets, settings::Settings};
use serde::Serialize;
use std::io::Write;
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};
use toml_edit::{value, Array, DocumentMut, Item, Table};

/// 安装目录里的运行时（tauri.conf.json 的 resources）
pub struct Runtime {
    pub root: PathBuf,
}

impl Runtime {
    pub fn python(&self) -> PathBuf {
        self.root.join("python").join("python.exe")
    }
    pub fn encode(&self) -> PathBuf {
        self.root.join("encode")
    }
    pub fn tools(&self) -> PathBuf {
        self.root.join("tools")
    }
    pub fn fonts(&self) -> PathBuf {
        self.root.join("fonts")
    }
}

#[derive(Clone, Serialize)]
#[serde(tag = "state", rename_all = "lowercase")]
pub enum Status {
    Unconfigured,
    Starting,
    Running { url: String },
    Failed { message: String, log: String },
}

pub struct Backend {
    child: Child,
    _proxy_bridge: Option<proxy::Bridge>,
    pub port: u16,
    pub token: String,
}

impl Backend {
    pub fn url(&self) -> String {
        format!("http://127.0.0.1:{}/login?token={}", self.port, self.token)
    }

    pub fn alive(&mut self) -> bool {
        matches!(self.child.try_wait(), Ok(None))
    }

    pub fn stop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn free_port() -> std::io::Result<u16> {
    Ok(TcpListener::bind("127.0.0.1:0")?.local_addr()?.port())
}

fn token() -> String {
    use rand::Rng;
    let b: [u8; 24] = rand::thread_rng().gen();
    b.iter().map(|x| format!("{x:02x}")).collect()
}

pub fn clean_path(v: &Path) -> PathBuf {
    let raw = v.to_string_lossy();
    if let Some(unc) = raw.strip_prefix(r"\\?\UNC\") {
        PathBuf::from(format!(r"\\{unc}"))
    } else if let Some(rest) = raw.strip_prefix(r"\\?\") {
        PathBuf::from(rest)
    } else {
        v.to_path_buf()
    }
}

fn s(v: &Path) -> String {
    clean_path(v).to_string_lossy().into_owned()
}

fn table<'a>(doc: &'a mut DocumentMut, name: &str) -> &'a mut Table {
    if !doc.contains_table(name) {
        doc.insert(name, Item::Table(Table::new()));
    }
    doc[name].as_table_mut().expect("table")
}

/// encode 自带的 config.example.toml + 桌面版的改动 → <数据目录>\config.toml（每次启动重写）
pub fn write_config(rt: &Runtime, data: &Path, st: &Settings, port: u16) -> anyhow::Result<PathBuf> {
    let example = std::fs::read_to_string(rt.encode().join("config.example.toml"))?;
    let mut doc: DocumentMut = example.parse()?;
    let w = st.work();
    doc["secrets_file"] = value(s(&data.join("no-secrets.env")));     // 密钥只走环境变量

    let p = table(&mut doc, "paths");
    p["work"] = value(s(&w.join("work")));
    p["discs"] = value(s(&w.join("discs")));
    p["release"] = value(s(&w.join("release")));

    let worker = table(&mut doc, "worker");
    worker["backend"] = value("process");
    if !worker.contains_key("slots") {
        worker["slots"] = Item::Table(Table::new());
    }
    if let Some(slots) = worker["slots"].as_table_mut() {
        slots["io"] = value(st.encode.slots_io.clamp(1, 4) as i64);
        slots["cpu"] = value(st.encode.slots_cpu.clamp(1, 4) as i64);
        slots["gpu"] = value(st.encode.slots_gpu.clamp(1, 4) as i64);
        slots["min_work_free_gib"] = value(st.encode.min_work_free_gib as i64);
    }

    let web = table(&mut doc, "web");
    web["enabled"] = value(true);
    web["host"] = value("127.0.0.1");
    web["port"] = value(port as i64);

    table(&mut doc, "telegram")["enabled"] = value(false);

    let subs = table(&mut doc, "subs");
    let f = rt.fonts();
    let mut fonts = Array::new();
    fonts.push(s(&f.join("NotoSansCJKsc-Regular.otf")));
    fonts.push(s(&f.join("NotoSansCJKsc-Bold.otf")));
    subs["fonts"] = value(fonts);
    subs["fonts_dir"] = value(s(&f));
    subs["external_dir"] = value(s(&w.join("_subs")));

    table(&mut doc, "asr")["enabled"] = value(false);        // 桌面版不带听写模型

    let llm = table(&mut doc, "deepseek");
    llm["provider"] = value(st.llm_provider.as_str());
    for key in ["base_url", "api_key_env"] {
        llm.remove(key);                                       // 按 provider 取默认
    }
    if !st.llm_base_url.trim().is_empty() {
        llm["base_url"] = value(st.llm_base_url.trim());
    }
    let default_model = match st.llm_provider.as_str() {
        "gemini" => "gemini-2.5-flash",
        "openai" => "gpt-4o-mini",
        _ => "deepseek-chat",
    };
    let model = if st.llm_model.trim().is_empty() { default_model } else { st.llm_model.trim() };
    llm["model"] = value(model);
    if st.llm_notes_follow {
        llm["notes_model"] = value(model);
        llm["review_model"] = value(model);
    } else {
        let notes = if st.llm_notes_model.trim().is_empty() { model } else { st.llm_notes_model.trim() };
        let review = if st.llm_review_model.trim().is_empty() { notes } else { st.llm_review_model.trim() };
        llm["notes_model"] = value(notes);
        llm["review_model"] = value(review);
    }

    let enc = table(&mut doc, "encode");
    enc["default_backend"] = value(st.encode.backend.as_str());
    enc["hw_preset"] = value(st.encode.hw_preset.as_str());
    enc["dv_fallback_cpu"] = value(st.encode.dv_fallback_cpu);
    enc["uhd_default"] = value(st.encode.uhd_default.as_str());
    enc["fhd_cpu_codec"] = value(st.encode.fhd_cpu_codec.as_str());
    enc["bitrate_profile"] = value(st.encode.bitrate_profile.as_str());

    table(&mut doc, "quality")["enforce"] = value(st.encode.quality_enforce);
    table(&mut doc, "video")["deband"] = value(st.encode.deband);

    std::fs::create_dir_all(data)?;
    let out = data.join("config.toml");
    std::fs::write(&out, doc.to_string())?;
    Ok(out)
}

fn log_file(data: &Path) -> PathBuf {
    data.join("logs").join("worker.log")
}

/// worker.log 的最后几行（启动失败时显示）
pub fn log_tail(data: &Path, lines: usize) -> String {
    let text = std::fs::read(log_file(data)).map(|b| String::from_utf8_lossy(&b).into_owned()).unwrap_or_default();
    let all: Vec<&str> = text.lines().collect();
    all[all.len().saturating_sub(lines)..].join("\n")
}

pub fn start(rt: &Runtime, data: &Path, st: &Settings, job: &JobObject) -> anyhow::Result<Backend> {
    st.validate().map_err(anyhow::Error::msg)?;
    let w = st.work();
    for sub in ["work", "release", "discs", "_subs"] {
        std::fs::create_dir_all(w.join(sub))?;
    }
    let keys = secrets::all();
    let port = free_port()?;
    let cfg = write_config(rt, data, st, port)?;
    let token = token();

    // PATH：核心工具、Tesseract、已装插件的 bin；PYTHONPATH：encode 源码、已装插件的 site-packages
    let sep = ";";
    let mut path = vec![s(&rt.tools().join("bin")), s(&rt.tools().join("tesseract"))];
    let mut pypath = vec![s(&rt.encode().join("src"))];
    for d in plugins::dirs(data) {
        if d.join("bin").is_dir() {
            path.push(s(&d.join("bin")));
        }
        if d.join("site-packages").is_dir() {
            pypath.push(s(&d.join("site-packages")));
        }
    }
    path.push(std::env::var("PATH").unwrap_or_default());

    std::fs::create_dir_all(data.join("logs"))?;
    let lf = log_file(data);
    if std::fs::metadata(&lf).map(|m| m.len() > 20 << 20).unwrap_or(false) {
        let _ = std::fs::rename(&lf, lf.with_extension("log.1"));
    }
    let mut log = std::fs::OpenOptions::new().create(true).append(true).open(&lf)?;
    writeln!(log, "\n===== 启动后台（端口 {port}） =====")?;

    let mut cmd = Command::new(clean_path(&rt.python()));
    cmd.args(["-X", "utf8", "-m", "reelcore_encode.cli", "worker"])
        .current_dir(clean_path(&w))
        .env("RCE_CONFIG", clean_path(&cfg))
        .env("RCE_SECRETS", clean_path(&data.join("no-secrets.env")))
        .env("PATH", path.join(sep))
        .env("PYTHONPATH", pypath.join(sep))
        .env("PYTHONUTF8", "1")
        .env("PYTHONNOUSERSITE", "1")
        .env("PYTHONUNBUFFERED", "1")
        .env("TESSDATA_PREFIX", clean_path(&rt.tools().join("tesseract").join("tessdata")))
        .env("WEB_TOKEN", &token)
        .stdin(Stdio::null())
        .stdout(log.try_clone()?)
        .stderr(log);
    if !st.qb_url.trim().is_empty() {
        cmd.env("QB_URL", st.qb_url.trim());
    }
    if !st.qb_username.trim().is_empty() {
        cmd.env("QB_USERNAME", st.qb_username.trim());
    }
    for (k, v) in keys {
        cmd.env(k, v);
    }
    for k in ["HTTP_PROXY", "HTTPS_PROXY", "ALL_PROXY", "NO_PROXY", "http_proxy", "https_proxy", "all_proxy", "no_proxy"] {
        cmd.env_remove(k);
    }
    let proxy_bridge = match proxy::worker_proxy(st)? {
        Some((http_proxy, no_proxy, bridge)) => {
            cmd.env("HTTP_PROXY", &http_proxy)
                .env("HTTPS_PROXY", &http_proxy)
                .env("http_proxy", &http_proxy)
                .env("https_proxy", &http_proxy)
                .env("NO_PROXY", &no_proxy)
                .env("no_proxy", &no_proxy);
            bridge
        }
        None => None,
    };
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    let child = cmd.spawn()?;
    job.assign(&child);
    Ok(Backend { child, _proxy_bridge: proxy_bridge, port, token })
}

/// 等网页端口通；worker 先退出了就报错（日志在 worker.log）
pub fn wait_ready(b: &mut Backend, timeout: Duration) -> Result<(), String> {
    let t0 = Instant::now();
    loop {
        if !b.alive() {
            return Err("后台启动失败（进程退出了）".into());
        }
        if TcpStream::connect_timeout(&([127, 0, 0, 1], b.port).into(), Duration::from_millis(300)).is_ok() {
            return Ok(());
        }
        if t0.elapsed() > timeout {
            return Err("后台启动超时（网页端口一直没通）".into());
        }
        std::thread::sleep(Duration::from_millis(300));
    }
}

// ---------- 作业对象 ----------

pub struct JobObject {
    #[cfg(windows)]
    handle: windows::Win32::Foundation::HANDLE,
}

unsafe impl Send for JobObject {}
unsafe impl Sync for JobObject {}

impl JobObject {
    #[cfg(windows)]
    pub fn new() -> JobObject {
        use windows::Win32::System::JobObjects::*;
        unsafe {
            let handle = CreateJobObjectW(None, windows::core::PCWSTR::null()).unwrap_or_default();
            let mut info = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
            info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
            let _ = SetInformationJobObject(
                handle,
                JobObjectExtendedLimitInformation,
                &info as *const _ as *const std::ffi::c_void,
                std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
            );
            JobObject { handle }
        }
    }

    #[cfg(not(windows))]
    pub fn new() -> JobObject {
        JobObject {}
    }

    #[cfg(windows)]
    pub fn assign(&self, child: &Child) {
        use std::os::windows::io::AsRawHandle;
        use windows::Win32::Foundation::HANDLE;
        use windows::Win32::System::JobObjects::AssignProcessToJobObject;
        unsafe {
            let _ = AssignProcessToJobObject(self.handle, HANDLE(child.as_raw_handle() as _));
        }
    }

    #[cfg(not(windows))]
    pub fn assign(&self, _child: &Child) {}
}

#[cfg(test)]
mod tests {
    use super::*;

    /// CI（build.yml）：用打好的 runtime 生成一份桌面版配置，冒烟测试拿它起 worker
    #[test]
    fn writes_desktop_config() {
        let (Ok(rt), Ok(out)) = (std::env::var("ENCDESK_RUNTIME"), std::env::var("ENCDESK_TEST_OUT")) else {
            return;
        };
        let out = PathBuf::from(out);
        let rt = Runtime { root: rt.into() };
        let st = Settings { work_dir: s(&out.join("w")), ..Default::default() };
        let p = write_config(&rt, &out, &st, free_port().unwrap()).unwrap();
        let doc: DocumentMut = std::fs::read_to_string(p).unwrap().parse().unwrap();
        assert_eq!(doc["worker"]["backend"].as_str(), Some("process"));
        assert_eq!(doc["telegram"]["enabled"].as_bool(), Some(false));
        assert!(doc["subs"]["fonts_dir"].as_str().unwrap().ends_with("fonts"));
        assert!(doc["bitrate_band"]["x265-1080p.live"]["min"].as_integer().is_some());   // 其他段原样保留
        assert_eq!(doc["deepseek"]["model"].as_str(), Some("deepseek-chat"));
        assert_eq!(doc["deepseek"]["notes_model"].as_str(), Some("deepseek-chat"));
        assert_eq!(doc["deepseek"]["review_model"].as_str(), Some("deepseek-chat"));

        // 切到 Gemini + 跟随翻译模型
        let st_gem = Settings {
            work_dir: s(&out.join("w")),
            llm_provider: "gemini".into(),
            llm_model: "gemini-2.5-flash".into(),
            llm_notes_follow: true,
            ..Default::default()
        };
        let p2 = write_config(&rt, &out.join("gem"), &st_gem, free_port().unwrap()).unwrap();
        let doc2: DocumentMut = std::fs::read_to_string(p2).unwrap().parse().unwrap();
        assert_eq!(doc2["deepseek"]["provider"].as_str(), Some("gemini"));
        assert_eq!(doc2["deepseek"]["notes_model"].as_str(), Some("gemini-2.5-flash"));
        assert_eq!(doc2["deepseek"]["review_model"].as_str(), Some("gemini-2.5-flash"));

        // 不跟随翻译模型时分别写入
        let st_sep = Settings {
            work_dir: s(&out.join("w")),
            llm_provider: "gemini".into(),
            llm_model: "gemini-2.5-flash".into(),
            llm_notes_follow: false,
            llm_notes_model: "gemini-2.0-flash".into(),
            llm_review_model: "gemini-2.5-pro".into(),
            ..Default::default()
        };
        let p3 = write_config(&rt, &out.join("sep"), &st_sep, free_port().unwrap()).unwrap();
        let doc3: DocumentMut = std::fs::read_to_string(p3).unwrap().parse().unwrap();
        assert_eq!(doc3["deepseek"]["notes_model"].as_str(), Some("gemini-2.0-flash"));
        assert_eq!(doc3["deepseek"]["review_model"].as_str(), Some("gemini-2.5-pro"));
    }
}
