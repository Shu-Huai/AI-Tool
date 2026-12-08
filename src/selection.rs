use std::collections::VecDeque;
use std::ffi::c_void;
use std::sync::{
    mpsc::{Receiver, RecvTimeoutError, Sender},
    Mutex,
};
use std::time::{Duration, Instant};
use windows::core::Interface;
use windows::Win32::Foundation::POINT;
use windows::Win32::System::{Com::*, Ole::*};
use windows::Win32::UI::Accessibility::*;

#[derive(Clone, Copy)]
pub struct Request {
    pub sequence: u64,
    pub x: i32,
    pub y: i32,
    pub source: usize,
    pub target: usize,
}

pub struct Selection {
    pub text: String,
    pub anchor: Option<(i32, i32)>,
    pub method: &'static str,
}

pub enum Outcome {
    Found(Selection),
    NoPattern,
    NoSelection,
    Protected,
    Unavailable,
}

pub struct Report {
    pub request: Request,
    pub outcome: Outcome,
    pub elapsed: Duration,
    pub window_class: String,
}

pub(crate) fn diagnostic(message: &str) {
    static RECENT: Mutex<VecDeque<String>> = Mutex::new(VecDeque::new());
    if let Ok(mut recent) = RECENT.lock() {
        let directory = std::env::temp_dir();
        let _ = std::fs::write(
            directory.join("ai-tool-selection-last.txt"),
            format!("{message}\r\n"),
        );
        remember_diagnostic(&mut recent, message);
        let _ = std::fs::write(
            directory.join("ai-tool-selection-recent.txt"),
            recent
                .iter()
                .map(String::as_str)
                .collect::<Vec<_>>()
                .join("\r\n"),
        );
    }
}

fn remember_diagnostic(recent: &mut VecDeque<String>, message: &str) {
    const PER_PROCESS: usize = 3;
    const TOTAL: usize = 24;
    let name = diagnostic_process(message);
    let mut same_process = recent
        .iter()
        .enumerate()
        .filter(|(_, entry)| diagnostic_process(entry).eq_ignore_ascii_case(name));
    if let Some((oldest, _)) = same_process.next() {
        if same_process.count() >= PER_PROCESS - 1 {
            recent.remove(oldest);
        }
    }
    if recent.len() >= TOTAL {
        recent.pop_front();
    }
    recent.push_back(message.to_owned());
}

fn diagnostic_process(message: &str) -> &str {
    message.split_once(" | ").map_or(message, |(name, _)| name)
}

#[cfg(test)]
mod diagnostics_tests {
    use super::*;

    #[test]
    fn repetitive_gestures_in_one_app_leave_other_apps_in_the_log() {
        let mut recent = VecDeque::new();
        remember_diagnostic(&mut recent, "warp.exe | 结果=无文本模式");
        remember_diagnostic(&mut recent, "DouyuLive.exe | 结果=无文本模式");
        for index in 0..20 {
            remember_diagnostic(&mut recent, &format!("Code.exe | {index}"));
        }
        assert_eq!(
            recent,
            [
                "warp.exe | 结果=无文本模式",
                "DouyuLive.exe | 结果=无文本模式",
                "Code.exe | 17",
                "Code.exe | 18",
                "Code.exe | 19"
            ]
        );
    }
}

