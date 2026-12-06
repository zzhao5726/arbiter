# 看板人工验收闭环、方案自动挑刺回流与跨会话隔离治理规范

## Purpose

增量补充看板顶栏「交付 · 可归档」状态判定与直达跳转、`[人工验收]` 任务 `Doing` 态闭环流转及调度隔离、`stop_hook_hint` 终端空闲提示条语义降噪与自动清除，以及方案生成/同步后自动挑刺与可配置阻塞回流熔断、方案/需求页单横幅互斥与防并发重派、需求页子 Tab 顶栏主按钮动态切换去重、两段式变更草稿附件保护与探索摘要兜底回填、外部代码交叉互审解耦开关与专属审查会话后台拉起复用及共享决策去广播契约。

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

### Requirement: 方案生成同步后自动挑刺与可配置阻塞回流熔断
方案生成或增量同步闭合且无未处理提案漂移、同「提案版本 × 方案修订版本」未通过/跳过且未派发过时，系统 MUST 后台按 `StageSlot::Critic` 自动派发方案挑刺（不抢焦点）；`auto_critic_replan`（默认 `true`）开启且新 `CriticOutcome::Block` 未超 `max_auto_review_rounds` 时 MUST 自动携带结论增量修订（保留 `[x]`）并重跑挑刺；按 `(proposal_version, design_revision)` 幂等防重入，手动 `×` 取消后同版本 MUST NOT 续派；关闭或熔断时顶栏与挑刺页 MUST 提供「修订方案」；挑刺指令 MUST 仅由 `spec critic pass|block` 驱动。

#### Scenario: 方案生成或同步闭合后默认后台自动挑刺并幂等防重入
- **WHEN** `plan_bundle` 或 `incremental_recompute` 闭合且无未处理提案漂移，同 `(proposal_version, design_revision)` 尚未自动派发挑刺且未被手动 `×` 取消
- **THEN** 系统按 `StageSlot::Critic` 在后台静默派发方案挑刺（不切换 Tab 或抢占焦点），并在 `FlowRuntimeOverlay` 记录幂等键防止同版本重复派发；挑刺指令仅引导通过 `arbiter-ctl spec critic pass|block` 上报结论

#### Scenario: 挑刺阻塞自动回流修订与上限熔断及手动取消保护
- **WHEN** `auto_critic_replan` 开启且挑刺上报 `CriticOutcome::Block`（未超 `max_auto_review_rounds` 上限），以及到达上限或开关关闭或用户手动点击 `×` 取消当前派发
- **THEN** 未达上限时系统自动携带阻塞结论增量修订方案（保留 `[x]` 已完成任务）并在 `sync-design` 递增 `design_revision` 后触发下一轮挑刺；关闭、达上限熔断或手动 `×` 取消后停止自动续派，且方案顶栏与挑刺页提供「修订方案」按钮

### Requirement: 方案页与需求页单横幅互斥及增量同步防并发重派
方案页与需求页顶部 MUST 最多同时显示 1 条横幅：存在任意活跃派发横幅时 MUST 隐藏黄色漂移提示横幅，待派发结束且仍存在未同步漂移时再恢复；「增量同步」（`incremental_recompute`）MUST 纳入方案生成运行态并在运行期间禁用方案页顶栏主按钮防止并发重派。

#### Scenario: 存在活跃派发横幅时隐藏漂移横幅并禁用并发重派主按钮
- **WHEN** 方案页处于 `incremental_recompute` / `plan_bundle` / `critic` 等活跃派发态，或需求页处于活跃派发态，同时存在未同步漂移
- **THEN** 方案页与需求页各自仅渲染活跃派发横幅而不叠放漂移横幅，且增量同步运行期间方案页顶栏主按钮保持禁用状态

