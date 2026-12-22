# 审批随对话走（输入框工具栏）设计

日期：2026-12-21
状态：已实施（2026-12-21 用户确认；2026-12-22 注）。
范围：把工具审批方式从全局设置移到会话；完整窗口 / 快捷聊天 / 划词小窗的输入框工具栏放一个紧凑下拉；两轮之间可改，一轮开始后不可改。不改审批语义、工具实现、自动审批的判断，不改其它会话字段。

## 1. 目标与用户口径

用户要求（2026-12-21）：「审批选项应该跟着对话走，而不是跟着设置走。每轮对话开始后，禁止更改审批类型。每轮对话的审批类型是这个对话开始时的审批类型。审批选项应该放在聊天框里。」

已澄清（2026-12-21）：

- 可以在两轮之间改，并从下一轮起生效（用户原话「可以在两轮之间改，并从下一轮起生效」）。
- 界面选方案 A：**输入框工具栏里的紧凑下拉**（放在「思考」按钮右侧），不是输入框下方的提示行，也不是点一下三档循环的按钮（用户 m13189「A. 输入框工具栏里的紧凑下拉（推荐）」）。

要做：

1. 会话（`Session`）保存自己的工具审批方式。新会话和没有记录该字段的旧会话都按「自动审批（Auto）」；不做旧全局设置向旧会话的迁移。
2. 完整窗口、快捷聊天、划词小窗的输入框工具栏（「思考」右侧）都放同一个原生下拉，三项：用户审批 / 自动审批 / 完全控制。打开、切换、新建会话时，下拉显示该会话的有效值。
3. 两轮之间选择即写入会话（新会话还没有落盘时先记在窗口的待用值里，发起时随建会话写入）；**下一轮开始时读取会话的有效值**，作为本轮审批门的快照。
4. 一轮开始后：界面禁用下拉，后台也拒绝修改（防止竞态或绕过）；已开始的那一轮始终用它开始时的快照，不受之后任何修改影响。
5. 设置页去掉「工具权限」选项，`Settings` 去掉 `tool_permission` 字段（旧 `settings.json` 里多出的键自然忽略，保存后消失）。
6. 测试、文档、release 构建与重启。

不做：

- 不改三种审批方式的语义（用户审批/自动审批/完全控制）、自动审批的模型判断、审批卡、取消/过期机制。
- 不做按工具、按目录的细粒度权限；不做「本会话总是允许」；不把每轮快照写进 `Turn`（历史里不展示审批方式）。
- 不改 `TurnMode`、意图路由、会话同步协议、Tauri 外壳、其它会话字段。

## 2. 现状（设计依据）

**审批方式现状（全局设置）**

- `src/settings.rs:21-32`：`pub enum ToolPermission { Ask, Auto, Full }`，`#[serde(rename_all = "kebab-case")]`，`Default = Auto`；`src/settings.rs:60` `Settings.tool_permission`；`src/settings.rs:83` 默认 `Auto`；测试在 `settings.rs:512-525`。
- `src/design.rs:937-956`：`SettingsPage.tool_permission` 与 `permission_options(current)`（值 `ask/auto/full`，文案 `用户审批/自动审批/完全控制`）；设置页模型卡片的「工具权限」字段在 `design.rs:987-1000`。
- `src/preferences.rs:218` 构造设置页；`preferences.rs:340-348` 把页面消息写回 `settings.tool_permission`。
- 发起时：`src/main.rs:1443-1446` `chat::ApprovalGate::new(sender.clone(), id, settings.tool_permission, decision_receiver, settings.clone(), text.to_owned(), context.clone())`。这里 `settings` 是每轮 `start` 开头重新读的，所以当前是「每轮读全局设置」——改了会从下一轮生效，但整个应用共用一份，且生成中也能从设置页改。
- 本轮其余地方不读 `settings.tool_permission`：`chat.rs` 只在 `ApprovalGate` 的 `mode` 字段（`chat.rs:652/661`）与 `ToolPermission::Full/Ask/Auto` 分支（`chat.rs:710-712`）使用。

