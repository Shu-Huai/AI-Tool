//! 用户配置的读盘与落盘。
//!
//! 位置固定为 `%APPDATA%\AI Tool\settings.json`：开发时跑 `cargo run`、
//! 直接跑 release 的 exe、装成安装包，三种情况都是同一份文件，
//! 不会出现「开发时配好了、打包后又变空」的割裂。
//!
//! 这份文件同时是 WebDAV 的同步对象（见 `docs/WebDAV同步设计.md`），
//! 所以字段只增不改，旧版本读到不认识的键要能继续工作。

use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};

/// 配置文件的结构版本，与 WebDAV 同步的兼容性判断相关。
pub const SCHEMA: u32 = 1;
pub const DEFAULT_RESTORE_MINUTES: u32 = 3;

/// 写进配置里的默认端点。用户可以在 JSON 里改。
const DEFAULT_ENDPOINT: &str = "https://api.commandcode.ai/provider/v1";
const DEFAULT_MODEL: &str = "deepseek/deepseek-v4.1-flash";
const DEFAULT_PROVIDER_ID: &str = "default";
const DEFAULT_PROVIDER_NAME: &str = "默认供应商";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ProviderModel {
    pub id: String,
    pub added_at: u64,
    /// 模型上下文窗口（tokens）；缺省按 32768。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context_window: Option<u32>,
    /// 输入软预算（tokens）；缺省用窗口扣减后的全部余量。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub soft_input_budget: Option<u32>,
}

