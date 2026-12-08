# 自测与验收计划（board-lifecycle-ux-overhaul）

## 1. 编译、自动化单测与静态检查命令

在业务仓根目录 `/Users/zhao.zhao/project/self-dev/.worktrees/board-lifecycle-ux-overhaul/arbiter` 执行以下命令：

```bash
# 1. 全 Workspace 编译检查
cargo check --workspace

# 2. 核心 Crate 单元测试（数据模型兼容、IPC、临时索引精确提交、应用状态逻辑）
cargo test -p arbiter-swarm
cargo test -p arbiter-git
cargo test -p arbiter-ctl
cargo test -p arbiter-app

# 3. 桌面应用无窗口端到端自检
cargo run -p arbiter-app -- --self-check

# 4. 内部调度术语与冗长文案静态巡检（期望 UI 渲染字符串中无命中）
rg -n "波次|BranchPr|MainDirect|DeveloperAmend|拍板生成/更新完整需求文档|派给审查做方案挑刺|撤销已同步标脏（退回基线对齐）" crates/arbiter-app/src/board/ crates/arbiter-app/src/modals.rs
```

---

## 2. 主流程核心测试用例

| 用例编号 | 覆盖能力 | 操作步骤与输入 | 预期可观察结果 |
|---|---|---|---|
| `TC-01` | 极简顶栏与四阶段同构双栏 | 打开任意已绑定变更的工作区看板，依次点击 `需求`、`方案`、`开发`、`BUG` 及各自二级子导航 | 顶栏仅含 4 纯文字主 Tab（无 `v2`/`r2`/数字角标）+ `[唯一主 CTA]` + `[交付 (N)]` + `[···]`；四阶段及子视图全部渲染为 36px 无框子导航 + `320px` 紧凑（40px 行高）左清单 + 右侧原地详情；`1440px` 屏幕无横向溢出 |
| `TC-02` | 需求 3 子视图与孵化内聚 | 在「需求」依次切换 `提案`、`孵化`、`变更记录` | `提案` 右侧原地预览 `proposal.md` 且顶栏仅保留 `发起变更`/`外部打开`；`孵化` 替代原顶部固定横幅并支持一键转正；`变更记录` 原地展示行级 Diff 与外部漂移探测 |
| `TC-03` | 方案挑刺正文与涉及仓库双栏 | 挑刺 Agent 执行 `arbiter-ctl spec critic block "并发锁顺序有死锁风险"` 后查看「方案 → 挑刺与校验」；在 Worktree 工作区切至「方案 → 涉及仓库」 | 「挑刺与校验」右侧原地展示阻塞结论全文、上报终端、时间戳与 `ValidateSnapshot` 完整报告，详情顶栏收口 `标为通过`/`重新挑刺`/`重新校验`；「涉及仓库」左侧显示仓库清单、右侧展示角色/主仓切换/`调整子仓`/`自动补充`开关及建议决策卡 |
| `TC-04` | 开发扁平清单、新建任务与回流 | 在「开发」按 `⌘N` 创建带前置依赖 `T-101` 的新任务 `T-102`；点击 `开始执行`；打开普通任务详情点击「反馈方案不足」 | `⌘N` 弹窗仅含标题/前置依赖/执行者（无「波次」）；仅无阻塞任务自动进入并发派发；点击「反馈方案不足」携带 `T-102` 上下文跳回「方案」原地待修订 |
| `TC-05` | BUG 工作台、富文本与大图 Lightbox | 在「BUG」点击主 CTA「提 Bug」（或 `⌘N`）粘贴 PNG 截图并提交；随后在无其他弹窗开启时点击详情中的截图缩略图 | 自动切换选中新建 `BUG-N`；右侧原地完整渲染 `bugs/BUG-N.md` 富文本与缩略图；点击缩略图直接弹出 `860×640` 大图 Lightbox，按 `Esc` 立即关闭 |
| `TC-06` | 终端全宽视图 | 从顶栏切换至「终端」主视图 | 暗色终端全宽铺满工作区，无右侧速览抽屉开关及「返回看板」冗余按钮 |

---

## 3. 协同模式自适应交付与精确提交专项用例

