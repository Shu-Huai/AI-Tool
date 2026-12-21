//! 全局快捷键：只负责校验/规范化用户配置的按键串，真正的注册与触发
//! 由 Tauri 的 global-shortcut 插件完成（`tauri_plugin_global_shortcut`）。

use tauri_plugin_global_shortcut::Shortcut as HotKey;

pub const DEFAULT: &str = "Ctrl+F1";
pub const FALLBACK: &str = "Ctrl+Shift+F1";

/// 允许的快捷键：Ctrl/Alt（可加 Shift）搭配字母、数字或 F1–F11，
/// 与设置页的采集脚本（`design.rs`）保持一致。
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Shortcut {
    ctrl: bool,
    alt: bool,
    shift: bool,
    key: Key,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Key {
    Letter(u8),
    Digit(u8),
    Function(u8),
}

impl Shortcut {
    pub fn parse(value: &str) -> Result<Self, String> {
        let mut parts: Vec<&str> = value.split('+').map(str::trim).collect();
        let key = parts.pop().unwrap_or_default();
        let (mut ctrl, mut alt, mut shift) = (false, false, false);
        for modifier in parts {
            match modifier.to_ascii_lowercase().as_str() {
                "ctrl" | "control" => {
                    if ctrl {
                        return Err(Self::syntax_error());
                    }
                    ctrl = true;
                }
                "alt" => {
                    if alt {
                        return Err(Self::syntax_error());
                    }
                    alt = true;
                }
                "shift" => {
                    if shift {
                        return Err(Self::syntax_error());
                    }
                    shift = true;
                }
                _ => return Err(Self::syntax_error()),
            }
        }
        if !ctrl && !alt {
            return Err(Self::syntax_error());
        }
        let upper = key.to_ascii_uppercase();
        let key = match upper.as_bytes() {
            [value] if value.is_ascii_uppercase() => Key::Letter(*value),
            [value] if value.is_ascii_digit() => Key::Digit(*value),
            _ => {
                let number = upper
                    .strip_prefix('F')
                    .and_then(|number| number.parse::<u8>().ok())
                    .filter(|number| (1..=11).contains(number))
                    .ok_or_else(Self::syntax_error)?;
                Key::Function(number)
            }
        };
        Ok(Self { ctrl, alt, shift, key })
    }

    pub fn label(self) -> String {
        let mut parts = Vec::new();
        if self.ctrl {
            parts.push("Ctrl".to_owned());
        }
        if self.alt {
            parts.push("Alt".to_owned());
        }
        if self.shift {
            parts.push("Shift".to_owned());
        }
        parts.push(match self.key {
            Key::Letter(value) => (value as char).to_string(),
            Key::Digit(value) => (value as char).to_string(),
            Key::Function(number) => format!("F{number}"),
        });
        parts.join("+")
    }

    /// 交给 global-shortcut 插件注册的形式。
    pub fn hotkey(self) -> Option<HotKey> {
        self.label().parse().ok()
    }

    fn syntax_error() -> String {
        "使用 Ctrl 或 Alt，搭配字母、数字或 F1–F11，例如 Ctrl+F1。".to_owned()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tauri_plugin_global_shortcut::{Code, Modifiers};

    #[test]
    fn recognizes_function_keys_and_normalizes_modifiers() {
        let shortcut = Shortcut::parse("shift + CTRL + f1").unwrap();
        assert_eq!(shortcut.label(), FALLBACK);
        let hotkey = shortcut.hotkey().unwrap();
        assert_eq!(hotkey.key, Code::F1);
        assert!(hotkey.mods.contains(Modifiers::CONTROL | Modifiers::SHIFT));
        let alt_x = Shortcut::parse("alt+x").unwrap();
        assert_eq!(alt_x.label(), "Alt+X");
        assert_eq!(alt_x.hotkey().unwrap().key, Code::KeyX);
        assert_eq!(Shortcut::parse("ctrl+9").unwrap().hotkey().unwrap().key, Code::Digit9);
        assert_eq!(Shortcut::parse("ctrl+shift+f11").unwrap().label(), "Ctrl+Shift+F11");
        assert!(Shortcut::parse("Shift+X").is_err());
        assert!(Shortcut::parse("Ctrl+Ctrl+X").is_err());
        assert!(Shortcut::parse("Ctrl+F12").is_err());
    }
}
