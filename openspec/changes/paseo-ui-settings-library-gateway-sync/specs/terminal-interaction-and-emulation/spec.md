## MODIFIED Requirements

### Requirement: 双击单格/选词、三击选行与右键菜单 Esc 拦截
终端视图 MUST 支持双击选词（含单字符词及基于 Smart Selection 的 `path:line:col`/SHA/UUID/URL/`--flag` 识别，分隔符可配置）与三击按 `WRAPLINE` 选完整逻辑行；右键点击保留既有选区并阻止容器冒泡，右键菜单新增「原样复制（保留换行）」「投递给指定 Agent」「导出/代码视图只读打开」与「重置终端状态 (`RIS`)」；右键菜单打开时按 `Esc` 优先关闭菜单，严禁向 PTY 发送 `0x1b`。

#### Scenario: 双击单字符词、右键菜单焦点隔离与 Esc 绝不透传 PTY
- **WHEN** 用户双击单字符词 `x` 或三击单字符行，随后右键点击画布弹出菜单并直接按下 `Esc`
- **THEN** 单字符词/行均被正常高亮与允许复制；右键打开菜单不清除既有选区，按下 `Esc` 立即关闭菜单且 PTY 进程完全收不到 `0x1b` 字节

#### Scenario: Smart Selection 智能选词与右键投递 Agent 及 RIS 重置
- **WHEN** 用户双击 `src/main.rs:42:8` 或右键点击终端菜单选择「投递给 @codex-1」或「重置终端状态 (RIS)」
- **THEN** 双击按 Smart Selection 完整选中 `src/main.rs:42:8`；投递操作将选区或上下文发送至目标 Agent；点击 `RIS` 向终端执行 `\x1bc` 状态复位与清屏

### Requirement: 双阶段 URL/路径链接识别与零偏移下划线
终端链接识别 MUST 优先命中 `TerminalSpan.hyperlink` 携带的 `OSC 8` 原生超链接，未命中时走双阶段提取（放宽 URL 字符并平衡括号 vs 严格本地路径识别，结合 `OSC 7` 动态 `cwd` 解析相对路径），且统一按住主修饰键（macOS `⌘` / 非 macOS `Ctrl`）才高亮与点击打开，普通无修饰键单击仅聚焦或设锚点。

#### Scenario: 含括号/IPv6/包裹符 URL 零偏移高亮且本地路径不误吞括号
- **WHEN** 终端输出带括号的维基 URL、`[docs](http://[::1]:8080/a,b;c).` 以及 `(src/main.rs:12)`，用户按住主修饰键悬停并点击
- **THEN** 剥除包裹符后下划线精确紧贴完整 URL（无偏移），本地路径不误吞外层括号并精准跳转至第 12 行；无修饰键单击不触发跳转

#### Scenario: OSC 8 原生超链接优先命中与 OSC 7 动态 CWD 相对路径解析
- **WHEN** TUI 输出携带 `OSC 8` 隐藏 URI 的文本或用户在终端执行 `cd subdir` 触发 `OSC 7` 后输出相对路径 `./app.rs:15`，用户按住主修饰键点击
- **THEN** `OSC 8` 文本直接高亮并打开内嵌 URI；`./app.rs:15` 基于最新 `OSC 7` 动态 `cwd` 正确解析为 `<cwd>/subdir/app.rs` 并跳转第 15 行

### Requirement: 终端字号动态缩放持久化、非 macOS 快捷键放行与真清屏清历史
系统 MUST 支持字号快捷键动态缩放（`9.0..=28.0`，非 macOS 放行不误发 `0x1f`）与 `~/.arbiter/terminal.json` 持久化（覆盖字体族、Nerd/CJK 回退、行高倍率、连字开关、配色主题、Minimum Contrast、`smart_copy_unwrap` 智能跨行复制开关[默认开启]、光标与操作偏好），`⌘K` 或右键在主屏真清屏清历史（`alt_screen` 仅发 `\x0c`）。

