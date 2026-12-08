//! 托盘图标：关闭窗口不退出应用，只有这里能真正退出。
//!
//! 消息号占 `WM_APP + 16`，躲开主程序已用的 `WM_APP + 1/2`（鼠标钩子）。

use std::cell::RefCell;
use std::mem::size_of;

use windows_sys::Win32::Foundation::{HWND, LPARAM};
use windows_sys::Win32::UI::Shell::{
    Shell_NotifyIconW, NIF_ICON, NIF_MESSAGE, NIF_TIP, NIM_ADD, NIM_DELETE, NOTIFYICONDATAW,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CreateIconFromResourceEx, HICON, LoadIconW, IDI_APPLICATION, WM_APP,
};

mod frame;
mod menu;
pub use menu::{menu_message, popup};

/// 托盘图标发回窗口的消息号。
pub const MESSAGE: u32 = WM_APP + 16;
const ICON_ID: u32 = 1;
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

/// 把 `WM_RBUTTONUP` 的 lparam 解成菜单命令；不是已知命令返回 `None`。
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
    /// 托盘图标只能有一个；重复 add 会留下一堆删不掉的僵尸。
    static ADDED: RefCell<bool> = const { RefCell::new(false) };
    static APP_ICON: HICON = load_icon();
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

fn icon_data(window: HWND) -> NOTIFYICONDATAW {
    let mut data: NOTIFYICONDATAW = unsafe { std::mem::zeroed() };
    data.cbSize = size_of::<NOTIFYICONDATAW>() as u32;
    data.hWnd = window;
    data.uID = ICON_ID;
    data.uFlags = NIF_MESSAGE | NIF_ICON | NIF_TIP;
    data.uCallbackMessage = MESSAGE;
    data.hIcon = icon();
    let tip = wide(tooltip_default());
    let take = tip.len().min(data.szTip.len());
    data.szTip[..take].copy_from_slice(&tip[..take]);
    data
}

/// 没配置标题时用这个，保证托盘图标不显示成空字符串。
fn tooltip_default() -> &'static str {
    "AI Tool"
}

/// 挂上托盘图标；成功返回 true。
pub fn add(window: HWND) -> bool {
    if ADDED.with(|added| *added.borrow()) {
        return true;
    }
    let data = icon_data(window);
    let ok = unsafe { Shell_NotifyIconW(NIM_ADD, &data) } != 0;
    if ok {
        ADDED.with(|added| *added.borrow_mut() = true);
    }
    ok
}

/// 撤掉托盘图标。应用退出前必须调，否则任务栏里留一个点不动的图标。
pub fn remove(window: HWND) {
    if !ADDED.with(|added| *added.borrow()) {
        return;
    }
    let mut data = icon_data(window);
    data.uFlags = 0;
    unsafe { Shell_NotifyIconW(NIM_DELETE, &data) };
    ADDED.with(|added| *added.borrow_mut() = false);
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
