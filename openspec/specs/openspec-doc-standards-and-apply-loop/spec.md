# openspec-doc-standards-and-apply-loop Specification

## Purpose

定义去除 `proposal.md` 私有版本头实现工具状态与需求文档彻底解耦、固定需求/方案章节骨架与条件化 Mermaid 图表规范、无截断仓库规范透传，以及吸收 `opsx-apply-loop` 的验证绑定与并行实施质量闭环止损纪律。

## Requirements

### Requirement: 去除 proposal.md 私有版本头与基于内容摘要的本地漂移追踪
Arbiter 新建或修订 `proposal.md` 时 MUST NOT 向正文首行注入 `<!-- arbiter:proposal-version: vN -->` 注释或私有 `## 版本与变更记录` 块；需求漂移检测与 `spec_sync_design` 闭合 MUST 统一以 `ProposalBaseline.content_sha256` 及 `FlowRuntimeOverlay.proposal_version` 为真相源；`parse_proposal_version_header` MUST 保持只读兼容存量旧注释与通用 Markdown `## 变更记录` 表且永不回写注释。

#### Scenario: 新建与修订提案文档保持零私有头侵入
- **WHEN** 用户通过 `arbiter-ctl spec promote` 新建需求或通过拍板修订生成 `proposal.md`
- **THEN** 生成的 `proposal.md` 首行直接为 `# 需求标题`（不含 `<!-- arbiter:proposal-version: ... -->`），不强改外部规范仓已有文档格式

#### Scenario: 基于 content_sha256 追踪漂移并只读兼容存量历史
- **WHEN** 外部工具直接编辑 `proposal.md`（未修改任何注释版本号）或看板加载包含旧注释头 / 通用 Markdown 变更表的提案
- **THEN** 系统依据 `content_sha256` 准确识别内容漂移并在 `spec_sync_design` 后刷新基线与内部版本号，界面不再显示「（存量需求默认视作 v1）」提示，并正确合并展示变更记录

### Requirement: 固定需求与方案章节骨架、条件化 Mermaid 图表及无截断规范透传
`openspec.rs` MUST 解除 `openspec/config.yaml` 1200 字符硬截断，并在提案定型、阶段规划、一体化规划与增量重算全链路完整透传仓库 `openspec/config.yaml` 与 `docs/architecture.md`（项目规范优先级高于 Arbiter 默认通用规则）；生成/重算指令 MUST 约束 `proposal.md` 与 `design.md`（及多仓 `overall-design.md`）固定章节骨架、条件化 Mermaid 图表与增量原地修订要求，`init_openspec_repo` 默认生成的 `config.yaml` 同步补充通用图表与章节规则。

#### Scenario: 完整透传超长 config.yaml 与 architecture.md 且项目规则优先
- **WHEN** 目标仓库存在超过 1200 字符的 `openspec/config.yaml`（末尾包含自定义 `rules:`）与 `docs/architecture.md`
- **THEN** 提案定型、阶段规划、一体化规划与增量重算派发指令均完整包含 `config.yaml` 全部内容与 `docs/architecture.md`，且声明项目规范优先级高于 Arbiter 内置默认规则

#### Scenario: 文档骨架、条件化 Mermaid 图与增量原地修订约束生效
- **WHEN** 执行提案定型、`design.md` 生成或需求变更增量重算，以及调用 `init_openspec_repo` 初始化空仓
- **THEN** 指令明确约束标准章节骨架（含 `## 验收标准` 表、方案 6 章骨架与流程/时序/状态/ER Mermaid 图条件化生成）及增量更新原地修订受影响章节与图；默认生成的 `config.yaml` 包含通用图表与章节规则且不硬编码特定公司私规

