//! 视觉令牌与配色计算。
//!
//! 这一层只负责「颜色是什么、对不对」，不碰任何窗口句柄。界面取色一律走
//! [`Theme::color`]，不要在绘制处硬编码 RGB，否则换肤和对比度校验都会失效。
//!
//! 配色来自设计系统的紫粉基调，但做了三处按需修正：
//! - 强调色原值 `#EC4899` 在白底上只有 3.53:1，正文不可用，因而定义了两个变体：
//!   用作文字时取 [`Theme::accent_text`]，用作填充块时取 `accent`；
//! - 深色模式另立一套令牌，而不是把浅色值取反；
//! - 边框在白底上对比度天然很低（1.2:1 左右），它只用于装饰性分隔，
//!   任何需要被「看见」的边界应改用带足够对比的 `border_strong`。

#![allow(dead_code)]

use std::fmt;

/// 一个不透明 RGB 颜色。宁可自己定义也不用外部 crate，保证令牌层无依赖。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Rgb {
    pub r: u8,
    pub g: u8,
    pub b: u8,
}

impl Rgb {
    pub const fn new(r: u8, g: u8, b: u8) -> Self {
        Self { r, g, b }
    }

    /// 解析 `#RRGGBB`。只接受这一个形式，避免 `#RGB`、颜色名等歧义写法。
    pub fn parse(value: &str) -> Option<Self> {
        let hex = value.strip_prefix('#')?;
        if hex.len() != 6 || !hex.bytes().all(|byte| byte.is_ascii_hexdigit()) {
            return None;
        }
        let channel = |index: usize| u8::from_str_radix(&hex[index..index + 2], 16).ok();
        Some(Self::new(channel(0)?, channel(2)?, channel(4)?))
    }

    /// Win32 的 `COLORREF` 是 0x00BBGGRR，与常见 RGB 顺序相反。
    pub fn colorref(self) -> u32 {
        u32::from(self.r) | (u32::from(self.g) << 8) | (u32::from(self.b) << 16)
    }

    /// WCAG 相对亮度，输入分量已按 sRGB 反伽马校正。
    pub fn luminance(self) -> f32 {
        fn channel(value: u8) -> f32 {
            let value = f32::from(value) / 255.0;
            if value <= 0.039_28 {
                value / 12.92
            } else {
                ((value + 0.055) / 1.055).powf(2.4)
            }
        }
        0.2126 * channel(self.r) + 0.7152 * channel(self.g) + 0.0722 * channel(self.b)
    }
}

impl fmt::Display for Rgb {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "#{:02X}{:02X}{:02X}", self.r, self.g, self.b)
    }
}

/// WCAG 2.x 对比度，1.0 为同色，21.0 为黑白极值。
pub fn contrast(left: Rgb, right: Rgb) -> f32 {
    let first = left.luminance();
    let second = right.luminance();
    let (lighter, darker) = if first >= second {
        (first, second)
    } else {
        (second, first)
    };
    (lighter + 0.05) / (darker + 0.05)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    Light,
    Dark,
}

/// 令牌名。界面只认这些名字，具体色值集中在 [`Theme`] 里。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Token {
    Background,
    Surface,
    SurfaceRaised,
    Foreground,
    ForegroundMuted,
    Border,
    BorderStrong,
    Primary,
    PrimaryText,
    OnPrimary,
    Accent,
    AccentText,
    OnAccent,
    Selection,
    FocusRing,
    Destructive,
    OnDestructive,
    CodeBackground,
}

impl Token {
    pub const ALL: [Token; 18] = [
        Token::Background,
        Token::Surface,
        Token::SurfaceRaised,
        Token::Foreground,
        Token::ForegroundMuted,
        Token::Border,
        Token::BorderStrong,
        Token::Primary,
        Token::PrimaryText,
        Token::OnPrimary,
        Token::Accent,
        Token::AccentText,
        Token::OnAccent,
        Token::Selection,
        Token::FocusRing,
        Token::Destructive,
        Token::OnDestructive,
        Token::CodeBackground,
    ];

    /// 令牌名，同时用作校验报告里的定位键。
    pub fn name(self) -> &'static str {
        match self {
            Token::Background => "background",
            Token::Surface => "surface",
            Token::SurfaceRaised => "surface-raised",
            Token::Foreground => "foreground",
            Token::ForegroundMuted => "foreground-muted",
            Token::Border => "border",
            Token::BorderStrong => "border-strong",
            Token::Primary => "primary",
            Token::PrimaryText => "primary-text",
            Token::OnPrimary => "on-primary",
            Token::Accent => "accent",
            Token::AccentText => "accent-text",
            Token::OnAccent => "on-accent",
            Token::Selection => "selection",
            Token::FocusRing => "focus-ring",
            Token::Destructive => "destructive",
            Token::OnDestructive => "on-destructive",
            Token::CodeBackground => "code-background",
        }
    }
}

