# 多供应商与多模型配置 Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use subagent-driven-development (recommended) or executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** 让设置里可以管理任意多个供应商、每个供应商拉取并选择多个模型，所有模型汇入一个列表，支持默认模型、完整窗口按会话切换模型，快捷功能走默认模型，并在 WebDAV 同步下保持兼容。

**Architecture:** `Settings` 是唯一事实源：`providers`（按稳定 ID 存成 JSON 对象，内存是 `Vec<Provider>`）与 `default_model`（JSON 两元素数组，原子合并）；旧 `endpoint/api_key/model` 只作默认模型镜像。请求边界统一由 `Settings::prepare_request` 解析出有效端点/Key/模型并覆盖到 `Settings` 克隆；设置页维护页面草稿并通过新 payload 保存/检测/拉取模型；完整窗口的模型下拉按会话 pin 持久化；同步复用现有三方合并，仅在有 `providers` 时排除镜像字段并在合并后重算。

**Tech Stack:** Rust、Tauri 2、WebView2 原生 HTML/JS/CSS、`serde`/`serde_json`、`reqwest 0.13.5`、`tokio`（全部已有，不新增依赖）。

**Spec:** `docs/superpowers/specs/2026-12-25-multi-provider-design.md`（已获用户批准）。执行本计划前先读完该设计文档第 4–10 节；本计划与设计文档冲突时以本计划中的明确接口/选择为准并同步修正设计文档。

## Global Constraints

- 不新增任何依赖；`Cargo.toml` 不改。
- `Settings.schema` 保持 `1`；`webdav::DOCUMENT_SCHEMA` 保持 `1`；`vault::SCHEMA` 由 `6` 升到 `7`。
- 旧字段 `endpoint` / `api_key` / `model` 保留为默认模型镜像；新代码请求、检测、拉取、下拉都不能拿镜像当配置；只有缺少 `providers` 键的旧文件才从镜像迁移。
- 缺失 `providers` 键 → 迁移出固定 id `default`、`created_at = 0`、`name = 默认供应商` 的供应商；`providers: {}` 不复活；`providers` 存在但不是对象/值形状坏 → 返回格式错误，不静默覆盖用户文件。
- 允许保存填了一半的供应商：名称必填，非空端点必须 `http://` 或 `https://`，端点与 Key 可留空；不可用只在拉取、检测、发送时点名报错，不阻止同页其它设置保存。
- 所有请求/拉取/检测的模型都从 `Settings` 解析；`src/chat.rs` 不改请求逻辑，只改配置错误文案（两处：`src/chat.rs:519`、`src/chat.rs:629`）。
- 错误文本、诊断输出不得包含 API Key 或拉取到的响应原文里可能回显的 Key；同步冲突 UI 不显示任何层级 `/api_key` 的明文。
- 不自动提交、推送、发布、打 tag；本计划步骤中不含 git 命令，完成与否由用户决定后续。
- 不操控用户的鼠标键盘或抢占前台窗口；真实网关请求只在用户明确要求的手工验收中做，自动化测试只用本地回环/内存假数据。
- 测试命令使用仓库既有工具链环境：`export CARGO_HOME=C:/rust/cargo RUSTUP_HOME=C:/rust/up PATH="/c/rust/cargo/bin:$PATH"`；全量回归为 `cargo test --locked`。
- 保持仓库现有中文文案风格与源码格式；源码/测试用 UTF-8，注释简洁。UI 动态插入用户输入只能用 `textContent`/DOM API，禁止未转义的 `innerHTML`。
- 现有测试不得删除或弱化断言；行为改变时改测试并说明原因。

## Review Focus

1. **拉取模型超时、断网、返回非 JSON 或缺 `data`**：页面必须解除「正在获取模型…」并显示错误，不永久禁用按钮、不把错误响应当成模型列表、不泄露 Key。由 Task 3 的 `fetch_models_reports_timeout` / `fetch_models_reports_invalid_json` 与 Task 7 的错误回传测试覆盖。
2. **拉取或保存结果回来前用户改字段、删卡片，或关闭后重开设置页**：旧结果不得写入新卡片或新页面草稿。由 Task 7 的 `provider_models_script_for_stale_page_token_is_dropped` 与 Task 8 的 `settings_script_discards_results_when_provider_fields_changed` 覆盖。
3. **同步合并时远端旧客户端修改了镜像字段，或默认模型指向被删除对象**：本机有效配置不被镜像污染，上传内容与有效配置一致，默认自动修复。由 Task 5 的 `mirror_fields_are_excluded_and_recomputed_when_providers_exist` 与 Task 1 的 `normalize_repairs_default_model_in_provider_then_model_order` 覆盖。
4. **会话 pin 的供应商还在但 API Key 被清空**：必须报 `Unusable` 并点名供应商，不能静默改用默认模型。由 Task 2 的 `prepare_request_keeps_unusable_pin_error` 覆盖。
5. **供应商名/模型 ID 含 `<`、引号、`</script>`、`&` 或 emoji**：内联 JSON 不闭合脚本标签，页面脚本不注入 HTML，select 用索引取值不会把相邻选项混在一起。由 Task 6 的 `model_state_json_escapes_html` 与 Task 8 的 `settings_page_escapes_initial_provider_json` / `settings_script_uses_text_content` 覆盖。

---

### Task 1: `Settings` 模型配置数据形状、迁移、规范化与镜像

**Files:**
- Modify: `src/settings.rs`（类型定义约 `src/settings.rs:12-100`；`load_from`、`save_to`、`is_configured` 约 `src/settings.rs:200-246`；测试模块在文件末尾）
- Test: `src/settings.rs` 的 `#[cfg(test)] mod tests`

**Interfaces:**
- Consumes: 现有 `Settings` 字段 `schema`、`endpoint`、`api_key`、`model`、`language`、`source_language`、`quick_hotkey`、`restore_minutes`、`launch_at_login`、`tavily_api_key`、`theme`、`quick_disable_thinking`、`reasoning`、`provider_params` 等保持不变。
- Produces（后续任务直接使用这些名字）:
  - `pub struct ProviderModel { pub id: String, pub added_at: u64 }`
  - `pub struct Provider { pub id: String, pub name: String, pub endpoint: String, pub api_key: String, pub created_at: u64, pub models: Vec<ProviderModel> }`
  - `pub struct ModelRef { pub provider_id: String, pub model_id: String }`（`Serialize`/`Deserialize` 编码为 `["provider_id","model_id"]` 两元素数组；长度不为 2 反序列化报错）
  - `Settings` 新增 `#[serde(default, with = "provider_map")] pub providers: Vec<Provider>` 与 `#[serde(default)] pub default_model: Option<ModelRef>`
  - `Settings` 新增 `#[serde(flatten)] pub extra: std::collections::BTreeMap<String, serde_json::Value>`，用于保留未来版本/未知键（默认空 map，`Default` 中初始化，所有全量 `Settings { ... }` 字面量补 `extra: Default::default()` 或 `..Settings::default()`）
  - `impl Settings { pub fn from_value(value: serde_json::Value) -> Result<Settings, serde_json::Error>; pub fn normalize(&mut self); pub fn refresh_legacy_mirror(&mut self); pub fn contains_model(&self, selection: &ModelRef) -> bool; }`
  - 常量 `const DEFAULT_PROVIDER_ID: &str = "default"; const DEFAULT_PROVIDER_NAME: &str = "默认供应商";`

**Steps:**

- [ ] **Step 1: 写失败测试**

在 `src/settings.rs` 测试模块新增（关键断言必须原样出现）：

```rust
#[test]
fn providers_and_models_serialize_as_id_keyed_maps_and_default_as_pair() {
    let s = sample_two_providers(); // 自建 fixture：p-1 / p-2，各含模型，默认指向 p-1 的第一个模型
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
    assert_eq!(s.providers[0].models, vec![ProviderModel { id: "m".into(), added_at: 0 }]);
    assert_eq!(s.default_model, Some(ModelRef { provider_id: "default".into(), model_id: "m".into() }));
}

#[test]
fn new_settings_have_default_provider_and_model() {
    let s = Settings::default();
    assert_eq!(s.providers.len(), 1);
    assert_eq!(s.providers[0].id, "default");
    assert_eq!(s.providers[0].created_at, 0);
    assert_eq!(s.providers[0].models, vec![ProviderModel { id: DEFAULT_MODEL.into(), added_at: 0 }]);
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
    // p-late(created_at=20, models=[]) 在 p-early(created_at=10, models=[m2,m1 按 added_at 排序]) 之后；
    // default 指向不存在的模型 => default 变成 p-early 中最早添加的 m1；镜像同步变成其 endpoint/key/model。
    // 断言 normalize 后 default_model == Some(("p-early","m1")) 且 endpoint/api_key/model 来自 p-early。
}

#[test]
fn normalize_drops_empty_and_duplicate_ids_and_keeps_earliest_model_added_at() {
    // 模型 id " m " 与 "m" 去重保留 added_at 较小者；供应商 name 空 -> "未命名供应商"；
    // id 为空串的供应商/模型被丢弃；providers 排序 (created_at,id)。
}

#[test]
fn providers_or_models_with_wrong_shape_are_format_errors() {
    assert!(Settings::from_value(serde_json::json!({"providers": []})).is_err());
    assert!(Settings::from_value(serde_json::json!({
        "providers": {"p":{"id":"p","models":[]}}
    })).is_err());
}
```

同时把 `src/settings.rs` 测试里直接 `serde_json::from_str::<Settings>` 的旧写法（约 `:287`、`:294`、`:302`、`:309`、`:510`、`:521`）改成先解析 `Value` 再 `Settings::from_value(...)`，保留原断言；新增 `unknown_future_keys_survive_migration_and_save_round_trip`：写临时旧文件 `{"schema":1,"endpoint":"https://x/v1","api_key":"k","model":"m","future_flag":true}`，`Settings::load_from` 后 providers 非空，且 `extra["future_flag"] == true`；`serde_json::to_value(&s)` 含 `future_flag: true`；`save_to` 后再 `load_from` 仍保留该键。

- [ ] **Step 2: 运行测试确认失败**

Run: `cargo test --locked settings::tests::providers_and_models_serialize_as_id_keyed_maps_and_default_as_pair`  
Expected: 编译失败（`Provider` / `ProviderModel` / `from_value` 等未定义）。

- [ ] **Step 3: 实现最小代码**

在 `src/settings.rs` 实现：
- `ProviderModel` / `Provider` / `ModelRef`：`ModelRef` 的 `Serialize` 用 `(provider_id.as_str(), model_id.as_str()).serialize`；`Deserialize` 用 `<(String,String)>`，长度不是 2 即报 `invalid_length`。`Provider` 上 `#[serde(default)]`，`models` 用 `#[serde(default, with = "model_map")]`。
- `provider_map` / `model_map` 两个 serde 模块：序列化 JSON 对象（键为 id，值含 `id` 字段）；反序列化对象（键覆盖/填充值里的 `id`），不是对象则报错。`default_model` 用 `Option<ModelRef>` 默认 derive（`null` ↔ `None`，数组 ↔ `Some`）。
- `Settings::from_value`：先 `upgrade_providers(&mut value)`（仅当对象且没有 `providers` 键：从 `endpoint`/`api_key`/`model` 生成 `default` 供应商与 `default_model`；缺键用默认值 `DEFAULT_ENDPOINT` / `""` / `DEFAULT_MODEL`；`model` 空串则 models 为空且 default `None`；其余旧字段与未知键原样保留），再 `serde_json::from_value`，再 `settings.normalize()`。`load_from` 保持先做 `upgrade_restore_units` 再调用 `Settings::from_value`。
- `normalize()` 按设计文档 4.4 顺序：trim id/name/endpoint/api_key/model id；丢弃空 id；按 `(created_at,id)` 排序供应商、按 `(added_at,id)` 排序模型；模型按 trim 后 id 去重保留最早；供应商按 id 去重保留排序后的第一个；空 name 填 `"未命名供应商"`；默认模型无效时选供应商顺序→模型顺序的第一个，没有任何模型则 `None`；最后 `refresh_legacy_mirror()`。
- `refresh_legacy_mirror()`：默认模型有效时把 `endpoint`/`api_key`/`model` 设为该供应商/模型的值；否则三者清空。
- `impl Default for Settings`（现有手写实现 `:56`）：除保留既有默认字段外，设置 `providers: vec![Provider { id: DEFAULT_PROVIDER_ID.into(), name: DEFAULT_PROVIDER_NAME.into(), endpoint: DEFAULT_ENDPOINT.into(), api_key: String::new(), created_at: 0, models: vec![ProviderModel { id: DEFAULT_MODEL.into(), added_at: 0 }] }]`、`default_model: Some(ModelRef { provider_id: DEFAULT_PROVIDER_ID.into(), model_id: DEFAULT_MODEL.into() })`、镜像 `endpoint=DEFAULT_ENDPOINT/api_key=""/model=DEFAULT_MODEL`、`extra: BTreeMap::new()`。新安装因此预置一个「默认供应商」，用户只需填 Key 即可使用；不要把 providers 留空。
- `contains_model`：线性查找 provider 与 model 均存在。
- `extra`：用 `#[serde(flatten)]` 收集反序列化时未匹配任何已知字段的顶层键；`normalize` / `refresh_legacy_mirror` / `from_value` / `save_to` 都不修改它。
- `save_to`：序列化规范化后的克隆（`let mut normalized = self.clone(); normalized.normalize();`），其余原子写逻辑不变。
- 测试 fixture `sample_two_providers()` 放在测试模块里。

