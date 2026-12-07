# 看板人工验收闭环、方案自动挑刺回流与跨会话隔离治理规范

## Purpose

增量补充看板顶栏「交付 · 可归档」状态判定与直达跳转、`[人工验收]` 任务 `Doing` 态闭环流转及调度隔离、`stop_hook_hint` 终端空闲提示条语义降噪与自动清除，以及方案生成/同步后自动挑刺与可配置阻塞回流熔断（含需求/方案/实施三槽位并发隔离、异步派发闭环、`Block` 态常驻修订指引、修订期「方案修订中」口径、旧 `Block` 升版「已修订 · 待重审」与「挑刺与校验」子页去重收敛）、方案修订与规范校验纯内容指纹单一真相源及双向陈旧重算、方案/需求页单横幅互斥与防并发重派、需求页子 Tab 顶栏主按钮动态切换去重、两段式变更草稿附件保护与探索摘要兜底回填、外部代码交叉互审解耦开关与专属审查会话后台拉起复用及共享决策去广播，以及会话删除/离线后的任务、审查人与派发状态三层自愈防死锁治理契约。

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
AI 终端在线空闲触发的 `stop_hook_hint` 提示条 MUST 展示 `@<agent> 已空闲，任务仍在进行中`，操作收敛为「查看终端」「提交审查」（次级）与「× 忽略」；目标终端已离线或删除时（在线判定 MUST 排除 `shell` 且清洗 `@` 前缀）MUST 由离线 `Doing` 告警恢复横幅统一取代原离线 `stop_hook_hint` 分支；终端恢复 `Busy` 时 MUST 自动清除提示；`mark_stop_hook_hint_locked` 与渲染守卫 MUST 严格排除 `[人工验收]` 及人类认领任务。

#### Scenario: 提示条降噪文案区分在线空闲与离线恢复取代分支
- **WHEN** AI 终端执行中的 `Doing` 任务触发 `stop_hook_hint`，目标终端分别处于在线空闲与离线/已删除状态
- **THEN** `is_task_assignee_alive` 排除 `shell` 且清洗 `@` 前缀；在线空闲时展示 `@<agent> 已空闲，任务仍在进行中`，提供「查看终端」（聚焦该终端）、「提交审查」（次级）与「× 忽略」（清除提示）；目标终端离线或已删除时由离线 `Doing` 告警恢复横幅统一取代，不再渲染离线 `stop_hook_hint` 提示条

#### Scenario: 终端恢复 Busy 输出时自动清除假滞留提示
- **WHEN** 处于空闲提示状态的 AI 终端重新产生输出进入 `Busy`（或上报 `NotifyState::Busy`）
- **THEN** `SwarmHub` 自动将该终端名下 `Doing` 任务的 `stop_hook_hint` 置为 `false`、落盘并通知界面消除提示条

#### Scenario: 人工验收与人类认领任务永不触发终端空闲提示
- **WHEN** 任意终端进入 `Idle` 或上报 `NotifyState::Idle`，工作区存在 `[人工验收]` 或 `@user` 认领的 `Doing` 任务
- **THEN** `mark_stop_hook_hint_locked` 不对其置位 `stop_hook_hint`，且详情页不渲染终端空闲提示条

