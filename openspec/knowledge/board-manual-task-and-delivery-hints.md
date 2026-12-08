# 看板人工验收闭环、方案自动挑刺回流、跨会话隔离、修订指纹与交付收口治理 知识沉淀

| 属性 | 内容 |
|------|------|
| 仓库 | `arbiter` |
| 变更标识 | `board-manual-task-and-delivery-hints` |
| 来源分支 | `board-lifecycle-ux-overhaul` |
| 归档分支 | `openspec-archive/board-lifecycle-ux-overhaul` |
| 归档日期 | 2026-12-08 |
| 归档变更目录 | `openspec/changes/archive/2026-12-08-board-manual-task-and-delivery-hints` |
| 关联主规范 | `openspec/specs/agent-collab-transparency-and-naming/spec.md`、`openspec/specs/board-stage-workflow-and-delivery/spec.md`、`openspec/specs/lsp-service-management/spec.md`、`openspec/specs/openspec-doc-standards-and-apply-loop/spec.md`、`openspec/specs/worktree-repo-scope-diagnosis/spec.md` |

## 1. 需求背景与目标
### 1. 既有运行态交互与调度痛点（v1）
1. **顶栏交付按钮状态遮挡与可归档判定失真**：顶栏 `交付 (0)` 按钮右上角圆点遮挡文字，且「可归档」判定条件偏宽，点击后的跳转目标与用户进入归档收尾的预期不一致。
2. **`[人工验收]` 任务缺少 `Doing` 态闭环且存在后端调度与展示缺陷**：`[人工验收]` 任务在 `Doing`（验收中）态缺乏直接完成、提 Bug 或退回待办的操作闭环；同时存在自身认领误报「任务正在执行中」、并行调度与自动拾取误将人工验收任务派给 AI、人类完成任务后自动续派下一任务断链，以及任务时间轴直接暴露原始英文事件标识等问题。
3. **终端空闲提示条信息过载且存在假滞留**：任务详情中的终端空闲提示条未区分「空闲」与「离线」，将「提交审查」作为强动作按钮容易误送半成品；终端恢复忙碌输出后提示仍滞留不消，且该提示会误作用于人工任务。

### 2. 新增流程断点与现网缺陷痛点（v2）
4. **方案生成/同步与挑刺修订缺少自动闭环与熔断机制**：方案生成或增量同步完成后仍需人工手动发起挑刺；挑刺结论为阻塞后又需人工复制结论去修订方案并再次手动触发挑刺，既增加重复操作成本，又缺乏可配置开关与轮次上限保护。
5. **方案页与需求页存在双横幅堆叠及并发重派风险**：方案页存在活跃派发横幅时仍与黄色「需求已变 · 需增量同步」横幅双条叠放，且增量同步运行期间方案页顶栏主按钮未被禁用，存在并发重派风险；需求页在活跃派发期间同样与外部需求漂移横幅同时叠放。
6. **「需求」页顶栏主按钮未按子页区分且页内存在重复入口**：需求页顶栏主按钮未随「孵化 / 提案 / 变更记录」子页动态切换，且与孵化左栏列表头「新建孵化」及提案详情页右上角「发起变更」按钮重复，违反单入口原则。
7. **两段式需求变更存在两处现网 Bug**：派发「影响探索」后，若用户切换工作区/变更或清空草稿，系统会误删已被探索提示词引用的附件目录；探索完成后若内存活跃阶段被其他派发覆盖或客户端重启，打开需求变更弹窗时丢失探索结论的自动回填。

### 3. 跨会话串话与交叉互审路由冲突痛点（v3）
8. **后端自动交接路由缺少严格阶段隔离，存在劫持无关会话风险**：后端自动交接与默认路由在工作区缺少同阶段在线终端时，会按厂商或最近输出时间盲目回退至异阶段终端或用户手动自由聊天会话并强行注入消息；任务同步与派发流程还会盲填非合规审查人，甚至在 `[人工验收]` 任务上误设审查人或误拦勾选完成。
9. **方案挑刺会话与代码交叉互审隐式耦合，与自动挑刺冲突**：并行开发将“工作区存在在线方案评审/挑刺终端”隐式视为开启外部代码交叉互审，导致方案自动挑刺拉起的终端把后续开发强行拖入跨会话逐条提交审查模式，缺少显式开关解耦。
10. **外部代码交叉互审缺少
…(已截断)

## 2. 本仓实际实现变更
### 提交记录
- 38cf3a7 feat(index,app): 实现多语言 LSP 独立受管目录与按任务键分桶并发管理
- 0421b66 fix(app,swarm): prevent stale openspec snapshot from reverting approved tasks
- 4885746 fix(app): refresh model picker on input change and guard model_override on spawn
- 58ade08 fix(plugin): preserve model cache on probe failure and fix models_cmd & atomic save
- f131414 feat(board,swarm,plugin,workspace,ctl): v7/v8 worktree governance, model picker, stop-hook state machine & full-width deliver tab
- 2800a63 feat(board,swarm,plugin): v4/v5 fingerprint governance, 3-slot dispatch, review contract alignment & session self-healing
- 1e4a7ce feat(board): complete v3 auto-critic replan, strict phase isolation, and external code review decoupling
- 13def18 feat(board,swarm): manual acceptance workflow, stop_hook_hint lifecycle and archive-ready delivery hint
- b907037 fix(board): deduplicate report-bug CTA from empty states
- a5f2a75 chore(app): remove dead_code leftovers from board_view removal for zero warnings
- aafba10 fix(board): add initial generate-plan CTA and sync deliver drawer scope on open
- 9df389d feat(board,swarm,git,ctl): board lifecycle ux overhaul, dual-path bug req and partial index delivery

