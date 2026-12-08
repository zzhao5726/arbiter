# terminal-interaction-and-emulation Specification

## Purpose

修复主终端框选复制无法触发自动滚屏与滚轮被 TUI 拦截的问题，补齐可拖拽滚动条、可点击「回到底部」控件、30,000 行历史缓冲与基于逐事件历史拦截的绝对行号防漂移、终端内搜索、双击选词/三击选逻辑行（含单格选区支持）、右键上下文菜单、统一 `⌘+点击` 文件与双阶段 HTTP/HTTPS URL 链接、字号动态缩放持久化、真·清屏清历史，以及 `PtyWrite`/OSC 10-12/OSC 52 底层协议异步闭环与安全隔离。

## Requirements

### Requirement: 边缘热区自动滚屏与 Capture 阶段框选滚轮接管
终端视图 MUST 记录左键起拖位置，仅在指针进入画布外侧 padding 带（`y <= top + pad_y` 或 `y >= bottom - pad_y`）或已垂直偏离起拖行向边界推进并进入内侧边界带时才触发 `auto_scroll_delta` 渐进加速滚屏（水平框选第 0 行或最底行不得误触发滚屏，且 `alt_screen` 或 `history_size == 0` 时不得空转）；在 `TerminalView` `canvas` paint 阶段 MUST 通过 `window.on_mouse_event::<ScrollEvent>` 在 `DispatchPhase::Capture` 阶段接管框选期间滚轮事件（即便指针拖到侧栏或代码编辑器等可滚动兄弟组件上方），当 `is_selecting == true` 且非 `alt_screen`（或按住 `Shift`）时无视 `mouse_mode` 优先驱动本地 scrollback 并同步更新 `sel_head`，同时保留 `Shift+滚轮` 作为本地强滚动兜底。

#### Scenario: 窗口贴底/全屏拖选与首末行防误触
- **WHEN** 终端窗口底边紧贴屏幕边缘或处于全屏状态，用户分别（a）在第 0 行或最底行水平左键拖选文本，及（b）垂直向顶部/底部外侧 padding 带或越出画布边界拖选
- **THEN** 水平框选首行或最底行不会误触发 50ms 自动滚屏；进入外侧 padding 带或垂直偏离起拖行推进边界带立即按深度渐进滚屏并持续更新 `sel_head`；`alt_screen` 或 `history_size == 0` 时自动滚屏任务立即取消不空转

#### Scenario: mouse_mode 开启且光标拖过可滚动兄弟组件时由 Capture 阶段接管滚轮
- **WHEN** 终端内运行的 CLI TUI 开启了 `mouse_mode`，用户按住左键开始框选并将光标拖出画布悬停在侧栏文件树或代码编辑器上方时滑动滚轮
- **THEN** `DispatchPhase::Capture` 监听器优先拦截该 `ScrollEvent` 并阻止继续向兄弟组件或 PTY 鼠标序列传播，而是驱动终端本地 scrollback 滚屏并更新 `sel_head`

#### Scenario: 非框选态按住 Shift 滚动滚轮强制本地回看历史
- **WHEN** 终端处于 `mouse_mode` 且非框选态，用户按住 `Shift` 滑动滚轮
- **THEN** 终端不向 PTY 发送鼠标滚轮序列，而是执行本地 scrollback 滚屏

### Requirement: Shift+点击跨屏扩选、单格有效选区与复制反馈
终端视图 MUST 支持「左键点击设置锚点 → 松手自由滚屏 → `Shift+左键点击` 扩选至终点」的跨屏选择闭环，并通过 `selection_active` 区分普通单击锚点（不渲染高亮）与单格有效选区（如双击单字符词或三击单字符行）；当用户通过快捷键、Action 或右键菜单复制选中文本成功写入剪贴板时，系统 MUST 给出轻量 Toast 提示反馈。

