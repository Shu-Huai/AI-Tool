# rig-agent 内核（批次 1）Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking. 本仓库的计划步骤不包含 git commit；只有用户明确要求时才提交。

**Goal:** 用 rig-agent 0.47.2 的 Agent 运行时替换 `src/chat.rs` 里手写的模型调用与工具循环；对话框不再有联网开关，普通对话默认向模型提供 Tavily 工具、由模型决定是否检索，划词搜索仍先直接检索。

**Architecture:** 每次生成在本轮现建一个 `AgentRunner`（preamble、显式传入的 vault 历史、工具、`max_turns(6)`），由它执行「模型 → 工具 → 回填 → 再问模型」的多轮循环。Tavily 成为 `rig_core::tool::Tool`（每轮最多 8 次搜索）；流事件映射回现有 `chat::Event`。`vault`、`Live`、`App.live`、订阅和会话入口全部不动。本批仍保留 `Ask::ChatSearch` 的旧语义直到 Task 3 删除它。

**Tech Stack:** Rust 1.100.1（MSVC，edition 2021）；rig-core 0.47.2 + rig-agent 0.47.2（rig-agent 的 rust-version 是 1.97.1）；tokio 1（current-thread runtime）；reqwest 0.13.5；wry/WebView2；无前端框架。

**Spec:** [对话按轮模式与 rig-agent 接入设计](../specs/2026-12-18-turn-mode-rig-design.md)（只做批次 1；逐轮模式、卡片、意图路由、思考默认改动、富内容、工具都留给后续批次）

## Global Constraints

- 只做批次 1：rig-agent 内核 + 对话框去掉搜索开关 + Chat 默认带搜索工具。**不改** `Entry`、会话 schema、`vault`/`session`/`live`/`audience`、`Origin`、`quick_disable_thinking`、设置页思考开关、卡片渲染、意图路由。
- `vault` 是唯一会话事实源。每轮把历史显式传给 runner；不用 `AgentBuilder::memory` / `conversation` / rig-memory，不把对话写进 rig 的存储。
- 原有约束保持：一个 `App.live` 活动 run；换窗只订阅不重发；`run_id` 过滤迟到事件；`run()` 的签名与返回值不变；`chat::Event` 的对外语义不变（`Answering` 仍由 `Live` 从正文推导，chat 只发 `Searching`/`Thinking`）。
- 种类与数值：`MAX_SEARCH_CALLS = 8`（每轮所有工具调用合计）；`MAX_AGENT_TURNS = 6`（每次运行的模型调用总数，rig-agent 默认 1，**必须显式设**）；单次模型流等待超时仍是 60 秒；`settings.max_tokens > 0` 时才传 `max_tokens`。
- 提示词只做与工具循环相关的调整，其余文案不动：工具可用时把原来的查证提示与 `WEB_EVIDENCE` 一开始就放进 preamble（rig-agent 没有「工具结果后追加 system 指令」这一步）；翻译、直接搜索、`quick_disable_thinking` 三个字段保持原样。
- 划词浮条 `toolbar_page` 的搜索按钮与它的 `setSearchAvailable` 必须保留；只去掉对话输入框（`composer`）的联网搜索开关，以及对话框 `send` 里的 `search` 字段。
- 模型调用仍走现有 `chat_model(settings)`；不新增 LLM HTTP 实现。Tavily 内部仍用 `crate::tavily::search` + 现有 `query_variants` / `rerank_sources`；辅助调用的 `Origin::Quick` 与关闭思考的现有行为不改。
- 取消：外层继续由 `cancellable(walk(...), stop)` 包裹，靠 drop 来取消 rig 的流（rig-agent README 说明 drop future/stream 会取消 dispatch 与在途调用）。工具内部的 `search_and_rerank` 用局部 `AtomicBool::new(false)`；本轮不把 stop 改成 Arc/共享。
- 不做 git 提交、不清理用户未提交的改动。改完 `cargo test --locked` 必须通过；改动 Cargo.toml 后先不带 `--locked` 跑一次更新 `Cargo.lock`，再 `--locked`。
- 不加 GUI 自动化断言；WebView 行为给用户的手工确认清单。

## Build & Test Environment

`cargo` 不在默认 PATH，且直接调 `C:\Rust\cargo\bin\cargo.exe` 会因 rustup 没设工具链报错。**每条 pwsh 命令都先设这些环境变量**（Windows 主机、本仓库已用的目录）：

```powershell
$env:RUSTUP_HOME='C:/rust/up'; $env:CARGO_HOME='C:/rust/cargo'
$env:CARGO_TARGET_DIR='D:/AI Tool/target-build'
$env:TEMP='D:/AI Tool/target-build/tmp'; $env:TMP=$env:TEMP
& 'C:\Rust\cargo\bin\cargo.exe' test --locked chat::tests -- --nocapture
```

已验证：`rustc 1.100.1`、`cargo 1.100.1`；可跑。下文 `Run:` 里的 `cargo ...` 都指设好上述变量后的调用。Git 基线：`master`，除新增的 spec 文件外工作区干净。

## Review Focus

