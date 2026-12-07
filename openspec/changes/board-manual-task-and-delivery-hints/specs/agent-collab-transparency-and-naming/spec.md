# 后端阶段路由严格隔离与审查人治理增量规范

## Purpose

收紧后端按阶段智能交接与默认审查人路由契约至严格同阶段在线终端匹配，彻底移除向异阶段终端与自由聊天会话的降级回退，定义变更专属代码审查会话标签与隔离约束，停止向任务盲填非合规审查人并在提交审查前复核清理历史脏审查人字段，同时保障 `[人工验收]` 任务始终无审查人。

## MODIFIED Requirements

### Requirement: 后端按阶段标签智能交接路由与协同协议透出
`SwarmHub` 自动交接与默认目标路由 MUST 严格匹配同阶段在线终端（`phase_tag` 命中目标 `StageSlot` 或 `code_review:<change_key>`），禁止向异阶段或自由聊天会话回退；非合规审查人禁止写入、`flow_update_task_meta` 有效修改/清空审查人须同步重置 `review_delivered = false`、`[人工验收]` 始终无审查人、打回须校验 `StageSlot::Implement`、合并须保持 `Review` 幂等并还原 `tasks.md`、周期 `sanitize_overlay_reviewers_locked` 须在默认模式下保留已手动投递且合规在线的活跃 `Review` 审查人（仅显式关闭开关或离线/不合规时清空）并在清空 `reviewer` 或修复分裂态及离开 `Review` 态须重置 `review_delivered`、`flow_submit_task_with_outcome` 与 `flow_deliver_code_review`（须校验 `task.assignee` 互斥）须先检熔断并依 `deliver_or_enqueue_locked` 真实投递结果决定 `review_delivered` 与返回枚举；`SavedTerminalEntry`、`PeerInfo` 与 `arbiter-ctl` MUST 完整透出 `phase_tag`。

#### Scenario: 后端任务交接与方案挑刺按 phase_tag 智能路由而非盲抓首个终端
- **WHEN** 工作区同时在线 `@agy-1`（`phase_tag = planning`）与 `@agy-2`（`phase_tag = critic`）或 `@agy-3`（`phase_tag = implement`），触发任务提交、打回、需求变更同步、方案挑刺或自检修复自动流转（含工作区仅配置全局 `stage_agent_routes.json` 与重启恢复会话场景）
- **THEN** 系统严格依据目标阶段 `phase_tag` 精准命中同阶段在线终端（重启恢复终端保留 `model` 与 `phase_tag`），不再按 `provider_id` 或最近输出时间跨阶段回退抓终端

#### Scenario: 无同阶段在线终端时路由返回空且绝不劫持异阶段或自由聊天会话
- **WHEN** 工作区不存在目标阶段（`planning` / `critic` / `implement`）在线终端，仅存在异阶段终端或用户手动开启的自由聊天会话（`phase_tag == None`），触发提交审查、审查打回、需求变更同步、自检修复或完成自动续派
- **THEN** `resolve_stage_agent_locked` 与专属审查路由均返回 `None`，系统绝不向异阶段终端或自由聊天会话注入任何自动交接消息

