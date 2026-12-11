# Paseo 极简布局、设置中心、Orca 交互、选区旁聊、PTY 原生级强化与类 Magpie 资源库/网关/同步

## Why / 需求概述

5 波次全量立项：Wave 1 落地 Paseo 极简布局、统一主画布设置中心（内置 Agent 新增 Xiaomi MiMo Code 与 Nous Hermes Agent）、会话/用量升级、Orca 三项交互（全局决策队列、Diff 行级批注回流、全局通知铃铛与一键瞬移，v2 补全项目/工作区/会话标题与有效摘要并移除不可跳转的 `osascript` 系统通知）、策略 A 会话选区旁聊（13 个支持 Agent 原生 /btw 优先，无原生/Shell/审批态/多轮场景自动兜底独立旁聊抽屉）及交付归档卡片展示简化（v2），并在 v3 修复 Worktree 下 `grok` 自动注入 `--add-dir` 导致会话创建失败无法发送消息的问题；Wave 2 全面对标原生终端强化 PTY 内核与渲染（v2 修正非 ASCII/宽字符网格列对齐渲染与跨行选区保守智能合并复制，v3 补齐行缓存上限与按需释放）；Wave 3 内建深度对齐 Magpie 的资源库 6 页签（仅保留「指令」暂移除「规则」、Skills、MCP Router/工具探测/`alwaysLoad`、零 SQLite 与零本地 ONNX 的纯文件 Memory 引擎、RTK 结构化 KPI、迁入「供应商与网关」作为第 6 页签，新增本机配置一键扫描导入并消灭全部裸 JSON 表单）；Wave 4 内置本地协议转换与路由网关（5 策略路由组、粘性会话、Failover、意图路由、Live Inspector、Luau 中间件，v3 按 B1 由 `arbiter-ctl` 单二进制承载网关服务端，主 GUI 仅留轻量控制客户端并治理轮询空转）；Wave 5 实现 E2EE 跨设备同步与增量合并。v3 同步落实安装包包体积与运行时内存全链路瘦身（A1 移除 `tract-onnx` + `tokenizers`、B1 网关单二进制承载与解析器去重、5 处运行时内存/缓存治理）。

## 孵化结论与需求细化

# Paseo 极简布局、统一设置中心、Orca 交互、选区旁聊、PTY 原生级强化与类 Magpie 资源库/网关/同步一体化

## 一、需求背景与已拍板决策

本次需求孵化目标是以 **Paseo** 为布局参考重构 Arbiter 界面与统一配置收口，吸收 **Orca** 的高价值多 Agent 交互机制并新增**会话选区触发旁聊（Side Chat）**能力，针对 **PTY 终端内核与渲染短板** 做原生级（对标 Ghostty / iTerm2）强化，同时独立内建深度对齐 **Magpie** UI/UX 与真实可用性的生产力能力（会话/Agent/用量增强、资源库 6 页签深度对齐、本地协议转换与路由网关、端到端加密跨设备同步），并治理包体积膨胀与运行时内存飙升及 `grok` 会话启动兼容问题。经代码库与 OpenSpec 规范调研及多轮确认，已拍板决策如下：

- **UI 布局与承载形态（v3：1-仅指令去规则 + 2A + 3A + 4B + 5-⌘, 直达通用）**：
  - 顶栏简化视觉层级，折叠侧栏时同步移除顶栏左侧孤立的齿轮按钮；
  - 左侧边栏展开态底部改为**单行等宽纯图标横向并排栏**（`h_flex` + Tooltip + 选中高亮 + 角标）：**「设置 (⚙)」单独固定置于最左侧**（不可取消，自带应用更新蓝点），右侧横向并排**最多 4 个可配置快捷图标**（可选池：`资源库`、`用量`、`Agent 配置`、`LSP 配置`、`会话管理`；默认固定 `资源库`、`用量`、`Agent`、`LSP`；在「设置 → 通用与外观」勾选排序与恢复默认）；当 `LSP` 未固定时，LSP Error 红点自动回退挂在固定「设置」图标；
  - 左侧边栏折叠态（`2A`）保留约 `42px` 宽 **Mini Icon Rail**：顶部为展开按钮，底部竖排展示固定「设置 (⚙)」+ 已固定的最多 4 项快捷图标（含 Tooltip、选中态与角标）；
  - **「供应商与网关」迁出设置中心，迁入「资源库」第 6 页签**；「会话管理」迁入设置中心；设置中心左侧主列表内嵌**全量 9 项分组**（`通用与外观`、`终端与快捷键`、`资源库`、`用量`、`会话管理`、`Agent 与协同`、`LSP 语言服务`、`同步与备份`、`关于与更新`），与顶层快捷入口共享同一套渲染组件；
  - **`⌘,` / `Ctrl+,`**（`5`）调整为打开「设置中心 → `SettingsSection::General`（通用与外观）」，macOS 菜单栏保留 `CLI / Agent 设置...`、`LSP 语言服务管理...`、`会话管理...` 等直达项。
- **Orca 三项高价值 Agent 交互增强 + 会话选区旁聊（Side Chat）**：
  - 引入全局决策队列（Decision Queue）、Diff 行级批注一键回流 Agent、全局通知铃铛（携带项目名、工作区名、会话标题与有效输出摘要及同会话去噪）+ 应用内轻弹窗/提示音 + 一键瞬移（下线无法点击跳转的 `osascript` 系统级通知）；
  - 新增**会话选区触发旁聊（Side Chat，策略 A）**：对 **13 个原生支持 `/btw` 的 Agent**（`agy`、`claude`、`codex`、`opencode`、`cursor-agent`、`copilot`、`qwen`、`kimi`、`kiro`、`droid`、`grok`、`mimo`、`hermes`）默认优先直通原生 `/btw`（零额外 Token 复用完整会话上下文与 Prompt Cache，并发前拦截 `WaitingApproval` 防误触）；对无原生支持的 Agent（如 `gemini`、`goose`、`cline`、`codebuddy`、`qodercli`、`iflow` 等）、`shell`、审批阻塞态或显式需要多轮追问的场景自动兜底至 **Arbiter 独立多轮旁聊抽屉**。
