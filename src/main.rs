#![cfg_attr(not(test), windows_subsystem = "windows")]

mod audience;
mod chat;
mod clipboard;
mod design;
mod full;
mod ia2;
mod java_bridge;
mod java_worker;
mod live;
mod native_edit;
mod preferences;
mod process;
mod selection;
mod session;
mod tray;
mod settings;
mod theme;
mod ui;
mod render;
mod vault;

use selection::{Outcome, Report, Request, Selection};
use std::cell::{Cell, OnceCell, RefCell};
use std::mem::{size_of, zeroed};
use std::ptr::null_mut;
use std::sync::atomic::AtomicBool;
use std::sync::mpsc::{self, Receiver, SyncSender};
use std::sync::Arc;
use std::time::{Duration, Instant};
use theme::Theme;
use ui::Painter;
use windows_sys::core::{w, PCWSTR};
use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::Graphics::Gdi::*;
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::HiDpi::*;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::*;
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
const HOTKEY: i32 = 1;
/// 界面层搬运流式事件的定时器。和划词轮的 30 毫秒节拍分开，各管各的。
const STREAM_STEP: usize = 2;
const FLOAT_WINDOW_STYLE: u32 = if cfg!(feature = "inspectable-windows") {
    WS_EX_APPWINDOW
} else {
    WS_EX_TOOLWINDOW
};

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
}

struct Panel {
    window: HWND,
    /// 渲染层起不来时的纯文本兜底。
    body: HWND,
    /// 渲染层。起不来时为 None，正文退回 `body` 里的原生 `EDIT`。
    view: RefCell<Option<wry::WebView>>,
    pinned: Cell<bool>,
    size: Cell<(i32, i32)>,
    /// 这个小窗显示的是哪种内容（翻译/搜索/解释/快捷聊天）。
    kind: Cell<design::PanelKind>,
    /// 原文：小窗重画标题条和原文盒子时要用。
    source: RefCell<String>,
    /// 这段对话已经说过的轮次（HTML 与纯文本各一份），重开时垫在回答上面。
    history: RefCell<(String, String)>,
    /// 订阅表里的视图名："result" 或 "quick"。
    name: &'static str,
}

struct App {
    control: HWND,
    status: HWND,
    bar: HWND,
    /// 工具条的 WebView 只在这里持有：句柄丢给窗口后由它自己管生命周期，
    /// 但对象一释放页面就没了，所以要留着。
    #[allow(dead_code)]
    bar_view: RefCell<Option<wry::WebView>>,
    result: Panel,
    quick: Panel,
    /// 完整窗口：首次打开才建，关闭只隐藏。
    full: full::Full,
    /// 设置窗口：首次打开才建，关闭只隐藏。
    preferences: preferences::Preferences,
    sequence: Cell<u64>,
    press: Cell<Option<(MousePress, HWND)>>,
    previous_click: Cell<Option<MousePress>>,
    pending: Cell<Option<Probe>>,
    active: Cell<Option<Probe>>,
    selected: RefCell<Option<Selection>>,
    requests: SyncSender<Request>,
    reports: Receiver<Report>,
    painter: Painter,
    /// 启动时读到的配置；读不出来就为 None，点翻译时提示去建配置文件。
    settings: RefCell<Option<settings::Settings>>,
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
}

/// 面板当前展示的会话：来自哪个入口、会话 id、挂在哪个视图上。
#[derive(Clone)]
struct Binding {
    entry: vault::Entry,
    id: String,
    /// 视图名（`"result"` / `"quick"`）。两个小窗共用一个会话槽，
    /// 收尾时要先对上号，免得关甲窗把乙窗的会话关掉。
    view: &'static str,
}

