//! 开机自启：在 `HKCU\Software\Microsoft\Windows\CurrentVersion\Run` 里
//! 登记一条启动项，登录 Windows 时由系统拉起本程序。
//!
//! 开关的真值存在 `settings.json`（随 WebDAV 同步），系统启动项只是它的
//! 投影：保存设置、收到同步设置和程序启动时都按这份真值对齐一遍，
//! 所以程序换了路径也能把旧登记改过来。

use std::ffi::OsStr;
use std::path::Path;
use std::ptr::null_mut;
use windows_sys::Win32::Foundation::{ERROR_ACCESS_DENIED, ERROR_FILE_NOT_FOUND, ERROR_SUCCESS};
use windows_sys::Win32::System::Registry::{
    RegCloseKey, RegCreateKeyExW, RegDeleteValueW, RegOpenKeyExW, RegQueryValueExW,
    RegSetValueExW, HKEY, HKEY_CURRENT_USER, KEY_QUERY_VALUE, KEY_SET_VALUE, REG_SZ,
};

/// 当前用户的启动项键。系统登录时逐个拉起这里登记的命令。
const RUN_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
/// 启动项名称。和安装包、托盘、窗口标题用同一个名字，用户在系统里认得出。
const VALUE_NAME: &str = "AI Tool";
/// 自启时附加的参数：只驻留托盘，不弹主窗口。
pub const FLAG: &str = "--autostart";

/// 这次启动是不是系统按启动项拉起来的。
pub fn is_login_launch(argument: Option<&OsStr>) -> bool {
    argument.is_some_and(|value| value == OsStr::new(FLAG))
}

/// 让系统启动项和配置里的开关一致。
///
/// 开着就把登记改成当前这份程序的命令行（升级或移动后旧路径会失效），
/// 关着就删掉登记；已经一致时不动注册表。
pub fn reconcile(enabled: bool) -> Result<(), String> {
    let current = read(RUN_KEY, VALUE_NAME).map_err(describe)?;
    if !enabled {
        return match current {
            Some(_) => delete(RUN_KEY, VALUE_NAME).map_err(describe),
            None => Ok(()),
        };
    }
    let command = command_line()?;
    if current.as_deref() == Some(command.as_str()) {
        return Ok(());
    }
    write(RUN_KEY, VALUE_NAME, &command).map_err(describe)
}

fn command_line() -> Result<String, String> {
    let executable =
        std::env::current_exe().map_err(|error| format!("找不到程序位置：{error}"))?;
    Ok(command_for(&executable))
}

/// 命令行里带空格的路径要整体加引号，后面再接自启参数。
fn command_for(executable: &Path) -> String {
    format!("\"{}\" {FLAG}", executable.display())
}

fn describe(code: u32) -> String {
    let error = std::io::Error::from_raw_os_error(code as i32);
    match code {
        // 被系统策略或安全软件拦下时，给一句能照着做的提示。
        ERROR_ACCESS_DENIED => {
            format!("系统启动项读写失败：{error}（可能被安全软件拦截，请允许本程序修改启动项）")
        }
        _ => format!("系统启动项读写失败：{error}"),
    }
}

/// 注册表句柄，离开作用域就关掉，出错路径也不漏。
struct Key(HKEY);

impl Drop for Key {
    fn drop(&mut self) {
        unsafe { RegCloseKey(self.0) };
    }
}

fn open(path: &str, rights: u32) -> Result<Key, u32> {
    let name = wide(path);
    let mut key = null_mut();
    let code =
        unsafe { RegOpenKeyExW(HKEY_CURRENT_USER, name.as_ptr(), 0, rights, &mut key) };
    if code == ERROR_SUCCESS {
        Ok(Key(key))
    } else {
        Err(code)
    }
}

/// 建键并拿到可写句柄；键已经存在时也照样打开。
fn open_for_write(path: &str) -> Result<Key, u32> {
    let name = wide(path);
    let mut key = null_mut();
    let code = unsafe {
        RegCreateKeyExW(
            HKEY_CURRENT_USER,
            name.as_ptr(),
            0,
            std::ptr::null(),
            0,
            KEY_SET_VALUE,
            std::ptr::null(),
            &mut key,
            null_mut(),
        )
    };
    if code == ERROR_SUCCESS {
        Ok(Key(key))
    } else {
        Err(code)
    }
}