### Requirement: 方案生成同步后自动挑刺与可配置阻塞回流熔断
方案生成/同步闭合且无漂移时 MUST 后台按 `StageSlot::Critic` 静默自动挑刺；`auto_critic_replan` 开启且未超上限时 MUST 异步增量修订（保留 `[x]`，不预增版本）。修订期间 MUST 优先展示「方案修订中」、禁用通过/重审并阻止刷新提前升版；`refresh_openspec_snapshot_with_fetch` MUST 先执行 `clear_plan_dispatch` 再执行 `reconcile_design_docs_sha256_on_refresh`（正常闭合当帧先升版再进自动挑刺；写盘中止后 MUST 通过 `aborted_plan_reconcile_guard` 先于 `proposal_content_drifted` 守卫立即定格 `Some(None)` 为 `Some(curr_sha)` 并跨帧持续跳过后续刷新对账与旧 `v2:` 基线升级，直至磁盘指纹再次变化、同步闭合或经含 `resume_paused_planning_dispatch` 在内的全部 4 处写盘入口重新派发）；升版后旧 `Block` MUST 显「已修订 · 待重审」（卡片胶囊显「历史阻塞 · 方案已修订」），「挑刺与校验」子页 MUST 隐藏副栏状态并去除 `render_critic_detail_pane` 下方重复标题行。三槽位 MUST 隔离，人工同步与手动 `×` 取消写盘方案派发 MUST 清空/复位方案同步态；`auto_replan_in_flight` MUST 统一收口并全路径释放，失败须显式报错退避；`actor == "auto"` 挑刺 MUST 豁免跳数且熔断态扫描出队首个非 `auto_hop` 消息；`Block` 态常驻「修订方案」。

#### Scenario: 挑刺阻塞修订期间准确展示方案修订中、区分旧结论升版语义并消除子页重复状态
- **WHEN** 方案针对阻塞结论正在生成或修订（`plan_generating || replan_in_flight`），或修订完成（含正常闭合先清理派发再同帧对账升版）递增 `design_revision` 后旧结论分别属于 `Block` 与 `Pass`，以及用户在「方案文档 / 涉及仓库」与「挑刺与校验」子页间切换
- **THEN** 修订中态 `CriticStepInput::badge()` 优先返回「方案修订中」（信息色调）并禁用「标为通过」「重新挑刺」，且 `refresh_openspec_snapshot_with_fetch` 先执行 `clear_plan_dispatch` 再执行 `reconcile_design_docs_sha256_on_refresh`（修订进行中受 `plan_dispatch_active` 与 `design_sync_in_progress` 双重守卫不提前升版，正常闭合当帧先升版再进自动挑刺，写盘中止后通过 `aborted_plan_reconcile_guard` 跨帧持续跳过半成品对账与旧基线升级）；修订完成无运行中派发时旧 `Block` 升版显示「已修订 · 待重审」（「最近挑刺结论」卡片胶囊通过 `stale_verdict_pill_label` 显示「历史阻塞 · 方案已修订」）、旧 `Pass` 升版维持「已过期 · 需重审」（卡片胶囊显示「版本已过期」）；`design_view.rs` 文档/仓库副栏、左栏圆点、详情胶囊色与引导正文 5 处分支均完整适配新状态，进入「挑刺与校验」子页后隐藏副栏右侧 `design-subbar-critic-status`（其他子页保留跳转），左侧列表展示紧凑短状态词，右侧 `render_critic_detail_pane` 与 `render_validate_detail_pane` 仅顶栏保留唯一 `status_pill` 且 `render_critic_detail_pane` 下方卡片不再重复渲染「当前状态：xxx」标题行（`render_validate_detail_pane` 本身无该行）

#### Scenario: 方案生成或同步闭合后默认后台自动挑刺并跨槽位防阻塞
- **WHEN** `plan_bundle` 或 `incremental_recompute` 闭合且无未处理提案漂移，同 `(proposal_version, design_revision)` 尚未自动派发挑刺且未被手动 `×` 取消，即使需求侧存在并发 `amend_explore`/`proposal_finalize`/`proposal` 派发、用户曾点击「确认已同步」/「撤销同步」或工作区此前已触发 `circuit_broken`（含复用终端队头滞留历史 `is_auto_hop == true` 消息）
- **THEN** 系统通过 `board_req_dispatch_state` 与 `board_dispatch_state` 隔离并发状态（`clear_board_req_dispatch_state` 不影响方案槽位，`clear_req_dispatch` 显式保留 `"proposal"` 单工件完成清理分支，`confirm_mark_design_synced`/`rollback_design_mark_dirty` 直接 `remove(&ws_id)` 防幽灵条目、`clear_board_dispatch_state` 手动 `×` 取消写盘方案阶段同步清理 `auto_replan_in_flight` 并复位 `design_sync_in_progress = false`，且 `has_active_dispatch` 判 `active_phase.is_some()`），按 `StageSlot::Critic` 在后台静默派发方案挑刺（不切 Tab 或抢占焦点），仅在 `hub` 调用成功后写入 `FlowRuntimeOverlay` 与前端幂等键；`flow_dispatch_design_critic` 对 `actor == "auto"` 豁免 `is_auto_hop`/`MAX_AUTO_HOPS` 限制，`start_scheduler_loop` 在熔断态以 `q.iter().any(|m| !ws_state.circuit_broken || !m.is_auto_hop)` 预检并扫描出队首个 `!m.is_auto_hop` 消息消除队头阻塞，挑刺指令仅引导通过 `arbiter-ctl spec critic pass|block` 上报结论