- [ ] **Step 4: 运行测试确认通过**

Run: `cargo test --locked settings::tests`  
Expected: 本模块全部 PASS（含改造后的旧测试）；新增关键测试逐个 PASS。

- [ ] **Step 5: 本任务回归**

Run: `cargo test --locked settings`  
Expected: PASS；若 `vault` 等因 `Settings` 新字段编译失败，只做编译适配（构造处补 `..Settings::default()`），不做后续任务逻辑。

---

### Task 2: 模型解析、可用性检查与旧闸门语义

**Files:**
- Modify: `src/settings.rs`（`is_configured` 与新增类型/方法）
- Modify: `src/chat.rs:519`、`src/chat.rs:629`（错误文案）
- Test: `src/settings.rs` tests、`src/chat.rs` 既有/新增测试

**Interfaces:**
- Consumes: Task 1 的 `Provider`、`ProviderModel`、`ModelRef`、`Settings::normalize` 等。
- Produces:
  - `pub struct ResolvedModel { pub selection: ModelRef, pub provider_name: String, pub endpoint: String, pub api_key: String, pub model: String }`
  - `pub enum ResolveError { PinnedGone, NoDefault, Unusable(String) }` 及 `impl ResolveError { pub fn message(&self) -> String }`
  - `impl ResolvedModel { pub fn apply(&self, settings: &mut Settings); }`（只覆盖 `endpoint`/`api_key`/`model`）
  - `impl Provider { pub fn is_usable(&self) -> bool; pub fn unusable_reason(&self) -> Option<String>; }`（`unusable_reason`: 端点空/不以 http(s) 开头 → `供应商「{name}」的 API 端点是空的或格式不对。`；否则 Key trim 空 → `供应商「{name}」还没有填写 API Key。`）
- `impl Settings { pub fn resolve_model(&self, pinned: Option<&ModelRef>) -> Result<ResolvedModel, ResolveError>; pub fn prepare_request(&self, pinned: Option<&ModelRef>) -> Result<(Settings, bool), ResolveError>; pub fn is_configured(&self) -> bool; }`

注意：`is_configured` 现在看 `resolve_model(None)`，旧测试里直接改镜像字段的写法（约 41 处 `settings.api_key = ...` / `endpoint = ...` / `model = ...`，例如 `src/settings.rs:472-474`、`src/chat.rs` 测试）必须改成设置默认供应商的 `providers[0].api_key/endpoint/models` 并调用 `refresh_legacy_mirror()`；可在测试模块加 `fn with_default_key(mut s: Settings, key: &str) -> Settings` helper，调用处按需替换，不要保留直接改镜像字段再期待生效的测试。

**Steps:**

- [ ] **Step 1: 写失败测试**

在 `src/settings.rs` 测试模块新增：

```rust
#[test]
fn resolve_default_returns_endpoint_key_and_model() {
    let s = sample_two_providers(); // 默认模型在 p-1
    let r = s.resolve_model(None).unwrap();
    assert_eq!(r.selection, s.default_model.clone().unwrap());
    assert_eq!(r.endpoint, "https://api.example.com/v1");
    assert_eq!(r.api_key, "sk-test");
    assert_eq!(r.provider_name, "commandcode");
}

#[test]
fn resolve_pin_missing_provider_or_model_is_pinned_gone() {
    let s = sample_two_providers();
    assert_eq!(s.resolve_model(Some(&ModelRef { provider_id: "nope".into(), model_id: "m".into() })), Err(ResolveError::PinnedGone));
    assert_eq!(s.resolve_model(Some(&ModelRef { provider_id: "p-1".into(), model_id: "gone".into() })), Err(ResolveError::PinnedGone));
}

#[test]
fn resolve_no_models_is_no_default() {
    let mut s = sample_two_providers();
    s.providers.clear(); s.default_model = None; s.refresh_legacy_mirror();
    assert_eq!(s.resolve_model(None), Err(ResolveError::NoDefault));
    assert!(!s.is_configured());
}

#[test]
fn resolve_unusable_provider_names_the_provider() {
    let s = provider_with("供应商甲", "https://x/v1", "");
    assert_eq!(s.resolve_model(None).unwrap_err(), ResolveError::Unusable("供应商甲还没有填写 API Key。".into()));
    let s = provider_with("供应商乙", "ftp://x/v1", "k");
    assert_eq!(s.resolve_model(None).unwrap_err(), ResolveError::Unusable("供应商乙的 API 端点是空的或格式不对。".into()));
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
    // p-2 是默认且可用；pin 指向 p-1，但把 p-1.api_key 清空
    let mut s = sample_two_providers();
    s.providers[0].api_key.clear(); s.refresh_legacy_mirror();
    let pin = ModelRef { provider_id: "p-1".into(), model_id: s.providers[0].models[0].id.clone() };
    let err = s.prepare_request(Some(&pin)).unwrap_err();
    assert!(matches!(err, ResolveError::Unusable(_)));
    assert!(err.message().contains("commandcode"));
}

#[test]
fn resolved_apply_only_overwrites_endpoint_key_model() {
    let mut s = sample_two_providers();
    let mut target = s.clone(); target.language = "ja".into(); target.tavily_api_key = "t".into();
    let r = s.resolve_model(None).unwrap();
    r.apply(&mut target);
    assert_eq!((target.endpoint.as_str(), target.api_key.as_str(), target.model.as_str()),
               (r.endpoint.as_str(), r.api_key.as_str(), r.model.as_str()));
    assert_eq!((target.language.as_str(), target.tavily_api_key.as_str()), ("ja", "t"));
}
```

另加：`default_model` 指向已不存在对象时 `resolve_model(None)` 返回 `NoDefault`；`resolve_model(None)` 对 Key 为空返回 `Unusable`；`ResolveError::NoDefault.message()` 精确等于设计 4.5 的文案 `还没有可用的默认模型：请到设置里添加供应商、获取模型并选择默认模型。`。测试 helper `provider_with(name, endpoint, key)` 构造单供应商单模型。

在 `src/chat.rs` 新增一条测试断言 `chat`/`classify_intent` 在默认模型缺 Key 时返回的错误不含 `settings.json` 且等于 `NoDefault` 文案（若现有测试模块可直接调用用 `#[tokio::test]`/runtime 构造；只做不联网的提前返回路径）。

- [ ] **Step 2: 运行测试确认失败**

Run: `cargo test --locked settings::tests::resolve_default_returns_endpoint_key_and_model`  
Expected: 编译失败（`resolve_model` 等未定义）。

- [ ] **Step 3: 实现**

`src/settings.rs`：
- `Provider::unusable_reason` 按端点 → Key 顺序返回上面文案（名称取 `self.name`，为空已在 normalize 填 `未命名供应商`）。
- `resolve_model(pinned)`：`pinned=Some` 时查找 provider 与 model，任一不存在 → `PinnedGone`；`pinned=None` 时取 `default_model`，为 `None` 或目标不存在 → `NoDefault`；然后检查 `unusable_reason` → `Unusable(reason)`；成功返回 `ResolvedModel { selection, provider_name, endpoint: provider.endpoint.clone(), api_key: provider.api_key.clone(), model: selection.model_id.clone() }`。
- `prepare_request(pinned)`：调用 `resolve_model(pinned)`；若 `Err(PinnedGone)` 且 `pinned.is_some()` → `let effective = self.resolve_model(None)?` 返回 `(effective_after_apply, true)`；其余 `Err` 原样返回；`Ok(resolved)` → 克隆 `self` 并 `resolved.apply`，返回 `(clone, false)`。
- `is_configured` 改为 `self.resolve_model(None).is_ok()`（删除旧 `!api_key.is_empty() && !endpoint.is_empty()` 实现）。
- `ResolveError::message()`：`PinnedGone` → `"所选模型已不存在，请重新选择模型。"`（仅兜底，正常由 `prepare_request` 清除）；`NoDefault` → 设计文案；`Unusable(text)` → `text.clone()`。

`src/chat.rs`：把 `:519` 与 `:629` 两处 `if !settings.is_configured()` 的错误字符串替换为 `ResolveError::NoDefault.message()`（或等价常量），不改任何请求构造。

- [ ] **Step 4: 运行测试**

Run: `cargo test --locked settings::tests` 与 `cargo test --locked chat::tests`  
Expected: 均 PASS；更新任何因 `is_configured` 语义变化而失败的旧测试 fixture（给默认 provider 填 Key）。

- [ ] **Step 5: 本任务回归**

Run: `cargo test --locked`  
Expected: 编译通过；除后续任务尚未实现的功能外无失败。

---

### Task 3: 模型列表拉取模块 `src/models.rs`

**Files:**
- Create: `src/models.rs`
- Modify: `src/main.rs`（模块声明区约开头 `mod ...;` 处加 `mod models;`）
- Test: `src/models.rs` 的 `#[cfg(test)] mod tests`

**Interfaces:**
- Consumes: `reqwest 0.13.5`、`tokio`（已有）。
- Produces:
  - `pub fn models_url(endpoint: &str) -> Result<String, String>;`
  - `pub fn parse_models(body: &[u8]) -> Result<Vec<String>, String>;`
  - `pub fn fetch_models(endpoint: &str, api_key: &str) -> Result<Vec<String>, String>;`（同步阻塞，内部建 current-thread runtime）
  - `pub(crate) async fn fetch_at(client: &reqwest::Client, endpoint: &str, api_key: &str) -> Result<Vec<String>, String>;`（供测试注入无代理 client）

**Steps:**

- [ ] **Step 1: 写失败测试**

