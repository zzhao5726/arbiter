# board-stage-workflow-and-delivery Specification

## Purpose

定义需求变更弹窗富文本化与剪贴板图片/文件粘贴补强、两段式拍板延续探索会话、看板全生命周期四主内容阶段（需求 | 方案 | 开发 | BUG）同构双栏与一等「交付」主 Tab、单行轻条活跃派发态、协同模式自适应与临时索引精确增量交付、四层轻量变更传播与全量重写双策略、单入口去重与极简文案，以及人工验收闭环、自动挑刺回流熔断、跨会话隔离、修订指纹单一真相源与状态机自愈契约。

## Requirements

### Requirement: 需求变更弹窗富文本化与图片文件粘贴补强
「发起需求变更」弹窗 MUST 升级为 `EditorState` 富文本编辑器并复用统一「编辑 / 分屏 / 预览」三态组件（默认尺寸 `820×560`、独立 `amend-<ts>` 附件目录）；富文本剪贴板解析 MUST 优先处理 `ExternalPaths` 并支持 macOS 原生 `NSPasteboard` 图片兜底（严禁误伤普通纯文本/多行代码）、特殊路径尖括号包裹与预览 URL 解码、`heic`/`tiff` 转存 PNG、多文件换行、删附件同步清正文引用及图片缩略图点击预览。

#### Scenario: 需求变更弹窗三态编辑与独立附件目录隔离
- **WHEN** 用户打开「发起需求变更」弹窗并在「分屏」模式下粘贴图片或附件、随后清空新建需求草稿
- **THEN** 变更弹窗以 `820×560` 尺寸实时分屏高亮并预览本地图片，附件落盘至 `~/.arbiter/workspaces/<ws_id>/prompts/amend-<ts>/` 且不受新建需求 `disc-<ts>/` 清空操作误删

#### Scenario: Finder 路径粘贴与 macOS 原生图片兜底不误伤纯文本
- **WHEN** 用户从 Finder 复制含空格或中文名的文件/截图，或从浏览器/微信/飞书复制图片，以及复制多行源码分别在富文本编辑器按 `⌘V`
- **THEN** Finder 复制触发 `ExternalPaths` 优先路径插引用，浏览器/聊天复制图片通过 `NSPasteboard` 落盘 PNG 插入，多行源码粘贴按纯文本原样插入而不误触发图片兜底

#### Scenario: 特殊路径预览、格式转换与删除附件同步清理引用
- **WHEN** 用户粘贴 `heic` 图片或含空格/括号路径图片、预览并随后删除该附件标签
- **THEN** 非 PNG 图片在 macOS 自动转存 PNG 且使用 `![name](<path>)` 正确渲染缩略图与点击大图预览，删除附件标签时正文对应 Markdown 引用同步清除

### Requirement: 两段式需求变更探索至拍板上下文延续与探索横幅自动清理
处于两段式需求变更 `amend_explore` 阶段时，阶段一 MUST 约定并落盘探索结论文件路径 `~/.arbiter/workspaces/{ws_id}/prompts/amend-explore-{change}-rev{revision}-summary.md`（与阶段二拍板指令统一落盘于工作区私有 `prompts/` 目录，严禁落入全局 `~/.arbiter/prompts/` 造成多工作区覆写）；点击拍板修订打开弹窗时 SHALL 自动回填探索结论、默认预选仍在线的原探索会话并支持留空一键拍板（离线时回退新建首选 Agent 并携带结论）；检测到 `proposal.md` 已相对探索起点更新时探索横幅 MUST 自动消失且支持手动关闭。

#### Scenario: 探索会话在线时拍板自动带入结论并复用原探索会话
- **WHEN** 阶段一探索会话 `@agy-2` 仍在线且探索结论已落盘，用户点击横幅「拍板修订 proposal.md」
- **THEN** 弹窗自动回填探索结论并默认预选 `Existing("agy-2")`，允许正文留空直接点击拍板并将修订指令发回 `@agy-2` 延续上下文

#### Scenario: 探索会话离线时拍板自动回退新建首选 Agent 会话
- **WHEN** 原探索会话已退出离线，用户在拍板弹窗确认提交修订
- **THEN** 系统自动新建当前首选 Agent 会话并在拍板派发上下文中携带探索结论文件内容

#### Scenario: 外部写盘更新提案后探索横幅自动消除且支持手动关闭
- **WHEN** 探索会话仍在线期间，AI 或外部编辑器直接修改并升版了磁盘上的 `proposal.md`
- **THEN** 看板轮询刷新检测到内容或版本变化后自动清除蓝色「正在执行只读变更影响探索」横幅（且用户亦可点击关闭按钮手动结束）

### Requirement: 派发态防误清状态机与三处滞留缺陷修复
提案定稿与修订派发 MUST 写入 `active_phase: Some("proposal_finalize")` 及起点版本/SHA256；`OpenSpecDispatchState` MUST 维护 `seen_busy` 并由轮询主动驱动 15 秒冷却期，防止初始 `Idle` 误清或纯 `Idle` 断路；`critic`（确认挑刺直接清态、二次挑刺不被历史版本误清）、`apply`（排除 `[人工验收]` 任务）与 `proposal_finalize` 3 类派发态 MUST 在完成后自动清除，且全部分支保留 `×` 手动兜底。

