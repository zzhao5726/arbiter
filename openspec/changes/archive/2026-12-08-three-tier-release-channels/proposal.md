# 三通道发布体系与通用基准分支归档

## Why / 需求概述

Arbiter 三通道发布（正式版/预览版/测试版）、测试版独立隔离、标准 SemVer 与 Hotfix 回流，以及通用基准分支 OpenSpec 归档跟随。

## 孵化结论与需求细化

# 三通道发布体系与通用基准分支归档

## Why

当前 Arbiter 采用 `main`（正式版）与单线 `beta`（测试版）双分支模型，在实际多需求并行研发与线上紧急维护场景下存在 5 处结构性冲突：
1. **多需求并行测试互卡**：`beta` 为单线强线性发布，多个需求同时提测时互相耦合，任一未就绪需求合入 `beta` 都会阻塞下一次正式版发版；
2. **正式版 Hotfix 受阻**：`release.yml` 强制要求 `main HEAD` 必须包含最新 `beta` Tag，导致正式版出现 P0/P1 缺陷时无法绕过未上线测试特性直接发补丁；
3. **防降级护栏与更新门禁分叉死锁**：`ARBITER_BUILD_SEQ` 基于 `git rev-list --count` 生成，且更新器 `compare/{current}...{target}` 拒绝 `diverged`/`behind`，并行测试线与 Hotfix 必然导致启动拦截或更新阻断；
4. **GitHub Releases 膨胀与 Linux 打包限制**：多需求高频推送若无清理策略将快速突破 `per_page=100` 拉取上限，且 `dpkg-deb` 要求 `DEBIAN/control` 版本号满足字符与格式约束；
5. **通用 OpenSpec 归档硬编码主干**：`openspec.rs` 当前硬编码只认 `origin/main` / `origin/master`，既无法适配 Arbiter 自身三版本（普通需求归档进 `preview`、Hotfix 归档进 `main`），也无法兼容其他业务项目的 GitFlow（`develop` / `master`）或自定义基准分支。

## What Changes

将 Arbiter 发布体系拆分为 **正式版（Stable）/ 预览版（Preview）/ 测试版（Test）** 三通道，并同步补齐通用的 **OpenSpec 基准分支归档跟随**（不向通用 Worktree 模型耦合任何三版本硬编码）。

### 已拍板核心决策（1B / 2A / 3A / 4B + 通用基准分支归档）

1. **测试版按需求分支自动触发与治理（1B）**
   - 非 `main`、`preview`、`beta`（历史分支）及 `openspec-archive/**` 的需求特性分支每次 `git push` 自动构建测试版。
   - **空跑防护**：自动跳过仅改动 `openspec/**`、`docs/**`、`*.md` 的纯文档推送；保留 `[skip release]` 提交标记与 `workflow_dispatch` 手动触发兜底。
   - **并发与清理**：测试版 `concurrency` 按分支隔离（`arbiter-release-test-${{ github.ref_name }}`）并开启 `cancel-in-progress: true`；每个需求自动保留最新 2 个测试版 GitHub Release（自动删除更旧同需求测试版 Release & Tag，并在分支合入或删除后清理对应测试版）。

2. **安装包与数据目录隔离（2A）**
   - **正式版 & 预览版共享**：沿用 `Arbiter.app`（macOS Bundle ID `io.github.arbiter.desktop`）与默认数据目录 `~/.arbiter/`；启动级防降级护栏从 `git rev-list --count` 升级为显式整数 `DATA_SCHEMA_VERSION`（仅发生不兼容存储升级时递增），彻底消除 Hotfix 分叉引发的启动死锁。
   - **测试版独立隔离**：打包为独立应用 `Arbiter Test.app`（macOS Bundle ID `io.github.arbiter.desktop.test` / Windows `%LOCALAPPDATA%\Programs\Arbiter Test` / Linux 包名 `arbiter-test`），默认数据目录 `~/.arbiter-test/`（同样支持 `ARBITER_HOME` 覆写），支持与正式版/预览版双开并行，互不污染工作区数据。