**可类比的会话级「思考」**

- `src/vault.rs:252-281` `Session`：字段 `thinking: Option<bool>`（`vault.rs:273-275`，`#[serde(default, skip_serializing_if = "Option::is_none")]`）；`vault::SCHEMA = 5`（`vault.rs:27`）；`PartialEq for Session`（`vault.rs:283` 起）逐个字段比较。
- `vault::set_thinking(&mut self, id: &str, thinking: bool, at: u64)`（`vault.rs:1224-1231`）load → 改字段 → `save_meta_locked`。
- 新会话默认值：`vault::create_with_thinking(entry, title, at, Option<bool>)`（`vault.rs:706-733`）；`session::begin_with_thinking(vault, entry, text, run_id, at, restore_millis, default_thinking)`（`session.rs:49-70`）在恢复槽命中旧会话时**不覆盖**旧会话自己的值，只在新建时用窗口默认；`session::begin` 与若干测试调用旧函数。
- 待用值：`App.thinking_pending: RefCell<HashMap<&'static str, bool>>`；`pending_thinking` / `clear_pending_thinking`（`main.rs:1257-1264`）。清除点在 `start` 成功建/续会话后（`main.rs:1380-1382`）、面板 `new_conversation`（`main.rs:2284`）、完整窗 `new_session`（`full.rs:275`）、打开划词结果窗重置时（`main.rs:1164`）。
- 页面：`panel_html`（`main.rs:1224-1239`）有会话读会话、没有读待用值。完整窗 `open_at`（`full.rs:86-101`）新会话用待用值；`draw_session`（`full.rs:198-208`）从 session 读取并 `window.setThinking` + `set_running`；`new_session`（`full.rs:274-285`）清除待用值并设默认。
- `main.rs::set_thinking(view, on)`（`main.rs:1266-1292`）：有会话 id 就 `vault.set_thinking` 并更新 `full.session`，无则写 `thinking_pending`，最后 `apply_thinking_script`。
- JS：`design.rs` 的 `COMMON_SCRIPT` 中 `bindComposer()`（`design.rs:251` 起）里的 `update()`（`design.rs:265` 起）控制发送按钮等禁用；`window.setRunning(value)`（`design.rs:307` 起）切换停止/发送并调用 `update()`；`window.setThinking(on)`（`design.rs:457` 起）。点击分发 `CHAT_SCRIPT`（`design.rs:487`）与 `PANEL_SCRIPT`（`design.rs:799`）对 `thinking` 的处理；完整窗在 `full.rs:354-356` `Some("thinking") => app.set_thinking("full", …)`，面板在 `main.rs:2028-2030`。

**会话创建与时间线**

- `main.rs::start`（`main.rs:1321` 起）：先 `record_session` 建/续会话并 `begin_run`、写用户消息，随后 `loaded = load_session(id)`，补写 `Turn`、附件、构造上下文，再建审批门（`main.rs:1443`）并 `Live::start`，随后给视图发 `window.setRunning(true)`（面板 `main.rs:1489`，完整窗经 `render_session`→`draw_session`→`set_running`）。
- `record_session`（`main.rs:1876-1913`）：有 `existing` 走 `session::continue_with`；完整窗新会话 `create_with_thinking` + `continue_with`；面板新会话 `session::begin_with_thinking`（可能命中恢复槽旧会话）。
- `full.rs::set_running(app, running)`（`full.rs:260`）发 `window.setRunning`。`start` 中 `record_turn` 前 `loaded` 已是可读会话。

**界面与样式**

