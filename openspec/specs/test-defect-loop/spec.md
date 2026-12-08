# test-defect-loop Specification

## Purpose

将测试缺陷管理独立升格为「BUG」同构双栏工作台，提供结构化提报、`bugs/BUG-N.md` 与截图独立大图 Lightbox 预览、AI 归因 + 人工确认、按归因类型分流（实现 / 方案 / 需求双路径「开发者改需求 / 等产品改需求」/ 非缺陷）、修复中升级、提报人验证与回归用例沉淀的闭环，保证代码与 `design.md` / `specs/` / `test-plan.md` / `proposal.md` 始终一致。

## Requirements

### Requirement: 结构化 Bug 提报与独立附件目录
UI「提 Bug」入口 MUST 收口至「BUG」阶段主 CTA（及 BUG 空态与 `⌘N`），提交后自动切至「BUG」Tab 并选中新缺陷；「BUG」采用 `320px` 左清单 + 右侧原地详情，渲染 `bugs/BUG-N.md` 正文与缩略图；`render_modal_overlay` MUST 改造 `card` 为 `Option<AnyElement>` 消除无底弹窗时的幽灵底层弹窗并优先以 `Esc` 关闭 Lightbox；Bug 详情落盘至 `bugs/BUG-N.md`，附件目录 MUST 使用 `bug-<ts>/` 与 `disc-`、`amend-` 严格隔离，编号只增不复用且 MUST NOT 改写关联原任务勾选状态。

#### Scenario: UI 提报 Bug 生成记录与独立附件目录
- **WHEN** 测试人员在「BUG」阶段点击主 CTA「提 Bug」填写信息并粘贴截图后提交，随后在无其他弹窗时点击详情缩略图
- **THEN** 生成 `bugs/BUG-N.md`，截图落盘至独立 `bug-<ts>/` 目录，自动选中新建 Bug 并渲染正文与缩略图，点击缩略图独立弹出大图 Lightbox（无幽灵底层批量合并弹窗，按 `Esc` 优先仅关闭 Lightbox），原关联任务勾选状态不变

#### Scenario: 命令行提报 Bug
- **WHEN** AI 或测试执行 `arbiter-ctl spec bug add "标题" --severity P1 --task 3.2`
- **THEN** 生成同等结构的 `bugs/BUG-N.md` 与运行时记录，并在「BUG」阶段 `缺陷清单 (N)` 中可见

#### Scenario: 按状态子导航与按归因分组筛选缺陷清单
- **WHEN** 用户在「BUG」视图切换「待归因」「分流中」子导航或开启「按归因分组」开关及 P0–P3 筛选
- **THEN** 左侧 `320px` 紧凑清单实时过滤或按 4 类归因分组展示

### Requirement: AI 归因建议与人工确认门禁
规划槽位 Agent MUST 对照 Bug、现有方案与代码给出归因类型（`impl` / `design` / `requirement` / `invalid`）与证据，并通过 `arbiter-ctl spec bug triage <id> --kind ... --reason "..."` 上报，该上报 SHALL 仅写入建议（`confirmed=false`）；用户 MUST 在 Bug 卡片上确认或改判归因；未经用户确认的 Bug MUST 处于「待归因」且系统 MUST NOT 派发修复，也 MUST NOT 自动派发。

#### Scenario: 未确认归因的 Bug 无法派发修复
- **WHEN** AI 已上报归因建议但用户尚未确认，且有人尝试派发关联该 Bug 的修复任务
- **THEN** 系统拒绝派发并提示需先确认归因，Bug 保持「待归因」

#### Scenario: 用户改判归因后按新类型分流
- **WHEN** 用户将 AI 建议的 `impl` 改判为 `design` 并确认
- **THEN** Bug 按方案缺陷进入修订路径，不再按实现缺陷生成修复任务

