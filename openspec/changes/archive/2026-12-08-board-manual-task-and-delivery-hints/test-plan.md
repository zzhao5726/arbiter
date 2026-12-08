# 自测与验收计划（board-manual-task-and-delivery-hints）

## 1. 编译校验与无窗口自检命令

在业务仓根目录 `/Users/zhao.zhao/project/self-dev/.worktrees/board-lifecycle-ux-overhaul/arbiter` 依次执行（v7 及后续变更遵循用户全局规则与模块 11 8A 约定：默认不新增测试类、不执行测试方法、编译跳过测试）：

```bash
# 1. 全工作区编译检查
cargo check --workspace

# 2. 无窗口端到端自检
cargo run -p arbiter-app -- --self-check
```

> 历史参考（v1–v5 既有基线已执行通过，v7 起不再强制新增或执行单元测试方法）：`cargo test -p arbiter-swarm` / `cargo test -p arbiter-app` / `cargo test -p arbiter-plugin`。

---

## 2. 顶栏「交付 / 可归档」提示重构专项用例

| 用例编号 | 覆盖能力 | 操作步骤与输入 | 预期可观察结果 |
|---|---|---|---|
| `TC-01` | 移除压字绿点且未就绪或已归档不误报 | 存在未完成 `[人工验收]` 任务、存在 Open Bug、`deliver_count > 0`，或 Git 分支归档后切换工作区/重启应用（`stage_history` 含归档事件）时查看看板主 Tab 栏 | 「交付」主 Tab 显示 `交付 ({deliver_count})`（无覆盖文字的 6px 绿点）；已归档变更切工作区或重启后不误亮可归档 |
| `TC-02` | 全部条件满足时切换可归档提示 | 全部任务（含 `[人工验收]`）均 `Done`、无未关闭 Open Bug、`deliver_count == 0` 且存在活跃未归档变更 | 「交付」主 Tab 切换为绿色对勾图标 + `交付 · 可归档`，Tooltip 显示“全部任务已完成且无待交付变动，点击打开归档收尾” |
| `TC-03` | 点击可归档 Tab 直达归档收尾并同步状态 | 处于 `交付 · 可归档` 状态，停留在其他主 Tab 或「交付 → 阶段交付」时点击「交付 · 可归档」主 Tab | 主视图切换至「交付」Tab 并直接定位至「归档收尾」子视图，同步 `archive_modal_confirm_step`、Diff 与 OpenSpec 快照；切往其他主 Tab 即退出交付工作区 |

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
| `TC-09` | 在线空闲 `stop_hook_hint` 降噪动作与离线取代规则 | AI 终端触发 `stop_hook_hint` 后保持在线空闲，以及随后退出离线/被删除（含同名为 `shell` 终端干扰与 `@` 前缀校验） | 在线空闲显示 `@<agent> 已空闲，任务仍在进行中`，点击「查看终端」跳至对应终端并聚焦，「提交审查」为次级样式，点击「× 忽略」立即清除提示；目标终端离线或被删除（`is_task_assignee_alive` 排除 `shell` 且清洗 `@`）时由 `TC-38` 离线 `Doing` 告警恢复横幅统一取代，不再渲染离线 `stop_hook_hint` 死分支 |
| `TC-10` | 终端恢复 `Busy` 自动清除假滞留 | AI 终端在触发 `stop_hook_hint` 后重新输出进入 `Busy`（或通过 `arbiter-ctl notify-state busy` 上报） | 300ms 巡检或 IPC 处理后任务 `stop_hook_hint` 自动置 `false` 并落盘，详情页提示条自动消失 |
| `TC-11` | 人工任务与人类认领完全隔离 | 任意终端转入 `Idle` 时，工作区存在 `[人工验收]` 或 `@user` 认领的 `Doing` 任务 | `mark_stop_hook_hint_locked` 不为其置位 `stop_hook_hint`，详情页永不出现终端空闲提示条 |
| `TC-12` | 切任务、取消确认与切工作区清理验收备注 | ① 在工作区 A 人工任务 1 输入验收备注，点「验收通过」触发前置依赖确认框后点取消；② 重新输入备注并切到人工任务 2 或切至工作区 B | 取消确认、切换任务与切换工作区均触发 `pending_manual_accept_note_clear` 消费并清零 `board_manual_accept_note_input` 及 `confirming_manual_complete_task` 暂存备注，无跨任务或跨工作区串台 |

---

## 5. 方案自动挑刺与可配置阻塞回流熔断用例

| 用例编号 | 覆盖能力 | 操作步骤与输入 | 预期可观察结果 |
|---|---|---|---|
| `TC-13` | 方案生成/同步闭合后自动挑刺与幂等防重入 | 完成 `plan_bundle` 或 `incremental_recompute` 闭合，无未处理提案漂移且同版本未派发过挑刺 | 系统后台按 `StageSlot::Critic` 静默派发方案挑刺（不切 Tab、不抢焦点）；刷新轮询期间同 `(proposal_version, design_revision)` 不重复派发 |
| `TC-14` | 挑刺阻塞自动回流修订与 2 轮上限熔断 | `auto_critic_replan` 开启，模拟挑刺连续上报 `Block` | 第 1、2 轮自动携带阻塞结论触发增量修订（保留 `[x]` 任务），修订闭合递增 `design_revision` 后自动重跑挑刺；若第 2 轮后仍 `Block`，停止自动回流并展示熔断提示 |
| `TC-15` | 关闭开关/熔断后「修订方案」与手动 `×` 取消不续派 | ① 关闭「挑刺阻塞自动回流修订」开关或达到轮次上限后查看方案顶栏与挑刺页；② 在自动派发进行中点击 `×` 取消 | ① 停止自动回流，顶栏主按钮与挑刺页均提供「修订方案」支持一键带结论修订；② 手动 `×` 取消后记录抑制键，同版本不再自动续派下一环 |
| `TC-16` | 挑刺指令收口仅由 `spec critic` 驱动 | 触发 `flow_dispatch_design_critic` 查看下发给审查终端的提示词 | 提示词统一要求执行 `arbiter-ctl spec critic pass|block` 上报结论，不再包含向规划终端发送私聊或 `spec decision` 的引导文案 |

---

## 6. 方案/需求单横幅与需求页主按钮去重用例

| 用例编号 | 覆盖能力 | 操作步骤与输入 | 预期可观察结果 |
|---|---|---|---|
| `TC-17` | 方案页与需求页单横幅互斥及增量同步禁用主按钮 | ① 方案页存在提案漂移时触发 `incremental_recompute` / `plan_bundle` / `critic`；② 需求页存在外部漂移时触发活跃派发 | ① 方案页顶部仅显示活跃派发横幅（隐藏黄色漂移横幅），`incremental_recompute` 运行期间顶栏主按钮禁用，派发结束后若仍漂移再恢复横幅；② 需求页仅显示活跃派发横幅，隐藏 `req-external-drift-banner` |
| `TC-18` | 需求页按二级子 Tab 切换顶栏主按钮与页内去重 | 在「需求」页依次切换「孵化」「提案」「变更记录」子页 | 「孵化」子页顶栏主按钮为「新建孵化」，左栏列表头无重复「新建孵化」按钮（空态保留引导）；「提案 / 变更记录」子页顶栏主按钮为「更新需求」，提案详情右上角无重复「发起变更」按钮 |

---

## 7. 两段式需求变更附件保护与探索摘要兜底回填用例

