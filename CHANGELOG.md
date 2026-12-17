# Arbiter 更新日志（Changelog）

本文档记录 Arbiter 每个发布版本的核心能力与演进变更，并在 GitHub Actions 发版时自动同步至对应 Release 发布说明。

## [v0.0.1] - 2026-12-17

Arbiter `v0.0.1` 首个正式版本发布。基于 Rust 与 `gpui-kit` GPU 原生桌面框架构建 7-Crate 工作区，整合多子仓 Worktree 联邦工作空间、独立 `arbiter-pty-host` 守护进程终端池、SpecFlow 5 阶段协同看板、多标签源码编辑与两层三栏可视化冲突解决器，以及三通道发布与自更新体系。

### 核心能力

#### 1. 多项目与多子仓 Worktree 联邦工作空间（`arbiter-workspace`）
- **两层工作区模型（`RootProject` → `Physical / Virtual`）**：自动递归扫描根项目下全部 Git 子仓库与存量 `.worktrees/*` 容器，支持内置「默认」虚拟空间与自定义虚拟分组，支持项目、工作空间与会话拖拽整理。
- **SpecHub 与分支命名模板**：支持独立或仓内 SpecHub 及 `BranchPr` / `MainDirect` 双模式，支持总仓、业务仓与单仓覆盖分支命名模板（`{slug}` / `{change_id}` / `{repo}`），并支持主仓（`★`）与只读参考仓标记。
- **原子预检清理与会话归属**：卸载子仓或删除 Worktree 前执行脏文件、未追踪文件与未推送提交预检，清理时同步回收关联本地分支及 `openspec-archive/<branch>` 分支；按工作区路径归属历史会话，支持批量管理与跨工作区迁移。

#### 2. 独立守护进程与原生 GPU 终端池（`arbiter-pty-host` & `arbiter-swarm`）
- **终端进程保活与无损附着**：由独立守护进程 `arbiter-pty-host` 托管 PTY 会话、ANSI 状态恢复快照与持久化缓冲日志，主界面重启后可无损重连运行中的终端会话。
- **原生终端画布**：基于 `portable-pty` + `alacritty_terminal` 自绘渲染，支持真彩/256 色、SGR 样式、中文 IME 内联预编辑、跨滚动历史框选复制、剪贴板图片落盘粘贴、外部文件拖拽转义注入，以及 `path:line:col` / `path#L123C4` 路径悬停直跳编辑器。
- **15 款内置 AI CLI 与跨终端唤醒**：内置 `claude`、`codex`、`agy`、`gemini`、`grok`、`opencode`、`cursor-agent`、`goose`、`aider`、`copilot`、`kimi`、`qwen`、`cline`、`vibe`、`openhands` 与独立 `Shell`，支持 `~/.arbiter/providers/*.toml` 扩展；集成 `args` / `env` / `session_config` / `agy_plugin` / `cursor_plugin` / `first_message` 6 种非侵入静默提示词注入与 `arbiter-ctl` 本地 IPC 命令行。
- **协作交互、设置中心与插件扩展**：支持 `/btw` 侧边伴随对话与终端焦点联动；设置中心整合 5 大分区与独立外观子页；内置基于 `mlua` 沙箱的 Luau 原生插件宿主（`arbiter-plugin`）与零后台轮询的按需 AI 用量及本地 Token 消耗统计面板。

#### 3. SpecFlow 5 阶段协同看板（`arbiter-swarm`）
- **5 阶段流程与多队形协作**：串联 `① 需求` → `② 方案` → `③ 任务` → `④ 验证` → `⑤ 交付`，支持 `Quick`（轻量变更）/ `SpecDriven`（完整规范）双模式、`Solo`（单兵）/ `Dual`（双核）/ `Triad`（三权）三种队形、`半自动门禁` / `自动推进` 双节奏，以及 `规划`、`研发`、`审查`、`测试` 4 个阶段槽位的全局与工作区级绑定。
- **方案漂移探针与状态闭合**：支持基于草稿及附件的一句话需求孵化，生成或更新 `design` / `overall-design` / `specs` / `tasks` / `test-plan`，支持本仓与远端 SpecHub 提案版本漂移探测与同步。
- **看板任务流转、缺陷闭环与交付**：`③ 任务` 提供 `Todo` / `Doing` / `Review` / `Done` 4 列看板与任务详情抽屉，支持依赖阻塞校验与 `arbiter-ctl spec handoff` 热转交；`④ 验证` 支持人工测试清单与缺陷派修闭环；`⑤ 交付` 内置自检门禁，支持单仓或按「业务子仓 → SpecHub」顺序自动合并主分支、切出归档分支、沉淀本仓知识文档并推送创建 PR / MR。

#### 4. 多标签源码编辑、多仓 Diff 审阅与两层冲突解决器（`arbiter-git` & 编辑器）
- **代码编辑与富文本预览**：基于 Tree-sitter 提供多语言语法高亮与结构缩进，支持多标签防抖自动保存、文件内查找替换与 Spotlight 全局文件/全文搜索替换；支持 Markdown/MDX 与 HTML 的「预览 | 分栏 | 源码」三模式、纯 Rust 离线 Mermaid 图表双主题渲染及大图漫游，以及底部停靠或悬浮伴随终端。
- **多仓 Diff 与两层冲突解决器**：支持行级 Diff、未推送变更预览、Diff 行级选区批注直发终端，以及 Commit 历史检索与 `Cherry-Pick` / `Revert`；合并冲突时提供文件清单与三栏可视化合并编辑器（左分支 / 可编辑结果 / 右分支，支持单侧采纳、AI 合并标记待复核及逐块采纳）。

#### 5. 三通道发布与自更新体系
- **三通道隔离与双风味并行**：区分 `Stable`（`main`）、`Preview`（`preview`）与 `Test`（特性分支 / 受控 Fork PR）三通道；`Standard` 风味使用 `~/.arbiter/` 与 `Arbiter.app`，`Test` 风味使用 `~/.arbiter-test/` 与 `Arbiter Test.app`，支持同机并行安装运行。
- **启动护栏与内建更新器**：桌面端与 `arbiter-ctl` 共同执行基于 `DATA_SCHEMA_VERSION` 的 `last_run.json` 启动前版本兼容护栏；支持应用内按需检查/切换更新通道、后台下载、SHA256 校验与一键重启升级。