- **内置 Provider 清单扩展与 `grok` 启动修复**：
  - 在内置 AI CLI 清单中新增 **`mimo`（Xiaomi MiMo Code）** 与 **`hermes`（Nous Research Hermes Agent）**，同步纳入资源库配置适配与安装/升级命令支持。
  - **修复 `grok` Worktree 启动不发消息（v3）**：移除内置 `grok.toml` 的 `extra_dir_args = ["--add-dir", "{{dir}}"]`（`grok` 1.0.106 ACP `session/new` 拒绝 `additionalDirectories`，导致会话永远无 `session_id`、回车消息卡在队列），老配置启动时自动迁移清理且自检断言不再注入 `--add-dir`。
- **PTY 终端内核与原生级渲染强化**：在现有 `alacritty_terminal` + `portable-pty` + `arbiter-pty-host` 纯 Rust 架构上，补齐鼠标全透传、Kitty Keyboard Protocol（CSI u）、DEC 1004 Focus Reporting、OSC 8 原生超链接、OSC 7 实时 CWD 与零配置 Shell Integration（自动开启 OSC 7/133）、OSC 9;4 原生进度条、DEC 2026 防撕裂与合帧/行级 shaping 缓存（v3 收紧缓存上限、切换/隐藏工作区主动释放并合并连续非 ASCII/CJK 同样式整形）、BEL/OSC 9/99/777 通知直连铃铛、Minimum Contrast 最小对比度校正、智能词边界与 Smart Selection、跨行选区保守智能合并复制（含原样复制入口与开关）、选中片段投递 Agent/导出只读编辑器、滚动防打断与细粒度回底、防误关保护与 `RIS` 重置、非活跃窗格轻微变暗、多终端广播输入（红框防护）、自定义输出正则 Triggers、零宽组合字符修复、非 ASCII/宽字符/零宽组合格按终端网格列精确对齐（消除 CJK 步进差引发的空白与选区错位）、可配置字体族与配色主题、下划线全样式/反色光标与 macOS 原生选区/粘贴防护；明确不做终端内嵌图片（Sixel/Kitty Graphics）、C++/Zig `libghostty` FFI 绑定、Warp 式劫持 readline 富文本输入框、毛玻璃/Shader 与 `tmux -CC`。
- **资源库六页签深度对标 Magpie（v3 修订）**：
  - 资源库仅保留 **「指令（Instructions）」**，界面与导入/同步入口暂时移除「规则（Rules）」（底层既有 `rules/` 物理文件与 CLI 历史结构保留兼容不破坏），并全面重构 **指令 / Skills / MCP 路由器 / 记忆 / RTK 节省 / 供应商与网关** 6 大页签 UI 与真实可用性；
  - 贯穿 6 页签消灭全部裸 JSON `TextareaState`、分号/逗号复合手敲输入框与英文 enum 文本输入，新增 **本机现有 Agent 配置一键扫描并导入**（自动发现 `~/.claude/`、`~/.codex/`、`~/.gemini/`、`~/.grok/`、`~/.config/opencode/` 等已安装 Agent 的指令/技能/MCP）与图形化 Agent 多选芯片 + 真实落盘状态反馈；
  - 记忆引擎保持 **零 SQLite 依赖纯文件存储**，并按瘦身决策 **A1** 彻底移除本地 ONNX 向量引擎依赖，默认采用轻量词法/BM25（含作用域/类型/标签筛选与全表单化蒸馏设置），彻底避免 ~30–35 MB 二进制膨胀与 600 MB–1.2 GB 内存驻留；配套 `arbiter-ctl library ...` CLI 子命令。
- **本地网关与供应商池全面对齐 Magpie（v3：迁入资源库第 6 页签 + B1 单二进制承载）**：
  - 内置完整本地 HTTP/SSE 协议转换与路由网关（默认端口 `127.0.0.1:13425` 可自定义），在资源库第 6 页签以全图形化表单提供预设供应商模板、5 策略路由组（Smart/Order/Rotate/Usage/Pace）、粘性会话、Failover、意图路由、Live Inspector 入口、Luau 中间件选择器与常见 Agent 一键预设接管开关；
  - 按瘦身决策 **B1**：网关 HTTP / Luau 服务端仅由 **`arbiter-ctl`** 单二进制承载，`arbiter` GUI 主进程剥离 `arbiter-gateway` 服务端重依赖仅保留轻量 loopback 控制客户端；生命周期维持「默认环境变量注入零污染外部终端 + 显式全局接管（后台常驻或退出自动还原）」。
- **包体积与运行时内存全链路瘦身（v3，A1 + B1）**：
  - 通过 A1（去 `tract-onnx` + `tokenizers`）、B1（网关单二进制承载 + YAML/TOML/HTTP 栈去重）、取消未打开页签的网关 2s 轮询与资源库 10s 全盘定时扫描、复用单例轻量 HTTP client、收紧并按需清理终端整形缓存及离开全局画布后释放重型快照缓存，根治旧版对比实测的 +45.4 MB 包体积膨胀与运行期内存飙升。
- **跨设备同步与备份**：对齐 Magpie 同步体系，支持端到端加密（E2EE）跨设备配置同步（Git 私有仓 / WebDAV / S3 / 本地加密备份包），覆盖资源库（指令/Skills/MCP/Memory/RTK）、侧栏快捷入口偏好、终端字体/主题与偏好设置、供应商与路由组、Agent 偏好与阶段路由、应用设置，记忆与配置按条目级增量合并防止多机互清。
- **排期与推进方式**：按单一 OpenSpec 变更（`paseo-ui-settings-library-gateway-sync`）合包立项，内部拆分为 5 个波次顺序实现；不做针对 Magpie 私有数据库的迁移或卸载清理（仅按标准格式扫描导入本机已有 Agent 配置）；已由用户拍板定稿。

