use std::cell::Cell;
use std::ptr::null_mut;

use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows_sys::Win32::Graphics::Gdi::*;
use windows_sys::Win32::System::Threading::GetCurrentThreadId;
use windows_sys::Win32::UI::Shell::{DefSubclassProc, RemoveWindowSubclass, SetWindowSubclass};
use windows_sys::Win32::UI::WindowsAndMessaging::*;

use crate::theme::{Theme, Token};
use crate::ui::scale;

thread_local! {
    static FRAME: Cell<Option<Frame>> = const { Cell::new(None) };
}

#[derive(Clone, Copy)]
struct Frame {
    style: FrameStyle,
    popup: HWND,
    original_region: HRGN,
    size: (i32, i32),
}

#[derive(Clone, Copy)]
struct FrameStyle {
    radius: i32,
    border_width: i32,
    border: u32,
    surface: u32,
}

impl FrameStyle {
    fn new(theme: Theme, dpi: u32) -> Self {
        Self {
            radius: scale(14, dpi),
            border_width: scale(1, dpi).max(1),
            border: theme.colorref(Token::Border),
            surface: theme.colorref(Token::Surface),
        }
    }

    unsafe fn region(self, width: i32, height: i32, inset: i32) -> HRGN {
        let radius = self.radius.min(width.min(height) / 2).saturating_sub(inset);
        CreateRoundRectRgn(inset, inset, width - inset, height - inset, radius * 2, radius * 2)
    }

    unsafe fn paint(self, dc: HDC, width: i32, height: i32, client: RECT) -> bool {
        let saved = SaveDC(dc);
        if saved == 0 {
            return false;
        }
        ExcludeClipRect(dc, client.left, client.top, client.right, client.bottom);
        let outer = self.region(width, height, 0);
        let inner = self.region(width, height, self.border_width);
        let brush = GetStockObject(DC_BRUSH);
        let painted = if outer.is_null() || inner.is_null() {
            false
        } else {
            SetDCBrushColor(dc, self.border);
            let border = FillRgn(dc, outer, brush);
            SetDCBrushColor(dc, self.surface);
            let surface = FillRgn(dc, inner, brush);
            border != 0 && surface != 0
        };
        DeleteObject(outer);
        DeleteObject(inner);
        RestoreDC(dc, saved);
        painted
    }
}

pub(super) struct PopupFrame(HHOOK);

/// The system still tracks, animates and dismisses the menu. The hook exists only
/// while this thread is tracking the tray popup so other native menus keep their frame.
pub(super) unsafe fn track(theme: Theme, dpi: u32) -> Option<PopupFrame> {
    let hook = SetWindowsHookExW(WH_CALLWNDPROC, Some(observe_menu), null_mut(), GetCurrentThreadId());
    if hook.is_null() {
        return None;
    }
    FRAME.set(Some(Frame {
        style: FrameStyle::new(theme, dpi),
        popup: null_mut(),
        original_region: null_mut(),
        size: (0, 0),
    }));
    Some(PopupFrame(hook))
}

impl Drop for PopupFrame {
    fn drop(&mut self) {
        unsafe {
            UnhookWindowsHookEx(self.0);
            if let Some(frame) = FRAME.take() {
                if !frame.popup.is_null() {
                    RemoveWindowSubclass(frame.popup, Some(paint_menu), 0);
                    if SetWindowRgn(frame.popup, frame.original_region, 0) == 0 {
                        DeleteObject(frame.original_region);
                    }
                }
            }
        }
    }
}

unsafe extern "system" fn observe_menu(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if code >= 0 && lparam != 0 {
        let message = &*(lparam as *const CWPSTRUCT);
        if matches!(message.message, WM_WINDOWPOSCHANGING | WM_SHOWWINDOW | WM_NCPAINT) {
            if let Some(mut frame) = FRAME.get().filter(|frame| frame.popup.is_null()) {
                // #32768 is the Win32 popup menu window class.
                let window = message.hwnd;
                let mut class = [0u16; 7];
                if GetClassNameW(window, class.as_mut_ptr(), class.len() as i32) == 6
                    && class[..6].iter().copied().eq("#32768".encode_utf16())
                    && SetWindowSubclass(window, Some(paint_menu), 0, 0) != 0
                {
                    let original_region = CreateRectRgn(0, 0, 0, 0);
                    if GetWindowRgn(window, original_region) == ERROR {
                        DeleteObject(original_region);
                    } else {
                        frame.original_region = original_region;
                    }
                    frame.popup = window;
                    FRAME.set(Some(frame));
                }
            }
        }
    }
    CallNextHookEx(null_mut(), code, wparam, lparam)
}

