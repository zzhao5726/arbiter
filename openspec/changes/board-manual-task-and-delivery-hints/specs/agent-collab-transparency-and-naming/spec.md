# 后端阶段路由严格隔离与审查人治理增量规范

## Purpose

收紧后端按阶段智能交接与默认审查人路由契约至严格同阶段在线终端匹配，彻底移除向异阶段终端与自由聊天会话的降级回退，定义变更专属代码审查会话标签与隔离约束，停止向任务盲填非合规审查人并在提交审查前复核清理历史脏审查人字段，同时保障 `[人工验收]` 任务始终无审查人。

## MODIFIED Requirements

### Requirement: 后端按阶段标签智能交接路由与协同协议透出
`SwarmHub` 全部后端自动交接与默认目标路由 MUST 严格仅匹配同阶段合规在线终端（`phase_tag` 命中目标 `StageSlot` 或 `code_review:<change_key>`），彻底移除向异阶段终端与自由聊天会话的降级回退，无合规终端时 MUST 返回空；任务同步/新增/派发 MUST 停止盲填非合规审查人，`[人工验收]` 任务 MUST 始终无审查人且不误拦进 `Review`，提审前 MUST 清理历史脏审查人；`SavedTerminalEntry`、`PeerInfo` 与 `arbiter-ctl peers`/`spec status` MUST 完整透出可读身份与 `phase_tag`。

#### Scenario: 后端任务交接与方案挑刺按 phase_tag 智能路由而非盲抓首个终端
- **WHEN** 工作区同时在线 `@agy-1`（`phase_tag = planning`）与 `@agy-2`（`phase_tag = critic`）或 `@agy-3`（`phase_tag = implement`），触发任务提交、打回、需求变更同步、方案挑刺或自检修复自动流转（含工作区仅配置全局 `stage_agent_routes.json` 与重启恢复会话场景）
- **THEN** 系统严格依据目标阶段 `phase_tag` 精准命中同阶段在线终端（重启恢复终端保留 `model` 与 `phase_tag`），不再按 `provider_id` 或最近输出时间跨阶段回退抓终端

#### Scenario: 无同阶段在线终端时路由返回空且绝不劫持异阶段或自由聊天会话
- **WHEN** 工作区不存在目标阶段（`planning` / `critic` / `implement`）在线终端，仅存在异阶段终端或用户手动开启的自由聊天会话（`phase_tag == None`），触发提交审查、审查打回、需求变更同步、自检修复或完成自动续派
- **THEN** `resolve_stage_agent_locked` 与专属审查路由均返回 `None`，系统绝不向异阶段终端或自由聊天会话注入任何自动交接消息

#### Scenario: 停止盲填非合规审查人、自动清理历史脏值并保护人工验收任务
- **WHEN** 执行任务同步、方案同步、新增任务、任务派发，或对带有历史非合规审查人（指向自由聊天、异阶段或方案挑刺终端）的任务提交审查，或勾选完成 `[人工验收]` 任务
- **THEN** 非合规审查人不被填入任务；`[人工验收]` 任务始终保持 `reviewer == None` 且勾选 `[x]` 直接置为 `Done`；提交审查前复核发现历史 `reviewer` 不合规时拒绝误投并自动清理 `task.reviewer = None`

#### Scenario: CLI 协议完整透出终端可读身份与阶段标签
- **WHEN** 系统拉起变更专属代码审查会话（`phase_tag = code_review:<change_key>`），并由终端或脚本执行 `arbiter-ctl peers` 或 `arbiter-ctl spec status`
- **THEN** `StageSlot::from_tag` 不将 `code_review:<change_key>` 误判为 `critic` 或其他阶段槽位，人类可读文本摘要与 JSON 数据均完整包含每个活跃终端的 `agent_name`、`display_title`、`provider_name`、`model` 与 `phase_tag` 字段（`spec status` 同步包含有效 `stage_agent_routes`）
