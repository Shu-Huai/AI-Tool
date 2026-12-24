//! 用户配置的读盘与落盘。
//!
//! 位置固定为 `%APPDATA%\AI Tool\settings.json`：开发时跑 `cargo run`、
//! 直接跑 release 的 exe、装成安装包，三种情况都是同一份文件，
//! 不会出现「开发时配好了、打包后又变空」的割裂。
//!
//! 这份文件同时是 WebDAV 的同步对象（见 `docs/WebDAV同步设计.md`），
//! 所以字段只增不改，旧版本读到不认识的键要能继续工作。

use serde::{Deserialize, Serialize};
use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};

/// 配置文件的结构版本，与 WebDAV 同步的兼容性判断相关。
pub const SCHEMA: u32 = 1;
pub const DEFAULT_RESTORE_MINUTES: u32 = 3;

/// 写进配置里的默认端点。用户可以在 JSON 里改。
const DEFAULT_ENDPOINT: &str = "https://api.commandcode.ai/provider/v1";
const DEFAULT_MODEL: &str = "deepseek/deepseek-v4.1-flash";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub schema: u32,
    /// 网关根地址，不含 `/chat/completions`；带不带尾斜杠都能用。
    pub endpoint: String,
    /// 网关密钥。按用户 2026-12-06 的决定随配置一起同步，明文存 WebDAV。
    pub api_key: String,
    /// 模型标识，原样透传给网关。
    pub model: String,
    /// 翻译的目标语言，写进提示词。
    pub language: String,
    pub source_language: String,
    pub quick_hotkey: String,
    /// 关闭小窗后还能续上同一入口的时长，单位分钟；0 表示关闭自动恢复。
    pub restore_minutes: u32,
    /// 登录 Windows 后自动启动，只驻留托盘，不弹主窗口。
    pub launch_at_login: bool,
    pub quick_disable_thinking: bool,
    pub tavily_api_key: String,
    /// 外观模式：`light` / `dark` / `system`。非法值按「跟随系统」处理。
    pub theme: String,
    /// 随旧版配置保留，当前版本的请求由发起窗口及快捷功能开关决定。
    pub reasoning: String,
    /// 单次回复的 token 上限。推理算在里面，所以不能给太小。
    pub max_tokens: u32,
    /// 兼容旧版 WebDAV 和本地设置，当前版本的请求不读取此字段。
    pub provider_params: serde_json::Map<String, serde_json::Value>,
    /// 当前会话的 AI 请求标识。只在本轮运行期间存在，不写入配置，也不参与 WebDAV 同步。
    #[serde(skip)]
    pub session_id: String,
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            schema: SCHEMA,
            endpoint: DEFAULT_ENDPOINT.to_owned(),
            api_key: String::new(),
            model: DEFAULT_MODEL.to_owned(),
            language: "auto".to_owned(),
            source_language: "auto".to_owned(),
            quick_hotkey: crate::hotkey::DEFAULT.to_owned(),
            restore_minutes: DEFAULT_RESTORE_MINUTES,
            launch_at_login: false,
            quick_disable_thinking: true,
            tavily_api_key: String::new(),
            theme: "system".to_owned(),
            reasoning: String::new(),
            max_tokens: 2048,
            provider_params: serde_json::Map::new(),
            session_id: String::new(),
        }
    }
}