#### Scenario: 非 macOS 缩放不被吞、跨重启恢复与真清屏清历史
- **WHEN** 非 macOS 用户按下 `Ctrl+` / `Ctrl-` / `Ctrl0`（或 macOS 按 `⌘+` 等）调整字号后重启应用，随后在存在历史的主屏执行 `⌘K`
- **THEN** 缩放按键触发字号重算与 `~/.arbiter/terminal.json` 持久化（不发送 `0x1f`），重启后恢复设定字号；`⌘K` 清空主屏历史并重绘提示符

#### Scenario: 可配置字体族、行高倍率、连字与多套终端配色主题持久化
- **WHEN** 用户在「设置 → 终端与快捷键」修改主等宽字体、行高倍率、连字开关或切换内置终端配色主题（如 Tokyo Night / 跟随系统明暗）并重启应用
- **THEN** 终端画布立即按新字体度量重算网格与 `PtySize` 并应用主题色板，配置原子写入 `~/.arbiter/terminal.json`，重启后完整保留

### Requirement: PTY 协议异步回写防泄漏与 OSC 52 单向/工作区隔离同步
底层 `TermConfig` MUST 配 `osc52: Osc52::OnlyCopy` 禁读剪贴板，容量 64 写回线程消费 `PtyWrite` 与 `ColorRequest`，读 EOF、`kill()` 或 `detach()` 时 MUST 用 `.take()` 释放发送端且 `detach()` 保留远端托管 PTY；回放时 MUST 静默丢弃 `PtyWrite`、`ColorRequest`、`ClipboardStore`（保留 `Title`/`ResetTitle`）；`OSC 10/11/12` 响应返回当前主题真实 RGB；`BEL` 与 `OSC 9/99/777` 上报铃铛；`ClipboardStore` 仅限 `ClipboardType::Clipboard` 且 `<= 1MB` 由当前活跃可见终端在 UI 主线程消费并切区排空旧缓存。

#### Scenario: TUI 查询异步响应、退出无线程泄漏与后台工作区 OSC 52 隔离
- **WHEN** 后台工作区 B 与当前活跃工作区 A 的终端先后收到 `OSC 10/11` 查询及 `OSC 52` 写入（含超 `1MB` 或 `Selection` 写入测试），随后退出并 `kill()` 其中一个终端
- **THEN** 查询均异步应答；`Selection` 与超 `1MB` 载荷被忽略，后台 B 的 OSC 52 不覆写系统剪贴板（切入 B 时排空旧缓冲），仅活跃 A 的有效 `Clipboard` 载荷写入剪贴板；退出后写回线程立即结束无泄漏

#### Scenario: OSC 10/11/12 动态主题色响应与 BEL/OSC 9/99/777 通知上报
- **WHEN** 用户切换终端为亮色配色主题后 TUI 发送 `OSC 10/11/12` 探测，或后台/当前终端触发 `BEL` / `OSC 9` / `OSC 99` / `OSC 777` 通知
- **THEN** `ColorRequest` 返回亮色主题对应的真实 RGB 值供 TUI 正确识别明暗背景；通知事件直连 Wave 1 全局通知铃铛并可一键瞬移聚焦该终端

#### Scenario: 重连历史回放静默屏蔽副作用且 detach 释放写回线程不杀远端 PTY
- **WHEN** 托管终端历史输出中包含 `OSC 10/11` 颜色查询、设备属性查询（`PtyWrite`）、`OSC 52` 剪贴板写入与 `OSC Title` 标题设置，GUI 先执行 `detach()` 保活重启，再重新 `attach` 回放该段历史缓冲
- **THEN** `detach()` 后本地 `PtyEventListener` 写回通道发送端立即 `.take()` 释放且后台写回 OS 线程退出，同时远端 `arbiter-pty-host` 子进程保持存活；`attach` 回放期间因 `replaying == true` 完全不向远端写入任何查询应答字节、不覆写系统剪贴板（仅恢复窗口标题），直到收到 `AttachReady` 解除 `replaying` 后恢复正常实时交互

## ADDED Requirements

