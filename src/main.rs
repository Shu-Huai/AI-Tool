#![cfg_attr(not(test), windows_subsystem = "windows")]

mod audience;
mod app_compat;
mod attachments;
mod autostart;
mod chat;
mod clipboard;
mod context;
mod context_hook;
mod dav;
mod design;
mod documents;
mod docx_tool;
mod full;
mod hotkey;
mod html_markdown;
mod ia2;
mod input_watch;
mod intent;
mod java_bridge;
mod java_worker;
mod live;
mod math;
mod memory;
mod memory_sync;
mod memory_semantic;
mod models;
mod native_edit;
mod paste;
mod pdf_tool;
mod picker;
mod pptx_tool;
mod preferences;
mod process;
mod remote_window;
mod selection;
mod session;
mod shell;
mod terminal;
mod tray;
mod settings;
mod sync;
mod tavily;
mod theme;
mod ui;
mod update;
mod render;
mod vault;
mod vault_sync;
mod webdav;
mod xlsx_tool;

use selection::{Outcome, Report, Request, Selection};
use std::cell::{Cell, OnceCell, RefCell};
use std::collections::BTreeMap;
use std::mem::{size_of, zeroed};
use std::ptr::null_mut;
use std::sync::atomic::AtomicBool;
use std::sync::mpsc::{self, Receiver, SyncSender};
use std::sync::Arc;
use std::time::{Duration, Instant};
use theme::Theme;
use tauri::Manager as _;
use tauri_plugin_global_shortcut::{GlobalShortcutExt as _, ShortcutState};
use ui::Painter;
use windows_sys::core::{w, PCWSTR};
use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::Graphics::Gdi::*;
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::HiDpi::*;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::*;
use windows_sys::Win32::UI::Shell::ShellExecuteW;
use windows_sys::Win32::UI::WindowsAndMessaging::*;

const CLASS: PCWSTR = w!("AiToolSelectionSpike");
const MOUSE_DOWN: u32 = WM_APP + 1;
const MOUSE_UP: u32 = WM_APP + 2;
const DEFERRED: u32 = WM_APP + 4;
/// 划词工具条的动作：页面经 IPC 发来，回到消息循环再执行。
const BAR_ACTION: u32 = WM_APP + 5;
const BAR_TRANSLATE: usize = 1;
const BAR_SEARCH: usize = 2;
const BAR_EXPLAIN: usize = 3;
const BAR_HIDE: usize = 4;
/// 全局 Esc：收起当前可见的小窗与浮条。
const DISMISS: u32 = WM_APP + 6;
const TRANSLATE: u16 = 101;
const SEARCH: u16 = 102;
const EXPLAIN: u16 = 103;
const PIN: u16 = 104;
const QUICK: u16 = 105;
const EXIT: u16 = 106;
/// 界面层搬运流式事件的定时器。和划词轮的 30 毫秒节拍分开，各管各的。
const STREAM_STEP: usize = 2;
/// 刚打开的小窗，前台还没切过来的这段时间不算失去焦点。
const FOCUS_SETTLE: Duration = Duration::from_millis(250);
thread_local! {
    static APP: OnceCell<App> = const { OnceCell::new() };
    /// 网页回调里不能直接建窗口：WebView2 在自己的回调里重入会拿到空白页。
    /// 这里记下要做的事，PostMessage 回消息循环里再做。
    static PENDING: std::cell::RefCell<Option<Deferred>> = const { std::cell::RefCell::new(None) };
    /// 最近一次鼠标事件的系统时间（`MSLLHOOKSTRUCT.time`）。
    /// `GetMessageTime` 在投递出来的消息里拿不到点击时刻，双击/三击的间隔就判不准。
    static EVENT_TIME: std::cell::Cell<u32> = const { std::cell::Cell::new(0) };
}

