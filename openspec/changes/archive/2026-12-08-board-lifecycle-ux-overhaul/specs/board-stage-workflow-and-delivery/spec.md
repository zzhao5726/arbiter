# 看板全生命周期统一交互、变更传播与协同自适应交付规范

## Purpose

将看板重构为「需求 | 方案 | 开发 | BUG」4 纯文字主 Tab 与四阶段 100% 同构双栏工作区，移除 4 步流程图条、4 列横向看板、底部双折叠区及终端右侧速览抽屉；将交付与归档收口至右侧非阻塞「交付抽屉」，引入 4 种协同模式自适应、临时索引精确提交、`DeliveryRecord` 检查点与四层变更传播规范。

## REMOVED Requirements

### Requirement: 看板 3 主阶段统一 4 步流程条、软门禁与非破坏性阶段回退
**Reason**: 看板重构为「需求 | 方案 | 开发 | BUG」4 纯文字主 Tab、36px 无框二级子导航与四阶段同构双栏，彻底移除原 3 主 Tab 与 48px 4 步流程图条、4 列横向看板及终端右侧抽屉。
**Migration**: 软门禁与 `stage_history` 非破坏性回退能力迁移至新增 Requirement `看板四主阶段同构双栏布局、软门禁与非破坏性阶段回退`。

### Requirement: 横切阶段交付弹窗与独立归档收尾弹窗解耦
**Reason**: 原全屏居中交付弹窗、独立归档弹窗及顶栏独立「归档收尾」按钮合并收口至右侧非阻塞「交付抽屉」（Tab 1 阶段交付 / Tab 2 归档收尾）。
**Migration**: 原有作用域切换、本地自检及子仓→总仓顺序归档能力迁移至新增 Requirement `右侧非阻塞交付抽屉与协同模式自适应增量交付`。

### Requirement: 活跃派发态唯一收口至 4 步流程条与跨 Tab 状态点
**Reason**: 4 步流程图条已取消，派发态调整为对应阶段顶部单行轻量派发条与非当前主 Tab 的 6px 状态点。
**Migration**: 活跃派发态跳转聚焦、`×` 手动关闭及防误清状态机迁移至新增 Requirement `活跃派发态单行轻条与跨 Tab 状态点收口`。

### Requirement: 「② 方案」视图主按钮去重、并行开发告警纠偏与冗余占位移除
**Reason**: 「方案」子视图已重构为纯粹工件清单与右侧原地预览，不再在左侧栏保留「全量重新生成」次级 Popover 菜单（`重写方案` 已唯一收口至顶栏 `···` 菜单）。
**Migration**: 主按钮去重、排除人工验收任务与双策略重写保护迁移至新增 Requirement `四层轻量变更传播与全量重写双策略保护` 及 `单入口去重与极简文案零术语泄露规范`。

### Requirement: 常驻并行开发警告与看板抽屉重复操作清理
**Reason**: 终端视图已彻底移除右侧速览/操作抽屉实现全宽暗色终端，不再需要维护抽屉内派发条与重复操作清理规则。
**Migration**: 终端全宽无抽屉约束及重写方案按需覆盖风险提示由 `看板四主阶段同构双栏布局、软门禁与非破坏性阶段回退` 与 `四层轻量变更传播与全量重写双策略保护` 承载。

## MODIFIED Requirements

### Requirement: 方案挑刺结论上报、规范校验持久化与审查徽标真实化
系统 MUST 保留 `spec critic pass|block` 与 `ValidateSnapshot` 持久化能力，扩展 `CriticVerdict.design_revision` 与 `design_critic_reviewed_design_rev` 实现提案与方案双版本对齐（`cur_design_rev == 0` 兼容旧数据），版本不一致时显示「已过期 · 需重审」；在「方案 → 挑刺与校验」原地渲染 `CriticVerdict` 正文与校验报告，详情顶栏唯一收口 `标为通过`、`重新挑刺`、`重新校验`。

#### Scenario: 挑刺 Agent 上报通过或阻塞后流程条回写结论
- **WHEN** 已派发方案挑刺的 Agent 执行 `arbiter-ctl spec critic pass "结论"` 或 `arbiter-ctl spec critic block "结论"`
- **THEN** `pass` 后写入当前 `(proposal_version, design_revision)` 且状态转为「已通过」，`block` 后显示「挑刺阻塞」；在「方案 → 挑刺与校验」详情顶栏可执行「标为通过」「重新挑刺」「重新校验」

