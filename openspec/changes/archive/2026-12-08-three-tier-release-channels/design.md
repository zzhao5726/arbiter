# 三通道发布体系与通用基准分支归档技术方案

## 1. 背景与约束

已阅读并对齐 `arbiter/docs/ARCHITECTURE.md` 及根仓 `openspec/config.yaml`（`schema: spec-driven`；`arbiter` 子仓无独立 `openspec/config.yaml`）。

### 1.1 与既有架构的一致性及演进声明

- **演进与替代部分**：
  1. **发布分支模型升级**：将 `ARCHITECTURE.md` §9 的「`main`（正式版）与单线 `beta`（测试版）双分支双通道发布模型」演进为 **正式版（`Stable`，`main`）/ 预览版（`Preview`，`preview`）/ 测试版（`Test`，需求特性分支）** 三通道发布体系，版本号采用标准 SemVer 预发布语法且核心号指向下一目标正式版，并支持 `main` 绕过 `preview` 直接发布 P0/P1 Hotfix 后自动向 `preview` 回流。
  2. **启动防降级护栏升级**：将 `ARCHITECTURE.md` §9.2 的「基于 `git rev-list --count` 注入的 `ARBITER_BUILD_SEQ` 护栏」替换为显式编译期整数常量 `DATA_SCHEMA_VERSION`，消除 Hotfix 与 `preview` 分叉时的启动阻断死锁；对桌面端新增低架构启动图形化阻断窗口。
  3. **测试版双开独立隔离**：测试版通过编译期风味 `AppFlavor::Test` 打包为独立应用 `Arbiter Test`，默认使用独立数据目录 `~/.arbiter-test/`（正式版与预览版继续沿用 `~/.arbiter/` 与单目录向前兼容三约束）。
- **保持一致部分**：
  1. 维持合入 `v0.2.2-beta.1` 5 提交后的 **8 Crate 单 Cargo Workspace 架构**（新增 `crates/arbiter-pty-host`，`default-members = ["crates/arbiter-app", "crates/arbiter-ctl", "crates/arbiter-pty-host"]`；新增 `arbiter-plugin -> arbiter-workspace` 无环单向依赖，使 `arbiter_home()` 成为全仓唯一数据目录真相源，不引入逆向或环形依赖；跨 Crate 调用的归档辅助函数从 `crates/arbiter-plugin/src/lib.rs` 显式导出）。
  2. 所有新增持久化字段（`MountedSubRepo.base_branch`、`MountedSubRepo.base_origin`、`LastRunRecord.schema_version`、`UpdaterConfig.channel_v2`、`UpdaterConfig.tracked_test_slug`）全部标注 `#[serde(default)]`，并实现 `updater.json` 双向兼容写盘与 `worktree-bases.json` 伴生保护，统一复用既有 `arbiter_workspace::atomic_write_bytes`，确保存量及回滚往返 JSON 零丢失。
  3. 严格遵守 `board-stage-workflow-and-delivery` 与 `worktree-repo-scope-diagnosis` 既定规范：`render()` 热路径 100% 读取后台缓存（零主线程同步 Git IO）、切换/删除工作区清空临时 UI 状态、延续严格 `normalize_branch_short_name` / `strip_remote_branch_prefix` 语义与多仓 `repo_op_lock` 串行执行、保留非 Git SpecHub 本地归档入口、保持极简中文文案。
  4. 遵循仓库与全局测试策略：未明确要求时不新增测试类、不执行测试方法、编译默认跳过测试。

### 1.2 现状基线与待修复历史盲区

- **版本基线**：`arbiter` 当前已发布正式版 `v0.2.2`（`Cargo.toml` 中 `version = "0.2.0"`），远端存在 `main` 与历史 `beta` 分支，尚未创建 `preview` 分支。`git rev-list --left-right --count v0.2.2-beta.1...origin/main` 为 `5 0`，`v0.2.2-beta.1` 领先 `origin/main` 5 个提交（含独立进程 `crates/arbiter-pty-host`、`arbiter_workspace::atomic_write_bytes`、`SwarmHub::spawn_terminal_inner`、`self_check::sync_pty_host_binary`、Windows ConPTY 与 `PendingExitIntent::UpdateRelaunch` + `WINDOWS_RELAUNCH_SCRIPT` 保活更新重启能力）。本方案先合并该 5 个提交建立 8 Crate 基线后再展开重构，确保零能力回退。
- **代码探索暴露的关键盲区**（本方案一并收口）：
  1. **数据目录 4 处绕过点与临时目录碰撞**：`arbiter-plugin/src/models.rs:76-83`（`model_cache_path`）、`arbiter-plugin/src/openspec.rs:2883-2902`（`local_arbiter_home`）、`arbiter-index/src/lsp_bridge.rs:716-726`（`default_arbiter_home` 及共享 `/tmp/arbiter-jdtls/<hash>`）、`arbiter-index/src/lsp_registry.rs:768`（硬编码 `.arbiter/cache/env_probe.json`）绕过了 `arbiter_home()`；`SwarmHub`（`hub.rs`）已保存 `arbiter_home: PathBuf` 但终端启动已重构为 `spawn_terminal_inner` 且因 `collect_shell_env` 过滤了 `ARBITER_*`，需显式向 `launch.env` 注入 `ARBITER_HOME` 与 `ARBITER_CTL`；`self_check.rs::sync_pty_host_binary(&home)` 内部引用了 `CURRENT_BUILD_SEQ == 0`，切换 `DATA_SCHEMA_VERSION` 时必须同步改造（`arbiter-pty-host` 自身已按 `--home <arbiter_home>` 隔离 `<home>/run/pty-host-v{proto}.{json,sock}` 与 UDS 端点）。
  2. **Linux 包布局与双二进制 CLI/PTY-Host 冲突**：当前 `package-app.sh` 已随包产出 `arbiter`、`arbiter-ctl` 与 `arbiter-pty-host` 三二进制（Linux `.deb`/`.tar.gz` 放入 `/usr/bin/`），且 `sync_arbiter_ctl_binary` 与 `sync_pty_host_binary` 均依赖 `current_exe().parent()` 查找同目录二进制。若测试版装入 `/usr/bin`，会与正式版产生 `/usr/bin/arbiter-ctl` 与 `/usr/bin/arbiter-pty-host` 文件冲突或误复制正式版组件。
  3. **桌面端启动护栏无 GUI 阻断**：`crates/arbiter-app/src/main.rs` 当前在 `enforce_startup_version_guard()` 失败时仅 `eprintln!` 后 `exit(1)`，macOS 双击 `.app` 会静默闪退。
  4. **旧版回滚与存量 `v0.2.2-beta.1` 迁移断开风险**：`updater.rs` 旧版遇到未知 `channel` 枚举值（如 `"preview"`）会 `unwrap_or_default()` 将整份 `updater.json` 抹回默认值；旧版仅识别 `vX.Y.Z` / `vX.Y.Z-beta.N` 且强制 `compare/{cur}...{target}` 为 `ahead`/`identical`，直接切 `preview` 且 `main` 未合入该 5 个提交会断开存量 `v0.2.2-beta.1` 用户自更新；`store.rs` 旧版写 `projects.json` 会抹除未知字段 `base_branch`/`base_origin`；存量 `<= v0.2.2` 二进制仅校验 `CURRENT_BUILD_SEQ < stored.build_seq`，未来 `DATA_SCHEMA_VERSION > 1` 若不置大值 `build_seq` 将无法拦截旧版。
  5. **Windows 事务性多风味保活重启、`matching-refs` 探测与建树/归档盲区**：`v0.2.2-beta.1` 的 `updater.rs` 已实现 `WINDOWS_RELAUNCH_SCRIPT` 与 `PendingExitIntent::UpdateRelaunch`，但其原地 NSIS 运行与原地逐文件 `Copy-Item` 在写部分文件后失败缺少全量备份与事务还原，且硬编码 `"Arbiter.exe"`；`worktree_ops.rs` 直接传短名给 `git worktree add -b`、未强类型区分纯本地 (`Local`) / 远端 (`Remote`) / 未知 (`None`) 来源、`HEAD` 丢失真实分支名；`openspec.rs` 推送分支与 PR 默认走 `origin`，直接在 `origin` 可写 Fork + `upstream` 只读上游下向 `upstream` 推送会失败，或对纯本地基准回退误合 `origin`；`state.rs` 先过滤无变更目录仓且过期跟踪 ref 漏检领先提交，非 Git SpecHub 不能被误判 `InvalidTarget` 阻断；固定 5/10 个 Tag 上限会被连续部分发布遮蔽；`RootProject.repo_base_branches` 尚无设置入口。

## 2. 目标与非目标

### 2.1 技术目标

1. **三通道标准 SemVer 流水线与公开仓生产权限模型**：将发布体系拆分为只读构建工作流 `.github/workflows/release-build.yml` 与受保护默认分支 `main` 独立持权的发布治理工作流 `.github/workflows/release-publish.yml`（绑定仅限 `main` 部署的 `environment: release-publisher` 专用发布 GitHub App）；基于公开仓真实角色能力确立**维护者（Write/Admin）vs 非维护者（Read/Triage，严禁 Write）**边界，并通过受保护 `main` 触发的 `workflow_dispatch(channel=test, pr_number, expected_head_sha)` 闭合非维护者 Fork PR 审阅后受控提测入口（防 TOCTOU）；执行 `gh workflow disable release.yml` 并删旧文件；采用事件 `sender.login == RELEASE_APP_BOT_LOGIN` 即时去重、串行组内「提交 ↔ 版本」双向去重 + 两阶段幂等补偿、公开后 `/releases/latest` 校验 `make_latest`、`delete` 实时 `ls-remote` + 代际防误伤及定时巡检删前互斥复核。
2. **Hotfix 无阻发布与强制回流**：解除 `main` 必须包含 `preview` 的限制，允许 `hotfix/*` 直合 `main` 发补丁正式版，受保护 `release-publish.yml` 自动检测并幂等创建 `main -> preview` 回流 PR（要求保留提交祖先的 Merge Commit，权限受限时降级写入工作流摘要），同时在 `preview` 缺失最新正式版时阻断发版防止回归丢失。
3. **测试版独立打包（含 `arbiter-pty-host`）与数据目录全链路隔离**：基于合入 `v0.2.2-beta.1` 后的 8 Crate 架构支持 `Standard` / `Test` 双编译风味；`Arbiter Test` 使用独立应用名称、Bundle ID / 包名 / `/opt/arbiter-test/` 安装路径（三平台完整携带 `arbiter`、`arbiter-ctl` 与 `arbiter-pty-host`）、测试角标图标与默认 `~/.arbiter-test/` 目录，并消除全仓绕过点、`jdtls` 碰撞与 `SwarmHub::spawn_terminal_inner` 环境变量缺失问题。
4. **启动级 `DATA_SCHEMA_VERSION` 护栏与图形化阻断**：以编译期显式 `DATA_SCHEMA_VERSION` 替代 `ARBITER_BUILD_SEQ`（同步解除 `sync_pty_host_binary` 对 `CURRENT_BUILD_SEQ == 0` 的依赖），实现 Hotfix/Preview/Stable 同架构自由切换、双向兼容写盘与伴生恢复、旧版防护与桌面端低架构图形化阻断提示窗口。
5. **三通道自更新器、跨上限续探测、Windows 事务性三二进制回滚与旧 beta 迁移**：重构 `updater.rs`、`state.rs`、`modals.rs`、`main.rs` 实现 `/releases?per_page=100` 批扫与 `/git/matching-refs/tags/v` 跨上限续探测（触及预算/限流返回可观测截断原因与「继续探测更早版本」，绝不静默误报）、按 `!draft` 与本平台可安装资产降序回退、`InstallOutcome` 保留并参数化 Windows `relaunch-update.ps1`（先全量备份 3 个二进制 → 暂存检验/Staging-Swap 或 NSIS 校验 → 任意单文件失败即刻全量还原旧版 3 二进制再拉起完整旧版，绝不留下半升级目录或误提交 `updater-pending.json`）、将外部安装对账与 `"channel": "beta"` 迁移彻底分离，并提供对齐首个实际公开三通道正式版（`v<first_core>`）同核同提交的动态桥接入口 `v<first_core>-beta.1` 及错过桥接窗口后的兜底升级路径。
6. **通用基准分支建树来源（`BaseRefOrigin`）与归档三角色解耦**：定义 `BaseRefOrigin::{Remote { remote }, Local}` 区分远端、纯本地与未知（`None`）来源，新增 `ResolvedWorktreeBase` 展开 `HEAD` 并持久化 `MountedSubRepo.{base_branch, base_origin}`；在归档引擎中解耦「基准读取来源（`BaseRefOrigin`）/ 归档分支推送远端（`origin`）/ PR 目标仓（`--repo <upstream_slug> --head <fork_owner>:<branch>`）」，适配 `origin` 可写 Fork + `upstream` 只读上游及纯本地基准；保持 `!repo_path.join(".git").exists()` 非 Git SpecHub 放行与 `ls-remote --heads` 权威 SHA 自动刷新，配合步骤 2 全量展示与单真相源异步重算闭环。

### 2.2 非目标（Non-Goals）

- 不做多主版本长期并行 LTS 维护（正式版始终沿着 `main` 单线演进）。
- 不自建私有更新服务器或 CDN（继续基于 GitHub Releases + Actions Artifacts）。
- 不包含 macOS Apple 公证签名或 Windows EV 证书签名改造。
- 不对存量历史 Tag（`v0.2.0-beta.*`、`v0.2.1-beta.*`）做重命名或删除。
- 不引入全自动无人工介入的需求合并 `preview` 或自动发正式版机制。

## 3. 核心流程与架构图

### 3.1 三通道双工作流发布、并发协调与 Hotfix 回流流程图

```mermaid
flowchart TD
    FORK["非维护者 Fork PR (Read/Triage, 无 Write 写 Release 权限)"] -->|"维护者审阅后从 main 触发 dispatch(pr_number, expected_head_sha)"| PREP
    FEAT["维护者同仓特性分支 (Write)"] -->|"git push / dispatch (release-build.yml)"| PREP["prepare Job (无并发组): 首行判 sender==RELEASE_APP_BOT_LOGIN / skip / 纯文档"]
    PREP -->|"App回响/文档/skip/preview空推"| SKIP["跳过 build, 不取消在途代码构建"]
    PREP -->|"需构建源码"| BLD_CONC["build Job 级并发组: arbiter-build-{channel/slug}-{matrix.name}"]
    BLD_CONC --> BLD["只读构建 (3二进制含pty-host, persist-credentials:false) -> Artifact+Manifest+SHA256"]

    BLD -->|"workflow_run completed"| PUB_CTX["release-publish.yml (固定从 main 加载 / release-publisher GitHub App)"]
    DEL_EV["delete / pull_request_target(closed)"] --> PUB_CTX
    SCHED["schedule (6h) / dispatch(reconcile-cleanup)"] --> COMP["补偿巡检: 删前互斥复核活跃publish+Draft(24h/publish_run_id)+ls-remote"]
    PUB_CTX --> CHK_SRC{"核验 path / 同仓 / SHA256绑定 / 提交<->版本双向去重"}
    CHK_SRC -->|"非法来源/不同commit重用Tag/同commit换号重发"| REJ["拒绝发布"]
    CHK_SRC -->|"合法 test"| PUB_TEST_CONC["串行并发组 arbiter-publish-test-{slug} (发布与清理共用)"]
    PUB_TEST_CONC --> TEST_ALIVE{"核验 ls-remote / delete按代际断链 / pr.head.sha祖先"}
    TEST_ALIVE -->|"已删/旧代际/有新代码"| SKIP_PUB["跳过防僵尸或防误删重建"]
    TEST_ALIVE -->|"通过 (含重建新提交/合并后新提交)"| DRAFT_TEST["校Draft作者 -> 传全量(含publish_run_id) -> 写Tag -> 公开 -> 留2个"]

    FEAT -->|"OpenSpec 归档 (BaseRefOrigin)"| PR_PRE["PR 合入 preview"]
    PR_PRE --> CLEAN_TEST["按 pr.head.sha 代际清理旧测试版并取消旧在途构建"]
    PR_PRE --> PUB_PRE["串行组 arbiter-publish-preview (两阶段幂等)"]
    PUB_PRE --> CHK_ANC{"校验 origin/preview 包含最新正式版"}
    CHK_ANC -->|"缺失正式版"| BLK_PRE["阻断发版并提示 git merge --no-ff origin/main"]
    CHK_ANC -->|"通过"| DRAFT_PRE["Draft-First 发布 vNext-preview.N (make_latest=false -> /releases/latest 验证)"]

    DRAFT_PRE -->|"workflow_dispatch(stable) 从 main 触发"| PUB_STB["串行组 arbiter-publish-stable (两阶段幂等)"]
    HOTFIX["P0 Hotfix (base_branch=main) 直合 main"] --> PUB_STB
    PUB_STB --> STAGE1{"阶段1: 同提交已公开?"}
    STAGE1 -->|"否"| DRAFT_STB["App快进 main -> Draft -> 推Tag -> 公开make_latest=true -> /releases/latest验证"]
    STAGE1 -->|"是 (already_published)"| STAGE2["跳过上传直接进入阶段2补偿"]
    DRAFT_STB --> STAGE2
    STAGE2 --> BACKFLOW_CHK{"main 是否已被 origin/preview 包含"}
    BACKFLOW_CHK -->|"是"| DONE_FLOW["完成发布 (App触发push在prepare凭Bot身份跳过)"]
    BACKFLOW_CHK -->|"否 (Hotfix 分叉)"| CREATE_PR["创建/核对 main -> preview 回流 PR (Merge Commit) + 清理已合入测试版"]
```

