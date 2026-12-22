use std::cell::{Cell, RefCell};
use std::mem::size_of;
use std::ptr::{null, null_mut};

use windows_sys::core::w;
use windows_sys::Win32::Foundation::{HWND, LPARAM, POINT, RECT, SIZE};
use windows_sys::Win32::Graphics::Gdi::*;
use windows_sys::Win32::UI::Accessibility::{HCF_HIGHCONTRASTON, HIGHCONTRASTW, MSAAMENUINFO};
use windows_sys::Win32::UI::Controls::{
    DRAWITEMSTRUCT, MEASUREITEMSTRUCT, ODS_SELECTED, ODT_MENU,
};
use windows_sys::Win32::UI::HiDpi::{GetDpiForMonitor, GetDpiForWindow, MDT_EFFECTIVE_DPI};
use windows_sys::Win32::UI::WindowsAndMessaging::*;

use crate::theme::{Theme, Token};
use crate::ui::{font_height, metric, scale};

use super::{command_from, frame, icon, wide, Command, OPEN_ID, QUICK_ID, QUIT_ID, SETTINGS_ID};

const HEADER_ID: usize = 1005;
const DIVIDER_ID: usize = 1006;
const MSAA_MENU_SIG: u32 = 0xAA0D_F00D;
const ROWS: [(usize, &str); 6] = [
    (HEADER_ID, "AI Tool"),
    (OPEN_ID, "打开完整窗口"),
    (QUICK_ID, "快捷聊天"),
    (SETTINGS_ID, "设置"),
    (DIVIDER_ID, ""),
    (QUIT_ID, "退出"),
];

thread_local! {
    static MENU_OPEN: Cell<bool> = const { Cell::new(false) };
    static MENU_STYLE: RefCell<Option<MenuStyle>> = const { RefCell::new(None) };
}

pub fn popup(window: HWND, shortcut: Option<&str>) -> Option<Command> {
    // TrackPopupMenu dispatches window messages before returning.
    if MENU_OPEN.with(|open| open.replace(true)) {
        return None;
    }
    let result = unsafe { track(window, shortcut) };
    MENU_OPEN.with(|open| open.set(false));
    result
}

unsafe fn track(window: HWND, shortcut: Option<&str>) -> Option<Command> {
    let mut point = POINT::default();
    if GetCursorPos(&mut point) == 0 {
        return None;
    }
    let mut menu = CreatePopupMenu();
    if menu.is_null() {
        return None;
    }
    let mut labels = ROWS.map(|(id, title)| {
        if id == QUICK_ID {
            if let Some(shortcut) = shortcut {
                return wide(&format!("{title}\t{shortcut}"));
            }
        }
        wide(title)
    });
    let mut accessible = labels.each_mut().map(|label| MSAAMENUINFO {
        dwMSAASignature: MSAA_MENU_SIG,
        cchWText: (label.len() - 1) as u32,
        pszWText: label.as_mut_ptr(),
    });
    let mut contrast = HIGHCONTRASTW {
        cbSize: size_of::<HIGHCONTRASTW>() as u32,
        ..Default::default()
    };
    let high_contrast = SystemParametersInfoW(
        SPI_GETHIGHCONTRAST,
        contrast.cbSize,
        (&mut contrast as *mut HIGHCONTRASTW).cast(),
        0,
    ) != 0 && contrast.dwFlags & HCF_HIGHCONTRASTON != 0;
    let style = if high_contrast {
        None
    } else {
        MenuStyle::new(Theme::system(), menu_dpi(window, point), shortcut)
    };
    let installed = style
        .as_ref()
        .is_some_and(|style| style.install(menu, &mut accessible));
    if !installed {
        DestroyMenu(menu);
        menu = CreatePopupMenu();
        if menu.is_null() {
            return None;
        }
        for ((id, _), label) in ROWS.iter().zip(&labels).skip(1) {
            let ok = if *id == DIVIDER_ID {
                AppendMenuW(menu, MF_SEPARATOR, 0, null())
            } else {
                AppendMenuW(menu, MF_STRING, *id, label.as_ptr())
            };
            if ok == 0 {
                DestroyMenu(menu);
                return None;
            }
        }
    }

    let frame = if installed {
        let frame = style.as_ref().and_then(|style| frame::track(style.theme, style.dpi));
        MENU_STYLE.with(|slot| slot.replace(style));
        frame
    } else {
        None
    };
    // Foreground ownership lets Windows dismiss the menu on an outside click.
    SetForegroundWindow(window);
    let picked = TrackPopupMenu(
        menu,
        TPM_LEFTALIGN | TPM_BOTTOMALIGN | TPM_RIGHTBUTTON | TPM_RETURNCMD | TPM_NONOTIFY,
        point.x,
        point.y,
        0,
        window,
        null(),
    );
    drop(frame);
    DestroyMenu(menu);
    MENU_STYLE.with(|slot| slot.replace(None));
    PostMessageW(window, WM_NULL, 0, 0);
    command_from(picked as LPARAM)
}

