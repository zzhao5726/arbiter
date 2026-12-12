## ADDED Requirements

### Requirement: 交付归档面板成功日志默认折叠与过时提示自动收起
交付抽屉「2. OpenSpec 归档 & 知识沉淀」卡片 MUST 按归档成败分流日志展示：归档成功态条目默认折叠原始英文 CLI stdout/stderr 日志，仅展示紧凑摘要行（`成功` 胶囊 + 仓库名 + 知识路径 + 精简规范同步计数如「同步 N 项规范」+「查看日志 ▸ / 收起日志 ▾」按需展开按钮）；归档失败态条目 MUST 默认展开错误详情以便排查；归档全部完成后 MUST 自动收起过时的「未记录建树基准」黄色确认条并切换顶部状态胶囊与说明为已归档态（避免显示「未绑定变更，已禁点归档」），未归档前的建树基准确认提示 SHALL 压缩为单行短文案并将详因收进 Tooltip。

#### Scenario: 归档成功态默认折叠英文原始日志且失败态默认展开排查
- **WHEN** 执行 OpenSpec 归档后分别出现全部成功与部分仓库失败结果，并在成功条目点击「查看日志 ▸」
- **THEN** 成功态默认折叠原始英文 CLI 输出，仅展示 `成功` 胶囊、仓库名、知识路径、同步计数与展开按钮，点击后按需展开完整日志；失败态条目默认展开完整错误输出

#### Scenario: 归档完成后自动收起过时建树基准提示与未归档前单行压缩
- **WHEN** 存在未记录建树基准提示的工作区完成 OpenSpec 全部归档（含未归档前对比）
- **THEN** 未归档前确认提示以单行短文案呈现（详因收进 Tooltip）；归档全部完成后自动隐藏过时的黄色「未记录建树基准」确认条并将顶部状态胶囊与说明切换为已归档状态

### Requirement: 看板任务弹窗单模式单主按钮与智能上下文预选
看板「发起变更」「新建需求」「提案探索」「BUG 修复」弹窗 MUST 取消双提交冲突与多余模式开关，底栏仅保留「取消」+ **1 个唯一蓝色主按钮**（`⌘+Enter` 严格等价触发）；「发起变更」顶部两段切换精简为「只读探索」（主按钮「开始探索」）与「修订需求」（主按钮「更新文档」/「拍板更新」），两模式均保留一致会话选择器：未探索默认选中「只读探索」，存在有效探索摘要落盘或原探索会话在线时自动默认切至「修订需求」（主按钮「拍板更新」）并预选原探索会话（显式勾选探索会话优先级高于阶段复用策略）；「新建需求」弹窗中「需求孵化」仅留「开始孵化」（取消并排「定稿需求」），「直接建变更」仅留「创建提案」。

#### Scenario: 发起变更与新建需求弹窗智能预选、单模式唯一蓝色主按钮及显式会话优先
- **WHEN** 用户分别在无探索历史与已有探索摘要/在线探索会话时打开「发起变更」、切换「只读探索」/「修订需求」、打开「新建需求」切换「需求孵化」/「直接建变更」，或按下 `⌘+Enter`
- **THEN** 任意模式下底栏仅渲染「取消」与唯一蓝色主按钮且 `⌘+Enter` 等价触发；未探索默认「只读探索」（「开始探索」），探索就绪或原会话在线自动切至「修订需求」（「拍板更新」）并锁定原会话（显式选择优先于阶段复用）；「新建需求」孵化仅留「开始孵化」且无并排「定稿需求」

### Requirement: 看板 5 主阶段状态驱动单一主按钮与显性目标终端胶囊
看板 `需求 | 方案 | 开发 | BUG | 交付` 5 阶段列表头 MUST 按实际状态展示唯一主 CTA，且 `需求`/`方案`/`开发` 主 CTA 左侧 MUST 外露「派发目标胶囊」（直显并可就地切换目标会话），`···` 收口为分区工具菜单：
- `需求`：派发运行中禁用并显「处理中...」；探索摘要就绪自动切为「拍板更新」（活跃/就绪横幅一步直达）；常规已有提案态主按钮统一称「发起变更」；
- `方案`：检测到需求漂移自动升格「增量同步」；生成/挑刺/修订运行中禁用；挑刺通过且已有任务称「进入开发」（缺任务称「生成任务」）；
- `开发`：有就绪待办显「开始执行 (N)」；无可用待办或全员执行中禁用；全完成且无未闭环缺陷切「前往交付」；
- `BUG`：按状态展示单一推进主按钮；`交付`：顶栏刷新收敛为纯图标按钮（带 Tooltip）。

