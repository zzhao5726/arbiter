# 看板后台自动流转、审查闭环与全应用界面减噪增量规范

## Purpose

打通 `SwarmHub::set_ui_wakeup` 与按 `WorkspaceId` 隔离的后台工作区自动流转闭环，补全开启 `external_code_review` 时 `tasks.md` 勾 `[x]` 拦截入 `Review` 后的自动审查派发断链、区分跨任务推进与同任务打回熔断并加固慢启动终端注入稳定性；同时执行全应用 P0/P1/P2 三层小字、导游词、重复状态胶囊与内部术语/路径泄露清理。

## MODIFIED Requirements

### Requirement: 单入口去重与极简文案零术语泄露规范
看板主界面、侧边栏、顶部导航与所有设置/管理弹窗 MUST 遵守 10 组单入口去重约束与极简文案硬约束（含「外部代码交叉互审」Switch 收口至开发副栏单点，移除顶栏 `[···]` 重复开关；`board/subbar.rs` 参数化目标阶段且顶栏 `[···]` 会话选择器仅在需求页渲染并按需求阶段过滤，方案/开发/BUG/交付页隐藏以避免误报与跨阶段污染；终端区脏锁定红条与排队蓝条解耦并保留红条积压计数）：按钮 2–6 字、标题 ≤6 字无括号流程图、横幅 ≤20 字无导游词，零内部英文枚举、蛇形字段、内部配置路径与过期界面引用泄露，统一 `text_xs()` 字号并收敛全应用 `empty_state_view` 副标题，同时完整保留既有 Spec 红线及单测锁死的告警横幅原文。

#### Scenario: 10 组动作单入口收口与零内部术语暴露
- **WHEN** 巡检全部阶段视图、弹窗、公共顶栏 `[···]` 菜单与交付工作区文案及交互入口
- **THEN** 10 组高频操作（含仅在开发副栏保留的「外部代码交叉互审」开关）各仅保留 1 个归属入口；顶栏 `[···]` 会话选择器在需求页按需求阶段精准过滤，在方案/开发/BUG/交付页隐藏（由各阶段三槽位路由驱动，不污染 `board_dispatch_session` 并严守需求/技术方案阶段硬隔离）；隐藏 `波次/Wave`/顶栏 `v2/r2`/`BranchPr`/`MainDirect`/`DeveloperAmend`/`SpecHub`/`proposal_version=`/`design_revision=`/`model_flag`/`change_id`/`env_probe.json`、`~/.arbiter/tmp-merge-worktrees/`、`~/.arbiter/lsp_servers.toml`、`java.configuration.runtimes` 等内部术语及过期文案（「右侧交付抽屉」「② 方案」），深浅色双主题对比度正常

#### Scenario: 全应用三层减噪落位且不破坏既有核心标识与单测锁死横幅
- **WHEN** 巡检看板四阶段、全应用 32 处 `empty_state_view`、顶栏搜索与 Spotlight、左侧边栏及所有设置与 LSP 弹窗
- **THEN** `req_view.rs` 协同模式单点展示并修正为「交付页」；`design_view.rs` 移除 9 分支长导游卡；`deliver_drawer.rs` 无异常隐藏一致性雷达卡片、去掉干净仓冗余行与未绑定变更三处重复；`tasks_view.rs` 收纳时间轴版本胶囊、去掉「不计入自动开发完成率」与未投递横幅后半段导游词；`bugs_view.rs` 移除「定位依据」与「提报人：」「创建时间：」前缀；`main.rs` 删 Spotlight 底部教学栏与搜索按钮「搜索」二字；`workspace_rail.rs` 去计数灰块、统一 `10px/11px -> text_xs()` 且正式版（`is_test_flavor() == false`）无项目空态卡片仅保留单按钮 `导入项目`（测试版按 `test-flavor-data-import` 规范额外展示次入口）；移除 `render_add_project_modal` 中转弹窗，空态按钮、顶栏 `rail-add-proj` 与系统菜单 `AddRootProject` 统一直接调用 `browse_root_project` 拉起系统原生目录选择器，且 `browse_root_project` 明确区分用户取消（零副作用不报错）与平台选择器报错/通道中断（基于 `std::env::current_exe()` 生成正确引用含空格路径的可复制恢复命令、以常驻通知条保留原始错误原因并提供「复制命令」且明示先正常退出当前实例防 `projects.json` 并发覆写）；`board/mod.rs` 去 Switch 旁「开启/关闭」与重复芯片文本；`empty_state_view` 在紧邻行动按钮或加载态置空副标题且其余 ≤12 字；完整保留侧栏 `@agent_name`、Tooltip 首行、5 主 Tab、托管根目录、卸载真实路径及离线 `Doing` 恢复横幅原文