---

## 二、业务场景拆解与分波次验收口径

### Wave 1：Paseo 极简布局、主画布设置中心、会话/用量升级、Orca 交互、选区旁聊与 `grok` 兼容修复
1. **顶栏与侧栏瘦身（v3：1+4 横向底栏 + `42px` Mini Icon Rail）**：
   - 顶栏右侧移除常驻的 `用量`、`Agent`、`LSP`、`主题切换` 按钮及重复的侧栏折叠按钮，折叠侧栏时亦不展示孤立的顶栏设置齿轮，仅保留高频「全局搜索 (`⌘P`)」、全局通知铃铛、全局决策队列徽标与按需状态提示（如更新/异常角标）；中部保持清晰的主视图切换（`终端` / `看板` / `文件`）。
   - 左侧边栏弱化嵌套边框与小字噪音，保留既有 Spec 红线（活跃行常驻 `@agent_name`、Tooltip 首行格式、按创建时间倒序）。
   - **展开态底部快捷栏（3A）**：改为**单行等宽纯图标横向并排栏**（附 Tooltip、选中背景高亮与角标，适配 `180px` 最小侧栏不截断）：**「设置 (⚙)」独立提取并固定在最左侧**（不可取消，含应用更新蓝点），右侧横向并排**最多 4 项可配置快捷图标**（可选池：`资源库`、`用量`、`Agent 配置`、`LSP 配置`、`会话管理`；默认固定 `资源库`、`用量`、`Agent`、`LSP`）；当 `LSP` 未固定时，LSP Error 红点自动回退挂在固定「设置」图标上。
   - **折叠态 Mini Icon Rail（2A）**：侧栏收起后保留约 `42px` 极窄左侧图标栏：顶部放置「展开侧边栏」按钮，底部竖排展示固定「设置 (⚙)」与已固定的最多 4 项快捷图标（含 Tooltip、选中态与角标）。
2. **主画布统一「设置中心」（v3：全量 9 项内嵌 + `⌘,` 直达通用）**：
   - **左侧主列表内嵌全量 9 项分组**，直接在设置中心右侧切换渲染（与顶层快捷图标共用同一套内容渲染组件，无论侧栏取消固定哪一项，设置中心内均可完整到达）：`通用与外观`（主题、字号、自动保存、侧栏偏好、「侧栏底部快捷入口（最多 4 项）」勾选排序配置与恢复默认、应用内通知弹窗与提示音开关，移除不可跳转的系统通知开关）、`终端与快捷键`（主字体族、Nerd Font/CJK 回退、字号/行高/连字、终端配色主题、最小对比度阈值、光标样式与闪烁、Option as Meta、选中即复制、「智能合并跨行复制」开关[默认开启]、滚动回底策略、Triggers 规则等）、`资源库`（内含 6 页签：`指令` / `Skills` / `MCP` / `记忆` / `RTK` / `供应商与网关`）、`用量`、`会话管理`（新迁入）、`Agent 与协同`（原 CLI 管理 + OpenSpec 引擎 + 全局 3 槽位路由 + 绑定供应商/资源库联动状态；内置 Provider 清单新增 `mimo` 与 `hermes`，支持各 Provider 在 `provider.toml` 配置可覆写的 `side_chat_command`）、`LSP 语言服务`（完整迁入原独立 LSP 管理中心且保持并发任务与隔离目录不退化）、`同步与备份`、`关于与更新`。「供应商与网关」从设置中心迁出，作为资源库第 6 页签。
   - **`⌘,` / `Ctrl+,`**（`5`）打开「设置中心 → `通用与外观`」；macOS 菜单栏独立保留 `CLI / Agent 设置...`、`LSP 语言服务管理...`、`会话管理...` 等直达项；代码视图工具栏 LSP 徽章保留直达「LSP 语言服务」及实时 Error 告警可见性；退出主画布设置/资源库/用量/会话视图时按需释放重型快照缓存。
3. **会话中心与用量页升级（v3：用量清理 + 会话入设置）**：
   - 将原原生会话管理收口至设置中心「会话管理」内嵌（并支持可选固定至侧栏底栏直达），支持跨项目/当前工作区筛选、按 Agent/关键词/时间过滤、会话元信息预览、一键恢复打开与批量管理。
   - 将原用量弹窗升级为全画布「用量」视图（可通过底栏或「设置 → 用量」进入），保留「按需点击查余量（绝不主动轮询）」红线，补齐费用估算（内置可编辑模型单价表）、按日/按项目聚合、Gemini/OpenCode 账本补充、结构化 RTK 累计节省卡片（**v3 清除原始 JSON 字符串打印与残留的“尚未接入 RTK 采集”矛盾占位提示**），并在 Wave 4 接入网关实时账本与路由透视器。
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
7. **`grok` Worktree 启动参数兼容修复（v3 新增）**：
   - 内置 `grok` 提供方配置移除不支持的额外工作目录参数（不再在 Worktree 下自动传入额外目录标志），解决 `grok` 会话创建报错导致无 `session_id`、在终端输入消息按回车无法发送的问题；
   - 启动加载既有用户级 `grok` 配置时，自动识别并清理遗留的额外工作目录参数配置并写回，使升级用户无需手动改文件即可恢复使用，同时在启动自检中校验 `grok` 启动参数不含该额外目录标志。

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
   - **零宽组合字符修复 & 网格列对齐渲染 & 行级 Shaping 缓存（v2/v3 修订）**：修复 `extract_snapshot_rows` 遗漏 `cell.zerowidth()` 导致的组合字符/Emoji ZWJ 截断；保留 `TerminalSpan` 合并与行级 `ShapedLine` LRU 缓存以维持高吞吐刷屏低 CPU 占用，并在渲染整形阶段改为「连续 ASCII 合并整形 + 相邻同样式非 ASCII/CJK 字符整段合并整形（按实际 `col * cell_w` 锚定定位）」——既解决 CJK 回退字体步进窄于双列宽 `2 * cell_w` 所导致的跨 Span、光标、IME 预编辑空白与点击列错位，又大幅减少逐字独立 `ShapedLine` 带来的内存膨胀（v3）；单终端行缓存上限收紧至合理范围（如 256~512 行）并在终端隐藏或切换工作区时主动清理非可见终端缓存。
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

