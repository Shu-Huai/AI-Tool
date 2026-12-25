# 多供应商与多模型配置设计

日期：2026-12-25
状态：已实施（2026-12-25），实施计划见 `docs/superpowers/plans/2026-12-25-multi-provider.md`。实施偏差：设置页最终采用「供应商摘要卡片 + 模型选择弹窗」（候选只来自 `/models`，不提供手动填写模型 ID）；模型检测按钮使用当前表单草稿的默认模型。
范围：模型端点配置的数据模型与迁移、设置页的供应商/模型管理、模型列表拉取、默认模型、完整对话窗口的模型下拉、请求取哪一组端点/Key/模型；以及 WebDAV 设置同步的兼容。不改聊天协议、工具实现、会话同步协议和其它设置页。

## 1. 目标与口径

用户要求（2026-12-25）：

1. 设置里可以添加任意多个 provider，每个 provider 可以添加任意多个 model。
2. 每个 provider 可以发请求获取它提供的模型，然后可以选择、全选、反选添加。
3. 可以删除 provider、删除 model。
4. 所有模型都放在同一个列表里使用，列表要区分模型来自哪个 provider。
5. 设置里可以配置一个默认模型；快捷功能（翻译等）走默认模型。
6. 完整对话窗口有一个可以切换模型的下拉菜单。
7. 完整开发，确认所有边界情况和可能的 bug。

已确认的路线（用户 2026-12-25 选择方案 1）：按稳定 ID 存供应商和模型，沿用现有 WebDAV 三方合并；对话框下拉按会话记住，下一轮生效，生成中不可切换；快捷功能永远走默认模型；删除默认模型或供应商时，若还有别的模型就把第一个设为新默认，否则清空并提示；会话指向已删除模型的选择回退到默认模型。

本设计补充的默认取舍（用户可推翻）：

- 模型拉取只支持 OpenAI 兼容的 `GET {endpoint}/models`（响应含 `data[].id`）。不做手工输入模型 ID 的入口，不做其它协议适配。
- 供应商名称必填、允许重名；身份是生成 ID，不是名字。API 端点与 API Key 都允许留空保存（端点非空时必须是 `http://` 或 `https://`），但缺端点或 Key 的供应商不能用于聊天、模型检测或拉取模型。
- 只要存在模型，默认模型就必须有效（保存、读取旧文件、同步合并结果都按此修复）；没有任何模型时默认模型为空。
- 设置页的「检测模型连通性 / 检测多模态」按钮针对当前表单里选中的默认模型，不新增逐模型检测按钮。
- 拉取模型使用该供应商卡片当前表单值，不写盘、不创建会话；勾选加入的模型也只是页面草稿，点「保存设置」才写入 `settings.json`（与现有设置页的保存方式一致）。

非目标：

- 不做供应商级附加请求参数、代理、超时或自定义请求头；不改 `provider_params` 旧字段。
- 不做模型重命名、拖拽排序、批量删除供应商；不做导入导出。
- 不把每轮所用模型写入消息或 `Turn`，不改历史渲染。
- 不给快捷小窗（翻译 / 搜索 / 解释 / 快捷聊天）加模型选择器。
- 不改 `thinking`、`max_tokens`、审批、工具等请求语义；不改 WebDAV 协议版本，不删旧扁平字段。
- 不在本轮自动提交、推送或发版（除非用户另行要求）。

## 2. 现状与约束

- `src/settings.rs:25-54`：`Settings` 目前只有扁平的 `endpoint`、`api_key`、`model`。`is_configured()`（`src/settings.rs:241`）要求 Key 与端点非空。`Settings.schema = 1`（`src/settings.rs:15`），`Settings::load_from` 在反序列化前只做 `upgrade_restore_units`（`src/settings.rs:220-255` 附近）。
- 请求侧：`src/chat.rs:601-613` 的 `chat_model(settings)` 直接读 `settings.endpoint / api_key / model`；`src/chat.rs:517`、`627`、`1730` 用 `is_configured()` 做闸门；`probe_model`（`src/chat.rs:1729`）同样吃一组扁平字段。除 `chat.rs` 外没有别处直接读这三个字段拼请求。
- 发起入口：`src/main.rs:1579-1790` 的 `start` 在开头取一份 `Settings` 克隆，随后用于审批门、`chat::run`、翻译方向等；`submit`（`src/main.rs:1979-2015`）在意图分类前也用一份 `Settings` 克隆。快捷功能与对话共用同一个 `start`。
- 配置闸门与文案：`src/main.rs:991` 的 `compose_hint`、`1580` 的 `start` 前置检查、`1982` 的 `submit` 意图分类分支、`2247` / `2600` 的空配置占位都调用 `Settings::is_configured()`。顶栏显示模型名来自 `App::model_name`（`src/main.rs:981`），通过 `full::refresh_model`（`src/full.rs:258-261`）调用页面 `window.setModel`（`src/design.rs:1700-1705`），页面里是 `<span class="model" id="model">`（`src/design.rs:137`）。
- 设置页：页面由 Rust 拼静态 HTML（`src/design.rs:2012-2255`），模型区当前是三个输入框（`src/design.rs:2074-2080`）；`SettingsPage` 字段在 `src/design.rs:2012-2030` 附近；`preferences::render` 构造它（`src/preferences.rs:202-229`），`edited` 把页面消息写回 `Settings`（`src/preferences.rs:318-348`），`save` 落盘并 `app.set_settings`（`src/preferences.rs:370-397`），`probe_job` 用 `edited(...,"model")` 得到的草稿做检测（`src/preferences.rs:399-447`）。页面脚本在 `SETTINGS_SCRIPT`（`src/design.rs:2236` 起），保存时收集 `[data-field]`；设置变化时 `preferences.apply_settings` 用 `window.applySettingsFields` 把未改动的字段同步到打开的页面（`src/preferences.rs:157-161`）。
- 会话：`vault::Session`（`src/vault.rs:278-310`）已有 `thinking: Option<bool>` 与 `tool_permission: Option<ToolPermission>`，`vault::SCHEMA = 6`（`src/vault.rs:25`），写入函数形如 `set_thinking / set_tool_permission`（`src/vault.rs:1263-1280`），新建入口 `create_with_state`（`src/vault.rs:743`）。会话元数据在同步里整份按 revision/设备裁决（`src/vault_sync.rs:194-212`），不是逐字段合并。
- 同步：设置以 `settings.json` 明文同步，Key 随设置同步是既定需求（`docs/WebDAV同步设计.md:5`）。`src/webdav.rs:585-700` 的三方合并对 JSON 对象递归、对数组和标量整体比较；`reapply_local`（`src/sync.rs:255` 附近）对对象递归重放同步期间的本机编辑，对数组取当前值。`src/sync.rs:221-250` 给冲突生成标签并隐藏敏感值，`api_key`/`tavily_api_key` 只在顶层路径被识别，对象/数组值统一显示「已设置（内容隐藏）」。设计文档明确要求「集合按稳定 ID 合并，删除需保留明确语义」（`docs/WebDAV同步设计.md:47`）。
- 因此，因为现有合并把数组当原子值，供应商或模型不能用数组放进同步的 `settings.json`，除非扩展合并算法。
- HTTP：项目已直接依赖 `reqwest 0.13.5`（`Cargo.toml:27`），其它模块按需自建 `Client::builder()`（如 `src/tavily.rs:49`）；`reqwest` 默认跟随系统代理，不能为了拉列表改成直连。
- 设置页界面测试与行为测试都在 `src/design.rs` 的测试模块；有需要 WebView2 的 `#[ignore]` 测试在 `src/main.rs:2914`、`2973` 起。

