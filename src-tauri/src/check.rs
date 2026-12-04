//! 设置页各项配置的只读 / 最小消耗连通性检测（在内存中完成，密钥不写日志、不落盘、不回显）。

use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

const UA: &str = "reelcore-encode/0.1";
const TIMEOUT: Duration = Duration::from_secs(12);

#[derive(Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum CheckRequest {
    WorkDir {
        path: String,
    },
    Proxy {
        url: String,
    },
    Llm {
        provider: String,
        base_url: String,
        api_key: String,
        model: String,
        #[serde(default)]
        proxy: Option<String>,
    },
    NotesModels {
        provider: String,
        base_url: String,
        api_key: String,
        notes_model: String,
        review_model: String,
        #[serde(default)]
        proxy: Option<String>,
    },
    Qb {
        url: String,
        username: String,
        password: String,
        #[serde(default)]
        proxy: Option<String>,
    },
    Secret {
        name: String,
        value: String,
        #[serde(default)]
        proxy: Option<String>,
    },
}

#[derive(Serialize)]
pub struct CheckResult {
    pub ok: bool,
    pub message: String,
}

#[derive(Serialize)]
pub struct HwProbe {
    pub nvenc: bool,
    pub qsv: bool,
    pub amf: bool,
    pub gpus: Vec<String>,
}

fn probe_ffmpeg_hw(ffmpeg: &Path, codec: &str) -> bool {
    let mut cmd = std::process::Command::new(ffmpeg);
    cmd.args([
        "-nostdin", "-v", "error",
        "-f", "lavfi", "-i", "color=c=black:s=256x256:r=24:d=0.1",
        "-pix_fmt", "p010le",
        "-c:v", codec, "-frames:v", "1",
        "-f", "null", "-",
    ])
    .stdin(std::process::Stdio::null())
    .stdout(std::process::Stdio::null())
    .stderr(std::process::Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000);
    }
    cmd.status().map(|s| s.success()).unwrap_or(false)
}

fn detect_gpu_names() -> Vec<String> {
    let mut cmd = std::process::Command::new("nvidia-smi");
    cmd.args(["--query-gpu=name", "--format=csv,noheader"])
        .stdin(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000);
    }
    if let Ok(out) = cmd.output() {
        if out.status.success() {
            let names: Vec<String> = String::from_utf8_lossy(&out.stdout)
                .lines()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string)
                .collect();
            if !names.is_empty() {
                return names;
            }
        }
    }
    Vec::new()
}

pub fn detect_hw(rt: &crate::backend::Runtime) -> HwProbe {
    let ff = crate::backend::clean_path(&rt.tools().join("bin").join("ffmpeg.exe"));
    let (f1, f2, f3) = (ff.clone(), ff.clone(), ff);
    let t_nv = std::thread::spawn(move || probe_ffmpeg_hw(&f1, "hevc_nvenc"));
    let t_qsv = std::thread::spawn(move || probe_ffmpeg_hw(&f2, "hevc_qsv"));
    let t_amf = std::thread::spawn(move || probe_ffmpeg_hw(&f3, "hevc_amf"));
    let gpus = detect_gpu_names();
    HwProbe {
        nvenc: t_nv.join().unwrap_or(false),
        qsv: t_qsv.join().unwrap_or(false),
        amf: t_amf.join().unwrap_or(false),
        gpus,
    }
}

impl CheckResult {
    fn ok(msg: impl Into<String>) -> Self {
        Self { ok: true, message: msg.into() }
    }
    fn err(msg: impl Into<String>) -> Self {
        Self { ok: false, message: msg.into() }
    }
}

pub fn run(req: CheckRequest) -> CheckResult {
    match req {
        CheckRequest::WorkDir { path } => check_work_dir(&path),
        CheckRequest::Proxy { url } => check_proxy(&url),
        CheckRequest::Llm { provider, base_url, api_key, model, proxy } => {
            check_llm(&provider, &base_url, &api_key, &model, proxy.as_deref())
        }
        CheckRequest::NotesModels { provider, base_url, api_key, notes_model, review_model, proxy } => {
            check_notes_models(&provider, &base_url, &api_key, &notes_model, &review_model, proxy.as_deref())
        }
        CheckRequest::Qb { url, username, password, proxy } => check_qb(&url, &username, &password, proxy.as_deref()),
        CheckRequest::Secret { name, value, proxy } => check_secret(&name, &value, proxy.as_deref()),
    }
}

