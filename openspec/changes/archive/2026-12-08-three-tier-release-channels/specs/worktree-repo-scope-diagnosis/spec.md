# Worktree 挂载子仓基准分支持久化增量规范

## Purpose

补充通用 Worktree 容器子仓的基准分支（`base_branch`）持久化、建树复用真实基准判定、伴生回滚防丢失恢复、项目默认基准分支配置入口、全链路元数据保留及分支清理保护契约，确保任意工作流（单主干、GitFlow、预览线或 Hotfix）建树时的来源基准分支不被遗忘、伪造或回滚抹除。

## ADDED Requirements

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