fn main() {
    let mut arguments = std::env::args().skip(1);
    if arguments.next().as_deref() == Some(java_worker::COMMAND) {
        java_worker::run(arguments);
        return;
    }
    if let Err(error) = run() {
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

fn run() -> std::io::Result<()> {
    unsafe {
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        let instance = GetModuleHandleW(std::ptr::null());
        let painter = Painter::new(Theme::system())
            .ok_or_else(|| std::io::Error::other("无法创建界面画刷，可能 GDI 资源不足"))?;
        let class = WNDCLASSW {
            lpfnWndProc: Some(window_proc),
            hInstance: instance,
            lpszClassName: CLASS,
            hCursor: LoadCursorW(null_mut(), IDC_ARROW),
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

        let bar = create_window(
            FLOAT_WINDOW_STYLE | WS_EX_NOACTIVATE | WS_EX_TOPMOST,
            CLASS,
            "划词工具条",
            WS_POPUP,
            scaled_rect([0, 0, design::BAR_SIZE.0, design::BAR_SIZE.1], dpi),
            null_mut(),
        )?;
        // 无边框窗口，整块就是原型里那条浮条；圆角用窗口区域裁出来。
        let bar_dpi = GetDpiForWindow(bar).max(96);
        let bar_size = (
            scaled(design::BAR_SIZE.0, bar_dpi),
            scaled(design::BAR_SIZE.1, bar_dpi),
        );
        // 优先让 DWM 画圆角和阴影；老系统上它不生效，再退回自己裁区域。
        if !ui::float_window(bar) {
            let radius = scaled(22, bar_dpi);
            SetWindowRgn(
                bar,
                CreateRoundRectRgn(0, 0, bar_size.0 + 1, bar_size.1 + 1, radius, radius),
                1,
            );
        }
        let bar_view = build_view(
            bar,
            &design::toolbar_page(),
            bar_size.0,
            bar_size.1,
            "bar",
        );
        let result = Panel::create("result", "AI Tool", "", ES_READONLY as u32)?;
        let quick = Panel::create("quick", "快捷聊天", "", 0)?;

        APP.with(|slot| {
            let _ = slot.set(App {
                control,
                status,
                bar,
                bar_view: RefCell::new(bar_view),
                result,
                quick,
                full: full::Full::new(),
                preferences: preferences::Preferences::new(),
                sequence: Cell::new(0),
                press: Cell::new(None),
                previous_click: Cell::new(None),
                pending: Cell::new(None),
                active: Cell::new(None),
                selected: RefCell::new(None),
                requests,
                reports,
                painter,
                settings: RefCell::new(settings),
                live: RefCell::new(None),
                run: Cell::new(0),
                vault: RefCell::new(sessions),
                binding: RefCell::new(None),
                replacing: Cell::new(None),
                audience: RefCell::new(audience::Audience::new()),
            });
        });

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
        let hint = if RegisterHotKey(control, HOTKEY, MOD_CONTROL | MOD_NOREPEAT, VK_F1 as u32) != 0
        {
            "Ctrl+F1 打开快捷小窗。关闭控制窗退出。"
        } else if RegisterHotKey(
            control,
            HOTKEY,
            MOD_CONTROL | MOD_SHIFT | MOD_NOREPEAT,
            VK_F1 as u32,
        ) != 0
        {
            "Ctrl+F1 不可用。Ctrl+Shift+F1 打开快捷小窗。"
        } else {
            "热键不可用。可用此窗口按钮打开快捷小窗。"
        };
        set_text(instructions, hint);
        if SetTimer(control, 1, 30, None) == 0 {
            let _ = UnhookWindowsHookEx(hook);
            return Err(std::io::Error::last_os_error());
        }
        // 流式事件用单独的节拍搬运：30 毫秒一次，和划词轮互不影响。
        // 托盘图标挂不上不算致命：窗口还能用，只是退出得靠任务栏。
        if !tray::add(control) {
            selection::diagnostic("托盘图标挂不上，关闭窗口后只能用任务管理器退出");
        }
        if SetTimer(control, STREAM_STEP, 30, None) == 0 {
            let _ = UnhookWindowsHookEx(hook);
            return Err(std::io::Error::last_os_error());
        }
        // 打开主界面：控制窗只当消息泵，不显示。
        APP.with(|slot| {
            if let Some(app) = slot.get() {
                app.open_full();
            }
        });
        let mut message: MSG = zeroed();
        let mut result = GetMessageW(&mut message, null_mut(), 0, 0);
        while result > 0 {
            let escaped = message.message == WM_KEYDOWN
                && message.wParam == usize::from(VK_ESCAPE)
                && APP.with(|slot| slot.get().is_some_and(|app| app.escape(message.hwnd)));
            if !escaped {
                TranslateMessage(&message);
                DispatchMessageW(&message);
            }
            result = GetMessageW(&mut message, null_mut(), 0, 0);
        }
        let _ = UnhookWindowsHookEx(keyboard);
        let _ = UnhookWindowsHookEx(hook);
        if result < 0 {
            Err(std::io::Error::last_os_error())
        } else {
            Ok(())
        }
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
        *self.settings.borrow_mut() = Some(next);
    }

    /// 顶栏显示的模型名。
    fn model_name(&self) -> String {
        self.settings()
            .map(|settings| settings.model.trim().to_owned())
            .filter(|model| !model.is_empty())
            .unwrap_or_else(|| "未配置模型".to_owned())
    }

    /// 输入框下方的提示：没配密钥时说清楚，配好了就留空。
    fn compose_hint(&self) -> String {
        match self.settings() {
            Some(settings) if settings.is_configured() => String::new(),
            _ => "还没有配置密钥，点左下角「设置」填好再发。".to_owned(),
        }
    }

    /// 设置页测完端点回来了：把结果写回页面。
    unsafe fn report_probe(&self) {
        if let Some(result) = preferences::take_probe() {
            self.preferences.show_status(&result);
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
        self.press.set(Some((
            MousePress {
                point,
                target,
                time: EVENT_TIME.with(std::cell::Cell::get),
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
        selection::diagnostic(&format!(
            "手势 | drag={} previous={} stayed={} 间隔={}ms 位移=({},{})",
            is_drag(press.point, point),
            previous.is_some(),
            stayed_on_control,
            press.time.wrapping_sub(previous.map_or(press.time, |first| first.time)),
            point.x - press.point.x,
            point.y - press.point.y
        ));
        if !selects_text(
            press,
            point,
            previous.filter(|_| stayed_on_control),
            double_click,
        ) {
            if stayed_on_control {
                self.previous_click.set(Some(press));
            }
            return;
        }
        // 双击取词之后马上三击取段：把这次按下也留作「上一次点击」，
        // 第三次才会被认成同一串连击，而不是从头开始。
        self.previous_click.set(Some(press));
        set_text(self.status, "已检测到选区手势，正在读取…");
        self.pending.set(Some(Probe {
            request: Request {
                sequence: self.sequence.get(),
                x: point.x,
                y: point.y,
                source: source as usize,
                target: end_target as usize,
            },
            source,
            ready: Instant::now() + Duration::from_millis(70),
        }));
    }

    unsafe fn tick(&self) {
        while let Ok(report) = self.reports.try_recv() {
            let Some(active) = self.active.take() else {
                continue;
            };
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

    unsafe fn handle_report(&self, report: Report) {
        let elapsed = report.elapsed.as_millis();
        let status = match report.outcome {
            Outcome::Found(selection) => {
                let has_anchor = selection.anchor.is_some();
                let (x, y) = selection
                    .anchor
                    .unwrap_or((report.request.x, report.request.y));
                let count = selection.text.chars().count();
                let lines = selection.text.lines().count();
                let method = selection.method;
                self.selected.replace(Some(selection));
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
            Outcome::Unavailable => "UI Automation 不可用".to_owned(),
        };
        selection::diagnostic(&format!("读取 | {status}"));
        set_text(self.status, &format!("{status} · {}", report.window_class));
    }

    unsafe fn open_result(&self, id: u16) {
        let Some(selection) = self.selected.take() else {
            return;
        };
        let (ask, entry, kind) = match id {
            TRANSLATE => (
                chat::Ask::Translate,
                vault::Entry::Translate,
                design::PanelKind::Translate,
            ),
            SEARCH => (
                chat::Ask::Search,
                vault::Entry::Search,
                design::PanelKind::Search,
            ),
            _ => (
                chat::Ask::Explain,
                vault::Entry::Explain,
                design::PanelKind::Explain,
            ),
        };
        let mut rect = RECT::default();
        GetWindowRect(self.bar, &mut rect);
        ShowWindow(self.bar, SW_HIDE);
        self.result.set_content(kind, &selection.text);
        let html = self.panel_html(
            &self.result,
            kind,
            &selection.text,
            &render::placeholder(ask.placeholder()),
        );
        self.result.reload(&html);
        self.result.open(POINT {
            x: rect.left,
            y: rect.top - 8,
        });
        self.ask(ask, entry, "result", &selection.text);
    }

    /// 小窗整页的 HTML：标题、原文、正文与追问框都按当前内容来。
    fn panel_html(&self, panel: &Panel, kind: design::PanelKind, source: &str, answer: &str) -> String {
        let target = self
            .settings()
            .map(|settings| settings.language)
            .unwrap_or_else(|| "简体中文".to_owned());
        design::panel_page(&design::PanelPage {
            kind,
            source,
            target: &target,
            pinned: panel.pinned.get(),
            answer,
        })
    }

    /// 拿着划到的文本发起一次真实生成，边收边画。
    ///
    /// 面板已经先显示占位文案再启动请求，所以用户点下按钮就有反馈，
    /// 不用等第一个字出来。
    unsafe fn ask(&self, ask: chat::Ask, entry: vault::Entry, view: &'static str, text: &str) {
        self.start(ask, entry, view, text, None, false);
    }

    /// 从完整窗口接着问：续在点开的那个会话上，不走入口槽位。
    unsafe fn ask_in(&self, id: &str, entry: vault::Entry, text: &str) {
        self.start(chat::Ask::Chat, entry, "full", text, Some(id.to_owned()), false);
    }

    /// 换目标语言后重译：不新开会话消息，结果顶替上一版译文。
    unsafe fn retranslate(&self, view: &'static str, source: &str) {
        self.start(
            chat::Ask::Translate,
            vault::Entry::Translate,
            view,
            source,
            None,
            true,
        );
    }

    /// 两种发起方式的共同部分：`existing` 有值就续指定会话，没有就按入口槽位走。
    unsafe fn start(
        &self,
        ask: chat::Ask,
        entry: vault::Entry,
        view: &'static str,
        text: &str,
        existing: Option<String>,
        replace: bool,
    ) {
        let action = ask.verb();
        // 上一轮还在跑就先叫停，避免两轮增量串在一个面板里。
        if let Some(previous) = self.live.borrow().as_ref() {
            previous.cancel();
        }
        let Some(settings) = self.settings() else {
            self.finish_error(
                view,
                action,
                "读不到配置文件，先去 %APPDATA%\\AI Tool\\settings.json 填好端点与密钥。",
            );
            return;
        };
        if !settings.is_configured() {
            let path = settings::Settings::path();
            self.finish_error(
                view,
                action,
                &format!(
                    "还没有配置密钥。打开 {} 填入 api_key 再试。",
                    path.display()
                ),
            );
            return;
        }
        let id = self.run.get() + 1;
        self.run.set(id);
        // 重译时不写新消息：这一轮只是把上一版译文换掉。
        let session = if replace {
            let id = self
                .binding
                .borrow()
                .as_ref()
                .filter(|binding| binding.view == view)
                .map(|binding| binding.id.clone());
            self.replacing.set(id.clone());
            id
        } else {
            self.replacing.set(None);
            self.record_session(entry, view, &id.to_string(), text, existing.as_deref())
        };
        let history = if view == "full" || replace {
            Vec::new()
        } else {
            self.recall(session.as_deref())
        };
        if view == "full" {
            // 完整窗口画的是整段对话：装上新的用户消息与「正在思考…」，接着等增量。
            if let Some(session) = session {
                full::render_session(self, &session);
            }
        } else {
            let panel = self.view_panel(view);
            // 小窗是窄条：更早的翻译折成一行行，聊天式的气泡留给快捷聊天。
            let said = if panel.kind.get() == design::PanelKind::Quick {
                design::history_block(&history)
            } else {
                design::panel_history(&pairs_of(&history))
            };
            let said_plain = plain_turns(&history);
            panel.set_history(said.clone(), said_plain.clone());
            panel.show(
                &format!("{said}{}", render::placeholder(ask.placeholder())),
                &format!("{said_plain}{}", live::compose("", ask.placeholder(), None)),
            );
        }
        let (sender, receiver) = mpsc::channel();
        let stop = Arc::new(AtomicBool::new(false));
        let worker_stop = Arc::clone(&stop);
        let ready = settings.clone();
        let question = text.to_owned();
        std::thread::spawn(move || {
            let outcome = chat::run(&ready, ask, &question, &history, id, &sender, &worker_stop);
            let event = match outcome {
                Ok((answer, note)) => chat::Event::Done(id, answer, note),
                Err(reason) => chat::Event::Failed(id, reason),
            };
            // 接收端随面板一起没了就丢掉，不必报错。
            let _ = sender.send(event);
        });
        *self.live.borrow_mut() = Some(live::Live::start(id, ask, receiver, stop));
        // 这条流现在由发起的视图看着；完整窗口之后再追加自己的订阅。
        self.audience.borrow_mut().watch(view, id);
        self.pump();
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
                tray::remove(self.control);
                DestroyWindow(self.control);
            }
        }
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

    unsafe fn pump(&self) {
        let Some(step) = self.live.borrow_mut().as_mut().and_then(live::Live::absorb) else {
            return;
        };
        let running = self.live.borrow().as_ref().map(|live| live.id);
        match step {
            live::Step::Repaint => {
                let text = self.live.borrow().as_ref().map(live::Live::text);
                if let (Some(text), Some(run)) = (text, running) {
                    self.deliver(run, &text);
                }
            }
            live::Step::Done(text, note) => {
                if let Some(run) = running {
                    self.deliver(run, &live::compose(&text, "", note.as_deref()));
                }
                set_text(self.status, "生成完成");
                self.mark_done(&text);
                self.settle_full();
            }
            live::Step::Failed(reason) => {
                if let Some(run) = running {
                    self.deliver(run, &live::compose("", "", Some(&reason)));
                }
                set_text(self.status, "生成失败");
                self.replacing.set(None);
                self.mark_failed(&reason);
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
            self.audience.borrow_mut().release_all(run);
            *self.live.borrow_mut() = None;
        }
    }

    /// 把一段正文推给正在看这条流的所有视图。
    ///
    /// 视图此刻还是原生 `EDIT`，所以按名字查到控件再 `set_text`；
    /// 换成 WebView 之后这里换成「把 HTML 丢给对应画面」，调用点不动。
    /// 小窗画的是「历史 + 当前回答」，重开时也能看到之前说过什么。
    unsafe fn emit(&self, view: &'static str, text: &str) {
        let panel = self.view_panel(view);
        let (said, said_plain) = panel.history();
        panel.show(
            &format!("{said}{}", render::markdown(text)),
            &format!("{said_plain}{text}"),
        );
    }

    unsafe fn deliver(&self, run: u64, text: &str) {
        let views = self.audience.borrow().listening(run);
        for view in views {
            match view {
                "result" => self.emit("result", text),
                "quick" => self.emit("quick", text),
                "full" => full::deliver(self, run, text),
                other => {
                    // 订阅了一个还不存在的视图说明接线漏了，写进诊断文件而不是静默。
                    selection::diagnostic(&format!("订阅的视图没有出口（{other}）"));
                }
            }
        }
    }

    /// 把这次动作落到会话里：上一轮先收尾，再按 180 秒窗口续用或新建。
    /// 本轮 `run_id` 随建会话一起登记，顺序由 `session::begin` 保证。
    /// 失败原因写进诊断文件，release 版没有 stderr 可看。
    unsafe fn record_session(
        &self,
        entry: vault::Entry,
        view: &'static str,
        run_id: &str,
        text: &str,
        existing: Option<&str>,
    ) -> Option<String> {
        let mut slot = self.vault.borrow_mut();
        let Some(store) = slot.as_mut() else {
            return None;
        };
        let at = vault::now_millis();
        if let Some(previous) = self.binding.borrow_mut().take() {
            if let Err(error) = session::cancel(store, &previous.id, at) {
                selection::diagnostic(&format!("收尾上一轮会话失败（{}）：{error}", previous.id));
            }
        }
        let resumed = match existing {
            Some(id) => session::continue_with(store, id, run_id, text, at),
            None => session::begin(store, entry, text, run_id, at).map(Some),
        };
        match resumed {
            Ok(Some(session)) => {
                let id = session.id.clone();
                *self.binding.borrow_mut() = Some(Binding {
                    entry: session.entry,
                    id: id.clone(),
                    view,
                });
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
            let (said, said_plain) = panel.history();
            panel.show(
                &format!("{said}{}", render::placeholder(reason)),
                &format!("{said_plain}{}", live::compose("", "", Some(reason))),
            );
        }
        set_text(self.status, "生成失败");
    }

    unsafe fn open_quick(&self) {
        let kind = design::PanelKind::Quick;
        self.quick.set_content(kind, "");
        // 三分钟内重开就接着上次那段对话，超时 `resume` 返回空。
        let previous = self
            .vault
            .borrow()
            .as_ref()
            .and_then(|vault| vault.resume(vault::Entry::Quick, vault::now_millis()).ok().flatten())
            .map(|session| turns_of(&session))
            .unwrap_or_default();
        let said = if previous.is_empty() {
            String::new()
        } else {
            let html = design::history_block(&previous);
            self.quick
                .set_history(html.clone(), plain_turns(&previous));
            html
        };
        let answer = if self
            .settings()
            .is_some_and(|settings| settings.is_configured())
        {
            "<p class=\"sub\">问点什么：Enter 发送，Shift + Enter 换行。</p>".to_owned()
        } else {
            render::placeholder("还没有配置密钥，点侧栏「设置」填好再发。")
        };
        let answer = format!("{said}{answer}");
        let html = self.panel_html(&self.quick, kind, "", &answer);
        self.quick.reload(&html);
        if IsWindowVisible(self.quick.window) != 0 {
            let _ = SetForegroundWindow(self.quick.window);
            if let Some(view) = self.quick.view.borrow().as_ref() {
                let _ = view.evaluate_script(&render::focus_script("draft"));
            }
        } else {
            let mut point = POINT::default();
            GetCursorPos(&mut point);
            self.quick.open(point);
        }
    }

    /// 按会话 id 取回已经说过的轮次；刚追加的那条用户消息不算历史。
    fn recall(&self, id: Option<&str>) -> Vec<(bool, String)> {
        let Some(id) = id else {
            return Vec::new();
        };
        let session = self
            .vault
            .borrow()
            .as_ref()
            .and_then(|vault| vault.load(id).ok().flatten());
        let Some(session) = session else {
            return Vec::new();
        };
        let mut turns = turns_of(&session);
        if matches!(turns.last(), Some((true, _))) {
            turns.pop();
        }
        turns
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
                let (ask, entry) = if view == "quick" {
                    (chat::Ask::Chat, vault::Entry::Quick)
                } else {
                    match panel.kind.get() {
                        design::PanelKind::Translate => {
                            (chat::Ask::Translate, vault::Entry::Translate)
                        }
                        design::PanelKind::Search => (chat::Ask::Search, vault::Entry::Search),
                        design::PanelKind::Explain => (chat::Ask::Explain, vault::Entry::Explain),
                        design::PanelKind::Quick => (chat::Ask::Chat, vault::Entry::Quick),
                    }
                };
                self.ask(ask, entry, view, text);
            }
            Some("pin") => panel.toggle_pin(),
            Some("close") => self.hide(panel.window),
            Some("continue") => {
                // 这里还在 WebView2 的回调里，建窗口要挪回消息循环。
                let binding = self.binding.borrow().clone();
                match binding.filter(|binding| binding.view == view) {
                    Some(binding) => self.defer_session(&binding.id),
                    None => self.defer_full(),
                }
            }
            Some("drag") => {
                ReleaseCapture();
                SendMessageW(panel.window, WM_NCLBUTTONDOWN, HTCAPTION as WPARAM, 0);
            }
            Some("target") => {
                let Some(language) = message["value"].as_str() else {
                    return;
                };
                self.set_language(language);
                // 换了目标语言就重译这一段：旧译文从界面上撤掉，只显示新语言。
                if panel.kind.get() == design::PanelKind::Translate {
                    let source = panel.source.borrow().clone();
                    if !source.trim().is_empty() {
                        self.retranslate(view, &source);
                    }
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
            Some("attach") => {
                selection::diagnostic("小窗的附件按钮还没有接入");
            }
            Some("search-toggle") => {
                selection::diagnostic("小窗的搜索开关还没有接入联网检索");
            }
            other => {
                selection::diagnostic(&format!("小窗发来一条看不懂的消息，已忽略（{other:?}）"));
            }
        }
    }

    /// 翻译浮窗里换目标语言：写回配置，下次翻译按新语言来。
    fn set_language(&self, language: &str) {
        let Some(mut settings) = self.settings() else {
            return;
        };
        if settings.language == language {
            return;
        }
        settings.language = language.to_owned();
        match settings.save_to(&settings::Settings::path()) {
            Ok(()) => self.set_settings(settings),
            Err(error) => selection::diagnostic(&format!("保存目标语言失败：{error}")),
        }
    }


    unsafe fn panel(&self, window: HWND) -> Option<&Panel> {
        [&self.result, &self.quick]
            .into_iter()
            .find(|panel| panel.window == window)
    }

    /// 生成成功：答复进会话，会话保持打开，槽位等关闭时才写。
    /// 收尾后按会话文件重画完整窗口：流式光标要撤掉，正文以落盘为准。
    unsafe fn settle_full(&self) {
        let binding = self.binding.borrow().clone();
        if let Some(binding) = binding.filter(|binding| binding.view == "full") {
            full::render_session(self, &binding.id);
        }
    }

    unsafe fn mark_done(&self, answer: &str) {
        let Some(binding) = self.binding.borrow().clone() else {
            return;
        };
        let replacing = self.replacing.take().filter(|id| *id == binding.id);
        let mut slot = self.vault.borrow_mut();
        let Some(store) = slot.as_mut() else {
            return;
        };
        let at = vault::now_millis();
        let outcome = match replacing {
            // 换目标语言重译：上一版译文直接改写，历史里不会留下同一段的两种译文。
            Some(id) => session::replace_last_answer(store, &id, &self.run.get().to_string(), answer, at)
                .and_then(|()| {
                    store
                        .finish_run(&id, vault::RunPhase::Completed, None, at)
                        .map(|_| ())
                }),
            None => session::complete(store, &binding.id, answer, at),
        };
        if let Err(error) = outcome {
            selection::diagnostic(&format!("写入答复失败（{}）：{error}", binding.id));
        }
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

    /// 收起一个窗口。两个小窗共用一个会话槽，先对上是哪个视图的会话再收尾，
    /// 免得关甲窗把乙窗的会话关掉。收尾时会取消在跑的生成再写槽位。
    unsafe fn hide(&self, window: HWND) {
        ShowWindow(window, SW_HIDE);
        if window == self.full.window() {
            // 完整窗口关闭只隐藏：会话留着，下次打开还在原处。
            return;
        }
        let view = if window == self.result.window {
            "result"
        } else if window == self.quick.window {
            "quick"
        } else {
            return;
        };
        let Some(binding) = self.binding.borrow().clone() else {
            return;
        };
        if binding.view != view {
            return;
        }
        self.binding.borrow_mut().take();
        let running = self.live.borrow().as_ref().map(|live| live.id);
        if let Some(live) = self.live.borrow().as_ref() {
            live.cancel();
        }
        if let Some(run) = running {
            self.audience.borrow_mut().release_all(run);
        }
        *self.live.borrow_mut() = None;
        let mut slot = self.vault.borrow_mut();
        let Some(store) = slot.as_mut() else {
            return;
        };
        // close 内部会先把仍在生成的记为 Cancelled，再写槽。
        if let Err(error) = session::close(store, binding.entry, &binding.id, vault::now_millis()) {
            selection::diagnostic(&format!("登记会话槽位失败（{}）：{error}", binding.id));
        }
    }

    unsafe fn escape(&self, window: HWND) -> bool {
        let root = GetAncestor(window, GA_ROOT);
        if let Some(panel) = self.panel(root) {
            self.hide(panel.window);
            true
        } else {
            false
        }
    }

    /// 有没有需要 Esc 收起的东西。
    unsafe fn dismissable(&self) -> bool {
        if !self.bar.is_null() && unsafe { IsWindowVisible(self.bar) } != 0 {
            return true;
        }
        [self.result.window, self.quick.window]
            .into_iter()
            .any(|window| unsafe { IsWindowVisible(window) } != 0)
    }

    /// Esc：先收浮条，再关小窗。
    unsafe fn dismiss(&self) {
        if !self.bar.is_null() && unsafe { IsWindowVisible(self.bar) } != 0 {
            unsafe { ShowWindow(self.bar, SW_HIDE) };
        }
        for window in [self.result.window, self.quick.window] {
            if unsafe { IsWindowVisible(window) } != 0 {
                unsafe { self.hide(window) };
            }
        }
    }
}

/// 在已有窗口里建一个子 WebView。
///
/// wry 要的是 `HasWindowHandle`，而主程序手里只有一个裸 `HWND`，
/// 所以借一个 `WindowHandle` 传进去；生命周期只覆盖 build 那一瞬。
unsafe fn build_view(
    window: HWND,
    html: &str,
    width: i32,
    height: i32,
    view: &'static str,
) -> Option<wry::WebView> {
    let raw = raw_window_handle::Win32WindowHandle::new(std::num::NonZeroIsize::new(
        window as isize,
    )?);
    let handle = raw_window_handle::WindowHandle::borrow_raw(
        raw_window_handle::RawWindowHandle::Win32(raw),
    );
    wry::WebViewBuilder::new()
        .with_html(html)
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
        .build_as_child(&handle)
        .map_err(|error| {
            selection::diagnostic(&format!("{view} 视图建不出来：{error}"));
        })
        .ok()
}

impl Panel {
    unsafe fn create(
        name: &'static str,
        title: &str,
        text: &str,
        edit_style: u32,
    ) -> std::io::Result<Self> {
        // 无边框：标题条画在页面里，拖动也由页面发消息来做。
        let window = create_window(
            FLOAT_WINDOW_STYLE,
            CLASS,
            title,
            WS_POPUP,
            {
                let dpi = GetDpiForSystem().max(96);
                let (width, height) = ui::fit(design::PANEL_SIZE, dpi);
                [0, 0, width, height]
            },
            null_mut(),
        )?;
        let mut client = RECT::default();
        GetClientRect(window, &mut client);
        let body = create_window(
            WS_EX_CLIENTEDGE,
            w!("EDIT"),
            text,
            WS_CHILD
                | WS_VISIBLE
                | WS_TABSTOP
                | WS_VSCROLL
                | ES_MULTILINE as u32
                | ES_AUTOVSCROLL as u32
                | ES_WANTRETURN as u32
                | edit_style,
            [0, 0, client.right.max(1), client.bottom.max(1)],
            window,
        )?;
        use_ui_font(body);
        // 正文一开始就藏起来：渲染层能起就它铺满，起不来再把 EDIT 露出来。
        ShowWindow(body, SW_HIDE);
        // 建窗时 APP 还没装好，圆角/阴影直接交给 DWM；它不生效时记一笔，
        // 页面里还有描边和圆角兜底，至少不是一块糊在桌面上的白板。
        if !ui::float_window(window) {
            selection::diagnostic("DWM 不接受窗口圆角，小窗退回直角");
            ui::round_window(window);
        }
        App::with(|app| app.painter.apply_title_bar(window));
        Ok(Self {
            window,
            body,
            view: RefCell::new(None),
            pinned: Cell::new(false),
            size: Cell::new(design::PANEL_SIZE),
            kind: Cell::new(design::PanelKind::Quick),
            source: RefCell::new(String::new()),
            history: RefCell::new((String::new(), String::new())),
            name,
        })
    }

    /// 挂上 WebView 渲染层。失败就露出原生 `EDIT` 当兜底，不挡窗口。
    unsafe fn attach(&self, html: &str) -> bool {
        if self.view.borrow().is_some() {
            return true;
        }
        let mut client = RECT::default();
        GetClientRect(self.window, &mut client);
        let Some(render) = build_view(self.window, html, client.right, client.bottom, self.name)
        else {
            selection::diagnostic("小窗的 WebView 起不来，退回纯文本正文");
            ShowWindow(self.body, SW_SHOW);
            return false;
        };
        *self.view.borrow_mut() = Some(render);
        ShowWindow(self.body, SW_HIDE);
        self.layout();
        true
    }

    /// 换一整页：丢掉旧渲染层再建，省得逐字段对齐。
    unsafe fn reload(&self, html: &str) -> bool {
        *self.view.borrow_mut() = None;
        self.attach(html)
    }

    /// 把正文换掉：有渲染层就走 HTML，没有就退回纯文本。
    unsafe fn show(&self, html: &str, plain: &str) {
        if let Some(view) = self.view.borrow().as_ref() {
            let _ = view.evaluate_script(&render::update_script(html));
            return;
        }
        set_text(self.body, plain);
    }

    /// 把渲染层的客户区尺寸对齐到当前窗口。
    unsafe fn fit_view(&self) {
        let slot = self.view.borrow();
        let Some(view) = slot.as_ref() else {
            return;
        };
        let mut client = RECT::default();
        GetClientRect(self.window, &mut client);
        let _ = view.set_bounds(wry::Rect {
            position: wry::dpi::Position::Physical(wry::dpi::PhysicalPosition::new(0, 0)),
            size: wry::dpi::Size::Physical(wry::dpi::PhysicalSize::new(
                client.right.max(1) as u32,
                client.bottom.max(1) as u32,
            )),
        });
    }

    unsafe fn open(&self, point: POINT) {
        position(
            self.window,
            point,
            self.size.get(),
            self.pinned.get(),
            false,
        );
        let _ = SetForegroundWindow(self.window);
        // 输入框在页面里，原生 `SetFocus` 够不着，得让页面自己聚焦。
        match self.view.borrow().as_ref() {
            Some(view) => {
                let _ = view.evaluate_script(&render::focus_script("draft"));
            }
            None => {
                SetFocus(self.body);
            }
        }
    }

    unsafe fn layout(&self) {
        let mut client = RECT::default();
        GetClientRect(self.window, &mut client);
        MoveWindow(
            self.body,
            0,
            0,
            client.right.max(1),
            client.bottom.max(1),
            1,
        );
        self.fit_view();
    }

    unsafe fn toggle_pin(&self) {
        let pinned = !self.pinned.get();
        self.pinned.set(pinned);
        if let Some(view) = self.view.borrow().as_ref() {
            let _ = view.evaluate_script(&format!(
                "window.setPinned && window.setPinned({pinned});"
            ));
        }
        SetWindowPos(
            self.window,
            if pinned { HWND_TOPMOST } else { HWND_NOTOPMOST },
            0,
            0,
            0,
            0,
            SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
        );
    }

    /// 记下这一窗显示的是什么内容与哪段原文，重画时要用。
    fn set_content(&self, kind: design::PanelKind, source: &str) {
        self.kind.set(kind);
        *self.source.borrow_mut() = source.to_owned();
    }

    /// 记下已经说过的轮次；渲染当前回答时垫在它前面。
    fn set_history(&self, html: String, plain: String) {
        *self.history.borrow_mut() = (html, plain);
    }

    fn history(&self) -> (String, String) {
        self.history.borrow().clone()
    }
}

/// 会话里的用户/助手轮次；系统提示与通知不参与小窗的历史。
fn turns_of(session: &vault::Session) -> Vec<(bool, String)> {
    session
        .messages
        .iter()
        .filter_map(|message| match message.role {
            vault::Role::User => Some((true, message.text.clone())),
            vault::Role::Assistant => Some((false, message.text.clone())),
            _ => None,
        })
        .collect()
}

/// 把「用户/助手」轮次配成一段段问答，给面板折行显示用。
fn pairs_of(turns: &[(bool, String)]) -> Vec<(String, String)> {
    let mut pairs = Vec::new();
    let mut pending: Option<String> = None;
    for (from_user, text) in turns {
        if *from_user {
            pending = Some(text.clone());
        } else if let Some(source) = pending.take() {
            pairs.push((source, text.clone()));
        }
    }
    pairs
}

/// 纯文本兜底：渲染层起不来时，`EDIT` 里也看得出之前说过什么。
fn plain_turns(turns: &[(bool, String)]) -> String {
    let mut text = String::new();
    for (from_user, line) in turns {
        text.push_str(if *from_user { "用户：" } else { "助手：" });
        text.push_str(line);
        text.push('\n');
    }
    text
}

unsafe extern "system" fn mouse_hook(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if code == HC_ACTION as i32 && matches!(wparam as u32, WM_LBUTTONDOWN | WM_LBUTTONUP) {
        let event = *(lparam as *const MSLLHOOKSTRUCT);
        let point = event.pt;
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
    CallNextHookEx(null_mut(), code, wparam, lparam)
}
/// Esc 全局收起：小窗是悬浮窗，焦点常在别的程序上，页面和消息循环都收不住。
unsafe extern "system" fn keyboard_hook(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if code == HC_ACTION as i32 && wparam as u32 == WM_KEYDOWN {
        let event = unsafe { &*(lparam as *const KBDLLHOOKSTRUCT) };
        if event.vkCode == u32::from(VK_ESCAPE) {
            let wanted = APP.with(|slot| {
                slot.get().is_some_and(|app| unsafe { app.dismissable() })
            });
            if wanted {
                APP.with(|slot| {
                    if let Some(app) = slot.get() {
                        let _ = unsafe { PostMessageW(app.control, DISMISS, 0, 0) };
                    }
                });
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
        let low = wparam as u16;
        let panel = app.panel(window);
        match message {
            MOUSE_DOWN => app.mouse_down(POINT {
                x: wparam as i32,
                y: lparam as i32,
            }),
            MOUSE_UP => app.mouse_up(POINT {
                x: wparam as i32,
                y: lparam as i32,
            }),
            WM_ERASEBKGND => {
                return app.painter.erase_background(window) as LRESULT;
            }
            WM_CTLCOLORSTATIC | WM_CTLCOLOREDIT => {
                let surface = if message == WM_CTLCOLOREDIT {
                    ui::Surface::Card
                } else {
                    ui::Surface::Bare
                };
                // WM_CTLCOLOR* 的 lparam 才是要上色的子控件；只有状态行用弱化色，
                // 说明文字要保持正文色，否则浅紫底上的灰字对比度不够。
                let target = lparam as HWND;
                let muted = target == app.status;
                let brush = app.painter.control_colors(wparam as HDC, surface, muted);
                return brush as LRESULT;
            }
            WM_CLOSE if window == app.control => {
                // 主窗口关闭只隐藏；真正退出走托盘菜单。
                ShowWindow(window, SW_HIDE);
            }
            WM_CLOSE if window == app.full.window() => {
                // 完整窗口关闭也只隐藏，会话内容留着。
                ShowWindow(window, SW_HIDE);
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
            DEFERRED if window == app.control => {
                let action = PENDING.with(|slot| slot.borrow_mut().take());
                match action {
                    Some(Deferred::Full) => app.open_full(),
                    Some(Deferred::FullSession(id)) => {
                        app.open_full();
                        full::render_session(app, &id);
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
            tray::MESSAGE if window == app.control => match wparam as u32 {
                WM_RBUTTONUP | WM_LBUTTONUP => {
                    if let Some(command) = tray::popup(app.control) {
                        app.command(command);
                    }
                }
                _ => return DefWindowProcW(window, message, wparam, lparam),
            },
            WM_TIMER if window == app.control && wparam == 1 => app.tick(),
            WM_TIMER if window == app.control && wparam == STREAM_STEP => app.pump(),
            WM_HOTKEY if window == app.control && wparam == HOTKEY as usize => app.open_quick(),
            BAR_ACTION if window == app.control => match wparam {
                BAR_TRANSLATE => app.open_result(TRANSLATE),
                BAR_SEARCH => app.open_result(SEARCH),
                BAR_EXPLAIN => app.open_result(EXPLAIN),
                _ => {
                    ShowWindow(app.bar, SW_HIDE);
                }
            },
            DISMISS if window == app.control => app.dismiss(),
            WM_COMMAND if lparam != 0 => match low {
                TRANSLATE | SEARCH | EXPLAIN => app.open_result(low),
                PIN => {
                    if let Some(panel) = panel {
                        panel.toggle_pin();
                    }
                }
                QUICK => app.open_quick(),
                EXIT => {
                    // 先撤图标再销毁窗口，否则任务栏会留一个点不动的图标。
                    tray::remove(app.control);
                    DestroyWindow(app.control);
                }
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
            WM_ACTIVATE
                if low == WA_INACTIVE as u16 && panel.is_some_and(|panel| !panel.pinned.get()) =>
            {
                app.hide(window);
            }
            WM_CLOSE if panel.is_some() || window == app.bar => {
                if window == app.bar {
                    ShowWindow(window, SW_HIDE);
                } else {
                    app.hide(window);
                }
            }
            WM_DESTROY if window == app.control => {
                PostQuitMessage(0);
            }
            _ => return DefWindowProcW(window, message, wparam, lparam),
        }
        0
    })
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

/// 把按 96 DPI 设计的逻辑矩形换算成当前 DPI 的物理矩形。
fn scaled_rect(rect: [i32; 4], dpi: u32) -> [i32; 4] {
    let [x, y, width, height] = rect;
    [
        scaled(x, dpi),
        scaled(y, dpi),
        scaled(width, dpi),
        scaled(height, dpi),
    ]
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
            .map(|app| app.painter.dress_control(window, points))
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
                app.painter.dress_control(window, ui::metric::FONT_BODY);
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
