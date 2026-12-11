# agent-collab-transparency-and-naming Specification

## Purpose

定义 3 能力槽位（`planning` / `critic` / `implement`）双层阶段协同策略、CLI 模型参数安全注入与本机默认模型探测、后端按 `phase_tag` 智能交接路由，以及终端注入消息/IPC 回执/协同时间线的双向可读身份对齐契约。

## Requirements

### Requirement: 三能力槽位双层白盒阶段协同策略与单次微调
系统 MUST 提供仅包含 `planning`（需求/方案规划）、`critic`（挑刺与审查）、`implement`（开发实施）的 3 能力槽位白盒协同策略，支持全局默认（`~/.arbiter/stage_agent_routes.json`）与工作区覆盖（`WorkspaceFlowConfig.stage_agent_routes`）双层持久化及一键恢复跟随全局默认；每个槽位 MUST 支持持久化 `pre_compact_on_reuse` 开关（自动复用 `code_review:<skey>` 归属 `critic` 槽位，默认关闭 `false`），并在桌面端全局设置与工作区弹窗提供开关入口；主推进按钮旁 MUST 透出落点摘要与单次微调（不改写持久化配置）。

#### Scenario: 全局默认与工作区覆写双层策略持久化及一键恢复
- **WHEN** 用户在「Agent 管理」弹窗配置全局默认阶段策略，随后在某工作区看板顶栏轻量 Popover 中覆写 `critic` 槽位的 Provider/模型/复用策略，最后点击「恢复跟随全局默认」
- **THEN** 全局配置持久化至 `~/.arbiter/stage_agent_routes.json`，工作区覆写以 `#[serde(default)]` 兼容字段持久化至 `spec_flow.json`，点击恢复后工作区 `stage_agent_routes` 清空并立即继承全局默认配置

#### Scenario: 主推进按钮旁透出白盒落点摘要与单次临时微调
- **WHEN** 用户查看「一键生成方案」「增量更新方案」「派给审查做方案挑刺」或「一键并行开发」主推进按钮，并通过旁侧 `▾` 临时切换为某已有在线会话或指定 Provider/模型后派发（含触发 v5 预检确认条后再继续的场景）
- **THEN** 主按钮旁实时展示截断后的预期落点摘要（完整 `Provider · 模型 · 策略` 展示于 Tooltip），本次派发（含通过 `PlanPrecheckPrompt` 确认继续后）严格按单次微调目标执行，且 `~/.arbiter/stage_agent_routes.json` 与工作区 `spec_flow.json` 原有策略均不被改写

#### Scenario: 按阶段持久化复用前压缩开关与桌面端全局/工作区双层入口
- **WHEN** 用户在 CLI/Agent 设置弹窗为全局 `planning` / `critic` / `implement` 分别切换「复用前压缩」开关，或在某工作区看板顶栏阶段 Popover 中独立覆写 `critic` 开关（随后重开应用或点击「恢复全局」）
- **THEN** 全局开关持久化至 `~/.arbiter/stage_agent_routes.json`，工作区覆写持久化至 `spec_flow.json` 并在重启后保持生效；点击「恢复全局」后清除工作区 `stage_agent_routes` 并恢复继承全局开关值；开启 `critic` 开关同时作用于自动复用的 `code_review:<skey>` 审查终端

### Requirement: CLI 模型参数安全注入与本机默认模型探测
`CliProvider` MUST 通过 `#[serde(default)] pub model_flag: Option<String>` 声明模型命令行参数（`ensure_and_load_providers` 对存量 TOML 自动回填内置 `model_flag`，同时保留 `default_model_flag_for_bin` 运行时兜底）；`build_launch_command_with_model` MUST 仅当传入非空 `model_override` 且存在有效 `model_flag` 时注入模型参数（先对 `default_args` 中同名 `--flag`/`-m` 及 `--flag=val` 去重或替换防 CLI 报重复参数崩溃），注入位置严格位于去重后的 `default_args` 之后、`resume` 子命令之前；对于未声明 `model_flag` 的 CLI 严禁猜测或注入未知参数，且 `detect_native_default_model` MUST 返回纯模型名（不混入端点域名）并带短 TTL 缓存。

