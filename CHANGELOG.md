# Arbiter 更新日志（Changelog）

本文档记录 Arbiter 每个发布版本的核心能力与演进变更，并在 GitHub Actions 发版时自动同步至对应 Release 发布说明。

## [v0.2.0] - 2026-12-04

Arbiter `v0.2.0` 全新基线正式发布。基于 Rust 与 `gpui-kit` GPU 原生桌面框架，完整整合多子仓 Worktree 联邦工作空间、24 款原生 CLI Agent 协同终端池、SpecFlow 4 阶段规范协同看板、IDEA 级低内存双引擎源码审阅与三栏冲突解决器，以及双分支双通道自更新与防降级护栏体系。

### 核心能力与发布亮点

#### 1. 正式版 / 测试版双分支发布与防降级自更新体系
- **双分支双通道隔离**：
  - `main` 分支专责正式版发布（普通 GitHub Release）；`beta` 分支独立承接测试版发布（GitHub Prerelease），不污染 `main` 主干与稳定版 `/releases/latest` 接口。
  - 版本线严格遵循 **`稳定 X.Y.Z` → `测试 X.Y.Z-beta.1..N` → `转正 稳定 X.Y.(Z+1)`**：同核心测试线在转正后永久关闭，转正构建强制锁定最大 `beta.N` 对应提交，默认按 `patch` 递增（支持 `workflow_dispatch` 显式选择 `minor` / `major`），并自动将 `main` 快进同步至转正提交。
- **应用内通道切换与代码包含关系门禁**：
  - 更新弹窗新增「正式版 / 测试版」分段切换控件与当前运行通道标识，支持后台自动检查、下载进度/实时网速展示与 SHA256 完整性校验（macOS 支持覆盖 `.app` 并一键重启）。
  - 放弃容易误判的纯版本号大小比较，改为直接调用 GitHub `compare/{current}...{target}` 校验提交祖先关系：仅当目标代码状态为 `ahead` 或 `identical` 时允许升级或切换；一旦出现 `behind`、`diverged` 或校验失败，直接阻断并给出明确原因，失败自动回滚通道偏好。
- **启动级防降级护栏与单目录向前兼容**：
  - 构建阶段由全量 Git 历史注入单调递增值 `ARBITER_BUILD_SEQ`，桌面端 `arbiter` 与命令行 `arbiter-ctl` 启动时共同校验 `~/.arbiter/last_run.json`，严禁低序号版本读写高版本已写入的持久化数据目录（本地开发构建 `seq=0` 自动跳过）。
  - 正式版与测试版共享 `~/.arbiter/` 数据目录，保证项目、看板与会话无缝延续，并以加法序列化约束保障向前可读。

#### 2. 多项目与多子仓 Worktree 联邦工作空间（`arbiter-workspace`）
- **两层克制工作区模型（`RootProject` ➔ `Physical / Virtual`）**：
  - 自动递归扫描根项目下全部子 Git 仓库及存量 `.worktrees/*` 容器（自动解析 `.git` 指针反推源仓与分支）。
  - 每个根项目置顶内置不可删除的「默认」虚拟空间，支持自定义虚拟分组、项目与工作空间拖拽排序，以及将历史会话跨虚拟空间自由拖拽整理。
- **需求总仓（SpecHub）与分支命名模板**：
  - 支持配置独立或仓内 SpecHub，并提供「拉分支提 PR（`BranchPr`）」与「直连主干（`MainDirect`）」双模式。
  - 支持配置总仓/业务仓/单仓覆盖分支命名模板（`{slug}` / `{change_id}` / `{repo}`），支持设定主仓（`★`）与只读参考仓，并在新建 Worktree 时按子仓搜索选择本地或远端基准分支。
- **安全 / 强制清理与全局严格会话隔离**：
  - 卸载子仓或清理 Worktree 前执行全仓脏文件、未追踪文件与未推送提交原子预检，安全清理同步回收关联本地业务分支及 `openspec-archive/<branch>` 归档分支（保护主干分支与被其他 Worktree 检出的分支）。
  - 按最精确工作区路径归属会话（左侧默认渲染前 30 条并支持展开全部与批量多选删除），原生扫描与存活进程识别支持 `agy`、`claude`、`codex`、`grok`、`cursor-agent`、`gemini`、`opencode` 7 款 CLI，双向同步重命名支持 `agy`、`claude`、`codex`、`opencode` 4 款 CLI。