- 输入框由 `design.rs::composer(label, hint, thinking)`（`design.rs:179-201`）生成：左侧一组是附件图标按钮 + `thinking_button(thinking)`（`design.rs:166-173`，`<button class="btn line-btn thinking-btn" data-action="thinking" aria-pressed>`）；右侧是「停止」与发送。
- `design.rs::select(attributes, options)` 生成 `<span class="select-wrap"><select …>…</select>{chevron}</span>`；`assets/select.css` 给 `.select-wrap > select` 统一外观（默认 `min-block-size: 36px`、`padding: 7px 32px 7px 11px`、`font-size: 13px`、禁用态、focus-visible）。
- `assets/ui.css`：`.compose-actions`（`ui.css:1177` 起）是左右两组、`gap: 6px`；`.compose-actions .btn { min-height: 30px; font-size: 12px; }`；`.btn.thinking-btn`（`ui.css:312`）；面板宽度 `PANEL_SIZE = (468, 600)`（`design.rs:15`），小窗输入区宽 `min(calc(100% - 32px), 620px)`（`ui.css` 1335 附近），现有布局加一个约 90px 宽的下拉仍放得下（左侧：附件 32 + 思考约 54 + 下拉约 96 + 间距；右侧：停止约 48 + 发送 34）。
- 设置页的「工具权限」说明文案在 `design.rs:986`，随字段一起移除；三种审批方式的含义改由 `title` / README 文档承载。

## 3. 数据模型与存储

**枚举搬到 `vault.rs`**：`ToolPermission` 现在是会话数据，不再是设置。把 `src/settings.rs:21-32` 的定义（连同 `Default` 与 serde 属性、原测试）挪到 `src/vault.rs`；`chat.rs`、`design.rs`、`main.rs` 的导入改指 `vault::ToolPermission`；`settings.rs`、`preferences.rs` 不再引用它。新增：

```rust
impl ToolPermission {
    /// 页面消息与持久化共用的三个短名。
    pub fn slug(self) -> &'static str { /* "ask" | "auto" | "full" */ }
    pub fn parse(value: &str) -> Option<Self> { /* "ask" | "auto" | "full" → Some */ }
}
```

**Session 新字段**（`vault.rs` `Session`，紧挨 `thinking`）：

```rust
/// 本会话的工具审批方式；`None` 表示旧会话没记录过，按 Auto。
#[serde(default, skip_serializing_if = "Option::is_none")]
pub tool_permission: Option<ToolPermission>,
```

- `PartialEq for Session` 加上 `self.tool_permission == other.tool_permission`。
- **落盘镜像 `Meta`**（`vault.rs:307-340`）：`meta.json` 由私有 `Meta` 序列化/反序列化（`save_meta_locked`/`write_meta`，`vault.rs:1064-1075`）；`load`（`vault.rs:765-780`）与 `tail`（`vault.rs:901-924`）用 `meta.shell()` 拼回空壳会话。因此 `Meta` 也要加同款 `#[serde(default, skip_serializing_if = "Option::is_none")] tool_permission: Option<ToolPermission>`，并在 `Meta::of`（`vault.rs:342-366`）和 `Meta::shell`（`vault.rs:369-386`）里复制。只在 `Session` 上改，值会被 `Meta` 丢掉。
- `vault::SCHEMA` 由 5 升到 6（文件格式加了可选字段）。`#[serde(default)]` 让旧文件正常读为 `None`；索引按 schema 失配会重建一次（`vault.rs:1705` 等现有机制）。旧文件不自动回写；下一次 `save_meta_locked` 写出的会话带 `schema: 6`。
- **有效值**：`session.tool_permission.unwrap_or(ToolPermission::Auto)`。旧会话/未记录一律 Auto（与现有默认一致）。不把 Auto 回填成 `Some(Auto)`，除非用户在该会话里显式选过一次。

**读写 API**：

