# Arbiter（仲裁者）

**Arbiter** 是一款基于 **Rust（`gpui-kit`）** 构建的跨平台（macOS / Linux / Windows）原生多 CLI Agent 协同工作台与代码审阅工作区，采用单 Cargo Workspace（7 个 Crate）架构并直接通过 GPU 渲染桌面界面：
- **多 CLI Agent 协同控制面**：在同一工作区内并行调度 **15 款内置 AI CLI** 与独立系统 Shell，依托独立进程 **`arbiter-pty-host`** 实现应用更新重启无损保活，配合 **SpecFlow 5 阶段协同看板** 驱动需求、方案、开发、BUG 与交付归档全闭环。
- **原生级 GPU 终端与选区旁聊（`/btw`）**：基于 `portable-pty` + `alacritty_terminal` 自绘渲染，支持 Kitty Keyboard、鼠标透传、DEC 1004/2026、`OSC 7/8/9;4/9/99/777/133`、CJK 宽字符整段排版、6 套内置配色主题，以及带 7 重写前门禁的选区轻量旁聊。
- **源码审阅、多仓 Diff 与两层冲突解决器**：内置 15 种语言 Tree-sitter 语法高亮、多标签防抖自动保存、Spotlight 全文正则替换、纯 Rust 离线 Mermaid 渲染、隔离无头 AI 提交说明生成，以及基于受管临时 Detached Worktree 的多仓双向合并与三栏冲突解决器。

---

## 核心特性

### 1. 三级「项目 / 工作空间 / 会话」管理树与原生会话中心
- **两层工作区模型（`RootProject` ➔ `Physical / Virtual`）与需求总仓**：
  - `RootProject` 自动递归扫描根目录下最多 4 层子 Git 仓库及存量 `.worktrees/*` 容器（通过 `.git` 指针与 `git rev-parse --git-common-dir` 自动反推源仓与分支）。
  - 支持配置「需求总仓 (`SpecHub`)」（`BranchPr` 拉分支提 PR / `MainDirect` 直连主干）、分支命名模板（`{slug}` / `{change_id}` / `{repo}` 及单仓覆盖）、主仓（`★`）与只读参考仓；基于强类型 `BaseRefOrigin`（`Remote` / `Local`）持久化基准分支映射至 `worktree-bases.json`。
  - 每个根项目置顶内置不可删除的「默认」`Virtual` 虚拟工作空间（承载未认领会话），支持自定义虚拟工作空间、同层拖拽排序与跨虚拟空间整理会话。
  - Worktree 非强制卸载执行全仓未提交/未追踪/相对基准未推送原子预检，并同步清理关联的本地业务分支及 `openspec-archive/<branch>` 归档分支（自动保护默认/主干及被其他 Worktree 检出的分支）。
- **原生会话隔离、会话中心与 AI 短标题提炼**：
  - 侧边栏按最精确工作区路径全局唯一归属展示会话（默认展示前 30 条，支持展开全部、跨空间拖拽、双击改名、复制会话 ID 与一键恢复命令、按 ID 手动接入及多选批量删除）。
  - 原生扫描、存活探测、标题探查与原生删除支持 **`agy`、`claude`、`codex`、`grok`、`cursor-agent`、`opencode`、`hermes`** 7 家 CLI；底层双向重命名支持 **`agy`、`claude`、`codex`、`opencode`** 4 家 CLI。
  - 内嵌主画布「会话管理」支持全部项目 / 当前工作区切换、按 Agent / 关键词 / 时间范围（24 小时 / 7 天 / 30 天 / 全部）检索、元数据预览、一键恢复与受保护批量删除。
  - 可在设置中心开启隔离无头 **原生会话短标题 AI 提炼**（准入 `claude`、`codex`、`grok`），仅基于原标题与首条用户消息提炼为 2~10 字中文短标题并三元组缓存至 `session-title-ai-cache.json`（严格保护手改与系统自动标题，侧栏 Tooltip 展示完整详情）。

### 2. 持久化 PTY 宿主、原生终端、15 款内置 CLI 与 Luau 扩展
- **持久化 PTY 宿主（`arbiter-pty-host`）与无损重启**：
  - 按 `--home` 数据目录隔离运行独立 PTY 守护进程（Unix Domain Socket / Windows 回环 TCP + Token 鉴权），内置 512 KiB 内存热环 + 2×2 MiB 轮转落盘回放缓冲（`ReplayRingBuffer`）。
  - 应用更新重启时优雅 `Detach` 并保留远端运行中 CLI 与 Shell 进程，新版启动后自动无损 `Attach` 恢复终端画布与未投递消息队列（`inboxes.json`）；宿主不可用时自动平滑降级为本地后端。
