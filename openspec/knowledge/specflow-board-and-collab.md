# SpecFlow 5 阶段协同看板、状态机与归档（`specflow-board-and-collab`） 知识沉淀

| 属性 | 内容 |
|------|------|
| 仓库 | `arbiter` |
| 变更标识 | `specflow-board-and-collab` |
| 来源分支 | `main` |
| 归档分支 | `main` |
| 归档日期 | 2026-12-17 |

## 1. SpecFlow 5 阶段看板与 4 槽位阶段路由

- **5 阶段视图**（`BoardSubView` in `crates/arbiter-app/src/board/`）：`Requirement`（需求）→ `Design`（方案）→ `Tasks`（开发）→ `Bugs`（BUG）→ `Deliver`（交付），全阶段顶部共享单行轻量派发态状态条（点击直达目标终端）。
- **三档工作流模式**（`FlowMode` in `crates/arbiter-swarm/src/flow.rs`）：`Scratch`（临时任务）、`Quick`（轻量变更）、`SpecDriven`（完整规范）。
- **4 能力槽位阶段路由**（`StageSlot`）：收敛为 `Planning`（规划）、`Review`（审查）、`Implement`（开发）、`Merge`（冲突合并），兼容反序列化历史 7 键/3 键配置；看板会话选择器支持直接复用工作区任意在线非 Shell AI 会话（开启外审时对同一任务的作者终端保留禁止自审拦截）。

---

## 2. 需求、方案、开发、BUG 与交付全链路

### 2.1 需求与方案阶段
- **需求孵化与需求库**（`req_view.rs`）：支持结合富文本草稿与图片/文件附件开展只读需求孵化，沉淀 `discoveries.json` 孵化记录与待启动需求库，支持一键转正（`spec promote`）创建 OpenSpec 变更。
- **方案生成、挑刺与漂移闭合**（`design_view.rs`、`openspec.rs`）：支持一键生成/更新 `proposal`/`design`/`overall-design`/`specs`/`tasks`/`test-plan`、方案挑刺（Design Critic，`spec critic pass|block`）、基于规范根单一 SHA-256 指纹函数的需求-方案漂移探针（支持外部总仓变更预览与 `git pull --ff-only` 安全同步）、`spec sync-design` 闭合漂移、`spec consolidate` 终态整编，以及 `repo suggest` 仓库范围调整建议。

### 2.2 开发与代码审查阶段（`tasks_view.rs`、`state/code_review_dispatch.rs`）
- **双档开发流转**：
  - 开启 `external_code_review`（严格互审）：开发者 `spec claim` → `spec submit`，由独立审查终端携带轮次/批次令牌执行 `spec approve` / `spec reject` / `spec review-batch`（严格校验排除作者与提交人自审）。
  - 关闭 `external_code_review`（极速直通）：支持 `spec done` 或直接完成任务并推进后续就绪任务。
- **运行时状态与人工裁决**：以 `FlowRuntimeOverlay` 作为单事实源管理批量代码审查队列与 `Queued`/`InFlight`/`Delivered`/`Failed` 状态；支持单任务 `authorized_max_review_rounds` 隔离加轮或人工拍板、`[人工验收]` 任务一键通过（带未完成依赖拦截）、`spec handoff` 热转交（生成 `handoffs/` 上下文包）与 `spec decision` 共享决策广播。

### 2.3 测试缺陷闭环（`bugs_view.rs`）
- 支持通过弹窗或 `spec bug add` 登记缺陷并自动/手动触发 AI 归因（`impl` / `design` / `requirement` / `invalid`），支持 `spec bug severity` 调整级别（`P0`–`P3`）、确认 `Impl` 立即派修、`Design` 按基准修订方案解锁、非缺陷直关（`spec bug close`），以及需求类缺陷关联/同步/吸收总仓提案（`spec bug link-req`）。

### 2.4 阶段交付、通用基准归档与 MR（`deliver_drawer.rs`、`openspec.rs`）
- **阶段交付**：支持仓库级复选与「一键提交并推送全部选中仓库」，内嵌本地自检清单（命令检查 / 人工等待门禁 / 人工验收项，失败一键派修）。
- **多仓归档与知识沉淀**：按「全部业务子仓 → SpecHub 总仓」顺序，基于 `BaseRefOrigin`（`ArchiveBaseProbeResult` 单真相源，兼容 Fork 双远端）合入基准分支、切出 `openspec-archive/<原分支>`、生成 `openspec/knowledge/<change>.md` 并更新 `INDEX.md`，推送后自动创建 MR（GitLab push option / GitHub `gh`）。

---

## 3. 三级忙闲审批判定与 `arbiter-ctl` 命令体系

- **三级忙闲判定**（`crates/arbiter-swarm/src/terminal.rs`、`hub.rs`）：
  1. 一级显式上报：CLI Hook（`arbiter-ctl hook`）或 `arbiter-ctl notify-state` 更新状态（含子 Agent 起止追踪与主回合未完成保活）。
  2. 二级屏幕审批拦截：PTY 读线程正则匹配 `approval_patterns` 后立即切为 `WaitingApproval`，禁止自动粘贴注入。
  3. 三级进程树 + 静默结算：`sysinfo` 监控子进程树并按输出静默窗口结算 `Idle`。
- **唤醒保护**：消息封装在 `\x1b[200~...\x1b[201~` Bracketed Paste 并延迟提交；聚焦终端 10 秒内有人类未提交输入时进入冷却队列（看板展示冷却/排队/脏锁状态并支持人工放行）；连续自动接力达 `MAX_AUTO_HOPS = 6` 自动熔断。
- **`arbiter-ctl` 核心命令**（`crates/arbiter-ctl/src/main.rs`）：覆盖 `peers`、`send`、`broadcast`、`notify-state`、`hook`、`repo {list|add|remove|suggest}`、`discovery sync` 与 `spec {status|add|claim|submit|done|approve|reject|review-batch|critic|bug|amend|reopen|decision|handoff|check|validate|sync-design|consolidate|promote}`，支持 `--context-file`、`--workspace` 与 `--allow-cwd-mismatch`。
