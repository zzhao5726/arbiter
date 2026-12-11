# OpenSpec 只读参考仓去审批化与聚合根天然只读规范

## Purpose

确立聚合项目根目录下未挂载子仓天然只读可读原则，移除规划提示词中的 `--kind reference` 上报与 UI 中的「只读参考仓」审批/管理交互，改为按变更隔离写入 `FlowRuntimeOverlay.precheck_ignored_repos` 作为后台静默防重复预检忽略列表（存量 `WorktreeSpec.ref_repos` 仅一次性平滑迁移，不再新写），同时保持对存量持久化数据与旧 CLI 参数的零破坏兼容。

## MODIFIED Requirements

### Requirement: 规划前本地静态预检与零业务仓阻断
仅当工作区为 Worktree（`ws.is_worktree() == true`）时，点击「一键生成方案」前 MUST 执行按当前变更隔离的本地静态预检：仅在既无已挂载业务仓又无任何未挂载候选仓时阻断并引导；存在未挂载候选仓的 0 业务仓 Worktree MUST 放行交由 AI 探索识别，静态命中未挂载且不在当前变更 `FlowRuntimeOverlay.precheck_ignored_repos` 中的候选仓时弹出 `PlanPrecheckPrompt`。

#### Scenario: 非 Worktree 工作区保持原有规划流程零回归
- **WHEN** 用户在普通物理工作区或虚拟工作区（`ws.is_worktree() == false`）点击「一键生成方案」
- **THEN** 系统跳过 Worktree 业务仓数为零阻断与候选仓静态预检，按既有路径正常派发规划指令

#### Scenario: 业务子仓数量为零时阻断规划并引导挂载
- **WHEN** 用户在未挂载任何业务子仓（或仅挂载 `is_spec_hub` 总仓）的 Worktree 点击「一键生成方案」，分别在项目无任何未挂载候选仓与存在未挂载候选仓时触发
- **THEN** 仅在既无已挂载业务仓又无任何未挂载候选仓时阻断派发并弹出提示引导调整子仓；当项目存在未挂载候选仓时放行交由 AI 探索识别，且 `design_view.rs` 0 业务仓展示信息态引导文案

#### Scenario: 提案正文提及非参考未挂载候选仓时弹出轻量确认条且不误报
- **WHEN** `proposal.md` 正文按词边界包含未挂载且尚未记录在当前变更 `FlowRuntimeOverlay.precheck_ignored_repos` 中的候选仓名称，用户点击「一键生成方案」弹出 `PlanPrecheckPrompt` 后分别选择「跳过继续」「取消」或点击「挂载并生成」（并在异步挂载期间将该工作区经 `switch_flow_to_change` 改绑至变更 B）
- **THEN** `PlanPrecheckPrompt` 与 `mount_sub_repos_batch`「挂载并生成」异步回调均绑定 `(ws_id, spec_root, change_key, bind_gen)`（`switch_flow_to_change` 主动清理失效预检条）；选择「跳过继续」时将该批仓名后台静默写入当前变更 `FlowRuntimeOverlay.precheck_ignored_repos`（不再写入工作区全局 `WorktreeSpec.ref_repos`），同变更再次点击不重复弹窗；若点击「挂载并生成」处理中工作区已改绑变更 B，异步回调复核 `(spec_root, change_key, bind_gen)` 失配后立即中止旧方案续派并轻提示，绝不替变更 B 误派发变更 A 方案

#### Scenario: 同一 Worktree 改绑新变更及存量 ref_repos 兼容互不抑制
- **WHEN** 同一 Worktree 在变更 A 跳过或移除某候选仓后通过 `switch_flow_to_change` 改绑至同样提及该仓的变更 B，或加载含存量 `WorktreeSpec.ref_repos` 的旧 `projects.json`
- **THEN** 变更 A 的 `precheck_ignored_repos` 仅作用于变更 A，改绑至变更 B 时默认正常弹出该仓预检确认条绝不被旧变更抑制；存量 `WorktreeSpec.ref_repos` 保留 `#[serde(default)]` 反序列化并仅在仍绑定原 `spec.change_slug` 且未迁移时一次性平滑迁入原变更 `precheck_ignored_repos`（挂载子仓时同步从当前变更与存量 `ref_repos` 清理）

### Requirement: 规划指令候选仓透传与双模式漏选补充策略
规划提示词与 `build_collab_prompt` MUST 声明聚合根未挂载子仓天然只读可读（严禁建 symlink，仅改代码才 `repo add`），彻底移除 `--kind reference` 上报；`handle_repo_suggest` 收到旧 `Reference` 短路返回成功；`RepoScopeSuggestion` MUST 提供 `is_active_scope_suggestion()` 与 `is_pending_paused_blocker()`，`load_overlay_disk` MUST 自动迁移存量 `Reference`；冗余仓禁写方案，按有效需改仓数判定 `overall-design.md`。

