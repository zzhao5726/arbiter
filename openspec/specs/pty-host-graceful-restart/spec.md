# pty-host-graceful-restart Specification

## Purpose

定义独立极简 PTY 托管进程 `arbiter-pty-host` 的跨平台传输协议与双代共存机制、有界落盘回放缓冲与静默重放隔离、跨工作区幂等续接、`arbiter-ctl` 动态 IPC 发现与退避重试、`inboxes.json` 持久化、统一退出状态机（含未保存确认续接与运行中任务二选一）以及全平台打包与自检闭环。

## Requirements

### Requirement: 独立极简 arbiter-pty-host 进程与跨平台传输协议
系统 MUST 提供极简独立二进制 `crates/arbiter-pty-host`（禁引 UI/网格/脚本重依赖）。Unix 默认绑定 `pty-host-v{proto}.sock` 并设 `process_group(0)`，路径超 `96` 字节回退 `/tmp/arbiter-pty-host-<hash>-v{proto}.sock`；Windows 走 `127.0.0.1` 回环 TCP + Token，从 `~/.arbiter/runtime/` 版本化副本以 `CREATE_NO_WINDOW | CREATE_NEW_PROCESS_GROUP` 启动。端点文件 MUST 记录 `executable_path` 并调用 `atomic_write_bytes` 落盘；客户端 `0x02 PtyData` MUST 按 `<= 64 KiB` 分片发送。

#### Scenario: macOS UDS 与 Windows 回环 TCP 版本化副本启动及脱离保活
- **WHEN** 分别在 macOS（含深层临时目录使 UDS 路径 > 96 字节场景）与 Windows 启动 Arbiter 并创建托管终端，随后退出 GUI 主进程执行后台保活
- **THEN** macOS 常规路径走 `<arbiter_home>/run/pty-host-v1.sock`、超长路径自动回退 `/tmp/arbiter-pty-host-<hash>-v1.sock` 并写回 `pty-host-v1.json`，Windows 从 `~/.arbiter/runtime/arbiter-pty-host-v{ver}-p1.exe` 无黑窗启动且走 `127.0.0.1:<port>` + Token 鉴权（`executable_path` 受旧副本 GC 精确保护）；客户端大段输入按 `<= 64 KiB` 分片送达；GUI 退出后 `arbiter-pty-host` 及其托管子进程继续存活不受影响

### Requirement: 双代协议共存、60s 保留槽位清理与降级保护
同协议版本新版 GUI MUST 直接复用存活 Host；协议不兼容升级 MUST 按 `pty-host-v{proto}.json` 双代共存至旧 Host 归零退出。`ManagedTerminal::kill()` 对 `Hosted` 后端 MUST 无视本地 `alive` 无条件发 `KillTerminal` 清理 Host 60s 保留槽位与回放缓冲；`spawn_terminal_inner` 替换同名旧终端前 MUST 先调 `old.kill()`。Host 启动失败或崩溃时 MUST 平滑降级本地直连 PTY。

#### Scenario: 同协议复用、不兼容升级双代共存与降级本地直连
- **WHEN** （a）同协议版本启动连接已存在 `pty-host-v1.json`；（b）升级 `v2` 后同时存在托管旧终端的 `v1` Host；（c）缺少 `arbiter-pty-host` 或运行中 Host 崩溃
- **THEN** （a）同协议直接复用 `v1` Host；（b）新版使用 `v2` Host，`v1` 继续托管老终端至退出并超宽限期后按 PID 护栏清理端点退出；（c）缺失/超时自动降级 `TerminalBackend::Local`，断连终端平滑置 `Exited` 支持 `--resume` 重连

#### Scenario: 60s 退出保留期关闭卡片或重连替换防幽灵复活与主键冲突
- **WHEN** 终端退出进入 Host 60s `HostExitedRetained`（`alive = false`）保留窗后，用户关闭卡片、`restart_exited_terminal` 重连替换同名 `agent_name`，或重启遇到未命中 `terminals.json` 的 `alive = false` 残留槽位
- **THEN** `ManagedTerminal::kill()` 无条件发送 `KillTerminal` 立即销毁保留槽位，重连替换前先对旧引用调 `kill()`，且重启 `attach_all_live_host_terminals()` 对未命中 `terminals.json` 且 `alive = false` 或同工作区重名冲突的残留记录直接发 `KillTerminal` 回收，绝不幽灵复活或双开

