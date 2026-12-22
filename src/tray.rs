//! 托盘：Tauri 的托盘图标只负责收点击，菜单仍用自绘的 Win32 弹出菜单。
//!
//! Tauri 的原生菜单套不上应用的视觉令牌，所以这里不挂 `.menu(...)`：
//! 左键单击、右键都弹自绘菜单，左键双击打开主窗口。菜单项点击翻成
//! [`Command`]，真正的窗口动作仍交回主线程的 `App::command`。

use std::cell::RefCell;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::thread;
use std::time::Duration;

use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
use tauri::AppHandle;
use windows_sys::Win32::Foundation::{HWND, LPARAM};
use windows_sys::Win32::System::SystemInformation::GetTickCount64;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::GetDoubleClickTime;
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CreateIconFromResourceEx, HICON, IDI_APPLICATION, LoadIconW,
};

mod frame;
mod menu;
pub use menu::{menu_message, popup};

const TRAY_ID: &str = "ai-tool";
pub const OPEN_ID: usize = 1001;
pub const QUIT_ID: usize = 1002;
pub const QUICK_ID: usize = 1003;
pub const SETTINGS_ID: usize = 1004;

/// 托盘菜单里的命令。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Command {
    Open,
    Quick,
    Settings,
    Quit,
}

/// TrackPopupMenu 的返回值（就是菜单项 id）→ 命令；取消或未知返回 `None`。
///
/// 纯函数，不碰系统调用，测试直接喂值。
pub fn command_from(lparam: LPARAM) -> Option<Command> {
    match lparam as usize {
        OPEN_ID => Some(Command::Open),
        QUICK_ID => Some(Command::Quick),
        SETTINGS_ID => Some(Command::Settings),
        QUIT_ID => Some(Command::Quit),
        _ => None,
    }
}

thread_local! {
    static APP_ICON: HICON = load_icon();
    /// 「快捷聊天」旁显示的快捷键徽章，随配置变化。
    static SHORTCUT: RefCell<Option<String>> = const { RefCell::new(None) };
}

fn load_icon() -> HICON {
    // app.ico 只有一帧，22 字节的目录后是 Win32 图标资源。
    let frame = &include_bytes!("../assets/app.ico")[22..];
    unsafe {
        let icon = CreateIconFromResourceEx(frame.as_ptr(), frame.len() as u32, 1, 0x0003_0000, 0, 0, 0);
        if icon.is_null() {
            LoadIconW(std::ptr::null_mut(), IDI_APPLICATION)
        } else {
            icon
        }
    }
}

pub fn icon() -> HICON {
    APP_ICON.with(|icon| *icon)
}

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(std::iter::once(0)).collect()
}

/// 弹菜单的 owner 窗口（主程序那个隐藏的控制窗）。
static OWNER: AtomicU64 = AtomicU64::new(0);
/// 每次点击自增；延迟弹菜单前核对，用来取消被双击吃掉的那次单击。
static PENDING: AtomicU64 = AtomicU64::new(0);
/// 双击后短暂吞掉紧随其后的第二次左键抬起，免得又弹出菜单。
static SUPPRESS_LEFT_UP_UNTIL: AtomicU64 = AtomicU64::new(0);
static MENU_OPEN: AtomicBool = AtomicBool::new(false);

/// 弹出自绘菜单。必须在主线程调用：`TrackPopupMenu` 会跑自己的消息循环。
fn menu_open(dispatch: fn(Command)) {
    if MENU_OPEN.swap(true, Ordering::SeqCst) {
        return;
    }
    let owner = OWNER.load(Ordering::SeqCst) as HWND;
    let shortcut = SHORTCUT.with(|slot| slot.borrow().clone());
    let picked = popup(owner, shortcut.as_deref());
    MENU_OPEN.store(false, Ordering::SeqCst);
    if let Some(command) = picked {
        dispatch(command);
    }
}

fn schedule_menu(app: &AppHandle, dispatch: fn(Command)) {
    let _ = app.run_on_main_thread(move || menu_open(dispatch));
}