#### Scenario: 防误清机制在派发瞬间不误杀并在阶段完成后自动消除 3 类滞留态
- **WHEN** 看板先后触发 `critic`（含同版本二次挑刺与确认通过）、`apply`（工作区包含未勾选 `[人工验收]` 任务）与 `proposal_finalize`（含修订已存在 `proposal.md` 与无 `Busy` 跳变的纯 `Idle` 超 15 秒）派发态，经历派发初期短暂 `Idle`、进入 `Busy` 后回归 `Idle` 或完成产物更新
- **THEN** 派发初期未经历 `Busy` 且未过冷却期时不因初始 `Idle` 误清（二次挑刺亦不被历史确认版本瞬清）；阶段真实完成且目标终端回归 `Idle` 或轮询超 15 秒冷却期后（`apply` 排除 `[人工验收]` 干扰、`proposal_finalize` 命中起点对比更新分支、确认挑刺立即清态）派发胶囊与状态点自动消失，无永久滞留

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

### Requirement: 看板四主阶段同构双栏布局、软门禁与非破坏性阶段回退
看板顶栏 MUST 收敛为纯文字主 Tab（`需求 | 方案 | 开发 | BUG` 四大内容阶段及一等主 Tab「交付」）与右侧 `[唯一主 CTA]` / `[···]`，取消 4 步流程图条、4 列看板、底部折叠区与终端右侧抽屉；四大内容主阶段及子视图 MUST 统一采用 36px 无框子导航 + `320px` 左清单 + 右原地详情，并保留软门禁与 `stage_history` 回退；`Cmd+K` 仅在非终端焦点触发搜索以保护终端清屏。

#### Scenario: 四主 Tab 同构双栏与终端全宽无右侧抽屉及快捷键保护
- **WHEN** 用户切换查看「需求」「方案」「开发」「BUG」及「终端」主视图，并在终端与非终端焦点分别按 `Cmd+K`
- **THEN** 看板四内容阶段均为 36px 无框子导航 + `320px` 左清单 + 右原地详情；切至「终端」后全宽铺满无右侧抽屉；终端聚焦按 `Cmd+K` 仍执行清屏清历史，非终端聚焦按 `Cmd+K` 打开全局搜索

#### Scenario: 软门禁允许跨步切换与非破坏性回退持久化
- **WHEN** 方案未挑刺时切入「开发」，或执行撤销标脏、恢复基线等回退并加载存量工作区
- **THEN** 系统允许跨步浏览，回退不删业务源码且写入 `stage_history`，旧工作区文件通过 `#[serde(default)]` 零报错反序列化

### Requirement: 协同模式自适应与临时索引精确增量交付
点击「交付」主 Tab 或按 `⌘D` MUST 进入「交付」全宽双栏主视图（「阶段交付」/「归档收尾」子页）；`render()` 热路径 MUST 仅读后台异步缓存的协同模式与仓库状态；精确提交 MUST 采用临时 `GIT_INDEX_FILE` 隔离提交（支持 unborn/Renamed，拦截合并态，不误清未选暂存区），支持纯推送场景与 `target_ws_id` 异步锁定，并按 `DeliveryRecord` 生成增量模板。

#### Scenario: 4 种协同模式自适应分流、热路径零阻塞与单业务仓 Worktree 判定
- **WHEN** 需求总仓分别为本地目录、`MainDirect` 远程主干仓或单业务仓 Worktree（`spec_hub == None`），且带 `change_id` 子仓存在 `.openspec.yaml`
- **THEN** 主线程渲染零阻塞读取后台缓存；本地目录不计数且免提交；单业务仓 Worktree 正确识别为 `SingleRepoRemote`；`MainDirect` 主动纳入且仅允许勾选 `<change_dir_name>` 下的 `proposal.md`/`.openspec.yaml` 并在推送前 `ff-only`；`BUG` 作用域同步包含 `tasks.md`

#### Scenario: 临时索引精确提交保护暂存区、纯推送与切换工作区不串台
- **WHEN** 仓库存在已暂存文件 A、重命名或修改文件 B、`unborn branch`/`MERGE_HEAD` 边界、仅含本地提交的纯推送仓，以及提交异步期间切换工作区
- **THEN** 临时 `GIT_INDEX_FILE` 精确提交 B（保留 A 的暂存状态、携带 `orig_path`、拦截 `MERGE_HEAD`）；纯推送跳过提交直接 `push_repo`；`DeliveryRecord` 精准写入原 `target_ws_id`

#### Scenario: 多轮增量交付模板与归档 4 步向导不可逆标示
- **WHEN** 分两轮完成任务交付，随后切换至「交付 → 归档收尾」执行 OpenSpec 归档推送与 MR
- **THEN** 第 2 轮提交说明仅含新增完成任务且时间轴按轮次记录 `DeliveryRecord`；「归档收尾」子页仅聚焦归档步骤并在外部推送/MR 后标示不可逆状态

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
- **WHEN** 巡检全部阶段视图、弹窗与交付工作区文案及交互入口
- **THEN** 10 组高频操作各仅保留 1 个归属入口，无内部英文枚举或「波次」术语泄露，深浅色双主题对比度正常