impl Default for ProviderModel {
    fn default() -> Self {
        Self { id: String::new(), added_at: 0, context_window: None, soft_input_budget: None }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Provider {
    pub id: String,
    pub name: String,
    pub endpoint: String,
    pub api_key: String,
    pub created_at: u64,
    #[serde(default, with = "model_map")]
    pub models: Vec<ProviderModel>,
}

impl Default for Provider {
    fn default() -> Self {
        Self {
            id: String::new(),
            name: String::new(),
            endpoint: String::new(),
            api_key: String::new(),
            created_at: 0,
            models: Vec::new(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModelRef {
    pub provider_id: String,
    pub model_id: String,
}

impl Serialize for ModelRef {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: serde::Serializer,
    {
        (&self.provider_id, &self.model_id).serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for ModelRef {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        let (provider_id, model_id) = <(String, String)>::deserialize(deserializer)?;
        Ok(Self { provider_id, model_id })
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedModel {
    pub selection: ModelRef,
    pub provider_name: String,
    pub endpoint: String,
    pub api_key: String,
    pub model: String,
    pub context_window: Option<u32>,
    pub soft_input_budget: Option<u32>,
}

impl ResolvedModel {
    /// 只覆盖请求使用的三个镜像字段，其他设置原样保留。
    pub fn apply(&self, settings: &mut Settings) {
        settings.endpoint = self.endpoint.clone();
        settings.api_key = self.api_key.clone();
        settings.model = self.model.clone();
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ResolveError {
    PinnedGone,
    NoDefault,
    Unusable(String),
}

impl ResolveError {
    pub fn message(&self) -> String {
        match self {
            ResolveError::PinnedGone => "所选模型已不存在，请重新选择模型。".to_owned(),
            ResolveError::NoDefault => {
                "还没有可用的默认模型：请到设置里添加供应商、获取模型并选择默认模型。".to_owned()
            }
            ResolveError::Unusable(text) => text.clone(),
        }
    }
}

impl Provider {
    pub fn unusable_reason(&self) -> Option<String> {
        let name = if self.name.trim().is_empty() {
            "未命名供应商"
        } else {
            self.name.trim()
        };
        let endpoint = self.endpoint.trim();
        if endpoint.is_empty() || !(endpoint.starts_with("http://") || endpoint.starts_with("https://")) {
            return Some(format!("供应商「{name}」的 API 端点是空的或格式不对。"));
        }
        if self.api_key.trim().is_empty() {
            return Some(format!("供应商「{name}」还没有填写 API Key。"));
        }
        None
    }

}

mod model_map {
    use super::ProviderModel;
    use serde::{Deserialize, Deserializer, Serialize, Serializer};
    use std::collections::BTreeMap;

    pub fn serialize<S>(models: &Vec<ProviderModel>, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        let map: BTreeMap<&str, &ProviderModel> = models.iter().map(|model| (model.id.as_str(), model)).collect();
        map.serialize(serializer)
    }

    pub fn deserialize<'de, D>(deserializer: D) -> Result<Vec<ProviderModel>, D::Error>
    where
        D: Deserializer<'de>,
    {
        let map = BTreeMap::<String, ProviderModel>::deserialize(deserializer)?;
        Ok(map
            .into_iter()
            .map(|(id, mut model)| {
                model.id = id;
                model
            })
            .collect())
    }
}

mod provider_map {
    use super::Provider;
    use serde::{Deserialize, Deserializer, Serialize, Serializer};
    use std::collections::BTreeMap;

    pub fn serialize<S>(providers: &Vec<Provider>, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        let map: BTreeMap<&str, &Provider> = providers.iter().map(|provider| (provider.id.as_str(), provider)).collect();
        map.serialize(serializer)
    }

    pub fn deserialize<'de, D>(deserializer: D) -> Result<Vec<Provider>, D::Error>
    where
        D: Deserializer<'de>,
    {
        let map = BTreeMap::<String, Provider>::deserialize(deserializer)?;
        Ok(map
            .into_iter()
            .map(|(id, mut provider)| {
                provider.id = id;
                provider
            })
            .collect())
    }
}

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
    /// 全部模型供应商；JSON 里是供应商 id 索引的对象。
    #[serde(default, with = "provider_map")]
    pub providers: Vec<Provider>,
    /// 默认模型；JSON 里是 `[provider_id, model_id]` 两元素数组或 null。
    pub default_model: Option<ModelRef>,
    /// 未来版本写入的未知顶层键，原样保留。
    #[serde(flatten)]
    pub extra: BTreeMap<String, serde_json::Value>,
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
        let provider = Provider {
            id: DEFAULT_PROVIDER_ID.to_owned(),
            name: DEFAULT_PROVIDER_NAME.to_owned(),
            endpoint: DEFAULT_ENDPOINT.to_owned(),
            api_key: String::new(),
            created_at: 0,
            models: vec![ProviderModel {
                id: DEFAULT_MODEL.to_owned(),
                added_at: 0,
             ..Default::default() }],
        };
        Settings {
            schema: SCHEMA,
            endpoint: DEFAULT_ENDPOINT.to_owned(),
            api_key: String::new(),
            model: DEFAULT_MODEL.to_owned(),
            providers: vec![provider],
            default_model: Some(ModelRef {
                provider_id: DEFAULT_PROVIDER_ID.to_owned(),
                model_id: DEFAULT_MODEL.to_owned(),
            }),
            extra: BTreeMap::new(),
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

    /// 反序列化设置：旧格式先迁移成供应商/模型形状，再规范化。
    pub fn from_value(value: serde_json::Value) -> Result<Settings, serde_json::Error> {
        let mut value = value;
        if let Some(object) = value.as_object_mut() {
            // 已退役的旧键不再写回文件；其余未知键保留在 extra 里。
            object.remove("tool_permission");
        }
        upgrade_providers(&mut value);
        let mut settings: Settings = serde_json::from_value(value)?;
        settings.normalize();
        Ok(settings)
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
                Settings::from_value(value).map_err(invalid)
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
        let mut normalized = self.clone();
        normalized.normalize();
        let mut text = serde_json::to_vec_pretty(&normalized)
            .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error.to_string()))?;
        text.push(b'\n');
        write_atomic(path, &text)
    }

    /// 真正发请求用；没配密钥就不要发，直接在界面上说清楚。
    pub fn is_configured(&self) -> bool {
        self.resolve_model(None).is_ok()
    }

    /// 解析一次请求要用的供应商与模型；指定模型失效与可用性问题返回不同错误。
    pub fn resolve_model(&self, pinned: Option<&ModelRef>) -> Result<ResolvedModel, ResolveError> {
        let selection = match pinned {
            Some(selection) => {
                if !self.contains_model(selection) {
                    return Err(ResolveError::PinnedGone);
                }
                selection.clone()
            }
            None => {
                let selection = self.default_model.clone().ok_or(ResolveError::NoDefault)?;
                if !self.contains_model(&selection) {
                    return Err(ResolveError::NoDefault);
                }
                selection
            }
        };
        let provider = self
            .providers
            .iter()
            .find(|provider| provider.id == selection.provider_id)
            .ok_or(ResolveError::NoDefault)?;
        if let Some(reason) = provider.unusable_reason() {
            return Err(ResolveError::Unusable(reason));
        }
        let entry = provider.models.iter().find(|entry| entry.id == selection.model_id);
        Ok(ResolvedModel {
            selection: selection.clone(),
            provider_name: provider.name.clone(),
            endpoint: provider.endpoint.clone(),
            api_key: provider.api_key.clone(),
            model: selection.model_id,
            context_window: entry.and_then(|entry| entry.context_window),
            soft_input_budget: entry.and_then(|entry| entry.soft_input_budget),
        })
    }

    /// 按模型 id 取上下文窗口与输入软预算（优先当前默认模型所在的供应商）。
    pub fn model_limits(&self, model_id: &str) -> (Option<u32>, Option<u32>) {
        let preferred = self
            .default_model
            .as_ref()
            .filter(|selection| selection.model_id == model_id)
            .and_then(|selection| self.providers.iter().find(|provider| provider.id == selection.provider_id));
        let provider = preferred.or_else(|| {
            self.providers
                .iter()
                .find(|provider| provider.models.iter().any(|entry| entry.id == model_id))
        });
        match provider.and_then(|provider| provider.models.iter().find(|entry| entry.id == model_id)) {
            Some(entry) => (entry.context_window, entry.soft_input_budget),
            None => (None, None),
        }
    }

    /// 为一次请求准备有效设置；仅当指定模型已不存在时清除它并回退默认模型。
    pub fn prepare_request(&self, pinned: Option<&ModelRef>) -> Result<(Settings, bool), ResolveError> {
        match self.resolve_model(pinned) {
            Ok(resolved) => {
                let mut effective = self.clone();
                resolved.apply(&mut effective);
                Ok((effective, false))
            }
            Err(ResolveError::PinnedGone) if pinned.is_some() => {
                let resolved = self.resolve_model(None)?;
                let mut effective = self.clone();
                resolved.apply(&mut effective);
                Ok((effective, true))
            }
            Err(error) => Err(error),
        }
    }

    /// 清理并排序供应商/模型，修复无效默认模型，再刷新旧字段镜像。
    pub fn normalize(&mut self) {
        for provider in &mut self.providers {
            provider.id = provider.id.trim().to_owned();
            provider.name = provider.name.trim().to_owned();
            provider.endpoint = provider.endpoint.trim().to_owned();
            provider.api_key = provider.api_key.trim().to_owned();
            for model in &mut provider.models {
                model.id = model.id.trim().to_owned();
            }
        }
        self.providers.retain(|provider| !provider.id.is_empty());
        for provider in &mut self.providers {
            provider.models.retain(|model| !model.id.is_empty());
            provider.models.sort_by(|a, b| {
                a.added_at
                    .cmp(&b.added_at)
                    .then_with(|| a.id.cmp(&b.id))
            });
            let mut seen = BTreeSet::new();
            provider.models.retain(|model| seen.insert(model.id.clone()));
            if provider.name.is_empty() {
                provider.name = "未命名供应商".to_owned();
            }
        }
        self.providers.sort_by(|a, b| {
            a.created_at
                .cmp(&b.created_at)
                .then_with(|| a.id.cmp(&b.id))
        });
        let mut seen_providers = BTreeSet::new();
        self.providers
            .retain(|provider| seen_providers.insert(provider.id.clone()));

        let valid_default = self
            .default_model
            .as_ref()
            .is_some_and(|selection| self.contains_model(selection));
        if !valid_default {
            self.default_model = self.providers.iter().find_map(|provider| {
                provider.models.first().map(|model| ModelRef {
                    provider_id: provider.id.clone(),
                    model_id: model.id.clone(),
                })
            });
        }
        self.refresh_legacy_mirror();
    }

    /// 把默认模型对应的端点和密钥写回旧版扁平字段，供旧版本读取。
    pub fn refresh_legacy_mirror(&mut self) {
        self.endpoint.clear();
        self.api_key.clear();
        self.model.clear();
        let Some(selection) = &self.default_model else {
            return;
        };
        let Some(provider) = self
            .providers
            .iter()
            .find(|provider| provider.id == selection.provider_id)
        else {
            return;
        };
        let Some(model) = provider
            .models
            .iter()
            .find(|model| model.id == selection.model_id)
        else {
            return;
        };
        self.endpoint = provider.endpoint.clone();
        self.api_key = provider.api_key.clone();
        self.model = model.id.clone();
    }

    pub fn contains_model(&self, selection: &ModelRef) -> bool {
        self.providers.iter().any(|provider| {
            provider.id == selection.provider_id
                && provider.models.iter().any(|model| model.id == selection.model_id)
        })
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

/// 旧版只有一组 endpoint/api_key/model；迁移成唯一默认供应商，并固定 id 与时间戳。
fn upgrade_providers(value: &mut serde_json::Value) {
    let Some(object) = value.as_object_mut() else {
        return;
    };
    if object.contains_key("providers") {
        return;
    }
    let endpoint = object
        .get("endpoint")
        .and_then(serde_json::Value::as_str)
        .unwrap_or(DEFAULT_ENDPOINT)
        .trim()
        .to_owned();
    let api_key = object
        .get("api_key")
        .and_then(serde_json::Value::as_str)
        .unwrap_or("")
        .trim()
        .to_owned();
    let model = object
        .get("model")
        .and_then(serde_json::Value::as_str)
        .unwrap_or(DEFAULT_MODEL)
        .trim()
        .to_owned();
    let mut models = serde_json::Map::new();
    let default_model = if model.is_empty() {
        serde_json::Value::Null
    } else {
        models.insert(
            model.clone(),
            serde_json::json!({"id": model, "added_at": 0}),
        );
        serde_json::json!(["default", model])
    };
    let provider = serde_json::json!({
        "id": DEFAULT_PROVIDER_ID,
        "name": DEFAULT_PROVIDER_NAME,
        "endpoint": endpoint,
        "api_key": api_key,
        "created_at": 0,
        "models": models,
    });
    let mut providers = serde_json::Map::new();
    providers.insert(DEFAULT_PROVIDER_ID.to_owned(), provider);
    object.insert("providers".to_owned(), serde_json::Value::Object(providers));
    object.insert("default_model".to_owned(), default_model);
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

    fn sample_two_providers() -> Settings {
        let mut settings = Settings::default();
        settings.providers = vec![
            Provider {
                id: "p-1".to_owned(),
                name: "commandcode".to_owned(),
                endpoint: "https://api.example.com/v1".to_owned(),
                api_key: "sk-test".to_owned(),
                created_at: 10,
                models: vec![
                    ProviderModel { id: "deepseek/v4".to_owned(), added_at: 10, ..Default::default() },
                    ProviderModel { id: "second".to_owned(), added_at: 20, ..Default::default() },
                ],
            },
            Provider {
                id: "p-2".to_owned(),
                name: "备用".to_owned(),
                endpoint: "https://api.second.com/v1".to_owned(),
                api_key: "sk-second".to_owned(),
                created_at: 20,
                models: vec![ProviderModel { id: "other".to_owned(), added_at: 30, ..Default::default() }],
            },
        ];
        settings.default_model = Some(ModelRef {
            provider_id: "p-1".to_owned(),
            model_id: "deepseek/v4".to_owned(),
        });
        settings.normalize();
        settings
    }

    #[test]
    fn providers_and_models_serialize_as_id_keyed_maps_and_default_as_pair() {
        let s = sample_two_providers();
        let v = serde_json::to_value(&s).unwrap();
        assert!(v["providers"].is_object());
        assert!(v["providers"]["p-1"]["models"].is_object());
        assert_eq!(v["providers"]["p-1"]["models"]["deepseek/v4"]["id"], "deepseek/v4");
        assert_eq!(v["default_model"], serde_json::json!(["p-1", "deepseek/v4"]));
        let back: Settings = serde_json::from_value(v).unwrap();
        assert_eq!(back.providers, s.providers);
        assert_eq!(back.default_model, s.default_model);
    }

    #[test]
    fn old_settings_migrate_to_default_provider_with_fixed_id_and_zero_times() {
        let old = serde_json::json!({"schema":1,"endpoint":"https://x/v1","api_key":"k","model":"m"});
        let s = Settings::from_value(old).unwrap();
        assert_eq!(s.providers.len(), 1);
        assert_eq!(s.providers[0].id, "default");
        assert_eq!(s.providers[0].name, "默认供应商");
        assert_eq!(s.providers[0].created_at, 0);
        assert_eq!(s.providers[0].models, vec![ProviderModel { id: "m".into(), added_at: 0, ..Default::default() }]);
        assert_eq!(s.default_model, Some(ModelRef { provider_id: "default".into(), model_id: "m".into() }));
    }

    #[test]
    fn new_settings_have_default_provider_and_model() {
        let s = Settings::default();
        assert_eq!(s.providers.len(), 1);
        assert_eq!(s.providers[0].id, "default");
        assert_eq!(s.providers[0].created_at, 0);
        assert_eq!(s.providers[0].models, vec![ProviderModel { id: DEFAULT_MODEL.into(), added_at: 0, ..Default::default() }]);
        assert_eq!(s.default_model, Some(ModelRef { provider_id: "default".into(), model_id: DEFAULT_MODEL.into() }));
        assert_eq!((s.endpoint.as_str(), s.api_key.as_str(), s.model.as_str()), (DEFAULT_ENDPOINT, "", DEFAULT_MODEL));
    }

    #[test]
    fn empty_providers_object_does_not_revive_from_legacy_fields() {
        let s = Settings::from_value(serde_json::json!({
            "providers": {}, "endpoint": "https://old/v1", "api_key": "k", "model": "m"
        })).unwrap();
        assert!(s.providers.is_empty());
        assert_eq!(s.default_model, None);
        assert_eq!((s.endpoint.as_str(), s.api_key.as_str(), s.model.as_str()), ("", "", ""));
    }

    #[test]
    fn normalize_repairs_default_model_in_provider_then_model_order() {
        let mut s = Settings::default();
        s.providers = vec![
            Provider {
                id: "p-late".to_owned(),
                name: "后建".to_owned(),
                endpoint: "https://late/v1".to_owned(),
                api_key: "late-key".to_owned(),
                created_at: 20,
                models: vec![],
            },
            Provider {
                id: "p-early".to_owned(),
                name: "先建".to_owned(),
                endpoint: "https://early/v1".to_owned(),
                api_key: "early-key".to_owned(),
                created_at: 10,
                models: vec![
                    ProviderModel { id: "m2".to_owned(), added_at: 20, ..Default::default() },
                    ProviderModel { id: "m1".to_owned(), added_at: 10, ..Default::default() },
                ],
            },
        ];
        s.default_model = Some(ModelRef { provider_id: "p-early".to_owned(), model_id: "gone".to_owned() });
        s.normalize();
        assert_eq!(s.default_model, Some(ModelRef { provider_id: "p-early".into(), model_id: "m1".into() }));
        assert_eq!((s.endpoint.as_str(), s.api_key.as_str(), s.model.as_str()), ("https://early/v1", "early-key", "m1"));
        assert_eq!(s.providers[0].id, "p-early");
    }

    #[test]
    fn normalize_drops_empty_and_duplicate_ids_and_keeps_earliest_model_added_at() {
        let mut s = Settings::default();
        s.providers = vec![
            Provider {
                id: " p ".to_owned(),
                name: "  ".to_owned(),
                endpoint: " https://p/v1 ".to_owned(),
                api_key: " k ".to_owned(),
                created_at: 5,
                models: vec![
                    ProviderModel { id: " m ".to_owned(), added_at: 30, ..Default::default() },
                    ProviderModel { id: "m".to_owned(), added_at: 10, ..Default::default() },
                    ProviderModel { id: "  ".to_owned(), added_at: 20, ..Default::default() },
                ],
            },
            Provider {
                id: "p".to_owned(),
                name: "重复".to_owned(),
                endpoint: "https://dup/v1".to_owned(),
                api_key: "dup-key".to_owned(),
                created_at: 9,
                models: vec![ProviderModel { id: "x".to_owned(), added_at: 1, ..Default::default() }],
            },
            Provider {
                id: "  ".to_owned(),
                name: "空".to_owned(),
                endpoint: "https://empty/v1".to_owned(),
                api_key: "empty-key".to_owned(),
                created_at: 1,
                models: vec![],
            },
        ];
        s.normalize();
        assert_eq!(s.providers.len(), 1);
        assert_eq!(s.providers[0].id, "p");
        assert_eq!(s.providers[0].name, "未命名供应商");
        assert_eq!(s.providers[0].endpoint, "https://p/v1");
        assert_eq!(s.providers[0].api_key, "k");
        assert_eq!(s.providers[0].models, vec![ProviderModel { id: "m".into(), added_at: 10, ..Default::default() }]);
    }

    #[test]
    fn providers_or_models_with_wrong_shape_are_format_errors() {
        assert!(Settings::from_value(serde_json::json!({"providers": []})).is_err());
        assert!(Settings::from_value(serde_json::json!({
            "providers": {"p":{"id":"p","models":[]}}
        })).is_err());
    }

    #[test]
    fn unknown_future_keys_survive_migration_and_save_round_trip() {
        let dir = scratch("future");
        let path = dir.join("settings.json");
        fs::create_dir_all(&dir).unwrap();
        fs::write(&path, br#"{"schema":1,"endpoint":"https://x/v1","api_key":"k","model":"m","future_flag":true}"#).unwrap();
        let s = Settings::load_from(&path).unwrap();
        assert!(!s.providers.is_empty());
        assert_eq!(s.extra["future_flag"], serde_json::json!(true));
        let value = serde_json::to_value(&s).unwrap();
        assert_eq!(value["future_flag"], serde_json::json!(true));
        s.save_to(&path).unwrap();
        let back = Settings::load_from(&path).unwrap();
        assert_eq!(back.extra["future_flag"], serde_json::json!(true));
        let _ = fs::remove_dir_all(dir);
    }

    fn provider_with(name: &str, endpoint: &str, key: &str) -> Settings {
        let mut settings = Settings::default();
        settings.providers[0].name = name.to_owned();
        settings.providers[0].endpoint = endpoint.to_owned();
        settings.providers[0].api_key = key.to_owned();
        settings.refresh_legacy_mirror();
        settings
    }

    #[test]
    fn resolve_default_returns_endpoint_key_and_model() {
        let s = sample_two_providers();
        let r = s.resolve_model(None).unwrap();
        assert_eq!(r.selection, s.default_model.clone().unwrap());
        assert_eq!(r.endpoint, "https://api.example.com/v1");
        assert_eq!(r.api_key, "sk-test");
        assert_eq!(r.provider_name, "commandcode");
    }

    #[test]
    fn resolve_pin_missing_provider_or_model_is_pinned_gone() {
        let s = sample_two_providers();
        assert_eq!(
            s.resolve_model(Some(&ModelRef { provider_id: "nope".into(), model_id: "m".into() })),
            Err(ResolveError::PinnedGone)
        );
        assert_eq!(
            s.resolve_model(Some(&ModelRef { provider_id: "p-1".into(), model_id: "gone".into() })),
            Err(ResolveError::PinnedGone)
        );
    }

    #[test]
    fn resolve_no_models_is_no_default() {
        let mut s = sample_two_providers();
        s.providers.clear();
        s.default_model = None;
        s.refresh_legacy_mirror();
        assert_eq!(s.resolve_model(None), Err(ResolveError::NoDefault));
        assert!(!s.is_configured());
    }

    #[test]
    fn resolve_unusable_provider_names_the_provider() {
        let s = provider_with("供应商甲", "https://x/v1", "");
        assert_eq!(
            s.resolve_model(None).unwrap_err(),
            ResolveError::Unusable("供应商「供应商甲」还没有填写 API Key。".into())
        );
        let s = provider_with("供应商乙", "ftp://x/v1", "k");
        assert_eq!(
            s.resolve_model(None).unwrap_err(),
            ResolveError::Unusable("供应商「供应商乙」的 API 端点是空的或格式不对。".into())
        );
        let s = provider_with("供应商丙", "", "k");
        assert_eq!(
            s.resolve_model(None).unwrap_err(),
            ResolveError::Unusable("供应商「供应商丙」的 API 端点是空的或格式不对。".into())
        );
    }

    #[test]
    fn prepare_request_clears_missing_pin_and_uses_default() {
        let s = sample_two_providers();
        let gone = ModelRef { provider_id: "gone".into(), model_id: "m".into() };
        let (effective, cleared) = s.prepare_request(Some(&gone)).unwrap();
        assert!(cleared);
        assert_eq!(effective.model, s.default_model.as_ref().unwrap().model_id);
        assert!(effective.api_key.len() > 0 && effective.endpoint.starts_with("https://"));
    }

    #[test]
    fn prepare_request_keeps_unusable_pin_error_without_falling_back() {
        let mut s = sample_two_providers();
        s.providers[0].api_key.clear();
        s.refresh_legacy_mirror();
        let pin = ModelRef {
            provider_id: "p-1".into(),
            model_id: s.providers[0].models[0].id.clone(),
        };
        let err = s.prepare_request(Some(&pin)).unwrap_err();
        assert!(matches!(err, ResolveError::Unusable(_)));
        assert!(err.message().contains("commandcode"));
    }

    #[test]
    fn resolved_apply_only_overwrites_endpoint_key_model() {
        let s = sample_two_providers();
        let mut target = s.clone();
        target.language = "ja".into();
        target.tavily_api_key = "t".into();
        let r = s.resolve_model(None).unwrap();
        r.apply(&mut target);
        assert_eq!(
            (target.endpoint.as_str(), target.api_key.as_str(), target.model.as_str()),
            (r.endpoint.as_str(), r.api_key.as_str(), r.model.as_str())
        );
        assert_eq!((target.language.as_str(), target.tavily_api_key.as_str()), ("ja", "t"));
    }

    #[test]
    fn resolve_default_model_pointing_at_missing_object_is_no_default() {
        let mut s = sample_two_providers();
        s.default_model = Some(ModelRef { provider_id: "p-1".into(), model_id: "gone".into() });
        assert_eq!(s.resolve_model(None), Err(ResolveError::NoDefault));
    }

    #[test]
    fn resolve_error_messages_are_exact() {
        assert_eq!(ResolveError::PinnedGone.message(), "所选模型已不存在，请重新选择模型。");
        assert_eq!(
            ResolveError::NoDefault.message(),
            "还没有可用的默认模型：请到设置里添加供应商、获取模型并选择默认模型。"
        );
        assert_eq!(ResolveError::Unusable("原因".into()).message(), "原因");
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
        let mut original = Settings {
            api_key: "user-abc".to_owned(),
            language: "English".to_owned(),
            max_tokens: 512,
            restore_minutes: 90,
            quick_disable_thinking: false,
            ..Settings::default()
        };
        original.providers[0].api_key = "user-abc".to_owned();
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
        let mut updated = Settings::default();
        updated.providers[0]
            .models
            .push(ProviderModel { id: "other".to_owned(), added_at: 1, ..Default::default() });
        updated.default_model = Some(ModelRef {
            provider_id: "default".to_owned(),
            model_id: "other".to_owned(),
        });
        updated.refresh_legacy_mirror();
        updated.save_to(&path).unwrap();
        assert!(!dir.join("settings.json.tmp").exists(), "临时文件应已改名");
        let loaded = Settings::load_from(&path).unwrap();
        assert_eq!(loaded.model, "other");
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn blank_key_or_endpoint_means_not_configured() {
        let mut settings = Settings::default();
        settings.providers[0].api_key = "   ".to_owned();
        settings.refresh_legacy_mirror();
        assert!(!settings.is_configured());
        settings.providers[0].api_key = "k".to_owned();
        settings.providers[0].endpoint = String::new();
        settings.refresh_legacy_mirror();
        assert!(!settings.is_configured());
        settings.providers[0].endpoint = DEFAULT_ENDPOINT.to_owned();
        settings.refresh_legacy_mirror();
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
        let settings = Settings::from_value(value).unwrap();
        let written = serde_json::to_value(&settings).unwrap();
        assert!(written.get("tool_permission").is_none(), "工具审批不再写进全局设置：{written}");
    }
}
