# 回答样式增强（提示块、语义卡片与排版）Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use subagent-driven-development (recommended) or executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** 在现有回答渲染链路上加入 callout、`stats`、`steps`、`compare` 四种本地渲染的样式块，补强 Markdown 排版与 ECharts 默认令牌配色，并更新提示词与文档。

**Architecture:** `src/render.rs` 在 pulldown-cmark 事件层识别「引用开头的 `[!TYPE]`」生成 callout HTML，并把 `stats/steps/compare` 围栏变为与 chart/mermaid 相同的 `figure.rich-block`；`assets/rich.js` 在浏览器中用 DOM API 校验/渲染三类卡片、给已存在的 ECharts 配置节补令牌色；`assets/ui.css` 只消费现有 light/dark 令牌；`src/chat.rs` 的 `RICH_MEDIA` 告知模型语法。

**Tech Stack:** Rust、pulldown-cmark 0.13.6、html5ever 白名单、vanilla JS（无模块）、WebView2、ECharts 6.1（本地 vendor）。

**Spec:** `docs/superpowers/specs/2026-12-20-output-rich-styles-design.md`

## Global Constraints

- callout 类型仅 `note|tip|important|warning|danger`（大小写不敏感）；未知类型按普通引用。
- 三个 JSON 块的字段、上限、类型规则按规格 §4.2–§4.5；无效项先过滤，再取前 N 个有效项；可选字段类型不符按未提供；必填字段类型不符跳过该项；`points/items/steps` 非数组按对应块或一侧回退。
- 新卡片绝不把模型字段拼进 `innerHTML`；只用 `textContent` 与白名单枚举的 `data-*`/class。
- `safe_html` 只新增 callout 的固定 class/`data-callout` 值和 `figure[data-rich]` 的 `stats|steps|compare`；不放开 `style`、`on*`、`svg`、`iframe`、`script` 或任意 class。
- 坏块回退原文（`data-rich-state="failed"` + `pre.rich-fallback` + 失败文案），不得空白/抛未捕获异常。
- callout 标题为行内纯文本（Text/Code 拼接）、`escape`、不经过 `append_citations`。
- 新样式只用现有令牌/派生色；chart/mermaid 保持外层玻璃框，`stats/steps/compare` 外层透明无边框（避免双层框）；`[data-rich="chart"]` 才用 320px 高度。
- ECharts 只给模型已给出的节补缺省色，不创建缺失的 `tooltip`/`title`/`legend`/`xAxis`/`yAxis` 节；顶层 `color`/`backgroundColor` 例外。
- 不动 `Cargo.toml`/`Cargo.lock`/vendor/`theme.rs`/`vault.rs`；不改原有 chart/mermaid/图片语法；不新增设置项或交互。
- 仓库文件为 CRLF：diff 卫生检查用 `git -c core.whitespace=cr-at-eol diff --check`。

## Review Focus

- 首行 `[!NOTE]` 与正文同一段落（无空 `>` 行）：正文必须还在，不能被标题行吞掉。
- callout 标题出现 `[1]`、`**`、`<script>`：标题只显示纯文本并已转义，不生成引用链接。
- 模型在 `stats`/`steps`/`compare` 字段里塞 `<script>`、引号、未知 `tone/state`：只以文字显示，不改变 class/DOM 属性语义。
- 超长或海量 items/points、JSON 不是对象、`value` 为布尔或对象：按规则截断/跳过/回退，不无限长 DOM、不崩溃。
- 320 宽小窗与深色主题：卡片可读、不横向溢出、无「外框套内框」；失败状态仍能看到原文与文案。
- ECharts 模型未给 `tooltip` 时不得自己新增 tooltip 节；给了 `tooltip` 数组/部分字段时逐个补缺省且保留已有字段。

---

### Task 1: render.rs —— callout 与三类围栏、白名单

**Files:**
- Modify: `src/render.rs`（Markdown 事件处理、`rich_block`、`safe_html` 白名单、tests）
- Test: `src/render.rs` 的 `mod tests`

