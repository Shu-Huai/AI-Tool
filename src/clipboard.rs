use crate::selection::{Request, Selection};
use crate::app_compat::CopyProfile;
use std::collections::HashSet;
use std::mem::size_of;
use std::ptr::null_mut;
use std::sync::mpsc::{self, Sender};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use windows::core::HSTRING;
use windows::ApplicationModel::DataTransfer::{
    Clipboard, ClipboardHistoryItem, ClipboardHistoryItemsResultStatus, StandardDataFormats,
};
use windows::Win32::System::Com::{CoInitializeEx, CoUninitialize, COINIT_APARTMENTTHREADED};
use windows_sys::core::w;
use windows_sys::Win32::Foundation::{GetLastError, GlobalFree, SetLastError, HANDLE, HWND, POINT};
use windows_sys::Win32::Graphics::Gdi::{DeleteEnhMetaFile, DeleteMetaFile, DeleteObject};
use windows_sys::Win32::System::DataExchange::*;
use windows_sys::Win32::System::Memory::{
    GlobalAlloc, GlobalLock, GlobalSize, GlobalUnlock, GMEM_MOVEABLE, GMEM_ZEROINIT,
};
use windows_sys::Win32::System::Ole::*;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::*;
use windows_sys::Win32::UI::WindowsAndMessaging::{
    DispatchMessageW, GetAncestor, GetCursorInfo, GetForegroundWindow, GetWindowThreadProcessId,
    IsHungAppWindow, LoadCursorW, PeekMessageW, WindowFromPoint, CURSORINFO, GA_ROOT, IDC_IBEAM,
    MSG, PM_REMOVE,
};

const MAX_SELECTION_UNITS: usize = 16_384;
const KEY_C: u16 = 0x43;

pub(crate) struct CapturedSelection {
    pub selection: Selection,
    cleanup: Option<HistoryCleanup>,
}

impl CapturedSelection {
    pub fn into_report(self, cleanup: &Sender<HistoryCleanup>, process: &str) -> Selection {
        if let Some(mut task) = self.cleanup {
            task.process = process.into();
            if cleanup.send(task).is_err() {
                crate::selection::diagnostic(&format!("{process} | 剪贴板历史清理线程已退出"));
            }
        }
        self.selection
    }
}

pub(crate) struct HistoryCleanup {
    history: History,
    copied: String,
    started: i64,
    /// 把原剪贴板写回去的时刻；此后的用户复制类输入都说明新增条目属于用户。
    restored_tick: u64,
    target_pid: u32,
    process: String,
}

pub(crate) fn start_history_cleanup() -> std::io::Result<Sender<HistoryCleanup>> {
    let (sender, receiver) = mpsc::channel::<HistoryCleanup>();
    std::thread::Builder::new()
        .name("clipboard-history-cleanup".into())
        .spawn(move || unsafe {
            let com = CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok();
            while let Ok(task) = receiver.recv() {
                let result = if com.is_ok() {
                    task.history.remove_copy(
                        &task.copied,
                        task.started,
                        task.restored_tick,
                        task.target_pid,
                    )
                } else {
                    Err("无法启动剪贴板历史清理")
                };
                if let Err(reason) = result {
                    crate::selection::diagnostic(&format!(
                        "{} | 剪贴板历史清理={reason}",
                        task.process
                    ));
                }
            }
            if com.is_ok() {
                CoUninitialize();
            }
        })?;
    Ok(sender)
}

pub(crate) fn capture(
    owner: usize,
    request: Request,
) -> Result<Option<CapturedSelection>, &'static str> {
    let trace = |stage: String| {
        crate::selection::trace(&format!(
            "复制 {stage} | 源={:#x} 点=({},{}) 手势={:?}",
            request.source, request.x, request.y, request.gesture
        ))
    };
    trace("进入".into());
    unsafe {
        let source = request.source as HWND;
        let under = WindowFromPoint(POINT {
            x: request.x,
            y: request.y,
        });
        let root = GetAncestor(under, GA_ROOT);
        let hung = IsHungAppWindow(source) != 0;
        let resting = idle(source);
        trace(format!(
            "预检 | 前台={:#x} 源={:#x} 点下={:#x} 根={:#x} 挂起={hung} 空闲={resting}",
            GetForegroundWindow() as usize,
            source as usize,
            under as usize,
            root as usize,
        ));
        if hung || root != source || !resting {
            return Ok(None);
        }
    }
    // Clipboard History is a WinRT apartment-threaded class. Keep it away
    // from the UI Automation MTA and leave the application's UI thread free.
    std::thread::Builder::new()
        .name("clipboard-selection".into())
        .spawn(move || unsafe {
            CoInitializeEx(None, COINIT_APARTMENTTHREADED)
                .ok()
                .map_err(|_| "无法启动剪贴板取词线程")?;
            let result = capture_on_sta(owner as HWND, request);
            CoUninitialize();
            result
        })
        .map_err(|_| "无法启动剪贴板取词线程")?
        .join()
        .map_err(|_| "剪贴板取词线程异常结束")?
}