### Requirement: 有界落盘回放缓冲、单活跃抢占与静默重放隔离
`arbiter-pty-host` MUST 为每终端维护 512 KiB 热环与 2×2 MiB 落盘轮转缓冲（截断跳过残行/UTF-8 续字节并前置 `\x1b[0m`，写盘异常降级内存环）。`Attach` MUST 单活跃抢占并设 `4 MiB` 并发暂存上限防慢客户端 OOM；客户端侧单源注入环境与 `ARBITER_HOME`。回放阶段 `replaying` MUST 屏蔽 `PtyWrite`/`ColorRequest`/`OSC 52`；`AttachReady` 后存活 `shell` MUST 初始保 `Busy` 并按真实视图尺寸同步 `Resize`。

#### Scenario: 两层有界回放缓冲、截断边界恢复、慢客户端 4 MiB 保护与落盘降级
- **WHEN** 托管终端持续输出超过 4 MiB 触发双段轮转、遇磁盘只读降级，或慢客户端 `Attach` 回放期间并发实时暂存队列超过 4 MiB
- **THEN** 磁盘占用严格封顶 4 MiB 且回放起始无半截 UTF-8/ANSI 乱码，`AttachBegin` 到 `AttachReady` 正常衔接实时流零丢字节零重复；磁盘失败自动降级 512 KiB 内存热环；慢客户端暂存超 4 MiB 时 Host 立即断开慢连接而不阻塞 PTY

#### Scenario: 静默重放屏蔽副作用、存活 shell 保 Busy 与重绑重置 Resize
- **WHEN** 原终端包含 `OSC 10/11`/`OSC 52` 历史输出、存在执行长命令的存活 `shell`、Host 尺寸非 `120x36` 而 UI 为 `120x36`，或 `ensure_terminal_view` 替换新 `Arc<ManagedTerminal>`（如 `recover_after_failed_detach`）
- **THEN** 回放阶段屏蔽 `PtyWrite`/`ColorRequest`/`OSC 52`（仅恢复标题），`AttachReady` 后重建 `cwd`；存活 `shell` 初始保 `Busy` 由巡检结算；`TerminalView::new` 按 `(snap.cols, snap.rows)` 初始化且重绑重置 `last_pty_size`/`last_layout_epoch`，下帧按真实容器尺寸补发 `ResizeTerminal`

### Requirement: 跨工作区启动就绪屏障、幂等续接与迁移元数据同步
`ArbiterApp::new` MUST 先加载 `PluginHost` 注入 `approval_patterns`、同步并执行全工作区 `attach_all_live_host_terminals()` 与 `inboxes.json` 恢复，待工作区就绪后再 `IpcServer::start`，最后执行首屏 `restore_saved_terminals_for`。`select_workspace` MUST 移除外层 `is_empty()` 守卫，由 `restore_saved_terminals_for` 统一按 `is_workspace_restored` 拦截并置位。`move_terminal_to_workspace` MUST 同步更新 `workspace_id`、触发 `UpdateMeta`（含 `set_auto_session_title`）并双侧刷盘。

#### Scenario: 跨工作区全量续接、后台历史恢复、迁移同步与焦点保留
- **WHEN** 后台工作区 B 同时存在存活 Host 终端与历史 `--resume` 条目（含 `is_active = true`），且另测试终端跨工作区迁移、自动标题更新及含空 `terminals.json` 工作区切入
- **THEN** 切入工作区 B 时不再被外层 `is_empty()` 短路，跳过已附着条目不双开并完整恢复历史 `--resume` 终端与 `is_active` 焦点（空列表亦置位 `mark_workspace_restored`）；`save_terminals_disk` 对未恢复工作区合并保留存量条目；`move_terminal_to_workspace` 与 `set_auto_session_title` 均通过 `UpdateMeta` 同步且源/目标双侧刷盘不回退

### Requirement: 动态 IPC 发现、空窗重试与 inboxes.json 统一持久化
`IpcServer::start` MUST 创建 `<arbiter_home>/run`（Unix UDS `>96B` 回退 `/tmp`）并原子写 `ipc-active.json`，`Drop` 校验 `stored.pid == current_pid`。`arbiter-ctl` MUST 优先读取 `ipc-active.json`，仅对传输层瞬断退避重试或 `auth_invalid` 刷新重试 1 次（非鉴权 `ok: false` 绝不重试）。`SwarmHub` MUST 通过统一 `save_inboxes_disk_locked`/`reset_auto_hop_locked` 覆盖全部写入、出队、迁移与人工重置路径。