#### Scenario: 点击起点后滚屏再 Shift+点击完成跨屏选择并复制
- **WHEN** 用户在历史某行左键单击设置起点、滚动屏幕到另一位置后按住 `Shift` 左键点击终点，随后按下 `⌘C`（非 macOS 为 `Ctrl+Shift+C`）
- **THEN** 选区覆盖起点到终点的全部内容，剪贴板写入正确文本并显示轻量复制成功 Toast 提示

### Requirement: 右侧可拖拽滚动条、可点击回到底部控件与防抢焦隔离
在非 `alt_screen` 且 `history_size > 0` 时，终端画布右侧 MUST 预留安全列距并渲染可拖拽滚动条（支持轨道点击定位与滑块跨画布边界持续拖拽），`alt_screen` 下 MUST 隐藏滚动条；当 `display_offset > 0` 时，右上角 MUST 渲染可点击的「↑ 历史 +N 行 · 回到底部 ↓」悬浮按钮（搜索栏打开时自动下移避让），点击后立即滚回最新底部；滚动条交互区、回到底部按钮、悬浮搜索栏容器与右键菜单容器 MUST 在 `on_mouse_down(Left/Right)` 中调用 `cx.stop_propagation()`，防止外层容器（`swarm_view`/`code_view`）将键盘焦点抢回终端。

#### Scenario: 拖拽滚动条滑块与点击右上角回到底部按钮
- **WHEN** 主屏存在 scrollback 历史，用户拖拽右侧滚动条滑块（含拖出画布左右边界）随后点击右上角「↑ 历史 +N 行 · 回到底部 ↓」按钮
- **THEN** 拖拽期间视图平滑定位对应历史行且末尾列字符不被轨道遮挡，点击悬浮按钮后立即滚回 `display_offset == 0` 底部且不向上层容器冒泡点击事件

### Requirement: 增大历史缓冲、逐事件 evicted_lines 追踪与 resize 坐标同步
底层 `ManagedTerminal` 的默认 scrollback 上限 MUST 提升至 `30,000` 行；`feed_bytes` MUST 通过显式单行透传全部 `Term` 方法的 `EvictionTrackingHandler` 包装器在 `!alt_screen` 下逐事件精确累计 `evicted_lines`（切入/退出 `ALT_SCREEN`、`CSI 2 J`/`CSI 3 J`/`CSI K`、混合上下滚及 `RIS` 均不得误暴涨或漏算）；`ManagedTerminal::resize()` MUST 同步更新 `scroll_region`，在纯高度收缩按 `shrink_lines` 累计挤出，并在列宽 `cols` 变更触发折行 reflow 时递增 `layout_epoch` 通知上层清理过期选区并重算搜索命中。

#### Scenario: 30,000 行满缓冲、TUI 切屏、清屏序列与列宽 resize 保持选区与搜索零漂移
- **WHEN** 主屏历史达到 `30,000` 行后依次执行（a）持续高速输出数千行并触发 `CSI 2 J`/`CSI K`/混合上下滚；（b）切入并退出 `vim`（`\x1b[?1049h` / `\x1b[?1049l`）；（c）拖拽调整终端列宽 `cols`
- **THEN** （a）`evicted_lines` 精确递增且选区及起点越顶夹紧不发生错位；（b）切入/退出 `ALT_SCREEN` 绝不错误累加整段主屏历史；（c）列宽变化触发 `layout_epoch` 递增后，视图自动清除过期选区并在搜索栏开启时实时重算命中位置

### Requirement: 终端内搜索栏（延迟初始化、快捷键放行与分层 Esc）与画布命中高亮
终端视图 MUST 以 `Option<Entity<InputState>>` 延迟至 `open_search_bar(window, cx)` 创建并订阅 `InputEvent::Change`/`PressEnter`（保持 `ensure_terminal_view` 与 `TerminalView::new` 签名兼容）；非 macOS 下 `TerminalView::handle_key_down` MUST 在控制字节发送分支前显式放行 `Ctrl+Shift+F`；搜索栏容器及 `TerminalView::handle_key_down` 收到 `Esc` 时 MUST 优先关闭搜索栏（严禁向 PTY 发送 `0x1b`）并将焦点归还终端，同时全局 `Esc` 链层级 MUST 与 `file_find_open` 同级（低于所有顶层模态弹窗、高于 `inline_peek`）；搜索 MUST 支持全量 `30,000` 行 `WRAPLINE` 逻辑行匹配、`Aa`、`.*`、`i / N`、`Enter`/`Shift+Enter` 居中跳转及双色高亮。

