//! 界面层的公共部件：尺寸令牌、字体、窗口着色和标题栏深色处理。
//!
//! 这里把「视觉怎么落到 Win32」收在一处。窗口过程只负责把消息转进来，
//! 具体用哪个颜色画、用哪号字体，一律由 [`Painter`] 按 [`Theme`] 决定。
//! 想换皮肤就换 `Theme`，不必去改每个绘制分支。

#![allow(dead_code)]

use crate::theme::{Mode, Theme, Token};
use std::mem::size_of;
use windows_sys::Win32::Foundation::{HWND, RECT};
use windows_sys::Win32::Graphics::Dwm::{
    DwmExtendFrameIntoClientArea, DwmSetWindowAttribute, DWMWA_USE_IMMERSIVE_DARK_MODE,
};
use windows_sys::Win32::UI::Controls::MARGINS;
use windows_sys::Win32::Graphics::Gdi::*;
use windows_sys::Win32::UI::HiDpi::GetDpiForWindow;
use windows_sys::Win32::UI::WindowsAndMessaging::{GetClientRect, SendMessageW, WM_SETFONT};

/// 间距与尺寸令牌。单位是按 96 DPI 设计的逻辑像素，
/// 真正落到窗口时由 [`scale`] 按 DPI 换算，避免不同缩放比例下比例失真。
pub mod metric {
    /// 4 的倍数，最小刻度。
    pub const SPACE_1: i32 = 4;
    pub const SPACE_2: i32 = 8;
    pub const SPACE_3: i32 = 12;
    pub const SPACE_4: i32 = 16;
    pub const SPACE_5: i32 = 24;
    pub const SPACE_6: i32 = 32;

    /// 圆角，仅用于自绘元素。
    pub const RADIUS: i32 = 8;

    /// 交互元素最小边长，低于这个值鼠标命中会明显变难。
    pub const MIN_TARGET: i32 = 28;

    /// 正文行高倍率，行距 = 字号 × 该倍率。
    pub const LINE_HEIGHT: f32 = 1.6;

    pub const FONT_BODY: i32 = 14;
    pub const FONT_TITLE: i32 = 15;
    pub const FONT_CAPTION: i32 = 12;

    /// 控制窗（原型主窗）的逻辑尺寸。原先按物理像素写死，
    /// 在 200% 缩放下只有一半大小，三行说明会被截断。
    pub const CONTROL_SIZE: (i32, i32) = (540, 250);

    /// 划词浮条的逻辑尺寸，三个按钮各占一格。
    pub const BAR_SIZE: (i32, i32) = (244, 46);

    /// 结果窗/快捷聊天窗的初始逻辑尺寸。
    pub const PANEL_SIZE: (i32, i32) = (420, 280);

    /// 面板内边距。
    pub const PANEL_INSET: i32 = 10;

    /// 面板顶部工具行高度（固定按钮所在行）。
    pub const PANEL_ROW: i32 = 43;

    /// 固定按钮的逻辑宽度。
    pub const PANEL_PIN_WIDTH: i32 = 88;
}

/// 按某块屏幕的 DPI 换算「逻辑尺寸 → 物理尺寸」。
///
/// 窗口还没建出来时 `GetDpiForWindow` 拿不到值，所以要先有一个 DPI：
/// 有光标所在的显示器就用显示器的 DPI，实现在 [`crate::main`] 的调用处。
pub fn fit(size: (i32, i32), dpi: u32) -> (i32, i32) {
    (scale(size.0, dpi), scale(size.1, dpi))
}

/// 把一块给定大小的窗口摆到工作区正中，越界时贴边。
pub fn center(area: RECT, size: (i32, i32)) -> (i32, i32) {
    let fit_width = size.0.min(area.right - area.left).max(0);
    let fit_height = size.1.min(area.bottom - area.top).max(0);
    let x = area.left + ((area.right - area.left) - fit_width) / 2;
    let y = area.top + ((area.bottom - area.top) - fit_height) / 2;
    (x.max(area.left), y.max(area.top))
}

/// 把逻辑像素换算成当前 DPI 下的物理像素。
pub fn scale(value: i32, dpi: u32) -> i32 {
    let dpi = dpi.max(96) as i32;
    (value * dpi + 48) / 96
}