```rust
// vault.rs，对照 set_thinking
pub fn set_tool_permission(&mut self, id: &str, permission: ToolPermission, at: u64) -> Result<()> {
    // load（不存在 → NotFound）→ session.tool_permission = Some(permission) → save_meta_locked
}

// vault.rs：新会话一次写入两个默认值；旧的 create_with_thinking 保留为包装（tool_permission 传 None）
pub fn create_with_state(&mut self, entry: Entry, title: &str, at: u64,
    thinking: Option<bool>, tool_permission: Option<ToolPermission>) -> Result<Session>;

// session.rs：续到旧会话时不覆盖旧值；仅新建时用两个默认值（None → 不开思考 / Auto）
pub fn begin_with_state(vault: &mut Vault, entry: Entry, text: &str, run_id: &str, at: u64,
    restore_millis: u64, default_thinking: bool, default_permission: ToolPermission) -> Result<Session>;
```

- `create_with_thinking` 与 `begin_with_thinking` 的既有签名保持不变（委托给新函数），既有测试与 `session::begin` 不用改。
- `main.rs::record_session` 加参数 `default_permission: ToolPermission`：完整窗新会话走 `create_with_state(..., Some(default_thinking), Some(default_permission))`；面板新会话走 `begin_with_state(...)`；`existing` 路径仍走 `continue_with`，不改会话设置。
- 现有字面量夹具要补新字段：`Session { … }` 在 `vault.rs:2443`、`vault.rs:2565`、`full.rs:1166`、`main.rs:4295`；`SettingsPage { … }` 去 `tool_permission` 涉及 `design.rs:1511`、`design.rs:1658`、`design.rs:1706`、`main.rs:2773` 与 `preferences.rs:218` 的构造。`settings.rs` 中旧断言一并删。
- `save_meta_locked` 沿用现有逻辑（revision/updated_at/索引/同步队列）；同步按整份会话文件传播，字段随之同步。

## 4. 生效时机、待用值与守卫

**App 新增「待用值」**：`permission_pending: RefCell<HashMap<&'static str, ToolPermission>>`（按视图：`full` / `quick` / `result`），配套 `pending_permission(view) -> Option<ToolPermission>`、`clear_pending_permission(view)`。它只在**该视图还没有会话**（新对话）时使用；有会话时永远以会话字段为准。

清除点与 `thinking_pending` 相同（逐处补上 `clear_pending_permission`）：`start` 成功建/续会话后、面板 `new_conversation`、完整窗 `new_session`、打开划词结果窗重置（`main.rs:1164`）。另外两个「离开新对话草稿」的点也要清：`full::draw_session` 一进入就清 `full` 的待用值（无论会话加载成功还是走到「会话不见了」分支；缺失分支还要 `window.setPermission("auto")`、`set_running(false)`，避免旧待用值残留下一次新建）；`open_quick` 若恢复了会话（`session_id` 变成 `Some`）也清掉 `quick` 的待用值，没有恢复会话时保留待用值作为快捷窗新对话的初始选择。`full::open_at(None)` 与 `panel_html` 的初始值：有会话读会话有效值，没有读待用值，再没有就是 Auto。

**发起一轮（`main.rs::start`）**：

1. 在 `record_session` 调用处：`let default_permission = self.pending_permission(view).unwrap_or(ToolPermission::Auto);`，传给 `record_session`。新会话创建时即带 `Some(default_permission)`；续到的旧会话保留自己的值（`None` → Auto）。
2. `record_session` 之后 `let mut loaded = …;` 已拿到含新字段的会话。**在本轮起点取快照，读失败不能 fail-open**：`load_session` 把读错误吞成 `None`（`main.rs:1979-1981`），所以若 `session.is_some() && loaded.is_none()`（刚写盘的会话读不回来），不要猜 Auto：把本轮标 Failed（`mark_failed`）并 `finish_error(view, action, "无法读取会话，本轮未发送。")`，`return false`——不构造 Gate、不发 `setRunning`。只有确实读到会话才取其值，旧会话缺字段才是 Auto；面板没有持久化会话（`session == None`，仅面板的既有允许路径）时用窗口待用值：
   ```rust
   let tool_permission = match &loaded {
       Some(session) => session.tool_permission.unwrap_or(ToolPermission::Auto),
       None => default_permission,
   };
   ```