### Wave 3：资源库 6 页签深度对标 Magpie（UI 交互与真实可用重构，v3）
1. **统一资产仓库、扫描导入与按需刷新机制（`~/.arbiter/library/`）**：
   - **全面消除非结构化主交互**：6 大页签彻底消灭裸 JSON 文本框、逗号/分号复合手敲输入框、英文 enum 手敲框与手写 YAML Frontmatter 头；
   - **本机已有配置一键扫描并导入**：新增本机 Agent 配置自动扫描发现能力（覆盖 `~/.claude/`、`~/.codex/`、`~/.gemini/`、`~/.grok/`、`~/.config/opencode/` 等已安装 Agent 的指令文档、Skills、MCP Server），提供扫描结果预览勾选与一键导入资源库；
   - **图形化 Agent 多选芯片 + 落盘闭环**：统一展示支持目标 Agent 及本机已安装态，保存/同步后逐 Agent 明确反馈实际写入路径、成功/跳过/冲突状态；
   - **按需刷新禁止后台空转**：取消未打开资源库时后台每 10 秒全盘定时扫描所有项目的逻辑，改为进入资源库页签、显式触发操作或应用重新聚焦时按需刷新；
   - 保持既有外科技工同步引擎与安全契约：`library_applied.json` 精准追踪围栏块与受管键、快照备份、幂等写盘、同名冲突显式处理（跳过/接管/改名）、覆盖 `mimo` 与 `hermes`、配套 `arbiter-ctl library ...` CLI 子命令。
2. **6 大页签全面对标 Magpie 重构（`指令` / `Skills` / `MCP` / `记忆` / `RTK` / `供应商与网关`）**：
   - **① 指令（Instructions，暂移除「规则」）**：
     - 页签精简命名为「指令」，暂时移除「规则（Rule）」按钮、表单与展示概念（底层既有 `rules/` 目录及历史数据不作破坏性删除，待后续按需另立需求再行设计）；
     - 改为 **Master-Detail 左右分栏布局**：左侧展示搜索框、作用域筛选（全局 / 当前项目）及指令列表卡片（启用开关、优先级徽章、同步状态、目标 Agent 芯片、预期落盘路径提示）；右侧提供结构化编辑器（标题 Input、启用 Toggle、优先级数字步进、可视化 9 大 Agent 多选芯片含全选/仅已安装/清空、Markdown 正文编辑与预览、系统文件选择器 `cx.prompt_for_paths` 导入、保存与一键同步）。
   - **② Skills（技能目录）**：
     - 统一本地技能仓（`~/.arbiter/library/skills/`）管理 `SKILL.md` 及脚本资源；UI 采用 **卡片网格 + 详情/编辑面板**，结构化编辑 `技能名称`（kebab-case 实时校验，编辑态只读）、`简短描述`、`触发说明`、`目标 Agent 多选芯片`（按作用域自动过滤支持 Skill 的 Agent）与正文，由系统自动拼装/回写合法 YAML Frontmatter；
     - 支持**本机已有 Skill 一键扫描导入**、**本地目录系统选择器导入**、**Git / `skills.sh` URL 导入**与单技能分发/启停开关。
   - **③ MCP 路由器（对齐 Magpie MCP Router + 实时探测 + `alwaysLoad` 图形化）**：
     - 清晰分段切换 **「直写各 Agent 配置」** 与 **「MCP Router 统一路由」**（由本地网关暴露 `/mcp/arbiter/hub/<agent>` 与通用 `/mcp/arbiter/hub`，聚合池化 MCP Server）；
     - **结构化 Server 表单**：按 `Stdio` / `SSE` / `Streamable HTTP` 动态切换字段（`Stdio`：命令、参数列表增删行、环境变量 `KEY=VALUE` 增删表；`HTTP/SSE`：URL、请求头 KV 表），配可视化目标 Agent 多选芯片（含 `public-sandbox` 说明）；可选保留从 JSON 粘贴导入辅助，不再作主编辑器；
     - **真实连接探测与逐工具 `alwaysLoad` 复选框**：支持一键连接测试并握手发现 Server 暴露的真实 Tools 列表（名称与描述），支持展开 Server 查看 Tool 清单并以图形化复选框单独勾选高频核心工具设为 `alwaysLoad`（透传 `_meta` 展开），其余工具默认按需折叠（`find_tools` / `call_tool`）并保留 **Code Mode (`run_code`)**，一键同步各已接管 Agent 并核验 Hub 配置状态。
   - **④ 记忆（Memory，零 SQLite 且按 A1 移除本地 ONNX）**：
     1. **纯文件主存储与筛选视图**：存放在 `~/.arbiter/library/memories/`（zero-SQLite 纯文件，含 `id` / `scope(global|project|agent)` / `kind` / `tags` / `updated_at` / `deleted_at`）；`profile / preference / rule` 默认归 `global`，`fact / reference / procedure / episode` 默认归当前 `project`。列表页提供关键词搜索、作用域切换、类型（kind）筛选芯片与标签（tags）过滤芯片；新增/编辑表单采用 **中文下拉选择 kind + 标签芯片输入器**。
     2. **MCP 工具与 Digest 摘要注入**：内置 `arbiter-ctl memory-mcp`（stdio）及 `/mcp/arbiter/memory` 端点，自动注册到启用 Agent，暴露 `memory_search`（`alwaysLoad`）、`memory_save`、`memory_forget`、`memory_context`；按固定预算编译 Digest 摘要自动注入会话初始上下文。
     3. **轻量纯词法/BM25 检索引擎（A1 拍板）**：彻底移除 `tract-onnx` 与 `tokenizers` 本地推理引擎（消除 ~30–35 MB 包膨胀与 600 MB–1.2 GB 内存驻留），统一采用零依赖分词、词项权重与 BM25 算法进行多字段精确召回（后续如需语义向量仅以可选外部 Embedding API 扩展）。
     4. **全表单化后台蒸馏（Distill）与整理（Tidy）**：彻底消灭蒸馏 JSON 文本框，改为结构化表单（启用后台自动蒸馏开关、触发周期、蒸馏模型/Provider 选择、每日 Token 预算与次数上限、「立即执行蒸馏」按钮及最近一次执行日志/结果摘要展示），支持审阅与撤销。
   - **⑤ RTK（命令输出压缩，结构化 KPI 面板）**：
     - 探测本机 `rtk` 二进制与版本（未安装时给出清晰安装指令与「重新检测」按钮，配套 `arbiter-ctl library rtk` 诊断）；
     - 解析 `rtk gain --format json` 真实指标字段（`summary.total_commands`、`total_input`、`total_output`、`total_saved`、`avg_savings_pct`、`total_time_ms`、`avg_time_ms`），渲染 **4 张 KPI 指标卡 + 输入/输出节省对比条**，并统一复用至「用量」页，清除原有裸 JSON 与矛盾占位；
     - 按 Agent 一键开关受管 `PreToolUse` Hook（覆盖 Antigravity `hooks.json`、Claude、Codex、Gemini、Cursor 等）与配套压缩规则，纳入 `library_applied.json` 可干净撤销。
   - **⑥ 供应商与网关（从设置中心迁入资源库第 6 页签，全面表单化）**：
     - 彻底消除原有两大块全量 JSON 编辑框，以图形化组件承接服务启停与端口状态条、**预设供应商模板库 + 结构化凭据表单**（节点 ID、协议、模型、API Root、认证方式 `ApiKey`/`Local`/`OAuth`、API Key 直接加密写入受限凭据库、单节点连通测试）、**5 策略可视化路由组**（`Smart`/`Order`/`Rotate`/`Usage`/`Pace` 单选 + 上游节点勾选排序与权重）、**意图路由与 Luau 中间件选择器**、**常见 Agent 一键预设接管开关卡片**（告别手写 JSON Pointer）及 **Live Inspector 入口**；高级原始 JSON 仅保留可选只读诊断导出，不再作主编辑方式。

