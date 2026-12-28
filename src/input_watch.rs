//! 观察系统里“真实用户”的复制类输入，供剪贴板兜底判断一次剪贴板写入属于谁。
//!
//! 兜底会合成 Ctrl+Insert / Ctrl+C，读完文本后把剪贴板还原成捕获前的快照。用户在
//! 同一个窗口里自己按 Ctrl+C 时，写入者和合成按键一样都落在目标进程名下，仅凭剪贴板
//! 所有者和序号区分不了（见 `clipboard.rs` 的 `target_copy_is_current`）。这里用一个
//! 独立的低级钩子线程记录目标进程范围内最近一次“可能触发复制”的真实输入：
//! 修饰键 / Insert / 菜单键，以及落在目标进程窗口上的鼠标按键。我们自己的合成按键
//! 带 [`SYNTHETIC_TAG`]，钩子据此忽略。

use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::sync::{mpsc, OnceLock};
use std::time::{Duration, Instant};
use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::*;
use windows_sys::Win32::UI::WindowsAndMessaging::*;

/// 合成键盘事件在 `dwExtraInfo` 里携带的标记，钩子看到它就当自己发的。
pub(crate) const SYNTHETIC_TAG: usize = 0x4149_544F_4C31;

static STARTED: OnceLock<bool> = OnceLock::new();
static KEY_TICK: AtomicU64 = AtomicU64::new(0);
static KEY_PID: AtomicU32 = AtomicU32::new(0);
static CLICK_TICK: AtomicU64 = AtomicU64::new(0);
static CLICK_PID: AtomicU32 = AtomicU32::new(0);

/// 启动输入监听线程；只启动一次，之后的调用返回同一个结果。
pub(crate) fn start() -> bool {
    *STARTED.get_or_init(|| {
        let (ready, waiting) = mpsc::channel::<bool>();
        let spawned = std::thread::Builder::new()
            .name("input-watch".into())
            .spawn(move || unsafe { watch(ready) });
        spawned.is_ok() && waiting.recv_timeout(Duration::from_secs(2)).unwrap_or(false)
    })
}

pub(crate) fn watching() -> bool {
    matches!(STARTED.get(), Some(true))
}

/// 进程内单调时钟（毫秒），只用来比较输入事件与兜底各阶段的先后。
pub(crate) fn now_tick() -> u64 {
    static ORIGIN: OnceLock<Instant> = OnceLock::new();
    let origin = ORIGIN.get_or_init(Instant::now);
    origin.elapsed().as_millis() as u64 + 1
}

/// 自 `since` 起，目标进程范围内是否出现过真实的复制类输入。
/// 监听未就绪时按“出现过”处理：宁可不还原，也不回滚用户自己的内容。
pub(crate) fn contended_since(since: u64, target_pid: u32) -> bool {
    if !watching() {
        return true;
    }
    input_matches(
        since,
        target_pid,
        KEY_TICK.load(Ordering::Acquire),
        KEY_PID.load(Ordering::Acquire),
        CLICK_TICK.load(Ordering::Acquire),
        CLICK_PID.load(Ordering::Acquire),
    )
}

fn input_matches(
    since: u64,
    target_pid: u32,
    key_tick: u64,
    key_pid: u32,
    click_tick: u64,
    click_pid: u32,
) -> bool {
    target_pid != 0
        && ((key_tick >= since && key_pid == target_pid)
            || (click_tick >= since && click_pid == target_pid))
}

fn copy_intent_key(vk: u32) -> bool {
    let vk = vk as u16;
    matches!(
        vk,
        VK_CONTROL
            | VK_LCONTROL
            | VK_RCONTROL
            | VK_MENU
            | VK_LMENU
            | VK_RMENU
            | VK_SHIFT
            | VK_LSHIFT
            | VK_RSHIFT
            | VK_INSERT
            | VK_APPS
    )
}