```rust
#[test]
fn models_url_trims_whitespace_and_trailing_slashes() {
    assert_eq!(models_url(" https://api.x.com/v1/// ").unwrap(), "https://api.x.com/v1/models");
    assert_eq!(models_url("http://127.0.0.1:9").unwrap(), "http://127.0.0.1:9/models");
}
#[test]
fn models_url_rejects_non_http_endpoints() {
    assert!(models_url("").is_err()); assert!(models_url("ftp://x/v1").is_err());
}
#[test]
fn parse_models_accepts_openai_list_and_dedupes_in_order() {
    let body = br#"{"data":[{"id":" a "},{"id":"a"},{"id":"b"},{"id":"c"}]}"#;
    assert_eq!(parse_models(body).unwrap(), vec!["a", "b", "c"]);
}
#[test]
fn parse_models_reports_errors_for_bad_shape_and_empty_list() {
    assert!(parse_models(br#"{"data":[]}"#).unwrap_err().contains("空的模型列表"));
    assert!(parse_models(br#"{"objects":[{"id":"a"}]}"#).unwrap_err().contains("格式不对"));
    assert!(parse_models(br#"{"data":[{"id":123}]}"#).unwrap_err().contains("格式不对"));
    assert!(parse_models(b"not json").unwrap_err().contains("格式不对"));
    assert!(parse_models(br#"{"data":[{"id":""},{"id":" "}]}"#).unwrap_err().contains("格式不对"));
}
#[test]
fn fetch_models_sends_get_models_with_bearer_token() {
    // TcpListener 绑定 127.0.0.1:0；线程 read 请求直到 \r\n\r\n，把请求行与头写入 Arc<Mutex<String>>，
    // 回 "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: ...\r\nConnection: close\r\n\r\n{\"data\":[{\"id\":\"m-1\"}]}"。
    // client = reqwest::Client::builder().no_proxy().redirect(Policy::none()).build()（仅测试 client）
    // let out = runtime().block_on(fetch_at(&client, &format!("http://{addr}/v1"), " sk-test ")).unwrap();
    // assert_eq!(out, vec!["m-1"]);
    // 请求文本以 "GET /v1/models HTTP/1.1" 开头，包含 "authorization: Bearer sk-test"（头名大小写不敏感地检查）。
}
#[test]
fn fetch_models_maps_http_errors_and_never_echoes_key() {
    // 依次起一次性回环响应：
    // 401 + "{\"error\":\"bad key sk-secret\"}" => Err 包含 "HTTP 401" 与 "API Key"，且 !contains("sk-secret-key")（用发送的 key 断言）
    // 403 => 同样提示 API Key；404 => 包含 "网关根地址" 与 "/v1"；500 + 多行正文 => 包含 "HTTP 500" 且正文换行折叠、长度 <= 200 字符片段
    // 200 + "not json" => 包含 "格式不对"
}
#[test]
fn fetch_models_requires_key_before_network() {
    let err = fetch_models("http://127.0.0.1:9/v1", "  ").unwrap_err();
    assert_eq!(err, "请先填写 API Key。");
}
#[test]
fn fetch_models_reports_timeout() {
    // 本地 listener accept 后 sleep 300ms 不响应；测试 client timeout 50ms；runtime.block_on(fetch_at(...)) 返回 Err 含 "超时"。
}
```

- [ ] **Step 2: 运行测试确认失败**

Run: `cargo test --locked models::tests`  
Expected: 编译失败（`src/models.rs`/函数不存在）。

- [ ] **Step 3: 实现**

`src/models.rs` 顶部 `//! 获取 OpenAI 兼容供应商的模型列表。`
- `models_url`：`let base = endpoint.trim().trim_end_matches('/');` 空或不是 `http://`/`https://` 开头 → `Err("请填写以 http:// 或 https:// 开头的 API 端点。".into())`；否则 `format!("{base}/models")`。
- 格式错误常量：`模型列表返回格式不对：需要 OpenAI 兼容的 {"data":[{"id":"..."}]}。`
- `parse_models`：`serde_json::from_slice::<Value>` 失败 → 格式错误；取 `value["data"].as_array()` 缺失 → 格式错误；遍历 `item["id"].as_str().map(str::trim).filter(!empty)`，用 `HashSet` 去重保持首次出现；`data` 为空数组 → `"这个供应商返回了空的模型列表。"`；`data` 非空但一个可用 id 都没有 → 格式错误；返回 `Vec<String>`。
- 客户端：`fn client() -> Result<reqwest::Client, String>` 建 `Client::builder().timeout(Duration::from_secs(20)).connect_timeout(Duration::from_secs(10)).redirect(redirect::Policy::none()).build()`（不调用 `no_proxy`，跟随系统代理）。
- `fetch_models`：Key `trim().is_empty()` → `Err("请先填写 API Key。")`（在 `models_url` 之前校验，保证空 Key 不发请求）；`let url = models_url(endpoint)?;` 建 runtime `new_current_thread().enable_all()` 失败 → `"无法启动模型列表请求：{error}"`；`runtime.block_on(fetch_at(&client()?, &url, api_key))`。
- `fetch_at`：`GET`，头 `Authorization: Bearer {key.trim()}`、`Accept: application/json`；`send().await` 错误：`is_timeout()` → `"获取模型列表超时。"`，其它 → `format!("无法连接供应商：{error}")`；非 2xx：取 status 与 `resp.text().await.unwrap_or_default()` 做 `snippet()`（空白折叠为单空格，按 char 截到 200，空则不加）；按状态给 `401|403`（`获取模型列表失败（HTTP {status}）：请检查 API Key。` + 片段）、`404`（`获取模型列表失败（HTTP 404）：请检查 API 端点是否为网关根地址（通常以 /v1 结束），不要填到 /chat/completions。` + 片段）、其它（`获取模型列表失败（HTTP {status}）` + `：{片段}`）；2xx 读 bytes 失败 → `format!("读取模型列表失败：{error}")`，再 `parse_models(&bytes)`。
- 不打印/不 `diagnostic` 任何响应正文或 Key；错误信息不回显发送的 Key（响应片段若包含 Key 是服务器原文，无法完全避免，但测试只要求发送的错误 key 本身不在我们的拼接文本里——实现中用 `replace(key, "[已隐藏]")` 处理响应片段中的精确 key 也可）。

- [ ] **Step 4: 运行测试**

Run: `cargo test --locked models::tests`  
Expected: 全部 PASS（回环测试不访问外网，可默认运行）。

---

### Task 4: 会话 `model` 字段、`set_model` 与 `SCHEMA = 7`

**Files:**
- Modify: `src/vault.rs`（`SCHEMA`、`Session`、`create_with_state`、新增 `set_model`；测试模块）
- Modify: `src/session.rs:75-100`（`begin_with_state` 调用 `create_with_state` 传 `None`）
- Modify: `src/main.rs:2175`（`record_session` 调用 `create_with_state` 先补 `None`，Task 6 再改为真实模型）
- Test: `src/vault.rs` tests、`src/session.rs` 既有测试编译适配

**Interfaces:**
- Consumes: Task 1 的 `settings::ModelRef`。
- Produces:
  - `vault::SCHEMA: u32 = 7`
  - `Session.model: Option<ModelRef>`（`#[serde(default, skip_serializing_if = "Option::is_none")]`）
  - `Vault::create_with_state(&mut self, entry: Entry, title: &str, at: u64, thinking: Option<bool>, tool_permission: Option<ToolPermission>, model: Option<&ModelRef>) -> Result<Session>`
  - `Vault::set_model(&mut self, id: &str, model: Option<&ModelRef>, at: u64) -> Result<()>`

**Steps:**

- [ ] **Step 1: 写失败测试**

`src/vault.rs` 测试：
```rust
#[test]
fn session_model_round_trips_through_index_and_meta() {
    let model = ModelRef { provider_id: "p-1".into(), model_id: "deepseek/v4".into() };
    let mut v = open_vault(); // 复用本文件现有测试 helper 构造临时 Vault
    let s = v.create_with_state(Entry::Quick, "会话", 1_000, Some(true), None, Some(&model)).unwrap();
    assert_eq!(s.model.as_ref(), Some(&model));
    let reopened = /* 重新 open 同一临时目录 */;
    assert_eq!(reopened.get(&s.id).unwrap().model.as_ref(), Some(&model));
}
#[test]
fn old_session_without_model_loads_as_none() {
    // 直接构造不含 model 的旧 session JSON（或复用现有 legacy fixture）反序列化为 Session，断言 model == None
}
#[test]
fn set_model_persists_clears_and_bumps_revision() {
    // create_with_state(..., None) -> revision r；set_model(Some) => revision r+1、重新读取为 Some；
    // set_model(None) => revision r+2、重新读取为 None
}
#[test]
fn create_with_state_stores_model_for_new_full_session() { /* Some(&model) 时初始即为 Some */ }
```
同时把现有 `create_with_state` 调用（`src/vault.rs` 约 `:739` helper、`:2745`、`:2839`、`src/session.rs` 内部、`src/main.rs:2175`）补最后一个参数 `None`；任何 `Session { ... }` 字面量补 `model: None`。

- [ ] **Step 2: 运行测试确认失败**

Run: `cargo test --locked vault::tests::session_model_round_trips_through_index_and_meta`  
Expected: 编译失败（字段/方法不存在）。

- [ ] **Step 3: 实现**

- `vault.rs` 顶部加 `use crate::settings::ModelRef;`（如已有 `use crate::settings::...` 则合并导入）。
- `SCHEMA` 由 6 改 7；检查 `Vault::open`/`migrate` 是否有按 version 分支的逻辑（若有，version<7 的旧库保持数据不变、只升级版本号，与以前加字段先例一致）。
- `Session` 加字段，`PartialEq` 由 derive 覆盖（若手动实现，补比较 `model`）；确认索引记录与元数据 `session.json` 都序列化该字段（现有 `Session` 整份存储）。
- `create_with_state` 加参数并在构造 `Session` 时写 `model: model.cloned()`；`begin_with_state`/`record_session` 调用处按上面传 `None`（Task 6 会改 `record_session` 的传值）。
- `set_model` 完全照 `set_tool_permission`（约 `src/vault.rs:1272-1280`）：load 会话 → `session.model = model.cloned();` → 存回并 `save_meta_locked`（revision 自增）→ 返回结果；会话不存在返回同现有 `set_thinking` 的错误。

- [ ] **Step 4: 运行测试**

Run: `cargo test --locked vault::tests` 与 `cargo test --locked session::tests`  
Expected: PASS；旧测试中若断言 SCHEMA 为 6 的改为 7，并说明原因。

---

### Task 5: WebDAV 对象合并、镜像重算、冲突标签与密钥遮蔽

**Files:**
- Modify: `src/webdav.rs`（`decode_settings`、`sync_remote`、`merge_document`；测试模块）
- Modify: `src/sync.rs`（`field_label` 返回 `String`、`display_value`、`reapply_local`；测试模块）
- Test: `src/webdav.rs` tests、`src/sync.rs` tests

**Interfaces:**
- Consumes: Task 1 的 `Settings::from_value` / `normalize` / `providers` / `default_model`。
- Produces:
  - `webdav::decode_settings` 用 `Settings::from_value`（迁移 + 规范化 + 镜像）；`sync_remote` 在每次 `merge_document` 后把规范化后的有效设置的已知字段写回 `output`（保留未知键），并据此计算 `changes` 与上传。
  - `merge_document` 在任一侧（local/remote/baseline）含 `providers` 时，对副本排除 `endpoint`/`api_key`/`model` 后合并；`providers` 对象与 `default_model` 数组按现有递归/原子规则合并。
  - `sync::field_label(path: &str) -> String`（解码 `~1`/`~0` 后生成标签）；`display_value` 任何以 `/api_key` 结尾的路径按密钥隐藏；`reapply_local` 返回前 `normalize()`。

**Steps:**

- [ ] **Step 1: 写失败测试**

