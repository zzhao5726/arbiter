# Arbiter 系统架构与交互设计规格书

> 本文档定义 **Arbiter（仲裁者）** `v0.2.0` 的核心架构、模块划分、数据结构、协同协议、代码检视/合并引擎与三通道发布规范。

---

## 1. 产品目标与非目标边界（Goals & Non-Goals）

### 1.1 核心目标（Goals）
- **跨平台纯原生桌面应用**：基于 Rust + `gpui-kit`（`gpui` + `gpui-component`）单进程架构编译运行，直接调用底层 GPU 渲染（macOS Metal / Linux Vulkan / Windows DirectX），消除 WebView 与 Node.js 开销。
- **可控内存占用**：常规多终端协同与大型微服务源码检视场景下，主进程保持低内存占用（外部 CLI Agent 与按需挂载的单活 LSP 进程独立计量）。
- **多仓 Worktree 联邦协同**：原生适配聚合微服务目录，支持单个需求 Worktree 动态挂载 0~N 个子 Git 仓库及需求总仓（SpecHub），严格隔离互不串仓。
- **原生 CLI 编排与 SpecFlow 闭环**：直接托管 24 款主流原生 CLI TUI 与系统 Shell，通过本地 IPC、`arbiter-ctl` 与 4 阶段 SpecFlow 看板完成需求孵化、方案同步、并行开发、审查打回与多仓归档交付。
- **源码审阅与冲突解决闭环**：提供 `StringPool` AST 导航、Maven `pom.xml` 解析、按需单活外部 LSP、多仓聚合 Diff、批注 `@终端` 联动打回与两层三栏分支冲突解决器。

### 1.2 非目标边界（Non-Goals）
- **不做重型全功能 IDE**：不内置 Gradle/Maven 构建执行面板、重型调试器（DAP）、Database 客户端或通用日志平台（此类工作交由终端内 CLI 完成）。
- **不自绘替代原生 CLI 的 Chat UI**：不解析各家私有对话流来重绘气泡卡片，完整保留原生 TUI、斜杠命令与交互确认体验。
- **不做无头远端守护进程拆包**：保持本地桌面端 + 独立轻量 `arbiter-ctl` 的简洁单机协同模型。

---

## 2. Rust Workspace 模块划分（Crate Architecture）

整个工程采用单 Cargo Workspace 管理，划分为 8 个职责正交的 Crate（`default-members` 为 `arbiter-app`、`arbiter-ctl`、`arbiter-pty-host`）：

```mermaid
flowchart TD
    APP["arbiter-app (gpui-kit)<br/>主窗口 / 三级左栏 / 终端工作台 / 4阶段看板<br/>文件编辑与导航 / Diff批注 / 两层冲突解决器 / 三通道更新器"]

    subgraph Core["进程内共享核心引擎 (Arc + Async Channels)"]
        WS["arbiter-workspace<br/>RootProject & 二元 Workspace 模型 / AppFlavor & arbiter_home()<br/>多子仓 .worktrees 管理 / BaseRefOrigin / DATA_SCHEMA_VERSION 护栏"]
        SW["arbiter-swarm<br/>portable-pty + alacritty_terminal 终端池<br/>本地 IPC 服务 / 三级忙闲 / 熔断 / SpecFlow 状态机"]
        IDX["arbiter-index<br/>StringPool 基座 + Worktree 覆盖层 AST 引擎<br/>惰性引用扫描 / Maven POM / SingleActiveLsp & jdtls"]
        GIT["arbiter-git<br/>git CLI + similar 行级 Diff<br/>双向合并 / 临时 Detached Worktree / 三路冲突模型"]
        PLG["arbiter-plugin<br/>24 款 CLI Provider + 会话探测 + OpenSpec 归档/MR<br/>AI 用量与余量协议 / mlua Luau 沙箱与 UiNode"]
    end

    CTL["arbiter-ctl (独立轻量二进制)<br/>注入终端 $PATH，通过本地 IPC 与 arbiter-swarm 通信"]
    PTY["arbiter-pty-host (独立轻量二进制)<br/>按 --home 隔离的持久化 PTY 宿主，支持重启无损 Attach/Detach"]

    APP --> WS
    APP --> SW
    APP --> IDX
    APP --> GIT
    APP --> PLG
    SW --> WS
    SW --> PLG
    PLG --> WS
    CTL --> WS
    CTL <-->|"UDS / Loopback TCP + Token (JSON-Line)"| SW
    SW <-->|"--home 隔离端点 (UDS / Loopback TCP)"| PTY
```

| Crate 名称 | 核心职责 | 关键依赖与技术栈 |
| :--- | :--- | :--- |
| `arbiter-app` | 主程序入口、`--self-check` 无窗口端到端自检、GPU 界面渲染（左栏树、顶栏、`Swarm`、`Board`、`Code`、`Diff`、两层冲突解决器、模态弹窗与三通道更新器） | `gpui-kit`, `lsp-types`, `mermaid-rs-renderer`, `regex`, `trash`, `tracing-subscriber` |
| `arbiter-workspace` | 维护 `RootProject` 与 `Workspace`（`Physical` / `Virtual`），`AppFlavor` 与唯一 `arbiter_home()` 真相源，SpecHub 与分支命名模板，扫描 `.worktrees` 与子仓库，安全/强制清理，`BaseRefOrigin` 基准解析及 `DATA_SCHEMA_VERSION` 启动护栏 | `anyhow`, `serde`, `serde_json`, `uuid` |
| `arbiter-swarm` | 跨平台 PTY 终端池与网格状态机（含 SGR 样式与 `alt_screen` 滚屏）、28 种 IPC 请求服务端、三级忙闲审批检测、10s 打字冷却与 6 跳熔断唤醒、4 阶段 SpecFlow 状态机 | `portable-pty`, `alacritty_terminal`, `sysinfo`, `regex`, `serde_json` |
| `arbiter-pty-host` | 独立轻量 PTY 宿主二进制，按 `--home <arbiter_home>` 隔离持久化终端进程与 UDS/TCP 端点，支撑 `PendingExitIntent::UpdateRelaunch` 更新重启无损续接 | `arbiter-workspace`, `portable-pty`, `serde_json`, `uuid` |
| `arbiter-plugin` | 24 款内置 AI CLI Provider + Shell 配置与 6 种注入模式、7 家原生会话探测/4 家双向重命名、OpenSpec CLI 管理与通用 `BaseRefOrigin` 归档/MR、4 源 Token 统计与按需余量、Luau 沙箱与 13 种 `UiNode` | `arbiter-workspace`, `mlua` (`luau`), `toml`, `serde`, `serde_json`, `sha2` |
| `arbiter-ctl` | 轻量协同 CLI 二进制，启动时执行只读 `DATA_SCHEMA_VERSION` 防降级护栏，为终端内 Agent 提供 `spec` / `discovery` / `send` / `broadcast` / `peers` / `repo` / `hook` 等命令 | `arbiter-swarm`, `arbiter-workspace`, `serde_json` |
| `arbiter-index` | `StringPool` 驻留 AST 基座与 Worktree 覆盖层、并发惰性引用扫描、6 语法多语言解析（含 Vue SFC）、Maven `pom.xml` 专用导航引擎、单活 `SingleActiveLsp` 与 `jdtls`/JDK 21 生命周期管理 | `tree-sitter` (6 语言), `ignore`, `lsp-types` |
| `arbiter-git` | 多仓并行 Git 状态监控、历史检索与 `similar` 行级 Diff、双分支合并前预同步、受管临时 Detached Worktree 反向合并与三路块对齐状态模型 | `similar`, `sysinfo`, `serde`, `uuid`, `git` CLI |

