# 单一极简 PTY Host 无损重启与任务保活技术方案

## 1. 背景与约束

### 1.1 现网代码根因
当前 Arbiter 在触发「更新并重启」或关闭应用时，会强制中断所有运行中的 Agent CLI 任务与交互式 Shell 进程，具体代码级根因如下：

1. **更新重启入口缺少运行态保护与未保存确认闭环**：
   - [`crates/arbiter-app/src/state.rs`](file:///Users/zhao.zhao/project/self-dev/.worktrees/pty-host-graceful-restart/arbiter/crates/arbiter-app/src/state.rs#L25652-L25671) 中 `relaunch_updated_app_action` 未检查 `hub.any_busy()`，且在存在未保存代码文件时仅置 `show_unsaved_exit_modal = true` 并直接返回。
   - [`crates/arbiter-app/src/modals.rs`](file:///Users/zhao.zhao/project/self-dev/.worktrees/pty-host-graceful-restart/arbiter/crates/arbiter-app/src/modals.rs#L8123-L8274) 中 `render_unsaved_exit_modal` 的「保存全部并退出」与「不保存直接退出」按钮在执行完 `lsp.shutdown_all_detached()` 和 `hub.shutdown_all()` 后直接调用 `cx.quit()`，丢失了 `relaunch_app(&target)` 的后续动作（存量 Bug），导致用户点击「立即重启」若有未保存文件会退化为直接退出且无法保活。
   - [`crates/arbiter-app/src/state.rs`](file:///Users/zhao.zhao/project/self-dev/.worktrees/pty-host-graceful-restart/arbiter/crates/arbiter-app/src/state.rs#L3853-L3883) 中 `handle_window_should_close` 对运行中任务仅通过 `pending_force_close` + 底部警告 Toast 提示「再次点击关闭按钮强杀」，缺乏明确的「后台保活 vs 终止全部终端」选择。
2. **PTY 与子进程强绑定于 GUI 主进程**：
   - [`crates/arbiter-swarm/src/terminal.rs`](file:///Users/zhao.zhao/project/self-dev/.worktrees/pty-host-graceful-restart/arbiter/crates/arbiter-swarm/src/terminal.rs#L903-L929) 中 `ManagedTerminal` 直接在 GUI 主进程内持有 `portable_pty::MasterPty`、`Box<dyn Write + Send>` 与 `Box<dyn Child + Send + Sync>`。
   - [`crates/arbiter-swarm/src/hub.rs`](file:///Users/zhao.zhao/project/self-dev/.worktrees/pty-host-graceful-restart/arbiter/crates/arbiter-swarm/src/hub.rs#L7418-L7434) 中 `SwarmHub::shutdown_all` 与 `Drop for SwarmHub` 遍历所有工作区终端强制调用 `t.kill()`，GUI 重启仅能依赖 `terminals.json` 重新 `spawn` + `--resume`，正在生成的响应流、工具调用与前台 Shell 命令全部被中断。
3. **本地 IPC 寻址绑定单次 GUI PID 与随机 Token**：
   - [`crates/arbiter-swarm/src/ipc_server.rs`](file:///Users/zhao.zhao/project/self-dev/.worktrees/pty-host-graceful-restart/arbiter/crates/arbiter-swarm/src/ipc_server.rs#L21-L116) 中 `IpcServer::start` 在 Unix 上绑定 `~/.arbiter/run/arbiter-{pid}.sock`，在 Windows 上绑定 `127.0.0.1:0` 随机端口；[`crates/arbiter-swarm/src/hub.rs`](file:///Users/zhao.zhao/project/self-dev/.worktrees/pty-host-graceful-restart/arbiter/crates/arbiter-swarm/src/hub.rs#L160-L166) `SwarmHub::new` 为每次进程启动生成一次性 UUID `ipc_token`，并通过 `spawn_terminal_inner` 作为静态环境变量 `ARBITER_IPC_ENDPOINT` 与 `ARBITER_IPC_TOKEN` 注入子进程。
   - [`crates/arbiter-ctl/src/main.rs`](file:///Users/zhao.zhao/project/self-dev/.worktrees/pty-host-graceful-restart/arbiter/crates/arbiter-ctl/src/main.rs#L31-L79) 的普通协同命令与 `send_hook_state`（[`L1064-L1085`](file:///Users/zhao.zhao/project/self-dev/.worktrees/pty-host-graceful-restart/arbiter/crates/arbiter-ctl/src/main.rs#L1064-L1085)）仅从进程环境变量读取固定端点与 Token 且无任何重试机制；GUI 重启后旧终端内的 `arbiter-ctl` 与 CLI Hook 必然连接失败。
4. **协同投递队列未持久化**：
   - [`crates/arbiter-swarm/src/hub.rs`](file:///Users/zhao.zhao/project/self-dev/.worktrees/pty-host-graceful-restart/arbiter/crates/arbiter-swarm/src/hub.rs#L104-L116) 中 `WorkspaceSwarmState.inboxes`、`auto_hop_count` 与 `circuit_broken` 仅驻留内存，GUI 退出重启即丢失待投递的唤醒/交接消息。

### 1.2 与仓库规范及既有架构的一致性声明
本方案严格遵守仓库 `openspec/config.yaml` 与 [`docs/architecture.md`](file:///Users/zhao.zhao/project/self-dev/.worktrees/pty-host-graceful-restart/arbiter/docs/architecture.md)：
- **与 `docs/architecture.md` §1.2（非目标边界）保持一致**：严守「不做无头远端守护进程拆包」。新增的 `arbiter-pty-host` 是**仅绑定本机单用户**的极简本地 PTY 托管进程（UDS / `127.0.0.1` 回环），无远端服务能力、无业务编排状态，且在无托管终端时自动退出，不常驻后台。
- **演进 `docs/architecture.md` §2（Crate 拓扑）与 §8.5（非守护进程轻量会话恢复）**：
  - Rust Workspace 由 7 个 Crate 扩展为 **8 个 Crate**，新增 `crates/arbiter-pty-host`（lib + bin），严格禁止引入 `gpui-kit`、`alacritty_terminal`、`mlua`、`sysinfo` 等重依赖。
  - 原 §8.5「关闭主窗口优雅销毁子进程，下次重启依托 `sessions.json` + `--resume` 恢复」演进为：**更新重启与用户主动选择后台保活时，由 `arbiter-pty-host` 无损托管存活 PTY 并提供有界历史回放续接；Host 不可用或发生 OS 级重启后，平滑回退本地直连 PTY 与原有 `--resume` 会话接续**。
- **遵守 `docs/architecture.md` §9.2 单目录向前兼容三约束**：
  - 不拆分 `~/.arbiter/` 数据目录；
  - 新增运行时目录与文件 `~/.arbiter/runtime/`、`~/.arbiter/run/ipc-active.json`、`~/.arbiter/run/pty-host-v{proto}.json`、`~/.arbiter/run/pty-host-v{proto}.sock`、`~/.arbiter/workspaces/<id>/inboxes.json` 均与存量结构正交；
  - 对存量 JSON 模型（如 `SavedTerminalEntry`）的扩展全部带 `#[serde(default)]`，保持存量零报错加载与 `enforce_startup_version_guard`（`last_run.json`）及 `sync_arbiter_ctl_binary` 完全兼容。
- **遵守既有 OpenSpec 规范**：
  - `terminal-interaction-and-emulation`：保持 30,000 行 scrollback、`EvictionTrackingHandler` 逐事件 `evicted_lines` 精确计数、`layout_epoch` 同步、OSC 52 仅限当前活跃工作区可见终端消费，以及 `PtyWrite` 写回线程在 EOF/`kill()`/`detach()` 时零泄漏退出。
  - `workspace-session-ui-simplification`：保持 `created_at_unix` 稳定排序与 `terminals.json` 兼容。
  - `agent-collab-transparency-and-naming`：续接终端与恢复 `inboxes` 完整保留 `phase_tag`、`model`、`display_title` 及 `PendingMessage.from_header`/`from_label` 快照。

---

## 2. 目标与非目标

### 2.1 技术目标
1. **单一极简独立托管进程 `arbiter-pty-host`**：
   - 新增 `crates/arbiter-pty-host`（lib + bin），内部仅包含 `portable-pty`、本地 IPC（Unix Domain Socket / Windows `127.0.0.1` Loopback TCP + Auth Token）、多路复用帧传输与有界/落盘回放缓冲，不包含终端网格解析、UI 或协同逻辑。
   - **macOS 与 Windows 架构同步落地**：Windows 启动复制至 `~/.arbiter/runtime/arbiter-pty-host-v{ver}-p{proto}.exe` 版本化副本，设置 `CREATE_NO_WINDOW | CREATE_NEW_PROCESS_GROUP` 且不挂入 `KILL_ON_JOB_CLOSE` Job Object，彻底规避更新覆盖安装文件锁与黑窗闪现；同步自动回收未被任何存活 Host 占用的旧副本。
   - **双代共存与按需生命周期**：同协议版本 GUI 更新直接连接复用现有 Host；协议不兼容升级时按 `pty-host-v{proto}` 隔离双代共存；Host 在无存活终端后自动退出，实现零闲置常驻残留。
2. **有界/落盘回放缓冲与静默重放隔离**：
   - 为每个托管终端维护两层环形回放缓冲（512 KiB 内存热环 + 2×2 MiB 落盘轮转缓冲），支持段截断边界 resync 与落盘失败自动降级纯内存。
   - GUI `attach` 时以 `replaying = true` 静默喂入 `0x03 ReplayData` 重建 `alacritty_terminal` 画面，严禁触发 `PtyWrite`、`ColorRequest` 或 `OSC 52` 剪贴板写入；收到 `AttachReady` 后精确恢复 `AgentState`/`last_output_at` 并按当前 UI 尺寸下发 `resize` 同步 `layout_epoch` 与促使 TUI 重绘。
3. **全工作区幂等续接与本地降级**：
   - GUI 启动后先向 Host 枚举全部工作区的存活及退出保留期终端并完成 `attach`（覆盖后台工作区活跃任务监测与 IPC 路由），再对未存活于 Host 的 `terminals.json` 条目走原有 `--resume` 逻辑，杜绝同一终端双开。
   - 当 `arbiter-pty-host` 启动失败或连接异常中断时，平滑降级 `TerminalBackend::Local` 直连模式并提示状态，不阻塞应用启动与使用。
4. **动态 IPC 发现与待投递队列持久化**：
   - `IpcServer::start` 原子更新 `~/.arbiter/run/ipc-active.json`（退出清理带 PID 护栏防止旧 GUI 误删）；`arbiter-ctl` 普通命令与 Hook 统一走 `ipc-active.json` 动态发现 + 传输层瞬断短时指数退避重试（覆盖 GUI 1~3s 重启空窗）。
   - `WorkspaceSwarmState.inboxes`、`auto_hop_count` 与 `circuit_broken` 持久化至 `~/.arbiter/workspaces/<id>/inboxes.json`，并在重连完成后恢复自动调度投递。
5. **统一退出状态机与未保存确认修复**：
   - 引入 `PendingExitIntent` 与 `ExitTerminalPolicy` 统一更新重启与手动退出分支，彻底修复「保存全部并退出」后丢失 `relaunch_app` 的存量 Bug；
   - 更新重启默认全部后台无损保活（`detach_all`），并补齐 Windows 静默更新覆盖与分离拉起闭环；
   - 手动退出/关闭窗口时若存在 `Busy`/`WaitingApproval` 终端，弹窗展示活跃任务清单并供二选一：「后台保活（下次打开续接）」或「终止全部终端并退出」；无活跃任务则清理空闲终端后退出，使 Host 归零自动退出。
6. **构建打包与自检闭环**：
   - 将 `arbiter-pty-host` 纳入 `Cargo.toml`、`scripts/package-app.sh`（macOS `.app`/`.dmg`/`.tar.gz`、Linux `.deb`/`.tar.gz`、Windows `.zip` + NSIS 安装/卸载）及 CI/Release 流水线，并扩展 `arbiter --self-check` 验证动态 IPC 与 PTY Host 保活回放链路。

### 2.2 非目标（Non-Goals）
- 不实现 GUI（GPUI）二进制热补丁或动态库热加载。
- 不支持跨操作系统重启或关机后的进程保活（OS 级重启仍沿用 CLI `--resume`）。
- 不引入外部 `tmux`、`screen`、`zellij` 作为运行时依赖。
- 不将 LSP 服务器（`jdtls`/`rust-analyzer` 等）纳入跨重启保活范围（重启后按需懒加载）。
- 不改造既有 GitHub Release 通道、SHA256 校验与代码祖先包含关系门禁。

---

## 3. 核心流程与架构图

### 3.1 系统组件架构图

```mermaid
flowchart TD
    subgraph GUI["arbiter-app (GUI 主进程)"]
        STATE["ArbiterApp 退出状态机<br/>PendingExitIntent / ExitTerminalPolicy"]
        MODALS["弹窗层<br/>render_unsaved_exit_modal / render_busy_exit_modal"]
        SYNC["二进制同步器<br/>sync_arbiter_ctl_binary / sync_pty_host_binary"]
        TERMVIEW["TerminalView 渲染与焦点管理"]
    end

    subgraph SWARM["arbiter-swarm (协同与终端抽象层)"]
        HUB["SwarmHub<br/>detach_all / kill_all / attach_all_live_host_terminals"]
        MTERM["ManagedTerminal<br/>TerminalBackend (Local | Hosted)<br/>alacritty_terminal + replaying 隔离"]
        IPCSRV["IpcServer<br/>UDS / Loopback TCP + ipc-active.json"]
        INBOX["inboxes.json 持久化调度器"]
    end

    subgraph HOST["arbiter-pty-host (独立极简托管进程)"]
        HSRV["Multi-Client Stream Server<br/>pty-host-v1.json + pty-host-v1.sock / TCP"]
        HPOOL["HostedPtySlot 池<br/>portable-pty Master/Writer/Child"]
        HBUF["ReplayRingBuffer<br/>512 KiB 热环 + 2x2 MiB 落盘轮转"]
    end

    subgraph CLI["终端内外部进程"]
        AGENT["CLI Agent / Shell 子进程"]
        CTL["arbiter-ctl<br/>ipc-active.json 动态发现 + 退避重试"]
    end

    STATE --> MODALS
    STATE --> HUB
    SYNC --> HSRV
    TERMVIEW --> MTERM
    HUB --> MTERM
    HUB --> INBOX
    HUB <-->|"PtyHostClient 二进制帧 (UDS / Loopback TCP)"| HSRV
    HSRV --> HPOOL
    HSRV --> HBUF
    HPOOL <-->|"PTY stdin / stdout"| AGENT
    AGENT -->|"执行协同命令 / Hook"| CTL
    CTL -->|"读 ipc-active.json + 重试"| IPCSRV
    IPCSRV --> HUB
```

### 3.2 更新无损重启与全工作区续接时序图

```mermaid
sequenceDiagram
    actor User as 用户
    participant GUI1 as 旧版 GUI (arbiter)
    participant Hub1 as 旧版 SwarmHub
    participant Host as arbiter-pty-host (存活不变)
    participant Ctl as 旧终端 arbiter-ctl
    participant GUI2 as 新版 GUI (arbiter)

    User->>GUI1: 点击「立即重启」(UpdateRelaunch)
    alt 存在未保存代码文件
        GUI1->>User: 弹出 render_unsaved_exit_modal
        User->>GUI1: 点击「保存全部并重启更新」或「不保存直接重启更新」
        GUI1->>GUI1: 回调 continue_pending_exit(cx)
    end
    note over GUI1,Host: 预校验 target 合法性
    GUI1->>GUI1: cleanup_active_merge_lease()
    GUI1->>Hub1: detach_all()
    Hub1->>Hub1: 合并落盘全工作区 terminals.json 与 inboxes.json
    Hub1->>Host: Control(0x01): UpdateMeta (终态兜底) + DetachAll
    Host-->>Hub1: Control(0x01): DetachAllAck (保持 PTY 存活)
    Hub1->>Hub1: 所有 ManagedTerminal::detach() 释放写回线程
    Hub1->>Hub1: 设置 detached_on_shutdown = true
    GUI1->>GUI1: relaunch_app(target) 启动新版/更新脚本
    alt relaunch_app 失败
        GUI1->>Hub1: recover_after_failed_detach() 重新 attach 恢复界面并报错
    else relaunch_app 成功
        GUI1->>GUI1: lsp.shutdown_all_detached() + exit_finalized = true + cx.quit()
    end

    Note over GUI1,GUI2: GUI 重启空窗期 (约 1~3 秒)
    Ctl->>GUI1: 尝试旧 endpoint 发送 JSON-Line
    Ctl-->>Ctl: ConnectionRefused / EOF -> 按 100..1000ms 退避重试

    GUI2->>GUI2: 加载 PluginHost (注入 provider_approval_patterns) + sync_pty_host_binary
    GUI2->>Host: 读取 pty-host-v1.json 握手 Hello(proto=1)
    alt Host 连接或启动失败
        GUI2->>GUI2: 平滑降级为 TerminalBackend::Local 并提示状态
    else Host 握手成功
        Host-->>GUI2: HelloAck(host_version, host_pid)
        GUI2->>Host: ListTerminals
        Host-->>GUI2: TerminalList(全工作区存活 + 60s保留期终端)
        loop 遍历每个 Host 终端并匹配 SavedTerminalEntry
            GUI2->>Host: Attach(terminal_id)
            Host-->>GUI2: AttachBegin(cols, rows)
            Host-->>GUI2: 0x03 ReplayData (分片回放历史字节)
            GUI2->>GUI2: replaying=true 静默喂入 Term (屏蔽 PtyWrite/OSC 52)
            Host-->>GUI2: AttachReady(alive, exit_code, last_output_age_ms, truncated)
            GUI2->>GUI2: 置 replaying=false，恢复 AgentState/last_output_at，切 0x02 Live 流
            Note over GUI2,Host: 启动阶段不盲发硬编码 Resize；仅当 TerminalView 首次渲染测量 UI 尺寸不同时同步 Resize
        end
        GUI2->>GUI2: 加载并恢复全工作区 inboxes.json（等待 hub.workspaces 全部就绪）
    end
    GUI2->>GUI2: 启动 IpcServer 原子写入新 ipc-active.json
    Ctl->>GUI2: 重读 ipc-active.json 携带新 Token 重试送达
    GUI2-->>Ctl: 命中已就绪工作区并返回 IpcResponse(ok=true)
    GUI2->>GUI2: 末尾执行首屏工作区 restore_saved_terminals_for
```

### 3.3 手动退出与未保存文件统一决策流程图

```mermaid
flowchart TD
    START(["入口触发: handle_window_should_close 或 relaunch_updated_app_action"]) --> FIN{"exit_finalized == true?"}
    FIN -- "是" --> ALLOW_CLOSE(["直接返回 true 放行退出"])
    FIN -- "否" --> SETINTENT["设置 pending_exit_intent<br/>(ManualQuit 或 UpdateRelaunch)"]
    SETINTENT --> UNSAVED{"!unsaved_exit_resolved 且<br/>存在未保存编辑文件?"}
    UNSAVED -- "是" --> MODAL_U["弹出 render_unsaved_exit_modal<br/>(按 intent 动态展示退出或重启更新文案)"]
    MODAL_U -- "取消 / Esc / 遮罩点击" --> ABORT["cancel_pending_exit()<br/>(清 intent/policy/unsaved_exit_resolved)"]
    MODAL_U -- "保存全部并继续 / 不保存直接继续" --> MARK_UNSAVED["置 unsaved_exit_resolved = true<br/>调用 continue_pending_exit(cx)"]
    MARK_UNSAVED --> CONT["路由 pending_exit_intent"]
    UNSAVED -- "否" --> CONT

    CONT --> CHECK_INTENT{"pending_exit_intent 类型?"}
    CHECK_INTENT -- "UpdateRelaunch" --> PRECHECK["预校验 target_app 路径合法性"]
    PRECHECK -- "失败" --> STAY["cancel_pending_exit() + 错误 Toast"]
    PRECHECK -- "通过" --> DETACH_STEP["cleanup_active_merge_lease() + hub.detach_all()"]
    DETACH_STEP --> RELAUNCH["relaunch_app(&target_app)"]
    RELAUNCH -- "失败" --> RECOVER["hub.recover_after_failed_detach() + cancel_pending_exit() + 错误 Toast"]
    RELAUNCH -- "成功" --> FINAL_QUIT["lsp.shutdown_all_detached() + exit_finalized=true + cx.quit()"]

    CHECK_INTENT -- "ManualQuit" --> CHECK_POLICY{"confirmed_exit_policy 已选?"}
    CHECK_POLICY -- "已选 KeepAliveDetach" --> DETACH_QUIT["cleanup_active_merge_lease() + detach_all() + lsp.shutdown_all_detached() + exit_finalized=true + cx.quit()"]
    CHECK_POLICY -- "已选 KillAll" --> KILL_QUIT["cleanup_active_merge_lease() + kill_all() + lsp.shutdown_all_detached() + exit_finalized=true + cx.quit()"]
    CHECK_POLICY -- "未选" --> BUSY{"hub.busy_terminals_summary() 非空?<br/>(含跨工作区 Busy / WaitingApproval)"}
    BUSY -- "否 (全空闲/已退出)" --> KILL_QUIT
    BUSY -- "是" --> MODAL_B["弹出 render_busy_exit_modal<br/>列出全部活跃工作区与终端标题"]
    MODAL_B -- "取消 / Esc / 遮罩点击" --> ABORT
    MODAL_B -- "后台保活（下次打开续接）" --> DETACH_QUIT
    MODAL_B -- "终止全部终端并退出" --> KILL_QUIT
```

### 3.4 终端托管生命周期状态机

```mermaid
stateDiagram-v2
    [*] --> Spawning: SwarmHub 创建终端
    Spawning --> HostedAttached: Host 创建 PTY 成功并 AttachReady
    Spawning --> LocalFallback: Host 不可用，降级本地直连 portable-pty

    HostedAttached --> HostedDetached: GUI detach_all / 连接断开
    HostedDetached --> HostedAttached: 新 GUI 启动 Attach (静默回放 -> Resize)

    HostedAttached --> HostExitedRetained: PTY 子进程 EOF (Host 保留 60s 缓冲)
    HostedDetached --> HostExitedRetained: GUI 空窗期内子进程退出 (Host 保留 60s)
    HostExitedRetained --> HostedAttached: 60s 内新 GUI Attach 读取终态与退出码

    HostedAttached --> Exited: KillTerminal / KillAll 主动终止
    HostedDetached --> Exited: KillAll 清理 / 60s 超时回收
    HostExitedRetained --> Exited: 60s 保留到期、KillTerminal（关闭卡片/重连替换/孤儿残留回收）或 KillAll
    HostedAttached --> HostCrashedDisconnected: Host 进程意外崩溃 / Socket 断开
    HostCrashedDisconnected --> Exited: 标记断连退出态，允许用户点击重新连接 (--resume)

    LocalFallback --> Exited: 子进程 EOF 或 kill_all()
```

---

## 4. 关键设计决策

### 4.1 Crate 拓扑、零重依赖与跨平台运行时管理

1. **新增 Crate `crates/arbiter-pty-host`（lib + bin）**：
   - `Cargo.toml`：纳入 `[workspace].members` 与 `default-members`，同时注册 `arbiter-pty-host = { path = "crates/arbiter-pty-host" }` 到 `[workspace.dependencies]`。
   - **严苛依赖白名单**：仅允许依赖 `portable-pty`、`arbiter-workspace`（仅复用 `arbiter_home` 与 `strip_windows_verbatim_prefix`）、`serde`、`serde_json`、`uuid`、`anyhow`。**严禁**依赖 `gpui-kit`、`alacritty_terminal`、`mlua`、`sysinfo`、`arbiter-plugin` 或 `arbiter-swarm`。
   - 导出模块边界：
     - `protocol`：`PTY_HOST_PROTOCOL_VERSION: u32 = 1`、二进制帧编解码、`HostEndpointRecord`、`ClientMessage`、`ServerMessage`、`HostTerminalMeta`。
     - `replay`：`ReplayRingBuffer`（内存热环 + 落盘双段轮转）。
     - `client`：`PtyHostClient`、多路复用读写线程及订阅通道（供 `arbiter-swarm` 消费）。
     - `main.rs`：独立守护进程入口（支持 `--home <path>`、`--version`、`--help`）。

2. **版本化运行时副本、原子写盘与旧副本精确 GC（`crates/arbiter-workspace/src/lib.rs`、`crates/arbiter-app/src/self_check.rs`）**：
   - 在 `crates/arbiter-workspace/src/lib.rs` 新增共享原子写盘助手 `pub fn atomic_write_bytes(path: &Path, data: &[u8], unix_mode_0600: bool) -> anyhow::Result<()>`（`arbiter-pty-host` 与 `arbiter-swarm` 均已依赖 `arbiter-workspace`，零新增外部依赖）：写同目录 `.<pid>.<nonce>.tmp` → Unix 按需设置 `0o600` → `fs::rename`；在 Windows 上遇到并发读锁（`ErrorKind::PermissionDenied` 或系统错误码 `5` `ERROR_ACCESS_DENIED` / `32` `ERROR_SHARING_VIOLATION`）时执行 **8 次短退避重试**（`15/30/50/80/120/180/250/350ms`），失败清理 `.tmp`。`pty-host-v{proto}.json`、`ipc-active.json`、`inboxes.json`、`terminals.json` 统一走此助手写盘。
   - 在 `crates/arbiter-app/src/self_check.rs` 新增 `sync_pty_host_binary(home: &Path) -> Result<PathBuf>`，将与当前 `arbiter` 同目录的 `arbiter-pty-host`（Windows 为 `arbiter-pty-host.exe`）复制到 `~/.arbiter/runtime/arbiter-pty-host-v{CURRENT_VERSION}-p{PTY_HOST_PROTOCOL_VERSION}[.exe]`。
   - 若 `CURRENT_BUILD_SEQ == 0`（本地开发构建），按文件长度/修改时间比对决定覆盖更新；在 Windows 上若目标副本正被活跃 Host 锁定导致覆盖失败：
     - 若同协议端点 `~/.arbiter/run/pty-host-v{proto}.json` 存活且可握手，直接复用现有版本化副本；
     - 否则写入带唯一短后缀的新副本文件名（如 `-<pid>.exe`）启动，避免阻塞启动。
   - 同步执行旧副本 GC：扫描 `~/.arbiter/runtime/` 下前缀为 `arbiter-pty-host-` 的文件，排除当前目标文件名，并读取 `~/.arbiter/run/pty-host-v*.json` 中仍存活进程的 **`executable_path`** 字段（规范化后列入保护白名单，精确避让常规版本副本及 Windows 冲突回退的 `-<pid>.exe` 副本），对其余陈旧可执行文件尝试 `fs::remove_file`（Windows 若仍被占用则静默忽略，待下次启动回收）。

3. **跨平台脱离父进程、macOS UDS 路径长度回退与单实例收敛**：
   - **Unix（macOS / Linux）**：子进程启动配置 `std::os::unix::process::CommandExt::process_group(0)`，将 `stdin/stdout/stderr` 设为 `Stdio::null()`，确保 GUI 退出或 `open -n` 重启不向 Host 发送 `SIGHUP`/`SIGINT`。
   - **macOS/Unix UDS 路径长度 `> 96B` 回退（规避 `104B SUN_LEN` 限制）**：默认 UDS 路径为 `<arbiter_home>/run/pty-host-v{proto}.sock`；若其 UTF-8 字节长度 `> 96`（常见于 `--self-check` / CI 的 `/var/folders/...` 临时目录），使用纯标准库 FNV-1a 64-bit 对规范化 `arbiter_home` 生成 16 位十六进制 `<hash>`，回退绑定 `/tmp/arbiter-pty-host-<hash>-v{proto}.sock`（权限 `0o600`），并将实际绑定的完整路径写入 `<arbiter_home>/run/pty-host-v{proto}.json` 的 `endpoint` 字段（客户端始终按 JSON 中 `endpoint` 连接）。
   - **Windows**：子进程启动配置 `std::os::windows::process::CommandExt::creation_flags(0x0800_0000 | 0x0000_0200)`（即 `CREATE_NO_WINDOW | CREATE_NEW_PROCESS_GROUP`），`stdin/stdout/stderr` 设为 `Stdio::null()`。**严禁**叠加 `DETACHED_PROCESS`（防止损坏 ConPTY 伪控制台句柄继承），且严禁将其加入带 `JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE` 的 Job Object。
   - **单实例并发收敛**：
     - 客户端连接前先读取 `<arbiter_home>/run/pty-host-v{proto}.json` 并尝试建连 + `Hello` 握手；连接失败才以进程内单飞锁 `Mutex` 拉起新 Host 并轮询等待端点就绪（最多 2s）。
     - `arbiter-pty-host` 启动时亦先探测已有 `pty-host-v{proto}.json` 是否可连通且 `Hello` 成功；若已有健康同协议实例在运行则直接以退出码 `0` 退出（保证双进程并发拉起不会覆盖套接字/端口）；否则清理过期 `.sock`/`.json` 后绑定监听并调用 `atomic_write_bytes(..., true)` 原子写盘。

4. **双代协议共存与归零自动退出**：
   - 端点文件按协议号隔离：`pty-host-v{PTY_HOST_PROTOCOL_VERSION}.json` 与（Unix）`pty-host-v{PTY_HOST_PROTOCOL_VERSION}.sock`。
   - **同协议升级**：例如 `v0.2.1` → `v0.2.2`（均为 `p1`），新版 GUI 直接连接并复用正在运行的旧版本 `arbiter-pty-host` 进程，终端零中断。
   - **跨协议不兼容升级**：例如 `p1` → `p2`，新版 GUI 连接或启动 `p2` Host 创建新终端，旧终端仍在 `p1` Host 内运行至自然结束，待 `p1` 名下终端归零后自动退出，互不干扰。
   - **自动退出参数**：
     - `STARTUP_GRACE_SECS = 30`：刚启动未满 30s 不因空终端退出（等待首个 `CreateTerminal`）。
     - `EMPTY_IDLE_EXIT_SECS = 15`：所有终端均已退出且超过 60s 保留窗被回收（存活及保留终端数为 0），在连续 15s 无新终端且超过启动宽限后自动退出。
     - 收到客户端 `ShutdownIfEmpty` 且当前无存活终端（可立即清理已退出保留记录）时，立即释放资源退出。
     - 退出清理 `pty-host-v{proto}.json` / `.sock` 前 MUST 读取文件校验 `stored.pid == std::process::id()`，防止误删新接管实例的端点文件。

---

### 4.2 二进制帧协议与控制消息字段定义

#### 4.2.1 二进制传输帧格式
所有 Socket（Unix UDS / Windows Loopback TCP）流量均采用定长头部 + 变长载荷帧格式（大端序）：

```text
+--------------------+--------------+-----------------------------------+
| payload_len (4B)   | frame_type   | payload (payload_len bytes)       |
| u32 big-endian     | (1B u8)      | max 4 MiB (4 * 1024 * 1024)       |
+--------------------+--------------+-----------------------------------+
```

| `frame_type` | 方向 | Payload 结构 | 说明 |
| :--- | :--- | :--- | :--- |
| `0x01` | 双向 | UTF-8 JSON (`ClientMessage` 或 `ServerMessage`) | 控制面请求与响应/事件通知 |
| `0x02` | 双向 | `[16B terminal_id UUID bytes] [raw PTY bytes]` | 实时 PTY 输入（Client→Host 按 `PTY_DATA_CHUNK_MAX = 64 KiB` 分片发送）与输出（Host→Client） |
| `0x03` | Host→Client | `[16B terminal_id UUID bytes] [8B seq_end u64 BE] [raw bytes]` | 仅用于 `AttachBegin` 与 `AttachReady` 之间的历史回放字节分片（单帧 <= 64 KiB） |

> 若单帧 `payload_len > 4 MiB` 或解析异常，立即关闭连接并报错，防止畸形输入触发 OOM；客户端 `PtyHostClient::write_pty_data` 对任意大段输入按 `<= 64 KiB` 自动分片写出 `0x02`，杜绝大段粘贴触发 `4 MiB` 单帧断连保护。

#### 4.2.2 端点发现文件：`~/.arbiter/run/pty-host-v{proto}.json` (`HostEndpointRecord`)

| 字段名 | 类型 | 必填 | 默认值 | 说明 |
| :--- | :--- | :--- | :--- | :--- |
| `protocol_version` | `u32` | 是 | - | 协议主版本号（当前为 `1`） |
| `host_version` | `String` | 是 | - | Host 构建版本号（如 `"0.2.0"` 或 `"0.2.1-beta.1"`） |
| `pid` | `u32` | 是 | - | Host 进程 OS PID，用于退出护栏与存活校验 |
| `transport` | `String` | 是 | - | 传输模式：`"unix"` 或 `"tcp"` |
| `endpoint` | `String` | 是 | - | Unix Socket 绝对路径（超 96B 时为 `/tmp/arbiter-pty-host-<hash>-v{proto}.sock`）或 `"127.0.0.1:<port>"` |
| `executable_path` | `String` | 否 | `""` | Host 进程实际运行的可执行文件绝对路径（供旧副本 GC 精确避让，兼容 `-<pid>.exe`） |
| `auth_token` | `String` | 是 | - | 每次 Host 启动随机生成的 UUID v4 鉴权令牌 |
| `started_at_unix` | `u64` | 是 | - | 启动 Unix 秒级时间戳 |

示例 JSON：
```json
{
  "protocol_version": 1,
  "host_version": "0.2.0",
  "pid": 48210,
  "transport": "unix",
  "endpoint": "/Users/alice/.arbiter/run/pty-host-v1.sock",
  "executable_path": "/Users/alice/.arbiter/runtime/arbiter-pty-host-v0.2.0-p1",
  "auth_token": "8d4c7216-9072-4a47-9d1a-b2d1b1d70e01",
  "started_at_unix": 1796570000
}
```

#### 4.2.3 控制消息协议（`ClientMessage` / `ServerMessage`）

**ClientMessage 字段定义表**（JSON Tagged Enum：`#[serde(tag = "type", rename_all = "snake_case")]`）：

| 变体名 | 字段名 | 类型 | 必填 | 默认值 | 说明 |
| :--- | :--- | :--- | :--- | :--- | :--- |
| `Hello` | `protocol_version` | `u32` | 是 | - | 客户端支持的协议版本 |
| `Hello` | `client_version` | `String` | 是 | - | GUI 客户端版本 |
| `Hello` | `auth_token` | `String` | 是 | - | 来自端点文件的鉴权令牌 |
| `Ping` | `req_id` | `u64` | 是 | - | 心跳请求 ID |
| `ListTerminals` | `req_id` | `u64` | 是 | - | 枚举 Host 全部存活及保留期终端 |
| `CreateTerminal` | `req_id` | `u64` | 是 | - | 创建并托管新 PTY 请求 ID |
| `CreateTerminal` | `meta` | `HostTerminalMeta` | 是 | - | 终端业务归属与标题元数据 |
| `CreateTerminal` | `bin` | `String` | 是 | - | 解析后的可执行路径或命令名 |
| `CreateTerminal` | `args` | `Vec<String>` | 是 | `[]` | 命令行参数列表 |
| `CreateTerminal` | `cwd` | `String` | 是 | - | 工作目录（已剥离 Windows `\\?\` 前缀） |
| `CreateTerminal` | `env` | `HashMap<String, String>` | 是 | `{}` | 子进程环境变量映射 |
| `CreateTerminal` | `cols` / `rows` | `u16` | 是 | - | 初始 PTY 行列尺寸 |
| `Attach` | `req_id` | `u64` | 是 | - | 附着请求 ID（自动抢占旧活跃附着） |
| `Attach` | `terminal_id` | `Uuid` | 是 | - | 目标托管终端 UUID |
| `Detach` | `terminal_id` | `Uuid` | 是 | - | 解除单终端流订阅，保持远端 PTY 存活 |
| `DetachAll` | `req_id` | `u64` | 是 | - | 解除本连接全部终端订阅并确认可安全退出 |
| `Resize` | `terminal_id` | `Uuid` | 是 | - | 目标托管终端 UUID |
| `Resize` | `cols` / `rows` | `u16` | 是 | - | 新的 PTY 行列尺寸（Host 记录最新尺寸供下次 `AttachBegin` 使用） |
| `KillTerminal` | `req_id` | `u64` | 是 | - | 强制终止指定 PTY 并清理回放缓冲（无论目标处于存活还是 60s `HostExitedRetained` 保留期，MUST 立即从槽位表移除、销毁落盘回放缓冲并返回 `KillAck`） |
| `KillTerminal` | `terminal_id` | `Uuid` | 是 | - | 目标托管终端 UUID |
| `KillAll` | `req_id` | `u64` | 是 | - | 强制终止全部托管 PTY 并清理回放缓冲 |
| `UpdateMeta` | `terminal_id` | `Uuid` | 是 | - | 更新 Host 内记录的 `session_id` / 标题 / `phase_tag` 等元数据 |
| `UpdateMeta` | `meta` | `HostTerminalMeta` | 是 | - | 最新元数据快照 |
| `ShutdownIfEmpty` | `req_id` | `u64` | 是 | - | 若 Host 当前无存活终端则立即退出 |

**`HostTerminalMeta` 字段定义表**：

| 字段名 | 类型 | 必填 | 默认值 | 说明 |
| :--- | :--- | :--- | :--- | :--- |
| `terminal_id` | `Uuid` | 是 | - | Host 分配或客户端预分配的全局唯一终端 ID |
| `workspace_id` | `Uuid` | 是 | - | 所属 Arbiter Worktree/Virtual Workspace ID |
| `agent_name` | `String` | 是 | - | 协同短标（如 `agy-1`） |
| `role` | `String` | 是 | - | 角色标识 |
| `provider_id` | `String` | 是 | - | CLI Provider ID（如 `agy`、`claude`、`shell`） |
| `provider_name` | `String` | 否 | `""` | Provider 可读展示名 |
| `cwd` | `String` | 否 | `""` | 终端初始工作目录绝对路径（已剥离 Windows `\\?\` 前缀），供 `attach_hosted` 重建 `ManagedTerminal.cwd` 驱动会话探针 |
| `model` | `Option<String>` | 否 | `None` | 模型名称 |
| `phase_tag` | `Option<String>` | 否 | `None` | 阶段路由标签（`planning`/`critic`/`implement`） |
| `session_id` | `Option<String>` | 否 | `None` | 原生 CLI 会话 ID |
| `session_title` | `Option<String>` | 否 | `None` | 会话标题 |
| `custom_title` | `Option<String>` | 否 | `None` | 用户自定义重命名标题 |
| `auto_titled` | `bool` | 否 | `false` | 是否为 Arbiter 自动生成标题 |
| `use_first_message_hint` | `bool` | 否 | `false` | 是否启用首次派单提示词注入 |
| `first_message_hint` | `String` | 否 | `""` | 首次派单提示词文本 |
| `first_message_sent` | `bool` | 否 | `false` | 首次派单提示是否已消费（跨重启不重复注入） |
| `approval_patterns` | `Vec<String>` | 否 | `[]` | 审批拦截正则列表（供重启重连后恢复 `WaitingApproval` 判定） |
| `created_at_unix` | `u64` | 否 | `0` | 首次创建时间（秒） |
| `spawned_unix` | `u64` | 否 | `0` | 进程实际启动时间（秒） |

**ServerMessage 字段定义表**（JSON Tagged Enum：`#[serde(tag = "type", rename_all = "snake_case")]`）：

| 变体名 | 核心字段 | 说明 |
| :--- | :--- | :--- |
| `HelloAck` | `protocol_version: u32, host_version: String, host_pid: u32` | 鉴权通过回执；版本不匹配时直接返回 `Error` 并关闭连接 |
| `Pong` | `req_id: u64` | 心跳响应 |
| `TerminalList` | `req_id: u64, terminals: Vec<HostTerminalInfo>` | 返回全部存活及 60s 保留期终端信息（含 `meta`、`alive`、`child_pid`、`cols`、`rows`、`exit_code`、`last_output_age_ms`） |
| `CreateTerminalAck` | `req_id: u64, terminal_id: Uuid, child_pid: Option<u32>, spawned_unix: u64` | PTY 创建成功回执；创建后自动将本连接置为活跃附着端 |
| `AttachBegin` | `req_id: u64, terminal_id: Uuid, cols: u16, rows: u16` | **确定性回放边界起点**：客户端收到此帧后按 `(cols, rows)` 初始化本地 `Term` 并置 `replaying = true` |
| `AttachReady` | `req_id: u64, terminal_id: Uuid, child_pid: Option<u32>, alive: bool, exit_code: Option<i32>, last_output_age_ms: u64, replay_bytes: u64, truncated: bool` | **确定性回放边界终点**：全部 `0x03` 历史分片已发完；客户端置 `replaying = false`、结算状态并触发 `resize` |
| `DetachAllAck` | `req_id: u64` | 确认本连接订阅已全部解除并完成元数据刷盘，GUI 可安全 `cx.quit()` |
| `KillAck` | `req_id: u64` | `KillTerminal` / `KillAll` 完成确认 |
| `TerminalExited` | `terminal_id: Uuid, exit_code: Option<i32>` | 实时广播给活跃附着端的子进程退出通知 |
| `Error` | `req_id: Option<u64>, message: String` | 协议/鉴权/参数或 PTY 创建失败错误 |

#### 4.2.4 单活跃附着抢占与零丢包同步算法（含并发暂存上限）
当同一个 `terminal_id` 收到新的 `Attach` 请求时：
1. 若存在旧订阅者（如快速重连尚未清理的旧连接），Host 立即解除旧订阅者的路由槽位（单活跃附着抢占），避免双端同时写入或分流输出；
2. Host 在持锁临界区内记录当前 `replay_seq` 快照并挂入暂存实时缓冲区（每个附着会话设置硬上限 `ATTACH_STAGE_MAX_BYTES = 4 * 1024 * 1024`），立即发送 `AttachBegin(cols, rows)`；
3. Host 释放主锁，将 `ReplayRingBuffer` 中截至 `replay_seq` 的历史字节按 `<= 64 KiB` 分片包装为 `0x03 ReplayData` 顺序写出；若期间 PTY 实时输出追加进暂存缓冲使累计字节超过 `4 MiB`（慢客户端背压），Host 立即中止本次 `Attach`、移除暂存队列并关闭该慢连接，**严禁**阻塞 PTY 读线程或引发 OOM；
4. 发送 `AttachReady`；
5. 排空并发暂存缓冲区中的增量输出作为 `0x02 PtyData` 写出，并将后续实时 PTY 输出无缝切换到 `0x02 PtyData` 路径——**保证历史与实时交界处零丢字节、零乱序、零重复**。

#### 4.2.5 `ClientMessage::UpdateMeta` 同步调用契约
为杜绝 `workspace_id`、会话 ID、标题、`phase_tag` 与 `first_message_sent` 在 Host 侧漂移，在 `ManagedTerminal` 封装统一助手 `sync_host_meta(&self)`（在 `TerminalBackend::Hosted` 下构造当前最新 `HostTerminalMeta` 快照并有序发送 `ClientMessage::UpdateMeta`），严格锁定以下 **9 处必调点**：
1. `ManagedTerminal::set_workspace_id`（值变化返回 `true` 时，服务 `move_terminal_to_workspace` 跨工作区迁移）；
2. `ManagedTerminal::set_session_id`（值变化返回 `true` 时）；
3. `ManagedTerminal::set_session_title`（值变化返回 `true` 时）；
4. `ManagedTerminal::set_auto_session_title`（值变化返回 `true` 时，补齐 `crates/arbiter-swarm/src/terminal.rs:1268` 同步）；
5. `ManagedTerminal::set_custom_title`（值变化返回 `true` 时）；
6. `ManagedTerminal::set_phase_tag`（值变化返回 `true` 时）；
7. `ManagedTerminal::set_first_message_hint`（更新提示词后）；
8. `ManagedTerminal::inject_bracketed_paste`（将 `guard.first_message_sent = true` 释放 `state` 锁后立即调用，确保重启重连后绝不重复注入首次提示词）；
9. `SwarmHub::detach_all()` 发送 `DetachAll` 前对全部 Hosted 终端执行一次终态 `sync_host_meta()` 兜底（同流保序，先于 `DetachAll` 生效）。

---

### 4.3 两层有界落盘回放缓冲与静默重放隔离

1. **两层回放缓冲 `ReplayRingBuffer`（`crates/arbiter-pty-host/src/replay.rs`）**：
   - **热环层**：每终端内存固定上限 `HOT_RING_CAP = 512 KiB`（环形覆盖），保证低内存与高频读写的零阻塞兜底。
   - **落盘轮转层**：目录 `~/.arbiter/runtime/scrollback/`，每终端维护双段文件 `<terminal_id>.0.log` 与 `<terminal_id>.1.log`，单段上限 `2 MiB`、总容量上限 `4 MiB`。当前活跃段写满 `2 MiB` 后，切换到另一段并 truncate 清空后者（同时置 `truncated = true`）。
   - **I/O 容错降级**：若磁盘写满或权限异常，标记文件层降级，平滑回退为纯 `512 KiB` 内存热环读取，绝不阻塞或崩溃 PTY 读线程。
   - **截断边界 resync**：当 `truncated == true` 读取多段拼接历史时，跳过起始最多 `4 KiB` 内第一个 `\n`（若无 `\n` 则剥离前导 UTF-8 续字节 `0x80..=0xBF`），并在回放流最前端注入 `\x1b[0m` 重置遗留 SGR 样式，防止半截 ANSI 转义序列导致首屏乱码。

2. **客户端 `ManagedTerminal` 抽象与静默重放（`crates/arbiter-swarm/src/terminal.rs`、`crates/arbiter-app/src/terminal_view.rs`、`crates/arbiter-app/src/state.rs`）**：
   - **`workspace_id` 线程安全可变**：将 `ManagedTerminal.workspace_id`（原 `terminal.rs:904` 不可变 `Uuid`）改为 `workspace_id: Mutex<Uuid>`，提供 `pub fn workspace_id(&self) -> Uuid` 与 `pub fn set_workspace_id(&self, ws_id: Uuid) -> bool`（值变化时更新、`revision.fetch_add(1)` 并调用 `sync_host_meta()` 同步至 Host）。
   - 抽象 `TerminalBackend` 与 `TerminalWriter`：
     - `TerminalBackend::Local { master, writer, child }`：保留原有直连 `portable-pty` 路径，作为 Host 不可用或降级时的零风险通道。
     - `TerminalBackend::Hosted { host_terminal_id, client }`：通过 `PtyHostClient` 向远端发送分片 `0x02 PtyData` 写入、`Resize`、`UpdateMeta` 与 `KillTerminal`。
   - **启动解析与环境注入唯一归属（消除单端/双端歧义）**：
     - 统一在 `arbiter-swarm` 客户端侧完成路径与环境解析：`strip_windows_verbatim_prefix(cwd)`、Windows `resolve_windows_launch`（`.cmd` shim 直启 `node.exe`）与 Unix `resolve_shell_or_bin`、默认注入 `TERM=xterm-256color`、`COLORTERM=truecolor`、`TERM_PROGRAM=Arbiter`、`LANG=en_US.UTF-8`（未设 UTF-8 时）、Unix `LC_CTYPE=UTF-8`，并在 `SwarmHub::spawn_terminal_inner` 中**无条件将 `self.arbiter_home` 写入子进程 `launch.env["ARBITER_HOME"]`**（无论宿主进程是否设置了 `ARBITER_HOME` 环境变量，确保自持非默认 `arbiter_home` 的多实例与 `--self-check` 终端完全隔离）。
     - 最终解析后的 `(bin, args, cwd, env)` 经 `CreateTerminal` 透传给 `arbiter-pty-host`；`arbiter-pty-host` 仅按原样交由 `portable_pty::CommandBuilder` 启动，不做任何二次 shim 解析或环境变量猜测。
   - **`replaying` 静默重放隔离（契合 `terminal-interaction-and-emulation` 规范）**：
     - `PtyEventListener` 新增字段 `replaying: Arc<AtomicBool>`。
     - 当 `replaying.load(Ordering::Acquire) == true` 时，`EventListener::send_event` 对以下事件**直接丢弃**：`TermEvent::PtyWrite`、`TermEvent::ColorRequest`、`TermEvent::ClipboardStore`（OSC 52），**仅保留** `TermEvent::Title` 与 `TermEvent::ResetTitle` 以恢复 TUI 动态窗口标题。
     - `attach_hosted` 流程：
       1. 收到 `AttachBegin { cols, rows }` 时按 Host 最后记录尺寸初始化 `alacritty_terminal::Term`（保证 TUI 光标绝对定位与折行历史严格还原），并从 `HostTerminalInfo.meta.cwd` 重建 `ManagedTerminal.cwd`（若空则回退工作区目录，保障会话探针 `hub.rs:370` 与 `sessions.json` 正常运作）；
       2. 置 `replaying = true`，将所有 `0x03 ReplayData` 通过 `feed_bytes` 喂入 `EvictionTrackingHandler`（保持 30,000 行 scrollback 与 `evicted_lines` 精确计数）；
       3. 收到 `AttachReady` 后置 `replaying = false`；
       4. 精确恢复 `last_output_at = Instant::now() - Duration::from_millis(last_output_age_ms)`，并严格对齐 `terminal.rs:1402` 规则设定初始 `AgentState`：
          - `!alive` → `AgentState::Exited`；
          - `alive` 且命中 `matches_screen_approval(&guard.term, &approval_regexes)` → `AgentState::WaitingApproval`；
          - `alive` 且 `provider_id == "shell"` → **初始保持 `AgentState::Busy`**（严禁仅因静默 `>= 3500ms` 置为 `Idle`，交由后台 300ms 巡检线程按 `has_active_children(sys)` 结算——闲置提示符在首个 300ms 周期即转 `Idle`，运行中长命令进程保持 `Busy`，防止手动退出直接误杀）；
          - `alive` 且非 `shell`（AI CLI）→ `last_output_age_ms < 3500` 置 `Busy`，否则置 `Idle`；
       5. 进入 `0x02 Live PtyData` 实时流消费循环，并在收到 `TerminalExited` 时将 `alive = false`、`state = AgentState::Exited`、释放 `pty_write_tx.take()`。
   - **渲染期精确尺寸同步（`TerminalView::new` 与 `ensure_terminal_view` 重绑重置，不盲发硬编码 Resize）**：
     - `attach_all_live_host_terminals()` 附着全部工作区终端时**禁止**下发硬编码 `(120, 36)` 的 `Resize`，保护后台工作区既有终端排版不被无故折行破坏；
     - `crates/arbiter-app/src/terminal_view.rs:163` 中 `TerminalView::new` 将硬编码 `last_pty_size: (120, 36)` 改为从终端当前网格实际尺寸初始化：`let snap = term.snapshot_arc(); last_pty_size: (snap.cols as u16, snap.rows as u16)`。首次 `prepaint` 测得实际容器尺寸 `(target_cols, target_rows)` 时，只要与 Host 实际尺寸不同（即便 UI 恰好是 `120x36` 而 Host 是 `95x28`），必定触发 `term.resize(target_cols, target_rows)` 更新 `layout_epoch` 并向 Host 发送 `Resize`，驱动远端 `SIGWINCH` 自适应重绘；
     - `crates/arbiter-app/src/state.rs:4220-4229` 中 `ensure_terminal_view` 当检测到 `!Arc::ptr_eq(&existing.read(cx).term, term)` 替换为新的 `Arc<ManagedTerminal>`（如 `recover_after_failed_detach()` 重新附着或 `restart_exited_terminal()` 重连替换）时，MUST 通过 `TerminalView::rebind_terminal` 同步重置 `tv.last_pty_size = (0, 0)`、`tv.last_layout_epoch = 0` 与 `tv.search_last_layout_epoch = 0`（并清理旧选区与搜索状态），确保下一帧 `prepaint` 必定向重连后的 Host 补发 `ResizeTerminal`。
   - **线程零泄漏退出与 Host 保留槽位无条件清理**：
     - 新增 `ManagedTerminal::detach(&self)`：仅将本地读循环退出标志置位并执行 `pty_write_tx.take()` 释放写回线程通道，**绝不**向 Host 发送 `KillTerminal`。
     - `ManagedTerminal::kill(&self)`（`terminal.rs:1800`）：对 `TerminalBackend::Hosted`，**无论本地 `self.alive` 当前为 `true` 还是 `false`（含已进入 60s `HostExitedRetained` 保留期的终端）**，MUST 无条件向 Host 发送 `ClientMessage::KillTerminal { terminal_id }`（设短超时如 `500ms` 防止阻塞关闭）立即清理 Host 保留槽位与落盘回放缓冲，再置 `alive = false`、`.take()` 释放 `pty_write_tx` 并将状态置为 `AgentState::Exited`。

---

### 4.4 `SwarmHub` 编排、全工作区续接与 `inboxes.json` 持久化

1. **`SwarmHub` 宿主管理、替换清理、跨区迁移与双退出路径（`crates/arbiter-swarm/src/hub.rs`）**：
   - 新增字段：`pty_host: Mutex<Option<Arc<PtyHostClient>>>`、`pty_host_bin: RwLock<Option<PathBuf>>`、`provider_approval_patterns: RwLock<HashMap<String, Vec<String>>>`、`detached_on_shutdown: AtomicBool`、`restored_workspaces: Mutex<HashSet<Uuid>>`。
   - 提供 `set_pty_host_binary(&self, path: PathBuf)`、`set_provider_approval_patterns(&self, patterns: HashMap<String, Vec<String>>)`（供 `attach_all_live_host_terminals()` 与 `recover_after_failed_detach()` 共享，若 `HostTerminalInfo.meta.approval_patterns` 非空优先采用，否则按 `provider_id` 回退查询）、`is_workspace_restored(&self, ws_id: Uuid) -> bool`、`mark_workspace_restored(&self, ws_id: Uuid)` 与 `connect_or_start_pty_host(&self) -> Option<Arc<PtyHostClient>>`：
     - 优先尝试连接现有 `pty-host-v{proto}.json` 存活 Host（哪怕当前尚未创建任何终端）；若无存活 Host 且配置了有效的 `pty_host_bin`，拉起独立 `arbiter-pty-host --home <arbiter_home>` 并握手；
     - 失败时记录警告日志并返回 `None`，后续 `spawn_terminal_inner` 自动回退 `TerminalBackend::Local`，同时提供 `is_pty_host_active(&self) -> bool` 供退出弹窗判定。
   - **`spawn_terminal_inner` 替换同名旧终端前先 `kill()`（`hub.rs:1049`）**：
     - 在校验同名活跃终端不存在之后、执行 `ws_state.terminals.retain(|t| t.agent_name != clean_name)` 之前，MUST 提取全部同 `clean_name` 的已退出旧终端引用并对其调用 `old.kill()`（触发无条件 `KillTerminal` 销毁旧 `UUID_1` 的 60s Host 保留槽位）。彻底防止点击「重新连接」（`restart_exited_terminal`，`state.rs:11446`）生成新 `UUID_2` 后 60s 内重启导致旧 `UUID_1` 槽位残留引发同名主键冲突或幽灵复活。
   - **`move_terminal_to_workspace` 同步 `workspace_id` 与双侧刷盘（`hub.rs:3973-4048`）**：
     - 从 `from_ws` 移除 `moved_term` 后立即调用 `moved_term.set_workspace_id(to_ws)`（同步更新内存并触发 `sync_host_meta()` 刷新 Host 侧 `meta.workspace_id`）；
     - 若 `from_ws` 尚未在 `restored_workspaces`，同步从 `from_state.saved_terminals` 移除目标 `agent_name` 后再调用 `save_terminals_disk(from_ws, from_state)`，防止未恢复合并语义残留旧记录；
     - 在 `from_ws` 与 `to_ws` 两侧均同时调用 `save_terminals_disk` 与 `save_inboxes_disk_locked`，确保跨工作区迁移后重启不回退、不双开且排队消息归属不丢。
   - **合并式 `save_terminals_disk(ws_id, ws_state)`（彻底防止抹除未恢复工作区历史 `--resume` 记录）**：
     - 若 `ws_id` **已在** `restored_workspaces`：内存 `ws_state.terminals` 为权威全集，直接全量写出（保留用户关闭终端后落盘删除语义）。
     - 若 `ws_id` **尚未在** `restored_workspaces`（包括刚执行 `attach_all_live_host_terminals()`、后台巡检 `hub.rs:537` 写回探测到的 `session_id`/标题、或未切入后台工作区即 `detach_all()`）：先读取 `ws_state.saved_terminals`（若 `None` 则从磁盘 `terminals.json` 加载存量列表），将内存中 `ws_state.terminals` 构造的 `live_entries` **按 `host_terminal_id`（优先，非 `None` 时）或 `agent_name` 合并更新**进存量列表：
       - 命中的存量条目就地更新为最新字段快照；
       - 未命中的存量历史 `--resume` 条目**原样保留**，绝不抹除；
       - 内存中新增的孤儿 Host 终端追加到末尾；
       - `is_active` 焦点保留规则：若 `live_entries` 中无任何条目 `is_active == true`，保留存量条目原有 `is_active` 标记；若 `live_entries` 中存在 `is_active == true`，则以该活跃条目为准清除其余 `is_active`；
       - 若用户在未恢复工作区显式调用 `close_terminal`（或迁移移除），同步从 `ws_state.saved_terminals` 移除目标 `agent_name` 后落盘。
     - 统一调用 `arbiter_workspace::atomic_write_bytes` 写盘并刷新 `ws_state.saved_terminals`。
   - **分离 `detach_all`、`recover_after_failed_detach` 与 `kill_all`**：
     - `detach_all(&self)`：置 `self.running = false` 停止后台巡检线程 → 置 `self.detached_on_shutdown = true` → 对全部 Hosted 终端发送终态 `sync_host_meta()` → 合并持久化全部工作区 `terminals.json` 与 `inboxes.json` → 向 Host 发送 `DetachAll` 并等待 `DetachAllAck`（超时上限 1500ms）→ 对本地所有 `ManagedTerminal` 调用 `detach()`。
     - `recover_after_failed_detach(&self)`：当 `relaunch_app` 失败需回退留在当前窗口时，重置 `self.detached_on_shutdown = false`、恢复 `self.running = true` 与后台巡检线程、清理本地已 detach 句柄并重新调用 `attach_all_live_host_terminals()` 恢复本地终端画面与输入输出。
     - `kill_all(&self)`（原 `shutdown_all(&self)` 委托至本方法）：置 `self.running = false`、`self.detached_on_shutdown = false` → 遍历全工作区终端执行 `t.kill()` → 清空持久化 `inboxes.json` → 若已连接 Host 则发送 `KillAll`（阻塞等待最多 1500ms `KillAck`）+ `ShutdownIfEmpty`。
     - **`Drop for SwarmHub` 修复**：仅当 `!self.detached_on_shutdown.load(Ordering::SeqCst)` 时才调用 `self.kill_all()`；若已执行 `detach_all()`，析构只置 `self.running = false`，**严禁误杀保活终端**。

2. **严格启动时序与全工作区幂等续接（`ArbiterApp::new` 与 `attach_all_live_host_terminals`）**：
   - **严格锁定 `ArbiterApp::new`（`crates/arbiter-app/src/state.rs:1985-1996, 3304-3310`）初始化顺序**（建立 IPC 就绪屏障，避免退避重试的 `arbiter-ctl` 命中空工作区报业务错误退出或静默丢失 Hook）：
     1. 初始化 `ProjectStore`、`SwarmHub::new`、`hub.attach_project_store(store.clone())`；
     2. 加载 `PluginHost::load_from_home(&home)` 与 `set_extra_search_paths(collect_search_paths())`，提取全量 Provider 的 `approval_patterns` 映射注入 `hub.set_provider_approval_patterns(...)`；
     3. 执行 `sync_pty_host_binary(&home)` 并调用 `hub.set_pty_host_binary(path)` 注册；
     4. 调用 `hub.attach_all_live_host_terminals()` 完成全部工作区存活/保留期 Host 终端附着与静默回放，并恢复对应工作区 `inboxes.json`；
     5. **待 `hub.workspaces` 与 `inboxes` 全部就绪后**，再调用 `IpcServer::start(&home, hub.clone())` 绑定监听并原子写出 `ipc-active.json`；
     6. 完成其余 UI 组件初始化后，在 `ArbiterApp::new` 末尾执行首屏工作区 `app.restore_saved_terminals_for(ws_id, true, cx)`（此时新 `--resume` spawn 终端已可读取 `hub.ipc_endpoint`）。
   - **`attach_all_live_host_terminals()` 全工作区续接与孤儿兜底收严**：
     - 若 Host 在运行中，调用 `ListTerminals` 获取全部存活及 60s 保留期终端，按 `info.alive` 降序排序（确保存活终端优先于同工作区残留已退出槽位）；
     - 按 `workspace_id` 分组加载对应的 `terminals.json`，优先以 `host_terminal_id` 匹配（回退 `(workspace_id, agent_name)`），提取 `custom_title`/`session_title`/`auto_titled`/`created_at_unix`/`is_focused` 与 `approval_patterns`（优先采用 `meta.approval_patterns`，空则按 `provider_id` 从 `provider_approval_patterns` 回退）；
     - **同工作区重名与孤儿兜底防冲突约束**：
       - 命中 `terminals.json` 条目：若当前工作区已附着同名 `agent_name` 终端，对冲突冗余记录直接向 Host 发送 `KillTerminal { terminal_id }` 回收，绝不双开；否则调用 `ManagedTerminal::attach_hosted(...)` 附着并静默回放（**不**下发硬编码 Resize，保留 60s 保留期终端回放末屏并标为 `AgentState::Exited` 的能力）；
       - **未命中 `terminals.json` 条目（孤儿记录）**：**仅限 `info.alive == true` 且同工作区无同名 `agent_name` 已附着终端**时，才以 `HostTerminalInfo.meta` 兜底构造接入；对未命中 `terminals.json` 且 `info.alive == false`（如已关闭卡片或重连替换残留槽位）或同工作区已有同名终端的记录，**直接向 Host 发送 `KillTerminal { terminal_id }` 回收清理，严禁塞回工作区导致幽灵复活或主键冲突**；
     - 对附着成功的工作区同步恢复 `inboxes.json`，并调用按 `restored_workspaces` 合并语义的 `save_terminals_disk` 写回最新状态（**绝不**抹除该工作区尚未恢复的其余 `--resume` 历史条目）。
   - **修复 `select_workspace` 外层守卫与 `restore_saved_terminals_for` 焦点保留（`crates/arbiter-app/src/state.rs:3953-3955, 11354-11444`）**：
     - **移除 `select_workspace`（`state.rs:3953`）外层的 `if self.hub.workspace_terminals(workspace_id).is_empty()` 守卫**，改为无条件调用 `self.restore_saved_terminals_for(workspace_id, true, cx)`，统一由 `restore_saved_terminals_for` 内部的 `if self.hub.is_workspace_restored(ws_id) { return; }` 拦截（彻底解决后台工作区已有存活 Host 终端时切入被短路、历史 `--resume` 终端永不恢复的问题）；
     - 通过 `is_workspace_restored(ws_id)` 守卫后读取 `saved = self.hub.load_saved_terminals(ws_id)`：
       - 若 `saved.is_empty()`，**必须在提前 `return` 前调用 `self.hub.mark_workspace_restored(ws_id)`**（确保后续删除/新增终端均走权威全量写盘）；
       - 若 `saved` 非空，遍历 `saved` 并先核对当前 `ws_id` 已附着终端列表（按 `entry.host_terminal_id` 或 `agent_name` 匹配）：
         - **若已由 Host `attach` 接管**：跳过 `spawn` 防双开，**但若 `entry.is_active == true`，仍必须记录 `preferred_active = Some(matched.agent_name.clone())`**，确保上次激活终端焦点在重启后完整保留；
         - 仅对未在 Host 存活的条目走原跨工作区去重与 `restore_saved_terminal`（`--resume`）逻辑（循环恢复期间维持未恢复合并写盘语义，防止中途异常覆盖剩余未恢复条目）；
       - 遍历完成后立即调用 `self.hub.mark_workspace_restored(ws_id)`，再按需执行 `persist_workspace_terminals(ws_id)` 与应用 `preferred_active` 焦点选择。
   - **`SavedTerminalEntry` 扩展**：新增 `#[serde(default)] pub host_terminal_id: Option<Uuid>`，彻底兼容不含该字段的历史 `terminals.json`。

3. **待投递队列持久化：`~/.arbiter/workspaces/<id>/inboxes.json` (`PersistedWorkspaceInbox`)**：

| 字段名 | 类型 | 必填 | 默认值 | 说明 |
| :--- | :--- | :--- | :--- | :--- |
| `inboxes` | `HashMap<String, VecDeque<PendingMessage>>` | 是 | `{}` | 按目标 `agent_name` 索引的待投递消息队列 |
| `auto_hop_count` | `u32` | 否 | `0` | 当前工作区自动接力连续跳数 |
| `circuit_broken` | `bool` | 否 | `false` | 是否已触发 `MAX_AUTO_HOPS = 6` 熔断 |
| `updated_at_unix` | `u64` | 否 | `0` | 最近持久化时间戳 |

- `PendingMessage` 派生 `Serialize, Deserialize`，新增字段均带 `#[serde(default)]`（保留既有 `from`、`from_header`、`from_label`、`content`、`is_auto_hop`）。
- **示例 JSON**：
```json
{
  "inboxes": {
    "claude-1": [
      {
        "from": "agy-1",
        "from_header": "[来自 方案规划 (@agy-1 · Antigravity/Neon)]",
        "from_label": "方案规划 (@agy-1)",
        "content": "请按 tasks.md #1.1 开始实施",
        "is_auto_hop": true
      }
    ]
  },
  "auto_hop_count": 2,
  "circuit_broken": false,
  "updated_at_unix": 1796570120
}
```
- **统一刷盘出口与恢复时机**：
  - 收敛统一内部助手 `SwarmHub::save_inboxes_disk_locked(arbiter_home, ws_id, ws_state)`（调用 `atomic_write_bytes` 落盘，全空且 `auto_hop_count == 0 && !circuit_broken` 时写出空结构或安全删除）与 `SwarmHub::reset_auto_hop_locked(arbiter_home, ws_id, ws_state)`（仅在 `ws_state.auto_hop_count != 0 || ws_state.circuit_broken` 时清零并调用 `save_inboxes_disk_locked`，避免无状态变化时多余 I/O）。
  - 全部真实代码写路径 MUST 覆盖（零遗漏）：
    1. `SwarmHub::handle_ipc` 中 `IpcRequest::Send`（`hub.rs:2320-2392`：熔断入队、即时投递递增 `auto_hop_count`、忙/冷却入队）与 `IpcRequest::Broadcast`（`hub.rs:2394-2415`，委托 `Send` 自动覆盖）；
    2. `deliver_or_enqueue_locked`（`hub.rs:1520-1575`：熔断入队、即时投递递增 `auto_hop_count`、忙/冷却入队）；
    3. 后台 300ms 巡检调度线程（`hub.rs:414-431`：出队投递、递增 `auto_hop_count`、触发熔断回退 `push_front`）；
    4. `flush_pending_cooldown`（`hub.rs:1465-1491`：出队投递后）；
    5. `close_terminal`（`hub.rs:1086`：移除目标终端信箱后）及任何清理终端信箱的路径；
    6. `move_terminal_to_workspace`（`hub.rs:4006, 4026`：迁移源工作区与目标工作区两侧）；
    7. `record_human_submit` / `reset_circuit_breaker`（`hub.rs:1432-1444`）及全部直接重置 `ws.auto_hop_count = 0; ws.circuit_broken = false;` 的人工派单/看板流转路径（`hub.rs:1724, 1872, 2013, 2153, 4772, 4883, 5137, 5539, 5705, 6683, 6798, 6973`），统一改调 `reset_auto_hop_locked`；
    8. `detach_all` 全工作区终态兜底刷盘与 `kill_all` 清空/删除 `inboxes.json`。
  - 启动恢复工作区时读取 `inboxes.json`（解析失败降级为空并打警告），过滤掉目标 `agent_name` 既不在活跃终端也不在 `saved_terminals` 中的无效遗留条目后写回内存态；等待目标终端经 Host 附着并在巡检线程探测为 `Idle`（且非打字冷却、未熔断）时自动出队注入。

---

### 4.5 动态 IPC 发现 (`ipc-active.json`) 与 `arbiter-ctl` 重试策略

1. **活跃 IPC 发现文件：`~/.arbiter/run/ipc-active.json` (`ActiveIpcRecord`)**：

| 字段名 | 类型 | 必填 | 默认值 | 说明 |
| :--- | :--- | :--- | :--- | :--- |
| `version` | `u32` | 是 | - | 发现协议版本（当前为 `1`） |
| `pid` | `u32` | 是 | - | 当前持有 IPC 服务端的 GUI 进程 PID |
| `endpoint` | `String` | 是 | - | Unix Socket 路径或 Windows `"127.0.0.1:<port>"` |
| `auth_token` | `String` | 是 | - | 当前 GUI 的 `SwarmHub.ipc_token` |
| `updated_at_unix` | `u64` | 是 | - | 写入时间戳（秒） |

示例 JSON：
```json
{
  "version": 1,
  "pid": 48912,
  "endpoint": "/Users/alice/.arbiter/run/arbiter-48912.sock",
  "auth_token": "3a91e5b2-4e11-4091-a8d0-059f02a29d7a",
  "updated_at_unix": 1796570150
}
```

2. **`IpcServer` 生命周期、Windows 目录初始化与 PID 护栏（`crates/arbiter-swarm/src/ipc_server.rs`）**：
   - 在 `IpcServer::start(arbiter_home, hub)` 平台分支前**统一创建运行目录** `let run_dir = arbiter_home.join("run"); fs::create_dir_all(&run_dir)?;`（修复原 `ipc_server.rs:77` Windows 未创建 `run` 目录即返回的问题）。
   - Unix 下若 `run_dir.join(format!("arbiter-{}.sock", pid))` UTF-8 字节长度 `> 96`，同样按 FNV-1a 64-bit 对规范化 `arbiter_home` 生成 `/tmp/arbiter-ipc-<hash>-<pid>.sock` 规避 `104B SUN_LEN` 限制。
   - 绑定监听后立即构造 `ActiveIpcRecord`，通过 `arbiter_workspace::atomic_write_bytes(&run_dir.join("ipc-active.json"), &bytes, true)` 原子写盘（Unix `0o600` + Windows 并发读锁短退避重试）。
   - `IpcServer::drop` 仅删除自身的 `sock_path`，在清理 `ipc-active.json` 前**必须先读取文件内容校验 `record.pid == std::process::id()`**；若新 GUI 已覆盖写入更大的新 PID，旧 GUI 绝对不能删除新 `ipc-active.json`。

3. **`IpcResponse.error_code` 与 `send_ipc_request_with_discovery` 精确重试契约（`protocol.rs`、`ipc_server.rs`、`arbiter-ctl`）**：
   - 在 `crates/arbiter-swarm/src/protocol.rs` 的 `IpcResponse` 新增向后兼容字段 `#[serde(default, skip_serializing_if = "Option::is_none")] pub error_code: Option<String>`，定义常量 `pub const IPC_ERR_AUTH_INVALID: &str = "auth_invalid";` 及构造器 `IpcResponse::err_code(code, msg)`；`SwarmHub::handle_ipc`（`hub.rs:2174`）鉴权失败时返回 `IpcResponse::err_code(IPC_ERR_AUTH_INVALID, "IPC 鉴权令牌无效")`。
   - 在 `crates/arbiter-swarm/src/ipc_server.rs` 新增公共客户端函数 `send_ipc_request_with_discovery(arbiter_home: &Path, fallback_endpoint: Option<&str>, fallback_token: Option<&str>, build_envelope: impl Fn(String) -> IpcRequestEnvelope, max_wait: Duration) -> Result<IpcResponse>`：
     - 单次连接与读写超时固定 `2s`（`set_read_timeout`/`set_write_timeout`），避免僵尸 Socket 无限挂起；
     - 每次尝试动态读取 `arbiter_home/run/ipc-active.json`（优先使用其 `endpoint` + `auth_token`）；若文件不存在或连接当前端点失败且环境变量 `ARBITER_IPC_ENDPOINT` 不同，则尝试环境变量回退；
     - **传输层瞬断重试边界**：仅对传输层瞬断错误（`ConnectionRefused`、`NotFound`、`ConnectionReset`、`BrokenPipe`、`UnexpectedEof`、`TimedOut`、`WouldBlock`）按 `100ms → 200ms → 400ms → 800ms → 1000ms` 退避序列在 `max_wait` 预算内重试；
     - **鉴权失败精确刷新重试 1 次契约**：定义判定 `is_auth_invalid(&resp)` 为 `resp.error_code.as_deref() == Some(IPC_ERR_AUTH_INVALID) || (!resp.ok && resp.message.contains("鉴权令牌无效"))`（兼容跨版本升级窗口期）。维护 `auth_refreshed: bool = false`：当 `!resp.ok && !auth_refreshed && is_auth_invalid(&resp)` 时，重新读取 `arbiter_home/run/ipc-active.json`；仅当读取成功且 `(fresh.endpoint != used_endpoint || fresh.auth_token != used_token)` 时置 `auth_refreshed = true` 并用新端点/新令牌精确重试 **1 次**；其余任何服务端业务错误（`IpcResponse { ok: false, .. }`）或令牌未变化/已刷新过一次的情况，**立即返回该 `IpcResponse` 绝不重试**；
   - `crates/arbiter-ctl/src/main.rs`：
     - 统一先解析 `arbiter_home = arbiter_workspace::arbiter_home()`（遵循 `ARBITER_HOME` 环境变量覆盖）；
     - 普通命令（`L31-L79`）改调 `send_ipc_request_with_discovery`（`max_wait = 5000ms`），即使环境变量 `ARBITER_IPC_ENDPOINT` 为空（但 `ARBITER_WORKSPACE_ID` 存在且 `ipc-active.json` 有效）也能正常发现；
     - `send_hook_state`（`L1064-L1085`）同步改调 `send_ipc_request_with_discovery`（`max_wait = 3000ms`），确保重启空窗期 CLI `stop`/`notification` Hook 状态不丢失。

---

### 4.6 GUI 退出状态机、未保存 Bug 修复与 Windows 更新重连闭环

1. **统一退出意图、幂等守卫与取消清理（`crates/arbiter-app/src/state.rs`、`modals.rs`、`main.rs`）**：
   - 新增状态枚举替换零散的 `pending_force_close`/`force_quit_confirmed`：
     ```rust
     pub enum PendingExitIntent {
         ManualQuit,
         UpdateRelaunch { target_app: PathBuf },
     }
     pub enum ExitTerminalPolicy {
         KeepAliveDetach,
         KillAll,
     }
     ```
   - `ArbiterApp` 新增字段：
     - `pending_exit_intent: Option<PendingExitIntent>`
     - `confirmed_exit_policy: Option<ExitTerminalPolicy>`
     - `unsaved_exit_resolved: bool`（用户在未保存弹窗点击「保存全部并继续」或「不保存直接继续」后置 `true`，彻底消除「不保存直接继续 → 进入 `busy_exit_modal` → 确认再回到 `continue_pending_exit` → 因文件仍未保存死循环弹回未保存框」）
     - `exit_finalized: bool`（幂等放行守卫：所有收尾工作完成后在 `cx.quit()` 前置 `true`；`handle_window_should_close` 首行判断 `if self.exit_finalized { return true; }`，防止 `cx.quit()` 触发 `on_window_should_close(main.rs:1759)` 重入后将 `UpdateRelaunch`/`KeepAliveDetach` 误重置为 `ManualQuit` 并误杀保活终端或拦截退出）
     - `show_busy_exit_modal: bool`
   - **显式 `cancel_pending_exit(&mut self)` 与 4 处取消入口**：
     - `cancel_pending_exit` 统一重置 `pending_exit_intent = None`、`confirmed_exit_policy = None`、`unsaved_exit_resolved = false`、`show_unsaved_exit_modal = false`、`show_busy_exit_modal = false`。
     - `close_all_modals()` 自身不清理退出意图（供 `continue_pending_exit` 弹窗前清理无关弹窗使用），因此以下 **4 处取消路径必须显式调用 `cancel_pending_exit()`**：
       1. `render_unsaved_exit_modal` 的「取消」按钮与保存失败分支；
       2. `render_busy_exit_modal` 的「取消」按钮；
       3. `modals.rs:235` 模态遮罩左键点击（`this.close_all_modals(); this.cancel_pending_exit();`）；
       4. `main.rs:1061` 全局 `Esc` 键处理（`this.close_all_modals(); this.cancel_pending_exit();`）。
   - **退出前合并租约清理（`state.rs:3856`）**：抽取 `cleanup_active_merge_lease(&self)`，确保 `UpdateRelaunch`、`ManualQuit + KeepAliveDetach`、`ManualQuit + KillAll`（含全空闲直退）全部在退出收尾阶段调用 `cleanup_merge_lease(lease)`。
   - **唯一锁定的 `UpdateRelaunch` 与未保存确认闭环**：
     - `relaunch_updated_app_action` 置 `self.pending_exit_intent = Some(PendingExitIntent::UpdateRelaunch { target_app })`、`self.unsaved_exit_resolved = false` 并调用 `self.continue_pending_exit(cx)`。
     - `continue_pending_exit(cx)` 首先检查 `!self.unsaved_exit_resolved && !self.collect_all_unsaved_files(cx).is_empty()`：若命中则 `close_all_modals()` 并打开 `show_unsaved_exit_modal = true` 返回；
     - `render_unsaved_exit_modal` 根据 `pending_exit_intent` 是否为 `UpdateRelaunch` 动态切换按钮文案（「保存全部并重启更新」/「不保存直接重启更新」vs「保存全部并退出」/「不保存直接退出」），并在存在活跃终端时准确提示「重启后后台无损保活」或「下一步将确认终端处理方式」。用户确认后置 `self.unsaved_exit_resolved = true`、`self.show_unsaved_exit_modal = false` 并回调 `this.continue_pending_exit(cx)`（彻底修复原逻辑直接 `shutdown_all` + `cx.quit()` 丢失重启的存量 Bug）。
     - 通过未保存检查进入 `UpdateRelaunch` 分支时，**唯一锁定以下 4 步不可颠倒顺序**：
       1. 预校验 `target_app` 路径存在与合法性（失败则 `cancel_pending_exit()` + 错误 Toast）；
       2. 执行 `cleanup_active_merge_lease()` + `hub.detach_all()`；
       3. 调用 `relaunch_app(&target_app)`（若失败则弹出错误 Toast、`cancel_pending_exit()` 并调用 `hub.recover_after_failed_detach()` 重新附着恢复本地界面，保持应用不退出）；
       4. 执行 `lsp.shutdown_all_detached()` + `self.exit_finalized = true` + `cx.quit()`。
   - **手动退出活跃任务二选一弹窗 `render_busy_exit_modal`**：
     - 当 `PendingExitIntent::ManualQuit` 通过未保存检查后，调用 `self.hub.busy_terminals_summary()` 汇总全部工作区的 `Busy`/`WaitingApproval` 终端（含工作区名、终端标题、`@agent_name`、当前状态）。
     - 若汇总为空（全空闲或已退出）：`cleanup_active_merge_lease()` → `kill_all()` → `lsp.shutdown_all_detached()` → `exit_finalized = true` → `cx.quit()`（Host 归零后自动退出）。
     - 若汇总非空且 `confirmed_exit_policy.is_none()`：弹出 `render_busy_exit_modal`，清晰列出全部活跃任务，并提供 3 个操作：
       - 「取消」（调用 `cancel_pending_exit()`）；
       - 「终止全部终端并退出」（设 `KillAll` → `cleanup_active_merge_lease()` → `kill_all()` → `lsp.shutdown_all_detached()` → `exit_finalized = true` → `cx.quit()`）；
       - 「后台保活（下次打开续接）」（设 `KeepAliveDetach` → `cleanup_active_merge_lease()` → `detach_all()` → `lsp.shutdown_all_detached()` → `exit_finalized = true` → `cx.quit()`；若当前处于 `TerminalBackend::Local` 降级模式，则禁用该按钮并提示原因）。
   - **全局 `Esc` 链与遮罩同步（`crates/arbiter-app/src/main.rs`、`modals.rs`）**：将 `show_busy_exit_modal` 纳入 `main.rs` 模态阻塞判断、`Esc` 按键链与 `modals.rs` 渲染入口。

2. **Windows 更新安装、NSIS `/D=` 规范与异步容错回退脚本（`crates/arbiter-app/src/updater.rs`）**：
   - `download_and_install_release`：
     - Windows 上针对 `-setup.exe`（NSIS 安装包）与 `.zip`（便携包）不再仅返回 `(pkg_path, false)` 让用户手动打开目录，而是提取当前安装目录 `current_install_dir`（经 `strip_windows_verbatim_prefix` 归一化）并返回 `(pkg_path, true)`，使顶栏与更新弹窗统一展示「重启更新 / 立即重启」一键入口。
   - `relaunch_app(app_or_pkg: &Path)`：
     - **macOS**：沿用 `open -n`，配合已就绪的 `detach_all()` 保证旧进程退出与新进程唤醒平稳衔接；
     - **Windows**：以 `CREATE_NO_WINDOW` 拉起分离 PowerShell/批处理更新脚本（传入当前 GUI PID、下载包路径、当前 `Arbiter.exe` 安装目录、日志路径 `<arbiter_home>/updates/relaunch.log`），严格遵守以下边界：
       1. **循环等待旧 `Arbiter.exe` PID 退出（`30s` 超时）**：每 `200ms` 检测一次，最多 150 次；
       2. **覆写安装（`5` 次短重试，`500ms` 间隔）+ 日志记录**：
          - 若包为 `-setup.exe`：传参严格使用 `/S /D=<install_dir>`——**`/D=` 必须为最后一个参数，`<install_dir>` 严禁加双引号（即使含空格）且必须去除尾部反斜杠 `\`**，并校验退出码 `== 0`；
          - 若包为 `.zip`：先 `Expand-Archive -Force` 解压到临时 staging 目录，校验包含 `Arbiter.exe` 后再覆盖 `<install_dir>`（防止直接解压半途失败损坏现有目录）；
       3. **拉起新版或失败回退**：安装成功则拉起 `<install_dir>\Arbiter.exe`；若等待 PID 超时或 5 次重试后仍安装失败，将详细错误写入 `relaunch.log` 并**回退拉起原 `<install_dir>\Arbiter.exe`**（确保用户桌面不会静默消失而让 Host 孤立驻留后台）；
       4. 由于正在托管终端的 `arbiter-pty-host-v*.exe` 运行于 `~/.arbiter/runtime/` 而非 `<install_dir>`，**完全不存在 Windows 文件锁冲突**，安装目录内的 `Arbiter.exe`、`arbiter-ctl.exe` 与 `arbiter-pty-host.exe` 可无障碍覆写。

---

### 4.7 打包分发、CI/Release 流水线与 `--self-check` 契约

1. **`scripts/package-app.sh`**：
   - `macos-*`：`cp "${BIN_DIR}/arbiter-pty-host" "${CONTENTS}/MacOS/arbiter-pty-host"` 并 `chmod +x`（`codesign --deep` 自动覆盖签名）。
   - `linux-x86_64`：`.deb` 复制到 `${DEB_ROOT}/usr/bin/arbiter-pty-host`，`.tar.gz` 复制到 `${TAR_STAGE}/arbiter-pty-host`。
   - `windows-x86_64`：`cp "${BIN_DIR}/arbiter-pty-host.exe" "${WIN_STAGE}/arbiter-pty-host.exe"`；纳入 `7z`/`zip`/Python 压缩包清单；NSIS `Section "Arbiter"` 增加 `File "win\\arbiter-pty-host.exe"`，`Section "Uninstall"` 增加 `Delete "$INSTDIR\\arbiter-pty-host.exe"`。
2. **`.github/workflows/ci.yml` 与 `release.yml`**：
   - 保持 `cargo build --workspace --locked` 全仓构建，在校验步骤增加 `./target/.../arbiter-pty-host[.exe] --version`。
3. **`crates/arbiter-app/src/self_check.rs`**：
   - `self_check.rs:182-207` 及新增自检子进程调用全部显式追加 `.env("ARBITER_HOME", &home)`，确保不设外层环境变量运行 `./target/debug/arbiter --self-check .` 时 `arbiter-ctl` 与 `arbiter-pty-host` 严格隔离在临时自检目录，绝不误连本机真实桌面 `~/.arbiter/run/ipc-active.json`。
   - `SelfCheckReport` 新增可选校验字段验证 `ipc-active.json` 是否生成、不注入 `ARBITER_IPC_ENDPOINT`（仅注入 `ARBITER_HOME` 与 `ARBITER_WORKSPACE_ID`）下 `arbiter-ctl` 通过 `ipc-active.json` 动态发现成功执行、以及 `arbiter-pty-host` 端到端闭环（`sync_pty_host_binary` → 拉起 Host → `CreateTerminal` → 输出写入 → `Detach` → 新客户端 `Attach` 回放内容校验 → `KillAll` + `ShutdownIfEmpty` 确认 Host 自动退出清理端点）。

---

### 4.8 数据库 DDL / 缓存 / 消息队列契约
无（本需求不涉及数据库、外部缓存或 MQ 变更）。

---

## 5. 边界条件与风险降级

### 5.1 空值 / 0 值 / 极端输入处理
1. **尺寸钳位**：`AttachBegin` 或 `CreateTerminal`/`Resize` 传入 `cols < 20` 或 `rows < 6` 时，Host 与客户端统一钳位至 `cols.max(20), rows.max(6)`，防止 `alacritty_terminal` 或 ConPTY 崩溃。
2. **坏 JSON / 空文件容错**：`pty-host-v{proto}.json`、`ipc-active.json`、`inboxes.json` 解析失败或内容为空时，不崩溃应用，分别走重新拉起 Host、回退环境变量、初始化空队列兜底。
3. **超大控制/数据帧保护**：帧头 `payload_len > 4 * 1024 * 1024` 直接拒绝并断开对应连接，防止异常进程向 Socket 注入巨型长度字段导致 OOM。
4. **0 字节回放与纯保留态终端**：终端刚启动尚无输出即触发重启，Host 允许发送 0 个 `0x03 ReplayData` 分片直接发 `AttachReady`；若终端在 GUI 重启空窗期已退出，60s 保留期内仍允许 `Attach` 回放最后画面并标为 `Exited`。

### 5.2 并发与竞态保护
1. **双 GUI / 快速重启并发拉起 Host**：进程内 `Mutex` + Host 启动建连探测双保险，先读 `pty-host-v{proto}.json` 探测 `Hello`，健康则直接复用并由后启动进程退出 0；陈旧 `.sock`/`.json` 仅在探测不可达时清理。
2. **旧 GUI `Drop` 与新 GUI 覆盖写文件竞态**：`IpcServer::drop` 与 Host 退出清理前必须校验目标 JSON 内的 `pid == std::process::id()`，彻底杜绝旧进程退出时误删新进程刚写入的 `ipc-active.json` 或 `pty-host-v{proto}.json`。
3. **`Attach` 并发实时输出一致性**：单活跃附着抢占 + 持锁序列快照 + 并发暂存队列排空，保证历史 `0x03` 与实时 `0x02` 无交错、无丢失、无重复。
4. **Windows 更新安装防自锁与旧副本回收**：`arbiter-pty-host` 运行副本隔离在 `~/.arbiter/runtime/`，与安装目录完全解耦；旧副本回收遇文件占用静默跳过，由下次启动兜底清理。

### 5.3 异常与平滑降级
1. **Host 二进制缺失 / 启动失败 / 运行中崩溃**：
   - 若构建/运行环境缺少 `arbiter-pty-host` 或启动握手失败，`SwarmHub` 自动回退 `TerminalBackend::Local` 直连 `portable-pty`（仅保活选项在 `render_busy_exit_modal` 中置灰提示不可用），保证核心终端与协同能力完全可用。
   - 运行中若 Host 异常崩溃导致连接断开，已托管终端平滑标记为 `Exited` 并给出提示，用户可直接点击「重新连接」沿用 `--resume` 恢复上下文。
2. **回放磁盘写入失败**：`ReplayRingBuffer` 写盘失败时自动降级纯内存 `512 KiB` 热环，PTY 读取线程不中断。
3. **重启更新失败回滚**：`UpdateRelaunch` 严格执行「预校验 `target_app` → `cleanup_active_merge_lease()` + `hub.detach_all()` → `relaunch_app(&target_app)` → `lsp.shutdown_all_detached()` + `exit_finalized = true` + `cx.quit()`」。若预校验失败，直接报错并 `cancel_pending_exit()`，零副作用；若 `relaunch_app` 失败，立即弹出错误 Toast、`cancel_pending_exit()` 并调用 `hub.recover_after_failed_detach()` 恢复后台巡检与全部 Hosted 终端本地附着，保持窗口打开；Windows 异步更新脚本若遇 30s 超时或 5 次重试安装失败，写入 `relaunch.log` 并回退拉起原 `<install_dir>\Arbiter.exe`。

### 5.4 存量兼容与回滚策略
1. **存量平滑升级**：旧版 `~/.arbiter/workspaces/<id>/terminals.json` 不含 `host_terminal_id`、无 `inboxes.json`、无 `pty-host-v1.json` 时全部零报错加载；新旧字段均采用 `#[serde(default)]`。
2. **防降级护栏兼容**：`arbiter-pty-host` 二进制自身不直接读写 `last_run.json`（由 `arbiter` 与 `arbiter-ctl` 统一执行 `enforce_startup_version_guard`），避免双版本 Host 共存期触发误拦截。
3. **可回滚设计**：由于 `TerminalBackend::Local` 完整保留且 `terminals.json` 向后兼容，若需临时退回直连模式，仅需不分发或屏蔽 `arbiter-pty-host` 即可零数据损失自动降级。