**Interfaces:**
- Produces `markdown/cited_markdown` 输出：callout 为 `<div class="callout callout-{kind}" data-callout="{kind}"><div class="callout-head">…</div><div class="callout-body">…</div></div>`；`stats|steps|compare` 围栏为 `figure.rich-block[data-rich="{lang}"][data-rich-state="pending"]`，`figcaption.rich-status` 文案分别为「数据卡片解析失败，已显示原文。」「步骤解析失败，已显示原文。」「对比卡片解析失败，已显示原文。」。
- Consumes: 现有 `rich_block(language, source)`、`HtmlFilter::process_token` 的 `(name,key)` 白名单匹配、`escape()`。

- [ ] **Step 1:** 在 `src/render.rs::tests` 加失败的解析/白名单测试：
  - `callout_note_becomes_a_styled_card`：`markdown("> [!TIP] 先保住任务\n> **正文** 与 [1]\n")` 期望含 `class="callout callout-tip"`、`data-callout="tip"`、`callout-head` 文本「先保住任务」、`callout-body` 中含 `<strong>正文</strong>`，且输出无 `[!TIP]`；再断言 `cited_markdown("> [!NOTE] 参考 [1]\n> 正文", &[&source])` 的 `callout-head` 是「参考 [1]」而非 `<a class="citation"`，正文中的 `[1]` 仍是引用链接。
  - `callout_falls_back_for_unknown_kind_and_plain_quotes`：`> [!UNKNOWN]\n> 正文` 与普通 `> 正文` 不含 `class="callout `。
  - `callout_keeps_body_in_the_same_paragraph_and_nested_blocks`：`"> [!WARNING]\n> 正文第一行\n> 第二行\n"` 的 `callout-body` 含两行且没有 `[!WARNING]`；`markdown("> [!TIP]\n> - a\n> - b\n")` 的 callout-body 内 `<ul>`/`<li>` 计数正确；`markdown("> [!TIP]\n> 外层\n> > [!NOTE]\n> > 内层\n")` 有 tip 与 note 两个 callout，内层在 tip 的 body 内。
  - `rich_cards_are_figure_blocks_and_escape_their_fallback`：`stats`（含 `<script>` 文本的 label）、`steps`、`compare` 三种围栏输出 `data-rich` 对应值、`data-rich-state="pending"`、`rich-fallback` 内含转义后的 `&lt;script&gt;`；大小写不敏感（`Stats`）；`unknown` 围栏仍 `language-sql`。
  - `callout_markup_and_rich_cards_survive_the_filter`：`cited_markdown` 传入引用后 callout 的 class/data / `callout-head/body` / `data-callout`、新 `data-rich` 值均保留；断言 `<script>`、`onclick`、`JAVAscript:` 伪造的 `data-rich-state="ready"` 仍被去掉。
- [ ] **Step 2:** 运行 `cargo test --locked render::tests -- --nocapture`（cargo 路径 `C:\rust\cargo\bin\cargo.exe`，env 见下）确认新测试 RED。
- [ ] **Step 3:** 实现：
  - `cited_markdown` 的围栏匹配扩到 `chart|mermaid|stats|steps|compare`；`rich_block` 按语言选 `(fallback_language, status_text)`：chart→`json/图表渲染失败，已显示原文。`、mermaid→`mermaid/流程图渲染失败，已显示原文。`、stats→`json/数据卡片解析失败，已显示原文。`、steps→`json/步骤解析失败，已显示原文。`、compare→`json/对比卡片解析失败，已显示原文。`。
  - 新增内部函数（名字自定）在解析出初始事件后递归/线性地把 blockquote 中匹配 `[!kind]` 的部分替换为 callout HTML：只检查 blockquote 子事件中第一个 `Start(Paragraph)` 的首行；kind 大小写不敏感且属于五个；自定义标题为这行内 Text+Code 拼接（去空白、截 60 字符、用 `escape`，绝不做引用角标）；正文 = 同一段中首行换行之后的剩余事件重建为段落 + 该首段之后的所有子事件，递归处理（含富围栏、嵌套 callout），再 `html::push_html` 成 body HTML；正文/行内既有 `SoftBreak→HardBreak` 的语义保持；嵌套深度≥8 时超过部分按普通 blockquote 处理。无正文/只有标题时 body 为空。确保普通 blockquote 完全保持旧行为。
  - `safe_html`：`("div","class")` 同时接受 `rich-body`、`callout callout-note|tip|important|warning|danger`、`callout-head`、`callout-body`；新增 `("div","data-callout")` 只接受五个 kind；`("figure","data-rich")` 接受 `chart|mermaid|stats|steps|compare`。不放开其它属性/元素。