---

## 3. 工作区模型与多子仓 Worktree 机制（`arbiter-workspace`）

### 3.1 两层数据结构模型
工作区体系采用克制的**两层结构**：
- **第一层 `RootProject`**：与物理根目录强绑定，包含 `discovered_repos`（最大递归深度 4，跳过 `.git`/`.worktrees`/`node_modules`/`target`/`dist`/`.idea` 及隐藏目录；`$HOME` 下跳过子仓扫描防止全盘扫描）、`repo_base_branches`、`spec_hub: Option<SpecHubConfig>`（`BranchPr` / `MainDirect`）、`branch_naming: BranchNamingConfig`（默认 `"{slug}"`，支持 `{slug}`/`{change_id}`/`{repo}` 及单仓覆盖）与 `commit_template`。
- **第二层 `Workspace`**：分为 **真实路径（`Physical`）** 与 **虚拟路径（`Virtual`）** 两种：
  - `WorkspaceKind::Physical { path, worktree_spec: Option<WorktreeSpec> }`：普通物理目录或位于 `<root>/.worktrees/<name>` 的多子仓 Worktree 容器。`WorktreeSpec` 记录 `branch_name`、`change_slug`、`change_id`、`primary_repo`、`ref_repos` 与 `mounted_repos: Vec<MountedSubRepo>`（含 `is_spec_hub` 与 `spec_change_slug` 标记）。
  - `WorkspaceKind::Virtual`：共享 `RootProject.root_path` 的会话分组；每个根项目强制维护置顶且不可删除/不可改名的默认虚拟空间 `"默认"`。

### 3.2 存量 `.worktrees` 自动反推与多子仓增减
- **存量扫描**：读取 `<root>/.worktrees/*` 二级子目录内的 `.git` 指针（回退 `git rev-parse --git-common-dir`）反推 `origin_repo_path` 与分支名，原地保留既有 UUID、自定义名称、提示词与 `SpecHub` 标记，自动清理仅含 `.DS_Store`/`Thumbs.db`/`.idea`/`.openidea` 的空容器。
- **动态挂载（`add_sub_repos_ex`）**：支持指定 `base_override`、`branch_override`、`is_spec_hub`、`origin_override`（外部总仓）；源仓已存在目标分支则 `git worktree add <dst> <branch>`，否则从基准分支切新分支 `git worktree add -b <branch> <dst> <base>`。
- **安全/强制卸载与本地分支清理**：非强制模式执行全仓原子预检，拦截 `dirty_files`、`untracked_files` 与相对 `@{u}` 的 `unpushed_commits`（返回 `RemoveGuardError`），卸载后检测容器残留未归管文件；同时可联动清理 `<branch>` 与 `openspec-archive/<branch>` 本地分支（严格保护 `main`/`master`/`develop`/`dev`/默认分支及在其他 worktree 检出的分支，以 `merge-base --is-ancestor` 校验已合入远端分支才允许安全回收）。
- **无软链接（No-Symlink）设计**：Worktree 容器内只存放真实检出的子仓库；未挂载的参考仓通过环境变量 `ARBITER_ROOT_PROJECT_DIR` 与界面只读「参考仓库」树提供跨仓参照，彻底避免 Windows 软链接权限问题。

---

## 4. 原生 PTY 终端池与跨终端协同协议（`arbiter-swarm`、`arbiter-plugin`、`arbiter-ctl`）

### 4.1 协同域、环境注入与 24 款声明式 CLI Provider
- **协同域绑定**：同一 `Workspace` 内启动的所有终端自动组成一个相互可见的协同组，不同工作区之间严格隔离。
- **环境注入**：启动 PTY 时注入 `ARBITER_IPC_ENDPOINT`、`ARBITER_WORKSPACE_ID`、`ARBITER_AGENT_NAME`、`ARBITER_ROOT_PROJECT_DIR`、`ARBITER_WORKTREE_REPOS`、`TERM=xterm-256color`、`COLORTERM=truecolor`、`TERM_PROGRAM=Arbiter`，并将 `<arbiter_home>/bin`（自动同步内置 `arbiter-ctl`）插到 `PATH` 最前端。Windows 端自动解析 npm/nvm4w `.cmd` shim 直启 `node.exe`。
- **24 款内置 AI CLI Provider + 独立 Shell**：首次启动自动释放至 `~/.arbiter/providers/*.toml`（用户同名配置优先覆盖）：
  - **24 款 AI CLI**：`agy`、`claude`、`codex`、`gemini`、`grok`、`opencode`、`cursor-agent`、`goose`、`aider`、`copilot`、`droid`、`amp`、`crush`、`kimi`、`kiro`、`qwen`、`cline`、`auggie`、`vibe`、`openhands`、`pi`、`codebuddy`、`qodercli`、`iflow`。
  - **独立终端**：`shell`（自动解析 `$SHELL` 或 `zsh`，与 AI CLI 列表解耦）。
  - **6 种提示词注入模式**：`Args`、`Env`、`SessionConfig`、`AgyPlugin`、`CursorPlugin`、`FirstMessage`。