## 3. 方案选择（已定）

1. **按稳定 ID 存供应商和模型，沿用现有对象三方合并（采用）**：`providers` 与每个供应商下的 `models` 在 JSON 中是按 ID 作键的对象；`default_model` 存成两元素数组，让现有合并把它当原子引用。现有递归合并天然得到逐供应商、逐模型、逐字段合并和删除语义，`reapply_local` 也无需特判；代价是 JSON 不再是直观数组，冲突 UI 需要补可读标签和敏感值识别。
2. 数组 + 扩展合并算法识别集合：settings.json 更直观，但要改合并、冲突展示、本机重放三处核心逻辑，风险大，收益只是可读性。
3. 数组整表原子合并：最省事，但两台设备各自修改不同供应商或不同模型也会整表冲突，不符合 `docs/WebDAV同步设计.md` 的目标，不采用。

## 4. 数据模型、迁移与解析

### 4.1 类型与 JSON 形状

全部放在 `src/settings.rs`（模型拉取的网络部分另起 `src/models.rs`，见第 5 节）。

```rust
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProviderModel {
    /// 模型 ID，原样透传给网关；同一供应商内唯一。
    pub id: String,
    pub added_at: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Provider {
    pub id: String,
    pub name: String,
    pub endpoint: String, // 网关根地址，原样保留用户输入（仅去首尾空白）
    pub api_key: String,
    pub created_at: u64,
    /// 内存里按 added_at 排序；JSON 里编码成以模型 ID 为键的对象。
    pub models: Vec<ProviderModel>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModelRef {
    pub provider_id: String,
    pub model_id: String,
}
```

`Settings` 新增：

```rust
/// JSON 里是以供应商 ID 为键的对象；内存里是按 created_at 排序的列表。
/// 用 serde with 在 Map<id, value> 与 Vec 之间转换，值里保留 id 字段便于查找。
pub providers: Vec<Provider>,
/// 默认模型；存在模型时必为有效引用，没有模型时为 None。
pub default_model: Option<ModelRef>,
// 旧字段保留：endpoint / api_key / model 作为默认模型的兼容镜像。
```

JSON 示意：

```json
{
  "schema": 1,
  "providers": {
    "p-19b5c3a2f10-1": {
      "id": "p-19b5c3a2f10-1",
      "name": "commandcode",
      "endpoint": "https://api.commandcode.ai/provider/v1",
      "api_key": "…",
      "created_at": 1798200000000,
      "models": {
        "deepseek/deepseek-v4.1-flash": {
          "id": "deepseek/deepseek-v4.1-flash",
          "added_at": 1798200000001
        }
      }
    }
  },
  "default_model": ["p-19b5c3a2f10-1", "deepseek/deepseek-v4.1-flash"],
  "endpoint": "https://api.commandcode.ai/provider/v1",
  "api_key": "…",
  "model": "deepseek/deepseek-v4.1-flash"
}
```

注意：

- 序列化时 `models` 与 `providers` 转成对象；反序列化接受对象，如果旧文件没有 `providers` 键则走迁移（4.3），如果存在但不是对象则视为损坏文件报错（沿用 `load_from` 的格式错误路径），不静默丢配置。
- `default_model` 在 JSON 里编码为两元素数组 `[provider_id, model_id]`（Rust 仍是 `ModelRef` 结构，用 serde with 转换）。现有合并把数组当原子值，所以两台设备同时改默认模型会产生一项可辨识冲突，而不会把一方的 `provider_id` 与另一方的 `model_id` 拼成一个双方都没选过的组合；`reapply_local` 也按原子当前值处理。
- 模型 ID 里允许 `/`、`~`、`:` 等字符；JSON 对象键没有限制，同步里 JSON Pointer 的转义由现有 `Merge` 处理（`src/webdav.rs` 的 `pointer` 构造已做 `~`/`/` 转义）。
- 供应商排序：`created_at` 升序，再按 `id`；模型排序：`added_at` 升序，再按 `id`。新加的时间用 `vault::now_millis()` 同类的毫秒时间戳；同毫秒时用进程内计数器或 `added_at` 相同再按 id，保持稳定即可。
- 供应商 ID 采用 `p-<毫秒十六进制>-<进程内序号>` 形式（参考 `chat::fresh_session_id`），不需要新依赖；同一设备生成唯一，不同设备几乎不可能碰撞。同步冲突产生重复 ID 时按后者丢弃/规范化（见 4.4）。
- 内存中模型查找用线性扫描足够（个人配置规模通常几十个）；不引入外部索引依赖。

### 4.2 旧字段镜像

`endpoint` / `api_key` / `model` 继续存在并同步，作用是让旧版本（只认这三个字段）还能用：

- 每次保存或规范化后，`refresh_legacy_mirror()` 把这三个字段设为默认模型所指供应商的 `endpoint` / `api_key` 与默认模型 ID；没有默认模型时三者都为空字符串。
- 新代码运行时以 `providers` + `default_model` 为准，不拿镜像当请求配置（镜像可能因旧版本同步而滞后）。只有 `providers` 缺失的旧文件才从镜像迁移。
- 同步合并时只要任一侧（本机或远端）有 `providers`，这三个镜像字段就不单独参与三方合并与冲突：先合并 `providers` / `default_model`，由规范化按有效默认模型重算镜像，同一份重算结果既作为本机有效值也作为上传到远端的内容。旧版本把镜像改掉、新版同步进来时不会改变有效配置，远端镜像也会立刻被刷回。只有两侧都没有 `providers` 的纯旧数据才按原来的标量规则合并。这是有意的单向兼容，写入 `docs/WebDAV同步设计.md`。
- `Settings.schema` 保持 `1`，`webdav::DOCUMENT_SCHEMA` 保持 `1`：`src/webdav.rs:490` 会在 `settings.schema > SCHEMA` 时拒绝合并，旧版本读到 schema 2 会停工。新增字段只增不改，旧版本的反序列化忽略未知键即可。