- [ ] **Step 4:** 运行 `cargo test --locked render::tests`：全绿；若旧测试（`chart_and_mermaid…`、未知围栏等）因文案/匹配需要更新，只做最小必要改动。
- [ ] **Step 5:** `git add src/render.rs && git commit -m "feat(render): render callouts and rich style blocks"`

### Task 2: rich.js —— 卡片校验/渲染与 ECharts 默认色

**Files:**
- Modify: `assets/rich.js`
- Test: 由 `src/main.rs` 的 ignored `webview_tests` 覆盖（Task 4）；本任务先用 `node --check assets/rich.js` 与临时 headless 预览/脚本核对。

**Interfaces:**
- Consumes: `figure.rich-block[data-rich]` 与 `[data-rich-state]`、`.rich-body`、`.rich-fallback`、`.rich-status` 的现有结构；`fail(block, message)`；`enhanceRich()` 的调度入口；现有工具 `cssColor`/`isDark`（如存在则复用）。
- Produces: `data-rich="stats"|"steps"|"compare"` 的 `ready`（DOM 子节点按规格 class/data）或 `failed`（保留 fallback 与文案）；chart 的 `setOption` 前得到只补缺省叶子的 option。

- [ ] **Step 1:** 读 `assets/rich.js` 全文，记录现有 `enhanceRich` 调度与 `fail` 行为；在 `rich.js` 增加三个函数（名称自定）：`renderStats(block, source)`、`renderSteps(block, source)`、`renderCompare(block, source)`。共同规则：`JSON.parse` 必须得到普通对象（`compare` 的 left/right 也要普通对象）；字段字符串先 `String(s).trim().replace(/\s+/g,' ')` 再截断；使用 `document.createElement` + `textContent`，绝不用字符串拼 HTML；失败调用现有失败路径（自己的 `block.status` 文案）；成功 `block.setAttribute('data-rich-state','ready')`。
  - stats：`items` 数组→过滤有效项（对象、`label` 非空字符串、`value` 为字符串或有限 `typeof === 'number'` 且非空）→前 6 个；有效为 0 或 items 非数组则失败；`label` 40、`value` 28、`note` 字符串可选 80；`tone` 接受 `brand|positive|warning|negative` 否则 `brand`；输出 `.stats-grid > .stat-card[data-tone] > .stat-label/.stat-value/.stat-note`。
  - steps：`steps` 数组→有效项（对象、`title` 非空字符串）→前 8；`body` 字符串可选 300；`state` 接受 `done|current|todo` 否则 `todo`；输出 `<ol class="steps-list"> > <li class="step-item" data-state> > .step-badge(序号从1) + .step-content > .step-title/.step-body`。
  - compare：左右对象都需非空字符串 `title`(40) 与数组 `points`（过滤非空字符串→前 6，每条 120）；任一侧无有效 points → 失败；`verdict` 仅字符串(200)且非空才输出；`.compare-grid > .compare-side[data-side="left"|"right"] > .compare-title + ul.compare-points > li`，verdict 输出 `.compare-verdict`。
  - `enhanceRich` 调度加入三种 data-rich，失败文案与规格一致（stats「数据卡片解析失败，已显示原文。」、steps「步骤解析失败，已显示原文。」、compare「对比卡片解析失败，已显示原文。」）；已 ready/failed 的块不重复处理（保持现有机制）。
  - 图表默认色：新增 `applyChartDefaults(option)`（在 `setOption` 前、仅当 option 为对象）：`color` 缺失/非数组/空数组→`[--brand,--data,--ok,--warn,--danger,--brand-2]` 的实际色值；`backgroundColor` 缺失→`'transparent'`；已存在的 `textStyle` 补 `color`（顶层 `--ink-muted`）；已存在的 `title/textStyle/subtextStyle`、`tooltip`、`legend`、`xAxis`、`yAxis` 等对象/数组元素内按规格补叶子（数组元素逐个，非对象跳过；保留已有值；不创建缺失的节）；解析颜色用临时元素 `getComputedStyle(...).color` 并缓存；保留现有 tooltip 数组的 `renderMode:'richText'` 逻辑。