#### Scenario: 启动就绪屏障下重启空窗 arbiter-ctl 送达与 PID 护栏保护
- **WHEN** GUI 处于重启空窗期（含旧终端高频重试 `send`/`broadcast`/`hook` 与旧令牌命中新 GUI `auth_invalid`），或旧 GUI 在新 GUI 写入 `ipc-active.json` 后执行 `IpcServer::drop`
- **THEN** 因新 GUI 先完成全工作区 `attach_all_live_host_terminals()` 再暴露 `ipc-active.json`，`arbiter-ctl` 重试或刷新令牌后立即命中就绪工作区返回成功（非鉴权业务错误绝不重试）；旧 GUI 校验 `pid` 不匹配后跳过删除保留新发现文件

#### Scenario: SwarmHub 待投递 inboxes 与熔断状态全路径持久化恢复
- **WHEN** 工作区通过 `handle_ipc(Send/Broadcast)`、`deliver_or_enqueue_locked` 入队、跨区迁移或经人工派单路径重置 `auto_hop_count`/`circuit_broken` 后触发重启
- **THEN** 全量变更均经 `save_inboxes_disk_locked`/`reset_auto_hop_locked` 原子落盘 `inboxes.json`（含 `from_header`/`from_label` 快照），并在新版 GUI 完成全工作区附着后恢复按空闲与熔断规则调度投递

### Requirement: 统一退出状态机、未保存确认续接与运行中任务二选一
`ArbiterApp` MUST 通过 `PendingExitIntent`、`ExitTerminalPolicy`、`unsaved_exit_resolved` 与 `exit_finalized` 守卫统一管理退出。所有取消/遮罩/`Esc` 入口 MUST 调用 `cancel_pending_exit()`；全部退出路径 MUST 清理合并租约；`UpdateRelaunch` MUST 按「预校验 → 清理租约 + `detach_all()` → `relaunch_app`（失败调 `recover_after_failed_detach`）→ `lsp.shutdown_all_detached` + `exit_finalized=true` + `cx.quit()`」执行；手动退出活跃任务 MUST 弹 `render_busy_exit_modal` 二选一。

#### Scenario: 更新重启存在未保存文件、不保存直接继续无死循环与重入幂等放行
- **WHEN** （a）点击「立即重启」存在未保存文件并确认保存或放弃；（b）手动退出先在未保存框点「不保存直接退出」再于 `busy_exit_modal` 选择「后台保活（下次打开续接）」
- **THEN** （a）确认后继续完成 `detach_all()`、`relaunch_app`、`exit_finalized = true` 与 `cx.quit()`；（b）因 `unsaved_exit_resolved == true` 不死循环弹回未保存框，且 `on_window_should_close` 命中 `exit_finalized` 直接放行不误杀保活终端

#### Scenario: 手动退出活跃任务弹窗、取消清理、重启失败回退与空闲零残留
- **WHEN** （a）有活跃终端时关闭窗口选「后台保活」/「终止全部」或按 `Esc`/遮罩取消；（b）`UpdateRelaunch` 的 `relaunch_app` 失败；（c）全部终端均空闲退出
- **THEN** （a）取消清意图、保活跳过 `kill_all()`、终止则清理退出；（b）重启失败弹出报错并调用 `recover_after_failed_detach()` 恢复显示；（c）全空闲直接 `kill_all()` + `ShutdownIfEmpty` 无残留

### Requirement: 全平台打包分发、Windows 无锁更新重启与自检闭环
`Cargo.toml`、`scripts/package-app.sh` 与 CI/Release 流水线 MUST 同步打包与校验 `arbiter-pty-host`。Windows 更新器 MUST 支持 `-setup.exe`（`/S /D=<install_dir>` 置末无引号无尾斜杠）与 `.zip`（先解压暂存）标记一键重启，分离脚本含 30s 等待、5 次重试、写 `relaunch.log` 及失败回退拉起原 `Arbiter.exe`。`arbiter --self-check` MUST 显式透传隔离 `ARBITER_HOME` 校验动态 IPC 与 Host 闭环。

#### Scenario: 多平台打包分发、Windows 无锁更新回退与无环境变量 --self-check
- **WHEN** 执行多平台打包、在 Windows 含空格目录执行 `-setup.exe`/`.zip` 重启更新（含旧副本 GC 避让 `executable_path` 及模拟覆写失败），或无外层环境变量执行 `arbiter --self-check .`
- **THEN** 安装包均含 `arbiter-pty-host[.exe]`；Windows 分离脚本按规范覆写或失败回退拉起原 `Arbiter.exe`，运行于 `~/.arbiter/runtime/` 的 Host 无锁冲突且重启续接；`--self-check` 在隔离 `ARBITER_HOME` 下完成动态 IPC 与 Host 端到端回放校验
