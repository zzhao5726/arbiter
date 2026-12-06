# 看板人工验收闭环、方案自动挑刺回流与跨会话隔离治理技术方案

---

## 1. 背景与约束

### 1.1 与既有架构的一致性
对照仓内 `docs/architecture.md` 与 `openspec/config.yaml`（`schema: spec-driven`），本方案严格复用既有分层架构，无跨层违例：
- **`arbiter-swarm`（终端池与 SpecFlow 状态机）**：`flow.rs` 负责任务/缺陷领域模型及纯函数调度判定，补充 `auto_critic_replan` / `external_code_review` 配置、自动挑刺/回流状态追踪、`review_delivered` 状态、专属代码审查标签 `code_review:<skey>` 与任务合并守卫；`hub.rs` 维护 `workspaces` 锁、300ms 后台巡检线程与本地 IPC 处理，收紧 `resolve_stage_agent_locked` 为严格同阶段隔离、收口 `flow_record_decision` 全员终端广播、清理历史脏审查人并通过轻量待拉起审查队列与 `ArbiterApp` 协同。`SwarmHub` 不反向依赖 `PluginHost`。
- **`arbiter-app`（GPUI 看板视图与状态协调）**：`board/mod.rs`、`board/design_view.rs`、`board/req_view.rs`、`board/tasks_view.rs` 与 `state.rs` 沿用「`320px` 紧凑左清单 + 右原地详情」与「右侧非阻塞交付抽屉」布局，扩展方案自动挑刺与回流熔断编排、后台静默终端拉起（含专属代码审查会话 `code_review:<skey>`）、单横幅互斥/单入口去重、两段式变更草稿附件保护与磁盘探索摘要兜底回填。

### 1.2 核心工程约束
1. **数据与协议向后兼容**：不新增 `SwarmTaskStatus` 枚举变体（维持 `Todo / Doing / Review / Done`），不改变存量 CLI 命令参数格式。
2. **零锁反转死锁风险**：`terminal.rs` 的 PTY 读线程在持有终端状态锁时严禁反向调用 `SwarmHub` 写 `overlay`；`stop_hook_hint` 自动清除统一由 `hub.rs` 的 300ms 后台巡检线程与 `IpcRequest::NotifyState` 入口顺序持锁完成；`SwarmHub` 入队 `PendingCodeReviewRequest` 后通过 `notify_ui()` 唤醒 `ArbiterApp` 在无 Hub 锁状态下后台静默拉起终端。
3. **不改动已有本地自检项机制**：不合并或移除交付抽屉中的 `FlowCheckKind::Manual` 检查项。
4. **单目录向前兼容**：所有新增持久化字段（`auto_critic_replan` 默认 `true`、`external_code_review` 默认 `false`、`FlowRuntimeOverlay` 自动挑刺/回流追踪字段、`FlowTask.review_delivered` 默认 `false`）统一使用 `#[serde(default)]` 兼容存量工作区 JSON。
5. **后台静默拉起禁抢焦点**：后台自动拉起终端（自动挑刺、自动回流修订或专属代码审查）严禁调用 `activate_workspace_terminal`、切换 `MainTab::Swarm` 或抢占当前终端焦点。
6. **规范与单测一致**：同步修订既有 `agent-collab-transparency-and-naming` 协议与 `hub.rs` 关联单测，消除旧回退策略与严格同阶段隔离契约之间的冲突。

---

## 2. 目标与非目标

### 2.1 技术目标
1. **顶栏「交付 / 可归档」提示重构**：删除覆盖 `交付 (0)` 文字的 6px 绝对定位绿点；收严可归档就绪判定（要求全部任务含 `[人工验收]` 均 `Done`、无未关闭 Open Bug、`deliver_count == 0` 且有活跃未归档变更）；就绪时切换为 `交付 · 可归档` + 绿色对勾图标及直达 Tab 2「归档收尾」交互。
2. **`[人工验收]` 任务 `Doing` 闭环及 3 处缺陷修复**：补齐 `Doing`（验收中）态「验收通过（支持可选结论）/ 提 Bug / 退回待办」闭环并隐藏无效入口；消除 `manual_complete_risk_reasons` 对自身认领的误告警；修复 `board_dispatch_parallel_apply` / `unblocked_next_todo` 误派人工任务、`flow_manual_complete_task` 续派 `@user` 断链及 `task_event_kind_label` 漏匹配 `"manual_completed"` 的缺陷；保留存量 `Review` 态人工任务兜底入口。
3. **`stop_hook_hint` 降噪与自动清除**：重写提示文案区分空闲与离线，收敛操作为「查看终端 / 提交审查（次级）/ × 忽略」；终端恢复 `Busy` 时自动清除该提示并持久化；`mark_stop_hook_hint_locked` 与渲染守卫严格排除 `[人工验收]` 及人类认领任务。
4. **方案自动挑刺与可配置阻塞回流熔断**：方案生成/同步闭合且无未处理提案漂移时默认后台按 `StageSlot::Critic` 自动派发挑刺（不抢焦点）；新增默认开启且可持久化的 `auto_critic_replan` 开关，开启时遇到新 `CriticOutcome::Block` 自动携带结论增量修订（保留 `[x]`），按 `(proposal_version, design_revision)` 幂等防重入并复用 `max_auto_review_rounds`（默认 2 轮）熔断，手动 `×` 取消同版本不续派；关闭或熔断时停在阻塞态并提供「修订方案」主按钮；收口 `flow_dispatch_design_critic` 指令仅由 `arbiter-ctl spec critic pass|block` 驱动。
5. **方案页与需求页单横幅互斥及防并发重派**：方案页与需求页在存在活跃派发横幅时隐藏各自漂移横幅，确保顶部始终最多显示 1 条横幅；`plan_generating` 补齐 `"incremental_recompute"` 防并发重派。
6. **「需求」页顶栏主按钮按子页动态切换并去重**：「孵化」子页顶栏主按钮切为「新建孵化」并移除左栏列表头重复按钮（保留空态引导）；「提案 / 变更记录」子页顶栏主按钮统一为「更新需求」并移除提案详情页右上角重复的「发起变更」按钮。
7. **修复两段式需求变更两处现网 Bug**：派发「影响探索」成功后立即解除 `active_amend_draft_id` 绑定（并在纯提交时检查正文内联引用）防止误删草稿附件目录；打开空变更弹窗时若内存活跃阶段非 `"amend_explore"`，自动回退读取磁盘对应修订探索摘要 `amend-explore-<change>-rev<rev>-summary.md` 回填。
8. **跨会话严格阶段隔离与外部代码交叉互审治理**：`resolve_stage_agent_locked` 彻底移除厂商与最近输出回退，严格仅匹配同阶段合规在线终端，无合规终端时返回 `None` 绝不劫持自由聊天或异阶段会话；停止向任务盲填非合规审查人，提交前复核清理历史脏审查人，`[人工验收]` 始终无审查人；新增默认关闭的持久化开关 `external_code_review` 解耦方案挑刺与并行开发；开启后首个 `Review` 任务在后台静默拉起 1 个专属 `code_review:<skey>` 会话（不抢焦点且同变更复用）；未自动投递时三端明确提示「等待审查（未自动投递）」并提供「派发独立审查」按钮；收口 `flow_record_decision` 仅落盘 `decisions.md` 并刷时间线，停止向全员终端广播 `[共享决策同步]`。