#### Scenario: 跨 5 阶段流转时列表头动态呈现唯一状态主按钮与派发目标胶囊
- **WHEN** 同一变更依次流转经过需求派发/探索就绪/常规提案、方案漂移/运行/缺任务/挑刺通过、开发待办/执行/全部完成、BUG 及交付阶段，并点击派发目标胶囊切换会话
- **THEN** `需求`/`方案`/`开发` 均按状态准确渲染单一主按钮（「处理中...」/「拍板更新」/「发起变更」、「增量同步」/「进入开发」/「生成任务」、「开始执行 (N)」/「前往交付」）并在左侧外露派发目标胶囊；`交付` 顶栏刷新呈现纯图标按钮；辅助工具清晰收归 `···` 分区菜单

### Requirement: 看板详情顶栏 1 主 + 1 次 + ··· 与自然动词统一
看板任务与 BUG 详情页顶栏 MUST 限制为「1 个主动作 + 1 个高频次动作 + `···` 菜单」，将「编辑」「删除」「认领」「标记完成」「反馈方案不足」「检查更新」等收口至 `···` 并消除详情头与提示横幅重复按钮；全文 MUST 统一自然动词（`推进状态` →「派发执行」、`通过勾选` →「审查通过」、`开发者改需求` →「站内改需求」、`等产品改需求` →「待外部更新」、`需求已吸收` →「无需修复」）；「需求 → 变更记录」头部仅留最紧迫 1～2 动作（其余入子页 `···`）。

#### Scenario: 检视任务、BUG 与变更记录详情顶栏动作密度与统一自然动词
- **WHEN** 用户依次查看任务详情、BUG 详情与「需求 → 变更记录」详情顶栏
- **THEN** 任务与 BUG 详情顶栏可见动作不超过 `1 主 + 1 次`，统一呈现「派发执行」「审查通过」「站内改需求」「待外部更新」「无需修复」等自然动词且与横幅无重复；「变更记录」头部仅保留 1～2 项紧迫动作

### Requirement: 业务子阶段细粒度会话复用（`<slot>:<sub_stage>`）
`crates/arbiter-swarm/src/flow.rs` MUST 将阶段复用从粗粒度 3 槽位升级为 15 个细分业务阶段键 `<slot>:<sub_stage>`（`planning:discovery`、`planning:proposal`、`planning:amend_explore`、`planning:amend`、`planning:plan`[方案规划/增量重算/挑刺修订共用]、`planning:overall-design`/`design`/`specs`/`tasks`/`test-plan`、`planning:bug_triage`、`planning:bug_design`、`critic:design`、`code_review:<change_key>`、`implement:apply`、`implement:bug_fix`）；匹配 MUST 仅依精确 `phase_tag` 与重命名解耦、兼容 `<slot>` 前缀统计且隔离 `code_review:*`，并忽略无冒号旧粗粒度终端。

#### Scenario: 同子阶段连续复用、不同子阶段互不串台及重命名解耦与旧标签隔离
- **WHEN** 工作区中存在用户重命名后的 `planning:proposal` 终端与升级前遗留仅带 `"planning"` 标签的旧终端，用户分别触发需求提案（`planning:proposal`）、规划/增量修订（`planning:plan`）与方案挑刺（`critic:design`）
- **THEN** 重命名后的 `planning:proposal` 在同子阶段继续被精确复用，`planning:plan` 与 `critic:design` 不污染 `planning:proposal` 也不复用仅带旧粗标签 `"planning"` 的历史会话，而同属 `planning:plan` 的规划生成与挑刺修订可稳定复用同一规划会话

### Requirement: 待拍板探索上下文持久化闭环与状态条去重
看板阶段状态模型（`FlowRuntimeOverlay.pending_amend_explore`）MUST 持久化未消费的提案影响探索上下文（含基线 `proposal.md` SHA-256 指纹、探索摘要路径、原探索会话信息、关联 BUG IDs 与 `banner_dismissed`），确保应用重启后自动恢复：运行中禁用主按钮（`处理中...`）并显示 `影响探索中 · @agent（运行中）`；原探索会话回归空闲且存在未消费摘要时状态条切至 `探索结论已就绪 · @agent`（仅支持点击聚焦原终端与 `×` 折起状态条而不销毁上下文且不堆砌多余按钮），顶栏主 CTA 稳定为 `拍板更新`；打开弹窗自动切入 `修订需求`（主按钮 `拍板更新`）、回填摘要、预选原在线会话与关联 BUG，并提供显式 `放弃本轮探索`；完成提案更新或显式放弃后立即清理上下文并恢复 `发起变更`。

