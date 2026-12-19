# Aurora Glass 视觉系统 Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking. 本仓库前几批的惯例是每个任务完成后本地 commit（仅本地，不 push、不 merge）。

**Goal:** 按已批准的 [Aurora Glass 设计](../specs/2026-12-20-aurora-glass-design.md)把 AI Tool 的全部窗口（完整窗口、设置页、浮窗、浮条）升级为新的光场 / 玻璃 / 蓝色数据色视觉系统，同时不改变任何行为、DOM 结构与脚本协议。

**Architecture:** 纯表现层改造。`assets/ui.css` 全量重写（唯一令牌源）→ `assets/select.css` 去裸色 → `src/theme.rs` 原生调色板同步 → `src/full.rs` 只加 `data-run` 静态属性 → `src/design.rs` 的 `COMMON_SCRIPT` 加两个小钩子（指针追光、新回合入场）。不改 `render.rs`、`main.rs`、`rich.js` 行为与布局常量（滚动容器 id、标题栏拖动区都不动）。

**Tech Stack:** Rust 1.100.1 / wry + WebView2；原生 CSS（`light-dark()`、`color-mix()`、`backdrop-filter`、`@supports (appearance: base-select)`）；无前端构建链。

**Spec:** [2026-12-20-aurora-glass-design.md](../specs/2026-12-20-aurora-glass-design.md)（本计划只做实现拆分，细节以 spec 为准）

## Global Constraints

- 只改这些 tracked 文件：`assets/ui.css`、`assets/select.css`、`src/theme.rs`、`src/full.rs`（仅 `data-run` 属性 + 断言）、`src/design.rs`（仅 `COMMON_SCRIPT` 两钩子）、`docs/技术设计.md`、`README.md`、`docs/ui-prototype/README.md`。其它源码不动。
- 保留所有被 markup / JS 使用的 class 名、id、`data-*` 协议；`chat::Event`、`live`、意图、会话逻辑一行不改。
- 令牌：`ui.css` 的 `:root` 之外不出现 `#` 十六进制或裸 `rgb/rgba`（`transparent`、`currentColor`、`color-mix(...var(...))` 允许）；`select.css` 只引用 tokens。
- 色彩：`theme.rs` 只用 spec 定稿的调色板；删除过时的粉红前提测试；其余对比测试保留并通过。
- 动效：只动 `transform`/`opacity` + 少量颜色；`prefers-reduced-motion: reduce` 下关闭动画/位移/追光/漂移；不设全局 smooth scroll、不设 `html` 滚动条属性。
- 没有新增 Rust 测试（CSS 无法在 cargo 里断言）；`theme.rs` 的对比度测试是本批唯一可自动验证的行为面。新回合 / 追光的 DOM 行为通过临时 WebView 预览 + 截图目检，不提交临时文件。
- 构建：改完跑 `cargo test --locked`（基线 292 passed / 0 failed / 18 ignored）与 `cargo check --locked --all-targets`（不得新增 warning）；然后本地 commit，`cargo build --release --locked`，停旧 `selection-spike.exe` 并从新 exe 启动供用户目检。
- 环境：`$env:RUSTUP_HOME='C:/rust/up'; $env:CARGO_HOME='C:/rust/cargo'; $env:CARGO_TARGET_DIR='D:/AI Tool/target-build'; $env:TEMP='D:/AI Tool/target-build/tmp'; $env:TMP=$env:TEMP`，cargo=`C:\rust\cargo\bin\cargo.exe`。

## Task 1: `theme.rs` 原生调色板与对比度测试

**Files:** Modify `src/theme.rs`。

- [ ] 按 spec「原生调色板」表更新 `Palette::LIGHT` / `Palette::DARK` 的全部字段（background #F3F5FC/#090B17、surface #FFFFFF/#131528、surface_raised #FBFCFF/#1A1D35、foreground #191828/#F0F1FB、foreground_muted #5B5B77/#A7ABC9、border #E4E6F3/#22253F、border_strong #7F7E9B/#767BA3、primary #5B3FE8/#8D78FF、primary_text #4527C9/#CBC2FF、on_primary #FFFFFF/#0B0D1B、accent #0B6E88/#6CD8F0、accent_text 同 accent、on_accent #FFFFFF/#0B0D1B、selection #E1DCFB/#383369、focus_ring #5B3FE8/#A998FF、destructive #BD2B68/#FF92BD、on_destructive #FFFFFF/#0B0D1B、code_background #F6F7FD/#0E1022）。
- [ ] 更新顶部注释与 `Palette::LIGHT` 上方的旧「#BE185D」注释；`accent` 现在是数据色（青蓝），不再有粉红文字变体。
- [ ] 删除 `filled_accent_is_too_light_for_body_text_which_is_why_a_text_variant_exists` 测试；其余保留。
- [ ] Run: `cargo test --locked theme::` → 全绿（对照度由现有 `contrast_failures` 校验）。
- [ ] Commit: `feat(theme): adopt the aurora glass native palette`。