3. `chat::ApprovalGate::new(…, tool_permission, …)` 用它替代 `settings.tool_permission`；本轮全部工具调用都只用这个快照。`settings` 其余字段（模型、端点、Tavily key 等）照旧。
4. 把本轮快照推给当前视图（保证界面与门一致；例如恢复槽命中的旧会话与面板显示的待用值不同）：`apply_permission_script(view, tool_permission)`。随后既有的 `window.setRunning(true)` 会禁用下拉。完整窗的 `render_session`→`draw_session` 会从会话读取并 `setPermission`、`set_running`，不依赖这一步。
5. 本轮结束后 `release_run_views` 既有的 `window.setRunning(false)` 会重新启用下拉；此时会话字段就是下一轮读到的值。

**修改消息与后台守卫**：页面 `change` 发 `{kind:"tool-permission", value:"ask"|"auto"|"full"}`。完整窗在 `full.rs` 的消息分发加分支，面板在 `main.rs::panel_message` 加分支，都调用：

```rust
// view: "full" | "quick" | "result"; permission 已解析（无效/缺失则忽略并回推当前值）
fn set_tool_permission(&self, view: &'static str, permission: ToolPermission) -> bool
```

1. 取目标会话 id：完整窗 `full::current_id(self)`，面板 `self.view_panel(view).session_id.borrow().clone()`。
2. **有会话**：
   - **运行中守卫**：若该会话正是当前生成（`self.binding.borrow().as_ref().is_some_and(|b| b.id == id) && self.live.borrow().is_some()`），**拒绝**：不写 vault、不改内存；给视图显示提示「这一轮还在生成，结束后才能修改审批方式。」（完整窗 `full::notice`；面板 `window.setPanelNotice` + JSON 字符串字面量，参照 `finish_error`），并把下拉改回会话当前有效值（`apply_permission_script`）。返回 `false`。
   - 否则 `vault.set_tool_permission(&id, permission, now_millis())`。失败：`selection::diagnostic`，把下拉改回旧有效值，返回 `false`。成功：若完整窗正在显示该会话，同步更新 `full.session.tool_permission = Some(permission)`（避免内存旧值覆盖后续判断）；随后向**所有正在显示该会话的视图**推送 `window.setPermission("<slug>")`（完整窗 current 等于该 id；`quick` / `result` 的 `session_id` 等于该 id），只改值、不改禁用态（禁用态仍由各视图 `setRunning` 决定）。返回 `true`。
3. **没有会话**（新对话尚未开始）：写入 `permission_pending[view]`，并 `apply_permission_script(view, permission)`；不落盘。返回 `true`。

补充：

- 守卫是「会话维度」的：某会话在生成中，即便能从另一个视图打开它，任何视图都改不了它的审批方式；而另一个空闲会话仍可正常修改自己的。
- **可测性**：`App` 只在生产 `setup` 里构造（`main.rs:680`），测试没有整套 App 夹具。因此把判定抽成 `main.rs` 的纯函数并单测：`fn permission_locked(id: &str, binding: Option<&Binding>, live: bool) -> bool`（`live && binding.is_some_and(|b| b.id == id)`）；`fn permission_views(id: &str, full: Option<&str>, quick: Option<&str>, result: Option<&str>) -> Vec<&'static str>`（哪些视图正在显示该会话）；`enum PermissionAction { Pending, Reject, Save }` 与 `fn permission_action(id: Option<&str>, locked: bool) -> PermissionAction`。`App::set_tool_permission` 只做分发：`Reject` 不碰 vault，只提示并回推旧值；`Save` 才调用 `vault.set_tool_permission`；`Pending` 只写待用 map。跨视图推送的目标用 `permission_views` 的输出。测试直接测纯函数（Reject 不写盘由分支结构保证）；不为测试重构 `App`。
- 守卫检查 `live` 与 `binding`，与现有 `start` 的 `live` 生命周期一致（终态写盘后 `release_run_views` → `live = None`，随后才允许改）。新会话在 `start` 内同步完成 `record_session`，页面消息在 UI 线程上顺序处理，不会在「已落盘但 live 未建立」的窗口里插进来。
- 无效 `value`（非三个短名）：不修改，回推当前有效值（有会话读会话，没有读待用值/ Auto）。
- 会话在另一台机器被改、或同步覆盖了本地会话：沿用现有 WebDAV 同步语义，不做额外冲突合并；本地正在生成的那一轮仍用内存快照。