`src/webdav.rs` tests（复用文件内 `fields`/`fetched`/`baseline` 测试 helper；如名称不同按现有风格构造）：
```rust
#[test]
fn providers_merge_by_id_when_both_sides_add_different_models() {
    // 基线: providers{p-1:{id:"p-1",models:{m-a:{id:"m-a",added_at:1}}}}
    // local 再加 m-b；remote 再加 m-c；merge_document 后两者都在同一个 models 对象里，且无冲突
}
#[test]
fn deleting_a_model_wins_over_unchanged_remote() {
    // baseline 有 p-1.models.m-a；local 删掉 m-a；remote 仍为 baseline 值 => 合并后 m-a 不复活、无冲突
}
#[test]
fn deleting_a_provider_with_remote_edit_opens_conflict_at_provider_path() {
    // baseline 有 p-1；local 删 p-1；remote 改 p-1.name => output 保留 remote 值，冲突 path == "/providers/p-1"
}
#[test]
fn concurrent_default_model_changes_conflict_as_whole_pair() {
    // baseline ["p-1","m-a"]；local ["p-1","m-b"]；remote ["p-2","m-c"] => 冲突 path "/default_model"，
    // local/remote 各是完整两元素数组；结果绝不是 ["p-1","m-c"] 或 ["p-2","m-b"]
}
#[test]
fn mirror_fields_are_excluded_and_recomputed_when_providers_exist() {
    // local 有 providers（默认 p-1/m-b）且镜像 endpoint="https://LOCAL"；remote 旧客户端只改了镜像 endpoint="https://REMOTE"
    // merge 后 decode_settings 结果 effective.endpoint == p-1 的真实 endpoint；把 effective 已知字段写回 output 后
    // output["endpoint"] 也等于真实 endpoint，冲突里没有 /endpoint、/api_key、/model
}
#[test]
fn old_documents_without_providers_keep_scalar_merge_behavior() {
    // 两侧都无 providers；local endpoint 改 A、remote 改 B、baseline C => 冲突 path "/endpoint"（与旧行为一致）
}
#[test]
fn provider_api_key_paths_are_masked_in_conflict_display() {
    // sync::display_value("/providers/p-1/api_key", Some("sk-secret")) == "已设置（内容隐藏）"
    // "/providers/p-1/api_key" Some("") == "未填写"；"providers/p-1/models/m" 等仍可显示
}
#[test]
fn field_label_decodes_pointer_and_names_provider_paths() {
    // 本测试直接写在 sync.rs 的测试模块里（field_label/display_value 是私有函数，可在同模块测试中调用）
    assert_eq!(field_label("/providers/p~1a/models/m~0x"), "模型「m~x」");
    assert_eq!(crate::sync::field_label("/providers/p-1/api_key"), "供应商 API Key");
    assert_eq!(crate::sync::field_label("/default_model"), "默认模型");
}
```
（若 `field_label`/`display_value` 是 `sync.rs` 私有函数，标签测试直接写在 `sync.rs` 测试模块，webdav 测试不引用。）

`src/sync.rs` tests 另加：
```rust
#[test]
fn reapply_local_keeps_provider_edit_and_refreshes_mirrors() {
    // base 与 current 的 providers 不同（同步期间本机改名/加模型）；merged 是旧值；
    // reapply_local 后本机 providers 保留、镜像 endpoint/api_key/model 与 effective 默认一致
}
```

- [ ] **Step 2: 运行测试确认失败**

Run: `cargo test --locked webdav::tests::providers_merge_by_id_when_both_sides_add_different_models`  
Expected: 编译/断言失败（说明镜像/标签行为尚未实现）。

- [ ] **Step 3: 实现**

`src/webdav.rs`：
- `decode_settings(fields)`：改为 `let settings = Settings::from_value(Value::Object(fields.clone())).map_err(|_| "同步设置含有无效的字段值。".to_owned())?;` 然后保留 `settings.schema > crate::settings::SCHEMA` 检查。
- `merge_document`：在构造 `Merge` 前计算：
  `let providers_active = local.contains_key("providers") || remote.is_some_and(|r| r.document.settings.contains_key("providers")) || previous.observed.as_ref().is_some_and(|o| o.settings.contains_key("providers"));`
  若为 true：克隆 `local`、`remote.document.settings`（需要时克隆 `Fetched` 或改 `Merge` 输入为本地副本）、`previous.observed.settings`，各调用 `remove("endpoint")`, `remove("api_key")`, `remove("model")`，再走现有 `Merge` 逻辑。旧字段缺失时 `Merge` 不把它们放进 output；`reapply_local` 之后由 `normalize` 重算镜像。纯旧路径（providers_active=false）完全保持原逻辑。
  （实现提示：`Fetched`/`Document` 是 `webdav.rs` 私有结构，可直接给它们加 `#[derive(Clone)]`，在函数内用去掉镜像后的 owned 副本调用现有 `Merge`；不要改 `Merge` 的字段命名或作用域语义。）
- `sync_remote`：合并后 `let mut effective = decode_settings(&merged)?;` 取 `let normalized = serde_json::to_value(&effective)`，若 `Value::Object(known)` 则 `for (k,v) in known { output.insert(k,v); }`（覆盖已知字段、保留 output 里旧版未知键）；随后 `changes = fetched... != output` 与上传都用这个 output；`finish(effective, ...)` 的 settings 用规范化后的 effective；`warning` 分支的第二次 merge 只 `decode_settings` 即可（现在会自动 normalize）。
- `reapply_local` 末尾：对 `serde_json::from_value::<Settings>` 结果调用 `normalize()`（`let mut result = ...?; result.normalize(); Ok(result)`）。

`src/sync.rs`：
- `field_label` 返回 `String`，签名改后更新所有调用方（`view` 映射里 `"label":field_label(&conflict.path)` 可直接用 String；测试适配）。
  - 把 path 按 `/` 分段并解码 `~1`→`/`、`~0`→`~`；按设计 8 节映射：`providers`→`模型供应商`，`providers/<pid>`→`供应商`，`name`→`供应商名称`，`endpoint`→`供应商 API 端点`，`api_key`→`供应商 API Key`，`created_at`→`供应商创建时间`，`models`→`供应商的模型`，`models/<mid>`→`format!("模型「{mid}」")`，`models/<mid>/added_at`→`模型添加时间`，`default_model`→`默认模型`；旧路径标签保持原文案；未知路径回退 `path.to_owned()`（或保留解码前的原始 path 以稳定，按设计「未知子路径回退原 path」→ 用原 `path`）。
- `display_value`：`let secret = path == "/api_key" || path == "/tavily_api_key" || path.ends_with("/api_key") || (path.starts_with("/provider_params") && value.is_string()) || ...`；`path.trim_start_matches('/').split('/').last()` 做解码更稳；对象/数组/空 path 行为保持；空白字符串 → `未填写`（Key 空串同旧逻辑返回「未填写」）。
- `reapply_local` 同 webdav 说明：返回前 normalize；注意 `reapply_local(&Settings) -> Result<Settings, String>` 现有签名的 `?` 错误映射保持。

- [ ] **Step 4: 运行测试**

Run: `cargo test --locked webdav::tests`、`cargo test --locked sync::tests`  
Expected: 全部 PASS；特别确认旧有同步测试未改断言仍通过（若测试依赖旧镜像合并行为且已与新设计冲突，按设计更新断言并在交付说明中列出）。

---

### Task 6: 完整窗口模型下拉、会话 pin 与请求路由（前后端打通）

**Files:**
- Modify: `src/design.rs`（`ChatPage` 约 `:93`、`chat_page_with_state` 约 `:107-160`、`CHAT_SCRIPT`、测试模块约 `:1791` 与 `:2570-2930`）
- Modify: `src/full.rs`（`refresh_model` 约 `:258`、`mount` 约 `:420`、`handle` `"model"` 分支约 `:330`、`new_session` 约 `:274`、打开/`draw_session` 路径）
- Modify: `src/main.rs`（`App` 字段/初始化约 `:380-435`,`:763`；`model_name`/`compose_hint` 约 `:980-996`；`start` 约 `:1570-1650`；`submit` 约 `:1985-2020`；`record_session` 约 `:2156`；`new_session` 调用；快捷占位约 `:2250`,`:2602`；测试中 `ChatPage` 构造）
- Test: `src/design.rs` tests、`src/full.rs` tests、`src/settings.rs` 已有 `prepare_request` 测试作为解析层保障

**Interfaces:**
- Consumes: Task 2 的 `Settings::resolve_model`/`prepare_request`/`ResolveError::message`、`ResolvedModel::apply`；Task 4 的 `Session.model`/`Vault::set_model`/`create_with_state(..., model)`。
- Produces:
  - `design::ModelOption { pub provider_id: String, pub provider_name: String, pub model_id: String, pub label: String }`（`Serialize`）
  - `design::ModelChoice { pub provider_id: String, pub model_id: String }`（`Serialize`）
  - `design::ModelState { pub models: Vec<ModelOption>, pub selected: Option<ModelChoice>, pub pinned: bool, pub fallback: bool, pub hint: String }`（`Serialize`）
  - `pub fn design::model_state(settings: &Settings, selection: Option<&ModelRef>) -> ModelState;`
  - `pub fn design::model_state_json(settings: &Settings, selection: Option<&ModelRef>) -> String;`
  - `ChatPage<'a>` 字段 `pub model: &'a str` 改为 `pub model_state: &'a str`（JSON 字符串）
  - `App` 新增 `model_pending: RefCell<BTreeMap<&'static str, settings::ModelRef>>`；方法 `fn pending_model(&self, view: &str) -> Option<settings::ModelRef>`、`fn clear_pending_model(&self, view: &str)`、`fn set_full_model(&self, choice: settings::ModelRef) -> bool`、`fn request_settings(&self, view: &'static str, existing: Option<&str>) -> Result<Settings, String>`
  - `full::refresh_model(app: &App)`、`full::model_payload(app: &App) -> String`、`full::clear_stale_model(app: &App)`（私有可）
  - `full::handle` 处理 `Some("model")`

**Steps:**

- [ ] **Step 1: 写失败测试**

`src/design.rs` tests：
```rust
#[test]
fn model_state_lists_models_with_provider_labels_and_disambiguates_duplicate_names() {
    // 两个供应商都叫 "gateway"，host 分别为 api.a.com / api.b.com，各含模型 m1；
    // model_state(&settings, None).models 长度 2；label 分别包含 "api.a.com" 与 "api.b.com"；
    // 不重名时 label == "供应商名 · 模型ID"；selected 等于 default_model 对应项；pinned=false; fallback=false; hint=""
}
#[test]
fn model_state_pin_selects_it_and_missing_pin_falls_back_to_default_with_hint() {
    // selection=Some(pin 存在) => selected==pin, pinned=true；
    // selection=Some(不存在) => selected==default_model 对应项, pinned=false, fallback=true, hint=="本会话所选模型已被删除，当前使用默认模型。"
}
#[test]
fn model_state_without_models_has_empty_selection_and_hint() {
    let s = Settings::default(); // 默认供应商默认模型无 Key 仍存在，这里构造 providers 清空并 normalize
    let state = model_state(&settings_without_models(), None);
    assert!(state.models.is_empty()); assert!(state.selected.is_none()); assert!(state.hint.contains("还没有可用的默认模型"));
}
#[test]
fn model_state_json_escapes_html_script_breakout() {
    // 供应商名含 "</script><img src=x onerror=1>"、模型 ID 含 "<&>"；model_state_json 结果中不含 "</script>" 原文，
    // 且 contains("\\u003c/script\\u003e")；显示给下拉的 label 保留原字符（由 JS textContent 安全渲染）。
}
#[test]
fn chat_page_has_model_select_and_initial_state_script() {
    let html = chat_page(&ChatPage { model_state: r#"{"models":[],"selected":null,"pinned":false,"fallback":false,"hint":""}"#, ... });
    assert!(html.contains(r#"<select class="model-select" id="model-select""#));
    assert!(!html.contains(r#"id="model""#)); assert!(!html.contains("window.setModel("));
    assert!(html.contains(r#"<script type="application/json" id="model-initial">"#));
    assert!(html.contains("window.setModelState=function"));
}
#[test]
fn chat_script_posts_model_choice_and_disables_while_running() {
    assert!(CHAT_SCRIPT.contains("post({kind:'model',provider_id:"));
    assert!(CHAT_SCRIPT.contains("modelSelect.disabled=running"));
    assert!(CHAT_SCRIPT.contains("document.getElementById('model-initial')"));
}
```
把现有 `ChatPage` 测试 fixture 的 `model: "..."` 全部改为 `model_state: "{}"`（`src/design.rs`、`src/full.rs`、`src/main.rs` 中约 15 处 ChatPage 字面量；机械替换，不弱化断言）。

`src/full.rs` 或 `src/main.rs` 新增可运行测试（放能访问函数的地方）：
```rust
#[test]
fn pending_model_is_only_for_full_welcome_screen_until_session_created() {
    // 通过 App 方法测试若可构造 App；不可构造时把 pending 存取抽成 free function `fn pending_model_for(view, map)` 并测：
    // full + pending Some => Some；无 pending => None；非 full => None；clear 后 None。
}
```
至少保证 `clear_pending_model`/`pending_model` 逻辑有单元测试（可放在 `main.rs` 的 tests 中，用独立 `BTreeMap` helper 函数 `fn pending_for(view: &str, map: &BTreeMap<&'static str, ModelRef>) -> Option<ModelRef>`）。