### Requirement: 顶栏一等交付主 Tab、可归档状态判定与全宽双栏工作区
看板顶栏 MUST 扩展为 5 一等主 Tab（需求 | 方案 | 开发 | BUG | 交付），移除右侧独立交付按钮与窄抽屉；仅任务非空、全员（含 `[人工验收]`）`Done`、无 Open Bug、`deliver_count == 0` 且存在未归档活跃变更时，「交付」Tab MUST 展示绿勾与「可归档」并直达归档；「交付」视图 MUST 采用全宽双栏，顶栏固定次级「刷新状态」、副栏去重、唯一主 CTA 留步骤 2 卡片，切入须锁定 Scope（`mark_deliver_view_initialized`），切工作区/切变更/删空工作区 MUST 复位 `deliver_drawer_tab` 并清理 `board_prev_sub_view_before_deliver`，且批量与单仓异步推送前 MUST 同步前置捕获 `PushOrigin` 并同时校验 `active_tab == MainTab::Board && active_board_sub_view() == BoardSubView::Deliver`（否则记 `PushOrigin::Other`，绝不误写归档或阶段交付事件）。

#### Scenario: 未满足全部条件或归档后切工作区重启均不显示可归档提示
- **WHEN** 工作区尚有未完成 `[人工验收]` 任务、存在未关闭 Open Bug、`deliver_count > 0`，或已完成归档（含切工作区与重启后依据 `stage_history` 持久化判定）时查看看板顶栏
- **THEN** 第 5 主 Tab 保持常规「交付」或 `交付 ({deliver_count})` 样式（不渲染覆盖文字的 6px 绿点），且顶栏右侧不再渲染独立交付抽屉按钮与窄抽屉面板

#### Scenario: 全部任务与缺陷清零且无待交付改动时切换可归档样式
- **WHEN** 工作区存在活跃未归档变更、全部任务（含 `[人工验收]`）均 `Done`、无未关闭 Open Bug 且 `deliver_count == 0`
- **THEN** 顶栏第 5 主 Tab「交付」展示绿色对勾图标、`可归档` 状态胶囊及“全部任务已完成且无待交付变动，点击打开归档收尾”Tooltip

#### Scenario: 点击可归档主 Tab 直达归档收尾子页、锁定 Scope 并同步归档状态
- **WHEN** 处于可归档就绪态且用户不在「交付 → 归档收尾」页面，点击顶栏「交付 · 可归档」主 Tab，在「归档收尾」步骤 2 /「阶段交付」发起批量或单仓推送并在推送期间切换至其他主 Tab，或在保持 `board_sub_views == Deliver` 的情况下从「交付」跳转 `MainTab::Diff` / `MainTab::Code` 点击普通推送
- **THEN** `open_deliver_board_view` 先记忆来源 Tab 并置好来源推导 `DeliverScope` 后调用 `mark_deliver_view_initialized(ws_id)`（确保 `ensure_drawer_initial_state` 优先按 `board_prev_sub_view_before_deliver` 推导而不被覆写为 `All`），定位至「归档收尾」并同步快照；顶栏 `primary_cta` 在 `BoardSubView::Deliver` 下固定为次级「刷新状态」（`board-primary-deliver-refresh`），副栏右侧无重复刷新按钮，唯一步骤 2 卡片保留「执行归档 / 顺序归档」主 CTA；`push_workspace_repos` 与 `deliver_repo_with_selection_inner` 在异步推送前同步前置捕获 `PushOrigin` 且必须同时校验 `active_tab == MainTab::Board && active_board_sub_view() == BoardSubView::Deliver`（推送途中切换 Tab 仍精准置为 `ArchivedPushed`/写入 `"archive"` 事件或准确记录对应 `StageDeliver` 阶段交付事件而不落错 Scope；而在 `MainTab::Diff` / `MainTab::Code` 点击普通推送捕获为 `PushOrigin::Other`，不置 `archive_irreversible_executed` / `ArchivedPushed` 也不向 `overlay.stage_history` 误写 `"archive"` 或阶段交付事件）

#### Scenario: 全宽双栏交付工作区、⌘D 往返切页与空变更/Diff 返回及切工作区复位保持
- **WHEN** 用户点击「交付」主 Tab 或按 `⌘D`（含在空变更/Scratch 模式、按 `Esc`、或从文件 Diff 预览返回看板），或从已归档停留在「归档收尾」的工作区切往另一工作区/切换变更/删除工作区后再次进入「交付」
- **THEN** 「阶段交付」（含保留 `FlowCheckKind::Manual` 的本地自检）与「归档收尾」均以复用 36px 二级子导航栏（无右侧重复刷新按钮）的左右双栏全宽工作区渲染；`⌘D` 在「交付」与上一主 Tab 之间往返切换，`Esc` 不关闭主 Tab，空变更/Scratch 可正常进入「交付」，跳转 Diff 返回后仍停留在「交付」Tab；切工作区/切变更/删空工作区均同步复位 `deliver_drawer_tab = DeliverDrawerTab::default()` 并清理 `board_prev_sub_view_before_deliver`，新工作区进入「交付」时落回默认「阶段交付」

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
方案生成/同步闭合且无漂移时 MUST 后台静默自动挑刺；`auto_critic_replan` 开启且未超上限时 MUST 异步增量修订（保留 `[x]`，不预增版本）。修订期间 MUST 优先显「方案修订中」、禁用通过/重审并防刷新提前升版（含 `clear_plan_dispatch` 先行、`aborted_plan_reconcile_guard` 跨帧抑制旧 v1/`v2:` 升级及升版后旧 `Block` 显「已修订 · 待重审」），「挑刺与校验」子页 MUST 收敛重复状态展示。三槽位 MUST 隔离，`auto_replan_in_flight` 统一收口且失败退避，`actor == "auto"` 豁免跳数且熔断出队非 `auto_hop`，`Block` 常驻「修订方案」。