| 用例编号 | 覆盖能力 | 操作步骤与输入 | 预期可观察结果 |
|---|---|---|---|
| `TC-07` | 本地目录模式（`LocalDir`） | 打开 `spec_root` 无 `.git` 或无 `remote` 的项目，修改 `proposal.md` | 顶栏 `交付 (N)` 不计入 `spec_root` 文档改动；按 `⌘D` 打开交付抽屉切至「需求」显示 `本地模式 · 不提交 Git`，不调用任何 Git 提交/推送命令 |
| `TC-08` | 直连主干模式（`RemoteMainDirect`）隔离 | 项目 `SpecHubMode::MainDirect` 且总仓另有一个未提交脏文件 `openspec/changes/other-slug/proposal.md`；总仓当前 `behind = 1` | 交付抽屉主动列出该 `SpecHub` 总仓；切「需求」仅默认勾选且只允许勾选当前变更目录下的 `proposal.md`/`.openspec.yaml`；提交推送前先执行 `git pull --ff-only`，仅提交当前变更，`other-slug` 保持未提交 |
| `TC-09` | 临时索引精确提交不破坏暂存区 | 业务仓存在手动 `git add` 的文件 `A.rs`、工作区修改文件 `B.rs`、未跟踪文件 `C.rs`；抽屉仅勾选 `B.rs` 与 `C.rs` 执行提交 | `commit_selected_changes(Some(&["B.rs", "C.rs"]))` 通过临时 `GIT_INDEX_FILE` 生成新提交仅包含 `B.rs` 与 `C.rs`；`git diff --cached --name-only` 仍保留已暂存的 `A.rs` |
| `TC-10` | 新建 Worktree 分支无 upstream 计数 | 在尚无 `@{upstream}` 的新 Worktree 分支提交 1 个本地 commit | `count_unpushed_commits_fallback` 统计相对基准分支存在 `1` 个未推送提交，抽屉正确显示待推送并允许纯推送 |
| `TC-11` | 多轮增量交付模板与时间轴 | 第 1 轮完成 `T-101` 并通过抽屉提交；第 2 轮完成 `T-102` 后再次打开抽屉点击 `✨` 生成提交说明 | 第 2 轮默认提交说明仅列出 `T-102` 而不重复抄写 `T-101`；抽屉底部「交付记录 (2)」时间轴展示两轮各自短 SHA、作用域与覆盖范围 |
| `TC-12` | 抽屉 Tab 2 归档收尾与不可逆边界 | 存在 1 个未关闭 Bug 但任务全部完成，切换抽屉至「归档收尾」并执行归档与推送 | 核对清单软提示未闭 Bug 计数但不阻断；若存在脏仓提供一键切回 Tab 1；触发外部归档推送/MR 后顶部明确展示「已进入外部不可逆状态」 |

---

## 4. `BugKind::Requirement` 双路径与四层变更传播用例

| 用例编号 | 覆盖能力 | 操作步骤与输入 | 预期可观察结果 |
|---|---|---|---|
| `TC-13` | 路径 A：开发者改需求精准回写 | 存在两个需求类 Bug（`BUG-1`、`BUG-2`）；在 `BUG-1` 点击「开发者改需求」提交变更并执行 `arbiter-ctl spec sync-design` | 弹窗头部显示 `关联缺陷 BUG-1` 并预填上下文与图片引用；同步后仅 `BUG-1` 写入 `linked_proposal_version` 并推进状态，`BUG-2` 保持原状不被误标 |
| `TC-14` | 路径 A：需求已吸收直接关闭 | 在 `BUG-1` 点击「需求已吸收·无需修复任务」并填入说明（或调用 `arbiter-ctl spec bug link-req 1 --absorbed "新需求已覆盖"`） | `BUG-1` 直接转为「已关闭」并写入 `bugs/BUG-1.md` 修订记录，不生成多余修复任务 |
| `TC-15` | 路径 B：等产品改需求双模式关联 | 在 `BUG-3` 点击「等产品改需求」（或 `spec bug link-req 3 --external "..."`），分别在远程 Git 规范仓推送更新与本地目录直接修改 `proposal.md` | `BUG-3` 衍生阶段显示「等产品改需求」；远程模式探测漂移后提示一键「拉取关联 BUG-3」，本地模式检测到 `content_sha256` 变更后提示一键关联（零 Git 命令） |
| `TC-16` | 四层变更传播与全量重写双策略 | ① 手工改写磁盘 `design.md`；② 在「开发」提交或打回任务；③ 存在 `Doing` 任务时从方案 `···` 点击「重写方案」 | ① `design_revision` 递增、`design_critic_verdict` 与 `validate_snapshot` 失效、开发顶部出现 `方案已修订 · 待核对任务`；② 已通过 `Command` 自检项自动变 `Stale`；③ 弹窗分别调用 `dispatch_openspec_plan_bundle_with_mode` 执行「增量重构」或「全部重规划」 |

---

## 5. 异常边界、存量兼容与新增专项回归用例