### Requirement: 方案生成同步后自动挑刺与可配置阻塞回流熔断
方案生成/同步闭合且无漂移时 MUST 后台静默自动挑刺；`auto_critic_replan` 开启且未超有效上限（独立 `auto_critic_replan_max_rounds`，默认 `2` 次 `1..=10` + 工作区覆写，调高后自动恢复）时 MUST 异步增量修订（不重置熔断）。审核与回流 MUST 严守当前 `proposal.md` 与本次变更边界；`flow_dispatch_design_critic` 与 `flow_critic_verdict` MUST 持久化唯一 `PersistedCriticDispatch` 与单调递增 `critic_dispatch_counts_by_agent`，终端有任何历史派发即永久强制显式 `dispatch_id`，并核验 `agent_name`/`bind_gen` 拒收未提交、裸命令、`A→B→A` 与重启重报。

#### Scenario: 挑刺阻塞修订期间准确展示方案修订中、区分旧结论升版语义并消除子页重复状态
- **WHEN** 方案针对阻塞结论正在生成或修订（`plan_generating || replan_in_flight`），或修订完成递增 `design_revision` 后旧结论分别属于 `Block` 与 `Pass`，以及用户在「方案文档 / 涉及仓库」与「挑刺与校验」子页间切换
- **THEN** 修订中态 `CriticStepInput::badge()` 优先返回「方案修订中」（信息色调）并禁用「标为通过」「重新挑刺」，且 `refresh_openspec_snapshot_with_fetch` 先执行 `clear_plan_dispatch` 再执行 `reconcile_design_docs_sha256_on_refresh`（修订进行中受双重守卫不提前升版，正常闭合当帧先升版再进自动挑刺，写盘中止后通过 `aborted_plan_reconcile_guard` 跨帧抑制半成品对账与旧 v1/`v2:` 升级）；修订完成无运行中派发时旧 `Block` 升版显示「已修订 · 待重审」（卡片胶囊 `stale_verdict_pill_label` 显示「历史阻塞 · 方案已修订」）、旧 `Pass` 升版维持「已过期 · 需重审」（卡片胶囊显示「版本已过期」）；版本对齐（`version_aligned == true`）时「最近挑刺结论」卡片不再重复渲染与顶栏同义的通过/阻塞 `status_pill`，挑刺阻塞态仅保留顶栏主 CTA「修订方案」（结论卡片底提示仅在达上限或被手动抑制等异常阻断态展示），且「重新挑刺」仅在已有方案且顶栏主 CTA 非「方案挑刺」时展示；`design_view.rs` 副栏、左栏圆点与详情胶囊色完整适配新状态，不再渲染 9 分支长导游卡（状态统一由顶栏 `status_pill` 与左栏短标承载），进入「挑刺与校验」子页或活跃派发条展示（`dispatch_bar.is_some()`）时隐藏副栏右侧 `design-subbar-critic-status`，`render_critic_detail_pane`（版本对齐时）与 `render_validate_detail_pane` 仅顶栏保留唯一 `status_pill`

