//! 设置窗口：模型、语言、密钥、同步，四组一页。
//!
//! 和完整窗口一样，首次打开才建；关掉只是隐藏。保存写回
//! `%APPDATA%\AI Tool\settings.json`，界面里显示的都是这份文件的真值。

use super::{build_view, create_window, place_process_window, App, CLASS};
use crate::design::{self, SettingsPage};
use crate::selection;
use crate::settings::Settings;
use std::cell::{Cell, RefCell};
use std::ptr::null_mut;
use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::UI::WindowsAndMessaging::*;

/// 设置窗口的逻辑尺寸（原型 1120 宽，但设置页不需要那么宽）。
const SIZE: (i32, i32) = (980, 700);

/// 后台「测试端点」跑完后回界面线程的消息。
pub const PROBE_DONE: u32 = WM_APP + 3;

/// 「测试端点」的结果先放这儿，界面线程收到消息再来取。
///
/// 不能用 `APP` 这个 thread_local：工作线程看不到界面线程的那一份。
static PROBE: std::sync::Mutex<Option<Result<String, String>>> = std::sync::Mutex::new(None);

/// 取走最近一次探测结果；没有就返回 `None`。
pub fn take_probe() -> Option<Result<String, String>> {
    PROBE.lock().ok().and_then(|mut slot| slot.take())
}

pub struct Preferences {
    window: Cell<HWND>,
    view: RefCell<Option<wry::WebView>>,
}

impl Preferences {
    pub fn new() -> Self {
        Self {
            window: Cell::new(null_mut()),
            view: RefCell::new(None),
        }
    }

    pub fn window(&self) -> HWND {
        self.window.get()
    }

    fn run_script(&self, script: &str) {
        if let Some(view) = self.view.borrow().as_ref() {
            let _ = view.evaluate_script(script);
        }
    }

    fn reload(&self, html: &str) {
        // 设置页每次打开都按当前配置重画：换掉整层渲染比逐字段对齐省事。
        *self.view.borrow_mut() = None;
        let Some(window) = Some(self.window.get()).filter(|window| !window.is_null()) else {
            return;
        };
        unsafe {
            let mut client = RECT::default();
            GetClientRect(window, &mut client);
            if let Some(view) = build_view(window, html, client.right, client.bottom, "settings") {
                *self.view.borrow_mut() = Some(view);
            } else {
                selection::diagnostic("设置窗口的 WebView 起不来");
            }
        }
    }

    pub fn show_status(&self, result: &Result<String, String>) {
        let (tone, text) = match result {
            Ok(answer) => ("ok", format!("端点可用，模型回了：{answer}")),
            Err(reason) => ("error", format!("端点连不上：{reason}")),
        };
        let text = serde_json::to_string(&text).unwrap_or_else(|_| "\"\"".to_owned());
        let tone = serde_json::to_string(tone).unwrap_or_else(|_| "\"error\"".to_owned());
        self.run_script(&format!("window.setStatus({tone},{text});"));
    }
}

/// 打开设置窗口：已有就前置并刷新，没有就创建。返回是否成功。
pub fn open(app: &App) -> bool {
    unsafe {
        if app.preferences.window.get().is_null() && !create(app) {
            return false;
        }
        let window = app.preferences.window.get();
        ShowWindow(window, SW_SHOWNORMAL);
        let _ = SetForegroundWindow(window);
    }
    render(app);
    true
}

/// 按当前配置重画设置页。
pub fn render(app: &App) {
    let settings = app.settings().unwrap_or_default();
    let html = design::settings_page(&SettingsPage {
        endpoint: &settings.endpoint,
        api_key: &settings.api_key,
        model: &settings.model,
        provider_params: &params_text(&settings),
        language: &settings.language,
        status: "",
    });
    app.preferences.reload(&html);
}

fn params_text(settings: &Settings) -> String {
    if settings.provider_params.is_empty() {
        String::new()
    } else {
        serde_json::to_string(&settings.provider_params).unwrap_or_default()
    }
}

/// 页面发来的消息：保存、测试、回到会话。
pub fn handle(app: &App, message: &serde_json::Value) {
    match message["kind"].as_str() {
        Some("save") => save(app, message),
        Some("test") => test(app),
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

/// 把页面上的值写回配置文件，成功后刷新内存里的那一份。
fn save(app: &App, message: &serde_json::Value) {
    let text = |key: &str| message[key].as_str().unwrap_or("").trim().to_owned();
    let endpoint = text("endpoint");
    let api_key = text("api_key");
    let model = text("model");
    let language = text("language");
    if endpoint.is_empty() || model.is_empty() {
        app.preferences.show_status(&Err("端点与模型都要填。".to_owned()));
        return;
    }
    let raw = message["provider_params"].as_str().unwrap_or("").trim();
    let provider_params = if raw.is_empty() {
        serde_json::Map::new()
    } else {
        match serde_json::from_str::<serde_json::Map<String, serde_json::Value>>(raw) {
            Ok(map) => map,
            Err(error) => {
                app.preferences
                    .show_status(&Err(format!("额外请求参数不是合法的 JSON 对象：{error}")));
                return;
            }
        }
    };
    let mut settings = app.settings().unwrap_or_default();
    settings.endpoint = endpoint;
    settings.api_key = api_key;
    settings.model = model;
    settings.language = language;
    settings.provider_params = provider_params;
    let path = Settings::path();
    match settings.save_to(&path) {
        Ok(()) => {
            app.set_settings(settings);
            app.preferences
                .show_status(&Ok(format!("已保存到 {}", path.display())));
        }
        Err(error) => app
            .preferences
            .show_status(&Err(format!("写入 {} 失败：{error}", path.display()))),
    }
}

/// 真的发一次最小请求，确认端点、密钥、模型三样都对得上。
fn test(app: &App) {
    let Some(settings) = app.settings() else {
        app.preferences.show_status(&Err("读不到配置".to_owned()));
        return;
    };
    app.preferences
        .run_script("window.setStatus(\"wait\",\"正在连接端点…\");");
    let control = app.control as isize;
    std::thread::spawn(move || {
        let stop = std::sync::atomic::AtomicBool::new(false);
        let probe = crate::chat::once(
            &settings,
            crate::chat::Ask::Chat,
            "只回复两个字：可用",
            &[],
            &mut |_| {},
            &stop,
        )
        .map(|report| report.answer.trim().to_owned());
        if let Ok(mut slot) = PROBE.lock() {
            *slot = Some(probe);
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
