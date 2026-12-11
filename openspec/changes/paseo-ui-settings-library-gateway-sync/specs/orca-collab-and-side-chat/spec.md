## Purpose

定义吸收自 Orca 的三大跨工作区协同交互能力（全局决策队列、Diff/代码行级批注草稿池与回流、全局通知铃铛与一键瞬移）以及策略 A 会话选区触发旁聊（原生 `/btw` 优先 + 独立多轮抽屉自动兜底）的技术契约。

## ADDED Requirements

### Requirement: 跨工作区全局决策队列与一键切入审批
系统 MUST 实时聚合全部工作区下处于 `AgentState::WaitingApproval` 或等待人工输入状态的会话生成 `DecisionQueueItem` 队列（携带 `project_name`、`workspace_name` 与按 `custom_title > session_title > osc_title` 取值的 `session_title`），在顶栏呈现未决计数徽标并支持展开抽屉展示 `项目名 / 工作区名 · @agent_name`、会话标题与审批上下文，点击条目一键切入对应工作区及终端窗口完成审批。

#### Scenario: 后台工作区审批阻塞即时上浮至全局决策队列并一键切入
- **WHEN** 存在多个均含「默认」工作区的不同项目，后台项目 B「默认」工作区的 `@claude-1` 与项目 C「默认」工作区的 `@codex-1` 先后进入 `WaitingApproval` 状态
- **THEN** 顶栏决策队列徽标计数实时递增为 2；展开抽屉明确展示各自 `项目名 / 工作区名 · @agent_name` 与会话标题（无同名「默认」歧义），点击条目立即切换至对应项目工作区并聚焦目标终端

### Requirement: Diff 与代码行级批注草稿池及一键结构化回流 Agent
Diff 视图与代码视图 MUST 支持点击行号创建多条持久化于当前工作区的 `InlineReviewDraft` 行级评审批注（含仓库名、相对路径、起止行号、代码片段与评审意见），支持在草稿池查看/编辑/删除并点击「一键回流 Agent」批量格式投递至目标会话（兼容既有看板任务打回联动）。

#### Scenario: 添加多条 Diff 行级批注并一键批量回流修复
- **WHEN** 用户在 Diff 视图分别对 `a.rs:12-15` 与 `b.rs:48` 添加行级批注存入草稿池，随后点击「一键回流给 @claude-1」
- **THEN** 系统按统一 Markdown 结构汇总全部草稿片段与意见经 Bracketed Paste 投递至 `@claude-1` 并清空已发送草稿池（若绑定审阅中看板任务同步触发打回流转）

### Requirement: 全局通知铃铛、应用内弹窗音效与一键瞬移定位
系统 MUST 在顶栏提供全局通知中心铃铛，汇总 Agent 任务完成、审批阻塞、终端 `BEL`/`OSC 9/99/777`、进程异常退出与网关熔断冷却事件为 `AppNotification`（MUST 携带 `project_name`、`workspace_name`、`session_title` 及终端末尾有效输出摘录或真实事件说明，严禁重复塞入 `workspace_name`）；对同一终端连续未读完成事件 MUST 原地合并去噪，聚焦目标终端时抑制弹窗与提示音打扰；系统 MUST 移除无法点击跳转的 `osascript` 系统级桌面通知及设置页「系统通知」开关（旧 `app-prefs.json` 字段保持反序列化兼容），保留应用内轻弹窗、提示音开关与点击通知条目一键瞬移切换工作区及聚焦终端。

#### Scenario: 多项目通知上下文展示、同会话去噪与下线不可跳转系统通知
- **WHEN** 存在多个均含「默认」工作区的项目，后台项目 B「默认」工作区终端输出 `OSC 9` 通知或 Agent 连续完成任务触发通知，用户打开设置页并点击顶栏铃铛通知条目
- **THEN** 通知卡片清晰展示 `项目名 / 工作区名 · @agent_name` 与会话标题，正文为真实输出摘录或事件说明（不重复显示「默认」），同终端连续未读完成通知原地合并去噪；全流程不调用 `osascript` 系统桌面通知且设置页不再显示「系统通知」开关；点击通知条目标记已读并瞬间切换至对应工作区与终端