pub fn normalize_proxy(raw: &str) -> Result<String, String> {
    let raw = raw.trim();
    let u = url::Url::parse(raw).map_err(|_| "代理地址格式不对（例如 http://127.0.0.1:7890 或 socks5://127.0.0.1:7890）".to_string())?;
    match u.scheme() {
        "http" | "https" | "socks5h" => Ok(raw.to_string()),
        "socks5" => Ok(format!("socks5h://{}", &raw["socks5://".len()..])),
        s => Err(format!("不支持的代理协议：{s}（支持 http://、https://、socks5://）")),
    }
}

fn client(proxy: Option<&str>) -> Result<reqwest::blocking::Client, String> {
    let mut b = reqwest::blocking::Client::builder().timeout(TIMEOUT).user_agent(UA);
    match proxy.map(str::trim).filter(|s| !s.is_empty()) {
        Some(p) => {
            let norm = normalize_proxy(p)?;
            let pr = reqwest::Proxy::all(&norm).map_err(|e| format!("代理配置无效：{e}"))?;
            b = b.proxy(pr);
        }
        None => {
            b = b.no_proxy();
        }
    }
    b.build().map_err(|e| format!("初始化网络客户端失败：{e}"))
}

fn check_proxy(raw: &str) -> CheckResult {
    let raw = raw.trim();
    if raw.is_empty() {
        return CheckResult::err("请先填写代理地址");
    }
    let cli = match client(Some(raw)) {
        Ok(c) => c,
        Err(e) => return CheckResult::err(e),
    };
    let t0 = Instant::now();
    match cli.get("https://cp.cloudflare.com/generate_204").send() {
        Ok(r) if r.status().is_success() || r.status().as_u16() == 204 => {
            CheckResult::ok(format!("代理可用（{}ms）", t0.elapsed().as_millis()))
        }
        Ok(r) => CheckResult::err(format!("代理返回 HTTP {}", r.status().as_u16())),
        Err(e) => CheckResult::err(format!("代理连接失败：{}", short_err(e))),
    }
}

// ---------- 工作目录 ----------

fn check_work_dir(raw: &str) -> CheckResult {
    let raw = raw.trim();
    if raw.is_empty() {
        return CheckResult::err("请先填写工作目录");
    }
    let p = PathBuf::from(raw);
    if !p.is_absolute() {
        return CheckResult::err("请填写完整路径（例如 D:\\encode）");
    }
    let target = if p.exists() {
        if !p.is_dir() {
            return CheckResult::err("该路径是文件而不是文件夹");
        }
        p.clone()
    } else {
        match nearest_existing_dir(&p) {
            Some(anc) => anc,
            None => return CheckResult::err("磁盘或上级目录不存在"),
        }
    };

    let probe = target.join(format!(".encdesk-probe-{}", std::process::id()));
    if let Err(e) = std::fs::write(&probe, b"ok") {
        return CheckResult::err(format!("目录不可写：{e}"));
    }
    let _ = std::fs::remove_file(&probe);

    let exists_note = if p.exists() { "可写" } else { "上级目录可写（保存时自动创建）" };
    match free_space_gb(&target) {
        Some(gb) if gb < 100.0 => CheckResult::ok(format!("{exists_note} · 剩余 {gb:.1} GB（UHD 原盘建议预留 100 GB 以上）")),
        Some(gb) => CheckResult::ok(format!("{exists_note} · 剩余 {gb:.1} GB")),
        None => CheckResult::ok(exists_note),
    }
}

fn nearest_existing_dir(p: &Path) -> Option<PathBuf> {
    let mut cur = p.parent();
    while let Some(d) = cur {
        if d.is_dir() {
            return Some(d.to_path_buf());
        }
        cur = d.parent();
    }
    None
}