### 3.2 桌面端跨上限更新发现、CI 代际治理时序与通用归档时序图

```mermaid
sequenceDiagram
    participant Contrib as "非维护者 / 开发者"
    participant Maint as "维护者 (main)"
    participant BuildWF as "release-build.yml (只读)"
    participant PubWF as "release-publish.yml (发布App)"
    participant Std as "Arbiter (桌面端)"
    participant Plugin as "openspec 归档引擎"

    Contrib->>Maint: "提交 Fork PR #42 (ci.yml 检查)"
    Maint->>BuildWF: "从 main 触发 dispatch(test, pr=42, expected_head_sha, run-name 带 PR/SHA)"
    BuildWF->>PubWF: "校 PR 开放且 pr.head.sha 未变 -> 发布 vNext-test.pr-42-fp6.M"

    PubWF->>PubWF: "App 快进 main -> 新 push 到 prepare 凭 sender==Bot 立即跳过 (先于公开无竞态)"
    PubWF->>PubWF: "每次创建独占 Draft(publish_run_id) -> 推Tag -> PATCH公开 make_latest -> GET /releases/latest"
    Note over PubWF: "同名分支重建后遇迟到 delete: ls-remote 分支已存在且缺删除SHA证据 -> 保守跳过误删"

    Std->>Std: "Windows UpdateRelaunch: 全量备份3exe -> Staging-Swap -> 失败全量还原3exe再拉起旧版"
    Std->>Plugin: "传入 (target_base_origin, target_base_branch)"
    alt "BaseRefOrigin::Local"
        Plugin->>Plugin: "仅校验与合并本地 refs/heads/<target>, 保留本地归档分支"
    else "BaseRefOrigin::Remote(upstream) + 可写 origin Fork"
        Plugin->>Plugin: "从 upstream 拉取合并 -> 推送归档分支至 origin -> gh pr create --repo upstream --head fork:branch"
    end
```

### 3.3 自更新器通道与跨平台安装状态机

```mermaid
stateDiagram-v2
    [*] --> Idle
    Idle --> Checking: "手动点击检查 / 定时巡检 / 切换通道 / 点击继续探测"
    Checking --> UpToDate: "全部扫描完确无更高可安装版本"
    Checking --> ProbeTruncated: "达单轮预算或限流, 展示跳过数量与继续探测按钮"
    Checking --> BlockedByAncestry: "主线 compare 返回 behind 或 diverged"
    Checking --> UpdateAvailable: "发现更高已发布且含本平台资产的版本且门禁通过"
    Checking --> Idle: "网络失败并保持原 updater.json 不变"
    ProbeTruncated --> Checking: "用户点击继续探测更早版本"

    UpdateAvailable --> Downloading: "确认下载或触发旁路安装测试版"
    BlockedByAncestry --> Idle: "维持当前版本与配置"

    Downloading --> VerifyingSha256: "资产下载完成"
    Downloading --> RollbackOnError: "下载中断或超时"

    VerifyingSha256 --> Installing: "SHA-256 与风味前缀校验通过"
    VerifyingSha256 --> RollbackOnError: "校验失败"

    Installing --> ReadyToRelaunch: "macOS ReplaceSelf 成功 -> 提交写盘 updater.json"
    Installing --> WindowsRelaunchReady: "Windows ReplaceSelf 命中 setup.exe 或 .zip (安装目录可写)"
    Installing --> SideBySideInstalled: "macOS / Windows(setup.exe /S) 旁路安装 Arbiter Test 成功"
    Installing --> ManualPackageReady: "Linux 包, 或 Windows 旁路 .zip / 安装目录不可写降级"
    Installing --> RollbackOnError: "安装器/覆盖失败或用户取消"

    RollbackOnError --> Idle: "清理临时意图, 原 updater.json 零污染"
    ReadyToRelaunch --> [*]: "UpdateRelaunch 脱离 PTY-Host 重启新版无损续接"
    WindowsRelaunchReady --> [*]: "写 pending -> detach_all -> 备份3exe -> Swap/NSIS (任一步失败全量还原3exe再拉起旧版)"
    ManualPackageReady --> Idle: "手工完成安装或重启"
    SideBySideInstalled --> Idle: "用户点击立即启动 Arbiter Test"
```

## 4. 关键设计决策

### 4.1 数据模型、双向兼容持久化与启动架构护栏（无 DB DDL / ER 图）

#### 4.1.1 编译期风味 `AppFlavor` 与唯一 `arbiter_home()` 真相源
在 `crates/arbiter-workspace/src/lib.rs` 中定义编译期风味常量与辅助 API，保证桌面端 `arbiter` 与协同 CLI `arbiter-ctl` 在编译期天然对齐：

| 常量 / 函数 | Standard 风味（默认） | Test 风味（`ARBITER_APP_VARIANT=test` 或 `CURRENT_VERSION` 含 `"-test."`） | 说明 |
| :--- | :--- | :--- | :--- |
| `AppFlavor` | `AppFlavor::Standard` | `AppFlavor::Test` | 优先级：`option_env!("ARBITER_APP_VARIANT")` 为 `"test"` → `Test`，其余若 `CURRENT_VERSION.contains("-test.")` → `Test`，否则 `Standard` |
| `app_display_name()` | `"Arbiter"` | `"Arbiter Test"` | 窗口标题、菜单栏、关于弹窗、安装包回退路径 |
| `app_id()` | `"io.github.arbiter.desktop"` | `"io.github.arbiter.desktop.test"` | macOS Bundle ID、Linux GPUI `WindowOptions::app_id`（对应 `StartupWMClass`） |
| 默认 Unix `arbiter_home()` | `$HOME/.arbiter` | `$HOME/.arbiter-test` | 存在非空环境变量 `ARBITER_HOME` 时始终优先返回 `ARBITER_HOME` |
| 默认 Windows `arbiter_home()` | `%APPDATA%\arbiter`（回退 `%USERPROFILE%\.arbiter`） | `%APPDATA%\arbiter-test`（回退 `%USERPROFILE%\.arbiter-test`） | 同上 |

#### 4.1.2 全仓路径绕过点、碰撞点与终端环境注入清单（全部清零）
为彻底隔离 `Arbiter Test` 与正式/预览版的数据与运行态，同步修复以下 8 个位点（同时将 `arbiter-workspace = { workspace = true }` 引入 `arbiter-plugin` 并同步 `Cargo.lock`）：

| # | 文件与位置 | 现状问题 | 改造方案 |
| :--- | :--- | :--- | :--- |
| 1 | `crates/arbiter-plugin/Cargo.toml` & `Cargo.lock` | 未依赖 `arbiter-workspace`，导致内部分裂实现 home 解析 | 增加 `arbiter-workspace = { workspace = true }` 并同步更新根 `Cargo.lock`（保证 `cargo build --locked` 通过，无依赖环） |
| 2 | `crates/arbiter-plugin/src/models.rs:76-83, 509` & `usage.rs:934` | `model_cache_path` 硬编码 `.arbiter/model-cache.json` 且漏 Windows `APPDATA`；`clientInfo.version` 用 `CARGO_PKG_VERSION` | `model_cache_path` 改调 `arbiter_workspace::arbiter_home().join("model-cache.json")`；`clientInfo.version` 改用 `arbiter_workspace::CURRENT_VERSION` |
| 3 | `crates/arbiter-plugin/src/openspec.rs:2883-2912` | `local_arbiter_home()` 复制实现并硬编码 `.arbiter` | 删除 `local_arbiter_home()`，改调 `arbiter_workspace::arbiter_home()` |
| 4 | `crates/arbiter-index/src/lsp_bridge.rs:716-726` | `default_arbiter_home` 硬编码 `.arbiter`；`jdtls_workspace_data_dir` 硬编码 `temp_dir()/arbiter-jdtls/<hash>` 导致双开锁冲突 | `default_arbiter_home` 改调 `arbiter_workspace::arbiter_home()`；`jdtls_workspace_data_dir` 迁入 `arbiter_home().join("cache").join("jdtls-data").join(hash)`（按风味/目录自然隔离） |
| 5 | `crates/arbiter-index/src/lsp_registry.rs:768` | `enriched_search_dirs()` 硬编码 `home.join(".arbiter/cache/env_probe.json")` | 改调 `arbiter_workspace::arbiter_home().join("cache").join("env_probe.json")` |
| 6 | `crates/arbiter-swarm/src/hub.rs` | `SwarmHub` 已保存 `arbiter_home`，但终端启动已重构为 `spawn_terminal_inner` 且 `collect_shell_env` 过滤 `ARBITER_*`，未向终端进程注入风味目录与 CLI 路径 | 在 `spawn_terminal_inner` 构造 `launch.env` 时显式注入 `ARBITER_HOME = self.arbiter_home` 与 `ARBITER_CTL = self.ctl_bin_dir.join(ctl_name)`，并确认经 `arbiter-pty-host` 托管路径完整透传（`pty-host` 自身已按 `--home <arbiter_home>` 将端点文件与 UDS 隔离在 `<home>/run/pty-host-v{proto}.{json,sock}` 或 `/tmp/arbiter-pty-host-<fnv1a64(canonical_home)>-v{proto}.sock`） |
| 7 | `crates/arbiter-app/src/self_check.rs` | `sync_arbiter_ctl_binary` 仅 `>` 比较、`sync_pty_host_binary` 引用 `CURRENT_BUILD_SEQ == 0` 导致切 `DATA_SCHEMA_VERSION` 时失配或漏覆写；`run_self_check` 未向 `ctl_exe` 传 `ARBITER_HOME` | 将 `sync_arbiter_ctl_binary` 与 `sync_pty_host_binary` 覆写条件统一为 `s.len() != d.len() || s.modified().ok() != d.modified().ok()`（移除 `CURRENT_BUILD_SEQ == 0` 依赖）；`run_self_check` 子进程显式 `.env("ARBITER_HOME", &home)`（自检已含 `arbiter-pty-host` Attach/Detach 闭环） |
| 8 | `crates/arbiter-plugin/src/provider.rs:613-615` | Windows 下 `ensure_agy_bridge_plugin` 生成的 `hooks.json` 缺少失败兜底 | 补齐 `|| echo {}`（并保留 Unix `${ARBITER_CTL:-arbiter-ctl}`，与 #6 注入的 `ARBITER_CTL` 联动精准路由）；共享 `~/.gemini/config/plugins/arbiter/hooks.json` 协议须保持向后兼容 |

#### 4.1.3 启动防降级护栏：`DATA_SCHEMA_VERSION` 与 `LastRunRecord`
在 `crates/arbiter-workspace/src/lib.rs` 中将 `CURRENT_BUILD_SEQ` 替换为显式存储架构版本号 `pub const DATA_SCHEMA_VERSION: u32 = 1;`：

| 字段名 | 类型 | 必填 | 默认值 | 说明 |
| :--- | :--- | :--- | :--- | :--- |
| `version` | `String` | 是 | 无 | 写入该数据目录的最近运行 `CURRENT_VERSION` |
| `schema_version` | `u32` | 否 | `#[serde(default)] -> 0` | 数据存储架构版本号；存量仅含 `build_seq` 的旧文件反序列化为 `0`，满足 `DATA_SCHEMA_VERSION (1) >= 0` 自动升写 |
| `build_seq` | `u64` | 否 | `#[serde(default)] -> 0` | 向后兼容防逆向字段：当 `DATA_SCHEMA_VERSION <= 1` 写 `0`（不阻断与同代旧版回退）；当未来 `DATA_SCHEMA_VERSION > 1` 发生破坏性升级时写 `u64::MAX`，确保存量 `<= v0.2.2` 旧版按 `CURRENT_BUILD_SEQ < stored.build_seq` 拒开高版本目录 |

**防竞态与接口签名**：
- 提供 `pub fn check_startup_schema_guard(write_if_changed: bool) -> Result<Option<String>, StartupGuardError>`（返回升级前的 `previous_version` 供日志记录或测试版外部换包检测，**不再**凭此覆写 `Standard` 通道偏好；`enforce_startup_version_guard()` 作为调用 `check_startup_schema_guard(true).map(|_| ())` 的兼容包装）。
- `StartupGuardError` 携带结构化字段 `stored_version`、`stored_schema_version`、`current_version`、`current_schema_version`、`home_path`，供桌面端渲染明确提示。
- **读写分离**：
  - 桌面端 `arbiter`（`main.rs`）：传入 `write_if_changed = true`；仅当 `stored.schema_version != DATA_SCHEMA_VERSION || stored.version != CURRENT_VERSION` 时原子 `rename` 写盘；若 `stored.schema_version > DATA_SCHEMA_VERSION`，**严禁初始化 `ProjectStore` 或写入任何文件**，直接拉起独立轻量化 GPUI 阻断提示窗口并允许用户安全退出。
  - CLI `arbiter-ctl`（`crates/arbiter-ctl/src/main.rs:24`）：传入 `write_if_changed = false`，执行只读校验（同 `schema_version` 下直接放行且不竞争覆写 `last_run.json`，避免多终端并发 Hook 在 Windows 下发生文件重命名冲突；若不满足则输出错误并 `exit(1)`）。

#### 4.1.4 持久化双向兼容契约与 Worktree 基准分支语义

**1. `UpdaterConfig` 双向兼容读/写与 `<arbiter_home>/updater-pending.json` 契约（`crates/arbiter-app/src/updater.rs`）**：

| 字段名 | 类型 | 必填 | 默认值 | 说明 |
| :--- | :--- | :--- | :--- | :--- |
| `auto_check` | `bool` | 否 | `true` | 启动及定时检查开关 |
| `auto_download` | `bool` | 否 | `false` | 后台静默下载开关 |
| `dismissed_tag` | `Option<String>` | 否 | `None` | 已忽略标签 |
| `channel` | `ReleaseChannel` | 否 | `Stable` | 兼容旧版的通道字段（`Standard` 下写入 `Preview` 时落盘为 `"beta"`，确保旧版 `<= v0.2.2` 解析不报错） |
| `channel_v2` | `Option<ReleaseChannel>` | 否 | `#[serde(default, skip_serializing_if = "Option::is_none")]` | 新版精确通道字段（`Preview` 写 `"preview"`、`Stable` 写 `"stable"`、`Test` 写 `"test"`） |
| `tracked_test_slug` | `Option<String>` | 否 | `#[serde(default, skip_serializing_if = "Option::is_none")]` | `Arbiter Test` 当前跟踪的需求测试线标识；`None` 时按自身编译期 `CURRENT_VERSION` 解析所属 `<slug>` |

- **逐字段防抹空读取（`load_updater_config`）**：先将 JSON 解析为 `serde_json::Map<String, Value>`，分别独立提取 `auto_check`、`auto_download`、`dismissed_tag`、`tracked_test_slug`；通道优先取 `channel_v2`，缺失或无法识别时回退取 `channel`（`ReleaseChannel::Preview` 带 `#[serde(alias = "beta")]`），绝不因某个枚举字段无法解析而触发 `unwrap_or_default()` 抹掉用户的 `auto_check`、`auto_download` 与 `dismissed_tag`。
- **双向兼容写盘（`save_updater_config`）**：
  - `Standard` 风味写入 `~/.arbiter/updater.json` 时：若逻辑通道为 `Preview`，序列化落盘 `"channel": "beta"` 与 `"channel_v2": "preview"`；若为 `Stable`，两者均写 `"stable"`。当用户回滚到旧版 `<= v0.2.2` 时，旧版把 `"channel": "beta"` 正常解析为 `Beta` 并完整保留全部开关与 `dismissed_tag`；即便旧版再次保存配置抹除 `channel_v2`，重新升级回新版时仍通过 `"channel": "beta"` 自动恢复为 `Preview`。
  - `Test` 风味写入独立 `~/.arbiter-test/updater.json`（旧版绝不触及），正常写 `"channel": "test"`、`"channel_v2": "test"` 与 `"tracked_test_slug"`。