#### Scenario: 停止盲填非合规审查人、自动清理历史脏值并保护人工验收与打回路由
- **WHEN** 执行任务同步（`merge_openspec_tasks_with_revision` / `merge_openspec_tasks_with_revision_ex`）、方案同步、新增任务、任务派发、人工设置或清空任务审查人（`flow_update_task_meta`）、对带有历史非合规审查人（指向自由聊天、异阶段或方案挑刺终端）的任务提交审查、执行任务打回回退（`flow_reject_task_with_findings`），或勾选完成 `[人工验收]` 任务
- **THEN** 非合规审查人不被填入或通过 `flow_update_task_meta` 写入任务；`flow_update_task_meta` 允许传 `Some("")` 清空为 `reviewer = None`，写入非空值时原子校验 `external_code_review == true`、非 `[人工验收]`、`is_compliant_code_review_terminal` 且 `task.assignee != Some(rev)`（不通过即拒绝，不在错误返回路径产生写副作用），凡发生有效 `reviewer` 变更/清空（切换合规审查人、`Some("")` 清空或因 `assignee` 冲突自动清空）MUST 同步重置 `task.review_delivered = false`；`merge_openspec_tasks_with_revision_ex`（移除 `&& prev.review_rounds == 0` 条件，无论初审或返工轮 `review_rounds >= 1` 均一致拦截，且不误拦已置 `Done` 的 `flow_approve_task`）在 `[ ] -> [x]` 时仅当 `external_code_review == true` 且存在合规在线且与 `task.assignee` 互斥的 `code_review:<skey>` 会话才拦截进入 `Review`（填入该 `reviewer` 并协同记录 `md_checked_pending_review` 或入队），若 `prev.status == Review` 且仍满足 `has_independent_rev` 则保持 `Review` 幂等（不穿透 `Done`、不重复写事件），同时 `hub.rs` 拦截后释放锁并调用 `update_workspace_task_done_state(..., false)` 将 `tasks.md` 同步还原为 `[ ]`，无合规独立审查人或 `external_code_review == false` 时直接进入 `Done`；`[人工验收]` 任务始终保持 `reviewer == None` 且勾选 `[x]` 直接置为 `Done`；提交审查前复核发现历史 `reviewer` 不合规时拒绝误投并自动清理 `task.reviewer = None`；`sanitize_overlay_reviewers_locked` 区分周期清理（`force_clear_when_disabled = false`，在 `external_code_review == false` 时保留已手动投递且合规在线的活跃 `Review` 审查人）与 `flow_set_external_code_review(false)` 显式关闭开关（传 `true` 全量清空），在清理不合规/离线/崩溃 `AgentState::Exited` 审查人及修复 `reviewer == None && review_delivered == true` 分裂态时同步置 `review_delivered = false`；打回回退前校验目标仍为合规在线 `StageSlot::Implement` 终端，严禁回投自由聊天或异阶段会话；任务退出 `Review` 态的全部 9 条路径（`flow_approve_task`、`flow_reject_task_with_findings` 的 `!hit_escalation` 分支、`flow_resolve_escalation`、`flow_reopen_task`、`flow_manual_complete_task`、`flow_claim_task`、`flow_hot_swap_task`、`dispatch_task_locked` 及 `merge_openspec_tasks_with_revision`）均重置 `review_delivered = false`，而 `flow_reject_task_with_findings` 命中 `hit_escalation == true` 仍停留在 `Review` 态时保留 `review_delivered`；`flow_submit_task_with_outcome` 与 `flow_deliver_code_review`（先复核任务 `Review && !is_manual` 并以 `task.assignee` 互斥校验 `is_compliant_code_review_terminal`，非人类调用方同时与 `actor` 互斥）必须先检查自动跳转熔断阻断（命中则不往 `inboxes` 塞滞留脏消息）并调用 `deliver_or_enqueue_locked`，仅在 `Ok(true)` 或非熔断排队 `Ok(false)` 后落盘 `reviewer` 与 `review_delivered = true`，熔断阻断或投递失败 `Err` 时严禁置 `review_delivered = true` 或返回 `Delivered`（`flow_submit_task_with_outcome` 回滚 `reviewer = None, review_delivered = false` 并写 `review_pending_undelivered` 返回 `NotAutoDelivered`，`flow_deliver_code_review` 返回 `Err` 由调用方兜底），准确区分已投递/后台拉起入队/未投递回执供提示细分

#### Scenario: CLI 协议完整透出终端可读身份与阶段标签
- **WHEN** 系统拉起变更专属代码审查会话（`phase_tag = code_review:<change_key>`），并由终端或脚本执行 `arbiter-ctl peers` 或 `arbiter-ctl spec status`
- **THEN** `StageSlot::from_tag` 不将 `code_review:<change_key>` 误判为 `critic` 或其他阶段槽位，人类可读文本摘要与 JSON 数据均完整包含每个活跃终端的 `agent_name`、`display_title`、`provider_name`、`model` 与 `phase_tag` 字段（`spec status` 同步包含有效 `stage_agent_routes`）
