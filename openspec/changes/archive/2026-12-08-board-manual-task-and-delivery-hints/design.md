# 看板人工验收闭环、方案自动挑刺回流、跨会话隔离、指纹治理、多仓 Worktree 范围/模型/状态机、一等交付工作区与 LSP 并发管理技术方案

---

## 1. 背景与约束

### 1.1 与既有架构的一致性
对照仓内 `docs/architecture.md` 与 `openspec/config.yaml`（`schema: spec-driven`），本方案严格复用既有分层架构，无跨层违例：
- **`arbiter-workspace`（多仓 Worktree 与分支模板）**：`worktree_ops.rs` 负责 Worktree 子仓挂载/卸载、`RemoveSubRepoOptions` 与 `add_sub_repos_ex`；本次收紧本地分支存在性判定为 `refs/heads/<branch_name>` 防同名 tag 误判，并放开含 SpecHub 的 Worktree 移除最后一个业务仓（`allow_last_business_repo`）退回 0 业务仓待探索态，同时维持脏工作区/未推送提交拦截。
- **`arbiter-plugin`（OpenSpec 解析、模型探测、Provider Hook 与指纹单一真相源）**：`openspec.rs` 与 `lib.rs` 统一提供多仓签名并带 `v3:` 前缀（`DESIGN_DOCS_FINGERPRINT_PREFIX = "v3:"`）的方案修订内容指纹 `compute_design_docs_sha256(&[(String, PathBuf)]) -> Option<String>`（本次移出 `test-plan.md`、保留 `specs/**/*.md` 并对 `overall-design.md`/`design.md` 规范化剥离尾部纯 Wiki 链接回写）、存量 v1 与旧 `v2:`（含 `test-plan.md`）兼容口径 `compute_legacy_design_docs_sha256`、`compute_legacy_v2_design_docs_sha256` 与 `compute_matching_legacy_design_docs_sha256`、规范校验纯内容指纹 `compute_validate_docs_sha256(&Path, &str, &[PathBuf]) -> Option<String>`（同步剥离尾部 Wiki 链接，规范化路径去重排序，不纳入易分叉仓名标签）、旧基线识别 `is_legacy_design_docs_fingerprint`（`!fp.trim().is_empty() && !fp.starts_with("v3:")`），同时保持 `compute_change_dir_fingerprint_multi` 专职服务 1.5s 后台目录轮询；新增 `RepoValidateTarget`（含 `is_spec_hub`）与 `validate_openspec_workspace_ex` 解析 `--json --no-color` 精准豁免总分仓 SpecHub 无 `specs/` 的 `CHANGE_NO_DELTAS`；新增 `models.rs` 提供 `discover_provider_models`（直连 CLI stdio/命令异步探测、10s 超时回收）及 `~/.arbiter/model-cache.json` TTL 缓存，扩展 `CliProvider` 可选 `models_cmd`/`models_probe`/`models`，并为 `agy`（`PreInvocation` + `Stop`）、`claude`（`UserPromptSubmit` + `Stop`）与 `cursor-agent`（`beforeSubmitPrompt` + `stop`）补齐 JSON Hook 与存量迁移；清理 `openspec.rs` 规划与实施模板中的强制单测语句、补齐 0 业务仓探索分支与冗余仓禁写/单仓禁生成 `overall-design.md` 规则，并声明用户全局与仓内规则优先级高于内置流程模板。
- **`arbiter-swarm`（终端池与 SpecFlow 状态机）**：`flow.rs` 负责任务/缺陷领域模型及纯函数调度判定，补充 `auto_critic_replan` / `external_code_review` 配置、自动挑刺/回流状态追踪、`review_delivered` 状态、`ReviewDeliveryOutcome`、`MergeTasksOutcome`、`ValidateSnapshot::docs_sha256`、专属代码审查标签 `code_review:<skey>` 与任务合并守卫 `merge_openspec_tasks_with_revision_ex`（新增 `external_code_review: bool` 参数使开启外部互审时即使 `default_reviewer == None` 也强制拦进 `Review`，含初审与返工轮拦截；入口先过滤执行者自审 `independent_rev = effective_rev.filter(|r| clean_assignee != Some(*r))` 并清空冲突脏 `prev.reviewer = None`；对 `prev.status == Review` 在二次轮询时无论是否有审查人均幂等保持 `Review` 绝不漏进 `Done` 并通过 `MergeTasksOutcome::revert_done_keys` 解耦还原 `tasks.md` 为 `[ ]`，与 `newly_intercepted` 时间线事件解耦），将 `design_sync_in_progress` 改为纯内存态（`#[serde(skip)]`），并扩展 `is_manual_acceptance_task` 匹配 `[人工`/`【人工`/`[手动`/`【手动`/`[manual` 等多变体；`terminal.rs` 新增 `has_stop_hook` 权威忙闲状态机与 `ctrl_c_interrupt_at` 短静默兜底（禁止 Stop-Hook CLI 正常 `Busy` 态 3.5s 静默误判 `Idle`、`try_settle_idle` 对 `has_stop_hook == true` 的 `Starting` 首次结算（3.5s）与 `ctrl_c_interrupt_at` 短静默兜底（3s）一律不校验 `has_active_children` 防常驻 MCP 子进程卡死，消费 `ctrl_c_interrupt_at` 结算 `Idle` 后清零 `None`；禁止 `terminal.rs:1088-1097` PTY 读线程将 `Starting` 或 `Idle` 翻为 `Busy`、禁止 `Idle` 态键盘提交翻 `Busy`，仅允许 `WaitingApproval -> Busy`；新增 `is_in_stop_idle_grace()`，全部入 `Busy` 路径统一清零 `ctrl_c_interrupt_at = None` 与 `stop_idle_at = None`；无 Hook AI CLI 的 `Starting` 保持短静默无条件上限（无子进程 `silence_ms` 或任意 3.5s），`Busy -> Idle` 采用有限静默上限兜底（无活跃直系子进程 15s、存在常驻 MCP/包装/工具等活跃子进程时有限上限 30s）并由非 `NotifyState` IPC 保活）；`hub.rs` 维护 `workspaces` 锁、300ms 后台巡检线程与本地 IPC 处理，冷启动 `load_overlay_disk` 复位 `design_sync_in_progress = false` 并自愈 AI 占坑人工 `Doing` 任务，收紧 `flow_claim_task`/`flow_dispatch_task` 拦截人工任务，在 `deliver_or_enqueue_locked`（`human_sender` 与非人类双分支统一）与 `start_scheduler_loop` 双路径强制 `Stop -> Idle` 1s 缓冲（`!term.is_in_stop_idle_grace()`）串行出队、非 `NotifyState` IPC 分流保活（Stop-Hook 终端仅已 `Busy` 时刷新 `last_output_at`，严禁 `Idle` 翻 `Busy`）及单条立即投递 `force_deliver_next_queued`，接入 `validate_openspec_workspace_ex`（`SpecValidate`），收紧 `resolve_stage_agent_locked` 为严格同阶段隔离、校验 `flow_update_task_meta`（允许 `Some("")` 清空、原子校验非空写入，凡发生有效 `reviewer` 变更/清空同步重置 `review_delivered = false`）与 `flow_reject_task_with_findings` 合规性、`sanitize_overlay_reviewers_locked` 区分周期清理（`force_clear_when_disabled = false`，在 `external_code_review == false` 时保留已手动投递且合规在线的活跃 `Review` 审查人）与显式关开关（`flow_set_external_code_review(ws_id, false)` 传 `true` 全量清空），清空不合规 `reviewer` 时同步置 `review_delivered = false` 并修复 `reviewer == None && review_delivered == true` 分裂态、`flow_submit_task_with_outcome` 与 `flow_deliver_code_review`（先复核 `Review && !is_manual` 并校验 `task.assignee` 互斥防人工触发绕过自审）先检测熔断阻断（不入滞留脏消息）并按 `deliver_or_enqueue_locked` 真实结果决定 `review_delivered` 与返回枚举（绝不提前置 `true` 或吞错）、`start_scheduler_loop` 在熔断态通过 `q.iter().any(|m| !ws_state.circuit_broken || !m.is_auto_hop)` 预检并以 `position` + `remove` 扫描出队首个非 `auto_hop` 消息（避免队头滞留 `is_auto_hop == true` 消息阻塞系统挑刺）且使 `actor == "auto"` 豁免跳数限制、收口 `flow_add_decision` 与 `hub.rs`/`protocol.rs` 提示词措辞、在 `set_validate_snapshot` 透传 `docs_sha256` 且仅对旧快照（`docs_sha256 == None`）在 `sync-design`/`flow_bump_design_revision` 时翻转 `fingerprint`、提供 `flow_upgrade_design_docs_sha256_baseline` 与 `upgrade_legacy_design_baseline_if_unmodified`（强制在 11 处真实修订/漂移/写 `tasks.md` 函数入口获取 `self.workspaces.lock()` 之前无锁调用，按 v1/`v2:` 双口径匹配升级为 `v3:`）及 `flow_sync_design_from_disk` 存量兼容契约（未改方案文档静默升级为 `v3:` 不升版、改方案文档正常升版），并在 `close_terminal` 联动释放被删会话名下非人工 `Doing` 任务与 `Review` 离线审查人、在 `flow_mark_parallel_tasks_doing_ex`（保留 `flow_mark_parallel_tasks_doing` 薄包装，透传 `reclaim_keys` 与 `newly_spawned` 修复同名终端复用回收）/ `flow_reopen_task` / `dispatch_task_locked` 回收存量孤儿 `Doing` 及修复离线执行者路由，同时通过轻量待拉起审查队列与 `ArbiterApp` 协同。`SwarmHub` 不反向依赖 `PluginHost`。
- **`arbiter-index`（多语言 LSP 隔离目录、定向探测与并发缓存写盘）**：`lsp_installer.rs`、`lsp_registry.rs` 与 `lib.rs` 将 TypeScript、Vue、PHP 与 npm 路径 Python 的受管隔离目录从共享 `~/.arbiter/tools/lsp/node` 拆分为 `~/.arbiter/tools/lsp/node/<lang>`，并在 `lsp_managed_bin_dirs`、`read_npm_package_version_for_bin`（双分支保留 `is_path_under` 守卫防系统外部二进制误读版本）、探测与卸载计划（`plan_node_lang`/`plan_python` 严格先判 `node/<lang>` 再判 `node/node_modules` 防前缀包含误判，且处理旧共享 `node/` 升新后再卸载残留防降级复活）中向后兼容存量 `~/.arbiter/tools/lsp/node`；新增并经 `lib.rs` 导出 `lsp_node_managed_dir`、单语言定向探测 `probe_single_lsp_language`、单语言版本检查 `probe_and_check_single_lsp_update` 与 `pub fn save_cached_lsp_version_statuses`；`save_cached_lsp_version_statuses` 引入 `VERSION_CACHE_IO_LOCK` 读改写合并与唯一临时文件后缀（PID + `AtomicU64` 序号）原子 `rename`，消除并发写竞争与互相覆盖。
- **`arbiter-app`（GPUI 看板视图与状态协调）**：`board/mod.rs`、`board/subbar.rs`、`board/design_view.rs`、`board/req_view.rs`、`board/tasks_view.rs`、`board/deliver_drawer.rs`、`swarm_view.rs`、`code_view.rs`、`modals.rs`、`lsp_ui.rs` 与 `state.rs` 沿用「`320px` 紧凑左清单 + 右原地详情」并升级为 5 主 Tab 一等公民「交付」全宽双栏工作区布局，扩展需求/方案/应用三槽位派发隔离（`board_req_dispatch_state` / `board_dispatch_state` / `board_apply_dispatch_state`，并在 `confirm_mark_design_synced`/`rollback_design_mark_dirty` 直接 `remove(&ws_id)` 防幽灵条目、`clear_board_dispatch_state` 手动 `×` 取消写盘方案阶段时同步清除 `auto_replan_in_flight` 并复位 `design_sync_in_progress = false`）、方案自动挑刺与由 `dispatch_critic_block_revision` 统一收口手动/自动 `auto_replan_in_flight` 守卫的异步回流熔断/内存退避编排、修订中态感知（`CriticStepInput::plan_revising` + `design_view.rs` 5 处硬编码状态分支对齐 + `refresh_openspec_snapshot_with_fetch` 先执行 `clear_plan_dispatch` 再执行 `reconcile_design_docs_sha256_on_refresh` + 旧 `Block` 升版显「已修订 · 待重审」及卡片胶囊「历史阻塞 · 方案已修订」）、跨帧写盘中止半成品对账抑制表 `aborted_plan_reconcile_guard`（`check_dispatch_poll` `L3956-4023`、`ArbiterApp::close_terminal`、`clear_board_dispatch_state` 写入 `(ws_id, skey) -> None` 并无条件调用 `refresh_openspec_snapshot(cx)` 作废旧在途响应，`refresh_openspec_snapshot_with_fetch` 写入 `Some(curr_sha)`，`reconcile_design_docs_sha256_on_refresh` 先判在途写盘早退并紧接着在 `proposal_content_drifted` 之前将 `Some(None)` 定格为 `Some(curr_sha)`，再判 `proposal_content_drifted` 与 `Some(aborted_sha) == curr_sha` 持续跳过半成品直至再次改文档、同步闭合或经含 `resume_paused_planning_dispatch` 在内的全部 4 处写盘入口重新派发）、子页同屏状态重复收敛、关闭会话三槽联动清理与 `state.rs:3915-3929` 全阶段 `agent_exited` 兜底、「开始执行」孤儿 `Doing` 自动回收（含同名终端复用）、非人工 `Doing` 详情「退回待办」与离线告警恢复（统一取代原离线 `stop_hook_hint` 分支并兼容 `task.assignee == None` 孤儿边界）、后台静默终端拉起（含专属代码审查会话 `code_review:<skey>`，错误向调用方透传）、单横幅互斥/单入口去重、两段式变更草稿附件保护、磁盘探索摘要兜底回填，以及 `validate_openspec_action` 写入 `docs_sha256` 并同步更新内存缓存、`is_validate_report_stale` / `should_prefer_validate_snapshot` / `resolve_validate_report_for`（支持同秒差异覆盖与保留 `source` 透出）统一口径陈旧判定；并新增（v7）：`pending_repo_remove_confirm` 全局模态确认与 `code_view.rs` 去重、`Redundant+Applied` 修正为「已移除」、含 SpecHub Worktree 末仓移除放开、领单 SpecHub 分支对齐（含默认基准与受保护分支豁免及全入口清空）及预览一致、多仓 `validate_openspec_workspace_ex` 接入、0 业务仓直接触发方案设计（含静态命中预检与 `design_view.rs` 引导）、降为单仓残留 `overall-design.md` 一键清理、异步模型探测缓存与三处可搜索模型 Popover 下拉、`swarm_view.rs` 队列「立即投递」逃生阀，以及解除 `active_workspace_id` 早退并按 `WorkspaceId` 分桶 `last_ui_meta` 跨工作区巡检活跃派发槽（`refresh_openspec_snapshot` 仅限活跃工作区，后台工作区仅维护 `seen_busy`/退出清理/`aborted_plan_reconcile_guard` 登记并在切回时触发对账衔接）；并新增（v8）：将「交付」从右侧窄抽屉提升为看板第 5 一等主 Tab（`BoardSubView::Deliver`、`open_deliver_board_view`、`toggle_deliver_board_view`、`mark_deliver_view_initialized`），第 5 Tab 承接待交付计数与「可归档」绿勾直达，顶栏固定次级「刷新状态」（`board-primary-deliver-refresh`）且唯一主 CTA 收口至步骤 2 卡片，批量/单仓推送前同步捕获 `PushOrigin`（校验 `active_tab == MainTab::Board && active_board_sub_view() == BoardSubView::Deliver`）防切 Tab 丢失归档状态或代码/Diff 页误写归档，移除顶栏右侧 `deliver_control` 按钮、`deliver_drawer_open`、`DELIVER_DRAWER_DEFAULT_W` 与 `h_resizable("board-main-deliver-split")`，切工作区/切变更/删空工作区同步复位 `deliver_drawer_tab` 并清理 `board_prev_sub_view_before_deliver`，放行空变更/Scratch 并重构为复用 36px 二级子栏的「阶段交付 / 归档收尾」全宽双栏主工作区；并新增（v9）：在独立 LSP 管理中心将原全局单槽重构为按 `LspTaskKey`（`Lang(LspLangId)` + `JavaJdk21`）分桶并发态与独立 `lsp_env_probing`，区分 `busy_lsp_langs()`（含 `JavaJdk21 -> Java` 供探测/更新跳过）、`busy_direct_lsp_langs()`（仅 `Lang(l)` 供并发升级过滤）、`is_lsp_task_busy(key)`（精确绑定 Hero 卡片、高级配置与 Java 专项按钮）与 `is_lsp_lang_busy(lang)`（仅用于左栏微标与右栏聚合状态），新增 `merge_java_lsp_status` 双向字段级增量合并、`lsp_lang_result_epoch` 防旧全量检查倒灌与 `open_lsp_settings` 忙碌时不整表覆写，后台仅回传 `LspTaskConfigPatch` 至主线程增量合并防 Lost Update，解除全局 `busy` 阻塞，提供并发「一键升级」与 Master-Detail 多任务可视化（左栏独立微标、右栏分语言进度/日志、>1 并发任务顶部可点击汇总条与 `lsp_env_probing` 独立提示条）。

### 1.2 核心工程约束
1. **数据与协议向后兼容**：不新增 `SwarmTaskStatus` 枚举变体（维持 `Todo / Doing / Review / Done`），不改变存量 CLI 命令参数格式。
2. **零锁反转与锁重入死锁风险**：`terminal.rs` 的 PTY 读线程在持有终端状态锁时严禁反向调用 `SwarmHub` 写 `overlay`；`stop_hook_hint` 自动清除统一由 `hub.rs` 的 300ms 后台巡检线程与 `IpcRequest::NotifyState` 入口顺序持锁完成；`SwarmHub` 入队 `PendingCodeReviewRequest` 后通过 `notify_ui()` 唤醒 `ArbiterApp` 在无 Hub 锁状态下后台静默拉起终端；`upgrade_legacy_design_baseline_if_unmodified` 内部会短锁获取 `self.workspaces.lock()`，因此其全部 11 处调用方必须在函数入口获取 `self.workspaces.lock()` 之前调用，严禁持锁调用导致 `std::sync::Mutex` 自死锁。
3. **不改动已有本地自检项机制**：不合并或移除交付抽屉中的 `FlowCheckKind::Manual` 检查项。
4. **单目录向前兼容**：所有新增持久化字段（`auto_critic_replan` 默认 `true`、`external_code_review` 默认 `false`、`FlowRuntimeOverlay` 自动挑刺/回流追踪字段、`FlowTask.review_delivered` 默认 `false`、`ValidateSnapshot.docs_sha256` 默认 `None`）统一使用 `#[serde(default)]` 兼容存量工作区 JSON；存量无前缀（v1）或旧 `v2:` 前缀方案指纹按对应历史口径匹配后原地静默升级为 `v3:` 且不递增 `design_revision` 或清空挑刺结论。
5. **后台静默拉起禁抢焦点**：后台自动拉起终端（自动挑刺、自动回流修订或专属代码审查）严禁调用 `activate_workspace_terminal`、切换 `MainTab::Swarm` 或抢占当前终端焦点；后台失败需通过通知显式提示，且仅在派发成功后写入幂等键与递增轮次。
6. **规范与单测一致**：同步修订既有 `agent-collab-transparency-and-naming`、`worktree-repo-scope-diagnosis` 与 `openspec-doc-standards-and-apply-loop` 协议及 `hub.rs` 关联约束，消除旧回退策略、末仓禁拆与强推单测指令之间的冲突；移除 `hub.rs`/`state.rs` 重复指纹实现，保持 `arbiter-plugin::openspec` 为单一真相源。
7. **子进程模型探测全异步与生命周期回收**：所有 CLI 模型探测均在后台线程直连标准 stdio 管道执行（不走 Shell、零 Token、不写会话历史），严格施加 10s 超时并在收到目标响应或超时时立即 `kill()` + `wait()` 回收子进程防止僵尸残留；同 Provider 具备 in-flight 去重，超时或离线保留上次 `~/.arbiter/model-cache.json` 缓存不清空。
8. **Stop-Hook 权威隔离与防提示符重绘死锁**：支持原生 `Stop` Hook 的 CLI（`agy`、`claude`、`cursor-agent`）在 PTY 读线程收到可见字节时**严禁**将 `Idle` 翻回 `Busy`（防 `Stop` 上报 `Idle` 后终端重绘提示符卡死），且在正常 `Busy` 态禁止 3.5s 静默误判 `Idle`，同时提供 `Ctrl+C`（`0x03`）短静默回退与界面队列「立即投递」双逃生阀。
9. **0 业务仓禁写 SpecHub 与规则优先级声明**：0 业务仓直接触发方案设计时严禁回退写入 SpecHub 目录，必须先发现并挂载业务仓或暂停待确认；所有内置 OpenSpec 与协同提示词模板顶部显式声明「用户全局规则与仓库规则优先级高于 Arbiter 内置流程模板」，未明确要求时不新增测试类、不执行测试方法、编译默认跳过测试。
10. **LSP 并发目录隔离、主线程增量合并与 Homebrew 锁策略**：Node 系 4 语言按 `~/.arbiter/tools/lsp/node/<lang>` 物理隔离，同时向后兼容存量 `~/.arbiter/tools/lsp/node`（不强迫重装；卸载严格先判 `node/<lang>` 再判 `node/node_modules`，兼容旧目录升级后残留清理防降级复活，`read_npm_package_version_for_bin` 双分支均保留 `is_path_under` 守卫）；LSP 后台任务严禁整份克隆写盘覆写 `MultiLspConfig`/`JavaLspConfig`，必须回传单目标局部变更至主线程增量合并，且 `java_lsp_status` 统一经 `merge_java_lsp_status` 双向字段级增量合并；版本缓存落盘通过进程内互斥锁与唯一临时文件后缀（PID + 原子递增序列号）原子合并写入，且全量探测/更新检查/重探在发起前与主线程写回时双重跳过忙碌语言并校验 `lsp_lang_result_epoch` 防旧检查倒灌（`open_lsp_settings` 忙碌时不整表覆写）；Hero 卡片、高级配置与 Java 专项按钮严格绑定精确 `LspTaskKey`；不额外引入全局 `brew` 互斥锁，极低概率 Homebrew 锁冲突走单语言独立日志与「在终端运行」兜底。

---

## 2. 目标与非目标

