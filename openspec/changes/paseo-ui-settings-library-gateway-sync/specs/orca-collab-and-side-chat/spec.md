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

### Requirement: 全局通知铃铛、摘要去噪、快速清空删除与一键瞬移定位
系统 MUST 在顶栏提供全局通知中心铃铛，汇总 Agent 任务完成、审批阻塞、终端 `BEL`/`OSC 9/99/777`、进程异常退出与网关熔断冷却事件为 `AppNotification`（MUST 携带 `project_name`、`workspace_name`、`session_title` 及过滤了 `ctrl+`/`shift+tab`/`? for help` 等底部快捷键噪音的终端末尾有效输出摘录或统一友好完成文案，严禁重复塞入 `workspace_name`）；通知铃铛抽屉顶栏 MUST 提供一步直达「清空」按钮（列表为空时隐藏或禁用，直接清空不弹二次确认），每条通知卡片右上角 MUST 提供轻量 `×` 删除按钮（阻断点击冒泡，不触发会话跳转），删除与清空后实时重算铃铛未读红点角标；对同一终端连续未读完成事件 MUST 原地合并去噪，聚焦目标终端时抑制弹窗与提示音打扰；系统 MUST 移除无法点击跳转的 `osascript` 系统级桌面通知及设置页「系统通知」开关（旧 `app-prefs.json` 字段保持反序列化兼容），保留应用内轻弹窗、提示音开关与点击通知条目一键瞬移切换工作区及聚焦终端。

#### Scenario: 通知摘要去噪、抽屉一键清空与单条删除及下线系统通知
- **WHEN** 存在多个均含「默认」工作区的项目，后台非 Stop-Hook 或 Stop-Hook Agent 终端完成输出（含底部快捷键状态栏行）或触发 `OSC 9` 通知，用户打开通知铃铛抽屉依次点击卡片右上角 `×` 删除单条、点击卡片瞬移、再点击顶栏「清空」按钮
- **THEN** 通知卡片清晰展示 `项目名 / 工作区名 · @agent_name` 与会话标题，正文已过滤 `ctrl+`/`shift+tab`/`? for help` 噪音并使用友好完成文案（不重复显示「默认」），同终端连续未读完成通知原地合并去噪；点击卡片 `×` 仅删除该条并实时重算未读角标而不触发跳转；点击「清空」无二次确认直接清空列表且角标清零；全流程不调用 `osascript` 且点击卡片本体准确瞬移定位

### Requirement: 策略 A 会话选区旁聊（原生 /btw 优先与独立抽屉自动兜底）
选区触发旁聊（悬浮条/右键/`⌘⇧L`）MUST 纳入全部 11 款保留原生 `/btw` 内置 Agent（`agy`、`claude`、`codex`、`opencode`、`cursor-agent`、`copilot`、`qwen`、`kimi`、`grok`、`mimo`、`hermes`）的能力矩阵核验：仅在实测达标启用 `SingleFrameBracketedCr`（基线 `claude >= 2.1.72`、`grok >= 1.0.106`、`qwen >= 0.29.9`、`kimi >= 1.52.0 < 2.0.0`、`hermes >= 1.0.2`）、版本达标、具备专属 `side_chat_confirm_patterns`、非 `alt_screen`、开 `BRACKETED_PASTE`、`<= 4096B`、`Idle` 且无草稿者，经 180ms 静止复核单帧直通；写出后 MUST 见专属 `/btw` 消费信号且无报错才确认成功，禁裸 `Busy`/普通回显误判（否即 `DeliveryUncertain` 禁重发）；未达标或低版本（如 `codex 0.114.0`）零写入兜底抽屉且回流严禁绕过审批强发。

#### Scenario: 11 款能力矩阵中实测达标 Agent 单帧直通原生 /btw 与专属确认
- **WHEN** 用户在处于 `Idle`、开启 Bracketed Paste、净荷 `<= 4096B` 且属于已验证达标并开启 `SingleFrameBracketedCr` + 专属 `side_chat_confirm_patterns` 的保留内置 Agent（如 `claude >= 2.1.72`、`grok >= 1.0.106`、`hermes >= 1.0.2` 等）提交旁聊，写前 180ms 静止复核通过
- **THEN** 系统不清除输入保护并经 `inject_side_chat_safe` 单帧写出 `\x1b[200~<单行净荷>\x1b[201~\r`，2s 内观察到该 Provider 专属 `/btw` 消费信号且无报错后确认完成，不污染用户输入

