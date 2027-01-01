# 数学公式渲染与 LaTeX 复制实施计划

对应设计：[2027-01-01-math-rendering-design.md](../specs/2027-01-01-math-rendering-design.md)
日期：2027-01-01
环境：`export CARGO_HOME=C:/rust/cargo RUSTUP_HOME=C:/rust/up PATH=/c/rust/cargo/bin:$PATH`，工作目录 `D:/AI Tool`。日常命令 `cargo test --locked`、`cargo build --locked`。

## Task 1：资产与注入

- 文件：`assets/vendor/mathjax-tex-svg.min.js`、`assets/vendor/LICENSE-mathjax.txt`、`src/shell.rs`、`src/main.rs`。
- 步骤：
  1. 从 MathJax 4.1.3 npm 包复制 `tex-svg.js` 与 `LICENSE`，核对大小与 SHA-256（设计 §4.5）。
  2. `shell.rs` 增加 `pub(crate) fn mathjax_script() -> String`：先写 `window.MathJax` 配置，再把 bundle 包进 `documentElement` 就绪判断。
  3. Tauri 与 wry 两处初始化脚本都按 highlight → echarts → mermaid → MathJax → `math.js` → `rich.js` 顺序注入。
- 验证：`cargo build --locked`；检查两个注入点都含新脚本。

## Task 2：服务端扫描与渲染

- 文件：新增 `src/math.rs`，修改 `src/main.rs`（`mod math;`）、`src/render.rs`。
- 步骤：
  1. 先写 `src/math.rs` 单测（RED）：`$…$`、`$$…$$`、`\(…\)`、`\[…\]`、display 环境、math 围栏、表格内公式、未闭合保持原文、转义/货币不解析、行内代码与普通围栏跳过、`<script>` 转义。
  2. 实现 `protect` / `restore`（设计 §4.1）。
  3. `render.rs::cited_markdown` 接入 protect/restore；补 `render.rs` 层单测：公式进入 `<span class="math …">`、不含 HTML 注入、既有 chart/mermaid 围栏测试仍通过。
- 验证：`cargo test --locked math::`、`cargo test --locked render::`。

## Task 3：前端渲染与复制

- 文件：新增 `assets/math.js`，修改 `assets/ui.css`。
- 步骤：
  1. 实现 `enhanceMath`（MathJax 4 同步 `typeset`、scratch、缓存、失败回退、幂等）。
  2. 实现 `window.mathCopyText` 与 `copy` 事件接管。
  3. `ui.css` 增加 `.math-display` 等最小样式。
- 验证：无头 Chrome 临时页（不入库）验证渲染状态与复制输出。

## Task 4：接入流式与工具栏复制

- 文件：`src/design.rs`。
- 步骤：
  1. `followUpdate` / `prependTranscript` 调用 `enhanceMath`。
  2. `followUpdate` 增加 `.math` 已渲染节点复用。
  3. 逐字渐入改用跳过 `.math` 的文本段（`tokenText` / `tokenSegments`），保证渲染前后键一致。
  4. `copyReply` 改用 `window.mathCopyText`。
- 验证：`cargo test --locked`；`cargo build --locked`。

## Task 5：文档与收尾

- 文件：`README.md`（回复能力条目补公式与复制说明）。
- 验证：全量 `cargo test --locked` 通过；`git status` 核对只含预期文件；本地提交（不推送、不发布）。

## 验收清单

- [x] 单测覆盖各定界符、环境、围栏、排除规则与 XSS。
- [x] 无头 Chrome 中公式渲染为 SVG 且 `data-math-state=ready`。
- [x] 复制函数与选区 copy 输出 `$…$` / `$$…$$`。
- [x] 既有 render/full/design 相关测试通过。
- [ ] 未覆盖项明确声明（真实 WebView2 交互、完整窗口真机视觉效果）。