#### Scenario: 方案生成或同步闭合后默认后台自动挑刺并跨槽位防阻塞
- **WHEN** `plan_bundle` 或 `incremental_recompute` 闭合且无未处理提案漂移，同 `(proposal_version, design_revision)` 尚未自动派发挑刺且未被手动 `×` 取消，即使需求侧存在并发派发、曾确认/撤销同步或工作区此前已触发 `circuit_broken`
- **THEN** 系统通过 `board_req_dispatch_state` 与 `board_dispatch_state` 隔离并发状态，按 `StageSlot::Critic` 携带 `(expected_spec_root, expected_change_key, expected_key)` 在后台静默派发方案挑刺（不切 Tab 或抢占焦点），`flow_dispatch_design_critic` 与 `flow_mark_auto_critic_dispatched` 锁内复核变更键与版本匹配后写入 `FlowRuntimeOverlay`；`flow_dispatch_design_critic` 对 `actor == "auto"` 豁免 `is_auto_hop`/`MAX_AUTO_HOPS` 限制，`start_scheduler_loop` 在熔断态扫描出队首个 `!m.is_auto_hop` 消息消除队头阻塞，挑刺指令注入方案审核范围红线并仅引导通过 `arbiter-ctl spec critic pass|block` 上报结论

#### Scenario: 挑刺阻塞异步回流修订、失败退避可观测及常驻修订交互
- **WHEN** 全局默认回流次数设为 2 次、工作区 A 独立覆写为 4 次且工作区 B 保持跟随全局，随后发生 `CriticOutcome::Block` 自动回流（含达到旧上限后将上限调高场景）、用户手动点击「修订方案」、异步构包/派发期间工作区改绑或后台转前台、`A→B→A` 切走切回、同终端在失败/取消/已消费后发起第二次重派，或重启后重报已消费/未 `\r` 提交的 `arbiter-ctl spec critic pass|block`
- **THEN** 工作区 A 最多自动回流 4 次且不影响工作区 B（生效 2 次）与代码审查 `max_auto_review_rounds`，调高上限高于已用轮次自动清除 `AutoChainKind::Replan` 退避恢复闭环；`dispatch_critic_block_revision` 注入范围红线并经 `ChangeDispatchToken` 与持久化 `cfg.flow_bind_gen` 双端复核失配中止；`flow_dispatch_design_critic` 单调递增持久化 `cfg.critic_dispatch_counts_by_agent` 并写入 `PersistedCriticDispatch`（仅 `\r` 真实 `Ok(())` 升级 `Committed`，同终端任何失败/取消/消费后重派均永久置 `require_explicit_dispatch_id = true`），`flow_critic_verdict` 核验 `Committed`、`bind_gen`、`agent_name` 与显式 `dispatch_id` 并原子落盘 `Consumed` 彻底拒收未提交态、重派裸命令、`A→B→A` 与重启重报

### Requirement: 外部代码交叉互审解耦开关、专属审查会话后台拉起复用与共享决策去广播
工作区 MUST 提供默认关闭的 `external_code_review` 开关；开启后显式提审或 `tasks.md` 勾 `[x]` 拦截入 `Review` 时 MUST 投递或按 `(ws_id, change_key, task_key)` 入队后台拉起 `code_review:<skey>`（不抢焦点）。审查身份 MUST 贯穿第一/二层队列与延迟 `\r` 提交窗口（`inject_bracketed_paste_cancellable`），延迟 `\r` 前 MUST 可取消并二次复核边界且捕获真实 `io::Result`，仅 `\r` 真正提交成功后置 `review_delivered = true`；出队复核、切变更、关互审、25s 超时、提交取消/报错及跨消息触发熔断 MUST 经统一清理条件回滚，共享决策禁广播。

#### Scenario: 外部交叉互审开关解耦方案挑刺且首个 Review 任务后台静默拉起并复用专属审查会话
- **WHEN** 工作区存在方案自动挑刺终端，分别在 `external_code_review` 关闭（默认）与开启状态下执行并行开发并在开启后连续提交多个任务至 `Review` 态
- **THEN** 开关关闭时并行开发走内置只读自审且不受方案挑刺会话影响；开启后首个 `Review` 任务后台静默拉起 1 个 `code_review:<skey>` 专属审查会话（不抢焦点）并投递审查包，同变更后续任务直接复用该会话