### 4.3 旧配置迁移

在 `Settings::load_from` 反序列化前对 JSON 做迁移（与 `upgrade_restore_units` 同层）：

- 仅当对象里**没有** `providers` 键时迁移：用旧 `endpoint` / `api_key` / `model`（缺键时用默认值）生成一个供应商：
  - `id = "default"`、`created_at = 0`（固定 ID 与固定时间戳，保证两台设备各自从同一份旧配置迁移后同步不会在 ID 或 `created_at` 字段上判成冲突，排序也一致）；
  - `name = "默认供应商"`；
  - `models` 里放入旧 `model`（非空时），`added_at = 0`；
  - `default_model = { provider_id: "default", model_id: 旧 model }`（model 为空则 `None`）；
  - 删除 JSON 里的 `providers` 空缺后由 Rust 结构填入，其余旧字段原样保留作镜像。
- `providers` 键存在但为空对象 `{}`（用户在设置页删光了所有供应商）时**不**从旧字段复活；旧字段此时应为空镜像。
- 若旧 `endpoint` / `model` 为空串，也照常生成供应商/模型并指向它，让界面能显示出来让用户修；是否可用由解析阶段判断。

### 4.4 规范化与修复（每次读取、保存、同步合并后都执行）

新增 `Settings::normalize()`，规则按顺序：

1. 去掉首尾空白的 provider id/name/endpoint/api_key 与 model id；丢弃 id 为空的模型，丢弃 id 为空的供应商（正常 UI 不会产生；手改文件/坏同步数据兜底）。
2. 同一供应商内重复模型 ID 去重（保留最早 `added_at` 的）；`added_at` 相同按 id 稳定排序。供应商 ID 重复时保留先出现（按 created_at 排序后）的一个。
3. 供应商 `name` 为空时填 `"未命名供应商"`；`endpoint` 为空保持为空，非空但格式不对的也保留（读取旧文件/坏同步数据时不在规范化里删配置），由可用性检查按不可用处理并点名供应商；从设置页保存时非空端点必须先通过 http(s) 校验（见 6.2）。
4. `default_model`：若指向的供应商与模型都存在则保留；否则按 provider 顺序、provider 内模型顺序取第一个存在的模型；一个模型都没有则设为 `None`。
5. 刷新旧字段镜像。

规范化不主动丢弃“有名字没 Key”“有端点没模型”的供应商——它们允许存在，只是不可用；设置页要显示出来让用户补全或删除。

### 4.5 可用性检查与解析

```rust
pub struct ResolvedModel {
    pub selection: ModelRef,
    pub provider_name: String,
    pub endpoint: String,
    pub api_key: String,
    pub model: String,
}

pub enum ResolveError {
    /// 会话指定/待用的模型已不存在或所属供应商已删除。
    PinnedGone,
    /// 没有默认模型（没有任何模型）。
    NoDefault,
    /// 目标是存在的，但所属供应商不可用（缺端点或 Key）。
    Unusable(String),
}

impl Settings {
    /// pinned 为 None 时看默认模型；Some 时要求该模型存在且所属供应商可用。
    pub fn resolve_model(&self, pinned: Option<&ModelRef>) -> Result<ResolvedModel, ResolveError>;
    /// 旧闸门语义：默认模型解析成功且供应商可用。
    pub fn is_configured(&self) -> bool;
}
```

- 判定供应商可用 = `endpoint` 非空、以 `http://` 或 `https://` 开头且 `api_key` 非空（trim 后）。端点格式在设置页保存、模型拉取、检测和发送时按此口径检查；从文件或同步读到的非法端点按「不可用」处理并报具体错误。
- `pinned` 指向不存在的模型/供应商 → `PinnedGone`；调用方（会话打开、发送前）把会话的 `model` 清掉并保存，然后改用 `resolve_model(None)`；默认也不可用则报 `NoDefault` 或 `Unusable`。`Unusable` 的错误文案点名供应商，例如：`供应商「commandcode」还没有填写 API Key。` / `供应商「x」的 API 端点是空的或格式不对。`。`NoDefault` 文案：`还没有可用的默认模型：请到设置里添加供应商、获取模型并选择默认模型。`
- 请求边界把解析结果写回一份 `Settings` 克隆：`settings.endpoint = resolved.endpoint; settings.api_key = resolved.api_key; settings.model = resolved.model;`，其它字段（language、tavily_api_key、session_id、max_tokens 等）保持不变。`src/chat.rs` 的 `chat_model`、`probe_model`、审批、搜索重排、查询改写等就都自然拿到正确的一组。
- 错误文案更新：`src/main.rs:991` 的输入框提示改为 `还没有可用的默认模型，点左下角「设置」添加供应商并选择默认模型。`；`src/chat.rs:519` 的 `is_configured()` 失败文案从「settings.json 里的 api_key 是空的」改为上面的 `NoDefault` 口径（该分支只在被绕过闸门调用时出现）。快捷窗口占位（`src/main.rs:2247`、`2600`）继续用 `is_configured()`，文案改为「请从托盘打开设置，配置供应商、模型和默认模型。」。

### 4.6 会话里的模型选择

- `vault::Session` 新增：

  ```rust
  /// 本会话固定的模型；None 表示跟随默认模型。
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub model: Option<ModelRef>,
  ```

- `ModelRef` 定义在 `settings.rs`，`vault.rs` 引用它；`Session` 的 `PartialEq` 补上该字段；`vault::SCHEMA` 由 6 升到 7（同以前加 `thinking`/`tool_permission` 的先例）。旧会话反序列化得到 `None`，按「跟随默认」处理。
- `Vault` 新增 `pub fn set_model(&mut self, id: &str, model: Option<&ModelRef>, at: u64) -> Result<()>`，写法同 `set_thinking`：load → 改字段 → `save_meta_locked`（revision 自增，同步走现有整份会话同步）。
- `create_with_state` 增加参数或紧接创建后调用 `set_model`，在创建新会话时把窗口待用选择写入（没有选择则 `None`）；`begin_with_state` 恢复旧会话时不覆盖旧会话自己的 `model`（与 `thinking` 相同）。
- 会话里存的是 provider id + model id，不存模型显示名；模型改名/供应商改名不影响。指向已删除目标的会话由打开/发送路径清空（见 4.5）。