- **GPU 原生终端画布**：
  - 基于 `portable-pty` + `alacritty_terminal` 自绘渲染，支持像素尺寸透传、微批合并与 DEC 2026 同步输出防撕裂、DEC 1004 焦点上报、Kitty Keyboard Progressive Enhancement、SGR 1006/X10/1002/1003 鼠标透传（`Shift` 强切本地选区）、`RIS`（`\x1bc`）终端重置。
  - 支持真彩/256 色、全套 SGR 样式与 SGR 58 下划线、CJK 宽字符整段排版与 Box-Drawing/Block Elements 几何对齐、WCAG 对比度校正，内置跟随系统及 `arbiter-dark`、`catppuccin-mocha`、`tokyo-night`、`one-dark`、`github-light`、`catppuccin-latte` 6 套配色主题。
  - 支持交互式 `zsh` / `bash` / `fish` 零配置 Shell Integration、`OSC 7/8/9;4/9/99/777/133`（动态 `cwd`、超链接、窗格与侧栏进度条、通知、命令块色标与跳转）、Smart Selection、`Option+拖拽` 列选区、选中即复制、智能合并跨行复制、终端内搜索、多窗格广播输入、自定义正则 Triggers、原生剪贴板图片粘贴、外部文件拖拽转义与 Windows `.cmd` shim 直启 `node.exe`。
- **15 款内置 AI CLI + 独立 Shell 与跨终端协同**：
  - 内置 `agy`、`claude`、`codex`、`grok`、`opencode`、`cursor-agent`、`copilot`、`kimi`、`qwen`、`cline`、`pi`、`codebuddy`、`qodercli`、`mimo`、`hermes` 声明式配置与独立系统 `Shell`，支持通过 `<arbiter_home>/providers/*.toml` 自定义扩展，并遵循权限自治原则（不强制覆盖各 CLI 审批/沙箱/目录参数）。
  - 在设置中心「Agent 与协同」统一管理上述 CLI 工具与 **OpenSpec CLI**（探测 `npm`/`pnpm`/`bun` 来源，一键安装/升级/卸载与自定义镜像）。
  - 支持 `args` / `env` / `session_config` / `agy_plugin` / `cursor_plugin` / `first_message` 6 种提示词注入模式；通过 `<arbiter_home>/run/ipc-active.json` 动态发现 IPC，集成三级忙闲审批状态机（CLI Hook 显式上报 > 屏幕审批正则拦截 > OS 进程树 + 静默结算）、Bracketed Paste、10 秒打字防抢占冷却与 6 跳自动熔断。
  - 完整支持 `arbiter-ctl spec`（`status`/`add`/`claim`/`submit`/`done`/`approve`/`reject`/`review-batch`/`critic`/`bug`/`amend`/`reopen`/`decision`/`handoff`/`check`/`validate`/`sync-design`/`consolidate`/`promote`）、`discovery sync`、`peers`/`send`/`broadcast`/`notify-state`、`repo list|add|remove|suggest`、`hook` 及兼容命令 `board`/`goal`/`task`。
- **选区旁聊（`/btw`）与 Luau 插件宿主**：
  - 在终端、源码或 Diff 视图选中片段后按 `⇧⌘L`（非 macOS `Ctrl+Shift+L`）呼出轻量旁聊：经过 7 重门禁与 180ms 静止防抖后向支持原生 `/btw` 的 CLI（已实测启用 `claude`、`grok`、`qwen`、`kimi`、`hermes`）单帧直写并捕获回复，其余场景自动切入独立旁聊抽屉兜底。
  - 基于 `mlua`（Luau）沙箱加载 `<arbiter_home>/plugins/` 插件，支持生命周期事件监听与 13 种原生声明式 `UiNode` 组件树零 WebView 渲染。

### 3. SpecFlow 5 阶段协同看板与交付闭环
- **5 阶段协同编排**：
  - 统一围绕 **`① 需求` → `② 方案` → `③ 开发` → `④ BUG` → `⑤ 交付`** 展开，顶部共享单行轻量派发态状态条（点击直达目标终端）；支持 `临时任务 (Scratch)` / `轻量变更 (Quick)` / `完整规范 (SpecDriven)` 三档模式，以及 `规划 / 审查 / 开发 / 冲突合并` 4 槽位阶段路由（支持复用工作区任意在线非 Shell AI 会话，开启外审时保留作者禁自审校验）。