unsafe fn menu_dpi(window: HWND, point: POINT) -> u32 {
    let monitor = MonitorFromPoint(point, MONITOR_DEFAULTTONEAREST);
    let (mut x, mut y) = (0, 0);
    if GetDpiForMonitor(monitor, MDT_EFFECTIVE_DPI, &mut x, &mut y) >= 0 {
        x
    } else {
        GetDpiForWindow(window)
    }
}

/// The owner uses the native menu loop and handles only its sizing and paint messages.
pub unsafe fn menu_message(message: u32, data: LPARAM) -> bool {
    if !matches!(message, WM_MEASUREITEM | WM_DRAWITEM) || data == 0 {
        return false;
    }
    MENU_STYLE.with(|slot| {
        let slot = slot.borrow();
        let Some(style) = slot.as_ref() else {
            return false;
        };
        if message == WM_MEASUREITEM {
            let item = &mut *(data as *mut MEASUREITEMSTRUCT);
            if item.CtlType != ODT_MENU || !ROWS.iter().any(|(id, _)| *id == item.itemID as usize) {
                return false;
            }
            item.itemWidth = style.width as u32;
            item.itemHeight = style.height(item.itemID as usize) as u32;
            true
        } else {
            let item = &*(data as *const DRAWITEMSTRUCT);
            item.CtlType == ODT_MENU && style.draw(item)
        }
    })
}

struct MenuStyle {
    dpi: u32,
    theme: Theme,
    background: HBRUSH,
    body: HFONT,
    caption: HFONT,
    shortcut: Vec<u16>,
    shortcut_width: i32,
    width: i32,
}

impl MenuStyle {
    unsafe fn new(theme: Theme, dpi: u32, shortcut: Option<&str>) -> Option<Self> {
        let font = |size| {
            CreateFontW(
                font_height(size, dpi), 0, 0, 0, FW_NORMAL as i32, 0, 0, 0,
                DEFAULT_CHARSET as u32, 0, 0, CLEARTYPE_QUALITY as u32, 0, w!("Segoe UI"),
            )
        };
        let mut style = Self {
            dpi,
            theme,
            background: CreateSolidBrush(theme.colorref(Token::Surface)),
            body: font(metric::FONT_BODY),
            caption: font(metric::FONT_CAPTION),
            shortcut: shortcut.map(wide).unwrap_or_default(),
            shortcut_width: 0,
            width: scale(204, dpi),
        };
        if style.background.is_null() || style.body.is_null() || style.caption.is_null() {
            return None;
        }
        if style.shortcut.len() > 1 {
            let dc = CreateCompatibleDC(null_mut());
            if dc.is_null() {
                return None;
            }
            SelectObject(dc, style.caption);
            let mut size = SIZE::default();
            let measured = GetTextExtentPoint32W(
                dc, style.shortcut.as_ptr(), (style.shortcut.len() - 1) as i32, &mut size,
            );
            DeleteDC(dc);
            if measured == 0 {
                return None;
            }
            style.shortcut_width = size.cx + scale(16, dpi);
            style.width = style.width.max(scale(120, dpi) + style.shortcut_width);
        }
        Some(style)
    }

