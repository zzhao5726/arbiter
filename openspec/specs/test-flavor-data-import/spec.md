# test-flavor-data-import Specification

## Purpose

为测试版（`Arbiter Test`）提供完全数据隔离的纯结构迁移能力，支持从正式版（`Standard`，`~/.arbiter/`）按项目勾选只读导入根项目与工作空间定义（含 Worktree 与 `worktree-bases.json` 基准分支），物理仓内维护的 `openspec/` 由测试版直接从磁盘自动读取；同时严格保障对正式版目录零写入、正式版完全不渲染入口，且**严禁读取或导入正式版任何历史会话、终端快照或工作区私有运行/看板/基线/附件/孵化数据**。

## Requirements

### Requirement: 测试版专属正式版数据导入入口与风味严格隔离
系统 MUST 仅在 `is_test_flavor() == true` 时在左侧栏无项目空态卡片、侧栏顶栏与系统文件菜单（`ImportFromStandardFlavor`）展示并注册「从正式版导入」入口；`Standard` 正式版界面与菜单栏 MUST 对该功能保持完全不可见与零侵入，确保正式版无项目空态卡片仅维持单按钮 `导入项目`。

#### Scenario: 测试版展示三处正式版导入入口而正式版零渲染零注册
- **WHEN** 分别运行测试版 `Arbiter Test`（`is_test_flavor() == true`）与正式版 `Arbiter`（`is_test_flavor() == false`），并在无项目空态、含项目侧栏顶栏及系统「文件」菜单中查看入口
- **THEN** 测试版在空态卡片次按钮、侧栏顶栏及系统「文件」菜单均展示「从正式版导入」入口并打开勾选弹窗；正式版在三处均完全不渲染导入按钮、不注册对应菜单项，空态维持唯一主按钮 `导入项目`

### Requirement: 正式版数据纯只读扫描、默认全选勾选与取消零副作用
扫描与预览正式版数据时 MUST 调用只读注册表加载接口 `ProjectStore::load_registry_readonly` 与 `arbiter_home_for_flavor(AppFlavor::Standard)`，严禁对正式版目录创建目录、回写旧字段或读取会话/流转文件；`scan_standard_flavor_for_import` 与 `import_selected_from_standard` 入口 MUST 首行调用 `ensure_distinct_homes`（按 `normalize_compare_path` 拒绝同路径自导入）。导入弹窗默认全选项目，逐行仅展示项目名、路径与工作空间数并提示不导入会话，取消零写入。

#### Scenario: 默认全选只读预览、取消零写入与入口同目录自导入守卫核查
- **WHEN** 测试版打开导入弹窗浏览拥有多个项目、工作空间及历史会话的正式版数据并触发取消，同时核查 `standard_import.rs` 中 `scan_standard_flavor_for_import` 与 `import_selected_from_standard` 入口守卫调用
- **THEN** 正式版目录内所有文件修改时间与字节内容保持零改动（即使含未回填旧字段也绝不写回正式版），弹窗标题显示「从正式版导入项目与工作空间」并附不导入会话提示，默认勾选所有正式版项目且每行仅展示工作空间数（无会话计数）；用户取消勾选某项目或取消关闭弹窗时，取消关闭产生零写入、仅确认时只导入已勾选项目；两处入口均首行调用 `ensure_distinct_homes` 对规范化同路径直接报错拒绝自导入（桌面端 `ARBITER_HOME` 指向正式版目录含软链/别名由风味守卫自动回退）

### Requirement: 纯结构增量幂等合并项目与工作空间且严禁导入会话及私有文件
确认导入 MUST 在唯一 `&mut ProjectStore` 增量幂等合并并 `save()`，新增物理或命名工作区直接通过 `Uuid::new_v4()` 分配新 ID。系统 MUST NOT 读写会话、终端、`spec_flow.json`、`flows/*.json`、基线、`discoveries.json`、`bugs[].attachments`、`prompts/`、缓存及 `sessions_v2_migrated`。完成后调用 `refresh_rail_spec_overview` 刷新左侧栏磁盘 `openspec/` 变更概览，完成通知仅汇总项目与工作区计数。

#### Scenario: 在应用当前 ProjectStore 幂等合并新工作区 UUID 并严禁写入任何会话与工作区私有文件
- **WHEN** 正式版存在未导入工作区及已导入工作区（且正式版工作区目录下存在 `sessions.json`、`terminals.json`、`spec_flow.json`、`flows/*.json`、基线快照、`bugs[].attachments` 与 `discoveries.json`，对应物理代码仓内包含 `openspec/` 变更），用户在测试版确认导入并立即触发新建/重命名其他项目，再重复执行一次导入
- **THEN** 导入直接合并入应用唯一 `&mut ProjectStore`；新增工作区全部分配全新 `Uuid::new_v4()`（不与正式版重合），重复导入按路径与名称幂等命中不再新增；**在确认导入后、手动绑定变更或开启会话之前，测试版对应工作区目录零新增或零改写 `sessions.json`、`terminals.json`、`spec_flow.json`、`flows/*.json`、基线快照、缺陷附件与 `discoveries.json`，亦不写入全局 `sessions_v2_migrated` 且正式版零写入**；左侧栏通过 `refresh_rail_spec_overview` 立即可见物理代码仓磁盘 `openspec/` 变更概览（看板在手动绑定变更后加载方案与任务进度），完成通知仅汇总项目与工作区计数（不含历史会话统计与冗余告警明细），后续常规 `ProjectStore` 保存绝不覆写丢失刚导入项目与工作空间

### Requirement: 共享物理代码仓边界透明告知
测试版在看板顶栏下方 MUST 单点渲染 1 条紧凑共享物理仓提示（统一覆盖需求、方案、开发、BUG、交付 5 主 Tab 及未绑定态，替代原各子视图重复横幅），并在正式版导入弹窗、新建 Worktree 弹窗、新建/定稿需求弹窗、拍板修订弹窗与创建/编辑缺陷弹窗这 5 处弹窗内展示完整版边界提示（均不阻断编辑或提交）；正式版全界面 MUST 零展示。

#### Scenario: 测试版看板顶栏单点紧凑提示与 5 处弹窗完整告知而正式版零侵入
- **WHEN** 在测试版（对比正式版）依次切换看板需求、方案、开发、BUG、交付 5 个主 Tab 及未绑定态，并分别打开正式版导入弹窗、新建 Worktree 弹窗、新建/定稿需求弹窗、拍板修订弹窗与创建/编辑缺陷弹窗
- **THEN** 测试版看板仅在顶栏下方统一渲染 1 条紧凑“共享物理代码仓及 Worktree、建议新建独立 Worktree 或切换测试分支”提示（子视图不再多层叠放），上述 5 处弹窗均清晰展示完整版边界提示且不阻塞确认或保存操作；正式版全界面完全不渲染任何共享物理仓提示