| 用例编号 | 覆盖能力 | 操作步骤与输入 | 预期可观察结果 |
|---|---|---|---|
| `TC-19` | 探索派发与纯提交保护 `prompts/amend-*` 附件目录 | ① 变更弹窗粘贴图片后派发「影响探索」，随即切换工作区/变更或打开草稿清理；② 正文内联引用草稿目录并提交纯需求变更 | ① 探索派发后立即解绑 `active_amend_draft_id`，切换或清理操作均不误删已引用的 `prompts/amend-*` 目录；② 提交纯需求变更时检测正文内联引用不误删附件目录 |
| `TC-20` | 重启或内存阶段覆盖后空变更弹窗磁盘摘要兜底回填 | 完成影响探索落盘 `amend-explore-<change>-rev<rev>-summary.md`，执行其他派发覆盖内存活跃阶段或重启客户端后打开空变更弹窗 | 弹窗打开检测到输入框为空且磁盘存在当前修订探索摘要时，自动读取并回填该摘要正文，且不覆盖用户已输入草稿 |

---

## 8. 跨会话严格阶段隔离、审查人治理与交叉互审解耦用例

| 用例编号 | 覆盖能力 | 操作步骤与输入 | 预期可观察结果 |
|---|---|---|---|
| `TC-21` | 后端自动路由严格阶段隔离与自由聊天防劫持 | 工作区无目标阶段终端，仅存异阶段终端（`planning` / `implement`）或用户手动自由聊天会话（`phase_tag == None`），触发提审/打回/变更同步/自检修复/自动续派 | `resolve_stage_agent_locked` 返回 `None`，不按厂商或最近输出时间回退，绝不向异阶段终端或自由聊天会话注入任何消息 |
| `TC-22` | 停止盲填非合规审查人、脏值清理与 `[人工验收]` 无审查人保护 | ① 存在自由聊天/异阶段/方案挑刺终端时执行任务同步/新增/派发；② 对含历史脏 `reviewer` 任务执行 `spec submit`；③ 对 `[人工验收]` 任务在 `tasks.md` 勾选 `[x]` | ① 不盲填非合规审查人；② 提审前复核检出历史脏 `reviewer` 时拒绝误投并清为 `None`；③ `[人工验收]` 任务始终 `reviewer == None` 且勾选 `[x]` 直达 `Done` |
| `TC-23` | 「外部代码交叉互审」开关解耦方案挑刺与并行开发 | 工作区存在方案自动挑刺终端，分别在 `external_code_review` 关闭（默认）与开启状态下触发 `board_dispatch_parallel_apply` | 关闭时并行开发指令不包含外部互审约束（走主执行终端内置只读自审）；开启时按外部代码交叉互审模式派发，且配置开关与看板状态一致持久化 |

---

## 9. 专属代码审查会话自动拉起复用、未投递兜底与共享决策去广播用例

| 用例编号 | 覆盖能力 | 操作步骤与输入 | 预期可观察结果 |
|---|---|---|---|
| `TC-24` | 专属代码审查会话后台静默自动拉起与同变更复用 | 开启 `external_code_review` 后连续将任务 A、任务 B 执行 `arbiter-ctl spec submit` 进入 `Review` 态 | 任务 A 触发后台按 `StageSlot::Critic` 路由静默拉起 1 个 `phase_tag = code_review:<skey>` 专属审查会话（不切 Tab、不抢焦点）并投递；任务 B 直接复用该会话而不新开终端 |
| `TC-25` | `Review` 态未自动投递三端兜底提示与「派发独立审查」及默认模式保留 | 任务进入 `Review` 态但未自动投递（关闭开关时手动提审或后台拉起失败）；以及在 `external_code_review == false` 下手动点击「派发独立审查」投递后经过多轮 1.5s 周期 `sync_and_get_flow_tasks` 刷新 | ① `SpecSubmit` 回执与提示显示「等待审查（未自动投递）」；② 协同时间线记录 `review_pending_undelivered`；③ 详情页 `Review` 态提示「等待审查（未自动投递）」并提供「派发独立审查」与「通过勾选 / 打回」并列；④ 默认模式下手动投递后，活跃且合规的 `reviewer` 与 `review_delivered == true` 在周期刷新后持久保留不被清空，仅显式关开关或审查会话离线/崩溃时才清空 |
| `TC-26` | 共享决策持久化与时间线刷新且不再广播终端 | 工作区同时存在多个在线终端及用户自由聊天会话，执行 `arbiter-ctl spec decision "..."` | 决策正常持久化至 `decisions.md` 与 `cfg.decisions` 并刷新协同时间线，工作区任意在线终端均不再收到 `[共享决策同步]` 注入消息 |

## 10. 指纹单一真相源与三槽位挑刺/回流状态机加固用例

