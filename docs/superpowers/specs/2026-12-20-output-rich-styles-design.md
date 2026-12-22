# 回答样式增强（提示块、语义卡片与排版）设计

日期：2026-12-20
状态：已实施（原为「待评审」；2026-12-22 注：实现比本文多两处——流式中途未闭合的 JSON / Mermaid 围栏由 completion guard 延后，主题切换时 `window.rethemeRich` 用新令牌重渲染图表与 Mermaid，详见 `assets/rich.js`）。
范围：在已有「图文并茂」（ECharts、Mermaid、语法高亮、图片）之上，增强回答的排版与结构化展示。本文不改变意图路由、会话结构、`rig-agent` 流程或左右窗口的布局。

## 1. 目标与非目标

用户提出的目标：**「还可以有更多样式吗？我希望他的输出更加的丰富多彩，更加的好看。」** 在三个方向中用户选择了「语义块 + 排版增强」——先用少量真正提升可读性的结构化块（提示、关键数字、步骤、对比），再打磨现有 Markdown 的观感。

要做：

1. 模型可以用轻量语法输出四种提示块/卡片：callout、`stats`、`steps`、`compare`。在完整窗口、快捷窗口和划词结果窗一致渲染。
2. 在现有 Aurora 令牌上增强 Markdown 排版：标题、引用、列表、行内代码与代码块、表格、链接、图片、分隔线、`mark`/`kbd`/`details`。
3. ECharts 未显式指定颜色时使用设计令牌的默认色板与 tooltip/坐标轴文字颜色，让默认图表与深浅主题协调；不改变图表 JSON 契约。
4. 在 `RICH_MEDIA` 提示里告诉模型这些语法的准确写法、字段和克制使用要求。
5. 坏块一律维持现有行为：回退为原文代码块并说明失败，不空白、不报错、不吞内容。

不做：

- 不做可切换的回答主题（方向③，留待以后）；不加重设/设置项。
- 不新增全局颜色令牌，不改 `theme.rs`；新样式从现有令牌与 `color-mix()` 派生。颜色不按具体数值单独写死（渐变透明端点、data URI 图标除外）。
- 不改 ECharts/Mermaid/highlight.js 版本与加载方式，不引入前端构建、不新增依赖。
- 不开放 SVG、iframe、内联事件、`style` 属性给模型；callout 图标用 CSS `mask` + data URI，卡片由 `rich.js` 以 DOM API + `textContent` 生成。
- 不新增对话模式、不算术/LaTeX、不做发音/导出，不改模型温度/采样参数，不改 `Turn`/`vault` 结构。
- 不改现有图表、图片、Mermaid 的围栏语法与回退文案。

## 2. 现状（设计依据）

- 渲染入口：`src/render.rs::markdown` / `cited_markdown`。`pulldown-cmark` 开启 `ENABLE_STRIKETHROUGH | ENABLE_TABLES`，`SoftBreak → HardBreak`；围栏的首个词（大小写不敏感）匹配 `chart`/`mermaid` 时替换为 `rich_block()` 生成的 HTML，其余走普通代码块。
- `rich_block(language, source)` 产出 `figure.rich-block[data-rich][data-rich-state="pending"] > div.rich-body + pre.rich-fallback + figcaption.rich-status`。`assets/rich.js` 在本地脚本就绪后把 chart/mermaid 做成 ready，失败置 `failed`。ECharts 初始化已在 `main.rs::build_view_at` 中包进函数、等 `document.documentElement` 存在或 `DOMContentLoaded` 再执行（提交 `356ceaf`）；本次不要破坏这层保护。
- 白名单：`src/render.rs::safe_html` 决定保留的标签/属性；callout 与三个新围栏需要扩展的值见 §4。
- `safe_html` 只在 `needs_filter` 为真时才运行（有引用、原始 HTML、链接/图片时）；新块本身是本地生成的固定结构，新增值仅用于这些固定结构。
- 提示词：`src/chat.rs` 的 `RICH_MEDIA`（约 83 行，非 Translate 回合追加）已说明 chart/mermaid/图片的约定；`IMAGE_GUIDANCE`（约 89 行）管 image_search。
- 样式：`assets/ui.css` 使用 `light-dark()` 颜色令牌（`--ink`、`--surface-raised`、`--line`、`--brand*`、`--data*`、`--ok*`、`--warn*`、`--danger*` 等）、`--radius-*`、`--shadow-*`、`--ease-*`、`--font-*`。两窗共用同一套 `.response` 规则；小窗宽度可到 320px。`.response` 现有 h1–h3、blockquote、列表、表格、行内/块代码、链接、图片、`.rich-block` 规则；`.response .callout` 是未使用的遗留样式。
- 没有针对新卡片/提示块的 JS 测试设施；DOM 级验证走现有 ignored WebView2 挂载测试（`main.rs` 的 `webview_tests`，已有 `webview2_mounts_the_desktop_pages`、`webview2_renders_a_fenced_chart_block`）或 headless Edge 临时预览（不入库）。`evaluate_script_with_callback` 的字符串结果会被 JSON 再编码一次，解析需注意。