### 2.1 技术目标
1. **顶栏「交付 / 可归档」提示重构**：删除覆盖 `交付 (0)` 文字的 6px 绝对定位绿点；收严可归档就绪判定（要求全部任务含 `[人工验收]` 均 `Done`、无未关闭 Open Bug、`deliver_count == 0` 且有活跃未归档变更）；就绪时切换为 `交付 · 可归档` + 绿色对勾图标及直达 Tab 2「归档收尾」交互（v8 起升级由第 5 一等主 Tab「交付」承接，见第 20 条与 §4.15）。
2. **`[人工验收]` 任务 `Doing` 闭环及 3 处缺陷修复**：补齐 `Doing`（验收中）态「验收通过（支持可选结论）/ 提 Bug / 退回待办」闭环并隐藏无效入口；消除 `manual_complete_risk_reasons` 对自身认领的误告警；修复 `board_dispatch_parallel_apply` / `unblocked_next_todo` 误派人工任务、`flow_manual_complete_task` 续派 `@user` 断链及 `task_event_kind_label` 漏匹配 `"manual_completed"` 的缺陷；保留存量 `Review` 态人工任务兜底入口。
3. **`stop_hook_hint` 降噪与自动清除**：重写在线空闲提示文案 `@<agent> 已空闲，任务仍在进行中`，收敛操作为「查看终端 / 提交审查（次级）/ × 忽略」；统一使用 `is_task_assignee_alive`（排除 `shell` 且清洗 `@` 前缀）判定在线性，当目标 AI 终端离线或已删除时由 §4.9.3 离线 `Doing` 告警恢复横幅统一取代原离线 `stop_hook_hint` 分支；终端恢复 `Busy` 时自动清除该提示并持久化；`mark_stop_hook_hint_locked` 与渲染守卫严格排除 `[人工验收]` 及人类认领任务。
4. **方案自动挑刺与可配置阻塞回流熔断**：方案生成/同步闭合且无未处理提案漂移时默认后台按 `StageSlot::Critic` 自动派发挑刺（不抢焦点）；隔离需求（`board_req_dispatch_state`）/方案（`board_dispatch_state`）/应用（`board_apply_dispatch_state`）三槽位及全部 UI/轮询调用点（`confirm_mark_design_synced`/`rollback_design_mark_dirty` 直接 `remove(&ws_id)` 防幽灵条目且 `has_active_dispatch` 判 `active_phase.is_some()`，`clear_board_dispatch_state` 手动 `×` 取消写盘方案阶段时同步移除 `auto_replan_in_flight` 并复位 `design_sync_in_progress = false`，只读 `amend_explore` 不阻塞自动挑刺/回流，`clear_req_dispatch` 显式保留 `"proposal"` 单工件完成清理分支）；新增默认开启且可持久化的 `auto_critic_replan` 开关，开启时遇到新 `CriticOutcome::Block` 自动携带结论以 `bump_design_revision = false` 异步增量修订（保留 `[x]`，仅 `sync-design` 真实修改后递增一次版本号）并由 `actor == "auto"` 豁免 `is_auto_hop` 熔断及 `start_scheduler_loop` 在熔断态扫描出队首个 `!m.is_auto_hop` 消息以重跑挑刺；按 `(proposal_version, design_revision)` 仅在异步派发真正成功后写入幂等键并复用 `max_auto_review_rounds`（默认 2 轮）熔断，并将 `auto_replan_in_flight` 守卫与全路径释放统一收口到 `dispatch_critic_block_revision` 同时覆盖手动与自动路径，失败（含静默终端解析失败）释放 `auto_replan_in_flight`、显式 `set_notice(true, ...)` 并记录 `auto_chain_retry_backoff` 防重试风暴，手动 `×` 取消同版本不续派；处于 `CriticOutcome::Block` 且版本对齐时顶栏与挑刺页始终提供「修订方案」按钮（补齐 5 分支文案且在 `critic_running || plan_generating || replan_in_flight` 时禁用）；收口 `flow_dispatch_design_critic` 指令仅由 `arbiter-ctl spec critic pass|block` 驱动；方案修订进行中（`plan_generating || replan_in_flight`）挑刺优先显示 **「方案修订中」** 并禁用「标为通过 / 重新挑刺」，`refresh_openspec_snapshot_with_fetch` 先执行 `clear_plan_dispatch` 再执行 `reconcile_design_docs_sha256_on_refresh`（正常闭合当帧先对账升版再进自动挑刺；写盘中止通过 `aborted_plan_reconcile_guard` 跨帧持续抑制半成品自动对账与旧 v1/`v2:` 基线升级——即使处于 `proposal_content_drifted == true` 态如 `incremental_recompute` 中止也先将 `None` 定格为 `Some(curr_sha)` 再判漂移早退，直至磁盘指纹再次变化、同步闭合或经含 `resume_paused_planning_dispatch` 在内的全部 4 处写盘入口重新派发）且 `reconcile` 具备 `change_key`、`plan_dispatch_active` 联合 `design_sync_in_progress` 及 `aborted_plan_reconcile_guard` 多重守卫防提前或中止后穿透升版，修订完成后旧 `Block` 升版显示 **「已修订 · 待重审」**（旧 `Pass` 维持「已过期 · 需重审」），补齐 `design_view.rs` 子栏/左栏/胶囊色/引导正文/「最近挑刺结论」卡片（`stale_verdict_pill_label` 对旧 `Block` 显 **「历史阻塞 · 方案已修订」**）共 5 处分支，并在「挑刺与校验」子页隐藏副栏状态与去除 `render_critic_detail_pane` 下方卡片重复「当前状态：xxx」标题行（`render_validate_detail_pane` 本身无该行）。
5. **方案页与需求页单横幅互斥及防并发重派**：方案页与需求页在存在活跃派发横幅时隐藏各自漂移横幅，确保顶部始终最多显示 1 条横幅；`plan_generating` 补齐 `"incremental_recompute"` 防并发重派。
6. **「需求」页顶栏主按钮按子页动态切换并去重**：「孵化」子页顶栏主按钮切为「新建孵化」并移除左栏列表头重复按钮（保留空态引导）；「提案 / 变更记录」子页顶栏主按钮统一为「更新需求」并移除提案详情页右上角重复的「发起变更」按钮。
7. **修复两段式需求变更两处现网 Bug**：派发「影响探索」成功后立即解除 `active_amend_draft_id` 绑定（并在纯提交时检查正文内联引用）防止误删草稿附件目录；打开空变更弹窗时若内存活跃阶段非 `"amend_explore"`，自动回退读取磁盘对应修订探索摘要 `amend-explore-<change>-rev<rev>-summary.md` 回填。
8. **跨会话严格阶段隔离与外部代码交叉互审治理**：`resolve_stage_agent_locked` 彻底移除厂商与最近输出回退，严格仅匹配同阶段合规在线终端，无合规终端时返回 `None` 绝不劫持自由聊天或异阶段会话；停止向任务盲填或经 `flow_update_task_meta` 写入非合规审查人（且 `flow_update_task_meta` 凡发生有效 `reviewer` 变更/清空同步重置 `review_delivered = false`），周期 `sanitize_overlay_reviewers_locked` 保留默认模式下已手动投递且合规在线的活跃 `Review` 审查人（仅显式关闭 `external_code_review` 开关或离线/非 `Review`/不合规时清空）并在清空时同步置 `review_delivered = false` 且修复 `reviewer == None && review_delivered == true` 分裂态，`flow_reject_task_with_findings` 打回校验 `StageSlot::Implement` 合规性，`[人工验收]` 始终无审查人；新增默认关闭的持久化开关 `external_code_review` 解耦方案挑刺与并行开发；开启后首个 `Review` 任务在后台静默拉起 1 个专属 `code_review:<skey>` 会话（不抢焦点且同变更复用），`flow_submit_task_with_outcome` 与 `flow_deliver_code_review`（补齐对 `task.assignee` 的自审互斥校验）必须先校验熔断（不向 `inboxes` 塞滞留脏消息）并依 `deliver_or_enqueue_locked` 实际结果决定 `review_delivered` 与返回枚举（失败/熔断绝不写 `review_delivered = true` 或误报 `Delivered`），退出 `Review` 态统一重置 `review_delivered = false`；未自动投递时区分后台拉起排队提示与普通待审提示并补充「派发独立审查」按钮与时间线中文标签；收口 `flow_add_decision` 仅落盘 `decisions.md` 并刷时间线，停止向全员终端广播 `[共享决策同步]`。
9. **方案修订指纹单一真相源与规范校验内容指纹分离**：将多仓签名 `compute_design_docs_sha256(&[(String, PathBuf)]) -> Option<String>`（`v3:` 前缀，排除 `tasks.md` / `test-plan.md` / `proposal.md` / `bugs/` 并规范化剥离尾部纯 Wiki 链接）、存量历史口径 `compute_legacy_design_docs_sha256`（v1）、`compute_legacy_v2_design_docs_sha256`（含 `test-plan.md` 的旧 `v2:`）与 `compute_matching_legacy_design_docs_sha256`，以及 `compute_validate_docs_sha256(&Path, &str, &[PathBuf]) -> Option<String>`（纯内容 SHA-256，按规范化路径去重排序，排除 `tasks.md` / `bugs/` 并剥离尾部 Wiki 链接）收敛至 `arbiter-plugin::openspec` 单一实现；`hub.rs` 通过 `upgrade_legacy_design_baseline_if_unmodified` 在 11 处真实修订/漂移/写 `tasks.md` 函数入口获取 `self.workspaces.lock()` 之前无锁静默升级 v1/`v2:` 旧基线，并在 `flow_sync_design_from_disk` 按对应历史口径比对实现“未改方案文档静默升级至 `v3:` vs 改方案文档升版”精确兼容；`ValidateSnapshot` 与 `ValidateReportState` 接入 `docs_sha256`，`validate_openspec_action` 同步计算写入 `docs_sha256` 并刷新 `last_validate_docs_sha256` / `last_change_dir_fingerprint` 内存缓存，`sync-design` 仅在旧快照 `docs_sha256 == None` 时翻转 `fingerprint` 且前端经 `is_validate_report_stale` 双向重算、`should_prefer_validate_snapshot`（放宽同秒 `at == m.at` 下 `ok` / `docs_sha256` / `report` / 旧指纹变更覆盖）与 `resolve_validate_report_for`（保留 `source` 透出并结合内存缓存无 IO 判 `stale`）统一冷启动与「交付」主视图口径，仅改 `tasks.md`、`test-plan.md`、Wiki 链接回写或 `mtime` 及执行 `spec validate && spec sync-design` 不再导致修订号空涨或校验结果失真为陈旧，v1/`v2:` 旧指纹与旧快照静默兼容。
10. **会话删除/离线后的任务、审查人与派发状态三层自愈防死锁治理**：① `SwarmHub::close_terminal` 与 `ArbiterApp::close_terminal` 即时释放被删会话名下非人工 `Doing` 任务（回 `Todo` 并记录 `session_released`）、清空 `Review` 任务离线 `reviewer` 并置 `review_delivered = false`（同时 `sanitize_overlay_reviewers_locked` 在审查会话 `AgentState::Exited` 崩溃或关闭 `external_code_review` 清空 `reviewer` 时同步置 `review_delivered = false`）、清理三槽位活跃派发并复位 `design_sync_in_progress = false`，同时 `clear_board_dispatch_state` 手动 `×` 取消写盘方案阶段亦清除 `auto_replan_in_flight` 并复位 `design_sync_in_progress = false`；`state.rs:3915-3929`（覆盖 `Starting/Idle` 直崩至 `Exited` 及终端消失）、`check_dispatch_poll`（`L3956-4023` 全阶段清理）与 `refresh_openspec_snapshot_with_fetch`（`clear_plan_dispatch` 先于 `reconcile`）为全部派发阶段补充 `agent_exited` 兜底清理，4 个写盘中止入口统一写入 `aborted_plan_reconcile_guard`（前 3 处无条件触发 `refresh_openspec_snapshot(cx)` 作废旧在途响应）跨帧抑制半成品误升版与旧 v1/`v2:` 基线误升级（异常退出不误触发自动挑刺）；② `build_parallel_apply_tasks` / `board_dispatch_parallel_apply` / `flow_mark_parallel_tasks_doing_ex` 自动识别回收非人工/非人类存量孤儿 `Doing` 任务纳入「开始执行」并发派发（透传 `reclaim_keys` 与 `newly_spawned` 修复新拉起同名终端复用漏洞），并修复 `flow_reopen_task` 清理离线 `assignee` 与 `dispatch_task_locked` 复用历史 `assignee` 前的在线性校验；③ `tasks_view.rs` 为非人工 `Doing` 详情补齐次级「退回待办」按钮、以统一 `is_task_assignee_alive` 判定的执行会话离线/删除告警恢复横幅（取代原离线 `stop_hook_hint` 分支并兼容 `task.assignee == None` 孤儿边界，支持一键「退回待办 / 重新派发」）及 `"session_released" => "会话释放"` 中文时间线标签。
11. **冗余子仓移除/转参考全局确认弹窗与末仓移除放开（1A）**：将 `pending_repo_remove_confirm` 提升至 `modals::render_modal_overlay` 全局模态弹窗（移除 `code_view.rs` 内联框防重影），展示待清理文件列表并按 `convert_to_ref` 区分按钮文案，切工作区/取消时清理；修正 `design_view.rs` `Redundant + Applied` 徽章为「已移除」；含 SpecHub 的 Worktree 允许移除最后一个误选业务仓退回 0 仓待探索态，业务脏改动仍由 `RemoveGuardError` 拦截。
12. **领单创建 Worktree 时 SpecHub 分支自动对齐与严格分支存在性判定（2A）**：`open_launch_spec_worktree_modal` 对任意非空 `pending_source_branch` 始终写入 `new_ws_repo_base_overrides[hub_key]`（保障受保护来源分支如 `origin/develop` 不丢失提案提交），仅 `new_ws_spec_hub_branch_preset` 受 3 条件守卫预设本地分支（独立外部 SpecHub 在 `proj.find_repo(&hub_key) == None` 时回退 `arbiter_workspace::scanner::detect_default_branch(&hub_cfg.path)` 参与条件 ② 比对）；`strip_remote_branch_prefix` 仅剥离 `refs/remotes/<remote>/`、`refs/heads/` 或已知远端前缀（`origin/`、`upstream/`、真实 remotes），绝不按首个 `/` 朴素剥离误伤 `change/foo`/`feature/bar`（业务仓不受污染、用户输入覆盖优先、切基准回退模板、全入口清预设、弹窗 `→ <branch>` 预览与实际创建严格一致），并将 `worktree_ops.rs` 本地分支存在性判定收紧为 `refs/heads/<branch_name>` 防同名 tag 误判。
13. **多仓/总分仓 `spec validate` 自动豁免总仓无 `specs/`（3A）**：在 `openspec.rs` 新增 `RepoValidateTarget` 与 `validate_openspec_workspace_ex` 接入 `hub.rs` 与 `state.rs`，基于工作区元数据标记 `is_spec_hub`（覆盖 0 业务仓 SpecHub），当 `t.is_spec_hub == true` 且无 `specs/` 时即便 `openspec validate --json --no-color` 返回非零退出码仍优先解析 `stdout` JSON 并以子串包含（`contains("Change must have at least one delta")`）精准豁免 `CHANGE_NO_DELTAS`（真错误与业务仓/非 SpecHub 单仓零放宽），规划模板统一用 `arbiter-ctl spec validate` 并禁止补写 `skip_specs: true`。
14. **冗余仓排除去冗余/去“卸载”描述、单仓禁生成 `overall-design.md` 及残留清理提示（4A）**：禁止在冗余仓写规划文档或保留仓中提“需卸载/移除 Worktree”；按扣除冗余仓后的有效需改仓数判定是否生成 `overall-design.md`（修复单仓硬编码透出）；降为单仓检出旧 `overall-design.md` 时不静默删除，提供 UI 一键删除入口并在增量修订提示词指示合并后删除。
15. **支持 0 业务仓直接触发方案设计与 AI 探索识别仓库（5A）**：仅在既无业务仓又无未挂载候选仓时硬拦截；静态命中候选仓弹 `PlanPrecheckPrompt` 一键「挂载并生成 / 跳过继续」，未命中直接放行；新增 `is_zero_business_worktree` 探索分支严禁回退写 SpecHub 并扩展 `can_auto_expand_to_multi` 覆盖 `0 仓 + >= 2 候选仓`；更新 `design_view.rs` 0 业务仓为信息态引导文案。
16. **CLI 真实命令/协议探测模型列表与可搜索下拉选择（6A）**：在 `arbiter-plugin` 新增按 Provider 实时探测模型引擎与 `~/.arbiter/model-cache.json` 缓存（`codex`/`claude`/`agy`/`cursor-agent`/`grok`/`opencode`/`aider` + `CliProvider` 扩展字段），10s 超时回收、in-flight 去重与离线保留缓存；复用 `render_new_ws_base_branch_picker` 可搜索 Popover 接入全局阶段策略、Swarm `+ Agent ▾` 与看板新建会话选择器并打通 `model_override` 透传。
17. **Stop-Hook 权威忙闲状态机防抢跑与无 Hook 终端长静默保活（7A）**：Stop-Hook CLI（`agy`/`claude`/`cursor-agent`）禁止正常 `Busy` 态 3.5s 静默误判 `Idle`，其 `Starting` 首次结算（3.5s）与 `Ctrl+C` 短静默兜底（3s）一律不校验 `has_active_children`（防常驻 MCP 子进程卡死），禁止 PTY 读线程（`terminal.rs:1088-1097`）在首次启动或输出时将 `Starting` 或 `Idle` 翻为 `Busy`、禁止 `Idle` 态键盘回车将 `Idle` 翻回 `Busy`（仅允许 `WaitingApproval -> Busy`），`arbiter-ctl` 新增 JSON 协议子命令 `hook` 并为 `agy`（`PreInvocation`）、`claude`（`UserPromptSubmit`）与 `cursor-agent`（`beforeSubmitPrompt` + `stop`）补齐环境变量保护前置 Hook 及存量迁移，`Stop -> Idle` 1s 缓冲（`is_in_stop_idle_grace`）同时在 `deliver_or_enqueue_locked`（`human_sender` 与非人类双分支统一）与 `start_scheduler_loop` 双路径生效、全部入 `Busy` 路径统一清零 `ctrl_c_interrupt_at = None` 与 `stop_idle_at = None` 且 `try_settle_idle` 消费 `ctrl_c_interrupt_at` 结算 `Idle` 后清零 `None`，并支持 `Ctrl+C` 短静默兜底与队列「立即投递」逃生阀；无 Hook AI CLI 的 `Starting` 保留短静默无条件上限（3.5s），`Busy -> Idle` 采用「无子进程 15s / 有活跃子进程有限上限 30s」双阈值保活与非 `NotifyState` IPC 保活（`handle_ipc` 排除全部 `IpcRequest::NotifyState`，且 Stop-Hook 终端仅已为 `Busy` 时刷新 `last_output_at`，严禁将 `Idle` 翻为 `Busy`）。
18. **移除 OpenSpec 与协同提示词强制写/跑单测指令及规则优先级声明（8A）**：清理 `openspec.rs`、`hub.rs` 与 `protocol.rs` 中强推写/跑单测措辞，改为编译与静态校验并明确未要求时不新增测试类/不执行测试方法/编译跳过测试；模板顶部声明用户全局与仓库规则优先级高于内置流程模板。
19. **看板全链路状态机根因治理（9A）**：`design_sync_in_progress` 纯内存化（`#[serde(skip)]` + `load_overlay_disk` 复位）；解除 `active_workspace_id` 早退并将 `last_ui_meta` 按 `WorkspaceId` 分桶跨工作区巡检活跃派发槽（`refresh_openspec_snapshot` 仅限活跃工作区防污染单工作区全局字段，后台工作区仅做 `seen_busy`/退出清理/`aborted_plan_reconcile_guard` 登记并在切回工作区时触发对账与自动衔接）；`merge_openspec_tasks_with_revision_ex` 透传 `external_code_review` 并先过滤执行者自审（`independent_rev = effective_rev.filter(|r| clean_assignee != Some(*r))`、清空冲突脏 `prev.reviewer = None`）并返回 `MergeTasksOutcome` 解耦 `newly_intercepted` 与 `revert_done_keys`，在开启外部互审时即便尚无在线审查终端亦强制拦进 `Review` 并确保既已 `Review` 态在 `default_reviewer == None` 时二次轮询恒幂等（同时将再勾 `[x]` 纳入 `revert_done_keys` 还原 `tasks.md` 为 `[ ]`），同时收口提示词仅调 `spec submit`；`is_manual_acceptance_task` 扩展变体匹配并自愈 AI 占坑人工 `Doing` 任务；`compute_design_docs_sha256` 升级 `v3:`（移出 `test-plan.md`、保留 `specs/**/*.md` 并剥离尾部 Wiki 链接），并协同 7A 收口派发清理与 `mark_stop_hook_hint_locked`。
20. **「交付」提升为看板第 5 一等公民主 Tab 与全宽双栏工作区（v8 新增）**：扩展 `BoardSubView::Deliver`（`需求 | 方案 | 开发 | BUG | 交付`）并在第 5 Tab 承接待交付计数与绿色对勾「可归档」直达「归档收尾」；顶栏固定次级按钮「刷新状态」（`board-primary-deliver-refresh`）、副栏去重且唯一主 CTA 留在步骤 2 卡片；引入 `mark_deliver_view_initialized` 与前置捕获 `PushOrigin`（严格校验 `active_tab == MainTab::Board && active_board_sub_view() == BoardSubView::Deliver`）；彻底移除顶栏右侧独立抽屉按钮与 `h_resizable("board-main-deliver-split")` 窄抽屉，切工作区/切变更/删空工作区同步复位 `deliver_drawer_tab` 并清理 `board_prev_sub_view_before_deliver`，将 `⌘D` 迁移为「交付」与上一主 Tab 往返切换并放行空变更/Scratch 访问；复用 36px 二级子栏重构「阶段交付 / 归档收尾」为左右双栏全宽工作区。
21. **LSP 语言服务按语言独立并发安装/升级/卸载与状态隔离（v9 新增）**：将 Node 系受管目录拆分为 `~/.arbiter/tools/lsp/node/<lang>` 并向后兼容存量 `~/.arbiter/tools/lsp/node`；将 `ArbiterApp` 全局单槽重构为按 `LspTaskKey`（`Lang(LspLangId)` + `JavaJdk21`）分桶的并发状态映射及独立 `lsp_env_probing`，同目标防重入、异目标（含 Java `jdtls` 与 `JDK 21`）完全并行；后台任务仅回传单目标局部变更至主线程增量合并配置防 Lost Update；版本缓存落盘通过 `VERSION_CACHE_IO_LOCK` 与唯一临时后缀原子合并，更新检查与环境重探自动跳过忙碌语言；并发「一键升级」过滤忙碌语言且单语言失败不中断其余语言；解除全局阻塞并补齐 Master-Detail 多任务可视化（左栏独立微标、右栏分语言进度/日志、>1 并发任务顶部紧凑可点击汇总条），极低概率 Homebrew 锁冲突走单语言兜底。

### 2.2 非目标（Non-Goals）
- 不新增 `SwarmTaskStatus` 枚举状态（维持 `Todo / Doing / Review / Done`）。
- 不合并或移除「交付」主视图中的 `FlowCheckKind::Manual` 自检项。
- 不支持无上限的自动挑刺-修订死循环（受 `max_auto_review_rounds` 上限与手动取消约束）。
- 不限制用户手动显式指定的点对点会话消息发送（`arbiter-ctl send @agent`）。
- 不削弱 `compute_change_dir_fingerprint_multi` 的 1.5s 后台目录轮询敏感度（仍保留 `tasks.md` 与 `mtime_ms` 以保障任务勾选即时同步到 UI）。
- 不引入全局 Homebrew 互斥锁。
- 不强制自动迁移或删除用户存量 `~/.arbiter/tools/lsp/node` 目录（保持向后兼容与按需安全卸载）。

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
    participant T as "PTY 终端 (区分 has_stop_hook)"
    participant H as "SwarmHub (300ms 巡检 / IPC)"
    participant O as "FlowRuntimeOverlay (flows/*.json)"
    participant UI as "tasks_view.rs / state.rs"

    alt "has_stop_hook == true (agy/claude/cursor-agent)"
        T->>H: "仅原生 Stop Hook / Starting(3.5s) / Ctrl+C(3s) -> Idle"
        Note over T,H: "正常 Busy 禁止 3.5s 静默误判 Idle; Starting (3.5s) 与 Ctrl+C (3s) 均不校验 has_active_children; Stop 后 PTY 提示符重绘不翻 Busy"
    else "has_stop_hook == false (codex/grok/aider/opencode)"
        T->>H: "Starting 按短静默无条件结算(<=3.5s); Busy 无子进程 >=15s 或有子进程上限 >=30s (非 NotifyState IPC 保活) -> Idle"
    end
    H->>H: "mark_stop_hook_hint_locked 检查 (匹配扩展人工变体)"
    alt "is_human_actor || is_manual_acceptance_task"
        H-->>O: "忽略, 不写入 stop_hook_hint"
    else "AI 执行中的普通 Doing 任务"
        H->>O: "置位 stop_hook_hint = true 并落盘"
        H->>UI: "notify_ui() 触发刷新"
        UI-->>UI: "在线空闲展示 '@agent 已空闲, 任务仍在进行中' (离线由 §4.9.3 横幅取代)"
    end

    alt "真实进入 Busy (WaitingApproval 确认 / Arbiter 注入 / 前置 Hook / 非 idle IPC)"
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
    Disk --> DesHash["方案修订指纹 (v3: SHA-256): compute_design_docs_sha256(&[(String, PathBuf)]) -> Option<String>"]
    Disk --> ValHash["规范校验指纹 (纯内容 SHA-256): compute_validate_docs_sha256(spec_root, change, extra_dirs) -> Option<String>"]

    Poll -- "含 tasks.md 与 mtime_ms" --> Refresh["触发看板 snapshot 异步刷新与任务进度同步"]
    DesHash -- "仅 overall-design/design/specs (排除 test-plan.md/tasks.md · 剥离尾部 Wiki 链接)" --> RevCheck{"返回 None 或旧 v1/v2 基线?"}
    RevCheck -- "None" --> KeepBase["保持现有基线与 design_revision 不变"]
    RevCheck -- "旧 v1 或 v2 基线" --> GuardCheck{"被 aborted_guard 或同步守卫拦截?"}
    GuardCheck -- "是" --> KeepBase
    GuardCheck -- "否" --> Upgrade["flow_upgrade_design_docs_sha256_baseline (静默升级为 v3: 不升版)"]
    RevCheck -- "v3 哈希变化 (且未被 aborted_guard 抑制)" --> Bump["递增 design_revision 并驱动新一轮自动挑刺"]
    Disk --> LegacySync["flow_sync_design_from_disk 遇到旧 v1 或 v2 基线"]
    LegacySync -- "compute_matching_legacy == prev (未改方案)" --> Upgrade
    LegacySync -- "均不匹配 (已改方案)" --> Bump
    ValHash -- "规范化路径去重 · 排除 tasks.md / bugs/ 与 mtime_ms" --> StaleCheck{"sync-design 时 snap.docs_sha256.is_some()?"}
    StaleCheck -- "是 (新快照不翻 fingerprint)" --> BiCalc["is_validate_report_stale 双向重算 docs_sha256"]
    StaleCheck -- "否 (docs_sha256 == None 兼容旧快照)" --> LegacyFp["旧快照翻转 fingerprint · 回退旧指纹判定"]
    BiCalc --> Unified["resolve_validate_report_for 统一设计页与交付主视图口径"]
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