- **流式保真（`src/chat.rs:333-461`, `763-802` 旧代码）**：新循环不可丢失 —— 工具仅在 `settings.search_configured()` 且回调存在时提供；网关拒绝工具且尚无正文时保留「无工具重试 + notice」；正文增量只发一次（`FinalResponse` 仅作无增量时的兜底，否则会重复）；推理片段跨轮仍用 `report.reasoned` 阈值补 `"\n\n"`；`report.truncated` 取最后一次 `CompletionCall` 的 `finish_reason`；60 秒无数据映射为 `ProviderError::Stalled` 的原有文案。
- **阶段（`Stage`）真实**：工具调用开始发 `Searching`，工具结果落地后发 `Thinking`；直接 Search 仍 `Searching → Thinking`；未配 Tavily 不发阶段；多轮工具调用按真实轮次交替。测试用**精确向量**断言，`Answering` 不归 chat 发。
- **循环边界**：runner 上 `max_turns(MAX_AGENT_TURNS)` 不可漏（漏了 rig 默认 1，一次模型调用就结束，多轮工具测试会失败）；`tool_choice(Auto)` 在工具可用时对每次模型调用都有效；工具自己用 `AtomicUsize` 限 8 次，无效参数/超额搜索返回 JSON `error` 而不是让整个 run 失败；模型一直要求工具时由 rig 返回 `PromptError::MaxTurns`，翻成含「上限」与次数的人话。
- **历史形状不变（`src/chat.rs:179-255`）**：无附件时仍把历史 + 本轮问题合成**一条** user 文本（`with_history`）；有附件时是真实多轮 `Message` 序列（附件按 `user_turn` 绑定，当前轮必须存在）；`Translate` 的 user 原文与 `Search` 的 `{"selection","results"}` 结构不变。`TurnInput` 只是把 system 与历史/当前消息拆开，不改变内容。
- **ChatSearch 清理彻底（Task 3）**：`Ask`、`panel_message`、`full::send`、`design.rs`、`live.rs` 测试、Chat 的测试与 `searches()` 全部同步；`Ask::searches()` 只对直接 `Search` 为真，否则无 Tavily 密钥时 Chat 会被 `main::start` 拦下，违背产品口径。`grep -n ChatSearch src` 必须无结果；`settings_page` 的思考开关此时**仍须存在**（它属于批次 2）。
- **UI（`src/design.rs:164-321`, `src/main.rs:2044-2062`）**：`composer()` 不再产出 `id="web-search"`，`COMMON_SCRIPT` 不再引用 `search` / `aiToolSearch`，`send` 不再带 `search` 字段；`toolbar_page` 的 `<button data-action="search">` 与它自己的 `window.setSearchAvailable` 原样保留。`main::set_settings` 里对四个视图的执行脚本可以保留（浮动条需要；其他页没有这个函数，可选链是 no-op）。
- **同源调用不复制**：`TavilySearchTool` 的 `SearchFn` 体现在仍走现有 `search_and_rerank`；`query_variants` 与 `rerank_sources` 仍固定 `Origin::Quick`；不要在 walk 里另写一套搜索调用。测试用 `search_fn(...)` 注入内存闭包，不发真实网络。

## Task 1: 引入 rig-agent 依赖与 Tavily 工具

**Files:**
- Modify: `Cargo.toml`, `Cargo.lock`
- Modify: `src/chat.rs`（顶部导入、常量、结构、测试；约 11-30 行、71-77 行后、944 行附近）
- 不改任何调用路径的行为；旧 `walk()`、`stream_round()`、`search_definition()`、`search_query()`、`request_for_turn()` 全部还在，Task 2 再删。

**Interfaces:**
- Produces: `type SearchFn = Arc<dyn Fn(String) -> Pin<Box<dyn Future<Output = Result<Vec<Source>, String>> + Send>> + Send + Sync>;`
- Produces: `struct TavilySearchTool`，`TavilySearchTool::new(search: SearchFn) -> Self`，`impl rig_core::tool::Tool`：`NAME = "tavily_search"`、`Args = SearchArgs { query: String }`、`Output = String`、`Error = std::convert::Infallible`。
- Produces: `const MAX_SEARCH_CALLS: usize = 8;`
- 保留：`SEARCH_TOOL`、`SEARCH_QUERY_MAX_CHARS`、`Source`、测试用的 `source(number, content)`（`src/chat.rs:944`）。

### Step 1: 加依赖并更新 lock

- [ ] 在 `Cargo.toml` 的 `rig-core = { version = "0.47", features = ["reqwest"] }` 后面加一行：
  ```toml
  rig-agent = "0.47.2"
  ```
- [ ] 先不带 `--locked` 跑一次让 Cargo 下载并写 lock：`cargo check`（环境变量见上）。Expected: 成功编译（或只报本任务无关的既有警告）。
- [ ] 确认 `Cargo.lock` 出现 `rig-agent 0.47.2`（及其 `rig-memory 0.47.2` 等传递依赖），且 `rig-core` 仍是 0.47.2；然后 `cargo check --locked` 通过。

### Step 2: 写失败测试

- [ ] 在 `src/chat.rs` 顶部导入区加 `Arc`、`Pin` 与 `AtomicUsize`，并加 `use rig_core::tool::{Tool, ToolContext};`（`tool.call(...)` 需要 `Tool` 在作用域内）；在现有常量区加 `const MAX_SEARCH_CALLS: usize = 8;`；在 `ChatAttachment` 后加类型与工具占位（结构见下方实现），然后加两个测试（放在 `mod tests` 内，`source()` 之后）：

  ```rust
  #[test]
  fn search_tool_stops_after_the_per_turn_budget() {
      let calls = Arc::new(AtomicUsize::new(0));
      let search: SearchFn = {
          let calls = calls.clone();
          Arc::new(move |query: String| {
              calls.fetch_add(1, Ordering::SeqCst);
              assert_eq!(query, "Rust 1.80 发布日期");
              Box::pin(async { Ok(vec![source(1, "2024-07-25 发布")]) })
                  as Pin<Box<dyn Future<Output = Result<Vec<Source>, String>> + Send>>
          })
      };
      let tool = TavilySearchTool::new(search);
      let runtime = tokio::runtime::Builder::new_current_thread().enable_time().build().unwrap();
      runtime.block_on(async {
          let mut context = rig_core::tool::ToolContext::new();
          for _ in 0..MAX_SEARCH_CALLS {
              let text = tool.call(&mut context, SearchArgs { query: " Rust 1.80 发布日期 ".to_owned() }).await.unwrap();
              let value: serde_json::Value = serde_json::from_str(&text).unwrap();
              assert_eq!(value["results"][0]["url"], "https://example.com/1");
          }
          let text = tool.call(&mut context, SearchArgs { query: "Rust 1.80 发布日期".to_owned() }).await.unwrap();
          let value: serde_json::Value = serde_json::from_str(&text).unwrap();
          assert!(value["error"].as_str().unwrap().contains("搜索次数"));
      });
      assert_eq!(calls.load(Ordering::SeqCst), MAX_SEARCH_CALLS);
  }

  #[test]
  fn search_tool_describes_its_bounded_query() {
      let search: SearchFn = Arc::new(|_query: String| {
          Box::pin(async { Ok(Vec::<Source>::new()) })
              as Pin<Box<dyn Future<Output = Result<Vec<Source>, String>> + Send>>
      });
      let tool = TavilySearchTool::new(search);
      let schema = tool.parameters();
      assert_eq!(schema["properties"]["query"]["maxLength"], SEARCH_QUERY_MAX_CHARS);
      assert_eq!(schema["required"], json!(["query"]));
      assert!(tool.description().contains("完整标题"));
      assert_eq!(<TavilySearchTool as Tool>::NAME, SEARCH_TOOL);
  }
  ```