### 2.2 非目标（Non-Goals）
- 不新增 `SwarmTaskStatus` 枚举状态（维持 `Todo / Doing / Review / Done`）。
- 不合并或移除交付抽屉中的 `FlowCheckKind::Manual` 自检项。
- 不重构看板 4 主 Tab（`需求 | 方案 | 开发 | BUG`）与右侧交付抽屉的整体几何布局。
- 不支持无上限的自动挑刺-修订死循环（受 `max_auto_review_rounds` 上限与手动取消约束）。
- 不限制用户手动显式指定的点对点会话消息发送（`arbiter-ctl send @agent`）。

---

## 3. 核心流程与架构图

### 3.1 并发调度与人工完成自动续派隔离流程

```mermaid
flowchart TD
    A["触发并发调度 / 组派发 / 完成续派"] --> B{"是否包含 [人工验收] 任务?"}
    B -- "是" --> C["board_dispatch_parallel_apply / flow_dispatch_group / flow_mark_parallel_tasks_doing / unblocked_next_todo 跳过该任务"]
    B -- "否" --> D["筛选无阻塞 Todo 任务"]
    C --> E{"存在可派发的自动任务?"}
    D --> E
    E -- "否 (如仅剩人工验收)" --> F["提示无自动任务可派发并保持人工控制"]
    E -- "是" --> G["检查当前完成任务或目标 assignee 是否为人类"]
    G -- "is_human_actor == true" --> H["flow_manual_complete_task / flow_approve_task 过滤人类并置 preferred_ai = None"]
    G -- "AI 终端" --> I["沿用原 AI assignee 作为优先目标"]
    H --> J["dispatch_task_locked 清洗 '@' 并过滤人类后按 StageSlot::Implement 解析在线 AI 终端"]
    I --> J
    J --> K["正常派发下一任务, 续派不断链"]
```

### 3.2 `stop_hook_hint` 生命周期与清除时序

```mermaid
sequenceDiagram
    participant T as "PTY 终端"
    participant H as "SwarmHub (300ms 巡检 / IPC)"
    participant O as "FlowRuntimeOverlay (flows/*.json)"
    participant UI as "tasks_view.rs / state.rs"

    T->>H: "状态结算为 Idle 或 NotifyState(Idle)"
    H->>H: "mark_stop_hook_hint_locked 检查"
    alt "is_human_actor || is_manual_acceptance_task"
        H-->>O: "忽略, 不写入 stop_hook_hint"
    else "AI 执行中的普通 Doing 任务"
        H->>O: "置位 stop_hook_hint = true 并落盘"
        H->>UI: "notify_ui() 触发刷新"
        UI-->>UI: "展示 '@agent 已空闲, 任务仍在进行中' 或 '@agent 已离线'"
    end

    alt "终端重新输出进入 Busy 或 NotifyState(Busy)"
        T->>H: "AgentState::Busy"
        H->>O: "clear_stop_hook_hint_for_agent_locked 置 false 并落盘"
        H->>UI: "notify_ui() 自动消除提示条"
    else "用户手动操作"
        UI->>UI: "点击「查看终端」聚焦目标终端"
        UI->>H: "点击次级「提交审查」-> flow_submit_task (清空 hint)"
        UI->>H: "点击「× 忽略」-> flow_clear_stop_hint (清空 hint)"
    end
```

### 3.3 `[人工验收]` 任务状态流转与界面操作收口

```mermaid
stateDiagram-v2
    [*] --> Todo: "从 tasks.md 解析且含 [人工验收]"
    Todo --> Doing: "点击「开始验收」-> flow_claim_task(user)"
    Todo --> Done: "点击「标记完成」-> manual_complete"
    Doing --> Done: "主 CTA「验收通过(含可选结论)」-> flow_manual_complete_task"
    Doing --> Todo: "次级「退回待办」-> flow_reopen_task"
    Doing --> Doing: "次级「提 Bug」-> 打开提 Bug 弹窗预填任务"
    Review --> Done: "存量兼容「通过勾选」-> flow_approve_task"
    Review --> Todo: "存量兼容「重开待办」-> flow_reopen_task"
    Done --> Todo: "「重开待办」-> flow_reopen_task"
```

### 3.4 方案「生成/同步 → 自动挑刺 → 阻塞回流修订」熔断流程

```mermaid
flowchart TD
    P1["plan_bundle 或 incremental_recompute 闭合"] --> P2{"无未处理提案漂移 且 未通过或跳过 且 同版本未派发 且 未被取消抑制?"}
    P2 -- "否" --> P9["维持当前态，不自动派发"]
    P2 -- "是" --> P3["后台按 StageSlot::Critic 静默派发方案挑刺 (不抢焦点)"]
    P3 --> P4["记录 auto_critic_last_key = (proposal_ver, design_rev)"]
    P4 --> P5{"挑刺上报 CriticOutcome"}
    P5 -- "Pass (通过)" --> P6["归零 auto_critic_replan_rounds · 闭环完成"]
    P5 -- "Block (阻塞)" --> P7{"auto_critic_replan 开启 且 轮次小于上限 且 同版本未回流 且 未被抑制?"}
    P7 -- "是" --> P8["rounds + 1 · 带阻塞结论后台静默增量修订 (保留已勾选) -> 递增 design_rev"]
    P8 --> P2
    P7 -- "否 (关闭或熔断)" --> P10["停在挑刺阻塞态 · 顶栏与挑刺页提供「修订方案」按钮"]
```

### 3.5 跨会话严格阶段隔离与专属代码审查会话静默拉起复用时序