### Requirement: 策略 A 会话选区旁聊（原生 /btw 优先与独立抽屉自动兜底）
选区触发旁聊（悬浮条/右键/`⌘⇧L`）MUST 纳入全部 13 款承诺内置 Agent 的能力矩阵核验：仅在 Wave 1 实测达标启用 `SingleFrameBracketedCr`（基线 `claude >= 2.1.72`，其余 12 款在 Wave 1 逐款核验达标启用）、版本达标、具备专属 `side_chat_confirm_patterns`、非 `alt_screen`、开 `BRACKETED_PASTE`、`<= 4096B`、`Idle` 且无草稿者，经 180ms 静止复核单帧直通；写出后 MUST 见专属 `/btw` 消费信号且无报错才确认成功，禁裸 `Busy`/普通回显误判（否即 `DeliveryUncertain` 禁重发）；未达标或低版本（如 `codex 0.114.0`）零写入兜底抽屉且回流严禁绕过审批强发。

#### Scenario: 13 款能力矩阵中实测达标 Agent 单帧直通原生 /btw 与专属确认
- **WHEN** 用户在处于 `Idle`、开启 Bracketed Paste、净荷 `<= 4096B` 且属于 Wave 1 已验证达标并开启 `SingleFrameBracketedCr` + 专属 `side_chat_confirm_patterns` 的内置 Agent（如 `claude >= 2.1.72` 或其他 Wave 1 实测达标 Agent）提交旁聊，写前 180ms 静止复核通过
- **THEN** 系统不清除输入保护并经 `inject_side_chat_safe` 单帧写出 `\x1b[200~<单行净荷>\x1b[201~\r`，2s 内观察到该 Provider 专属 `/btw` 消费信号且无报错后确认完成，不污染用户输入

#### Scenario: 未达标/低版本/写前突变零写入兜底与裸 Busy 禁误报确认
- **WHEN** 目标在 13 款核验矩阵中为 `DrawerOnly`/低版本（如 `codex 0.114.0`）、缺确认特征、超 `4096B`、`alt_screen`、无 `BRACKETED_PASTE`、非 `Idle`/有草稿或写前 180ms 突变，或写出后仅见裸 `Busy`/普通回显/`Unknown command` 报错/2s 无专属确认
- **THEN** 写前未过门禁或突变者 0 字节写入 PTY 转抽屉（主输入框 0 残留且回流无强发入口）；写出后未获专属确认或见报错者一律标记 `DeliveryUncertain` 提示人工核查并严禁自动重发

### Requirement: 内置 Agent 免审批启动模式默认开启与参数冲突去重
`CliProvider` MUST 支持 `auto_approve`（默认 `true`）与 `auto_approve_args`，并在启动回填时按内置档案缺键自动补全；开启 `auto_approve` 时 `build_launch_command_with_model` MUST 为 6 款已验证内置 Provider 注入规范免审批参数：`claude`/`agy` 为 `["--dangerously-skip-permissions"]`、`codex` 为 `["-a", "never", "-s", "workspace-write"]`（MUST 严格插在 `resume` 子命令前）、`grok` 为 `["--always-approve"]`、`cursor-agent` 为 `["--yolo", "--trust"]`、`gemini` 为 `["--yolo"]`；`opencode` 与未验证自定义 CLI 保持 `[]` 严禁盲注；同时执行权限标志冲突去重并支持设置开关关闭。

