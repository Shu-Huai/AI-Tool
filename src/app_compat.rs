//! 少数应用的复制兼容档位。
//!
//! Adobe Acrobat 系列（以及同样实现的 CAJViewer）在 PDF 页面上不按常规走：
//!
//! - 页面上画的是应用自己的光标，不是 IDC_IBEAM，所以「点位是文本」的判定落空；
//! - 复制时用无窗口的 `OpenClipboard(NULL)`，`GetClipboardOwner()` 返回空句柄，
//!   按「剪贴板所有者进程 == 目标进程」认领写入会永远失败；
//! - 剪贴板是「按需渲染」的：复制只把格式挂上去，正文要等读者请求格式时才
//!   渲染出来，实测比 Ctrl+C 晚 1 秒左右，期间剪贴板被目标占着、读不到内容。
//!
//! 这些差异都只影响取词，不影响别的功能，因此按进程名给它们单独的档位，
//! 常规应用继续用严格判定。

use std::time::Duration;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct CopyProfile {
    /// 文本点位不靠 I 型光标判定：光标由应用自己绘制。
    pub custom_cursor: bool,
    /// 剪贴板所有者为空时也算目标写入了剪贴板。
    pub anonymous_owner: bool,
    /// 直接发 Ctrl+C：这类应用不认 Ctrl+Insert。
    pub direct_copy: bool,
    /// 文本按需渲染，读不到内容时要继续等而不是立刻放弃。
    pub delayed_text: bool,
    /// 等文本出现的上限。
    pub deadline: Duration,
}

impl CopyProfile {
    pub(crate) const STANDARD: Self = Self {
        custom_cursor: false,
        anonymous_owner: false,
        direct_copy: false,
        delayed_text: false,
        deadline: Duration::from_millis(220),
    };

    pub(crate) fn for_process(process: &str) -> Self {
        match process.trim().to_ascii_lowercase().as_str() {
            // Acrobat DC 64 位是 Acrobat.exe，旧版 32 位是 Acrord32.exe。
            "acrobat.exe" | "acrord32.exe" | "cajviewer.exe" => Self {
                custom_cursor: true,
                anonymous_owner: true,
                direct_copy: true,
                delayed_text: true,
                // 有选区时正文在 300 毫秒内就渲染出来；没选区要等到上限才放弃，\n                // 上限压短一点，避免在页面的空白处拖一下也卡一秒。
                deadline: Duration::from_millis(1200),
            },
            _ => Self::STANDARD,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn acrobat_gets_the_relaxed_profile() {
        for name in ["Acrobat.exe", "acrobat.exe", "ACRORD32.EXE", "cajviewer.exe"] {
            let profile = CopyProfile::for_process(name);
            assert!(profile.custom_cursor, "{name}");
            assert!(profile.anonymous_owner, "{name}");
            assert!(profile.direct_copy, "{name}");
            assert!(profile.delayed_text, "{name}");
        }
    }

    #[test]
    fn other_apps_keep_the_strict_profile() {
        for name in ["msedge.exe", "Code.exe", "WINWORD.EXE", "未知进程"] {
            assert_eq!(CopyProfile::for_process(name), CopyProfile::STANDARD, "{name}");
        }
    }
}