| 用例编号 | 覆盖能力 | 操作步骤与输入 | 预期可观察结果 |
|---|---|---|---|
| `TC-27` | 多仓方案修订指纹排除 `tasks.md`、路径去重一致与 `None` 基线保护 | ① 在多仓场景由 `hub.rs` 与 `state.rs` 对同组 `(repo, dir)` 调用 `compute_design_docs_sha256`；② 仅在 `tasks.md` 勾选 `[x]`、`test-plan.md` 改动、文末追加 Wiki 链接或改 `mtime` 后刷新并执行 `sync-design`；③ 模拟文档暂不可读返回 `None` | ① 两端返回完全一致的 `v3:` SHA-256；② 仅改 `tasks.md`、`test-plan.md` 或回写尾部 Wiki 链接时指纹不变、`design_revision` 不递增、`CriticOutcome` 不被清空；③ 返回 `None` 时 `hub.rs` 判定未变化且不覆盖既有 `design_docs_sha256` |
| `TC-28` | 校验纯内容指纹消歧、`sync-design` 保鲜、双向重算与多页视图统一 | ① `hub.rs`（`"SpecHub"`）与 `state.rs`（`"spec-root"`）对重叠目录调用 `compute_validate_docs_sha256`；② 改文档后早于 1.5s 刷新立即点击 UI「重新校验」，以及同一秒内执行 CLI `spec validate` 产出不同结果并紧接 `spec sync-design` 与改 `tasks.md`；③ 改 `design.md` 使报告变陈旧后再撤销修改恢复原内容，并对比冷启动详情页（含 `source` 标签）与「交付」主 Tab | ① 规范化路径去重使两端哈希一致；② UI「重新校验」同步计算写入 `ValidateReportState.docs_sha256` 并更新两项内存缓存不瞬时误判 `stale = true`，`docs_sha256.is_some()` 时 `sync-design` 不翻转 `snap.fingerprint`，且 `should_prefer_validate_snapshot` 覆盖同秒差异 CLI 快照（`tasks.md` 仍驱动 1.5s 轮询）；③ `is_validate_report_stale` 双向重算可从陈旧恢复最新；④ `resolve_validate_report_for` 统一详情页与「交付」主 Tab 口径且 `resolve_validate_display_state` 保留 `source` 透出（冷启动未刷新前默认 `false`） |
| `TC-29` | 存量无前缀 v1 / 旧 `v2:` 指纹与无 `docs_sha256` 旧快照平滑升级 `v3:`、`flow_sync_design_from_disk` 双分支、无锁入口升级及修订/中止守卫 | ① 在非修订/非漂移态加载含存量无前缀 v1 或旧 `v2:` 前缀 `design_docs_sha256` 与 `docs_sha256 == None` 的工作区状态文件并刷新看板；② 在 `plan_dispatch_active || design_sync_in_progress || proposal_content_drifted` 或 `aborted_plan_reconcile_guard` 激活期间刷新存在旧基线的工作区；③ 对存量无 `v3:` 基线（v1 或旧 `v2:`）工作区分别验证：(a) 未改方案文档直接 CLI `spec sync-design` 或 UI 点「确认已同步」；(b) 经 11 处真实函数（`flow_set_design_sync_in_progress(ws_id, true)`、`flow_mark_proposal_content_drifted`、`flow_amend_requirement_ex`、`flow_mark_proposal_version`、`flow_mark_design_dirty_rollback`、`flow_add_task`、`flow_delete_task`、`flow_approve_task`、`flow_manual_complete_task`、`flow_reject_task_with_findings`、`flow_reopen_task`）在获取 `self.workspaces.lock()` 前无锁入口升级后仅改 `tasks.md` 再 `sync-design`（并校验 `v3:` 基线零 IO）；(c) 存量旧基线直接修订 `design.md`/`specs/` 后执行 `sync-design` | ① 非修订态刷新时通过 `flow_upgrade_design_docs_sha256_baseline` 静默将旧 v1/旧 `v2:` 基线升级为当前 `v3:` SHA-256，不递增 `design_revision`、不清空挑刺结论，旧校验快照回退 `fingerprint` 兼容；② 在 `plan_dispatch_active`/`design_sync_in_progress`/`proposal_content_drifted` 及 `aborted_plan_reconcile_guard` 期间，绝不提前或中止后把半成品哈希升级为 `v3:` 基线；③ (a) 与 (b) 中 11 处无锁入口调用 `upgrade_legacy_design_baseline_if_unmodified` 无自死锁且 `flow_sync_design_from_disk`（`compute_matching_legacy_design_docs_sha256 == prev`）静默升级为 `v3:` 不递增 `design_revision`、不清挑刺，(c) 中不匹配时正常递增 `design_revision` 不漏升版 |
| `TC-30` | 需求/方案/实施三槽位并发隔离、独立取消与消除幽灵条目锁死 | ① 在需求页触发 `amend_explore` / `proposal_finalize` / 单点 `"proposal"`（写入 `board_req_dispatch_state`）运行期间，同时触发方案 `sync-design` 自动挑刺或点击取消需求 `×`（调用 `clear_board_req_dispatch_state`）或待 `"proposal"` 工件完成；② 在方案派发后点击「确认已同步」/「撤销同步」或手动点击方案派发横幅 `×` 取消写盘方案阶段 | ① `board_req_dispatch_state` 与 `board_dispatch_state` / `board_apply_dispatch_state` 跨 `subbar.rs`、`modals.rs`、`board/mod.rs` 与 `state.rs` 互不阻塞，取消需求探索不中断方案自动挑刺，`"proposal"` 完成后经 `clear_req_dispatch` 正常清理；② `confirm_mark_design_synced`/`rollback_design_mark_dirty` 直接 `remove(&ws_id)` 不留 `active_phase = None` 幽灵条目、`clear_board_dispatch_state` 手动 `×` 取消写盘阶段同步清 `auto_replan_in_flight` 并复位 `design_sync_in_progress = false` 且 `has_active_dispatch` 判 `active_phase.is_some()`，不锁死后续对账、自动挑刺与回流 |
| `TC-31` | `Block` 态「修订方案」5 分支文案、手动/自动防并发双发与单次版本递增 | ① 当方案处于 `CriticOutcome::Block` 且版本对齐时观察 5 种状态文案；② 手动点击「修订方案」并在异步准备窗口期立即触发 1.5s 快照刷新及模拟窗口失效/异常早退，观察按钮禁用与 `design_revision` 变化 | ① 顶栏与挑刺详情页始终展示「修订方案」且仅 `critic_running || plan_generating || replan_in_flight` 时禁用，5 分支提示文案精准区分；② `dispatch_critic_block_revision` 无论手动/自动均提前插入 `auto_replan_in_flight` 立刻禁用按钮并阻断 1.5s 刷新触发第二路自动回流，全部出口路径释放 `in_flight`；③ `bump_design_revision = false`，`sync-design` 真实修改后仅递增一次 `design_revision` |
| `TC-32` | 系统自动挑刺豁免跳数与熔断放行、队列防队头阻塞、异步闭环释放与退避冷却 | 工作区触发 `ws_state.circuit_broken == true` 且复用终端收件箱队头滞留历史 `is_auto_hop == true` 消息，队尾 `push_back` 入队 `actor == "auto"`（`is_auto_hop == false`）系统挑刺消息；再分别模拟终端缺失（`resolve_stage_dispatch_terminal_inner` 返回 `Err`）与异步投递失败 | ① `actor == "auto"` 豁免 `is_auto_hop` / `MAX_AUTO_HOPS` 且 `start_scheduler_loop` 通过 `has_msg` 预检与 `position` + `remove` 扫描出队首个 `!m.is_auto_hop` 系统挑刺消息（继续保留 `is_auto_hop == true` 消息不越权唤醒），不被队头历史消息阻塞；② 任意提前/异步/投递失败均释放 `auto_replan_in_flight`、写入 `auto_chain_retry_backoff`（第 1 次失败 30s 冷却、第 2 次失败置 `i64::MAX` 暂停同版本自动重试）阻止轮询风暴、`set_notice(true, ...)` 弹出明确错误且不写入 `auto_critic_last_key`/`auto_replan_last_key`/轮次 |

## 11. 模块 8 代码实现与合约对齐补全用例

| 用例编号 | 覆盖能力 | 操作步骤与输入 | 预期可观察结果 |
|---|---|---|---|
| `TC-33` | 审查人清空切换重置与原子校验、退出 `Review` 9 路径重置、周期保护/崩溃/关开关同步自愈、自审防绕过、升级裁决保留及打回路由保护 | ① 调用 `flow_update_task_meta` 传 `Some("")` 清空、`@rev1 -> @rev2` 切换合规审查人、因 `assignee` 冲突自动清空，以及传 `critic`/自审/`[人工验收]`/`external_code_review == false` 测试写入；② 校验详情页审查人下拉框与人工触发 `flow_deliver_code_review` 传入与 `task.assignee` 同名审查终端；③ 验证全部 9 条退出 `Review` 路径（通过/打回 `!hit_escalation`/裁决/重开/手工完成/改派认领/`flow_hot_swap_task`/`dispatch_task_locked`/`merge_openspec_tasks_with_revision`）、`hit_escalation == true` 场景，以及默认模式下周期 `sanitize_overlay_reviewers_locked(..., false)` vs `flow_set_external_code_review(false)` 传 `true` 全清、专属审查会话崩溃 `AgentState::Exited` 未走 `close_terminal` 和历史 `reviewer == None && review_delivered == true` 分裂态；④ 执行者非 `StageSlot::Implement` 时触发打回 | ① `Some("")` 清空、切换合规审查人 `@rev1 -> @rev2` 与 `assignee` 冲突自动清空均同步重置 `review_delivered = false`，非空不合规值原子拒绝（返回 `Err` 且无写副作用）；② 下拉框仅在开启且非人工任务时列出合规非自审 `code_review:<skey>` 会话，`flow_deliver_code_review` 拒绝与 `task.assignee` 同名审查终端防人工触发绕过自审；③ 全部 9 条退出 `Review` 路径与 `sanitize_overlay_reviewers_locked`（显式关开关传 `true` 全清、审查会话 `Exited` 崩溃与 `reviewer == None && review_delivered == true` 不变量修复）均将 `review_delivered` 重置为 `false`，而默认模式下周期 `sanitize_overlay_reviewers_locked(..., false)` 保留已手动投递合规活跃 `Review` 审查人；`hit_escalation == true` 仍停留在 `Review` 态时保留 `review_delivered` 且详情页横幅因 `!task.escalated` 守卫不误显未投递；④ `flow_reject_task_with_findings` 不向自由聊天或异阶段终端投递返工 |
| `TC-34` | `merge` 对齐 `proposal` L162（含返工轮）、二次轮询幂等与回滚 `tasks.md`、真实投递结果驱动回执与时间线中文标签 | ① `external_code_review == true` 且存在合规非自审审查终端 vs 无可用审查终端 / 开关关闭时，分别在初审（`review_rounds == 0`）与返工轮（被打回 `Doing` 且 `review_rounds >= 1`, `tasks.md = [ ]`）勾选 `[ ] -> [x]` 并连续执行两次 `sync_and_get_flow_tasks` 合并，同时对比正常 `flow_approve_task`；② 无在线 `code_review:<skey>` 会话时执行 `arbiter-ctl spec submit` 与 `TaskUpdate` / `board_submit_task`；③ 在存在在线 `code_review:<skey>` 会话但工作区触发自动跳转熔断（`circuit_broken || auto_hop_count >= MAX_AUTO_HOPS`）、`deliver_or_enqueue_locked` 返回 `Err`（终端退出/PTY 失败）以及非熔断终端忙/冷却正常排队 `Ok(false)` 三种场景分别调用 `flow_submit_task_with_outcome` 与 `flow_deliver_code_review`；④ 打开任务详情协同时间线 | ① 仅存在合规在线非自审 `code_review:<skey>` 时对初审及返工轮均拦截 `[ ] -> [x]` 进入 `Review`（填入 `reviewer`、记录 `md_checked_pending_review` 并同步将 `tasks.md` 还原为 `[ ]`），连续两次合并保持 `Review` 幂等不穿透 `Done`、不重复写事件，正常 `flow_approve_task` 先置 `Done` 再写 `[x]` 不被误拦；无合规独立审查人或开关关闭时直接进入 `Done`；② 无在线审查会话时 `flow_submit_task_with_outcome` 返回 `QueuedBackgroundSpawn` 或 `NotAutoDelivered` 并精准提示；③ 熔断阻断或投递失败 `Err` 时绝不往 `inboxes` 塞滞留脏消息、绝不持久化 `review_delivered = true` 或返回 `Delivered`（`flow_submit_task_with_outcome` 回滚 `reviewer = None, review_delivered = false` 并写 `review_pending_undelivered` 返回 `NotAutoDelivered`，`flow_deliver_code_review` 返回 `Err` 触发 `flow_mark_review_undelivered`）；非熔断排队 `Ok(false)` 正常落盘 `review_delivered = true`；④ 时间线正确渲染 `review_delivered`、`md_checked_pending_review`、`review_escalated`、`parallel_dispatched` 中文标签 |