#### Scenario: 挑刺阻塞异步回流修订、失败退避可观测及常驻修订交互
- **WHEN** `auto_critic_replan` 开启且挑刺上报 `CriticOutcome::Block`（未超 `max_auto_review_rounds` 上限）、用户手动点击「修订方案」，以及后台派发失败、到达上限、开关关闭或用户手动点击 `×` 取消当前派发
- **THEN** `dispatch_critic_block_revision` 统一对手动与自动路径施加 `auto_replan_in_flight` 防并发双发并立即禁用按钮，自动路径携带 `auto_replan_ctx` 异步修订（`bump_design_revision = false`），仅在 `finish_plan_bundle_dispatch` 确认成功投递后写入 `auto_replan_last_key` 与递增轮次，并在 `sync-design` 单次递增 `design_revision` 后触发下一轮挑刺；任意同步早退、异步错误、`window_handle.update` 失效或投递失败路径 MUST 释放 `auto_replan_in_flight`，失败时写入 `auto_chain_retry_backoff`（第 1 次失败 30s 冷却，第 2 次失败置 `i64::MAX` 暂停同版本自动重试）并通过 `set_notice(true, ...)` 及 `Result` 错误回传显式提示；`Block` 态下方案顶栏与挑刺详情页始终提供「修订方案」按钮（`critic_running || plan_generating || replan_in_flight` 时禁用）与 5 分支精准状态文案，关闭、达上限熔断或手动 `×` 取消后停止自动续派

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
工作区配置 MUST 提供默认关闭的 `external_code_review` 开关以解耦方案挑刺与并行交叉互审；开启后首个 `Review` 任务 MUST 后台按 `StageSlot::Critic` 静默拉起并复用唯一 `code_review:<skey>` 专属审查会话（不抢焦点）。全部 9 条退出 `Review` 态路径、`flow_update_task_meta` 有效修改/清空 `reviewer` 及 `sanitize_overlay_reviewers_locked`（区分周期清理在 `external_code_review == false` 时保留已手动投递且合规在线的活跃 `Review` 审查人与 `flow_set_external_code_review(false)` 显式全量清空）清空不合规/离线 `reviewer` 或修复 `reviewer == None && review_delivered == true` 分裂态时 MUST 重置 `review_delivered = false`（命中 `hit_escalation == true` 停留在 `Review` 态时保留 `review_delivered`）；`flow_submit_task_with_outcome` 与 `flow_deliver_code_review`（须校验 `task.assignee` 互斥防人工触发绕过自审）MUST 先检熔断并依 `deliver_or_enqueue_locked` 实际投递结果落盘 `review_delivered` 与返回枚举（熔断阻断或投递失败严禁置 `review_delivered = true` 或误报 `Delivered`）；未投递任务 MUST 区分排队拉起与普通待审提示（且详情页提示条须具备 `!task.escalated` 守卫），审查人下拉框仅开放且列出合规审查会话，时间线完整显示中文事件标签，共享决策 MUST 仅写盘 `decisions.md` 并刷时间线而不广播全员终端。

