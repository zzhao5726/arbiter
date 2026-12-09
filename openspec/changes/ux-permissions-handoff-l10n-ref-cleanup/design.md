# 体验综合治理技术方案（权限签名、自动流转、模型配置、审核边界、会话隔离与图表预览）

> **规划范围声明**：本次改造仅涉及唯一业务子仓 `arbiter`（`is_multi_repo = false`，不生成 `overall-design.md`）；需求总仓仅保留 `proposal.md`。

---

## 1. 背景与约束

### 1.1 架构与规范对齐
- **架构基线**：已核查仓内 [ARCHITECTURE.md](file:///Users/zhao.zhao/project/self-dev/arbiter/docs/ARCHITECTURE.md) 与规范根仓 `openspec/config.yaml`（`schema: spec-driven`）。本方案严格遵循 Arbiter 7-Crate（`arbiter-app`、`arbiter-workspace`、`arbiter-swarm`、`arbiter-plugin`、`arbiter-git`、`arbiter-index`、`arbiter-ctl`）既有职责边界，遵守以下全局约束：
  1. **单目录向前兼容**：持久化 JSON 模型（`projects.json`、`spec_flow.json`、`sessions.json`、`flows/*.json`）仅做 `#[serde(default)]` 加法扩充或静默兼容旧字段，严禁破坏存量数据反序列化。
  2. **无软链接（No-Symlink）原则**：Worktree 容器内只放真实检出的业务子仓，严禁创建指向主仓的 symlink。
  3. **规则优先级**：用户全局规则与仓库既有规范高于通用模板；本次规划文档与后续实现均不拆出或新增单元测试任务、不以执行测试作为验收命令，编译验证统一采用 `cargo check --workspace`（跳过测试）。

### 1.2 已拍板选型与规划期补充口径
本次治理整合 5 大已拍板体验优化项，并吸纳规划期与总仓已同步确认的补充口径（阶段交付与 Diff 页按需 AI 提交说明生成）：

| 编号 | 治理主题 | 已拍板选型 | 关键说明与规范对齐 |
| :--- | :--- | :--- | :--- |
| 1A | macOS 权限弹窗与误触消除 | 双轨稳定签名 + `Info.plist` + `$HOME` 守卫 + `NSFileManager` | 新增规范 `macos-signing-and-tcc-hygiene`；包含 `.tar.gz` 防 AppleDouble 污染与 `updater.rs` 仅清 `com.apple.quarantine` |
| 2A | 后台自动流转与审查派发打通 | 接通 `ui_wakeup` + 后台隔离推进 + `[x]` 拦截即派发 + 三级熔断、三层审查取消、两阶段提交与挑刺版本令牌 | 增量更新 `board-stage-workflow-and-delivery`，贯穿两层收件箱与延迟 `\r` 可取消提交契约（仅 `\r` 真实 `Ok(())` 后置 `review_delivered = true`）、`trigger_circuit_break_locked` 跨消息统一清理全部终端自动审查包、挑刺指令与 `flow_critic_verdict` 变更/版本双层复核防迟到放行、变更级 `ChangeDispatchToken`/`flow_bind_gen` 防改绑串台，并保留中止半成品与旧指纹升级守卫 |
| 3A | 全应用三层 UI 减噪 | P0/P1/P2 全量收口 + 32 处 `empty_state_view` 收敛 + 收敛侧栏无项目空态单按钮 `导入项目` 并移除 `render_add_project_modal`（v6 方案 C） | 增量更新 `board-stage-workflow-and-delivery` 与 `workspace-session-ui-simplification`，保留既有红线与单测锁死横幅 |
| 4A1+4A2+4B1 | 提交中文化、按需 AI 提交说明与会话标题中文化 | Conventional 英文前缀 + 中文范围/描述 + `commit_template` + **按需四重门禁强隔离 CLI 生成** + 零额外 LLM 会话标题 | 新增规范 `commit-and-session-title-l10n`；保留现代 Git 未配置整合策略分叉报错及多 `branch.<cur>.merge` 原生 pull，快进/合并双向透传有效 `--[no-]autostash`；`--no-optional-locks` + `temp_dir` 隔离索引对象库 + 活跃外部过滤器拒入 + `--raw --no-abbrev -z` 完整 OID 指纹；四重 Fail-Closed 门禁仅准入 macOS 官方签名 `codex`（Seatbelt 强隔离），拒入 `claude`/`agy`/`gemini`/未验证包装器；补齐 `restore_saved_terminal` 回写 `sessions.json` |
| 5A | 只读参考仓去审批化 | 聚合根天然只读 + 移除参考仓审批/UI + `Reference --pause` 迁移 + 按变更 `precheck_ignored_repos` 静默忽略 | 增量更新 `worktree-repo-scope-diagnosis`；跳过预检与移除冗余仓按变更隔离落盘，存量 `WorktreeSpec.ref_repos` 仅对原绑定变更一次性平滑迁移 |
| 修订 1A+2A | 模型发现修正与 Paseo 式可编辑模型配置 | 结构化「真实 ID + 展示名 + 可选 effort」+ 单 Provider 来源优先级/禁探测 + 搜索回车选匹配项 | 新增规范 `provider-model-catalog-and-picker`、增量更新 `agent-collab-transparency-and-naming` |
| 修订 3A | A→B 派发冷启动就绪与队列防丢兜底 | `Starting` 严禁因首帧横幅翻 `Busy` + `human_sender` 就绪门禁 + 出队失败 `push_front` 回滚 + 串行写与 >2KB 落盘单行指针 + 超时/熔断保留普通队列顶部一键发送 | 增量补强 `board-stage-workflow-and-delivery` 与 `agent-collab-transparency-and-naming` |
| 修订 4B | 挑刺阻塞自动回流次数独立配置 | 全局默认 `2` 次（`1..=10`，`~/.arbiter/flow_defaults.json`）+ 工作区 `Option<u32>` 覆写，与 `max_auto_review_rounds` 彻底解耦 | 增量更新 `board-stage-workflow-and-delivery` 与 `workspace-session-ui-simplification` |
| 修订 4 | 方案审核与代码审核严格范围红线 | 方案审核严守 `proposal.md`/`Non-Goals`（多轮复审聚焦上轮阻塞与增量）；代码审核仅审本次改动（未暂存/已暂存/未跟踪新文件），范围外隐患仅可在 `approve` 备注 | 增量更新 `board-stage-workflow-and-delivery` 与 `agent-collab-transparency-and-naming` |
| 修订 5A | 需求窗口与技术方案窗口硬隔离及标题去撞名 | 引入 `REQUIREMENT_PHASE_TAG = "requirement"` 与 `"planning"` 硬隔离（沿用 3 槽位模型路由零迁移）；窗口名明确区分 `需求孵化`/`需求提案`/`需求探索`/`需求修订` 与 `技术方案`（停用 `方案规划`），侧栏 Tooltip 区分 `需求`/`技术方案` | 增量更新 `agent-collab-transparency-and-naming` 与 `workspace-session-ui-simplification` |
| 修订 6（1A+2A+3A） | Mermaid 图表缩放防畸变与拖拽平移修复 | 统一深浅主题字号 `14.0` + 校正双倍栅格上限（含 `<25%` 分档） + 全屏 `Fit` 上限 `100%` 并解耦手动 `25%` 下限 + 内联 `Fit` `60%..=100%` 且按 `(window_id, host_id, doc_byte_offset, source_hash)` 严格隔离实例态/ElementId（共享内容缓存） + 修全屏/内联拖拽与指针锚点缩放 | 新增规范 `mermaid-preview-interaction` |
| 修订 7A | macOS `.dmg` 自更新符号链接越界修复 | `find_app_bundle_in_dir` 先检直接子项 + `symlink_metadata` 禁跟符号链接 + 独立源包/挂载根与目标包祖先后代边界校验 + `is_macos_mountpoint` 精确挂载清理 | 增量更新 `macos-signing-and-tcc-hygiene`，同时覆盖 `Arbiter.app` 与 `Arbiter Test.app` |
| 修订 7B（2A+2C） | 测试版勾选只读增量导入正式版工作区与会话 | `is_test_flavor()` 专属空态/顶栏/文件菜单入口 + 默认全选轻量化弹窗 + 纯只读加载 `~/.arbiter/` + 幂等去重合并（含 `worktree-bases.json`、按 `flow.rs` 真实字段对 `spec_flow.json`/`flows/*.json` 结构化脱敏保留 `design_critic_verdict`/`tasks[].history` 并为导入 `Block` 写 `CriticVerdict.suppress_auto_replan = true` 保留原 `auto_replan_last_key` 不影响本地同版新 `Block` 自动回流且禁写 `sessions_v2_migrated`）+ 原地热刷新 | 新增规范 `test-flavor-data-import`、增量更新 `workspace-session-ui-simplification`，正式版零展示零侵入 |
| 修订 7C（3A+3C） | 复用同阶段会话按阶段开关前置原生压缩 | 为 `StageRouteSlot` 新增持久化 `pre_compact_on_reuse: bool` 开关（覆盖 `planning`/`critic`/`implement`，自动复用 `code_review` 归属 `critic`；默认关闭 `false`）及桌面端全局/工作区双层入口；`CliProvider` 新增 `compact_cmd: Option<String>`（仅内置 `claude`/`codex`/`agy` 设为 `"/compact"`，`gemini`/`opencode` 保持 `None` 未验证不默认开启）；仅在命中 `ReusePhaseSession`/自动复用 `code_review:<skey>`、开关开启、声明了 `compact_cmd` 且终端为 `Idle` 时，先单行独立提交 `<cmd>\r` 再直接按既有 `inject_bracketed_paste` 路径注入业务提示词交由 CLI 自行排队；非 `Idle` 不压缩、写入失败/未声明直接发提示词不阻断不弹错，手动 `/compact` 不变 | 增量更新 `board-stage-workflow-and-delivery` 与 `agent-collab-transparency-and-naming`，零客户端状态机与零 PTY Host 协议改动 |

---

## 2. 目标与非目标

### 2.1 技术目标
1. **macOS 权限治本（1A）**：
   - `scripts/package-app.sh` 与 `.github/workflows/release.yml` 支持 Developer ID 正式签名+公证+staple、本机固定自签证书身份锁定、以及无证书回退 ad-hoc 三态平滑切换；`Info.plist` 补齐 TCC 用途描述，最小化 `entitlements.plist` 启用 Hardened Runtime 而不开启 App Sandbox；`.tar.gz` 打包禁用 AppleDouble 污染，且 `crates/arbiter-app/src/updater.rs` 安装替换 `.app` 时仅清除 `com.apple.quarantine` 保留离线公证票据与签名完整性。
   - `$HOME` 根打开场景下，`code_view.rs`、`state.rs`、`search_replace.rs` 不再盲扫 `Desktop`/`Documents`/`Downloads`/`Library`/`Pictures` 等受保护子目录，同时保留用户显式打开 `~/Documents/<repo>` 的正常扫描能力。
   - macOS 移入废纸篓改用 `TrashContext` + `DeleteMethod::NsFileManager`，消除「控制访达」Automation 弹窗。
2. **后台自动流转与审查全链路打通（2A）**：
   - 接通 `SwarmHub::set_ui_wakeup` 至 `schedule_background_refresh`，以按 `WorkspaceId` 隔离的脏工作区队列驱动后台工作区独立完成方案指纹对账、`tasks.md` 同步、自动挑刺与回流修订，彻底消除“不切回窗口/不点开会话就不推进”的断链。
   - **贯穿三层提交与熔断的审查投递身份与条件回滚**：开启 `external_code_review` 时，开发会话直接勾 `[x]` 被拦截进入 `Review` 后立即触发在线投递或入队后台静默拉起 `code_review:<skey>`（按 `(ws_id, change_key, task_key)` 去重）。第一层 `PendingCodeReviewRequest`、第二层 PTY 收件箱 `PendingMessage` 与第三层延迟 `\r` 提交窗口均绑定 `CodeReviewDeliveryIdentity`；通过 `inject_bracketed_paste_cancellable` 执行两阶段可取消提交（写正文后等待期间轮询 `cancel_flag`，发 `\r` 前二次复核边界，捕获真实 `\r` `io::Result` 仅在 `Ok(())` 且边界仍匹配后置 `review_delivered = true`）；冷启动/忙碌/打字冷却入 `ws.inboxes` 及延迟 `\r` 期间均保持 `review_delivered = false` 并登记 `in_flight_review_deliveries`；`trigger_circuit_break_locked` 与 `cancel_pending_code_reviews_locked` 在关互审、切变更、25s 冷启动超时、关闭终端、任务升版/离场与任意路径触发熔断时统一清理三层队列并条件回滚。
   - **后台挑刺与回流的变更级锁定、结论版本令牌与双端复核**：`WorkspaceSwarmState` 维护 `flow_bind_gen` 与 `active_critic_dispatches`，`IpcRequest::SpecCritic` 兼容可选版本令牌；`flow_critic_verdict` 接收端强制校验显式参数及 `active_critic_dispatches`（或重启回退落盘派发记录），已投递终端在改绑或方案升版后迟到上报 `pass`/`block` 一律拒收绝不放行新方案。`state.rs` 引入 `ChangeDispatchToken` 锁定 `(ws_id, spec_root, change_key, proposal_version, design_revision, bind_gen, dispatch_gen)`，在异步回调与 `finish_plan_bundle_dispatch` 最终投递前双端复核；处理中工作区改绑立即中止旧派发，后台转前台且通过校验时无焦点抢占单次投递；`flow_dispatch_design_critic`、`flow_mark_auto_critic_dispatched`、`flow_mark_auto_replan_dispatched` 与 `*_for_change` 锁内校验 `expected_change_key` 与修订禁止按此时活跃 overlay 盲写；后台 `advance_background_workspace_flow` 复用 `reconcile_design_docs_sha256_on_refresh` 完整保留中止半成品定格与旧非 `v2:` 指纹静默升级守卫。
   - 确立 `max_auto_review_rounds` > `MAX_AUTO_HOPS = 6`（正常跨任务推进清零）> `MAX_SAME_TASK_REJECT_HOPS = 4`（跨并发打回兜底）三级熔断优先级，修复自动修订误调 `dispatch_human_message` 清空熔断的问题；按 Provider 建立可验证启动就绪判定、25s 冷启动超时退出自动投递并清理收件箱自动包条件回滚待手动，以及无 Bracketed Paste 安全单行指针提交策略。
3. **全应用三层 UI 减噪（3A）**：
   - 清理 P0 看板四视图冗长导游卡、重复状态展示与 `proposal_version=`/`design_revision=`/`SpecHub` 内部术语；收敛全部 32 处 `empty_state_view` 副标题；精简 P1/P2 小字、Capsule 墙、Spotlight 教学条、弹窗副标题、括号注释与 `~/.arbiter/...`、`env_probe.json`、`model_flag` 等泄露文本；移除无项目空态次按钮 `empty-input-dir`，主按钮文案统一为 `导入项目`，彻底删除 `render_add_project_modal` 及其专属状态字段，侧栏空态、顶栏 `rail-add-proj` 与菜单 `AddRootProject` 统一直接调用 `browse_root_project(cx)` 拉起系统原生目录选择器。
4. **提交中文化、按需 AI 提交说明生成与会话标题中文化（4A1+4A2+4B1）**：
   - 统一 `openspec.rs`、`arbiter-git/src/lib.rs`（遵循 `branch.<cur>.rebase > pull.rebase`、`pull.squash`、`pull.ff > merge.ff`、`pull.autoStash > merge.autoStash` 优先级，保留未配置整合策略分叉报错及多 `branch.<cur>.merge` 原生 `pull`，快进与合并分支均透传有效 `--[no-]autostash`，仅显式允许且确需产生合并提交时注入中文 `-m`）与 `merge.rs` 自动合并/冲突解决/归档提交为「英文 Conventional 前缀 + 中文范围与描述」；激活 `RootProject.commit_template`；协作提示词补齐中文提交约束（运行态 `WorkspacePromptContext` 新增 `pub commit_template: Option<String>` 并核对全仓 8 处构造点）。
   - **阶段交付与 Diff 页按需 AI 提交说明**：`deliver_ai_commit_auto` 默认关闭（`false`），`Diff` 页仅手动 `✨` 触发；统一 `commit_selected_paths_isolated` 与只读采集器使用 `--literal-pathspecs`，采集链路全程 `--no-optional-locks`/`GIT_OPTIONAL_LOCKS=0` 绝不刷新 `.git/index`，临时索引与对象库全部置于 `temp_dir` 实现 `.git/` 零写入，前置 `check-attr filter` 命中活跃 `clean`/`process` 过滤器时降级本地初稿，全部 `diff` 显式 `--no-ext-diff --no-textconv -c diff.external=` 并以 `--raw --no-abbrev -z` 全量 OID 计算 SHA-256 指纹；通过 `CommitAiIsolatedEnv` 执行可执行验真、托管策略/Hook 清零、沙箱内全量探测与 macOS Seatbelt 强隔离四重 Fail-Closed 门禁，仅准入官方签名 `codex`（`claude`/`agy`/`gemini` 及未验证包装器一律拒入且绝不接收源码 Diff），按 `(ws_id, surface, repo_key)` 绑定输入框并统一 6 项防手改守卫。
   - 修复 `import_native_session`、`move_rail_session_to_workspace`、后台探针竞态、`update_workspace_session_title` 与 `restore_saved_terminal`（透传恢复标题元数据原子同步 `sessions.json` 与 `terminals.json`）共 5 处 `auto_titled` / `custom_title` 丢失覆写漏洞；补全 4 条派发链路中文标题；7 家原生会话标题提取实施中文优先策略；收紧 OSC 标题清洗过滤 spinner 前缀与英文应用名。
5. **只读参考仓去审批化（5A）**：
   - 提示词与协议声明聚合根未挂载子仓天然只读可读，移除 `--kind reference` 上报要求；新建工作区与「方案 → 涉及仓库」移除参考仓 UI、审批卡与「转参考」入口，决策收敛为二选一；`load_overlay_disk` 自动迁移存量 `Reference --pause` 并统一有效暂停判定；按变更隔离存储静默预检忽略列表至 `FlowRuntimeOverlay.precheck_ignored_repos`（不再新写 `WorktreeSpec.ref_repos`，存量仅对原绑定变更一次性平滑迁移）；`Hub::handle_repo_add` 与 `App::mount_sub_repos_batch` 双入口均捕获实际变更身份并在挂载成功统一清理，且 `PlanPrecheckPrompt` 与「挂载并生成」异步回调绑定 `(ws_id, spec_root, change_key, bind_gen)` 阻断同工作区改绑后旧请求续跑。
6. **模型发现修正与 Paseo 式可编辑模型配置（修订 1A + 2A）**：
   - 将 `CliProvider.models` 升级为 `ProviderModelEntry { id, label, efforts, default_effort }` 结构化条目（自定义反序列化无损兼容旧 `Vec<String>`），新增 `ModelSourceMode`（`UserFirstWithProbe` / `UserOnly`）支持单 Provider 独立配置「用户优先 + 追加探测去重」或「仅使用用户配置（禁探测）」，并支持可选 `effort` 参数按 CLI 语法安全透传。
   - 修正 `codex`/`claude`/`agy`/通用行与 `gemini` 探测解析及网关配置指纹缓存失效，严禁未校验展示名（如 `read_native_agy_route` 读到的展示名）直接流入 `--model`；重构 `render_searchable_model_picker` 为 Paseo 风格（主标题展示名 + 等宽真实 ID + `PressEnter` 选中匹配项，不误注自由文本）并提供弹窗内 `✎` 模型增删改落盘能力。
7. **A→B 派发冷启动就绪与防丢输入补强（修订 3A）**：
   - 严守 `AgentState::Starting` 边界，PTY 读线程禁止对全部 AI CLI（含无 Stop-Hook）因首帧横幅/加载输出将 `Starting` 误翻为 `Busy`，且 `human_sender` 对冷启动中终端同样入队等待确认就绪；修复 `hub.rs:488` 出队失败 `push_front` 回滚不伪造 `"delivered"`；统一单终端串行写队列、动态提交延迟 `200ms..=500ms` 与超 2KB 多行落盘 `prompts/inject-*.md` 单行指针；25s 冷启动超时或熔断仅条件回滚自动审查包，对普通派发消息不清空队列并在 B 终端顶部展示持久「待投递 · 一键立即发送」操作条。
8. **挑刺回流次数独立配置与审核范围红线（修订 4B + 修订 4）**：
   - 新增 `~/.arbiter/flow_defaults.json` 全局默认 `auto_critic_replan_max_rounds`（默认 `2`，范围 `1..=10`）及工作区级 `WorkspaceFlowConfig.auto_critic_replan_max_rounds: Option<u32>`，与代码审查 `max_auto_review_rounds` 彻底解耦，并在「方案 → 挑刺与校验」与全局阶段协同弹窗提供调节 UI，调高上限即时解除已达旧上限的阻断。
   - 抽取统一方案审核与代码审核范围红线条款并注入全部审查、挑刺、回流与交接包生成入口，方案审核严守 `proposal.md`/`Non-Goals`（多轮复审聚焦上轮阻塞项与增量改动），代码审核仅审本次修改，`write_handoff_packet` 完整汇总未暂存/已暂存/未跟踪新文件并在顶部声明审查边界。
9. **需求窗口与技术方案窗口硬隔离及标题去撞名（修订 5A）**：
   - 新增 `REQUIREMENT_PHASE_TAG = "requirement"` 与技术方案侧 `"planning"` 硬隔离，沿用现有 3 槽位模型路由配置（零配置迁移）；需求侧 6 处入口新建打标与 `ReusePhase` 复用严格隔离在 `"requirement"`，技术方案侧复用与后台回流/规划唤醒严格仅匹配 `"planning"`；统一明确窗口标题（`需求孵化` / `需求提案` / `需求探索` / `需求修订` vs `技术方案`，彻底停用 `"方案规划"`）与侧栏 Tooltip 阶段标签（`阶段: 需求` / `阶段: 技术方案`）。
10. **Mermaid 图表缩放防畸变与全屏/内联拖拽平移修复（修订 6：1A + 2A + 3A）**：
    - 统一 `Theme::dark()` 与 `Theme::modern()` 基准字号为 `14.0`，剥离根 `<svg>` `style="max-width: ..."` 并校正 `render_mermaid_raster` 相对 `gpui-pre` 内置 `SMOOTH_SVG_SCALE_FACTOR = 2.0` 的双倍放大（含 `< 25%` 栅格分档）；重构浮点平滑滚轮缩放移除微小事件强制 `±1%` 步进；
    - 全屏 Lightbox `Fit` 上限锁定 `100%`（1A）、下限（`LIGHTBOX_FIT_MIN_SCALE = 0.01`）与手动缩放 `25%` 解耦并基于实测画布 `canvas_bounds` 计算，超长/超宽大图可缩小至 `< 25%` 完整展示不裁切；移除中间层 `card.occlude()`（仅保留 `backdrop.occlude()`）并在 `backdrop` 常驻 `on_mouse_move`/`on_mouse_up`/`on_mouse_up_out` 彻底修复画布拖不动与松手粘手、补齐 `clamp_pan` 边界钳位、`⌘/Ctrl + 滚轮` 鼠标指针锚点缩放与无修饰键双指/滚轮平滑平移（3A）；
    - Markdown 内联卡片保留内容级 SVG/栅格共享缓存，而实例级容器宽度/缩放态/`thread_local!` `ScrollHandle`/拖拽态与 GPUI `ElementId` 严格按 `(window_id, host_id, doc_byte_offset, source_hash)` 隔离，将极宽图压缩下限由 `25%` 提至 `60%`（上限 `100%`）并补齐左键拖拽平移与窗口级松手兜底（2A）。
11. **macOS `.dmg` 自更新镜像包禁跟符号链接安全替换与挂载清理（修订 7A）**：
    - 升级 `updater.rs::find_app_bundle_in_dir` 先检直接子项并使用 `fs::symlink_metadata` 严禁跟随 `mnt/Applications -> /Applications` 符号链接；在 `install_macos_app_bundle` 备份旧包之前强制校验源包非符号链接、`canonicalize` 严格位于挂载/解压根目录内且与 `target_app` 不相等也不互为祖先/后代（拦截图谋落入 `target_app` 子目录）；挂载前先以 `is_macos_mountpoint` 判定真实挂载点，仍挂载时卸载失败即报错中止、仅未挂载或卸载成功后安全清理重建 `mnt_dir`，统一覆盖 `Arbiter.app` 与 `Arbiter Test.app`。
12. **测试版（`Arbiter Test`）勾选只读增量导入正式版工作区与会话（修订 7B：2A + 2C）**：
    - 严格以 `is_test_flavor()` 门控无项目空态次按钮、侧栏顶栏按钮与文件菜单入口（正式版零展示零修改，维持 v6 方案 C 空态单按钮「导入项目」）；提供默认全选轻量化弹窗展示正式版项目、工作空间数与去重历史会话数；纯只读读取 `~/.arbiter/`（禁调用写盘 `ProjectStore::load_from_home`，亦禁止写入全局 `~/.arbiter-test/sessions_v2_migrated`）增量幂等去重合并项目、Worktree 与 `worktree-bases.json`、唯一「默认」虚拟空间；按 `flow.rs` 真实 JSON 结构对 `spec_flow.json`/`flows/*.json` 脱敏补缺（保留 `design_critic_verdict`/`tasks[].history`、版本指纹与原 `auto_replan_last_key`，清 `role_bindings`/`critic_dispatch_counts_by_agent`/`design_critic_dispatched_*`/`active_critic_dispatch`/`pending_auto_critic_key`/`auto_critic_last_key`/`tasks[].{assignee,reviewer,review_delivered}`，仅对导入的 `Block` 裁决写入 `CriticVerdict.suppress_auto_replan = true` 抑制本条导入裁决自动回流，不影响测试版对同版本重新挑刺产出本地新 `Block` 的自动回流并保留源端真实已回流幂等语义）；将 `sessions.json`/`terminals.json` 非 shell 有效会话归并至测试版 `sessions.json`（严禁复制 `terminals.json`），失效 `SwarmHub` 内存缓存后原地热刷新。
13. **复用同阶段会话及自动复用代码审查端按阶段开关前置原生压缩（修订 7C：3A + 3C）**：
    - 为 `StageRouteSlot` 新增可持久化按阶段开关 `pre_compact_on_reuse: bool`（覆盖 `planning`/`critic`/`implement`，其中自动复用的 `code_review:<skey>` 归属 `critic` 槽位；沿用全局 `~/.arbiter/stage_agent_routes.json` 与工作区 `spec_flow.json` 双层配置并在桌面端提供全局弹窗与工作区 Popover 开关入口；**默认关闭（`false`）**）。
    - 基于 `claude` 2.1.340 实测（`/compact` 进行中提交文本显示 `Queued · ctrl+x ctrl+s to send now`，不打断压缩并在压缩结束后作为新一轮执行）、`codex` PR #15259（v0.117.0 起支持压缩期间输入排队至回合结束，本机 `0.175.0` 列入实机核验）与 `agy` 1.5.27（默认 `Queued Messages = Queue` 排队至当前轮结束，`/compact` 自身算一轮；`queuedMessages=send-immediately` 时除外），`CliProvider` 仅新增 `compact_cmd: Option<String>`（仅内置 `claude`/`codex`/`agy` 设为 `"/compact"`；`gemini`/`opencode` 排队无依据，默认保持 `None` 标明未验证不开启）。当 `ReusePhaseSession` 或自动复用在线 `code_review:<skey>` 派发命中时，仅当阶段开关开启、Provider 声明 `compact_cmd` 且终端严格处于 `AgentState::Idle` 时，通过 `try_submit_pre_compact_if_idle` 单行独立写入 `<cmd>\r`（绝不合入 bracketed paste），随即按既有 `inject_bracketed_paste`（`hub.rs:3207`/`3361` 或 `:3335`）正常发送提示词由 CLI 自行排队；非 `Idle`（`Busy`/`Starting`/`WaitingApproval`）不压缩按现有逻辑处理，写失败或未声明直接发提示词不阻断不弹错，压缩结束绝不当作任务完成，用户手动 `/compact`、手动 `ExistingSession`、显式 `task.reviewer` 与 `SpawnNew` 均不受影响。

### 2.2 非目标（Non-Goals）
1. 不调整「归档后合并主干触发构建」或任何 CI/CD 构建触发条件。
2. 不绕过或自动批准外部 AI CLI 自身命令权限确认（`WaitingApproval`）。
3. 不使用额外 LLM 调用翻译或改写会话标题（4B1 严格零额外 LLM 开销）。
4. 不在未显式点击 `✨` 或未手动开启自动开关时默认将源码 Diff 交给 AI CLI，严禁调用未通过可执行验真、托管策略/Hook 清零、能力探测与 OS 级强隔离沙箱四重门禁的 CLI（含 `claude`/`agy`/`gemini` 及未验证包装器），亦不要求配置第三方 HTTP API Key。
5. 不在 Worktree 容器下创建指向主仓的 symlink。
6. 不改动看板 5 主 Tab 双栏主体架构，不删除既有 Spec 规定的核心状态与单测锁死横幅/操作确认。
7. 不将阶段模型路由配置拆分为 4 个独立路由槽位（保持 `planning`/`critic`/`implement` 3 槽位零配置迁移，仅在会话阶段标签与标题层隔离需求与技术方案）。
8. 不为本次或新增功能拆出或新增单元测试类，不以执行单元测试作为默认编译门禁（编译统一 `cargo check --workspace`）。
9. 不更换现有离线 `mermaid-rs-renderer` 渲染引擎或引入浏览器/远程渲染依赖，仅修复桌面端预览的缩放、清晰度与拖拽交互体验。
10. 不在正式版展示测试版数据导入入口，不复制正式版 `terminals.json` 自动拉起运行中终端（防双端同一会话并发冲突），也不复制磁盘业务代码仓；不为排队行为未验证的 CLI（`gemini`/`opencode`）默认声明压缩命令，不引入客户端压缩状态机、正则完成检测或 PTY Host 协议变更，也不在非 `Idle` 终端、`ExistingSession` 手动指定、新建会话或终端内手打输入时触发自动压缩。

---

## 3. 核心流程与架构图

### 3.1 综合治理链路总览图

```mermaid
flowchart TD
    A["启动与打包 / 工作区操作"] --> B{"分支场景"}

    B -->|"macOS 发布与本地打包"| B1["检查签名身份与 Secrets"]
    B1 -->|"Developer ID + 公证"| B2["逐个签名 -> 公证 staple app -> COPYFILE_DISABLE 打 tar.gz -> dmg 签名公证; updater 仅清 quarantine"]
    B1 -->|"本机固定自签 / 无证书"| B3["指定身份签名或回退 ad-hoc + Info.plist TCC 描述; codesign -d -r- 校验 DR"]

    B -->|"打开 $HOME 或删除文件"| C1["is_home_root 与 is_protected_home_subdir 按父目录守卫"]
    C1 -->|"拦截盲扫 / 放行显式子项目"| C2["跳过预折叠与全盘搜索; 废纸篓走 NSFileManager"]

    B -->|"后台工作区流转与提审"| D1["SwarmHub 登记 dirty_spec_workspaces 与 flow_bind_gen 触发 ui_wakeup"]
    D1 -->|"非活跃工作区独立推进"| D2["advance_background_workspace_flow 携带 ChangeDispatchToken 对账; flow_critic_verdict 核验版本令牌拒收迟到结论"]
    D2 -->|"external_code_review 开启且勾 x 拦截"| D3["三层审查身份 + 严格 Starting 就绪门禁 + 失败回滚 + 串行写与超 2KB 落盘"]

    B -->|"阶段交付或 Diff 页提交说明"| E1["先填基于勾选部分的本地规则初稿"]
    E1 -->|"默认自动开关关闭"| E2["停留本地初稿，不主动外发 Diff"]
    E1 -->|"手动点击按钮或显式开启开关"| E3["--no-optional-locks + temp_dir 对象库 + 无外部过滤器检查 + --raw --no-abbrev 指纹"]
    E3 -->|"四重 Fail-Closed 门禁 (仅 macOS 官方签名 codex)"| E4["Seatbelt 禁写/禁子进程 + 隔离 CODEX_HOME 30s 生成; 6 项守卫防手改覆盖"]
    E3 -->|"含托管策略 / 包装器 / 不合规 CLI / 活跃过滤器 / 超时"| E5["Fail-Closed 拒入不传 Diff; 静默降级保留本地初稿并轻提示"]

    B -->|"规划与仓库作用域"| F1["聚合根未挂载仓天然只读可读; 存量 Reference --pause 自动迁移"]
    F1 -->|"用户跳过预检或移除冗余仓"| F2["按变更写入 FlowRuntimeOverlay.precheck_ignored_repos 防重复弹窗 (不串改绑新变更)"]

    B -->|"模型选择与配置 (1A+2A)"| G1["结构化模型条目 (真实 ID + 展示名 + 可选 effort) + 单 Provider 探测开关"]
    G1 --> G2["真实 ID 校验 + 回车选匹配项 + UI 离线编辑持久化"]

    B -->|"挑刺回流上限与审核边界 (4B+修订4)"| H1["全局默认 2 次 + 工作区覆写 (解耦 max_auto_review_rounds)"]
    H1 --> H2["方案/代码审核严守当前修改范围; 交接包含未暂存/已暂存/未跟踪清单"]

    B -->|"需求与技术方案窗口隔离 (5A)"| I1["需求侧 phase_tag=requirement vs 方案侧 phase_tag=planning"]
    I1 --> I2["同阶段复用与后台回流互不串台; 窗口名区分 需求* / 技术方案"]
    B -->|"Mermaid 图表预览与交互 (修订 6)"| J1["统一字号 14.0 + 校正双倍栅格上限 + 浮点平滑滚轮"]
    J1 --> J2["全屏 Fit<=100%/修拖拽/钳位/指针锚点/滚轮平移; 内联 Fit 60%~100% + 左键拖拽"]
    B -->|"导入根项目 (v6 方案 C)"| K1["空态单按钮 导入项目 / 顶栏图标 / 菜单 AddRootProject"]
    K1 --> K2{"browse_root_project 原生选择器结果"}
    K2 -->|"选定目录"| K3["import_root_project_path 导入项目"]
    K2 -->|"用户取消 / 空选择"| K4["静默返回 (零导入副作用，不报错误)"]
    K2 -->|"平台报错 / 通道中断"| K5["持久通知保留原始错误 + 基于 current_exe() 生成带引号可复制恢复命令 (先退出当前实例再执行)"]
    B -->|"macOS .dmg 自更新 (7A)"| L1["is_macos_mountpoint 判挂载清残留; find_app_bundle_in_dir 先检直属且 symlink_metadata 禁跟软链"]
    L1 -->|"校验 src_canon 在 mnt 内且不与 target_canon 互含"| L2["ditto 替换 Arbiter / Arbiter Test + 仅 detach 成功删空 mnt"]
    B -->|"测试版导入正式版 (7B)"| M1["仅 is_test_flavor() 开放入口 -> 纯只读扫描 ~/.arbiter/ (禁写全局 sessions_v2_migrated)"]
    M1 -->|"幂等合并与 flow.rs 结构化脱敏"| M2["保留 design_critic_verdict/tasks[].history 与原 auto_replan_last_key; Block 写 suppress_auto_replan=true -> 原地热刷新"]
    B -->|"复用同阶段会话/自动复用 code_review:<skey> 前置压缩 (7C)"| N1{"ReusePhaseSession/自动复用code_review + 阶段开关开 + compact_cmd + 终端Idle?"}
    N1 -->|"命中 (claude/codex/agy)"| N2["单行独立写入 <cmd>+回车 (写错仅告警忽略) -> 走现有 inject_bracketed_paste 路径发送提示词交 CLI 排队"]
    N1 -->|"开关关闭 / 非Idle / gemini·opencode未验证 / ExistingSession / 手打"| N3["跳过压缩，完全按现有派发与入队逻辑执行 (不阻断、不弹错)"]
```

### 3.2 后台自动流转、派发防丢与 AI 提交说明时序图

```mermaid
sequenceDiagram
    autonumber
    participant Dev as "后台工作区开发终端"
    participant Hub as "SwarmHub 调度与状态机"
    participant Bg as "schedule_background_refresh"
    participant Rev as "code_review:skey / B 终端"
    participant UI as "阶段交付 / Diff / 终端顶部条"
    participant Git as "arbiter-git Diff 采集"
    participant CLI as "官方签名 codex (Seatbelt 沙箱)"

    Note over Dev,UI: 链路 A：后台工作区 [x] 拦截、Starting 保护、出队失败回滚与超 2KB 安全注入 (2A + 修订 3A)
    Dev->>Hub: "写入 tasks.md 勾 [x]"
    Hub->>Hub: "1.5s 巡检检出变更 -> 登记 dirty_spec_workspaces"
    Hub-->>Bg: "ui_wakeup 信号 (async_channel try_send)"
    Bg->>Bg: "非活跃工作区调用 advance_background_workspace_flow (校验 ChangeDispatchToken/flow_bind_gen)"
    Bg->>Hub: "sync_and_get_flow_tasks_if_seq"
    Hub->>Hub: "merge_openspec_tasks_with_revision_ex 拦截入 Review 并还原 [ ]"
    alt "存在合规在线终端、非 Starting 且未熔断"
        Hub->>Rev: "超 2KB 多行落盘 prompts/inject-*.md 指针; 串行写队列 trigger inject_bracketed_paste_cancellable (阶段 1 写正文)"
        Rev-->>Hub: "进入 Submitting 态 (review_delivered 保持 false)"
        Rev->>Hub: "阶段 2 按长度动态延迟 200~500ms 后发送 CR 前复核边界"
        alt "复核通过且 CR write+flush 真实 Ok(())"
            Rev->>Hub: "阶段 3 置 review_delivered = true 并写 review_delivered 事件"
        else "窗口内取消 / 跨消息熔断 / CR 报错"
            Rev-->>Hub: "中止发 CR 并按身份条件回滚 (自动审查记未投递; 普通消息 push_front 回滚)"
        end
    else "终端处于 Starting(横幅禁误翻 Busy) / 忙 / 冷却 / 无终端"
        Hub->>Hub: "入队 pending_code_reviews 或 ws.inboxes (human_sender 同受 Starting 门禁)"
        Bg->>Rev: "静默 spawn 并等待确认就绪后出队复核边界与串行注入"
        alt "出队注入返回 Err"
            Rev-->>Hub: "push_front 回滚队首 + 递增 retry_count 退避，严禁伪造 delivered"
        else "超过 25s 冷启动超时 / 触发熔断 / 切变更"
            Rev-->>Hub: "自动审查包经 cancel_pending_code_reviews_locked 条件回滚待手动"
            Rev-->>UI: "普通派发/Send 保留队列并在 B 终端顶部展示 一键立即发送 操作条"
        end
    end

    Note over UI,CLI: 链路 B：阶段交付与 Diff 页按需合规 AI 提交说明生成 (4A2)
    UI->>Git: "collect_selected_files_diff_for_ai (--no-optional-locks + temp_dir 索引/对象库 + 过滤器检查)"
    Git-->>UI: "返回 12KB 截断最终快照 Diff 与 --raw --no-abbrev OID 指纹 (对 .git 零写入)"
    UI->>UI: "预填本地规则初稿; 默认 auto=false 不主动调用 CLI"
    opt "用户手动点击生成按钮或已开启自动开关且未命中缓存/手改"
        UI->>CLI: "四重 Fail-Closed 门禁 (codesign 验真 + 托管策略清零 + 沙箱探测 + Seatbelt profile)"
        CLI->>CLI: "在空 cwd + 隔离 CODEX_HOME + 无 ARBITER_* 30s 异步单轮执行"
        alt "CLI 成功返回 Conventional 中文说明"
            CLI-->>UI: "stdout / isolated_cwd 输出文件原始文本"
            UI->>UI: "sanitize 后校验 6 项守卫 (含点击后是否手改与选集一致) -> 回填"
        else "不合规 / 托管 Hook / 包装器 / 活跃过滤器 / 超时"
            CLI-->>UI: "错误或超时强杀并清理临时目录"
            UI->>UI: "静默降级保留本地规则初稿并轻提示"
        end
    end

    Note over Dev,CLI: 链路 C：复用同阶段会话 / 自动复用 code_review:<skey> 按阶段开关空闲前置压缩（修订 7C：3A + 3C）
    UI->>Hub: "ReusePhaseSession 或勾 [x]/提交审查自动复用 code_review:<skey> (code_review 归属 critic 槽位)"
    Hub->>Hub: "检查 effective_stage_agent_routes[slot].pre_compact_on_reuse + compact_cmds_by_provider + term.agent_state() == Idle"
    alt "开关开启 && Provider 声明 compact_cmd (claude/codex/agy) && 终端严格处于 Idle"
        Hub->>CLI: "try_submit_pre_compact_if_idle: 单行独立写入 <cmd>+CR (与 prompt 分离; 写入失败仅告警跳过)"
        Hub->>CLI: "紧接着按既有 start_cancellable_inject_locked / inject_bracketed_paste 发送新提示词"
        CLI-->>Hub: "CLI 原生队列承接，压缩回合结束后自动开始执行新提示词 (压缩结束绝不触发 Done/Review)"
    else "开关关闭 / Busy·Starting·WaitingApproval / gemini·opencode / 写失败 / ExistingSession·SpawnNew·手打"
        Hub->>CLI: "跳过压缩，按现有直发或 ws.inboxes (hub.rs:3207) 入队逻辑投递，不阻断不弹错"
    end
```

### 3.3 任务状态、分级熔断与静默终端就绪状态机

```mermaid
stateDiagram-v2
    [*] --> Todo: "任务初始化"
    Todo --> Doing: "派发执行 (排除人工验收)"
    Doing --> Review: "提交审查或勾 [x] 被外部互审拦截"

    state Review {
        [*] --> Undelivered: "初始未投递 (review_delivered=false)"
        Undelivered --> QueuedInInbox: "入 ws.inboxes 排队 (review_delivered 保持 false)"
        QueuedInInbox --> Submitting: "出队复核通过，阶段 1 写正文等待延迟 CR"
        Undelivered --> Submitting: "同步写入正文，进入延迟 CR 提交窗口"
        Submitting --> Delivered: "CR 前复核通过且 write+flush==Ok(()) (review_delivered=true)"
        QueuedInInbox --> Undelivered: "出队失配/25s超时/切变更/跨消息熔断条件回滚"
        Submitting --> Undelivered: "延迟期取消/切变更/熔断/CR 报错条件回滚"
        Undelivered --> Undelivered: "熔断阻断待手动"
        Delivered --> Escalated: "打回超 max_auto_review_rounds (最高优先级)"
    }

    Review --> Doing: "审查打回 (累加全局跳数与 same_task_auto_hops)"
    Review --> Done: "审查通过 (正向完成清零全局跳数与该任务计数)"

    state TerminalLifecycle {
        [*] --> Starting: "后台静默 spawn (120x36)"
        Starting --> Starting: "收到首帧横幅/加载输出 (全 CLI 禁止误翻 Busy)"
        Starting --> Idle: "显式 Hook 或 BRACKETED_PASTE+1200ms 或 ready_patterns+3500ms"
        Starting --> ColdStartTimedOut: "超过 25s 未就绪 -> 自动审查包回滚待手动; 普通派发保留队列+顶部一键发送"
        Idle --> Busy: "串行写队列 + 动态延迟 200~500ms (>2KB 落盘单行指针); 命中复用且开压缩开关时先单行独立提交 <cmd>+CR 再发提示词由 CLI 排队"
        Busy --> Idle: "StopHook (含 1s 缓冲) 或常规 Ctrl+C 3s / 无 Hook 15s / 30s 静默兜底 (压缩回合结束绝不当作任务完成)"
    }
```

---

## 4. 关键设计决策

> **无变更子项声明**：数据库 DDL 与 `erDiagram`：**无**；外部 HTTP/RPC 服务接口字段映射与 MQ 事件契约：**无**。本方案涉及桌面打包配置、本地持久化 JSON `#[serde(default)]` 增量字段、本地 IPC/CLI 兼容策略与多 Crate 核心逻辑。

### 4.1 macOS 双轨稳定签名、权限说明与误触消除（1A）

#### 4.1.1 签名与公证环境变量契约（`scripts/package-app.sh` & `.github/workflows/release.yml`）
| 字段名 | 类型 | 必填 | 默认值 | 说明 |
| :--- | :--- | :--- | :--- | :--- |
| `ARBITER_CODESIGN_IDENTITY` | String | 否 | `-` (ad-hoc) | 代码签名证书身份（如 `Developer ID Application: ...` 或本地自签证书名） |
| `ARBITER_CODESIGN_HARDENED` | String | 否 | 自动判定 | 为 `1` 或使用 `Developer ID` 证书时自动启用 `--options runtime` 与 `--entitlements` |
| `ARBITER_NOTARY_APPLE_ID` | String | 否 | 空 | Apple Developer 账号邮箱（CI 公证） |
| `ARBITER_NOTARY_PASSWORD` | String | 否 | 空 | App 专用密码（CI 公证） |
| `ARBITER_NOTARY_TEAM_ID` | String | 否 | 空 | Apple Team ID（CI 公证） |
| `ARBITER_NOTARY_KEYCHAIN_PROFILE` | String | 否 | 空 | 本机 `xcrun notarytool` 已保存的 Keychain Profile 名称 |

#### 4.1.2 最小权限、打包顺序与升级保活决策
1. **最小化 `scripts/macos/entitlements.plist`**：采用空权限字典 `<dict/>` 配合 Hardened Runtime（`--options runtime`）。经源码核验，`mlua` 使用纯 Luau 字节码解释器（非 JIT）、PTY 子进程不继承父进程 Hardened Runtime、`trash` 改走 `NSFileManager` 不发 AppleEvents，**严禁开启 `com.apple.security.app-sandbox`**，亦不申请 `allow-jit` / `disable-library-validation` / `apple-events`，确保权限面最小且顺利通过 Apple 公证。
2. **补齐 `Info.plist` 用途描述**：在 `scripts/package-app.sh` 写入 `NSLocalNetworkUsageDescription`、`NSDesktopFolderUsageDescription`、`NSDocumentsFolderUsageDescription`、`NSDownloadsFolderUsageDescription`。
3. **禁止 `--deep`、防 AppleDouble 污染与正确公证封装顺序**：
   - 先逐个签名内部二进制：`Contents/MacOS/arbiter-ctl` → `Contents/MacOS/arbiter` → 再签名外层 `Arbiter.app`（非 ad-hoc 且非本地自签离线模式携带 `--timestamp`，开启 Hardened Runtime 携带 `--options runtime --entitlements scripts/macos/entitlements.plist`）。
   - 若配置公证凭据：打包 `.app` 为临时 `.zip` 提交 `xcrun notarytool submit --wait` → 对 `Arbiter.app` 执行 `xcrun stapler staple` → **设置 `COPYFILE_DISABLE=1` 再压缩产出 `.tar.gz`**（避免 macOS `tar` 注入 `._*` AppleDouble 文件破坏 bundle 签名，同时保证 `updater.rs` 回退 `.tar.gz` 时 `.app` 内携带离线公证票据 `Contents/CodeResources`）→ 最后生成 `.dmg`、签名 `.dmg`、公证 `.dmg` 并 `stapler staple` `.dmg`。
4. **收窄 `updater.rs` 扩展属性清理（`crates/arbiter-app/src/updater.rs:851`）**：`install_macos_app_bundle` 第 875 行不得再调用全量递归剥离 `xattr -cr`（防止清除签名/公证相关扩展属性或破坏完整性），必须收窄为仅清除隔离属性：`xattr -dr com.apple.quarantine <target_app>`。
5. **CI 双轨、本地验证与升级校验口径**：
   - `.github/workflows/release.yml` 在 `macos` job 中探测 Secrets（`APPLE_CERTIFICATE_P12_BASE64`、`APPLE_CERTIFICATE_PASSWORD`、`APPLE_CODESIGN_IDENTITY`、`APPLE_NOTARY_*`），存在时创建临时 Keychain 导入 `.p12` 并传参调用 `package-app.sh`，并在 `if: always()` 步骤清理临时 Keychain；Secrets 缺失时自动回退 ad-hoc 签名不阻断开源/本地构建。
   - Designated Requirement 稳定性必须使用 `codesign -d -r-`（跨两次不同构建对比一致，而非仅看 `codesign -dvv`）；Developer ID 正式公证链必须对打包产物与**经 `updater.rs::install_macos_app_bundle` 从 `.tar.gz` 安装替换后的目标 `.app`** 同时执行 `codesign --verify --strict`、`codesign -dv --verbose=4`、`codesign -d --entitlements -`、`xcrun stapler validate` 与 `spctl --assess --type exec`。
6. **macOS `.dmg` 自更新镜像包禁跟符号链接安全替换与挂载清理（修订 7A，`crates/arbiter-app/src/updater.rs:2010-2031, 2241-2284, 2408-2438`）**：
   - **根目录直属优先与禁跟符号链接（`find_app_bundle_in_dir`）**：`scripts/package-app.sh:234-235` 生成的 `.dmg` 根目录固定放置 `<expected_bundle_name>` 与符号链接 `Applications -> /Applications`。原实现 `p.is_dir()` 会跟随符号链接且 `Applications` 字典序排在 `Arbiter.app`/`Arbiter Test.app` 之前，导致误命中宿主 `/Applications/Arbiter Test.app`。修复规则：
     1. 每层进入目录时先检查直接子项 `dir.join(expected_bundle_name)`，使用 `fs::symlink_metadata` 判定 `!meta.file_type().is_symlink() && meta.is_dir()`，命中即返回；
     2. 其余遍历严禁使用 `p.is_dir()`，改用 `fs::symlink_metadata(&p)`（或 `entry.file_type()`）严格仅向 `!ft.is_symlink() && ft.is_dir()` 且非 `.app` 的子目录递归（跳过所有符号链接及非目标 `.app` 内部目录），将 `.app` 内多级子目录噪音与软链越界彻底阻断。
   - **独立源包与挂载/解压根及目标包祖先后代全量边界校验（**新增辅助函数 `ensure_bundle_inside_root`** + `install_macos_app_bundle`）**：在 `.tar.gz`、**`.zip`（`updater.rs:2243`）** 与 `.dmg` 三个 macOS 安装分支执行 `install_macos_app_bundle` 且严格在 **`fs::rename(target_app, &stage_backup)` 之前**（避免自指源在备份后失效报 `Cannot get the real path` 并损坏原安装），必须调用新增 `ensure_bundle_inside_root(src_app, allowed_root, target_app)` 通过三项强校验（任一失败立即 `bail!`）：
     1. `fs::symlink_metadata(src_app)` 必须存在、`!file_type().is_symlink()` 且为目录；
     2. 对 `src_app` 与 `allowed_root`（`.dmg` 为 `mnt_dir`，`.tar.gz`/`.zip` 为 `extract_dir`）执行 `fs::canonicalize`，强制断言 `src_canon.starts_with(&root_canon)`；
     3. 若 `target_app` 存在且可 `canonicalize`，强制断言 `src_canon != target_canon && !src_canon.starts_with(&target_canon) && !target_canon.starts_with(&src_canon)`，同步拦截 `src_app` 落入 `target_app` 任意子目录或互为祖先导致的备份失效与自毁。
   - **基于真实挂载点判定的防误删清理（新增 `is_macos_mountpoint` + `.dmg` 生命周期）**：新增 helper `is_macos_mountpoint(dir: &Path) -> Result<bool>`：比对前先对 `dir` 自身执行 `fs::canonicalize`（兼容 `/tmp` 实际挂载为 `/private/tmp`），并通过 `hdiutil info -plist`（或对 `mount` 输出行按 ` on <mountpoint> (` 精确匹配，**严禁按空白切分以支持含空格路径**）判定真实挂载态；**卸载成功判定严格以 `hdiutil detach -force <mnt_dir>` 之后再次调用 `is_macos_mountpoint(&mnt_dir)` 返回 `Ok(false)` 为准，绝不仅依赖 `hdiutil` 退出码（实测叠挂场景下卸载成功仍可能返回退出码 16）**。挂载前后严格分阶段处理：
     1. **挂载前预清理**：若 `mnt_dir` 已存在，先调 `is_macos_mountpoint(&mnt_dir)` 区分普通脏目录与真实挂载点；若为真实挂载点则先执行 `hdiutil detach -force <mnt_dir>` 并复查 `is_macos_mountpoint(&mnt_dir)`——**仅当挂前复查仍为 `true` 时立即 `bail!` 中止本次挂载与安装**，绝不对未卸载目录调用 `fs::remove_dir_all`；仅确认 `Ok(false)` 方允许清理并重建空 `mnt_dir`；
     2. **安装后收尾清理**：镜像安装与结果组装完成后执行 `hdiutil detach -force <mnt_dir>`，同样**仅当再次调用 `is_macos_mountpoint(&mnt_dir)` 返回 `Ok(false)` 时**才删除空 `mnt_dir`；**若收尾 `detach` 失败（复查仍为 `true`），仅记录告警日志并跳过 `fs::remove_dir_all(&mnt_dir)`，绝不改变已完成替换的安装结果，严禁回退或报错**。本修复同时完整覆盖 `Standard`（`Arbiter.app`）与 `Test`（`Arbiter Test.app`）双风味自更新与侧装流程。

#### 4.1.3 `$HOME` 防盲扫与 `NSFileManager` 废纸篓
1. **统一父目录精确守卫（`crates/arbiter-workspace/src/lib.rs`）**：紧邻 `is_home_root` 新增：
   ```rust
   pub fn is_protected_home_subdir(path: &Path) -> bool
   ```
   规则：仅当 `path.parent().is_some_and(is_home_root)` 且目录名（不区分大小写）命中 `Desktop | Documents | Downloads | Library | Pictures | Movies | Music | Public | Applications` 时返回 `true`。**绝不按前缀 `starts_with` 一刀切**，从而保证用户显式导入 `~/Documents/my-repo` 作为项目根时正常浏览、展开与全局搜索。
2. **三处盲扫封堵**：
   - `crates/arbiter-app/src/code_view.rs`：`compact_single_dir_chain` 与 `render_dir_nodes` 在遍历 `$HOME` 下受保护直接子目录时跳过展开前预折叠探测（保留用户显式点击展开能力）。
   - `crates/arbiter-app/src/state.rs`：`expand_all_code_tree` 当 root 满足 `is_home_root` 时直接拒绝全量展开并轻提示，子目录入栈与内联 `compact_chain` 同步跳过 `is_protected_home_subdir`。
   - `crates/arbiter-app/src/search_replace.rs`：`scan_workspace_text` 对 `is_home_root(root_path)` 返回拒绝全盘扫描提示；`collect_scannable_files` 对 `is_home_root(dir)` 跳过进入 `is_protected_home_subdir`。
3. **废纸篓原生接口（`crates/arbiter-app/src/state.rs:11693`）**：`#[cfg(target_os = "macos")]` 使用 `trash::TrashContext::default()` + `trash::macos::TrashContextExtMacos::set_delete_method(DeleteMethod::NsFileManager)`（`Cargo.lock` 已锁定 `trash = 5.4.0`），彻底消除「控制访达」AppleEvent 弹窗。

---

### 4.2 后台自动流转与审查派发全链路打通（2A）

#### 4.2.1 持久/内存态结构扩展
| 归属模块 | 结构/字段 | 类型 | 默认值/持久化 | 说明 |
| :--- | :--- | :--- | :--- | :--- |
| `arbiter-swarm/hub.rs` | `SwarmHub.ui_wakeup` | `Arc<RwLock<Option<Arc<dyn Fn() + Send + Sync>>>>` | 纯内存 | `spawn_terminal_with_stage` 动态读取，解耦注册与终端拉起时序 |
| `arbiter-swarm/hub.rs` | `SwarmHub.dirty_spec_workspaces` | `Mutex<HashSet<Uuid>>` | 纯内存 | 按 `WorkspaceId` 精确登记待对账/推进的工作区 |
| `arbiter-swarm/hub.rs` | `PendingCodeReviewRequest` 扩展 | `+expected_revision: u32, +expected_review_rounds: u32` | 纯内存 | 绑定第一层队列入队时的 `change_key`、修订号与审查轮次，防切变更/过期错投 |
| `arbiter-swarm/hub.rs` | `CodeReviewDeliveryIdentity` & `PendingDeliveryMeta` | `PendingDeliveryMeta::CodeReview(CodeReviewDeliveryIdentity)` / `PendingDeliveryMeta::DesignCritic(ActiveCriticDispatch)` | 纯内存 | 为 `ws.inboxes` 与延迟 `\r` 提交窗口绑定不可伪造的身份及版本令牌 |
| `arbiter-swarm/hub.rs` | `PendingMessage.delivery_meta` | `Option<PendingDeliveryMeta>` | 纯内存 | 为 `ws.inboxes` 中排队审查与挑刺消息提供可复核与可取消身份 |
| `arbiter-swarm/hub.rs` | `PendingMessage.retry_count` & `next_retry_at` | `u8` & `Option<Instant>` | 纯内存 | 记录出队注入失败退避与重试上限（防无限空转） |
| `arbiter-swarm/terminal.rs` | `ManagedTerminal` 串行写锁 `write_queue_lock` | `Mutex<()>` | 纯内存 | 串行化多条粘贴正文与延迟 `\r` 提交，防止字节与回车交错 |
| `arbiter-swarm/hub.rs` | `WorkspaceFlowConfig.flow_bind_gen` / `next_critic_dispatch_id` / `critic_dispatch_counts_by_agent`（`flow.rs`） | `u64` / `HashMap<String, u32>`（`#[serde(default)]`） | 持久化 `spec_flow.json` | 改绑变更与每终端挑刺派发次数单调递增并落盘，跨同版/失败/取消/消费重派维持单调禁裸契约 |
| `arbiter-swarm/flow.rs` | `PersistedCriticDispatch` & `FlowRuntimeOverlay.active_critic_dispatch` | `{ dispatch_id, change_key, proposal_version, design_revision, bind_gen, agent_name, state: CriticDispatchState, require_explicit_dispatch_id }` | 持久化 `flows/*.json` | 严格绑定唯一已实际 `\r` 提交（`Committed`）且未 `Consumed` 挑刺派发，终端历史有派发即永久强制显式 `dispatch_id`，消费即落盘拒收重启重报 |
| `arbiter-swarm/hub.rs` | `WorkspaceSwarmState.next_review_dispatch_id` & `in_flight_review_deliveries` | `u64` & `HashMap<(String, String), InFlightReviewDelivery>` | 纯内存 | 按 `(change_key, task_key)` 登记在途审查包阶段（`QueuedInInbox` / `Submitting { commit_id, cancel_flag }`），阻止重复入队与延迟窗口串台 |
| `arbiter-swarm/flow.rs` | `FlowRuntimeOverlay.design_critic_dispatched_agent` | `Option<String>`（`#[serde(default)]`） | 持久化 `flows/*.json` | 仅作无 `active_critic_dispatch` 存量遗留数据的单次兼容读取并在消费后立即写入 `Consumed` 哨兵 |
| `arbiter-swarm/flow.rs` | `FlowTask` 改动范围字段 & `IpcRequest::SpecSubmit` 可选参数 | `+submitted_files, +submitted_commits, +base_head_commits` & `+files, +commits`（`#[serde(default)]`） | 持久化 `flows/*.json` / IPC | 认领记录基线 HEAD，提交可选声明本任务已确认文件与已提交范围 |
| `arbiter-swarm/hub.rs` & `terminal.rs` | `SavedTerminalEntry.phase_tag_migrated` & `ManagedTerminal.phase_tag_migrated` | `bool`（`#[serde(default)]`） | 持久化 `terminals.json` | 内存与磁盘同步记录阶段标签迁移/首派锁定态；提供按 `WorkspaceId` 作用域的 `bind_untagged_terminal_phase_tag_in_workspace` / `set_terminal_phase_tag_in_workspace` 防跨工作区串台 |
| `arbiter-swarm/protocol.rs` | `IpcRequest::SpecCritic` 扩展 | `+expected_change_key, +expected_proposal_version, +expected_design_revision, +dispatch_id`（`#[serde(default)]`） | IPC 协议 | 兼容无歧义裸命令同时支持显式派发 ID 与版本令牌强校验 |
| `arbiter-swarm/terminal.rs` | `ManagedTerminal` 提交临界态与 `PasteCommitToken` | `active_paste_commit`, `paste_submitting: AtomicBool`, `marker_observed_in_grid`, `deferred_user_inputs: Mutex<Vec<(Vec<u8>, bool)>>`, `draft_dirty_needs_manual_check: AtomicBool` | 纯内存 | 精确 `is_explicit_cancel_input` 防方向键误取消；取消须先观测标记再轮询核验清草稿，否则连同 `\r` 写失败统一丢弃延迟提交并置手动锁（禁普通键/一键重发绕过） |
| `arbiter-swarm/hub.rs` | `WorkspaceSwarmState.flow_bind_gen` | `u64` | 纯内存（同步 `cfg.flow_bind_gen`） | `set_workspace_flow_config` 检测到 `spec_root`/`active_change`/`mode` 任一变化即与配置表同步递增并落盘 |
| `arbiter-swarm/hub.rs` | `WorkspaceSwarmState.spec_seq` | `u64` | 纯内存 `0` | 按工作区隔离递增，防止 B 工作区改动误杀 A 工作区 `sync_and_get_flow_tasks_if_seq` |
| `arbiter-swarm/hub.rs` | `WorkspaceSwarmState.same_task_auto_hops` | `HashMap<(String, String), u32>` | 纯内存空表 | 按 `(change_key, task_key)` 统计单任务打回自动派返工次数，不被其他并发任务完成清零 |
| `arbiter-swarm/terminal.rs` | `ManagedTerminal` 冷启动就绪态 | `spawned_at: Instant, explicit_ready: bool, cold_start_timed_out: bool` | 纯内存 | 精准跟踪终端是否已通过可验证信号就绪及 25s 冷启动超时回退 |
| `arbiter-app/state.rs` | `ChangeDispatchToken` | `{ ws_id, spec_root, change_key, change_slug, proposal_version, design_revision, bind_gen, dispatch_gen }` | 纯内存 | 后台挑刺与回流异步派发前后双端复核的完整变更级令牌 |
| `arbiter-app/state.rs` | `ArbiterApp` 变更级在途与指纹表 | `auto_replan_in_flight: HashMap<(WorkspaceId, String), u64>`、`bg_flow_in_flight: HashMap<WorkspaceId, (String, u64)>`、`last_design_docs_sha256: HashMap<(WorkspaceId, String), Option<String>>`、`last_tasks_poll_hash: HashMap<(WorkspaceId, String), String>` | 纯内存空表 | 将后台重入、修订在途、设计指纹与任务哈希全面升维至变更级 + 代次，彻底消除同工作区多变更串台 |
| `arbiter-app/state.rs` | `ArbiterApp.bg_tasks_poll_at` | `HashMap<WorkspaceId, Instant>` | 纯内存空表 | 将 2.5s `tasks.md` 哈希轮询扩展到全部活跃后台工作区 |

#### 4.2.2 五项核心机制改造
1. **接通 UI 唤醒通道**：`ArbiterApp::new` 在 `restore_saved_terminals_for` 之前建立 `async_channel::bounded::<()>(1)`，通过 `hub.set_ui_wakeup` 发送非阻塞 `try_send(())` 合并唤醒信号；`schedule_background_refresh` 同时通过 `futures::select_biased!` 等待唤醒通道与原 `16ms/80ms` 节拍，并直接巡检 `hub.take_dirty_spec_workspaces()` 与 `spec_change_seq`，窗口最小化/未重绘时仍实时驱动推进。
2. **后台工作区与全局单槽位解耦、变更级令牌与后台转前台**：
   - `SwarmHub` 封装 `mark_workspace_spec_dirty(ws_id)`（同时递增全局 `spec_change_seq`（`Release`）、工作区 `ws.spec_seq`、插入 `dirty_spec_workspaces` 并 `notify_ui()`），补全 `flow_submit_task_with_outcome`、`flow_deliver_code_review`、`flow_mark_review_undelivered`、`flow_dispatch_*`、`flow_set_external_code_review` 等全量漏增点。
   - **双端改绑代次与异步双端复核（修复 `state.rs:23453`、`finish_plan_bundle_dispatch`、`hub.rs:8113/8292/8305`）**：
     - `set_workspace_flow_config` 检测到 `spec_root`/`active_change`/`mode` 任一变化时递增 `ws.flow_bind_gen`，同时对原变更调用 `cancel_pending_code_reviews_locked`；前端通过 `hub.workspace_flow_bind_gen(ws_id)` 读取代次。
     - `dispatch_openspec_plan_bundle_core` 发起前锁定完整 `ChangeDispatchToken`；异步回调（包括无窗口句柄分支 `state.rs:23453`）进入 `finish_plan_bundle_dispatch` 前与最终派发投递前强制执行 `verify_change_dispatch_token(&token)`：校验 `cfg.mode != Scratch`、`cfg.spec_root == Some(token.spec_root)`、`active_overlay_key(&cfg) == token.change_key`、`hub.workspace_flow_bind_gen(ws_id) == token.bind_gen`，且自动回流路径额外校验 `cfg.auto_critic_replan == true`、`(critic_version(&overlay), overlay.design_revision) == (token.proposal_version, token.design_revision)`、当前 `verdict` 仍为匹配的 `Block` 且 `auto_replan_in_flight.get(&(ws_id, token.change_key)) == Some(&token.dispatch_gen)`。任一失配立即中止派发，仅清理匹配 `token.dispatch_gen` 的在途标记，绝不派发旧指令或污染新变更。
     - **后台转前台处理**：若 `silent_background == true` 回调时用户已将该工作区切为 `active_workspace_id` 且 `token` 全部通过校验，继续按无焦点抢占完成单次投递并 `cx.notify()` 同步前台视图，绝不重发第二份指令也不抢焦点。
     - `SwarmHub` 变更级锁定与挑刺持久化唯一派发绑定（阻塞项 2 / 4）：
       - `flow_dispatch_design_critic` 锁内校验 `expected_spec_root`/`expected_change_key`/`expected_key`（自动路径额外校验 `!proposal_content_drifted && !design_sync_in_progress`）；创建 `PersistedCriticDispatch` 前先读取 `prev_count = cfg.critic_dispatch_counts_by_agent.get(&critic).copied().unwrap_or(0)`，置 `require_explicit_dispatch_id = prev_count >= 1`，随即原地递增 `cfg.critic_dispatch_counts_by_agent`（**无论后续取消、发送失败、过期或消费均永不回减**）并同步递增 `cfg.next_critic_dispatch_id` 持久化至 `spec_flow.json`（从而保证**任何曾经派发过挑刺的终端**后续哪怕经历失败/取消/已消费重派也永久拒收无 `--dispatch-id` 裸命令）；构建 `PersistedCriticDispatch { dispatch_id, change_key: skey, proposal_version, design_revision, bind_gen: cfg.flow_bind_gen, agent_name: critic, state: CriticDispatchState::PendingCommit, require_explicit_dispatch_id }` 写入 `overlay.active_critic_dispatch` 并落盘 `flows/<change_key>.json`；派发正文携带完整显式命令 `arbiter-ctl spec critic pass|block "<结论>" --dispatch-id <id> --change <skey> --proposal-version <v> --design-revision <rev>`；
       - 仅在 `inject_bracketed_paste_cancellable` 阶段 3 收到 `\r` 真实 `Ok(())` 且提交前身份复核通过后，才将 `overlay.active_critic_dispatch.state` 升级为 `CriticDispatchState::Committed` 并落盘；排队在 `ws.inboxes`（`PendingCommit`）及发送取消/报错时绝不置为 `Committed`；
       - **`arbiter-ctl spec critic pass|block` 兼容与 `flow_critic_verdict` 接收端强核验**：保持位置参数兼容并支持 `--dispatch-id` / `--change` / `--proposal-version` / `--design-revision`。AI 终端上报至 `flow_critic_verdict` 时强制校验：1) `overlay.active_critic_dispatch` 存在且 `state == CriticDispatchState::Committed`（`PendingCommit` 或 `Consumed` 一律拒收）；2) `!overlay.design_sync_in_progress`、`disp.change_key == active_overlay_key(&cfg)`、`disp.bind_gen == cfg.flow_bind_gen`（彻底拦截 `A→B→A` 切回前的旧派发迟到结论）、`(disp.proposal_version, disp.design_revision) == (critic_version(overlay), overlay.design_revision)` 及 `disp.agent_name == reporter_clean`（非本轮指定报告人即拒收）；3) 显式请求必须提供匹配的 `dispatch_id` 且所传全部可选字段均与 `disp` 一致；4) 裸命令（未传 `--dispatch-id`）仅在 `!disp.require_explicit_dispatch_id`（即目标终端有史以来首次派发）时允许匹配唯一 `Committed` 派发，同一终端但凡有过历史派发（含失败/取消/已消费重派）一律拒收裸命令并提示使用 `--dispatch-id`；校验通过写入结论后原子置 `disp.state = CriticDispatchState::Consumed` 并落盘 `flows/<change_key>.json`（重启后不再有任何回退入口可重复消费；仅升级前无 `active_critic_dispatch` 的存量旧数据允许单次兼容消费并写 `Consumed` 哨兵）。UI 人工「标为通过」走独立人工接口并同步将当前未消费 `active_critic_dispatch` 标为 `Consumed`。
       - `flow_mark_auto_critic_dispatched(ws_id, expected_change_key, key)` 与 `flow_mark_auto_replan_dispatched(ws_id, expected_change_key, key, next_rounds)` **严禁按此时活跃 overlay 盲写**，锁内校验 `active_overlay_key(&cfg) == expected_change_key` 且 `(critic_version(overlay), overlay.design_revision) == key` 后才按 `expected_change_key` 写盘，失配静默跳过；后台自动链路同步提供 `flow_bump_design_revision_for_change` 与 `flow_set_design_sync_in_progress_for_change`。
   - `schedule_background_refresh` 遍历目标除 `active_workspace_id` 外，纳入 `dirty_spec_workspaces` 与存在在线/运行任务的后台工作区；活跃工作区走 `refresh_openspec_snapshot(cx)`，**非活跃工作区严格走无 UI 污染方法 `advance_background_workspace_flow(ws_id, cx)`**（绝不读写 `openspec_snapshot`、`openspec_snapshot_ws_id`、`external_proposal_drift` 等单工作区全局字段），按 `(ws_id, spec_root, change_key, bind_gen)` 锁定扫描上下文并在后台回调复核未改绑；**严格复用 `reconcile_design_docs_sha256_on_refresh` 与共享的 `aborted_plan_reconcile_guard: HashMap<(WorkspaceId, String), Option<String>>`**，完整保留先 `clear_plan_dispatch` 再对账、在途写盘早退、中止半成品定格（含 `proposal_content_drifted == true` 时定格）与跨帧抑制、旧非 `v2:` 指纹静默升级不升版（`flow_upgrade_design_docs_sha256_baseline`）守卫；后台转前台与 `refresh_openspec_snapshot` 共享守卫不重复触发。
   - 2.5s `tasks.md` 哈希巡检（按 `(ws_id, change_key)` 建键）与 `flow_approve_task`/`flow_manual_complete_task` 续派解除 `active_workspace_id` 单槽位限制（注：后台续派缺在线 `Implement` 终端时入队或静默拉起 `StageSlot::Implement` 终端而不切 Tab/抢焦点）。
