# Paseo 极简布局、设置中心、Orca 交互、选区旁聊、PTY 原生级强化与类 Magpie 资源库/网关/同步

## Why / 需求概述

5 波次全量立项：Wave 1 落地 Paseo 极简布局、统一主画布设置中心（内置 Agent 新增 Xiaomi MiMo Code 与 Nous Hermes Agent）、会话/用量升级、Orca 三项交互（全局决策队列、Diff 行级批注回流、全局通知铃铛与一键瞬移，v2 补全项目/工作区/会话标题与有效摘要并移除不可跳转的 `osascript` 系统通知）、策略 A 会话选区旁聊（13 个支持 Agent 原生 /btw 优先，无原生/Shell/审批态/多轮场景自动兜底独立旁聊抽屉）及交付归档卡片展示简化（v2）；Wave 2 全面对标原生终端强化 PTY 内核与渲染（v2 修正非 ASCII/宽字符网格列对齐渲染与跨行选区保守智能合并复制）；Wave 3 内建全面对齐 Magpie 的资源库五件套（零 SQLite 纯文件 Memory 引擎、MCP Router/Code Mode/alwaysLoad、Instructions/Rules、Skills、RTK，含 mimo/hermes 适配）；Wave 4 内置本地协议转换与路由网关（5 策略路由组、粘性会话、Failover、意图路由、Live Inspector、Luau 中间件）；Wave 5 实现 E2EE 跨设备同步与增量合并。

## 孵化结论与需求细化

# Paseo 极简布局、统一设置中心、Orca 交互、选区旁聊、PTY 原生级强化与类 Magpie 资源库/网关/同步一体化

## 一、需求背景与已拍板决策

本次需求孵化目标是以 **Paseo** 为布局参考重构 Arbiter 界面与统一配置收口，吸收 **Orca** 的高价值多 Agent 交互机制并新增**会话选区触发旁聊（Side Chat）**能力，针对 **PTY 终端内核与渲染短板** 做原生级（对标 Ghostty / iTerm2）强化，同时独立内建全面对齐 **Magpie** 架构的生产力能力（会话/Agent/用量增强、资源库五件套全能力对齐、本地协议转换与路由网关、端到端加密跨设备同步）。经代码库与 OpenSpec 规范调研及多轮确认，已拍板决策如下：

- **UI 布局与承载形态（2A）**：参考 Paseo 简化顶栏与视觉层级；左侧边栏底部固定「资源库」「用量」「会话」「设置 (⚙)」全局入口，点击直接在主内容区以全画布内嵌视图打开；所有配置项（通用/外观、终端与快捷键、Agent 与协同、供应商与网关、LSP、同步与备份、关于与更新）统一收口至「设置中心」。
- **Orca 三项高价值 Agent 交互增强 + 会话选区旁聊（Side Chat）**：
  - 引入全局决策队列（Decision Queue）、Diff 行级批注一键回流 Agent、全局通知铃铛（携带项目名、工作区名、会话标题与有效输出摘要及同会话去噪）+ 应用内轻弹窗/提示音 + 一键瞬移（下线无法点击跳转的 `osascript` 系统级通知）；
  - 新增**会话选区触发旁聊（Side Chat，策略 A）**：对 **13 个原生支持 `/btw` 的 Agent**（`agy`、`claude`、`codex`、`opencode`、`cursor-agent`、`copilot`、`qwen`、`kimi`、`kiro`、`droid`、`grok`、`mimo`、`hermes`）默认优先直通原生 `/btw`（零额外 Token 复用完整会话上下文与 Prompt Cache，并发前拦截 `WaitingApproval` 防误触）；对无原生支持的 Agent（如 `gemini`、`goose`、`cline`、`codebuddy`、`qodercli`、`iflow` 等）、`shell`、审批阻塞态或显式需要多轮追问的场景自动兜底至 **Arbiter 独立多轮旁聊抽屉**。