/// 目标语言的别名表，写作时按名字长的优先匹配（`language_from_prefix`）。
const LANGUAGE_ALIASES: &[(&str, &str)] = &[
    ("德文", "Deutsch"),
    ("德语", "Deutsch"),
    ("german", "Deutsch"),
    ("deutsch", "Deutsch"),
    ("英文", "English"),
    ("英语", "English"),
    ("english", "English"),
    ("中文", "简体中文"),
    ("汉语", "简体中文"),
    ("简中", "简体中文"),
    ("简体中文", "简体中文"),
    ("简体", "简体中文"),
    ("chinese", "简体中文"),
    ("simplified chinese", "简体中文"),
    ("繁中", "繁體中文"),
    ("繁体中文", "繁體中文"),
    ("繁體中文", "繁體中文"),
    ("繁体", "繁體中文"),
    ("traditional chinese", "繁體中文"),
    ("日文", "日本語"),
    ("日语", "日本語"),
    ("日本語", "日本語"),
    ("japanese", "日本語"),
    ("韩文", "한국어"),
    ("韩语", "한국어"),
    ("한국어", "한국어"),
    ("korean", "한국어"),
    ("法文", "français"),
    ("法语", "français"),
    ("français", "français"),
    ("french", "français"),
    ("西班牙文", "español"),
    ("西班牙语", "español"),
    ("español", "español"),
    ("spanish", "español"),
    ("俄文", "русский"),
    ("俄语", "русский"),
    ("русский", "русский"),
    ("russian", "русский"),
];

/// 把用户写的语言名（如「德文」「german」）规整成写进提示词的正式名字。
pub fn normalize_language(word: &str) -> Option<&'static str> {
    let word = word.trim();
    LANGUAGE_ALIASES.iter()
        .find(|(alias, _)| word.eq_ignore_ascii_case(alias))
        .map(|(_, name)| *name)
}

/// 从一段文字的开头识别语言名，返回（正式名字，剩下的文字）。
pub fn language_from_prefix(text: &str) -> Option<(&'static str, &str)> {
    let text = text.trim_start();
    let mut aliases: Vec<(&str, &str)> = LANGUAGE_ALIASES.iter().copied().collect();
    aliases.sort_by_key(|(alias, _)| std::cmp::Reverse(alias.len()));
    for (alias, name) in aliases {
        let Some(head) = text.get(..alias.len()) else { continue };
        if head.eq_ignore_ascii_case(alias) {
            return Some((name, &text[alias.len()..]));
        }
    }
    None
}

/// 仅识别一整句换译指令，含有额外要求的内容仍可交给会话处理。
pub fn requested_translation_language(text: &str) -> Option<&'static str> {
    let text = text.trim().trim_end_matches(['。', '.', '！', '!']).trim_end();
    let lower = text.to_ascii_lowercase();
    let text = ["请帮我", "麻烦", "请", "帮我"].iter()
        .find_map(|prefix| lower.strip_prefix(*prefix)).unwrap_or(&lower).trim_start();
    let text = ["把这段", "把这句", "把原文", "将原文"].iter()
        .find_map(|prefix| text.strip_prefix(*prefix)).unwrap_or(text).trim_start();
    let language = [
        "重新翻译成", "再翻译成", "翻译成", "翻译为", "改译成", "换译成",
        "翻成", "译成", "换成", "改成", "translate it to ", "translate this to ",
        "translate into ", "translate to ",
    ].iter().find_map(|prefix| text.strip_prefix(*prefix))?.trim();
    normalize_language(language)
}

impl Settings {
    pub fn translation_source(&self, text: &str) -> &str {
        if self.source_language != "auto" && !self.source_language.is_empty() {
            return &self.source_language;
        }
        if text.chars().any(|ch| matches!(ch, '\u{3041}'..='\u{30fa}' | '\u{ff66}'..='\u{ff9f}')) {
            return "日本語";
        }
        if text.chars().any(|ch| matches!(ch, '\u{ac00}'..='\u{d7a3}')) {
            return "한국어";
        }
        let han = text.chars().filter(|ch| matches!(ch, '\u{3400}'..='\u{9fff}' | '\u{20000}'..='\u{323af}')).count();
        let latin = text.chars().filter(|ch| ch.is_ascii_alphabetic()).count();
        if han != 0 && han.saturating_mul(2) >= latin {
            return "中文";
        }
        "auto"
    }

    pub fn translation_target(&self, text: &str) -> &str {
        if self.language != "auto" && !self.language.is_empty() {
            return &self.language;
        }
        if matches!(self.translation_source(text), "中文" | "简体中文" | "繁體中文") {
            "English"
        } else {
            "简体中文"
        }
    }