3. **打通 `[x]` 拦截入 `Review` 闭环、两阶段可取消回车提交与跨消息统一熔断清理**：
   - **彻底修复 `hub.rs:6082–6105` 提前置 `review_delivered = true` 与 `terminal.rs:1707–1727` 延迟回车吞错缺陷（阻塞项 5）**：
     - 新增 `ManagedTerminal::inject_bracketed_paste_cancellable(message, on_before_submit, on_commit_result) -> Result<PasteCommitToken>`，将可取消结构化投递（全部携带 `PendingDeliveryMeta` 的 `CodeReview`/`DesignCritic` 包与 >2KB 多行包）拆分为严格三阶段契约：
       1. **阶段 1（单行落盘 + 注入前基线快照 + 串行写临界区锁定）**：全部可取消 `PendingDeliveryMeta` 结构化包先原子落盘至 `~/.arbiter/workspaces/<ws_id>/prompts/inject-<ts>-<id>.md` 并以**严格单行引导指令**写正文（确保草稿 100% 单行且无内嵌换行）；注入前读取 `alacritty_terminal` 主屏尾部可见文本记录 `pre_inject_tail_snapshot`（关联唯一单行路径标记 `inject-<ts>-<id>.md` 并初始化 `marker_observed_in_grid = false`）；获取 `write_queue_lock`、置 `paste_submitting = true`、登记 `active_paste_commit`，向 PTY 写入单行或 `\x1b[200~{line}\x1b[201~` 并 `flush()`；此阶段**不置 `review_delivered = true`，亦不置 `CriticDispatchState::Committed`**；在阶段 1~2 临界窗口内，`write_user_input_ex`（`terminal.rs:1518`）与 `paste_user_text` 若检测到 `paste_submitting == true`：**严禁用 `bytes.contains(&0x1b)` 宽泛判取消**，改为严格辅助函数 `is_explicit_cancel_input(bytes) -> bytes == b"\x1b" || bytes == b"\x03"`（确保方向键 `\x1b[A`/`\x1bOA`、功能编辑键与多字节粘贴绝不误触发取消）；仅命中显式取消输入时立即置 `cancel_flag = true` 中止后台回车，其余正常按键（与标明 `is_submit = bytes.contains(&b'\r') || bytes.contains(&b'\n')` 的用户提交）暂存至 `deferred_user_inputs: Mutex<Vec<(Vec<u8>, bool)>>`。
       2. **阶段 2（可取消延迟等待 + 强可观测清草稿证明 + Fail-Closed 手动恢复边界）**：独立线程以 20ms 切片等待 `180..=260ms`（单行 `120ms`），**每片持续采样 `alacritty_terminal` 主屏尾部，一旦出现 `inject-<ts>-<id>.md` 即置 `marker_observed_in_grid = true`**，同时检查 `cancel_flag.load(Acquire)`、`is_alive()` 及 `on_before_submit()`（对 `CodeReview(id)` 校验 `active_overlay_key == id.change_key && (!id.is_auto || (cfg.external_code_review && !ws.circuit_broken)) && task.status == Review && !is_manual && !task.review_delivered && !task.escalated && task.revision == id.expected_revision && task.review_rounds == id.expected_review_rounds` 及 `in_flight_review_deliveries` 匹配 `commit_id`——**确保手动审查 `!id.is_auto` 绝不被工作区熔断误拦**；对 `DesignCritic(disp)` 校验 `active_overlay_key == disp.change_key && cfg.flow_bind_gen == disp.bind_gen && critic_version == disp.proposal_version && design_revision == disp.design_revision && !design_sync_in_progress && active_critic_dispatch == Some(PendingCommit(disp.dispatch_id))`）。
          - **若被取消或复核失配（绝不发送 `\r`）**：若终端存活，在 `writer.lock()` 内发送草稿清理序列（默认 `\x1b\x05\x15\x0b`，支持 `CliProvider.clear_draft_seq` 覆写）并 `flush()`，随后按 25ms 步进轮询 `alacritty_terminal` 主屏尾部（总超时 `250ms`；若此前未曾观测到标记也先同步采样确认），严格校验三重条件：**`marker_observed_in_grid == true`（证明草稿确实上屏可观测，排除无回显或首帧未渲染假清零）&& 清草稿序列 `write_all+flush == Ok(())` && 主屏尾部已移除 `inject-<ts>-<id>.md` 并恢复至 `pre_inject_tail_snapshot`**。**仅当三重全部满足（`draft_clear_confirmed = true`）时**，才清 `paste_submitting = false`、按序回放 `deferred_user_inputs`、释放 `write_queue_lock` 并回调 `on_commit_result(Err(Cancelled))`；**凡 `marker_observed_in_grid == false`、清草稿写盘失败或 250ms 未确认恢复快照者，一律丢弃全部 `deferred_user_inputs`（严禁回放任何 `is_submit == true` 回车，防止把未确认清除的残留草稿当作用户指令送出）、置 `draft_dirty_needs_manual_check = true`、清 `paste_submitting = false`、释放锁并回报 `Err(CancelledDraftUnclear)`**。
          - **若复核通过执行提交 `\r`**：在 `writer.lock()` 内执行 `w.write_all(b"\r")` + `w.flush()` 捕获真实 `io::Result`。仅当返回 `Ok(())` 时方按序回放 `deferred_user_inputs`；**一旦 `write_all` 或 `flush` 返回 `Err(e)`（写入结果不确定），同样立即丢弃全部 `deferred_user_inputs`（严禁把用户提交键送入状态不明草稿）、置 `draft_dirty_needs_manual_check = true`**，清 `paste_submitting = false`、释放锁并交给阶段 3 回报 `Err(SubmitIoUncertain)`。
          - **手动锁定、全入口统一硬门禁与显式解锁契约（阻塞项 10 修复）**：
            1. **底层共享写边界硬拦截（`crates/arbiter-swarm/src/terminal.rs`）**：在全部程序化 PTY 注入共用的实际写入边界——`ManagedTerminal::inject_bracketed_paste` 与 `ManagedTerminal::inject_bracketed_paste_cancellable` 获取 `write_queue_lock` 后**第一时间**检查 `self.draft_dirty_needs_manual_check.load(Ordering::Acquire)`；若为 `true`，立即返回类型化错误 `Err(DraftDirtyManualCheckRequired)`，**绝不写入任何正文、绝不发送 `\r`**；
            2. **上层全部 Hub 投递/出队/刷新入口前置门禁与零丢消息承接（`crates/arbiter-swarm/src/hub.rs` & `swarm_view.rs`）**：
               - **看板/人工/系统即时派发 `deliver_or_enqueue_locked`（`hub.rs:1740–1753`）**：`can_inject_now` 对 `human_sender == true` 与 `false` **统一强制要求 `!term.is_draft_dirty_needs_manual_check() && !term.is_paste_submitting()`**；锁定时严禁直接注入 PTY、不递增 `auto_hop_count`，安全入队至 `ws.inboxes[clean]` 并通知 UI 警示（并发竞态命中底层 `DraftDirtyManualCheckRequired` 同样安全入队，零丢消息）；
               - **Agent IPC `IpcRequest::Send` / `Broadcast`（`hub.rs:2553, 2593–2601`）**：即时投递分支强制校验 `!term.is_draft_dirty_needs_manual_check() && !term.is_paste_submitting()`；锁定时严禁写入 PTY、不递增 `auto_hop_count`，安全入队 `ws.inboxes[clean]`、写入 `"queued"` 时间线并提示目标终端处于脏草稿待确认锁（竞态触发底层拒绝同样入队保留，零丢消息）；
               - **冷却确认按钮 `flush_pending_cooldown`（`hub.rs:1590–1638`、`swarm_view.rs:797`）**：在弹出 `ws.inboxes` 任何消息或清除 `waiting_cooldown` 前强制校验 `!term.is_draft_dirty_needs_manual_check()`；锁定时立即返回 `Err` 提示需先显式解锁，**严禁先弹出队列消息、严禁写 PTY 或发 `\r`**；解锁后复用 `try_dispatch_queued_message_locked` 防止盲弹丢消息；
               - **调度器出队 `start_scheduler_loop` 与顶部一键重发 `force_deliver_next_queued`（`try_dispatch_queued_message_locked`）**：弹出队首前统一强制校验 `!term.is_draft_dirty_needs_manual_check()`（即使 `allow_unready_override == true` 亦严禁绕过或清锁）。
            3. **显式解锁与人工清理保留**：保留 `write_user_input_ex` / `paste_user_text` 正常写入供人工检查并清理草稿，但**任何普通按键（字符、方向键、空格、退格、粘贴等）均不得自动解除 `draft_dirty_needs_manual_check`**；仅允许用户在终端顶部警示条显式点击「已人工确认草稿干净 · 解除锁定」（调用 `SwarmHub::clear_terminal_draft_dirty_lock(ws_id, agent_name)`）或关闭/重启终端解锁。
       3. **阶段 3（真实提交结果唯一回写 `on_commit_result`）**：仅当 `b"\r"` 实际 `write_all + flush` 返回 `Ok(())` 且锁内二次复核边界仍匹配时，才置 `task.reviewer = Some(agent)`、`task.review_delivered = true`、写 `"delivered"`（或将 `overlay.active_critic_dispatch.state` 升级为 `Committed` 并落盘）；若中途取消、切变更/熔断失配或 `\r` 写入报错 `Err(e)`（含 `Err(CancelledDraftUnclear)` / `Err(SubmitIoUncertain)`），**绝不置 `review_delivered = true` 或 `Committed`**、绝不写 `"delivered"`，立即清除 `in_flight_review_deliveries` 并按 `(id.change_key, id.task_key, expected_revision, expected_review_rounds)` 条件回滚 `reviewer = None`、`review_delivered = false` + `review_pending_undelivered`（并在 UI 警示条高亮待人工确认清草稿状态）。
     - `deliver_or_enqueue_locked` 区分 `Ok(DeliveryDisposition::Submitting(token))` 与 `Ok(DeliveryDisposition::QueuedInInbox)`；同步直发与出队发送（含人工点击重发）在 `\r` 成功返回 `Ok(())` 前**始终保持 `review_delivered = false` 与 `PendingCommit`**，由阶段 3 `on_commit_result(Ok(()))` 唯一转正。
   - **入口与第一层队列变更键校验**：
     - `flow_deliver_code_review`（接收 `is_auto: bool`、`expected_change_key: &str`、`expected_revision: Option<u32>`、`expected_review_rounds: Option<u32>`）与 `flow_mark_review_undelivered`（接收 `expected_change_key: &str`、`expected_revision: Option<u32>`、`expected_review_rounds: Option<u32>`）**锁内直接按 `expected_change_key` 定位 overlay，严禁重读 `active_overlay_key(&cfg)`**。
     - `flow_deliver_code_review` 入口校验：若 `is_auto && !cfg.external_code_review` 静默返回 `Ok(false)`（手动路径不受开关关闭阻断）；定位 `expected_change_key` 下任务，校验 `status == Review && !is_manual && !review_delivered && !escalated` 且 `revision`/`review_rounds` 匹配且不与 `in_flight_review_deliveries` 重复，失配返回 `Ok(false)`；`is_compliant_code_review_terminal` 按 `expected_change_key` 校验在线审查终端。
     - `flow_mark_review_undelivered` 入口校验：仅定位 `expected_change_key` 下任务，校验 `status == Review && !review_delivered && !is_manual` 且 `revision`/`review_rounds` 匹配后才写入 `review_pending_undelivered`（因 `\r` 真正提交前 `review_delivered` 恒为 `false`，所有取消回滚均畅通，而 `\r` 已成功提交后的迟到取消不会误回滚）。
     - `process_pending_code_reviews`（`state.rs:16424`）拉起终端前先调用 `hub.validate_pending_code_review(&req)`：若开关已关或任务已离场/升版直接丢弃；若当前工作区活跃变更已切走（`active_overlay_key(&cfg) != req.change_key`），**绝不拉起新终端**，直接按 `req.change_key` 与期望修订调用 `flow_mark_review_undelivered` 记未投递（「工作区已切换至其他变更，待切回后手动派发」）。
   - **彻底修复 `hub.rs:460–505` 出队复核、两阶段注入与跨消息触发熔断卡死缺陷（阻塞项 5）**：
     - `start_scheduler_loop` 出队携带 `PendingDeliveryMeta::CodeReview(id)` 消息前强制执行边界复核：
       - **自动路径（`id.is_auto == true`）**：必须 `cfg.external_code_review == true`、`active_overlay_key(&cfg) == id.change_key`、终端仍匹配 `code_review:<change_key>` 且不与 `task.assignee` 冲突；
       - **手动路径（`id.is_auto == false`）**：不受 `cfg.external_code_review == false` 阻断，仍必须 `active_overlay_key(&cfg) == id.change_key`、终端仍匹配 `code_review:<change_key>` 且不与 `task.assignee` 冲突；
       - **共同任务态复核**：定位 `overlay(id.change_key)` 校验 `task.status == Review && !is_manual && !task.escalated && !task.review_delivered && task.revision == id.expected_revision && task.review_rounds == id.expected_review_rounds`（对 `PendingDeliveryMeta::DesignCritic(disp)` 同步复核变更键、`bind_gen` 与版本，失配直接丢弃不注入）。
       - 若复核失配：直接丢弃该 `PendingMessage`（绝不注入 PTY），清理匹配 `in_flight_review_deliveries`；若属切变更或自动路径关互审导致取消且任务仍在 `Review && !review_delivered`，条件回滚写 `review_pending_undelivered`。
       - 若出队时 `msg.is_auto_hop` 触发 `MAX_AUTO_HOPS` 熔断：**严禁 `push_front` 留脏收件箱**，立即调用 `trigger_circuit_break_locked` 统一清理全工作区三层自动审查包并条件回滚。
       - 复核通过后调用 `term.inject_bracketed_paste_cancellable`，将 `in_flight_review_deliveries` 切换为 `Submitting { commit_id, cancel_flag }` 并由阶段 3 真实结果唯一决定写 `"delivered"`/`review_delivered = true` 或条件回滚。
   - **统一三层取消与跨消息熔断清扫（`cancel_pending_code_reviews_locked` & `trigger_circuit_break_locked`）**：
     - 封装 `trigger_circuit_break_locked(arbiter_home, ws_id, ws, reason)`，由**所有**将 `ws.circuit_broken` 置 `true` 的入口统一调用（`start_scheduler_loop` 任意自动消息超限、`deliver_or_enqueue_locked`、`flow_submit_task_with_outcome`、`flow_reject_task`、`flow_deliver_code_review`、`same_task_auto_hops` 兜底）；若工作区已熔断且另一消息触发了熔断，即使自动审查包位于其他终端 `ws.inboxes` 或处于延迟 `\r` 提交窗口，也立即统一清理全部自动审查包（`id.is_auto == true`，保留手动 `id.is_auto == false` 与人工/系统非自动消息），置位延迟提交中自动包的 `cancel_flag`、移除 `in_flight_review_deliveries` 并条件回滚为 `review_pending_undelivered`；`start_scheduler_loop` 在 `ws.circuit_broken == true` 巡检时同步兜底清扫残余自动审查包，彻底消除既有包永久卡在在途的问题。
     - `cancel_pending_code_reviews_locked` 同时覆盖第一层 `pending_code_reviews`、第二层全部终端 `ws.inboxes[*]` 与第三层延迟 `\r` `Submitting.cancel_flag`（包括 `DesignCritic` 延迟提交），覆盖 6 类场景：(1) `flow_set_external_code_review(ws_id, false)` 取消第一层全部及第二/三层 `id.is_auto == true`（保留手动 `id.is_auto == false`）；(2) 切换/改绑变更取消三层全部 `id.change_key != new_skey`（含自动与手动审查及旧变更 `DesignCritic` 排队/延迟包）；(3) 25s 冷启动超时取消该终端全部 `CodeReview(id)` 与自动消息；(4) 终端关闭/退出取消该终端全部 `CodeReview(id)` 与延迟提交；(5) 任务离场/升版/改派取消对应 `(change_key, task_key)` 旧消息与延迟提交；(6) `CancelScope::CircuitBroken` 取消三层全部 `id.is_auto == true` 并条件回滚。
   - 在 `sync_and_get_flow_tasks_inner` 与 `flow_sync_design_from_disk` 中，当 `cfg.external_code_review == true` 且 `outcome.newly_intercepted` 非空时，立即调用共享辅助函数 `enqueue_or_deliver_intercepted_reviews_locked`（排除 `[人工验收]`、人类认领与已在 `in_flight_review_deliveries` 排队/提交中任务），有合规在线审查终端走 `deliver_or_enqueue_locked` 携带 `CodeReviewDeliveryIdentity`，无在线终端走按 `(workspace_id, change_key, task_key)` 去重的 `push_pending_code_review`（含 `expected_revision` 与 `expected_review_rounds`），熔断阻断不入队并记录 `review_pending_undelivered`。