- **内置 Provider 清单扩展**：在内置 AI CLI 清单中新增 **`mimo`（Xiaomi MiMo Code）** 与 **`hermes`（Nous Research Hermes Agent）**，同步纳入资源库配置适配与安装/升级命令支持。
- **PTY 终端内核与原生级渲染强化**：在现有 `alacritty_terminal` + `portable-pty` + `arbiter-pty-host` 纯 Rust 架构上，补齐鼠标全透传、Kitty Keyboard Protocol（CSI u）、DEC 1004 Focus Reporting、OSC 8 原生超链接、OSC 7 实时 CWD 与零配置 Shell Integration（自动开启 OSC 7/133）、OSC 9;4 原生进度条、DEC 2026 防撕裂与合帧/行级 shaping 缓存、BEL/OSC 9/99/777 通知直连铃铛、Minimum Contrast 最小对比度校正、智能词边界与 Smart Selection、跨行选区保守智能合并复制（含原样复制入口与开关）、选中片段投递 Agent/导出只读编辑器、滚动防打断与细粒度回底、防误关保护与 `RIS` 重置、非活跃窗格轻微变暗、多终端广播输入（红框防护）、自定义输出正则 Triggers、零宽组合字符修复、非 ASCII/宽字符/零宽组合格按终端网格列精确对齐（消除 CJK 步进差引发的空白与选区错位）、可配置字体族与配色主题、下划线全样式/反色光标与 macOS 原生选区/粘贴防护；明确不做终端内嵌图片（Sixel/Kitty Graphics）、C++/Zig `libghostty` FFI 绑定、Warp 式劫持 readline 富文本输入框、毛玻璃/Shader 与 `tmux -CC`。
- **资源库五件套全面对齐 Magpie（3）**：统一管理并精准同步 **指令/规则（Instructions & Rules）+ Skills + MCP（含 MCP Router / `alwaysLoad` / Code Mode `run_code`）+ 记忆（Memory，含 MCP 4 工具 / Digest 自动注入 / 本地 ONNX 双路检索 / 后台 Distill & Tidy）+ RTK（命令输出压缩 Hook 与 `rtk gain`）**，覆盖 Claude Code、Codex、Antigravity (agy)、Gemini CLI、Cursor Agent、OpenCode 等主流 Agent，并配套 `arbiter-ctl library ...` CLI 子命令。主存储统一采用**纯文件（Markdown/JSON/JSONL），不引入 SQLite 依赖**。
- **本地网关与供应商池全面对齐 Magpie（1B + 双模式生命周期 + API Key 优先）**：内置完整本地 HTTP/SSE 协议转换与路由网关（`crates/arbiter-gateway`，默认端口 `127.0.0.1:13425` 可自定义），对齐 Magpie 的全协议互转、路由组 5 种调度策略（Smart/Order/Rotate/Usage/Pace）、会话粘性与 Prompt Cache 亲和、无感 Failover、可选意图路由（Intent Routing）、实时路由透视器（Live Inspector）及轻量中间件钩子（复用 Arbiter 既有 Luau 运行时，不强绑外部 Bun）；生命周期采用「默认环境变量注入零污染外部终端 + 显式全局接管（后台常驻或退出自动还原）」；首版全量支持 API Key 与本地模型，订阅号 OAuth 采用插件化适配器分批接入。
- **跨设备同步与备份**：对齐 Magpie 同步体系，支持端到端加密（E2EE）跨设备配置同步（Git 私有仓 / WebDAV / S3 / 本地加密备份包），覆盖资源库五件套、终端字体/主题与偏好设置、供应商与路由组、Agent 偏好与阶段路由、应用设置，记忆与配置按条目级增量合并防止多机互清。
- **排期与推进方式**：按单一 OpenSpec 变更（`paseo-ui-settings-library-gateway-sync`）合包立项，内部拆分为 5 个波次顺序实现；不做针对 Magpie 或其他第三方工具的数据迁移/卸载清理；已由用户拍板直接转正立项。

---

## 二、业务场景拆解与分波次验收口径

### Wave 1：Paseo 极简布局、主画布设置中心、会话/用量升级、Orca 交互与选区旁聊
1. **顶栏与侧栏瘦身**：
   - 顶栏右侧移除常驻的 `用量`、`Agent`、`LSP`、`主题切换` 按钮及重复的侧栏折叠按钮，仅保留高频「全局搜索 (`⌘P`)」、全局通知铃铛、全局决策队列徽标与按需状态提示（如更新/异常角标）；中部保持清晰的主视图切换（`终端` / `看板` / `文件`）。
   - 左侧边栏弱化嵌套边框与小字噪音，保留既有 Spec 红线（活跃行常驻 `@agent_name`、Tooltip 首行格式、按创建时间倒序）；侧栏底部固定「资源库」「用量」「会话」「设置 (⚙)」入口，存在 LSP Error 或更新时在「设置」入口呈现轻量状态角标；侧栏折叠后仍可通过顶栏极简设置图标或 `⌘,` 直达。
2. **主画布统一「设置中心」**：
   - 左侧导航 + 右侧内容区，统一承接：`通用与外观`（主题、字号、自动保存、侧栏偏好、应用内通知弹窗与提示音开关，移除不可跳转的系统通知开关）、`终端与快捷键`（主字体族、Nerd Font/CJK 回退、字号/行高/连字、终端配色主题、最小对比度阈值、光标样式与闪烁、Option as Meta、选中即复制、「智能合并跨行复制」开关[默认开启]、滚动回底策略、Triggers 规则等）、`Agent 与协同`（原 CLI 管理 + OpenSpec 引擎 + 全局 3 槽位路由 + 绑定供应商/资源库联动状态；内置 Provider 清单新增 `mimo`（Xiaomi MiMo Code，命令 `mimo`，含 brew/npm/脚本安装与升级命令）与 `hermes`（Nous Research Hermes Agent，命令 `hermes`，含官方脚本/pipx 安装与升级命令），支持各 Provider 在 `provider.toml` 配置可覆写的 `side_chat_command`）、`供应商与网关`、`LSP 语言服务`（完整迁入原独立 LSP 管理中心且保持并发任务与隔离目录不退化）、`同步与备份`、`关于与更新`。
   - `⌘,` 与 macOS 菜单栏各入口精准跳转至对应设置页签或全局主画布视图；代码视图工具栏 LSP 徽章保留直达「设置 → LSP」及实时 Error 告警可见性。
3. **会话中心与用量页升级**：
   - 将原藏于菜单栏的原生会话管理升级为主画布「会话中心」，支持跨项目/当前工作区筛选、按 Agent/关键词/时间过滤、会话元信息预览、一键恢复打开与批量管理。
   - 将原用量弹窗升级为主画布「用量」视图，保留「按需点击查余量（绝不主动轮询）」红线，补齐费用估算（内置可编辑模型单价表）、按日/按项目聚合、Gemini/OpenCode 账本补充、RTK 累计节省卡片，并在 Wave 4 接入网关实时账本与路由透视器。