### Requirement: 需求页顶栏主按钮按子页动态切换与单入口去重
看板「需求」页顶栏主按钮 MUST 随二级子页（`ReqSubTab`）动态切换：处于「孵化」子页时顶栏主按钮 MUST 为「新建孵化」并移除左栏列表头重复「新建孵化」按钮（保留列表为空时的空态引导）；处于「提案 / 变更记录」子页且已有非空提案时顶栏主按钮 MUST 统一为「更新需求」并移除提案详情右上角重复的「发起变更」按钮。

#### Scenario: 需求页切换孵化与提案子页保持单入口顶栏主按钮
- **WHEN** 用户在「需求」页切换「孵化」「提案」「变更记录」子页
- **THEN** 「孵化」子页顶栏主按钮显示「新建孵化」且左栏列表头无重复按钮；「提案 / 变更记录」子页顶栏主按钮显示「更新需求」且提案详情右上角无重复「发起变更」按钮

### Requirement: 两段式需求变更草稿附件保护与磁盘探索摘要兜底回填
两段式需求变更派发「影响探索」成功后 MUST 立即解除未提交草稿目录绑定 `active_amend_draft_id`（并在纯提交时校验正文内联引用），防止切换工作区/变更或清空草稿时误删探索提示词引用的附件目录；打开「更新需求」弹窗时若内存活跃阶段已非 `"amend_explore"` 且输入框为空，系统 MUST 回退读取磁盘对应修订探索摘要文件并自动回填至输入框。

#### Scenario: 探索派发后切工作区不误删附件且重启后弹窗自动回填磁盘摘要
- **WHEN** 用户在需求变更弹窗粘贴图片后派发「影响探索」，随后切换工作区或清草稿；以及客户端重启或被其他派发覆盖后打开空需求变更弹窗
- **THEN** 已派发探索引用的 `prompts/amend-*` 附件目录完整保留不被误删；打开空变更弹窗时自动读取磁盘 `amend-explore-<change>-rev<rev>-summary.md` 回填输入框

### Requirement: 外部代码交叉互审解耦开关、专属审查会话后台拉起复用与共享决策去广播
工作区流程配置 MUST 新增默认关闭的持久化开关 `external_code_review`（兼容存量配置并在看板配置与任务执行入口暴露），并行开发派发 MUST 读取该开关而非依据在线方案挑刺终端隐式开启；开启后首个任务通过 `arbiter-ctl spec submit` 进入 `Review` 态且尚无本变更专属在线代码审查会话时，系统 MUST 按 `StageSlot::Critic` 路由在后台静默拉起 1 个 `code_review:<skey>` 专属代码审查会话（不切 Tab、不抢焦点且同变更后续任务复用）；未自动投递的任务 MUST 在提交回执、协同时间线与任务详情页明确提示「等待审查（未自动投递）」，且详情页 `Review` 态 MUST 提供「派发独立审查」按钮与「通过勾选 / 打回」并列；新增共享决策时 MUST 仅持久化至 `decisions.md` 并刷新界面协同时间线，严禁向工作区在线终端无差别广播注入消息。

#### Scenario: 外部交叉互审开关解耦方案挑刺且首个 Review 任务后台静默拉起并复用专属审查会话
- **WHEN** 工作区存在方案自动挑刺终端，分别在 `external_code_review` 关闭（默认）与开启状态下执行并行开发并在开启后连续提交多个任务至 `Review` 态
- **THEN** 开关关闭时并行开发走内置只读自审且不受方案挑刺会话影响；开启后首个 `Review` 任务后台静默拉起 1 个 `code_review:<skey>` 专属审查会话（不抢焦点）并投递审查包，同变更后续任务直接复用该会话

#### Scenario: Review 态未自动投递三端兜底与共享决策不再广播全员终端
- **WHEN** 任务进入 `Review` 态但未自动投递（如未启用自动投递或后台拉起失败），以及用户或终端新增共享决策
- **THEN** 提交回执、协同时间线与任务详情页均明确提示「等待审查（未自动投递）」并在详情页提供「派发独立审查」按钮；共享决策仅写入 `decisions.md` 并刷新协同时间线，不向任何无关在线终端注入 `[共享决策同步]` 消息