- [ ] `Run: cargo test --locked chat::tests::search_tool -- --nocapture`。Expected: 编译失败，提示找不到 `SearchFn` / `TavilySearchTool` / `SearchArgs`（此时还没实现）。

### Step 3: 实现

- [ ] 在 `src/chat.rs` 的 `ChatAttachment` 结构之后加入（使用顶部导入的 `Tool` / `ToolContext`；`Pin` 已在顶部导入）：

  ```rust
  /// 一次回合内可调用的 Tavily 检索；每个工具实例共享一个调用计数。
  type SearchFn = Arc<dyn Fn(String) -> Pin<Box<dyn Future<Output = Result<Vec<Source>, String>> + Send>> + Send + Sync>;

  #[derive(serde::Deserialize)]
  struct SearchArgs {
      query: String,
  }

  struct TavilySearchTool {
      search: SearchFn,
      calls: AtomicUsize,
  }

  impl TavilySearchTool {
      fn new(search: SearchFn) -> Self {
          Self { search, calls: AtomicUsize::new(0) }
      }
  }

  impl rig_core::tool::Tool for TavilySearchTool {
      const NAME: &'static str = SEARCH_TOOL;
      type Args = SearchArgs;
      type Output = String;
      type Error = std::convert::Infallible;

      fn description(&self) -> String {
          "查找本轮任务需要的公开资料。把前文中的指代写成具体主题；论文、书籍、作品等完整标题保持原样，不要翻译、缩写或增删限定词。检索词只保留必要的公开信息。".to_owned()
      }

      fn parameters(&self) -> serde_json::Value {
          json!({
              "type": "object",
              "properties": {"query": {"type": "string", "minLength": 1, "maxLength": SEARCH_QUERY_MAX_CHARS}},
              "required": ["query"],
              "additionalProperties": false
          })
      }

      async fn call(
          &self,
          _context: &mut ToolContext,
          args: Self::Args,
      ) -> Result<Self::Output, Self::Error> {
          let query = args.query.trim();
          if query.is_empty() {
              return Ok(json!({"error": "模型没有给出有效的搜索词，已直接回答。"}).to_string());
          }
          if self.calls.fetch_add(1, Ordering::SeqCst) >= MAX_SEARCH_CALLS {
              return Ok(json!({"error": "本轮搜索次数已用完，后续检索已跳过。"}).to_string());
          }
          let text = match (self.search)(query.to_owned()).await {
              Ok(sources) => serde_json::to_string(&json!({"results": sources}))
                  .unwrap_or_else(|_| json!({"error": "无法整理 Tavily 搜索结果。"}).to_string()),
              Err(reason) => json!({"error": format!("自动检索未完成：{reason}")}).to_string(),
          };
          Ok(text)
      }
  }
  ```

- [ ] `cargo test --locked chat::tests::search_tool -- --nocapture`。Expected: 两个测试通过。再跑 `cargo test --locked chat::tests` 确认旧测试仍绿。

## Task 2: 用 rig-agent 接管一轮生成（先保持 Chat/ChatSearch 旧语义）

**Files:**
- Modify: `src/chat.rs`（导入、`request_for_turn` → `TurnInput`、`walk`、`execute`、`stream_round` 删除、`probe_model`、测试）

**Interfaces:**
- Produces: `struct TurnInput { preamble: String, history: Vec<Message>, prompt: Message }` 与 `fn turn_input(settings, ask, text, history, attachments, direct_sources) -> Result<TurnInput, String>`（取代 `request_for_turn`；内容与旧函数一致，只是 preamble、历史、本轮消息分开）。
- Produces: `const MAX_AGENT_TURNS: usize = 6;`、`fn lookup_instruction(ask: Ask) -> Option<&'static str>`、`fn build_runner(settings, origin, ask, input: &TurnInput, search: &Option<SearchFn>, tools_offered: bool) -> rig_agent::agent::AgentRunner`。
- Produces: `async fn stream_agent(runner: rig_agent::agent::AgentRunner, report, on_delta, on_reasoning, on_sources, on_stage, stop: &AtomicBool) -> Result<(), rig_agent::completion::PromptError>`；`fn prompt_error_message(settings, error: &PromptError, attachments) -> String`。
- `walk` 的尾部参数从泛型闭包改为 `search: Option<SearchFn>`；`execute` 构造闭包传 `Some`；`probe_model` 传 `None`。
- Deletes: `request_for_turn`, `add_instruction`, `search_definition`, `search_query`, `stream_round`, `MAX_TOOL_RESULTS`, 不再用的导入（`CompletionResponse`、`ToolCall`、`ToolName`、`ToolResultContent`、`ToolDefinition`、`CompletionRequest` 如仍被辅助查询使用则保留 `CompletionRequest`/`ToolChoice`）。

