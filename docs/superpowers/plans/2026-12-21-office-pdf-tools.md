# Office / PDF 工具实现计划（2026-12-21）

设计：`docs/superpowers/specs/2026-12-21-office-pdf-tools-design.md`

有序任务（TDD：先测试 RED，再实现 GREEN）：

1. **公共层 + 依赖**：添加 zavora-docx / umya-spreadsheet / pptx-rs2 / pdfrs 依赖；
   新建 `src/documents.rs`（resolve_path、read 截断、错误 JSON、`Action` 解析、写前覆盖检查、
   字符/大小限制）；`main.rs` 声明 `mod documents; mod docx_tool; mod xlsx_tool; mod pptx_tool; mod pdf_tool;`。
   测试：路径解析、错误 JSON、截断。
2. **docx**：测试（create→read 往返、标题/表格、replace/append、不覆盖已有文件、扩展名校验）；
   实现 `DocxTool`（zavora-docx）。
3. **xlsx**：测试（create→read、set_cells、add_sheets、rename_sheet、公式）；实现 `XlsxTool`（umya）。
4. **pptx**：测试（create→read、append_slides、remove_slides、notes?）；实现 `PptxTool`（pptx-rs2）。
5. **pdf**：测试（markdown→pdf→extract_text 往返 ASCII + Windows 中文、merge、split、rotate、
   watermark、错误）；实现 `PdfTool`（pdfrs）+ `configure_unicode_font()`，在 `main()` 开头调用。
6. **接入**：`chat.rs` 常量（DOCX_TOOL 等 4 个 + `OFFICE_TOOLS_GUIDANCE`）、`build_runner` 注册、
   `approval_detail`、`tool_event_name`；`full.rs::tool_label` + icon；补充 chat/full 测试。
7. **验证与文档**：`cargo test --locked`、`cargo check --locked --all-targets`、`git diff --check`、
   release 构建；README / docs/产品需求.md / docs/技术设计.md；提交；报告。

状态：全部完成（2026-12-21）。实现偏离与裁定见 ledger `.superpowers/sdd/2026-12-21-office-pdf-tools/progress.md`：pptx 读取改用 zip+roxmltree、写入用 `add_textbox_with_text`（pptx-rs2 0.5 的 `add_textbox` 副本不同步）；pdf edit 按参数自动判定操作种类，不用 `operation/source/pages`。