#### Scenario: 待拍板探索跨重启恢复、点击 × 折起保留上下文与放弃/更新清场
- **WHEN** 用户发起提案影响探索并等待摘要就绪后依次执行：点击状态条 `×` 关闭、重启 Arbiter 后打开「发起变更 / 拍板更新」弹窗，最后分别测试点击「放弃本轮探索」与完成提案 `proposal.md` 更新
- **THEN** 探索就绪条仅显示 `探索结论已就绪 · @agent` 并仅支持点击聚焦终端与 `×`；点 `×` 仅隐藏状态条不销毁 `pending_amend_explore`，重启后顶栏主 CTA 仍为 `拍板更新`；弹窗自动定位「修订需求」（`拍板更新`）并预选原在线会话、摘要与关联 BUG；点「放弃本轮探索」或完成提案更新后上下文彻底清零并恢复 `发起变更`

### Requirement: 外部独立代码审查默认开启、取消编码内自审与终端令牌鉴权防自审
工作区 `external_code_review` MUST 默认开启（保留存量 `false` 并提供单横幅互斥开启入口，移除「内部自审」文案）；无论开关如何，编码提示词 MUST 取消自审并统一校验后 `spec submit`；后端 MUST 以终端专属鉴权令牌结合 `ApprovalCaller` 硬拦截作者自审及任一开关态下的 IPC 人类保留名；提前手改 `[x]` 与正常 `spec submit` MUST 共享 `Idle/Queued/InFlight/Delivered/Failed` 状态机与 `dispatch_id` 幂等防重投。

#### Scenario: 外部审查默认开启、存量显式关闭保留与开发页一键开启提示
- **WHEN** 分别新建缺省 `external_code_review` 的工作区、加载持久化 `"external_code_review": false` 的存量工作区进入「开发」Tab，并点击提示条「一键开启」
- **THEN** 新工作区默认开启外部独立代码审查；存量显式关闭工作区保留关闭状态不静默覆写，开发页无「内部自审」文案且在无更高优横幅占槽时显示关闭提示条；点击「一键开启」即时启用外部审查

#### Scenario: 彻底取消编码会话内自审与基于终端哈希注册表的跨重启鉴权硬拦截
- **WHEN** 分别在外部审查开启与显式关闭状态下派发编码任务，以及由实现者本人、伪造 `ARBITER_AGENT=user|human` 的 IPC 终端（无论开关开/关）、伪造 `ARBITER_AGENT=<reviewer>` 的开发终端、升级前无令牌存量托管审查终端、桌面重启重连 (`attach_hosted`) 后的既持令牌独立审查终端，或看板用户点击「审查通过」(`DesktopHuman`) 发起审批；并检查 `ListTerminals`/`HostTerminalMeta` 与 `ipc-active.json`
- **THEN** 双态编码提示词均零自审要求；`ListTerminals` 与 `ipc-active.json` 不含任何审批凭据（仅 `0o600` `terminal-caller-tokens.json` 存单向哈希）；重启重连后的原托管审查终端凭原 `ARBITER_TERMINAL_TOKEN` 正常通过审批，`DesktopHuman` 正常放行；`IpcTerminal` 一律拒绝人类保留名与伪造终端名，无令牌旧终端 IPC 审批 Fail-Closed 拒绝且自动补派跳过旧终端并转交/拉起带令牌新审查终端

