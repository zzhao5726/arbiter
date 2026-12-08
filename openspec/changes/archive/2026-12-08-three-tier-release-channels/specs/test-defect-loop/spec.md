# 多通道缺陷修复工作流与基准分支归档协同增量规范

## Purpose

将已有「BUG」缺陷闭环机制与三通道发布分支策略（测试版、预览版、正式版 Hotfix）及通用 `MountedSubRepo.base_branch` 归档跟随协同起来，明确不同发布通道缺陷的建树基准、验证构建与保留提交祖先的合流路径。

## ADDED Requirements

### Requirement: 多通道缺陷修复工作流与基准分支归档协同
测试版、预览版与正式版三通道下发现的缺陷 MUST 复用现有「BUG」工作台与通用 Worktree 基准分支模型闭环处理，不额外引入三版本专用状态机硬编码：测试版中发现的缺陷在原需求 Worktree 经「BUG」Tab 提报、确认并修复后，重推原需求分支触发 `vX.Y.Z-test.<slug>.<M>`（使用互斥命名空间 `sanitize_test_slug` 生成 `br-<label>-<fp6>` 与单调递增序号 `M`）复测而不污染 `preview` 或 `main`；预览版中发现的缺陷与正式版非紧急缺陷基于 `preview` 建树修复并跟随 `base_branch = "preview"`（或项目默认基准 `preview`）归档回 `preview`；正式版 P0/P1 Hotfix 基于 `origin/main` 建树并记录 `base_branch = "main"`，归档直合 `main` 发补丁并由 CI 自动触发必须以 Merge Commit 合并的 `main -> preview` 回流 PR。

#### Scenario: 测试版与正式版 P0 Hotfix 缺陷按各自基准分支独立修复、发版与回流
- **WHEN** 同一项目在测试版 `v0.2.3-test.<slug>.1` 发现待修 Bug，同时正式版 `v0.2.2` 爆发 P0 故障需从 `origin/main` 拉出 `hotfix/urgent-fix`
- **THEN** 测试版缺陷在原需求分支闭环修复并重推后生成单调递增的 `v0.2.3-test.<slug>.2` 供 `Arbiter Test` 同线更新复测；P0 Hotfix Worktree 记录 `base_branch = "main"`，修复归档时自动以 `main` 为目标分支建 MR/PR 合入发布 `v0.2.3` 并触发 CI 自动创建保留祖先链的 `main -> preview` 回流 PR