### 3.8 多仓 Worktree 0 仓探索、冗余排除收敛与 SpecHub 分支对齐流程

```mermaid
flowchart TD
    L1["需求库/侧栏领单创建 Worktree (非默认来源分支 origin/X 或 X)"] --> L2["剥离远端前缀预设 SpecHub 本地分支 X (业务仓仍按 code_repo_template)"]
    L2 --> Z1{"当前 Worktree 业务仓数?"}
    Z1 -- "0 仓 + 无候选仓" --> ZB["阻断并引导手动挂载"]
    Z1 -- "0 仓 + 有候选仓" --> ZP{"proposal 静态命中非参考候选仓?"}
    ZP -- "是" --> ZPB["弹出 PlanPrecheckPrompt 一键挂载或跳过交由 AI 探索"]
    ZP -- "否" --> ZAI["进入 is_zero_business_worktree 探索分支 (严禁写 SpecHub)"]
    Z1 -- ">= 1 仓" --> ZAI
    ZPB --> ZAI
    ZAI --> M1{"auto_mount_missing_repos?"}
    M1 -- "自动补充" --> M2["AI 探索后 repo add + --kind auto-mounted (冗余仓报 --kind redundant 禁写规划与卸载描述)"]
    M1 -- "手动确认" --> M3["AI 报 --kind missing --pause 暂停, 确认后自动续跑"]
    M2 --> M4{"扣除冗余仓后有效业务仓数?"}
    M3 --> M4
    M4 -- ">= 2 仓" --> M5["按有效多仓出齐含主仓 overall-design.md 方案 · spec validate 精准豁免 SpecHub CHANGE_NO_DELTAS"]
    M4 -- "== 1 仓" --> M6["严禁生成 overall-design.md · 若卸载冗余仓遗留旧文件则弹提示供一键删除"]
    M6 --> M7["冗余仓通过 modals 全局确认弹窗移除/转参考 (含 SpecHub 允许移除最后业务仓退回 0 仓待探索)"]
```

### 3.9 CLI 真实命令/协议模型探测与缓存下拉时序

```mermaid
sequenceDiagram
    participant UI as "阶段配置 / + Agent ▾ / 看板会话下拉"
    participant App as "ArbiterApp (内存 + inflight 去重)"
    participant Disk as "~/.arbiter/model-cache.json (TTL 600s)"
    participant Plugin as "arbiter-plugin::models (stdio 管道 · 10s 超时)"

    UI->>App: "展开模型 Popover 下拉"
    App->>Disk: "0ms 秒读上次真实缓存并渲染"
    alt "缓存未命中 / 已过期 / 用户点击「刷新」"
        App->>App: "model_discovery_inflight 去重检查"
        App->>Plugin: "后台线程直连 CLI (codex app-server / claude stream-json / agy models 等, 零 Token)"
        alt "10s 内返回有效列表"
            Plugin-->>App: "立即 kill()+wait() 回收子进程并返回模型列表"
            App->>Disk: "写回 model-cache.json 并刷新下拉列表"
        else "超时或离线失败"
            Plugin-->>App: "强制 kill()+wait() 回收进程并返回错误"
            App-->>UI: "保留上次真实缓存不清空"
        end
    end
```

### 3.10 Stop-Hook 权威忙闲状态机与无 Hook 终端长静默流转

```mermaid
stateDiagram-v2
    [*] --> Starting: "spawn 终端"
    Starting --> Idle: "首次启动静默结算"
    Idle --> Busy: "Arbiter 注入 / 前置 Hook / 非 idle IPC (Stop-Hook CLI 禁 PTY 字节及 Idle 态键盘提交翻 Busy)"
    Busy --> Idle_StopHook: "Stop-Hook CLI: 仅 Stop Hook 或 Ctrl+C(0x03) 短静默兜底"
    Busy --> Idle_NoHook: "无 Hook CLI: 无活跃子进程且静默 >= 15s (IPC 刷新保活)"
    Idle_StopHook --> Busy: "1s 缓冲后串行出队 1 条 inbox 或用户「立即投递」逃生阀"
    Idle_NoHook --> Busy: "调度器出队 1 条 inbox"
```

### 3.11 看板 5 一等主 Tab 与全宽「交付」双栏工作区流转（v8）

```mermaid
flowchart TD
    T1["看板顶栏 5 主 Tab: 需求 | 方案 | 开发 | BUG | 交付"] --> T2{"archive_ready_hint == true?"}
    T2 -- "是" --> T3["第 5 Tab 展示 交付 · 可归档 + 绿色对勾 · 点击直达「归档收尾」并同步快照/Diff"]
    T2 -- "否" --> T4["第 5 Tab 展示 交付 或 交付 (deliver_count) · 点击记住来源 Tab 切入「交付」"]
    K1["快捷键 Cmd+D (非输入焦点)"] --> K2["toggle_deliver_board_view: 在「交付」与上一主 Tab 间往返切换 (Esc 不关闭)"]
    T3 --> V0["空变更/Scratch 放行进入 render_deliver_view"]
    T4 --> V0
    K2 --> V0
    V0 --> V1["36px 二级子栏: 阶段交付 | 归档收尾 + 轻量模式/结项摘要"]
    V1 -- "阶段交付" --> V2["左栏(340-380px): 雷达 + 本地提示 + 本地自检(含 Manual) + 交付记录 | 右主区(flex_1): 仓库与单文件精确复选卡片"]
    V1 -- "归档收尾" --> V3["左栏(360-400px): 1.结项核对清单 + resolve_validate_report_for | 右主区(flex_1): 2.OpenSpec归档 + 3.归档分支/MR + 4.清理Worktree"]
```

### 3.12 LSP 按语言分桶并发执行、主线程增量合并与防误探时序（v9）

```mermaid
flowchart TD
    A["点击安装 / 升级 / 卸载 / 并发一键升级 / Shell重探"] --> B{"分发通道"}
    B -- "Shell 环境重探 / 检查更新" --> E["发起前捕获 busy_lsp_langs (含 JavaJdk21->Java)<br/>与 lsp_lang_result_epoch, 逐语言构造非忙碌 effective_probes<br/>写回时再次过滤忙碌 + epoch 防倒灌"]
    B -- "并发一键升级" --> F["collect_batch_upgrade_langs 排除 busy_direct_lsp_langs (仅 Lang)<br/>对剩余语言逐一调用 run_lsp_install_action"]
    B -- "单目标操作" --> C{"精确目标 LspTaskKey (Lang / JavaJdk21)<br/>已在 lsp_tasks_busy 中?"}
    C -- "是" --> D["同目标防重入提示并拦截"]
    C -- "否" --> G["插入 lsp_tasks_busy[key] 并清同语言陈旧卸载确认<br/>Node系写 node/<lang> (卸载先判 new_node_dir 再判 legacy)"]
    G --> H["后台执行命令 + 单目标定向探测/版本检查<br/>不整份写盘配置, 失败写独立日志+在终端运行"]
    H --> I["主线程移除 busy[key] + 单目标增量合并配置<br/>递增 epoch + merge_java_lsp_status 双向合并 + 刷新微标/汇总条"]
```

```mermaid
sequenceDiagram
    participant UI as "lsp_ui.rs (主线程)"
    participant ST as "ArbiterApp (state.rs)"
    participant BG as "Background Executor"
    participant IDX as "arbiter-index (目录/缓存)"

    UI->>ST: "并发触发 Lang(TypeScript) 与 JavaJdk21 (及检查更新)"
    ST->>ST: "各自插入 lsp_tasks_busy[key]; check_lsp_updates_async 跳过 busy_lsp_langs() + 记录 epoch"
    par "Lang(TypeScript) 后台任务"
        BG->>IDX: "操作 ~/.arbiter/tools/lsp/node/typescript"
        BG->>IDX: "probe_single_lsp_language + probe_and_check_single_lsp_update"
        IDX->>IDX: "VERSION_CACHE_IO_LOCK -> 读旧缓存合并 -> .tmp.pid.seq -> rename"
        BG-->>ST: "回传 LspTaskConfigPatch (单目标变更)"
        ST->>ST: "基于最新配置增量合并 + lsp.update_config + 递增 epoch + 更新微标"
    and "JavaJdk21 后台任务"
        BG->>IDX: "安装 Temurin JDK 21 -> 重读磁盘最新配置叠加本地 Patch -> 定向探测 java_lsp_status + probe_single_lsp_language(Java)（不写 lsp_version_status.json）"
        BG-->>ST: "回传 JavaJdk21 Patch"
        ST->>ST: "merge_java_lsp_status 双向增量合并 (!busy(Lang(Java)) 更新 jdtls, !busy(JavaJdk21) 更新 JDK); 校验 started_java_epoch 决定直接 upsert 或触发轻量单语言刷新"
    and "check_lsp_updates_async"
        BG->>IDX: "按 LspLangId::all() 过滤 !skip_langs 构造 effective_probes（force_remote 全重探；非 force_remote 复用已有项并对缺失非忙碌语言补调 probe_single_lsp_language），仅将该子集传给 probe_and_check_lsp_updates"
        BG-->>ST: "主线程过滤当前忙碌语言且校验 epoch 一致才合并; 若 epoch 已推进则以较新内存态回写缓存自愈"
    end
    Note over UI,ST: "refresh_java_lsp_status / refresh_lsp_shell_environment 同样走 merge_java_lsp_status 双向增量合并; open_lsp_settings 忙碌时不整表覆写"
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
   - 原 `all_tasks_done` 重命名为 `all_auto_tasks_done` 专供「开始执行」按钮禁用条件使用；同步新增 `all_tasks_including_manual_done = !tasks.is_empty() && tasks.iter().all(|t| t.status == SwarmTaskStatus::Done)` 区分禁用 Tooltip：全部任务完成时显示 `"全部任务已完成，可切至「交付」页归档收尾"`，仅自动任务完成时显示 `"研发任务已全部完成，尚有人工验收任务待手动确认"`。
3. **按钮样式兼容性与直达「交付」Tab 归档收尾（v8 由 §4.15 承接）**：
   - 原 `open_or_toggle_deliver_drawer_at_archive` 与右侧抽屉切换逻辑在 v8 升级收口为 `open_deliver_board_view(focus_archive: bool, cx)` 与 `toggle_deliver_board_view(cx)`（详见 §4.15）：当 `archive_ready_hint == true` 时基于 `tokens.success`（`bg` / `border` / `fg`）在第 5 主 Tab 承接绿色对勾与 `"可归档"` 胶囊（Tooltip `"全部任务已完成且无待交付变动，点击进入交付归档"`，点击调用 `open_deliver_board_view(true, cx)`），否则显示 `"交付 ({deliver_count})"`，全宽布局重构后彻底移除旧窄抽屉分支。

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
     - **矫正 `refresh_openspec_snapshot_with_fetch` 执行顺序（`state.rs:13399` vs `L13410-13481`）**：必须将 `clear_plan_dispatch`（与 `clear_req_dispatch`）**提前至 `reconcile_design_docs_sha256_on_refresh` 之前**，并接入跨帧半成品抑制表 `pub aborted_plan_reconcile_guard: HashMap<(WorkspaceId, String), Option<String>>`（彻底封堵中止后同帧及后续 1.5s 轮询穿透升版或误升级旧 v1/`v2:` 基线）：
       1. 先读取 `overlay_before_reconcile = app.hub.flow_get_overlay(ws_id)`、`terms = app.hub.workspace_terminals(ws_id)` 与 `now = now_unix_i64()`；
       2. 执行 `clear_plan_dispatch` 与 `clear_req_dispatch`，区分**正常闭合**（写盘类阶段因 `!overlay_before_reconcile.design_sync_in_progress` 且产物就绪闭合，按 `"plan_bundle" | "incremental_recompute"` 置位 `just_closed_plan_dispatch`）与 **`agent_exited` 异常退出**（未满足正常闭合但 `agent_exited == true`：移除 `board_dispatch_state`、移除 `auto_replan_in_flight`、调用 `let _ = app.hub.flow_set_design_sync_in_progress(ws_id, false);`、保持 `just_closed_plan_dispatch = false`，并直接写入 `app.aborted_plan_reconcile_guard.insert((ws_id, change_key.clone()), design_sha_opt.clone())`）；
       3. 再计算 `let plan_dispatch_active = app.auto_replan_in_flight.contains(&ws_id) || matches!(app.board_dispatch_state.get(&ws_id).and_then(|d| d.active_phase.as_deref()), Some("plan_bundle" | "incremental_recompute" | "design" | "specs" | "tasks" | "test-plan" | "overall-design"));`；
       4. 调用 `reconcile_design_docs_sha256_on_refresh(&app.hub, ws_id, &change_key, design_sha_opt.as_deref(), plan_dispatch_active, &mut app.last_design_docs_sha256, &mut app.aborted_plan_reconcile_guard)`——无论是本帧刚中止还是此前由 `check_dispatch_poll` / `close_terminal` / `clear_board_dispatch_state` 中止，只要磁盘指纹仍停留在被中止的半成品状态，一律在后续所有刷新帧持续跳过对账与旧 v1/`v2:` 基线升级；
       5. 对账完成后重新读取最新 `overlay = app.hub.flow_get_overlay(ws_id)` 再执行 `sync_and_get_flow_tasks`、`validate_snapshot` 同步与后续 `should_auto_dispatch_critic` / `should_auto_replan_on_critic_block`，确保未走 `sync-design` 正常闭合时当帧先完成升版（或将旧 `Block` 升版标为待重审）再以新 `design_revision` 派发自动挑刺，杜绝拿旧 `design_revision` 派发挑刺后下一帧（1.5s 后）补升版本号瞬间把在途挑刺标废。
     - `reconcile_design_docs_sha256_on_refresh` 完整签名确定为 `fn reconcile_design_docs_sha256_on_refresh(hub: &SwarmHub, ws_id: WorkspaceId, change_key: &str, disk_sha: Option<&str>, plan_dispatch_active: bool, last_seen_sha: &mut HashMap<WorkspaceId, Option<String>>, aborted_guard: &mut HashMap<(WorkspaceId, String), Option<String>>) -> bool`（移除原未使用的 `validate_reports` 参数，显式透传 `change_key: &str`、`plan_dispatch_active: bool` 与 `aborted_guard`）；
     - 函数体按严格 **8 步**顺序执行（将 `None` 定格提前到 `proposal_content_drifted` 之前，彻底解决 `incremental_recompute` 在 `proposal_content_drifted == true` 态中止后 `Some(None)` 永不定格、后续用户改方案并点击「恢复基线快照」`confirm_restore_proposal_baseline_snapshot` 清除漂移时误把合法编辑当半成品吞掉的问题）：
       1. `disk_sha` 为 `None` 或 `overlay.design_docs_sha256` 为 `None` → 更新 `last_seen_sha` 返回 `false`；
       2. `baseline_sha == curr_sha` → 清理 `aborted_guard.remove(&(ws_id, change_key.to_string()))`，更新 `last_seen_sha` 返回 `false`；
       3. **仅在途写盘早退守卫**：`overlay.design_sync_in_progress || plan_dispatch_active` → 更新 `last_seen_sha` 返回 `false`；
       4. **中止半成品指纹定格（即使 `overlay.proposal_content_drifted == true` 也必须立即定格）**：若 `aborted_guard.get(&(ws_id, change_key.to_string())) == Some(&None)` → 就地定格为 `Some(curr_sha.to_string())`，更新 `last_seen_sha` 并返回 `false`；
       5. **提案漂移早退守卫**：若 `overlay.proposal_content_drifted` → 更新 `last_seen_sha` 返回 `false`；
       6. **已定格半成品跨帧抑制检查（严格排在旧 v1/`v2:` 基线静默升级与升版之前）**：若 `aborted_guard.get(&(ws_id, change_key.to_string())) == Some(&Some(aborted_sha))`：`aborted_sha == curr_sha` 时更新 `last_seen_sha` 并持续跳过返回 `false`；若 `aborted_sha != curr_sha`（用户或新会话再次改了方案文档）则移除 `aborted_guard` 条目继续向下执行；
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
   - **`merge_openspec_tasks_with_revision_ex` 统一契约（与 `proposal.md` 及 §4.14.3 统一）**：`sync_and_get_flow_tasks` 与 `flow_sync_design_from_disk` 统一依据 `cfg.external_code_review` 通过 `resolve_code_review_agent_locked` 计算 `default_rev`（未开启时传 `None`），并同步透传 `external_code_review = cfg.external_code_review`；在 `flow.rs` 定义并由 `lib.rs` 导出 `pub struct MergeTasksOutcome { pub changed: bool, pub newly_intercepted: Vec<String>, pub revert_done_keys: Vec<String> }`，`merge_openspec_tasks_with_revision_ex(..., external_code_review: bool) -> MergeTasksOutcome`（原有 `merge_openspec_tasks_with_revision` 作为透传 `false` 并返回 `.changed` 的兼容包装）严格遵循「自审互斥过滤 + 开启外部互审即强制拦截 `[x]` 进 `Review` + `Review` 态幂等保持并还原误勾 `[x]`」：在 `md.done && prev.status != SwarmTaskStatus::Done` 入口先清洗 `clean_assignee` 与 `prev.reviewer`（均 `trim().trim_start_matches('@')`），若 `!is_manual` 且 `prev.reviewer` 清洗后与 `clean_assignee` 相同（`clean_assignee.is_some()`），先清空脏自审字段 `prev.reviewer = None; prev.review_delivered = false; changed = true;`；再计算 `effective_rev` 与 **`let independent_rev = effective_rev.filter(|r| clean_assignee != Some(*r));`**，以 **`let has_review_gate = !is_manual && (external_code_review || independent_rev.is_some());`** 判定（`[人工验收]` 任务始终 `reviewer = None` 且勾选直达 `Done`），按三分支处理：
     1. **`!is_manual && prev.status == SwarmTaskStatus::Review`**（无条件优先生效，即使当前 `default_reviewer == None` 或外部互审关闭亦不得跌回 `Done`）：保持 `SwarmTaskStatus::Review` 幂等（不穿透落入 `Done`、不重复追加 `md_checked_pending_review` 历史或时间线事件，仅当 `prev.reviewer.is_none() && independent_rev.is_some()` 时回填 `prev.reviewer = independent_rev.map(str::to_string)`，清理 `stop_hook_hint`），**并将 `prev.key` 加入 `revert_done_keys`（不加入 `newly_intercepted`）**，彻底消除已在 `Review` 态被再次误勾 `[x]` 时磁盘 `tasks.md` 长期停在 `[x]` 与看板漂移；
     2. **`else if has_review_gate`**（移除 `&& prev.review_rounds == 0`，使开启外部互审或存在合规非自审独立审查人时，首次 `review_rounds == 0` 与被打回 `Doing` 还原 `[ ]` 后的返工轮 `review_rounds >= 1` 直接勾选 `[x]` 均受拦截——即使此时 `independent_rev == None` 尚无合规独立审查会话，仍强制转入 `Review`、`prev.reviewer = independent_rev.map(str::to_string)`、`review_delivered = false`、`stop_hook_hint = false`、追加 `md_checked_pending_review` 历史事件，并将 `prev.key` **同时加入 `newly_intercepted` 与 `revert_done_keys`**；正常 `flow_approve_task` 与 `flow_manual_complete_task` 先将 `task.status` 置为 `Done` 再写 `[x]`，不进入 `prev.status != Done` 分支，不会误拦）；
     3. **`else`**（`[人工验收]` 任务，或未开启外部互审且无合规非自审独立审查人，且非既有 `Review` 态）：置 `SwarmTaskStatus::Done` 且重置 `prev.review_delivered = false` / `prev.stop_hook_hint = false`（同时在 `!md.done && prev.status == SwarmTaskStatus::Done` 转 `Todo` 分支重置 `prev.review_delivered = false`）；
     同步修复 `flow.rs:1045-1055` 默认审查人回填，仅在 `!is_manual_acceptance_task(&task) && task.reviewer.is_none() && task.assignee.as_deref().map(|a| a.trim().trim_start_matches('@')) != Some(rev)` 时填入 `default_reviewer`。`hub.rs` 的 `sync_and_get_flow_tasks`（`hub.rs:4690`）与 `flow_sync_design_from_disk`（`hub.rs:7261`）改为：持锁期仅针对 `outcome.newly_intercepted` 收集 `(key, title)` 并追加 `TimelineEvent { kind: "md_checked_pending_review", ... }`（以及 `outcome.changed || !outcome.revert_done_keys.is_empty()` 时落盘 overlay）；**释放 `workspaces` 锁后**针对 `outcome.revert_done_keys` 调用 `resolve_workspace_tasks_paths` 与 `update_workspace_task_done_state(&tasks_paths, &key, &title, false)` 将 `tasks.md` 同步还原为 `[ ]`（与 `flow_reject_task_with_findings` 一致，防止 1.5s 轮询反复读到 `[x]`）。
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

### 4.8 方案修订指纹单一真相源（`v3:`）、规范校验内容指纹与存量静默兼容（`arbiter-plugin` / `flow.rs` / `hub.rs` / `state.rs`）
1. **多仓单一真相源与带 `v3:` 前缀内容指纹（`crates/arbiter-plugin/src/openspec.rs` & `lib.rs`）**：
   - 抽取并导出公共常量与多仓纯函数：`pub const DESIGN_DOCS_FINGERPRINT_PREFIX: &str = "v3:"`、`pub const LEGACY_V2_DESIGN_DOCS_FINGERPRINT_PREFIX: &str = "v2:"`、`pub fn is_legacy_design_docs_fingerprint(fp: &str) -> bool`（`!fp.trim().is_empty() && !fp.starts_with(DESIGN_DOCS_FINGERPRINT_PREFIX)`，覆盖无前缀 v1 与旧 `v2:`）、`pub fn compute_design_docs_sha256(repo_change_dirs: &[(String, PathBuf)]) -> Option<String>`、`pub fn compute_legacy_design_docs_sha256(repo_change_dirs: &[(String, PathBuf)]) -> Option<String>`（v1）、`pub fn compute_legacy_v2_design_docs_sha256(repo_change_dirs: &[(String, PathBuf)]) -> Option<String>`（旧 `v2:` 含 `test-plan.md`）、`pub fn compute_matching_legacy_design_docs_sha256(repo_change_dirs: &[(String, PathBuf)], baseline: &str) -> Option<String>` 与 `pub fn compute_validate_docs_sha256(spec_root: &Path, change: &str, extra_change_dirs: &[PathBuf]) -> Option<String>`。
   - `compute_design_docs_sha256(repo_change_dirs: &[(String, PathBuf)]) -> Option<String>` 遍历多仓 `(repo_name, dir)`，仅纳入 `overall-design.md`、`design.md` 与 `specs/**/*.md`（按 `(repo_name, rel_path)` 有序去重），显式排除 `proposal.md`、`tasks.md`、`test-plan.md` 与 `bugs/`；并对 `overall-design.md` 与 `design.md` 在哈希计算前规范化剥离末尾纯 Wiki 链接回写块（匹配文末空行 + `技术文档 Wiki[:：]` 行 + `http(s)://...` URL 行，对不含 Wiki 尾部的存量文档零字节变更），防止测试期改动 `test-plan.md` 或回写 Wiki 链接误升 `design_revision`；当没有任何匹配文件时返回 `None`，否则返回 `Some(format!("v3:{}", compute_sha256_hex(&payload)))`。因现行代码曾产出带 `"v2:"` 且包含 `test-plan.md` 的基线，保留 `compute_legacy_design_docs_sha256`（v1）与 `compute_legacy_v2_design_docs_sha256`（旧 `v2:`）并通过 `compute_matching_legacy_design_docs_sha256` 对存量无前缀 v1 或旧 `v2:` 基线按各自历史口径做精确匹配（未改方案文档即原地静默升级至 `v3:`），消除现网升版冲突。同步移除 `hub.rs:9210` 与 `state.rs:27455` 重复定义并统一调用；明确 `hub.rs:6561-6653`（`flow_sync_design_from_disk`）完整判定契约：
     - 锁外计算 `next_design_sha256 = compute_design_docs_sha256(&repo_change_dirs)`（`Option<String>`）；仅当短锁预判 `overlay.design_docs_sha256` 为旧格式（`is_legacy_design_docs_fingerprint`）时，在锁外调用 `compute_matching_legacy_design_docs_sha256(&repo_change_dirs, prev)` 匹配历史口径（绝不持 `workspaces` 锁做磁盘 IO，对新版 `v3:` 工作区零额外 IO）；
     - 当 `next_design_sha256` 为 `None`（当前变更尚无任何方案/规格文档）时，`design_changed = false`，既不覆写 `overlay.design_docs_sha256` 也不递增 `design_revision`、不清空挑刺；
     - 当 `next_design_sha256` 为 `Some(next_v3_sha)` 时，按 `overlay.design_docs_sha256.as_deref()` 严格走 3 分支：
       1. `Some(prev)` 且 `prev == next_v3_sha`：`design_changed = false`；
       2. `Some(prev)` 且 `is_legacy_design_docs_fingerprint(prev)`（存量 v1 或旧 `v2:` 基线双分支）：
          - **未改方案文档分支**：若 `matching_legacy_sha.as_deref() == Some(prev)`，静默升级 `overlay.design_docs_sha256 = Some(next_v3_sha)` 且置 `design_changed = false`（不递增 `design_revision`、不清空 `design_critic_reviewed_version`/`design_critic_reviewed_design_rev`、不翻转旧 `validate_snapshot.fingerprint`）；
          - **修订方案文档分支**：若 `matching_legacy_sha.as_deref() != Some(prev)`（修订方案文档后直接执行 `spec sync-design`），置 `design_changed = true`（`design_revision += 1`、更新基线为 `Some(next_v3_sha)`、清空 `design_critic_reviewed_*`、仅在 `snap.docs_sha256.is_none()` 时翻转旧快照 `fingerprint`）；
       3. `None` 或 `Some(prev)`（`v3:` 且 `prev != next_v3_sha`）：`design_changed = true`（正常升版、更新基线并清挑刺）。
   - **前置无损升级与强制无锁调用约束（`hub::upgrade_legacy_design_baseline_if_unmodified`）**：为消除存量 v1/旧 `v2:` 工作区尚未经 UI 刷新时因 `tasks.md` 或 `test-plan.md` 被修改导致 `legacy_sha != prev` 的误触发，在 `hub.rs` 新增 `pub(crate) fn upgrade_legacy_design_baseline_if_unmodified(&self, workspace_id: Uuid) -> bool`：短锁判 `is_legacy_design_docs_fingerprint`（`v3:` 或 `None` 零 IO 立即返回 `false`）→ 锁外计算 `(matching_legacy_sha, v3_sha)` → 短锁复核 `overlay.design_docs_sha256 == matching_legacy_sha` 且 `v3_sha.is_some()` 后原地静默升级为 `v3_sha` 并落盘（不升版、不清挑刺）。**因该函数内部会获取 `self.workspaces.lock()`，全部 11 处调用点必须在函数入口获取 `self.workspaces.lock()` 之前调用（严禁在持锁写 `tasks.md` 时调用，杜绝 `std::sync::Mutex` 重入自死锁）**：
     1. 开始修订写盘前：`flow_set_design_sync_in_progress`（`hub.rs:6394`，仅 `in_progress == true` 时调用）；
     2. 标漂移/需求变更/回滚脏态前：`flow_mark_proposal_content_drifted`（`hub.rs:6306`）、`flow_amend_requirement_ex`（`hub.rs:6014`）、`flow_mark_proposal_version`（`hub.rs:6271`）、`flow_mark_design_dirty_rollback`（`hub.rs:6797`）；
     3. 后端写盘修改 `tasks.md` 前：`flow_add_task`（`hub.rs:4536`）、`flow_delete_task`（`hub.rs:4732`）、`flow_approve_task`（`hub.rs:5559`）、`flow_manual_complete_task`（`hub.rs:5690`）、`flow_reject_task_with_findings`（`hub.rs:5814`）、`flow_reopen_task`（`hub.rs:7037`）。
   - `compute_validate_docs_sha256(spec_root: &Path, change: &str, extra_change_dirs: &[PathBuf]) -> Option<String>` 收集 `spec_root/openspec/changes/<change>` 与 `extra_change_dirs` 下 `.openspec.yaml`、`proposal.md`、`overall-design.md`、`design.md`、`design-constraints.md`、`test-plan.md`、`changes.sql`、`config-changes.*` 及 `specs/**/*.md`（对 `overall-design.md`/`design.md` 同步应用末尾纯 Wiki 链接块剥离，确保回写 Wiki 不误标校验陈旧），严格排除 `tasks.md`、`bugs/` 与 `mtime_ms`；对每个存在文件按 `fs::canonicalize(&p).unwrap_or_else(|_| p.clone())` 转正斜杠路径作为规范化键去重排序（**不纳入易分叉的仓名回退标签**，彻底消除 `state.rs:21018` `"spec-root"` 与 `hub.rs:2809` `"SpecHub"` 差异），无文件返回 `None`；原有 `compute_change_dir_fingerprint_multi` 保持不变，专职服务 `hub.rs` 1.5s 后台目录轮询。