#### Scenario: 提前手改 [x] 回退与正常 spec submit 共享持久化五态状态机与两阶段双写恢复闭环
- **WHEN** 开启外部代码审查时先由手改 `[x]` 触发回退，分别模拟：① 意图落盘与 `inboxes.json` 写盘失败；② `inboxes.json` 已存（含 `pending_overlay_commit = true`）而 `Delivered` 未存即重启且调度器先于对账触发；③ Phase 2 已写 `Delivered(old_did)`、Phase 3 未解锁且原审查终端失活时孤儿改派写 `Queued(new_did)` 失败或两写之间退出；④ `DeferredCommitRetry` 后先经历普通 `save_inboxes_disk_locked` 与首次常驻对账失败，再仅恢复磁盘可写而不重启、不手工调用对账
- **THEN** 意图与 `inboxes.json` 写失败均安全回滚；冷启动调度跳过 `pending_overlay_commit = true` 包至 `recover_pending_code_reviews` 落盘 `Delivered` 后单次放行；孤儿改派先确认 `write_overlay_disk(Queued, new_did)` 成功才删 `old_did`（失败或中断不丢包，恢复后清理过时包按 `new_did` 单次续派）；常驻 `state.rs:4539` → `process_pending_code_reviews` 入口前置调用 `reconcile_pending_review_commits()`，首次失败保留 `needs_review_commit_reconcile = true` 且普通保存不抹包，恢复可写后自动重试原 `did` 落盘 `Delivered` 并自动放行单次投递

## MODIFIED Requirements

### Requirement: 需求页顶栏主按钮按子页动态切换与单入口去重
看板「需求」页顶栏主按钮 MUST 随二级子页（`ReqSubTab`）与需求状态动态切换并保持单入口：处于「孵化」子页时顶栏主按钮 MUST 为「新建孵化」并移除左栏列表头重复「新建孵化」按钮（保留空态引导）；处于「提案 / 变更记录」子页时顶栏主按钮按状态动态切换（派发运行中禁用显「处理中...」、探索摘要就绪切换「拍板更新」、常规已有提案态统一称「发起变更」并在左侧外露派发目标胶囊，工具收入 `···`），移除提案详情右上角重复的「发起变更」按钮，并将「变更记录」头部收敛至最紧迫 1～2 动作。

#### Scenario: 需求页切换孵化与提案子页保持单入口顶栏主按钮
- **WHEN** 用户在「需求」页切换「孵化」「提案」「变更记录」子页及不同提案状态（运行中 / 探索摘要就绪 / 常规已有提案）
- **THEN** 「孵化」子页顶栏主按钮显示「新建孵化」且左栏列表头无重复入口；「提案 / 变更记录」按状态展示「处理中...」/「拍板更新」/「发起变更」单一主 CTA 及派发目标胶囊（其余收归 `···`），提案详情右上角无重复按钮且「变更记录」头部仅保留 1～2 项紧迫动作

### Requirement: 顶栏一等交付主 Tab、可归档状态判定与全宽双栏工作区
看板顶栏 MUST 扩展为 5 一等主 Tab（需求 | 方案 | 开发 | BUG | 交付），移除右侧独立交付按钮与窄抽屉；全员 `Done`、无 Open Bug、`deliver_count == 0` 且存在未归档活跃变更时「交付」Tab 显绿勾与「可归档」；「交付」为全宽双栏，顶栏刷新收口为纯图标刷新按钮（带 Tooltip）、副栏去重、主 CTA 留步骤 2、切入锁 Scope、切区/变/删空复位，异步推送前置捕获 `PushOrigin`（`MainTab::Board && BoardSubView::Deliver`）。

#### Scenario: 未满足全部条件或归档后切工作区重启均不显示可归档提示
- **WHEN** 工作区尚有未完成 `[人工验收]` 任务、存在未关闭 Open Bug、`deliver_count > 0`，或已完成归档（含切工作区与重启后依据 `stage_history` 持久化判定）时查看看板顶栏
- **THEN** 第 5 主 Tab 保持常规「交付」或 `交付 ({deliver_count})` 样式（不渲染覆盖文字的 6px 绿点），且顶栏右侧不再渲染独立交付抽屉按钮与窄抽屉面板

#### Scenario: 全部任务与缺陷清零且无待交付改动时切换可归档样式
- **WHEN** 工作区存在活跃未归档变更、全部任务（含 `[人工验收]`）均 `Done`、无未关闭 Open Bug 且 `deliver_count == 0`
- **THEN** 顶栏第 5 主 Tab「交付」展示绿色对勾图标、`可归档` 状态胶囊及“全部任务已完成且无待交付变动，点击打开归档收尾”Tooltip

