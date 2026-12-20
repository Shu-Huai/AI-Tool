//! 设置窗口：模型、翻译、快捷键、同步与更新。
//!
//! 和完整窗口一样，首次打开才建；关掉只是隐藏。保存写回
//! `%APPDATA%\AI Tool\settings.json`，界面里显示的都是这份文件的真值。

use super::{build_view, create_window, place_process_window, App, ViewScripts, CLASS};
use crate::design::{self, SettingsPage};
use crate::selection;
use crate::settings::{Settings, ToolPermission};
use std::cell::{Cell, RefCell};
use std::ptr::null_mut;
use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::UI::WindowsAndMessaging::*;

/// 设置窗口的逻辑尺寸（原型 1120 宽，但设置页不需要那么宽）。
const SIZE: (i32, i32) = (980, 700);

/// 后台检测跑完后回界面线程的消息。
pub const PROBE_DONE: u32 = WM_APP + 3;

#[derive(Clone, Copy)]
pub enum Probe {
    Model,
    Vision,
    Search,
    Dav,
}

impl Probe {
    const ALL: [Self; 4] = [Self::Model, Self::Vision, Self::Search, Self::Dav];

    fn key(self) -> &'static str {
        match self {
            Self::Model => "model",
            Self::Vision => "vision",
            Self::Search => "search",
            Self::Dav => "dav",
        }
    }

    fn progress(self) -> &'static str {
        match self {
            Self::Model => "正在检测模型连通性…",
            Self::Vision => "正在发送内置测试图片…",
            Self::Search => "正在检测 Tavily 搜索…",
            Self::Dav => "正在检测 WebDAV 连接…",
        }
    }

    async fn run(self, settings: &Settings) -> Result<String, String> {
        match self {
            Self::Model | Self::Vision => crate::chat::probe_model(settings, matches!(self, Self::Vision)).await,
            Self::Search => {
                let sources = crate::tavily::search(&settings.tavily_api_key, "Windows clipboard Microsoft Support").await?;
                Ok(format!("搜索连通性检测通过，收到 {} 条结果。", sources.len()))
            }
            // WebDAV 检测要用表单里的地址与密码，不走这条通用路径。
            Self::Dav => Err("WebDAV 检测需要地址与账号。".to_owned()),
        }
    }
}

type ProbeResult = (Probe, Result<String, String>);
static PROBES: std::sync::Mutex<Vec<ProbeResult>> = std::sync::Mutex::new(Vec::new());

pub fn take_probes() -> Vec<ProbeResult> {
    PROBES.lock().map(|mut items| std::mem::take(&mut *items)).unwrap_or_default()
}

pub struct Preferences {
    window: Cell<HWND>,
    view: RefCell<Option<wry::WebView>>,
    /// 页面文档加载完成前排队的脚本。
    scripts: ViewScripts,
    testing: [Cell<bool>; 4],
    capturing_shortcut: Cell<bool>,
}

impl Preferences {
    pub fn new() -> Self {
        Self {
            window: Cell::new(null_mut()),
            view: RefCell::new(None),
            scripts: ViewScripts::default(),
            testing: Default::default(),
            capturing_shortcut: Cell::new(false),
        }
    }

    pub fn window(&self) -> HWND {
        self.window.get()
    }

    pub(super) fn release_view(&self) {
        drop(self.view.take());
        self.scripts.reset();
    }

    pub fn capturing_shortcut(&self) -> bool {
        self.capturing_shortcut.get()
    }

    fn run_script(&self, script: &str) {
        let slot = self.view.borrow();
        let Some(view) = slot.as_ref() else {
            return;
        };
        if self.scripts.push(script.to_owned()) {
            let _ = view.evaluate_script(script);
        }
    }

    /// 页面文档就绪（首次导航完成）：把加载完成前攒下的脚本按顺序补上。
    pub(super) fn scripts_ready(&self) {
        let pending = self.scripts.loaded();
        let slot = self.view.borrow();
        let Some(view) = slot.as_ref() else {
            return;
        };
        for script in pending {
            let _ = view.evaluate_script(&script);
        }
    }

    fn reload(&self, html: &str) {
        // 设置页每次打开都按当前配置重画：换掉整层渲染比逐字段对齐省事。
        *self.view.borrow_mut() = None;
        self.scripts.reset();
        self.capturing_shortcut.set(false);
        let Some(window) = Some(self.window.get()).filter(|window| !window.is_null()) else {
            return;
        };
        unsafe {
            let mut client = RECT::default();
            GetClientRect(window, &mut client);
            if let Ok(view) = build_view(window, html, client.right, client.bottom, "settings") {
                *self.view.borrow_mut() = Some(view);
            } else {
                selection::diagnostic("设置窗口的 WebView 起不来");
            }
        }
    }