pub fn run(requests: Receiver<Request>, reports: Sender<Report>, clipboard_owner: usize) {
    // UI Automation needs a COM-enabled worker that does not own UI windows.
    unsafe {
        let initialized = CoInitializeEx(None, COINIT_MULTITHREADED).is_ok();
        let automation = initialized.then(create_automation).flatten();
        let clipboard_cleanup = crate::clipboard::start_history_cleanup().ok();
        loop {
            let request = if crate::java_bridge::pump_if_running() {
                match requests.recv_timeout(Duration::from_millis(50)) {
                    Ok(request) => request,
                    Err(RecvTimeoutError::Timeout) => continue,
                    Err(RecvTimeoutError::Disconnected) => break,
                }
            } else {
                let Ok(request) = requests.recv() else {
                    break;
                };
                request
            };
            let started = Instant::now();
            let window = request.target as windows_sys::Win32::Foundation::HWND;
            let window_class = crate::native_edit::window_class(window);
            let source = request.source as windows_sys::Win32::Foundation::HWND;
            let process = crate::process::name(source);
            let focus = crate::native_edit::focused_control(source);
            let focus_class = focus.map_or_else(String::new, |window| {
                crate::native_edit::window_class(window)
            });
            let mut diagnostic_data =
                format!("{process} | 鼠标类={window_class} | 焦点类={focus_class}");
            let mut outcome = capture_with_fallback(
                automation.as_ref(),
                request,
                window,
                &window_class,
                focus,
                &mut diagnostic_data,
            );
            outcome = strip_object_markers(outcome);
            let native_elapsed = started.elapsed();
            if matches!(
                outcome,
                Outcome::NoPattern | Outcome::NoSelection | Outcome::Unavailable
            ) {
                let captured = clipboard_cleanup
                    .as_ref()
                    .ok_or("无法启动剪贴板历史清理")
                    .and_then(|cleanup| {
                        crate::clipboard::capture(clipboard_owner, request).map(|capture| {
                            capture.map(|capture| capture.into_report(cleanup, &process))
                        })
                    });
                match captured {
                    Ok(Some(selection)) => {
                        outcome = strip_object_markers(Outcome::Found(selection));
                    }
                    Ok(None) => diagnostic_data.push_str(" | 复制取词=无可读选区"),
                    Err(reason) => diagnostic_data.push_str(&format!(" | 复制取词={reason}")),
                }
                diagnostic_data.push_str(&format!(
                    " | 原生={} ms | 复制及恢复={} ms",
                    native_elapsed.as_millis(),
                    (started.elapsed() - native_elapsed).as_millis()
                ));
            }
            let label = match &outcome {
                Outcome::Found(value) => value.method,
                Outcome::NoPattern => "无文本模式",
                Outcome::NoSelection => "无可读选区",
                Outcome::Protected => "受保护控件",
                Outcome::Unavailable => "读取不可用或源窗口已变化",
            };
            diagnostic(&format!(
                "{diagnostic_data} | 结果={label} | {} ms",
                started.elapsed().as_millis()
            ));
            if reports
                .send(Report {
                    request,
                    outcome,
                    elapsed: started.elapsed(),
                    window_class,
                })
                .is_err()
            {
                break;
            }
        }
        drop(automation);
        if initialized {
            CoUninitialize();
        }
    }
}

fn strip_object_markers(outcome: Outcome) -> Outcome {
    let Outcome::Found(mut selection) = outcome else {
        return outcome;
    };
    selection.text.retain(|ch| ch != '\u{fffc}');
    if selection.text.chars().all(|ch| {
        ch.is_whitespace() || matches!(ch, '\u{200b}'..='\u{200f}' | '\u{feff}')
    }) {
        Outcome::NoSelection
    } else {
        Outcome::Found(selection)
    }
}

#[cfg(test)]
mod selection_text_tests {
    use super::*;

    #[test]
    fn skips_embedded_objects_and_preserves_surrounding_text() {
        let found = |text: &str| Outcome::Found(Selection {
            text: text.to_owned(),
            anchor: None,
            method: "test",
        });
        assert!(matches!(strip_object_markers(found(" \u{fffc}\u{200b}")), Outcome::NoSelection));
        let Outcome::Found(selection) = strip_object_markers(found("第一段\u{fffc}\n第二段")) else {
            panic!("有正文的选区仍应返回");
        };
        assert_eq!(selection.text, "第一段\n第二段");
    }
}

