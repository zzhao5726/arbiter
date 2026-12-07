# 看板人工验收闭环、方案自动挑刺回流、跨会话隔离与指纹治理技术方案

---

## 1. 背景与约束

### 1.1 与既有架构的一致性
对照仓内 `docs/architecture.md` 与 `openspec/config.yaml`（`schema: spec-driven`），本方案严格复用既有分层架构，无跨层违例：
- **`arbiter-plugin`（OpenSpec 解析与指纹单一真相源）**：`openspec.rs` 与 `lib.rs` 统一提供多仓签名并带 `v2:` 前缀的方案修订内容指纹 `compute_design_docs_sha256(&[(String, PathBuf)]) -> Option<String>`、存量旧口径（含 `tasks.md` 且无 `v2:` 前缀）辅助纯函数 `compute_legacy_design_docs_sha256(&[(String, PathBuf)]) -> Option<String>`、规范校验纯内容指纹 `compute_validate_docs_sha256(&Path, &str, &[PathBuf]) -> Option<String>`（规范化路径去重排序，不纳入易分叉仓名标签）、旧基线识别 `is_legacy_design_docs_fingerprint`，同时保持 `compute_change_dir_fingerprint_multi` 专职服务 1.5s 后台目录轮询。
- **`arbiter-swarm`（终端池与 SpecFlow 状态机）**：`flow.rs` 负责任务/缺陷领域模型及纯函数调度判定，补充 `auto_critic_replan` / `external_code_review` 配置、自动挑刺/回流状态追踪、`review_delivered` 状态、`ReviewDeliveryOutcome`、`ValidateSnapshot::docs_sha256`、专属代码审查标签 `code_review:<skey>` 与任务合并守卫 `merge_openspec_tasks_with_revision_ex`（含初审与返工轮拦截、`Review` 态二次轮询幂等与退出重置）；`hub.rs` 维护 `workspaces` 锁、300ms 后台巡检线程与本地 IPC 处理，收紧 `resolve_stage_agent_locked` 为严格同阶段隔离、校验 `flow_update_task_meta`（允许 `Some("")` 清空、原子校验非空写入，凡发生有效 `reviewer` 变更/清空同步重置 `review_delivered = false`）与 `flow_reject_task_with_findings` 合规性、`sanitize_overlay_reviewers_locked` 区分周期清理（`force_clear_when_disabled = false`，在 `external_code_review == false` 时保留已手动投递且合规在线的活跃 `Review` 审查人）与显式关开关（`flow_set_external_code_review(ws_id, false)` 传 `true` 全量清空），清空不合规 `reviewer` 时同步置 `review_delivered = false` 并修复 `reviewer == None && review_delivered == true` 分裂态、`flow_submit_task_with_outcome` 与 `flow_deliver_code_review`（先复核 `Review && !is_manual` 并校验 `task.assignee` 互斥防人工触发绕过自审）先检测熔断阻断（不入滞留脏消息）并按 `deliver_or_enqueue_locked` 真实结果落盘 `review_delivered` 与返回枚举（绝不提前置 `true` 或吞错）、`start_scheduler_loop` 在熔断态通过 `q.iter().any(|m| !ws_state.circuit_broken || !m.is_auto_hop)` 预检并以 `position` + `remove` 扫描出队首个非 `auto_hop` 消息（避免队头滞留 `is_auto_hop == true` 消息阻塞系统挑刺）且使 `actor == "auto"` 豁免跳数限制、收口 `flow_add_decision` 全员终端广播、在 `set_validate_snapshot` 透传 `docs_sha256` 且仅对旧快照（`docs_sha256 == None`）在 `sync-design`/`flow_bump_design_revision` 时翻转 `fingerprint`、提供 `flow_upgrade_design_docs_sha256_baseline` 与 `upgrade_legacy_design_baseline_if_unmodified`（强制在 11 处真实修订/漂移/写 `tasks.md` 函数入口获取 `self.workspaces.lock()` 之前无锁调用）及 `flow_sync_design_from_disk` 存量双分支兼容契约（未改方案文档静默升级不升版、改方案文档正常升版），并在 `close_terminal` 联动释放被删会话名下非人工 `Doing` 任务与 `Review` 离线审查人、在 `flow_mark_parallel_tasks_doing_ex`（保留 `flow_mark_parallel_tasks_doing` 薄包装，透传 `reclaim_keys` 与 `newly_spawned` 修复同名终端复用回收）/ `flow_reopen_task` / `dispatch_task_locked` 回收存量孤儿 `Doing` 及修复离线执行者路由，同时通过轻量待拉起审查队列与 `ArbiterApp` 协同。`SwarmHub` 不反向依赖 `PluginHost`。
- **`arbiter-app`（GPUI 看板视图与状态协调）**：`board/mod.rs`、`board/subbar.rs`、`board/design_view.rs`、`board/req_view.rs`、`board/tasks_view.rs`、`board/deliver_drawer.rs`、`modals.rs` 与 `state.rs` 沿用「`320px` 紧凑左清单 + 右原地详情」与「右侧非阻塞交付抽屉」布局，扩展需求/方案/应用三槽位派发隔离（`board_req_dispatch_state` / `board_dispatch_state` / `board_apply_dispatch_state`，并在 `confirm_mark_design_synced`/`rollback_design_mark_dirty` 直接 `remove(&ws_id)` 防幽灵条目、`clear_board_dispatch_state` 手动 `×` 取消写盘方案阶段时同步清除 `auto_replan_in_flight` 并复位 `design_sync_in_progress = false`）、方案自动挑刺与由 `dispatch_critic_block_revision` 统一收口手动/自动 `auto_replan_in_flight` 守卫的异步回流熔断/内存退避编排、修订中态感知（`CriticStepInput::plan_revising` + `design_view.rs` 5 处硬编码状态分支对齐 + `refresh_openspec_snapshot_with_fetch` 先执行 `clear_plan_dispatch` 再执行 `reconcile_design_docs_sha256_on_refresh` + 旧 `Block` 升版显「已修订 · 待重审」及卡片胶囊「历史阻塞 · 方案已修订」）、跨帧写盘中止半成品对账抑制表 `aborted_plan_reconcile_guard`（`check_dispatch_poll` `L3956-4023`、`ArbiterApp::close_terminal`、`clear_board_dispatch_state` 写入 `(ws_id, skey) -> None` 并无条件调用 `refresh_openspec_snapshot(cx)` 作废旧在途响应，`refresh_openspec_snapshot_with_fetch` 写入 `Some(curr_sha)`，`reconcile_design_docs_sha256_on_refresh` 先判在途写盘早退并紧接着在 `proposal_content_drifted` 之前将 `Some(None)` 定格为 `Some(curr_sha)`，再判 `proposal_content_drifted` 与 `Some(aborted_sha) == curr_sha` 持续跳过半成品直至再次改文档、同步闭合或经含 `resume_paused_planning_dispatch` 在内的全部 4 处写盘入口重新派发）、子页同屏状态重复收敛、关闭会话三槽联动清理与 `state.rs:3915-3929` 全阶段 `agent_exited` 兜底、「开始执行」孤儿 `Doing` 自动回收（含同名终端复用）、非人工 `Doing` 详情「退回待办」与离线告警恢复（统一取代原离线 `stop_hook_hint` 分支并兼容 `task.assignee == None` 孤儿边界）、后台静默终端拉起（含专属代码审查会话 `code_review:<skey>`，错误向调用方透传）、单横幅互斥/单入口去重、两段式变更草稿附件保护、磁盘探索摘要兜底回填，以及 `validate_openspec_action` 写入 `docs_sha256` 并同步更新内存缓存、`is_validate_report_stale` / `should_prefer_validate_snapshot` / `resolve_validate_report_for`（支持同秒差异覆盖与保留 `source` 透出）统一口径陈旧判定。

### 1.2 核心工程约束
1. **数据与协议向后兼容**：不新增 `SwarmTaskStatus` 枚举变体（维持 `Todo / Doing / Review / Done`），不改变存量 CLI 命令参数格式。
2. **零锁反转与锁重入死锁风险**：`terminal.rs` 的 PTY 读线程在持有终端状态锁时严禁反向调用 `SwarmHub` 写 `overlay`；`stop_hook_hint` 自动清除统一由 `hub.rs` 的 300ms 后台巡检线程与 `IpcRequest::NotifyState` 入口顺序持锁完成；`SwarmHub` 入队 `PendingCodeReviewRequest` 后通过 `notify_ui()` 唤醒 `ArbiterApp` 在无 Hub 锁状态下后台静默拉起终端；`upgrade_legacy_design_baseline_if_unmodified` 内部会短锁获取 `self.workspaces.lock()`，因此其全部 11 处调用方必须在函数入口获取 `self.workspaces.lock()` 之前调用，严禁持锁调用导致 `std::sync::Mutex` 自死锁。
3. **不改动已有本地自检项机制**：不合并或移除交付抽屉中的 `FlowCheckKind::Manual` 检查项。
4. **单目录向前兼容**：所有新增持久化字段（`auto_critic_replan` 默认 `true`、`external_code_review` 默认 `false`、`FlowRuntimeOverlay` 自动挑刺/回流追踪字段、`FlowTask.review_delivered` 默认 `false`、`ValidateSnapshot.docs_sha256` 默认 `None`）统一使用 `#[serde(default)]` 兼容存量工作区 JSON；存量无 `v2:` 前缀方案指纹静默升级且不递增 `design_revision` 或清空挑刺结论。
5. **后台静默拉起禁抢焦点**：后台自动拉起终端（自动挑刺、自动回流修订或专属代码审查）严禁调用 `activate_workspace_terminal`、切换 `MainTab::Swarm` 或抢占当前终端焦点；后台失败需通过通知显式提示，且仅在派发成功后写入幂等键与递增轮次。
6. **规范与单测一致**：同步修订既有 `agent-collab-transparency-and-naming` 协议与 `hub.rs` 关联单测，消除旧回退策略与严格同阶段隔离契约之间的冲突；移除 `hub.rs`/`state.rs` 重复指纹实现，保持 `arbiter-plugin::openspec` 为单一真相源。

---

## 2. 目标与非目标