#### Scenario: 挑刺阻塞修订期间准确展示方案修订中、区分旧结论升版语义并消除子页重复状态
- **WHEN** 方案针对阻塞结论正在生成或修订（`plan_generating || replan_in_flight`），或修订完成（含正常闭合先清理派发再同帧对账升版）递增 `design_revision` 后旧结论分别属于 `Block` 与 `Pass`，以及用户在「方案文档 / 涉及仓库」与「挑刺与校验」子页间切换
- **THEN** 修订中态 `CriticStepInput::badge()` 优先返回「方案修订中」（信息色调）并禁用「标为通过」「重新挑刺」，且 `refresh_openspec_snapshot_with_fetch` 先执行 `clear_plan_dispatch` 再执行 `reconcile_design_docs_sha256_on_refresh`（修订进行中受 `plan_dispatch_active` 与 `design_sync_in_progress` 双重守卫不提前升版，正常闭合当帧先升版再进自动挑刺，写盘中止后通过 `aborted_plan_reconcile_guard` 跨帧先于 `proposal_content_drifted` 定格 `Some(None)` 为 `Some(curr_sha)` 并持续跳过半成品对账与旧 v1/`v2:` 基线升级，直至磁盘指纹再变、同步闭合或经含 `resume_paused_planning_dispatch` 在内的全部 4 处写盘入口重新派发）；修订完成无运行中派发时旧 `Block` 升版显示「已修订 · 待重审」（「最近挑刺结论」卡片胶囊通过 `stale_verdict_pill_label` 显示「历史阻塞 · 方案已修订」）、旧 `Pass` 升版维持「已过期 · 需重审」（卡片胶囊显示「版本已过期」）；`design_view.rs` 文档/仓库副栏、左栏圆点、详情胶囊色与引导正文 5 处分支均完整适配新状态，进入「挑刺与校验」子页后隐藏副栏右侧 `design-subbar-critic-status`（其他子页保留跳转），左侧列表展示紧凑短状态词，右侧 `render_critic_detail_pane` 与 `render_validate_detail_pane` 仅顶栏保留唯一 `status_pill` 且 `render_critic_detail_pane` 下方卡片不再重复渲染「当前状态：xxx」标题行（`render_validate_detail_pane` 本身无该行）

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
工作区 MUST 提供默认关闭的 `external_code_review` 开关解耦方案挑刺；开启后首个 `Review` 任务 MUST 后台静默拉起并复用唯一 `code_review:<skey>` 会话（不抢焦点）。退出 `Review`、`flow_update_task_meta` 变更/清空 `reviewer` 及 `sanitize_overlay_reviewers_locked` 清空或修复分裂态时 MUST 重置 `review_delivered`（升级人工裁决时保留）；提审/派发 MUST 先检熔断并按真实投递落盘；详情与时间线完整兜底，共享决策禁广播。

#### Scenario: 外部交叉互审开关解耦方案挑刺且首个 Review 任务后台静默拉起并复用专属审查会话
- **WHEN** 工作区存在方案自动挑刺终端，分别在 `external_code_review` 关闭（默认）与开启状态下执行并行开发并在开启后连续提交多个任务至 `Review` 态
- **THEN** 开关关闭时并行开发走内置只读自审且不受方案挑刺会话影响；开启后首个 `Review` 任务后台静默拉起 1 个 `code_review:<skey>` 专属审查会话（不抢焦点）并投递审查包，同变更后续任务直接复用该会话

