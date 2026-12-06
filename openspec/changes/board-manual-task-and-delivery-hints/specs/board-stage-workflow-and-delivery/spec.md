# 看板人工验收流转、终端空闲提示与交付归档状态优化规范

## Purpose

增量补充看板顶栏「交付 · 可归档」状态判定与直达跳转、`[人工验收]` 任务 `Doing` 态闭环流转及调度隔离，以及 `stop_hook_hint` 终端空闲提示条语义降噪、自动清除与人工任务隔离契约。

## ADDED Requirements

### Requirement: 顶栏交付可归档状态判定与抽屉直达
看板顶栏交付按钮 MUST 移除覆盖文字内边距的绝对定位 6px 绿点；系统 MUST 仅在同时满足「任务列表非空」「全部任务（含 `[人工验收]`）均处于 `Done`」「无未关闭 Open Bug」「待交付仓库数 `deliver_count == 0`」「存在活跃变更且尚未执行归档」时才判定可归档就绪；就绪时顶栏按钮 MUST 切换为 `交付 · 可归档` 与绿色对勾图标及动态 Tooltip，点击后直接展开右侧交付抽屉并定位至 Tab 2「归档收尾」。

#### Scenario: 未满足全部条件或归档后切工作区重启均不显示可归档提示
- **WHEN** 工作区尚有未完成 `[人工验收]` 任务、存在未关闭 Open Bug、`deliver_count > 0`，或已完成归档（含切工作区与重启后依据 `stage_history` 持久化判定）时查看看板顶栏
- **THEN** 顶栏按钮保持 `交付 ({deliver_count})` 样式且按钮右上内边距不再渲染覆盖文字的 6px 绿点

#### Scenario: 全部任务与缺陷清零且无待交付改动时切换可归档样式
- **WHEN** 工作区存在活跃未归档变更、全部任务（含 `[人工验收]`）均 `Done`、无未关闭 Open Bug 且 `deliver_count == 0`
- **THEN** 顶栏交付按钮展示 `交付 · 可归档` 文案、绿色对勾图标及“全部任务已完成且无待交付变动，点击打开归档收尾”Tooltip

#### Scenario: 点击可归档按钮直达归档收尾页签并同步归档状态
- **WHEN** 处于 `交付 · 可归档` 状态且交付抽屉未打开或停留在 Tab 1「阶段交付」，用户点击顶栏交付按钮
- **THEN** 右侧交付抽屉自动展开并直接定位到 Tab 2「归档收尾」，同步刷新 `archive_modal_confirm_step`、Diff 与 OpenSpec 快照

### Requirement: 人工验收任务进行中闭环流转与调度隔离
`[人工验收]` 任务在 `Doing` 态时详情头部 MUST 提供「验收通过」（含可选内联结论）与次级「提 Bug」「退回待办」，隐藏「提交审查」「热转交」且属性栏禁止改派 AI；切任务/切工作区/取消确认 MUST 清零验收备注防串台；`manual_complete_risk_reasons` MUST 对其与 `@user` 免报执行中误告警；并发/组派发/续派 MUST 排除 `[人工验收]` 并过滤人类执行者；`task_event_kind_label` MUST 兼容 `"manual_completed"`；存量 `Review` 态 SHALL 保留兜底。

#### Scenario: 人工验收任务在 Doing 态完成闭环、属性隔离与防串台
- **WHEN** 用户将 `[人工验收]` 任务进入 `Doing`（验收中），分别执行填写结论点「验收通过」、切换另一任务或工作区、或连续从不同任务点击「提 Bug」
- **THEN** 详情页隐藏「提交审查」「热转交」且属性栏禁止选 AI；切任务/切工作区/取消确认均清空验收备注不串台；「验收通过」不再误报「任务正在执行中（@user）」；「提 Bug」自动更新为当前任务 key 与标题

#### Scenario: 并发调度、组派发与人类续派严格跳过人工验收并修复断链
- **WHEN** 同一分组或工作区混排自动任务与 `[人工验收]` 并触发 `board_dispatch_parallel_apply` / `flow_dispatch_group` / `flow_mark_parallel_tasks_doing`，或人类执行 `flow_manual_complete_task` / 存量审批 `flow_approve_task` 触发 Auto 续派
- **THEN** 所有调度与 `unblocked_next_todo` 均跳过 `[人工验收]` 任务，且续派过滤 `@user` 等人类执行者后按 `StageSlot::Implement` 解析在线 AI 终端正常派发

#### Scenario: 人工标记完成时间轴正确展示中文事件标签
- **WHEN** 任务历史事件包含 `kind == "manual_completed"` 或 `"manual_complete"` 并在任务详情时间轴渲染
- **THEN** 时间轴统一显示中文标签「标记完成」，不再露出原始英文 `manual_completed`

#### Scenario: 存量 Review 态人工验收任务不卡死
- **WHEN** 看板加载升级前已处于 `Review` 状态的存量 `[人工验收]` 任务
- **THEN** 详情页保留「通过勾选」与「重开待办」入口以完成终结或退回

### Requirement: 终端空闲提示条语义降噪、自动清除与人工任务隔离
AI 终端停止输出触发的 `stop_hook_hint` 提示条 MUST 依据目标终端在线状态区分展示 `@<agent> 已空闲，任务仍在进行中` 或 `@<agent> 已离线`，操作收敛为「查看终端」「提交审查」（次级）与「× 忽略」；目标终端恢复 `Busy` 状态时系统 MUST 自动清除其名下 `Doing` 任务的 `stop_hook_hint` 并持久化；`mark_stop_hook_hint_locked` 与提示条渲染守卫 MUST 严格排除 `[人工验收]` 及人类认领任务。

#### Scenario: 提示条降噪文案区分在线离线并提供查看终端与忽略操作
- **WHEN** AI 终端执行中的 `Doing` 任务触发 `stop_hook_hint`，目标终端分别处于在线空闲与离线状态
- **THEN** 在线时提示 `@<agent> 已空闲，任务仍在进行中` 且点击「查看终端」跳转聚焦该终端；离线时提示 `@<agent> 已离线` 并禁用「查看终端」；「提交审查」降为次级按钮，点击「× 忽略」立即清除该提示

#### Scenario: 终端恢复 Busy 输出时自动清除假滞留提示
- **WHEN** 处于空闲提示状态的 AI 终端重新产生输出进入 `Busy`（或上报 `NotifyState::Busy`）
- **THEN** `SwarmHub` 自动将该终端名下 `Doing` 任务的 `stop_hook_hint` 置为 `false`、落盘并通知界面消除提示条

#### Scenario: 人工验收与人类认领任务永不触发终端空闲提示
- **WHEN** 任意终端进入 `Idle` 或上报 `NotifyState::Idle`，工作区存在 `[人工验收]` 或 `@user` 认领的 `Doing` 任务
- **THEN** `mark_stop_hook_hint_locked` 不对其置位 `stop_hook_hint`，且详情页不渲染终端空闲提示条