#### Scenario: 外部交叉互审开关解耦方案挑刺且首个 Review 任务后台静默拉起并复用专属审查会话
- **WHEN** 工作区存在方案自动挑刺终端，分别在 `external_code_review` 关闭（默认）与开启状态下执行并行开发并在开启后连续提交多个任务至 `Review` 态
- **THEN** 开关关闭时并行开发走内置只读自审且不受方案挑刺会话影响；开启后首个 `Review` 任务后台静默拉起 1 个 `code_review:<skey>` 专属审查会话（不抢焦点）并投递审查包，同变更后续任务直接复用该会话

#### Scenario: Review 态未自动投递三端兜底、退出重置、投递失败熔断回滚与共享决策不再广播全员终端
- **WHEN** 任务进入 `Review` 态但未自动投递（含入队后台拉起、未启用开关、触发自动跳转熔断阻断或 `deliver_or_enqueue_locked` 投递失败），或任务经过任意路径离开 `Review` 态，或专属审查会话崩溃/关闭外部互审触发 `sanitize_overlay_reviewers_locked`，或打回触发 `hit_escalation == true` 停留在 `Review` 态，以及用户或终端新增共享决策
- **THEN** 入队拉起场景在提审回执中明确提示「等待审查（未自动投递，后台拉起独立审查会话中）」，其余未投递（含熔断阻断与投递失败）场景绝不往 `inboxes` 写滞留脏消息、绝不置 `review_delivered = true` 或返回 `Delivered`（`flow_submit_task_with_outcome` 回滚 `reviewer = None, review_delivered = false` 返回 `NotAutoDelivered`、`flow_deliver_code_review` 先校验 `task.assignee` 互斥防人工触发绕过自审并在失败时返回 `Err` 由调用方触发未投递兜底），提示「等待审查（未自动投递）」，协同时间线记录 `review_pending_undelivered` 且详情页仅在 `!task.escalated && !task.review_delivered` 时显示未投递横幅并提供「派发独立审查」按钮及完整中文事件标签（非熔断正常排队 `Ok(false)` 与立即注入 `Ok(true)` 仍记为已投递）；周期 `sanitize_overlay_reviewers_locked` 在默认关闭模式下保留已手动投递且合规在线的活跃 `Review` 审查人（仅 `flow_set_external_code_review(false)` 显式关闭开关或离线/不合规时清空），任务离开 `Review` 态的全部 9 条路径、`flow_update_task_meta` 有效修改/清空 `reviewer` 及 `sanitize_overlay_reviewers_locked` 清空 `reviewer`（及修复 `reviewer == None && review_delivered == true` 分裂态）均将 `review_delivered` 重置为 `false`（`hit_escalation == true` 保留 `review_delivered`）；共享决策仅写入 `decisions.md` 并刷新协同时间线，不向任何无关在线终端注入 `[共享决策同步]` 消息

### Requirement: 方案修订指纹单一真相源、规范校验内容指纹与存量静默兼容
`arbiter-plugin::openspec` MUST 作为 `compute_design_docs_sha256`（`v2:` 前缀，排除 `tasks.md`/`proposal.md`/`bugs/`）、存量旧口径 `compute_legacy_design_docs_sha256` 与 `compute_validate_docs_sha256`（按规范化路径去重，排除 `tasks.md`/`bugs/`）的唯一实现；为 `None` 时 MUST 保留原基线。1.5s 轮询仍保留 `compute_change_dir_fingerprint_multi`。`hub.rs` MUST 通过 `upgrade_legacy_design_baseline_if_unmodified` 在 11 处真实修订/漂移/写 `tasks.md` 函数（`flow_set_design_sync_in_progress(ws_id, true)`、`flow_mark_proposal_content_drifted`、`flow_amend_requirement_ex`、`flow_mark_proposal_version`、`flow_mark_design_dirty_rollback`、`flow_add_task`、`flow_delete_task`、`flow_approve_task`、`flow_manual_complete_task`、`flow_reject_task_with_findings`、`flow_reopen_task`）获取 `self.workspaces.lock()` 之前无锁入口调用以无损升级旧基线，且 `flow_sync_design_from_disk` MUST 依据旧口径双分支兼容存量无 `v2:` 基线（未改方案文档静默升级不升版、不清挑刺；已改方案文档正常升版）。`ValidateSnapshot` 与 `ValidateReportState` MUST 持有 `docs_sha256`，`validate_openspec_action` MUST 同步写入 `docs_sha256` 并刷新两项内存缓存，仅 `None` 旧快照在 `sync-design`/`bump` 翻转 `fingerprint`；前端 MUST 经 `is_validate_report_stale` 双向重算并通过 `should_prefer_validate_snapshot`（放宽同秒内容/状态差异覆盖）与 `resolve_validate_report_for`（保留 `source` 透出）统一视图。

