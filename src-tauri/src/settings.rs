//! 设置（不含密钥）：%APPDATA%\com.reelcore.encdesk\settings.json。密钥在 secrets.rs（凭据管理器）。

use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

fn default_true() -> bool {
    true
}

fn default_zoom() -> f64 {
    1.0
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct ProxyServices {
    pub llm: bool,
    pub tmdb: bool,
    pub assrt: bool,
    pub cola: bool,
    pub qb: bool,
    pub img: bool,
    pub github: bool,
    pub plugins: bool,
}

fn default_one() -> u8 {
    1
}
fn default_min_free() -> u32 {
    120
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct EncodeSettings {
    /// 默认编码引擎：cpu | nvenc | qsv | amf
    pub backend: String,
    /// 硬件编码速度/质量档位：quality | balanced | fast
    pub hw_preset: String,
    /// 硬编遇到杜比视界原盘时自动回退 CPU x265
    #[serde(default = "default_true")]
    pub dv_fallback_cpu: bool,
    /// 4K 原盘默认输出：2160p | 1080p
    pub uhd_default: String,
    /// 1080p 软编默认编码：x264 | x265
    pub fhd_cpu_codec: String,
    /// 码率区间倾向：compact | standard | high
    pub bitrate_profile: String,
    /// 画质门禁：不达标自动降 CRF/CQ 重压
    pub quality_enforce: bool,
    /// 去色带（VapourSynth + f3kdb，仅 CPU x265）
    pub deband: bool,
    /// 并行槽位：磁盘 IO / CPU（音频+字幕+软编）/ GPU 硬编，以及 work 盘最小预留空间（GiB）
    #[serde(default = "default_one")]
    pub slots_io: u8,
    #[serde(default = "default_one")]
    pub slots_cpu: u8,
    #[serde(default = "default_one")]
    pub slots_gpu: u8,
    #[serde(default = "default_min_free")]
    pub min_work_free_gib: u32,
}

impl Default for EncodeSettings {
    fn default() -> Self {
        Self {
            backend: "cpu".into(),
            hw_preset: "quality".into(),
            dv_fallback_cpu: true,
            uhd_default: "2160p".into(),
            fhd_cpu_codec: "x264".into(),
            bitrate_profile: "standard".into(),
            quality_enforce: false,
            deband: false,
            slots_io: 1,
            slots_cpu: 1,
            slots_gpu: 1,
            min_work_free_gib: 120,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    /// 工作目录：下面放 work（任务）、release（成品和发布包）、discs（下载的原盘）、_subs（外部字幕）
    pub work_dir: String,
    /// 代理地址（如 http://127.0.0.1:7890 或 socks5://127.0.0.1:7890）；留空表示全部直连
    pub proxy_url: String,
    /// 哪些服务走代理
    pub proxy_services: ProxyServices,
    /// 编码与硬件加速设置
    pub encode: EncodeSettings,
    /// 字幕翻译 / 注释用哪家 LLM：deepseek / gemini / openai（encode 的 [deepseek] provider）
    pub llm_provider: String,
    /// 留空用 encode 的默认值
    pub llm_base_url: String,
    pub llm_model: String,
    /// 注释模型与注释复核模型默认跟随翻译模型
    #[serde(default = "default_true")]
    pub llm_notes_follow: bool,
    pub llm_notes_model: String,
    pub llm_review_model: String,
    /// qBittorrent WebUI 地址与用户名（明文存 settings.json；密码仍在凭据管理器 QB_PASSWORD）
    pub qb_url: String,
    pub qb_username: String,
    /// 窗口缩放比例（0.5–2.0），刷新与重启后保持
    #[serde(default = "default_zoom")]
    pub zoom: f64,
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            work_dir: String::new(),
            proxy_url: String::new(),
            proxy_services: ProxyServices::default(),
            encode: EncodeSettings::default(),
            llm_provider: "deepseek".into(),
            llm_base_url: String::new(),
            llm_model: String::new(),
            llm_notes_follow: true,
            llm_notes_model: String::new(),
            llm_review_model: String::new(),
            qb_url: String::new(),
            qb_username: String::new(),
            zoom: 1.0,
        }
    }
}

impl Settings {
    pub fn load(dir: &Path) -> Settings {
        std::fs::read_to_string(dir.join("settings.json"))
            .ok()
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_default()
    }

    pub fn save(&self, dir: &Path) -> anyhow::Result<()> {
        std::fs::create_dir_all(dir)?;
        let tmp = dir.join("settings.json.tmp");
        std::fs::write(&tmp, serde_json::to_vec_pretty(self)?)?;
        std::fs::rename(tmp, dir.join("settings.json"))?;
        Ok(())
    }

    pub fn configured(&self) -> bool {
        !self.work_dir.trim().is_empty()
    }

    pub fn work(&self) -> PathBuf {
        PathBuf::from(self.work_dir.trim())
    }

    pub fn validate(&self) -> Result<(), String> {
        let w = self.work();
        if !w.is_absolute() {
            return Err("工作目录要写完整路径（例如 D:\\encode）".into());
        }
        if !["deepseek", "gemini", "openai"].contains(&self.llm_provider.as_str()) {
            return Err(format!("不认识的 LLM：{}", self.llm_provider));
        }
        if !["cpu", "nvenc", "qsv", "amf"].contains(&self.encode.backend.as_str()) {
            return Err(format!("不认识的编码引擎：{}", self.encode.backend));
        }
        if !["quality", "balanced", "fast"].contains(&self.encode.hw_preset.as_str()) {
            return Err(format!("不认识的编码档位：{}", self.encode.hw_preset));
        }
        if !["2160p", "1080p"].contains(&self.encode.uhd_default.as_str()) {
            return Err(format!("不认识的 4K 默认输出：{}", self.encode.uhd_default));
        }
        if !["x264", "x265"].contains(&self.encode.fhd_cpu_codec.as_str()) {
            return Err(format!("不认识的 1080p 软编格式：{}", self.encode.fhd_cpu_codec));
        }
        if !["compact", "standard", "high"].contains(&self.encode.bitrate_profile.as_str()) {
            return Err(format!("不认识的码率倾向：{}", self.encode.bitrate_profile));
        }
        let pu = self.proxy_url.trim();
        if !pu.is_empty() {
            match url::Url::parse(pu) {
                Ok(u) if matches!(u.scheme(), "http" | "https" | "socks5" | "socks5h") && u.host_str().is_some() => {}
                _ => return Err("代理地址格式不对（例如 http://127.0.0.1:7890 或 socks5://127.0.0.1:7890）".into()),
            }
        }
        Ok(())
    }
}