#### Scenario: Review 态未自动投递三端兜底、退出重置、投递失败熔断回滚与共享决策不再广播全员终端
- **WHEN** 任务进入 `Review` 态但未自动投递（含入队后台拉起、未启用开关、触发自动跳转熔断阻断或 `deliver_or_enqueue_locked` 投递失败），或任务经过任意路径离开 `Review` 态，或专属审查会话崩溃/关闭外部互审触发 `sanitize_overlay_reviewers_locked`，或打回触发 `hit_escalation == true` 停留在 `Review` 态，以及用户或终端新增共享决策
- **THEN** 入队拉起场景在提审回执中明确提示「等待审查（未自动投递，后台拉起独立审查会话中）」，其余未投递（含熔断阻断与投递失败）场景绝不往 `inboxes` 写滞留脏消息、绝不置 `review_delivered = true` 或返回 `Delivered`（`flow_submit_task_with_outcome` 回滚 `reviewer = None, review_delivered = false` 返回 `NotAutoDelivered`、`flow_deliver_code_review` 先校验 `task.assignee` 互斥防人工触发绕过自审并在失败时返回 `Err` 由调用方触发未投递兜底），提示「等待审查（未自动投递）」，协同时间线记录 `review_pending_undelivered` 且详情页仅在 `!task.escalated && !task.review_delivered` 时显示未投递横幅并提供「派发独立审查」按钮及完整中文事件标签（非熔断正常排队 `Ok(false)` 与立即注入 `Ok(true)` 仍记为已投递）；周期 `sanitize_overlay_reviewers_locked` 在默认关闭模式下保留已手动投递且合规在线的活跃 `Review` 审查人（仅 `flow_set_external_code_review(false)` 显式关闭开关或离线/不合规时清空），任务离开 `Review` 态的全部 9 条路径、`flow_update_task_meta` 有效修改/清空 `reviewer` 及 `sanitize_overlay_reviewers_locked` 清空 `reviewer`（及修复 `reviewer == None && review_delivered == true` 分裂态）均将 `review_delivered` 重置为 `false`（`hit_escalation == true` 保留 `review_delivered`）；共享决策仅写入 `decisions.md` 并刷新协同时间线，不向任何无关在线终端注入 `[共享决策同步]` 消息

### Requirement: 方案修订指纹单一真相源、规范校验内容指纹与存量静默兼容
`arbiter-plugin::openspec` MUST 作为 `v3:` 方案指纹 `compute_design_docs_sha256`（排除 `tasks.md`/`test-plan.md`/`proposal.md`/`bugs/`，剥离尾部 Wiki）、历史口径 `compute_legacy_design_docs_sha256` / `compute_legacy_v2_design_docs_sha256` / `compute_matching_legacy_design_docs_sha256` 与校验指纹 `compute_validate_docs_sha256`（规范化路径去重，排除 `tasks.md`/`bugs/`）的唯一实现。`hub.rs` MUST 无锁前置迁移未改 v1/`v2:` 旧基线并在 `flow_sync_design_from_disk` 兼容；`ValidateSnapshot` 与前后端 MUST 写入/重算 `docs_sha256` 并统一视图。

#### Scenario: 仅勾选或修改任务清单与多仓一致哈希不触发方案修订漂移与校验陈旧
- **WHEN** 单仓或多仓变更中仅编辑 `tasks.md`、`test-plan.md`、文末纯 Wiki 链接回写或文件 `mtime` 变化，或者 `hub.rs` 与 `state.rs` 各自计算同一多仓变更的内容指纹
- **THEN** `hub.rs` 与 `state.rs` 经规范化路径去重后得到完全一致的 `compute_design_docs_sha256`（`v3:` 前缀）与 `compute_validate_docs_sha256`；仅修改 `tasks.md`（或修改 `test-plan.md` / 回写文末 Wiki 链接）时不递增 `design_revision`，已有方案挑刺结论与已通过规范校验均维持有效状态；若 `compute_design_docs_sha256` 返回 `None` 则跳过对比且不覆盖既有基线；1.5s 轮询继续使用 `compute_change_dir_fingerprint_multi`

#### Scenario: 先校验后 sync-design 保持保鲜且内容变化后可双向刷新与全页面视图统一
- **WHEN** 用户在编辑方案后立即在 UI 点击「重新校验」（早于 1.5s 刷新）或在同一秒内通过 CLI 执行 `arbiter-ctl spec validate` 通过（写入 `docs_sha256`），随后执行 `arbiter-ctl spec sync-design`（递增 `design_revision`）；或者修改方案文档使当前报告陈旧后再次校验或回退内容
- **THEN** `validate_openspec_action` 写入 `ValidateReportState.docs_sha256` 并同步更新 `last_validate_docs_sha256` 与 `last_change_dir_fingerprint`（改文档后立即重校不因旧缓存瞬时误判 `stale = true`）；因为 `snap.docs_sha256.is_some()`，`sync-design` 与 `bump` 不翻转 `snap.fingerprint`；`is_validate_report_stale` 对比当前纯内容哈希与 `docs_sha256` 使校验状态维持最新且支持最新/陈旧双向重算（不再单向锁死 `stale = true`）；`refresh_openspec_snapshot_with_fetch` 与 `resolve_validate_report_for` 共用 `should_prefer_validate_snapshot`（满足 `s.at > m.at || (s.at == m.at && (s.ok != m.ok || s.docs_sha256 != m.docs_sha256 || s.report != m.report || (s.docs_sha256.is_none() && s.fingerprint != m.fingerprint)))`，不再吞掉同秒 CLI 新快照）并结合缓存磁盘指纹无 IO 判 `stale`（冷启动未刷新前默认 `false`），`resolve_validate_display_state` 保留 `source` 透出，使方案详情页与「交付」主视图显示完全一致

