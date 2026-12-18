# 持久化 PTY 宿主、终端内核与选区旁聊（`pty-host-and-terminal`） 知识沉淀

| 属性 | 内容 |
|------|------|
| 仓库 | `arbiter` |
| 变更标识 | `pty-host-and-terminal` |
| 来源分支 | `main` |
| 归档分支 | `main` |
| 归档日期 | 2026-12-17 |

## 1. `arbiter-pty-host` 持久化宿主与无损重启

### 1.1 进程隔离与连接协议
- **独立守护进程**（`crates/arbiter-pty-host/src/main.rs`、`protocol.rs`、`client.rs`）：按 `--home <arbiter_home>` 隔离运行，协议版本 `PTY_HOST_PROTOCOL_VERSION = 1`。
  - Unix 监听 `<arbiter_home>/run/pty-host-v1.sock`（`0o600`，路径超过 96 字节时自动回退 `/tmp/arbiter-pty-host-<hash>-v1.sock`）；Windows 监听 `127.0.0.1:0` + 随机 UUID `auth_token`，元数据通过 `atomic_write_bytes` 落盘至 `<arbiter_home>/run/pty-host-v1.json`。
  - 二进制帧按 `0x01` 控制消息、`0x02` PTY 数据（单分片上限 `64 KiB`）、`0x03` 历史回放数据复用同一连接（单帧上限 `4 MiB`）。
- **两层有界滚动回放缓冲 `ReplayRingBuffer`**（`crates/arbiter-pty-host/src/replay.rs`）：
  - 512 KiB 内存热环 + `<arbiter_home>/runtime/scrollback/<terminal_id>.{0,1}.log` 双段 2×2 MiB 轮转落盘；截断边界对齐换行符与 UTF-8 字符边界并前置 `\x1b[0m` 重置样式；落盘失败自动降级纯内存热环。
- **生命周期与降级策略**：
  - 桌面端启动时调用 `sync_pty_host_binary` 同步版本化副本并避让存活实例后清理旧副本；连接不可用时自动降级为 `TerminalBackend::Local`（仅禁用更新保活重启，不影响常规使用）。
  - 桌面端执行 `PendingExitIntent::UpdateRelaunch` 时先调用 `detach_all()` 同步元信息并优雅分离（不杀远端 PTY），新版本启动后 `attach_all_live_host_terminals()` 按尺寸与回放数据无损接回运行中终端；若新版本拉起失败则自动执行 `recover_after_failed_detach()` 恢复连接。
  - PTY 退出后在宿主保留 60 秒供断线重读，全部终端退出归零后空闲 15 秒自动退出。

### 1.2 IPC 动态发现与队列持久化
- `IpcServer::start`（`crates/arbiter-swarm/src/ipc_server.rs`）启动后写入 `<arbiter_home>/run/ipc-active.json`，终端子进程内的 `arbiter-ctl` 优先读取该文件发现最新端点与令牌（优先于启动期静态环境变量），传输瞬断自动指数退避重试，遇 `auth_invalid` 且磁盘端点已更新时自动刷新重试 1 次。
- 待投递给忙碌终端的唤醒消息队列持久化至 `<workspace-id>/inboxes.json`，跨重启保留不丢失。

---

## 2. GPU 原生终端画布（`alacritty_terminal` + `gpui-kit`）

### 2.1 协议与渲染增强
- **底层内核**：`portable-pty 0.9.0` + `alacritty_terminal 0.26.0`（`crates/arbiter-swarm/src/terminal.rs`、`crates/arbiter-app/src/terminal_view.rs`）。
  - 透传像素尺寸（`pixel_width` / `pixel_height`）至 `PtySize`，微批合并与 `DEC 2026` 同步输出防撕裂节流（含 150ms 安全超时），支持 `DEC 1004` 焦点上报与 `RIS`（`\x1bc`）终端重置。
  - 支持 `Kitty Keyboard` Progressive Enhancement 5 位渐进协商编码，以及 `SGR 1006` / `X10` / `1002` / `1003` 鼠标透传（按住 `Shift` 强切本地选区）。
  - 解析 `OSC 7`（动态 `cwd`）、`OSC 8`（超链接）、`OSC 9;4`（窗格与侧栏进度条）、`OSC 9/99/777`（通知事件）、`OSC 10/11/12`（动态主题色响应）与 `OSC 133`（命令块左缘色标及 macOS `⌘↑`/`⌘↓` 跳转）。
- **字体排版与主题**：
  - `prepare_row` 对连续 ASCII 与相邻同样式无组合后缀 CJK/非 ASCII 整段合并整形并按 `col * cell_w` 锚定（零宽组合后缀独立锚定），对 Box-Drawing / Block Elements 执行像素级几何对齐绘制，配合有限行级 `ShapedLine` LRU 缓存控制内存。
  - 支持真彩/256 色、全套 SGR 样式与 `SGR 58` 下划线色（单/双/波浪/点/虚线）、块状/竖线/下划线光标及闪烁开关、WCAG 对比度最低校正。
  - 内置 `system-auto`（跟随系统）与 `arbiter-dark`、`catppuccin-mocha`、`tokyo-night`、`one-dark`、`github-light`、`catppuccin-latte` 6 套终端配色方案。

