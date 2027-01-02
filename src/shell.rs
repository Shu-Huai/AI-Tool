//! Tauri 窗口壳：五个窗口（bar/result/quick/full/settings）由 Tauri 管理，
//! 页面经自定义协议 `aitool://localhost/<view>` 提供；Rust→页面用 `eval`，
//! 页面→Rust 统一走 `page_message` command（初始化脚本给页面补的是 `window.aitoolIpc`）。
//!
//! 旧的 Win32 control 窗口仍留作消息泵：WM_TIMER（30ms 划词节拍与流式搬运）
//! 和低层键鼠钩子仍靠它；全局快捷键与托盘已改由 Tauri 插件/内置 tray 接管，
//! Tauri 的事件循环会顺手把它的消息派发掉。

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::{Mutex, OnceLock};
use tauri::window::{Effect, EffectsBuilder};
use tauri::{Manager, WebviewUrl, WebviewWindow, WebviewWindowBuilder};

/// 设置里的外观偏好（0 跟随系统、1 浅色、2 深色）。自定义协议回调可能不在主线程，
/// 读不了 thread-local 的 `APP`，所以这里单独存一份，由服务端渲染页面时读取。
static THEME_PREFERENCE: AtomicU8 = AtomicU8::new(0);

pub fn set_theme_preference(preference: &str) {
    let value = match crate::theme::Preference::parse(preference) {
        crate::theme::Preference::Light => 1,
        crate::theme::Preference::Dark => 2,
        crate::theme::Preference::System => 0,
    };
    THEME_PREFERENCE.store(value, Ordering::Relaxed);
}

pub fn theme_preference() -> &'static str {
    match THEME_PREFERENCE.load(Ordering::Relaxed) {
        1 => "light",
        2 => "dark",
        _ => "system",
    }
}

/// 显式选了浅色/深色时，窗口标题栏也跟着定下来；跟随系统就交还给 Tauri（None）。
pub fn window_theme() -> Option<tauri::Theme> {
    match theme_preference() {
        "light" => Some(tauri::Theme::Light),
        "dark" => Some(tauri::Theme::Dark),
        _ => None,
    }
}

fn pages() -> &'static Mutex<HashMap<&'static str, String>> {
    static PAGES: OnceLock<Mutex<HashMap<&'static str, String>>> = OnceLock::new();
    PAGES.get_or_init(|| Mutex::new(HashMap::new()))
}

/// 更新某个视图下次加载时要用的整页 HTML。
pub fn set_page(view: &'static str, html: &str) {
    if let Ok(mut pages) = pages().lock() {
        pages.insert(view, html.to_owned());
    }
}

pub fn clear_pages() {
    if let Ok(mut pages) = pages().lock() {
        pages.clear();
    }
}

pub fn page_url(view: &'static str) -> tauri::Url {
    format!("aitool://localhost/{view}")
        .parse()
        .expect("aitool page url")
}

/// 已经建好的窗口在 Windows 上走 `http://aitool.localhost`（WebView2 只认 http(s)）；
/// 自定义协议原样留给初始的 `WebviewUrl::CustomProtocol`，由 Tauri 自己转换。
pub fn runtime_url(view: &str) -> tauri::Url {
    #[cfg(windows)]
    let url = format!("http://aitool.localhost/{view}");
    #[cfg(not(windows))]
    let url = format!("aitool://localhost/{view}");
    url.parse().expect("aitool runtime url")
}

pub fn view_name(label: &str) -> Option<&'static str> {
    match label {
        "bar" => Some("bar"),
        "result" => Some("result"),
        "quick" => Some("quick"),
        "full" => Some("full"),
        "settings" => Some("settings"),
        _ => None,
    }
}

pub fn page_for(view: &str) -> String {
    let html = pages()
        .lock()
        .ok()
        .and_then(|pages| pages.get(view).cloned())
        .unwrap_or_else(|| {
            "<!doctype html><html><head><meta charset=\"utf-8\"></head><body></body></html>"
                .to_owned()
        });
    crate::theme::themed_html(&html, theme_preference())
}

/// 与旧 `build_view` 同一个 WebView2 缓存目录（测试用 `WEBVIEW2_USER_DATA_FOLDER` 隔离）。
fn profile_dir() -> Option<PathBuf> {
    if let Some(path) = std::env::var_os("WEBVIEW2_USER_DATA_FOLDER").filter(|path| !path.is_empty()) {
        return Some(PathBuf::from(path));
    }
    std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
        .map(|path| path.join("AI Tool").join("WebView2"))
}