3. **桌面端更新器与测试版承接（3A）**
   - **正式/预览版本体**：更新弹窗顶部通道切换保留 **「正式版 / 预览版」** 两档（旧版 `updater.json` 中的 `"beta"` 通过 `#[serde(alias = "beta")]` 无缝迁移为 `Preview`）；弹窗内新增折叠二级入口「安装需求测试版」，按需求列出最新测试版供一键下载安装独立 `Arbiter Test`（不覆盖当前本体）。
   - **测试版 `Arbiter Test` 运行态**：顶栏显示当前需求测试标识（如 `测试版 · <slug>`），自动更新默认跟踪同需求测试线的新构建（`test.<slug>.N -> N+1`），并允许在更新弹窗切换跟踪其他需求测试线。

4. **标准 SemVer 预发布版本号与 Hotfix 回流（4B）**
   - 版本号核心指向**下一目标正式版**（例：当前最新正式版为 `v0.2.1`，下一默认核心 `0.2.2`）：
     - 预览版：`v0.2.2-preview.1..N`（`preview` 分支线性演进）
     - 测试版：`v0.2.2-test.<sanitized-slug>.1..M`（`slug` 清洗为 `[a-z0-9-]` 并限制长度，兼容 `dpkg-deb` 与 GitHub Tag 规范）
     - 正式版：`v0.2.2`（`preview` 积攒多需求后人工转正，支持 `workflow_dispatch` 显式选 `minor` / `major` 发 `v0.3.0` / `v1.0.0`，下轮预览自动跟进下一目标核心）
   - **Hotfix 与强制回流**：`main` 解除「必须包含最新 `preview`」硬锁，允许 `hotfix/*` 合入 `main` 直接发补丁正式版 `v0.2.2`；发版后 CI 自动检测 `main` 是否已被 `preview` 包含，未包含时自动创建 `main -> preview` 回流 PR，合入后下一预览线自动顺延至 `v0.2.3-preview.1`。

5. **通用基准分支归档跟随（零三版本硬编码）**
   - 在通用 Worktree 模型 `MountedSubRepo` 中新增 `#[serde(default)] pub base_branch: Option<String>` 记录建树时的基准分支（存量工作区保持 `None`）。
   - `RepoArchiveBranchInput` 新增 `target_base_branch: Option<String>`，归档回合并提 MR 目标按通用回退链解析：
     `归档收尾界面确认/改选 → MountedSubRepo.base_branch → RootProject.resolve_base_branch(repo) → resolve_git_main_base_ref()`。
   - 对单主干项目零配置零感知；GitFlow 项目自动归档至 `develop`/`master`；Arbiter 自身普通需求归档至 `preview`、Hotfix 归档至 `main`。

### 三版本 BUG 修复与归档路径

| 发现场景 | 分支与看板处理 | 验证、归档与同步动作 |
| :--- | :--- | :--- |
| **测试版 BUG** | 原需求 Worktree →「BUG」Tab 提 `bugs/BUG-N.md` → 归因确认 → 原分支修复 | 重推特性分支触发 `test.<slug>.(N+1)` 复测，不污染 `preview`/`main` |
| **预览版 BUG** | 基于 `preview` 拉 `fix/<slug>`（`Quick` 或完整 OpenSpec 变更） | 可选打测试版验证 → 归档并合入 `preview` → 自动出 `preview.(N+1)` |
| **正式版非紧急 BUG** | 并入预览版链路，基于 `preview` 修复与验证 | 合入 `preview` 后随下一次正式版发布，避免主干分叉 |
| **正式版 P0/P1 Hotfix** | 新建 Worktree 显式选 `origin/main` 切出 `hotfix/<slug>` | 可选打测试版验证 → 归档目标走 `main` 合入发补丁 → 强制 `main -> preview` 回流 |