- **原生会话探测与双向同步**：
  - 支持原生会话扫描、存活进程探测、存在性校验与原生删除（7 家）：`agy`、`claude`、`codex`、`grok`、`cursor-agent`、`gemini`、`opencode`。
  - 支持底层会话名称双向重命名（4 家）：`agy`、`claude`、`codex`、`opencode`。

### 4.2 `arbiter-ctl` 命令规范与本地 IPC
Unix 下使用 `~/.arbiter/run/arbiter-<pid>.sock`（Domain Socket），Windows/非 Unix 使用 `127.0.0.1:0` 回环 TCP + UUID `auth_token`，传输 JSON-Line 请求/响应（共 28 个 `IpcRequest` 变体）：

```bash
# SpecFlow 协同与孵化命令
arbiter-ctl spec status|validate|sync-design
arbiter-ctl spec promote [<slug>] [--title <标题>] [--summary <简介>] [--discovery-id <id>] [--result <path>] [--quick]
arbiter-ctl spec add <任务标题...> [--group <分组>] [--to <@实现>] [--reviewer <@审查>] [--depends <k1,k2>]
arbiter-ctl spec claim <task-key>
arbiter-ctl spec submit <task-key> [<改动摘要...>]
arbiter-ctl spec approve <task-key> [<通过结论...>]
arbiter-ctl spec reject <task-key> <修改意见...> [--finding <repo:file:line:msg>]
arbiter-ctl spec amend <需求变更说明...>
arbiter-ctl spec reopen <task-key> [<重开原因...>]
arbiter-ctl spec decision <共享决策或契约变更...>
arbiter-ctl spec handoff <task-key> --to <@agent> [<交接说明...>]
arbiter-ctl spec check [list | add <名称...> --cmd/--repo/--gate/--manual | pass/fail <id>]
arbiter-ctl discovery sync [--id <id>] [--status <s...>] [--title <t>] [--summary <m>] [--slug <k>] [--result <p>]

# 跨终端通信、Hook 与 Worktree 子仓管理
arbiter-ctl peers
arbiter-ctl send <@agent> <消息... | --stdin>
arbiter-ctl broadcast <消息... | --stdin>
arbiter-ctl notify-state <starting|idle|busy|waiting-approval|exited>
arbiter-ctl hook <agy-session-start|gemini-session-start|agy-stop|cursor-stop|gemini-stop|stop|agy-notification|notification>
arbiter-ctl repo list | add <repo...> [--base <branch>] | remove <repo> [--force]
```

### 4.3 三级忙闲判定、防抢占冷却与防死循环熔断
1. **一级（显式上报）**：CLI Hook 或 `arbiter-ctl notify-state` 直接更新状态。
2. **二级（屏幕审批特征拦截）**：PTY 读线程每 120ms 或遇 `?`/`]`/`:`/`\n` 时匹配 `approval_patterns`，命中立即切为 `WaitingApproval` 禁止自动粘贴。
3. **三级（进程树 + 静默兜底）**：后台 300ms 巡检线程通过 `sysinfo` 监控子进程树——`shell` 需无活跃子进程且静默 ≥ 2000ms 转 `Idle`；AI CLI 允许常驻 MCP 子进程，无子进程静默 ≥ 2000ms 或任意静默 ≥ 3500ms 结算 `Idle`。
- **唤醒保护**：消息包裹在 `\x1b[200~...\x1b[201~` Bracketed Paste 中并延迟 `180ms` 发送 `\r`；检测到人类聚焦终端且 10 秒内存在未提交输入时进入冷却队列防止打断；连续自动接力跳数超过 `MAX_AUTO_HOPS = 6` 自动熔断，等待人工恢复。

### 4.4 SpecFlow 4 阶段状态机与归档链路
- **模式与队形**：`FlowMode`（`Scratch` / `Quick` / `SpecDriven`）、`AdvanceMode`（`Gate` / `Auto`）、`TeamPreset`（`Solo` / `Dual` / `Triad`）及 `planner / implementers / reviewer` 绑定。
- **漂移探测与审阅流转**：维护 `ProposalBaseline` SHA-256 与修订号探测需求-方案漂移（支持本地与远端规范仓探测），支持结构化 `ReviewFinding`、`max_auto_review_rounds`（默认 2）超轮次升级人工裁决、`handoffs/` 交接包生成与 `discoveries.json` 孵化记录转正。
- **多仓归档与 MR**：`archive_openspec_workspace_with_branches()` 按「全部业务子仓 → SpecHub 总仓」顺序串行拉取合入主分支、切出 `openspec-archive/<原分支>`、写入本仓知识沉淀并推送自动创建 MR（GitLab push option / GitHub `gh`）。

---

## 5. 双引擎源码检视、Git 聚合与两层冲突解决器（`arbiter-index` & `arbiter-git`）

### 5.1 `StringPool` 基座 + Worktree 覆盖层 + 惰性引用扫描
- **支持 6 语法多语言（含 Vue SFC）**：`Java`、`TypeScript`（含 `.vue` 保行号提取 `<script>`）、`Tsx`（`.tsx`/`.jsx`）、`JavaScript`、`Rust`、`Python`。
- **零常驻引用膨胀**：基座索引（`SymbolStore`, Schema v2）以 `StringPool` 将符号/路径全量驻留为 `u32` ID，Worktree 仅对变动文件构建 `WorktreeOverlayIndex` 并遮蔽基座旧记录；索引期不常驻 `refs_by_name`，仅在查询引用时以最多 4 线程并行执行惰性文件扫描（兼容未保存编辑缓冲），并按向上/向下类型家族（深度 4）与 import 作用域分级评分。
- **磁盘指纹缓存**：以项目指纹及 Git HEAD stamp 原子缓存至 `~/.arbiter/cache/base_v2_*.json` 与 `overlay_v2_*.json`。

### 5.2 Maven `pom.xml` 专用导航与 `SingleActiveLsp` / `jdtls` 生命周期
- **`pom.xml` 引擎**：支持 `${property}`（含父 POM 链展开）、`<module>`、`<parent>`/`<relativePath>`、`<dependency>`/`<plugin>`（含 Management 补全与 `~/.m2` 定位）跳转、悬停信息与大纲提取。
- **单活外部 LSP 桥接**：全局最多保留 1 个外部 LSP 子进程（支持 `rust-analyzer`、`typescript-language-server`、`vue-language-server`、`pyright-langserver`、`jdtls`），支持空闲自动回收（600s）；启动 `jdtls` 自动配置隔离 `-data` 与兼容 JDK（≥ 21），并在弹窗提供本机 JDK/`jdtls` 探测与一键托管安装/升级/卸载（持久化至 `~/.arbiter/java_lsp.json`）。