### Wave 4：本地协议转换与路由网关（`crates/arbiter-gateway`，B1 单二进制承载）
1. **本地代理、全协议双向翻译与 B1 进程解耦**：
   - **单二进制承载网关服务端（B1）**：网关 HTTP/SSE 协议转换、路由调度与 Luau 中间件完整服务端引擎仅静态链接并运行于 **`arbiter-ctl`** 子进程；`arbiter` 主 GUI 进程剥离 `arbiter-gateway` 服务端引擎与重依赖，仅保留轻量本机 loopback HTTP 控制与状态客户端；控制客户端复用全局单例 HTTP Client，移除每次探活重复新建进程监控对象与客户端实例的问题，网关未启动且未打开相关页签时不做高频 2 秒空转轮询。
   - 绑定 `127.0.0.1:<可配置端口>`（默认 `13425`，可自定义）；入站支持 OpenAI Chat Completions (`/v1/chat/completions`)、OpenAI Responses (`/v1/responses`)、Anthropic Messages (`/v1/messages`)、Gemini GenerateContent；出站对接 OpenAI 兼容、Anthropic 原生、Gemini 原生及本地模型（Ollama / LM Studio），完整转换 SSE 流式、Tool Calling、Reasoning/Thinking 块与 Usage 统计（按日 JSONL 轻量落盘，零 SQLite）；同时承载 Wave 3 的 MCP Router（`/mcp/arbiter/hub/<agent>`）与记忆 MCP 端点及 Wave 1 独立旁聊抽屉路由。
2. **供应商池、路由组 5 策略、粘性会话与无感 Failover**：
   - 首版全量支持主流 API Key 供应商（Anthropic / OpenAI / DeepSeek / OpenRouter / GLM / Kimi / Grok / 本地 Ollama / 自定义兼容端点）与本地模型，支持预设模板、连通性探活与模型别名映射；订阅号 OAuth 以插件化适配器接口预留并分批接入。
   - **路由组（Routing Groups）**：支持将多个供应商/账号/模型编组（如 `group/daily-coding`），完整对齐 Magpie 5 种路由策略：**`Smart`**（优先即将重置且有余量的节点）、**`Order`**（顺序主备）、**`Rotate`**（轮询）、**`Usage`**（最少使用优先）、**`Pace`**（按周期余量匀速分配）。
   - **会话粘性（Sticky Sessions）与亲和头**：同一会话固定粘在首次命中的上游账号并按需透传 `x-session-affinity` 等亲和头，最大化 Prompt Cache 命中率。
   - **自动 Failover 与熔断冷却**：上游返回 429 / 额度耗尽 / 5xx / 401/404 / 超时时自动冷却熔断并无缝切换路由组下一健康节点，Agent 侧无感不中断。
3. **意图路由、实时路由透视器与轻量中间件钩子**：
   - **意图路由（Intent Routing，可选开关）**：支持配置轻量分类模型，简单问题自动分流便宜/快速模型，复杂编码走主力模型。
   - **实时路由透视器（Live Inspector / Routing View）**：可视化展示每笔实时请求的来源 Agent、命中路由组、选中与跳过节点原因（限流/冷却/错误）、耗时、Token/缓存命中与估算费用。
   - **网关中间件钩子（Middleware）**：提供 `onRequest` / `onEvent` / `onResponse` 扩展钩子（在网关载体进程中复用 Luau 运行时或声明式规则，零外部 Bun 运行时依赖），支持请求改写、审计拦截与流式事件观测。