### Step 1: 写/改测试（先失败）

- [ ] 把 `explain_streams_and_only_searches_when_the_model_requests_a_tool` 里内嵌的 `read_request` / `write_chunks` 提到 `mod tests` 模块级（建议命名 `read_http_json` / `write_sse`），现有测试改用它们；再加两个小助手：
  ```rust
  fn sse_answer(stream: &mut TcpStream, text: &str) {
      write_sse(stream, &[json!({"role": "assistant", "content": text})], "stop");
  }
  fn sse_tool_call(stream: &mut TcpStream, query: &str) {
      write_sse(stream, &[json!({"role": "assistant", "tool_calls": [{
          "index": 0, "id": "call_test", "type": "function",
          "function": {"name": SEARCH_TOOL, "arguments": json!({"query": query}).to_string()}
      }]})], "tool_calls");
  }
  ```
  （`use std::io::{BufRead, BufReader, Read, Write}; use std::net::{TcpListener, TcpStream}; use std::sync::mpsc;` 放在 `mod tests` 顶部。）
- [ ] 在 `mod tests` 加共享的检索闭包转 `SearchFn` 的助手：
  ```rust
  fn search_fn(f: impl Fn(String) -> Result<Vec<Source>, String> + Send + Sync + 'static) -> SearchFn {
      Arc::new(move |query| Box::pin(std::future::ready(f(query))))
  }
  ```
- [ ] 改写现有 loopback 测试的所有 `walk(...)` 调用：把尾部闭包换成 `Some(search_fn(...))`；闭包内需要记录查询词的，把 `queries` 改成 `Arc<std::sync::Mutex<Vec<String>>>`（闭包 clone 它），断言时 `lock().unwrap()`。位置：`src/chat.rs:1274-1286`（Explain 两轮）、`1328-1333`（ChatSearch「你是谁？」）、`1347-1351`（ChatSearch 带历史）、`1356-1360`（直接 Search）。期望值不变。
- [ ] 修正现有 loopback 测试中与新行为冲突的断言：`requests[0]` 现在**包含** `WEB_EVIDENCE`（第 1383 行反过来断言）；`requests[2]["tool_choice"] == "auto"`（不再是 `none`），且 `requests[2]["tools"][0]["function"]["name"] == SEARCH_TOOL`；`requests[1]`、`requests[2]` 的 system 都含 `WEB_EVIDENCE`；其余断言（阶段向量、附件请求、关闭思考字段、requests[6]/[7] 等）保持。`requests[8]` 以后如出现 `tool_choice` 断言，也应为 `auto`。
- [ ] 新增 3 个本地 loopback 测试（都标 `#[ignore = "需要本机 TCP 回环"]`）：

  **`agent_keeps_calling_tools_across_rounds`**：服务端顺序回 3 个请求：turn 0、1 分别 `sse_tool_call("第一轮检索")`、`sse_tool_call("第二轮检索")`；turn 2 `sse_answer("两轮检索后的结论")`。`walk(&settings, Origin::Quick, Ask::Explain, "需要说明的词", &[], &[], ...)`；`search` 用 `search_fn` 记录查询。断言：
  - `report.answer == "两轮检索后的结论"`，`queries == ["第一轮检索", "第二轮检索"]`，`sources.len() == 2`；
  - `stages == [Thinking, Searching, Thinking, Searching, Thinking]`；
  - 收到 3 个请求；`requests[0]["tool_choice"] == "auto"`；`requests[1]["messages"].last()["role"] == "tool"`；`requests[2]["messages"]` 里有两个 `role == "tool"` 的消息。
  （`requests` 用 `mpsc::channel` + `received.try_iter()`，照现有测试。）

  **`agent_stops_at_the_model_call_limit`**：服务端循环 6 次，每次 `sse_tool_call("一直检索")`。同样的 `walk` 调用应返回 `Err(error)`，且 `error.contains("上限")` 与 `error.contains("6")`；查询闭包记录到 `queries.len() == MAX_AGENT_TURNS`（每个模型调用各触发一次检索）；服务端正好收到 6 个请求。若实际次数不同，以真实循环为准调整断言并在报告里说明，不要放宽错误文案断言。

  **`agent_falls_back_when_the_gateway_rejects_tools`**：服务端 turn 0 读请求后写 HTTP 400（JSON 体 `{"error":{"message":"tools are not supported","type":"invalid_request_error"}}`，新增小助手 `write_http_error(stream, status_line, body)`）；turn 1 断言请求里没有 `tools` 后 `sse_answer("降级后的回答")`。调用 `walk(... Ask::Explain ...)`，`search_fn` 被调用时应 panic（不应真检索）。断言 `report.answer == "降级后的回答"`、`report.notice == Some("当前模型接口不支持联网搜索工具，已直接回答。")`、`stages == [Thinking]`、服务端收到恰好 2 个请求。

- [ ] 改写 `attachments_follow_their_actual_user_turn_and_text_only_shape_is_unchanged` 对 `turn_input` 的断言：有附件时，`input.history` 的 User 消息依次是 `[第一条, 第一条附件]`、`[第二条]`；`input.prompt` 是 `[本轮消息, 本轮附件]`；`input.preamble` 含 `ATTACHMENT_GUIDANCE`；仍有一个 `user_turn` 超出范围的错误用例。无附件时：`input.history.is_empty()`、`input.prompt` 是一条 User 消息，其文本含「会话历史（JSON）」「本轮消息」「第一条」和「第一条答复」，不再断言 `chat_history.len() == 2`。
- [ ] 删除 `automatic_lookup_accepts_only_named_tool_and_a_bounded_query`（其覆盖点已由 Task 1 的 `search_tool_describes_its_bounded_query` / `search_tool_stops_after_the_per_turn_budget` 取代）。
- [ ] `Run: cargo test --locked chat::tests -- --nocapture`。Expected: 编译失败（`turn_input`/`walk` 新签名/`MAX_AGENT_TURNS` 等尚不存在）。