#### Scenario: 支持模型参数的 CLI 在正确参数位置注入模型并兼容 resume 子命令与 default_args 去重
- **WHEN** 用户为 `codex`（声明 `model_flag = Some("--model")` 且使用 `resume` 子命令，或 `default_args` 已包含 `--model` / `-m`）配置覆写模型并启动新建或恢复会话
- **THEN** 构造出的命令行参数自动去重/替换 `default_args` 中的重复模型参数，`--model <MODEL>` 唯一且严格位于 `default_args` 之后、`resume` 子命令之前，且终端与 `PeerInfo` 正确记录实际 `model` 与 `provider_name`

#### Scenario: 未声明模型参数的 CLI 禁止硬塞参数且本机探测返回纯模型名
- **WHEN** 用户选用未声明 `model_flag` 的自定义/小众 CLI，或调用 `detect_native_default_model("claude")` 读取含 `ANTHROPIC_BASE_URL` 的本机配置
- **THEN** 阶段路由 UI 明确提示该 CLI 跟随本机默认配置且启动命令不注入任何未知模型参数；`detect_native_default_model` 仅返回纯模型名（不含 `· host` 域名后缀）并在 TTL 缓存期内避免重复读盘

### Requirement: 后端按阶段标签智能交接路由与协同协议透出
`SwarmHub` 自动交接与默认路由 MUST 严格匹配同阶段在线终端，禁向异阶段或自由会话回退；需求侧 MUST 打标 `REQUIREMENT_PHASE_TAG = "requirement"`（`StageSlot::from_tag` 返回 `None`），无标签首次 `ExistingSession` 及 `ReusePhase` 必须调用按 `WorkspaceId` 作用域 API 单向落盘，禁跨工作区改标。开 `external_code_review` 即强制入 `Review`，`SavedTerminalEntry`/`PeerInfo`/`arbiter-ctl` 透出 `phase_tag`。

#### Scenario: 需求会话与技术方案会话启用阶段复用时按独立 phase_tag 严格隔离互不串台
- **WHEN** 全局或工作区 `planning` 槽位开启 `session_policy = ReusePhase`：用户先拉起需求会话（`phase_tag = "requirement"`）再触发 `plan_bundle`；升级重启 `restore_saved_terminal` 恢复存量 `"planning"` 需求会话、自定义重命名且 `auto_titled = false` 的旧会话与归属不明旧会话；或工作区 A（存在无标签 `codex-1`）与工作区 B（存在 `phase_tag = "planning"` 的同名 `codex-1`）共存时，在工作区 A 分别通过 `ExistingSession` 首次绑定需求或 `ReusePhase` 更新标签，随后触发对侧及 `Hub` 后台规划唤醒
- **THEN** 需求侧仅复用 `"requirement"` 终端，技术方案与 `Hub` 后台唤醒严格仅匹配 `"planning"`；`restore_saved_terminal` 严禁读取 `custom_title`，仅对 `auto_titled == true` 按受信任前缀将旧需求标题迁为 `"requirement"`、其余统一降级置 `None` 并写盘 `phase_tag_migrated = true`；UI 下拉过滤且 `ExistingSession` 硬校验拒绝跨阶段直连，且无标签终端首次 `ExistingSession` 与 `ReusePhase` 仅经按 `WorkspaceId` 作用域的 `bind_untagged_terminal_phase_tag_in_workspace` / `set_terminal_phase_tag_in_workspace` 锁死工作区 A 的 `codex-1` 并落盘 `A/terminals.json`，**工作区 B 同名 `codex-1` 内存态、`B/terminals.json` 与后台路由零串台**，3 槽模型配置零迁移