| 用例编号 | 覆盖能力 | 操作步骤与输入 | 预期可观察结果 |
|---|---|---|---|
| `TC-17` | 存量 `flows/*.json` 向前兼容 | 加载不包含 `design_revision` / `deliveries` / `req_change_source` / `source_bug_ids` 等新字段的历史工作区 JSON | 零报错反序列化，所有新字段安全取默认值，`CriticStepInput` 对 `cur_design_rev == 0` 兼容通过 |
| `TC-18` | 多工作区切换隔离与代次守卫 | 在工作区 A 打开新建任务弹窗并勾选交付文件，不提交直接点击左侧树切至工作区 B | 工作区 A 的弹窗关闭且 `deliver_selected_files` / `amend_source_bug_ids` / `task_design_feedback_context` 清零，后台旧请求回调不切走工作区 B 焦点 |
| `TC-19` | `⌘N`、`Cmd+K` 与 `Esc` 快捷键保护 | 在「文件」按 `⌘N`；在「BUG」按 `⌘N`；在「终端」聚焦按 `Cmd+K`；在非终端聚焦按 `Cmd+K`；同时打开抽屉与 Lightbox 时连续按 `Esc` | 「文件」`⌘N` 建代码文件，「BUG」`⌘N` 提 Bug；「终端」`Cmd+K` 仍执行清屏清历史，「看板/文件」`Cmd+K` 触发全局搜索；`Esc` 优先关 Lightbox 再关弹窗/抽屉 |
| `TC-20` | 深浅色双主题可读性 | 通过 TitleBar 切换 `Arbiter Light` 与 `Arbiter Dark`，浏览看板 4 阶段与交付抽屉 | 浅色模式呈现 `#FFFFFF`/`#F9FAFB`/`#E5E7EB`/`#2563EB` 线性极简风格；深色模式所有文字、分割线与状态点对比度清晰无反色遮挡 |
| `TC-21` | `design_revision` 挑刺失效与多仓指纹边界 | 需求版本不变下局部修订或手工改写多仓子仓 `design.md`（递增 `design_revision`）；随后仅修改 `proposal.md` 与 `bugs/BUG-1.md` | 子仓 `design.md` 修改使 `compute_design_docs_sha256` 变更、递增 `design_revision` 并使挑刺状态自动转为「已过期 · 需重审」；修改 `proposal.md`/`bugs/` 不误触发设计指纹失效 |
| `TC-22` | 临时索引提交 Git 边界、纯推送与防串台 | 在 `arbiter-git` 单测分别构造：`unborn branch`、`MERGE_HEAD` 合并态、带 `orig_path` 的 `Renamed` 文件、commit hook 失败场景；在交付抽屉对 `dirty_cnt == 0 && ahead > 0` 仓点推送；提交异步期间快速切换工作区 | `unborn` 首次提交成功且 `Renamed` 保留旧路径完整提交；`MERGE_HEAD` 被安全拦截；commit 失败后临时索引零残留；纯推送跳过 `commit_selected_changes` 直接 `push_repo`；`DeliveryRecord` 精准落盘至原 `target_ws_id` |
| `TC-23` | `change_id` 子仓匹配、单仓 Worktree 与热路径零阻塞 | 挂载带 `<slug>-<change_id>` 的子仓及 `.openspec.yaml`；使用单业务仓 Worktree（`spec_hub == None`）；高频触发看板 `render()` | `match_file_for_deliver_scope` 正确选中 `proposal.md`/`.openspec.yaml` 及 `Bugs` 下的 `tasks.md`；单业务仓 Worktree 识别为 `SingleRepoRemote`；`deliver_pending_repo_count` 全程只读异步缓存，零主线程 `git` 子进程 |
| `TC-24` | 路径 A 跨切换留存与 `SpecBugLinkProposal` 校验 | 路径 A 两段式探索期间切换工作区后再返回重开拍板，同时存在 `待分流` 与 `ExternalPending` Bug；分别对 `impl` Bug 或同时传 `--external --sync` 调用 `spec bug link-req` | `OpenSpecDispatchState` 与 `SpecAmendment` 保留 `source_bug_ids`，同步仅回写目标 Bug 不误伤其他 Bug；`spec bug link-req` 明确拒绝非 `requirement`/已关闭/互斥冲突请求 |
| `TC-25` | 独立 Lightbox 无幽灵底卡与弹窗内大图 `Esc` | 无其他弹窗开启时点击 BUG 缩略图；打开「提 Bug」弹窗预览附件大图后按 `Esc` | 独立弹出 Lightbox 背后无幽灵批量合并底卡；弹窗内按 `Esc` 仅关闭 Lightbox 而保留「提 Bug」弹窗草稿 |