unsafe fn capture_on_sta(
    owner: HWND,
    request: Request,
) -> Result<Option<CapturedSelection>, &'static str> {
    let trace = |stage: &str| crate::selection::trace(&format!("复制 {stage}"));
    if !copy_target_is_idle(request) {
        trace(&format!(
            "目标不空闲 | 点下={:#x} 根={:#x} 前台={:#x}",
            WindowFromPoint(POINT { x: request.x, y: request.y }) as usize,
            GetAncestor(WindowFromPoint(POINT { x: request.x, y: request.y }), GA_ROOT) as usize,
            GetForegroundWindow() as usize,
        ));
        return Ok(None);
    }
    trace("目标空闲");
    let process = crate::process::name(request.source as HWND);
    let profile = CopyProfile::for_process(&process);
    trace(&format!(
        "目标档位 | 进程={process} 自绘光标={} 匿名所有者={} 直接复制={} 按需渲染={} 上限={}ms",
        profile.custom_cursor,
        profile.anonymous_owner,
        profile.direct_copy,
        profile.delayed_text,
        profile.deadline.as_millis(),
    ));
    let history = History::snapshot()?;
    trace("历史已备份");
    let ids: Vec<u32> = unsafe {
        let mut found = Vec::new();
        let mut id = 0;
        loop {
            id = EnumClipboardFormats(id);
            if id == 0 { break; }
            found.push(id);
        }
        found
    };
    let mut original = Snapshot::read(owner)?;
    trace(&format!(
        "原剪贴板已备份 | 序号={} 格式={ids:?}",
        original.sequence
    ));
    if !copy_target_is_idle(request) || GetClipboardSequenceNumber() != original.sequence {
        trace(&format!(
            "备份后变化 | 空闲={} 序号={} 期望={}",
            copy_target_is_idle(request),
            GetClipboardSequenceNumber(),
            original.sequence
        ));
        return Ok(None);
    }
    let target_pid = window_pid(request.source as HWND);
    if target_pid == 0 {
        trace("目标进程号为空");
        return Ok(None);
    }
    trace(&format!("目标进程={target_pid}"));
    // 手势完成之后用户已经自己动手（按过修饰键 / 菜单键，或在目标窗口上点了鼠标）：
    // 这次兜底整体让位，不发送合成按键、不还原剪贴板、不清理历史。
    if crate::input_watch::contended_since(request.input_tick, target_pid) {
        trace("放弃：手势后出现用户复制类输入");
        return Ok(None);
    }
    let copy_started = history_time();
    // Try the classic Copy shortcut first. Ctrl+C can interrupt a terminal
    // process, so reserve it for gestures ending over the standard text cursor.
    // Acrobat 这类只认 Ctrl+C 的应用直接跳过它，免得把 Insert 当成插入操作。
    let mut copied = if profile.direct_copy {
        trace("跳过 Ctrl+Insert | 该应用只认 Ctrl+C");
        CopyResult::Unchanged
    } else {
        let first = copy_shortcut(VK_INSERT, KEYEVENTF_EXTENDEDKEY);
        trace(&format!("Ctrl+Insert 已发送={first}"));
        if first {
            wait_for_copy(
                owner,
                &mut original,
                target_pid,
                &profile,
                Duration::from_millis(220),
                request.input_tick,
            )?
        } else {
            CopyResult::Unchanged
        }
    };
    trace(&format!("首次结果={}", copied.label()));
    if matches!(copied, CopyResult::Unchanged)
        && !crate::input_watch::contended_since(request.input_tick, target_pid)
        && copy_target_is_idle(request)
        && (profile.direct_copy || text_cursor())
        && GetClipboardSequenceNumber() == original.sequence
        && copy_shortcut(KEY_C, 0)
    {
        trace("Ctrl+C 已发送");
        copied = wait_for_copy(
            owner,
            &mut original,
            target_pid,
            &profile,
            if profile.direct_copy {
                profile.deadline
            } else {
                Duration::from_millis(350)
            },
            request.input_tick,
        )?;
        trace(&format!("二次结果={}", copied.label()));
    } else {
        trace(&format!(
            "未试 Ctrl+C | 空闲={} 文本光标={} 序号={} 期望={}",
            copy_target_is_idle(request),
            text_cursor(),
            GetClipboardSequenceNumber(),
            original.sequence
        ));
    }
    let (copied, restored_tick) = match copied {
        CopyResult::Restored { text: Some(text), restored_tick } => (text, Some(restored_tick)),
        // 用户在窗口里自己复制/操作过：剪贴板归用户，不还原也不删历史。
        // 期间确实读到了文本（多半就是用户复制的内容）时仍作为取词结果返回。
        CopyResult::UserContended(Some(text)) => {
            trace("放弃还原：窗口内出现用户复制类输入");
            (text, None)
        }
        _ => {
            trace("放弃：目标未写入可读文本");
            return Ok(None);
        }
    };
    let text: String = copied.chars().take(MAX_SELECTION_UNITS).collect();
    // The current clipboard has already been restored while holding its lock.
    // Hand text to the UI before polling the asynchronous Win+V service.
    let cleanup = restored_tick.map(|restored_tick| HistoryCleanup {
        history,
        copied,
        started: copy_started,
        restored_tick,
        target_pid,
        process: String::new(),
    });
    Ok(Some(CapturedSelection {
        selection: Selection {
            text,
            anchor: None,
            method: "剪贴板取词",
        },
        cleanup,
    }))
}