#[cfg(windows)]
fn free_space_gb(dir: &Path) -> Option<f64> {
    use std::os::windows::ffi::OsStrExt;
    use windows::core::PCWSTR;
    use windows::Win32::Storage::FileSystem::GetDiskFreeSpaceExW;

    let mut wide: Vec<u16> = dir.as_os_str().encode_wide().collect();
    wide.push(0);
    let mut avail: u64 = 0;
    unsafe {
        GetDiskFreeSpaceExW(PCWSTR(wide.as_ptr()), Some(&mut avail), None, None).ok()?;
    }
    Some(avail as f64 / (1024.0 * 1024.0 * 1024.0))
}

#[cfg(not(windows))]
fn free_space_gb(_dir: &Path) -> Option<f64> {
    None
}

// ---------- LLM ----------

fn default_base_url(provider: &str) -> &'static str {
    match provider {
        "gemini" => "https://generativelanguage.googleapis.com/v1beta/openai",
        "openai" => "https://api.openai.com/v1",
        _ => "https://api.deepseek.com",
    }
}

fn probe_llm(cli: &reqwest::blocking::Client, base: &str, api_key: &str, model: &str) -> Result<u128, String> {
    let url = format!("{}/chat/completions", base.trim_end_matches('/'));
    let body = serde_json::json!({
        "model": model,
        "messages": [{"role": "user", "content": "hi"}],
        "max_tokens": 1,
        "stream": false
    });
    let t0 = Instant::now();
    let resp = cli
        .post(&url)
        .header("Authorization", format!("Bearer {api_key}"))
        .header("Content-Type", "application/json")
        .body(body.to_string())
        .send()
        .map_err(|e| format!("连不上接口：{}", short_err(e)))?;
    let ms = t0.elapsed().as_millis();
    let status = resp.status();
    let text = resp.text().unwrap_or_default();
    if status.is_success() {
        return Ok(ms);
    }
    let detail = extract_error_msg(&text);
    let code = status.as_u16();
    let hint = match code {
        401 => "密钥无效或已过期",
        403 => "无权限访问该接口或模型",
        404 => "接口地址或模型不存在",
        429 => "额度不足或触发限流",
        _ => "请求失败",
    };
    if detail.is_empty() {
        Err(format!("HTTP {code} {hint}"))
    } else {
        Err(format!("HTTP {code} {hint}：{detail}"))
    }
}

fn check_llm(provider: &str, base_url: &str, api_key: &str, model: &str, proxy: Option<&str>) -> CheckResult {
    let key = api_key.trim();
    if key.is_empty() {
        return CheckResult::err("请先填写 API Key");
    }
    let model = model.trim();
    if model.is_empty() {
        return CheckResult::err("请先选择或填写模型名");
    }
    let base = if base_url.trim().is_empty() { default_base_url(provider) } else { base_url.trim() };
    let cli = match client(proxy) {
        Ok(c) => c,
        Err(e) => return CheckResult::err(e),
    };
    match probe_llm(&cli, base, key, model) {
        Ok(ms) => CheckResult::ok(format!("{model} 可用（{ms}ms）")),
        Err(e) => CheckResult::err(e),
    }
}

fn check_notes_models(provider: &str, base_url: &str, api_key: &str, notes_model: &str, review_model: &str, proxy: Option<&str>) -> CheckResult {
    let key = api_key.trim();
    if key.is_empty() {
        return CheckResult::err("请先在上方填写对应服务商的 API Key");
    }
    let n = notes_model.trim();
    let r = review_model.trim();
    if n.is_empty() || r.is_empty() {
        return CheckResult::err("请先选择或填写注释模型与复核模型");
    }
    let base = if base_url.trim().is_empty() { default_base_url(provider) } else { base_url.trim() };
    let cli = match client(proxy) {
        Ok(c) => c,
        Err(e) => return CheckResult::err(e),
    };
    let ms1 = match probe_llm(&cli, base, key, n) {
        Ok(ms) => ms,
        Err(e) => return CheckResult::err(format!("注释模型 {n} 失败：{e}")),
    };
    if r == n {
        return CheckResult::ok(format!("{n} 可用（{ms1}ms）"));
    }
    match probe_llm(&cli, base, key, r) {
        Ok(ms2) => CheckResult::ok(format!("两个模型均可用（{n} {ms1}ms / {r} {ms2}ms）")),
        Err(e) => CheckResult::err(format!("复核模型 {r} 失败：{e}")),
    }
}