4. **Orca 三项交互增强**：
   - **全局决策队列（Decision Queue）**：自动聚合跨工作区/Agent 的全部 `WaitingApproval` 及等待人工输入会话，补充展示 `项目名 / 工作区名` 与会话标题（`custom_title > session_title > osc_title`）避免多项目同叫「默认」工作区时的来源歧义；在侧栏/顶栏呈现未决计数与一键展开抽屉，支持按优先级快速切入或审批，避免在多会话间逐个排查阻塞。
   - **Diff 行级批注一键回流 Agent**：在文件/Diff 视图支持点击行号添加行级代码评审批注（Inline Comment，记录 `file:line` 与代码片段上下文），支持批量整理后一键结构化回流投递至当前活跃 Agent 会话（复用既有 Bracketed Paste / 协同投递通道），形成 `写码 → 行级 Review → 一键回流修码` 闭环。
   - **全局通知铃铛 + 应用内弹窗/提示音 + 一键瞬移（v2 修订，2A）**：在顶栏提供统一通知中心铃铛，汇总 Agent 任务完成、审批阻塞、终端响铃（BEL / OSC 9/99/777）、进程异常退出与网关熔断事件；每条通知必须携带并展示 `项目名 / 工作区名 · @agent_name` 与会话标题（按 `custom_title > session_title > osc_title` 取值）及终端末尾有效输出摘录或真实事件详情（严禁将 `workspace_name` 重复塞作正文）；对同一终端连续未读完成事件做原地合并去噪（聚焦当前终端时避免无效打扰）；直接移除无法点击跳转的 `osascript` 系统级通知及设置页「系统通知」开关（旧配置字段保持反序列化兼容），保留应用内铃铛点击一键瞬移切换工作区与聚焦终端、应用内轻量弹窗与可选提示音。
5. **会话选区触发旁聊（Side Chat，策略 A：原生优先 + 独立抽屉自动兜底）**：
   - **统一触发**：在任意终端会话（以及代码/Diff 视图）鼠标框选任意一段话后，支持通过轻量悬浮操作条、右键菜单或快捷键（如 `⌘⇧L`）一键触发「旁聊提问」，不污染主会话历史、不干扰主会话正在运行的任务或未发送草稿。
   - **默认主路径 — 原生 `/btw` 协议直通（13 个支持 Agent 优先）**：在 `provider.rs` 为 13 个已核实原生支持 `/btw` 的内置 Agent（`agy`、`claude`、`codex`、`opencode`、`cursor-agent`、`copilot`、`qwen`、`kimi`、`kiro`、`droid`、`grok`、`mimo`、`hermes`）预置 `side_chat_command = "/btw"`（`provider.toml` 支持用户覆写，便于装了 `pi-btw` 的 `pi` 或后续合入 `/btw` 的 `gemini` 开启）；会话处于非冲突安全态时直接把选区引用与问题拼为原生 `/btw` 投递，零额外 Token 复用当前完整上下文与 Prompt Cache；投递前强制校验不处于 `WaitingApproval`（防误确认审批）。
   - **自动兜底与进阶路径 — Arbiter 独立旁聊抽屉（多轮通用引擎）**：当目标为无原生 `/btw` 的 Agent（`gemini`、`goose`、`amp`、`crush`、`cline`、`auggie`、`vibe`、`openhands`、`codebuddy`、`qodercli`、`iflow`、默认 `pi`、`aider`）、原生 `shell` 会话、当前 Agent 处于 `WaitingApproval` 阻塞态、或用户显式选择「多轮独立旁聊」时，自动滑出右侧独立旁聊抽屉，携带「选中文本引用块 + 选区前后 N 行脱 ANSI 终端上下文 + 工作区/会话元信息」，支持多轮追问、代码高亮及「一键将结论回流主会话」（Wave 1 直连已配置模型端点，Wave 4 自动接入内置本地网关与轻量路由模型）。
6. **交付/归档面板（「2. OpenSpec 归档 & 知识沉淀」）展示简化（v2 新增，3A）**：
   - 归档成功态默认折叠原始英文 `openspec archive` CLI stdout/stderr 日志，仅展示紧凑摘要行（`成功` + 仓库名 + 知识文档路径 + 精简规范同步计数如「同步 N 项规范」+「查看日志 ▸」按需展开按钮）；归档失败态默认展开错误详情以便排查。
   - 归档全部完成后自动收起已过时的「未记录建树基准」黄色确认条，并优化顶部状态说明避免刚归档成功却提示“未绑定变更，已禁用归档”；未归档前的建树基准确认提示压缩为单行短文案（详因收进 Tooltip）。