    fn status(&self, page: &str, tone: &str, text: &str) {
        let args = [page, tone, text].map(|value| serde_json::Value::String(value.to_owned()));
        self.run_script(&format!("window.setStatus({},{},{});", args[0], args[1], args[2]));
    }

    pub fn webdav_state(&self, state: &serde_json::Value) {
        self.run_script(&format!("window.setWebDavState?.({state});"));
    }

    pub fn update_state(&self, state: &serde_json::Value) {
        self.run_script(&format!("window.setUpdateState?.({state});"));
    }

    pub fn apply_settings(&self, settings: &Settings, active_shortcut: Option<&str>) {
        let active = serde_json::json!(active_shortcut);
        let fields = serde_json::to_value(settings).unwrap_or_default();
        self.run_script(&format!("window.applySettingsFields?.({fields},{active});"));
    }

    fn webdav_error(&self, text: &str) {
        let text = serde_json::Value::String(text.to_owned());
        self.run_script(&format!("document.getElementById('dav-status').textContent={text};"));
    }

    fn probe_status(&self, probe: Probe, tone: &str, text: &str) {
        let args = [probe.key(), tone, text].map(|value| serde_json::Value::String(value.to_owned()));
        self.run_script(&format!("window.setProbeStatus?.({},{},{});", args[0], args[1], args[2]));
    }

    pub fn show_probe(&self, probe: Probe, result: &Result<String, String>) {
        self.testing[probe as usize].set(false);
        let (tone, text) = match result {
            Ok(text) => ("ok", text),
            Err(error) => ("error", error),
        };
        self.probe_status(probe, tone, text);
    }
}

/// 打开设置窗口：已有就前置并刷新，没有就创建。返回是否成功。
pub fn open(app: &App) -> bool {
    let visible;
    unsafe {
        if app.preferences.window.get().is_null() && !create(app) {
            return false;
        }
        let window = app.preferences.window.get();
        visible = IsWindowVisible(window) != 0;
        ShowWindow(window, if IsIconic(window) != 0 { SW_RESTORE } else { SW_SHOW });
        let _ = SetForegroundWindow(window);
    }
    if !visible {
        render(app);
    }
    true
}

/// 按当前配置重画设置页。
pub fn render(app: &App) {
    let settings = app.settings().unwrap_or_default();
    let active_hotkey = app.shortcut_label();
    let webdav_state = app.sync.view(true).to_string();
    let update_state = app.updates.view().to_string();
    let html = design::settings_page(&SettingsPage {
        endpoint: &settings.endpoint,
        api_key: &settings.api_key,
        model: &settings.model,
        language: &settings.language,
        source_language: &settings.source_language,
        quick_hotkey: &settings.quick_hotkey,
        restore_minutes: settings.restore_minutes,
        launch_at_login: settings.launch_at_login,
        active_hotkey: active_hotkey.as_deref(),
        tavily_api_key: &settings.tavily_api_key,
        tool_permission: settings.tool_permission,
        webdav_state: &webdav_state,
        update_state: &update_state,
        status: "",
    });
    app.preferences.reload(&html);
    for probe in Probe::ALL {
        if app.preferences.testing[probe as usize].get() {
            app.preferences.probe_status(probe, "wait", probe.progress());
        }
    }
}

fn dav_fields(message: &serde_json::Value) -> Result<(String, String, String), String> {
    let text = |key: &str| message[key].as_str().unwrap_or_default().trim().to_owned();
    let url = text("url");
    if url.is_empty() {
        return Err("先填写 WebDAV 地址。".to_owned());
    }
    let typed = message["password"].as_str().unwrap_or_default();
    let password = if message["clear_password"] == true {
        String::new()
    } else if typed.is_empty() {
        let (saved_url, _, stored) = crate::webdav::Device::load()?.credentials()?;
        // A probe for another origin must not send credentials for the saved server.
        let origin = |address: &str| reqwest::Url::parse(address).ok().map(|url| url.origin());
        let saved = origin(&saved_url);
        if saved.is_some() && saved == origin(&url) { stored } else { String::new() }
    } else {
        typed.to_owned()
    };
    Ok((url, text("username"), password))
}