    /// 配置文件该放哪：`%APPDATA%\AI Tool\settings.json`。
    ///
    /// 取不到 `APPDATA` 时退回当前目录，宁可放在旁边也不让程序起不来。
    pub fn path() -> PathBuf {
        match std::env::var_os("APPDATA") {
            Some(base) => Path::new(&base).join("AI Tool").join("settings.json"),
            None => PathBuf::from("settings.json"),
        }
    }

    /// 读配置；文件不存在时按默认值建一份，让用户能直接编辑。
    pub fn load_or_create() -> io::Result<Settings> {
        Settings::load_from(&Settings::path())
    }

    pub fn load_from(path: &Path) -> io::Result<Settings> {
        match fs::read(path) {
            Ok(bytes) => {
                let invalid = |error: serde_json::Error| {
                    io::Error::new(
                        io::ErrorKind::InvalidData,
                        format!("{} 格式不对：{error}", path.display()),
                    )
                };
                let mut value: serde_json::Value = serde_json::from_slice(&bytes).map_err(invalid)?;
                upgrade_restore_units(&mut value);
                serde_json::from_value(value).map_err(invalid)
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                let settings = Settings::default();
                settings.save_to(path)?;
                Ok(settings)
            }
            Err(error) => Err(error),
        }
    }

    pub fn save_to(&self, path: &Path) -> io::Result<()> {
        if let Some(parent) = path.parent() {
            if !parent.as_os_str().is_empty() {
                fs::create_dir_all(parent)?;
            }
        }
        let mut text = serde_json::to_vec_pretty(self)
            .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error.to_string()))?;
        text.push(b'\n');
        write_atomic(path, &text)
    }

    /// 真正发请求用；没配密钥就不要发，直接在界面上说清楚。
    pub fn is_configured(&self) -> bool {
        !self.api_key.trim().is_empty() && !self.endpoint.trim().is_empty()
    }

    pub fn search_configured(&self) -> bool {
        !self.tavily_api_key.trim().is_empty()
    }

    pub fn restore_millis(&self) -> u64 {
        u64::from(self.restore_minutes) * 60_000
    }
}

/// 旧版把「恢复最近会话」记成秒；换成分钟后按向上取整折算一次，
/// 免得 180 秒被当成 180 分钟。
fn upgrade_restore_units(value: &mut serde_json::Value) {
    let Some(object) = value.as_object_mut() else {
        return;
    };
    if object.contains_key("restore_minutes") {
        return;
    }
    let Some(seconds) = object.remove("restore_seconds").and_then(|value| value.as_u64()) else {
        return;
    };
    let minutes = serde_json::Value::from(seconds.div_ceil(60));
    object.insert("restore_minutes".to_owned(), minutes);
}

#[cfg(test)]
#[test]
fn translation_direction_uses_local_text_and_respects_overrides() {
    let mut settings = Settings::default();
    assert_eq!(settings.translation_target("你好，世界"), "English");
    assert_eq!(settings.translation_target("Hello, world"), "简体中文");
    assert_eq!(settings.translation_target("日本語の文章です"), "简体中文");
    settings.source_language = "English".to_owned();
    assert_eq!(settings.translation_target("你好"), "简体中文");
    settings.language = "日本語".to_owned();
    assert_eq!(settings.translation_target("你好"), "日本語");
}