#### Scenario: Review 态未自动投递三端兜底、退出重置、投递失败熔断回滚与共享决策不再广播全员终端
- **WHEN** 任务进入 `Review` 态入第二层 `ws.inboxes` 或进入延迟 `\r` 提交窗口（`Submitting`）、延迟等待期间发生取消/切变更/熔断（对比手动 `!id.is_auto` 与自动 `id.is_auto`）或 `\r` 写入报错、另一消息先触发工作区 `circuit_broken` 而自动审查包仍排队在 `ws.inboxes`、离开 `Review` 态、触发 `hit_escalation == true` 或新增共享决策
- **THEN** 进入 `ws.inboxes` 与延迟 `\r` 等待期间均保持 `review_delivered = false` 并登记 `in_flight_review_deliveries`；`inject_bracketed_paste_cancellable` 在写 `\r` 前复核边界与 `cancel_flag`（其中手动审查 `!id.is_auto` 在 `on_before_submit` 豁免 `ws.circuit_broken`），仅 `\r` 真实 `Ok(())` 且边界匹配后才置 `review_delivered = true` 并写 `"delivered"`/`review_delivered`；延迟期取消或 `\r` 报错绝不发 `\r`（存活终端发 `\x1b\x05\x15\x0b` 清草稿）或置 `review_delivered = true`，立即条件回滚待手动；任意路径触发熔断时调用 `trigger_circuit_break_locked` 统一清理全部终端已排队及延迟提交中的 `is_auto == true` 自动审查包并逐条条件回滚为 `review_pending_undelivered`；离开 `Review` 或变更审查人重置 `review_delivered = false`；共享决策不广播无关终端

#### Scenario: 开启外部交叉互审时直接勾选 tasks.md 拦截入审并自动后台拉起审查会话
- **WHEN** `external_code_review` 开启状态下，开发会话将非人工任务在 `tasks.md` 中直接勾为 `[x]`，同步被 `merge_openspec_tasks_with_revision_ex` 拦截进入 `Review` 并还原 `[ ]`，分别在工作区「已有合规在线 `code_review:<skey>` 会话」与「尚无在线审查会话（或处于后台工作区）」两种状态下触发
- **THEN** 仅在状态新进入 `Review` 时写入 `newly_intercepted` 并调用 `enqueue_or_deliver_intercepted_reviews_locked`（已处 `Review` 态或已在 `in_flight_review_deliveries` 排队时恒幂等不重复入队）；有合规在线审查终端且未熔断时携带 `CodeReviewDeliveryIdentity` 调用 `deliver_or_enqueue_locked`（入 `ws.inboxes` 与 `Submitting` 期间保持 `review_delivered = false`，仅阶段 3 `\r` 返回 `Ok(())` 后由回调唯一置 `review_delivered = true`）；无在线审查终端时按 `(workspace_id, change_key, task_key)` 幂等入队 `PendingCodeReviewRequest`（绑定 `change_key`、`expected_revision` 与 `expected_review_rounds`）并唤醒 `process_pending_code_reviews` 后台静默拉起 `code_review:<skey>`（不抢焦点与活跃工作区）；熔断或失败回滚并记录 `review_pending_undelivered`

#### Scenario: 排队待审查后切换变更、关闭互审、任务升版或离场贯穿三层提交窗口取消与边界隔离
- **WHEN** 审查包位于第一层 `pending_code_reviews` 队列、第二层 PTY `ws.inboxes`（冷启动/忙碌/打字冷却中）或第三层延迟 `\r` 提交窗口（`Submitting`），在 `\r` 实际提交前分别发生「切换至含同名 `task_key` 的另一变更」「关闭 `external_code_review` 开关（对比自动拦截包 vs 手动「派发独立审查」包）」「任务离开 `Review`/升版/轮次变化/终端关闭」
- **THEN** 切换变更时 `cancel_pending_code_reviews_locked` 立即清理第一/二层队列及置位第三层 `cancel_flag` 取消所有 `id.change_key != new_skey` 的自动与手动审查包，绝不拉起新终端也绝不发送 `\r`，严格按原 `id.change_key`、`expected_revision`、`expected_review_rounds` 在 `!task.review_delivered` 前提下条件回滚写 `review_pending_undelivered`；关闭 `external_code_review` 时仅取消第一层全部及第二/三层 `id.is_auto == true` 自动审查包（手动 `id.is_auto == false` 仍正常出队提交）；任务离场/升版/终端关闭立即丢弃旧包绝不误投

