# 三通道发布体系、双风味打包与自更新门禁（`release-channels-and-updater`） 知识沉淀

| 属性 | 内容 |
|------|------|
| 仓库 | `arbiter` |
| 变更标识 | `release-channels-and-updater` |
| 来源分支 | `main` |
| 归档分支 | `main` |
| 归档日期 | 2026-12-17 |

## 1. 三通道标准 SemVer 模型与双工作流治理

### 1.1 版本通道划分
- **`Stable`（`main` 分支）**：`vX.Y.Z`（`prerelease: false, make_latest: true`），支持 Hotfix 合入 `main` 发布补丁版并自动创建向 `preview` 回流的 PR。
- **`Preview`（`preview` 分支）**：`vX.Y.Z-preview.N`（`prerelease: true, make_latest: false`），核心号始终指向下一目标正式版，发布前强制校验已包含最新已公开正式版。
- **`Test`（特性分支 `br-*` 或受控 Fork PR `pr-*`）**：`vX.Y.Z-test.<slug>.M`（`prerelease: true, make_latest: false`），打包为独立风味 `Arbiter Test`，同 `slug` 滚动保留最新 2 个版本。

### 1.2 三条 GitHub Actions 流水线（`.github/workflows/`）
- **`ci.yml`**：针对 `main`、`preview` 的 PR 与手动触发时，在 `ubuntu-24.04`、`macos-latest`、`windows-latest` 执行 `cargo build --workspace --locked`、校验 `arbiter` / `arbiter-ctl` / `arbiter-pty-host` 版本输出与 `--self-check` 无窗口端到端自检。
- **`release-build.yml`（只读构建）**：全 Job 仅声明 `contents: read`（`persist-credentials: false`），不绑定任何发布 Secrets；构建四端产物（macOS arm64/x86_64、Windows x86_64、Linux x86_64），产出安装包、`SHA256SUMS.txt` 与 `build-manifest.json` Artifact；Fork PR 提测需由维护者从受保护 `main` 传入 `pr_number` 与 `expected_head_sha` 成对触发以防 TOCTOU。
- **`release-publish.yml`（受保护发布治理）**：固定从 `main` 加载定义并绑定 `environment: release-publisher` 专用发布 GitHub App，负责 `workflow_run` 发布、Stale Stable Gate 串行防回拨校验、零接管 `(run_id, run_attempt)` Draft 状态机、Hotfix `main -> preview` 回流 PR、已关闭 PR / 已删除分支与定时 6 小时巡检清理。

---

## 2. 三平台双风味打包（`scripts/package-app.sh`）

三平台均完整打包 `arbiter`、`arbiter-ctl` 与 `arbiter-pty-host` 三个二进制，`test` 风味通过 `scripts/gen_icon.py --badge test` 叠加角标：
- **macOS**：分别打包 `Arbiter.app`（`io.github.arbiter.desktop`）与 `Arbiter Test.app`（`io.github.arbiter.desktop.test`），输出 `.dmg` 与 `.tar.gz`。
- **Linux (`x86_64`)**：输出 `.deb` 与 `.tar.gz`；`arbiter-test` 将三二进制安装至 `/opt/arbiter-test/` 并软链 `/usr/bin/arbiter-test`，避免与正式版 `/usr/bin` 冲突。
- **Windows (`x86_64`)**：输出 NSIS 安装包（`-setup.exe`）与便携 `.zip`，分别安装至独立风味目录（`Arbiter` / `Arbiter Test`）。

---

## 3. 客户端自更新门禁与事务回滚（`crates/arbiter-app/src/updater.rs`）

- **跨上限探测**：结合 `/releases?per_page=100` 翻页扫描与 `/git/matching-refs/tags/v` 续探测，跳过 `draft` 或缺少本平台对应风味前缀的条目；触及轮询预算或速率阈值时返回 `probe_truncated` 并提供继续探测入口。
- **提交祖先校验**：`Standard` 主线（`Stable` / `Preview`）升级与切换通过 GitHub `compare/{current}...{target}` 校验仅放行 `ahead` / `identical`（阻断分支分叉或回退）；`Test` 通道同 `slug` 允许跨 rebase 按 `(core, seq)` 递增升级；支持从正式版一键侧装 `Arbiter Test`。
- **事务保护与保活重启**：
  - 支持后台下载、实时网速展示与 SHA256 校验；`updater-pending.json` 以 7 天 TTL 在重启后对账并更新 `updater.json`（兼容旧 `beta` 偏好迁移至 `Preview`）。
  - Windows 更新脚本在执行前先完整备份原有 3 个二进制及图标，NSIS（`/S /D=<dir>`）或 `.zip` 任一校验失败时整套还原旧版三二进制并重新拉起，杜绝二进制版本混杂。
  - 更新就绪点击重启时走 `PendingExitIntent::UpdateRelaunch` + `arbiter-pty-host` 优雅 `Detach`，新版本启动后自动无缝接管运行中终端。