/// 页面发来的消息：保存、测试、回到会话。
pub fn handle(app: &App, message: &serde_json::Value) {
    match message["kind"].as_str() {
        Some("save") => save(app, message),
        Some("probe") => {
            if let Some(probe) = Probe::ALL.into_iter().find(|probe| message["probe"] == probe.key()) {
                test(app, message, probe);
            }
        }
        Some("capture-shortcut") => app.preferences.capturing_shortcut.set(message["active"] == true),
        Some("set-shortcut") => set_shortcut(app, message),
        Some("update-check" | "update-install" | "update-auto" | "update-dismiss") => {
            match message["kind"].as_str() {
                Some("update-check") => { app.updates.check(true); }
                Some("update-install") => app.updates.install(),
                Some("update-auto") => {
                    if let Some(enabled) = message["enabled"].as_bool() {
                        app.updates.automatic(enabled);
                    }
                }
                Some("update-dismiss") => app.updates.dismiss(),
                _ => {}
            }
            app.preferences.update_state(&app.updates.view());
        }
        Some("webdav-save") => {
            let config = crate::webdav::Config {
                url: message["url"].as_str().unwrap_or_default().to_owned(),
                username: message["username"].as_str().unwrap_or_default().to_owned(),
                enabled: message["enabled"] == true,
            };
            match app.sync.configure(config, message["password"].as_str()) {
                Ok(()) => app.preferences.webdav_state(&app.sync.view(true)),
                Err(error) => app.preferences.webdav_error(&error),
            }
        }
        Some("webdav-now" | "webdav-resolve") => {
            let choices = message["choices"].as_object().into_iter().flatten().filter_map(|(path, value)| {
                let choice = match value.as_str()? {
                    "local" => crate::webdav::Choice::Local,
                    "remote" => crate::webdav::Choice::Remote,
                    _ => return None,
                };
                Some((path.clone(), choice))
            }).collect();
            let result = app.settings().ok_or_else(|| "无法读取本机设置。".to_owned())
                .and_then(|settings| app.sync.request(settings, choices));
            match result {
                Ok(()) => app.preferences.webdav_state(&app.sync.view(false)),
                Err(error) => app.preferences.webdav_error(&error),
            }
        }
        Some("chat") => unsafe {
            ShowWindow(app.preferences.window.get(), SW_HIDE);
            app.defer_full();
        },
        Some("diagnostic") => {
            if let Some(text) = message["text"].as_str() {
                selection::diagnostic(&format!("设置页：{text}"));
            }
        }
        other => selection::diagnostic(&format!("设置页发来一条看不懂的消息，已忽略（{other:?}）")),
    }
}

/// 只合并当前页提交的字段。测试与保存使用同一套模型字段校验。
fn edited(app: &App, message: &serde_json::Value, page: &str) -> Result<Settings, String> {
    let text = |key: &str| message[key].as_str().unwrap_or("").trim().to_owned();
    let mut settings = app.settings().ok_or("无法读取本机设置。")?;
    if page == "language" {
        settings.language = text("language");
        settings.source_language = text("source_language");
        return Ok(settings);
    }
    if page == "keys" {
        settings.restore_minutes = text("restore_minutes").parse::<u32>()
            .map_err(|_| "请输入有效的非负整数分钟数，0 表示关闭自动恢复。".to_owned())?;
        if let Some(enabled) = message["launch_at_login"].as_bool() {
            settings.launch_at_login = enabled;
        }
        return Ok(settings);
    }
    let endpoint = text("endpoint");
    let model = text("model");
    if !(endpoint.starts_with("https://") || endpoint.starts_with("http://")) || model.is_empty() {
        return Err("请填写以 HTTP 或 HTTPS 开头的 API 端点，以及模型名称。".to_owned());
    }
    settings.endpoint = endpoint;
    settings.api_key = text("api_key");
    settings.tavily_api_key = text("tavily_api_key");
    settings.tool_permission = match message["tool_permission"].as_str() {
        Some("ask") => ToolPermission::Ask,
        Some("auto") => ToolPermission::Auto,
        Some("full") => ToolPermission::Full,
        _ => return Err("无效的工具权限。".to_owned()),
    };
    settings.model = model;
    Ok(settings)
}

fn set_shortcut(app: &App, message: &serde_json::Value) {
    let result = app.settings().ok_or_else(|| "无法读取本机设置。".to_owned()).and_then(|mut settings| {
        settings.quick_hotkey = message["quick_hotkey"].as_str().unwrap_or_default().to_owned();
        app.save_shortcut(settings)
    });
    match result {
        Ok(()) => {
            if let Some(key) = app.shortcut_label() {
                let key = serde_json::Value::String(key);
                app.preferences.run_script(&format!("window.setHotkey({key});"));
            }
            app.preferences.status("keys", "ok", "快捷键已生效。");
        }
        Err(error) => {
            app.preferences.run_script("window.finishHotkeyCapture?.();");
            app.preferences.status("keys", "error", &error);
        }
    }
}