```mermaid
sequenceDiagram
    participant Dev as "实施终端 / tasks_view"
    participant Hub as "SwarmHub (hub.rs)"
    participant App as "ArbiterApp (state.rs)"
    participant Rev as "专属审查会话 (code_review:skey)"

    Dev->>Hub: "flow_submit_task (spec submit)"
    Hub->>Hub: "复核清理历史脏 reviewer · 匹配 code_review:skey 在线会话"
    alt "命中本变更专属在线 code_review:skey 会话"
        Hub->>Rev: "投递审查包 · review_delivered = true"
        Hub-->>Dev: "回执：已投递至专属审查会话"
    else "external_code_review == true 且暂无专属会话"
        Hub->>Hub: "置 Status=Review, review_delivered=false, 入队 PendingCodeReviewRequest"
        Hub-->>Dev: "回执：等待审查（未自动投递，后台拉起中）"
        Hub->>App: "notify_ui() 唤醒轮询消费"
        App->>App: "spawning_code_review_changes 幂等守卫"
        alt "按 StageSlot::Critic 路由后台静默拉起成功"
            App->>Rev: "创建唯一 code_review:skey 终端 (不切Tab/不抢焦点)"
            App->>Hub: "flow_deliver_code_review -> 投递审查包并置 review_delivered=true"
        else "后台拉起失败"
            App->>Hub: "flow_mark_review_undelivered -> 写 timeline 提示等待审查"
        end
    else "external_code_review == false"
        Hub->>Hub: "置 Status=Review, review_delivered=false, 写 review_pending_undelivered"
        Hub-->>Dev: "三端显示「等待审查（未自动投递）」+ 详情页提供「派发独立审查」"
    end
```

---

## 4. 关键设计决策

### 4.1 公共判定下沉与调度/续派缺陷修复（`arbiter-swarm`）
1. **单一真相源下沉**：
   - 在 `crates/arbiter-swarm/src/flow.rs` 定义并由 `crates/arbiter-swarm/src/lib.rs` 导出：
     - `pub fn is_manual_acceptance_task(task: &FlowTask) -> bool`：`task.title.contains("[人工验收]") || task.group.contains("[人工验收]")`。
     - `pub fn is_human_actor(actor: &str) -> bool`：`matches!(actor.trim().trim_start_matches('@'), "user" | "human")`。
   - `crates/arbiter-swarm/src/hub.rs` 删除私有 `fn is_human_actor`，统一引用 `crate::flow::is_human_actor`。
   - `crates/arbiter-app/src/state.rs` 删除本地 `is_manual_acceptance_task` 定义，改为 `pub(crate) use arbiter_swarm::{is_human_actor, is_manual_acceptance_task};`。
2. **自动调度与组派发排除人工验收**：
   - `flow.rs` 中 `unblocked_next_todo` 的两处 `tasks.iter().find(...)` 均补充 `&& !is_manual_acceptance_task(t)`，确保无论带优先执行者还是回退全局查找都不会选中 `[人工验收]` 任务。
   - `hub.rs` 中 `flow_dispatch_group`（`hub.rs:4850`）与 `flow_mark_parallel_tasks_doing`（`hub.rs:4950`）均补充 `&& !is_manual_acceptance_task(t)` 过滤条件，防止同一分组混排自动任务与 `[人工验收]` 任务时将人工任务一并转交 AI 终端。
3. **修复人类完成与存量审批续派 `@user` 断链**：
   - 在 `hub.rs` `flow_manual_complete_task` 与 `flow_approve_task`（`hub.rs:5268-5293`，覆盖存量 `Review` 态人工任务审批）中保持一致：
     - `let preferred_ai = assignee.as_deref().filter(|a| !is_human_actor(a));` 传入 `unblocked_next_todo(&overlay.tasks, preferred_ai)`；
     - `let explicit_ai = task_assignee.filter(|a| !is_human_actor(a));` 传入 `Self::dispatch_task_locked(..., explicit_ai)`。
   - 在 `hub.rs` `dispatch_task_locked`（`hub.rs:4734-4747`）中对 `explicit_assignee` 与 `task_assignee` 均先执行 `.map(|s| s.trim().trim_start_matches('@').to_string())` 再执行 `.filter(|s| !s.is_empty() && !is_human_actor(s))`，防止后续任务自身预设 `@user` 时依然被当作 PTY 终端名投递，统一回退 `Self::resolve_stage_agent_locked(..., StageSlot::Implement, actor_exclude)` 解析在线 AI 终端。

### 4.2 `stop_hook_hint` 隔离、自动清除与前端降噪（`hub.rs` / `state.rs` / `tasks_view.rs`）
1. **置位隔离**：`hub.rs` `mark_stop_hook_hint_locked` 入口检查 `if is_human_actor(agent_name) { return false; }`；遍历任务过滤条件追加 `&& !is_manual_acceptance_task(t) && !t.assignee.as_deref().is_some_and(is_human_actor)`。
2. **恢复 `Busy` 自动清除**：
   - `hub.rs` 新增私有辅助 `clear_stop_hook_hint_for_agent_locked(arbiter_home, ws_id, ws, agent_name) -> bool`：将满足 `t.status == SwarmTaskStatus::Doing && t.assignee.as_deref() == Some(agent_name) && t.stop_hook_hint` 的任务置 `t.stop_hook_hint = false` 并在有变更时 `save_overlay_disk`。
   - `start_scheduler_loop` 在遍历 `ws_state.terminals` 时，收集 `term.is_alive() && term.provider_id != "shell" && term.agent_state() == AgentState::Busy` 的 `busy_agents`，在收集完 `idle_agents` 后依次执行 `clear_stop_hook_hint_for_agent_locked`，有变更则 `changed = true`（驱动 `notify_ui()`）。
   - `IpcRequest::NotifyState { state }` 在 `state == AgentState::Busy` 分支同步调用 `clear_stop_hook_hint_for_agent_locked`。
3. **复用既有 `flow_clear_stop_hint` 与跳终端**：
   - 复用并完善 `hub.rs:4643` 既有公开方法 `pub fn flow_clear_stop_hint(&self, workspace_id: Uuid, key: &str) -> bool`（不新增重复接口）：在 `overlay.tasks.iter_mut().find(|t| t.key == key)` 内补齐 `if t.stop_hook_hint` 守卫，仅实际由 `true → false` 变更时才落盘并调用 `self.notify_ui()`，返回是否发生实际清除。
   - `state.rs` 新增 `pub fn focus_workspace_terminal(&mut self, ws_id: WorkspaceId, agent_name: &str, window: &mut Window, cx: &mut Context<Self>)`（切换 `MainTab::Swarm`、激活目标工作区与终端并聚焦）与 `pub fn board_dismiss_stop_hook_hint(&mut self, key: String, cx: &mut Context<Self>)`（内部调用 `self.hub.flow_clear_stop_hint(ws_id, &key)`）。