### Requirement: 完整鼠标事件透传与 Shift 本地选区回退
当 `TerminalSnapshot.mouse_tracking` 非空且用户未按住 `Shift` 时，终端视图 MUST 将鼠标左键、中键以及 Shell 窗格的右键按下、移动拖拽（按 1002/1003 模式过滤）与释放按 `SGR 1006` 或 `X10` 格式编码为 1-based 坐标写入 PTY。Agent 窗格普通右击 MUST 打开 Arbiter 终端菜单并保留本地选区。`Option/Alt + 右击` MUST 将该右键手势作为普通右键透传。用户按住 `Shift` 开始操作时 MUST 屏蔽鼠标透传，支持本地文本框选与右键菜单。

#### Scenario: TUI 开启鼠标模式下的透传操作与 Shift 强制选区
- **WHEN** `vim` 或 `htop` 开启 SGR 1006 鼠标模式，用户先直接左键点击标签/拖拽分栏，再按住 `Shift` 左键拖选屏幕文本
- **THEN** 无 `Shift` 时的点击与拖拽向 PTY 发送 `\x1b[<...M/m` 序列并被 TUI 正常响应；按住 `Shift` 时不发送鼠标序列而执行本地文本选区

#### Scenario: Agent TUI 开启鼠标追踪时右击打开选区旁聊
- **WHEN** Agent TUI 开启鼠标追踪，用户按住 `Shift` 拖选文本后普通右击，随后选择「选区旁聊」
- **THEN** Arbiter 保留选区并打开旁聊，右键按下、拖动和释放均不写入 PTY。使用 `Option/Alt + 右击` 时，PTY 收到普通右键手势。

### Requirement: Kitty Keyboard Protocol 编码与 DEC 1004 焦点上报
`TerminalView` MUST 最先放行 Arbiter 应用快捷键，再严格遵循 Kitty 5 位协商依赖编码：bit 0 仅消歧义键；bit 1 上报释放（无修饰 `Enter`/`Tab`/`Backspace` 仅同开 bit 3 才报释放）；bit 2 替代键；bit 3 全文本键 CSI u（方向键与遗留功能键始终遵循官方功能键表）；bit 4 关联文本仅随 bit 3 生效；`FOCUS_IN_OUT` 下发送 `\x1b[I`/`\x1b[O`。

#### Scenario: Kitty Keyboard 位依赖组合、功能键表与 DEC 1004 焦点上报
- **WHEN** TUI 分别协商仅 bit 0、bit 0+1、bit 1+3、仅 bit 4 与 bit 3+4 时，按下及松开 `a`、普通 `Enter`、`Shift+Enter`、方向键 `Up` 及应用快捷键，并切换焦点
- **THEN** 应用快捷键始终优先放行；bit 0+1 下普通 `Enter` 无释放而 `Up` 发功能键释放 `\x1b[1;1:3A`；bit 1+3 下普通 `Enter` 释放发 `\x1b[13;1:3u` 且 `Up` 仍走功能键表非 CSI u；bit 4 仅随 bit 3 附加文本码位；焦点切换发 `\x1b[I`/`\x1b[O`

### Requirement: OSC 7 实时工作目录、零配置 Shell Integration 与 OSC 133 命令块导航
系统 MUST 解析 `OSC 7` 动态更新 `dynamic_cwd` 供文件打开与分屏继承；对交互式 `zsh/bash/fish` 提供不改动用户 `~/.zshrc` 且不注入 AI CLI 的可选零配置注入以启用 `OSC 7` 与 `OSC 133`；支持 `⌘↑/⌘↓` 按 `OSC 133` 命令块跳转及左缘退出码色标。

#### Scenario: 零配置 Shell Integration 启用 OSC 7 追踪与命令块跳转
- **WHEN** 用户新建交互式 `zsh` 终端执行 `cd src && ls`（成功）与 `false`（失败），再按 `⌘↑` 回跳上一条命令
- **THEN** 用户真实 `~/.zshrc` 未被修改，但终端自动捕获 `OSC 7` 新目录与 `OSC 133` 命令起止标记及退出码色标，按 `⌘↑` 光标/视口准确跳转至上一命令块首行

