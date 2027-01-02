//! 设置窗口：模型、翻译、快捷键、同步与更新。
//!
//! 和完整窗口一样，首次打开才建；关掉只是隐藏。保存写回
//! `%APPDATA%\AI Tool\settings.json`，界面里显示的都是这份文件的真值。

use super::{App, ViewScripts};
use crate::shell;
use crate::design::{self, SettingsPage};
use crate::selection;
use crate::settings::{ModelRef, Provider, ProviderModel, Settings};
use serde_json::{json, Value};
use std::cell::{Cell, RefCell};
use std::collections::BTreeSet;
use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::UI::WindowsAndMessaging::*;

/// 设置窗口的逻辑尺寸（原型 1120 宽，但设置页不需要那么宽）。
pub(super) const SIZE: (i32, i32) = (980, 700);

/// 后台检测跑完后回界面线程的消息。
pub const PROBE_DONE: u32 = WM_APP + 3;

/// 模型列表拉取完成后回界面线程的消息。
pub const PROVIDERS_DONE: u32 = WM_APP + 7;

#[derive(Debug)]
pub struct ProviderFetch {
    pub page_token: u64,
    pub provider_id: String,
    pub result: Result<Vec<String>, String>,
}

static PROVIDER_FETCHES: std::sync::Mutex<Vec<ProviderFetch>> = std::sync::Mutex::new(Vec::new());

pub fn take_provider_fetches() -> Vec<ProviderFetch> {
    PROVIDER_FETCHES
        .lock()
        .map(|mut items| std::mem::take(&mut *items))
        .unwrap_or_default()
}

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
    /// Tauri 的窗口对象：reload 时用它导航到新页面。
    tauri: RefCell<Option<tauri::WebviewWindow>>,
    view: RefCell<Option<tauri::WebviewWindow>>,
    /// 页面文档加载完成前排队的脚本。
    scripts: ViewScripts,
    testing: [Cell<bool>; 4],
    capturing_shortcut: Cell<bool>,
    /// 模型页每次重画换一个编号，迟到的拉取结果按它丢弃。
    page_token: Cell<u64>,
}

