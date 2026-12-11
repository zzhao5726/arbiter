## Purpose

定义吸收自 Orca 的三大跨工作区协同交互能力（全局决策队列、Diff/代码行级批注草稿池与回流、全局通知铃铛与一键瞬移）以及策略 A 会话选区触发旁聊（原生 `/btw` 优先 + 独立多轮抽屉自动兜底）的技术契约。

## ADDED Requirements

### Requirement: 跨工作区全局决策队列与一键切入审批
系统 MUST 实时聚合全部工作区下处于 `AgentState::WaitingApproval` 或等待人工输入状态的会话生成 `DecisionQueueItem` 队列，在顶栏呈现未决计数徽标并支持展开抽屉预览上下文与一键切入对应工作区及终端窗口完成审批。

#### Scenario: 后台工作区审批阻塞即时上浮至全局决策队列并一键切入
- **WHEN** 用户当前位于工作区 A 编码，后台工作区 B 的 `@claude-1` 与工作区 C 的 `@codex-1` 先后进入 `WaitingApproval` 状态
- **THEN** 顶栏决策队列徽标计数实时递增为 2；展开抽屉按优先级与等待时间展示两项审批摘要，点击条目立即切换至对应工作区并聚焦目标终端

### Requirement: Diff 与代码行级批注草稿池及一键结构化回流 Agent
Diff 视图与代码视图 MUST 支持点击行号创建多条持久化于当前工作区的 `InlineReviewDraft` 行级评审批注（含仓库名、相对路径、起止行号、代码片段与评审意见），支持在草稿池查看/编辑/删除并点击「一键回流 Agent」批量格式投递至目标会话（兼容既有看板任务打回联动）。

#### Scenario: 添加多条 Diff 行级批注并一键批量回流修复
- **WHEN** 用户在 Diff 视图分别对 `a.rs:12-15` 与 `b.rs:48` 添加行级批注存入草稿池，随后点击「一键回流给 @claude-1」
- **THEN** 系统按统一 Markdown 结构汇总全部草稿片段与意见经 Bracketed Paste 投递至 `@claude-1` 并清空已发送草稿池（若绑定审阅中看板任务同步触发打回流转）

### Requirement: 全局通知铃铛、系统通知音效与一键瞬移定位
系统 MUST 在顶栏提供全局通知中心铃铛，汇总 Agent 任务完成、审批阻塞、终端 `BEL`/`OSC 9/99/777`、进程异常退出与网关熔断冷却事件为 `AppNotification`；支持在设置中心独立开关原生桌面通知与提示音，点击通知条目 MUST 一键瞬移切换工作区与聚焦终端。

#### Scenario: 终端触发 OSC 通知或 Agent 完成时聚合铃铛并支持一键瞬移
- **WHEN** 后台工作区终端输出 `OSC 9` 通知或某 Agent 完成任务触发 `Stop`，用户点击顶栏铃铛展开列表并点击该通知
- **THEN** 铃铛未读计数递增并按偏好触发桌面通知/提示音，点击条目后通知标记已读并瞬间切换至对应工作区并激活聚焦目标终端

### Requirement: 策略 A 会话选区旁聊（原生 /btw 优先与独立抽屉自动兜底）
选区触发旁聊（悬浮条/右键/`⌘⇧L`）MUST 纳入全部 13 款承诺内置 Agent 的能力矩阵核验：仅在 Wave 1 实测达标启用 `SingleFrameBracketedCr`（基线 `claude >= 2.1.72`，其余 12 款在 Wave 1 逐款核验达标启用）、版本达标、具备专属 `side_chat_confirm_patterns`、非 `alt_screen`、开 `BRACKETED_PASTE`、`<= 4096B`、`Idle` 且无草稿者，经 180ms 静止复核单帧直通；写出后 MUST 见专属 `/btw` 消费信号且无报错才确认成功，禁裸 `Busy`/普通回显误判（否即 `DeliveryUncertain` 禁重发）；未达标或低版本（如 `codex 0.114.0`）零写入兜底抽屉且回流严禁绕过审批强发。

#### Scenario: 13 款能力矩阵中实测达标 Agent 单帧直通原生 /btw 与专属确认
- **WHEN** 用户在处于 `Idle`、开启 Bracketed Paste、净荷 `<= 4096B` 且属于 Wave 1 已验证达标并开启 `SingleFrameBracketedCr` + 专属 `side_chat_confirm_patterns` 的内置 Agent（如 `claude >= 2.1.72` 或其他 Wave 1 实测达标 Agent）提交旁聊，写前 180ms 静止复核通过
- **THEN** 系统不清除输入保护并经 `inject_side_chat_safe` 单帧写出 `\x1b[200~<单行净荷>\x1b[201~\r`，2s 内观察到该 Provider 专属 `/btw` 消费信号且无报错后确认完成，不污染用户输入

#### Scenario: 未达标/低版本/写前突变零写入兜底与裸 Busy 禁误报确认
- **WHEN** 目标在 13 款核验矩阵中为 `DrawerOnly`/低版本（如 `codex 0.114.0`）、缺确认特征、超 `4096B`、`alt_screen`、无 `BRACKETED_PASTE`、非 `Idle`/有草稿或写前 180ms 突变，或写出后仅见裸 `Busy`/普通回显/`Unknown command` 报错/2s 无专属确认
- **THEN** 写前未过门禁或突变者 0 字节写入 PTY 转抽屉（主输入框 0 残留且回流无强发入口）；写出后未获专属确认或见报错者一律标记 `DeliveryUncertain` 提示人工核查并严禁自动重发