## 5. 模型列表拉取

新增 `src/models.rs`（无 UI 依赖，便于单元测试）：

```rust
pub fn models_url(endpoint: &str) -> Result<String, String>; // 去尾斜杠 + "/models"
pub fn parse_models(bytes: &[u8]) -> Result<Vec<String>, String>; // 解析 {"data":[{"id":"..."}]}
pub fn fetch_models(endpoint: &str, api_key: &str) -> Result<Vec<String>, String>; // 同步阻塞，内部建 tokio 运行时或 ureq-free 的 async
```

（具体函数签名在计划阶段按 `reqwest` 的异步/同步选择落地；行为约束如下。）

- 请求：`GET {endpoint.trim_end_matches('/')}/models`；`Authorization: Bearer {api_key.trim()}`；`Accept: application/json`。Key 为空时立即返回 `请先填写 API Key。`，不发请求。
- 客户端：`reqwest::Client::builder()` + 合理超时（连接/总超时合计不超过 20 秒），跟随系统代理（不调用 `no_proxy`，不自己读代理环境变量另开直连）；与 `src/tavily.rs` 的客户端风格一致。
- 成功：HTTP 2xx 且 JSON 为 `{"data":[{"id":"..."}]}`。取 `data` 数组中每个对象字符串 `id`，trim 后非空；按返回顺序去重（保留第一次出现）。其它形状（缺 `data`、`data` 不是数组、没有可用 id）→ `模型列表返回格式不对：需要 OpenAI 兼容的 {"data":[{"id":"..."}]}。`（可以把首段响应片段截断到 200 字符附后，但绝不包含 Key）。
- 空列表 → `这个供应商返回了空的模型列表。`
- 非 2xx：`获取模型列表失败（HTTP {status}）` + 截断后的响应正文（去换行，≤200 字符）；401/403 额外提示检查 API Key；404 额外提示端点应填网关根地址（通常以 `/v1` 结束），不要填到 `/chat/completions`。网络错误/超时：`无法连接供应商：…` / `获取模型列表超时。`
- 不打印、不诊断输出 Key；错误文本不回显 Key。
- 返回的模型不自动加入；由页面勾选后加入。已在供应商里的模型在候选列表里显示为已添加禁用，不参与全选/反选。

## 6. 设置页（模型与搜索）

### 6.1 布局

`SettingsPage` 不再传三个扁平字符串；改成传一份可序列化给页面的视图（或直接传 `&Settings` 后由 `design::settings_page` 取所需字段）：

```rust
pub struct SettingsPage<'a> {
    pub providers: &'a [Provider],       // 或序列化好的 JSON 字符串
    pub default_model: Option<&'a ModelRef>,
    // 其余字段不变（language/source_language/.../tavily_api_key/webdav_state/update_state/status）
}
```

「模型与搜索」页从上到下：

1. **默认模型**（`<select id="default-model">`）：所有供应商的所有模型汇总成一个列表，按供应商分组（`<optgroup label="供应商名">`）或每项文案 `模型名 · 供应商名`；无模型时禁用并显示「还没有模型，请先在下方添加供应商并获取模型。」；重名供应商时选项文案追加 `（host）` 以区分。
2. 原来的「检测模型连通性」「检测多模态（图片）」两个按钮放在默认模型下方（`data-probe="model"` / `"vision"`）；它们检测当前表单选择的默认模型。
3. **供应商卡片列表**（每张卡片 `data-provider-id`）：
   - 头部：可编辑的供应商名称输入、删除按钮（`data-action="provider-delete"`）。
   - 字段：API 端点（`type=url`，placeholder `https://api.example.com/v1`）、API Key（`type=password` + 本卡片「显示/隐藏」按钮）。
   - 「获取模型」按钮（`data-action="provider-fetch"`）；请求中禁用并显示「正在获取模型…」；下方状态行显示成功条数或错误。
   - 拉取结果区（`data-fetch-result`）：候选模型复选列表（已添加的禁用并标「已添加」），三个按钮「全选」「反选」「添加所选（n）」和「取消」。全选/反选只作用于可添加候选；未勾选任何项时「添加所选」禁用。添加后候选区关闭，模型追加到该卡片的已添加列表。
   - 已添加模型列表：每行模型 ID + 删除按钮（`data-action="model-delete"`）。删除默认模型所在行后按第 6.3 节规则自动改默认。
   - 卡片底部：该供应商尚无模型时提示「还没有模型，点「获取模型」选择。」。
4. 「添加供应商」按钮（`data-action="provider-add"`）：在列表末尾追加一张空卡片（名称、端点、Key 为空）；新卡片不预填任何内容，不自动发请求、不写盘。卡片出现后不自动聚焦（避免无谓抢焦点），用户可点进去输入。
5. 下面是原来的「联网搜索」Tavily 区块与底部「保存设置」按钮（未改）。

交互使用现有 `settings-section` / `field` / `btn` / `status` 样式类；新增少量 `assets/ui.css` 规则（卡片边框、候选列表最大高度与滚动、模型行两端布局、错误色、移动宽度折行）。所有动态插入的供应商名、端点、模型 ID、错误文本都用 `textContent` 或先转义，禁止把未转义字符串拼进 innerHTML。

### 6.2 页面状态、保存与校验

- `settings_page` 在页面里嵌入一个 `<script type="application/json" id="providers-initial">{json}</script>`，内容是 `{providers: [...], default_model: ...}` 的初始快照（与 HTML 中卡片由同一份数据生成；或完全由 JS 根据这份 JSON 渲染卡片，二选一在计划阶段定，但页面首屏必须已经有完整内容，不依赖脚本才能看到）。`<` / `>` 在嵌入 JSON 时转成 `\u003c` / `\u003e`（沿用 WebDAV 初始状态的做法）。
- JS 维护草稿：`providers` 数组（含 id、name、endpoint、api_key、created_at、models 数组）与 `default_model`。卡片操作只改草稿并重画对应区域；不改 Rust 内存、不写盘。
- 「保存设置」在 `page === 'model'` 时不再走旧的 `[data-field]` 收集，改为发送：

  ```json
  {"kind":"save","page":"model",
   "providers":[{"id":"p-…","name":"…","endpoint":"…","api_key":"…","created_at":…,"models":[{"id":"…","added_at":…}]}],
   "default_model":{"provider_id":"…","model_id":"…"},
   "tavily_api_key":"…"}
  ```

  其它页的保存路径不变。