/// 字号（按 96 DPI 设计的像素高度）换算成 `CreateFontW` 需要的逻辑单位。
///
/// 令牌里的字号是「像素」而不是「磅」：14 像素约合 10.5 磅，
/// 若按磅传入会得到 19 像素，比原型原有的 12 像素界面字大出一半，正文会被窗口裁掉。
pub fn font_height(pixels: i32, dpi: u32) -> i32 {
    let dpi = dpi.max(96) as i32;
    -((pixels * dpi + 48) / 96)
}

/// 控件自身的底色口径。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Surface {
    /// 不画底，透出窗口底色。用于标签、说明文字。
    Bare,
    /// 一块卡片底。用于输入框、结果区。
    Card,
}

pub struct Painter {
    theme: Theme,
    background: HBRUSH,
    surface: HBRUSH,
    code: HBRUSH,
}

impl Painter {
    /// 创建画刷。返回 `None` 表示 GDI 资源已耗尽，调用方应放弃启动而不是裸指针继续。
    pub fn new(theme: Theme) -> Option<Self> {
        let brush = |token: Token| unsafe {
            let created = CreateSolidBrush(theme.colorref(token));
            (!created.is_null()).then_some(created)
        };
        Some(Self {
            background: brush(Token::Background)?,
            surface: brush(Token::Surface)?,
            code: brush(Token::CodeBackground)?,
            theme,
        })
    }

    pub fn theme(&self) -> &Theme {
        &self.theme
    }

    /// 换一套令牌：先造好新画刷再删旧的；创建失败时保持原样，不会留下半套颜色。
    pub fn retheme(&mut self, theme: Theme) -> bool {
        if self.theme == theme {
            return true;
        }
        let brush = |token: Token| unsafe {
            let created = CreateSolidBrush(theme.colorref(token));
            (!created.is_null()).then_some(created)
        };
        let next = (
            brush(Token::Background),
            brush(Token::Surface),
            brush(Token::CodeBackground),
        );
        let (background, surface, code) = match next {
            (Some(background), Some(surface), Some(code)) => (background, surface, code),
            (background, surface, code) => {
                unsafe {
                    for brush in [background, surface, code].into_iter().flatten() {
                        DeleteObject(brush as *mut core::ffi::c_void);
                    }
                }
                return false;
            }
        };
        unsafe {
            for brush in [self.background, self.surface, self.code] {
                DeleteObject(brush as *mut core::ffi::c_void);
            }
        }
        self.background = background;
        self.surface = surface;
        self.code = code;
        self.theme = theme;
        true
    }

    /// 窗口底色画刷，配合 `WM_ERASEBKGND` 使用。
    pub fn background_brush(&self) -> HBRUSH {
        self.background
    }

    /// 输入区、结果窗正文区的底色画刷。
    pub fn surface_brush(&self) -> HBRUSH {
        self.surface
    }

    /// 代码块、引用块底色画刷。
    pub fn code_brush(&self) -> HBRUSH {
        self.code
    }

    pub fn foreground(&self) -> u32 {
        self.theme.colorref(Token::Foreground)
    }

    pub fn muted(&self) -> u32 {
        self.theme.colorref(Token::ForegroundMuted)
    }

    pub fn primary(&self) -> u32 {
        self.theme.colorref(Token::PrimaryText)
    }

    pub fn destructive(&self) -> u32 {
        self.theme.colorref(Token::Destructive)
    }

    /// 用窗口底色填满整个客户区。返回是否已处理。
    pub fn erase_background(&self, window: HWND) -> bool {
        unsafe {
            let mut client: RECT = std::mem::zeroed();
            if GetClientRect(window, &mut client) == 0 {
                return false;
            }
            let device = GetDC(window);
            if device.is_null() {
                return false;
            }
            FillRect(device, &client, self.background);
            ReleaseDC(window, device);
        }
        true
    }

    /// 给控件套上主题字体。文字颜色不在这里设置——Win32 的控件文字色由
    /// `WM_CTLCOLOR*` 分支决定，改一次 `SetTextColor` 在下一次绘制就会被覆盖。
    pub fn dress_control(&self, control: HWND, points: i32) {
        unsafe {
            let dpi = GetDpiForWindow(control).max(96) as u32;
            let face = utf16("Segoe UI");
            let font = CreateFontW(
                font_height(points, dpi),
                0,
                0,
                0,
                FW_NORMAL as i32,
                0,
                0,
                0,
                DEFAULT_CHARSET as u32,
                OUT_DEFAULT_PRECIS as u32,
                CLIP_DEFAULT_PRECIS as u32,
                CLEARTYPE_QUALITY as u32,
                (DEFAULT_PITCH | FF_DONTCARE) as u32,
                face.as_ptr(),
            );
            if !font.is_null() {
                SendMessageW(control, WM_SETFONT, font as usize, 1);
            }
        }
    }

