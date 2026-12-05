# 白盒阶段协同策略与会话身份双向对齐规范

## Purpose
定义 3 能力槽位（`planning` / `critic` / `implement`）双层阶段协同策略、CLI 模型参数安全注入与本机默认模型探测、后端按 `phase_tag` 智能交接路由，以及终端注入消息/IPC 回执/协同时间线的双向可读身份对齐契约。

## ADDED Requirements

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
`SwarmHub` 全部 9 处后端自动交接与派发判定点（`IpcRequest::TaskAdd`、`sync_and_get_flow_tasks`、`flow_add_task`、`flow_dispatch_task_locked`、`flow_submit_task`、`flow_reject_task`、`flow_amend_spec`、`flow_dispatch_design_critic`、`flow_dispatch_check_fix`）及双屏布局配对 `toggle_dual_terminal_layout` MUST 摒弃隐式 `role_bindings` 回退，改为优先按 `phase_tag` 匹配同阶段最近活跃在线终端（自动排除发送者自身）并按有效槽位策略（工作区 `stage_agent_routes` 缺失时回退继承全局 `~/.arbiter/stage_agent_routes.json`）与活跃状态择优；`SavedTerminalEntry` MUST 持久化 `model` 与 `phase_tag`；`PeerInfo` 与 `arbiter-ctl peers` / `spec status` MUST 在数据与人类可读文本均完整透出 `display_title`、`provider_name`、`model` 与 `phase_tag`（`spec status` 同步透出有效 `stage_agent_routes`），方案挑刺指令 MUST 附带真实规划会话标识或 `arbiter-ctl peers` 指引。

#### Scenario: 后端任务交接与方案挑刺按 phase_tag 智能路由而非盲抓首个终端
- **WHEN** 工作区同时在线 `@agy-1`（`phase_tag = planning`）与 `@agy-2`（`phase_tag = critic`）或 `@agy-3`（`phase_tag = implement`），触发 `TaskAdd` 自动派发、任务提交、打回、需求变更同步、方案挑刺或自检修复自动流转（含工作区未覆写仅配置全局 `stage_agent_routes.json` 与应用重启恢复会话场景）
- **THEN** 系统依据目标阶段 `phase_tag` 与继承自工作区/全局的槽位策略精准命中对应阶段在线终端（重启恢复终端保留 `model` 与 `phase_tag`），且下发给审查者的挑刺指令注入真实规划终端标识而非 `@规划终端` 占位符

#### Scenario: CLI 协议完整透出终端可读身份与阶段标签
- **WHEN** 终端或脚本执行 `arbiter-ctl peers` 或 `arbiter-ctl spec status`
- **THEN** 人类可读文本摘要与 JSON 数据均完整包含每个活跃终端的 `agent_name`、`display_title`、`provider_name`、`model` 与 `phase_tag` 字段（`spec status` 同步包含有效 `stage_agent_routes`）

### Requirement: 交接消息、IPC 回执与协同时间线可读身份对齐及点击聚焦
终端注入消息头、`arbiter-ctl send` IPC 回执与 `TimelineEvent` MUST 双向透出可读会话身份与 `@agent` 短标：消息注入头格式为 `[来自 标题 (@agy-N · provider/model)]:`，`PendingMessage` 入队时 MUST 快照发送方可读头与标签以确保发送方提前退出后出队注入与 `flush_inbox` 补写时间线仍完整可读；`send` 即时投递与忙时入队回执均携带目标可读标题与 Provider/模型；`TimelineEvent` 写入时 MUST 持久化 `from_label` 与 `to_label` 快照（兼容历史无该字段的 JSONL），且终端右侧抽屉「协同时间线」展示 `标题 (@agy-N)` 并支持点击直接聚焦对应在线终端。

#### Scenario: 跨终端发送消息在注入头与回执双向呈现可读身份
- **WHEN** `@agy-6`（标题为 `增量重算`）执行 `arbiter-ctl send @agy-7 "..."`（目标标题为 `方案挑刺`），随后测试忙时入队且 `@agy-6` 在消息出队前退出
- **THEN** `@agy-7` 收到的即时或出队注入消息头均携带 `[来自 增量重算 (@agy-6 · ...)]` 且 `flush_inbox` 补写带可读快照的时间线事件，同时发送方收到包含 `方案挑刺` 与 Provider/模型信息的可读投递或入队回执

#### Scenario: 协同时间线持久化可读名称快照并支持点击聚焦在线终端
- **WHEN** 发生跨终端交接后目标终端随后退出，或目标终端仍在线时用户在终端右侧抽屉点击协同时间线条目
- **THEN** 已退出终端的历史事件仍凭借持久化的 `from_label`/`to_label` 展示可读标题（不退化为裸 ID），历史无快照旧记录平滑降级展示原 ID；在线目标条目点击后直接聚焦切换至对应终端