/// 一段「前景色压在背景色上」的正文组合，必须达到 4.5:1。
pub struct TextPair {
    pub foreground: Token,
    pub background: Token,
}

/// 装饰性但需要可辨识的边界，按非文本对比 3:1 要求。
pub struct LinePair {
    pub line: Token,
    pub background: Token,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Palette {
    pub background: Rgb,
    pub surface: Rgb,
    pub surface_raised: Rgb,
    pub foreground: Rgb,
    pub foreground_muted: Rgb,
    pub border: Rgb,
    pub border_strong: Rgb,
    pub primary: Rgb,
    pub primary_text: Rgb,
    pub on_primary: Rgb,
    pub accent: Rgb,
    pub accent_text: Rgb,
    pub on_accent: Rgb,
    pub selection: Rgb,
    pub focus_ring: Rgb,
    pub destructive: Rgb,
    pub on_destructive: Rgb,
    pub code_background: Rgb,
}

impl Palette {
    /// 浅色模式。`accent` 保留设计系统原值用于填充，
    /// `accent_text` 是加深后的文字变体（#BE185D，对白底 6.04:1）。
    pub const LIGHT: Palette = Palette {
        background: Rgb::new(0xFA, 0xF5, 0xFF),
        surface: Rgb::new(0xFF, 0xFF, 0xFF),
        surface_raised: Rgb::new(0xFF, 0xFF, 0xFF),
        foreground: Rgb::new(0x0F, 0x17, 0x2A),
        foreground_muted: Rgb::new(0x47, 0x55, 0x69),
        border: Rgb::new(0xEF, 0xE7, 0xFC),
        border_strong: Rgb::new(0x8E, 0x7B, 0xC0),
        primary: Rgb::new(0x7C, 0x3A, 0xED),
        primary_text: Rgb::new(0x6D, 0x28, 0xD9),
        on_primary: Rgb::new(0xFF, 0xFF, 0xFF),
        accent: Rgb::new(0xEC, 0x48, 0x99),
        accent_text: Rgb::new(0xBE, 0x18, 0x5D),
        on_accent: Rgb::new(0x0F, 0x17, 0x2A),
        selection: Rgb::new(0xF3, 0xE8, 0xFF),
        focus_ring: Rgb::new(0x7C, 0x3A, 0xED),
        destructive: Rgb::new(0xDC, 0x26, 0x26),
        on_destructive: Rgb::new(0xFF, 0xFF, 0xFF),
        code_background: Rgb::new(0xF7, 0xF3, 0xFD),
    };

    /// 深色模式。不是浅色取反：正文用略带紫的冷白，强调色整体提亮，
    /// 否则在近黑底上会糊成一片。
    pub const DARK: Palette = Palette {
        background: Rgb::new(0x0B, 0x0A, 0x12),
        surface: Rgb::new(0x14, 0x12, 0x1F),
        surface_raised: Rgb::new(0x1C, 0x19, 0x29),
        foreground: Rgb::new(0xED, 0xE9, 0xFE),
        foreground_muted: Rgb::new(0xA5, 0xA3, 0xB8),
        border: Rgb::new(0x2E, 0x2A, 0x42),
        border_strong: Rgb::new(0x7A, 0x71, 0x99),
        primary: Rgb::new(0x7C, 0x3A, 0xED),
        primary_text: Rgb::new(0xA7, 0x8B, 0xFA),
        on_primary: Rgb::new(0xFF, 0xFF, 0xFF),
        accent: Rgb::new(0xEC, 0x48, 0x99),
        accent_text: Rgb::new(0xF4, 0x72, 0xB6),
        on_accent: Rgb::new(0x0B, 0x0A, 0x12),
        selection: Rgb::new(0x2A, 0x24, 0x45),
        focus_ring: Rgb::new(0xA7, 0x8B, 0xFA),
        destructive: Rgb::new(0xF8, 0x71, 0x71),
        on_destructive: Rgb::new(0x0B, 0x0A, 0x12),
        code_background: Rgb::new(0x1C, 0x19, 0x29),
    };

    pub fn get(&self, token: Token) -> Rgb {
        match token {
            Token::Background => self.background,
            Token::Surface => self.surface,
            Token::SurfaceRaised => self.surface_raised,
            Token::Foreground => self.foreground,
            Token::ForegroundMuted => self.foreground_muted,
            Token::Border => self.border,
            Token::BorderStrong => self.border_strong,
            Token::Primary => self.primary,
            Token::PrimaryText => self.primary_text,
            Token::OnPrimary => self.on_primary,
            Token::Accent => self.accent,
            Token::AccentText => self.accent_text,
            Token::OnAccent => self.on_accent,
            Token::Selection => self.selection,
            Token::FocusRing => self.focus_ring,
            Token::Destructive => self.destructive,
            Token::OnDestructive => self.on_destructive,
            Token::CodeBackground => self.code_background,
        }
    }