### Step 2: 实现

- [ ] 导入：删掉旧 `CompletionResponse`/`ToolDefinition`/`ToolCall`/`ToolName`/`ToolResultContent` 等不再用的名字；加入：
  ```rust
  use rig_agent::agent::{AgentBuilder, AgentRunner, MultiTurnStreamItem};
  use rig_agent::completion::PromptError;
  ```
  保留 `rig_core::completion::{CompletionRequest, ToolChoice}`（`query_variants_request` / `rerank_request` 仍用 `CompletionRequest`），保留 `Item`、`StreamEvent`、`ProviderError`、`select`/`Either`/`pin_mut`。
- [ ] 增加 `const MAX_AGENT_TURNS: usize = 6;`（挨着 `MAX_SEARCH_CALLS`）。删除旧 `MAX_TOOL_RESULTS`、`MAX_TOOL_RESULTS` 相关的 `search_definition()`、`search_query()`、`add_instruction()`、`stream_round()`、`request_for_turn()`。
- [ ] 用 `TurnInput` + `turn_input` 取代 `request_for_turn`，内容逻辑照旧（见 Global Constraints「历史形状不变」）：
  ```rust
  struct TurnInput {
      preamble: String,
      history: Vec<Message>,
      prompt: Message,
  }

  fn turn_input(
      settings: &Settings,
      ask: Ask,
      text: &str,
      history: &[(bool, String)],
      attachments: &[ChatAttachment],
      direct_sources: Option<&[Source]>,
  ) -> Result<TurnInput, String> {
      let (mut preamble, mut user) = messages(ask, text, settings);
      if let Some(sources) = direct_sources {
          user = json!({"selection": user, "results": sources}).to_string();
      }
      if attachments.is_empty() {
          return Ok(TurnInput {
              preamble,
              history: Vec::new(),
              prompt: Message::user(with_history(user, history)),
          });
      }
      preamble.push('\n');
      preamble.push_str(ATTACHMENT_GUIDANCE);
      let user_message = |turn: usize, text: &str| {
          let content = std::iter::once(UserContent::text(text))
              .chain(attachments.iter().filter(|file| file.user_turn == turn).map(|file| file.content.clone()))
              .collect();
          Message::User { content }
      };
      let mut next_user = 0;
      let mut messages_vec: Vec<Message> = history.iter().map(|(from_user, line)| {
          if *from_user {
              let message = user_message(next_user, line);
              next_user += 1;
              message
          } else {
              Message::assistant(line)
          }
      }).collect();
      if attachments.iter().any(|file| file.user_turn > next_user) {
          return Err("附件所属的会话消息找不到。请重新添加附件后再试。".to_owned());
      }
      let user = if user.is_empty() { "概述本轮附件的内容。" } else { &user };
      messages_vec.push(user_message(next_user, user));
      let prompt = messages_vec.pop().expect("刚追加的本轮消息");
      Ok(TurnInput { preamble, history: messages_vec, prompt })
  }
  ```
- [ ] `lookup_instruction` 与 `build_runner`（**保留 ChatSearch**，Task 3 再改）：
  ```rust
  fn lookup_instruction(ask: Ask) -> Option<&'static str> {
      match ask {
          Ask::Explain => Some("解释依赖有待核实的公开事实时，先查证，再解释。"),
          Ask::ChatSearch => Some("用户要求查资料，或回答需要核实时效信息、公开事实时，先检索，再回答。"),
          _ => None,
      }
  }

  fn build_runner(
      settings: &Settings,
      origin: Origin,
      ask: Ask,
      input: &TurnInput,
      search: &Option<SearchFn>,
      tools_offered: bool,
  ) -> AgentRunner {
      let mut preamble = input.preamble.clone();
      if tools_offered {
          if let Some(instruction) = lookup_instruction(ask) {
              preamble.push('\n');
              preamble.push_str(instruction);
          }
          preamble.push('\n');
          preamble.push_str(WEB_EVIDENCE);
      }
      let mut builder = AgentBuilder::new(chat_model(settings)).preamble(preamble);
      if let Some(params) = origin.extra_body(settings) {
          builder = builder.additional_params(params);
      }
      if settings.max_tokens > 0 {
          builder = builder.max_tokens(u64::from(settings.max_tokens));
      }
      if tools_offered {
          if let Some(search) = search {
              builder = builder.tool(TavilySearchTool::new(search.clone()));
          }
          builder = builder.tool_choice(ToolChoice::Auto);
      }
      builder.build()
          .prompt(input.prompt.clone())
          .history(input.history.clone())
          .max_turns(MAX_AGENT_TURNS)
  }
  ```
  说明：`AgentBuilder::new(chat_model(settings))` 依赖 rig-core 的 `From<Model<Chat, _>> for DynModel<Completion>`；`history(...)` 显式传入 vault 历史，不使用 `.memory()`。`max_turns` 必须设在 runner 上（rig-agent 默认 1）。