- Rust `preferences::edited(app, "model", message)` 解析上述 JSON（页面没带的字段沿用已存值，兼容旧 payload）；校验并报错（错误写入设置页状态栏，不落盘、不改内存）：
  - 每个供应商名称去空白后非空；端点允许为空，非空时必须以 `http://` 或 `https://` 开头；模型 ID 去空白后非空且同一供应商内不重复；`default_model`（若给）必须指向存在的供应商与模型；若存在模型而 `default_model` 缺失，则自动选第一个（或报错，UI 永远会带，后端以规范化兜底为自动选第一个）。允许保存填了一半的供应商卡片，这样添加卡片后可以先保存、稍后再补端点或 Key，也不会挡住同页其它字段的保存。
  - 供应商 ID 缺失/重复时拒绝（页面草稿应已带生成 ID；对新建卡片由 JS 生成 ID 或提交临时标记由 Rust 生成——计划阶段定一种，保证同一份草稿重复点保存不会每次生成新 ID）。推荐 JS 新建卡片时生成临时 `id`（`p-…` 同格式），Rust 只校验唯一性。
  - 允许 API Key 为空、允许供应商无模型、允许模型 `id` 含任意非空字符；不允许整个 `providers` 字段缺失（兼容旧单字段 payload：视作不修改模型配置，仅保存 Tavily，用于极端兼容，可省）。
  - 通过后写 `Settings`，`normalize()`、刷新镜像、落盘、`app.set_settings`。保存成功状态「设置已保存。」；`set_settings` 会顺带刷新完整窗口的模型下拉和配置提示。
- 页面自己生成保存 payload 时只从 `[data-field=tavily_api_key]` 取原有字段；其它页面仍走原逻辑。
- 设置页未保存的草稿在关闭/重开设置窗口后丢失（现有页面的行为一致）；页面没有「未保存」强提醒。

### 6.3 默认模型与删除规则（页面草稿与后端规范化共用同一规则）

- 添加候选模型并确认后：若当前没有默认模型，自动选刚加入的第一个模型为默认。
- 删除模型：若删的是默认模型，按「供应商顺序 → 供应商内模型顺序」取第一个剩余模型作为默认；没有剩余模型则默认置空并显示提示。
- 删除供应商：二次确认（卡片内确认或 `<dialog>`；确认文案写明会一并删除其 N 个模型，若是默认模型所在供应商会改选默认）。确认后移除该供应商与其模型，再按上一条重选默认。
- 修改供应商名称/端点/Key 不影响其模型与默认引用；把 Key 清空后该供应商仍在列表里，但不可用于聊天/检测/拉取。
- 添加模型时去重：候选里已有或已添加的模型不会被重复加入。
- 供应商端点与 Key 可以暂时留空并保存；清空端点或 Key 不会删除其模型，只让它暂时不可用（发送/拉取/检测时点名报错）。

### 6.4 检测按钮

- 两个检测按钮把当前完整草稿（providers、default_model、tavily_api_key）发给 Rust（`kind: "probe"`，`probe: "model" | "vision"`）；`preferences::probe_job` 用草稿构造 `Settings` 并 `normalize()`，按表单当前默认模型 `resolve_model(None)` 得到 `ResolvedModel`；失败（无默认、Key 空等）直接把错误作为检测结果返回；成功则用该组字段调用现有 `chat::probe_model`。不写盘、不建会话、不改历史。
- 检测与保存共用同一套校验，但检测不要求所有供应商都合法（只要求默认模型可用）；保存要求所有供应商字段合法。`edited` 的校验逻辑与检测的宽松入口分开，避免用户填了第二个供应商一半时无法检测默认模型。

### 6.5 页面打开期间发生同步

- `preferences.apply_settings` 在 `app.set_settings` 时被调用（包括保存和 WebDAV 同步应用）。除了现有的 `applySettingsFields`（更新其它页字段），新增 `window.applyProviderSettings?(payload)`：
  - 若模型页草稿从未被用户改动（与页面加载时的基线深比较相等），用新设置替换草稿并重画卡片与默认下拉，同时更新基线；
  - 若草稿有未保存改动，则不覆盖草稿文本；更新基线为新值（这样草稿仍被识别为「有未保存改动」），并把设置页状态提示改为「设置已在后台更新；当前页有未保存修改，保存将以当前页为准。」（非错误色）。避免同步在用户正在编辑时把输入框冲掉。
- 同步把默认模型指向已删除对象时，新设置已在 Rust 侧 `normalize()` 修复；页面在无草稿改动时会重画看到修复后的值。

## 7. 完整窗口模型下拉与请求路由

### 7.1 页面

- `src/design.rs:137` 的 `<span class="model" id="model">` 替换为 `<select class="model-select" id="model-select" aria-label="本会话模型" title="…"></select>`（可保留隐藏的 fallback 提示 span；样式沿用 `select.css` 的 select 外观，宽度有上限 + 文本截断）。`ChatPage.model` 字符串字段改为模型视图数据或由 `window.setModelState` 在页面就绪后填充；首屏 HTML 仍应尽量内联当前选项，避免闪烁（计划阶段定）。
- 页面脚本新增 `window.setModelState(payload)`：

  ```json
  {"models":[{"provider_id":"p-…","provider_name":"…","model_id":"…","label":"供应商 · 模型"}],
   "selected":{"provider_id":"p-…","model_id":"…"},
   "pinned":true,
   "fallback":false,
   "hint":""}
  ```

  以 `<optgroup>` 按供应商分组，选项文案为模型 ID（重名供应商时前置 host 或后缀区分）；`selected` 选中对应项；没有模型时显示禁用的占位项「未配置模型」并禁用下拉；`fallback` 为 true 时给下拉加提示 title/aria-description「本会话所选模型已被删除，当前使用默认模型。」。
- 下拉 `change` 事件 post `{kind:"model", provider_id, model_id}`。`setRunning(true)` 时禁用下拉（同思考/审批的生成中锁定），false 时按是否可用恢复；不把选择变化写进消息文本或历史。
- 旧 `window.setModel(text)` 与调用点（`full::refresh_model`、`full::mount`）一并替换；`src/design.rs` 中 `setModel` 相关测试改写为 `setModelState` 测试。

### 7.2 状态与持久化