#### 3. 原生 PTY 终端池与 24 款 CLI Agent 协同生态（`arbiter-swarm`、`arbiter-plugin`、`arbiter-ctl`）
- **全功能 GPU 原生终端画布**：
  - 基于 `portable-pty` + `alacritty_terminal` 自绘渲染，完整支持真彩/256 色、SGR `Dim` / `Italic` / `Underline` / `Strikethrough` / `Hidden` 样式、宽字符排版与双主题深空炭色终端调色板。
  - 完善中文 IME 内联预编辑与候选词锚点跟随、跨滚动历史框选复制、SGR/X10 `alt_screen` 滚轮透传（`Shift` 强制本地滚回）、剪贴板截图自动转 PNG 落盘粘贴、外部文件拖拽 Shell 转义注入，以及终端内 `path:line:col` / `path#L123C4` 路径悬停超链接直跳编辑器。
  - Windows 原生解析 npm/nvm4w `.cmd` shim 直启 `node.exe`。
- **24 款内置 AI CLI + 独立 Shell 与跨终端唤醒**：
  - 预置 `agy`、`claude`、`codex`、`gemini`、`grok`、`opencode`、`cursor-agent`、`goose`、`aider`、`copilot`、`droid`、`amp`、`crush`、`kimi`、`kiro`、`qwen`、`cline`、`auggie`、`vibe`、`openhands`、`pi`、`codebuddy`、`qodercli`、`iflow` 24 款声明式 Provider 配置及独立 `Shell` 终端，支持通过 `~/.arbiter/providers/*.toml` 覆盖或扩展。
  - 集成 6 种非侵入静默提示词注入（`args` / `env` / `session_config` / `agy_plugin` / `cursor_plugin` / `first_message`）与 `arbiter-ctl` 本地 IPC 命令行（Unix Domain Socket / Windows 回环 TCP + Token 鉴权）。
  - 内置三级忙闲与审批状态机（CLI Hook 显式上报 > 屏幕审批正则识别 > OS 进程树 + 静默阈值结算）、Bracketed Paste（`\x1b[200~...\x1b[201~` + 180ms 延迟提交）防拆分唤醒、10 秒人类打字防抢占冷却与连续 6 跳防死循环自动熔断。
- **OpenSpec CLI 引擎与 Luau 原生插件宿主**：
  - 内置 OpenSpec CLI 生命周期管理（探测 `npm`/`pnpm`/`bun` 来源，一键安装/升级/卸载与自定义仓库镜像）与多仓协同时间线。
  - 基于 `mlua` 沙箱加载 `~/.arbiter/plugins/` 扩展，支持声明式 `UiNode`（13 种原生组件）零 WebView 渲染为 GPUI 原生面板。

#### 4. SpecFlow 4 阶段协同看板与非阻塞交付闭环（`arbiter-swarm` & `board_view`）
- **4 阶段工作流与多队形协作**：
  - 顶栏与速览抽屉统一串联 **`① 需求` → `② 方案` → `③ 任务` → `④ 交付`** 四阶段；支持 `临时任务 (Scratch)` / `轻量变更 (Quick)` / `完整规范 (SpecDriven)` 三档模式、`单兵极速 (Solo)` / `双核互审 (Dual)` / `三权并行 (Triad)` 三种队形，以及 `半自动门禁` / `自动推进` 双节奏与全局/角色会话绑定。
- **需求孵化、方案挑刺与漂移闭合**：
  - 支持基于富文本草稿与图片/文件附件的一句话只读需求孵化，沉淀可回溯的孵化历史与左侧「需求库（待启动 OpenSpec）」一键建树。
  - 支持一键生成或增量更新 `design` / `overall-design` / `specs` / `tasks` / `test-plan`，内置方案挑刺（Design Critic）、本地及远端规范仓提案版本漂移探针（含 Diff 预览与 `git pull --ff-only` 安全拉取）以及 `arbiter-ctl spec sync-design` 状态闭合。
- **看板任务流转、审查裁决与归档交付**：
  - `③ 任务` 提供 4 列水平可滚看板（Todo / Doing / Review / Done）与任务详情抽屉，支持单仓/多仓一键并行开发、前置依赖阻塞校验、`arbiter-ctl spec handoff` 热转交、`decision` 共享决策广播、结构化 Review Findings 打回与超轮次人工裁决。
  - `④ 交付` 内置「本地自检」（命令检查 / 人工等待门禁 / 人工验收项，失败一键派修），支持单仓或按「业务子仓 → SpecHub」顺序自动合并主分支、切出 `openspec-archive/<原分支>`、沉淀本仓知识文档并推送自动创建 MR（GitLab push option / GitHub `gh`）。

