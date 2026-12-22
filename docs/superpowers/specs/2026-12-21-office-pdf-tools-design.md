# Office / PDF 文档工具设计（2026-12-21）

状态：已实施（2026-12-22 注）。

用户要求「为这个 agent 添加读写更改 office 和 pdf 的能力，独立完成」。需求已由用户
直接确认，不再设设计审批门；由实现者直接落盘并验证。本文记录技术选择与行为口径。

## 目标

AI Tool 的 agent 可以在用户电脑上读取、创建、修改四类文档：

- Word：`.docx`
- Excel：`.xlsx`
- PowerPoint：`.pptx`
- PDF：`.pdf`

全部纯 Rust 实现，不依赖本机 Office / LibreOffice / 外部可执行文件。范围限于文本、
段落、表格与基础页面操作；不做版式保真、OCR、加密文档、宏、图表/图片编辑。

## 四个工具

工具名与 `action`：

| 工具 | read | create | edit |
| --- | --- | --- | --- |
| `docx` | 正文转 Markdown 文本 | `markdown` 生成 `.docx` | `replace` 文本替换、`append` 追加 Markdown |
| `xlsx` | 各工作表为二维字符串数组 | `sheets` 生成 `.xlsx` | `set_cells` 改单元格、`add_sheets` 加表、`rename_sheet` 改表名 |
| `pptx` | 每页文本、表格、备注 | `slides`（title + bullets）生成 `.pptx` | `append_slides` 追加页、`remove_slides` 删页 |
| `pdf` | 提取文本与页数 | `markdown` 生成 `.pdf` | `merge` / `split` / `rotate` / `watermark` |

公共参数：

- `action`：`read` / `create` / `edit`（必填）。
- `path`：目标文件；绝对路径，或相对用户主目录（`~` 也代表主目录，与文件工具一致）。
  扩展名必须匹配工具（不分大小写）。
- `create` 不覆盖已存在的文件，除非 `overwrite: true`。
- 读取结果截断到 20,000 字符并标 `truncated`；文件写结果返回 `{ "ok": true, "path": ... }`。
- 所有错误用 `{ "error": "…" }` 返回，不 panic、不泄露系统路径以外的环境信息。

`docx` create/edit 的 Markdown 支持：`#`~`######` 标题（Heading1..6）、`-`/`*` 无序项
（以 `• ` 段落呈现）、管道表格（连续 `|` 行，分隔行跳过）、普通段落；代码围栏标记忽略。
`docx` edit 的 `replace`: `[{"from":"…","to":"…"}]`，`append`: Markdown 字符串追加到文末。
读取用 `to_markdown()`（标题、表格都在）。

`xlsx` create: `sheets: [{"name":"Sheet1","rows":[[…]]}]`，单元格支持字符串/数字/布尔/null，
数字按 JSON number 存储；字符串以 `=` 开头存为公式。read 输出
`{"sheets":[{"name","row_count","column_count","rows":[[…]]}]}`，公式以 `=…` 文本给出。
edit 的 `set_cells: [{"sheet":"Sheet1","cell":"A1","value":"…"}]`；`add_sheets` 结构同
`sheets`；`rename_sheet: {"from","to"}`。

`pptx` create/edit 的 slide：`{"title":"…","bullets":["…","…"]}`。读取输出
`{"slides":[{"index":1,"text":"…","notes":"…"}]}`（`text` 为该页所有 `<a:t>` 文本按行拼接，
含表格单元格；`notes` 为备注页文本，没有则为 null）；`remove_slides` 是 1-based 页号数组
（降序删除）。`pptx` 修改仅支持整页增删，不做逐文本替换。
实现说明：pptx-rs2 0.5 的 `ShapesMut::add_textbox` 返回与幻灯片脱钩的副本（推入的是克隆），
之后用 `text_frame_mut()` 改文字不会写回；`Slides::iter` 暴露私有 `SlideEntry`，crate 外无法
访问。因此写入用 `add_textbox_with_text`（先写文字再克隆），不支持字号/加粗等富格式；
读取用 zip + roxmltree 直接解析 `ppt/slides/slideN.xml` 与 `ppt/notesSlides/notesSlideN.xml`。

`pdf` create 用 `markdown`（`font_size` 可选，默认 11）经 pdfrs 排版生成。`edit` 每次只做
一种操作（同时给多类参数报错）：`sources`（合并到 `path`，`path` 为新输出，受 `overwrite`
约束）；`start`+`end`（把 `path` 第 start..=end 页 1-based 闭区间拆出并覆盖 `path`）；
`rotation`（90 的倍数，旋转 `path` 并覆盖）；`watermark`（`opacity` 默认 0.2，覆盖 `path`）。
`path` 始终是目标文件，不存在 `operation` / `source` / `pages` 参数。read 用 pdfrs
`extract_text` 提取全篇文本（不返回页数）；结果为空或失败时回退 `pdf_extract::extract_text_by_pages` 按页提取并返回 `pages`。`docx` / `pdf` 的 read 另支持 `offset` / `next_offset` 续读（见本文修订与现行实现）。