- [ ] 写 `stream_agent`（事件映射，核心逻辑）：
  ```rust
  async fn stream_agent(
      runner: AgentRunner,
      report: &mut Report,
      on_delta: &mut dyn FnMut(&str),
      on_reasoning: &mut dyn FnMut(&str),
      on_sources: &mut dyn FnMut(&[Reference]),
      on_stage: &mut dyn FnMut(Stage),
      stop: &AtomicBool,
  ) -> Result<(), PromptError> {
      let mut stream = runner.stream();
      let mut reasoning_in_round = false;
      let mut needs_separator = false;
      let timeout = Duration::from_secs(60);
      loop {
          let item = match tokio::time::timeout(timeout, stream.next()).await {
              Err(_) => return Err(PromptError::Provider(ProviderError::Stalled(timeout))),
              Ok(None) => break,
              Ok(Some(Ok(item))) => item,
              Ok(Some(Err(error))) => return Err(error),
          };
          if stop.load(Ordering::Relaxed) {
              return Err(PromptError::Cancelled { chat_history: Vec::new(), reason: "已取消。".to_owned() });
          }
          match item {
              MultiTurnStreamItem::StreamAssistantItem(Item::Event(StreamEvent::Text { text, .. })) if !text.is_empty() => {
                  report.answer.push_str(&text);
                  needs_separator = true;
                  on_delta(&text);
              }
              MultiTurnStreamItem::StreamAssistantItem(Item::Event(StreamEvent::Reasoning { text, .. })) if !text.is_empty() => {
                  if report.reasoned > 0 && !reasoning_in_round {
                      on_reasoning("\n\n");
                  }
                  reasoning_in_round = true;
                  report.reasoned += 1;
                  on_reasoning(&text);
              }
              MultiTurnStreamItem::ToolExecutionStarted { tool_call } if tool_call.function.name.as_str() == SEARCH_TOOL => {
                  on_stage(Stage::Searching);
              }
              MultiTurnStreamItem::ToolResult { tool_result } if tool_result.name.as_str() == SEARCH_TOOL => {
                  let payload = tool_result.content.iter().find_map(|part| {
                      serde_json::from_str::<serde_json::Value>(&part.to_text("")).ok()
                  });
                  if let Some(error) = payload.as_ref().and_then(|value| value.get("error")).and_then(|value| value.as_str()) {
                      report.notice = Some(error.to_owned());
                  }
                  let sources: Vec<Source> = payload.as_ref()
                      .and_then(|value| value.get("results"))
                      .and_then(|value| serde_json::from_value(value.clone()).ok())
                      .unwrap_or_default();
                  if !sources.is_empty() {
                      publish_sources(&sources, on_sources);
                  }
                  if needs_separator {
                      report.answer.push_str("\r\n\r\n");
                      on_delta("\r\n\r\n");
                      needs_separator = false;
                  }
                  reasoning_in_round = false;
                  on_stage(Stage::Thinking);
              }
              MultiTurnStreamItem::CompletionCall(call) => {
                  report.truncated = call.finish_reason.is_some_and(|reason| reason.truncated_output());
              }
              MultiTurnStreamItem::FinalResponse(response) => {
                  if report.answer.is_empty() {
                      let text = response.output();
                      if !text.is_empty() {
                          report.answer.push_str(&text);
                          on_delta(&text);
                      }
                  }
              }
              _ => {}
          }
      }
      Ok(())
  }
  ```
  要点：同一批多个工具结果时 `needs_separator` 只分隔一次；每个 `ToolResult` 重置 `reasoning_in_round`，下一轮的第一条推理前补 `"\n\n"`；`ToolCall`/`ToolResultItem` 是投影/实时项，不要在这里重复发布来源；工具错误以 JSON `error` 进入 `report.notice`，模型仍能继续回答。多工具同轮的重复 `Thinking` 阶段可接受（现实里由 `Live` 覆写为同一状态）。
- [ ] `prompt_error_message` 与 `rejects_tools`：
  ```rust
  fn prompt_error_message(settings: &Settings, error: &PromptError, attachments: &[ChatAttachment]) -> String {
      match error {
          PromptError::Provider(provider) => model_error(settings, provider, attachments),
          PromptError::Cancelled { .. } => "已取消。".to_owned(),
          PromptError::MaxTurns { max_turns, .. } => format!("已达到本轮工具调用上限（最多 {max_turns} 次模型请求），已停止本轮。"),
          PromptError::UnknownToolCall { tool_name, .. } => format!("模型返回了本轮未开放的工具调用（{tool_name}），请检查模型或网关配置。"),
          other => explain(settings, &other.to_string()),
      }
  }
  ```
  `rejects_tools(&ProviderError)` 保持不变。
- [ ] 重写 `walk`：
  ```rust
  async fn walk(
      settings: &Settings,
      origin: Origin,
      ask: Ask,
      text: &str,
      history: &[(bool, String)],
      attachments: &[ChatAttachment],
      on_delta: &mut dyn FnMut(&str),
      on_reasoning: &mut dyn FnMut(&str),
      on_sources: &mut dyn FnMut(&[Reference]),
      on_stage: &mut dyn FnMut(Stage),
      stop: &AtomicBool,
      search: Option<SearchFn>,
  ) -> Result<Report, String> {
      let configured = settings.search_configured();
      let staged = configured && matches!(ask, Ask::Search | Ask::ChatSearch | Ask::Explain);
      let direct_sources = if ask == Ask::Search {
          if staged {
              on_stage(Stage::Searching);
          }
          let search = search.as_ref().ok_or_else(|| "联网搜索未配置。".to_owned())?;
          let sources = search(text.to_owned()).await?;
          publish_sources(&sources, on_sources);
          Some(sources)
      } else {
          None
      };
      let input = turn_input(settings, ask, text, history, attachments, direct_sources.as_deref())?;
      let tools_offered = matches!(ask, Ask::ChatSearch | Ask::Explain) && configured && search.is_some();
      let mut report = Report::default();
      let runner = build_runner(settings, origin, ask, &input, &search, tools_offered);
      if staged {
          on_stage(Stage::Thinking);
      }
      if let Err(error) = stream_agent(runner, &mut report, on_delta, on_reasoning, on_sources, on_stage, stop).await {
          if tools_offered && report.answer.is_empty()
              && matches!(&error, PromptError::Provider(provider) if rejects_tools(provider))
          {
              report.notice = Some("当前模型接口不支持联网搜索工具，已直接回答。".to_owned());
              let plain = build_runner(settings, origin, ask, &input, &search, false);
              stream_agent(plain, &mut report, on_delta, on_reasoning, on_sources, on_stage, stop)
                  .await
                  .map_err(|error| prompt_error_message(settings, &error, attachments))?;
          } else {
              return Err(prompt_error_message(settings, &error, attachments));
          }
      }
      if report.answer.trim().is_empty() {
          return Err(if report.reasoned > 0 {
              "只收到了推理内容，没有正文。可在 settings.json 中提高 max_tokens，或为快捷功能启用「禁用思考」。".to_owned()
          } else {
              "网关没有返回任何内容。".to_owned()
          });
      }
      Ok(report)
  }
  ```
  `staged` 仍按旧口径（Explain / ChatSearch / Search），Task 3 再把 Chat 纳入。