- [ ] **Step 2: 运行测试确认失败**

Run: `cargo test --locked design::tests::model_state_lists_models_with_provider_labels_and_disambiguates_duplicate_names`  
Expected: 编译失败（`model_state`/`ChatPage.model_state` 未定义）。

- [ ] **Step 3: 实现**

**design.rs**
- 类型与 `model_state` 实现：遍历 `settings.providers` 顺序、`p.models` 顺序，生成 `ModelOption { provider_id, provider_name, model_id, label }`；`provider_name` 为空时用 `未命名供应商`；统计同名供应商（trim 后相等）出现次数 > 1 时 label 用 `format!("{name}（{host}） · {model_id}")`（host 取 `reqwest::Url::parse(endpoint).ok().and_then(|u| u.host_str().map(str::to_owned))`，取不到就用空字符串/原 endpoint 兜底），否则 `format!("{name} · {model_id}")`。选择判定用 `settings.contains_model`。`selected` 用 `ModelChoice { provider_id, model_id }`。`pinned = selection.is_some() && exists`；`fallback = selection.is_some() && !exists`；`selected = if pinned { selection→choice } else { default_model→choice }`；`hint` 按 Review Focus/设计：fallback 且有 selected → 本会话所选模型已被删除，当前使用默认模型。；fallback 且无 selected → 本会话所选模型已被删除，当前没有可用的默认模型。；非 fallback 且 selected 为 None → 还没有可用的默认模型，请到设置里配置。；否则空串。`model_state_json` 用 `serde_json::to_string(&state)` 后把 `<`→`\u003c`、`>`→`\u003e`、`&`→`\u0026`（注意用字符串字面量 `"\\u003c"` 替换）。
- `ChatPage` 字段改名 `model_state: &'a str`。HTML 顶栏把 `<span class="model" id="model" ...>` 替换为：
  `<select class="model-select" id="model-select" aria-label="本会话模型" title="切换本会话使用的模型（下一轮生效）"></select>`；
  在 `<script>` 之前输出 `<script type="application/json" id="model-initial">{model_state}</script>`（`model_state` 已经 JSON 转义；若外部传入未转义内容，`chat_page` 负责再转义 `<>&`，实现 `fn escape_script_json(text: &str) -> String` 并在测试中断言）。
- `CHAT_SCRIPT`：
  - 删除旧 `window.setModel` 块与启动调用 `window.setModel(document.getElementById('model').textContent);`。
  - 在 composer IIFE 内（能访问 `running`/`post`/`update` 的位置）增加 `var modelSelect=document.getElementById('model-select'); var modelState=null; var modelOptions=[];`
  - `window.setModelState=function(state){ ... }`：
    - 清空 `modelSelect.textContent=''`；`modelOptions=[]`；若无 `state`/`state.models.length===0` → 建一个 disabled placeholder option（value=""，textContent="未配置模型"），`modelSelect.disabled=true`，title/aria-description 设为 `state&&state.hint||'还没有可用的默认模型'`，return。
    - 按 `provider_id` 分组（用 `document.createElement('optgroup')`，label=provider_name；组顺序按首次出现），每个 option：`value=String(index)`，`textContent=model.label`，`title=model.label`，append 到组，`modelOptions.push(model)`。
    - 选中：在 `modelOptions` 中找 `state.selected` 且 provider_id/model_id 都相等者，设 `modelSelect.value=String(index)`；找不到则选第一个可用项。
    - `modelSelect.disabled=running`；`title`/`aria-description` = `state.hint || '切换本会话使用的模型（下一轮生效）'`；`modelSelect.dataset.pinned = state.pinned ? 'true':'false'`。
  - `modelSelect.addEventListener('change',function(){ var choice=modelOptions[Number(modelSelect.value)]; if(!choice||!modelState||!modelState.models||!modelState.models.length){return;} post({kind:'model',provider_id:choice.provider_id,model_id:choice.model_id}); });`（`value` 始终索引，模型 ID 含 `/`、`:`、引号也不参与 value 解析）。
  - `window.setRunning` 在 `update()` 后加 `if(modelSelect){ modelSelect.disabled=running||!modelState||!modelState.models.length; }`。
  - 初始化：`try{ window.setModelState(JSON.parse(document.getElementById('model-initial').textContent||'{}')); }catch(e){}` 放在 IIFE 末尾（`document.getElementById('draft').focus();` 附近）。
- 注意 CHAT_SCRIPT 同时用于面板（PanelPage）？`panel_page` 是否使用 CHAT_SCRIPT？若共用且面板仍用 `<span id="model">`，保留旧 `window.setModel` 兼容并在 `window.setModelState` 缺失元素时直接 return（上面已有 `if(!modelSelect){...}` 保护）。实现时用 grep 确认哪些页面含 `id="model"`；面板/小窗若用 `window.setModel` 则保留兼容函数不动，仅完整窗口改为新函数。计划倾向保留旧 `window.setModel` 供非 ChatPage 使用，但 ChatPage HTML 不再含 `#model`；测试 `chat_page_has_model_select...` 只断言 ChatPage 不调用旧函数。执行者如发现面板依赖旧函数应保留。

**full.rs**
- `fn model_payload(app: &App) -> String`：`let settings = app.settings().unwrap_or_default(); let selection = if current_id(app).is_some() { app.full.session.borrow().as_ref().and_then(|s| s.model.clone()) } else { app.pending_model("full") }; design::model_state_json(&settings, selection.as_ref())`（`current_id` 是 crate 内可见函数，需确认可用；若 `full::current_id` 只在 main 侧，则用 `app.full.current.borrow().clone()`/`full.session` 判定）。执行前先读 `full.rs` 的 `current_id`、`draw_session`、`open_at` 现有实现并对齐；不要在 session 未加载时误读旧会话 pin。
- `clear_stale_model(app: &App)`：在 `draw_session`/`open_at` 加载完 `app.full.session` 后、`refresh_model` 前调用：若 `session.model` 为 `Some(ref m)` 且 `!settings.contains_model(m)` → `vault.set_model(&id, None, now)`（成功才清内存；失败通过 `selection::diagnostic` 记录，保持 session 内存原样/或清内存视现有错误策略）→ `session.model = None`。同函数在 `new_session` 后不需要处理 welcome。
- `refresh_model(app)`：`let payload = model_payload(app); app.full.run_script(&format!("window.setModelState({payload});"));`
- `mount`（约 `:420`）：先 `let model_state = model_payload(app);` 再构造 `ChatPage { model_state: &model_state, ... }`，去掉 `let model = app.model_name();` 及 `model: &model`。
- `handle`：`Some("model") => { match (message["provider_id"].as_str(), message["model_id"].as_str()) { (Some(p), Some(m)) => { app.set_full_model(settings::ModelRef { provider_id: p.to_owned(), model_id: m.to_owned() }); }, _ => refresh_model(app) } }`。
  - `new_session(app)`（约 `:274`）：`app.clear_pending_model("full");` 后沿用现有逻辑；最终调用 `refresh_model` 显示默认/无 pending。`open_at`/切换已有会话走到现有 `draw_session` → 其内部 `refresh_model` 会重新读取 session.model。确认所有会改变当前会话/设置的地方（`draw_session`、`open_at`、`new_session`、`mount`、`set_settings` 路径）都会调用 `refresh_model`；现有 `set_settings` 已调用，补 `open_at`/`draw_session` 若未调用。

**main.rs**
- `App` 结构加 `model_pending` 与初始化 `RefCell::new(BTreeMap::new())`；`pending_model`/`clear_pending_model` 按上述；`fn pending_for(view, map)` free helper 可供测试。
- `App::hide(&self, window)`（`src/main.rs:2540` 附近）：当 `window == self.full.window()` 时，在 `audience.release("full")` 之前调用 `self.clear_pending_model("full")`——关闭完整窗口丢弃欢迎页的待用选择（已打开会话的 pin 在会话元数据里，不受影响）。`full::new_session` 里的清理与这里共同满足「新建/关闭窗口清 pending」。
- `set_full_model`：
  - `let Some(settings) = self.settings() else { return false; };`；若 `!settings.contains_model(&choice)` → `full::refresh_model(self); return false;`
  - `let id = full::current_id(self);`
  - `if let Some(id) = id`：`let locked = permission_locked(&id, self.binding.borrow().as_ref(), self.live.borrow().is_some()); if locked { full::notice(self, "这一轮还在生成，结束后才能切换模型。"); full::refresh_model(self); return false; }`
  - 持久化：`self.vault.borrow_mut().as_mut().map(|store| store.set_model(&id, Some(&choice), vault::now_millis()))`；`None`/`Err` → diagnostic + `full::notice(self, "保存模型选择失败，请重试。")`（或带 error）+ refresh；`Ok` → 若 `self.full.session.borrow().as_ref().is_some_and(|s| s.id == id)` 则设 `session.model = Some(choice)`；`full::refresh_model(self); true`。
  - `else`（welcome）：`self.model_pending.borrow_mut().insert("full", choice); full::refresh_model(self); true`。
- `request_settings(view, existing)` 按前述实现（用 `self.settings().ok_or("无法读取本机设置。")?`、`selection` 来自 full+existing 的 `load_session(id).and_then(|s| s.model)`，否则 full+welcome 的 `pending_model(view)`，非 full 为 None；`settings.prepare_request(selection.as_ref()).map_err(|e| e.message())`；`cleared` 时：有 existing → `vault.set_model(&id,None,now)` 失败返回 `Err(format!("无法清除失效的模型选择：{error}"))`，成功则更新 `full.session`（若 id 对应当前）`model=None`；welcome → `clear_pending_model(view)`；`if view=="full" { full::refresh_model(self); }`；返回 effective）。
- `start`：开头 `self.settings().filter(is_configured)` 改为取原始 settings（读失败 `finish_error(view, action, "无法读取本机设置。")`）；调用 `self.request_settings(view, existing.as_deref())` 得有效 `settings`（失败 `finish_error(view, action, &error); return false;`）；之后 `let new_model = if view == "full" && existing.is_none() { self.pending_model(view) } else { None };`（必须放在 `request_settings` 之后，以便 PinnedGone 清 pending 后不写入旧值）；Tavily 检查、语言覆盖等保持顺序（搜索检查用有效 settings 即可）；`record_session(..., new_model.as_ref())`；`if session.is_some()` 时对 `view=="full"` 调用 `self.clear_pending_model(view)`（与现有 `clear_pending_thinking/permission` 并列）。注意 `replacing_current` 路径（用 `begin_run` 复用旧会话）不调用 `record_session`，新会话选择不会写入；该路径 `existing.is_some()`，pin 读取自动来自旧会话，正确。
- `record_session` 加参数 `model: Option<&settings::ModelRef>`，`create_with_state(..., Some(default_permission), model)`；其他调用点（`src/main.rs:2175` 已由 Task 4 补 `None`，若还有别处调用）只接受该函数自身。
- `submit`：把 `if let Some(settings) = self.settings().filter(settings::Settings::is_configured) { ... }` 改为 `if let Ok(settings) = self.request_settings(view, existing.as_deref()) { ... }`，内部 `fast_path`/`classify_intent` 用返回的有效 `settings`；`Err` 时走原 fallback（调用 `start` 并经其报具体错误）。注意 `intent::classification_input` 等只需同一 settings 的字段。
- `compose_hint`：条件保持 `settings.is_configured()`，文案改 `"还没有可用的默认模型，点左下角「设置」添加供应商并选择默认模型。"`；`model_name` 若 grep 后无其它调用则删除（只有 full.rs 用过）；快捷窗口占位（`:2250`、`:2602`）改 `render::placeholder("请从托盘打开设置，配置供应商、模型和默认模型。")`。
- 测试适配：把所有 `ChatPage { model: ... }` 改为 `model_state: "{}"`；`design::tests` 中引用旧 `id="model"`/`setModel` 的断言改写为 `model-select`/`setModelState`。

