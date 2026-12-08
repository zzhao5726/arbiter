# 单一极简 PTY Host 无损重启与任务保活

## 1. 背景与根因

当前 Arbiter 点击「更新并重启」时会强制中断所有运行中的 Agent 任务与终端进程，代码级根因如下：

1. **更新重启入口缺少运行态保护与闭环**：`crates/arbiter-app/src/state.rs` 的 `relaunch_updated_app_action` 未检查 `hub.any_busy()`，直接置 `force_quit_confirmed = true` 退出；且在存在未保存文件时弹出的退出确认框点击「保存全部并退出」后直接 `cx.quit()`，丢失了拉起新版应用的后续动作（存量 Bug）。
2. **PTY 强绑定 GUI 进程**：`crates/arbiter-swarm/src/terminal.rs` 中 `ManagedTerminal` 直接在 GUI 主进程内持有 `portable-pty` 的 `MasterPty` 与 `Child`；GUI 退出时 `SwarmHub::shutdown_all` 强制 `kill()` 全部子进程，重启仅能按 `terminals.json` 重新 `spawn` + `--resume`，正在执行的生成流、工具调用与 Shell 任务全部中断。
3. **IPC 寻址绑定单次 GUI PID 与随机 Token**：`crates/arbiter-swarm/src/ipc_server.rs` 绑定 `arbiter-{pid}.sock`（Windows 为随机端口）且 `SwarmHub::new` 生成一次性 `ipc_token`，作为静态环境变量 `ARBITER_IPC_ENDPOINT` / `ARBITER_IPC_TOKEN` 注入子进程；GUI 重启后旧终端内的 `arbiter-ctl` 与 Hook 必然断连。
4. **协同内存态未持久化**：`WorkspaceSwarmState.inboxes`（待投递给忙碌终端的唤醒消息队列）等状态仅驻留内存，重启即丢。

## 2. 已拍板的核心决策

- **架构选型**：采用**单一极简独立二进制 `arbiter-pty-host`**（零重依赖，仅含 `portable-pty` + 基础传输/序列化，不引入 GPUI / `alacritty_terminal` / `mlua`），统一托管所有工作区终端 PTY 生命周期；GUI 仅作为客户端 `attach` / `detach`。
- **平台覆盖**：**macOS 与 Windows 架构同步落地**。
  - macOS/Linux 走 Unix Domain Socket；Windows 走 `127.0.0.1` 回环 TCP + Token，并采用**版本化运行时副本**（如 `~/.arbiter/runtime/arbiter-pty-host-vX.Y.Z.exe`）启动，彻底避开 Windows 覆盖安装时的 `.exe` 文件锁；启动设置 `CREATE_NO_WINDOW` 且不挂入 `KILL_ON_JOB_CLOSE` Job Object。
  - Windows 同步补齐更新重连与无损续接能力（Windows 安装包覆盖安装方式可沿用现有逻辑或按需补齐）。
- **退出保活语义**：
  - **更新重启**：默认全部后台无损保活（GUI 仅 `detach` 不杀子进程），无需中断正在运行的任务。
  - **手动关闭窗口 / 退出应用**：存在运行中（`Busy` / `WaitingApproval`）终端时弹窗二选一——**「后台保活（下次打开续接）」**或**「终止全部终端并退出」**；空闲退出按安全清理策略处理，避免遗忘进程无限残留。
- **配套一致性补强（本期一并包含）**：
  - 有界 / 落盘屏幕回放缓冲（避免常驻大内存膨胀，重启 `attach` 后恢复最近屏幕与历史，且回放阶段静默 `PtyWrite` / `OSC 52` 等副作用）。
  - `arbiter-ctl` 动态 IPC 发现（`~/.arbiter/run/ipc-active.json`）与短时退避重试（覆盖 GUI 重启 1~3 秒空窗）。
  - `SwarmHub` 待投递 `inboxes` 持久化与重启恢复。
  - 修复未保存文件弹窗选择「保存全部并退出」后丢失更新重启动作的存量 Bug。

## 3. 业务场景拆解

### 正常主流程
1. **更新并重启（有/无运行中任务）**：
   - 若存在未保存代码文件，先进入保存确认弹窗；用户确认保存或放弃后，**继续执行原定的重启更新流程**。
   - GUI 持久化工作区终端元数据与未投递 `inboxes`，向 `arbiter-pty-host` 发送 `detach`（不杀子进程），随后退出并拉起新版 GUI。
   - 新版 GUI 启动后连接 `arbiter-pty-host`，枚举并 `attach` 全部存活终端，静默回放环形缓冲重建 `alacritty_terminal` 画面、重发 `resize` 同步窗口尺寸，再无缝接续实时输出流；`SwarmHub` 恢复持久化 `inboxes` 并继续调度。
   - 重启空窗期旧终端内 Agent 执行的 `arbiter-ctl` 命令与 Hook 自动读取最新 `ipc-active.json` 并在短时退避后成功送达新版 GUI。
