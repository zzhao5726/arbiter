# OpenSpec 规范校验与提示词规则增量规范

## Purpose

增量补充多仓/总分仓模式下 `spec validate` 对需求总仓无 `specs/` 的精准豁免契约，并清理 OpenSpec 与协同提示词模板中的强制编写/运行单元测试指令，确立用户全局与仓内规则优先级声明。

## MODIFIED Requirements

### Requirement: 任务验证绑定与并行实施质量闭环止损纪律
`openspec.rs`、`hub.rs` 与 `protocol.rs` 的任务规范、规划及实施提示词模板 MUST 移除强制编写或执行单元测试的指令，统一收口为编译与静态校验；模板顶部 MUST 显式声明「用户全局规则与仓库规则优先级高于 Arbiter 内置流程模板」，明确约定未明确要求时不新增测试类、不执行测试方法、编译默认跳过测试。

#### Scenario: 生成任务清单绑定方案章节与验证方式
- **WHEN** 系统生成阶段规划或一体化规划中的 `tasks.md` 派发指令与 `test-plan.md` 规划指引
- **THEN** 指令要求每条任务携带涉及文件路径、关联 `design.md` 章节与可验证方式，并将 DDL 及跨仓接口契约单列首组阻塞后续组；严禁拆出“新增测试类/补单测/跑单测”任务或将执行测试方法写入完成验证条件，`test-plan.md` 仅面向验收/手工/接口自测场景

#### Scenario: 并行实施指令强制机器校验优先、禁止自证关闭与熔断止损
- **WHEN** 系统通过 `prepare_openspec_parallel_apply_dispatch_ex`、单任务派发、`flow_dispatch_group`、`flow_reject_task` 与角色模板生成实施或打回指令
- **THEN** 模板顶部显式声明「用户全局规则与仓库规则优先级高于 Arbiter 内置流程模板」，机器校验收口为编译与静态校验（未明确要求时不新增测试类、不执行测试方法、编译默认跳过测试），语义问题仅可由独立只读 Reviewer Subagent 基于最新源码复核关闭，并设定最大修复轮次上限（默认 5 轮）与同一问题连续 2 次失败立即熔断交人处理

## ADDED Requirements

### Requirement: 多仓总分仓模式规范校验自动豁免总仓无规格增量
`arbiter-plugin::openspec` MUST 新增带 `is_spec_hub` 标记的 `RepoValidateTarget` 与 `validate_openspec_workspace_ex` 并接入 `hub.rs` 与 `state.rs`：基于工作区元数据（`mounted_repos` 的 `is_spec_hub`、`proj.spec_hub` 匹配及独立业务子仓拓扑）精确标记 `is_spec_hub`，当 `t.is_spec_hub == true` 且无 `specs/` 时（含 0 业务仓 SpecHub Worktree）即便 `openspec validate --json --no-color` 返回非零退出码仍解析 `stdout` JSON，并以子串包含（`contains("Change must have at least one delta")`）精准豁免 `CHANGE_NO_DELTAS`（仍拦截真错误）；非 SpecHub 单仓与全部业务仓零放宽；规划自检统一用 `arbiter-ctl spec validate` 且禁止补写 `skip_specs: true`。

#### Scenario: 总分仓校验精准豁免总仓无 deltas 且不放宽真错误与业务仓
- **WHEN** 多仓/总分仓工作区（含 0 业务仓 SpecHub Worktree 与已挂载业务子仓模式）中 SpecHub 无 `specs/` 且分别在总仓无真错误（`openspec validate --json` 返回非零退出码且 `enrichTopLevelError` 追加说明文本）、总仓缺少 `proposal.md`（或 `.openspec.yaml` 语法错误）以及业务子仓或非 SpecHub 单仓模式缺少 `specs/` 时触发 `arbiter-ctl spec validate` 或 UI 校验
- **THEN** `is_spec_hub == true` 的 SpecHub 条目（无论是否已挂载业务子仓）即使返回非零退出码仍解析 `stdout` JSON 并以子串包含（`contains("Change must have at least one delta")`）精准豁免 `CHANGE_NO_DELTAS`，同时在报告注明无需写入 `skip_specs: true`（仅 `stdout` 非合法 JSON 时降级原始失败报错）；总仓其他真错误、业务子仓及非 SpecHub 单仓（`is_spec_hub == false`）仍严格拦截；全部规划自检提示词统一使用 `arbiter-ctl spec validate` 且禁止向总仓 `.openspec.yaml` 补写 `skip_specs: true`