### Requirement: 看板全链路状态机持久化隔离、跨工作区巡检与人工任务自愈
`design_sync_in_progress` MUST 为纯内存态（`#[serde(skip)]` + `load_overlay_disk` 复位）；`ArbiterApp` MUST 接通 `SwarmHub::set_ui_wakeup` 至 `schedule_background_refresh`，`SwarmHub` 维护按 `WorkspaceId` 隔离的 `dirty_spec_workspaces` 与每工作区 `spec_seq`；后台工作区通过无 UI 污染的 `advance_background_workspace_flow` 独立完成指纹对账、`tasks.md` 巡检同步、单任务续派、自动挑刺与回流修订，严禁污染单工作区全局快照或抢占焦点。

#### Scenario: 同步态重启自愈、跨工作区巡检、外部互审合并拦截与人工变体自愈
- **WHEN** 应用在 `design_sync_in_progress = true` 期间重启、切工作区（含 `active_workspace_id == None`）或窗口最小化/未点开时后台工作区发生 `tasks.md` 勾 `[x]`/方案落盘/`spec` 变更/写盘中止半成品/旧非 `v2:` 指纹或随后切回原工作区、任务标题含 `[人工/DBA]`/`【手动】` 被 AI 占坑，或仅改动 `test-plan.md`/回写文末 Wiki 链接
- **THEN** 冷启动复位 `design_sync_in_progress = false` 不锁死对账与挑刺；`SwarmHub` 通过 `dirty_spec_workspaces` 与 `ui_wakeup` 唤醒 `schedule_background_refresh`，对后台工作区调用受变更级 `bg_flow_in_flight` 保护的 `advance_background_workspace_flow`（不调用 `refresh_openspec_snapshot` 污染当前活跃工作区全局快照字段，不抢占焦点与 Tab，扫描回调复核 `(ws_id, spec_root, change_key, bind_gen)` 未改绑）并复用 `reconcile_design_docs_sha256_on_refresh` 与共享的 `aborted_plan_reconcile_guard`，保留中止半成品定格（含 `proposal_content_drifted == true` 时定格）及旧非 `v2:` 指纹静默升级不升版守卫，切回工作区时无缝衔接；多变体人工任务拦截 AI 认领并自愈回 `Todo`；改动 `test-plan.md` 或文末 Wiki 不触发 `design_revision` 升版

## ADDED Requirements

### Requirement: 后台自动流转熔断分级与静默终端就绪防丢输入注入
`SwarmHub` MUST 执行三级熔断。`Starting` 态禁因首帧横幅翻 `Busy`，`human_sender` 守就绪门禁。可取消包 MUST 单行落盘；底层 `inject_bracketed_paste*` 及 `deliver_or_enqueue_locked`、`IpcRequest::Send`/`Broadcast`、`flush_pending_cooldown`、`force_deliver_next_queued` 与调度器出队 MUST 统一受 `draft_dirty_needs_manual_check` 硬拦截（锁定时禁写正文、禁发 `\r`、不移除队列消息），保留人工键盘输入与顶部显式确认解锁。