pub fn list_models(provider: &str, base_url: &str, api_key: &str, proxy: Option<&str>) -> Result<Vec<String>, String> {
    let key = api_key.trim();
    let custom_base = base_url.trim();
    if key.is_empty() && custom_base.is_empty() {
        return Err("请先填写 API Key".into());
    }
    let base = if custom_base.is_empty() { default_base_url(provider) } else { custom_base };
    let url = format!("{}/models", base.trim_end_matches('/'));
    let cli = client(proxy)?;
    let mut req = cli.get(&url);
    if !key.is_empty() {
        req = req.header("Authorization", format!("Bearer {key}"));
    }
    let resp = req.send().map_err(|e| format!("连不上接口：{}", short_err(e)))?;
    let status = resp.status();
    let text = resp.text().unwrap_or_default();
    if !status.is_success() {
        let detail = extract_error_msg(&text);
        let code = status.as_u16();
        let hint = match code {
            401 => "密钥无效或已过期",
            403 => "无权限拉取模型列表",
            404 => "该接口不支持 /models",
            _ => "拉取模型失败",
        };
        return Err(if detail.is_empty() { format!("HTTP {code} {hint}") } else { format!("HTTP {code} {hint}：{detail}") });
    }
    let models = parse_model_ids(&text)?;
    if models.is_empty() {
        return Err("接口返回的模型列表为空".into());
    }
    Ok(models)
}

fn parse_model_ids(text: &str) -> Result<Vec<String>, String> {
    let js: Value = serde_json::from_str(text).map_err(|_| "模型列表响应不是有效 JSON".to_string())?;
    let mut out: Vec<String> = Vec::new();
    if let Some(arr) = js.get("data").and_then(|v| v.as_array()) {
        for it in arr {
            if let Some(id) = it.get("id").and_then(|v| v.as_str()).map(str::trim).filter(|s| !s.is_empty()) {
                out.push(id.to_string());
            }
        }
    } else if let Some(arr) = js.get("models").and_then(|v| v.as_array()) {
        for it in arr {
            if let Some(name) = it.get("name").and_then(|v| v.as_str()).map(str::trim).filter(|s| !s.is_empty()) {
                out.push(name.strip_prefix("models/").unwrap_or(name).to_string());
            }
        }
    }
    out.sort();
    out.dedup();
    Ok(out)
}

// ---------- qBittorrent ----------

fn check_qb(url: &str, username: &str, password: &str, proxy: Option<&str>) -> CheckResult {
    let base = url.trim().trim_end_matches('/');
    if base.is_empty() {
        return CheckResult::err("请先填写 qBittorrent WebUI 地址");
    }
    if !base.starts_with("http://") && !base.starts_with("https://") {
        return CheckResult::err("地址需要以 http:// 或 https:// 开头");
    }
    let cli = match client(proxy) {
        Ok(c) => c,
        Err(e) => return CheckResult::err(e),
    };
    let form = url::form_urlencoded::Serializer::new(String::new())
        .append_pair("username", username.trim())
        .append_pair("password", password)
        .finish();
    let resp = match cli
        .post(format!("{base}/api/v2/auth/login"))
        .header("Referer", base)
        .header("Content-Type", "application/x-www-form-urlencoded")
        .body(form)
        .send()
    {
        Ok(r) => r,
        Err(e) => return CheckResult::err(format!("连不上 qBittorrent：{}", short_err(e))),
    };
    let st = resp.status().as_u16();
    let cookies: Vec<String> = resp
        .headers()
        .get_all(reqwest::header::SET_COOKIE)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .filter_map(|s| s.split(';').next())
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .collect();
    let body = resp.text().unwrap_or_default();
    if (st != 200 && st != 204) || body.trim() == "Fails." {
        return CheckResult::err(format!("登录失败（HTTP {st}，请检查用户名或密码）"));
    }
    let mut ver_req = cli.get(format!("{base}/api/v2/app/version")).header("Referer", base);
    if !cookies.is_empty() {
        ver_req = ver_req.header("Cookie", cookies.join("; "));
    }
    match ver_req.send() {
        Ok(r) if r.status().is_success() => {
            let ver = r.text().unwrap_or_default().trim().to_string();
            if ver.is_empty() {
                CheckResult::ok("连接成功")
            } else {
                CheckResult::ok(format!("连接成功 · qBittorrent {ver}"))
            }
        }
        Ok(r) => CheckResult::err(format!("登录成功但读取版本失败（HTTP {}）", r.status().as_u16())),
        Err(e) => CheckResult::err(format!("读取版本失败：{}", short_err(e))),
    }
}