4. **三级熔断优先级与保护自动修订不误清熔断**：
   - 新增 `SwarmHub::dispatch_system_message` 供 `finish_plan_bundle_dispatch(silent_background=true)` 后台自动回流修订调用，**不再调用会清零 `auto_hop_count`/`circuit_broken` 的 `dispatch_human_message`**。
   - **三级熔断与 `max_auto_review_rounds` 精确优先级**：

| 优先级 | 控制维度 | 触发条件与阈值 | 执行动作与清零时机 |
| :--- | :--- | :--- | :--- |
| 1（最高） | 单任务升级人工裁决 | `flow_reject_task` 中 `!is_human && task.review_rounds > cfg.max_auto_review_rounds.max(1)`（默认 `2`） | 保持 `Review` 态并置 `escalated = true`，不派返工、不熔断工作区 |
| 2 | 工作区连续无进展跳数 | `ws.auto_hop_count >= MAX_AUTO_HOPS`（`6`，每次自动 `submit`/`reject`/`send` +1） | 触发工作区 `circuit_broken = true`；**人工发消息，或任意任务经 `approve`/`manual_complete` 置 `Done` 且 `!ws.circuit_broken` 时清零 `ws.auto_hop_count = 0`**，避免多任务串联误熔断 |
| 3 | 同任务跨并发打回兜底 | `ws.same_task_auto_hops[(change_key, task_key)] >= MAX_SAME_TASK_REJECT_HOPS`（`4`，仅在自动打回派返工时 +1） | **不被其他并发任务完成清零**；当用户调高 `max_auto_review_rounds >= 4` 且并发任务清零全局跳数时，第 4 次自动打回经 `trigger_circuit_break_locked` 精确熔断并统一清理三层自动审查包，时间线记 `review_pending_undelivered`；仅人工发消息或该任务自身完成/重开时清除 |

