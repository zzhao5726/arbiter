# 体验综合治理：权限签名、自动流转、模型配置、审核边界、会话隔离与图表预览 知识沉淀

| 属性 | 内容 |
|------|------|
| 仓库 | `arbiter` |
| 变更标识 | `ux-permissions-handoff-l10n-ref-cleanup` |
| 来源分支 | `ux-permissions-handoff-l10n-ref-cleanup` |
| 归档分支 | `openspec-archive/ux-permissions-handoff-l10n-ref-cleanup` |
| 归档日期 | 2026-12-11 |
| 归档变更目录 | `openspec/changes/archive/2026-12-11-ux-permissions-handoff-l10n-ref-cleanup` |
| 关联主规范 | `openspec/specs/agent-collab-transparency-and-naming/spec.md`、`openspec/specs/board-stage-workflow-and-delivery/spec.md`、`openspec/specs/commit-and-session-title-l10n/spec.md`、`openspec/specs/flavor-runtime-and-data-isolation/spec.md`、`openspec/specs/macos-signing-and-tcc-hygiene/spec.md`、`openspec/specs/mermaid-preview-interaction/spec.md`、`openspec/specs/provider-model-catalog-and-picker/spec.md`、`openspec/specs/runtime-memory-and-resource-lifecycle/spec.md`、`openspec/specs/test-flavor-data-import/spec.md`、`openspec/specs/workspace-session-ui-simplification/spec.md`、`openspec/specs/worktree-repo-scope-diagnosis/spec.md` |

## 1. 需求背景与目标
Arbiter 在多阶段、多终端协同的日常使用中集中暴露出以下高影响体验与可靠性痛点：

1. **既有基线 5 项核心痛点（v1–v3 已拍板，明确排除「归档后合并主干触发构建」）**：
   - **macOS 权限反复弹窗**：ad-hoc 签名导致每次构建身份漂移、`$HOME` 根目录扫描误触 TCC、删除文件调用访达 AppleEvent 触发 Automation 弹窗。
   - **后台自动流转滞留与漏派发**：未打通 UI 唤醒与后台工作区解耦，需手动点开会话才触发后续审查；直接勾选 `[x]` 被拦截入审后缺少自动派审；多任务串联易误触全局跳数熔断。
   - **界面小字、导游词与胶囊过多**：看板核心区、列表页与弹窗存在大量教学性小字、重复信息与内部字段/路径泄露；侧边栏无项目空态卡片并排出现重复导入按钮且经由冗余中转弹窗。
   - **提交记录与会话标题英文夹杂**：归档/合并/增量提交信息英文残留；阶段交付与 Diff 缺少受控的按需 AI 提交说明生成；重开历史中文会话会被探针覆写回英文。
   - **OpenSpec 只读参考仓流程冗余**：聚合根未挂载子仓本就可直接只读访问，却仍要求审批「参考仓」并在界面堆叠多余选项。
2. **本轮修订新增 5 项核心痛点（v4 已拍板）**：
   - **模型自动探测失真且不可人工维护**：部分 CLI 读取到展示名而非真实模型 ID、混淆别名与网关解析模型、代理模型不可直传、搜索框回车会把自由文本直接当 `--model` 注入，且用户无法在界面中自主维护各 Provider 的模型清单与推理强度。
   - **A 派发给 B 后，B 会话已打开但无任何输入**：无 Stop-Hook CLI 首帧横幅误将冷启动状态切为忙碌，引发人类/看板派发抢跑被吃或自动派发永久滞留；后台出队忽略注入错误却伪造投递成功；大文本粘贴回车竞态、熔断空拉会话及超时直接清队导致任务无声丢失。
   - **挑刺阻塞自动回流上限不可独立配置**：自动回流轮次硬编码复用代码审查打回上限，无法在不影响代码审查阈值的前提下按全局默认（2 次）或按单个工作区灵活配置。
   - **方案审核与代码审核容易扩大范围**：审核提示词与交接包缺少「仅审当前修改范围」的硬边界约束，导致因无关历史代码、非目标需求或纯风格偏好频繁 `block`/`reject`，甚至在自动回流中越改越宽。
   - **需求窗口与技术方案窗口串台且同名撞车**：需求侧与技术方案侧共用同一阶段标签，在同阶段复用策略下技术方案派发与自动回流会直接抓取需求探索窗口并强行覆写窗口标题为「方案规划」，造成上下文污染与视觉混淆。
3. **本轮修订新增 1 项图表交互痛点（v5 已拍板）**：
   - **Mermaid 图表文字异常自动缩放
…(已截断)

