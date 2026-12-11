# worktree-repo-scope-diagnosis Specification

## Purpose

定义技术方案阶段 Worktree 业务子仓的规划前本地静态预检、未挂载候选仓透传与双模式漏选补充（自动补充与手动暂停续跑）、多勾选仓库人工三选一决策、「② 方案」涉及仓库工作台，以及底层卸载安全守卫与全链路异步联动契约。

## Requirements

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

### Requirement: 领单创建 Worktree 时 SpecHub 本地分支与来源分支自动对齐
从需求库弹窗以来源分支领单创建 Worktree 时，对任意非空 `pending_source_branch` 系统 MUST 始终写入 `new_ws_repo_base_overrides[hub_key]`（含 `origin/develop` 等受保护来源分支不丢失提案提交）；`strip_remote_branch_prefix` MUST 仅剥离 `refs/remotes/<remote>/`、`refs/heads/` 或显式已知远端前缀（`origin/`、`upstream/`、真实 remotes），严禁按首个 `/` 朴素剥离误伤 `change/foo`/`feature/bar`；独立外部 SpecHub（`hub_cfg.repo_name == None` 且 `proj.find_repo(&hub_key) == None`）比对默认基准分支时 MUST 回退 `detect_default_branch(&hub_cfg.path)`；仅当去远端前缀后非空、与 SpecHub 默认基准本地分支不同且非 `main`/`master`/`develop`/`dev` 时，系统 MUST 为 SpecHub 自动预设该本地分支（全关闭/取消/切项目/恢复默认/改切基准/提交/普通打开入口均清 `None`）；用户输入覆盖优先，改切基准回退 `spec_hub_template`；本地分支判定 MUST 收紧为 `refs/heads/<branch_name>`。

#### Scenario: 非默认来源分支领单自动对齐 SpecHub 分支、保护默认基准并防同名 Tag 误判
- **WHEN** 用户分别从需求库以 `origin/change/foo`（自定义来源分支）、`change/foo`（本地斜杠分支）与 `origin/main` / `origin/develop`（等同于 SpecHub 默认基准分支或 `main` / `master` / `develop` / `dev` 受保护分支，含独立外部 SpecHub `hub_cfg.repo_name == None` 场景）领单打开新建工作区弹窗，测试保留默认预设、手动输入分支覆盖、改切或点击「恢复默认」SpecHub 基准分支、在弹窗切换 `active_project_id`、点击 `×`/取消/提交/通过快捷键或侧栏普通入口重开弹窗，以及目标仓库存在同名 Tag 时执行创建
- **THEN** 任意非空 `pending_source_branch`（含 `origin/develop`）均始终写入 `new_ws_repo_base_overrides[hub_key]` 确保不丢失来源分支提交；`strip_remote_branch_prefix` 不误伤本地斜杠分支 `change/foo`/`feature/bar`；独立外部 SpecHub 在 `proj.find_repo(&hub_key) == None` 时回退 `detect_default_branch(&hub_cfg.path)` 参与比对，不误预设其默认基准分支；仅自定义非默认/非受保护来源分支预置 `new_ws_spec_hub_branch_preset = Some("change/foo")`（`origin/main`/`origin/develop` 等默认或受保护分支预设保持 `None`，业务仓维持 `code_repo_template`）；用户输入优先；改切或点击「恢复默认」SpecHub 基准分支、在弹窗切换 `active_project_id`、`modal-new-ws-close`/`modal-new-ws-cancel`、`close_all_modals`、`create_workspace_from_modal`、`main.rs` 快捷键与 `workspace_rail.rs` 普通新增入口均清除 `new_ws_spec_hub_branch_preset = None`；弹窗 `→ <branch>` 预览与实际创建严格一致，且 `add_sub_repos_ex` 使用 `refs/heads/<branch_name>` 判定本地分支存在性，不被同名 Tag 误导检出 detached HEAD