/// 需要在消息循环里执行的界面动作。
enum Deferred {
    Full,
    FullSession(String),
    Settings,
    NewConversation(&'static str),
    Attachments { view: &'static str, token: u64, remaining: usize, byte_budget: usize },
}

struct AttachmentReply {
    view: &'static str,
    token: u64,
    sequence: u64,
    files: Result<Vec<serde_json::Value>, String>,
}

/// 一次输入框粘贴的结果：附件（剪贴板图片或复制的文件）或一段文本（Markdown/纯文本）。
struct PasteReply {
    view: &'static str,
    token: u64,
    result: Result<paste::Pasted, String>,
}

/// 一句普通输入正在等意图分类：回来后还要按这个快照决定要不要发出。
struct IntentJob {
    token: u64,
    navigation: u64,
    text: String,
    uploads: Vec<attachments::Upload>,
    entry: vault::Entry,
    existing: Option<String>,
}

struct IntentReply {
    view: &'static str,
    token: u64,
    plan: intent::Plan,
}

/// 每个视图的页面导航代次（新建/切换会话时递增）。
#[derive(Default)]
struct IntentNavigation {
    generations: RefCell<std::collections::BTreeMap<&'static str, u64>>,
}

impl IntentNavigation {
    fn current(&self, view: &'static str) -> u64 {
        self.generations.borrow().get(view).copied().unwrap_or(0)
    }

    fn advance(&self, view: &'static str) {
        let mut generations = self.generations.borrow_mut();
        let next = generations.get(view).copied().unwrap_or(0).wrapping_add(1);
        generations.insert(view, next);
    }

    fn accepts(&self, view: &'static str, navigation: u64) -> bool {
        self.current(view) == navigation
    }
}

#[cfg(test)]
mod intent_navigation_tests {
    use super::IntentNavigation;

    #[test]
    fn navigation_only_invalidates_the_view_that_moved() {
        let navigation = IntentNavigation::default();
        let pending = navigation.current("result");
        assert!(navigation.accepts("result", pending));

        navigation.advance("result");
        assert!(!navigation.accepts("result", pending));
        assert!(navigation.accepts("quick", navigation.current("quick")));
        assert!(navigation.accepts("result", navigation.current("result")));
    }
}

#[derive(Clone, Copy)]
struct Probe {
    request: Request,
    source: HWND,
    ready: Instant,
}

#[derive(Clone, Copy)]
struct MousePress {
    point: POINT,
    target: HWND,
    time: u32,
    /// 按下时鼠标是 I 型光标：点位下面是可选中文本。
    text_cursor: bool,
    /// 这一串连击里的第几下：第 2 下取词，第 3 下取整行/整段。
    clicks: u8,
}

/// 这次抬手算哪种取词手势：拖选永远算；连击按第几下分——第二下取词，
/// 第三下取整行/整段，和 Windows 上的习惯一致。
fn gesture(press: MousePress, end: POINT) -> Option<selection::Gesture> {
    if is_drag(press.point, end) {
        return Some(selection::Gesture::Drag);
    }
    match press.clicks {
        0 | 1 => None,
        2 => Some(selection::Gesture::DoubleClick),
        _ => Some(selection::Gesture::TripleClick),
    }
}

/// 这一下是同一串连击里的第几下；不接着数就从头算一回。
fn clicks_in_chain(previous: Option<MousePress>, chained: bool) -> u8 {
    if chained {
        previous.map_or(1, |first| first.clicks.saturating_add(1))
    } else {
        1
    }
}

fn selects_text(
    press: MousePress,
    end: POINT,
    previous: Option<MousePress>,
    double_click: (u32, u32, u32),
) -> bool {
    is_drag(press.point, end)
        || previous.is_some_and(|first| {
            let (time, radius_x, radius_y) = double_click;
            first.target == press.target
                && press.time.wrapping_sub(first.time) <= time
                && first.point.x.abs_diff(press.point.x) <= radius_x
                && first.point.y.abs_diff(press.point.y) <= radius_y
        })
}

fn is_drag(start: POINT, end: POINT) -> bool {
    start.x.abs_diff(end.x).max(start.y.abs_diff(end.y)) >= 5
}

#[cfg(test)]
mod gesture_tests {
    use super::*;

    fn press(time: u32, x: i32, target: usize) -> MousePress {
        MousePress {
            point: POINT { x, y: -3 },
            target: target as HWND,
            time,
            text_cursor: true,
            clicks: 1,
        }
    }

    #[test]
    fn second_click_in_the_same_control_requests_the_selection() {
        let second = press(1180, -9, 1);
        assert!(selects_text(
            second,
            second.point,
            Some(press(1000, -10, 1)),
            (500, 6, 6)
        ));
    }

    #[test]
    fn gesture_tells_drag_from_click_chains() {
        let drag = MousePress {
            text_cursor: false,
            ..press(1180, -9, 1)
        };
        assert_eq!(
            gesture(drag, POINT { x: 40, y: -3 }),
            Some(selection::Gesture::Drag)
        );
        let mut second = press(1180, -9, 1);
        second.clicks = 2;
        assert_eq!(
            gesture(second, second.point),
            Some(selection::Gesture::DoubleClick)
        );
        assert_eq!(gesture(press(1180, -9, 1), press(1180, -9, 1).point), None);
    }

    #[test]
    fn the_third_click_in_a_chain_asks_for_the_whole_line() {
        let mut third = press(1300, -9, 1);
        third.clicks = clicks_in_chain(Some(MousePress { clicks: 2, ..press(1180, -9, 1) }), true);
        assert_eq!(third.clicks, 3);
        assert_eq!(
            gesture(third, third.point),
            Some(selection::Gesture::TripleClick)
        );
    }

    #[test]
    fn a_new_chain_restarts_at_one_click() {
        assert_eq!(clicks_in_chain(None, true), 1);
        assert_eq!(clicks_in_chain(Some(press(1000, -10, 1)), false), 1);
        assert_eq!(clicks_in_chain(Some(press(1000, -10, 1)), true), 2);
        assert_eq!(clicks_in_chain(Some(MousePress { clicks: 3, ..press(1000, -10, 1) }), true), 4);
    }

    #[test]
    fn isolated_click_or_click_on_another_control_does_not_probe() {
        let click = press(1180, -9, 1);
        for previous in [
            None,
            Some(press(1000, -10, 2)),
            Some(press(200, -10, 1)),
            Some(press(1000, 30, 1)),
        ] {
            assert!(!selects_text(click, click.point, previous, (500, 6, 6)));
        }
    }

    #[test]
    fn dragging_still_probes_without_a_previous_click() {
        assert!(selects_text(
            press(1180, 20, 1),
            POINT { x: 10, y: -3 },
            None,
            (500, 6, 6)
        ));
    }

    #[test]
    fn remote_replayed_mouse_events_still_drive_selection_on_the_controlled_machine() {
        let event = |flags| MSLLHOOKSTRUCT {
            pt: POINT { x: 3, y: -4 },
            mouseData: 0,
            flags,
            time: 1234,
            dwExtraInfo: 0,
        };
        let point = |result: Option<POINT>| result.map(|point| (point.x, point.y));
        let expected = Some((3, -4));
        assert_eq!(point(forwarded_mouse_point(WM_LBUTTONDOWN, &event(0))), expected);
        assert_eq!(point(forwarded_mouse_point(WM_LBUTTONUP, &event(0))), expected);
        assert_eq!(
            point(forwarded_mouse_point(WM_LBUTTONDOWN, &event(LLMHF_INJECTED))),
            expected
        );
        assert_eq!(
            point(forwarded_mouse_point(WM_LBUTTONUP, &event(LLMHF_LOWER_IL_INJECTED))),
            expected
        );
        assert_eq!(
            point(forwarded_mouse_point(WM_RBUTTONDOWN, &event(0))),
            None
        );
        assert_eq!(point(forwarded_mouse_point(WM_MOUSEMOVE, &event(0))), None);
    }
}

/// 刚建好的 WebView 文档还没加载完；这时候发进去的脚本会执行在空白文档上然后丢失。
/// 加载完成前先把脚本攒着，由页面加载事件统一补发。
#[derive(Default)]
struct ViewScripts {
    ready: Cell<bool>,
    pending: RefCell<Vec<String>>,
}

impl ViewScripts {
    /// 换了一页新文档：重新等它加载完成，旧页面的待办也一并丢掉。
    fn reset(&self) {
        self.ready.set(false);
        self.pending.borrow_mut().clear();
    }

    /// 页面已经就绪就返回 true（调用方直接执行）；否则先排队，等加载完成后按顺序取走。
    fn push(&self, script: String) -> bool {
        if self.ready.get() {
            return true;
        }
        self.pending.borrow_mut().push(script);
        false
    }

    /// 页面加载完成：只在第一次调用时返回此前排队的脚本。
    fn loaded(&self) -> Vec<String> {
        if self.ready.replace(true) {
            return Vec::new();
        }
        std::mem::take(&mut *self.pending.borrow_mut())
    }
}

#[cfg(test)]
mod view_scripts_tests {
    use super::ViewScripts;

    #[test]
    fn scripts_sent_before_a_page_loads_wait_in_order_and_replay_once() {
        let scripts = ViewScripts::default();
        assert!(!scripts.push("first".to_owned()));
        assert!(!scripts.push("second".to_owned()));
        assert_eq!(scripts.loaded(), vec!["first".to_owned(), "second".to_owned()]);
        // 就绪后再发的脚本直接执行；重复的加载完成事件不会重放。
        assert!(scripts.push("third".to_owned()));
        assert!(scripts.loaded().is_empty());
        // reload 换了一页后要重新排队。
        scripts.reset();
        assert!(!scripts.push("next page".to_owned()));
        assert_eq!(scripts.loaded(), vec!["next page".to_owned()]);
    }
}

struct Panel {
    window: HWND,
    /// Tauri 的窗口对象：页面加载 / 换页都用它。
    tauri: tauri::WebviewWindow,
    /// 页面已挂上（attach 成功）。None 时脚本先不进队列。
    view: RefCell<Option<tauri::WebviewWindow>>,
    /// 页面文档加载完成前排队的脚本。
    scripts: ViewScripts,
    /// 置顶时只认 Esc 与关闭按钮；未置顶时失去焦点也收起。
    pinned: Cell<bool>,
    /// 打开时刻：刚出现的一小段时间前台还没切过来，不能算「失去焦点」。
    opened: Cell<Option<Instant>>,
    size: Cell<(i32, i32)>,
    /// 这个小窗显示的是哪种内容（翻译/搜索/解释/快捷聊天）。
    kind: Cell<design::PanelKind>,
    /// 原文：小窗重画标题条和原文盒子时要用。
    source: RefCell<String>,
    session_id: RefCell<Option<String>>,
    translation_round: RefCell<Option<String>>,
    transcript: RefCell<PanelTranscript>,
    /// 订阅表里的视图名："result" 或 "quick"。
    name: &'static str,
}

struct App {
    /// Tauri 的应用句柄：取窗口对象（bar 脚本、退出事件循环）用。
    tauri: tauri::AppHandle,
    control: HWND,
    status: HWND,
    bar: HWND,
    bar_source: Cell<HWND>,
    result: Panel,
    quick: Panel,
    /// 完整窗口：首次打开才建，关闭只隐藏。
    full: full::Full,
    /// 设置窗口：首次打开才建，关闭只隐藏。
    preferences: preferences::Preferences,
    sync: sync::Controller,
    updates: update::Controller,
    attachment_sender: mpsc::Sender<AttachmentReply>,
    attachment_replies: Receiver<AttachmentReply>,
    attachment_jobs: RefCell<std::collections::BTreeMap<&'static str, u64>>,
    attachment_sequence: Cell<u64>,
    paste_sender: mpsc::Sender<PasteReply>,
    paste_replies: Receiver<PasteReply>,
    picker_open: Cell<bool>,
    sequence: Cell<u64>,
    press: Cell<Option<(MousePress, HWND)>>,
    previous_click: Cell<Option<MousePress>>,
    pending: Cell<Option<Probe>>,
    active: Cell<Option<Probe>>,
    selected: RefCell<Option<Selection>>,
    requests: SyncSender<Request>,
    reports: Receiver<Report>,
    painter: RefCell<Painter>,
    /// 最近一次推给原生窗口/页面的（外观偏好, 实际模式）：偏好变了要改页面根属性，
    /// 跟随系统时实际模式变了也要重推原生颜色。
    applied_theme: Cell<Option<(&'static str, theme::Mode)>>,
    /// 启动时读到的配置；读不出来就为 None，点翻译时提示去建配置文件。
    settings: RefCell<Option<settings::Settings>>,
    shortcut: Cell<Option<hotkey::Shortcut>>,
    /// 当前这次生成在界面侧的状态。
    live: RefCell<Option<live::Live>>,
    /// 生成序号，用来丢弃上一轮迟到的增量。
    run: Cell<u64>,
    /// 会话存储；目录打不开时为 None，只影响记录不影响翻译。
    vault: RefCell<Option<vault::Vault>>,
    /// 谁在看哪条流。生成结束后按流整体撤销，迟到增量不会点亮视图。
    audience: RefCell<audience::Audience>,
    /// 上一轮写进的是哪个会话，新一轮开始时先把它收尾。
    binding: RefCell<Option<Binding>>,
    /// 换语言重译时记下要改写的会话：这一轮的回答顶替上一版译文。
    replacing: Cell<Option<String>>,
    /// 还没有会话时先记下用户在思考开关上的选择，发出第一轮时按它建会话。
    thinking_pending: RefCell<std::collections::BTreeMap<&'static str, bool>>,
    /// 还没有会话时先记下用户选的审批方式，建会话时写进会话；有会话时以会话为准。
    permission_pending: RefCell<std::collections::BTreeMap<&'static str, vault::ToolPermission>>,
    /// 完整窗口还在欢迎页时先记下用户选的模型；发出第一轮时写进新会话。
    model_pending: RefCell<std::collections::BTreeMap<&'static str, settings::ModelRef>>,
    /// 「用户审批」模式下，那一轮等着的决定通道：页面点允许或拒绝就送回这里。
    approval_answer: RefCell<Option<mpsc::Sender<bool>>>,
    /// 已经回答过的审批卡 token；同一张卡重复点击、迟到的消息不再往通道里塞。
    approval_answered: Cell<Option<u64>>,
    /// 等分类结果的发送请求；每个视图最多一条。
    intent_jobs: RefCell<std::collections::BTreeMap<&'static str, IntentJob>>,
    /// 每个视图的导航代次；切换或新建会话后，旧代次的分类结果必须丢弃。
    intent_navigation: IntentNavigation,
    intent_sender: mpsc::Sender<IntentReply>,
    intent_replies: Receiver<IntentReply>,
    intent_sequence: Cell<u64>,
}

/// 面板当前展示的会话：来自哪个入口、会话 id、挂在哪个视图上。
#[derive(Clone)]
struct Binding {
    id: String,
    /// 视图名（`"result"` / `"quick"`）。两个小窗共用一个会话槽，
    /// 收尾时要先对上号，免得关甲窗把乙窗的会话关掉。
    view: &'static str,
}

fn main() {
    pdf_tool::configure_unicode_font();
    let mut arguments = std::env::args_os().skip(1);
    let command = arguments.next();
    let mut update_result = None;
    // 系统按启动项拉起时不弹主界面，只留在托盘。
    let login_launch = autostart::is_login_launch(command.as_deref());
    match command.as_deref().and_then(std::ffi::OsStr::to_str) {
        Some(java_worker::COMMAND) => {
            java_worker::run(arguments.map(|argument| argument.to_string_lossy().into_owned()));
            return;
        }
        Some(update::HELPER_COMMAND) => {
            update::run_helper(arguments);
            return;
        }
        Some(update::RESULT_COMMAND) => {
            update_result = arguments.next().and_then(|value| value.into_string().ok());
            if let Some(folder) = arguments.next() {
                update::cleanup_after_restart(folder.into());
            }
        }
        _ => {}
    }
    if let Err(error) = run(update_result.as_deref(), login_launch) {
        let message = wide(&error.to_string());
        unsafe {
            MessageBoxW(
                null_mut(),
                message.as_ptr(),
                w!("划词原型无法启动"),
                MB_ICONERROR,
            );
        }
    }
}

fn run_tray_command(command: tray::Command) {
    APP.with(|slot| {
        if let Some(app) = slot.get() {
            unsafe { app.command(command); }
        }
    });
}

fn run(update_result: Option<&str>, login_launch: bool) -> std::io::Result<()> {
    let owned = update_result.map(str::to_owned);
    tauri::Builder::default()
        // 单实例插件必须是链上的第一个插件；后开的进程把命令行转给已有实例后退出。
        .plugin(tauri_plugin_single_instance::init(|_app, argv, _cwd| {
            // 自启时已经有实例在跑：什么都不做，别把主界面顶到用户眼前。
            if argv.iter().skip(1).any(|argument| argument == autostart::FLAG) {
                return;
            }
            App::with(|app| unsafe { app.open_full(); });
        }))
        .plugin(
            tauri_plugin_global_shortcut::Builder::new()
                .with_handler(|app, _shortcut, event| {
                    if event.state != ShortcutState::Pressed {
                        return;
                    }
                    // 插件的回调不在主线程：排回主线程再读 APP、开窗。
                    let _ = app.run_on_main_thread(|| {
                        App::with(|app| unsafe {
                            if GetForegroundWindow() != app.preferences.window()
                                || !app.preferences.capturing_shortcut()
                            {
                                app.open_quick();
                            }
                        });
                    });
                })
                .build(),
        )
        .plugin(
            tauri_plugin_autostart::Builder::new()
                .app_name("AI Tool")
                .arg(autostart::FLAG)
                .build(),
        )
        .register_uri_scheme_protocol("aitool", |_ctx, request| {
            let path = request.uri().path().trim_start_matches('/');
            let html = shell::page_for(path);
            tauri::http::Response::builder()
                .header("Content-Type", "text/html; charset=utf-8")
                .body(html.into_bytes())
                .unwrap()
        })
        .invoke_handler(tauri::generate_handler![page_message])
        .setup(move |tapp| {
            if let Err(error) = unsafe { start_engine(tapp, owned.as_deref(), login_launch) } {
                return Err(error.into());
            }
            Ok(())
        })
        .run(tauri::generate_context!())
        .map_err(std::io::Error::other)?;
    unsafe { App::with(|app| app.close_renderers()); }
    Ok(())
}

/// 页面统一的消息入口：按窗口 label 分发到旧的视图处理函数。
#[tauri::command]
fn page_message(window: tauri::WebviewWindow, message: serde_json::Value) {
    let Some(view) = shell::view_name(window.label()) else {
        selection::diagnostic(&format!("页面消息来自未知视图（{}）", window.label()));
        return;
    };
    APP.with(|slot| {
        let Some(app) = slot.get() else { return; };
        unsafe {
            if matches!(view, "result" | "quick" | "full") && message["kind"] == "link" {
                if let Some(url) = message["url"].as_str().filter(|url| render::web_url(url)) {
                    ShellExecuteW(null_mut(), w!("open"), wide(url).as_ptr(), std::ptr::null(), std::ptr::null(), SW_SHOWNORMAL);
                }
                return;
            }
            match view {
                "result" | "quick" => app.panel_message(view, &message),
                "full" => full::handle(app, &message),
                "settings" => preferences::handle(app, &message),
                "bar" => app.bar_message(&message),
                _ => {}
            }
        }
    });
}

unsafe fn start_engine(
    tapp: &mut tauri::App,
    update_result: Option<&str>,
    login_launch: bool,
) -> std::io::Result<()> {
    let handle = tapp.handle().clone();
    unsafe {
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        let instance = GetModuleHandleW(std::ptr::null());
        let mut painter = Painter::new(Theme::system())
            .ok_or_else(|| std::io::Error::other("无法创建界面画刷，可能 GDI 资源不足"))?;
        let class = WNDCLASSW {
            lpfnWndProc: Some(window_proc),
            hInstance: instance,
            lpszClassName: CLASS,
            hCursor: LoadCursorW(null_mut(), IDC_ARROW),
            hIcon: LoadIconW(null_mut(), IDI_APPLICATION),
            hbrBackground: painter.background_brush(),
            ..zeroed()
        };
        if RegisterClassW(&class) == 0 {
            return Err(std::io::Error::last_os_error());
        }
        // 配置读不出来不算致命：窗口照常起来，点翻译时再提示去建配置文件。
        let settings = match settings::Settings::load_or_create() {
            Ok(settings) => Some(settings),
            Err(error) => {
                eprintln!("读取配置失败：{error}");
                None
            }
        };
        // 页面/标题栏/原生控件都按设置里的外观偏好起第一屏；跟随系统时保留系统解析。
        let preference = settings.as_ref().map(|settings| settings.theme.as_str()).unwrap_or("system");
        shell::set_theme_preference(preference);
        if !painter.retheme(Theme::from_preference(preference)) {
            selection::diagnostic("切换原生界面配色失败，沿用系统外观");
        }
        // 启动项跟着配置走：程序升过级或换了位置，旧登记也要改成当前这份。
        if let Some(settings) = settings.as_ref() {
            if let Err(error) = autostart::reconcile(&handle, settings.launch_at_login) {
                selection::diagnostic(&format!("开机自启没能对齐系统启动项：{error}"));
            }
        }
        // 会话目录打不开不挡翻译：窗口照常，只是这轮没有记录。
        let sessions = {
            let path = session::root(&settings::Settings::path());
            match vault::Vault::open(&path) {
                Ok(store) => Some(store),
                Err(error) => {
                    selection::diagnostic(&format!(
                        "会话目录不可用（{}）：{error}",
                        path.display()
                    ));
                    None
                }
            }
        };
        let (requests, worker_requests) = mpsc::sync_channel(1);
        let (worker_reports, reports) = mpsc::channel();
        let control = create_window(
            0,
            CLASS,
            "AI Tool 划词原型",
            WS_OVERLAPPEDWINDOW,
            [CW_USEDEFAULT, CW_USEDEFAULT, 1, 1],
            null_mut(),
        )?;
        // 类登记时画刷还是系统外观那套；换成设置里的偏好后把类底色也指过去。
        SetClassLongPtrW(
            control,
            GCLP_HBRBACKGROUND as i32,
            painter.background_brush() as isize,
        );
        // 窗口建出来才知道它在哪块屏、那块屏多少 DPI；
        // 先用占位尺寸创建，再按真实 DPI 放大并居中。
        place_process_window(control, ui::metric::CONTROL_SIZE);
        let clipboard_owner = control as usize;
        std::thread::spawn(move || {
            selection::run(worker_requests, worker_reports, clipboard_owner)
        });
        let dpi = GetDpiForWindow(control).max(96);
        let scale = |rect: [i32; 4]| -> [i32; 4] {
            [
                ui::scale(rect[0], dpi),
                ui::scale(rect[1], dpi),
                ui::scale(rect[2], dpi),
                ui::scale(rect[3], dpi),
            ]
        };
        child(
            control,
            w!("STATIC"),
            "到其他应用拖选或双击一段测试文字。",
            0,
            0,
            scale([16, 18, 470, 26]),
        )?;
        let instructions = child(
            control,
            w!("STATIC"),
            "关闭此控制窗退出原型。",
            0,
            0,
            scale([16, 48, 470, 26]),
        )?;
        let status = create_window(
            0,
            w!("STATIC"),
            "等待划词",
            WS_CHILD | WS_VISIBLE,
            scale([16, 83, 475, 42]),
            control,
        )?;
        child(
            control,
            w!("BUTTON"),
            "打开快捷小窗",
            QUICK,
            0,
            scale([16, 133, 130, 32]),
        )?;
        child(
            control,
            w!("BUTTON"),
            "退出",
            EXIT,
            0,
            scale([158, 133, 90, 32]),
        )?;

        // 五个窗口由 Tauri 在 setup 阶段一次预建（事后在同步回调里建窗会死锁）。
        // 页面内容走 page 表 + 自定义协议，navigate 后等 on_page_load 再补发脚本。
        shell::set_page(
            "bar",
            &design::toolbar_page(settings.as_ref().is_some_and(settings::Settings::search_configured)),
        );
        let make = |view: &'static str| shell::create(&handle, view, login_launch);
        let bar_window = make("bar").map_err(std::io::Error::other)?;
        let result_window = make("result").map_err(std::io::Error::other)?;
        let quick_window = make("quick").map_err(std::io::Error::other)?;
        let full_window = make("full").map_err(std::io::Error::other)?;
        let settings_window = make("settings").map_err(std::io::Error::other)?;
        let bar = shell::window_handle(&bar_window);
        let result = Panel::new(result_window, "result");
        let quick = Panel::new(quick_window, "quick");
        let full = full::Full::new(full_window);
        let preferences = preferences::Preferences::new(settings_window);

        let (attachment_sender, attachment_replies) = mpsc::channel();
        let (paste_sender, paste_replies) = mpsc::channel();
        let (intent_sender, intent_replies) = mpsc::channel();
        APP.with(|slot| {
            let _ = slot.set(App {
                tauri: handle.clone(),
                control,
                status,
                bar,
                bar_source: Cell::new(null_mut()),
                result,
                quick,
                full,
                preferences,
                sync: sync::Controller::new(),
                updates: update::Controller::new(update_result),
                attachment_sender,
                attachment_replies,
                attachment_jobs: RefCell::new(std::collections::BTreeMap::new()),
                attachment_sequence: Cell::new(0),
                paste_sender,
                paste_replies,
                picker_open: Cell::new(false),
                sequence: Cell::new(0),
                press: Cell::new(None),
                previous_click: Cell::new(None),
                pending: Cell::new(None),
                active: Cell::new(None),
                selected: RefCell::new(None),
                requests,
                reports,
                painter: RefCell::new(painter),
                applied_theme: Cell::new(None),
                settings: RefCell::new(settings),
                shortcut: Cell::new(None),
                live: RefCell::new(None),
                run: Cell::new(vault::now_millis()),
                vault: RefCell::new(sessions),
                binding: RefCell::new(None),
                replacing: Cell::new(None),
                thinking_pending: RefCell::new(std::collections::BTreeMap::new()),
                permission_pending: RefCell::new(std::collections::BTreeMap::new()),
                model_pending: RefCell::new(std::collections::BTreeMap::new()),
                approval_answer: RefCell::new(None),
                approval_answered: Cell::new(None),
                intent_jobs: RefCell::new(std::collections::BTreeMap::new()),
                intent_navigation: IntentNavigation::default(),
                intent_sender,
                intent_replies,
                intent_sequence: Cell::new(0),
                audience: RefCell::new(audience::Audience::new()),
            });
        });
        // 完整窗口和设置窗口先备好第一屏内容（首次需要时再按实际数据重画）。
        App::with(|app| {
            full::mount(app);
            preferences::render(app);
        });
        App::with(|app| app.apply_theme());

        // 状态行要在 App 装好之后才能拿到 Painter，所以放在这里而不是建控件时。
        let _ = set_font(status, ui::metric::FONT_TITLE);

        let hook = SetWindowsHookExW(WH_MOUSE_LL, Some(mouse_hook), instance, 0);
        if hook.is_null() {
            return Err(std::io::Error::last_os_error());
        }
        let keyboard = SetWindowsHookExW(WH_KEYBOARD_LL, Some(keyboard_hook), instance, 0);
        if keyboard.is_null() {
            let _ = UnhookWindowsHookEx(hook);
            return Err(std::io::Error::last_os_error());
        }
        App::with(|app| {
            let configured = app.settings().unwrap_or_default().quick_hotkey;
            for value in [configured.as_str(), hotkey::DEFAULT, hotkey::FALLBACK] {
                let Ok(shortcut) = hotkey::Shortcut::parse(value) else { continue; };
                if app.register_shortcut(shortcut).is_ok() {
                    app.shortcut.set(Some(shortcut));
                    break;
                }
            }
            let hint = match app.shortcut_label() {
                Some(key) => format!("{key} 打开快捷聊天。"),
                None => "全局快捷键不可用，可从托盘打开快捷聊天。".to_owned(),
            };
            set_text(instructions, &hint);
        });
        if SetTimer(control, 1, 30, None) == 0 {
            let _ = UnhookWindowsHookEx(hook);
            return Err(std::io::Error::last_os_error());
        }
        // 托盘图标挂不上不算致命：窗口还能用，只是退出得靠任务栏。
        let shortcut_label = App::with(|app| app.shortcut_label()).flatten();
        if let Err(error) = tray::attach(&handle, control, shortcut_label.as_deref(), run_tray_command) {
            selection::diagnostic(&format!(
                "托盘图标挂不上，关闭窗口后只能用任务管理器退出（{error}）"
            ));
        }
        // 流式事件用单独的节拍搬运：30 毫秒一次，和划词轮互不影响。
        if SetTimer(control, STREAM_STEP, 30, None) == 0 {
            let _ = UnhookWindowsHookEx(hook);
            return Err(std::io::Error::last_os_error());
        }
        // 打开主界面：控制窗只当消息泵，不显示。自启时留在托盘。
        APP.with(|slot| {
            if let Some(app) = slot.get() {
                if !login_launch {
                    app.open_full();
                }
                if let Some(error) = update_result.filter(|result| *result != "ok") {
                    MessageBoxW(app.full.window(), wide(error).as_ptr(), w!("AI Tool 更新"), MB_ICONERROR);
                }
            }
        });
        Ok(())
    }
}

impl App {
    /// 取当前 App；还没装好时返回 None。
    fn with<R>(f: impl FnOnce(&App) -> R) -> Option<R> {
        APP.with(|slot| slot.get().map(f))
    }

    /// 现在的配置副本。保存后换掉内存里的这一份，下一轮直接用新的。
    fn settings(&self) -> Option<settings::Settings> {
        self.settings.borrow().clone()
    }

    fn set_settings(&self, next: settings::Settings) {
        let changed = self.settings.borrow().as_ref() != Some(&next);
        let search = next.search_configured();
        self.preferences.apply_settings(&next, self.shortcut_label().as_deref());
        *self.settings.borrow_mut() = Some(next);
        if changed { self.sync.local_changed(); }
        full::refresh_model(self);
        let script = format!("window.setSearchAvailable?.({search});");
        full::run_view_script(self, &script);
        self.result.run_script(&script);
        self.quick.run_script(&script);
        if let Some(bar) = self.tauri.get_webview_window("bar") {
            let _ = bar.eval(&script);
        }
    }

    /// 把设置里的外观偏好推到窗口和已经打开的页面。幂等：同一偏好同一模式重复调用不重画。
    /// 「跟随系统」时页面与窗口都交还给系统；系统事后切换由 `sync_system_theme` 重推原生部分。
    fn apply_theme(&self) {
        let preference = theme::Preference::parse(
            &self.settings().map(|settings| settings.theme).unwrap_or_else(|| "system".to_owned()),
        );
        let theme = Theme::from_preference(preference.key());
        shell::set_theme_preference(preference.key());
        let previous = self.applied_theme.get();
        let current = (preference.key(), theme.mode());
        self.applied_theme.set(Some(current));
        if !self.painter.borrow_mut().retheme(theme) {
            selection::diagnostic("切换原生界面配色失败，沿用原配色");
        }
        unsafe {
            if !self.control.is_null() {
                SetClassLongPtrW(
                    self.control,
                    GCLP_HBRBACKGROUND as i32,
                    self.painter.borrow().background_brush() as isize,
                );
                self.painter.borrow().apply_title_bar(self.control);
                RedrawWindow(
                    self.control,
                    std::ptr::null(),
                    null_mut(),
                    RDW_INVALIDATE | RDW_ERASE | RDW_ALLCHILDREN | RDW_UPDATENOW,
                );
            }
        }
        let window_theme = shell::window_theme();
        for label in ["bar", "result", "quick", "full", "settings"] {
            if let Some(window) = self.tauri.get_webview_window(label) {
                let _ = window.set_theme(window_theme);
            }
        }
        if previous == Some(current) {
            return;
        }
        let key = serde_json::Value::String(preference.key().to_owned());
        let script = format!(
            "(function(){{document.documentElement.setAttribute('data-theme',{key});if(window.rethemeRich){{try{{window.rethemeRich();}}catch(error){{}}}}}})();"
        );
        self.full.run_script(&script);
        self.preferences.run_script(&script);
        self.result.run_script(&script);
        self.quick.run_script(&script);
        if let Some(window) = self.tauri.get_webview_window("bar") {
            let _ = window.eval(&script);
        }
    }

    /// 系统外观变化（WM_SETTINGCHANGE）：只有「跟随系统」且解析出的模式真的变了才重推。
    fn sync_system_theme(&self) {
        let Some(settings) = self.settings() else { return; };
        if theme::Preference::parse(&settings.theme) != theme::Preference::System {
            return;
        }
        if self.applied_theme.get().map(|(_, mode)| mode) == Some(Theme::system().mode()) {
            return;
        }
        self.apply_theme();
    }

    fn shortcut_label(&self) -> Option<String> {
        self.shortcut.get().map(|shortcut| shortcut.label())
    }

    fn register_shortcut(&self, shortcut: hotkey::Shortcut) -> Result<(), String> {
        let hotkey = shortcut.hotkey().ok_or_else(|| {
            format!("无法注册 {}，可能已被其他程序占用。", shortcut.label())
        })?;
        self.tauri.global_shortcut().register(hotkey).map_err(|error| {
            format!("无法注册 {}，可能已被其他程序占用。（{error}）", shortcut.label())
        })
    }

    fn unregister_shortcut(&self, shortcut: hotkey::Shortcut) {
        if let Some(hotkey) = shortcut.hotkey() {
            let _ = self.tauri.global_shortcut().unregister(hotkey);
        }
    }

    fn save_shortcut(&self, mut settings: settings::Settings) -> Result<(), String> {
        let shortcut = hotkey::Shortcut::parse(&settings.quick_hotkey)?;
        settings.quick_hotkey = shortcut.label();
        let previous = self.shortcut.get();
        let changed = previous != Some(shortcut);
        if changed {
            self.register_shortcut(shortcut)?;
        }
        if let Err(error) = settings.save_to(&settings::Settings::path()) {
            if changed {
                self.unregister_shortcut(shortcut);
            }
            return Err(format!("保存失败：{error}"));
        }
        if changed {
            if let Some(previous) = previous {
                self.unregister_shortcut(previous);
            }
            self.shortcut.set(Some(shortcut));
            if let Some(key) = self.shortcut_label() {
                if let Err(error) = tray::refresh_menu(&self.tauri, Some(&key)) {
                    selection::diagnostic(&format!("托盘菜单的快捷键文字没能更新：{error}"));
                }
            }
        }
        self.set_settings(settings);
        Ok(())
    }

    /// 输入框下方的提示：没有可用默认模型时说清楚，配好了就留空。
    fn compose_hint(&self) -> String {
        match self.settings() {
            Some(settings) if settings.is_configured() => String::new(),
            _ => "还没有可用的默认模型，点左下角「设置」添加供应商并选择默认模型。".to_owned(),
        }
    }

    /// 把设置页检测结果写回发起检测的卡片。
    unsafe fn report_probe(&self) {
        for (probe, result) in preferences::take_probes() {
            self.preferences.show_probe(probe, &result);
        }
    }

    /// 把模型列表拉取结果写回发起请求的供应商卡片。
    unsafe fn report_providers(&self) {
        for fetch in preferences::take_provider_fetches() {
            self.preferences
                .show_provider_models(fetch.page_token, &fetch.provider_id, &fetch.result);
        }
    }

    /// 划词工具条发来的动作。不在网页回调里直接动窗口，回消息循环再执行。
    fn bar_message(&self, message: &serde_json::Value) {
        let code = match message.get("action").and_then(|action| action.as_str()) {
            Some("translate") => BAR_TRANSLATE,
            Some("search") => BAR_SEARCH,
            Some("explain") => BAR_EXPLAIN,
            Some("hide") => BAR_HIDE,
            other => {
                selection::diagnostic(&format!("工具条发来未知动作：{other:?}"));
                return;
            }
        };
        let _ = unsafe { PostMessageW(self.control, BAR_ACTION, code, 0) };
    }

    unsafe fn mouse_down(&self, point: POINT) {
        let target = WindowFromPoint(point);
        let window = GetAncestor(target, GA_ROOT);
        self.press.set(None);
        if window.is_null()
            || [
                self.control,
                self.bar,
                self.result.window,
                self.quick.window,
                self.full.window(),
                self.preferences.window(),
            ]
            .contains(&window)
        {
            self.previous_click.set(None);
            return;
        }
        self.sequence.set(self.sequence.get() + 1);
        self.pending.set(None);
        self.selected.replace(None);
        ShowWindow(self.bar, SW_HIDE);
        if remote_window::contains(target) {
            self.previous_click.set(None);
            return;
        }
        self.press.set(Some((
            MousePress {
                point,
                target,
                time: EVENT_TIME.with(std::cell::Cell::get),
                // 按下的瞬间记下点位是不是文本：双击只在这种情况下才允许读。
                text_cursor: clipboard::text_cursor(),
                // 连击计数在抬起时才知道，先按单下记。
                clicks: 1,
            },
            window,
        )));
    }

    unsafe fn mouse_up(&self, point: POINT) {
        let Some((press, source)) = self.press.take() else {
            return;
        };
        let previous = self.previous_click.take();
        let end_target = WindowFromPoint(point);
        if GetForegroundWindow() != source || GetAncestor(end_target, GA_ROOT) != source {
            if is_drag(press.point, point) {
                set_text(self.status, "检测到拖动，但鼠标所在窗口或前台窗口已变化。");
                selection::diagnostic(&format!(
                    "{} | 手势抬起时窗体已变化 | 按下类={}，抬起类={}",
                    process::name(source),
                    native_edit::window_class(press.target),
                    native_edit::window_class(end_target)
                ));
            }
            return;
        }
        let dpi = GetDpiForWindow(source).max(96);
        let double_click = (
            GetDoubleClickTime(),
            (GetSystemMetricsForDpi(SM_CXDOUBLECLK, dpi).max(1) as u32) / 2,
            (GetSystemMetricsForDpi(SM_CYDOUBLECLK, dpi).max(1) as u32) / 2,
        );
        let stayed_on_control = press.target == end_target;
        let armed = previous.filter(|_| stayed_on_control);
        let chained = selects_text(press, point, armed, double_click);
        // 连击计数：第 2 下取词，第 3 下取整行/整段，和 Windows 上的习惯一致。
        let mut press = press;
        press.clicks = clicks_in_chain(armed, chained);
        selection::diagnostic(&format!(
            "手势 | drag={} previous={} stayed={} 连击={} 间隔={}ms 位移=({},{})",
            is_drag(press.point, point),
            previous.is_some(),
            stayed_on_control,
            press.clicks,
            press.time.wrapping_sub(previous.map_or(press.time, |first| first.time)),
            point.x - press.point.x,
            point.y - press.point.y
        ));
        if !chained {
            if stayed_on_control {
                self.previous_click.set(Some(press));
            }
            return;
        }
        if remote_window::contains(end_target) {
            return;
        }
        let gesture = gesture(press, point);
        let Some(gesture) = gesture else {
            return;
        };
        // 双击取词之后马上三击取整行：把这次按下也留作「上一次点击」，
        // 第三次才会被认成同一串连击，而不是从头开始。
        self.previous_click.set(Some(press));
        // 双击在没选中文本的地方不该有任何可见反应，状态行只对拖选说话。
        if gesture == selection::Gesture::Drag {
            set_text(self.status, "已检测到选区手势，正在读取…");
        }
        self.pending.set(Some(Probe {
            request: Request {
                sequence: self.sequence.get(),
                x: point.x,
                y: point.y,
                source: source as usize,
                target: end_target as usize,
                gesture,
                text_cursor: press.text_cursor,
                input_tick: input_watch::now_tick(),
            },
            source,
            ready: Instant::now() + Duration::from_millis(70),
        }));
    }

    unsafe fn tick(&self) {
        self.close_defocused_panels();
        if IsWindowVisible(self.bar) != 0 && self.dismiss_target().is_none() {
            self.dismiss(self.bar);
        }
        let update = self.updates.poll();
        if update.prompt {
            preferences::open(self);
        }
        if update.changed {
            self.preferences.update_state(&self.updates.view());
        }
        if update.exit {
            self.stop_run();
            self.command(tray::Command::Quit);
            return;
        }
        self.receive_attachments();
        self.receive_pastes();
        self.receive_intents();
        if crate::memory::take_dirty() {
            self.sync.local_changed();
        }
        if self.sync.poll(|| self.settings(), |next| self.apply_synced_settings(next)) {
            self.preferences.webdav_state(&self.sync.view(false));
            self.reconcile_deleted_conversations();
            full::refresh_history(self);
            preferences::push_memories(self);
        }
        while let Ok(report) = self.reports.try_recv() {
            let Some(active) = self.active.take() else {
                continue;
            };
            // 连击没取到文本就等于没发生：不写状态、不弹浮条、不报错。
            if matches!(
                report.request.gesture,
                selection::Gesture::DoubleClick | selection::Gesture::TripleClick
            ) && !matches!(report.outcome, Outcome::Found(_))
            {
                continue;
            }
            if report.request.sequence == self.sequence.get()
                && GetForegroundWindow() == active.source
            {
                self.handle_report(report);
            } else if report.request.sequence == self.sequence.get() {
                set_text(self.status, "读取完成前源窗口已失去焦点，已忽略结果。");
            }
        }
        if self.active.get().is_none() {
            if let Some(probe) = self
                .pending
                .get()
                .filter(|probe| Instant::now() >= probe.ready)
            {
                self.pending.set(None);
                if GetForegroundWindow() == probe.source
                    && self.requests.try_send(probe.request).is_ok()
                {
                    self.active.set(Some(probe));
                }
            }
        }
    }

    fn apply_synced_settings(&self, next: settings::Settings) -> Result<Option<String>, String> {
        // 别的设备改过开机自启：本机的系统启动项也跟着对齐。放在热键分支之前，
        // 免得同步里同时带了两项时，热键那条路提前返回、启动项没对上。
        if let Err(error) = autostart::reconcile(&self.tauri, next.launch_at_login) {
            selection::diagnostic(&format!("同步的开机自启没能写进系统启动项：{error}"));
        }
        let warning = if self.settings().is_some_and(|local| local.quick_hotkey != next.quick_hotkey) {
            match self.save_shortcut(next.clone()) {
                Ok(()) => return Ok(None),
                Err(error) => Some(format!("同步了热键设置，本机继续使用当前热键。{error}")),
            }
        } else { None };
        next.save_to(&settings::Settings::path()).map_err(|error| format!("无法应用同步设置：{error}"))?;
        self.set_settings(next);
        Ok(warning)
    }

    unsafe fn handle_report(&self, report: Report) {
        let elapsed = report.elapsed.as_millis();
        let status = match report.outcome {
            Outcome::Found(selection) => {
                if remote_window::contains(report.request.target as HWND) {
                    return;
                }
                let has_anchor = selection.anchor.is_some();
                let (x, y) = selection
                    .anchor
                    .unwrap_or((report.request.x, report.request.y));
                let count = selection.text.chars().count();
                let lines = selection.text.lines().count();
                let method = selection.method;
                self.selected.replace(Some(selection));
                self.bar_source.set(report.request.source as HWND);
                position(
                    self.bar,
                    POINT { x, y },
                    (design::BAR_SIZE.0, design::BAR_SIZE.1),
                    true,
                    true,
                );
                format!(
                    "{method} 成功 · {count} 字符 · {lines} 行 · {} · {elapsed} ms",
                    if has_anchor {
                        "选区坐标"
                    } else {
                        "鼠标坐标"
                    }
                )
            }
            Outcome::NoPattern => format!("无 UIA TextPattern，兼容读取无结果 · {elapsed} ms"),
            Outcome::NoSelection => format!("UIA 选区为空，兼容读取无结果 · {elapsed} ms"),
            Outcome::Protected => "已跳过密码控件".to_owned(),
            Outcome::Excluded => "已跳过远程控制窗口".to_owned(),
            Outcome::Unavailable => "UI Automation 不可用".to_owned(),
        };
        selection::diagnostic(&format!("读取 | {status}"));
        set_text(self.status, &format!("{status} · {}", report.window_class));
    }

    unsafe fn open_result(&self, id: u16) {
        if id == SEARCH && !self.settings().is_some_and(|settings| settings.search_configured()) {
            return;
        }
        let Some(selection) = self.selected.take() else {
            return;
        };
        let (ask, entry, kind) = match id {
            TRANSLATE => (
                chat::Ask::Translate,
                vault::Entry::Translate,
                design::PanelKind::Translate,
            ),
            SEARCH => (chat::Ask::Search, vault::Entry::Search, design::PanelKind::Search),
            _ => (
                chat::Ask::Explain,
                vault::Entry::Explain,
                design::PanelKind::Explain,
            ),
        };
        let mut rect = RECT::default();
        GetWindowRect(self.bar, &mut rect);
        ShowWindow(self.bar, SW_HIDE);
        // 窗已经开着就先把上一轮按关闭处理：会话落到它自己的槽位，
        // 下面才知道这一次该续哪一段、还是开新的。
        if IsWindowVisible(self.result.window) != 0 {
            self.hide(self.result.window);
        }
        self.result.session_id.take();
        self.result.translation_round.take();
        self.clear_pending_thinking("result");
        self.clear_pending_permission("result");
        // 打开即置顶：置顶时只认 Esc 与关闭按钮，取消置顶后失焦才收起。
        self.result.pinned.set(true);
        self.result.set_content(kind, &selection.text);
        // 恢复时长内续上同入口的会话：上次的结果先留在窗里，新选区接在后面。
        // 超出时长或换了入口就是空窗，从头开始。
        let settings = self.settings();
        let restore_millis = settings.as_ref().map_or(0, settings::Settings::restore_millis);
        let resumed = self.vault.borrow().as_ref()
            .and_then(|vault| vault.resume(entry, vault::now_millis(), restore_millis).ok().flatten());
        // 先把续上的会话挂回面板：思考按钮和「在完整窗口继续」都要立刻读到它。
        self.result.session_id.replace(resumed.as_ref().map(|session| session.id.clone()));
        if kind == design::PanelKind::Translate {
            let latest_translation = resumed.as_ref().and_then(|session| {
                session.messages.iter().rev().find_map(|message| {
                    match &message.reply_kind {
                        Some(vault::ReplyKind::Translation(_)) => message.run_id.clone(),
                        _ => None,
                    }
                })
            });
            self.result.translation_round.replace(latest_translation);
        }
        let direction = settings.as_ref().map(|settings| vault::TranslationDirection {
            source: settings.translation_source(&selection.text).to_owned(),
            target: settings.translation_target(&selection.text).to_owned(),
        });
        // 划词入口在发起时就显示默认的用户消息（「翻译：xxx」「搜索：xxx」「解释：xxx」），
        // 这样初画和忙时不开新请求都不会缺这条输入。
        let input = turn_input(ask, &selection.text, None).unwrap_or_default();
        let transcript = if let Some(direction) = direction.filter(|_| kind == design::PanelKind::Translate) {
            // 翻译窗初画只放原文，译文等 ask 之后随流式一起进来。
            PanelTranscript::translating(resumed.as_ref(), "", &selection.text, direction).with_input(&input)
        } else {
            match resumed.as_ref() {
                Some(session) => PanelTranscript::from_session(session).with_input(&input),
                None => PanelTranscript::from_question(&input),
            }
        };
        // 正在生成时窗照开，只是不抢着发新请求：规则只管开关，不管有没有未完成的会话。
        let busy = self.live.borrow().is_some();
        let notice = if busy {
            render::placeholder("上一轮还在生成，完成后可再次划词。")
        } else {
            String::new()
        };
        self.result.transcript.replace(transcript);
        let conversation = self.result.transcript.borrow().with_answer(&notice);
        let html = self.panel_html(&self.result, kind, &conversation);
        self.result.reload(&html);
        self.result.open(POINT {
            x: rect.left,
            y: rect.top - 8,
        });
        if !busy {
            self.ask(ask, entry, "result", &selection.text, Vec::new());
        }
    }

    /// 小窗整页的 HTML：标题、原文、正文与追问框都按当前内容来。
    fn panel_html(&self, panel: &Panel, kind: design::PanelKind, conversation: &str) -> String {
        let settings = self.settings().unwrap_or_default();
        let (thinking, permission) = match panel.session_id.borrow().as_deref() {
            Some(id) => self.load_session(id).map_or(
                (false, vault::ToolPermission::Auto),
                |session| (
                    session.thinking.unwrap_or(false),
                    session.tool_permission.unwrap_or_default(),
                ),
            ),
            None => (
                self.pending_thinking(panel.name).unwrap_or(false),
                self.pending_permission(panel.name).unwrap_or_default(),
            ),
        };
        design::panel_page_with_state(
            &design::PanelPage {
                kind,
                target: &settings.language,
                pinned: panel.pinned.get(),
                conversation,
            },
            thinking,
            permission,
        )
    }

    /// 拿着划到的文本发起一次真实生成，边收边画。
    ///
    /// 面板已经先显示占位文案再启动请求，所以用户点下按钮就有反馈，
    /// 不用等第一个字出来。
    unsafe fn ask(&self, ask: chat::Ask, entry: vault::Entry, view: &'static str, text: &str, uploads: Vec<attachments::Upload>) -> bool {
        self.start(ask, entry, view, text, None, None, uploads, None, None)
    }

    /// 换目标语言后重译：不新开会话消息，结果顶替上一版译文。
    unsafe fn retranslate(&self, view: &'static str, source: &str) -> bool {
        let panel = self.view_panel(view);
        let existing = panel.session_id.borrow().clone();
        let round = panel.translation_round.borrow().clone();
        self.start(chat::Ask::Translate, vault::Entry::Translate, view, source, existing, round, Vec::new(), None, None)
    }

    fn pending_thinking(&self, view: &str) -> Option<bool> {
        self.thinking_pending.borrow().get(view).copied()
    }

    fn clear_pending_thinking(&self, view: &str) {
        self.thinking_pending.borrow_mut().remove(view);
    }

    fn pending_permission(&self, view: &str) -> Option<vault::ToolPermission> {
        self.permission_pending.borrow().get(view).copied()
    }

    fn clear_pending_permission(&self, view: &str) {
        self.permission_pending.borrow_mut().remove(view);
    }

    fn pending_model(&self, view: &str) -> Option<settings::ModelRef> {
        pending_for(view, &self.model_pending.borrow())
    }

    fn clear_pending_model(&self, view: &str) {
        self.model_pending.borrow_mut().remove(view);
    }

    /// 完整窗口切换模型：已有会话落盘 pin，欢迎页记待用值；生成中的会话拒绝切换。
    fn set_full_model(&self, choice: settings::ModelRef) -> bool {
        let Some(settings) = self.settings() else {
            full::notice(self, "无法读取本机设置，模型选择未保存。");
            return false;
        };
        if !settings.contains_model(&choice) {
            full::refresh_model(self);
            return false;
        }
        if let Some(id) = full::current_id(self) {
            let locked = permission_locked(
                &id,
                self.binding.borrow().as_ref(),
                self.live.borrow().is_some(),
            );
            if locked {
                full::notice(self, "这一轮还在生成，结束后才能切换模型。");
                full::refresh_model(self);
                return false;
            }
            let saved = self
                .vault
                .borrow_mut()
                .as_mut()
                .map(|store| store.set_model(&id, Some(&choice), vault::now_millis()));
            match saved {
                Some(Ok(())) => {
                    let mut current = self.full.session.borrow_mut();
                    if let Some(session) = current.as_mut().filter(|session| session.id == id) {
                        session.model = Some(choice);
                    }
                    full::refresh_model(self);
                    true
                }
                Some(Err(error)) => {
                    selection::diagnostic(&format!("保存模型选择失败（{id}）：{error}"));
                    full::notice(self, "保存模型选择失败，请重试。");
                    full::refresh_model(self);
                    false
                }
                None => {
                    selection::diagnostic("保存模型选择失败：本地会话不可用。");
                    full::notice(self, "保存模型选择失败，请重试。");
                    full::refresh_model(self);
                    false
                }
            }
        } else {
            self.model_pending.borrow_mut().insert("full", choice);
            full::refresh_model(self);
            true
        }
    }

    /// 解析某次请求真正使用的设置：完整窗口带会话 pin / 欢迎页待用选择，其它视图走默认模型。
    /// 失效 pin 按设计回退默认模型并清掉持久化选择。
    fn request_settings(
        &self,
        view: &'static str,
        existing: Option<&str>,
    ) -> Result<settings::Settings, String> {
        let settings = self
            .settings()
            .ok_or_else(|| "无法读取本机设置。".to_owned())?;
        let selection = if view == "full" {
            if let Some(id) = existing {
                self.load_session(id).and_then(|session| session.model)
            } else {
                self.pending_model(view)
            }
        } else {
            None
        };
        match settings.prepare_request(selection.as_ref()) {
            Ok((effective, cleared)) => {
                if cleared && view == "full" {
                    if let Some(id) = existing {
                        let saved = self
                            .vault
                            .borrow_mut()
                            .as_mut()
                            .map(|store| store.set_model(id, None, vault::now_millis()));
                        match saved {
                            Some(Ok(())) => {
                                let mut current = self.full.session.borrow_mut();
                                if let Some(session) =
                                    current.as_mut().filter(|session| session.id == id)
                                {
                                    session.model = None;
                                }
                            }
                            Some(Err(error)) => {
                                return Err(format!("无法清除失效的模型选择：{error}"));
                            }
                            None => {
                                return Err("无法清除失效的模型选择：本地会话不可用。".to_owned());
                            }
                        }
                    } else {
                        self.clear_pending_model(view);
                    }
                    full::refresh_model(self);
                }
                Ok(effective)
            }
            Err(error) => Err(error.message()),
        }
    }

    fn apply_permission_script(&self, view: &str, permission: vault::ToolPermission) -> bool {
        let value = serde_json::Value::String(permission.slug().to_owned());
        let script = format!("window.setPermission({value});");
        if view == "full" {
            self.full.run_script(&script);
        } else {
            self.view_panel(view).run_script(&script);
        }
        true
    }

    /// 让视图把下拉拨回服务端最后确认过的值；保存失败或这一轮被锁时不猜值。
    fn revert_tool_permission(&self, view: &str) -> bool {
        let script = "window.revertPermission&&window.revertPermission();";
        if view == "full" {
            self.full.run_script(script);
        } else {
            self.view_panel(view).run_script(script);
        }
        true
    }

    /// 另一个视图里同一会话正在生成：只禁用它的下拉，不把 running 状态画过去。
    fn set_permission_busy(&self, view: &str, busy: bool) -> bool {
        let script = format!("window.setPermissionBusy&&window.setPermissionBusy({busy});");
        if view == "full" {
            self.full.run_script(&script);
        } else {
            self.view_panel(view).run_script(&script);
        }
        true
    }

    fn tool_permission_notice(&self, view: &str, reason: &str) {
        if view == "full" {
            full::notice(self, reason);
        } else {
            let literal = serde_json::Value::String(reason.to_owned());
            let panel = self.view_panel(view);
            if panel.view.borrow().is_some() {
                panel.run_script(&format!("window.setPanelNotice({literal});"));
            }
        }
    }

    /// 页面改了审批下拉。生效时机以会话为单位：新对话先记待用值；有会话就写进会话，
    /// 但这一轮正在生成时拒绝（本轮从头到尾用开始时的快照）。
    fn set_tool_permission(&self, view: &'static str, permission: vault::ToolPermission) -> bool {
        let id = if view == "full" {
            full::current_id(self)
        } else {
            self.view_panel(view).session_id.borrow().clone()
        };
        let locked = permission_locked(
            id.as_deref().unwrap_or(""),
            self.binding.borrow().as_ref(),
            self.live.borrow().is_some(),
        );
        match permission_action(id.as_deref(), locked) {
            PermissionAction::Pending => {
                self.permission_pending.borrow_mut().insert(view, permission);
                self.apply_permission_script(view, permission);
                true
            }
            PermissionAction::Reject => {
                self.tool_permission_notice(view, "这一轮还在生成，结束后才能修改审批方式。");
                self.revert_tool_permission(view);
                false
            }
            PermissionAction::Save => {
                let Some(id) = id else {
                    return false;
                };
                let saved = self.vault.borrow_mut().as_mut().map(|store| {
                    store.set_tool_permission(&id, permission, vault::now_millis())
                });
                match saved {
                    Some(Ok(())) => {}
                    Some(Err(error)) => {
                        selection::diagnostic(&format!("保存审批方式失败：{error}"));
                        self.revert_tool_permission(view);
                        return false;
                    }
                    None => {
                        self.revert_tool_permission(view);
                        return false;
                    }
                }
                if full::current_id(self).as_deref() == Some(id.as_str()) {
                    if let Some(session) = self.full.session.borrow_mut().as_mut() {
                        session.tool_permission = Some(permission);
                    }
                }
                let full_id = full::current_id(self);
                let quick_id = self.quick.session_id.borrow().clone();
                let result_id = self.result.session_id.borrow().clone();
                for target in permission_views(
                    &id,
                    full_id.as_deref(),
                    quick_id.as_deref(),
                    result_id.as_deref(),
                ) {
                    self.apply_permission_script(target, permission);
                }
                true
            }
        }
    }

    /// 页面上的「思考」按钮：有会话就写进会话，没有就记住这次窗口里的选择。
    fn set_thinking(&self, view: &'static str, on: bool) -> bool {
        let id = if view == "full" {
            full::current_id(self)
        } else {
            self.view_panel(view).session_id.borrow().clone()
        };
        let Some(id) = id else {
            self.thinking_pending.borrow_mut().insert(view, on);
            return self.apply_thinking_script(view, on);
        };
        let saved = self.vault.borrow_mut().as_mut()
            .map(|vault| vault.set_thinking(&id, on, vault::now_millis()));
        match saved {
            Some(Ok(())) => {}
            Some(Err(error)) => {
                selection::diagnostic(&format!("保存思考开关失败：{error}"));
                return false;
            }
            None => return false,
        }
        if view == "full" {
            if let Some(session) = self.full.session.borrow_mut().as_mut() {
                session.thinking = Some(on);
            }
        }
        self.apply_thinking_script(view, on)
    }

    fn apply_thinking_script(&self, view: &str, on: bool) -> bool {
        let script = format!("window.setThinking({on});");
        if view == "full" {
            self.full.run_script(&script);
        } else {
            self.view_panel(view).run_script(&script);
        }
        true
    }

    /// 审批卡上的「允许 / 拒绝」：token 必须还是当前这一张，且一张卡只回答一次。
    fn answer_approval(&self, token: u64, allow: bool) -> bool {
        let valid = self.live.borrow().as_ref()
            .and_then(|live| live.approval())
            .is_some_and(|request| request.token == token);
        if !valid || self.approval_answered.get() == Some(token) {
            return false;
        }
        let sent = self.approval_answer.borrow().as_ref()
            .is_some_and(|sender| sender.send(allow).is_ok());
        if sent {
            self.approval_answered.set(Some(token));
        }
        sent
    }

    /// 两种发起方式的共同部分：`existing` 有值就续指定会话，没有就按入口槽位走。
    unsafe fn start(
        &self,
        ask: chat::Ask,
        entry: vault::Entry,
        view: &'static str,
        text: &str,
        existing: Option<String>,
        replacing: Option<String>,
        uploads: Vec<attachments::Upload>,
        target: Option<String>,
        input: Option<&str>,
    ) -> bool {
        let action = ask.verb();
        let mut settings = match self.request_settings(view, existing.as_deref()) {
            Ok(settings) => settings,
            Err(error) => {
                self.finish_error(view, action, &error);
                return false;
            }
        };
        if ask.searches() && !settings.search_configured() {
            self.finish_error(view, action, "请先在模型与搜索中填写 Tavily API Key。");
            return false;
        }
        // 一句话里指定的目标语言只覆盖这一次请求，不写回设置。
        if let Some(target) = target.as_deref().map(str::trim).filter(|target| !target.is_empty()) {
            settings.language = target.to_owned();
        }
        if self.live.borrow().is_some() {
            let replacing_current = replacing.is_some() && self.binding.borrow().as_ref()
                .is_some_and(|binding| Some(&binding.id) == existing.as_ref() && binding.view == view)
                && self.live.borrow().as_ref().is_some_and(|live| live.ask == chat::Ask::Translate);
            if !replacing_current {
                self.finish_error(view, action, "上一轮还在生成，完成后即可发送。");
                return false;
            }
            self.stop_run();
        }
        let id = self.run.get() + 1;
        let run_id = id.to_string();
        self.run.set(id);
        let mode = vault::TurnMode::from(ask);
        let full_window = view == "full";
        let default_thinking = self.pending_thinking(view).unwrap_or(full_window);
        let default_permission = self.pending_permission(view).unwrap_or_default();
        let new_model = if full_window && existing.is_none() {
            self.pending_model(view)
        } else {
            None
        };
        let session = if let (Some(session_id), Some(_)) = (&existing, &replacing) {
            let result = self.vault.borrow_mut().as_mut().map(|store| {
                store.begin_run(session_id, &run_id, vault::now_millis())
            });
            match result {
                Some(Ok(session)) => {
                    self.binding.replace(Some(Binding { id: session.id.clone(), view }));
                    Some(session.id)
                }
                _ => None,
            }
        } else {
            self.record_session(entry, view, &run_id, text, existing.as_deref(), settings.restore_millis(), default_thinking, default_permission, new_model.as_ref())
        };
        if session.is_none() && (view == "full" || existing.is_some() || !uploads.is_empty()) {
            self.finish_error(view, action, "无法写入会话，请检查本地数据目录。");
            return false;
        }
        // 同一次会话里的模型请求共用一个标识；没有持久会话时按本轮生成一个。
        settings.session_id = session.clone().unwrap_or_else(chat::fresh_session_id);
        if session.is_some() {
            self.clear_pending_thinking(view);
            self.clear_pending_permission(view);
            if full_window {
                self.clear_pending_model(view);
            }
        }
        self.replacing.set(replacing.clone());
        let mut loaded = session.as_deref().and_then(|id| self.load_session(id));
        // 刚写过的会话读不回来时不能猜 Auto：本轮直接失败，不构造审批门。
        if session.is_some() && loaded.is_none() {
            let reason = "无法读取会话，本轮未发送。";
            self.mark_failed(reason);
            self.finish_error(view, action, reason);
            return false;
        }
        let tool_permission = match &loaded {
            Some(session) => session.tool_permission.unwrap_or_default(),
            None => default_permission,
        };
        let thinking = turn_thinking(
            full_window,
            loaded.as_ref().and_then(|session| session.thinking),
            mode,
        );
        let anchor = mode.is_special().then(|| text.to_owned());
        // 卡片上方那条用户消息：自然语言回合保留原话，划词等显式入口按动作补默认指令。
        let input = turn_input(ask, text, input);
        if replacing.is_none() {
            if let Some(id) = session.as_deref() {
                let turn = vault::Turn {
                    run_id: run_id.clone(),
                    mode,
                    thinking,
                    anchor: anchor.clone(),
                    replaces_run_id: None,
                    input,
                };
                let recorded = self.vault.borrow_mut().as_mut()
                    .map(|store| store.record_turn(id, &turn, vault::now_millis()));
                if let Some(Err(error)) = recorded {
                    selection::diagnostic(&format!("保存本轮记录失败：{error}"));
                    let _ = self.vault.borrow_mut().as_mut().map(|store| {
                        store.finish_run(id, vault::RunPhase::Failed, Some("无法保存本轮记录"), vault::now_millis())
                    });
                    self.finish_error(view, action, "无法写入会话，请检查本地数据目录。");
                    return false;
                }
                // 之后构建小窗正文要用到这一轮的元数据，否则新加的 User 会被当成聊天气泡画出来。
                if let Some(session) = loaded.as_mut() {
                    session.turns.retain(|existing| existing.run_id != turn.run_id);
                    session.turns.push(turn);
                }
            }
        }
        if !uploads.is_empty() {
            let stored = self.vault.borrow_mut().as_mut().zip(session.as_deref())
                .map(|(vault, id)| vault.attach_to_run(id, &run_id, &uploads, vault::now_millis()));
            match stored {
                Some(Ok(saved)) => loaded = Some(saved),
                _ => {
                    let reason = "附件未能写入本地会话，这次请求未发送。";
                    self.mark_failed(reason);
                    self.finish_error(view, action, reason);
                    return false;
                }
            }
        }
        // 翻译和搜索各自独立处理本次选区；解释只带最少的前文，聊天带全部历史。
        let context = loaded
            .as_ref()
            .map(|session| context_for_turn(ask, turns_of(session)))
            .unwrap_or_default();
        let visible = loaded
            .as_ref()
            .map(|session| visible_for_turn(ask, visible_turns_of(session)))
            .unwrap_or_default();
        let context_state = if ask == chat::Ask::Chat {
            loaded.as_ref().map(|session| session.context.clone()).unwrap_or_default()
        } else {
            vault::ContextState::default()
        };
        let (sender, receiver) = mpsc::channel();
        // 「用户审批」模式下，工作线程在 ApprovalGate 里等这个通道的答案；允许/拒绝由页面消息送来。
        let (decision_sender, decision_receiver) = mpsc::channel::<bool>();
        *self.approval_answer.borrow_mut() = Some(decision_sender);
        self.approval_answered.set(None);
        let vault_root = self.vault.borrow().as_ref().map(|vault| vault.root().to_owned());
        let memory_scope = match (session.as_deref(), loaded.as_ref(), vault_root.as_deref()) {
            (Some(id), Some(loaded), Some(root)) => match crate::memory::Store::open(root) {
                Ok(store) => Some(chat::MemoryScope {
                    store,
                    source: crate::memory::Source { session_id: id.to_owned(), title: loaded.title.clone() },
                }),
                Err(error) => {
                    selection::diagnostic(&format!("读取长期记忆失败：{error}"));
                    None
                }
            },
            _ => None,
        };
        let approval = chat::ApprovalGate::new(
            sender.clone(), id, tool_permission, decision_receiver,
            settings.clone(), text.to_owned(), context.clone(),
        ).with_memory(memory_scope.as_ref().map(|scope| scope.store.clone()));
        let stop = Arc::new(AtomicBool::new(false));
        let worker_stop = Arc::clone(&stop);
        let direction = (ask == chat::Ask::Translate).then(|| vault::TranslationDirection {
            source: settings.translation_source(text).to_owned(),
            target: settings.translation_target(text).to_owned(),
        });
        let mut live = live::Live::start(id, ask, receiver, stop);
        live.mode = mode;
        live.thinking = thinking;
        live.anchor = anchor.clone().unwrap_or_default();
        live.direction = direction.clone();
        live.replaces = replacing.clone();
        *self.live.borrow_mut() = Some(live);
        self.audience.borrow_mut().watch(view, id);
        self.apply_permission_script(view, tool_permission);
        if view == "full" {
            if let Some(session) = &session {
                full::render_session(self, session);
            }
        } else {
            let panel = self.view_panel(view);
            panel.session_id.replace(session.clone());
            if ask == chat::Ask::Translate && replacing.is_none() {
                panel.translation_round.replace(Some(run_id.clone()));
                // 小窗里新发起的翻译会成为最新那张卡；下拉框和换语言指令都跟着它走。
                panel.source.replace(text.to_owned());
            }
            let transcript = if mode.is_special() || replacing.is_some() {
                match loaded.as_ref() {
                    Some(session) => PanelTranscript::for_live(
                        session, mode, &run_id, text, direction.clone(), replacing.as_deref(),
                    ),
                    None => match direction.clone() {
                        Some(direction) => PanelTranscript::translating(None, &run_id, text, direction),
                        None => PanelTranscript::from_question(text),
                    },
                }
            } else {
                loaded.as_ref().map_or_else(|| PanelTranscript::from_question(text), PanelTranscript::from_session)
            };
            panel.transcript.replace(transcript);
            let reply = full::reply("", &[], &run_id, Some(ask.placeholder()), None);
            panel.show_answer(&reply, ask.placeholder(), true);
            panel.run_script("window.setRunning(true);");
        }
        if let Some(id) = session.as_deref() {
            let full_id = full::current_id(self);
            let quick_id = self.quick.session_id.borrow().clone();
            let result_id = self.result.session_id.borrow().clone();
            for target in permission_views(
                id,
                full_id.as_deref(),
                quick_id.as_deref(),
                result_id.as_deref(),
            ) {
                if target != view {
                    self.set_permission_busy(target, true);
                }
            }
        }
        let question = text.to_owned();
        std::thread::spawn(move || {
            let outcome = model_attachments(ask, &context, loaded.as_ref(), vault_root.as_deref(), &run_id, &uploads)
                .and_then(|files| chat::run(&settings, thinking, ask, &question, &visible, Some(context_state), &files, id, &sender, &worker_stop, memory_scope, Some(approval)));
            let event = match outcome {
                Ok((answer, note)) => chat::Event::Done(id, answer, note),
                Err(reason) => chat::Event::Failed(id, reason),
            };
            // 接收端随面板一起没了就丢掉，不必报错。
            let _ = sender.send(event);
        });
        self.pump();
        true
    }

    /// 把网络线程攒下的事件搬进正文。定时器每轮调一次。
    /// 执行托盘菜单命令。退出是这里唯一的出口。
    unsafe fn command(&self, command: tray::Command) {
        match command {
            tray::Command::Open => self.open_full(),
            tray::Command::Quick => self.open_quick(),
            tray::Command::Settings => {
                if !preferences::open(self) {
                    selection::diagnostic("设置窗口没能打开");
                }
            }
            tray::Command::Quit => {
                self.tauri.exit(0);
            }
        }
    }

    unsafe fn close_renderers(&self) {
        // Tauri 的窗口随事件循环退出一起销毁；这里只丢掉页面引用。
        drop(self.result.view.take());
        drop(self.quick.view.take());
        self.full.release_view();
        self.preferences.release_view();
        shell::clear_pages();
    }

    /// 打开完整窗口：交给 `full` 模块，首次打开才建窗口。
    unsafe fn open_full(&self) {
        if !full::open(self) {
            selection::diagnostic("完整窗口没能打开");
        }
    }

    /// 网页回调里登记开窗，回到消息循环再建。
    unsafe fn defer(&self, action: Deferred) {
        PENDING.with(|slot| *slot.borrow_mut() = Some(action));
        PostMessageW(self.control, DEFERRED, 0, 0);
    }

    unsafe fn defer_full(&self) {
        self.defer(Deferred::Full);
    }

    unsafe fn defer_session(&self, id: &str) {
        self.defer(Deferred::FullSession(id.to_owned()));
    }

    unsafe fn defer_settings(&self) {
        self.defer(Deferred::Settings);
    }

    fn message_uploads(&self, view: &str, message: &serde_json::Value) -> Option<Vec<attachments::Upload>> {
        match attachments::parse_uploads(&message["attachments"]) {
            Ok(files) => Some(files),
            Err(error) => {
                unsafe { self.finish_error(view, "", &error) };
                None
            }
        }
    }

    fn pick_attachments(&self, view: &'static str, message: &serde_json::Value) {
        let Some(token) = message["token"].as_u64() else { return; };
        let remaining = message["remaining"].as_u64().unwrap_or_default()
            .min(attachments::MAX_COUNT as u64) as usize;
        let byte_budget = message["byteBudget"].as_u64().unwrap_or_default()
            .min(attachments::MAX_TOTAL_BYTES as u64) as usize;
        unsafe { self.defer(Deferred::Attachments { view, token, remaining, byte_budget }); }
    }

    /// 输入框粘贴：读剪贴板的活放到工作线程，结果经 `paste_replies` 回到 UI 线程再注入页面。
    fn paste_clipboard(&self, view: &'static str, message: &serde_json::Value) {
        let Some(token) = message["token"].as_u64() else { return; };
        let remaining = message["remaining"].as_u64().unwrap_or_default()
            .min(attachments::MAX_COUNT as u64) as usize;
        let byte_budget = message["byteBudget"].as_u64().unwrap_or_default()
            .min(attachments::MAX_TOTAL_BYTES as u64) as usize;
        let sender = self.paste_sender.clone();
        let fallback = self.paste_sender.clone();
        let spawned = std::thread::Builder::new().name("clipboard-paste".to_owned()).spawn(move || {
            let result = paste::read_clipboard()
                .and_then(|snapshot| paste::resolve(snapshot, remaining, byte_budget));
            let _ = sender.send(PasteReply { view, token, result });
        });
        if spawned.is_err() {
            let _ = fallback.send(PasteReply { view, token, result: Err("无法启动粘贴处理。".to_owned()) });
        }
    }

    unsafe fn open_attachment_picker(&self, view: &'static str, token: u64, remaining: usize, byte_budget: usize) {
        let window = if view == "full" { self.full.window() } else { self.view_panel(view).window };
        if IsWindowVisible(window) == 0 {
            return;
        }
        let sequence = self.attachment_sequence.get().wrapping_add(1);
        self.attachment_sequence.set(sequence);
        self.attachment_jobs.borrow_mut().insert(view, sequence);
        let paths = if self.picker_open.replace(true) {
            Err("已有一个附件选择窗口。".to_owned())
        } else {
            let paths = picker::select(window);
            self.picker_open.set(false);
            paths
        };
        let sender = self.attachment_sender.clone();
        std::thread::spawn(move || {
            let files = paths.and_then(|paths| {
                if paths.len() > remaining {
                    return Err(format!("最多选择 {} 个附件。", attachments::MAX_COUNT));
                }
                let mut total = 0usize;
                let mut files = Vec::new();
                for path in paths {
                    let file = attachments::read_upload(&path)?;
                    let size = file.bytes().len();
                    total += size;
                    if total > byte_budget {
                        return Err("待发送附件合计不能超过 20 MiB。".to_owned());
                    }
                    files.push(serde_json::json!({"name":file.name(),"size":size,"data":file.base64_data()}));
                }
                Ok(files)
            });
            let _ = sender.send(AttachmentReply { view, token, sequence, files });
        });
    }

    fn receive_attachments(&self) {
        while let Ok(reply) = self.attachment_replies.try_recv() {
            let mut jobs = self.attachment_jobs.borrow_mut();
            if jobs.get(reply.view) != Some(&reply.sequence) {
                continue;
            }
            jobs.remove(reply.view);
            drop(jobs);
            let (message, files) = match reply.files {
                Ok(files) => (serde_json::Value::Null, files),
                Err(error) => (serde_json::Value::String(error), Vec::new()),
            };
            let files = serde_json::Value::Array(files);
            let script = format!("window.addAttachments?.({},{message},{files});", reply.token);
            if reply.view == "full" {
                full::run_view_script(self, &script);
            } else {
                self.view_panel(reply.view).run_script(&script);
            }
        }
    }

    fn receive_pastes(&self) {
        while let Ok(reply) = self.paste_replies.try_recv() {
            let (error, text, files) = match reply.result {
                Ok(paste::Pasted::Text(text)) => {
                    (serde_json::Value::Null, serde_json::Value::String(text), Vec::new())
                }
                Ok(paste::Pasted::Attachments(uploads)) => (
                    serde_json::Value::Null,
                    serde_json::Value::Null,
                    uploads.iter().map(|file| serde_json::json!({
                        "name": file.name(),
                        "size": file.bytes().len(),
                        "data": file.base64_data(),
                    })).collect(),
                ),
                Err(error) => (serde_json::Value::String(error), serde_json::Value::Null, Vec::new()),
            };
            let files = serde_json::Value::Array(files);
            let script = format!("window.applyPaste?.({},{error},{text},{files});", reply.token);
            if reply.view == "full" {
                full::run_view_script(self, &script);
            } else {
                self.view_panel(reply.view).run_script(&script);
            }
        }
    }

    /// 意图分类回来后：对准发送前的快照，仍有效就真正开始这一轮。
    unsafe fn receive_intents(&self) {
        while let Ok(reply) = self.intent_replies.try_recv() {
            let job = {
                let mut jobs = self.intent_jobs.borrow_mut();
                if jobs.get(reply.view).is_some_and(|job| job.token == reply.token) {
                    jobs.remove(reply.view)
                } else {
                    None
                }
            };
            let Some(job) = job else {
                continue;
            };
            let visible = if reply.view == "full" {
                IsWindowVisible(self.full.window()) != 0
            } else {
                IsWindowVisible(self.view_panel(reply.view).window) != 0
            };
            let same_navigation = self.intent_navigation.accepts(reply.view, job.navigation);
            let still_here = same_navigation && if reply.view == "full" {
                full::current_id(self) == job.existing
            } else {
                self.view_panel(reply.view).session_id.borrow().as_deref() == job.existing.as_deref()
            };
            if !visible || !still_here {
                self.finish_send(reply.view, false, &job.text);
                continue;
            }
            let accepted = self.start(
                reply.plan.ask,
                job.entry,
                reply.view,
                &reply.plan.text,
                job.existing,
                reply.plan.replacing,
                job.uploads,
                reply.plan.target,
                Some(job.text.as_str()),
            );
            self.finish_send(reply.view, accepted, &job.text);
        }
    }

    /// 页面开始新对话或切换到另一会话：让此前还在等分类的发送全部过期。
    fn invalidate_intents(&self, view: &'static str) {
        self.intent_navigation.advance(view);
    }

    /// 告诉页面这一轮的发送已经处理完：成功才清掉输入框，失败保留草稿。
    unsafe fn finish_send(&self, view: &str, accepted: bool, text: &str) {
        let literal = serde_json::json!(text).to_string();
        let script = format!("window.finishSend?.({accepted},{literal});");
        if view == "full" {
            full::run_view_script(self, &script);
        } else {
            self.view_panel(view).run_script(&script);
        }
    }

    /// 小窗/完整窗口的一次普通发送：明确句式和划词会话的换语言先走规则，
    /// 其余交给一次短分类；分类期间输入框保持 pending，回来后由 `receive_intents` 收尾。
    unsafe fn submit(&self, view: &'static str, text: &str, uploads: Vec<attachments::Upload>) {
        let existing = if view == "full" {
            full::current_id(self)
        } else {
            self.view_panel(view).session_id.borrow().clone()
        };
        let session = existing.as_deref().and_then(|id| self.load_session(id));
        let entry = if view == "full" {
            session.as_ref().map_or(vault::Entry::Quick, |session| session.entry)
        } else {
            self.view_panel(view).kind.get().entry()
        };
        if let Ok(settings) = self.request_settings(view, existing.as_deref()) {
            if let Some(plan) = intent::fast_path(text, session.as_ref(), settings.search_configured()) {
                let accepted = self.start(
                    plan.ask, entry, view, &plan.text, existing, plan.replacing, uploads, plan.target, Some(text),
                );
                self.finish_send(view, accepted, text);
                return;
            }
            let token = self.intent_sequence.get() + 1;
            self.intent_sequence.set(token);
            let prompt = intent::classification_input(text, session.as_ref(), settings.search_configured());
            let search_configured = settings.search_configured();
            let message = text.to_owned();
            let planned_text = message.clone();
            let navigation = self.intent_navigation.current(view);
            self.intent_jobs.borrow_mut().insert(view, IntentJob {
                token,
                navigation,
                text: message,
                uploads,
                entry,
                existing,
            });
            let sender = self.intent_sender.clone();
            std::thread::spawn(move || {
                let decision = chat::classify_intent(&settings, &prompt)
                    .ok()
                    .and_then(|reply| intent::parse_decision(&reply));
                let plan = match decision {
                    Some(decision) => intent::resolve(&decision, &planned_text, session.as_ref(), search_configured),
                    None => intent::chat_plan(&planned_text),
                };
                let _ = sender.send(IntentReply { view, token, plan });
            });
            return;
        }
        // 没有可用配置：照旧走普通对话，由 start 给出「先配置」的提示。
        let accepted = self.start(chat::Ask::Chat, entry, view, text, existing, None, uploads, None, Some(text));
        self.finish_send(view, accepted, text);
    }

    unsafe fn pump(&self) {
        let (step, memories_changed) = {
            let mut live = self.live.borrow_mut();
            let step = live.as_mut().and_then(live::Live::absorb);
            let changed = live.as_mut().is_some_and(|live| live.take_memory_changed());
            (step, changed)
        };
        if memories_changed {
            preferences::push_memories(self);
        }
        let Some(step) = step else {
            return;
        };
        let running = self.live.borrow().as_ref().map(|live| live.id);
        let received = self.live.borrow_mut().as_mut().and_then(|live| live.changed_references()
            .map(<[vault::Reference]>::to_vec));
        if let (Some(run), Some(references)) = (running, received) {
            if let Some(binding) = self.binding.borrow().as_ref() {
                if let Some(store) = self.vault.borrow_mut().as_mut() {
                    if let Err(error) = store.add_references(&binding.id, &run.to_string(), &references) {
                        selection::diagnostic(&format!("保存来源失败：{error}"));
                    }
                }
            }
            full::update_references(self, run, &references);
        }
        let context_update = self.live.borrow_mut().as_mut().and_then(|live| live.take_context());
        let context_session = self.binding.borrow().clone().map(|binding| binding.id);
        match step {
            live::Step::Repaint => {
                if let Some(live) = self.live.borrow_mut().as_mut() {
                    if live.checkpoint_due() {
                        self.checkpoint(live);
                    }
                }
                if let Some(live) = self.live.borrow().as_ref() {
                    self.deliver(live.id, live.partial(), live.status(), None);
                }
            }
            live::Step::Done(text, note) => {
                if let Some(run) = running {
                    self.deliver(run, &text, None, note.as_deref());
                }
                set_text(self.status, "生成完成");
                self.mark_done(&text, note.as_deref());
                self.persist_context_update(&context_update, &context_session);
                self.settle_full();
            }
            live::Step::Failed(reason) => {
                let partial = self.live.borrow().as_ref().map(|live| {
                    self.checkpoint(live);
                    live.partial().to_owned()
                }).unwrap_or_default();
                if let Some(run) = running {
                    self.deliver(run, &partial, None, Some(&reason));
                }
                set_text(self.status, "生成失败");
                self.replacing.set(None);
                self.mark_failed(&reason);
                self.persist_context_update(&context_update, &context_session);
                self.settle_full();
            }
        }
        // 终态一旦落地就丢掉这次生成，下一轮才不会读到旧正文。
        // 先记下是哪条流结束了：收尾时还要按它去撤订阅。
        let finished = self
            .live
            .borrow()
            .as_ref()
            .filter(|live| live.is_finished())
            .map(|live| live.id);
        if let Some(run) = finished {
            // 生成结束后不再有人关心这条流，迟到的增量不该点亮任何视图。
            self.release_run_views(run);
            self.audience.borrow_mut().release_all(run);
            *self.live.borrow_mut() = None;
        }
    }

    fn release_run_views(&self, run: u64) {
        for view in ["full", "quick", "result"] {
            self.set_permission_busy(view, false);
        }
        for view in self.audience.borrow().listening(run) {
            if view == "full" {
                full::set_running(self, false);
            } else {
                self.view_panel(view).run_script("window.setRunning(false);");
            }
        }
    }

    unsafe fn cancel_from(&self, view: &'static str) {
        let active = self.live.borrow().as_ref().map(|live| (live.id, live.partial().to_owned()));
        let Some((run, partial)) = active else { return; };
        if self.audience.borrow().listening(run).contains(&view) {
            // 先收起审批卡，再画「已停止」的终态：否则停止后的页面里还留着一张能点的旧卡。
            if let Some(live) = self.live.borrow_mut().as_mut() {
                live.dismiss_approval();
            }
            self.deliver(run, &partial, None, Some("这一轮已停止。"));
            self.stop_run();
        }
    }

    fn checkpoint(&self, live: &live::Live) {
        if live.partial().is_empty() && live.reasoning().is_empty() && live.work().is_empty() {
            return;
        }
        let binding = self.binding.borrow();
        let Some(binding) = binding.as_ref() else { return; };
        let mut slot = self.vault.borrow_mut();
        let Some(store) = slot.as_mut() else { return; };
        if let Err(error) = store.checkpoint(&binding.id, &live.id.to_string(), live.partial(), live.reasoning(), live.work()) {
            selection::diagnostic(&format!("保存未完成的回复失败：{error}"));
        }
    }

    /// 把当前回答、引用和状态一起推给订阅视图。
    unsafe fn deliver(&self, run: u64, text: &str, status: Option<&str>, note: Option<&str>) {
        let active = self.live.borrow();
        let sources: Vec<_> = active.as_ref().into_iter().flat_map(|live| live.references()).collect();
        let reasoning = active.as_ref().map_or("", |live| live.reasoning());
        let work = active.as_ref().map_or(&[][..], |live| live.work());
        let run_id = run.to_string();
        let show_reasoning = active.as_ref().is_some_and(|live| live.thinking);
        let plain = live::compose(text, status.unwrap_or_default(), note);
        let views = self.audience.borrow().listening(run);
        for view in views {
            let html = reply_for_view(show_reasoning, text, reasoning, work, &sources, &run_id, status, note);
            let html = match active.as_ref().and_then(|live| live.approval()) {
                Some(request) => format!("{html}{}", full::approval_card(request)),
                None => html,
            };
            match view {
                "result" | "quick" => self.view_panel(view).show_answer(&html, &plain, false),
                "full" => full::deliver(self, run, &html),
                other => {
                    // 订阅了一个还不存在的视图说明接线漏了，写进诊断文件而不是静默。
                    selection::diagnostic(&format!("订阅的视图没有出口（{other}）"));
                }
            }
        }
    }

    /// 把这次动作保存到指定会话，或按小窗恢复时长决定续用或新建。
    /// 本轮 `run_id` 随建会话一起登记，顺序由 `session::begin` 保证。
    /// 失败原因写进诊断文件，release 版没有 stderr 可看。
    unsafe fn record_session(
        &self,
        entry: vault::Entry,
        view: &'static str,
        run_id: &str,
        text: &str,
        existing: Option<&str>,
        restore_millis: u64,
        default_thinking: bool,
        default_permission: vault::ToolPermission,
        model: Option<&settings::ModelRef>,
    ) -> Option<String> {
        let mut slot = self.vault.borrow_mut();
        let Some(store) = slot.as_mut() else {
            return None;
        };
        let at = vault::now_millis();
        self.binding.replace(None);
        let resumed = match existing {
            Some(id) => session::continue_with(store, id, run_id, text, at),
            None if view == "full" => store.create_with_state(entry, &session::title(text), at, Some(default_thinking), Some(default_permission), model)
                .and_then(|session| session::continue_with(store, &session.id, run_id, text, at)),
            None => session::begin_with_state(store, entry, text, run_id, at, restore_millis, default_thinking, default_permission).map(Some),
        };
        match resumed {
            Ok(Some(session)) => {
                let id = session.id.clone();
                *self.binding.borrow_mut() = Some(Binding { id: id.clone(), view });
                Some(id)
            }
            Ok(None) => {
                selection::diagnostic(&format!("要续的会话已经不在了（{existing:?}）"));
                None
            }
            Err(error) => {
                selection::diagnostic(&format!("创建会话失败：{error}"));
                None
            }
        }
    }

    /// 没开跑就失败的情况（没配置、配置读不出来），直接把原因写进发起的视图。
    unsafe fn finish_error(&self, view: &str, _action: &str, reason: &str) {
        if view == "full" {
            full::notice(self, reason);
        } else {
            let panel = self.view_panel(view);
            if panel.view.borrow().is_some() {
                let literal = serde_json::Value::String(reason.to_owned());
                panel.run_script(&format!("window.setPanelNotice({literal});"));
            } else {
                panel.show_answer(&full::reply("", &[], "", None, Some(reason)), reason, false);
            }
        }
        set_text(self.status, "生成失败");
    }

    unsafe fn open_quick(&self) {
        if IsWindowVisible(self.quick.window) != 0 {
            let _ = SetForegroundWindow(self.quick.window);
            self.quick.run_script(&render::focus_script("draft"));
            return;
        }
        let kind = design::PanelKind::Quick;
        self.quick.set_content(kind, "");
        // 打开即置顶：置顶时只认 Esc 与关闭按钮，取消置顶后失焦才收起。
        self.quick.pinned.set(true);
        let restore_millis = self.settings().unwrap_or_default().restore_millis();
        let resumed = self.vault.borrow().as_ref()
            .and_then(|vault| vault.resume(vault::Entry::Quick, vault::now_millis(), restore_millis).ok().flatten());
        self.quick.session_id.replace(resumed.as_ref().map(|session| session.id.clone()));
        if resumed.is_some() {
            self.clear_pending_permission("quick");
        }
        let transcript = resumed.as_ref().map(PanelTranscript::from_session)
            .unwrap_or_default();
        let running = resumed.as_ref().and_then(|session| {
            let active = self.live.borrow();
            let live = active.as_ref()?;
            (session.run.is_running() && session.run.run_id == live.id.to_string())
                .then(|| (live.id, full::live_reply(live)))
        });
        if let Some((run, _)) = &running {
            self.audience.borrow_mut().watch("quick", *run);
        }
        let answer = if let Some(session) = &resumed {
            let mut snapshot = session.clone();
            if snapshot.run.is_running() && running.is_none() {
                snapshot.run.phase = vault::RunPhase::Failed;
                snapshot.run.reason = Some(session::INTERRUPTED.to_owned());
            }
            full::transcript_html_without_reasoning(&snapshot, running.as_ref().map(|(_, text)| text.as_str()))
        } else if self.settings().is_some_and(|settings| settings.is_configured()) {
            String::new()
        } else {
            render::placeholder("请从托盘打开设置，配置供应商、模型和默认模型。")
        };
        self.quick.transcript.replace(transcript);
        let html = self.panel_html(&self.quick, kind, &answer);
        self.quick.reload(&html);
        if running.is_some() {
            self.quick.run_script("window.setRunning(true);");
        }
        let mut point = POINT::default();
        GetCursorPos(&mut point);
        self.quick.open(point);
    }

    fn load_session(&self, id: &str) -> Option<vault::Session> {
        self.vault.borrow().as_ref().and_then(|vault| vault.load(id).ok().flatten())
    }

    /// 视图名到面板。名字是订阅表里的钥匙，写错会在 `deliver` 里落成诊断。
    fn view_panel(&self, view: &str) -> &Panel {
        if view == "result" {
            &self.result
        } else {
            &self.quick
        }
    }

    /// 小窗页面发来的消息：发送、置顶、关闭、继续、拖动、换目标语言。
    unsafe fn panel_message(&self, view: &'static str, message: &serde_json::Value) {
        let panel = self.view_panel(view);
        match message["kind"].as_str() {
            Some("send") => {
                let Some(text) = message["text"].as_str() else {
                    return;
                };
                let text = text.trim();
                if text.is_empty() {
                    return;
                }
                let Some(uploads) = self.message_uploads(view, message) else {
                    self.finish_send(view, false, text);
                    return;
                };
                let entry = panel.kind.get().entry();
                // 划词结果窗里的整句换语言指令只在上一轮就是翻译时直接重译；中间聊过别的，
                // 就交给主模型按普通对话回答，不去改写更早的卡片。
                let previous_is_translate = panel.session_id.borrow().as_deref()
                    .and_then(|id| self.load_session(id))
                    .is_some_and(|session| intent::previous_turn_is_translate(Some(&session)));
                if entry == vault::Entry::Translate && uploads.is_empty()
                    && previous_is_translate
                    && !panel.source.borrow().trim().is_empty()
                {
                    if let Some(language) = settings::requested_translation_language(text) {
                        let accepted = self.change_translation_target(view, language);
                        self.finish_send(view, accepted, text);
                        return;
                    }
                }
                self.submit(view, text, uploads);
            }
            Some("pick-attachments") => self.pick_attachments(view, message),
            Some("paste-clipboard") => self.paste_clipboard(view, message),
            Some("pin") => panel.toggle_pin(),
            Some("thinking") => {
                self.set_thinking(view, message["on"].as_bool().unwrap_or(false));
            }
            Some("tool-permission") => match message["value"]
                .as_str()
                .and_then(vault::ToolPermission::parse)
            {
                Some(permission) => {
                    self.set_tool_permission(view, permission);
                }
                None => {
                    self.revert_tool_permission(view);
                }
            },
            Some("approval") => {
                let token = message["token"].as_u64().unwrap_or(0);
                let allow = message["allow"].as_bool().unwrap_or(false);
                self.answer_approval(token, allow);
            }
            Some("stop") => self.cancel_from(view),
            Some("escape") => { self.escape_focused_panel(panel); }
            Some("close") => self.hide(panel.window),
            // 还在 WebView2 的回调里，重建整页要挪回消息循环。
            Some("new") => self.defer(Deferred::NewConversation(view)),
            Some("continue") => {
                // 这里还在 WebView2 的回调里，建窗口要挪回消息循环。
                let id = panel.session_id.borrow().clone();
                match id {
                    Some(id) => self.defer_session(&id),
                    None => self.defer_full(),
                }
            }
            Some("drag") => {
                ReleaseCapture();
                SendMessageW(panel.window, WM_NCLBUTTONDOWN, HTCAPTION as WPARAM, 0);
            }
            Some("target") => {
                if let Some(language) = message["value"].as_str() {
                    self.change_translation_target(view, language);
                }
            }
            Some("resize") => {
                // 页面报的是 CSS 像素，换算成物理像素再落到窗口上。
                let width = message["width"].as_f64().unwrap_or(0.0).round() as i32;
                let height = message["height"].as_f64().unwrap_or(0.0).round() as i32;
                let left = message["left"].as_bool().unwrap_or(false);
                let top = message["top"].as_bool().unwrap_or(false);
                self.resize_panel(panel, width, height, left, top);
            }
            other => {
                selection::diagnostic(&format!("小窗发来一条看不懂的消息，已忽略（{other:?}）"));
            }
        }
    }

    /// 语言下拉框和输入框里的明确换译指令共用这条路径。
    unsafe fn change_translation_target(&self, view: &'static str, language: &str) -> bool {
        let panel = self.view_panel(view);
        if panel.kind.get() != design::PanelKind::Translate {
            return false;
        }
        let still_working = self.live.borrow().as_ref().is_some_and(|live| {
            live.ask != chat::Ask::Translate || !self.binding.borrow().as_ref()
                .is_some_and(|binding| binding.view == view
                    && Some(&binding.id) == panel.session_id.borrow().as_ref())
        });
        let saved = if still_working {
            Err("上一轮还在生成，完成后即可换语言。".to_owned())
        } else {
            self.set_language(language)
        };
        let current = if saved.is_ok() {
            language.to_owned()
        } else {
            self.settings().unwrap_or_default().language
        };
        let current = serde_json::Value::String(current);
        panel.run_script(&format!("document.getElementById('target').value={current};"));
        if let Err(error) = saved {
            let error = serde_json::Value::String(error);
            panel.run_script(&format!("window.setPanelNotice({error});"));
            return false;
        }
        let source = panel.source.borrow().clone();
        source.trim().is_empty() || self.retranslate(view, &source)
    }

    /// 翻译浮窗里换目标语言：写回配置，下次翻译按新语言来。
    fn set_language(&self, language: &str) -> Result<(), String> {
        let mut settings = self.settings().ok_or("无法读取本机设置。")?;
        if settings.language == language {
            return Ok(());
        }
        settings.language = language.to_owned();
        settings.save_to(&settings::Settings::path())
            .map_err(|error| format!("保存目标语言失败：{error}"))?;
        self.set_settings(settings);
        Ok(())
    }


    unsafe fn panel(&self, window: HWND) -> Option<&Panel> {
        [&self.result, &self.quick]
            .into_iter()
            .find(|panel| panel.window == window)
    }

    /// 收尾后按会话文件重画完整窗口，正文以落盘为准。
    unsafe fn settle_full(&self) {
        let binding = self.binding.borrow().clone();
        if let Some(binding) = binding {
            full::settle(self, &binding.id);
            self.sync.local_changed();
        }
    }

    /// 把本轮模型线程回报的上下文状态写入会话；翻译、搜索等没有回报的轮次跳过。
    fn persist_context_update(&self, context: &Option<vault::ContextState>, session: &Option<String>) {
        let (Some(context), Some(id)) = (context.as_ref(), session.as_ref()) else {
            return;
        };
        let mut slot = self.vault.borrow_mut();
        let Some(store) = slot.as_mut() else {
            return;
        };
        if let Err(error) = session::save_context(store, id, context, vault::now_millis()) {
            selection::diagnostic(&format!("保存上下文压缩状态失败（{id}）：{error}"));
        }
    }

    unsafe fn mark_done(&self, answer: &str, note: Option<&str>) {
        let Some(binding) = self.binding.borrow().clone() else {
            return;
        };
        let replacing = self.replacing.take();
        let at = vault::now_millis();
        let (work, reasoning, direction, thinking, anchor, live_id) = {
            let active = self.live.borrow();
            (
                active.as_ref().map_or_else(Vec::new, |live| live.work().to_vec()),
                active.as_ref().map_or("", |live| live.reasoning()).to_owned(),
                active.as_ref().and_then(|live| live.direction.clone()),
                active.as_ref().is_some_and(|live| live.thinking),
                active.as_ref().map_or(String::new(), |live| live.anchor.clone()),
                active.as_ref().map(|live| live.id),
            )
        };
        {
            let mut slot = self.vault.borrow_mut();
            let Some(store) = slot.as_mut() else {
                return;
            };
            let outcome = match &replacing {
                // 换目标语言重译：上一版译文直接改写，历史里不会留下同一段的两种译文。
                Some(round) => session::replace_translation(
                    store, &binding.id, round, answer, &reasoning, &work, direction, thinking, &anchor, note, at,
                )
                    .and_then(|()| store.finish_run(&binding.id, vault::RunPhase::Completed, None, at).map(|_| ())),
                None => {
                    let kind = direction.map_or(vault::ReplyKind::FollowUp, vault::ReplyKind::Translation);
                    session::complete_with_note(store, &binding.id, answer, &reasoning, &work, note, Some(kind), at)
                }
            };
            if let Err(error) = outcome {
                selection::diagnostic(&format!("写入答复失败（{}）：{error}", binding.id));
                let reason = format!("写入答复失败：{error}");
                let _ = store.finish_run(&binding.id, vault::RunPhase::Failed, Some(&reason), at);
            }
        }
        if let (Some(round), Some(new_id)) = (&replacing, live_id) {
            let new_round = new_id.to_string();
            for panel in [&self.result, &self.quick] {
                let mut current = panel.translation_round.borrow_mut();
                if current.as_deref() == Some(round.as_str()) {
                    *current = Some(new_round.clone());
                }
            }
        }
        // 会话变了，WebDAV 配好时让同步尽快跑一轮。
        self.sync.local_changed();
    }

    /// 生成失败：原因只记在运行状态里，不当成答复。
    unsafe fn mark_failed(&self, reason: &str) {
        let Some(binding) = self.binding.borrow().clone() else {
            return;
        };
        let mut slot = self.vault.borrow_mut();
        let Some(store) = slot.as_mut() else {
            return;
        };
        if let Err(error) = session::fail(store, &binding.id, reason, vault::now_millis()) {
            selection::diagnostic(&format!("登记失败原因失败（{}）：{error}", binding.id));
        }
        self.sync.local_changed();
    }

    /// 拖动边缘改刷窗口尺寸：左边/上边拖动时以右下角为锚点，窗口往左往上长。
    unsafe fn resize_panel(&self, panel: &Panel, width: i32, height: i32, left: bool, top: bool) {
        let pixels = GetDpiForWindow(panel.window).max(96);
        let dpi = pixels as i32;
        let width = scaled(width, pixels).max(scaled(320, pixels));
        let height = scaled(height, pixels).max(scaled(320, pixels));
        let mut rect = RECT::default();
        if GetWindowRect(panel.window, &mut rect) == 0 {
            return;
        }
        let x = if left { rect.right - width } else { rect.left };
        let y = if top { rect.bottom - height } else { rect.top };
        SetWindowPos(
            panel.window,
            null_mut(),
            x,
            y,
            width,
            height,
            SWP_NOZORDER | SWP_NOACTIVATE,
        );
        // 记住逻辑尺寸，下次打开按这次调好的大小出现。
        panel
            .size
            .set(((width * 96 + dpi / 2) / dpi, (height * 96 + dpi / 2) / dpi));
    }

    /// 未置顶的小窗在焦点切走后收起；置顶时只认 Esc 与关闭按钮。
    /// 每 30 毫秒的节拍里跑一次，判据与划词浮条相同：只看真实前台窗口。
    unsafe fn close_defocused_panels(&self) {
        let foreground = GetForegroundWindow();
        for panel in [&self.result, &self.quick] {
            if IsWindowVisible(panel.window) == 0 {
                continue;
            }
            if owns_window(panel.window, foreground) {
                continue;
            }
            // 刚打开的那一小段时间不算失焦：前台可能还没来得及切过来。
            if closes_on_focus_loss(panel.pinned.get(), panel.opened.get()) {
                self.hide(panel.window);
            }
        }
    }

    /// 收起一个窗口。两个小窗共用一个会话槽，先对上是哪个视图的会话再收尾，
    /// 免得关甲窗把乙窗的会话关掉。收尾时会取消在跑的生成再写槽位。
    unsafe fn hide(&self, window: HWND) {
        ShowWindow(window, SW_HIDE);
        if window == self.full.window() {
            self.clear_pending_model("full");
            self.audience.borrow_mut().release("full");
            return;
        }
        let view = if window == self.result.window {
            "result"
        } else if window == self.quick.window {
            "quick"
        } else {
            return;
        };
        let panel = self.view_panel(view);
        let Some(id) = panel.session_id.take() else { return; };
        let started_here = self.binding.borrow().as_ref()
            .is_some_and(|binding| binding.id == id && binding.view == view);
        self.audience.borrow_mut().release(view);
        let has_viewer = self.live.borrow().as_ref().is_some_and(|live| self.audience.borrow().anyone(live.id));
        if started_here && !has_viewer {
            self.stop_run();
        }
        let keep_running = self.live.borrow().is_some() && self.binding.borrow().as_ref()
            .is_some_and(|binding| binding.id == id);
        if let Some(store) = self.vault.borrow_mut().as_mut() {
            let entry = panel.kind.get().entry();
            let now = vault::now_millis();
            let closed = if keep_running { store.close_slot(entry, &id, now) } else { session::close(store, entry, &id, now) };
            if let Err(error) = closed {
                selection::diagnostic(&format!("登记会话槽位失败（{id}）：{error}"));
            }
        }
    }

    /// 标题栏的「新对话」：结束这一窗与当前会话的绑定，清掉该入口的恢复槽，
    /// 把窗口重画成空白。旧会话文件保留，其他窗口若还在看同一条流则不能打断。
    unsafe fn new_conversation(&self, view: &'static str) {
        let panel = self.view_panel(view);
        self.invalidate_intents(view);
        let kind = panel.kind.get();
        self.clear_pending_thinking(view);
        self.clear_pending_permission(view);
        let id = panel.session_id.take();
        let started_here = self.binding.borrow().as_ref().is_some_and(|binding| {
            binding.view == view && id.as_deref().map_or(true, |id| binding.id == id)
        });
        self.audience.borrow_mut().release(view);
        let has_viewer = self.live.borrow().as_ref()
            .is_some_and(|live| self.audience.borrow().anyone(live.id));
        if started_here && !has_viewer {
            self.stop_run();
        }
        let entry = kind.entry();
        if let Some(store) = self.vault.borrow_mut().as_mut() {
            if let Err(error) = store.clear_slot(entry) {
                selection::diagnostic(&format!("清除会话恢复槽失败（{entry:?}）：{error}"));
            }
        }
        panel.translation_round.replace(None);
        panel.set_content(kind, "");
        let answer = if kind == design::PanelKind::Quick
            && !self.settings().is_some_and(|settings| settings.is_configured())
        {
            render::placeholder("请从托盘打开设置，配置供应商、模型和默认模型。")
        } else {
            String::new()
        };
        let html = self.panel_html(panel, kind, &answer);
        panel.reload(&html);
        panel.run_script(&render::focus_script("draft"));
    }

    unsafe fn stop_run(&self) {
        if let Some(live) = self.live.borrow_mut().take() {
            self.checkpoint(&live);
            live.cancel();
            self.release_run_views(live.id);
            self.audience.borrow_mut().release_all(live.id);
        }
        self.replacing.set(None);
        if let Some(binding) = self.binding.take() {
            if let Some(store) = self.vault.borrow_mut().as_mut() {
                if let Err(error) = session::cancel(store, &binding.id, vault::now_millis()) {
                    selection::diagnostic(&format!("取消生成失败（{}）：{error}", binding.id));
                }
            }
            full::settle(self, &binding.id);
        }
    }

    fn delete_conversation(&self, id: &str) -> Result<(), String> {
        self.vault.borrow_mut().as_mut().ok_or("本地会话目录不可用。")?
            .delete(id, vault::now_millis())
            .map_err(|error| format!("删除会话失败：{error}"))?;
        self.forget_deleted_conversation(id);
        self.sync.local_changed();
        full::render_history(self);
        Ok(())
    }

    fn reconcile_deleted_conversations(&self) {
        let mut open = std::collections::BTreeSet::new();
        open.extend(full::current_id(self));
        open.extend(self.binding.borrow().as_ref().map(|binding| binding.id.clone()));
        for panel in [&self.result, &self.quick] {
            open.extend(panel.session_id.borrow().clone());
        }
        for id in open {
            let deleted = self.vault.borrow().as_ref().is_some_and(|store| store.is_deleted(&id));
            if deleted {
                self.forget_deleted_conversation(&id);
            }
        }
    }

    fn forget_deleted_conversation(&self, id: &str) {
        if self.binding.borrow().as_ref().is_some_and(|binding| binding.id == id) {
            if let Some(live) = self.live.borrow_mut().take() {
                live.cancel();
                self.release_run_views(live.id);
                self.audience.borrow_mut().release_all(live.id);
            }
            self.binding.take();
            self.replacing.set(None);
        }
        for (view, panel) in [("result", &self.result), ("quick", &self.quick)] {
            if panel.session_id.borrow().as_deref() == Some(id) {
                panel.session_id.take();
                panel.translation_round.take();
                panel.source.take();
                panel.transcript.replace(PanelTranscript::default());
                self.audience.borrow_mut().release(view);
                panel.run_script(&format!("window.forgetDraft?.({});", serde_json::json!(id)));
                unsafe { ShowWindow(panel.window, SW_HIDE); }
            }
        }
        full::forget_deleted(self, id);
    }

    /// Esc 收起小窗：置顶与否都响应。能走到这里的按键本来就落在这个窗上
    /// （原生消息或页面脚本），所以不再额外校验前台窗口。
    unsafe fn escape_focused_panel(&self, panel: &Panel) -> bool {
        if IsWindowVisible(panel.window) == 0 {
            return false;
        }
        self.hide(panel.window);
        true
    }

    unsafe fn dismiss_target(&self) -> Option<HWND> {
        let foreground = GetForegroundWindow();
        (IsWindowVisible(self.bar) != 0
            && (foreground == self.bar || foreground == self.bar_source.get()))
            .then_some(self.bar)
    }

    unsafe fn dismiss(&self, window: HWND) {
        if window == self.bar {
            self.selected.take();
            ShowWindow(window, SW_HIDE);
        }
    }
}

/// 在已有窗口里建一个子 WebView。
///
/// wry 要的是 `HasWindowHandle`，而主程序手里只有一个裸 `HWND`，
/// 所以借一个 `WindowHandle` 传进去；生命周期只覆盖 build 那一瞬。
    #[allow(dead_code)]
    unsafe fn build_view(
    window: HWND,
    html: &str,
    width: i32,
    height: i32,
    view: &'static str,
) -> Result<wry::WebView, String> {
    let result: Result<_, String> = (|| {
        let profile = if let Some(path) = std::env::var_os("WEBVIEW2_USER_DATA_FOLDER")
            .filter(|path| !path.is_empty())
        {
            // The runtime resolves an explicit relative override against the executable.
            std::path::PathBuf::from(path)
        } else {
            std::env::var_os("LOCALAPPDATA")
                .map(std::path::PathBuf::from)
                .filter(|path| path.is_absolute())
                .ok_or("无法确定 Windows 的 LOCALAPPDATA 目录。")?
                .join("AI Tool")
                .join("WebView2")
        };
        if profile.is_absolute() {
            std::fs::create_dir_all(&profile).map_err(|error| {
                format!("无法创建 WebView2 缓存目录\n{}\n{error}", profile.display())
            })?;
        }
        build_view_at(window, html, width, height, view, &profile).map_err(|error| {
            format!("WebView2 初始化失败\n缓存目录：{}\n{error}", profile.display())
        })
    })();
    result.inspect_err(|error| {
        selection::diagnostic(&format!("{view} 视图建不出来：{error}"));
    })
}

    #[allow(dead_code)]
unsafe fn build_view_at(
    window: HWND,
    html: &str,
    width: i32,
    height: i32,
    view: &'static str,
    directory: &std::path::Path,
) -> wry::Result<wry::WebView> {
    use wry::WebViewBuilderExtWindows;
    let hwnd = std::num::NonZeroIsize::new(window as isize)
        .ok_or(wry::Error::UnsupportedWindowHandle)?;
    let raw = raw_window_handle::Win32WindowHandle::new(hwnd);
    let handle = raw_window_handle::WindowHandle::borrow_raw(
        raw_window_handle::RawWindowHandle::Win32(raw),
    );
    let mode = Theme::system().mode();
    let color_scheme = if mode == theme::Mode::Dark { "dark" } else { "light" };
    // 页面已经自带 data-theme（设置里选了浅色/深色/跟随系统）就尊重它，不再按系统覆盖。
    let html = if html.contains("data-theme=") {
        html.to_owned()
    } else {
        html.replacen("<html ", &format!("<html data-theme=\"{color_scheme}\" "), 1)
    };
    let initial_document = Cell::new(true);
    let mut context = wry::WebContext::new(Some(directory.to_owned()));
    let mut builder = wry::WebViewBuilder::new_with_web_context(&mut context)
        .with_browser_accelerator_keys(view != "settings");
    if matches!(view, "result" | "quick" | "full") {
        // 富内容渲染库与页面脚本都在本地打包：不联网取库，也不让模型内容
        // 变成可执行的页面脚本。初始化脚本在页面第一次导航之前注册。
        //
        // ECharts 在顶层读 document.documentElement.style；WebView2 有可能在
        // <html> 还没出现时就执行初始化脚本（实测在 159 运行时里
        // document.documentElement 为 null），它抛错后只留下空的
        // window.echarts，所有图表就都回退了。这里把它包进函数，等 DOM 根
        // 节点就绪再执行；highlight.js / Mermaid / rich.js 在此时可以正常工作。
        let echarts = [
            "(function(){var run=function(){",
            include_str!("../assets/vendor/echarts.min.js"),
            "};if(document.documentElement){run();}else{document.addEventListener('DOMContentLoaded',run,{once:true});}})();",
        ]
        .concat();
        builder = builder
            .with_initialization_script(include_str!("../assets/vendor/highlight.min.js"))
            .with_initialization_script(echarts)
            .with_initialization_script(include_str!("../assets/vendor/mermaid.min.js"))
            .with_initialization_script(crate::shell::mathjax_script())
            .with_initialization_script(include_str!("../assets/math.js"))
            .with_initialization_script(include_str!("../assets/rich.js"));
    }
    builder
        .with_html(html)
        .with_navigation_handler(move |url| allow_webview_navigation(&url, &initial_document))
        .with_new_window_req_handler(|_, _| wry::NewWindowResponse::Deny)
        .with_ipc_handler(move |request| {
            // 页面只能通过这个入口说话：小窗是 {"kind":"send","text":"…"}，
            // 完整窗口另有 {"kind":"open","id":"…"}。按挂载的视图分派。
            let Ok(message) = serde_json::from_str::<serde_json::Value>(request.body()) else {
                selection::diagnostic(&format!("{view} 视图发来一条看不懂的消息，已忽略"));
                return;
            };
            APP.with(|slot| {
                let Some(app) = slot.get() else {
                    return;
                };
                unsafe {
                    if matches!(view, "result" | "quick" | "full") && message["kind"] == "link" {
                        if let Some(url) = message["url"].as_str().filter(|url| render::web_url(url)) {
                            ShellExecuteW(null_mut(), w!("open"), wide(url).as_ptr(), std::ptr::null(), std::ptr::null(), SW_SHOWNORMAL);
                        }
                        return;
                    }
                    match view {
                        "result" | "quick" => app.panel_message(view, &message),
                        "full" => full::handle(app, &message),
                        "settings" => preferences::handle(app, &message),
                        "bar" => app.bar_message(&message),
                        other => {
                            selection::diagnostic(&format!("页面消息来自未知视图（{other}）"));
                        }
                    }
                }
            });
        })
        .with_bounds(wry::Rect {
            position: wry::dpi::Position::Physical(wry::dpi::PhysicalPosition::new(0, 0)),
            size: wry::dpi::Size::Physical(wry::dpi::PhysicalSize::new(
                width.max(1) as u32,
                height.max(1) as u32,
            )),
        })
        .with_on_page_load_handler(move |event, _| {
            if matches!(event, wry::PageLoadEvent::Finished) {
                view_loaded(view);
            }
        })
        .build_as_child(&handle)
}

/// 页面首次加载完成：把对应视图中等待文档就绪的脚本补发掉。
/// 单独成函数是为了让 `build_view_at` 只关心接线；测试环境没有安装 App 时直接忽略。
fn view_loaded(view: &'static str) {
    App::with(|app| match view {
        "result" | "quick" => app.view_panel(view).scripts_ready(),
        "full" => app.full.scripts_ready(),
        "settings" => app.preferences.scripts_ready(),
        _ => {}
    });
}

#[allow(dead_code)]
fn allow_webview_navigation(url: &str, initial_document: &Cell<bool>) -> bool {
    // WebView2 的 NavigateToString 在 NavigationStarting 里使用一个临时 HTML data URL。
    // 只放行程序提供的首次文档，点击外部链接仍走明确的系统浏览器出口。
    url == "about:blank"
        || (url.strip_prefix("data:text/html")
            .is_some_and(|tail| tail.starts_with(';') || tail.starts_with(','))
            && initial_document.replace(false))
}

fn reply_for_view(
    show_reasoning: bool,
    text: &str,
    reasoning: &str,
    work: &[vault::WorkItem],
    sources: &[&vault::Reference],
    run: &str,
    status: Option<&str>,
    note: Option<&str>,
) -> String {
    let fallback = if work.is_empty() && !reasoning.is_empty() {
        vec![vault::WorkItem::Thinking { text: reasoning.to_owned() }]
    } else {
        Vec::new()
    };
    if !show_reasoning && work.is_empty() && fallback.is_empty() {
        return full::reply_without_reasoning(text, sources, run, status, note);
    }
    let work = if fallback.is_empty() { work } else { fallback.as_slice() };
    full::reply_with_work(text, work, sources, run, status, note, show_reasoning)
}

#[cfg(test)]
mod reply_view_tests {
    use super::*;

    #[test]
    fn reasoning_is_shown_only_when_the_turn_asked_for_thinking() {
        let on = reply_for_view(true, "答案", "内部推理", &[], &[], "7", Some("回答中…"), None);
        let off = reply_for_view(false, "答案", "内部推理", &[], &[], "7", Some("回答中…"), None);
        assert!(on.contains("内部推理"));
        assert!(!off.contains("内部推理"));
        assert!(off.contains("答案") && off.contains(r#"role="status">回答中…"#));
    }
}

#[cfg(test)]
mod webview_tests {
    use super::*;

    #[test]
    fn pinned_panels_only_close_by_escape_or_the_button() {
        // 置顶：只认 Esc 和关闭按钮，切走焦点也不关。
        assert!(!closes_on_focus_loss(true, Some(Instant::now())));
        // 未置顶：等过打开那一刻才按失焦收起，刚开的那一下不算。
        assert!(closes_on_focus_loss(false, Some(Instant::now() - FOCUS_SETTLE)));
        assert!(!closes_on_focus_loss(false, Some(Instant::now())));
        // 还没开过的窗口没有打开时刻，不按失焦处理。
        assert!(!closes_on_focus_loss(false, None));
    }

    #[test]
    #[ignore = "需要独立 WebView2 缓存和 Windows 消息循环"]
    fn webview2_exits_after_all_controllers_close() {
        use windows_sys::Win32::System::Threading::{
            OpenProcess, WaitForSingleObject, PROCESS_SYNCHRONIZE,
        };
        use wry::WebViewExtWindows;

        unsafe {
            let hosts = [0, 1].map(|_| {
                create_window(
                    WS_EX_TOOLWINDOW, w!("STATIC"), "AI Tool WebView2 shutdown test",
                    WS_POPUP, [0, 0, 320, 240], null_mut(),
                ).expect("创建隐藏测试窗口")
            });
            let views = hosts.map(|host| {
                build_view(host, "<html><body>关闭测试</body></html>", 320, 240, "full")
                    .expect("创建测试 WebView2")
            });
            let mut browser_pids = [0; 2];
            for (view, pid) in views.iter().zip(&mut browser_pids) {
                view.webview().BrowserProcessId(pid).expect("取得测试浏览器 PID");
            }
            assert_ne!(browser_pids[0], 0);
            assert_eq!(browser_pids[0], browser_pids[1], "同一缓存应共享浏览器进程");
            let browser = OpenProcess(PROCESS_SYNCHRONIZE, 0, browser_pids[0]);
            assert!(!browser.is_null(), "打开测试浏览器进程句柄");
            let [first, last] = views;
            drop(first);
            assert_eq!(WaitForSingleObject(browser, 0), WAIT_TIMEOUT);
            drop(last);
            for host in hosts {
                DestroyWindow(host);
            }
            let deadline = Instant::now() + Duration::from_secs(10);
            let mut status = WaitForSingleObject(browser, 0);
            while status == WAIT_TIMEOUT && Instant::now() < deadline {
                let mut message: MSG = zeroed();
                while PeekMessageW(&mut message, null_mut(), 0, 0, PM_REMOVE) != 0 {
                    TranslateMessage(&message);
                    DispatchMessageW(&message);
                }
                status = WaitForSingleObject(browser, 25);
            }
            CloseHandle(browser);
            assert_eq!(status, WAIT_OBJECT_0, "最后一个控制器关闭后，测试浏览器应退出");
        }
    }

    #[test]
    fn navigation_allows_one_inline_html_document_and_blocks_remote_pages() {
        let initial = Cell::new(true);
        assert!(allow_webview_navigation("about:blank", &initial));
        assert!(!allow_webview_navigation("https://example.invalid/", &initial));
        assert!(!allow_webview_navigation("data:text/html-other,invalid", &initial));
        assert!(allow_webview_navigation("data:text/html;charset=utf-8;base64,AA==", &initial));
        assert!(!allow_webview_navigation("data:text/html,second", &initial));
    }

    #[test]
    #[ignore = "需要本机 WebView2 和 Windows 消息循环"]
    fn webview2_layered_motion_keeps_state_synchronous() {
        let chat = design::chat_page(&design::ChatPage {
            model_state: "{}",
            history: "<p>会话历史</p>",
            title: "动效测试",
            conversation: &design::welcome(),
            hint: "",
        });
        let first = serde_json::json!(
            full::user_message("第一问")
                + &full::reply("第一答", &[], "turn", None, None)
        );
        let second = serde_json::json!(
            full::user_message("第二问")
                + &full::reply("第二答", &[], "turn", None, None)
        );
        let welcome = serde_json::json!(design::welcome());
        let ready = r#"(() => { try {
          if(window.__motionFailure) return window.__motionFailure;
          const conversationNode=document.querySelector('.conversation');
          const intro=document.querySelector('.feed .welcome');
          if(!intro||!conversationNode||getComputedStyle(conversationNode).display!=='grid')
            return JSON.stringify({waiting:true,intro:!!intro,ready:document.readyState,
              display:conversationNode?getComputedStyle(conversationNode).display:'none',
              html:document.getElementById('content')?.innerHTML.slice(0,120)});
          const dialog=document.getElementById('delete-dialog');
          const shell=document.querySelector('.compose-shell');
          const composer=document.getElementById('composer');
          if(!dialog||!shell||!composer||typeof setConversation!=='function') return 'hooks missing';
          const opening=shell.getBoundingClientRect();
          setConversation('第一段',__FIRST__,'one');
          const moved=shell.getBoundingClientRect();
          const welcomeGhost=!!document.querySelector('.welcome-ghost');
          const composerGhost=!!document.querySelector('.compose-shell-ghost');
          const docking=shell.classList.contains('is-docking');
          const switching=document.querySelectorAll('.transcript > .is-switching').length;
          if(!(welcomeGhost&&composerGhost&&docking&&switching>0&&moved.top>opening.top+10))
            return (window.__motionFailure=JSON.stringify({welcomeGhost,composerGhost,docking,switching,opening:opening.top,moved:moved.top,
              reduced:matchMedia('(prefers-reduced-motion: reduce)').matches,motion:window.motionOK(),
              children:document.getElementById('content').children.length,welcome:document.querySelectorAll('.welcome').length,
              shellClass:shell.className,innerHeight:window.innerHeight}));
          document.querySelector('[data-action=confirm-delete]').click();
          if(!dialog.open) return 'dialog did not open';
          setConversation('第二段',__SECOND__,'two');
          const dialogClosed=!dialog.open;
          const dialogGhost=!!document.querySelector('.dialog-ghost')&&!!document.querySelector('.dialog-scrim-ghost');
          if(!dialogClosed||!dialogGhost) return (window.__motionFailure=JSON.stringify({dialogClosed,dialogGhost}));
          setConversation('全新',__WELCOME__,null);
          const visible=document.querySelector('.feed .welcome');
          const welcomeAnimation=visible?getComputedStyle(visible).animationName:'';
          const movingBack=shell.classList.contains('is-docking')&&!!document.querySelector('.compose-shell-ghost');
          if(!(visible&&welcomeAnimation==='welcome-in'&&movingBack))
            return (window.__motionFailure=JSON.stringify({visible:!!visible,welcomeAnimation,movingBack}));
          const post=window.post;
          window.post=()=>{};
          const draft=document.getElementById('draft');
          draft.value='准备发送';
          draft.dispatchEvent(new Event('input',{bubbles:true}));
          composer.requestSubmit();
          const launching=composer.classList.contains('is-launching');
          window.post=post;
          if(!launching) return (window.__motionFailure='composer did not launch');
          return true;
        } catch(error) { return (window.__motionFailure='motion test error: '+error+' at '+error.stack); } })()"#
            .replace("__FIRST__", &first.to_string())
            .replace("__SECOND__", &second.to_string())
            .replace("__WELCOME__", &welcome.to_string());
        assert_page_ready("full", &chat, &ready, (760, 520));

        let settings = design::settings_page(&design::SettingsPage {
            providers: &[],
            default_model: None,
            page_token: 1,
            language: "auto",
            source_language: "auto",
            quick_hotkey: "Ctrl+F1",
            restore_minutes: 3,
            launch_at_login: false,
            active_hotkey: None,
            tavily_api_key: "",
            theme: "system",
            webdav_state: "{}",
            update_state: r#"{"automatic":true,"version":"0.2.0","phase":"idle"}"#,
            status: "",
            memories: &[], memory_error: "",
            memory_semantic: "",
        });
        let settings_ready = r#"(() => { try {
          if(window.__motionSettingsFailure) return window.__motionSettingsFailure;
          // 轮询可能在回调超时后重跑同一段脚本，交互只能执行一次。
          if(window.__motionSettingsDone) return true;
          if(typeof setProbeStatus!=='function'||typeof setUpdateState!=='function'||
            !document.querySelector('[data-page=keys]')||document.readyState!=='complete') return 'waiting';
          document.querySelector('[data-setting=keys]').click();
          const page=document.querySelector('[data-page=keys]');
          const pageShown=!page.hidden&&page.classList.contains('is-page-arriving');
          const probe=document.querySelector('[data-probe-status=model]');
          setProbeStatus('model','ok','检测成功');
          const statusAnimated=probe.classList.contains('is-arriving')&&probe.textContent==='检测成功';
          const sent=[], post=window.post;
          window.post=message=>sent.push(message);
          const update={automatic:true,version:'0.2.0',phase:'available',latest:'0.3.0',prompt:true};
          setUpdateState(update);
          const dialog=document.getElementById('update-dialog');
          const opened=dialog.open;
          dialog.dispatchEvent(new Event('cancel',{cancelable:true}));
          const closed=!dialog.open;
          const ghost=!!document.querySelector('.dialog-ghost')&&!!document.querySelector('.dialog-scrim-ghost');
          window.post=post;
          if(!(pageShown&&statusAnimated&&opened&&closed&&ghost))
            return (window.__motionSettingsFailure=JSON.stringify({pageShown,statusAnimated,opened,closed,ghost,sent,
              probeText:probe.textContent,probeClass:probe.className}));
          window.__motionSettingsDone=true;
          return true;
        } catch(error) { return (window.__motionSettingsFailure='motion settings error: '+error+' at '+error.stack); } })()"#;
        assert_page_ready("settings", &settings, settings_ready, (760, 560));
    }

    /// 左侧历史每次更新都是同一批会话时，不能整表重写：节点、悬停和入场动画都得原样留着；
    /// 切换当前项只改 aria-current，新会话才插入并只给新行播动画。
    #[test]
    #[ignore = "需要独立 WebView2 缓存和 Windows 消息循环"]
    fn webview2_history_keeps_rows_in_place_while_it_updates() {
        let row = |id: &str, title: &str, active: bool| {
            format!(
                "<button class=\"side-row\" type=\"button\" data-history=\"{id}\" data-group=\"today\" aria-current=\"{active}\" title=\"{title}\"><span>{title}</span></button>",
                active = if active { "true" } else { "false" },
            )
        };
        let long = "我是一只小鸭子我是一只小鸭子";
        let history = |rows: &str| {
            format!("<div class=\"history-section\" data-group=\"today\"><p class=\"history-group\">今天</p>{rows}</div>")
        };
        let same = history(&format!("{}{}", row("a", long, true), row("b", "第二个会话", false)));
        let switched = history(&format!("{}{}", row("a", long, false), row("b", "第二个会话", true)));
        let added = history(&format!(
            "{}{}{}",
            row("c", long, true),
            row("a", long, false),
            row("b", "第二个会话", false)
        ));
        let gone = history(&row("a", long, true));
        let chat = design::chat_page(&design::ChatPage {
            model_state: "{}",
            history: &same,
            title: "历史列表更新测试",
            conversation: &design::welcome(),
            hint: "",
        });
        let ready = r#"(() => { try {
          if(window.__historyCheckDone) return window.__historyCheckDone;
          if(document.readyState!=='complete'||typeof setHistory!=='function') return 'waiting';
          const fail=value=>{ window.__historyCheckDone=JSON.stringify(value); return window.__historyCheckDone; };
          const list=document.getElementById('history');
          const a=list.querySelector('[data-history="a"]');
          if(!a) return fail({missing:'a'});
          a.dataset.keep='1';
          setHistory(__SAME__,true);
          const sameNode=a===list.querySelector('[data-history="a"]')&&a.dataset.keep==='1'&&a.getAttribute('aria-current')==='true'&&a.title===__LONG__;
          if(!sameNode||list.querySelectorAll('.is-arriving').length)
            return fail({step:'same',sameNode,arriving:list.querySelectorAll('.is-arriving').length});
          setHistory(__SWITCHED__,true);
          const b=list.querySelector('[data-history="b"]');
          const switched=a===list.querySelector('[data-history="a"]')&&b&&b.getAttribute('aria-current')==='true'&&
            a.getAttribute('aria-current')==='false'&&a.dataset.keep==='1'&&!list.querySelectorAll('.is-arriving').length;
          if(!switched) return fail({step:'switched',same:a===list.querySelector('[data-history="a"]'),active:b&&b.getAttribute('aria-current')});
          setHistory(__ADDED__,true);
          const c=list.querySelector('[data-history="c"]');
          const order=Array.from(list.querySelectorAll('[data-history]')).map(node=>node.getAttribute('data-history')).join(',');
          const added=c&&c.parentNode.getAttribute('data-group')==='today'&&order==='c,a,b'&&
            c.classList.contains('is-arriving')&&a.dataset.keep==='1'&&list.querySelectorAll('.is-arriving').length===1;
          if(!added) return fail({step:'added',order,arriving:list.querySelectorAll('.is-arriving').length});
          list.querySelectorAll('.is-arriving').forEach(node=>node.classList.remove('is-arriving'));
          setHistory(__ADDED__,true);
          if(a.dataset.keep!=='1'||list.querySelectorAll('.is-arriving').length)
            return fail({step:'stable-add',arriving:list.querySelectorAll('.is-arriving').length});
          setHistory(__GONE__,true);
          const left=Array.from(list.querySelectorAll('[data-history]')).map(node=>node.getAttribute('data-history')).join(',');
          if(left!=='a'||a.dataset.keep!=='1'||list.querySelectorAll('.is-arriving').length)
            return fail({step:'gone',left,keep:a.dataset.keep});
          return true;
        } catch(error) { return (window.__historyCheckDone='history check error: '+error+' at '+error.stack); } })()"#
            .replace("__SAME__", &serde_json::to_string(&same).unwrap_or_default())
            .replace("__SWITCHED__", &serde_json::to_string(&switched).unwrap_or_default())
            .replace("__ADDED__", &serde_json::to_string(&added).unwrap_or_default())
            .replace("__GONE__", &serde_json::to_string(&gone).unwrap_or_default())
            .replace("__LONG__", &serde_json::to_string(long).unwrap_or_default());
        assert_page_ready("full", &chat, &ready, (760, 520));
    }

    /// 历史栏的右缘能拖：列宽跟着指针走，夹在 180–520 且给正文留够 360；宽度记进 localStorage，
    /// 双击清掉记忆回到默认，方向键也能调。
    #[test]
    #[ignore = "需要独立 WebView2 缓存和 Windows 消息循环"]
    fn webview2_history_sidebar_can_be_resized_by_dragging_its_edge() {
        let chat = design::chat_page(&design::ChatPage {
            model_state: "{}",
            history: "",
            title: "历史栏宽度测试",
            conversation: &design::welcome(),
            hint: "",
        });
        let ready = r#"(() => { try {
          if(window.__sidebarCheckDone) return window.__sidebarCheckDone;
          if(document.readyState!=='complete'||typeof window.setHistory!=='function') return 'waiting';
          const fail=value=>{ window.__sidebarCheckDone=JSON.stringify(value); return window.__sidebarCheckDone; };
          const body=document.querySelector('.app-body'), sidebar=document.querySelector('.sidebar');
          const conversation=document.querySelector('.conversation'), handle=document.getElementById('side-resizer');
          if(!body||!sidebar||!conversation||!handle) return fail({missing:{body:!!body,sidebar:!!sidebar,conversation:!!conversation,handle:!!handle}});
          if(handle.getAttribute('role')!=='separator'||handle.getAttribute('aria-orientation')!=='vertical'||handle.getAttribute('tabindex')!=='0')
            return fail({aria:handle.outerHTML.slice(0,160)});
          const key='aitool.sidebar-width';
          // 测试页是 with_html 挂进来的，没有可用的存储源；真机页面在 http://aitool.localhost 下，localStorage 可用。
          let storage=true;
          try{ localStorage.setItem('aitool.__probe','1'); localStorage.removeItem('aitool.__probe'); }catch(error){ storage=false; }
          try{ localStorage.removeItem(key); }catch(error){}
          body.style.removeProperty('--sidebar-w');
          window.dispatchEvent(new Event('resize'));
          const start=sidebar.getBoundingClientRect().width;
          const now=Number(handle.getAttribute('aria-valuenow'));
          if(Math.abs(now-start)>1) return fail({ariaNow:now,start});
          const rect=handle.getBoundingClientRect(), x=rect.left+rect.width/2, y=rect.top+20;
          const pointer=(type,px)=>handle.dispatchEvent(new PointerEvent(type,{bubbles:true,pointerId:7,button:0,clientX:px,clientY:y}));
          const before=conversation.getBoundingClientRect().width;
          pointer('pointerdown',x);
          if(!handle.classList.contains('is-dragging')||!document.body.classList.contains('is-resizing-sidebar'))
            return fail({dragClasses:handle.className,body:document.body.className});
          pointer('pointermove',x+50);
          const dragged=sidebar.getBoundingClientRect().width;
          const shrank=before-conversation.getBoundingClientRect().width;
          let stored=null; try{ stored=Number(localStorage.getItem(key)); }catch(error){}
          if(Math.abs(dragged-(start+50))>1||Math.abs(shrank-50)>2||(storage&&stored!==Math.round(dragged))||
            Number(handle.getAttribute('aria-valuenow'))!==Math.round(dragged))
            return fail({step:'drag',start,dragged,shrank,stored,aria:handle.getAttribute('aria-valuenow')});
          pointer('pointermove',x-5000);
          const minimum=sidebar.getBoundingClientRect().width;
          pointer('pointermove',x+5000);
          const maximum=sidebar.getBoundingClientRect().width;
          const room=Math.min(520,body.clientWidth-360);
          if(minimum!==180||maximum!==room||Number(handle.getAttribute('aria-valuemax'))!==room)
            return fail({step:'clamp',minimum,maximum,room,ariaMax:handle.getAttribute('aria-valuemax')});
          pointer('pointerup',x+5000);
          if(handle.classList.contains('is-dragging')||document.body.classList.contains('is-resizing-sidebar'))
            return fail({step:'release',handle:handle.className,body:document.body.className});
          handle.dispatchEvent(new MouseEvent('dblclick',{bubbles:true}));
          const resetWidth=sidebar.getBoundingClientRect().width;
          let afterReset=null; try{ afterReset=localStorage.getItem(key); }catch(error){}
          if(Math.abs(resetWidth-start)>1||(storage&&afterReset!==null)||body.style.getPropertyValue('--sidebar-w'))
            return fail({step:'reset',resetWidth,start,afterReset,inline:body.style.getPropertyValue('--sidebar-w')});
          handle.dispatchEvent(new KeyboardEvent('keydown',{key:'ArrowRight',bubbles:true}));
          const nudged=sidebar.getBoundingClientRect().width;
          let nudgedStored=null; try{ nudgedStored=Number(localStorage.getItem(key)); }catch(error){}
          if(Math.abs(nudged-(start+16))>1||(storage&&nudgedStored!==Math.round(nudged)))
            return fail({step:'keyboard',nudged,start,nudgedStored});
          handle.dispatchEvent(new MouseEvent('dblclick',{bubbles:true}));
          try{ localStorage.removeItem(key); }catch(error){}
          return true;
        } catch(error) { return (window.__sidebarCheckDone='sidebar check error: '+error+' at '+error.stack); } })()"#;
        assert_page_ready("full", &chat, &ready, (760, 520));
    }

    /// 所有折叠块（工作流、思考过程、搜索来源……）共用同一条 ::details-content 规则：
    /// 内容盒高度从 0 插值到实际高度，打开走 --ease-enter（猛起步再缓停的非线性），收起走 --ease-exit。
    /// 在真实 WebView2 里逐个点开、收起并采样动画中段高度：既不能一步到位，也不能完全不动。
    #[test]
    #[ignore = "需要独立 WebView2 缓存和 Windows 消息循环"]
    fn webview2_disclosures_expand_and_collapse_through_a_non_linear_transition() {
        use vault::{Reference, WorkItem};
        let reference = Reference {
            title: "资料来源".to_owned(),
            url: "https://example.com/source".to_owned(),
            run_id: "motion-run".to_owned(),
        };
        let reply = full::reply_with_work(
            "回答正文。",
            &[WorkItem::Thinking { text: "先想一下".to_owned() }],
            &[&reference],
            "motion-run",
            None,
            None,
            true,
        );
        let html = design::chat_page(&design::ChatPage {
            model_state: "{}",
            history: "",
            title: "折叠动效测试",
            conversation: &format!("{}{}", full::user_message("问题"), reply),
            hint: "",
        });
        let ready = r#"(() => { try {
          const state=window.__detailsMotion;
          if(state) return state.done ? (state.error ? state.error : true) : 'waiting';
          if(typeof setConversation!=='function'||document.readyState!=='complete'||!document.getElementById('content')) return 'waiting';
          const probe=window.__detailsMotion={done:false,error:''};
          const content=document.getElementById('content');
          setConversation('折叠动效',__REPLY__,'motion');
          const row=content.querySelector('.assistant-row[data-run="motion-run"]');
          const chain=row&&row.querySelector('.work-chain');
          const thinking=row&&row.querySelector('.work-thinking');
          const references=row&&row.querySelector('.references');
          if(!chain||!thinking||!references){ probe.error=JSON.stringify({chain:!!chain,thinking:!!thinking,references:!!references,row:!!row}); probe.done=true; return 'waiting'; }
          const wait=ms=>new Promise(resolve=>setTimeout(resolve,ms));
          const box=node=>node.getBoundingClientRect().height;
          const pseudo=node=>getComputedStyle(node,'::details-content');
          const issues=[];
          if(!pseudo(chain).transitionTimingFunction.includes('cubic-bezier(0.16, 1, 0.3, 1)')) issues.push('open easing '+pseudo(chain).transitionTimingFunction);
          if(!pseudo(chain).transitionDuration.split(',')[0].includes('0.34s')) issues.push('open duration '+pseudo(chain).transitionDuration);
          if(!pseudo(chain).transitionProperty.includes('block-size')) issues.push('open property '+pseudo(chain).transitionProperty);
          if(!pseudo(thinking).transitionProperty.includes('block-size')) issues.push('closed property '+pseudo(thinking).transitionProperty);
          if(!pseudo(thinking).transitionTimingFunction.includes('cubic-bezier(0.4, 0, 1, 1)')) issues.push('close easing '+pseudo(thinking).transitionTimingFunction);
          if(!pseudo(thinking).transitionDuration.split(',')[0].includes('0.22s')) issues.push('close duration '+pseudo(thinking).transitionDuration);
          if(pseudo(thinking).blockSize!=='0px') issues.push('closed block-size '+pseudo(thinking).blockSize);
          (async()=>{
            try{
              await wait(320);
              const mid=(label,open,closed,settled)=>{
                if(!(closed+1<open&&open<settled-1)) issues.push(label+' mid='+open.toFixed(1)+' closed='+closed.toFixed(1)+' settled='+settled.toFixed(1));
              };
              // 思考过程：先展开，再收起。点完立刻读一次布局，隐藏窗口里的过渡才会马上起锚。
              const tap=node=>{ node.querySelector('summary').click(); box(node); };
              const tClosed=box(thinking);
              tap(thinking);
              await wait(80);
              const tOpening=box(thinking);
              await wait(320);
              const tOpened=box(thinking);
              if(!(tOpened>tClosed+6)) issues.push('thinking did not open: '+tClosed.toFixed(1)+' -> '+tOpened.toFixed(1));
              mid('thinking open',tOpening,tClosed,tOpened);
              tap(thinking);
              await wait(60);
              const tClosing=box(thinking);
              await wait(240);
              const tShut=box(thinking);
              if(!(tShut<tOpened-6)) issues.push('thinking did not close: '+tOpened.toFixed(1)+' -> '+tShut.toFixed(1));
              mid('thinking close',tClosing,tShut,tOpened);
              // 搜索来源
              const rClosed=box(references);
              tap(references);
              await wait(80);
              const rOpening=box(references);
              await wait(320);
              const rOpened=box(references);
              if(!(rOpened>rClosed+6)) issues.push('references did not open: '+rClosed.toFixed(1)+' -> '+rOpened.toFixed(1));
              mid('references open',rOpening,rClosed,rOpened);
              // 工作流本身：默认展开，先收起再展开
              const cOpened=box(chain);
              tap(chain);
              await wait(60);
              const cClosing=box(chain);
              await wait(240);
              const cClosed=box(chain);
              if(!(cClosed<cOpened-6)) issues.push('workflow did not close: '+cOpened.toFixed(1)+' -> '+cClosed.toFixed(1));
              mid('workflow close',cClosing,cClosed,cOpened);
              tap(chain);
              await wait(80);
              const cOpening=box(chain);
              await wait(320);
              const cReopened=box(chain);
              if(!(cReopened>cClosed+6)) issues.push('workflow did not reopen: '+cClosed.toFixed(1)+' -> '+cReopened.toFixed(1));
              mid('workflow open',cOpening,cClosed,cReopened);
              probe.error=issues.join(' | ');
            }catch(error){ probe.error='motion error: '+error+' at '+error.stack; }
            probe.done=true;
          })();
          return 'waiting';
        } catch(error) { return 'details motion error: '+error+' at '+(error&&error.stack); } })()"#
            .replace("__REPLY__", &serde_json::json!(reply).to_string());
        assert_page_ready("full", &html, &ready, (760, 560));
    }

    /// 走桌面程序使用的 Wry / WebView2 路径，窗口保持隐藏。
    #[test]
    #[ignore = "需要本机 WebView2 和 Windows 消息循环"]
    fn webview2_mounts_the_desktop_pages() {
        let chat = design::chat_page(&design::ChatPage {
            model_state: "{}",
            history: "<p>会话历史</p>",
            title: "启动测试",
            conversation: &design::welcome(),
            hint: "",
        });
        let translation = full::user_message("需要翻译的原文")
            + &full::reply("Text to translate.", &[], "translate", None, None);
        let web_source = vault::Reference {
            title: "公开文档".into(), url: "https://example.invalid/help".into(), run_id: "lookup".into(),
        };
        let searched = full::reply("检索结论 [1]。\n\n详细依据。", &[&web_source], "lookup", None, None)
            + &full::reply("普通追问的回答。", &[], "follow", None, None);
        let translation = serde_json::json!(translation);
        let searched = serde_json::json!(searched);
        let thinking = serde_json::json!(full::reply_with_reasoning(
            "", "先检查 <img src=x>\n再整理。", &[], "thought", Some(""), None,
        ));
        let thought_answer = serde_json::json!(full::reply_with_reasoning(
            "最后的结论", "先检查 <img src=x>\n再整理。", &[], "thought", None, None,
        ));
        let welcome = serde_json::json!(design::welcome());
        let full_ready = format!(r#"(() => {{
          const composer=document.getElementById('composer');
          const heading=document.getElementById('title');
          const remove=document.querySelector('[data-action=confirm-delete]');
          const dialog=document.getElementById('delete-dialog');
          const model=document.getElementById('model-select');
          const think=composer.querySelector('[data-action=thinking]');
          const thinkingInComposer=!!think && !document.querySelector('.topline [data-action=thinking]');
          if(!composer || typeof setConversation!=='function') return false;
          window.setModelState({{models:[{{provider_id:'p',provider_name:'provider',model_id:'test-model',label:'provider · test-model'}}],selected:{{provider_id:'p',model_id:'test-model'}},pinned:false,fallback:false,hint:''}});
          const modelFits=!!model && model.options.length===1 && model.options[0].textContent==='provider · test-model';
          const opening=composer.getBoundingClientRect();
          const prompt=document.querySelector('.welcome').getBoundingClientRect();
          const startedCentered=opening.top/window.innerHeight>.25 &&
            opening.top/window.innerHeight<.72 && opening.top-prompt.bottom<42;
          const title='很长的会话标题'.repeat(9);
          setConversation(title,{translation},'translate');
          remove.click();
          const confirmation=dialog.open;
          dialog.close('cancel');
          const docked=composer.getBoundingClientRect().bottom>window.innerHeight-42;
          const translationShown=!!document.querySelector('.user-bubble') &&
            !!document.querySelector('.assistant-row .mark svg') && heading.dataset.tip===title &&
            heading.textContent.length<=29 && modelFits;
          setConversation('有来源的回答',{searched},'lookup');
          const attribution=document.querySelectorAll('.lookup-label');
          const lead=document.querySelector('.sourced-reply .answer-text > p');
          const avatar=document.querySelector('.assistant-row > .mark');
          const searchShown=!!lead && getComputedStyle(lead).borderInlineStartWidth==='0px' &&
            getComputedStyle(avatar).display!=='none' && attribution.length===1 &&
            getComputedStyle(attribution[0]).display!=='none' &&
            !!document.querySelector('.sourced-reply a.citation') &&
            document.querySelectorAll('.assistant-row').length===2;
          setTranscript({thinking});
          const disclosure=document.querySelector('.work-thinking');
          const startedOpen=disclosure?.open;
          disclosure.open=false;
          setTranscript({thinking});
          const keptCollapsed=!document.querySelector('.work-thinking').open;
          const reopened=document.querySelector('.work-thinking');
          reopened.open=true;
          reopened.querySelector('summary').focus();
          setTranscript({thought_answer});
          const updated=document.querySelector('.work-thinking');
          const thoughtShown=startedOpen&&keptCollapsed&&updated.open&&
            document.activeElement===updated.querySelector('summary')&&
            updated.querySelector('.reasoning-text').textContent.includes('<img src=x>')&&
            !updated.querySelector('img')&&document.querySelector('.answer-text').textContent.trim()==='最后的结论';
          if(!thoughtShown) return JSON.stringify({{
            startedOpen,keptCollapsed,open:updated.open,focus:document.activeElement?.tagName,
            reasoning:updated.querySelector('.reasoning-text').textContent,
            answer:document.querySelector('.answer-text').textContent
          }});
          const post=window.post;
          let deletion;
          window.post=message=>deletion=message;
          remove.click();
          dialog.querySelector('form').requestSubmit(dialog.querySelector('[value=delete]'));
          window.post=post;
          setConversation('新建会话',{welcome},null);
          const sameComposer=composer===document.getElementById('composer');
          if(!(startedCentered && docked && translationShown && searchShown && thoughtShown && confirmation && remove.hidden &&
            deletion?.kind==='delete-session' && deletion.id==='lookup' && thinkingInComposer && modelFits && sameComposer))
            return JSON.stringify({{startedCentered,docked,translationShown,searchShown,thoughtShown,confirmation,
              hidden:remove.hidden,deletion:deletion?.kind,deletionId:deletion?.id,thinkingInComposer,modelFits,
              sameComposer,attribution:attribution.length,attributionDisplay:attribution[0]&&getComputedStyle(attribution[0]).display,
              rows:document.querySelectorAll('.assistant-row').length,lead:!!lead,leadBorder:lead&&getComputedStyle(lead).borderInlineStartWidth,
              avatar:avatar&&getComputedStyle(avatar).display,citation:!!document.querySelector('.sourced-reply a.citation'),
              mark:!!document.querySelector('.assistant-row .mark svg'),bubble:!!document.querySelector('.user-bubble'),
              titleLen:heading.textContent.length}});
          return true;
        }})()"#);
        for size in [(760, 520), (520, 420)] {
            assert_page_ready("full", &chat, &full_ready, size);
        }
        let settings = design::settings_page(&design::SettingsPage {
            providers: &[],
            default_model: None,
            page_token: 1,
            language: "auto",
            source_language: "auto",
            quick_hotkey: "Ctrl+F1",
            restore_minutes: 3,
            launch_at_login: false,
            active_hotkey: None,
            tavily_api_key: "",
            theme: "system",
            webdav_state: "{}",
            update_state: r#"{"automatic":true,"version":"0.2.0","phase":"idle"}"#,
            status: "",
            memories: &[], memory_error: "",
            memory_semantic: "",
        });
        let panel = |kind| design::panel_page(&design::PanelPage {
            kind, target: "auto",
            pinned: false, conversation: "<p>测试正文</p>",
        });
        for (name, html, ready) in [
            ("bar", design::toolbar_page(true),
                "!!document.querySelector('.selection-bar') && typeof window.setSearchAvailable === 'function'"),
            ("settings", settings,
                r#"(() => {
                    const model=document.querySelector('[data-probe=model]');
                    const vision=document.querySelector('[data-probe=vision]');
                    const search=document.querySelector('[data-probe=search]');
                    if(!model||!vision||!search||typeof window.setProbeStatus!=='function') return 'probe controls missing';
                    if(model.closest('section')!==vision.closest('section') ||
                       model.closest('section')===search.closest('section')) return 'probe cards incorrect';
                    const sent=[];
                    const post=window.post;
                    window.post=message=>sent.push(message);
                    setProbeStatus('model','wait','正在检测');
                    const independent=model.disabled&&!vision.disabled&&!search.disabled;
                    setProbeStatus('model','ok','检测成功');
                    vision.click();
                    document.querySelector('[data-setting=keys]').click();
                    const shortcut=document.querySelector('[data-field=quick_hotkey]');
                    shortcut.focus();
                    shortcut.dispatchEvent(new KeyboardEvent('keydown',{key:'F2',code:'F2',ctrlKey:true,bubbles:true,cancelable:true}));
                    setHotkey('Ctrl+F2');
                    const minutes=document.querySelector('[data-field=restore_minutes]');
                    minutes.value='90';
                    document.querySelector('[data-action=save]').click();
                    const update={automatic:true,version:'0.2.0',phase:'available',latest:'0.3.0',prompt:true};
                    setUpdateState({...update,phase:'idle',prompt:false});
                    setUpdateState(update);
                    const dialog=document.getElementById('update-dialog');
                    const prompted=dialog.open&&document.querySelector('[data-setting=update]').getAttribute('aria-current')==='true';
                    dialog.dispatchEvent(new Event('cancel',{cancelable:true}));
                    const dismissed=!dialog.open;
                    setUpdateState({...update,prompt:false});
                    document.querySelector('[data-action=update-review]').click();
                    const reviewed=dialog.open;
                    dialog.querySelector('[value=install]').click();
                    window.post=post;
                    const passed=independent&&shortcut.readOnly&&shortcut.value==='Ctrl+F2'&&
                      sent.some(message=>message.kind==='probe'&&message.probe==='vision')&&
                      sent.some(message=>message.kind==='set-shortcut'&&message.quick_hotkey==='Ctrl+F2')&&
                      sent.some(message=>message.kind==='save'&&message.page==='keys'&&message.restore_minutes==='90')&&
                      prompted&&dismissed&&
                      sent.filter(message=>message.kind==='update-dismiss').length===1&&
                      sent.filter(message=>message.kind==='update-install').length===1;
                    document.querySelector('[data-setting=model]').click();
                    return passed||JSON.stringify({independent,prompted,dismissed,reviewed,sent,active:document.activeElement?.tagName});
                })()"#),
            ("result", panel(design::PanelKind::Translate),
                r#"(() => {
                  const target=!!document.querySelector('#target');
                  const answer=typeof window.setAnswer;
                  return target&&answer==='function' ? true :
                    'result diag '+JSON.stringify({target,answer,ready:document.readyState,
                      scripts:[...document.scripts].map(script=>script.textContent.length)});
                })()"#),
            ("quick", panel(design::PanelKind::Quick),
                r#"(() => {
                  const draft=document.getElementById('draft');
                  if(!draft || typeof window.setRunning!=='function') return false;
                  const pin=document.querySelector('[data-action=pin]');
                  const close=document.querySelector('[data-action=close]');
                  if(!close || close.hidden) return false;
                  const post=window.post;
                  let picker;
                  window.post=message=>picker=message;
                  document.getElementById('pick-attachments').click();
                  if(picker?.kind!=='pick-attachments') { window.post=post; return false; }
                  addAttachments(picker.token,'',[{id:'test',name:'示例.txt',size:8}]);
                  const remove=document.querySelector('.attachment-chip button');
                  const svgRemove=remove?.querySelector(':scope > svg[aria-hidden=true]') &&
                    remove.getAttribute('aria-label')==='移除 示例.txt' && !remove.textContent.trim();
                  remove?.click();
                  if(!svgRemove || !document.getElementById('attachment-chips').hidden) { window.post=post; return false; }
                  const escape=()=>draft.dispatchEvent(new KeyboardEvent('keydown',{key:'Escape',bubbles:true,cancelable:true}));
                  const sent=[];
                  window.post=message=>sent.push(message.kind);
                  window.dispatchEvent(new Event('blur'));
                  draft.dispatchEvent(new KeyboardEvent('keydown',{key:'Escape',bubbles:true,repeat:true}));
                  draft.dispatchEvent(new KeyboardEvent('keydown',{key:'Escape',bubbles:true,isComposing:true}));
                  const stayedOpen=sent.length===0;
                  escape();
                  close.click();
                  pin.click();
                  const canClickClose=!close.hidden && document.getElementById('pin-state').textContent.includes('关闭按钮');
                  escape();
                  close.click();
                  pin.click();
                  escape();
                  close.click();
                  window.post=post;
                  const passed=stayedOpen && canClickClose && !close.hidden &&
                    sent.join(',')==='escape,close,pin,escape,close,pin,escape,close';
                  return passed || JSON.stringify({stayedOpen,canClickClose,hidden:close.hidden,sent});
                })()"#),
        ] {
            assert_page_ready(name, &html, ready, (480, 320));
        }

        let first = vault::Reference {
            title: "一条很长的来源标题 ".repeat(20), url: "https://example.invalid/article".to_owned(),
            run_id: "search-test".to_owned(),
        };
        let sources = [&first];
        let conversation = full::turn_card(
            vault::TurnMode::Search, "选区原文", None,
            &full::reply("回答第一段 [1]。", &sources, "search-test", None, None),
            "search-test",
        );
        let search_page = design::panel_page(&design::PanelPage {
            kind: design::PanelKind::Search, target: "auto",
            pinned: false, conversation: &conversation,
        });
        let updated = serde_json::json!(full::turn_card(
            vault::TurnMode::Search, "选区原文", None,
            &full::reply("回答第一段 [1]。\n\n回答第二段。", &sources, "search-test", None, None),
            "search-test",
        ));
        let ready = format!(r#"(() => {{
          const details=document.querySelector('details.references');
          const citation=document.querySelector('a.citation');
          if (!details || details.open || !citation || typeof setAnswer !== 'function')
            return 'search diag '+JSON.stringify({{details:!!details,open:details&&details.open,
              citation:!!citation,answer:typeof setAnswer}})+' '+
              (document.getElementById('content')?.innerHTML.slice(0,300)||'');
          if (citation.href!=='https://example.invalid/article') return 'search diag href '+citation.href;
          details.open=true;
          details.querySelector('summary').focus();
          setAnswer({updated},'');
          const next=document.querySelector('details.references');
          const feed=document.getElementById('float-body');
          const summary=next.querySelector('summary');
          const copy=document.querySelector('[data-action=copy]');
          const copyLabel=copy&&copy.querySelector('.copy-reply-label');
          const response=next.closest('.response');
          const toolbar=next.closest('.response-toolbar');
          const lead=document.querySelector('.answer-text > p');
          const detail=document.querySelector('.answer-text > p + p');
          const composer=document.getElementById('composer').getBoundingClientRect();
          const footer=document.querySelector('.float-footer').getBoundingClientRect();
          const passed=next.open && document.activeElement===next.querySelector('summary') &&
            next.querySelector('small').textContent==='example.invalid' &&
            !!next.querySelector('.source-external svg[aria-hidden=true]') &&
            !!summary.querySelector('.disclosure svg[aria-hidden=true]') &&
            feed.scrollWidth<=feed.clientWidth+1 && copy && lead && detail && response && toolbar &&
            !!next.closest('.search-turn') && getComputedStyle(response).display==='block' &&
            copyLabel&&copyLabel.textContent==='复制' && copy.classList.contains('copy-reply') &&
            Math.abs(summary.getBoundingClientRect().top-copy.getBoundingClientRect().top)<=2 &&
            summary.getBoundingClientRect().right<=copy.getBoundingClientRect().left &&
            composer.bottom<=footer.top && footer.bottom<=window.innerHeight &&
            Number(getComputedStyle(lead).fontWeight)>Number(getComputedStyle(detail).fontWeight);
          next.open=false;
          if(passed) return true;
          return 'search diag '+JSON.stringify({{open:next.open,summaryFocus:document.activeElement===next.querySelector('summary'),
            small:next.querySelector('small')?.textContent,external:!!next.querySelector('.source-external svg[aria-hidden=true]'),
            disclosure:!!summary.querySelector('.disclosure svg[aria-hidden=true]'),noOverflow:feed.scrollWidth<=feed.clientWidth+1,
            copy:!!copy,lead:!!lead,detail:!!detail,response:!!response,toolbar:!!toolbar,searchTurn:!!next.closest('.search-turn'),
            responseDisplay:response&&getComputedStyle(response).display,
            summaryTop:summary.getBoundingClientRect().top,copyTop:copy?.getBoundingClientRect().top,
            summaryRight:summary.getBoundingClientRect().right,copyLeft:copy?.getBoundingClientRect().left,
            composerBottom:composer.bottom,footerTop:footer.top,footerBottom:footer.bottom,innerHeight:window.innerHeight,
            leadWeight:lead&&getComputedStyle(lead).fontWeight,detailWeight:detail&&getComputedStyle(detail).fontWeight}});
        }})()"#);
        for size in [(320, 320), (468, 788)] {
            assert_page_ready("result", &search_page, &ready, size);
        }

        let direction = vault::TranslationDirection { source: "中文".into(), target: "English".into() };
        let first = full::translation_turn("5 个来源", Some(&direction), &full::reply("5 sources", &[], "first", None, None), "first");
        let second_direction = vault::TranslationDirection { source: "auto".into(), target: "简体中文".into() };
        let long_original = "Open the downloaded file and verify the contents before continuing. ".repeat(5);
        let second = full::translation_turn(&long_original, Some(&second_direction),
            &full::reply("打开下载的文件。", &[], "second", None, None), "second");
        let german = vault::TranslationDirection { source: "auto".into(), target: "Deutsch".into() };
        let retranslated = full::translation_turn(&long_original, Some(&german),
            &full::reply("Öffnen Sie die heruntergeladene Datei.", &[], "second", None, None), "second");
        let updated = serde_json::json!(format!("{first}{retranslated}"));
        let page = design::panel_page(&design::PanelPage {
            kind: design::PanelKind::Translate, target: "auto", pinned: false,
            conversation: &format!("{first}{second}"),
        });
        let ready = format!(r#"(() => {{
          if(window.translationTestPassed) return true;
          if(window.translationTestFailure) return window.translationTestFailure;
          const fail=reason=>window.translationTestFailure=reason;
          const turns=document.querySelectorAll('.translation-turn');
          if (turns.length!==2 || typeof setAnswer!=='function')
            return 'translate diag '+JSON.stringify({{turns:turns.length,answer:typeof setAnswer,
              html:document.getElementById('content')?.innerHTML.slice(0,240)}});
          try {{
          const [first,second]=turns;
          const copyButton=first.querySelector('[data-action=copy]');
          const copy=copyButton.getBoundingClientRect();
          const answer=first.querySelector('.answer-text').getBoundingClientRect();
          const card=first.getBoundingClientRect();
          const feed=document.getElementById('float-body');
          const original=second.querySelector('details.translation-source');
          if(!original) return fail('missing source disclosure');
          if(original.open) return fail('source started expanded');
          if(first.querySelector('.translation-direction').textContent!=='中文 译为 英语' ||
            second.querySelector('.translation-direction').textContent!=='自动识别 译为 简体中文' ||
            document.querySelector('#target').value!=='auto') return fail('initial language labels');
          const rightGap=card.right-copy.right, bottomGap=card.bottom-copy.bottom;
          if(copy.width<=0 || copy.height<=0 || rightGap<8 || rightGap>12 || bottomGap<8 || bottomGap>12 ||
            copy.top<answer.bottom+4 || copy.left<card.left || copy.bottom>card.bottom)
            return fail('copy corner '+JSON.stringify({{rightGap,bottomGap,copyTop:copy.top,answerBottom:answer.bottom,
              cardRight:card.right,cardBottom:card.bottom}}));
          if(copyButton.querySelector('.copy-reply-label')?.textContent!=='复制' ||
            !copyButton.classList.contains('copy-reply') ||
            getComputedStyle(copyButton).minWidth!=='72px' || getComputedStyle(copyButton).minHeight!=='32px' ||
            getComputedStyle(copyButton).fontSize!=='12px')
            return fail('copy button label or metrics '+JSON.stringify({{label:copyButton.querySelector('.copy-reply-label')?.textContent,
              cls:copyButton.className,minWidth:getComputedStyle(copyButton).minWidth,minHeight:getComputedStyle(copyButton).minHeight,
              fontSize:getComputedStyle(copyButton).fontSize}}));
          if(feed.scrollWidth>feed.clientWidth+1)
            return fail('translation overflow '+JSON.stringify([feed.scrollWidth,feed.clientWidth]));
          const editor=document.getElementById('draft');
          const send=window.post;
          let submitted;
          window.post=message=>{{submitted=message;}};
          editor.value='翻译成德文';
          editor.dispatchEvent(new Event('input'));
          editor.dispatchEvent(new KeyboardEvent('keydown',{{key:'Enter',bubbles:true,cancelable:true}}));
          window.post=send;
          if(submitted?.kind!=='send'||submitted.text!=='翻译成德文') return fail('keyboard submission');
          finishSend(true,submitted.text);
          original.open=true;
          original.querySelector('summary').focus();
          setAnswer({updated},'');
          const current=document.querySelectorAll('.translation-turn')[1];
          const expanded=current.querySelector('details.translation-source');
          const keptOpen=expanded.open && expanded.querySelector('summary')===document.activeElement;
          let clipboard;
          const execCommand=document.execCommand;
          document.execCommand=command=>{{clipboard=command==='copy'&&document.querySelector('body > textarea')?.value;return true;}};
          current.querySelector('[data-action=copy]').click();
          document.execCommand=execCommand;
          if (!keptOpen) return fail('disclosure state or focus');
          if (editor.value!=='') return fail('accepted draft was not cleared');
          if (current.querySelector('.translation-direction').textContent!=='自动识别 译为 德语') return fail('target label');
          if (clipboard!=='Öffnen Sie die heruntergeladene Datei.') return fail('copied value: '+clipboard);
          return window.translationTestPassed=true;
          }} catch(error) {{ return fail(String(error)); }}
        }})()"#);
        assert_page_ready("result", &page, &ready, (320, 420));
    }

    /// 对话回复没有卡片外框，复制按钮同样靠右下：右缘留 10px，整条工具条在回答正文下方。
    #[test]
    #[ignore = "需要独立 WebView2 缓存和 Windows 消息循环"]
    fn webview2_chat_reply_copy_button_anchors_to_bottom_right() {
        let chat = design::chat_page(&design::ChatPage {
            model_state: "{}",
            history: "<p>会话历史</p>",
            title: "复制按钮测试",
            conversation: &design::welcome(),
            hint: "",
        });
        let reply = serde_json::json!(
            full::user_message("问一句")
                + &full::reply("第一段回答，继续写下面的内容。最后以结论收尾。", &[], "turn", None, None)
        );
        let ready = r#"(() => { try {
          if(window.__copyFailure) return window.__copyFailure;
          if(window.__copyLayoutPassed) return true;
          const conversationNode=document.querySelector('.conversation');
          if(!conversationNode||getComputedStyle(conversationNode).display!=='grid')
            return JSON.stringify({waiting:true,ready:document.readyState,found:!!conversationNode,
              display:conversationNode?getComputedStyle(conversationNode).display:'',
              welcome:!!document.querySelector('.feed .welcome')});
          if(typeof setConversation!=='function') return 'hooks missing';
          setConversation('对话一',__REPLY__,'one');
          const row=document.querySelector('#content .assistant-row');
          const response=row?.querySelector('.response');
          const toolbar=response?.querySelector(':scope > .response-toolbar:not(.response-toolbar-sources)');
          const copy=toolbar?.querySelector('[data-action=copy]');
          const answer=response?.querySelector('.answer-text');
          if(!copy||!answer||!toolbar) return JSON.stringify({missing:true,toolbar:!!toolbar,copy:!!copy,answer:!!answer});
          const c=copy.getBoundingClientRect(), t=toolbar.getBoundingClientRect(), r=response.getBoundingClientRect(), a=answer.getBoundingClientRect();
          const result={gap:r.right-c.right,below:c.top-a.bottom,
            copy:[c.left,c.top,c.width,c.height],right:r.right,answerBottom:a.bottom,
            justify:getComputedStyle(toolbar).justifyContent,width:window.innerWidth};
          if(c.width<=0||c.height<=0||result.gap<8||result.gap>12)
            return (window.__copyFailure=JSON.stringify(result));
          if(t.right>r.right+1||c.left<r.left||c.right>r.right||c.top<a.bottom-1)
            return (window.__copyFailure=JSON.stringify(result));
          return window.__copyLayoutPassed=true;
        } catch(error) { return (window.__copyFailure='copy layout test error: '+error+' at '+error.stack); } })()"#
            .replace("__REPLY__", &reply.to_string());
        assert_page_ready("full", &chat, &ready, (760, 520));
    }

    /// 主题设置：页面根上的偏好决定整页令牌；浅色、深色、跟随系统各按自己的规则算色。
    #[test]
    #[ignore = "需要独立 WebView2 缓存和 Windows 消息循环"]
    fn webview2_theme_preference_switches_page_tokens() {
        let page = theme::themed_html(
            &design::settings_page(&design::SettingsPage {
                providers: &[],
                default_model: None,
                page_token: 1,
                language: "auto",
                source_language: "auto",
                quick_hotkey: "Ctrl+F1",
                restore_minutes: 3,
                launch_at_login: false,
                active_hotkey: None,
                tavily_api_key: "",
                theme: "system",
                webdav_state: "{}",
                update_state: "{}",
                status: "",
                memories: &[], memory_error: "",
                memory_semantic: "",
            }),
            "system",
        );
        let ready = r#"(() => { try {
          if(window.__themeFailure) return window.__themeFailure;
          if(window.__themePassed) return true;
          const root=document.documentElement;
          const select=document.querySelector('[data-field=theme]');
          if(!root||!select) return 'waiting for the settings page';
          const read=()=>({ink:getComputedStyle(document.body).color,scheme:getComputedStyle(root).colorScheme});
          const opened=root.getAttribute('data-theme')==='system'&&select.value==='system';
          root.setAttribute('data-theme','light');
          const light=read();
          root.setAttribute('data-theme','dark');
          const dark=read();
          root.setAttribute('data-theme','system');
          const system=read();
          const wants=window.matchMedia('(prefers-color-scheme: dark)').matches;
          const ok=opened&&light.scheme==='light'&&dark.scheme==='dark'&&
            system.scheme==='light dark'&&light.ink!==dark.ink&&
            system.ink===(wants?dark.ink:light.ink);
          if(!ok){
            window.__themeFailure=JSON.stringify({opened,light,dark,system,wants,
              options:select.options.length,selected:select.value});
            window.__themePassed=false;
            return window.__themeFailure;
          }
          return window.__themePassed=true;
        } catch(error) {
          window.__themePassed=false;
          return (window.__themeFailure='theme switch test error: '+error+' at '+error.stack);
        } })()"#;
        assert_page_ready("settings", &page, &ready, (980, 720));
    }

    /// 自绘提示层必须接管 title / alt，长路径要换行收在窗口内，原生提示不再出现。
    #[test]
    #[ignore = "需要本机 WebView2 和 Windows 消息循环"]
    fn webview2_shows_a_custom_tooltip_for_titles_and_image_alts() {
        let history = r#"<button class="side-row" type="button" data-history="long" title="Z:\学习资料\研究生学习资料\Weighted Prediction of Multimodal Documents for a Very Long File Name That Should Wrap Comfortably">路径历史</button><img class="tip-test-image" src="data:image/gif;base64,R0lGODlhAQABAIAAAAAAAP///ywAAAAAAQABAAACAUwAOw==" alt="DeepSeek 模型">"#;
        let page = design::chat_page(&design::ChatPage {
            model_state: "{}",
            history,
            title: "提示层测试",
            conversation: "",
            hint: "",
        });
        let ready = r#"(() => {
          const row=document.querySelector('[data-history=long]');
          const image=document.querySelector('.tip-test-image');
          const tip=document.querySelector('.aitool-tip');
          if(!row || !image || !tip) return JSON.stringify({row:!!row,image:!!image,tip:!!tip});
          const state=window.__tooltipCheck||(window.__tooltipCheck={phase:'initial'});
          const visible=tip.classList.contains('is-visible') && getComputedStyle(tip).visibility==='visible';
          if(state.phase==='initial'){
            const nativeLeft=document.querySelectorAll('[title]').length;
            const initialOk=!!row.dataset.tip && row.dataset.tip.includes('Weighted Prediction of Multimodal Documents') &&
              !row.hasAttribute('title') && row.dataset.tip.length>100 && nativeLeft===0 &&
              image.dataset.tip==='DeepSeek 模型' && image.alt==='DeepSeek 模型' && !image.hasAttribute('title') &&
              !visible && getComputedStyle(tip).visibility==='hidden';
            if(!initialOk) return JSON.stringify({nativeLeft,rowTip:row.dataset.tip?.length,rowHasTitle:row.hasAttribute('title'),
              imageTip:image.dataset.tip,alt:image.alt,visible,visibility:getComputedStyle(tip).visibility});
            row.dispatchEvent(new PointerEvent('pointerover',{bubbles:true,relatedTarget:document.body}));
            state.phase='row';
            return 'waiting for the row tooltip';
          }
          if(state.phase==='row'){
            if(!visible) return 'waiting for the row tooltip';
            const rect=tip.getBoundingClientRect(), target=row.getBoundingClientRect(), style=getComputedStyle(tip);
            const anchored=tip.dataset.placement==='top' ? rect.bottom<=target.top+.5 : rect.top>=target.bottom-.5;
            const styled=style.position==='fixed' && style.pointerEvents==='none' &&
              style.backgroundImage!=='none' && style.backdropFilter.includes('blur') &&
              parseFloat(style.borderTopWidth)>=1 && style.boxShadow!=='none' &&
              parseFloat(style.borderTopLeftRadius)>=12 && rect.width<=362;
            const contained=rect.left>=8 && rect.right<=innerWidth-8 && rect.top>=8 &&
              rect.bottom<=innerHeight-8 && tip.scrollWidth<=tip.clientWidth+1 && anchored;
            if(!(tip.textContent===row.dataset.tip && styled && contained))
              return JSON.stringify({text:tip.textContent===row.dataset.tip,styled,contained,anchored,
                placement:tip.dataset.placement,rect:{left:rect.left,right:rect.right,top:rect.top,bottom:rect.bottom,width:rect.width},
                target:{top:target.top,bottom:target.bottom},viewport:{w:innerWidth,h:innerHeight},
                overflow:tip.scrollWidth-tip.clientWidth,style:{position:style.position,pointerEvents:style.pointerEvents,
                  backgroundImage:style.backgroundImage,backdropFilter:style.backdropFilter,border:style.borderTopWidth,
                  shadow:style.boxShadow,radius:style.borderTopLeftRadius}});
            row.dispatchEvent(new PointerEvent('pointerout',{bubbles:true,relatedTarget:document.body}));
            state.phase='closed';
            return 'waiting for the row tooltip to hide';
          }
          if(state.phase==='closed'){
            if(visible) return 'waiting for the row tooltip to hide';
            image.dispatchEvent(new PointerEvent('pointerover',{bubbles:true,relatedTarget:document.body}));
            state.phase='image';
            return 'waiting for the image tooltip';
          }
          if(state.phase==='image'){
            if(!visible) return 'waiting for the image tooltip';
            if(tip.textContent!=='DeepSeek 模型') return 'image tip text: '+tip.textContent;
            const probe=document.createElement('img');
            probe.className='tip-probe';
            probe.alt='动态添加的模型说明';
            probe.src=image.src;
            document.body.append(probe);
            state.phase='dynamic';
            return 'waiting for the image alt to sync';
          }
          if(state.phase==='dynamic'){
            const probe=document.querySelector('.tip-probe');
            if(!probe || probe.dataset.tip!=='动态添加的模型说明') return 'waiting for the image alt to sync';
            const ok=probe.alt==='动态添加的模型说明' && !probe.hasAttribute('title');
            return ok || 'image alt changed';
          }
          return 'unknown tooltip phase';
        })()"#;
        assert_page_ready("full", &page, ready, (760, 560));
        let bar_ready = r#"(() => {
          const search=document.querySelector('[data-action=search]');
          const tip=document.querySelector('.aitool-tip');
          if(!search || !tip) return JSON.stringify({search:!!search,tip:!!tip});
          const state=window.__barTipCheck||(window.__barTipCheck={phase:'initial'});
          const visible=tip.classList.contains('is-visible') && getComputedStyle(tip).visibility==='visible';
          if(state.phase==='initial'){
            if(!search.dataset.tip || search.hasAttribute('title') || document.querySelectorAll('[title]').length)
              return JSON.stringify({tip:search.dataset.tip,title:search.hasAttribute('title'),
                native:document.querySelectorAll('[title]').length});
            search.dispatchEvent(new PointerEvent('pointerover',{bubbles:true,relatedTarget:document.body}));
            state.phase='open';
            return 'waiting for the compact tooltip';
          }
          if(state.phase==='open'){
            if(!visible) return 'waiting for the compact tooltip';
            const rect=tip.getBoundingClientRect();
            const ok=tip.classList.contains('is-compact') && tip.textContent===search.dataset.tip &&
              rect.left>=4 && rect.right<=innerWidth-4 && rect.top>=4 && rect.bottom<=innerHeight-4 &&
              rect.width<=innerWidth-8 && rect.height<=innerHeight-8;
            return ok || JSON.stringify({text:tip.textContent,compact:tip.classList.contains('is-compact'),
              rect:{left:rect.left,right:rect.right,top:rect.top,bottom:rect.bottom,width:rect.width,height:rect.height},
              viewport:{width:innerWidth,height:innerHeight}});
          }
          return 'unknown compact tooltip phase';
        })()"#;
        assert_page_ready("bar", &design::toolbar_page(false), bar_ready, (274, 38));
    }

    /// 自绘下拉层：开关与选项都有非线性动画，长列表继承全局滚动条，
    /// 鼠标/键盘/点外关闭都只走同一套 value 与 change 语义。
    #[test]
    #[ignore = "需要本机 WebView2 和 Windows 消息循环"]
    fn webview2_select_menus_use_custom_motion_and_global_scrollbars() {
        let page = design::settings_page(&design::SettingsPage {
            providers: &[],
            default_model: None,
            page_token: 1,
            language: "auto",
            source_language: "auto",
            quick_hotkey: "Ctrl+F1",
            restore_minutes: 3,
            launch_at_login: false,
            active_hotkey: None,
            tavily_api_key: "",
            theme: "system",
            webdav_state: "{}",
            update_state: r#"{"automatic":true,"version":"0.2.0","phase":"idle"}"#,
            status: "",
            memories: &[], memory_error: "",
            memory_semantic: "",
        });
        let ready = r#"(() => {
          if(window.selectMenuTestPassed) return true;
          if(window.selectMenuTestFailure) return window.selectMenuTestFailure;
          const fail=reason=>window.selectMenuTestFailure=reason;
          const select=document.querySelector('[data-field=language]');
          if(!select) return fail('language select missing');
          const menu=document.getElementById(select.getAttribute('aria-controls'));
          if(!menu) return fail('custom listbox missing');
          document.querySelector('[data-setting=language]').click();
          const state=window.__selectMenuCheck||(window.__selectMenuCheck={phase:'initial'});
          const visible=()=>getComputedStyle(menu).visibility==='visible';
          if(state.phase==='initial'){
            const hidden=!menu.classList.contains('is-open') && !menu.classList.contains('is-closing') && !visible();
            if(select.getAttribute('aria-expanded')!=='false' || !hidden ||
              getComputedStyle(select).appearance!=='none' ||
              document.querySelectorAll('.select-menu').length!==document.querySelectorAll('select').length ||
              menu.querySelectorAll('.select-option').length!==0){
              return fail('initial '+JSON.stringify({expanded:select.getAttribute('aria-expanded'),hidden,
                appearance:getComputedStyle(select).appearance,
                menus:document.querySelectorAll('.select-menu').length,selects:document.querySelectorAll('select').length,
                options:menu.querySelectorAll('.select-option').length}));
            }
            window.__languageChanges=0;
            select.addEventListener('change',()=>window.__languageChanges++);
            select.click();
            const style=getComputedStyle(menu);
            const options=[...menu.querySelectorAll('.select-option')];
            const first=options[0]&&getComputedStyle(options[0]);
            const second=options[1]&&getComputedStyle(options[1]);
            const bar=getComputedStyle(menu,'::-webkit-scrollbar');
            const thumb=getComputedStyle(menu,'::-webkit-scrollbar-thumb');
            const rect=menu.getBoundingClientRect();
            const checks={
              expanded:select.getAttribute('aria-expanded')==='true',
              activeFocus:document.activeElement===select,
              openClass:menu.classList.contains('is-open')&&menu.getAttribute('aria-hidden')==='false',
              openMotion:style.animationName==='select-menu-in'&&style.animationTimingFunction==='cubic-bezier(0.16, 1, 0.3, 1)',
              optionCount:options.length===10,
              optionMotion:first&&second&&first.animationName==='select-option-in'&&
                second.animationName==='select-option-in'&&parseFloat(second.animationDelay)>parseFloat(first.animationDelay),
              fixedPortal:style.position==='fixed'&&menu.parentElement===document.body,
              styledGlass:style.backdropFilter.includes('blur')&&style.overflowY==='auto',
              scrollable:menu.scrollHeight>menu.clientHeight,
              globalScrollbar:bar.width==='10px'&&thumb.borderTopWidth==='3px',
              contained:rect.left>=8-.5&&rect.right<=innerWidth-8+.5&&rect.top>=8-.5&&rect.bottom<=innerHeight-8+.5,
              activeFirst:menu.querySelector('.select-option.is-active')?.textContent==='自动选择'&&
                select.getAttribute('aria-activedescendant')===options[0].id,
            };
            if(Object.values(checks).some(value=>!value)){
              return fail('open '+JSON.stringify({...checks,style:{animation:style.animationName,easing:style.animationTimingFunction,
                backdrop:style.backdropFilter,overflow:style.overflowY,position:style.position},
                first:first&&{name:first.animationName,delay:first.animationDelay},
                second:second&&{name:second.animationName,delay:second.animationDelay},
                scrollbar:{width:bar.width,border:thumb.borderTopWidth},scroll:{height:menu.scrollHeight,client:menu.clientHeight},
                rect:{left:rect.left,right:rect.right,top:rect.top,bottom:rect.bottom},
                viewport:{w:innerWidth,h:innerHeight},active:menu.querySelector('.select-option.is-active')?.textContent,
                wantedId:options[0]?.id,activeId:select.getAttribute('aria-activedescendant')}));
            }
            select.dispatchEvent(new KeyboardEvent('keydown',{key:'ArrowDown',bubbles:true,cancelable:true}));
            const active=menu.querySelector('.select-option.is-active');
            if(!active||active.textContent!=='简体中文'||select.getAttribute('aria-activedescendant')!==active.id){
              return fail('arrow down '+JSON.stringify({active:active?.textContent,
                activeId:select.getAttribute('aria-activedescendant'),wanted:active?.id}));
            }
            select.dispatchEvent(new KeyboardEvent('keydown',{key:'Enter',bubbles:true,cancelable:true}));
            const closeStyle=getComputedStyle(menu);
            const closing={
              value:select.value==='简体中文',
              changed:window.__languageChanges===1,
              collapsed:select.getAttribute('aria-expanded')==='false',
              closingClass:menu.classList.contains('is-closing')&&!menu.classList.contains('is-open'),
              closeMotion:closeStyle.animationName==='select-menu-out'&&
                closeStyle.animationTimingFunction==='cubic-bezier(0.4, 0, 0.9, 0.35)',
            };
            if(Object.values(closing).some(value=>!value)){
              return fail('keyboard select '+JSON.stringify({...closing,value:select.value,
                changes:window.__languageChanges,animation:closeStyle.animationName,easing:closeStyle.animationTimingFunction}));
            }
            state.phase='closed1';
            return 'waiting for select menu close';
          }
          if(state.phase==='closed1'){
            if(menu.classList.contains('is-closing')||visible()) return 'waiting for select menu close';
            select.focus();
            let documentEscapes=0;
            const countEscape=()=>{documentEscapes++;};
            document.addEventListener('keydown',countEscape);
            select.dispatchEvent(new KeyboardEvent('keydown',{key:'ArrowDown',bubbles:true,cancelable:true}));
            const reopened=menu.classList.contains('is-open')&&select.getAttribute('aria-expanded')==='true';
            select.dispatchEvent(new KeyboardEvent('keydown',{key:'Escape',bubbles:true,cancelable:true}));
            document.removeEventListener('keydown',countEscape);
            if(!reopened||documentEscapes!==0||select.getAttribute('aria-expanded')!=='false'||
              !menu.classList.contains('is-closing')){
              return fail('escape '+JSON.stringify({reopened,documentEscapes,expanded:select.getAttribute('aria-expanded'),
                closing:menu.classList.contains('is-closing')}));
            }
            state.phase='closed2';
            return 'waiting for select menu close';
          }
          if(state.phase==='closed2'){
            if(menu.classList.contains('is-closing')||visible()) return 'waiting for select menu close';
            select.click();
            const deutsch=[...menu.querySelectorAll('.select-option')].find(option=>option.textContent==='德语');
            if(!deutsch) return fail('Deutsch option missing');
            deutsch.click();
            if(select.value!=='Deutsch'||window.__languageChanges!==2||select.getAttribute('aria-expanded')!=='false'||
              !menu.classList.contains('is-closing')){
              return fail('mouse select '+JSON.stringify({value:select.value,changes:window.__languageChanges,
                expanded:select.getAttribute('aria-expanded'),closing:menu.classList.contains('is-closing')}));
            }
            state.phase='closed3';
            return 'waiting for select menu close';
          }
          if(state.phase==='closed3'){
            if(menu.classList.contains('is-closing')||visible()) return 'waiting for select menu close';
            select.click();
            if(!menu.classList.contains('is-open')) return fail('reopen for outside pointer failed');
            document.getElementById('settings-title').dispatchEvent(new PointerEvent('pointerdown',{bubbles:true,cancelable:true}));
            if(select.getAttribute('aria-expanded')!=='false'||!menu.classList.contains('is-closing')){
              return fail('outside pointer '+JSON.stringify({expanded:select.getAttribute('aria-expanded'),
                closing:menu.classList.contains('is-closing')}));
            }
            state.phase='closed4';
            return 'waiting for select menu close';
          }
          if(state.phase==='closed4'){
            if(menu.classList.contains('is-closing')||visible()) return 'waiting for select menu close';
            return window.selectMenuTestPassed=true;
          }
          return 'unknown select menu phase';
        })()"#;
        assert_page_ready("settings", &page, ready, (760, 560));
    }

    /// 输入框粘贴：页面发出的 paste-clipboard 请求、回填 Markdown/附件、去重、发送与草稿隔离。
    #[test]
    #[ignore = "需要本机 WebView2 和 Windows 消息循环"]
    fn webview2_composer_paste_accepts_text_and_attachments() {
        let conversation = design::welcome();
        let html = design::chat_page(&design::ChatPage {
            model_state: "{}",
            history: "",
            title: "粘贴测试",
            conversation: &conversation,
            hint: "",
        });
        let ready = r#"(() => {
          const draft=document.getElementById('draft');
          const composer=document.getElementById('composer');
          if(!draft||!composer||typeof window.applyPaste!=='function'||typeof window.addAttachments!=='function') return 'paste bridge missing';
          const sent=[];
          const original=window.post;
          window.post=message=>sent.push(message);
          try{
            const paste=()=>{
              const event=new Event('paste',{bubbles:true,cancelable:true});
              Object.defineProperty(event,'clipboardData',{value:{}});
              draft.dispatchEvent(event);
              return event.defaultPrevented;
            };
            draft.focus();
            const firstPrevented=paste();
            const first=sent.pop();
            if(!firstPrevented||sent.length!==0||first?.kind!=='paste-clipboard'||!(first.token>0)||first.remaining!==4||first.byteBudget!==20971520)
              return JSON.stringify({stage:'request',firstPrevented,pending:sent.length,first});
            window.applyPaste(first.token,null,null,[{name:'粘贴图片.png',size:8,data:'iVBORw0K'}]);
            const chips=document.getElementById('attachment-chips');
            const chip=chips.querySelector('.attachment-chip');
            const attached={hidden:chips.hidden,count:chips.querySelectorAll('.attachment-chip').length,
              name:chip&&chip.querySelector('span')?.textContent,label:chip&&chip.querySelector('button')?.getAttribute('aria-label'),
              sendEnabled:!composer.querySelector('.send').disabled};
            if(attached.hidden||attached.count!==1||attached.name!=='粘贴图片.png'||attached.label!=='移除 粘贴图片.png'||!attached.sendEnabled)
              return JSON.stringify({stage:'attachment',attached});
            if(!paste()) return 'second paste not prevented';
            const textPost=sent.pop();
            if(sent.length!==0) return 'duplicate paste requests: '+sent.length;
            draft.setRangeText('',0,draft.value.length,'end');
            const markdown='**加粗** 与 `代码`\n\n- 一\n- 二';
            draft.setSelectionRange(0,0);
            window.applyPaste(textPost.token,null,markdown,null);
            const afterText={value:draft.value,caret:draft.selectionStart};
            if(afterText.value!==markdown||afterText.caret!==markdown.length)
              return JSON.stringify({stage:'text',afterText});
            window.applyPaste(textPost.token,null,'重复',null);
            if(draft.value!==markdown) return 'paste reply applied twice';
            if(!paste()) return 'third paste not prevented';
            const middlePost=sent.pop();
            draft.setSelectionRange(2,2);
            window.applyPaste(middlePost.token,null,'【插入】',null);
            const inserted='**【插入】加粗** 与 `代码`\n\n- 一\n- 二';
            if(draft.value!==inserted||draft.selectionStart!==6)
              return JSON.stringify({stage:'caret',value:draft.value,caret:draft.selectionStart});
            const submitted=[];
            window.post=message=>submitted.push(message);
            composer.requestSubmit();
            const send=submitted.pop();
            const sendOk=send?.kind==='send'&&send.text===inserted&&send.attachments?.length===1&&
              send.attachments[0].name==='粘贴图片.png'&&send.attachments[0].data==='iVBORw0K';
            if(!sendOk) return JSON.stringify({stage:'send',send});
            finishSend(true,send.text);
            const afterSend={value:draft.value,hidden:chips.hidden};
            if(afterSend.value!==''||!afterSend.hidden) return JSON.stringify({stage:'sent',afterSend});
            window.post=message=>sent.push(message);
            if(!paste()) return 'fourth paste not prevented';
            const oldPost=sent.pop();
            switchDraft('另一个会话');
            window.applyPaste(oldPost.token,null,'迟到',null);
            const otherEmpty=draft.value==='';
            switchDraft('');
            if(draft.value!=='') return JSON.stringify({stage:'drafts',otherEmpty,value:draft.value});
            if(!paste()) return 'fifth paste not prevented';
            const badPost=sent.pop();
            window.applyPaste(badPost.token,'剪贴板里没有可以粘贴的内容。',null,null);
            if(draft.value!==''||!chips.hidden) return 'failed paste changed the composer';
            if(!paste()) return 'sixth paste not prevented';
            const stale=sent.pop();
            forgetDraft('');
            window.applyPaste(stale.token,null,'应该丢弃',[{name:'丢弃.png',size:1,data:'eA=='}]);
            if(draft.value!==''||!chips.hidden) return 'forgotten draft accepted a stale paste';
            return otherEmpty ? true : 'switched draft was not empty';
          }catch(error){ return 'paste error: '+error+' at '+(error&&error.stack); }
          finally{ window.post=original; }
        })()"#;
        assert_page_ready("chat", &html, ready, (760, 560));
    }

    fn assert_page_ready(name: &'static str, html: &str, ready: &str, (width, height): (i32, i32)) {
        let ready = format!(r#"(() => {{
            try {{
            const buttons=[...document.querySelectorAll('button.icon-btn,button.send')];
            const selects=[...document.querySelectorAll('select')];
            const checks=[...document.querySelectorAll('input[type=checkbox]')];
            if(!buttons.every(button=>button.hasAttribute('aria-label') &&
              button.querySelector(':scope > svg[aria-hidden=true]'))) return 'icon button missing SVG';
            const selectIssues=window.__selectMenuCheck ? [] : selects.map(select=>{{
              const menu=document.getElementById(select.getAttribute('aria-controls'));
              const checks={{
                haspopup:select.getAttribute('aria-haspopup')==='listbox',
                expanded:select.getAttribute('aria-expanded')==='false',
                appearance:getComputedStyle(select).appearance==='none',
                chevron:!!select.nextElementSibling?.matches('svg[aria-hidden=true]'),
                menu:!!menu && menu.classList.contains('select-menu'),
                role:!!menu && menu.getAttribute('role')==='listbox',
                hidden:!!menu && menu.getAttribute('aria-hidden')==='true',
              }};
              const missing=Object.keys(checks).filter(key=>!checks[key]);
              return missing.length ? JSON.stringify({{
                field:select.dataset.field || select.id || select.getAttribute('name') || 'select',
                missing, appearance:getComputedStyle(select).appearance,
                haspopup:select.getAttribute('aria-haspopup'), expanded:select.getAttribute('aria-expanded'),
                controls:select.getAttribute('aria-controls'), next:select.nextElementSibling?.outerHTML.slice(0,80),
                menu:menu && menu.outerHTML.slice(0,80)
              }}) : null;
            }}).filter(Boolean);
            if(selectIssues.length) return 'select missing custom menu: '+selectIssues.join(' | ');
            if(!checks.every(check=>check.nextElementSibling?.matches('svg[aria-hidden=true]'))) return 'checkbox missing SVG';
            return ({ready});
            }} catch (error) {{ return 'page error: '+error+' at '+(error && error.stack); }}
        }})()"#);
        unsafe {
            let window = create_window(
                WS_EX_TOOLWINDOW, w!("STATIC"), "AI Tool WebView2 test",
                WS_POPUP, [0, 0, width, height], null_mut(),
            ).expect("创建隐藏测试窗口");
            let view = build_view(window, html, width, height, name).expect("创建 WebView2");
            let deadline = Instant::now() + Duration::from_secs(5);
            let mut result = String::new();
            while Instant::now() < deadline {
                let (send, receive) = mpsc::channel();
                view.evaluate_script_with_callback(
                    &ready,
                    move |value| { let _ = send.send(value); },
                ).expect("读取实际 WebView2 DOM");
                let next_poll = Instant::now() + Duration::from_millis(75);
                while Instant::now() < next_poll {
                    let mut message: MSG = zeroed();
                    while PeekMessageW(&mut message, null_mut(), 0, 0, PM_REMOVE) != 0 {
                        TranslateMessage(&message);
                        DispatchMessageW(&message);
                    }
                    if let Ok(value) = receive.try_recv() {
                        result = value;
                        break;
                    }
                    std::thread::sleep(Duration::from_millis(5));
                }
                if result == "true" { break; }
            }
            drop(view);
            DestroyWindow(window);
            assert_eq!(result, "true", "{name} 的 WebView2 初始页面没有挂载");
        }
    }

    /// WebView2 会在 `<html>` 出现之前执行初始化脚本。ECharts 在顶层读
    /// `document.documentElement.style`，那时为 null 会抛错，只剩空的
    /// `window.echarts`，图表就一直是「渲染失败」。这里在真实 WebView2 里
    /// 确认打包的库都完成初始化，并且一个 chart 围栏块能真的画出来。
    #[test]
    #[ignore = "需要独立 WebView2 缓存和 Windows 消息循环"]
    fn webview2_renders_a_fenced_chart_block() {
        let option = r#"{"xAxis":{"type":"category","data":["A","B"]},"yAxis":{"type":"value"},"series":[{"type":"bar","data":[1,2]}]}"#;
        let styled = r##"{"textStyle":{"fontSize":12,"color":"#112233"},"color":["#ff0000"],"title":{"text":"T"},"tooltip":{"trigger":"axis"},"legend":{"data":["x"]},"xAxis":{"type":"category","data":["A","B"]},"yAxis":{"type":"value"},"series":[{"type":"bar","data":[1,2]}]}"##;
        let md = render::cited_markdown(
            &format!("```chart\n{option}\n```\n\n```chart\n{styled}\n```"),
            &[],
        );
        let conversation = full::reply(&md, &[], "chart-run", None, None);
        let html = design::chat_page(&design::ChatPage {
            model_state: "{}",
            history: "",
            title: "图表测试",
            conversation: &conversation,
            hint: "",
        });
        unsafe {
            let window = create_window(
                WS_EX_TOOLWINDOW, w!("STATIC"), "AI Tool chart test", WS_POPUP,
                [0, 0, 760, 560], null_mut(),
            ).expect("创建隐藏测试窗口");
            let view = build_view(window, &html, 760, 560, "full").expect("创建 WebView2");
            let probe = r#"(() => {
              const blocks=Array.from(document.querySelectorAll('figure.rich-block'));
              const ok=typeof (window.echarts && window.echarts.init)==='function' &&
                typeof (window.hljs && window.hljs.highlightElement)==='function' &&
                typeof (window.mermaid && window.mermaid.render)==='function' &&
                typeof window.enhanceRich==='function';
              if(ok && !window.__chartTestStarted){
                window.__chartTestStarted=true;
                const init=window.echarts.init;
                window.echarts.init=function(){
                  const chart=init.apply(this,arguments);
                  const setOption=chart.setOption;
                  chart.setOption=function(option){
                    window.__chartOptions=(window.__chartOptions||[]).concat([JSON.parse(JSON.stringify(option))]);
                    return setOption.apply(this,arguments);
                  };
                  return chart;
                };
                window.enhanceRich(document.getElementById('content'));
              }
              return JSON.stringify({
                echarts: typeof (window.echarts && window.echarts.init),
                hljs: typeof (window.hljs && window.hljs.highlightElement),
                mermaid: typeof (window.mermaid && window.mermaid.render),
                rich: typeof window.enhanceRich,
                states: blocks.map(block => block.getAttribute('data-rich-state')),
                options: window.__chartOptions || []
              });
            })()"#;
            let deadline = Instant::now() + Duration::from_secs(10);
            let mut result = String::new();
            while Instant::now() < deadline {
                let (send, receive) = mpsc::channel();
                view.evaluate_script_with_callback(probe, move |value| {
                    let _ = send.send(value);
                }).expect("读取实际 WebView2 DOM");
                let next_poll = Instant::now() + Duration::from_millis(100);
                while Instant::now() < next_poll {
                    let mut message: MSG = zeroed();
                    while PeekMessageW(&mut message, null_mut(), 0, 0, PM_REMOVE) != 0 {
                        TranslateMessage(&message);
                        DispatchMessageW(&message);
                    }
                    if let Ok(value) = receive.try_recv() {
                        result = value;
                        break;
                    }
                    std::thread::sleep(Duration::from_millis(5));
                }
                if result.contains("ready") {
                    let inner = serde_json::from_str::<String>(&result).unwrap_or_default();
                    if serde_json::from_str::<serde_json::Value>(&inner).is_ok_and(|value| {
                        value["states"].as_array().is_some_and(|states| {
                            states.len() == 2 && states.iter().all(|state| state == "ready")
                        })
                    }) {
                        break;
                    }
                }
            }
            drop(view);
            DestroyWindow(window);
            let inner = serde_json::from_str::<String>(&result).unwrap_or_default();
            let value: serde_json::Value =
                serde_json::from_str(&inner).unwrap_or(serde_json::Value::Null);
            assert_eq!(value["echarts"], "function", "ECharts 没有完成初始化：{inner}");
            assert_eq!(value["hljs"], "function", "highlight.js 没有初始化：{inner}");
            assert_eq!(value["mermaid"], "function", "Mermaid 没有初始化：{inner}");
            assert_eq!(value["rich"], "function", "rich.js 没有初始化：{inner}");
            assert_eq!(value["states"], serde_json::json!(["ready", "ready"]), "chart 围栏块没有渲染成功：{inner}");
            let options = value["options"].as_array().expect("没有捕获到传给 ECharts 的 option");
            assert_eq!(options.len(), 2, "应当只给两个 chart 各传一次 option：{inner}");

            // 模型没写的节/字段不能被凭空造出来；写了的值要保留。
            let minimal = &options[0];
            assert!(minimal.get("textStyle").is_none(), "缺省时不应创建顶层 textStyle：{inner}");
            assert!(minimal.get("title").is_none(), "缺省时不应创建 title：{inner}");
            assert!(minimal.get("tooltip").is_none(), "缺省时不应创建 tooltip：{inner}");
            assert!(minimal.get("legend").is_none(), "缺省时不应创建 legend：{inner}");
            assert_eq!(minimal["color"].as_array().map(|colors| colors.len()), Some(6), "缺省 color 应得到六令牌色板：{inner}");
            assert!(minimal["color"].as_array().is_some_and(|colors| colors.iter().all(|color| color.as_str().is_some_and(|color| !color.is_empty()))), "色板应解析成具体色值：{inner}");
            assert!(minimal["xAxis"]["axisLabel"]["color"].as_str().is_some_and(|color| !color.is_empty()), "已存在的轴要补 axisLabel 颜色：{inner}");
            assert!(minimal["xAxis"]["axisLine"]["lineStyle"]["color"].as_str().is_some(), "已存在的轴要补轴线颜色：{inner}");
            assert!(minimal["yAxis"]["splitLine"]["lineStyle"]["color"].as_str().is_some(), "已存在的轴要补分隔线颜色：{inner}");

            let given = &options[1];
            assert_eq!(given["color"], serde_json::json!(["#ff0000"]), "模型显式给的 color 不应被覆盖：{inner}");
            assert_eq!(given["textStyle"]["color"], "#112233", "模型显式给的 textStyle.color 不应被覆盖：{inner}");
            assert_eq!(given["textStyle"]["fontSize"], 12, "已存在 textStyle 的其它字段要保留：{inner}");
            assert!(given["title"]["textStyle"]["color"].as_str().is_some(), "title 要补 textStyle 颜色：{inner}");
            assert!(given["title"]["subtextStyle"]["color"].as_str().is_some(), "title 要补 subtextStyle 颜色：{inner}");
            assert_eq!(given["tooltip"]["trigger"], "axis", "tooltip 已有字段要保留：{inner}");
            assert!(given["tooltip"]["backgroundColor"].as_str().is_some(), "tooltip 要补背景色：{inner}");
            assert!(given["tooltip"]["textStyle"]["color"].as_str().is_some(), "tooltip 要补文字色：{inner}");
            assert!(given["legend"]["textStyle"]["color"].as_str().is_some(), "legend 要补文字色：{inner}");
        }
    }

    /// 流式输出期间不应等整轮结束才画富内容：已完整的 JSON 块在新增量到达时立刻
    /// 渲染；之后每批增量用节点复用保住已渲染的图表，ECharts 实例不能被重建。
    #[test]
    #[ignore = "需要独立 WebView2 缓存和 Windows 消息循环"]
    fn webview2_renders_rich_blocks_while_a_response_is_still_streaming() {
        let chart = r#"{"xAxis":{"type":"category","data":["A","B"]},"yAxis":{"type":"value"},"series":[{"type":"bar","data":[1,2]}]}"#;
        let stats = r#"{"items":[{"label":"延迟","value":"42 ms","tone":"positive"}]}"#;
        let head = format!("```chart\n{chart}\n```\n\n第一段后续文字。");
        let with_stats = format!("{head}\n\n```stats\n{stats}\n```\n\n第二段后续文字。");
        let tail = format!("{head}\n\n```stats\n{stats}\n```\n\n第二段后续文字，还在继续输出……");
        let reply = |markdown: &str| {
            full::reply(&render::cited_markdown(markdown, &[]), &[], "stream-run", None, None)
        };
        let html = design::chat_page(&design::ChatPage {
            model_state: "{}",
            history: "",
            title: "流式富内容测试",
            conversation: &reply(&format!("```chart\n{chart}\n```")),
            hint: "",
        });
        let second = serde_json::json!(reply(&head));
        let third = serde_json::json!(reply(&with_stats));
        let fourth = serde_json::json!(reply(&tail));
        let probe = r#"(() => {
  const content=document.getElementById('content');
  const libs=typeof (window.echarts && window.echarts.init)==='function' &&
    typeof window.enhanceRich==='function' && typeof window.setTranscript==='function';
  if(!libs) return JSON.stringify({ready:false});
  if(window.__streamTestResult) return JSON.stringify(window.__streamTestResult);
  window.enhanceRich(content);
  const figure=() => content.querySelector('figure.rich-block[data-rich="chart"]');
  const body=() => { const node=figure(); return node?node.querySelector('.rich-body'):null; };
  const state=() => { const node=figure(); return node?node.getAttribute('data-rich-state'):''; };
  const stats=() => content.querySelector('figure.rich-block[data-rich="stats"]');
  const instance=window.echarts.getInstanceByDom(body());
  const initial={state:state(),instance:!!instance};
  const same=() => !!instance && window.echarts.getInstanceByDom(body())===instance;
  window.setTranscript(__SECOND__);
  const afterText={state:state(),same:same()};
  window.setTranscript(__THIRD__);
  const afterStats={
    stats:stats()?stats().getAttribute('data-rich-state'):'',
    value:stats()&&stats().querySelector('.stat-value')?stats().querySelector('.stat-value').textContent:'',
    chart:state(),
    same:same()
  };
  window.setTranscript(__FOURTH__);
  const last={
    stats:stats()?stats().getAttribute('data-rich-state'):'',
    chart:state(),
    same:same()
  };
  window.__streamTestResult={initial:initial,afterText:afterText,afterStats:afterStats,last:last};
  return JSON.stringify(window.__streamTestResult);
})()"#
            .replace("__SECOND__", &second.to_string())
            .replace("__THIRD__", &third.to_string())
            .replace("__FOURTH__", &fourth.to_string());
        unsafe {
            let window = create_window(
                WS_EX_TOOLWINDOW, w!("STATIC"), "AI Tool streaming rich test", WS_POPUP,
                [0, 0, 760, 760], null_mut(),
            ).expect("创建隐藏测试窗口");
            let view = build_view(window, &html, 760, 760, "full").expect("创建 WebView2");
            let deadline = Instant::now() + Duration::from_secs(15);
            let mut result = String::new();
            while Instant::now() < deadline {
                let (send, receive) = mpsc::channel();
                view.evaluate_script_with_callback(&probe, move |value| {
                    let _ = send.send(value);
                }).expect("读取实际 WebView2 DOM");
                let next_poll = Instant::now() + Duration::from_millis(100);
                while Instant::now() < next_poll {
                    let mut message: MSG = zeroed();
                    while PeekMessageW(&mut message, null_mut(), 0, 0, PM_REMOVE) != 0 {
                        TranslateMessage(&message);
                        DispatchMessageW(&message);
                    }
                    if let Ok(value) = receive.try_recv() {
                        result = value;
                        break;
                    }
                    std::thread::sleep(Duration::from_millis(5));
                }
                if result.contains("afterStats") {
                    let inner = serde_json::from_str::<String>(&result).unwrap_or_default();
                    if serde_json::from_str::<serde_json::Value>(&inner)
                        .is_ok_and(|value| value["last"].is_object())
                    {
                        break;
                    }
                }
            }
            drop(view);
            DestroyWindow(window);
            let inner = serde_json::from_str::<String>(&result).unwrap_or_default();
            let value: serde_json::Value =
                serde_json::from_str(&inner).unwrap_or(serde_json::Value::Null);
            assert_eq!(value["initial"]["state"], "ready", "初始图表没有就绪：{inner}");
            assert_eq!(value["initial"]["instance"], true, "图表没有 ECharts 实例：{inner}");
            assert_eq!(value["afterText"]["state"], "ready", "后续增量到达后已渲染的图表不能被换回 pending：{inner}");
            assert_eq!(value["afterText"]["same"], true, "后续增量不应销毁并重建已经画好的 ECharts 实例：{inner}");
            assert_eq!(value["afterStats"]["stats"], "ready", "流式期间新完成的 stats 块应立即渲染，而不是等整轮结束：{inner}");
            assert_eq!(value["afterStats"]["value"], "42 ms", "stats 卡片应已产生实际 DOM：{inner}");
            assert_eq!(value["afterStats"]["chart"], "ready", "已有图表在新增块到达后仍应保持已渲染：{inner}");
            assert_eq!(value["afterStats"]["same"], true, "复用节点后图表实例应保持不变：{inner}");
            assert_eq!(value["last"]["stats"], "ready", "继续流式输出时 stats 卡片不应闪回 pending：{inner}");
            assert_eq!(value["last"]["chart"], "ready", "{inner}");
            assert_eq!(value["last"]["same"], true, "继续流式输出不应重建图表：{inner}");
        }
    }

    /// 数学公式：服务端 span 由 MathJax 画成 SVG；流式增量到达时已画好的节点原地复用，
    /// 文字渐入动画不碰公式内部；复制文本还原为 LaTeX 源码。
    #[test]
    #[ignore = "需要独立 WebView2 缓存和 Windows 消息循环"]
    fn webview2_renders_math_and_reuses_it_while_streaming() {
        let reply = |markdown: &str| full::reply(markdown, &[], "math-run", None, None);
        let initial_md = r#"质能方程 $E = mc^2$，根式 $\sqrt{a^2+b^2}$。

$$\sum_{i=1}^{n} \frac{1}{i^2} = \frac{\pi^2}{6}$$

$$\begin{align} a &= b+c \\ d &= e-f \end{align}$$"#;
        let next_md = format!("{initial_md}\n\n下一段 $\\int_0^1 x^2\\,dx = \\frac{{1}}{{3}}$，还在继续输出……");
        let html = design::chat_page(&design::ChatPage {
            model_state: "{}",
            history: "",
            title: "公式测试",
            conversation: &reply(initial_md),
            hint: "",
        });
        let next = serde_json::json!(reply(&next_md));
        let probe = r#"(() => {
  const content=document.getElementById('content');
  const libs=typeof (window.MathJax && window.MathJax.typeset)==='function' &&
    typeof window.enhanceMath==='function' && typeof window.setTranscript==='function' &&
    typeof window.mathCopyText==='function';
  if(!libs) return JSON.stringify({ready:false});
  if(window.__mathTestResult) return JSON.stringify(window.__mathTestResult);
  const math=()=>Array.from(content.querySelectorAll('.math'));
  const states=()=>math().map(m=>m.getAttribute('data-math-state'));
  if(!math().length || states().some(s=>s==='pending')){
    window.enhanceMath(content);
    return JSON.stringify({ready:false,states:states()});
  }
  const initial=states();
  const firstInline=math()[0];
  const firstSvg=firstInline?firstInline.querySelectorAll('svg').length:0;
  const copy=window.mathCopyText(content.querySelector('.answer-text'));
  window.setTranscript(__NEXT__);
  const after=states();
  const result={
    ready:true,
    initial:initial,
    firstSvg:firstSvg,
    copy:copy,
    after:after,
    count:math().length,
    same:math()[0]===firstInline,
    afterTok:firstInline?firstInline.querySelectorAll('.tok-in').length:0
  };
  window.__mathTestResult=result;
  return JSON.stringify(result);
})()"#
            .replace("__NEXT__", &next.to_string());
        unsafe {
            let window = create_window(
                WS_EX_TOOLWINDOW, w!("STATIC"), "AI Tool math test", WS_POPUP,
                [0, 0, 760, 760], null_mut(),
            ).expect("创建隐藏测试窗口");
            let view = build_view(window, &html, 760, 760, "full").expect("创建 WebView2");
            let deadline = Instant::now() + Duration::from_secs(15);
            let mut result = String::new();
            while Instant::now() < deadline {
                let (send, receive) = mpsc::channel();
                view.evaluate_script_with_callback(&probe, move |value| {
                    let _ = send.send(value);
                }).expect("读取实际 WebView2 DOM");
                let next_poll = Instant::now() + Duration::from_millis(100);
                while Instant::now() < next_poll {
                    let mut message: MSG = zeroed();
                    while PeekMessageW(&mut message, null_mut(), 0, 0, PM_REMOVE) != 0 {
                        TranslateMessage(&message);
                        DispatchMessageW(&message);
                    }
                    if let Ok(value) = receive.try_recv() {
                        result = value;
                        break;
                    }
                    std::thread::sleep(Duration::from_millis(5));
                }
                if result.contains("__mathTestResult") || result.contains("\"ready\":true") {
                    break;
                }
            }
            drop(view);
            DestroyWindow(window);
            let inner = serde_json::from_str::<String>(&result).unwrap_or_default();
            let value: serde_json::Value =
                serde_json::from_str(&inner).unwrap_or(serde_json::Value::Null);
            assert_eq!(
                value["initial"],
                serde_json::json!(["ready", "ready", "ready", "ready"]),
                "四条公式没有全部渲染成功：{inner}"
            );
            assert!(
                value["firstSvg"].as_u64().is_some_and(|count| count >= 1),
                "行内公式没有生成 SVG：{inner}"
            );
            let copy = value["copy"].as_str().unwrap_or_default();
            assert!(copy.contains("$E = mc^2$"), "复制文本缺少行内公式源码：{copy}");
            assert!(copy.contains(r"$\sqrt{a^2+b^2}$"), "复制文本缺少根式源码：{copy}");
            assert!(
                copy.contains(r"$$\sum_{i=1}^{n} \frac{1}{i^2} = \frac{\pi^2}{6}$$"),
                "复制文本缺少独立公式源码：{copy}"
            );
            assert!(
                copy.contains(r"$$\begin{align} a &= b+c \\ d &= e-f \end{align}$$"),
                "复制文本缺少多行环境源码：{copy}"
            );
            assert_eq!(
                value["after"],
                serde_json::json!(["ready", "ready", "ready", "ready", "ready"]),
                "流式增量到达后公式应全部就绪：{inner}"
            );
            assert_eq!(value["count"], 5, "流式增量里的新公式没有渲染：{inner}");
            assert_eq!(value["same"], true, "已画好的公式节点应原地复用，不能重建：{inner}");
            assert_eq!(value["afterTok"], 0, "文字渐入动画不应包裹公式内部节点：{inner}");
        }
    }

    /// 流式 token 的渐强：新到的文字要带着「仍在渐强窗口里」的到达时间跨过整段重画，
    /// 重画后从同一进度继续（负延迟越来越接近 0 而不是从 0 重新开始）；工具框/思考框
    /// 入场动画在状态变化换 class 时不能被掐断；过完窗口后再来同样的补丁，临时包裹的
    /// span 应全部还原成纯文本。
    #[test]
    #[ignore = "需要独立 WebView2 缓存和 Windows 消息循环"]
    fn webview2_streaming_tokens_climb_and_work_rows_keep_entering() {
        use vault::{WorkItem, WorkState};
        let thinking = |text: &str| WorkItem::Thinking { text: text.to_owned() };
        let text = |value: &str| WorkItem::Text { text: value.to_owned() };
        let search = |state| WorkItem::Tool { name: "tavily_search".to_owned(), state };
        let read = |state| WorkItem::Tool { name: "read".to_owned(), state };
        let stream = |work: &[WorkItem], answer: &str, status: Option<&str>| {
            full::reply_with_work(answer, work, &[], "rise-run", status, None, true)
        };
        let older = full::reply_with_work(
            "旧回答", &[thinking("旧思考")], &[], "older-run", None, None, true,
        );
        let initial = format!("{older}{}", stream(&[thinking("先想")], "第一段", Some("")));
        let second = stream(
            &[thinking("先想第一步"), search(WorkState::Running)],
            "第一段，接着写",
            Some(""),
        );
        let third = stream(
            &[thinking("先想第一步，再查证"), search(WorkState::Done)],
            "第一段，接着写完这段话",
            Some("回答中…"),
        );
        let fourth = stream(
            &[
                thinking("先想第一步，再查证"),
                search(WorkState::Done),
                text("正在整理资料"),
                read(WorkState::Running),
            ],
            "第一段，接着写完这段话。",
            Some("回答中…"),
        );
        let fifth = stream(
            &[
                thinking("先想第一步，再查证"),
                search(WorkState::Done),
                text("正在整理资料，再加一句"),
                read(WorkState::Done),
            ],
            "第一段，接着写完这段话。",
            Some("回答中…"),
        );
        let html = design::chat_page(&design::ChatPage {
            model_state: "{}",
            history: "",
            title: "流式 token 渐强测试",
            conversation: &older,
            hint: "",
        });
        let literal = |value: &str| serde_json::json!(value);
        let probe = r#"(() => {
  try {
    if(window.__riseFailed) return window.__riseFailed;
    if(window.__riseDone) return true;
    if(window.__riseRunning) return 'waiting for token rise';
    const content=document.getElementById('content');
    if(!content||typeof window.setTranscript!=='function'||typeof window.setConversation!=='function'||typeof window.motionOK!=='function') return 'not ready';
    if(!window.motionOK()) return 'reduced motion active';
    window.__riseRunning=true;
    const failures=[];
    const expect=(ok,label,detail)=>{ if(!ok) failures.push(label+' '+JSON.stringify(detail)); };
    const wait=ms=>{ const end=performance.now()+ms; while(performance.now()<end){} };
    const row=()=>content.querySelector('.assistant-row[data-run="rise-run"]');
    const part=selector=>row()?row().querySelector(selector):null;
    const answer=()=>part(':scope > .response > .answer-text');
    const reasoning=()=>part('.work-thinking .reasoning-text');
    const tools=()=>Array.from(row()?row().querySelectorAll('.work-tool'):[]);
    const workText=()=>part('.work-text');
    const tokensOf=node=>node?Array.from(node.querySelectorAll('.tok-in')):[];
    const joined=node=>tokensOf(node).map(span=>span.textContent).join('');
    const labelOf=tool=>tool?tool.querySelector('.work-label'):null;

    window.setConversation('token',__INITIAL__,'rise-conversation');
    const answerNode=answer(), reasoningNode=reasoning(), rowNode=row();
    expect(!!answerNode&&!!reasoningNode&&!!rowNode,'initial streaming row missing',null);
    if(!answerNode||!reasoningNode||!rowNode){ window.__riseRunning=false; window.__riseFailed=JSON.stringify(failures); return window.__riseFailed; }
    expect(tokensOf(answerNode).length===0&&tokensOf(reasoningNode).length===0,'initial render must settle without token spans',tokensOf(answerNode).length);

    window.setTranscript(__SECOND__);
    const tool=tools()[0], firstSpan=tokensOf(answerNode)[0];
    expect(answer()===answerNode&&reasoning()===reasoningNode&&row()===rowNode,'second patch kept live nodes',null);
    expect(answerNode.textContent.trim()==='第一段，接着写','second answer text',answerNode.textContent);
    expect(joined(answerNode).trim()==='，接着写','second answer tokens',joined(answerNode));
    expect(joined(reasoningNode)==='第一步','second reasoning tokens',joined(reasoningNode));
    expect(!!firstSpan&&getComputedStyle(firstSpan).animationName==='token-rise','token animation',firstSpan?getComputedStyle(firstSpan).animationName:'none');
    expect(!!firstSpan&&parseFloat(firstSpan.style.animationDelay)<=0&&parseFloat(firstSpan.style.animationDelay)>-100,'fresh token starts at zero',firstSpan?firstSpan.style.animationDelay:'none');
    expect(!!tool&&tool.classList.contains('is-arriving')&&getComputedStyle(tool).animationName==='work-row-arrive','new tool row enters',tool?{className:tool.className,animation:getComputedStyle(tool).animationName}:null);
    expect(joined(labelOf(tool))==='搜索中…','new tool label tokens',labelOf(tool)?joined(labelOf(tool)):'');

    wait(170);
    window.setTranscript(__THIRD__);
    const thirdTool=tools()[0];
    expect(answer()===answerNode&&reasoning()===reasoningNode&&row()===rowNode,'third patch kept live nodes',null);
    expect(thirdTool===tool,'tool row kept',null);
    expect(answerNode.textContent.trim()==='第一段，接着写完这段话','third answer text',answerNode.textContent);
    expect(joined(answerNode).trim()==='，接着写完这段话','third answer tokens',joined(answerNode));
    expect(joined(reasoningNode)==='第一步，再查证','third reasoning tokens',joined(reasoningNode));
    const thirdDelay=parseFloat(tokensOf(answerNode)[0]?tokensOf(answerNode)[0].style.animationDelay:'NaN');
    // 入场延迟在生成 span 时固定为 0；170ms 后重画时旧 token 的延迟应变成约 -170ms，
    // 而不是又从 0 重新渐强一遍。
    expect(thirdDelay<-100&&thirdDelay>-560,'old token resumes mid progress',thirdDelay);
    expect(!!thirdTool&&thirdTool.classList.contains('tool-done'),'tool done',thirdTool?thirdTool.className:'none');
    expect(!!thirdTool&&thirdTool.classList.contains('is-arriving')&&getComputedStyle(thirdTool).animationName==='work-row-arrive','tool entrance survives class change',thirdTool?{className:thirdTool.className,animation:getComputedStyle(thirdTool).animationName}:null);
    expect(joined(labelOf(thirdTool))==='搜索完成','tool label tokens',thirdTool?joined(labelOf(thirdTool)):'');

    wait(620);
    window.setTranscript(__THIRD__);
    expect(content.querySelectorAll('span.tok-in').length===0,'settled tokens flatten back to text',content.querySelectorAll('span.tok-in').length);
    expect(answerNode.textContent.trim()==='第一段，接着写完这段话','answer text after settle',answerNode.textContent);

    window.setTranscript(__FOURTH__);
    const block=workText(), readTool=tools()[1];
    expect(!!block&&block.textContent.trim()==='正在整理资料','work text appears',block?block.textContent:'none');
    expect(!!block&&joined(block).trim()==='正在整理资料','new work text tokens',block?joined(block):'');
    expect(!!block&&block.classList.contains('is-arriving')&&getComputedStyle(block).animationName==='work-row-arrive','work text enters',block?{className:block.className,animation:getComputedStyle(block).animationName}:null);
    expect(!!readTool&&readTool!==tool&&readTool.classList.contains('is-arriving')&&readTool.querySelector('.work-label')&&readTool.querySelector('.work-label').textContent==='读取文件中…','read tool enters',readTool?readTool.className:'none');

    wait(140);
    window.setTranscript(__FIFTH__);
    const blockAfter=workText(), readAfter=tools()[1];
    expect(blockAfter===block,'work text node kept',null);
    expect(joined(blockAfter).trim().endsWith('，再加一句'),'grown work text tokens',joined(blockAfter).trim());
    expect(!!readAfter&&readAfter.classList.contains('tool-done')&&readAfter.classList.contains('is-arriving'),'read entrance survives class change',readAfter?readAfter.className:'none');

    wait(620);
    window.setTranscript(__FIFTH__);
    expect(content.querySelectorAll('span.tok-in').length===0,'settled tokens flatten after work text',content.querySelectorAll('span.tok-in').length);
    expect((workText()?workText().textContent:'').trim()==='正在整理资料，再加一句','work text after settle',workText()?workText().textContent:'none');
    expect((reasoning()?reasoning().textContent:'').trim()==='先想第一步，再查证','reasoning after settle',reasoning()?reasoning().textContent:'none');
    window.__riseRunning=false;
    if(failures.length){ window.__riseFailed=JSON.stringify(failures); return window.__riseFailed; }
    window.__riseDone=true;
    return true;
  } catch (error) {
    window.__riseRunning=false;
    window.__riseFailed='probe error: '+error+' at '+(error && error.stack);
    return window.__riseFailed;
  }
})()"#
            .replace("__INITIAL__", &literal(&initial).to_string())
            .replace("__SECOND__", &literal(&second).to_string())
            .replace("__THIRD__", &literal(&third).to_string())
            .replace("__FOURTH__", &literal(&fourth).to_string())
            .replace("__FIFTH__", &literal(&fifth).to_string());
        assert_page_ready("full", &html, &probe, (760, 760));
    }

    /// 流式输出不能每来一批增量就把正在看的工作链整段拆掉重画：不然思考文字
    /// 会反复播 fade-in，旋转指示器也会从头转。节点身份、工具状态、工作说明、
    /// 回答文字都要原地更新，展开状态继续保留；这里直接验证同一个 DOM 节点没有被换掉。
    #[test]
    #[ignore = "需要独立 WebView2 缓存和 Windows 消息循环"]
    fn webview2_work_chain_keeps_live_nodes_while_streaming() {
        use vault::{WorkItem, WorkState};
        let thinking = |text: &str| WorkItem::Thinking { text: text.to_owned() };
        let text = |value: &str| WorkItem::Text { text: value.to_owned() };
        let tool = |name: &str, state| WorkItem::Tool { name: name.to_owned(), state };
        let first = vec![thinking("先想第一步")];
        let second = vec![
            thinking("先想第一步，再查证"),
            tool("tavily_search", WorkState::Running),
            text("正在整理资料"),
            tool("read", WorkState::Running),
        ];
        let third = vec![
            thinking("先想第一步，再查证"),
            tool("tavily_search", WorkState::Done),
            text("资料已整理"),
            tool("read", WorkState::Done),
        ];
        let stream = |work: &[WorkItem], answer: &str, status: Option<&str>| {
            full::reply_with_work(answer, work, &[], "stream-chain", status, None, true)
        };
        let older = full::reply_with_work(
            "旧回答", &[thinking("旧回答的思考")], &[], "older-run", None, None, true,
        );
        let html = design::chat_page(&design::ChatPage {
            model_state: "{}",
            history: "",
            title: "工作链流式更新测试",
            conversation: &format!("{older}{}", stream(&first, "", Some(""))),
            hint: "",
        });
        let mut fourth_work = third.clone();
        fourth_work.push(text("最终回答"));
        let second_json = serde_json::json!(stream(&second, "", Some("")));
        let third_json = serde_json::json!(stream(&third, "", Some("回答中…")));
        let fourth_json = serde_json::json!(stream(&fourth_work, "", Some("回答中…")));
        let probe = r#"(() => {
  const content=document.getElementById('content');
  const row=()=>content.querySelector('.assistant-row[data-run="stream-chain"]');
  const chain=()=>row()?.querySelector(':scope > .response > .work-chain');
  const thinking=()=>chain()?.querySelector('.work-thinking');
  const reasoning=()=>thinking()?.querySelector('.reasoning-text');
  const summary=()=>thinking()?.querySelector('summary');
  const tools=()=>[...(chain()?.querySelectorAll('.work-tool')||[])];
  const workText=()=>chain()?.querySelector('.work-text');
  const answer=()=>row()?.querySelector(':scope > .response > .answer-text');
  const progress=()=>row()?.querySelector(':scope > .response > .reply-progress');
  const stream=()=>progress()?.querySelector(':scope > .stream');
  if(typeof window.setTranscript!=='function'||!row()||!chain()||!thinking()||!reasoning()) return '工作链初始 DOM 没有挂载';
  const state=window.__workChainCheck||(window.__workChainCheck={phase:'initial',starts:0});
  if(state.phase==='initial'){
    state.row=row(); state.chain=chain(); state.thinking=thinking(); state.reasoning=reasoning();
    state.summary=summary(); state.answer=answer();
    content.addEventListener('animationstart',event=>{
      if(state.counting && event.animationName==='fade-in' && event.target!==state.reasoning &&
         event.target.classList.contains('reasoning-text')) state.starts++;
    });
    state.counting=true;
    state.phase='second';
    const chainStyle=getComputedStyle(chain()), headStyle=getComputedStyle(chain().querySelector('.work-chain-head'));
    if(!chain().open||!chain().querySelector('.work-chain-head')?.textContent.startsWith('工作流')||
       chainStyle.paddingLeft!=='0px'||chainStyle.borderTopWidth!=='0px'||
       headStyle.listStyleType!=='none'||headStyle.cursor!=='pointer') return JSON.stringify({open:chain().open,title:chain().querySelector('.work-chain-head')?.textContent,padding:chainStyle.paddingLeft,border:chainStyle.borderTopWidth,list:headStyle.listStyleType,cursor:headStyle.cursor});
    window.setTranscript(__SECOND__);
    return 'waiting for second';
  }
  const identities={
    row:row()===state.row, chain:chain()===state.chain, thinking:thinking()===state.thinking,
    reasoning:reasoning()===state.reasoning, summary:summary()===state.summary, answer:answer()===state.answer
  };
  const sameTools=()=>tools().length===state.tools.length && tools().every((node,index)=>node===state.tools[index]);
  if(state.phase==='second'){
    const nodes=tools(), textNode=workText();
    if(nodes.length!==2||!textNode) return JSON.stringify({phase:'second',identities,tools:nodes.length,workText:!!textNode});
    state.tools=nodes; state.workText=textNode;
    const result={
      phase:'second', identities, reasoningText:reasoning().textContent,
      label:summary().querySelectorAll('span')[2]?.textContent,
      running:nodes.every(node=>node.classList.contains('tool-running')),
      workText:textNode.textContent.trim(),
      count:chain().querySelector('.work-chain-count')?.textContent,
      starts:state.starts
    };
    if(!Object.values(identities).every(Boolean)||result.reasoningText!=='先想第一步，再查证'||
       result.label!=='思考过程'||!result.running||result.workText!=='正在整理资料'||
       result.count!=='3 项') return JSON.stringify(result);
    state.phase='third';
    chain().open=false;
    window.setTranscript(__THIRD__);
    return 'waiting for third';
  }
  const laterIdentities={...identities,tool:sameTools(),workText:workText()===state.workText};
  if(state.phase==='third'){
    const progressNode=progress(), streamNode=stream();
    const result={
      phase:'third', identities:laterIdentities, reasoningText:reasoning().textContent,
      done:tools().every(node=>node.classList.contains('tool-done')),
      workText:workText()?.textContent.trim(),
      progressText:progressNode?.textContent,
      hasProgress:!!progressNode&&!!streamNode,
      count:chain().querySelector('.work-chain-count')?.textContent,
      chainOpen:chain()?.open,
      starts:state.starts
    };
    if(!Object.values(laterIdentities).every(Boolean)||result.reasoningText!=='先想第一步，再查证'||
      !result.done||result.workText!=='资料已整理'||!result.hasProgress||
       result.progressText!=='回答中…'||result.count!=='3 项'||result.chainOpen!==false) return JSON.stringify(result);
    state.progress=progressNode; state.stream=streamNode;
    state.phase='fourth';
    chain().open=true;
    window.setTranscript(__FOURTH__);
    return 'waiting for fourth';
  }
  if(state.phase==='fourth'){
    const finalIdentities={
      ...laterIdentities,tool:sameTools(),workText:workText()===state.workText,
      progress:progress()===state.progress,stream:stream()===state.stream
    };
    const result={
      phase:'fourth', identities:finalIdentities, answer:answer()?.textContent.trim(),
      reasoningText:reasoning()?.textContent, label:summary().querySelectorAll('span')[2]?.textContent,
      done:tools().every(node=>node.classList.contains('tool-done')),
      workText:workText()?.textContent.trim(), progressText:progress()?.textContent,
      count:chain().querySelector('.work-chain-count')?.textContent,
      chainOpen:chain()?.open,
      starts:state.starts, detailsOpen:thinking()?.open
    };
    if(!Object.values(finalIdentities).every(Boolean)||result.answer!=='最终回答'||
       result.reasoningText!=='先想第一步，再查证'||result.label!=='思考过程'||!result.done||
       result.workText!=='资料已整理'||result.progressText!=='回答中…'||
       result.count!=='3 项'||!result.detailsOpen||result.chainOpen!==true||
       result.starts!==0) return JSON.stringify(result);
    return window.__workChainResult=true;
  }
  return 'unknown work chain phase';
})()"#
            .replace("__SECOND__", &second_json.to_string())
            .replace("__THIRD__", &third_json.to_string())
            .replace("__FOURTH__", &fourth_json.to_string());
        assert_page_ready("full", &html, &probe, (760, 760));
    }

    /// 搜索/解释/翻译回合在外层还套了卡片容器，小窗正文还包着 #current-answer。
    /// 流式补丁必须能找到容器里的工作链：否则每批增量都会退化成整段 innerHTML，
    /// 思考文字重新淡入、旋转指示器从头转、回答区重建，画面就一直闪。
    #[test]
    #[ignore = "需要独立 WebView2 缓存和 Windows 消息循环"]
    fn webview2_wrapped_work_chain_keeps_live_nodes_while_streaming() {
        use vault::{TurnMode, WorkItem, WorkState};
        let thinking = |text: &str| WorkItem::Thinking { text: text.to_owned() };
        let tool = |name: &str, state| WorkItem::Tool { name: name.to_owned(), state };
        let first = vec![thinking("先想第一步")];
        let second = vec![thinking("先想第一步，再查证"), tool("tavily_search", WorkState::Running)];
        let third = vec![thinking("先想第一步，再查证"), tool("tavily_search", WorkState::Done)];
        let turn = |work: &[WorkItem], answer: &str, status: Option<&str>| {
            full::turn_card(
                TurnMode::Search,
                "选区原文",
                None,
                &full::reply_with_work(answer, work, &[], "stream-chain", status, None, true),
                "stream-chain",
            )
        };
        let older = full::reply("旧回答", &[], "older-run", None, None);
        let html = design::chat_page(&design::ChatPage {
            model_state: "{}",
            history: "",
            title: "卡片内工作链流式更新测试",
            conversation: &format!("{older}{}", turn(&first, "", Some(""))),
            hint: "",
        });
        let second_json = serde_json::json!(turn(&second, "", Some("")));
        let third_json = serde_json::json!(turn(&third, "已经写出一段回答", Some("回答中…")));
        let probe = r#"(() => {
  const content=document.getElementById('content');
  const card=()=>content.querySelector('.search-turn[data-run="stream-chain"]');
  const row=()=>card()?.querySelector('.assistant-row[data-run="stream-chain"]');
  const chain=()=>row()?.querySelector(':scope > .response > .work-chain');
  const thinking=()=>chain()?.querySelector('.work-thinking');
  const reasoning=()=>thinking()?.querySelector('.reasoning-text');
  const answer=()=>row()?.querySelector(':scope > .response > .answer-text');
  if(typeof window.setTranscript!=='function'||!card()||!row()||!chain()||!thinking()||!reasoning()) return '卡片工作链初始 DOM 没有挂载';
  const state=window.__wrappedWorkCheck||(window.__wrappedWorkCheck={phase:'initial',fadeStarts:0});
  if(state.phase==='initial'){
    state.card=card(); state.row=row(); state.chain=chain(); state.thinking=thinking(); state.reasoning=reasoning();
    state.answer=answer();
    content.addEventListener('animationstart',event=>{
      if(state.counting&&event.animationName==='fade-in'&&event.target.classList.contains('reasoning-text')) state.fadeStarts++;
    });
    state.counting=true;
    state.phase='second';
    window.setTranscript(__SECOND__);
    return 'waiting for second';
  }
  const identities={
    card:card()===state.card, row:row()===state.row, chain:chain()===state.chain,
    thinking:thinking()===state.thinking, reasoning:reasoning()===state.reasoning, answer:answer()===state.answer
  };
  if(state.phase==='second'){
    const result={phase:'second',identities,fadeStarts:state.fadeStarts,
      tools:chain().querySelectorAll('.work-tool').length,reasoning:reasoning().textContent};
    if(!Object.values(identities).every(Boolean)||result.fadeStarts!==0||result.tools!==1||
       result.reasoning!=='先想第一步，再查证') return JSON.stringify(result);
    state.tool=chain().querySelector('.work-tool');
    state.phase='third';
    window.setTranscript(__THIRD__);
    return 'waiting for third';
  }
  if(state.phase==='third'){
    const later={
      card:card()===state.card, row:row()===state.row, chain:chain()===state.chain,
      thinking:thinking()===state.thinking, reasoning:reasoning()===state.reasoning, answer:answer()===state.answer,
      tool:chain().querySelector('.work-tool')===state.tool
    };
    const result={phase:'third',identities:later,fadeStarts:state.fadeStarts,
      answer:answer()?.textContent.trim(),done:state.tool?.classList.contains('tool-done')};
    if(!Object.values(later).every(Boolean)||result.fadeStarts!==0||
       result.answer!=='已经写出一段回答'||!result.done) return JSON.stringify(result);
    return window.__wrappedWorkResult=true;
  }
  return 'unknown wrapped work chain phase';
})()"#
            .replace("__SECOND__", &second_json.to_string())
            .replace("__THIRD__", &third_json.to_string());
        assert_page_ready("full", &html, &probe, (760, 760));
    }

    /// 小窗正文外还有 #current-answer 容器；流式更新同样不能退化成整段 innerHTML，
    /// 否则工作链的淡入、旋转指示器和展开状态都会反复重置。
    #[test]
    #[ignore = "需要独立 WebView2 缓存和 Windows 消息循环"]
    fn webview2_panel_current_answer_keeps_work_chain_nodes_while_streaming() {
        use vault::{TurnMode, WorkItem, WorkState};
        let thinking = |text: &str| WorkItem::Thinking { text: text.to_owned() };
        let tool = |name: &str, state| WorkItem::Tool { name: name.to_owned(), state };
        let first = vec![thinking("先想第一步")];
        let second = vec![thinking("先想第一步，再查证"), tool("tavily_search", WorkState::Running)];
        let third = vec![thinking("先想第一步，再查证"), tool("tavily_search", WorkState::Done)];
        let turn = |work: &[WorkItem], answer: &str, status: Option<&str>| {
            format!(
                r#"<div id="current-answer">{}</div>"#,
                full::turn_card(
                    TurnMode::Search,
                    "选区原文",
                    None,
                    &full::reply_with_work(answer, work, &[], "stream-chain", status, None, true),
                    "stream-chain",
                )
            )
        };
        let html = design::panel_page(&design::PanelPage {
            kind: design::PanelKind::Search,
            target: "auto",
            pinned: false,
            conversation: &turn(&first, "", Some("")),
        });
        let second_json = serde_json::json!(turn(&second, "", Some("")));
        let third_json = serde_json::json!(turn(&third, "已经写出一段回答", Some("回答中…")));
        let probe = r#"(() => {
  const content=document.getElementById('content');
  const holder=()=>content.querySelector('#current-answer');
  const card=()=>holder()?.querySelector('.search-turn[data-run="stream-chain"]');
  const row=()=>card()?.querySelector('.assistant-row[data-run="stream-chain"]');
  const chain=()=>row()?.querySelector(':scope > .response > .work-chain');
  const thinking=()=>chain()?.querySelector('.work-thinking');
  const reasoning=()=>thinking()?.querySelector('.reasoning-text');
  const answer=()=>row()?.querySelector(':scope > .response > .answer-text');
  if(typeof window.setAnswer!=='function'||!holder()||!card()||!row()||!chain()||!thinking()||!reasoning()) return '小窗工作链初始 DOM 没有挂载';
  const state=window.__panelWorkCheck||(window.__panelWorkCheck={phase:'initial',fadeStarts:0});
  if(state.phase==='initial'){
    state.holder=holder(); state.card=card(); state.row=row(); state.chain=chain();
    state.thinking=thinking(); state.reasoning=reasoning(); state.answer=answer();
    content.addEventListener('animationstart',event=>{
      if(state.counting&&event.animationName==='fade-in'&&event.target.classList.contains('reasoning-text')) state.fadeStarts++;
    });
    state.counting=true;
    state.phase='second';
    window.setAnswer(__SECOND__,'');
    return 'waiting for second';
  }
  const identities={
    holder:holder()===state.holder, card:card()===state.card, row:row()===state.row, chain:chain()===state.chain,
    thinking:thinking()===state.thinking, reasoning:reasoning()===state.reasoning, answer:answer()===state.answer
  };
  if(state.phase==='second'){
    const result={phase:'second',identities,fadeStarts:state.fadeStarts,
      tools:chain().querySelectorAll('.work-tool').length,reasoning:reasoning().textContent};
    if(!Object.values(identities).every(Boolean)||result.fadeStarts!==0||result.tools!==1||
       result.reasoning!=='先想第一步，再查证') return JSON.stringify(result);
    state.tool=chain().querySelector('.work-tool');
    state.phase='third';
    window.setAnswer(__THIRD__,'');
    return 'waiting for third';
  }
  if(state.phase==='third'){
    const later={
      holder:holder()===state.holder, card:card()===state.card, row:row()===state.row, chain:chain()===state.chain,
      thinking:thinking()===state.thinking, reasoning:reasoning()===state.reasoning, answer:answer()===state.answer,
      tool:chain().querySelector('.work-tool')===state.tool
    };
    const result={phase:'third',identities:later,fadeStarts:state.fadeStarts,
      answer:answer()?.textContent.trim(),done:state.tool?.classList.contains('tool-done')};
    if(!Object.values(later).every(Boolean)||result.fadeStarts!==0||
       result.answer!=='已经写出一段回答'||!result.done) return JSON.stringify(result);
    return window.__panelWorkResult=true;
  }
  return 'unknown panel work chain phase';
})()"#
            .replace("__SECOND__", &second_json.to_string())
            .replace("__THIRD__", &third_json.to_string());
        assert_page_ready("result", &html, &probe, (480, 420));
    }

    /// 提示块与三个 JSON 卡片走同一条本地渲染路径：合法块变 ready，坏 JSON
    /// 回退原文；边界样本在这里核对截断与类型规则，真实 WebView2 里
    /// DOM 确实生成、回退文案确实可见。
    #[test]
    #[ignore = "需要独立 WebView2 缓存和 Windows 消息循环"]
    fn webview2_renders_callouts_and_cards() {
        let markdown = r#"> [!TIP] 自定义标题
> 正文有 **加粗** 与 `code`。

```stats
{"items":[{"label":"延迟","value":42,"note":"毫秒","tone":"positive"},{"label":"错误率","value":"0.2%","tone":"warning","note":"<script>window.__richXss=1</script>"}]}
```

```stats
{"items":[null,{"label":"甲","value":"1","note":5,"tone":"purple"},{"label":"乙","value":"2"},{"label":"丙","value":"3"},{"label":"丁","value":"4"},{"label":"戊","value":"5"},{"label":"己","value":"6"},{"label":"庚","value":"7"}]}
```

```steps
{"steps":[{"title":"读取配置","state":"done"},{"title":"发送请求","body":"携带鉴权","state":"current"},{"title":"保存结果"}]}
```

```steps
{"steps":[{"title":""},{"title":"一"},{"title":"二","state":"bogus"},{"title":"三"},{"title":"四"},{"title":"五"},{"title":"六"},{"title":"七"},{"title":"八"},{"title":"九"},{"title":"十"}]}
```

```compare
{"left":{"title":"方案 A","points":["简单","快速"]},"right":{"title":"方案 B","points":["灵活"]},"verdict":"按需选择"}
```

```compare
{"left":{"title":"方案 A","points":"简单"},"right":{"title":"方案 B","points":["灵活"]}}
```

```stats
{"items":[{"label":"坏"}]}
```
"#;
        let md = render::cited_markdown(markdown, &[]);
        let conversation = full::reply(&md, &[], "rich-run", None, None);
        let html = design::chat_page(&design::ChatPage {
            model_state: "{}",
            history: "",
            title: "样式测试",
            conversation: &conversation,
            hint: "",
        });
        unsafe {
            let window = create_window(
                WS_EX_TOOLWINDOW, w!("STATIC"), "AI Tool rich blocks test", WS_POPUP,
                [0, 0, 760, 900], null_mut(),
            ).expect("创建隐藏测试窗口");
            let view = build_view(window, &html, 760, 900, "full").expect("创建 WebView2");
            let probe = r#"(() => {
              const figures=[...document.querySelectorAll('figure.rich-block')];
              const ready=figures.filter(f=>f.getAttribute('data-rich-state')==='ready').length;
              const failed=figures.filter(f=>f.getAttribute('data-rich-state')==='failed').length;
              const root=document.getElementById('content');
              if(!window.__richTestStarted && document.readyState!=='loading' && figures.length===7 && root &&
                 typeof window.enhanceRich==='function' &&
                 typeof (window.hljs && window.hljs.highlightElement)==='function'){
                window.__richTestStarted=true;
                window.enhanceRich(root);
              }
              const callout=document.querySelector('.callout');
              return JSON.stringify({
                ready: ready,
                failed: failed,
                callout: !!callout && callout.classList.contains('callout-tip'),
                calloutTitle: callout ? callout.querySelector('.callout-head').textContent : '',
                calloutBody: callout ? callout.querySelector('.callout-body').textContent : '',
                xss: !!window.__richXss,
                scriptInside: document.querySelectorAll('.stat-card script').length,
                blocks: figures.map(f=>({
                  kind: f.getAttribute('data-rich'),
                  state: f.getAttribute('data-rich-state'),
                  labels: [...f.querySelectorAll('.stat-label')].map(e=>e.textContent),
                  values: [...f.querySelectorAll('.stat-value')].map(e=>e.textContent),
                  tones: [...f.querySelectorAll('.stat-card')].map(e=>e.getAttribute('data-tone')),
                  notes: [...f.querySelectorAll('.stat-note')].map(e=>e.textContent),
                  steps: [...f.querySelectorAll('.step-item')].map(e=>e.getAttribute('data-state')),
                  titles: [...f.querySelectorAll('.step-title')].map(e=>e.textContent),
                  sides: f.querySelectorAll('.compare-side').length,
                  verdict: f.querySelector('.compare-verdict') ? f.querySelector('.compare-verdict').textContent : '',
                  fallback: f.querySelector('.rich-fallback') ? f.querySelector('.rich-fallback').textContent : ''
                }))
              });
            })()"#;
            let deadline = Instant::now() + Duration::from_secs(15);
            let mut result = String::new();
            while Instant::now() < deadline {
                let (send, receive) = mpsc::channel();
                view.evaluate_script_with_callback(probe, move |value| {
                    let _ = send.send(value);
                }).expect("读取实际 WebView2 DOM");
                let next_poll = Instant::now() + Duration::from_millis(100);
                while Instant::now() < next_poll {
                    let mut message: MSG = zeroed();
                    while PeekMessageW(&mut message, null_mut(), 0, 0, PM_REMOVE) != 0 {
                        TranslateMessage(&message);
                        DispatchMessageW(&message);
                    }
                    if let Ok(value) = receive.try_recv() {
                        result = value;
                        break;
                    }
                    std::thread::sleep(Duration::from_millis(5));
                }
                if !result.is_empty() {
                    let inner = serde_json::from_str::<String>(&result).unwrap_or_default();
                    if serde_json::from_str::<serde_json::Value>(&inner).is_ok_and(|value| {
                        value["ready"] == 5 && value["failed"] == 2
                    }) {
                        break;
                    }
                }
            }
            drop(view);
            DestroyWindow(window);
            let inner = serde_json::from_str::<String>(&result).unwrap_or_default();
            let value: serde_json::Value =
                serde_json::from_str(&inner).unwrap_or(serde_json::Value::Null);
            assert_eq!(value["ready"], 5, "合法卡片没有全部渲染成功：{inner}");
            assert_eq!(value["failed"], 2, "坏 JSON 没有进入回退状态：{inner}");
            assert_eq!(value["callout"], true, "提示块没有生成：{inner}");
            assert_eq!(value["calloutTitle"], "自定义标题", "提示块标题不对：{inner}");
            assert_eq!(value["xss"], false, "字段文本被当成脚本执行了：{inner}");
            assert_eq!(value["scriptInside"], 0, "字段文本被当成 HTML 插入了：{inner}");
            assert!(
                value["calloutBody"].as_str().unwrap_or_default().contains("正文有 加粗 与 code。"),
                "提示块正文丢失：{inner}"
            );
            let blocks = value["blocks"].as_array().map(Vec::as_slice).unwrap_or(&[]);
            let kinds: Vec<&str> = blocks.iter().map(|b| b["kind"].as_str().unwrap_or("")).collect();
            assert_eq!(
                kinds,
                vec!["stats", "stats", "steps", "steps", "compare", "compare", "stats"],
                "富内容块没有按顺序渲染：{inner}"
            );
            let none = blocks.len() != 7;
            assert!(!none, "富内容块数量不对：{inner}");
            if none { return; }
            assert_eq!(blocks[0]["values"], serde_json::json!(["42", "0.2%"]), "{inner}");
            assert_eq!(blocks[0]["tones"], serde_json::json!(["positive", "warning"]), "{inner}");
            assert_eq!(
                blocks[0]["notes"],
                serde_json::json!(["毫秒", "<script>window.__richXss=1</script>"]),
                "字段文本应按字面展示：{inner}"
            );
            // 过滤无效项后再取上限 6；note 类型错误忽略、未知 tone 退回 brand。
            assert_eq!(blocks[1]["labels"], serde_json::json!(["甲", "乙", "丙", "丁", "戊", "己"]), "{inner}");
            assert_eq!(
                blocks[1]["tones"],
                serde_json::json!(["brand", "brand", "brand", "brand", "brand", "brand"]),
                "{inner}"
            );
            assert_eq!(
                blocks[2]["titles"],
                serde_json::json!(["读取配置", "发送请求", "保存结果"]),
                "{inner}"
            );
            assert_eq!(blocks[2]["steps"], serde_json::json!(["done", "current", "todo"]), "{inner}");
            // 空标题与必填项无效先跳过；未知 state 退回 todo；有效项超过 8 才截断。
            assert_eq!(blocks[3]["titles"].as_array().map(Vec::len), Some(8), "{inner}");
            assert_eq!(
                blocks[3]["steps"],
                serde_json::json!(["todo", "todo", "todo", "todo", "todo", "todo", "todo", "todo"]),
                "{inner}"
            );
            assert_eq!(blocks[4]["sides"], 2, "对比卡片缺少两侧：{inner}");
            assert_eq!(blocks[4]["verdict"], "按需选择", "对比结论没有生成：{inner}");
            assert_eq!(blocks[5]["state"], "failed", "points 非数组的对比卡应回退：{inner}");
            assert_eq!(blocks[5]["sides"], 0, "无效对比卡不应留下半张卡：{inner}");
            assert_eq!(blocks[6]["state"], "failed", "坏 JSON 的 stats 应回退：{inner}");
            assert!(
                blocks[6]["fallback"].as_str().unwrap_or_default().contains("坏"),
                "坏 JSON 的原文没有作为回退留下：{inner}"
            );
        }
    }
}