### 5.3 多仓并行 Diff 与两层双向合并冲突解决器（`arbiter-git`）
- **并行状态与行级 Diff**：最多 6 线程并行扫描多仓状态，基于 `similar::TextDiff::from_lines` 计算工作区变更、提交历史对比及相对 `@{upstream}` 的未推送变更预览。
- **双向合并与受管临时 Worktree**：
  - 合并前调用 `sync_branches_before_merge()` 对目标双方执行 `ff-only` 预同步检查，历史分叉立即阻断。
  - **拉入当前分支**：在当前工作树直接合并（`left=ours(stage 2), right=theirs(stage 3)`）。
  - **合入目标分支并推送**：在 `~/.arbiter/tmp-merge-worktrees/<repo>-<pid>-<uuid8>` 创建 `--detach` 临时 Worktree 租约（启动时通过 `sysinfo` 自动回收死 PID 孤儿租约），方向反转映射为 `left=target(stage 3), right=current(stage 2)`；无冲突直接推送并安全快进本地 ref，有冲突拉起两层冲突解决器：
    - **第一层（文件列表）**：识别 `UU/AA/DU/UD/AU/UA/DD` 与二进制文件，支持单侧采纳、AI 自动合并（写盘后强制标记 `ai_written_pending_review` 等待人工复核或三栏校验，绝不盲目 `git add`）。
    - **第二层（三栏可视化编辑器）**：基于 `ThreeWayMergeModel`（无 `base` 时如 `AA` 自动退化两路对齐）提供左分支 / 可编辑结果 / 右分支三栏对齐视图、Base 祖先参考面板及逐块采纳控制。

---

## 6. 桌面界面布局、原生插件宿主与 AI 用量面板（`arbiter-app` & `arbiter-plugin`）

- **顶栏主结构（`38px`）**：左侧为侧栏折叠按钮（`⌘\`）与 `Project / Workspace` 面包屑；中部为 `终端 | 看板 | 文件 | [动态插件页签]` 分段控制；右侧为更新状态胶囊（含运行中测试版徽标）、`用量`、`Agent`、`搜索 ⌘P` 与明暗主题切换。
- **文件视图伴随终端**：支持 `DockedBottom`（底部可调停靠）与 `FloatingCorner`（自由拖拽移动与缩放悬浮窗）两种模式，共享同一套终端池实例。
- **离线 Mermaid 与全屏 Lightbox**：基于 `mermaid-rs-renderer` 提供双主题 SVG 与 HiDPI 缓存，支持内联缩放与全屏模态拖拽平移/滚轮缩放。
- **Luau 沙箱宿主**：启用 `lua.sandbox(true)`，暴露 `arbiter.register_panel` / `register_provider` / `on_event` 三个宿主 API，直接将 `VStack`/`HStack`/`Card`/`Split`/`Label`/`Badge`/`Markdown`/`CodeBlock`/`Table`/`Button`/`Input`/`Select`/`Switch` 13 种 `UiNode` 渲染为原生 GPUI 控件。
- **按需 AI 用量**：不设任何后台轮询；套餐余量支持 `codex`（`app-server` RPC）、`agy`（`agy usage --json`）、`cursor-agent`、`grok` 按需单卡查询与 `claude`/`gemini` 本地只读配置展示；本地 Token 统计扫描 `agy`、`claude`、`codex`、`cursor-agent` 四个数据源。

---

## 7. 本地数据持久化目录规范

### 7.1 编译期风味隔离、`arbiter_home()` 收口与终端/PTY-Host 隔离

全仓统一由 `arbiter_workspace::arbiter_home()` 作为唯一数据目录真相源，支持非空环境变量 `ARBITER_HOME` 最高优先级覆写，并依据编译期风味 `AppFlavor`（`option_env!("ARBITER_APP_VARIANT") == Some("test")` 或 `CURRENT_VERSION.contains("-test.")` → `AppFlavor::Test`，否则 `AppFlavor::Standard`）物理隔离运行态数据：

| 风味与产品 | `app_id()` / Bundle ID | Unix 默认数据目录 | Windows 默认数据目录 | 适用通道 |
| :--- | :--- | :--- | :--- | :--- |
| `AppFlavor::Standard`（`Arbiter`） | `io.github.arbiter.desktop` | `~/.arbiter/` | `%APPDATA%\arbiter`（回退 `%USERPROFILE%\.arbiter`） | `Stable` / `Preview` |
| `AppFlavor::Test`（`Arbiter Test`） | `io.github.arbiter.desktop.test` | `~/.arbiter-test/` | `%APPDATA%\arbiter-test`（回退 `%USERPROFILE%\.arbiter-test`） | `Test`（独立双开不互扰） |

为确保 `Arbiter` 与 `Arbiter Test` 并行运行零碰撞，全仓执行以下收口与隔离规范：
- **全仓路径收口**：`arbiter-plugin`（引入 `arbiter-workspace` 单向无环依赖，收口 `model-cache.json` 与 OpenSpec 本地配置）及 `arbiter-index`（收口 `default_arbiter_home` 与 `cache/env_probe.json`）均改调 `arbiter_workspace::arbiter_home()`；`jdtls` 工作区数据目录由系统共享临时目录迁入 `<arbiter_home>/cache/jdtls-data/<hash>`，彻底消除双开文件锁冲突。
- **`arbiter-pty-host` 端点与 UDS 隔离**：`arbiter-pty-host` 按 `--home <arbiter_home>` 启动，将其端点元数据与 UDS 严格隔离于 `<arbiter_home>/run/pty-host-v{proto}.{json,sock}`（路径过长时降级 `/tmp/arbiter-pty-host-<fnv1a64(canonical_home)>-v{proto}.sock`）；`sync_pty_host_binary(&home)` 将同目录可执行文件按文件长度与修改时间同步至 `<arbiter_home>/runtime/` 版本化副本。
- **终端环境显式注入**：`SwarmHub::spawn_terminal_inner` 构造 `launch.env` 时显式注入 `ARBITER_HOME = self.arbiter_home` 与 `ARBITER_CTL = self.ctl_bin_dir.join(ctl_name)` 并经 `arbiter-pty-host` 透传至子终端，确保多风味双开场景下终端内 `arbiter-ctl` 与 Hook 准确路由至对应宿主实例。

### 7.2 持久化目录结构与关键文件契约

```text
<arbiter_home>/                    # Standard 默认 ~/.arbiter/；Test 默认 ~/.arbiter-test/
├── last_run.json                  # 启动防降级护栏记录 { version, schema_version, build_seq }
├── updater.json                   # 更新偏好（channel/channel_v2, tracked_test_slug, auto_check, auto_download, dismissed_tag）
├── updater-pending.json           # 外部安装意图暂存（PendingInstallIntent，7 天 TTL，用于重启动期对账）
├── worktree-bases.json            # 伴生归档基准保护映射 { <ws_id>: { <repo>: { branch, origin: BaseRefOrigin } } }
├── projects.json                  # RootProject、Workspace、SpecHub、分支命名与 MountedSubRepo.{base_branch, base_origin}
├── model-cache.json               # AI 模型列表本地缓存
├── java_lsp.json                  # 本机 JDK / jdtls 自定义与托管路径配置
├── openspec-cli.json              # OpenSpec CLI 自定义安装/升级/卸载命令与镜像源配置
├── cli-env-cache.json             # CLI 工具探测与 6h 更新缓存
├── editor-prefs.json              # 编辑器自动保存等界面偏好
├── providers/                     # 声明式 CLI Provider 插件目录（24 款内置释放与用户 *.toml）
├── plugins/                       # Luau + 原生声明式 UiNode 插件（<id>/manifest.toml + init.luau）
├── tools/                         # Arbiter 托管的外部工具（jdtls/、jdk/temurin-21/）
├── bin/
│   └── arbiter-ctl                # 启动同步覆盖的协同 CLI 二进制
├── runtime/                       # 按版本隔离的 arbiter-pty-host 同步副本
├── prompts/                       # 会话级系统提示词与 Hook 临时文件
├── run/                           # 本地 IPC UDS 及 pty-host-v{proto}.{json,sock} 端点文件
├── clipboard/                     # 终端剪贴板截图落盘 PNG（自动清理 7 天前文件）
├── updates/                       # 下载的更新包缓存（按 tag 子目录存放）
├── tmp-merge-worktrees/           # 受管反向合并临时 Detached Worktree 与租约元数据
├── cache/
│   ├── base_v2_*.json             # RootProject StringPool AST 基座缓存
│   ├── overlay_v2_*.json          # Worktree 增量覆盖 AST 缓存
│   ├── env_probe.json             # 外部工具与环境路径探测缓存
│   └── jdtls-data/                # 按项目哈希隔离的 jdtls -data 工作区目录
└── workspaces/
    └── <workspace-id>/
        ├── terminals.json         # 终端角色、Provider ID 与布局配置
        ├── sessions.json          # 关联/重命名会话元数据
        ├── board.json             # 兼容看板状态
        ├── spec_flow.json         # 工作区 SpecFlow 激活变更与编排状态
        ├── flows/                 # 按变更 slug 隔离的 SpecFlow 运行时状态（含 _scratch.json）
        ├── discoveries.json       # 一句话需求孵化记录与终稿路径
        ├── decisions.md           # 共享架构与契约决策日志
        ├── handoffs/              # 任务交接与打回上下文数据包
        └── swarm-timeline.jsonl   # 跨终端调用与批注打回历史事件流
