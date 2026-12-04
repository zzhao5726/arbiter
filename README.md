# Arbiter（仲裁者）

**Arbiter** 是一款基于 **Rust（`gpui-kit`）** 构建的跨平台（macOS / Linux / Windows）原生多 CLI Agent 协同工作台与全能代码检视工作区。

它将 **多终端 AI 编排**、**多子仓 Worktree 隔离** 与 **低内存双引擎源码导航 / 三栏冲突解决 / 多仓 Git Diff 审查** 融合在纯 GPU 渲染的原生桌面应用中，彻底摆脱 WebView 与 Node.js 运行时开销：
- **多 CLI Agent 协同控制面**：在同一工作区内并行调度 **24 款主流原生 CLI Agent** 与独立 Shell 终端，集成非侵入式静默提示词注入、三级忙闲审批检测、防抢占冷却与熔断保护，配合 **SpecFlow 4 阶段协同看板** 驱动需求、方案、任务、审查与交付全闭环。
- **全能源码审阅、编辑与两层分支合并**：提供基于 `StringPool` 共享基座 + Worktree 增量覆盖的 AST 符号图谱、Maven `pom.xml` 导航、按需单活外部 LSP（含 `jdtls`/JDK 21 一键托管）、多标签自动保存编辑、单文件/全局正则查找替换、离线 Mermaid 图表渲染，以及基于受管临时 Detached Worktree 的多仓双向合并与三栏冲突解决器。

---

## 核心特性

### 1. 三级「项目 / 工作空间 / 会话」管理树
- **两层工作区模型（`RootProject` ➔ `Physical / Virtual`）与需求总仓联邦**：
  - `RootProject` 自动递归扫描根目录下全部子 Git 仓库及存量 `.worktrees/*` 容器（通过 `.git` 指针与 `git rev-parse --git-common-dir` 自动反推源仓与分支）。
  - 支持配置「需求总仓 (`SpecHub`)」（`BranchPr` 拉分支提 PR / `MainDirect` 直连主干）及总仓/业务仓/单仓覆盖的分支命名模板（支持 `{slug}` / `{change_id}` / `{repo}`），并支持设置主仓（`★`）与只读参考仓。
  - 每个根项目置顶内置不可删除的「默认」`Virtual` 虚拟工作空间（承载未认领会话），支持自定义虚拟工作空间及同层拖拽排序。
  - Worktree 安全/强制清理支持全仓未提交/未追踪/未推送原子预检，并同步清理关联的本地业务分支及 `openspec-archive/<branch>` 归档分支（自动保护默认/主干及被其他 Worktree 检出的分支）。
- **全局严格会话隔离与生命周期管理**：
  - 侧边栏按最精确工作区路径全局唯一归属展示会话（默认展示前 30 条，支持「展开全部 / 收起」及 `Cmd/Ctrl` / `Shift` 多选批量删除）。
  - 原生扫描、存活进程探测与存在性校验支持 **`agy`、`claude`、`codex`、`grok`、`cursor-agent`、`gemini`、`opencode`** 7 家 CLI；双向同步重命名支持 **`agy`、`claude`、`codex`、`opencode`** 4 家 CLI；支持跨虚拟空间拖拽移动、双击改名、复制会话 ID、复制终端一键恢复命令以及在「CLI 会话管理」弹窗中按 ID 手动接入。

### 2. 原生 PTY 终端池、24 款内置 CLI 与 Luau 扩展宿主
- **GPU 原生终端画布**：
  - 基于 `portable-pty` + `alacritty_terminal` 自绘渲染，完整保留各 CLI 原生 TUI 与交互，支持真彩/256 色、SGR `Dim`/`Italic`/`Underline`/`Strikethrough`/`Hidden` 样式、宽字符、中文 IME 内联预编辑与候选词跟随、跨历史选区复制、SGR/X10 `alt_screen` 滚轮透传（`Shift` 强切本地滚回）、截图自动转 PNG 落盘粘贴、外部文件拖拽 Shell 转义注入以及终端路径（`path:line:col` / `path#L123C4`）悬停直跳编辑器。
  - Windows 下原生解析 npm/nvm4w `.cmd` shim 直启 `node.exe`。
