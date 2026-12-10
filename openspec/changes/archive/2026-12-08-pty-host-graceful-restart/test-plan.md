# 自测与验证计划 · pty-host-graceful-restart

## 1. 自动化编译与命令行自检矩阵

所有改动完成后，在仓库根目录执行以下编译、静态校验与无窗口端到端自检命令（编译默认跳过测试，严禁新增或执行单元测试）：

```bash
# 1. 验证 arbiter-pty-host 零重依赖边界与全工作区无测试编译
cargo tree -p arbiter-pty-host
cargo build --workspace --locked

# 2. 静态规范检查（无测试）
cargo clippy --workspace --no-deps

# 3. 验证打包脚本语法与独立二进制冒烟
bash -n scripts/package-app.sh
./target/debug/arbiter-pty-host --version
./target/debug/arbiter-ctl --help

# 4. 不预设 ARBITER_HOME 执行无窗口端到端自检（验证隔离透传、macOS 超长路径 UDS /tmp 回退、ipc-active.json 发现与 Host 闭环）
env -u ARBITER_HOME ./target/debug/arbiter --self-check .

# 5. 指定自定义 ARBITER_HOME 复测端到端自检（验证自定义目录透传与退出清理）
ARBITER_HOME=/tmp/arbiter-self-check-pty-host ./target/debug/arbiter --self-check .
```

---

## 2. 主流程测试用例

| 用例编号 | 场景名称 | 前置条件 | 操作步骤 | 预期结果 |
| :--- | :--- | :--- | :--- | :--- |
| TC-01 | 更新并重启全终端无损保活（macOS / Windows） | 打开两个工作区 A/B，工作区 A 存在正在输出的长任务终端与交互式 `vim`，工作区 B 存在运行中的 CLI 且另有未切入的历史 `--resume` 条目 | 点击更新弹窗「立即重启」（无未保存文件） | GUI 按「预校验 → `cleanup_active_merge_lease` + `detach_all()` → `relaunch_app()` → `lsp.shutdown_all_detached` + `exit_finalized=true` + `cx.quit()`」顺序执行；`arbiter-pty-host` 及全部子进程保持存活；新版启动后无损续接全部存活终端且未丢失后台工作区 B 历史条目 |
| TC-02 | 更新重启存在未保存文件与不保存再进二选一弹窗无死循环（存量 Bug 修复） | 编辑器存在未保存修改的文件，且终端正在运行任务；另测合并解决器存在活跃租约 | （a）点击「立即重启」分别验证「保存全部并重启更新」与「不保存直接重启更新」；（b）手动退出先在未保存弹窗点「不保存直接退出」，再在 `busy_exit_modal` 点「后台保活（下次打开续接）」 | （a）确认后置 `unsaved_exit_resolved=true` 并继续完成重启保活与合并租约清理；（b）不会死循环弹回未保存弹窗，`exit_finalized=true` 放行 `on_window_should_close` 重入不误杀保活终端 |
| TC-03 | 手动退出存在活跃任务（含运行中 Shell）：选择「后台保活」 | 工作区存在正在执行长命令（如 `sleep 60`，输出静默 >= 3.5s 但有子进程）的 `shell` 与 `Busy`/`WaitingApproval` Agent 终端，且先通过重启 `attach` 恢复过 | 点击窗口关闭按钮或按 `⌘Q` | 存活 `shell` 因初始保持 `Busy` 且巡检检测到子进程未误判 `Idle`；弹出 `render_busy_exit_modal` 列出全部活跃任务；点击「后台保活（下次打开续接）」后 `exit_finalized=true` 退出、`Drop for SwarmHub` 跳过 `kill_all()` |
| TC-04 | 手动退出存在活跃任务：选择「终止全部终端并退出」与取消/Esc/遮罩清理 | 存在处于 `Busy` 状态的终端；待测试取消与确认两条路径 | （a）关闭弹窗后按 `Esc` 或点击遮罩或点「取消」，再重新触发关闭；（b）在弹窗中选择「终止全部终端并退出」 | （a）显式 `cancel_pending_exit()` 清空意图，下次重新完整走未保存/活跃检查；（b）清理合并租约并执行 `kill_all()` + `ShutdownIfEmpty`，`arbiter-pty-host` 立即退出无残留 |
| TC-05 | 无活跃任务手动退出零残留 | 全部工作区终端均处于 `Idle` 或 `Exited` 状态 | 点击窗口关闭按钮 | 不弹出保活确认框，清理合并租约并直接执行 `kill_all()` 与 `ShutdownIfEmpty`，`arbiter-pty-host` 自动退出并清理 `pty-host-v1.json`/`.sock` |
| TC-06 | 重启空窗期 `arbiter-ctl`（含启动就绪屏障与 `auth_invalid` 刷新重试）与 `inboxes.json` 全路径闭环 | 工作区存在经 `handle_ipc(Send/Broadcast)` 入队的待投递 `inboxes` 队列消息或经人工派单重置熔断后的状态，旧终端处于 GUI 重启 1~3s 空窗期或持旧环境变量 Token 命中新版 GUI `auth_invalid` | 模拟旧 GUI 退出 → 旧终端高频重试 `arbiter-ctl send` / `broadcast` / `peers` / `hook agy-stop` → 新 GUI 先完成 Host 全量 `Attach` 与 `inboxes.json` 恢复再启动 `IpcServer` 写入 `ipc-active.json` | 新 GUI 暴露 `ipc-active.json` 时 `hub.workspaces` 已全部就绪，`arbiter-ctl` 重试或刷新令牌 1 次后立即命中在线终端成功送达（绝不因工作区空返回「目标工作区无在线终端」或静默丢弃 Hook，非鉴权业务错误绝不重试）；`inboxes.json` 与跳数状态全路径可靠恢复调度 |