## 2. 本仓实际实现变更
### 提交记录
- 664082e feat(会话管理): 新增目录批量关闭并加固审查轮次
- e828721 feat(app): 收口 CLI 弹窗检测联动与全看板重复按钮/条幅
- 1c10034 feat(app,swarm): 落地有界图片与缩略图缓存、Mermaid 双预算渲染及多工作区终端回滚裁剪
- f36b789 feat(app,swarm,plugin,workspace,ctl,index): 治理更新弹窗布局、收口测试版纯结构导入并落地双风味全链路硬隔离
- 87aef32 feat(app,swarm,plugin,workspace): 加固 macOS 自更新防护、落地测试版正式数据导入与阶段复用前置压缩
- 408d38a feat(app): 收敛无项目空态单按钮导入项目、移除中转弹窗并补齐选择器异常恢复指引
- 4c4affd feat(app): 修复 Mermaid 缩放防畸变、全屏/内联拖拽平移与四元组实例隔离
- fd744a8 fix(ci): 修复 package-app.sh 中 DEB_VERSION 波浪号展开导致 Linux deb 打包失败
- ec0383d chore(ci): 为 release-publish.yml 增加按事件区分的 run-name
- 1fba5f6 feat(app,swarm,plugin,git,ci): 实现 macOS 签名权限治理、投递门禁、模型配置、中文化及参考仓清理
- 62de8b5 chore(openspec): 补齐归档 pty-host-graceful-restart 并同步主规范与知识沉淀

### 核心改动文件清单
```text
M	.github/workflows/release-build.yml
M	.github/workflows/release-publish.yml
M	Cargo.lock
M	Cargo.toml
M	crates/arbiter-app/Cargo.toml
M	crates/arbiter-app/src/board/bugs_view.rs
M	crates/arbiter-app/src/board/deliver_drawer.rs
M	crates/arbiter-app/src/board/design_view.rs
M	crates/arbiter-app/src/board/mod.rs
M	crates/arbiter-app/src/board/req_view.rs
M	crates/arbiter-app/src/board/subbar.rs
M	crates/arbiter-app/src/board/tasks_view.rs
M	crates/arbiter-app/src/code_view.rs
M	crates/arbiter-app/src/diff_view.rs
A	crates/arbiter-app/src/image_cache.rs
M	crates/arbiter-app/src/lsp_ui.rs
M	crates/arbiter-app/src/main.rs
M	crates/arbiter-app/src/merge_resolver_modal.rs
M	crates/arbiter-app/src/mermaid_plugin.rs
M	crates/arbiter-app/src/modals.rs
M	crates/arbiter-app/src/plugin_view.rs
M	crates/arbiter-app/src/search_replace.rs
M	crates/arbiter-app/src/self_check.rs
M	crates/arbiter-app/src/state.rs
M	crates/arbiter-app/src/swarm_view.rs
M	crates/arbiter-app/src/terminal_view.rs
M	crates/arbiter-app/src/updater.rs
M	crates/arbiter-app/src/workspace_rail.rs
M	crates/arbiter-ctl/src/main.rs
M	crates/arbiter-git/src/lib.rs
M	crates/arbiter-git/src/merge.rs
M	crates/arbiter-index/src/lsp_installer.rs
A	crates/arbiter-plugin/src/commit_ai.rs
M	crates/arbiter-plugin/src/lib.rs
M	crates/arbiter-plugin/src/models.rs
M	crates/arbiter-plugin/src/openspec.rs
M	crates/arbiter-plugin/src/provider.rs
M	crates/arbiter-plugin/src/sessions.rs
M	crates/arbiter-plugin/src/usage.rs
M	crates/arbiter-swarm/src/flow.rs
M	crates/arbiter-swarm/src/hub.rs
M	crates/arbiter-swarm/src/ipc_server.rs
M	crates/arbiter-swarm/src/lib.rs
M	crates/arbiter-swarm/src/protocol.rs
M	crates/arbiter-swarm/src/terminal.rs
M	crates/arbiter-workspace/src/lib.rs
A	crates/arbiter-workspace/src/standard_import.rs
M	crates/arbiter-workspace/src/store.rs
A	scripts/macos/entitlements.plist
M	scripts/package-app.sh
```

<details><summary>变更统计</summary>

