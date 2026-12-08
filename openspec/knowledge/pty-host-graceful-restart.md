# 单一极简 PTY Host 无损重启与任务保活 知识沉淀

| 属性 | 内容 |
|------|------|
| 仓库 | `arbiter` |
| 变更标识 | `pty-host-graceful-restart` |
| 来源分支 | `pty-host-graceful-restart` |
| 归档分支 | `openspec-archive/pty-host-graceful-restart` |
| 归档日期 | 2026-12-08 |
| 归档变更目录 | `openspec/changes/archive/2026-12-08-pty-host-graceful-restart` |
| 关联主规范 | `openspec/specs/pty-host-graceful-restart/spec.md`、`openspec/specs/terminal-interaction-and-emulation/spec.md` |

## 1. 需求背景与目标
当前 Arbiter 点击「更新并重启」时会强制中断所有运行中的 Agent 任务与终端进程，代码级根因如下：

1. **更新重启入口缺少运行态保护与闭环**：`crates/arbiter-app/src/state.rs` 的 `relaunch_updated_app_action` 未检查 `hub.any_busy()`，直接置 `force_quit_confirmed = true` 退出；且在存在未保存文件时弹出的退出确认框点击「保存全部并退出」后直接 `cx.quit()`，丢失了拉起新版应用的后续动作（存量 Bug）。
2. **PTY 强绑定 GUI 进程**：`crates/arbiter-swarm/src/terminal.rs` 中 `ManagedTerminal` 直接在 GUI 主进程内持有 `portable-pty` 的 `MasterPty` 与 `Child`；GUI 退出时 `SwarmHub::shutdown_all` 强制 `kill()` 全部子进程，重启仅能按 `terminals.json` 重新 `spawn` + `--resume`，正在执行的生成流、工具调用与 Shell 任务全部中断。
3. **IPC 寻址绑定单次 GUI PID 与随机 Token**：`crates/arbiter-swarm/src/ipc_server.rs` 绑定 `arbiter-{pid}.sock`（Windows 为随机端口）且 `SwarmHub::new` 生成一次性 `ipc_token`，作为静态环境变量 `ARBITER_IPC_ENDPOINT` / `ARBITER_IPC_TOKEN` 注入子进程；GUI 重启后旧终端内的 `arbiter-ctl` 与 Hook 必然断连。
4. **协同内存态未持久化**：`WorkspaceSwarmState.inboxes`（待投递给忙碌终端的唤醒消息队列）等状态仅驻留内存，重启即丢。

## 2. 本仓实际实现变更
### 提交记录
- 52ea551 feat(pty-host-graceful-restart):人工验收通过
- 6dbec76 fix(pty-host,self-check): 修复 Windows ConPTY 握手阻塞、关闭顺序与冷启动超时
- baca668 feat(pty-host,swarm,app): 实现 PTY Host 独立守护进程、无损保活重启与跨平台更新闭环

### 核心改动文件清单
```text
M	.github/workflows/ci.yml
M	.github/workflows/release.yml
M	Cargo.lock
M	Cargo.toml
M	crates/arbiter-app/Cargo.toml
M	crates/arbiter-app/src/main.rs
M	crates/arbiter-app/src/modals.rs
M	crates/arbiter-app/src/self_check.rs
M	crates/arbiter-app/src/state.rs
M	crates/arbiter-app/src/terminal_view.rs
M	crates/arbiter-app/src/updater.rs
M	crates/arbiter-ctl/src/main.rs
A	crates/arbiter-pty-host/Cargo.toml
A	crates/arbiter-pty-host/src/client.rs
A	crates/arbiter-pty-host/src/lib.rs
A	crates/arbiter-pty-host/src/main.rs
A	crates/arbiter-pty-host/src/protocol.rs
A	crates/arbiter-pty-host/src/replay.rs
M	crates/arbiter-swarm/Cargo.toml
M	crates/arbiter-swarm/src/hub.rs
M	crates/arbiter-swarm/src/ipc_server.rs
M	crates/arbiter-swarm/src/lib.rs
M	crates/arbiter-swarm/src/protocol.rs
M	crates/arbiter-swarm/src/terminal.rs
M	crates/arbiter-workspace/src/lib.rs
M	scripts/package-app.sh
```