fn write(path: &str, value: &str, data: &str) -> Result<(), u32> {
    let key = open_for_write(path)?;
    let name = wide(value);
    // REG_SZ 要带结尾的 NUL，按 UTF-16 的字节写入。
    let utf16: Vec<u16> = data.encode_utf16().chain(std::iter::once(0)).collect();
    let bytes = unsafe { std::slice::from_raw_parts(utf16.as_ptr().cast::<u8>(), utf16.len() * 2) };
    let code = unsafe {
        RegSetValueExW(
            key.0,
            name.as_ptr(),
            0,
            REG_SZ,
            bytes.as_ptr(),
            bytes.len() as u32,
        )
    };
    if code == ERROR_SUCCESS {
        Ok(())
    } else {
        Err(code)
    }
}

fn read(path: &str, value: &str) -> Result<Option<String>, u32> {
    let key = match open(path, KEY_QUERY_VALUE) {
        Ok(key) => key,
        // 整个 Run 键不存在，等于没登记。
        Err(code) if code == ERROR_FILE_NOT_FOUND => return Ok(None),
        Err(code) => return Err(code),
    };
    let name = wide(value);
    let mut kind = 0u32;
    let mut size = 0u32;
    let code = unsafe {
        RegQueryValueExW(
            key.0,
            name.as_ptr(),
            std::ptr::null(),
            &mut kind,
            null_mut(),
            &mut size,
        )
    };
    if code == ERROR_FILE_NOT_FOUND {
        return Ok(None);
    }
    if code != ERROR_SUCCESS {
        return Err(code);
    }
    let mut bytes = vec![0u8; size as usize];
    let code = unsafe {
        RegQueryValueExW(
            key.0,
            name.as_ptr(),
            std::ptr::null(),
            &mut kind,
            bytes.as_mut_ptr(),
            &mut size,
        )
    };
    if code != ERROR_SUCCESS {
        return Err(code);
    }
    if kind != REG_SZ {
        return Ok(None);
    }
    let units: Vec<u16> = bytes
        .chunks_exact(2)
        .map(|pair| u16::from_le_bytes([pair[0], pair[1]]))
        .collect();
    Ok(Some(
        String::from_utf16_lossy(&units)
            .trim_end_matches('\0')
            .to_owned(),
    ))
}

fn delete(path: &str, value: &str) -> Result<(), u32> {
    // 删除值要 KEY_SET_VALUE；用只读句柄去删会一律回「拒绝访问」。
    let key = match open(path, KEY_SET_VALUE) {
        Ok(key) => key,
        Err(code) if code == ERROR_FILE_NOT_FOUND => return Ok(()),
        Err(code) => return Err(code),
    };
    let name = wide(value);
    match unsafe { RegDeleteValueW(key.0, name.as_ptr()) } {
        ERROR_SUCCESS | ERROR_FILE_NOT_FOUND => Ok(()),
        code => Err(code),
    }
}

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(std::iter::once(0)).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 测试写在自己的键下面，不碰真正的 Run 键。
    const TEST_KEY: &str = r"Software\AI Tool\tests\autostart";
    const TEST_VALUE: &str = "AI Tool (test)";

    #[test]
    fn startup_entry_round_trips_and_can_be_removed_twice() {
        let _ = delete(TEST_KEY, TEST_VALUE);
        assert_eq!(read(TEST_KEY, TEST_VALUE), Ok(None));
        let command = r#""C:\Program Files\AI Tool\AI Tool.exe" --autostart"#;
        match write(TEST_KEY, TEST_VALUE, command) {
            // 受限环境（沙箱、部分受管机器）不让写 HKCU：写入段没法在这里验，靠真机或 CI。
            Err(ERROR_ACCESS_DENIED) => {
                eprintln!("当前环境不允许写 HKCU，跳过注册表写入段");
                return;
            }
            result => result.unwrap(),
        }
        assert_eq!(read(TEST_KEY, TEST_VALUE).unwrap().as_deref(), Some(command));
        delete(TEST_KEY, TEST_VALUE).unwrap();
        assert_eq!(read(TEST_KEY, TEST_VALUE), Ok(None));
        // 重复删除不报错：设置页连点两次关闭也走同一条路径。
        delete(TEST_KEY, TEST_VALUE).unwrap();
    }

    #[test]
    fn command_line_keeps_quoted_paths_whole() {
        let command = command_for(Path::new(r"C:\Program Files\AI Tool\AI Tool.exe"));
        assert_eq!(command, r#""C:\Program Files\AI Tool\AI Tool.exe" --autostart"#);
        let portable = command_for(Path::new(r"D:\AI Tool\target\release\selection-spike.exe"));
        assert!(portable.starts_with('"'));
        assert!(portable.ends_with("--autostart"));
    }

    #[test]
    fn only_the_autostart_argument_counts_as_a_login_launch() {
        assert!(is_login_launch(Some(OsStr::new(FLAG))));
        assert!(!is_login_launch(None));
        assert!(!is_login_launch(Some(OsStr::new("--other"))));
    }
}