#### Scenario: 后端任务交接与方案挑刺按 phase_tag 智能路由而非盲抓首个终端
- **WHEN** 工作区同时在线 `@agy-1`（`phase_tag = planning`）与 `@agy-2`（`phase_tag = critic`）或 `@agy-3`（`phase_tag = implement`），触发任务提交、打回、需求变更同步、方案挑刺或自检修复自动流转（含工作区仅配置全局 `stage_agent_routes.json` 与重启恢复会话场景）
- **THEN** 系统严格依据目标阶段 `phase_tag` 精准命中同阶段在线终端（重启恢复终端保留 `model`、`effort` 与 `phase_tag`），不再按 `provider_id` 或最近输出时间跨阶段回退抓终端

#### Scenario: 无同阶段在线终端时路由返回空且绝不劫持异阶段或自由聊天会话
- **WHEN** 工作区不存在目标阶段（`requirement` / `planning` / `critic` / `implement`）在线终端，仅存在异阶段终端或用户手动开启的自由聊天会话（`phase_tag == None`），触发提交审查、审查打回、需求变更同步、自检修复或完成自动续派
- **THEN** `resolve_stage_agent_locked`、`resolve_stage_dispatch_pure` 与专属审查路由均不跨越隔离边界，绝不向异阶段终端或自由聊天会话注入任何自动交接消息

#### Scenario: 停止盲填非合规审查人、自动清理历史脏值并保护人工验收与打回路由
- **WHEN** 执行任务同步（`merge_openspec_tasks_with_revision` / `merge_openspec_tasks_with_revision_ex`）、方案同步、新增任务、任务派发、人工设置或清空任务审查人（`flow_update_task_meta`）、对带有历史非合规审查人（指向自由聊天、异阶段或方案挑刺终端）的任务提交审查、执行任务打回回退（`flow_reject_task_with_findings`），或勾选完成 `[人工验收]` 任务
- **THEN** 非合规审查人不被填入或通过 `flow_update_task_meta` 写入任务；`flow_update_task_meta` 允许传 `Some("")` 清空为 `reviewer = None`，写入非空值时原子校验 `external_code_review == true`、非 `[人工验收]`、`is_compliant_code_review_terminal` 且 `task.assignee != Some(rev)`（不通过即拒绝，不在错误返回路径产生写副作用），凡发生有效 `reviewer` 变更/清空 MUST 同步重置 `task.review_delivered = false`；`merge_openspec_tasks_with_revision_ex` 在 `[ ] -> [x]` 时先清理冲突脏自审并按 `has_review_gate` 拦截入 `Review` 或保持既已 `Review` 幂等，`[人工验收]` 始终保持 `reviewer == None` 且直接置 `Done`；提交审查前清理历史不合规 `reviewer`，打回回退前校验目标为合规在线 `StageSlot::Implement` 终端；任务退出 `Review` 态的全部 9 条路径及 `sanitize_overlay_reviewers_locked` 清空/修复分裂态均重置 `review_delivered = false`（`hit_escalation == true` 保留），`flow_submit_task_with_outcome` 与 `flow_deliver_code_review` 仅在真实投递或非熔断排队后落盘 `reviewer` 与 `review_delivered = true`

#### Scenario: CLI 协议完整透出终端可读身份与阶段标签
- **WHEN** 系统拉起变更专属代码审查会话（`phase_tag = code_review:<change_key>`）或需求阶段会话（`phase_tag = requirement`），并由终端或脚本执行 `arbiter-ctl peers` 或 `arbiter-ctl spec status`
- **THEN** `StageSlot::from_tag` 不将 `code_review:<change_key>` 或 `requirement` 误判为 `critic` 或 `planning`，人类可读文本摘要与 JSON 数据均完整包含每个活跃终端的 `agent_name`、`display_title`、`provider_name`、`model` 与 `phase_tag` 字段（`spec status` 同步包含有效 `stage_agent_routes`）