5. **按 Provider 的慢启动就绪判定、冷启动超时退出与安全多行注入**：
   - **分 Provider 就绪判定（`crates/arbiter-swarm/src/terminal.rs`）**：

| Provider 分类 | 典型 CLI | 就绪判定信号（`Starting -> Idle`） | 严禁行为 |
| :--- | :--- | :--- | :--- |
| `shell` | `zsh` / `bash` / `pwsh` | 不参与自动审查/修订派发 | 禁止把未就绪 AI CLI 的包投递到 shell |
| 现代 TUI AI CLI（默认 `expects_bracketed_paste = true`） | `claude`、`agy`、`codex`、`gemini`、`cursor-agent`、`opencode`、`grok` 等 | 显式 Hook（`SessionStart`/`Idle`）或观测到 `TermMode::BRACKETED_PASTE` 开启且输出静默 `>= 1200ms` | **严禁仅凭盲目计时器强行转 `Idle`** |
| 非 Bracketed Paste 行编辑 REPL CLI | 显式声明 `expects_bracketed_paste = false` 且配 `ready_patterns` 的 Provider | 屏幕尾部匹配 `ready_patterns` 且静默 `>= 3500ms` | 未配 `ready_patterns` 且未开 Bracketed Paste 时不允许猜测就绪 |

   - **25s 冷启动超时与分级队列保护（修订 3A 补强）**：
     - **严守 `Starting` 态与脏草稿锁边界（`crates/arbiter-swarm/src/terminal.rs:1097-1108`、`hub.rs:1590/1740/2593`）**：PTY 读线程在 `guard.state == AgentState::Starting` 期间对**全部 AI CLI（含无 Stop-Hook 的 `codex`/`gemini`/`opencode`/`grok`）**一律严禁因 `visible_change` 改写为 `Busy`；`deliver_or_enqueue_locked` 中 `human_sender` 路径对 `state == Starting || is_in_stop_idle_grace()` 终端同样必须入队等待确认就绪，杜绝 50ms 横幅刚出就抢跑被吃；且 `deliver_or_enqueue_locked`、`IpcRequest::Send`/`Broadcast`、`flush_pending_cooldown`、`start_scheduler_loop` 与 `force_deliver_next_queued` 全部程序化投递入口在 `term.is_draft_dirty_needs_manual_check()` 为 `true` 时一律前置拦截（前两者安全入队，后三者不弹出队列返回待确认；底层 `inject_bracketed_paste*` 兜底返回 `Err(DraftDirtyManualCheckRequired)` 零漏放、零丢消息）。
     - **出队失败回滚、统一 `force_deliver_next_queued`（`hub.rs:1641–1695`）与 `flush_pending_cooldown`**：
       - 抽取共享核心 `try_dispatch_queued_message_locked(..., allow_unready_override: bool)` 供 `start_scheduler_loop`（`allow_unready_override = false`）与 B 终端顶部「一键立即发送」`force_deliver_next_queued`（`allow_unready_override = true`）共同调用，同时 `flush_pending_cooldown`（`hub.rs:1590–1638`）前置校验 `!term.is_draft_dirty_needs_manual_check()` 后亦共用 `try_dispatch_queued_message_locked` 出队避免提前写 `"delivered"` 或报错丢消息；
       - **共用就绪门禁与脏草稿手动锁**：默认要求 `term.is_alive() && term.state() == AgentState::Idle && !term.is_in_stop_idle_grace() && !term.is_paste_submitting() && !term.is_draft_dirty_needs_manual_check()`；当 `allow_unready_override == true`（顶部「一键立即发送」`force_deliver_next_queued`）时**仍强制校验 `term.is_alive() && !term.is_paste_submitting() && !term.is_draft_dirty_needs_manual_check() && term.state() != AgentState::WaitingApproval`**，仅允许单条跳过 `Starting` 冷启动等待（绝不放行 `WaitingApproval`/`Exited`、`paste_submitting` 或未人工显式解锁的 `draft_dirty_needs_manual_check`，亦绝不借一键重发自动清锁）；
       - **共用身份校验与三阶段 `\r` 回写**：消除 `hub.rs:488/1666–1691` 正文注入即记 `"delivered"` 的旧路径；所有携带 `PendingDeliveryMeta` 的出队消息（含手动重发）先复核身份并走 `inject_bracketed_paste_cancellable`，失效包直接丢弃并条件回滚，绝不借人工重发把过期审查/挑刺注入 PTY；仅阶段 3 `\r` `Ok(())` 才写 `"delivered"` 及状态转正；
       - **普通包与审查/挑刺包失败边界明确分化**：**普通派发包（`delivery_meta == None`）**阶段 1 或阶段 3 报错时 `push_front` 回滚至 `ws.inboxes[target]`、递增 `retry_count` 与 `next_retry_at` 退避（达上限 `MAX_INJECT_RETRIES = 3` 暂停自动出队，保留队首供顶部条人工触发或丢弃），绝不伪造 `"delivered"`；**审查/挑刺包（`delivery_meta == Some(...)`）**在复核失配、取消或 `\r` 报错时绝不回塞脏包，立即清理在途记录并条件回滚（`CodeReview` 记 `review_pending_undelivered`，`DesignCritic` 维持 `PendingCommit` 不转 `Committed`）。
     - **超时/熔断分级队列清理与 B 终端顶部「待投递」操作条（`swarm_view.rs` & `state.rs`）**：在 `Hub` 300ms 巡检中，若终端处于 `AgentState::Starting` 且 `spawned_at.elapsed() >= 25s` 仍未就绪，置 `cold_start_timed_out = true` 退出自动出队投递：
       - 对于 `PendingDeliveryMeta::CodeReview(id)` 自动审查包，调用 `cancel_pending_code_reviews_locked` 清理并条件回滚任务态为 `review_pending_undelivered`；
       - 对于普通派发消息（人类/看板/规划/挑刺/回流/手动审查/Agent `send`），**绝不清空队列**，继续保留在 `ws.inboxes[target]` 中，并在 B 终端顶部展示持久的「有 N 条待投递消息（冷启动超时/已熔断） · 一键立即发送」操作条（复用 `force_deliver_next_queued` 逃生阀，另配「丢弃队列」主动清空入口）；自动跳数派发拉起新 B 终端前先预检工作区熔断态，避免熔断态空拉会话。
   - **串行写队列、动态延迟提交与 >2KB 多行落盘指针（`inject_bracketed_paste`）**：
     - 超过 `2048` 字节（> 2KB）的多行派发包（无论是否开启 Bracketed Paste）以及未开启 Bracketed Paste 且确认就绪（`explicit_ready == true`）时的多行消息，**统一**原子落盘至 `~/.arbiter/workspaces/<ws_id>/prompts/inject-<ts>-<id>.md`，并改发严格单行引导指令（无 `\r`/`\n`）；
     - `is_bracketed_paste_enabled() == true` 且 ≤2KB：获取每终端串行写锁，包裹 `\x1b[200~...\x1b[201~` 并按字节长度动态计算提交延迟 `200..=500ms` 后写 `\r`；
     - `is_bracketed_paste_enabled() == false` 且单行且已确认就绪：获取串行写锁，发送单行纯文本后延迟 `120..=200ms` 写 `\r`。
   - `TerminalView::prepaint` 首次切入原后台静默终端时，仅当窗口尺寸与初始 `120x36` 不同且距上次注入 `> 300ms` 才触发 `resize`/`SIGWINCH`。

---

### 4.3 全应用三层 UI 小字与冗余文案减噪（3A）

1. **既有 Spec 红线保留清单（严禁破坏）**：
   - 侧边栏活跃行常驻 `@agent_name` 及 Tooltip 首行 `标题 (@agent_name · Provider · 模型)`；
   - 顶栏 5 主 Tab（`需求 | 方案 | 开发 | BUG | 交付`）与「交付 · 可归档」状态胶囊及 Tooltip；
   - 任务详情单行活跃派发条、终端空闲提示条（`@<agent> 已空闲，任务仍在进行中`）及被单测锁死的离线 `Doing` 恢复横幅原文；
   - 破坏性操作二次确认、目标工作区强绑定上下文提示、`[人工验收]` `Doing` 态操作集。
2. **三层减噪改造映射**：
   - **P0（看板核心区）**：
     - `board/design_view.rs`：删除 `L1250-1278` 9 分支长导游卡（状态由顶栏 `status_pill` 与左栏短标统一承担）；将 `L1444-1460` 5 分支自动回流提示压至 ≤16 字短句；清理 `L1415-1418` `proposal_version=`/`design_revision=` 蛇形内部字段与 `Pass（通过）`/`Block（阻塞）` 双语括号；删除 Switch 旁冗余 `"自动挂载"`/`"手动确认"`。
     - `board/deliver_drawer.rs`：无异常风险时隐藏 `render_consistency_radar` 卡片（`L566-644`）；删除干净仓 `L1820` `"工作树干净，无待提交或待推送变更"` 冗余行；收口未绑定变更 3 处重复提示；压缩归档 4 步卡说明文至单句核心语义并彻底删除 `(SpecHub)` 内部术语。
     - `board/req_view.rs`：删除副栏/列表/详情头/卡片内协同模式 3~4 重重复，仅保留副栏或详情头单点展示；将 `L110`/`L116` 过期文案「右侧交付抽屉」修正为「交付页」。
     - 全仓 32 处 `empty_state_view`：紧邻明确行动按钮的 8 处与 3 处加载态传入空字符串 `""` 隐藏副标题，其余 21 处全部压至 ≤12 字（如 `选择工作区后查看`、`暂无记录`）。
   - **P1（辅助条与胶囊墙）**：
     - `board/tasks_view.rs`：时间轴顶栏 3 枚版本胶囊（`L1292-1310`）收纳为单一紧凑版本摘要标签（详细修订号悬停 Tooltip 展示）；去掉 `L944-950` `"不计入自动开发完成率"`；去掉 `L1650` 未投递横幅后半段导游词；合并验收方式显示并去掉 `L1081` `@user（人工验收）` 括号。
     - `board/bugs_view.rs`：删除 AI 归因卡内重复的 `L1584-1606`「定位依据：」行，去掉详情头 `L1297-1305`「提报人：」「创建时间：」前缀，压缩 `L1612` 未归因长导游句。
     - `main.rs`：删除 Spotlight「文件与符号」/「全文搜索与替换」底部 30px 快捷键教学栏（`L1432-1519`）；顶栏搜索按钮移除 `L515-520` `"搜索"` 二字，保留图标 + `⌘P`。
     - `workspace_rail.rs`：去掉顶栏 `L162-171` 项目计数灰块；将 `L697`/`L710` `11px`/`10px` 字号统一收敛为 `.text_xs()`；精简 `L1299-1301` 为 `"收起"` 与 `format!("展开全部 (+{})", ...)`；无项目空态引导卡片（`L578-615`）移除次按钮 `empty-input-dir`（`手动输入路径...`），仅保留主按钮 `empty-pick-dir` 并将文案改为 **`导入项目`**；顶栏 `rail-add-proj`（`L178-188`）点击改为 `this.close_all_modals(); this.browse_root_project(cx);`。
     - `board/mod.rs`：去掉 `L1086-1095` Switch 旁 `"开启"`/`"关闭"`；去掉 `L1478-1483` 预检芯片重复 `"proposal 正文提及"`；移除与 `Plus` 图标重复的 `+ ` 前缀。
   - **P2（设置与管理弹窗）**：
     - `modals.rs`：删除 `L4764` `~/.arbiter/tmp-merge-worktrees/` 路径泄露、修正 `L10509` 过期「② 方案」为「方案」页、移除 `L1602` `model_flag` 与 `L812` `change_id` 内部字段名泄露；删减各弹窗顶栏解释性副标题，将字段括号注释下沉至 `InputState` placeholder 或 Tooltip；彻底删除 `render_add_project_modal`（`modals.rs:523-606`）、模块注释 `L97` 及分发判空（`L125`/`L197-198`）；同步移除 `state.rs` 的 `show_add_project`（`L2458, L3952, L5644, L5874, L9245`）、`add_project_input`（`L2459, L3114-3115, L3430-3436, L3953`）、`box_sizes.insert("add-project", ...)`（`L3412`）与 `add_root_project_from_input`（`L5573-5585`），保留 `browse_root_project`、`import_root_project_path` 与仍有 3 处引用的 `normalize_user_path`；改造 `state.rs:5628-5650` `browse_root_project`（消除 `let Ok(Ok(Some(paths))) = rx.await else { return; }` 静默吞错）为显式 `match rx.await` 4 分支处理：`Ok(Ok(Some(paths)))` 非空时调用 `import_root_project_path(chosen, cx)` 并 `cx.notify()`、`Ok(Ok(None))` 或空路径静默返回（零导入副作用且不报错误）、`Ok(Err(err))` 与 `Err(recv_err)` 严禁静默吞错且不假设 `PATH` 中存在裸命令 `arbiter`（`scripts/package-app.sh:86-95` macOS 安装在 `.app/Contents/MacOS/arbiter`，Windows 在 `%LOCALAPPDATA%` 均未注册 `PATH`）——在 `state.rs` 新增 `format_project_import_recovery_command(exe: Option<&Path>) -> String` 基于 `std::env::current_exe()` 生成真实可复制恢复命令（Unix POSIX 单引号转义 `'`→`'\''` 生成 `'<escaped_exe>' '<项目目录路径>'`；Windows 先剥离 `\\?\UNC\`/`\\?\` 前缀并按 PowerShell 双引号转义 `` ` ``/`"`/`$` 生成 `& "<escaped_exe>" "<项目目录路径>"` 且附注 CMD 去掉开头 `& `，仅 `current_exe()` 失败时回退裸命令名），并在 `state.rs` 新增 `pub status_banner_copy_cmd: Option<String>` 与 `set_persistent_notice_with_copy`（不启动 5 秒自动消失定时器，普通 `set_notice`/`clear_notice` 同步清空）配合 `main.rs:1575-1635` `arbiter-floating-toast` 渲染等宽命令块与「复制命令」按钮（`cx.write_to_clipboard`），通知明确保留 `{err:#}`/`{recv_err}` 原始原因并**指引用户先正常退出当前 Arbiter 实例再在终端执行复制的命令**（防止双进程并发读写时旧进程内存覆写 `projects.json`，`store.rs:214-222`）；同时加固 `state.rs:2974-2978` `ArbiterApp::new(initial_project, ...)` 保留 `register_or_refresh_project(&dir)` 结果，成功时优先将 `active_project_id` 设为新导入项目（而非盲取 `projects.first()`），失败时在启动后经通知栏显式暴露原始错误；移除 `main.rs:923/1069/1144` `show_add_project` 模态拦截并将 `AddRootProject`（`main.rs:2351-2358`）改为 `state.close_all_modals(); state.browse_root_project(cx);`。
     - `lsp_ui.rs`：移除 `L3818` `env_probe.json`、`L1759/L4495` `~/.arbiter/lsp_servers.toml`、`L2199/L2479/L2497` `java.configuration.runtimes`/`-javaagent`/`autobuild` 等内部配置键泄露（保留 Spec 要求的托管根目录展示与卸载确认真实路径），压缩引导长句与括号注释。

---

### 4.4 提交记录中文化、阶段交付真实 Diff AI 生成与会话标题中文化（4A1 + 4A2 + 4B1）

#### 4.4.1 自动提交记录中文化与 `commit_template` 激活（4A1）
1. **统一自动提交文案规范**：严格采用「英文 Conventional 类型前缀 + 中文范围与中文描述」：
   - `crates/arbiter-plugin/src/openspec.rs`：`L4351`、`L4381` 归档前 `git merge --no-edit` 显式传入 `-m "chore(规范): 同步远端分支 ..."` / `-m "chore(规范): 合并主分支 ..."`；`L4992-4998` 归档提交改为 `chore(规范): 归档 {change_key}` 及中文 body（`来源分支` / `归档分支` / `知识沉淀`）；`L5041` MR 标题同步改为 `chore(规范): 归档 {change_key}`。
   - `crates/arbiter-git/src/lib.rs`：保留既有 `pull` 策略，彻底修复无明确整合策略分叉时擅自改成合并提交、以及漏算 `pull.autoStash` / `merge.ff` / `pull.ff` 优先级的问题。针对 `pull_repo`（`L631`）与 `merge_into_current_branch`（`L801`）的有 upstream 路径统一封装 `pull_upstream_with_zh_merge_msg(repo_dir, cur)`，精确遵循 `git-pull(1)` / `git-config(1)` 优先级：
     1. 解析 `rebase` 有效值（`branch.<cur>.rebase` 覆盖 `pull.rebase`）：若为真值（非 `false`/`no`/`0`/`off`），**原样执行 `git pull --no-edit`**；
     2. 解析 `pull.squash`：若为真值，**原样执行 `git pull --no-edit`**；
     3. 解析 `ff` 有效值（`pull.ff` 严格覆盖 `merge.ff`）：若最终为 `only`，**原样执行 `git pull --no-edit`**；
     4. **保护现代 Git 默认分叉报错决策**：仅当 `branch.<cur>.rebase` 或 `pull.rebase` 显式设为 `false`/`no`/`0`/`off`，**或者** `pull.ff` 显式设为 `true` 或 `false`（非 `only`）时，才认定配置原本允许产生合并提交；**若 `branch.<cur>.rebase`、`pull.rebase` 与 `pull.ff` 均未配置，直接原样执行 `git pull --no-edit`**（线性可快进时自动快进，真实分叉时完整保留现代 Git 报错 `Need to specify how to reconcile divergent branches`，绝不擅自改写为合并提交）；
     5. 仅在满足上述显式允许合并提交条件且有效 `ff != only` 时，先校验 `git config --get-all branch.<cur>.merge` 与 `git config --get-all branch.<cur>.remote` 均**恰好返回 1 项**且可唯一解析上游展示名（**多 `branch.<cur>.merge` 等非单一上游直接原样执行 `git pull --no-edit`**）。单一上游场景下统一执行无参 `git fetch` 后，读取 `<git_dir>/FETCH_HEAD` 并过滤排除 `\tnot-for-merge\t` 行，提取本轮 fetch 实际确认的待整合目标：
        - **若恰好解析出 1 个合法 OID `fetched_oid`**：按 `pull.autoStash` 严格覆盖 `merge.autoStash` 解析 `auto_stash: Option<bool>`，`merge-base --is-ancestor <fetched_oid> HEAD` 已最新直接返回，`merge-base --is-ancestor HEAD <fetched_oid>` 且有效 `ff != false` 执行 `git merge --ff-only [--autostash | --no-autostash] <fetched_oid>`，其余真实分叉或有效 `ff == false` 执行 `git merge --no-edit [--no-ff] [--autostash | --no-autostash] -m "chore(合并): 拉取并合并 {upstream} 至 {cur}" <fetched_oid>`；
        - **若非 `not-for-merge` 条目数为 `0`（如远端已删上游分支且未开启 `fetch.prune`，本地残留过期 `@{u}`）、`> 1` 或 `FETCH_HEAD` 缺失**：**严禁回退复用可能过期的 `@{u}` 判定已最新或合并旧提交**，立即回退执行原生 `git pull --no-edit` 完整保留原生报错（如 `Your configuration specifies to merge with the ref '...' from the remote, but no such ref was fetched.`）；
     6. 无 upstream 回退合并路径 `L680`/`L835`/`L892` 的 `git merge --no-edit` 同步补齐中文 `-m`。
   - `crates/arbiter-git/src/merge.rs`：`start_pull_into_current`（`L719`）、`start_push_to_target_in`（`L879`，显式传入 `{cur_branch}` 与 `{bare_target}`，彻底消除 `Merge commit '<oid>' into HEAD`）、`finalize_merge_session`（`L1275` 按 `session.direction` 传入 `-m "chore(合并): 解决冲突并合并 ..."`）。