#### Scenario: 点击可归档主 Tab 直达归档收尾子页、锁定 Scope 并同步归档状态
- **WHEN** 处于可归档就绪态且用户不在「交付 → 归档收尾」页面，点击顶栏「交付 · 可归档」主 Tab，在「归档收尾」步骤 2 /「阶段交付」发起批量或单仓推送并在推送期间切换至其他主 Tab，或在保持 `board_sub_views == Deliver` 的情况下从「交付」跳转 `MainTab::Diff` / `MainTab::Code` 点击普通推送
- **THEN** `open_deliver_board_view` 先记忆来源 Tab 并置好来源推导 `DeliverScope` 后调用 `mark_deliver_view_initialized(ws_id)`，定位至「归档收尾」并同步快照；顶栏在 `BoardSubView::Deliver` 下收口为纯图标刷新按钮（`board-primary-deliver-refresh`，带 Tooltip），副栏右侧无重复刷新按钮，唯一步骤 2 卡片保留「执行归档 / 顺序归档」主 CTA；`push_workspace_repos` 与 `deliver_repo_with_selection_inner` 在异步推送前同步前置捕获 `PushOrigin` 且校验 `active_tab == MainTab::Board && active_board_sub_view() == BoardSubView::Deliver`（非交付页普通推送记为 `PushOrigin::Other`，不误写归档或阶段交付事件）

#### Scenario: 全宽双栏交付工作区、⌘D 往返切页与空变更/Diff 返回及切工作区复位保持
- **WHEN** 用户点击「交付」主 Tab 或按 `⌘D`（含在空变更/Scratch 模式、按 `Esc`、或从文件 Diff 预览返回看板），或从已归档停留在「归档收尾」的工作区切往另一工作区/切换变更/删除工作区后再次进入「交付」
- **THEN** 「阶段交付」（含保留 `FlowCheckKind::Manual` 的本地自检）与「归档收尾」均以复用 36px 二级子导航栏（无右侧重复刷新按钮）的左右双栏全宽工作区渲染；`⌘D` 在「交付」与上一主 Tab 之间往返切换，`Esc` 不关闭主 Tab，空变更/Scratch 可正常进入「交付」，跳转 Diff 返回后仍停留在「交付」Tab；切工作区/切变更/删空工作区均同步复位 `deliver_drawer_tab = DeliverDrawerTab::default()` 并清理 `board_prev_sub_view_before_deliver`

### Requirement: 终端空闲提示条语义降噪、自动清除与人工任务隔离
AI 终端在线空闲触发的 `stop_hook_hint` 提示条 MUST 展示 `@<agent> 已空闲，任务仍在进行中`，操作收敛为仅保留「查看终端」与「× 忽略」（移除额外内联快捷投递按钮）；目标终端已离线或删除时（在线判定 MUST 排除 `shell` 且清洗 `@` 前缀）MUST 由离线 `Doing` 告警恢复横幅统一取代原离线 `stop_hook_hint` 分支；终端恢复 `Busy` 时 MUST 自动清除提示；`mark_stop_hook_hint_locked` 与渲染守卫 MUST 严格排除 `[人工验收]` 及人类认领任务。

#### Scenario: 提示条降噪文案区分在线空闲与离线恢复取代分支
- **WHEN** AI 终端执行中的 `Doing` 任务触发 `stop_hook_hint`，目标终端分别处于在线空闲与离线/已删除状态
- **THEN** `is_task_assignee_alive` 排除 `shell` 且清洗 `@` 前缀；在线空闲时展示 `@<agent> 已空闲，任务仍在进行中`，仅提供「查看终端」（聚焦该终端）与「× 忽略」（清除提示）；目标终端离线或已删除时由离线 `Doing` 告警恢复横幅统一取代，不再渲染离线 `stop_hook_hint` 提示条

#### Scenario: 终端恢复 Busy 输出时自动清除假滞留提示
- **WHEN** 处于空闲提示状态的 AI 终端重新产生输出进入 `Busy`（或上报 `NotifyState::Busy`）
- **THEN** `SwarmHub` 自动将该终端名下 `Doing` 任务的 `stop_hook_hint` 置为 `false`、落盘并通知界面消除提示条

#### Scenario: 人工验收与人类认领任务永不触发终端空闲提示
- **WHEN** 任意终端进入 `Idle` 或上报 `NotifyState::Idle`，工作区存在 `[人工验收]` 或 `@user` 认领的 `Doing` 任务
- **THEN** `mark_stop_hook_hint_locked` 不对其置位 `stop_hook_hint`，且详情页不渲染终端空闲提示条