---

## 12. v5 挑刺修订状态口径收敛与删会话三层自愈防死锁用例

| 用例编号 | 覆盖能力 | 操作步骤与输入 | 预期可观察结果 |
|---|---|---|---|
| `TC-35` | 挑刺修订中态优先展示、5 处状态映射、同帧先清理后升版、`proposal_content_drifted` 态半成品定格与旧 `Block`/`Pass` 升版语义区分 | ① 在方案针对阻塞结论修订运行中（`plan_generating || replan_in_flight`）观察子栏/左栏/详情胶囊/引导正文及按钮禁用态，并在修订途中触发 1.5s 快照刷新；② 验证未走 `sync-design` 写盘方案派发正常闭合当帧的刷新顺序，以及修订完成后旧结论为 `Block` 与 `Pass` 且无运行中派发时的状态与「最近挑刺结论」卡片显示；③ 验证 `incremental_recompute` 在 `proposal_content_drifted == true` 态中止产生半成品 `H_half` 后刷新定格 `aborted_plan_reconcile_guard`，随后用户手动改方案为 `H_user` 并点「恢复基线快照」（`confirm_restore_proposal_baseline_snapshot` 清除漂移） | ① 修订期间副栏/左栏/详情胶囊/引导正文均优先展示「方案修订中」（信息色调），「标为通过」「重新挑刺」均为禁用，且 `reconcile_design_docs_sha256_on_refresh` 因 `plan_dispatch_active` 与 `aborted_plan_reconcile_guard` 守卫不提前或中止后穿透递增 `design_revision`；② 写盘派发正常闭合当帧先 `clear_plan_dispatch` 再执行 `reconcile` 升版随后才进入 `should_auto_dispatch_critic`（拿新 `design_revision` 派发挑刺，不被下一帧补升版标废），无运行中修订且版本失配时旧 `Block` 展示「已修订 · 待重审」且卡片胶囊经 `stale_verdict_pill_label` 展示「历史阻塞 · 方案已修订」，旧 `Pass` 保持「已过期 · 需重审」及「版本已过期」；③ `proposal_content_drifted == true` 态下 `None` 仍立即定格为 `Some(H_half)`，后续用户改方案为 `H_user` 并清除漂移后正常对账而非被当作半成品吞掉 |
| `TC-36` | 「挑刺与校验」子页隐藏副栏状态、左栏短状态词与详情唯一胶囊收敛 | 在「方案」页依次切换「方案文档」「挑刺与校验」「涉及仓库」子页，并分别选中左侧「方案挑刺」与「规范校验」 | ① 仅在「方案文档 / 涉及仓库」子页右上角展示 `design-subbar-critic-status`（可点击跳转），进入「挑刺与校验」子页后副栏状态隐藏；② 左侧「审查与校验」列表展示紧凑短状态词（如「修订中」「阻塞」「待重审」「已过期」）；③ 右侧详情页仅顶栏保留唯一 `status_pill`，`render_critic_detail_pane` 下方引导卡片不再渲染重复的「当前状态：xxx」标题行（`render_validate_detail_pane` 本身无该行） |
| `TC-37` | 关闭/删除会话即时释放运行态、手动 `×` 复位同步态、全路径 `agent_exited` 异常退出兜底及跨帧半成品抑制 | ① 分别关闭持有非人工 `Doing` 任务、持有 `Review` 审查权、以及正在运行 `plan_bundle`/`incremental_recompute`/`amend_explore`（含 `design_sync_in_progress = true`）的终端，以及手动点击方案写盘派发横幅 `×`；② 模拟写盘方案阶段（含 `proposal_content_drifted == true` 下的 `incremental_recompute`）终端处于 `Starting`/`Idle`/`Busy` 时未走 `close_terminal` 直接异常退出至 `Exited` 或消失（覆盖 `check_dispatch_poll` 路径 A、后续连续多次 1.5s 刷新路径 B 以及改半成品文件后未完成即退出的存量旧 v1/`v2:` 基线场景），随后再测试再次改写方案文档、执行 `spec sync-design` / 确认同步或经全部 4 处写盘方案派发入口（`resume_paused_planning_dispatch`、`state.rs:21660` 单工件写盘、`finish_plan_bundle_dispatch`、`dispatch_incremental_recompute`）重新派发 | ① 关闭终端即时将非人工 `Doing` 释放回 `Todo`（清空 `assignee`/`stop_hook_hint` 并记录 `session_released`）、清空 `Review` 匹配 `reviewer` 并重置 `review_delivered = false`、清理三槽活跃派发并复位 `design_sync_in_progress = false`；手动 `×` 取消写盘方案派发同样清除 `auto_replan_in_flight` 并复位 `design_sync_in_progress = false`；② 异常退出经 `state.rs:3915-3951`、`check_dispatch_poll`（`L3956-4023`）与 `refresh_openspec_snapshot_with_fetch` 全阶段自动清理三槽与 `design_sync_in_progress = false`，强制 `just_closed_plan_dispatch = false` 不误触自动挑刺；4 处写盘中止入口写入 `aborted_plan_reconcile_guard`（前 3 处无条件触发刷新递增 `openspec_refresh_seq` 作废旧在途响应），首帧（含 `proposal_content_drifted == true` 态）捕获定格半成品指纹并使后续多次 1.5s 刷新持续跳过半成品 `reconcile` 与旧 v1/`v2:` 基线升级至 `v3:`，直至用户再次修改方案文档、执行 `spec sync-design` / 确认同步或经全部 4 处写盘入口重新派发才解除抑制 |
| `TC-38` | 「开始执行」回收存量与同名复用孤儿 `Doing`、重开/单派离线修复与详情兜底 | ① 构造执行会话已离线/删除或 `task.assignee == None`（含空串）的存量非人工 `Doing` 任务（含原唯一终端 `agy-1` 被删后点击「开始执行」拉起同名新终端 `agy-1` 的场景）与 `[人工验收]`/`@user` `Doing` 任务后点击「开始执行」；② 对执行会话离线的任务分别点击「退回待办」「重新派发」与查看详情页横幅及时间线（含同名 `shell` 干扰、`@` 前缀与 `assignee == None`） | ① 「开始执行」通过 `reclaim_orphan_keys` + `newly_spawned` 调用 `flow_mark_parallel_tasks_doing_ex` 自动回收离线孤儿及同名新复用孤儿 `Doing`（清 `stop_hook_hint`、刷新 `updated_at` 并追加 `parallel_dispatched` 历史事件，严格跳过 `[人工验收]` 与 `@user` 认领任务）；② `flow_reopen_task` 清理离线 `assignee`，`dispatch_task_locked` 校验离线后回退 `StageSlot::Implement`；③ `is_task_assignee_alive` 排除 `shell` 且清洗 `@` 前缀，非人工 `Doing` 详情头部展示次级「退回待办」，离线时展示唯一离线告警恢复横幅（统一取代原离线 `stop_hook_hint` 且 `task.assignee == None` 展示「未绑定在线执行会话，任务无法继续自动推进」不拼接空 `@`）并提供一键「退回待办」与「重新派发」，时间线将 `session_released` 渲染为「会话释放」 |

