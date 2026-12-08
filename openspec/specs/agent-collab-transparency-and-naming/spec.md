# agent-collab-transparency-and-naming Specification

## Purpose

定义 3 能力槽位（`planning` / `critic` / `implement`）双层阶段协同策略、CLI 模型参数安全注入与本机默认模型探测、后端按 `phase_tag` 智能交接路由，以及终端注入消息/IPC 回执/协同时间线的双向可读身份对齐契约。

## Requirements

### Requirement: 三能力槽位双层白盒阶段协同策略与单次微调
系统 MUST 提供仅包含 `planning`（需求/方案规划）、`critic`（挑刺与审查）、`implement`（开发实施）的 3 能力槽位白盒协同策略，支持全局默认（持久化于 `~/.arbiter/stage_agent_routes.json`）与工作区可选覆盖（持久化于 `WorkspaceFlowConfig.stage_agent_routes`）双层配置并支持一键恢复跟随全局默认；看板核心主推进按钮旁 MUST 透出实际解析落点摘要并提供 `▾` 单次微调入口（仅本次生效，严禁改写持久化配置）。

#### Scenario: 全局默认与工作区覆写双层策略持久化及一键恢复
- **WHEN** 用户在「Agent 管理」弹窗配置全局默认阶段策略，随后在某工作区看板顶栏轻量 Popover 中覆写 `critic` 槽位的 Provider/模型/复用策略，最后点击「恢复跟随全局默认」
- **THEN** 全局配置持久化至 `~/.arbiter/stage_agent_routes.json`，工作区覆写以 `#[serde(default)]` 兼容字段持久化至 `spec_flow.json`，点击恢复后工作区 `stage_agent_routes` 清空并立即继承全局默认配置

#### Scenario: 主推进按钮旁透出白盒落点摘要与单次临时微调
- **WHEN** 用户查看「一键生成方案」「增量更新方案」「派给审查做方案挑刺」或「一键并行开发」主推进按钮，并通过旁侧 `▾` 临时切换为某已有在线会话或指定 Provider/模型后派发（含触发 v5 预检确认条后再继续的场景）
- **THEN** 主按钮旁实时展示截断后的预期落点摘要（完整 `Provider · 模型 · 策略` 展示于 Tooltip），本次派发（含通过 `PlanPrecheckPrompt` 确认继续后）严格按单次微调目标执行，且 `~/.arbiter/stage_agent_routes.json` 与工作区 `spec_flow.json` 原有策略均不被改写

### Requirement: CLI 模型参数安全注入与本机默认模型探测
`CliProvider` MUST 通过 `#[serde(default)] pub model_flag: Option<String>` 声明模型命令行参数（`ensure_and_load_providers` 对存量 TOML 自动回填内置 `model_flag`，同时保留 `default_model_flag_for_bin` 运行时兜底）；`build_launch_command_with_model` MUST 仅当传入非空 `model_override` 且存在有效 `model_flag` 时注入模型参数（先对 `default_args` 中同名 `--flag`/`-m` 及 `--flag=val` 去重或替换防 CLI 报重复参数崩溃），注入位置严格位于去重后的 `default_args` 之后、`resume` 子命令之前；对于未声明 `model_flag` 的 CLI 严禁猜测或注入未知参数，且 `detect_native_default_model` MUST 返回纯模型名（不混入端点域名）并带短 TTL 缓存。

#### Scenario: 支持模型参数的 CLI 在正确参数位置注入模型并兼容 resume 子命令与 default_args 去重
- **WHEN** 用户为 `codex`（声明 `model_flag = Some("--model")` 且使用 `resume` 子命令，或 `default_args` 已包含 `--model` / `-m`）配置覆写模型并启动新建或恢复会话
- **THEN** 构造出的命令行参数自动去重/替换 `default_args` 中的重复模型参数，`--model <MODEL>` 唯一且严格位于 `default_args` 之后、`resume` 子命令之前，且终端与 `PeerInfo` 正确记录实际 `model` 与 `provider_name`

#### Scenario: 未声明模型参数的 CLI 禁止硬塞参数且本机探测返回纯模型名
- **WHEN** 用户选用未声明 `model_flag` 的自定义/小众 CLI，或调用 `detect_native_default_model("claude")` 读取含 `ANTHROPIC_BASE_URL` 的本机配置
- **THEN** 阶段路由 UI 明确提示该 CLI 跟随本机默认配置且启动命令不注入任何未知模型参数；`detect_native_default_model` 仅返回纯模型名（不含 `· host` 域名后缀）并在 TTL 缓存期内避免重复读盘