### Requirement: OSC 9;4 原生进度条与 DEC 2026 同步合帧及像素尺寸透传
终端 MUST 解析 `OSC 9;4` 在窗格顶缘与侧栏会话行渲染 2px 进度/错误条；尊重 DEC 2026 `SYNCHRONIZED_OUTPUT` 并结合读线程微批合并与帧率节流防止半帧撕裂；`arbiter-pty-host` 与本地 `PtySize` MUST 透传实时 `pixel_width` 与 `pixel_height`。

#### Scenario: 长任务进度条展示、DEC 2026 防撕裂与真实像素尺寸上报
- **WHEN** CLI 输出 `OSC 9;4;1;65` 及高速全屏 TUI 在 DEC 2026 同步块内重绘界面，同时窗口尺寸变化触发 resize
- **THEN** 窗格顶缘与侧栏同步显示 65% 极细进度条；画面仅在同步块结束或合帧周期整帧刷新无半帧撕裂；`PtySize` 携带有非零真实 `pixel_width`/`pixel_height`

### Requirement: 零宽组合字符渲染、网格列对齐整形与行级 Shaping 缓存
`extract_snapshot_rows` MUST 完整读取并拼接 `cell.zerowidth()` 字符解决组合字符与 Emoji ZWJ 截断，并保留连续同样式 `TerminalSpan` 合并与行级 `ShapedLine` LRU 缓存（单终端行级缓存上限 MUST 收紧至 `256~512` 行范围，并在终端隐藏或切换工作区时主动清理非可见终端缓存）；渲染整形阶段 `prepare_row` MUST 将连续 ASCII 合并整形，同时将相邻同样式且无特殊组合后缀的非 ASCII/CJK 字符整段合并整形并按实际 `col * cell_w` 锚定定位（既根治 CJK 回退字体步进窄于 `2 * cell_w` 引发的跨 Span 链接、光标、IME 预编辑前异常空白及鼠标点击/框选列错位，又避免逐字生成 `ShapedLine` 导致的内存膨胀）。

#### Scenario: Emoji ZWJ 渲染、混排网格对齐与行缓存上限及切区清理
- **WHEN** 终端输出含 ZWJ 序列 Emoji、中英混排与带链接行，随后执行大量滚动输出并切换工作区或隐藏当前终端
- **THEN** 组合字符完整且中文与光标/IME/链接按 `col * cell_w` 精确对齐无空白错位，相邻同样式 CJK 合并整形不产生逐字 `ShapedLine` 膨胀；单终端行缓存严格不超过 `256~512` 行上限且在隐藏/切换工作区后主动释放

### Requirement: 最小文字对比度校正、下划线全样式与真反色光标
渲染层 MUST 提供可配置 WCAG 阈值（默认 `3.0`）的 Minimum Contrast 前景色自动校正；支持渲染波浪/双/点/虚下划线及 SGR 58 独立下划线色；块状光标采用实体填充加反色重绘字符，并对 Box-Drawing / Block Elements 字符执行像素级对齐消除行间缝隙。

#### Scenario: 低对比度文本校正、波浪下划线与反色块光标清晰可读
- **WHEN** 开启最小对比度阈值 `3.0` 时程序输出暗灰字配深黑背景、SGR 4:3 波浪红下划线报错以及方框字符界面
- **THEN** 暗灰前景色自动提亮至满足 `>= 3.0` 对比度；波浪下划线与独立颜色准确绘制；块状光标下字符以清晰反色可读呈现且方框线条无缝对齐

### Requirement: 原生习惯手感、滚动防打断、多行粘贴防护与防误关二次确认
终端视图 MUST 支持 `Option as Meta`（左/双/关）、`Option+拖拽` 矩形列选区、可选「选中即复制」、非 Bracketed Paste 模式粘贴多行文本二次确认；上翻回看历史（`display_offset > 0`）时严格锁死视口并提供「仅按键输入时回底」开关；关闭存在活跃子进程的终端前 MUST 弹出二次确认。

#### Scenario: 历史回看防跳底、非安全多行粘贴与运行中进程防误关
- **WHEN** 后台持续高速输出期间用户上翻至 `display_offset = 120` 阅读历史；随后在普通 Shell（非 Bracketed Paste）粘贴 3 行文本，并点击关闭正在运行 `sleep 60` 的终端标签
- **THEN** 流式输出期间视口纹丝不动不跳底；粘贴前弹出多行执行风险确认弹窗；关闭前因 `has_active_children` 为真触发二次确认防误杀