### 2.1 技术目标
1. **顶栏「交付 / 可归档」提示重构**：删除覆盖 `交付 (0)` 文字的 6px 绝对定位绿点；收严可归档就绪判定（要求全部任务含 `[人工验收]` 均 `Done`、无未关闭 Open Bug、`deliver_count == 0` 且有活跃未归档变更）；就绪时切换为 `交付 · 可归档` + 绿色对勾图标及直达 Tab 2「归档收尾」交互。
2. **`[人工验收]` 任务 `Doing` 闭环及 3 处缺陷修复**：补齐 `Doing`（验收中）态「验收通过（支持可选结论）/ 提 Bug / 退回待办」闭环并隐藏无效入口；消除 `manual_complete_risk_reasons` 对自身认领的误告警；修复 `board_dispatch_parallel_apply` / `unblocked_next_todo` 误派人工任务、`flow_manual_complete_task` 续派 `@user` 断链及 `task_event_kind_label` 漏匹配 `"manual_completed"` 的缺陷；保留存量 `Review` 态人工任务兜底入口。
3. **`stop_hook_hint` 降噪与自动清除**：重写在线空闲提示文案 `@<agent> 已空闲，任务仍在进行中`，收敛操作为「查看终端 / 提交审查（次级）/ × 忽略」；统一使用 `is_task_assignee_alive`（排除 `shell` 且清洗 `@` 前缀）判定在线性，当目标 AI 终端离线或已删除时由 §4.9.3 离线 `Doing` 告警恢复横幅统一取代原离线 `stop_hook_hint` 分支；终端恢复 `Busy` 时自动清除该提示并持久化；`mark_stop_hook_hint_locked` 与渲染守卫严格排除 `[人工验收]` 及人类认领任务。
4. **方案自动挑刺与可配置阻塞回流熔断**：方案生成/同步闭合且无未处理提案漂移时默认后台按 `StageSlot::Critic` 自动派发挑刺（不抢焦点）；隔离需求（`board_req_dispatch_state`）/方案（`board_dispatch_state`）/应用（`board_apply_dispatch_state`）三槽位及全部 UI/轮询调用点（`confirm_mark_design_synced`/`rollback_design_mark_dirty` 直接 `remove(&ws_id)` 防幽灵条目且 `has_active_dispatch` 判 `active_phase.is_some()`，`clear_board_dispatch_state` 手动 `×` 取消写盘方案阶段时同步移除 `auto_replan_in_flight` 并复位 `design_sync_in_progress = false`，只读 `amend_explore` 不阻塞自动挑刺/回流，`clear_req_dispatch` 显式保留 `"proposal"` 单工件完成清理分支）；新增默认开启且可持久化的 `auto_critic_replan` 开关，开启时遇到新 `CriticOutcome::Block` 自动携带结论以 `bump_design_revision = false` 异步增量修订（保留 `[x]`，仅 `sync-design` 真实修改后递增一次版本号）并由 `actor == "auto"` 豁免 `is_auto_hop` 熔断及 `start_scheduler_loop` 在熔断态扫描出队首个 `!m.is_auto_hop` 消息以重跑挑刺；按 `(proposal_version, design_revision)` 仅在异步派发真正成功后写入幂等键并复用 `max_auto_review_rounds`（默认 2 轮）熔断，并将 `auto_replan_in_flight` 守卫与全路径释放统一收口到 `dispatch_critic_block_revision` 同时覆盖手动与自动路径，失败（含静默终端解析失败）释放 `auto_replan_in_flight`、显式 `set_notice(true, ...)` 并记录 `auto_chain_retry_backoff` 防重试风暴，手动 `×` 取消同版本不续派；处于 `CriticOutcome::Block` 且版本对齐时顶栏与挑刺页始终提供「修订方案」按钮（补齐 5 分支文案且在 `critic_running || plan_generating || replan_in_flight` 时禁用）；收口 `flow_dispatch_design_critic` 指令仅由 `arbiter-ctl spec critic pass|block` 驱动；方案修订进行中（`plan_generating || replan_in_flight`）挑刺优先显示 **「方案修订中」** 并禁用「标为通过 / 重新挑刺」，`refresh_openspec_snapshot_with_fetch` 先执行 `clear_plan_dispatch` 再执行 `reconcile_design_docs_sha256_on_refresh`（正常闭合当帧先对账升版再进自动挑刺；写盘中止通过 `aborted_plan_reconcile_guard` 跨帧持续抑制半成品自动对账与旧 `v2:` 基线升级——即使处于 `proposal_content_drifted == true` 态如 `incremental_recompute` 中止也先将 `None` 定格为 `Some(curr_sha)` 再判漂移早退，直至磁盘指纹再次变化、同步闭合或经含 `resume_paused_planning_dispatch` 在内的全部 4 处写盘入口重新派发）且 `reconcile` 具备 `change_key`、`plan_dispatch_active` 联合 `design_sync_in_progress` 及 `aborted_plan_reconcile_guard` 多重守卫防提前或中止后穿透升版，修订完成后旧 `Block` 升版显示 **「已修订 · 待重审」**（旧 `Pass` 维持「已过期 · 需重审」），补齐 `design_view.rs` 子栏/左栏/胶囊色/引导正文/「最近挑刺结论」卡片（`stale_verdict_pill_label` 对旧 `Block` 显 **「历史阻塞 · 方案已修订」**）共 5 处分支，并在「挑刺与校验」子页隐藏副栏状态与去除 `render_critic_detail_pane` 下方卡片重复「当前状态：xxx」标题行（`render_validate_detail_pane` 本身无该行）。
5. **方案页与需求页单横幅互斥及防并发重派**：方案页与需求页在存在活跃派发横幅时隐藏各自漂移横幅，确保顶部始终最多显示 1 条横幅；`plan_generating` 补齐 `"incremental_recompute"` 防并发重派。
6. **「需求」页顶栏主按钮按子页动态切换并去重**：「孵化」子页顶栏主按钮切为「新建孵化」并移除左栏列表头重复按钮（保留空态引导）；「提案 / 变更记录」子页顶栏主按钮统一为「更新需求」并移除提案详情页右上角重复的「发起变更」按钮。
7. **修复两段式需求变更两处现网 Bug**：派发「影响探索」成功后立即解除 `active_amend_draft_id` 绑定（并在纯提交时检查正文内联引用）防止误删草稿附件目录；打开空变更弹窗时若内存活跃阶段非 `"amend_explore"`，自动回退读取磁盘对应修订探索摘要 `amend-explore-<change>-rev<rev>-summary.md` 回填。
8. **跨会话严格阶段隔离与外部代码交叉互审治理**：`resolve_stage_agent_locked` 彻底移除厂商与最近输出回退，严格仅匹配同阶段合规在线终端，无合规终端时返回 `None` 绝不劫持自由聊天或异阶段会话；停止向任务盲填或经 `flow_update_task_meta` 写入非合规审查人（且 `flow_update_task_meta` 凡发生有效 `reviewer` 变更/清空同步重置 `review_delivered = false`），周期 `sanitize_overlay_reviewers_locked` 保留默认模式下已手动投递且合规在线的活跃 `Review` 审查人（仅显式关闭 `external_code_review` 开关或离线/非 `Review`/不合规时清空）并在清空时同步置 `review_delivered = false` 且修复 `reviewer == None && review_delivered == true` 分裂态，`flow_reject_task_with_findings` 打回校验 `StageSlot::Implement` 合规性，`[人工验收]` 始终无审查人；新增默认关闭的持久化开关 `external_code_review` 解耦方案挑刺与并行开发；开启后首个 `Review` 任务在后台静默拉起 1 个专属 `code_review:<skey>` 会话（不抢焦点且同变更复用），`flow_submit_task_with_outcome` 与 `flow_deliver_code_review`（补齐对 `task.assignee` 的自审互斥校验）必须先校验熔断（不向 `inboxes` 塞滞留脏消息）并依 `deliver_or_enqueue_locked` 实际结果决定 `review_delivered` 与返回枚举（失败/熔断绝不写 `review_delivered = true` 或误报 `Delivered`），退出 `Review` 态统一重置 `review_delivered = false`；未自动投递时区分后台拉起排队提示与普通待审提示并补充「派发独立审查」按钮与时间线中文标签；收口 `flow_add_decision` 仅落盘 `decisions.md` 并刷时间线，停止向全员终端广播 `[共享决策同步]`。
9. **方案修订指纹单一真相源与规范校验内容指纹分离**：将多仓签名 `compute_design_docs_sha256(&[(String, PathBuf)]) -> Option<String>`（`v2:` 前缀，排除 `tasks.md` / `proposal.md` / `bugs/`）、存量旧口径 `compute_legacy_design_docs_sha256(&[(String, PathBuf)]) -> Option<String>` 与 `compute_validate_docs_sha256(&Path, &str, &[PathBuf]) -> Option<String>`（纯内容 SHA-256，按规范化路径去重排序，排除 `tasks.md` / `bugs/`）收敛至 `arbiter-plugin::openspec` 单一实现；`hub.rs` 通过 `upgrade_legacy_design_baseline_if_unmodified` 在 11 处真实修订/漂移/写 `tasks.md` 函数入口获取 `self.workspaces.lock()` 之前无锁静默升级旧基线，并在 `flow_sync_design_from_disk` 依据旧口径哈希按“未改方案文档静默升级 vs 改方案文档升版”双分支精确兼容存量无 `v2:` 基线；`ValidateSnapshot` 与 `ValidateReportState` 接入 `docs_sha256`，`validate_openspec_action` 同步计算写入 `docs_sha256` 并刷新 `last_validate_docs_sha256` / `last_change_dir_fingerprint` 内存缓存，`sync-design` 仅在旧快照 `docs_sha256 == None` 时翻转 `fingerprint` 且前端经 `is_validate_report_stale` 双向重算、`should_prefer_validate_snapshot`（放宽同秒 `at == m.at` 下 `ok` / `docs_sha256` / `report` / 旧指纹变更覆盖）与 `resolve_validate_report_for`（保留 `source` 透出并结合内存缓存无 IO 判 `stale`）统一冷启动与抽屉口径，仅改 `tasks.md` 或 `mtime` 及执行 `spec validate && spec sync-design` 不再导致修订号空涨或校验结果失真为陈旧，旧指纹与旧快照静默兼容。
10. **会话删除/离线后的任务、审查人与派发状态三层自愈防死锁治理**：① `SwarmHub::close_terminal` 与 `ArbiterApp::close_terminal` 即时释放被删会话名下非人工 `Doing` 任务（回 `Todo` 并记录 `session_released`）、清空 `Review` 任务离线 `reviewer` 并置 `review_delivered = false`（同时 `sanitize_overlay_reviewers_locked` 在审查会话 `AgentState::Exited` 崩溃或关闭 `external_code_review` 清空 `reviewer` 时同步置 `review_delivered = false`）、清理三槽位活跃派发并复位 `design_sync_in_progress = false`，同时 `clear_board_dispatch_state` 手动 `×` 取消写盘方案阶段亦清除 `auto_replan_in_flight` 并复位 `design_sync_in_progress = false`；`state.rs:3915-3929`（覆盖 `Starting/Idle` 直崩至 `Exited` 及终端消失）、`check_dispatch_poll`（`L3956-4023` 全阶段清理）与 `refresh_openspec_snapshot_with_fetch`（`clear_plan_dispatch` 先于 `reconcile`）为全部派发阶段补充 `agent_exited` 兜底清理，4 个写盘中止入口统一写入 `aborted_plan_reconcile_guard`（前 3 处无条件触发 `refresh_openspec_snapshot(cx)` 作废旧在途响应）跨帧抑制半成品误升版与旧 `v2:` 基线误升级（异常退出不误触发自动挑刺）；② `build_parallel_apply_tasks` / `board_dispatch_parallel_apply` / `flow_mark_parallel_tasks_doing_ex` 自动识别回收非人工/非人类存量孤儿 `Doing` 任务纳入「开始执行」并发派发（透传 `reclaim_keys` 与 `newly_spawned` 修复新拉起同名终端复用漏洞），并修复 `flow_reopen_task` 清理离线 `assignee` 与 `dispatch_task_locked` 复用历史 `assignee` 前的在线性校验；③ `tasks_view.rs` 为非人工 `Doing` 详情补齐次级「退回待办」按钮、以统一 `is_task_assignee_alive` 判定的执行会话离线/删除告警恢复横幅（取代原离线 `stop_hook_hint` 分支并兼容 `task.assignee == None` 孤儿边界，支持一键「退回待办 / 重新派发」）及 `"session_released" => "会话释放"` 中文时间线标签。

### 2.2 非目标（Non-Goals）
- 不新增 `SwarmTaskStatus` 枚举状态（维持 `Todo / Doing / Review / Done`）。
- 不合并或移除交付抽屉中的 `FlowCheckKind::Manual` 自检项。
- 不重构看板 4 主 Tab（`需求 | 方案 | 开发 | BUG`）与右侧交付抽屉的整体几何布局。
- 不支持无上限的自动挑刺-修订死循环（受 `max_auto_review_rounds` 上限与手动取消约束）。
- 不限制用户手动显式指定的点对点会话消息发送（`arbiter-ctl send @agent`）。
- 不削弱 `compute_change_dir_fingerprint_multi` 的 1.5s 后台目录轮询敏感度（仍保留 `tasks.md` 与 `mtime_ms` 以保障任务勾选即时同步到 UI）。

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
        UI-->>UI: "在线空闲展示 '@agent 已空闲, 任务仍在进行中' (离线由 §4.9.3 横幅取代)"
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

### 3.4 方案「生成/同步 → 自动挑刺 → 阻塞回流修订」熔断与修订期状态流程

```mermaid
flowchart TD
    P1["plan_bundle 或 incremental_recompute 闭合"] --> P2{"无漂移 且 仅方案槽位空闲 且 同版本未派发且未被抑制或退避?"}
    P2 -- "否" --> P9["维持当前态（需求只读探索不影响此判定）"]
    P2 -- "是" --> P3["后台按 StageSlot::Critic 静默派发 (actor=auto 豁免跳数且调度器熔断态扫描出队首个 !is_auto_hop 消息)"]
    P3 --> P4{"派发是否成功?"}
    P4 -- "失败" --> P4E["不写幂等键 · set_notice 显式报错 · 写 auto_chain_retry_backoff 防 1.5s 风暴"]
    P4 -- "成功" --> P4S["写入 auto_critic_last_key · 挑刺上报 CriticOutcome"]
    P4S -- "Pass (通过)" --> P6["归零 auto_critic_replan_rounds · 闭环完成"]
    P4S -- "Block (阻塞)" --> P7{"auto_critic_replan 开启 且 轮次小于上限 且 未在回流 且 未被抑制或退避?"}
    P7 -- "是" --> P8["dispatch_critic_block_revision 插入 auto_replan_in_flight · 展示「方案修订中」· 禁用「标为通过/重新挑刺」· 刷新对账守卫禁提前升版"]
    P8 --> P8A{"异步派发是否成功?"}
    P8A -- "失败" --> P8E["全路径释放 auto_replan_in_flight · 不写轮次/last_key · set_notice 显式报错 · 写退避"]
    P8A -- "成功" --> P8B["释放 in_flight 并写轮次/last_key · sync-design 真实改动后递增 design_rev + 1 (旧 Block 显「已修订 · 待重审」，旧 Pass 显「已过期 · 需重审」)"]
    P8B --> P2
    P7 -- "否 (关闭/熔断/抑制/退避)" --> P10["停在阻塞态 · 无论何时顶栏/挑刺页常驻可点「修订方案」(仅运行中禁用)"]
```

### 3.5 跨会话严格阶段隔离与专属代码审查会话静默拉起复用时序

```mermaid
sequenceDiagram
    participant Dev as "实施终端 / tasks_view"
    participant Hub as "SwarmHub (hub.rs)"
    participant App as "ArbiterApp (state.rs)"
    participant Rev as "专属审查会话 (code_review:skey)"

    Dev->>Hub: "flow_submit_task_with_outcome (spec submit)"
    Hub->>Hub: "复核清理历史脏 reviewer · 匹配 code_review:skey 在线会话"
    alt "命中本变更专属在线 code_review:skey 会话"
        Hub->>Hub: "先检查熔断阻断并调用 deliver_or_enqueue_locked"
        alt "未熔断且 Ok(true) 立即注入 或 Ok(false) 正常排队"
            Hub->>Rev: "投递/排队审查包 · 成功后再置 reviewer 与 review_delivered = true"
            Hub-->>Dev: "回执：Delivered (已投递给 @rev)"
        else "命中熔断阻断或投递失败 Err"
            Hub->>Hub: "回滚 reviewer = None, review_delivered = false · 写 review_pending_undelivered"
            Hub-->>Dev: "回执：NotAutoDelivered (等待审查（未自动投递）)"
        end
    else "external_code_review == true 且暂无专属会话"
        Hub->>Hub: "置 Status=Review, review_delivered=false, 入队 PendingCodeReviewRequest"
        Hub-->>Dev: "回执：QueuedBackgroundSpawn (等待审查，后台拉起独立审查会话中)"
        Hub->>App: "notify_ui() 唤醒轮询消费"
        App->>App: "failed_spawns 批内短路守卫"
        alt "按 StageSlot::Critic 路由后台静默拉起成功"
            App->>Rev: "创建唯一 code_review:skey 终端 (不切Tab/不抢焦点)"
            App->>Hub: "flow_deliver_code_review (先检熔断与投递成功后再写 review_delivered=true)"
        else "后台拉起或投递/熔断失败"
            App->>Hub: "flow_mark_review_undelivered -> 写 timeline 提示等待审查"
        end
    else "external_code_review == false"
        Hub->>Hub: "置 Status=Review, review_delivered=false, 写 review_pending_undelivered"
        Hub-->>Dev: "三端显示「等待审查（未自动投递）」+ 详情页提供「派发独立审查」"
    end
```

### 3.6 指纹三轨分离流转（轮询 vs 方案修订 vs 规范校验）

```mermaid
flowchart LR
    Disk["多仓 openspec/changes/<key>/ 磁盘目录"] --> Poll["1.5s 后台轮询: compute_change_dir_fingerprint_multi"]
    Disk --> DesHash["方案修订指纹 (v2: SHA-256): compute_design_docs_sha256(&[(String, PathBuf)]) -> Option<String>"]
    Disk --> ValHash["规范校验指纹 (纯内容 SHA-256): compute_validate_docs_sha256(spec_root, change, extra_dirs) -> Option<String>"]

    Poll -- "含 tasks.md 与 mtime_ms" --> Refresh["触发看板 snapshot 异步刷新与任务进度同步"]
    DesHash -- "仅 overall-design/design/specs/test-plan (排除 tasks.md)" --> RevCheck{"返回 None 或旧无v2前缀基线?"}
    RevCheck -- "None" --> KeepBase["保持现有基线与 design_revision 不变"]
    RevCheck -- "旧无v2前缀基线" --> GuardCheck{"被 aborted_guard 或同步守卫拦截?"}
    GuardCheck -- "是" --> KeepBase
    GuardCheck -- "否" --> Upgrade["flow_upgrade_design_docs_sha256_baseline (静默升级不升版)"]
    RevCheck -- "v2 哈希变化 (且未被 aborted_guard 抑制)" --> Bump["递增 design_revision 并驱动新一轮自动挑刺"]
    Disk --> LegacySync["flow_sync_design_from_disk 遇到旧无v2前缀基线"]
    LegacySync -- "legacy_sha == prev (未改方案)" --> Upgrade
    LegacySync -- "legacy_sha != prev (已改方案)" --> Bump
    ValHash -- "规范化路径去重 · 排除 tasks.md / bugs/ 与 mtime_ms" --> StaleCheck{"sync-design 时 snap.docs_sha256.is_some()?"}
    StaleCheck -- "是 (新快照不翻 fingerprint)" --> BiCalc["is_validate_report_stale 双向重算 docs_sha256"]
    StaleCheck -- "否 (docs_sha256 == None 兼容旧快照)" --> LegacyFp["旧快照翻转 fingerprint · 回退旧指纹判定"]
    BiCalc --> Unified["resolve_validate_report_for 统一设计页与交付抽屉口径"]
```

### 3.7 会话关闭/离线三层自愈与孤儿任务回收流程

```mermaid
flowchart TD
    C1["触发 close_terminal / 终端异常退出 / 存量重启孤儿 Doing"] --> C2{"路径分类"}
    C2 -- "用户关闭或删除终端" --> C3["SwarmHub::close_terminal 释放非人工 Doing->Todo + 清空 Review 离线 reviewer 并置 review_delivered=false + 清理 Todo 离线 assignee"]
    C3 --> C4["ArbiterApp::close_terminal 与手动 × 取消写盘方案派发清理对应槽位、auto_replan_in_flight、复位 design_sync_in_progress=false 并写 aborted_plan_reconcile_guard + 触发刷新作废旧响应"]
    C2 -- "终端异常退出未走 close_terminal" --> C5["state.rs:3915-3929 + check_dispatch_poll(无条件刷新) + refresh 先 clear_plan_dispatch 后 reconcile (写入 aborted_plan_reconcile_guard 跨帧抑制半成品升版与旧基线升级)"]
    C2 -- "专属审查崩溃或关闭外部互审" --> C5B["sanitize_overlay_reviewers_locked 清空 reviewer 同步置 review_delivered=false"]
    C2 -- "客户端重启或升版遗留孤儿 Doing" --> C6["点击「开始执行」: build_parallel_apply_tasks + flow_mark_parallel_tasks_doing_ex(透传 reclaim_keys/newly_spawned) 回收孤儿 Doing 纳入派发"]
    C6 --> C7["单任务派发 dispatch_task_locked 校验 assignee 在线性并回退 Implement; flow_reopen_task 清理离线 assignee"]
    C4 --> C8["非人工 Doing 详情页: 头部提供「退回待办」; 会话离线时渲染唯一离线告警恢复横幅 (取代原离线 stop_hook_hint)"]
    C5 --> C8
    C5B --> C8
    C7 --> C8
```