4. **双模式生命周期与凭据安全**：
   - 默认模式：Arbiter 内部拉起的终端通过启动环境变量按需自动连接并拉起本地网关，零污染外部终端；显式开启「全局接管本机配置」时提供「后台常驻 / 退出自动还原直连」防断网保护。
   - API Key / 敏感 Header 严禁写入明文日志或命令行参数，本地 `0600` 受限存储并支持接入系统钥匙串。

### Wave 5：跨设备端到端加密同步与备份
1. **同步范围与本机私有隔离**：
   - 同步：资源库资产（指令 / Skills / MCP 配置 / Memory 纯文件条目 / RTK 开关配置）、侧栏底部快捷入口配置、Wave 2 新增终端字体/配色主题与偏好设置、供应商与路由组、Agent 自定义定义与全局阶段路由、应用通用外观偏好。
   - 自动排除本机私有字段与派生缓存：工作区本地绝对路径（`root_path`/`cwd`）、单机可执行文件覆写路径、LSP 探测与版本缓存、本地构建与临时派生索引缓存、临时运行态、网关请求日志与终端历史。
2. **同步后端与端到端加密（E2EE）**：
   - 支持 **Git 私有仓（含 GitHub） / WebDAV / S3 兼容存储 / 本地加密包导入导出**，统一收口于「设置 → 同步与备份」。
   - 含 API Key / Token / 敏感环境变量的同步载荷必须在本地经主密码派生密钥（Argon2id + AES-256-GCM）加密后上传，严禁明文落入远端仓库或对象存储。
3. **增量合并与冲突处理**：
   - 记忆库纯文件条目按 UUID + `updated_at` + tombstone 软删除做双向增量合并，严禁整包覆盖导致多机记忆互相清空。
   - 其余配置/资产按条目级时间戳与内容 hash 比对；发生双端并发修改冲突时保留本地备份并弹出清晰 Diff 供选择（保留本地 / 采用远端 / 保留副本）；同步拉取完成后可一键或按策略重新触发资源库 Apply 生效。

### 跨波次专项：安装包体积与运行时内存全链路瘦身（v3 新增，A1 + B1）
1. **消除二进制膨胀（目标回落至瘦身前基线水位，消除约 40–50 MB 冗余增长）**：
   - **A1 移除 ONNX 推理依赖**：彻底删除 `tract-onnx` 与 `tokenizers` 依赖及其双二进制重复静态链接；
   - **B1 网关单二进制承载**：将完整网关服务端（HTTP/SSE/Luau/MCP Router 运行时）收口于 `arbiter-ctl` 单份承载，`arbiter` GUI 剥离网关服务端依赖仅留轻量本机控制调用；
   - **依赖去重与 Release 裁剪**：清理重复的 YAML/TOML 解析器与多套冗余 HTTP 客户端，校验 Release 编译符号剥离（`strip`）生效。
2. **治理 5 处运行时内存飙升与后台空转**：
   - 取消 `tract-onnx` 常驻全局模型静态内存（立减 600 MB–1.2 GB 潜在峰值）；
   - 控制终端行级整形缓存上限并在隐藏/切换工作区时主动清理，相邻同等样式非 ASCII/CJK 字符整段合并整形减少 `ShapedLine` 实例膨胀；
   - 取消网关未启动/未打开页签时的 2 秒后台空转轮询，复用全局单例 HTTP client 且不在每次探活新建系统进程监视器；
   - 取消资源库未打开时的 10 秒后台全盘扫描，改为按需刷新；
   - 退出全画布设置/资源库/用量/会话视图时主动清理重型视图缓存。

---

## 三、代码影响面雷达