// ---------- 其他密钥 ----------

fn check_secret(name: &str, value: &str, proxy: Option<&str>) -> CheckResult {
    let v = value.trim();
    if v.is_empty() {
        return CheckResult::err("请先填写密钥");
    }
    match name {
        "TMDB_API_KEY" => check_tmdb(v, proxy),
        "ASSRT_TOKEN" => check_assrt(v, proxy),
        "COLA_API_KEY" => check_cola_key(v, proxy),
        "COLA_PASSKEY" => check_cola_passkey(v),
        _ => CheckResult::err("该密钥不支持在线测试"),
    }
}

fn check_tmdb(key: &str, proxy: Option<&str>) -> CheckResult {
    let cli = match client(proxy) {
        Ok(c) => c,
        Err(e) => return CheckResult::err(e),
    };
    let mut u = url::Url::parse("https://api.themoviedb.org/3/configuration").unwrap();
    u.query_pairs_mut().append_pair("api_key", key);
    let t0 = Instant::now();
    match cli.get(u).send() {
        Ok(r) if r.status().is_success() => CheckResult::ok(format!("TMDB 密钥有效（{}ms）", t0.elapsed().as_millis())),
        Ok(r) if r.status().as_u16() == 401 => CheckResult::err("HTTP 401 密钥无效"),
        Ok(r) => CheckResult::err(format!("TMDB 返回 HTTP {}", r.status().as_u16())),
        Err(e) => CheckResult::err(format!("连不上 TMDB：{}", short_err(e))),
    }
}

fn check_assrt(token: &str, proxy: Option<&str>) -> CheckResult {
    let cli = match client(proxy) {
        Ok(c) => c,
        Err(e) => return CheckResult::err(e),
    };
    let t0 = Instant::now();
    let resp = match cli
        .get("https://api.assrt.net/v1/user/quota")
        .header("Authorization", format!("Bearer {token}"))
        .send()
    {
        Ok(r) => r,
        Err(e) => return CheckResult::err(format!("连不上射手网：{}", short_err(e))),
    };
    let st = resp.status().as_u16();
    let text = resp.text().unwrap_or_default();
    if st == 200 {
        if let Ok(js) = serde_json::from_str::<Value>(&text) {
            let status = js.get("status").and_then(|v| v.as_i64()).unwrap_or(-1);
            if status == 0 {
                let quota = js.pointer("/user/quota").and_then(|v| v.as_i64());
                return match quota {
                    Some(q) => CheckResult::ok(format!("Token 有效 · 剩余额度 {q}/分钟（{}ms）", t0.elapsed().as_millis())),
                    None => CheckResult::ok(format!("Token 有效（{}ms）", t0.elapsed().as_millis())),
                };
            }
            let errmsg = js.get("errmsg").and_then(|v| v.as_str()).unwrap_or("校验失败");
            return CheckResult::err(format!("射手网 status {status}：{errmsg}"));
        }
    }
    if st == 429 || st == 493 {
        return CheckResult::err(format!("HTTP {st} 触发限流，请稍后再试"));
    }
    CheckResult::err(format!("射手网返回 HTTP {st}"))
}

fn classify_cola_response(status: u16, body: &str, ms: u128) -> CheckResult {
    let code = serde_json::from_str::<Value>(body)
        .ok()
        .and_then(|v| v.pointer("/error/code").and_then(|c| c.as_str()).map(str::to_string))
        .unwrap_or_default();
    let msg = extract_error_msg(body);
    match code.as_str() {
        "authentication_required" | "invalid_credentials" => {
            return CheckResult::err("密钥无效或未生效");
        }
        "api_key_scope_denied" => {
            return CheckResult::err("密钥有效，但缺少发布权限（请在站点勾选 torrent.upload 权限）");
        }
        "permission_denied" | "password_change_required" => {
            return CheckResult::err(if msg.is_empty() { format!("账号权限不足（{code}）") } else { msg });
        }
        "not_found" | "invalid_request" => {
            return CheckResult::ok(format!("鉴权通过 · 具备自动化发布权限（{ms}ms）"));
        }
        _ => {}
    }
    match status {
        200 | 404 => CheckResult::ok(format!("鉴权通过 · 具备自动化发布权限（{ms}ms）")),
        401 => CheckResult::err("HTTP 401 密钥无效"),
        403 => CheckResult::err("HTTP 403 缺少发布权限（请检查 torrent.upload 权限）"),
        429 => CheckResult::err("HTTP 429 请求过于频繁，请稍后再试"),
        _ => CheckResult::err(if msg.is_empty() { format!("站点返回 HTTP {status}") } else { format!("HTTP {status}：{msg}") }),
    }
}