enum CopyResult {
    Unchanged,
    ReplacedByAnotherApp,
    /// 我们自己合成的复制：剪贴板已恢复成快照，`restored_tick` 是恢复时刻。
    Restored { text: Option<String>, restored_tick: u64 },
    /// 窗口内出现了用户自己的复制类输入：剪贴板不还原、历史不清理。
    UserContended(Option<String>),
}

impl CopyResult {
    fn label(&self) -> String {
        match self {
            CopyResult::Unchanged => "无变化".to_owned(),
            CopyResult::ReplacedByAnotherApp => "被其他进程写入".to_owned(),
            CopyResult::Restored { text: Some(text), .. } => {
                format!("已恢复，得 {} 字符", text.chars().count())
            }
            CopyResult::Restored { text: None, .. } => "已恢复，但无文本".to_owned(),
            CopyResult::UserContended(Some(text)) => {
                format!("用户输入竞争，未还原，得 {} 字符", text.chars().count())
            }
            CopyResult::UserContended(None) => "用户输入竞争，未还原".to_owned(),
        }
    }
}

unsafe fn wait_for_copy(
    owner: HWND,
    original: &mut Snapshot,
    target_pid: u32,
    profile: &CopyProfile,
    timeout: Duration,
    gesture_tick: u64,
) -> Result<CopyResult, &'static str> {
    let deadline = Instant::now() + timeout;
    let mut changed = false;
    loop {
        let contended = changed && crate::input_watch::contended_since(gesture_tick, target_pid);
        if let Some(lock) = Lock::open(owner) {
            let sequence = GetClipboardSequenceNumber();
            if sequence != original.sequence {
                let clipboard_owner = window_pid(GetClipboardOwner());
                if !changed {
                    changed = true;
                    crate::selection::trace(&format!(
                        "复制等待 | 序号 {}→{} 剪贴板所有者进程={clipboard_owner} 目标进程={target_pid}",
                        original.sequence, sequence,
                    ));
                    if !target_copy_is_current(
                        original.sequence,
                        sequence,
                        clipboard_owner,
                        target_pid,
                        profile,
                    ) {
                        return Ok(CopyResult::ReplacedByAnotherApp);
                    }
                }
                let text = read_current_text().filter(|text| !text.is_empty() || !profile.delayed_text);
                if text.is_none() && profile.delayed_text {
                    // 按需渲染：格式挂上了但正文还没渲染；等读者请求、目标交出
                    // 文本之前一直重试，剪贴板可能整段时间被目标占着打不开。
                    crate::selection::trace("复制等待 | 序号已变，正文尚未渲染，继续等待");
                }
                let Some(text) = text else {
                    if crate::input_watch::contended_since(gesture_tick, target_pid) {
                        // 目标占过剪贴板但没给出正文，而窗口内已经出现用户自己的
                        // 复制类输入：不还原，剪贴板保持目标刚写下的内容。
                        return Ok(CopyResult::UserContended(None));
                    }
                    std::thread::sleep(Duration::from_millis(10));
                    if Instant::now() >= deadline {
                        if crate::input_watch::contended_since(gesture_tick, target_pid) {
                            return Ok(CopyResult::UserContended(None));
                        }
                        let restored_tick = crate::input_watch::now_tick();
                        let _ = original.restore(&lock);
                        return Ok(CopyResult::Restored { text: None, restored_tick });
                    }
                    continue;
                };
                // 读到文本之后、还原之前再确认一次：这期间用户自己按了复制、
                // 或剪贴板又被写过，就不能把用户的内容回滚成旧快照。
                let sequence_after_read = GetClipboardSequenceNumber();
                let contended_after_read =
                    crate::input_watch::contended_since(gesture_tick, target_pid);
                if contended_after_read || sequence_after_read != sequence {
                    crate::selection::trace(&format!(
                        "复制等待 | 读后不再还原 | 序号 {sequence}→{sequence_after_read} 用户输入={contended_after_read}"
                    ));
                    return Ok(CopyResult::UserContended(Some(text)));
                }
                let restored_tick = crate::input_watch::now_tick();
                original.restore(&lock)?;
                crate::selection::trace(&format!(
                    "复制等待 | 已恢复原剪贴板，文本长度={}",
                    text.chars().count()
                ));
                return Ok(CopyResult::Restored { text: Some(text), restored_tick });
            }
        }
        if contended {
            crate::selection::trace("复制等待 | 窗口内出现用户复制类输入，停止等待且不还原");
            return Ok(CopyResult::UserContended(None));
        }
        if Instant::now() >= deadline {
            if changed {
                // 目标占过剪贴板但最终没给出正文：把备份放回去，别把一次
                // 没结果的复制留在用户的剪贴板里。
                if crate::input_watch::contended_since(gesture_tick, target_pid) {
                    return Ok(CopyResult::UserContended(None));
                }
                if let Some(lock) = Lock::open(owner) {
                    let restored_tick = crate::input_watch::now_tick();
                    let _ = original.restore(&lock);
                    return Ok(CopyResult::Restored { text: None, restored_tick });
                }
            }
            return Ok(CopyResult::Unchanged);
        }
        std::thread::sleep(Duration::from_millis(5));
    }
}