    /// 必须达到 4.5:1 的正文组合（WCAG AA 普通字号）。
    pub fn text_pairs(&self) -> Vec<TextPair> {
        use Token::*;
        vec![
            TextPair {
                foreground: Foreground,
                background: Background,
            },
            TextPair {
                foreground: Foreground,
                background: Surface,
            },
            TextPair {
                foreground: Foreground,
                background: SurfaceRaised,
            },
            TextPair {
                foreground: Foreground,
                background: Selection,
            },
            TextPair {
                foreground: ForegroundMuted,
                background: Surface,
            },
            TextPair {
                foreground: ForegroundMuted,
                background: Background,
            },
            TextPair {
                foreground: ForegroundMuted,
                background: CodeBackground,
            },
            TextPair {
                foreground: PrimaryText,
                background: Surface,
            },
            TextPair {
                foreground: PrimaryText,
                background: Background,
            },
            TextPair {
                foreground: OnPrimary,
                background: Primary,
            },
            TextPair {
                foreground: OnAccent,
                background: Accent,
            },
            TextPair {
                foreground: AccentText,
                background: Surface,
            },
            TextPair {
                foreground: AccentText,
                background: Background,
            },
            TextPair {
                foreground: Destructive,
                background: Surface,
            },
            TextPair {
                foreground: OnDestructive,
                background: Destructive,
            },
        ]
    }

    /// 需要被看见的边界（输入框、结果窗边框、焦点框），按非文本 3:1 要求。
    pub fn line_pairs(&self) -> Vec<LinePair> {
        use Token::*;
        vec![
            LinePair {
                line: BorderStrong,
                background: Surface,
            },
            LinePair {
                line: BorderStrong,
                background: Background,
            },
            LinePair {
                line: FocusRing,
                background: Surface,
            },
            LinePair {
                line: FocusRing,
                background: Background,
            },
        ]
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Theme {
    mode: Mode,
    palette: Palette,
}

impl Theme {
    pub fn new(mode: Mode) -> Self {
        Self {
            mode,
            palette: match mode {
                Mode::Light => Palette::LIGHT,
                Mode::Dark => Palette::DARK,
            },
        }
    }

    /// 跟随系统外观。`light` 来自注册表 `AppsUseLightTheme`，缺失时按浅色处理。
    pub fn from_system(light: bool) -> Self {
        Self::new(if light { Mode::Light } else { Mode::Dark })
    }

    /// 读取当前系统外观。读不到注册表就退回浅色，不让主题把启动流程搞挂。
    pub fn system() -> Self {
        Self::from_system(system_prefers_light())
    }

    pub fn mode(&self) -> Mode {
        self.mode
    }

    pub fn palette(&self) -> Palette {
        self.palette
    }

    pub fn color(&self, token: Token) -> Rgb {
        self.palette.get(token)
    }

    pub fn colorref(&self, token: Token) -> u32 {
        self.color(token).colorref()
    }

    /// 对比度不达标项。空结果表示这套令牌可以交付。
    pub fn contrast_failures(&self) -> Vec<String> {
        let mut failures = Vec::new();
        for pair in self.palette.text_pairs() {
            let ratio = contrast(
                self.palette.get(pair.foreground),
                self.palette.get(pair.background),
            );
            if ratio < 4.5 {
                failures.push(format!(
                    "{} 压在 {} 上只有 {ratio:.2}:1（要求 4.5:1）",
                    pair.foreground.name(),
                    pair.background.name()
                ));
            }
        }
        for pair in self.palette.line_pairs() {
            let ratio = contrast(
                self.palette.get(pair.line),
                self.palette.get(pair.background),
            );
            if ratio < 3.0 {
                failures.push(format!(
                    "边界 {} 压在 {} 上只有 {ratio:.2}:1（要求 3:1）",
                    pair.line.name(),
                    pair.background.name()
                ));
            }
        }
        failures
    }
}

/// 从注册表读 `HKCU\Software\Microsoft\Windows\CurrentVersion\Themes\Personalize`
/// 的 `AppsUseLightTheme`。键不存在（全新账户、被精简过的系统）时按浅色处理。
fn system_prefers_light() -> bool {
    use std::ffi::OsStr;
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::System::Registry::{RegGetValueW, HKEY_CURRENT_USER, RRF_RT_REG_DWORD};

    const PATH: &str = r"Software\Microsoft\Windows\CurrentVersion\Themes\Personalize";
    const VALUE: &str = "AppsUseLightTheme";

    let wide = |text: &str| -> Vec<u16> {
        OsStr::new(text)
            .encode_wide()
            .chain(std::iter::once(0))
            .collect()
    };
    let path = wide(PATH);
    let value = wide(VALUE);
    let mut data: u32 = 1;
    let mut size = std::mem::size_of::<u32>() as u32;
    // `HKEY_CURRENT_USER` 是预定义句柄，不需要也不应该关闭。
    let status = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            path.as_ptr(),
            value.as_ptr(),
            RRF_RT_REG_DWORD,
            std::ptr::null_mut(),
            &mut data as *mut u32 as *mut core::ffi::c_void,
            &mut size,
        )
    };
    // 键缺失或类型不对时保持默认的浅色，不把启动流程拖进错误分支。
    if status != 0 {
        return true;
    }
    data != 0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_only_strict_six_digit_hex() {
        assert_eq!(Rgb::parse("#7C3AED"), Some(Rgb::new(0x7C, 0x3A, 0xED)));
        assert_eq!(Rgb::parse("7C3AED"), None, "缺少 # 应拒绝");
        assert_eq!(Rgb::parse("#FFF"), None, "三位简写应拒绝");
        assert_eq!(Rgb::parse("#GGGGGG"), None, "非十六进制应拒绝");
        assert_eq!(Rgb::parse("#7C3AED00"), None, "八位含透明度应拒绝");
    }

