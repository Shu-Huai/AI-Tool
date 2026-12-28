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

/// 这次手势是怎么选起来的。三种手势对「文本在哪」的判定不一样：
/// 拖选看两端之间的选区，双击只认落点下面那一个词，三击认落点所在的整行/整段。
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Gesture {
    Drag,
    DoubleClick,
    TripleClick,
}

#[derive(Clone, Copy)]
pub struct Request {
    pub sequence: u64,
    pub x: i32,
    pub y: i32,
    pub source: usize,
    pub target: usize,
    pub gesture: Gesture,
    /// 按下时鼠标是 I 型光标：点位下面是可选中文本。
    pub text_cursor: bool,
    /// 手势完成那一刻的 tick（input_watch::now_tick）；此后的用户复制类输入
    /// 都会让剪贴板兜底放弃还原与历史清理。
    pub input_tick: u64,
}

impl Request {
    fn point(self) -> POINT {
        POINT {
            x: self.x,
            y: self.y,
        }
    }
}

/// 复制快捷键能不能当回退用。拖选本来就是选中了再复制，可以发；
/// 连击只有在落点是文本（I 型光标）时才能发，否则会打断目标应用。
/// 光标由目标应用自己画面成的（Acrobat 这类，见 `app_compat`）不适用光标判定：
/// 它的页面永远是普通箭头，按光标判就再也发不出复制。
fn copy_fallback_allowed(request: &Request, process: &str) -> bool {
    let profile = crate::app_compat::CopyProfile::for_process(process);
    match request.gesture {
        Gesture::Drag => true,
        Gesture::DoubleClick | Gesture::TripleClick => request.text_cursor || profile.custom_cursor,
    }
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
    Excluded,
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

/// 临时诊断追踪：只有设置 `AI_TOOL_SELECTION_TRACE` 时才写盘。
/// 与 `diagnostic` 的区别是它记录取词各阶段的分支判断，用来定位某个应用
/// 在哪一步丢掉了选区；正常运行不产生任何 I/O。
pub(crate) fn trace(message: &str) {
    if std::env::var_os("AI_TOOL_SELECTION_TRACE").is_none() {
        return;
    }
    use std::io::Write;
    let path = std::env::temp_dir().join("ai-tool-selection-trace.txt");
    if let Ok(mut file) = std::fs::OpenOptions::new().create(true).append(true).open(path) {
        let _ = writeln!(file, "{message}");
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
    if !crate::input_watch::start() {
        diagnostic("输入监视不可用，剪贴板兜底已禁用");
    }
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
            if crate::remote_window::contains(window) {
                if reports
                    .send(Report {
                        request,
                        outcome: Outcome::Excluded,
                        elapsed: started.elapsed(),
                        window_class,
                    })
                    .is_err()
                {
                    break;
                }
                continue;
            }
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
                // 双击只认落点本身：不是文本（没有 I 型光标）就不朝目标发复制快捷键，
                // 在按钮、列表条目上发 Ctrl+Insert 会打断目标应用。
                if copy_fallback_allowed(&request, &process) {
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
                } else {
                    diagnostic_data.push_str(" | 复制取词=非文本点位，已跳过");
                }
            }
            let label = match &outcome {
                Outcome::Found(value) => value.method,
                Outcome::NoPattern => "无文本模式",
                Outcome::NoSelection => "无可读选区",
                Outcome::Protected => "受保护控件",
                Outcome::Excluded => "已跳过远程控制窗口",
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
    use windows::Win32::System::Variant::VT_R8;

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

    #[test]
    fn an_ancestor_must_cover_every_selected_range_without_filling_gaps() {
        let covers = |outer: &(i32, i32), inner: &(i32, i32)| {
            outer.0 <= inner.0 && outer.1 >= inner.1
        };
        assert!(ranges_covered(&[(1, 32)], &[(18, 32)], covers));
        assert!(ranges_covered(&[(1, 8), (18, 32)], &[(3, 7), (20, 32)], covers));
        assert!(!ranges_covered(&[(1, 8), (18, 32)], &[(3, 25)], covers));
        assert!(!ranges_covered(&[(18, 32)], &[(1, 8), (18, 32)], covers));
    }

    #[test]
    fn a_selection_rectangle_answers_whether_it_covers_the_click() {
        let word = [100.0, 50.0, 40.0, 18.0];
        assert!(point_on_rectangle(POINT { x: 120, y: 60 }, word));
        assert!(point_on_rectangle(POINT { x: 100, y: 50 }, word));
        assert!(point_on_rectangle(POINT { x: 141, y: 69 }, word));
        assert!(!point_on_rectangle(POINT { x: 160, y: 60 }, word));
        assert!(!point_on_rectangle(POINT { x: 120, y: 80 }, word));
        assert!(!point_on_rectangle(POINT { x: 120, y: 60 }, [0.0; 4]));
    }

    fn rectangle_array(lower_bound: i32, rectangles: &[[f64; 4]]) -> *mut SAFEARRAY {
        let count = (rectangles.len() * 4) as u32;
        let array = unsafe { SafeArrayCreateVector(VT_R8, lower_bound, count) };
        assert!(!array.is_null(), "无法创建测试用的 SAFEARRAY");
        for (index, value) in rectangles.iter().flatten().enumerate() {
            let slot = lower_bound + index as i32;
            unsafe {
                SafeArrayPutElement(array, &slot, (value as *const f64).cast::<c_void>())
                    .expect("写入测试矩形");
            }
        }
        array
    }

    #[test]
    fn rectangles_are_read_from_whatever_lower_bound_the_array_uses() {
        let rectangles = [[100.0, 50.0, 40.0, 18.0], [100.0, 74.0, 260.0, 18.0]];
        for lower_bound in [0, 1] {
            let array = rectangle_array(lower_bound, &rectangles);
            let mut found = Vec::new();
            unsafe { scan_rectangles(array, |rectangle| found.push(rectangle)) };
            assert_eq!(found, rectangles, "下界 {lower_bound} 的数组要整组读出");
        }
    }

    #[test]
    fn the_anchor_sits_below_the_line_under_the_click() {
        let array = rectangle_array(0, &[[100.0, 50.0, 40.0, 18.0], [100.0, 74.0, 260.0, 18.0]]);
        let request = Request {
            sequence: 1,
            x: 300,
            y: 80,
            source: 0,
            target: 0,
            gesture: Gesture::Drag,
            text_cursor: true,
            input_tick: 1,
        };
        let mut best = None;
        unsafe { collect_anchor(array, request, &mut best) };
        // 落点在第二行里：横坐标夹到这一行，纵坐标取这一行的底边，浮条才贴在手底下。
        assert_eq!(best.map(|(_, x, y)| (x, y)), Some((300, 92)));
    }

    #[test]
    fn a_click_chain_may_only_copy_when_the_click_is_on_text() {
        let request = |gesture, text_cursor| Request {
            sequence: 1,
            x: 10,
            y: 10,
            source: 1,
            target: 2,
            gesture,
            text_cursor,
            input_tick: 1,
        };
        assert!(copy_fallback_allowed(&request(Gesture::Drag, false), "Code.exe"));
        assert!(copy_fallback_allowed(&request(Gesture::DoubleClick, true), "Code.exe"));
        assert!(!copy_fallback_allowed(&request(Gesture::DoubleClick, false), "Code.exe"));
        assert!(copy_fallback_allowed(&request(Gesture::TripleClick, true), "Code.exe"));
        assert!(!copy_fallback_allowed(&request(Gesture::TripleClick, false), "Code.exe"));
        // Acrobat 的页面光标是自绘箭头，不能按 I 型光标判定。
        assert!(copy_fallback_allowed(&request(Gesture::DoubleClick, false), "Acrobat.exe"));
        assert!(copy_fallback_allowed(&request(Gesture::TripleClick, false), "Acrobat.exe"));
    }

    #[test]
    fn expanded_selection_must_preserve_visible_fragments_in_order() {
        let partial = "正文\u{fffc}签名";
        assert!(preserves_fragments("正文里的链接\n签名", partial));
        assert!(!preserves_fragments("签名\n正文", partial));
        assert!(!preserves_fragments("正文里的链接", partial));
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
    let hit = WindowFromPoint(point);
    let cursor_hits_source = GetAncestor(hit, GA_ROOT) as usize == request.source;
    if (cursor_hits_source && hit != window && crate::remote_window::contains(hit))
        || focus.is_some_and(|focus| focus != window && crate::remote_window::contains(focus))
    {
        return Outcome::Excluded;
    }
    let uia = automation.map_or(Outcome::Unavailable, |automation| {
        capture(automation, request, cursor_hits_source)
    });
    if GetForegroundWindow() as usize != request.source {
        return Outcome::Unavailable;
    }
    if let Outcome::Found(selection) = &uia {
        if selection.text.contains('\u{fffc}')
            && cursor_hits_source
            && IsHungAppWindow(window) == 0
        {
            match crate::ia2::capture(request.x, request.y) {
                Some(Outcome::Protected) => return Outcome::Protected,
                Some(Outcome::Found(expanded))
                    if preserves_fragments(&expanded.text, &selection.text)
                        && expanded.text.trim().chars().count()
                            > selection.text.trim().chars().filter(|ch| *ch != '\u{fffc}').count() =>
                {
                    return Outcome::Found(expanded);
                }
                _ => {}
            }
        }
        return uia;
    }
    match &uia {
        Outcome::Found(_) | Outcome::Protected | Outcome::Excluded => return uia,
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
    // 双击时 MSAA 的「选中」经常只是列表条目选中，不是文本选区；
    // 没有 I 型光标就别去读，否则列表/桌面图标双击会被当成取词。
    let ia2_allowed = request.gesture == Gesture::Drag || request.text_cursor;
    if ia2_allowed
        && cursor_hits_source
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
        let tracing = std::env::var_os("AI_TOOL_SELECTION_TRACE").is_some();
        let point = request.point();
        let point_only = matches!(request.gesture, Gesture::DoubleClick | Gesture::TripleClick);
        let hit = cursor_hits_source
            .then(|| automation.ElementFromPoint(point).ok())
            .flatten();
        // 连击只认落点本身：焦点控件里留着的旧选区跟这次连击无关，
        // 拿来读会把它当成「连击选中的文本」。
        let focus = (!point_only)
            .then(|| automation.GetFocusedElement().ok())
            .flatten();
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
            let mut selected: Option<(UiaSelection, IUIAutomationElement)> = None;
            let deadline = Instant::now() + Duration::from_millis(100);
            let process = start.CurrentProcessId().ok();
            for depth in 0..16 {
                if depth != 0
                    && (Instant::now() >= deadline || element.CurrentProcessId().ok() != process)
                {
                    break;
                }
                if is_password(&element) {
                    return Outcome::Protected;
                }
                let pattern = text_pattern(&element);
                if tracing {
                    trace(&format!(
                        "UIA 层级={depth} 类={:?} 名={:?} 控件类型={:?} 文本模式={}",
                        element.CurrentClassName().map(|value| value.to_string()).unwrap_or_default(),
                        element.CurrentName().map(|value| value.to_string()).unwrap_or_default(),
                        element.CurrentControlType().ok().map(|value| value.0),
                        pattern.is_some(),
                    ));
                }
                if let Some(pattern) = pattern {
                    had_pattern = true;
                    // 三击要的是整行/整段：目标程序这一刻的选区可能还没跟着更新，
                    // 所以直接从落点扩到段落单位取文本，不靠它的选区。
                    if request.gesture == Gesture::TripleClick {
                        if let Some(paragraph) = paragraph_at(&pattern, point) {
                            return Outcome::Found(paragraph.into_selection(request));
                        }
                    }
                    if let Some(candidate) = read_ranges(&pattern) {
                        // 双击取的是落点下的词；选区不在点的位置说明它跟这次双击无关。
                        let behind_the_click =
                            !point_only || candidate.covers_point(point) != Some(false);
                        if behind_the_click
                            && selected.as_ref().is_none_or(|(previous, provider)| {
                                preserves_fragments(&candidate.text, &previous.text)
                                    && (candidate.covers(&previous.ranges)
                                        || pattern.RangeFromChild(provider).is_ok_and(|child| {
                                            child.CompareEndpoints(
                                                TextPatternRangeEndpoint_Start,
                                                &child,
                                                TextPatternRangeEndpoint_End,
                                            ).is_ok_and(|order| order < 0)
                                                && candidate
                                                    .covers(std::slice::from_ref(&child))
                                        }))
                            })
                        {
                            selected = Some((candidate, element.clone()));
                        }
                    }
                }
                if element.CurrentControlType().ok().is_some_and(|kind| {
                    kind == UIA_DocumentControlTypeId || kind == UIA_EditControlTypeId
                }) {
                    break;
                }
                let Ok(parent) = walker.GetParentElement(&element) else {
                    break;
                };
                element = parent;
            }
            if let Some((selected, _)) = selected {
                return Outcome::Found(selected.into_selection(request));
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
                    if let Some(selection) = read_ranges(&pattern) {
                        // 连击时子元素里的选区也得盖住落点，否则是别的残留选区。
                        if request.gesture != Gesture::Drag
                            && selection.covers_point(request.point()) == Some(false)
                        {
                            continue;
                        }
                        return Some(Outcome::Found(selection.into_selection(request)));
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

struct UiaSelection {
    text: String,
    ranges: Vec<IUIAutomationTextRange>,
}

impl UiaSelection {
    fn covers(&self, ranges: &[IUIAutomationTextRange]) -> bool {
        ranges_covered(&self.ranges, ranges, |outer, inner| unsafe {
            outer.CompareEndpoints(TextPatternRangeEndpoint_Start, inner, TextPatternRangeEndpoint_Start)
                .is_ok_and(|order| order <= 0)
                && outer.CompareEndpoints(TextPatternRangeEndpoint_End, inner, TextPatternRangeEndpoint_End)
                    .is_ok_and(|order| order >= 0)
        })
    }

    /// 选中区域是否盖住某个点；返回 None 表示选区连矩形都拿不到。
    fn covers_point(&self, point: POINT) -> Option<bool> {
        let mut covered = None;
        for range in &self.ranges {
            let Ok(rectangles) = (unsafe { range.GetBoundingRectangles() }) else {
                continue;
            };
            let mut found = false;
            unsafe {
                scan_rectangles(rectangles, |rectangle| {
                    found = found || point_on_rectangle(point, rectangle);
                });
            }
            covered = Some(covered.unwrap_or(false) || found);
        }
        covered
    }

    fn into_selection(self, request: Request) -> Selection {
        let mut nearest = None;
        for range in self.ranges {
            if let Ok(rectangles) = unsafe { range.GetBoundingRectangles() } {
                unsafe { collect_anchor(rectangles, request, &mut nearest) };
            }
        }
        Selection {
            text: self.text,
            anchor: nearest.map(|(_, x, y)| (x, y)),
            method: "UIA",
        }
    }
}

fn ranges_covered<T>(outer: &[T], inner: &[T], covers: impl Fn(&T, &T) -> bool) -> bool {
    inner
        .iter()
        .all(|inner| outer.iter().any(|outer| covers(outer, inner)))
}

fn preserves_fragments(mut candidate: &str, original: &str) -> bool {
    original.split('\u{fffc}').map(str::trim).all(|fragment| {
        let Some(index) = candidate.find(fragment) else {
            return false;
        };
        candidate = &candidate[index + fragment.len()..];
        true
    })
}

/// 段落单位在个别实现里会退化成整篇，超过这么多行就不认，退回读目标程序的选区。
const MAX_PARAGRAPH_LINES: usize = 8;

/// 三击落点所在的一整段。多数实现的段落单位就是「整行」，和 Windows 上三击的
/// 选法一致；先按段落单位扩一次，再取文本，最后把行尾的换行去掉。
unsafe fn paragraph_at(pattern: &IUIAutomationTextPattern, point: POINT) -> Option<UiaSelection> {
    let range = pattern.RangeFromPoint(point).ok()?;
    range.ExpandToEnclosingUnit(TextUnit_Paragraph).ok()?;
    let text = range.GetText(-1).ok()?.to_string();
    let text = text.trim_end_matches(['\r', '\n']).to_owned();
    if text.trim().is_empty() || text.lines().count() > MAX_PARAGRAPH_LINES {
        return None;
    }
    Some(UiaSelection {
        text,
        ranges: vec![range],
    })
}

fn read_ranges(pattern: &IUIAutomationTextPattern) -> Option<UiaSelection> {
    unsafe {
        let ranges = pattern.GetSelection().ok()?;
        let mut text = Vec::new();
        let mut selected_ranges = Vec::new();
        for index in 0..ranges.Length().ok()? {
            let Ok(range) = ranges.GetElement(index) else {
                continue;
            };
            let Ok(value) = range.GetText(-1) else {
                continue;
            };
            let value = value.to_string();
            if value.chars().all(|ch| ch.is_whitespace() || ch == '\u{fffc}') {
                continue;
            }
            text.push(value);
            selected_ranges.push(range);
        }
        (!text.is_empty()).then(|| UiaSelection {
            text: text.join("\n"),
            ranges: selected_ranges,
        })
    }
}

unsafe fn scan_rectangles(array: *mut SAFEARRAY, mut visit: impl FnMut([f64; 4])) {
    if array.is_null() {
        return;
    }
    if let (Ok(low), Ok(high)) = (SafeArrayGetLBound(array, 1), SafeArrayGetUBound(array, 1)) {
        // 每个矩形占 4 个 double。必须从数组自己的下界开始取：UIA 给的是
        // 0 基数组，硬写成 1 会把每个矩形整体错开一个 double，读出来的
        // 「左、上、宽、高」全错位，浮条就会跳到别处。
        let mut index = low;
        while index.checked_add(3).is_some_and(|last| last <= high) {
            let mut rect = [0.0_f64; 4];
            let mut valid = true;
            for (offset, number) in rect.iter_mut().enumerate() {
                let slot = index + offset as i32;
                let read = SafeArrayGetElement(array, &slot, (number as *mut f64).cast::<c_void>());
                if read.is_err() {
                    valid = false;
                    break;
                }
            }
            if valid && rect.iter().all(|value| value.is_finite()) {
                visit(rect);
            }
            index += 4;
        }
    }
    let _ = SafeArrayDestroy(array);
}

fn point_on_rectangle(point: POINT, [left, top, width, height]: [f64; 4]) -> bool {
    const PADDING: f64 = 1.0;
    let x = f64::from(point.x);
    let y = f64::from(point.y);
    width > 0.0
        && height > 0.0
        && x >= left - PADDING
        && x <= left + width + PADDING
        && y >= top - PADDING
        && y <= top + height + PADDING
}

unsafe fn collect_anchor(
    array: *mut SAFEARRAY,
    request: Request,
    best: &mut Option<(f64, i32, i32)>,
) {
    scan_rectangles(array, |[left, top, width, height]| {
        if width <= 0.0 || height <= 0.0 {
            return;
        }
        let x = f64::from(request.x).clamp(left, left + width);
        let y = f64::from(request.y).clamp(top, top + height);
        let distance = (x - f64::from(request.x)).hypot(y - f64::from(request.y));
        if best.is_none_or(|previous| distance < previous.0) {
            *best = Some((distance, x.round() as i32, (top + height).round() as i32));
        }
    });
}
