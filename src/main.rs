#![cfg_attr(not(test), windows_subsystem = "windows")]

mod clipboard;
mod ia2;
mod java_bridge;
mod java_worker;
mod native_edit;
mod process;
mod selection;
mod vault;

use selection::{Outcome, Report, Request, Selection};
use std::cell::{Cell, OnceCell, RefCell};
use std::mem::{size_of, zeroed};
use std::ptr::null_mut;
use std::sync::mpsc::{self, Receiver, SyncSender};
use std::time::{Duration, Instant};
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
const TRANSLATE: u16 = 101;
const SEARCH: u16 = 102;
const EXPLAIN: u16 = 103;
const PIN: u16 = 104;
const QUICK: u16 = 105;
const EXIT: u16 = 106;
const HOTKEY: i32 = 1;
const FLOAT_WINDOW_STYLE: u32 = if cfg!(feature = "inspectable-windows") {
    WS_EX_APPWINDOW
} else {
    WS_EX_TOOLWINDOW
};

thread_local! {
    static APP: OnceCell<App> = const { OnceCell::new() };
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
    pin_button: HWND,
    body: HWND,
    pinned: Cell<bool>,
    size: Cell<(i32, i32)>,
}

struct App {
    control: HWND,
    status: HWND,
    bar: HWND,
    buttons: [HWND; 3],
    result: Panel,
    quick: Panel,
    sequence: Cell<u64>,
    press: Cell<Option<(MousePress, HWND)>>,
    previous_click: Cell<Option<MousePress>>,
    pending: Cell<Option<Probe>>,
    active: Cell<Option<Probe>>,
    selected: RefCell<Option<Selection>>,
    requests: SyncSender<Request>,
    reports: Receiver<Report>,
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
        let class = WNDCLASSW {
            lpfnWndProc: Some(window_proc),
            hInstance: instance,
            lpszClassName: CLASS,
            hCursor: LoadCursorW(null_mut(), IDC_ARROW),
            hbrBackground: (COLOR_WINDOW + 1) as HBRUSH,
            ..zeroed()
        };
        if RegisterClassW(&class) == 0 {
            return Err(std::io::Error::last_os_error());
        }

        let (requests, worker_requests) = mpsc::sync_channel(1);
        let (worker_reports, reports) = mpsc::channel();
        let control = create_window(
            0,
            CLASS,
            "AI Tool 划词原型",
            WS_OVERLAPPEDWINDOW,
            [CW_USEDEFAULT, CW_USEDEFAULT, 540, 245],
            null_mut(),
        )?;
        let clipboard_owner = control as usize;
        std::thread::spawn(move || {
            selection::run(worker_requests, worker_reports, clipboard_owner)
        });
        child(
            control,
            w!("STATIC"),
            "到其他应用拖选或双击一段测试文字。",
            0,
            0,
            [16, 18, 470, 26],
        )?;
        let instructions = child(
            control,
            w!("STATIC"),
            "关闭此控制窗退出原型。",
            0,
            0,
            [16, 48, 470, 26],
        )?;
        let status = child(control, w!("STATIC"), "等待划词", 0, 0, [16, 83, 475, 42])?;
        child(
            control,
            w!("BUTTON"),
            "打开快捷小窗",
            QUICK,
            0,
            [16, 133, 130, 32],
        )?;
        child(control, w!("BUTTON"), "退出", EXIT, 0, [158, 133, 90, 32])?;

        let bar = create_window(
            FLOAT_WINDOW_STYLE | WS_EX_NOACTIVATE | WS_EX_TOPMOST,
            CLASS,
            "划词工具条",
            WS_POPUP | WS_BORDER,
            [0, 0, 244, 46],
            null_mut(),
        )?;
        let buttons = [
            child(bar, w!("BUTTON"), "翻译", TRANSLATE, 0, [6, 5, 73, 31])?,
            child(bar, w!("BUTTON"), "搜索", SEARCH, 0, [85, 5, 73, 31])?,
            child(bar, w!("BUTTON"), "解释", EXPLAIN, 0, [164, 5, 73, 31])?,
        ];
        let result = Panel::create("划词结果", "", ES_READONLY as u32)?;
        let quick = Panel::create("快捷聊天", "在此输入草稿。", 0)?;

        APP.with(|slot| {
            let _ = slot.set(App {
                control,
                status,
                bar,
                buttons,
                result,
                quick,
                sequence: Cell::new(0),
                press: Cell::new(None),
                previous_click: Cell::new(None),
                pending: Cell::new(None),
                active: Cell::new(None),
                selected: RefCell::new(None),
                requests,
                reports,
            });
        });

        let hook = SetWindowsHookExW(WH_MOUSE_LL, Some(mouse_hook), instance, 0);
        if hook.is_null() {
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
        ShowWindow(control, SW_SHOW);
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
        let _ = UnhookWindowsHookEx(hook);
        if result < 0 {
            Err(std::io::Error::last_os_error())
        } else {
            Ok(())
        }
    }
}