#### Scenario: 默认自动补充模式动态挂载漏选仓、锁定原主仓并同步升级多仓全局方案
- **WHEN** `auto_mount_missing_repos` 为 `true`（默认），原 0 仓（存在候选仓，严禁回退写 SpecHub）或单仓 `z-service` 经 AI 在 Phase 1 并行探索确认需改写仓，或已挂载多仓扣除 `--kind redundant` 仓后仅剩 1 个有效需改业务仓
- **THEN** AI 调用 `arbiter-ctl repo add` 挂载需改仓（锁定原业务仓为主仓、同步 `--kind auto-mounted`、自动从 `ref_repos` 剔除并同步 `proposal.md`）；上报 `--kind redundant` 仓严禁生成任何规划文档且保留仓中严禁出现该仓改造或“需卸载/移除 Worktree”描述；扣除冗余仓后有效需改仓 `>= 2` 时按最新全量仓出齐方案并生成 `overall-design.md`，仅剩 1 个有效需改仓时严禁生成 `overall-design.md`

#### Scenario: 手动确认模式上报多条漏选建议并全部决策后重生成指令恢复续跑
- **WHEN** 用户在「② 方案」关闭 `auto_mount_missing_repos` 切换为手动确认模式，AI 在 Phase 1（含 0 业务仓 `is_zero_business_worktree` 探索分支）上报一条或多条 `arbiter-ctl repo suggest <repo> --kind missing --pause`
- **THEN** 系统自动清除 `design_sync_in_progress` 且 AI 严禁写入任何方案文件（亦不回退写 SpecHub）；直到最后一条 `Pending && paused_planning` 建议完成决策或点击续跑，系统先同步 `proposal.md` 并基于最新全量有效仓重生成规划指令文件，优先发回原在线探索会话恢复生成全套方案

#### Scenario: 仅需只读查阅的候选仓建议加入参考仓而非建 Worktree
- **WHEN** AI 在探索或规划阶段发现某未挂载候选仓仅需只读查阅而无需改动代码，或旧脚本调用 `arbiter-ctl repo suggest <repo> --kind reference --pause`
- **THEN** 提示词引导 AI 直接按聚合根绝对路径只读查阅而不建 Worktree、不创建 symlink、亦不再申报「参考仓」建议；`handle_repo_suggest` 收到旧 `--kind reference`（含 `--pause`）短路返回 `ok`，绝不写入 `repo_scope_suggestions` 或修改暂停状态

#### Scenario: 存量 Reference --pause 与 Missing --pause 混合迁移兼容
- **WHEN** 工作区加载含存量 `Reference (Pending, paused_planning=true)` 与真实 `Missing (Pending, paused_planning=true)` 混合的 `flows/*.json`
- **THEN** `load_overlay_disk` 自动将存量 `Reference` 迁为 `Dismissed + paused_planning=false`，前后端统一使用 `is_pending_paused_blocker()` 判定，`pending_paused_count` 仅计入有效 `Missing`，解决该 `Missing` 后立即恢复续跑不被旧 `Reference` 阻挡

### Requirement: 多勾选仓库人工决策提示与「② 方案」涉及仓库工作台
新建工作区弹窗与「方案 → 涉及仓库」工作台 MUST 移除「只读参考仓」选项、列表项、建议审批卡及「转参考/设为参考/取消参考」按钮，冗余与漏选建议收敛为二选一决策，`visible_repo_scope_suggestions` 自动过滤存量 `Reference` 历史条目；移除冗余仓后静默写入当前变更 `FlowRuntimeOverlay.precheck_ignored_repos` 防重复预检；保留 `320px` 同构双栏并在右侧顶部以单行静默提示聚合根其余子仓天然只读。

#### Scenario: 多勾选业务仓严禁自动移除并由用户三选一决策
- **WHEN** AI 发现某已挂载业务仓在本次需求中完全无需代码改动并执行 `arbiter-ctl repo suggest <repo> --kind redundant --reason "..."`，以及用户操作「移除 Worktree」「保持不变」或重新挂载该仓
- **THEN** 原 Worktree 不被自动删除，用户在「方案 → 涉及仓库」选中该仓库即可在右侧详情查看原因并执行「移除 Worktree」「保持不变」二选一操作（不再提供「转为只读参考仓」入口）；移除后自然回到聚合根只读池并静默记录至当前变更 `FlowRuntimeOverlay.precheck_ignored_repos`（同变更后续预检不重复弹出且不串扰其他变更），`(Redundant, Applied)` 徽章展示「已移除」，重新挂载时 `Pending` 冗余建议收敛为 `Dismissed`；降为单业务仓且仍存在旧 `overall-design.md` 时明确提示并提供一键删除入口