- **外部安装意图暂存文件（`<arbiter_home>/updater-pending.json`，统一复用 `arbiter_workspace::atomic_write_bytes` 写盘）**：
  - 定义 `PendingInstallIntent { target_tag, target_version, target_channel, target_test_slug, created_at }`：仅在 Windows `WindowsRelaunchReady`（用户点击更新重启准备拉起 `relaunch-update.ps1` 前）或 Linux / Windows 降级 `ManualPackageReady`（非旁路 `ReplaceSelf`）时写入。
  - 用于与「旧 `"channel": "beta"` 偏好迁移」彻底解耦：新版首次启动执行 `reconcile_pending_install_intent()` 时，仅当该文件存在且 `pending.target_version == CURRENT_VERSION`（并删除该临时意图文件）才将 `updater.json` 对齐到目标通道；否则（包括 Windows `relaunch-update.ps1` 覆写失败 5 次回退拉起原版本时 `CURRENT_VERSION != pending.target_version`，或 `relaunch_app` 启动脚本失败被清理时）完全保留用户既有（含由 `"beta"` 迁移而来的 `Preview`）偏好。

**2. `MountedSubRepo.{base_branch, base_origin}`、强类型来源建模与伴生恢复（`crates/arbiter-workspace/`）**：

在 `crates/arbiter-workspace/src/model.rs`（并由 `lib.rs` 导出）定义强类型来源枚举，彻底杜绝将「纯本地分支来源」与「未知来源」都编码为 `None`：
```rust
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum BaseRefOrigin {
    Remote { remote: String },
    Local,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedWorktreeBase {
    pub git_ref: String,
    pub short_branch: Option<String>,
    pub origin: Option<BaseRefOrigin>,
}
```

| 字段名 | 类型 | 必填 | 默认值 | 说明 |
| :--- | :--- | :--- | :--- | :--- |
| `base_branch` | `Option<String>` | 否 | `#[serde(default, skip_serializing_if = "Option::is_none")] -> None` | 建树或动态挂载时**实际用于新建分支**的规范化基准分支短名（`HEAD` 展开为真实分支短名，detached HEAD 时留空 `None`）；复用既有目录/分支且未知原基准时保持 `None` |
| `base_origin` | `Option<BaseRefOrigin>` | 否 | `#[serde(default, skip_serializing_if = "Option::is_none")] -> None` | 三态来源区分：`Some(Remote { remote })` 表示远端 `<remote>/<branch>`；`Some(Local)` 表示纯本地 `refs/heads/<branch>`（归档时绝不隐式回退去合 `origin`）；`None` 仅表示未知来源（存量旧数据/复用未知基准/detached HEAD） |

- **统一建树来源与 ref 解析函数（`crates/arbiter-workspace/src/lib.rs`）与建树/归档双视角不变式**：
  - 建立不可破坏的核心不变式：**凡 `origin == Some(BaseRefOrigin::Remote { remote })`，其对应的 `short_branch` 必须严格是 `<remote>` 上的真实远端分支短名（即 `refs/remotes/<remote>/<short_branch>`），绝不允许把本地不同名分支名与 `Remote { remote }` 强行拼接**。
  - 实现 `pub fn resolve_worktree_base_ref(origin_path: &Path, raw_base: &str) -> Result<ResolvedWorktreeBase>`：
    1. **规则 1（`raw_base == "HEAD"` — 分离「建树 `git_ref`」与「持久化归档目标 `(short_branch, origin)`」）**：
       - 执行 `git symbolic-ref --quiet --short HEAD` 获取当前分支短名；若为 detached HEAD（返回非零），则 `git_ref = "HEAD"`、`short_branch = None`、`origin = None`（提示用户归档前显式确认）；
       - 若处于真实本地分支 `<cur>`（如 `integration`）：
         - **建树 `git_ref`** 固定为 `format!("refs/heads/{cur}")`（忠实从当前本地 `HEAD` 所在提交切出新分支）；
         - **持久化归档目标** 查询 `git rev-parse --symbolic-full-name "{cur}@{upstream}"`（结合 `git remote` 最长前缀匹配拆分 `refs/remotes/<up_remote>/<up_short>`，完整保留 `release/v2` 等斜杠分支）：
           - 若存在上游跟踪分支（无论是同名 `preview -> refs/remotes/origin/preview` 还是**异名跟踪**如本地 `integration` 跟踪 `refs/remotes/upstream/release/v2`）→ 映射持久化 **`short_branch = Some(up_short)`（如 `Some("release/v2")`）、`origin = Some(BaseRefOrigin::Remote { remote: up_remote })`（如 `Remote { remote: "upstream" }`）**，彻底杜绝将 `upstream` 与本地短名 `integration` 拼成不存在或不相干的 `upstream/integration`；
           - 若无 `@{upstream}` 跟踪分支 → 持久化 `short_branch = Some(cur)`、`origin = Some(BaseRefOrigin::Local)`；
    2. **规则 2（显式 `refs/remotes/<remote>/<short>` 或 `<remote>/<short>`）**：匹配 `git remote` 列表并精确校验 `refs/remotes/<remote>/<short>` 存在，返回 `ResolvedWorktreeBase { git_ref: format!("refs/remotes/{remote}/{short}"), short_branch: Some(short), origin: Some(BaseRefOrigin::Remote { remote }) }`；
    3. **规则 3（显式 `refs/heads/<short>`）**：精确校验本地分支存在，返回 `ResolvedWorktreeBase { git_ref: format!("refs/heads/{short}"), short_branch: Some(short), origin: Some(BaseRefOrigin::Local) }`（严格锁定纯本地，绝不记作 `None` 误回退 `origin`）；
    4. **规则 4（裸短名配置，如 `RootProject.repo_base_branches` 中的 `"preview"` / `"release/v2"`）**：
       - ① 若存在 `refs/remotes/origin/<short>` → `git_ref = format!("refs/remotes/origin/{short}")`、`short_branch = Some(short)`、`origin = Some(BaseRefOrigin::Remote { remote: "origin".into() })`；
       - ② 否则若存在 `refs/heads/<short>` → 遵循与规则 1 相同的异名上游映射：`git_ref = format!("refs/heads/{short}")`，并检查 `"{short}@{upstream}"`——有跟踪远端 `<up_remote>/<up_short>` 时持久化 `(Some(up_short), Some(BaseRefOrigin::Remote { remote: up_remote }))`，无跟踪时持久化 `(Some(short), Some(BaseRefOrigin::Local))`；
       - ③ 否则若存在唯一其他远端 `refs/remotes/<other>/<short>` → 返回 `Remote { remote: other }`（多个非 `origin` 远端同时命中时明确报错，要求用户显式配置 `<remote>/<branch>`）；均不存在时直接报错。
- **伴生影子持久化（`<arbiter_home>/worktree-bases.json`）**：
  - 结构：`{ "<workspace_id>": { "<repo_name>": { "branch": "<base_branch>", "origin": { "kind": "remote", "remote": "..." } | { "kind": "local" } | null } } }`（向下兼容读取旧纯字符串 `"<base_branch>"` 及旧 `"remote"` 字段），仅存储 `base_branch: Some(...)` 的记录；每次 `ProjectStore::save()` 同步按当前 `registry.workspaces` 重算并通过 `atomic_write_bytes` 写盘。
  - `ProjectStore::load_from_home()` 解析完 `projects.json` 后读取 `worktree-bases.json`：对任意 `MountedSubRepo` 若 `base_branch.is_none()` 且伴生映射存在对应 `(ws.id, repo.repo_name)`，自动回填 `base_branch` 与 `base_origin` 并置 `cleaned = true` 写回 `projects.json`。由于旧版 `<= v0.2.2` 仅读写 `projects.json` 且不清理未知顶层文件，即使回滚后旧版保存 `projects.json` 抹除了新增字段，再次升级回新版仍 100% 无损恢复全部归档基准与来源标识。
- **建树复用严格语义（修复 `worktree_ops.rs`）**：
  - 未走复用分支且 `!dst_dir.exists() && !local_exists` 时，调用 `let resolved = resolve_worktree_base_ref(&origin_path, &base_branch)?;` 后执行 `git worktree add -b <branch> <dst> <resolved.git_ref>`，仅在成功后记录 `base_branch = resolved.short_branch` 与 `base_origin = resolved.origin`。
  - 当 `dst_dir.exists()`（目录已存在）或 `local_exists`（本地分支已存在，执行 `git worktree add <dst> <branch>` 未消费 `base_override`）时，若 `prev_mounted` 中已有 `old.base_branch`（已知历史基准），则同时保留 `old.base_branch` 与 `old.base_origin`；若原先未知，则两者均保留 `None`（绝不把未实际采用的 `base_override` 伪造为「建树基准」）；若传入了显式 `base_override` 却命中复用分支，在返回值与 UI 提示「复用已有本地分支，未应用新建基准 `<base>`；请在归档步骤 2 确认目标分支」。
- **跨 Crate 结构体字面量与 `arbiter-git` 真实 `base_ref` 未推送统计契约**：
  - 新增 `base_branch` 与 `base_origin` 后在 `MountedSubRepo`（`crates/arbiter-workspace/src/model.rs`）提供辅助方法 `pub fn resolved_base_git_ref(&self) -> Option<String>`（`Remote { remote }` + `base_branch` → `refs/remotes/{remote}/{branch}`；`Local` + `base_branch` → `refs/heads/{branch}`；`None` + `base_branch` → `{branch}`），并同步更新全部 6 个文件中的 `MountedSubRepo { ... }` 字面量（含测试模块）：
    1. `crates/arbiter-workspace/src/model.rs`
    2. `crates/arbiter-workspace/src/scanner.rs`
    3. `crates/arbiter-workspace/src/worktree_ops.rs`
    4. `crates/arbiter-workspace/src/store.rs`（含 `#[cfg(test)]`）
    5. `crates/arbiter-git/src/lib.rs`（含 `#[cfg(test)]`）
    6. `crates/arbiter-app/src/state.rs`（含 `#[cfg(test)]`）
  - **修复 `arbiter-git` 公共调用契约（消除无 tracking 时 `upstream/release/v2` 未推送提交漏报，涉及 `crates/arbiter-git/src/lib.rs` 与 `crates/arbiter-app/src/state.rs:25575-25607`）**：
    - `WorkspaceRepoTarget`（`crates/arbiter-git/src/lib.rs:118`）与 `RepoGitStatus`（`crates/arbiter-git/src/lib.rs:57`）新增 `pub base_ref: String`（其中 `RepoGitStatus.base_ref` 加 `#[serde(default)]`），同时保留 `base_branch: String` 为规范化短名（兼容 `state.rs:26301-26305` 本地分支下拉匹配与既有调用）；
    - `resolve_workspace_repo_targets` 填充逻辑：Worktree 挂载子仓 `base_ref` 优先取 `r.resolved_base_git_ref()`（否则取 `project.resolve_base_branch(repo)` 原始值以保留 `<remote>/<branch>`，如 `"upstream/release/v2"`），`base_branch` 统一经 `normalize_branch_short_name` 存短名；`collect_single_repo_status` 透传 `base_ref` 至 `RepoGitStatus`；
    - 重构 `count_unpushed_commits_fallback(repo_dir: &Path, base_ref: &str) -> usize`（`crates/arbiter-git/src/lib.rs:436-479`）解析优先级：
      1. 若 `base_ref.starts_with("refs/")`：严格只校验 `rev-parse --verify --quiet "{base_ref}^{commit}"`（精准使用 `refs/remotes/upstream/release/v2` 或 `refs/heads/<local>`，不乱回退到错误远端）；
      2. 否则若 `rev-parse --verify --quiet "{base_ref}^{commit}"` 直接成立（覆盖本地短分支及 `<remote>/<branch>` 如 `"upstream/release/v2"`）→ 直接采用 `base_ref`；
      3. 否则校验 `refs/remotes/origin/{base_ref}^{commit}`（**移除**原 `!base.contains('/')` 错误限制，使裸斜杠分支 `"release/v2"` 也能命中 `refs/remotes/origin/release/v2`）；
      4. 否则遍历 `list_repo_remotes(repo_dir)` 查找唯一命中 `refs/remotes/<r>/{base_ref}^{commit}` 的远端引用；均无匹配返回 `0`；
    - 更新 `crates/arbiter-app/src/state.rs:25575-25607`：`statuses` 与 `main_direct_hub_status` 计算 `unpushed_counts` 时传入 `effective_ref = if !st.base_ref.trim().is_empty() { &st.base_ref } else { &st.base_branch }` 调用 `count_unpushed_commits_fallback(&st.repo_path, effective_ref)`；
    - **双向合并推送远端严格不变量（严禁从只读 `base_ref` 反推 `PushToTarget` 远端）**：`WorkspaceRepoTarget.base_ref` / `RepoGitStatus.base_ref` 仅用于只读基准对照与未推送统计。`crates/arbiter-app/src/state.rs:26298-26306` 与 `26860-26875` 初始化与执行 `MergeDirection::PushToTarget` 时，MUST **完整保留现有默认远端逻辑（`Self::default_remote_for_catalog(&catalog)` 优先默认 `origin`）及用户界面显式选择的 `plan.remote`**——**绝不**从 `target.base_ref` 或 `base_origin`（如 `upstream`）自动填入推送远端（避免双远端仓库或存在同名本地分支 `release/v2` 时误向 `upstream` 发起推送）。
- **基准分支规范化、元数据保留与项目级配置入口**：
  - 在 `crates/arbiter-workspace/src/lib.rs` 新增 `pub fn normalize_branch_short_name(raw: &str, repo_dir: Option<&Path>) -> String`：严格剥离 `refs/heads/`、`refs/remotes/<remote>/` 及已知远端前缀（结合 `git remote` 列表及常见 `"origin/"`、`"upstream/"`），**严禁**按首个 `/` 朴素切分，确保 `release/v2`、`hotfix/p0` 等斜杠分支名完好保留。
  - 修复全部 3 处元数据保留点：`scanner.rs`（`preserve_mounted_repo_metadata`）、`worktree_ops.rs`（`add_sub_repos_ex` 回填）与 `worktree_ops.rs`（`remove_sub_repo_with_options`），确保刷盘/增删其他仓时不丢失未动子仓的 `base_branch` 与 `base_origin`。
  - `worktree_ops.rs:406` 与 `deliver_drawer.rs:2791` 保护当前挂载仓 `base_branch`（及 `"preview"`、`"beta"`）不被本地分支回收误删。
  - **项目默认基准分支配置入口（`modals.rs` & `store.rs`）**：扩展「项目协同与规范设置」弹窗（`show_project_spec_settings`）与 `ProjectStore::update_project_spec_settings`，新增「各仓默认基准分支」编辑区（逐仓下拉/输入读写既有 `RootProject.repo_base_branches`，留空代表自动探测），作为 Arbiter 仓库自身普通需求配置默认基准 `preview`、GitFlow 仓库配置 `develop` 的显式配置入口。

---

### 4.2 CI/CD 三通道流水线、公开仓权限模型与 Slug 治理（`.github/workflows/`）