<details><summary>变更统计</summary>

```text
.github/workflows/ci.yml                |    8 +-
.github/workflows/release.yml           |    3 +-
Cargo.lock                              |   14 +
Cargo.toml                              |    4 +-
crates/arbiter-app/Cargo.toml           |    1 +
crates/arbiter-app/src/main.rs          |    4 +
crates/arbiter-app/src/modals.rs        |  272 +++++-
crates/arbiter-app/src/self_check.rs    |  413 ++++++++-
crates/arbiter-app/src/state.rs         |  215 +++--
crates/arbiter-app/src/terminal_view.rs |   29 +-
crates/arbiter-app/src/updater.rs       |  238 +++++-
crates/arbiter-ctl/src/main.rs          |   71 +-
crates/arbiter-pty-host/Cargo.toml      |   16 +
crates/arbiter-pty-host/src/client.rs   | 1077 +++++++++++++++++++++++
crates/arbiter-pty-host/src/lib.rs      |   19 +
crates/arbiter-pty-host/src/main.rs     | 1423 +++++++++++++++++++++++++++++++
crates/arbiter-pty-host/src/protocol.rs |  358 ++++++++
crates/arbiter-pty-host/src/replay.rs   |  305 +++++++
crates/arbiter-swarm/Cargo.toml         |    1 +
crates/arbiter-swarm/src/hub.rs         | 1179 ++++++++++++++++++++++---
crates/arbiter-swarm/src/ipc_server.rs  |  335 ++++++--
crates/arbiter-swarm/src/lib.rs         |   14 +-
crates/arbiter-swarm/src/protocol.rs    |   17 +
crates/arbiter-swarm/src/terminal.rs    | 1235 +++++++++++++++++++++------
crates/arbiter-workspace/src/lib.rs     |   81 ++
scripts/package-app.sh                  |   18 +-
26 files changed, 6818 insertions(+), 532 deletions(-)
```
</details>

## 3. 技术方案与架构要点
### 本仓技术方案 (`design.md`)
当前 Arbiter 在触发「更新并重启」或关闭应用时，会强制中断所有运行中的 Agent CLI 任务与交互式 Shell 进程，具体代码级根因如下：