#### Scenario: 「② 方案」常驻涉及仓库紧凑卡片与自动补充策略开关
- **WHEN** 用户进入任意已绑定变更的 Worktree 工作区「方案 → 涉及仓库」子视图（含 0 业务仓、单业务仓与多业务仓）或打开「新建工作区」弹窗
- **THEN** 「新建工作区」弹窗仅提供业务仓勾选（无参考仓按钮）；「涉及仓库」子视图左侧 `320px` 清单仅展示需求总仓、业务主仓与业务子仓（移除「只读参考仓」角色项），右侧原地详情在顶部简洁说明聚合根其余子仓天然只读，提供主仓选择器、无参考仓按钮的「调整子仓」面板及「自动补充漏选仓」开关，存量 `Reference` 建议条目不在界面渲染

### Requirement: 动态增删子仓底层安全守卫与全链路异步联动
`pending_repo_remove_confirm` MUST 提升至 `modals::render_modal_overlay` 全局模态弹窗并统一执行「确认清理并移除」（彻底移除 `convert_to_ref` 与「确认清理并转为只读参考仓」双分支）；存在 `is_spec_hub` 总仓的 Worktree 在看板及代码页 `unmount_sub_repo` UI 入口允许移除最后业务仓退回 0 仓待探索态（CLI 保持拦截），业务脏改动与未推送提交仍由 `RemoveGuardError` 拦截。

#### Scenario: 卸载需求总仓、最后一个业务仓或脏工作区触发安全拦截与无死锁清理
- **WHEN** 尝试卸载 `is_spec_hub == true` 需求总仓、无 SpecHub Worktree 末仓、含 SpecHub Worktree 最后一个业务仓（分别经看板建议/调整子仓移除、代码页 `unmount_sub_repo` UI 与 `arbiter-ctl repo remove` CLI）、含业务修改/未推送提交子仓，或触发含生成方案文档二次清理确认（含按 `Esc` 取消）
- **THEN** 需求总仓、无 SpecHub 末仓、`arbiter-ctl repo remove` CLI 末仓与业务脏改动/未推送提交仍由 `RemoveGuardError` 严格拦截并清晰报错；存在 SpecHub 的 Worktree 允许从看板与代码页 UI 入口移除最后业务仓退回 0 仓待探索态；二次清理确认仅展示待清理文件列表与「确认清理并移除」，按 `Esc`、切换工作区或点击取消均正确清理

#### Scenario: 挂载新仓自动清理参考仓去重并同步最新提案文档
- **WHEN** 某仓库原位于当前变更 `FlowRuntimeOverlay.precheck_ignored_repos` 或存量 `WorktreeSpec.ref_repos` 且当前工作区存在活跃 OpenSpec 变更，用户经 UI `mount_sub_repos_batch` 或 AI 经终端 `arbiter-ctl repo add`（`Hub::handle_repo_add`）将其动态挂载为业务子仓
- **THEN** 两条入口均在操作发起前捕获实际变更身份并在挂载成功后统一调用 `on_repos_mounted_cleanup_precheck_ignored` 清理当前变更 `precheck_ignored_repos`（及存量 `WorktreeSpec.ref_repos`），保证卸载后再次预检可重新弹窗且最新 `proposal.md` 自动同步写入新挂载业务仓变更目录

#### Scenario: UI 与 IPC 增删子仓释锁串行执行、先停 LSP 并统一刷新与清理残余状态
- **WHEN** 用户在 UI 点击挂载/卸载子仓，或 AI 在终端执行 `arbiter-ctl repo add` / `arbiter-ctl repo remove`
- **THEN** 全部 `git worktree` 操作均在释放 `ProjectStore` 全局锁后按 `repo_op_lock(ws_id)` 串行异步执行，不阻塞 UI 渲染线程也不产生写覆盖；无论 UI 还是 IPC 卸载子仓前均先行调用 `LspManager::stop_repo_async` 释放进程与句柄，并在完成后统一刷新 `openspec_snapshot`、重建轻索引 overlay、刷新 Git diff、调用 `refresh_workspace_prompt_files` 及清理指向已移除 `wt_path` 的编辑器 Tab 与目录展开状态