#### Scenario: 规范校验结果重启保留并在文档变化后标记已过期
- **WHEN** 用户在 UI 或 AI 通过 `arbiter-ctl spec validate` 完成规范校验后重启 Arbiter，随后方案文档内容发生变化
- **THEN** 重启后校验状态保留，多仓 `design_docs_sha256` 指纹变化后自动标记为「已过期」

#### Scenario: 已跳过徽标仅在显式跳过时展示
- **WHEN** 已有任务开始执行，且挑刺分别处于「已派发但未上报结论」「从未挑刺」「用户显式选择跳过」
- **THEN** 挑刺状态分别显示「已挑刺·待确认」「未审查」「已跳过」，不再仅凭任务进度推断「已跳过」

#### Scenario: 挑刺与校验子视图原地渲染完整结论正文与校验报告
- **WHEN** 挑刺 Agent 上报带长正文的原因，且需求版本不变但方案经局部修订递增 `design_revision`
- **THEN** 右侧原地详情完整渲染 `summary`、`reporter`、`at` 及校验报告；仅方案递增 `design_revision` 时原挑刺结论自动失效并显示「已过期 · 需重审」

### Requirement: 任务阶段流程条完成判定排除人工验收并补全完成态
「开发」主阶段 MUST 采用 `320px` 扁平任务清单（标题 `任务清单 (N)`）+ 右侧原地详情，移除 4 列横向看板、底部双折叠区及 UI「波次/Wave」术语；主 CTA `开始执行` 按 `depends_on` 自动并发调度；新建任务弹窗（`⌘N`）支持标题、前置依赖与执行者；详情头部提供「反馈方案不足」回流「方案」；完成率判定 MUST 排除纯 `[人工验收]` 任务。

#### Scenario: 仅剩人工验收任务进行中时前两步显示完成
- **WHEN** 仅剩 `[人工验收]` 任务进行中，其余非人工验收任务已完成且自检通过
- **THEN** 自动实施与审查阶段判定为完成，详情区与核对清单清晰标注人工验收项

#### Scenario: 全部完成且无待交付仓库时第 4 步显示完成
- **WHEN** 全部任务完成且不存在待交付仓库，或已执行归档
- **THEN** 结项核对清单与交付状态显示全部就绪完成

#### Scenario: 开发视图采用扁平清单加原地详情并按依赖自动并发执行
- **WHEN** 用户在「开发」按 `⌘N` 创建带前置依赖的任务，随后点击主 CTA `开始执行`
- **THEN** 新建任务弹窗仅包含标题、前置依赖与执行者（无「波次」字段），左侧以 40px 扁平清单展示任务，后端按 `depends_on` 自动并发调度就绪任务

#### Scenario: 普通开发任务通过「反馈方案不足」原地回流方案修订
- **WHEN** 开发人员在普通任务详情点击「反馈方案不足」
- **THEN** 系统自动携带任务 ID、标题与背景跳转至「方案」视图原地触发修订，无需先提报 Bug

### Requirement: 多需求并行切换工作区隔离、加载空窗期防误触与拍板上下文强绑定
在既有 `WorkspaceId` 隔离与异步代次守卫基础上，`BoardSubView::Bugs`、各阶段二级子导航、选中 Bug ID 与选中仓库 MUST 按 `WorkspaceId` 隔离；切换工作区或变更 MUST 清理 `deliver_selected_files`、`amend_source_bug_ids`、`task_design_feedback_context`、`attachment_image_preview`、`show_create_task_modal`；左侧工作空间树为切换上下文唯一入口。

#### Scenario: board_sub_view 与 amend_explore_session_choice 按工作区隔离且首次切入智能默认落点
- **WHEN** 用户在需求 A 停留在「开发」，随后切换到尚未有子视图记忆的待拍板需求 B（或存在各自 `amend_explore_session_choice` 的需求 B）
- **THEN** 需求 B 首次进入自动落到「需求」且保留各自独立的 `amend_explore_session_choice`（切回需求 A 时仍还原为「开发」）

#### Scenario: 切换工作区或切换变更时关闭未提交弹窗并清空跨工作区草稿缓冲
- **WHEN** 用户在需求 A 的变更拍板弹窗、新建任务弹窗或新建需求弹窗输入草稿，或勾选交付文件后切换至需求 B，再打开需求 B 对应弹窗
- **THEN** 原未提交弹窗在切换时关闭，需求 A 的草稿缓冲、`deliver_selected_files` 与关联上下文全部清零，不会串入需求 B