2. **规范校验快照扩展、`spec validate && spec sync-design` 自洽与冷启动/「交付」主视图统一口径（`flow.rs` / `hub.rs` / `state.rs` / `design_view.rs` / `deliver_drawer.rs`）**：
   - `ValidateSnapshot`（`flow.rs`）与 `ValidateReportState`（`state.rs`）分别新增 `#[serde(default)] pub docs_sha256: Option<String>`；更新 `set_validate_snapshot(&self, workspace_id: Uuid, ok: bool, report: String, fingerprint: u64, docs_sha256: Option<String>, source: &str) -> Result<()>` 签名，同步更新 `hub.rs:2816`、`state.rs:21089` 与 `hub.rs:12079/12474/12679` 单测。
   - **`validate_openspec_action` 同步写入 `docs_sha256` 与刷新两项内存缓存（`state.rs:21076-21103`）**：`background_executor` 内部同时计算 `fp = arbiter_plugin::openspec_docs_fingerprint(&root, &change, &extra_dirs)` 与 `docs_sha256 = arbiter_plugin::compute_validate_docs_sha256(&root, &change, &extra_dirs)`；在 `this.update` 回调中将 `docs_sha256.clone()` 传入 `app.hub.set_validate_snapshot(..., fp, docs_sha256.clone(), "ui")` 与 `ValidateReportState.docs_sha256`，并**立即同步更新** `app.last_validate_docs_sha256.insert(ws_id, docs_sha256)` 与 `app.last_change_dir_fingerprint.insert(ws_id, fp)`，防止用户修改文档后立即点击「重新校验」（早于 1.5s 刷新）因旧缓存导致 `resolve_validate_report_for` 瞬时误判 `stale = true`。
   - `flow_sync_design_from_disk`（`hub.rs:6650`）与 `flow_bump_design_revision`（`hub.rs:6760`）：仅当 `snap.docs_sha256.is_none()`（历史旧快照）时才翻转 `snap.fingerprint`；当 `snap.docs_sha256.is_some()` 时不翻转 `snap.fingerprint`，彻底保证「编辑 `design.md` → `spec validate`（写入 `docs_sha256 = H_new`）→ `spec sync-design`」全链路保鲜（同步更新 `hub.rs:12551/12698` 单测覆盖新旧快照双路径）。
   - **`should_prefer_validate_snapshot` 放宽同秒覆盖条件并统一多视图解析（`state.rs` / `design_view.rs` / `deliver_drawer.rs`）**：
     - `state.rs` 抽出两个纯函数：`pub(crate) fn is_validate_report_stale(rep_docs_sha256: Option<&str>, rep_fingerprint: u64, disk_docs_sha256: Option<&str>, disk_fingerprint: Option<u64>) -> bool`（有 `docs_sha256` 则比对内容哈希，仅 `None` 旧快照回退 `fingerprint`）与 `pub(crate) fn should_prefer_validate_snapshot(snap: &ValidateSnapshot, mem: Option<&ValidateReportState>) -> bool`（定义为 `mem.is_none_or(|m| snap.at > m.at || (snap.at == m.at && (snap.ok != m.ok || snap.docs_sha256 != m.docs_sha256 || snap.report != m.report || (snap.docs_sha256.is_none() && snap.fingerprint != m.fingerprint))))`，彻底消除同秒内 CLI `arbiter-ctl spec validate` 新结果因 `snap.at == m.at` 被旧内存状态静默屏蔽的缺陷）。
     - `ArbiterApp` 新增两个轻量内存缓存字段 `last_validate_docs_sha256: HashMap<WorkspaceId, Option<String>>` 与 `last_change_dir_fingerprint: HashMap<WorkspaceId, u64>`（由 `refresh_openspec_snapshot_with_fetch` 与 `validate_openspec_action` 写入，并在切工作区/重置时与 `last_design_docs_sha256` 同步移除）；`refresh_openspec_snapshot_with_fetch`（`state.rs:13358-13366`、`13508-13534`）同步计算 `validate_sha_opt`、更新两项缓存，先经 `should_prefer_validate_snapshot(snap_v, app.board_validate_reports.get(&ws_id))` 同步较新或同秒差异 `overlay.validate_snapshot`，再对 `app.board_validate_reports.get_mut(&ws_id)` 执行**双向重算** `rep.stale = is_validate_report_stale(...)`，并移除 `reconcile_design_docs_sha256_on_refresh`（`state.rs:27524-27526`）与 `finish_plan_bundle_dispatch`（`state.rs:21846`）中无条件置 `rep.stale = true` 的写死逻辑。
     - 新增 `ArbiterApp::resolve_validate_report_for(&self, ws_id: WorkspaceId, overlay: &FlowRuntimeOverlay) -> Option<ValidateReportState>` 统一 `design_view.rs:1432` 冷启动回退与 `deliver_drawer.rs:671/1965` 展示口径：通过 `should_prefer_validate_snapshot(s, mem)` 比较 `mem = self.board_validate_reports.get(&ws_id)` 与 `snap = overlay.validate_snapshot.as_ref()`，命中时返回基于 `s` 构造的 `ValidateReportState`（零渲染期磁盘 IO：若 `last_validate_docs_sha256` 或 `last_change_dir_fingerprint` 已缓存则通过 `is_validate_report_stale(...)` 计算，冷启动首次异步刷新完成前无缓存时默认 `stale = false`），否则返回 `mem.cloned()`。`design_view.rs:1432` `resolve_validate_display_state` 改调 `app.resolve_validate_report_for(ws_id, overlay)` 并保留 `source` 透出（`overlay.validate_snapshot.as_ref().filter(|s| s.at == rep.at && s.ok == rep.ok && s.docs_sha256 == rep.docs_sha256 && s.report == rep.report).map(|s| s.source.clone())`）。
3. **存量 v1 与旧 `v2:` 前缀方案指纹静默升级 `v3:`（`hub.rs` / `state.rs`）**：
   - `SwarmHub` 新增 `flow_upgrade_design_docs_sha256_baseline(&self, ws_id: Uuid, change_key: &str, new_sha256: &str) -> Result<bool>`：在 `reconcile_design_docs_sha256_on_refresh` 中，**必须严格依次执行**在途写盘早退（`design_sync_in_progress || plan_dispatch_active`）→ `aborted_plan_reconcile_guard` `None` 定格为 `Some(curr_sha)` → `proposal_content_drifted` 早退 → `Some(aborted_sha)` 跨帧半成品抑制检查，**仅在通过上述全部守卫之后**，才判定 `is_legacy_design_docs_fingerprint(baseline_sha)`（即非 `"v3:"` 开头）并仅当 `active_overlay_key(&cfg) == change_key` 时静默覆写为当前 `v3:` SHA-256 基线（不递增 `design_revision`，不清空既有挑刺结论 `design_critic_verdict`），彻底杜绝存量工作区在方案修订中途或中止半成品状态下将半成品哈希写成 `v3:` 基线导致 `sync-design` 漏升版本号；同时通过 11 处函数无锁入口调用 `upgrade_legacy_design_baseline_if_unmodified` 与 `flow_sync_design_from_disk` 双分支契约覆盖未经过 UI 刷新的命令行/直接同步路径。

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
     3. **`refresh_openspec_snapshot_with_fetch` 纵深兜底与跨帧抑制（`state.rs:13399-13481`）**：先于 `reconcile_design_docs_sha256_on_refresh` 执行 `clear_plan_dispatch` 与 `clear_req_dispatch`，为方案槽位（`"plan_bundle"`、`"incremental_recompute"`、单工件）及需求槽位（`"amend_explore"` / `"proposal"` / `"proposal_finalize"`）补充 `agent_exited` 兜底清理（方案写盘阶段异常退出同步复位 `design_sync_in_progress = false` 与 `auto_replan_in_flight`、强制 `just_closed_plan_dispatch = false`，并直接写入 `app.aborted_plan_reconcile_guard.insert((ws_id, change_key.clone()), design_sha_opt.clone())`）；`reconcile_design_docs_sha256_on_refresh` 消费该跨帧抑制条目（先判在途写盘早退，紧接着即使 `proposal_content_drifted == true` 也将 `Some(None)` 定格为 `Some(curr_sha)`，再判 `proposal_content_drifted` 与 `Some(aborted_sha)`），后续 1.5s 轮询持续跳过同指纹半成品对账与旧 v1/`v2:` 基线升级至 `v3:`，直至磁盘指纹再次变化（`aborted_sha != curr_sha`）、外部执行 `spec sync-design`（`baseline == curr`）、人工点击「确认已同步 / 撤销同步」、切工作区/切变更，或通过全部 4 处写盘方案派发入口重新派发（与 `flow_set_design_sync_in_progress(ws_id, true)` 一一对应：`resume_paused_planning_dispatch` `state.rs:7247`、单工件写盘派发 `state.rs:21660`、`finish_plan_bundle_dispatch` `state.rs:21822`、`dispatch_incremental_recompute` `state.rs:22232`）时清理 `aborted_plan_reconcile_guard`。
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

### 4.10 多仓 Worktree 范围治理、SpecHub 分支对齐、`spec validate` 豁免、单仓收敛与 0 业务仓探索（1A + 2A + 3A + 4A + 5A）
1. **全局移除/转参考确认弹窗、徽章修正与末仓移除放开（1A）**：
   - **提升全局确认模态与补齐 Esc 关闭**：`PendingRepoRemoveConfirm`（`state.rs:1560-1570`）新增 `pub allow_last_business_repo: bool`；在 `select_workspace`（`state.rs:4460`）与 `close_all_modals`（`state.rs:7727`）清理 `self.pending_repo_remove_confirm = None`。移除 `code_view.rs:1443-1501` 隐藏内联框，将确认弹窗提升至 `modals.rs:94-245` `render_modal_overlay`（顶部早退条件增加 `&& app.pending_repo_remove_confirm.is_none()`），展示待清理 OpenSpec 文件列表，按 `convert_to_ref` 区分主 CTA 文案为 **「确认清理并移除」** 或 **「确认清理并转为只读参考仓」**（点击遮罩或取消调 `cancel_pending_repo_remove`）；同步在 `crates/arbiter-app/src/main.rs` Esc 拦截守卫（`L1010-1051`）新增 `|| this.pending_repo_remove_confirm.is_some()`，并在关闭分支（`L1080-1090`，置于兜底 `close_all_modals()` 之前）新增 `else if this.pending_repo_remove_confirm.is_some() { this.cancel_pending_repo_remove(cx); }`，确保按 `Esc` 仅关闭该确认弹窗。
   - **修正 `Redundant + Applied` 徽章**：`design_view.rs:2320-2333` 按 `(sug.kind, sug.status)` 组合映射：`(RepoScopeSuggestionKind::Redundant, RepoScopeSuggestionStatus::Applied) => "已移除"`；同步修正 `hub.rs:3256-3268` 重新挂载（`is_mount == true`）时将同仓 `Pending` 冗余建议收敛为 `Dismissed` 而非 `Applied`。
   - **含 SpecHub Worktree 放开末仓移除（含转只读参考仓透传与 UI/CLI 口径）**：在存在 `is_spec_hub == true` 总仓的 Worktree 中，允许从「方案 → 涉及仓库」冗余建议移除/转参考、调整子仓入口及代码页 `unmount_sub_repo` UI 入口移除/转只读参考最后一个业务仓退回 0 业务仓待探索态：扩展 `convert_sub_repo_to_ref`（`state.rs:6398`）新增 `allow_last_business_repo: bool` 参数并透传至 `unmount_or_convert_sub_repo_internal`（移除 `L6413` 硬编码 `false`）；`confirm_pending_repo_remove`（`state.rs:6741-6771`）无论 `confirm.convert_to_ref` 为 `true`（调 `convert_sub_repo_to_ref`）或 `false`（调 `unmount_sub_repo_ex`）均透传 `confirm.allow_last_business_repo`；`design_view.rs:2698/2717` 与 `state.rs:6906/6928`（`revert_auto_mounted_suggestion`、`remove_redundant_repo_suggestion`）及 `code_view.rs:1068/1238/1261` 调用的 `state.rs:6349` `unmount_sub_repo` 均依据 `has_spec_hub = spec.mounted_repos.iter().any(|r| r.is_spec_hub)` 透传 `allow_last_business_repo = force || has_spec_hub`，且 `unmount_or_convert_sub_repo_internal` 锁内二次兜底校验 `effective_allow_last = allow_last_business_repo && (force || spec_has_spec_hub)`（`worktree_ops.rs:715`）；`hub.rs:3587`（`arbiter-ctl repo remove` CLI）保持 `allow_last_business_repo: false` 不放开命令行删除最后业务仓；业务脏改动或未推送提交仍由 `RemoveGuardError` 拦截并给清晰报错。
2. **领单 SpecHub 分支对齐与本地分支存在性收紧（2A）**：
   - 抽取公共纯函数 `strip_remote_branch_prefix(raw: &str, known_remotes: &[&str]) -> String`，确保弹窗预览（`modals.rs:746-755`）与创建执行（`state.rs:5725-5735`）共用同一算法。**精确剥离规则**：① 若以 `"refs/remotes/"` 开头，去掉 `"refs/remotes/"` 后仅当存在 `<remote>/<branch>`（剩余分支非空）时剥离首个 `<remote>/`；② 若以 `"refs/heads/"` 开头，去掉 `"refs/heads/"`；③ 否则仅当命中显式已知远端前缀（`known_remotes` 中的 `<remote>/` 及默认内置 `"origin/"`、`"upstream/"`）时剥离该前缀；**严禁按首个 `/` 朴素 `split_once('/')` 剥离**，保证 `change/foo`、`feature/bar` 等带斜杠本地分支名不被误伤截断。
   - **`open_launch_spec_worktree_modal`（`state.rs:5591-5643`）基准覆写始终生效、预设 3 条件守卫及全链路清理（P0-1 / P1-1 / P1-3）**：
     - 对**任意非空 `pending_source_branch` 始终写入 `new_ws_repo_base_overrides[hub_key]`**（确保即使 SpecHub 默认基准为 `main` 而待领提案来自 `origin/develop` 等受保护分支，新 Worktree 仍从 `origin/develop` 拉出而不丢失提案提交）；
     - **仅 `new_ws_spec_hub_branch_preset: Option<String>`** 受 3 条件守卫：SpecHub 默认基准分支按 `proj.find_repo(&hub_key).map(|r| proj.resolve_base_branch(r)).unwrap_or_else(|| arbiter_workspace::scanner::detect_default_branch(&hub_cfg.path))` 计算（与 `worktree_ops.rs:219` 独立外部 SpecHub 一致，避免 `hub_cfg.repo_name == None` 且 `proj.find_repo(&hub_key) == None` 时比对对象缺失误设预设）；仅当 `pending_source_branch` 经 `strip_remote_branch_prefix` 剥离后满足**① 非空、② 不等于上述 SpecHub 默认基准分支经 `strip_remote_branch_prefix` 剥离后的本地分支名（如 `origin/main` -> `main`）、③ 不属于受保护默认分支（`"main" | "master" | "develop" | "dev"`）** 时，才预设为该剥离后的本地分支名，防止从默认/受保护基线分支领单时误将特性分支预设为 `main`/`develop` 污染新 Worktree；业务子仓仍按 `code_repo_template` 解析不受污染。用户手动填写 `new_ws_branch_input` 时以其优先；在 `render_new_ws_base_branch_picker`（`modals.rs:1214-1222`「恢复默认」按钮及 `modals.rs:1340-1358` 改切任意分支）当 `is_spec_hub` 时清除 `new_ws_spec_hub_branch_preset = None` 回退 `spec_hub_template`，保证 SpecHub 行 `→ <branch>` 预览与实际创建一致；**并在 `modals.rs:521-528`（弹窗切换 `active_project_id`）、`modals.rs:544`（`modal-new-ws-close` `×`）、`modals.rs:1058`（`modal-new-ws-cancel` 取消）、`close_all_modals`（`state.rs:7727`）、`create_workspace_from_modal`（`state.rs:5877-5882`）、`main.rs:2157` 快捷键新建工作区入口及 `workspace_rail.rs:212` 侧栏新增入口等全部关闭/取消/切项目/重置/普通弹窗入口统一清除 `self.new_ws_spec_hub_branch_preset = None`**，彻底防止残留污染普通新建工作区。
   - `worktree_ops.rs:276-298` `add_sub_repos_ex` 将本地分支存在性判定收紧为 `refs/heads/{branch_name}`，杜绝同名 tag 误判导致 `git worktree add` 检出 detached HEAD。