### Wave 2：PTY 终端内核与原生级渲染体验强化（对标 Ghostty / iTerm2）
1. **协议与现代 AI CLI / TUI 兼容性补齐**：
   - **完整鼠标事件透传（SGR 1006 / X10 / 拖拽移动 1002/1003）**：在 `terminal_view.rs` 的 `on_mouse_down` / `on_mouse_move` / `on_mouse_up` 中感知 `snap.mouse_mode`，开启时按坐标透传左/中/右键按下、拖动与释放给 TUI（`vim/neovim`、`tmux`、`htop`、`lazygit`、`opencode` 等可正常点选）；按住 `Shift` 强制回退 Arbiter 本地文本框选。
   - **Kitty Keyboard Protocol（CSI u）支持**：在 `TerminalSnapshot` 暴露 `alacritty_terminal` 已维护的 `TermMode::KITTY_KEYBOARD_PROTOCOL` 标志位，在 `handle_key_down` 按规范编码消歧义按键（`Shift+Enter`、`Ctrl+Enter`、`Ctrl+I`/`Tab`、`Ctrl+[`/`Esc`、`Ctrl+Shift+*` 等），替代旧版 Bracketed Paste 换行 hack，全面适配 Claude Code / Codex / OpenCode / Neovim。
   - **DEC 1004 Focus Reporting**：`ManagedTerminal::set_focused` 在 `TermMode::FOCUS_IN_OUT` 启用时向 PTY 写入 `\x1b[I` / `\x1b[O`，修复 TUI 焦点状态与 Neovim 自动重载。
   - **OSC 8 原生超链接**：在 `extract_snapshot_rows` 与 `TerminalSpan` 透传 `cell.hyperlink()` URI，并在 `detect_link_at_cell` 优先命中 OSC 8 链接，使现代 CLI 输出的隐藏锚点文本均可 `⌘+点击` 打开。
   - **OSC 7 实时工作目录追踪（Dynamic CWD）+ 零配置 Shell Integration 注入**：解析 `OSC 7` 动态更新当前 `cwd`（修复 `cd` 后相对路径 `⌘+点击` 与拆屏目录继承）；对交互式 `zsh/bash/fish` 提供可选零配置轻量注入（不改 `~/.zshrc`，不干扰 Oh-My-Zsh/Powerlevel10k，不注入直启 AI CLI），开箱自动启用 OSC 7 与 OSC 133。
   - **OSC 9;4 原生终端进度条**：解析 `OSC 9;4` 在窗格顶缘与侧栏会话行渲染 2px 极细进度/错误状态条。
   - **DEC 2026 同步输出（Synchronized Output）与高吞吐帧合并**：尊重 `alacritty_terminal` 的同步更新缓冲状态避免半帧撕裂；PTY 读线程增加微批合并与约 120Hz/60Hz 刷新节流（替代每 8KB chunk 立即全量重绘）；在 `PtySize` 中正确传入实时 `pixel_width` / `pixel_height`。
   - **BEL / OSC 9 / 99 / 777 通知事件 & OSC 133 Shell Integration**：在 `PtyEventListener` 捕获 `TermEvent::Bell` 与桌面通知 OSC 序列并直连 Wave 1 全局通知铃铛；解析 OSC 133 命令块标记，支持 `⌘↑/⌘↓` 按命令块跳转、左缘退出码色标与快捷复制整段命令输出。
2. **渲染、排版与主题/字体体验升级**：
   - **零宽组合字符修复 & 网格列对齐渲染 & 行级 Shaping 缓存（v2 修订）**：修复 `extract_snapshot_rows` 遗漏 `cell.zerowidth()` 导致的组合字符/Emoji ZWJ 截断；保留 `TerminalSpan` 合并与行级 `ShapedLine` LRU 缓存以维持高吞吐刷屏低 CPU 占用，并在渲染整形阶段改为「连续 ASCII 合并整形 + 非 ASCII / 宽字符 / 带零宽后缀单元格逐格按 `col * cell_w` 锚定」，根治 CJK 回退字体步进窄于终端双列宽 `2 * cell_w` 所导致的跨 Span、光标及 IME 预编辑前出现大段空白及鼠标框选/点击列错位问题。
   - **Minimum Contrast（最小文字对比度自动校正）**：渲染层按可配置 WCAG 阈值（如默认 `3.0`，可开关/调节）自动校正低对比度前景色，保障任意亮暗配色主题可读性。
   - **可配置字体族、回退与排版**：移除 `Menlo`/`Consolas` 与固定 `19.0` 行高硬编码，支持在设置中心配置主等宽字体、Nerd Font / CJK 回退、行高倍率与连字开关，并对 Box-Drawing / Block Elements 字符优化单元格几何对齐消除行间缝隙。
   - **下划线全样式与真反色光标**：透传并渲染 `alacritty_terminal` 的波浪下划线（undercurl）、双下划线、点/虚线下划线及 SGR 58 独立下划线颜色；块状光标改为清晰反色绘制光标下字符并支持光标样式与闪烁开关。
   - **终端配色主题与动态 OSC 10/11/12 响应**：将写死的 16 色表抽离为可切换配色方案（内置暗/亮多套经典终端主题如 Catppuccin / Tokyo Night / One Dark / GitHub Light，支持跟随系统明暗自动切换），并让 `TermEvent::ColorRequest` 动态返回当前主题真实的 fg/bg/cursor 颜色，确保 TUI 明暗自检测准确。