4. **提示条重构（`tasks_view.rs`）**：
   - 渲染守卫：`if task.stop_hook_hint && task.status == SwarmTaskStatus::Doing && !is_manual && !task.assignee.as_deref().is_some_and(is_human_actor)`。
   - 根据 `terminals` 中匹配 `assign_name` 且 `t.is_alive()` 判定 `target_alive`：
     - 在线文案：`@{assign_name} 已空闲，任务仍在进行中`；
     - 离线文案：`@{assign_name} 已离线`。
   - 操作按钮收敛为 3 个紧凑按钮：
     1. 「查看终端」（`.secondary()`，离线时 `.disabled(true)` 并附离线提示，在线点击调用 `focus_workspace_terminal`）；
     2. 「提交审查」（`.secondary()`，降为次级按钮避免误触提交半成品）；
     3. 「× 忽略」（`.ghost()`，图标/文案内敛，点击调用 `board_dismiss_stop_hook_hint`）。

### 4.3 人工验收任务 `Doing` 态闭环、误告警消除与时间轴修复（`state.rs` / `tasks_view.rs`）
1. **并发调度过滤**：`state.rs` `board_dispatch_parallel_apply` 在构造 `parallel_tasks` 时使用 `.filter(|t| t.status != SwarmTaskStatus::Done && !is_manual_acceptance_task(t))`；当未完成任务全为 `[人工验收]` 时，明确提示「当前仅剩人工验收任务，请直接在任务详情中执行验收」。
2. **消除自身认领误告警**：`state.rs` `manual_complete_risk_reasons` 仅在 `task.status == SwarmTaskStatus::Doing && !is_manual_acceptance_task(task) && !task.assignee.as_deref().is_some_and(is_human_actor)` 时追加 `任务正在执行中` 告警；前置依赖未完成与 `stale`/需求漂移检查保持不变。
3. **内联验收结论、防串台清空链路与提 Bug 联动**：
   - **延迟清空守卫与切任务清零**：`state.rs` 在 `ArbiterApp` 新增 `pub board_manual_accept_note_input: Entity<InputState>`（placeholder `"可选填写验收结论或备注..."`）与 `pub pending_manual_accept_note_clear: bool`（沿用 `pending_amend_input_clear` / `pending_discovery_input_clear` 模式）；在 `reset_cross_workspace_modal_and_draft_state(&mut self)`（`state.rs:18632`）以及 `tasks_view.rs:298` 切换 `board_selected_task_key`（当选中 key 发生变化时）将 `pending_manual_accept_note_clear` 置 `true`；在 `render_tasks_view(app, window, cx)` 入口调用 `app.consume_pending_manual_accept_note_clear(window, cx)` 借助 `window` 执行 `board_manual_accept_note_input.update(cx, |i, cx| i.set_value("", window, cx))`。
   - **合并二次确认状态并透传 `window`**：将 `confirming_manual_complete_task` 升级为 `Option<(String, Vec<String>, Option<String>)>`（承载 `(key, reasons, note)`，不再单独设立独立 `confirming_manual_complete_note` 字段），并在 `cancel_manual_complete_task`、`close_all_modals`、`reset_cross_workspace_modal_and_draft_state` 及 `tasks_view.rs:298` 切换任务时同步置 `None`。新增 `request_manual_complete_task_with_note(key, note, window, cx)` 与 `board_manual_complete_task_with_note(key, note, window, cx)`（透传 `window: &mut Window`，调用 `hub.flow_manual_complete_task(ws_id, &key, "user", note)` 成功后直接 `board_manual_accept_note_input.update(cx, |i, cx| i.set_value("", window, cx))` 并清除 `pending_manual_accept_note_clear`）；`render_manual_complete_confirm` 确认回调透传 `window` 并复用三元组内暂存的 `note`。
   - **提 Bug 标题联动刷新**：在 `ArbiterApp` 新增 `pub bug_last_auto_title: Option<String>`（在 `clear_bug_draft`、`submit_bug` 与 `reset_cross_workspace_modal_and_draft_state` 置 `None`）；`open_bug_modal_for_task(key, title, window, cx)` 先调用 `open_bug_modal(window, cx)` 并预填 `bug_task_input = key`，当 `bug_title_input` 为空或当前值等于 `bug_last_auto_title` 时自动更新为 `[验收不通过] #{key} {title}` 并刷新 `bug_last_auto_title`，确保从任务 A 取消后转点任务 B 时标题同步更新且不误覆写用户手工输入的标题。
4. **`tasks_view.rs` 按钮组、属性栏隔离与时间轴标签**：
   - `render_task_detail_header` 中 `Doing` 分支按 `is_manual` 分流：
     - `is_manual == true`：主 CTA「验收通过」（读取 `board_manual_accept_note_input` 并调用 `request_manual_complete_task_with_note`）、次级「提 Bug」（调用 `open_bug_modal_for_task`）、次级「退回待办」（调用 `board_reopen_task`），不渲染「提交审查」。
     - `is_manual == false`：保持「提交审查」+「标记完成」。
   - `Review` 分支当 `is_manual == true` 时保留「通过勾选」并补充次级「重开待办」，兼容存量 `Review` 态人工任务防卡死。
   - `render_task_detail_attrs`（`tasks_view.rs:798`）中，当 `is_manual == true` 时禁止展示 AI 终端执行者下拉选择器，改为只读标签展示 `@user（人工验收）`（未认领时展示 `待人工认领`）。
   - `render_task_detail_pane` 第 5 节：当 `task.status == SwarmTaskStatus::Doing && is_manual` 时渲染紧凑内联「验收结论（可选）」输入框卡片；「任务接力调度 · 热转交」条件改为 `task.status == SwarmTaskStatus::Doing && !is_manual && ai_names.len() > 1`。
   - `task_event_kind_label` 增加 `"manual_complete" | "manual_completed" => "标记完成"`。

### 4.4 顶栏「交付 / 可归档」提示重构与抽屉直达（`board/mod.rs` / `state.rs`）
1. **移除压字圆点**：删除 `crates/arbiter-app/src/board/mod.rs` 中覆盖 `交付 (0)` 按钮文字的 `top(px(2.)).right(px(2.))` 绝对定位 6px 绿点。
2. **收严可归档就绪判定（含持久化归档状态）**：在 `board/mod.rs` 抽出纯函数 `is_overlay_archived(overlay: &FlowRuntimeOverlay) -> bool`（检查 `overlay.stage_history.iter().any(|e| e.stage == "archive" && matches!(e.kind, StageFlowKind::Advance | StageFlowKind::StageDeliver))`）与 `is_archive_ready_hint(tasks: &[FlowTask], bugs: &[BugRecord], deliver_count: usize, has_active_change: bool, already_archived: bool) -> bool`：
   - 必须同时满足：
     1. `!tasks.is_empty()`
     2. `tasks.iter().all(|t| t.status == SwarmTaskStatus::Done)`（严格包含 `[人工验收]` 任务）
     3. `!bugs.iter().any(|b| b.closed_at.is_none())`
     4. `deliver_count == 0`
     5. `has_active_change && !already_archived`（其中 `already_archived = app.has_executed_irreversible_archive_action() || app.archive_modal_confirm_step == ArchiveConfirmStep::ArchivedPushed || is_overlay_archived(&overlay)`，防止 Git 分支归档保留 `active_change` 时切工作区或重启后顶栏误亮）
   - 原 `all_tasks_done` 重命名为 `all_auto_tasks_done` 专供「开始执行」按钮禁用条件使用；同步新增 `all_tasks_including_manual_done = !tasks.is_empty() && tasks.iter().all(|t| t.status == SwarmTaskStatus::Done)` 区分禁用 Tooltip：全部任务完成时显示 `"全部任务已完成，可通过右侧「交付」归档收尾"`，仅自动任务完成时显示 `"研发任务已全部完成，尚有人工验收任务待手动确认"`。