### Requirement: 四类归因按类型分流并保证文档与代码一致
系统 MUST 按确认归因分流：`impl` 在 `tasks.md`「Bug 修复（测试反馈）」分组追加 `[Bug][Px]` 修复任务并仅追加 `test-plan.md` 回归用例；`design` 原地增量修订方案并生成修复任务；`invalid` 填因关闭；`requirement` 提供「开发者改需求」（将 `source_bug_ids` 持久化至 `OpenSpecDispatchState` 与 `SpecAmendment` 以防跨两段式探索丢失，仅精准回写绑定 Bug 且绝不误伤其他需求类 Bug，支持「需求已吸收」关闭）与「等产品改需求」（标记 `ExternalPending`，支持远程与本地关联）。

#### Scenario: 实现缺陷直接生成修复任务
- **WHEN** 用户确认 Bug 为 `impl`
- **THEN** `tasks.md` 末尾「Bug 修复（测试反馈）」分组追加 `[Bug][Px]` 任务（关联原任务与方案章节），可单条派发或按依赖并发认领，已有 `[x]` 任务保持不变

#### Scenario: 多个方案缺陷合并为一次增量修订
- **WHEN** 同一轮存在多个已确认的 `design` 类 Bug
- **THEN** 仅派发一次方案增量修订（原地修订相关章节与图表并生成修复任务），Bug 显示「修订中」，修订并 `sync-design` 后转入修复中，且此前挑刺确认失效需重审

#### Scenario: 需求缺陷升级需求变更
- **WHEN** 用户确认 Bug 为 `requirement`
- **THEN** 详情顶栏呈现「开发者改需求」与「等产品改需求」双路径供选择，后续沿需求修订链路同步下游

#### Scenario: 非缺陷必须填写原因关闭
- **WHEN** 用户确认 Bug 为 `invalid`
- **THEN** 系统要求填写原因，关闭 Bug 并在 `bugs/BUG-N.md` 追加修订记录

#### Scenario: 开发者站内带 Bug 上下文发起两段式需求变更并精准回写
- **WHEN** 工作区存在 `BUG-2`（路径 A 两段式探索途中曾切换工作区）、`BUG-5`（`待分流`）与 `BUG-6`（`ExternalPending`），用户重开拍板完成修订并执行方案同步
- **THEN** `OpenSpecDispatchState` 与 `SpecAmendment` 完整保留 `source_bug_ids = [2]`，同步后仅 `BUG-2` 写入 `linked_proposal_version` 与修订记录，`BUG-5` 与 `BUG-6` 状态不被误伤

#### Scenario: 需求修订已吸收原场景时无需修复任务直接闭环
- **WHEN** `BUG-2` 关联的需求已吸收原缺陷场景，用户在 `BUG-2` 点击「需求已吸收·无需修复任务」并填入说明
- **THEN** `BUG-2` 直接关闭为「已关闭」并在 `bugs/BUG-2.md` 追加记录，不生成多余修复任务

#### Scenario: 等产品改需求在远程 Git 与本地目录双模式下自适配关联
- **WHEN** 用户在 `BUG-3` 点击「等产品改需求」后，产品在远程 Git 规范仓或本地目录修改 `proposal.md`
- **THEN** `BUG-3` 衍生阶段为「等产品改需求」且不阻塞开发；远程模式探测漂移后提示一键拉取关联，本地模式探测 `content_sha256` 变化后直接提示一键关联（不执行 Git 命令）

### Requirement: 修复中上报升级禁止绕过方案
修复 Agent 发现按现有方案无法修复或必须偏离方案时，MUST NOT 直接修改代码，MUST 通过 `arbiter-ctl spec bug escalate <id> --reason "..."` 将 Bug 升级为方案缺陷并回到「② 方案」；`[Bug]` 任务的派发指令 SHALL 明确写入该纪律，且 MUST 与「禁止 Fixer 自证关闭」纪律一致。

#### Scenario: 修复中升级为方案缺陷
- **WHEN** 修复 Agent 执行 `arbiter-ctl spec bug escalate 3 --reason "现有方案无法实现"`
- **THEN** Bug 升级为已确认的方案缺陷并显示「修订中」，「② 方案」显示「待修订（Bug 3）」，代码未被绕过方案修改

