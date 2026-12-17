# 架构与工作区模型（`architecture-and-workspace`） 知识沉淀

| 属性 | 内容 |
|------|------|
| 仓库 | `arbiter` |
| 变更标识 | `architecture-and-workspace` |
| 来源分支 | `main` |
| 归档分支 | `main` |
| 归档日期 | 2026-12-17 |

## 1. Rust Workspace 模块划分

`arbiter` 采用单 Cargo Workspace 管理，包含 7 个单向无环依赖的 Crate（`default-members` 为 `arbiter-app`、`arbiter-ctl`、`arbiter-pty-host`）：

| Crate | 核心职责 | 关键依赖与实现位置 |
|---|---|---|
| `arbiter-workspace` | `RootProject` 与 `Workspace` 模型、`.worktrees` 扫描与子仓运维、`BaseRefOrigin`、双风味 `arbiter_home()` 与 `DATA_SCHEMA_VERSION` 护栏、测试版只读导入 | `crates/arbiter-workspace/src/` |
| `arbiter-git` | 多仓并行状态与 `similar` 行级 Diff、提交历史、`ff-only` 预同步、受管临时 Detached Worktree 合并与三路冲突对齐 | `crates/arbiter-git/src/` |
| `arbiter-plugin` | 15 款内置 AI CLI Provider + 独立 Shell、原生会话扫描/重命名/删除、隔离无头短标题与 AI 提交说明、OpenSpec 归档/MR、按需配额、`mlua` Luau 沙箱 | `crates/arbiter-plugin/src/` |
| `arbiter-swarm` | 本地/托管 PTY 终端池、`alacritty_terminal` 状态机、本地 IPC 服务、三级忙闲审批、10s 打字冷却与 6 跳熔断、SpecFlow 状态机与 `/btw` 旁聊 | `crates/arbiter-swarm/src/` |
| `arbiter-pty-host` | 按 `--home` 隔离的独立轻量 PTY 守护进程，维护内存+落盘滚动回放缓冲并支撑更新重启无损 `Detach` / `Attach` | `crates/arbiter-pty-host/src/` |
| `arbiter-ctl` | 轻量协同命令行工具，注入终端 `$PATH` 并通过 `ipc-active.json` / 环境变量与 `arbiter-swarm` 通信，启动时执行只读架构护栏校验 | `crates/arbiter-ctl/src/main.rs` |
| `arbiter-app` | 主桌面入口与 `--self-check` 无窗口端到端自检，基于 `gpui-kit 0.11.0`（内置 15 种 Tree-sitter 语法高亮）渲染主画布、看板、编辑器、Diff、设置中心与三通道更新器 | `crates/arbiter-app/src/` |

---

## 2. 两层工作区模型与多子仓 Worktree

### 2.1 `RootProject` 与 `Workspace`
- **`RootProject`**（`crates/arbiter-workspace/src/model.rs`、`scanner.rs`）：与物理根目录强绑定，递归扫描深度不超过 4 层的子 Git 仓库（跳过 `.git`、`.worktrees`、`node_modules`、`target`、`dist`、`.idea` 及隐藏目录；`$HOME` 目录跳过自动扫描）。支持记录每仓默认基准分支（`repo_base_branches`）、`SpecHubConfig`（`BranchPr` 拉分支提 PR / `MainDirect` 直连主干）、分支命名模板（`BranchNamingConfig`，支持 `{slug}` / `{change_id}` / `{repo}` 及单仓覆盖）与提交模板（`commit_template`）。
- **`Workspace`**：
  - `WorkspaceKind::Physical { path, worktree_spec }`：普通物理目录或 `<root>/.worktrees/<name>` 多子仓 Worktree 容器。`WorktreeSpec` 持久化 `branch_name`、`change_slug`、`change_id`、`primary_repo`（主仓 `★`）、`ref_repos`（只读参考仓）与 `mounted_repos: Vec<MountedSubRepo>`。
  - `WorkspaceKind::Virtual`：共享 `RootProject.root_path` 的会话分组，每个根项目内置不可删除的默认虚拟空间（`DEFAULT_WORKSPACE_NAME = "默认"`），支持自定义分组、同层拖拽排序与跨虚拟空间整理会话。

### 2.2 存量反推、挂载卸载与 `BaseRefOrigin`
- **存量反推**：扫描 `<root>/.worktrees/*` 二级目录 `.git` 指针（或 `git rev-parse --git-common-dir`）反推 `origin_repo_path` 与分支名，保留原有 UUID、标题、SpecHub 标记与基准记录，自动清理仅含 `.DS_Store` / `Thumbs.db` / `.idea` / `.openidea` 的空容器。
- **无软链接参考仓**：Worktree 容器只放置真实检出的子仓，未挂载仓库通过环境变量 `ARBITER_ROOT_PROJECT_DIR` 与文件视图只读参考仓库树提供参照，规避跨平台软链接权限问题。
- **安全/强制卸载**：`crates/arbiter-workspace/src/worktree_ops.rs` 非强制卸载前全仓原子预检未提交改动、未追踪文件与相对基准的未推送提交，联动回收本地业务分支与 `openspec-archive/<branch>` 归档分支（保护默认/主干分支及在其他 Worktree 检出的分支）。
- **通用基准分支 `BaseRefOrigin`**：`MountedSubRepo` 记录 `base_branch` 与强类型 `BaseRefOrigin::{ Remote { remote }, Local }`，同步写入 `<arbiter_home>/worktree-bases.json` 伴生文件，加载时自动回填自愈。