- **需求孵化、方案挑刺与规范协同**：
  - 支持结合富文本与图片/文件附件的一句话只读需求孵化与「需求库」一键转正（`spec promote`）；支持方案挑刺（Design Critic）、本地及外部总仓提案漂移探针（含 Diff 预览与 `git pull --ff-only` 安全同步）、终态文档整编（`spec consolidate`）、需求变更（`amend`）、方案同步闭合（`sync-design`）与仓库范围建议（`repo suggest`）。
- **开发流转与缺陷闭环**：
  - 开发视图支持「外部互审（`spec submit` + 独立审查员 `approve`/`reject`/`review-batch`）」与「极速模式（`spec done`）」双档流转，支持单任务隔离加轮授权与人工拍板、`[人工验收]` 一步通过（含依赖拦截）、终端排队/冷却/脏锁透明告警与人工放行、热转交（`handoff`）与共享决策（`decision`）。
  - BUG 视图支持登记缺陷并自动/手动触发 AI 归因（`impl`/`design`/`requirement`/`invalid`）、调整严重级别（`P0`–`P3`）、确认实现缺陷立即派修、按方案缺陷修订解锁、非缺陷直关与需求类缺陷联动总仓提案。
- **阶段交付与通用基准归档**：
  - 交付抽屉支持仓库级复选「一键提交并推送全部选中仓库」，可选开启隔离无头 AI 提交说明生成（支持 `claude`、`codex`、`grok` 及本地兜底）；内置本地自检（命令执行 / 人工等待门禁 / 人工验收项，失败一键派修）。
  - 支持按「全部业务子仓 → SpecHub 总仓」顺序基于 `BaseRefOrigin` 归档生成 `openspec-archive/<原分支>`、沉淀本仓 `openspec/knowledge/` 知识文档并推送自动创建 MR（GitLab push option / GitHub `gh`）。

### 4. 源码编辑、文档预览、多仓聚合 Diff 与两层冲突解决器
- **多标签编辑、预览与全局搜索**：
  - 基于 `gpui-kit` 内置 15 种语言 Tree-sitter 语法高亮，支持重名仓库路径消歧、防抖自动保存、未保存修改退出保护弹窗、文件树内联增删改与统一「复制路径/引用」菜单（`⇧⌘C`）。
  - 文件内查找替换（`⌘F` / `⌘⇧F`）与 Spotlight 全局弹窗（`⌘P` / `⌘K` 文件跳转、`⌘⇧F` / `Ctrl+Shift+H` 工作区全文正则搜索替换，支持捕获组与文件过滤）。
  - Markdown/MDX 与 HTML 支持「预览 | 分栏 | 源码」切换；Markdown 内置 `mermaid-rs-renderer` 纯 Rust 离线双主题渲染与全屏 Lightbox 拖拽/滚轮缩放查看；支持图片与二进制安全兜底预览；支持底部停靠与自由悬浮窗双模式伴随终端。
- **多仓聚合 Diff、行级批注与两层冲突解决器**：
  - 文件视图内嵌 `文件 / 变更 / 历史` 切换，并发扫描多仓工作区状态，支持文件/Hunk 选区级提交、Commit 历史按仓库/关键词筛选与一键 `Cherry-Pick` / `Revert`、未推送变更预览，以及跨视图行级批注草稿池（一键格式化投递终端或联动看板打回）。
  - 多仓分支合并前执行 `ff-only` 预同步校验，支持「拉入当前」与「合入目标并推送（通过 `<arbiter_home>/tmp-merge-worktrees/` 受管临时 Detached Worktree 执行）」。
  - 遇到合并冲突时进入可最小化挂起的两层冲突解决器：第一层按 `UU/AA/DU/...` 列举冲突文件，支持单侧采纳与 AI 合并（AI 写入后强制标记待人工复核）；第二层提供左分支 / 可编辑结果 / 右分支三栏可视化合并编辑器（可选 Base 祖先参照与逐块采纳）。

### 5. 极简界面、设置中心、全局通知与按需单 Agent 配额
- **极简界面与内嵌设置中心**：
  - 顶栏集成工作区面包屑、变更切换器、`终端 | 看板 | 文件 | [插件]` 主标签、测试风味/更新状态胶囊、全局通知铃铛、行级批注池与全局搜索入口。
  - 左侧栏底部提供固定「设置」+ 最多 2 项用户可勾选排序的快捷图标（「Agent 配置」「会话管理」），折叠后自动收拢为 Mini Icon Rail；主画布内嵌「通用与外观」「终端与快捷键」「会话管理」「Agent 与协同」「关于与更新」5 项设置中心。
