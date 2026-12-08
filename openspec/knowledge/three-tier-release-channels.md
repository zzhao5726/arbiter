# 三通道发布体系、双风味隔离、启动护栏与通用基准分支归档 知识沉淀

| 属性 | 内容 |
|------|------|
| 仓库 | `arbiter` |
| 变更标识 | `three-tier-release-channels` |
| 来源分支 | `three-tier-release-channels` |
| 归档分支 | `three-tier-release-channels`（合并至 `main`） |
| 归档日期 | 2026-12-08 |
| 归档变更目录 | `openspec/changes/archive/2026-12-08-three-tier-release-channels` |
| 关联主规范 | `openspec/specs/release-channels-and-updater/spec.md`、`openspec/specs/board-stage-workflow-and-delivery/spec.md`、`openspec/specs/test-defect-loop/spec.md`、`openspec/specs/worktree-repo-scope-diagnosis/spec.md` |

## 1. 需求背景与目标
1. **双分支发布耦合与旧工作流安全边界问题**：原 `main` / `beta` 双分支耦合、`release.yml` 单工作流直接持 `contents: write` 凭据运行，且无法满足公开仓多方协同的最小权限隔离、Hotfix 无阻发布与合前可测试需求。本变更建立正式版 `Stable`（`main`）、预览版 `Preview`（`preview`）与测试版 `Test`（特性分支 `br-*` 与受控 Fork PR `pr-*`）三通道标准 SemVer 发布流水线，拆分为只读构建 `.github/workflows/release-build.yml` 与固定运行在受保护 `main` 并绑定 `environment: release-publisher` 专用 GitHub App 的治理工作流 `.github/workflows/release-publish.yml`（停用并移除旧 `.github/workflows/release.yml`）。
2. **测试版数据混杂与 `ARBITER_BUILD_SEQ` 升级死锁**：支持 `AppFlavor::{Standard, Test}` 双风味编译打包（含 `arbiter`、`arbiter-ctl`、`arbiter-pty-host` 三二进制独立路径、Linux `/opt/arbiter-test/`、Windows `ArbiterTest.exe` 与 `~/.arbiter-test/` 目录隔离），以显式 `DATA_SCHEMA_VERSION = 1` 护栏替代 `ARBITER_BUILD_SEQ` 防止同架构通道切换误阻断并在更高架构下弹出轻量 GPUI 阻断窗。
3. **自更新截断探测、Windows 三二进制事务回滚与存量迁移**：支持 `/releases?per_page=100` + `/git/matching-refs/tags/v` 跨上限续探测、`probe_truncated` 非静默提示与冷线水合安装、macOS/Windows 重启保活与 Windows NSIS/Zip 三二进制全量备份事务还原、`<arbiter_home>/updater-pending.json` 7 天 TTL 对账、`updater.json` 与 `v0.2.2-beta.1` 双向兼容及 `legacy_beta_bridge` 迁移。
4. **Worktree / OpenSpec 通用基准分支与双远端 Fork 解耦**：引入 `BaseRefOrigin::{Remote { remote }, Local}`、异名 `HEAD` 跟踪映射、`<arbiter_home>/worktree-bases.json` 伴生恢复、`Arbiter` `base_ref` 未推送提交精确统计（`PushToTarget` 仍默认 `origin`），以及 `ArchiveBaseProbeResult` 单真相源归档流程（放行非 Git SpecHub、阻断无效目标与同名 Tag、读基准/推可写远端/提上游 PR 三职责解耦）。

## 2. 本仓实际实现变更
### 提交记录
- `16dea05` `feat(release,updater,workspace,plugin): 实现三通道发布体系、双风味隔离、启动护栏与通用基准分支归档`
- 归档提交见本次合入 `main` 记录（同步 4 份主规范、归档变更目录与本知识文档）。

### 核心模块映射
- **CI/CD 双工作流与文档打包**：`.github/workflows/{ci.yml, release-build.yml, release-publish.yml}`（移除 `release.yml`）、`scripts/{package-app.sh, gen_icon.py}`、`docs/ARCHITECTURE.md`
- **工作区、Git 契约与插件隔离**：`crates/arbiter-workspace/src/{lib.rs, model.rs, scanner.rs, store.rs, worktree_ops.rs}`、`crates/arbiter-git/src/lib.rs`、`crates/arbiter-plugin/{Cargo.toml, src/{lib.rs, openspec.rs, models.rs, provider.rs, usage.rs}}`、`crates/arbiter-index/src/{lsp_bridge.rs, lsp_registry.rs}`、`crates/arbiter-ctl/src/main.rs`、`crates/arbiter-swarm/src/hub.rs`
- **桌面端自更新与交付 UI**：`crates/arbiter-app/src/{updater.rs, self_check.rs, state.rs, main.rs, modals.rs, board/deliver_drawer.rs}`