## 3. 方案选择

- **A. 只增强 Markdown 观感**：改动小，但表达形式仍只有段落/表格/代码，用户要的「丰富多彩」有限。
- **B. 语义块 + 排版增强（采用）**：默认仍是普通 Markdown；只在确实提升可读性时使用四种块。提示块用引用语法，结构卡片用 JSON 围栏。渲染失败回退原文，安全边界不变。
- **C. 多套回答主题**：最能改变观感，但要多套主题令牌、切换入口与持久化，超出本次范围。

块内呈现方式的选择：

- callout 用 Markdown 引用语法（`> [!NOTE]`），因为引用语法模型熟悉、天然容纳多段正文；不用 JSON。
- `stats`/`steps`/`compare` 用 JSON 围栏：有字段与类型约束，便于校验和回退；不用新的 Markdown 扩展或行内指令（`pulldown-cmark` 不支持，且会与强调/链接语法冲突）。
- callout 在 Rust Markdown 转换阶段识别（与引用同一次解析）；三个卡片在 `rich.js` 里用 DOM 创建（与 chart/theme 同一条「本地渲染 + 失败回退」路径）。不把模型字符串拼进 `innerHTML`。

## 4. 语法与行为

### 4.1 Callout（提示块）

语法（只在 blockquote 内容开头识别）：

```markdown
> [!NOTE]
> 这里是正文，可以有多段、列表、代码、引用、图表。

> [!TIP] 先保住正在跑的任务
> 正文……
```

- 类型（大小写不敏感）：`NOTE`、`TIP`、`IMPORTANT`、`WARNING`、`DANGER`。默认标题依次是「说明」「提示」「重要」「注意」「警示」。`CAUTION` 不是必须支持的类型；不认识的类型按普通引用渲染原样文本。
- 首行 `[!TYPE]` 后可跟自定义标题（同一行剩余文字）。标题取该行行内事件的**纯文本内容**：按顺序拼接 Text 与 Code 事件的文字，强调/删除线/行内代码等标记本身不显示；标题不解析链接、图片与引用角标（只做 HTML 转义，不经过 `append_citations`）。例如 `[!NOTE] 参考 [1]` 的标题就是「参考 [1]」，不会变成引用链接。压成单空格并截到 60 字符；空则用默认标题。
- 正文是首行之后的全部引用内容，按普通 Markdown 递归渲染（含引用、列表、代码块、`chart`/`mermaid`/`stats` 等围栏、引用角标）。`[!TYPE]` 行本身不作为正文。
- 只把 **blockquote 的第一个段落** 的这一行当作标记；出现在正文中间或代码围栏里的同样文本不算。嵌套引用里的 callout 也要能工作；递归深度上限 8 层，超过按普通引用处理（防止病态输入）。
- 生成结构（固定）：

```html
<div class="callout callout-tip" data-callout="tip">
  <div class="callout-head">提示</div>
  <div class="callout-body">…递归渲染的正文…</div>
</div>
```

- 视觉：圆角卡片，左侧 3px 色条，顶部标题行带一个本地 SVG 图标（CSS `mask`，`currentColor`），正文用普通文字色。类型→令牌：note=`--brand`/`--brand-soft`，tip=`--ok`/`--ok-soft`，important=`--data`/`--data-soft`，warning=`--warn`/`--warn-soft`，danger=`--danger`/`--danger-soft`。不要只靠颜色区分类型——标题与图标同时给出。图标可用 info、灯泡、星标、三角警告、叉圆等简单字形；不需要逐像素规定。
- 白名单需要接受：
  - `div` 的 class 新值：`callout callout-note`、`callout callout-tip`、`callout callout-important`、`callout callout-warning`、`callout callout-danger`、`callout-head`、`callout-body`；
  - `data-callout`（仅 `div`）值：`note|tip|important|warning|danger`。
  - 不新增标签。