```text
.github/workflows/release-build.yml             |   64 +
.github/workflows/release-publish.yml           |    2 +
Cargo.lock                                      |    1 +
Cargo.toml                                      |    1 +
crates/arbiter-app/Cargo.toml                   |    1 +
crates/arbiter-app/src/board/bugs_view.rs       |  198 +-
crates/arbiter-app/src/board/deliver_drawer.rs  |  549 +-
crates/arbiter-app/src/board/design_view.rs     |  746 +--
crates/arbiter-app/src/board/mod.rs             |  417 +-
crates/arbiter-app/src/board/req_view.rs        |  105 +-
crates/arbiter-app/src/board/subbar.rs          |  311 +-
crates/arbiter-app/src/board/tasks_view.rs      |  120 +-
crates/arbiter-app/src/code_view.rs             |   31 +-
crates/arbiter-app/src/diff_view.rs             |  130 +-
crates/arbiter-app/src/image_cache.rs           | 1168 +++++
crates/arbiter-app/src/lsp_ui.rs                |   51 +-
crates/arbiter-app/src/main.rs                  |  349 +-
crates/arbiter-app/src/merge_resolver_modal.rs  |    4 +-
crates/arbiter-app/src/mermaid_plugin.rs        | 1357 +++--
crates/arbiter-app/src/modals.rs                | 4233 ++++++++++-----
crates/arbiter-app/src/plugin_view.rs           |   17 +-
crates/arbiter-app/src/search_replace.rs        |   16 +-
crates/arbiter-app/src/self_check.rs            |   12 +-
crates/arbiter-app/src/state.rs                 | 5255 +++++++++++++++----
crates/arbiter-app/src/swarm_view.rs            | 1477 +++++-
crates/arbiter-app/src/terminal_view.rs         |   69 +-
crates/arbiter-app/src/updater.rs               |  267 +-
crates/arbiter-app/src/workspace_rail.rs        |  146 +-
crates/arbiter-ctl/src/main.rs                  |  209 +-
crates/arbiter-git/src/lib.rs                   | 1146 ++++-
crates/arbiter-git/src/merge.rs                 |   31 +-
crates/arbiter-index/src/lsp_installer.rs       |   71 +-
crates/arbiter-plugin/src/commit_ai.rs          | 1173 +++++
crates/arbiter-plugin/src/lib.rs                |   46 +-
crates/arbiter-plugin/src/models.rs             |  748 ++-
crates/arbiter-plugin/src/openspec.rs           |  364 +-
crates/arbiter-plugin/src/provider.rs           |  593 ++-
crates/arbiter-plugin/src/sessions.rs           |  408 +-
crates/arbiter-plugin/src/usage.rs              |   54 +-
crates/arbiter-swarm/src/flow.rs                |  387 +-
crates/arbiter-swarm/src/hub.rs                 | 6248 +++++++++++++++++++----
crates/arbiter-swarm/src/ipc_server.rs          |   47 +
crates/arbiter-swarm/src/lib.rs                 |   38 +-
crates/arbiter-swarm/src/protocol.rs            |   35 +-
crates/arbiter-swarm/src/terminal.rs            | 1300 ++++-
crates/arbiter-workspace/src/lib.rs             |  261 +-
crates/arbiter-workspace/src/standard_import.rs |  256 +
crates/arbiter-workspace/src/store.rs           |  160 +-
scripts/macos/entitlements.plist                |    5 +
scripts/package-app.sh                          |  109 +-
50 files changed, 24894 insertions(+), 5892 deletions(-)
```
</details>

## 3. 技术方案与架构要点
### 本仓技术方案 (`design.md`)
> **规划范围声明**：本次改造仅涉及唯一业务子仓 `arbiter`（`is_multi_repo = false`，不生成 `overall-design.md`）；需求总仓仅保留 `proposal.md`。

---

