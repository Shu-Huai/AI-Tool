//! 托盘：使用 Tauri 内置的 tray 与原生菜单（原来是 Win32 自绘菜单）。
//!
//! 这里只负责把菜单项点击翻成 [`Command`]，真正的窗口动作仍交回主线程的
//! `App::command`——那里才握着打开窗口、退出事件循环需要的状态。

use tauri::menu::{Menu, MenuItem, PredefinedMenuItem};
use tauri::tray::TrayIconBuilder;
use tauri::{AppHandle, Wry};

const TRAY_ID: &str = "ai-tool";
const TITLE_ID: &str = "tray-title";
const OPEN_ID: &str = "tray-open";
const QUICK_ID: &str = "tray-quick";
const SETTINGS_ID: &str = "tray-settings";
const QUIT_ID: &str = "tray-quit";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Command {
    Open,
    Quick,
    Settings,
    Quit,
}

/// 菜单项 id → 命令；未知 id（例如系统菜单）返回 None。
pub fn command_for(id: &str) -> Option<Command> {
    match id {
        OPEN_ID => Some(Command::Open),
        QUICK_ID => Some(Command::Quick),
        SETTINGS_ID => Some(Command::Settings),
        QUIT_ID => Some(Command::Quit),
        _ => None,
    }
}

fn build_menu(app: &AppHandle, shortcut: Option<&str>) -> Result<Menu<Wry>, String> {
    let describe = |error: tauri::Error| error.to_string();
    let title = MenuItem::with_id(app, TITLE_ID, "AI Tool", false, None::<&str>).map_err(describe)?;
    let open = MenuItem::with_id(app, OPEN_ID, "打开完整窗口", true, None::<&str>).map_err(describe)?;
    let quick = MenuItem::with_id(app, QUICK_ID, "快捷聊天", true, shortcut).map_err(describe)?;
    let settings = MenuItem::with_id(app, SETTINGS_ID, "设置", true, None::<&str>).map_err(describe)?;
    let separator = PredefinedMenuItem::separator(app).map_err(describe)?;
    let quit = MenuItem::with_id(app, QUIT_ID, "退出", true, None::<&str>).map_err(describe)?;
    Menu::with_items(app, &[&title, &open, &quick, &settings, &separator, &quit]).map_err(describe)
}

/// 回到主线程执行命令。菜单/托盘事件即便已经在主线程，排到下一拍再执行也更稳。
fn schedule(app: &AppHandle, command: Command, dispatch: fn(Command)) {
    let _ = app.run_on_main_thread(move || dispatch(command));
}

/// 挂上托盘图标和原生菜单；`shortcut` 只用来在“快捷聊天”旁显示快捷键文字。
pub fn attach(
    app: &AppHandle,
    shortcut: Option<&str>,
    dispatch: fn(Command),
) -> Result<(), String> {
    let menu = build_menu(app, shortcut)?;
    let icon = match app.default_window_icon().cloned() {
        Some(icon) => icon,
        None => tauri::image::Image::from_bytes(include_bytes!("../assets/app.ico"))
            .map_err(|error| format!("找不到窗口图标：{error}"))?,
    };
    TrayIconBuilder::with_id(TRAY_ID)
        .icon(icon)
        .tooltip("AI Tool")
        .menu(&menu)
        .show_menu_on_left_click(true)
        .on_menu_event(move |app, event| {
            if let Some(command) = command_for(event.id().as_ref()) {
                schedule(app, command, dispatch);
            }
        })
        .build(app)
        .map(|_| ())
        .map_err(|error| error.to_string())
}

/// 快捷键变了以后重画托盘菜单里显示的快捷键文字。
pub fn refresh_menu(app: &AppHandle, shortcut: Option<&str>) -> Result<(), String> {
    let menu = build_menu(app, shortcut)?;
    let tray = app
        .tray_by_id(TRAY_ID)
        .ok_or_else(|| "托盘还没有创建".to_owned())?;
    tray.set_menu(Some(menu)).map_err(|error| error.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn known_ids_map_to_commands() {
        assert_eq!(command_for("tray-open"), Some(Command::Open));
        assert_eq!(command_for("tray-quick"), Some(Command::Quick));
        assert_eq!(command_for("tray-settings"), Some(Command::Settings));
        assert_eq!(command_for("tray-quit"), Some(Command::Quit));
    }

    #[test]
    fn title_and_unknown_ids_are_ignored() {
        assert_eq!(command_for(TITLE_ID), None);
        assert_eq!(command_for("tray-other"), None);
        assert_eq!(command_for(""), None);
    }
}