### Requirement: Worktree 挂载子仓基准分支持久化、`BaseRefOrigin` 来源模型、异名跟踪映射与未推送契约
`crates/arbiter-workspace/src/model.rs` MUST 定义 `BaseRefOrigin::{Remote { remote }, Local}` 并在 `MountedSubRepo` 新增 `#[serde(default, skip_serializing_if = "Option::is_none")] pub base_branch: Option<String>`、`#[serde(default, skip_serializing_if = "Option::is_none")] pub base_origin: Option<BaseRefOrigin>` 及辅助方法 `resolved_base_git_ref(&self) -> Option<String>`（同步更新全 Workspace 全部 `MountedSubRepo` 结构体字面量），并在 `crates/arbiter-workspace/src/lib.rs` 新增 `ResolvedWorktreeBase { git_ref, short_branch, origin: Option<BaseRefOrigin> }` 与 `resolve_worktree_base_ref(origin_path, raw_base)` 严格遵守「凡 `Remote { remote }` 其 `short_branch` 必为 `<remote>` 真实远端分支短名」不变式：
- 当 `raw_base` 解析自显式远端跟踪引用（如 `refs/remotes/origin/preview` 或 `upstream/release/v2`）时返回 `Some(BaseRefOrigin::Remote { remote })` 与对应远端短名；
- 当 `raw_base` 为显式 `refs/heads/<branch>`（或无上游跟踪的本地分支）时返回并持久化 **`Some(BaseRefOrigin::Local)`** 与本地分支名，严禁升格或伪装为 `origin`；
- 当传入 `"HEAD"`（或命中存在上游的裸本地分支 `<cur>`）时，**分离「建树 `git_ref = refs/heads/<cur>`」与「持久化归档目标」**：通过 `git symbolic-ref --quiet --short HEAD` 与 `git rev-parse --symbolic-full-name "{cur}@{upstream}"` 检查真实跟踪分支（结合 `git remote` 拆分 `<up_remote>` 与 `<up_short>`）——**即使本地分支名与上游名不同（如本地 `integration` 跟踪 `upstream/release/v2`），建树仍从 `refs/heads/integration` 切出，但持久化 `base_branch = Some("release/v2")` 与 `base_origin = Some(BaseRefOrigin::Remote { remote: "upstream" })`**（无跟踪时记 `Some(cur)` + `Local`，detached HEAD 置 `None`），绝不强行拼接 `upstream/integration`；
- 同步修正 `crates/arbiter-git/src/lib.rs` 公共调用契约与 `crates/arbiter-app/src/state.rs` 消费方：`WorkspaceRepoTarget` 与 `RepoGitStatus` MUST 新增 `base_ref: String`（Worktree 优先取 `r.resolved_base_git_ref()`，回退保留 `<remote>/<branch>` 原始配置；`base_branch` 保持规范化短名），且 `base_ref` **严格仅作只读基线引用**用于 `count_unpushed_commits_fallback`；`count_unpushed_commits_fallback(repo_dir, base_ref)` MUST 支持 `refs/...` 全限定引用、`<remote>/<branch>` 与含斜杠分支短名（移除 `!base.contains('/')` 限制并遍历 `list_repo_remotes` 匹配唯一远端），`state.rs` 计算 `unpushed_counts` 时优先传入 `st.base_ref`（避免无 tracking 的 `upstream/release/v2` 漏报未推送提交），同时 `MergeDirection::PushToTarget` 在 `fetch_git_ops_repo_catalog` 与 `git_ops_batch_merge` 中 MUST 严格保持 `default_remote_for_catalog(&catalog)` 优先 `origin` 与用户显式选择，严禁从 `target.base_ref` 或 `base_origin`（如 `upstream`）隐式推导推送远端；
- 通过新建 Worktree 弹窗、动态挂载或 `arbiter-ctl repo add [--base <branch>]` 挂载子仓时，系统 MUST 仅在实际执行 `git worktree add -b` 新建分支时才持久化 `(base_branch, base_origin)`（复用时保留已知旧值，未知留空 `None`）；
- `ProjectStore` MUST 同步原子维护 `<arbiter_home>/worktree-bases.json`（兼容旧 `remote`/纯字符串），项目协同与规范设置弹窗 MUST 提供 `RootProject.repo_base_branches` 编辑入口，刷新扫描与增删其他子仓完整保留 `(base_branch, base_origin)` 且 `cleanup_worktree_local_branch` 保护其不被误删。

#### Scenario: 异名 HEAD 跟踪映射、无 tracking 非 origin 斜杠未推送统计与复用不伪造
- **WHEN** 用户为仓 A 配置 `preview`（新克隆仅含 `refs/remotes/origin/preview`）、在存在 `origin` 的仓基于纯本地无跟踪分支 `refs/heads/local-exp` 建树仓 B、在本地当前分支 `integration` 跟踪异名上游 `upstream/release/v2` 时传 `"HEAD"` 建树仓 C（且工作区分支未设置 `@{upstream}` 后产生新本地提交）、以及带 `base_override = "main"` 复用既有分支挂载仓 D
- **THEN** 仓 A 记录 `Some("preview") + Remote("origin")`；仓 B 记录 `Some("local-exp") + Local`；仓 C **建树实际执行 `refs/heads/integration` 而持久化 `base_branch: Some("release/v2") + base_origin: Some(Remote { remote: "upstream" })`**（绝不误记为 `upstream/integration`），且 `WorkspaceRepoTarget.base_ref = "refs/remotes/upstream/release/v2"` 驱动 `count_unpushed_commits_fallback` 准确检出未推送提交数；仓 D 复用不伪造 `Some("main")`；刷新与卸载其他子仓后字段完整保留；打开「合入目标（`PushToTarget`）」时保持默认推送远端为 `origin` 而非 `upstream`

#### Scenario: 旧版回滚重写 projects.json 后重新升级仍通过伴生文件恢复 base_branch 与 base_origin
- **WHEN** 新版保存包含 `base_branch` 与 `base_origin` 的 `projects.json` 与伴生 `worktree-bases.json` 后，用户回滚到旧版 `<= v0.2.2` 并触发一次 `projects.json` 保存（抹除未知字段），随后重新升级回新版
- **THEN** 旧版运行不报错且保留未知顶层文件 `worktree-bases.json`；重新升级回新版加载 `ProjectStore` 时自动从 `worktree-bases.json` 按 `(workspace_id, repo_name)` 回填所有缺失的 `base_branch` 与 `base_origin` 并写回 `projects.json`
