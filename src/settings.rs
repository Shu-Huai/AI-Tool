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
    /// 传给网关的 `reasoning_effort`。这个网关认 `"off"` 关推理，
    /// 认不出 `"none"`（会 400）；关不掉时推理内容会占满 `max_tokens`。
    pub reasoning: String,
    /// 单次回复的 token 上限。推理算在里面，所以不能给太小。
    pub max_tokens: u32,
    /// 原样并进请求体的供应商扩展参数。
    ///
    /// 这是需求里「允许用户覆盖供应商扩展字段，基础请求字段有明确优先级」
    /// 的落点：基础请求体由程序拼好，这里的每一键深合并到最后，同一键冲突
    /// 时以这里为准。典型用法 `{"reasoning_effort": "off"}`——这个网关只认
    /// `"off"` 关推理，而通用库默认发 `"none"`（会被 400 拒），只能靠这一层
    /// 盖掉。留空表示不加任何扩展参数。
    pub provider_params: serde_json::Map<String, serde_json::Value>,
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            schema: SCHEMA,
            endpoint: DEFAULT_ENDPOINT.to_owned(),
            api_key: String::new(),
            model: DEFAULT_MODEL.to_owned(),
            language: "简体中文".to_owned(),
            reasoning: "off".to_owned(),
            max_tokens: 2048,
            provider_params: serde_json::Map::new(),
        }
    }
}

impl Settings {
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
            Ok(bytes) => serde_json::from_slice::<Settings>(&bytes).map_err(|error| {
                io::Error::new(
                    io::ErrorKind::InvalidData,
                    format!("{} 格式不对：{error}", path.display()),
                )
            }),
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

    /// 最终交给模型层的扩展参数，带固定优先级。
    ///
    /// 优先级从低到高：模型层自己的默认 → `reasoning` 字段（当
    /// `reasoning_effort` 发）→ `provider_params`（逐键覆盖，用户赢）。
    /// 这样老配置文件只改 `reasoning` 就够用，需要更细的控制时再动
    /// `provider_params`，两处写同一个键时以 `provider_params` 为准。
    pub fn extra_params(&self) -> Option<serde_json::Value> {
        let mut params = serde_json::Map::new();
        let reasoning = self.reasoning.trim();
        if !reasoning.is_empty() {
            params.insert(
                "reasoning_effort".to_owned(),
                serde_json::Value::String(reasoning.to_owned()),
            );
        }
        for (key, value) in &self.provider_params {
            params.insert(key.clone(), value.clone());
        }
        if params.is_empty() {
            None
        } else {
            Some(serde_json::Value::Object(params))
        }
    }
}

fn write_atomic(path: &Path, bytes: &[u8]) -> io::Result<()> {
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
        assert_eq!(settings.reasoning, "off");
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
            ..Settings::default()
        };
        original.save_to(&path).expect("应能写入");
        let loaded = Settings::load_from(&path).expect("应能读回");
        assert_eq!(loaded, original);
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
    fn reasoning_field_lowers_to_reasoning_effort() {
        let settings = Settings {
            reasoning: "off".to_owned(),
            ..Settings::default()
        };
        assert_eq!(
            settings.extra_params(),
            Some(serde_json::json!({"reasoning_effort": "off"}))
        );
    }

    #[test]
    fn provider_params_beat_the_reasoning_field_on_the_same_key() {
        let mut params = serde_json::Map::new();
        // 故意跟 reasoning 写反：扩展参数必须赢，否则「用户质覆盖」名不副实。
        params.insert("reasoning_effort".to_owned(), "high".into());
        let settings = Settings {
            reasoning: "off".to_owned(),
            provider_params: params,
            ..Settings::default()
        };
        assert_eq!(
            settings.extra_params(),
            Some(serde_json::json!({"reasoning_effort": "high"})),
            "同名键应以 provider_params 为准"
        );
    }

    #[test]
    fn no_reasoning_and_no_params_means_no_extension() {
        let settings = Settings {
            reasoning: String::new(),
            ..Settings::default()
        };
        assert_eq!(settings.extra_params(), None, "都没配时不应发扩展参数");
    }
}