2. **`commit_template` 全链路生效**：
   - 在 `crates/arbiter-app/src/state.rs` 新增 `render_commit_template(template: Option<&str>, ctx: &CommitTemplateContext) -> Option<String>`，统一支持 `{slug}`、`{change_id}`、`{repo}`、`{title}` 占位符，缺失 `change_id` 时智能折叠多余 `#` 与空格。
   - 修改 `default_deliver_commit_msg` 与 `build_incremental_commit_msg` 读取当前 `RootProject.commit_template`（优先替换首行并保留增量明细正文）；清理 `build_incremental_commit_msg` 中 `"workspace"` 与 `refs` 英文残留；`board/deliver_drawer.rs` 按钮改为走统一入口（配合 4A2）；`modals.rs:3462-3473` 与 `state.rs:2617` 统一 placeholder 与中文预览。
3. **协作提示词约束与运行态结构体兼容性**：
   - `WorkspacePromptContext`（`crates/arbiter-plugin/src/provider.rs:137-155`）仅派生 `#[derive(Debug, Clone, Default)]`（**非 Serde 类型，严禁添加 `#[serde(default)]`**），直接新增运行态字段 `pub commit_template: Option<String>`，依托 `Default` 兼容 `..Default::default()` 构造；
   - 核对全仓全部 8 处构造点：`arbiter-swarm/src/hub.rs:906, 2162, 2299`（显式读取并传入 `RootProject.commit_template`）、`hub.rs:12740`（`Default::default()`）、`arbiter-app/src/self_check.rs:282`（`..Default::default()`）、`provider.rs:2796, 2853, 3009`（`Default::default()`）；
   - `build_collab_prompt` 与 `hub.rs` `build_first_message_hint` 新增 `[Git 提交规范]`，要求终端 Agent 执行 `git commit` 时使用英文 Conventional 前缀 + 中文范围与描述（配置模板时优先遵循）。

#### 4.4.2 阶段交付与 Diff 页按需 AI 提交说明生成（4A2）
1. **统一实际部分提交与采集的字面路径、整条链路只读边界、过滤器边界与 `--no-abbrev` 完整指纹（`crates/arbiter-git/src/lib.rs`）**：
   - 新增结构体与函数：
     ```rust
     pub struct SelectedDiffForAi {
         pub files: Vec<String>,
         pub stat_summary: String,
         pub diff_excerpt: String,
         pub fingerprint: String,
         pub truncated: bool,
     }
     pub fn collect_selected_files_diff_for_ai(
         repo_dir: &Path,
         selected_files: &[String],
         max_bytes: usize, // 默认 12 * 1024
     ) -> anyhow::Result<SelectedDiffForAi>
     ```
   - **统一 `--literal-pathspecs` 与共享临时索引装配（修复 `arbiter-git/src/lib.rs:1240–1282`）**：
     - `commit_selected_paths_isolated` 的临时索引 `git add -A` 改为 `git -c core.quotepath=false --literal-pathspecs add -A -- <expanded_paths>`；
     - 提交成功后的真实索引复位（主调用 `L1270` 与逐路径回退 `L1281`）同步改为 `git -c core.quotepath=false --literal-pathspecs reset HEAD -- <expanded_paths>`；
     - 抽取共享临时索引装配辅助 `populate_selected_temp_index(repo_dir, expanded_paths, idx_path, env_overrides, force_readonly)` 供实际部分提交与 AI Diff 采集共同调用，彻底保证重命名两端展开、特殊字符字面路径（如 `*`/`?`/`[`/`:`）与索引语义完全等价；且在调用 `git --literal-pathspecs add -A` 前预先获取 `base_tree_paths`（`has_head` 时由临时索引 `read-tree HEAD` + `ls-files -z` 读取，`!has_head` 时为空集合）并逐项用 `std::fs::symlink_metadata(repo_dir.join(p)).is_ok()`（不用 `.exists()` 以保留悬空符号链接）过滤：**仅将满足 `in_base_tree || on_disk` 的路径传入 `effective_add_paths`**，将既不在基线树又不在磁盘的已暂存后删除路径（如无 HEAD 首提交的 `AD` 状态或首提交前暂存后直接删除路径）归入 `noop_vanished_paths` 不再送入 `add -A`；**若过滤后 `effective_add_paths.is_empty()`（如仅勾选无 HEAD 的 `AD` 路径），必须在调用 `git --literal-pathspecs add -A --` 前直接早退跳过 `add` 并返回空有效选集结果（严禁以空路径列表调用裸 `git add -A --` 扩大范围遍历整棵工作树）**——上层 `commit_selected_paths_isolated` 因临时索引与基线树无差异沿用「无可提交变更」退出，`collect_selected_files_diff_for_ai` 返回空 Diff 沿用本地规则初稿（绝不纳入未勾选修改或触发选集外过滤器）；实际部分提交收尾仍对完整 `expanded_paths` 执行 `git reset HEAD`（确保无 HEAD 仓或 `AD` 路径也同步退暂存）。
   - **整条采集链路的严格只读隔离前移（从第一条采集命令起屏蔽 FSMonitor 与选集外过滤器）**：
     - 抽取统一封装 `run_git_readonly_isolated(repo_dir, args, extra_env)`，**从第一条 git 命令起**（涵盖 `rev-parse`、选集展开、`check-attr`、`config`、`hash-object`、`read-tree`、`add`、`diff`）全部强制注入 `GIT_OPTIONAL_LOCKS=0` 与 `--no-optional-locks -c core.fsmonitor=false -c core.untrackedCache=false -c core.hooksPath=/dev/null -c diff.external= -c core.quotepath=false`，彻底阻断 `core.fsmonitor` Hook 及 optional index lock 刷新 `.git/index`；
     - **彻底取消选集展开中的 `git status`**：`expand_partial_commit_paths_readonly(repo_dir, paths)` 不再调用 `git status`（防止扫描选集外 stat-dirty 工作区文件在 `check-attr` 之前触发 `filter.<name>.clean`/`process`），改由 `run_git_readonly_isolated` 对 `base_tree` 执行纯索引/树比较 `diff --cached --raw -M -z --no-ext-diff --no-textconv <base_tree>`（零工作区文件读取、零外部过滤器执行）展开重命名双端为 `expanded_paths`；
     - **临时目录全量迁出 `.git/`**：`collect_selected_files_diff_for_ai` 不复用在 `.git/` 下建文件的 `TempIndexGuard`，改在 `std::env::temp_dir().join(format!("arbiter-ai-diff-{}", Uuid::new_v4()))` 下创建独立临时目录（RAII Drop 清理），隔离设置 `GIT_INDEX_FILE = <tmp>/index`、`GIT_OBJECT_DIRECTORY = <tmp>/objects` 与 `GIT_ALTERNATE_OBJECT_DIRECTORIES = <git_common_dir>/objects`（经 `git rev-parse --git-common-dir` 解析并拼接仓库既有 `alternates`），保证对 `.git/index`、`.git/objects/` 及 `.git/` 根目录零写入、零临时文件创建；
     - **外部过滤器（`clean`/`process`）与外部 Diff/Textconv 安全边界**：
       - 在触碰任何工作区文件内容（`add -A`）之前，先用 `run_git_readonly_isolated` 仅对 `expanded_paths` 执行只读 `check-attr -z filter -- <expanded_paths>` 及 `config --get filter.<name>.{clean,process}`；
       - **若任一选中路径命中已配置的 `clean` 或 `process` 外部过滤器**：**立即中止采集并返回 `UnsafeGitFilter` 错误，上层静默降级保留本地规则初稿**（选集内外任何外部过滤器进程均零执行，亦不传递失真 Diff）；
       - 仅当 `expanded_paths` 确认无活跃外部过滤器后，才执行隔离临时索引 `read-tree` 与 `--literal-pathspecs add -A -- <expanded_paths>`；
       - 全部 `git diff` 子命令显式携带 `--no-ext-diff --no-textconv -c diff.external=`（via `run_git_readonly_isolated`）。
   - **临时索引最终快照、未跟踪符号链接与 `--no-abbrev` 完整 OID 指纹**：
     - 基准树统一为 `HEAD`（`has_head == true`）或通过 `git --no-optional-locks hash-object -t tree --stdin` 计算空树 OID（`has_head == false`，兼容 SHA-1/SHA-256 仓库）；
     - 执行 `git --no-optional-locks -c core.quotepath=false -c diff.external= --literal-pathspecs diff --cached --raw --no-abbrev -z -M --no-ext-diff --no-textconv <base_tree>`（**显式 `--no-abbrev` 强制输出完整 40/64 位 OID**），精确获取即将提交的最终快照变更树（首提交不拼接过期旧暂存）；
     - **未跟踪符号链接安全规则**：`git add -A` 通过 `lstat`/`readlink` 仅将链接目标路径字符串写入 `mode 120000` blob（绝不读取目标文件内容）；采集器识别 `--raw` 中 `mode == 120000` 条目，直接从 `std::fs::read_link` / `cat-file blob <new_oid>` 构造 `symlink (mode 120000): <rel_path> -> <link_target>` 元信息；
     - **完整选中变更 SHA-256 指纹**：对 `(has_head, sorted_expanded_paths, raw_diff_z_bytes)` 计算 SHA-256 `fingerprint`——因 `--raw --no-abbrev -z` 包含每项选中变更的完整 `old_oid`/`new_oid`，**12KB 截断点之后的任意同长度单字节修改均会触发指纹变化**；
     - 在临时索引上过滤 lockfile（`Cargo.lock`/`package-lock.json`/`pnpm-lock.yaml`/`yarn.lock`/`go.sum`）、二进制（`diff --cached --numstat` 标 `-` 或前 8KB 含 `\0`）与符号链接正文，执行 `diff --cached -M --no-ext-diff --no-textconv --stat <base_tree>` 与 `diff --cached -M --no-ext-diff --no-textconv --unified=2 <base_tree> -- <filtered_text_paths>`，按 UTF-8 字符边界安全裁剪至 `max_bytes` 生成 `diff_excerpt`。
2. **四重 Fail-Closed 真实隔离与可执行验真的 CLI 准入引擎（新增 `crates/arbiter-plugin/src/commit_ai.rs`）**：
   - **核心安全铁律**：本机 `claude --help` 已明示 `--safe-mode`（及 `--bare`）仍应用管理员托管策略与托管插件 Hook，且空 `cwd`、清除 `ARBITER_*`、检查帮助标志均无法防住脚本/二进制包装器与托管 Hook。因此所有 AI CLI 准入统一执行**四重 Fail-Closed 硬门禁**（在读取、组装或传递任何源码 Diff 之前完成；任一层失败或非支持强隔离的平台立即拒入，绝不传递源码 Diff）：
     1. **可执行验真（防脚本与 Mach-O 包装器）**：`std::fs::canonicalize` 解析真实二进制路径，拒绝一切 `#!` 文本脚本或解释器包装器；在 macOS 下读取魔数确认原生 Mach-O 可执行文件，并执行 `codesign --verify --strict <real_bin>` 与 `codesign -dvv <real_bin>` 校验目标提供商官方代码签名（`codex` 要求 `Identifier=codex`、`TeamIdentifier=2DC432GLL2`、`Authority=Developer ID Application: OpenAI OpCo, LLC`），彻底拒入任何自编译、未签名或自签名包装器；
     2. **托管策略与托管 Hook 前置清零核验**：执行前检查全部已知系统/MDM 托管配置路径（对 `codex` 检查 `/etc/codex`、`/Library/Application Support/Codex`、`/Library/Managed Preferences/com.openai.codex.plist` 及当前用户托管偏好目录）；一旦检测到任一托管策略或系统 Hook 目录/文件存在，立即 Fail-Closed 拒入；
     3. **OS 级沙箱内全量能力探测**：确认 `/usr/bin/sandbox-exec` 可用，并在只读禁子进程 Seatbelt 沙箱内探测 `codex exec --help`（同时检出 `--ephemeral`、`--skip-git-repo-check`、`--ignore-user-config`、`--ignore-rules`、`--sandbox`、`--disable`、`--config`、`--cd`、`--output-last-message`）与 `codex features list`（同时检出有效特性 `hooks`、`plugins`、`apps`、`shell_tool`、`unified_exec` 非 `removed`；若 `remote_plugin` 有效则同步禁用）；
     4. **OS 级强隔离执行环境 `CommitAiIsolatedEnv`**：每次执行创建独立 `<isolated_root>`（空 `<isolated_root>/cwd` + 隔离 `<isolated_root>/codex_home`，仅当用户存在原 `auth.json` 时单文件只读拷贝 `auth.json`，绝不带入 `config.toml`/`hooks.json`/`plugins/`/`rules/`/`sessions/`），清除全部 `ARBITER_*` 变量并设 `CODEX_HOME=<isolated_root>/codex_home`，通过 `/usr/bin/sandbox-exec -f <isolated_root>/seatbelt.sb` 施加内核级强制约束：`(deny file-write*)` 仅放行 `<isolated_root>` 与 `/dev/null`、`(deny process-exec*)` 仅放行 `<canonical_codex_bin>`、`(deny file-read*)` 显式封禁 `/etc/codex`、`/Library/Managed Preferences` 与 `<canonical_repo_dir>`，超时 `30s` 强杀 `child.kill()` + `wait()`，RAII Drop 清理 `<isolated_root>`。
   - **完整准入矩阵**：

| Provider | 准入状态 | 真实隔离门禁与执行命令 | 拒入与降级说明 |
| :--- | :--- | :--- | :--- |
| `codex` | **仅 macOS 经四重门禁后准入** | `/usr/bin/sandbox-exec -f <seatbelt.sb> <canonical_codex> exec --ephemeral --skip-git-repo-check --ignore-user-config --ignore-rules -s read-only -C <isolated_cwd> --disable hooks --disable plugins --disable apps --disable shell_tool --disable unified_exec -c mcp_servers={} -c approval_policy="never" -o <isolated_root>/last_msg.txt -`（设 `CODEX_HOME=<isolated_home>`、清 `ARBITER_*`） | 非 macOS、包装器、`codesign` 验签失败、存在 `/etc/codex` 或 MDM 托管策略、`sandbox-exec` 不可用或任一参数/特性探测失败 → 拒入不传 Diff |
| `claude` | **不准入** | — | `claude --help` 明示 `--safe-mode`/`--bare` 仍应用托管策略与托管插件 Hook，无法证明无 Hook/无外部副作用；直接拒入降级本地初稿 |
| `agy` | **不准入** | — | 缺乏可验证的禁用全部工具、禁用扩展 Hook 与禁止会话落盘参数；直接拒入降级本地初稿 |
| `gemini` | **不准入** | — | 缺乏可验证的禁用写工具、禁用扩展 Hook 与禁止会话落盘参数；直接拒入降级本地初稿 |

   - **探测缓存与调度兜底**：探测结果按 `(provider_id, canonical_bin_path, mtime, file_len, managed_policy_state)` 做进程内缓存（探测超时 3s，二进制被替换为包装器或新增托管策略立即失效重验）；仅筛选白名单中通过四重门禁的 `codex`；Prompt 携带仓库名、分支名、可选 `commit_template`、`stat_summary` 与 `diff_excerpt`；`sanitize_ai_commit_message` 剥离围栏与前导废话并校验首行格式，无合规 CLI 或失败/超时静默降级至本地规则初稿。
   - **页面层调用约束**：阶段交付开关开启及手动点击 `✨` 均仅调用经四重门禁筛选通过的 `codex`（禁止调用 `claude`/`agy`/`gemini` 及未验证包装器）。
3. **触发默认值、页面绑定、请求失效与统一防手改覆盖守卫（`arbiter-app/src/{state.rs, board/deliver_drawer.rs, diff_view.rs}`）**：
   - **默认关闭自动触发**：`deliver_ai_commit_auto: bool` **默认 `false`**（阶段交付顶部提供「AI 生成提交说明」开关，显式开启可写入 `editor-prefs.json`；`Diff` 页仅提供手动 `✨` 按钮，绝不自动外发源码 Diff）。打开页面始终先毫秒级填充基于真实勾选文件列表生成的本地规则初稿。
   - **按页面严格隔离绑定**：引入 `CommitAiSurface { Deliver, Diff }`，以 `CommitAiKey = (WorkspaceId, CommitAiSurface, String /* repo_key */)` 隔离缓存、在途请求与手工编辑状态，分别对应 `ship_commit_inputs` 与 `diff_commit_inputs`：
     - `deliver_ai_commit_cache: HashMap<CommitAiKey, (String /* fingerprint */, String /* msg */)>`
     - `deliver_ai_commit_in_flight: HashMap<CommitAiKey, AiCommitRequestToken>`
     - `deliver_input_revisions: HashMap<CommitAiKey, u64>`（监听各自页面输入框手工编辑事件递增，并立即清除同键在途令牌使旧请求失效）
   - **请求令牌与失效**：`AiCommitRequestToken { request_seq: u64, diff_fingerprint: String, selected_files_hash: String, input_revision_at_start: u64, text_snapshot_at_start: String }`；当用户更改勾选文件、刷新仓库状态/提交成功、切换工作区或修改输入框文本时，立即令旧 `in_flight` 请求失效。
   - **统一 6 项回调守卫（自动与手动 `✨` 均严格遵守，彻底消除迟到结果覆盖手改）**：
     1. 当前活跃工作区仍等于 `ws_id`；
     2. `deliver_ai_commit_in_flight.get(&key)` 存在且 `request_seq` 匹配；
     3. 当前最新勾选集合哈希仍等于 `selected_files_hash`；
     4. 当前仓库最新部分提交 Diff 指纹仍等于 `diff_fingerprint`；
     5. 对应 `surface` 的目标输入框（`ship_commit_inputs` 或 `diff_commit_inputs`）仍存在；
     6. `current_input_revision == input_revision_at_start && live_text == text_snapshot_at_start`（点击 `✨` 时允许覆盖点击前的旧文案，但**只要生成等待期间用户再次手工编辑了输入框，无论自动触发还是手动 `✨` 触发的迟到结果一律丢弃绝不覆盖**）。

#### 4.4.3 会话标题中文化与防覆写（4B1，零额外 LLM 调用）
1. **修复 5 处 `auto_titled` / `custom_title` 覆写与未同步漏洞**：
   - `state.rs` `import_native_session`：在 `purge_session_everywhere_except` 与 `upsert_workspace_session` 之前查询原 `WorkspaceSessionRecord`，若存在则恢复 `auto_titled`（调 `term.set_auto_session_title`）与 `custom_title`（调 `term.set_custom_title`）。
   - `state.rs` `move_rail_session_to_workspace`：移动历史会话前先读取原记录 `auto_titled` 与 `custom_title`，不再硬编码 `auto_titled: false`。
   - `hub.rs:575`：后台探针锁定回写 `term.set_session_title` 前二次校验 `term.custom_title().is_none() && !term.auto_titled()`（或提供专用的 `set_probed_session_title`），彻底消除锁外探测期间的并发竞态覆写。
   - `hub.rs:4274`：`update_workspace_session_title` 补齐 `&& !rec.auto_titled` 条件。
   - `hub.rs:787–814` `restore_saved_terminal` 与 `hub.rs:1054–1118` `spawn_terminal_inner`：将 `entry.session_title`、`entry.custom_title`、`entry.auto_titled` 直接透传入 `spawn_terminal_inner`（并在恢复态存在标题时优先使用，不再被 `query_session_title` 英文摘要抢先占坑），使 `spawn_terminal_inner` 创建终端后立即执行 `upsert_session_record_in_state`，**原子同步回写恢复后的 `title`、`custom_title` 与 `auto_titled` 至 `sessions.json` 与 `terminals.json`**。
   - `state.rs:13384-13389`：侧边栏无标题回退改为中文 `format!("未命名会话 ({short})")`。
2. **补齐 4 条漏设自动中文标题的派发链路（`crates/arbiter-app/src/state.rs`）**：
   - `bug_dispatch_triage`（`L19115` 成功后）→ 设中文标题（Worktree 紧凑或 `"Bug 归因 · BUG-{id} {title}"`）
   - `dispatch_bug_design_revision`（`L19344` 成功后）→ 设中文标题（`resolve_change_display_title` + `"Bug 方案修订"`）
   - `board_dispatch_check_fix`（`L21201` 成功后）→ 设中文标题（`"自检修复"` / `item.name`）
   - `dispatch_ai_merge_action`（`L27800` 成功后）→ 设中文标题（`"冲突合并"` / `repo_name`）
3. **原生会话标题中文优先与空回退中文化（`crates/arbiter-plugin/src/sessions.rs`）**：
   - 抽取公共标题择优 helper `pick_preferred_native_title(custom, summaries, first_user)`：清洗 `"(untitled)"` / `"new chat"` / `"new session"` 与 `[Arbiter 协同身份:...]` 系统前缀；按「显式 `custom` > 含 CJK 的 `summary/ai_title` > 含 CJK 的 `first_user` > 其余非空候选」择优。
   - 适配全部 7 家：Claude、Codex（SQLite 查询拆出 `name, title, first_user_message` 三列避免 `COALESCE` 盲选英文）、Agy、Grok、Cursor、Gemini、OpenCode；`query_*_title` 无真实标题时返回 `None`（不返回英文占位回灌进程），`short_id_fallback` 改为中文 `"未命名会话 ({short})"`。
4. **OSC 终端标题过滤与中文保护（`crates/arbiter-swarm/src/terminal.rs`）**：
   - `normalize_osc_title` 剥离前导盲文点阵 spinner（`U+2800..=U+28FF`）及状态符号（`✳`/`✦`/`●`/`○`/`◆`/`▸`/`▶`/`⏳`），补全英文应用/状态黑名单（`claude code`/`codex cli`/`gemini cli`/`cursor`/`grok cli`/`opencode cli`/`working`/`thinking`/`ready`/`idle`）。
   - `PtyEventListener::send_event`：若现有 `osc_title` 包含中文而新 `clean` 为 `None` 或纯英文，保留原中文 `osc_title` 不覆盖。

---

### 4.5 OpenSpec 只读参考仓去审批化与聚合根天然只读（5A）

1. **提示词重构（`openspec.rs` & `provider.rs`）**：
   - `openspec.rs` 移除 `openspec_repo_scope_audit_section`、`prepare_openspec_plan_bundle_dispatch_with_scope`、`prepare_openspec_incremental_recompute_dispatch_with_bugs` 与 `prepare_openspec_bug_design_revision_dispatch` 中的 `--kind reference` 指令及「只读参考仓」段落；
   - `provider.rs` `build_collab_prompt` 在 `[当前工作区上下文]` 显式声明：聚合项目根目录 `root_dir` 下所有未挂载子仓天然按绝对路径只读可读，严禁创建 symlink，仅当需修改代码时才调用 `arbiter-ctl repo add <repo>` 挂载。
2. **协议向后兼容、存量 `Reference --pause` 自动迁移与统一有效判定（`flow.rs`、`hub.rs`、`arbiter-ctl`、`state.rs`、`design_view.rs`）**：
   - `flow.rs` 保留 `RepoScopeSuggestionKind::Reference` 与 `RepoScopeSuggestionStatus::ConvertedToRef` 变体，保证历史 `flows/*.json` 无损反序列化；同时在 `RepoScopeSuggestion` 新增共享方法：
     - `pub fn is_active_scope_suggestion(&self) -> bool`（`self.kind != RepoScopeSuggestionKind::Reference`）
     - `pub fn is_pending_paused_blocker(&self) -> bool`（`self.is_active_scope_suggestion() && self.status == RepoScopeSuggestionStatus::Pending && self.paused_planning`）
   - `hub.rs::load_overlay_disk` 对存量持久化 `flows/*.json` 执行自动迁移：若发现历史 `kind == RepoScopeSuggestionKind::Reference` 且 `status == Pending || paused_planning`，原地迁移为 `status = RepoScopeSuggestionStatus::Dismissed`、`paused_planning = false` 并写回落盘，从数据层彻底消除旧参考仓建议阻断续跑；
   - `hub.rs::handle_repo_suggest` 收到 `Reference`（无论是否携带 `--pause`）直接短路返回 `ok` 并提示「聚合根下未挂载子仓已天然只读可读，无需申报或审批参考仓」，绝不写入 `repo_scope_suggestions`、绝不修改 `paused_planning` 或 `design_sync_in_progress`；
   - `arbiter-ctl/src/main.rs` 从 `--help` 与报错枚举展示中移除 `reference`，内部保留 `parse_cli_suggestion_kind` 对旧脚本调用的兼容；
   - `state.rs`（`visible_repo_scope_suggestions`、`has_remaining_paused_suggestions`、`resume_paused_planning_now`）与 `board/design_view.rs:2307`（`pending_paused_count`）统一改用 `is_active_scope_suggestion()` 与 `is_pending_paused_blocker()`，确保看板渲染与续跑阻断判定口径完全一致（存量 `Reference --pause` 与真实 `Missing --pause` 混合时仅后者计入阻塞）。
3. **精简 UI 交互（`modals.rs`、`design_view.rs`、`state.rs`）**：
   - 「新建工作区」弹窗移除 `new_ws_ref_repos` 状态与每行「只读参考 / ✓ 参考」按钮；
   - 「方案 → 涉及仓库」左侧清单移除第 3 段「只读参考仓」角色列表（可在右侧顶部以单行静默说明聚合根未挂载仓天然只读）；「调整子仓」面板移除「转参考」「设为参考」「取消参考」按钮；冗余/漏选建议卡全部收敛为**二选一**（「移除 Worktree / 保持不变」与「挂载到 Worktree / 保持不变」）；
   - 移除 `PendingRepoRemoveConfirm.convert_to_ref` 与 `convert_sub_repo_to_ref` / `confirm_pending_repo_remove` 转参考分支。