---

## 13. v7 多仓范围确认、徽章与 SpecHub 分支对齐用例（1A + 2A）

| 用例编号 | 覆盖能力 | 操作步骤与输入 | 预期可观察结果 |
|---|---|---|---|
| `TC-39` | 全局移除/转参考清理确认弹窗、`Esc` 关闭、徽章收敛与含 SpecHub 末仓统一放开 | ① 从看板「方案 → 涉及仓库」冗余建议或调整子仓触发移除/转只读参考仓（含 `code_view` 移除入口，命中仅含生成方案文档二次确认），分别按 `Esc`、切工作区或点取消；② 移除冗余仓后观察建议徽章；③ 在含 SpecHub Worktree 中通过移除与转只读参考仓移除最后一个误选业务仓，并在 CLI `arbiter-ctl repo remove` 与另一含未提交改动/未推送提交业务仓触发移除 | ① 居中渲染全局模态确认弹窗（展示待清理文件并区分「确认清理并移除」与「确认清理并转为只读参考仓」），`Esc`/切工作区/取消均清零 `pending_repo_remove_confirm`；② 冗余建议移除后徽章准确展示「已移除」（重挂载收敛为 `Dismissed`）；③ UI `design_view` / `code_view`（`unmount_sub_repo`）与转参考仓均支持含 SpecHub 退回 0 业务仓待探索态，CLI `arbiter-ctl repo remove` 保持默认拦截最后业务仓，脏工作区仍由 `RemoveGuardError` 拦截 |
| `TC-40` | 领单 SpecHub 分支自动对齐、独立外部 SpecHub 默认基准兜底、基准覆写始终生效、安全剥离、`refs/heads/` 防误判与全路径重置清零 | ① SpecHub 默认分支为 `main`（含 `hub_cfg.repo_name == None` 且 `proj.find_repo(&hub_key) == None` 的独立外部 SpecHub 场景），分别以 `origin/change/foo`（自定义分支）、`change/foo`/`feature/bar`（本地斜杠分支）、`origin/main` 与 `origin/develop`（默认/受保护来源分支）领单打开新建工作区弹窗，观察基准分支、`new_ws_spec_hub_branch_preset` 与 SpecHub `→ <branch>` 预览并创建；② 分别测试手动覆盖、弹窗内切换项目下拉、点击 SpecHub 重置默认按钮、关闭/取消/`Esc`、提交及快捷键(`⌘N`)/侧栏 `+` 重开普通弹窗；③ 存在同名 Tag 时创建 Worktree | ① 任意非空来源分支（含 `origin/develop`）均始终写入 `new_ws_repo_base_overrides[hub_key]` 确保新 Worktree 从来源分支拉出不丢提交；`strip_remote_branch_prefix` 仅剥离 `refs/remotes/<remote>/`、`refs/heads/` 或已知远端前缀，不误伤本地斜杠分支 `change/foo`/`feature/bar`；独立外部 SpecHub 回退 `detect_default_branch(&hub_cfg.path)` 参与条件 ② 比对，不误预设其默认基准分支；仅自定义非默认/非受保护来源分支预置 `change/foo`，默认/受保护来源分支预设保持 `None`（业务仓维持 `code_repo_template`）；② 手动覆盖优先，切项目/重置默认/全关闭及取消与普通打开入口均清空 `new_ws_spec_hub_branch_preset = None`，预览与创建一致；③ `refs/heads/<branch_name>` 判定不被同名 Tag 误导检出 detached HEAD |

## 14. v7 多仓校验豁免、0 业务仓探索与冗余仓方案收敛用例（3A + 4A + 5A）

| 用例编号 | 覆盖能力 | 操作步骤与输入 | 预期可观察结果 |
|---|---|---|---|
| `TC-41` | 总分仓 `spec validate` 元数据判定豁免 `CHANGE_NO_DELTAS`（兼容非零退出码与 `enrichTopLevelError`）与真错误零放宽 | 在含 SpecHub 的总分仓 Worktree（含 1+ 业务仓与移除末仓后的 0 业务仓场景）使 SpecHub 无 `specs/` 且未写 `skip_specs: true`：① 业务仓有效及 0 业务仓时执行 `arbiter-ctl spec validate` 与 UI 校验（实测 `openspec validate --json --no-color` 返回非零退出码且 `enrichTopLevelError` 追加文本）；② 破坏总仓 `proposal.md` 或 `.openspec.yaml` 语法再校验；③ 在非 SpecHub 单仓模式或业务子仓缺少 `specs/` 时校验 | ① 总分仓（含 0 业务仓）由 SpecHub 元数据精确识别，即使 CLI 返回非零退出码仍解析 `stdout` JSON 并以子串包含（`contains("Change must have at least one delta")`）精准豁免 `CHANGE_NO_DELTAS`（注明无需写入 `skip_specs: true`）；② 总仓真错误（缺 `proposal.md`/YAML 语法错/`CHANGE_SKIP_SPECS_CONFLICT`）与非 SpecHub 单仓/业务子仓无 `specs/` 均严格失败拦截；③ 生成的规划自检提示词均指向 `arbiter-ctl spec validate` 且禁止补写 `skip_specs: true` |
| `TC-42` | 0 业务仓直接触发 AI 探索规划与静态命中预检 | 在含 SpecHub 且业务仓数为 0（存在未挂载候选仓）的 Worktree 中：① 查看「方案 → 涉及仓库」提示；② `proposal.md` 未提及候选仓 vs 提及某候选仓时点击「一键生成方案」（分别测试自动补充与手动确认模式） | ① UI 展示信息态引导文案；② 静态命中候选仓先弹 `PlanPrecheckPrompt` 供一键「挂载并生成」或「跳过继续」，未命中直接放行进入 `is_zero_business_worktree` 分支且绝不回退写 SpecHub；自动模式探索后 `repo add` 并按最终仓数出齐方案，手动模式报 `--kind missing --pause` 确认后自动续跑 |
| `TC-43` | 冗余仓排除禁写与去“卸载”描述、单仓禁生成 `overall-design.md` 及残留清理 | ① 双仓中 1 仓被勘察判定无需改动并报 `--kind redundant`；② 卸载冗余仓降为单业务仓时剩余唯一业务仓已存在旧 `overall-design.md` | ① 冗余仓目录无任何规划文档生成，保留仓的 `design.md`/`tasks.md`/`specs/` 等均无冗余仓改造内容或“卸载/移除 Worktree”描述，且有效需改仓仅 1 个时不生成 `overall-design.md`；② 降为单仓检出旧 `overall-design.md` 时不静默删除，UI 展示明确提示与一键删除入口，增量修订提示词指示合并有价值内容后删除旧文件 |