### Requirement: 交接消息、IPC 回执与协同时间线可读身份对齐及点击聚焦
终端注入消息头、`arbiter-ctl send` IPC 回执与 `TimelineEvent` MUST 双向透出可读会话身份与 `@agent` 短标：消息注入头格式为 `[来自 标题 (@agy-N · provider/model)]:`，`PendingMessage` 入队时 MUST 快照发送方可读头与标签以确保发送方提前退出后出队注入与 `flush_inbox` 补写时间线仍完整可读；`send` 即时投递与忙时入队回执均携带目标可读标题与 Provider/模型；`TimelineEvent` 写入时 MUST 持久化 `from_label` 与 `to_label` 快照（兼容历史无该字段的 JSONL），且终端右侧抽屉「协同时间线」展示 `标题 (@agy-N)` 并支持点击直接聚焦对应在线终端。

#### Scenario: 跨终端发送消息在注入头与回执双向呈现可读身份
- **WHEN** `@agy-6`（标题为 `增量重算`）执行 `arbiter-ctl send @agy-7 "..."`（目标标题为 `方案挑刺`），随后测试忙时入队且 `@agy-6` 在消息出队前退出
- **THEN** `@agy-7` 收到的即时或出队注入消息头均携带 `[来自 增量重算 (@agy-6 · ...)]` 且 `flush_inbox` 补写带可读快照的时间线事件，同时发送方收到包含 `方案挑刺` 与 Provider/模型信息的可读投递或入队回执

#### Scenario: 协同时间线持久化可读名称快照并支持点击聚焦在线终端
- **WHEN** 发生跨终端交接后目标终端随后退出，或目标终端仍在线时用户在终端右侧抽屉点击协同时间线条目
- **THEN** 已退出终端的历史事件仍凭借持久化的 `from_label`/`to_label` 展示可读标题（不退化为裸 ID），历史无快照旧记录平滑降级展示原 ID；在线目标条目点击后直接聚焦切换至对应终端

### Requirement: CLI 真实命令协议探测可用模型列表与可搜索下拉选择
`arbiter-plugin` MUST 通过 `discover_provider_models` 结合单 Provider `ModelSourceMode`（`UserFirstWithProbe` / `UserOnly`）异步直连 stdio/命令探测可用模型并校验真实合法模型 ID，严禁将展示名（如原生配置中的显示标题）、无效告警首词或未配路由的代理条目注入 `--model`；`CliProvider` 新增结构化 `ProviderModelEntry`、`model_source_mode` 与可选 `effort_flag`；模型选择器 MUST 按 Paseo 风格展示「展示名 + 等宽真实 ID」、支持搜索回车选中匹配项（禁直接透传自由搜索词）、支持 UI 编辑模型清单落盘及可选 `effort` 透传。

#### Scenario: 多 CLI 真实探测、离线缓存保留与三处可搜索下拉启动
- **WHEN** 用户在 CLI 阶段协同配置、Swarm 顶部 `+ Agent ▾` 或看板新建会话选择器展开模型下拉（含 `codex`、`claude`、`agy`、`cursor-agent` 350+ 项、`grok`、`opencode`、`aider`、自定义 CLI 及离线/超时场景）
- **THEN** 下拉 0ms 展示上次 `~/.arbiter/model-cache.json` 缓存并在后台静默刷新过期项（提供手动「刷新」），探测全走真实命令/stdio 管道（零 Token、不写会话、收到响应或 10s 超时立即回收子进程），离线或超时保留旧缓存不清空；无 `model_flag` 禁用，并透传 `model_override` 启动会话