unsafe fn capture_with_fallback(
    automation: Option<&IUIAutomation>,
    request: Request,
    window: windows_sys::Win32::Foundation::HWND,
    class: &str,
    focus: Option<windows_sys::Win32::Foundation::HWND>,
    diagnostic_data: &mut String,
) -> Outcome {
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        GetAncestor, GetForegroundWindow, IsHungAppWindow, WindowFromPoint, GA_ROOT,
    };

    if GetForegroundWindow() as usize != request.source
        || GetAncestor(window, GA_ROOT) as usize != request.source
    {
        return Outcome::Unavailable;
    }
    if crate::native_edit::is_password_edit(window, class)
        || focus.is_some_and(|focus| {
            crate::native_edit::contains_point(focus, request.x, request.y)
                && crate::native_edit::is_password_edit(
                    focus,
                    &crate::native_edit::window_class(focus),
                )
        })
    {
        return Outcome::Protected;
    }
    let point = windows_sys::Win32::Foundation::POINT {
        x: request.x,
        y: request.y,
    };
    let cursor_hits_source =
        GetAncestor(WindowFromPoint(point), GA_ROOT) as usize == request.source;
    let uia = automation.map_or(Outcome::Unavailable, |automation| {
        capture(automation, request, cursor_hits_source)
    });
    if GetForegroundWindow() as usize != request.source {
        return Outcome::Unavailable;
    }
    match &uia {
        Outcome::Found(_) | Outcome::Protected => return uia,
        Outcome::NoPattern => diagnostic_data.push_str(" | UIA=无文本模式"),
        Outcome::NoSelection => diagnostic_data.push_str(" | UIA=空"),
        Outcome::Unavailable => diagnostic_data.push_str(" | UIA=不可用"),
    }
    match crate::native_edit::read_edit(window) {
        Ok(outcome) => return outcome,
        Err(reason) => diagnostic_data.push_str(&format!(" | 鼠标 Edit={reason}")),
    }
    if let Some(focus) = focus.filter(|focus| {
        *focus != window && crate::native_edit::contains_point(*focus, request.x, request.y)
    }) {
        match crate::native_edit::read_edit(focus) {
            Ok(outcome) => return outcome,
            Err(reason) => diagnostic_data.push_str(&format!(" | 焦点 Edit={reason}")),
        }
    }
    if cursor_hits_source
        && automation.is_some()
        && GetForegroundWindow() as usize == request.source
        && IsHungAppWindow(window) == 0
    {
        if let Some(outcome) = crate::ia2::capture(request.x, request.y) {
            return outcome;
        }
        diagnostic_data.push_str(" | IA2=无可读选区");
    }
    let source = request.source as windows_sys::Win32::Foundation::HWND;
    if cursor_hits_source
        && GetForegroundWindow() == source
        && crate::native_edit::window_class(source).starts_with("SunAwt")
        && IsHungAppWindow(source) == 0
    {
        if let Some(outcome) = crate::java_worker::capture(source, request.x, request.y) {
            return outcome;
        }
        diagnostic_data.push_str(" | JAB=无可读选区");
    }
    uia
}

fn create_automation() -> Option<IUIAutomation> {
    unsafe {
        let automation: IUIAutomation =
            CoCreateInstance(&CUIAutomation8, None, CLSCTX_INPROC_SERVER)
                .or_else(|_| CoCreateInstance(&CUIAutomation, None, CLSCTX_INPROC_SERVER))
                .ok()?;
        if let Ok(settings) = automation.cast::<IUIAutomation2>() {
            let _ = settings.SetConnectionTimeout(500);
            let _ = settings.SetTransactionTimeout(500);
        }
        Some(automation)
    }
}

fn capture(automation: &IUIAutomation, request: Request, cursor_hits_source: bool) -> Outcome {
    unsafe {
        let point = POINT {
            x: request.x,
            y: request.y,
        };
        let hit = cursor_hits_source
            .then(|| automation.ElementFromPoint(point).ok())
            .flatten();
        let focus = automation.GetFocusedElement().ok();
        let starts = [hit, focus];
        if starts.iter().flatten().any(is_password) {
            return Outcome::Protected;
        }
        let Ok(walker) = automation.RawViewWalker() else {
            return Outcome::Unavailable;
        };
        let mut had_pattern = false;
        for start in starts.iter().flatten() {
            let mut element = start.clone();
            for _ in 0..7 {
                if is_password(&element) {
                    return Outcome::Protected;
                }
                if let Some(pattern) = text_pattern(&element) {
                    had_pattern = true;
                    if let Some(selection) = read_ranges(&pattern, request) {
                        return Outcome::Found(selection);
                    }
                }
                let Ok(parent) = walker.GetParentElement(&element) else {
                    break;
                };
                element = parent;
            }
        }
        let deadline = Instant::now() + Duration::from_millis(100);
        for start in starts.iter().flatten() {
            if let Some(outcome) =
                child_selection(&walker, start, request, &mut had_pattern, deadline)
            {
                return outcome;
            }
        }
        for start in starts.iter().flatten() {
            if let Ok(legacy) = start.GetCurrentPatternAs::<IUIAutomationLegacyIAccessiblePattern>(
                UIA_LegacyIAccessiblePatternId,
            ) {
                if let (Ok(object), Ok(child_id)) =
                    (legacy.GetIAccessible(), legacy.CurrentChildId())
                {
                    if let Some(outcome) = crate::ia2::capture_object(object, child_id) {
                        return outcome;
                    }
                }
            }
        }
        if had_pattern {
            Outcome::NoSelection
        } else {
            Outcome::NoPattern
        }
    }
}