3. **按钮样式兼容性与直达 Tab 2 完整同步**：
   - `state.rs` 新增 `pub fn open_or_toggle_deliver_drawer_at_archive(&mut self, cx: &mut Context<Self>)`，完整对齐 `deliver_drawer.rs:258-269` 与 `state.rs:19873`：若 `!self.deliver_drawer_open || self.deliver_drawer_tab != DeliverDrawerTab::Archive`，展开抽屉并同步 `clear_drawer_user_cleared_flag(ws_id)`、`self.deliver_drawer_tab = DeliverDrawerTab::Archive`、按 `self.has_executed_irreversible_archive_action() || self.active_workspace_id.is_some_and(|id| is_overlay_archived(&self.hub.flow_get_overlay(id)))` 同步 `self.archive_modal_confirm_step`（`ArchivedPushed` vs `Overview`）、调用 `self.refresh_diffs(cx)` 与 `self.refresh_openspec_snapshot(cx)`；否则收起抽屉。
   - `board/mod.rs` 中当 `archive_ready_hint == true` 时：避免依赖会被 `gpui_kit 0.11.0` `Button` 变体覆盖的 `.text_color(...)`，直接基于 `tokens.success`（`bg` / `border` / `fg`）构建紧凑可点击 `h_flex()` 按钮（含绿色 `Icon::new(LucideIcon::Check)` 与 `"交付 · 可归档"` 文案），Tooltip 为 `"全部任务已完成且无待交付变动，点击打开归档收尾"`，点击调用 `open_or_toggle_deliver_drawer_at_archive(cx)`；否则保持 `Button` 渲染 `"交付 ({deliver_count})"` 与 `toggle_deliver_drawer(cx)`。

### 4.5 方案自动挑刺与可配置阻塞回流熔断（`flow.rs` / `hub.rs` / `state.rs` / `design_view.rs` / `board/mod.rs`）
1. **持久化开关与幂等追踪模型（`flow.rs` / `hub.rs`）**：
   - `WorkspaceFlowConfig` 新增 `#[serde(default = "default_true_bool")] pub auto_critic_replan: bool`（`Default` 为 `true`，兼容存量 `spec_flow.json` 反序列化）。
   - `FlowRuntimeOverlay` 新增 4 个 `#[serde(default)]` 字段：`pub auto_critic_last_key: Option<(u32, u32)>`、`pub auto_replan_last_key: Option<(u32, u32)>`、`pub auto_critic_replan_rounds: u32`、`pub pending_auto_critic_key: Option<(u32, u32)>`（仅 `flow_sync_design_from_disk` 写盘时置位，派发/结论落盘清零；存量旧变更默认 `None` 绝不误触）。
   - `SwarmHub` 新增 `flow_set_auto_critic_replan(&self, workspace_id: Uuid, enabled: bool) -> Result<()>`、`flow_mark_auto_critic_dispatched`、`flow_mark_auto_replan_dispatched` 与 `flow_reset_auto_critic_replan_rounds`（当收到 `CriticOutcome::Pass` 或提案版本号递增时自动归零 `auto_critic_replan_rounds`）。
   - `ArbiterApp` 新增内存抑制表 `pub auto_chain_suppressed: HashSet<(WorkspaceId, String)>`（或按工作区/变更维度抑制当前自动链），在用户手动 `×` 取消派发（`clear_board_dispatch_state` 取消 `plan_bundle` / `incremental_recompute` / `critic`）时记录，阻断同版本后续自动续派。
2. **后台静默自动挑刺与阻塞自动回流编排（`state.rs`）**：
   - 新增 `resolve_stage_dispatch_terminal_silent(ws_id, slot, custom_phase_tag, cx)`：在 `resolve_stage_dispatch_terminal_inner` 扩展 `silent_background: bool` 与 `custom_phase_tag: Option<String>`（无需修改 `SwarmHub::spawn_terminal_with_stage` 签名）；当 `custom_phase_tag.is_some()` 时跳过 `ReusePhase` 与 `stage_dispatch_override`，强制 `SpawnNew` 写入专属标签（杜绝劫持方案挑刺终端），且 `silent_background == true` 时不执行 `activate_workspace_terminal`、`MainTab::Swarm` 切换、`pending_ws_terminal_focus` 或 `open_cli_settings`。
   - `dispatch_openspec_plan_bundle_core` 与 `finish_plan_bundle_dispatch` 同步支持 `silent_background: bool`（显式按 `ws_id` 操作）：后台自动回流时强制 `bypass_precheck = true`，调用 `resolve_stage_dispatch_terminal_silent` 且绝不切 Tab/抢焦点/弹窗。
   - 抽出纯函数 `should_auto_dispatch_critic(...)` 与 `should_auto_replan_on_critic_block(...)` 供状态机与单测共用。
   - 在 `refresh_openspec_snapshot_with_fetch` 异步闭合回调中驱动闭环：
     - **生成/同步 → 自动挑刺**：必须满足事件门禁（`clear_dispatch` 刚闭合 `"plan_bundle" | "incremental_recompute"` 或 `overlay.pending_auto_critic_key == Some((cur_ver, cur_design_rev))`），且非 `design_sync_in_progress`、`has_existing_plan`、`!is_proposal_design_drifted`、`!is_critic_ok`、未被 `auto_chain_suppressed` 抑制、无活跃 `board_dispatch_state`、且 `(design_critic_dispatched_version, design_critic_dispatched_design_rev)` 与 `auto_critic_last_key` 均不等于 `(cur_ver, cur_design_rev)`、当前版本无结论时，记录 `auto_critic_last_key` 并后台静默派发 `board_dispatch_design_critic_background`（存量未挑刺旧变更默认 `pending_auto_critic_key == None` 不误触发）。
     - **挑刺阻塞 → 自动回流修订**：当存在版本对齐的 `CriticOutcome::Block`、`cfg.auto_critic_replan == true`、`overlay.auto_critic_replan_rounds < cfg.max_auto_review_rounds.max(1)`、未被 `auto_chain_suppressed` 抑制且 `overlay.auto_replan_last_key != Some((cur_ver, cur_design_rev))` 时，递增 `auto_critic_replan_rounds` 并记录 `auto_replan_last_key`，调用 `dispatch_critic_block_revision(ws_id, silent_background = true, ...)` 后台静默增量修订（保留 `[x]`）；修订 `sync-design` 置位 `pending_auto_critic_key` 后自然进入下一轮自动挑刺，直至 `Pass` 或到达上限熔断。