#### Scenario: 连续多任务推进不误熔断、Starting 护栏与出队失败回滚及普通派发顶部一键重发
- **WHEN** 同一工作区跨不同 `task_key` 推进 >6 步、并发任务穿插同任务第 4 次打回、向 `Starting` 态无 Stop-Hook B 终端发消息、在 `Submitting` 等待 `\r` 临界窗收到方向键 `\x1b[A`、用户提交 `\r`、`0x03`/`\x1b`（测试无回显未上屏取消、清草稿成功 vs 残留、以及提交 `\r` `write_all`/`flush` 返回 IO 错误）、**置 `draft_dirty_needs_manual_check = true` 后分别触发看板直发 `deliver_or_enqueue_locked`、`arbiter-ctl send`（`IpcRequest::Send`）、冷却确认按钮 `flush_pending_cooldown`、普通按键与顶部「一键立即发送」**，或 25s 超时/熔断后解锁重发
- **THEN** 跨任务清零全局跳数、第 4 次同任务打回由 `MAX_SAME_TASK_REJECT_HOPS` 熔断；`Starting` 保持等待不因横幅翻 `Busy`；`is_explicit_cancel_input` 放行方向键 `\x1b[A`；无回显不可观测、清草稿残留或 `\r` 报错统一丢弃延迟提交并置 `draft_dirty_needs_manual_check = true`；**锁定期间全部程序化注入底层 `inject_bracketed_paste*` 与上层看板直发、`IpcRequest::Send`、`flush_pending_cooldown`、`force_deliver_next_queued` 及调度器出队均硬拦截（禁写正文、禁发 `\r`、看板直发与 IPC send 安全入队保留、冷却确认与一键重发不弹出任何待发消息）；人工键盘可输入清理草稿但不自动清锁，仅顶部显式确认解锁或重启终端后恢复投递**，且仅阶段 3 `\r` `Ok(())` 后唯一写入 `"delivered"`

### Requirement: 复用同阶段会话按阶段开关前置原生压缩与原生排队投递
`StageRouteSlot` MUST 支持持久化 `pre_compact_on_reuse` 开关，覆盖 `planning`/`critic`/`implement`（自动复用 `code_review:<skey>` 归属 `critic`；默认关闭 `false`）。`ReusePhaseSession` 及自动复用 `code_review:<skey>` 派发时，若对应开关开启、Provider 声明 `compact_cmd`（仅内置 `claude`/`codex`/`agy`；`gemini`/`opencode` 未验证默认不压缩）且终端为 `Idle`，MUST 先单行独立提交 `<cmd>\r` 再走现有 `inject_bracketed_paste` 由 CLI 排队；非 `Idle` 不压缩；写失败或未声明直接发提示词不阻断；压缩结束禁误判任务完成；手动 `/compact` 不变。

#### Scenario: 按阶段开关在空闲复用会话独立提交压缩命令并交由 CLI 排队
- **WHEN** 用户在全局设置或工作区覆写中开启目标阶段（`planning`/`critic`/`implement`）的 `pre_compact_on_reuse` 开关，随后通过 `StageDispatchTarget::ReusePhaseSession` 或 `tasks.md` 勾 `[x]` / 提交审查经 `resolve_code_review_agent_locked` 自动复用处于 `AgentState::Idle` 的同阶段/`code_review:<skey>` 在线会话（分别实测 `claude` 2.1.340、`codex` 0.175.0 与 `agy` 1.5.27 默认 `Queue` 模式及 `queuedMessages=send-immediately` 模式）派发新提示词
- **THEN** 系统按 `compact_cmds_by_provider` 读取声明的 `compact_cmd`（`"/compact"`），由 `try_submit_pre_compact_if_idle` 通过一次独立 PTY 写入发送单行 `"<cmd>\r"`（绝不将压缩命令与业务提示词合并进同一段 bracketed paste），随即紧接着经既有 `inject_bracketed_paste` / `start_cancellable_inject_locked` 路径注入业务提示词，交由 CLI 原生队列承接在压缩回合结束后自动执行；若 `agy` 实测配置为 `queuedMessages=send-immediately` 且第二条消息并入压缩轮，须在文档与验收结论中如实记录并建议关闭对应开关或置 `compact_cmd = ""`

#### Scenario: 非 Idle 跳过压缩、写入失败与未验证 CLI 安全降级及手动输入零干扰
- **WHEN** 在以下边界场景发起派发或交互：(a) 复用会话当前处于 `Busy`、`Starting` 或 `WaitingApproval`（含 `human_sender` 派发与 `codex` 任务进行中禁用 `/compact` 场景）；(b) `try_submit_pre_compact_if_idle` 写入 PTY 失败、Provider 未声明 `compact_cmd` 或显式配置 `compact_cmd = ""`；(c) 使用内置 `gemini`（`/compress`）或 `opencode`（`/compact`）；(d) 用户在下拉框手动选 `ExistingSession`、新建 `SpawnNew`、显式指定 `task.reviewer`/`preferred_reviewer` 或直接在终端网格手动输入 `/compact`
- **THEN** (a) 严格跳过前置压缩命令，完全按现有空闲/等待/入队逻辑投递或排队；(b) 写压缩命令失败仅记警告日志，直接发送业务提示词（不阻断派发、不弹错误提示、不置脏草稿锁）；(c) `gemini` 与 `opencode` 因排队行为未验证，内置默认不设置 `compact_cmd`（不自动发送压缩命令）；(d) 手动选端、新建终端、显式指定审查人及用户在终端内手动输入 `/compact` 的行为均保持原样不受干扰