#### Scenario: 存量工作区 v1 与旧 v2 前缀方案指纹及缺失内容哈希的校验快照平滑兼容
- **WHEN** 工作区持久化状态中存在无前缀 v1 或含 `test-plan.md` 的旧 `v2:` 前缀 `design_docs_sha256` 基线，或存在旧版 `docs_sha256 == None` 的 `ValidateSnapshot`，分别在刷新看板、开修订/标漂移/写 `tasks.md` 与执行 `flow_sync_design_from_disk`（含未改方案文档仅同步、或修订方案文档后直接 `sync-design`）触发
- **THEN** 刷新看板时在 `reconcile_design_docs_sha256_on_refresh` **严格依次执行**在途写盘早退（`design_sync_in_progress || plan_dispatch_active`）、`aborted_plan_reconcile_guard` `None` 定格（即使 `proposal_content_drifted == true` 亦立即定格为 `Some(curr_sha)`）、`proposal_content_drifted` 早退及 `Some(aborted_sha)` 抑制守卫并确认无误后，才判定 `is_legacy_design_docs_fingerprint`（即非 `v3:` 开头）并通过 `flow_upgrade_design_docs_sha256_baseline` 静默将旧 `design_docs_sha256` 升级为当前 `v3:` SHA-256 基线；`upgrade_legacy_design_baseline_if_unmodified` 在 11 处真实修订/漂移/写 `tasks.md` 函数（`flow_set_design_sync_in_progress(ws_id, true)`、`flow_mark_proposal_content_drifted`、`flow_amend_requirement_ex`、`flow_mark_proposal_version`、`flow_mark_design_dirty_rollback`、`flow_add_task`、`flow_delete_task`、`flow_approve_task`、`flow_manual_complete_task`、`flow_reject_task_with_findings`、`flow_reopen_task`）入口获取 `self.workspaces.lock()` 之前无锁调用并通过 `compute_matching_legacy_design_docs_sha256` 无损升级未改旧基线为 `v3:`；`flow_sync_design_from_disk` 按对应 v1/`v2:` 口径匹配时静默升级为 `v3:` 不升版、不清既有挑刺结论，均不匹配时正常递增 `design_revision`；对 `docs_sha256 == None` 的旧校验快照回退使用 `fingerprint` 兼容判定而不强制全量失效

### Requirement: 会话关闭或离线后的任务审查人与派发状态三层自愈防死锁
关闭/删除会话或手动 `×` 取消写盘方案派发 MUST 即时释放关联状态并复位 `design_sync_in_progress = false`；审查人清空 MUST 同步置 `review_delivered = false`；4 处写盘中止入口 MUST 统一跨帧抑制半成品对账与旧基线升级并全阶段兜底 `agent_exited`（先清理后对账）；「开始执行」MUST 自动回收非人工/非人类孤儿 `Doing`，详情 MUST 提供「退回待办」、统一离线横幅与「会话释放」标签。

#### Scenario: 关闭或删除会话时即时释放任务与审查人并清理三槽位派发与同步状态
- **WHEN** 用户关闭或删除持有非人工 `Doing`、`Review` 审查权、需求/方案/实施活跃派发态或 `design_sync_in_progress` 的终端，或用户手动点击方案写盘派发横幅 `×` 取消，或派发目标终端在未走 `close_terminal` 的情况下从任意状态（含 `Starting`/`Idle`）直接崩溃至 `Exited` 或消失（含专属审查会话崩溃 `Exited`）
- **THEN** `SwarmHub::close_terminal` 立即释放其名下非人工 `Doing` 回 `Todo`（清空 `assignee` 与 `stop_hook_hint`，记录 `session_released` 事件与时间线）、清空 `Review` 匹配 `reviewer` 并重置 `review_delivered = false`、顺带清理 `Todo` 离线 `assignee`；专属审查会话崩溃 `Exited` 或显式关闭外部互审经 `sanitize_overlay_reviewers_locked` 清空 `reviewer` 时同步置 `review_delivered = false`；`ArbiterApp::close_terminal` 清理匹配 `target_agent` 的三槽位活跃派发及 `auto_replan_in_flight`，并在命中方案写盘类阶段时调用 `flow_set_design_sync_in_progress(ws_id, false)`；`clear_board_dispatch_state` 手动 `×` 取消写盘方案阶段时同步移除 `auto_replan_in_flight` 并调用 `flow_set_design_sync_in_progress(ws_id, false)`；终端异常退出时 `state.rs:3915-3951` 捕获任意非 `Exited` 转 `Exited` 及终端消失并检查三槽位，`check_dispatch_poll`（`state.rs:3956-4023`）与 `refresh_openspec_snapshot_with_fetch`（`clear_plan_dispatch` 先于 `reconcile`）全阶段兜底清理 `plan_bundle`/`incremental_recompute`/单工件方案阶段与 `amend_explore`/`proposal`/`proposal_finalize` 需求阶段并复位 `design_sync_in_progress = false`，强制 `just_closed_plan_dispatch = false`；上述 4 处写盘中止入口统一写入 `aborted_plan_reconcile_guard`（前 3 处无条件触发 `refresh_openspec_snapshot(cx)` 作废旧在途响应），`reconcile_design_docs_sha256_on_refresh` 先判在途写盘早退并紧接着将 `Some(None)` 定格为 `Some(curr_sha)`（即使 `proposal_content_drifted == true` 亦立即定格，保护 `confirm_restore_proposal_baseline_snapshot` 清漂移后的合法编辑），后续多帧 1.5s 刷新持续跳过同指纹半成品升版与旧基线升级且不误触发自动挑刺，直至再次修改方案文档、执行 `spec sync-design` / 确认同步或经全部 4 处写盘方案派发入口（`resume_paused_planning_dispatch`、`state.rs:21660` 单工件写盘、`finish_plan_bundle_dispatch`、`dispatch_incremental_recompute`）重新派发写盘方案阶段