impl Panel {
    /// 窗口在 setup 里由 `shell::create` 预建；这里只接管窗口对象。
    fn new(window: tauri::WebviewWindow, name: &'static str) -> Self {
        Self {
            window: shell::window_handle(&window),
            tauri: window,
            view: RefCell::new(None),
            scripts: ViewScripts::default(),
            pinned: Cell::new(true),
            opened: Cell::new(None),
            size: Cell::new(design::PANEL_SIZE),
            kind: Cell::new(design::PanelKind::Quick),
            source: RefCell::new(String::new()),
            session_id: RefCell::new(None),
            translation_round: RefCell::new(None),
            transcript: RefCell::new(PanelTranscript::default()),
            name,
        }
    }

    /// 挂上整页 HTML：写进页面表，再让这个窗口导航过去。
    unsafe fn attach(&self, html: &str) -> bool {
        if self.view.borrow().is_some() {
            return true;
        }
        self.scripts.reset();
        shell::set_page(self.name, html);
        if !shell::navigate(&self.tauri, self.name) {
            selection::diagnostic(&format!("{} 窗口找不到，页面换不了", self.name));
            return false;
        }
        *self.view.borrow_mut() = Some(self.tauri.clone());
        true
    }

    /// 换一整页：清掉“已挂上”状态，再按新 HTML 导航。
    unsafe fn reload(&self, html: &str) -> bool {
        *self.view.borrow_mut() = None;
        self.attach(html)
    }