```mermaid
sequenceDiagram
    participant UI as "ArbiterApp (state.rs / tasks_view.rs)"
    participant Hub as "SwarmHub (hub.rs)"
    participant Disk as "FlowRuntimeOverlay (flows/*.json)"

    UI->>Hub: "close_terminal(ws_id, agent_name)"
    Hub->>Disk: "非人工 Doing(assignee==agent) -> Todo(assignee=None, stop_hook_hint=false, event=session_released)"
    Hub->>Disk: "Review(reviewer==agent) -> reviewer=None, review_delivered=false, event=session_released"
    Hub-->>UI: "notify_ui()"
    UI->>UI: "清理匹配 target_agent 的 req/plan/apply 三槽状态与 auto_replan_in_flight"
    alt "命中方案写盘类活跃派发"
        UI->>Hub: "flow_set_design_sync_in_progress(ws_id, false)"
        UI->>UI: "写入 aborted_plan_reconcile_guard((ws_id, skey), None) 并调用 refresh_openspec_snapshot 作废旧响应"
    end
    Note over UI,Hub: "check_dispatch_poll 与手动 × 取消写盘方案派发同样清除 auto_replan_in_flight、复位 design_sync_in_progress=false 并写入 aborted_plan_reconcile_guard + 无条件刷新"
    Note over UI,Hub: "reconcile_design_docs_sha256_on_refresh 捕获 None->Some(curr_sha) 后跨帧持续跳过同指纹半成品，直至再改文档、sync-design 或重新派发"
    Note over UI,Disk: "并发/详情兜底: 「开始执行」透传 reclaim_keys/newly_spawned 回收孤儿 Doing; 详情页离线恢复横幅取代离线 stop_hook_hint"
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
4. **提示条重构与离线恢复分流（`tasks_view.rs`）**：
   - 统一终端在线判定纯函数：`pub(crate) fn is_task_assignee_alive(assignee: Option<&str>, terminals: &[TerminalRuntimeInfo]) -> bool`，先执行 `trim().trim_start_matches('@')` 清洗 assignee，再匹配 `t.is_alive() && t.provider_id != "shell" && t.agent_name == clean_name`（供 `should_show_stop_hook_hint` 与 `should_show_offline_doing_banner` 共用）。
   - 渲染守卫收紧为：`should_show_stop_hook_hint(task, target_alive) -> bool`，即 `target_alive && task.stop_hook_hint && task.status == SwarmTaskStatus::Doing && !is_manual && !task.assignee.as_deref().is_some_and(is_human_actor)`：
     - **在线空闲态（`target_alive == true`）**：展示 `@{assign_name} 已空闲，任务仍在进行中`，操作按钮收敛为 3 个紧凑按钮：
       1. 「查看终端」（`.secondary()`，点击调用 `focus_workspace_terminal`）；
       2. 「提交审查」（`.secondary()`，降为次级按钮避免误触提交半成品）；
       3. 「× 忽略」（`.ghost()`，点击调用 `board_dismiss_stop_hook_hint`）。
     - **离线/已删除态（`!target_alive`）**：由 §4.9.3 的离线 `Doing` 告警恢复横幅统一取代原离线 `stop_hook_hint` 分支（提供一键「退回待办」与「重新派发」），彻底消除双离线横幅重叠与不可达死分支。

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
1. **持久化开关、双槽位隔离与幂等追踪模型（`flow.rs` / `hub.rs` / `state.rs`）**：
   - `WorkspaceFlowConfig` 新增 `#[serde(default = "default_true_bool")] pub auto_critic_replan: bool`（`Default` 为 `true`，兼容存量 `spec_flow.json` 反序列化）。
   - `FlowRuntimeOverlay` 新增 4 个 `#[serde(default)]` 字段：`pub auto_critic_last_key: Option<(u32, u32)>`、`pub auto_replan_last_key: Option<(u32, u32)>`、`pub auto_critic_replan_rounds: u32`、`pub pending_auto_critic_key: Option<(u32, u32)>`（仅 `flow_sync_design_from_disk` 写盘时置位，派发/结论落盘清零；存量旧变更默认 `None` 绝不误触）。
   - `SwarmHub` 新增 `flow_set_auto_critic_replan(&self, workspace_id: Uuid, enabled: bool) -> Result<()>`、`flow_mark_auto_critic_dispatched`、`flow_mark_auto_replan_dispatched` 与 `flow_reset_auto_critic_replan_rounds`（当收到 `CriticOutcome::Pass` 或提案版本号递增时自动归零 `auto_critic_replan_rounds`）。
    - `ArbiterApp` 将原单槽位 `board_dispatch_state` 拆分为三槽位严格隔离：
      - **需求派发槽位 `pub board_req_dispatch_state: HashMap<WorkspaceId, OpenSpecDispatchState>`**（承载 `"amend_explore"`、`"proposal_finalize"`、`"proposal"`）：新增 `active_board_req_dispatch_state(&self)` 与 `clear_board_req_dispatch_state(&mut self, cx)`（清理 `"amend_explore"` 时顺带清除 `amend_explore_session_choices`，**绝不触碰 `board_dispatch_state` 或 `auto_chain_suppressed`**）；
      - **方案派发槽位 `pub board_dispatch_state: HashMap<WorkspaceId, OpenSpecDispatchState>`**（仅承载 `"plan_bundle"`、`"incremental_recompute"`、`"critic"`、`"design"`、`"specs"`、`"tasks"`、`"test-plan"`、`"overall-design"`）：`clear_board_dispatch_state`（`state.rs:13619-13637`）仅对方案槽位生效（移除已迁至 `clear_board_req_dispatch_state` 的 `"amend_explore"` 分支），命中 `"plan_bundle" | "incremental_recompute" | "critic"` 时写入 `auto_chain_suppressed`，且**命中写盘方案阶段（`"plan_bundle" | "incremental_recompute" | "design" | "specs" | "tasks" | "test-plan" | "overall-design"`）时必须同步清除 `self.auto_replan_in_flight.remove(&ws_id)` 并调用 `let _ = self.hub.flow_set_design_sync_in_progress(ws_id, false);`**，防止手动点击横幅 `×` 取消后 `overlay.design_sync_in_progress` 永久滞留 `true` 锁死刷新对账、自动挑刺/回流及 `req_view.rs:1364`/`modals.rs:10446` 的「方案同步中」态；
      - **开发应用槽位 `pub board_apply_dispatch_state: HashMap<WorkspaceId, OpenSpecDispatchState>`**（承载 `"apply"`）。
    - 双槽位拆分必须同步改造的全部调用点：
      - `crates/arbiter-app/src/board/subbar.rs`（`L398-417`、`L476-480`、`L528-532`、`L545-550`）：由 `is_apply: bool` 升级为三态 `DispatchSlotKind { Apply, Req, Plan }`，`sync_seen_busy` 覆盖 `board_req_dispatch_state`，需求派发横幅使用独立元素 ID 且点击 `×` 调用 `clear_board_req_dispatch_state(cx)`（防止需求横幅失效或误清方案槽并误写 `auto_chain_suppressed`）；
      - `crates/arbiter-app/src/board/mod.rs`（`L545-583`）：`finalizing_proposal` 与「需求」Tab 蓝点（`amend_explore` / `proposal_finalize` / `proposal`）改读 `active_board_req_dispatch_state()`；「方案」Tab 蓝点、`critic_running`、`plan_generating` 继续读 `active_board_dispatch_state()`；
      - `crates/arbiter-app/src/modals.rs`（`L9660`）：读取 `amend_explore` 关联 `amend_source_bug_ids` 改读 `app.board_req_dispatch_state.get(&ws_id)`；
      - `crates/arbiter-app/src/state.rs`：后台轮询 `L3891`（`seen_busy`）、`L3941`（`need_snapshot_refresh`）、`L3959-3990`（拆分 `board_dispatch_state` 清理 `"critic"` 与 `board_req_dispatch_state` 清理 `"proposal_finalize"`）；刷新清理 `refresh_openspec_snapshot_with_fetch`（`L13410-13481`）拆分 `clear_plan_dispatch` 与 `clear_req_dispatch`（其中 `clear_req_dispatch` 除处理 `"amend_explore"` 与 `"proposal_finalize"` 外，**必须显式保留 `"proposal"` 单工件完成清理分支** `snap.artifacts.iter().any(|a| a.id == "proposal" && a.status == arbiter_plugin::OpenSpecArtifactStatus::Done)`，防止单点派发 `"proposal"` 在 `board_req_dispatch_state` 中永不自动清理）；**防幽灵条目修复**：`confirm_mark_design_synced`（`state.rs:16976-16991`）与 `rollback_design_mark_dirty`（`state.rs:17045-17060`）原先仅将 `ds.active_phase = None` 而不删除条目（导致 `L13410` `let Some(phase) = ds.active_phase.as_deref()` 永不清理、无横幅 `×` 可清且 `contains_key` 永久锁死闭环），必须统一改为匹配目标 `active_phase` 后调用 `self.board_dispatch_state.remove(&ws_id)`，且 `has_active_dispatch`（`state.rs:13559`）同步收紧为 `app.board_dispatch_state.get(&ws_id).is_some_and(|ds| ds.active_phase.is_some())` 形成纵深防御，确保只读 `amend_explore` 与人工确认同步均永不阻塞自动挑刺/回流；全量重置清理点（`L5315`、`L13771`、`L13836`、`L14393`、`L14794`、`L18829`、`L21271`）均同步移除 `board_req_dispatch_state`；需求读写迁移点（`L14486`、`L14874`、`L16125`、`L16452`、`L21657-21661` 对 `"proposal" | "proposal_finalize" | "amend_explore"` 写入 `board_req_dispatch_state`，以及 `L15816`、`L15843/15848`、`L15860`、`L16056`、`L16216/16380`、`L17175/17180`、`L18916`、`L22168` `collect_bound_amend_bug_ids`）全部改读/删 `board_req_dispatch_state`。
    - `ArbiterApp` 新增内存抑制表 `pub auto_chain_suppressed: HashSet<(WorkspaceId, String)>`、在途回流守卫 `pub auto_replan_in_flight: HashSet<WorkspaceId>` 与内存失败退避表 `pub auto_chain_retry_backoff: HashMap<(WorkspaceId, String, AutoChainKind, (u32, u32)), (u32, i64)>`（`AutoChainKind::{Critic, Replan}`）。
2. **后台静默自动挑刺、异步阻塞自动回流、错误透传与退避防风暴（`state.rs` / `hub.rs`）**：
   - 新增 `resolve_stage_dispatch_terminal_silent(ws_id, slot, custom_phase_tag, cx)`：在 `resolve_stage_dispatch_terminal_inner`（或内部 `resolve_stage_dispatch_terminal_result`）返回 `Result<(String, bool), String>`，扩展 `silent_background: bool` 与 `custom_phase_tag: Option<String>`（无需修改 `SwarmHub::spawn_terminal_with_stage` 签名）；当 `custom_phase_tag.is_some()` 时跳过 `ReusePhase` 与 `stage_dispatch_override`，强制 `SpawnNew` 写入专属标签（杜绝劫持方案挑刺终端），`silent_background == true` 时绝不执行 `activate_workspace_terminal`、`MainTab::Swarm` 切换、`pending_ws_terminal_focus` 或 `open_cli_settings`，**但绝不在 `silent_background == true` 时吞掉 `resolve_stage_dispatch_pure`（`state.rs:19374`）或 `spawn_terminal_with_stage`（`state.rs:19447`）的失败原因**，统一将 `Err(err_msg)` 向上透传给调用方（后台自动挑刺/回流显式调用 `set_notice(true, ...)`，`process_pending_code_reviews` 传入 `flow_mark_review_undelivered`）。
   - `dispatch_openspec_plan_bundle_core` 与 `finish_plan_bundle_dispatch` 同步支持 `silent_background: bool`、`track_replan_in_flight: bool`（由 `dispatch_critic_block_revision` 统一传入 `true` 覆盖手动与自动两条修订路径，普通规划传入 `false`）及 `auto_replan_ctx: Option<((u32, u32), u32)>`（仅自动回流传入 `Some((key, next_rounds))`）：后台自动回流时强制 `bypass_precheck = true`、调用 `resolve_stage_dispatch_terminal_silent` 且绝不切 Tab/抢焦点/弹窗；当 `track_replan_in_flight == true` 时，**无论同步早退（无工作区/变更/目录、`sync_proposal_to_business_repos_for` 失败等）、异步 `background_executor` 失败、`window_handle.update(...)` 返回 `Err`（必须通过 `this.update` 兜底清理）、还是 `finish_plan_bundle_dispatch` 内终端解析或 `dispatch_human_message` 成败，都必须释放 `self.auto_replan_in_flight.remove(&ws_id)`**；自动路径失败时不写持久化 `auto_replan_last_key`/`auto_critic_replan_rounds`、调用 `self.set_notice(true, ...)` 显式报错并写入 `auto_chain_retry_backoff`，仅在 `dispatch_human_message` 返回 `Ok(())` 时调用 `self.hub.flow_mark_auto_replan_dispatched(ws_id, key, next_rounds)`。
   - **统一收口 `auto_replan_in_flight` 防手动/自动竞态并发双发**：`dispatch_critic_block_revision`（`state.rs:19812-19866`）在校验存在版本对齐 `CriticOutcome::Block` 后、**早于**清理 `auto_chain_suppressed` 与归零 `auto_critic_replan_rounds` 之前，立即执行 `if !self.auto_replan_in_flight.insert(ws_id) { return; }` 并 `cx.notify()`（使手动点击「修订方案」在异步准备窗口期内立刻禁用按钮，并阻断 1.5s 轮询触发第二路并发自动回流），始终传入 `bump_design_revision = false` 与 `track_replan_in_flight = true`（版本号仅在规划方完成修改并执行 `sync-design` 发生真实文档改动时递增一次）。手动分支在获得 `in_flight` 守卫后清理 `auto_chain_suppressed`、`auto_chain_retry_backoff` 并归零轮次；自动分支不提前写持久化，交由 `auto_replan_ctx` 在 `finish_plan_bundle_dispatch` 成功投递后落盘。
   - `board_dispatch_design_critic_background` 仅在 `self.hub.flow_dispatch_design_critic(ws_id, "auto", Some(&target_agent))` 返回 `Ok(critic)` 之后才调用 `self.hub.flow_mark_auto_critic_dispatched(ws_id, key)`；前置检查、终端解析或投递任一环节失败时绝不写幂等键，并显式 `set_notice(true, ...)` 与记录 `auto_chain_retry_backoff`。
   - **内存退避防 1.5s 重试风暴**：抽纯函数 `is_auto_chain_retry_blocked(entry: Option<&(u32, i64)>, now: i64) -> bool` 纳入 `should_auto_dispatch_critic` 与 `should_auto_replan_on_critic_block` 门禁：第 1 次失败记录 `(1, now + 30)` 退避 30 秒；第 2 次失败记录 `(2, i64::MAX)` 暂停该版本自动重试并在 `set_notice(true, ...)` 提示用户可手动点击「重新挑刺」或「修订方案」恢复；用户手动触发挑刺/修订、切换 `auto_critic_replan` 开关、保存 CLI 设置或切换工作区/版本时清理对应退避条目（不污染持久化 `overlay` 幂等键与轮次）。
   - `hub.rs` `flow_dispatch_design_critic` 将 `actor_clean == "auto"` 视同人工直接调度一样豁免 `is_auto_hop` / `MAX_AUTO_HOPS` 熔断（`let is_auto_hop = !(is_human || actor_clean == "auto");`），同时改造 `hub.rs:434-474` `start_scheduler_loop`：移除整工作区级 `if ws_state.circuit_broken { continue; }` 短路，改为：
     - `has_msg` 预检：`ws_state.inboxes.get(&term.agent_name).is_some_and(|q| q.iter().any(|m| !ws_state.circuit_broken || !m.is_auto_hop))`；
     - 出队选取：当 `ws_state.circuit_broken == true` 时通过 `q.iter().position(|m| !m.is_auto_hop).and_then(|idx| q.remove(idx))` 扫描出队首个 `!m.is_auto_hop` 消息（非熔断态维持 `q.pop_front()`），彻底消除复用终端队头滞留历史 `is_auto_hop == true` 消息时对 `deliver_or_enqueue_locked`（`hub.rs:1563-1619`）`push_back` 入队的系统挑刺（`is_auto_hop == false`）造成的永久队头阻塞；
     - 触达 `ws_state.auto_hop_count > MAX_AUTO_HOPS` 置 `circuit_broken = true` 写回队头后将 `break` 改为 `continue`，防止同 tick 阻断其他终端的非 `auto_hop` 消息出队。
   - 抽出纯函数 `should_auto_dispatch_critic(...)` 与 `should_auto_replan_on_critic_block(...)` 供状态机与单测共用。
   - 在 `refresh_openspec_snapshot_with_fetch` 异步闭合回调中驱动闭环：
     - **生成/同步 → 自动挑刺**：必须满足事件门禁（`clear_plan_dispatch` 刚闭合 `"plan_bundle" | "incremental_recompute"` 或 `overlay.pending_auto_critic_key == Some((cur_ver, cur_design_rev))`），且非 `design_sync_in_progress`、`has_existing_plan`、`!is_proposal_design_drifted`、`!critic_ok`、未被 `auto_chain_suppressed` 抑制、未被 `auto_chain_retry_backoff` 退避阻塞、方案槽位 `board_dispatch_state` 空闲（`active_phase.is_some()` 为假）、且 `(design_critic_dispatched_version, design_critic_dispatched_design_rev)` 与 `auto_critic_last_key` 均不等于 `(cur_ver, cur_design_rev)`、当前版本无结论时，后台静默派发 `board_dispatch_design_critic_background`。
     - **挑刺阻塞 → 自动回流修订**：当存在版本对齐的 `CriticOutcome::Block`、`cfg.auto_critic_replan == true`、`overlay.auto_critic_replan_rounds < cfg.max_auto_review_rounds.max(1)`、`!auto_replan_in_flight.contains(&ws_id)`、未被 `auto_chain_suppressed` 抑制、未被 `auto_chain_retry_backoff` 退避阻塞且 `overlay.auto_replan_last_key != Some((cur_ver, cur_design_rev))` 时，调用 `dispatch_critic_block_revision(ws_id, true, None, cx)`（由其内部原子插入 `auto_replan_in_flight` 并透传 `track_replan_in_flight = true` 与 `auto_replan_ctx`）后台静默异步增量修订（保留 `[x]`）；修订 `sync-design` 置位 `pending_auto_critic_key` 后自然进入下一轮自动挑刺，直至 `Pass` 或到达上限熔断。