#### Scenario: 未达标/低版本/写前突变零写入兜底与裸 Busy 禁误报确认
- **WHEN** 目标在 11 款核验矩阵中为 `DrawerOnly`/低版本（如 `codex 0.114.0`）、缺确认特征、超 `4096B`、`alt_screen`、无 `BRACKETED_PASTE`、非 `Idle`/有草稿或写前 180ms 突变，或写出后仅见裸 `Busy`/普通回显/`Unknown command` 报错/2s 无专属确认
- **THEN** 写前未过门禁或突变者 0 字节写入 PTY 转抽屉（主输入框 0 残留且回流无强发入口）；写出后未获专属确认或见报错者一律标记 `DeliveryUncertain` 提示人工核查并严禁自动重发

### Requirement: 内置 Agent 免审批启动模式默认开启与参数冲突去重
`CliProvider` MUST 支持 `auto_approve`（默认 `true`）与 `auto_approve_args`，并在启动回填时对其余内置档案缺键自动补全；开启 `auto_approve` 时 `build_launch_command_with_model` MUST 为 6 款已验证内置 Provider 注入规范免审批参数：`claude`/`agy` 为 `["--dangerously-skip-permissions"]`、全新安装 `codex` 默认为 `["-a", "never", "-s", "danger-full-access"]`（运行时 `-s danger-full-access` 显式覆盖 `~/.codex/config.toml` 的 `sandbox_mode` 与 `default_permissions` profile，受企业 `requirements.toml` 约束除外；MUST 严格插在 `resume` 子命令前，且保留 `-a`/`-s` 独立去重——若默认参数已显式指定 `-s`/`--sandbox` 则保留用户沙箱模式，若已含 `-a`、`--ask-for-approval` 或 `--dangerously-bypass-approvals-and-sandbox` 时跳过注入）、`grok` 为 `["--always-approve"]`、`cursor-agent` 为 `["--yolo", "--trust"]`、`hermes` 为 `["--yolo"]`；`opencode` 与未验证自定义 CLI 保持 `[]` 严禁盲注。`ensure_and_load_providers` 加载存量 `codex.toml` 时，MUST 严禁对缺少可信来源或用户明确授权的配置静默提权（包括旧版 UI 同值同表保存的 `["-a", "never", "-s", "workspace-write"]`、未改存量旧默认、**存量缺 `auto_approve_args` 键**、关闭态 `auto_approve = false`、手工自定义及含 `#` 注释/未知键配置），对缺少 `auto_approve_args` 键的存量 `codex.toml` MUST 在内存中保留旧有效权限 `["-a", "never", "-s", "workspace-write"]`（严禁按新版默认 `danger-full-access` 回填且严禁置 `dirty`），并在加载后唯一最终写盘入口严格执行三分支判定：**最高优先级 `codex_preserve_disk_bytes` 对关闭态、来源未确认（含旧版 UI 同值同表保存及缺 `auto_approve` / `auto_approve_args` 键）或含 `#` 注释/未知键的 `codex.toml` 跳过一切写盘**（逐字节原样保留）；含 `#` 注释/未知键的非受保护配置触发强制故障兼容修复（`mandatory_patches`，如 `grok.toml` 清理遗留 `--add-dir`）时，**禁止调用 `save_provider_toml` 整表重序列化**，改为通过 `toml_edit` 原地外科修补仅持久化该故障修复键（完整保留 `#` 注释、未知键与其余字段，严禁将仅内存生效的 `install_cmd_win` 等 `soft_dirty` 字段写入磁盘）；仅无 `#` 注释且无未知键的非受保护配置走 `save_provider_toml`（仅 `soft_dirty` 且含注释/未知键仅内存生效）；存量用户可通过 UI 设置页（`save_cli_provider_from_form` / `set_cli_auto_approve`）或直接编辑 `codex.toml` 显式授权切换为 `["-a", "never", "-s", "danger-full-access"]`（或回改 `["-a", "never", "-s", "workspace-write"]`），保存后经即时 `reload_providers()` 与重启均持续生效不被覆写；对升级前已以 `-s workspace-write` 启动并持续在线的 `ReusePhase` Codex 终端不热改既有进程参数——**未显式授权前即便关闭该旧终端并经 `SpawnNew` 或 Sessions 按原 `session_id` `resume` 重开仍使用 `-a never -s workspace-write`，仅当用户显式授权保存并完成 `reload_providers()` 重载后再关闭旧终端经 `SpawnNew` 或 `resume` 重开才应用已授权参数解除旧沙箱**；同时在设置页参数编辑占位示例去除 `workspace-write`。