```

关键持久化契约如下（所有新增 JSON 字段均标注 `#[serde(default)]` 并统一使用 `arbiter_workspace::atomic_write_bytes` 原子写盘）：
- **`last_run.json` 与 `DATA_SCHEMA_VERSION` 护栏**：`LastRunRecord` 包含 `version`、`schema_version`（缺失旧文件反序列化为 `0`）与 `build_seq`。编译期显式常量 `DATA_SCHEMA_VERSION: u32 = 1` 替代原 `ARBITER_BUILD_SEQ`：`DATA_SCHEMA_VERSION <= 1` 时 `build_seq` 写 `0`（不阻断同架构 Hotfix/Preview/Stable 切换或回滚）；当未来 `DATA_SCHEMA_VERSION > 1` 发生破坏性结构升级时，`build_seq` 写入 `u64::MAX`，确保存量 `<= v0.2.2` 旧版按 `CURRENT_BUILD_SEQ < stored.build_seq` 拒开高版本目录。桌面端调用 `check_startup_schema_guard(true)`（`stored.schema_version > DATA_SCHEMA_VERSION` 时严禁初始化 `ProjectStore` 并直接弹出独立轻量化 GPUI 阻断提示窗）；`arbiter-ctl` 调用 `check_startup_schema_guard(false)` 执行只读校验（同 `schema_version` 下不竞争覆写，防止多终端并发 Hook 文件重命名冲突）。
- **`updater.json` 双向兼容与 `updater-pending.json`**：`load_updater_config` 采用逐字段解析，绝不因单个未知枚举回退而抹除 `auto_check`、`auto_download`、`dismissed_tag`；通道优先读取 `channel_v2`（`"stable"` / `"preview"` / `"test"`），缺失时回退读 `channel`（`ReleaseChannel::Preview` 带 `#[serde(alias = "beta")]`）。`Standard` 写盘 `Preview` 时双写 `"channel": "beta"` 与 `"channel_v2": "preview"`，保障向 `<= v0.2.2` 回滚再升级仍无损恢复 `Preview`；`Test` 写入 `~/.arbiter-test/updater.json` 并持久化 `tracked_test_slug`。外部安装（Windows `WindowsRelaunchReady` 重启前或非旁路 `ManualPackageReady`）暂存 `PendingInstallIntent` 至 `updater-pending.json`，启动期 `reconcile_pending_install_intent()` 仅在未超 7 天 TTL 且 `pending.target_version == CURRENT_VERSION` 时提交目标通道至 `updater.json` 并删除临时意图文件，将安装对账与旧 `"beta"` 迁移彻底分离。
- **`worktree-bases.json` 与 `BaseRefOrigin`**：`MountedSubRepo` 持久化 `base_branch: Option<String>` 与强类型三态 `base_origin: Option<BaseRefOrigin>`（`BaseRefOrigin::{ Remote { remote }, Local }`；`None` 仅表未知来源）。`ProjectStore::save()` 同步将已知基准写入伴生 `worktree-bases.json`，`ProjectStore::load_from_home()` 在 `projects.json` 字段被旧版保存抹除时自动回填自愈。

