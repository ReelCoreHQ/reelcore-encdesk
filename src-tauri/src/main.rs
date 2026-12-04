// 可乐压制（Windows 桌面版）：外壳 = 窗口 + 设置 + 插件；压制本身是自带的 encode（backend.rs）。
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod backend;
mod check;
mod plugins;
mod proxy;
mod secrets;
mod settings;

use backend::{Backend, JobObject, Runtime, Status};
use settings::Settings;
use std::path::PathBuf;
use std::sync::Mutex;
use std::time::Duration;
use tauri::menu::{MenuBuilder, MenuItemBuilder, SubmenuBuilder};
use tauri::{AppHandle, Emitter, Manager, WebviewUrl, WebviewWindowBuilder};

struct App {
    data: PathBuf,
    home: Mutex<Option<url::Url>>,          // 主窗口自己的加载页（tauri 本地地址，各平台不同，启动时记下）
    runtime: Runtime,
    manifest: PathBuf,
    job: JobObject,
    backend: Mutex<Option<Backend>>,
    status: Mutex<Status>,
}

fn set_status(app: &AppHandle, st: Status) {
    let a = app.state::<App>();
    *a.status.lock().unwrap() = st.clone();
    let _ = app.emit("backend-status", st);
}

/// （重）启动后台：停掉旧的，起新的，通了就把主窗口带到网页。放在线程里跑。
fn restart(app: &AppHandle) {
    let app = app.clone();
    std::thread::spawn(move || {
        let a = app.state::<App>();
        if let Some(mut old) = a.backend.lock().unwrap().take() {
            old.stop();
        }
        let st = Settings::load(&a.data);
        if !st.configured() {
            set_status(&app, Status::Unconfigured);
            open_settings(&app);
            return;
        }
        set_status(&app, Status::Starting);
        if let (Some(w), Some(home)) = (app.get_webview_window("main"), a.home.lock().unwrap().clone()) {
            if w.url().map(|u| u.host_str() == Some("127.0.0.1")).unwrap_or(false) {
                let _ = w.navigate(home);
            }
        }
        match backend::start(&a.runtime, &a.data, &st, &a.job) {
            Ok(mut b) => match backend::wait_ready(&mut b, Duration::from_secs(90)) {
                Ok(()) => {
                    let url = b.url();
                    *a.backend.lock().unwrap() = Some(b);
                    set_status(&app, Status::Running { url: url.clone() });
                    if let Some(w) = app.get_webview_window("main") {
                        let _ = w.navigate(url.parse().unwrap());
                    }
                }
                Err(msg) => {
                    b.stop();
                    set_status(&app, Status::Failed { message: msg, log: backend::log_tail(&a.data, 40) });
                }
            },
            Err(e) => set_status(&app, Status::Failed { message: e.to_string(), log: backend::log_tail(&a.data, 40) }),
        }
    });
}

fn open_settings(app: &AppHandle) {
    if let Some(w) = app.get_webview_window("settings") {
        let _ = w.set_focus();
        return;
    }
    let _ = WebviewWindowBuilder::new(app, "settings", WebviewUrl::App("settings.html".into()))
        .title("设置 · 可乐压制")
        .inner_size(760.0, 820.0)
        .zoom_hotkeys_enabled(true)
        .build();
}

fn open_plugins(app: &AppHandle) {
    if let Some(w) = app.get_webview_window("plugins") {
        let _ = w.set_focus();
        return;
    }
    let _ = WebviewWindowBuilder::new(app, "plugins", WebviewUrl::App("plugins.html".into()))
        .title("插件 · 可乐压制")
        .inner_size(680.0, 520.0)
        .zoom_hotkeys_enabled(true)
        .build();
}

fn open_encode(app: &AppHandle) {
    if let Some(w) = app.get_webview_window("encode") {
        let _ = w.set_focus();
        return;
    }
    let _ = WebviewWindowBuilder::new(app, "encode", WebviewUrl::App("encode.html".into()))
        .title("编码 · 可乐压制")
        .inner_size(720.0, 680.0)
        .zoom_hotkeys_enabled(true)
        .build();
}

// ---------- 给本地页面（加载页、编码页、设置页、插件页）调的命令 ----------

#[tauri::command]
fn show_encode(app: AppHandle) {
    open_encode(&app);
}

#[tauri::command]
fn show_settings(app: AppHandle) {
    open_settings(&app);
}

#[tauri::command]
fn show_plugins(app: AppHandle) {
    open_plugins(&app);
}

#[tauri::command]
fn backend_status(app: AppHandle) -> Status {
    app.state::<App>().status.lock().unwrap().clone()
}

#[tauri::command]
fn restart_backend(app: AppHandle) {
    restart(&app);
}

#[tauri::command]
fn get_settings(app: AppHandle) -> Settings {
    Settings::load(&app.state::<App>().data)
}

#[tauri::command]
fn save_settings(app: AppHandle, settings: Settings) -> Result<(), String> {
    settings.validate()?;
    settings.save(&app.state::<App>().data).map_err(|e| e.to_string())?;
    restart(&app);
    Ok(())
}

#[tauri::command]
fn secrets_list() -> Vec<secrets::Entry> {
    secrets::list()
}

#[tauri::command]
fn set_secret(name: String, value: String) -> Result<(), String> {
    secrets::set(&name, &value)
}

#[tauri::command]
async fn test_setting(req: check::CheckRequest) -> Result<check::CheckResult, String> {
    tauri::async_runtime::spawn_blocking(move || check::run(req))
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command]
async fn list_llm_models(provider: String, base_url: String, api_key: String, proxy: Option<String>) -> Result<Vec<String>, String> {
    tauri::async_runtime::spawn_blocking(move || check::list_models(&provider, &base_url, &api_key, proxy.as_deref()))
        .await
        .map_err(|e| e.to_string())?
}

