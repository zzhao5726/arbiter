# worktree-repo-scope-diagnosis Specification

## Purpose

定义技术方案阶段 Worktree 业务子仓的规划前本地静态预检、未挂载候选仓透传与双模式漏选补充（自动补充与手动暂停续跑）、多勾选仓库人工三选一决策、「② 方案」涉及仓库工作台，以及底层卸载安全守卫与全链路异步联动契约。

## Requirements

### Requirement: 规划前本地静态预检与零业务仓阻断
仅当当前工作区为 Worktree 工作区（`ws.is_worktree() == true`）时，点击「一键生成方案」派发规划指令前，系统 MUST 执行零耗时本地静态预检（非 Worktree 普通物理/虚拟工作区保持原有规划路径不受影响）：当当前 Worktree 业务子仓数量为 `0` 时 MUST 直接阻断派发并引导用户先挂载至少 `1` 个业务子仓；当 `proposal.md` 正文（跳过 `## Non-Goals` / `## 非目标` / `## 非目标范围` 章节）按精确词边界显式提及尚未挂载且不在 `WorktreeSpec.ref_repos` 中的候选仓库名时，MUST 弹出绑定当前 `ws_id` 的轻量确认条支持「一键补挂并继续」或「忽略继续」。

#### Scenario: 非 Worktree 工作区保持原有规划流程零回归
- **WHEN** 用户在普通物理工作区或虚拟工作区（`ws.is_worktree() == false`）点击「一键生成方案」
- **THEN** 系统跳过 Worktree 业务仓数为零阻断与候选仓静态预检，按既有路径正常派发规划指令

#### Scenario: 业务子仓数量为零时阻断规划并引导挂载
- **WHEN** 用户在未挂载任何业务子仓（或仅挂载了 `is_spec_hub` 需求总仓）的 Worktree 中点击「一键生成方案」
- **THEN** 系统立即阻断向 AI 派发规划指令，弹出明确错误提示并自动展开「涉及仓库」的「调整子仓」挂载面板引导挂载业务仓

#### Scenario: 提案正文提及非参考未挂载候选仓时弹出轻量确认条且不误报
- **WHEN** `proposal.md` 正文（非目标章节之外）按词边界包含未挂载非参考仓名称（长度 `< 3` 仅匹配反引号 `` `<name>` ``，前后边界排除 `.` 与 `/` 防路径和包名误报）且用户点击「一键生成方案」
- **THEN** 系统在派发前渲染绑定当前 `ws_id` 的轻量内联确认条列出命中候选仓并默认勾选，支持点击「一键补挂并继续」批量挂载后再派发，或点击「忽略继续」直接按原仓库集合派发；已显式在 `ref_repos` 中的仓或仅出现在非目标章节的仓名不触发确认条

### Requirement: 规划指令候选仓透传与双模式漏选补充策略
`prepare_openspec_plan_bundle_dispatch`、`prepare_openspec_stage_dispatch_ex` 与 `prepare_openspec_incremental_recompute_dispatch` 的 `_with_scope` 扩展入口 MUST 为规划阶段（`stage` 仅限方案/协议/任务/自测，不污染 `proposal` 与 `apply`）透传根项目未挂载候选仓清单（保留并标注 `is_ref_repo` 供按需升级，自动排除已挂载仓与 SpecHub）以及 `WorkspaceFlowConfig.auto_mount_missing_repos`（默认 `true`）；单仓开启自动补充且存在候选仓时 MUST 放宽 `overall-design.md` 单仓禁令并锁定原单仓为主仓防止字母序排序劫持。

#### Scenario: 默认自动补充模式动态挂载漏选仓、锁定原主仓并同步升级多仓全局方案
- **WHEN** `auto_mount_missing_repos` 为 `true`（默认），原单仓 `z-service`（`primary_repo == None`）经 AI 在 Phase 1 探索确认需改写另一未挂载仓 `a-common`（含原属 `ref_repos` 的仓）
- **THEN** AI 调用 `arbiter-ctl repo add a-common`（锁定原业务仓 `z-service` 为 `primary_repo`、去重 `ref_repos` 并同步 `proposal.md`），同时调用 `arbiter-ctl repo suggest a-common --kind auto-mounted` 记录审计条目，随后基于最新全量业务仓按 `primary_repo = z-service` 一次性出齐方案并生成 `overall-design.md`，且 `handle_repo_add` 返回包含 `added`/`business_repos`/`primary_repo`/`is_multi_repo`/`overall_design_path`/`proposal_synced_paths` 的结构化对象

#### Scenario: 手动确认模式上报多条漏选建议并全部决策后重生成指令恢复续跑
- **WHEN** 用户在「② 方案」关闭 `auto_mount_missing_repos` 切换为手动确认模式，AI 在 Phase 1 上报一条或多条 `arbiter-ctl repo suggest <repo> --kind missing --pause`
- **THEN** 系统自动清除 `design_sync_in_progress`（不在流程条误显「标记已同步」）且 AI 暂停写入任何方案文件；直到最后一条 `Pending && paused_planning` 建议完成决策（一键挂载 / 设为只读参考 / 忽略，或用户主动点击「立即按当前范围续跑」），系统先同步 `proposal.md` 并基于最新全量业务仓/主仓/参考仓重生成规划指令文件，再优先发回原在线探索会话（离线回退新建首选 Agent）恢复生成全套方案