    /// 把正文换掉：页面已挂上时走脚本更新。
    unsafe fn show(&self, html: &str, _plain: &str, reveal: &str) {
        if self.view.borrow().is_some() {
            self.run_script(&render::update_script(html, reveal));
        }
    }

    unsafe fn open(&self, point: POINT) {
        // 小窗在任何状态都保持在最前：置顶只决定能不能被失焦收起，不决定层级。
        position(self.window, point, self.size.get(), true, false);
        self.opened.set(Some(Instant::now()));
        let _ = SetForegroundWindow(self.window);
        // 输入框在页面里，原生 `SetFocus` 够不着，得让页面自己聚焦。
        if self.view.borrow().is_some() {
            self.run_script(&render::focus_script("draft"));
        }
    }

    unsafe fn layout(&self) {}

    /// 置顶只改「能不能被失焦收起」；层级在任何状态都在最前，不随之变化。
    fn toggle_pin(&self) {
        let pinned = !self.pinned.get();
        self.pinned.set(pinned);
        self.run_script(&format!(
            "window.setPinned && window.setPinned({pinned});"
        ));
    }

    /// 记下这一窗显示的是什么内容与哪段原文，重画时要用。
    fn set_content(&self, kind: design::PanelKind, source: &str) {
        self.kind.set(kind);
        *self.source.borrow_mut() = source.to_owned();
        self.transcript.replace(PanelTranscript::default());
    }