#### 5. IDEA 级低内存双引擎源码审阅、编辑与两层分支冲突解决器（`arbiter-index` & `arbiter-git`）
- **双引擎代码导航与 Maven / Java LSP 支持**：
  - **内置低内存 AST 引擎**：基于 `StringPool` 字符串驻留构建项目共享只读基座索引 + Worktree 增量覆盖层，覆盖 Java、TypeScript、TSX/JSX、JavaScript、Vue `<script>`、Rust、Python 语法；采用并发惰性引用扫描与类型家族打分，实现定义/实现/类型定义/父类跳转、多候选消歧浮窗、文件结构大纲（`⌘F12`）、Hierarchy 槽标记以及按文件分组的引用面板（`⌥F7`，支持「精准/全部同名」与「全部/定义实现/调用引用」过滤）。
  - **Maven `pom.xml` 专用引擎**：支持 `${property}`（含父 POM 链展开）、`<module>`、`<parent>`/`<relativePath>`、`<dependency>`/`<plugin>` 坐标跳转（含 Management 补全与 `~/.m2` 定位）、Markdown 悬停信息与 POM 大纲。
  - **按需单活外部 LSP（`SingleActiveLsp`）与 `jdtls` / JDK 21 管理**：按需挂载/空闲自动回收单一外部语言服务器进程；支持自动探测本机 JDK 与 `jdtls`，在「Agent 与 CLI 工具管理」中一键安装/升级/卸载 `jdtls` 及一键安装 Temurin JDK 21。
- **多标签编辑、正则替换、富文本与伴随终端**：
  - 多标签自动消歧、防抖自动保存与未保存退出保护弹窗；文件内查找替换（`⌘F` / `⌘⇧F`）与 Spotlight 全局文件/符号/全文搜索替换（`⌘P` / `⌘⌥F`，支持正则捕获组 `$1`）。
  - Markdown/MDX 与 HTML 支持「预览 | 分栏 | 源码」三模式；内置纯 Rust 离线 Mermaid 图表双主题高分渲染（支持内联缩放与全屏 Lightbox 拖拽/滚轮漫游）；支持常见图片与二进制兜底预览。
  - 文件视图支持「底部停靠」与「自由拖拽移动/缩放悬浮窗」两种伴随终端模式。
- **多仓聚合 Diff 与两层分支冲突解决器**：
  - 并发扫描多仓工作区状态，提供行级 Diff 与未推送变更预览、Diff 行级选区批注直接发送终端或联动看板打回、Commit 历史检索与一键 `Cherry-Pick` / `Revert`。
  - 多仓分支管理弹窗支持统一远端分支批量合并或逐仓配置、合并前双分支自动快进预同步（冲突或分叉阻断）以及「拉入当前 / 合入目标并推送（通过受管临时 Detached Worktree 执行，不污染当前工作目录）」。
  - 冲突时拉起两层冲突解决器（支持最小化挂起查看终端）：第一层按 `UU/AA/DU/...` 列举冲突文件，支持单侧采纳、AI 自动合并（写入后强制进入「待人工复核」状态）与一键全量合并；第二层提供三栏可视化合并编辑器（左分支 / 可编辑结果 / 右分支，可选 Base 祖先参照）与逐块采纳按钮。

#### 6. 按需 AI 用量与套餐余量面板（`arbiter-plugin/usage`）
- **零后台轮询设计**：
  - **套餐余量**：按需点击单卡查询，`Codex` 通过官方 `codex app-server` JSON-RPC 2.0 协议查询（失败回退本地快照），`Antigravity CLI` 通过 `agy usage --json`，`Cursor Agent` 与 `Grok` 分别通过各自官方账号接口查询限额与额度，`Claude Code` / `Gemini CLI` 零外联读取本地配置元信息。
  - **本地 Token 消耗**：按今日 / 近 7 天 / 近 30 天 / 全部及当前工作区或全局维度统计 `agy`、`claude`、`codex`、`cursor-agent` 本地会话记录，展示总览及按模型消耗明细排行（输入 / 缓存 / 输出）。