3. **macOS 原生手感、多窗格交互与安全增强**：
   - **习惯手感**：支持 `Option as Meta` 策略配置（左 Option / 双 Option / 关闭）、`Option+拖拽` 矩形列选区、可选「选中即复制」、非 Bracketed Paste 模式粘贴多行文本的防误执行确认弹窗。
   - **跨行选区智能合并复制（v2 修订，1A）**：修复跨行提取选区起点落在全角右半占位格（`WIDE_CHAR_SPACER`）时偶发丢首字的问题；默认 `⌘C` 除按 `WRAPLINE` 拼接硬折行外，启用保守智能合并（对明显属于 TUI 自行按列宽词折行的自然语言相邻行自动合并并剥离续行公共左缩进，CJK 间直接拼接、ASCII 词间补单空格；遇到空行、代码块围栏、列表项、表格框线、命令提示符等结构化内容保留换行）；同时在终端右键菜单与快捷键提供「原样复制（保留换行）」入口，并在「设置 → 终端与快捷键」提供「智能合并跨行复制」开关（默认开启）。
   - **智能词边界与 Smart Selection**：可配置双击选词分隔符，并支持智能识别完整 `path:line:col`、Git SHA、UUID、URL、`--kebab-flag`。
   - **选中投递/导出 & 滚动防打断 & 防误关与重置**：右键支持将选中报错栈一键「投递给指定 Agent（如 `@codex-1`）」或将 scrollback 导出/在代码视图只读打开；上翻浏览历史时严格锁死视口不随流式输出跳动，并提供「仅按键输入时回底（Scroll on keystroke）」开关；结合 `has_active_children` 对运行中前台进程关闭做二次确认；右键菜单补齐「重置终端状态 (`RIS`)」。
   - **多窗格视觉/输入与触发器**：支持「非活跃窗格轻微变暗（Inactive Pane Dimming）」、多窗格「广播输入（Broadcast Input，开启时强制醒目红框与状态栏告警防误操作）」、以及自定义输出正则高亮/通知「Triggers（并与现有审批正则检测引擎统一）」。

### Wave 3：资源库五件套全面对齐 Magpie
1. **统一资产仓库与外科同步引擎（`~/.arbiter/library/`）**：
   - 维护 `library_applied.json` 精准记录 Arbiter 写入的每个围栏块、配置键与符号链接/受管文件；同步前支持变更预览与自动快照备份至 `~/.arbiter/library/backups/`；取消勾选或停用目标 Agent 时精准回滚，严禁破坏用户手工配置、缩进与注释（保格式 JSON/TOML patch）。
   - 连续重复同步保持幂等（内容 hash 未变则零写盘）；遇到非 Arbiter 管理的同名 MCP Server 或同名 Skill 目录，禁止静默覆盖，显式标记冲突并提供「跳过 / 备份并接管 / 改名」。
   - 同步目标全面覆盖主流及新增内置 Agent（含 `mimo`（Xiaomi MiMo Code）与 `hermes`（Hermes Agent）原生配置目录/围栏与受管追踪适配）。
   - 配套 `arbiter-ctl library instructions | rules | mcp | skill | rtk | memory` CLI 管理入口。
2. **五类核心资产（全面对齐 Magpie 能力）**：
   - **指令与规则管理（Instructions & Rules）**：
     - 区分基础系统指令（Instructions）与模块化规则片段（Rules），支持全局与项目级作用域、启用开关、排序与按目标 Agent 勾选投放；
     - 使用独立受管围栏 `<!-- arbiter:begin --> ... <!-- arbiter:end -->` 外科写入各 Agent 原生文件（`CLAUDE.md`、`AGENTS.md`、`GEMINI.md`、`.cursor/rules` 等），不破坏用户手动编辑内容；支持从本地文件或外部模板/URL 导入可编辑副本。
   - **Skills（技能目录）**：
     - 统一本地技能仓（`~/.arbiter/library/skills/`）管理 `SKILL.md` 及脚本资源，支持新建/编辑、从本地目录或 Git 仓库 / `skills.sh` 规范导入安装；
     - 支持全局与项目级作用域及按 Agent 勾选同步（受管追踪与一键撤销）。
   - **MCP Servers（对齐 Magpie MCP Router + Code Mode + `alwaysLoad`）**：
     - 统一定义 `stdio` / `http(sse)` / `streamable-http` MCP 服务（command/args/env/headers），支持**直写模式**（按勾选翻译写入各 Agent 原生配置）与 **MCP Router 统一路由模式**（由本地网关暴露单一虚拟 Streamable HTTP 入口 `/mcp/arbiter/hub/<agent>` 与通用 `/mcp/arbiter/hub`，聚合池化全部勾选的 MCP Server，避免多 Agent 重复启动子进程）；
     - **防上下文爆炸机制**：支持按 Server/Tool 标记 `alwaysLoad`（透传 `_meta` 如 `anthropic/alwaysLoad`、`antigravity/alwaysLoad` 让核心高频工具直接展开），其余海量工具默认按需折叠（`find_tools` / `call_tool` 动态发现与调用），并提供 **Code Mode（暴露统一 `run_code` 工具，支持一次脚本编排调用多个底层 MCP 工具，大幅压缩上下文与轮次）**。
   - **记忆（Memory，完整对齐 Magpie 四块架构）**：
     1. **纯文件主存储与自动分流**：存放在 `~/.arbiter/library/memories/`（Markdown+Frontmatter 或 JSON 条目文件，零 SQLite 依赖，含 `id` / `scope(global|project|agent)` / `kind` / `tags` / `updated_at` / `deleted_at`）；`profile / preference / rule` 默认归 `global`，`fact / reference / procedure / episode` 默认归当前 `project`。
     2. **MCP 工具接入**：内置 `arbiter-ctl memory-mcp`（stdio）及网关 `/mcp/arbiter/memory` 端点，自动注册到启用 Agent，暴露 `memory_search`（默认标记 `alwaysLoad`）、`memory_save`、`memory_forget`、`memory_context`；UI 提供检索、按作用域/类型筛选、手工增删改。
     3. **Digest 自动摘要注入**：按固定预算编译全局、项目与 Agent 级核心记忆摘要（Digest），自动注入会话初始上下文。
     4. **关键词 + 本地 ONNX 语义双路混合检索**：集成轻量多语言本地 ONNX Embedding 模型（如 `paraphrase-multilingual-MiniLM-L12-v2`，按需下载至 `~/.arbiter/tools/models/`，不膨胀安装包；本地向量缓存作为可重建派生索引，离线/未下载时无缝降级为关键词/BM25 检索）。
     5. **后台会话蒸馏（Distill）与定期整理（Tidy）**：可配置开关、蒸馏模型与预算上限，异步从已完成历史会话提炼规则/经验并去重清理过期记忆，支持审阅与撤销。
   - **RTK（命令输出压缩，对齐 Magpie 集成方式）**：
     - 探测本机 `rtk` 二进制与 PATH 绑定状态（提供安装/升级指引与 `arbiter-ctl library rtk` 诊断）；
     - 按 Agent 一键开关受管 `PreToolUse` Hook（覆盖 Antigravity `hooks.json`、Claude、Codex、Gemini、Cursor 等）与配套压缩规则，所有写入纳入 `library_applied.json` 可干净撤销；
     - 采集 `rtk gain`（累计与按日节省数据）联动展示于资源库 RTK 面板与「用量」页。