- **24 款预置 AI CLI + 独立 Shell 与工具生命周期管理**：
  - 内置 `agy`、`claude`、`codex`、`gemini`、`grok`、`opencode`、`cursor-agent`、`goose`、`aider`、`copilot`、`droid`、`amp`、`crush`、`kimi`、`kiro`、`qwen`、`cline`、`auggie`、`vibe`、`openhands`、`pi`、`codebuddy`、`qodercli`、`iflow` 声明式配置与独立 `Shell` 终端，支持通过 `~/.arbiter/providers/*.toml` 自定义覆盖或扩展。
  - 在「Agent 与 CLI 工具管理」中统一管理上述 CLI 工具、核心协同引擎 **OpenSpec CLI**（自动探测 `npm`/`pnpm`/`bun` 来源，一键安装/升级/卸载与自定义仓库镜像）以及 **Java LSP (`jdtls`) 与 JDK 21**（自动探测本机环境、一键安装/升级/卸载）。
- **静默提示词注入与 `arbiter-ctl` 跨终端协同协议**：
  - 支持 `args` / `env` / `session_config` / `agy_plugin` / `cursor_plugin` / `first_message` 6 种注入模式；终端自动前置 `$PATH` 并注入 `arbiter-ctl`。
  - 通过三级忙闲状态判定（CLI Hook 显式上报 > 屏幕审批正则拦截 > OS 进程树 + 输出静默结算）、Bracketed Paste（`\x1b[200~...\x1b[201~` + 180ms 提交）、10 秒打字防抢占冷却及 6 跳自动唤醒熔断，安全调度 `@agent` 协同。
  - 完整支持 `arbiter-ctl spec`（`status`/`promote`/`add`/`claim`/`submit`/`approve`/`reject`/`amend`/`reopen`/`decision`/`handoff`/`check`/`validate`/`sync-design`）、`discovery sync`、`peers`/`send`/`broadcast`/`notify-state`、`repo list|add|remove`、`hook` 及兼容命令 `board`/`goal`/`task`。
- **Luau (`mlua`) 沙箱插件体系**：安全沙箱加载 `~/.arbiter/plugins/` 插件，支持生命周期事件监听与 13 种原生声明式 `UiNode` 组件树零 WebView 渲染。

### 3. SpecFlow 4 阶段协同看板与交付闭环
- **全流程协同编排**：
  - 统一围绕 **`① 需求` → `② 方案` → `③ 任务` → `④ 交付`** 四阶段展开（兼容 `Swarm` 视图右侧可拖拽 Spec 速览抽屉与时间线）；支持 `Scratch` / `Quick` / `SpecDriven` 三模式、`Solo` / `Dual` / `Triad` 三队形与 `Gate` / `Auto` 双推进节奏。
  - 支持基于富文本与图片/文件附件的「一句话只读需求孵化」与「需求库（待启动 OpenSpec）」；支持方案挑刺（Design Critic）、本地及远端规范仓提案漂移探针（含 Diff 预览与 `git pull --ff-only` 安全拉取）、需求变更（`amend`）与方案同步闭合（`sync-design`）。
  - `③ 任务` 提供 4 列水平可滚看板（Todo / Doing / Review / Done）与任务详情抽屉，支持单仓/多仓一键并行开发、依赖阻塞校验、结构化 Review Findings 打回、超轮次人工裁决、热转交（`handoff`）与共享决策（`decision`）。
  - `④ 交付` 内置本地自检（命令执行 / 人工等待门禁 / 人工验收项，失败一键派修），支持单仓或按「业务子仓 → SpecHub」顺序自动合并主分支、生成 `openspec-archive/<原分支>`、沉淀本仓知识文档并推送自动创建 MR（GitLab push option / GitHub `gh`）。

### 4. IDEA 级低内存源码检视、编辑与两层分支冲突解决器
- **低内存双引擎代码导航**：
  - 默认内置基于 `StringPool` 字符串驻留的共享基座 + Worktree 增量覆盖 AST 引擎（覆盖 Java、TypeScript、TSX/JSX、JavaScript、Vue `<script>`、Rust、Python），采用并发惰性引用扫描；支持定义（`F12` / `⌘B`）/ 实现（`⌘⌥B`）/ 类型定义（`⌘⇧B`）/ 父类（`⌘U`）跳转、历史前进后退（`⌘[` / `⌘]`）、多候选消歧浮窗、文件结构大纲（`⌘F12`）、Hierarchy Gutter 快捷标及按文件分组引用面板（`⌥F7`，支持「精准/全部同名」与「全部/定义实现/调用引用」过滤）。
  - 内置 Maven `pom.xml` 专用引擎（支持 `${property}` 链式解析、`<module>`、`<parent>`/`<relativePath>`、`<dependency>`/`<plugin>` 坐标跳转、悬停与大纲）以及按需单活外部 LSP（`SingleActiveLsp`）。
