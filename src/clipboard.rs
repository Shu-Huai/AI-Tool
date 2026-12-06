use crate::selection::{Request, Selection};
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
    cleanup: HistoryCleanup,
}

impl CapturedSelection {
    pub fn into_report(self, cleanup: &Sender<HistoryCleanup>, process: &str) -> Selection {
        let task = HistoryCleanup {
            process: process.into(),
            ..self.cleanup
        };
        if cleanup.send(task).is_err() {
            crate::selection::diagnostic(&format!("{process} | 剪贴板历史清理线程已退出"));
        }
        self.selection
    }
}

pub(crate) struct HistoryCleanup {
    history: History,
    copied: String,
    started: i64,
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
                    task.history.remove_copy(&task.copied, task.started)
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
    unsafe {
        let source = request.source as HWND;
        if IsHungAppWindow(source) != 0
            || GetAncestor(
                WindowFromPoint(POINT {
                    x: request.x,
                    y: request.y,
                }),
                GA_ROOT,
            ) != source
            || !idle(source)
        {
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
            let result = capture_on_sta(owner as HWND, request.source as HWND);
            CoUninitialize();
            result
        })
        .map_err(|_| "无法启动剪贴板取词线程")?
        .join()
        .map_err(|_| "剪贴板取词线程异常结束")?
}

unsafe fn capture_on_sta(
    owner: HWND,
    source: HWND,
) -> Result<Option<CapturedSelection>, &'static str> {
    if !idle(source) {
        return Ok(None);
    }
    let history = History::snapshot()?;
    let mut original = Snapshot::read(owner)?;
    if !idle(source) || GetClipboardSequenceNumber() != original.sequence {
        return Ok(None);
    }
    let target_pid = window_pid(source);
    if target_pid == 0 {
        return Ok(None);
    }
    let copy_started = history_time();
    // Try the classic Copy shortcut first. Ctrl+C can interrupt a terminal
    // process, so reserve it for gestures ending over the standard text cursor.
    let first = copy_shortcut(VK_INSERT, KEYEVENTF_EXTENDEDKEY);
    let mut copied = if first {
        wait_for_copy(owner, &mut original, target_pid, Duration::from_millis(220))?
    } else {
        CopyResult::Unchanged
    };
    if matches!(copied, CopyResult::Unchanged)
        && idle(source)
        && text_cursor()
        && GetClipboardSequenceNumber() == original.sequence
        && copy_shortcut(KEY_C, 0)
    {
        copied = wait_for_copy(owner, &mut original, target_pid, Duration::from_millis(350))?;
    }
    let CopyResult::Restored(Some(copied)) = copied else {
        return Ok(None);
    };
    let text: String = copied.chars().take(MAX_SELECTION_UNITS).collect();
    // The current clipboard has already been restored while holding its lock.
    // Hand text to the UI before polling the asynchronous Win+V service.
    Ok(Some(CapturedSelection {
        selection: Selection {
            text,
            anchor: None,
            method: "剪贴板取词",
        },
        cleanup: HistoryCleanup {
            history,
            copied,
            started: copy_started,
            process: String::new(),
        },
    }))
}

enum CopyResult {
    Unchanged,
    ReplacedByAnotherApp,
    Restored(Option<String>),
}

unsafe fn wait_for_copy(
    owner: HWND,
    original: &mut Snapshot,
    target_pid: u32,
    timeout: Duration,
) -> Result<CopyResult, &'static str> {
    let deadline = Instant::now() + timeout;
    loop {
        if let Some(lock) = Lock::open(owner) {
            let sequence = GetClipboardSequenceNumber();
            if sequence != original.sequence {
                if !target_copy_is_current(
                    original.sequence,
                    sequence,
                    window_pid(GetClipboardOwner()),
                    target_pid,
                ) {
                    return Ok(CopyResult::ReplacedByAnotherApp);
                }
                let text = read_current_text();
                original.restore(&lock)?;
                return Ok(CopyResult::Restored(text));
            }
        }
        if Instant::now() >= deadline {
            return Ok(CopyResult::Unchanged);
        }
        std::thread::sleep(Duration::from_millis(5));
    }
}

fn target_copy_is_current(before: u32, current: u32, clipboard_owner: u32, target: u32) -> bool {
    before != current && target != 0 && clipboard_owner == target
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

unsafe fn text_cursor() -> bool {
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

    fn remove_copy(self, text: &str, started: i64) -> Result<(), &'static str> {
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
                if matches {
                    return if Clipboard::DeleteItemFromHistory(&item).unwrap_or(false) {
                        Ok(())
                    } else {
                        Err("无法删除临时剪贴板历史条目")
                    };
                }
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
        assert!(!target_copy_is_current(10, 10, 51, 51));
        assert!(!target_copy_is_current(10, 11, 70, 51));
        assert!(!target_copy_is_current(10, 11, 0, 51));
        assert!(target_copy_is_current(10, 11, 51, 51));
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
            cleanup: HistoryCleanup {
                history: History(None),
                copied: "选区".into(),
                started: 42,
                process: String::new(),
            },
        };
        let result = captured.into_report(&queue, "test.exe");
        assert_eq!(result.text, "选区");
        let waiting = work
            .try_recv()
            .expect("History cleanup should stay on its own queue");
        assert_eq!(waiting.copied, result.text);
        assert_eq!(waiting.process, "test.exe");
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