#### Scenario: 默认免审批参数注入、Codex resume 前置排序、存量权限保底与最终写盘零重写
- **WHEN** 分别在全新安装默认配置、`default_args` 显式含 `-s`/`--sandbox` 或等价权限标志、关闭 `auto_approve = false`、Codex 恢复会话（`resume <session_id>`）、存量 `codex.toml` 四类历史态（① **旧版 UI 同值同表保存**：无注释无未知键、`auto_approve = true` 且 `auto_approve_args = ["-a", "never", "-s", "workspace-write"]`，并含可触发非权限回填的缺键；② **存量开启但缺 `auto_approve_args` 键**且含可触发非权限回填的缺键；③ 含注释与未知键且含可触发非权限回填缺键的关闭态 `auto_approve = false`；④ 含注释与未知键且含可触发非权限回填缺键的手工自定义 `auto_approve_args`）、存量用户于 UI 显式授权保存 `["-a", "never", "-s", "danger-full-access"]` 及后续手工回改 `["-a", "never", "-s", "workspace-write"]` 后分别触发即时 `reload_providers()` 与重启，以及 `<slot>:<sub_stage>` 命中升级前既有在线 Codex 终端 `ReusePhase` 后分别执行「未显式授权前关闭并经 `SpawnNew` / Sessions `resume` 重开」与「UI 显式授权并 `reload_providers()` 后关闭再经 `SpawnNew` / Sessions `resume` 重开」的条件下加载、构建启动命令并执行派发
- **THEN** 全新安装默认配置自动注入规范 `auto_approve_args`（`codex` 为 `-a never -s danger-full-access` 且可正常调用 `arbiter-ctl` 无沙箱阻断，`hermes` 注入 `--yolo`，`opencode` 保持空）；Codex 恢复命令将 `-a never -s danger-full-access` 严格置于 `resume` 之前，显式指定 `-s`/`--sandbox` 时保留用户沙箱模式，已含冲突标志时去重跳过，关闭 `auto_approve` 后不再注入免审批参数；存量历史态 ①（旧版 UI 同值同表保存）、②（存量开启但缺 `auto_approve_args` 键）、③（关闭态）与 ④（手工自定义）均保留旧有效权限（①② 启动实参均为 `-a never -s workspace-write` 绝不静默升为 `danger-full-access`，③ 不注入，④ 保持原自定义参数），**且在最终写盘入口跳过写盘，磁盘文件与加载前字节/SHA-256 逐字节完全一致、零注释与未知键丢失**；用户 UI 显式授权保存 `danger-full-access` 与随后手工回改 `workspace-write` 经即时 `reload_providers()` 与重启后均持久生效不被覆写；旧在线 Codex 终端在未显式授权前即便关闭并经 `SpawnNew` 或 Sessions 按原 `session_id` `resume` 重开均仍按 `-a never -s workspace-write` 启动，仅当用户显式授权保存并完成 `reload_providers()` 重载后再关闭并经 `SpawnNew` 或 Sessions `resume` 重开才注入已授权参数（严格置于 `resume` 前）解除旧沙箱并正常通过 `arbiter-ctl` IPC 通信，设置页参数编辑占位示例不再含 `workspace-write`

### Requirement: 多 Agent 权限态全链路感知、单键退出、非 Turn 静默恢复与协同防误投递队列
系统 MUST 将既有 6 款内置 Provider（`agy`/`claude`/`codex`/`grok`/`opencode`/`cursor-agent`）误落入子表的 `approval_patterns` 归位顶层并为其余 9 款保留内置 Agent（`copilot`/`kimi`/`qwen`/`cline`/`pi`/`codebuddy`/`qodercli`/`mimo`/`hermes`）全量补齐顶层 `approval_patterns`（启动对存量空值静默回填且保留用户手工自定义）；`resolve_session_config` MUST 展开 `{{arbiter_ctl}}` 为实际路径并升级存量 `claude` Hook（`Notification` matcher 为 `permission_prompt|elicitation_dialog` 且含工具恢复回切）；Triggers 扫描末尾非空屏幕行（含下半屏留白与残留过滤）；`WaitingApproval` 按单键 `1/2/3/y/n/a` 转 `Busy`、按 `Esc` 回 `Idle`；非 Turn `Busy` 静默超时兜底回 `Idle`；队列与人工派发协同拦截 `WaitingApproval`、`inject_bracketed_paste` 按协商与长度延时发送、调度出队解耦采样并在写入失败回插队首。