- [ ] **Step 2:** `node --check assets/rich.js` 通过（node 路径用 `where.exe node`）。
- [ ] **Step 3:** 做一个临时验证（不提交）：用 stored HTML + `assets/vendor` 的 echarts/mermaid/hljs 加载新 `rich.js`，在 headless Edge 中检查合法/非法 stats/steps/compare 的 `data-rich-state` 与 DOM 文本、ECharts 默认 option 是否补色且不新建 tooltip 节、XSS 字段是纯文字。若发现实现缺陷，修 `rich.js` 后重跑 `node --check`。
- [ ] **Step 4:** `git add assets/rich.js && git commit -m "feat(rich): render stat, step and compare cards with themed charts"`（若样式依赖 Task 3，可把本任务与 CSS 合并为一个 commit；以可独立通过 `cargo test` 为准）。

### Task 3: ui.css —— 新块与排版

**Files:**
- Modify: `assets/ui.css`

**Interfaces:**
- Consumes: 现有令牌（`--brand/--brand-2/--brand-strong/--brand-soft`、`--data/--data-soft`、`--ok/--ok-soft`、`--warn/--warn-soft`、`--danger/--danger-soft`、`--ink/--ink-muted/--ink-faint`、`--surface/--surface-raised/--surface-sunken`、`--line/--line-strong`、`--radius-*`、`--shadow-1/2`、`--ease-*`、`--font-*`）；`assets/rich.js` 生成的 class；`render.rs` 生成的 callout class/data。
- Produces: 只在 `.response` 作用域生效的样式；不新加全局令牌。

- [ ] **Step 1:** 先用临时预览页（可复用旧 headless preview harness 思路：调用已构建/今后的 exe 不可行，则写小型 harness 重用 `design::page_template` 或手拼 `design.rs` 的样式；不入库）生成 `full` 宽屏与 468/320 小窗的浅/深预览，按现有样式作对照记录需要修的地方。
- [ ] **Step 2:** 在 `assets/ui.css` 的 `.response` 区域追加/修改：
  - callout 容器/标题/正文/五种类型令牌与 CSS mask 图标（data URI，仅用 `currentColor`），圆角、左 3px 色条；标题行一种，正文第一/最后一个子元素贴边修正。
  - `.stats-grid/.stat-card[data-tone]/...`、`.steps-list/.step-item[data-state]/...`、`.compare-grid/.compare-side[data-side]/.compare-verdict`，响应式列宽按规格；tone/side 映射现有令牌与柔和派生色；value 用 tone 色 + 保留可读 fallback；step 的 done/current/todo 徽章与连接线；compare 的左右色系、verdict 跨行。
  - `.rich-block[data-rich="stats"|"steps"|"compare"]` 去外层框（背景透明/无边框/无阴影/无内边距），保持外边距；`.rich-body` 高度规则按 `data-rich` 区分（chart 320px；mermaid/三类 auto）；失败态 fallback/status 仍可读。
  - Markdown 排版增强按规格 §5 的 10 条（标题 h1–h6 与 h2 竖条、列表 marker、行内代码/代码块、表格、链接、图片、引用渐变边、`hr`、`mark/kbd/details/summary`），只在 `.response` 作用域内改，深浅皆可读。
- [ ] **Step 3:** 生成临时预览（合法 JSON 的四种块 + 坏 JSON + 普通 Markdown 段落/表格/代码/列表/引用/链接/图片），用 headless Edge 截图浅/深 × 全窗 1440 / 468 / 320；逐张检查溢出、重叠、对比度、双层框与卡片高度。修到合格。检查 CSS 无硬编码颜色（data URI 与 transparent 除外）、令牌引用都真实存在；`grep` 一下括号配平。
- [ ] **Step 4:** 运行 `cargo test --locked` 与 `cargo check --locked --all-targets`（样式改动不应影响结果，但确认编译与测试仍绿；现有 4 个 dead_code warning 不变）。
- [ ] **Step 5:** `git add assets/ui.css && git commit -m "style(ui): add callout, stat, step and compare treatments"`。

### Task 4: 提示词、忽略型 DOM 测试、文档与最终验证

**Files:**
- Modify: `src/chat.rs`（`RICH_MEDIA` 与测试）、`README.md`、`docs/产品需求.md`、`docs/技术设计.md`
- Modify: `src/main.rs`（`webview_tests` 新增 ignored 测试）
- Test: `src/main.rs` ignored 测试；全量 `cargo test --locked`