3. **挑刺指令收口与 UI 开关/常驻修订按钮（`hub.rs` / `design_view.rs` / `board/mod.rs`）**：
   - `hub.rs` `flow_dispatch_design_critic` 移除 `planning_term` 探测以及引导私聊规划终端 `arbiter-ctl send` / `spec decision` 的反馈文案，收口为仅要求通过 `arbiter-ctl spec critic pass|block` 上报结论驱动状态机。
   - `design_view.rs` 挑刺详情页新增持久化 `Switch::new("design-auto-critic-replan-switch")`（调用 `toggle_auto_critic_replan`），并展示当前回流轮次 `rounds / max_auto_review_rounds`；**只要当前处于版本对齐的 `CriticOutcome::Block`**（无论 `auto_critic_replan` 开启、关闭、达上限熔断还是被取消），`board/mod.rs:718-749` 方案页顶栏主 CTA 放开为 `if is_cur_block` 展示 **「修订方案」**，且 `design_view.rs:1347-1396`（向 `render_critic_detail_pane` 传入 `plan_generating: bool` 与 `replan_in_flight: bool`）始终展示「修订方案」按钮；`board/mod.rs:734/744`（「修订方案」与「方案挑刺」）及 `design_view.rs:1384`（`design-critic-revise-plan` 与 `design-critic-rerun`）统一纳入 `let replan_in_flight = app.auto_replan_in_flight.contains(&ws_id);` 禁用守卫（`board/mod.rs` 为 `.disabled(!has_active_change || critic_running || plan_generating || replan_in_flight)`，`design_view.rs` 为 `.disabled(!has_active_change || critic_in.running || plan_generating || replan_in_flight)`），消除异步准备窗口内的重复点击竞态，提示文案按 5 分支精准覆盖：
     1. `critic_in.running || plan_generating || replan_in_flight`：「方案侧正在执行派发，完成后可查看最新结论或继续修订」；
     2. `overlay.auto_critic_replan_rounds >= max_rounds`：`已达自动回流上限（{rounds}/{max_rounds}），请人工裁决或点击「修订方案」继续增量修订`；
     3. `auto_suppressed`：「当前版本已手动取消自动闭环，可点击「修订方案」携带最新阻塞结论增量修订」；
     4. `!cfg.auto_critic_replan`：「自动回流修订已关闭，可点击「修订方案」携带最新阻塞结论增量修订」；
     5. 其余（自动回流已开启且未熔断、当前无运行中派发）：`自动回流修订已开启（已用 {rounds}/{max_rounds} 轮）；若未自动拉起或需立即处理，可点击「修订方案」携带最新阻塞结论增量修订`。
4. **挑刺阻塞修订期状态口径、刷新升版守卫与「挑刺与校验」子页状态去重（v5 · `design_view.rs` / `state.rs`）**：
   - **`CriticStepInput` 修订中态、旧 `Block` 升版语义区分与 5 处硬编码映射补齐（`design_view.rs`）**：
     - `CriticStepInput` 新增 `pub plan_revising: bool`，由 `render_design_view` 计算 `let plan_revising = plan_generating || app.auto_replan_in_flight.contains(&ws_id);` 传入（`plan_generating` 与 `board/mod.rs` 一致，包含 `"plan_bundle" | "incremental_recompute" | "design" | "specs" | "tasks" | "test-plan" | "overall-design"`）；
     - `CriticStepInput::badge()` 按严格优先级收敛为：
       1. `self.running` → `None`（界面展示「挑刺中」，`tokens.info`）；
       2. `self.plan_revising` → `Some("方案修订中")`（`tokens.info`，说明“方案正在针对阻塞结论生成或增量修订中，完成后将自动或手动重新发起挑刺审查。”）；
       3. `self.skip_marked` → `Some("已跳过")`；
       4. `self.verdict_block_aligned()` → `Some("挑刺阻塞")`；
       5. `self.verdict_ok()` → `Some("已通过")`；
       6. `self.dispatched_aligned()` → `Some("已挑刺·待确认")`；
       7. `self.verdict.is_some_and(|(_, v)| (v, self.verdict_design_rev) != (self.cur_ver, self.cur_design_rev))` → 区分历史结论类型：`CriticOutcome::Block` 返回 `Some("已修订 · 待重审")`（`tokens.warning`，说明“上版挑刺阻塞后方案已完成修订，请等待自动重新挑刺或点击右上角「重新挑刺」复核。”），`CriticOutcome::Pass` 返回 `Some("已过期 · 需重审")`（`tokens.warning`）；
       8. 其余 → `Some("未审查")`；
     - 同步补齐 `design_view.rs` 全部 5 处状态渲染映射分支，防止落入默认分支：
       1. `design_view.rs:290-298`（文档/子仓子栏 `status_label, status_color`）：补齐 `Some("方案修订中") => ("方案修订中", tokens.info.fg)` 与 `Some("已修订 · 待重审") => ("已修订 · 待重审", tokens.warning.fg)`；
       2. `design_view.rs:966-972`（左栏「审查与校验」列表 `critic_dot`）：补齐 `None | Some("方案修订中") => tokens.info.fg` 与 `Some("已挑刺·待确认" | "已修订 · 待重审" | "已过期 · 需重审") => tokens.warning.fg`；
       3. `design_view.rs:1077-1083`（右侧详情顶栏 `badge_tone`）：显式匹配 `None | Some("方案修订中") => &tokens.info` 与 `Some("已挑刺·待确认" | "已修订 · 待重审" | "已过期 · 需重审") => &tokens.warning`；
       4. `design_view.rs:1151-1159`（右侧详情引导正文 `status_desc`）：补齐 `Some("方案修订中")` 与 `Some("已修订 · 待重审")` 专属引导文案；
       5. `design_view.rs:1305-1310`（「最近挑刺结论」卡片 `!version_aligned` 胶囊）：抽纯函数 `stale_verdict_pill_label(outcome: CriticOutcome) -> &'static str`，`CriticOutcome::Block => "历史阻塞 · 方案已修订"`、`CriticOutcome::Pass => "版本已过期"`（均配 `&tokens.warning`），彻底消除旧 `Block` 卡片仍显「版本已过期」的语义误导；
     - `render_critic_detail_pane` 中右上角 **「标为通过」** 禁用条件扩展为 `!has_active_change || critic_in.verdict_ok() || critic_in.plan_revising`，**「重新挑刺」** 禁用条件扩展为 `!has_active_change || critic_in.running || critic_in.plan_revising`；同步更新 `design_view.rs` `tests::critic_badge_priority_and_done` 中历史 `Block` 版本失配断言为 `Some("已修订 · 待重审")`，并补充 `plan_revising`、`stale_verdict_pill_label` 与历史 `Pass`/`Block` 升版区分单测。
   - **刷新对账方案派发活跃态防提前升版守卫、跨帧中止抑制与执行顺序矫正（`state.rs`）**：
     - **矫正 `refresh_openspec_snapshot_with_fetch` 执行顺序（`state.rs:13399` vs `L13410-13481`）**：必须将 `clear_plan_dispatch`（与 `clear_req_dispatch`）**提前至 `reconcile_design_docs_sha256_on_refresh` 之前**，并接入跨帧半成品抑制表 `pub aborted_plan_reconcile_guard: HashMap<(WorkspaceId, String), Option<String>>`（彻底封堵中止后同帧及后续 1.5s 轮询穿透升版或误升级旧 `v2:` 基线）：
       1. 先读取 `overlay_before_reconcile = app.hub.flow_get_overlay(ws_id)`、`terms = app.hub.workspace_terminals(ws_id)` 与 `now = now_unix_i64()`；
       2. 执行 `clear_plan_dispatch` 与 `clear_req_dispatch`，区分**正常闭合**（写盘类阶段因 `!overlay_before_reconcile.design_sync_in_progress` 且产物就绪闭合，按 `"plan_bundle" | "incremental_recompute"` 置位 `just_closed_plan_dispatch`）与 **`agent_exited` 异常退出**（未满足正常闭合但 `agent_exited == true`：移除 `board_dispatch_state`、移除 `auto_replan_in_flight`、调用 `let _ = app.hub.flow_set_design_sync_in_progress(ws_id, false);`、保持 `just_closed_plan_dispatch = false`，并直接写入 `app.aborted_plan_reconcile_guard.insert((ws_id, change_key.clone()), design_sha_opt.clone())`）；
       3. 再计算 `let plan_dispatch_active = app.auto_replan_in_flight.contains(&ws_id) || matches!(app.board_dispatch_state.get(&ws_id).and_then(|d| d.active_phase.as_deref()), Some("plan_bundle" | "incremental_recompute" | "design" | "specs" | "tasks" | "test-plan" | "overall-design"));`；
       4. 调用 `reconcile_design_docs_sha256_on_refresh(&app.hub, ws_id, &change_key, design_sha_opt.as_deref(), plan_dispatch_active, &mut app.last_design_docs_sha256, &mut app.aborted_plan_reconcile_guard)`——无论是本帧刚中止还是此前由 `check_dispatch_poll` / `close_terminal` / `clear_board_dispatch_state` 中止，只要磁盘指纹仍停留在被中止的半成品状态，一律在后续所有刷新帧持续跳过对账与旧 `v2:` 基线升级；
       5. 对账完成后重新读取最新 `overlay = app.hub.flow_get_overlay(ws_id)` 再执行 `sync_and_get_flow_tasks`、`validate_snapshot` 同步与后续 `should_auto_dispatch_critic` / `should_auto_replan_on_critic_block`，确保未走 `sync-design` 正常闭合时当帧先完成升版（或将旧 `Block` 升版标为待重审）再以新 `design_revision` 派发自动挑刺，杜绝拿旧 `design_revision` 派发挑刺后下一帧（1.5s 后）补升版本号瞬间把在途挑刺标废。
     - `reconcile_design_docs_sha256_on_refresh` 完整签名确定为 `fn reconcile_design_docs_sha256_on_refresh(hub: &SwarmHub, ws_id: WorkspaceId, change_key: &str, disk_sha: Option<&str>, plan_dispatch_active: bool, last_seen_sha: &mut HashMap<WorkspaceId, Option<String>>, aborted_guard: &mut HashMap<(WorkspaceId, String), Option<String>>) -> bool`（移除原未使用的 `validate_reports` 参数，显式透传 `change_key: &str`、`plan_dispatch_active: bool` 与 `aborted_guard`）；
     - 函数体按严格 **8 步**顺序执行（将 `None` 定格提前到 `proposal_content_drifted` 之前，彻底解决 `incremental_recompute` 在 `proposal_content_drifted == true` 态中止后 `Some(None)` 永不定格、后续用户改方案并点击「恢复基线快照」`confirm_restore_proposal_baseline_snapshot` 清除漂移时误把合法编辑当半成品吞掉的问题）：
       1. `disk_sha` 为 `None` 或 `overlay.design_docs_sha256` 为 `None` → 更新 `last_seen_sha` 返回 `false`；
       2. `baseline_sha == curr_sha` → 清理 `aborted_guard.remove(&(ws_id, change_key.to_string()))`，更新 `last_seen_sha` 返回 `false`；
       3. **仅在途写盘早退守卫**：`overlay.design_sync_in_progress || plan_dispatch_active` → 更新 `last_seen_sha` 返回 `false`；
       4. **中止半成品指纹定格（即使 `overlay.proposal_content_drifted == true` 也必须立即定格）**：若 `aborted_guard.get(&(ws_id, change_key.to_string())) == Some(&None)` → 就地定格为 `Some(curr_sha.to_string())`，更新 `last_seen_sha` 并返回 `false`；
       5. **提案漂移早退守卫**：若 `overlay.proposal_content_drifted` → 更新 `last_seen_sha` 返回 `false`；
       6. **已定格半成品跨帧抑制检查（严格排在旧 `v2:` 基线静默升级与升版之前）**：若 `aborted_guard.get(&(ws_id, change_key.to_string())) == Some(&Some(aborted_sha))`：`aborted_sha == curr_sha` 时更新 `last_seen_sha` 并持续跳过返回 `false`；若 `aborted_sha != curr_sha`（用户或新会话再次改了方案文档）则移除 `aborted_guard` 条目继续向下执行；
       7. `is_legacy_design_docs_fingerprint(baseline_sha)` → 调用 `hub.flow_upgrade_design_docs_sha256_baseline(...)` 静默升级不升版；
       8. 否则调用 `hub.flow_bump_design_revision(ws_id, Some(curr_sha))` 升版。
   - **「挑刺与校验」子页同屏状态重复展示收敛（`design_view.rs`）**：
     - 二级子导航栏右侧 `design-subbar-critic-status` 仅在 `cur_subtab != DesignSubTab::Critic` 时传入 `render_board_subbar` 的 `right_slot`，进入「挑刺与校验」子页后传 `None` 隐藏，消除与下方双栏的重影；
     - 新增辅助纯函数 `critic_list_short_label(badge: Option<&str>) -> &'static str`，在左侧「审查与校验」列表中展示紧凑短状态词（`None => "挑刺中"`、`"方案修订中" => "修订中"`、`"已通过" => "已通过"`、`"已跳过" => "已跳过"`、`"挑刺阻塞" => "阻塞"`、`"已挑刺·待确认" => "待确认"`、`"已修订 · 待重审" => "待重审"`、`"已过期 · 需重审" => "已过期"`、`_ => "未审查"`）；
     - 右侧 `render_critic_detail_pane` 仅在顶栏保留唯一 `status_pill`，移除下方引导卡片内重复的 `当前状态：{badge_text}` 标题行（`design_view.rs:1170-1176`），仅保留 `status_desc` 操作说明与引导正文；`render_validate_detail_pane`（`design_view.rs:1469-1620`）本身已仅顶栏保留唯一 `status_pill`、正文区无重复「当前状态：xxx」标题行，保持现有结构不变。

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
3. **停止盲填非合规审查人、历史脏值清理、合并/元信息/打回防线与 `[人工验收]` 保护**：
   - 扩展 `sanitize_overlay_reviewers_locked(terminals: &[Arc<ManagedTerminal>], external_code_review: bool, force_clear_when_disabled: bool, change_key: &str, overlay: &mut FlowRuntimeOverlay) -> bool`：在 `sync_and_get_flow_tasks`（`hub.rs:4513`）与 `flow_sync_design_from_disk`（`hub.rs:6655`）传入 `force_clear_when_disabled = false`，在 `flow_set_external_code_review(ws_id, false)`（`hub.rs:7375`）传入 `force_clear_when_disabled = true`。保留条件收敛为：
     `let keep = !is_manual_acceptance_task(t) && Self::is_compliant_code_review_terminal(terminals, rev, change_key, t.assignee.as_deref()) && (external_code_review || (!force_clear_when_disabled && t.status == SwarmTaskStatus::Review && t.review_delivered));`
     即：默认关闭 `external_code_review == false` 时，周期轮询仍保留通过「派发独立审查」手动投递且合规在线的活跃 `Review` 审查人（彻底消除 1.5s 后被清空退回「等待审查（未自动投递）」导致的重复派发），仅在显式关闭开关（`force_clear_when_disabled == true`）、审查会话离线/崩溃 `AgentState::Exited`、非 `Review` 态或未投递/不合规时才清空 `t.reviewer = None`；**清空 `t.reviewer = None` 时必须同步置 `t.review_delivered = false`，并追加不变量修复 `if t.reviewer.is_none() && t.review_delivered { t.review_delivered = false; changed = true; }`**，彻底杜绝 `Review + reviewer=None + review_delivered=true` 非法分裂态导致 `tasks_view.rs:1407` 永久隐藏未投递告警条。
   - **元信息修改与下拉过滤对齐**：`flow_update_task_meta`（`hub.rs:4775`）在更新前记录 `let prev_reviewer = task.reviewer.clone();`：当传入 `reviewer: Some(raw)` 且清洗后为空（即 `Some("")`）时，**允许**清空 `task.reviewer = None`（不受 `external_code_review` 或人工任务限制，兼容详情页「无独立审查」菜单项）；当清洗后的 `clean_rev` 非空时，必须在写盘前原子校验 4 条规则（任一失败直接返回 `Err` 且不产生部分字段修改）：① `cfg.external_code_review == true`；② `!is_manual_acceptance_task(task)`；③ 不与生效的 `assignee` 相同（防执行者自审）；④ 满足 `is_compliant_code_review_terminal(&ws.terminals, &clean_rev, &skey, effective_assignee)`；若仅更新 `assignee` 且与既有 `task.reviewer` 冲突，则自动置 `task.reviewer = None`。**凡发生有效 `reviewer` 变更或清空（`task.reviewer != prev_reviewer`，含切换合规审查人 `@rev1 -> @rev2`、传 `Some("")` 清空或因 `assignee` 冲突自动清空），必须同步置 `task.review_delivered = false`**，防止未收到审查包的新审查人沿用旧 `review_delivered = true` 隐藏未投递告警。`tasks_view.rs` 审查人下拉框仅在 `external_code_review` 开启且非 `[人工验收]` 任务时开放，并仅列出符合 `is_code_review_phase_tag(..., skey)` 的在线会话，不再展示全量 `ai_names`。
   - **`merge_openspec_tasks_with_revision` 合约对齐（与 `proposal.md` L162 统一）**：`sync_and_get_flow_tasks` 与 `flow_sync_design_from_disk` 统一依据 `cfg.external_code_review` 通过 `resolve_code_review_agent_locked` 计算 `default_rev`（未开启时传 `None`）；`merge_openspec_tasks_with_revision`（`flow.rs`）与新增 `merge_openspec_tasks_with_revision_ex(...) -> (bool, Vec<String>)` 严格遵循「仅当存在合规独立审查人时才拦截 `[x]` 进 `Review`」：`[人工验收]` 任务始终 `reviewer = None` 且勾选直达 `Done`；非人工任务在 `md.done && prev.status != SwarmTaskStatus::Done` 时按三分支处理：
     1. `has_independent_rev && prev.status == SwarmTaskStatus::Review`：保持 `SwarmTaskStatus::Review`（不穿透落入 `Done`、不重复追加 `md_checked_pending_review` 事件，仅当 `prev.reviewer.is_none()` 时回填 `effective_rev`），确保连续两次或多次轮询合并完全幂等；
     2. `else if has_independent_rev`（移除 `&& prev.review_rounds == 0`，使首次 `review_rounds == 0` 与被打回 `Doing` 还原 `[ ]` 后的返工轮 `review_rounds >= 1` 直接勾选 `[x]` 均受独立审查拦截；正常 `flow_approve_task` 与 `flow_manual_complete_task` 先将 `task.status` 置为 `Done` 再写 `[x]`，不进入 `prev.status != Done` 分支，不会误拦）：拦截转入 `Review`（置 `reviewer = effective_rev.map(str::to_string)`、`review_delivered = false`、追加任务历史事件 `md_checked_pending_review`，并将 `key` 收集到返回的新拦截列表）；
     3. `else`（开关关闭、无合规在线独立审查会话或存在自审冲突）：置 `SwarmTaskStatus::Done` 且重置 `prev.review_delivered = false`（同时在 `!md.done && prev.status == SwarmTaskStatus::Done` 转 `Todo` 分支重置 `prev.review_delivered = false`）；
     同步修复 `flow.rs:1045-1055` 默认审查人回填，仅在 `!is_manual_acceptance_task(&task) && task.reviewer.is_none() && task.assignee.as_deref() != Some(rev)` 时填入 `default_reviewer`。`hub.rs` 的 `sync_and_get_flow_tasks`（`hub.rs:4523`）与 `flow_sync_design_from_disk`（`hub.rs:6657`）在 `merge_openspec_tasks_with_revision_ex` 返回非空新拦截列表时：持锁期收集对应 `(key, title)`、追加 `TimelineEvent { kind: "md_checked_pending_review", ... }` 并落盘 overlay；**释放 `workspaces` 锁后**调用 `resolve_workspace_tasks_paths` 与 `update_workspace_task_done_state(&tasks_paths, &key, &title, false)` 将 `tasks.md` 中被拦截的任务同步还原为 `[ ]`（与 `flow_reject_task_with_findings` 一致，防止 1.5s 轮询反复读到 `[x]`）。
   - `flow_add_task`、`dispatch_task_locked`、`flow_submit_task` 与 **`flow_reject_task_with_findings`**：`flow_add_task`/`dispatch_task_locked`/`flow_submit_task` 对 `[人工验收]` 任务强制无审查人且严禁投递或入队，普通任务投递前复核历史 `reviewer` 并在不合规时清理为 `None`；`flow_reject_task_with_findings`（`hub.rs`）回退至 `task.assignee` 前新增 `StageSlot::Implement` 在线合规性校验，禁止向自由聊天或异阶段会话注入返工消息。