#### Scenario: 拍板与变更弹窗强绑定并展示目标上下文拒绝跨需求串台提交
- **WHEN** 用户打开「发起需求变更」或「新建需求」弹窗并确认拍板提交
- **THEN** 弹窗头部明确展示目标工作区名称与变更标识，提交路径严格基于锁定捕获的 `target_ws_id` 与 `spec_root`/`change` 校验并写盘执行

#### Scenario: 快照加载空窗期禁止误显拍板生成按钮或未加载空态
- **WHEN** 切入已有 `proposal.md` 的需求工作区并立即点击进入「看板」，此时异步快照刷新尚未返回
- **THEN** 系统回退 `workspace_flow_config` 准确判定 `proposal.md` 存在性，不误显未加载空态或错误主按钮

#### Scenario: 快照与漂移探测代次守卫及异步派发回调禁止越权劫持当前工作区焦点
- **WHEN** 需求 A 正在后台执行旧请求，用户在返回前快速切到需求 B
- **THEN** 过期工作区或旧 `seq` 的结果被静默丢弃；需求 A 的派发回调不越权切走需求 B 界面或抢夺终端焦点

#### Scenario: 两段式变更探索与拍板指令落盘按工作区目录严格隔离
- **WHEN** 两个并行工作区同时针对同名变更或同修订号发起两段式变更探索与拍板修订
- **THEN** 阶段一与阶段二指令文件均分别落盘于各自 `~/.arbiter/workspaces/{ws_id}/prompts/`，互不覆盖

#### Scenario: 顶栏取消重复变更下拉选择器，改绑收口至更多菜单
- **WHEN** 用户查看看板顶栏或需要同工作空间改绑变更
- **THEN** 顶栏不再展示独立变更名称与下拉框，仅在 `···` 菜单内提供改绑变更入口

## ADDED Requirements

### Requirement: 看板四主阶段同构双栏布局、软门禁与非破坏性阶段回退
看板顶栏 MUST 收敛为 `需求 | 方案 | 开发 | BUG` 4 纯文字主 Tab 与右侧 3 控件（`[唯一主 CTA]`、`[交付 (N)]`、`[···]`），取消 4 步流程图条、4 列看板、底部折叠区与终端右侧抽屉；四大主阶段及子视图 MUST 统一采用 36px 无框子导航 + `320px` 左清单 + 右原地详情，并保留软门禁与 `stage_history` 回退；`Cmd+K` 仅在非终端焦点触发搜索以保护终端清屏。

#### Scenario: 四主 Tab 同构双栏与终端全宽无右侧抽屉及快捷键保护
- **WHEN** 用户切换查看「需求」「方案」「开发」「BUG」及「终端」主视图，并在终端与非终端焦点分别按 `Cmd+K`
- **THEN** 看板四阶段均为 36px 无框子导航 + `320px` 左清单 + 右原地详情；切至「终端」后全宽铺满无右侧抽屉；终端聚焦按 `Cmd+K` 仍执行清屏清历史，非终端聚焦按 `Cmd+K` 打开全局搜索

#### Scenario: 软门禁允许跨步切换与非破坏性回退持久化
- **WHEN** 方案未挑刺时切入「开发」，或执行撤销标脏、恢复基线等回退并加载存量工作区
- **THEN** 系统允许跨步浏览，回退不删业务源码且写入 `stage_history`，旧工作区文件通过 `#[serde(default)]` 零报错反序列化

### Requirement: 右侧非阻塞交付抽屉与协同模式自适应增量交付
点击 `交付 (N)` 或按 `⌘D` MUST 滑出右侧 `420–540px` 非阻塞「交付抽屉」（Tab 1 阶段交付 / Tab 2 归档收尾）；`render()` 热路径 MUST 仅读后台异步缓存的协同模式与仓库状态；精确提交 MUST 采用临时 `GIT_INDEX_FILE` 隔离提交（支持 unborn/Renamed，拦截合并态，不误清未选暂存区），支持纯推送场景与 `target_ws_id` 异步锁定，并按 `DeliveryRecord` 生成增量模板。

#### Scenario: 4 种协同模式自适应分流、热路径零阻塞与单业务仓 Worktree 判定
- **WHEN** 需求总仓分别为本地目录、`MainDirect` 远程主干仓或单业务仓 Worktree（`spec_hub == None`），且带 `change_id` 子仓存在 `.openspec.yaml`
- **THEN** 主线程渲染零阻塞读取后台缓存；本地目录不计数且免提交；单业务仓 Worktree 正确识别为 `SingleRepoRemote`；`MainDirect` 主动纳入且仅允许勾选 `<change_dir_name>` 下的 `proposal.md`/`.openspec.yaml` 并在推送前 `ff-only`；`BUG` 作用域同步包含 `tasks.md`