## 15. v7 CLI 真实模型探测与可搜索下拉选择器用例（6A）

| 用例编号 | 覆盖能力 | 操作步骤与输入 | 预期可观察结果 |
|---|---|---|---|
| `TC-44` | 多 CLI 真实探测引擎、10s 超时回收与 `~/.arbiter/model-cache.json` 缓存 | 对已安装的 `codex`、`claude`、`agy`、`cursor-agent`、`grok`、`opencode`、`aider` 及配置 `models_cmd` 的第三方 CLI 触发探测，并在无网或超慢脚本下触发 10s 超时刷新 | 探测走真实 CLI 命令/stdio 管道（零 Token、不写历史会话），收到结果或 10s 超时立即回收子进程无僵尸残留；结果落盘 `~/.arbiter/model-cache.json`（TTL 600s）；超时或离线保留上次真实缓存不清空 |
| `TC-45` | 阶段协同策略、Swarm `+ Agent ▾` 与看板新建会话可搜索模型下拉 | 分别在「CLI 设置 → 阶段默认协同策略」、Swarm 顶部 `+ Agent ▾` 与看板新建会话选择器展开模型下拉：测试首开秒出、多词搜索（含 350+ 项）、置顶默认、回车自定义 ID、手动「刷新」及无 `model_flag` CLI | 下拉 0ms 秒出缓存并在后台去重静默刷新过期项；支持按 ID/名称即时过滤、置顶「跟随 CLI 默认」与回车采用自定义模型 ID；无 `model_flag` CLI 保持禁用；`+ Agent ▾` 与看板新建会话选模型后成功透传 `model_override` 启动终端 |

## 16. v7 Stop-Hook 权威忙闲状态机与无 Hook 终端保活用例（7A）

| 用例编号 | 覆盖能力 | 操作步骤与输入 | 预期可观察结果 |
|---|---|---|---|
| `TC-46` | `arbiter-ctl hook` 三厂商协议、首次启动与 `Idle` 回车/只读 IPC 不假忙、`WaitingApproval` 保护及双路径 1s 缓冲串行出队 | ① 在外部/Arbiter 环境执行 `arbiter-ctl hook agy-pre-invocation|cursor-before-submit`；② 新启动 `agy`/`claude`/`cursor-agent`（`has_stop_hook == true`，覆盖挂载常驻 MCP Server 子进程场景）输出欢迎横幅（`Starting`），随后分别测试思考超 3.5s、`Idle` 态按空回车/`/help`/`/clear`、`Idle` 态与 `WaitingApproval` 态调用只读 `arbiter-ctl peers`/`spec status`、`Busy` 态调用 `arbiter-ctl` IPC 以及 `Stop` 上报 `Idle` 后提示符重绘；③ 在 `Stop -> Idle` 1s 缓冲内分别由自动接力与看板人工点击触发 `deliver_or_enqueue_locked` 投递、`start_scheduler_loop` 队列（2 条消息）及人工 `inject_bracketed_paste`；④ 在挂载常驻 MCP Server 子进程且卡 `Busy` 时测试 `Ctrl+C` 结算 `Idle` 及再次入 `Busy`（`inject_bracketed_paste`、`set_explicit_state(Busy)`、`WaitingApproval -> Busy`）与「立即投递」 | ① `hook` 始终返回合法 `{}`（无环境变量 exit 0）且 `agy`/`claude`/`cursor-agent`（`beforeSubmitPrompt` + `stop`）配置迁移完整；② 即使挂载常驻 MCP 子进程，`Starting` 态欢迎横幅输出不翻 `Busy` 且不校验 `has_active_children`，在 3.5s 正常结算 `Idle` 不死锁，`Busy` 态超 3.5s 不抢跑，提示符重绘与 `Idle` 态键盘提交（非 `WaitingApproval`）及 `Idle` 态泛化 `arbiter-ctl` IPC 均不翻 `Busy` 杜绝假忙死锁（`Busy` 态泛化 IPC 仅刷新 `last_output_at`），`WaitingApproval` 也不被泛化 IPC 覆盖；③ `deliver_or_enqueue_locked`（`human_sender` 与非人类双分支统一）与 `start_scheduler_loop` 均校验 `!is_in_stop_idle_grace()`，缓冲 1s 后串行出队 1 条，全部入 `Busy` 路径与 `try_settle_idle` 消费结算 `Idle` 后均清零 `ctrl_c_interrupt_at = None` 与 `stop_idle_at = None`；④ 常驻 MCP 下 `Ctrl+C`（3s）短静默兜底不校验 `has_active_children` 正常结算 `Idle` 与「立即投递」单条脱困有效 |
| `TC-47` | 无原生 `Stop` Hook CLI `Starting` 防卡死、双阈值有限静默上限（15s/30s）与非 `NotifyState` IPC 保活 | 启动 `codex`/`gemini`/`opencode` 等无 Hook AI CLI 会话，分别测试无常驻子进程与挂载常驻 MCP Server / npm 包装子进程双场景：① 观察首次启动 `Starting -> Idle`；② 无子进程时测静默 5s、静默 14s（中途调用非 `NotifyState` `arbiter-ctl spec status`）及静默满 15s；③ 存在活跃/常驻子进程时测静默 14s、静默 20s、中途调用非 `NotifyState` IPC 刷新计时及完全静默满 30s | ① 无论是否存在常驻 MCP/包装子进程，`Starting` 均在短静默（≤ 3.5s）无条件结算 `Idle` 不卡死；② 无子进程时 15s 内保活 `Busy`、满 15s 结算 `Idle`；③ 存在活跃/常驻子进程时在 15s–30s 期间保活 `Busy` 并在静默满有限上限 30s 后兜底结算 `Idle`（不永久假忙死锁，队列可正常出队与自动接力）；④ 任意非 `NotifyState` `arbiter-ctl` IPC 立即刷新 `last_output_at` 重置静默计时（跳过 `WaitingApproval`/`Exited`） |

## 17. v7 提示词去强制单测与规则优先级用例（8A）

| 用例编号 | 覆盖能力 | 操作步骤与输入 | 预期可观察结果 |
|---|---|---|---|
| `TC-48` | 规划/并行开发/打回提示词去单测强推与用户规则优先声明 | 触发方案一体化规划、单任务/并行开发派发（含无/有外部互审）、任务打回，检查生成的 `openspec/prompts/*` 及任务指令文本 | 模板顶部均显式声明「用户全局规则与仓库规则优先级高于 Arbiter 内置流程模板」；全文及 `tasks.md` 规范、`test-plan.md` 引导与 `spec submit` 指令均不含“写单测 / 跑单测 / 单元测试”强制要求，统一改为编译与静态校验 |

## 18. v7 看板全链路状态机根因治理用例（9A）