4. **解耦方案挑刺与并行开发交叉互审开关**：
   - `WorkspaceFlowConfig` 新增 `#[serde(default)] pub external_code_review: bool`（默认 `false`，兼容存量配置）；`SwarmHub` 新增 `flow_set_external_code_review(&self, workspace_id: Uuid, enabled: bool) -> Result<()>`。
   - `state.rs` `board_dispatch_parallel_apply` 移除基于在线 `StageSlot::Critic` 终端推断 `has_rev` 的逻辑，改为直接使用 `flow_cfg.external_code_review`。
   - 在 `board/mod.rs` 顶栏 `···` 配置 Popover 与 `board/tasks_view.rs` `render_tasks_subbar` 右侧执行入口区同时暴露 **「外部代码交叉互审」** `Switch`（均调用 `toggle_external_code_review`）。
5. **专属代码审查会话后台静默自动拉起、退出重置、同变更复用与 `Review` 态三端兜底**：
   - `FlowTask` 新增 `#[serde(default)] pub review_delivered: bool`；`SwarmHub` 维护 `PendingCodeReviewRequest { workspace_id, change_key, task_key, actor, review_msg }` 队列与 `take_pending_code_reviews()`、`flow_deliver_code_review`、`flow_mark_review_undelivered`。
   - **退出 `Review` 态及变更审查人时统一重置 `review_delivered`（全部 9 条退出路径 + `flow_update_task_meta`）**：任务离开 `Review` 态的全部 9 个流转出口统一将 `task.review_delivered = false`，且 `flow_update_task_meta` 凡发生有效 `reviewer` 变更/清空（`task.reviewer != prev_reviewer`）同步重置 `task.review_delivered = false`，避免二次提审或切换新审查人复用旧投递标记：① `flow_approve_task`（`Review -> Done`）；② `flow_reject_task_with_findings`（**仅在 `!hit_escalation` 即 `Review -> Doing` 时置 `false`；当 `hit_escalation == true` 时任务仍停留在 `Review` 态且 `escalated = true`，必须保留原有 `review_delivered` 不清零**）；③ `flow_resolve_escalation`（`approve == false` 即 `Review -> Doing`；`approve == true` 委托 `flow_approve_task`）；④ `flow_reopen_task`（`Review -> Todo`）；⑤ `flow_manual_complete_task`（`Review -> Done`）；⑥ `flow_claim_task`（`Review -> Doing`）；⑦ `flow_hot_swap_task`（`Review -> Doing`，`hub.rs:7191`）；⑧ `dispatch_task_locked`（`Review -> Doing`，`hub.rs:4998`）；⑨ `merge_openspec_tasks_with_revision` / `merge_openspec_tasks_with_revision_ex`（`Review -> Done` 与 `Done -> Todo`，`flow.rs:1009/1015`）。
   - **真实投递结果契约（禁止提前置位 `review_delivered = true` 或吞掉失败/熔断）**：
     - 开启 `external_code_review` 且 `flow_submit_task_with_outcome` 进入 `Review` 态时：
       1. 若命中在线 `code_review:<skey>` 终端（`effective_rev == Some(rev)`）：先计算 `is_human = is_human_actor(&actor_clean)`（`is_human` 重置 `ws.auto_hop_count = 0; ws.circuit_broken = false;`）与 `is_auto_hop = !is_human`；**先检测熔断阻断** `let blocked_by_circuit = is_auto_hop && (ws.circuit_broken || ws.auto_hop_count >= MAX_AUTO_HOPS);`（若命中则置 `ws.circuit_broken = true` 且不往 `ws.inboxes` 塞滞留脏消息），未熔断才调用 `Self::deliver_or_enqueue_locked(..., is_auto_hop)`：
          - 仅当返回 `Ok(true)`（立即注入）或 `Ok(false)`（非熔断正常排队：终端正忙或人类打字冷却中，已入 `ws.inboxes` 等待调度器出队）时，才将 `task.reviewer = Some(rev)` 与 `task.review_delivered = true` 落盘并返回 `ReviewDeliveryOutcome::Delivered`；
          - 若命中熔断阻断或 `deliver_or_enqueue_locked` 返回 `Err(e)`（如终端刚退出或 PTY 写入失败），必须回滚/保持 `task.reviewer = None`、`task.review_delivered = false`，追加 `review_pending_undelivered` 任务历史事件与 `TimelineEvent`（包含失败/熔断原因）并落盘，返回 `ReviewDeliveryOutcome::NotAutoDelivered`（绝不写 `review_delivered = true` 或误报 `Delivered`）；
       2. 若暂无在线专属审查终端（`effective_rev == None && !is_manual && cfg.external_code_review`）：写 `reviewer = None`、`review_delivered = false`、落盘并入队 `PendingCodeReviewRequest`、触发 `notify_ui()`，返回 `ReviewDeliveryOutcome::QueuedBackgroundSpawn`；
       3. 其余（开关关闭或 `[人工验收]`）：写 `reviewer = None`、`review_delivered = false`（非人工追加 `review_pending_undelivered` 事件与时间线）并落盘，返回 `ReviewDeliveryOutcome::NotAutoDelivered`。
     - **`flow_deliver_code_review`（`hub.rs:5423-5492`）**：必须先只读加载 `overlay` 查找目标任务并复核 `task.status == SwarmTaskStatus::Review && !is_manual_acceptance_task(task)`（不存在或不满足直接返回 `Ok(false)`），取得 `task_assignee = task.assignee.as_deref()`；随后以 `task_assignee` 作为 `exclude` 参数调用 `is_compliant_code_review_terminal(&ws.terminals, &target_clean, &skey, task_assignee)`（且当 `!is_human_actor(&actor_clean)` 时额外校验 `target_clean != actor_clean`，否则 `bail!`），彻底防止人工点击「派发独立审查」传入 `actor = "user"` 时绕过对 `task.assignee` 的自审互斥校验；**严禁在 `deliver_or_enqueue_locked` 之前提前写 `task.reviewer`/`task.review_delivered = true` 或落盘**；先处理 `is_human` 重置熔断与 `is_auto_hop = !is_human`，若命中 `is_auto_hop && (ws.circuit_broken || ws.auto_hop_count >= MAX_AUTO_HOPS)` 则置 `ws.circuit_broken = true`、不修改任务且不入 `ws.inboxes`，直接返回 `Err(anyhow!("自动接力跳数已触发熔断，未自动投递审查包"))`；随后调用 `Self::deliver_or_enqueue_locked(..., is_auto_hop)?`（失败返回 `Err`，由上层 `process_pending_code_reviews` 调用 `flow_mark_review_undelivered` 兜底）；仅当返回 `Ok(_)` 后，才回写 `task.reviewer = Some(target_clean)`、`task.review_delivered = true`、`task.updated_at = now`、追加 `review_delivered` 事件并 `save_overlay_disk`，释放锁后 `notify_ui()` 返回 `Ok(true)`。
   - `ArbiterApp` 主心跳轮询在 `active_workspace_id` 早退判断之前调用 `process_pending_code_reviews(cx)` 消费全部工作区的 `PendingCodeReviewRequest`：按序遍历队列（通过本轮 `failed_spawns: HashSet<(WorkspaceId, String)>` 批内短路失败项），先检查 `hub` 是否已存在在线 `code_review:<skey>`（首条同步拉起后同变更后续条目直接复用，绝不丢弃）；否则以 `custom_phase_tag = Some(code_review_phase_tag(&skey))` 调用 `resolve_stage_dispatch_terminal_silent` 在后台静默拉起 1 个专属审查终端（不切 Tab、不抢焦点、不复用 `critic` 会话），再调用 `flow_deliver_code_review`（投递前二次复核 `task.status == Review && !is_manual_acceptance_task` 并回写 `reviewer` 与 `review_delivered = true`）；若拉起失败则调用 `flow_mark_review_undelivered`。
   - **三端「等待审查（未自动投递）」细分兜底与返回契约**：
     1. 在 `flow.rs` 定义并由 `lib.rs` 导出 `pub enum ReviewDeliveryOutcome { Delivered, QueuedBackgroundSpawn, NotAutoDelivered }`；`SwarmHub` 新增 `pub fn flow_submit_task_with_outcome(...) -> Result<(FlowTask, ReviewDeliveryOutcome)>`（既有 `flow_submit_task` 保留为薄包装兼容存量单测），`IpcRequest::SpecSubmit`、`IpcRequest::TaskUpdate { status: SwarmTaskStatus::Review, .. }` 与 `ArbiterApp::board_submit_task` 统一改调该方法（保持 IPC `data` 为 `FlowTask` JSON 不变），按 `ReviewDeliveryOutcome` 精确输出：`Delivered` → `已投递给 @{rev}` / `已提交审查并投递（@{rev}）`；`QueuedBackgroundSpawn` → **「等待审查（未自动投递，后台拉起独立审查会话中）」**；`NotAutoDelivered` → **「等待审查（未自动投递）」**；
     2. 未自动投递时向协同时间线写入 `kind = "review_pending_undelivered"` 事件（摘要含 `等待审查（未自动投递）`）；
     3. `tasks_view.rs`（`L1407`）在非人工任务 `Review` 态且 `!task.escalated && !task.review_delivered` 时渲染 **「等待审查（未自动投递）」** 提示条（增加 `!task.escalated` 守卫防止已升级人工裁决任务误显未投递横幅），并在 detail header 补充 **「派发独立审查」** 按钮（调用 `board_dispatch_code_review` 复用或拉起 `code_review:<skey>` 投递审查包），与既有「通过勾选 / 打回」并列；同时在 `task_event_kind_label` 补齐 `review_delivered`、`md_checked_pending_review`、`review_escalated`、`parallel_dispatched` 的可读中文标签。