#### Scenario: 仅勾选或修改任务清单与多仓一致哈希不触发方案修订漂移与校验陈旧
- **WHEN** 单仓或多仓变更中仅编辑 `tasks.md`（例如勾选 `[x]`、追加或重算任务编号）或文件 `mtime` 变化，或者 `hub.rs` 与 `state.rs` 各自计算同一多仓变更的内容指纹
- **THEN** `hub.rs` 与 `state.rs` 经规范化路径去重后得到完全一致的 `compute_design_docs_sha256` 与 `compute_validate_docs_sha256`；仅修改 `tasks.md` 时两类内容指纹均不变，`sync-design` 不递增 `design_revision`，已有方案挑刺结论与已通过规范校验均维持有效状态；若 `compute_design_docs_sha256` 返回 `None` 则跳过对比且不覆盖既有基线

#### Scenario: 先校验后 sync-design 保持保鲜且内容变化后可双向刷新与全页面视图统一
- **WHEN** 用户在编辑方案后立即在 UI 点击「重新校验」（早于 1.5s 刷新）或在同一秒内通过 CLI 执行 `arbiter-ctl spec validate` 通过（写入 `docs_sha256`），随后执行 `arbiter-ctl spec sync-design`（递增 `design_revision`）；或者修改方案文档使当前报告陈旧后再次校验或回退内容
- **THEN** `validate_openspec_action` 写入 `ValidateReportState.docs_sha256` 并同步更新 `last_validate_docs_sha256` 与 `last_change_dir_fingerprint`（改文档后立即重校不因旧缓存瞬时误判 `stale = true`）；因为 `snap.docs_sha256.is_some()`，`sync-design` 与 `bump` 不翻转 `snap.fingerprint`；`is_validate_report_stale` 对比当前纯内容哈希与 `docs_sha256` 使校验状态维持最新且支持最新/陈旧双向重算（不再单向锁死 `stale = true`）；`refresh_openspec_snapshot_with_fetch` 与 `resolve_validate_report_for` 共用 `should_prefer_validate_snapshot`（满足 `s.at > m.at || (s.at == m.at && (s.ok != m.ok || s.docs_sha256 != m.docs_sha256 || s.report != m.report || (s.docs_sha256.is_none() && s.fingerprint != m.fingerprint)))`，不再吞掉同秒 CLI 新快照）并结合缓存磁盘指纹无 IO 判 `stale`（冷启动未刷新前默认 `false`），`resolve_validate_display_state` 保留 `source` 透出，使方案详情页与交付抽屉显示完全一致