### Requirement: 后端按阶段标签智能交接路由与协同协议透出
`SwarmHub` 自动交接与默认目标路由 MUST 严格匹配同阶段在线终端（`StageSlot` 或 `code_review:<change_key>`），禁止向异阶段或自由聊天会话回退；开启 `external_code_review` 即强制拦截 `[ ] -> [x]` 入 `Review`，既已 `Review` 态二次轮询恒幂等保持；审查人写入与退出重置、`[人工验收]` 隔离、`flow_reject_task_with_findings` 与熔断投递结果须一致，`SavedTerminalEntry`、`PeerInfo` 与 `arbiter-ctl` MUST 完整透出 `phase_tag`。

#### Scenario: 后端任务交接与方案挑刺按 phase_tag 智能路由而非盲抓首个终端
- **WHEN** 工作区同时在线 `@agy-1`（`phase_tag = planning`）与 `@agy-2`（`phase_tag = critic`）或 `@agy-3`（`phase_tag = implement`），触发任务提交、打回、需求变更同步、方案挑刺或自检修复自动流转（含工作区仅配置全局 `stage_agent_routes.json` 与重启恢复会话场景）
- **THEN** 系统严格依据目标阶段 `phase_tag` 精准命中同阶段在线终端（重启恢复终端保留 `model` 与 `phase_tag`），不再按 `provider_id` 或最近输出时间跨阶段回退抓终端

#### Scenario: 无同阶段在线终端时路由返回空且绝不劫持异阶段或自由聊天会话
- **WHEN** 工作区不存在目标阶段（`planning` / `critic` / `implement`）在线终端，仅存在异阶段终端或用户手动开启的自由聊天会话（`phase_tag == None`），触发提交审查、审查打回、需求变更同步、自检修复或完成自动续派
- **THEN** `resolve_stage_agent_locked` 与专属审查路由均返回 `None`，系统绝不向异阶段终端或自由聊天会话注入任何自动交接消息