fn save(app: &App, message: &serde_json::Value) {
    let page = match message["page"].as_str() {
        Some(page @ ("model" | "language" | "keys")) => page,
        _ => return,
    };
    let result = edited(app, message, page).and_then(|settings| {
        // 开关变了才动注册表：只改恢复时长时不该被系统启动项挡住。
        let switched = page == "keys"
            && app.settings().is_some_and(|local| local.launch_at_login != settings.launch_at_login);
        if switched {
            crate::autostart::reconcile(settings.launch_at_login)
                .map_err(|error| format!("设置未保存：{error}"))?;
        }
        settings.save_to(&Settings::path()).map_err(|error| format!("保存失败：{error}"))?;
        app.set_settings(settings);
        Ok(())
    });
    match result {
        Ok(()) => app.preferences.status(page, "ok", "设置已保存。"),
        Err(error) => app.preferences.status(page, "error", &error),
    }
}

type ProbeJob = Box<dyn FnOnce() -> Result<String, String> + Send>;

fn probe_job(app: &App, message: &serde_json::Value, probe: Probe) -> Result<ProbeJob, String> {
    if matches!(probe, Probe::Dav) {
        let (url, username, password) = dav_fields(message)?;
        return Ok(Box::new(move || crate::webdav::check(&url, &username, &password)));
    }
    let settings = if matches!(probe, Probe::Search) {
        Settings {
            tavily_api_key: message["tavily_api_key"].as_str().unwrap_or_default().trim().to_owned(),
            ..Settings::default()
        }
    } else {
        edited(app, message, "model")?
    };
    Ok(Box::new(move || {
        let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build()
            .map_err(|error| format!("无法启动连通性检测：{error}"))?;
        runtime.block_on(async {
            tokio::time::timeout(std::time::Duration::from_secs(45), probe.run(&settings)).await
                .unwrap_or_else(|_| Err("检测超时，请检查服务地址或网络连接。".to_owned()))
        })
    }))
}

/// 所有卡片使用同一工作线程、状态队列和完成消息。WebDAV 沿用自己的网络运行时。
fn test(app: &App, message: &serde_json::Value, probe: Probe) {
    let testing = &app.preferences.testing[probe as usize];
    if testing.get() {
        return;
    }
    let work = match probe_job(app, message, probe) {
        Ok(work) => work,
        Err(error) => {
            app.preferences.probe_status(probe, "error", &error);
            return;
        }
    };
    testing.set(true);
    app.preferences.probe_status(probe, "wait", probe.progress());
    let control = app.control as isize;
    std::thread::spawn(move || {
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(work))
            .unwrap_or_else(|_| Err("连通性检测异常中止，请重试。".to_owned()));
        if let Ok(mut slot) = PROBES.lock() {
            slot.push((probe, result));
        }
        unsafe { PostMessageW(control as HWND, PROBE_DONE, 0, 0) };
    });
}

unsafe fn create(app: &App) -> bool {
    let window = match create_window(
        0,
        CLASS,
        "AI Tool · 设置",
        WS_OVERLAPPEDWINDOW,
        [CW_USEDEFAULT, CW_USEDEFAULT, 1, 1],
        null_mut(),
    ) {
        Ok(window) => window,
        Err(error) => {
            selection::diagnostic(&format!("设置窗口建不出来：{error}"));
            return false;
        }
    };
    place_process_window(window, SIZE);
    app.painter.apply_title_bar(window);
    app.preferences.window.set(window);
    true
}

/// 窗口尺寸变了或换屏了，把渲染层贴回客户区。
pub fn layout(app: &App) {
    unsafe {
        let window = app.preferences.window.get();
        if window.is_null() {
            return;
        }
        let slot = app.preferences.view.borrow();
        let Some(view) = slot.as_ref() else {
            return;
        };
        let mut client = RECT::default();
        GetClientRect(window, &mut client);
        let _ = view.set_bounds(wry::Rect {
            position: wry::dpi::Position::Physical(wry::dpi::PhysicalPosition::new(0, 0)),
            size: wry::dpi::Size::Physical(wry::dpi::PhysicalSize::new(
                client.right.max(1) as u32,
                client.bottom.max(1) as u32,
            )),
        });
    }
}