3. **多仓/总分仓 `spec validate` 精准豁免 `CHANGE_NO_DELTAS`（3A）**：
   - `crates/arbiter-plugin/src/openspec.rs`（`lib.rs` 导出）新增 `pub struct RepoValidateTarget { pub repo_name: String, pub repo_path: PathBuf, pub change_dir_name: String, pub is_spec_hub: bool }` 与 `pub fn validate_openspec_workspace_ex(targets: &[RepoValidateTarget]) -> WorkspaceValidateReport`（保留 `validate_openspec_workspace` 兼容包装，`is_spec_hub = false`）。
   - **精确 `is_spec_hub` 判定口径（覆盖 0 业务仓 SpecHub 与非 SpecHub 单仓）**：在 `hub.rs:2929-2992`（`IpcRequest::SpecValidate`）与 `state.rs:21489-21531`（`collect_workspace_openspec_roots`）中，不得仅凭 `biz_repos.is_empty()` 区分单仓与 SpecHub。各已挂载业务子仓条目标记 `is_spec_hub: false`；`root` 条目的 `root_is_spec_hub` 当且仅当满足以下任一条件时置为 `true`：① `ws.worktree_spec()` 存在 `r.is_spec_hub == true` 的已挂载仓且 `root` 匹配该仓 `worktree_path` 或 `origin_repo_path`（完整覆盖 0/1/N 业务仓 SpecHub Worktree）；② `proj.spec_hub` 已配置且 `root` 匹配该项目 SpecHub 路径；③ 工作区存在至少一个独立业务子仓（`!is_spec_hub && repo_path != root`，覆盖 `RootProject` 根目录作为总规范目录 + 业务子仓的拓扑）。非 SpecHub 单仓（三者均不满足）`root_is_spec_hub` 恒为 `false`。
   - 当当前条目 `t.is_spec_hub == true` 且其变更目录无 `specs/` 时，调用 `openspec validate <change> --json --no-color`：因 `openspec` CLI 在存在错误时会返回非零退出码（`!out.status.success()`）并通过 `enrichTopLevelError` 在错误信息尾部追加说明文本，**无论退出码是否为 0 均先解析 `stdout` JSON 中的 `items[].issues`**，仅当存在 `issues` 且全部 `ERROR` 级 issue 均为 `CHANGE_NO_DELTAS`（使用子串包含 `issue.message.contains("Change must have at least one delta")`，且无缺 `proposal.md`/`.openspec.yaml` 语法错误/`CHANGE_SKIP_SPECS_CONFLICT` 等真错误）时判定 SpecHub 通过并附注「总分仓模式已自动豁免总仓无 `specs/`，无需在 `.openspec.yaml` 写入 `skip_specs: true`」；仅当 `stdout` 无法解析为合法 JSON 时才降级原始失败报错；业务子仓与非 SpecHub 单仓（`is_spec_hub == false`）零放宽。同步在 `openspec.rs` L2483/L2492/L2546/L2560 将裸 `openspec validate` 统一改为 `arbiter-ctl spec validate`，模板明确禁止向总仓 `.openspec.yaml` 补写 `skip_specs: true`。
4. **冗余仓排除去冗余/去“卸载”描述、单仓禁生成 `overall-design.md` 及残留清理（4A）**：
   - 在 `openspec_repo_scope_audit_section`（`openspec.rs:1878-1923`）及规划/增量重算/单工件/方案缺陷修订提示词明确：上报 `--kind redundant` 的仓库严禁在其目录生成任何规划文档，严禁在保留仓的 `design.md`/`overall-design.md`/`specs/`/`tasks.md`/`test-plan.md` 中写入该冗余仓改造内容或“需卸载/移除 Worktree”等运维描述；转为只读参考仓时仅允许说明只读接口/上下游契约依赖，同样严禁提及卸载/移除 Worktree。
   - 按扣除 `--kind redundant` 后的实际需改造业务仓数判定是否生成 `overall-design.md`（仅剩 1 个有效业务仓时严禁生成）；同步修复 `state.rs:20327`（`dispatch_critic_block_revision`）、`state.rs:28245`（`build_plan_bundle_mode_brief`）、`hub.rs:7969`（`dispatch_design_critic`）及 `openspec.rs:2171/3192/3309` 在单仓时硬编码提及 `overall-design.md` 的缺陷。
   - 卸载冗余仓降为单业务仓后若剩余唯一业务仓变更目录仍存在旧 `overall-design.md`，不静默删除：在 `design_view.rs` 顶部提示区展示明确提示与一键删除入口（经 `state.rs` 删除并刷新快照/指纹），同时在后续单仓增量修订提示词指示 AI 若检出旧 `overall-design.md`，将有价值内容并入 `design.md` 后删除旧 `overall-design.md`。
5. **0 业务仓直接触发方案设计与 AI 探索发现仓库（5A）**：
   - 放开 `dispatch_openspec_plan_bundle_core`（`state.rs:22578-22591`）与 `trigger_paused_planning_resume`（`state.rs:7174-7183`）对「0 业务仓 + 项目存在未挂载候选仓」的硬拦截（仅在既无业务仓又无任何未挂载候选仓时拦截引导）；若 `proposal.md` 静态命中未挂载非参考候选仓，优先弹出 `PlanPrecheckPrompt` 横幅供用户一键「挂载并生成」或「跳过继续（交由 AI 探索识别）」，未命中直接放行。
   - `prepare_openspec_plan_bundle_dispatch_with_scope`（`openspec.rs:2359-2565`）新增 `is_zero_business_worktree` 探索分支（严禁回退写入 SpecHub 目录，修复 L2497 fallback 写 SpecHub 缺陷），并扩展 `can_auto_expand_to_multi`（L2158/L2374/L3158）为 `business_repos.len() <= 1 && business_repos.len() + candidate_repos.len() >= 2 && auto_mount_missing_repos`：自动补充模式下 AI 并行探索候选仓并用 `arbiter-ctl repo add` 挂载需改仓（同步 `--kind auto-mounted`，只读仓 `--kind reference`）后按最终有效仓数出齐方案；手动确认模式下 AI 探索后上报 `arbiter-ctl repo suggest --kind missing --pause`（严禁写方案），确认后自动续跑。
   - 更新 `design_view.rs:2184-2198` 0 业务仓提示为信息态引导文案，说明可直接点击「生成方案」由 AI 探索涉及仓库，也可点击「调整子仓」手动预选。

### 4.11 CLI 真实命令/协议探测模型列表与可搜索下拉选择（6A）
1. **底层真实探测引擎与持久化缓存（`crates/arbiter-plugin/src/models.rs` / `provider.rs` / `lib.rs`）**：
   - 新增 `models.rs` 并由 `lib.rs` 导出 `DiscoveredModel`、`ModelDiscoveryResult`、`ModelCache`、`discover_provider_models`、`load_model_cache`、`save_model_cache`。所有探测由 Rust 直连 `Command` stdio 管道（不走 Shell、零 Token、不写会话历史），复用 `usage.rs:907-1010` 路径解析、独立线程读取 stdout + `mpsc` + **10s 超时** + 收到结果或超时立即 `child.kill()`/`child.wait()` 回收：
     - `codex`：`codex app-server --listen stdio://`，发送 JSON-RPC `initialize`（`id: 1`）→ 收到 `id: 1` 响应后再发 `initialized` 通知与 `model/list`（`id: 2`）；
     - `claude`：`claude --print --verbose --output-format stream-json --input-format stream-json --no-session-persistence`（`env_remove("CLAUDECODE")`），发送 `control_request: initialize` 解析 `models`（将 `value == "default"` 映射为留空跟随 CLI 默认）；
     - `agy`：`agy models`；`cursor-agent`：`cursor-agent --list-models`；`grok`：`grok models`；`opencode`：`opencode models`；`aider`：`aider --list-models ""`。
   - `CliProvider`（`provider.rs:70-108`）新增 `#[serde(default)] pub models_cmd: Option<Vec<String>>`、`#[serde(default)] pub models_probe: Option<String>`、`#[serde(default)] pub models: Vec<String>` 兼容第三方自定义 CLI 与兜底列表；持久化缓存落盘至 `~/.arbiter/model-cache.json`（按 `provider_id` 存储 `{ models, updated_at_unix }`，TTL 600s）。
2. **后台异步去重刷新与三处可搜索下拉接入（`state.rs` / `modals.rs` / `swarm_view.rs` / `board/subbar.rs`）**：
   - `ArbiterApp` 维护内存模型缓存与 `model_discovery_inflight: HashSet<String>` 去重，打开下拉 0ms 秒出上次真实缓存、过期后台静默刷新、面板提供手动「刷新」按钮；超时或离线保留上次真实缓存不清空。
   - 抽取可复用可搜索模型 Popover（复用 `modals.rs:1084` `render_new_ws_base_branch_picker` 范式，支持 ID/名称多词即时过滤 350+ 项、置顶「跟随 CLI 默认」、无命中支持回车采用自定义模型 ID；无 `model_flag` CLI 保持禁用），覆盖：① `modals.rs:2226-2360` 替换 `global_stage_model_inputs` 纯文本输入；② 打通 `state.rs:7504-7596` `spawn_terminal_auto_with_model` / `spawn_terminal_with_role_and_model` 至 `hub.spawn_terminal_with_stage(..., model_override)`，将 `swarm_view.rs:290-355` 顶部 `+ Agent ▾` 升级为可展开选 CLI + 可搜索模型启动 Popover；③ 扩展 `BoardSessionChoice::NewSession { provider_id, model }` 透传 `StageDispatchOverride::TempProvider { provider_id, model }`，在 `board/subbar.rs:611-766` 看板新建会话选择器支持选 CLI 后同步下拉选模型。

### 4.12 Stop-Hook 权威忙闲状态机防抢跑与无 Hook 终端保活（7A）
1. **区分 Stop-Hook CLI、统一 `arbiter-ctl hook` 与补齐三厂商 Hook（`arbiter-ctl/src/main.rs` / `provider.rs` / `terminal.rs`）**：
   - 判定 `provider_has_stop_hook`（`agy`、`claude`、`cursor-agent`）并写入 `TerminalSpawnConfig.has_stop_hook` / `TermState.has_stop_hook`。
   - 扩展既有 `arbiter-ctl hook <event>` 子命令（`crates/arbiter-ctl/src/main.rs:1074-1122` `run_hook`），新增 `agy-pre-invocation | cursor-before-submit | pre-invocation | busy` 分支调用 `send_hook_state(&ws_id, AgentState::Busy)`，并保留既有 `agy-session-start` / `gemini-session-start` / `stop` / `notification` 分支；无论环境变量 `ARBITER_WORKSPACE_ID` / `ARBITER_AGENT_NAME` 是否存在（如在 Arbiter 外部终端独立运行时）均稳健向 stdout 输出合法 `{}`（exit 0，避免输出纯文本破坏 Cursor/AGY JSON Hook 解析）。
   - `provider.rs:545-592` `ensure_agy_bridge_plugin` 写入由 `ARBITER_WORKSPACE_ID` 守卫的 `PreInvocation` shell 命令（存在则执行 `"${ARBITER_CTL:-arbiter-ctl}" hook agy-pre-invocation`，否则 `printf '{}'`）与 `Stop` Hook；`provider.rs:1031-1064` `claude.toml` `session_config` 补齐 `UserPromptSubmit` → `arbiter-ctl notify-state busy`，并在 `load_providers`（`provider.rs:186-250`）补充老用户磁盘 `claude.toml` 自动合并迁移；`CursorPlugin`（`provider.rs:800-870`）同步写入并迁移 `beforeSubmitPrompt` 与 `stop` Hook（以 `ARBITER_WORKSPACE_ID` 守卫调用 `"${ARBITER_CTL:-arbiter-ctl}" hook cursor-before-submit` / `stop` 并确保输出 `{}`）。
2. **权威忙闲判定与提示符重绘/空回车/启动防死锁（`terminal.rs`）**：
   - `try_settle_idle`（`terminal.rs:1390-1422`）三类终端判定规则：
     - `self.provider_id == "shell"`：保持 `!has_children && elapsed >= Duration::from_millis(silence_ms)`（`2000ms`）；
     - `self.has_stop_hook == true`（`agy` / `claude` / `cursor-agent`）：**一律不校验 `has_active_children`**（无需因常驻 MCP Server / 包装子进程阻塞结算）：
       - `AgentState::Starting`：无条件静默 `elapsed >= Duration::from_millis(3500)` 即结算 `Idle`；
       - `AgentState::Busy`：正常 `Busy` 态（`ctrl_c_interrupt_at.is_none()`）**彻底禁止通过 PTY 静默盲猜置为 `Idle`**；当 `ctrl_c_interrupt_at == Some(ts)` 时，同样不校验 `has_active_children`，满足 `ts.elapsed() >= Duration::from_millis(3000) && elapsed >= Duration::from_millis(3000)` 即结算 `Idle` 并同步清零 `guard.ctrl_c_interrupt_at = None`（`set_explicit_state(AgentState::Idle)` 时亦清零 `None`），防止下次进入 `Busy` 后误消费旧时间戳提前判闲；
     - `self.has_stop_hook == false` 且 `self.provider_id != "shell"`（无 Hook AI CLI：`codex` / `gemini` / `opencode` / `grok` / `aider` 等）：
       - `AgentState::Starting`：沿用原短静默无条件兜底 `(!has_children && elapsed >= Duration::from_millis(silence_ms)) || elapsed >= Duration::from_millis(3500)`，防止常驻 MCP Server 或 npm/node 包装子进程导致首次启动卡死或空等 15s/30s；
       - `AgentState::Busy`：保留双阈值有限静默上限兜底 `(!has_children && elapsed >= Duration::from_secs(15)) || elapsed >= Duration::from_secs(30)`（无活跃直系子进程静默满 **15s** 结算 `Idle`；存在活跃直系子进程——含常驻 MCP Server、npm/node 包装子进程或无输出工具命令——时在 15s–30s 期间保活 `Busy`，静默满有限上限 **30s** 后兜底结算 `Idle`，并由 PTY 可见输出与任意非 `NotifyState` `arbiter-ctl` IPC 持续刷新 `last_output_at` 重置静默计时），彻底消除常驻子进程永久假忙死锁。
   - PTY 读线程（`terminal.rs:1088-1097`）与键盘提交（`terminal.rs:1433` `write_user_input_ex(..., is_submit)`）：在 `terminal.rs:1088-1097` 的两处分支统一收紧为 `else if !has_stop_hook && guard.state != AgentState::WaitingApproval && visible_change`，即对 `has_stop_hook == true` 的 CLI 收到 PTY 可见字节**仅刷新 `last_output_at`（并执行审批正则检测），严禁将 `Starting` 或 `Idle` 翻为 `Busy`**（彻底杜绝 `agy`/`claude`/`cursor-agent` 首次启动输出欢迎横幅时由 `Starting` 翻入 `Busy` 并因无 Stop Hook 响应永久死锁）；同时人类在 `Idle` 态按键盘提交（`write_user_input_ex(..., true)`）**仅允许 `WaitingApproval -> Busy`**，杜绝在终端空回车或输入 `/help`、`/clear` 等本地命令无响应 Hook 时永久卡死在假 `Busy` 状态；真实 `Idle -> Busy` 仅允许由 Arbiter 主动注入（`inject_bracketed_paste`）或原生前置钩子（`NotifyState::Busy` / `arbiter-ctl hook`）触发。
   - **全部入 `Busy` 路径统一复位时间戳**：`inject_bracketed_paste`（`terminal.rs:1609`）、`set_explicit_state(AgentState::Busy)`（`terminal.rs:1329`，同时刷新 `last_output_at`）、`write_user_input_ex` 的 `WaitingApproval -> Busy`（`terminal.rs:1439`）以及无 Hook CLI `touch_ipc_activity` 的 `Idle -> Busy` **统一清零 `ctrl_c_interrupt_at = None` 与 `stop_idle_at = None`**；`write_user_input_ex`（`terminal.rs:1433`）检测 `bytes.contains(&0x03)` 记录 `ctrl_c_interrupt_at = Some(Instant::now())` 以启用短静默回退 `Idle` 兜底。
3. **双路径 1s 缓冲串行出队、IPC 保活与「立即投递」逃生阀（`terminal.rs` / `hub.rs` / `swarm_view.rs`）**：
   - `handle_ipc`（`hub.rs:2314`）与 `terminal::touch_ipc_activity`：泛化 IPC 保活逻辑**严格排除全部 `IpcRequest::NotifyState { .. }`**（防止覆盖 `NotifyState::WaitingApproval`、`Idle`、`Exited` 等显式上报状态）。对其余任意非 `NotifyState` 的 `arbiter-ctl` IPC 请求（均跳过 `provider_id == "shell"`、`AgentState::Exited` 与 `AgentState::WaitingApproval`）：
     - 若 `has_stop_hook == true`（`agy` / `claude` / `cursor-agent`）：**仅在当前已处于 `AgentState::Busy` 时刷新 `last_output_at = Instant::now()`**，**严禁将 `Idle`（或 `Starting` / `WaitingApproval`）翻为 `Busy`**，彻底防止只读/手工 `arbiter-ctl` 调用在无 Stop Hook 响应时引发假 `Busy` 死锁；
     - 若 `has_stop_hook == false`（无 Hook CLI）：刷新 `last_output_at = Instant::now()` 并在 `Idle` 态保活切回 `Busy`（并清零 `ctrl_c_interrupt_at = None` 与 `stop_idle_at = None`，由无子进程 15s / 有子进程有限上限 30s 静默兜底回落）。
   - `ManagedTerminal` 新增 `pub fn is_in_stop_idle_grace(&self) -> bool`（校验 `stop_idle_at` 距今未满 **1s** 缓冲）；`inject_bracketed_paste` 立即清除 `stop_idle_at = None` 与 `ctrl_c_interrupt_at = None` 防止残留。
   - `IpcRequest::NotifyState { state: Idle }`（`hub.rs:2596`）记录 `stop_idle_at = Some(Instant::now())`；**同时在 `start_scheduler_loop`（`hub.rs:439-506`）与主动投递入口 `deliver_or_enqueue_locked`（`hub.rs:1678-1682`，`human_sender` 与非人类双分支统一校验 `!term.is_in_stop_idle_grace()`，即 `let can_inject_now = !term.is_in_stop_idle_grace() && if human_sender { term.agent_state() != AgentState::Starting } else { term.agent_state() == AgentState::Idle && !term.is_in_user_typing_cooldown() };`）强制拦截**——若目标 Stop-Hook CLI 仍处于 `Stop -> Idle` 1s 缓冲期内，无论自动接力还是看板人工点击均必须入队 `ws.inboxes` 等待调度器出队，待缓冲满 1s 后严格串行出队 **1 条**消息并由 `inject_bracketed_paste` 置 `Busy` 且清 `stop_idle_at`/`ctrl_c_interrupt_at`，彻底封堵 `NotifyState::Idle` 瞬间直投抢跑。
   - 新增 `force_deliver_next_queued(ws_id, agent_name)` 单条立即投递接口（避免多条并发 180ms `\r` 粘连），并在 `swarm_view.rs:459-500` 当 `queued_messages > 0` 时展示队列横条与 **「立即投递」** 人工逃生阀。

### 4.13 移除 OpenSpec 与协同提示词强制写/跑单测指令及规则优先级声明（8A）
- 清理 `crates/arbiter-plugin/src/openspec.rs`（`L1732`、`L2039`、`L2321`、`L2415`、`L2592–L2593`、`L2700`、`L2702`、`L2707`、`L2722`、`L2724`、`L3625`）、`crates/arbiter-swarm/src/hub.rs`（`L1879`、`L1981`、`L5368`、`L6364`）与 `crates/arbiter-swarm/src/protocol.rs`（`L82`）中的“写单测 / 跑单测 / 单元测试 / 测试验证”强推语句；
- 统一改为仅要求跑通编译与静态校验，**明确约定未明确要求时不新增测试类、不执行测试方法、编译默认跳过测试**；`tasks.md` 规范禁止拆出单测任务或将执行测试方法写入验证条件；`test-plan.md` 定位为验收/手工/接口自测场景；在提示词模板顶部显式声明「用户全局规则与仓库规则优先级高于 Arbiter 内置流程模板」。

### 4.14 看板全链路状态机根因治理（9A）
1. **`design_sync_in_progress` 纯内存化（`flow.rs` / `hub.rs`）**：`FlowRuntimeOverlay::design_sync_in_progress`（`flow.rs:608`）增加 `#[serde(skip)]`，同时在 `load_overlay_disk`（`hub.rs:4346`）冷启动强制复位 `loaded.design_sync_in_progress = false`，彻底消除重启/崩溃后磁盘残留锁死 `reconcile_design_docs_sha256_on_refresh`、挑刺秒清与自动回流停摆。
2. **解除 `active_workspace_id` 早退、`last_ui_meta` 分桶与活跃/后台工作区职责分流（`state.rs:3801-4109`）**：
   - 解除 `state.rs:3866` `let Some(ws_id) = app.active_workspace_id else { return; };` 对后台工作区的早退阻塞：每轮收集 `poll_ws_ids`（汇总 `board_dispatch_state`、`board_req_dispatch_state`、`board_apply_dispatch_state` 全部 key 与 `app.active_workspace_id`（若 `Some`），去重）。
   - 将 `last_ui_meta` 升级为 `HashMap<WorkspaceId, Vec<(String, AgentState, String, Option<String>)>>`，切换工作区时不再执行 `last_ui_meta.clear()`（仅惰性清理既非活跃工作区又不在任何派发槽位中的陈旧 key）。
   - **活跃工作区 vs 后台工作区严格分流**（守住 `refresh_openspec_snapshot` 单工作区全局变量边界 `openspec_snapshot`/`openspec_loading`/`openspec_refresh_seq`）：
     - **活跃工作区（`Some(ws_id) == app.active_workspace_id`）**：保留全量 UI 行为（剪贴板监听、终端局部重绘 `last_term_revs`、三槽位 `seen_busy`、`last_ui_meta[ws_id]` 终态变化检测与单工作区 `app.refresh_openspec_snapshot(cx)`、`check_dispatch_poll` 清理及 `check_tasks_poll`）。
     - **非活跃后台工作区（`Some(ws_id) != app.active_workspace_id`）**：**严禁调用 `app.refresh_openspec_snapshot(cx)`**（绝不污染当前活跃工作区全局快照字段），仅执行工作区级状态维护——维护三槽位 `seen_busy`、更新 `last_ui_meta[ws_id]`（元数据变化时 `cx.notify()` 刷新侧栏状态点）、在 `check_dispatch_poll` 中执行三槽位超时/退出清理（写盘方案 `agent_exited` 时移除 `board_dispatch_state`、`auto_replan_in_flight`、复位 `flow_set_design_sync_in_progress(ws_id, false)` 并登记 `aborted_plan_reconcile_guard.insert((ws_id, skey), None)`；同步修复 `L4029` 透传真实 `overlay.design_sync_in_progress` 及 `L4059` 走 `should_clear_proposal_finalize_dispatch`）；正常写盘完成保留槽位直至切回。
     - **切回工作区自动闭环**：用户经 `select_workspace`（`state.rs:4629` 无条件触发 `self.refresh_openspec_snapshot(cx)` 且保留 `aborted_plan_reconcile_guard` 与三槽位）切回原后台工作区时，当帧在单工作区上下文中完整执行 `clear_plan_dispatch`、`aborted_plan_reconcile_guard` `Some(None)` 定格、方案对账与自动挑刺/回流衔接。
3. **外部互审 `merge` 强制拦进 `Review`、`Review` 态幂等、自审互斥过滤与提示词对齐（`flow.rs` / `hub.rs` / `openspec.rs`）**：`merge_openspec_tasks_with_revision_ex`（`flow.rs:964`）新增 `external_code_review: bool` 参数并返回 `MergeTasksOutcome { changed, newly_intercepted, revert_done_keys }`（`hub.rs:4690` 与 `L7261` 透传 `cfg.external_code_review` 且均仅对 `newly_intercepted` 写时间线事件、对 `revert_done_keys` 调用 `update_workspace_task_done_state(..., false)` 还原 `tasks.md`）：① 入口先清理与 `clean_assignee` 冲突的脏 `prev.reviewer = None` 并计算 `independent_rev = effective_rev.filter(|r| clean_assignee != Some(*r))`，严禁自审赋权或误拦；② 既已处于 `prev.status == SwarmTaskStatus::Review` 时无论 `default_reviewer` 是否为 `None` 或外部互审是否关闭，二次同步恒幂等保持 `Review` 绝不跌回 `Done` 并纳入 `revert_done_keys` 还原误勾 `[x]`（不重复追加事件）；③ 开启外部互审（`external_code_review == true`）或存在合规非自审 `independent_rev` 时，非人工任务在 `tasks.md` 被勾 `[x]` 一律强制拦进 `Review`（`reviewer = independent_rev.map(str::to_string)`、`review_delivered = false`）并还原 `[ ]`，严禁直达 `Done`；修订 `openspec.rs:2700, 2722` 外部互审提示词契约：开发 Agent 完成后仅执行 `arbiter-ctl spec submit`，严禁预先手改 `[x]`，统一由 `arbiter-ctl spec approve` 勾选 `[x]` 消除双向抢写闪烁。
4. **人工任务变体识别与 AI 占坑自动自愈（`flow.rs` / `hub.rs`）**：`is_manual_acceptance_task`（`flow.rs:1146`）扩展为不区分大小写匹配 `[人工`、`【人工`、`[手动`、`【手动`、`[manual`（覆盖 `[人工/DBA]`、`[人工/联调]`、`[人工/运维]` 等变体）；在 `hub.rs` `load_overlay_disk`、`flow_claim_task`（`L5522`）、`flow_dispatch_task`（`L5160`）及 `merge_openspec_tasks_with_revision_ex` 拦截 AI 认领/派发人工任务，并对存量误派给 AI 的人工 `Doing` 任务自动自愈回退为 `Todo`（清空 `assignee`、`reviewer`、`stop_hook_hint`）。
5. **协同 7A 收口派发防误消与 `mark_stop_hook_hint_locked`**：配合 7A 消除 3.5s 静默误判 `Idle`，彻底杜绝 `dispatch_cooldown_ready` / `should_clear_critic_dispatch` / `should_clear_proposal_finalize_dispatch` / `should_clear_apply_dispatch` 提前清掉派发横幅/蓝点与 `mark_stop_hook_hint_locked` 假停滞。

