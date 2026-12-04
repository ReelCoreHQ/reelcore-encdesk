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
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tauri::menu::{MenuBuilder, MenuItemBuilder, SubmenuBuilder};
use tauri::webview::PageLoadEvent;
use tauri::{AppHandle, Emitter, Manager, WebviewUrl, WebviewWindow, WebviewWindowBuilder};

struct App {
    data: PathBuf,
    home: Mutex<Option<url::Url>>,          // 主窗口自己的加载页（tauri 本地地址，各平台不同，启动时记下）
    runtime: Runtime,
    manifest: PathBuf,
    job: JobObject,
    backend: Mutex<Option<Backend>>,
    status: Mutex<Status>,
    zoom: Mutex<f64>,
    navigating: AtomicBool,
    return_hash: Mutex<Option<String>>,
    plugin_cancel: Arc<plugins::CancelHandle>,
    plugin_busy: Arc<AtomicBool>,
}

struct BusyGuard(Arc<AtomicBool>);
impl Drop for BusyGuard {
    fn drop(&mut self) {
        self.0.store(false, Ordering::SeqCst);
    }
}

fn clamp_zoom(z: f64) -> f64 {
    if !z.is_finite() {
        return 1.0;
    }
    (z.clamp(0.5, 2.0) * 100.0).round() / 100.0
}

fn save_zoom(app: &AppHandle, z: f64) {
    let z = clamp_zoom(z);
    let a = app.state::<App>();
    {
        let mut cur = a.zoom.lock().unwrap();
        if (*cur - z).abs() < 0.005 {
            return;
        }
        *cur = z;
    }
    let mut st = Settings::load(&a.data);
    st.zoom = z;
    let _ = st.save(&a.data);
}

fn set_all_zoom(app: &AppHandle, z: f64) {
    let z = clamp_zoom(z);
    save_zoom(app, z);
    for wv in app.webview_windows().values() {
        let _ = wv.set_zoom(z);
    }
}

#[cfg(windows)]
fn attach_zoom_listener(w: &WebviewWindow) {
    let app = w.app_handle().clone();
    let _ = w.with_webview(move |wv| {
        let ctrl = wv.controller();
        let app_cb = app.clone();
        let handler = webview2_com::ZoomFactorChangedEventHandler::create(Box::new(move |sender, _| {
            if app_cb.state::<App>().navigating.load(Ordering::Relaxed) {
                return Ok(());
            }
            if let Some(c) = sender {
                let mut z = 1.0_f64;
                if unsafe { c.ZoomFactor(&mut z) }.is_ok() {
                    save_zoom(&app_cb, z);
                }
            }
            Ok(())
        }));
        let mut token = 0_i64;
        let _ = unsafe { ctrl.add_ZoomFactorChanged(&handler, &mut token) };
    });
}