**Interfaces:**
- Consumes: `Task 1` 的 callout `data-callout`/`callout-head/body`、`Task 2` 的 `.stat-card/.step-item/.compare-side` 与 `data-rich-state`、`Task 3` 的视觉；���有 `webview_tests` 的 `build_view`/`create_window`/`assert_page_ready` 等 harness；`RICH_MEDIA` 在非 Translate 回合追加的现有逻辑。
- Produces: 更新后的 `RICH_MEDIA` 字符串（包含 `[!NOTE]`、`stats`、`steps`、`compare` 的简明语法说明与上限，按规格 §7）；新 ignored 测试 `webview2_renders_the_style_blocks`（名字自定）证明 DOM 行为。

- [ ] **Step 1:** 在 `src/chat.rs` 的 `RICH_MEDIA` 末尾追加入规格 §7 的说明（可微调措辞但必须保留所有语法名/字段/上限/「只写合法 JSON、字段里不要 HTML/Markdown、失败回退原文」）；更新/新增 `chat.rs` 测试断言 `RICH_MEDIA` 含 `stats`、`steps`、`compare`、`[!NOTE]`，并且 Translate 的 `messages(...)` 不含这些块说明。
- [ ] **Step 2:** 在 `src/main.rs` 的 `webview_tests` 新增 ignored 测试：挂 `design::chat_page` + `full::reply(&render::cited_markdown(...), &[], "rich-run", None, None)`，正文包含合法规格的四种块 + 一个坏 JSON 的 stats + 字段内 `<script>alert(1)</script>` 文本；等 `enhanceRich` 可用执行一次，轮询直到 `.stat-card` 等就绪；断言：合法 stats/steps/compare 到 `ready`、坏 stats 到 `failed` 且 `.rich-fallback` 含原文、`.stat-card` 数量和 `textContent` 正确（数字 value 变字符串）、`data-tone`/`data-state`/`data-side` 正确、坏 tone/state 回退默认值、`callout` 标题 `参考 [1]` 的非链接文本正确、模型字段里的 `<script>` 未变成真实元素；样式块外的 `callout` 可被 `querySelectorAll('.callout')` 数到。注意 `evaluate_script_with_callback` 对字符串结果会再 JSON 编码一次（参见现有 chart 测试）。测试用 `WEBVIEW2_USER_DATA_FOLDER` 隔离，跑 `cargo test --locked webview2_renders_the_style_blocks -- --ignored --nocapture` 验证 PASS。
- [ ] **Step 3:** 更新文档：`README.md`（功能/富内容说明）、`docs/产品需求.md`、`docs/技术设计.md` 加入四种块的语法与行为、提示词约定、白名单变更、样式来源。不要重复整篇规格；保持现有文风与中文标点。
- [ ] **Step 4:** 最终验证：
  - `cargo test --locked`（全量，包含新单测；应为 297+ 新测试 passed / 0 failed / 21 ignored，ignored 数按新增测试调整）。
  - `cargo check --locked --all-targets`（不新增 warning；4 个既有 dead_code 可保留）。
  - 新 ignored WebView2 测试单独 `-- --ignored --nocapture` 通过；如可行再跑 `webview2_mounts_the_desktop_pages` 等既有 ignored 确认无回归。
  - `node --check assets/rich.js`；`git -c core.whitespace=cr-at-eol diff --check`；`git status` 核对只含预期文件与三个 untracked 规格/计划文档。
  - 临时预览/诊断文件不入库，留在 `D:\AI Tool\target-build\tmp` 或删除。
- [ ] **Step 5:** `git add src/chat.rs src/main.rs README.md docs/产品需求.md docs/技术设计.md && git commit -m "docs(rich): describe style blocks and pin their rendering"`。
- [ ] **Step 6:** 若全量测试/检查发现回归，先修复再重跑，不提交失败状态。

### 最后：评审与交付

- [ ] 全部提交后检查 `git log --oneline -6`、`git diff --stat e48da97..HEAD`（仅预期文件）。
- [ ] 派一个只读评审 subagent 按本计划/规格审 diff；按发现修复（新增测试先 RED）并重跑全量；复审只限修复项。
- [ ] 停旧 selection-spike → `cargo build --release --locked` → 启动新 exe（WorkingDirectory `D:\AI Tool`）→ 向用户汇报新语法示例、验证结果与限制。