### Requirement: 非活跃窗格变暗、多窗格广播输入防护与统一输出正则 Triggers
多窗格分屏下开启偏好时非聚焦窗格 MUST 轻微变暗；开启多终端「广播输入」时目标窗格外框 MUST 渲染醒目红框与状态告警条；系统 MUST 将既有 `approval_patterns` 与自定义输出正则规则（高亮/通知）统一为 `TerminalTriggerRule` 引擎执行。

#### Scenario: 双屏变暗、广播输入红框警示与自定义 Trigger 高亮通知
- **WHEN** 双屏布局下用户开启广播输入并向聚焦终端输入命令，且另一窗格输出命中自定义正则 Trigger（如 `ERROR:`）
- **THEN** 广播期间双窗格均亮起醒目红框与告警条并将输入同步写入双 PTY；命中 `ERROR:` 的行实时按规则着色高亮并可触发全局通知

### Requirement: 宽字符起点边界对齐与跨行选区保守智能合并复制
选区文本提取 MUST 在起点落于 `Flags::WIDE_CHAR_SPACER` 时向左对齐至完整全角字符主格；开启 `smart_copy_unwrap`（默认开启）时，常规复制（`⌘C`/右键「复制」/选中即复制）MUST 在 `WRAPLINE` 之外对 TUI 自然语言软折行执行如下智能合并规则：
1. **列表项内软折行合并**：剥离续行左缩进后，同一列表项内因终端宽度产生的软折行文本 MUST 正常合并为完整条目，仅在下一行开启新的列表项/标题/引用/复选框/代码块围栏/表格框线/命令提示符/Diff 行前保留换行；
2. **排版词宽软折行判定**：MUST 结合网格参考右边界与「当前行尾部剩余列宽 < 下一行首个不可拆单词块显示宽度」的排版语义识别折行，弃用固定硬编码列宽阈值；
3. **标点放宽与特殊符号收敛**：普通逗号/冒号/括号行尾不再一刀切强制断行（仅明确强句末标点且明显未触及折行边界时保留换行），同时将 `>` / `|` / `@` / `<` 断行触发严格收敛至真实引用块/表格分隔/命令提示符/Diff/日志语境；
4. **中英词边界单空格**：纯 CJK/全角相邻无缝拼接；涉及 ASCII 单词且原始折行发生在词边界（如中文与英文单词交界）时 MUST 保留单个空格。
同时 MUST 在右键菜单与快捷键（`⌘⇧C` / `Ctrl+Alt+C`）提供「原样复制（保留换行）」入口。

#### Scenario: TUI 自然语言与列表内软折行智能合并、中英词距及结构化边界保留换行
- **WHEN** 终端内 TUI 输出包含同一列表项内的词宽软折行（含逗号/括号换行与 `使用 Codex 模型` 中英词边界及行内 `@`/`|`），随后出现新列表项、代码块围栏与真表格行，用户分别执行默认 `⌘C`、右键「原样复制（保留换行）」/`⌘⇧C` 及关闭设置开关后复制
- **THEN** 默认 `⌘C` 将列表项内部软折行与含逗号/括号/`@` 正文合并为连贯段落且保留中英词边界单空格，新列表项/代码块/表格行仍准确保留换行；「原样复制」与关闭开关后完整保留原始物理换行

#### Scenario: 选区起点落于全角字符右半占位格不丢失首字
- **WHEN** 用户框选文本的起始列恰好落于全角汉字右侧 `WIDE_CHAR_SPACER` 占位格并触发复制
- **THEN** 提取起点自动对齐至左侧主格，复制结果包含完整首字，不截断丢字

