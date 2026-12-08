use windows_sys::Win32::UI::Input::KeyboardAndMouse::*;

pub const DEFAULT: &str = "Ctrl+F1";
pub const FALLBACK: &str = "Ctrl+Shift+F1";

#[derive(Clone, Copy, PartialEq, Eq)]
pub struct Shortcut {
    pub modifiers: u32,
    pub key: u32,
}

impl Shortcut {
    pub fn parse(value: &str) -> Result<Self, String> {
        let mut keys = value.split('+').map(str::trim);
        let key = keys.next_back().unwrap_or_default().to_ascii_uppercase();
        let mut modifiers = 0;
        for modifier in keys {
            let bit = match modifier.to_ascii_lowercase().as_str() {
                "ctrl" | "control" => MOD_CONTROL,
                "alt" => MOD_ALT,
                "shift" => MOD_SHIFT,
                _ => return Err(Self::syntax_error()),
            };
            if modifiers & bit != 0 {
                return Err(Self::syntax_error());
            }
            modifiers |= bit;
        }
        if modifiers & (MOD_CONTROL | MOD_ALT) == 0 {
            return Err(Self::syntax_error());
        }
        let key = match key.as_bytes() {
            [value] if value.is_ascii_alphanumeric() => u32::from(*value),
            _ => key
                .strip_prefix('F')
                .and_then(|number| number.parse::<u32>().ok())
                .filter(|number| (1..=11).contains(number))
                .map(|number| u32::from(VK_F1) + number - 1)
                .ok_or_else(Self::syntax_error)?,
        };
        Ok(Self { modifiers, key })
    }

    pub fn label(self) -> String {
        let mut parts = Vec::new();
        for (bit, name) in [(MOD_CONTROL, "Ctrl"), (MOD_ALT, "Alt"), (MOD_SHIFT, "Shift")] {
            if self.modifiers & bit != 0 {
                parts.push(name.to_owned());
            }
        }
        let key = if self.key >= u32::from(VK_F1) {
            format!("F{}", self.key - u32::from(VK_F1) + 1)
        } else {
            (self.key as u8 as char).to_string()
        };
        parts.push(key);
        parts.join("+")
    }

    fn syntax_error() -> String {
        "使用 Ctrl 或 Alt，搭配字母、数字或 F1–F11，例如 Ctrl+F1。".to_owned()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recognizes_function_keys_and_normalizes_modifiers() {
        let shortcut = Shortcut::parse("shift + CTRL + f1").unwrap();
        assert_eq!(shortcut.label(), FALLBACK);
        assert_eq!(shortcut.key, u32::from(VK_F1));
        assert_eq!(Shortcut::parse("alt+x").unwrap().label(), "Alt+X");
        assert!(Shortcut::parse("Shift+X").is_err());
        assert!(Shortcut::parse("Ctrl+Ctrl+X").is_err());
    }
}