fn check_cola_key(key: &str, proxy: Option<&str>) -> CheckResult {
    let cli = match client(proxy) {
        Ok(c) => c,
        Err(e) => return CheckResult::err(e),
    };
    let t0 = Instant::now();
    // 按 colapt.com/api-docs 规范：只带 X-API-Key，不带 Cookie / Authorization / Origin；ID 须为正整数才能命中路由
    match cli
        .get("https://www.colapt.com/api/v1/automation/torrents/999999999")
        .header("X-API-Key", key)
        .send()
    {
        Ok(r) => {
            let st = r.status().as_u16();
            let text = r.text().unwrap_or_default();
            classify_cola_response(st, &text, t0.elapsed().as_millis())
        }
        Err(e) => CheckResult::err(format!("连不上可乐站点：{}", short_err(e))),
    }
}

fn check_cola_passkey(passkey: &str) -> CheckResult {
    if passkey.chars().any(char::is_whitespace) {
        return CheckResult::err("Passkey 不能包含空格或换行");
    }
    if passkey.len() < 16 || !passkey.chars().all(|c| c.is_ascii_alphanumeric()) {
        return CheckResult::err("Passkey 格式看起来不对（通常为 32 位十六进制字符）");
    }
    CheckResult::ok("格式正确（不向 Tracker 发探测请求）")
}

// ---------- 辅助 ----------

fn extract_error_msg(text: &str) -> String {
    let Ok(js) = serde_json::from_str::<Value>(text) else {
        return String::new();
    };
    let s = js
        .pointer("/error/message")
        .or_else(|| js.get("message"))
        .or_else(|| js.get("errmsg"))
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .trim();
    s.chars().take(120).collect()
}

fn short_err(e: reqwest::Error) -> String {
    if e.is_timeout() {
        "连接超时".into()
    } else if e.is_connect() {
        "无法建立连接".into()
    } else {
        e.without_url().to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn work_dir_validation() {
        assert!(!check_work_dir("").ok);
        assert!(!check_work_dir("relative/path").ok);
        let tmp = std::env::temp_dir();
        assert!(check_work_dir(&tmp.to_string_lossy()).ok);
    }

    #[test]
    fn passkey_validation() {
        assert!(!check_cola_passkey("short").ok);
        assert!(!check_cola_passkey("abcd ef0123456789abcd").ok);
        assert!(check_cola_passkey("0123456789abcdef0123456789abcdef").ok);
    }

    #[test]
    fn cola_error_classification() {
        assert!(!classify_cola_response(401, r#"{"error":{"code":"authentication_required","message":"Sign in"}}"#, 10).ok);
        let scope = classify_cola_response(403, r#"{"error":{"code":"api_key_scope_denied","message":"denied"}}"#, 10);
        assert!(!scope.ok && scope.message.contains("torrent.upload"));
        assert!(classify_cola_response(404, r#"{"error":{"code":"not_found","message":"not found"}}"#, 10).ok);
    }

    #[test]
    fn parses_openai_and_gemini_model_lists() {
        let oa = parse_model_ids(r#"{"data":[{"id":"deepseek-reasoner"},{"id":"deepseek-chat"},{"id":"deepseek-chat"}]}"#).unwrap();
        assert_eq!(oa, vec!["deepseek-chat", "deepseek-reasoner"]);
        let gm = parse_model_ids(r#"{"models":[{"name":"models/gemini-2.5-pro"},{"name":"models/gemini-2.5-flash"}]}"#).unwrap();
        assert_eq!(gm, vec!["gemini-2.5-flash", "gemini-2.5-pro"]);
    }
}
