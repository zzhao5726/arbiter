# 看板全生命周期流程、极简统一 UI 与多轮交付重构技术方案

## 1. 背景与约束

### 1.1 架构与规范对齐声明
本方案严格对齐仓库既有 [`docs/architecture.md`](file:///Users/zhao.zhao/project/self-dev/.worktrees/board-lifecycle-ux-overhaul/arbiter/docs/architecture.md)（`v0.2.0`）与 `openspec/config.yaml`（`schema: spec-driven`），并基于 `arbiter` `main @ 8420131` 源码基线制定：
- **保持 7 Crate 工作区正交边界不变**：`arbiter-app`（GPUI 界面与状态交互）、`arbiter-workspace`（`RootProject`/`Workspace`/`WorktreeSpec`）、`arbiter-swarm`（PTY 池/IPC/`flow.rs` 状态与 `hub.rs` 编排）、`arbiter-git`（Git CLI 与双向合并）、`arbiter-ctl`（轻量协同 CLI）、`arbiter-index`、`arbiter-plugin` 各自职责不变，不改造终端 PTY 内核、LSP 协议栈与文件 Diff 内核。
- **单目录向前兼容三约束**：不拆分配置数据目录；所有新增至 `FlowRuntimeOverlay`、`BugRecord`、`DeliveryRecord` 的持久化字段 MUST 标注 `#[serde(default)]`，防止 `hub.rs:4121` 的 `ensure_overlay_locked` 因反序列化失败静默回退 `Default::default()` 丢失历史状态；`arbiter-ctl` 参数与 JSON 输出 100% 向后兼容。
- **单业务仓说明**：本次重构仅涉及 `arbiter` 单业务仓，不新增其他业务子仓，不生成 `overall-design.md`，无数据库 DDL 与独立配置中心变更。

### 1.2 现网痛点与 6 处原型对齐裁决
基于 `proposal.md` 与 `arbiter-desktop-design.html` 的比对分析，明确以下 6 处演进与对齐裁决：
1. **布局与模块化重构**：将原 3 主 Tab + 48px 4 步流程图条 + 4 列横向卡片看板 + 底部双折叠区，重构为 4 纯文字主 Tab（`需求 | 方案 | 开发 | BUG`）+ 36px 无框纯文字子导航 + 四阶段 100% 同构双栏（`320px` 紧凑 40px 行高左清单 + 右侧原地详情）+ 右侧非阻塞交付抽屉；将 9,828 行的 `crates/arbiter-app/src/board_view.rs` 拆分为 `crates/arbiter-app/src/board/{mod,subbar,req_view,design_view,tasks_view,bugs_view,deliver_drawer}.rs` 7 个模块，同时移除 `swarm_view.rs` 终端右侧速览/操作抽屉与冗余返回按钮。
2. **交付抽屉宽度**：HTML 原型为 `340px`，但需承载多仓长路径、单文件勾选、提交说明输入框及归档 4 步向导，采用 `proposal.md` §2.3 约定的默认 `460px`（`h_resizable` 范围 `420.0..=540.0`）。
3. **左侧工作空间树初始宽度**：默认初始宽度收敛为 `220px`（保留 `main.rs:1093` 的 `180.0..=560.0` 拖拽调整范围），强化左侧树作为业务上下文唯一显式切换入口的定位。
4. **TitleBar 高度与全局功能保留**：`TITLE_BAR_H` 从 `38.0` 调整为 `44.0` 对齐原型，中部主视图切换「看板」去掉 `· 待审 N` / `· done/total` 后缀，存在待审查任务时仅展示 6px 微点提示；右侧保留现网 `更新 / 用量 / Agent / LSP / 搜索 / 主题` 入口，全局搜索继续绑定 `⌘P` 并兼容新增 `⌘K`，不强行新增底部 28px 全局状态栏以最大化垂直阅读空间。
5. **32px 轻横幅零版本前缀红线**：HTML 原型曾出现 `需求已变 v2 · 需增量同步` / `方案已修订 r2 · 待核对任务`，按 `proposal.md` §5.1 与 §7.1 硬约束统一去掉 `v2` / `r2` 前缀（改为 `需求已变 · 需增量同步` 与 `方案已修订 · 待核对任务`），禁止暴露任何内部调度术语或英文枚举名。
6. **深浅双主题色板对齐**：将 HTML 原型的 Linear + Notion 克制浅色色板（`#FFFFFF` 主表面、`#F9FAFB` 侧栏、`#E5E7EB` 1px 边框、`#2563EB` 单主色）映射至 `crates/arbiter-app/src/ui_tokens.rs` 的浅色分支，同时保持 `Arbiter Dark` 深色语义 token（`UiTokens::from_theme`）完整可读，严禁在业务组件中写死浅色硬编码 hex。

---

## 2. 目标与非目标

### 2.1 技术目标
1. **单入口去重与极简文案**：清理 10 组同屏重复入口，执行四类 UI 文案硬约束（按钮 2–6 字、标题 ≤6 字、横幅 ≤20 字且无导游词、隐藏 `波次/Wave`/`v2/r2` 顶栏前缀/`BranchPr`/`MainDirect`/`DeveloperAmend` 等内部术语）。
2. **四阶段同构双栏与独立 BUG 工作台**：`需求`、`方案`、`开发`、`BUG` 统一为 `320px` 左清单 + 右侧原地详情；`BUG` 独立升级为第 4 主阶段，完整渲染 `bugs/BUG-N.md` 富文本正文，并修复 `modals.rs::render_modal_overlay` 早退逻辑使其支持独立点击缩略图弹出大图 Lightbox。
3. **四层轻量变更传播与挑刺全量展示**：在 `FlowRuntimeOverlay` 新增 `design_revision` / `design_docs_sha256` / `tasks_synced_design_rev`；在 `方案 → 挑刺与校验` 原地展示 `CriticVerdict` 完整正文（`summary`/`reporter`/`at`）与 `ValidateSnapshot` 报告；支持普通任务「反馈方案不足」回流方案、代码改动自动将已通过命令自检项标 `Stale`、全量重写双策略保护。
4. **`BugKind::Requirement` 双路径闭环**：路径 A 支持带 `bug_id` 上下文发起站内两段式需求变更并仅精准回写关联 `source_bug_ids`（及「需求已吸收·无需修复任务」直接闭环）；路径 B 支持标记 `ExternalPending`（`等产品改需求`），并自适配远程 Git 漂移探测拉取关联或本地 `content_sha256` 更新一键关联。
5. **协同模式自适应多轮交付与单文件精确提交**：自动识别 4 种 OpenSpec 协同模式，修复 `MainDirect` SpecHub 漏收与 `LocalDir` 误计数问题；修复 `ship_commit_repo` 传 `None` 整仓提交的高危缺陷，改为强制文件级勾选 `Some(&selected_files)` 提交（且不误清未勾选的既有暂存区）；引入 `DeliveryRecord` 持久化检查点，实现按轮次增量生成提交模板与交付时间轴。

### 2.2 非目标范围（Non-Goals）
- 不改造 `arbiter-swarm` PTY 终端仿真内核、`arbiter-index` 轻索引与 LSP 协议栈、`arbiter-git` 行级 Diff / 三栏合并内核；
- 不引入多用户头像、账号权限系统或在线协作服务端；
- 不新建跨工作空间的全局聚合看板（仍严格以左侧工作空间树作为切换边界）；
- 不扩展非 Git 外部交付 Webhook 或远程平台插件钩子。

---

## 3. 核心流程与架构图

### 3.1 看板全生命周期双向回流与多轮交付总流程（`flowchart TD`）

```mermaid
flowchart TD
    Req["需求: 提案 / 孵化 / 变更记录"] -->|"定稿需求 / 更新需求"| Des["方案: 方案文档 / 挑刺与校验 / 涉及仓库"]
    Des -->|"方案挑刺 -> 生成开发"| Task["开发: 扁平任务清单 / 原地详情"]
    Task -->|"提 Bug / 提报缺陷"| Bug["BUG: 待归因 / 分流中 / 修复中 / 待验证"]

    Req -.->|"需求已变 · 需增量同步 (32px 轻横幅)"| Des
    Des -.->|"方案已修订 · 待核对任务 (32px 轻横幅)"| Task
    Task -->|"反馈方案不足 (携带任务背景)"| Des

    Bug -->|"impl 确认"| Task
    Bug -->|"design 确认 / escalate"| Des
    Bug -->|"invalid 填因关闭"| BugClosed["已关闭"]
    Bug -->|"requirement: 开发者改需求"| AmendLocal["带 BUG-N 上下文两段式变更"]
    AmendLocal -->|"精准回写 source_bug_ids"| Des
    Bug -->|"requirement: 等产品改需求"| AmendExt["等待外部更新 (ExternalPending)"]
    AmendExt -->|"远程漂移探测 / 本地 SHA256 一键关联"| Des

    Task -->|"修复任务进入 Review"| BugVerify["BUG 待验证"]
    BugVerify -->|"验证通过 -> 写入 test-plan.md"| BugClosed
    BugVerify -->|"打回 (+1 轮次)"| Task

    Req & Des & Task & Bug -.->|"横切开关: 交付 (N) / ⌘D"| Drawer["右侧非阻塞交付抽屉 (420-540px)"]
    Drawer --> DrawerT1["Tab 1 阶段交付: 4协同模式自适配 + 本地自检 + 单文件精确提交"]
    Drawer --> DrawerT2["Tab 2 归档收尾: 4步终局向导 (不可逆境界标示)"]
```

### 3.2 `BugKind::Requirement` 双路径与协同模式自适应精准交付时序（`sequenceDiagram`）

```mermaid
sequenceDiagram
    actor User as 研发/测试
    participant UI as arbiter-app (看板/抽屉)
    participant Hub as arbiter-swarm (Hub/Flow)
    participant Git as arbiter-git
    participant Disk as 工作区/规范仓磁盘

    rect rgb(245, 248, 255)
        Note over User,Disk: 链路 A: BugKind::Requirement 双路径闭环
        alt 路径 A: 开发者改需求
            User->>UI: 点击「开发者改需求」
            UI->>UI: open_amend_requirement_modal_for_bug(bug_id)<br/>锁定 amend_source_bug_ids=[bug_id]
            User->>UI: 提交需求修订
            UI->>Hub: 更新 proposal.md (v+1) 并仅绑定 source_bug_ids
            Hub->>Disk: 写入 bugs/BUG-N.md 修订记录 + req_change_status=LocalAmending
            User->>UI: 同步方案 / 确认方案重算
            UI->>Hub: 精准回写 linked_proposal_version & ProposalSynced
        else 路径 B: 等产品改需求
            User->>UI: 点击「等产品改需求」并填写备注
            UI->>Hub: flow_mark_bug_req_path(id, ExternalPmUpdate, ExternalPending)
            loop 后台漂移/快照轮询
                UI->>Git: 远程模式 probe_spec_repo_remote_proposal
                UI->>Disk: 本地模式比对 ProposalBaseline.content_sha256
            end
            UI-->>User: 展示「检测到外部需求更新」横幅与一键关联
            User->>UI: 点击「拉取关联 BUG-N」
            UI->>Git: 远程模式执行 safe_ff_pull_spec_repo
            UI->>Hub: SpecBugLinkProposal(sync) 写入版本并驱动方案同步
        end
    end

    rect rgb(245, 252, 248)
        Note over User,Disk: 链路 B: 阶段交付抽屉精确提交 (含 MainDirect 隔离)
        User->>UI: 打开交付抽屉 (⌘D)，选择作用域
        UI->>UI: detect_spec_collab_mode() 识别 4 种协同模式
        UI->>Git: collect_deliver_repo_summaries(scope)<br/>(MainDirect 主动纳入 spec_hub; LocalDir 排除 spec_root)
        UI-->>User: 按作用域预选 deliver_selected_files
        User->>UI: 填写或点击 ✨ 生成增量提交信息，点击「提交并推送」
        alt MainDirect 且 behind > 0
            UI->>Git: git pull --ff-only (分叉立即阻断)
        end
        UI->>Git: commit_selected_changes(Some(&selected_files))<br/>仅提交勾选路径且不误清其他暂存文件
        Git-->>UI: 返回 short_sha
        UI->>Git: push_repo (若勾选推送且有 remote)
        UI->>Hub: flow_record_delivery(DeliveryRecord)
    end
```

### 3.3 `BugRecord` 衍生阶段与需求/方案联动状态机（`stateDiagram-v2`）

```mermaid
stateDiagram-v2
    [*] --> 待归因: "提报 Bug (UI / spec bug add)"
    待归因 --> 修复中: "确认 impl (自动建 [Bug][Px] 任务)"
    待归因 --> 修订中: "确认 design (revision_pending=true)"
    待归因 --> 待分流: "确认 requirement (未选路径)"
    待归因 --> 已关闭: "确认 invalid (必填关闭原因)"

    待分流 --> LocalAmending: "路径 A: 开发者改需求"
    待分流 --> 等产品改需求: "路径 B: 等产品改需求 (ExternalPending)"

    LocalAmending --> 修订中: "proposal.md 已更新 (ProposalSynced)"
    等产品改需求 --> 修订中: "拉取/关联外部提案更新 (ProposalSynced)"

    修订中 --> 修复中: "方案同步且生成 fix_task_key"
    修订中 --> 已关闭: "需求已吸收 · 无需修复任务"

    修复中 --> 修订中: "arbiter-ctl spec bug escalate"
    修复中 --> 待验证: "fix_task_key 进入 Review"
    待验证 --> 修复中: "提报人打回 (+1 审查轮次)"
    待验证 --> 已关闭: "提报人验证通过 (沉淀至 test-plan.md)"
```

---

## 4. 关键设计决策

### 4.1 数据库 DDL 与 `erDiagram`
无（Arbiter 采用本地 JSON 文件持久化，不涉及关系型数据库与 SQL DDL）。

### 4.2 数据模型与持久化字段扩展（`crates/arbiter-swarm/src/flow.rs`）

#### 1. `FlowRuntimeOverlay` 新增字段（全部 `#[serde(default)]`）
| 字段名 | 类型 | 必填 | 默认值 | 说明 |
|---|---|---|---|---|
| `design_revision` | `u32` | 否 | `0` | 方案修订版本号；生成方案、增量同步、挑刺返工、Bug 改方案或重写方案时递增 |
| `design_docs_sha256` | `Option<String>` | 否 | `None` | 汇总全部业务仓 `overall-design.md`/`design.md`/`specs/**/*.md`/`tasks.md`（排除 `proposal.md` 与 `bugs/`）指纹 |
| `tasks_synced_design_rev` | `u32` | 否 | `0` | 当前任务清单对齐的最近一次 `design_revision`，用于判断开发轻横幅提示 |
| `design_critic_dispatched_design_rev` | `Option<u32>` | 否 | `None` | 最近一次派发挑刺时的 `design_revision` |
| `design_critic_reviewed_design_rev` | `Option<u32>` | 否 | `None` | 最近一次通过挑刺确认时的 `design_revision` |
| `deliveries` | `Vec<DeliveryRecord>` | 否 | `[]` | 按阶段与轮次记录的多轮交付检查点历史时间轴 |

#### 1.1 `CriticVerdict` 与 `SpecAmendment` 扩展字段及 `CriticStepInput` 双版本对齐规则
`CriticVerdict` 新增 `#[serde(default)] pub design_revision: u32`（默认 `0`，上报或人工确认挑刺结论时写入当前 `overlay.design_revision`）；`SpecAmendment`（`flow.rs:208`）新增 `#[serde(default)] pub source_bug_ids: Vec<u32>`（持久化两段式变更绑定的 Bug ID，防止探索切换工作区或重启后丢失）；`OpenSpecDispatchState`（`state.rs:383`）同步新增 `amend_source_bug_ids: Vec<u32>` 承接阶段一探索至阶段二拍板过渡。

`CriticStepInput` 双版本校验规则：
- **存量兼容（`cur_design_rev == 0`）**：`design_rev` 视为兼容对齐，保持既有仅按提案/同步版本判断的逻辑；
- **严格双版本对齐（`cur_design_rev > 0`）**：`verdict_ok()` MUST 同时校验 `outcome == Pass && verdict_ver == cur_ver && verdict_design_rev == cur_design_rev && reviewed_version == Some(cur_ver) && reviewed_design_rev == Some(cur_design_rev)`；当仅修订方案（`design_revision` 递增而 `cur_ver` 未变）时自动失效；
- **徽标优先级**：`派发中 (None)` > `已跳过` > `挑刺阻塞 (双版本对齐)` > `已通过 (verdict_ok)` > `已挑刺·待确认 (dispatched 双版本对齐)` > **`已过期 · 需重审`（存在历史 `verdict` 但 `(verdict_ver, verdict_design_rev) != (cur_ver, cur_design_rev)`）** > `未审查`。

#### 2. `DeliveryRecord` 结构体字段定义
| 字段名 | 类型 | 必填 | 默认值 | 说明 |
|---|---|---|---|---|
| `id` | `String` | 是 | 无 | 唯一记录标识（如 `deliv-<ts>-<seq>`） |
| `timestamp` | `i64` | 是 | 无 | 提交完成时的 Unix 秒级时间戳 |
| `scope` | `String` | 是 | 无 | 交付作用域字符串：`requirement` / `design` / `tasks` / `bugs` / `all` |
| `proposal_version` | `u32` | 否 | `0` | 本次交付时的提案版本号 |
| `design_revision` | `u32` | 否 | `0` | 本次交付时的方案修订号 |
| `repo_name` | `String` | 是 | 无 | 交付目标仓库名称（或 `SpecHub` 仓名） |
| `branch` | `String` | 否 | `""` | 提交所在分支名称 |
| `commit_sha` | `Option<String>` | 否 | `None` | 提交产生的短 SHA（本地模式仅同步时为 `None`） |
| `commit_subject` | `String` | 否 | `""` | 提交首行摘要或本地同步描述 |
| `files` | `Vec<String>` | 否 | `[]` | 本次精确提交的文件相对路径列表 |
| `included_task_keys` | `Vec<String>` | 否 | `[]` | 本次增量覆盖的已完成任务 key（供下轮提交模板去重过滤） |
| `included_bug_ids` | `Vec<u32>` | 否 | `[]` | 本次增量覆盖的关联 Bug ID 列表 |
| `pushed` | `bool` | 否 | `false` | 本次交付是否已成功推送到远端 |

#### 3. `BugReqChangeSource` / `BugReqChangeStatus` 与 `BugRecord` 增量扩展
新增枚举（`#[serde(rename_all = "snake_case")]`）：
- `BugReqChangeSource`：`DeveloperAmend`（`developer_amend`） | `ExternalPmUpdate`（`external_pm_update`）
- `BugReqChangeStatus`：`LocalAmending`（`local_amending`） | `ExternalPending`（`external_pending`） | `ProposalSynced`（`proposal_synced`）

`BugRecord` 新增字段（全部 `#[serde(default)]`）：
| 字段名 | 类型 | 必填 | 默认值 | 说明 |
|---|---|---|---|---|
| `req_change_source` | `Option<BugReqChangeSource>` | 否 | `None` | 需求变更来源路径（站内开发者改 / 外部产品改） |
| `req_change_status` | `Option<BugReqChangeStatus>` | 否 | `None` | 需求变更当前联动状态 |
| `req_external_note` | `Option<String>` | 否 | `None` | 选择「等产品改需求」时记录的外部备注或需求单链接 |
| `linked_proposal_version` | `Option<u32>` | 否 | `None` | 关联同步后的 `proposal.md` 版本号 |
| `linked_amendment_rev` | `Option<u32>` | 否 | `None` | 关联同步后的修订流水号（对应 `amendments` 长度） |

#### 4. `bug_stage` 推导与 BUG 子导航映射规则
```rust
pub fn bug_stage(bug: &BugRecord, tasks: &[FlowTask]) -> &'static str {
    if bug.closed_at.is_some() {
        return "已关闭";
    }
    let Some(triage) = bug.triage.as_ref().filter(|t| t.confirmed) else {
        return "待归因";
    };
    if triage.kind == BugKind::Requirement {
        match bug.req_change_status {
            Some(BugReqChangeStatus::ExternalPending) => return "等产品改需求",
            None => return "待分流",
            Some(BugReqChangeStatus::LocalAmending | BugReqChangeStatus::ProposalSynced) => {
                if bug.revision_pending || bug.fix_task_key.is_none() {
                    return "修订中";
                }
            }
        }
    }
    if bug.revision_pending {
        return "修订中";
    }
    let fix_status = bug
        .fix_task_key
        .as_deref()
        .and_then(|k| tasks.iter().find(|t| t.key == k))
        .map(|t| t.status);
    if fix_status == Some(SwarmTaskStatus::Review) {
        "待验证"
    } else {
        "修复中"
    }
}
```
BUG 子导航筛选映射：
- `全部`：展示所有未归档隐藏的 Bug（含已关闭，按未关闭优先排序）
- `待归因`：`bug_stage == "待归因"`
- `分流中`：`bug_stage ∈ {"待分流", "等产品改需求", "修订中"}`
- `修复中`：`bug_stage == "修复中"`
- `待验证`：`bug_stage == "待验证"`

### 4.3 本地 IPC / `arbiter-ctl` 与 `arbiter-git` 接口契约

#### 1. 新增 IPC 变体 `IpcRequest::SpecBugLinkProposal`（`protocol.rs` / `hub.rs`）
`cmd = "spec_bug_link_proposal"`，对应 `arbiter-ctl spec bug link-req <id> [--external "<备注>"] [--sync] [--absorbed "<原因>"]`：
| 字段名 | 类型 | 必填 | 默认值 | 说明 |
|---|---|---|---|---|
| `id` | `u32` | 是 | 无 | 目标 Bug ID（支持 `#N` 前缀） |
| `external_note` | `Option<String>` | 否 | `None` | 传 `--external` 时置为 `ExternalPmUpdate` + `ExternalPending` 并保存备注 |
| `sync` | `bool` | 否 | `false` | 将关联 Bug 标记为 `ProposalSynced` 并回写当前 `proposal_version` 与 `amendment_rev` |
| `absorbed_reason` | `Option<String>` | 否 | `None` | 传 `--absorbed` 时以「需求已吸收·无需修复任务」直接关闭该 Bug |

服务端严格校验规则：
- 目标 Bug 必须存在、未关闭（`closed_at.is_none()`）且已确认归因为 `BugKind::Requirement`；不满足时直接返回错误 `IpcResponse { ok: false, .. }`；
- 三种操作模式严格互斥：`external_note.is_some()`、`sync == true`、`absorbed_reason.is_some()` 必须恰好选其一（不可同时传入或全空）。

请求与响应示例 JSON：
```json
// Request
{
  "workspace_id": "59bc28a3-472d-4ef6-be9d-513837790a1c",
  "from_agent": "agy-1",
  "auth_token": "...",
  "request": {
    "cmd": "spec_bug_link_proposal",
    "id": 3,
    "external_note": "已反馈产品经理在总仓更新需求",
    "sync": false,
    "absorbed_reason": null
  }
}
// Response
{
  "ok": true,
  "message": "已将 BUG-3 标记为等待外部需求更新",
  "data": {
    "id": 3,
    "stage": "等产品改需求",
    "req_change_source": "external_pm_update",
    "req_change_status": "external_pending",
    "linked_proposal_version": null
  }
}
```
同时 `SpecStatus` 响应 `data` 加法扩充 `design_revision`（`u32`）与 `tasks_synced_design_rev`（`u32`），现有字段保持不变。

#### 2. `hub.rs` 增量状态维护与精准 Bug 回写改造
- `flow_sync_design_from_disk`（`hub.rs:6101-6227`）：检测到设计文档指纹或内容变动时递增 `overlay.design_revision += 1`、更新 `design_docs_sha256`、清除 `design_critic_reviewed_version` 与 `design_critic_reviewed_design_rev` 并将校验状态标记为过期；`hub.rs:6191` 仅精准推进 `Design` 类（`revision_pending && revision_dispatched_at.is_some()`）与 `Requirement` 类（`req_change_status ∈ {LocalAmending, ProposalSynced}` 且 `revision_pending` 且已派发或属于关联 `amendment.source_bug_ids`）的 Bug，绝不误伤 `待分流` 或 `ExternalPending` 状态的其他 Bug。
- 废弃 `state.rs:20723` 无差别调用 `flow_record_revision_dispatch(ws_id, BugKind::Requirement, "user")`，改为按当前绑定 `source_bug_ids` 调用 `flow_record_revision_dispatch_for_bugs(ws_id, &bug_ids, "user")`。
- `flow_record_delivery(ws_id, record: DeliveryRecord)`：追加 `DeliveryRecord` 至 `overlay.deliveries` 并写入一条简洁 `StageFlowEvent { kind: StageDeliver }`。
- `flow_mark_bug_req_path` & `flow_bind_amend_source_bugs` & `flow_close_bug_absorbed`：分别处理路径 A/B 初始化、仅对 `source_bug_ids` 精准写入 `linked_proposal_version`/`linked_amendment_rev`、以及「需求已吸收」关闭并写入 `bugs/BUG-N.md`。
- `flow_submit_task` / `flow_reject_task` / `flow_reopen_task`：当任务状态进入提交/打回/重开时，自动将 `overlay.checks` 中已通过的 `FlowCheckKind::Command` 项标记为 `FlowCheckStatus::Stale`。

#### 3. `arbiter-git` 临时索引精确提交与边界守卫
- `ChangedFile`（`arbiter-git/src/lib.rs:41`）新增 `#[serde(default)] pub orig_path: Option<String>`，`scan_repo_status`（`L496`）解析 `git status -z` 的 `R`/`C` 记录时保存旧路径至 `orig_path` 而不再丢弃。
- 导出 `pub fn has_origin_remote(repo_dir: &Path) -> bool`（优先复用 `list_repo_remotes` 非空判断以兼容非 `origin` 远端名）、`pub fn has_upstream(repo_dir: &Path) -> bool`、`pub fn scan_single_repo_status(...) -> Result<RepoGitStatus>`、`pub fn head_short_sha(repo_dir: &Path) -> Option<String>`，新增 `pub fn count_unpushed_commits_fallback(repo_dir: &Path, base_branch: &str) -> usize`（无 `@{upstream}` 时用 `git rev-list --count <base_branch>..HEAD` 兜底）。
- **改造 `commit_selected_changes(repo_dir, message, Some(paths))` 为临时 `GIT_INDEX_FILE` 隔离提交**（废弃 `git reset HEAD -- .` 与 `git add -N` + `--only`）：
  1. **合并态守卫**：检测 `<git_dir>/MERGE_HEAD`、`CHERRY_PICK_HEAD`、`REVERT_HEAD` 存在时立即拒绝部分路径提交并返回明确错误；
  2. **重命名路径展开**：根据工作区状态将 `Renamed` 项展开为 `(orig_path, rel_path)` 路径集合；
  3. **临时索引 RAII 隔离提交**：创建 `<git_dir>/arbiter-partial-index-<pid>-<uuid8>`（`Drop` 守卫保证任意失败或 panic 均自动删除，零残留）；通过环境变量 `GIT_INDEX_FILE` 执行：① 若存在 `HEAD` 先 `git read-tree HEAD`（兼容 **unborn branch** 无 `HEAD` 首次提交场景，unborn 时跳过 `read-tree` 直接从空索引构建）；② `git add -A -- <expanded_paths...>`；③ 校验 `git diff --cached --quiet` 非零（有真实变更）；④ `git commit -m <message>`；
  4. **真实索引对齐**：仅当 `git commit` 成功后，对真实索引执行 `git reset --mixed HEAD -- <expanded_paths...>` 同步已提交路径的 HEAD 状态，完整保留用户未勾选的既有已暂存（staged）文件；若中途任意步骤失败，真实索引与工作区均保持原样无任何残留。

### 4.4 OpenSpec 协同模式自适应、后台异步缓存与文件级作用域匹配

#### 1. 主线程零阻塞缓存与四种 OpenSpec 协同模式识别
`deliver_pending_repo_count` 与 `collect_deliver_repo_summaries` 均在 GPUI `render()` 热路径调用，MUST **100% 只读内存缓存**，严禁在渲染线程同步 spawn `git` 子进程。`MainDirect` 需求总仓 Git 状态、远端列表（`list_repo_remotes`）以及 `count_unpushed_commits_fallback` 全部放入后台 `refresh_diffs` 异步任务刷新（受 `(ws_id, diff_refresh_seq)` 代次守卫），写入 `ArbiterApp` 缓存字段：`cached_main_direct_spec_hub_status`、`cached_spec_root_has_remote`、`cached_repo_unpushed_counts`。

```rust
enum SpecCollabMode {
    LocalDir,         // UI: "本地模式"
    RemoteBranchPr,   // UI: "远程分支"
    RemoteMainDirect, // UI: "直连主干"
    SingleRepoRemote, // UI: "单仓远程"
}

// 100% 读取后台异步缓存结果，零主线程 Git I/O
fn detect_spec_collab_mode(
    project: &RootProject,
    ws: &Workspace,
    spec_root: &Path,
    cached_spec_root_has_remote: bool,
    mounted_biz_repos_with_remote: &[PathBuf],
) -> SpecCollabMode {
    if !cached_spec_root_has_remote {
        return SpecCollabMode::LocalDir;
    }
    match &project.spec_hub {
        Some(hub) if hub.mode == SpecHubMode::BranchPr => SpecCollabMode::RemoteBranchPr,
        Some(hub) if hub.mode == SpecHubMode::MainDirect => SpecCollabMode::RemoteMainDirect,
        _ => {
            if !ws.is_worktree() {
                SpecCollabMode::SingleRepoRemote
            } else if mounted_biz_repos_with_remote
                .iter()
                .any(|p| spec_root.starts_with(p) || same_normalized_path(spec_root, p))
            {
                // 单业务仓 Worktree 且提案位于已挂载业务仓内
                SpecCollabMode::SingleRepoRemote
            } else {
                SpecCollabMode::LocalDir
            }
        }
    }
}
```
#### 2. `collect_deliver_repo_summaries`、文件级作用域匹配与纯推送分支
1. **主动纳入 `MainDirect` 需求总仓**：当 `detect_spec_collab_mode` 为 `RemoteMainDirect` 时，读取后台缓存的 `cached_main_direct_spec_hub_status` 主动生成 `is_spec_hub = true, is_main_direct_spec_hub = true` 摘要项。
2. **本地模式排除计数与提交**：当模式为 `LocalDir` 时，`deliver_pending_repo_count` 不计入 `spec_root` 文档改动；抽屉切至 `需求` 作用域时提示 `本地模式 · 不提交 Git`（多仓 Worktree 仅提供「同步提案至各业务仓」）。
3. **文件级作用域预选规则**（`change_dir_name` 取 `DeliverRepoSummary.spec_change_dir_name` 或回退 `slug`，兼容 `<slug>-<change_id>`）：
```rust
fn match_file_for_deliver_scope(
    rel_path: &str,
    scope: DeliverScope,
    change_dir_name: &str,
    is_main_direct_spec_hub: bool,
) -> bool {
    let change_prefix = format!("openspec/changes/{change_dir_name}/");
    if is_main_direct_spec_hub {
        // 主干目录高危隔离：仅允许当前变更目录，严禁勾选其他需求或业务文件
        return rel_path == format!("{change_prefix}proposal.md")
            || rel_path == format!("{change_prefix}.openspec.yaml")
            || (scope == DeliverScope::All && rel_path.starts_with(&change_prefix));
    }
    match scope {
        DeliverScope::Requirement => {
            rel_path == format!("{change_prefix}proposal.md")
                || rel_path == format!("{change_prefix}.openspec.yaml")
        }
        DeliverScope::Design => rel_path == format!("{change_prefix}design.md")
            || rel_path == format!("{change_prefix}overall-design.md")
            || rel_path == format!("{change_prefix}tasks.md")
            || rel_path == format!("{change_prefix}test-plan.md")
            || rel_path.starts_with(&format!("{change_prefix}specs/")),
        DeliverScope::Bugs => rel_path.starts_with(&format!("{change_prefix}bugs/"))
            || rel_path == format!("{change_prefix}test-plan.md")
            || rel_path == format!("{change_prefix}tasks.md")
            || !rel_path.starts_with("openspec/"),
        DeliverScope::Tasks => rel_path == format!("{change_prefix}tasks.md")
            || !rel_path.starts_with("openspec/"),
        DeliverScope::All => true,
    }
}
```
4. **区分纯推送与精确提交，及异步捕获 `target_ws_id` 防串台**：
   - 当仓库选中文件 `!selected_files.is_empty()` 时，调用 `commit_selected_changes(&repo_path, &msg, Some(&selected_files))`（彻底禁止传入 `None`）后再推送；当 `dirty_cnt == 0 && (ahead > 0 || unpushed_fallback > 0)`（**纯推送已有本地提交**）时，抽屉允许直接跳过提交调用 `push_repo`，绝不向 `commit_selected_changes` 传入空切片 `Some(&[])`；
   - `MainDirect` 模式下提交/推送前检测到 `behind > 0` MUST 先执行 `git pull --ff-only`，若历史分叉立即中止并引导人工处理；
   - `ship_commit_repo` 与 `ship_push_repo` 在派发后台任务前 MUST 显式捕获 `target_ws_id`、`scope`、`proposal_version`、`design_revision`、`included_task_keys`、`included_bug_ids`，异步回调严格写入 `target_ws_id` 对应 overlay，禁止读取回调时刻的 `app.active_workspace_id`。

#### 3. 多轮增量提交信息模板算法
```rust
fn build_incremental_commit_msg(scope: DeliverScope, overlay: &FlowRuntimeOverlay, slug: &str) -> String {
    let delivered_tasks: HashSet<&str> = overlay.deliveries.iter()
        .flat_map(|d| d.included_task_keys.iter().map(String::as_str)).collect();
    let delivered_bugs: HashSet<u32> = overlay.deliveries.iter()
        .flat_map(|d| d.included_bug_ids.iter().copied()).collect();

    match scope {
        DeliverScope::Requirement => {
            let bug_refs: Vec<String> = overlay.bugs.iter()
                .filter(|b| b.linked_proposal_version == Some(overlay.proposal_version))
                .map(|b| format!("BUG-{}", b.id)).collect();
            if overlay.proposal_version <= 1 { format!("docs({slug}): 定稿需求提案") }
            else if bug_refs.is_empty() { format!("docs({slug}): 更新需求提案 v{}", overlay.proposal_version) }
            else { format!("docs({slug}): 更新需求提案 (refs {})", bug_refs.join(", ")) }
        }
        DeliverScope::Design => {
            if overlay.design_revision <= 1 { format!("docs({slug}): 完成方案设计与任务拆分") }
            else { format!("docs({slug}): 增量修订方案与任务") }
        }
        DeliverScope::Tasks => {
            let new_done: Vec<&FlowTask> = overlay.tasks.iter()
                .filter(|t| t.status == SwarmTaskStatus::Done && !delivered_tasks.contains(t.key.as_str()))
                .collect();
            // 仅列举本轮新增 Done 任务（最多 5 条 + "等 N 项"），避免反复抄旧任务
            format_tasks_commit_msg(slug, &new_done)
        }
        DeliverScope::Bugs => {
            let new_bugs: Vec<&BugRecord> = overlay.bugs.iter()
                .filter(|b| !delivered_bugs.contains(&b.id) && matches!(bug_stage(b, &overlay.tasks), "待验证" | "已关闭"))
                .collect();
            format_bugs_commit_msg(slug, &new_bugs)
        }
        DeliverScope::All => format!("feat({slug}): 阶段同步交付"),
    }
}
```

### 4.5 四层变更传播、多仓指纹扫描与重写方案双策略
1. **多仓 `compute_design_docs_sha256` 算法**：接收主仓及全部业务子仓变更目录（含 `extra_dirs`）`repo_change_dirs: &[(String, PathBuf)]`，按 `(repo_name, rel_path)` 严格排序读取各目录下的 `overall-design.md`、`design.md`、`tasks.md`、`test-plan.md` 与递归排序后的 `specs/**/*.md`（**显式排除 `proposal.md` 与 `bugs/**`**），拼接 `repo_name\0相对路径\0内容` 计算 SHA-256 十六进制字符串。轮询刷新 `OpenSpecWorkspaceSnapshot` 时比对磁盘指纹与 `overlay.design_docs_sha256`：若发生手工改盘变化，自动递增 `design_revision`、刷新指纹并清除 `design_critic_reviewed_version`/`design_critic_reviewed_design_rev` 且失效 `validate_snapshot`。
2. **四层传播明细**：
   - 需求层变更 → `方案` 顶部 32px 轻横幅 `需求已变 · 需增量同步`（`[增量同步]`）；
   - 方案层变更（`sync-design`、Bug 改方案、重写方案、增删子仓、手工改盘）→ 递增 `design_revision`，清除 `design_critic_reviewed_version` 与 `design_critic_reviewed_design_rev`（保留最近 `design_critic_verdict` 供对比并标为「已过期 · 需重审」），标脏 `validate_snapshot`；当 `design_revision > tasks_synced_design_rev` 且已有任务时，`开发` 顶部展示 32px 单行轻横幅 `方案已修订 · 待核对任务`（`[核对标记]`）；
   - 开发层变更（`submit` / `reject` / `reopen` / 普通任务点击「反馈方案不足」）→ 已通过的 `FlowCheckKind::Command` 自动转 `Stale`；「反馈方案不足」将 `TaskDesignFeedbackContext { task_key, title, note }` 写入 `ArbiterApp` 并切入 `BoardSubView::Design` 触发原地增量修订；
   - **全量重写双策略底层派发**：当工作区存在任意 `status != Todo` 的任务且用户从 `···` 点击「重写方案」时，二次确认弹窗提供双策略，分别由新增的 `dispatch_openspec_plan_bundle_with_mode(preserve_done_tasks: bool)` 驱动（不复用依赖 `proposal` diff 的 `incremental_recompute`）：
     - **「增量重构（保留未受影响已完成任务）」**（`preserve_done_tasks = true`）：Prompt 注入当前 `[x]` 已完成任务列表及既有实现边界，约束 AI 原地重构方案与未完成任务、严禁覆盖或撤销未受影响已完成任务及代码；
     - **「全部重规划」**（`preserve_done_tasks = false`）：按全量规划 Prompt 重写方案与任务并递增 `design_revision`。

### 4.6 前端模块化拆分、单入口去重与极简文案设计

#### 1. `crates/arbiter-app/src/board/` 模块边界矩阵
| 目标文件 | 核心职责 |
|---|---|
| `board/mod.rs` | 看板根容器、44px 极简顶栏（4 纯文字主 Tab + 唯一主 CTA + `交付 (N)` + `···` 收口菜单）、右侧 `h_resizable` 交付抽屉宿主 |
| `board/subbar.rs` | 36px 无框纯文字子导航、32px 单行轻漂移横幅、`320px` 左清单 + 右原地详情骨架、活跃派发态轻条、`render_board_session_selector` |
| `board/req_view.rs` | `需求` 3 子视图（`提案` / `孵化` / `变更记录`）同构双栏 |
| `board/design_view.rs` | `方案` 3 子视图（`方案文档` / `挑刺与校验` / `涉及仓库`）同构双栏，完整渲染 `CriticVerdict` 正文与 `ValidateSnapshot` 报告 |
| `board/tasks_view.rs` | `开发` 同构双栏（`320px` 扁平任务清单 + 右侧原地任务详情 + 「反馈方案不足」+ 「推进状态」） |
| `board/bugs_view.rs` | `BUG` 独立同构双栏（5 状态子导航 + `按归因分组` + P0–P3/关键词筛选 + `bugs/BUG-N.md` 富文本与缩略图点击弹独立 Lightbox + 归因改判 + 双路径转需求 + 倒序流转时间线） |
| `board/deliver_drawer.rs` | 右侧 `420–540px` 非阻塞交付抽屉（Tab 1 阶段交付 + 唯一本地自检折叠区 + 增量交付时间轴；Tab 2 归档收尾 4 步向导） |

#### 2. `ArbiterApp` 新增状态字段（全部按 `WorkspaceId` 隔离或随切换清零）
- 视图与筛选隔离：`board_req_subtab: HashMap<WorkspaceId, ReqSubTab>`（`Proposal | Discovery | History`）、`board_design_subtab: HashMap<WorkspaceId, DesignSubTab>`（`Docs | Critic | Repos`）、`board_task_filter: HashMap<WorkspaceId, TaskFilterTab>`（`All | Todo | Doing | Review | Done`）、`board_bug_filter: HashMap<WorkspaceId, BugFilterTab>`（`All | Unconfirmed | Triaging | Fixing | Verifying`）、`board_bug_group_by_kind: bool`、`board_bug_severity_filter: Option<BugSeverity>`、`board_bug_search: String`、`board_selected_bug_id: HashMap<WorkspaceId, u32>`、`board_selected_repo_name: HashMap<WorkspaceId, String>`。
- 交付抽屉与文件勾选：`deliver_drawer_open: bool`、`deliver_drawer_tab: DeliverDrawerTab`（`StageDeliver | Archive`）、`deliver_selected_files: HashMap<String, HashSet<String>>`（key 为 `repo_path` 字符串，与 `diff_unchecked_files` 严格分离）。
- 上下文联动：`amend_source_bug_ids: Vec<u32>`（同时持久化至 `OpenSpecDispatchState.amend_source_bug_ids` 与 `SpecAmendment.source_bug_ids`）、`task_design_feedback_context: Option<TaskDesignFeedbackContext>`、`show_create_task_modal: bool`、`create_task_title_input` / `create_task_depends_input` / `create_task_assignee`。
- 附件 Lightbox 独立弹出与无幽灵底层弹窗修复：`modals.rs::render_modal_overlay` 早退守卫 MUST 补充 `&& !app.show_create_task_modal && app.attachment_image_preview.is_none()`；同时将 `card` 从无条件兜底 `else { render_batch_merge_summary_modal }` 改为 `Option<AnyElement>`（增加 `else if app.show_create_task_modal`，将 `batch_merge_summary` 收敛为 `else if let Some(results) = app.batch_merge_summary.clone()`，末尾 `else { None }`），彻底消除无其他弹窗开启时独立点击缩略图弹出 Lightbox 背后出现幽灵空白批量合并弹窗的缺陷。

#### 3. 快捷键终端保护与 `Esc` 关闭链分流
- `⌘D`：仅在 `active_tab == MainTab::Board` 且非文本输入框焦点时切换 `deliver_drawer_open`。
- `⌘N`：在 `MainTab::Code` 维持原有 `NewCodeFile`；在 `MainTab::Board` 时，macOS 使用 `platform`（非 macOS 须排除终端视图与输入框焦点以保护终端内 `Ctrl+N` 向下移动历史快捷键），若 `BoardSubView::Bugs` 则 `open_bug_modal`，否则打开 `show_create_task_modal`。
- `⌘K` / `⌘P`：严禁在 `main.rs` 注册全局 `KeyBinding::new("cmd-k", GlobalSearch, None)`（完整保留 `terminal_view.rs:858` 的 `Cmd+K` 终端清屏并清历史）；改为在 `on_key_down` 冒泡阶段仅当 `!this.is_terminal_focused(window, cx)` 时响应 `Cmd+K` 触发 `GlobalSearch`，`⌘P` 保持原有全局搜索。
- `Esc` 优先级链（`main.rs:961-1070`）：`attachment_image_preview` 与 `mermaid_lightbox` 处于最高优先（位于 `show_amend_modal`/`close_all_modals` 之前，确保在提 Bug 弹窗内预览大图时按 `Esc` 仅关 Lightbox 而不误关底层弹窗）→ `show_create_task_modal` 与其他打开中模态弹窗 → `···`/Popover 下拉菜单 → `deliver_drawer_open`。

### 4.7 外部对接字段映射、缓存与 MQ 契约
无（不涉及外部 HTTP 对接、分布式缓存或 MQ 消息契约）。

---

## 5. 边界条件与风险降级

1. **新 Worktree 分支无 `@{upstream}` 导致 `ahead == 0` 漏判**：通过 `count_unpushed_commits_fallback` 回退计算 `base_branch..HEAD` 提交数，避免新分支首次本地提交后在交付抽屉被误判为「无未推送提交」。
2. **`commit_selected_changes` 暂存区误清与 Git 边界风险**：改用临时 `GIT_INDEX_FILE` 隔离提交路径，显式拦截 `MERGE_HEAD` / `CHERRY_PICK_HEAD` / `REVERT_HEAD` 合并态，支持 unborn branch 首次提交与 `Renamed` (`orig_path`) 双路径提交，commit 失败后通过 RAII 清理零残留；编写 `arbiter-git` 临时仓库单测验证：预置已暂存文件 A + 修改文件 B + 未跟踪文件 C，仅勾选 B 提交时，A 仍保持 staged 且不进入本次 commit。
3. **`MainDirect` 主干仓混杂其他需求改动与阻塞风险**：状态读取完全放入后台 `refresh_diffs` 异步缓存（零主线程 Git I/O），严格锁定默认勾选且仅允许勾选当前 `<change_dir_name>` 下的 `proposal.md` 与 `.openspec.yaml`（`All` 作用域限当前变更目录），提交推送前若 `behind > 0` 强制 `git pull --ff-only`，发生分叉立即阻断并给出明确错误提示，绝不 `git add -A` 或强推；纯推送场景（`dirty_cnt == 0 && ahead > 0`）直接走 `push_repo` 不触发空提交；异步回调捕获 `target_ws_id` 严防切工作区串台写 `DeliveryRecord`。
4. **本地目录模式（无 `.git` / 无 `remote`）**：完全跳过 Git 扫描/拉取/提交操作，顶栏 `交付 (N)` 不计入本地 `spec_root` 文档改动；BUG 路径 B 依赖 `ProposalBaseline.content_sha256` 探测磁盘变化并提示一键关联，零 Git 报错。
5. **`flow_sync_design_from_disk` 遗留 `revision_pending` 坑**：结合 `source_bug_ids` 与 `req_change_status` 状态精准收敛 Bug 阶段，同时保留旧数据无 `source_bug_ids` 时的兼容分支。
6. **存量数据零破坏与回滚策略**：所有新增持久化字段标注 `#[serde(default)]`，反序列化旧 `~/.arbiter/workspaces/<ws_id>/flows/*.json` 零报错；旧版二进制（如回退）亦因 `serde` 默认忽略未知字段而无损坏风险；如重构需局部回退，可通过 Git 分支按模块级原子回退。
7. **多工作区并行隔离与异步代次守卫**：切换工作区或变更时同步重置 `deliver_selected_files`、`amend_source_bug_ids`、`task_design_feedback_context`、`attachment_image_preview`、`show_create_task_modal`，异步回调沿用 `should_apply_workspace_seq_response` 校验防止串台或抢夺焦点。