#### Scenario: 展示名隔离、单 Provider 禁用探测与 Paseo 可编辑选择器安全启动
- **WHEN** 用户配置 `ModelSourceMode::UserOnly`、解析含展示名（如原生配置 `"Orchestrator (Neon)"`）或代理条目的 CLI 模型列表、使用「✎ 编辑模型」维护条目、或在 Paseo 选择器输入关键词并按回车选择模型与推理强度
- **THEN** 切换 `ANTHROPIC_BASE_URL` 立即失效旧 `claude` 缓存；`UserOnly` 禁用探测仅展示用户条目；选择器双行展示「展示名 + 等宽真实 ID」与可选 `efforts`，回车仅选中匹配项而不透传自由搜索词，编辑保存写回 `~/.arbiter/providers/<id>.toml` 并即时刷新下拉，启动命令按 `effort_flag` 安全注入可选推理强度

### Requirement: Stop-Hook 权威忙闲状态机防抢跑与无 Hook 终端长静默保活
对支持原生 `Stop` Hook 的 CLI（`agy`、`claude`、`cursor-agent`），扩展既有 `arbiter-ctl hook`（`run_hook`）MUST 处理前置与结束 JSON 事件并在外部环境稳健输出 `{}`；`terminal.rs` MUST 禁止正常 `Busy` 态 3.5s 静默判闲、禁止 PTY 读线程将 `Starting` 或 `Idle` 翻为 `Busy`、禁止 `Idle` 态键盘提交翻 `Busy`（仅 `WaitingApproval -> Busy`），且 `has_stop_hook == true` 的 `Starting` 首次结算（3.5s）与 `ctrl_c_interrupt_at` 短静默回退（3s）MUST 一律不校验 `has_active_children`，全部入 `Busy` 路径与 `try_settle_idle` 消费 `ctrl_c_interrupt_at` 结算 `Idle` 后 MUST 清零 `ctrl_c_interrupt_at = None` 与 `stop_idle_at = None`；`deliver_or_enqueue_locked`（含 `human_sender` 与非人类双分支）与 `start_scheduler_loop` MUST 统一校验 `!term.is_in_stop_idle_grace()` 遵守 1s 缓冲；`handle_ipc` 泛化保活 MUST 排除全部 `IpcRequest::NotifyState { .. }`（严禁覆盖 `WaitingApproval`），且对 `has_stop_hook == true` 终端仅在已为 `Busy` 时刷新 `last_output_at` 严禁将 `Idle` 翻为 `Busy`；无 Hook AI CLI（非 `shell`/`WaitingApproval`/`Exited`）的 `Starting` MUST 保持短静默无条件上限（无子进程 `silence_ms` 或任意 3.5s），`Busy` MUST 采用有限静默上限兜底（无子进程 15s、存在常驻 MCP/包装/工具等活跃子进程时有限上限 30s，且非 `NotifyState` IPC 持续刷新保活），严禁因常驻子进程永久假忙死锁。

