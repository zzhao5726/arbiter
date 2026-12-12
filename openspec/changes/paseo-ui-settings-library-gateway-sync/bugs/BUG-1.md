# BUG-1：codex 执行 arbiter-ctl spec critic block，Arbiter IPC 拒绝连接

- 严重级别: P0
- 关联任务: （无）
- 提报人: @user
- 提报时间: 1797034727

## 描述

codex会话ID：01a26792-00b7-72b0-81c5-24ab1563990d
你帮我看下这个异常，
![paste-1797034685888-1.png](/Users/zhao.zhao/.arbiter/workspaces/4f63075e-f2db-4b7f-abcc-d2f7babba8f2/prompts/amend-1797034685888/paste-1797034685888-1.png)

## 附件

（无）

## 归因结论与修订记录

- [1797034727] reported @user: 提报 Bug，待归因
- [1797035031] triage_suggested @agy-2: 归因建议 requirement：根因：Arbiter 按需求为 codex 默认注入 -a never -s workspace-write（工作区沙箱内免审批），覆盖了用户本机 ~/.codex/config.toml:1-2 的 sandbox_mode = "danger-full-access"，导致 Codex 在 macOS Seatbelt workspace-write 沙箱（network_access=false、file_system=restricted，顶层 CLI 无 --allow-unix-socket 且 -a never 禁止提权）下执行 arbiter-ctl 连接 /Users/zhao.zhao/.arbiter/run/arbiter-88724.sock 时触发 Operation not permitted (os error 1)。运行态证据：会话 01a26792-00b7-72b0-81c5-24ab1563990d（~/.codex/sessions/2026/12/12/rollout-2026-12-12T08-05-51-01a26792-00b7-72b0-81c5-24ab1563990d.jsonl L10 turn_context、L24 工具输出，及进程 PID 46562 实传参数 codex -a never -s workspace-write）复现该拒绝；同会话 L177-L182 经绕过模型沙箱的 user_shell 执行 arbiter-ctl spec critic block --dispatch-id 32 立即成功（exit_code=0），证实 Arbiter IPC 服务正常。对照结论：代码实现（crates/arbiter-plugin/src/provider.rs:1024-1046, 1329, 1707-1708；crates/arbiter-swarm/src/ipc_server.rs:53-57, 200-202；crates/arbiter-ctl/src/main.rs:98-120）严格符合 design.md:394,906、specs/orca-collab-and-side-chat/spec.md:40,44、test-plan.md:124、tasks.md:107 及总需求 proposal.md:100,251（硬性规定 codex 默认 auto_approve_args 为 ["-a", "never", "-s", "workspace-write"] 并列为验收标准第 7 条），故非实现缺陷。因修改 Codex 默认沙箱与免审批安全边界（例如改为 --dangerously-bypass-approvals-and-sandbox、-a never -s danger-full-access 或仅注入 -a never 尊重用户 sandbox_mode，并补存量 codex.toml 迁移）会直接变更 proposal.md:100,251 既有产品与验收条款，归因为 requirement（需求缺陷），待用户确认后修订 proposal.md 再同步方案与代码。
- [1797035300] triage_suggested @agy-2: 归因建议 requirement：已定推荐方向（需求缺陷）：将 codex 默认 auto_approve_args 由 ["-a", "never", "-s", "workspace-write"] 调整为 ["-a", "never", "-s", "danger-full-access"]，并在 ensure_and_load_providers 启动加载时对精确命中旧默认 ["-a", "never", "-s", "workspace-write"] 的存量 codex.toml 静默迁移（保留用户自定义与 auto_approve = false）。取舍依据：① 优于 --dangerously-bypass-approvals-and-sandbox：-a 与 -s 在 provider.rs:1001-1046 独立去重，用户若在 default_args 显式指定 -s 不会触发 Codex CLI 互斥报错；② 优于仅注入 ["-a", "never"]：未在 ~/.codex/config.toml 手动配置 danger-full-access 的默认环境仍会落入受限沙箱导致 arbiter-ctl IPC 报 EPERM；③ 优于维持 workspace-write + IPC 代理：Seatbelt 同时阻断 AF_UNIX 与 127.0.0.1 回环 TCP（含 Windows IPC、arbiter-gateway:13425）及 .git/构建缓存写入。根因证据：会话 01a26792-00b7-72b0-81c5-24ab1563990d（L10/L24、PID 46562）因 -s workspace-write 覆盖 ~/.codex/config.toml:1-2 导致 arbiter-88724.sock 报 Operation not permitted (os error 1)，同会话 user_shell（L177-L182）执行成功。需同步修订 proposal.md:100,251、design.md:394,906、specs/orca-collab-and-side-chat/spec.md:40,44、test-plan.md:124 与 provider.rs:1708。
- [1797035886] triage_confirmed @user: 确认归因 impl：用户改判为 实现缺陷
- [1797035886] fix_task_linked @user: 关联修复任务 #[bug][p0] 修复 bug-1：codex 执行 arbiter-ctl spec cri
- [1797035895] triage_confirmed @user: 确认归因 design：用户改判为 方案缺陷
- [1797035899] triage_confirmed @user: 确认归因 impl：用户改判为 实现缺陷
- [1797035900] triage_confirmed @user: 确认归因 design：用户改判为 方案缺陷
- [1797035906] triage_confirmed @user: 确认归因 impl：用户改判为 实现缺陷
- [1797036098] triage_confirmed @user: 确认归因 requirement：用户改判为 需求变更
- [1797036101] req_local_amending @user: 进入站内需求修订
- [1797036132] req_local_amending @user: 进入站内需求修订
- [1797036148] req_local_amending @user: 进入站内需求修订
- [1797036233] req_local_amending @user: 进入站内需求修订
- [1797036562] req_amend_bound @user: 绑定需求修订 v10 (Rev 10)
- [1797037008] revision_dispatched @user: 已派发方案修订
- [1797037229] revision_synced @agy-1: 方案已同步，转入修复