- **全局通知铃铛与按需单 Agent 配额**：
  - 通知铃铛实时汇聚全部工作区的 Agent 完成、审批阻塞、终端响铃/`OSC` 通知与异常退出，附带工作区标识、会话标题与过滤噪音后的终端输出摘录，支持应用内提示音与点击一键瞬移定位。
  - 零后台轮询：点击单个 Agent 配额卡按需查询账号与窗口配额（`Codex` 走官方 `codex app-server`、`Antigravity CLI` 走 `agy usage --json`、`Grok` 与 `Cursor Agent` 走各自官方余额接口、`Claude Code` 本地只读配置），支持「已用 / 剩余」切换与窗口消耗速率计算。

### 6. 三通道双风味发布、无损自更新与启动护栏
- **三通道与双风味隔离**：
  - 支持 **「正式版 (`Stable`)」**、**「预览版 (`Preview`)」** 与 **「测试版 (`Test`)」** 三通道切换；`Standard`（正式版/预览版）使用 `~/.arbiter/`，`Test` 风味独立打包为 **`Arbiter Test`** 并隔离使用 `~/.arbiter-test/`，支持从正式版目录只读增量导入项目与工作区结构。
- **跨上限探测、祖先门禁与事务回滚**：
  - 更新检查结合 `/releases` 翻页与 `/git/matching-refs/tags/v` 跨上限续探测；主线升级通过 GitHub `compare` 校验提交包含关系（仅放行 `ahead` / `identical`，阻断分叉回退），支持后台静默下载、实时网速展示与 SHA256 校验。
  - Windows 更新脚本在覆写前先备份全部三个核心二进制（`Arbiter.exe`、`arbiter-ctl.exe`、`arbiter-pty-host.exe`）与图标，失败时整套还原旧版并拉起；配合 `DATA_SCHEMA_VERSION` 启动护栏与 `last_run.json` 严格阻止低架构版本或跨风味读写不兼容数据目录。

---

## 常用快捷键一览

| 功能 | macOS | Windows / Linux |
| :--- | :--- | :--- |
| 打开设置中心（通用与外观） | `⌘,` | `Ctrl+,` |
| Spotlight 全局搜索（文件快速打开） | `⌘P`（或非终端聚焦 `⌘K`） | `Ctrl+Shift+P`（或非终端聚焦 `Ctrl+K`） |
| 工作区全文搜索与替换 | `⌘⇧F` 或 `⌘⌥F` | `Ctrl+Shift+H` |
| 切换主标签（终端 / 看板 / 文件） | `⌘1` / `⌘2` / `⌘3` | `Ctrl+1` / `Ctrl+2` / `Ctrl+3` |
| 折叠 / 展开左侧工作区栏 | `⌘\` 或 `⌘B` | `Ctrl+\` 或 `Ctrl+B` |
| 看板切换交付抽屉 | `⌘D` | `Ctrl+D` |
| 新建文件（文件视图）或新建任务/Bug（看板） | `⌘N` | `Ctrl+N` |
| 保存当前文件 / 全部保存 | `⌘S` / `⌘⌥S` | `Ctrl+S` / `Ctrl+Alt+S` |
| 文件内查找（文件内替换） / 终端内查找 | `⌘F`（`⌘⇧F`） / `⌘F` | `Ctrl+F`（`Ctrl+Shift+F`） / `Ctrl+Shift+F` |
| 复制当前文件或目录路径与引用 | `⇧⌘C` | `Ctrl+Shift+C` |
| 选区轻量旁聊（`/btw` 或旁聊抽屉） | `⇧⌘L` | `Ctrl+Shift+L` |
| 终端字体放大 / 缩小 / 重置 | `⌘+` / `⌘-` / `⌘0` | `Ctrl++` / `Ctrl+-` / `Ctrl+0` |
| 终端命令块上下跳转（Shell Integration） | `⌘↑` / `⌘↓` | — |
| 终端换行不提交 | `Shift+Enter` / `Option+Enter` / `Ctrl+Enter` | `Shift+Enter` / `Alt+Enter` / `Ctrl+Enter` |
| 终端本地翻页滚回（支持强制穿透备用屏） | `Shift+PageUp/PageDown` | `Shift+PageUp/PageDown` |

---

## 安装与首次运行

从 [GitHub Releases](https://github.com/zzhao5726/arbiter/releases) 下载对应平台产物（`Stable` / `Preview` 使用 `arbiter-` 前缀；独立双开测试版 `Arbiter Test` 使用 `arbiter-test-` 前缀）：
- **macOS**：Apple Silicon 选 `macos-arm64.dmg`，Intel 选 `macos-x86_64.dmg`（亦提供 `.tar.gz`），打开后将 `Arbiter.app`（或 `Arbiter Test.app`）拖入 `/Applications`（应用程序）目录。
- **Windows**：`-windows-x86_64-setup.exe` 安装向导或便携 `.zip`。
- **Linux (x86_64)**：`-linux-x86_64.deb` 系统安装包或 `.tar.gz`（`arbiter-test` 安装于 `/opt/arbiter-test/` 并软链 `/usr/bin/arbiter-test`）。

macOS 首次双击打开若遇到 **“无法验证开发者 / 不受信任 / 已损坏，无法打开”** 提示，请在终端执行一次以下命令清除浏览器写入的隔离属性：

```bash
xattr -cr /Applications/Arbiter.app
```

> **说明**：Release 包采用 Ad-hoc 本地签名（`codesign --sign -`），未附带付费 Apple Developer ID 公证票据；清除 `com.apple.quarantine` 属性后即可正常启动。

---

## 本地构建与自检

确保已安装标准 Rust 工具链（`cargo` / `rustc`），在 `arbiter` 目录执行：

```zsh
# 全量构建桌面端 arbiter、协同命令行 arbiter-ctl 与持久化宿主 arbiter-pty-host
cargo build --workspace --locked