#### Scenario: 一键开始执行自动回收存量孤儿进行中任务并修复重开与单任务派发离线路由
- **WHEN** 客户端重启、终端崩溃或升级前删会话遗留非人工且非人类认领的孤儿 `Doing` 任务（含原唯一终端被删后新拉起终端复用同名如 `agy-1` 的场景），用户点击「开始执行」，或执行任务重开与单任务派发
- **THEN** `build_parallel_apply_tasks` 与 `board_dispatch_parallel_apply` 在拉起终端前识别执行会话已离线或不存在的孤儿 `Doing` 任务（严格排除 `[人工验收]` 与人类认领任务）并收集 `reclaim_orphan_keys`，随后调用 `flow_mark_parallel_tasks_doing_ex(..., &reclaim_orphan_keys, newly_spawned)` 对离线孤儿或同名新复用孤儿一并接管改绑在线执行终端（清 `stop_hook_hint`、刷新 `updated_at` 并追加 `parallel_dispatched` 事件）；`flow_reopen_task` 重开任务时清理离线 `assignee = None`（并协同重置 `review_delivered = false`）；`dispatch_task_locked` 校验历史 `task.assignee` 仍在线且非 `shell` 后才复用，否则回退 `StageSlot::Implement` 解析在线实现终端

#### Scenario: 非人工进行中任务详情提供退回待办与离线告警一键恢复并展示会话释放中文标签
- **WHEN** 用户查看非人工 `Doing` 任务详情（包含执行会话已离线/已删除，或 `task.assignee == None` / 清洗为空的孤儿场景）以及包含 `session_released` 事件的任务时间轴
- **THEN** 详情头部 `render_task_detail_header` 提供次级「退回待办」按钮；使用 `is_task_assignee_alive`（排除 `shell` 且清洗 `@` 前缀）统一判定在线性，当非人工、非人类认领 `Doing` 任务执行会话已离线或不存在时，`render_task_detail_pane` 渲染唯一离线告警恢复横幅（统一取代原离线 `stop_hook_hint` 分支，不重影，且对 `task.assignee == None` 或清洗为空展示「未绑定在线执行会话，任务无法继续自动推进」而不拼接空 `@`）并提供一键「退回待办」与「重新派发」按钮；`task_event_kind_label` 将 `"session_released"` 映射为中文「会话释放」

### Requirement: 看板全链路状态机持久化隔离、跨工作区巡检与人工任务自愈
`design_sync_in_progress` MUST 改为纯内存态（`#[serde(skip)]` + `load_overlay_disk` 复位）；后台轮询 MUST 解除 `active_workspace_id` 早退阻塞、`last_ui_meta` MUST 按 `WorkspaceId` 分桶并严格分流活跃与后台工作区（`refresh_openspec_snapshot` 仅限活跃工作区防污染单工作区全局字段，后台工作区仅做 `seen_busy`/退出清理/`aborted_plan_reconcile_guard` 登记并在切回时触发对账衔接）；`merge_openspec_tasks_with_revision_ex` 透传 `external_code_review` 在开启时强制拦进 `Review`（即便尚无审查人）且既有 `Review` 态二次轮询恒幂等保持；`is_manual_acceptance_task` 扩展变体匹配并自愈；`compute_design_docs_sha256` 升级 `v3:` 移出 `test-plan.md` 并剥离尾部 Wiki 链接。

#### Scenario: 同步态重启自愈、跨工作区巡检、外部互审合并拦截与人工变体自愈
- **WHEN** 应用在 `design_sync_in_progress = true` 期间重启、切工作区（含 `active_workspace_id == None`）时后台工作区存在活跃派发并随后切回原工作区、开启 `external_code_review` 且无在线审查会话时勾选 `[x]`（或既已 `Review` 态且 `default_reviewer == None` 触发二次同步）、任务标题含 `[人工/DBA]`/`【手动】` 被 AI 占坑，或仅改动 `test-plan.md`/回写文末 Wiki 链接
- **THEN** 冷启动复位 `design_sync_in_progress = false` 不锁死对账与挑刺；切工作区后后台轮询解除 `active_workspace_id` 早退，各活跃派发后台工作区不调用 `refresh_openspec_snapshot`（不污染当前活跃工作区全局快照字段）而持续维护 `seen_busy`、终端退出清理（写盘方案 `agent_exited` 同步复位 `design_sync_in_progress = false` 并登记 `aborted_plan_reconcile_guard`），并在切回工作区时立即触发单工作区对账、定格与自动挑刺/回流衔接；开启外部互审勾选 `[x]` 强制拦进 `Review` 并还原 `tasks.md`（提示词禁止开发先勾 `[x]`），既已 `Review` 态即便 `default_reviewer == None` 二次轮询仍恒幂等保持 `Review`；多变体人工任务拦截 AI 认领/派发并自愈占坑 `Doing` 回 `Todo`；改动 `test-plan.md` 或文末 Wiki 链接不触发 `design_revision` 升版，且与 Stop-Hook 状态机协同杜绝派发横幅早消与假停滞

