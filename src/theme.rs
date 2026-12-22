//! 视觉令牌与配色计算。
//!
//! 这一层只负责「颜色是什么、对不对」，不碰任何窗口句柄。界面取色一律走
//! [`Theme::color`]，不要在绘制处硬编码 RGB，否则换肤和对比度校验都会失效。
//!
//! 配色来自 Aurora Glass 视觉系统：蓝色品牌色 + 青色数据色 + 绿色只作极光尾与
//! 成功态，整体偏蓝不偏绿。取色以 `ui.css` 的令牌为同一口径，原生层用合成后的不透明色：
//! - 强调色是数据色，文字与填充共用 `accent` / `accent_text`（同值）；
//! - 深色模式另立一套令牌，而不是把浅色值取反；
//! - 边框在白底上对比度天然很低，它只用于装饰性分隔，
//!   任何需要被「看见」的边界应改用带足够对比的 `border_strong`。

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
    #[cfg(test)]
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
    #[cfg(test)]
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
#[cfg(test)]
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

/// 设置里可选的外观模式。页面上只落偏好本身（`light` / `dark` / `system`），
/// 只有需要原生色值的调用方才把它解析成 [`Mode`]。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Preference {
    Light,
    Dark,
    System,
}

impl Preference {
    /// 不认识的取值一律按「跟随系统」处理，避免坏配置把界面锁死在某一种模式。
    pub fn parse(value: &str) -> Self {
        match value.trim() {
            "light" => Self::Light,
            "dark" => Self::Dark,
            _ => Self::System,
        }
    }

    pub fn key(self) -> &'static str {
        match self {
            Self::Light => "light",
            Self::Dark => "dark",
            Self::System => "system",
        }
    }

    /// `system_light` 只在「跟随系统」时才被读取。
    pub fn mode(self, system_light: bool) -> Mode {
        match self {
            Self::Light => Mode::Light,
            Self::Dark => Mode::Dark,
            Self::System => {
                if system_light {
                    Mode::Light
                } else {
                    Mode::Dark
                }
            }
        }
    }
}

/// 给页面根元素写上外观偏好。`system` 由页面的 `color-scheme: light dark` 跟随系统，
/// 因此这里只写偏好本身，不写解析后的具体模式。
pub fn themed_html(html: &str, preference: &str) -> String {
    let attribute = format!("data-theme=\"{}\"", Preference::parse(preference).key());
    if let Some(at) = html.find("<html ") {
        let insert = at + "<html ".len();
        let mut themed = String::with_capacity(html.len() + attribute.len() + 1);
        themed.push_str(&html[..insert]);
        themed.push_str(&attribute);
        themed.push(' ');
        themed.push_str(&html[insert..]);
        themed
    } else if html.contains("<html>") {
        html.replacen("<html>", &format!("<html {attribute}>"), 1)
    } else {
        html.to_owned()
    }
}

/// 令牌名。界面只认这些名字，具体色值集中在 [`Theme`] 里。
// 其中一部分令牌只用于对齐 ui.css 和对比度校验，原生绘制并不直接取用。
#[allow(dead_code)]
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

#[cfg(test)]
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
#[cfg(test)]
pub struct TextPair {
    pub foreground: Token,
    pub background: Token,
}