#### Scenario: 全 15 款 Provider 权限态进入、单键/Esc 退出与非 Turn 静默恢复 Idle
- **WHEN** Claude/Codex/Hermes/MiMo 等保留内置 Agent 终端在底部存在大量留白时出现权限审批提示（含存量空值配置启动回填场景）、用户按下单键 `y`/`1` 或 `Esc` 取消审批，以及 Agent 执行非 Stop-Hook 内部命令或系统弹窗后进入长时间静默 `Busy`
- **THEN** 全部 15 款保留 Agent 顶层 `approval_patterns` 均生效且 Triggers 扫描最后 20 行非空行与升级 Hook 准确捕获 `WaitingApproval`；单键确认即转 `Busy`、`Esc` 即退回 `Idle`；非 Turn 静默超过兜底阈值且屏幕空闲时自动恢复 `Idle` 不卡死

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

### Requirement: 非 Stop-Hook AI CLI 零配置侵入 ~3 秒 Turn 结算、带徽标提示符、标题归一化与 Idle 防抖动
对无原生 Stop Hook 的 AI CLI（`codex`/`grok`/`opencode`/`hermes`/`mimo` 等），系统 MUST 坚持零配置侵入（禁注废弃参数、禁改用户全局 Hook、禁绕过仓库信任校验），依托加固提示符识别（含支持行首 Emoji/图标前缀提示符如 Hermes `⚕️ ❯`）与状态机实现稳定提示符约 3s 结算 `Idle`（无明确提示符保 15s/30s 兜底）；`normalize_osc_title` MUST 清理退役 11 款 CLI 名称并补齐 `hermes`/`hermes-agent`/`mimo`/`mimo-code` 归一化；并在 `Idle` 态对纯 ANSI、进入 `Idle` 瞬时基线残留审批、TUI 局部重绘及尾随 `touch_ipc_activity` 抗抖动，同时保留真实新出现或重绘审批的最高优先阻塞。

#### Scenario: 带徽标提示符识别、标题归一化、非 Stop-Hook 约 3 秒 Turn 结算与 15s/30s 静默兜底
- **WHEN** `codex`/`grok`/`opencode`/`hermes`/`mimo` 在零额外参数与零全局 Hook 改写下完成一轮响应，分别回到带含边框/宽字符/前缀图标（如 Hermes `⚕️ ❯`）/占位符的独立底部输入提示符（含曾滞留未归零的过时 `OSC 9;4` 进度标记）、仍在输出旋转/运行状态文案，或输出纯流式文本而未出现可识别提示符，并触发 OSC 标题更新
- **THEN** `has_idle_input_prompt` 按真实显示列宽对齐并跳过行首图标识别独立底部输入提示符，`normalize_osc_title` 准确归一化 `hermes`/`mimo` 标题，在过时进度超 6s 后解除阻塞且准确排除旋转/活跃运行信号；回到稳定提示符约 3s 即结算 `Busy -> Idle` (`TurnIdle`) 不受常驻 MCP 子进程阻塞；无明确提示符时保留 15s（无子进程）/30s 静默兜底

#### Scenario: Idle 态抗抖动守卫屏蔽基线残留审批并保留实时新/重绘审批最高阻塞优先权
- **WHEN** 非 Stop-Hook AI CLI 稳态进入 `Idle` 并通过 `TriggerEngine::snapshot_current_approval_baseline` 记录当前基线残留审批后，在底部输入提示符持续可见期间依次遭遇：历史基线残留审批文本、纯 ANSI 控制序列、TUI 状态栏/占位符局部重绘、尾随 `touch_ipc_activity` 协同命令，以及位于底部提示符上方新出现或重新绘制的真实权限/人工审批弹窗
- **THEN** 基线残留审批、纯 ANSI、局部重绘与尾随协同命令均被屏蔽而不触发 `Idle -> Busy` 或误切 `WaitingApproval`（`touch_ipc_activity` 仅在已 `Busy` 时保活）；一旦非基线真实审批出现或重绘（即使底部提示符仍存在），立即以最高优先级切入 `WaitingApproval` 并阻断派发投递