3. **挑刺指令收口与 UI 开关/修订按钮（`hub.rs` / `design_view.rs` / `board/mod.rs`）**：
   - `hub.rs:6982-7010` `flow_dispatch_design_critic` 移除 `planning_term` 探测以及引导私聊规划终端 `arbiter-ctl send` / `spec decision` 的反馈文案，收口为仅要求通过 `arbiter-ctl spec critic pass|block` 上报结论驱动状态机。
   - `design_view.rs` 挑刺详情页新增持久化 `Switch::new("design-auto-critic-replan-switch")`（调用 `toggle_auto_critic_replan`），并展示当前回流轮次 `rounds / max_auto_review_rounds`；当处于 `Block` 且自动回流关闭或达上限熔断时，显示人工裁决提示与 **「修订方案」** 按钮（一键携带最新阻塞结论增量修订）。
   - `board/mod.rs` 方案页顶栏主 CTA 在 `has_existing_plan && !critic_ok` 且当前版本为 `Block` 且自动回流关闭/熔断/被抑制时，将主按钮从「方案挑刺」切换为 **「修订方案」**。

### 4.6 单横幅互斥、需求页主按钮去重与两段式变更缺陷修复（`design_view.rs` / `board/mod.rs` / `req_view.rs` / `state.rs`）
1. **方案页与需求页单横幅互斥及防并发重派**：
   - `design_view.rs` 先构造 `dispatch_bar`，再以 `if is_drifted && dispatch_bar.is_none()` 条件构造 `drift_banner`，保证方案页顶部最多展示 1 条横幅（活跃派发结束且仍漂移时恢复）。
   - `board/mod.rs:582` 的 `plan_generating` 补充 `"incremental_recompute"`，运行期间禁用方案页顶栏主按钮防并发重派。
   - `req_view.rs:303` 先构造 `dispatch_bar`，在 `req-external-drift-banner` 的 3 个条件分支统一增加 `&& dispatch_bar.is_none()` 守卫。
2. **「需求」页顶栏主按钮按子页动态切换并去重**：
   - `board/mod.rs` 在 `BoardSubView::Requirement` 分支读取 `app.board_req_subtab.get(&ws_id).copied().unwrap_or_default()`：处于 `ReqSubTab::Discovery` 时顶栏主按钮固定为 **「新建孵化」**（点击打开 `NewRequirementMode::Incubate`）；处于 `ReqSubTab::Proposal | ReqSubTab::History` 时保持既有定稿/「更新需求」逻辑。
   - `req_view.rs` 移除 `render_discovery_subtab` 左栏列表头的重复按钮 `req-disc-new-btn`（传 `None`，保留列表为空时的空态引导按钮）；移除 `render_proposal_subtab` 详情头右上角重复的 `req-detail-amend-btn`（「发起变更」）。
3. **两段式需求变更附件保护与磁盘探索摘要兜底回填（`state.rs`）**：
   - `dispatch_amend_explore_internal` 派发成功后立即置 `app.active_amend_draft_id = None`（解绑草稿目录所有权，防止随后切换工作区/变更或关闭清理草稿时误删探索提示词引用的 `prompts/amend-*` 附件目录）。
   - `submit_amend_proposal_only` 清理前判定 `let inline_referenced = self.active_amend_draft_id.as_deref().is_some_and(|id| full_reason.contains(id));`，仅当 `self.amend_modal_attachments.is_empty() && !inline_referenced` 时才删除草稿目录，否则仅释放 `self.active_amend_draft_id = None`。
   - 提取纯函数 `load_disk_amend_explore_summary(prompts_root: &Path, change: &str, rev: u32) -> Option<String>`（读取 `amend_explore_summary_file_path(prompts_root, change, rev)` 非空正文）；`open_amend_requirement_modal` 在内存活跃阶段非 `"amend_explore"` 且 `amend_modal_input` 当前值为空时，调用该函数兜底回填并置 `amend_modal_two_phase = true`。

### 4.7 跨会话严格阶段隔离、外部代码交叉互审解耦与专属审查会话治理（`flow.rs` / `hub.rs` / `state.rs` / `tasks_view.rs` / `board/mod.rs`）
1. **后端自动路由严格阶段隔离（消除异阶段与自由聊天劫持）**：
   - `hub.rs:4329` `resolve_stage_agent_locked` 彻底移除 `tier_provider`（按槽位 `provider_id` 回退）与 `pick_most_recent(candidates)`（按最近输出抓取任意终端）两段回退逻辑，收紧为仅匹配 `t.is_alive() && t.provider_id != "shell" && exclude_clean.is_none_or(|ex| t.agent_name != ex) && t.phase_tag().as_deref().and_then(StageSlot::from_tag) == Some(slot)`；无合规同阶段在线终端时返回 `None`，绝不向异阶段或自由聊天会话（`phase_tag == None`）注入消息。
   - 同步更新 `hub.rs:11235` `phase_tag_routing_falls_back_to_global_stage_routes_and_excludes_sender` 等旧回退单测，验证无同 `phase_tag` 在线终端时返回 `None`。
2. **专属代码审查会话标签与合规性校验（`flow.rs` / `hub.rs`）**：
   - 在 `flow.rs` 定义并由 `lib.rs` 导出 `pub fn code_review_phase_tag(change_key: &str) -> String`（返回 `format!("code_review:{change_key}")`）与 `pub fn is_code_review_phase_tag(tag: &str, change_key: &str) -> bool`。因 `StageSlot::from_tag("code_review:...")` 返回 `None`，专属代码审查会话与 `planning`、`critic`（方案挑刺）、`implement` 及自由聊天天然隔离，并自动随 `SavedTerminalEntry.phase_tag` 持久化及透出至 `PeerInfo`/`arbiter-ctl peers`。
   - `hub.rs` 新增 `is_compliant_code_review_terminal(ws, agent_name, skey, exclude)`（校验终端在线、非 `shell`、非自身、且 `phase_tag` 匹配 `is_code_review_phase_tag(..., skey)`）与 `resolve_code_review_agent_locked(ws, skey, exclude)`。