- [ ] **Step 4: 运行测试**

Run: `cargo test --locked design::tests`、`cargo test --locked full::tests`、`cargo test --locked settings::tests`，再 `cargo test --locked`  
Expected: 全部 PASS；若 `full.rs`/`main.rs` 出现因 `model_name` 删除或借用生命周期导致编译问题，按编译器提示修正（`model_payload` 返回的 String 需在 `ChatPage` 构造前绑定局部变量）。

- [ ] **Step 5: 手工逻辑核对（不操控 UI）**

通读 diff 确认：`start` 中 `record_session` 前已解析有效 settings；`submit` 的意图分类使用有效 settings；生成中 `set_full_model` 走 `permission_locked` 拒绝且不写盘；`new_session` 清 pending；`set_settings` 后完整窗口刷新。把这些点写入交付说明。

---

### Task 7: 设置页后端——草稿解析/校验、保存、探测与模型拉取调度

**Files:**
- Modify: `src/preferences.rs`（`Preferences` 字段/方法约 `:30-180`、`handle` 约 `:253`、`edited`/`save`/`probe_job` 约 `:318-450`）
- Modify: `src/main.rs`（`WndProc` 约 `:5545` 增加 `PROVIDERS_DONE` 分支；`App::report_providers` 新方法）
- Test: `src/preferences.rs` 的 `#[cfg(test)] mod tests`（若原测试模块在文件底部则追加）

**Interfaces:**
- Consumes: Task 1/2 的 `Settings`、`Provider`、`ProviderModel`、`ModelRef`、`normalize`、`prepare_request`；Task 3 的 `models::fetch_models`；`view::ViewScripts`/`run_script` 现有机制。
- Produces:
  - `pub const PROVIDERS_DONE: u32 = WM_APP + 7;`
  - `pub struct ProviderFetch { pub page_token: u64, pub provider_id: String, pub result: Result<Vec<String>, String> }`
  - `pub fn take_provider_fetches() -> Vec<ProviderFetch>`
  - `Preferences` 新增 `page_token: Cell<u64>` 与 `pub fn next_page_token(&self) -> u64`、`pub fn show_provider_models(&self, page_token: u64, provider_id: &str, result: &Result<Vec<String>, String>)`
  - `Preferences::provider_saved(&self, settings: &Settings)`：成功保存模型页后把规范化后的草稿与基线一起推回页面（调用 `window.providerDraftSaved(payload)`），避免刚保存完就被 `applyProviderSettings` 误判为「有未保存修改」。
  - 纯函数（`pub(crate)` 或私有 + 测试可访问）：
    - `fn draft_settings(current: &Settings, message: &serde_json::Value, strict: bool) -> Result<Settings, String>`
    - `fn provider_payload(settings: &Settings) -> serde_json::Value`
    - `fn provider_models_script(provider_id: &str, result: &Result<Vec<String>, String>) -> String`
    - `struct FetchRequest { page_token: u64, provider_id: String, endpoint: String, api_key: String }` 与 `fn fetch_request(message: &serde_json::Value) -> FetchRequest`、`fn validate_fetch(req: &FetchRequest) -> Result<(), String>`
  - `preferences::handle` 新分支 `Some("provider-fetch") => fetch_models(app, message)`
  - `App::report_providers` 调用 `preferences::take_provider_fetches()` → `app.preferences.show_provider_models(...)`

**Steps:**

- [ ] **Step 1: 写失败测试**

`src/preferences.rs` tests（纯函数测试，不需要 App）：
```rust
fn settings_with_two_providers() -> Settings { /* 构造并 normalize */ }

#[test]
fn draft_settings_accepts_partial_provider_and_auto_selects_first_model() {
    // message: providers=[{id:"p-1",name:"甲",endpoint:"",api_key:"",created_at:1,models:[{id:"m1",added_at:1}]},
    //                   {id:"p-2",name:"乙",endpoint:"https://b/v1",api_key:"",created_at:2,models:[]}],
    //         default_model:null, tavily_api_key:"tv"
    let out = draft_settings(&base, &message, true).unwrap();
    assert_eq!(out.providers.len(), 2);
    assert_eq!(out.default_model, Some(ModelRef { provider_id: "p-1".into(), model_id: "m1".into() }));
    assert_eq!(out.tavily_api_key, "tv");
    assert_eq!(out.language, base.language); // 无关字段保留
}
#[test]
fn draft_settings_rejects_bad_name_endpoint_model_and_duplicate_ids() {
    // 名称空白 => Err 含 "供应商名称"；非空端点 "ftp://x" / "api.x" => Err 含 "http://"；模型 id " " => Err 含 "模型 ID"；
    // 同供应商重复模型 id => Err；重复供应商 id => Err 含 "供应商标识"；default 指向不存在 => Err 含 "默认模型"
}
#[test]
fn draft_settings_lenient_for_probe_allows_other_incomplete_provider() {
    // 默认模型所在 p-2 可用；p-1 名称空、endpoint "ftp://bad"；strict=false 时 Ok；
    // strict=true 时 Err；strict=false 结果再 prepare_request(None) Ok 且 selection 指向 p-2 默认
}
#[test]
fn draft_settings_requires_providers_on_model_page() {
    let err = draft_settings(&base, &json!({"tavily_api_key":"t"}), true).unwrap_err();
    assert!(err.contains("缺少供应商配置"));
}
#[test]
fn provider_payload_uses_page_draft_shape_with_models_array() {
    let p = provider_payload(&settings_with_two_providers());
    assert!(p["providers"].is_array());
    assert!(p["providers"][0]["models"].is_array());
    assert_eq!(p["default_model"], json!({"provider_id":"p-1","model_id":"m1"}));
}
#[test]
fn provider_models_script_embeds_provider_id_and_result_as_json() {
    let ok = provider_models_script("p-1", &Ok(vec!["m</script>".into()]));
    assert!(ok.starts_with("window.onProviderModels&&window.onProviderModels("));
    assert!(!ok.contains("</script>"));
    let err = provider_models_script("p-1", &Err("key 坏了 \"<x>\"".into()));
    assert!(err.contains("\"ok\":false") && err.contains("\\u003c"));
}
#[test]
fn fetch_request_validation_requires_key_and_http_endpoint() {
    // validate_fetch(&FetchRequest{endpoint:"ftp://x", api_key:"k", ..}) Err 含 "http://"；
    // api_key "  " => Err 等于 "请先填写 API Key。"；合法值 => Ok
}
```
`Preferences` 的 stale token 测试可把逻辑抽成 `fn deliver_provider_result(current_token: u64, token: u64) -> bool { token == current_token }` 或直接在 `show_provider_models` 中判断；加测试 `provider_result_for_stale_page_token_is_dropped` 调该纯函数/helper（若无法测 Cell，可测 helper）。

- [ ] **Step 2: 运行测试确认失败**

Run: `cargo test --locked preferences::tests::draft_settings_accepts_partial_provider_and_auto_selects_first_model`  
Expected: 编译失败（函数未定义）。

- [ ] **Step 3: 实现**

`src/preferences.rs`：
- 顶部 `use crate::settings::{ModelRef, Provider, ProviderModel, Settings};`（现有 `use` 合并）；`use serde_json::{json, Value};` 若未导入则按当前文件风格。
- `pub const PROVIDERS_DONE: u32 = WM_APP + 7;`（`WM_APP` 来自文件现有 `use windows_sys::Win32::UI::WindowsAndMessaging::WM_APP` 之类，按现有 `PROBE_DONE` 附近写法）。
- `ProviderFetch` + `static PROVIDER_FETCHES: std::sync::Mutex<Vec<ProviderFetch>>` + `take_provider_fetches()` 仿 `PROBES`/`take_probes`。
- `Preferences` 加 `page_token: Cell<u64>`（初始化 `Cell::new(0)`）与 `next_page_token`。`show_provider_models`：`if !deliver_provider_result(self.page_token.get(), page_token) || self.view.borrow().is_none() { return; }`；`let script = provider_models_script(provider_id, result); self.run_script(&script);`。
- `provider_models_script`：构造 JSON `{"provider_id": provider_id, "ok": result.is_ok(), "models": result.clone().unwrap_or_default(), "error": result.as_ref().err().cloned()}`，序列化后对 `<`→`\u003c`、`>`→`\u003e`、`&`→`\u0026`（与 design 同规则），返回 `format!("window.onProviderModels&&window.onProviderModels({payload});")`。
- `draft_settings(current, message, strict)`：
  - 起始 `let mut settings = current.clone();`
  - `if let Some(tavily) = message.get("tavily_api_key").and_then(Value::as_str) { settings.tavily_api_key = tavily.trim().to_owned(); }`
  - 要求 `message.get("providers")` 是数组，否则 `Err("缺少供应商配置，请刷新设置页后重试。".to_owned())`；
  - 遍历 provider JSON：读 `id/name/endpoint/api_key` 为字符串（非字符串视空串，严格模式下名称/端点校验会报错；id 缺失报错），`created_at` `as_u64().unwrap_or(0)`；models 必须为数组（缺失按空数组），每项 `id` trim，空 id 严格报错/宽松跳过，`added_at` `as_u64().unwrap_or(0)`；严格模式重复模型 id 报错；宽松模式去重保留最早（交给 normalize 亦可）；收集 `Provider`。
  - `strict` 时校验：id trim 非空且整表唯一（否则 `Err("供应商标识为空或重复，请刷新设置页后重试。")`）；name trim 非空（`Err("请填写供应商名称。")`）；endpoint trim 空允许，否则必须 `http://`/`https://` 开头（`Err(format!("供应商「{}」的 API 端点必须以 http:// 或 https:// 开头。", name_or_未命名))`）；模型 id 空 → `Err("模型 ID 不能为空。")`；同供应商重复 → `Err("同一个供应商下不能有重复的模型 ID。")`。
  - `default_model`：`message.get("default_model")` 为对象且 `provider_id`/`model_id` 为非空字符串时构造 `ModelRef`；`null`/缺失 → `None`；其它类型严格报错 `Err("默认模型格式不正确。")`。严格模式：若 `Some(ref)` 且不存在于刚构造的 providers/models → `Err("默认模型指向不存在的供应商或模型。")`；宽松模式：不报错，交给 normalize 修复（若对象缺字段则 None）。`settings.providers = providers; settings.default_model = default; settings.normalize(); Ok(settings)`。
  - 注意 normalize 后默认模型指向存在的首个模型（当 default None 且模型存在时自动选），正好满足设计。
- `edited(app, message, page)`：在 `if page == "model"`（当前在 `keys` 分支之后进入旧模型校验的位置，约 `:336-348`）改为：
  ```rust
  if page == "model" {
      let current = app.settings().ok_or_else(|| "无法读取本机设置。".to_owned())?;
      return draft_settings(&current, message, true);
  }
  ```
  保留其它页分支不变。注意 `tavily_api_key` 只在 model 页处理；其它页不传。
- `probe_job`：`Probe::Search` 分支保持；`Probe::Dav` 在函数开头已 return；其余（Model/Vision）：
  ```rust
  let current = app.settings().unwrap_or_default();
  let settings = draft_settings(&current, message, false)?;
  let (settings, _) = settings.prepare_request(None).map_err(|error| error.message())?;
  Ok(Box::new(move || { ...现有 runtime/timeout/probe.run(&settings)... }))
  ```
  （若 message 是旧格式没有 providers，返回 Err，由 test() 显示错误；新页面总会带。）
