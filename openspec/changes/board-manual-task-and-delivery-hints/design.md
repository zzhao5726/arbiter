# 看板人工验收流转、终端空闲提示与交付归档状态优化技术方案

---

## 1. 背景与约束

### 1.1 与既有架构的一致性
对照仓内 `docs/architecture.md` 与 `openspec/config.yaml`（`schema: spec-driven`），本方案严格复用既有分层架构，无跨层违例：
- **`arbiter-swarm`（终端池与 SpecFlow 状态机）**：`flow.rs` 负责任务/缺陷领域模型及纯函数调度判定；`hub.rs` 维护 `workspaces` 锁、300ms 后台巡检线程与本地 IPC 处理。将 `is_manual_acceptance_task` 与 `is_human_actor` 收敛到 `flow.rs` 并由 `lib.rs` 导出，可消除 `arbiter-app` 与 `arbiter-swarm` 的重复判定。
- **`arbiter-app`（GPUI 看板视图与状态协调）**：`board/mod.rs`、`board/tasks_view.rs`、`state.rs` 沿用「`320px` 紧凑左清单 + 右原地详情」与「右侧非阻塞交付抽屉」布局，仅在已有位置做交互收口与提示语义纠偏。

### 1.2 核心工程约束
1. **数据与协议向后兼容**：不新增 `SwarmTaskStatus` 枚举变体（维持 `Todo / Doing / Review / Done`），不改变 `FlowTask` 磁盘 JSON 结构及 `arbiter-ctl` 命令参数/输出。
2. **零锁反转死锁风险**：`terminal.rs` 的 PTY 读线程在持有终端状态锁时严禁反向调用 `SwarmHub` 写 `overlay`；`stop_hook_hint` 自动清除统一由 `hub.rs` 的 300ms 后台巡检线程与 `IpcRequest::NotifyState` 入口顺序持锁完成。
3. **不改动已有本地自检项机制**：不合并或移除交付抽屉中的 `FlowCheckKind::Manual` 检查项。

---

## 2. 目标与非目标

### 2.1 技术目标
1. **顶栏「交付 / 可归档」提示重构**：删除覆盖 `交付 (0)` 文字的 6px 绝对定位绿点；收严可归档就绪判定（要求全部任务含 `[人工验收]` 均 `Done`、无未关闭 Open Bug、`deliver_count == 0` 且有活跃未归档变更）；就绪时切换为 `交付 · 可归档` + 绿色对勾图标及直达 Tab 2「归档收尾」交互。
2. **`[人工验收]` 任务 `Doing` 闭环及 3 处缺陷修复**：补齐 `Doing`（验收中）态「验收通过（支持可选结论）/ 提 Bug / 退回待办」闭环并隐藏无效入口；消除 `manual_complete_risk_reasons` 对自身认领的误告警；修复 `board_dispatch_parallel_apply` / `unblocked_next_todo` 误派人工任务、`flow_manual_complete_task` 续派 `@user` 断链及 `task_event_kind_label` 漏匹配 `"manual_completed"` 的缺陷；保留存量 `Review` 态人工任务兜底入口。
3. **`stop_hook_hint` 降噪与自动清除**：重写提示文案区分空闲与离线，收敛操作为「查看终端 / 提交审查（次级）/ × 忽略」；终端恢复 `Busy` 时自动清除该提示并持久化；`mark_stop_hook_hint_locked` 与渲染守卫严格排除 `[人工验收]` 及人类认领任务。

### 2.2 非目标（Non-Goals）
- 不新增 `SwarmTaskStatus` 枚举状态。
- 不合并或移除交付抽屉中的 `FlowCheckKind::Manual` 自检项。
- 不重构看板 4 主 Tab（`需求 | 方案 | 开发 | BUG`）与右侧交付抽屉的整体几何布局。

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

### 4.5 数据模型与接口字段定义（无 DDL / 外部对接 / 缓存 MQ 变更）
- **DDL 与 `erDiagram`**：无（不涉及数据库结构变更）。
- **外部对接映射与示例 JSON**：无（不新增外部 HTTP/MQ 字段）。
- **缓存 / MQ 契约**：无。
- **内部接口与状态字段定义表**：