## 5. 界面

**输入框工具栏（三窗口共用 `composer`）**

- 在「思考」按钮之后插入共享的 `select`，标记由 `design.rs` 生成（复用 `permission_options(current)`）：

```html
<span class="select-wrap"><select id="tool-permission" aria-label="工具审批方式"
  title="工具审批方式：下一轮生效；生成中不可修改">
  <option value="ask">用户审批</option>
  <option value="auto" selected>自动审批</option>
  <option value="full">完全控制</option>
</select>…chevron…</span>
```

- 初始选中值：该页面当前会话的有效值（`panel_html` / 完整窗新会话的 `open_at` 传待用值或 Auto）。改 `chat_page_with_thinking` / `panel_page_with_thinking` 增加 `permission` 参数（或给 `ChatPage`/`PanelPage` 加字段）；保留现有调用便捷包装时默认传 Auto，避免无谓改测试。
- `composer(label, hint, thinking, permission)` 的 HTML 只在页面初次生成时决定 `selected`；之后由脚本更新。
- 样式（`assets/ui.css` 追加，不改 `select.css` 的全局外观）：
  ```css
  .compose-actions .select-wrap > select { min-block-size: 30px; padding: 3px 26px 3px 9px; font-size: 12px; border-radius: var(--radius-pill); }
  .compose-actions .select-wrap > .ico { inline-size: 12px; block-size: 12px; inset-inline-end: 8px; }
  ```
  让下拉与「思考」按钮同高（30px）、同字号（12px），圆角与胶囊按钮协调；沿用 `select.css` 的 hover/focus-visible/disabled 令牌。宽度由文案自然撑开（「用户审批」4 字约 48px + 左右内边距 → 约 86px），工具栏仍单行放得下（468px 面板）。不在工具栏加可见的「审批」前缀（选项文案自身已含「审批/完全控制」），由 `aria-label` / `title` 补全语义。
- 三个窗口（完整、快捷、划词结果）用同一 `composer`，不分别做样式；快捷窗和结果窗沿用现有面板宽度。
- 设置页：删掉 `design.rs:986-999` 的「工具权限」行与 `<select data-field="tool_permission">`，`SettingsPage` 去掉 `tool_permission` 字段；`preferences.rs` 去掉读取与保存分支；`settings.rs` 去掉 `Settings.tool_permission` 字段、默认值与相关断言（旧 `settings.json` 的 `tool_permission` 键被 serde 忽略）。

**脚本（`COMMON_SCRIPT`）**

- `bindComposer()` 里取 `permission = document.getElementById('tool-permission')`；`permission.addEventListener('change', …)` → `post({kind:'tool-permission', value: permission.value})`。
- `update()` 里加一行 `if (permission) permission.disabled = running;`（与发送/附件按钮的禁用状态同源；`setRunning(true)` → `update()` → 禁用；`setRunning(false)` → 启用）。
- 新增 `window.setPermission = function(value){ if (!permission) return; permission.value = value; };`（只设值，不动禁用态）。若浏览器没有该 option 则 `permission.value = value` 自动置空——服务端只发三个短名，不会发生。
- 完整窗消息：`full.rs` 的 `match` 加 `Some("tool-permission") => { let value = message["value"].as_str().unwrap_or(""); if let Some(permission) = ToolPermission::parse(value) { app.set_tool_permission("full", permission); } else { app.apply_permission_script("full", current_effective); } }`；面板：`main.rs::panel_message` 同样处理 `Some("tool-permission")`，用 `view`。
- `apply_permission_script(&self, view, permission)`：完整窗 `self.full.run_script(&format!("window.setPermission({});", literal))`，面板 `self.view_panel(view).run_script(...)`。用于：设置成功后的回推、运行中拒绝后的回退、发起时对齐快照、新建对话清零后设回 Auto。
- 新建对话：`full::new_session` 清待用值后 `window.setPermission("auto")`；`main.rs::new_conversation`（对面板）同样清待用值并设回 Auto（保持现有清 `thinking_pending` 的同类行为）。