/// 装饰性但需要可辨识的边界，按非文本对比 3:1 要求。
#[cfg(test)]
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
    /// 浅色模式。`accent` / `accent_text` 同为数据色（青，对白底 5.83:1）。
    pub const LIGHT: Palette = Palette {
        background: Rgb::new(0xF2, 0xF6, 0xFC),
        surface: Rgb::new(0xFF, 0xFF, 0xFF),
        surface_raised: Rgb::new(0xF8, 0xFB, 0xFF),
        foreground: Rgb::new(0x12, 0x20, 0x33),
        foreground_muted: Rgb::new(0x4F, 0x60, 0x7C),
        border: Rgb::new(0xDF, 0xE8, 0xF4),
        border_strong: Rgb::new(0x6F, 0x88, 0xA8),
        primary: Rgb::new(0x25, 0x63, 0xEB),
        primary_text: Rgb::new(0x1B, 0x45, 0xBE),
        on_primary: Rgb::new(0xFF, 0xFF, 0xFF),
        accent: Rgb::new(0x0B, 0x6E, 0x88),
        accent_text: Rgb::new(0x0B, 0x6E, 0x88),
        on_accent: Rgb::new(0xFF, 0xFF, 0xFF),
        selection: Rgb::new(0xDC, 0xE9, 0xFF),
        focus_ring: Rgb::new(0x25, 0x63, 0xEB),
        destructive: Rgb::new(0xBD, 0x2B, 0x68),
        on_destructive: Rgb::new(0xFF, 0xFF, 0xFF),
        code_background: Rgb::new(0xF4, 0xF8, 0xFE),
    };

    /// 深色模式。不是浅色取反：正文用略带蓝的冷白，品牌与数据色整体提亮，
    /// 否则在近黑底上会糊成一片。
    pub const DARK: Palette = Palette {
        background: Rgb::new(0x08, 0x12, 0x1F),
        surface: Rgb::new(0x0E, 0x1D, 0x31),
        surface_raised: Rgb::new(0x13, 0x26, 0x3F),
        foreground: Rgb::new(0xE9, 0xF1, 0xFB),
        foreground_muted: Rgb::new(0x9D, 0xB0, 0xCA),
        border: Rgb::new(0x1C, 0x2F, 0x4B),
        border_strong: Rgb::new(0x7D, 0x9C, 0xC4),
        primary: Rgb::new(0x6A, 0xA9, 0xFF),
        primary_text: Rgb::new(0xA9, 0xCD, 0xFF),
        on_primary: Rgb::new(0x07, 0x12, 0x1F),
        accent: Rgb::new(0x6C, 0xD8, 0xF0),
        accent_text: Rgb::new(0x6C, 0xD8, 0xF0),
        on_accent: Rgb::new(0x07, 0x12, 0x1F),
        selection: Rgb::new(0x1C, 0x3A, 0x66),
        focus_ring: Rgb::new(0x9C, 0xC4, 0xFF),
        destructive: Rgb::new(0xFF, 0x92, 0xBD),
        on_destructive: Rgb::new(0x07, 0x12, 0x1F),
        code_background: Rgb::new(0x0A, 0x18, 0x29),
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
    #[cfg(test)]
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
    #[cfg(test)]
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

    /// 按设置里的偏好解析出实际模式；只有「跟随系统」才去读注册表。
    pub fn from_preference(preference: &str) -> Self {
        let preference = Preference::parse(preference);
        let light = if preference == Preference::System {
            system_prefers_light()
        } else {
            true
        };
        Self::new(preference.mode(light))
    }

    pub fn mode(&self) -> Mode {
        self.mode
    }

    pub fn color(&self, token: Token) -> Rgb {
        self.palette.get(token)
    }

    pub fn colorref(&self, token: Token) -> u32 {
        self.color(token).colorref()
    }

    /// 对比度不达标项。空结果表示这套令牌可以交付。
    #[cfg(test)]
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
    fn preference_parses_known_keys_and_falls_back_to_system() {
        assert_eq!(Preference::parse("light"), Preference::Light);
        assert_eq!(Preference::parse(" dark "), Preference::Dark);
        assert_eq!(Preference::parse("system"), Preference::System);
        assert_eq!(Preference::parse(""), Preference::System);
        assert_eq!(Preference::parse("solarized"), Preference::System);
        assert_eq!(Preference::Light.key(), "light");
        assert_eq!(Preference::Dark.key(), "dark");
        assert_eq!(Preference::System.key(), "system");
    }

    #[test]
    fn preference_resolves_explicit_modes_without_looking_at_the_system() {
        assert_eq!(Preference::Light.mode(false), Mode::Light);
        assert_eq!(Preference::Dark.mode(true), Mode::Dark);
        assert_eq!(Preference::System.mode(true), Mode::Light);
        assert_eq!(Preference::System.mode(false), Mode::Dark);
        assert_eq!(Theme::from_preference("dark").mode(), Mode::Dark);
        assert_eq!(Theme::from_preference("light").mode(), Mode::Light);
        assert_eq!(
            Theme::from_preference("dark").color(Token::Background),
            Theme::new(Mode::Dark).color(Token::Background)
        );
    }

    #[test]
    fn themed_html_writes_the_preference_into_the_root_element() {
        let html = "<!doctype html><html lang=\"zh-CN\"><head></head></html>";
        assert!(
            themed_html(html, "dark").starts_with("<!doctype html><html data-theme=\"dark\" lang=\"zh-CN\">")
        );
        assert!(themed_html(html, "light").contains("<html data-theme=\"light\" lang=\"zh-CN\">"));
        assert!(themed_html(html, "solarized").contains("<html data-theme=\"system\" lang=\"zh-CN\">"));
        assert_eq!(
            themed_html("<html><body></body></html>", "system"),
            "<html data-theme=\"system\"><body></body></html>"
        );
        assert_eq!(themed_html("<p>no root</p>", "dark"), "<p>no root</p>");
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