    unsafe fn install(&self, menu: HMENU, accessible: &mut [MSAAMENUINFO; 6]) -> bool {
        let info = MENUINFO {
            cbSize: size_of::<MENUINFO>() as u32,
            fMask: MIM_BACKGROUND,
            hbrBack: self.background,
            ..Default::default()
        };
        SetMenuInfo(menu, &info) != 0
            && ROWS.iter().zip(accessible).enumerate().all(|(index, ((id, _), label))| {
                let item = MENUITEMINFOW {
                    cbSize: size_of::<MENUITEMINFOW>() as u32,
                    fMask: MIIM_FTYPE | MIIM_ID | MIIM_STATE | MIIM_DATA,
                    fType: MFT_OWNERDRAW,
                    fState: if command_from(*id as LPARAM).is_some() {
                        MFS_ENABLED
                    } else {
                        MFS_DISABLED
                    },
                    wID: *id as u32,
                    dwItemData: label as *mut MSAAMENUINFO as usize,
                    ..Default::default()
                };
                InsertMenuItemW(menu, index as u32, 1, &item) != 0
            })
    }

    fn height(&self, id: usize) -> i32 {
        let logical_height = match id {
            HEADER_ID => 38,
            DIVIDER_ID => 8,
            _ => 32,
        };
        scale(logical_height, self.dpi)
    }