## 4. 任务与验收沉淀
- 任务完成度：54/65
- [x] 新增受保护用户子目录精确守卫 `is_protected_home_subdir`（按 `parent` 满足 `is_home_root` 且末段匹配 macOS 系统目录判定），修改 `crates/arbiter-workspace/src/lib.rs`，关联 `design.md §4.1.3`，验证方式：执行 `cargo check -p arbiter-workspace` 通过且确认对 `~/Documents/my-repo` 返回 `false`。
- [x] 统一部分提交与 AI Diff 采集的字面路径、首条命令起全只读隔离、过滤器拦截与 `--no-abbrev` 完整变更指纹：将 `commit_selected_paths_isolated` 的临时索引 `add -A` 与提交后 `reset HEAD` 统一为 `--literal-pathspecs` 并抽取共享 `populate_selected_temp_index`（调用 `add -A` 前预先对比 `base_tree_paths` 与 `std::fs::symlink_metadata` 磁盘存在性，仅向 `add -A` 传入 `in_base_tree || on_disk` 路径，将无 HEAD 首提交 `AD` 等已暂存后磁盘删除路径归入 `noop_vanished_paths`；**若过滤后 `effective_add_paths.is_empty()` 则直接早退跳过 `git add -A --`（严禁以空列表调用裸 `git add -A --` 扩大范围扫全仓），使部分提交沿用无可提交变更、AI 采集返回空 Diff 沿用本地初稿**；实际部分提交收尾仍对完整 `expanded_paths` 执行 `reset HEAD`）；新增 `run_git_readonly_isolated` 封装，自**首条采集命令起**全部强制注入 `GIT_OPTIONAL_LOCKS=0` 与 `--no-optional-locks -c core.fsmonitor=false -c core.untrackedCache=false -c core.hooksPath=/dev/null -c diff.external= -c core.quotepath=false`；彻底取消 `expand_partial_commit_paths_readonly` 中对 `git status` 的调用，改用纯索引/树 `diff --cached --raw -M -z` 展开重命名两端（绝不触碰选集外脏工作区文件触发其过滤器），并由 `collect_selected_files_diff_for_ai`（`std::env::temp_dir()` 临时索引/对象库零 `.git/` 写入、先对 `expanded_paths` 执行只读 `check-attr filter` 命中活跃 `clean`/`process` 降级、首提交不拼接过期暂存、未跟踪符号链接 `mode 120000` 元信息、`--raw --no-abbrev -z` 完整 OID 指纹感知截断点后修改、12KB UTF-8 裁剪）完成只读采集，修改 `crates/arbiter-git/src/lib.rs`，关联 `design.md §4.4.2`，验证方式：执行 `cargo check -p arbiter-git` 通过并核查首条命令起 `core.fsmonitor` 与选集外脏文件过滤器哨兵零触发、只勾 `AD` 空有效选集不扩扫全仓及 `.git/` 零写入。
- [x] 扩展运行态 `WorkspacePromptContext`（非 Serde 类型，严禁添加 `#[serde(default)]`）新增 `pub commit_template: Option<String>`，核对全仓 8 处构造点（`hub.rs:906/2162/2299/12740`、`self_check.rs:282`、`provider.rs:2796/2853/3009`），并在 `build_collab_prompt` 补齐 `[Git 提交规范]` 与聚合根未挂载仓天然只读约束，修改 `crates/arbiter-plugin/src/provider.rs`，关联 `design.md §4.4.1 & §4.5`，验证方式：执行 `cargo check -p arbiter-plugin` 通过且静态核查无 `--kind reference` 引导。
- [x] 新增四重 Fail-Closed 强隔离 AI 提交说明生成引擎 `commit_ai`（可执行验真拒绝脚本与非官方 `codesign` Mach-O 包装器 + 托管策略/MDM 路径清零核验 + Seatbelt 沙箱内 `codex exec --help`/`features list` 全量探测 + `/usr/bin/sandbox-exec` 内核级禁写禁子进程与空 `cwd`/隔离 `CODEX_HOME`/清除 `ARBITER_*`，仅准入 macOS 官方签名 `codex`，`claude`/`agy`/`gemini` 及未验证包装器一律拒入绝不传 Diff，30s 硬超时强杀并清理临时目录）并导出至 `lib.rs`，新增 `crates/arbiter-plugin/src/commit_ai.rs` 并修改 `crates/arbiter-plugin/src/lib.rs`，关联 `design.md §4.4.2`，验证方式：执行 `cargo check -p arbiter-plugin` 通过。
- [x] 扩展 `SwarmHub`、`flow.rs` 与 `protocol.rs` 基础设施：将 `ui_wakeup` 升级为 `Arc<RwLock<...>>` 动态读取、在 `WorkspaceFlowConfig` 持久化 `flow_bind_gen`/`next_critic_dispatch_id`/`critic_dispatch_counts_by_agent: HashMap<String, u32>`、在 `FlowRuntimeOverlay` 新增 `PersistedCriticDispatch`（`PendingCommit`/`Committed`/`Consumed` 及 `require_explicit_dispatch_id`）与按变更隔离字段 `precheck_ignored_repos`/`precheck_ignored_migrated`；在 `FlowTask` 新增 `submitted_files`/`submitted_commits`/`base_head_commits`、`IpcRequest::SpecSubmit` 新增可选 `files`/`commits`、在 `SavedTerminalEntry` 与 `ManagedTerminal` 同步新增 `phase_tag_migrated`；新增 `dirty_spec_workspaces` 与 `WorkspaceSwarmState.spec_seq`/`same_task_auto_hops`/`next_review_dispatch_id`/`in_flight_review_deliveries`、`PendingDeliveryMeta`、`PendingMessage.delivery_meta`、`PendingCodeReviewRequest`、在 `IpcRequest::SpecCritic` 新增 `#[serde(default)]` 显式令牌字段、在 `flow.rs` 新增 `RepoScopeSuggestion::is_active_scope_suggestion`/`is_pending_paused_blocker`、封装 `mark_workspace_spec_dirty`/`trigger_circuit_break_locked`/`dispatch_system_message` 与按 `WorkspaceId` 作用域标签 API（`set_terminal_phase_tag_in_workspace` / `bind_untagged_terminal_phase_tag_in_workspace` / `clear_terminal_draft_dirty_lock`），并补齐 `hub.rs:906/2162/2299` `WorkspacePromptContext.commit_template` 构造，修改 `crates/arbiter-swarm/src/flow.rs`、`crates/arbiter-swarm/src/protocol.rs`、`crates/arbiter-swarm/src/terminal.rs` 与 `crates/arbiter-swarm/src/hub.rs`，关联 `design.md §4.2 & §4.4.1 & §4.5 & §4.8 & §4.9`，验证方式：执行 `cargo check -p arbiter-swarm` 通过。
- [x] 新增最小权限配置 `entitlements.plist`（空权限 `<dict/>`，不开启 `app-sandbox`）并升级打包脚本支持 Developer ID 签名公证、本地固定证书自签、ad-hoc 回退、`Info.plist` TCC 描述及先 `.app` 公证 staple 后设置 `COPYFILE_DISABLE=1` 打 `.tar.gz` 再封装 `.dmg` 顺序，新增 `scripts/macos/entitlements.plist` 并修改 `scripts/package-app.sh`，关联 `design.md §4.1.1 & §4.1.2`，验证方式：执行 `bash -n scripts/package-app.sh` 与 `plutil -lint scripts/macos/entitlements.plist` 无报错。
- [x] 收窄 macOS 更新包替换时的扩展属性清理范围：将 `install_macos_app_bundle` 中的 `xattr -cr` 替换为精准清除隔离属性 `xattr -dr com.apple.quarantine`，修改 `crates/arbiter-app/src/updater.rs`，关联 `design.md §4.1.2`，验证方式：执行 `cargo check -p arbiter-app` 通过且静态核查无 `xattr -cr` 残留。
- [x] 升级发布工作流 `macos` 构建任务支持探测 Apple Secrets 创建临时 Keychain 导入 `.p12`、传参执行签名公证并在 `always()` 清理 Keychain，缺失 Secrets 时自动回退 ad-hoc，修改 `.github/workflows/release.yml`，关联 `design.md §4.1.2`，验证方式：静态校验 YAML 语法与环境变量名同 `scripts/package-app.sh` 一致。
- [x] 接入 `$HOME` 防盲扫守卫至目录树预折叠、全部展开与全局文本搜索（禁止 `$HOME` 全盘展开与盲扫受保护子目录，放行显式子项目），修改 `crates/arbiter-app/src/code_view.rs`、`crates/arbiter-app/src/search_replace.rs` 与 `crates/arbiter-app/src/state.rs`（`expand_all_code_tree`），关联 `design.md §4.1.3`，验证方式：执行 `cargo check --workspace` 通过。
- [x] 将 macOS 移入废纸篓调用替换为 `TrashContext` + `DeleteMethod::NsFileManager` 并保留非 macOS 与失败降级分支，修改 `crates/arbiter-app/src/state.rs`，关联 `design.md §4.1.3`，验证方式：执行 `cargo check --workspace` 通过且全文检索无默认 `trash::delete` 裸调用。
- [x] 补全 `SwarmHub` 全部 `flow_*` 写点 `mark_workspace_spec_dirty` 触发并在 `sync_and_get_flow_tasks_inner`/`flow_sync_design_from_disk` 打通 `enqueue_or_deliver_intercepted_reviews_locked`；实现贯穿三层提交窗口的审查身份校验（手动 `!id.is_auto` 在 `on_before_submit` 豁免 `ws.circuit_broken`）、抽取共享 `try_dispatch_queued_message_locked` 统一 `start_scheduler_loop` 与 `force_deliver_next_queued` 并仅由阶段 3 `\r` 真实 `Ok(())` 置 `review_delivered = true` 及 `CriticDispatchState::Committed`；实现 `trigger_circuit_break_locked`、`cancel_pending_code_reviews_locked` 六类清理与 `flow_mark_review_undelivered`；实现 `flow_dispatch_design_critic`/`flow_critic_verdict` 唯一 `Committed` 未消费 `PersistedCriticDispatch` 核验（校验 `agent_name`/`cfg.flow_bind_gen`/显式 `dispatch_id`、由单调持久化 `cfg.critic_dispatch_counts_by_agent` 判定曾派发终端永久置 `require_explicit_dispatch_id = true` 禁裸命令、原子 `Consumed` 落盘拒收重启重报与 `A→B→A`）及变更级锁定/三级熔断，修改 `crates/arbiter-swarm/src/hub.rs` 与 `crates/arbiter-ctl/src/main.rs`，关联 `design.md §4.2.2`，验证方式：执行 `cargo check -p arbiter-swarm -p arbiter-ctl` 通过。
- [x] 加固慢启动终端就绪、冷启动超时退出与临界区安全可取消注入：在 `try_settle_idle` 按 Provider 区分就绪判定（显式 Hook 或 `BRACKETED_PASTE` + 1200ms 或 `ready_patterns` + 3500ms），实现 25s 冷启动超时分级清理；所有携带 `PendingDeliveryMeta` 的可取消结构化包统一原子落盘 `prompts/inject-*.md` 以单行指令注入，升级 `inject_bracketed_paste_cancellable` 与 `ManagedTerminal.{active_paste_commit, paste_submitting, marker_observed_in_grid, deferred_user_inputs, draft_dirty_needs_manual_check}`（注入前记录 `pre_inject_tail_snapshot`；阶段 1~2 临界窗 `write_user_input_ex`/`paste_user_text` 通过精确 `is_explicit_cancel_input` 放行方向键 `\x1b[A` 等多字节序列、仅孤立 `0x03`/`0x1b` 取消，其余按键与提交标记 `is_submit` 延迟暂存；阶段 2 等待期持续采样主屏更新 `marker_observed_in_grid`；取消/失配向存活终端发清草稿序列并在 250ms 内轮询 `alacritty_terminal` 主屏，仅 `marker_observed_in_grid == true && write/flush == Ok(())` 且确认移除标记恢复快照后方回放延迟输入；凡无回显不可观测、清失败或提交 `\r` `write_all`/`flush` 返回 `Err(e)` 一律丢弃全部延迟提交、置 `draft_dirty_needs_manual_check = true` 并回报 `CancelledDraftUnclear`/`SubmitIoUncertain`；**并在全部程序化注入共用写边界 `inject_bracketed_paste` / `inject_bracketed_paste_cancellable` 入口第一时间硬拦截 `draft_dirty_needs_manual_check` 返回 `Err(DraftDirtyManualCheckRequired)`，同时在 `deliver_or_enqueue_locked`、`IpcRequest::Send`/`Broadcast`、`flush_pending_cooldown`、`start_scheduler_loop` 与 `force_deliver_next_queued` 前置统一门禁（锁定时禁写 PTY、禁发 `\r`、不移除待投递消息）；`write_user_input_ex` 普通按键可清理草稿但严禁自动清锁，仅 `clear_terminal_draft_dirty_lock` 显式确认或重启解锁**），且未开 Bracketed Paste 时严禁直写多行文本，修改 `crates/arbiter-swarm/src/terminal.rs` 与 `crates/arbiter-swarm/src/hub.rs`，关联 `design.md §4.2.2`，验证方式：执行 `cargo check -p arbiter-swarm` 通过。
- [x] 在 `ArbiterApp::new` 接通 `hub.set_ui_wakeup` 至 `schedule_background_refresh` 通道，引入 `ChangeDispatchToken` 并将 `auto_replan_in_flight`/`bg_flow_in_flight`/`last_design_docs_sha256`/`last_tasks_poll_hash` 升级为变更级 + 代次，在 `finish_plan_bundle_dispatch` 及 `state.rs:23453` 回调实现 `verify_change_dispatch_token` 双端复核（覆盖处理中改绑中止与后台转前台无焦点单次投递），新增无 UI 污染的 `advance_background_workspace_flow` 复用 `reconcile_design_docs_sha256_on_refresh` 与 `aborted_plan_reconcile_guard`（保留中止半成品定格与旧非 `v2:` 指纹静默升级），在 `process_pending_code_reviews` 接入 `validate_pending_code_review`，将 `finish_plan_bundle_dispatch(silent_background=true)` 切换为 `dispatch_system_message`，并在 `terminal_view.rs` 规避注入临界窗口首帧 `SIGWINCH`，修改 `crates/arbiter-app/src/state.rs`、`crates/arbiter-app/src/main.rs` 与 `crates/arbiter-app/src/terminal_view.rs`，关联 `design.md §4.2.2`，验证方式：执行 `cargo check --workspace` 通过。
- [x] 执行看板 P0 减噪：清理 `design_view.rs` 9 分支导游卡/蛇形内部字段/压缩 5 分支短态与 Switch 冗余字；隐藏 `deliver_drawer.rs` 无风险一致性雷达/干净仓行/未绑定重复并去除 `SpecHub` 术语；消除 `req_view.rs` 协同模式多重重复并修正「交付页」，修改 `crates/arbiter-app/src/board/design_view.rs`、`crates/arbiter-app/src/board/deliver_drawer.rs` 与 `crates/arbiter-app/src/board/req_view.rs`，关联 `design.md §4.3`，验证方式：执行 `cargo check --workspace` 通过且保留单测锁死横幅原文。
- [x] 收敛全应用 32 处 `empty_state_view` 副标题（有明确行动按钮及加载态置空 `""`，其余压缩至 ≤12 字），修改 `crates/arbiter-app/src/{code_view,diff_view,merge_resolver_modal,swarm_view,workspace_rail}.rs` 与 `crates/arbiter-app/src/board/{mod,bugs_view,deliver_drawer,design_view,req_view,tasks_view}.rs`，关联 `design.md §4.3`，验证方式：执行 `cargo check --workspace` 通过并静态核查全部 `empty_state_view` 调用点。
- [x] 执行 P1 辅助条与胶囊墙减噪：`tasks_view.rs` 收纳版本胶囊/去完成率与导游词、`bugs_view.rs` 去定位依据与前缀、`main.rs` 删 Spotlight 底栏与搜索二字、`workspace_rail.rs` 去计数灰块并统一 `text_xs()`、`board/mod.rs` 去 Switch 旁字与预检芯片重复文本，修改上述 5 个文件，关联 `design.md §4.3`，验证方式：执行 `cargo check --workspace` 通过。
- [x] 执行 P2 弹窗与 LSP 界面瘦身：清理 `modals.rs`（`~/.arbiter/tmp-merge-worktrees/`、`② 方案`、`model_flag`/`change_id` 泄露与顶栏副标题）及 `lsp_ui.rs`（`env_probe.json`、`lsp_servers.toml`、`java.configuration.runtimes`/`-javaagent`/`autobuild` 泄露），保留 Spec 要求的托管根目录与卸载真实路径，修改 `crates/arbiter-app/src/modals.rs` 与 `crates/arbiter-app/src/lsp_ui.rs`，关联 `design.md §4.3`，验证方式：执行 `cargo check --workspace` 通过且静态 grep 无上述内部路径/字段名泄露。
- [x] 中文化自动归档与 Git 拉取合并冲突提交：为 `openspec.rs` 归档与合并操作补齐中文 `-m` 及中文 body；在 `arbiter-git/src/lib.rs` 实现 `pull_upstream_with_zh_merge_msg` 校验单一 `branch.<cur>.merge`/`branch.<cur>.remote`（多 `branch.<cur>.merge` 等非单一上游原样保留 `git pull --no-edit`），单一上游统一执行 `git fetch` 并解析 `<git_dir>/FETCH_HEAD` 唯一非 `not-for-merge` OID 作为整合目标（若数目不为 1 如远端删分支未开 `fetch.prune` 导致过期引用，严禁复用 `@{u}`，回退执行 `git pull --no-edit` 保留原生报错），遵循 `branch.<cur>.rebase > pull.rebase`、`pull.squash`、`pull.ff > merge.ff`、`pull.autoStash > merge.autoStash` 优先级与双向 `--[no-]autostash`，仅显式允许且确需产生合并提交时注入中文 `-m`；在 `merge.rs` 正反向合并及 `finalize_merge_session` 传入含明确分支名的中文 `-m`，修改 `crates/arbiter-plugin/src/openspec.rs`、`crates/arbiter-git/src/lib.rs` 与 `crates/arbiter-git/src/merge.rs`，关联 `design.md §4.4.1`，验证方式：执行 `cargo check --workspace` 通过。
- [x] 激活 `commit_template` 并打通阶段交付与 Diff 页按需 AI 提交说明生成闭环：实现 `render_commit_template` 与基于勾选部分的本地规则降级初稿，保持 `deliver_ai_commit_auto` 默认 `false`（`Diff` 页仅手动 `✨`），按 `(ws_id, surface, repo_key)` 隔离缓存与绑定 `ship_commit_inputs` / `diff_commit_inputs`，实现 `AiCommitRequestToken` 失效与自动/手动统一 6 项防手改覆盖守卫，同步统一 `modals.rs` 预览文案与 `first_message` 中文提交约束，修改 `crates/arbiter-app/src/state.rs`、`crates/arbiter-app/src/board/deliver_drawer.rs`、`crates/arbiter-app/src/diff_view.rs`、`crates/arbiter-app/src/modals.rs` 与 `crates/arbiter-swarm/src/hub.rs`，关联 `design.md §4.4.1 & §4.4.2`，验证方式：执行 `cargo check --workspace` 通过。
- [x] 修复 5 处 `auto_titled` / `custom_title` 覆写与未同步漏洞（`import_native_session`、`move_rail_session_to_workspace`、后台探针回写二次校验、`update_workspace_session_title`，以及 `hub.rs::restore_saved_terminal` 将恢复标题元数据透传入 `spawn_terminal_inner` 原子同步回写 `sessions.json` 与 `terminals.json`），补齐 `bug_dispatch_triage`、`dispatch_bug_design_revision`、`board_dispatch_check_fix`、`dispatch_ai_merge_action` 中文标题，并将侧栏无标题回退改为中文，修改 `crates/arbiter-app/src/state.rs` 与 `crates/arbiter-swarm/src/hub.rs`，关联 `design.md §4.4.3`，验证方式：执行 `cargo check --workspace` 通过。
- [x] 重构原生会话标题中文优先提取与 OSC 标题清洗：在 `sessions.rs` 抽取 `pick_preferred_native_title` 适配全部 7 家 Provider、`query_*_title` 无真实标题返回 `None`、`short_id_fallback` 中文化；在 `terminal.rs` `normalize_osc_title` 剥离盲文 spinner/符号并补全黑名单，且在 `PtyEventListener` 保护已有中文 `osc_title` 不被纯英文或空值覆盖，修改 `crates/arbiter-plugin/src/sessions.rs` 与 `crates/arbiter-swarm/src/terminal.rs`，关联 `design.md §4.4.3`，验证方式：执行 `cargo check --workspace` 通过。
- [x] 移除规划提示词中 `--kind reference` 上报要求与「只读参考仓」段落并在 `arbiter-ctl` 帮助文本隐藏 `reference` 选项（保留解析兼容），修改 `crates/arbiter-plugin/src/openspec.rs` 与 `crates/arbiter-ctl/src/main.rs`，关联 `design.md §4.5`，验证方式：执行 `cargo check --workspace` 通过。
- [x] 更新 `load_overlay_disk` 在加载时自动将存量 `Reference`（`Pending` 或 `paused_planning`）迁移为 `Dismissed + paused_planning = false`；更新 `handle_repo_suggest` 收到旧 `Reference`（含 `--pause`）请求时直接短路返回 `ok` 不写入 `repo_scope_suggestions` 或修改暂停状态；并在 `handle_repo_add`（`arbiter-ctl repo add` 入口）挂载前捕获实际变更身份并在成功后调用 `on_repos_mounted_cleanup_precheck_ignored` 清理当前变更 `precheck_ignored_repos`，修改 `crates/arbiter-swarm/src/hub.rs`，关联 `design.md §4.5`，验证方式：执行 `cargo check -p arbiter-swarm` 通过。
- [x] 清理前端「只读参考仓」全部 UI 与转参考分支（新建工作区弹窗、涉及仓库左侧列表与建议卡收敛为二选一、移除 `PendingRepoRemoveConfirm.convert_to_ref`），将 `visible_repo_scope_suggestions`、`has_remaining_paused_suggestions`、`resume_paused_planning_now` 与 `design_view.rs` 暂停计数统一改用 `is_active_scope_suggestion`/`is_pending_paused_blocker`，将跳过预检与移除冗余仓改为写入当前变更 `FlowRuntimeOverlay.precheck_ignored_repos`（仅在原绑定 `change_slug` 一次性平滑迁移存量 `WorktreeSpec.ref_repos`，改绑新变更不受旧忽略抑制），并在 `mount_sub_repos_batch` 统一清理 `precheck_ignored_repos` 且将 `PlanPrecheckPrompt` 与 `PostMountPlanBundle` 异步续派回调绑定 `(ws_id, spec_root, change_key, bind_gen)` 阻断挂载处理中改绑续跑，修改 `crates/arbiter-app/src/modals.rs`、`crates/arbiter-app/src/board/design_view.rs` 与 `crates/arbiter-app/src/state.rs`，关联 `design.md §4.5`，验证方式：执行 `cargo check --workspace` 通过。
- [x] 修改 `crates/arbiter-plugin/src/provider.rs`、`crates/arbiter-swarm/src/{flow.rs, hub.rs, terminal.rs}` 与 `crates/arbiter-app/src/state.rs`，新增 `ProviderModelEntry`（`id`/`label`/`efforts`/`default_effort`）、`ModelSourceMode`（`UserFirstWithProbe` / `UserOnly`）、`effort_flag` 及 `CliProvider.models` 字符串/对象双格式反序列化；同步在 `StageRouteSlot`、`StageDispatchOverride::TempProvider`、`SavedTerminalEntry`、`ManagedTerminal` 补充 `#[serde(default)] pub effort: Option<String>` 并由 `build_launch_command_with_model` 安全去重注入推理强度参数，关联 `design.md §4.6.1`，验证方式：`cargo check --workspace` 零错误。