unsafe extern "system" fn paint_menu(
    window: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
    _subclass_id: usize,
    _reference: usize,
) -> LRESULT {
    if let Some(mut frame) = FRAME.get().filter(|frame| frame.popup == window) {
        if message == WM_NCDESTROY {
            DeleteObject(frame.original_region);
            frame.popup = null_mut();
            frame.original_region = null_mut();
            frame.size = (0, 0);
            FRAME.set(Some(frame));
            RemoveWindowSubclass(window, Some(paint_menu), 0);
        } else if matches!(message, WM_NCPAINT | WM_WINDOWPOSCHANGED | WM_PRINT) {
            let mut bounds = RECT::default();
            if GetWindowRect(window, &mut bounds) != 0 {
                let size = (bounds.right - bounds.left, bounds.bottom - bounds.top);
                if frame.size != size && size.0 > 0 && size.1 > 0 {
                    frame.size = size;
                    FRAME.set(Some(frame));
                    let region = frame.style.region(size.0, size.1, 0);
                    if !region.is_null() && SetWindowRgn(window, region, 0) == 0 {
                        DeleteObject(region);
                    }
                }
                if message == WM_NCPAINT {
                    let dc = GetWindowDC(window);
                    if !dc.is_null() {
                        let painted = paint_window(frame.style, window, dc, bounds);
                        ReleaseDC(window, dc);
                        if painted {
                            return 0;
                        }
                    }
                } else if message == WM_PRINT && lparam as i32 & PRF_NONCLIENT != 0 {
                    // Windows can print the popup into its menu animation buffer.
                    let result = DefSubclassProc(window, message, wparam, lparam);
                    paint_window(frame.style, window, wparam as HDC, bounds);
                    return result;
                }
            }
        }
    }
    DefSubclassProc(window, message, wparam, lparam)
}

unsafe fn paint_window(style: FrameStyle, window: HWND, dc: HDC, bounds: RECT) -> bool {
    let mut client = RECT::default();
    let mut origin = POINT::default();
    if GetClientRect(window, &mut client) == 0 || ClientToScreen(window, &mut origin) == 0 {
        return false;
    }
    OffsetRect(&mut client, origin.x - bounds.left, origin.y - bounds.top);
    style.paint(dc, bounds.right - bounds.left, bounds.bottom - bounds.top, client)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::theme::Mode;

    #[test]
    fn scoped_hook_rounds_and_restores_a_hidden_native_menu_window() {
        unsafe {
            let popup = CreateWindowExW(
                0,
                windows_sys::core::w!("#32768"),
                std::ptr::null(),
                WS_POPUP | WS_BORDER,
                0, 0, 80, 80,
                null_mut(), null_mut(), null_mut(), null_mut(),
            );
            assert!(!popup.is_null());
            let region = CreateRectRgn(0, 0, 0, 0);
            let original = GetWindowRgn(popup, region);
            let frame = track(Theme::new(Mode::Light), 96).unwrap();
            assert_ne!(SetWindowPos(popup, null_mut(), 0, 0, 96, 96,
                SWP_NOMOVE | SWP_NOZORDER | SWP_NOACTIVATE), 0);
            assert_eq!(GetWindowRgn(popup, region), COMPLEXREGION);
            assert_eq!(PtInRegion(region, 0, 0), 0);
            assert_ne!(PtInRegion(region, 48, 0), 0);
            drop(frame);
            assert_eq!(GetWindowRgn(popup, region), original);
            DeleteObject(region);
            DestroyWindow(popup);
        }
    }

    #[test]
    fn frame_uses_theme_and_dpi_without_painting_the_menu_client() {
        unsafe {
            let dc = CreateCompatibleDC(null_mut());
            assert!(!dc.is_null());
            let mut info = BITMAPINFO::default();
            info.bmiHeader = BITMAPINFOHEADER {
                biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: 96,
                biHeight: -96,
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB,
                ..Default::default()
            };
            let mut bits = null_mut();
            let bmp = CreateDIBSection(dc, &info, DIB_RGB_COLORS, &mut bits, null_mut(), 0);
            assert!(!bmp.is_null());
            let old = SelectObject(dc, bmp);
            let client = RECT { left: 6, top: 6, right: 90, bottom: 90 };
            for (mode, dpi) in [(Mode::Light, 96), (Mode::Dark, 192)] {
                let frame = FrameStyle::new(Theme::new(mode), dpi);
                let region = frame.region(96, 96, 0);
                assert_ne!(PtInRegion(region, 48, 0), 0);
                assert_eq!(PtInRegion(region, 0, 0), 0);
                assert_eq!(PtInRegion(region, 12, 1) != 0, dpi == 96);
                DeleteObject(region);
                let sentinel = 0x00543312;
                PatBlt(dc, 0, 0, 96, 96, BLACKNESS);
                SetPixel(dc, 48, 48, sentinel);
                assert!(frame.paint(dc, 96, 96, client));
                assert_eq!(GetPixel(dc, 48, 0), frame.border);
                assert_eq!(GetPixel(dc, 48, frame.border_width), frame.surface);
                assert_eq!(GetPixel(dc, 48, 48), sentinel);
                assert_eq!(GetPixel(dc, 0, 0), 0);
            }
            SelectObject(dc, old);
            DeleteObject(bmp);
            DeleteDC(dc);
        }
    }
}