---

## 8. 关键边界场景与工程收敛决策（Engineering Decisions）

1. **人类打字防抢占（焦点 + 10 秒键盘冷却）**：当焦点停留在目标终端且最近 10 秒内存在未提交键盘输入时，自动唤醒消息暂存队列并弹出提示等待人工放行或冷却结束。
2. **基准分支智能探测与单仓覆盖**：自动探测按 `refs/remotes/origin/HEAD` → `master` → `main` → 当前 `HEAD` 顺序回退，并支持项目级与新建 Worktree 逐仓下拉覆盖。
3. **非侵入式静默提示词注入**：禁止在终端刚启动时发送可见首条消息消耗 Token；统一走各 CLI 原生参数/环境/插件钩子注入，无原生接口者统一退化至 `FirstMessage` 首次派单附言。
4. **纯 AST 消歧 + 按需单活外部 LSP**：内置引擎依托包名、导入与类型家族收敛命中，复杂多态或三方依赖按需点击挂载唯一外部 LSP，空闲或关闭即释放进程。
5. **非守护进程轻量会话恢复**：关闭主窗口优雅销毁子进程，下次重启依托持久化 `sessions.json` 与 Provider 声明的 `resume` 参数一键接续上下文。
6. **Windows 终端兼容与 `.cmd` 直启**：`arbiter-ctl` 通过 `std::env::join_paths` 注入 `PATH`，本地 IPC 走回环 TCP + Token 鉴权，并直接解析 npm `.cmd` shim 启动 `node.exe`。

---

## 9. 三通道双工作流发布模型、自更新门禁与通用归档契约

### 9.1 三通道版本线、双工作流职责与公开仓权限边界

```text
main 分支 (Stable):   v0.2.2 ──(Hotfix 直合)──► v0.2.3 ──────────────► v0.2.4 (from preview / dispatch)
                         │                         │ (Merge Commit 回流)      ▲
preview 分支 (Preview):  └─(切出)──► v0.2.3-preview.1 ──► v0.2.4-preview.1 ──┘
                                         ▲                    ▲
特性分支 / Fork PR (Test):               └─ v0.2.4-test.br-* / pr-* ─┘
```

- **三通道标准 SemVer 模型**：预发布版本号核心号始终指向**下一目标正式版**：
  - `Stable`（`main` 分支）：`vX.Y.Z`（`prerelease: false, make_latest: true`），允许 P0/P1 Hotfix（`hotfix/*`）直接合入 `main` 发布补丁正式版；
  - `Preview`（`preview` 分支）：`vX.Y.Z-preview.N`（`prerelease: true, make_latest: false`），发版前强制校验已包含最新已公开正式版，缺失则阻断并提示合入 `origin/main`；
  - `Test`（特性分支或受控 Fork PR）：`vX.Y.Z-test.<slug>.M`（`prerelease: true, make_latest: false`），打包为独立 `Arbiter Test`，同 `slug` 滚动保留最新 2 个公开版本。
- **双工作流职责拆分与旧流程下线**：
  - `.github/workflows/ci.yml`：`on.pull_request.branches` 为 `[main, preview]`，在 8 Crate 基线上只读校验编译与三二进制 `--version`；
  - `.github/workflows/release-build.yml`（只读构建）：全 Job 仅声明 `permissions: { contents: read }`、`persist-credentials: false`，不绑定 Environment 或任何发布 Secrets，产出三平台安装包、`SHA256SUMS.txt` 与 `build-manifest.json` Artifact；
  - `.github/workflows/release-publish.yml`（受保护发布治理）：固定从受保护默认分支 `main` 加载定义，写作业（`publish`、`cleanup-test-releases`、`reconcile-cleanup`）绑定仅允许 `main` 部署的 `environment: release-publisher`，通过 `workflow_run`（`Build Release Artifacts`）、`delete`、`pull_request_target(closed)`、`schedule`（6h 巡检）与受控 `workflow_dispatch` 执行独立校验与发布治理；
  - **禁用旧 `.github/workflows/release.yml`**：平台级执行 `gh workflow disable release.yml` 并从 `main` 删除旧文件，彻底阻断未同步历史分支自带 `contents: write` 触发构建或发版。
- **公开仓真实权限边界、互斥命名空间与 Fork PR 受控提测**：
  - GitHub 文件路径 Push Rulesets 仅适用于私有/内部仓，公开仓维护者可直接操作 Release；因此公开仓 `zzhao5726/arbiter` 严格执行**维护者（`Write`/`Admin`）vs 非维护者（`Read`/`Triage`，严禁 `Write`）**角色边界，配合 `Workflow permissions = Read-only`、`main`/`preview`/`v*` Rulesets（Bypass 仅限专用发布 GitHub App）与 **GitHub Immutable Releases**。
  - 互斥测试命名空间 `sanitize_test_slug(kind, key)`：同仓特性分支生成 `br-<label>-<fp6>`（小写截断 18 字符 + 6 位 SHA-256 指纹），Fork PR 生成 `pr-<N>-<fp6>`，数学正交彻底隔离同仓名为 `pr-42` 的分支与 Fork PR `#42`。
  - **非维护者 Fork PR 受控提测（防 TOCTOU）**：维护者人工审阅 Fork PR `#<N>` 后从受保护 `main` 触发 `release-build.yml` 的 `workflow_dispatch(channel=test, pr_number, expected_head_sha)`；顶层动态 `run-name` 设为 `Build Test PR #<N> [<expected_head_sha>] (test)`，使在途运行可通过 `display_title` 精确反查绑定 PR 与 SHA；`prepare` 与 `release-publish.yml` 双重核验触发者具备维护权限、PR 仍为 `open` 且 `pr.head.sha == expected_head_sha`，并通过 `refs/pull/<N>/head` 拉取校验提交 SHA 严格等于 `expected_head_sha` 后由发布 App 公开并在 PR 评论下载提示。
