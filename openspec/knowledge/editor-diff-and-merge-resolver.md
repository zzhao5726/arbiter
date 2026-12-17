# 界面布局、源码编辑、多仓 Diff 与冲突解决器（`editor-diff-and-merge-resolver`） 知识沉淀

| 属性 | 内容 |
|------|------|
| 仓库 | `arbiter` |
| 变更标识 | `editor-diff-and-merge-resolver` |
| 来源分支 | `main` |
| 归档分支 | `main` |
| 归档日期 | 2026-12-17 |

## 1. 极简界面布局与内嵌设置中心

- **主顶栏与主画布视图**（`crates/arbiter-app/src/main.rs`）：
  - 左侧：侧栏折叠开关（`⌘\` / `⌘B`）、`Project / Workspace` 面包屑与变更切换器。
  - 中部：`终端`（`MainTab::Swarm`）、`看板`（`MainTab::Board`）、`文件`（`MainTab::Code` / `Diff`）及动态 Luau 插件页签。
  - 右侧：测试风味徽标、更新状态胶囊、全局通知铃铛与行级批注草稿池徽标、`⌘P` 全局搜索按钮。
- **侧栏底栏与折叠 Mini Icon Rail**（`crates/arbiter-app/src/workspace_rail.rs`）：
  - 展开态底部固定「设置 (⚙)」（含更新蓝点）+ 最多 2 项用户可勾选排序的快捷图标（「Agent 配置」「会话管理」）；折叠态切换为竖排 Mini Icon Rail（顶展开 + 底快捷图标）。
- **5 项内嵌设置中心**（`crates/arbiter-app/src/settings_view.rs`）：
  - `通用与外观`（主题跟随系统/浅色/深色、界面字号、通知弹窗/提示音、侧栏固定项、AI 会话短标题与 AI 提交说明开关/Provider/模型配置）
  - `终端与快捷键`（字体、回退字体、字号、行高、连字、配色方案、WCAG 对比度、光标、Option as Meta、选中即复制、Shell Integration、自定义 Triggers）
  - `会话管理`（主画布会话中心：多维筛选、预览、一键恢复与批量清理）
  - `Agent 与协同`（15 款内置/扩展 CLI 与 OpenSpec CLI 安装/升级/卸载/版本探测）
  - `关于与更新`（三通道切换、手动/自动检查、下载进度、更新说明与一键安装重启）

---

## 2. 全局通知铃铛与行级批注草稿池（`orca_overlays.rs`）

- **全局通知铃铛**：聚合全部工作区的 Agent 完成、审批阻塞、终端响铃/`OSC 9/99/777` 通知与异常退出事件，附带 `项目名 / 工作区名`、会话标题与过滤 TUI 噪音后的终端末尾摘录；聚焦目标终端时自动抑制，同终端连续未读完成事件原地合并，支持应用内提示音、单条删除、清空、全部已读与点击一键瞬移定位目标工作区与终端。
- **行级批注草稿池（`InlineReviewDraft`）**：在源码视图与 Diff 视图点击行号/选区添加多条行级批注（自动记录仓库、路径、起止行号及 Diff 新旧侧/Commit 锚点），支持统一格式化投递给指定 `@agent` 或全部终端，并兼容联动看板任务审查打回。

---

## 3. 源码编辑、文档预览与全局搜索（`code_view.rs`、`search_replace.rs`、`mermaid_plugin.rs`）

- **多标签编辑与语法高亮**：基于 `gpui-kit` 集成 15 种 Tree-sitter 语法高亮，支持重名仓库路径消歧、防抖自动保存、未保存退出保护弹窗、文件树内联增删改、右键与 `⇧⌘C` 统一「复制路径/引用」二级菜单（文件名、相对路径、完整路径、`@` 引用等）。
- **查找替换与 Spotlight**：支持文件内查找替换（`⌘F` / `⌘⇧F`）与 Spotlight 全局弹窗（`⌘P` / `⌘K` 文件跳转、`⌘⇧F` / `Ctrl+Shift+H` 工作区全文正则搜索替换，支持捕获组与文件过滤）。
- **富文本与伴随终端**：Markdown/MDX 与 HTML 支持「预览 | 分栏 | 源码」三模式；Markdown 内置 `mermaid-rs-renderer` 纯 Rust 离线双主题渲染与全屏 Lightbox 拖拽/滚轮缩放；支持图片与二进制兜底预览；文件视图支持底部停靠（`DockedBottom`）与自由拖拽缩放悬浮窗（`FloatingCorner`）双模式伴随终端。

---

## 4. 多仓聚合 Diff、AI 提交说明与两层冲突解决器

- **三子视图与并发扫描**（`diff_view.rs`、`arbiter-git`）：文件视图内嵌 `文件 / 变更 / 历史` 切换，最多 6 线程并发扫描多仓工作区状态；支持文件/Hunk 选区级提交、提交历史按仓库/关键词筛选与一键 `Cherry-Pick` / `Revert`。
- **隔离无头 AI 提交说明生成**（`crates/arbiter-plugin/src/commit_ai.rs`）：支持在交付抽屉与变更视图自动/手动根据 Diff、分支、当前阶段及已完成任务生成中文提交说明；优先在 macOS `sandbox-exec`（Seatbelt）+ 代码签名校验 + 禁用工具特性下以隔离无头 `claude`/`codex`/`grok` 生成，受限或非受支持环境安全降级为本地中文业务域摘要兜底。
- **两层三栏分支合并与冲突解决器**（`merge_resolver_modal.rs`、`crates/arbiter-git/src/{merge,three_way}.rs`）：
  - 多仓分支管理支持统一或逐仓选择目标分支，合并前执行 `ff-only` 预同步检查（历史分叉即阻断）。
  - 支持「拉入当前分支」与「合入目标分支并推送」：反向合并在 `<arbiter_home>/tmp-merge-worktrees/` 临时 Detached Worktree 租约内执行（启动时自动回收死 PID 孤儿租约），无冲突直接推送并快进本地引用。
  - 发生冲突时打开可最小化挂起的两层解决器：第一层按 `UU`/`AA`/`DU`/`UD`/`AU`/`UA`/`DD` 列出冲突文件，支持单侧采纳及 AI 终端合并（写盘后强制标记 `ai_written_pending_review` 等待人工复核）；第二层提供左分支 / 可编辑结果 / 右分支三栏对齐合并视图（无 Base 如 `AA` 时自动退化两路对齐）与逐块采纳控制。