### Wave 4：本地协议转换与路由网关（`crates/arbiter-gateway`，全面对齐 Magpie）
1. **本地代理与全协议双向翻译**：
   - 绑定 `127.0.0.1:<可配置端口>`（默认 `13425`，可自定义）。
   - 入站支持 OpenAI Chat Completions (`/v1/chat/completions`)、OpenAI Responses (`/v1/responses`)、Anthropic Messages (`/v1/messages`)、Gemini GenerateContent；出站对接 OpenAI 兼容、Anthropic 原生、Gemini 原生及本地模型（Ollama / LM Studio），完整转换 SSE 流式、Tool Calling、Reasoning/Thinking 块与 Usage 统计（按日 JSONL 轻量落盘，零 SQLite）。
   - 承载 Wave 3 的 MCP Router（`/mcp/arbiter/hub/<agent>`）与记忆 MCP 端点，同时可支撑 Wave 1 独立旁聊抽屉的轻量/主力模型路由。
2. **供应商池、路由组 5 策略、粘性会话与无感 Failover**：
   - 首版全量支持主流 API Key 供应商（Anthropic / OpenAI / DeepSeek / OpenRouter / GLM / Kimi / 自定义兼容端点）与本地模型，支持连通性探活与模型别名映射；订阅号 OAuth 以插件化适配器接口预留并分批接入。
   - **路由组（Routing Groups）**：支持将多个供应商/账号/模型编组（如 `group/daily-coding`），完整对齐 Magpie 5 种路由策略：**`Smart`**（优先即将重置且有余量的节点）、**`Order`**（顺序主备）、**`Rotate`**（轮询）、**`Usage`**（最少使用优先）、**`Pace`**（按周期余量匀速分配）。
   - **会话粘性（Sticky Sessions）与亲和头**：同一会话固定粘在首次命中的上游账号并按需透传 `x-session-affinity` 等亲和头，最大化 Prompt Cache 命中率。
   - **自动 Failover 与熔断冷却**：上游返回 429 / 额度耗尽 / 5xx / 401/404 / 超时时自动冷却熔断并无缝切换路由组下一健康节点，Agent 侧无感不中断。
3. **意图路由、实时路由透视器与轻量中间件钩子**：
   - **意图路由（Intent Routing，可选开关）**：支持配置轻量分类模型，简单问题自动分流便宜/快速模型，复杂编码走主力模型。
   - **实时路由透视器（Live Inspector / Routing View）**：可视化展示每笔实时请求的来源 Agent、命中路由组、选中与跳过节点原因（限流/冷却/错误）、耗时、Token/缓存命中与估算费用。
   - **网关中间件钩子（Middleware）**：提供 `onRequest` / `onEvent` / `onResponse` 扩展钩子（复用 Arbiter 既有 `mlua` Luau 插件运行时或声明式规则，零外部 Bun 运行时依赖），支持请求改写、审计拦截与流式事件观测。
4. **双模式生命周期与凭据安全**：
   - 默认模式：网关随 Arbiter 启停，Arbiter 内部拉起的终端通过启动环境变量自动走网关，零污染外部终端；显式开启「全局接管本机配置」时提供「后台常驻 / 退出自动还原直连」防断网保护。
   - API Key / 敏感 Header 严禁写入明文日志或命令行参数，本地 `0600` 受限存储并支持接入系统钥匙串。

### Wave 5：跨设备端到端加密同步与备份
1. **同步范围与本机私有隔离**：
   - 同步：资源库五件套（Instructions/Rules / Skills / MCP 配置 / Memory 纯文件条目 / RTK 开关配置）、Wave 2 新增终端字体/配色主题与偏好设置、供应商与路由组、Agent 自定义定义与全局阶段路由、应用通用外观偏好。
   - 自动排除本机私有字段与派生缓存：工作区本地绝对路径（`root_path`/`cwd`）、单机可执行文件覆写路径、LSP 探测与版本缓存、ONNX 模型文件与本地向量派生缓存（同步后本机增量重建）、临时运行态、网关请求日志与终端历史。
2. **同步后端与端到端加密（E2EE）**：
   - 支持 **Git 私有仓（含 GitHub） / WebDAV / S3 兼容存储 / 本地加密包导入导出**，统一收口于「设置 → 同步与备份」。
   - 含 API Key / Token / 敏感环境变量的同步载荷必须在本地经主密码派生密钥（Argon2id + AES-256-GCM）加密后上传，严禁明文落入远端仓库或对象存储。