### 2.2 交互、Shell Integration 与平台兼容
- **Shell Integration**：针对交互式 `zsh` / `bash` / `fish` 实现零配置注入（不修改用户 `~/.zshrc` 等配置文件，不向 AI CLI 注入），为命令块与动态目录提供锚点。
- **高效交互**：支持 `Smart Selection`（`path:line:col` / SHA / UUID / URL 双击识别）、`Option+拖拽` 列选区、选中即复制、智能合并跨行复制、非 Bracketed Paste 多行粘贴防误执行确认、终端内正则/文本搜索、字体动态缩放（`⌘+` / `⌘-` / `⌘0`）、多窗格广播输入、自定义正则 `Triggers` 高亮/通知规则、路径超链接直跳代码视图、原生剪贴板图片粘贴、外部文件拖拽 Shell 转义注入，以及关闭有活跃子进程窗格前二次确认。
- **Windows 兼容**：原生解析 npm / nvm4w `.cmd` shim 直接拉起 `node.exe`。

---

## 3. 选区旁聊（Side Chat / `/btw`）

- **入口与视图**：支持在终端、源码编辑器、Diff 视图选中内容后按 `⇧⌘L`（非 macOS `Ctrl+Shift+L`）或右键打开旁聊抽屉（`crates/arbiter-app/src/side_chat_drawer.rs`、`crates/arbiter-swarm/src/terminal/side_chat.rs`）。
- **双通道分流（原生 `/btw` 优先 + 统一准入无头只读 CLI 兜底）**：
  - 目标终端静态支持原生单帧 `/btw` 时优先直写；原生不支持、无目标终端或写前门禁 0 字节拦截（`DrawerOnly`）且抽屉未关闭时，自动切入隔离无头只读 CLI（仅 `claude` / `codex` / `grok`，需 `enabled == true`、隔离进程 `required_env` 完备、CLI 身份与隔离条件通过）在 60 秒有界超时内作答，不向主终端写入任何字节。
  - 原生投递状态未知标记 `DeliveryUncertain`（含关闭/按 `Esc` 后的迟到回调）：无视关闭态强制锁定并重开抽屉，严禁自动重发也无头兜底。
- **7 重写前门禁与结果裁定**：
  - 按 `builtin_side_chat_profiles` 检查 CLI 版本区间与 `SingleFrameBracketedCr` 能力（已实测启用 `claude >= 2.1.72`、`grok >= 1.0.106`、`qwen >= 0.29.9`、`kimi 1.52.0..<2.0.0`、`hermes >= 1.0.2`；其余标记 `DrawerOnly`，由抽屉内无头只读旁聊兜底）。
  - 直写前校验 `is_bracketed_paste_enabled()`、非 `alt_screen`、单帧净荷 `<= 4096 B`、`Idle` 状态、无输入冷却与 180ms 静止窗口复核，突变立即零写入按 `DrawerOnly` 处理；写出后按专属确认/错误特征观察 2 秒并捕获回答块，状态不明时标记 `DeliveryUncertain` 并严禁自动重发。
- **关闭与 `Esc` 统一取消（代次守卫）**：
  - 关闭按钮与 `Esc` 共用 `close_side_chat` 入口，引入单调递增 `close_generation`（`main.rs` 的 `Esc` 分支不再直接清零 `visible`）：关闭/`Esc` 递增关闭代次并取消在途原生捕获或无头进程组（Unix 强杀 `-pid`）；无头执行期间允许直接提交新问题，递增轮次并取消旧请求后丢弃迟到回调（原生投递/回流在途期间仍禁止重发，并保留未知状态锁）。
  - 迟到 `Confirmed` / `DrawerOnly` / 无头结果仅在 `visible` 且代次未变时才能启动后续或写回，否则丢弃（`DrawerOnly` 迟到严禁启动无头兜底）；`DeliveryUncertain` 例外强制重开抽屉。
- **前置只读预检与回流边界**：
  - 打开抽屉先做只读预检（不写 PTY、不启子进程）并展示当前通道提示：原生预检与投递共用命令、提交模式、CLI 版本区间与回执规则的静态判断，无头候选按目标终端 -> 提交说明 AI 偏好 -> 会话标题 AI 偏好 -> `claude`/`codex`/`grok` 顺位由统一准入筛选（偏好即使自动生成开关关闭仍保留）；原生与合格无头 CLI 均不可用时前置禁用输入框与「提问」按钮。
  - 「回流主会话」仅对存在且非 `shell` 的活跃目标终端显示，`shell` 或无目标终端仅保留「复制结论」。
- **存量配置迁移**：`grok.toml` 旁聊默认配置纳入 `legacy_default_side_chat` 自动迁移白名单并兼容缺失 `ready_patterns` 的旧模板，仅完全匹配历史默认表才迁移，用户定制配置保持不变。