#### Scenario: 压缩回合结束不误判为任务完成与实机 Stop Hook / 短暂空闲核验
- **WHEN** 发送独立 `<cmd>\r` 后紧接着注入已排队提示词，`claude`/`agy` 在压缩回合结束时触发或不触发 Stop Hook（`IpcRequest::NotifyState { state: AgentState::Idle }`），或无 Stop Hook 的 `codex` 在压缩回合结束与排队提示词启动之间出现极短暂输出静默
- **THEN** 系统绝不将压缩回合结束当成任务完成（`NotifyState(Idle)` 在 `hub.rs` 仅刷新 `AgentState::Idle`、开启 `1s` `stop_idle_grace` 缓冲并置可读 `stop_hook_hint`，从不触发 `Done`/`Review`/自动审查状态流转）；`codex` 静默判闲窗口（15s/30s）远大于回合切换间隙，即便偶发短暂 `Idle` 亦不触发任务完成且实测记录确认切换与调度行为是否可接受；对 `claude`/`agy` 压缩结束时是否发出 Stop Hook 置 `Idle` 及由此引起的入队消息提前出队动作（由 CLI 排队承接）须经实机核验并记录结论

### Requirement: 并行开发收尾统一编译与无外部审查原子逐条勾选
并行开发与分组派发 MUST 禁止同仓并发 Subagent 运行仓库编译，按当前就绪波次由主 Agent 按子仓统一编译 1 次。`spec done` MUST 拒外审、`[人工验收]` 且禁 `Auto` 续派；`spec done`/`spec reopen` 共用两阶段落盘与回滚，补偿失败 MUST 写内存与侧文件 `task_sync_quarantine.json` 跨重启阻断全部直接合并入口（含 `flow_sync_design_from_disk`），隔离期间拦截桌面审批/人工完成且仅经 `spec done`/`spec reopen`（含「重开待办」）双侧恢复后清除。

#### Scenario: 无外部审查模式禁止并发编译、每收汇报即时 spec done 与统一编译失败 reopen 回退
- **WHEN** 工作区未开启 `external_code_review` 并触发一键并行开发，主 Agent 异步并发派发多个实现 Subagent，各 Subagent 相继返回完成汇报（含绑定 `fix_task_key` 的缺陷修复任务）且最终统一编译暴露某任务错误
- **THEN** 派发提示词（含短模式提示）明确禁止同仓并发 Subagent 运行仓库级编译命令；主 Agent 每收到一个 Subagent 汇报即刻单点执行 `arbiter-ctl spec done <task-key> "摘要"`（严禁攒到最后批量勾选或手改 `tasks.md`），即时勾选 `tasks.md` `[x]`、刷新看板并记录关联 Bug 的 `closed_by_direct_done` 直完成闭合；全量汇报汇总后主 Agent 按业务子仓执行一次统一编译（默认跳过测试）；发现错误立即对该任务执行 `arbiter-ctl spec reopen <task-key> "统一编译失败: ..."` 对称两阶段取消勾选回退待办并同步重开直完成闭合的关联 Bug（不影响人工或外审关闭 Bug），修复并重跑统一编译通过后重新调 `spec done`，最后再发起独立只读复审