    unsafe fn draw(&self, item: &DRAWITEMSTRUCT) -> bool {
        let Some(&(id, label)) = ROWS.iter().find(|(id, _)| *id == item.itemID as usize) else {
            return false;
        };
        let dc = item.hDC;
        let saved = SaveDC(dc);
        if saved == 0 {
            return false;
        }
        let r = item.rcItem;
        let px = |value| scale(value, self.dpi);
        let color = |token| self.theme.colorref(token);
        let center = r.top + (r.bottom - r.top) / 2;
        FillRect(dc, &r, self.background);
        SetBkMode(dc, TRANSPARENT as i32);

        match id {
            HEADER_ID | DIVIDER_ID => {
                let y = if id == HEADER_ID { r.bottom - px(3) } else { center };
                fill(dc, bounds(r.left + px(12), y, r.right - px(12), y + px(1)), color(Token::Border));
                if id == HEADER_ID {
                    DrawIconEx(
                        dc, r.left + px(13), center - px(9), icon(),
                        px(18), px(18), 0, null_mut(), DI_NORMAL,
                    );
                    SelectObject(dc, self.caption);
                    SetTextColor(dc, color(Token::ForegroundMuted));
                    draw_text(dc, &wide(label), bounds(r.left + px(40), r.top, r.right - px(12), r.bottom), 0);
                }
            }
            _ => {
                let selected = item.itemState & ODS_SELECTED != 0;
                if selected {
                    rounded(dc, bounds(r.left + px(4), r.top + px(1), r.right - px(4), r.bottom - px(1)), px(7), color(Token::Selection));
                }
                let icon_color = if id == QUIT_ID { Token::Destructive } else { Token::PrimaryText };
                draw_icon(dc, id, r.left + px(14), center - px(8), self.dpi, color(icon_color));

                let mut right = r.right - px(12);
                if id == QUICK_ID && self.shortcut_width > 0 {
                    let left = right - self.shortcut_width;
                    let half = px(10);
                    let badge = bounds(left, center - half, right, center + half);
                    let badge_color = if selected { Token::Surface } else { Token::CodeBackground };
                    rounded(dc, badge, px(6), color(badge_color));
                    SelectObject(dc, self.caption);
                    SetTextColor(dc, color(Token::ForegroundMuted));
                    draw_text(dc, &self.shortcut, badge, DT_CENTER);
                    right = left - px(8);
                }
                SelectObject(dc, self.body);
                SetTextColor(dc, color(Token::Foreground));
                draw_text(dc, &wide(label), bounds(r.left + px(40), r.top, right, r.bottom), 0);
            }
        }
        RestoreDC(dc, saved);
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::theme::Mode;

    #[test]
    fn native_menu_rows_measure_and_paint_offscreen() {
        unsafe {
            let theme = Theme::new(Mode::Light);
            let style = MenuStyle::new(theme, 192, Some("Ctrl+F1")).unwrap();
            let long = MenuStyle::new(theme, 192, Some("Ctrl+Alt+Shift+Win+F12")).unwrap();
            assert!(long.width > style.width);
            let menu = CreatePopupMenu();
            assert!(!menu.is_null());
            let mut names = ROWS.map(|(_, title)| wide(title));
            let mut accessible = names.each_mut().map(|name| MSAAMENUINFO {
                dwMSAASignature: MSAA_MENU_SIG,
                cchWText: (name.len() - 1) as u32,
                pszWText: name.as_mut_ptr(),
            });
            assert!(style.install(menu, &mut accessible));
            assert_eq!(GetMenuItemCount(menu), ROWS.len() as i32);
            assert!(GetMenuState(menu, HEADER_ID as u32, MF_BYCOMMAND) & MFS_DISABLED != 0);
            assert!(GetMenuState(menu, QUICK_ID as u32, MF_BYCOMMAND) & MFS_DISABLED == 0);
            assert!(GetMenuState(menu, DIVIDER_ID as u32, MF_BYCOMMAND) & MFS_DISABLED != 0);
            let mut info = MENUITEMINFOW {
                cbSize: size_of::<MENUITEMINFOW>() as u32,
                fMask: MIIM_DATA,
                ..Default::default()
            };
            assert_ne!(GetMenuItemInfoW(menu, QUICK_ID as u32, 0, &mut info), 0);
            assert_eq!(info.dwItemData, &accessible[2] as *const MSAAMENUINFO as usize);
            DestroyMenu(menu);

            let width = style.width;
            let height = ROWS.iter().map(|(id, _)| style.height(*id)).sum::<i32>();
            let mut bitmap_info = BITMAPINFO::default();
            bitmap_info.bmiHeader = BITMAPINFOHEADER {
                biSize: size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: width,
                biHeight: -height,
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB,
                ..Default::default()
            };
            let dc = CreateCompatibleDC(null_mut());
            assert!(!dc.is_null());
            let mut bits = null_mut();
            let bitmap = CreateDIBSection(dc, &bitmap_info, DIB_RGB_COLORS, &mut bits, null_mut(), 0);
            assert!(!bitmap.is_null() && !bits.is_null());
            let old_bitmap = SelectObject(dc, bitmap);
            let selection = style.theme.color(Token::Selection);
            let icon_color = style.theme.color(Token::PrimaryText);
            let quit_color = style.theme.color(Token::Destructive);
            MENU_STYLE.with(|slot| slot.replace(Some(style)));
            let mut y = 0;
            let mut selected_row = 0;
            let mut glyphs = Vec::new();
            for (id, _) in ROWS {
                let mut measure = MEASUREITEMSTRUCT {
                    CtlType: ODT_MENU,
                    itemID: id as u32,
                    ..Default::default()
                };
                assert!(menu_message(WM_MEASUREITEM, (&mut measure as *mut MEASUREITEMSTRUCT) as LPARAM));
                assert_eq!(measure.itemWidth, width as u32);
                let bottom = y + measure.itemHeight as i32;
                let selected = id == QUICK_ID;
                if selected {
                    selected_row = (y + bottom) / 2;
                }
                if command_from(id as LPARAM).is_some() {
                    glyphs.push((y..bottom, if id == QUIT_ID { quit_color } else { icon_color }));
                }
                let draw = DRAWITEMSTRUCT {
                    CtlType: ODT_MENU,
                    itemID: id as u32,
                    itemState: if selected { ODS_SELECTED } else { 0 },
                    hDC: dc,
                    rcItem: bounds(0, y, width, bottom),
                    ..Default::default()
                };
                assert!(menu_message(WM_DRAWITEM, (&draw as *const DRAWITEMSTRUCT) as LPARAM));
                y = bottom;
            }
            GdiFlush();
            let data = std::slice::from_raw_parts(bits.cast::<u8>(), (width * height * 4) as usize);
            let offset = ((selected_row * width + 18) * 4) as usize;
            assert_eq!(&data[offset..offset + 3], &[selection.b, selection.g, selection.r]);
            for (mut rows, color) in glyphs {
                assert!(rows.any(|row| {
                    let start = ((row * width + 28) * 4) as usize;
                    data[start..start + 32 * 4].chunks_exact(4)
                        .any(|pixel| pixel[..3] == [color.b, color.g, color.r])
                }));
            }
            if let Some(path) = std::env::var_os("AITOOL_TRAY_PREVIEW") {
                let mut bmp = Vec::with_capacity(54 + data.len());
                bmp.extend_from_slice(b"BM");
                bmp.extend_from_slice(&((54 + data.len()) as u32).to_le_bytes());
                bmp.extend_from_slice(&0u32.to_le_bytes());
                bmp.extend_from_slice(&54u32.to_le_bytes());
                let header = (&bitmap_info.bmiHeader as *const BITMAPINFOHEADER).cast::<u8>();
                bmp.extend_from_slice(std::slice::from_raw_parts(header, 40));
                bmp.extend_from_slice(data);
                std::fs::write(path, bmp).unwrap();
            }
            SelectObject(dc, old_bitmap);
            DeleteObject(bitmap);
            DeleteDC(dc);
            MENU_STYLE.with(|slot| slot.replace(None));
        }
    }
}

impl Drop for MenuStyle {
    fn drop(&mut self) {
        unsafe {
            DeleteObject(self.background);
            DeleteObject(self.body);
            DeleteObject(self.caption);
        }
    }
}

fn bounds(left: i32, top: i32, right: i32, bottom: i32) -> RECT {
    RECT { left, top, right, bottom }
}

unsafe fn draw_text(dc: HDC, text: &[u16], mut rect: RECT, alignment: u32) {
    DrawTextW(dc, text.as_ptr(), -1, &mut rect,
        DT_SINGLELINE | DT_VCENTER | DT_END_ELLIPSIS | DT_NOPREFIX | alignment);
}

unsafe fn fill(dc: HDC, rect: RECT, color: u32) {
    SetDCBrushColor(dc, color);
    FillRect(dc, &rect, GetStockObject(DC_BRUSH));
}

unsafe fn rounded(dc: HDC, rect: RECT, radius: i32, color: u32) {
    let pen = SelectObject(dc, GetStockObject(NULL_PEN));
    let brush = SelectObject(dc, GetStockObject(DC_BRUSH));
    SetDCBrushColor(dc, color);
    RoundRect(dc, rect.left, rect.top, rect.right, rect.bottom, radius * 2, radius * 2);
    SelectObject(dc, brush);
    SelectObject(dc, pen);
}

unsafe fn draw_icon(dc: HDC, id: usize, x: i32, y: i32, dpi: u32, color: u32) {
    let name = match id {
        OPEN_ID => "open",
        QUICK_ID => "chat",
        SETTINGS_ID => "gear",
        QUIT_ID => "power",
        _ => return,
    };
    let Some(svg) = crate::design::tray_icon(name) else {
        return;
    };
    let pen = CreatePen(PS_SOLID, scale(1, dpi), color);
    if pen.is_null() {
        return;
    }
    let old_pen = SelectObject(dc, pen);
    let old_brush = SelectObject(dc, GetStockObject(NULL_BRUSH));
    let unit = scale(16, dpi) as f32 / 24.0;
    let point = |dx: f32, dy: f32| POINT {
        x: x + (dx * unit).round() as i32,
        y: y + (dy * unit).round() as i32,
    };

    // The embedded tray symbols use only polylines and circles.
    for element in svg.lines().map(str::trim) {
        if let Some(coordinates) = element.strip_prefix(r#"<polyline points=""#)
            .and_then(|line| line.strip_suffix(r#""/>"#))
        {
            let points = coordinates.split_whitespace().filter_map(|pair| {
                let (dx, dy) = pair.split_once(',')?;
                Some(point(dx.parse().ok()?, dy.parse().ok()?))
            }).collect::<Vec<_>>();
            Polyline(dc, points.as_ptr(), points.len() as i32);
        } else if element.starts_with("<circle ") {
            let values = element.split('"').skip(1).step_by(2)
                .filter_map(|value| value.parse::<f32>().ok()).collect::<Vec<_>>();
            if let [cx, cy, radius] = values.as_slice() {
                let a = point(cx - radius, cy - radius);
                let b = point(cx + radius, cy + radius);
                Ellipse(dc, a.x, a.y, b.x, b.y);
            }
        }
    }
    SelectObject(dc, old_brush);
    SelectObject(dc, old_pen);
    DeleteObject(pen);
}