---

## 3. 异常边界、降级与双代共存用例

| 用例编号 | 场景名称 | 触发方式 | 预期结果 |
| :--- | :--- | :--- | :--- |
| TC-07 | Host 缺失/启动失败与 `relaunch_app` 失败回退恢复 | （a）删除同目录 `arbiter-pty-host` 后启动并新建终端；（b）模拟更新重启 `relaunch_app` 返回错误 | （a）自动降级 `TerminalBackend::Local`，`busy_exit_modal` 禁用保活按钮并提示；（b）`UpdateRelaunch` 失败时弹出错误 Toast、`cancel_pending_exit()` 并调用 `recover_after_failed_detach()` 重新附着恢复本地显示 |
| TC-08 | 回放阶段静默隔离副作用（`PtyWrite`/`ColorRequest`/`OSC 52`）与 `cwd` 重建 | 向托管终端写入包含 `OSC 10/11` 查询、`DA` 设备查询、`OSC 52` 剪贴板设置与 `OSC Title` 的字节流，随后 `detach` 并重新 `attach` | 回放阶段 `replaying == true` 完全不向远端写回查询响应、不覆写系统剪贴板，但恢复 `OSC Title` 与 `ManagedTerminal.cwd`（供会话探针正常扫描） |
| TC-09 | 有界 4 MiB 落盘轮转、截断边界、64 KiB 大粘贴分片与慢客户端 4 MiB 暂存保护 | （a）高速输出 >10 MiB 含中文与 SGR 后重启 `attach`，另测只读 `scrollback` 目录；（b）向托管终端粘贴 >5 MiB 文本；（c）构造阻塞读取 `0x03` 的慢客户端触发并发输出 >4 MiB | （a）磁盘封顶 4 MiB、截断边界无乱码、只读降级 512 KiB 热环；（b）客户端自动按 `<= 64 KiB` 分片发送 `0x02` 不断连；（c）慢客户端暂存超 `4 MiB` 时 Host 立即断开该慢连接且不阻塞 PTY |
| TC-10 | 重启空窗期内终端自然退出（60s 保留窗）与 `UpdateMeta` 元数据保真 | 终端重命名标题、绑定 `session_id`、消费 `first_message_sent` 后进入重启；另测空窗期内自然退出终端 | `UpdateMeta` 已同步全部元数据，重启附着后标题/`session_id`/`first_message_sent` 无漂移且不重复注入首次提示词；空窗期自然退出终端在 60s 内回放末屏并置 `Exited` |
| TC-11 | 运行中 Host 意外崩溃断连 | GUI 正常附着托管终端期间强制 `kill -9` `arbiter-pty-host` 进程 | 本地读线程捕获断开后平滑将托管终端标为 `Exited` 并提示状态，不崩溃 GUI，点击「重新连接」可沿用 `--resume` 恢复 |
| TC-12 | 协议不兼容升级双代共存与自动回收 | 模拟 `p1` Host 正在托管旧终端，使用 `p2` 协议版客户端启动并新建终端 | `p2` 启动 `pty-host-v2.json` 独立运行新终端，`p1` 继续托管老终端互不干扰；老终端退出并超保留窗后 `p1` Host 自动退出并清理 `pty-host-v1.*` |
| TC-13 | Windows 版本化副本无锁更新、NSIS `/D=` 合规、失败回退与旧副本 GC | 在 Windows 验证含空格路径安装目录下的 `-setup.exe` 与 `.zip` 更新重启（含常规与 `-<pid>.exe` 副本、`executable_path` GC 避让及模拟覆写失败） | NSIS 参数严格为 `/S /D=<install_dir>`（无引号无尾斜杠）；脚本记录 `relaunch.log` 并在 30s 等待与 5 次重试后拉起新版（或失败回退拉起原 `Arbiter.exe`）；旧副本 GC 按 `executable_path` 精确避让存活 Host |