- **唯一发布 App 与入口立即去重**：全仓禁用 `GITHUB_TOKEN` 创建/编辑/删除 Release 或创建回流 PR，统一由 `release-publisher` 内的专用发布 GitHub App（`RELEASE_APP_ID` + `RELEASE_APP_PRIVATE_KEY` 现场换取短时 Token）执行写操作；`release-build.yml` 的 `prepare` Job 首行核验 `github.event.sender.login == vars.RELEASE_APP_BOT_LOGIN && github.event.sender.type == 'Bot'`，对 App 快进 `main` 与推 Annotated Tag 触发的回响 `push` 零时间窗立即跳过构建，并辅以 Tag annotation `Published-By: release-publish`、纯文档 / `[skip release]` / `preview` 空推去重兜底。

### 9.2 发布串行治理、Stale Stable Gate 与零接管 Draft 状态机

- **「提交 ↔ 版本」双向去重与两阶段幂等**：在 `release-publish.yml` 串行并发组内校验证明：① 同一 Tag 不得指向不同 commit；② 同一 commit 不得在同通道换号重发（`legacy_beta_bridge` 为唯一动态迁移白名单）；③ 若 `$TAG` 已指向同一 `$SOURCE_REF` 且资产完整已公开，置 `already_published = true` 跳过阶段 1 上传/推 Tag/公开，直接进入阶段 2 幂等执行回流 PR 与清理补偿。
- **`arbiter-publish-stable` 串行锁 Stale Stable Gate**：对所有尚未公开的 `stable` 候选（覆盖 `main` push、手工 Tag、`workflow_dispatch`、GitHub 原生 Re-run 与 `build_run_id` 补跑），拉取权威远端状态并筛出全部已公开正式版（`draft == false && prerelease == false` 且匹配 `^v\d+\.\d+\.\d+$`）计算 `max_published_stable`，并获取 `GET /repos/{repo}/releases/latest` 的 `current_latest_tag`：
  - **严格仅以已公开正式版与 `/releases/latest` 作版本与祖先锚点**：未公开或被拒后残留在远端的裸 Tag 严禁作为正式版本基准或祖先锚点（`prepare` 自动递增正式版本号时亦跳过远端已占用裸 Tag 名）；
  - 对非自身 `$TAG` 的已公开参考版本 `ref_tag`，必须同时满足 `semver($TAG) > semver(ref_tag)` 与 `git merge-base --is-ancestor "refs/tags/${ref_tag}^{commit}" "$SOURCE_REF"`；任一失败立即判定为过时正式版构建并中止，绝不新建/公开 Draft、不推 Tag、不快进 `main`、不调用 `PATCH make_latest=true`，防止 `/releases/latest` 回拨至历史正式版。
- **`(publish_run_id, publish_run_attempt)` 零接管 Draft 与幂等续行**：
  - 每次进入写阶段（含 GitHub 原生 Re-run 递增 `github.run_attempt`），均无条件先删除 `$TAG` 下所有既有 Draft（`404` 视为幂等），随后新建独属于本次 `(publish_run_id, publish_run_attempt)` 的全新 Draft（正文嵌入 `arbiter-draft-meta`），绝不复用或接管旧 Draft；
  - `reconcile-cleanup` 遇未公开 Draft 时查询不可变尝试级端点 `GET /repos/{repo}/actions/runs/{R_old}/attempts/{A_old}`，仅当 `attempt.status == "completed"` 且 `now - created_utc > 24h`（或非 App 毒化 Draft）才清理；
  - 资产上传并回读核验后，在已通过 Stale Stable Gate 的前提下检查远端 `refs/tags/$TAG`：若已存在且指向同一 `$SOURCE_REF^{commit}`，跳过推 Tag 直接幂等续行 **`PATCH /repos/{repo}/releases/{new_draft_id}`**（`draft: false`, `make_latest: "true" | "false"`）；公开后立即调用 `GET /repos/{repo}/releases/latest` 核验 `stable` 返回 `$TAG`（且 `prerelease == false`）、非 `stable` 通道不等于 `$TAG`。
- **关闭 PR 代际防误删与迟到 `delete` 保守跳过**：
  - `pull_request_target(closed)`（覆盖 `merged == true | false`）与 `reconcile-cleanup` 共用 `arbiter-publish-test-${slug}` 串行锁：对 `pr-<N>-<fp6>` 实时调用 `GET /repos/{repo}/pulls/<N>`，若 `state != "closed"`（排队期间已重开）立即放弃清理；锁定 `closed_at = pr.closed_at`，仅取消 `run.created_at <= closed_at` 的旧代际构建并仅删除 `arbiter-test-meta`（交叉校验 `build_run_id`）满足 `build_created_at <= closed_at` 的测试 Release/Tag（删除前二次复核 PR 未重开），确保 PR 关闭后快速重开且提交 SHA 未变时绝不误删；
  - 对同仓 `br-<label>-<fp6>`，合入仅清理 `tag_sha` 为 `pr_head_sha` 祖先的旧代际测试版；`delete` 事件持锁后现场执行 `git ls-remote --heads`——分支已不存在则全量清理，若捕获到分支已重新存在（因 GitHub `delete` Webhook 不含删除时间与旧 SHA 证据）则保守跳过任何破坏性删除与取消，交由后续构建滚动留 2 与最终清理回收。
- **Hotfix `main -> preview` 回流与 `v0.2.2-beta.1` 动态桥接**：
  - 阶段 2 检测到 `channel == "stable"` 且 `!is_ancestor($SOURCE_REF, origin/preview)` 时，幂等创建/核对 `main -> preview` 回流 PR（要求以 Merge Commit 保留祖先拓扑，权限受限时降级输出摘要警告）；
  - 合入 `v0.2.2-beta.1` 领先的 5 个提交建立 8 Crate 基线以保证处于全部正式版祖先链中；发布首个实际公开三通道正式版 `v<first_core>`（如无占名 `v0.2.3`，占名顺延 `v0.2.4`）后，严格从 `refs/tags/v<first_core>` 切出 `origin/preview`，并从 `main` 触发 `workflow_dispatch(legacy_beta_bridge=true)` 动态发布同核同提交 **`v<first_core>-beta.1`**（`prerelease = true, make_latest = false`）平滑桥接存量 `v0.2.2-beta.1` 用户；错过桥接窗口的旧 `Beta` 用户可通过旧版切 `Stable` 在线升级、手动覆盖安装新版（自动保留 `"channel": "beta"` → `Preview` 迁移）或按需补发 `legacy_beta_bridge=true` 完成升级。