#[tauri::command]
async fn detect_hw_encoders(app: AppHandle) -> Result<check::HwProbe, String> {
    let root = app.state::<App>().runtime.root.clone();
    tauri::async_runtime::spawn_blocking(move || check::detect_hw(&Runtime { root }))
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command]
fn plugins_list(app: AppHandle) -> Result<Vec<plugins::Info>, String> {
    let a = app.state::<App>();
    plugins::list(&a.data, &a.manifest).map_err(|e| e.to_string())
}

#[derive(Clone, serde::Serialize)]
struct Progress {
    name: String,
    done: u64,
    total: u64,
    stage: String,
}

#[tauri::command]
async fn plugin_install(app: AppHandle, name: String) -> Result<(), String> {
    let a = app.state::<App>();
    let p = plugins::manifest(&a.manifest)
        .map_err(|e| e.to_string())?
        .into_iter()
        .find(|p| p.name == name)
        .ok_or("没有这个插件")?;
    let data = a.data.clone();
    let h = app.clone();
    tauri::async_runtime::spawn_blocking(move || {
        let emit = |done, total, stage: &str| {
            let _ = h.emit("plugin-progress", Progress { name: name.clone(), done, total, stage: stage.into() });
        };
        // 先停后台：插件目录里的文件可能正被 worker 占着（Windows 删不掉在用的文件）
        if let Some(mut b) = h.state::<App>().backend.lock().unwrap().take() {
            b.stop();
        }
        let st = Settings::load(&data);
        let pxy = if st.proxy_services.github && !st.proxy_url.trim().is_empty() {
            Some(st.proxy_url.clone())
        } else {
            None
        };
        plugins::install(&data, &p, pxy.as_deref(), &emit)
    })
    .await
    .map_err(|e| e.to_string())?
    .map_err(|e| e.to_string())?;
    restart(&app);
    Ok(())
}

#[tauri::command]
fn plugin_remove(app: AppHandle, name: String) -> Result<(), String> {
    let a = app.state::<App>();
    if let Some(mut b) = a.backend.lock().unwrap().take() {
        b.stop();
    }
    let r = plugins::remove(&a.data, &name).map_err(|e| e.to_string());
    restart(&app);
    r
}

#[tauri::command]
fn open_dir(app: AppHandle, which: String) -> Result<(), String> {
    use tauri_plugin_opener::OpenerExt;
    let a = app.state::<App>();
    let dir = match which.as_str() {
        "logs" => a.data.join("logs"),
        "work" => Settings::load(&a.data).work(),
        _ => return Err("不认识的目录".into()),
    };
    app.opener().open_path(dir.to_string_lossy(), None::<&str>).map_err(|e| e.to_string())
}

fn main() {
    tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_opener::init())
        .setup(|app| {
            let data = backend::clean_path(&app.path().app_data_dir()?);
            std::fs::create_dir_all(&data)?;
            let res = backend::clean_path(&app.path().resource_dir()?);
            let home = app.get_webview_window("main").and_then(|w| w.url().ok());
            app.manage(App {
                data,
                home: Mutex::new(home),
                runtime: Runtime { root: res.join("runtime") },
                manifest: res.join("plugins.json"),
                job: JobObject::new(),
                backend: Mutex::new(None),
                status: Mutex::new(Status::Starting),
            });

            let menu = MenuBuilder::new(app)
                .item(&SubmenuBuilder::new(app, "可乐压制")
                    .item(&MenuItemBuilder::with_id("home", "回到任务列表").build(app)?)
                    .separator()
                    .item(&MenuItemBuilder::with_id("work", "打开工作目录").build(app)?)
                    .item(&MenuItemBuilder::with_id("logs", "打开日志目录").build(app)?)
                    .item(&MenuItemBuilder::with_id("restart", "重启后台").build(app)?)
                    .separator()
                    .quit()
                    .build()?)
                .item(&MenuItemBuilder::with_id("encode", "编码").build(app)?)
                .item(&MenuItemBuilder::with_id("settings", "设置").build(app)?)
                .item(&MenuItemBuilder::with_id("plugins", "插件").build(app)?)
                .build()?;
            app.set_menu(menu)?;
            app.on_menu_event(|app, ev| match ev.id().as_ref() {
                "encode" => open_encode(app),
                "settings" => open_settings(app),
                "plugins" => open_plugins(app),
                "restart" => restart(app),
                "home" => {
                    if let (Some(w), Status::Running { url }) =
                        (app.get_webview_window("main"), app.state::<App>().status.lock().unwrap().clone())
                    {
                        let _ = w.navigate(url.parse().unwrap());
                    }
                }
                which @ ("work" | "logs") => {
                    let _ = open_dir(app.clone(), which.to_string());
                }
                _ => {}
            });
            restart(app.handle());
            Ok(())
        })
        .on_window_event(|w, ev| {
            // 关主窗口 = 退出（后台和正在压的步骤一起结束；下次打开从这一步接着做）
            if let tauri::WindowEvent::Destroyed = ev {
                if w.label() == "main" {
                    if let Some(mut b) = w.app_handle().state::<App>().backend.lock().unwrap().take() {
                        b.stop();
                    }
                    w.app_handle().exit(0);
                }
            }
        })
        .invoke_handler(tauri::generate_handler![
            backend_status,
            show_encode,
            show_settings,
            show_plugins,
            restart_backend,
            get_settings,
            save_settings,
            secrets_list,
            set_secret,
            test_setting,
            list_llm_models,
            detect_hw_encoders,
            plugins_list,
            plugin_install,
            plugin_remove,
            open_dir
        ])
        .run(tauri::generate_context!())
        .expect("启动失败");
}