    /// 控件文字色与底色。返回值给 `WM_CTLCOLORSTATIC` / `WM_CTLCOLOREDIT` 当画刷用，
    /// 返回空句柄时调用方应交给 `DefWindowProc`。
    ///
    /// `surface` 决定控件自己的底色：标签要与窗口融为一体，输入框才需要一块卡片底。
/// 标签若也用卡片底，会在浅蓝背景上留下一排白板，比不设主题更难看。
    pub fn control_colors(&self, device: HDC, surface: Surface, muted: bool) -> HBRUSH {
        unsafe {
            SetBkMode(device, TRANSPARENT as i32);
            SetTextColor(
                device,
                if muted {
                    self.theme.colorref(Token::ForegroundMuted)
                } else {
                    self.theme.colorref(Token::Foreground)
                },
            );
            match surface {
                Surface::Bare => GetStockObject(HOLLOW_BRUSH) as HBRUSH,
                Surface::Card => self.surface,
            }
        }
    }

    /// 面板标题栏后缀。深色主题下标题栏被刷成深色，补一句提示避免用户以为窗口坏了。
    pub fn title(&self, base: &str) -> String {
        match self.theme.mode() {
            Mode::Dark => format!("{base} · 深色"),
            Mode::Light => base.to_owned(),
        }
    }

    /// 深色标题栏。浅色模式下显式关掉，避免跟随系统亮色反转。
    pub fn apply_title_bar(&self, window: HWND) {
        let dark: i32 = if self.theme.mode() == Mode::Dark {
            1
        } else {
            0
        };
        unsafe {
            DwmSetWindowAttribute(
                window,
                DWMWA_USE_IMMERSIVE_DARK_MODE as u32,
                &dark as *const i32 as *const core::ffi::c_void,
                size_of::<i32>() as u32,
            );
        }
    }

    /// 让 DWM 负责无边框窗口的圆角与阴影。
    ///
    /// 页面里的 `border-radius` 只能把内容画圆，窗口本身还是方块：四周会露出
    /// 底色，也没有投影。这里把边框内嵌 1px 玻璃，DWM 才会给窗口投阴影，
    /// 再让窗口按 Win11 的圆角画。返回是否生效，失败时调用方还能自己裁区域。
    pub fn floating(&self, window: HWND) -> bool {
        float_window(window)
    }

    /// 只给窗口设圆角偏好。带边框的常规窗口用它，阴影由系统自己画。
    pub fn rounded(&self, window: HWND) -> bool {
        round_window(window)
    }

    /// 释放画刷。窗口销毁时调用，顺序必须在所有绘制之后。
    pub fn release(&self) {
        unsafe {
            for brush in [self.background, self.surface, self.code] {
                if !brush.is_null() {
                    DeleteObject(brush as *mut core::ffi::c_void);
                }
            }
        }
    }
}

