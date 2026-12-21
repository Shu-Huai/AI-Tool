use crate::selection::{Outcome, Selection};
use std::mem::size_of;
use std::ptr::null_mut;
use windows_sys::Win32::Foundation::{HWND, RECT};
use windows_sys::Win32::Globalization::{MultiByteToWideChar, CP_ACP, MB_ERR_INVALID_CHARS};
use windows_sys::Win32::UI::Controls::EM_GETSEL;
use windows_sys::Win32::UI::WindowsAndMessaging::*;

pub(crate) unsafe fn window_class(window: HWND) -> String {
    let mut name = [0u16; 128];
    let length = GetClassNameW(window, name.as_mut_ptr(), name.len() as i32).max(0) as usize;
    String::from_utf16_lossy(&name[..length])
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum EditKind {
    Standard,
    RichLegacy,
    Rich,
}

pub(crate) unsafe fn is_password_edit(window: HWND, class: &str) -> bool {
    edit_kind(window, class).is_some()
        && GetWindowLongW(window, GWL_STYLE) & ES_PASSWORD as i32 != 0
}

fn class_kind(class: &str) -> Option<EditKind> {
    let normalized = class.to_ascii_lowercase();
    let base = normalized
        .strip_prefix("windowsforms10.")
        .and_then(|wrapper| wrapper.split_once(".app."))
        .filter(|(_, instance)| !instance.is_empty())
        .map_or(normalized.as_str(), |(control, _)| control);
    match base {
        "edit" => Some(EditKind::Standard),
        "richedit" => Some(EditKind::RichLegacy),
        "richedit20a" | "richedit20w" | "richedit50w" | "richedit60w" => Some(EditKind::Rich),
        _ => None,
    }
}

unsafe fn edit_kind(window: HWND, class: &str) -> Option<EditKind> {
    if let Some(kind) = class_kind(class) {
        return Some(kind);
    }
    let mut actual = [0u16; 32];
    let length = RealGetWindowClassW(window, actual.as_mut_ptr(), actual.len() as u32) as usize;
    class_kind(&String::from_utf16_lossy(&actual[..length]))
}

pub(crate) unsafe fn focused_control(root: HWND) -> Option<HWND> {
    let thread = GetWindowThreadProcessId(root, null_mut());
    let mut info = GUITHREADINFO {
        cbSize: size_of::<GUITHREADINFO>() as u32,
        ..Default::default()
    };
    if thread == 0
        || GetGUIThreadInfo(thread, &mut info) == 0
        || info.hwndFocus.is_null()
        || GetAncestor(info.hwndFocus, GA_ROOT) != root
    {
        return None;
    }
    Some(info.hwndFocus)
}

pub(crate) unsafe fn contains_point(window: HWND, x: i32, y: i32) -> bool {
    let mut rect = RECT::default();
    GetWindowRect(window, &mut rect) != 0
        && x >= rect.left
        && x < rect.right
        && y >= rect.top
        && y < rect.bottom
}

pub(crate) unsafe fn read_edit(window: HWND) -> Result<Outcome, &'static str> {
    let class = window_class(window);
    let kind = edit_kind(window, &class).ok_or("非标准 Edit / Rich Edit")?;
    if GetWindowLongW(window, GWL_STYLE) & ES_PASSWORD as i32 != 0 {
        return Ok(Outcome::Protected);
    }
    let unicode = kind == EditKind::Rich || IsWindowUnicode(window) != 0;

    // These system-defined messages can cross processes. Use the packed result
    // so the selection query does not pass pointers to the provider.
    let packed_range = query(window, EM_GETSEL, 0, 0, unicode).ok_or("EM_GETSEL 失败")? as u32;
    if packed_range == u32::MAX {
        return Err("选区偏移超出范围");
    }
    let start = (packed_range & 0xffff) as usize;
    let end = (packed_range >> 16) as usize;
    if start >= end {
        return Err("选区为空");
    }
    let text = if unicode {
        read_utf16(window, start, end, kind)?
    } else {
        read_ansi(window, start, end)?
    };
    if query(window, EM_GETSEL, 0, 0, unicode).ok_or("复查 EM_GETSEL 失败")? as u32 != packed_range
    {
        return Err("读取期间选区变化");
    }
    if text.trim().is_empty() {
        return Err("选区仅含空白");
    }
    Ok(Outcome::Found(Selection {
        text,
        anchor: None,
        method: match kind {
            EditKind::Standard if unicode => "Win32 Edit",
            EditKind::Standard => "Win32 ANSI Edit",
            _ => "Win32 Rich Edit",
        },
    }))
}