- `provider_payload(settings)`：返回 `json!({"providers": settings.providers.iter().map(|p| json!({"id":p.id,"name":p.name,"endpoint":p.endpoint,"api_key":p.api_key,"created_at":p.created_at,"models":p.models.iter().map(|m| json!({"id":m.id,"added_at":m.added_at})).collect::<Vec<_>>()})).collect::<Vec<_>>(), "default_model": settings.default_model.as_ref().map(|m| json!({"provider_id":m.provider_id,"model_id":m.model_id}))})`。
- `apply_settings`：保留现有 `applySettingsFields` 调用；追加 `let payload = provider_payload(settings); self.run_script(&format!("window.applyProviderSettings&&window.applyProviderSettings({payload});"));`（payload 由 serde_json 生成，字符串转义安全；内联到 JS 时 `</script>` 不会出现因为是外部脚本字符串；若担心 `\u2028` 可替换）。
- `provider_saved(&self, settings: &Settings)`：`let payload = provider_payload(settings); self.run_script(&format!("window.providerDraftSaved&&window.providerDraftSaved({payload});"));`
- `fetch_request(message)` 解析 `page_token`（u64，缺失 0）、`provider_id`（String，缺失空）、`endpoint`/`api_key`（trim）；`validate_fetch`：endpoint 必须 http(s) 开头（`Err("请填写以 http:// 或 https:// 开头的 API 端点。")`），api_key 空 → `Err("请先填写 API Key。")`。`fetch_models(app, message)`：
  ```rust
  let req = fetch_request(message);
  if let Err(error) = validate_fetch(&req) {
      app.preferences.show_provider_models(req.page_token, &req.provider_id, &Err(error));
      return;
  }
  let control = app.control as isize;
  std::thread::spawn(move || {
      let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| crate::models::fetch_models(&req.endpoint, &req.api_key)))
          .unwrap_or_else(|_| Err("获取模型列表异常中止，请重试。".to_owned()));
      if let Ok(mut slot) = PROVIDER_FETCHES.lock() {
          slot.push(ProviderFetch { page_token: req.page_token, provider_id: req.provider_id, result });
      }
      unsafe { PostMessageW(control as HWND, PROVIDERS_DONE, 0, 0) };
  });
  ```
- `handle` 加 `Some("provider-fetch") => fetch_models(app, message),`。
- `save`（约 `:380-410`）：`app.set_settings(settings.clone())` 之后，若 `page == "model"` 调 `app.preferences.provider_saved(&settings)`（在 `Set settings` 之后、`Ok(())` 返回之前；状态「设置已保存。」仍由外层 `save` 的 match 发送，顺序为：applySettingsFields/applyProviderSettings → providerDraftSaved → setStatus ok）。
- `src/main.rs`：
  - `App` 新方法 `fn report_providers(&self)` 遍历 `take_provider_fetches()` 调 `self.preferences.show_provider_models(...)`；放在 `report_probe` 附近（约 `:997`）。
  - `window_proc` 的 match（`:5545` 附近）加 `preferences::PROVIDERS_DONE if window == app.control => app.report_providers(),`。确认 `WM_APP + 7` 未被占用（grep `WM_APP + 7` 为空；现有 1–6 已用）。

- [ ] **Step 4: 运行测试**

Run: `cargo test --locked preferences::tests`、`cargo test --locked`  
Expected: PASS；旧 `preferences` 测试若发送旧模型 payload，改成新 `providers` payload 并保留同等断言（保存成功、非法端点拒绝、空 Key 允许等）。Task 8 才改页面 HTML，所以此时旧页面 HTML 尚未消费新接口，但后端纯函数测试必须全绿。

---

### Task 8: 设置页前端——供应商卡片、模型拉取/选择、保存与探测接入

**Files:**
- Modify: `src/design.rs`（`SettingsPage` 约 `:2015`、`settings_page` 模型区约 `:2070-2095`、`SETTINGS_SCRIPT` 约 `:2236-2520`、`applySettingsFields`、测试模块）
- Modify: `src/preferences.rs`（`render` 约 `:200-230`：类型改为 `providers`/`default_model`/`page_token` 并调用 `next_page_token`）
- Modify: `assets/ui.css`（新增少量样式，约文件末尾）
- Test: `src/design.rs` tests

**Interfaces:**
- Consumes: Task 7 的 `provider_payload` 形状、`draft_settings` 校验、`provider-fetch`/`provider-models` 回传、`page_token`、`applyProviderSettings`；Task 1 的 `Provider`/`ModelRef`。
- Produces:
  - `SettingsPage<'a>` 新字段：`pub providers: &'a [Provider]`, `pub default_model: Option<&'a ModelRef>`, `pub page_token: u64`；删除 `endpoint`、`api_key`、`model` 字段；其余字段不变。
  - `settings_page` 内联初始 JSON：`<script type="application/json" id="providers-initial">{escaped}</script>`，内容 `{"page_token": N, "providers":[...draft shape...], "default_model": {...}|null}`。
  - JS 全局：`window.onProviderModels(payload)`、`window.applyProviderSettings(payload)`、`window.providerDraftSaved(payload)`；保存/探测 payload 按设计 6.2/6.4（`providers` 数组、`default_model` 对象或 null、`tavily_api_key`、`page_token`）。
  - 页面元素 ids/actions：`#default-model`、`#provider-cards`、`[data-action=provider-add]`、`[data-action=provider-fetch]`、`[data-action=provider-delete]`、`[data-action=model-delete]`、`[data-fetch-result]`、`[data-action=candidate-all|candidate-invert|candidate-add|candidate-cancel]`、每卡片 `data-provider-id`。

**Steps:**

- [ ] **Step 1: 写失败测试**

`src/design.rs` tests：
```rust
#[test]
fn settings_page_renders_provider_management_and_default_model_select() {
    let page = settings_page(&settings_page_fixture()); // fixture 建 SettingsPage 新字段
    assert!(page.contains(r#"<select id="default-model""#));
    assert!(page.contains(r#"data-action="provider-add""#));
    assert!(page.contains(r#"id="provider-cards""#));
    assert!(page.contains(r#"id="providers-initial""#));
    assert!(!page.contains(r#"data-field="endpoint""#) && !page.contains(r#"data-field="model""#));
    // 默认模型按钮仍在：data-probe="model" 与 data-probe="vision"
}
#[test]
fn settings_page_embeds_initial_draft_json_escaped() {
    // provider name "</script><img src=x onerror=1>"，model id "a<b>&c"；
    // page 中不含 "</script><img"，contains("\\u003c/script\\u003e")；JSON 解析回原字符；
    // 包含 "page_token": 7 与 "default_model":{"provider_id":"p-1","model_id":"a<b>&c"}
}
#[test]
fn settings_script_handles_provider_cards_candidates_and_result_callback() {
    assert!(SETTINGS_SCRIPT.contains("window.onProviderModels=function"));
    assert!(SETTINGS_SCRIPT.contains("data-action=\\\"provider-fetch\\\"") || SETTINGS_SCRIPT.contains("'provider-fetch'"));
    assert!(SETTINGS_SCRIPT.contains("candidate-add"));
    assert!(SETTINGS_SCRIPT.contains("post({kind:'provider-fetch'"));
    assert!(SETTINGS_SCRIPT.contains("window.applyProviderSettings=function"));
    assert!(SETTINGS_SCRIPT.contains("provider-add") && SETTINGS_SCRIPT.contains("model-delete"));
}
#[test]
fn settings_script_posts_full_draft_on_save_and_probe() {
    // 断言脚本包含 "providers:JSON.parse(JSON.stringify(draft.providers))" 或等价物（简化：断言关键字）
    // 断言 setStatus / finishProbe 调用存在；不强求格式逐字。
}
#[test]
fn settings_script_commits_draft_after_successful_save() {
    assert!(SETTINGS_SCRIPT.contains("window.providerDraftSaved=function"));
    // 该函数把 draft 与 baseline 同时设为 payload；脚本中不得把「刚保存」误判为未保存
}
#[test]
fn settings_script_discards_results_when_provider_fields_changed() {
    // onProviderModels 实现中比较 pending 的 endpoint/api_key 快照与当前 p.endpoint/p.api_key；
    // 断言 SETTINGS_SCRIPT 包含 pendingFields / snapshot 相关判断（可为函数名 fetchSnapshotMatches）。
}
#[test]
fn settings_script_uses_text_content_not_unescaped_html() {
    // SETTINGS_SCRIPT 中 provider 渲染相关片段使用 textContent / createElement / append；
    // 断言没有 `innerHTML` 拼接 p.name/p.endpoint/p.models（可检查 SETTINGS_SCRIPT.contains("innerHTML") == false 或该 IIFE 不含 innerHTML）。
}
```
还要按设计 6.5 测试 `applyProviderSettings` 的脚本字符串包含「设置已在后台更新」与「hasUnsavedDraft」逻辑；现有设计测试中构造 `SettingsPage` 的地方全部改为新字段。

- [ ] **Step 2: 运行测试确认失败**

Run: `cargo test --locked design::tests::settings_page_renders_provider_management_and_default_model_select`  
Expected: 编译失败（`SettingsPage` 字段不匹配/HTML 不含新元素）。

- [ ] **Step 3: 实现**

**`src/design.rs`**
- 更新 `SettingsPage` 字段与 `settings_page` 签名使用；在 `settings_page` 顶部计算 `let initial = provider_draft_json(page.providers, page.default_model, page.page_token);`（Rust helper：构造 `json!({"page_token": page_token, "providers": [...], "default_model": ...})` 后序列化，并 `escape_script_json` 替换 `<>&` 为 `\u003c` 等）。保留 `SettingsPage` 其它字段使用不变。`settings_page` 里模型区（原 `data-field="endpoint"`、`api_key`、`model` 及默认模型输入）整体替换为：
  - 默认模型 `<div class="field"><label for="default-model">默认模型</label><select id="default-model" class="select-input"></select><p class="hint">快捷功能（翻译、搜索、解释等）使用默认模型；对话中的模型下拉可以为单个会话切换模型。</p></div>`；
  - 原 `probe_row` 的两个模型探测（`model`、`vision`）保留在原位置（紧跟默认模型字段后；`probe_row` helper 现有循环按 key 调用）；
  - 供应商区域（标题 + 添加按钮 + `<div id="provider-cards" class="provider-cards"></div>` + 内联 `<script type="application/json" id="providers-initial">{initial}</script>`）。
