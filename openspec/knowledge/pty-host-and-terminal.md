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
- **7 重写前门禁与结果裁定**：
  - 按 `builtin_side_chat_profiles` 检查 CLI 版本区间与 `SingleFrameBracketedCr` 能力（已实测启用 `claude >= 2.1.72`、`grok >= 1.0.106`、`qwen >= 0.29.9`、`kimi 1.52.0..<2.0.0`、`hermes >= 1.0.2`；其余保持 `DrawerOnly` 独立抽屉兜底）。
  - 直写前校验 `is_bracketed_paste_enabled()`、非 `alt_screen`、单帧净荷 `<= 4096 B`、`Idle` 状态、无输入冷却与 180ms 静止窗口复核，突变立即零写入回落抽屉；写出后按专属确认/错误特征观察 2 秒并捕获回答块，状态不明时标记 `DeliveryUncertain` 并严禁自动重发。