3. **停止盲填非合规审查人、历史脏值清理与 `[人工验收]` 无审查人保护**：
   - 新增 `sanitize_overlay_reviewers_locked(ws, cfg, skey, overlay) -> bool`：在 `sync_and_get_flow_tasks`（`hub.rs:4414`）与 `flow_sync_design_from_disk`（`hub.rs:6251`）调用 `merge_openspec_tasks_with_revision` 之前先清理历史脏 `reviewer`（手工验收任务、关闭外部互审、或未通过 `is_compliant_code_review_terminal` 校验的均置 `None`），并向 `merge_openspec_tasks_with_revision` 传入 `default_reviewer = None`。
   - `flow_add_task`（`hub.rs:4487`）：`[人工验收]` 任务强制 `reviewer = None`；普通任务未传 `--reviewer` 时仅当 `cfg.external_code_review == true` 回退 `resolve_code_review_agent_locked`，停止回退 `StageSlot::Critic`。
   - `dispatch_task_locked`（`hub.rs:4812`）：仅当 `cfg.external_code_review == true && !is_manual_acceptance_task(task)` 时通过 `resolve_code_review_agent_locked`（及合规校验）注入审查人，否则清理为 `None`。
   - `merge_openspec_tasks_with_revision`（`flow.rs:933-996`）：若 `is_manual_acceptance_task(&task)` 为真，强制 `task.reviewer = None` 且 `tasks.md` 勾选 `[x]` 直接置 `Done`（绝不拦截进 `Review`）；普通任务仅当 `effective_rev` 非空且不等于执行者时才拦截勾选进入 `Review`。
   - `flow_submit_task`（`hub.rs:5114`）：对 `[人工验收]` 任务严禁置 `reviewer`、投递或入队；普通任务投递前对历史落盘 `task.reviewer` 执行 `is_compliant_code_review_terminal` 复核，不合规时自动清理为 `None`。
4. **解耦方案挑刺与并行开发交叉互审开关**：
   - `WorkspaceFlowConfig` 新增 `#[serde(default)] pub external_code_review: bool`（默认 `false`，兼容存量配置）；`SwarmHub` 新增 `flow_set_external_code_review(&self, workspace_id: Uuid, enabled: bool) -> Result<()>`。
   - `state.rs:15126` `board_dispatch_parallel_apply` 移除基于在线 `StageSlot::Critic` 终端推断 `has_rev` 的逻辑，改为直接使用 `flow_cfg.external_code_review`。
   - 在 `board/mod.rs` 顶栏 `···` 配置 Popover 与 `board/tasks_view.rs` `render_tasks_subbar` 右侧执行入口区同时暴露 **「外部代码交叉互审」** `Switch`（均调用 `toggle_external_code_review`）。
5. **专属代码审查会话后台静默自动拉起、同变更复用与 `Review` 态三端兜底**：
   - `FlowTask` 新增 `#[serde(default)] pub review_delivered: bool`；`SwarmHub` 维护 `PendingCodeReviewRequest { workspace_id, change_key, task_key, actor, review_msg }` 队列与 `take_pending_code_reviews()`、`flow_deliver_code_review`、`flow_mark_review_undelivered`。
   - 开启 `external_code_review` 且 `flow_submit_task` 进入 `Review` 态时：若命中在线 `code_review:<skey>` 终端则直接投递并置 `review_delivered = true`；若暂无在线专属审查终端，则置 `review_delivered = false`、入队 `PendingCodeReviewRequest` 并 `notify_ui()`。
   - `ArbiterApp` 主心跳轮询在 `active_workspace_id` 早退判断之前调用 `process_pending_code_reviews(cx)` 消费全部工作区的 `PendingCodeReviewRequest`：按序遍历队列（通过本轮 `failed_spawns: HashSet<(WorkspaceId, String)>` 短路失败项），先检查 `hub` 是否已存在在线 `code_review:<skey>`（首条同步拉起后同变更后续条目直接复用，绝不丢弃）；否则以 `custom_phase_tag = Some(code_review_phase_tag(&skey))` 调用 `resolve_stage_dispatch_terminal_silent` 在后台静默拉起 1 个专属审查终端（不切 Tab、不抢焦点、不复用 `critic` 会话），再调用 `flow_deliver_code_review`（投递前二次复核 `task.status == Review && !is_manual_acceptance_task` 并回写 `reviewer` 与 `review_delivered = true`）；若拉起失败则调用 `flow_mark_review_undelivered`。
   - **三端「等待审查（未自动投递）」兜底**：
     1. `SpecSubmit` IPC 回执与 `board_submit_task` 提示明确区分「等待审查（未自动投递）」；
     2. 未自动投递时向协同时间线写入 `kind = "review_pending_undelivered"` 事件（摘要含 `等待审查（未自动投递）`）；
     3. `tasks_view.rs` 在非人工任务 `Review` 态且 `!task.review_delivered` 时渲染 **「等待审查（未自动投递）」** 提示条，并在 detail header 补充 **「派发独立审查」** 按钮（调用 `board_dispatch_code_review` 复用或拉起 `code_review:<skey>` 投递审查包），与既有「通过勾选 / 打回」并列。
6. **收口共享决策无差别广播（`hub.rs:6793-6811`）**：
   - `flow_record_decision` 删除遍历全员在线终端并调用 `deliver_or_enqueue_locked(..., "[共享决策同步 ...]")` 的逻辑；保留 `cfg.decisions` 与 `decisions.md` 写盘，追加 `TimelineEvent { kind: "decision", to: "decisions.md", ... }` 刷新协同时间线并调用 `self.notify_ui()`。

### 4.8 数据模型与接口字段定义（无 DDL / 外部对接 / 缓存 MQ 变更）
- **DDL 与 `erDiagram`**：无（不涉及数据库结构变更）。
- **外部对接映射与示例 JSON**：无（不新增外部 HTTP/MQ 字段）。
- **缓存 / MQ 契约**：无。
- **内部接口与状态字段定义表**：