unsafe fn text_pattern(element: &IUIAutomationElement) -> Option<IUIAutomationTextPattern> {
    element
        .GetCurrentPatternAs::<IUIAutomationTextPattern>(UIA_TextPatternId)
        .ok()
        .or_else(|| {
            element
                .GetCurrentPatternAs::<IUIAutomationTextPattern2>(UIA_TextPattern2Id)
                .ok()?
                .cast()
                .ok()
        })
        .or_else(|| {
            element
                .GetCurrentPatternAs::<IUIAutomationTextEditPattern>(UIA_TextEditPatternId)
                .ok()?
                .cast()
                .ok()
        })
}

unsafe fn child_selection(
    walker: &IUIAutomationTreeWalker,
    start: &IUIAutomationElement,
    request: Request,
    had_pattern: &mut bool,
    deadline: Instant,
) -> Option<Outcome> {
    let mut current = start.clone();
    // Some providers expose only the container on hit/focus. Drill down along
    // the mouse's path, with a shared time budget and a bounded sibling search.
    for _ in 0..3 {
        if Instant::now() >= deadline {
            return None;
        }
        let mut child = walker.GetFirstChildElement(&current).ok()?;
        let mut matching = None;
        for _ in 0..8 {
            if Instant::now() >= deadline {
                return None;
            }
            if child.CurrentBoundingRectangle().is_ok_and(|rect| {
                request.x >= rect.left
                    && request.x < rect.right
                    && request.y >= rect.top
                    && request.y < rect.bottom
            }) {
                if is_password(&child) {
                    return Some(Outcome::Protected);
                }
                if let Some(pattern) = text_pattern(&child) {
                    *had_pattern = true;
                    if let Some(selection) = read_ranges(&pattern, request) {
                        return Some(Outcome::Found(selection));
                    }
                }
                if matching.is_none() {
                    matching = Some(child.clone());
                }
            }
            let Ok(sibling) = walker.GetNextSiblingElement(&child) else {
                break;
            };
            child = sibling;
        }
        current = matching?;
    }
    None
}

fn is_password(element: &IUIAutomationElement) -> bool {
    unsafe {
        element
            .CurrentIsPassword()
            .is_ok_and(|value| value.as_bool())
    }
}

fn read_ranges(pattern: &IUIAutomationTextPattern, request: Request) -> Option<Selection> {
    unsafe {
        let ranges = pattern.GetSelection().ok()?;
        let mut text = Vec::new();
        let mut nearest = None;
        for index in 0..ranges.Length().ok()?.min(16) {
            let Ok(range) = ranges.GetElement(index) else {
                continue;
            };
            let Ok(value) = range.GetText(16_384) else {
                continue;
            };
            let value = value.to_string();
            if value.trim().is_empty() {
                continue;
            }
            text.push(value);
            if let Ok(rectangles) = range.GetBoundingRectangles() {
                collect_anchor(rectangles, request, &mut nearest);
            }
        }
        (!text.is_empty()).then(|| Selection {
            text: text.join("\n"),
            anchor: nearest.map(|(_, x, y)| (x, y)),
            method: "UIA",
        })
    }
}

unsafe fn collect_anchor(
    array: *mut SAFEARRAY,
    request: Request,
    best: &mut Option<(f64, i32, i32)>,
) {
    if array.is_null() {
        return;
    }
    if let (Ok(low), Ok(high)) = (SafeArrayGetLBound(array, 1), SafeArrayGetUBound(array, 1)) {
        for index in (low..high.saturating_sub(2)).step_by(4).take(256) {
            let mut rect = [0.0_f64; 4];
            let valid = rect.iter_mut().enumerate().all(|(offset, number)| {
                let slot = index + offset as i32;
                SafeArrayGetElement(array, &slot, (number as *mut f64).cast::<c_void>()).is_ok()
            });
            let [left, top, width, height] = rect;
            if !valid
                || !rect.iter().all(|value| value.is_finite())
                || width <= 0.0
                || height <= 0.0
            {
                continue;
            }
            let x = f64::from(request.x).clamp(left, left + width);
            let y = f64::from(request.y).clamp(top, top + height);
            let distance = (x - f64::from(request.x)).hypot(y - f64::from(request.y));
            if best.is_none_or(|previous| distance < previous.0) {
                *best = Some((distance, x.round() as i32, (top + height).round() as i32));
            }
        }
    }
    let _ = SafeArrayDestroy(array);
}
