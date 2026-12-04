# Arbiter 系统架构与交互设计规格书

> 本文档定义 **Arbiter（仲裁者）** `v0.2.0` 的核心架构、模块划分、数据结构、协同协议、代码检视/合并引擎与双分支发布规范。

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

整个工程采用单 Cargo Workspace 管理，划分为 7 个职责正交的 Crate：

```mermaid
flowchart TD
    APP["arbiter-app (gpui-kit)<br/>主窗口 / 三级左栏 / 终端工作台 / 4阶段看板<br/>文件编辑与导航 / Diff批注 / 两层冲突解决器 / 更新器"]

    subgraph Core["进程内共享核心引擎 (Arc + Async Channels)"]
        WS["arbiter-workspace<br/>RootProject & 二元 Workspace 模型<br/>多子仓 .worktrees 管理 / 启动版本护栏"]
        SW["arbiter-swarm<br/>portable-pty + alacritty_terminal 终端池<br/>本地 IPC 服务 / 三级忙闲 / 熔断 / SpecFlow 状态机"]
        IDX["arbiter-index<br/>StringPool 基座 + Worktree 覆盖层 AST 引擎<br/>惰性引用扫描 / Maven POM / SingleActiveLsp & jdtls"]
        GIT["arbiter-git<br/>git CLI + similar 行级 Diff<br/>双向合并 / 临时 Detached Worktree / 三路冲突模型"]
        PLG["arbiter-plugin<br/>24 款 CLI Provider + 会话探测 + OpenSpec 归档/MR<br/>AI 用量与余量协议 / mlua Luau 沙箱与 UiNode"]
    end

    CTL["arbiter-ctl (独立轻量二进制)<br/>注入终端 $PATH，通过本地 IPC 与 arbiter-swarm 通信"]

    APP --> WS
    APP --> SW
    APP --> IDX
    APP --> GIT
    APP --> PLG
    SW --> WS
    SW --> PLG
    CTL --> WS
    CTL <-->|"UDS / Loopback TCP + Token (JSON-Line)"| SW
```

| Crate 名称 | 核心职责 | 关键依赖与技术栈 |
| :--- | :--- | :--- |
| `arbiter-app` | 主程序入口、`--self-check` 无窗口端到端自检、GPU 界面渲染（左栏树、顶栏、`Swarm`、`Board`、`Code`、`Diff`、两层冲突解决器、21 个模态弹窗与双通道更新器） | `gpui-kit`, `lsp-types`, `mermaid-rs-renderer`, `regex`, `trash`, `tracing-subscriber` |
| `arbiter-workspace` | 维护 `RootProject` 与 `Workspace`（`Physical` / `Virtual`），SpecHub 与分支命名模板，扫描 `.worktrees` 与子仓库，安全/强制清理（含本地分支），及 `CURRENT_BUILD_SEQ` 启动护栏 | `anyhow`, `serde`, `serde_json`, `uuid` |
| `arbiter-swarm` | 跨平台 PTY 终端池与网格状态机（含 SGR 样式与 `alt_screen` 滚屏）、28 种 IPC 请求服务端、三级忙闲审批检测、10s 打字冷却与 6 跳熔断唤醒、4 阶段 SpecFlow 状态机 | `portable-pty`, `alacritty_terminal`, `sysinfo`, `regex`, `serde_json` |
| `arbiter-plugin` | 24 款内置 AI CLI Provider + Shell 配置与 6 种注入模式、7 家原生会话探测/4 家双向重命名、OpenSpec CLI 管理与多仓归档/MR、4 源 Token 统计与按需余量、Luau 沙箱与 13 种 `UiNode` | `mlua` (`luau`), `toml`, `serde`, `serde_json`, `sha2` |
| `arbiter-ctl` | 轻量协同 CLI 二进制，启动时同步执行防降级护栏，为终端内 Agent 提供 `spec` / `discovery` / `send` / `broadcast` / `peers` / `repo` / `hook` 等命令 | `arbiter-swarm`, `arbiter-workspace`, `serde_json` |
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

配置、索引与运行态数据统一存放在用户主目录 `~/.arbiter/`（Windows 下为 `%APPDATA%\arbiter\` 或 `%USERPROFILE%\.arbiter\`，支持环境变量 `ARBITER_HOME` 覆盖）：

```text
~/.arbiter/
├── last_run.json                # 启动防降级护栏记录 { version, build_seq }
├── updater.json                 # 更新偏好（channel: stable/beta, auto_check, auto_download, dismissed_tag）
├── projects.json                # RootProject、Workspace、SpecHub 与分支命名模板注册表
├── java_lsp.json                # 本机 JDK / jdtls 自定义与托管路径配置
├── openspec-cli.json            # OpenSpec CLI 自定义安装/升级/卸载命令与镜像源配置
├── cli-env-cache.json           # CLI 工具探测与 6h 更新缓存
├── editor-prefs.json            # 编辑器自动保存等界面偏好
├── providers/                   # 声明式 CLI Provider 插件目录（24 款内置释放与用户 *.toml）
├── plugins/                     # Luau + 原生声明式 UiNode 插件（<id>/manifest.toml + init.luau）
├── tools/                       # Arbiter 托管的外部工具（jdtls/、jdk/temurin-21/）
├── bin/
│   └── arbiter-ctl              # 启动自动覆盖同步的协同 CLI 二进制
├── prompts/                     # 会话级系统提示词与 Hook 临时文件
├── run/                         # 本地 IPC Unix Domain Socket 文件
├── clipboard/                   # 终端剪贴板截图落盘 PNG（自动清理 7 天前文件）
├── updates/                     # 下载的更新包缓存（按 tag 子目录存放）
├── tmp-merge-worktrees/         # 受管反向合并临时 Detached Worktree 与租约元数据
├── cache/
│   ├── base_v2_*.json           # RootProject StringPool AST 基座缓存
│   └── overlay_v2_*.json        # Worktree 增量覆盖 AST 缓存
└── workspaces/
    └── <workspace-id>/
        ├── terminals.json       # 终端角色、Provider ID 与布局配置
        ├── sessions.json        # 关联/重命名会话元数据
        ├── board.json           # 兼容看板状态
        ├── spec_flow.json       # 工作区 SpecFlow 激活变更与编排状态
        ├── flows/               # 按变更 slug 隔离的 SpecFlow 运行时状态（含 _scratch.json）
        ├── discoveries.json     # 一句话需求孵化记录与终稿路径
        ├── decisions.md         # 共享架构与契约决策日志
        ├── handoffs/            # 任务交接与打回上下文数据包
        └── swarm-timeline.jsonl # 跨终端调用与批注打回历史事件流