unsafe fn read_utf16(
    window: HWND,
    start: usize,
    limit: usize,
    kind: EditKind,
) -> Result<String, &'static str> {
    let capacity = if kind == EditKind::Rich {
        limit * 2 + 1
    } else {
        limit + 1
    };
    let mut units = vec![0u16; capacity];
    let length = query(
        window,
        WM_GETTEXT,
        units.len(),
        units.as_mut_ptr() as isize,
        true,
    )
    .ok_or("WM_GETTEXT 失败")?;
    if length >= capacity {
        return Err("WM_GETTEXT 返回长度无效");
    }
    units.truncate(length);
    if kind == EditKind::Rich {
        // Rich Edit 2+ uses a single CR in selection offsets, but WM_GETTEXT expands CR to CRLF.
        let mut previous_cr = false;
        units.retain(|unit| {
            let keep = *unit != b'\n' as u16 || !previous_cr;
            previous_cr = *unit == b'\r' as u16;
            keep
        });
    }
    let selected = units.get(start..limit).ok_or("WM_GETTEXT 返回长度不足")?;
    let text = String::from_utf16_lossy(selected);
    Ok(if kind == EditKind::Rich {
        text.replace('\r', "\n")
    } else {
        text
    })
}

unsafe fn read_ansi(window: HWND, start: usize, limit: usize) -> Result<String, &'static str> {
    let mut bytes = vec![0u8; limit + 1];
    let length = query(
        window,
        WM_GETTEXT,
        bytes.len(),
        bytes.as_mut_ptr() as isize,
        false,
    )
    .ok_or("ANSI WM_GETTEXT 失败")?;
    if length != limit {
        return Err("ANSI WM_GETTEXT 返回长度不足");
    }
    let selected = &bytes[start..limit];
    let mut units = vec![0u16; selected.len()];
    let length = MultiByteToWideChar(
        CP_ACP,
        MB_ERR_INVALID_CHARS,
        selected.as_ptr(),
        selected.len() as i32,
        units.as_mut_ptr(),
        units.len() as i32,
    );
    if length <= 0 {
        return Err("ANSI 选区编码无效");
    }
    Ok(String::from_utf16_lossy(&units[..length as usize]))
}