    #[test]
    fn colorref_orders_channels_as_bbggrr() {
        let color = Rgb::new(0x11, 0x22, 0x33);
        assert_eq!(color.colorref(), 0x0033_2211);
    }

    #[test]
    fn display_round_trips_through_parse() {
        for token in Token::ALL {
            let value = Theme::new(Mode::Light).color(token).to_string();
            assert_eq!(
                Rgb::parse(&value),
                Some(Theme::new(Mode::Light).color(token)),
                "{value} 无法解析回来"
            );
        }
    }

    #[test]
    fn system_lookup_returns_one_of_the_two_themes() {
        // 结论随本机设置而定，能断言的只有「不 panic 且落在两个模式之一」。
        let theme = Theme::system();
        assert!(matches!(theme.mode(), Mode::Light | Mode::Dark));
    }

    #[test]
    fn light_theme_meets_contrast_requirements() {
        let failures = Theme::new(Mode::Light).contrast_failures();
        assert!(failures.is_empty(), "浅色令牌不达标：{failures:?}");
    }

    #[test]
    fn dark_theme_meets_contrast_requirements() {
        let failures = Theme::new(Mode::Dark).contrast_failures();
        assert!(failures.is_empty(), "深色令牌不达标：{failures:?}");
    }

    #[test]
    fn filled_accent_is_too_light_for_body_text_which_is_why_a_text_variant_exists() {
        let theme = Theme::new(Mode::Light);
        let filled = contrast(theme.color(Token::Accent), theme.color(Token::Surface));
        let text = contrast(theme.color(Token::AccentText), theme.color(Token::Surface));

        assert!(
            filled < 4.5,
            "填充色若已达 4.5:1，文字变体就没有存在理由（实测 {filled:.2}:1）"
        );
        assert!(text >= 4.5, "文字变体必须达标（实测 {text:.2}:1）");
    }

    #[test]
    fn primary_and_on_primary_are_symmetric() {
        let theme = Theme::new(Mode::Light);
        let forward = contrast(theme.color(Token::Primary), theme.color(Token::OnPrimary));
        let backward = contrast(theme.color(Token::OnPrimary), theme.color(Token::Primary));
        assert!((forward - backward).abs() < f32::EPSILON);
        assert!(forward >= 4.5);
    }

    #[test]
    fn follows_the_system_light_setting() {
        assert_eq!(Theme::from_system(true).mode(), Mode::Light);
        assert_eq!(Theme::from_system(false).mode(), Mode::Dark);
        assert_ne!(
            Theme::from_system(true).color(Token::Background),
            Theme::from_system(false).color(Token::Background)
        );
    }

    #[test]
    /// 每个令牌至少在一条校验里出现：或是文字/边界色，或作为某条校验的底色。
    /// 唯一例外是 [`Token::Border`]，它按设计就是不承载信息的装饰色。
    fn every_token_is_covered_by_a_contrast_pair() {
        let theme = Theme::new(Mode::Light);
        let mut covered: Vec<Token> = Vec::new();
        for pair in theme.palette.text_pairs() {
            covered.push(pair.foreground);
            covered.push(pair.background);
        }
        for pair in theme.palette.line_pairs() {
            covered.push(pair.line);
            covered.push(pair.background);
        }
        for token in Token::ALL {
            if token == Token::Border {
                continue;
            }
            assert!(
                covered.contains(&token),
                "令牌 {} 既没被校验也没被用作底色",
                token.name()
            );
        }
    }
}