- [ ] `execute` 里构造 `SearchFn` 并调用 `walk(..., Some(search))`：
  ```rust
  let settings_for_search = settings.clone();
  let question = text.to_owned();
  let search: SearchFn = Arc::new(move |query: String| {
      let settings = settings_for_search.clone();
      let question = question.clone();
      Box::pin(async move {
          let model = chat_model(&settings);
          let stop = AtomicBool::new(false);
          search_and_rerank(&settings, &model, &question, query, &stop).await
      }) as Pin<Box<dyn Future<Output = Result<Vec<Source>, String>> + Send>>
  });
  ```
  删掉原来的 `let rerank_model = chat_model(settings);` 行。
- [ ] `probe_model` 的 `walk(...)` 调用把尾部闭包换成 `None`。
- [ ] `Run: cargo test --locked chat::tests -- --nocapture`。Expected: 所有默认测试通过。再逐个跑 4 个本地 loopback：`explain_streams_and_only_searches_when_the_model_requests_a_tool`、`agent_keeps_calling_tools_across_rounds`、`agent_stops_at_the_model_call_limit`、`agent_falls_back_when_the_gateway_rejects_tools`（`cargo test --locked chat::tests::<name> -- --ignored --nocapture`）。Expected: 全部通过；失败时按失败断言修实现，不放宽语义。
- [ ] `cargo test --locked`（全库默认测试）。Expected: 全绿。

## Task 3: 对话框默认联网：去掉搜索开关与 Ask::ChatSearch

**Files:**
- Modify: `src/chat.rs`（`Ask`、`searches`、`messages`、`lookup_instruction`、`staged`/`tools_offered`、测试）
- Modify: `src/design.rs`（`composer`、`COMMON_SCRIPT`、测试）
- Modify: `src/main.rs`（`panel_message` 1623 附近、`build_view_at` 2044-2062、测试若引用 `search` 标志）
- Modify: `src/full.rs`（`handle` 299-308）
- Modify: `src/live.rs`（测试 299）

**Interfaces:**
- `Ask` 只剩 `Translate, Search, Explain, Chat`；`Ask::searches()` 只对 `Ask::Search` 为真（保持 `main::start` 对直接搜索的 Tavily 前置检查；Chat 无密钥也照常回答）。
- `lookup_instruction`：`Ask::Explain` 原有查证提示；`Ask::Chat` 用原 ChatSearch 的检索提示（仅 `tools_offered` 时追加）；`_ => None`。
- `walk`：`staged = configured && matches!(ask, Ask::Search | Ask::Chat | Ask::Explain)`；`tools_offered = matches!(ask, Ask::Chat | Ask::Explain) && configured && search.is_some()`。
- 所有对话框 send 一律 `Ask::Chat`；不再读取 `message["search"]`。

### Step 1: 写/改测试（先失败）

- [ ] `only_translation_uses_the_language_setting` 的循环去掉 `Ask::ChatSearch`。
- [ ] 新增小单测：
  ```rust
  #[test]
  fn only_the_direct_search_needs_tavily_up_front() {
      assert!(Ask::Search.searches());
      assert!(!Ask::Chat.searches());
      assert!(!Ask::Explain.searches());
      assert!(!Ask::Translate.searches());
  }
  ```
- [ ] 新增 loopback 测试 `chat_without_a_search_key_still_answers`（`#[ignore = "需要本机 TCP 回环"]`）：`Settings { tavily_api_key: String::new(), ..endpoint settings }`；单请求，`sse_answer("直接回答")`。`walk(... Ask::Chat ...)` 传 `Some(search_fn(|_| panic!("没有密钥时不应提供工具")))` 或 `None`（建议后者之外再跑一次前者）→ `report.answer == "直接回答"`，且服务端收到的请求里 `tools` 不存在。
- [ ] 在 `src/design.rs` 的测试模块加：
  ```rust
  #[test]
  fn chat_composers_have_no_network_toggle_but_the_selection_bar_keeps_its_search() {
      let chat = chat_page(&ChatPage { model: "", history: "", title: "", conversation: "", hint: "" });
      let panel = panel_page(&PanelPage { kind: PanelKind::Quick, target: "", pinned: false, conversation: "" });
      for page in [chat, panel] {
          assert!(!page.contains(r#"id="web-search""#), "{page}");
          assert!(!page.contains("window.setSearchAvailable"), "对话框脚本不应再有联网开关：{page}");
          assert!(!page.contains("aiToolSearch"), "{page}");
          assert!(!page.contains("search.getAttribute"), "{page}");
      }
      let bar = toolbar_page(false);
      assert!(bar.contains(r#"aria-label="联网搜索""#), "划词浮条的搜索入口必须保留");
      assert!(bar.contains("window.setSearchAvailable"));
  }
  ```