#### Scenario: 停止盲填非合规审查人、自动清理历史脏值并保护人工验收与打回路由
- **WHEN** 执行任务同步（`merge_openspec_tasks_with_revision` / `merge_openspec_tasks_with_revision_ex`）、方案同步、新增任务、任务派发、人工设置或清空任务审查人（`flow_update_task_meta`）、对带有历史非合规审查人（指向自由聊天、异阶段或方案挑刺终端）的任务提交审查、执行任务打回回退（`flow_reject_task_with_findings`），或勾选完成 `[人工验收]` 任务
- **THEN** 非合规审查人不被填入或通过 `flow_update_task_meta` 写入任务；`flow_update_task_meta` 允许传 `Some("")` 清空为 `reviewer = None`，写入非空值时原子校验 `external_code_review == true`、非 `[人工验收]`、`is_compliant_code_review_terminal` 且 `task.assignee != Some(rev)`（不通过即拒绝，不在错误返回路径产生写副作用），凡发生有效 `reviewer` 变更/清空（切换合规审查人、`Some("")` 清空或因 `assignee` 冲突自动清空）MUST 同步重置 `task.review_delivered = false`；`merge_openspec_tasks_with_revision_ex`（新增 `external_code_review: bool` 参数，返回 `MergeTasksOutcome { changed, newly_intercepted, revert_done_keys }`，移除 `&& prev.review_rounds == 0` 条件，无论初审或返工轮 `review_rounds >= 1` 均一致拦截，且不误拦已置 `Done` 的 `flow_approve_task`/`flow_manual_complete_task`）在 `[ ] -> [x]` 时先清理冲突脏自审 `prev.reviewer = None` 并计算 `independent_rev = effective_rev.filter(|r| clean_assignee != Some(*r))`，以 `has_review_gate = !is_manual && (external_code_review || independent_rev.is_some())` 判定并仅用 `independent_rev` 赋值/回填：**① 若 `!is_manual && prev.status == Review`（即便当前 `default_reviewer == None` 或外部互审关闭）恒幂等保持 `Review`（不穿透 `Done`、不重复写时间线事件，仅 `prev.reviewer.is_none() && independent_rev.is_some()` 时回填 `independent_rev`），并将 `key` 纳入 `revert_done_keys`（不入 `newly_intercepted`）交 `hub.rs` 释锁还原 `tasks.md` 为 `[ ]`；② 若 `has_review_gate` 一律拦截进入 `Review`（存在合规非自审独立审查人时填入 `independent_rev`，否则 `reviewer = None, review_delivered = false`），同时将 `key` 纳入 `newly_intercepted` 与 `revert_done_keys` 写事件并还原 `[ ]`；③ 仅 `[人工验收]` 或开关关闭且无合规非自审独立审查人时直接进入 `Done`；**`[人工验收]` 任务始终保持 `reviewer == None` 且勾选 `[x]` 直接置为 `Done`；提交审查前复核发现历史 `reviewer` 不合规时拒绝误投并自动清理 `task.reviewer = None`；`sanitize_overlay_reviewers_locked` 区分周期清理（`force_clear_when_disabled = false`，在 `external_code_review == false` 时保留已手动投递且合规在线的活跃 `Review` 审查人）与 `flow_set_external_code_review(false)` 显式关闭开关（传 `true` 全量清空），在清理不合规/离线/崩溃 `AgentState::Exited` 审查人及修复 `reviewer == None && review_delivered == true` 分裂态时同步置 `review_delivered = false`；打回回退前校验目标仍为合规在线 `StageSlot::Implement` 终端，严禁回投自由聊天或异阶段会话；任务退出 `Review` 态的全部 9 条路径（`flow_approve_task`、`flow_reject_task_with_findings` 的 `!hit_escalation` 分支、`flow_resolve_escalation`、`flow_reopen_task`、`flow_manual_complete_task`、`flow_claim_task`、`flow_hot_swap_task`、`dispatch_task_locked` 及 `merge_openspec_tasks_with_revision_ex`）均重置 `review_delivered = false`，而 `flow_reject_task_with_findings` 命中 `hit_escalation == true` 仍停留在 `Review` 态时保留 `review_delivered`；`flow_submit_task_with_outcome` 与 `flow_deliver_code_review`（先复核任务 `Review && !is_manual` 并以 `task.assignee` 互斥校验 `is_compliant_code_review_terminal`，非人类调用方同时与 `actor` 互斥）必须先检查自动跳转熔断阻断（命中则不往 `inboxes` 塞滞留脏消息）并调用 `deliver_or_enqueue_locked`，仅在 `Ok(true)` 或非熔断排队 `Ok(false)` 后落盘 `reviewer` 与 `review_delivered = true`，熔断阻断或投递失败 `Err` 时严禁置 `review_delivered = true` 或返回 `Delivered`（`flow_submit_task_with_outcome` 回滚 `reviewer = None, review_delivered = false` 并写 `review_pending_undelivered` 返回 `NotAutoDelivered`，`flow_deliver_code_review` 返回 `Err` 由调用方兜底），准确区分已投递/后台拉起入队/未投递回执供提示细分

#### Scenario: CLI 协议完整透出终端可读身份与阶段标签
- **WHEN** 系统拉起变更专属代码审查会话（`phase_tag = code_review:<change_key>`），并由终端或脚本执行 `arbiter-ctl peers` 或 `arbiter-ctl spec status`
- **THEN** `StageSlot::from_tag` 不将 `code_review:<change_key>` 误判为 `critic` 或其他阶段槽位，人类可读文本摘要与 JSON 数据均完整包含每个活跃终端的 `agent_name`、`display_title`、`provider_name`、`model` 与 `phase_tag` 字段（`spec status` 同步包含有效 `stage_agent_routes`）

### Requirement: 交接消息、IPC 回执与协同时间线可读身份对齐及点击聚焦
终端注入消息头、`arbiter-ctl send` IPC 回执与 `TimelineEvent` MUST 双向透出可读会话身份与 `@agent` 短标：消息注入头格式为 `[来自 标题 (@agy-N · provider/model)]:`，`PendingMessage` 入队时 MUST 快照发送方可读头与标签以确保发送方提前退出后出队注入与 `flush_inbox` 补写时间线仍完整可读；`send` 即时投递与忙时入队回执均携带目标可读标题与 Provider/模型；`TimelineEvent` 写入时 MUST 持久化 `from_label` 与 `to_label` 快照（兼容历史无该字段的 JSONL），且终端右侧抽屉「协同时间线」展示 `标题 (@agy-N)` 并支持点击直接聚焦对应在线终端。