impl App {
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
                time: GetMessageTime() as u32,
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
                position(self.bar, POINT { x, y }, (244, 44), true, true);
                let dpi = GetDpiForWindow(self.bar).max(96);
                for (index, button) in self.buttons.iter().enumerate() {
                    MoveWindow(
                        *button,
                        scaled(6 + index as i32 * 79, dpi),
                        scaled(5, dpi),
                        scaled(73, dpi),
                        scaled(31, dpi),
                        1,
                    );
                }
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
        set_text(self.status, &format!("{status} · {}", report.window_class));
    }

    unsafe fn open_result(&self, id: u16) {
        let Some(selection) = self.selected.take() else {
            return;
        };
        let action = match id {
            TRANSLATE => "翻译",
            SEARCH => "搜索",
            _ => "解释",
        };
        let mut rect = RECT::default();
        GetWindowRect(self.bar, &mut rect);
        ShowWindow(self.bar, SW_HIDE);
        let preview = selection.text.replace("\r\n", "\n").replace('\n', "\r\n");
        let mode = if selection.anchor.is_some() {
            "选区坐标"
        } else {
            "鼠标坐标"
        };
        set_text(
            self.result.body,
            &format!(
                "{action} · 模拟输出 · {} / {mode}\r\n\r\n{preview}",
                selection.method
            ),
        );
        set_text(self.result.window, &format!("{action} · 划词结果"));
        self.result.open(POINT {
            x: rect.left,
            y: rect.top - 8,
        });
    }

    unsafe fn open_quick(&self) {
        if IsWindowVisible(self.quick.window) != 0 {
            let _ = SetForegroundWindow(self.quick.window);
            SetFocus(self.quick.body);
        } else {
            let mut point = POINT::default();
            GetCursorPos(&mut point);
            self.quick.open(point);
        }
    }

    unsafe fn panel(&self, window: HWND) -> Option<&Panel> {
        [&self.result, &self.quick]
            .into_iter()
            .find(|panel| panel.window == window)
    }

    unsafe fn escape(&self, window: HWND) -> bool {
        let root = GetAncestor(window, GA_ROOT);
        if let Some(panel) = self.panel(root) {
            ShowWindow(panel.window, SW_HIDE);
            true
        } else {
            false
        }
    }
}

impl Panel {
    unsafe fn create(title: &str, text: &str, edit_style: u32) -> std::io::Result<Self> {
        let window = create_window(
            FLOAT_WINDOW_STYLE,
            CLASS,
            title,
            WS_OVERLAPPED | WS_CAPTION | WS_SYSMENU | WS_THICKFRAME,
            [0, 0, 420, 280],
            null_mut(),
        )?;
        let pin_button = child(window, w!("BUTTON"), "固定", PIN, 0, [10, 8, 88, 28])?;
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
            [10, 43, 390, 190],
            window,
        )?;
        use_ui_font(body);
        Ok(Self {
            window,
            pin_button,
            body,
            pinned: Cell::new(false),
            size: Cell::new((420, 280)),
        })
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
        SetFocus(self.body);
    }

    unsafe fn layout(&self) {
        let mut client = RECT::default();
        GetClientRect(self.window, &mut client);
        let dpi = GetDpiForWindow(self.window).max(96);
        let inset = scaled(10, dpi);
        let row = scaled(43, dpi);
        MoveWindow(
            self.pin_button,
            inset,
            scaled(8, dpi),
            scaled(88, dpi),
            scaled(28, dpi),
            1,
        );
        MoveWindow(
            self.body,
            inset,
            row,
            (client.right - inset * 2).max(1),
            (client.bottom - row - inset).max(1),
            1,
        );
    }

    unsafe fn toggle_pin(&self) {
        let pinned = !self.pinned.get();
        self.pinned.set(pinned);
        set_text(self.pin_button, if pinned { "取消固定" } else { "固定" });
        SetWindowPos(
            self.window,
            if pinned { HWND_TOPMOST } else { HWND_NOTOPMOST },
            0,
            0,
            0,
            0,
            SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
        );
        SetFocus(self.body);
    }
}

unsafe extern "system" fn mouse_hook(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if code == HC_ACTION as i32 && matches!(wparam as u32, WM_LBUTTONDOWN | WM_LBUTTONUP) {
        let point = (*(lparam as *const MSLLHOOKSTRUCT)).pt;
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
            WM_TIMER if window == app.control => app.tick(),
            WM_HOTKEY if window == app.control && wparam == HOTKEY as usize => app.open_quick(),
            WM_MOUSEACTIVATE if window == app.bar => return MA_NOACTIVATE as LRESULT,
            WM_COMMAND if lparam != 0 => match low {
                TRANSLATE | SEARCH | EXPLAIN => app.open_result(low),
                PIN => {
                    if let Some(panel) = panel {
                        panel.toggle_pin();
                    }
                }
                QUICK => app.open_quick(),
                EXIT => {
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
                    x: scaled(250, dpi),
                    y: scaled(150, dpi),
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
                ShowWindow(window, SW_HIDE);
            }
            WM_CLOSE if panel.is_some() || window == app.bar => {
                ShowWindow(window, SW_HIDE);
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
    (value * dpi as i32 + 48) / 96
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

unsafe fn use_ui_font(window: HWND) {
    SendMessageW(
        window,
        WM_SETFONT,
        GetStockObject(DEFAULT_GUI_FONT) as usize,
        1,
    );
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