### 4.2 `stats` 关键数字卡

围栏首词为 `stats`（大小写不敏感，沿用现有围栏匹配规则）。围栏内必须是一个 JSON 对象：

```json
{"items":[
  {"label":"首字延迟","value":"12 ms","note":"上一版 18 ms","tone":"positive"},
  {"label":"内存占用","value":"148 MB","tone":"brand"}
]}
```

- `items`：必须先是一个数组。逐项校验：**先跳过无效项，再取前 6 个有效项**；有效项为零（或不是数组）→ 回退。
- 每项必须是对象。`label` 必填且必须是非空字符串（截到 40 字符）；`value` 必填，必须是字符串或有限数字（数字转成字符串；截到 28 字符），字符串去空白后须非空；不满足的项无效、跳过。`note` 可选：只接受字符串（截到 80 字符，去空白后为空则不显示），类型不是字符串时忽略这个字段（按未提供处理）。`tone` 可选：只接受 `brand|positive|warning|negative`，否则按 `brand`。
- `value` 里的数字和单位按原文展示（渲染器不换算、不补单位）。
- HTML 由 `rich.js` 生成：容器 `.stats-grid`（CSS grid，`repeat(auto-fit, minmax(150px, 1fr))`），每张卡 `.stat-card[data-tone]`，内部 `.stat-label` / `.stat-value` / `.stat-note`。所有文本用 `textContent`。不做点击、不导数据。
- 视觉：圆角描边卡，顶部/角落有一小块按 tone 的柔和渐变光晕；label 小号大写字距，value 约 24px 粗体并用 tone 的渐变色文字（`background-clip: text`，同时保留可读的 fallback 色——`color` 先给 tone 色再设透明），note 小号 muted。tone→令牌：brand→`--brand/--brand-soft`；positive→`--ok/--ok-soft`；warning→`--warn/--warn-soft`；negative→`--danger/--danger-soft`。宽 420px 左右排 2–3 列，320px 排 1–2 列且不横向溢出。

### 4.3 `steps` 步骤条

```json
{"steps":[
  {"title":"确认需求","body":"列出必须满足的行为","state":"done"},
  {"title":"写测试","body":"先让失败测试出现","state":"current"},
  {"title":"实现","state":"todo"}
]}
```

- `steps`：必须先是一个数组。逐项校验后**先跳过无效项，再取前 8 个有效项**；有效项为零（或不是数组）→ 回退。
- 每项必须是对象。`title` 必填，必须是非空字符串（截到 80 字符），否则该项无效、跳过。`body` 可选：只接受字符串（截到 300 字符；去空白后为空则不显示），类型不是字符串则忽略。`state` 可选：只接受 `done|current|todo`，否则按 `todo`。
- HTML：`<ol class="steps-list">`，每步 `<li class="step-item" data-state="…">` 内 `.step-badge`（显示从 1 开始的序号）与 `.step-content`（`.step-title`、可选 `.step-body`）。所有文本用 `textContent`，序号由渲染器生成。
- 视觉：左侧数字圆徽 + 中间竖向连接线（最后一项无连接线）；done 用 `--ok`（徽章填充 + 对勾/完成感），current 用 `--brand`（徽章渐变 + 光环），todo 用 `--ink-faint`/`--line`。title 粗体，body muted 小号。连接线用渐变从当前状态色淡出。无需时间或额外列。

### 4.4 `compare` 对比卡

```json
{"left":{"title":"SSE 方案","points":["实现简单","长连接占用"]},
 "right":{"title":"WebSocket 方案","points":["双向通信","需要心跳"]},
 "verdict":"单向推送选 SSE 就足够"}
```