### Requirement: PTY 剪贴板图片粘贴全面回归原生终端协议
在 `terminal_view.rs`（`paste_from_clipboard`、`on_key_down`、`on_drop`）中，系统 MUST 彻底移除终端粘贴剪贴板图片时私自将截图写盘至 `~/.arbiter/clipboard/paste-*.png` 并向输入框注入文件路径文本的行为，全程零新增配置与操作步骤（仅保留任务简报 Markdown 编辑器独立贴图能力）；针对纯剪贴板位图与空剪贴板粘贴，系统 MUST 按协议与会话读图能力严格分流：`hermes`/`opencode`/`qwen` 在确认剪贴板含图且开启 `?2004h` Bracketed Paste 时发送标准空 Bracketed Paste 序列（`\x1b[200~\x1b[201~`），关闭 `?2004h` 时在确认剪贴板含图后回退原生热键；普通 `shell`（`provider_id == "shell"`）仅在确认剪贴板含图且开启 `?2004h` 时发送 `\x1b[200~\x1b[201~`，在关闭 `?2004h`（`?2004l`）时无论纯图还是空剪贴板 MUST 执行 0 字节纯空操作（严禁发送 `0x16`/`\x1bv` 触发 Bash Readline `quoted-insert` 改变下一次按键行为）；余下 12 款保留内置 Agent 与自定义非 `shell` Agent MUST 仅在确认剪贴板确实含图时发送原生热键信号（macOS/Linux `0x16`、Windows `\x1bv`），**任何会话在确认空剪贴板下均 MUST 发送 0 字节**；当桌面框架在 macOS 未解出文本与路径条目时 MUST 不静默写盘且对**全部分支统一先调用 `system_clipboard_has_image()` 探测**——含图则按上述协议与分组分流发送，空剪贴板则全部分支（含开启 `?2004h` 的 `hermes`/`opencode`/`qwen`）一律发送 0 字节；Finder/资源管理器复制纯图片文件后按 `⌘V` 时，对 `hermes`/`kimi`/`grok`/`agy` 同走原生图片触发信号，其余场景、非图片文件与 `on_drop` 文件拖拽 MUST 保持格式化路径粘贴；物理 `Ctrl+V`/`Alt+V` 原生直通且 `hermes` 开启 Kitty 键盘协议时无额外修饰键的 `Ctrl+V` MUST 直接发送单字节 `0x16`。

#### Scenario: 全终端原生剪贴板图片贴图、Shell ?2004l 无副作用保护、macOS 空读与真·空剪贴板分离验证
- **WHEN** 分别构造系统剪贴板含纯截图（含 macOS 框架空读但 `system_clipboard_has_image() == true` 的场景）、系统真·空剪贴板（`system_clipboard_has_image() == false`），以及在 Finder 复制纯图片文件 vs 拖拽图片文件，分别在 `hermes`（Classic 与 Ink，含开启 Kitty 协议下按物理 `Ctrl+V`）、`opencode`/`qwen`、普通 `shell`（开启 `?2004h` 与关闭 `?2004h`，且在纯图/空剪贴板粘贴后紧接按下 `Enter`/`Tab`/普通字符）及 `claude`/`codex`/`kimi`/`grok`/`agy` 等其余 12 款保留 Agent 按 `⌘V`/`Ctrl+Shift+V`/`Ctrl+V`
- **THEN** 全部终端均不写入 `paste-*.png` 裸路径；含图且 macOS 空读时全会话按 `system_clipboard_has_image() == true` 正确分支（`hermes`/`opencode`/`qwen` 在 `?2004h` 发 `\x1b[200~\x1b[201~`、未开回退 `0x16`/`\x1bv`，普通 `shell` 开 `?2004h` 发 `\x1b[200~\x1b[201~`、关 `?2004h` 发 0 字节且下一次按键按正常命令/补全生效，其余 12 款发 `0x16`/`\x1bv` 并渲染原生图片芯片）；真·空剪贴板下**所有会话分支（含 `?2004h` 下的 `hermes`/`opencode`/`qwen`）一律发送 0 字节且零报错、零污染下一次按键**；Finder 复制纯图片文件在 `hermes`/`kimi`/`grok`/`agy` 直读芯片，其余及 `on_drop` 拖拽保持路径粘贴；Hermes Kitty 协议下无额外修饰键 `Ctrl+V` 直发 `0x16`