### 4.15 「交付」一等公民主 Tab 与全宽双栏工作区重构（v8 新增）
1. **顶栏 5 主 Tab、`BoardSubView::Deliver` 与状态收敛（`state.rs` / `board/mod.rs` / `main.rs` / `ui_tokens.rs`）**：
   - `BoardSubView` 新增 `Deliver` 变体，看板顶栏扩展为 5 个一等纯文字主 Tab（`需求 | 方案 | 开发 | BUG | 交付`），`DeliverScope::from_board_sub_view` 补齐 `BoardSubView::Deliver => Self::All`。
   - 第 5 主 Tab `board-tab-deliver` 承接常规态 `交付` / `交付 ({deliver_count})`（`deliver_count > 0` 显示紧凑计数且不压字）与可归档就绪态绿色对勾 + `可归档` 胶囊（复用 `is_overlay_archived` / `is_archive_ready_hint` 纯函数判定）；点击 `board-tab-deliver` 统一调用 `this.open_deliver_board_view(archive_ready_hint, cx)`，当已停留在 `BoardSubView::Deliver` 的 `DeliverDrawerTab::StageDeliver` 子页且 `archive_ready_hint == true` 时仍须放行切入 `DeliverDrawerTab::Archive`（不可被通用 Tab 循环的 `if this.active_board_sub_view() != view` 提前短路）；彻底移除顶栏右侧 `deliver_control` 独立抽屉按钮及 `h_resizable("board-main-deliver-split")` 右侧窄抽屉容器。
   - 顶栏右侧 `primary_cta`（`board/mod.rs`）在 `BoardSubView::Deliver` 分支始终降为唯一次级按钮 **「刷新状态」**（`board-primary-deliver-refresh`），不再随「阶段交付 / 归档收尾」子页切换为主 CTA；同时删除 `subbar` `right_slot` 中重复的刷新按钮（避免双刷新按钮并存），将全页唯一主 CTA **「执行归档 / 顺序归档」**（`drawer-archive-run-all`）严格保留在步骤 2「OpenSpec 归档 & 知识沉淀」卡片标题栏（`deliver_drawer.rs:2207`）；同步更新「开始执行」全部完成禁用 Tooltip 为 `"全部任务已完成，可切至「交付」页归档收尾"`。
   - `board/mod.rs:1319` 空变更渲染守卫补充 `&& cur_sub_view != BoardSubView::Deliver`，放行空变更与 `Scratch` 模式直接访问「交付」Tab。
   - `deliver_drawer.rs` 导出 `pub(crate) fn mark_deliver_view_initialized(ws_id: Uuid)`；`state.rs` 新增 `board_prev_sub_view_before_deliver: HashMap<WorkspaceId, BoardSubView>`、`open_deliver_board_view(&mut self, focus_archive: bool, cx: &mut Context<Self>)`（先记忆非 `Deliver` 来源 Tab、按来源推导默认 `DeliverScope` 并调用 `mark_deliver_view_initialized(ws_id)` 防止首次渲染覆盖为 `All`；`focus_archive == true` 定位 `DeliverDrawerTab::Archive` 并刷新 `archive_modal_confirm_step`、`refresh_diffs`、`refresh_openspec_snapshot`）与 `toggle_deliver_board_view(&mut self, cx: &mut Context<Self>)`（`⌘D` 在「交付」Tab 与上一主 Tab 间往返切换）。
   - `deliver_drawer.rs:105-165` `ensure_drawer_initial_state` 在首次切入未初始化时按 `app.board_prev_sub_view_before_deliver.get(&ws_id)`（通过 `DeliverScope::from_board_sub_view`）推导默认作用域而非无条件覆写为 `DeliverScope::All`。
   - **异步推送上下文同步前置捕获（`state.rs:21162/21301/21438` & `25213/25267-25303`）**：新增内部枚举 `PushOrigin { Archive, StageDeliver(DeliverScope), Other }`。触发批量推送 `push_workspace_repos`（`state.rs:25213`，除 `deliver_drawer.rs:2590` 外亦被 `code_view.rs:714` `MainTab::Code` 与 `diff_view.rs:58, 669` `MainTab::Diff` 调用）时，**必须在调用 `run_git_batch_async` 之前同步前置捕获 `push_origin`，且必须同时校验 `self.active_tab == MainTab::Board && self.active_board_sub_view() == BoardSubView::Deliver`**（即仅当 `in_deliver_view` 为真时，若 `self.deliver_drawer_tab == DeliverDrawerTab::Archive` 记 `PushOrigin::Archive`，否则记 `PushOrigin::StageDeliver(self.deliver_modal_scope)`；不在看板「交付」主 Tab 时一律记 `PushOrigin::Other`），异步回调（`L25267-25303`）改为 `match push_origin` 完整覆盖 `Archive`（置 `archive_irreversible_executed = true` / `ArchivedPushed` + 写 `"archive"` 事件）与 `StageDeliver(captured_scope)`（按 `captured_scope` 写对应阶段交付事件）两条分支，而 `PushOrigin::Other` 不得修改归档态也不得向 `overlay.stage_history` 写入 `"archive"` 或阶段交付事件；触发单仓提交/推送 `deliver_repo_with_selection_inner`（`state.rs:21162`，由 `L21142` `deliver_repo_with_selection` 调用）时，同样**在调用 `cx.spawn`（`L21301`）之前按上述 `in_deliver_view` 双条件同步前置捕获 `push_origin`**（`L21438-21444` 改判 `push_ok && matches!(push_origin, PushOrigin::Archive)`，`DeliveryRecord.scope` 沿用已同步捕获的 `scope_key`），彻底禁止在异步回调内重读瞬时 UI 状态，既确保推送途中切换 Tab 不丢失归档/阶段交付上下文，也防止从「交付」跳至代码页或 Diff 页发起普通推送时误写归档或阶段交付事件。
   - 彻底清理旧抽屉字段、同步跨工作区/变更复位并收口关联引用：`state.rs` 移除 `deliver_drawer_open`（含 `L2110`/`L3486`/`L5434`），`L21438-21444` 与 `L25267-25284` 改判上述同步前置捕获结果；因 `deliver_drawer_tab`（`state.rs:2112`）为全局单值字段，必须在 `select_workspace`（`ws_changed` 分支，`state.rs:4591` 附近）、`switch_flow_to_change`（`state.rs:14147` 附近）与删除工作区空回退分支（`state.rs:5434`，替换原 `deliver_drawer_open = false`）同步复位为 `DeliverDrawerTab::default()`，并在 `switch_flow_to_change`（`state.rs:14147`）与工作区删除清理块（`state.rs:5400-5416`）调用 `board_prev_sub_view_before_deliver.remove(&ws_id)`（/`&wid`），防止跨工作区或切变更后误落入「归档收尾」或残留旧来源 Tab；`main.rs:825` `⌘D` 改为调用 `toggle_deliver_board_view`、`L1048/L1125-1126` 移除 `Esc` 关闭抽屉分支（`Esc` 不关闭主 Tab）；`ui_tokens.rs:29` 移除 `DELIVER_DRAWER_DEFAULT_W`；`deliver_drawer.rs:226` 移除 `×` 关闭按钮、`L1491/L1666` 跳转 Diff 预览移除 `deliver_drawer_open = true`（依赖 `board_sub_views` 持久化保持返回看板仍停留在「交付」Tab）。
2. **全宽「阶段交付 / 归档收尾」双栏主工作区重构（`board/deliver_drawer.rs` / `board/subbar.rs`）**：
   - 原地重构 `board/deliver_drawer.rs`（导出 `render_deliver_view` 接入 `board/mod.rs`），克制文件重命名以控制无关 diff；复用 `subbar::render_board_subbar` 36px 二级子导航栏承载 `阶段交付` | `归档收尾`（右侧 `right_slot` 仅承载轻量模式/结项摘要，不再重复放置刷新按钮），替换原抽屉头与 Segmented Bar。
   - **「阶段交付」全宽双栏布局**：顶部保留 5 档作用域过滤条与紧凑状态摘要；左栏（约 `340px–380px`，可独立滚动）承载一致性雷达、`render_local_requirement_banner`、唯一收口本地自检区 `render_drawer_checks_fold`（完整保留所有 `FlowCheckKind::Manual` 自检项）与底部交付记录时间轴 `render_delivery_timeline_fold`；右主工作区（`flex_1`，可独立滚动）承载全宽仓库与单文件精确复选卡片 `render_deliver_repo_card`，充分释放文件路径、提交说明与操作按钮横向空间。
   - **「归档收尾」全宽双栏布局**：顶部按需展示外部不可逆状态全宽提醒条；左栏（约 `360px–400px`，可独立滚动）承载 `1. 结项核对清单`（含 `resolve_validate_report_for` 统一校验状态、Bug 软提示与「切回阶段交付」）；右主工作区（`flex_1`，可独立滚动）承载 `2. OpenSpec 归档 & 知识沉淀`、`3. 归档分支与 MR 确认` 与 `4. Worktree 清理收尾`。

### 4.16 LSP 语言服务按语言独立并发安装/升级/卸载与状态隔离（`lsp_installer.rs` / `lsp_registry.rs` / `state.rs` / `lsp_ui.rs`；v9 新增）
1. **Node 系物理隔离目录拆分与旧目录向后兼容（`crates/arbiter-index/src/lsp_installer.rs`、`crates/arbiter-index/src/lsp_registry.rs`、`crates/arbiter-index/src/lib.rs`）**：
   - 新增辅助函数并经 `lib.rs` 导出 `pub fn lsp_node_managed_dir(arbiter_home: &Path, lang_id: LspLangId) -> Option<PathBuf>`，映射 `TypeScript -> tools/lsp/node/typescript`、`Vue -> tools/lsp/node/vue`、`Php -> tools/lsp/node/php`、`Python -> tools/lsp/node/python`；`lsp_managed_dir_for_lang` 将 `TypeScript | Vue | Php` 切换至 `node/<lang>`，而 `LspLangId::Python` 保持返回 `tools/lsp/python`（兼容 `read_python_venv_version`）；同步更新 `default_install_hint` 描述为各自独立隔离目录。
   - `lsp_managed_bin_dirs` 按**新隔离目录优先、存量共享目录兜底**顺序拼接：`node/typescript/node_modules/.bin`、`node/vue/node_modules/.bin`、`node/php/node_modules/.bin`、`node/python/node_modules/.bin` 排在前面，随后保留存量 `node/node_modules/.bin`，再接 `go/bin`、`python/bin`、`rust/bin`、`clangd/bin`。
   - **路径前缀包含守卫与版本读取（`lsp_registry.rs:1748-1771`）**：因 `tools/lsp/node/<lang>` 是 `tools/lsp/node` 的子目录，`is_path_under(p, &legacy_node_dir)` 对新目录恒返回 `true`，故 `read_npm_package_version_for_bin` 必须先判 `lsp_node_managed_dir(arbiter_home, lang_id).join("node_modules")` 的 `is_path_under(bin_path, &new_node_modules)` 守卫，再判 `lsp_managed_root(arbiter_home).join("node/node_modules")` 的 `is_path_under(bin_path, &legacy_node_modules)` 守卫（两条分支各自保留 `is_path_under` 防系统外部二进制如 `/usr/local/bin/vtsls` 误读托管目录 `package.json` 版本），最后沿用 `.bin` 父目录与 `canonicalize` 兜底。
   - **`plan_node_lang`（`lsp_installer.rs:745`）与 `plan_python`（`lsp_installer.rs:853`）严格卸载顺序及升级后残留防复活**：`Install` 与 `Upgrade` 统一写入新隔离目录 `node/<lang>`（`mkdir -p` + `npm --prefix <new_node_dir> install --no-save <pkg>@latest`）；`Uninstall` 必须严格先判 `new_node_dir` 再判 `legacy_node_dir.join("node_modules")`：
     1. **`plan_node_lang`**：① 先判 `probe.resolved_command.as_deref().is_some_and(|p| is_path_under(p, &new_node_dir))`（或 `probe.resolved_command.is_none() && (new_node_bin.is_file() || new_node_dir.exists())`）→ 走 `rm -rf <new_node_dir>`（Windows 提供 `Remove-Item -Recurse -Force` 指引）；② **旧共享 `node/` 升级至 `node/<lang>` 后再卸载防“卸载成功却降级复活”策略**：命中 `new_node_dir` 时同步检查 `legacy_node_bin`（`tools/lsp/node/node_modules/.bin/<bin>`）是否存在——若存在且 `env.npm` 可用，在同一卸载脚本中先 `rm -rf <new_node_dir>` 再串接 `<npm> --prefix <legacy_node_dir> uninstall <pkg>`（`command_preview` 与 Windows 指引同步体现），一键清净双处且不误删旧目录其他语言；若 `legacy_node_bin` 存在但缺少 `env.npm`，仍执行 `rm -rf <new_node_dir>` 并在输出提示旧共享目录仍有残留、重探后可补装 `npm` 进行二次卸载；③ 再判 `probe.resolved_command.as_deref().is_some_and(|p| is_path_under(p, &legacy_node_dir.join("node_modules")))`（或 `probe.resolved_command.is_none() && legacy_node_bin.is_file()`）→ 保留 `npm --prefix <legacy_node_dir> uninstall <pkg>`（严禁 `rm -rf <legacy_node_dir>` 误删同目录其他语言）；④ 其余走 `external_uninstall_blocked_plan`。
     2. **`plan_python`**：严格按 `from_new_node`（`is_path_under(p, &new_node_dir)` 或 `resolved_command.is_none() && new_node_bin.is_file()`，同样支持上述 `legacy_node_bin` 残留协同清理/提示）→ `from_legacy_node`（`!from_new_node` 且 `is_path_under(p, &legacy_node_dir.join("node_modules"))` 或 `resolved_command.is_none() && legacy_node_bin.is_file()`，走 `npm --prefix <legacy_node_dir> uninstall basedpyright`）→ `from_venv`（`!from_new_node && !from_legacy_node` 且 `is_path_under(p, &py_dir)` 或 `resolved_command.is_none() && py_dir.exists()`，走 `rm -rf <py_dir>`）→ `external_uninstall_blocked_plan`，确保 `resolved_command == None` 时严格按 `new_node_bin -> legacy_node_bin -> py_dir` 顺序兜底。
2. **按 `LspTaskKey` 分桶并发、主线程双向增量合并与防脏写/倒灌（`lsp_installer.rs`、`lsp_registry.rs`、`crates/arbiter-index/src/lib.rs`、`crates/arbiter-app/src/state.rs`）**：
   - `lsp_registry.rs` 定义并经 `lib.rs` 导出 `pub fn probe_single_lsp_language(arbiter_home: &Path, cfg: &MultiLspConfig, lang_id: LspLangId) -> LanguageProbeStatus`；`lsp_installer.rs` 定义并经 `lib.rs` 导出 `pub fn probe_and_check_single_lsp_update(arbiter_home: &Path, cfg: &MultiLspConfig, probe: &LanguageProbeStatus, force_remote: bool) -> Option<LspVersionStatus>`（内部复用 `prepare_language_check_plan` / `evaluate_remote_version_result` 并落盘单语言结果）与 `pub fn save_cached_lsp_version_statuses(arbiter_home: &Path, statuses: &HashMap<LspLangId, LspVersionStatus>)`；保留 `probe_and_check_lsp_updates` 全量入口。
   - 将 `save_cached_lsp_version_statuses`（`lsp_installer.rs:1487`）升级为全局 `static VERSION_CACHE_IO_LOCK: OnceLock<Mutex<()>>` 保护下的原子增量合并：持锁读取磁盘既有 `lsp_version_status.json` → 按键合并本次更新的 `LspLangId -> LspVersionStatus` → 写入唯一临时文件 `{LSP_VERSION_CACHE_FILE}.tmp.{pid}.{atomic_u64_seq}` → 原子 `rename` 覆盖，彻底杜绝并发写盘撞名（`EEXIST`/半截 JSON）与互相丢语言条目（对 `probes` 为空或子集传入 `probe_and_check_lsp_updates` 同样安全合并，不擦除未传语言）。
   - 在 `state.rs` 定义可哈希任务键 `LspTaskKey`（`Lang(LspLangId)` / `JavaJdk21`）与单目标回传补丁 `LspTaskConfigPatch`，将 `ArbiterApp` 原全局单槽字段重构为：
     - `pub lsp_tasks_busy: HashMap<LspTaskKey, (String, String)>`
     - `pub lsp_task_logs: HashMap<LspTaskKey, (bool, String, String)>`
     - `pub lsp_last_failed_cmds: HashMap<LspTaskKey, (String, String)>`
     - `pub lsp_env_probing: bool`（独立承载「一键重探本机 Shell 环境」，彻底删除原 `lsp_batch_upgrade_queue`）
     - `pub lsp_lang_result_epoch: HashMap<LspLangId, u64>`（单任务/JDK 21 提交新鲜探测与版本结果时递增对应语言 epoch，供长耗时全量检查回写防倒灌校验）
     - `pub java_lsp_check_seq: u64`（单调递增代际号，配合 `refresh_java_lsp_status_inner(force: bool, cx)` 作废旧探测，消除 `select_java_home_override`（`state.rs:8611`）与 `select_jdtls_bin_override`（`state.rs:8843`）强行重置 `self.java_lsp_checking = false` 导致的单飞破坏与旧探测倒灌）
     - 4 个职责正交忙碌辅助方法 + 2 个标识符/徽标辅助方法：`busy_lsp_langs(&self) -> HashSet<LspLangId>`（所有忙碌 `Lang(l)`，且 `JavaJdk21` 忙碌时同步纳入 `LspLangId::Java`，专供探测与更新检查跳过）；`busy_direct_lsp_langs(&self) -> HashSet<LspLangId>`（仅提取 `LspTaskKey::Lang(l)`，专供 `collect_batch_upgrade_langs` 排除忙碌语言，避免 `JavaJdk21` 忙碌误阻滞 `jdtls` 一键升级）；`is_lsp_lang_busy(&self, lang: LspLangId) -> bool`（等价 `busy_lsp_langs().contains(&lang)`，**仅用于左栏微标与右栏聚合状态展示**）；`is_lsp_task_busy(&self, key: &LspTaskKey) -> bool`（精确校验 `lsp_tasks_busy.contains_key(key)`，供同目标防重入与全部操作按钮禁用态绑定）；`LspTaskKey::id_slug(&self) -> &'static str`（`Lang(l) => l.id_str()`，`JavaJdk21 => "java-jdk21"`，用于参数化 GPUI ElementId）；`lsp_lang_log_badge(&self, lang: LspLangId) -> Option<bool>`（对 Java 同时聚合 `Lang(Java)` 与 `JavaJdk21` 日志状态，**失败优先于成功**）。
   - `request_lsp_uninstall` / `confirm_lsp_uninstall` / `run_lsp_install_action` / `run_java_lsp_action` 均改为仅校验目标 `LspTaskKey` 是否在 `lsp_tasks_busy` 中（`install_jdk21` 对应 `LspTaskKey::JavaJdk21`，`jdtls` 相关操作对应 `LspTaskKey::Lang(LspLangId::Java)`），同目标防重入并提示，异目标（含 `Lang(Java)` 与 `JavaJdk21` 之间）完全并行；`select_jdtls_bin_override`（`state.rs:8810`）入口校验 `if self.is_lsp_task_busy(&LspTaskKey::Lang(LspLangId::Java))` 直接提示返回，`select_java_home_override`（`state.rs:8559`）入口校验 `if self.is_lsp_task_busy(&LspTaskKey::JavaJdk21)` 直接提示返回（且仅在 `!self.is_lsp_task_busy(&LspTaskKey::Lang(LspLangId::Java))` 时调用 `restart_active_java_lsp_async`），两者均移除原强行重置 `self.java_lsp_checking = false` 并改调 `refresh_java_lsp_status_force(cx)`（经 `java_lsp_check_seq` 作废旧探测）；且启动任意安装或升级任务（含 `run_lsp_install_action`、`execute_lsp_plan_task` 与 `run_java_lsp_action` 的 `install_jdtls`/`upgrade_jdtls`）时自动清理同语言的陈旧 `pending_uninstall_lsp`。
   - **主线程单目标增量合并、重读磁盘配置防快照陈旧、双向 `java_lsp_status` 合并与消除 Lost Update**：
     - `execute_lsp_plan_task`（`state.rs:9190-9278`）与 `run_java_lsp_action`（`state.rs:9615-9678`）在后台线程**严禁**克隆整份 `MultiLspConfig` / `JavaLspConfig` 并调用 `save_multi_lsp_config` / `save_java_lsp_config`；在后台 `run_provider_shell_task` 成功后、`set_extra_search_paths(collect_search_paths())` 之后、执行 `probe_java_lsp_env` / `probe_single_lsp_language` / `probe_and_check_single_lsp_update` 之前，**MUST 从磁盘重新加载 `load_java_lsp_config(&home)` 与 `load_multi_lsp_config(&home)`**（同步 `latest_multi_cfg.java.java_home` / `jdtls_bin`）再在内存中叠加本任务局部变更后进行探测，防止并发先完成的 `install_jdk21` 或用户「保存配置」落盘新配置后，后完成的 `install_jdtls` 沿用启动时旧快照（如 JDK 17）误探 `installed: false` 写脏 `lsp_probe_statuses[Java]`；`execute_lsp_plan_task(Java)` 后台仅探测性返回 `clear_selected_java_home: bool` 标志，严禁直接写盘清空；**`run_java_lsp_action("install_jdk21")` 不改变 `jdtls` 版本，后台 MUST 跳过/移除 `probe_and_check_single_lsp_update`（及 `probe_and_check_lsp_updates`）调用，绝不写盘 `lsp_version_status.json` 也不覆写 `app.lsp_version_statuses[Java]`**（仅 `install_jdtls` / `upgrade_jdtls` / `execute_lsp_plan_task` 更新版本缓存），彻底防止在 `Lang(Java)` 替换 `jdtls` 期间把 `NotInstalled` 写脏磁盘缓存。
     - 主线程在 `this.update` 中基于最新 `app.multi_lsp_config` 与 `app.java_lsp_config` 仅增量修改对应语言/JDK 字段、按需落盘并调用 `app.lsp.update_config(...)`（`execute_lsp_plan_task(Java)` 主线程清空 `selected_java_home` 前 MUST 复核 `!app.is_lsp_task_busy(&LspTaskKey::JavaJdk21)` 且 `app.java_lsp_config.selected_java_home.as_ref().is_some_and(|p| !p.exists())` 实时磁盘复检仍不存在才允许清空，防止 `JavaJdk21` 替换 `temurin-21` 瞬间误清；`execute_lsp_plan_task` 的 `Upgrade`/`Uninstall` 与 `run_java_lsp_action("upgrade_jdtls")` 同步清理该语言的 `lsp_synced_doc_versions` / `lsp_doc_versions`）；`run_java_lsp_action("install_jdk21")` 启动前记录 `started_java_epoch = self.lsp_lang_result_epoch.get(&LspLangId::Java).copied().unwrap_or(0)`，主线程应用 `selected_java_home` 补丁并调 `merge_java_lsp_status` 后，若 `!app.is_lsp_task_busy(&LspTaskKey::Lang(LspLangId::Java))` 且当前 `epoch == started_java_epoch` 则 `upsert_lsp_probe_status(fresh_probe)` 并递增 `epoch`，若 `epoch != started_java_epoch` 则不以旧 `fresh_probe` 覆写而是按最新配置触发一次轻量单语言刷新最终收敛（`Lang(Java)` 正在忙碌时绝不覆写 `lsp_probe_statuses[Java]` 与 `lsp_version_statuses[Java]`）。
     - 新增统一双向增量合并方法 `merge_java_lsp_status(&mut self, fresh: JavaLspEnvStatus)`：仅当 `!is_lsp_task_busy(&LspTaskKey::Lang(LspLangId::Java))` 时更新 `jdtls_installed`/`effective_jdtls`/`detected_jdtls`，仅当 `!is_lsp_task_busy(&LspTaskKey::JavaJdk21)` 时更新 `effective_jdk`/`detected_jdks`/`jdk_ready_for_jdtls`，任一侧允许时更新 `has_brew`，双侧均忙则保留原值。统一覆盖 `execute_lsp_plan_task`、`run_java_lsp_action`、`refresh_java_lsp_status`（`state.rs:8552`）、`refresh_lsp_shell_environment`（`lsp_ui.rs:3983`）与 `request_lsp_uninstall`（`state.rs:9000`），彻底消除 `Lang(Java)` 与 `JavaJdk21` 之间及后台探测回写时的双向覆写污染。
   - **发起前跳过忙碌语言、适应部分探测状态、防脏缓存与防旧检查倒灌**：
     - `check_lsp_updates_async`（`state.rs:8171-8206`）彻底废弃原 `probes.is_empty() || force_remote` 全空/全满假设；发起前捕获 `skip_langs = self.busy_lsp_langs()`、`started_epochs = self.lsp_lang_result_epoch.clone()` 与已有 `probes = self.lsp_probe_statuses.clone()`；后台按 `LspLangId::all()` 过滤 `!skip_langs.contains(&lang)` 逐语言构造 `effective_probes` 与 `newly_probed`（`force_remote == true` 时对全部非忙碌语言调 `probe_single_lsp_language(&home, &cfg, lang)` 写入两者；`force_remote == false` 时若 `probes` 已有该非忙碌语言则直接复用进 `effective_probes`，对缺失的非忙碌语言补调 `probe_single_lsp_language(&home, &cfg, lang)` 写入 `newly_probed` 与 `effective_probes`），若 `effective_probes.is_empty()` 直接返回空集合跳过检查，否则仅将 `&effective_probes` 传给 `probe_and_check_lsp_updates(&home, &cfg, &effective_probes, force_remote)`（既杜绝探测/写脏忙碌语言，又绝不漏检 `0 < probes.len() < 8` 缺失非忙碌语言）；主线程按 `lang_id` 经 `upsert_lsp_probe_status` 增量合并 `newly_probed` 与 `lsp_version_statuses`，合并前二次过滤当前 `app.busy_lsp_langs()` 并校验 `epoch == started_epochs[lang]`；若发现某些语言因单任务并发完成导致 `epoch` 已推进，则不覆写内存并以较新内存 `LspVersionStatus` 异步调用 `save_cached_lsp_version_statuses` 自愈磁盘缓存，防止长耗时旧检查倒灌覆盖。
     - `refresh_multi_lsp_probes`（`lsp_ui.rs:3938`）与 `refresh_lsp_shell_environment`（`lsp_ui.rs:3954`，仅受 `lsp_env_probing || java_lsp_checking` 守卫）同样在发起前即捕获 `skip_langs = self.busy_lsp_langs()` 与 `started_epochs`，后台仅对非忙碌语言调 `probe_single_lsp_language`（`refresh_lsp_shell_environment` 若双键均忙则跳过 `probe_java_lsp_env`），主线程按 `lang_id` 增量合并（二次过滤忙碌与 epoch）并走 `merge_java_lsp_status`。
     - `refresh_java_lsp_status`（`state.rs:8537`）经 `refresh_java_lsp_status_inner(force, cx)` 复用 `java_lsp_check_seq` 单调代际号，在 `Lang(Java)` 与 `JavaJdk21` 均忙时直接跳过，回调校验代际号匹配并改调 `merge_java_lsp_status`；`open_lsp_settings`（`state.rs:8163`）在 `!self.lsp_tasks_busy.is_empty()` 时严禁整表覆写 `self.lsp_version_statuses`，仅补齐缺失的非忙碌语言缓存条目；`ensure_probe_for_lang`（`state.rs:8952`）改调 `probe_single_lsp_language` 单语言 upsert 而非整表重探。