unsafe fn query(
    window: HWND,
    message: u32,
    wparam: usize,
    lparam: isize,
    unicode: bool,
) -> Option<usize> {
    let mut result = 0;
    let send = if unicode {
        SendMessageTimeoutW
    } else {
        SendMessageTimeoutA
    };
    let delivered = send(
        window,
        message,
        wparam,
        lparam,
        SMTO_ABORTIFHUNG | SMTO_ERRORONEXIT,
        150,
        &mut result,
    );
    (delivered != 0).then_some(result)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;
    use std::process::{Child, Command, Stdio};
    use std::ptr::null_mut;
    use std::thread;
    use std::time::{Duration, Instant};
    use windows_sys::core::{s, w};
    use windows_sys::Win32::System::LibraryLoader::{
        GetModuleHandleW, LoadLibraryExW, LOAD_LIBRARY_SEARCH_SYSTEM32,
    };
    use windows_sys::Win32::UI::Controls::EM_SETSEL;

    #[test]
    fn reads_only_the_selected_utf16_range_from_edit() {
        unsafe {
            let window = crate::create_window(
                0,
                w!("EDIT"),
                "A😀中B",
                WS_POPUP,
                [0, 0, 100, 30],
                null_mut(),
            )
            .unwrap();
            SendMessageW(window, EM_SETSEL, 1, 4);
            let selected = read_edit(window);
            SendMessageW(window, EM_SETSEL, 1, 1);
            let caret = read_edit(window);
            DestroyWindow(window);
            assert!(matches!(selected, Ok(Outcome::Found(value)) if value.text == "😀中"));
            assert!(matches!(caret, Err("选区为空")));
        }
    }

    #[test]
    fn reads_to_the_actual_end_of_a_long_edit_selection() {
        unsafe {
            let text = "文".repeat(20_000) + "末尾";
            let window = crate::create_window(
                0,
                w!("EDIT"),
                &text,
                WS_POPUP | ES_MULTILINE as u32,
                [0, 0, 100, 30],
                null_mut(),
            ).unwrap();
            SendMessageW(window, EM_SETSEL, 0, 20_002);
            let selected = read_edit(window);
            DestroyWindow(window);
            assert!(matches!(selected, Ok(Outcome::Found(value)) if value.text == text));
        }
    }

    #[test]
    fn refuses_password_edit() {
        unsafe {
            let window = crate::create_window(
                0,
                w!("EDIT"),
                "synthetic-password",
                WS_POPUP | ES_PASSWORD as u32,
                [0, 0, 100, 30],
                null_mut(),
            )
            .unwrap();
            SendMessageW(window, EM_SETSEL, 0, 4);
            let selected = read_edit(window);
            DestroyWindow(window);
            assert!(matches!(selected, Ok(Outcome::Protected)));
        }
    }

    #[test]
    fn reads_a_legacy_ansi_edit_selection() {
        unsafe {
            let window = CreateWindowExA(
                0,
                s!("EDIT"),
                s!("before target after"),
                WS_POPUP,
                0,
                0,
                120,
                40,
                null_mut(),
                null_mut(),
                GetModuleHandleW(std::ptr::null()),
                std::ptr::null(),
            );
            assert!(!window.is_null());
            // Tauri 默认的应用清单启用 Common-Controls v6，系统 EDIT 现在一律是
            // Unicode 窗口；旧的真 ANSI EDIT 路径已没有系统类可以造出来。
            // 这里保留 CreateWindowExA 入口，验证读取选区在两种情况下都成立。
            SendMessageW(window, EM_SETSEL, 7, 13);
            let selected = read_edit(window);
            DestroyWindow(window);
            assert!(matches!(selected, Ok(Outcome::Found(value)) if value.text == "target"));
        }
    }

    #[test]
    fn reads_rich_edit_selection_after_a_paragraph_break() {
        unsafe {
            let library =
                LoadLibraryExW(w!("Msftedit.dll"), null_mut(), LOAD_LIBRARY_SEARCH_SYSTEM32);
            assert!(!library.is_null());
            let window = crate::create_window(
                0,
                w!("RICHEDIT50W"),
                "前\r\n目标😀\r\n后",
                WS_POPUP | ES_MULTILINE as u32,
                [0, 0, 150, 100],
                null_mut(),
            )
            .unwrap();
            // Rich Edit 2+ counts the paragraph break as one UTF-16 element.
            SendMessageW(window, EM_SETSEL, 2, 6);
            let selected = read_edit(window);
            SendMessageW(window, EM_SETSEL, 0, 6);
            let multiline = read_edit(window);
            DestroyWindow(window);
            assert!(matches!(selected, Ok(Outcome::Found(value)) if value.text == "目标😀"));
            assert!(matches!(multiline, Ok(Outcome::Found(value)) if value.text == "前\n目标😀"));
        }
    }

    #[test]
    fn reads_native_edit_controls_in_another_process() {
        const FIXTURE_FILE: &str = "AI_TOOL_TEST_NATIVE_EDIT_FIXTURE";
        if let Some(path) = std::env::var_os(FIXTURE_FILE) {
            unsafe {
                run_edit_fixture(Path::new(&path));
            }
            return;
        }
        let path =
            std::env::temp_dir().join(format!("ai-tool-edit-test-{}.txt", std::process::id()));
        let _ = std::fs::remove_file(&path);
        let child = Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "native_edit::tests::reads_native_edit_controls_in_another_process",
            ])
            .env(FIXTURE_FILE, &path)
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let [(_, ansi), (_, rich)] = probe_child(child, &path, Duration::from_secs(5))
            .expect("The native control fixture did not publish both window handles");
        assert!(matches!(ansi, Ok(Outcome::Found(value)) if value.text == "target"));
        assert!(matches!(rich, Ok(Outcome::Found(value)) if value.text == "前\n目标😀"));
    }

    #[test]
    fn reads_real_winforms_edit_and_excludes_its_password_control() {
        let path =
            std::env::temp_dir().join(format!("ai-tool-winforms-test-{}.txt", std::process::id()));
        let _ = std::fs::remove_file(&path);
        let script = r#"
$ErrorActionPreference = 'Stop'
Add-Type -AssemblyName System.Windows.Forms
$box = [Windows.Forms.TextBox]::new()
$box.Text = 'before target after'
$window = $box.Handle
$box.Select(7, 6)
$secret = [Windows.Forms.TextBox]::new()
$secret.UseSystemPasswordChar = $true
$secret.Text = 'synthetic password'
$passwordWindow = $secret.Handle
$secret.Select(0, 9)
[IO.File]::WriteAllText($env:AI_TOOL_WINFORMS_FIXTURE, "$($window.ToInt64()) $($passwordWindow.ToInt64())")
[Windows.Forms.Application]::Run()
"#;
        let child = Command::new("powershell.exe")
            .args(["-NoProfile", "-NonInteractive", "-STA", "-Command", script])
            .env("AI_TOOL_WINFORMS_FIXTURE", &path)
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        // Windows PowerShell can take several seconds to cold-start and load WinForms.
        let [(class, selected), (_, password)] = probe_child(child, &path, Duration::from_secs(30))
            .expect("The WinForms fixture did not publish both native window handles");
        assert!(
            class.starts_with("WindowsForms10.EDIT.app."),
            "Unexpected WinForms class: {class}"
        );
        assert!(matches!(selected, Ok(Outcome::Found(value)) if value.text == "target"));
        assert!(matches!(password, Ok(Outcome::Protected)));
    }

    #[test]
    fn classifies_winforms_native_wrappers_from_their_registered_names() {
        assert!(matches!(
            class_kind("WindowsForms10.EDIT.app.0.2c44b1e_r29_ad2"),
            Some(EditKind::Standard)
        ));
        assert!(matches!(
            class_kind("WindowsForms10.RichEdit20W.app.0.example"),
            Some(EditKind::Rich)
        ));
        assert!(class_kind("WindowsForms10.SysListView32.app.0.example").is_none());
        assert!(class_kind("custom.WindowsForms10.EDIT.app.0.example").is_none());
    }

    type NativeProbe = (String, Result<Outcome, &'static str>);

    fn probe_child(mut child: Child, path: &Path, timeout: Duration) -> Option<[NativeProbe; 2]> {
        let deadline = Instant::now() + timeout;
        let report = loop {
            if let Ok(contents) = std::fs::read_to_string(&path) {
                let handles = contents
                    .split_ascii_whitespace()
                    .filter_map(|part| part.parse::<usize>().ok())
                    .collect::<Vec<_>>();
                if handles.len() == 2 {
                    break Some(handles);
                }
            }
            if Instant::now() >= deadline || child.try_wait().unwrap().is_some() {
                break None;
            }
            thread::sleep(Duration::from_millis(15));
        };
        let selections = report.map(|handles| unsafe {
            [handles[0], handles[1]]
                .map(|handle| (window_class(handle as HWND), read_edit(handle as HWND)))
        });
        let _ = child.kill();
        let _ = child.wait();
        let _ = std::fs::remove_file(path);
        selections
    }

    unsafe fn run_edit_fixture(path: &Path) {
        let ansi = CreateWindowExA(
            0,
            s!("EDIT"),
            s!("before target after"),
            WS_POPUP,
            0,
            0,
            120,
            40,
            null_mut(),
            null_mut(),
            GetModuleHandleW(std::ptr::null()),
            std::ptr::null(),
        );
        assert!(!ansi.is_null());
        let library = LoadLibraryExW(w!("Msftedit.dll"), null_mut(), LOAD_LIBRARY_SEARCH_SYSTEM32);
        assert!(!library.is_null());
        let rich = crate::create_window(
            0,
            w!("RICHEDIT50W"),
            "前\r\n目标😀\r\n后",
            WS_POPUP | ES_MULTILINE as u32,
            [0, 0, 150, 100],
            null_mut(),
        )
        .unwrap();
        SendMessageW(ansi, EM_SETSEL, 7, 13);
        SendMessageW(rich, EM_SETSEL, 0, 6);
        std::fs::write(path, format!("{} {}", ansi as usize, rich as usize)).unwrap();
        let mut message = MSG::default();
        let deadline = Instant::now() + Duration::from_secs(8);
        while Instant::now() < deadline {
            while PeekMessageW(&mut message, null_mut(), 0, 0, PM_REMOVE) != 0 {
                TranslateMessage(&message);
                DispatchMessageW(&message);
            }
            thread::sleep(Duration::from_millis(10));
        }
        DestroyWindow(rich);
        DestroyWindow(ansi);
    }
}
