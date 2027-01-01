# 数学公式渲染与 LaTeX 复制设计

日期：2027-01-01
状态：已确认，待实施
范围：回答、工作流文本与历史消息中的数学公式渲染，以及复制回答时还原 LaTeX 源。本文不改变意图路由、会话结构、模型提示词与既有富块行为。

## 1. 目标与非目标

用户提出的目标：**回答里的数学公式要能渲染出来，并且复制出来的回答能直接变成 LaTeX 公式**；支持 `$…$`、`$$…$$`、`\(…\)`、`\[…\]`、常见 `\begin{环境}…\end{环境}` 与 ```` ```math ```` 围栏。

要做：

1. 服务端识别 Markdown 源里的公式，输出带原始 TeX 的占位元素；前端用随应用离线打包的 MathJax 4.1.3 tex-svg 渲染成 SVG。
2. 完整窗口、快捷窗口、划词结果窗一致；正文、工作流文本与历史消息都生效。
3. 工具栏「复制」与手动选中复制（Ctrl+C）时，公式还原为 `$…$` / `$$…$$`，其余文字保持纯文本。
4. 流式期间已完整的公式可渲染；未闭合的公式保持原文；不破坏逐字渐入动画，不因每批增量重复渲染已有公式。
5. MathJax 缺失或公式非法时保留原文，不空白、不报错、不吞内容。

不做：

- 不引入前端构建、不联网取库、不新增 npm 依赖；MathJax 以单个 JS 文件与许可证入库。
- 不要求模型必须输出公式，不改系统提示词；不提供公式编辑器、导出或设置项。
- 不保证全部 LaTeX 宏包，兼容范围以 MathJax tex-svg 默认包为准。
- 不改既有 ECharts / Mermaid / highlight.js / rich-block 行为，不改 `Turn` / `vault` 结构。

## 2. 现状

- 正文由 `src/render.rs::cited_markdown` 用 `pulldown-cmark 0.13` 转 HTML，仅启用 `ENABLE_STRIKETHROUGH | ENABLE_TABLES`，没有数学扩展；`\(` 的反斜杠会被 Markdown 当转义吃掉，`x_i` 的下划线会被当强调。
- 输出经过 `safe_html` 白名单（`src/render.rs` 的 `HtmlFilter`），再经 `wrap_tables`。白名单只放行固定类名与属性。
- 前端库以 `include_str!` 内嵌为 WebView 初始化脚本：`src/shell.rs`（Tauri，生产）与 `src/main.rs` 的 `build_view`（wry，旧路径）。现有 ECharts 因 WebView2 在 `<html>` 出现前执行脚本而用函数包裹、等 `documentElement` 就绪。
- 流式：`src/design.rs::followUpdate` 每批增量由服务端整段重生成 HTML，`patchLiveTranscript` / `syncResponsePart` 会替换 `.answer-text` 的 `innerHTML`；`figure.rich-block[data-rich-state="ready"]` 按原文复用，`enhanceRich` 重画；`revealTokens` 的逐字渐入以 `node.textContent` 为键、用 TreeWalker 包文本节点（只跳过 `svg`/`math` 内部）。
- 复制：工具栏 `copyReply` 读 `.answer-text.innerText`；手动 Ctrl+C 走 WebView 默认行为。

## 3. 方案选择

- **A（选定）：服务端识别 + MathJax 4 tex-svg**。单文件 1.85 MB，字体随 SVG 输出，不需要额外字体文件与自定义协议，离线内嵌最省事；LaTeX 兼容面最全。复制需自行处理工具栏与选区两条路径，但原始 TeX 存在占位元素上，处理直接。
- B：服务端识别 + KaTeX。渲染更快，但需额外打包 CSS 与约 20 个字体文件，内嵌麻烦；LaTeX 兼容是子集。复制可借助 copy-tex，但同样要处理工具栏与流式。
- C：纯前端 auto-render。不改 Rust，但公式进 DOM 前信息已丢，代码块易误判，流式重扫整页开销大，放弃。

## 4. 详细设计

### 4.1 源扫描 `src/math.rs`

- `protect(source) -> (String, Vec<Piece>)`：扫描 Markdown 源，把公式替换为私有区占位符 `\u{E000}M{index}\u{E001}`，返回受保护文本与 `Piece { tex, display }` 列表。
- 识别规则：
  - 行内 `$…$`：开 `$` 后非空白且非 `$`；闭 `$` 前非空白、后非数字；不跨行、内容非空。用于排除 `$5`、`$5-$6` 这类货币写法。
  - 行间 `$$…$$`：允许跨行，内容非空；未闭合保持原文。
  - `\(…\)`、`\[…\]`：对应行内/行间；未闭合保持原文。
  - `\begin{env}…\end{env}`：env 限于 `equation`、`equation*`、`align`、`align*`、`alignat`、`alignat*`、`gather`、`gather*`、`multline`、`multline*`、`flalign`、`flalign*`、`eqnarray`、`eqnarray*`、`displaymath`；到第一个同名 `\end{env}` 为止。
  - ```` ```math ````、```` ```latex ````、```` ```tex ```` 围栏（`~` 围栏同样）：整体作为行间公式，去掉末尾换行。
- 跳过：普通围栏代码块（`chart`/`mermaid`/普通代码等）、行内代码（成对反引号）、被奇数个反斜杠转义的定界符。
- 公式内容不参与 Markdown 解析（下划线、星号、反斜杠原样保留）。
- `restore(html, pieces) -> String`：在 `safe_html` 之后把占位符换回
  `<span class="math math-inline|math-display" data-math-state="pending" data-tex="…">原文</span>`；`data-tex` 与回退文本都经 `escape`。使用 `span` 而非 `div`，避免出现在 `<p>` 内时被浏览器改写结构。回退文本行内为 `$tex$`，行间为 `$$tex$$`。
- `render.rs::cited_markdown` 接入：先 `protect`，照旧解析、过滤，再 `restore`，最后 `wrap_tables`。占位符是普通文本，不会触发 `needs_filter`；生成的标签在过滤之后插入，内容已转义。

### 4.2 前端 `assets/math.js`

- 配置 `window.MathJax = { startup: { typeset: false }, svg: { fontCache: 'local' }, options: { enableMenu: false }, loader: { paths: { sre, mathmaps } } }`，由 `shell.rs::mathjax_script()` 在 bundle 之前写入；`[sre]`/`[mathmaps]` 显式给绝对地址（真机取 `location.origin`，`about:blank` 测试页回退 `http://aitool.localhost`），避免 a11y/speech 启动时 `new URL(相对路径, location)` 抛 Invalid URL。bundle 直接执行，不再包进函数（MathJax 自己在文档就绪后启动）。注入顺序：highlight → echarts → mermaid → MathJax（配置 + bundle）→ `math.js` → `rich.js`。
- `enhanceMath(root)`：收集 `root` 内 `data-math-state="pending"` 的 `.math`；MathJax 未就绪时每 50ms 重试（约 10s 后置 `failed`）。为每个待渲染公式建离屏 scratch（行内包 `\(…\)`，行间若以 `\begin{` 开头直接交给 MathJax，否则包 `\[…\]`），用同步 `MathJax.typeset(scratchList)`（实测 4.1.3 的 `typesetPromise` 在无头环境一直 pending）；结果写入目标并置 `ready`，按 `(display, tex)` 缓存 200 条，同源公式直接复用缓存；在途键去重。失败或无 MathJax 置 `failed` 并保留原文。重复调用只处理仍是 pending 的节点；对已 `ready`/`failed` 的元素幂等跳过。
- `window.mathCopyText(root)`：克隆 `root`，把每个 `.math` 换回 `$tex$` / `$$tex$$` 的文本节点，放入离屏容器读 `innerText`，保留段落与列表换行。
- 手动复制：`document` 的 `copy` 事件里，仅当选区位于 `.answer-text` 且与至少一个 `.math` 相交时接管；克隆 range（边界落在 `.math` 内时扩到整个 `.math`），替换公式为源文本后写入 `text/plain`。不含公式的选区不拦截，保留默认复制行为。
- 主题：MathJax SVG 用 `currentColor`，跟随现有浅色/深色令牌，不需要重绘。

### 4.3 `src/design.rs` 接入

- `followUpdate` 与 `prependTranscript` 在 `enhanceRich` 之后调用 `window.enhanceMath`。
- `followUpdate` 增加与 `rich-block` 相同的公式节点复用：补丁前按 `(display, data-tex)` 收集 `data-math-state="ready"` 的旧 `.math`，补丁后替换新 HTML 里同键的 `.math`；`force` / `resetSources` 时复用；避免每批增量重绘。
- 逐字渐入：`tokenState` 与 `wrapTokens` 改用跳过 `.math` 子树的文本（`tokenText` / `tokenSegments`），MathJax 渲染前后文本键不变，公式不参与渐入。
- `copyReply` 优先用 `window.mathCopyText(answer)`，否则回退 `innerText`。

### 4.4 样式 `assets/ui.css`

- `.math-display` 块级、居中、上下留白、可横向滚动；`.math mjx-container` 最大宽度 100%；待渲染/失败时保留原文即可，不额外加粗或隐藏。

### 4.5 资产

- `assets/vendor/mathjax-tex-svg.min.js`：MathJax 4.1.3 `tex-svg.js`，SHA-256 `23c036deccc0f2374834a47e4032e452419f3ac027bf17e17c104e2746b19f4c`，1,849,625 字节。
- `assets/vendor/LICENSE-mathjax.txt`：Apache-2.0 原文。

## 5. 验证

- `src/math.rs` 与 `src/render.rs` 单测：各种定界符、环境、围栏；代码块/行内代码/转义/货币不解析；XSS 转义；表格内公式；未闭合保持原文；富块围栏不受影响。
- `cargo test --locked` 全量通过；`cargo build --locked` 通过。
- 无头 Chrome 临时页（不入库）加载 `assets/math.js` + bundle，验证 MathJax 渲染出 `mjx-container/svg`、`data-math-state=ready`、复制函数输出 `$…$` / `$$…$$`、选区 copy 输出 LaTeX。
- 真实 WebView2 中的渲染与复制按仓库惯例列为真机验收（若本机可运行 ignored WebView2 测试则一并执行）。

## 6. 风险与回退

- MathJax 初始化依赖 `documentElement` 就绪；已用与 ECharts 相同的包裹规避。若 bundle 启动失败，`enhanceMath` 把所有公式置 `failed`，页面仍显示 TeX 原文。
- `$` 歧义按常见规则取舍；无法识别的写法保持原文，不猜测。
- 体积增加约 1.85 MB（未压缩内嵌）。
