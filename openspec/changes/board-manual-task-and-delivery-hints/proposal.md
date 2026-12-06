# 看板人工验收流转、终端空闲提示与交付归档状态优化

> **孵化单**：`disc-1796566039639` · **推荐标识**：`board-manual-task-and-delivery-hints`  
> **影响子仓**：`arbiter`（单仓）

---

## 一、背景与需求范围

针对看板运行态中的三处高频交互困惑与底层调度缺陷完成拍板定稿：
1. **任务详情 `@agent 已停止输出` 提示条**：补充准确语义与降噪操作，并解决假滞留问题；
2. **人工任务与 `[人工验收]` 任务流转**：补齐 `Doing`（验收中）闭环操作，并修复后端调度与事件展示 Bug；
3. **顶栏 `交付 (0)` 绿点提示**：消除压字圆点并收严可归档触发条件，让状态含义与跳转行为一致。

---

## 二、已拍板核心方案

### 1. 顶栏「交付 / 可归档」提示重构（1A + 2A）
- **移除压字圆点**：删除 `crates/arbiter-app/src/board/mod.rs` 中绝对定位在按钮右上内边距、覆盖 `交付 (0)` 文字的 6px 绿点（`top(px(2.)).right(px(2.))`）。
- **收严归档就绪判定**：仅当同时满足「存在任务」「**全部任务（含 `[人工验收]`）均 `Done`**」「无未关闭 Open Bug」「无待交付仓库（`deliver_count == 0`）」「存在活跃变更且尚未归档」时，才视为可归档就绪。
- **清晰提示与直达跳转**：满足可归档且 `deliver_count == 0` 时，顶栏按钮展示明确文案与图标（`交付 · 可归档` + 绿色对勾图标）及动态 Tooltip（“全部任务已完成且无待交付变动，点击打开归档收尾”）；点击后自动展开交付抽屉并定位至 Tab 2「归档收尾」。

### 2. 人工任务与 `[人工验收]` 闭环流转及调度 Bug 修复（3A）
- **`[人工验收]` 任务 `Doing` 态闭环**：
  - 主 CTA 改为 **「验收通过」**（支持内联可选填写验收结论/备注，一键置为 `Done` 并勾选 `tasks.md`）；
  - 次级按钮提供 **「提 Bug」**（验收不通过，自动带入当前任务 key 与标题打开提 Bug 弹窗）与 **「退回待办」**；
  - 彻底隐藏对人工任务无效的 **「提交审查」** 与 **「任务接力调度 · 热转交 AI」**。
- **消除自身认领误告警**：修复 `manual_complete_risk_reasons`（`crates/arbiter-app/src/state.rs`），对 `[人工验收]` 任务或 `@user` 自身认领的 `Doing` 任务不再误报「任务正在执行中（@user）」，仅在存在未完成前置依赖或 stale/需求漂移时弹出确认。
- **修复 3 处后端与展示缺陷**：
  1. 将 `is_manual_acceptance_task` 下沉至 `crates/arbiter-swarm/src/flow.rs`，在 `board_dispatch_parallel_apply`（`state.rs`）与 `unblocked_next_todo`（`flow.rs`）中严格排除 `[人工验收]` 任务，避免并发调度误派给 AI；
  2. 修复 `flow_manual_complete_task`（`crates/arbiter-swarm/src/hub.rs`）自动续派时将 `is_human_actor`（如 `@user`）当作 `explicit_assignee` 投递导致续派断链的问题，改为回退按 `StageSlot::Implement` 解析在线 AI 终端；
  3. 修复 `task_event_kind_label`（`crates/arbiter-app/src/board/tasks_view.rs`）同时兼容 `"manual_completed"` 与 `"manual_complete"`，避免时间轴直接露出原始英文。
- **存量兼容**：已处于 `Review` 状态的存量 `[人工验收]` 任务保留「通过勾选 / 重开」入口，防止状态卡死。

### 3. 终端空闲提示条 `stop_hook_hint` 降噪与自动清除（4A）
- **降噪文案与操作收敛**：
  - 文案改为 `@<agent> 已空闲，任务仍在进行中`（若目标终端已离线，则区分提示 `@<agent> 已离线`）；
  - 操作收敛为 **「查看终端」**（一键跳转聚焦目标终端）+ **「提交审查」**（降为次级按钮，避免盲点误送半成品）+ **「× 忽略」**（调用清除 `stop_hook_hint` 接口）。
- **自动消除与边界隔离**：
  - 终端恢复 `Busy` 输出时自动清除其名下 `Doing` 任务的 `stop_hook_hint`，消除假滞留；
  - `mark_stop_hook_hint_locked` 排除 `[人工验收]` 及人类认领（`is_human_actor`）任务。

---

## 三、代码影响面清单

| 模块 / 文件 | 改动内容 |
|---|---|
| `crates/arbiter-swarm/src/flow.rs` | 下沉 `is_manual_acceptance_task`；`unblocked_next_todo` 排除人工验收任务 |
| `crates/arbiter-swarm/src/hub.rs` | `mark_stop_hook_hint_locked` 排除人工任务；恢复 `Busy` 自动清提示与显式清除接口；修复 `flow_manual_complete_task` 人类续派断链 |
| `crates/arbiter-app/src/board/mod.rs` | 移除压字绿点；收严 `archive_ready_hint` 条件；切换「交付 · 可归档」样式/Tooltip 及抽屉 Tab 直达 |
| `crates/arbiter-app/src/board/tasks_view.rs` | 重构 `stop_hook_hint` 提示条；补齐 `[人工验收]` `Doing` 态按钮组并隐藏无效入口；修复 `manual_completed` 时间轴中文标签 |
| `crates/arbiter-app/src/state.rs` | `board_dispatch_parallel_apply` 过滤人工验收；`manual_complete_risk_reasons` 排除人工误告警；支撑跳终端与验收提 Bug 联动 |
| `openspec/specs/board-stage-workflow-and-delivery/spec.md` | 同步增量更新人工验收任务流转、空闲提示与归档提示规范 |

---

## 四、非目标范围 (Non-Goals)

- 不新增 `SwarmTaskStatus` 枚举状态（维持 `Todo / Doing / Review / Done`，保持存量 overlay 与 `arbiter-ctl` 协议兼容）。
- 不合并或移除交付抽屉中的 `FlowCheckKind::Manual` 自检检查项。
- 不重构看板 4 主 Tab 与右侧交付抽屉的整体几何布局。