#### Scenario: Stop-Hook 终端长思考不抢跑、提示符重绘/空回车/启动不卡死与双路径 1s 缓冲保活
- **WHEN** 在外部或 Arbiter 环境触发 `arbiter-ctl hook agy-pre-invocation|cursor-before-submit`，在 `agy`/`claude`/`cursor-agent`（`has_stop_hook == true`，含挂载常驻 MCP 子进程）首次启动输出欢迎横幅（`Starting` 态）、空闲态按下空回车/`/help`/`/clear`、处于 `WaitingApproval` 或 `Idle` 态执行只读 `arbiter-ctl` IPC、输出重绘提示符或长思考超 3.5s、触发 `Ctrl+C` 回退，在 `Stop -> Idle` 1s 缓冲期内分别由自动接力或人类点击触发 `deliver_or_enqueue_locked` 与 `start_scheduler_loop` 投递或人工粘贴（`inject_bracketed_paste`），以及挂载常驻 MCP/npm 包装子进程或无子进程的无 Hook AI CLI 首次 `Starting` 启动、`Busy` 静默 14s/20s/30s、无子进程静默 15s 或调用非 `NotifyState` `arbiter-ctl` IPC
- **THEN** `arbiter-ctl hook` 始终输出合法 `{}`（无 `ARBITER_WORKSPACE_ID` 亦 exit 0）且 `agy`/`claude`/`cursor-agent`（含 `beforeSubmitPrompt` + `stop`）按环境变量守卫接入；`terminal.rs:1088-1097` PTY 读线程对 `has_stop_hook == true` 仅刷新 `last_output_at` 严禁将 `Starting` 或 `Idle` 翻为 `Busy`（首次启动欢迎横幅正常保持 `Starting` 并结算 `Idle` 不死锁）；`has_stop_hook == true` 的 `Starting`（3.5s）与 `Ctrl+C`（`0x03`，3s）短静默兜底均不校验 `has_active_children`；正常 `Busy` 态绝不因静默抢跑，提示符重绘与 `Idle` 态键盘提交均不翻 `Busy`（`write_user_input_ex(..., true)` 仅允许 `WaitingApproval -> Busy`）；全部入 `Busy` 路径（`inject_bracketed_paste`、`set_explicit_state(Busy)`、`write_user_input_ex` 的 `WaitingApproval -> Busy`、无 Hook `touch_ipc_activity`）均清零 `ctrl_c_interrupt_at = None` 与 `stop_idle_at = None`，`try_settle_idle` 消费 `ctrl_c_interrupt_at` 结算 `Idle` 后清零 `None`；`handle_ipc` 排除全部 `IpcRequest::NotifyState` 不覆盖 `WaitingApproval`，且对 `has_stop_hook == true` 终端泛化 IPC 仅在已为 `Busy` 时刷新 `last_output_at`（严禁将 `Idle` 翻为 `Busy` 导致无 Stop Hook 死锁）；`deliver_or_enqueue_locked`（`human_sender` 与非人类双分支统一）与 `start_scheduler_loop` 均校验 `!term.is_in_stop_idle_grace()` 并在缓冲 1s 后严格串行出队 1 条；「立即投递」支持单条强制发送；无 Hook AI CLI（非 `shell`/`WaitingApproval`/`Exited`）的 `Starting` 按短静默无条件结算（≤ 3.5s）不卡死，`Busy` 态无子进程静默 15s 结算 `Idle`，存在常驻/活跃子进程时在 15s–30s 期间保活并在静默满有限上限 30s 后兜底结算 `Idle`（非 `NotifyState` IPC 持续刷新 `last_output_at` 重置计时）

### Requirement: 方案审核与代码审核范围红线及交接包完整改动边界
`AgentRole::Reviewer::duty_prompt`、全部方案挑刺/回流及代码审查入口 MUST 注入范围红线：方案审核严守 `proposal.md` 与当前规划文档；代码审核严禁对未确认归属或非本任务改动发起 `reject`（范围外仅可 `approve` 备注）。`arbiter-ctl spec submit` 可选 `--files`/`--commits` 声明已确认改动（含已提交改动）；`write_handoff_packet` MUST 明确区分「已确认任务改动范围」与「工作区候选参考快照」，严禁将共享 Worktree 未过滤改动宣称为完整或独占任务边界。

#### Scenario: 交接包区分已确认任务改动与共享工作区候选快照并锁定审核范围边界
- **WHEN** 并行任务 A 与任务 B 共用同一 Worktree（且存在用户既有未提交脏改动），任务 A 已提前提交部分 `git commit` 并随后触发 `spec submit`（对比传入 `--files`/`--commits` 与未传可选参数两种情况）、执行 `write_handoff_packet`，或发起方案挑刺（`design_revision > 1`）/代码审查
- **THEN** 传入 `--files`/`--commits` 时交接包「区块 A：本任务已确认改动范围」完整展示声明文件与已提交 Diff；「区块 B：工作区当前改动快照」保留未暂存/已暂存/未跟踪与 `base_head_commits..HEAD` 摘要并明确标注「候选参考，非完整或独占任务边界」，未传区块 A 时不将任务 B 或用户既有脏改动并入任务 A 审查边界且严禁对无法归属的共享改动 `reject`；全部挑刺、回流修订与审查指令均锁定范围红线
