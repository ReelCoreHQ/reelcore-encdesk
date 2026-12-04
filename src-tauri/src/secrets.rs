//! 密钥：Windows 凭据管理器（keyring），服务名 reelcore-encdesk。只认下面列出的名字；
//! 不写文件、不写日志，启动后台时作为环境变量交出去。

use serde::Serialize;

const SERVICE: &str = "reelcore-encdesk";

pub struct Spec {
    pub name: &'static str,
    pub label: &'static str,
    pub hint: &'static str,
    pub required: bool,
    pub group: &'static str,
}

pub const SPECS: &[Spec] = &[
    Spec { name: "TMDB_API_KEY", label: "TMDB API Key", hint: "认片、片名、海报", required: true, group: "基础" },
    Spec { name: "ASSRT_TOKEN", label: "射手网 assrt.net Token", hint: "非必填：找字幕组中英字幕", required: false, group: "字幕" },
    Spec { name: "DEEPSEEK_API_KEY", label: "DeepSeek API Key", hint: "", required: false, group: "字幕" },
    Spec { name: "GEMINI_API_KEY", label: "Gemini API Key", hint: "", required: false, group: "字幕" },
    Spec { name: "OPENAI_API_KEY", label: "OpenAI 兼容 API Key", hint: "", required: false, group: "字幕" },
    Spec { name: "COLA_API_KEY", label: "可乐 自动化 API Key", hint: "非必填：发布到可乐站点用", required: false, group: "发布" },
    Spec { name: "COLA_PASSKEY", label: "可乐 Passkey", hint: "非必填：发布后做种用", required: false, group: "发布" },
    Spec { name: "IMGBB_API_KEY", label: "ImgBB API Key", hint: "非必填：截图图床（留空则走备选图床）", required: false, group: "发布" },
    Spec { name: "QB_PASSWORD", label: "qBittorrent 密码", hint: "", required: false, group: "下载与做种" },
];

fn known(name: &str) -> bool {
    SPECS.iter().any(|s| s.name == name)
}

fn entry(name: &str) -> keyring::Result<keyring::Entry> {
    keyring::Entry::new(SERVICE, name)
}

pub fn get(name: &str) -> Option<String> {
    entry(name).ok()?.get_password().ok().filter(|v| !v.is_empty())
}

pub fn set(name: &str, value: &str) -> Result<(), String> {
    if !known(name) {
        return Err(format!("不认识的密钥 {name}"));
    }
    let e = entry(name).map_err(|e| e.to_string())?;
    let v = value.trim();
    if v.is_empty() {
        match e.delete_credential() {
            Ok(()) | Err(keyring::Error::NoEntry) => Ok(()),
            Err(err) => Err(err.to_string()),
        }
    } else {
        e.set_password(v).map_err(|e| e.to_string())
    }
}

#[derive(Serialize)]
pub struct Entry {
    pub name: &'static str,
    pub label: &'static str,
    pub hint: &'static str,
    pub required: bool,
    pub group: &'static str,
    pub value: String,
}

pub fn list() -> Vec<Entry> {
    SPECS
        .iter()
        .map(|s| Entry {
            name: s.name,
            label: s.label,
            hint: s.hint,
            required: s.required,
            group: s.group,
            value: get(s.name).unwrap_or_default(),
        })
        .collect()
}

/// 启动后台用：所有已填的密钥（名字, 值）
pub fn all() -> Vec<(&'static str, String)> {
    SPECS.iter().filter_map(|s| get(s.name).map(|v| (s.name, v))).collect()
}