#### Scenario: 外部审查模式禁止并发编译并按就绪波次统一编译通过后逐项 spec submit 解锁依赖
- **WHEN** 工作区已开启 `external_code_review` 并触发存在任务依赖（如 `A -> B`）的一键并行开发，主 Agent 并发拉起当前就绪波次实现 Subagent
- **THEN** 长短双模式提示词均禁止并发 Subagent 各自执行仓库级编译，并明确按就绪波次循环推进：当前就绪波次编码汇聚后由主 Agent 按受影响业务子仓统一编译一次（默认跳过测试），编译通过后逐项执行 `arbiter-ctl spec submit <task-key> "改动与校验摘要"`（严禁预先手改 `[x]`），待外部 Reviewer `arbiter-ctl spec approve` 置 `Done` 解锁下游依赖任务 `B`（满足 `flow_claim_task` 前置依赖校验）后再进入下一就绪波次，不因等待全量编码而卡死跨波次认领

#### Scenario: arbiter-ctl spec done 与 spec reopen 两方向可信守卫、写失败补偿及跨重启全入口隔离
- **WHEN** 在以下场景调用 `arbiter-ctl spec done <task-key>` 或 `spec reopen <task-key>`：(a) 外审启用时调 `spec done`、任意终端/脚本（含伪造 `ARBITER_AGENT_NAME=human`/空串）对 `[人工验收]` 调 `spec done`，或 `AdvanceMode::Auto` 下对普通 AI 任务调 `spec done`；(b) 两方向触发真实父目录只读故障（阶段 1 `tasks.md`、阶段 2 `flows/`）；(c) 在同一个长驻服务进程内通过写入工作区哨兵 `<ws_dir>/.debug-task-sync-fault` 复现两方向「阶段 2 写失败 + 补偿回滚失败」，同进程依次触发普通 `tasks.md` 刷新、`spec status`、`arbiter-ctl spec sync-design` 以及桌面「通过勾选」「人工标记完成」「拍板通过」，随后删除哨兵并经 `spec done` / `spec reopen`（或「重开待办」）恢复；(d) 在侧文件 `task_sync_quarantine.json` 落盘后重启服务进程，重启后首次触发普通对账与 `spec sync-design`，再删除哨兵并重跑命令
- **THEN** (a) 外审启用拒入、IPC 对 `[人工验收]` 无条件拒绝（仅桌面端走 `flow_manual_complete_task`）、`AdvanceMode::Auto` 不自动续派；(b) 阶段 1 失败双侧零改动，阶段 2 失败时已翻转 `tasks.md` 对称回滚且零脏内存、零 `notify_ui()`；(c) 同一进程内补偿失败后返回复合错误（若连侧文件不可写则追加禁止重启告警）、不提交内存且落盘 `task_sync_quarantine.json`，恢复前 `sync_and_get_flow_tasks_inner`、`spec status` 与 `flow_sync_design_from_disk` 均严格保留原任务、历史与关联 Bug 原状，且桌面 `flow_approve_task`/`flow_manual_complete_task`/`flow_resolve_escalation` 均立即报错指引先用 `spec done`/`spec reopen`（或「重开待办」）恢复（零修改状态）；删除哨兵经 `spec done`/`spec reopen`（或「重开待办」）同进程重跑即幂等收敛、清除内存与侧文件并恢复桌面审批/完成能力；(d) 落盘侧文件后重启服务进程，首次对账与 `spec sync-design` 仍受隔离保护，删哨兵重试后双侧收敛并删除 `task_sync_quarantine.json`

#### Scenario: 分组派发提示词按本次已派发就绪任务统一编译并解锁下游依赖
- **WHEN** 看板执行分组派发（`SwarmHub::flow_dispatch_group`，仅派发 `!is_task_blocked` 的当前就绪任务 `ready_keys`）分别针对开启与关闭 `external_code_review` 的工作区生成派发消息
- **THEN** 提示词均无「整组收尾」措辞且严格限定本次已派发就绪任务（禁止逐项或并发跑仓级编译）：开启外部审查时指导本次已派发就绪任务编码汇聚后按子仓统一编译 1 次、逐项 `arbiter-ctl spec submit <task-key> "摘要"`（禁手改 `[x]`），待 `spec approve` 置 `Done` 解锁组内依赖项后再推进下一就绪波次；关闭外部审查时指导本次就绪任务每完成一项即 `spec done`、本波次统一编译 1 次，失败项调 `spec reopen`（同步重开直完成 Bug）修复后再推进下游依赖