### 核心改动文件清单
```text
A	crates/arbiter-app/src/board/bugs_view.rs
A	crates/arbiter-app/src/board/deliver_drawer.rs
A	crates/arbiter-app/src/board/design_view.rs
A	crates/arbiter-app/src/board/mod.rs
A	crates/arbiter-app/src/board/req_view.rs
A	crates/arbiter-app/src/board/subbar.rs
A	crates/arbiter-app/src/board/tasks_view.rs
D	crates/arbiter-app/src/board_view.rs
M	crates/arbiter-app/src/code_view.rs
M	crates/arbiter-app/src/lsp_ui.rs
M	crates/arbiter-app/src/main.rs
M	crates/arbiter-app/src/modals.rs
M	crates/arbiter-app/src/state.rs
M	crates/arbiter-app/src/swarm_view.rs
M	crates/arbiter-app/src/ui_tokens.rs
M	crates/arbiter-app/src/updater.rs
M	crates/arbiter-app/src/workspace_rail.rs
M	crates/arbiter-ctl/src/main.rs
M	crates/arbiter-git/src/lib.rs
M	crates/arbiter-index/src/lib.rs
M	crates/arbiter-index/src/lsp_installer.rs
M	crates/arbiter-index/src/lsp_registry.rs
M	crates/arbiter-plugin/src/lib.rs
A	crates/arbiter-plugin/src/models.rs
M	crates/arbiter-plugin/src/openspec.rs
M	crates/arbiter-plugin/src/provider.rs
M	crates/arbiter-swarm/src/flow.rs
M	crates/arbiter-swarm/src/hub.rs
M	crates/arbiter-swarm/src/lib.rs
M	crates/arbiter-swarm/src/protocol.rs
M	crates/arbiter-swarm/src/terminal.rs
M	crates/arbiter-workspace/src/worktree_ops.rs
```

<details><summary>变更统计</summary>

```text
crates/arbiter-app/src/board/bugs_view.rs      | 2179 ++++++
crates/arbiter-app/src/board/deliver_drawer.rs | 2893 +++++++
crates/arbiter-app/src/board/design_view.rs    | 3134 ++++++++
crates/arbiter-app/src/board/mod.rs            | 1672 ++++
crates/arbiter-app/src/board/req_view.rs       | 1941 +++++
crates/arbiter-app/src/board/subbar.rs         | 1017 +++
crates/arbiter-app/src/board/tasks_view.rs     | 2227 ++++++
crates/arbiter-app/src/board_view.rs           | 9828 -----------------------
crates/arbiter-app/src/code_view.rs            |   60 -
crates/arbiter-app/src/lsp_ui.rs               |  613 +-
crates/arbiter-app/src/main.rs                 |  179 +-
crates/arbiter-app/src/modals.rs               | 6256 ++++++---------
crates/arbiter-app/src/state.rs                | 9048 ++++++++++++++++-----
crates/arbiter-app/src/swarm_view.rs           | 1892 ++---
crates/arbiter-app/src/ui_tokens.rs            |  236 +-
crates/arbiter-app/src/updater.rs              |    5 -
crates/arbiter-app/src/workspace_rail.rs       |    1 +
crates/arbiter-ctl/src/main.rs                 |  250 +-
crates/arbiter-git/src/lib.rs                  |  630 +-
crates/arbiter-index/src/lib.rs                |    8 +-
crates/arbiter-index/src/lsp_installer.rs      |  453 +-
crates/arbiter-index/src/lsp_registry.rs       |   30 +-
crates/arbiter-plugin/src/lib.rs               |   61 +-
crates/arbiter-plugin/src/models.rs            | 1070 +++
crates/arbiter-plugin/src/openspec.rs          |  924 ++-
crates/arbiter-plugin/src/provider.rs          |   83 +-
crates/arbiter-swarm/src/flow.rs               |  744 +-
crates/arbiter-swarm/src/hub.rs                | 9989 +++++++++++++++++-------
crates/arbiter-swarm/src/lib.rs                |   25 +-
crates/arbiter-swarm/src/protocol.rs           |   17 +-
crates/arbiter-swarm/src/terminal.rs           |  110 +-
crates/arbiter-workspace/src/worktree_ops.rs   |   14 +-
32 files changed, 36846 insertions(+), 20743 deletions(-)
```
</details>

## 3. 技术方案与架构要点
### 本仓技术方案 (`design.md`)
---