#### Scenario: 跨终端发送消息在注入头与回执双向呈现可读身份
- **WHEN** `@agy-6`（标题为 `增量重算`）执行 `arbiter-ctl send @agy-7 "..."`（目标标题为 `方案挑刺`），随后测试忙时入队且 `@agy-6` 在消息出队前退出
- **THEN** `@agy-7` 收到的即时或出队注入消息头均携带 `[来自 增量重算 (@agy-6 · ...)]` 且 `flush_inbox` 补写带可读快照的时间线事件，同时发送方收到包含 `方案挑刺` 与 Provider/模型信息的可读投递或入队回执

#### Scenario: 协同时间线持久化可读名称快照并支持点击聚焦在线终端
- **WHEN** 发生跨终端交接后目标终端随后退出，或目标终端仍在线时用户在终端右侧抽屉点击协同时间线条目
- **THEN** 已退出终端的历史事件仍凭借持久化的 `from_label`/`to_label` 展示可读标题（不退化为裸 ID），历史无快照旧记录平滑降级展示原 ID；在线目标条目点击后直接聚焦切换至对应终端

### Requirement: CLI 真实命令协议探测可用模型列表与可搜索下拉选择
`arbiter-plugin` MUST 新增 `discover_provider_models` 后台异步直连 stdio/命令探测可用模型（10s 超时回收、in-flight 去重），结果持久化至 `~/.arbiter/model-cache.json`（TTL 缓存，超时/离线保留旧缓存），`CliProvider` 新增可选 `models_cmd`/`models_probe`/`models`；阶段配置、`+ Agent ▾` 与看板新建会话选择器 MUST 复用可搜索 Popover 下拉并打通 `model_override` 透传。

#### Scenario: 多 CLI 真实探测、离线缓存保留与三处可搜索下拉启动
- **WHEN** 用户在 CLI 阶段协同配置、Swarm 顶部 `+ Agent ▾` 或看板新建会话选择器展开模型下拉（含 `codex`、`claude`、`agy`、`cursor-agent` 350+ 项、`grok`、`opencode`、`aider`、自定义 CLI 及离线/超时场景）
- **THEN** 下拉 0ms 展示上次 `~/.arbiter/model-cache.json` 缓存并在后台静默刷新过期项（提供手动「刷新」），探测全走真实命令/stdio 管道（零 Token、不写会话、收到响应或 10s 超时立即回收子进程），离线或超时保留旧缓存不清空；支持关键词过滤、置顶「跟随 CLI 默认」与自定义回车输入，无 `model_flag` 禁用，并透传 `model_override` 启动会话

### Requirement: Stop-Hook 权威忙闲状态机防抢跑与无 Hook 终端长静默保活
对支持原生 `Stop` Hook 的 CLI（`agy`、`claude`、`cursor-agent`），扩展既有 `arbiter-ctl hook`（`run_hook`）MUST 处理前置与结束 JSON 事件并在外部环境稳健输出 `{}`；`terminal.rs` MUST 禁止正常 `Busy` 态 3.5s 静默判闲、禁止 PTY 读线程将 `Starting` 或 `Idle` 翻为 `Busy`、禁止 `Idle` 态键盘提交翻 `Busy`（仅 `WaitingApproval -> Busy`），且 `has_stop_hook == true` 的 `Starting` 首次结算（3.5s）与 `ctrl_c_interrupt_at` 短静默回退（3s）MUST 一律不校验 `has_active_children`，全部入 `Busy` 路径与 `try_settle_idle` 消费 `ctrl_c_interrupt_at` 结算 `Idle` 后 MUST 清零 `ctrl_c_interrupt_at = None` 与 `stop_idle_at = None`；`deliver_or_enqueue_locked`（含 `human_sender` 与非人类双分支）与 `start_scheduler_loop` MUST 统一校验 `!term.is_in_stop_idle_grace()` 遵守 1s 缓冲；`handle_ipc` 泛化保活 MUST 排除全部 `IpcRequest::NotifyState { .. }`（严禁覆盖 `WaitingApproval`），且对 `has_stop_hook == true` 终端仅在已为 `Busy` 时刷新 `last_output_at` 严禁将 `Idle` 翻为 `Busy`；无 Hook AI CLI（非 `shell`/`WaitingApproval`/`Exited`）的 `Starting` MUST 保持短静默无条件上限（无子进程 `silence_ms` 或任意 3.5s），`Busy` MUST 采用有限静默上限兜底（无子进程 15s、存在常驻 MCP/包装/工具等活跃子进程时有限上限 30s，且非 `NotifyState` IPC 持续刷新保活），严禁因常驻子进程永久假忙死锁。