- `App` 增加待用模型：`model_pending: RefCell<HashMap<&'static str, Option<ModelRef>>>` 或等价结构；仅供完整窗口在「还没有会话」的新建页上先选模型。`new_session`（`src/full.rs:274`）清掉 full 的 pending；打开已有会话不读 pending。
- `full.rs` 收到 `{kind:"model"}`：与 `thinking` 同样流程：
  1. 校验当前模型存在于设置（否则忽略并重画正确状态）；
  2. 若有会话且该会话的 run 正在生成（`self.live` 且 binding 指向它）→ 拒绝（同审批方式「一轮开始后不可改」的后端闸门）；不写盘、不改脚本；
  3. 有会话：`vault.set_model(&id, Some(&choice), now)`；成功则更新 `full.session.model`；失败（磁盘错误）保持原状并通过 full::notice 提示；
  4. 没有会话：把 `Some(Some(choice))` 写入 pending；不创建空会话；
  5. 用当前设置重发 `window.setModelState`（`pinned:true`，选中 choice）。
- 打开/切换会话（`full::draw_session`、`full::open_at`）读取会话的 `model`（或新建页的 pending），先按 4.5 处理失效引用（清空并保存），再构建选项与选中项。快捷窗口不使用此字段。
- 新建会话第一次发送时：`start` 在 `record_session` 创建会话时把 pending 写入 `session.model`（若 pending 为 None 则 None），随后清除 pending；恢复槽命中旧会话时不覆盖旧会话的 `model`。

### 7.3 发送时解析与调用链

`start`（`src/main.rs:1579`）：

- 读取原始 `Settings`；把 `is_configured()` 前置闸门改成根据本次会话选择解析：若已有会话（`existing`）先加载看 `session.model`；新建会话用 pending；快捷/完整无会话则为 `None`。
- 调 `resolve_model(selection)`：
  - `PinnedGone`：清掉该会话的 `session.model`（有会话则 `vault.set_model(id, None)` 并更新内存/页面），再用 `None` 解析；
  - `NoDefault` / `Unusable(msg)`：走现有 `finish_error(view, action, msg)` 路径，不建 run、不发请求；
  - 成功：得到 `ResolvedModel`，克隆一份 `Settings` 并把 `endpoint/api_key/model` 覆盖为解析结果；后续 `ApprovalGate`、`chat::run`、`direction` 等全部改用这份有效 `Settings`。`session_id` 照旧赋值。
- 因为解析在会话加载之后、发起线程之前完成，正在进行中的一轮始终使用它开始时的快照；期间在设置页删除/修改模型不影响该轮（只影响下一轮）。

`submit`（`src/main.rs:1979`）意图分类：

- 同样先按当前窗口的会话/待用选择解析模型；解析成功才进入 `fast_path` / `classify_intent`，并且 `classify_intent` 用这份已解析的 `Settings`（而不是可能未配置默认模型的原始设置）；解析失败直接走普通 `start`，由 `start` 给出具体错误信息（保持「没有配置时照旧提示」的行为）。
- 意图分类的短请求因此与对话使用同一个供应商的 Key。

快捷功能 / 小窗 / 结果窗 / 设置页检测：

- 所有非 `full` 视图的 `start` 都用 `resolve_model(None)`（默认模型）；`is_configured()` 仍然表示「默认模型可用」，`compose_hint`、配置占位、`submit` 的无会话分支等继续用它。
- `probe_model` 由设置页草稿解析后的 `Settings` 驱动（见 6.4），不改 `chat.rs` 的请求逻辑。
- `src/chat.rs` 内部不需要知道多供应商；只更新 `is_configured` 失败文案（4.5）。

显示：

- `App::model_name` 不再被用于拼请求；`full::refresh_model` 改为读取 `settings`、当前会话/待用选择，构造 7.1 的 payload；`set_settings`（`src/main.rs:850`）本来就会调用它，所以设置保存或同步后下拉选项立即更新；正在生成中的窗口 `setRunning(true)` 会继续禁用下拉。
- 完整窗口的 `ChatPage` 顶栏模型文本（`src/full.rs:421-431` 的 mount 路径）改为模型状态；页面首次导航完成前攒的脚本按 `scripts_ready` 顺序补发，和现有 thinking/permission 的机制一致。
- 若当前会话 pinned 的模型有效但设置里默认模型已变，仍显示 pinned；新会话/未 pinned 会话显示新默认。

## 8. WebDAV 同步、冲突与兼容

- `providers`、`providers/<pid>/models` 都是对象，现有 `Merge::value` 递归进入对象；供应商的 name/endpoint/api_key、模型的 added_at 等标量字段按现有规则三方合并。新增/删除供应商或模型就是对象键的增加/删除：一侧删除、另一侧未改 → 删除生效；另一侧修改同一对象 → 在冲突列表里出现（与现有字段冲突同一机制）。删除决定在下一次同步继续生效（基线仍记录被删键，远端保留旧值时仍判本地删除）。
- `default_model` 在 JSON 里是两元素数组，按现有规则整体三方合并，双方同时改成不同模型时产生冲突。`providers` / `default_model` 合并并规范化后，再按 4.2 重算旧字段镜像；远端文档与本机有效值使用同一份重算结果，不会上传未规范化或镜像不一致的文档。
- `reapply_local`（`src/sync.rs`）对对象递归，已自动覆盖新结构；需要补测试证明同步期间编辑供应商/模型能保留。
- `field_label`（`src/sync.rs:221`）：为 `/providers`、`/providers/<id>`、`/providers/<id>/name|endpoint|api_key`、`/providers/<id>/models`、`/providers/<id>/models/<mid>`、`/default_model` 提供中文标签（如「模型供应商」「供应商名称」「供应商 API Key」「供应商的模型」「默认模型」），未知子路径回退原 path；JSON Pointer 里的 `~1`/`~0` 在展示时需要解码成 `/`/`~` 便于读。
- `display_value`（`src/sync.rs:236` 附近）：任何以 `/api_key` 结尾的路径都按密钥隐藏（现在只认顶层 `/api_key`），供应商对象内其它值仍按对象隐藏；数组/对象分支保持「已设置（内容隐藏）」。冲突 UI 不出现明文 Key。
- 旧版本兼容：旧客户端读写 `settings.json` 时只动扁平字段；镜像规则见 4.2。旧客户端遇到 `providers` 未知键会忽略，`schema` 仍为 1，所以不会触发「更高版本停止同步」。新客户端遇到没有 `providers` 的旧设置会迁移（4.3）。双端同时迁移得到同一个固定 id `default` 与 `created_at = 0`，不会冲突。旧客户端在同步里改镜像字段时，新客户端忽略其对有效配置的影响，并按 4.2 在同一次同步里把镜像重算回来。
- `docs/WebDAV同步设计.md` 需要更新：新增字段形状、按 ID 合并的示例、镜像与旧版本兼容说明、冲突标签/密钥遮蔽；保持原协议版本与安全取舍说明。
- 设置页打开期间的同步刷新见 6.5。