#### 4.2.1 公开仓真实生产权限模型、Fork PR 受控提测入口、旧 `release.yml` 下线与产物绑定
**必须正视公开仓 `zzhao5726/arbiter` 的真实 GitHub 平台边界**（参考 [About rulesets](https://docs.github.com/en/repositories/configuring-branches-and-merges-in-your-repository/managing-rulesets/about-rulesets) 与 [Managing releases in a repository](https://docs.github.com/en/repositories/releasing-projects-on-github/managing-releases-in-a-repository)）：
1. **文件路径 Push Ruleset（Restrict file paths）在 GitHub 中仅适用于私有/内部仓**（Private / Internal，且需 Team/Enterprise 计划），对公开仓（Public）并不生效；且即使在支持路径规则的仓库中，拥有仓库 **`Write` 权限**的成员依然可以直接通过 REST API/UI 创建、编辑或删除 Release；
2. `Workflow permissions = Read-only` 仅是默认值，同仓分支仍可在 YAML 中声明 `contents: write`；Branch/Tag Rulesets 仅保护 Git ref，Immutable Releases 仅锁已公开 Release 资产与 Tag——Draft 与 Release 操作权限取决于仓库角色边界；
3. 现有 `.github/workflows/release.yml:33` 已在 YAML 声明 `contents: write`，未同步旧分支仍可能触发运行。

为此将发布流水线拆分为 `.github/workflows/release-build.yml` 与 `.github/workflows/release-publish.yml`（同步更新 `.github/workflows/ci.yml` 的 `on.pull_request.branches: [main, preview]`），并建立**公开仓可执行落地的角色隔离 + 受控 Fork PR 提测闭环**：

1. **公开仓三层生产权限与提测边界**：
   - **层 1 — 严格最小化 `Write` 成员范围（平台硬权限边界）**：
     - 仓库 `Write` / `Admin` 权限**仅授予仓库 Owner 与极少数受信任核心维护者**；
     - **非维护者 / 普通外部贡献者仅持 `Read` 或 `Triage` 角色，严禁授予 `Write` 权限**——GitHub 平台天然拦截其直接创建/编辑/删除 Release、直接修改 Draft 以及向主仓推分支改写 `.github/workflows/**`；同时将 Fork PR 的 `GITHUB_TOKEN` 平台强制锁定为只读不可提权；
     - 仓库 `Actions → General → Workflow permissions` 设为 `Read-only`；启用 `main`、`preview` 与 `v*` Tag Rulesets（Bypass List 仅限专用发布 GitHub App，不含 `GITHUB_TOKEN` 与 `github-actions[bot]`）及 **GitHub Immutable Releases**。
   - **层 2 — 闭合非维护者合入前双路提测入口（互斥命名空间 + 统一身份与生命周期）**：
     - **路径 A（维护者同仓特性分支）**：维护者向同仓特性分支 `push` 或同分支触发 `workflow_dispatch(channel=test)`，通过互斥命名空间函数生成 **`slug = sanitize_test_slug("branch", branch_name)`（格式 `br-<label>-<fp6>`，例如即使同仓存在名为 `pr-42` 的合法分支，其 `slug` 为 `br-pr-42-<fp6>`）**，经只读 `release-build.yml` → 受保护 `release-publish.yml` 发布 `vNext-test.br-<label>-<fp6>.M`；
     - **路径 B（非维护者 Fork PR 经维护者审阅后受控提测，防 TOCTOU + 全周期统一身份）**：
       1. 普通贡献者向 `preview`（或 Hotfix 至 `main`）提交 **Fork PR `#<N>`**，触发只读 `.github/workflows/ci.yml` 执行编译检查；
       2. 维护者人工审阅 Fork PR 代码确认安全无恶意修改后，从受保护默认分支 **`main`** 手动触发 `release-build.yml` 的 `workflow_dispatch`：传入 **`channel=test`、`pr_number=<PR号>`、`expected_head_sha=<审阅确认的40位SHA>`**（始终加载 `main` 上的工作流定义与打包脚本，绝不执行 Fork 分支 YAML）；
       3. **显式运行身份 `run-name`**：`.github/workflows/release-build.yml` 在顶层声明动态 `run-name`：当 `github.event_name == 'workflow_dispatch' && inputs.pr_number != ''` 时设为 **`Build Test PR #${{ inputs.pr_number }} [${{ inputs.expected_head_sha }}] (test)`**（其余保持默认），确保即使构建仍处于 `in_progress` / `queued`（此时 `workflow_run.head_sha` 是 `main` 的触发时刻 SHA），也能通过 Actions API 的 `display_title` 精确反查绑定 `pr_number` 与固定源码 `expected_head_sha`；
       4. `prepare` 强制校验：① 触发者对仓库具备 `write`/`maintain`/`admin` 权限；② `pr_number` 与 40 位 hex `expected_head_sha` 格式合法；③ 调 GitHub API 核验 PR `#<N>` 处于 `state == 'open'`、基础分支为 `preview` 或 `main`、且 **`pr.head.sha == expected_head_sha`**（若贡献者在审阅后强推偷换代码则立即报错拒绝 TOCTOU 攻击）；
       5. `build` 以 `actions/checkout`（`persist-credentials: false`, `ref: expected_head_sha`）只读编译 3 二进制并打包，生成互斥 PR 命名空间 **`slug = sanitize_test_slug("pr", str(pr_number))`（格式 `pr-<N>-<fp6>`，与同仓 `br-*` 命名空间数学正交零碰撞）**，并在 `build-manifest.json` 写入统一身份字段：`source_kind = "pr"`、`pr_number`、`source_sha = expected_head_sha`、`slug`、`artifact_flavor = "test"`；
       6. `release-publish.yml` 收到该 `workflow_run` 后：独立核验 `workflow_run.head_branch == 'main'`、`workflow_run.path == '.github/workflows/release-build.yml'`、`workflow_run.actor` 为维护者、PR `#<N>` 仍为 `open` 且 `pr.head.sha == build-manifest.json.source_sha`、全部产包符合 `arbiter-test-*` 且 SHA-256 与字节数匹配 → 通过 **`git fetch origin "+refs/pull/${PR_NUMBER}/head:refs/remotes/origin/pr-heads/${PR_NUMBER}"`** 拉取 PR 提交并核验 `== expected_head_sha` 后，由专用发布 App 打 Tag 并发布 `vNext-test.pr-<N>-<fp6>.M` 及在 PR `#<N>` 评论测试版下载提示；**无论该 PR 最终合入（`merged == true`）还是未合入关闭（`merged == false`），`pull_request_target(closed)` 均按唯一 `pr-<N>-<fp6>` 清理全部测试版 Release/Tag 并按 `display_title` 取消同 PR 的 `in_progress`/`queued` 构建；若 PR 随后被重开（Reopen），旧产物已清理且维护者可从 `main` 重新 dispatch 新提交 SHA（单调递增 `M >= run_number` 续发）**。
   - **层 3 — 唯一发布者身份（专用 GitHub App，禁用 `GITHUB_TOKEN` 写发布）**：
     - `.github/workflows/release-publish.yml` 仅从受保护默认分支 `main` 加载定义；写作业 `publish`、`cleanup-test-releases` 与 `reconcile-cleanup` 均绑定 **GitHub Environment `release-publisher`**（Deployment branches policy 设为 **Selected branches → 仅允许 `main`**）；
     - Environment Secrets 仅配置**专用发布 GitHub App**（如 `arbiter-release-publisher[bot]`：`RELEASE_APP_ID` + `RELEASE_APP_PRIVATE_KEY` 现场换取短时 Installation Token，并配置 repository variable `vars.RELEASE_APP_BOT_LOGIN`）。**全仓绝不使用 `GITHUB_TOKEN` 创建/修改/删除 Release 或创建回流 PR**。

2. **旧 `.github/workflows/release.yml` 三步平台级下线办法**：
   - **第一步（立即生效，阻断旧分支）**：本方案合入前后立即执行 **`gh workflow disable release.yml`**——平台级按路径禁用后，**任何未同步 `main` 的历史分支即便仍携带旧 `.github/workflows/release.yml`（含 `contents: write`），推送时也会被平台直接拒绝运行**；
   - **第二步（代码清除）**：在 `main` 上删除 `.github/workflows/release.yml` 并合入 `release-build.yml` + `release-publish.yml`；
   - **第三步（分支对齐）**：通知存量活跃分支合入 `main` 清除旧 `release.yml`，且长期保持旧 workflow 禁用状态。

3. **只读构建工作流 `.github/workflows/release-build.yml`（`name: Build Release Artifacts`）**：
   - 顶层与所有 Job 仅声明 `permissions: { contents: read }`，**不绑定任何 Environment，不引用任何发布 Secrets/App 凭据**；全部 `actions/checkout@v6` 设置 `persist-credentials: false`；`ci.yml` 与 `release-build.yml` 基于 8 Crate 基线编译并自检 `./target/.../arbiter --version`、`./target/.../arbiter-ctl --version` 与 `./target/.../arbiter-pty-host --version`。
   - 触发器：
     - `push.branches`: `["**", "!beta", "!openspec-archive/**"]`
     - `push.tags`: `["v*.*.*"]`
     - `workflow_dispatch`: `channel`（`preview`（默认）|`stable`|`test`）、`bump`（`patch`（默认）|`minor`|`major`，仅 `stable`）、`from_tag`（可选，仅 `stable`）、`legacy_beta_bridge`（boolean，默认 `false`，仅 `main`）、`pr_number`（可选，Fork PR 受控提测，仅 `main` + `channel=test`）、`expected_head_sha`（可选，40 位 SHA，与 `pr_number` 成对校验防 TOCTOU）
   - 仅执行 `prepare` 判定、跨平台只读构建/自检/打包，产出包含全平台包、`SHA256SUMS.txt` 与 **`build-manifest.json`** 的工作流 Artifact。

4. **受保护发布治理工作流 `.github/workflows/release-publish.yml`（`name: Publish & Govern Releases`）**：
   - 触发器：`workflow_run`（`workflows: ["Build Release Artifacts"]`, `types: [completed]`）、`delete: {}`、`pull_request_target: { types: [closed], branches: [main, preview] }`、`schedule: [{ cron: '0 */6 * * *' }]`、`workflow_dispatch`（仅限 `main`：`action: publish | reconcile-cleanup`、`build_run_id` 可选）。
   - **独立来源与产物-运行-提交强绑定校验**（**绝不信任 `build-manifest.json` 自报通道，严禁 checkout 或运行 `head_sha`/产物脚本**）：
     1. 按触发关联 `workflow_run.id` 下载专属 Artifact；
     2. 核验 `workflow_run.path == '.github/workflows/release-build.yml'`、`workflow_run.repository.id == github.repository_id && workflow_run.head_repository.id == github.repository_id` 且 `workflow_run.conclusion == 'success'`；
     3. 核验全部下载文件 SHA-256 及字节数与 `SHA256SUMS.txt`、`build-manifest.json` 一致，且（非 Fork PR 受控模式时）`build-manifest.json.head_sha == workflow_run.head_sha`；
     4. 基于 GitHub 权威上下文独立核验通道准入（见下表）与风味前缀。

| 目标通道 | Tag 格式要求 | `push.branches` / `workflow_dispatch` 权威准入条件 | `push.tags` 权威准入条件 |
| :--- | :--- | :--- | :--- |
| `stable` | `^v\d+\.\d+\.\d+$` | `push` 仅限 `head_branch == 'main'` 且非 `RELEASE_APP_BOT_LOGIN` 触发（`prepare` 以**已公开正式版**作 `latest_stable` 计算基线，递增版本号时跳过远端已占用裸 Tag 名）；`workflow_dispatch(channel=stable)` 仅限从 `main` 触发，来源为 `from_tag`（`v*-preview.*` 且为 `origin/preview` 祖先）或 `origin/preview`，且同时包含 `origin/main` 与 `latest_stable`（已公开正式版） | 目标提交是 `refs/remotes/origin/main` 祖先、包含 `prev_stable`（严格限定**已公开正式版**，未公开/未准入裸 Tag 不作祖先锚点），非 `RELEASE_APP_BOT_LOGIN` 触发且 Tag annotation 不含 `Published-By: release-publish` |
| `preview` | `^v\d+\.\d+\.\d+-preview\.\d+$` | `push` 仅限 `head_branch == 'preview'`；`workflow_dispatch(channel=preview)` 仅限 `head_branch` 为 `preview` 或 `main`，且包含 `latest_stable`（已公开正式版）与前序 `preview` Tag | 目标提交是 `refs/remotes/origin/preview` 祖先、包含 `latest_stable`（已公开正式版）与前序 `preview` Tag，且非 App 递归产物 |
| `test` | `^v\d+\.\d+\.\d+-test\.(?:br\|pr)-[a-z0-9-]+-[0-9a-f]{6}\.\d+$` | ① 维护者同仓非排除特性分支的 `push` 或同分支 `workflow_dispatch(channel=test)`（`slug = sanitize_test_slug("branch", head_branch)`，格式 `br-...`）；② **Fork PR 受控提测**：`workflow_dispatch(channel=test, pr_number, expected_head_sha)` 且 `head_branch == 'main'`、触发者为维护者、PR 开放且 `pr.head.sha == expected_head_sha`、`slug = sanitize_test_slug("pr", str(pr_number))`（格式 `pr-...`） | **拒绝**通过 `push.tags` 手工推送 `test` Tag |
| `legacy_beta_bridge` | `^v\d+\.\d+\.\d+-beta\.1$` | 仅限 `main` 触发的 `workflow_dispatch`，动态解析当前权威已公开正式版 `target_stable_tag = latest_published_stable`（`v<first_core>`，如 `v0.2.3` 或因占名顺延的 `v0.2.4`）生成同核桥接号 **`v<first_core>-beta.1`**，校验 `$SOURCE_REF == refs/tags/${target_stable_tag}^{commit}` 且该桥接 Tag 尚不存在（`prerelease = true, make_latest = false`，一次性/按需迁移桥接） | **拒绝** |

#### 4.2.2 权威身份递归去重、代际删除/清理保护与定时补偿互斥
1. **`release-build.yml` 权威身份即时递归去重（消除时间窗竞态）**：
   - 使用专用 GitHub App（非 `GITHUB_TOKEN`）执行快进 `main` 与推送 Annotated Tag 会触发新的 `push` 事件；而且 App 是**先快进 `main`、再上传 Draft、最后才打 Tag 与公开 Release**——若仅靠 `git tag --points-at HEAD` 或“已有公开 Tag”，在公开前的数十秒上传窗口内抵达的 `main` `push` 必然漏判误触发构建。
   - 因此在 `release-build.yml` 的 `prepare` Job 建立**权威事件身份首要判定 + 兜底双重去重**：
     1. **第一重（权威身份即时跳过，零时间窗）**：当事件为 `push`（含 `push.branches: main` 与 `push.tags: v*.*.*`）时，**首行核验 `github.event.sender.login == vars.RELEASE_APP_BOT_LOGIN && github.event.sender.type == 'Bot'`**（如 `arbiter-release-publisher[bot]`）——由于只有 `release-publish.yml` 持有该专用 App 凭据且该 App 唯一负责快进 `main` 与推 Tag，只要 `sender` 为该发布 App Bot，无论此时 Draft 是否正在上传、Tag 是否已推送、Release 是否已公开，立即输出 `should_build = 'false'` 跳过空构建（人工在 GitHub 网页从 `main` 手动点击 `workflow_dispatch(channel=stable)` 触发者是用户而非 Bot，正常放行）；
     2. **第二重（Tag 注释与已公开提交兜底）**：对 `push.tags` 核验 Tag annotation 不含 `Published-By: release-publish` 且对应提交尚无同通道正式/预览已公开版本指向；对非 Bot 的 `push.branches: main` 仅针对 `HEAD` 已存在**已公开正式版**（不以未准入裸 Tag 为准）跳过；
     3. **纯文档 / `[skip release]` / `preview` 刚切出空推判定**与**大小写保真并发基键 `slug`**（`build` Job 配 `group: ${{ needs.prepare.outputs.build_concurrency_base }}-${{ matrix.name }}`，无顶层 `concurrency`）。

2. **全链路清理防丢、代际安全清理（覆盖 `pull_request_target` 双态与迟到 `delete` 保守跳过）及零接管 Draft 互斥隔离**：
   - **正视 GitHub 并发队列上限**：同组 `cancel-in-progress: false` 最多仅留 `1 running + 1 pending`，第 3 个任务会挤掉排队中的旧清理任务。因此即时清理与同 `slug` `publish` 共用 `arbiter-publish-test-${slug}`，并配合以下双补偿机制 + **零接管 Draft 彻底免疫竞态**：
     - **补偿 A（发版顺带跨通道清理）**：每次 `preview` / `stable` 发版后补偿清理已合入/已删分支及已关闭 PR 的测试版（遵循下方互斥规则）；
     - **补偿 B（`reconcile-cleanup` 定时/手动巡检 + 每次尝试无条件重建独占 Draft + 尝试级不可变状态核验）**：
       1. **每次尝试均创建全新独占 Draft ID（统一覆盖全新 Run、`build_run_id` 重跑与 GitHub 原生 Re-run）**：GitHub 原生 Re-run 会保持 `github.run_id` 不变、仅递增 `github.run_attempt`（并将顶层 `/runs/{run_id}` 从 `completed` 变回 `in_progress`）。因此 `release-publish.yml` 在持组锁 `arbiter-publish-*` 后，**无论当前尝试源于何种触发方式，都无条件先删除 `$TAG` 下所有已存 Draft（不比较旧 `run_id` 是否不同，遇 `404` 视为幂等成功）**，随后全新创建独属于本次 `(publish_run_id = ${{ github.run_id }}, publish_run_attempt = ${{ github.run_attempt }})` 的新 Draft ID，并在正文写入：`<!-- arbiter-draft-meta: slug=<slug> tag=<TAG> publish_run_id=<github.run_id> publish_run_attempt=<github.run_attempt> build_run_id=<id> created_utc=<utc_iso8601> -->`——**彻底消除跨尝试/原生 Re-run 对旧 Draft ID 的接管复用**；
       2. **`reconcile-cleanup` 尝试级不可变核验**：巡检遇到 `draft == true` 条目时，解析其 `publish_run_id = R_old`、`publish_run_attempt = A_old` 与 `created_utc`，直接查询尝试级不可变端点 **`GET /repos/{repo}/actions/runs/{R_old}/attempts/{A_old}`**（特定 attempt 一旦完成即永久保持 `status == "completed"`，不会被同 `R_old` 的原生 Re-run `A_old + 1` 回写状态）：仅当 **`attempt.status == "completed"` 且 `now - created_utc > 24h`**（或非 App 毒化 Draft）时才删除该 `draft_id`（遇 `404` 幂等跳过）——即便巡检在「查询 `A_old` 为 completed 后、调用 DELETE 前」恰好启动原生 Re-run（`A_old + 1`）或新 dispatch `R_new`，新尝试均无条件新建自身专属 Draft ID 而绝不触碰 `draft_id(R_old, A_old)`，从根源实现零竞态；
       3. `reconcile-cleanup` 巡检已公开 `test` Release 时：若 `kind == "pr"`，调 `GET /repos/{repo}/pulls/<N>` 获取实时状态与 `closed_at`——**仅当实时 `state == "closed"` 且捕获到有效 `closed_at` 时**，才按下方「实时状态复核 + `closed_at` 代际上界」执行清理并在删除前二次复核 PR 仍未重开；若 `kind == "branch"`，执行 `git ls-remote --heads` 仅在分支明确不存在且无活跃 `publish` 时清理。
   - **完整代际安全规则（正视 `delete` Webhook 无时间/旧 SHA 约束，覆盖 Fork PR 关闭→快速重开且 SHA 不变与 `pull_request_target(closed)` 双态）**：
     - 每次发布 `test` 版本在 Release 正文写入权威自证元数据（含 GitHub 可信构建创建时间 `build_created_at = workflow_run.created_at`）：`<!-- arbiter-test-meta: kind=<pr|branch> pr=<N|none> branch=<orig_branch> slug=<slug> source_sha=<sha> build_run_id=<run_id> build_created_at=<workflow_run_created_at_utc> publish_run_id=<github.run_id> publish_run_attempt=<github.run_attempt> published_at=<utc_iso8601> -->`，Tag 固定指向 `source_sha`；
     - **场景 1（`pull_request_target(closed)` — 覆盖 `merged == true | false` 与「关闭后快速重开且 SHA 未变」防误删）**：
       - **Fork PR 命名空间（`pr-<N>-<fp6>`，任意 `merged == true | false`）**：无论是 `pull_request_target(closed)` 还是 `reconcile-cleanup`，在执行任何删除或取消前必须先执行两道硬校验：
         1. **执行期实时状态门禁**：调用 `GET /repos/{repo}/pulls/<N>`——**若此时 `pr.state != "closed"`（说明旧关闭事件排队期间 PR 已被重开）或缺失 `pr.closed_at`，立即放弃本次关闭清理并在 `$GITHUB_STEP_SUMMARY` 记录「PR 已重开，保守跳过旧关闭事件清理」**；
         2. **GitHub 可信时间戳代际上界（防并发与重开前后同 SHA 串代）**：锁定 `closed_at = pr.closed_at`：
            - **取消运行**：遍历 `release-build.yml` 中 `in_progress`/`queued` 且 `display_title` 匹配 `^Build Test PR #<N> \[([0-9a-f]{40})\]` 的运行，**仅取消 GitHub 签发时间满足 `run.created_at <= closed_at` 的旧代际构建**（重开后触发的新构建即使 SHA 仍为旧提交 `S1`，其 `run.created_at` 必严格大于 `closed_at`，绝不被旧关闭事件或巡检误取消）；
            - **删除 Release/Tag**：核对每条 `v*-test.pr-<N>-<fp6>.*` 的可信构建时间 `build_created_at`（取自 `arbiter-test-meta` 并可用 `GET /actions/runs/{build_run_id}` 交叉校验）——**仅当确定存在且满足 `build_created_at <= closed_at` 时才删除**；若缺少 `build_created_at`/`build_run_id` 证据或 `build_created_at > closed_at`，**一律保守保留**；在 `reconcile-cleanup` 删除前再次调用 `GET /pulls/<N>` 确认 `state == "closed" && closed_at == captured_closed_at`；
            - 若 PR 确实维持关闭或后续正常重开后维护者从 `main` 触发新 `expected_head_sha`（或不变 SHA `S1`），均以新构建时间戳干净递增续发（`M >= run_number`）；
       - **同仓特性分支命名空间（`br-<label>-<fp6>`）**：仅在 `merged == true` 时提取 `pr_head_sha`，删除满足 `tag_sha == pr_head_sha || is_ancestor(tag_sha, pr_head_sha)` 的旧代际测试版，并取消 `run.head_sha == pr_head_sha || is_ancestor(run.head_sha, pr_head_sha)` 的同仓在途构建（保留分支合入后新推提交完整保留；未合入关闭 `merged == false` 时若分支仍在则保留，待分支删除再清理）。
     - **场景 2（`delete` 事件迟到且分支同名重建 — 缺证据保守跳过）**：
       - 严格遵循 GitHub `delete` Webhook 契约（payload 仅含 `ref`、`ref_type`、`pusher_type` 与 `sender`，**不包含删除事件时间戳或旧分支 SHA，且 Actions 排队/到达时间无法代表真实删分支时刻、`Release.created_at` 若随 Git 对象时间语义变化亦不可靠**）；
       - 进入 `arbiter-publish-test-${slug}` 组后现场执行 `git ls-remote --heads origin "refs/heads/${orig_branch}"`：
         - **若分支已不存在（输出为空）** → 确认远端分支确已删除，全量清理 `v*-test.<slug>.*` 与同分支在途构建；
         - **若分支当前已重新存在（捕获到非空 `remote_head_sha`，说明旧 `delete` 抵达前开发者已重建同名分支）** → **由于缺失可核验的旧删除 SHA/代际分界证据，必须采取保守策略：跳过任何破坏性删除与取消操作（绝不使用不可靠时间启发式去猜 `is_ancestor` 或强制删除）**，在 `$GITHUB_STEP_SUMMARY` 记录“同名分支已存在，迟到 delete 保守跳过”，由新分支后续构建自动滚动保留最新 2 个测试版，并在最终合入或不再重建删除时一次性清净！

**Tag 正则与互斥命名空间清洗算法 `sanitize_test_slug(kind, key)`**（互斥隔离 `br-` / `pr-` + 大小写指纹 + SemVer/`dpkg-deb` 合规）：
- 正式版：`^v(\d+)\.(\d+)\.(\d+)$` → `stable`
- 预览版：`^v(\d+)\.(\d+)\.(\d+)-preview\.(\d+)$` → `preview`
- 测试版：`^v(\d+)\.(\d+)\.(\d+)-test\.((?:br|pr)-[a-z0-9-]+-[0-9a-f]{6})\.(\d+)$` → `test`
- 一次性桥接及历史兼容：`^v(\d+)\.(\d+)\.(\d+)-beta\.(\d+)$`

```python
def sanitize_test_slug(kind: str, key: str) -> str:
    # kind in {"branch", "pr"}; 互斥前缀 br- / pr- 从数学结构上彻底隔离同仓分支(如分支名恰为 "pr-42")与 Fork PR(#42)
    assert kind in ("branch", "pr")
    fp = hashlib.sha256(f"{kind}:{key}".encode("utf-8")).hexdigest()[:6]
    if kind == "pr":
        pr_num = re.sub(r"[^0-9]+", "", str(key))
        assert pr_num
        return f"pr-{pr_num}-{fp}"
    raw = key.strip().lower()
    label = re.sub(r"[^a-z0-9]+", "-", raw).strip("-") or "main"
    label = label[:18].rstrip("-") or "main"
    return f"br-{label}-{fp}"
```

#### 4.2.3 「提交 ↔ 版本」双向去重、两阶段幂等发布与 `/releases/latest` 校验
在受保护的 `release-publish.yml` 串行并发组内按**两阶段幂等状态机**执行：

1. **发布前权威新鲜度、「提交 ↔ 版本」双向去重与在途拦截**（先 `git fetch origin --tags --force main` 及所需分支）：
   - **双向去重校验（防止同版本多提交与同提交换号重发）**：
     1. **版本 → 提交**：若远端 `refs/tags/$TAG` 已存在且指向**不同** commit → 立即报错中止（严禁同名 Tag 改指）；
     2. **提交 → 版本**：对 `stable` 通道遍历全部**已公开正式版**（`draft == false && prerelease == false` 且 `tag_name` 匹配 `^v\d+\.\d+\.\d+$`），若发现任意 `published_tag != $TAG` 已指向同一 `$SOURCE_REF^{commit}` → **立即报错中止**（禁止同一提交已发正式版后换个版本号再次重复发布；未公开/被拒残留的裸 Tag 不参与此拦截；`legacy_beta_bridge` 作为唯一动态迁移桥接白名单，显式豁免对当前最新已公开正式版 `v<first_core>` 同一提交发布同核 `v<first_core>-beta.1`）；对 `preview` 通道同理禁止同一提交换号重发 `v*-preview.*`。
   - **两阶段幂等判定**：检查 `refs/tags/$TAG` 是否已指向同一 `$SOURCE_REF` 且对应**已公开** Release（`draft == false`）的全部平台资产与 `SHA256SUMS.txt` 完整匹配——若命中，置 **`already_published = true`**，**绝不提前 `exit 0` 跳过后续治理**，而是跳过阶段 1 的上传/推 Tag/公开步骤并直接流转至阶段 2 继续执行回流 PR 与清理补偿！
   - **`test` 通道 3 重拦截**（`already_published == false` 时）：① 同仓模式校验 `ls-remote --heads` 存在与追推纯文档判定；**Fork PR 受控模式**复核 PR `#<N>` 仍为 `open` 且 `pr.head.sha == expected_head_sha`，并显式 **`git fetch origin "+refs/pull/${PR_NUMBER}/head:refs/remotes/origin/pr-heads/${PR_NUMBER}"`** 核验取回 SHA 与 `expected_head_sha` 严格相等（作 `$SOURCE_REF`）；② 同仓模式 `head_sha` 已是 `origin/preview` 或 `origin/main` 祖先跳过；③ 匹配已合并 PR `pr.head.sha` 祖先跳过。
   - **`preview` / `stable` 演进校验与「正式版单调演进与最新不回拨门禁（Stale Stable Gate）」**：
     - **`preview` 校验**：校验 `$SOURCE_REF` 包含远端最新**已公开正式版（`max_published_stable`）**；
     - **`stable` 单调演进与最新不回拨门禁（Stale Stable Gate，持 `arbiter-publish-stable` 串行锁期间执行，严格仅以已公开正式版为锚点）**：对**每一例尚未公开的 `stable` 候选**（`channel == "stable" && already_published == false`，全覆盖普通 `main` push 的 `workflow_run`、手工 `vX.Y.Z` Tag、`workflow_dispatch(channel=stable)`、GitHub 原生 Re-run 以及 `workflow_dispatch(build_run_id)` 补跑）：
       1. 拉取权威远端状态（`git fetch origin --tags --force main`），通过分页 `GET /repos/{repo}/releases?per_page=100`（沿 `Link: rel="next"` 翻页）筛出全部**已公开正式版**（`draft == false && prerelease == false` 且 `tag_name` 匹配 `^v\d+\.\d+\.\d+$`）得最大语义版本号 `max_published_stable`，并调用 `GET /repos/{repo}/releases/latest` 获取 `current_latest_tag`（若 HTTP 200 且匹配 `^v\d+\.\d+\.\d+$`）。**硬性不变量：未公开或未经准入/被拒后仍残留在远端的 `vX.Y.Z` 裸 Tag（例如手工推送到未合入特性提交并被工作流拒绝的 `v0.2.3` 裸 Tag）严禁作为正式版本基准或祖先锚点，否则会反过来阻断后续 `main` P0 Hotfix；仅候选自身的 `$TAG` 保留「同提交幂等 / 异提交拒绝」校验**；
       2. 对 `{max_published_stable, current_latest_tag}` 中的每一项非空已公开参考版本 `ref_tag != $TAG`，候选 `$TAG` **MUST 同时满足**：① **`semver($TAG) > semver(ref_tag)`**，且 ② **`git merge-base --is-ancestor "refs/tags/${ref_tag}^{commit}" "$SOURCE_REF"`**；
       3. 任一核验不通过 → **立即判定为过时正式版构建并报错中止（exit non-zero，跳过阶段 1 与阶段 2）**：绝不创建或公开 Release、绝不推 Tag、绝不快进 `main`、绝不调用 `PATCH make_latest=true`、绝不将 `/releases/latest` 回拨到旧版本，并在 `$GITHUB_STEP_SUMMARY` 记录已存在更新的已公开正式版；
       4. `prepare` 在基于 `max_published_stable` 自动递增正式版号时，若目标 Tag 名已被远端裸 Tag（含历史被拒手工 Tag）占用，则继续顺延 `patch` 跳过已占用 Tag 名（如已公开 `v0.2.2`、远端存在被拒残留裸 Tag `v0.2.3`，则 `main` Hotfix 分配 `v0.2.4` 且祖先锚点仅校验 `is_ancestor(v0.2.2, source_ref)`）；仅当通过上述 Stale Stable Gate 且 `sync_main == "true"` 时，进一步校验 `git merge-base --is-ancestor "refs/remotes/origin/main" "$SOURCE_REF"` 后由专用发布 App 执行非强制快进 `git push origin "${SOURCE_REF}:refs/heads/main"`（若 `already_published == true` 则跳过阶段 1 与本门禁，允许阶段 2 幂等补偿回流 PR 与清理）。

2. **阶段 1：零接管 Draft-First（全尝试重建）+ 同提交 Tag 幂等断点续传 + `/releases/latest` 校验**（仅 `already_published == false` 执行）：
   - **每次尝试无条件创建全新 Draft Release**（`draft: true`、`target_commitish: "$SOURCE_REF"`、规范 `name`、`body`（含带 `publish_run_id` 与 `publish_run_attempt` 的 `arbiter-draft-meta` 及含 `build_created_at` 与 `published_at` 的 `arbiter-test-meta`）、`prerelease`；不传递也不从 Draft 响应回读 `make_latest`）：
     - 若 `$TAG` 下已存在任意未公开历史 Draft（不论来自前次失败 `build_run_id` 重跑、同 `run_id` 的 GitHub 原生 Re-run 前一次 `run_attempt`、或非 App 毒化 Draft）→ **无条件一律删除全部既有 Draft（`404` 幂等）后新建独属于本次 `(publish_run_id = github.run_id, publish_run_attempt = github.run_attempt)` 的全新 Draft ID**，绝不复用或接管旧 Draft，确保与 `reconcile-cleanup` 零竞态；
   - 上传全平台包与 `SHA256SUMS.txt`，向 API 回读核验当前独占 Draft 的资产数量、文件名、字节数、`asset.id` 及 `name`/`body`/`prerelease` 完整一致；
   - **同提交已推 Tag 幂等续传（仅在通过前置 Stale Stable Gate 后执行；覆盖「Tag 已推、PATCH 公开前故障」恢复，严禁放行过时正式版）**：在推 Tag 前检查远端 `git rev-parse --verify --quiet "refs/tags/${TAG}^{commit}"`（此时已由步骤 1 确认不存在更新的已公开正式版，因此同提交 Tag 跳过仅解决「仍为当前最新未公开正式版」的重打 Tag 幂等问题，绝不可能将 `/releases/latest` 回拨至历史正式版）：
     - 若已存在且指向**不同** commit → 立即报错中止（拒绝同名 Tag 改指）；
     - 若已存在且指向**完全相同** `$SOURCE_REF^{commit}`（例如前次尝试或前一次 `run_attempt` 已成功推送 `$TAG`，但在随后 `PATCH` 公开前中断）→ **跳过 Tag 创建与 `git push refs/tags/$TAG`**，打印幂等恢复日志并直接进入下一步 `PATCH` 公开；
     - 若不存在 → 由发布 App 创建并推送含固定去重注释的 Annotated Tag `$TAG`（`Published-By: release-publish`、`Build-Run-Id: <workflow_run_id>`）；
   - 执行 **`PATCH /repos/{repo}/releases/{new_draft_id}`** 一次性公开并表达 `make_latest` 意图：
     ```json
     {
       "draft": false,
       "make_latest": "<true (仅stable) | false (preview/test/legacy_beta_bridge)>"
     }
     ```
     （Immutable Releases 立即永久锁定该 Tag 与全部资产）；
   - **公开后权威 `/releases/latest` 验证**：立即调用 `GET /repos/{repo}/releases/latest`（含短暂 2 次重试适配主从延迟）：
     - 若 `channel == "stable"` 且 `make_latest == "true"` → 校验返回 `tag_name == $TAG`（并同时核验已公开 Release 的 `prerelease == false`）；
     - 若为 `preview`/`test`/`legacy_beta_bridge` → 校验返回 `tag_name != $TAG`（确认未意外污染桌面端默认 `Stable` 最新版指向！）。

3. **阶段 2：Release 后置治理与幂等补偿**（无论本次新发布或 `already_published == true` 重跑均必执行）：
   - **`test` 保留最新 2 个**：按同 `slug` 匹配已公开 `v*-test.<slug>.*` Release 降序保留最新 2 个，删更早 Release 与 Tag；
   - **`preview` / `main` 发版后清理补偿**：清理已合入测试版，并执行跨 `slug` 残留测试版补偿（遵循删前活跃 `publish` 与 Draft 互斥复核）；
   - **正式版 Hotfix `main -> preview` 回流 PR 幂等创建/补偿**：若 `channel == "stable"` 且 `! git merge-base --is-ancestor "$SOURCE_REF" "refs/remotes/origin/preview"`，检查是否已有开放状态的 `main -> preview` 回流 PR——无则由发布 App 幂等创建并标注必须使用 `Create a merge commit`（权限受限时写 `$GITHUB_STEP_SUMMARY` 警告）。
   - **Fork PR 评论回写**：若为 Fork PR 受控提测，发布 App 在 PR `#<N>` 评论本次生成的测试版版本号、下载链接与验收提示。

---

### 4.3 跨平台双风味打包与图标生成规范（`scripts/`，对齐 8 Crate `arbiter-pty-host` 基线）

`scripts/package-app.sh` 扩展为接收第 4 可选参数 `VARIANT="${4:-${ARBITER_APP_VARIANT:-standard}}"`（自动规范化为 `standard` 或 `test`；若 `TAG` 含 `-test.` 且未显式指定则自动识别为 `test`），并在所有平台与双风味中**完整打包 `arbiter`、`arbiter-ctl` 与 `arbiter-pty-host` 三个核心二进制**。`scripts/gen_icon.py` 新增 `--badge test` 可选参数，在主图右下角叠加橙红色 `TEST` 角标。

| 平台与属性 | `standard` 风味（正式版 / 预览版） | `test` 风味（测试版） | 冲突防线与关键约束 |
| :--- | :--- | :--- | :--- |
| 资产文件前缀 | `arbiter-${TAG}-${PLATFORM}.*` | `arbiter-test-${TAG}-${PLATFORM}.*` | 更新器与 `release-publish.yml` 严格按风味校验前缀 |
| **macOS** `.app` 与内部二进制 | `Arbiter.app/Contents/MacOS/{arbiter, arbiter-ctl, arbiter-pty-host}` | `Arbiter Test.app/Contents/MacOS/{arbiter, arbiter-ctl, arbiter-pty-host}` | 可同时存在于 `/Applications/` 且各自同目录 `sync_pty_host_binary` 互不干扰 |
| **macOS** `CFBundleIdentifier` | `io.github.arbiter.desktop` | `io.github.arbiter.desktop.test` | macOS 偏好、权限与 LaunchServices 完全独立 |
| **macOS** 显示名称 / DMG 卷名 | `Arbiter` / `Arbiter ${TAG}` | `Arbiter Test` / `Arbiter Test ${TAG}` | `CFBundleShortVersionString` / `CFBundleVersion` 均剥离 `-*` 后缀（`BUNDLE_VERSION=${VERSION%%-*}`） |
| **Linux** `.deb` `Package:` | `arbiter` | `arbiter-test` | `dpkg -i` 可双包并行安装 |
| **Linux** 二进制安装路径（含 `tar.gz`） | `/usr/bin/arbiter` + `/usr/bin/arbiter-ctl` + `/usr/bin/arbiter-pty-host` | `/opt/arbiter-test/arbiter` + `/opt/arbiter-test/arbiter-ctl` + `/opt/arbiter-test/arbiter-pty-host` + 软链 `/usr/bin/arbiter-test -> /opt/arbiter-test/arbiter` | **核心防线**：`/proc/self/exe` 解引用软链后 `current_exe().parent()` 为 `/opt/arbiter-test`，使 `sync_arbiter_ctl_binary` 与 `sync_pty_host_binary` 精确拷贝测试版 CLI 与 PTY-Host，且彻底避免 `/usr/bin/arbiter-ctl` 与 `/usr/bin/arbiter-pty-host` 文件冲突 |
| **Linux** Desktop 与图标 | `arbiter.desktop` (`Name=Arbiter`, `StartupWMClass=arbiter`) | `arbiter-test.desktop` (`Name=Arbiter Test`, `Icon=arbiter-test`, `StartupWMClass=arbiter-test`) | 配合 `main.rs` 按风味设置 GPUI `WindowOptions::app_id` 实现任务栏图标分离 |
| **Linux** `DEBIAN/control` `Version` | `${VERSION/-/~}`（如 `0.2.3~preview.1 < 0.2.3`） | `${VERSION/-/~}`（如 `0.2.3~test.slug.1`） | 解决 `dpkg` 将 `-` 视作 Debian revision 导致转正升 `0.2.3` 被误判降级的问题 |
| **Windows** 安装路径、`.zip` 与 NSIS | `$LOCALAPPDATA\Programs\Arbiter\{Arbiter.exe, arbiter-ctl.exe, arbiter-pty-host.exe, arbiter.ico}` | `$LOCALAPPDATA\Programs\Arbiter Test\{ArbiterTest.exe, arbiter-ctl.exe, arbiter-pty-host.exe, arbiter-test.ico}` | `.zip` 与 NSIS（含安装/卸载段）同步携带全部 3 个 `.exe`；`InstallDir` 确定，支持 `/S` 静默旁路安装至独立目录；快捷方式分别为 `Arbiter.lnk` 与 `Arbiter Test.lnk` |

---

### 4.4 桌面端自更新器、全平台保活重启与跨上限续探测（`updater.rs`、`state.rs`、`modals.rs`、`main.rs`）

#### 4.4.1 接口与核心数据结构（`crates/arbiter-app/src/updater.rs`）

```rust
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ReleaseChannel {
    #[default]
    Stable,
    #[serde(alias = "beta")]
    Preview,
    Test,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InstallMode {
    /// 替换当前运行的自身应用（Standard 升级 Stable/Preview，或 Arbiter Test 升级自身）
    ReplaceSelf,
    /// 从 Standard 本体折叠菜单旁路安装独立 Arbiter Test（不覆盖且不退出当前本体）
    InstallSideBySideTest,
}

#[derive(Debug, Clone)]
pub enum InstallOutcome {
    /// macOS ReplaceSelf 原子替换 .app 完成：此时提交 updater.json 并通过 PendingExitIntent::UpdateRelaunch 无损保活重启
    ReplacedReadyToRelaunch { target_path: PathBuf },
    /// Windows ReplaceSelf 命中 *-setup.exe 或 *.zip（安装目录解析可写）：保持 v0.2.2-beta.1 保活重启能力，
    /// 点击重启更新前写 updater-pending.json 并走 PendingExitIntent::UpdateRelaunch -> relaunch-update.ps1
    WindowsRelaunchReady { pkg_path: PathBuf },
    /// macOS / Windows (setup.exe /S) 旁路安装 Arbiter Test 完成：本体配置不变，展示「立即启动 Arbiter Test」
    SideBySideInstalled { app_path: PathBuf },
    /// Linux (.deb / .tar.gz)，或 Windows 旁路仅命中 .zip / 安装目录不可写降级：非旁路时写 updater-pending.json，展示手工指引且不强退
    ManualPackageReady {
        pkg_path: PathBuf,
        install_cmd: String,
        hint: String,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PendingInstallIntent {
    pub target_tag: String,
    pub target_version: String,
    pub target_channel: ReleaseChannel,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_test_slug: Option<String>,
    pub created_at: i64,
}

#[derive(Debug, Clone)]
pub struct TestBranchReleaseSummary {
    pub slug: String,
    pub latest_tag: String,
    /// 保留该 slug 全量降序候选 Tag（不再硬截断前 5 个），支持跨上限按批续探测可安装版本
    pub candidate_tags: Vec<String>,
    pub next_probe_offset: usize,
    pub core: (u64, u64, u64),
    pub seq: u64,
    pub published_at: String,
    pub body: String,
    pub matched_asset: Option<ReleaseAssetInfo>,
    pub sha256_asset: Option<ReleaseAssetInfo>,
    pub detail_hydrated: bool,
}
```
在 `ReleaseCheckResult`（及 `TestReleaseListResult`）新增可观测截断与续探测契约字段：`pub skipped_incomplete_count: usize`、`pub probe_truncated: bool`、`pub next_probe_cursor: Option<usize>`、`pub truncation_reason: Option<String>`。

**Tag 解析结构与方法**：
- 将 `parse_release_tag` 扩展为返回 `Option<ParsedReleaseTag>`，覆盖 3 类合法格式：
  1. `vX.Y.Z` → `ParsedReleaseKind::Stable`
  2. `vX.Y.Z-preview.N` → `ParsedReleaseKind::Preview(N)`
  3. `vX.Y.Z-test.<slug>.M` → `ParsedReleaseKind::Test { slug, seq: M }`
- **历史 `vX.Y.Z-beta.N` 迁移桥接兼容性与错过窗口升级路径**：`parse_release_tag` 对 `-beta.N` 返回 `None`（不作为目标预览/测试线展示）；但在 `CURRENT_VERSION` 运行于动态迁移桥接版 **`v<first_core>-beta.1`**（对齐首个实际公开三通道正式版核心，例如 `0.2.3-beta.1` 或因裸 Tag 占名顺延时的 `0.2.4-beta.1`）时，自身风味仍为 `AppFlavor::Standard`、`load_updater_config()` 保持 `Preview`、且 `check_ancestry_update_gate` 正常拼接 `v<first_core>-beta.1...{target}` 放行升级至 `v<next_core>-preview.1+`（如 `v0.2.4-preview.1+` 或 `v0.2.5-preview.1+`，以及同提交 `v<first_core>` `identical`）。**错过桥接窗口降级路径**：由于存量旧版 `v0.2.2-beta.1`（`updater.rs:331-363`）在 `Beta` 通道下仅检索与当前 `latest_stable_core` 完全同核的 `-beta.N`，一旦后续发布更新的正式版 `v<later_core>`（如 `v0.2.5`）且未再为 `v<later_core>` 补发 `-beta.1`，停留在旧 `Beta` 通道的用户将看到「当前正式版 v<later_core> 暂无测试版」；此时支持三条兜底升级路径：① **旧版内切 `Stable` 在线升级**（`v0.2.2-beta.1` 的 5 提交已合入 `main` 祖先链，切 `Stable` 命中 `/releases/latest` 返回 `ahead` 直升最新正式版，升级后可切回 `Preview`）；② **手动覆盖安装新版**（无 `updater-pending.json` 时首启自动将 `"channel": "beta"` 迁移为 `Preview` 且绝不覆盖回 `Stable`）；③ **维护者按需补桥**：必要时可从 `main` 对当前 `latest_published_stable` 再触发一次 `workflow_dispatch(legacy_beta_bridge=true)` 补发同核 `v<later_core>-beta.1`。
- 导出辅助函数 `current_test_slug() -> Option<String>`：从 `CURRENT_VERSION` 解析 `-test.<slug>.<seq>` 提取 `<slug>`。

#### 4.4.2 跨上限续探测、门禁规则、Windows 保活重启与偏好对账分离

1. **高吞吐分页扫描 + `matching-refs` 跨上限续探测（绝不固定截断后静默误报）**：
   - 定义统一可安装性判定 `is_installable_release_for_platform(rel, expected_flavor, mode) -> bool`：要求 `!rel.draft` 且 `pick_platform_asset_for_platform(&rel.assets, expected_flavor, mode).is_some()`（按 `AppFlavor` 校验前缀）；
   - 新增 `fetch_matching_v_tags(repo)` 调用 `GET /repos/{repo}/git/matching-refs/tags/v`，并结合 `GET /repos/{repo}/releases?per_page=100` 沿 `Link: <...>; rel="next"` 批量扫描已公开且含本平台资产的完整 Release，消除固定 5/10 个 Tag 探测上限导致的连续部分发布遮蔽：
     - **`Stable` / `Preview`（支持 `probe_cursor: usize` 续探测）**：
       1. **`Stable`**：优先查 `GET /repos/{repo}/releases/latest`；若 404、`draft` 或缺本平台 `arbiter-*` 资产，先从 `/releases?per_page=100` 翻页扫描直接命中最高可用正式版（1 次分页即可跨越数十个未公开/残缺条目）；若翻页保护窗口内仍未命中，再对 `matching-refs` 降序 `Stable` 候选从 `probe_cursor` 起按批（每批 10 个，单轮单查预算上限 30 次且检测 `X-RateLimit-Remaining > 5`）逐个请求 `/releases/tags/{tag}` 续探测；
       2. **`Preview`**：先通过上述 `Stable` 检索确定 `latest_stable_core`（避免孤立正式 Tag 误抬高基线遮蔽 Preview），再按同一「`/releases?per_page=100` 批扫 + `matching-refs` 按批续探测」机制从 `core > latest_stable_core` 中跳过 404 / `draft` / 缺资产条目，命中首个完整预览版；
     - **`Test` 单线追踪（`check_latest_test_release(target_slug, probe_cursor)`）**：从 `matching-refs` 收集该 `slug` **全量**降序 `candidate_tags`，先匹配已翻页 `/releases?per_page=100` 窗口中的完整发布，未命中再从 `probe_cursor` 按批跨上限请求 `/releases/tags/{tag}` 直到命中首个可安装测试版；
     - **非静默可观测截断契约**：若任一通道触及单轮请求预算或 `X-RateLimit-Remaining <= 5` 保护线仍未找到完整版本，**严禁静默返回「已是最新」或「暂无可用版本」**，必须返回 `probe_truncated = true`、`skipped_incomplete_count`、`next_probe_cursor = Some(next_idx)` 与明确中文 `truncation_reason`，弹窗显式展示警示语与 **「继续探测更早版本」** 按钮（携带 `next_probe_cursor` 接着续查）；
     - **`Test` 全量列表（`list_test_releases()`）**：由 `matching-refs` 按 `slug` 聚合全部降序 `candidate_tags`；沿 `Link` 翻页请求 `/releases?per_page=100`（上限 10 页，全部 `slug` 已补齐或无下一页早停），补水采纳首个满足 `is_installable_release_for_platform` 的最高可用版本；冷门老线点击详情或安装时按 `candidate_tags` 支持分批续查到首个可安装版本。

2. **门禁规则矩阵**：

| 当前应用风味 | 操作场景 | 目标类型 | 门禁校验逻辑 | 安装模式 (`InstallMode`) |
| :--- | :--- | :--- | :--- | :--- |
| `Standard` | 检查或切换 `Stable` / `Preview` | 主线版本 | 调 `check_ancestry_update_gate`（`compare/v{cur}...{target}` 仅放行 `ahead`/`identical`，阻断 Hotfix 窗口期 `preview` 回退） | `ReplaceSelf` |
| `Standard` | 折叠入口「安装需求测试版」 | 任意需求测试版 | **豁免** `compare` 祖先校验；强制校验资产名含 `arbiter-test-` 前缀 | `InstallSideBySideTest` |
| `Test` | 跟踪同需求线新构建 | 同 `slug` 新版 | 比较目标 `(core, seq)` 是否严格大于当前编译期 `(core, seq)`（支持无视 rebase/force-push 导致的 `diverged` 分叉）；若相等则无更新 | `ReplaceSelf` |
| `Test` | 更新弹窗切换跟踪其他需求测试线 | 跨 `slug` 新线 | 豁免同线序列阻断与 `compare` 校验，允许跨需求测试线切换安装 | `ReplaceSelf` |

3. **资产前缀校验、Windows 事务性三二进制全量备份回退与偏好对账分离**：
   - `pick_platform_asset_for_flavor(assets, expected_flavor, mode)`：`Standard` 要求以 `arbiter-` 开头且不以 `arbiter-test-` 开头；`Test` 要求以 `arbiter-test-` 开头；Windows 平台优先匹配 `*-setup.exe` / `*.exe`，次选 `*.zip`。
   - **保留并加固 `WINDOWS_RELAUNCH_SCRIPT` 与 `PendingExitIntent::UpdateRelaunch`（三二进制原子边界 + 整套回退）**：
     - 将 `crates/arbiter-app/src/updater.rs` 中 `WINDOWS_RELAUNCH_SCRIPT` 参数化，新增必填参数 **`[Parameter(Mandatory = $true)][string]$TargetExeName`**（`AppFlavor::Standard` 传 `"Arbiter.exe"`，`AppFlavor::Test` 传 `"ArbiterTest.exe"`）。
     - **更新前完整快照备份**：等待旧进程 `$OldPid` 退出后、写入任何目标文件之前，脚本先创建临时备份目录 `%TEMP%\arbiter-update-backup-<pid>`，将 `$installDir` 中现存全部核心二进制与图标（`$TargetExeName`、`arbiter-ctl.exe`、`arbiter-pty-host.exe` 及可选图标文件）**完整备份**。
     - **事务性覆盖与零混杂回退**：
       - `.zip` 路径：先解压至独立暂存目录并校验暂存目录中 `$TargetExeName`、`arbiter-ctl.exe`、`arbiter-pty-host.exe` 三件套齐全；再逐个覆盖至 `$installDir`（单文件占用时最多 5 次重试）；**任一二进制覆盖失败立即中止，立即将备份目录中全部 3 个旧二进制完整还原回 `$installDir`**；
       - `*-setup.exe` NSIS 路径：执行静默安装（最多 5 次重试），核验退出码为 `0` 且 `$installDir` 下 3 个核心二进制均完整存在且时间戳/哈希已刷新；若退出码非 `0` 或仅部分覆盖，同样**立即从备份目录整套还原全部 3 个旧二进制**；
       - **严格匹配拉起**：只有整套覆盖成功才拉起新版 `$TargetExeName`；若整套还原至旧版，才拉起**已验证还原完整的旧版 `$TargetExeName`**（保证三二进制版本严格一致，且 `CURRENT_VERSION != pending.target_version` 不提交 `updater.json`）；若连备份还原都失败，则写致命错误日志并用弹窗提示人工重装，**绝不**在主程序与 `arbiter-ctl.exe`/`arbiter-pty-host.exe` 版本混杂态下拉起进程。
     - 统一联动 `state.rs::PendingExitIntent::UpdateRelaunch { target_app }` 与 `continue_pending_exit()`：点击重启更新先 `cleanup_active_merge_lease()` → `hub.detach_all()` → `relaunch_app(&target_app)`；若启动脚本阶段直接失败，清理刚写的 `updater-pending.json` 并调用 `hub.recover_after_failed_detach()` 恢复终端；成功重启后 `hub.attach_all_live_host_terminals()` 无损续接存活终端。
   - `download_and_install_release_with_mode(rel, mode, on_progress) -> Result<InstallOutcome>`：
     - **macOS**：`InstallSideBySideTest` 强制校验解压包内为 `Arbiter Test.app` 并写入 `<当前 .app 父目录>/Arbiter Test.app`（回退 `/Applications/Arbiter Test.app`），返回 `SideBySideInstalled`；`ReplaceSelf` 校验 `.app` 名称与 `app_display_name()` 一致后原子替换返回 `ReplacedReadyToRelaunch`。
     - **Windows**：
       - **`ReplaceSelf`（同时支持 `*-setup.exe` 与 `*.zip` 自动静默更新 + 存活终端保活重启）**：校验 `resolve_windows_install_dir()` 可解析且当前账户可写后返回 **`WindowsRelaunchReady { pkg_path }`**；仅当无法解析安装目录（如开发态运行或权限受限 UAC 目录）时才降级返回 `ManualPackageReady`（带 PowerShell `Expand-Archive` 或手动运行指引）；
       - **`InstallSideBySideTest`**：命中 `*-setup.exe` 执行 `setup.exe /S` 静默旁路安装至 `%LOCALAPPDATA%\Programs\Arbiter Test`，校验退出码 `0` 与 `ArbiterTest.exe` 存在后返回 `SideBySideInstalled`；若旁路仅命中 `.zip`（无 `-setup.exe`）则返回 `ManualPackageReady`（展示 PowerShell 解压至 `%LOCALAPPDATA%\Programs\Arbiter Test` 指引，不退出本体）。
     - **Linux**：`ReplaceSelf` 与 `InstallSideBySideTest` 下载并校验 `.deb`（或 `.tar.gz`）后返回 `ManualPackageReady { pkg_path, install_cmd, hint }`（`.deb` 提供 `sudo dpkg -i "<pkg_path>"`）。
   - **配置写入时机与旧 beta 偏好迁移彻底分离（零误覆盖）**：
     - 切换通道或切换 `tracked_test_slug` 时，在下载与本地替换真正完成前**严禁**提前覆写 `updater.json`：仅 macOS `ReplacedReadyToRelaunch` 或目标版本等于当前运行版本时才立即持久化 `updater.json`；
     - Windows `WindowsRelaunchReady` 点击「立即重启更新」调用 `relaunch_app` **前瞬间**、以及 Linux / Windows 降级 `ReplaceSelf` `ManualPackageReady` 交付完成时，仅写入 `<arbiter_home>/updater-pending.json`（保留原 `updater.json` 零改动；若 `relaunch_app` 失败、或 `relaunch-update.ps1` 5 次覆写全失败后回退拉起原版 exe，均因 `CURRENT_VERSION != pending.target_version` 不提交 `updater.json`，原偏好毫发无损）；
     - **启动期对账函数 `reconcile_pending_install_intent()`**：在 `main.rs` 启动并完成 `check_startup_schema_guard(true)` 后调用——**仅当 `<arbiter_home>/updater-pending.json` 存在、未超过 TTL（7 天）且 `pending.target_version == CURRENT_VERSION` 时**，才提交 `pending.target_channel` / `pending.target_test_slug` 到 `updater.json` 并删除 `updater-pending.json`；若无匹配的 `pending`（或因 Windows 覆写失败回退到旧版本），清除过期/不匹配的 `pending` 或留待命中，且**绝不覆盖 `Standard` 已通过 `"channel": "beta"` 迁移为 `Preview` 的偏好**（`Test` 风味下若无 `pending` 但 `previous_slug != current_test_slug()`，仍可将 `tracked_test_slug` 对齐当前运行 `slug`）。

#### 4.4.3 桌面端 UI 与状态交互细节
1. **启动护栏图形化阻断窗口（`main.rs`）**：
   - 启动调用 `arbiter_workspace::check_startup_schema_guard(true)`；若命中 `Err(StartupGuardError)`，跳过 `ArbiterApp::new()`（绝不创建 `ProjectStore`/`SwarmHub`），直接进入精简 GPUI 提示窗口渲染标题「数据目录版本不兼容」、当前版本与数据目录所需架构信息、提示升级指令与「退出」按钮；通过后调用 `reconcile_pending_install_intent()`。
2. **顶栏与菜单按风味隔离（`main.rs`）**：
   - `build_app_menus` 与窗口创建使用 `app_display_name()` 与 `app_id()`（设置 `options.app_id` 支持 Linux `StartupWMClass`）。
   - **独立测试版常驻徽标**：当 `is_test_flavor()` 为真时，顶栏右侧在更新按钮左侧独立渲染常驻状态胶囊 `测试版 · <slug>`（若开发期无 slug 则显示 `测试版`），点击直接打开更新弹窗；当同时存在新版本/下载中提示时，该测试标识不被覆盖。
   - **Standard 预览版胶囊**：当运行在 `Preview` 时，顶栏无更新态显示 `Sparkles` + `"预览版"` 轻胶囊。
3. **更新弹窗改造（`modals.rs` & `state.rs`）**：
   - **Standard 运行态**：
     - 顶部通道切换保留 **「正式版 / 预览版」** 两档（文案更新为「正式版与预览版共享 `~/.arbiter/` 数据目录，仅允许向前升级切换，禁止降级」）；
     - 遇到 `probe_truncated == true` 时在状态区明确显示 `truncation_reason`（含已跳过不完整发布数量）与 **「继续探测更早版本」** 按钮；
     - 针对跨平台安装态：macOS `ReplacedReadyToRelaunch` 与 Windows `WindowsRelaunchReady`（均支持 `-setup.exe` 与 `.zip` 无损保留终端重启）统一展示「立即重启完成更新」按钮（走 `PendingExitIntent::UpdateRelaunch` + `hub.detach_all()`）；仅 Linux 与 Windows 降级 `ManualPackageReady` 显示「已下载安装包（待手工完成）」+「复制安装/解压命令」+「打开目录」（不退出本体）；
     - 主体下方新增默认折叠的 **「安装需求测试版」** 二级卡片：展开后异步拉取 `list_test_releases` 并缓存于 `ArbiterApp.updater_test_releases`（支持跨上限续探测可安装候选），macOS/Windows(`setup.exe /S`) 安装成功后展示「立即启动 Arbiter Test」，Linux/Windows 旁路 `.zip` 展示手工命令与打开目录，全程不改写本体通道偏好。
   - **Test 运行态**：
     - 隐藏「正式版 / 预览版」切换条，提示「当前为独立测试版，使用隔离数据目录 `~/.arbiter-test/`，不覆盖正式版」；
     - 展示「当前跟踪需求线」选择器，支持同线升级与切换跟踪其他需求测试线（同样走 Windows `WindowsRelaunchReady` 参数化 `ArbiterTest.exe` 保活重启与 `updater-pending.json` 对账）。

---

### 4.5 通用 OpenSpec 基准分支归档契约（`openspec.rs`、`state.rs`、`deliver_drawer.rs`）

#### 4.5.1 4 级通用基准分支与 `BaseRefOrigin` 来源模型解析链
`RepoArchiveBranchInput`（`crates/arbiter-plugin/src/openspec.rs`）新增字段（强类型区分远端引用与纯本地引用，复用 `crates/arbiter-workspace` 定义的 `BaseRefOrigin`）：
```rust
#[serde(default)]
pub target_base_branch: Option<String>,
#[serde(default)]
pub target_base_origin: Option<BaseRefOrigin>,
```
`BaseRefOrigin` 定义为：
```rust
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum BaseRefOrigin {
    Remote { remote: String },
    Local,
}
```

按以下通用回退链同时解析目标基准分支短名与 `Option<BaseRefOrigin>`（零三版本硬编码）：
```text
① 归档收尾界面逐仓改选覆写 (ArbiterApp.archive_target_base_overrides -> 分支短名 + BaseRefOrigin)
   ↓ (未改选)
② Worktree 建树/挂载持久化基准 (MountedSubRepo.base_branch + MountedSubRepo.base_origin: Option<BaseRefOrigin>)
   ↓ (None / 存量旧工作区或复用未知分支)
③ 根项目仓库默认基准配置 (RootProject.resolve_base_branch(repo) -> 若前缀为远端 <remote>/<branch> 则 Remote { remote }；若显式 local/<branch> 或无远端则 Local；未写明远端时按规则探测)
   ↓ (外部 SpecHub 或无记录)
④ Git 仓库自动探测 (resolve_git_main_base_ref(repo_path): origin/HEAD -> origin/master -> origin/main -> Remote; refs/heads/master -> refs/heads/main -> Local)
```
解析规则：
- 当用户选择或解析到 `<remote>/<branch>`（如 `upstream/main`）时，`target_base_origin = Some(BaseRefOrigin::Remote { remote })`；
- 当解析到纯本地分支 `refs/heads/<branch>`（无论仓库是否存在 `origin` / 其他远端）时，`target_base_origin = Some(BaseRefOrigin::Local)`，**严禁将纯本地 `Local` 自动升格/伪装成 `origin/<branch>`**；
- 当从 `"HEAD"` 建树且存在异名跟踪（如本地 `integration` 跟踪 `upstream/release/v2`）时，§4.1.4 已将建树 ref（`refs/heads/integration`）与持久化归档目标（`base_branch: "release/v2"`, `base_origin: Remote { remote: "upstream" }`）分离，步骤 ② 自动精确命中真实的 `upstream/release/v2`；
- 对于 `!repo_path.join(".git").exists()` 的**非 Git SpecHub 目录**，跳过远端/分支校验，直接保留现有 `openspec.rs:4244` 本地归档与知识沉淀路径。

#### 4.5.2 非 Git 放行、`BaseRefOrigin` 精确核验、读推提分离与跨 Crate 导出（`openspec.rs` & `lib.rs`）
1. **跨 Crate 导出与三态探测结果（`crates/arbiter-plugin/src/openspec.rs` & `lib.rs`）**：
   - 新增并由 `crates/arbiter-plugin/src/lib.rs` 显式导出 `ArchiveBaseProbeResult`（`Valid { base_ref, ahead_count }` | `NonGitLocal` | `InvalidTarget { target, reason }`）、`probe_repo_commits_ahead_of_base(repo_path: &Path, target_base: Option<&str>, target_origin: Option<&BaseRefOrigin>, verify_remote_heads: bool) -> ArchiveBaseProbeResult` 与 `resolve_archive_target_base_branch`。
2. **精确校验、区分 `Remote`/`Local` 与无静默伪装（`probe_repo_commits_ahead_of_base`）**：
   - **非 Git SpecHub 入口保护（首行守卫）**：当 `!repo_path.join(".git").exists()` 时，立即返回 **`ArchiveBaseProbeResult::NonGitLocal`**，保证纯目录 SpecHub 正常参与局部归档与知识沉淀；
   - 按规范化短名 `<target>` 与解析后的 `BaseRefOrigin` 分支核验：
     - **`BaseRefOrigin::Local`**：**始终只校验本地分支 `refs/heads/<target>`**（即使仓库配置了 `origin` 也绝不回退读 `origin/<target>` 或联网执行 `ls-remote origin`）；存在则计算 `refs/heads/<target>..HEAD`，缺失则返回 `InvalidTarget`；
     - **`BaseRefOrigin::Remote { remote }`**：
       - 当 `verify_remote_heads = true`：先执行 `git ls-remote --exit-code --heads <remote> "refs/heads/<target>"` 获取权威 `remote_sha`（远端无此分支或仅有同名 Tag 时立即返回 `InvalidTarget`）；比对本地 `refs/remotes/<remote>/<target>` SHA，缺失或 `local_sha != remote_sha` 时执行 `git fetch <remote> "+refs/heads/<target>:refs/remotes/<remote>/<target>"`，再计算 `refs/remotes/<remote>/<target>..HEAD` 返回 `Valid`；
       - 当 `verify_remote_heads = false`：严格校验本地 `refs/remotes/<remote>/<target>`，缺失返回 `InvalidTarget`（严禁伪装为 `ahead_count = 0`）。
3. **`archive_openspec_repo_with_branch_and_mr(input: &RepoArchiveBranchInput)`：读基准 / 推送远端 / 提 PR 目标三职责解耦**：
   - 保留 `if !input.repo_path.join(".git").exists()` 的非 Git 本地归档逻辑；
   - Git 仓由 `resolve_archive_target_base_branch(input)` 计算 `(target_origin, default_short)` 并严格区分三项职责：
     1. **读基准与合并基准（`read_base_ref`）**：
        - `BaseRefOrigin::Local`：直接校验并读取本地 `refs/heads/${default_short}`（绝不 `fetch`/`merge` `origin/${default_short}`）；
        - `BaseRefOrigin::Remote { remote }`：预检 `git ls-remote --exit-code --heads <remote> "refs/heads/${default_short}"`（防同名 Tag 或缺失），精确 `fetch <remote>` 更新并取 `refs/remotes/${remote}/${default_short}` 作为合并与目标基准；
     2. **推送归档分支远端（`push_remote`，可写远端约束，且与双向合并默认一致）**：
        - **绝不向只读上游远端（如 `upstream`）盲推归档分支，亦绝不把只读 `base_ref`/`upstream` 反推为交互式 `PushToTarget` 默认推送远端**：归档推送与 `PushToTarget` 默认远端始终遵循 `origin`（或无 `origin` 时由用户显式确认的可写远端；`BaseRefOrigin::Local` 且存在 `origin` 时**不**隐式推送误建基于 `origin` 的 MR/PR，仅本地完成合并提交与归档产物提交）；
     3. **提 PR / MR 目标映射（支持同仓单远端与 GitHub Fork 工作流）**：
        - **`BaseRefOrigin::Remote { remote }` 且 `remote == push_remote`（同仓单远端）**：
          - GitLab：`git push -u <push_remote> <archive_branch> -o merge_request.create -o merge_request.target=${default_short} ...`；
          - GitHub：`gh pr create --repo <push_slug> --base ${default_short} --head <archive_branch> ...`；
        - **`BaseRefOrigin::Remote { remote }` 且 `remote != push_remote`（典型 Fork 协同：`target = upstream/main`，`push_remote = origin`）**：
          - 先 `git push -u origin <archive_branch>` 推送至自己的可写 Fork；
          - **GitHub**：解析 `upstream` slug（`<upstream_owner>/<repo>`）与 `origin` slug（`<fork_owner>/<repo>`），执行 `gh pr create --repo <upstream_slug> --base ${default_short} --head <fork_owner>:<archive_branch> --title ... --body ...`（无 `gh` 时生成跨 Fork Compare URL `https://github.com/<upstream_slug>/compare/${default_short}...<fork_owner>:<archive_branch>?expand=1`）；
          - **GitLab**：跨 Fork MR 无法仅凭 `-o merge_request.target` 对齐上游项目（推送 `-o` 参数只会落在 `origin` 自身仓库），因此推送 `<archive_branch>` 至 `origin` 后返回清晰提示与目标上游 Compare/New-MR 引导链接，**绝不**静默把 MR 提错到自己 Fork 仓库、也**绝不**向只读 `upstream` 执行 `git push`；
        - **`BaseRefOrigin::Local`**：本地直接 checkout / fast-forward 合并归档改动到 `<default_short>` 或生成本地归档分支并在结果摘要中注明「纯本地基准归档（未推送远端 PR/MR）」，彻底阻断与 `origin` 产生错误合流或错误 PR。

#### 4.5.3 单真相源后台缓存、无效目标阻断与归档步骤 2 UI 改造（`state.rs`、`deliver_drawer.rs`）
1. **零阻塞后台缓存扩展（`DeliverRepoSummary` 与 `cached_archive_base_probes`）**：
   - `DeliverRepoSummary`（`state.rs`）新增字段：
     - `pub default_archive_base_branch: String` 及 `pub default_archive_base_origin: Option<BaseRefOrigin>`（后台同步阶段按步骤 ②→③→④ 计算填充）
     - `pub base_branch_source: ArchiveBaseSource`（枚举：`WorktreeBase`「建树基准」 / `ProjectConfig`「项目配置」 / `AutoDetected`「自动探测」 / `NonGitLocal`「本地归档（非 Git）」）
     - `pub archive_base_probe: Option<ArchiveBaseProbeResult>`（明确区分 `Valid` / `NonGitLocal` / `InvalidTarget`）
   - 在 `ArbiterApp` 新增：
     - `archive_target_base_overrides: HashMap<String, (Option<BaseRefOrigin>, String)>`（记录 `(target_origin, target_branch)`）
     - `cached_archive_base_probes: HashMap<(PathBuf, Option<BaseRefOrigin>, String), ArchiveBaseProbeResult>`（按 `(repo_path, effective_origin, effective_target_base)` 缓存探测结果）
     - `busy_archive_ahead_recompute: HashSet<(PathBuf, Option<BaseRefOrigin>, String)>`（标记改选目标后异步重算中的状态）
   - **改选即权威核验与单真相源执行**：
     - 用户在步骤 2 改选或「恢复默认」某仓目标分支（可选 `remote/<branch>` 或 `local/<branch>`）后，立即在后台线程调用 `probe_repo_commits_ahead_of_base(&rpath, Some(&new_target), new_origin.as_ref(), true)` 更新 `cached_archive_base_probes`；重算中禁用执行归档按钮；若任一仓返回 `InvalidTarget`，步骤 2 立即标红提示并禁用归档按钮；
     - `ship_archive_workspace_specs_ex`（`state.rs`）执行期逐仓按同一有效 `(origin, target_base)` 调用 `probe_repo_commits_ahead_of_base(..., true)`：
       - 返回 `NonGitLocal` 且含变更目录 → 放行执行非 Git SpecHub 本地归档；
       - 返回 `InvalidTarget` 且存在显式改选/显式配置或含变更目录 → **立即报错中止整个顺序归档并返回失败报告**（绝不因无变更目录跳过）；
       - 仅当返回 `Valid { ahead_count: 0, .. }` 且无变更目录时才跳过；
       - 返回 `Valid { ahead_count > 0, .. }` 或含变更目录时全部纳入并注入 `target_base_branch` 与 `target_base_origin`。
2. **状态隔离与清空守卫（`state.rs`）**：
   - 在切换工作区、切换 OpenSpec 变更、删除/清空工作区的所有清理点同步清空 `archive_target_base_overrides`、`cached_archive_base_probes` 与 `busy_archive_ahead_recompute`；同时为 `ship_archive_repo_spec` 与 `ship_archive_workspace_specs_ex` 统一注入 `(target_base_origin, target_base_branch)`。
3. **归档步骤 2 界面（`deliver_drawer.rs`）**：
   - `render_deliver_view` 将 `window: &mut Window` 透传给 `render_archive_tab`；
   - 步骤 2 渲染**全部已挂载业务子仓及 SpecHub**（分别标注「本地归档（非 Git）」「含变更目录」「领先 N 提交」「无领先提交（跳过）」「目标分支无效（阻断归档）」），按 `BaseRefOrigin` 明确展示来源与 Fork 投递模式（例如 `arbiter → upstream/main（Fork 推送 origin 后提上游 PR）· 建树基准` 或 `arbiter → local/feat-x（纯本地分支）· 建树基准`），严禁在 `render()` 中执行同步 `git` 命令；
   - 步骤 4 待清理分支预览与清理逻辑保护当前挂载仓的 `base_branch` 不被误删。

---

### 4.6 外部接口契约、报文示例与缓存/MQ 契约

- **缓存 / MQ 契约**：无 MQ；本地下载包继续缓存至 `<arbiter_home>/updates/<tag>/`，桌面端测试版列表暂存于内存 `ArbiterApp.updater_test_releases`，`ProjectStore` 伴生保存 `<arbiter_home>/worktree-bases.json`，归档目标分支及领先提交通过后台 `DeliverRepoSummary` 与 `cached_archive_base_probes` 异步刷新。
- **GitHub REST API 对接映射**：

| 外部接口 | 关键字段映射 | 用途与处理 |
| :--- | :--- | :--- |
| `GET /repos/{repo}/releases/latest` | `tag_name`, `draft`, `prerelease`, `published_at`, `body`, `assets[].{name,browser_download_url,size}` | 精确获取最新正式版（不被测试版数量挤出），亦用于 `release-publish` 阶段一发布后核验 `make_latest` 是否生效 |
| `PATCH /repos/{repo}/releases/{release_id}` | `draft: false`, `make_latest: "true" \| "false"` | 由 `release-publish` 发布正式版/预览版/测试版时设置 `make_latest` 语义 |
| `workflow_dispatch` (`release-publish.yml`) | `channel=test`, `pr_number`, `expected_head_sha`, `build_run_id` | 维护者手动从受保护 `main` 触发受控 Fork PR 合前测试构建与防 TOCTOU SHA 校验 |
| `GET /repos/{repo}/git/matching-refs/tags/v` | `ref` (`refs/tags/v...`), `object.sha` | 单次请求获取全量 `v*` Tag 引用列表，支持分批跨上限续探测 |
| `GET /repos/{repo}/releases/tags/{tag}` | 同 `/releases/latest` | 按 `matching-refs` 命中的精准 `Preview` 或 `Test` Tag 定向跨批探测详情与资产 |
| `GET /repos/{repo}/releases?per_page=100&page={p}` | 响应体数组 + 响应头 `Link` (`rel="next"`) + `X-RateLimit-Remaining` | 按 `Link` 翻页直接扫描已发布完整 Release 并补水测试线元数据，受速率保护并回传 `probe_truncated` |
| `GET /repos/{repo}/compare/{cur}...{target}` | `status` (`"ahead"` \| `"identical"` \| `"behind"` \| `"diverged"`) | 仅 `Standard` 主线（`Stable` / `Preview`）升级与切换防降级/防分叉门禁 |

示例响应片段（`GET /repos/zzhao5726/arbiter/git/matching-refs/tags/v`）：
```json
[
  {
    "ref": "refs/tags/v0.2.3-preview.1",
    "object": { "sha": "9e81f2a3...", "type": "tag" }
  },
  {
    "ref": "refs/tags/v0.2.3-test.br-three-tier-re-a1b2c3.2",
    "object": { "sha": "4c7d10b8...", "type": "tag" }
  }
]
```

- **MR / PR 推送与创建参数映射**：
  - 同仓单远端 GitLab：`git push -u origin <archive_branch> -o merge_request.create -o merge_request.target=<target_base_branch> ...`
  - 同仓单远端 GitHub：`gh pr create --repo <origin_slug> --base <target_base_branch> --head <archive_branch> --title ... --body ...`
  - 跨 Fork 协同 GitHub（`BaseRefOrigin::Remote { remote: "upstream" }` + 可写 `origin`）：`git push -u origin <archive_branch>` 后执行 `gh pr create --repo <upstream_slug> --base <target_base_branch> --head <fork_owner>:<archive_branch> --title ... --body ...`（绝不向 `upstream` 执行 `git push`）
  - 跨 Fork GitLab / 无 `gh`：推送 `<archive_branch>` 至 `origin` 并输出目标仓库 Compare / New-MR URL 引导手工创建
  - 纯本地 `BaseRefOrigin::Local`：本地完成目标分支合并/归档并标注跳过远端 MR/PR 推送

## 5. 边界条件与风险降级

| 边界场景 / 风险点 | 处理与降级策略 |
| :--- | :--- |
| **存量 `v0.2.2-beta.1` 用户迁移、错过桥接窗口兜底与 8 Crate `arbiter-pty-host` 对齐** | ① **第一步先将 `v0.2.2-beta.1` 领先的 5 个提交合入实施分支/`main`**，统一升级至 8 Crate 基线（保留 `arbiter-pty-host`、`atomic_write_bytes` 与 `PendingExitIntent::UpdateRelaunch` 存活终端续接）且保证 `is_ancestor(v0.2.2-beta.1, v<first_core>)`；② 发布首个实际公开三通道正式版 `v<first_core>`（如无占名为 `v0.2.3`，若前序存在被拒残留 `v0.2.3` 裸 Tag 则自动顺延为 `v0.2.4`）后，严格基于 **`refs/tags/v<first_core>`**（绝不按未公开裸 Tag）切出 `origin/preview`，并从 `main` 触发 `legacy_beta_bridge=true` 动态发布同核同提交 **`v<first_core>-beta.1`**（使旧 `v0.2.2-beta.1` 在 `Beta` 通道下精准命中并经 `v<first_core>-beta.1` 无缝续接后续 `Preview`）；③ 若旧 `Beta` 用户错过该桥接窗口（更新正式版 `v<later_core>` 已公开且无对应 `-beta.1`），因 5 提交已在全正式版祖先链中，可直接在旧版切 `Stable` 在线升级后切回 `Preview`、手动安装新版保留 `Preview` 偏好、或由维护者在 `main` 再次触发 `legacy_beta_bridge=true` 补发当前同核 `-beta.1`；④ 三平台双风味产包均携 `arbiter-pty-host`，Linux Test 放入 `/opt/arbiter-test/` 防 `/usr/bin` 冲突 |
| **旧版回滚与 `updater.json` / 偏好迁移隔离** | `Standard` 写盘 `Preview` 时同步写入 `"channel": "beta"` 与 `"channel_v2": "preview"`，且 `load_updater_config` 逐字段安全解析不触发整文件回退；外部安装意图独立写入 `<arbiter_home>/updater-pending.json`，仅当 `pending.target_version == CURRENT_VERSION` 才对账对齐，绝不误将 `"channel": "beta"` 迁移过来的 `Preview` 覆盖回 `Stable` |
| **旧版回滚与 `projects.json` `base_branch`/`base_origin` 丢失** | `ProjectStore::save()` 通过 `atomic_write_bytes` 写盘伴生 `<arbiter_home>/worktree-bases.json`；旧版保存 `projects.json` 抹除新增字段后，再次升级回新版自动从 `worktree-bases.json` 自愈回填，完整恢复全部 Worktree 归档基准与 `BaseRefOrigin` 来源 |
| **Windows 事务性三二进制全量备份回退与混杂防护** | 更新前先完整备份 `{Arbiter|ArbiterTest}.exe`、`arbiter-ctl.exe`、`arbiter-pty-host.exe` 至 `%TEMP%`；`.zip` 先解压至暂存目录验证三件套齐全再写入；`.zip` 覆盖或 NSIS 安装遇任一二进制失败或部分覆写立即整套还原 3 个旧文件，再拉起已验证完整的旧 `$TargetExeName` 并保持 `updater.json` 不变；还原失败则阻断启动并提示重装 |
| **连续部分发布越过 5/10 上限或触达 GitHub 限流** | 结合 `/releases?per_page=100` 批扫与 `matching-refs` 分批续探测，遇连续 >10 个 404/Draft/缺资产候选仍自动续查；触及单轮请求预算或 `X-RateLimit-Remaining <= 5` 时返回 `probe_truncated = true`、`skipped_incomplete_count`、`next_probe_cursor` 与明确提示及「继续探测更早版本」按钮，绝不静默伪装成「已是最新」 |
| **`BaseRefOrigin`（`Remote`/`Local`）、异名跟踪映射、`unpushed` 统计与推送默认不变量** | `resolve_worktree_base_ref` 分离建树 `git_ref` 与持久化 `(short_branch, origin)`，确保 `Remote { remote }` 始终配合真实远端分支短名；`WorkspaceRepoTarget` / `RepoGitStatus` 透传 `base_ref` 供 `count_unpushed_commits_fallback` 精确统计非 `origin`/斜杠分支，**但严格禁止用只读 `base_ref`/`base_origin` 反推 `PushToTarget` 默认推送远端（`default_remote_for_catalog` 始终优先 `origin`）**；归档推 `origin` / `--repo upstream` 提 PR，`Local` 仅本地合流 |
| **无变更目录仓显式改选无效目标 / 远端仅存在同名 Tag** | `probe_repo_commits_ahead_of_base` 返回 `ArchiveBaseProbeResult::InvalidTarget`，步骤 2 与 `ship_archive_workspace_specs_ex` 均校验 `ls-remote --heads`（或 `Local` 下校验 `refs/heads`），无效目标或同名 Tag 立即标红阻断并报错中止，绝不静默跳过 |
| **并发竞态、原生 Re-run、Tag 已推中断、过时重跑防回拨、Fork 重开与 `delete` 保守跳过** | `prepare` 入口对 `RELEASE_APP_BOT_LOGIN` 及正式 Tag 去重；`arbiter-publish-stable` 串行锁内对所有未公开 `stable` 候选（含 `main` push、手工 Tag、`workflow_dispatch`、原生 Re-run 与 `build_run_id` 补跑）执行 Stale Stable Gate（重判 `max_published_stable` 与 `/releases/latest` 的严格 SemVer 递增与祖先关系，严格限定已公开正式版，未公开/未准入裸 Tag 不作版本或祖先锚点，仅保留候选自身 Tag 的同提交幂等/异提交拒绝；`prepare` 自动顺延跳过被占用的裸 Tag 名，过时构建立即中止绝不回拨 `/releases/latest`）；`sanitize_test_slug` 用 `br-`/`pr-` 互斥隔离同仓与 Fork PR；Fork PR 关闭/巡检先校验实时 `pr.state == "closed"` 并以 GitHub `run.created_at <= closed_at` 与 `build_created_at <= closed_at` 限定范围（重开且 SHA 未变绝不误删）；每轮尝试（含原生 Re-run 递增 `run_attempt`）均无条件新建 `(publish_run_id, publish_run_attempt)` 独占 Draft，`reconcile-cleanup` 查不可变 `/attempts/{attempt}` + `24h` TTL；通过门禁后推 Tag 前复认同提交 Tag 续走 `PATCH`；分支已重现且缺删除 SHA 证据的 `delete` 保守跳过 |
| **公开仓 `zzhao5726/arbiter` 真实权限边界与 Fork PR 受控入口** | 明确 Push Rulesets 文件限制仅适用于企业/私有仓、公开仓维护者拥有 API 直改 Release 能力；因此真实信任边界按「仅维护者持有 `Write`/`Admin`，非维护者限 `Read`/`Triage` 走 Fork PR」落地；非维护者 Fork PR 合前测试须经维护者审查提交后在 `main` 触发 `workflow_dispatch(channel=test, pr_number, expected_head_sha)` 防 TOCTOU；配合 `gh workflow disable release.yml`、Environment `release-publisher`（限 `main` + App）与 Immutable Releases |
| **完整上线顺序与紧急回滚方案** | ① **合入 `v0.2.2-beta.1` 领先的 5 个提交至实施分支**（对齐 8 Crate 基线）；② 在 GitHub 仓库配置 `Workflow permissions = Read-only`、维护者外仅 `Read`/`Triage`（Fork PR 协同）、Environment `release-publisher`（仅限 `main` + 专用发布 GitHub App）、`main`/`preview`/`v*` Rulesets（Bypass 仅含发布 App）与 **Immutable Releases**；③ 配置 repo variable `RELEASE_APP_BOT_LOGIN` 与 App Secrets，合并本变更并立即执行 **`gh workflow disable release.yml`** 禁用旧工作流；④ 从 `main` 发布首个实际公开的三通道正式版 **`v<first_core>`**（按已公开正式版自动递增并跳过远端被拒占用裸 Tag，即无占名为 `v0.2.3`，若 `v0.2.3` 被占名则顺延为 `v0.2.4`，并确认 `GET /releases/latest` 指向 `v<first_core>`）；⑤ 严格从 **`refs/tags/v<first_core>`**（严禁从任何未公开裸 Tag）切出并推送 `origin/preview` 分支，同时从 `main` 触发 `legacy_beta_bridge=true` 动态基于当前已公开 `v<first_core>` 发布同核同提交 **`v<first_core>-beta.1`**（错过桥接窗口的旧 `Beta` 用户可切 `Stable` 在线升级或手动安装新版）；⑥ 在 Arbiter 将 `arbiter` 默认基准分支设为 `preview`（Hotfix 建树显式选 `origin/main`）；⑦ 紧急回滚因 `DATA_SCHEMA_VERSION == 1` 且双向兼容，可直接回退并保留用户偏好与工作区基准 |