---

## 4. 并发、幂等性与平台边界用例

| 用例编号 | 场景名称 | 触发方式 | 预期结果 |
| :--- | :--- | :--- | :--- |
| TC-14 | 双进程并发拉起 Host 单实例收敛与 macOS `>96B` UDS 回退 | 清理 `pty-host-v1.*` 后并发拉起两个 Host 进程；另用长度 >110 字节的 `ARBITER_HOME` 路径启动 Host 与 `IpcServer` | 仅单实例绑定成功并退出码 0 收敛；超过 96B 时 UDS 自动绑定 `/tmp/arbiter-pty-host-<hash>-v1.sock` 与 `/tmp/arbiter-ipc-<hash>-<pid>.sock` 并写回 JSON `endpoint`，规避 `104B SUN_LEN` 限制 |
| TC-15 | 合并落盘保活防抹除、移除 `select_workspace` 外层短路与焦点保留 | 工作区 B 有终端 1（存活）与终端 2（历史 `--resume`，设 `is_active = true`），另有含空 `terminals.json` 的工作区 C；重启后先执行 `attach_all_live_host_terminals()` 与后台巡检写盘，再切换进入工作区 B 与 C | 先观察工作区 B 后台写入后磁盘，再在 UI 切换进入工作区 B 与工作区 C | 切入前后台巡检与 `detach_all` 合并写盘完整保留终端 2 存量记录；切入工作区 B 时不被 `select_workspace` 外层 `is_empty()` 短路，正常跳过已附着终端 1（不双开）、恢复历史 `--resume` 终端 2 且准确保留 `is_active` 焦点选择；空工作区 C 首次切入后亦正确置位 `mark_workspace_restored` |
| TC-16 | 新旧 GUI 交替写/删文件的 PID 护栏与 Windows 并发读锁重试 | 新 GUI 写入新 PID 的 `ipc-active.json` 后旧 GUI 执行 `IpcServer::drop`；Windows 下模拟并发读取 `ipc-active.json`/`pty-host-v1.json` 期间高频写入 | 旧 GUI 校验 `stored.pid != current_pid` 跳过删除；`atomic_write_bytes` 在 Windows 共享读锁冲突下通过短退避重试无报错落盘 |
| TC-17 | 启动不盲发 Resize 与 `TerminalView::new` 真实尺寸触发重绘 | Host 中托管终端尺寸为 `95x28`，新 GUI 窗口打开后目标终端容器恰好测得 `120x36` | 启动附着期间不下发硬编码 Resize（后台工作区不破坏排版）；打开目标工作区创建 `TerminalView` 时 `last_pty_size` 初始化为 `(95, 28)`，首次 `prepaint` 检测到 `(120, 36)` 立即触发 `Resize` 同步 `layout_epoch` |
| TC-22 | Host 60s 保留窗关闭/重连替换与孤儿残留防幽灵复活及主键冲突 | 终端 `@agy-1` 退出进入 Host 60s `HostExitedRetained`（`alive = false`）保留窗 | （a）点击卡片 × 关闭 `@agy-1` 后 60s 内更新重启；（b）点击「重新连接」生成新 UUID 替换 `@agy-1` 后 60s 内重启；（c）构造未命中 `terminals.json` 的 `alive = false` 残留槽位后重启 | （a）`ManagedTerminal::kill()` 无视本地 `alive` 无条件向 Host 发 `KillTerminal` 销毁槽位，重启后不幽灵复活；（b）`spawn_terminal_inner` 替换前先对旧引用调 `kill()`，重启后仅存新 `@agy-1` 无同名主键冲突；（c）`attach_all_live_host_terminals()` 对未命中 `terminals.json` 且 `alive = false` 的残留记录直接发 `KillTerminal` 回收 |
| TC-23 | 跨工作区迁移 `workspace_id`/`inboxes.json` 同步、自动标题保真与视图重绑 Resize | 工作区 A 存在运行中带自动中文标题与排队 `inboxes` 消息的终端，且另测 `recover_after_failed_detach` 或重连替换现有 `TerminalView` | 将终端经 `move_terminal_to_workspace` 迁入工作区 B 后立即执行保活重启；另触发一次 `ensure_terminal_view` 替换新 `Arc<ManagedTerminal>` | `move_terminal_to_workspace` 同步调用 `set_workspace_id(B)` 触发 `UpdateMeta` 并双侧刷盘 `terminals.json` 与 `inboxes.json`，重启后终端与信箱完整留在工作区 B 且自动中文标题未漂移、工作区 A 不回退不双开；`ensure_terminal_view` 重绑重置 `last_pty_size`/`last_layout_epoch` 后下一帧自动向 Host 补发 `ResizeTerminal` |