## Task 2: `full.rs` 回合标记 `data-run`

**Files:** Modify `src/full.rs`（渲染函数与受影响测试断言）。

- [ ] 新增小工具 `fn run_attr(run: &str) -> String`（run 非空返回 ` data-run="{escaped}"`，空返回 `""`）并用于：
  - `user_with_attachments` → `.user-row` 带 `data-run`（函数需要 run 参数；更新调用点：`messages_html_with` 的 User 分支、`transcript_for_live` 的旧回合 input 气泡、`user_message`）。
  - `reply_with` → `.assistant-row` 带 `data-run`（已有 run 参数）。
  - `translation_turn` → 外壳 `<article class="translation-turn" data-run="{run}">`（`round` 为空则省略）。
  - `turn_card` 的 search/explain 卡：`<article class="search-turn" data-turn="{run}" data-run="{run}">`（同 explain；run 为空两者都省略 `data-run`，`data-turn` 维持现状）。
  - `.user-row` 在同一 run 有多条时都带同一 `data-run`（一个回合多节点视为同 run）。
- [ ] 更新 `src/full.rs` 中所有受影响的 `contains`/精确 HTML 断言，并为 `data-run` 加一条断言（含 run 为空时省略）。
- [ ] Run: `cargo test --locked full::` 全绿。
- [ ] Commit: `feat(ui): tag turn elements with data-run for entrance motion`。

## Task 3: `COMMON_SCRIPT` 两个钩子（追光 + 新回合入场）

**Files:** Modify `src/design.rs`（只改 `pub const COMMON_SCRIPT` 字符串；不改页面结构/类名）。

- [ ] 在 `COMMON_SCRIPT` 内通过 IIFE 初始化：`seenRuns` Set，先扫描 `document.querySelectorAll('[data-run]')` 记录已有 run（空串忽略）；暴露 `window.markNewRuns = function(root)`：遍历 `root.querySelectorAll('[data-run]')`，对未在集合里的非空 run 给所有匹配节点加 `.is-new` 并加入集合；`animationend` 时移除 `.is-new`；`prefers-reduced-motion` 也按 CSS 关闭动画。
- [ ] 把上述调用接到现有函数：
  - `followUpdate(html, resetSources)` 在 `content.innerHTML=html` 之后：`resetSources===false` 时 `window.markNewRuns(content)`，`resetSources===true` 时只把 `[data-run]` 记入 `seenRuns`（不加类）。
  - `setTranscript(html)`、`setAnswer(html)` 在替换对应 DOM 后 `markNewRuns`。
  - `prependTranscript(html)` 插入后只记录（不加 `.is-new`）。
  - 首次打开的 `setConversation` 走 `resetSources===true` 分支，因此不闪。
- [ ] 指针追光：在 `COMMON_SCRIPT` 顶部加轻量 pointer 委托：`pointermove` 时把 `--px` / `--py`（整数 px）写到最近的 `.panel-page, .app, .settings-page, .selection-bar`（或 `document.documentElement` 上统一的 `--px/--py`），通过 `requestAnimationFrame` 节流；`pointerleave` 清掉；`matchMedia('(prefers-reduced-motion: reduce)')` 或 `(hover: none)` 时不注册。CSS 用 `radial-gradient(600px circle at var(--px, 50%) var(--py, 0%), var(--glow), transparent 45%)` 作为壳层 `::before` 的背景（`pointer-events:none`）。
- [ ] 无法用 cargo 断言行为：记录「无 RED 可自动化」说明，用 `node --check` 检查生成脚本语法（临时文件不提交），并在浏览器预览时看 console 是否无错。
- [ ] Commit: `feat(ui): add pointer glow and entrance hooks to COMMON_SCRIPT`。

## Task 4: 重写 `assets/ui.css`

**Files:** Rewrite `assets/ui.css`（唯一令牌源）。

