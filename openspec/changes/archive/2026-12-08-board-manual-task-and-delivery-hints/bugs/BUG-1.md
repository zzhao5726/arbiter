# BUG-1：审查通过或人工完成任务后 2 秒内被旧快照回滚为 Review 并反擦 tasks.md

- 严重级别: P0
- 关联任务: （无）
- 提报人: @agy-5
- 提报时间: 1796695490

## 描述

### 现象与复现证据
- `@agy-5` 对 `#18.2`、`#19.1`、`#19.2`、`#22.2`、`#23.1`、`#24.1`、`#24.2` 执行 `arbiter-ctl spec approve`（`timestamp: 1796694854`）均返回 `status: "done"` 且勾选 `tasks.md` 为 `- [x]`；
- 仅 2 秒后（`timestamp: 1796694856`），这 7 个任务全部出现 `{"actor": "tasks.md", "kind": "md_checked_pending_review", "note": "检测到 tasks.md 已勾选，等待独立审查确认"}`，状态被回滚回 `review`，且磁盘 `tasks.md` 被反擦回 `- [ ]`。

### 根因链
1. `crates/arbiter-swarm/src/hub.rs:6151-6281` `flow_approve_task`（以及 `flow_manual_complete_task`、`flow_reopen_task`）置 `Done`、写 `tasks.md` 为 `[x]` 后调用 `self.notify_ui()`（且未递增 `spec_change_seq`）。
2. UI 收到 `notify_ui()` 立即重绘（如 `crates/arbiter-app/src/main.rs:283-287`、`board/mod.rs:487`、`board/tasks_view.rs:1922`），调用 `App::active_flow_tasks`（`crates/arbiter-app/src/state.rs:14363-14377`），在渲染读路径将**尚未重新读盘的旧 `self.openspec_snapshot.tasks`（`done: false`）**传入带写副作用的 `hub.sync_and_get_flow_tasks(ws_id, Some(stale_md_tasks))`，触发 `crates/arbiter-swarm/src/flow.rs:1106-1111`（`!md.done && prev.status == Done`）把任务静默降级为 `Todo`。
3. 约 2 秒后后台轮询检测到磁盘 `tasks.md` 哈希变更，重载快照得到 `done: true` 并再次调用 `sync_and_get_flow_tasks`，命中 `crates/arbiter-swarm/src/flow.rs:1084-1098`（`md.done && prev.status != Done` 且开启独立审查），记录 `md_checked_pending_review` 打回 `Review` 并把 `tasks.md` 反写回 `- [ ]`。
4. 前端 `board_approve_task`（`crates/arbiter-app/src/state.rs:16354-16370`）与 `board_manual_complete_task`（`state.rs:16433-16450`）因 `refresh_openspec_snapshot(cx)` 异步而 `cx.notify()` 同步，存在同一竞态。

### 修复方案（供 `@agy-4` 实施）
1. 将 `crates/arbiter-app/src/state.rs:14363-14377` `active_flow_tasks` 收口为纯读取 overlay：`self.hub.sync_and_get_flow_tasks(ws_id, None)`，禁止渲染与轮询读路径用缓存 `self.openspec_snapshot.tasks` 触发 `merge_openspec_tasks_with_revision_ex` 写回；仅允许 `refresh_openspec_snapshot`（`state.rs:14025`）在真实读盘得到最新 `tasks.md` 后传入 `Some(&snap.tasks)` 合并。
2. 在 `crates/arbiter-swarm/src/hub.rs` 的 `flow_approve_task`、`flow_manual_complete_task`、`flow_reopen_task`、`flow_add_task` 写 `tasks.md` 后递增 `self.spec_change_seq.fetch_add(1, Ordering::Relaxed)`，触发 `main.rs:99-105` 立即刷新快照而非等 2s 轮询。
3. 在 `refresh_openspec_snapshot` 派发后台读盘前捕获 `let seq_before_read = self.hub.spec_change_seq()`，异步读盘回主线程时若 `app.hub.spec_change_seq() != seq_before_read` 则判定本次读盘已过期，跳过 `sync_and_get_flow_tasks(ws_id, Some(&snap.tasks))`（改为传 `None` 或由新一轮 `spec_change_seq` 刷新重读），彻底闭合读盘并发窗口。
4. 验证：`cargo check --workspace` 与 `cargo run -p arbiter-app -- --self-check` 通过；并在看板打开状态下通过 `arbiter-ctl spec approve` 与界面按钮验收通过后持续观察 >5s 不再触发 `md_checked_pending_review` 回滚。

## 附件

（无）

## 归因结论与修订记录

- [1796695490] reported @agy-5: 提报 Bug，待归因
- [1796695493] triage_suggested @agy-5: 归因建议 impl：UI 渲染路径 active_flow_tasks 将旧内存 openspec_snapshot 传入带写副作用的 sync_and_get_flow_tasks，导致 approve/manual_complete 刚置 Done 后即被旧快照降级 Todo 并在 2s 轮询时被 md_checked_pending_review 打回 Review；属典型前后端并发实现缺陷，需按 BUG 描述 3 处收口修复
- [1796695559] triage_confirmed @user: 确认归因 impl：UI 渲染路径 active_flow_tasks 将旧内存 openspec_snapshot 传入带写副作用的 sync_and_get_flow_tasks，导致 approve/manual_complete 刚置 Done 后即被旧快照降级 Todo 并在 2s 轮询时被 md_checked_pending_review 打回 Review；属典型前后端并发实现缺陷，需按 BUG 描述 3 处收口修复
- [1796695559] fix_task_linked @user: 关联修复任务 #[bug][p0] 修复 bug-1：审查通过或人工完成任务后 2 秒内被旧快照回滚为 revi
- [1796696189] closed @agy-5: 验证通过，已追加回归用例
