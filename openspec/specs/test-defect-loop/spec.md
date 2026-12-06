# test-defect-loop Specification

## Purpose

为开发完成后测试提出的缺陷提供结构化提报、AI 归因 + 人工确认、按归因类型分流（实现 / 方案 / 需求 / 非缺陷）、修复中升级、提报人验证与回归用例沉淀的闭环，保证代码与 `design.md` / `specs/` / `test-plan.md` / `proposal.md` 始终一致，且不新增独立 Bug 状态机。

## Requirements

### Requirement: 结构化 Bug 提报与独立附件目录
系统 MUST 在「③ 任务」流程条与筛选栏提供「提 Bug」入口并打开富文本弹窗，支持填写标题、严重级别（P0–P3）、关联任务、复现步骤 / 期望结果 / 实际结果并粘贴截图与文件；同时 MUST 支持通过 `arbiter-ctl spec bug add` 从命令行提报。Bug 详情 SHALL 落盘至业务仓变更目录 `bugs/BUG-N.md`（含描述、附件引用、归因结论与修订记录），附件目录 MUST 使用 `bug-<ts>/`，与需求孵化 `disc-`、需求变更 `amend-` 目录严格隔离；Bug 编号 MUST 只增不复用，且 MUST NOT 改写关联原任务的完成勾选状态。

#### Scenario: UI 提报 Bug 生成记录与独立附件目录
- **WHEN** 测试人员在「③ 任务」点击「提 Bug」填写信息并粘贴截图后提交
- **THEN** 生成 `bugs/BUG-N.md`，截图落盘至独立 `bug-<ts>/` 目录，Bug 进入「待归因」，原关联任务勾选状态不变

#### Scenario: 命令行提报 Bug
- **WHEN** AI 或测试执行 `arbiter-ctl spec bug add "标题" --severity P1 --task 3.2`
- **THEN** 生成同等结构的 `bugs/BUG-N.md` 与运行时记录，并在看板「待归因」计数中可见

### Requirement: AI 归因建议与人工确认门禁
规划槽位 Agent MUST 对照 Bug、现有方案与代码给出归因类型（`impl` / `design` / `requirement` / `invalid`）与证据，并通过 `arbiter-ctl spec bug triage <id> --kind ... --reason "..."` 上报，该上报 SHALL 仅写入建议（`confirmed=false`）；用户 MUST 在 Bug 卡片上确认或改判归因；未经用户确认的 Bug MUST 处于「待归因」且系统 MUST NOT 派发修复，也 MUST NOT 自动派发。

#### Scenario: 未确认归因的 Bug 无法派发修复
- **WHEN** AI 已上报归因建议但用户尚未确认，且有人尝试派发关联该 Bug 的修复任务
- **THEN** 系统拒绝派发并提示需先确认归因，Bug 保持「待归因」

#### Scenario: 用户改判归因后按新类型分流
- **WHEN** 用户将 AI 建议的 `impl` 改判为 `design` 并确认
- **THEN** Bug 按方案缺陷进入修订路径，不再按实现缺陷生成修复任务

### Requirement: 四类归因按类型分流并保证文档与代码一致
系统 MUST 按用户确认的归因类型分流：`impl` 在 `tasks.md`「Bug 修复（测试反馈）」分组追加 `[Bug][Px]` 修复任务并仅追加 `test-plan.md` 回归用例；`design` 回到「② 方案」以 Bug 为输入对受影响的 `design.md` 章节与图表、`specs/`、`tasks.md` 原地增量修订并生成修复任务，同一轮多个方案缺陷 SHALL 合并为一次修订且修订后挑刺确认与校验快照失效；`requirement` 升级为「① 需求」两段式需求变更并沿既有链路同步下游；`invalid` MUST 填写原因后关闭。

#### Scenario: 实现缺陷直接生成修复任务
- **WHEN** 用户确认 Bug 为 `impl`
- **THEN** `tasks.md` 末尾「Bug 修复（测试反馈）」分组追加 `[Bug][Px]` 任务（关联原任务与方案章节），可单条派发或被「一键并行开发」认领，已有 `[x]` 任务保持不变

#### Scenario: 多个方案缺陷合并为一次增量修订
- **WHEN** 同一轮存在多个已确认的 `design` 类 Bug
- **THEN** 仅派发一次方案增量修订（原地修订相关章节与图表并生成修复任务），Bug 显示「修订中」，修订并 `sync-design` 后转入修复中，且此前挑刺确认失效需重审

#### Scenario: 需求缺陷升级需求变更
- **WHEN** 用户确认 Bug 为 `requirement`
- **THEN** 系统进入「① 需求」两段式需求变更，`proposal.md` 更新后同步下游方案与任务

#### Scenario: 非缺陷必须填写原因关闭
- **WHEN** 用户确认 Bug 为 `invalid`
- **THEN** 系统要求填写原因，关闭 Bug 并在 `bugs/BUG-N.md` 追加修订记录

### Requirement: 修复中上报升级禁止绕过方案
修复 Agent 发现按现有方案无法修复或必须偏离方案时，MUST NOT 直接修改代码，MUST 通过 `arbiter-ctl spec bug escalate <id> --reason "..."` 将 Bug 升级为方案缺陷并回到「② 方案」；`[Bug]` 任务的派发指令 SHALL 明确写入该纪律，且 MUST 与「禁止 Fixer 自证关闭」纪律一致。

#### Scenario: 修复中升级为方案缺陷
- **WHEN** 修复 Agent 执行 `arbiter-ctl spec bug escalate 3 --reason "现有方案无法实现"`
- **THEN** Bug 升级为已确认的方案缺陷并显示「修订中」，「② 方案」显示「待修订（Bug 3）」，代码未被绕过方案修改

### Requirement: 提报人验证、回归用例沉淀与计数及归档软提示
修复任务 MUST 复用 `Todo → Doing → Review → Done` 流转，进入审查后由提报人「验证通过」或「验证不通过」（附原因打回，审查轮次 +1），系统 MUST NOT 新增独立 Bug 状态机；每个 Bug 验证通过后 MUST 向 `test-plan.md` 追加对应回归用例；「③ 任务」流程条 SHALL 展示「待归因 / 修复中 / 待验证」计数，阶段交付弹窗 SHALL 展示未关闭 Bug 数，存在未关闭 Bug 或方案缺陷对应文档未同步时「归档收尾」MUST 给出软提示但 MUST NOT 阻断。

#### Scenario: 验证通过关闭 Bug 并沉淀回归用例
- **WHEN** 修复任务进入审查后提报人点击「验证通过」
- **THEN** 任务完成、Bug 关闭，`test-plan.md`「Bug 回归用例（测试反馈）」追加对应回归用例；若点击「验证不通过」则附原因打回且审查轮次 +1

#### Scenario: 存在未关闭 Bug 时归档仅软提示
- **WHEN** 存在待归因 / 修复中 / 待验证 Bug 时打开流程条、交付弹窗与归档收尾
- **THEN** 流程条与交付弹窗展示对应计数，归档收尾软提示未关闭 Bug 但允许用户继续