### Requirement: 任务验证绑定与并行实施质量闭环止损纪律
`openspec.rs`、`hub.rs` 与 `protocol.rs` 的任务规范、规划及实施提示词模板 MUST 移除强制编写或执行单元测试的指令，统一收口为编译与静态校验；模板顶部 MUST 显式声明「用户全局规则与仓库规则优先级高于 Arbiter 内置流程模板」，明确约定未明确要求时不新增测试类、不执行测试方法、编译默认跳过测试。

#### Scenario: 生成任务清单绑定方案章节与验证方式
- **WHEN** 系统生成阶段规划或一体化规划中的 `tasks.md` 派发指令与 `test-plan.md` 规划指引
- **THEN** 指令要求每条任务携带涉及文件路径、关联 `design.md` 章节与可验证方式，并将 DDL 及跨仓接口契约单列首组阻塞后续组；严禁拆出“新增测试类/补单测/跑单测”任务或将执行测试方法写入完成验证条件，`test-plan.md` 仅面向验收/手工/接口自测场景

#### Scenario: 并行实施指令强制机器校验优先、禁止自证关闭与熔断止损
- **WHEN** 系统通过 `prepare_openspec_parallel_apply_dispatch_ex`、单任务派发、`flow_dispatch_group`、`flow_reject_task` 与角色模板生成实施或打回指令
- **THEN** 模板顶部显式声明「用户全局规则与仓库规则优先级高于 Arbiter 内置流程模板」，机器校验收口为编译与静态校验（未明确要求时不新增测试类、不执行测试方法、编译默认跳过测试），语义问题仅可由独立只读 Reviewer Subagent 基于最新源码复核关闭，并设定最大修复轮次上限（默认 5 轮）与同一问题连续 2 次失败立即熔断交人处理

### Requirement: 多仓总分仓模式规范校验自动豁免总仓无规格增量
`arbiter-plugin::openspec` MUST 新增带 `is_spec_hub` 标记的 `RepoValidateTarget` 与 `validate_openspec_workspace_ex` 并接入 `hub.rs` 与 `state.rs`：基于工作区元数据（`mounted_repos` 的 `is_spec_hub`、`proj.spec_hub` 匹配及独立业务子仓拓扑）精确标记 `is_spec_hub`，当 `t.is_spec_hub == true` 且无 `specs/` 时（含 0 业务仓 SpecHub Worktree）即便 `openspec validate --json --no-color` 返回非零退出码仍解析 `stdout` JSON，并以子串包含（`contains("Change must have at least one delta")`）精准豁免 `CHANGE_NO_DELTAS`（仍拦截真错误）；非 SpecHub 单仓与全部业务仓零放宽；规划自检统一用 `arbiter-ctl spec validate` 且禁止补写 `skip_specs: true`。

#### Scenario: 总分仓校验精准豁免总仓无 deltas 且不放宽真错误与业务仓
- **WHEN** 多仓/总分仓工作区（含 0 业务仓 SpecHub Worktree 与已挂载业务子仓模式）中 SpecHub 无 `specs/` 且分别在总仓无真错误（`openspec validate --json` 返回非零退出码且 `enrichTopLevelError` 追加说明文本）、总仓缺少 `proposal.md`（或 `.openspec.yaml` 语法错误）以及业务子仓或非 SpecHub 单仓模式缺少 `specs/` 时触发 `arbiter-ctl spec validate` 或 UI 校验
- **THEN** `is_spec_hub == true` 的 SpecHub 条目（无论是否已挂载业务子仓）即使返回非零退出码仍解析 `stdout` JSON 并以子串包含（`contains("Change must have at least one delta")`）精准豁免 `CHANGE_NO_DELTAS`，同时在报告注明无需写入 `skip_specs: true`（仅 `stdout` 非合法 JSON 时降级原始失败报错）；总仓其他真错误、业务子仓及非 SpecHub 单仓（`is_spec_hub == false`）仍严格拦截；全部规划自检提示词统一使用 `arbiter-ctl spec validate` 且禁止向总仓 `.openspec.yaml` 补写 `skip_specs: true`
