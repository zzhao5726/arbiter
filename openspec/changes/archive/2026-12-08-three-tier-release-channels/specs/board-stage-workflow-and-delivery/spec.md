# 看板交付通用基准分支归档跟随增量规范

## Purpose

扩展看板「交付 → 归档收尾」及 `arbiter-plugin` OpenSpec 归档引擎（含 `arbiter-plugin/src/lib.rs` 公共导出），消除隐式 `origin/master` / `origin/main` 单主干假设与短名同名 Tag 误匹配缺陷，支持按通用 4 级回退链单真相源解析归档目标分支，并在归档步骤 2 视图中以热路径零阻塞方式展示全部业务仓、支持逐仓改选及异步重算领先提交。

## ADDED Requirements

### Requirement: 通用基准分支归档跟随与归档收尾目标分支确认改选
`RepoArchiveBranchInput` MUST 新增 `target_base_branch: Option<String>` 与 `target_base_origin: Option<BaseRefOrigin>`（复用 `BaseRefOrigin::{Remote { remote }, Local}`），且 `crates/arbiter-plugin/src/lib.rs` MUST 导出 `ArchiveBaseProbeResult::{Valid, NonGitLocal, InvalidTarget}`、`probe_repo_commits_ahead_of_base` 与 `resolve_archive_target_base_branch`；归档引擎与探测函数 MUST 保留 `!repo_path.join(".git").exists()` 非 Git SpecHub 的合法本地归档入口（直接返回 `ArchiveBaseProbeResult::NonGitLocal` 而不误判 `InvalidTarget`）；Git 仓按通用 4 级回退链（`归档收尾确认/改选 → MountedSubRepo.{base_branch, base_origin} → RootProject.resolve_base_branch → resolve_git_main_base_ref`）同步解析规范化短名与 `BaseRefOrigin`（当由异名跟踪 `"HEAD"` 建树时，§4.1.4 已自动映射为真实的 `<up_remote>/<up_short>`），并严格**解耦读基准 / 推送远端 / 提 PR 目标三项职责**：
- **读基准核验与合并**：`BaseRefOrigin::Local` 只校验并读取本地 `refs/heads/<target>`（即使存在 `origin` 亦绝不读取、fetch 或合并 `origin/<target>`）；`BaseRefOrigin::Remote { remote }` 且 `verify_remote_heads = true` 时，MUST 先执行 `git ls-remote --exit-code --heads <remote> refs/heads/<target>` 获取权威 `remote_sha`（缺失或仅有同名 Tag 立即返回 `InvalidTarget`），若本地 `refs/remotes/<remote>/<target>` 缺失或与 `remote_sha` 不一致即精确 `fetch <remote>` 对齐后再计算 `..HEAD` 并作为合并目标；
- **推送与提 PR 目标**：归档分支始终推送至可写远端 `origin`（严禁向只读 `upstream` 执行 `git push`）；当 `BaseRefOrigin::Remote { remote }` 指向跨 Fork 上游（`remote != "origin"`）时，推送 `<archive_branch>` 至 `origin` 后，GitHub 使用 `gh pr create --repo <upstream_slug> --base <target> --head <fork_owner>:<archive_branch>` 创建上游 PR，GitLab 返回上游 New-MR 引导链接而不错推至己方仓库；当 `BaseRefOrigin::Local` 时仅在本地完成合并归档而不隐式推送误建基于 `origin` 的 MR/PR。
看板「交付 → 归档收尾」步骤 2 MUST 从后台异步缓存展示**全部已挂载业务子仓及 SpecHub**（明确区分「本地归档（非 Git）」「含变更目录」「领先 N 提交」「无领先提交（跳过）」「目标分支无效（阻断归档）」，按 `BaseRefOrigin` 显式展示 `local/<branch>` 与 `<remote>/<branch>` 跨 Fork 模式），支持逐仓改选与恢复默认并维护 `cached_archive_base_probes`；存在无效目标时标红阻断并禁用归档按钮；切换工作区、切变更或删工作区时 MUST 清空 `archive_target_base_overrides`、`cached_archive_base_probes` 与 `busy_archive_ahead_recompute`。

#### Scenario: 改选目标分支、刷新陈旧跟踪 ref、Local 分离、Fork 读推提解耦与无效目标阻断
- **WHEN** 用户在「交付 → 归档收尾」步骤 2 查看非 Git SpecHub、本地跟踪 `refs/remotes/origin/<target>` 已过期但远端有新提交的无变更目录子仓 A、配置纯本地 `BaseRefOrigin::Local` 基准但同仓存在 `origin` 的子仓 B、基于只读 `upstream/main` 建树的 GitHub Fork 子仓 C、或将无变更目录子仓改选为不存在分支/远端同名 Tag 后触发归档
- **THEN** 非 Git SpecHub 返回 `NonGitLocal` 放行本地归档；子仓 A 经权威 `remote_sha` 精确 `fetch` 后动态纳入归档；子仓 B 仅以本地 `refs/heads/<target>` 校验与合并不误读或推送 `origin` PR；子仓 C 以 `refs/remotes/upstream/main` 为基准合入并将归档分支推至可写 `origin`，再通过 `gh pr create --repo <upstream_slug> --head <fork_owner>:<archive_branch>` 向 `upstream` 提 PR（绝不 push `upstream`）；改选不存在分支或同名 Tag 返回 `InvalidTarget` 并在步骤 2 与 `ship_archive_workspace_specs_ex` 双重阻断，切换工作区清空 `cached_archive_base_probes` 不串台