#### Scenario: 存量工作区无前缀方案指纹与缺失内容哈希的校验快照平滑兼容
- **WHEN** 工作区持久化状态中存在旧版无 `v2:` 前缀的 `design_docs_sha256` 基线，或存在旧版 `docs_sha256 == None` 的 `ValidateSnapshot`，分别在刷新看板、开修订/标漂移/写 `tasks.md` 与执行 `flow_sync_design_from_disk`（含未改方案文档仅同步、或修订方案文档后直接 `sync-design`）触发
- **THEN** 刷新看板时在 `reconcile_design_docs_sha256_on_refresh` **严格依次执行**在途写盘早退（`design_sync_in_progress || plan_dispatch_active`）、`aborted_plan_reconcile_guard` `None` 定格（即使 `proposal_content_drifted == true` 亦立即定格为 `Some(curr_sha)`）、`proposal_content_drifted` 早退及 `Some(aborted_sha)` 抑制守卫并确认无误后，才通过 `flow_upgrade_design_docs_sha256_baseline` 静默将旧 `design_docs_sha256` 升级为当前 `v2:` SHA-256 基线；`upgrade_legacy_design_baseline_if_unmodified` 在 11 处真实修订/漂移/写 `tasks.md` 函数入口获取 `self.workspaces.lock()` 之前无锁调用以无损升级未改旧基线；`flow_sync_design_from_disk` 在 `legacy_sha == prev` 时静默升级不升版、不清既有挑刺结论（不翻转旧校验快照），而在 `legacy_sha != prev`（如修订方案文档后直接 `sync-design`）时正常递增 `design_revision` 不漏升版；对 `docs_sha256 == None` 的旧校验快照回退使用 `fingerprint` 兼容判定而不强制全量失效

### Requirement: 会话关闭或离线后的任务审查人与派发状态三层自愈防死锁
关闭/删除会话或手动 `×` 取消写盘方案派发 MUST 即时释放关联状态并复位 `design_sync_in_progress = false`（关闭会话同时释放非人工 `Doing` 回 `Todo`、清空 `Review` 离线 `reviewer` 并置 `review_delivered = false`、清理三槽位派发态）；专属审查会话崩溃或关闭外部互审经 `sanitize_overlay_reviewers_locked` 清空 `reviewer` 时 MUST 同步置 `review_delivered = false`；4 处写盘中止入口（`check_dispatch_poll`、`close_terminal`、`clear_board_dispatch_state`、`refresh_openspec_snapshot_with_fetch`）MUST 统一写入 `aborted_plan_reconcile_guard` 跨帧抑制半成品对账与旧 `v2:` 基线升级（前 3 处无条件触发刷新作废旧在途响应）；轮询与刷新 MUST 全阶段兜底 `agent_exited` 并先 `clear_plan_dispatch` 后 `reconcile`。「开始执行」MUST 自动回收非人工/非人类孤儿 `Doing`（含同名新复用终端），重开与单派发 MUST 清理或校验离线执行者；非人工 `Doing` 详情 MUST 提供「退回待办」、统一在线口径且兼容 `assignee == None` 的离线恢复横幅（取代离线 `stop_hook_hint`）及「会话释放」标签。