impl Preferences {
    pub fn new(window: tauri::WebviewWindow) -> Self {
        Self {
            window: Cell::new(shell::window_handle(&window)),
            tauri: RefCell::new(Some(window)),
            view: RefCell::new(None),
            scripts: ViewScripts::default(),
            testing: Default::default(),
            capturing_shortcut: Cell::new(false),
            page_token: Cell::new(0),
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

    pub fn next_page_token(&self) -> u64 {
        let next = self.page_token.get().wrapping_add(1).max(1);
        self.page_token.set(next);
        next
    }

    pub fn show_provider_models(
        &self,
        page_token: u64,
        provider_id: &str,
        result: &Result<Vec<String>, String>,
    ) {
        if !deliver_provider_result(self.page_token.get(), page_token) || self.view.borrow().is_none() {
            return;
        }
        let script = provider_models_script(provider_id, result);
        self.run_script(&script);
    }

    /// 模型页保存成功后把规范化的草稿与基线一起推回页面。
    pub fn provider_saved(&self, settings: &Settings) {
        let payload = provider_payload(settings);
        self.run_script(&format!("window.providerDraftSaved&&window.providerDraftSaved({payload});"));
    }

    pub(super) fn run_script(&self, script: &str) {
        let slot = self.view.borrow();
        let Some(view) = slot.as_ref() else {
            return;
        };
        if self.scripts.push(script.to_owned()) {
            let _ = view.eval(script);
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
            let _ = view.eval(&script);
        }
    }

    fn reload(&self, html: &str) {
        // 设置页每次打开都按当前配置重画：换掉整页比逐字段对齐省事。
        *self.view.borrow_mut() = None;
        self.scripts.reset();
        self.capturing_shortcut.set(false);
        if self.window.get().is_null() {
            return;
        }
        shell::set_page("settings", html);
        let window = self.tauri.borrow().clone();
        if let Some(window) = window {
            shell::navigate(&window, "settings");
            *self.view.borrow_mut() = Some(window);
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
        let payload = provider_payload(settings);
        self.run_script(&format!("window.applyProviderSettings?.({payload});"));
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
        if app.preferences.window.get().is_null() {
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
    let (memories, memory_error) = match app.vault.borrow().as_ref().map(|vault| vault.root().to_owned()) {
        None => (Vec::new(), "会话存储不可用，无法读取记忆。".to_owned()),
        Some(root) => match crate::memory::Store::open(&root) {
            Ok(store) => match store.list() {
                Ok(list) => (list, String::new()),
                Err(error) => (Vec::new(), error.to_string()),
            },
            Err(error) => (Vec::new(), error.to_string()),
        },
    };
    let page_token = app.preferences.next_page_token();
    let memory_semantic = crate::memory_semantic::status_text();
    let html = design::settings_page(&SettingsPage {
        providers: &settings.providers,
        default_model: settings.default_model.as_ref(),
        page_token,
        language: &settings.language,
        source_language: &settings.source_language,
        quick_hotkey: &settings.quick_hotkey,
        restore_minutes: settings.restore_minutes,
        launch_at_login: settings.launch_at_login,
        active_hotkey: active_hotkey.as_deref(),
        tavily_api_key: &settings.tavily_api_key,
        theme: &settings.theme,
        webdav_state: &webdav_state,
        update_state: &update_state,
        status: "",
        memories: &memories, memory_error: &memory_error,
        memory_semantic: &memory_semantic,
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

/// 打开「记忆」页所用的存储；没有 Vault 或本机设备标识读不出来时为 None。
fn app_memory_store(app: &App) -> Option<crate::memory::Store> {
    let root = app.vault.borrow().as_ref().map(|vault| vault.root().to_owned());
    root.and_then(|root| crate::memory::Store::open(&root).ok())
}

/// 回推设置「记忆」页最新列表；窗口未创建时 `run_script` 自动无效果。
pub(super) fn push_memories(app: &App) {
    let store = app_memory_store(app);
    let script = memory_message_script(
        store.as_ref(),
        &serde_json::json!({"kind": "memory-refresh"}),
        crate::vault::now_millis(),
    );
    app.preferences.run_script(&script);
}

/// 设置页传给前端的记忆投影（不含来源会话）。
fn memory_payload(memory: &crate::memory::Memory) -> serde_json::Value {
    serde_json::json!({
        "id": &memory.id,
        "kind": memory.kind,
        "text": &memory.text,
        "tags": &memory.tags,
        "updated_at": memory.updated_at,
    })
}

fn memory_list_script(store: Option<&crate::memory::Store>) -> String {
    let (items, error): (Vec<serde_json::Value>, Option<String>) = match store {
        None => (Vec::new(), Some("会话存储不可用，无法读取记忆。".to_owned())),
        Some(store) => match store.list() {
            Ok(list) => (list.iter().map(memory_payload).collect(), None),
            Err(error) => (Vec::new(), Some(error.to_string())),
        },
    };
    format!(
        "window.applyMemories({},{});",
        crate::design::script_literal(&items),
        crate::design::script_literal(&error),
    )
}

fn memory_status_error(text: &str) -> String {
    format!("window.setMemoryStatus('error',{});", crate::design::script_literal(text))
}

/// 设置页「记忆」消息的纯逻辑：读/删/清空并返回应执行的脚本。
fn memory_message_script(store: Option<&crate::memory::Store>, message: &serde_json::Value, at: u64) -> String {
    match message["kind"].as_str() {
        Some("memory-refresh") => memory_list_script(store),
        Some("memory-delete") => {
            let Some(id) = message["id"].as_str().filter(|id| crate::memory::is_valid_id(id)) else {
                return memory_status_error("记忆标识不正确");
            };
            let Some(store) = store else { return memory_status_error("会话存储不可用，无法删除记忆。"); };
            match store.delete(id, at) {
                Ok(_) => memory_list_script(Some(store)),
                Err(error) => memory_status_error(&format!("删除失败：{error}")),
            }
        }
        Some("memory-clear") => {
            let Some(store) = store else { return memory_status_error("会话存储不可用，无法清空记忆。"); };
            match store.clear_all(at) {
                Ok(_) => memory_list_script(Some(store)),
                Err(error) => {
                    let refresh = memory_list_script(Some(store));
                    format!("{refresh}{}", memory_status_error(&format!("清空失败：{error}")))
                }
            }
        }
        _ => String::new(),
    }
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
        Some("provider-fetch") => fetch_models(app, message),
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
        Some("memory-refresh" | "memory-delete" | "memory-clear") => {
            let store = app_memory_store(app);
            let script = memory_message_script(store.as_ref(), message, crate::vault::now_millis());
            app.preferences.run_script(&script);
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
    if page == "appearance" {
        settings.theme = crate::theme::Preference::parse(&text("theme")).key().to_owned();
        return Ok(settings);
    }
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
    if page == "model" {
        return draft_settings(&settings, message, true);
    }
    Err("未知的设置页。".to_owned())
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
        Some(page @ ("model" | "language" | "appearance" | "keys")) => page,
        _ => return,
    };
    let result = edited(app, message, page).and_then(|settings| {
        // 开关变了才动注册表：只改恢复时长时不该被系统启动项挡住。
        let switched = page == "keys"
            && app.settings().is_some_and(|local| local.launch_at_login != settings.launch_at_login);
        if switched {
            crate::autostart::reconcile(&app.tauri, settings.launch_at_login)
                .map_err(|error| format!("设置未保存：{error}"))?;
        }
        settings.save_to(&Settings::path()).map_err(|error| format!("保存失败：{error}"))?;
        app.set_settings(settings);
        if page == "model" {
            if let Some(saved) = app.settings() {
                app.preferences.provider_saved(&saved);
            }
        }
        if page == "appearance" {
            // 保存成功才换外观；apply_theme 幂等，同一种模式再保存不会重画图表。
            app.apply_theme();
        }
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
        let current = app.settings().unwrap_or_default();
        let settings = draft_settings(&current, message, false)?;
        let (settings, _) = settings.prepare_request(None).map_err(|error| error.message())?;
        settings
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

/// 窗口尺寸变了或换屏了，把渲染层贴回客户区。
pub fn layout(_app: &App) {}

fn deliver_provider_result(current_token: u64, token: u64) -> bool {
    token == current_token
}

fn escape_script_json(text: &str) -> String {
    text.replace('&', "\\u0026")
        .replace('<', "\\u003c")
        .replace('>', "\\u003e")
}

fn provider_models_script(provider_id: &str, result: &Result<Vec<String>, String>) -> String {
    let payload = json!({
        "provider_id": provider_id,
        "ok": result.is_ok(),
        "models": result.clone().unwrap_or_default(),
        "error": result.as_ref().err().cloned(),
    });
    let payload = escape_script_json(&payload.to_string());
    format!("window.onProviderModels&&window.onProviderModels({payload});")
}

fn provider_payload(settings: &Settings) -> Value {
    json!({
        "providers": settings.providers.iter().map(|provider| json!({
            "id": provider.id,
            "name": provider.name,
            "endpoint": provider.endpoint,
            "api_key": provider.api_key,
            "created_at": provider.created_at,
            "models": provider.models.iter().map(|model| json!({
                "id": model.id,
                "added_at": model.added_at,
                "context_window": model.context_window,
                "soft_input_budget": model.soft_input_budget,
            })).collect::<Vec<_>>(),
        })).collect::<Vec<_>>(),
        "default_model": settings.default_model.as_ref().map(|selection| json!({
            "provider_id": selection.provider_id,
            "model_id": selection.model_id,
        })),
    })
}

/// 把模型页草稿解析为设置。`strict` 为保存：校验完整并拒绝缺项；
/// 为 `false` 时用于探测：只要求默认模型那张卡可用，其余缺项交给 `normalize`。
fn draft_settings(current: &Settings, message: &Value, strict: bool) -> Result<Settings, String> {
    let mut settings = current.clone();
    if let Some(tavily) = message.get("tavily_api_key").and_then(Value::as_str) {
        settings.tavily_api_key = tavily.trim().to_owned();
    }
    let raw_providers = message
        .get("providers")
        .and_then(Value::as_array)
        .ok_or_else(|| "缺少供应商配置，请刷新设置页后重试。".to_owned())?;
    let mut providers = Vec::new();
    let mut seen_provider_ids = BTreeSet::new();
    for raw in raw_providers {
        let field = |key: &str| {
            raw.get(key)
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim()
                .to_owned()
        };
        let id = field("id");
        let name = field("name");
        let endpoint = field("endpoint");
        let api_key = field("api_key");
        let created_at = raw.get("created_at").and_then(Value::as_u64).unwrap_or(0);
        if strict {
            if id.is_empty() || !seen_provider_ids.insert(id.clone()) {
                return Err("供应商标识为空或重复，请刷新设置页后重试。".to_owned());
            }
            if name.is_empty() {
                return Err("请填写供应商名称。".to_owned());
            }
            if !endpoint.is_empty()
                && !(endpoint.starts_with("http://") || endpoint.starts_with("https://"))
            {
                return Err(format!(
                    "供应商「{}」的 API 端点必须以 http:// 或 https:// 开头。",
                    name
                ));
            }
        }
        let mut models = Vec::new();
        let mut seen_models = BTreeSet::new();
        match raw.get("models") {
            None | Some(Value::Null) => {}
            Some(Value::Array(list)) => {
                for raw_model in list {
                    let model_id = raw_model
                        .get("id")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .trim()
                        .to_owned();
                    if model_id.is_empty() {
                        if strict {
                            return Err("模型 ID 不能为空。".to_owned());
                        }
                        continue;
                    }
                    if strict && !seen_models.insert(model_id.clone()) {
                        return Err("同一个供应商下不能有重复的模型 ID。".to_owned());
                    }
                    let added_at = raw_model.get("added_at").and_then(Value::as_u64).unwrap_or(0);
                    let limit = |key: &str, min: u32, max: u32, label: &str| -> Result<Option<u32>, String> {
                        match raw_model.get(key) {
                            None | Some(Value::Null) => Ok(None),
                            Some(value) => match value.as_u64() {
                                Some(number) if number >= u64::from(min) && number <= u64::from(max) => {
                                    Ok(Some(number as u32))
                                }
                                _ if strict => Err(format!(
                                    "模型「{model_id}」的{label}需为 {min} 到 {max} 之间的整数，留空表示使用默认值。"
                                )),
                                _ => Ok(None),
                            },
                        }
                    };
                    let context_window = limit("context_window", 1, 2_000_000, "上下文窗口")?;
                    let soft_input_budget = limit("soft_input_budget", 1024, 2_000_000, "输入软预算")?;
                    if strict {
                        crate::context::TokenBudget::from_model(context_window, soft_input_budget, settings.max_tokens)
                            .map_err(|reason| format!("模型「{model_id}」：{reason}"))?;
                    }
                    models.push(ProviderModel { id: model_id, added_at, context_window, soft_input_budget });
                }
            }
            Some(_) if strict => return Err("模型列表格式不正确。".to_owned()),
            Some(_) => {}
        }
        providers.push(Provider { id, name, endpoint, api_key, created_at, models });
    }
    let default = match message.get("default_model") {
        None | Some(Value::Null) => None,
        Some(Value::Object(map)) => {
            let provider_id = map
                .get("provider_id")
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim()
                .to_owned();
            let model_id = map
                .get("model_id")
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim()
                .to_owned();
            if provider_id.is_empty() || model_id.is_empty() {
                if strict {
                    return Err("默认模型格式不正确。".to_owned());
                }
                None
            } else {
                Some(ModelRef { provider_id, model_id })
            }
        }
        Some(_) => {
            if strict {
                return Err("默认模型格式不正确。".to_owned());
            }
            None
        }
    };
    if strict {
        if let Some(reference) = &default {
            let exists = providers.iter().any(|provider| {
                provider.id == reference.provider_id
                    && provider.models.iter().any(|model| model.id == reference.model_id)
            });
            if !exists {
                return Err("默认模型指向不存在的供应商或模型。".to_owned());
            }
        }
    }
    settings.providers = providers;
    settings.default_model = default;
    settings.normalize();
    Ok(settings)
}

#[derive(Debug)]
struct FetchRequest {
    page_token: u64,
    provider_id: String,
    endpoint: String,
    api_key: String,
}

fn fetch_request(message: &Value) -> FetchRequest {
    let text = |key: &str| {
        message
            .get(key)
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim()
            .to_owned()
    };
    FetchRequest {
        page_token: message.get("page_token").and_then(Value::as_u64).unwrap_or(0),
        provider_id: text("provider_id"),
        endpoint: text("endpoint"),
        api_key: text("api_key"),
    }
}

fn validate_fetch(request: &FetchRequest) -> Result<(), String> {
    let endpoint = request.endpoint.trim();
    if !(endpoint.starts_with("http://") || endpoint.starts_with("https://")) {
        return Err("请填写以 http:// 或 https:// 开头的 API 端点。".to_owned());
    }
    if request.api_key.trim().is_empty() {
        return Err("请先填写 API Key。".to_owned());
    }
    Ok(())
}

fn fetch_models(app: &App, message: &Value) {
    let request = fetch_request(message);
    if let Err(error) = validate_fetch(&request) {
        app.preferences.show_provider_models(
            request.page_token,
            &request.provider_id,
            &Err(error),
        );
        return;
    }
    let control = app.control as isize;
    std::thread::spawn(move || {
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            crate::models::fetch_models(&request.endpoint, &request.api_key)
        }))
        .unwrap_or_else(|_| Err("获取模型列表异常中止，请重试。".to_owned()));
        if let Ok(mut slot) = PROVIDER_FETCHES.lock() {
            slot.push(ProviderFetch {
                page_token: request.page_token,
                provider_id: request.provider_id,
                result,
            });
        }
        unsafe { PostMessageW(control as HWND, PROVIDERS_DONE, 0, 0) };
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::settings::{ModelRef, Provider, ProviderModel};
    use serde_json::json;

    fn settings_with_two_providers() -> Settings {
        let mut settings = Settings {
            providers: vec![
                Provider {
                    id: "p-1".to_owned(),
                    name: "甲".to_owned(),
                    endpoint: "https://a/v1".to_owned(),
                    api_key: "k1".to_owned(),
                    created_at: 1,
                    models: vec![
                        ProviderModel { id: "m1".to_owned(), added_at: 1, ..Default::default() },
                        ProviderModel { id: "m2".to_owned(), added_at: 2, ..Default::default() },
                    ],
                },
                Provider {
                    id: "p-2".to_owned(),
                    name: "乙".to_owned(),
                    endpoint: "https://b/v1".to_owned(),
                    api_key: "".to_owned(),
                    created_at: 2,
                    models: vec![],
                },
            ],
            default_model: Some(ModelRef {
                provider_id: "p-1".to_owned(),
                model_id: "m1".to_owned(),
            }),
            ..Settings::default()
        };
        settings.normalize();
        settings
    }

    fn provider_json(id: &str, name: &str, endpoint: &str, api_key: &str, created_at: u64, models: &[&str]) -> serde_json::Value {
        json!({
            "id": id,
            "name": name,
            "endpoint": endpoint,
            "api_key": api_key,
            "created_at": created_at,
            "models": models.iter().map(|id| json!({"id": id, "added_at": 1})).collect::<Vec<_>>(),
        })
    }

    #[test]
    fn draft_settings_accepts_partial_provider_and_auto_selects_first_model() {
        let mut base = Settings::default();
        base.language = "English".to_owned();
        let message = json!({
            "providers": [
                provider_json("p-1", "甲", "", "", 1, &["m1"]),
                provider_json("p-2", "乙", "https://b/v1", "", 2, &[]),
            ],
            "default_model": null,
            "tavily_api_key": "  tv  ",
        });
        let out = draft_settings(&base, &message, true).unwrap();
        assert_eq!(out.providers.len(), 2);
        assert_eq!(
            out.default_model,
            Some(ModelRef { provider_id: "p-1".to_owned(), model_id: "m1".to_owned() })
        );
        assert_eq!(out.tavily_api_key, "tv");
        assert_eq!(out.language, "English");
    }

    #[test]
    fn model_context_limits_round_trip_and_reject_out_of_range_values() {
        let base = Settings::default();
        let message = json!({
            "providers": [{
                "id": "p-1", "name": "甲", "endpoint": "https://a/v1", "api_key": "", "created_at": 1,
                "models": [
                    {"id": "m1", "added_at": 1, "context_window": 131072, "soft_input_budget": 100000},
                    {"id": "m2", "added_at": 2, "context_window": null, "soft_input_budget": null}
                ]
            }],
            "default_model": {"provider_id": "p-1", "model_id": "m1"},
        });
        let out = draft_settings(&base, &message, true).unwrap();
        assert_eq!(out.providers[0].models[0].context_window, Some(131_072));
        assert_eq!(out.providers[0].models[0].soft_input_budget, Some(100_000));
        assert_eq!(out.providers[0].models[1].context_window, None);
        let payload = provider_payload(&out);
        assert_eq!(payload["providers"][0]["models"][0]["context_window"], 131_072);
        assert!(payload["providers"][0]["models"][1]["context_window"].is_null());

        let bad = |window: serde_json::Value, soft: serde_json::Value| json!({
            "providers": [{
                "id": "p-1", "name": "甲", "endpoint": "https://a/v1", "api_key": "", "created_at": 1,
                "models": [{"id": "m1", "added_at": 1, "context_window": window, "soft_input_budget": soft}]
            }],
            "default_model": {"provider_id": "p-1", "model_id": "m1"},
        });
        assert!(draft_settings(&base, &bad(json!(0), json!(null)), true).unwrap_err().contains("上下文窗口"));
        assert!(draft_settings(&base, &bad(json!(2_000_001), json!(null)), true).is_err());
        assert!(draft_settings(&base, &bad(json!(5000), json!(null)), true).unwrap_err().contains("过小"));
        assert!(draft_settings(&base, &bad(json!(32768), json!(512)), true).unwrap_err().contains("软预算"));
        // 非严格探针模式忽略越界值，按未填写处理
        let lenient = draft_settings(&base, &bad(json!(32768), json!(3_000_000)), false).unwrap();
        assert_eq!(lenient.providers[0].models[0].soft_input_budget, None);
    }

    #[test]
    fn draft_settings_rejects_bad_name_endpoint_model_and_duplicate_ids() {
        let base = settings_with_two_providers();
        let message = |providers: serde_json::Value, default_model: serde_json::Value| json!({
            "providers": providers,
            "default_model": default_model,
        });
        let err = draft_settings(&base, &message(json!([provider_json("p-1", "  ", "", "", 1, &[])]), json!(null)), true).unwrap_err();
        assert!(err.contains("供应商名称"), "{err}");
        for endpoint in ["ftp://x", "api.x"] {
            let err = draft_settings(&base, &message(json!([provider_json("p-1", "甲", endpoint, "", 1, &[])]), json!(null)), true).unwrap_err();
            assert!(err.contains("http://"), "{err}");
        }
        let err = draft_settings(&base, &message(json!([provider_json("p-1", "甲", "", "", 1, &[" "])]), json!(null)), true).unwrap_err();
        assert!(err.contains("模型 ID"), "{err}");
        let err = draft_settings(&base, &message(json!([provider_json("p-1", "甲", "", "", 1, &["m1", "m1"])]), json!(null)), true).unwrap_err();
        assert!(err.contains("重复"), "{err}");
        let err = draft_settings(
            &base,
            &message(
                json!([
                    provider_json("p-1", "甲", "", "", 1, &[]),
                    provider_json("p-1", "乙", "", "", 2, &[]),
                ]),
                json!(null),
            ),
            true,
        )
        .unwrap_err();
        assert!(err.contains("供应商标识"), "{err}");
        let err = draft_settings(
            &base,
            &message(
                json!([provider_json("p-1", "甲", "", "", 1, &["m1"])]),
                json!({"provider_id": "p-1", "model_id": "missing"}),
            ),
            true,
        )
        .unwrap_err();
        assert!(err.contains("默认模型"), "{err}");
    }

    #[test]
    fn draft_settings_lenient_for_probe_allows_other_incomplete_provider() {
        let base = settings_with_two_providers();
        let message = json!({
            "providers": [
                provider_json("p-1", "", "ftp://bad", "", 1, &[]),
                provider_json("p-2", "乙", "https://b/v1", "k2", 2, &["m2"]),
            ],
            "default_model": {"provider_id": "p-2", "model_id": "m2"},
        });
        assert!(draft_settings(&base, &message, true).is_err());
        let lenient = draft_settings(&base, &message, false).unwrap();
        let resolved = lenient.prepare_request(None).unwrap().0;
        assert_eq!(resolved.endpoint, "https://b/v1");
        assert_eq!(resolved.api_key, "k2");
        assert_eq!(resolved.model, "m2");
    }

    #[test]
    fn draft_settings_requires_providers_on_model_page() {
        let base = settings_with_two_providers();
        let err = draft_settings(&base, &json!({"tavily_api_key": "t"}), true).unwrap_err();
        assert!(err.contains("缺少供应商配置"), "{err}");
    }

    #[test]
    fn provider_payload_uses_page_draft_shape_with_models_array() {
        let payload = provider_payload(&settings_with_two_providers());
        assert!(payload["providers"].is_array());
        assert!(payload["providers"][0]["models"].is_array());
        assert_eq!(
            payload["default_model"],
            json!({"provider_id": "p-1", "model_id": "m1"})
        );
    }

    #[test]
    fn provider_models_script_embeds_provider_id_and_result_as_json() {
        let ok = provider_models_script("p-1", &Ok(vec!["m</script>".to_owned()]));
        assert!(ok.starts_with("window.onProviderModels&&window.onProviderModels("), "{ok}");
        assert!(!ok.contains("</script>"), "{ok}");
        assert!(ok.contains("\\u003c/script\\u003e"), "{ok}");
        let err = provider_models_script("p-1", &Err("key 坏了 \"<x>\"".to_owned()));
        assert!(err.contains("\"ok\":false"), "{err}");
        assert!(err.contains("\\u003c"), "{err}");
        assert!(err.contains("\"provider_id\":\"p-1\""), "{err}");
    }

    #[test]
    fn fetch_request_validation_requires_key_and_http_endpoint() {
        let request = |endpoint: &str, api_key: &str| FetchRequest {
            page_token: 1,
            provider_id: "p-1".to_owned(),
            endpoint: endpoint.to_owned(),
            api_key: api_key.to_owned(),
        };
        let err = validate_fetch(&request("ftp://x", "k")).unwrap_err();
        assert!(err.contains("http://"), "{err}");
        let err = validate_fetch(&request("https://a/v1", "  ")).unwrap_err();
        assert_eq!(err, "请先填写 API Key。");
        assert!(validate_fetch(&request("https://a/v1", "k")).is_ok());
    }

    #[test]
    fn provider_result_for_stale_page_token_is_dropped() {
        assert!(deliver_provider_result(7, 7));
        assert!(!deliver_provider_result(7, 6));
        assert!(!deliver_provider_result(7, 8));
    }

    fn memory_root(tag: &str) -> std::path::PathBuf {
        use std::sync::atomic::{AtomicU64, Ordering};
        static SEQ: AtomicU64 = AtomicU64::new(0);
        let root = std::env::temp_dir().join(format!(
            "ai-tool-pref-memory-{tag}-{}-{}",
            std::process::id(),
            SEQ.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(root.join("device.json"), "{\"id\":\"aaaa0001\"}").unwrap();
        root
    }

    fn list_script_of(store: &crate::memory::Store) -> String {
        memory_message_script(Some(store), &json!({"kind": "memory-refresh"}), 0)
    }

    #[test]
    fn memory_refresh_script_projects_fields_lists_effective_records_and_hides_source() {
        let root = memory_root("list");
        let store = crate::memory::Store::open(&root).unwrap();
        let older = store.create(crate::memory::Kind::Preference, "回答用中文", &["语言".to_owned()],
            Some(crate::memory::Source { session_id: "s-1".to_owned(), title: "会话".to_owned() }), 100).unwrap();
        let newer = store.create(crate::memory::Kind::Fact, "项目是 Rust", &[], None, 200).unwrap();
        let deleted = store.create(crate::memory::Kind::Note, "会被删掉", &[], None, 150).unwrap();
        store.delete(&deleted.id, 160).unwrap();
        let script = list_script_of(&store);
        let items = vec![
            json!({"id": newer.id, "kind": "fact", "text": "项目是 Rust", "tags": [], "updated_at": 200}),
            json!({"id": older.id, "kind": "preference", "text": "回答用中文", "tags": ["语言"], "updated_at": 100}),
        ];
        assert_eq!(script, format!("window.applyMemories({},null);", crate::design::script_literal(&items)));
        assert!(!script.contains("session_id") && !script.contains("source"), "动态投影不应含 source");
        assert!(!script.contains("会被删掉"), "墓碑不应出现在列表里");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn memory_delete_and_clear_scripts_validate_ids_report_errors_and_apply_success() {
        let root = memory_root("ops");
        let store = crate::memory::Store::open(&root).unwrap();
        let one = store.create(crate::memory::Kind::Decision, "用 WebDAV 同步", &[], None, 100).unwrap();
        let two = store.create(crate::memory::Kind::Note, "第二条", &[], None, 200).unwrap();
        // 非法/缺失 id：固定提示，不碰记录
        for message in [
            json!({"kind": "memory-delete"}),
            json!({"kind": "memory-delete", "id": "m-xyz"}),
            json!({"kind": "memory-delete", "id": "M-0123456789AB"}),
            json!({"kind": "memory-delete", "id": "0123456789ab"}),
            json!({"kind": "memory-delete", "id": "m-0123456789ab "}),
            json!({"kind": "memory-delete", "id": 5}),
        ] {
            let script = memory_message_script(Some(&store), &message, 300);
            assert_eq!(script, format!("window.setMemoryStatus('error',{});", crate::design::script_literal(&"记忆标识不正确".to_owned())), "{message}");
            assert!(store.get(&one.id).unwrap().unwrap().deleted == false);
        }
        // 删除不存在的合法 id：错误状态，列表不动
        let script = memory_message_script(Some(&store), &json!({"kind": "memory-delete", "id": "m-ffffffffffff"}), 300);
        assert!(script.starts_with("window.setMemoryStatus('error',"), "{script}");
        assert!(script.contains("删除失败："), "{script}");
        assert_eq!(store.list().unwrap().len(), 2);
        // 删除成功：回推最新列表（只剩 two）
        let script = memory_message_script(Some(&store), &json!({"kind": "memory-delete", "id": one.id}), 300);
        assert_eq!(script, list_script_of(&store));
        assert!(store.get(&one.id).unwrap().unwrap().deleted);
        assert_eq!(store.list().unwrap().len(), 1);
        // 清空成功：回推空列表
        let script = memory_message_script(Some(&store), &json!({"kind": "memory-clear"}), 400);
        assert_eq!(script, format!("window.applyMemories({},null);", crate::design::script_literal(&Vec::<serde_json::Value>::new())));
        assert!(store.list().unwrap().is_empty());
        assert!(store.get(&two.id).unwrap().unwrap().deleted);
        // 无 store：三个动作都给固定错误
        assert_eq!(
            memory_message_script(None, &json!({"kind": "memory-refresh"}), 0),
            format!("window.applyMemories({},{});", crate::design::script_literal(&Vec::<serde_json::Value>::new()), crate::design::script_literal(&Some("会话存储不可用，无法读取记忆。".to_owned())))
        );
        for (message, expected) in [
            (json!({"kind": "memory-delete", "id": "m-0123456789ab"}), "会话存储不可用，无法删除记忆。"),
            (json!({"kind": "memory-clear"}), "会话存储不可用，无法清空记忆。"),
        ] {
            assert_eq!(memory_message_script(None, &message, 0), format!("window.setMemoryStatus('error',{});", crate::design::script_literal(&expected.to_owned())), "{message}");
        }
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn memory_clear_failure_reports_error_and_keeps_remaining_records_visible() {
        let root = memory_root("clear-fail");
        let store = crate::memory::Store::open(&root).unwrap();
        let kept = store.create(crate::memory::Kind::Fact, "还能读到", &[], None, 100).unwrap();
        // 索引外损坏文件让 clear_all 读取全部记录时失败：已有效记录不应被先置墓碑
        std::fs::write(root.join("memory").join("m-ffffffffffff.json"), b"{broken").unwrap();
        let script = memory_message_script(Some(&store), &json!({"kind": "memory-clear"}), 300);
        // IMP-2：先刷新（此处 list() 也失败 → 空列表 + 读取错误），随后再回推清空失败状态。
        let refresh = list_script_of(&store);
        assert!(refresh.starts_with("window.applyMemories([],"), "{refresh}");
        assert!(script.starts_with(&refresh), "{script}");
        assert!(script[refresh.len()..].starts_with("window.setMemoryStatus('error',"), "{script}");
        assert_eq!(script.matches("window.applyMemories(").count(), 1, "{script}");
        assert_eq!(script.matches("window.setMemoryStatus('error',").count(), 1, "{script}");
        assert!(script.contains("清空失败："), "{script}");
        assert!(script.contains("m-ffffffffffff.json"), "错误应带文件名：{script}");
        assert!(!store.get(&kept.id).unwrap().unwrap().deleted, "失败的清空不得留下墓碑");
        // 刷新遇到损坏记录：回推空列表 + 错误说明（带文件名）
        let script = list_script_of(&store);
        assert!(script.starts_with("window.applyMemories([],"), "{script}");
        assert!(script.contains("m-ffffffffffff.json"), "{script}");
        assert_ne!(script, format!("window.applyMemories({},null);", crate::design::script_literal(&Vec::<serde_json::Value>::new())));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn memory_error_script_literal_escapes_dynamic_text() {
        let raw = "</script><img src=x onerror=alert(1)>&\"'\\\n\r\t\u{2028}\u{2029}😀";
        let script = memory_status_error(raw);
        let prefix = "window.setMemoryStatus('error',";
        let suffix = ");";
        assert!(script.starts_with(prefix) && script.ends_with(suffix), "{script}");
        let literal = &script[prefix.len()..script.len() - suffix.len()];
        let decoded: String = serde_json::from_str(literal).expect("错误字面量必须是合法 JSON/JS 字符串");
        assert_eq!(decoded, raw, "字面量解码后必须还原动态错误文本");
        for needle in ["\\u003c/script\\u003e", "\\u0026", "\\\"", "\\n", "\\r", "\\t", "\\u2028", "\\u2029"] {
            assert!(literal.contains(needle), "错误脚本缺少转义 {needle}：{literal}");
        }
        assert!(!literal.contains('<') && !literal.contains('>') && !literal.contains('&'), "不得有裸露 HTML 敏感字符：{literal}");
        assert!(!literal.contains('\u{2028}') && !literal.contains('\u{2029}'), "不得有裸露 Unicode 行分隔符：{literal}");
        assert!(!script.contains('\u{2028}') && !script.contains('\u{2029}'), "{script}");
        assert_eq!(script.matches("window.setMemoryStatus('error',").count(), 1, "{script}");
    }

    #[test]
    fn memory_message_script_escapes_dynamic_error_file_name_in_both_statements() {
        let root = memory_root("escape");
        let dir = root.join("memory");
        std::fs::create_dir_all(&dir).unwrap();
        // 文件名里的 & 与 ' 会进入 Corrupt 错误文案（list() 与 clear_all() 都失败）。
        let file = "m-0000000000aa&'x.json";
        std::fs::write(dir.join(file), b"{broken").unwrap();
        let store = crate::memory::Store::open(&root).unwrap();
        let script = memory_message_script(Some(&store), &json!({"kind": "memory-clear"}), 300);
        assert_eq!(script.matches("window.applyMemories(").count(), 1, "{script}");
        assert_eq!(script.matches("window.setMemoryStatus('error',").count(), 1, "{script}");
        assert!(script.starts_with("window.applyMemories([],"), "{script}");
        assert!(!script.contains('&'), "动态错误文本不得裸露 &：{script}");
        assert!(script.contains("\\u0026"), "动态错误文本应转义 &：{script}");
        assert!(script.contains("m-0000000000aa\\u0026'x.json"), "{script}");
        let prefix = "window.setMemoryStatus('error',";
        let start = script.rfind(prefix).unwrap() + prefix.len();
        let end = script.rfind(");").unwrap();
        let decoded: String = serde_json::from_str(&script[start..end]).expect("错误参数必须是合法 JSON/JS 字符串");
        assert!(decoded.starts_with("清空失败：记忆文件 m-0000000000aa&'x.json 已损坏："), "{decoded}");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn memory_clear_partial_failure_refreshes_remaining_records_then_reports_error() {
        let root = memory_root("clear-partial");
        let store = crate::memory::Store::open(&root).unwrap();
        let removed = store.create(crate::memory::Kind::Fact, "先被墓碑化", &[], None, 200).unwrap();
        // list() 按 updated_at 降序：后序条目（updated_at=100）revision=u64::MAX，墓碑化时 checked_add 失败。
        let stuck_id = "m-0000000000bb";
        let stuck = json!({
            "schema": 1,
            "id": stuck_id,
            "kind": "fact",
            "text": "修订号已满",
            "tags": [],
            "created_at": 100,
            "updated_at": 100,
            "revision": u64::MAX,
            "device": "aaaa0001",
            "deleted": false
        });
        std::fs::write(root.join("memory").join(format!("{stuck_id}.json")), serde_json::to_vec_pretty(&stuck).unwrap()).unwrap();
        let script = memory_message_script(Some(&store), &json!({"kind": "memory-clear"}), 300);
        assert!(store.get(&removed.id).unwrap().unwrap().deleted, "首条应已被墓碑化并落盘");
        assert!(!store.get(stuck_id).unwrap().unwrap().deleted, "后序失败条目应保持有效");
        assert!(!root.join("memory").join("clear.pending").exists(), "全部成功前不得写挂起清空标记");
        let remaining = store.list().unwrap();
        assert_eq!(remaining.len(), 1);
        assert_eq!(remaining[0].id, stuck_id);
        let refresh = format!(
            "window.applyMemories({},null);",
            crate::design::script_literal(&vec![json!({
                "id": stuck_id,
                "kind": "fact",
                "text": "修订号已满",
                "tags": [],
                "updated_at": 100
            })])
        );
        let error = memory_status_error("清空失败：记忆修订号溢出");
        assert_eq!(script, format!("{refresh}{error}"), "{script}");
        assert!(script.starts_with("window.applyMemories("), "必须先刷新剩余列表：{script}");
        assert!(script.ends_with(&error), "之后必须回推清空失败状态：{script}");
        assert_eq!(script.matches("window.applyMemories(").count(), 1, "{script}");
        assert_eq!(script.matches("window.setMemoryStatus('error',").count(), 1, "{script}");
        assert!(!script.contains(&removed.id) && !script.contains("先被墓碑化"), "已墓碑化条目不得继续显示：{script}");
        let _ = std::fs::remove_dir_all(&root);
    }
}