## 6. 测试计划

**vault 层**

- 旧会话 JSON（没有 `tool_permission` 字段）可读，字段为 `None`；有效值按 Auto。新会话写盘带 `"tool_permission":"ask"`；`serde` 三种值往返；`PartialEq` 对该字段敏感。
- `set_tool_permission` 持久化并在重新 `load` 后仍在；未知 id 报 NotFound；`SCHEMA == 6`，旧 `schema: 5` 文件仍可读。
- `create_with_state` 写入初始 `thinking` 与 `tool_permission`；`begin_with_state` 新建时用默认值，命中恢复槽旧会话时**不覆盖**其 `tool_permission`（旧会话 None 保持 None）。
- `Meta` 镜像：`set_tool_permission` 后从 `meta.json` 重新 `load` 与新会话的 `tail` 都读回 `Some(Ask)`；旧 `meta.json` 无字段读 None。
- 快照 fail-closed：`session.is_some() && loaded.is_none()` 时本轮中止（`mark_failed` + 提示），不调用 Gate；旧会话 None → Auto；面板无持久化会话用待用值。
- 纯函数：`permission_locked`、`permission_views`、`permission_action` 的组合（无会话 → Pending；有会话 + locked → Reject；有会话 + 未锁 → Save）。
- 字面量夹具：`Session { … }` 在 `vault.rs:2443`、`vault.rs:2565`、`full.rs:1166`、`main.rs:4295`；`SettingsPage { … }` 在 `design.rs:1511` / `1658` / `1706`、`main.rs:2773`；`preferences.rs:218` 构造时删字段。
- `settings.rs`：删掉 tool_permission 断言；新增「旧 JSON 多出 tool_permission 键仍能读 Settings、保存后不写该键」的回归；`Settings::default()` 不再有该字段。

**chat 层（门）**

- `chat.rs` 既有 `ApprovalGate` 测试按新类型路径（`vault::ToolPermission`）编译通过；新增一条「同一 Gate 的 mode 一旦构造不变」的断言可由现有结构覆盖，不重复造。可加：用一个会话在 Ask 下跑一轮，期间把会话字段改成 Full，本轮仍然等待/按 Ask 处理（门用快照，不读会话）——用现有 loopback scripted model 测，或至少断言 Gate 构造参数。

**design / 脚本层**

- `chat` 与 `panel` 页面 HTML：包含 `id="tool-permission"`、三个值/文案、当前值 `selected`；设置页不再包含 `data-field="tool_permission"` 与「工具权限」。
- `COMMON_SCRIPT` 含 `setPermission`、`tool-permission` 的 `post`、`permission.disabled = running`、change 监听。
- 对 `window.setPermission` / 禁用态可在现有 JS 测试（如有）补一条；否则用静态断言。

**主流程（`main.rs` 纯函数 + 会话层；`App` 无测试夹具）**