fn target_copy_is_current(
    before: u32,
    current: u32,
    clipboard_owner: u32,
    target: u32,
    profile: &CopyProfile,
) -> bool {
    // 多数应用用某个窗口打开剪贴板，所有者进程就是目标进程；Acrobat 这类用
    // OpenClipboard(NULL)，所有者是空的，此时只认「刚刚被写入过」。
    before != current
        && target != 0
        && (clipboard_owner == target || (profile.anonymous_owner && clipboard_owner == 0))
}

/// 历史里一条新增文本是否就是这次兜底复制留下的临时条目。
///
/// - `before`：复制前的历史条目 id；
/// - `recorded_at` / `restored_tick`：条目录入历史与我们把剪贴板写回去的时刻；
///   录入晚于写回且之后用户没有动过输入时，说明是历史服务延后收录的同一份临时内容；
/// - `contended`：写回之后用户在目标应用里出现过复制类输入，此后新增的任何条目都归用户。
fn entry_is_temporary_copy(
    before: &HashSet<HSTRING>,
    id: &HSTRING,
    content_matches: bool,
    recorded_at: i64,
    started: i64,
    restored_tick: u64,
    recorded_tick: Option<u64>,
    contended: bool,
) -> bool {
    if content_matches && !before.contains(id) && recorded_at >= started.saturating_sub(200_000) {
        let recorded_after_restore =
            recorded_tick.is_some_and(|tick| tick >= restored_tick);
        if recorded_after_restore {
            !contended
        } else {
            true
        }
    } else {
        false
    }
}

unsafe fn copy_target_is_idle(request: Request) -> bool {
    let source = request.source as HWND;
    let target = WindowFromPoint(POINT {
        x: request.x,
        y: request.y,
    });
    !target.is_null()
        && GetAncestor(target, GA_ROOT) == source
        && !crate::remote_window::contains(target)
        && !crate::native_edit::focused_control(source)
            .is_some_and(|focus| focus != target && crate::remote_window::contains(focus))
        && idle(source)
}