3. **并发「一键升级」、精确任务键按钮解除、Master-Detail 多任务可视化与 Homebrew 锁策略（`state.rs` / `lsp_ui.rs`）**：
   - 扩展 `collect_batch_upgrade_langs(statuses, cfg, busy_langs: &HashSet<LspLangId>)` 排除 `busy_langs` 中正在执行的语言；`run_lsp_batch_upgrade` 传入 `self.busy_direct_lsp_langs()`，遍历过滤后的可升级语言列表逐一调用 `self.run_lsp_install_action(lang_id, LspInstallAction::Upgrade, cx)` 独立并发派发，单语言前置检查失败或执行失败仅写入该语言的 `lsp_task_logs`/`lsp_last_failed_cmds` 而不中断其他语言升级。
   - **解除全局 `busy` 阻塞并拆分精确按钮禁用态**：顶栏「检查更新」仅禁用 `app.lsp_checking_updates`；顶栏「一键升级 (K)」传入 `app.busy_direct_lsp_langs()` 且仅禁用 `batch_k == 0 || app.lsp_checking_updates`（更新 Tooltip 为并发升级文案）；右侧「保存配置」完全解除 `busy` 禁用；调度设置页「一键重探本机 Shell 环境」仅禁用 `app.lsp_env_probing || app.java_lsp_checking`。**Hero 卡片（`lsp_ui.rs:1538-1607` 的「安装 / 一键安装 jdtls / 升级 / 卸载」）与高级配置（`lsp_ui.rs:2715-2751` 的「恢复自动探测 / 强制覆盖重装」）统一绑定精确任务键 `app.is_lsp_task_busy(&LspTaskKey::Lang(lang))`**（严禁绑定 `is_lsp_lang_busy(lang)`，确保 `JDK 21` 安装期间 `jdtls` 操作按钮完全可用）；`is_lsp_lang_busy(lang)` 仅用于左栏微标与右栏聚合状态展示；Java 专项区块 `java-jdtls-pick`（`L1827`）、`java-jdtls-auto`（`L1839`）与 `java-jdtls-chip`（`L1851-1894`，弱化禁用且禁点）统一绑定 `Lang(Java)`，`java-jdk21-install`（`L1981`）、`java-jdk-pick`（`L1996`）、`java-jdk-auto`（`L2008`）与 `java-jdk-chip`（`L2053-2090`，弱化禁用且禁点）统一绑定 `JavaJdk21`。
   - **Master-Detail 多任务可视化与 GPUI ID 参数化**：
     - 左侧 8 语言导航列表每项展示各自独立任务状态微标（依据 `is_lsp_lang_busy(lang)` 展示忙碌蓝标「执行中」、依据 `lsp_lang_log_badge(lang)` 展示成功绿标/失败红标，其中 Java 同时聚合 `Lang(Java)` 与 `JavaJdk21` 且**失败优先于成功**）；
     - 右侧详情区顶部仅渲染当前选中语言对应任务键（选中 Java 时同时检查 `Lang(Java)` 与 `JavaJdk21`）的进行中进度条与结果日志条（保留「复制」「在终端运行」兜底与仅清除该 `LspTaskKey` 的 `×` 关闭按钮）；且所有进度条、日志条与操作按钮（`lsp_ui.rs:3668-3820` 迁移至详情区顶部）及顶部并发汇总胶囊均按 `key.id_slug()` 参数化 GPUI ElementId（`modal-lsp-task-busy-bar-{slug}`、`modal-lsp-task-log-bar-{slug}`、`modal-lsp-log-copy-{slug}`、`modal-lsp-log-run-term-{slug}`、`modal-lsp-log-close-{slug}`、`lsp-concurrent-pill-{slug}`），彻底避免 Java 双任务并存时发生 GPUI ID 冲突；
     - 弹窗顶部在 `lsp_env_probing` 为真时展示独立的本机环境重探提示条；当 `lsp_tasks_busy.len() > 1` 时展示一行紧凑并发任务汇总条（展示各忙碌目标标签及进度摘要，点击对应胶囊直接切换至 `Services` 分段并选中该语言）。
   - **Homebrew 极低概率锁策略**：不额外引入全局 `brew` 互斥锁；若并发安装/升级极低概率触发 Homebrew 包锁冲突，按既有错误链路直接写入该语言独立 `lsp_task_logs` 并保留「在终端运行」一键兜底按钮，不影响其他非 `brew` 语言并发执行。

### 4.17 数据模型与接口字段定义（无 DDL / 外部对接 / MQ 变更；含本地缓存与 Provider TOML 扩展）
- **DDL 与 `erDiagram`**：无（不涉及数据库结构变更）。
- **外部对接映射与示例 JSON**：无（不新增外部 HTTP/MQ 字段）。
- **缓存 / MQ 契约**：新增 `~/.arbiter/model-cache.json` 本地只读探测缓存（按 `provider_id` 存储 `{ models: Vec<DiscoveredModel>, updated_at_unix: i64 }`，TTL 600s；离线/超时保留上次真实缓存不清空）；`~/.arbiter/cache/lsp_version_status.json` 写盘改为进程内 `VERSION_CACHE_IO_LOCK` 保护下的读改写合并与唯一临时文件后缀（`tmp.<pid>.<seq>`）原子重命名；`~/.arbiter/providers/*.toml`（`CliProvider`）新增可选 `models_cmd` / `models_probe` / `models`（均 `#[serde(default)]`）。MQ 契约无。
- **内部接口与状态字段定义表**：

| 符号 / 字段名 | 类型 | 必填 | 默认值 | 说明 |
|---|---|---|---|---|
| `flow::is_manual_acceptance_task` | `fn(&FlowTask) -> bool` | 是 | - | 判定任务标题或分组是否包含 `[人工` / `【人工` / `[手动` / `【手动` / `[manual`（不区分大小写，覆盖 `[人工验收]`、`[人工/DBA]`、`[人工/联调]` 等变体） |
| `flow::is_human_actor` | `fn(&str) -> bool` | 是 | - | 判定执行者是否为人类（`user` / `human`，忽略 `@` 前缀） |
| `flow::code_review_phase_tag` | `fn(&str) -> String` | 是 | - | 生成变更专属代码审查会话标签 `code_review:<change_key>` |
| `flow::is_code_review_phase_tag` | `fn(&str, &str) -> bool` | 是 | - | 校验终端 `phase_tag` 是否为目标变更专属代码审查会话 |
| `flow::ReviewDeliveryOutcome` | `enum` | 是 | - | 提审投递结果（`Delivered` / `QueuedBackgroundSpawn` / `NotAutoDelivered`） |
| `flow::MergeTasksOutcome` | `struct` | 是 | - | 任务合并结果（`changed` / `newly_intercepted` 写事件 / `revert_done_keys` 还原 `[ ]`） |
| `flow::merge_openspec_tasks_with_revision_ex` | `fn(..., bool) -> MergeTasksOutcome` | 是 | - | 合并任务清单（透传 `external_code_review` 并过滤执行者自审），解耦新拦截事件与 `Review` 态还原 `[ ]` |
| `WorkspaceFlowConfig::auto_critic_replan` | `bool` | 是 | `true` | 挑刺阻塞自动回流修订持久化开关（`#[serde(default)]`） |
| `WorkspaceFlowConfig::external_code_review` | `bool` | 是 | `false` | 外部代码交叉互审持久化开关（`#[serde(default)]`） |
| `FlowRuntimeOverlay::auto_critic_last_key` | `Option<(u32, u32)>` | 否 | `None` | 已自动派发挑刺的 `(proposal_version, design_revision)` 幂等键（成功才写） |
| `FlowRuntimeOverlay::auto_replan_last_key` | `Option<(u32, u32)>` | 否 | `None` | 已自动回流修订的 `(proposal_version, design_revision)` 幂等键（成功才写） |
| `FlowRuntimeOverlay::auto_critic_replan_rounds` | `u32` | 是 | `0` | 当前阻塞回流累计轮次（`Pass` 或升版时清零，成功派发才递增） |
| `FlowRuntimeOverlay::pending_auto_critic_key` | `Option<(u32, u32)>` | 否 | `None` | 方案同步写盘置位的自动挑刺事件门禁键（防止存量旧变更误触发） |
| `FlowTask::review_delivered` | `bool` | 是 | `false` | 标记最近一次进入 `Review` 态是否已自动投递至专属审查会话 |
| `ValidateSnapshot::docs_sha256` | `Option<String>` | 否 | `None` | 规范校验纯内容 SHA-256 指纹（排除 `tasks.md` 与 `bugs/`） |
| `ValidateReportState::docs_sha256` | `Option<String>` | 否 | `None` | 前端校验状态持有的纯内容 SHA-256 指纹（用于无失真双向陈旧判定） |
| `openspec::compute_design_docs_sha256` | `fn(&[(String, PathBuf)]) -> Option<String>` | 是 | - | 多仓单一真相源方案修订指纹（`v3:` 前缀，排除 `tasks.md` / `test-plan.md` / `proposal.md` / `bugs/`，剥离尾部 Wiki 链接） |
| `openspec::compute_legacy_design_docs_sha256` | `fn(&[(String, PathBuf)]) -> Option<String>` | 是 | - | 存量 v1 旧口径方案指纹（无前缀且含 `tasks.md` / `test-plan.md`） |
| `openspec::compute_legacy_v2_design_docs_sha256` | `fn(&[(String, PathBuf)]) -> Option<String>` | 是 | - | 存量 `v2:` 旧口径方案指纹（`v2:` 前缀且含 `test-plan.md`） |
| `openspec::compute_matching_legacy_design_docs_sha256` | `fn(&[(String, PathBuf)], &str) -> Option<String>` | 是 | - | 根据基线前缀按 v1 / `v2:` 历史口径统一比对计算 |
| `openspec::compute_validate_docs_sha256` | `fn(&Path, &str, &[PathBuf]) -> Option<String>` | 是 | - | 多仓单一真相源规范校验纯内容指纹（规范化路径去重，排除 `tasks.md` / `bugs/`，剥离尾部 Wiki 链接） |
| `openspec::is_legacy_design_docs_fingerprint` | `fn(&str) -> bool` | 是 | - | 判定旧落盘基线是否非 `v3:` 前缀（含 v1 与 `v2:`）需静默升级 |
| `hub::set_validate_snapshot` | `fn(&self, Uuid, bool, String, u64, Option<String>, &str) -> Result<()>` | 是 | - | 写入规范校验结果快照（含 `docs_sha256`） |
| `hub::flow_upgrade_design_docs_sha256_baseline` | `fn(&self, Uuid, &str, &str) -> Result<bool>` | 是 | - | 将存量 v1/旧 `v2:` 方案指纹静默升级为当前 `v3:` SHA-256 基线 |
| `hub::upgrade_legacy_design_baseline_if_unmodified` | `fn(&self, Uuid) -> bool` | 是 | `false` | 11 处真实修订/漂移/写 `tasks.md` 函数入口无锁调用，无损将未改存量 v1/旧 `v2:` 基线静默升级至 `v3:`（`v3:` 基线零 IO） |
| `hub::flow_submit_task_with_outcome` | `fn(&self, Uuid, &str, &str, Option<String>) -> Result<(FlowTask, ReviewDeliveryOutcome)>` | 是 | - | 提交任务审查并返回精确投递/排队结果枚举 |
| `hub::flow_clear_stop_hint` | `fn(&self, Uuid, &str) -> bool` | 是 | - | 复用并完善既有接口：仅当 `stop_hook_hint` 为 `true` 时清零落盘并 `notify_ui` |
| `hub::take_pending_code_reviews` | `fn(&self) -> Vec<PendingCodeReviewRequest>` | 是 | `[]` | 取出待后台拉起专属代码审查会话的投递请求队列 |
| `ArbiterApp::board_req_dispatch_state` | `HashMap<WorkspaceId, OpenSpecDispatchState>` | 是 | `{}` | 需求探索/定稿独立派发状态槽位，与方案/应用槽位隔离 |
| `ArbiterApp::active_board_req_dispatch_state` | `fn(&self) -> Option<&OpenSpecDispatchState>` | 否 | `None` | 读取当前工作区需求侧活跃派发状态 |
| `ArbiterApp::clear_board_req_dispatch_state` | `fn(&mut self, &mut Context<Self>)` | 是 | - | 独立清理需求槽位（不触碰方案槽与 `auto_chain_suppressed`） |
| `ArbiterApp::auto_chain_retry_backoff` | `HashMap<(WorkspaceId, String, AutoChainKind, (u32, u32)), (u32, i64)>` | 是 | `{}` | 后台自动挑刺/回流失败内存退避表（防 1.5s 刷新重试风暴） |
| `ArbiterApp::resolve_validate_report_for` | `fn(&self, WorkspaceId, &FlowRuntimeOverlay) -> Option<ValidateReportState>` | 否 | `None` | 统一设计页冷启动与「交付」主视图规范校验报告解析口径（经 `should_prefer_validate_snapshot` 优先取更新或同秒差异快照） |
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
| `state::reconcile_design_docs_sha256_on_refresh` | `fn(&SwarmHub, WorkspaceId, &str, Option<&str>, bool, &mut HashMap<WorkspaceId, Option<String>>, &mut HashMap<(WorkspaceId, String), Option<String>>) -> bool` | 是 | `false` | 刷新对账函数，先判在途写盘早退并立即定格 `aborted_guard` 的 `Some(None)` 为 `Some(curr_sha)`，再判 `proposal_content_drifted` 及 `Some(aborted_sha)` 跨帧抑制，最后处理旧 v1/`v2:` 升级或升版 |
| `ArbiterApp::aborted_plan_reconcile_guard` | `HashMap<(WorkspaceId, String), Option<String>>` | 是 | `{}` | 写盘方案中止后的跨帧半成品指纹抑制表（`None` 待捕获，同指纹持续跳过，再改/同步/重派解除） |
| `state::is_orphan_doing_task` | `fn(&FlowTask, &HashSet<String>) -> bool` | 是 | `false` | 判定非人工、非人类认领 `Doing` 任务执行终端是否已离线/不存在 |
| `tasks_view::is_task_assignee_alive` | `fn(Option<&str>, &[TerminalRuntimeInfo]) -> bool` | 是 | `false` | 统一清洗 `@` 前缀并排除 `shell` 的任务执行者在线判定纯函数 |
| `tasks_view::should_show_stop_hook_hint` | `fn(&FlowTask, bool) -> bool` | 是 | `false` | 判定非人工/非人类 `Doing` 任务在目标终端在线空闲时是否展示 `stop_hook_hint` |
| `tasks_view::should_show_offline_doing_banner` | `fn(&FlowTask, bool) -> bool` | 是 | `false` | 判定非人工 `Doing` 详情是否展示执行会话离线告警恢复横幅（取代原离线 `stop_hook_hint`） |
| `FlowTaskEvent.kind = "session_released"` | `&'static str` | 是 | - | 关闭/删除会话或释放离线执行者/审查人事件类型（中文标签「会话释放」） |
| `PendingRepoRemoveConfirm::allow_last_business_repo` | `bool` | 是 | `false` | 透传二次清理确认时是否允许移除含 SpecHub 的最后一个业务仓 |
| `state::strip_remote_branch_prefix` | `fn(&str, &[&str]) -> String` | 是 | - | 仅剥离 `refs/remotes/<remote>/`、`refs/heads/` 或已知远端前缀（`origin/`、`upstream/`、真实 remotes），不误伤本地斜杠分支 |
| `ArbiterApp::new_ws_spec_hub_branch_preset` | `Option<String>` | 否 | `None` | 领单以非默认/非受保护来源分支建 Worktree 时剥离远端前缀后的 SpecHub 本地目标分支预设（全入口清 `None`；基准覆写独立始终写入 `new_ws_repo_base_overrides`） |
| `openspec::RepoValidateTarget` | `struct` | 是 | - | 多仓规范校验条目（含 `repo_name`/`repo_path`/`change_dir_name`/`is_spec_hub`） |
| `openspec::validate_openspec_workspace_ex` | `fn(&[RepoValidateTarget]) -> WorkspaceValidateReport` | 是 | - | 多仓规范校验入口：总分仓精准豁免 SpecHub `CHANGE_NO_DELTAS`，保留真实错误校验 |
| `CliProvider::models_cmd` / `models_probe` / `models` | `Option<Vec<String>>` / `Option<String>` / `Vec<String>` | 否 | `None`/`[]` | 第三方/自定义 CLI 模型探测命令、协议类型与兜底模型列表（`#[serde(default)]`） |
| `models::discover_provider_models` | `fn(&CliProvider) -> Result<ModelDiscoveryResult>` | 是 | - | Rust 直连 CLI stdio 管道实时探测模型列表（10s 超时并强制回收子进程） |
| `BoardSessionChoice::NewSession` | `enum variant` | 是 | - | 扩展携带 `provider_id` 与 `model`，打通看板新建会话选模型透传 |
| `TerminalSpawnConfig::has_stop_hook` | `bool` | 是 | `false` | 区分 Stop-Hook CLI（`agy`/`claude`/`cursor-agent`）与无 Hook CLI 的忙闲状态机模式 |
| `TermState::ctrl_c_interrupt_at` | `Option<Instant>` | 否 | `None` | 用户按下 `Ctrl+C` (`0x03`) 记录时间戳，触发 Stop-Hook CLI 短静默回退 `Idle` 兜底（不校验 `has_active_children`）；全部入 `Busy` 路径与消费结算 `Idle` 后统一清零 `None` |
| `hub::force_deliver_next_queued` | `fn(&self, Uuid, &str) -> Result<bool>` | 是 | - | 队列逃生阀单条立即投递接口（防多条并发 `\r` 粘连） |
| `FlowRuntimeOverlay::design_sync_in_progress` | `bool` | 是 | `false` | 改为 `#[serde(skip)]` 纯内存态且 `load_overlay_disk` 复位 `false` 防重启锁死 |
| `flow::merge_openspec_tasks_with_revision_ex` | `fn(..., bool) -> MergeTasksOutcome` | 是 | - | 传入 `external_code_review: bool`：先过滤执行者自审再拦截进 `Review`；已处于 `Review` 态恒幂等保持并纳入 `revert_done_keys` 还原 `[ ]` |
| `terminal::ManagedTerminal::is_in_stop_idle_grace` | `fn(&self) -> bool` | 是 | `false` | 判定终端是否处于 `Stop -> Idle` 1s 防抢跑缓冲期内（`deliver_or_enqueue_locked` 人类与非人类双分支及 `start_scheduler_loop` 统一校验；全部入 `Busy` 路径清 `stop_idle_at = None`） |
| `arbiter_ctl::run_hook` | CLI (`hook <event>`) | 是 | - | 扩展既有 `arbiter-ctl hook` 子命令，统一处理 `agy`/`claude`/`cursor-agent` 前置与结束 Hook，无环境变量稳健返回 `{}` |
| `state::PushOrigin` | `enum` | 是 | - | 区分 `Archive` / `StageDeliver(DeliverScope)` / `Other`，仅在 `active_tab == MainTab::Board && active_board_sub_view() == BoardSubView::Deliver` 时捕获为归档/阶段交付，非看板交付视图统一记 `Other`（防代码/Diff 页普通推送污染归档或阶段交付状态，同时防切 Tab 丢上下文） |
| `deliver_drawer::mark_deliver_view_initialized` | `fn(Uuid)` | 是 | - | 标记当前工作区「交付」Tab 首次默认 Scope 已由调用方锁定，防渲染时被覆写为 `All` |
| `BoardSubView::Deliver` | `enum variant` | 是 | - | 看板第 5 一等公民「交付」主 Tab 枚举变体（替换原右侧窄抽屉模式） |
| `ArbiterApp::board_prev_sub_view_before_deliver` | `HashMap<WorkspaceId, BoardSubView>` | 是 | `{}` | 记录进入「交付」Tab 前的来源主 Tab，供默认 Scope 推导与 `⌘D` 往返恢复 |
| `ArbiterApp::open_deliver_board_view` | `fn(&mut self, bool, &mut Context<Self>)` | 是 | - | 切入「交付」Tab（预置来源 Scope + `mark_deliver_view_initialized`，可选定位「归档收尾」） |
| `ArbiterApp::toggle_deliver_board_view` | `fn(&mut self, &mut Context<Self>)` | 是 | - | 响应 `⌘D` 在「交付」Tab 与来源主 Tab 之间往返切换 |
| `deliver_drawer::render_deliver_view` | `fn(&mut ArbiterApp, &mut Window, &mut Context<ArbiterApp>) -> AnyElement` | 是 | - | 全宽双栏「交付」主工作区视图入口（复用 36px 二级子导航栏） |
| `lsp_installer::lsp_node_managed_dir` | `fn(&Path, LspLangId) -> Option<PathBuf>` | 否 | `None` | 返回 Node 系 4 语言的独立隔离目录 `~/.arbiter/tools/lsp/node/<lang>` |
| `lsp_registry::probe_single_lsp_language` | `fn(&Path, &MultiLspConfig, LspLangId) -> LanguageProbeStatus` | 是 | - | 无副作用定向探测单个语言的可用性、来源与版本 |
| `lsp_installer::probe_and_check_single_lsp_update` | `fn(&Path, &MultiLspConfig, &LanguageProbeStatus, bool) -> Option<LspVersionStatus>` | 否 | `None` | 并发执行单个语言远端版本检查并经合并锁原子更新缓存 |
| `lsp_installer::save_cached_lsp_version_statuses` | `fn(&Path, &HashMap<LspLangId, LspVersionStatus>)` | 是 | - | 公开并经 `VERSION_CACHE_IO_LOCK` 与唯一 `.tmp.<pid>.<seq>` 增量合并落盘（供防倒灌自愈调用） |
| `lsp_installer::VERSION_CACHE_IO_LOCK` | `OnceLock<Mutex<()>>` | 是 | - | 保护 `lsp_version_status.json` 读改写合并与唯一 `.tmp.<pid>.<seq>` 重命名写盘 |
| `state::LspTaskKey` | `enum` (`Lang(LspLangId)` / `JavaJdk21`) | 是 | - | LSP 并发后台任务与分语言进度/日志/失败命令的分桶键 |
| `LspTaskKey::id_slug` | `fn(&self) -> &'static str` | 是 | - | 返回稳定 ID 后缀（`Lang(l) => l.id_str()`、`JavaJdk21 => "java-jdk21"`），参数化进度/日志条与按钮 GPUI ID 防 Java 双任务冲突 |
| `state::LspTaskConfigPatch` | `struct` | 是 | - | 后台任务完成后回传主线程单目标增量合并的配置与探测补丁（含 `clear_selected_java_home` 探测标志，由主线程二次复核生效） |
| `ArbiterApp::lsp_tasks_busy` | `HashMap<LspTaskKey, (String, String)>` | 是 | `{}` | 按任务键隔离的 LSP 执行中任务表（替代原单槽 `lsp_task_busy`） |
| `ArbiterApp::lsp_task_logs` | `HashMap<LspTaskKey, (bool, String, String)>` | 是 | `{}` | 按任务键隔离的最近一次 LSP 执行结果日志表 |
| `ArbiterApp::lsp_last_failed_cmds` | `HashMap<LspTaskKey, (String, String)>` | 是 | `{}` | 按任务键隔离的最近失败命令表，供右侧「在终端运行」兜底 |
| `ArbiterApp::lsp_env_probing` | `bool` | 是 | `false` | 独立承载「一键重探本机 Shell 环境」忙闲态，与语言任务解耦 |
| `ArbiterApp::lsp_lang_result_epoch` | `HashMap<LspLangId, u64>` | 是 | `{}` | 各语言最近一次单任务结果代际号，供长耗时检查/重探及 `install_jdk21` 回写防倒灌覆盖 |
| `ArbiterApp::java_lsp_check_seq` | `u64` | 是 | `0` | `refresh_java_lsp_status` 单调代际号，供覆盖选择强制刷新安全作废旧探测，替代强行清 `java_lsp_checking` |
| `ArbiterApp::busy_lsp_langs` / `busy_direct_lsp_langs` | `fn(&self) -> HashSet<LspLangId>` | 是 | - | 前者含 `JavaJdk21 -> Java` 供探测/更新跳过；后者仅取 `Lang(l)` 供批量升级排除 |
| `ArbiterApp::is_lsp_lang_busy` / `is_lsp_task_busy` | `fn(&self, LspLangId) -> bool` / `fn(&self, &LspTaskKey) -> bool` | 是 | - | 前者仅用于左栏微标与右栏聚合状态；后者精确绑定 Hero/高级配置/Java 专项按钮及芯片 |
| `ArbiterApp::lsp_lang_log_badge` | `fn(&self, LspLangId) -> Option<bool>` | 否 | `None` | 计算左栏语言日志微标（对 Java 聚合 `Lang(Java)` 与 `JavaJdk21`，失败优先于成功） |
| `ArbiterApp::merge_java_lsp_status` | `fn(&mut self, JavaLspEnvStatus)` | 是 | - | 按 `!busy(Lang(Java))` 更新 jdtls 与 `!busy(JavaJdk21)` 更新 JDK 的双向字段级增量合并 |
| `state::collect_batch_upgrade_langs` | `fn(&HashMap<LspLangId, LspVersionStatus>, &MultiLspConfig, &HashSet<LspLangId>) -> Vec<LspLangId>` | 是 | `[]` | 筛选可并发升级的受管语言列表，自动排除当前正在忙碌的语言 |