- 纯函数：`permission_locked(id, Some(&Binding{id,..}), true)` 为真，别的 id 或 `live=false` 为假；`permission_views` 覆盖完整窗 / quick / result 各自显示与不显示的组合；`permission_action(None, *)` = Pending、`Some(id)` + locked = Reject、`Some(id)` + 未锁 = Save。`set_tool_permission` 的 Reject 分支不调用 `vault.set_tool_permission`，Pending 分支只写 map。
- 会话层已覆盖：`set_tool_permission` 写盘后 `load` 可见；新会话创建带默认权限；`begin_with_state` 恢复旧会话不覆盖。
- 页面/脚本断言：`draw_session` / `panel_html` 的初始选中值由 `design` 页面测试覆盖（`id="tool-permission"`、三选项、当前值 `selected`）；若 `full.rs` 现有 HTML 断言处能加 `setPermission` 的脚本断言就加。
- 运行中守卫无法做 App 级自动化（无夹具）：由 `permission_locked` 纯函数 + 手工冒烟（生成中下拉禁用、派发 change 被后台拒并回退）覆盖；交付说明里如实写「该路径未自动化」。

**手工验收（release）**

- 完整窗：新建会话默认「自动审批」；选「用户审批」→ 发消息触发工具 → 弹审批卡；生成中下拉禁用；结束后可改「完全控制」，下一轮工具直接执行；重开该会话仍是最后的选择。
- 切到旧会话（无记录）显示「自动审批」；修改后写盘。
- 快捷窗/划词结果窗同样显示并生效；关闭重开（恢复槽内）仍保持；新对话为 Auto。
- 设置页没有工具权限选项。
- 如做自动化 DOM 冒烟：用 WebView2 远程调试改 select 值并派发 change，检查 draft 会话 JSON 字段；生成中派发 change 应被拒绝并回退。界面真实点击由用户目检。

## 7. 文档与提交

- README 的工具审批说明：由「设置页选择」改为「聊天输入框工具栏选择，随会话保存，下一轮生效，生成中不可改；默认自动审批；旧会话 Auto」。
- `docs/产品需求.md`、`docs/技术设计.md` 同步改（设置页字段、`Settings.tool_permission`、审批门参数来源）。
- 提交按「数据层 + 测试」与「界面/流程 + 测试」两个可验证增量，或一个提交，视实现时改动量而定；最后全量 `cargo test --locked`、`cargo check --locked --all-targets`、diff check、release 构建、重启并报告 commit。

## 8. 实施顺序（建议）

1. 数据层：`ToolPermission` 搬到 `vault.rs`（含 slug/parse）、Session 字段 + SCHEMA 6 + `set_tool_permission` + `create_with_state` / `begin_with_state`、`Settings` 去掉字段、相关调用点编译修复、测试。
2. 流程：`record_session`/`start` 读取待用与快照、Gate 用快照、`set_tool_permission` 守卫与推送、`apply_permission_script`、`full`/面板分支、`draw_session`/`new_session`/`open_at`/`panel_html`/`new_conversation`。
3. 界面：`composer` 下拉 + CSS + `COMMON_SCRIPT` 函数与监听 + 页面生成传值；设置页/`preferences.rs` 去掉旧字段。
4. 测试补全（主流程与脚本断言）、全量回归、文档、release 冒烟、提交、报告。

## 9. 请确认的口径

1. 旧会话（无 `tool_permission` 记录）与新会话默认都是「自动审批（Auto）」；不把旧 `settings.json` 的全局值迁移到旧会话。
2. 选项值 `ask/auto/full`（用户审批/自动审批/完全控制）直接存进会话 JSON 的 `tool_permission` 字段（`ask`/`auto`/`full`）；`Settings.tool_permission` 删除。
3. 「一轮开始后禁止改」是**会话维度**的运行中守卫：该会话在生成中，任何窗口都改不了；别的空闲会话可以正常改。界面禁用 + 后台拒改（附提示）。
4. 两轮之间改完立即落盘，下一轮开始时读取并作为该轮审批门的快照；本轮不因中途修改而改变。
5. 下拉放在「思考」右侧，用「用户审批 / 自动审批 / 完全控制」三个现有文案；设置页不再有该选项。
6. 不把每轮审批方式写进 `Turn`、不在历史里展示。
7. 本轮开始时如果刚写盘的会话读不回来，本轮直接中止并提示（不会静默降级成 Auto 放行）；只有确实读到会话、且旧会话缺字段时才按 Auto。