3. **增量合并与冲突处理**：
   - 记忆库纯文件条目按 UUID + `updated_at` + tombstone 软删除做双向增量合并，严禁整包覆盖导致多机记忆互相清空。
   - 其余配置/资产按条目级时间戳与内容 hash 比对；发生双端并发修改冲突时保留本地备份并弹出清晰 Diff 供选择（保留本地 / 采用远端 / 保留副本）；同步拉取完成后可一键或按策略重新触发资源库 Apply 生效。

---

## 三、代码影响面雷达

- **涉及子仓**：单一仓库 `arbiter/`（及 `openspec/specs/` 规范更新）。
- **核心 Crate 与模块**：
  - **新增 Crate / 内核模块**：
    - `crates/arbiter-library`（或 `crates/arbiter-plugin/src/library/`）：Instructions/Rules、Skills（含 Git/`skills.sh` 导入）、MCP、RTK 模型与 `applied_manifest` 受管追踪、多 Agent 原生配置适配器、保格式 JSON/TOML patcher（评估引入 `toml_edit`）、冲突检测与快照备份，以及完整记忆引擎（纯文件存储 + Digest 摘要编译 + 关键词/本地 ONNX 语义双路检索 + Distill 后台蒸馏与 Tidy 整理）；
    - `crates/arbiter-gateway`：本地异步 HTTP/SSE 代理服务器、OpenAI/Anthropic/Gemini 协议双向转换器、MCP Router 聚合枢纽（含 `alwaysLoad` 折叠与 Code Mode `run_code`）、路由组 5 策略与粘性会话/Failover 熔断、意图路由、Luau 轻量中间件钩子、实时路由透视器与按日 JSONL 账本；
    - `crates/arbiter-sync`（或合并入库内核）：E2EE 加密封装、Git/WebDAV/S3/本地包同步驱动、条目级增量合并与冲突解决器。
  - **现有 Crate 改造**：
    - `crates/arbiter-swarm/src/terminal.rs`：`TerminalSnapshot`、`TerminalSpan`、`PtyEventListener`、`extract_snapshot_rows`（修复 `zerowidth`、增加 OSC 8 hyperlink / 下划线细粒度样式）、`extract_grid_text_from_term`（宽字符选区起点边界对齐 + 保守智能跨行合并及原样复制模式）、`set_focused`（DEC 1004 Focus Reporting）、`resize`（传入像素宽高）、`OSC 7` 动态 `cwd`、`OSC 9;4` 进度状态、Shell Integration 零配置注入、`RIS` 重置终端、OSC 9/99/777/133 与 BEL 通知上报、Triggers 正则引擎统一及高吞吐读线程合帧节流；
    - `crates/arbiter-ctl/src/main.rs`：新增 `arbiter-ctl memory-mcp` stdio 入口及 `arbiter-ctl library ...` 管理子命令；
    - `crates/arbiter-plugin/src/`：`provider.rs`（新增内置 `mimo.toml` 与 `hermes.toml` 含安装/升级/卸载与 `is_builtin_provider_id`、为 13 个原生支持 Agent 预置可覆写的 `side_chat_command = "/btw"`、启动环境变量注入网关、Digest 上下文注入与原生配置路径映射）、`sessions.rs`（跨项目检索与摘要）、`usage.rs`（费用估算、趋势聚合、RTK 节省与网关账本融合）、`runtime.rs`（复用 Luau 运行时承载网关中间件钩子）；
    - `crates/arbiter-app/src/`：`main.rs`（顶栏瘦身、主画布视图路由、`⌘,` 与菜单跳转、通知铃铛与全局决策队列入口）、`workspace_rail.rs`（Paseo 视觉简化与底部固定功能入口）、`terminal_view.rs` & `swarm_view.rs`（鼠标全透传、Kitty Keyboard 协议编码、行级 shaping 缓存与非 ASCII/宽字符逐格 `col * cell_w` 对齐、Minimum Contrast 校正、下划线样式、反色光标、可配置字体/配色主题渲染、智能选词、跨行智能合并/原样复制与右键菜单入口、滚动防打断与回底策略、选区悬浮条/投递 Agent/导出只读编辑器、非活跃窗格变暗、多终端广播输入红框、防误关二次确认、Triggers 高亮、矩形列选区与多行粘贴防护）、`orca_overlays.rs`（补全项目名/工作区名/会话标题/输出摘要、同会话去噪、移除 `osascript` 系统通知）、`board/deliver_drawer.rs`（归档成功日志默认折叠、失败保留展开、归档后收起过时基准确认提示）、`ui_tokens.rs`（可切换终端配色主题与动态调色板）、Diff 行级批注与结构化回流 UI 模块、新增 `side_chat_drawer.rs`（选区悬浮操作条 + 多轮旁聊抽屉 + 原生 `/btw` 路由 + 一键回流主会话）、`settings_view.rs` / `library_view.rs` / `sessions_view.rs` / `usage_view.rs` / `gateway_inspector_view.rs`、`modals.rs` & `lsp_ui.rs`（拆出主内容区复用到设置中心）、`state.rs`（`AppNotification`/`DecisionQueueItem` 快照字段、`TerminalPrefsConfig` 智能跨行复制开关、兼容旧 `system_notifications` 字段）。
  - **既有 OpenSpec 规范影响**：
    - **需修订/扩展**：`openspec/specs/lsp-service-management/spec.md`（顶栏独立 LSP 按钮收归设置中心，保留代码视图工具栏徽章与设置入口告警角标）；`openspec/specs/terminal-interaction-and-emulation/spec.md`（同步扩展新增协议、渲染缓存、可配置字体/配色主题、最小对比度、OSC 7/9;4/133、广播输入与防误关等全部新增终端契约，保持既有终端能力零退化）。
    - **必须守住红线**：`openspec/specs/workspace-session-ui-simplification/spec.md`、`openspec/specs/agent-collab-transparency-and-naming/spec.md`、`openspec/specs/board-stage-workflow-and-delivery/spec.md`。