- **涉及子仓**：单一仓库 `arbiter/`（及 `openspec/specs/` 规范更新）。
- **核心 Crate 与模块**：
  - **新增 / 重构 Crate 与内核模块**：
    - `crates/arbiter-library`（或 `crates/arbiter-plugin/src/library/`）：Instructions（UI/同步仅保留指令，物理 `rules/` 保留兼容）、Skills（含本机扫描、目录选择与 Git/`skills.sh` 导入）、MCP（含本机配置扫描导入、真实连接/Tools 探测与逐工具 `alwaysLoad`）、RTK（`rtk gain --format json` 真实结构解析）与 `applied_manifest` 受管追踪、多 Agent 原生配置适配器、保格式 JSON/TOML patcher（去重多余 YAML/TOML 解析器）、冲突检测与快照备份，以及轻量记忆引擎（纯文件存储 + Digest 摘要编译 + 零 ONNX 纯词法/BM25 检索 + Distill 后台蒸馏与 Tidy 整理，彻底移除 `tract-onnx` 与 `tokenizers`）；
    - `crates/arbiter-gateway`：按 B1 将本地异步 HTTP/SSE 代理、协议双向转换、MCP Router 聚合枢纽（含 `alwaysLoad` 折叠与 Code Mode `run_code`）、路由组 5 策略与粘性会话/Failover 熔断、意图路由、Luau 轻量中间件钩子、实时路由透视器及按日 JSONL 账本封装为独立服务端能力，仅由 `arbiter-ctl` 静态链接宿主运行；控制客户端侧复用全局单例轻量 HTTP Client，移除高频进程监视器重建；
    - `crates/arbiter-sync`：E2EE 加密封装、Git/WebDAV/S3/本地包同步驱动、条目级增量合并与冲突解决器。
  - **现有 Crate 改造**：
    - `Cargo.toml` & 各子包清单：剥离 `tract-onnx`/`tokenizers`，从 `arbiter-app` 与 `arbiter-plugin` 剥离 `arbiter-gateway` 服务端重依赖，统一与去重重复 YAML/TOML/HTTP 栈并核查 Release `strip` 配置；
    - `crates/arbiter-swarm/src/terminal.rs`：`TerminalSnapshot`、`TerminalSpan`、`PtyEventListener`、`extract_snapshot_rows`（修复 `zerowidth`、增加 OSC 8 hyperlink / 下划线细粒度样式）、`extract_grid_text_from_term`（宽字符选区起点边界对齐 + 保守智能跨行合并及原样复制模式）、`set_focused`（DEC 1004 Focus Reporting）、`resize`（传入像素宽高）、`OSC 7` 动态 `cwd`、`OSC 9;4` 进度状态、Shell Integration 零配置注入、`RIS` 重置终端、OSC 9/99/777/133 与 BEL 通知上报、Triggers 正则引擎统一及高吞吐读线程合帧节流；
    - `crates/arbiter-ctl/src/main.rs`：单份承载网关守护服务启动与控制、新增 `arbiter-ctl memory-mcp` stdio 入口及 `arbiter-ctl library ...` 管理子命令；
    - `crates/arbiter-plugin/src/`：`provider.rs`（新增内置 `mimo.toml` 与 `hermes.toml` 含安装/升级/卸载与 `is_builtin_provider_id`、为 13 个原生支持 Agent 预置可覆写的 `side_chat_command = "/btw"`、**移除 `grok` 的 `--add-dir` 配置并在加载老配置时自动迁移清理**、启动环境变量注入网关、Digest 上下文注入与原生配置路径映射）、`sessions.rs`（跨项目检索与摘要）、`usage.rs`（费用估算、趋势聚合、RTK 节省与网关账本融合）；
    - `crates/arbiter-app/src/`：`main.rs`（顶栏瘦身并移除折叠态孤立齿轮、折叠态渲染 `42px` Mini Icon Rail、主画布视图路由、`⌘,` 默认打开 `General`、Escape 与菜单精确路由、通知铃铛与全局决策队列入口）、`workspace_rail.rs`（`render_global_footer` 重构为最左固定设置 + 右侧最多 4 项自选纯图标横向并排、角标回退降级与 `render_collapsed_workspace_rail`）、`terminal_view.rs` & `swarm_view.rs`（鼠标全透传、Kitty Keyboard 协议编码、行级 shaping 缓存上限收紧/失活清理与相邻同样式非 ASCII/CJK 合并整形、Minimum Contrast 校正、下划线样式、反色光标、可配置字体/配色主题渲染、智能选词、跨行智能合并/原样复制与右键菜单入口、滚动防打断与回底策略、选区悬浮条/投递 Agent/导出只读编辑器、非活跃窗格变暗、多终端广播输入红框、防误关二次确认、Triggers 高亮、矩形列选区与多行粘贴防护）、`orca_overlays.rs`（补全项目名/工作区名/会话标题/输出摘要、同会话去噪、移除 `osascript` 系统通知）、`board/deliver_drawer.rs`（归档成功日志默认折叠、失败保留展开、归档后收起过时基准确认提示）、`ui_tokens.rs`（可切换终端配色主题与动态调色板）、Diff 行级批注与结构化回流 UI 模块、新增 `side_chat_drawer.rs`（选区悬浮操作条 + 多轮旁聊抽屉 + 原生 `/btw` 路由 + 一键回流主会话）、`settings_view.rs`（9 项全量内嵌导航、「通用与外观」1+4 快捷栏勾选排序与恢复默认、退出全局画布主动释放大缓存）、`library_view.rs` / `gateway_settings.rs` / `gateway_inspector_view.rs` / `sessions_view.rs` / `usage_view.rs` / `lsp_ui.rs` / `code_view.rs`（6 页签 Magpie 对标全表单化重构、取消 10s 常驻扫描与无条件 2s 网关轮询、清理 `usage_view.rs` 裸 JSON 与死占位）、`self_check.rs`（新增 `grok` 不含 `--add-dir` 自检断言）、`state.rs`（`AppPrefsConfig::rail_pinned_entries`、`GlobalCanvasView`、`SettingsSection`、`LibraryTab`、`TerminalPrefsConfig` 与旧字段兼容）。
  - **既有 OpenSpec 规范影响**：
    - **需修订/扩展**：`openspec/specs/lsp-service-management/spec.md`（顶栏独立 LSP 按钮收归设置中心，保留代码视图工具栏徽章与设置入口告警角标）；`openspec/specs/terminal-interaction-and-emulation/spec.md`（同步扩展新增协议、渲染缓存、可配置字体/配色主题、最小对比度、OSC 7/9;4/133、广播输入与防误关等全部新增终端契约，保持既有终端能力零退化）。
    - **必须守住红线**：`openspec/specs/workspace-session-ui-simplification/spec.md`、`openspec/specs/agent-collab-transparency-and-naming/spec.md`、`openspec/specs/board-stage-workflow-and-delivery/spec.md`。

---

## 四、非目标范围 (Non-Goals)

1. 不做针对 Magpie 或其他第三方工具私有数据库的数据迁移导入与卸载清理（资源库仅支持扫描导入本机现有 Agent 目录下的标准指令、Skills 与 MCP 配置文件）。
2. 记忆与网关账本不引入 SQLite 原生依赖，且不内嵌本地 ONNX 推理引擎或本地向量模型权重文件（记忆主存储统一采用纯文件 + 轻量词法/BM25 检索；后续如需语义检索仅作为可选外部 Embedding API 扩展）。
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

## 五、v2 / v3 修订验收标准