#### Scenario: 点击搜索栏输入聚焦、非 macOS 呼出与 Esc 层级闭合
- **WHEN** 用户在聚焦终端后（a）按 `⌘F`（非 macOS 按 `Ctrl+Shift+F`）打开搜索栏并鼠标点击搜索输入框输入跨折行关键字或非法正则 `[abc`；（b）再在上方叠加任意模态弹窗时两次按下 `Esc`
- **THEN** （a）非 macOS `Ctrl+Shift+F` 不被发成 `0x06`，点击搜索框不被外层容器抢回终端焦点，实时显示 `i / N`（非法正则给红字报错）与双色高亮；（b）第 1 次 `Esc` 先关闭顶层模态弹窗，第 2 次 `Esc` 关闭终端搜索栏并将焦点归还 `TerminalView`，全程绝不向 PTY 发送 `0x1b`

### Requirement: 双击单格/选词、三击选行与右键菜单 Esc 拦截
终端视图 MUST 使用 `MouseDownEvent.click_count` 字段与 `selection_active` 状态支持双击选中完整词段（含单字符词）与三击按 `WRAPLINE` 选中完整逻辑行（含单字符行及宽字符占位格）；右键点击画布 MUST 保留选区且菜单容器 MUST 阻止 `on_mouse_down(Left/Right)` 冒泡；右键菜单打开且终端处于聚焦态时按下 `Esc` MUST 处于全局 `Esc` 链顶层浮层位并直接由 `TerminalView::handle_key_down`（或全局链）关闭，严禁向 PTY 发送 `0x1b`。

#### Scenario: 双击单字符词、右键菜单焦点隔离与 Esc 绝不透传 PTY
- **WHEN** 用户双击单字符词 `x` 或三击独立单字符行，随后右键点击画布弹出菜单并直接按下 `Esc`
- **THEN** 单字符词/行均被正常高亮与允许复制；右键打开菜单不清除既有选区，按下 `Esc` 立即关闭菜单且 PTY 进程完全收不到 `0x1b` 字节

### Requirement: 双阶段 URL/路径链接识别与零偏移下划线
终端链接识别 MUST 拆分为双阶段提取并统一按住主修饰键（macOS 为 `⌘`，非 macOS 为 `Ctrl`）才高亮与打开：阶段 1 使用放宽后的 `is_url_token_char`（允许 URL 中的 `(` `)` `[` `]` `,` `;` `'` 等字符）提取并按开闭括号计数平衡与前后包裹符剥离同步推进字符起止索引 `[s..e]`，严格按 `coords[s..e]` 生成高亮下划线与 `http://`/`https://` 浏览器打开目标；阶段 2 对非 URL 文本回退原严格 `is_token_char` 解析本地路径（继续保护 `(src/main.rs)` 不误吞括号）；普通无修饰键左键单击仅聚焦或设置锚点，绝不误开文件或浏览器。

#### Scenario: 含括号/IPv6/包裹符 URL 零偏移高亮且本地路径不误吞括号
- **WHEN** 终端输出 `"https://en.wikipedia.org/wiki/Rust_(programming_language)"`、`[docs](http://[::1]:8080/a,b;c).` 以及 `(src/main.rs:12)`，用户按住主修饰键依次悬停并点击
- **THEN** 前导引号/`[docs](` 与末尾句号剥离后下划线精确紧贴完整 URL（无左偏/多划），括号内 `(src/main.rs:12)` 剥除括号精准跳转至文件第 12 行；普通无修饰键单击不触发任何跳转