2. **手动关闭应用**：
   - 若无运行中任务且无用户显式要求后台保活：正常清理空闲终端并退出（Host 下无存活终端时自动退出，零常驻残留）。
   - 若有运行中/待审批终端：弹窗明确展示当前活跃任务并供二选一：「后台保活（下次打开续接）」或「终止全部并退出」。

### 异常 / 并发 / 幂等 / 存量兼容边界
- **Host 协议升级与双代共存**：平时 GUI 更新复用同一 `pty-host` 协议版本；当 `pty-host` 协议发生不兼容升级时，老终端继续由旧版副本 Host 托管至自然结束，新终端由新版副本 Host 托管，旧 Host 名下终端归零后自动退出。
- **回放副作用隔离**：`attach` 灌入历史原始字节流时必须标记 `replaying`，屏蔽 `PtyEventListener` 的 `PtyWrite`、`ColorRequest` 与 `OSC 52` 剪贴板写入，严禁向存活 CLI 注入伪响应或覆写系统剪贴板。
- **重连幂等与防重复 spawn**：启动恢复阶段必须先核对 Host 存活终端清单，已存活的直接 `attach` 复用，仅对已退出或不存在于 Host 的 `terminals.json` 条目走原 `--resume` 恢复逻辑，禁止同一终端双开。
- **Host 不可用 / 崩溃降级**：若 `arbiter-pty-host` 启动失败或连接异常断开，平滑回退本地直连 PTY 模式或给出明确状态提示，不阻塞应用启动。
- **存量兼容与版本守卫**：无 Host 状态文件的旧工作区零报错平滑升级；新增持久化字段全部带 `#[serde(default)]`；兼容 `arbiter-workspace::enforce_startup_version_guard`（`last_run.json`）及 `sync_arbiter_ctl_binary` 覆写节奏。

## 4. 代码影响面雷达

- **涉及子仓**：`arbiter`
- **新增模块**：
  - `crates/arbiter-pty-host`：极简独立二进制，仅负责 `portable-pty` 托管、本地 Socket/回环 TCP 多路复用流服务、每终端有界/落盘环形缓冲、存活生命周期与自动退出。
  - `Cargo.toml` 与 `scripts/` 打包脚本：将 `arbiter-pty-host` 纳入 workspace 与安装包分发。
- **核心改动模块**：
  - `crates/arbiter-swarm/src/terminal.rs`：`ManagedTerminal` 抽象直连 PTY 与 `pty-host` 客户端流通道；支持 `detach`、静默回放标记 `replaying` 及重连 `resize` 同步 `layout_epoch`。
  - `crates/arbiter-swarm/src/hub.rs`：`shutdown_all` 拆分为 `detach_all` 与 `kill_all`；`restore_saved_terminal` 优先对接 Host 存活终端；新增 `inboxes` 持久化与启动恢复。
  - `crates/arbiter-swarm/src/ipc_server.rs`：原子写入/更新 `~/.arbiter/run/ipc-active.json`（含 endpoint、token、pid、时间戳）。
  - `crates/arbiter-ctl/src/main.rs`：IPC 寻址改为优先读取最新 `ipc-active.json`（兼容旧环境变量回退），对连接拒绝/EOF 增加重启窗口期短时退避重试（如 5s 内指数退避）。
  - `crates/arbiter-app/src/state.rs`、`modals.rs`、`main.rs`、`updater.rs`：
    - 运行时同步版本化 `arbiter-pty-host` 副本并按需拉起；
    - 修复 `relaunch_updated_app_action` + `show_unsaved_exit_modal` 保存后丢失重启的 Bug；
    - 区分「更新重启（detach 保活）」与「手动退出（运行中任务二选一弹窗）」。
- **须遵守的既有规范**：
  - `openspec/specs/terminal-interaction-and-emulation/spec.md`（30,000 行 scrollback、`evicted_lines` 零漂移、OSC 52 活跃工作区隔离、`PtyWrite` 无线程泄漏）。
  - `openspec/specs/workspace-session-ui-simplification/spec.md`（`created_at_unix` 稳定排序与 `terminals.json` 兼容性）。
  - `openspec/specs/agent-collab-transparency-and-naming/spec.md`（`phase_tag`、`display_title`、跨终端交接队列与时间线）。

## 5. 非目标范围 (Non-Goals)

- 不实现 GUI（GPUI）二进制热补丁或动态库热加载。
- 不跨操作系统重启/关机保活进程（OS 级重启仍依赖 CLI `--resume`）。
- 不引入外部 `tmux` / `screen` / `zellij` 作为运行时依赖。
- 不将 LSP 服务器纳入跨重启保活范围（重启后按需懒加载）。
- 不改造既有 GitHub Release 通道、SHA256 校验与代码包含关系门禁。