- **多标签编辑、正则替换、富文本与伴随终端**：
  - 多文件标签栏（重名仓路径消歧、防抖自动保存、未保存修改退出保护弹窗）、文件内查找替换（`⌘F` / `⌘⇧F`）与 Spotlight 全局文件/符号/全文搜索替换（`⌘P` / `⌘⌥F`）。
  - Markdown/MDX 与 HTML 支持「预览 | 分栏 | 源码」切换；Markdown 内置 `mermaid-rs-renderer` 纯 Rust 离线双主题渲染与全屏 Lightbox 拖拽/滚轮缩放查看；支持图片与二进制安全兜底预览。
  - 文件视图支持「底部停靠」与「自由拖拽移动/缩放悬浮窗」双模式伴随终端，与 `Swarm` 视图共享全部终端会话。
- **多仓聚合 Diff 与两层冲突解决器**：
  - 并发扫描多仓工作区状态，支持文件/选区级提交、Commit 历史检索与一键 `Cherry-Pick` / `Revert`、未推送变更预览以及 Diff 行级批注联动打回看板任务。
  - 多仓分支管理与合并弹窗支持统一远端分支批量合并或逐仓配置、合并前双分支自动同步快进校验，以及「拉入当前 / 合入目标并推送（通过受管临时 Detached Worktree 执行）」。
  - 遇到合并冲突时进入两层冲突解决器（可随时最小化挂起查看终端）：第一层按 `UU/AA/DU/...` 列举冲突文件，支持单侧采纳、单文件/全量 AI 合并（AI 写入后强制进入「待人工复核」状态）；第二层提供三栏可视化合并编辑器（左分支 / 可编辑结果 / 右分支，可选 Base 祖先参照）与逐块采纳控制。

### 5. 按需 AI 用量与套餐余量面板
- **零后台轮询**：
  - **套餐余量**：按需点击单卡查询，`Codex` 走官方 `codex app-server` 协议、`Antigravity CLI` 走 `agy usage --json`、`Cursor Agent` 与 `Grok` 走各自官方余额接口、`Claude Code` 与 `Gemini CLI` 本地只读配置元信息。
  - **本地 Token 消耗**：按今日 / 近 7 天 / 近 30 天 / 全部及当前工作区或全局维度统计 `agy`、`claude`、`codex`、`cursor-agent` 消耗汇总与按模型排行明细。

### 6. 双通道应用内自更新与启动防降级护栏
- 更新弹窗支持在 **「正式版」** 与 **「测试版」** 通道间切换，支持自动检查、后台静默下载、实时网速进度与 SHA256 校验（macOS 自动覆盖 `.app` 并重启生效）。
- 通过 GitHub `compare` 校验提交包含关系（仅允许 `ahead` / `identical`，阻断 `behind` / `diverged`），并在二进制启动阶段通过 `ARBITER_BUILD_SEQ` 与 `~/.arbiter/last_run.json` 严格阻止低版本降级读写高版本数据目录。

---

## 常用快捷键一览