    fn run_script(&self, script: &str) {
        let slot = self.view.borrow();
        let Some(view) = slot.as_ref() else {
            return;
        };
        if self.scripts.push(script.to_owned()) {
            let _ = view.eval(script);
        }
    }

    /// 页面文档就绪（首次导航完成）：把加载完成前攒下的脚本按顺序补上。
    fn scripts_ready(&self) {
        let pending = self.scripts.loaded();
        let slot = self.view.borrow();
        let Some(view) = slot.as_ref() else {
            return;
        };
        for script in pending {
            let _ = view.eval(&script);
        }
    }

    unsafe fn show_answer(&self, html: &str, plain: &str, reveal: bool) {
        let transcript = self.transcript.borrow();
        let reveal = if !reveal {
            ""
        } else if transcript.after.is_empty() {
            "latest"
        } else {
            "translation"
        };
        self.show(&transcript.with_answer(html), &format!("{}{plain}\n{}", transcript.plain_before, transcript.plain_after), reveal);
    }
}

struct CurrentTurn {
    mode: vault::TurnMode,
    anchor: String,
    direction: Option<vault::TranslationDirection>,
    run_id: String,
}

#[derive(Default)]
struct PanelTranscript {
    before: String,
    after: String,
    plain_before: String,
    plain_after: String,
    current: Option<CurrentTurn>,
}