## 9. 边界情况与失败路径清单

数据/迁移/同步：

1. 旧 `settings.json` 没有 `providers`；有/无 api_key；model 为空串；有未知未来字段 → 迁移成一个 `default` 供应商，未知字段保留，不丢键。
2. `providers` 存在且为空 `{}`（用户删光）→ 不从旧镜像复活；默认空；`is_configured()` false。
3. `providers` 键存在但不是对象/值形状不对 → `load_from` 返回格式错误，不静默覆盖用户文件。
4. 同步合并后 `default_model` 指向被删除/不存在的模型 → `normalize()` 改选第一个剩余模型或置空；页面的同步刷新看到修复值。
5. 两台设备各自添加不同供应商/不同模型 → 对象合并后都在；对同一供应商各加一个模型 → 都在；删除一个供应商而另一台修改它 → 冲突，保留双方候选，用户选择后按现有条件写规则生效；删除一个模型而另一台未改 → 删除生效且不复活。
6. 两台设备都从旧配置迁移 → 固定 id `default` 对齐；若一方已有 `providers` 另一方没有 → 无 `providers` 的一方迁移成 `default`，与已有列表合并（如与已有 `default` id 冲突，4.4 去重保先出现者）。
7. 同步冲突路径含模型 ID 的 `/`、`~` → 标签解码正确；Key 字段任何层级都不显示明文。
8. 同步期间用户正在设置页编辑（有未保存草稿）→ 6.5 不覆盖草稿；无草稿改动则随同步重画。
9. 旧版本客户端读到新文件仍按默认模型镜像工作；新客户端读到旧客户端改过的镜像不以镜像为准。
10. 设置 `schema` 保持 1；不触发旧版本「版本过高停止同步」。

解析/会话：

11. 没有供应商/没有模型 → 默认模型空；发送/检测/快捷功能给出「还没有可用的默认模型…」提示；输入框下方 hint 显示同一含义；快捷窗口显示占位提示。
12. 默认模型指向的供应商缺 Key 或端点为空白/非 http(s) → `Unusable` 文案点名供应商；不发送请求；设置页允许保存这种未完成状态（空白端点可保存，非空端点必须是 http(s)），提示在发送/拉取/检测时出现。
13. 一个供应商存在但零模型 → 允许；不出现在默认下拉的可选项里。
14. 会话 pin 的模型被删除或供应商被删除（本地删除或同步导致）→ 打开/发送时清空该会话的 pin 并写回，改用默认；若默认也不可用则报 `NoDefault`/`Unusable`；不崩溃、不把旧模型发给网关。
15. pin 的供应商存在但 Key 被清空 → 不静默改用默认，报 `Unusable` 点名供应商。
16. 会话新建页先选模型再发送 → pending 写入新会话；不选 → 跟随默认。新建会话/关闭窗口清 pending；后台生成中禁止切换（前后端都拦）；生成中修改设置里的默认模型或删模型不影响正在跑的当前轮（快照）。
17. 打开一个旧会话（`model=None`）→ 显示默认模型；若默认模型之后变更，该会话跟随新默认；若在旧会话主动选过模型 → pin 住，不随默认变。
18. 完整窗口与快捷窗口都指向同一会话？快捷窗口不会写 `model`；从快捷窗口切到完整窗口打开同一会话时按会话 `model`（可能为 None）显示，不读取其它窗口的 pending。
19. 保存/同步/刷新导致设置变化而窗口正在跑 → 下拉只读禁用，不改当前轮已解析的 Settings；下一轮或下一次打开才用新值。
20. 会话元数据同步：`model` 是新增可选字段，旧版本读新会话忽略该键、按默认模型；新版本读旧会话为 None。

设置页/拉取：

21. 点「添加供应商」多次 → 多张空卡片；名称空保存 → 明确校验错误，不落盘；重复名称允许，用 ID 区分；显示重名供应商时下拉附 host。
22. 新建卡片未保存就点「获取模型」：表单端点/Key 为空 → 提示；格式合法 → 用表单值请求，不写盘；在结果回来前改字段或删卡片 → 旧结果按请求令牌丢弃，不污染新卡片。
23. 同一卡片连点「获取模型」→ 请求中按钮禁用，只有一次在途；多个供应商可并行获取，各自状态互不影响；关闭设置窗口后结果到达 → 安全忽略（页面已不存在）；重开设置页 → 草稿为新加载设置，旧结果不应用。
24. 拉取返回 401/403/404/500/超时/断网/非 JSON/缺 data/空 data/重复 id/带空白 id/非字符串 id → 对应错误消息，不崩溃、不加入任何模型；不泄露 Key。
25. 拉取返回的模型全部已在供应商里 → 候选全为「已添加」禁用；全选/反选无可操作项；添加按钮禁用/不改变列表。
26. 勾选若干/全选/反选后切换选择再添加 → 只添加当前勾选、按 API 顺序、不重复；「取消」关闭候选区不添加。
27. 删除默认模型/默认模型所在供应商 → 自动选第一个剩余模型；删光 → 默认置空并提示；页面草稿与保存后结果一致。
28. 保存校验：非空端点不是 http(s)、模型 ID 为空、同一供应商重复模型、default 指向不存在对象、重复供应商 id → 报错，不落盘、不改内存，页面草稿保留；端点与 Key 留空可以通过保存（未完成状态）。
29. API Key 显示/隐藏按卡片独立切换；设置页重画后默认隐藏；页面转义所有用户输入（名称含 `<`、引号、模型 ID 含 HTML 片段不执行脚本）。
30. 模型数量很多（例如 200+）→ 候选区滚动、已添加列表可折叠/滚动，不撑破布局；长模型名截断并有 title。
31. 检测按钮：表单默认模型可用时用该模型测；无默认/缺 Key/端点坏 → 错误显示在检测状态行，不影响其它卡片；检测与保存互不写盘。
32. 其它页（翻译、外观、快捷键、同步、更新）的保存行为不变；Tavily Key 仍随本页保存。
33. 「设置已保存」后 full 窗口下拉/提示即时反映新模型；设置页自身状态与草稿保持，不因 `applySettingsFields` 重画丢失。

## 10. 测试与验收计划

单元测试（不联网）：