unsafe extern "system" fn keyboard_hook(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if code == HC_ACTION as i32 && matches!(wparam as u32, WM_KEYDOWN | WM_SYSKEYDOWN) {
        let event = &*(lparam as *const KBDLLHOOKSTRUCT);
        if event.dwExtraInfo != SYNTHETIC_TAG && copy_intent_key(event.vkCode) {
            let pid = window_pid(GetForegroundWindow());
            if pid != 0 {
                KEY_PID.store(pid, Ordering::Release);
                KEY_TICK.store(now_tick(), Ordering::Release);
            }
        }
    }
    CallNextHookEx(std::ptr::null_mut(), code, wparam, lparam)
}

unsafe extern "system" fn mouse_hook(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if code == HC_ACTION as i32
        && matches!(
            wparam as u32,
            WM_LBUTTONDOWN | WM_RBUTTONDOWN | WM_MBUTTONDOWN | WM_XBUTTONDOWN
        )
    {
        let event = &*(lparam as *const MSLLHOOKSTRUCT);
        let pid = window_pid(WindowFromPoint(event.pt));
        if pid != 0 {
            CLICK_PID.store(pid, Ordering::Release);
            CLICK_TICK.store(now_tick(), Ordering::Release);
        }
    }
    CallNextHookEx(std::ptr::null_mut(), code, wparam, lparam)
}

unsafe fn window_pid(window: HWND) -> u32 {
    if window.is_null() {
        return 0;
    }
    let mut pid = 0u32;
    GetWindowThreadProcessId(window, &mut pid);
    pid
}

unsafe fn watch(ready: mpsc::Sender<bool>) {
    let module = GetModuleHandleW(std::ptr::null());
    let keyboard = SetWindowsHookExW(WH_KEYBOARD_LL, Some(keyboard_hook), module, 0);
    let mouse = SetWindowsHookExW(WH_MOUSE_LL, Some(mouse_hook), module, 0);
    if keyboard.is_null() || mouse.is_null() {
        if !keyboard.is_null() {
            UnhookWindowsHookEx(keyboard);
        }
        if !mouse.is_null() {
            UnhookWindowsHookEx(mouse);
        }
        let _ = ready.send(false);
        return;
    }
    let _ = ready.send(true);
    let mut message: MSG = std::mem::zeroed();
    while GetMessageW(&mut message, std::ptr::null_mut(), 0, 0) > 0 {
        TranslateMessage(&message);
        DispatchMessageW(&message);
    }
    UnhookWindowsHookEx(keyboard);
    UnhookWindowsHookEx(mouse);
}

#[cfg(test)]
mod tests {
    use super::*;

    const TARGET: u32 = 42;
    const OTHER: u32 = 7;

    #[test]
    fn only_real_input_on_the_target_process_counts() {
        // 目标进程里的真实按键/点击发生在窗口内：算竞争。
        assert!(input_matches(100, TARGET, 100, TARGET, 0, 0));
        assert!(input_matches(100, TARGET, 0, 0, 120, TARGET));
        // 窗口之前的输入、其他进程的输入：不算。
        assert!(!input_matches(100, TARGET, 99, TARGET, 0, 0));
        assert!(!input_matches(100, TARGET, 100, OTHER, 100, OTHER));
        assert!(!input_matches(100, TARGET, 0, 0, 0, TARGET));
        // 目标进程未知时一律不认领。
        assert!(!input_matches(100, 0, 120, 0, 0, 0));
    }

    #[test]
    fn modifiers_and_menu_keys_are_copy_intents() {
        for vk in [
            VK_CONTROL,
            VK_LCONTROL,
            VK_RCONTROL,
            VK_MENU,
            VK_LMENU,
            VK_RMENU,
            VK_SHIFT,
            VK_LSHIFT,
            VK_RSHIFT,
            VK_INSERT,
            VK_APPS,
        ] {
            assert!(copy_intent_key(u32::from(vk)), "{vk}");
        }
        for vk in [
            0x41u16, // A
            0x43,    // C
            0x58,    // X
            VK_ESCAPE,
            VK_RETURN,
            VK_SPACE,
        ] {
            assert!(!copy_intent_key(u32::from(vk)), "{vk}");
        }
    }

    #[test]
    fn ticks_are_monotonic_and_never_zero() {
        let first = now_tick();
        assert_ne!(first, 0);
        assert!(now_tick() >= first);
    }
}