```

---

## 8. 关键边界场景与工程收敛决策（Engineering Decisions）

1. **人类打字防抢占（焦点 + 10 秒键盘冷却）**：当焦点停留在目标终端且最近 10 秒内存在未提交键盘输入时，自动唤醒消息暂存队列并弹出提示等待人工放行或冷却结束。
2. **基准分支智能探测与单仓覆盖**：自动探测按 `refs/remotes/origin/HEAD` → `master` → `main` → 当前 `HEAD` 顺序回退，并支持项目级与新建 Worktree 逐仓下拉覆盖。
3. **非侵入式静默提示词注入**：禁止在终端刚启动时发送可见首条消息消耗 Token；统一走各 CLI 原生参数/环境/插件钩子注入，无原生接口者统一退化至 `FirstMessage` 首次派单附言。
4. **纯 AST 消歧 + 按需单活外部 LSP**：内置引擎依托包名、导入与类型家族收敛命中，复杂多态或三方依赖按需点击挂载唯一外部 LSP，空闲或关闭即释放进程。
5. **非守护进程轻量会话恢复**：关闭主窗口优雅销毁子进程，下次重启依托持久化 `sessions.json` 与 Provider 声明的 `resume` 参数一键接续上下文。
6. **Windows 终端兼容与 `.cmd` 直启**：`arbiter-ctl` 通过 `std::env::join_paths` 注入 `PATH`，本地 IPC 走回环 TCP + Token 鉴权，并直接解析 npm `.cmd` shim 启动 `node.exe`。

---

## 9. 双分支双通道发布模型、更新门禁与数据兼容规范

### 9.1 版本线模型与分支职责
```text
main 分支（正式版）:  v0.2.0 ──────────────────────────────► v0.2.1（由 beta.N 转正并快进）
                         │                                      ▲
beta 分支（测试版）:     └─► v0.2.0-beta.1 ─► … ─► v0.2.0-beta.N ─┘
```
- **分支职责**：`main` 分支专责发布正式版（`prerelease: false`）；`beta` 分支专责发布测试版（`prerelease: true`）。
- **版本线单向关闭**：测试版核心号始终等于当前最新稳定版（如 `0.2.0-beta.1..N`）；当通过 `workflow_dispatch` 选择 `channel=stable` 转正时，流水线**强制校验并锁定当前稳定线最大 `beta.N` 的提交**构建 `v0.2.1`（`bump` 默认 `patch`，可显式指定 `minor`/`major`），同时将 `main` 快进至该提交，旧 `0.2.0-beta.*` 测试线永久关闭。
- **macOS Bundle 版本适配**：`scripts/package-app.sh` 自动将 `Info.plist` 中的 `CFBundleShortVersionString` 与 `CFBundleVersion` 剥离 `-beta.N` 后缀以满足 Apple 规范，完整版本由内嵌常量 `ARBITER_BUILD_VERSION` 承载。

### 9.2 客户端更新判定与启动防降级护栏
- **不再用 semver 大小判定升级**：因 `0.2.0` → `0.2.0-beta.5` 代码前进但 semver 更低、`0.2.0-beta.5` → `0.2.0` 代码回退但 semver 更高，客户端统一通过 GitHub `GET /repos/zzhao5726/arbiter/compare/v{current}...v{target}` 判定代码包含关系，仅 `ahead` 或 `identical` 允许升级/切换，其余状态一律保守阻止。
- **通道切换原子事务与回滚**：切换通道前先拉取目标通道最新版本并校验全套门禁；不满足时绝不修改本地偏好；门禁通过后清空跨通道状态并下载安装，若下载/校验/替换失败自动回滚原通道配置。
- **启动级单调序列护栏**：CI 在全量历史下注入 `ARBITER_BUILD_SEQ=$(git rev-list --count <source_ref>)`；桌面端 `arbiter` 与命令行 `arbiter-ctl` 启动时校验 `last_run.json`，`CURRENT_BUILD_SEQ < stored.build_seq` 时拒绝启动，彻底封堵手动安装旧包造成的降级数据破坏。
- **单目录向前兼容三约束**：不拆分两份数据目录；JSON 模型只做 `#[serde(default)]` 加法扩充；缓存格式升级仅换文件前缀（如 `base_v2_*`），互不清理未知顶层目录。