/// 页面脚本统一依赖 `aitoolIpc.postMessage`。不能覆盖 `window.ipc`：那是 wry 注入的
/// 原生 IPC 桥，Tauri 自己的 invoke 还要走它（`window.__TAURI_INTERNALS__.postMessage`），
/// 覆盖后会递归或让 Tauri 的调用失效。
pub const IPC_SHIM: &str = "window.aitoolIpc = { postMessage: function(value){ try { var message = JSON.parse(value); window.__TAURI__.core.invoke('page_message', { message: message }).catch(function(error){ console.error('page_message failed', error); }); } catch (error) { console.error('bad page message', error); } } };";

fn echarts_script() -> String {
    [
        "(function(){var run=function(){",
        include_str!("../assets/vendor/echarts.min.js"),
        "};if(document.documentElement){run();}else{document.addEventListener('DOMContentLoaded',run,{once:true});}})();",
    ]
    .concat()
}

/// MathJax 配置必须在 bundle 执行前写好。bundle 要等文档根节点出现后再执行：
/// MathJax 4 启动时会立刻往 `document` 追加 `<style id="MJX-lb-styles">`，若在初始化脚本里
/// 直接运行，document 还没有 `<html>`，这个 style 会占掉唯一的文档元素位置，解析器随后
/// 报 "Only one element on document allowed"，整个页面只剩一条 style，窗口就是空白。
/// 另给 [sre]/[mathmaps] 显式绝对地址：a11y/speech 启动时会用 `new URL(相对路径, location)`
/// 解析它们，而 with_html 测试页的 location 是 about:blank，不能当基址。
pub(crate) fn mathjax_script() -> String {
    [
        // 真机页面在 http(s)://aitool.localhost 下，解析结果与默认路径一致。
        "(function(){var origin=(location.protocol==='http:'||location.protocol==='https:')?location.origin:'http://aitool.localhost';window.MathJax={startup:{typeset:false},svg:{fontCache:'local'},options:{enableMenu:false},loader:{paths:{sre:origin+'/sre',mathmaps:origin+'/mathmaps'}}};})();",
        "(function(){var run=function(){",
        include_str!("../assets/vendor/mathjax-tex-svg.min.js"),
        "};if(document.documentElement){run();}else{document.addEventListener('DOMContentLoaded',run,{once:true});}})();",
    ]
    .concat()
}

fn hwnd_of(window: &WebviewWindow) -> windows_sys::Win32::Foundation::HWND {
    window
        .hwnd()
        .map(|handle| handle.0 as windows_sys::Win32::Foundation::HWND)
        .unwrap_or(std::ptr::null_mut())
}