- [ ] 按 spec 结构写：`:root` 令牌（核心色值 light-dark()、别名、阴影、极光、圆角、间距、时长缓动、布局常量、字体）；`data-theme` 切换；reset + selection + caret；壳层（标题栏、sidebar、topline、conversation、feed、transcript、composer、welcome）；按钮族（.btn/.solid/.soft/.line-btn/.thinking-btn/.icon-btn/.send）；表单/复选/开关/进度/状态/通知；完整窗口与设置页；浮窗（panel-page 玻璃 8px 圆角、titlebar、languages、float-body、float-footer、composer、notice、各类 turn 卡）；浮条 selection-bar；对话富文本（code/pre/hljs/table/blockquote/references/reasoning/rich-block）；对话框；动效关键帧（turn-in、welcome-in、dialog-in、stream sweep）；reduced-motion 关闭；forced-colors 保留；scrollbar。
- [ ] 必须保留的 selector（不能只写新名字）：`app,titlebar,windowname,controls,icon-btn,btn,solid,subtle,soft,line-btn,thinking-btn,sub,app-body,sidebar,side-actions,find,history-scroll,history-section,history-group,side-row,side-empty,side-footer,conversation,topline,conversation-name,conversation-kind,model,feed,transcript,user-row,user-bubble,assistant-row,mark,response,lookup-label,response-toolbar,response-toolbar-sources,copy-reply,references,source-number,source-external,source-label,citation,reasoning,reasoning-text,answer-text,reply-progress,reply-note,welcome,notice,stream,compose-shell,composer,compose-actions,send,compose-meta,attachment-list,attachment-chip,files,panel-page,float-body,panel-notice,languages,float-footer,source-link,window-kind-mark,translation-turn,translation-direction,translation-original,translation-source,turn-label,turn-anchor,search-turn,explain-turn,rich-block,rich-body,rich-status,rich-fallback,settings-page,settings-grid,settings-nav,back,preferences,preferences-scroll,preferences-content,prefs-footer,settings-section,settings-info,probe-row,sync-actions,update-version,update-actions,update-progress,sync-conflict,conflict-choices,field,field-control,check-wrap,switch-wrap,status,settings-footer,selection-bar,confirm-dialog,confirm-actions,destructive`。
- [ ] `:root` 之外不得有 `#` 十六进制或裸 `rgb/rgba`；所有颜色用 `var(--…)` 或 `color-mix(in srgb, var(--…) …)`。`::selection` 用 `--selection`；`caret-color: var(--brand)`。
- [ ] 删除旧 `[data-kind=search]`、`[data-kind=translate]` 的 12px 圆角覆写；浮窗外圆角统一 8px。
- [ ] `.thinking-btn` 胶囊样式；aria-pressed=true → `--brand-soft` + `--brand-strong`；hover 边框品牌 45%。
- [ ] 引用旧令牌别名仍可用（定义在 `:root`）。
- [ ] 用临时脚本校验 `:root` 外无 hex/rgb；Run `cargo test --locked`（应仍 292 passed）；用临时 WebView 预览/截图目检（见 Task 6）。
- [ ] Commit: `style(ui): rewrite stylesheet with aurora glass system`。

## Task 5: `assets/select.css`、设置页/文档

**Files:** Modify `assets/select.css`, `docs/技术设计.md`, `README.md`, `docs/ui-prototype/README.md`。

- [ ] `select.css`：`.select-wrap > select` 用 `--field-bg` / `--field-border`、圆角 10、右侧 chevron；hover/focus 用新 token；picker 用 `--glass-strong` + `--radius-lg` + `--shadow-3` + 内高光；选项选中 `--brand-soft` / `--brand-strong`；`forced-colors` 保留 appearance auto；不出现裸色。
- [ ] `docs/技术设计.md` 新增「界面与视觉系统」小节（令牌单源、玻璃层级、状态与动效、验证方式/手工目检范围）；`README.md` 的「旧版原型」链接标注并指 `docs/superpowers/specs/2026-12-20-aurora-glass-design.md`；`docs/ui-prototype/README.md` 顶部标注旧版。
- [ ] Commit: `docs(ui): document the aurora glass visual system`。

## Task 6: 验证、目检、构建与重启

- [ ] `cargo test --locked`（全量，期望 292 passed / 0 failed / 18 ignored）；`cargo check --locked --all-targets`（无新增 warning）；`git -c core.whitespace=cr-at-eol diff --check` 干净。
- [ ] 用 headless Edge 或临时 WebView 测试页渲染关键片段（临时文件放 `D:\AI Tool\target-build\tmp`，不提交）截图并读取检查：完整窗口 light/dark、设置页、浮窗 quick/translate/search、浮条；确认无溢出、无控制台错误（至少确认 `node --check` 通过且无 JS 语法错误）。没有自动化覆盖的状态（hover/focus、动画、真实 WebView）在报告里如实标为未验证/手工项。
- [ ] `cargo build --release --locked`；停掉正在运行的 `selection-spike.exe`（PID 29148 若仍在）；从 `D:\AI Tool\target-build\release\selection-spike.exe` 启动；报告新 PID 与路径，请用户目检。
- [ ] 最终报告记录：改了哪些文件、测试结果、截图/目检清单、未验证项、构建与启动结果。