| 用例编号 | 覆盖能力 | 操作步骤与输入 | 预期可观察结果 |
|---|---|---|---|
| `TC-49` | `design_sync_in_progress` 重启自愈与人工任务多变体自愈 | ① 构造磁盘 `flows/*.json` 残留 `design_sync_in_progress: true` 后重启；② 任务标题含 `[人工/DBA]`、`【人工】`、`[手动]`、`[manual]` 被 AI 认领/派发，或存量状态中人工 `Doing` 任务绑定 AI `assignee` | ① 冷启动 `load_overlay_disk` 立即复位 `design_sync_in_progress = false`，刷新对账、挑刺与自动回流恢复正常；② 全部人工任务变体均被 `flow_claim_task`/`flow_dispatch_task` 拦截，且加载/合并时自动将 AI 占坑人工 `Doing` 自愈回 `Todo`（清空 `assignee`/`reviewer`/`stop_hook_hint`） |
| `TC-50` | 外部互审自审互斥过滤、强制拦截与 `Review` 态再勾 `[x]` 还原及幂等、存量 v1/旧 `v2:` 升级 `v3:` 及 `test-plan.md`/Wiki 防升版 | ① 在 `external_code_review == false` 下构造历史脏 `prev.reviewer == assignee` 任务勾选 `[x]`；在 `external_code_review == true` 下构造 `default_reviewer == assignee` 及 `default_reviewer == None` 勾选 `[x]`；再对既已 `Review` 态任务在 `tasks.md` 再次误勾 `[x]` 并分别在 `default_reviewer == None` 与关开关场景触发二次轮询同步；② 加载含 `test-plan.md` 的存量旧 `v2:` 基线（与无前缀 v1 基线）工作区，分别直接编辑 `test-plan.md` / 文末追加 `技术文档 Wiki：\nhttps://...` 并刷新及 `spec sync-design` | ① `external_code_review == false` 时先清空脏自审 `prev.reviewer = None` 且不误拦直接置 `Done`；`external_code_review == true` 时即使 `default_reviewer == assignee` 或 `None` 均强拦进 `Review` 且不写入自审 `reviewer`（保持 `reviewer = None`）；既已 `Review` 态再勾 `[x]` 经 `MergeTasksOutcome::revert_done_keys` 同步将 `tasks.md` 还原为 `[ ]` 且不重复追加时间线事件，二次轮询恒幂等保持 `Review` 绝不跌回 `Done`（提示词仅调 `spec submit`）；② 现行指纹 `v3:` 自动兼容 v1 与旧 `v2:`（含 `test-plan.md`）原地静默升级不升版、不清挑刺；后续改 `test-plan.md` 或回写文末 Wiki 均不触发 `design_revision` 升版 |
| `TC-51` | 解除无活跃工作区早退、活跃/后台分流巡检不污染全局快照、切回自动衔接与 7A 防横幅早消 | ① 在工作区 A 启动后台方案/实施派发后立刻切到工作区 B（或令 `active_workspace_id == None`）观察期间工作区 A 终端经历 `Busy -> Idle` 或写盘 `agent_exited` 并检查工作区 B 全局 `openspec_snapshot`/`openspec_loading`，数秒后再经 `select_workspace` 切回 A；② Stop-Hook 终端长思考期间观察派发横幅、蓝点与 `stop_hook_hint` | ① 解除 `active_workspace_id` 早退阻塞且 `last_ui_meta` 按 `WorkspaceId` 独立保留；在工作区 B 停留或无活跃工作区期间，后台工作区 A 不调用 `refresh_openspec_snapshot`（绝不污染工作区 B 的 `openspec_snapshot`/`openspec_loading`/`openspec_refresh_seq`），持续维护 `seen_busy`、退出清理及写盘中止 `aborted_plan_reconcile_guard` 登记；切回 A 时 `select_workspace` 触发单工作区 `refresh_openspec_snapshot` 完整执行 `clear_plan_dispatch`、定格、对账与自动挑刺/回流衔接；② 长思考期间不误触发 `Idle`，`dispatch_cooldown_ready` / `should_clear_*` 与 `mark_stop_hook_hint_locked` 不提前清横幅或误报空闲停滞 |

## 19. v8 「交付」一等公民主 Tab 与全宽双栏工作区用例

| 用例编号 | 覆盖能力 | 操作步骤与输入 | 预期可观察结果 |
|---|---|---|---|
| `TC-52` | 顶栏 5 主 Tab、唯一次级刷新 CTA、来源 Scope 保持、跨工作区/切变更复位、`⌘D` 往返与空变更放行 | ① 切入「交付」Tab（含从「需求/开发/BUG」切入、点击「可归档」直达，以及已停留在「交付 → 阶段交付」且 `archive_ready_hint == true` 时点击顶栏 `交付 · 可归档`，分别检查顶栏、副栏与步骤 2 卡片）；② 测试已归档/切工作区重启，以及从停留在「归档收尾」的工作区切换至另一工作区/切换变更/删除工作区后再点击「交付 (N)」；③ 按 `⌘D` 往返与按 `Esc`；④ 空变更与 `Scratch` 模式进入「交付」 | ① 呈 5 主 Tab 且无窄抽屉；顶栏 `primary_cta` 固定为唯一次级「刷新状态」（`board-primary-deliver-refresh`），副栏无重复刷新按钮，仅步骤 2 卡片保留「执行归档 / 顺序归档」唯一主 CTA；切入调用 `mark_deliver_view_initialized` 保留来源推导 `DeliverScope` 不被重置为 `All`，且已停留在「交付 → 阶段交付」点击 `交付 · 可归档`（`board-tab-deliver`）仍放行切入「归档收尾」；② 可归档态展示绿勾与「可归档」，已归档不误亮，且切工作区/切变更/删空工作区后 `deliver_drawer_tab` 复位为「阶段交付」、`board_prev_sub_view_before_deliver` 无残留；③ `⌘D` 往返，`Esc` 不关闭；④ 空变更/`Scratch` 放行 |
| `TC-53` | 全宽双栏工作区、Diff 跳转返回保持、本地自检保留、`PushOrigin` 不丢失及代码/Diff 页普通推送防误写 | ① 在「交付」Tab 下切换「阶段交付」与「归档收尾」；② 在「阶段交付」查看自检列表、勾选提交/推送（分别覆盖单仓推送与批量推送）并在推送途中立即切换至「方案/开发」主 Tab，以及点击文件名跳 `MainTab::Diff` 后切回；③ 在「归档收尾」点击单仓推送或步骤 2/3 批量归档推送后立即切换至「方案/开发」主 Tab 等待异步完成；④ 停留在「交付 → 归档收尾」（及「交付 → 阶段交付」）时点击文件跳至 `MainTab::Diff` 或切至 `MainTab::Code`（保持 `board_sub_views == Deliver`），在代码页/Diff 页点击普通推送（`push_workspace_repos`） | ① 双栏全宽布局完整保留 `FlowCheckKind::Manual` 自检项且文件/按钮横向舒展；② 跳 Diff 返回仍停留在「交付」Tab；③ `push_workspace_repos` 与 `deliver_repo_with_selection_inner`（由 `deliver_repo_with_selection` 调用）均在启动异步推送前按 `active_tab == MainTab::Board && active_board_sub_view() == BoardSubView::Deliver` 同步捕获 `PushOrigin`（`Archive` / `StageDeliver(DeliverScope)` / `Other`），推送途中切往其他主 Tab 后归档路径仍精准置为 `ArchivedPushed` 与写入 `"archive"` 阶段事件，阶段交付路径仍精准回写对应 `DeliverScope` 的交付阶段事件；④ 从交付跳 `MainTab::Diff` 或 `MainTab::Code` 点击普通推送时捕获为 `PushOrigin::Other`，不置 `archive_irreversible_executed`/`ArchivedPushed`，也不向 `overlay.stage_history` 写入伪造 `"archive"` 或阶段交付事件（`is_overlay_archived` 不被污染） |

## 20. v9 LSP 按语言独立并发安装/升级/卸载与状态隔离用例