unsafe fn idle(source: HWND) -> bool {
    GetForegroundWindow() == source
        && [
            VK_CONTROL, VK_MENU, VK_SHIFT, VK_LWIN, VK_RWIN, VK_LBUTTON, VK_RBUTTON, VK_MBUTTON,
            VK_INSERT, KEY_C,
        ]
        .iter()
        .all(|key| GetAsyncKeyState(i32::from(*key)) >= 0)
}

unsafe fn window_pid(window: HWND) -> u32 {
    let mut pid = 0;
    GetWindowThreadProcessId(window, &mut pid);
    pid
}

pub(crate) unsafe fn text_cursor() -> bool {
    let mut info = CURSORINFO {
        cbSize: size_of::<CURSORINFO>() as u32,
        ..Default::default()
    };
    GetCursorInfo(&mut info) != 0
        && !info.hCursor.is_null()
        && info.hCursor == LoadCursorW(null_mut(), IDC_IBEAM)
}

unsafe fn copy_shortcut(key: u16, flags: u32) -> bool {
    let input = |key, flags| INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT {
                wVk: key,
                dwFlags: flags,
                // 低级钩子按这个标记认出我们合成的按键；用户自己的输入没有它。
                dwExtraInfo: crate::input_watch::SYNTHETIC_TAG as usize,
                ..Default::default()
            },
        },
    };
    let events = [
        input(VK_CONTROL, 0),
        input(key, flags),
        input(key, flags | KEYEVENTF_KEYUP),
        input(VK_CONTROL, KEYEVENTF_KEYUP),
    ];
    let inserted = SendInput(
        events.len() as u32,
        events.as_ptr(),
        size_of::<INPUT>() as i32,
    ) as usize;
    if inserted != 0 && inserted < events.len() {
        // Release only keys we may have pressed. Never queue another copy.
        let release = if inserted == 2 {
            &events[2..]
        } else {
            &events[3..]
        };
        SendInput(
            release.len() as u32,
            release.as_ptr(),
            size_of::<INPUT>() as i32,
        );
    }
    inserted != 0
}

struct Lock;

impl Lock {
    unsafe fn open(owner: HWND) -> Option<Self> {
        (OpenClipboard(owner) != 0).then_some(Self)
    }
}

impl Drop for Lock {
    fn drop(&mut self) {
        unsafe { CloseClipboard() };
    }
}

struct Format {
    id: u32,
    data: HANDLE,
}

impl Format {
    unsafe fn duplicate(id: u32) -> Option<Self> {
        // Owner-rendered display formats and private handles cannot safely be
        // transferred to a different clipboard owner by duplicating a handle.
        if id == CF_OWNERDISPLAY as u32 || (0x0200..=0x02ff).contains(&id) {
            return None;
        }
        if id >= 0xc000 {
            let mut name = [0u16; 256];
            let len =
                GetClipboardFormatNameW(id, name.as_mut_ptr(), name.len() as i32).max(0) as usize;
            let name = String::from_utf16_lossy(&name[..len]);
            if matches!(
                name.as_str(),
                "FileContents" | "Embedded Object" | "Embed Source" | "Link Source"
            ) {
                return None;
            }
        }
        let source = GetClipboardData(id);
        if source.is_null() {
            return None;
        }
        let data = OleDuplicateData(source, id as u16, GMEM_MOVEABLE);
        (!data.is_null()).then_some(Self { id, data })
    }

    unsafe fn transfer(&mut self) -> bool {
        if SetClipboardData(self.id, self.data).is_null() {
            return false;
        }
        self.data = null_mut();
        true
    }
}

impl Drop for Format {
    fn drop(&mut self) {
        if self.data.is_null() {
            return;
        }
        unsafe {
            match self.id as u16 {
                CF_BITMAP | CF_DSPBITMAP | CF_PALETTE => {
                    DeleteObject(self.data);
                }
                CF_ENHMETAFILE | CF_DSPENHMETAFILE => {
                    DeleteEnhMetaFile(self.data);
                }
                CF_METAFILEPICT | CF_DSPMETAFILEPICT => {
                    let picture = GlobalLock(self.data).cast::<METAFILEPICT>();
                    if !picture.is_null() {
                        DeleteMetaFile((*picture).hMF);
                        GlobalUnlock(self.data);
                    }
                    GlobalFree(self.data);
                }
                _ => {
                    GlobalFree(self.data);
                }
            }
        }
    }
}