| 功能 | macOS | Windows / Linux |
| :--- | :--- | :--- |
| Spotlight 全局搜索（文件 / 符号 / 全文替换） | `⌘P` | `Ctrl+Shift+P` |
| 工作区全文搜索与替换 | `⌘⌥F` | `Ctrl+Shift+H` |
| 切换主标签（终端 / 看板 / 文件） | `⌘1` / `⌘2` / `⌘3` | `Ctrl+1` / `Ctrl+2` / `Ctrl+3` |
| 折叠 / 展开左侧工作区栏 | `⌘\`（或非编辑器聚焦 `⌘B`） | `Ctrl+\`（或非编辑器聚焦 `Ctrl+B`） |
| 文件内查找 / 查找并替换 | `⌘F` / `⌘⇧F` | `Ctrl+F` / `Ctrl+Shift+F` |
| 保存当前文件 / 全部保存 / 新建文件 | `⌘S` / `⌘⌥S` / `⌘N` | `Ctrl+S` / `Ctrl+Alt+S` / `Ctrl+N` |
| 跳转定义 / 实现 / 类型定义 / 父类 | `F12` 或 `⌘B` / `⌘⌥B` / `⌘⇧B` / `⌘U` | `F12` 或 `Ctrl+B` / `Ctrl+Alt+B` / `Ctrl+Shift+B` / `Ctrl+U` |
| 查找引用（Peek Usages）/ 文件大纲 | `⌥F7` / `⌘F12` | `Alt+F7` / `Ctrl+F12` |
| 导航后退 / 前进 | `⌘[` / `⌘]`（或 `⌘⌥←` / `⌘⌥→`） | `Ctrl+[` / `Ctrl+]`（或 `Ctrl+Alt+←` / `Ctrl+Alt+→`） |
| 终端换行不提交 | `Shift+Enter` / `Option+Enter` / `Ctrl+Enter` | `Shift+Enter` / `Alt+Enter` / `Ctrl+Enter` |
| 终端本地翻页滚回（支持强制穿透 `alt_screen`） | `Shift+PageUp/PageDown` | `Shift+PageUp/PageDown` |

---

## 安装与首次运行

从 [GitHub Releases](https://github.com/zzhao5726/arbiter/releases) 下载对应平台产物：
- **macOS**：Apple Silicon 选 `macos-arm64.dmg`，Intel 选 `macos-x86_64.dmg`（亦提供 `.tar.gz`），打开后将 `Arbiter.app` 拖入 `/Applications`（应用程序）目录。
- **Windows**：`arbiter-<tag>-windows-x86_64-setup.exe` 安装向导或便携 `.zip`。
- **Linux (x86_64)**：`arbiter-<tag>-linux-x86_64.deb` 系统安装包或 `.tar.gz`。

macOS 首次双击打开若遇到 **“无法验证开发者 / 不受信任 / 已损坏，无法打开”** 提示，请在终端执行一次以下命令清除浏览器写入的隔离属性：

```bash
xattr -cr /Applications/Arbiter.app
```

> **说明**：Release 包采用 Ad-hoc 本地签名（`codesign --sign -`），未附带付费 Apple Developer ID 公证票据；清除 `com.apple.quarantine` 属性后即可正常启动。

---

## 本地构建与自检

确保已安装标准 Rust 工具链（`cargo` / `rustc`），在仓库根目录执行：

```zsh
# 全量构建桌面端 arbiter 与协同命令行 arbiter-ctl
cargo build --workspace --locked

# 无窗口端到端自检（验证项目扫描、Worktree 反推、AST 索引、Git Diff、IPC 与插件运行时）
./target/debug/arbiter --self-check /path/to/root-project

# 启动桌面应用
./target/debug/arbiter
```

---

## 文档索引

- [系统架构与交互设计规格书](docs/ARCHITECTURE.md)：模块划分、工作区与多子仓 Worktree 模型、跨终端互相调用协议、双引擎源码索引、冲突解决器与双通道发布规范。
- [更新日志](CHANGELOG.md)：各版本详细核心能力与演进记录。

---

## CI 与双分支双通道发版

仓库内置两条 GitHub Actions 流水线（位于 `.github/workflows/`）：
- **`ci.yml`**：PR（针对 `main` / `beta`）及手动触发时，在 `ubuntu-24.04`、`macos-latest`、`windows-latest` 三端完成全量 `--locked` 构建与 `--self-check` 冒烟验证。
- **`release.yml`**：采用 **`main`（正式版） + `beta`（测试版）双分支隔离模型** 完成四端构建（macOS arm64/x86_64、Windows x86_64、Linux x86_64）与 Release 发布：
  1. **版本线规则**：`稳定 X.Y.Z` → 测试线 `X.Y.Z-beta.1..N` → 转正 `稳定 X.Y.(Z+1)`。测试版核心号始终等于当前最新稳定版；转正后旧测试线永久关闭。
  2. **独立测试分支 `beta`**：向 `beta` 分支推送代码时，自动校验提交线性包含当前最新稳定版与前一测试版，并发布 `v<最新稳定版>-beta.N`（GitHub `prerelease: true`，不影响 `/releases/latest`）；同提交或提交含 `[skip release]` 时自动跳过。
  3. **正式发布分支 `main`**：向 `main` 分支推送代码发布正式版（首次发布采用 `Cargo.toml` 基线 `v0.2.0`，后续自动基于最新稳定版递增 `patch` 或采用更高 `Cargo.toml` 版本）。
  4. **测试版转正（`workflow_dispatch`）**：选择 `channel=stable`（`bump` 可选 `patch` 默认 / `minor` / `major`），流水线强制校验并锁定当前稳定线**最大 `beta.N` 对应提交**进行构建发布，并在发版完成后自动将 `main` 分支安全快进同步至转正提交。
  5. **防降级注入**：流水线在全量历史下计算单调递增值 `ARBITER_BUILD_SEQ` 与 `ARBITER_BUILD_VERSION` 注入二进制；配合应用内 GitHub `compare` 祖先门禁与 `~/.arbiter/last_run.json` 启动护栏，保障单数据目录安全演进与禁止降级。