---

## 5. 边界条件与风险降级

1. **存量 `Review` 态 `[人工验收]` 任务**：在任务详情 header 保留「通过勾选」与次级「重开待办」，确保升级前已提交到 `Review` 的存量任务可直接完成或退回，不卡死在中间态。
2. **目标终端已离线/退出**：`is_task_assignee_alive` 统一排除 `shell` 并清洗 `@` 前缀；仅目标终端在线空闲（`target_alive == true`）时展示 `stop_hook_hint` 提示条，目标终端离线或已删除（`!target_alive`）时统一由 §4.9.3 的离线 `Doing` 告警恢复横幅取代（提供一键「退回待办」与「重新派发」），避免同屏双离线横幅与死分支。
3. **仅剩未完成 `[人工验收]` 任务时点击「开始执行」**：顶栏「开始执行」继续沿用 `all_auto_tasks_done` 禁用规则（所有自动任务均完成即禁用）；若存在非人工任务被阻塞或人为调用并发调度，过滤后对仅剩人工验收的场景给出明确提示而非误派发给 AI。
4. **切换工作区、切换任务与取消确认防串台**：切换工作区/变更或切换选中任务 `board_selected_task_key` 时，均置 `pending_manual_accept_note_clear = true`（由 `render_tasks_view` 携带 `window` 立即消费清空 `board_manual_accept_note_input`）并将 `confirming_manual_complete_task`（含暂存备注）置 `None`；取消确认弹窗或 `close_all_modals` 同步清零三元组；在 `open_bug_modal_for_task` 中仅当 `bug_title_input` 为空或等于 `bug_last_auto_title` 时更新默认标题，既支持任务 A→B 连续刷新又不覆盖用户手工编辑。
5. **重启/切工作区保持已归档态**：Git 分支归档后不清除 `cfg.active_change`，通过 `is_overlay_archived` 读取 `overlay.stage_history` 中的持久化 `"archive"` 记录纳入 `already_archived`，确保切换工作区或重启后顶栏不会误亮 `交付 · 可归档`。
6. **存量工作区配置向后兼容、指纹静默升级与自动挑刺防重入**：存量 `spec_flow.json` 缺少 `auto_critic_replan` 时默认反序列化为 `true`，缺少 `external_code_review` 时默认反序列化为 `false`；旧 v1 或旧 `v2:`（含 `test-plan.md`）前缀 `design_docs_sha256` 在刷新对账通过“在途写盘早退 → `aborted_plan_reconcile_guard` `None` 定格 → `proposal_content_drifted` 早退 → `Some(aborted_sha)` 抑制”全部守卫后才由 `flow_upgrade_design_docs_sha256_baseline` 静默升级至 `v3:` 且不升版不丢挑刺结论，同时在 11 处真实修订/漂移/写 `tasks.md` 函数获取 `self.workspaces.lock()` 之前无锁入口调用 `upgrade_legacy_design_baseline_if_unmodified` 无损升级，且 `flow_sync_design_from_disk` 依据 `compute_matching_legacy_design_docs_sha256` 实现兼容（匹配即静默升级至 `v3:` 不升版不清挑刺；均不匹配则正常升版）；旧 `docs_sha256 == None` 的 `ValidateSnapshot` 回退 `fingerprint` 兼容；以 `(proposal_version, design_revision)` 仅在派发成功后键控自动挑刺与自动回流，手动与自动修订统一纳入 `auto_replan_in_flight` 守卫与全路径释放，`confirm_mark_design_synced`/`rollback_design_mark_dirty` 直接 `remove(&ws_id)` 防幽灵条目锁死，配合 `actor == "auto"` 跳数豁免、调度器熔断态扫描出队首个 `!is_auto_hop` 消息及手动 `×` 抑制表 `auto_chain_suppressed`，杜绝重复派发、队头阻塞、并发双发或死循环。
7. **多任务并发提交与后台拉起失败降级**：多个任务同时触发 `spec submit` 时，消费 `PendingCodeReviewRequest` 队列期间若首个请求成功拉起 `code_review:<skey>` 会话，同批后续请求优先查询并复用该在线会话（失败工作区/变更则由 `failed_spawns` 批内短路），保证同一变更仅在后台静默拉起 1 个专属审查会话（不切 Tab、不抢焦点）；`flow_submit_task_with_outcome` 与 `flow_deliver_code_review` 严禁在 `deliver_or_enqueue_locked` 之前提前落盘 `review_delivered = true`，熔断阻断或投递失败时绝不往 `inboxes` 塞滞留脏消息、绝不误报 `Delivered`，并由 `flow_submit_task_with_outcome` 回滚 `reviewer = None, review_delivered = false` + 写 `review_pending_undelivered` + 返回 `NotAutoDelivered`、`flow_deliver_code_review` 返回 `Err` 触发 `flow_mark_review_undelivered`；任务离开 `Review` 态全部 9 条路径统一重置 `review_delivered = false`，`hit_escalation == true` 停留在 `Review` 态时保留 `review_delivered` 且详情页横幅增加 `!task.escalated` 守卫。
8. **历史脏审查人自动清理、默认模式手动审查保护与崩溃自愈**：若升级前任务 `reviewer` 字段指向自由聊天会话、异阶段终端、方案挑刺终端或已退出终端（含 `code_review:<skey>` 崩溃 `AgentState::Exited` 未走 `close_terminal` 及显式关闭 `external_code_review`），在周期 `sanitize_overlay_reviewers_locked`（`force_clear_when_disabled = false`，在 `external_code_review == false` 时保留已手动派发投递且合规在线的活跃 `Review` 审查人防止 1.5s 内被清空）、显式关开关（`flow_set_external_code_review(false)` 传 `true` 全量清空）、`flow_submit_task_with_outcome`、`dispatch_task_locked` 与 `merge_openspec_tasks_with_revision` 中自动检测并清理 `reviewer = None` 的同时**同步重置 `review_delivered = false`**（并修复 `reviewer == None && review_delivered == true` 历史分裂态）；`flow_update_task_meta`（凡发生有效 `reviewer` 变更/清空同步重置 `review_delivered = false`）与详情下拉框同步拦截非合规写入，`flow_deliver_code_review` 校验目标审查终端与 `task.assignee` 互斥防人工触发绕过自审，`flow_reject_task_with_findings` 打回校验 `StageSlot::Implement` 合规性，绝不向无关会话注入消息。
9. **会话删除/离线与存量孤儿任务兼容边界**：关闭终端与并行回收严格排除 `[人工验收]` 任务及 `@user`/`@human` 人类认领任务；`board_dispatch_parallel_apply` 透传 `reclaim_orphan_keys` 与 `newly_spawned` 至 `flow_mark_parallel_tasks_doing_ex`，解决原唯一终端被删后新拉同名终端复用绕过回收的问题；`check_dispatch_poll`、`ArbiterApp::close_terminal`、`clear_board_dispatch_state`（前 3 处无条件调用 `refresh_openspec_snapshot(cx)` 作废中止前在途刷新响应）与 `refresh_openspec_snapshot_with_fetch` 统一写入 `aborted_plan_reconcile_guard` 并复位 `design_sync_in_progress = false` 与 `auto_replan_in_flight`（强制 `just_closed_plan_dispatch = false`），`reconcile_design_docs_sha256_on_refresh` 先判在途写盘早退并紧接着将 `aborted_plan_reconcile_guard` 的 `Some(None)` 定格为 `Some(curr_sha)`（即使 `proposal_content_drifted == true` 亦不漏定格，保护 `confirm_restore_proposal_baseline_snapshot` 清漂移后的合法编辑），在后续 1.5s 刷新中持续抑制半成品误升版及旧 v1/`v2:` 基线误升级，直至磁盘指纹再次变化、同步闭合或经含 `resume_paused_planning_dispatch` 在内的全部 4 处写盘入口重新派发；`tasks_view.rs` 统一以 `is_task_assignee_alive`（排除 `shell` 且清洗 `@`）判定在线性，离线 `Doing` 恢复横幅兼容 `task.assignee == None`（或清洗为空）孤儿边界（绝不拼接空 `@`）并统一取代原离线 `stop_hook_hint` 分支。
10. **降级与回滚策略**：新增 JSON 字段（含 `ValidateSnapshot.docs_sha256`、`CliProvider` 可选模型探测字段等）均采用 `#[serde(default)]` 加法扩充且不修改 `SwarmTaskStatus` 枚举；`design_sync_in_progress` 改 `#[serde(skip)]` 对存量磁盘 JSON 中的残留字段自动忽略；若上线后需回滚，可直接回退对应 Rust 提交，存量 `~/.arbiter/workspaces/*/spec_flow.json` 与 `flows/*.json` 可零报错兼容读取。
11. **含 SpecHub Worktree 末仓放开与无 SpecHub 保护**：仅当工作区存在 `is_spec_hub == true` 总仓时，在看板建议/调整子仓与代码页 `unmount_sub_repo` 等 UI 入口放开最后一个业务仓移除/转只读参考（退回 0 业务仓待探索态，且 `convert_sub_repo_to_ref` 与 `confirm_pending_repo_remove` 双分支透传 `allow_last_business_repo`、`PendingRepoRemoveConfirm` 接入全局弹窗及 `Esc` 关闭）；`arbiter-ctl repo remove` CLI 保持 `allow_last_business_repo: false`、无 SpecHub 的普通 Worktree（`allow_last_business_repo == false`）与业务脏改动/未推送提交仍由 `RemoveGuardError` 严格拦截并清晰报错。
12. **SpecHub 分支对齐与本地同名分支冲突**：领单以非默认远端分支（如 `origin/change/foo`）创建 Worktree 时自动剥离远端前缀预设本地分支 `change/foo`；`refs/heads/{branch_name}` 存在性判定可避免同名 tag 误判为本地分支；若本地同名分支已被主仓或其他 Worktree 检出，`git worktree add` 返回明确错误提示而非静默切换。
13. **多仓 `spec validate` 异常输出降级与非 SpecHub 单仓保护**：`validate_openspec_workspace_ex` 在 `openspec validate <change> --json --no-color` 返回非零退出码时仍先解析 `stdout` JSON 并通过子串包含（`contains("Change must have at least one delta")`）精准豁免 `CHANGE_NO_DELTAS`；当目标 SpecHub 下旧版 `openspec` CLI 未返回合法 JSON 时，自动降级为原始命令失败报错；`hub.rs` 与 `state.rs` 基于 `mounted_repos` 的 `is_spec_hub`、`proj.spec_hub` 匹配及独立业务仓拓扑精确标记 `is_spec_hub`，使 0 业务仓 SpecHub Worktree 正常豁免 `CHANGE_NO_DELTAS`，而非 SpecHub 单仓与全部业务子仓均零放宽。
14. **模型实时探测超时/离线兜底与老用户 Hook 迁移**：子进程探测超过 10s 或无网络/命令失败时强制 `kill()`/`wait()` 回收进程并保留 `~/.arbiter/model-cache.json` 上次真实缓存不清空；`load_providers` 对老用户存量 `~/.arbiter/providers/claude.toml` 自动合并补齐 `UserPromptSubmit` hook，不覆盖用户自定义字段。
15. **Stop-Hook 终端卡死双重逃生阀与常驻子进程防死锁边界**：虽然禁止 Stop-Hook CLI 在正常 `Busy` 态通过 3.5s 静默误判 `Idle`，但当遇到 CLI 崩溃/异常未发送 `Stop` Hook 时，用户可通过按下 `Ctrl+C`（`0x03` 触发 3s 短静默兜底）或在终端队列横条点击「立即投递」（调用 `force_deliver_next_queued` 单条投递）即时脱困；`has_stop_hook == true` 的 `Starting` 首次结算（3.5s）与 `Ctrl+C`（3s）短静默兜底一律不校验 `has_active_children`（防常驻 MCP 子进程卡死），无 Hook AI CLI 的 `Starting` 保留 3.5s 短静默无条件结算，`Busy` 保留无子进程 15s / 有子进程 30s 有限静默上限兜底。
16. **Wiki 尾部规范化、`test-plan.md` 移除与 `v3:` 指纹兼容性**：`compute_design_docs_sha256` 升级 `v3:` 前缀（移出 `test-plan.md` 并剥离尾部纯 Wiki 链接）；对于存量无前缀 v1 或含 `test-plan.md` 的旧 `v2:` 工作区，通过 `compute_matching_legacy_design_docs_sha256` 按各自历史口径匹配后原地静默升级至 `v3:`，确保升级瞬间不因移出 `test-plan.md` 而误递增 `design_revision` 或清空已确认挑刺（且此后修改 `test-plan.md` 或回写 Wiki 均不再误升版）。
17. **一等「交付」主 Tab 空变更放行、唯一主 CTA、初始化与异步推送边界**：`BoardSubView::Deliver` 在空变更或 `Scratch` 模式下仍放行进入以支持「阶段交付」提交代码，此时「归档收尾」步 2 提示未绑定活跃变更且禁点全局归档；顶栏仅保留次级「刷新状态」、副栏去重、唯一主 CTA 留在步骤 2 卡片；切入前锁定 `DeliverScope` 并调用 `mark_deliver_view_initialized`，切工作区/切变更/删空工作区同步复位 `deliver_drawer_tab` 并清理 `board_prev_sub_view_before_deliver`；`push_workspace_repos` 与 `deliver_repo_with_selection_inner` 均在发起异步前同步前置捕获 `PushOrigin` 且必须校验 `active_tab == MainTab::Board && active_board_sub_view() == BoardSubView::Deliver`（从「交付」跳至 `MainTab::Diff` 或 `MainTab::Code` 发起普通推送时因 `active_tab != MainTab::Board` 统一捕获 `PushOrigin::Other`，不置 `archive_irreversible_executed`/`ArchivedPushed` 也不向 `overlay.stage_history` 写入 `"archive"` 或阶段交付事件）；点击单文件 Diff 跳转 `MainTab::Diff` 切换回看板时通过 `board_sub_views` 保持停留在「交付」Tab；全宽双栏重构严格保留全部 `FlowCheckKind::Manual` 本地自检项且不改写已有阶段推进/归档契约。
18. **LSP 并发存量兼容、精确任务键绑定、双向增量合并与防倒灌策略**：① 存量 `~/.arbiter/tools/lsp/node` 目录无需强制用户迁移或重装；新装/升级自动写入隔离目录 `~/.arbiter/tools/lsp/node/<lang>` 并由 `lsp_managed_bin_dirs` 优先命中。因 `node/<lang>` 为 `node/` 子目录，`plan_node_lang`/`plan_python` 卸载必须先判 `is_path_under(p, &new_node_dir)`（`rm -rf`）再判 `is_path_under(p, &legacy_node_dir.join("node_modules"))`（`npm uninstall` 防误删同目录其他语言），`plan_python` 在 `resolved_command == None` 时按 `new_node_bin -> legacy_node_bin -> py_dir` 兜底；当从旧共享 `node/` 升级至 `node/<lang>` 后再卸载时同步检测 `legacy_node_bin` 残留并一键串接 `npm uninstall`（缺 `npm` 则明确提示二次卸载），彻底避免“卸载成功却降级复活”；`read_npm_package_version_for_bin` 双分支各自保留 `is_path_under` 守卫，防系统外部二进制误读托管目录 `package.json`。② `Java`（`jdtls`）与 `JavaJdk21` 并发及 `refresh_java_lsp_status`/`refresh_lsp_shell_environment`/`request_lsp_uninstall` 统一通过 `merge_java_lsp_status` 按各自 `LspTaskKey` 忙碌状态实现双向字段级增量合并；后台 Shell 成功后、定向探测前必须从磁盘重读最新 `JavaLspConfig` / `MultiLspConfig` 叠加本任务局部补丁后再 probe（防启动旧快照误判写脏）；`execute_lsp_plan_task(Java)` 主线程清空 `selected_java_home` 前复核 `!is_lsp_task_busy(JavaJdk21)` 且磁盘仍不存在（防替换 `temurin-21` 瞬间误清）；`install_jdk21` 严禁调用版本检查或写盘 `lsp_version_status.json`（防替换 `jdtls` 期间写脏 `NotInstalled`），并结合 `started_java_epoch` 防止覆写并发完成的新 `jdtls` 探测；任意后台任务严禁写盘整份配置，统一由主线程单目标增量合并（同步清理 `lsp_synced_doc_versions`/`lsp_doc_versions` 与同语言陈旧 `pending_uninstall_lsp`），确保并发期间用户在界面点击「保存配置」的改动绝不丢失。③ Hero 卡片与高级配置操作按钮及 `java-jdtls-pick`/`java-jdtls-auto`/`java-jdtls-chip` 统一绑定精确任务键 `is_lsp_task_busy(&LspTaskKey::Lang(lang))`，`java-jdk21-install`/`java-jdk-pick`/`java-jdk-auto`/`java-jdk-chip` 统一绑定 `JavaJdk21`，同步在 `select_jdtls_bin_override` / `select_java_home_override` 入口补齐对应 `LspTaskKey` 忙态守卫并改调基于 `java_lsp_check_seq` 的 `refresh_java_lsp_status_force`（消除强清 `java_lsp_checking` 导致的旧探测倒灌）；`is_lsp_lang_busy(lang)` 仅用于左栏微标与右栏聚合状态，左栏通过 `lsp_lang_log_badge` 对 Java 聚合 `Lang(Java)` 与 `JavaJdk21`（失败优先于成功），右栏进度条/日志条与按钮按 `LspTaskKey::id_slug()` 参数化 GPUI ID 杜绝 Java 双任务冲突。④ `save_cached_lsp_version_statuses` 经 `VERSION_CACHE_IO_LOCK` 与唯一 `.tmp.<pid>.<seq>` 合并落盘；`check_lsp_updates_async` 按 `LspLangId::all()` 过滤 `!skip_langs` 逐语言构造 `effective_probes`（`force_remote` 全重探，非 `force_remote` 复用已有项并对缺失非忙碌语言补调 `probe_single_lsp_language`，空子集跳过），与 `refresh_multi_lsp_probes` / `refresh_lsp_shell_environment` 在发起前与主线程写回时双重跳过 `busy_lsp_langs()`（含 `JavaJdk21 -> Java`）并校验 `lsp_lang_result_epoch` 防长耗时旧全量检查倒灌（`open_lsp_settings` 忙碌时不整表覆写 `lsp_version_statuses`），彻底避免在替换目录瞬间误探「未安装」或写脏磁盘缓存及部分探测态静默漏检。⑤ 不引入全局 `brew` 互斥锁，极低概率 Homebrew 锁冲突直接落入对应 `LspTaskKey` 日志并提供「在终端运行」兜底，其余语言完全不受阻滞。