impl PanelTranscript {
    fn from_question(text: &str) -> Self {
        Self {
            before: full::user_message(text),
            plain_before: format!("用户：{text}\n"),
            ..Self::default()
        }
    }

    fn from_session(session: &vault::Session) -> Self {
        Self::from_parts(session, &session.messages, &[])
    }

    /// 显式入口（划词等）在发起时补一条默认的用户消息，如「翻译：xxx」。
    fn with_input(mut self, input: &str) -> Self {
        self.before.push_str(&full::user_message(input));
        self.plain_before.push_str(&format!("用户：{input}\n"));
        self
    }

    fn translating(session: Option<&vault::Session>, round: &str, original: &str, direction: vault::TranslationDirection) -> Self {
        let mut transcript = session.map_or_else(Self::default, |session| {
            match session::translation_turn(session, round) {
                Some((question, next)) => Self::from_parts(session, &session.messages[..question], &session.messages[next..]),
                None => Self::from_session(session),
            }
        });
        transcript.plain_before.push_str(&format!("原文：{original}\n"));
        transcript.current = Some(CurrentTurn {
            mode: vault::TurnMode::Translate,
            anchor: original.to_owned(),
            direction: Some(direction),
            run_id: round.to_owned(),
        });
        transcript
    }

    /// 正在生成的一轮（或替换中的重译轮）：旧回合要从历史里挖掉，当前回复单独放进卡片。
    fn for_live(
        session: &vault::Session,
        mode: vault::TurnMode,
        run_id: &str,
        anchor: &str,
        direction: Option<vault::TranslationDirection>,
        replaces: Option<&str>,
    ) -> Self {
        let mut transcript = match replaces.and_then(|old| session::translation_turn(session, old)) {
            Some((question, next)) => {
                let mut transcript = Self::from_parts(session, &session.messages[..question], &session.messages[next..]);
                // 重译还是同一张卡片，流式期间保留原来的用户消息（如「翻译：xxx」）。
                if let Some(input) = replaces.and_then(|old| session.turn(old))
                    .and_then(|turn| turn.input.as_deref())
                {
                    transcript.before.push_str(&full::user_message(input));
                    transcript.plain_before.push_str(&format!("用户：{input}\n"));
                }
                transcript
            }
            None => Self::from_parts(session, &session.messages, &[]),
        };
        if mode.is_special() {
            transcript.plain_before.push_str(&format!("原文：{anchor}\n"));
            transcript.current = Some(CurrentTurn {
                mode,
                anchor: anchor.to_owned(),
                direction,
                run_id: run_id.to_owned(),
            });
        }
        transcript
    }