struct Snapshot {
    formats: Vec<Format>,
    history_exclusion: Option<Format>,
    sequence: u32,
}

impl Snapshot {
    unsafe fn read(owner: HWND) -> Result<Self, &'static str> {
        let _lock = Lock::open(owner).ok_or("剪贴板忙")?;
        let mut formats = Vec::new();
        let mut id = 0;
        loop {
            SetLastError(0);
            id = EnumClipboardFormats(id);
            if id == 0 {
                if GetLastError() != 0 {
                    return Err("无法枚举原剪贴板");
                }
                break;
            }
            formats.push(Format::duplicate(id).ok_or("原剪贴板格式无法完整备份")?);
        }
        let exclude_id =
            RegisterClipboardFormatW(w!("ExcludeClipboardContentFromMonitorProcessing"));
        let history_exclusion =
            if !formats.is_empty() && !formats.iter().any(|entry| entry.id == exclude_id) {
                let data = GlobalAlloc(GMEM_MOVEABLE | GMEM_ZEROINIT, size_of::<u32>());
                if exclude_id == 0 || data.is_null() {
                    if !data.is_null() {
                        GlobalFree(data);
                    }
                    return Err("无法准备剪贴板历史排除标记");
                }
                Some(Format {
                    id: exclude_id,
                    data,
                })
            } else {
                None
            };
        Ok(Self {
            formats,
            history_exclusion,
            sequence: GetClipboardSequenceNumber(),
        })
    }

    unsafe fn restore(&mut self, _lock: &Lock) -> Result<(), &'static str> {
        if EmptyClipboard() == 0 {
            return Err("无法清除临时复制项");
        }
        let mut complete = true;
        if let Some(flag) = self.history_exclusion.as_mut() {
            complete &= flag.transfer();
        }
        for format in &mut self.formats {
            complete &= format.transfer();
        }
        if complete {
            Ok(())
        } else {
            Err("存在无法恢复的剪贴板格式")
        }
    }
}

unsafe fn read_current_text() -> Option<String> {
    let data = GetClipboardData(CF_UNICODETEXT as u32);
    if data.is_null() {
        return None;
    }
    let address = GlobalLock(data).cast::<u16>();
    if address.is_null() {
        return None;
    }
    let units = std::slice::from_raw_parts(address, GlobalSize(data) / size_of::<u16>());
    let text =
        String::from_utf16_lossy(units.split(|value| *value == 0).next().unwrap_or_default());
    GlobalUnlock(data);
    Some(text)
}

struct History(Option<HashSet<HSTRING>>);

impl History {
    fn snapshot() -> Result<Self, &'static str> {
        if !Clipboard::IsHistoryEnabled().map_err(|_| "无法确认剪贴板历史状态")? {
            return Ok(Self(None));
        }
        let entries = history_items()?;
        let ids = entries
            .iter()
            .map(|item| item.Id().map_err(|_| "无法核对剪贴板历史条目"))
            .collect::<Result<_, _>>()?;
        Ok(Self(Some(ids)))
    }

    fn remove_copy(self, text: &str, started: i64, restored_tick: u64, target_pid: u32) -> Result<(), &'static str> {
        let Some(before) = self.0 else {
            return Ok(());
        };
        let expected = HSTRING::from(text);
        let format = StandardDataFormats::Text().map_err(|_| "无法识别历史文本")?;
        // Clipboard History monitors updates asynchronously and may never record
        // a value that was replaced before the service opened the clipboard.
        for delay in [0, 35, 80, 180, 300] {
            if delay != 0 {
                std::thread::sleep(Duration::from_millis(delay));
            }
            let contended = crate::input_watch::contended_since(restored_tick, target_pid);
            let scan_tick = crate::input_watch::now_tick();
            for item in history_items()? {
                let id = item.Id().map_err(|_| "无法核对剪贴板历史条目")?;
                let time = item
                    .Timestamp()
                    .map_err(|_| "无法核对剪贴板历史时间")?
                    .UniversalTime;
                if before.contains(&id) || time < started.saturating_sub(200_000) {
                    continue;
                }
                let content = item.Content().map_err(|_| "无法识别新增的历史条目")?;
                let matches = if content.Contains(&format).unwrap_or(false) {
                    let operation = content
                        .GetTextAsync()
                        .map_err(|_| "无法比较临时剪贴板记录")?;
                    wait_result(
                        || operation.Status().map(|status| status.0 != 0),
                        || operation.GetResults(),
                    )? == expected
                } else {
                    false
                };
                let temporary = entry_is_temporary_copy(
                    &before,
                    &id,
                    matches,
                    time,
                    started,
                    restored_tick,
                    Some(scan_tick),
                    contended,
                );
                if temporary {
                    // 删除前再确认一次用户没有新的复制类输入，防止扫描期间用户刚复制的
                    // 同文本条目被当成临时条目删掉。
                    if crate::input_watch::contended_since(restored_tick, target_pid) {
                        return Ok(());
                    }
                    return if Clipboard::DeleteItemFromHistory(&item).unwrap_or(false) {
                        Ok(())
                    } else {
                        Err("无法删除临时剪贴板历史条目")
                    };
                }
            }
            if crate::input_watch::contended_since(restored_tick, target_pid) {
                // 写回之后用户已经复制过：此后新增的条目都是用户的，不再扫描。
                return Ok(());
            }
        }
        Ok(())
    }
}