6. **收口共享决策无差别广播（`hub.rs`）**：
   - `flow_add_decision`（`hub.rs`）删除遍历全员在线终端并调用 `deliver_or_enqueue_locked(..., "[共享决策同步 ...]")` 的逻辑；保留 `cfg.decisions` 与 `decisions.md` 写盘，追加 `TimelineEvent { kind: "decision", to: "decisions.md", ... }` 刷新协同时间线并调用 `self.notify_ui()`。

### 4.8 方案修订指纹单一真相源、规范校验内容指纹与存量静默兼容（`arbiter-plugin` / `flow.rs` / `hub.rs` / `state.rs`）
1. **多仓单一真相源与带 `v2:` 前缀内容指纹（`crates/arbiter-plugin/src/openspec.rs` & `lib.rs`）**：
   - 抽取并导出公共常量与多仓纯函数：`pub const DESIGN_DOCS_FINGERPRINT_PREFIX: &str = "v2:"`、`pub fn is_legacy_design_docs_fingerprint(fp: &str) -> bool`（`!fp.trim().is_empty() && !fp.starts_with(DESIGN_DOCS_FINGERPRINT_PREFIX)`）、`pub fn compute_design_docs_sha256(repo_change_dirs: &[(String, PathBuf)]) -> Option<String>`、`pub fn compute_legacy_design_docs_sha256(repo_change_dirs: &[(String, PathBuf)]) -> Option<String>`、`pub fn compute_validate_docs_sha256(spec_root: &Path, change: &str, extra_change_dirs: &[PathBuf]) -> Option<String>`。
   - `compute_design_docs_sha256(repo_change_dirs: &[(String, PathBuf)]) -> Option<String>` 遍历多仓 `(repo_name, dir)`，纳入 `overall-design.md`、`design.md`、`test-plan.md` 与 `specs/**/*.md`（按 `(repo_name, rel_path)` 有序去重），显式排除 `proposal.md`、`tasks.md` 与 `bugs/`；当没有任何匹配文件时返回 `None`，否则返回 `Some(format!("v2:{}", compute_sha256_hex(&payload)))`。`compute_legacy_design_docs_sha256(repo_change_dirs)` 严格复刻旧版 v1 算法（纳入 `overall-design.md`、`design.md`、`tasks.md`、`test-plan.md` 与 `specs/**/*.md`，无 `"v2:"` 前缀，无文件返回 `None`）专供存量旧基线比对。同步移除 `hub.rs:9210` 与 `state.rs:27455` 重复定义并统一调用；明确 `hub.rs:6561-6653`（`flow_sync_design_from_disk`）完整判定契约：
     - 锁外计算 `next_design_sha256 = compute_design_docs_sha256(&repo_change_dirs)`（`Option<String>`）；仅当短锁预判 `overlay.design_docs_sha256` 为旧格式（`is_legacy_design_docs_fingerprint`）时，在锁外同步计算 `legacy_design_sha256 = compute_legacy_design_docs_sha256(&repo_change_dirs)`（绝不持 `workspaces` 锁做磁盘 IO，对新版 `v2:` 工作区零额外 IO）；
     - 当 `next_design_sha256` 为 `None`（当前变更尚无任何方案/规格文档）时，`design_changed = false`，既不覆写 `overlay.design_docs_sha256` 也不递增 `design_revision`、不清空挑刺；
     - 当 `next_design_sha256` 为 `Some(next_v2_sha)` 时，按 `overlay.design_docs_sha256.as_deref()` 严格走 3 分支：
       1. `Some(prev)` 且 `prev == next_v2_sha`：`design_changed = false`；
       2. `Some(prev)` 且 `is_legacy_design_docs_fingerprint(prev)`（存量无 `v2:` 基线双分支）：
          - **未改方案文档分支**：若 `legacy_design_sha256.as_deref() == Some(prev)`，静默升级 `overlay.design_docs_sha256 = Some(next_v2_sha)` 且置 `design_changed = false`（不递增 `design_revision`、不清空 `design_critic_reviewed_version`/`design_critic_reviewed_design_rev`、不翻转旧 `validate_snapshot.fingerprint`）；
          - **修订方案文档分支**：若 `legacy_design_sha256.as_deref() != Some(prev)`（修订方案文档后直接执行 `spec sync-design`），置 `design_changed = true`（`design_revision += 1`、更新基线为 `Some(next_v2_sha)`、清空 `design_critic_reviewed_*`、仅在 `snap.docs_sha256.is_none()` 时翻转旧快照 `fingerprint`）；
       3. `None` 或 `Some(prev)`（`v2:` 且 `prev != next_v2_sha`）：`design_changed = true`（正常升版、更新基线并清挑刺）。
   - **前置无损升级与强制无锁调用约束（`hub::upgrade_legacy_design_baseline_if_unmodified`）**：为消除存量工作区尚未经 UI 刷新时因 `tasks.md` 被修改导致 `legacy_sha != prev` 的误触发，在 `hub.rs` 新增 `pub(crate) fn upgrade_legacy_design_baseline_if_unmodified(&self, workspace_id: Uuid) -> bool`：短锁判 `is_legacy_design_docs_fingerprint`（`v2:` 或 `None` 零 IO 立即返回 `false`）→ 锁外计算 `(legacy_sha, v2_sha)` → 短锁复核 `overlay.design_docs_sha256 == legacy_sha` 且 `v2_sha.is_some()` 后原地静默升级为 `v2_sha` 并落盘（不升版、不清挑刺）。**因该函数内部会获取 `self.workspaces.lock()`，全部 11 处调用点必须在函数入口获取 `self.workspaces.lock()` 之前调用（严禁在持锁写 `tasks.md` 时调用，杜绝 `std::sync::Mutex` 重入自死锁）**：
     1. 开始修订写盘前：`flow_set_design_sync_in_progress`（`hub.rs:6394`，仅 `in_progress == true` 时调用）；
     2. 标漂移/需求变更/回滚脏态前：`flow_mark_proposal_content_drifted`（`hub.rs:6306`）、`flow_amend_requirement_ex`（`hub.rs:6014`）、`flow_mark_proposal_version`（`hub.rs:6271`）、`flow_mark_design_dirty_rollback`（`hub.rs:6797`）；
     3. 后端写盘修改 `tasks.md` 前：`flow_add_task`（`hub.rs:4536`）、`flow_delete_task`（`hub.rs:4732`）、`flow_approve_task`（`hub.rs:5559`）、`flow_manual_complete_task`（`hub.rs:5690`）、`flow_reject_task_with_findings`（`hub.rs:5814`）、`flow_reopen_task`（`hub.rs:7037`）。
   - `compute_validate_docs_sha256(spec_root: &Path, change: &str, extra_change_dirs: &[PathBuf]) -> Option<String>` 收集 `spec_root/openspec/changes/<change>` 与 `extra_change_dirs` 下 `.openspec.yaml`、`proposal.md`、`overall-design.md`、`design.md`、`design-constraints.md`、`test-plan.md`、`changes.sql`、`config-changes.*` 及 `specs/**/*.md`，严格排除 `tasks.md`、`bugs/` 与 `mtime_ms`；对每个存在文件按 `fs::canonicalize(&p).unwrap_or_else(|_| p.clone())` 转正斜杠路径作为规范化键去重排序（**不纳入易分叉的仓名回退标签**，彻底消除 `state.rs:21018` `"spec-root"` 与 `hub.rs:2809` `"SpecHub"` 差异），无文件返回 `None`；原有 `compute_change_dir_fingerprint_multi` 保持不变，专职服务 `hub.rs` 1.5s 后台目录轮询。
2. **规范校验快照扩展、`spec validate && spec sync-design` 自洽与冷启动/抽屉统一口径（`flow.rs` / `hub.rs` / `state.rs` / `design_view.rs` / `deliver_drawer.rs`）**：
   - `ValidateSnapshot`（`flow.rs`）与 `ValidateReportState`（`state.rs`）分别新增 `#[serde(default)] pub docs_sha256: Option<String>`；更新 `set_validate_snapshot(&self, workspace_id: Uuid, ok: bool, report: String, fingerprint: u64, docs_sha256: Option<String>, source: &str) -> Result<()>` 签名，同步更新 `hub.rs:2816`、`state.rs:21089` 与 `hub.rs:12079/12474/12679` 单测。
   - **`validate_openspec_action` 同步写入 `docs_sha256` 与刷新两项内存缓存（`state.rs:21076-21103`）**：`background_executor` 内部同时计算 `fp = arbiter_plugin::openspec_docs_fingerprint(&root, &change, &extra_dirs)` 与 `docs_sha256 = arbiter_plugin::compute_validate_docs_sha256(&root, &change, &extra_dirs)`；在 `this.update` 回调中将 `docs_sha256.clone()` 传入 `app.hub.set_validate_snapshot(..., fp, docs_sha256.clone(), "ui")` 与 `ValidateReportState.docs_sha256`，并**立即同步更新** `app.last_validate_docs_sha256.insert(ws_id, docs_sha256)` 与 `app.last_change_dir_fingerprint.insert(ws_id, fp)`，防止用户修改文档后立即点击「重新校验」（早于 1.5s 刷新）因旧缓存导致 `resolve_validate_report_for` 瞬时误判 `stale = true`。
   - `flow_sync_design_from_disk`（`hub.rs:6650`）与 `flow_bump_design_revision`（`hub.rs:6760`）：仅当 `snap.docs_sha256.is_none()`（历史旧快照）时才翻转 `snap.fingerprint`；当 `snap.docs_sha256.is_some()` 时不翻转 `snap.fingerprint`，彻底保证「编辑 `design.md` → `spec validate`（写入 `docs_sha256 = H_new`）→ `spec sync-design`」全链路保鲜（同步更新 `hub.rs:12551/12698` 单测覆盖新旧快照双路径）。
   - **`should_prefer_validate_snapshot` 放宽同秒覆盖条件并统一多视图解析（`state.rs` / `design_view.rs` / `deliver_drawer.rs`）**：
     - `state.rs` 抽出两个纯函数：`pub(crate) fn is_validate_report_stale(rep_docs_sha256: Option<&str>, rep_fingerprint: u64, disk_docs_sha256: Option<&str>, disk_fingerprint: Option<u64>) -> bool`（有 `docs_sha256` 则比对内容哈希，仅 `None` 旧快照回退 `fingerprint`）与 `pub(crate) fn should_prefer_validate_snapshot(snap: &ValidateSnapshot, mem: Option<&ValidateReportState>) -> bool`（定义为 `mem.is_none_or(|m| snap.at > m.at || (snap.at == m.at && (snap.ok != m.ok || snap.docs_sha256 != m.docs_sha256 || snap.report != m.report || (snap.docs_sha256.is_none() && snap.fingerprint != m.fingerprint))))`，彻底消除同秒内 CLI `arbiter-ctl spec validate` 新结果因 `snap.at == m.at` 被旧内存状态静默屏蔽的缺陷）。
     - `ArbiterApp` 新增两个轻量内存缓存字段 `last_validate_docs_sha256: HashMap<WorkspaceId, Option<String>>` 与 `last_change_dir_fingerprint: HashMap<WorkspaceId, u64>`（由 `refresh_openspec_snapshot_with_fetch` 与 `validate_openspec_action` 写入，并在切工作区/重置时与 `last_design_docs_sha256` 同步移除）；`refresh_openspec_snapshot_with_fetch`（`state.rs:13358-13366`、`13508-13534`）同步计算 `validate_sha_opt`、更新两项缓存，先经 `should_prefer_validate_snapshot(snap_v, app.board_validate_reports.get(&ws_id))` 同步较新或同秒差异 `overlay.validate_snapshot`，再对 `app.board_validate_reports.get_mut(&ws_id)` 执行**双向重算** `rep.stale = is_validate_report_stale(...)`，并移除 `reconcile_design_docs_sha256_on_refresh`（`state.rs:27524-27526`）与 `finish_plan_bundle_dispatch`（`state.rs:21846`）中无条件置 `rep.stale = true` 的写死逻辑。
     - 新增 `ArbiterApp::resolve_validate_report_for(&self, ws_id: WorkspaceId, overlay: &FlowRuntimeOverlay) -> Option<ValidateReportState>` 统一 `design_view.rs:1432` 冷启动回退与 `deliver_drawer.rs:671/1965` 展示口径：通过 `should_prefer_validate_snapshot(s, mem)` 比较 `mem = self.board_validate_reports.get(&ws_id)` 与 `snap = overlay.validate_snapshot.as_ref()`，命中时返回基于 `s` 构造的 `ValidateReportState`（零渲染期磁盘 IO：若 `last_validate_docs_sha256` 或 `last_change_dir_fingerprint` 已缓存则通过 `is_validate_report_stale(...)` 计算，冷启动首次异步刷新完成前无缓存时默认 `stale = false`），否则返回 `mem.cloned()`。`design_view.rs:1432` `resolve_validate_display_state` 改调 `app.resolve_validate_report_for(ws_id, overlay)` 并保留 `source` 透出（`overlay.validate_snapshot.as_ref().filter(|s| s.at == rep.at && s.ok == rep.ok && s.docs_sha256 == rep.docs_sha256 && s.report == rep.report).map(|s| s.source.clone())`）。
3. **存量无 `v2:` 前缀方案指纹静默升级（`hub.rs` / `state.rs`）**：
   - `SwarmHub` 新增 `flow_upgrade_design_docs_sha256_baseline(&self, ws_id: Uuid, change_key: &str, new_sha256: &str) -> Result<bool>`：在 `reconcile_design_docs_sha256_on_refresh` 中，**必须严格依次执行**在途写盘早退（`design_sync_in_progress || plan_dispatch_active`）→ `aborted_plan_reconcile_guard` `None` 定格为 `Some(curr_sha)` → `proposal_content_drifted` 早退 → `Some(aborted_sha)` 跨帧半成品抑制检查，**仅在通过上述全部守卫之后**，才判定 `is_legacy_design_docs_fingerprint(baseline_sha)` 并仅当 `active_overlay_key(&cfg) == change_key` 时静默覆写为当前 `v2:` SHA-256 基线（不递增 `design_revision`，不清空既有挑刺结论 `design_critic_verdict`），彻底杜绝存量工作区在方案修订中途或中止半成品状态下将半成品哈希写成 `v2:` 基线导致 `sync-design` 漏升版本号；同时通过 11 处函数无锁入口调用 `upgrade_legacy_design_baseline_if_unmodified` 与 `flow_sync_design_from_disk` 双分支契约覆盖未经过 UI 刷新的命令行/直接同步路径。