#[cfg(not(windows))]
fn attach_zoom_listener(_w: &WebviewWindow) {}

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
            if let Ok(cur) = w.url() {
                if cur.host_str() == Some("127.0.0.1") {
                    if let Some(frag) = cur.fragment() {
                        if !frag.is_empty() {
                            *a.return_hash.lock().unwrap() = Some(frag.to_string());
                        }
                    }
                    let _ = w.navigate(home);
                }
            }
        }
        match backend::start(&a.runtime, &a.data, &st, &a.job) {
            Ok(mut b) => match backend::wait_ready(&mut b, Duration::from_secs(90)) {
                Ok(()) => {
                    let hash = a.return_hash.lock().unwrap().take();
                    let url = match hash.as_deref() {
                        Some(h) if !h.is_empty() => format!("{}#{h}", b.url()),
                        _ => b.url(),
                    };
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
    if let Ok(w) = WebviewWindowBuilder::new(app, "settings", WebviewUrl::App("settings.html".into()))
        .title("设置 · 可乐压制")
        .inner_size(760.0, 820.0)
        .zoom_hotkeys_enabled(true)
        .build()
    {
        attach_zoom_listener(&w);
    }
}

fn open_plugins(app: &AppHandle) {
    if let Some(w) = app.get_webview_window("plugins") {
        let _ = w.set_focus();
        return;
    }
    if let Ok(w) = WebviewWindowBuilder::new(app, "plugins", WebviewUrl::App("plugins.html".into()))
        .title("插件 · 可乐压制")
        .inner_size(680.0, 520.0)
        .zoom_hotkeys_enabled(true)
        .build()
    {
        attach_zoom_listener(&w);
    }
}

fn open_encode(app: &AppHandle) {
    if let Some(w) = app.get_webview_window("encode") {
        let _ = w.set_focus();
        return;
    }
    if let Ok(w) = WebviewWindowBuilder::new(app, "encode", WebviewUrl::App("encode.html".into()))
        .title("编码 · 可乐压制")
        .inner_size(720.0, 680.0)
        .zoom_hotkeys_enabled(true)
        .build()
    {
        attach_zoom_listener(&w);
    }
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
fn plugin_cancel(app: AppHandle) {
    app.state::<App>().plugin_cancel.cancel();
}

#[tauri::command]
async fn plugin_install(app: AppHandle, name: String) -> Result<(), String> {
    let a = app.state::<App>();
    if a.plugin_busy.compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst).is_err() {
        return Err("已有插件正在后台安装，请等待完成或先取消后再试".into());
    }
    let _guard = BusyGuard(a.plugin_busy.clone());
    let manifest_path = a.manifest.clone();
    let p = plugins::manifest(&manifest_path)
        .map_err(|e| e.to_string())?
        .into_iter()
        .find(|p| p.name == name)
        .ok_or("没有这个插件")?;
    let data = a.data.clone();
    let rt_root = a.runtime.root.clone();
    let cancel = a.plugin_cancel.clone();
    let h = app.clone();
    tauri::async_runtime::spawn_blocking(move || {
        let emit = |done, total, stage: &str| {
            let _ = h.emit("plugin-progress", Progress { name: name.clone(), done, total, stage: stage.into() });
        };
        let stop_bg = || {
            if let Some(mut b) = h.state::<App>().backend.lock().unwrap().take() {
                b.stop();
            }
        };
        let st = Settings::load(&data);
        let pxy = if st.proxy_services.plugins && !st.proxy_url.trim().is_empty() {
            Some(st.proxy_url.clone())
        } else {
            None
        };
        plugins::install(&data, &Runtime { root: rt_root }, &manifest_path, &p, pxy.as_deref(), &cancel, &stop_bg, &emit)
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
    if a.plugin_busy.compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst).is_err() {
        return Err("已有插件正在后台安装，请等待完成或先取消后再试".into());
    }
    let _guard = BusyGuard(a.plugin_busy.clone());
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
            let init_zoom = clamp_zoom(Settings::load(&data).zoom);
            app.manage(App {
                data,
                home: Mutex::new(home),
                runtime: Runtime { root: res.join("runtime") },
                manifest: res.join("plugins.json"),
                job: JobObject::new(),
                backend: Mutex::new(None),
                status: Mutex::new(Status::Starting),
                zoom: Mutex::new(init_zoom),
                navigating: AtomicBool::new(false),
                return_hash: Mutex::new(None),
                plugin_cancel: Arc::new(plugins::CancelHandle::default()),
                plugin_busy: Arc::new(AtomicBool::new(false)),
            });
            if let Some(w) = app.get_webview_window("main") {
                let _ = w.set_zoom(init_zoom);
                attach_zoom_listener(&w);
            }

            let menu = MenuBuilder::new(app)
                .item(&SubmenuBuilder::new(app, "可乐压制")
                    .item(&MenuItemBuilder::with_id("home", "回到任务列表").build(app)?)
                    .separator()
                    .item(&MenuItemBuilder::with_id("zoom_in", "放大").accelerator("CmdOrCtrl+=").build(app)?)
                    .item(&MenuItemBuilder::with_id("zoom_out", "缩小").accelerator("CmdOrCtrl+-").build(app)?)
                    .item(&MenuItemBuilder::with_id("zoom_reset", "重置缩放 (100%)").accelerator("CmdOrCtrl+0").build(app)?)
                    .separator()
                    .item(&MenuItemBuilder::with_id("work", "打开工作目录").build(app)?)
                    .item(&MenuItemBuilder::with_id("logs", "打开日志目录").build(app)?)
                    .item(&MenuItemBuilder::with_id("restart", "重启后台").build(app)?)
                    .separator()
                    .quit()
                    .build()?)
                .item(&MenuItemBuilder::with_id("encode", "编码").build(app)?)
                .item(&MenuItemBuilder::with_id("settings", "设置").build(app)?)
                .build()?;
            if let Some(w) = app.get_webview_window("main") {
                w.set_menu(menu)?;
            }
            app.on_menu_event(|app, ev| match ev.id().as_ref() {
                "encode" => open_encode(app),
                "settings" => open_settings(app),
                "restart" => restart(app),
                "zoom_in" => {
                    let cur = *app.state::<App>().zoom.lock().unwrap();
                    set_all_zoom(app, cur + 0.1);
                }
                "zoom_out" => {
                    let cur = *app.state::<App>().zoom.lock().unwrap();
                    set_all_zoom(app, cur - 0.1);
                }
                "zoom_reset" => set_all_zoom(app, 1.0),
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
        .on_page_load(|wv, payload| {
            let app = wv.app_handle().clone();
            let a = app.state::<App>();
            match payload.event() {
                PageLoadEvent::Started => {
                    a.navigating.store(true, Ordering::Relaxed);
                }
                PageLoadEvent::Finished => {
                    let z = *a.zoom.lock().unwrap();
                    let _ = wv.set_zoom(z);
                    let wv2 = wv.clone();
                    std::thread::spawn(move || {
                        std::thread::sleep(Duration::from_millis(120));
                        let z2 = *app.state::<App>().zoom.lock().unwrap();
                        let _ = wv2.set_zoom(z2);
                        app.state::<App>().navigating.store(false, Ordering::Relaxed);
                    });
                }
            }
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
            plugin_cancel,
            open_dir
        ])
        .run(tauri::generate_context!())
        .expect("启动失败");
}