4. **按变更隔离静态预检忽略列表、CLI/UI 双入口清理与处理中改绑阻断（`flow.rs`、`hub.rs`、`state.rs`、`model.rs`）**：
   - 在 `FlowRuntimeOverlay`（`crates/arbiter-swarm/src/flow.rs`，落盘至 `flows/<change_key>.json`）新增按变更隔离的持久化字段：`#[serde(default)] pub precheck_ignored_repos: Vec<String>` 与 `#[serde(default)] pub precheck_ignored_migrated: bool`；
   - 在 `SwarmHub` 新增统一清理与变更级方法：`flow_add_precheck_ignored_repos(ws_id, expected_change_key, repos)` 与 `on_repos_mounted_cleanup_precheck_ignored(ws_id, origin_change_key: Option<&str>, mounted_repos: &[String])`（在 `workspaces` 锁内同步从 `origin_change_key` 及若改绑后的当前非 `Scratch` 活跃变更的 `FlowRuntimeOverlay.precheck_ignored_repos` 移除已挂载仓名、落盘并触发 `mark_workspace_spec_dirty`）；
   - **CLI 与 UI 双挂载入口统一清理（阻塞项 6）**：
     - **`Hub::handle_repo_add`（`hub.rs:3458–3555`，真实 `arbiter-ctl repo add` 入口）**：在 `repo_op_lock` 下、`add_sub_repos` 前捕获当前 `origin_change_key`，挂载并保存工作区成功后调用 `self.on_repos_mounted_cleanup_precheck_ignored(workspace_id, origin_change_key.as_deref(), &added_repos)`（底层 `add_sub_repos_ex` 同步清理存量 `WorktreeSpec.ref_repos`）；
     - **`App::mount_sub_repos_batch`（`state.rs:6355–6523`，UI 挂载入口）**：在发起时捕获 `target_change_key` 与 `expected_bind_gen`，挂载成功后统一调用 `hub.on_repos_mounted_cleanup_precheck_ignored(ws_id, target_change_key.as_deref(), &added_names)` 并按捕获的 `target_change_key` 更新建议状态。
   - **预检「挂载并生成」异步回调同工作区改绑阻断（修复 `state.rs:6496–6508`，阻塞项 6）**：
     - `PlanPrecheckPrompt` 新增绑定 `change_key: String`、`spec_root: Option<PathBuf>`、`bind_gen: u64`；`switch_flow_to_change`（`state.rs:14671`）主动清除该工作区失效的 `plan_precheck_prompt`；`confirm_plan_precheck_mount_and_continue` 与 `ignore_plan_precheck_and_continue`（`state.rs:7657`）入口复核 `(ws_id, spec_root, change_key, bind_gen)` 未改绑；
     - `mount_sub_repos_batch` 的 `after_plan_bundle` 升级为 `PostMountPlanBundle { change_key, spec_root, bind_gen, user_brief, stage_override, window }`，异步回调前除 `active_workspace_id == Some(ws_id)` 外**必须额外复核** `cfg.mode != Scratch`、`cfg.spec_root == post.spec_root`、`active_overlay_key(&cfg) == post.change_key`、`hub.workspace_flow_bind_gen(ws_id) == post.bind_gen`，任一失配立即中止续派旧方案并轻提示（`post_resume_target` 同理复核 `(change_key, bind_gen)`）；
     - 跳过预检与冗余仓移除仅写入当前变更 `overlay.precheck_ignored_repos`（绝不再写入工作区全局 `WorktreeSpec.ref_repos`）。
   - `build_repo_scope_dispatch_context`（`state.rs:6090`）仅依据当前变更 `overlay.precheck_ignored_repos` 标记 `is_ref_repo`（内部忽略标记）：对存量 `projects.json` 中已存在的 `WorktreeSpec.ref_repos`（保留 `#[serde(default)]` 无损反序列化与 `add_sub_repos_ex` 自动剔除），仅当 Worktree 仍绑定其原始 `spec.change_slug` 且该变更 `overlay.precheck_ignored_migrated == false` 时，一次性平滑迁入该原变更的 `overlay.precheck_ignored_repos` 并置 `precheck_ignored_migrated = true`；改绑新变更 B 时默认为空绝不抑制预检。

---

### 4.6 模型发现修正与 Paseo 式可编辑模型配置（修订 1A + 2A）

1. **结构化模型契约与存量兼容（`crates/arbiter-plugin/src/provider.rs`）**：

| 结构 / 字段 | 类型 | 必填 | 默认值 | 说明 |
| :--- | :--- | :--- | :--- | :--- |
| `ProviderModelEntry.id` | `String` | 是 | - | 真实传入 `--model` 的合法模型 ID |
| `ProviderModelEntry.label` | `Option<String>` | 否 | `None` | 界面友好展示名；缺失时回退展示 `id` |
| `ProviderModelEntry.efforts` | `Vec<String>` | 否 | `[]` | 可选推理强度档位（如 `["low", "medium", "high", "xhigh", "max"]`） |
| `ProviderModelEntry.default_effort` | `Option<String>` | 否 | `None` | 该模型默认推理强度 |
| `CliProvider.models` | `Vec<ProviderModelEntry>` | 否 | `[]` | 自定义 serde 反序列化兼容存量 `"model-id"` 字符串与 `{ id, label, ... }` 表 |
| `CliProvider.model_source_mode` | `ModelSourceMode` | 否 | `UserFirstWithProbe` | `UserFirstWithProbe`（用户优先 + 追加探测去重）或 `UserOnly`（仅用用户配置、禁自动探测） |
| `CliProvider.effort_flag` | `Option<String>` | 否 | `None` | 仅对支持 CLI 声明推理强度透传格式（`agy`/`claude`: `--effort`；`codex`: `-c model_reasoning_effort=`）；未配或未选不注入 |

   - `StageRouteSlot`（`flow.rs`）、`StageDispatchOverride::TempProvider`（`state.rs`）、`SavedTerminalEntry`（`hub.rs`）、`ManagedTerminal`（`terminal.rs`）同步新增 `#[serde(default)] pub effort: Option<String>`，并在 `build_launch_command_with_model` 中按 `CliProvider.effort_flag` 安全去重注入（与 `model_override` 同位于去重后 `default_args` 之后、`resume` 子命令之前）。

2. **探测解析收敛与防展示名误注（`crates/arbiter-plugin/src/{models.rs, usage.rs}`）**：
   - **真实 ID 校验函数 `is_valid_cli_model_id(raw)`**：校验非空、不含空白与括号、不以告警词开头，统一守护 `parse_agy_models_output`（`models.rs:801`）、`parse_generic_line_models`（`models.rs:1030`）与 `read_native_agy_route`（`usage.rs:1174`：将 `~/.gemini/antigravity-cli/settings.json` 中的展示名 `"Orchestrator (Neon)"` 经映射表核验后才返回对应真实模型 ID，若无法确认真实 ID 则返回 `None` 仅作展示，严禁直接注入 `--model`）。
   - **Codex 与 Claude 探测修正**：`parse_codex_models_result`（`models.rs:748`）优先读取 `model` 字段再回退 `id`，过滤/标识需额外 `model_provider` 路由的 `via ...` 第三方代理模型避免误传被 Codex 拒识；`parse_claude_models_response`（`models.rs:778`）区分别名 `value` 与真实 `resolvedModel`，并将 `model-cache.json` 缓存键纳入 `ANTHROPIC_BASE_URL` / Provider 配置摘要指纹，网关切换立即失效旧缓存；补齐 `gemini` 模型列表探测与静默预设。
   - **合并顺序与来源优先级（`state.rs:7778` & `models.rs`）**：`discover_provider_models` 合并时当 `model_source_mode == UserOnly` 直接返回 `provider.models` 不执行自动探测；当 `UserFirstWithProbe` 时以用户维护条目置前，自动探测条目按规范化真实 `id` 去重追加，已存在条目保留用户自定义 `label` 与 `efforts`。

3. **Paseo 风格选择器与 UI 编辑闭环（`modals.rs`、`state.rs`、`swarm_view.rs`、`board/subbar.rs`）**：
   - 下拉每项双行/左右结构展示：**主标题展示名 + 灰色等宽真实模型 ID**，并支持对声明了 `efforts` 的条目切换思考强度（未选默认跟随 CLI）；
   - `render_searchable_model_picker`（`modals.rs:1661-1676`）按下 `PressEnter` 优先选中当前高亮/首个匹配条目，**严禁把搜索框自由文本直接透传为 `--model`**（仅用户显式点击「使用自定义模型 ID: `<input>`」或传入通过 `is_valid_cli_model_id` 校验的输入才允许写入）；
   - 选择器顶部与 CLI 设置弹窗新增 `✎ 编辑模型` 入口，支持按 Provider 增删改模型条目（真实 ID + 展示名 + 可选 `efforts`）、切换 `UserFirstWithProbe` / `UserOnly`，保存后直接序列化回 `~/.arbiter/providers/<id>.toml` 并即时刷新下拉缓存。

---

### 4.7 挑刺阻塞自动回流次数「全局默认 + 工作区独立覆写」（修订 4B）

1. **持久化契约与彻底解耦（`crates/arbiter-swarm/src/{flow.rs, hub.rs}`）**：
   - 新增全局工作流默认配置 `~/.arbiter/flow_defaults.json`：`GlobalFlowDefaults { #[serde(default = "default_auto_critic_replan_max_rounds")] pub auto_critic_replan_max_rounds: u32 }`（默认 `2`，加载与保存统一钳位 `1..=10`）；
   - `WorkspaceFlowConfig`（`spec_flow.json`）新增 `#[serde(default)] pub auto_critic_replan_max_rounds: Option<u32>`（`None` 表示跟随全局默认；`Some(n)` 钳位 `1..=10` 为当前工作区独立覆写）；
   - 有效次数解析公式：`ws_cfg.auto_critic_replan_max_rounds.unwrap_or(global_defaults.auto_critic_replan_max_rounds).clamp(1, 10)`；
   - `should_auto_replan_on_critic_block`（`state.rs:30225`）、`board/design_view.rs:1312` 与 `hub.rs` 统一切换使用上述有效值，**与代码审查 `max_auto_review_rounds` 彻底解耦**（互不干扰）。
2. **`SwarmHub` 接口与动态调高即时生效**：
   - 新增 `global_auto_critic_replan_max_rounds(&self) -> u32`、`save_global_auto_critic_replan_max_rounds(&self, max_rounds: u32) -> Result<()>`、`effective_auto_critic_replan_max_rounds(&self, ws_id: Uuid) -> u32`、`flow_set_auto_critic_replan_max_rounds(&self, ws_id: Uuid, max_rounds: Option<u32>) -> Result<()>`；
   - 当工作区或全局回流次数被调高，且当前激活变更已用 `auto_replan_rounds < new_effective_max` 时，自动清除该工作区针对 `AutoChainKind::Replan` 的上限退避计数（触发 `mark_workspace_spec_dirty`），使因达旧上限而停止的方案自动恢复回流闭环。
3. **UI 控件（`board/design_view.rs` & `modals.rs`）**：
   - `design_view.rs:1315-1344`「挑刺阻塞自动回流修订」控制条右侧：当 `auto_critic_replan == true` 时展示紧凑工作区级调节控件（`-` / `{n} 次`（若 `None` 轻提示跟随全局）/ `+` 及工作区覆写态「恢复全局」微按钮）；
   - `modals.rs` 全局「阶段协同设置」卡片补充全局默认回流次数调节控件（`1..=10`，默认 `2` 次），遵守 `§4.3` 减噪口径无多余小字。

---

### 4.8 方案审核与代码审核严格限定当前修改范围（修订 4）

1. **统一红线常量抽取（`openspec.rs` & `protocol.rs`）**：
   - `crates/arbiter-plugin/src/openspec.rs` 新增 `pub const OPENSPEC_DESIGN_CRITIC_SCOPE_GUARD: &str`，明确规定：**方案审核（Design Critic）**必须严格以当前 `proposal.md`（含 `Non-Goals`）及本次变更规划文档为边界；可只读周边源码核验直接关联接口与兼容性，但**严禁**要求重构无关历史代码、**严禁**追加范围外需求、**严禁**以非目标项或纯风格偏好 `block`；多轮复审（`design_revision > 1`）优先聚焦上一轮阻塞项与本轮增量改动，不反复推翻已收敛且未改动章节。
   - `crates/arbiter-swarm/src/protocol.rs` 新增 `pub const CODE_REVIEW_SCOPE_GUARD: &str` 并接入 `AgentRole::Reviewer::duty_prompt()`（`L84-86`），明确规定：**代码审核（Code Review）**必须严格限定仅审当前任务对应的本次代码修改（工作区未暂存、已暂存与未跟踪新文件及直接调用边界）；**严禁**对未修改的历史老代码、无关模块、非本任务职责项或纯风格偏好发起 `reject`（范围外遗留隐患如确有必要仅允许在 `approve` 备注，绝不作为打回依据）。
2. **全链路注入（不破坏既有单测契约）**：
   - `hub.rs:8205-8220` `flow_dispatch_design_critic` 与 `dispatch_critic_block_revision`（`state.rs:20924`）注入 `OPENSPEC_DESIGN_CRITIC_SCOPE_GUARD`（及在 `dispatch_critic_block_revision` 禁止顺着越界挑刺扩写方案范围；保持 `openspec_critic_report_clause` 原有文本结构兼容既有单测）；
   - `hub.rs:5883-5891` `flow_submit_task_with_outcome`、`hub.rs:2029-2037` 自动流转、`state.rs:16570-16573` `board_dispatch_code_review` 与 `enqueue_or_deliver_intercepted_reviews_locked` 统一注入 `CODE_REVIEW_SCOPE_GUARD`。
3. **交接包双区块区分「已确认任务改动」与「工作区候选参考快照」（`hub.rs` & `protocol.rs` & `arbiter-ctl`）**：
   - `IpcRequest::SpecSubmit`、`FlowTask` 与 `arbiter-ctl spec submit` 新增向后兼容可选参数 `--files <p1,p2,...>`（可重复）与 `--commits <sha1,sha2,...>`（或 `--commit-range <base..head>`），同时任务认领时记录各挂载仓基准提交 `base_head_commits`；
   - `write_handoff_packet`（`hub.rs:10348-10366`）彻底告别将共享 Worktree 当前未过滤状态直接宣称为「任务改动」，拆分为严格双区块：
     - **区块 A（`## 本任务已确认改动范围`）**：当提交方传入 `--files`/`--commits` 时，列出显式声明文件并用只读 `git show --stat --oneline` / `git diff --stat <range>` 覆盖本任务已提前 `git commit` 的提交改动，标明为「已确认的本任务审查边界」；
     - **区块 B（`## 工作区当前改动快照（候选参考，非完整或独占任务边界）`）**：并行汇总当前工作区未暂存（`git diff --stat`）、已暂存（`git diff --cached --stat`）、未跟踪新文件（`git ls-files --others --exclude-standard`）及认领后新增提交摘要（`git log --oneline <base>..HEAD`），但**显式声明**：在并行协同或含用户既有改动时，该快照仅作为候选参考而非本任务完整或独占边界；未附带区块 A 时要求审查员结合任务职责甄别归属，对无法确认为本任务引入的共享工作区改动**严禁**发起 `reject`。

---

### 4.9 需求窗口与技术方案窗口 `phase_tag` 硬隔离及标题去撞名（修订 5A）

1. **阶段标签硬隔离、严格存量迁移、工作区作用域 API 与首次未知终端防劫持锁定（`crates/arbiter-swarm/src/{flow.rs, hub.rs, terminal.rs}`、`crates/arbiter-app/src/state.rs`）**：
   - 新增 `pub const REQUIREMENT_PHASE_TAG: &str = "requirement";`、`pub fn is_requirement_phase_tag(tag: Option<&str>) -> bool`、`pub fn phase_tag_display_label(tag: Option<&str>) -> Option<&'static str>`；在 `ManagedTerminal` 同步维护 `phase_tag_migrated: bool` 确保 `save_terminals_disk` 真实回写持久化 `SavedTerminalEntry.phase_tag_migrated`；
   - **严格隔离策略（同 `code_review:*` 模式）**：`StageSlot::from_tag(REQUIREMENT_PHASE_TAG)` **必须继续返回 `None`**，从而保证 `resolve_stage_agent_locked(..., StageSlot::Planning)`（`hub.rs:4774-4798`）仅匹配 `phase_tag == "planning"`；
   - **存量旧 `"planning"` 会话严格前缀迁移（禁止扫描自由名）**：在 `hub.rs` 新增 `normalize_legacy_phase_tag(entry: &mut SavedTerminalEntry) -> bool`，由 `restore_saved_terminal`（`hub.rs:787-815`）及工作区终端列表恢复入口统一执行：
     - **严禁读取或匹配 `custom_title`（人工自定义名称）**；仅当 `!entry.phase_tag_migrated && entry.phase_tag.as_deref() == Some("planning") && entry.auto_titled` 且 `session_title` 非空时，按首个 `" · "` 分隔取受信任自动前缀精确匹配：命中需求侧自动前缀（`需求孵化`/`需求提案`/`需求探索`/`影响探索`/`需求修订`/`修订提案`/`提案定稿`/`需求定稿`）→ **原地迁移为 `Some("requirement")`**；命中方案侧自动前缀（`方案规划`/`技术方案`/`增量重算`/`方案设计`/`方案修订`/`Bug 方案修订`）→ **保留 `Some("planning")`**；其余全部前缀或归属不明条目 → **保守降级清除 `phase_tag = None`**，并一律置 `phase_tag_migrated = true` 持久化落盘；
   - **工作区作用域标签写入 API（彻底废弃跨工作区全局修改）**：废弃旧的全局遍历所有工作区的 `SwarmHub::set_terminal_phase_tag(&agent_name, ...)`，新增工作区隔离接口：
     - `set_terminal_phase_tag_in_workspace(&self, ws_id: Uuid, agent_name: &str, phase_tag: Option<String>, mark_migrated: bool) -> bool`：锁内仅查找 `map.get_mut(&ws_id)` 中指定终端并更新标签/迁移标记、落盘 `ws_id` 对应 `terminals.json` 并刷新 `ws_id` 提示词；
     - `bind_untagged_terminal_phase_tag_in_workspace(&self, ws_id: Uuid, agent_name: &str, phase_tag: String) -> Result<bool>`：锁内仅定位 `ws_id` 下存活目标终端，原子复核当前 `term.phase_tag()` 为 `None`（若期间已被并发绑定为目标标签则幂等返回 `Ok(false)`，若已被绑定为对侧不兼容标签则报错拒绝），随后绑定 `Some(phase_tag)` 与 `phase_tag_migrated = true` 并落盘 `ws_id` 的 `terminals.json`；**绝不触碰其他工作区的同名终端（如工作区 A 的 `codex-1` 绝不影响工作区 B 的 `codex-1`）**。
2. **6 处需求入口路由分离、`ExistingSession` 校验与无标签直连后单向打标锁定（`crates/arbiter-app/src/state.rs`）**：
   - 新增共享校验 helper `is_terminal_compatible_with_target_phase(term_phase_tag: Option<&str>, slot: StageSlot, target_phase_tag: Option<&str>) -> bool`：需求侧（`Some("requirement")`）仅允许匹配 `Some("requirement")` 或 `None`；技术方案侧（`StageSlot::Planning, None`）仅允许匹配 `Some("planning")` 或 `None`；其余 `critic` / `implement` 亦按同槽位或 `None` 放行，**跨阶段标签一律禁止直连**；
   - UI 会话选择列表过滤不兼容阶段终端，并在 `resolve_stage_dispatch_pure`（`state.rs:1775-1811`）及 `resolve_board_dispatch_terminal`（`state.rs:20431-20453`）的 `StageDispatchOverride::ExistingSession` 分支执行 `is_terminal_compatible_with_target_phase` 硬校验（失配拒收并清理陈旧错阶段微调）；
   - **无标签终端（`phase_tag == None`）首次成功直连后仅在当前 `ws_id` 单向锁标**：在 `resolve_stage_dispatch_terminal_inner`（`state.rs:20350–20358`），`ExistingSession` 成功分支若目标终端当前 `phase_tag.is_none()`，**调用 `self.hub.bind_untagged_terminal_phase_tag_in_workspace(ws_id, &agent_name, effective_target_tag)`** 落盘当前工作区 `terminals.json`（需求侧写 `"requirement"`，方案侧写 `"planning"`），完成工作区内单向锁死；`ReusePhaseSession` 分支同步改调 **`self.hub.set_terminal_phase_tag_in_workspace(ws_id, &agent_name, Some(effective_target_tag), true)`**（禁调跨工作区全局方法）；
   - `ReusePhase` 仅在目标匹配 `is_requirement_phase_tag` / `StageSlot::from_tag(t.phase_tag) == Some(slot)` 时复用且新建写入对应 `phase_tag`；需求侧 6 处入口切换为 `Some(REQUIREMENT_PHASE_TAG)`，方案侧保持 `planning`，同时模型与策略配置仍沿用 3 能力槽位（`planning`/`critic`/`implement`）零迁移。
3. **窗口标题与侧栏 Tooltip 去撞名（`state.rs` & `workspace_rail.rs`）**：
   - 需求侧自动标题统一清晰语义：`需求孵化`、`需求提案`、`需求探索`（替换 `L17096` 原 `"影响探索"`）、`需求修订`；
   - 技术方案侧将 `state.rs:7576` 与 `state.rs:23111` 的 `"方案规划"` 统一改为 **`技术方案`**（与 `L22863` 对齐，彻底停用含糊的 `"方案规划"`）；
   - `workspace_rail.rs:1350-1355` 改用 `phase_tag_display_label` 渲染侧边栏悬浮阶段提示：`阶段: 需求`（`"requirement"`）与 `阶段: 技术方案`（`"planning"`）。

---

### 4.10 Mermaid 图表缩放防畸变、高清栅格校正与全屏/内联拖拽平移（修订 6：1A + 2A + 3A）

1. **基准字号统一、根 `<svg>` 清理与栅格倍率校正（`crates/arbiter-app/src/mermaid_plugin.rs`）**：
   - 新增常量 `MERMAID_BASE_FONT_SIZE: f32 = 14.0`，在 `render_mermaid_to_svg` 中对 `Theme::dark()`（原默认 `16.0`）与 `Theme::modern()`（原默认 `14.0`）统一显式设置 `theme.font_size = MERMAID_BASE_FONT_SIZE`，消除切换深浅主题导致的字号与图表逻辑宽高跳变。
   - 升级 `scale_root_svg_dimensions`：改写根 `<svg ...>` 开标签 `width`/`height` 时同步清理 `mermaid-rs-renderer` 为 `C4`/`GitGraph`/`Mindmap`/`Pie` 注入的 `style="max-width: ..."` 约束（剥离 `max-width` 或移除空 `style` 属性），防止与目标缩放尺寸冲突。
   - 校正 `render_mermaid_raster` 与 `gpui-pre` 的重复倍率并支持 `< 25%` 缩小档：`gpui-pre 0.3.14` 内部 `SvgRenderer::render_single_frame` 会固定乘以 `SMOOTH_SVG_SCALE_FACTOR = 2.0` 并以 `8192.0` 钳位。扩展 `RASTER_BUCKETS` 低档为 `&[5, 10, 15, 20, 25, 33, 50, 67, 75, 100, 125, 150, 200, 250, 300, 400, 500, 600, 800]`，`quantize_raster_bucket` 按 `effective_raster_factor = (display_scale * hidpi_scale / 2.0).max(0.05)` 并在 `(5.0..=800.0)` 查表分档，叠加 `MAX_RASTER_PIXEL_SIDE = 4096.0` 乘以内部 `2.0` 恰好安全贴合 `8192.0` 上限，既避免高倍放大提前降质模糊，也让 `< 25%` `Fit` 超大图按需生成轻量高清栅格。

2. **浮点平滑滚轮缩放与二维滚动增量提取（`crates/arbiter-app/src/mermaid_plugin.rs`）**：
   - 移除 `compute_zoom_pct_from_scroll` 对单次微小 `ScrollEvent` 强行 `raw.ceil().max(current + 1.0)` / `raw.floor().min(current - 1.0)` 的强制 `±1%` 步进逻辑。
   - 新增常量 `ZOOM_MIN_SCALE: f32 = 0.25`、`ZOOM_MAX_SCALE: f32 = 4.0`、`LIGHTBOX_FIT_MIN_SCALE: f32 = 0.01`，新增 `scroll_delta_xy(event: &ScrollEvent) -> (f32, f32)`（`ScrollDelta::Lines(p)` 乘 `24.0`，`ScrollDelta::Pixels(p)` 直接取 `(f32::from(p.x), f32::from(p.y))`）与指数平滑缩放函数 `compute_zoom_scale_from_scroll(current_scale: f32, delta_y: f32, min_scale: f32) -> f32`：`(current_scale * (delta_y * 0.0025).clamp(-0.25, 0.25).exp()).clamp(min_scale, ZOOM_MAX_SCALE)`。
   - 内联卡片传入 `min_scale = ZOOM_MIN_SCALE`，全屏 Lightbox 传入一次性锁定的 `manual_min`（严禁传入随帧变化的 `current_scale.min(ZOOM_MIN_SCALE)`）；在 `MermaidLightboxState`（新增 `scale: f32` 与 `manual_min_scale: f32`，默认分别为 `1.0` 与 `ZOOM_MIN_SCALE`，替代整型 `scale_pct: u16`）与内联卡片状态 `MermaidViewMode::Scale(f32)` 中保存连续倍率（展示百分比取 `(scale * 100.0).round().clamp(1.0, ZOOM_MAX_PCT as f32) as u16`），使 macOS 触控板高频微小滚动事件按真实累计位移丝滑缩放，既不会轻滑直冲 `400%`/`25%`，也不会在 `< 25%` 区间随帧上移下限而导致只能放大不能回缩。

