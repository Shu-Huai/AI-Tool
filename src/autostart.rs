//! 开机自启：交给 Tauri 官方 autostart 插件（Windows 上在 `HKCU` 的 Run 键里
//! 登记当前用户启动项，登录时以 `--autostart` 拉起本程序）。
//!
//! 开关的真值存在 `settings.json`（随 WebDAV 同步），系统启动项只是它的投影：
//! 保存设置、收到同步设置和程序启动时，都按这份真值对齐一遍。
//! 插件在 Windows 上会同时把“启动应用”开关（StartupApproved）设为启用，
//! 并在关闭时把“注册表值本来就不存在”当成功处理。

use std::ffi::OsStr;
use tauri_plugin_autostart::ManagerExt as _;

/// 自启时附加的参数：只驻留托盘，不弹主窗口。
pub const FLAG: &str = "--autostart";

/// 这次启动是不是系统按启动项拉起来的。
pub fn is_login_launch(argument: Option<&OsStr>) -> bool {
    argument.is_some_and(|value| value == OsStr::new(FLAG))
}

/// 让系统启动项和配置里的开关一致。
///
/// 开着就（重新）登记当前程序与 `--autostart`，程序换过路径也能改过来；
/// 关着就删掉登记，本来没有登记也不算错。
pub fn reconcile(app: &tauri::AppHandle, enabled: bool) -> Result<(), String> {
    let manager = app.autolaunch();
    let result = if enabled {
        manager.enable()
    } else {
        manager.disable()
    };
    result.map_err(describe)
}

fn describe(error: tauri_plugin_autostart::Error) -> String {
    format!("系统启动项读写失败：{error}（可能被安全软件拦截，请允许本程序修改启动项）")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_autostart_argument_counts_as_a_login_launch() {
        assert!(is_login_launch(Some(OsStr::new(FLAG))));
        assert!(!is_login_launch(None));
        assert!(!is_login_launch(Some(OsStr::new("--other"))));
    }
}
