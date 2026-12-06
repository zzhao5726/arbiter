# 自测与验收计划（board-manual-task-and-delivery-hints）

## 1. 编译与自动化单测命令

在业务仓根目录 `/Users/zhao.zhao/project/self-dev/.worktrees/board-lifecycle-ux-overhaul/arbiter` 依次执行：

```bash
# 1. 全工作区编译检查
cargo check --workspace

# 2. 核心 Crate 单元测试
cargo test -p arbiter-swarm
cargo test -p arbiter-app

# 3. 无窗口端到端自检
cargo run -p arbiter-app -- --self-check
```

---

## 2. 顶栏「交付 / 可归档」提示重构专项用例

| 用例编号 | 覆盖能力 | 操作步骤与输入 | 预期可观察结果 |
|---|---|---|---|
| `TC-01` | 移除压字绿点且未就绪或已归档不误报 | 存在未完成 `[人工验收]` 任务、存在 Open Bug、`deliver_count > 0`，或 Git 分支归档后切换工作区/重启应用（`stage_history` 含归档事件）时查看看板顶栏 | 顶栏按钮显示 `交付 ({deliver_count})`，按钮右上内边距无覆盖文字的 6px 绿点；已归档变更切工作区或重启后不误亮可归档 |
| `TC-02` | 全部条件满足时切换可归档提示 | 全部任务（含 `[人工验收]`）均 `Done`、无未关闭 Open Bug、`deliver_count == 0` 且存在活跃未归档变更 | 顶栏按钮切换为绿色对勾图标 + `交付 · 可归档`，Tooltip 显示“全部任务已完成且无待交付变动，点击打开归档收尾” |
| `TC-03` | 点击可归档按钮直达 Tab 2 并同步状态 | 处于 `交付 · 可归档` 状态，抽屉关闭或停留在 Tab 1「阶段交付」时点击顶栏按钮 | 右侧交付抽屉自动展开并直接定位至 Tab 2「归档收尾」，同步 `archive_modal_confirm_step`、Diff 与 OpenSpec 快照；再次点击收起抽屉 |

---

## 3. `[人工验收]` 任务闭环流转与调度隔离用例

| 用例编号 | 覆盖能力 | 操作步骤与输入 | 预期可观察结果 |
|---|---|---|---|
| `TC-04` | `Doing` 态闭环与隐藏无效入口 | 点击 `[人工验收]` 任务「开始验收」进入 `Doing` | 详情头部仅显示主 CTA「验收通过」与次级「提 Bug」「退回待办」，彻底隐藏「提交审查」与「热转交」；正文上方显示可选「验收结论」输入框 |
| `TC-05` | 验收通过免误告警且带结论落盘 | 在 `Doing` 态 `[人工验收]` 任务输入验收备注后点击「验收通过」 | 不弹出「任务正在执行中（@user）」确认告警，直接置为 `Done`、勾选 `tasks.md` 并清空输入框；存在未完成前置依赖或 stale 时仍弹出确认框 |
| `TC-06` | 验收连续提 Bug 刷新标题与退回待办 | 在人工任务 A 点「提 Bug」取消后，改在人工任务 B 点「提 Bug」；或点击「退回待办」 | 连续对任务 B「提 Bug」时 `bug_task_input` 与 `bug_title_input` 同步刷新为任务 B 信息（不残留任务 A 标题）；「退回待办」恢复任务为 `Todo` 并取消勾选 |
| `TC-07` | 组派发、并发调度与人类续派不断链 | ① 同组混排自动任务与 `[人工验收]` 并触发 `board_dispatch_parallel_apply` / `flow_dispatch_group` / `flow_mark_parallel_tasks_doing`；② Auto 模式下 `@user` 执行 `flow_manual_complete_task` 或 `flow_approve_task` 完成前置任务后存在已就绪后续自动任务 | ① 所有派发与 `unblocked_next_todo` 均跳过 `[人工验收]`；② 续派过滤 `@user`（含带 `@` 前缀 `task_assignee`），按 `StageSlot::Implement` 解析在线 AI 终端正常派发 |
| `TC-08` | 时间轴标签、属性栏隔离与存量兼容 | ① 查看人工完成任务的时间轴（`manual_completed`）；② 查看 `[人工验收]` 属性栏「执行者」；③ 加载处于 `Review` 状态的存量 `[人工验收]` 任务 | ① 时间轴统一显示「标记完成」；② 属性栏禁止选择 AI 终端；③ 存量 `Review` 态保留「通过勾选」与「重开待办」 |

---

## 4. `stop_hook_hint` 降噪、自动清除与边界隔离用例

| 用例编号 | 覆盖能力 | 操作步骤与输入 | 预期可观察结果 |
|---|---|---|---|
| `TC-09` | 在线空闲 vs 离线区分与三按钮动作 | AI 终端触发 `stop_hook_hint` 后分别保持在线空闲与退出离线 | 在线显示 `@<agent> 已空闲，任务仍在进行中`，点击「查看终端」跳至对应终端并聚焦；离线显示 `@<agent> 已离线` 且禁用「查看终端」；「提交审查」为次级样式；点击「× 忽略」立即清除提示 |
| `TC-10` | 终端恢复 `Busy` 自动清除假滞留 | AI 终端在触发 `stop_hook_hint` 后重新输出进入 `Busy`（或通过 `arbiter-ctl notify-state busy` 上报） | 300ms 巡检或 IPC 处理后任务 `stop_hook_hint` 自动置 `false` 并落盘，详情页提示条自动消失 |
| `TC-11` | 人工任务与人类认领完全隔离 | 任意终端转入 `Idle` 时，工作区存在 `[人工验收]` 或 `@user` 认领的 `Doing` 任务 | `mark_stop_hook_hint_locked` 不为其置位 `stop_hook_hint`，详情页永不出现终端空闲提示条 |
| `TC-12` | 切任务、取消确认与切工作区清理验收备注 | ① 在工作区 A 人工任务 1 输入验收备注，点「验收通过」触发前置依赖确认框后点取消；② 重新输入备注并切到人工任务 2 或切至工作区 B | 取消确认、切换任务与切换工作区均触发 `pending_manual_accept_note_clear` 消费并清零 `board_manual_accept_note_input` 及 `confirming_manual_complete_task` 暂存备注，无跨任务或跨工作区串台 |