#### Scenario: 默认免审批参数注入、Codex resume 前置排序及冲突去重关闭
- **WHEN** 分别在默认配置、`extra_args` 已含等价权限标志、关闭 `auto_approve = false` 与 Codex 恢复会话（`resume <session_id>`）条件下构建启动命令
- **THEN** 默认配置自动注入规范 `auto_approve_args`（`opencode` 保持空），Codex 恢复命令将 `-a never -s workspace-write` 严格置于 `resume` 之前，已含冲突标志时去重跳过，关闭 `auto_approve` 后不再注入免审批参数

### Requirement: 多 Agent 权限态全链路感知、单键退出、非 Turn 静默恢复与协同防误投递队列
系统 MUST 修复 7 款内置 Provider（`agy`/`claude`/`codex`/`gemini`/`grok`/`opencode`/`cursor-agent`）误落入子表的 `approval_patterns` 至顶层并迁移存量配置；`resolve_session_config` MUST 展开 `{{arbiter_ctl}}` 为实际路径并升级存量 `claude`/`gemini` Hook（Claude `Notification` matcher 为 `permission_prompt|elicitation_dialog` 且含工具恢复回切）；Triggers 扫描末尾非空屏幕行（含下半屏留白与残留过滤）；`WaitingApproval` 按单键 `1/2/3/y/n/a` 转 `Busy`、按 `Esc` 回 `Idle`；非 Turn `Busy` 静默超时兜底回 `Idle`；队列与人工派发协同拦截 `WaitingApproval`、`inject_bracketed_paste` 按协商与长度延时发送、调度出队解耦采样并在写入失败回插队首。

#### Scenario: 跨 Provider 权限态进入、单键/Esc 退出与非 Turn 静默恢复 Idle
- **WHEN** Claude/Codex/Gemini 等终端分别在底部存在大量留白时出现权限审批提示、用户按下单键 `y`/`1` 或 `Esc` 取消审批，以及 Agent 执行非 Stop-Hook 内部命令或系统弹窗后进入长时间静默 `Busy`
- **THEN** Triggers 扫描最后 20 行非空行与升级 Hook 准确捕获 `WaitingApproval`；单键确认即转 `Busy`、`Esc` 即退回 `Idle`；非 Turn 静默超过兜底阈值且屏幕空闲时自动恢复 `Idle` 不卡死

#### Scenario: WaitingApproval 排队防误发、Bracketed Paste 按需编码与失败回插队头
- **WHEN** 目标终端正处于 `WaitingApproval` 时看板/人工向其投递消息，以及随后回归 `Idle`（包括 `sysinfo` 暂不可用、未开 `BRACKETED_PASTE` 或开 Kitty `bit 3`、写入失败异常）
- **THEN** `WaitingApproval` 期间消息严禁抢写 PTY 而是统一进入待投递队列；恢复 `Idle` 后调度循环脱离 `sysinfo` 正常出队，`inject_bracketed_paste` 按协商模式发送正文、按长度等待并用 `\x1b[13u` 或 `\r` 提交，若写 PTY 失败立即回插队头不丢失消息

### Requirement: 多 Agent 冷启动静音就绪、欢迎页动画免疫、信任弹窗防护与超时自愈
系统 MUST 补全 Claude `SessionStart` 静音就绪与未信任特征；`HostTerminalMeta` 新增 `initial_ready_confirmed: Option<bool>` 区分已就绪（`Some(true)`）、未就绪（`Some(false)`：禁按 3.5s 静默判 `Idle` 而恢复 `Starting` 留队）与旧宿主兼容；`awaiting_initial_ready` 拦截冷启动人工/强制投递（已就绪保留 `Busy` 强投递）；`try_settle_idle` 拆分显式与 5s 兜底走 `ColdStartReady` + `!silent_idle`；IPC 非静音 `Stop` MUST 校验无弹窗才原子清标。