PDF 中文：`pdfrs` 的 Unicode 字体通过进程环境变量 `PDFRS_UNICODE_FONT_PATH` 指定。
`main()` 开头与 `PdfTool::run` 都调用 `pdf_tool::configure_unicode_font()`（`Once`），在未设置时按平台查找常见 CJK 字体
（Windows: msyh.ttc / simhei.ttf / simsun.ttc / Deng.ttf；macOS: Arial Unicode / PingFang；
Linux: Noto Sans CJK / wqy），设置该变量；找不到则退回 pdfrs 默认（非 CJK 可以，中文可能缺字）。

## 接入现有链路

- 在 `chat::build_runner` 的 `fetch_offered` 分支（Chat/Explain/Search 回合）注册四个工具，
  并追加 `OFFICE_TOOLS_GUIDANCE` 指引（简述 action 与路径规则）。
- 审批：走同一个 `ApprovalGate`。`approval_detail` 对四个工具显示
  `"{动作}：{path}"`（读取/创建/修改），不贴正文。`auto_approval_request` 沿用默认
  2000 字符裁剪（参数 JSON 的 action/path 在前，足够判断）。
- 工作链：`tool_event_name` 放行四个名字；`full::tool_label` 映射到
  「处理 Word 文档 / 处理 Excel 表格 / 处理 PPT 演示文稿 / 处理 PDF 文档」，状态后缀
  “中…/完成/失败”自然拼读；图标复用现有集合（book / folder / download / clip）。
- 新增模块：`docx_tool.rs`、`xlsx_tool.rs`、`pptx_tool.rs`、`pdf_tool.rs`、`documents.rs`
  （路径解析、读截断、大小限制、错误 JSON、`action` 枚举）；`main.rs` 注册 `mod`。
- 每个工具实现 `rig_core::tool::Tool`（`NAME`、`Args`、`Output=String`、`Error=Infallible`），
  返回 JSON 字符串；与 `terminal.rs` 相同模式。测试放在各模块 `#[cfg(test)] mod tests`。

## 依赖

- `zavora-docx = "0.2.0"` — DOCX 读写、Markdown 导出、文本替换/追加。
- `umya-spreadsheet = "4.0.0-beta.1"` — XLSX 读取/写入/改单元格/加表。
- `pptx-rs2 = "0.5"`（`use pptx_rs::…`）— PPTX 打开/新建/保存/加页/删页/文本读取。
- `pdfrs = { version = "0.2.3", default-features = false }` — PDF 文本提取、Markdown→PDF、
  合并/拆分/旋转/水印。
- `zip = { version = "8.6", default-features = false, features = ["deflate"] }` +
  `roxmltree = "0.21"` — 仅用于 pptx 的 OPC 包读取（`Slides::iter` 的条目类型私有）。

## 验证

- 各模块单测：创建→读取往返、修改生效、错误路径、创建不覆盖、截断、guidance/审批详情；
  pdf 另测 split/rotate/watermark 与 Windows 中文往返。
- `cargo test --locked` 全绿、`cargo check --locked --all-targets` 无新增警告、
  `git diff --check`、release 构建。
- 文档：README、docs/产品需求.md、docs/技术设计.md。

## 非目标

- 不启动 Office 应用；不保留/修改复杂样式、图表、图片、批注；不解析扫描件 PDF；不处理加密文件。
- pptx 文字无字号/加粗（pptx-rs2 0.5 的限制）；`xlsx` 读取上限 200 行 × 60 列（超出标 truncated）；
  `documents` 读取内容上限 20,000 字符。

## 修订（2026-12-21 晚，实测修复）

- 实测对比 `Manuscript_Revised.docx` 与 `s41598-026-62705-x (1).pdf` 时，`pdfrs::pdf::extract_text` 对该 Springer Nature 出版 PDF 返回空串（`pdfrs OK chars=0`），模型随后改走终端命令并撞到 6 次模型请求上限。
- `pdf` 读取：先 `pdfrs::pdf::extract_text`；为空或报错时回退 `pdf_extract::extract_text_by_pages`（14 页 / 68,400 字符，另有 `pages` 字段）；用 `catch_unwind` 隔离 pdf-extract 解析 pdfrs 生成文件时的 panic（两份合并测试样本会 panic）；两者都无文本时报错而非返回空结果。新增依赖 `pdf-extract = "0.12"`。
- 分页：`documents::read_ok_from(path, text, offset, extra)` 返回 `offset`、`total_chars`、`next_offset`；`docx` 与 `pdf` 的 read 接受 `offset` 续读（实测 docx 64,158 字符、PDF 68,400 字符）。
- `MAX_AGENT_TURNS` 6 → 12，避免长文档对比这类多轮工具调用过早触顶；用户实测「根据论文总结一个 PPT」仍在 12 次触顶后，进一步调到 **100**（只作防死循环保险丝）。
- 验证：`cargo test --locked` 370 passed / 0 failed / 36 ignored；ignored 契约测试通过。