- `left`/`right` 都必须是普通对象，且各有一个非空字符串 `title`（截到 40 字符）与一个**数组** `points`；任一侧缺少/类型不对 → 整块回退。
- `points` 逐项校验：只接受非空字符串，**先跳过空白或非字符串项，再取前 6 个有效项**，每条截到 120 字符；有效项为零 → 这一侧不合法（整块回退）。`verdict` 可选：只接受字符串（截到 200 字符，去空白后为空则省略），类型不是字符串则忽略。
- HTML：`.compare-grid`（`grid-template-columns: repeat(auto-fit, minmax(min(100%, 200px), 1fr))`），每侧 `.compare-side[data-side="left|right"]`，内部 `.compare-title`、`ul.compare-points > li`；`verdict` 单独一行 `.compare-verdict`（跨整行，brand 柔和底色/左侧色条）。
- 视觉：左卡用 brand 色系、右卡用 data 色系（不用绿/红，避免暗示好坏）；卡片有圆角与淡边框，标题行带浅色底，points 用与 side 对应的圆点 marker；宽度足够时并排，小窗自动上下堆叠，不横向滚动。

### 4.5 三个 JSON 块的公共规则

- 只识别围栏首个词：`stats`、`steps`、`compare`（大小写不敏感）。其它围栏保持代码块不变。
- 先用 `JSON.parse` 解析；语法错误、结构不符合上面的规则、渲染过程抛异常都走失败回退：`data-rich-state="failed"`，原 JSON 留在 `pre.rich-fallback` 里并显示失败文案（用现有 `rich.js` 的 `fail()` 路径）。文案建议：stats「数据卡片解析失败，已显示原文。」、steps「步骤解析失败，已显示原文。」、compare「对比卡片解析失败，已显示原文。」。
- 所有字符串先 trim 并把连续空白折叠为单个空格再截断；这些块里的字段按纯文本展示（不解析 Markdown/HTML）。模型若在字段里写了 Markdown 标记会按字面显示，提示词要它写干净文字。
- 上限与无效项的统一顺序：**先丢无效项，再取前 N 个有效项**。合法的、在上限内的字段不得静默丢失；超过上限按上面规则截断（截断不是失败）。类型规则：可选字段类型不对时按未提供处理（不导致整块失败）；必填字段类型不对时该项无效；`items`/`steps`/`points` 本身不是数组按对应块（或 compare 的那一侧）不合法。`value` 的有限数字只来自 JSON 数字，布尔值不算数字。
- 宽高：`figure.rich-block` 继续占满 `.response` 宽；ready 后 `.rich-body` 默认高度 `auto`。**把现有通用的 `[data-rich-state="ready"] .rich-body { height: 320px }` 限定为 `[data-rich="chart"]`**，并保留 Mermaid 的自动高度（必要时仅 `overflow-x:auto`），否则新的卡片会被硬塞成 320px 高。失败时 `rich-fallback` 与 `rich-status` 的现有显示规则不变。
- 无新数据库字段、无会话存储变化；重新打开历史会话时同一段 Markdown 再次被解析和渲染，结果一致。

## 5. Markdown 排版增强（只改 `.response` 作用域内规则）

只调整观感，不改 HTML 结构、不改解析选项；两种主题与三个窗口都要成立。

1. 标题：补 h1–h6 的字号/字重/行高与间距；h2 加一小段品牌渐变竖条（`::before`，`inline-block`，约 4×14px）作为层级提示；h4–h6 用稍小的字号或 muted 色。标题仍是普通流内元素，不新增锚点/复制按钮。避免渐变文字，保证可读。
2. 列表：`li::marker` 用 `--brand`（有序列表 marker 可略深）；保留现有缩进，不改变嵌套列表行为。
3. 行内代码：保留 `--code-bg`，补 1px 边与圆角，等宽字体不变。
4. 代码块：补 1px 边框、圆角与轻阴影；`pre` 的内边距/横向滚动保持。不做语言角标（不在本次范围）。
5. 表格：补表头渐变底、行分隔/斑马纹与 hover 高亮；保留圆角边框与横向滚动；不改变 `td/th` 的 `text-align` 白名单。
6. 链接：`--brand-strong`，下划线用柔和色，hover 变清晰；普通链接继续没有额外图标。
7. 图片：保留现有圆角/阴影，加一点上下间距；不改 `image_url` 的 https 限制。
8. 引用：把左 3px 实线换成 `linear-gradient(var(--brand), var(--brand-2))` 的边框图，保留 `--brand-soft` 底，圆角右角；callout 的样式优先（callout 是单独 class，不是普通 blockquote）。
9. 分隔线 `hr`：1px 渐变（两端透明、中间 `--line-strong`），去掉默认浏览器立体感。
10. `mark`：柔和品牌高亮底；`kbd`：小号键帽（浅底、边、圆角、等宽）；`details/summary`：summary 用粗体、指针手势与品牌色标记；`strong` 可用 650 字重（若当前已足够则不动）。`del` 等其它允许标签沿用基础样式。
11. `figure.rich-block` 的外框分两类：**chart / mermaid 保持现状**（1px 边框、玻璃底、12/14px 内边距、阴影与圆角）。**`stats` / `steps` / `compare` 不套外层玻璃框**——这三类的 `figure.rich-block` 只保留外边距与宽度（背景透明、无边框、无阴影、无内边距，用 `[data-rich="stats"]` 等选择器覆盖），卡片自身已有圆角描边。失败状态下 `pre.rich-fallback` 与 `figcaption.rich-status` 仍须按现有样式可读显示。不得出现「外层框 + 内层卡」的双层描边。