---

## 四、非目标范围 (Non-Goals)

1. 不做针对 Magpie 或其他第三方工具的数据迁移导入与卸载清理。
2. 记忆与网关账本不引入 SQLite 原生依赖（主存储统一采用轻量纯文件 Markdown/JSON/JSONL；ONNX 模型与向量索引按需下载/本地重建，不随同步上传）。
3. 网关中间件不强绑外部 Bun/Node 运行时（直接复用 Arbiter 既有 Luau 插件运行时或声明式规则）。
4. 不做 Paseo 的移动端 App / Web 远端控制与内置浏览器预览面板。
5. **不做 PTY 过度膨胀与高风险改造**：
   - 不做终端内嵌图片渲染协议（Sixel / Kitty Graphics Protocol / iTerm2 Inline Images）；
   - 不替换底层纯 Rust 终端引擎（维持 `alacritty_terminal` + `portable-pty` + `arbiter-pty-host` 跨平台架构，不引入 C++/Zig `libghostty` FFI 绑定）；
   - 不做 Warp 式劫持 readline 的底部块状富文本编辑器（防止破坏全屏 TUI 与各类 CLI 兼容性）；
   - 不做背景毛玻璃/图片/自定义 Shader 与内置 `tmux -CC` 协议控制模式。
6. 不重写 RTK 底层命令输出压缩解析器（直接复用/管理本机 `rtk` 二进制与各 Agent Hook）。
7. Wave 4 首版不强制一次性内置全部厂商的逆向订阅 OAuth 登录（先保证 API Key/本地模型网关稳定，OAuth 按独立适配器逐个迭代）。
8. 不改变看板 `需求 | 方案 | 开发 | BUG | 交付` 5 主 Tab 双栏架构与既有的 Arbiter PTY 宿主托管能力（仅对交付抽屉归档卡片的成功态日志与过时提示做轻量展示简化）。
9. 不做无法点击跳转回 Arbiter 会话的 `osascript` 系统级桌面通知。
10. 本阶段仅完成需求立项与方案定型，未启动或未超越既定流程修改业务代码（严格遵循后续方案评审与分波次开发流程）。

---

## 五、v2 修订验收标准

| # | 场景 | 前置条件 | 预期结果 |
| --- | --- | --- | --- |
| 1 | 终端中英混排输入/链接/IME 对齐 | 终端输出中文与英文混排、含带链接/样式切换的行并在中文后开启 IME 预编辑 | 中文与光标、IME 预编辑、跨 Span 链接之间无异常空白间隔，鼠标点击与框选列位准确 |
| 2 | 终端跨行复制智能合并与原样复制 | 终端内 TUI 将一句话自行折为两行且行尾无 `WRAPLINE`；另有代码块多行输出 | 默认 `⌘C` 将 TUI 自然语言软折行合并为一句并去除续行公共缩进；代码块/列表/命令提示符保留换行；右键或快捷键可执行「原样复制」，设置页支持开关 |
| 3 | 宽字符起点选区复制 | 选区起点落于全角汉字右半占位格 | 复制结果包含完整首字，不截断丢字 |
| 4 | 全局通知与决策队列上下文展示 | 存在多个均含「默认」工作区的不同项目及各自终端会话 | 通知与决策队列卡片清晰展示 `项目名 / 工作区名 · @agent` 与会话标题，正文为真实输出摘录或事件说明（不再重复显示「默认」），同会话连续完成事件合并去噪 |
| 5 | 下线不可跳转系统级通知 | 触发 Agent 完成或审批通知，检查系统与设置页 | 不再弹出 `osascript` 系统桌面通知；设置页移除「系统通知」开关；应用内铃铛点击瞬移、应用内轻弹窗与提示音正常工作 |
| 6 | 交付归档结果与前置提示简化 | 执行 OpenSpec 归档至成功（含失败对比场景） | 成功态默认折叠英文 CLI 原始日志，仅展示紧凑摘要、知识路径与同步计数，点击「查看日志」可展开；失败态默认展开错误；归档全部成功后自动收起过时的建树基准黄色提示并优化顶部说明 |

---

## 变更记录

| 版本 | 日期 | 变更说明 |
| --- | --- | --- |
| v1 | 2026-12-10 | 5 波次全量立项定稿（Paseo 布局、设置中心、Orca 交互、旁聊、PTY 强化、资源库、网关、同步） |
| v2 | 2026-12-11 | 需求变更探索定稿（rev 1，1A+2A+3A）：修复终端中英混排网格列对齐空白、增加终端跨行复制保守智能合并与原样复制、补全通知/决策队列会话上下文并下线不可跳转 `osascript` 系统通知、简化交付归档结果与过时提示展示 |