---

## 5. 存量规范回归矩阵

| 用例编号 | 关联存量规范 | 回归验证点 | 验证方法与预期 |
| :--- | :--- | :--- | :--- |
| TC-18 | `terminal-interaction-and-emulation` | 30,000 行 scrollback、`evicted_lines` 零漂移、`layout_epoch` 重算、OSC 52 活跃工作区隔离、`detach`/`kill` 写回线程零泄漏 | 编译并运行 `arbiter` 实机验证：切换至后台工作区再切回确认陈旧剪贴板排空，重连后调整窗口宽高等触发 `layout_epoch` 递增且选区/搜索无错位，`detach` 后原写回线程退出不泄漏 |
| TC-19 | `workspace-session-ui-simplification` | `created_at_unix` 稳定排序与不含 `host_terminal_id` 的存量 `terminals.json` 兼容 | 加载无 `host_terminal_id` 与无 `inboxes.json` 的旧版工作区目录，零报错启动并维持会话列表原创建时间倒序 |
| TC-20 | `agent-collab-transparency-and-naming` + 启动版本护栏 | 续接终端 `phase_tag`/`model`/`display_title`/`PendingMessage` 可读快照与 `enforce_startup_version_guard`（`last_run.json`） | 重启续接后 `arbiter-ctl peers` 与 `spec status` 完整返回 `phase_tag`/`model`/`display_title`，`inboxes` 出队注入头格式完整；`arbiter-pty-host` 不触发 `last_run.json` 跨版本误拦截 |
| TC-21 | 自检隔离与 Windows 目录初始化 | 不预设 `ARBITER_HOME` 执行 `--self-check`；Windows 洁净 `ARBITER_HOME` 首次启动 `IpcServer::start` | `self_check` 无条件透传隔离 `ARBITER_HOME`，不污染真实 `~/.arbiter`；Windows 洁净目录首次启动自动创建 `run/` 并成功生成 `ipc-active.json` |