### Requirement: 通用基准分支归档跟随与归档收尾目标分支确认改选
`RepoArchiveBranchInput` MUST 新增 `target_base_branch: Option<String>` 与 `target_base_origin: Option<BaseRefOrigin>`（复用 `BaseRefOrigin::{Remote { remote }, Local}`），且 `crates/arbiter-plugin/src/lib.rs` MUST 导出 `ArchiveBaseProbeResult::{Valid, NonGitLocal, InvalidTarget}`、`probe_repo_commits_ahead_of_base` 与 `resolve_archive_target_base_branch`；归档引擎与探测函数 MUST 保留 `!repo_path.join(".git").exists()` 非 Git SpecHub 的合法本地归档入口（直接返回 `ArchiveBaseProbeResult::NonGitLocal` 而不误判 `InvalidTarget`）；Git 仓按通用 4 级回退链（`归档收尾确认/改选 → MountedSubRepo.{base_branch, base_origin} → RootProject.resolve_base_branch → resolve_git_main_base_ref`）同步解析规范化短名与 `BaseRefOrigin`（当由异名跟踪 `"HEAD"` 建树时，§4.1.4 已自动映射为真实的 `<up_remote>/<up_short>`），并严格**解耦读基准 / 推送远端 / 提 PR 目标三项职责**：
- **读基准核验与合并**：`BaseRefOrigin::Local` 只校验并读取本地 `refs/heads/<target>`（即使存在 `origin` 亦绝不读取、fetch 或合并 `origin/<target>`）；`BaseRefOrigin::Remote { remote }` 且 `verify_remote_heads = true` 时，MUST 先执行 `git ls-remote --exit-code --heads <remote> refs/heads/<target>` 获取权威 `remote_sha`（缺失或仅有同名 Tag 立即返回 `InvalidTarget`），若本地 `refs/remotes/<remote>/<target>` 缺失或与 `remote_sha` 不一致即精确 `fetch <remote>` 对齐后再计算 `..HEAD` 并作为合并目标；
- **推送与提 PR 目标**：归档分支始终推送至可写远端 `origin`（严禁向只读 `upstream` 执行 `git push`）；当 `BaseRefOrigin::Remote { remote }` 指向跨 Fork 上游（`remote != "origin"`）时，推送 `<archive_branch>` 至 `origin` 后，GitHub 使用 `gh pr create --repo <upstream_slug> --base <target> --head <fork_owner>:<archive_branch>` 创建上游 PR，GitLab 返回上游 New-MR 引导链接而不错推至己方仓库；当 `BaseRefOrigin::Local` 时仅在本地完成合并归档而不隐式推送误建基于 `origin` 的 MR/PR。
看板「交付 → 归档收尾」步骤 2 MUST 从后台异步缓存展示**全部已挂载业务子仓及 SpecHub**（明确区分「本地归档（非 Git）」「含变更目录」「领先 N 提交」「无领先提交（跳过）」「目标分支无效（阻断归档）」，按 `BaseRefOrigin` 显式展示 `local/<branch>` 与 `<remote>/<branch>` 跨 Fork 模式），支持逐仓改选与恢复默认并维护 `cached_archive_base_probes`；存在无效目标时标红阻断并禁用归档按钮；切换工作区、切变更或删工作区时 MUST 清空 `archive_target_base_overrides`、`cached_archive_base_probes` 与 `busy_archive_ahead_recompute`。

#### Scenario: 改选目标分支、刷新陈旧跟踪 ref、Local 分离、Fork 读推提解耦与无效目标阻断
- **WHEN** 用户在「交付 → 归档收尾」步骤 2 查看非 Git SpecHub、本地跟踪 `refs/remotes/origin/<target>` 已过期但远端有新提交的无变更目录子仓 A、配置纯本地 `BaseRefOrigin::Local` 基准但同仓存在 `origin` 的子仓 B、基于只读 `upstream/main` 建树的 GitHub Fork 子仓 C、或将无变更目录子仓改选为不存在分支/远端同名 Tag 后触发归档
- **THEN** 非 Git SpecHub 返回 `NonGitLocal` 放行本地归档；子仓 A 经权威 `remote_sha` 精确 `fetch` 后动态纳入归档；子仓 B 仅以本地 `refs/heads/<target>` 校验与合并不误读或推送 `origin` PR；子仓 C 以 `refs/remotes/upstream/main` 为基准合入并将归档分支推至可写 `origin`，再通过 `gh pr create --repo <upstream_slug> --head <fork_owner>:<archive_branch>` 向 `upstream` 提 PR（绝不 push `upstream`）；改选不存在分支或同名 Tag 返回 `InvalidTarget` 并在步骤 2 与 `ship_archive_workspace_specs_ex` 双重阻断，切换工作区清空 `cached_archive_base_probes` 不串台