### Requirement: 终端字号动态缩放持久化、非 macOS 快捷键放行与真清屏清历史
系统 MUST 支持终端字号快捷键动态缩放（macOS 为 `⌘+`/`⌘=`/`⌘-`/`⌘0`，非 macOS 为 `Ctrl+=`/`Ctrl++`/`Ctrl-`/`Ctrl0`），`TerminalView::handle_key_down` MUST 在发送控制字节前为非 macOS 放行上述缩放快捷键（不被当成 `0x1f` 吞掉）；字号在 `9.0..=28.0` 范围内重算 `cell_w`/`line_h` 并触发 PTY resize（联动 `layout_epoch`），且持久化至独立 `~/.arbiter/terminal.json` 跨重启恢复；`⌘K` 或右键「清屏并清历史」MUST 在主屏清空全部历史与选区搜索状态并重绘提示符（`alt_screen` 下仅发送 `\x0c`）。

#### Scenario: 非 macOS 缩放不被吞、跨重启恢复与真清屏清历史
- **WHEN** 非 macOS 用户聚焦终端按下 `Ctrl+` / `Ctrl-` / `Ctrl0`（或 macOS 按 `⌘+` 等）调整字号后重启应用，随后在存在历史的主屏执行 `⌘K`
- **THEN** 缩放按键正常触发字号重算与 `~/.arbiter/terminal.json` 持久化（不会被 PTY 当成 `0x1f` 控制码发送），重启后恢复设定字号；`⌘K` 彻底清空主屏 30,000 行历史并触发 shell 重绘

### Requirement: PTY 协议异步回写防泄漏与 OSC 52 单向/工作区隔离同步
底层 `TermConfig` MUST 显式配置 `osc52: Osc52::OnlyCopy`；`PtyEventListener` MUST 通过有界通道（容量 `64`）与写回线程异步消费 `PtyWrite`/`ColorRequest`，并在读 EOF、`kill()` 与 `detach()` 时 `.take()` 释放发送端确保零泄漏（`detach()` 不杀远端托管 PTY）；`PtyEventListener` MUST 持 `replaying` 标记，回放阶段静默丢弃 `PtyWrite`/`ColorRequest`/`ClipboardStore`（保留 `Title`/`ResetTitle`）；非回放态 `ClipboardStore`（`<= 1MB`）仅由活跃工作区可见终端消费，切换工作区时排空陈旧缓冲。

#### Scenario: TUI 查询异步响应、退出无线程泄漏与后台工作区 OSC 52 隔离
- **WHEN** 处于后台未激活工作区 B 的终端与当前活跃可见工作区 A 的终端先后收到 `OSC 10/11` 查询及 `OSC 52` 写入，随后退出并 `kill()` 其中一个终端
- **THEN** 双方 `PtyWrite`/`ColorRequest` 均通过独立写回线程无阻塞应答；后台工作区 B 的 OSC 52 绝不覆写系统剪贴板（切入 B 时排空旧缓存），仅活跃可见工作区 A 的有效载荷写入系统剪贴板；终端退出/`kill()` 后 `PtyWrite` 发送端立即释放、写回 OS 线程退出无泄漏

#### Scenario: 重连历史回放静默屏蔽副作用且 detach 释放写回线程不杀远端 PTY
- **WHEN** 托管终端历史输出中包含 `OSC 10/11` 颜色查询、设备属性查询（`PtyWrite`）、`OSC 52` 剪贴板写入与 `OSC Title` 标题设置，GUI 先执行 `detach()` 保活重启，再重新 `attach` 回放该段历史缓冲
- **THEN** `detach()` 后本地 `PtyEventListener` 写回通道发送端立即 `.take()` 释放且后台写回 OS 线程退出，同时远端 `arbiter-pty-host` 子进程保持存活；`attach` 回放期间因 `replaying == true` 完全不向远端写入任何查询应答字节、不覆写系统剪贴板（仅恢复窗口标题），直到收到 `AttachReady` 解除 `replaying` 后恢复正常实时交互