#### Scenario: 仅需只读查阅的候选仓建议加入参考仓而非建 Worktree
- **WHEN** AI 在探索阶段发现某未挂载候选仓仅需只读查阅复用模式而无需改动代码
- **THEN** AI 通过 `arbiter-ctl repo suggest <repo> --kind reference` 上报建议而不为其创建 Worktree 分支，用户在看板可一键将其加入 `WorktreeSpec.ref_repos`

### Requirement: 多勾选仓库人工决策提示与「② 方案」涉及仓库工作台
当 AI 发现已挂载业务仓本次完全无需改动时，MUST NOT 擅自移除 Worktree 或追加 `--force`，而是 MUST 通过 `arbiter-ctl repo suggest`（服务端对仓名规范化并校验非未知仓与非 SpecHub）上报建议持久化至 `FlowRuntimeOverlay.repo_scope_suggestions`，由用户在「② 方案」交互卡片人工决策；仅当 `ws.is_worktree()` 为真时，「② 方案」左侧栏 MUST 常驻「涉及仓库」紧凑卡片管理已挂载仓、主仓、只读参考仓与自动补充开关。

#### Scenario: 多勾选业务仓严禁自动移除并由用户三选一决策
- **WHEN** AI 发现某已挂载业务仓在本次需求中完全无需代码改动并执行 `arbiter-ctl repo suggest <repo> --kind redundant --reason "..."`
- **THEN** 原 Worktree 目录与分支保持完整不被自动删除，看板渲染该仓库的建议交互卡片并清晰展示原因，提供「移除 Worktree」「转为只读参考仓」「保持不变」三种操作选项

#### Scenario: 「② 方案」常驻涉及仓库紧凑卡片与自动补充策略开关
- **WHEN** 用户进入任意已绑定变更的 Worktree 工作区「② 方案」工作台（无论单业务仓或多业务仓）
- **THEN** 左侧栏顶部区域展示「涉及仓库」紧凑卡片（含已挂载业务仓、业务仓 `>= 2` 时的主仓选择器、只读参考仓列表、快捷「调整子仓」面板及可持久化切换的「自动补充漏选仓」开关）

### Requirement: 动态增删子仓底层安全守卫与全链路异步联动
`remove_sub_repo_with_options` 与 `handle_repo_remove` MUST 禁止卸载 `is_spec_hub` 需求总仓（`force` 亦不可绕过）与非强制下的最后一个业务子仓（整工作区删除显式放行），并在存在业务脏文件或未推送提交时触发 `RemoveGuardError` 拦截；对仅含自动同步 `proposal.md` 或临时生成方案文档的变更目录 MUST 通过 `inspect_repo_remove_readiness` + `clean_untracked_change_dir` 安全清理避免闭环死锁；无论 UI 还是 IPC 增删子仓均 MUST 释锁执行 git 操作（按 `workspace_id` 加 `repo_op_lock` 串行且重读合并 `worktree_spec` 写回）、先停机 LSP 会话并统一刷新快照、轻索引 overlay、终端提示词、Git diff 与清理已移除仓残余编辑器 Tab。

#### Scenario: 卸载需求总仓、最后一个业务仓或脏工作区触发安全拦截与无死锁清理
- **WHEN** 尝试卸载 `is_spec_hub == true` 需求总仓（即使传 `force = true`）、非强制卸载最后一个业务子仓、或卸载含业务修改/未推送提交的子仓，以及卸载/撤销仅含自动同步 `proposal.md` 或临时方案文档的子仓
- **THEN** 总仓与业务脏改动/末仓均被安全守卫拦截（脏改动维持 `RemoveGuardError` 明细，整工作区删除放行，旧签名 `remove_sub_repo(force=true)` 仍可强制清末仓）；仅含自动同步 `proposal.md` 的仓可自动预清理后直接卸载，含生成方案文档的仓经二次确认后随同清理变更目录并安全卸载

#### Scenario: 挂载新仓自动清理参考仓去重并同步最新提案文档
- **WHEN** 某仓库原位于 `WorktreeSpec.ref_repos` 且当前工作区存在活跃 OpenSpec 变更，用户或 AI 将其动态挂载为业务子仓
- **THEN** `WorktreeSpec.ref_repos` 自动移除该同名仓库避免双重身份冲突，且最新 `proposal.md` 自动同步写入该新挂载业务仓的变更目录

#### Scenario: UI 与 IPC 增删子仓释锁串行执行、先停 LSP 并统一刷新与清理残余状态
- **WHEN** 用户在 UI 点击挂载/卸载子仓，或 AI 在终端执行 `arbiter-ctl repo add` / `arbiter-ctl repo remove`
- **THEN** 全部 `git worktree` 操作均在释放 `ProjectStore` 全局锁后按 `repo_op_lock(ws_id)` 串行异步执行（写回时重读最新 `Workspace` 仅合并 `worktree_spec`），不阻塞 UI 渲染线程也不产生写覆盖；无论 UI 还是 IPC（通过 `before_repo_remove` 回调）卸载子仓前均先行调用 `LspManager::stop_repo_async`（使用 `normalize_repo_root` + `Path::starts_with` 清理 `clients`/`inflight`/`last_errors` 并递增 `epoch`）释放进程与句柄，并在完成后统一刷新 `openspec_snapshot`、重建轻索引 overlay、刷新 Git diff、调用 `refresh_workspace_prompt_files` 及清理指向已移除 `wt_path` 的编辑器 Tab 与目录展开状态