### Requirement: 提报人验证、回归用例沉淀与计数及归档软提示
系统 MUST 移除开发底部 Bug 折叠区与流程条内联计数，缺陷总数唯一展示在「BUG」左清单标题 `缺陷清单 (N)`；修复任务进入审查后在「BUG → 待验证」由提报人「验证通过」（关闭并向 `test-plan.md` 追加回归用例）或「打回」（+1 轮次）；交付工作区与归档核对清单存在未闭 Bug 时 MUST 仅软提示而不阻断。

#### Scenario: 验证通过关闭 Bug 并沉淀回归用例
- **WHEN** 修复任务进入审查后提报人在「BUG」详情点击「验证通过」
- **THEN** 任务完成、Bug 关闭，`test-plan.md`「Bug 回归用例（测试反馈）」追加对应回归用例；若点击「打回」则附原因打回且审查轮次 +1

#### Scenario: 存在未关闭 Bug 时归档仅软提示
- **WHEN** 存在待归因 / 修复中 / 待验证 Bug 时打开交付工作区一致性雷达与归档核对清单
- **THEN** 交付工作区内展示未闭 Bug 摘要，归档核对清单软提示未关闭 Bug 但允许用户继续

### Requirement: Bug 需求变更双路径数据结构与命令行向后兼容扩展
`flow.rs` MUST 新增 `BugReqChangeSource`、`BugReqChangeStatus`、`BugRecord` 5 个联动字段与 `SpecAmendment.source_bug_ids` 并升级 `bug_stage`；`SpecBugLinkProposal`（`spec bug link-req`）MUST 校验仅允许未关闭且已确认 `BugKind::Requirement` 的 Bug 调用且 `--external`/`--sync`/`--absorbed` 互斥。

#### Scenario: 命令行关联外部需求变更、非法参数拦截及旧数据零报错反序列化
- **WHEN** 对已确认 `requirement` Bug 执行 `spec bug link-req 3 --external "..."`、`--sync` 或 `--absorbed "..."`，对 `impl` Bug 或同时传 `--external --sync` 调用该命令，以及加载旧版 `flows/*.json`
- **THEN** 合法调用正确更新 `BugRecord` 并输出 JSON；非 `requirement` / 已关闭 / 互斥冲突调用被明确拒绝；旧数据零报错反序列化且既有 `spec bug` 命令 100% 兼容

### Requirement: 多通道缺陷修复工作流与基准分支归档协同
测试版、预览版与正式版三通道下发现的缺陷 MUST 复用现有「BUG」工作台与通用 Worktree 基准分支模型闭环处理，不额外引入三版本专用状态机硬编码：测试版中发现的缺陷在原需求 Worktree 经「BUG」Tab 提报、确认并修复后，重推原需求分支触发 `vX.Y.Z-test.<slug>.<M>`（使用互斥命名空间 `sanitize_test_slug` 生成 `br-<label>-<fp6>` 与单调递增序号 `M`）复测而不污染 `preview` 或 `main`；预览版中发现的缺陷与正式版非紧急缺陷基于 `preview` 建树修复并跟随 `base_branch = "preview"`（或项目默认基准 `preview`）归档回 `preview`；正式版 P0/P1 Hotfix 基于 `origin/main` 建树并记录 `base_branch = "main"`，归档直合 `main` 发补丁并由 CI 自动触发必须以 Merge Commit 合并的 `main -> preview` 回流 PR。

#### Scenario: 测试版与正式版 P0 Hotfix 缺陷按各自基准分支独立修复、发版与回流
- **WHEN** 同一项目在测试版 `v0.2.3-test.<slug>.1` 发现待修 Bug，同时正式版 `v0.2.2` 爆发 P0 故障需从 `origin/main` 拉出 `hotfix/urgent-fix`
- **THEN** 测试版缺陷在原需求分支闭环修复并重推后生成单调递增的 `v0.2.3-test.<slug>.2` 供 `Arbiter Test` 同线更新复测；P0 Hotfix Worktree 记录 `base_branch = "main"`，修复归档时自动以 `main` 为目标分支建 MR/PR 合入发布 `v0.2.3` 并触发 CI 自动创建保留祖先链的 `main -> preview` 回流 PR