| 符号 / 字段名 | 类型 | 必填 | 默认值 | 说明 |
|---|---|---|---|---|
| `flow::is_manual_acceptance_task` | `fn(&FlowTask) -> bool` | 是 | - | 判定任务标题或分组是否包含 `[人工验收]` |
| `flow::is_human_actor` | `fn(&str) -> bool` | 是 | - | 判定执行者是否为人类（`user` / `human`，忽略 `@` 前缀） |
| `hub::flow_clear_stop_hint` | `fn(&self, Uuid, &str) -> bool` | 是 | - | 复用并完善既有接口：仅当 `stop_hook_hint` 为 `true` 时清零落盘并 `notify_ui` |
| `ArbiterApp::board_manual_accept_note_input` | `Entity<InputState>` | 否 | `""` | `[人工验收]` 任务 `Doing` 态内联可选验收结论输入框 |
| `ArbiterApp::pending_manual_accept_note_clear` | `bool` | 是 | `false` | 切工作区/切任务触发的延迟清空标志，在 `render_tasks_view` 消费 |
| `ArbiterApp::confirming_manual_complete_task` | `Option<(String, Vec<String>, Option<String>)>` | 否 | `None` | 二次确认弹窗状态（含任务 key、风险列表与可选备注） |
| `ArbiterApp::bug_last_auto_title` | `Option<String>` | 否 | `None` | 追踪最近一次人工验收提 Bug 自动预填标题，用于切任务刷新 |
| `board::is_overlay_archived` | `fn(&FlowRuntimeOverlay) -> bool` | 是 | `false` | 从持久化 `stage_history` 判定变更是否已完成归档 |
| `board::is_archive_ready_hint` | `fn(...) -> bool` | 是 | `false` | 顶栏 `交付 · 可归档` 提示严格判定纯函数 |

---

## 5. 边界条件与风险降级

1. **存量 `Review` 态 `[人工验收]` 任务**：在任务详情 header 保留「通过勾选」与次级「重开待办」，确保升级前已提交到 `Review` 的存量任务可直接完成或退回，不卡死在中间态。
2. **目标终端已离线/退出**：`stop_hook_hint` 提示条通过在线探测区分显示 `@<agent> 已离线`，禁用「查看终端」防止跳转空焦点，同时保留次级「提交审查」与「× 忽略」允许用户清理提示。
3. **仅剩未完成 `[人工验收]` 任务时点击「开始执行」**：顶栏「开始执行」继续沿用 `all_auto_tasks_done` 禁用规则（所有自动任务均完成即禁用）；若存在非人工任务被阻塞或人为调用并发调度，过滤后对仅剩人工验收的场景给出明确提示而非误派发给 AI。
4. **切换工作区、切换任务与取消确认防串台**：切换工作区/变更或切换选中任务 `board_selected_task_key` 时，均置 `pending_manual_accept_note_clear = true`（由 `render_tasks_view` 携带 `window` 立即消费清空 `board_manual_accept_note_input`）并将 `confirming_manual_complete_task`（含暂存备注）置 `None`；取消确认弹窗或 `close_all_modals` 同步清零三元组；在 `open_bug_modal_for_task` 中仅当 `bug_title_input` 为空或等于 `bug_last_auto_title` 时更新默认标题，既支持任务 A→B 连续刷新又不覆盖用户手工编辑。
5. **重启/切工作区保持已归档态**：Git 分支归档后不清除 `cfg.active_change`，通过 `is_overlay_archived` 读取 `overlay.stage_history` 中的持久化 `"archive"` 记录纳入 `already_archived`，确保切换工作区或重启后顶栏不会误亮 `交付 · 可归档`。
6. **降级与回滚策略**：本变更未引入任何持久化 JSON 新字段或枚举变体，亦不更改 IPC/CLI 契约；若上线后出现交互回归，可直接回退对应 Rust 提交，存量 `~/.arbiter/workspaces/*/flows/*.json` 零兼容性影响。