#### Scenario: 冷启动 Esc 回退、人工/强制投递拦截与显式/兜底双路径静音就绪
- **WHEN** 在冷启动未信任弹窗期间按 `Esc` 取消、确认信任进入 `Busy (awaiting_initial_ready = true)` 并在首次就绪前人工或强制派发，随后分别触发「确认后 `SessionStart`（暂未出现可识别提示符）」或「无 Hook 5s 稳定提示符」，以及在已就绪 `Busy` Turn 期间发起人工强投递并最终收到真实 `Stop`
- **THEN** 冷启动 `Esc` 回退 `Starting` 且待发与人工消息一律留队（禁写 `forced_deliveries` 与绕过 `try_inject_bracketed_paste`）；确认后 `SessionStart` 不依赖 `has_idle_input_prompt` 或 10s 冷却即经短防抖静音转 `Idle`，无 Hook 走 5s 提示符兜底，两者均以 `ColdStartReady` + `!silent_idle` 出队并同步 `initial_ready_confirmed = Some(true)`，抑制 Stop Hint 与 `AgentCompleted`；已就绪终端保留正常 `Busy` 人工强投递，真实 `Stop` 恢复 `TurnIdle` 提示与通知

#### Scenario: 宿主三态挂接恢复（含旧记录兼容）与无 SessionStart 首个有效 Stop 的审批门控
- **WHEN** 桌面端重启经 `attach_hosted` 恢复托管宿主终端（含 `Some(true)` 既有 `Idle`/审批阻塞、`Some(false)` 静默 `>= 3.5s` 的无正向证据慢启动进程、以及缺省 `initial_ready_confirmed: None` 的旧宿主记录[覆盖已有重放正向屏显/模式证据组，与仅带预分配 `session_id` 或 `resume` 预置 `first_message_sent = true` 但尚无正向证据且静默 `>= 3.5s` 组]，均携带普通待发消息），或无 `SessionStart` 新拉起 Stop-Hook 终端在弹窗在场时与消退后收到首个非静音 `NotifyState { Idle, silent: false }`
- **THEN** `Some(true)` 置 `awaiting_initial_ready = false` 使既有 `Idle` 立即出队且实时审批保持 `WaitingApproval` 阻塞；`Some(false)` 严禁按 3.5s 静默推断 `Idle`，保持 `Starting`（或审批 `WaitingApproval`）与 `awaiting_initial_ready = true` 继续留队直至有效就绪同步 `Some(true)` 后再出队；`None` 旧宿主记录**严禁单独凭 `session_id` 或 `first_message_sent` 放行或清标**，弹窗分支一律保 `awaiting_initial_ready = true`，无弹窗仅凭当前进程重放正向屏显/模式证据（`BRACKETED_PASTE` / `ready_patterns` / `has_idle_input_prompt`）按既有会话出队，尚无正向证据者跨重启仍按 `Starting` 留队直到收到有效就绪信号才出队；IPC 非静音 `Stop` 仍在场弹窗拒转，弹窗消退后原子转 `Idle`、清 `awaiting_initial_ready`、同步 `Some(true)` 经 1s 宽限出队并保留已就绪终端正常 `Stop` 行为

#### Scenario: 跨分片 ANSI、沿用 150ms/2MiB 同步帧及条件性超时保护自愈
- **WHEN** CSI/OSC 跨批次/切片到达、DEC 2026 按既有 `150ms` 超时与 `2 MiB` 上限缓冲并在 `flush` 提交，当前分支无正向就绪证据慢启动，或已启用 25s 超时保护与 `CancelScope::ColdStartTimedOut` 的预览基线触发超时取消自动评审后收到任一首次就绪恢复
- **THEN** 截断控制序列与纯控制同步帧不提前拆帧亦不刷新 `last_output_at`，仅混合可打印文本于 `flush -> apply_bytes` 时更新；当前分支无证据慢启动维持 `Starting`；启用超时保护基线上任意首次就绪（含确认信任后 `SessionStart`、5s 提示符及首个有效 `Stop`）均清标仅恢复在队普通派发且不复活已取消评审