- `settings.rs`：旧 JSON 迁移（三种旧形态；迁移出的供应商 `created_at = 0`，两台设备迁移结果相等）、空 `providers` 不复活、规范化（空/重复 id、默认失效修复、镜像刷新）、`resolve_model` 的默认/pin/`PinnedGone`/`Unusable`/`NoDefault`、保存校验（空白端点允许、非空非法端点拒绝）、序列化 round-trip 形状（providers/models 是对象，`default_model` 是两元素数组）、旧镜像与旧字段兼容。
- `models.rs`：URL 拼接（尾斜杠/空白/非法端点）、解析成功/缺失 data/重复/空 id/非字符串/空列表、错误文本不含 key；用本地回环服务器（可 `#[ignore]` 或直接 TcpListener）验证 GET 路径、Authorization 头、状态码错误分支。
- `webdav.rs`：providers/models 对象合并的新增、删除、双方修改冲突；`default_model` 双方同时修改产生冲突、不出现拼接的第三个组合；旧镜像字段在有 `providers` 时由有效值重算且不单独冲突；`reapply_local` 同步期间编辑保留（默认模型按原子值）；schema 1 兼容。
- `sync.rs`：新路径标签、嵌套 `api_key` 遮蔽、JSON Pointer 解码显示。
- `vault.rs`：`model` 字段 round-trip、`set_model` 落盘与 revision、旧会话（无 model）加载为 None、SCHEMA 升级路径、同步/比较相关测试更新。
- `design.rs`：设置页 HTML 含供应商卡片/默认下拉/获取模型与添加按钮；聊天页含 `model-select`；脚本含 `setModelState`、`provider-fetch`、`provider-add`、`model-delete` 等分支；转义测试。
- `preferences.rs` / `main.rs` / `full.rs`（能在纯函数层测的逻辑）：保存校验失败/成功、默认模型删除改选、解析失败不落盘、下拉切换在有会话/无会话/生成中三态、快捷功能使用默认、完整会话使用 pin、意图分类使用解析后的 Settings。
- `chat.rs`：保留现有测试；新增/调整 `is_configured` 新语义相关测试（按原逻辑构造解析后的 Settings 的测试不受影响；若测试构造 Settings 默认值需改）。

集成测试（`#[ignore]`，本机执行）：

- 本地回环 OpenAI 兼容假网关：两 provider / 多模型，断言完整窗口选 pin 模型后请求发到对应端点/Key/模型；快捷功能发到默认模型；意图分类跟随会话 pin；删除 pin 后下一次发送回退默认。
- WebView2 页面测试：设置页渲染、添加/删除/拉取结果脚本（mock 结果）与保存 payload 结构，以及完整窗口 setModelState/切换交互（若现有测试脚手架方便；否则至少做一次手工实机验证并记录）。
- 手工验收（用户可在本机做，或由我启动开发构建后请用户操作）：真实或假网关下添加两个 provider、拉取并全选/反选添加、设默认、删除默认、完整窗口切换、快捷翻译、同步冲突与旧配置启动。遵守用户偏好：不擅自操控其鼠标键盘/占前台；需要界面验证时请用户操作或只跑无害的自动化测试。

回归：

- `cargo test --locked` 全量通过（报告 passed/failed/ignored 数）。
- 必要时运行已有 `--ignored` 回环与 WebView2 测试。
- `cargo build --release --locked` 成功（不自动发版、不提交；是否提交/发布等用户指示）。

## 11. 预计改动文件

- `src/settings.rs`：新类型、serde map 转换、迁移/规范化/镜像、`resolve_model`、`is_configured`、测试。
- `src/models.rs`（新增）：模型列表 URL、解析、拉取客户端与测试；`src/main.rs` 加 `mod models;`。
- `src/webdav.rs` / `src/sync.rs`：`providers`/`models` 键控对象与 `default_model` 原子合并测试；有 `providers` 时 `merge_document` 排除镜像字段 `endpoint`/`api_key`/`model` 并按有效配置重算写回；`write_back_effective` 在未解决冲突路径保留远端候选；`field_label` 新路径标签与 JSON Pointer 解码；任意层级 `/api_key` 遮蔽。
- `src/vault.rs`：`Session.model`、`vault::set_model`、`SCHEMA`、`create_with_state`/`PartialEq` 及相关测试。
- `src/design.rs`：`SettingsPage` 字段、模型区 HTML/脚本/状态机；`composer`/ChatPage 顶栏模型下拉与 `setModelState`；测试。
- `src/preferences.rs`：设置页数据装配、`edited`/`save`/`probe_job` 的模型页分支、拉取模型消息处理与结果回传（`window.onProviderModels` 或等效）、页面刷新接口。
- `src/full.rs`：`refresh_model` 改为模型状态、`{kind:"model"}` 处理、`new_session` 清 pending、会话打开时失效 pin 清理、mount 初始数据。
- `src/main.rs`：pending 模型、`start`/`submit` 的解析与错误处理、`model_name`/`compose_hint` 调整、设置页消息分发（如果拉取/保存的消息走 `preferences::handle` 则主要在 preferences）。
- `src/chat.rs`：仅错误文案与可能受 `is_configured` 影响的测试。
- `assets/ui.css`：供应商卡片/候选列表/模型行/下拉样式。
- `README.md`、`docs/WebDAV同步设计.md`、`docs/技术设计.md`（若其中描述单端点）、本设计文档状态更新。
- 不新增依赖（reqwest 已有）。

## 12. 计划阶段确定的实现细节

- 设置页供应商卡片由 JS 根据内联 `<script type="application/json" id="providers-initial">` 渲染（`&`/`<`/`>` 转义），Rust 只输出容器与初始数据；默认模型下拉由 Rust 首屏生成，草稿变化时由 JS 重建 options 并保留选中值。
- 拉取结果复用 `WM_APP`：`PROVIDERS_DONE = WM_APP + 7`；`Preferences` 持有 `page_token` 并随 `provider-models` 回传；JS 用 `pendingFetches` 序号与 `providerSnapshotMatches` 丢弃改字段、删卡片或页面刷新后到达的结果。
- `Settings` 的 `providers`/`models` map 转换用 `#[serde(with = "...")]` 小模块；`ModelRef` 定义在 `settings.rs`，`vault.rs` 直接引用（`vault` 已依赖 `settings`，无循环）；`Session.model` 与私有 `Meta.model` 同步持久化，会话 `SCHEMA` 升到 7。
- `ChatPage` 初始模型数据经 `model_state: String`（内联 JSON，`model_state_json` 转义）传入，`full::refresh_model` 生成并推送；模型下拉 `option.value` 用 `defaultOptions` 索引，change 事件映射回 `{provider_id, model_id}`；`#model-select` 位于 `.select-wrap` 内以复用自绘 select。
- 页面实现不拼 `innerHTML`，全部经 DOM API；`providerPayload()` 只序列化持久字段，运行时拉取状态不计入未保存判断；模型名过长截断并有 `title`。