### Requirement: 方案挑刺结论上报、规范校验持久化与审查徽标真实化
系统 MUST 保留 `spec critic pass|block` 与 `ValidateSnapshot` 持久化能力，扩展 `CriticVerdict.design_revision` 与 `design_critic_reviewed_design_rev` 实现提案与方案双版本对齐（`cur_design_rev == 0` 兼容旧数据），版本不一致时显示「已过期 · 需重审」；在「方案 → 挑刺与校验」子页 MUST 按左侧当前选中项精确分流顶部操作（「方案挑刺」仅留「标为通过」「重新挑刺」，「规范校验」仅留「重新校验」），详情顶栏收敛为 `1 主 + 1 次 + ···`。

#### Scenario: 挑刺 Agent 上报通过或阻塞后流程条回写结论
- **WHEN** 已派发方案挑刺的 Agent 执行 `arbiter-ctl spec critic pass "结论"` 或 `arbiter-ctl spec critic block "结论"`
- **THEN** `pass` 后写入当前 `(proposal_version, design_revision)` 且状态转为「已通过」，`block` 后显示「挑刺阻塞」；在「方案 → 挑刺与校验」右侧随当前选中聚焦展示唯一匹配操作，详情顶栏收敛为 `1 主 + 1 次 + ···`

#### Scenario: 规范校验结果重启保留并在文档变化后标记已过期
- **WHEN** 用户在 UI 或 AI 通过 `arbiter-ctl spec validate` 完成规范校验后重启 Arbiter，随后方案文档内容发生变化
- **THEN** 重启后校验状态保留，多仓 `design_docs_sha256` 指纹变化后自动标记为「已过期」

#### Scenario: 已跳过徽标仅在显式跳过时展示
- **WHEN** 已有任务开始执行，且挑刺分别处于「已派发但未上报结论」「从未挑刺」「用户显式选择跳过」
- **THEN** 挑刺状态分别显示「已挑刺·待确认」「未审查」「已跳过」，不再仅凭任务进度推断「已跳过」

#### Scenario: 挑刺与校验子视图原地渲染完整结论正文与校验报告
- **WHEN** 挑刺 Agent 上报带长正文的原因，需求版本不变但方案经局部修订递增 `design_revision`，以及用户在「挑刺与校验」左侧切换不同文档条目
- **THEN** 右侧原地详情完整渲染 `summary`、`reporter`、`at` 及校验报告，且仅渲染与左侧当前选中文档类型匹配的单一主校验/挑刺动作；仅方案递增 `design_revision` 时原挑刺结论自动失效并显示「已过期 · 需重审」

### Requirement: 方案页与需求页单横幅互斥及增量同步防并发重派
需求页、方案页与开发页顶部 MUST 最多同时显示 1 条横幅：移除「需求 → 提案」基于本地基线的黄色漂移横幅（改为在「变更记录」二级子 Tab 显示圆点提示且详情版本/基线可点击跳转），仅当 Git 协同模式存在真实可拉取远端新提交时保留外部更新横幅；移除「方案」页重复的 `design-proposal-drift-banner`；「开发」页严格按 `dispatch_bar_el > drift_banner_el > 外部审查关闭提示横幅` 单槽互斥；「增量同步」纳入运行态防并发重派。

#### Scenario: 存在活跃派发横幅时隐藏漂移横幅并禁用并发重派主按钮
- **WHEN** 方案页处于 `incremental_recompute` / `plan_bundle` / `critic` 等活跃派发态，或需求页处于活跃派发态，同时存在未同步漂移
- **THEN** 方案页与需求页各自仅渲染活跃派发横幅而不叠放漂移横幅，且增量同步运行期间方案页顶栏主按钮保持禁用状态

#### Scenario: 需求/方案冗余漂移横幅清理与开发页派发横幅互斥
- **WHEN** 用户分别处于以下状态：`proposal.md` 相对本地基线有修订但无远端可拉取提交时查看「需求 → 提案」；提案已更新需要同步时查看「方案」页顶部；「开发」页方案已修订待核对且同时存在活跃任务派发横幅 `dispatch_bar_el`
- **THEN** 「需求 → 提案」不弹出黄色漂移横幅，改在「变更记录」子 Tab 亮起提示圆点且顶部版本/基线可点击跳转；「方案」页不渲染 `design-proposal-drift-banner` 而在副栏轻量指示并保持顶栏主按钮为「增量同步」；「开发」页仅显示活跃派发横幅而隐藏 `tasks-design-revision-banner`