#### Scenario: 临时索引精确提交保护暂存区、纯推送与切换工作区不串台
- **WHEN** 仓库存在已暂存文件 A、重命名或修改文件 B、`unborn branch`/`MERGE_HEAD` 边界、仅含本地提交的纯推送仓，以及提交异步期间切换工作区
- **THEN** 临时 `GIT_INDEX_FILE` 精确提交 B（保留 A 的暂存状态、携带 `orig_path`、拦截 `MERGE_HEAD`）；纯推送跳过提交直接 `push_repo`；`DeliveryRecord` 精准写入原 `target_ws_id`

#### Scenario: 多轮增量交付模板与归档 4 步向导不可逆标示
- **WHEN** 分两轮完成任务交付，随后切换至抽屉 Tab 2 执行 OpenSpec 归档推送与 MR
- **THEN** 第 2 轮提交说明仅含新增完成任务且时间轴按轮次记录 `DeliveryRecord`；Tab 2 仅聚焦归档步骤并在外部推送/MR 后标示不可逆状态

### Requirement: 活跃派发态单行轻条与跨 Tab 状态点收口
活跃派发态（`proposal_finalize` / `critic` / `apply`）MUST 唯一收口至对应阶段顶部单行轻量派发条（点击聚焦目标终端、`×` 结束）与非当前激活主 Tab 旁的 6px 状态圆点，顶栏与左清单禁止重复堆叠胶囊，并延续 `seen_busy` 与 15 秒冷却期防误清机制。

#### Scenario: 派发态在单行轻条与跨 Tab 微点展示且不误清
- **WHEN** 处于 `critic` 或 `apply` 活跃派发态并切换主 Tab
- **THEN** 对应阶段顶部展示单行轻条可跳终端或手动清除，其他 Tab 仅见对应标签旁 6px 微点，派发初期不被初始 `Idle` 误杀

### Requirement: 四层轻量变更传播与全量重写双策略保护
`FlowRuntimeOverlay` MUST 新增 `design_revision`、`design_docs_sha256`、`tasks_synced_design_rev`：需求变→方案轻横幅；多仓方案变（排除 `proposal.md` 与 `bugs/`）→递增 `design_revision`、失效双版本挑刺与校验并在开发展示轻横幅；任务提交/打回/重开→已通过命令自检项标 `Stale`；存在非 `Todo` 任务触发「重写方案」MUST 由 `dispatch_openspec_plan_bundle_with_mode` 执行增量重构或全部重规划。

#### Scenario: 多仓指纹变化自动失效挑刺并触发轻横幅与命令自检项标脏
- **WHEN** 多仓 Worktree 中任一业务子仓手工修改 `design.md`（或修改 `proposal.md`/`bugs/`），以及开发执行提交或打回
- **THEN** 业务子仓 `design.md` 变化递增 `design_revision` 并失效挑刺与校验（`proposal.md`/`bugs/` 不误触发设计指纹失效），开发顶部出现 `方案已修订 · 待核对任务`；任务提交/打回后已通过命令自检项自动转为 `Stale`

#### Scenario: 存在已开工进度时重写方案弹出双策略二次确认
- **WHEN** 工作区存在 `Doing` 或 `Done` 状态任务，用户点击「方案 → `···` → 重写方案」
- **THEN** 二次确认弹窗高亮并行开发覆盖风险并提供「增量重构（保留未受影响已完成任务）」与「全部重规划」两个专用派发模式

### Requirement: 单入口去重与极简文案零术语泄露规范
看板主界面 MUST 遵守 10 组单入口去重约束与极简文案硬约束（按钮 2–6 字、标题 ≤6 字无括号流程图、横幅 ≤20 字无导游词、隐藏 `波次/Wave`/顶栏 `v2/r2` 前缀/`BranchPr`/`MainDirect`/`DeveloperAmend` 等内部术语），并基于 `UiTokens` 适配线性浅色色板与深色模式可读性。

#### Scenario: 10 组动作单入口收口与零内部术语暴露
- **WHEN** 巡检全部阶段视图、弹窗与交付抽屉文案及交互入口
- **THEN** 10 组高频操作各仅保留 1 个归属入口，无内部英文枚举或「波次」术语泄露，深浅色双主题对比度正常