| # | 场景 | 前置条件 | 预期结果 |
| --- | --- | --- | --- |
| 1 | 终端中英混排输入/链接/IME 对齐 | 终端输出中文与英文混排、含带链接/样式切换的行并在中文后开启 IME 预编辑 | 中文与光标、IME 预编辑、跨 Span 链接之间无异常空白间隔，鼠标点击与框选列位准确 |
| 2 | 终端跨行复制智能合并与原样复制 | 终端内 TUI 将一句话自行折为两行且行尾无 `WRAPLINE`；另有代码块多行输出 | 默认 `⌘C` 将 TUI 自然语言软折行合并为一句并去除续行公共缩进；代码块/列表/命令提示符保留换行；右键或快捷键可执行「原样复制」，设置页支持开关 |
| 3 | 宽字符起点选区复制 | 选区起点落于全角汉字右半占位格 | 复制结果包含完整首字，不截断丢字 |
| 4 | 全局通知与决策队列上下文展示 | 存在多个均含「默认」工作区的不同项目及各自终端会话 | 通知与决策队列卡片清晰展示 `项目名 / 工作区名 · @agent` 与会话标题，正文为真实输出摘录或事件说明（不再重复显示「默认」），同会话连续完成事件合并去噪 |
| 5 | 下线不可跳转系统级通知 | 触发 Agent 完成或审批通知，检查系统与设置页 | 不再弹出 `osascript` 系统桌面通知；设置页移除「系统通知」开关；应用内铃铛点击瞬移、应用内轻弹窗与提示音正常工作 |
| 6 | 交付归档结果与前置提示简化 | 执行 OpenSpec 归档至成功（含失败对比场景） | 成功态默认折叠英文 CLI 原始日志，仅展示紧凑摘要、知识路径与同步计数，点击「查看日志」可展开；失败态默认展开错误；归档全部成功后自动收起过时的建树基准黄色提示并优化顶部说明 |
| 7 | 侧栏 1+4 横向底栏与折叠 Mini Icon Rail | 处于默认（`资源库`/`用量`/`Agent`/`LSP`）及自定义（如取消固定 `LSP`）配置，切换侧栏展开与折叠态 | 展开态底部最左固定「设置 (⚙)」，右侧最多 4 项纯图标横向等宽排列且不换行截断；取消固定 `LSP` 时 LSP Error 红点自动挂回「设置」图标；折叠态展示 `42px` Mini Icon Rail（顶展开 + 底竖排设置及已固定图标），顶栏无孤立齿轮 |
| 8 | 设置中心全量 9 项内嵌与 `⌘,` 路由 | 触发 `⌘,` / `Ctrl+,` 或点击侧栏底栏/设置左导航各分组 | `⌘,` 默认直达「设置 → 通用与外观」；左侧主列表完整包含 9 项（含嵌入的「资源库」「用量」「会话管理」「Agent 与协同」「LSP 语言服务」）；「供应商与网关」不再位于设置中心主导航而是位于资源库第 6 页签 |
| 9 | 资源库去规则与全图形化表单、本机扫描导入 | 打开「设置 → 资源库」各页签（含本机已安装 Claude/Codex/Grok 等 Agent 配置） | 第 1 页签仅保留「指令」无「规则」按钮与表单；全程无裸 JSON/逗号复合输入框；点击「扫描本机配置」可发现并预览导入现有指令、Skills 与 MCP；保存后清晰提示各目标 Agent 写入路径与状态 |
| 10 | MCP 工具探测、`alwaysLoad` 与记忆筛选/蒸馏表单 | 配置 MCP 服务、记忆条目与蒸馏策略 | MCP 可按 `Stdio`/`HTTP(SSE)` 表单配置，点击探测展示真实 Tools 列表并支持逐 Tool 勾选 `alwaysLoad`；记忆支持类型/作用域/标签筛选与中文 kind 下拉、全表单化蒸馏配置；全程无 SQLite 与 ONNX 依赖 |
| 11 | RTK 结构化 KPI 与用量页清理、供应商与网关迁入 | 打开「资源库 → RTK / 供应商与网关」及「用量」页 | RTK 展示结构化 KPI 卡片与输入/输出对比条及 Hook 开关，「用量」页不再出现裸 JSON 与「尚未接入 RTK 采集」矛盾占位；「供应商与网关」第 6 页签全程使用预设模板、5 策略可视化路由组与接管开关卡片配置 |
| 12 | 包体积与运行时内存、空转治理 | Release 构建安装包对比及应用待机/切换工作区/运行网关前后观测 | 安装包去除 `tract-onnx`/`tokenizers` 且网关仅由 `arbiter-ctl` 承载，体积回落显著；未开网关与资源库时无 2s/10s 轮询空转与 `sysinfo` 重建；切出全局画布与隐藏终端后内存稳定不飙升 |
| 13 | `grok` Worktree 启动与终端回车发送 | 在 Worktree 工作区内启动 `grok` 终端，输入文本或斜杠命令按回车 | `grok` 启动参数不含 `--add-dir`（既有遗留配置自动清理），会话创建成功，输入消息按回车可正常发送并收到响应 |

---

## 变更记录

| 版本 | 日期 | 变更说明 |
| --- | --- | --- |
| v1 | 2026-12-10 | 5 波次全量立项定稿（Paseo 布局、设置中心、Orca 交互、旁聊、PTY 强化、资源库、网关、同步） |
| v2 | 2026-12-11 | 需求变更探索定稿（rev 1，1A+2A+3A）：修复终端中英混排网格列对齐空白、增加终端跨行复制保守智能合并与原样复制、补全通知/决策队列会话上下文并下线不可跳转 `osascript` 系统通知、简化交付归档结果与过时提示展示 |
| v3 | 2026-12-11 | 需求变更定稿（rev 2，7 项全量拍板）：左栏 1+4 横向底栏与 42px 折叠 Mini Icon Rail、设置中心全量 9 项内嵌与 `⌘,` 直达通用、「供应商与网关」迁入资源库第 6 页签、资源库去规则仅保留指令并深度对标 Magpie 全表单化可用重构、包体积与运行时内存瘦身（A1 去 ONNX + B1 网关单二进制承载 + 空转/缓存治理）、修复 `grok` `--add-dir` 导致会话建失败无法发送消息 |