3. **全屏 Lightbox 解耦 `Fit`（1A）、拖拽链路修复、尺寸变化自动重钳位与指针锚点缩放/滚轮平移（3A）（`crates/arbiter-app/src/mermaid_plugin.rs`）**：
   - **全屏 `Fit` 上限锁 `100%`、低倍率下限基准锁定及与按钮统一限位（1A）**：
     - 定义纯计算 helper `compute_lightbox_fit_scale(vp_w, vp_h, logical_w, logical_h) -> f32`（返回 `sx.min(sy).clamp(LIGHTBOX_FIT_MIN_SCALE, 1.0)`）与 `effective_manual_min_scale(&self, current_fit_scale: f32) -> f32`：
       - `self.fit_mode == true` 时返回 `current_fit_scale.min(ZOOM_MIN_SCALE)`；
       - `self.fit_mode == false` 时返回 `self.manual_min_scale.min(current_fit_scale).min(ZOOM_MIN_SCALE)`（**绝不随当前 `self.scale` 上移**）；
     - `MermaidLightboxState::effective_scale` 在 `fit_mode == true` 时直接返回 `current_fit_scale`（中小图表锁定 `100%` 不自动放大字号；超长/超宽大图即使所需倍率低于 `25%` 也能完整缩小展示，例如 `960×540` 画布打开 `2000×3000` 图表时精准缩至 `18%`，零裁切）；在 `fit_mode == false` 时返回 `self.scale.clamp(self.effective_manual_min_scale(current_fit_scale), ZOOM_MAX_SCALE)`；
     - 画布视口尺寸优先使用 `canvas` prepaint 实测的真实 `canvas_bounds`（首帧未测前回退估算 `(card_w - 32.0).max(200.0)` × `(card_h - 80.0).max(200.0)`）；当 `canvas` prepaint 观测到 `canvas_bounds` 尺寸变化 `> 1.0px` 时，同步重算新 `(vp_w, vp_h)` 与 `(disp_w, disp_h)` 并就地执行 `clamp_pan` 回写持久化 `lb.pan_x`/`lb.pan_y`，再触发 `window.refresh()`；
     - 顶栏百分比读数改按 `eff_pct = (eff_scale * 100.0).round().clamp(1.0, ZOOM_MAX_PCT as f32) as u16`（如实显示 `Fit · 18%`），不再向上夹紧至 `25%`；
     - **进入手动缩放与按钮/滚轮统一限位**：
       - 由 `Fit` 首次进入手动缩放（`fit_mode: true -> false`，无论 `⌘/Ctrl + 滚轮` 还是 `+` 按钮触发）或点击 `1:1`（置 `scale = 1.0, pan_x = 0.0, pan_y = 0.0`）时，一次性锁定 `self.manual_min_scale = current_fit_scale.min(ZOOM_MIN_SCALE)`（例如在 `18% Fit` 下锁定为 `0.18`）；点击 `Fit` 重置 `fit_mode = true; manual_min_scale = ZOOM_MIN_SCALE; pan_x = 0.0; pan_y = 0.0`；
       - `⌘/Ctrl + 滚轮` 传入 `min_scale = manual_min`（`eff_min = lightbox.effective_manual_min_scale(current_fit_scale)`），使 `18%` 基础上向上滚至 `19%`/`22%` 后，向下反向滚轮可平滑回缩至 `18%` 且指针锚点保持稳定；
       - `-` 按钮在 `eff_scale <= manual_min + 0.001` 时禁用；启用时按 `step_zoom_out_scale(eff_scale, manual_min)` 选取 `ZOOM_STEPS`（`25..=400`）中最大且严格小于 `eff_scale - 0.005` 的档位，无匹配时精准回落到 `manual_min`（例如在 `manual_min = 0.18` 下从 `22%`/`25%` 点击 `-` 回到 `18%` 后禁用；常规图 `fit_scale >= 25%` 时 `manual_min = 0.25`，在 `25%` 禁用）；
       - `+` 按钮按 `step_zoom_in_scale(eff_scale)` 选取 `ZOOM_STEPS` 中最小且严格大于 `eff_scale + 0.005` 的档位（如 `18%`/`22% -> 25%`），并保持当前 `manual_min` 不变。
   - **修复 `card.occlude()` 截断父级命中导致的拖拽失效与松手粘手**：
     - 移除内层 `card` 上的 `.occlude()`（仅保留全屏外层 `backdrop` 的 `.occlude()` 阻断底层页面事件穿透，同时保留 `card.on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())` 防止点击卡片内部关闭弹层）；
     - 在 `backdrop` 上**常驻挂载**（不依赖条件 `.when(dragging, ...)` 避免首帧漏接）`.on_mouse_move(...)`、`.on_mouse_up(MouseButton::Left, ...)` 与 `.on_mouse_up_out(MouseButton::Left, ...)`：当 `lb.dragging == true` 时，`on_mouse_move` 先检 `!event.dragging()` 兜底结束拖拽，否则累加位移动量并调用 `clamp_pan`；`on_mouse_up` 与 `on_mouse_up_out` 无条件结束拖拽清空 `drag_last_pos`，确保光标在画布、工具栏、遮罩区甚至移出窗口松手时均可靠复位不粘手。
   - **平移边界钳位（`clamp_pan`）与窗口/尺寸变化自动重钳位**：
     - 以 `margin_x = 80.0_f32.min(disp_w * 0.5).min(vp_w * 0.5)`、`limit_x = ((disp_w + vp_w) * 0.5 - margin_x).max(0.0)`（Y 轴对称）将 `(pan_x, pan_y)` 钳位在 `[-limit_x, limit_x] × [-limit_y, limit_y]`，保证任意缩放下均保留图表可拾取区域不拖飞；
     - **渲染期强制钳位与 `canvas_bounds` 变更回写双保险**：`render_mermaid_lightbox_overlay` 算得 `(vp_w, vp_h)` 与 `(disp_w, disp_h)` 后，**严禁直接将未钳位 `lightbox.pan_x`/`lightbox.pan_y` 传入 `img(image).left/top`**，必须先计算 `(clamped_pan_x, clamped_pan_y) = clamp_pan(lightbox.pan_x, lightbox.pan_y, disp_w, disp_h, vp_w, vp_h)` 用于渲染定位及拖拽/缩放 `old_pan` 基准；同时 `canvas` prepaint 在实测视口变化时同步按新 `(vp_w, vp_h)`/`(disp_w, disp_h)` 将 `lb.pan_x`/`lb.pan_y` 原地 `clamp_pan` 写回状态后再刷新（确保将 `200px` 宽图在 `1200px` 视口平移至 `620px` 边缘后缩窗至 `600px`，无需拖动或滚轮即可自动收敛至 `320px` 合法范围并保留可拾取区域）。
   - **鼠标指针锚点缩放与无修饰键滚轮平移（3A）**：
     - 借助 `canvas` prepaint 记录的 `canvas_bounds` 计算画布中心 `(cx_vp, cy_vp)` 与视口尺寸 `(vp_w, vp_h)`；
     - 当 `event.modifiers.platform || event.modifiers.control` 时，以 `(clamped_pan_x, clamped_pan_y)` 为 `(old_pan_x, old_pan_y)` 计算指针相对中心 `(rel_x, rel_y) = (event.position.x - cx_vp, event.position.y - cy_vp)` 与 `ratio = new_scale / old_scale`，同步更新 `pan_x = rel_x - (rel_x - old_pan_x) * ratio`、`pan_y = rel_y - (rel_y - old_pan_y) * ratio` 后调用 `clamp_pan`（工具栏 `+`/`-` 按钮按 `rel = (0, 0)` 视口中心同步缩放并钳位）；
     - 当未按 `⌘/Ctrl` 修饰键直接双指/滚轮滑动时，读取 `(dx, dy) = scroll_delta_xy(event)` 在 `(clamped_pan_x, clamped_pan_y)` 基础上叠加并调用 `clamp_pan`，同时更新顶栏操作提示为 `"左键拖拽/滚轮平移 · ⌘/Ctrl + 滚轮缩放 · Esc 关闭"`。

4. **Markdown 内联卡片实例级隔离、`60%..=100%` 有界 `Fit` 与左键拖拽平移（2A）（`mermaid_plugin.rs`、`main.rs`、`code_view.rs`、`modals.rs`、`plugin_view.rs`、`board/bugs_view.rs`）**：
   - **共享内容缓存与隔离实例态分离**：
     - `MERMAID_SVG_CACHE`（`(source_hash, is_dark)`）与 `MERMAID_RASTER_CACHE`（`(source_hash, is_dark, scale_bucket_pct)`）继续全局共享，保证同源码图表零重复解析和栅格化；
     - 为彻底区分（a）同一 Markdown 文档中的多份源码完全相同的 Mermaid 块、（b）同一宿主类别下不同宽度并发面板（如 `plugin_view.rs` 多 `UiNode::Markdown` 节点）、（c）多窗口打开同一文档，严格按四元组 `(window_id, host_id, doc_byte_offset, source_hash)` 生成 64 位唯一实例键 `instance_key`：
       1. `MermaidDiagramData` 新增 `doc_byte_offset: usize`，在 `MermaidPlugin::parse` 中按 `cx.offset() + code.position.as_ref().map(|p| p.start.offset).unwrap_or(0)` 纯函数确定性计算；
       2. `MermaidPlugin` 新增实例级宿主标识 `host_id: SharedString`（提供 `MermaidPlugin::new_for_host(is_dark: bool, host_id: impl Into<SharedString>)`，原 `MermaidPlugin::new(is_dark)` 默认 `"default"`），在 4 处宿主调用点复用各自已有实例级 `TextView` ID：
          - `code_view.rs:3499-3503`（`render_rich_doc_preview` 覆盖 `doc-preview-*`/`board-req-proposal-md-*`/`board-req-disc-md-*`/`design-doc-preview-*`）：传入 `elem_id.clone()`；
          - `plugin_view.rs:260-266`：传入 `SharedString::from(format!("plugin-md-{panel_id}-{cur_id}"))`；
          - `board/bugs_view.rs:1870-1875`：传入 `SharedString::from(format!("bug-doc-md-{ws_id}-{bug_id}"))`；
          - `modals.rs:11112-11119`：传入 `SharedString::from(format!("{prefix}-md-preview"))`；
       3. `MermaidPlugin::render` 读取 `window_id = window.window_handle().window_id()`，构造 `instance_key = hash_instance_key(window_id, self.host_id.as_ref(), data.doc_byte_offset, source_hash)`；
       4. `MERMAID_VIEW_STATES`、`MERMAID_CONTAINER_WIDTHS`、`MERMAID_INLINE_SCROLL_HANDLES`、`InlineMermaidDrag.instance_key` 与 6 处 GPUI `ElementId`（`mermaid-zoom-out-{instance_key:x}` / `mermaid-zoom-in-{instance_key:x}` / `mermaid-fit-{instance_key:x}` / `mermaid-one-to-one-{instance_key:x}` / `mermaid-fullscreen-{instance_key:x}` / `mermaid-view-{instance_key:x}`）全部改用 `instance_key`。
   - 将内联卡片 `Fit` 下限由 `0.25` 提升为 `INLINE_FIT_MIN_SCALE: f32 = 0.60`（区间 `0.60..=1.0`）；首次渲染若当前 `instance_key` 尚无实测宽度，仅按 `host_width_key = hash((window_id, self.host_id.as_ref()))` 复用同窗口同一宿主实例的最近一次实测容器宽（再回退视口估算宽度），消除首帧先 `100%` 后突缩且绝不跨不同插件面板或跨窗口互相覆写触发 `window.refresh()` 抖动。
   - **内联卡片左键拖拽平移**：由于 `gpui_pre::ScrollHandle` 内部为 `Rc<RefCell<...>>`（`!Send`），在 UI 线程通过 `thread_local!` 维护 `MERMAID_INLINE_SCROLL_HANDLES: RefCell<HashMap<u64, ScrollHandle>>`（按 `instance_key` 存储、按上限淘汰防泄漏）与 `MERMAID_INLINE_DRAG_STATE: RefCell<Option<InlineMermaidDrag>>`；在 `.overflow_scroll()` 容器绑定 `.track_scroll(&scroll_handle)`：
     - 仅当内容溢出可滚（`max_offset.x > px(0.5) || max_offset.y > px(0.5)`）时展示 `OpenHand`/`ClosedHand` 光标，左键 `on_mouse_down` 记录起点、`instance_key` 并 `stop_propagation`；
     - 拖拽移动按 GPUI 滚轴符号约定（`offset <= 0`，范围 `[-max_offset, 0]`）更新 `new_x = (cur.x + dx).clamp(-max.x, px(0.0))`、`new_y = (cur.y + dy).clamp(-max.y, px(0.0))` 并调用 `scroll_handle.set_offset(...)` + `window.refresh()`；
     - 在容器挂 `on_mouse_move` / `on_mouse_up(MouseButton::Left)` / `on_mouse_up_out(MouseButton::Left)`，并在 `main.rs:610-644` 窗口级 `on_mouse_move` / `on_mouse_up` 同步调用 `mermaid_plugin::handle_inline_mermaid_mouse_move(ev, window)` 与 `mermaid_plugin::end_inline_mermaid_drag(window)` 作为移出卡片后持续拖拽与松手复位兜底；原滚动条与双指滚动浏览完全保留。

---

### 4.11 测试版勾选只读增量导入正式版工作区与会话（修订 7B：2A + 2C）

#### 4.11.1 关键结构与风味路径契约
| 归属模块 | 结构 / 函数 | 类型 / 签名 | 持久化 / 约束 | 说明 |
| :--- | :--- | :--- | :--- | :--- |
| `arbiter-workspace/lib.rs` | `arbiter_home_for_flavor` | `pub fn arbiter_home_for_flavor(flavor: AppFlavor) -> PathBuf` | 纯路径计算 | 返回对应风味默认目录（Unix `~/.arbiter` / `~/.arbiter-test`；Windows `%APPDATA%/arbiter` / `%APPDATA%/arbiter-test`），不受当前运行风味影响 |
| `arbiter-workspace/store.rs` | `ProjectStore::load_registry_readonly` | `pub fn load_registry_readonly(home: &Path) -> Result<Option<WorkspaceRegistry>>` | **严格零写入** | 纯只读读取 `projects.json` 与 `worktree-bases.json`，内存补齐 verbatim 前缀与 `base_branch`/`base_origin` 回填；源目录不存在 `projects.json` 返回 `Ok(None)`，**绝不创建目录或写回源文件** |
| `arbiter-swarm/flow.rs` | `CriticVerdict.suppress_auto_replan` | `#[serde(default, skip_serializing_if = "std::ops::Not::not")] pub suppress_auto_replan: bool` | 持久化于 `flows/*.json` | 仅标识本条 imported `Block` 裁决免于自动回流（`flow_critic_verdict` 新建裁决一律置 `false`）；不篡改 `auto_replan_last_key` |
| `arbiter-workspace/standard_import.rs` | `sanitize_imported_spec_flow_json` / `sanitize_imported_flow_overlay_json` | `pub fn sanitize_imported_*_json(raw: &[u8]) -> Result<Vec<u8>>` | **结构化 JSON 脱敏** | 严格对齐 `flow.rs` 真实字段：`spec_flow.json` 清 `role_bindings`/`critic_dispatch_counts_by_agent` 并强制置 `external_code_review = false`、`auto_critic_replan = false`；`flows/*.json` 保留 `design_critic_verdict`/`tasks[].history`/版本指纹/原 `auto_replan_last_key` 与未知兼容字段，清 `design_critic_dispatched_*`/`active_critic_dispatch`/`pending_auto_critic_key`/`auto_critic_last_key`/`tasks[].{assignee,reviewer,review_delivered}`（源基线快照缺失或不可复制且目标不存在时置 `proposal_baseline = null`），仅对导入 `Block` 写 `design_critic_verdict.suppress_auto_replan = true` |
| `arbiter-workspace/standard_import.rs` | `StandardImportProjectPreview` / `StandardImportScanResult` | `{ project_id: Uuid, name: String, root_path: PathBuf, workspace_count: usize, session_count: usize, already_imported: bool }` / `{ source_home: PathBuf, projects: Vec<StandardImportProjectPreview> }` | 纯内存预览 | `session_count` 统计勾选项目下全部有效历史 AI 会话去重计数；`already_imported` 仅提示已有同根项目（仍支持增量合并新增工作区与会话） |
| `arbiter-workspace/standard_import.rs` | `StandardImportReport` | `{ imported_projects, merged_projects, imported_workspaces, merged_workspaces, imported_sessions, skipped_duplicate_sessions, copied_spec_files, first_imported_default_workspace_id: Option<Uuid>, affected_workspace_ids: Vec<Uuid>, warnings: Vec<String> }` | 纯内存结果 | 返回精确统计、首个导入默认工作区 ID（供无活跃工作区时自动激活）与受影响目标 `WorkspaceId` 列表供 `SwarmHub` 失效磁盘缓存 |
| `arbiter-swarm/hub.rs` | `SwarmHub::invalidate_workspace_disk_caches` | `pub fn invalidate_workspace_disk_caches(&self, workspace_ids: &[Uuid])` | 纯内存刷新 | 清空指定工作区 `session_records`、`flow_config`、`flow_overlays` 内存缓存并调用 `notify_ui()`（**不主动将导入工作区写入 `dirty_spec_workspaces`**，避免测试版对与正式版共享的 worktree 自动派发），绝不干扰已有在线终端 |
| `arbiter-app/state.rs` | 测试版导入弹窗状态 | `show_import_standard_modal: bool`, `import_standard_preview: Option<StandardImportScanResult>`, `import_standard_selected: HashSet<Uuid>`, `import_standard_error: Option<String>`, `import_standard_busy: bool` | 纯内存 | 受 `is_test_flavor()` 独占启用；全量接入 `close_all_modals()`、`render_modals()` 与 `main.rs` 模态键盘/Esc 拦截 |

#### 4.11.2 纯只读扫描、增量幂等去重规则与热刷新闭环
1. **严格风味隔离与同目录自导入防护（2C）**：
   - `ArbiterApp` 仅在 `arbiter_workspace::is_test_flavor() == true` 时启用导入逻辑与 UI；`Standard` 正式版下：空态卡片严格保持 v6 方案 C 单按钮「导入项目」、侧栏顶栏不增图标、`文件` 菜单不注册 `ImportFromStandardFlavor`。
   - 入口执行前用 `canonicalize_clean(&standard_home) == canonicalize_clean(&current_home)` 校对（防测试时通过 `ARBITER_HOME` 指到同一目录）：命中直接报错拒绝自导入；随后通过 `ProjectStore::load_registry_readonly(&standard_home)` 只读扫描，绝不调用会写盘的 `ProjectStore::load_from_home`。
2. **项目、工作空间与 `worktree-bases.json` 幂等映射（严禁另建 `ProjectStore` 实例落盘）**：
   - **唯一运行中实例合并（`state.rs:2453, 3007-3044` 与 `store.rs:176-224`）**：`ArbiterApp` 内存中的 `self.project_store` 是全应用唯一真源，`ProjectStore::save()` 会整体覆写 `projects.json` 与 `worktree-bases.json`。导入服务函数 MUST 直接接收应用当前的 **`dst_store: &mut ProjectStore`** 原地合并并在最后调用 `dst_store.save()` 落盘——**严禁在 `standard_import.rs` 内另行 `load_from_home` 构造独立 `ProjectStore` 实例落盘**（否则侧栏内存不可见且会在下次任意保存时被抹除）；
   - **项目去重**：对所选 `src_project` 先计算规范化根路径 `canon_path = canonicalize_clean(&src_project.root_path)`（原路径不存在时回退归一化路径）。若测试版已存在相同路径项目则复用 `dst_pid`（保留测试版别名/自定义属性，补全缺失的 `spec_hub`/`discovered_repos`）；否则优先沿用 `src_project.id`（仅当目标 `registry` 中该 ID 已被其他项目占用时重新分配 `Uuid::new_v4()`）。
   - **工作空间映射与唯一「默认」虚拟空间**：
     - 若 `src_ws.is_default_virtual()`：强制映射至目标项目唯一默认虚拟空间（先调用 `dst_store.ensure_default_workspaces()` 确保存在并取得其 `dst_default_ws_id`），**严禁写入第二条默认虚拟空间**（同时记录首个导入项目的 `dst_default_ws_id` 至 `StandardImportReport.first_imported_default_workspace_id`）；
     - 物理工作空间按规范化 `path` 去重匹配，命名虚拟空间按 `(dst_pid, ws.name)` 精确匹配；未命中时优先保留未冲突 `src_ws.id`（含已从源 `worktree-bases.json` 回填的 `WorktreeSpec.mounted_repos[*].{base_branch, base_origin}`）克隆入目标，最后统一调用应用实例的 `dst_store.save()` 同步落盘 `projects.json` 与 `worktree-bases.json`。
3. **OpenSpec 结构化脱敏补缺与历史 AI 会话安全归并（禁拷 `terminals.json` 且禁写全局迁移标记）**：
   - **OpenSpec 结构化脱敏补缺（`spec_flow.json`、`flows/*.json` 与 `flows/<skey>-proposal-baseline.md`）**：**严禁逐字节原样复制 `*.json`**。仅在源为常规非符号链接文件（跳过 `flows/_scratch.json` 与含 `..`/软链条目）且目标对应文件尚不存在时（补缺不覆写测试版已有文件），先用 `serde_json::Value` 解析，并严格对齐 `crates/arbiter-swarm/src/flow.rs:517-566, 605-648, 717-790` 真实序列化 schema 执行脱敏（保留所有未知兼容字段）：
     - **`sanitize_imported_spec_flow_json`（对应 `WorkspaceFlowConfig` 序列化于 `spec_flow.json`）**：
       1. **保留**：`mode`、`spec_root`、`store_id`、`active_change`、`advance_mode`、`revision`、`amendments`、`change_id`、`team_preset`、`design_critic_enabled`、`max_auto_review_rounds`、`decisions`、`auto_mount_missing_repos`、`stage_agent_routes`、`flow_bind_gen`、`next_critic_dispatch_id`、`auto_critic_replan_max_rounds`；
       2. **清除与安全降级**：重置 `role_bindings` 为 `{ "planner": null, "implementers": [], "reviewer": null }`；清空 `critic_dispatch_counts_by_agent` 为 `{}`；**强制置 `external_code_review = false` 与 `auto_critic_replan = false`**（防止导入测试版后自动向与正式版共享的 worktree 发起代码互审或自动回流派发，需用户手动再开启）。
     - **`sanitize_imported_flow_overlay_json`（对应 `FlowRuntimeOverlay` 序列化于 `flows/<slug>.json`）**：
       1. **保留**：`next_scratch_id`、`checks`、`next_check_id`、`proposal_version`、`design_synced_version`、`design_revision`、`design_docs_sha256`、`tasks_synced_design_rev`、`proposal_baseline`（见下文快照正文处理）、`proposal_content_drifted`、`last_drift_alert_sha256`、`stage_history`、`design_critic_reviewed_version`、`design_critic_reviewed_design_rev`、`repo_scope_suggestions`、**`design_critic_verdict`**（真实裁决对象：`version`/`design_revision`/`outcome`/`summary`/`reporter`/`at`）、`validate_snapshot`、`bugs`、`next_bug_id`、`deliveries`、**`auto_replan_last_key`**（原样保留源已回流的 `[version, design_revision]` 幂等键，未回流源则保持 `null`/原值）、`auto_critic_replan_rounds`、`precheck_ignored_repos`、`precheck_ignored_migrated`；`tasks[]` 每项保留 `key`/`group`/`title`/`status`/`depends_on`/`note`/`review_rounds`/`updated_at`、**`history`**、`stop_hook_hint`/`revision`/`stale`/`findings`/`escalated`/`submitted_files`/`submitted_commits`/`base_head_commits`；
       2. **清除**：清空 `design_critic_dispatched_version = null`、`design_critic_dispatched_design_rev = null`（彻底消除 `state.rs:34201` 误判当前版本已派发，允许测试版发起新一轮挑刺）、清空 `design_critic_dispatched_agent = null`（消除 `hub.rs:12875` 源终端名校验拦截）、清空 `active_critic_dispatch = null`、`pending_auto_critic_key = null`、`auto_critic_last_key = null`；若旧样本残存 `design_sync_in_progress` 键则移除或置 `false`；对 `tasks[]` 每项仅清除 `assignee = null`、`reviewer = null`、`review_delivered = false`（完整保留 `tasks[].history`、`status`、`findings`）；
       3. **配套基线快照正文（`flows/<skey>-proposal-baseline.md`）处理**：`hub.rs:9443-9448` 与 `:9502-9521` 将正文快照读写在受限相对路径 `flows/<skey>-proposal-baseline.md`。补缺复制 `flows/<skey>.json` 时，若其 `proposal_baseline` 存在且 `snapshot_rel_path` 通过安全路径校验（相对 `flows/<skey>-proposal-baseline.md`，无 `..` 且非软链）且源快照为常规非符号链接文件、目标尚缺失，**一并复制该 `.md` 快照文件**；若源快照文件缺失或不可安全复制（且目标不存在），则在脱敏 JSON 中显式置 **`proposal_baseline = null`** 并记入 `warnings`（杜绝测试版打开基线对比误将整篇 `proposal.md` 显示为新增，或点「恢复基线」报「未找到快照文件」）；
       4. **按导入裁决实例抑制自动回流且不污染 `auto_replan_last_key`**：在 `crates/arbiter-swarm/src/flow.rs:824–834` 的 `CriticVerdict` 新增向后兼容字段 `#[serde(default, skip_serializing_if = "std::ops::Not::not")] pub suppress_auto_replan: bool`（同步在全仓 3 处字面量构造 `hub.rs:10460, 12893`、`state.rs:36511` 显式置 `false`）；`sanitize_imported_flow_overlay_json` **严禁伪造 `auto_replan_last_key = [verdict.version, overlay.design_revision]`**（保留源端已有或 `null` 的真实 `auto_replan_last_key` 幂等语义），而是当导入 `design_critic_verdict` 存在且 `outcome == "block"` 时，仅在该裁决对象内写入 **`suppress_auto_replan = true`**；同时在 `crates/arbiter-app/src/state.rs:34247–34251` `should_auto_replan_on_critic_block` 匹配条件中增加 **`&& !v.suppress_auto_replan`**。效果：当正式版源 `Block` 尚未触发自动回流时，导入测试版仅抑制该条历史导入裁决绝不自动派发回流（不消耗 `auto_critic_replan_rounds`）；当用户在测试版打开自动回流并对**同一 `(proposal_version, design_revision)`** 发起新一轮挑刺后，`flow_critic_verdict`（`hub.rs:12918`）以 `suppress_auto_replan = false` 的本地新 `CriticVerdict` 替换旧裁决，因未被伪造的 `auto_replan_last_key` 误伤，该本地新 `Block` 可按配置与轮次上限正常触发一次自动回流，而源端若原本已真实回流过该 `(ver, rev)` 则继续受保留的 `auto_replan_last_key` 幂等保护。
   - **历史 AI 会话双源抽取与强去重（严禁复制 `terminals.json`）**：
     - 严格对齐 `hub.rs:190-236` 真实 struct 字段：读取源 `workspaces/<src_ws_id>/sessions.json`（`WorkspaceSessionRecord`）全量历史记录，同时只读扫描源 `workspaces/<src_ws_id>/terminals.json`（`SavedTerminalEntry`）中 `provider_id != "shell"` 且 `session_id` 非空条目，按真实字段确定性映射为 `WorkspaceSessionRecord { provider_id: entry.provider_id, session_id, title: entry.session_title.clone().unwrap_or_default(), custom_title: entry.custom_title.clone(), auto_titled: entry.auto_titled, cwd: None, updated_at: entry.created_at_unix }`（`SavedTerminalEntry` 无 `updated_at`/`title`，`WorkspaceSessionRecord` 无 `model`/`effort`/`phase_tag`）；
     - 归并至目标 `workspaces/<dst_ws_id>/sessions.json`：按 `(provider_id, session_id)` 去重（缺失 `session_id` 时跳过，避免引入不可恢复幽灵条目）；命中目标已有记录时**保留目标 `custom_title`**、取较新 `updated_at` 并在目标标题为空时补全非空标题；
     - **统一显式禁止复制的运行态文件与全局标记**：绝不复制 `terminals.json`（防止在测试版自动拉起或抢占正式版同 `session_id` 终端）、`inboxes.json`、`run/`、`session-configs/`、`git_cache.json`、`updater*.json`、`last_run.json`、`cache/`、`prompts/`、`handoffs/`、`swarm-timeline.jsonl`、`flows/_scratch.json`；同时**严禁向测试版主目录写入全局 `~/.arbiter-test/sessions_v2_migrated`（区别于 `state.rs:14234` 的全局首迁标记）**，保证分批或部分项目增量导入不破坏测试版全局迁移状态。
   - **原地热刷新**：对全部 `affected_workspace_ids` 调用 `hub.invalidate_workspace_disk_caches(&report.affected_workspace_ids)`（不主动写入 `dirty_spec_workspaces`），重置 `app.rail_sessions_cache_hash = 0` 并调用 **`app.refresh_rail_spec_overview(cx)`**，若 `app.active_workspace_id.is_none()` 则自动激活 `report.first_imported_default_workspace_id`（优先默认工作区，回退首个受影响工作区）并触发 `cx.notify()`，实现无需重启的即时可用。
4. **测试版 UI 入口与弹窗交互（2C）**：
   - `workspace_rail.rs:578-606`（空态仅在 `is_test_flavor()` 追加次按钮 `empty-import-standard`「从正式版导入...」）、`workspace_rail.rs:159-213`（顶栏新增仅测试版可见导入按钮）与 `main.rs:2291-2302`（文件菜单 `ImportFromStandardFlavor`）；
   - 弹窗打开立即完成扫描并**默认全选**所有正式版项目，每行显示勾选框、项目名、截断路径、工作空间数与去重会话数（已有同根项目显示轻量「已存在 · 将合并」徽标），底部提供「全选 / 取消全选」「取消」「导入所选（N 个项目）」，支持用户取消零副作用关闭。

---

### 4.12 复用同阶段会话按阶段开关前置原生压缩（修订 7C：3A + 3C）