### 4.9 会话删除/离线后的任务、审查人与派发状态三层自愈防死锁治理（`hub.rs` / `state.rs` / `tasks_view.rs`）
1. **层 1 · 关闭/删除会话即时释放与全路径异常退出兜底（`hub.rs` / `state.rs`）**：
   - **`SwarmHub::close_terminal`（`hub.rs:1117`）**：持 `workspaces` 锁移除终端并清空 `inboxes` 后，读取当前工作区 `cfg = Self::ensure_flow_config_locked(...)` 与 `skey = active_overlay_key(&cfg)`，加载并修改激活变更 `overlay`：
     1. 非人工、非人类认领 `Doing` 任务且 `assignee.as_deref() == Some(agent_name)`：置 `status = SwarmTaskStatus::Todo`、`assignee = None`、`stop_hook_hint = false`、`updated_at = now`，并追加 `FlowTaskEvent { timestamp: now, actor: "system", kind: "session_released", note: format!("执行会话 @{agent_name} 已关闭，自动释放回待办") }`；
     2. `Review` 任务且 `reviewer.as_deref() == Some(agent_name)`：清空 `reviewer = None`、置 `review_delivered = false`、`updated_at = now`（与 `sanitize_overlay_reviewers_locked` 崩溃/关开关清 `reviewer` 同步置 `review_delivered = false` 及 `#12.1` 退出重置协同，使未投递兜底提示与「派发独立审查」按钮立即可用），并追加 `session_released` 任务事件；
     3. `Todo` 任务若残留离线 `assignee.as_deref() == Some(agent_name)`（非人类）：顺带清空 `assignee = None`、`stop_hook_hint = false`；
     4. 若发生任意任务状态或归属变更，落盘 `Self::save_overlay_disk`，同步写入工作区协同时间线 `TimelineEvent { kind: "session_released", ... }`，并在释放锁后触发 `notify_ui()`。
   - **`ArbiterApp::close_terminal`（`state.rs:7556`）与手动 `×` 取消 `clear_board_dispatch_state`（`state.rs:13619`）**：`close_terminal` 调用 `self.hub.close_terminal(ws_id, &agent_name)` 后，联动清理指向该被删会话的三槽位活跃派发态：
     1. 需求槽位 `board_req_dispatch_state`：若 `target_agent.as_deref() == Some(&agent_name)`，移除条目；若命中 `"amend_explore"`，顺带清除 `amend_explore_session_choices`；
     2. 方案槽位 `board_dispatch_state`：若 `target_agent.as_deref() == Some(&agent_name)`，移除条目；若命中写盘类方案阶段（`"plan_bundle" | "incremental_recompute" | "design" | "specs" | "tasks" | "test-plan" | "overall-design"`），同步执行 `self.auto_replan_in_flight.remove(&ws_id)`、调用 `let _ = self.hub.flow_set_design_sync_in_progress(ws_id, false);`，写入 `self.aborted_plan_reconcile_guard.insert((ws_id, skey), None)` 并**无条件调用 `self.refresh_openspec_snapshot(cx)`** 作废中止前在途刷新响应；
     3. 实施槽位 `board_apply_dispatch_state`：若 `target_agent.as_deref() == Some(&agent_name)`，移除条目；
     4. `clear_board_dispatch_state` 用户手动点击方案派发横幅 `×` 命中上述写盘方案阶段时，同样必须移除 `auto_replan_in_flight`、调用 `flow_set_design_sync_in_progress(ws_id, false)`、写入 `self.aborted_plan_reconcile_guard.insert((ws_id, skey), None)` 并**无条件调用 `self.refresh_openspec_snapshot(cx)`** 作废旧在途刷新。
   - **三点全路径 `agent_exited` 异常退出兜底与跨帧抑制闭环（`state.rs:3915-3951` / `L3956-4023` / `L13410`）**：
     1. **终端状态变化检测（`state.rs:3915-3951`）**：扩展 `finished_agents` 捕获规则，除原有的 `Busy | WaitingApproval -> Idle` 外，**覆盖任意非 `Exited` 状态（含 `Starting` / `Idle` / `Busy` / `WaitingApproval`）转入 `AgentState::Exited`，以及原存在于 `last_ui_meta` 但已从 `cur_meta` 消失的终端**；`need_snapshot_refresh` 同步覆盖 `board_req_dispatch_state`、`board_dispatch_state`、`board_apply_dispatch_state` 三槽位；
     2. **`check_dispatch_poll` 周期轮询全阶段清理（`state.rs:3956-4023`）**：不再局限于 `"critic" | "proposal_finalize"`：
        - 方案槽位 `board_dispatch_state`：`"critic"` 保持 `should_clear_critic_dispatch`；写盘阶段 `"plan_bundle" | "incremental_recompute" | "design" | "specs" | "tasks" | "test-plan" | "overall-design"` 检测到 `agent_exited == true` 时，直接移除 `board_dispatch_state`、移除 `auto_replan_in_flight`、调用 `let _ = app.hub.flow_set_design_sync_in_progress(ws_id, false);`、写入 `app.aborted_plan_reconcile_guard.insert((ws_id, skey), None)` 并置 `triggered_dispatch_cleanup = true` 与 `aborted_plan_needs_refresh = true`（**命中 `aborted_plan_needs_refresh` 时必须无条件调用 `app.refresh_openspec_snapshot(cx)`，绕过 `if !app.openspec_loading` 拦阻**，递增 `openspec_refresh_seq` 作废中止前在途刷新响应，杜绝旧响应提前消费 `None` 捕获退出前旧指纹）；
        - 需求槽位 `board_req_dispatch_state`：`"proposal_finalize"` 保持 `agent_exited || dispatch_cooldown_ready(...)`；`"amend_explore" | "proposal"` 检测到 `agent_exited == true` 时直接移除 `board_req_dispatch_state`（命中 `"amend_explore"` 同步清理 `amend_explore_session_choices`）并置 `triggered_dispatch_cleanup = true`；
     3. **`refresh_openspec_snapshot_with_fetch` 纵深兜底与跨帧抑制（`state.rs:13399-13481`）**：先于 `reconcile_design_docs_sha256_on_refresh` 执行 `clear_plan_dispatch` 与 `clear_req_dispatch`，为方案槽位（`"plan_bundle"`、`"incremental_recompute"`、单工件）及需求槽位（`"amend_explore"` / `"proposal"` / `"proposal_finalize"`）补充 `agent_exited` 兜底清理（方案写盘阶段异常退出同步复位 `design_sync_in_progress = false` 与 `auto_replan_in_flight`、强制 `just_closed_plan_dispatch = false`，并直接写入 `app.aborted_plan_reconcile_guard.insert((ws_id, change_key.clone()), design_sha_opt.clone())`）；`reconcile_design_docs_sha256_on_refresh` 消费该跨帧抑制条目（先判在途写盘早退，紧接着即使 `proposal_content_drifted == true` 也将 `Some(None)` 定格为 `Some(curr_sha)`，再判 `proposal_content_drifted` 与 `Some(aborted_sha)`），后续 1.5s 轮询持续跳过同指纹半成品对账与旧 `v2:` 基线升级，直至磁盘指纹再次变化（`aborted_sha != curr_sha`）、外部执行 `spec sync-design`（`baseline == curr`）、人工点击「确认已同步 / 撤销同步」、切工作区/切变更，或通过全部 4 处写盘方案派发入口重新派发（与 `flow_set_design_sync_in_progress(ws_id, true)` 一一对应：`resume_paused_planning_dispatch` `state.rs:7247`、单工件写盘派发 `state.rs:21660`、`finish_plan_bundle_dispatch` `state.rs:21822`、`dispatch_incremental_recompute` `state.rs:22232`）时清理 `aborted_plan_reconcile_guard`。
2. **层 2 · 「开始执行」自动识别回收存量孤儿 `Doing` 任务（含同名新终端复用）与离线路由修复（`state.rs` / `hub.rs`）**：
   - **`is_orphan_doing_task` 与并发派发回收（`state.rs:15167-15272`）**：新增纯函数 `pub(crate) fn is_orphan_doing_task(task: &FlowTask, alive_agents: &HashSet<String>) -> bool`：当 `task.status == SwarmTaskStatus::Doing && !is_manual_acceptance_task(task) && !task.assignee.as_deref().is_some_and(is_human_actor)` 且 `task.assignee.as_deref().map(str::trim).filter(|s| !s.is_empty()).is_none_or(|a| !alive_agents.contains(a.trim_start_matches('@')))` 时返回 `true`。`build_parallel_apply_tasks` 扩展参数 `alive_agents: &HashSet<String>`，将 `t.status == SwarmTaskStatus::Todo || is_orphan_doing_task(t, alive_agents)` 且 `!is_task_blocked(t, all_tasks)` 判为 `ready = true`；`board_dispatch_parallel_apply` 在调用 `resolve_stage_dispatch_terminal` **之前**收集在线非 `shell` 终端集合 `alive_agents`，除传入 `build_parallel_apply_tasks` 外，同步筛选属于 `wave1_keys` 且满足 `is_orphan_doing_task(t, &alive_agents)` 的任务 key 集合 `reclaim_orphan_keys: Vec<String>`；异步回调获得 `(target_agent, newly_spawned)` 后调用 `app.hub.flow_mark_parallel_tasks_doing_ex(ws_id, &wave1_keys, &target_agent, &reclaim_orphan_keys, newly_spawned)`。
   - **`flow_mark_parallel_tasks_doing_ex`（`hub.rs:5109`）**：保留既有 `flow_mark_parallel_tasks_doing` 作为薄包装（委托 `flow_mark_parallel_tasks_doing_ex(..., &[], false)` 兼容存量单测），新增 `pub fn flow_mark_parallel_tasks_doing_ex(&self, workspace_id: Uuid, task_keys: &[String], assignee: &str, reclaim_keys: &[String], newly_spawned: bool) -> Result<Vec<FlowTask>>`：持锁期构建在线非 `shell` 终端集合 `alive_agents` 与 `reclaim_set`；对 `task_keys` 中非人工、未阻塞、无 Bug 阻断的任务，除 `Todo` 外同步允许接管非人类认领 `Doing` 任务当且仅当满足：
     - `is_offline_orphan`（`t.assignee` 缺失/清洗后为空或不在 `alive_agents` 中）；**或**
     - `is_same_name_reclaim`：`newly_spawned && reclaim_set.contains(key) && t.assignee.as_deref().map(|a| a.trim().trim_start_matches('@')) == Some(clean_assignee.as_str())`（精准修复原唯一终端如 `agy-1` 被删后新拉终端从 `idx=1` 复用同名 `agy-1` 时被 `!alive_agents.contains("agy-1")` 误跳过的漏洞，且绝不误抢异步期间已被第三方在线终端认领的任务）；
     接管后统一更新 `t.assignee = Some(clean_assignee.clone())`、`t.stop_hook_hint = false`、`t.updated_at = now` 并追加 `parallel_dispatched` 历史事件落盘。
   - **`flow_reopen_task`（`hub.rs:7037`）**：重开任务回 `Todo` 时，检查若当前 `task.assignee` 非人类且不在 `ws.terminals` 在线非 `shell` 列表中（或已离线），清空 `task.assignee = None`（并协同 `#12.1` 退出 `Review` 态重置 `task.review_delivered = false`）。
   - **`dispatch_task_locked`（`hub.rs:4875`）**：复用 `task_assignee` 前，使用 `ws.terminals.iter().any(|t| t.is_alive() && t.provider_id != "shell" && t.agent_name == name)` 校验原执行终端仍在线；若原执行终端已离线/已删除，则舍弃过期绑定并回退 `Self::resolve_stage_agent_locked(..., StageSlot::Implement, actor_exclude)` 解析在线实现终端。
3. **层 3 · 非人工 `Doing` 任务详情手动兜底与时间线中文标签（`tasks_view.rs`）**：
   - **统一在线判定与取代离线 `stop_hook_hint`**：复用 §4.2 #4 定义的 `is_task_assignee_alive(task.assignee.as_deref(), terminals)`（排除 `shell` 且 `trim().trim_start_matches('@')`）计算 `target_alive`；`should_show_stop_hook_hint(task, target_alive)` 仅在 `target_alive == true` 时展示在线空闲提示条，`should_show_offline_doing_banner(task, target_alive)` 在 `!target_alive` 时渲染唯一的离线 `Doing` 告警恢复横幅，统一取代原离线 `stop_hook_hint` 分支。
   - **`render_task_detail_header`（`tasks_view.rs:628`）**：在 `SwarmTaskStatus::Doing` 的 `!is_manual` 分支补充次级按钮 **「退回待办」**（`Button::new("task-detail-doing-reopen").secondary()`，调用 `board_reopen_task`），与「提交审查」「标记完成」并列。
   - **`render_task_detail_pane`（`tasks_view.rs:1332/1407`）**：当 `should_show_offline_doing_banner(&task, target_alive)` 为真时，对 `task.assignee` 先做 `trim().trim_start_matches('@')` 清洗并兼容 `None`/空串孤儿边界——清洗后非空提示 `执行会话 @{assign} 已离线或已删除，任务无法继续自动推进`，为空或 `None` 提示 `未绑定在线执行会话，任务无法继续自动推进`（绝不拼接空 `@`），提供一键 **「退回待办」**（调用 `board_reopen_task` 并清理 `stop_hook_hint`）与 **「重新派发」**（调用 `board_dispatch_task(key, None, window, cx)` 按在线实现路由重派）。
   - **`task_event_kind_label`（`tasks_view.rs:109`）**：新增 `"session_released" => "会话释放"`。