| 符号 / 字段名 | 类型 | 必填 | 默认值 | 说明 |
|---|---|---|---|---|
| `flow::is_manual_acceptance_task` | `fn(&FlowTask) -> bool` | 是 | - | 判定任务标题或分组是否包含 `[人工验收]` |
| `flow::is_human_actor` | `fn(&str) -> bool` | 是 | - | 判定执行者是否为人类（`user` / `human`，忽略 `@` 前缀） |
| `flow::code_review_phase_tag` | `fn(&str) -> String` | 是 | - | 生成变更专属代码审查会话标签 `code_review:<change_key>` |
| `flow::is_code_review_phase_tag` | `fn(&str, &str) -> bool` | 是 | - | 校验终端 `phase_tag` 是否为目标变更专属代码审查会话 |
| `WorkspaceFlowConfig::auto_critic_replan` | `bool` | 是 | `true` | 挑刺阻塞自动回流修订持久化开关（`#[serde(default)]`） |
| `WorkspaceFlowConfig::external_code_review` | `bool` | 是 | `false` | 外部代码交叉互审持久化开关（`#[serde(default)]`） |
| `FlowRuntimeOverlay::auto_critic_last_key` | `Option<(u32, u32)>` | 否 | `None` | 已自动派发挑刺的 `(proposal_version, design_revision)` 幂等键 |
| `FlowRuntimeOverlay::auto_replan_last_key` | `Option<(u32, u32)>` | 否 | `None` | 已自动回流修订的 `(proposal_version, design_revision)` 幂等键 |
| `FlowRuntimeOverlay::auto_critic_replan_rounds` | `u32` | 是 | `0` | 当前阻塞回流累计轮次（`Pass` 或升版时清零） |
| `FlowRuntimeOverlay::pending_auto_critic_key` | `Option<(u32, u32)>` | 否 | `None` | 方案同步写盘置位的自动挑刺事件门禁键（防止存量旧变更误触发） |
| `FlowTask::review_delivered` | `bool` | 是 | `false` | 标记最近一次进入 `Review` 态是否已自动投递至专属审查会话 |
| `hub::flow_clear_stop_hint` | `fn(&self, Uuid, &str) -> bool` | 是 | - | 复用并完善既有接口：仅当 `stop_hook_hint` 为 `true` 时清零落盘并 `notify_ui` |
| `hub::take_pending_code_reviews` | `fn(&self) -> Vec<PendingCodeReviewRequest>` | 是 | `[]` | 取出待后台拉起专属代码审查会话的投递请求队列 |
| `ArbiterApp::board_manual_accept_note_input` | `Entity<InputState>` | 否 | `""` | `[人工验收]` 任务 `Doing` 态内联可选验收结论输入框 |
| `ArbiterApp::pending_manual_accept_note_clear` | `bool` | 是 | `false` | 切工作区/切任务触发的延迟清空标志，在 `render_tasks_view` 消费 |
| `ArbiterApp::confirming_manual_complete_task` | `Option<(String, Vec<String>, Option<String>)>` | 否 | `None` | 二次确认弹窗状态（含任务 key、风险列表与可选备注） |
| `ArbiterApp::bug_last_auto_title` | `Option<String>` | 否 | `None` | 追踪最近一次人工验收提 Bug 自动预填标题，用于切任务刷新 |
| `ArbiterApp::auto_chain_suppressed` | `HashSet<(WorkspaceId, String)>` | 否 | `{}` | 手动 `×` 取消后抑制同工作区/变更自动挑刺与回流的内存表 |
| `board::is_overlay_archived` | `fn(&FlowRuntimeOverlay) -> bool` | 是 | `false` | 从持久化 `stage_history` 判定变更是否已完成归档 |
| `board::is_archive_ready_hint` | `fn(...) -> bool` | 是 | `false` | 顶栏 `交付 · 可归档` 提示严格判定纯函数 |

---

## 5. 边界条件与风险降级

1. **存量 `Review` 态 `[人工验收]` 任务**：在任务详情 header 保留「通过勾选」与次级「重开待办」，确保升级前已提交到 `Review` 的存量任务可直接完成或退回，不卡死在中间态。
2. **目标终端已离线/退出**：`stop_hook_hint` 提示条通过在线探测区分显示 `@<agent> 已离线`，禁用「查看终端」防止跳转空焦点，同时保留次级「提交审查」与「× 忽略」允许用户清理提示。
3. **仅剩未完成 `[人工验收]` 任务时点击「开始执行」**：顶栏「开始执行」继续沿用 `all_auto_tasks_done` 禁用规则（所有自动任务均完成即禁用）；若存在非人工任务被阻塞或人为调用并发调度，过滤后对仅剩人工验收的场景给出明确提示而非误派发给 AI。
4. **切换工作区、切换任务与取消确认防串台**：切换工作区/变更或切换选中任务 `board_selected_task_key` 时，均置 `pending_manual_accept_note_clear = true`（由 `render_tasks_view` 携带 `window` 立即消费清空 `board_manual_accept_note_input`）并将 `confirming_manual_complete_task`（含暂存备注）置 `None`；取消确认弹窗或 `close_all_modals` 同步清零三元组；在 `open_bug_modal_for_task` 中仅当 `bug_title_input` 为空或等于 `bug_last_auto_title` 时更新默认标题，既支持任务 A→B 连续刷新又不覆盖用户手工编辑。
5. **重启/切工作区保持已归档态**：Git 分支归档后不清除 `cfg.active_change`，通过 `is_overlay_archived` 读取 `overlay.stage_history` 中的持久化 `"archive"` 记录纳入 `already_archived`，确保切换工作区或重启后顶栏不会误亮 `交付 · 可归档`。
6. **存量工作区配置向后兼容与自动挑刺防重入**：存量 `spec_flow.json` 缺少 `auto_critic_replan` 时默认反序列化为 `true`，缺少 `external_code_review` 时默认反序列化为 `false`；以 `(proposal_version, design_revision)` 键控自动挑刺与自动回流，并在手动 `×` 取消时写入内存抑制表 `auto_chain_suppressed`，杜绝重复派发或死循环。
7. **多任务并发提交与后台拉起失败降级**：多个任务同时触发 `spec submit` 时，通过 `spawning_code_review_changes` 幂等锁保证同一变更仅在后台静默拉起 1 个 `code_review:<skey>` 专属审查会话（不切 Tab、不抢焦点），后续任务自动复用；若后台拉起失败（如无可用 CLI），立即调用 `flow_mark_review_undelivered` 保持 `Review` 态并在回执、时间线与详情页明示「等待审查（未自动投递）」且提供「派发独立审查」手动兜底按钮。
8. **历史脏审查人自动清理**：若升级前任务 `reviewer` 字段指向自由聊天会话、异阶段终端、方案挑刺终端或已退出终端，在 `flow_submit_task`、`dispatch_task_locked` 与 `merge_openspec_tasks_with_revision` 中自动检测并清理为 `None`，绝不向无关会话注入审查消息。
9. **降级与回滚策略**：新增 JSON 字段均采用 `#[serde(default)]` 加法扩充且不修改 `SwarmTaskStatus` 枚举；若上线后需回滚，可直接回退对应 Rust 提交，存量 `~/.arbiter/workspaces/*/spec_flow.json` 与 `flows/*.json` 可零报错兼容读取。