#[cfg(test)]
#[test]
fn launch_at_login_defaults_off_and_survives_a_restart() {
    assert!(!Settings::default().launch_at_login);
    // 旧版本写下的 settings.json 还没有这个键，读到默认关闭。
    let legacy: Settings = serde_json::from_str(r#"{"schema":1}"#).unwrap();
    assert!(!legacy.launch_at_login);
    let enabled = Settings {
        launch_at_login: true,
        ..Settings::default()
    };
    let text = serde_json::to_string(&enabled).unwrap();
    let restored: Settings = serde_json::from_str(&text).unwrap();
    assert!(restored.launch_at_login);
}

#[cfg(test)]
#[test]
fn theme_defaults_to_system_for_old_files_and_survives_a_restart() {
    assert_eq!(Settings::default().theme, "system");
    let legacy: Settings = serde_json::from_str(r#"{"schema":1}"#).unwrap();
    assert_eq!(legacy.theme, "system");
    let dark = Settings {
        theme: "dark".to_owned(),
        ..Settings::default()
    };
    let text = serde_json::to_string(&dark).unwrap();
    let restored: Settings = serde_json::from_str(&text).unwrap();
    assert_eq!(restored.theme, "dark");
}

pub(crate) fn write_atomic(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let mut temporary = path.to_path_buf();
    let name = path
        .file_name()
        .and_then(|value| value.to_str())
        .unwrap_or("settings")
        .to_owned();
    temporary.set_file_name(format!("{name}.tmp"));
    let mut file = fs::File::create(&temporary)?;
    file.write_all(bytes)?;
    file.sync_all()?;
    drop(file);
    if let Err(error) = fs::rename(&temporary, path) {
        let _ = fs::remove_file(&temporary);
        return Err(error);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_language_command_must_match_the_entire_message() {
        for input in ["翻译成德文", "请把这段翻成德语。", "translate to German", "换成 Deutsch！"] {
            assert_eq!(requested_translation_language(input), Some("Deutsch"), "{input}");
        }
        assert_eq!(requested_translation_language("再翻译成英语"), Some("English"));
        assert_eq!(requested_translation_language("将原文译成繁体中文"), Some("繁體中文"));
        for input in ["如何翻译成德文？", "翻译成德文并解释语法", "翻译成德文：这是新文本", "德文", "翻成未知语"] {
            assert_eq!(requested_translation_language(input), None, "{input}");
        }
    }
    use std::sync::atomic::{AtomicU32, Ordering};

    fn scratch(name: &str) -> PathBuf {
        static COUNTER: AtomicU32 = AtomicU32::new(0);
        let id = COUNTER.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "aitool-settings-{}-{}-{}",
            std::process::id(),
            id,
            name
        ));
        let _ = fs::remove_dir_all(&dir);
        dir
    }

    #[test]
    fn creates_a_readable_default_when_the_file_is_absent() {
        let dir = scratch("default");
        let path = dir.join("AI Tool").join("settings.json");
        let settings = Settings::load_from(&path).expect("应能创建默认配置");
        assert!(path.exists(), "缺失时应把默认配置写到盘上");
        assert_eq!(settings.schema, SCHEMA);
        assert_eq!(settings.endpoint, DEFAULT_ENDPOINT);
        assert_eq!(settings.model, DEFAULT_MODEL);
        assert!(settings.quick_disable_thinking);
        assert_eq!(settings.restore_millis(), 180_000);
        assert!(!settings.is_configured(), "默认没有密钥，不应被当成已配置");
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn round_trips_every_field_including_the_key() {
        let dir = scratch("roundtrip");
        let path = dir.join("settings.json");
        let original = Settings {
            api_key: "user-abc".to_owned(),
            language: "English".to_owned(),
            max_tokens: 512,
            restore_minutes: 90,
            quick_disable_thinking: false,
            ..Settings::default()
        };
        original.save_to(&path).expect("应能写入");
        let loaded = Settings::load_from(&path).expect("应能读回");
        assert_eq!(loaded, original);
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn old_restore_window_in_seconds_becomes_minutes() {
        let dir = scratch("restore-units");
        let path = dir.join("settings.json");
        fs::create_dir_all(&dir).unwrap();
        fs::write(&path, br#"{"schema":1,"restore_seconds":180}"#).unwrap();
        let loaded = Settings::load_from(&path).expect("旧键应被折算，不该报错");
        assert_eq!(loaded.restore_minutes, 3);
        assert_eq!(loaded.restore_millis(), 180_000);
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn old_restore_window_rounds_up_and_never_down_to_nothing() {
        let dir = scratch("restore-round");
        let path = dir.join("settings.json");
        fs::create_dir_all(&dir).unwrap();
        fs::write(&path, br#"{"schema":1,"restore_seconds":90}"#).unwrap();
        // 90 秒 = 1.5 分钟：向上取整成 2 分钟，不能折成 0（0 是不恢复）。
        let loaded = Settings::load_from(&path).expect("旧键应被折算");
        assert_eq!(loaded.restore_minutes, 2);
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn unknown_keys_and_missing_keys_both_survive() {
        let dir = scratch("forward");
        let path = dir.join("settings.json");
        fs::create_dir_all(&dir).unwrap();
        // 模拟更新版本写下的文件：有未知键、缺一些键。
        fs::write(
            &path,
            br#"{"schema":1,"api_key":"k","webdav":{"url":"https://example"}}"#,
        )
        .unwrap();
        let loaded = Settings::load_from(&path).expect("未知键应被忽略，缺的键应取默认值");
        assert_eq!(loaded.api_key, "k");
        assert_eq!(loaded.model, DEFAULT_MODEL);
        assert_eq!(loaded.max_tokens, 2048);
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn a_corrupt_file_reports_the_path_instead_of_silently_resetting() {
        let dir = scratch("corrupt");
        let path = dir.join("settings.json");
        fs::create_dir_all(&dir).unwrap();
        fs::write(&path, b"{ not json").unwrap();
        let error = Settings::load_from(&path).expect_err("坏文件必须报错，不能当默认值覆盖掉");
        assert_eq!(error.kind(), io::ErrorKind::InvalidData);
        assert!(
            error.to_string().contains("settings.json"),
            "错误信息要指出是哪个文件：{error}"
        );
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn saving_replaces_the_file_without_leaving_a_temp_behind() {
        let dir = scratch("temp");
        let path = dir.join("settings.json");
        Settings::default().save_to(&path).unwrap();
        Settings {
            model: "other".to_owned(),
            ..Settings::default()
        }
        .save_to(&path)
        .unwrap();
        assert!(!dir.join("settings.json.tmp").exists(), "临时文件应已改名");
        let loaded = Settings::load_from(&path).unwrap();
        assert_eq!(loaded.model, "other");
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn blank_key_or_endpoint_means_not_configured() {
        let mut settings = Settings::default();
        settings.api_key = "   ".to_owned();
        assert!(!settings.is_configured());
        settings.api_key = "k".to_owned();
        settings.endpoint = String::new();
        assert!(!settings.is_configured());
        settings.endpoint = DEFAULT_ENDPOINT.to_owned();
        assert!(settings.is_configured());
    }

    #[test]
    fn provider_params_round_trip_through_the_file() {
        let dir = scratch("params");
        let path = dir.join("settings.json");
        let mut params = serde_json::Map::new();
        params.insert("reasoning_effort".to_owned(), "off".into());
        params.insert("top_p".to_owned(), 0.9.into());
        let original = Settings {
            provider_params: params,
            ..Settings::default()
        };
        original.save_to(&path).expect("应能写入");
        // 直接看文件里的键名，防止序列化改成了别的形状。
        let text = fs::read_to_string(&path).unwrap();
        assert!(
            text.contains("\"provider_params\""),
            "配置文件应原样出现 provider_params，实际是：{text}"
        );
        let loaded = Settings::load_from(&path).expect("应能读回");
        assert_eq!(
            loaded.provider_params.get("reasoning_effort"),
            Some(&"off".into())
        );
        assert_eq!(loaded.provider_params.get("top_p"), Some(&0.9.into()));
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn old_settings_get_defaults_for_the_new_controls() {
        let settings: Settings = serde_json::from_value(serde_json::json!({
            "reasoning": "high", "provider_params": {"reasoning_effort": "high"}
        })).unwrap();
        assert_eq!(settings.restore_minutes, DEFAULT_RESTORE_MINUTES);
        assert!(settings.quick_disable_thinking);
    }

    #[test]
    fn settings_ignores_a_legacy_tool_permission_key() {
        let mut value = serde_json::to_value(Settings::default()).unwrap();
        value["tool_permission"] = serde_json::json!("full");
        let settings: Settings = serde_json::from_value(value).unwrap();
        let written = serde_json::to_value(&settings).unwrap();
        assert!(written.get("tool_permission").is_none(), "工具审批不再写进全局设置：{written}");
    }
}