- [ ] `cargo test --locked only_the_direct_search -- --nocapture`、`cargo test --locked chat_without_a_search_key -- --nocapture`、`cargo test --locked chat_composers -- --nocapture` 分别运行（cargo 只接受一个测试过滤器）。Expected: 第一个因 `Chat` 仍带 `searches() == false` 的断言未实现而失败；第二个因仍提供 `tools` 而失败；第三个因页面仍有 `web-search` 而失败（或新测试编译失败）。

### Step 2: 后端

- [ ] `src/chat.rs`：删 `Ask::ChatSearch` 及 `verb`、`placeholder`、`searches`、`messages` 中它的分支；`searches()` 改成 `matches!(self, Ask::Search)`；Chat 的 `verb` 仍「对话」、placeholder 仍「正在思考…」。
- [ ] `lookup_instruction`：
  ```rust
  fn lookup_instruction(ask: Ask) -> Option<&'static str> {
      match ask {
          Ask::Explain => Some("解释依赖有待核实的公开事实时，先查证，再解释。"),
          Ask::Chat => Some("用户要求查资料，或回答需要核实时效信息、公开事实时，先检索，再回答。"),
          _ => None,
      }
  }
  ```
- [ ] `walk`：`staged` 与 `tools_offered` 改成 Interfaces 中的表达式（Chat 在配置了 Tavily 且 `search.is_some()` 时带工具、发阶段；无配置时完全不提供工具、不发阶段）。
- [ ] `src/main.rs::panel_message`：删 `let ask = ...` 的条件判断，直接用 `chat::Ask::Chat`（注意下面的翻译重译特判仍按原逻辑使用 `Ask::Chat`）。
- [ ] `src/full.rs::handle`：同样把 `ask` 固定为 `crate::chat::Ask::Chat`。
- [ ] `src/live.rs:299` 测试将 `Ask::ChatSearch` 改为 `Ask::Chat`。

### Step 3: 界面

- [ ] `src/design.rs::composer()`（164-185）：删掉 `<button ... id="web-search" ...>...</button>` 那一行，以及 `format!` 里不再用的 `globe = icon("globe"),`；其余 DOM 顺序与按钮（添加附件、停止、发送）不动。
- [ ] `src/design.rs::COMMON_SCRIPT`（187-321）：删 `var search=document.getElementById('web-search');`；`post({kind:'send',...})` 去掉 `search:` 字段（只保留 `kind,text,attachments`）；`switchDraft` 去掉 `search.setAttribute(...)`；删 `window.setSearchAvailable=function...`、`search.addEventListener('click',...)`、`window.setSearchAvailable(!!window.aiToolSearch);` 三块。**不要**动 `toolbar_page` 里的 `setSearchAvailable`（约 804-840 行）和浮条按钮。
- [ ] `src/main.rs::build_view_at`（约 2044-2062）：删掉只给 `window.aiToolSearch` 初始化用的 `search` 变量与 `.with_initialization_script(...)`；`set_settings`（约 671-685）里的 `window.setSearchAvailable?.({search});` 保留（浮动条用它）。
- [ ] `grep -n "ChatSearch" src` 应无输出；`grep -n 'id="web-search"\|aiToolSearch' src` 应无输出；`grep -n 'aria-label="联网搜索"' src/design.rs` 应仍命中浮动条那一处（约 804 行）。
- [ ] `Run: cargo test --locked chat::tests -- --nocapture` 和 `Run: cargo test --locked design::tests -- --nocapture`。Expected: 通过。再跑 `cargo test --locked chat::tests::chat_without_a_search_key_still_answers -- --ignored --nocapture`；Pass。最后 `cargo test --locked` 全绿。

## Task 4: 全量验证与交付说明

**Files:** 不新增功能改动；必要时只修测试/编译问题。

- [ ] `cargo test --locked`。Expected: 全部默认测试通过（记录通过数）。
- [ ] 逐个运行本地 loopback（`--ignored`；每个 `cargo test --locked <exact name> -- --ignored --nocapture`）：
  - `chat::tests::explain_streams_and_only_searches_when_the_model_requests_a_tool`
  - `chat::tests::agent_keeps_calling_tools_across_rounds`
  - `chat::tests::agent_stops_at_the_model_call_limit`
  - `chat::tests::agent_falls_back_when_the_gateway_rejects_tools`
  - `chat::tests::chat_without_a_search_key_still_answers`
  Expected: 全部通过。不要跑 `live_translate_*` / `live_query_expansion_*`（需要真实密钥/网络）。
- [ ] `git status --short` 与 `git diff --stat`：预期修改 `Cargo.toml`、`Cargo.lock`、`src/chat.rs`、`src/design.rs`、`src/main.rs`、`src/full.rs`、`src/live.rs`（后三者可能只是几行）；没有别的文件。不执行 git 写操作。
- [ ] 向用户报告并请其手工确认（本环境不做 GUI 自动化）：启动应用后，完整窗口、快捷聊天窗、翻译/搜索/解释结果窗的输入框都没有「搜索」按钮；在已配置 Tavily 的模型上普通对话不点任何开关就能在需要时自动检索，并且多轮工具调用能完成；划词浮条仍有「搜索」按钮且首次仍直接检索；小窗的思考行为与设置页的思考开关未被本批改变。
- [ ] 在交付说明里列出**未验证项**：真实第三方网关的流式工具调用/拒绝行为（只有本地假网关覆盖）；GUI 手工清单；`search_and_rerank` 工具内部的 stop 是局部 false（靠 drop 取消，没做共享 stop）。