---

## 3. 双风味隔离、启动护栏与持久化目录契约

### 3.1 `AppFlavor` 与 `arbiter_home()` 真相源
`crates/arbiter-workspace/src/lib.rs` 统一提供 `arbiter_home()`，优先读取非空 `ARBITER_HOME` 环境变量，否则按编译期风味隔离数据目录：

| 风味 | 判定规则 | `app_id()` | Unix 默认目录 | Windows 默认目录 |
|---|---|---|---|---|
| `AppFlavor::Standard` | 默认（正式版 / 预览版） | `io.github.arbiter.desktop` | `~/.arbiter/` | `%APPDATA%\arbiter`（回退 `%USERPROFILE%\.arbiter`） |
| `AppFlavor::Test` | `ARBITER_APP_VARIANT=test` 或版本号含 `-test.` | `io.github.arbiter.desktop.test` | `~/.arbiter-test/` | `%APPDATA%\arbiter-test`（回退 `%USERPROFILE%\.arbiter-test`） |

`crates/arbiter-workspace/src/standard_import.rs` 支持测试版向正式版数据目录执行只读扫描，并将选中的项目与工作区结构增量合并导入测试版（不复制运行态进程或污染源目录）。

### 3.2 `DATA_SCHEMA_VERSION` 启动护栏与原子写盘
- **`last_run.json`**：桌面端启动调用 `check_startup_schema_guard(true)`，`arbiter-ctl` 启动调用只读模式 `check_startup_schema_guard_in_home(&home, false)`。校验 `DATA_SCHEMA_VERSION`（当前 `1`）与 `flavor`（`standard` / `test`），若数据目录由更高架构版本写入或跨风味混用 `ARBITER_HOME`，直接阻断启动（桌面端弹出轻量阻断提示窗，不初始化 `ProjectStore`）。
- **原子写盘 `atomic_write_bytes`**：全仓持久化统一使用临时文件原子替换；Unix 端敏感文件在 `OpenOptions` 建文件阶段即设置 `0o600` 权限，消除写入后 `chmod` 竞态窗口。

### 3.3 `<arbiter_home>/` 目录结构
```text
<arbiter_home>/
├── last_run.json                  # 启动护栏记录 { version, schema_version, build_seq, flavor }
├── app-prefs.json                 # 外观主题、通知开关、侧栏固定项、AI 标题/提交配置
├── terminal.json                  # 终端字体、主题、光标、Option as Meta、Triggers 等偏好
├── editor-prefs.json              # 编辑器自动保存等界面偏好
├── updater.json                   # 发布通道偏好（channel / channel_v2 / tracked_test_slug / 自动检查下载）
├── updater-pending.json           # 外部安装或跨重启更新意图（7 天 TTL 对账）
├── projects.json                  # RootProject、Workspace、SpecHub 与分支命名配置
├── worktree-bases.json            # 伴生工作区基准分支与 BaseRefOrigin 映射
├── model-cache.json               # CLI 可用模型列表探测缓存
├── session-title-ai-cache.json    # 原生会话短标题 AI 提炼三元组缓存
├── openspec-cli.json              # OpenSpec CLI 自定义安装/升级/卸载与镜像源配置
├── cli-env-cache.json             # CLI 工具版本与安装状态探测缓存
├── providers/                     # 15 款内置与用户自定义 CLI Provider TOML 配置
├── plugins/                       # Luau 插件目录（<id>/manifest.toml + init.luau）
├── bin/arbiter-ctl                # 启动同步的协同 CLI 二进制
├── runtime/                       # 版本化 arbiter-pty-host 副本及 scrollback/ 回放目录
├── run/                           # ipc-active.json、arbiter-<pid>.sock 与 pty-host-v1.{json,sock}
├── prompts/                       # 阶段提示词与草稿附件临时目录
├── updates/                       # 更新包下载与暂存目录
├── tmp-merge-worktrees/           # 受管临时 Detached Worktree 与租约元数据
└── workspaces/<workspace-id>/
    ├── terminals.json             # 终端布局、Provider、会话关联与折叠状态
    ├── inboxes.json               # 待投递给忙碌终端的唤醒消息队列
    ├── sessions.json              # 会话关联与重命名元数据
    ├── spec_flow.json             # 工作区 SpecFlow 当前模式、规格根与活跃变更
    ├── flows/                     # 按变更隔离的 SpecFlow 运行时状态（含 _scratch.json）
    ├── discoveries.json           # 一句话需求孵化记录与终稿路径
    ├── decisions.md               # 共享架构与契约决策日志
    ├── handoffs/                  # 任务交接与打回上下文数据包
    └── swarm-timeline.jsonl       # 跨终端调用与协作事件时间线
```