fn utf16(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(Some(0)).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scale_keeps_logical_sizes_at_96_dpi() {
        assert_eq!(scale(16, 96), 16);
        assert_eq!(scale(28, 96), 28);
    }

    #[test]
    fn scale_grows_with_dpi() {
        assert_eq!(scale(16, 144), 24);
        assert_eq!(scale(16, 192), 32);
    }

    #[test]
    fn scale_never_shrinks_below_96_dpi() {
        assert_eq!(scale(16, 0), 16, "未知 DPI 应按 96 处理");
        assert_eq!(scale(16, 48), 16, "低于 96 不应把尺寸缩掉");
    }

    #[test]
    fn font_height_is_negative_for_character_height() {
        let height = font_height(14, 96);
        assert_eq!(height, -14, "14 像素字号在 96 DPI 下就是 14 像素高");
        assert!(font_height(14, 144) < height, "高 DPI 下字符应更高");
        assert_eq!(font_height(14, 192), -28, "200% 缩放下字号应加倍");
    }

    #[test]
    fn body_font_leaves_room_for_the_prototype_copy() {
        // 主窗说明文字横向最多 475 逻辑像素；14 像素正文按中文 1em 宽算，
        // 一行约 33 个字，三行说明与两行按钮才排得下。
        let line = font_height(metric::FONT_BODY, 96) * -1;
        let lines = metric::CONTROL_SIZE.1 / (line + metric::SPACE_2);
        assert!(lines >= 6, "主窗至少要排得下 6 行正文，实际只有 {lines} 行");
    }

    #[test]
    fn metrics_stay_on_the_four_pixel_grid() {
        for value in [
            metric::SPACE_1,
            metric::SPACE_2,
            metric::SPACE_3,
            metric::SPACE_4,
            metric::SPACE_5,
            metric::SPACE_6,
            metric::RADIUS,
            metric::MIN_TARGET,
        ] {
            assert_eq!(value % 4, 0, "{value} 不在 4 像素网格上");
        }
    }

    #[test]
    fn fit_scales_a_logical_size_for_the_current_dpi() {
        assert_eq!(fit((540, 250), 96), (540, 250));
        assert_eq!(fit((540, 250), 192), (1080, 500), "200% 缩放下窗口应加倍");
        assert_eq!(fit((540, 250), 120), (675, 313));
    }

    #[test]
    fn center_puts_a_process_window_in_the_middle_of_the_work_area() {
        let area = RECT {
            left: 0,
            top: 0,
            right: 1920,
            bottom: 1040,
        };
        assert_eq!(center(area, (540, 250)), (690, 395));
        let offset = RECT {
            left: 1920,
            top: 0,
            right: 3840,
            bottom: 1040,
        };
        assert_eq!(
            center(offset, (540, 250)),
            (2610, 395),
            "副屏也要落在自己的工作区里"
        );
    }

    #[test]
    fn center_never_pushes_a_window_past_the_work_area_edge() {
        let small = RECT {
            left: 0,
            top: 0,
            right: 400,
            bottom: 300,
        };
        let (x, y) = center(small, (540, 250));
        assert!(x >= 0 && y >= 0, "越界时应贴在工作区左上角，而不是负坐标");
    }

    #[test]
    fn target_size_leaves_room_for_a_hit_area() {
        assert!(metric::MIN_TARGET >= 24, "可点击元素过小会难以命中");
        assert!(metric::SPACE_2 >= 8, "相邻可点击元素至少留 8 像素间隔");
    }
}

/// 让 DWM 负责无边框窗口的圆角与阴影。
///
/// 页面里的 `border-radius` 只能把内容画圆，窗口本身还是方块：四周会露出
/// 底色，也没有投影。这里把边框内嵌 1px 玻璃，DWM 才会给窗口投阴影，
/// 再让窗口按 Win11 的圆角画。返回是否生效，失败时调用方还能自己裁区域。
pub fn float_window(window: HWND) -> bool {
    // 边缘留给 DWM，内容区仍由 WebView 绘制。
    let margins = MARGINS {
        cxLeftWidth: 1,
        cxRightWidth: 1,
        cyTopHeight: 1,
        cyBottomHeight: 1,
    };
    unsafe {
        DwmExtendFrameIntoClientArea(window, &margins);
    }
    round_window(window)
}

/// 只给窗口设圆角偏好。带边框的常规窗口用它，阴影由系统自己画。
pub fn round_window(window: HWND) -> bool {
    // 33 / 34 是 Win11 SDK 里 DWMWA_WINDOW_CORNER_PREFERENCE 与
    // DWMWA_BORDER_COLOR 的值，windows-sys 还没给这两个名字。
    const DWMWA_WINDOW_CORNER_PREFERENCE: u32 = 33;
    const DWMWA_BORDER_COLOR: u32 = 34;
    const DWMWCP_ROUND: i32 = 2;
    // DWM 的「不画边框」哨兵。
    const DWMWA_COLOR_NONE: u32 = 0xFFFF_FFFE;
    let round: i32 = DWMWCP_ROUND;
    let border: u32 = DWMWA_COLOR_NONE;
    unsafe {
        let corner = DwmSetWindowAttribute(
            window,
            DWMWA_WINDOW_CORNER_PREFERENCE,
            &round as *const i32 as *const core::ffi::c_void,
            size_of::<i32>() as u32,
        );
        DwmSetWindowAttribute(
            window,
            DWMWA_BORDER_COLOR,
            &border as *const u32 as *const core::ffi::c_void,
            size_of::<u32>() as u32,
        );
        corner == 0
    }
}