## 4. 任务与验收沉淀
- 任务完成度：49/50
- [x] 1.1 下沉公共人工判定并在自动调度中排除 `[人工验收]` 任务：修改 `crates/arbiter-swarm/src/flow.rs` 与 `crates/arbiter-swarm/src/lib.rs`，导出 `is_manual_acceptance_task` 与 `is_human_actor` 作为单一真相源，并在 `unblocked_next_todo`（含 `preferred_assignee` 与全局回退分支）严格排除 `[人工验收]` 任务（关联 `design.md` §4.1）；验证方式：运行 `cargo test -p arbiter-swarm` 验证带 `[人工验收]` 前置或阻塞场景下 `unblocked_next_todo` 单测全部通过。
- [x] 1.2 修复人类续派与组派发漏口并完善 `stop_hook_hint` 生命周期：修改 `crates/arbiter-swarm/src/hub.rs`，复用 `crate::flow::is_human_actor`；在 `flow_dispatch_group` 与 `flow_mark_parallel_tasks_doing` 排除 `[人工验收]` 任务；修复 `flow_manual_complete_task`、`flow_approve_task` 与 `dispatch_task_locked`（先 `trim_start_matches('@')` 再判 `!is_human_actor`），过滤人类执行者并回退 `StageSlot::Implement` 解析在线 AI 终端；在 `mark_stop_hook_hint_locked` 排除 `[人工验收]` 及人类认领任务；新增 `clear_stop_hook_hint_for_agent_locked` 并在 `start_scheduler_loop`（检测到 `Busy`）与 `IpcRequest::NotifyState { state: Busy }` 触发清除并落盘；直接复用并完善既有 `flow_clear_stop_hint`（补齐 `if t.stop_hook_hint` 守卫并返回 `bool`）（关联 `design.md` §4.1、§4.2）；验证方式：运行 `cargo test -p arbiter-swarm` 验证组派发/并行标 Doing 排除人工任务、人类完成与审批自动续派 AI 终端、`Idle` 不置位人工任务、`Busy` 自动清提示及 `flow_clear_stop_hint` 单测通过。
- [x] 2.1 升级 `arbiter-app` 状态引擎以支撑人工验收闭环、防串台清空、提 Bug 联动与抽屉直达：修改 `crates/arbiter-app/src/state.rs`，复用 `arbiter_swarm::{is_human_actor, is_manual_acceptance_task}`；在 `board_dispatch_parallel_apply` 过滤 `[人工验收]` 并完善纯人工任务提示；在 `manual_complete_risk_reasons` 排除 `[人工验收]` 及人类认领任务的执行中误告警；新增 `board_manual_accept_note_input`、`pending_manual_accept_note_clear` 与 `consume_pending_manual_accept_note_clear(window, cx)`，将 `confirming_manual_complete_task` 升级为 `Option<(String, Vec<String>, Option<String>)>` 并在取消/关闭弹窗/切工作区时统一清零；新增 `request_manual_complete_task_with_note` 与 `board_manual_complete_task_with_note`（显式透传 `window`）；新增 `bug_last_auto_title` 与 `open_bug_modal_for_task`（在相关清理点清零）；新增 `focus_workspace_terminal`、`board_dismiss_stop_hook_hint`（调用 `flow_clear_stop_hint`）与 `open_or_toggle_deliver_drawer_at_archive`（完整同步 `clear_drawer_user_cleared_flag`、`archive_modal_confirm_step`、`refresh_diffs` 与 `refresh_openspec_snapshot`）（关联 `design.md` §4.2、§4.3、§4.4）；验证方式：运行 `cargo test -p arbiter-app` 验证 `board_dispatch_parallel_apply` 过滤、`manual_complete_risk_reasons` 不误报及状态切换清理单测通过。
- [x] 3.1 重构顶栏「交付 · 可归档」提示、持久化归档判定与抽屉 Tab 2 直达：修改 `crates/arbiter-app/src/board/mod.rs`，删除覆盖 `交付 (0)` 文字的 6px 绝对定位绿点；拆分 `all_auto_tasks_done`（并按含/不含人工验收区分「开始执行」禁用 Tooltip 文案）与纯函数 `is_overlay_archived` / `is_archive_ready_hint`（结合持久化 `stage_history` 归档事件校验非空任务、全部任务含人工验收均 `Done`、无未关闭 Open Bug、`deliver_count == 0`、存在活跃未归档变更）；就绪时使用基于 `tokens.success` 的可点击 `h_flex()` 渲染 `交付 · 可归档` + 绿色对勾图标及动态 Tooltip，点击调用 `open_or_toggle_deliver_drawer_at_archive` 直达「归档收尾」（关联 `design.md` §4.4）；验证方式：运行 `cargo test -p arbiter-app` 验证 `is_overlay_archived` 与 `is_archive_ready_hint` 全边界条件单测及 `cargo check -p arbiter-app` 无告警通过。
- [x] 3.2 重构任务详情 `stop_hook_hint` 提示条、`[人工验收]` `Doing` 闭环、属性隔离及时间轴标签：修改 `crates/arbiter-app/src/board/tasks_view.rs`，在 `render_tasks_view` 入口消费 `consume_pending_manual_accept_note_clear` 并在切换 `board_selected_task_key` 时置清输入标志与清理 `confirming_manual_complete_task`；重构 `stop_hook_hint` 提示条排除人工任务、区分空闲与离线文案并收敛为「查看终端 / 提交审查（次级）/ × 忽略」；在 `Doing && is_manual` 态提供「验收通过（主 CTA，透传 `window`）+ 提 Bug + 退回待办」及内联可选验收结论输入框，彻底隐藏「提交审查」与「热转交」，且 `render_task_detail_attrs` 禁止将 `[人工验收]` 任务执行者改派 AI；在 `render_manual_complete_confirm` 透传 `window`；保留存量 `Review` 态人工任务「通过勾选 / 重开待办」；修复 `task_event_kind_label` 同时匹配 `"manual_complete"` 与 `"manual_completed"`（关联 `design.md` §4.2、§4.3）；验证方式：运行 `cargo test -p arbiter-app` 验证 `task_event_kind_label` 与任务详情渲染逻辑单测通过。
- [x] 4.1 执行全工作区编译检查、单元测试与无窗口自检：在业务仓根目录执行 `cargo check --workspace`、`cargo test -p arbiter-swarm`、`cargo test -p arbiter-app` 与 `cargo run -p arbiter-app -- --self-check`（关联 `test-plan.md` §1）；验证方式：所有命令均以退出码 `0` 通过且零跳过或放宽断言。
- [x] 4.2 [人工验收] 验证顶栏归档提示、`[人工验收]` 闭环流转与终端空闲提示行为：按 `test-plan.md` §2–§4 逐项验证顶栏 `交付 · 可归档` 直达「交付 → 归档收尾」子页、`[人工验收]` 任务 `Doing` 态验收通过/提 Bug/退回待办、以及 AI 终端空闲/离线/恢复 `Busy` 自动清除提示条与手动忽略（关联 `test-plan.md` §2–§4）；验证方式：全部关键路径场景人工操作通过并记录验收结果。
- [x] 5.1 扩展流程配置与运行时模型并修复任务同步审查人守卫：修改 `crates/arbiter-swarm/src/flow.rs` 与 `crates/arbiter-swarm/src/lib.rs`，在 `WorkspaceFlowConfig` 新增 `auto_critic_replan`（默认 `true`）与 `external_code_review`（默认 `false`），在 `FlowRuntimeOverlay` 新增 `auto_critic_last_key`、`auto_replan_last_key`、`auto_critic_replan_rounds` 与 `pending_auto_critic_key`，在 `FlowTask` 新增 `review_delivered`（均带 `#[serde(default)]`）；导出 `code_review_phase_tag` 与 `is_code_review_phase_tag`；修订 `merge_openspec_tasks_with_revision` 保障 `[人工验收]` 任务始终无审查人且勾选直达 `Done`，仅合规独立审查人存在时拦截入 `Review`（关联 `design.md` §4.5、§4.7）；验证方式：运行 `cargo test -p arbiter-swarm` 验证存量 JSON 反序列化兼容与合并守卫单测通过。
- [x] 5.2 收紧后端阶段路由隔离、实现专属代码审查投递与收口共享决策广播：修改 `crates/arbiter-swarm/src/hub.rs`，重构 `resolve_stage_agent_locked` 彻底移除厂商与最近输出跨阶段/自由聊天回退；新增 `resolve_code_review_agent_locked`、`is_compliant_code_review_terminal`、`sanitize_overlay_reviewers_locked`、`flow_set_auto_critic_replan`、`flow_set_external_code_review`、`PendingCodeReviewRequest` 队列、`flow_deliver_code_review` 与 `flow_mark_review_undelivered`；停止 `sync_and_get_flow_tasks`、`flow_sync_design_from_disk`、`flow_add_task` 与 `dispatch_task_locked` 盲填非合规审查人；在 `flow_submit_task` 投递前复核清理历史脏审查人（并严格隔离 `[人工验收]` 任务）、仅投递本变更 `code_review:<skey>` 会话并在未自动投递时写入 `review_pending_undelivered` 时间线与 `SpecSubmit`「等待审查（未自动投递）」回执；在 `flow_sync_design_from_disk` 写盘置位 `pending_auto_critic_key`；收紧 `flow_dispatch_design_critic` 提示词仅由 `arbiter-ctl spec critic pass|block` 驱动；修改 `flow_record_decision` 停止广播 `[共享决策同步]` 并改为落盘 `decisions.md` + 写时间线事件；同步更新 `hub.rs` 关联旧单测（关联 `design.md` §4.5、§4.7）；验证方式：运行 `cargo test -p arbiter-swarm` 验证严格路由隔离、脏审查人清理、未投递回执与决策去广播单测全部通过。
- [x] 6.1 实现方案自动挑刺与可配置阻塞回流熔断编排及后台静默终端拉起：修改 `crates/arbiter-app/src/state.rs`，扩展 `resolve_stage_dispatch_terminal_inner` 与 `resolve_stage_dispatch_terminal_silent`（后台静默拉起不切 Tab/不抢焦点且 `custom_phase_tag` 强制 `SpawnNew` 防劫持挑刺终端），为 `dispatch_openspec_plan_bundle_core` 与 `finish_plan_bundle_dispatch` 增加 `silent_background` 支持；新增 `auto_chain_suppressed`（在 `clear_board_dispatch_state` 手动 `×` 取消时记录抑制键）、纯函数 `should_auto_dispatch_critic`（含事件门禁防止存量旧变更误触发）与 `should_auto_replan_on_critic_block`、`toggle_auto_critic_replan`、`board_dispatch_design_critic_background` 与 `dispatch_critic_block_revision`（携带阻塞结论且 `preserve_done_tasks = true`）；在 `refresh_openspec_snapshot_with_fetch` 回调中串联生成/同步闭合→自动挑刺→阻塞回流修订与 `max_auto_review_rounds` 熔断（关联 `design.md` §4.5）；验证方式：运行 `cargo test -p arbiter-app` 验证幂等防重入、2 轮熔断与手动 `×` 取消不续派单测通过。
- [x] 6.2 解耦并行开发交叉互审开关、接入专属代码审查会话后台静默拉起与修复两段式变更缺陷：修改 `crates/arbiter-app/src/state.rs`，新增 `toggle_external_code_review`、`process_pending_code_reviews`（置于心跳轮询活跃工作区早退前跨工作区消费 `hub.take_pending_code_reviews()`，按序拉起或复用 `code_review:<skey>` 终端并调用带终态复核的 `flow_deliver_code_review`，失败则调用 `flow_mark_review_undelivered`）及 `board_dispatch_code_review`（手动派发独立审查）；修改 `board_dispatch_parallel_apply` 移除在线挑刺终端隐式推断并改读 `flow_cfg.external_code_review`；修复 `dispatch_amend_explore_internal` 派发成功后释放 `active_amend_draft_id = None` 与 `submit_amend_proposal_only` 正文内联引用保护；在 `open_amend_requirement_modal` 新增 `load_disk_amend_explore_summary` 磁盘摘要兜底回填（关联 `design.md` §4.6、§4.7）；验证方式：运行 `cargo test -p arbiter-app` 验证并行派发开关解耦、草稿附件目录保护与磁盘探索摘要回填单测通过。
- [x] 7.1 升级看板顶栏方案主按钮、防并发重派、需求子页主按钮切换与外部互审配置开关：修改 `crates/arbiter-app/src/board/mod.rs`，在 `plan_generating` 补齐 `"incremental_recompute"`；当方案处于当前版本 `Block` 且自动回流关闭/熔断/抑制时将方案顶栏主 CTA 切为「修订方案」；需求页按 `ReqSubTab` 在「孵化」子页切为「新建孵化」、「提案 / 变更记录」子页（已有非空提案）统一为「更新需求」；在顶栏 `···` 配置 Popover 暴露持久化「外部代码交叉互审」`Switch`（关联 `design.md` §4.5、§4.6、§4.7）；验证方式：运行 `cargo test -p arbiter-app` 与 `cargo check -p arbiter-app` 无告警通过。
- [x] 7.2 收敛方案页与需求页单横幅、补齐挑刺回流控制并移除需求页重复按钮：修改 `crates/arbiter-app/src/board/design_view.rs`（`drift_banner` 仅在 `dispatch_bar.is_none()` 时渲染；挑刺详情页新增「挑刺阻塞自动回流修订」`Switch`、轮次上限与熔断提示，并在 `Block` 关闭/熔断时提供「修订方案」按钮）与 `crates/arbiter-app/src/board/req_view.rs`（`req-external-drift-banner` 仅在 `dispatch_bar.is_none()` 时渲染；移除孵化左栏头重复按钮 `req-disc-new-btn` 但保留空态引导；移除提案详情右上角重复按钮 `req-detail-amend-btn`）（关联 `design.md` §4.5、§4.6）；验证方式：运行 `cargo check -p arbiter-app` 与 `cargo test -p arbiter-app` 通过。
- [x] 8.1 在开发执行入口暴露「外部代码交叉互审」开关并补齐 `Review` 态未投递提示与「派发独立审查」入口：修改 `crates/arbiter-app/src/board/tasks_view.rs`，在 `render_tasks_subbar` 右侧执行入口区增加紧凑「外部代码交叉互审」`Switch`（同步 `cfg.external_code_review`）；在 `render_task_detail_header` 与 `render_task_detail_pane` 的 `Review` 态（`!is_manual`）中，当 `!task.review_delivered` 时明确渲染「等待审查（未自动投递）」提示，并在 header 提供「派发独立审查」按钮（调用 `board_dispatch_code_review`）与既有「通过勾选 / 打回」并列（关联 `design.md` §4.7）；验证方式：运行 `cargo check -p arbiter-app` 与 `cargo test -p arbiter-app` 通过。
- [x] 9.1 执行 v2+v3 全工作区编译检查、单元测试与无窗口自检：在业务仓根目录执行 `cargo check --workspace`、`cargo test -p arbiter-swarm`、`cargo test -p arbiter-app`、`cargo test -p arbiter-plugin` 与 `cargo run -p arbiter-app -- --self-check`（关联 `test-plan.md` §1）；验证方式：所有命令均以退出码 `0` 通过且零告警、零跳过。
- [x] 9.2 [人工验收] 验证方案自动挑刺回流熔断、单横幅/主按钮去重、变更附件保护与跨会话隔离治理：按 `test-plan.md` §5–§9 逐项人工验证自动挑刺与 2 轮熔断、方案/需求单横幅与子页主按钮去重、两段式变更附件保护与重启回填、以及自由聊天防劫持/开关解耦/专属代码审查后台静默拉起复用/`Review` 态未投递兜底/共享决策不广播（关联 `test-plan.md` §5–§9）；验证方式：全部关键路径人工操作通过并记录验收结果。
- [x] 10.1 抽取多仓方案修订指纹与规范校验纯内容指纹单一真相源（`crates/arbiter-plugin` / `hub.rs` / `state.rs`）：在 `crates/arbiter-plugin/src/openspec.rs`（并通过 `lib.rs` 导出）新增 `DESIGN_DOCS_FINGERPRINT_PREFIX = "v2:"`、`compute_design_docs_sha256(&[(String, PathBuf)]) -> Option<String>`（纳入 `overall-design.md`、`design.md`、`specs/**/*.md`、`test-plan.md`，显式排除 `proposal.md`、`tasks.md`、`bugs/`）、`compute_legacy_design_docs_sha256(&[(String, PathBuf)]) -> Option<String>`（严格复刻旧版 v1 含 `tasks.md` 无前缀口径供存量基线比对）、`is_legacy_design_docs_fingerprint` 与 `compute_validate_docs_sha256(&Path, &str, &[PathBuf]) -> Option<String>`（纳入 `.openspec.yaml`、`proposal.md`、`overall-design.md`、`design.md`、`design-constraints.md`、`specs/**/*.md`、`test-plan.md`、`changes.sql`、`config-changes.*`，显式排除 `tasks.md`、`bugs/`，按 `canonicalize` 绝对路径去重排序，消除 `"spec-root"`/`"SpecHub"` 差异），替换 `hub.rs`（`L6561/L9210`、`L2815`）与 `state.rs`（`L13362/L27455`、`L13359/L21080`）的重复实现；保持 `compute_change_dir_fingerprint_multi` 仅服务于 1.5s 后台目录轮询（关联 `test-plan.md` §10 `TC-27`–`TC-29`）；验证方式：单元测试确认多仓与路径别名输入下 `hub.rs` 与 `state.rs` 指纹完全一致，仅修改 `tasks.md` 或 `mtime` 时两类 SHA-256 均不变、`compute_legacy_design_docs_sha256` 与旧算法等价且轮询指纹仍捕获 `tasks.md` 变更。
- [x] 10.2 接入规范校验内容哈希双向重算、存量双分支升级与多页面统一回退（`flow.rs` / `hub.rs` / `state.rs` / `design_view.rs` / `deliver_drawer.rs`）：为 `ValidateSnapshot` 与 `ValidateReportState` 新增 `#[serde(default)] pub docs_sha256: Option<String>`，并在 `ArbiterApp` 新增 `last_validate_docs_sha256` 与 `last_change_dir_fingerprint` 缓存字段（同步工作区/变更重置清理）；更新 `set_validate_snapshot` 签名接入 `docs_sha256` 并同步更新 `hub.rs` 内 `SpecValidate` 及所有单测调用点；改造 `validate_openspec_action`（`state.rs:21076-21103`）后台同步计算 `compute_validate_docs_sha256` 写入 `set_validate_snapshot` 与 `ValidateReportState.docs_sha256` 并立即刷新 `last_validate_docs_sha256` 与 `last_change_dir_fingerprint` 内存缓存（防改文档后早于 1.5s 刷新重校瞬时误判 `stale`）；新增 `flow_upgrade_design_docs_sha256_baseline` 与 `upgrade_legacy_design_baseline_if_unmodified`（在 11 处真实函数——`flow_set_design_sync_in_progress(ws_id, true)`、`flow_mark_proposal_content_drifted`、`flow_amend_requirement_ex`、`flow_mark_proposal_version`、`flow_mark_design_dirty_rollback`、`flow_add_task`、`flow_delete_task`、`flow_approve_task`、`flow_manual_complete_task`、`flow_reject_task_with_findings`、`flow_reopen_task`——获取 `self.workspaces.lock()` 之前的无锁入口调用以无损升级未改旧基线，严禁持锁调用防自死锁且对 `v2:` 基线零 IO），并在 `reconcile_design_docs_sha256_on_refresh` 严格依次排在 `design_sync_in_progress || plan_dispatch_active`、`aborted_plan_reconcile_guard` `None` 定格、`proposal_content_drifted` 与 `Some(aborted_sha)` 抑制之后将无 `"v2:"` 前缀旧基线静默升级且不递增 `design_revision`；修复 `flow_sync_design_from_disk` 对 `compute_design_docs_sha256 == None` 判定为未变化（保留原基线），补齐存量无 `v2:` 基线双分支契约（仅短锁预判为旧格式时锁外计算 `compute_legacy_design_docs_sha256`：`legacy_sha == prev` 静默升级不升版、不清挑刺，`legacy_sha != prev` 正常升版不漏升），并使 `flow_sync_design_from_disk` / `flow_bump_design_revision` 仅在 `snap.docs_sha256.is_none()` 时翻转 `snap.fingerprint`；移除 `state.rs`（`L13525/L21846/L27524`）单向强置 `stale = true`，抽出 `is_validate_report_stale` 双向重算与 `should_prefer_validate_snapshot`（放宽同秒 `snap.at == m.at` 下 `ok` / `docs_sha256` / `report` / 旧指纹变更覆盖，供 `state.rs:13512` 与 `resolve_validate_report_for` 共用防吞同秒 CLI 快照），并在 `ArbiterApp` 新增 `resolve_validate_report_for` 结合内存缓存无 IO 判 `stale`（冷启动无缓存默认 `false`）统一 `design_view.rs`（`resolve_validate_display_state` 保留 `source` 透出）与 `deliver_drawer.rs` 渲染视图（关联 `test-plan.md` §10 `TC-28`–`TC-29`）；验证方式：单元测试与交互验证确认 `validate_openspec_action` 同步更新 `docs_sha256` 与两项内存缓存、`should_prefer_validate_snapshot` 支持同秒差异覆盖、`resolve_validate_display_state` 保留 `source`、11 处无锁入口调用 `upgrade_legacy_design_baseline_if_unmodified` 无自死锁、`flow_sync_design_from_disk` 在“未改方案文档/经前置升级后仅改 `tasks.md`”静默升级不升版且在“修订方案文档后直接 `sync-design`”正常升版、`spec validate && spec sync-design` 后多页面状态最新且存量快照零报错兼容。
- [x] 11.1 实现需求/方案/实施三槽位并发隔离与消除幽灵条目锁死（`state.rs` / `board/subbar.rs` / `board/mod.rs` / `modals.rs`）：在 `ArbiterApp` 新增独立需求槽位 `board_req_dispatch_state: HashMap<WorkspaceId, OpenSpecDispatchState>`（承载 `amend_explore`、`proposal_finalize`、`proposal`），与方案槽位 `board_dispatch_state`（承载 `plan_bundle`、`incremental_recompute`、`critic`）、实施槽位 `board_apply_dispatch_state` 彻底解耦；新增 `clear_board_req_dispatch_state` 并在 `subbar.rs`（`L398-417`、`L476-480`、`L528-550`）、`modals.rs`（`L9660`）、`board/mod.rs`（`L545-583`）及 `state.rs` 后台轮询/状态清理/派发读写点逐一完成读写分流（其中 `clear_req_dispatch` 须显式保留 `"proposal"` 单工件完成清理分支 `a.id == "proposal" && a.status == Done`，防止单点派发 `"proposal"` 永不自动清理）；改造 `clear_board_dispatch_state`（`state.rs:13619-13637`）移除旧 `"amend_explore"` 分支并在命中写盘方案阶段时同步移除 `auto_replan_in_flight` 且调用 `hub.flow_set_design_sync_in_progress(ws_id, false)`；改造 `confirm_mark_design_synced`（`state.rs:16976-16991`）与 `rollback_design_mark_dirty`（`state.rs:17045-17060`）改为匹配目标 `active_phase` 后调用 `board_dispatch_state.remove(&ws_id)`（不再留 `active_phase = None` 幽灵条目），并将 `has_active_dispatch`（`state.rs:13559`）收紧为 `board_dispatch_state.get(&ws_id).is_some_and(|ds| ds.active_phase.is_some())`（关联 `design.md` §4.5、`test-plan.md` §10 `TC-30`）；验证方式：单测及交互验证确认需求探索/提案定稿/单点 `"proposal"` 并发、点击「确认已同步」/「撤销同步」及手动 `×` 取消写盘方案派发均不产生幽灵条目或滞留 `design_sync_in_progress`/`auto_replan_in_flight`、不阻塞方案自动挑刺与回流，取消或完成需求派发不影响方案状态。
- [x] 11.2 完成异步回流闭环、失败可观测退避、系统挑刺豁免与 `Block` 态 UI 交互修复（`state.rs` / `hub.rs` / `board/mod.rs` / `design_view.rs`）：`dispatch_critic_block_revision` 固定传 `bump_design_revision = false`，统一在该函数内校验 `Block` 后、清理抑制/归零轮次前原子插入 `auto_replan_in_flight` 并 `cx.notify()` 同时覆盖手动与自动路径，新增 `auto_chain_retry_backoff`，向 `dispatch_openspec_plan_bundle_core` 与 `finish_plan_bundle_dispatch` 透传 `track_replan_in_flight` 与 `auto_replan_ctx`：所有提前返回、异步错误、`window_handle.update` 失效兜底及投递成败路径均释放 `in_flight`，仅自动路径确认真正投递成功后写入幂等键与轮次、失败按 `auto_chain_retry_backoff` 退避（第 1 次失败 30s 冷却、第 2 次失败置 `i64::MAX` 暂停同版本自动重试并在 `set_notice(true, ...)` 提示手动恢复；手动触发/切开关/存设置/切工作区或版本时清理）；修改 `resolve_stage_dispatch_terminal_inner` 返回 `Result<(String, bool), String>`（保留 `newly_spawned: bool`）修复 `state.rs:L19374/19447` 静默吞错；`hub.rs` `flow_dispatch_design_critic` 对 `actor == "auto"` 豁免 `is_auto_hop` / `MAX_AUTO_HOPS` 并同步改造 `hub.rs:L434-474` `start_scheduler_loop`（移除整工作区级 `if ws_state.circuit_broken { continue; }` 短路，改为 `has_msg` 按 `q.iter().any(|m| !ws_state.circuit_broken || !m.is_auto_hop)` 预检，熔断态通过 `position(|m| !m.is_auto_hop)` + `remove` 扫描出队首个 `!m.is_auto_hop` 消息消除队头阻塞，且触达上限时 `break` 改 `continue`）；`board/mod.rs:L718-749` 与 `design_view.rs:L1347-1396` 在 `CriticOutcome::Block` 且版本对齐时始终展示「修订方案」，将按钮禁用条件统一纳入 `app.auto_replan_in_flight.contains(&ws_id)`（`!has_active_change || critic_running || plan_generating || replan_in_flight`）并补齐 5 分支精准状态文案（第 1 分支纳入 `replan_in_flight`）（关联 `design.md` §4.5、`test-plan.md` §10 `TC-30`–`TC-32`）；验证方式：单测与 UI 验证覆盖单次递增 `design_revision`、异步失败提示与 30s/`i64::MAX` 退避防风暴、熔断态复用终端队头滞留 `is_auto_hop == true` 消息时 `actor == "auto"` 挑刺消息仍正常出队不卡死、以及手动/自动修订 `in_flight` 防并发双发与 `Block` 5 分支文案验证。
- [x] 12.1 补齐后端路由、任务同步合并、`sanitize_overlay_reviewers_locked` 与退出审查态重置防线（`flow.rs` / `hub.rs`）：① `flow_update_task_meta` 支持 `Some("")` 清空为 `reviewer = None`，传入非空值时原子校验 `external_code_review == true`、非 `[人工验收]`、`is_compliant_code_review_terminal` 且 `task.assignee != Some(rev)`（不合规立即返回 `Err` 且无写副作用），凡发生有效 `reviewer` 变更/清空（切换合规审查人 `@rev1 -> @rev2`、传 `Some("")` 清空或因 `assignee` 冲突自动清空）MUST 同步重置 `task.review_delivered = false`；② 在 `flow.rs` 提取 `merge_openspec_tasks_with_revision_ex` 并移除 `&& prev.review_rounds == 0` 条件（`flow.rs:996`），令 `hub.rs`（`sync_and_get_flow_tasks` / `flow_sync_design_from_disk`）对齐 `proposal.md` L162：仅当 `external_code_review == true` 且存在合规在线非自审 `code_review:<skey>` 时对初审及返工轮（`review_rounds >= 1`）统一拦截 `[ ] -> [x]` 入 `Review` 并填入 `reviewer`（不误拦已先置 `Done` 的 `flow_approve_task`），`prev.status == Review` 且仍满足 `has_independent_rev` 时保持 `Review` 幂等（不穿透落入 `Done`、不重复写事件），无合规独立审查人或开关关闭时直接入 `Done`，并在 `hub.rs` 拦截后追加 `md_checked_pending_review` 时间线且释放锁后调用 `update_workspace_task_done_state(..., false)` 将 `tasks.md` 还原为 `[ ]`；③ `flow_reject_task_with_findings` 回退 `task.assignee` 前校验 `StageSlot::Implement` 合规性；④ `sanitize_overlay_reviewers_locked` 新增 `force_clear_when_disabled: bool` 区分周期清理（`sync_and_get_flow_tasks` 与 `flow_sync_design_from_disk` 传 `false`，在 `external_code_review == false` 时保留 `status == Review && review_delivered && !is_manual && is_compliant_code_review_terminal` 防默认模式手动独立审查 1.5s 被清空）与显式关开关（`flow_set_external_code_review(ws_id, false)` 传 `true` 全量清空），清空 `t.reviewer = None` 时（含审查会话崩溃 `AgentState::Exited` 或显式关闭 `external_code_review`）同步置 `t.review_delivered = false` 并修复 `t.reviewer.is_none() && t.review_delivered` 分裂态，同时任务退出 `Review` 态全部 9 条路径（`flow_approve_task`、`flow_reject_task_with_findings` 的 `!hit_escalation` 分支、`flow_resolve_escalation`、`flow_reopen_task`、`flow_manual_complete_task`、`flow_claim_task`、`flow_hot_swap_task`、`dispatch_task_locked` 及 `merge_openspec_tasks_with_revision` 的 `Review->Done`/`Done->Todo`）统一重置 `review_delivered = false`，而 `flow_reject_task_with_findings` 命中 `hit_escalation == true` 仍停留 `Review` 态时保留 `review_delivered`（关联 `design.md` §4.7、`test-plan.md` §11 `TC-33`–`TC-34`）；验证方式：覆盖上述 4 项约束（含 `flow_update_task_meta` 切换/清空重置 `review_delivered`、周期清理保留默认模式手动已投递活跃 `Review` 审查人而显式关开关传 `true` 全清、返工轮 `review_rounds >= 1` 勾选拦截、连续两次合并幂等、审查会话 `Exited` 同步清 `review_delivered` 及分裂态自愈与升级裁决保留 `review_delivered`）的 `arbiter-swarm` 单元测试全部通过。
- [x] 12.2 补齐真实投递结果驱动落盘、审查人下拉过滤、结构化投递回执细分、未投递守卫与时间线中文标签（`hub.rs` / `state.rs` / `tasks_view.rs`）：① `tasks_view.rs` 审查人下拉框仅在 `external_code_review` 开启且非 `[人工验收]` 时开放并仅列出合规非自审 `code_review:<skey>` 在线会话；② 新增 `ReviewDeliveryOutcome`（`Delivered` / `QueuedBackgroundSpawn` / `NotAutoDelivered`）及 `flow_submit_task_with_outcome`，与 `flow_deliver_code_review`（先只读复核任务仍为 `Review && !is_manual` 并以 `task.assignee.as_deref()` 作为 `exclude` 校验 `is_compliant_code_review_terminal` 且非人类 `actor` 额外校验 `target_clean != actor_clean` 防人工触发绕过自审）统一改为先检测熔断阻断（命中则置 `circuit_broken = true` 且不入 `ws.inboxes` 滞留脏消息）并调用 `deliver_or_enqueue_locked`、再依据真实结果落盘 `reviewer`/`review_delivered` 与返回枚举（仅 `Ok(true)` 或非熔断正常排队 `Ok(false)` 置 `review_delivered = true`；熔断阻断或投递失败 `Err` 时绝不置 `review_delivered = true` 或返回 `Delivered`——`flow_submit_task_with_outcome` 回滚 `reviewer = None, review_delivered = false` + 写 `review_pending_undelivered` + 返回 `NotAutoDelivered`，`flow_deliver_code_review` 返回 `Err` 由调用方触发 `flow_mark_review_undelivered`），更新 `SpecSubmit` / `TaskUpdate` / `board_submit_task` 精确区分「等待审查（未自动投递，后台拉起独立审查会话中）」与「等待审查（未自动投递）」；③ `tasks_view.rs:L1407` 未投递提示条增加 `!task.escalated` 守卫（`task.status == SwarmTaskStatus::Review && !is_manual && !task.escalated && !task.review_delivered`）防止已升级人工裁决任务误显横幅；④ `tasks_view.rs` `task_event_kind_label` 补齐 `review_delivered`、`md_checked_pending_review`、`review_escalated`、`parallel_dispatched` 可读中文标签（关联 `design.md` §4.7、`test-plan.md` §11 `TC-33`–`TC-34`）；验证方式：`arbiter-app` 与 `arbiter-swarm` 单元测试（含 `flow_deliver_code_review` 人工触发拒绝对 `task.assignee` 自审、熔断阻断、`deliver_or_enqueue_locked` 失败与非熔断排队 `Ok(false)` 分支断言）及交互验证通过。
- [x] 13.1 执行 v4 全工作区编译检查、单元测试与无窗口自检：在业务仓根目录执行 `cargo check --workspace`、`cargo test -p arbiter-plugin`、`cargo test -p arbiter-swarm`、`cargo test -p arbiter-app` 与 `cargo run -p arbiter-app -- --self-check`（关联 `test-plan.md` §1、§10、§11）；验证方式：所有命令均以退出码 `0` 通过且零告警、零跳过。
- [x] 13.2 [人工验收] 验证 v4 方案指纹隔离、三槽位挑刺回流与模块 8 对齐修复：按 `test-plan.md` §10–§11 逐项人工验证仅改 `tasks.md` 不触发修订版本漂移与校验失效、多页面 `spec validate && spec sync-design` 状态一致、三槽位并发与确认已同步不锁死、手动/自动修订 `Block` 态「修订方案」5 分支文案/交互与防双发、熔断态系统自动挑刺不被队头阻塞、以及 `Review` 态返工轮拦截/退回/下拉/回执与时间线中文标签（关联 `test-plan.md` §10–§11）；验证方式：全部关键路径人工操作通过并记录验收结果。
- [x] 14.1 扩展 `CriticStepInput` 修订中态、补齐 `design_view.rs` 5 处状态分支并矫正刷新清理与跨帧对账抑制顺序：修改 `crates/arbiter-app/src/board/design_view.rs` 与 `crates/arbiter-app/src/state.rs`，在 `CriticStepInput` 新增 `plan_revising: bool`（由 `render_design_view` 传入 `plan_generating || app.auto_replan_in_flight.contains(&ws_id)`），调整 `CriticStepInput::badge()` 优先级使修订中优先返回 `Some("方案修订中")`（信息色调，说明正在修订方案）并禁用 `render_critic_detail_pane` 的「标为通过」「重新挑刺」按钮；无运行中修订且版本失配时旧 `Block` 返回 `Some("已修订 · 待重审")`、旧 `Pass` 维持 `Some("已过期 · 需重审")`；同步补齐 `design_view.rs` 全部 5 处硬编码映射分支：`L290-298`（副栏 `status_label/color`）、`L966-972`（左栏 `critic_dot`）、`L1077-1083`（详情 `badge_tone`）、`L1151-1159`（详情 `status_desc`）及 `L1305-1310`（「最近挑刺结论」卡片抽 `stale_verdict_pill_label` 对失配旧 `Block` 显示「历史阻塞 · 方案已修订」、旧 `Pass` 维持「版本已过期」），并更新对应单测；在 `state.rs` 为 `reconcile_design_docs_sha256_on_refresh` 确定完整签名 `(hub, ws_id, change_key, disk_sha, plan_dispatch_active, last_seen_sha, aborted_guard)`，严格按 8 步执行：在途写盘早退（`design_sync_in_progress || plan_dispatch_active`）→ `aborted_guard == Some(None)` 立即定格为 `Some(curr_sha)` 并返回 `false`（即使 `proposal_content_drifted == true` 亦立即定格）→ `proposal_content_drifted` 早退 → `Some(aborted_sha)` 跨帧半成品抑制（`aborted_sha == curr` 持续跳过；`!= curr` 解除抑制）→ 旧非 `v2:` 指纹静默升级 → 升版，并将 `refresh_openspec_snapshot_with_fetch` 中的 `clear_plan_dispatch`（与 `clear_req_dispatch`）移至 `reconcile_design_docs_sha256_on_refresh` 之前执行——正常闭合当帧先完成 `reconcile` 升版再重读最新 `overlay` 进入 `should_auto_dispatch_critic`，若命中 `agent_exited` 异常退出则直接写入 `aborted_plan_reconcile_guard` 并跳过本帧及后续同指纹刷新对账，补齐单测（关联 `design.md` §4.5、§4.8、`test-plan.md` §10 `TC-29`、§12 `TC-35`）；验证方式：运行 `cargo test -p arbiter-app` 验证 `CriticStepInput` 修订中优先、5 处分支与 `stale_verdict_pill_label`、`reconcile_design_docs_sha256_on_refresh` 在活跃修订中、`proposal_content_drifted == true` 下 `incremental_recompute` 中止立即定格半成品（并在用户改方案后 `confirm_restore_proposal_baseline_snapshot` 清漂移时正常对账而不吞合法编辑）及跨多帧刷新持续跳过半成品升版与旧基线升级、以及 `clear_plan_dispatch` 先于 `reconcile`（正常闭合当帧先升版再挑刺）单测全部通过。