1. **更新重启入口缺少运行态保护与未保存确认闭环**：
   - [`crates/arbiter-app/src/state.rs`](file:///Users/zhao.zhao/project/self-dev/.worktrees/pty-host-graceful-restart/arbiter/crates/arbiter-app/src/state.rs#L25652-L25671) 中 `relaunch_updated_app_action` 未检查 `hub.any_busy()`，且在存在未保存代码文件时仅置 `show_unsaved_exit_modal = true` 并直接返回。
   - [`crates/arbiter-app/src/modals.rs`](file:///Users/zhao.zhao/project/self-dev/.worktrees/pty-host-graceful-restart/arbiter/crates/arbiter-app/src/modals.rs#L8123-L8274) 中 `render_unsaved_exit_modal` 的「保存全部并退出」与「不保存直接退出」按钮在执行完 `lsp.shutdown_all_detached()` 和 `hub.shutdown_all()` 后直接调用 `cx.quit()`，丢失了 `relaunch_app(&target)` 的后续动作（存量 Bug），导致用户点击「立即重启」若有未保存文件会退化为直接退出且无法保活。
   - [`crates/arbiter-app/src/state.rs`](file:///Users/zhao.zhao/project/self-dev/.worktrees/pty-host-graceful-restart/arbiter/crate
…(已截断)

## 4. 任务与验收沉淀
- 任务完成度：14/14
- [x] 1.1 创建极简 `crates/arbiter-pty-host` Crate 骨架并注册至根 `Cargo.toml`（`workspace.members`、`default-members`、`workspace.dependencies`），在 `crates/arbiter-pty-host/src/protocol.rs` 与 `lib.rs` 实现 `PTY_HOST_PROTOCOL_VERSION = 1`、二进制帧编解码（`0x01`/`0x02`/`0x03`、`4 MiB` 单帧上限校验、`PTY_DATA_CHUNK_MAX = 64 KiB` 常量）、`HostEndpointRecord`（含 `executable_path` 字段）、`HostTerminalMeta`（含 `cwd` 字段）、`HostTerminalInfo`、`ClientMessage` 与 `ServerMessage`，并在 `crates/arbiter-workspace/src/lib.rs` 新增共享原子写盘助手 `atomic_write_bytes`（Unix `0o600` + Windows 并发读锁短退避重试）（关联 `design.md` §4.1, §4.2；完成验证：`cargo check -p arbiter-workspace -p arbiter-pty-host` 通过，`cargo tree -p arbiter-pty-host` 确认不含 `gpui-kit`/`alacritty_terminal`/`mlua`/`sysinfo`）
- [x] 1.2 在 `crates/arbiter-swarm/src/protocol.rs`、`ipc_server.rs` 与 `hub.rs` 补齐发现与持久化数据契约：为 `IpcResponse` 新增向后兼容字段 `#[serde(default, skip_serializing_if = "Option::is_none")] pub error_code: Option<String>` 与 `IPC_ERR_AUTH_INVALID = "auth_invalid"`；定义 `ActiveIpcRecord`（`ipc-active.json`）与 `PersistedWorkspaceInbox`（`inboxes.json`）；为 `PendingMessage` 派生 `Serialize, Deserialize`（带 `#[serde(default)]`）；为 `SavedTerminalEntry` 增加 `#[serde(default)] pub host_terminal_id: Option<Uuid>`，并将 `arbiter-pty-host` 接入 `crates/arbiter-swarm/Cargo.toml`（关联 `design.md` §4.4, §4.5；完成验证：`cargo check -p arbiter-swarm` 编译通过且无新增告警）
- [x] 2.1 在 `crates/arbiter-pty-host/src/replay.rs` 实现两层有界落盘回放缓冲 `ReplayRingBuffer`：512 KiB 内存热环 + `~/.arbiter/runtime/scrollback/<terminal_id>.{0,1}.log` 双段 2×2 MiB 轮转、截断边界 `\n` / UTF-8 续字节 resync 与前置 `\x1b[0m` 重置、落盘 I/O 失败自动降级纯内存热环及清理方法（关联 `design.md` §4.3；完成验证：`cargo check -p arbiter-pty-host` 通过，审阅确认 `HOT_RING_CAP = 512 KiB`、双段 `2 MiB` 封顶及只读异常不阻塞路径）
- [x] 2.2 在 `crates/arbiter-pty-host/src/main.rs` 实现跨平台 PTY 托管守护进程：支持 `--home`/`--version`/`--help`，Unix 默认绑定 `<arbiter_home>/run/pty-host-v1.sock`（`0o600`）且路径 `> 96B` 时自动回退 `/tmp/arbiter-pty-host-<hash>-v1.sock` 并写回 JSON `endpoint`，Windows 绑定 `127.0.0.1:0` + UUID `auth_token`；记录规范化 `executable_path` 并调用 `atomic_write_bytes` 落盘 `pty-host-v1.json`；实现启动已有实例探测单实例收敛、PTY 创建/输入/输出/`Resize`/`UpdateMeta`/`KillTerminal`（对存活及 60s `HostExitedRetained` 保留期槽位均立即移除并销毁回放缓冲返回 `KillAck`）/`KillAll`/`Detach`/`DetachAll`、单活跃附着抢占与 `AttachBegin`→`0x03 ReplayData`→`AttachReady`→`0x02 PtyData` 同步（设 `ATTACH_STAGE_MAX_BYTES = 4 MiB` 慢客户端断开保护）、60s 退出保留窗、15s 归零自动退出与 PID 护栏清理（关联 `design.md` §4.1, §4.2, §4.3；完成验证：`cargo build -p arbiter-pty-host && ./target/debug/arbiter-pty-host --version` 正常输出版本）
- [x] 2.3 在 `crates/arbiter-pty-host/src/client.rs` 实现异步复用客户端 `PtyHostClient`：实现读/写拆分的复用帧循环、`write_pty_data` 按 `<= 64 KiB` 分片发送 `0x02 PtyData`、按 `terminal_id` 订阅路由、请求超时与并发安全、跨平台脱离父进程拉起（Unix `process_group(0)`，Windows `CREATE_NO_WINDOW | CREATE_NEW_PROCESS_GROUP` 不挂入 `KILL_ON_JOB_CLOSE`）与断连回调通知（关联 `design.md` §4.1, §4.2；完成验证：`cargo check -p arbiter-pty-host` 通过，导出 API 满足 `arbiter-swarm` 调用签名）
- [x] 3.1 重构 `crates/arbiter-swarm/src/terminal.rs`：将 `ManagedTerminal.workspace_id` 改为 `Mutex<Uuid>` 并提供 `workspace_id()`/`set_workspace_id()`；引入 `TerminalBackend::{Local, Hosted}` 与 `TerminalWriter` 抽象，明确由客户端单源完成 `resolve_windows_launch`/`resolve_shell_or_bin` 与环境变量注入再透传 `CreateTerminal`；为 `PtyEventListener` 注入 `replaying: Arc<AtomicBool>` 屏蔽回放阶段 `PtyWrite`/`ColorRequest`/`OSC 52`（保留 `Title`/`ResetTitle`）；实现 `sync_host_meta()` 并在 `set_workspace_id`/`set_session_id`/`set_session_title`/`set_auto_session_title`/`set_custom_title`/`set_phase_tag`/`set_first_message_hint`/`inject_bracketed_paste`（消费 `first_message_sent` 后）共 8 处本地触发点调用 `UpdateMeta`；实现 `ManagedTerminal::spawn_hosted`、`attach_hosted`（按 `AttachBegin` 尺寸建 `Term`、由 `meta.cwd` 重建 `cwd`、静默重放、`AttachReady` 恢复 `AgentState`——存活 `shell` 初始保持 `Busy` 交由巡检按子进程结算、**不**盲发硬编码 `Resize`）、`detach()`（`.take()` 释放 `pty_write_tx` 零泄漏且不杀远端 PTY）及 `kill()`（对 `Hosted` 后端无视本地 `alive` 状态无条件发送 `KillTerminal` 清理 Host 保留槽位）（关联 `design.md` §4.2, §4.3, `specs/terminal-interaction-and-emulation/spec.md`；完成验证：`cargo check -p arbiter-swarm` 编译通过）
- [x] 3.2 重构 `crates/arbiter-swarm/src/hub.rs`：新增 `connect_or_start_pty_host`（含 Host 不可用平滑降级 `TerminalBackend::Local`）、`set_provider_approval_patterns`、`restored_workspaces` 读写方法、`recover_after_failed_detach()`、`busy_terminals_summary()` 与 `attach_all_live_host_terminals()`（按 `alive == true` 优先附着；未命中 `terminals.json` 孤儿兜底仅限 `info.alive == true` 且同工作区无重名，对未命中且 `alive == false` 或重名冲突记录直接发 `KillTerminal` 回收）；在 `spawn_terminal_inner` 替换同名旧终端前先对旧引用调 `old.kill()`；在 `move_terminal_to_workspace` 同步调用 `moved_term.set_workspace_id(to_ws)`、未恢复源工作区同步剔除 `saved_terminals` 并双侧刷盘 `terminals.json` 与 `inboxes.json`；修改 `save_terminals_disk` 对未在 `restored_workspaces` 的工作区按 `host_terminal_id`/`agent_name` 合并更新并保留存量 `--resume` 条目及 `is_active`（统一走 `atomic_write_bytes`）；拆分 `detach_all()`（先发终态 `sync_host_meta()` 再 `DetachAll`）与 `kill_all()`（`shutdown_all` 委托 `kill_all`）并修复 `Drop for SwarmHub` 在 `detached_on_shutdown == true` 时跳过 `kill_all`；收敛统一 `save_inboxes_disk_locked` 与 `reset_auto_hop_locked` 覆盖 `handle_ipc(Send/Broadcast)`、`deliver_or_enqueue_locked`、巡检出队、`flush_pending_cooldown`、`close_terminal`、`move_terminal_to_workspace`、`record_human_submit`/`reset_circuit_breaker` 及 `hub.rs:1724, 1872, 2013, 2153, 4772, 4883, 5137, 5539, 5705, 6683, 6798, 6973` 共 12 处人工派单重置路径（含重启过滤恢复），并在 `spawn_terminal_inner` 无条件透传 `self.arbiter_home` 至 `ARBITER_HOME`（关联 `design.md` §4.2, §4.4；完成验证：`cargo check -p arbiter-swarm` 编译通过）
- [x] 3.3 改造 `crates/arbiter-swarm/src/ipc_server.rs` 与 `crates/arbiter-ctl/src/main.rs`：`IpcServer::start` 在全平台（含 Windows）统一创建 `<arbiter_home>/run` 目录（Unix UDS `> 96B` 同步回退 `/tmp`）、调用 `atomic_write_bytes` 写入 `ipc-active.json`，`IpcServer::drop` 校验 `stored.pid == current_pid` 防误删；`SwarmHub::handle_ipc` 鉴权失败返回 `IPC_ERR_AUTH_INVALID`；实现 `send_ipc_request_with_discovery` 优先读取 `ipc-active.json`（回退环境变量）并对传输层瞬断指数退避重试，遇 `auth_invalid` 且磁盘端点/令牌已更新时精确刷新重试 1 次（其余 `ok: false` 业务错误绝不重试），并接入 `arbiter-ctl` 普通命令（5s 预算）与 `send_hook_state`（3s 预算）（关联 `design.md` §4.5；完成验证：`cargo build -p arbiter-ctl && ./target/debug/arbiter-ctl --help` 正常退出）
- [x] 4.1 重构 `crates/arbiter-app/src/state.rs`、`modals.rs`、`main.rs`、`terminal_view.rs`：引入 `PendingExitIntent`、`ExitTerminalPolicy`、`unsaved_exit_resolved` 与 `exit_finalized` 幂等守卫，实现 `continue_pending_exit`、`cancel_pending_exit`（接入未保存/活跃弹窗取消、保存失败、`modals.rs` 遮罩点击与 `main.rs` 全局 `Esc` 链）与 `cleanup_active_merge_lease`；严格锁定 `UpdateRelaunch` 四步不可颠倒顺序（预校验 `target_app` → `cleanup_active_merge_lease` + `detach_all` → `relaunch_app` 失败则 `recover_after_failed_detach` → `lsp.shutdown_all_detached` + `exit_finalized = true` + `cx.quit()`），彻底修复 `relaunch_updated_app_action` + `render_unsaved_exit_modal` 确认保存/放弃后丢失重启与不保存再进 `busy_exit_modal` 死循环缺陷；新增 `render_busy_exit_modal`（Local 降级禁用保活）；严格锁定 `ArbiterApp::new` 启动顺序（`ProjectStore`/`SwarmHub` → `PluginHost::load_from_home` 注入 `provider_approval_patterns` → `sync_pty_host_binary` → `hub.attach_all_live_host_terminals()` 全量附着及 `inboxes.json` 恢复 → `IpcServer::start` 暴露 `ipc-active.json` → 末尾首屏 `restore_saved_terminals_for`）；移除 `select_workspace` 外层 `workspace_terminals().is_empty()` 守卫，统一由 `restore_saved_terminals_for` 按 `hub.is_workspace_restored` 拦截并在 `saved.is_empty()` 提前返回前及遍历完成后均置位 `mark_workspace_restored` 且保留已附着条目的 `entry.is_active` 焦点；修正 `TerminalView::new` 初始化 `last_pty_size` 为 `(snap.cols as u16, snap.rows as u16)`，并在 `ensure_terminal_view` 替换新 `Arc<ManagedTerminal>` 时通过 `TerminalView::rebind_terminal` 重置 `last_pty_size = (0, 0)`、`last_layout_epoch = 0` 与 `search_last_layout_epoch = 0`（关联 `design.md` §4.3, §4.4, §4.6；完成验证：`cargo check -p arbiter-app` 编译通过）
- [x] 4.2 实现 `crates/arbiter-app/src/self_check.rs` 中的 `sync_pty_host_binary`（复制到 `~/.arbiter/runtime/arbiter-pty-host-v{ver}-p{proto}[.exe]` 并依据存活端点 `executable_path` 精确避让后安全 GC 旧副本），在 `ArbiterApp::new` 启动接入；为 `self_check.rs` 全量 `arbiter-ctl` 子进程调用显式透传 `.env("ARBITER_HOME", &home)`，并扩展 `run_self_check` 验证 `ipc-active.json` 动态发现与 `arbiter-pty-host` 创建→输出→`Detach`→`Attach` 回放→`KillAll`/`ShutdownIfEmpty` 端到端闭环（关联 `design.md` §4.1, §4.7；完成验证：`cargo build --workspace --locked && ./target/debug/arbiter --self-check .` 不预设外部环境变量执行退出码 0 且自检报告 JSON 全项通过）
- [x] 4.3 补齐 `crates/arbiter-app/src/updater.rs` Windows 更新安装与异步容错回退脚本（`-setup.exe` / `.zip` 标记 `replaced = true`、NSIS 参数严格为 `/S /D=<install_dir>` 且 `/D=` 为最后参数、无引号、无尾反斜杠；`.zip` 先解压暂存再覆写；`CREATE_NO_WINDOW` 分离脚本含 30s 等待旧 PID 超时、5 次覆写重试、写 `relaunch.log` 及失败回退拉起原 `<install_dir>\Arbiter.exe`），并更新 `scripts/package-app.sh`、`.github/workflows/ci.yml`、`.github/workflows/release.yml` 纳入 `arbiter-pty-host[.exe]` 打包与 `--version` 冒烟校验（关联 `design.md` §4.6, §4.7；完成验证：`bash -n scripts/package-app.sh` 通过，`cargo build --workspace --locked` 全量构建通过）
- [x] 5.1 执行工作区全量跳过测试构建与静态检查（`cargo build --workspace --locked`、`cargo clippy --workspace --no-deps`、`cargo tree -p arbiter-pty-host`、`bash -n scripts/package-app.sh`）以及不预设 `ARBITER_HOME` 的端到端自检 `./target/debug/arbiter --self-check .`（关联 `design.md` §4.7, `test-plan.md`；完成验证：全部构建/Clippy/自检退出码 0 且零错误）
- [x] 5.2 [人工验收] macOS 实机端到端验收：验证带运行中 CLI/长命令 Shell 与后台未切入工作区的更新无损保活重启（存量 `--resume` 记录与 `is_active` 焦点不丢、`first_message_sent`/自动中文标题不漂移）、60s 保留期关闭与重连不幽灵复活/双开、跨工作区迁移终端与队列持久化、存在未保存文件点击「立即重启」或「不保存直接继续」进二选一弹窗无死循环、Esc/遮罩取消清意图、空窗期旧终端 `arbiter-ctl` 与 `auth_invalid` 重试送达、超 64 KiB 大粘贴与重绑补发 Resize 重绘（关联 `test-plan.md` TC-01~TC-10, TC-15~TC-20, TC-22~TC-23）
- [x] 5.3 [人工验收] Windows 实机端到端验收：验证版本化 `arbiter-pty-host-v*.exe` 在 `~/.arbiter/runtime/` 无黑窗脱离运行、洁净 `ARBITER_HOME` 生成 `run/ipc-active.json`、含空格安装路径 NSIS `/S /D=` 与 `.zip` 更新覆盖无文件锁冲突（含失败回退拉起与 `relaunch.log`）、并发读锁原子写盘及重连续接全部存活终端（关联 `test-plan.md` TC-01, TC-13, TC-21）