### 9.3 跨平台双风味打包、客户端自更新门禁与 `DATA_SCHEMA_VERSION` 护栏

- **三平台双风味 3 二进制打包**：`scripts/package-app.sh` 接收第 4 参数 `VARIANT`（`standard` / `test`），三平台均完整打包 `arbiter`、`arbiter-ctl` 与 `arbiter-pty-host` 三个核心二进制；`scripts/gen_icon.py --badge test` 为测试版叠加橙红色 `TEST` 角标：
  - **macOS**：分别打包 `Arbiter.app`（`io.github.arbiter.desktop`）与 `Arbiter Test.app`（`io.github.arbiter.desktop.test`），`Info.plist` 版本号剥离预发布后缀（`BUNDLE_VERSION=${VERSION%%-*}`），完整版本号由内嵌常量 `ARBITER_BUILD_VERSION` 承载；
  - **Linux**：`.deb` 包名分别为 `arbiter` 与 `arbiter-test`（`DEBIAN/control` `Version` 使用 `${VERSION/-/~}`）；`arbiter-test` 将全部 3 个二进制装入 `/opt/arbiter-test/` 并软链 `/usr/bin/arbiter-test -> /opt/arbiter-test/arbiter`，依赖 `/proc/self/exe` 解引用使 `sync_arbiter_ctl_binary` 与 `sync_pty_host_binary` 隔离复制测试版组件且零 `/usr/bin` 文件冲突；
  - **Windows 事务性三二进制回退**：`.zip` 与 NSIS 均携带 `{Arbiter|ArbiterTest}.exe`、`arbiter-ctl.exe`、`arbiter-pty-host.exe` 及对应图标（分别安装至 `%LOCALAPPDATA%\Programs\Arbiter` 与 `Arbiter Test`）。`WINDOWS_RELAUNCH_SCRIPT` 参数化必填 `$TargetExeName`：在 `PendingExitIntent::UpdateRelaunch` + `hub.detach_all()` 后先将现存 3 个二进制及图标完整备份至 `%TEMP%\arbiter-update-backup-<pid>`，`.zip` 先解压暂存校验三件套齐全再写入、NSIS 核验退出码 `0` 与 3 二进制刷新；**任一环节失败立即整套还原 3 个旧二进制后再拉起完整旧版**（保持 `updater.json` 不变），严禁三二进制版本混杂启动。
- **跨上限 `matching-refs` 续探测与门禁矩阵**：
  - 结合 `GET /repos/{repo}/releases?per_page=100`（沿 `Link` 翻页扫描）与 `GET /repos/{repo}/git/matching-refs/tags/v` 按批跨上限续探测（跳过 404、`draft` 或缺少本平台对应风味前缀资产的条目）；触及单轮请求预算或 `X-RateLimit-Remaining <= 5` 时返回 `probe_truncated = true`、`skipped_incomplete_count`、`next_probe_cursor` 与中文 `truncation_reason`，提供「继续探测更早版本」入口，绝不静默误报「已是最新」；
  - `Standard` 主线（`Stable`/`Preview`）升级与切换继续通过 `compare/v{cur}...{target}` 仅放行 `ahead` / `identical`（阻断 Hotfix 窗口期 `preview` 回退），「安装需求测试版」（`InstallSideBySideTest`）豁免 `compare` 并强制校验 `arbiter-test-` 前缀；`Test` 跟踪同 `slug` 仅比较目标 `(core, seq)` 严格递增（无视 rebase/force-push 导致的 `diverged`），跨 `slug` 切换豁免序列阻断。
- **单目录向前兼容三约束与启动护栏**：`Standard` 正式版与预览版沿用 `~/.arbiter/`，遵循「不拆两份目录、JSON 仅做 `#[serde(default)]` 加法扩充、缓存升级仅换前缀互不清理未知顶层文件」约束；由 `DATA_SCHEMA_VERSION` 护栏（见 §7.2）取代 `ARBITER_BUILD_SEQ` 消除 Hotfix 与 `preview` 分叉时的启动阻断死锁。

### 9.4 通用 `BaseRefOrigin` 归档与建树基准契约

- **强类型来源解析（`resolve_worktree_base_ref`）**：分离「建树 `git_ref`」与「持久化归档目标 `(short_branch, BaseRefOrigin::{ Remote { remote }, Local })`」，建立不可破坏不变式：凡 `Remote { remote }` 必须严格配对 `<remote>` 上的真实远端短名（当从 `HEAD` 建树且存在异名上游跟踪如本地 `integration` 跟踪 `upstream/release/v2` 时，持久化 `short_branch = "release/v2"`、`origin = Remote { remote: "upstream" }`；显式或无上游本地分支锁定 `Local`，绝不隐式回退 `origin`）；`normalize_branch_short_name` 结合远端列表剥离前缀，完整保留 `release/v2` 等斜杠分支名。
- **`unpushed` 统计与双向合并默认不变量**：`WorkspaceRepoTarget` 与 `RepoGitStatus` 透传 `base_ref` 供 `count_unpushed_commits_fallback` 精确统计非 `origin` 与斜杠分支的未推送提交；但严格禁止将只读 `base_ref` / `base_origin` 反推为双向合并 `PushToTarget` 的默认推送远端（默认仍优先 `origin`）。
- **4 级归档目标回退链与读/推/提 PR 解耦**：`archive_openspec_repo_with_branch_and_mr` 按「① 归档步骤 2 逐仓改选 → ② `MountedSubRepo.{base_branch, base_origin}` → ③ `RootProject.repo_base_branches`（可在项目协同与规范设置弹窗编辑） → ④ Git 自动探测」解析 `(BaseRefOrigin, target_base_branch)`，严格解耦读基准（`BaseRefOrigin`）、推送远端（可写 `origin`）与 PR 目标仓（如 `upstream` + 可写 `origin` Fork 时执行 `gh pr create --repo <upstream_slug> --base <target> --head <fork_owner>:<archive_branch>`，绝不向只读 `upstream` 发起 `git push`；`Local` 仅本地合流并跳过远端 PR）；非 Git SpecHub（`!repo_path.join(".git").exists()`）按 `NonGitLocal` 放行，无效目标或远端仅存在同名 Tag 返回 `InvalidTarget` 立即标红阻断。