具体像素值留给构建者，但必须在 320/468/1440 宽度与浅/深主题下截图核对：无横向溢出、标题不挤、卡片不与工具栏/滚动条重叠。

## 6. ECharts 默认配色（不改 JSON 契约）

在 `rich.js` 渲染图表、`echarts.init` 与 `setOption` 之前，对解析出的普通对象补默认值。规则是：**只在模型已经给出的对象/数组元素里补缺失的叶子字段；缺失的整个 `tooltip`、`title`、`legend`、`xAxis`、`yAxis` 对象/数组不创建**（创建它们会开启原本没有的 tooltip、标题或坐标轴，属于行为变化）。唯一在缺省时于顶层创建的是 `color` 与 `backgroundColor`。模型显式写了的颜色/文字样式（非 `null`）保持不动。缺失的嵌套样式对象（如 `textStyle`、`axisLine.lineStyle`、`splitLine.lineStyle`）可以在对应已存在的节内创建，只为承载下面列出的颜色字段。`tooltip`/`title`/`xAxis`/`yAxis`/`legend` 可能是数组：对数组中的每个元素逐个应用，非对象元素跳过；已存在的嵌套对象只补缺少的叶子，保留模型已给的其它字段（如 `fontSize`、`formatter`）。

- `color` 缺省、不是数组或空数组：设为令牌色板六个颜色（`--brand`、`--data`、`--ok`、`--warn`、`--danger`、`--brand-2`），让默认多系列有区分度。
- `backgroundColor` 缺省：`transparent`（继承卡片底）。
- 顶层 `textStyle.color` 缺省（且 `textStyle` 已存在或需为它创建对象时）：`--ink-muted`；`title.textStyle.color` 缺省 `--ink`、`title.subtextStyle.color` 缺省 `--ink-muted`；`tooltip.textStyle.color` 缺省 `--ink`；`legend.textStyle.color` 缺省 `--ink-muted`。
- `tooltip` 节已存在时：`backgroundColor` 缺省 `--surface-raised`、`borderColor` 缺省 `--line`；不覆盖模型给的 `formatter` 等字段。
- xAxis/yAxis 节已存在时：`axisLabel.color` 缺省 `--ink-muted`，`axisLine.lineStyle.color` 缺省 `--line`，`splitLine.lineStyle.color` 缺省 `--line`；`legend.textStyle.color` 同样按缺省补。
- 颜色值必须解析成**具体色值**再交给 ECharts（`getComputedStyle` 对 `light-dark()` 令牌取色时，用临时元素读 `color` 等实际计算值，不能把 `light-dark(...)` 字符串直接传进去）。只解析一次并缓存；主题在窗口存续期间不变（当前应用没有运行时切换主题）。
- 不改 `option.series` 的数据、类型、标签；不改图表高度（320px）；tooltip 仍由 ECharts 生成（现有 `renderMode:'richText'` 保持），不拼模型 HTML。

## 7. 提示词约定（`src/chat.rs::RICH_MEDIA`）

在现有 `RICH_MEDIA`（仅非 Translate 回合追加）后补一段简明说明，建议内容如下（措辞可调，但下面的语法、字段名、上限与「只用真实内容」的要求必须准确）：