fn double_click_span() -> u64 {
    unsafe { GetDoubleClickTime() }.clamp(200, 1000) as u64
}

/// 左键抬起：等过一个双击间隔再弹菜单；期间来了双击就作废。
fn left_click(app: &AppHandle, dispatch: fn(Command)) {
    let now = unsafe { GetTickCount64() };
    if now < SUPPRESS_LEFT_UP_UNTIL.load(Ordering::SeqCst) {
        return;
    }
    let click = PENDING.fetch_add(1, Ordering::SeqCst) + 1;
    let app = app.clone();
    thread::spawn(move || {
        thread::sleep(Duration::from_millis(double_click_span()));
        if PENDING.load(Ordering::SeqCst) != click {
            return;
        }
        let _ = app.run_on_main_thread(move || {
            if PENDING.load(Ordering::SeqCst) == click {
                menu_open(dispatch);
            }
        });
    });
}

/// 左键双击：作废等待中的单击菜单，打开主窗口。
fn double_click(app: &AppHandle, dispatch: fn(Command)) {
    PENDING.fetch_add(1, Ordering::SeqCst);
    let until = unsafe { GetTickCount64() }.saturating_add(double_click_span());
    SUPPRESS_LEFT_UP_UNTIL.store(until, Ordering::SeqCst);
    let _ = app.run_on_main_thread(move || dispatch(Command::Open));
}

/// 右键抬起：立刻弹菜单，同时作废等待中的单击菜单。
fn right_click(app: &AppHandle, dispatch: fn(Command)) {
    PENDING.fetch_add(1, Ordering::SeqCst);
    schedule_menu(app, dispatch);
}

/// 挂上托盘图标。`owner` 是承接菜单消息（测量/绘制）的隐藏窗口，
/// `shortcut` 只用来在「快捷聊天」旁显示快捷键文字。
pub fn attach(
    app: &AppHandle,
    owner: HWND,
    shortcut: Option<&str>,
    dispatch: fn(Command),
) -> Result<(), String> {
    OWNER.store(owner as usize as u64, Ordering::SeqCst);
    refresh_menu(app, shortcut)?;
    TrayIconBuilder::with_id(TRAY_ID)
        .icon(tauri::image::Image::from_bytes(include_bytes!("../assets/app.ico"))
            .map_err(|error| format!("找不到托盘图标：{error}"))?)
        .tooltip("AI Tool")
        .on_tray_icon_event(move |tray, event| {
            let app = tray.app_handle();
            match event {
                TrayIconEvent::Click { button: MouseButton::Left, button_state: MouseButtonState::Up, .. } => {
                    left_click(app, dispatch)
                }
                TrayIconEvent::Click { button: MouseButton::Right, button_state: MouseButtonState::Up, .. } => {
                    right_click(app, dispatch)
                }
                TrayIconEvent::DoubleClick { button: MouseButton::Left, .. } => double_click(app, dispatch),
                _ => {}
            }
        })
        .build(app)
        .map(|_| ())
        .map_err(|error| error.to_string())
}

/// 快捷键变了以后更新菜单里显示的快捷键文字；菜单每次弹出时读这份值。
pub fn refresh_menu(_app: &AppHandle, shortcut: Option<&str>) -> Result<(), String> {
    SHORTCUT.with(|slot| *slot.borrow_mut() = shortcut.map(str::to_owned));
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn known_ids_map_to_commands() {
        assert_eq!(command_from(OPEN_ID as LPARAM), Some(Command::Open));
        assert_eq!(command_from(QUIT_ID as LPARAM), Some(Command::Quit));
        assert_eq!(command_from(QUICK_ID as LPARAM), Some(Command::Quick));
        assert_eq!(
            command_from(SETTINGS_ID as LPARAM),
            Some(Command::Settings)
        );
    }

    #[test]
    fn cancel_and_unknown_ids_are_ignored() {
        // TrackPopupMenu 取消时返回 0，别把它当成命令。
        assert_eq!(command_from(0), None);
        assert_eq!(command_from(4321), None);
    }
}