## Impact

- **CI/CD 与打包**：
  - `arbiter/.github/workflows/release.yml`
  - `arbiter/.github/workflows/ci.yml`
  - `arbiter/scripts/package-app.sh`
- **工作区模型与防降级护栏**：
  - `arbiter/crates/arbiter-workspace/src/lib.rs`（`DATA_SCHEMA_VERSION`、测试版独立 `arbiter_home()`）
  - `arbiter/crates/arbiter-workspace/src/model.rs`（`MountedSubRepo.base_branch`）
  - `arbiter/crates/arbiter-ctl/src/main.rs`（同步使用新防降级护栏）
- **自更新与 UI**：
  - `arbiter/crates/arbiter-app/src/updater.rs`（`Stable` / `Preview(alias="beta")` / `Test` 标签解析、分页或通道检索、测试版列表与同线跟踪）
  - `arbiter/crates/arbiter-app/src/modals.rs`、`crates/arbiter-app/src/state.rs`、`crates/arbiter-app/src/main.rs`
- **OpenSpec 通用归档**：
  - `arbiter/crates/arbiter-plugin/src/openspec.rs`（`RepoArchiveBranchInput.target_base_branch` 与通用回退链）
  - `arbiter/crates/arbiter-app/src/board/deliver_drawer.rs`、`crates/arbiter-app/src/state.rs`（建树记录 `base_branch` 与归档收尾目标分支展示/改选）
- **OpenSpec 规范**：
  - `arbiter/openspec/specs/board-stage-workflow-and-delivery/spec.md`
  - `arbiter/openspec/specs/test-defect-loop/spec.md`
  - 新增 `arbiter/openspec/specs/release-channels-and-updater/spec.md`

## 验收标准

| 编号 | 验收场景 | 预期结果 |
| :--- | :--- | :--- |
| AC-1 | 多个需求分支并发推送代码 | 各自生成 `vX.Y.Z-test.<slug>.N` 独立构建，仅跳过纯文档/归档分支推送，同分支新推送取消旧构建且每个需求最多保留 2 个测试版 Release |
| AC-2 | 安装并运行 `Arbiter Test.app` | 默认使用 `~/.arbiter-test/` 与独立 Bundle ID，可与正式版/预览版同时运行，不污染 `~/.arbiter/` |
| AC-3 | 需求测试通过并归档 | 按工作区 `MountedSubRepo.base_branch`（或项目默认基准分支）合并并提 MR 至 `preview`；`preview` 合入后产出线性 `vX.Y.Z-preview.N` |
| AC-4 | 正式版/预览版更新器与存量配置兼容 | 含 `"channel": "beta"` 的旧 `updater.json` 自动迁移为 `Preview`；弹窗支持「正式版 / 预览版」切换及折叠「安装需求测试版」；跨 `preview`/`main` 遵循防回退检查 |
| AC-5 | 正式版 P0 Hotfix 与回流 | 从 `main` 拉出 `hotfix/*` 归档合入 `main` 后可无阻发布 `vX.Y.(Z+1)`；未包含 `preview` 时不触发启动或发版死锁，CI 自动检测并提 `main -> preview` 回流 PR |
| AC-6 | 通用单主干 / GitFlow 归档回归 | 单主干项目零配置仍归档回 `main`/`master`；GitFlow 项目按 Worktree 建树基准分支自动归档回 `develop` 或 `master` |

## Non-Goals

- 不做多主版本长期并行 LTS 维护（正式版始终单线演进）。
- 不自建私有更新服务器或 CDN（继续基于 GitHub Releases + Actions Artifacts）。
- 不包含 macOS Apple 公证签名或 Windows EV 证书签名改造。
- 不对存量历史 Tag（`v0.2.0-beta.*`、`v0.2.1-beta.*`）做重命名或删除。
- 不引入全自动无人工介入的需求合并 `preview` 或自动发正式版机制。