fn history_time() -> i64 {
    const EPOCH_OFFSET: i64 = 116_444_736_000_000_000;
    let elapsed = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default();
    EPOCH_OFFSET + (elapsed.as_nanos() / 100) as i64
}

fn history_items() -> Result<Vec<ClipboardHistoryItem>, &'static str> {
    let operation = Clipboard::GetHistoryItemsAsync().map_err(|_| "无法读取剪贴板历史元数据")?;
    let result = wait_result(
        || operation.Status().map(|status| status.0 != 0),
        || operation.GetResults(),
    )?;
    if result.Status().ok() != Some(ClipboardHistoryItemsResultStatus::Success) {
        return Err("Windows 未允许读取剪贴板历史");
    }
    let items = result.Items().map_err(|_| "无法查询剪贴板历史")?;
    let count = items.Size().map_err(|_| "无法查询剪贴板历史数量")?;
    (0..count)
        .map(|index| items.GetAt(index).map_err(|_| "剪贴板历史在查询时发生变化"))
        .collect()
}

fn wait_result<T>(
    ready: impl Fn() -> windows::core::Result<bool>,
    result: impl FnOnce() -> windows::core::Result<T>,
) -> Result<T, &'static str> {
    let deadline = Instant::now() + Duration::from_millis(650);
    while !ready().map_err(|_| "无法查询 Windows 剪贴板历史状态")? {
        if Instant::now() >= deadline {
            return Err("Windows 剪贴板历史查询超时");
        }
        unsafe {
            let mut message: MSG = std::mem::zeroed();
            while PeekMessageW(&mut message, null_mut(), 0, 0, PM_REMOVE) != 0 {
                DispatchMessageW(&message);
            }
        }
        std::thread::sleep(Duration::from_millis(4));
    }
    result().map_err(|_| "Windows 剪贴板历史操作失败")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn restores_only_after_a_clipboard_write_from_the_target_app() {
        let strict = CopyProfile::STANDARD;
        assert!(!target_copy_is_current(10, 10, 51, 51, &strict));
        assert!(!target_copy_is_current(10, 11, 70, 51, &strict));
        assert!(!target_copy_is_current(10, 11, 0, 51, &strict));
        assert!(target_copy_is_current(10, 11, 51, 51, &strict));
        // Acrobat 用 OpenClipboard(NULL) 写剪贴板：所有者为空也要认。
        let anonymous = CopyProfile::for_process("Acrobat.exe");
        assert!(target_copy_is_current(10, 11, 0, 51, &anonymous));
        assert!(!target_copy_is_current(10, 11, 70, 51, &anonymous));
    }

    #[test]
    fn hands_back_text_while_history_cleanup_is_still_queued() {
        let (queue, work) = mpsc::channel();
        let captured = CapturedSelection {
            selection: Selection {
                text: "选区".into(),
                anchor: None,
                method: "剪贴板取词",
            },
            cleanup: Some(HistoryCleanup {
                history: History(None),
                copied: "选区".into(),
                started: 42,
                restored_tick: 50,
                target_pid: 7,
                process: String::new(),
            }),
        };
        let result = captured.into_report(&queue, "test.exe");
        assert_eq!(result.text, "选区");
        let waiting = work
            .try_recv()
            .expect("History cleanup should stay on its own queue");
        assert_eq!(waiting.copied, result.text);
        assert_eq!(waiting.process, "test.exe");
        assert_eq!(waiting.restored_tick, 50);
        assert_eq!(waiting.target_pid, 7);
    }

    #[test]
    fn a_copy_taken_over_by_user_input_does_not_queue_history_cleanup() {
        let (queue, work) = mpsc::channel();
        let captured = CapturedSelection {
            selection: Selection {
                text: "用户自己的选区".into(),
                anchor: None,
                method: "剪贴板取词",
            },
            cleanup: None,
        };
        let result = captured.into_report(&queue, "test.exe");
        assert_eq!(result.text, "用户自己的选区");
        assert!(work.try_recv().is_err(), "contended copy must not touch history");
    }

    #[test]
    fn only_new_matching_entries_before_user_input_look_temporary() {
        let before: HashSet<HSTRING> = ["old".into()].into_iter().collect();
        let fresh: HSTRING = "tmp".into();
        let known: HSTRING = "old".into();
        let started = 10_000_000;
        // 新条目、内容一致：是我方临时复制，可以删。
        assert!(entry_is_temporary_copy(
            &before, &fresh, true, started, started, 50, Some(60), false
        ));
        // 复制前就有的条目、内容不同、时间戳早于本次复制：都不能动。
        assert!(!entry_is_temporary_copy(
            &before, &known, true, started, started, 50, Some(60), false
        ));
        assert!(!entry_is_temporary_copy(
            &before, &fresh, false, started, started, 50, Some(60), false
        ));
        assert!(!entry_is_temporary_copy(
            &before, &fresh, true, started - 1_000_000, started, 50, Some(60), false
        ));
        // 写回之后用户已有复制类输入：任何新增同文本条目都归用户，不能删。
        assert!(!entry_is_temporary_copy(
            &before, &fresh, true, started, started, 50, Some(60), true
        ));
        // 录入早于写回（不可能是用户写回之后的复制）：仍是临时条目。
        assert!(entry_is_temporary_copy(
            &before, &fresh, true, started, started, 50, Some(40), true
        ));
    }

    #[test]
    #[ignore = "uses the interactive Windows clipboard for a synthetic round trip"]
    fn restores_the_current_clipboard_after_copying_a_sample() {
        use windows_sys::Win32::UI::WindowsAndMessaging::{
            CreateWindowExW, DestroyWindow, WS_POPUP,
        };

        unsafe {
            let window = CreateWindowExW(
                0,
                w!("Static"),
                w!("Clipboard verifier"),
                WS_POPUP,
                0,
                0,
                0,
                0,
                null_mut(),
                null_mut(),
                null_mut(),
                std::ptr::null(),
            );
            assert!(!window.is_null(), "Could not create clipboard owner");
            let mut original =
                Snapshot::read(window).expect("Could not save all current clipboard formats");
            let format_ids: Vec<_> = original.formats.iter().map(|format| format.id).collect();
            let lock = Lock::open(window).expect("Clipboard is in use");
            let before = read_current_text();
            let exclude_id =
                RegisterClipboardFormatW(w!("ExcludeClipboardContentFromMonitorProcessing"));
            let mut flag = Format {
                id: exclude_id,
                data: GlobalAlloc(GMEM_MOVEABLE | GMEM_ZEROINIT, 4),
            };
            let sample = "Selection fixture 中文";
            let units: Vec<_> = sample.encode_utf16().chain([0]).collect();
            let mut text = Format {
                id: CF_UNICODETEXT as u32,
                data: GlobalAlloc(GMEM_MOVEABLE, units.len() * 2),
            };
            let address = GlobalLock(text.data).cast::<u16>();
            assert!(exclude_id != 0 && !flag.data.is_null() && !address.is_null());
            address.copy_from_nonoverlapping(units.as_ptr(), units.len());
            GlobalUnlock(text.data);

            assert_ne!(EmptyClipboard(), 0);
            let written = flag.transfer() && text.transfer();
            let copied = read_current_text();
            let restored = original.restore(&lock);
            let after = read_current_text();
            drop(lock);
            let recovered =
                Snapshot::read(window).expect("Could not verify the restored clipboard formats");
            assert!(written);
            assert_eq!(copied.as_deref(), Some(sample));
            assert!(restored.is_ok());
            assert!(before == after, "The old text was not restored");
            assert!(format_ids
                .iter()
                .all(|id| recovered.formats.iter().any(|format| format.id == *id)));
            DestroyWindow(window);
        }
    }
}