**方案前提依据（CLI 原生输入排队事实）**：
1. **`claude` 2.1.340（实测确认）**：`/compact` 压缩进行中输入新提示词并回车，界面显示 `Queued · ctrl+x ctrl+s to send now`，不会打断压缩，压缩结束后作为新一轮自动执行。
2. **`codex`（官方 PR #15259，本机 `0.175.0` 列入实机核验）**：自 v0.117.0 起，手动压缩期间提交的输入排队到压缩回合结束再执行。
3. **`agy` 1.5.27（默认 `Queued Messages = Queue`，列入实机核验）**：排队到当前轮结束（`/compact` 自身算一轮）；当用户配置为 `queuedMessages=send-immediately` 时除外（第二条会并入当前轮）。

> **开关默认口径（已确认）**：各阶段复用前压缩开关 `StageRouteSlot.pre_compact_on_reuse` 默认值为 **`false`（默认关闭）**（覆盖 `planning`、`critic`、`implement`；其中自动复用的 `code_review:<skey>` 归属 `critic` 槽位）。

#### 4.12.1 关键结构、持久化开关与桌面端入口
| 归属模块 | 结构 / 函数 / 字段 | 类型 / 默认值 | 持久化 | 说明 |
| :--- | :--- | :--- | :--- | :--- |
| `arbiter-plugin/provider.rs` | `CliProvider.compact_cmd` | `#[serde(default)] pub compact_cmd: Option<String>` | `providers/*.toml` | 仅在 `builtin_provider_files()` 为 **`claude.toml`、`codex.toml`、`agy.toml`** 内置 `compact_cmd = "/compact"`（**严禁修改内置 `codex.toml` 追加多余启动参数**）；**`gemini.toml`（`/compress`）与 `opencode.toml`（`/compact`）排队行为缺乏验证依据，内置保持 `None`（标明未验证 / 默认不压缩）**；`ensure_and_load_providers` 对存量 TOML 仅在 `!table.contains_key("compact_cmd")` 时回填内置命令，严格尊重用户显式配置的 `""`（禁用） |
| `arbiter-swarm/flow.rs` | `StageRouteSlot.pre_compact_on_reuse` | `#[serde(default)] pub pre_compact_on_reuse: bool`（默认 `false` 关闭） | `~/.arbiter/stage_agent_routes.json` & 工作区 `spec_flow.json`（`WorkspaceFlowConfig.stage_agent_routes`） | 按阶段独立控制是否开启复用前压缩，天然覆盖 **`planning` / `critic` / `implement`**（`StageSlot::ALL`），其中外部代码互审自动复用的 `code_review:<skey>` 终端归属 **`StageSlot::Critic`** 控制；沿用工作区无覆写即继承全局、一键「恢复全局」复位 `stage_agent_routes = None` 语义 |
| `arbiter-swarm/terminal.rs` | `ManagedTerminal::try_submit_pre_compact_if_idle(&self, compact_cmd: &str) -> bool` | 独立单行前置提交辅助 | 纯运行期行为 | ① 先校验 `let cmd = compact_cmd.trim()` 非空且 `!cmd.contains('\r') && !cmd.contains('\n')`（单行）；② 获取 `write_queue_lock`（严禁持锁外等待阻塞）；③ 在 `self.state` 锁内再次严格核验 `self.is_alive() && !self.draft_dirty_needs_manual_check.load(Ordering::Acquire) && !self.paste_submitting.load(Ordering::Acquire) && guard.state == AgentState::Idle && !guard.waiting_user_cooldown && guard.last_unsubmitted_keystroke_at.is_none() && guard.stop_idle_at.is_none_or(\|t\| t.elapsed() >= Duration::from_secs(1))`；④ 仅单次独立调用 `self.writer.write_bytes(format!("{cmd}\r").as_bytes())` 写入 `<cmd>\r`（绝不与提示词合并放进同段 bracketed paste），写入失败仅 `tracing::warn!` 返回 `false`，绝不置 `draft_dirty_needs_manual_check`、不抛错阻断、不回退提示词派发 |
| `arbiter-swarm/hub.rs` | `SwarmHub.compact_cmds_by_provider` / `set_provider_compact_cmds` / `deliver_or_enqueue_with_meta_locked(..., pre_compact_slot: Option<StageSlot>)` | `RwLock<HashMap<String, String>>` + 派发透传 | 纯内存查找表（真源在 `providers/*.toml` 与 `StageRouteSlot`） | 仅维护当前有效非空单行 `compact_cmd` 映射（配置保存/插件重载后即时调用 `set_provider_compact_cmds` 刷新）；`deliver_or_enqueue_with_meta_locked`（`hub.rs:3257–3393`）仅在命中直发窗口 `if can_inject_now` 且 `term.agent_state() == AgentState::Idle`（针对 `human_sender` 同步收紧为仅 `Idle` 时触发，**`Busy` / `Starting` / `WaitingApproval` 一律不发压缩命令**），并确认 `pre_compact_slot` 对应有效路由 `pre_compact_on_reuse == true`（直接在已持 `ws` 上按无锁配置读取，不重锁 `self.workspaces`）且 `compact_cmds_by_provider` 存在非空命令时，调用 `term.try_submit_pre_compact_if_idle(&cmd)`；无论返回 `true` 或 `false`，**紧接着直接走既有 `start_cancellable_inject_locked`（`hub.rs:3335`）或 `term.inject_bracketed_paste`（`hub.rs:3361`）发送提示词**，由 CLI 原生队列承接。非 `Idle` 时不压缩，直接按现有 `ws.inboxes` 排队，后续由 `try_dispatch_queued_message_locked`（`hub.rs:2993`，注入点 `:3207`）出队发送，不污染 `PendingMessage`。`enqueue_or_deliver_intercepted_reviews_locked`（`hub.rs:6793`）、`flow_submit_task_with_scope`（`:8104`）、`flow_deliver_code_review_for_change`（`:8511`）仅在由 `resolve_code_review_agent_locked` 自动复用在线 `code_review:<skey>` 时传 `Some(StageSlot::Critic)`（显式 `task.reviewer`/`preferred_reviewer` 或新建端传 `None`） |
| `arbiter-app/{state,modals,board/mod}.rs` | `StageTerminalResolution` / `toggle_global_stage_slot_pre_compact` / `toggle_ws_stage_slot_pre_compact` | `{ pub agent_name: String, pub newly_spawned: bool, pub reused_phase: bool }` | 持久化经 `StageAgentRoutes` | ① `resolve_stage_dispatch_terminal_inner` 及其全部封装（`state.rs:22358`）与 `resolve_board_dispatch_terminal`（`:22526`）统一返回 `StageTerminalResolution`，仅当命中 `StageDispatchTarget::ReusePhaseSession` 时置 `reused_phase = true`，并在调用 `dispatch_human_message` / `dispatch_system_message` 等复用派发入口时透传对应 `StageSlot`（`ExistingSession`、`SpawnNew` 置 `false` 传 `None`）；② **桌面端两处开关入口**：a) 全局 CLI/Agent 设置弹窗 `modals.rs:3532–3749` 每阶段行（规划 / 挑刺审查 / 实施）新增「复用前压缩」Toggle/Chip 按钮（触发 `toggle_global_stage_slot_pre_compact(slot)` 写入 `~/.arbiter/stage_agent_routes.json`）；b) 工作区看板顶栏阶段 Popover `board/mod.rs:978–1062` 新增各阶段「复用前压缩」独立覆写开关（触发 `toggle_ws_stage_slot_pre_compact(ws_id, slot)` 写入 `spec_flow.json`，点击「恢复全局」一并清回全局默认） |

#### 4.12.2 七条明确边界与实机验证要求
1. **仅在终端 `Idle` 时发送压缩命令**：
   - 当复用终端处于 `Busy`、`Starting` 或 `WaitingApproval` 时（包括 `human_sender` 在非 `Idle` 时点下派发，以及 `codex` 在任务进行中禁用 `/compact` 的场景），一律不发送压缩命令，完全走现有队列或派发逻辑；不会在运行中盲发斜杠命令污染输出或报错。
2. **压缩命令必须单行独立提交**：
   - 先独立调用 `self.writer.write_bytes(b"/compact\r")` 一次完整写入并释放临时状态，**严禁将压缩命令与业务提示词合并进同一次 `\x1b[200~...\x1b[201~` bracketed paste 或同一文本消息**；同时在构造 `inject_bracketed_paste`（200~500ms）或 `start_cancellable_inject_locked` 正文发送时保留独立写入边界，确保 CLI 将第一条识别为独立 `/compact` 命令回合并将第二条提示词放入原生输入队列（实机验证若快速连续写入在特定 PTY 下存在输入缓冲粘连风险，仅按需增加极短微秒级间隔或沿用现有串行 `write_queue_lock` 分次提交，绝不引入客户端状态机）。此外，自动审查走可取消注入路径（`start_cancellable_inject_locked`）时，若恰好在注入后约 `0.2s` 窗口内发生取消，而压缩界面的刷新动画导致屏幕无法恢复到注入前的样子，会按现有逻辑进入「草稿待人工确认」（`draft_dirty_needs_manual_check`）锁定；该情况概率极低，沿用现有顶部确认恢复方式即可。
3. **写入失败或 Provider 未声明压缩命令时不阻断、不弹错**：
   - 若 `compact_cmds_by_provider` 无对应 Provider 条目（或被用户设为 `""`），直接跳过；若 `try_submit_pre_compact_if_idle` 返回 `false`（如 `write_bytes` 报错、或持锁复核时状态刚好离开 `Idle`、或存在未提交草稿），仅记录诊断日志并直接发送业务提示词，绝不阻塞派发、不弹出错误提示条、不置 `draft_dirty_needs_manual_check`。
4. **压缩回合结束绝不当作任务完成（含 `claude`/`agy` Stop Hook 与 `codex` 短暂空闲行为边界）**：
   - **架构不变量**：`arbiter-swarm` 中任务完成（`Done`）、拦截入审（`Review`）与自动派审**仅由显式 `arbiter-ctl spec` 命令或磁盘 `tasks.md` 勾 `[x]` 写入触发**；`IpcRequest::NotifyState { state: AgentState::Idle }`（`hub.rs:4399–4428`）在后端仅更新 `term.set_explicit_state(Idle)`、启动 1 秒 `stop_idle_grace` 缓冲、以及置纯视觉提示 `stop_hook_hint = true`（一旦下一条提示词进入或下一次 `NotifyState { state: Busy }` 到达，经 `clear_stop_hook_hint_for_agent_locked` 自动清回 `false`），**从不把一次 `Idle` 回合当作任务完成或自动触发审查**。
   - **`claude` / `agy`（实测收窄 + 实机核验）**：本会话日志实测表明，`claude` 2.1.340 执行 `/compact` 时仅触发一次「忙碌」通知，压缩结束时不单独触发完成通知，完成通知仅在排队的业务提示词回答完后出现一次，因此 `claude` 压缩结束时不会被判为空闲；`agy`（1.5.27）仍须实机测试 `/compact` 结束时是否会触发 `Stop` Hook（发 `NotifyState(Idle)`）置终端为 `Idle`。若 `agy` 在压缩结束后（且业务提示词尚未让 CLI 切回 `Busy` 的短暂窗口内）发出 `Idle`：即便超过 1 秒缓冲引起工作区 `ws.inboxes` 中该终端后续排队消息提前出队注入，因 CLI 已支持输入排队且随后业务提示词接管执行会发 `Busy`（同时清除 `stop_hook_hint`），不会产生任务误判，须将 `agy` 实机观察到的 Stop Hook 行为及调度的可接受性结论明确记入 `test-plan.md` 与验收记录。
   - **`codex`（无 Stop Hook，本机 `0.175.0` 实机核验）**：`codex` 依赖输出静默 15s（无子进程）/ 30s（活跃子进程）判闲（见 §4.2.2 表）。正常压缩回合结束到已排队业务提示词开始执行的间隔通常为毫秒至秒级，远小于 15s/30s 静默窗口；若 `codex` 实际仍在执行任务而只是暂时无输出（被误判为空闲），此时发送的 `/compact` 会被 `codex` 拒绝并显示一行提示，后续提示词仍按现有方式送达，属可接受的降级；若回合切换瞬间极偶然短暂判为 `Idle`（若此刻调度器出队下一条排队消息，`codex` 原生队列仍可顺序承接，且从不触发任务完成），设计上判定可接受，并通过本机 `codex 0.175.0` 实机验证确认。
5. **`agy` `queuedMessages=send-immediately` 模式边界（必须实机核验）**：
   - `agy` 1.5.27 仅在默认 `Queued Messages = Queue` 时将第二条消息排队至 `/compact` 回合结束后执行；若用户在 `~/.agy` / `agy` 配置中启用了 `queuedMessages=send-immediately`，第二条消息会被并入 `/compact` 当前轮一并消费。须对 `agy` 默认 `Queue` 与 `send-immediately` 两种模式执行实机对比测试并记录结论（在启用 `send-immediately` 的环境中，建议关闭对应阶段 `pre_compact_on_reuse` 或置 `compact_cmd = ""`）。
6. **`gemini`（`/compress`）与 `opencode`（`/compact`）未验证默认不开启**：
   - 因二者压缩期间提交输入的排队行为目前缺少实证依据，本方案**严禁为 `gemini` 和 `opencode` 默认开启**——在 `builtin_provider_files()` 中保持 `compact_cmd = None` 并标注「排队行为未验证 · 默认不压缩」（若用户确需实验性启用，由用户自行在本地 Provider TOML 中显式声明并自担兼容性）。
7. **用户手动 `/compact` 与非复用路径完全不变**：
   - 用户直接在终端内输入 `/compact` 提交、下拉框手动指定 `ExistingSession`、显式指定 `task.reviewer`/`preferred_reviewer` 或新建 `SpawnNew` 会话，完全走原有终端路径，零拦截、零改写。

---

## 5. 边界条件与风险降级

| 场景 / 风险点 | 边界处理与降级策略 |
| :--- | :--- |
| 旧版 ad-hoc 升级到首个正式签名版 macOS 弹窗 | 仅从 ad-hoc 切换至正式证书的首个版本因 Designated Requirement 变更会弹一次系统确认，后续版本升级保持证书不变且 `updater.rs` 仅删 `com.apple.quarantine`、`tar.gz` 禁用 AppleDouble，保留离线公证票据与签名完整性；CI 无 Secrets 时自动降级 ad-hoc |
| 用户在 `~/Documents/<repo>` 显式打开个人仓库 | `is_protected_home_subdir` 严格校验 `parent == $HOME`，不会误拦子项目，仅在用户直接把 `$HOME` 当项目根时禁止盲扫直接受保护子目录 |
| `DeleteMethod::NsFileManager` 废纸篓无「放回原处」 | macOS 系统机制限制，属消除 Finder Automation 弹窗的已知权衡，仍完整移入废纸篓且不影响恢复拖拽 |
| 两层/三层审查提交窗口竞态、延迟回车取消清草稿与全部程序化 PTY 入口脏锁拦截 | 第一/二层队列与延迟 `\r` 提交窗口均绑定 `CodeReviewDeliveryIdentity`；可取消包统一单行落盘 + 基线快照；`is_explicit_cancel_input` 防方向键误取消；取消须先观测 `marker_observed_in_grid == true` 且 250ms 证实标记移除与快照恢复方回放 `deferred_user_inputs`，否则连同 `\r` 写失败统一丢弃延迟提交并置 `draft_dirty_needs_manual_check = true`；`inject_bracketed_paste*` 共用写边界及 `deliver_or_enqueue_locked`/`IpcRequest::Send`/`flush_pending_cooldown`/`force_deliver_next_queued`/调度器统一前置拦截（锁定时禁写 PTY、禁发 `\r`、不移除待投递消息，普通按键与一键重发禁绕过/清锁，仅人工顶部确认或重启解锁）；`on_before_submit` 对 `!id.is_auto` 豁免 `ws.circuit_broken` |
| 后台挑刺唯一派发锁定、改绑 `A→B→A`、同版/失败重派与半成品守卫 | `PersistedCriticDispatch`（`PendingCommit -> Committed -> Consumed`）+ `cfg.flow_bind_gen` + `next_critic_dispatch_id` + 每终端单调递增 `critic_dispatch_counts_by_agent` 持久化落盘；任何有过历史派发的终端后续重派（含失败/取消/已消费后重派）永久置 `require_explicit_dispatch_id = true` 禁裸命令；`flow_critic_verdict` 核验已提交/未消费/`agent_name`/`bind_gen`/显式 ID 后落盘 `Consumed` 拒收重启与 `A→B→A` 迟到重报；后台保留中止半成品定格与旧指纹升级 |
| Git 自定义 upstream、远端删分支未 prune、`FETCH_HEAD` 与快进 `autostash` | 单一 upstream 统一执行无参 `git fetch` 并解析 `<git_dir>/FETCH_HEAD` 唯一非 `not-for-merge` OID 作为合并/快进目标；`FETCH_HEAD` 无合法整合目标（如远端删分支未开 `fetch.prune`）时严禁复用过期 `@{u}`，直接回退 `git pull --no-edit` 保留原生报错；多 `branch.<cur>.merge` 保留原生 `pull`；快进与合并均透传有效 `--[no-]autostash` |
| 按需 AI 提交说明越权、FSMonitor/选集外过滤器触发与空选集防扩张 | 首条采集命令起全部通过 `run_git_readonly_isolated` 禁用 `core.fsmonitor`/`untrackedCache`/`hooksPath`/`diff.external` 与 optional locks；取消 `git status` 改用 `--cached --raw -M -z` 展开并前置 `check-attr filter`；`populate_selected_temp_index` 对 `effective_add_paths.is_empty()`（如只勾无 HEAD `AD`）直接跳过 `git add -A --` 防裸 `--` 扫全仓，部分提交沿用无可提交变更、AI 沿用本地初稿；`.git/` 零写入且仅准入官方签名 `codex` Seatbelt |
| 存量 `projects.json`、`sessions.json`、`flows/*.json`、CLI 挂载清理与改绑兼容 | `WorktreeSpec.ref_repos` 保留 `#[serde(default)]` 仅对原绑定 `change_slug` 一次性迁入 `FlowRuntimeOverlay.precheck_ignored_repos`，改绑新变更零串扰；`Hub::handle_repo_add` 与 `App::mount_sub_repos_batch` 双入口统一清理 `precheck_ignored_repos`；预检「挂载并生成」异步回调绑定 `(ws_id, spec_root, change_key, bind_gen)` 阻断处理中改绑续跑；`load_overlay_disk` 自动迁移存量 `Reference --pause`；`restore_saved_terminal` 原子同步恢复标题至 `sessions.json` |
| 模型配置存量兼容与探测失真降级（修订 1A+2A） | 旧版纯字符串 `models` 数组无损反序列化为 `ProviderModelEntry`（`label = None`）；单 Provider 可切为 `UserOnly` 完全阻断不靠谱探测；展示名未映射到合法真实模型 ID 时严禁注入 `--model`，搜索框回车仅选匹配项 |
| 无 Stop-Hook CLI 冷启动、出队失败与顶部强制重发保护（修订 3A） | `Starting` 态严禁因首帧横幅翻 `Busy`；`human_sender` 遵守冷启动就绪门禁；普通包出队报错自动 `push_front` 回滚重试至上限（不伪造 `"delivered"`），失效审查/挑刺包取消或报错条件回滚不留脏；25s 超时/熔断仅清理自动审查包，看板直发/`IpcRequest::Send`/`flush_pending_cooldown`/「一键立即发送」与底层 `inject_bracketed_paste*` 共用 `draft_dirty_needs_manual_check` 硬拦截（锁定时安全入队或保留队列不丢消息），就绪且解锁后走三阶段 `\r` 提交 |
| 挑刺自动回流次数解耦、并行交接包边界与工作区级会话隔离（修订 4B+4+5A） | `auto_critic_replan_max_rounds` 默认 `2` 次（`1..=10`）独立落盘；`write_handoff_packet` 区分已确认任务改动范围（`--files`/`--commits`）与共享工作区候选参考快照；`restore_saved_terminal` 仅对 `auto_titled` 按受信任前缀迁移或清 `None`，首次绑定与 `ReusePhase` 严格使用按 `WorkspaceId` 作用域 API 防跨工作区同名串台且保持 3 槽模型配置 |
| Mermaid 预览字号/栅格上限与全屏/内联拖拽防粘手（修订 6） | 深浅主题统一 `font_size = 14.0`；`render_mermaid_raster` 计入 `gpui-pre` 内置 `2.0` 倍率与 `< 25%` 栅格分档防撞 `8192px` 上限，且剥离根 `<svg>` `style="max-width: ..."`；全屏 `Fit` 基于实测 `canvas_bounds` 与 `LIGHTBOX_FIT_MIN_SCALE = 0.01` 完整展示超大图，进入手动模式锁定 `manual_min_scale` 不随帧上移并与按钮限位统一；移除 `card.occlude()` 保留 `backdrop.occlude()` + `on_mouse_up_out` 与 `!event.dragging()` 绝不粘手，渲染期及 `canvas_bounds` 尺寸变化均即时执行 `clamp_pan`（缩窗零操作仍保留可拾取区域）；内联卡片共享 SVG/栅格缓存并按 `(window_id, host_id, doc_byte_offset, source_hash)` 严格隔离 `ScrollHandle`/宽度/缩放态/`ElementId`，经 `main.rs` 窗口级松手兜底 |
| 移除「导入项目」中转弹窗后的取消、选择器报错与跨平台恢复（v6 方案 C） | 正常流程由空态单按钮「导入项目」、顶栏图标与系统菜单直接调用 `browse_root_project` 拉起系统原生目录选择器（macOS 支持 `⌘⇧G` 输路径，Windows/Linux 原生框支持地址栏输入）；用户取消（`Ok(Ok(None))` 或空路径）静默结束零导入副作用；平台选择器报错（`Ok(Err(err))`）或回调通道异常关闭（`Err(recv_err)`）严禁静默吞错，基于 `std::env::current_exe()` 生成含空格安全转义的可复制真实可执行命令（Unix POSIX 单引号；Windows 剥离 `\\?\` 后 PowerShell `& "..." "..."` 并附注 CMD 差异）通过常驻通知条（不 5 秒自动消失）保留原始错误原因、提供「复制命令」按钮并明确指引先正常退出当前 Arbiter 实例再执行（防止双进程并发覆写 `projects.json`），且启动参数 `initial_project` 导入成功优先激活目标项目、失败显式提示 |
| macOS `.dmg` 自更新镜像包禁跟符号链接与挂载异常残留（修订 7A） | `find_app_bundle_in_dir` 先检查根目录直属目标 `.app` 且严格使用 `fs::symlink_metadata` 跳过符号链接，完全免疫 `/Applications` 软链越界；`install_macos_app_bundle` 在 `.dmg`/`.tar.gz`/`.zip` 全部解压与挂载分支备份旧包之前强制通过独立 `ensure_bundle_inside_root` 校验 `src_app` 非符号链接、`canonicalize` 在挂载/解压根内且 `src_canon != target_canon && !src_canon.starts_with(&target_canon) && !target_canon.starts_with(&src_canon)`（同步拦截目标包内部/祖先自包含），校验失败提前中止；基于 `is_macos_mountpoint`（源与 `hdiutil info` 挂载点双方 `canonicalize` 并按末尾 `\t/dev/...` + `\t<mount_point>` 制表符切分防空格路径截断）区分普通残留目录与真实挂载点，`hdiutil detach` 后二次查验卸载状态，安装前挂点卸载失败报错中止（零 `remove_dir_all`），**安装成功后清理卸载失败仅记录告警并跳过清理而不回滚已安装新包** |
| 测试版仅从正式版导入时的风味越界、同目录误触发与双端会话/绑定冲突（修订 7B：2A+2C） | `is_test_flavor() == false` 下空态仅单按钮「导入项目」且 3 处导入入口与菜单完全不渲染、不注册；同目录直接拒绝自导入；使用纯只读 `load_registry_readonly` 加载 `~/.arbiter/` 零写入，并直接在应用当前唯一活跃 **`&mut ProjectStore` 实例上合并与保存**（严禁另建临时 `ProjectStore`）；`spec_flow.json`/`flows/*.json` 严格对齐 `flow.rs` 真实字段经 `sanitize_imported_*_json` 剥离 `role_bindings`/`critic_dispatch_counts_by_agent`/`design_critic_dispatched_version`/`design_critic_dispatched_design_rev`/`design_critic_dispatched_agent`/`active_critic_dispatch`/`pending_auto_critic_key`/`auto_critic_last_key`/`tasks[].{assignee,reviewer,review_delivered}` 并按配置强制 `external_code_review = false`、`auto_critic_replan = false`，保留 `design_critic_verdict`/`tasks[].history`/原 `auto_replan_last_key` 仅对导入 `Block` 写 `suppress_auto_replan = true`，并同步只读复制 `flows/<skey>-proposal-baseline.md`（缺失则将 `proposal_baseline` 置空）后调 `refresh_rail_spec_overview(cx)` 热刷新；严格映射 `SavedTerminalEntry` -> `WorkspaceSessionRecord`、禁写全局 `sessions_v2_migrated` 且统一禁止复制 `terminals.json`/`inboxes.json`/`run/`/`session-configs/`/`git_cache.json`/`updater*.json` 等运行态，并保留既有 `custom_title` |
| 复用同阶段会话/`tasks.md` 勾 `[x]` 自动复用按阶段开关前置压缩与原生排队边界（修订 7C：3A+3C） | 仅针对 `ReusePhaseSession` 与自动复用 `code_review:<skey>`（归属 `critic`）；按 `StageRouteSlot.pre_compact_on_reuse`（默认 `false` 关闭）控制，内置仅 `claude`/`codex`/`agy` 声明 `compact_cmd = "/compact"`（`gemini`/`opencode` 保持 `None` 未验证默认不压缩）；仅 `Idle` 时由 `try_submit_pre_compact_if_idle` 单行独立写入 `<cmd>\r`（失败仅告警直接发提示词不阻断不置脏锁），随后按既有 `inject_bracketed_paste` 路径注入业务提示词交由 CLI 原生队列排队；非 `Idle` 不发压缩命令走既有排队；压缩结束 `NotifyState(Idle)` 仅置 `1s` 缓冲与视觉提示不误判任务完成；`claude`/`agy` Stop Hook、`codex 0.175.0` 短暂空闲与 `agy queuedMessages=send-immediately` 并入行为均列入实机验证与降级说明；手动 `/compact`、选端及新建不变 |
| 分模块回滚策略 | 各子模块耦合度低：`deliver_ai_commit_auto` 与 `external_code_review` 默认 `false` 可一键关闭；`UserOnly` 模式可随时切回探测；`auto_critic_replan_max_rounds` 置 `None` 即回退全局默认 2 次；`REQUIREMENT_PHASE_TAG` 可单独回滚而不改 `stage_agent_routes.json`；Mermaid 预览交互改动集中于 `mermaid_plugin.rs` 与少量调用点，可独立回滚零持久化变更；macOS `.dmg` 校验独立于打包逻辑外可单独回滚；测试版数据导入严格隔离在 `is_test_flavor()` 与独立模块 `standard_import.rs` 对正式版零影响；前置压缩可通过桌面端关闭对应阶段 `pre_compact_on_reuse` 开关或对应 `<provider>.toml` 置 `compact_cmd = ""` 即时退回原逻辑 |
