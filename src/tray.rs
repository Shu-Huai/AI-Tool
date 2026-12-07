//! 托盘图标：关闭窗口不退出应用，只有这里能真正退出。
//!
//! 消息号占 `WM_APP + 16`，躲开主程序已用的 `WM_APP + 1/2`（鼠标钩子）。

use std::cell::RefCell;
use std::mem::size_of;

use windows_sys::Win32::Foundation::{HWND, LPARAM, POINT};
use windows_sys::Win32::UI::Shell::{
    Shell_NotifyIconW, NIF_ICON, NIF_MESSAGE, NIF_TIP, NIM_ADD, NIM_DELETE, NOTIFYICONDATAW,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, CreatePopupMenu, DestroyMenu, GetCursorPos, LoadIconW, SetForegroundWindow,
    TrackPopupMenu, MF_SEPARATOR, MF_STRING, TPM_BOTTOMALIGN, TPM_LEFTALIGN, TPM_RIGHTBUTTON,
    WM_APP,
};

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
    // 用系统默认应用图标，省掉自带 .ico 资源。
    data.hIcon = unsafe { LoadIconW(std::ptr::null_mut(), 32512 as *const u16) };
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

/// 在鼠标位置弹菜单，返回用户选了什么。
///
/// 返回 `None` 表示用户点了空白处取消。`SetForegroundWindow` 不是装饰：
/// 少了它菜单会在点击别处后不消失。
pub fn popup(window: HWND) -> Option<Command> {
    unsafe {
        let menu = CreatePopupMenu();
        if menu.is_null() {
            return None;
        }
        let open = wide("打开完整窗口");
        let quick = wide("快捷聊天\tCtrl+F1");
        let settings = wide("设置");
        let quit = wide("退出");
        AppendMenuW(menu, MF_STRING, OPEN_ID, open.as_ptr());
        AppendMenuW(menu, MF_STRING, QUICK_ID, quick.as_ptr());
        AppendMenuW(menu, MF_STRING, SETTINGS_ID, settings.as_ptr());
        AppendMenuW(menu, MF_SEPARATOR, 0, std::ptr::null());
        AppendMenuW(menu, MF_STRING, QUIT_ID, quit.as_ptr());
        let mut point = POINT { x: 0, y: 0 };
        GetCursorPos(&mut point);
        SetForegroundWindow(window);
        let picked = TrackPopupMenu(
            menu,
            TPM_LEFTALIGN | TPM_BOTTOMALIGN | TPM_RIGHTBUTTON,
            point.x,
            point.y,
            0,
            window,
            std::ptr::null(),
        );
        DestroyMenu(menu);
        command_from(picked as isize as LPARAM)
    }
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