#### Scenario: 关闭或删除会话时即时释放任务与审查人并清理三槽位派发与同步状态
- **WHEN** 用户关闭或删除持有非人工 `Doing`、`Review` 审查权、需求/方案/实施活跃派发态或 `design_sync_in_progress` 的终端，或用户手动点击方案写盘派发横幅 `×` 取消，或派发目标终端在未走 `close_terminal` 的情况下从任意状态（含 `Starting`/`Idle`）直接崩溃至 `Exited` 或消失（含专属审查会话崩溃 `Exited`）
- **THEN** `SwarmHub::close_terminal` 立即释放其名下非人工 `Doing` 回 `Todo`（清空 `assignee` 与 `stop_hook_hint`，记录 `session_released` 事件与时间线）、清空 `Review` 匹配 `reviewer` 并重置 `review_delivered = false`、顺带清理 `Todo` 离线 `assignee`；专属审查会话崩溃 `Exited` 或显式关闭外部互审经 `sanitize_overlay_reviewers_locked` 清空 `reviewer` 时同步置 `review_delivered = false`；`ArbiterApp::close_terminal` 清理匹配 `target_agent` 的三槽位活跃派发及 `auto_replan_in_flight`，并在命中方案写盘类阶段时调用 `flow_set_design_sync_in_progress(ws_id, false)`；`clear_board_dispatch_state` 手动 `×` 取消写盘方案阶段时同步移除 `auto_replan_in_flight` 并调用 `flow_set_design_sync_in_progress(ws_id, false)`；终端异常退出时 `state.rs:3915-3951` 捕获任意非 `Exited` 转 `Exited` 及终端消失并检查三槽位，`check_dispatch_poll`（`state.rs:3956-4023`）与 `refresh_openspec_snapshot_with_fetch`（`clear_plan_dispatch` 先于 `reconcile`）全阶段兜底清理 `plan_bundle`/`incremental_recompute`/单工件方案阶段与 `amend_explore`/`proposal`/`proposal_finalize` 需求阶段并复位 `design_sync_in_progress = false`，强制 `just_closed_plan_dispatch = false`；上述 4 处写盘中止入口统一写入 `aborted_plan_reconcile_guard`（前 3 处无条件触发 `refresh_openspec_snapshot(cx)` 作废旧在途响应），`reconcile_design_docs_sha256_on_refresh` 先判在途写盘早退并紧接着将 `Some(None)` 定格为 `Some(curr_sha)`（即使 `proposal_content_drifted == true` 亦立即定格，保护 `confirm_restore_proposal_baseline_snapshot` 清漂移后的合法编辑），后续多帧 1.5s 刷新持续跳过同指纹半成品升版与旧基线升级且不误触发自动挑刺，直至再次修改方案文档、执行 `spec sync-design` / 确认同步或经全部 4 处写盘方案派发入口（`resume_paused_planning_dispatch`、`state.rs:21660` 单工件写盘、`finish_plan_bundle_dispatch`、`dispatch_incremental_recompute`）重新派发写盘方案阶段

#### Scenario: 一键开始执行自动回收存量孤儿进行中任务并修复重开与单任务派发离线路由
- **WHEN** 客户端重启、终端崩溃或升级前删会话遗留非人工且非人类认领的孤儿 `Doing` 任务（含原唯一终端被删后新拉起终端复用同名如 `agy-1` 的场景），用户点击「开始执行」，或执行任务重开与单任务派发
- **THEN** `build_parallel_apply_tasks` 与 `board_dispatch_parallel_apply` 在拉起终端前识别执行会话已离线或不存在的孤儿 `Doing` 任务（严格排除 `[人工验收]` 与人类认领任务）并收集 `reclaim_orphan_keys`，随后调用 `flow_mark_parallel_tasks_doing_ex(..., &reclaim_orphan_keys, newly_spawned)` 对离线孤儿或同名新复用孤儿一并接管改绑在线执行终端（清 `stop_hook_hint`、刷新 `updated_at` 并追加 `parallel_dispatched` 事件）；`flow_reopen_task` 重开任务时清理离线 `assignee = None`（并协同重置 `review_delivered = false`）；`dispatch_task_locked` 校验历史 `task.assignee` 仍在线且非 `shell` 后才复用，否则回退 `StageSlot::Implement` 解析在线实现终端

#### Scenario: 非人工进行中任务详情提供退回待办与离线告警一键恢复并展示会话释放中文标签
- **WHEN** 用户查看非人工 `Doing` 任务详情（包含执行会话已离线/已删除，或 `task.assignee == None` / 清洗为空的孤儿场景）以及包含 `session_released` 事件的任务时间轴
- **THEN** 详情头部 `render_task_detail_header` 提供次级「退回待办」按钮；使用 `is_task_assignee_alive`（排除 `shell` 且清洗 `@` 前缀）统一判定在线性，当非人工、非人类认领 `Doing` 任务执行会话已离线或不存在时，`render_task_detail_pane` 渲染唯一离线告警恢复横幅（统一取代原离线 `stop_hook_hint` 分支，不重影，且对 `task.assignee == None` 或清洗为空展示「未绑定在线执行会话，任务无法继续自动推进」而不拼接空 `@`）并提供一键「退回待办」与「重新派发」按钮；`task_event_kind_label` 将 `"session_released"` 映射为中文「会话释放」