- `SETTINGS_SCRIPT` 在现有大 IIFE 内/后追加一个独立 IIFE（能访问 `post` 与 `window.setStatus`；若 `post` 是 IIFE 内局部变量则放在同一个 IIFE 末尾或把新代码写在 `window.setStatus` 定义之后同级）；实现状态与交互：
  - 读 `#providers-initial` JSON（`try/catch` 失败则清空/显示错误 `"供应商配置无法读取，请刷新设置页重试。"`）；`draft = {providers: clone(initial.providers), default_model: initial.default_model}`；`baseline = JSON.stringify({providers: initial.providers, default_model: initial.default_model})`；`pageToken = initial.page_token`；`pendingFetches = {}`；`revealed = {}`。
  - helper：`clone`、`providerById`、`modelExists(ref)`、`firstModel()`、`repairDefault()`、`newProviderId()`（`'p-'+Date.now().toString(16)+'-'+(++seq)`）、`setModelStatus(text, tone)` 调 `window.setStatus('model', tone, text)`。
  - 选择「完全由 JS 根据内联 JSON 渲染卡片」：script 内联在页面底部同步执行，不依赖外部加载或异步回调，脚本执行后首屏就是完整卡片。
  - `render()`：重建 `#provider-cards`（DOM API），对每个 provider：卡片 `div.provider-card` + `data-provider-id`；头部名称 input（值 p.name，input 事件写回）、删除按钮；端点 input（type=url，placeholder https://api.example.com/v1，input 写回）；Key input（type=password 或 text 依据 revealed[id]，input 写回；显示/隐藏按钮切换 revealed[id] 并重画）；获取模型按钮（文本 `p.fetching ? '正在获取模型…' : '获取模型'`，disabled 当 p.fetching；点击 handler 开头 `if(p.fetching) return;`，先校验端点/Key → 错误写 p.fetchError 并 render；否则 `pendingFetches[id] = {endpoint:p.endpoint, api_key:p.api_key}; p.fetching=true; p.fetchError=''; p.fetchCandidates=null; render(); post({kind:'provider-fetch', page_token:pageToken, provider_id:id, endpoint:..., api_key:...});`）；状态行显示 `p.fetchError` 或成功信息；`data-fetch-result` 区域当 `p.fetchCandidates` 是数组时显示候选列表（每个候选：checkbox disabled 若 `existingIds.has(id)`，label `id` + 已添加；点击/change 更新 `p.selectedCandidates[id]`；全选/反选按钮只作用于未添加候选；「添加所选（n）」按钮 disabled n===0；点击把选中的按候选顺序 push `{id, added_at: Date.now()+counter}` 到 p.models（跳过已存在）；若 `draft.default_model` 为空/无效则设为第一个新添加项；关闭候选区；render）；取消按钮清空 `p.fetchCandidates=null; p.selectedCandidates={}; render();`；已添加模型列表：每行 `model.id`（title 全文，textContent 截断用 CSS）+ 删除按钮（click：从 p.models 删除；`repairDefault()`；若模型总数为 0 且删的是默认 → `draft.default_model=null` 并 `setModelStatus('已删除最后一个模型，请添加模型或供应商。','')`；render）；空模型提示；providers 渲染顺序为 `draft.providers` 顺序。
  - 添加供应商按钮 click：push `{id:newProviderId(), name:'', endpoint:'', api_key:'', created_at:Date.now(), models:[]}`；render（不聚焦、不请求）。注意 JS 生成 id 与 Rust `create_with_state` 无关；Rust `draft_settings` 只校验唯一性。
  - 删除供应商 click：`var isDefaultP=!!draft.default_model && draft.default_model.provider_id===p.id; window.confirm('删除供应商「'+(p.name||'未命名供应商')+'」？其下 '+p.models.length+' 个模型会一并删除。'+(isDefaultP?'默认模型会改选其他模型。':''))`；确认后从 `draft.providers` 删除（同时 delete pendingFetches[id]）；`repairDefault()`；render。若删除的是默认所在供应商且仍有剩余模型，`repairDefault()` 自动选第一个。
  - `window.onProviderModels=function(payload)`：取 `p=providerById(payload.provider_id)` 与 `req=pendingFetches[payload.provider_id]`；若 `!p || !req` return；若 `p.endpoint !== req.endpoint || p.api_key !== req.api_key` 或 `pageToken !== initial.page_token` → `delete pendingFetches[id]; p.fetching=false; render(); return;`（丢弃）；否则 `delete pendingFetches[id]; p.fetching=false;` 成功则 `p.fetchError=''; p.fetchCandidates=payload.models||[]; p.selectedCandidates={};` 失败则 `p.fetchError=payload.error||'获取模型列表失败。'; p.fetchCandidates=null;`；render。
  - `renderDefaultSelect()`：DOM 生成 optgroup/option（全部模型按 provider 顺序；option value 用 `provider_id+"\u0000"+model_id`? 因 select value 是字符串，含任意字符有风险；改为每个 option 设 `data-provider-id`/`data-model-id` 与索引 value=String(index)，保存 `defaultOptions` 数组；change 时用索引取对象）；空模型时加入 disabled option `还没有模型，请先在下方添加供应商并获取模型。` 并禁用；选中 `draft.default_model`（匹配 provider_id/model_id）；标题/aria 用 provider 名+模型；重名供应商追加 host（与 Rust `model_state` 同规则，可简化重复检测函数 `providerLabel(p)`）。
  - 默认下拉 change：`draft.default_model = defaultOptions[Number(select.value)] || null;` `render()` 或仅更新按钮状态；不要 `repairDefault` 覆盖用户选择。
  - 保存接入：找到现有保存点击/`collect` 逻辑（grep `kind:'save'` 在 SETTINGS_SCRIPT 中的位置）。当 `page==='model'` 时不要走 `[data-field]` 收集旧 endpoint/api_key/model；改为：
    ```js
    post({kind:'save', page:'model',
      providers: clone(draft.providers),
      default_model: draft.default_model ? {provider_id:draft.default_model.provider_id, model_id:draft.default_model.model_id} : null,
      tavily_api_key: (document.querySelector('[data-field=tavily_api_key]')||{}).value||''});
    ```
    其它页路径保持原样。保存失败时保留草稿（后端只回状态文本，不重载页面）。
  - 探测接入：现有 probe 按钮点击构造 message（grep `kind:'probe'` 在 SETTINGS_SCRIPT）；当 probe 为 `model`/`vision` 时附加 `providers: clone(draft.providers), default_model: ... , tavily_api_key: ... , page_token: pageToken`；搜索/WebDAV 探测不变。
  - `window.applyProviderSettings=function(payload)`：`if(!payload) return; var next={providers:clone(payload.providers||[]), default_model: payload.default_model?{...}:null}; if(dirty()){ baseline=JSON.stringify(next); window.setStatus('model','','设置已在后台更新；当前页有未保存修改，保存将以当前页为准。'); } else { baseline=JSON.stringify(next); draft=next; render(); }`。`dirty()` 比较 `JSON.stringify({providers:draft.providers,default_model:draft.default_model}) !== baseline`。注意 `baseline` 初始是初始设置，`applySettingsFields` 不会动 provider 草稿。
  - `window.providerDraftSaved=function(payload)`：`if(!payload) return; draft={providers:clone(payload.providers||[]), default_model: payload.default_model?{...}:null}; baseline=JSON.stringify({providers:draft.providers,default_model:draft.default_model}); render();`。它只由 Task 7 的成功保存路径调用；顺序上先于 `window.setStatus('model','ok','设置已保存。')`。
  - `applySettingsFields` 现有遍历 `[data-field]` 的节点；新页面移除了 endpoint/api_key/model 的 data-field，天然跳过；确保 `document.getElementById('active-hotkey')` 仍存在。
  - `window.setSettingsPageToken?` 不需要；token 在内联 JSON。
- `assets/ui.css` 末尾新增（按现有变量/色彩）：`.provider-cards{display:grid;gap:12px}`、`.provider-card{border:1px solid var(--line,...);border-radius:...;padding:...}`（使用文件已有 CSS 变量名；执行前查看 `:root` 变量，不写死与主题冲突的颜色）、`.provider-head{display:flex;justify-content:space-between;gap:8px;align-items:center}`、`.provider-fields{display:grid;gap:8px}`、`.provider-fetch-result{border-top...;display:grid;gap:6px;max-height:260px;overflow:auto}`、`.provider-models{display:grid;gap:6px;max-height:220px;overflow:auto}`、`.candidate-row{display:flex;gap:6px;align-items:center}`、`.model-row{display:flex;justify-content:space-between;gap:8px;align-items:center}`、`.model-row .model-id{overflow:hidden;text-overflow:ellipsis;white-space:nowrap}`、`.provider-actions{display:flex;flex-wrap:wrap;gap:8px}`、`.provider-error{color:var(--danger,...)}`（按现有错误色变量）；移动宽度允许换行。
- `src/preferences.rs::render`：
  ```rust
  let page_token = app.preferences.next_page_token();
  let html = design::settings_page(&SettingsPage {
      providers: &settings.providers,
      default_model: settings.default_model.as_ref(),
      page_token,
      language: &settings.language, ...
  });
  ```
  移除 `endpoint`/`api_key`/`model` 实参。

- [ ] **Step 4: 运行测试**

Run: `cargo test --locked design::tests`、`cargo test --locked preferences::tests`、`cargo test --locked`  
Expected: 全部 PASS；特别确认旧设计测试中设置页断言（data-field、探测按钮存在、标签等）更新为新的断言且仍覆盖相同行为。

- [ ] **Step 5: 静态自检（不操控 UI）**

- 运行 `cargo build --locked` 确认无 warning 级别的未使用变量/函数（允许既有 warning）。
- 通读 `SETTINGS_SCRIPT` 新 IIFE：确认每个 `post({...})` 的字段名与 Task 7 `draft_settings`/`fetch_request` 完全一致（`providers`、`default_model` 对象、`page_token`、`provider_id`、`endpoint`、`api_key`、`tavily_api_key`）；确认 `onProviderModels` 载荷字段 `ok/models/error/provider_id` 与 `provider_models_script` 一致；确认 `applyProviderSettings` 载荷 `providers/default_model` 与 `provider_payload` 一致。
- 确认 `window.applyProviderSettings` 在「无未保存草稿」时替换并重画、在「有未保存草稿」时只更新基线并显示「设置已在后台更新；当前页有未保存修改，保存将以当前页为准。」，且旧同步页测试里 `applySettingsFields` 不触碰 `#provider-cards` 草稿。
- 确认 JS 生成模型/供应商 id 的格式只要求唯一（Rust 只校验非空/唯一）；时间戳使用毫秒。

---

### Task 9: 文档同步、全量回归与验收记录

**Files:**
- Modify: `docs/WebDAV同步设计.md`（新增字段形状、按 ID 合并示例、镜像与旧版本兼容、冲突标签/嵌套 Key 遮蔽）
- Modify: `docs/技术设计.md`（若其中描述单端点/单模型配置，更新为多供应商/默认模型/会话 pin 口径；用 grep `endpoint\|api_key\|模型` 先定位相关段落）
- Modify: `README.md`（功能说明/设置说明中模型配置段，如存在；保持简洁）
- Modify: `docs/superpowers/specs/2026-12-25-multi-provider-design.md`（顶部状态由「待用户批准」改为「已批准（2026-12-25），实施计划见 `docs/superpowers/plans/2026-12-25-multi-provider.md`」；第 11 节补充镜像字段在 `merge_document` 中排除并重算；第 12 节逐条记录本计划选定的实现细节：JS 根据内联 JSON 渲染卡片、`PROVIDERS_DONE = WM_APP + 7` + `page_token`、`#[serde(with)]`、`ChatPage.model_state`、`option.value` 用索引。）
- Test: 无新增；执行既有全套与构建

**Steps:**

- [ ] **Step 1: 更新文档**

用 `ops_inspect_local_file`/grep 读现有文档相关段落（不整篇重写）；按上述内容做最小编辑。`docs/WebDAV同步设计.md` 需明确：
  - `providers`/`models` 按稳定 id 存 JSON 对象、`default_model` 两元素数组按原子值合并；
  - 任一侧有 `providers` 时 `endpoint/api_key/model` 不参与合并与冲突、由有效默认模型重算后上传；
  - 旧版客户端只认镜像，新版以 providers/default 为准；`schema` 仍为 1；
  - 冲突标签与任何层级 `api_key` 遮蔽规则。
  `README.md` 若没有模型配置章节则新增 2–4 句说明，不写实现细节。

- [ ] **Step 2: 全量测试**

Run: `cargo test --locked`  
Expected: 全部通过；记录 passed / failed / ignored 数量。若存在失败：按「先看第一个失败、区分环境/测试自身/实现」处理，不跳过 RED、不删测；修到全绿。

- [ ] **Step 3: 构建**

Run: `cargo build --release --locked`  
Expected: 成功；记录产物路径与大小（不替换已安装副本、不发布）。

- [ ] **Step 4: 可选的本机回环测试**

查看是否有 `#[ignore]` 的既有 WebView2/回环测试受本改动影响（`grep -rn "#\\[ignore" src` 并判断是否与 settings/chat/full 相关）；仅运行与本次改动直接相关且不会打扰用户桌面的测试；任何需要真实网关、WebView 前台或用户操作的项目不自动执行，改为在交付说明中列出待用户手工验收步骤（添加两个供应商、拉取并全选/反选添加、设默认、删除默认后自动改选、完整窗口切换、生成中锁定、快捷功能走默认、重启/旧配置迁移、WebDAV 双端合并）。

- [ ] **Step 5: 汇总交付说明（给用户，不写额外报告文件）**

列出：改动文件清单（含绝对路径 `D:\AI Tool\...`）、测试结果（passed/failed/ignored）、release 构建结果、仍待用户实机验证的项目（真实网关拉取/连通性检测、WebView 界面操作、旧配置/WebDAV 实机同步）、未自动提交/发布。若全量测试失败或构建失败，如实报告失败项与原因，不宣称完成。

---

## Execution Handoff

本计划与设计文档配套；Tasks 1–9 按顺序执行，Tasks 7–8 为设置页前后端一对，连续完成后才能进行设置页手工验收。测试命令均使用仓库工具链环境；不包含提交/推送/发布步骤。
