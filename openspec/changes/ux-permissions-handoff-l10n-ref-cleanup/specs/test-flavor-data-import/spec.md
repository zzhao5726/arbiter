# 测试版勾选只读增量导入正式版工作区与会话规范

## Purpose

为测试版（`Arbiter Test`）提供安全隔离的增量数据迁移能力，支持从正式版（`Standard`，`~/.arbiter/`）按项目勾选只读导入根项目、工作空间（含 Worktree 与 `worktree-bases.json` 基准）、OpenSpec 工作区状态以及可手动恢复的历史 AI 会话，同时严格保障对正式版目录零写入、正式版完全不渲染入口，且绝不复制运行中终端快照引发双端并发冲突。

## ADDED Requirements

### Requirement: 测试版专属正式版数据导入入口与风味严格隔离
系统 MUST 仅在 `is_test_flavor() == true` 时在左侧栏无项目空态卡片、侧栏顶栏与系统文件菜单（`ImportFromStandardFlavor`）展示并注册「从正式版导入」入口；`Standard` 正式版界面与菜单栏 MUST 对该功能保持完全不可见与零侵入，确保正式版无项目空态卡片仅维持单按钮 `导入项目`。

#### Scenario: 测试版展示三处正式版导入入口而正式版零渲染零注册
- **WHEN** 分别运行测试版 `Arbiter Test`（`is_test_flavor() == true`）与正式版 `Arbiter`（`is_test_flavor() == false`），并在无项目空态、含项目侧栏顶栏及系统「文件」菜单中查看入口
- **THEN** 测试版在空态卡片次按钮、侧栏顶栏及系统「文件」菜单均展示「从正式版导入」入口并打开勾选弹窗；正式版在三处均完全不渲染导入按钮、不注册对应菜单项，空态维持唯一主按钮 `导入项目`

### Requirement: 正式版数据纯只读扫描、默认全选勾选与取消零副作用
扫描与预览正式版数据时 MUST 调用只读注册表加载接口 `ProjectStore::load_registry_readonly` 与 `arbiter_home_for_flavor(AppFlavor::Standard)`，严禁对正式版数据目录执行目录创建、旧字段清理回写或锁定操作；若 `ARBITER_HOME` 等配置导致源目录与当前测试版目录规范化路径相同，系统 MUST 拒绝自导入；导入弹窗打开后 MUST 默认全选全部正式版项目，逐行展示项目名称、路径、工作空间数量及去重后的历史 AI 会话数量，且支持全选切换与单项目勾选，取消或关闭弹窗 MUST 零磁盘写入。

#### Scenario: 默认全选只读预览并支持取消选择零写入与同目录自导入拦截
- **WHEN** 测试版打开导入弹窗浏览拥有多个项目及会话的正式版数据（随后触发取消，或在测试环境变量将正式版与测试版目录指向同一路径时尝试触发）
- **THEN** 正式版目录内所有文件修改时间与字节内容保持零改动（即使含未回填旧字段也绝不写回正式版），弹窗默认勾选所有正式版项目并准确显示工作空间数与去重历史会话数；用户取消勾选某项目或取消关闭弹窗时，取消关闭产生零写入、仅确认时只导入已勾选项目；源目录与目标目录规范化路径相同时直接提示拒绝自导入

### Requirement: 增量幂等合并工作区状态与历史会话且禁拷运行态及源端绑定
确认导入 MUST 在应用内存唯一 `ProjectStore` 上按规范化根与物理路径合并并 `save()`（禁另建实例）；MUST 仅在目标缺失时按 `flow.rs` 脱敏复制 `spec_flow.json`（强制禁 `external_code_review`、`auto_critic_replan`）、`flows/*.json`（保留 `design_critic_verdict`/`tasks[].history`/原 `auto_replan_last_key`，清源派发，导入 `Block` 写 `suppress_auto_replan = true`）与基线 `.md`（缺失则置 `proposal_baseline = null`）；MUST 合并会话禁拷 `terminals.json` 与全局标记，热刷新且不标脏。

#### Scenario: 在应用当前 ProjectStore 幂等合并避免双默认空间与共享仓误派发并原地热刷新
- **WHEN** 正式版存在已导入部分项目的测试版同名工作区、含运行中/已退出会话的 `terminals.json` 与 `sessions.json`，用户在测试版确认全选/部分勾选导入并随后重复再导入一次且执行后续任意保存动作
- **THEN** 导入直接操作应用当前唯一 `&mut ProjectStore` 实例合并并调用 `store.save()`（严禁另建 `ProjectStore` 实例落盘导致侧栏不可见或被下次保存覆写）；目标项目仅存唯一「默认」虚拟空间而不重复建项；源 `SavedTerminalEntry` 中非 `shell` 有效会话按 `provider_id`/`session_id`/`title = session_title`/`custom_title`/`auto_titled`/`updated_at = created_at_unix` 归并入 `sessions.json`（保留已有 `custom_title`），严格禁拷 `terminals.json`、`inboxes.json`、`run/`、`session-configs/`、`git_cache.json`、`updater*.json`、`last_run.json`、`cache/`、`prompts/`、`handoffs/`、`swarm-timeline.jsonl`、`flows/_scratch.json`，禁写 `~/.arbiter-test/sessions_v2_migrated`；调用 `invalidate_workspace_disk_caches`（不标脏防测试版对共享 worktree 自动派发）及 `refresh_rail_spec_overview` 热刷新并在 `active_workspace_id.is_none()` 时自动激活 `first_imported_default_workspace_id`

#### Scenario: 按 flow.rs 真实序列化对象脱敏、同步基线快照并保护本地同版重刺回流
- **WHEN** 从程序实际落盘的正式版 `spec_flow.json` 与 `flows/<slug>.json` 中分别导入「已派发未回结论」「已回 `Block`（源端未回流 vs 已回流）」「含与不含 `flows/<skey>-proposal-baseline.md`（存在 vs 缺失）」样本，测试版对应文件尚缺失，随后在测试版对同 `(proposal_version, design_revision)` 人工重刺得新 `Block`
- **THEN** `sanitize_imported_spec_flow_json` 清空 `role_bindings` 与 `critic_dispatch_counts_by_agent` 并强制置 `external_code_review = false`、`auto_critic_replan = false`；`sanitize_imported_flow_overlay_json` 清空 `design_critic_dispatched_*`/`active_critic_dispatch`/`pending_auto_critic_key`/`auto_critic_last_key`/`tasks[].{assignee, reviewer, review_delivered}`，保留 `design_critic_verdict`/`tasks[].history`/版本指纹/原 `auto_replan_last_key`（严禁伪造）；若源 `flows/<skey>-proposal-baseline.md` 为常规非软链文件且目标缺失则同步复制，若源快照缺失或不可复制且目标缺失则在脱敏 JSON 置 `proposal_baseline = null`；导入 `Block` 写入 `suppress_auto_replan = true` 使首次不自动回流，本地同版重刺新 `Block`（`suppress_auto_replan = false`）需用户手动开启回流开关后正常触发，源已回流仍受原 `auto_replan_last_key` 幂等保护；目标已存在同名文件补缺不覆写