| 用例编号 | 覆盖能力 | 操作步骤与输入 | 预期可观察结果 |
|---|---|---|---|
| `TC-54` | Node 系目录物理隔离（`node/<lang>`）、旧目录兼容升级后防复活与外部版本守卫 | ① 打开独立 LSP 管理中心，同时并发点击安装 TypeScript（`@vtsls/language-server`）与 Vue（`@vue/language-server`），以及安装 npm 路径 Python（`basedpyright`）；② 在 `~/.arbiter/tools/lsp/node` 预先存在旧版 `intelephense` 与 `vtsls` 时打开管理中心并查看版本，随后仅卸载 `intelephense`；③ 再将 `vtsls` 升级安装至 `node/typescript`（使新旧目录并存），最后对 `TypeScript` 与 `Vue` 分别点击卸载；④ 本机存在系统外部 `/usr/local/bin/vtsls` 时切换为外部路径查看版本展示 | ① 新装均写入 `~/.arbiter/tools/lsp/node/<lang>`（TypeScript/Vue/PHP/Python 隔离互不竞争 `node_modules`），安装成功；② 存量旧目录无需重装即可准确显示来源与版本，新隔离目录优先命中；卸载旧共享目录中 `intelephense` 仅执行 `npm --prefix .../node uninstall` 而不误删同目录 `vtsls`；③ 卸载从旧目录升级而来的 `vtsls` 时同步清理 `node/typescript` 与旧共享目录残留（或在缺 `npm` 时明确提示残留二次卸载），绝不“卸载成功却降级复活”；卸载 `Vue` 直接清理 `node/vue`；④ 系统外部路径不误读托管目录 `package.json` 版本 |
| `TC-55` | 按 `LspTaskKey` 分桶并发、防重入、Java `jdtls` 与 `JDK 21` 按钮/芯片独立禁用、重读磁盘配置、防误清与双向合并 | 在独立 LSP 管理中心并发发起 TypeScript 升级、Go 安装、Java `jdtls` 安装（或 `upgrade_jdtls`）与 `JDK 21` 安装（`JavaJdk21`）：① 在 TypeScript 升级未结束时再次点击 TypeScript「强制覆盖重装」，同时检查 `pending_uninstall_lsp` 残留是否清理；② 在 `JDK 21` 安装期间观察 Java Hero 卡片（「一键安装 jdtls / 升级 / 卸载」）、高级配置按钮、`java-jdtls-pick`/`java-jdtls-auto`/`java-jdtls-chip` 与 `java-jdk21-install`/`java-jdk-pick`/`java-jdk-auto`/`java-jdk-chip` 状态，验证 `JDK 21` 先落盘 `selected_java_home` 后 `install_jdtls` 完成、`JavaJdk21` 替换 `temurin-21` 瞬间 `execute_lsp_plan_task(Java)` 完成、及 `Lang(Java)` 替换 `jdtls` 期间 `install_jdk21` 完成三种并发时序，并在切换芯片时验证入口守卫与无 `java_lsp_checking` 被强清倒灌；③ 在任务执行期间切换至 Rust 修改自定义命令/参数后点击「保存配置」；④ 检查全部任务结束后的 `lsp_servers.toml`、`java_lsp.json`、`~/.arbiter/cache/lsp_version_status.json`、Java 已同步文档版本缓存与活跃 LSP 热更新 | ① 异语言之间及 `jdtls` 与 `JDK 21` 之间并行执行互不阻塞；② 同目标 TypeScript 重复点击被防重入拦截，启动安装/升级自动清理同语言陈旧卸载确认条；③ `JDK 21` 安装期间 Hero 卡片/高级配置 `jdtls` 按钮与 `java-jdtls-pick`/`java-jdtls-auto`/`java-jdtls-chip` 均保持可用（仅 `JDK 21` 按钮/芯片禁用且入口守卫拦截，覆盖切换使用 `java_lsp_check_seq` 代际刷新无旧探测倒灌）；`install_jdk21` 先落盘新 `selected_java_home` 后 `install_jdtls` 完成会重读最新磁盘配置探测（不误判 `installed: false`），`temurin-21` 替换瞬间 `execute_lsp_plan_task(Java)` 不误清 `selected_java_home`，`install_jdk21` 完成不向 `lsp_version_status.json` 写入 `NotInstalled` 也不覆写较新 `jdtls` 探测，且双任务通过 `merge_java_lsp_status` 双向增量合并保留各自最新有效状态；④ Rust 手动保存配置与各语言探测结果均完整保留不发生 Lost Update，`upgrade_jdtls` 同步清理 Java 文档版本缓存；⑤ `lsp_version_status.json` 经进程锁与唯一 `.tmp.<pid>.<seq>` 原子合并完整有效，无残留临时文件、无缺漏语言 |
| `TC-56` | 并发「一键升级 (K)」、部分探测态非强制检查更新、重开弹窗保护、防脏写与防倒灌 | ① 触发语言 A（或 `JavaJdk21`）处于忙碌状态（且分别构造 `lsp_probe_statuses` 全满与仅含部分语言的 `0 < len < 8` 部分探测状态）；② 在忙碌期间先后触发非强制检查更新 `check_lsp_updates_async(false)`（如打开弹窗自动触发）、点击顶栏「检查更新」、调度页「一键重探本机 Shell 环境」及关闭并重开管理中心弹窗（`open_lsp_settings`）；③ 在长耗时「检查更新」仍未返回期间完成语言 D 的单任务升级；④ 点击顶栏「一键升级 (K)」并发升级 B（正常）与 C（断网或模拟失败） | ① 「一键升级 (K)」仅按 `busy_direct_lsp_langs()` 排除忙碌语言 `Lang(l)`（`JavaJdk21` 忙碌时不阻塞 `jdtls` 升级）；② 无论全满还是 `0 < len < 8` 部分探测态，非强制与强制「检查更新」及「一键重探」（独立 `lsp_env_probing` 通道）均不被阻塞且按 `LspLangId::all()` 过滤 `!skip_langs` 构造 `effective_probes`（对全部非忙碌缺失语言补探并检查版本，绝不漏检，且发起前与写回时均跳过 `busy_lsp_langs()` 含 `JavaJdk21 -> Java`），目录替换瞬间绝不将 `NotInstalled` 写脏磁盘缓存，重开弹窗不整表覆写 `lsp_version_statuses`；③ D 的单任务最新结果因 `lsp_lang_result_epoch` 校验不被旧全量检查倒灌覆盖（同步自愈磁盘缓存）；④ B 成功热刷新生效，C 失败仅写自身日志与「在终端运行」兜底且不中断 B |
| `TC-57` | Master-Detail 多任务可视化、顶部环境重探/并发汇总条、Java 双任务日志聚合/ID 参数化与 Homebrew 锁独立兜底 | ① 触发「一键重探本机 Shell 环境」并同时发起 ≥ 2 个语言任务（含 1 个进行中、1 个已成功、1 个已失败及 1 个模拟 Homebrew 锁报错），以及构造 Java 同时存在 `Lang(Java)`（成功）与 `JavaJdk21`（失败）双任务日志/进度态并选中 Java；② 观察弹窗顶部提示条、顶栏按钮、左侧 8 语言导航微标、与右侧详情面板并先后操作 Java 双日志条的「复制 / 在终端运行 / × 关闭」按钮及顶部并发汇总条胶囊 | ① 弹窗顶部在重探时显示独立 `lsp_env_probing` 提示条，在 `lsp_tasks_busy.len() > 1` 时显示一行紧凑并发汇总条，点击对应语言胶囊（按 `id_slug()` 参数化）可直接切至该语言详情；② 顶栏「检查更新」、右侧「保存配置」及非忙碌语言操作按钮均保持可用，Java `jdtls` 与 `JDK 21` 按钮/芯片各自独立禁用；③ 左侧 8 语言列表各自展示独立忙碌/成功/失败状态微标，Java 日志微标遵循失败优先于成功聚合展示红标；④ 右侧详情仅展示当前选中语言对应任务键的进度、结果日志、「复制」、「在终端运行」与单目标 `×` 关闭按钮，Java 双任务并存时双日志条与各自按钮均以 `LspTaskKey::id_slug()` 参数化 ID 独立响应、互不冲突，Homebrew 锁报错走单语言失败日志与「在终端运行」兜底 |

## 3. Bug 回归用例（测试反馈）

| TC-BUG-1 | BUG-1 回归：审查通过或人工完成任务后 2 秒内被旧快照回滚为 Review 并反擦 tasks.md（修复任务 #[bug][p0] 修复 bug-1：审查通过或人工完成任务后 2 秒内被旧快照回滚为 revi） | 按 `bugs/BUG-1.md` 复现步骤重放，并回归关联功能主流程 | 原缺陷不再复现，关联主流程无回退 |