#### Scenario: Stop-Hook 终端长思考不抢跑、提示符重绘/空回车/启动不卡死与双路径 1s 缓冲保活
- **WHEN** 在外部或 Arbiter 环境触发 `arbiter-ctl hook agy-pre-invocation|cursor-before-submit`，在 `agy`/`claude`/`cursor-agent`（`has_stop_hook == true`，含挂载常驻 MCP 子进程）首次启动输出欢迎横幅（`Starting` 态）、空闲态按下空回车/`/help`/`/clear`、处于 `WaitingApproval` 或 `Idle` 态执行只读 `arbiter-ctl` IPC、输出重绘提示符或长思考超 3.5s、触发 `Ctrl+C` 回退，在 `Stop -> Idle` 1s 缓冲期内分别由自动接力或人类点击触发 `deliver_or_enqueue_locked` 与 `start_scheduler_loop` 投递或人工粘贴（`inject_bracketed_paste`），以及挂载常驻 MCP/npm 包装子进程或无子进程的无 Hook AI CLI 首次 `Starting` 启动、`Busy` 静默 14s/20s/30s、无子进程静默 15s 或调用非 `NotifyState` `arbiter-ctl` IPC
- **THEN** `arbiter-ctl hook` 始终输出合法 `{}`（无 `ARBITER_WORKSPACE_ID` 亦 exit 0）且 `agy`/`claude`/`cursor-agent`（含 `beforeSubmitPrompt` + `stop`）按环境变量守卫接入；`terminal.rs:1088-1097` PTY 读线程对 `has_stop_hook == true` 仅刷新 `last_output_at` 严禁将 `Starting` 或 `Idle` 翻为 `Busy`（首次启动欢迎横幅正常保持 `Starting` 并结算 `Idle` 不死锁）；`has_stop_hook == true` 的 `Starting`（3.5s）与 `Ctrl+C`（`0x03`，3s）短静默兜底均不校验 `has_active_children`；正常 `Busy` 态绝不因静默抢跑，提示符重绘与 `Idle` 态键盘提交均不翻 `Busy`（`write_user_input_ex(..., true)` 仅允许 `WaitingApproval -> Busy`）；全部入 `Busy` 路径（`inject_bracketed_paste`、`set_explicit_state(Busy)`、`write_user_input_ex` 的 `WaitingApproval -> Busy`、无 Hook `touch_ipc_activity`）均清零 `ctrl_c_interrupt_at = None` 与 `stop_idle_at = None`，`try_settle_idle` 消费 `ctrl_c_interrupt_at` 结算 `Idle` 后清零 `None`；`handle_ipc` 排除全部 `IpcRequest::NotifyState` 不覆盖 `WaitingApproval`，且对 `has_stop_hook == true` 终端泛化 IPC 仅在已为 `Busy` 时刷新 `last_output_at`（严禁将 `Idle` 翻为 `Busy` 导致无 Stop Hook 死锁）；`deliver_or_enqueue_locked`（`human_sender` 与非人类双分支统一）与 `start_scheduler_loop` 均校验 `!term.is_in_stop_idle_grace()` 并在缓冲 1s 后严格串行出队 1 条；「立即投递」支持单条强制发送；无 Hook AI CLI（非 `shell`/`WaitingApproval`/`Exited`）的 `Starting` 按短静默无条件结算（≤ 3.5s）不卡死，`Busy` 态无子进程静默 15s 结算 `Idle`，存在常驻/活跃子进程时在 15s–30s 期间保活并在静默满有限上限 30s 后兜底结算 `Idle`（非 `NotifyState` IPC 持续刷新 `last_output_at` 重置计时）