    fn from_parts(session: &vault::Session, before: &[vault::Message], after: &[vault::Message]) -> Self {
        Self {
            before: full::session_messages_without_reasoning(session, before),
            after: full::session_messages_without_reasoning(session, after),
            plain_before: plain_messages(before),
            plain_after: plain_messages(after),
            current: None,
        }
    }

    fn with_answer(&self, answer: &str) -> String {
        if let Some(current) = &self.current {
            let turn = full::turn_card(
                current.mode,
                &current.anchor,
                current.direction.as_ref(),
                answer,
                &current.run_id,
            );
            return format!(r#"{}<div id="current-answer">{turn}</div>{}"#, self.before, self.after);
        }
        format!(r#"{}<div id="current-answer">{answer}</div>{}"#, self.before, self.after)
    }
}

/// 新附件优先，旧文件按最近轮次重放，限制单次请求的附件总量。
fn model_attachments(
    _ask: chat::Ask,
    history: &[(bool, String)],
    session: Option<&vault::Session>,
    root: Option<&std::path::Path>,
    run_id: &str,
    current: &[attachments::Upload],
) -> Result<Vec<chat::ChatAttachment>, String> {
    let user_turn = history.iter().filter(|(is_user, _)| *is_user).count();
    let mut files = Vec::new();
    let mut remaining = attachments::MAX_TOTAL_BYTES;
    let mut remember = |ordinal: usize, items: &[attachments::Upload], remaining: &mut usize| -> Result<(), String> {
        let size = items.iter().map(|upload| upload.bytes().len()).sum::<usize>();
        if size <= *remaining {
            for upload in items {
                files.push(chat::ChatAttachment { user_turn: ordinal, content: upload.to_user_content()? });
            }
            *remaining -= size;
        }
        Ok(())
    };
    remember(user_turn, current, &mut remaining)?;
    if let (Some(session), Some(root)) = (session, root) {
        if !session.attachments.is_empty() {
            let store = vault::Vault::open(root).map_err(|error| format!("无法读取会话附件：{error}"))?;
            let history: Vec<_> = session.messages.iter()
                .filter(|message| message.role == vault::Role::User).take(user_turn)
                .map(|message| message.run_id.as_deref()).collect();
            for (ordinal, previous) in history.into_iter().enumerate().rev() {
                if remaining == 0 { break; }
                let Some(previous) = previous.filter(|id| *id != run_id) else { continue; };
                let size = session.attachments.iter().filter(|file| file.run_id == previous)
                    .fold(0u64, |total, file| total.saturating_add(file.size));
                if size == 0 || size > remaining as u64 { continue; }
                let items = store.load_run_attachments(session, previous)
                    .map_err(|error| format!("无法读取历史附件：{error}"))?;
                remember(ordinal, &items, &mut remaining)?;
            }
        }
    }
    Ok(files)
}

/// 会话里的用户/助手轮次；系统提示与通知不参与小窗的历史。
///
/// 用户一侧用用户能看到的那条气泡文本：自然语言发起时是原话，划词入口是
/// 「翻译：xxx」这类默认指令。旧数据没有 `input` 时给特殊回合补上动作前缀，
/// 不能把被翻译、检索或解释的原文当成用户自己的发言喂给模型。
fn turns_of(session: &vault::Session) -> Vec<(bool, String)> {
    session
        .messages
        .iter()
        .filter_map(|message| match message.role {
            vault::Role::User => {
                let run = message.run_id.as_deref().unwrap_or_default();
                let mode = session.mode_for(run);
                let text = session.turn(run).and_then(|turn| turn.input.clone())
                    .unwrap_or_else(|| {
                        if mode.is_special() {
                            let anchor = session.turn(run)
                                .and_then(|turn| turn.anchor.as_deref())
                                .unwrap_or(message.text.as_str());
                            format!("{}：{}", intent::ask_for(mode).verb(), anchor)
                        } else {
                            message.text.clone()
                        }
                    });
                Some((true, text))
            }
            vault::Role::Assistant => Some((false, message.text.clone())),
            _ => None,
        })
        .collect()
}

/// 这一轮要不要请求思考。完整窗口的专门回合固定关闭；其余沿用会话自己的开关，
/// 旧会话没有记录时按窗口默认（完整窗聊天开、小窗关）。
fn turn_thinking(full_window: bool, session: Option<bool>, mode: vault::TurnMode) -> bool {
    if full_window && mode.is_special() {
        return false;
    }
    session.unwrap_or(full_window)
}

/// 页面改了审批方式时要做什么：还没会话就记待用值；有会话但正在生成就拒绝；否则落盘。
#[derive(Debug, PartialEq, Eq)]
enum PermissionAction {
    Pending,
    Reject,
    Save,
}

/// 完整窗口欢迎页的待用模型只属于 `full`；其它视图没有欢迎页模型选择。
fn pending_for(
    view: &str,
    pending: &BTreeMap<&'static str, settings::ModelRef>,
) -> Option<settings::ModelRef> {
    if view == "full" {
        pending.get("full").cloned()
    } else {
        None
    }
}

/// 这一轮正在生成的那个会话的审批方式锁定；别的空闲会话不受影响。
fn permission_locked(id: &str, binding: Option<&Binding>, live: bool) -> bool {
    live && binding.is_some_and(|binding| binding.id == id)
}

/// 哪些视图此刻显示着这个会话：同一个会话可能在完整窗、快捷窗或划词结果窗同时打开。
fn permission_views(
    id: &str,
    full: Option<&str>,
    quick: Option<&str>,
    result: Option<&str>,
) -> Vec<&'static str> {
    let mut views = Vec::new();
    if full == Some(id) {
        views.push("full");
    }
    if quick == Some(id) {
        views.push("quick");
    }
    if result == Some(id) {
        views.push("result");
    }
    views
}

fn permission_action(id: Option<&str>, locked: bool) -> PermissionAction {
    match id {
        None => PermissionAction::Pending,
        Some(_) if locked => PermissionAction::Reject,
        Some(_) => PermissionAction::Save,
    }
}

/// 卡片上方那条用户消息：自然语言回合保留用户原话；划词浮条等显式入口没有输入，
/// 按动作生成默认指令（如「翻译：xxx」「搜索：xxx」「解释：xxx」）。
fn turn_input(ask: chat::Ask, text: &str, typed: Option<&str>) -> Option<String> {
    if !vault::TurnMode::from(ask).is_special() {
        return None;
    }
    Some(typed.map(str::to_owned).unwrap_or_else(|| format!("{}：{}", ask.verb(), text)))
}

/// 这一轮带哪些历史：翻译、检索各自独立；解释只带最近一个问答回合；
/// 聊天带全部（末尾当前的用户消息不算历史）。
fn context_for_turn(ask: chat::Ask, mut turns: Vec<(bool, String)>) -> Vec<(bool, String)> {
    if !matches!(ask, chat::Ask::Chat | chat::Ask::Explain) {
        return Vec::new();
    }
    if matches!(turns.last(), Some((true, _))) {
        turns.pop();
    }
    if ask == chat::Ask::Explain {
        return match turns.as_slice() {
            [.., (true, _), (false, _)] => turns[turns.len() - 2..].to_vec(),
            _ => turns.last().cloned().into_iter().collect(),
        };
    }
    turns
}

/// 与 `turns_of` 相同，但保留消息时间，供上下文压缩的锚点与记录使用。
fn visible_turns_of(session: &vault::Session) -> Vec<context::VisibleTurn> {
    session
        .messages
        .iter()
        .filter_map(|message| match message.role {
            vault::Role::User => {
                let run = message.run_id.as_deref().unwrap_or_default();
                let mode = session.mode_for(run);
                let text = session.turn(run).and_then(|turn| turn.input.clone())
                    .unwrap_or_else(|| {
                        if mode.is_special() {
                            let anchor = session.turn(run)
                                .and_then(|turn| turn.anchor.as_deref())
                                .unwrap_or(message.text.as_str());
                            format!("{}：{}", intent::ask_for(mode).verb(), anchor)
                        } else {
                            message.text.clone()
                        }
                    });
                Some(context::VisibleTurn { is_user: true, text, at: message.at })
            }
            vault::Role::Assistant => Some(context::VisibleTurn { is_user: false, text: message.text.clone(), at: message.at }),
            _ => None,
        })
        .collect()
}

/// 这一轮实际送给模型的历史范围；规则与 `context_for_turn` 一致。
fn visible_for_turn(ask: chat::Ask, mut turns: Vec<context::VisibleTurn>) -> Vec<context::VisibleTurn> {
    if !matches!(ask, chat::Ask::Chat | chat::Ask::Explain) {
        return Vec::new();
    }
    if matches!(turns.last(), Some(turn) if turn.is_user) {
        turns.pop();
    }
    if ask == chat::Ask::Explain {
        return match turns.as_slice() {
            [.., a, b] if a.is_user && !b.is_user => turns[turns.len() - 2..].to_vec(),
            _ => turns.last().cloned().into_iter().collect(),
        };
    }
    turns
}

/// 纯文本兜底按会话顺序显示用户消息、回复与状态。
fn plain_messages(messages: &[vault::Message]) -> String {
    let mut text = String::new();
    for message in messages {
        let label = match message.role {
            vault::Role::User => "用户：",
            vault::Role::Assistant => "助手：",
            vault::Role::Notice | vault::Role::Tool => "",
        };
        text.push_str(label);
        text.push_str(&message.text);
        text.push('\n');
    }
    text
}

/// 只把左键按下/抬起交给取词。远控软件可能用注入事件发送鼠标输入；
/// 被控端正是要显示划词的一端，不能按 `LLMHF_INJECTED` 丢弃。
fn forwarded_mouse_point(message: u32, event: &MSLLHOOKSTRUCT) -> Option<POINT> {
    if !matches!(message, WM_LBUTTONDOWN | WM_LBUTTONUP) {
        return None;
    }
    Some(event.pt)
}

unsafe extern "system" fn mouse_hook(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if code == HC_ACTION as i32 {
        let event = *(lparam as *const MSLLHOOKSTRUCT);
        if let Some(point) = forwarded_mouse_point(wparam as u32, &event) {
            EVENT_TIME.with(|time| time.set(event.time));
            let message = if wparam as u32 == WM_LBUTTONDOWN {
                MOUSE_DOWN
            } else {
                MOUSE_UP
            };
            APP.with(|slot| {
                if let Some(app) = slot.get() {
                    PostMessageW(app.control, message, point.x as WPARAM, point.y as LPARAM);
                }
            });
        }
    }
    CallNextHookEx(null_mut(), code, wparam, lparam)
}
/// 浮条保留原应用焦点，由原生消息响应 Esc；带输入框的小窗自行处理 Esc。
unsafe extern "system" fn keyboard_hook(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if code == HC_ACTION as i32 && wparam as u32 == WM_KEYDOWN {
        let event = unsafe { &*(lparam as *const KBDLLHOOKSTRUCT) };
        if event.vkCode == u32::from(VK_ESCAPE) {
            let handled = APP.with(|slot| {
                let Some(app) = slot.get() else { return false; };
                app.dismiss_target().is_some_and(|window| {
                    PostMessageW(app.control, DISMISS, 0, window as LPARAM) != 0
                })
            });
            if handled {
                return 1;
            }
        }
    }
    unsafe { CallNextHookEx(null_mut(), code, wparam, lparam) }
}

unsafe extern "system" fn window_proc(
    window: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    APP.with(|slot| {
        let Some(app) = slot.get() else {
            return DefWindowProcW(window, message, wparam, lparam);
        };
        // 自绘托盘菜单是 owner-draw 的：尺寸和绘制消息发给菜单的 owner 窗口。
        if window == app.control && tray::menu_message(message, lparam) {
            return 1;
        }
        let low = wparam as u16;
        let panel = app.panel(window);
        match message {
            // Windows 换了浅色/深色外观：只有「跟随系统」时才重推原生颜色。
            WM_SETTINGCHANGE if window == app.control => app.sync_system_theme(),
            MOUSE_DOWN => app.mouse_down(POINT {
                x: wparam as i32,
                y: lparam as i32,
            }),
            MOUSE_UP => app.mouse_up(POINT {
                x: wparam as i32,
                y: lparam as i32,
            }),
            WM_ERASEBKGND => {
            return app.painter.borrow().erase_background(window) as LRESULT;
            }
            WM_CTLCOLORSTATIC | WM_CTLCOLOREDIT => {
                let surface = if message == WM_CTLCOLOREDIT {
                    ui::Surface::Card
                } else {
                    ui::Surface::Bare
                };
                // WM_CTLCOLOR* 的 lparam 才是要上色的子控件；只有状态行用弱化色，
// 说明文字要保持正文色，否则浅蓝底上的灰字对比度不够。
                let target = lparam as HWND;
                let muted = target == app.status;
            let brush = app.painter.borrow().control_colors(wparam as HDC, surface, muted);
                return brush as LRESULT;
            }
            WM_CLOSE if window == app.control => {
                // 主窗口关闭只隐藏；真正退出走托盘菜单。
                ShowWindow(window, SW_HIDE);
            }
            WM_CLOSE if window == app.full.window() => {
                // 完整窗口关闭也只隐藏，会话内容留着。
                app.hide(window);
            }
            WM_SIZE if window == app.full.window() => full::layout(app),
            WM_CLOSE if window == app.preferences.window() => {
                // 设置窗口关闭也只隐藏，下次打开回到原处。
                ShowWindow(window, SW_HIDE);
            }
            WM_SIZE if window == app.preferences.window() => preferences::layout(app),
            WM_DPICHANGED if window == app.preferences.window() => {
                let rect = &*(lparam as *const RECT);
                SetWindowPos(
                    window,
                    null_mut(),
                    rect.left,
                    rect.top,
                    rect.right - rect.left,
                    rect.bottom - rect.top,
                    SWP_NOZORDER | SWP_NOACTIVATE,
                );
                preferences::layout(app);
            }
            preferences::PROBE_DONE if window == app.control => app.report_probe(),
            preferences::PROVIDERS_DONE if window == app.control => app.report_providers(),
            DEFERRED if window == app.control => {
                let action = PENDING.with(|slot| slot.borrow_mut().take());
                match action {
                    Some(Deferred::Full) => app.open_full(),
                    Some(Deferred::FullSession(id)) => {
                        full::open_at(app, Some(&id));
                    }
                    Some(Deferred::NewConversation(view)) => app.new_conversation(view),
                    Some(Deferred::Attachments { view, token, remaining, byte_budget }) => {
                        app.open_attachment_picker(view, token, remaining, byte_budget);
                    }
                    Some(Deferred::Settings) => {
                        if !preferences::open(app) {
                            selection::diagnostic("设置窗口没能打开");
                        }
                    }
                    None => {}
                }
            }
            WM_DPICHANGED if window == app.full.window() => {
                let rect = &*(lparam as *const RECT);
                SetWindowPos(
                    window,
                    null_mut(),
                    rect.left,
                    rect.top,
                    rect.right - rect.left,
                    rect.bottom - rect.top,
                    SWP_NOZORDER | SWP_NOACTIVATE,
                );
                full::layout(app);
            }
            WM_TIMER if window == app.control && wparam == 1 => app.tick(),
            WM_TIMER if window == app.control && wparam == STREAM_STEP => app.pump(),
            BAR_ACTION if window == app.control => match wparam {
                BAR_TRANSLATE => app.open_result(TRANSLATE),
                BAR_SEARCH => app.open_result(SEARCH),
                BAR_EXPLAIN => app.open_result(EXPLAIN),
                _ => {
                    ShowWindow(app.bar, SW_HIDE);
                }
            },
            DISMISS if window == app.control => app.dismiss(lparam as HWND),
            WM_COMMAND if lparam != 0 => match low {
                TRANSLATE | SEARCH | EXPLAIN => app.open_result(low),
                PIN => {
                    if let Some(panel) = panel {
                        panel.toggle_pin();
                    }
                }
                QUICK => app.open_quick(),
                EXIT => app.command(tray::Command::Quit),
                _ => return DefWindowProcW(window, message, wparam, lparam),
            },
            WM_SIZE if panel.is_some() => panel.unwrap().layout(),
            WM_EXITSIZEMOVE if panel.is_some() => {
                let panel = panel.unwrap();
                let mut rect = RECT::default();
                if GetWindowRect(window, &mut rect) != 0 {
                    let dpi = GetDpiForWindow(window).max(96) as i32;
                    panel.size.set((
                        (rect.right - rect.left) * 96 / dpi,
                        (rect.bottom - rect.top) * 96 / dpi,
                    ));
                }
            }
            WM_GETMINMAXINFO if panel.is_some() => {
                let dpi = GetDpiForWindow(window).max(96);
                let info = &mut *(lparam as *mut MINMAXINFO);
                info.ptMinTrackSize = POINT {
                    x: scaled(ui::metric::SPACE_6 * 8, dpi),
                    y: scaled(ui::metric::SPACE_6 * 5, dpi),
                };
            }
            WM_DPICHANGED if panel.is_some() => {
                let rect = &*(lparam as *const RECT);
                SetWindowPos(
                    window,
                    null_mut(),
                    rect.left,
                    rect.top,
                    rect.right - rect.left,
                    rect.bottom - rect.top,
                    SWP_NOZORDER | SWP_NOACTIVATE,
                );
                panel.unwrap().layout();
            }
            // 小窗的关闭方式由浮窗自己的固定状态决定。
            WM_CLOSE if panel.is_some() => {}
            WM_CLOSE if window == app.bar => app.dismiss(window),
            WM_DESTROY if window == app.control => {
                PostQuitMessage(0);
            }
            _ => return DefWindowProcW(window, message, wparam, lparam),
        }
        0
    })
}

/// 未置顶的小窗：等过打开那一刻、又不是当前前台窗口，就收起。
/// 置顶时只认 Esc 与关闭按钮，失焦不关。
fn closes_on_focus_loss(pinned: bool, opened: Option<Instant>) -> bool {
    !pinned && opened.is_some_and(|at| at.elapsed() >= FOCUS_SETTLE)
}

/// 前台窗口是不是这一窗：它自己、它的根窗（WebView 的子窗），
/// 或者挂在它名下的弹出窗（下拉框、附件选择框这类）。
unsafe fn owns_window(root: HWND, foreground: HWND) -> bool {
    if foreground.is_null() {
        return false;
    }
    if foreground == root || GetAncestor(foreground, GA_ROOT) == root {
        return true;
    }
    let mut owner = GetWindow(foreground, GW_OWNER);
    while !owner.is_null() {
        if owner == root {
            return true;
        }
        owner = GetWindow(owner, GW_OWNER);
    }
    false
}

unsafe fn position(window: HWND, point: POINT, size: (i32, i32), topmost: bool, no_activate: bool) {
    let monitor = MonitorFromPoint(point, MONITOR_DEFAULTTONEAREST);
    let mut info = MONITORINFO {
        cbSize: size_of::<MONITORINFO>() as u32,
        ..zeroed()
    };
    if GetMonitorInfoW(monitor, &mut info) == 0 {
        return;
    }
    let area = info.rcWork;
    if MonitorFromWindow(window, MONITOR_DEFAULTTONEAREST) != monitor {
        SetWindowPos(
            window,
            null_mut(),
            point.x,
            point.y,
            0,
            0,
            SWP_NOSIZE | SWP_NOACTIVATE | SWP_NOZORDER,
        );
    }
    let dpi = GetDpiForWindow(window).max(96);
    let width = scaled(size.0, dpi).min(area.right - area.left);
    let height = scaled(size.1, dpi).min(area.bottom - area.top);
    let x = point.x.clamp(area.left, area.right - width);
    let y = if point.y + 8 + height <= area.bottom {
        (point.y + 8).max(area.top)
    } else {
        (point.y - height - 8).clamp(area.top, area.bottom - height)
    };
    let flags = SWP_SHOWWINDOW | if no_activate { SWP_NOACTIVATE } else { 0 };
    SetWindowPos(
        window,
        if topmost {
            HWND_TOPMOST
        } else {
            HWND_NOTOPMOST
        },
        x,
        y,
        width,
        height,
        flags,
    );
}

fn scaled(value: i32, dpi: u32) -> i32 {
    ui::scale(value, dpi)
}

/// 把主窗按所在显示器的 DPI 放大，并摆到工作区正中。
///
/// `GetDpiForSystem` 返回的是登录时的系统 DPI，在多屏且缩放不一致时不可靠，
/// 所以必须等窗口建出来、拿到它自己的 `GetDpiForWindow` 再换算。
unsafe fn place_process_window(window: HWND, size: (i32, i32)) {
    let dpi = GetDpiForWindow(window).max(96);
    let (width, height) = ui::fit(size, dpi);
    let monitor = MonitorFromWindow(window, MONITOR_DEFAULTTONEAREST);
    let mut info = MONITORINFO {
        cbSize: size_of::<MONITORINFO>() as u32,
        ..zeroed()
    };
    let (x, y) = if GetMonitorInfoW(monitor, &mut info) == 0 {
        (CW_USEDEFAULT, CW_USEDEFAULT)
    } else {
        ui::center(info.rcWork, (width, height))
    };
    SetWindowPos(
        window,
        null_mut(),
        x,
        y,
        width,
        height,
        SWP_NOZORDER | SWP_NOACTIVATE,
    );

}

unsafe fn create_window(
    ex: u32,
    class: PCWSTR,
    text: &str,
    style: u32,
    rect: [i32; 4],
    parent: HWND,
) -> std::io::Result<HWND> {
    let [x, y, width, height] = rect;
    let title = wide(text);
    let window = CreateWindowExW(
        ex,
        class,
        title.as_ptr(),
        style,
        x,
        y,
        width,
        height,
        parent,
        null_mut(),
        GetModuleHandleW(std::ptr::null()),
        std::ptr::null(),
    );
    if window.is_null() {
        Err(std::io::Error::last_os_error())
    } else {
        Ok(window)
    }
}

unsafe fn child(
    parent: HWND,
    class: PCWSTR,
    text: &str,
    id: u16,
    style: u32,
    rect: [i32; 4],
) -> std::io::Result<HWND> {
    let window = create_window(0, class, text, WS_CHILD | WS_VISIBLE | style, rect, parent)?;
    if id != 0 {
        SetWindowLongPtrW(window, GWLP_ID, id as isize);
    }
    use_ui_font(window);
    Ok(window)
}

/// 把某个控件单独设成指定字号，用于需要强调的地方（状态行、标题）。
unsafe fn set_font(window: HWND, points: i32) {
    let dressed = APP.with(|slot| {
        slot.get()
                .map(|app| app.painter.borrow().dress_control(window, points))
            .is_some()
    });
    if !dressed {
        use_ui_font(window);
    }
}

/// 控件建好后统一套主题字体。取不到画刷时退回系统默认字体，保证不至于没字。
unsafe fn use_ui_font(window: HWND) {
    let painted = APP.with(|slot| {
        slot.get()
            .map(|app| {
                    app.painter.borrow().dress_control(window, ui::metric::FONT_BODY);
            })
            .is_some()
    });
    if !painted {
        unsafe {
            SendMessageW(
                window,
                WM_SETFONT,
                GetStockObject(DEFAULT_GUI_FONT) as usize,
                1,
            );
        }
    }
}

unsafe fn set_text(window: HWND, text: &str) {
    SetWindowTextW(window, wide(text).as_ptr());
}

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16()
        .map(|unit| if unit == 0 { 0xfffd } else { unit })
        .chain(Some(0))
        .collect()
}