/// 在 `.setup` 里预创建的一个窗口（此时 APP 可能还没装好，页面脚本等页面加载完再发）。
/// 必须在主线程、setup 内调用：Tauri 2 在同步 command/事件里建窗会死锁。
pub fn create(app: &tauri::AppHandle, view: &'static str, login_launch: bool) -> Result<WebviewWindow, String> {
    let _ = login_launch;
    let floating = matches!(view, "bar" | "result" | "quick");
    let result_only = matches!(view, "result" | "quick");
    let (title, width, height) = match view {
        "bar" => ("划词工具条", crate::design::BAR_SIZE.0 as f64, crate::design::BAR_SIZE.1 as f64),
        "result" => ("AI Tool", crate::design::PANEL_SIZE.0 as f64, crate::design::PANEL_SIZE.1 as f64),
        "quick" => ("快捷聊天", crate::design::PANEL_SIZE.0 as f64, crate::design::PANEL_SIZE.1 as f64),
        "full" => ("AI Tool", crate::full::SIZE.0 as f64, crate::full::SIZE.1 as f64),
        "settings" => ("AI Tool · 设置", crate::preferences::SIZE.0 as f64, crate::preferences::SIZE.1 as f64),
        other => return Err(format!("未知的窗口视图：{other}")),
    };
    let mut builder = WebviewWindowBuilder::new(app, view, WebviewUrl::CustomProtocol(page_url(view)))
        .title(title)
        .inner_size(width, height)
        .visible(false)
        .transparent(floating)
        .decorations(!floating)
        // 无边框窗口的原生阴影自带一圈 1px 边框；浮窗已有 CSS 描边和圆角，再叠一层就会出现双边缘。
        .shadow(!floating)
        .resizable(true)
        .always_on_top(floating)
        .skip_taskbar(floating)
        .focusable(view != "bar")
        .theme(window_theme())
        .initialization_script(IPC_SHIM);
    if result_only || view == "full" {
        builder = builder
            .initialization_script(include_str!("../assets/vendor/highlight.min.js"))
            .initialization_script(echarts_script())
            .initialization_script(include_str!("../assets/vendor/mermaid.min.js"))
            .initialization_script(mathjax_script())
            .initialization_script(include_str!("../assets/math.js"))
            .initialization_script(include_str!("../assets/rich.js"));
    }
    if floating {
        // 系统实时亚克力会模糊窗口后面的真实内容；页面必须透明，只叠一层半透明染色。
        builder = builder.effects(EffectsBuilder::new().effect(Effect::Acrylic).build());
    }
    if let Some(dir) = profile_dir() {
        let _ = std::fs::create_dir_all(&dir);
        builder = builder.data_directory(dir);
    }
    let label = view;
    builder = builder
        .on_navigation(move |url| {
            if url.as_str() == "about:blank" {
                return true;
            }
            let scheme_ok = match url.scheme() {
                "aitool" => true,
                "http" => url.host_str() == Some("aitool.localhost"),
                _ => false,
            };
            scheme_ok && url.path().trim_start_matches('/').trim_end_matches('/') == label
        })
        .on_new_window(|_, _| tauri::webview::NewWindowResponse::Deny)
        .on_page_load(move |_window, payload| {
            if matches!(payload.event(), tauri::webview::PageLoadEvent::Finished) {
                crate::view_loaded(view);
            }
        });
    let window = builder.build().map_err(|error| format!("{view} 窗口建不出来：{error}"))?;
    let hwnd = hwnd_of(&window);
    if floating && !crate::ui::round_window(hwnd) {
        crate::selection::diagnostic(&format!("{view} 窗口圆角不可用，退回直角"));
    }
    let handler = window.clone();
    window.on_window_event(move |event| {
        if let tauri::WindowEvent::CloseRequested { api, .. } = event {
            api.prevent_close();
            let window = hwnd_of(&handler);
            crate::APP.with(|slot| {
                if let Some(app) = slot.get() {
                    if window == app.bar || window == app.full.window() || window == app.result.window || window == app.quick.window || window == app.preferences.window() {
                        unsafe { app.hide(window) };
                    }
                }
            });
        }
    });
    Ok(window)
}

pub fn window_handle(window: &WebviewWindow) -> windows_sys::Win32::Foundation::HWND {
    hwnd_of(window)
}

/// 让某个视图的窗口加载当前 page 表里的 HTML。
pub fn navigate(window: &WebviewWindow, view: &'static str) -> bool {
    if let Some(host) = window.app_handle().get_webview_window(view) {
        let _ = host.navigate(runtime_url(view));
        return true;
    }
    false
}

#[cfg(test)]
mod tests {
    #[test]
    fn floating_windows_disable_the_tauri_shadow() {
        let source = include_str!("shell.rs");
        let undecorated = [".decorations(", "!floating)"].concat();
        let without_shadow = [".shadow(", "!floating)"].concat();
        assert!(
            source.contains(&undecorated) && source.contains(&without_shadow),
            "Tauri 的无边框阴影会额外画一圈 1px 边框，浮窗只保留页面自己的描边"
        );
    }

    #[test]
    fn floating_windows_use_a_transparent_acrylic_backdrop() {
        let source = include_str!("shell.rs");
        let transparent = [".transparent(", "floating)"].concat();
        let acrylic = [
            ".effects(EffectsBuilder::new().effect(Effect::Acrylic).build())",
        ]
        .concat();
        assert!(
            source.contains(&transparent),
            "浮窗需要透明 WebView 才能露出系统亚克力底"
        );
        assert!(
            source.contains(&acrylic),
            "浮窗底要由 Windows Acrylic 实时模糊后面的窗口内容"
        );
    }

    #[test]
    fn mathjax_bundle_waits_until_the_document_element_exists() {
        let script = super::mathjax_script();
        let config = script.find("window.MathJax={").expect("缺少 MathJax 配置");
        let bundle = script.find("var run=function(){").expect("缺少延迟执行的 bundle 包装");
        let deferred = "};if(document.documentElement){run();}else{document.addEventListener('DOMContentLoaded',run,{once:true});}})();";
        assert!(config < bundle, "MathJax 配置必须在 bundle 之前写入");
        assert!(
            script.ends_with(deferred),
            "MathJax 不能在 documentElement 出现前执行，否则启动样式会占掉文档根节点导致白屏"
        );
    }
}