````text
需要突出重点或更清楚地组织回答时，可以少量使用这些结构（普通段落仍然是主体，不要每段都套）：
- 提示块：> [!NOTE]（说明）、> [!TIP]（提示）、> [!IMPORTANT]（重要）、> [!WARNING]（注意）、> [!DANGER]（警示），下一行起每行前加 > 写正文；同一个回答里建议不要超过 2 个。
- 关键数字卡：```stats 围栏，JSON 为 {"items":[{"label":"…","value":"…","note":"…","tone":"brand|positive|warning|negative"}]}，1–6 项；label/value 不超过 20 个字，note 可省略，tone 可省略。
- 步骤：```steps 围栏，JSON 为 {"steps":[{"title":"…","body":"…","state":"done|current|todo"}]}，1–8 步；title 必填，body/state 可省略。
- 对比：```compare 围栏，JSON 为 {"left":{"title":"…","points":["…"]},"right":{"title":"…","points":["…"]},"verdict":"…"}，每侧 1–6 个要点，verdict 可省略。
这些围栏内只写合法 JSON（用双引号，不要注释、尾逗号或 Markdown），字段里不要写 HTML 或 Markdown；只使用上面出现过的字段和取值。结构块渲染失败时会自动显示原文，不需要在正文里再解释一遍。
````

- 只对非 Translate 回合追加（沿用现有逻辑）；Translate 仍然「只输出译文」。
- 不根据用户请求强制开启某个块；是否使用由模型按内容决定。
- 现有 chart/mermaid/图片/普通代码的说明保留，顺序上新的块说明放在其后。
- 更新 `chat.rs` 里检查 `RICH_MEDIA` 的测试（如现有断言过整段文字则同步改），补一条断言包含 `stats`、`steps`、`compare` 三个围栏名与 `[!NOTE]`。

## 8. 安全与回退

- `safe_html` 仍然在渲染末端做白名单过滤。`callout` 生成的结构所需的 class/data 值按 §4.1 增加；图表/卡片所需 `data-rich` 值增加 `stats|steps|compare`。**不要**为方便而放开 `style`、`on*`、`svg`、`iframe`、`object`、`script` 或任意 `class`。
- callout 标题文本来自模型（截断、纯文本），必须经过 `escape`；标题不经过引用角标处理（见 §4.1）。正文继续走同一个事件渲染/safe_html 管道，引用角标逻辑不变。`[!TYPE]` 本身不输出到最终 HTML。
- 新卡片的字段全部 `textContent`，不 `innerHTML`；`data-tone`/`data-state`/`data-side`/class 由渲染器按白名单枚举设置，绝不把模型给的字段值直接当 class 或属性。
- 卡片解析失败 → 现有 `fail()` 路径：`data-rich-state="failed"`，原 JSON 在 `pre.rich-fallback` 内可见，`figcaption` 显示失败文案；不抛出未捕获异常，不影响同一条回答里的其它块。
- 围栏识别与原逻辑一致：语言取第一个词、大小写不敏感。`statsx` 等未知围栏仍是普通代码块。
- Callout 递归深度上限 8（超过当普通引用）；标题/字段长度上限见 §4；控制字符按空白处理；不要把无限增长的数据塞进 DOM。
- 不再向 `safe_html` 增加任何 URL 或事件属性；`href/src` 继续走现有 `web_url`/`image_url` 检查。

## 9. 涉及文件（预计）

- `src/render.rs`：Markdown 事件层的 callout 识别/生成、`stats|steps|compare` 围栏识别与 `data-rich` 值、`safe_html` 白名单扩展、单元测试。
- `assets/rich.js`：`stats`/`steps`/`compare` 的解析/校验/渲染与失败回退；ECharts 默认配色与 tooltip 默认值；更新 `enhanceRich` 调度与现有 `fail()` 复用。保持普通 `<script>` 可直接运行、无模块语法（现状如此）。
- `assets/ui.css`：callout、stats、steps、compare 的样式；Markdown 排版增强；`[data-rich-state="ready"] .rich-body` 的高度规则按图表/卡片区分；全程只引用现有令牌/派生色。
- `src/chat.rs`：`RICH_MEDIA` 文案与相关测试。
- 测试：`src/render.rs`（解析、白名单、回退、嵌套/引用），`src/chat.rs`（提示词），以及 `main.rs` 的 `webview_tests` 新增一个 ignored 的真实 WebView2 测试（挂一段同时含四种块、合法与非法 JSON 的 HTML，等 `enhanceRich` 后读 `data-rich-state`、节点数量/文本、确保模型文本里的 `<script>` 未变元素）。测试名与结构自定。
- 文档：`README.md`、`docs/产品需求.md`、`docs/技术设计.md` 中富内容/排版相关段落。设计文档本身不纳入版本库的说法沿用现状（仓库里前几篇规格也未跟踪）。
- 不动：`src/theme.rs`、`src/vault.rs`、`src/full.rs`、`src/design.rs`（除非为测试/样式挂载所必需）、`Cargo.toml`/`Cargo.lock`、`assets/vendor/*`。若发现 `.rich-block` 宽高规则在 `full.rs`/`design.rs` 页面模板里另有硬编码，按「最小必要」调整并记录。

## 10. 测试与验收

必须能演示/自动化：

1. **解析（`render.rs`）**：`> [!TIP]\n> 正文` 生成 `div.callout.callout-tip[data-callout="tip"]`，标题为「提示」，正文保留；`> [!NOTE] 自定义` 用自定义标题；类型大小写不敏感；`[!UNKNOWN]` 和普通引用不变成 callout；首行标记与正文在同一段落（无空 `>` 行）时正文不丢；callout 正文里可含列表、代码、引用角标与 `stats` 围栏；嵌套引用中的 callout 可用；极深嵌套不崩（按普通引用回退）。
2. **白名单（`render.rs`）**：生成的 callout/新卡片结构经 `cited_markdown` 有引用时不被误删；`<script>`、`onclick`、`javascript:` URL、`<svg>`、`<iframe>`、任意 `style` 仍被去掉；`data-rich` 伪造的未知值被去掉；模型原始 HTML 无法挂上 `data-rich-state="ready"`。
3. **围栏（`render.rs`）**：`stats`/`steps`/`compare` 围栏生成 `figure.rich-block[data-rich="…"][data-rich-state="pending"]`，`pre.rich-fallback` 内是转义后的原文；大小写不敏感；`unknown` 围栏仍为普通代码块。
4. **DOM（ignored WebView2 测试或等效 headless 验证）**：一页同时放 callout、stats、steps、compare（合法 JSON）和一个坏 JSON 的 stats：合法块到 `data-rich-state="ready"`，坏块到 `failed` 并保留原文；`.stat-card` 数量/文本正确（数字 value 被转字符串）、steps 状态正确、compare 两栏与 verdict 存在、callout 标题与正文存在；页面加载完成后执行一次 `enhanceRich()` 也应正常（已有测试的等待方式）。边界测试至少覆盖：先筛无效项再取上限、可选字段类型错误被忽略、必填字段类型错误导致该项跳过、`points` 非数组使 compare 回退、callout 自定义标题不生成引用链接。
5. **回归**：`cargo test --locked` 全量通过（当前 297 passed / 0 failed / 21 ignored，新增测试应增加通过数）；`cargo check --locked --all-targets` 不新增 warning（当前只剩 4 个既有 `dead_code`：`panel_page`、`messages_html_without_reasoning`、`session_messages`、`begin`）；`node --check assets/rich.js`；`git -c core.whitespace=cr-at-eol diff --check`（仓库文件是 CRLF，不要按默认 whitespace 规则误判）。
6. **视觉**：浅/深主题 × 完整窗（宽屏）/结果窗 468×600/快捷窗 320×320 下临时预览（不提交预览文件）检查四种块与 Markdown 排版：无溢出、无重叠、对比度可读；ECharts 默认系列色、tooltip、坐标轴在浅/深主题下协调；ignored 真机测试在 `WEBVIEW2_USER_DATA_FOLDER` 隔离下通过。
7. **文档**：README、`docs/产品需求.md`、`docs/技术设计.md` 记录新语法（含示例与失败回退）、提示词约定、白名单变更与主题配色来源；不改动旧图表语法说明。

完成定义：上述 1–5 自动化与 6–7 文档/验证完成，`cargo test --locked` 全量通过，改动只限于上述范围；本地提交（沿用本分支本地 commit 供评审的惯例，不 push/merge）。实现与验证完成后由新的只读评审者审一遍。

## 11. 留给构建者的实现细节

以下不影响行为与验收，由实现者决定：具体 CSS 像素/渐变与图标 SVG 路径、class 内部命名细节（§4 已给的数据属性/关键 class 除外）、JS 辅助函数拆分、测试名、是否复用/重命名已有 `fail()`。若有取舍涉及 §4 的语法、字段、上限、回退或 §5 的可读性目标，回本文更新后再实现。
