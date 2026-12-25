# 设计与实施记录（superpowers）

这里按日期保存 `specs/`（设计）与 `plans/`（实施计划），是当时的工作记录，**不是现行说明书**。现行说明以根目录 [README](../../README.md)、[技术设计](../技术设计.md)、[产品需求](../产品需求.md) 与 [开发交接](../开发交接.md) 为准。

- 越早的记录越可能只描述迁移前（wry / Win32 窗口、单 JSON 会话）的状态；各文顶部有「历史提案 / 已实施 / 偏差」注记的，以注记为准。
- 存储格式、配色令牌、窗口壳的现行单源分别是 `src/vault.rs`、`assets/ui.css` + `src/theme.rs`、`src/shell.rs`。
- 2026-12-06 ~ 12-08 的完整窗口/会话接入旧稿已删除，可在 git 历史中查看。

| 日期 | 设计 | 计划 | 现状 |
| --- | --- | --- | --- |
| 12-16 | [新对话按钮](specs/2026-12-16-panel-new-conversation-design.md) | [计划](plans/2026-12-16-panel-new-conversation.md) | 当时功能；小窗「新对话」仍在 |
| 12-17 | [搜索流程状态](specs/2026-12-17-search-live-status-design.md) | [计划](plans/2026-12-18-search-live-status.md) | 已被工作链（12-18）取代 |
| 12-18 | [按轮模式与 rig-agent](specs/2026-12-18-turn-mode-rig-design.md) | [rig-agent 内核计划](plans/2026-12-18-rig-agent-core.md) | 已实施；后续多轮扩充见技术设计 |
| 12-20 | [Aurora Glass](specs/2026-12-20-aurora-glass-design.md) | [计划](plans/2026-12-20-aurora-glass.md) | 历史提案；紫色配色/640px/无 Acrylic 已被取代 |
| 12-20 | [回答样式增强](specs/2026-12-20-output-rich-styles-design.md) | [计划](plans/2026-12-20-output-rich-styles.md) | 已实施；比设计多了 completion guard 与主题重渲染 |
| 12-20 | [工具与审批（网页读取）](specs/2026-12-20-tools-and-approval-design.md) | — | 已实施；审批方式后改为随会话保存 |
| 12-21 | [Office/PDF 工具](specs/2026-12-21-office-pdf-tools-design.md) | [计划](plans/2026-12-21-office-pdf-tools.md) | 已实施 |
| 12-21 | [审批随对话走](specs/2026-12-21-permission-per-conversation-design.md) | [计划](plans/2026-12-21-permission-per-conversation.md) | 已实施 |
| 12-21 | [本地文件工具](specs/2026-12-21-rig-tools-design.md) | [计划](plans/2026-12-21-rig-tools.md) | 已实施 |
| 12-21 | [终端工具](specs/2026-12-21-terminal-tool-design.md) | [计划](plans/2026-12-21-terminal-tool.md) | 已实施 |
| 12-21 | [Tauri 2 迁移](specs/2026-12-21-tauri-migration-design.md) | [计划](plans/2026-12-21-tauri-migration.md) | 已实施，有多处偏差（托盘仍自绘、无 opener、保留 wry 测试宿主等），见设计文顶部 |
| 12-25 | [多供应商与多模型](specs/2026-12-25-multi-provider-design.md) | [计划](plans/2026-12-25-multi-provider.md) | 已实施；设置页为供应商卡片 + 模型选择弹窗，探测按钮测当前草稿默认模型 |