# 无窗口端到端自检（验证项目扫描、Worktree 反推、Git Diff、ipc-active.json 动态发现、arbiter-ctl、arbiter-pty-host 回放闭环与插件运行时）
./target/debug/arbiter --self-check /path/to/root-project

# 启动桌面应用
./target/debug/arbiter
```

---

## 文档索引

- [系统架构与交互设计规格书](docs/ARCHITECTURE.md)：模块划分、工作区与多子仓 Worktree 模型、跨终端互相调用协议、Git 合并与冲突解决器、三通道发布规范。
- [知识沉淀索引](openspec/knowledge/INDEX.md)：各核心子系统与近期演进的技术实现沉淀文档。
- [更新日志](CHANGELOG.md)：各版本详细核心能力与演进记录。

---

## CI 与三通道双工作流发版

仓库内置三条 GitHub Actions 流水线（位于 `.github/workflows/`）：
- **`ci.yml`**：针对 `main` / `preview` 的 PR 及手动触发时，在 `ubuntu-24.04`、`macos-latest`、`windows-latest` 三端完成全量 `--locked` 构建、三二进制 `--version` 校验与 `--self-check` 冒烟验证。
- **`release-build.yml`（只读构建）**：全 Job 仅持 `contents: read` 权限且不绑定任何发布 Secrets，完成四端构建（macOS arm64/x86_64、Windows x86_64、Linux x86_64），产出各风味安装包、`SHA256SUMS.txt` 与 `build-manifest.json` Artifact；Fork PR 提测需由维护者传入 `pr_number` 与 `expected_head_sha` 成对触发。
- **`release-publish.yml`（受保护发布治理）**：固定从 `main` 加载并绑定 `environment: release-publisher` 专用发布 GitHub App，统一执行三通道发布与清理治理：
  1. **三通道标准 SemVer**：`Stable`（`main` 分支 `vX.Y.Z`）、`Preview`（`preview` 分支 `vX.Y.Z-preview.N`）、`Test`（特性分支 `br-*` 或受控 Fork PR `pr-*` 的 `vX.Y.Z-test.<slug>.M`，对应 `Arbiter Test` 并按同 `slug` 滚动保留最新 2 版）。
  2. **串行门禁与状态机**：通过 `arbiter-publish-stable` 串行锁与 Stale Stable Gate 阻止历史提交覆盖 `/releases/latest`；采用 `(run_id, run_attempt)` 零接管 Draft 状态机，并在 Hotfix 合入 `main` 后自动创建向 `preview` 回流的 PR。
  3. **双风味打包与启动护栏**：`scripts/package-app.sh` 统一打包 `arbiter`、`arbiter-ctl`、`arbiter-pty-host` 三二进制（测试版使用 `scripts/gen_icon.py --badge test` 区分图标）；客户端通过 `DATA_SCHEMA_VERSION` 与 `<arbiter_home>/last_run.json` 严格阻止低架构版本或跨风味读写不兼容数据目录。