### 4.10 数据模型与接口字段定义（无 DDL / 外部对接 / 缓存 MQ 变更）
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
| `flow::ReviewDeliveryOutcome` | `enum` | 是 | - | 提审投递结果（`Delivered` / `QueuedBackgroundSpawn` / `NotAutoDelivered`） |
| `flow::merge_openspec_tasks_with_revision_ex` | `fn(...) -> (bool, Vec<String>)` | 是 | - | 合并任务清单并返回本次新转入 `Review` 态待审任务 key 列表 |
| `WorkspaceFlowConfig::auto_critic_replan` | `bool` | 是 | `true` | 挑刺阻塞自动回流修订持久化开关（`#[serde(default)]`） |
| `WorkspaceFlowConfig::external_code_review` | `bool` | 是 | `false` | 外部代码交叉互审持久化开关（`#[serde(default)]`） |
| `FlowRuntimeOverlay::auto_critic_last_key` | `Option<(u32, u32)>` | 否 | `None` | 已自动派发挑刺的 `(proposal_version, design_revision)` 幂等键（成功才写） |
| `FlowRuntimeOverlay::auto_replan_last_key` | `Option<(u32, u32)>` | 否 | `None` | 已自动回流修订的 `(proposal_version, design_revision)` 幂等键（成功才写） |
| `FlowRuntimeOverlay::auto_critic_replan_rounds` | `u32` | 是 | `0` | 当前阻塞回流累计轮次（`Pass` 或升版时清零，成功派发才递增） |
| `FlowRuntimeOverlay::pending_auto_critic_key` | `Option<(u32, u32)>` | 否 | `None` | 方案同步写盘置位的自动挑刺事件门禁键（防止存量旧变更误触发） |
| `FlowTask::review_delivered` | `bool` | 是 | `false` | 标记最近一次进入 `Review` 态是否已自动投递至专属审查会话 |
| `ValidateSnapshot::docs_sha256` | `Option<String>` | 否 | `None` | 规范校验纯内容 SHA-256 指纹（排除 `tasks.md` 与 `bugs/`） |
| `ValidateReportState::docs_sha256` | `Option<String>` | 否 | `None` | 前端校验状态持有的纯内容 SHA-256 指纹（用于无失真双向陈旧判定） |
| `openspec::compute_design_docs_sha256` | `fn(&[(String, PathBuf)]) -> Option<String>` | 是 | - | 多仓单一真相源方案修订指纹（`v2:` 前缀，排除 `tasks.md` / `proposal.md` / `bugs/`） |
| `openspec::compute_legacy_design_docs_sha256` | `fn(&[(String, PathBuf)]) -> Option<String>` | 是 | - | 存量旧口径方案指纹（含 `tasks.md` 且无 `v2:` 前缀），专供 `flow_sync_design_from_disk` 与前置升级比对 |
| `openspec::compute_validate_docs_sha256` | `fn(&Path, &str, &[PathBuf]) -> Option<String>` | 是 | - | 多仓单一真相源规范校验纯内容指纹（规范化路径去重，排除 `tasks.md` / `bugs/`） |
| `openspec::is_legacy_design_docs_fingerprint` | `fn(&str) -> bool` | 是 | - | 判定旧落盘基线是否缺乏 `v2:` 前缀需静默升级 |
| `hub::set_validate_snapshot` | `fn(&self, Uuid, bool, String, u64, Option<String>, &str) -> Result<()>` | 是 | - | 写入规范校验结果快照（含 `docs_sha256`） |
| `hub::flow_upgrade_design_docs_sha256_baseline` | `fn(&self, Uuid, &str, &str) -> Result<bool>` | 是 | - | 将存量无 `v2:` 前缀方案指纹静默升级为当前 `v2:` SHA-256 基线 |
| `hub::upgrade_legacy_design_baseline_if_unmodified` | `fn(&self, Uuid) -> bool` | 是 | `false` | 11 处真实修订/漂移/写 `tasks.md` 函数入口无锁调用，无损将未改存量旧基线静默升级至 `v2:`（`v2:` 基线零 IO） |
| `hub::flow_submit_task_with_outcome` | `fn(&self, Uuid, &str, &str, Option<String>) -> Result<(FlowTask, ReviewDeliveryOutcome)>` | 是 | - | 提交任务审查并返回精确投递/排队结果枚举 |
| `hub::flow_clear_stop_hint` | `fn(&self, Uuid, &str) -> bool` | 是 | - | 复用并完善既有接口：仅当 `stop_hook_hint` 为 `true` 时清零落盘并 `notify_ui` |
| `hub::take_pending_code_reviews` | `fn(&self) -> Vec<PendingCodeReviewRequest>` | 是 | `[]` | 取出待后台拉起专属代码审查会话的投递请求队列 |
| `ArbiterApp::board_req_dispatch_state` | `HashMap<WorkspaceId, OpenSpecDispatchState>` | 是 | `{}` | 需求探索/定稿独立派发状态槽位，与方案/应用槽位隔离 |
| `ArbiterApp::active_board_req_dispatch_state` | `fn(&self) -> Option<&OpenSpecDispatchState>` | 否 | `None` | 读取当前工作区需求侧活跃派发状态 |
| `ArbiterApp::clear_board_req_dispatch_state` | `fn(&mut self, &mut Context<Self>)` | 是 | - | 独立清理需求槽位（不触碰方案槽与 `auto_chain_suppressed`） |
| `ArbiterApp::auto_chain_retry_backoff` | `HashMap<(WorkspaceId, String, AutoChainKind, (u32, u32)), (u32, i64)>` | 是 | `{}` | 后台自动挑刺/回流失败内存退避表（防 1.5s 刷新重试风暴） |
| `ArbiterApp::resolve_validate_report_for` | `fn(&self, WorkspaceId, &FlowRuntimeOverlay) -> Option<ValidateReportState>` | 否 | `None` | 统一设计页冷启动与交付抽屉规范校验报告解析口径（经 `should_prefer_validate_snapshot` 优先取更新或同秒差异快照） |
| `ArbiterApp::last_validate_docs_sha256` | `HashMap<WorkspaceId, Option<String>>` | 否 | `{}` | 内存缓存最近刷新的规范校验纯内容 SHA-256，供无 IO 陈旧判定使用 |
| `ArbiterApp::last_change_dir_fingerprint` | `HashMap<WorkspaceId, u64>` | 否 | `{}` | 内存缓存最近刷新的变更目录指纹，供无 `docs_sha256` 旧快照无 IO 判陈旧使用 |
| `state::is_validate_report_stale` | `fn(Option<&str>, u64, Option<&str>, Option<u64>) -> bool` | 是 | `false` | 优先比对 `docs_sha256`、旧快照回退 `fingerprint` 的双向陈旧判定纯函数 |
| `state::should_prefer_validate_snapshot` | `fn(&ValidateSnapshot, Option<&ValidateReportState>) -> bool` | 是 | `false` | 校验快照覆盖/优选判定（支持同秒 `at == m.at` 下 `ok`/`docs_sha256`/`report`/旧指纹差异） |
| `ArbiterApp::board_manual_accept_note_input` | `Entity<InputState>` | 否 | `""` | `[人工验收]` 任务 `Doing` 态内联可选验收结论输入框 |
| `ArbiterApp::pending_manual_accept_note_clear` | `bool` | 是 | `false` | 切工作区/切任务触发的延迟清空标志，在 `render_tasks_view` 消费 |
| `ArbiterApp::confirming_manual_complete_task` | `Option<(String, Vec<String>, Option<String>)>` | 否 | `None` | 二次确认弹窗状态（含任务 key、风险列表与可选备注） |
| `ArbiterApp::bug_last_auto_title` | `Option<String>` | 否 | `None` | 追踪最近一次人工验收提 Bug 自动预填标题，用于切任务刷新 |
| `ArbiterApp::auto_chain_suppressed` | `HashSet<(WorkspaceId, String)>` | 否 | `{}` | 手动 `×` 取消后抑制同工作区/变更自动挑刺与回流的内存表 |
| `ArbiterApp::auto_replan_in_flight` | `HashSet<WorkspaceId>` | 否 | `{}` | 手动与自动阻塞修订异步派发统一在途防重入守卫 |
| `board::is_overlay_archived` | `fn(&FlowRuntimeOverlay) -> bool` | 是 | `false` | 从持久化 `stage_history` 判定变更是否已完成归档 |
| `board::is_archive_ready_hint` | `fn(...) -> bool` | 是 | `false` | 顶栏 `交付 · 可归档` 提示严格判定纯函数 |
| `CriticStepInput::plan_revising` | `bool` | 是 | `false` | 感知方案侧生成/阻塞修订运行中态，驱动「方案修订中」展示与禁用通过/重审 |
| `design_view::critic_list_short_label` | `fn(Option<&str>) -> &'static str` | 是 | - | 「审查与校验」左栏列表紧凑短状态词映射纯函数 |
| `design_view::stale_verdict_pill_label` | `fn(CriticOutcome) -> &'static str` | 是 | - | 「最近挑刺结论」卡片版本失配胶囊文案映射（旧 `Block` 显「历史阻塞 · 方案已修订」，旧 `Pass` 显「版本已过期」） |
| `hub::flow_mark_parallel_tasks_doing_ex` | `fn(&self, Uuid, &[String], &str, &[String], bool) -> Result<Vec<FlowTask>>` | 是 | - | 并行标 Doing 并按 `reclaim_keys` 与 `newly_spawned` 安全回收离线/同名新复用孤儿 `Doing` |
| `state::reconcile_design_docs_sha256_on_refresh` | `fn(&SwarmHub, WorkspaceId, &str, Option<&str>, bool, &mut HashMap<WorkspaceId, Option<String>>, &mut HashMap<(WorkspaceId, String), Option<String>>) -> bool` | 是 | `false` | 刷新对账函数，先判在途写盘早退并立即定格 `aborted_guard` 的 `Some(None)` 为 `Some(curr_sha)`，再判 `proposal_content_drifted` 及 `Some(aborted_sha)` 跨帧抑制，最后处理旧 `v2:` 升级或升版 |
| `ArbiterApp::aborted_plan_reconcile_guard` | `HashMap<(WorkspaceId, String), Option<String>>` | 是 | `{}` | 写盘方案中止后的跨帧半成品指纹抑制表（`None` 待捕获，同指纹持续跳过，再改/同步/重派解除） |
| `state::is_orphan_doing_task` | `fn(&FlowTask, &HashSet<String>) -> bool` | 是 | `false` | 判定非人工、非人类认领 `Doing` 任务执行终端是否已离线/不存在 |
| `tasks_view::is_task_assignee_alive` | `fn(Option<&str>, &[TerminalRuntimeInfo]) -> bool` | 是 | `false` | 统一清洗 `@` 前缀并排除 `shell` 的任务执行者在线判定纯函数 |
| `tasks_view::should_show_stop_hook_hint` | `fn(&FlowTask, bool) -> bool` | 是 | `false` | 判定非人工/非人类 `Doing` 任务在目标终端在线空闲时是否展示 `stop_hook_hint` |
| `tasks_view::should_show_offline_doing_banner` | `fn(&FlowTask, bool) -> bool` | 是 | `false` | 判定非人工 `Doing` 详情是否展示执行会话离线告警恢复横幅（取代原离线 `stop_hook_hint`） |
| `FlowTaskEvent.kind = "session_released"` | `&'static str` | 是 | - | 关闭/删除会话或释放离线执行者/审查人事件类型（中文标签「会话释放」） |

---

## 5. 边界条件与风险降级

1. **存量 `Review` 态 `[人工验收]` 任务**：在任务详情 header 保留「通过勾选」与次级「重开待办」，确保升级前已提交到 `Review` 的存量任务可直接完成或退回，不卡死在中间态。
2. **目标终端已离线/退出**：`is_task_assignee_alive` 统一排除 `shell` 并清洗 `@` 前缀；仅目标终端在线空闲（`target_alive == true`）时展示 `stop_hook_hint` 提示条，目标终端离线或已删除（`!target_alive`）时统一由 §4.9.3 的离线 `Doing` 告警恢复横幅取代（提供一键「退回待办」与「重新派发」），避免同屏双离线横幅与死分支。
3. **仅剩未完成 `[人工验收]` 任务时点击「开始执行」**：顶栏「开始执行」继续沿用 `all_auto_tasks_done` 禁用规则（所有自动任务均完成即禁用）；若存在非人工任务被阻塞或人为调用并发调度，过滤后对仅剩人工验收的场景给出明确提示而非误派发给 AI。
4. **切换工作区、切换任务与取消确认防串台**：切换工作区/变更或切换选中任务 `board_selected_task_key` 时，均置 `pending_manual_accept_note_clear = true`（由 `render_tasks_view` 携带 `window` 立即消费清空 `board_manual_accept_note_input`）并将 `confirming_manual_complete_task`（含暂存备注）置 `None`；取消确认弹窗或 `close_all_modals` 同步清零三元组；在 `open_bug_modal_for_task` 中仅当 `bug_title_input` 为空或等于 `bug_last_auto_title` 时更新默认标题，既支持任务 A→B 连续刷新又不覆盖用户手工编辑。
5. **重启/切工作区保持已归档态**：Git 分支归档后不清除 `cfg.active_change`，通过 `is_overlay_archived` 读取 `overlay.stage_history` 中的持久化 `"archive"` 记录纳入 `already_archived`，确保切换工作区或重启后顶栏不会误亮 `交付 · 可归档`。
6. **存量工作区配置向后兼容、指纹静默升级与自动挑刺防重入**：存量 `spec_flow.json` 缺少 `auto_critic_replan` 时默认反序列化为 `true`，缺少 `external_code_review` 时默认反序列化为 `false`；旧无 `v2:` 前缀 `design_docs_sha256` 在刷新对账通过“在途写盘早退 → `aborted_plan_reconcile_guard` `None` 定格 → `proposal_content_drifted` 早退 → `Some(aborted_sha)` 抑制”全部守卫后才由 `flow_upgrade_design_docs_sha256_baseline` 静默升级且不升版不丢挑刺结论，同时在 11 处真实修订/漂移/写 `tasks.md` 函数获取 `self.workspaces.lock()` 之前无锁入口调用 `upgrade_legacy_design_baseline_if_unmodified` 无损升级，且 `flow_sync_design_from_disk` 依据旧口径 `compute_legacy_design_docs_sha256` 实现双分支兼容（`legacy_sha == prev` 静默升级不升版、不清挑刺；`legacy_sha != prev` 正常升版——针对极窄未经过任何前置升级且绕过 Arbiter 外部直接手改 `tasks.md` 的存量边界，因旧 v1 单哈希混合不可逆，保守升版以确保修订方案绝不漏升版）；旧 `docs_sha256 == None` 的 `ValidateSnapshot` 回退 `fingerprint` 兼容；以 `(proposal_version, design_revision)` 仅在派发成功后键控自动挑刺与自动回流，手动与自动修订统一纳入 `auto_replan_in_flight` 守卫与全路径释放，`confirm_mark_design_synced`/`rollback_design_mark_dirty` 直接 `remove(&ws_id)` 防幽灵条目锁死，配合 `actor == "auto"` 跳数豁免、调度器熔断态扫描出队首个 `!is_auto_hop` 消息及手动 `×` 抑制表 `auto_chain_suppressed`，杜绝重复派发、队头阻塞、并发双发或死循环。
7. **多任务并发提交与后台拉起失败降级**：多个任务同时触发 `spec submit` 时，消费 `PendingCodeReviewRequest` 队列期间若首个请求成功拉起 `code_review:<skey>` 会话，同批后续请求优先查询并复用该在线会话（失败工作区/变更则由 `failed_spawns` 批内短路），保证同一变更仅在后台静默拉起 1 个专属审查会话（不切 Tab、不抢焦点）；`flow_submit_task_with_outcome` 与 `flow_deliver_code_review` 严禁在 `deliver_or_enqueue_locked` 之前提前落盘 `review_delivered = true`，熔断阻断或投递失败时绝不往 `inboxes` 塞滞留脏消息、绝不误报 `Delivered`，并由 `flow_submit_task_with_outcome` 回滚 `reviewer = None, review_delivered = false` + 写 `review_pending_undelivered` + 返回 `NotAutoDelivered`、`flow_deliver_code_review` 返回 `Err` 触发 `flow_mark_review_undelivered`；任务离开 `Review` 态全部 9 条路径统一重置 `review_delivered = false`，`hit_escalation == true` 停留在 `Review` 态时保留 `review_delivered` 且详情页横幅增加 `!task.escalated` 守卫。
8. **历史脏审查人自动清理、默认模式手动审查保护与崩溃自愈**：若升级前任务 `reviewer` 字段指向自由聊天会话、异阶段终端、方案挑刺终端或已退出终端（含 `code_review:<skey>` 崩溃 `AgentState::Exited` 未走 `close_terminal` 及显式关闭 `external_code_review`），在周期 `sanitize_overlay_reviewers_locked`（`force_clear_when_disabled = false`，在 `external_code_review == false` 时保留已手动派发投递且合规在线的活跃 `Review` 审查人防止 1.5s 内被清空）、显式关开关（`flow_set_external_code_review(false)` 传 `true` 全量清空）、`flow_submit_task_with_outcome`、`dispatch_task_locked` 与 `merge_openspec_tasks_with_revision` 中自动检测并清理 `reviewer = None` 的同时**同步重置 `review_delivered = false`**（并修复 `reviewer == None && review_delivered == true` 历史分裂态）；`flow_update_task_meta`（凡发生有效 `reviewer` 变更/清空同步重置 `review_delivered = false`）与详情下拉框同步拦截非合规写入，`flow_deliver_code_review` 校验目标审查终端与 `task.assignee` 互斥防人工触发绕过自审，`flow_reject_task_with_findings` 打回校验 `StageSlot::Implement` 合规性，绝不向无关会话注入消息。
9. **会话删除/离线与存量孤儿任务兼容边界**：关闭终端与并行回收严格排除 `[人工验收]` 任务及 `@user`/`@human` 人类认领任务；`board_dispatch_parallel_apply` 透传 `reclaim_orphan_keys` 与 `newly_spawned` 至 `flow_mark_parallel_tasks_doing_ex`，解决原唯一终端被删后新拉同名终端复用绕过回收的问题；`check_dispatch_poll`、`ArbiterApp::close_terminal`、`clear_board_dispatch_state`（前 3 处无条件调用 `refresh_openspec_snapshot(cx)` 作废中止前在途刷新响应）与 `refresh_openspec_snapshot_with_fetch` 统一写入 `aborted_plan_reconcile_guard` 并复位 `design_sync_in_progress = false` 与 `auto_replan_in_flight`（强制 `just_closed_plan_dispatch = false`），`reconcile_design_docs_sha256_on_refresh` 先判在途写盘早退并紧接着将 `aborted_plan_reconcile_guard` 的 `Some(None)` 定格为 `Some(curr_sha)`（即使 `proposal_content_drifted == true` 亦不漏定格，保护 `confirm_restore_proposal_baseline_snapshot` 清漂移后的合法编辑），在后续 1.5s 刷新中持续抑制半成品误升版及旧 `v2:` 基线误升级，直至磁盘指纹再次变化、同步闭合或经含 `resume_paused_planning_dispatch` 在内的全部 4 处写盘入口重新派发；`tasks_view.rs` 统一以 `is_task_assignee_alive`（排除 `shell` 且清洗 `@`）判定在线性，离线 `Doing` 恢复横幅兼容 `task.assignee == None`（或清洗为空）孤儿边界（绝不拼接空 `@`）并统一取代原离线 `stop_hook_hint` 分支。
10. **降级与回滚策略**：新增 JSON 字段（含 `ValidateSnapshot.docs_sha256` 等）均采用 `#[serde(default)]` 加法扩充且不修改 `SwarmTaskStatus` 枚举；若上线后需回滚，可直接回退对应 Rust 提交，存量 `~/.arbiter/workspaces/*/spec_flow.json` 与 `flows/*.json` 可零报错兼容读取。