/// 按真实发送顺序回放「打开已有会话 → 发送（新 run 先出现无工作链的占位行）→ 多批增量」。
/// 顶层对账必须保住仍在流式更新的占位行、用户消息、旧回复；任何一批都不能退化成整段
/// innerHTML，更不能在重排时把 live 行重新挂载，否则思考区淡入、流式指示器和入场动画会
/// 从头播放。最后用与终态完全相同的 HTML 再推一次，不允许出现任何动画或节点替换。
#[cfg(test)]
mod streaming_transcript_tests {
    use super::*;

    #[test]
    #[ignore = "需要独立 WebView2 缓存和 Windows 消息循环"]
    fn webview2_streaming_preserves_live_transcript_nodes_and_animations() {
        use vault::{WorkItem, WorkState};
        let thinking = |value: &str| WorkItem::Thinking { text: value.to_owned() };
        let tool = |name: &str, state| WorkItem::Tool { name: name.to_owned(), state };
        let user_row = |run: &str, text: &str| {
            format!(
                r#"<div class="user-row" data-run="{run}"><div class="user-bubble">{text}</div></div>"#
            )
        };
        let old1_user = user_row("old1", "旧问题一");
        let old1 = full::reply_with_work(
            "旧回答一", &[thinking("旧回答的思考")], &[], "old1", None, None, true,
        );
        let old2_user = user_row("old2", "旧问题二");
        let old2 = full::reply_with_work("旧回答二", &[], &[], "old2", None, None, true);
        let older = format!("{old1_user}{old1}{old2_user}{old2}");
        let new_user = user_row("new", "新问题");
        let stream = |work: &[WorkItem], answer: &str, status: Option<&str>| {
            full::reply_with_work(answer, work, &[], "new", status, None, true)
        };
        let long_thinking = "先想第一步，再查证一下资料。";
        let answer1 = "第一段回答";
        let answer2 = "第一段回答，继续写下面的内容。";
        let answer3 = "第一段回答，继续写下面的内容。最后以**结论**收尾。";
        let pages = vec![
            older.clone(),
            format!("{older}{new_user}{}", stream(&[], "", Some("正在思考…"))),
            format!("{older}{new_user}{}", stream(&[thinking("先想第一步")], "", Some(""))),
            format!("{older}{new_user}{}", stream(&[thinking(long_thinking)], "", Some(""))),
            format!(
                "{older}{new_user}{}",
                stream(
                    &[thinking(long_thinking), tool("tavily_search", WorkState::Running)],
                    "",
                    Some("")
                )
            ),
            format!(
                "{older}{new_user}{}",
                stream(
                    &[thinking(long_thinking), tool("tavily_search", WorkState::Done)],
                    "",
                    Some("")
                )
            ),
            format!(
                "{older}{new_user}{}",
                stream(
                    &[
                        thinking(long_thinking),
                        tool("tavily_search", WorkState::Done),
                        tool("read", WorkState::Running)
                    ],
                    "",
                    Some("")
                )
            ),
            format!(
                "{older}{new_user}{}",
                stream(
                    &[
                        thinking(long_thinking),
                        tool("tavily_search", WorkState::Done),
                        tool("read", WorkState::Done)
                    ],
                    answer1,
                    Some("回答中…")
                )
            ),
            format!(
                "{older}{new_user}{}",
                stream(
                    &[
                        thinking(long_thinking),
                        tool("tavily_search", WorkState::Done),
                        tool("read", WorkState::Done)
                    ],
                    answer2,
                    Some("回答中…")
                )
            ),
            format!(
                "{older}{new_user}{}",
                stream(
                    &[
                        thinking(long_thinking),
                        tool("tavily_search", WorkState::Done),
                        tool("read", WorkState::Done)
                    ],
                    answer3,
                    None
                )
            ),
        ];
        let html = design::chat_page(&design::ChatPage {
            model_state: "{}",
            history: "",
            title: "历史会话",
            conversation: &older,
            hint: "",
        });
        let mut steps = vec![
            serde_json::json!({"n":"open","k":"conversation","h":pages[0]}),
            serde_json::json!({"n":"send","k":"conversation","h":pages[1]}),
        ];
        for (index, name) in ["d1", "d2", "d3", "d4", "d5", "d6", "d7", "d8"].iter().enumerate() {
            steps.push(serde_json::json!({"n":name,"k":"transcript","h":pages[index+2]}));
        }
        steps.push(serde_json::json!({"n":"replay","k":"transcript","h":pages[9]}));
        let probe = r#"(() => {
  try {
  const content=document.getElementById('content');
  if(!content||typeof window.setConversation!=='function'||typeof window.setTranscript!=='function'){ return 'not-ready'; }
  const steps=__STEPS__;
  const row='.assistant-row[data-run="new"] ';
  const pick=()=>{
    const q=s=>content.querySelector(s);
    return {
      oldUser:q('.user-row[data-run="old2"]'),
      oldPlain:q('.assistant-row[data-run="old2"]'),
      oldChain:q('.assistant-row[data-run="old1"]'),
      user:q('.user-row[data-run="new"]'),
      row:q(row.trim()),
      chain:q(row+'.work-chain'),
      thinking:q(row+'.work-thinking'),
      reasoning:q(row+'.reasoning-text'),
      tools:Array.from(content.querySelectorAll(row+'.work-chain .work-tool')),
      answer:q(row+'.answer-text'),
      progress:q(row+'.reply-progress'),
      stream:q(row+'.stream')
    };
  };
  const st=window.__streamCheck||(window.__streamCheck={next:0,wait:0,check:false,phase:'',events:[],removed:[],prev:null});
  if(!st.phase){
    content.addEventListener('animationstart',e=>{
      if(st.phase===''||st.phase==='open'||st.phase==='send'){ return; }
      const t=e.target;
      let cls='';
      if(typeof t.className==='string'){ cls=t.className.trim().split(/\s+/).filter(Boolean).join('.'); }
      st.events.push(st.phase+' '+e.animationName+' '+t.tagName.toLowerCase()+(cls?'.'+cls:''));
    });
    new MutationObserver(mutations=>{
      if(st.phase===''||st.phase==='open'||st.phase==='send'){ return; }
      mutations.forEach(m=>{
        if(m.type!=='childList'){ return; }
        m.removedNodes.forEach(node=>{ if(node.nodeType===1){ st.removed.push(node); } });
      });
    }).observe(content,{subtree:true,childList:true});
  }
  if(st.wait>0){ st.wait--; return 'waiting'; }
  if(st.check){
    st.check=false;
    const now=pick(), before=st.prev, events=st.events.slice(), removed=st.removed.slice();
    st.events.length=0; st.removed.length=0;
    if(before&&st.phase!=='open'&&st.phase!=='send'){
      const changed=[], moved=[];
      const transient=k=>k==='progress'||k==='stream';
      Object.keys(before).forEach(k=>{
        const a=before[k], b=now[k];
        if(Array.isArray(a)){
          a.forEach((item,index)=>{
            if(b[index]!==item){ changed.push(k+'#'+index); }
            if(removed.includes(item)){ moved.push(k+'#'+index); }
          });
        } else if(a&&!transient(k)){
          if(a!==b){ changed.push(k); }
          if(removed.includes(a)){ moved.push(k); }
        }
      });
      if(changed.length||moved.length){
        return JSON.stringify({failed:st.phase,changed,moved,events});
      }
    }
    st.prev=now;
    if(st.phase==='d8'){
      const done=now.tools.length===2&&now.tools.every(t=>t.classList.contains('tool-done'));
      const ok=done&&now.answer.textContent.includes('结论')&&now.progress===null;
      if(!ok){ return JSON.stringify({failed:'final',tools:now.tools.length,answer:now.answer.textContent}); }
    }
  }
  if(st.next>=steps.length){ return 'ok'; }
  const step=steps[st.next];
  st.phase=step.n;
  if(step.k==='conversation'){ window.setConversation('历史会话',step.h,'conv-1'); }
  else{ window.setTranscript(step.h); }
  st.next++;
  st.wait=4;
  st.check=true;
  return 'applied '+step.n;
  } catch(error) { return 'ERR:'+(error&&error.message)+' | '+String((error&&error.stack)||'').slice(0,400); }
})()"#
            .replace("__STEPS__", &serde_json::Value::Array(steps).to_string());
        unsafe {
            let window = create_window(
                WS_EX_TOOLWINDOW, w!("STATIC"), "AI Tool WebView2 test", WS_POPUP,
                [0, 0, 760, 760], null_mut(),
            ).expect("创建隐藏测试窗口");
            let view = build_view(window, &html, 760, 760, "full").expect("创建 WebView2");
            let deadline = Instant::now() + Duration::from_secs(40);
            let mut result = String::new();
            while Instant::now() < deadline {
                let (send, receive) = mpsc::channel();
                view.evaluate_script_with_callback(&probe, move |value| {
                    let _ = send.send(value);
                }).expect("读取实际 WebView2 DOM");
                let next_poll = Instant::now() + Duration::from_millis(90);
                while Instant::now() < next_poll {
                    let mut message: MSG = zeroed();
                    while PeekMessageW(&mut message, null_mut(), 0, 0, PM_REMOVE) != 0 {
                        TranslateMessage(&message);
                        DispatchMessageW(&message);
                    }
                    if let Ok(value) = receive.try_recv() {
                        result = value;
                        break;
                    }
                    std::thread::sleep(Duration::from_millis(5));
                }
                let inner = serde_json::from_str::<String>(&result).unwrap_or_else(|_| result.clone());
                if inner == "ok" || (!inner.is_empty() && inner != "waiting" && !inner.starts_with("applied ") && inner != "not-ready") {
                    break;
                }
            }
            drop(view);
            DestroyWindow(window);
            let inner = serde_json::from_str::<String>(&result).unwrap_or(result.clone());
            assert_eq!(inner, "ok", "流式增量重放了入场动画或替换了节点：{inner}");
        }
    }
}

#[cfg(test)]
mod turn_tests {
    use super::*;

    #[test]
    fn thinking_follows_the_session_and_full_window_special_turns_stay_off() {
        use vault::TurnMode::{Chat, Explain, Search, Translate};

        assert!(turn_thinking(true, None, Chat));
        assert!(!turn_thinking(true, Some(false), Chat));
        assert!(!turn_thinking(true, Some(true), Translate));
        assert!(!turn_thinking(true, Some(true), Explain));

        assert!(!turn_thinking(false, None, Chat));
        assert!(!turn_thinking(false, None, Search));
        assert!(turn_thinking(false, Some(true), Chat));
        assert!(turn_thinking(false, Some(true), Search));
    }

    #[test]
    fn user_message_keeps_typed_text_and_defaults_for_selection_entries() {
        assert_eq!(
            turn_input(chat::Ask::Translate, "一段原文", None).as_deref(),
            Some("翻译：一段原文")
        );
        assert_eq!(
            turn_input(chat::Ask::Search, "某个问题", None).as_deref(),
            Some("搜索：某个问题")
        );
        assert_eq!(
            turn_input(chat::Ask::Explain, "这句话", None).as_deref(),
            Some("解释：这句话")
        );
        assert_eq!(
            turn_input(chat::Ask::Translate, "一段原文", Some("翻译：一段原文")).as_deref(),
            Some("翻译：一段原文"),
            "自然语言回合照录用户原话"
        );
        assert_eq!(turn_input(chat::Ask::Chat, "你是谁", Some("你是谁")), None);
    }

    fn history_session() -> vault::Session {
        use vault::{Message, ReplyKind, Role, Run, RunPhase, TranslationDirection, Turn, TurnMode};
        let message = |role: Role, text: &str, run: &str, reply_kind| Message {
            role,
            text: text.to_owned(),
            at: 1_000,
            run_id: Some(run.to_owned()),
            reply_kind,
            reasoning: String::new(),
            work: Vec::new(),
        };
        vault::Session {
            schema: vault::SCHEMA,
            id: "0000000001-00".to_owned(),
            entry: vault::Entry::Quick,
            title: "在说什么".to_owned(),
            revision: 1,
            created_at: 1_000,
            updated_at: 2_000,
            tool_permission: None,
            model: None,
            run: Run {
                phase: RunPhase::Streaming,
                run_id: "3".to_owned(),
                reason: None,
                partial: String::new(),
                reasoning: String::new(),
                work: Vec::new(),
            },
            messages: vec![
                message(Role::User, "你是妈妈", "1", None),
                message(
                    Role::Assistant,
                    "Ты — мама.",
                    "1",
                    Some(ReplyKind::Translation(TranslationDirection {
                        source: "中文".into(),
                        target: "俄语".into(),
                    })),
                ),
                message(Role::User, "那我呢", "3", None),
            ],
            references: Vec::new(),
            attachments: Vec::new(),
            thinking: Some(true),
            turns: vec![
                Turn {
                    run_id: "1".into(),
                    mode: TurnMode::Translate,
                    thinking: false,
                    anchor: Some("你是妈妈".into()),
                    replaces_run_id: None,
                    input: Some("翻译：你是妈妈".into()),
                },
                Turn {
                    run_id: "3".into(),
                    mode: TurnMode::Chat,
                    thinking: true,
                    anchor: None,
                    replaces_run_id: None,
                    input: None,
                },
            ],
            context: Default::default(),
            written: 0,
        }
    }

    #[test]
    fn chat_history_uses_the_visible_user_message_not_the_translation_source() {
        let session = history_session();
        let turns = turns_of(&session);
        assert_eq!(turns[0], (true, "翻译：你是妈妈".to_owned()));
        assert_eq!(turns[1], (false, "Ты — мама.".to_owned()));
        let history = context_for_turn(chat::Ask::Chat, turns);
        assert_eq!(
            history,
            vec![
                (true, "翻译：你是妈妈".to_owned()),
                (false, "Ты — мама.".to_owned()),
            ],
            "当前问题不进历史，历史里也不能出现没有指令的「你是妈妈」"
        );

        // 旧数据没有 input：特殊回合按锚点补「翻译：xxx」，仍不会冒充用户的直接发言。
        let mut legacy = history_session();
        legacy.turns.retain(|turn| turn.run_id != "1");
        let turns = turns_of(&legacy);
        assert_eq!(turns[0], (true, "翻译：你是妈妈".to_owned()));
    }

    #[test]
    fn each_mode_gets_the_promised_share_of_history() {
        let turns = || {
            vec![
                (true, "第一问".to_owned()),
                (false, "第一答".to_owned()),
                (true, "第二问".to_owned()),
                (false, "第二答".to_owned()),
                (true, "第三问".to_owned()),
            ]
        };
        assert!(context_for_turn(chat::Ask::Translate, turns()).is_empty());
        assert!(context_for_turn(chat::Ask::Search, turns()).is_empty());
        assert_eq!(context_for_turn(chat::Ask::Chat, turns()).len(), 4);
        assert_eq!(
            context_for_turn(chat::Ask::Explain, turns()),
            vec![
                (true, "第二问".to_owned()),
                (false, "第二答".to_owned()),
            ]
        );
        // 没有成对的问答时，解释最多带最后一条。
        assert_eq!(
            context_for_turn(
                chat::Ask::Explain,
                vec![(true, "问".to_owned()), (false, "答".to_owned()), (true, "当前".to_owned())],
            ),
            vec![(true, "问".to_owned()), (false, "答".to_owned())]
        );
        assert_eq!(
            context_for_turn(chat::Ask::Explain, vec![(false, "孤立回答".to_owned())]),
            vec![(false, "孤立回答".to_owned())]
        );
    }
}

#[cfg(test)]
mod permission_tests {
    use super::*;

    #[test]
    fn permission_guard_and_targets_are_decided_by_id() {
        let binding = Binding { id: "a".to_owned(), view: "quick" };
        assert!(permission_locked("a", Some(&binding), true));
        assert!(!permission_locked("a", Some(&binding), false));
        assert!(!permission_locked("b", Some(&binding), true));
        assert!(!permission_locked("a", None, true));

        assert_eq!(
            permission_views("a", Some("a"), Some("a"), None),
            vec!["full", "quick"]
        );
        assert_eq!(
            permission_views("a", None, Some("b"), Some("a")),
            vec!["result"]
        );
        assert!(permission_views("a", Some("b"), None, None).is_empty());

        assert_eq!(permission_action(None, false), PermissionAction::Pending);
        assert_eq!(permission_action(Some("a"), true), PermissionAction::Reject);
        assert_eq!(permission_action(Some("a"), false), PermissionAction::Save);
    }

    #[test]
    fn pending_model_is_only_for_full_welcome_screen_until_session_created() {
        let mut pending: BTreeMap<&'static str, settings::ModelRef> = BTreeMap::new();
        let choice = settings::ModelRef {
            provider_id: "p-1".to_owned(),
            model_id: "m-1".to_owned(),
        };
        assert_eq!(pending_for("full", &pending), None);
        pending.insert("full", choice.clone());
        assert_eq!(pending_for("full", &pending), Some(choice.clone()));
        assert_eq!(pending_for("quick", &pending), None);
        assert_eq!(pending_for("result", &pending), None);
        pending.remove("full");
        assert_eq!(pending_for("full", &pending), None);
    }
}
