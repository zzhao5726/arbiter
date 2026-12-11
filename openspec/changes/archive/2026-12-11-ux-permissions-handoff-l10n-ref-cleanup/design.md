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
| 修订 7B（2A+2C，rev7 收口） | 测试版勾选只读纯结构增量导入正式版项目与工作空间 | `is_test_flavor()` 专属空态/顶栏/文件菜单入口 + 默认全选轻量化弹窗（仅展示工作空间数并明确提示不导入会话及历史运行数据）+ 纯只读加载 `~/.arbiter/` + 幂等去重合并项目与工作空间（含 `worktree-bases.json`，新增工作区直接分配全新 `Uuid::new_v4()`，唯一默认虚拟空间 1:1 映射，**确认导入后绑定变更前严禁读取或写入 `sessions.json`/`terminals.json` 与 `spec_flow.json`/`flows/*.json`/基线快照/`bugs[].attachments`/`discoveries.json` 等工作区私有文件，禁写全局 `sessions_v2_migrated`**）+ 原地调用 `refresh_rail_spec_overview` 刷新左侧栏磁盘 `openspec/` 变更概览（看板在手动绑定变更后加载） | 新增规范 `test-flavor-data-import`、增量更新 `workspace-session-ui-simplification`，正式版零展示零侵入 |
| 修订 7C（3A+3C） | 复用同阶段会话按阶段开关前置原生压缩 | 为 `StageRouteSlot` 新增持久化 `pre_compact_on_reuse: bool` 开关（覆盖 `planning`/`critic`/`implement`，自动复用 `code_review` 归属 `critic`；默认关闭 `false`）及桌面端全局/工作区双层入口；`CliProvider` 新增 `compact_cmd: Option<String>`（仅内置 `claude`/`codex`/`agy` 设为 `"/compact"`，`gemini`/`opencode` 保持 `None` 未验证不默认开启）；仅在命中 `ReusePhaseSession`/自动复用 `code_review:<skey>`、开关开启、声明了 `compact_cmd` 且终端为 `Idle` 时，先单行独立提交 `<cmd>\r` 再直接按既有 `inject_bracketed_paste` 路径注入业务提示词交由 CLI 自行排队；非 `Idle` 不压缩、写入失败/未声明直接发提示词不阻断不弹错，手动 `/compact` 不变 | 增量更新 `board-stage-workflow-and-delivery` 与 `agent-collab-transparency-and-naming`，零客户端状态机与零 PTY Host 协议改动 |
| 修订 8（1A+2A+3A） | 检查更新弹窗防溢出与发布说明排版 | 统一更新弹窗默认尺寸 `720×580`（最小 `580×460`）；外框 `.p_4().gap_2p5()`（保持 `.overflow_hidden()` 不整体滚动）；顶栏拆精简标题+可截断版本徽章锁右侧控件；测试版去冗余静态需求线徽章并限宽截断选择器、正式版发布通道改双行可折行、状态行折行并精简为 `"发布于 "` + 紧凑北京时间（UTC+8）；发布说明剥离首行重复大标题、配置紧凑 `TextViewStyle` 与表格横向滚动（`Overflow::Scroll` + `table_cell` `WhiteSpace::Nowrap`）、采用 `.flex_1().min_h(px(0.))` 弹性占满并结合测试版列表响应式限高（`110px`/`72px`）保障收起 `≥ 180px`、展开底栏 100% 可见 | 增量更新 `workspace-session-ui-simplification`，纯前端 UI 尺寸与排版治理，零持久化 schema 变更 |
| 修订 9（1A+2A+3A+4A） | 正式版与测试版全链路数据目录与运行态硬隔离 | `HostedAttachConfig.arbiter_home` 去硬编码 + `arbiter_home()` 对端默认目录污染回退（含桌面首帧通知与 `self_check` 收口） + 区分旁路跨端清理 `ARBITER_*` 与同端自更新保留合法自定义 `ARBITER_HOME`；`LastRunRecord.flavor`（缺失即回填，冲突阻断窗含恢复指引）/ `ActiveIpcRecord.flavor`（`IpcFlavorMismatchError`）/ `IpcRequestEnvelope.client_flavor`（全仓显式构造，`IPC_ERR_FLAVOR_MISMATCH`）三道硬校验；`{{arbiter_ctl}}` 单条字面量 Hook 迁移（含 `merge_claude_user_prompt_submit_hook`）+ 平台渲染（Unix 优先 `ARBITER_CTL`、Windows Claude/Gemini 暂保）+ 全局 Agy 插件 5 态防覆盖（`plugin.json`/`hooks.json` 同写同跳）；导入新工作区全新 `Uuid::new_v4()`；7 处共享物理仓边界提示（1A）+ 条件化两行原生 CLI 会话删除警示（2A+4A）；OpenSpec `*_with_prompt_dir` 重载收口工作区 `prompts/` + 基于 `arbiter_home()` 的 LSP 路径文案 | 新增规范 `flavor-runtime-and-data-isolation`、增量更新 `test-flavor-data-import` |
| 修订 10（rev7：1A+2A） | 正式版与测试版导入完全隔离与会话禁导 | 确立正式版与测试版数据完全隔离：删除 `standard_import.rs` 全量会话扫描/合并与 `spec_flow.json`/`flows/*.json`/基线快照/`bugs[].attachments`/`discoveries.json` 复制脱敏链路及 `lib.rs` 对应重导出，收口为纯项目+工作空间+基准分支增量去重导入（新建工作区直接生成全新 `Uuid::new_v4()`，左侧栏刷新磁盘 `openspec/` 变更概览，看板绑定变更后读取）；保留「会话管理」按需发现原生 CLI 历史及两行条件化删除警示（2A），忽略旧版存量导入会话兼容处理 | 原地收敛 `test-flavor-data-import`、`flavor-runtime-and-data-isolation`、`design.md §4.11 & §4.14.4` 与 `tasks.md` |
| 修订 11（1A+2A+3A） | 长时间运行内存与显存生命周期治理 | Mermaid 实际输出单边 `≤ 3072px` + 总像素 `≤ 4M px`（`≤ 32MB`/张）+ 8 档（含 2× Retina 高倍）+ 按最终输出尺寸 `(source_hash, is_dark, out_w, out_h)` 建键 + `SvgSize::ExactSize` + 共享句柄 `MermaidRenderCache`（`24` 条/`128MB`）+ `ImageSource::Custom` + `MERMAID_HOST_INDEX` 按宿主清理；`Div::image_cache` 零额外布局盒双挂载根壳层与 `modals.rs` `deferred` 弹层 `BoundedLruImageCache`（`64` 条/`96MB`）+ 复用 `image = "0.25.10"` 后台下采样缩略图（EXIF 旋转 + Straight 非预乘 BGRA + 轻量 `<svg>` 尺寸解析 + `>= 1` 钳位）；所有 LRU 淘汰与无 `cx` 路径（`pending_image_evict_paths`）统一入 `pending_drop_images` 于下帧 `ArbiterApp::render` 首行 `cx.drop_image(..., Some(window))` 防同帧 `MetalAtlas` 覆写；活跃终端默认回滚 `30_000 -> 5_000`（同步 `terminal.rs:4878` 断言与 4 处 `PtyEventListener` 字面量），全仓 7 处 `active_workspace_id` 统一同步 + 后台建端/迁移补置 `backgrounded_at` + `sys.as_ref()` 外 15s 巡检锁外裁剪前后双检防 TOCTOU + 零嵌套锁 + Drop Guard + 锁内 `revision` 递增，零 PTY Host 协议改造 | 增量更新 `mermaid-preview-interaction`、新增 `runtime-memory-and-resource-lifecycle`、`design.md §4.10 & §4.15`、`test-plan.md §17` 与 `tasks.md` 分组 21 |
| 修订 12（Q1-A+Q2-A+Q3-A+Q4-A） | CLI 管理弹窗与全看板重复按钮/条幅全量去重治理 | CLI 管理弹窗顶栏「检测更新」联动检测 AI CLI 与 OpenSpec CLI、`updatable_cnt == 0` 隐藏「全部已是最新」、OpenSpec 卡片移「检测版本」且无更新隐藏常驻「升级」（缩为轻量 `RotateCw` 强制升级图标对齐 AI CLI）；「阶段协同设置」仅留全局默认挑刺自动回流步进器并移除独立推理强度下拉；全量清理看板 5 视图与终端区 P0（11 项）+ P1（9 项及 2 处顺带缺陷），保留 P2 跨级快捷入口与既有规范红线；测试版共享物理仓紧凑横幅上提收口至 `board/mod.rs` 顶栏下单点渲染 | 增量更新 `workspace-session-ui-simplification`、`board-stage-workflow-and-delivery`、`flavor-runtime-and-data-isolation`、`design.md §4.3 / §4.7 / §4.14.5 / §4.16`、`test-plan.md §18` 与 `tasks.md` 分组 22，纯前端 UI 收敛零持久化 schema 变更 |
| 修订 13A（Q1-A+Q2-A+Q3-A+Q4-A） | 左侧边栏目录级一键关闭打开中会话 | 工作空间行内轻量关闭图标 + 工作空间 `···` + 根项目 `···` 双层级入口；统一轻量确认弹窗按 `Idle`/`Exited` 默认勾选、运行中 `Busy`/`Starting`/`WaitingApproval` 默认不勾选；纯 Shell 同口径分组并提示无历史恢复；仅剩运行中默认禁点确认；保留 AI 会话历史、`Doing` 与 `Review` 任务统一释放回 `Todo`，重启后未恢复工作区混合已附着实时终端与未附着快照时仅精准剔除被关闭实时终端在 `saved_terminals` 的对应项而保留未附着快照；`SwarmHub::close_terminals_batch` 单锁单写盘批关闭并同步对齐 `close_terminal` 释放 `Review -> Todo` 及跨区焦点隔离；**`WorkspaceFlowConfig.next_review_dispatch_id` 与 `FlowTask.active_review_dispatch_id` 持久化当前有效审查投递（`allocate_and_persist_review_dispatch_id_locked` 先经 `try_save_flow_config_disk` 落盘再投递，失败绝不发送提示词），IPC 审查结论入口基于有效投递 Fail-Closed 裁决（拒收同名重提旧 ID、关外审/无自动投递及旧 CLI 裸命令），`load_overlay_disk`/`sanitize_overlay_reviewers_locked` 自动使存量无令牌 `Review` 投递失效并允许在线原审查端重新「派发独立审查」，保留桌面人工拍板** | 增量更新 `workspace-session-ui-simplification`、`design.md §4.17`、`test-plan.md §19` 与 `tasks.md` 分组 23，新增向前兼容 `#[serde(default)]` 字段 |
| 修订 13B（P1-A+P2-A+P3-A） | 并行开发收尾统一编译与原子即时逐条勾选 | 无论是否开启外部审查均禁止同仓并发 Subagent 执行仓库编译，由主 Agent 按业务子仓统一编译 1 次且默认跳过测试；新增 `IpcRequest::SpecDone`、`arbiter-ctl spec done <task-key> ["摘要"]` 与 `SwarmHub::flow_complete_task_direct`（三道硬守卫：禁外审模式、IPC 无条件拒 `[人工验收]` 保留桌面人工完成、禁 `AdvanceMode::Auto`）；**抽取共享 `apply_task_done_state_two_phase_locked` 统一 `spec done` 与 `spec reopen` 两方向暂存、两阶段落盘、失败补偿回滚、经共享 `merge_openspec_tasks_respecting_quarantine_locked` 接入全部直接合并入口（含 `sync_and_get_flow_tasks_inner` 与 `flow_sync_design_from_disk`）且持久化独立侧文件 `task_sync_quarantine.json` 实现跨重启可恢复对账隔离（仅 `spec done` / `spec reopen` / 桌面「重开待办」可清除隔离，`flow_approve_task`/`flow_manual_complete_task`/`flow_resolve_escalation` 命中隔离立即报错指引先恢复且零改动状态），并提供同进程可实时开启/解除的文件哨兵 `<ws_dir>/.debug-task-sync-fault`**；无外审每收汇报即时 `spec done`（编译失败 `spec reopen` 取消勾选并同步重开 `BugRecord.closed_by_direct_done` 缺陷）；**外审并发与 `hub.rs::flow_dispatch_group` 均统一按本次已派发就绪任务（当前波次）统一编译→提交/推进→解锁依赖后再进下一波次** | 增量更新 `board-stage-workflow-and-delivery`、`design.md §4.18`、`test-plan.md §19` 与 `tasks.md` 分组 23，同步更新 `openspec.rs` 既有单测断言与 `hub.rs::flow_dispatch_group` 提示词 |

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
12. **测试版（`Arbiter Test`）勾选只读纯结构增量导入正式版项目与工作空间（修订 7B + 修订 10：1A）**：
    - 严格以 `is_test_flavor()` 门控无项目空态次按钮、侧栏顶栏按钮与文件菜单入口（正式版零展示零修改，维持 v6 方案 C 空态单按钮「导入项目」）；提供默认全选轻量化弹窗（标题 `"从正式版导入项目与工作空间"`），仅展示正式版项目名、根路径与工作空间数（移除会话统计并展示不导入会话及历史运行数据提示）；纯只读读取 `~/.arbiter/`（禁调用写盘 `ProjectStore::load_from_home`，亦禁止写入全局 `~/.arbiter-test/sessions_v2_migrated`）在应用唯一活跃 `&mut ProjectStore` 上增量幂等去重合并项目与工作空间定义（含 `WorktreeSpec` 与 `worktree-bases.json`，唯一「默认」虚拟空间 1:1 映射，新建物理与命名虚拟工作区直接分配全新 `Uuid::new_v4()`）。
    - **彻底删除会话与工作区私有文件导入**：从 `standard_import.rs` 删除全部会话扫描/合并、`spec_flow.json`/`flows/*.json`/基线快照拷贝脱敏函数、`alloc_non_conflicting_ws_id`、以及死字段 `StandardImportReport.warnings`（同步精简 `lib.rs` 重导出并移除已无作用的 `SwarmHub::invalidate_workspace_disk_caches`；`CriticVerdict.suppress_auto_replan` 仅保留 `#[serde(default)]` 字段兼容历史反序列化而不新写）；导入流程**严禁读取或写入** `sessions.json`/`terminals.json`/`spec_flow.json`/`flows/*.json`/`flows/*-proposal-baseline.md`/`discoveries.json`/`bugs[].attachments`/`prompts/` 及运行态文件；导入后调用 `refresh_rail_spec_overview(cx)` 刷新左侧栏物理仓磁盘 `openspec/` 变更概览（看板在手动绑定变更后加载方案与任务进度），完成通知仅汇总项目与工作区计数。
13. **复用同阶段会话及自动复用代码审查端按阶段开关前置原生压缩（修订 7C：3A + 3C）**：
    - 为 `StageRouteSlot` 新增可持久化按阶段开关 `pre_compact_on_reuse: bool`（覆盖 `planning`/`critic`/`implement`，其中自动复用的 `code_review:<skey>` 归属 `critic` 槽位；沿用全局 `~/.arbiter/stage_agent_routes.json` 与工作区 `spec_flow.json` 双层配置并在桌面端提供全局弹窗与工作区 Popover 开关入口；**默认关闭（`false`）**）。
    - 基于 `claude` 2.1.340 实测（`/compact` 进行中提交文本显示 `Queued · ctrl+x ctrl+s to send now`，不打断压缩并在压缩结束后作为新一轮执行）、`codex` PR #15259（v0.117.0 起支持压缩期间输入排队至回合结束，本机 `0.175.0` 列入实机核验）与 `agy` 1.5.27（默认 `Queued Messages = Queue` 排队至当前轮结束，`/compact` 自身算一轮；`queuedMessages=send-immediately` 时除外），`CliProvider` 仅新增 `compact_cmd: Option<String>`（仅内置 `claude`/`codex`/`agy` 设为 `"/compact"`；`gemini`/`opencode` 排队无依据，默认保持 `None` 标明未验证不开启）。当 `ReusePhaseSession` 或自动复用在线 `code_review:<skey>` 派发命中时，仅当阶段开关开启、Provider 声明 `compact_cmd` 且终端严格处于 `AgentState::Idle` 时，通过 `try_submit_pre_compact_if_idle` 单行独立写入 `<cmd>\r`（绝不合入 bracketed paste），随即按既有 `inject_bracketed_paste`（`hub.rs:3207`/`3361` 或 `:3335`）正常发送提示词由 CLI 自行排队；非 `Idle`（`Busy`/`Starting`/`WaitingApproval`）不压缩按现有逻辑处理，写失败或未声明直接发提示词不阻断不弹错，压缩结束绝不当作任务完成，用户手动 `/compact`、手动 `ExistingSession`、显式 `task.reviewer` 与 `SpawnNew` 均不受影响。
14. **检查更新弹窗防溢出布局与发布说明排版治理（修订 8：1A + 2A + 3A）**：
    - 统一 `crates/arbiter-app/src/state.rs:3491`（`box_sizes.insert("updater", ...)`）与 `crates/arbiter-app/src/modals.rs:7703, 8935` 的更新弹窗默认尺寸为 `720×580`、最小拖拽尺寸为 `580×460`；外框 `modal-updater-card` 保持 `.overflow_hidden()` 不整体滚动，仅将间距由 `.p_5().gap_3()` 收紧为 `.p_4().gap_2p5()`；顶栏拆分为精简标题（`检查更新 · Arbiter` / `检查更新 · Arbiter Test`）与可截断圆角版本徽章 `modal-updater-version-badge`（悬停 `Tooltip` 查看完整版本与发布通道），锁定右侧「自动检查更新」「允许后台更新」与关闭按钮 `×` 绝不被挤压出窗。
    - 发布说明区新增 `strip_redundant_release_notes_heading` 自动剥离与状态条高度重复的首行 `## Arbiter ... 发布说明（...）`，通过紧凑 `TextViewStyle`（15/14/13/12.5px 标题阶梯 + `Overflow::Scroll` 表格 + `table_head`/`table_cell` `11.5px` 与 `WhiteSpace::Nowrap` 横向滚动，接口均以 `cargo check` 编译为准）与 `.text_size(px(12.5))` 避免宽表格窄列断字；`content_area` 双分支改为 `.flex_1().min_w(px(0.)).min_h(px(0.))`（空态/错误分支加独立纵向滚动），并配合「安装需求测试版」`list_box` 响应式 `max_h`（`h < 520.0` 时 `72px`，否则 `110px`），确保列表收起时自然 `≥ 180px` 无腰斩、列表展开时底栏 100% 完整可见。
    - 测试版去掉「当前跟踪需求线」静态蓝色徽章并改为限宽截断 `Button`（`.dropdown_caret(true)` 或同等箭头图标 + `.tooltip(...)`）与固定刷新按钮；正式版「发布通道」改双行布局（次行说明可折行）；版本状态行支持左侧折行，将原有 `modals.rs:8236` `"发布时间: {}"` 精简改为 `"发布于 {}"` 并用零依赖纯 Rust 函数 `format_updater_published_at` 将 ISO-8601 格式化为紧凑北京时间（UTC+8）`YYYY-MM-DD HH:MM`（同步复用至需求测试版列表项，悬停保留原始 ISO）；同步补齐隔离提示、安装包行、忙碌条、探测截断条、手工包卡片、折叠条「安装需求测试版」、测试版列表项、旁路安装条与底栏按钮组的全弹窗防溢出约束。
15. **正式版与测试版全链路数据目录与运行态硬隔离（修订 9：1A + 2A + 3A + 4A）**：
    - `HostedAttachConfig` 新增 `arbiter_home: PathBuf` 并由 `attach_all_live_host_terminals` 传入，`attach_hosted`/`resolve_prompts_dir` 消除 3 处 `.arbiter` 硬编码；`arbiter_home()` 与 `self_check` 对指向对端默认目录的 `ARBITER_HOME` 执行词法归一化命中、记录一次性告警与桌面首帧通知并回退；`updater.rs` 旁路跨端拉起剥离全部 `ARBITER_*`，同端自更新重启清理运行态变量并保留合法非对端 `ARBITER_HOME`。
    - `LastRunRecord.flavor`（缺省即自动回填，冲突阻断窗展示风味/路径及恢复指引）、`ActiveIpcRecord.flavor`（非瞬态 `IpcFlavorMismatchError`）与 `IpcRequestEnvelope.client_flavor`（全仓所有构造点显式填写，服务端返回 `IPC_ERR_FLAVOR_MISMATCH`）构成三道跨风味硬校验。
    - `claude.toml`/`gemini.toml` 通过 `{{arbiter_ctl}}` 共享常量 + 按单条 `command` 字面量迁移（含 `merge_claude_user_prompt_submit_hook`）+ `provider.rs:1199` 平台渲染（Unix 替换为 `"${ARBITER_CTL:-arbiter-ctl}"`，Windows 确认 Shell 前暂保 `arbiter-ctl`）；Windows Agy/Cursor 分支同步优先 `ARBITER_CTL`；全局 Agy 插件按 5 态矩阵严格同写同跳 `plugin.json` 与 `hooks.json`。
    - 测试版导入新建工作区直接生成全新 `Uuid::new_v4()`（完成通知仅汇总项目与工作区计数），**取消原 `bugs[].attachments` 与 `discoveries.json` 迁移及 `board_discovery_history` 重载逻辑（严禁复制任何正式版会话或工作区私有运行文件）**；在 7 处确定 UI 入口展示共享物理仓风险并引导切换独立 Worktree/测试分支；保留「会话管理」按需发现本机原生 CLI 历史调试能力，按 `supports_native_session_delete` 与非空 `session_id` 在两行布局内条件化展示删除底层原生 CLI 会话跨风味警示（2A）；OpenSpec 新增 `*_with_prompt_dir` 重载全面收口至工作区 `prompts/`，且 LSP 安装提示基于 `arbiter_home()` 动态生成展示路径。
16. **长时间运行内存与显存生命周期治理（修订 11：1A + 2A + 3A）**：
    - **Mermaid 实际像素双预算与共享有界 LRU 回收（1A）**：`mermaid_plugin.rs` 放弃 `ImageSource::Image`（规避绕过 `ImageCache` 写入全局无界 `App::assets`）与 `Image::from_bytes` 256 条全量清理，改用 `SvgRenderer::render_parsed(..., SvgSize::ExactSize(...))` + `ImageSource::Custom`（`in_flight` 去重、有界失败标记、窗口关闭 `Err` 清理）接入共享句柄 `MermaidRenderCache`（`24` 条 / `128 MB`），实施实际输出单边 `≤ 3072 px` 且总像素面积 `≤ 4M px`（单张 `≤ 32 MB`，`.floor().clamp(1.0, 3072.0)` 取整）、8 档分档（含 2× Retina 高倍）与按 `(source_hash, is_dark, out_w, out_h)` 建键；新增 `MERMAID_HOST_INDEX` 支持按 `host_id` 清理 Markdown Tab，补齐全部弹窗/工作区/项目清理路径并将淘汰/清理纹理统一入 `pending_drop_images` 于下帧 `ArbiterApp::render` 首行 `cx.drop_image(..., Some(window))`；`MERMAID_SVG_CACHE` 收口为 64 条 LRU 并预剥离 `max-width`。
    - **全应用 `Div::image_cache` 双挂载有界 LRU 与缩略图下采样（2A）**：使用零额外布局盒的 `Div::image_cache` 直接挂载于 `main.rs:606` 根壳层 `v_flex()` 与 `modals.rs:269` `deferred(div().image_cache(...).id("arbiter-modal-backdrop"))` 托管 `BoundedLruImageCache`（`64` 条 / `96 MB`，含异步完成字节对账与 `cx.observe_release` 兜底）；复用 `Cargo.lock` 既有 `image = "0.25.10"`（最小解码特性）在后台线程将 `18×18` / `144×90` 缩略图下采样至 `≤ 48×48` / `≤ 320×200`（EXIF 旋转 + Straight 非预乘 BGRA 仅 `swap(0, 2)`、轻量解析 `<svg>` 尺寸 + `>= 1` 钳位调 `SvgSize::ExactSize`、GIF 首帧、文件 `mtime/len` 键与有界坏图标记），通过共享 `ThumbnailCache` + `ImageSource::Custom` 适配 `render_rich_brief_editor` 等无 `&ArbiterApp` 视图；全部 LRU 淘汰与无 `cx` 入口（`close_all_modals`/`clear_transient_board_context`/`pending_image_evict_paths`）及文件删除路径统一入队并于下帧 `ArbiterApp::render` 首行释放 `MetalAtlas`（严禁在 `load`/`paint` 同步释放引起同帧丢图/错图）。
    - **多工作区终端回滚上限收敛与后台动态裁剪（3A，零 PTY Host 协议改造）**：`DEFAULT_SCROLLBACK_LINES` 由 `30_000` 降至 `5_000`（同步 `terminal.rs:4878` 单测与 4 处 `PtyEventListener` 构造点），复用既有 `ManagedTerminal::is_paste_submitting`；全仓 7 处 `active_workspace_id` 写入点统一同步至 `SwarmHub`，后台建端/跨区迁移及 15s 巡检自动补置 `backgrounded_at`；切离前台立即清空 `cached_snapshot`，`sys.as_ref()` 之外的 15s 巡检在释放 `workspaces` 锁后经前后 TOCTOU 双检（零嵌套锁）调用 `set_scrollback_limit(500)`（Drop Guard 保护 `suppress_title_events` 屏蔽 `Event::Title`、兼容 `ALT_SCREEN`、释放 `st` 锁前递增 `revision` 并同步 `evicted_lines` 与 `primary_history_before_alt`），切回前台恢复 `5_000` 上限。
17. **CLI 管理弹窗与全看板重复按钮/条幅全量去重治理（修订 12：Q1-A + Q2-A + Q3-A + Q4-A）**：
    - 顶栏「检测更新」联动检测 AI CLI 与 OpenSpec CLI，无更新时隐藏顶栏灰置「全部已是最新」与 OpenSpec 卡片独立「检测版本」/常驻「升级」（无更新缩为轻量 `RotateCw` 强制升级图标对齐 AI CLI，有更新展示「立即升级」）；「阶段协同设置」仅留全局默认挑刺回流上限步进器（移除同排工作区步进器）并移除独立推理强度下拉与外层重复模型编辑入口。
    - 全量清理看板 5 大视图与终端区 P0（11 项明确同屏重复按钮/冲突横幅/错位提示）与 P1（9 项重复摘要/胶囊/开关/双屏顶栏及 2 处顺带小缺陷），保留 P2 跨级快捷入口与既有规范红线。
    - 将测试版共享物理仓紧凑横幅由需求/方案/BUG 3 子视图上提收口至 `board/mod.rs` 顶栏下方单点渲染（覆盖全部 5 主 Tab 与未绑定态，写操作弹窗完整提示维持不变）。
18. **左侧边栏目录级一键关闭打开中会话与迟到审查拒收（修订 13A：Q1-A + Q2-A + Q3-A + Q4-A）**：
    - 在工作空间 `···` 菜单、有实时会话的工作空间行内（位于 `+` 与 `···` 之间）及根项目 `···` 菜单提供双层级关闭入口；统一轻量确认弹窗按 `Idle`/`Exited` 默认关闭、`Busy`/`Starting`/`WaitingApproval` 默认不勾选（纯 Shell 同口径分桶并附无历史恢复提示）；仅剩运行中会话时保持复选框未勾选并禁用确认按钮防误杀。
    - 新增 `SwarmHub::close_terminals_batch` 单锁单写盘批关闭仅销毁实时 `ws.terminals`（归属被关闭终端的 `Doing` 与 `Review` 任务统一释放回 `Todo`，保留 AI `sessions.json`/原生 CLI 历史；重启后未恢复工作区混合已附着实时终端与未附着快照时，仅精准剔除被关闭实时终端对应 `saved_terminals` 项而保留未附着快照；锁内二次状态复核防误杀），并修复 `ArbiterApp::close_terminal` 未校验 `active_workspace_id` 导致跨工作区误清活跃焦点/分屏布局与未同步 `ws_active_terminal_cache` 的缺陷。
    - 区分 IPC 审查结论入口与桌面进程内人工拍板入口：通过持久化 `WorkspaceFlowConfig.next_review_dispatch_id`（`allocate_and_persist_review_dispatch_id_locked` 先经 `try_save_flow_config_disk` 落盘再投递，失败绝不发送提示词）、`FlowTask.active_review_dispatch_id` 及 `IpcRequest::{SpecApprove, SpecReject, TaskUpdate}.review_dispatch_id` 判定当前有效审查投递；`load_overlay_disk` 与 `sanitize_overlay_reviewers_locked` 自动使升级前存量无令牌 `Review` 投递失效并允许在线原审查端重新「派发独立审查」；IPC 入口按 Fail-Closed 原则拒收取消回 `Todo` 迟到结论、同名审查人重提旧 ID 结论、无自动投递（含关闭 `external_code_review` 后 `reviewer = None`）以及旧 CLI 裸命令/无 ID `TaskUpdate`，桌面进程内 `flow_approve_task` / `flow_resolve_escalation` / `flow_manual_complete_task` 与人工打回入口完整保留。
19. **并行开发与分组派发就绪波次统一编译及两方向对称原子勾选（修订 13B：P1-A + P2-A + P3-A）**：
    - 在 `prepare_openspec_parallel_apply_dispatch_ex` 双分支及 `flow_dispatch_group` 均禁止同仓并发 Subagent 各自执行仓库级编译：并行无外审每收汇报即 `spec done`，全波次汇总后按子仓统一编译 1 次；并行有外审及 `flow_dispatch_group` 均**按本次已派发就绪任务（当前波次）**统一编译→`spec submit`（外审开）/即时 `spec done`（外审关）→置 `Done` 解锁组内下游依赖后再进下一波次。
    - 新增 `IpcRequest::SpecDone`、`arbiter-ctl spec done <task-key> ["完成摘要"]` 与 `SwarmHub::flow_complete_task_direct`（三道硬守卫：禁 `external_code_review`、IPC 无条件拒 `[人工验收]`、禁触发 `AdvanceMode::Auto`）；抽取共享 `apply_task_done_state_two_phase_locked` 使 `spec done` 与 `spec reopen` 对称采用两阶段原子落盘、失败补偿回滚，补偿亦失败时通过内存 `pending_task_sync_quarantine` 与独立持久化侧文件 `<ws_dir>/task_sync_quarantine.json` 经共享 `merge_openspec_tasks_respecting_quarantine_locked` 统一阻断全部直接合并入口（`sync_and_get_flow_tasks_inner` 与 `flow_sync_design_from_disk`）在显式恢复前误翻任务/历史/关联 Bug（支持跨重启自动加载恢复），明确**仅 `spec done` 与 `spec reopen`（含桌面「重开待办」）可清除隔离，桌面审批/人工完成命中隔离立即拦截并提示先恢复**，并在 `#[cfg(debug_assertions)]` 提供同进程可实时写入/删除的哨兵文件 `<ws_dir>/.debug-task-sync-fault` 故障点。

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
10. 不在正式版展示测试版数据导入入口，严禁在跨风味导入时读取或导入正式版任何历史会话（`sessions.json`/`terminals.json`）及工作区私有运行/看板/基线/附件/孵化数据（`spec_flow.json`/`flows/*.json`/基线快照/`bugs[].attachments`/`discoveries.json`/`prompts/`），也不复制磁盘业务代码仓库；不为排队行为未验证的 CLI（`gemini`/`opencode`）默认声明压缩命令，不引入客户端压缩状态机、正则完成检测或 PTY Host 协议变更，也不在非 `Idle` 终端、`ExistingSession` 手动指定、新建会话或终端内手打输入时触发自动压缩。
11. 不改动检查更新的网络请求超时策略、重试机制或 GitHub API 探测逻辑，仅治理更新弹窗尺寸、布局防溢出与发布说明排版（忽略截图中的网络超时报错）。
12. 不强制将测试版导入项目的业务 Git 仓或 Worktree 复制为独立磁盘物理副本，也不拆分或重构底层 AI CLI 的全局原生会话历史存储；测试版保留在「会话管理」按需发现本机原生 CLI 历史（配两行条件化删除警示），不为早期旧版导入存量会话提供兼容迁移或自动清理，通过隔离 Arbiter 自身全链路数据与运行态并向用户显式告知共享物理边界来防止误操作。
13. 不改动 `arbiter-pty-host` 协议、不引入后台已裁剪旧行的按需历史重放 RPC，也不新增单元测试类（仅同步更新受 `DEFAULT_SCROLLBACK_LINES` 收敛影响的既有 `terminal.rs:4878` 断言及因 `PtyEventListener` 新增 `suppress_title_events` 字段产生的 `terminal.rs:4786, 4886, 5167` 既有单测字面量，以保障 `--all-targets` 编译通过）。
14. 不移除 P2 跨级快捷入口（顶栏 `[···]` 跨级快捷动作、终端空态居中按钮、归档步骤 1「切回阶段交付」），不取消全局默认与工作区独立覆写双层配置能力，不改造业务状态机或跨阶段流转，不破坏既有顶栏 5 主 Tab、单行活跃派发条、离线 `Doing` 告警原文单测、历史过期结论 `stale_verdict_pill_label` 单测及破坏性二次确认。
15. 「一键关闭打开中会话」绝不删除 `sessions.json`、底层原生 CLI 会话历史文件或未恢复工作区的 `saved_terminals` 快照；不改变既有「多选 / 批量删除会话」语义，不提供跳过确认弹窗的静默强杀开关。
16. 并行开发与分组统一编译不改变外部审查正常通过/打回的业务流转规则（仅补齐 IPC 拒收已取消审查迟到结论、`spec reopen` 对称两阶段落盘及直完成缺陷同步重开闭环），不引入跨仓并行编译调度器，也不将测试命令纳入默认统一编译门禁（编译默认跳过测试）。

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
    B -->|"Mermaid 图表预览与交互 (修订 6 + 修订 11)"| J1["统一字号 14.0 + 输出单边<=3072px且面积<=4M + 8档ExactSize + 浮点平滑滚轮"]
    J1 --> J2["共享MermaidRenderCache(24条/128MB, 输出尺寸建键) + MERMAID_HOST_INDEX + 下帧首行drop_image"]
    B -->|"长时间运行内存与显存治理 (修订 11)"| Q1["Div::image_cache双挂载LRU(64条/96MB) + image 0.25.10缩略图(EXIF+Straight BGRA+轻量SVG解析) + pending_drop_images首帧回收"]
    Q1 --> Q2["终端默认回滚30k->5000; 7处同步+后台补置+sys外15s巡检双检裁500(ALT_SCREEN/DropGuard静音Title), 零PTY Host改造"]
    B -->|"导入根项目 (v6 方案 C)"| K1["空态单按钮 导入项目 / 顶栏图标 / 菜单 AddRootProject"]
    K1 --> K2{"browse_root_project 原生选择器结果"}
    K2 -->|"选定目录"| K3["import_root_project_path 导入项目"]
    K2 -->|"用户取消 / 空选择"| K4["静默返回 (零导入副作用，不报错误)"]
    K2 -->|"平台报错 / 通道中断"| K5["持久通知保留原始错误 + 基于 current_exe() 生成带引号可复制恢复命令 (先退出当前实例再执行)"]
    B -->|"macOS .dmg 自更新 (7A)"| L1["is_macos_mountpoint 判挂载清残留; find_app_bundle_in_dir 先检直属且 symlink_metadata 禁跟软链"]
    L1 -->|"校验 src_canon 在 mnt 内且不与 target_canon 互含"| L2["ditto 替换 Arbiter / Arbiter Test + 仅 detach 成功删空 mnt"]
    B -->|"测试版纯结构导入正式版 (7B+修订10)"| M1["仅 is_test_flavor() 开放入口 -> 纯只读扫描 ~/.arbiter/ 项目与工作空间 (禁读 sessions/spec_flow/discoveries)"]
    M1 -->|"Uuid::new_v4() + 基准分支幂等合并"| M2["禁写会话与私有文件 -> refresh_rail_spec_overview 刷新左侧栏磁盘 openspec/ 概览 (看板绑定后加载)"]
    B -->|"复用同阶段会话/自动复用 code_review:<skey> 前置压缩 (7C)"| N1{"ReusePhaseSession/自动复用code_review + 阶段开关开 + compact_cmd + 终端Idle?"}
    N1 -->|"命中 (claude/codex/agy)"| N2["单行独立写入 <cmd>+回车 (写错仅告警忽略) -> 走现有 inject_bracketed_paste 路径发送提示词交 CLI 排队"]
    N1 -->|"开关关闭 / 非Idle / gemini·opencode未验证 / ExistingSession / 手打"| N3["跳过压缩，完全按现有派发与入队逻辑执行 (不阻断、不弹错)"]
    B -->|"检查更新弹窗渲染与排版 (修订 8)"| O1["统一默认 720x580 / 最小 580x460 (.p_4().gap_2p5().overflow_hidden()); 顶栏精简标题+截断版本徽章锁右侧控件"]
    O1 --> O2["测试版去静态徽章限宽下拉 + 正式版双行通道 + 状态行折行与发布于北京时间(UTC+8); 发布说明首行去重+紧凑排版+表格横滚+弹性占满与测试列表限高(110/72px)保底栏完整可见"]
    B -->|"双风味并存与运行态硬隔离 (修订 9+10)"| P1["HostedAttachConfig 透传 arbiter_home + ARBITER_HOME 对端回退 + updater 剥离 ARBITER_* + 启动/IPC/请求三道 flavor 硬校验"]
    P1 --> P2["Hook 优先 ARBITER_CTL 与全局插件防降级 + 导入新 UUID(禁会话与私有文件) + 7 处共享仓与 2A 删原生会话提示 + 工作区 prompts 收口与 LSP 路径风味化"]
    B -->|"CLI 弹窗与全看板去重 (修订 12)"| R1["CLI 弹窗检测联动+隐藏无更新按钮+仅留全局回流步进器与内层模型/强度选择"]
    R1 --> R2["看板5视图+终端区 P0(11项)+P1(9项+2小缺陷)去重; 保留P2入口与既有红线"]
    R2 --> R3["测试版共享物理仓紧凑条上提 board/mod.rs 顶栏下单点渲染(弹窗完整提示不变)"]
    B -->|"左侧边栏目录级一键关闭打开中会话 (修订 13A)"| S1["工作空间行图标/菜单 & 项目菜单 -> 轻量确认弹窗(默认Idle+Exited, 运行中默认不勾, 仅运行中禁点确认)"]
    S1 --> S2["close_terminals_batch 仅关实时终端(Doing/Review退Todo, 未恢复区仅删已关项保未附着快照) + IPC 凭 active_review_dispatch_id Fail-Closed 裁决(保桌面拍板)"]
    B -->|"并行开发与分组就绪波次统一编译 + 对称原子勾选 (修订 13B)"| T1["并发Subagent禁跑仓库编译 -> 无外审每报单点 spec done / 有外审及 flow_dispatch_group 按本次已派发就绪波次统一编译推进"]
    T1 --> T2["spec done / spec reopen 共用两阶段落盘 + 补偿回滚 + 全合并入口与 task_sync_quarantine.json 跨重启隔离 + 同进程哨兵故障验收 + 直完成Bug同步重开"]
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

### 3.4 渲染纹理生命周期与后台终端回滚裁剪状态机

```mermaid
stateDiagram-v2
    [*] --> Active: "启动或新建 (max_scrollback=5000)"
    Active --> BackgroundGrace: "切离前台工作区 (立即清 cached_snapshot, 记录 backgrounded_at)"
    BackgroundGrace --> Active: "120s 内切回前台 (清 backgrounded_at, 保持 5000)"
    BackgroundGrace --> BackgroundTrimmed: "后台静默满 120s 且非 paste_submitting (set_scrollback_limit(500), 静音 Title, 累加 evicted_lines)"
    BackgroundTrimmed --> Active: "切回前台 (set_scrollback_limit(5000), 不重放已裁旧行)"
```

```mermaid
sequenceDiagram
    participant UI as "UI渲染层 (Div::image_cache 根壳层 / deferred 弹层)"
    participant Cache as "BoundedLruImageCache / MermaidRenderCache / ThumbnailCache"
    participant Worker as "background_executor"
    participant Frame as "下帧 ArbiterApp::render 首行"
    participant GPU as "GPUI Window / MetalAtlas"

    UI->>Cache: "请求图片(Resource) / Mermaid或缩略图(Custom, in_flight去重)"
    alt 缓存命中
        Cache-->>UI: "提升LRU顺序并返回 Arc<RenderImage>"
    else 缓存未命中
        Cache->>Worker: "后台 EXIF+Straight BGRA / 轻量SVG尺寸+ExactSize"
        Worker-->>Cache: "返回 RenderImage 并按 2*w*h*4 记账"
        Cache->>Cache: "超出条数或字节上限触发 LRU 淘汰 (禁同步 drop_image 防同帧覆写)"
        Cache->>Frame: "淘汰项压入 pending_drop_images 并触发 window.refresh()"
    end
    Note over UI,GPU: "关闭 Lightbox / 关大图弹窗 / 删文件 / 关图片或Markdown Tab / 切换工作区"
    UI->>Frame: "入队 pending_image_evict_paths 或 pending_drop_images"
    Frame->>GPU: "在新帧任意 paint_image 前持 Some(window) 统一 cx.drop_image 释放 MTLTexture"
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
3. **修订 12 增量收口索引**：在 3A 文案减噪基线上，修订 12 进一步完成 CLI 工具管理弹窗更新联动去重及看板 5 大视图与终端区 P0（11 项）/P1（9 项 + 2 处顺带缺陷）同屏重复按钮、冲突横幅与冗余摘要全量收口（详见 `§4.16`）。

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
   - `design_view.rs:1315-1344`「挑刺阻塞自动回流修订」控制条右侧：当 `auto_critic_replan == true` 时展示紧凑工作区级调节控件（`-` / `{n} 次`（若 `None` 轻提示跟随全局）/ `+` 及工作区覆写态「恢复全局」微按钮），**作为工作区独立覆写的唯一归属入口**；
   - `modals.rs` 全局「阶段协同设置」卡片**仅保留全局默认回流次数调节控件**（`1..=10`，默认 `2` 次；修订 12 移除原同排渲染的当前工作区步进器 `ws-replan-max-dec/inc/reset`，消除跨层级并排重复），遵守 `§4.3` 减噪口径无多余小字。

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
   - 演进至 `§4.15.1`（修订 11 预算收口）：此前通过 `Image::from_bytes(ImageFormat::Svg, ...)` + `MAX_RASTER_PIXEL_SIDE = 4096.0` + 19 档 `RASTER_BUCKETS` + 256 条 `HashMap::clear()` 的方案虽校正了部分 `2.0` 逻辑倍率，但因 `ImageSource::Image(Arc<Image>)` 直接写入全局无界 `App::assets` 绕过 `ImageCache`，且 `4096px` 经 GPUI 内部 `SMOOTH_SVG_SCALE_FACTOR = 2.0` 仍可生成 `8192px`（单张 CPU+GPU 超 `350 MB`）位图，本次统一收口为 `§4.15.1` 的 `SvgRenderer::render_parsed(..., SvgSize::ExactSize(...))`（无 `2.0` 叠加）+ 输出单边 `≤ 3072px` & 总像素 `≤ 4M px` 双预算 + 8 档分档（含 2× Retina 高倍）+ 按最终输出尺寸 `(source_hash, is_dark, out_w, out_h)` 建键的共享 `ImageSource::Custom` 有界 LRU（`24` 条 / `128 MB`）+ `MERMAID_HOST_INDEX` 按宿主清理与下帧首行 `cx.drop_image`；既有 `MERMAID_BASE_FONT_SIZE = 14.0`、剥离 `max-width`、全屏解耦 `Fit`、指针锚点缩放、拖拽边界钳位与四元组隔离不变量全部原样保留。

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

### 4.11 测试版勾选只读增量导入正式版项目与工作空间（修订 7B + 修订 10：纯结构隔离导入）

#### 4.11.1 关键结构与风味路径契约
| 归属模块 | 结构 / 函数 | 类型 / 签名 | 持久化 / 约束 | 说明 |
| :--- | :--- | :--- | :--- | :--- |
| `arbiter-workspace/lib.rs` | `arbiter_home_for_flavor` | `pub fn arbiter_home_for_flavor(flavor: AppFlavor) -> PathBuf` | 纯路径计算 | 返回对应风味默认目录（Unix `~/.arbiter` / `~/.arbiter-test`；Windows `%APPDATA%/arbiter` / `%APPDATA%/arbiter-test`），不受当前运行风味影响 |
| `arbiter-workspace/store.rs` | `ProjectStore::load_registry_readonly` | `pub fn load_registry_readonly(home: &Path) -> Result<Option<WorkspaceRegistry>>` | **严格零写入** | 纯只读读取 `projects.json` 与 `worktree-bases.json`，内存补齐 verbatim 前缀与 `base_branch`/`base_origin` 回填；源目录不存在 `projects.json` 返回 `Ok(None)`，**绝不创建目录或写回源文件** |
| `arbiter-swarm/flow.rs` | `CriticVerdict.suppress_auto_replan` | `#[serde(default, skip_serializing_if = "std::ops::Not::not")] pub suppress_auto_replan: bool` | 历史兼容只读字段 | 仅保留 `#[serde(default)]` 字段兼容既有测试版磁盘反序列化；修订 10 起 `standard_import.rs` **不再读取/拷贝/写入** `flows/*.json`，`flow_critic_verdict` 等生产写路径恒置 `false` |
| `arbiter-workspace/standard_import.rs` | `StandardImportProjectPreview` / `StandardImportScanResult` | `{ project_id: Uuid, name: String, root_path: PathBuf, workspace_count: usize, already_imported: bool }` / `{ source_home: PathBuf, projects: Vec<StandardImportProjectPreview> }` | 纯内存预览 | 按 rev7 1A **彻底移除 `session_count` 字段**；仅展示工作空间数量与 `already_imported` 提示 |
| `arbiter-workspace/standard_import.rs` | `StandardImportReport` | `{ imported_projects, merged_projects, imported_workspaces, merged_workspaces, first_imported_default_workspace_id: Option<Uuid>, affected_workspace_ids: Vec<Uuid> }` | 纯内存结果 | 按 rev7 1A **彻底移除 `imported_sessions` / `skipped_duplicate_sessions` / `copied_spec_files` / `warnings` 死字段**；返回项目/工作区计数、首个导入默认工作区 ID 与受影响目标 `WorkspaceId` 列表 |
| `arbiter-app/state.rs` | 测试版导入弹窗状态 | `show_import_standard_modal: bool`, `import_standard_preview: Option<StandardImportScanResult>`, `import_standard_selected: HashSet<Uuid>`, `import_standard_error: Option<String>`, `import_standard_busy: bool` | 纯内存 | 受 `is_test_flavor()` 独占启用；全量接入 `close_all_modals()`、`render_modals()` 与 `main.rs` 模态键盘/Esc 拦截 |

#### 4.11.2 纯只读扫描、纯结构幂等合并与彻底隔离红线
1. **严格风味隔离与同目录自导入防护（2C）**：
   - `ArbiterApp` 仅在 `arbiter_workspace::is_test_flavor() == true` 时启用导入逻辑与 UI；`Standard` 正式版下：空态卡片严格保持 v6 方案 C 单按钮「导入项目」、侧栏顶栏不增图标、`文件` 菜单不注册 `ImportFromStandardFlavor`。
   - 入口执行前复用提升至 `arbiter-workspace/src/lib.rs` 的 `normalize_compare_path`（`canonicalize_clean` 失败时词法归一化、Windows 忽略大小写）执行 `ensure_distinct_homes`：作为库级纵深防线在 `scan_standard_flavor_for_import` 与 `import_selected_from_standard` 入口直接报错拒绝同规范化路径自导入（可通过静态核查两处入口守卫确认；桌面端把 `ARBITER_HOME` 指到正式版目录含软链/别名由 `arbiter_home()` 的 `sanitize_custom_arbiter_home_env()` 提前自动回退）；随后通过 `ProjectStore::load_registry_readonly(&standard_home)` 只读扫描，绝不调用会写盘的 `ProjectStore::load_from_home`。
2. **项目、工作空间与 `worktree-bases.json` 纯结构幂等合并（严禁另建 `ProjectStore` 实例落盘）**：
   - **唯一运行中实例合并（`state.rs:2461 ArbiterApp.store` 与 `store.rs:158 ProjectStore::save`）**：`ArbiterApp` 内存中的 `self.store` 是全应用唯一真源，`ProjectStore::save()` 会整体覆写 `projects.json` 与 `worktree-bases.json`。导入服务函数 MUST 直接接收应用当前的 **`dst_store: &mut ProjectStore`** 原地合并并在最后调用 `dst_store.save()` 落盘——**严禁在 `standard_import.rs` 内另行 `load_from_home` 构造独立 `ProjectStore` 实例落盘**（否则侧栏内存不可见且会在下次任意保存时被抹除）；
   - **项目去重**：对所选 `src_project` 先计算规范化根路径 `canon_path = canonicalize_clean(&src_project.root_path)`（原路径不存在时回退归一化路径）。若测试版已存在相同路径项目则复用 `dst_pid`（保留测试版别名/自定义属性，补全缺失的 `spec_hub`/`discovered_repos`/`repo_base_branches`/`commit_template`）；否则优先沿用 `src_project.id`（仅当目标 `registry` 中该 ID 已被其他项目占用时重新分配 `Uuid::new_v4()`）。
   - **工作空间映射、唯一「默认」虚拟空间与全新 `Uuid::new_v4()`（1A + 修订 9 3A）**：
     - 若 `src_ws.is_default_virtual()`：强制映射至目标项目唯一默认虚拟空间（先调用 `dst_store.ensure_default_workspaces()` 确保存在并取得其 `dst_default_ws_id`），**严禁写入第二条默认虚拟空间**（同时记录首个导入项目的 `dst_default_ws_id` 至 `StandardImportReport.first_imported_default_workspace_id`）；
     - 物理工作空间按规范化 `path` 去重匹配（并补全缺失的 `base_branch`/`base_origin`），命名虚拟空间按 `(dst_pid, ws.name)` 精确匹配；
     - 未命中任何既有工作空间的新建物理或命名虚拟工作区，**两处分支直接内联生成全新 `Uuid::new_v4()`**（绝不复用 `src_ws.id`，亦不再保留多余的 ID 分配 helper），克隆并重置 `is_default = false` 入目标 `dst_pid`，最后统一调用应用实例的 `dst_store.save()` 同步落盘 `projects.json` 与 `worktree-bases.json`。
3. **彻底移除会话与工作区私有文件导入（rev7 1A 硬红线）**：
   - **清理已落地旧会话、工作区文件复制与无用缓存清理代码**：从 `crates/arbiter-workspace/src/standard_import.rs` 彻底删除 `SourceSavedTerminalEntry`、`SessionRecordCompat`、`normalize_session_record`、`merge_session_record`、`collect_source_workspace_sessions`、`import_workspace_sessions`、`sanitize_imported_spec_flow_json`、`sanitize_imported_flow_overlay_json`、`sanitize_flow_overlay_value`、`is_valid_baseline_rel_path`、`import_workspace_spec_files`、`is_regular_non_symlink`、`is_dir_non_symlink`、`alloc_non_conflicting_ws_id`、`StandardImportReport.warnings` 及由此产生的无用导入（如 `std::fs`、`HashMap`、`serde`/`serde_json` 等）；同步从 `crates/arbiter-workspace/src/lib.rs:198–202` 移除 `sanitize_imported_flow_overlay_json` 与 `sanitize_imported_spec_flow_json` 重导出，并删除 `crates/arbiter-swarm/src/hub.rs:392` 已无作用的 `SwarmHub::invalidate_workspace_disk_caches` 方法及 `state.rs` 调用。
   - **统一显式禁止读取与禁止复制清单**：`scan_standard_flavor_for_import` 与 `import_selected_from_standard` **严禁读取或复制**正式版或向测试版写入以下任何目录或文件：`sessions.json`、`terminals.json`、`spec_flow.json`、`flows/*.json`、`flows/*-proposal-baseline.md`、`discoveries.json`、`bugs[].attachments`、`prompts/`、`inboxes.json`、`run/`、`session-configs/`、`git_cache.json`、`updater*.json`、`last_run.json`、`cache/`、`handoffs/`、`swarm-timeline.jsonl`、`flows/_scratch.json`；同时**严禁向测试版主目录写入全局 `~/.arbiter-test/sessions_v2_migrated`**。
   - **左侧栏磁盘 `openspec/` 概览刷新（确认导入后、绑定变更前零私有文件写入）**：物理代码仓内维护的 `openspec/` 变更概览由测试版原地调用 `app.refresh_rail_spec_overview(cx)` 从磁盘扫描展示至左侧栏（Worktree 看板的方案与任务进度在用户手动绑定变更后从磁盘加载）；导入完成后不再调用 `invalidate_workspace_disk_caches` 亦无需重置 `rail_sessions_cache_hash`，若 `app.active_workspace_id.is_none()` 则自动激活 `report.first_imported_default_workspace_id`（优先默认工作区，回退首个受影响工作区），完成通知仅汇总项目/工作区新增与合并计数并触发 `cx.notify()`。
4. **测试版 UI 入口、弹窗文案与 Tooltip 收口**：
   - `workspace_rail.rs:578-625`（空态仅在 `is_test_flavor()` 追加次按钮 `empty-import-standard`「从正式版导入...」）、`workspace_rail.rs:195`（顶栏新增仅测试版可见导入按钮，tooltip 改为 **`"从正式版导入项目与工作空间"`**）与 `main.rs:2301`（文件菜单 `ImportFromStandardFlavor` `"从正式版导入..."`）；
   - `modals.rs::render_import_standard_modal` 标题改为 **`"从正式版导入项目与工作空间"`**，弹窗列表上方同步渲染 [§4.14.5](#4145-共享物理仓-7-处确定入口与条件化两行删除警示1a--4a) 共享物理仓完整版提示，弹窗打开立即完成扫描并**默认全选**所有正式版项目，每行显示勾选框、项目名、截断路径与 **`"工作区 {}"`**（移除 `· 会话 {}`，已有同根项目显示轻量「已存在 · 将合并」徽标），并附简短说明「仅导入项目与工作空间，不导入会话及历史运行数据」；`state.rs::confirm_import_standard_modal` 同步删除 `warn_suffix` 死分支，完成提示收敛为 **`"已从正式版导入：新增项目 {} / 合并 {}、新增工作区 {} / 合并 {}"`**（移除 `、历史会话 {}` 与 `{warn_suffix}`）。
   - **导入新工作区全量 `Uuid::new_v4()` 隔离边界与共享仓提示**，详见 [§4.14.4](#4144-测试版导入新建工作区全新-uuid-隔离收口3a--修订-10-1a) 与 [§4.14.5](#4145-共享物理仓-7-处确定入口与条件化两行删除警示1a--4a)。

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

### 4.13 检查更新弹窗防溢出布局与发布说明排版治理（修订 8：1A + 2A + 3A）

> 本节为前端纯展示尺寸、响应式弹性布局与 Markdown 排版治理；**不新增任何数据库 DDL、持久化配置字段、外部网络接口或业务状态机**，也不改动检查更新的网络请求超时与 GitHub API 探测逻辑。

#### 4.13.1 弹窗尺寸统一与顶栏层级重构（1A）
1. **统一默认尺寸、防整窗滚动与外框紧凑间距**：
   - `crates/arbiter-app/src/state.rs:3491` 预置初始表改为 `box_sizes.insert("updater", (720.0, 580.0));`（消除此前 `560×420` 覆写 `modals.rs` `(640, 540)` 导致的初始窄矮截断）；
   - `crates/arbiter-app/src/modals.rs:7703` `app.box_size("updater", 720.0, 580.0)` 与 `modals.rs:8935–8941` `render_box_resize_grip("updater", (720.0, 580.0), (580.0, 460.0), &theme, cx)` 同步统一默认 `(720.0, 580.0)`、最小 `(580.0, 460.0)`（`box_sizes` 仅驻留内存，零持久化迁移影响）；
   - 外层容器 `modal-updater-card`（`modals.rs:8700–8714`）**维持 `.overflow_hidden()`（严禁将整个弹窗卡片改为可滚动）**，同时将内边距与主轴间距从 `.p_5().gap_3()` 收紧为 **`.p_4().gap_2p5()`**（上下 `p_4` 共 `32px` + `border_1` `2px` + 4 段 `gap_2p5` 共 `40px` = `74px`，较原 `42 + 48 = 90px` 净省 `16px` 纵向空间并与 `modals.rs` 其余弹窗一致）。
2. **顶栏主标题/版本徽章拆分与右侧控件锁定**：
   - 顶栏（`modals.rs:8715–8799`）容器统一设为 `h_flex().w_full().min_w(px(0.)).justify_between().items_center().gap_2().flex_shrink_0()`，分为严格非等权压缩的两侧容器：
     - **左侧标题组** `h_flex().flex_1().min_w(px(0.)).items_center().gap_2().overflow_hidden()`：
       - 精简主标题 `检查更新 · {}`（仅填 `app_display_name()`，即 `检查更新 · Arbiter` 或 `检查更新 · Arbiter Test`），加 `.flex_shrink_0()` 保持清晰标题文本；
       - 圆角可截断版本徽章（`.id("modal-updater-version-badge")`，背景 `theme.secondary` / 边框 `theme.border`、`px_1p5().py_0p5().rounded_sm().font_family("Menlo").text_xs()`），展示 `format!("v{CURRENT_VERSION}")`，显式配置 **`.min_w(px(0.)).max_w_full().truncate()`**，并绑定 `.tooltip(...)` 展示完整版本号与通道 `format!("当前版本: v{CURRENT_VERSION} · {}", current_actual_channel().label())`；
     - **右侧操作组** `h_flex().flex_shrink_0().gap_2().items_center()`：
       - 「自动检查更新」（`modal-updater-auto-check`）与「允许后台更新」（`modal-updater-auto-download`）复选框行均附加 **`.flex_shrink_0()`** 与文本 `.whitespace_nowrap()`；
       - 关闭按钮 `modal-updater-close` 附加 `.flex_shrink_0()`，确保即便测试版版本号极长且弹窗被拖至最小宽度 `580px` 时，复选框与关闭按钮仍完整保留在窗口内。

#### 4.13.2 发布说明紧凑排版、首行去重、表格横向滚动与弹性防溢高度预算（2A）
1. **引入 `TextViewStyle` 与首行重复大标题剥离**：
   - `crates/arbiter-app/src/modals.rs:21` 导入 `TextViewStyle`（同 `code_view.rs:12` 一致的 `gpui_kit::component::text::{FrontmatterPlugin, TextView, TextViewStyle}`）。
   - 新增辅助函数 `strip_redundant_release_notes_heading(body: &str) -> String`：针对 `.github/workflows/release-publish.yml:1016` 自动拼入正文顶部的 `## {app_title} 发布说明（{badge}）` 重复标题行，跳过前导空行定位首个非空行；仅当该行满足 1–3 级 ATX 标题（去 `#` 并修剪空白）且同时包含 `"Arbiter"` 与 `"发布说明"` 时移除该行及紧随的空行；若未命中或剥离后正文为空，则原样返回（保证自定义或不含该标题的 Release 说明零误删）。
2. **紧凑 Markdown 样式与宽表格自适应横向滚动**：
   - 新增辅助函数 `updater_release_notes_text_style() -> TextViewStyle`：
     - `.paragraph_gap(rems(0.45))`（收紧段落间距以匹配小弹窗密度）；
     - `.heading_font_size(|level, _base| match level { 1 => px(15.), 2 => px(14.), 3 => px(13.), _ => px(12.5) })`（消除默认 24px+ H2 对弹窗垂直空间的过度挤占）；
     - `.table({ let mut s = StyleRefinement::default(); s.overflow.x = Some(Overflow::Scroll); s })`（与 `code_view.rs:3530` 一致）；
     - `.table_head(...)` 与 `.table_cell(...)` 同步设定 `s.text.font_size = Some(px(11.5).into())` 与 `s.text.white_space = Some(WhiteSpace::Nowrap)`（复用 `gpui-base` `table_cell` 不换行触发横向滚动条机制，彻底避免安装包矩阵窄列把 `arbiter-...tar.gz` 折成 5–7 行）；仅作局部字段叠加，`highlight_theme` 与主题颜色保持跟随 `cx.theme()`（深浅色模式完全保真）。
   - > **未核对 `gpui-kit 0.11.0` 接口兼容声明**：本机未缓存 `gpui-kit 0.11.0` 依赖源码，除 `TextViewStyle::table` 已在 `code_view.rs:3530` 验证存在外，上述 `paragraph_gap`、`heading_font_size`、`table_head`、`table_cell`（以及 `§4.13.3` 的 `Button::dropdown_caret`）**以实施阶段 `cargo check --workspace` 编译结果为准，若某个接口不存在或签名不同时按同等排版/交互效果改写**（例如 `StyleRefinement` 直接赋字段、`TextView` 包裹容器样式或独立下拉箭头图标）。
3. **消除展开测试版列表底栏裁切的最小布局调整（保持弹窗本体不滚动）**：
   - **禁止将 `modal-updater-card` 整体设为可滚动**：继续维持 `modal-updater-card` `.overflow_hidden()` 与 `content_area` 中间弹性分配模型，避免底栏与顶栏随内容滚走；
   - **`content_area` 移除无条件 `min_h(px(180.))`，改为弹性收缩并保留各自内部滚动（`modals.rs:8341–8388`）**：
     - Markdown 发布说明分支外层保持 `v_flex().flex_1().min_w(px(0.)).min_h(px(0.)).overflow_hidden()`（由内部 `TextView::markdown(...).text_size(px(12.5)).style(updater_release_notes_text_style()).scrollable(true)` 承接独立滚动）；
     - `else` 空态/报错分支同步改为 `div().id("modal-updater-fallback-scroll").flex_1().min_w(px(0.)).min_h(px(0.)).overflow_y_scroll()`，防止超长网络错误堆栈撑高或被外框裁切；
   - **「安装需求测试版」`list_box` 依据弹窗当前高度 `h` 响应式限高（`modals.rs:8504–8508`）**：
     - 由固定 `.max_h(px(130.))` 改为 `let test_list_max_h = if h < 520.0 { 72.0 } else { 110.0 };`（`720×580` 下 `110px` 完整显示 3 条列表项 `3×34 + 2×4 = 110px`，`580×460` 下 `72px` 完整显示 2 条 `2×34 + 4 = 72px`，超出条目继续通过列表 `.overflow_y_scroll()` 独立滚动）。
4. **纵向高度预算精确校验（正式版最严苛场景，含 `side_by_side_card`）**：
   - **组件实测内边距与行高基数（按 GPUI 默认 `1rem = 16px`，`p_4 = 16px`、`p_2p5 = 10px`、`py_1p5 = 6px`、`py_1 = 4px`、`gap_2p5 = 10px`、`gap_1p5 = 6px`、`gap_1 = 4px`；按钮 `Size::XSmall = 24px`、`Size::Small = 32px` 保守上限）**：
     - `modal-updater-card` 外框与子项主间距：`border_1` (`2px`) + 上下 `p_4` (`32px`) + 4 处 `gap_2p5`（顶栏 / `summary_box` / `content_area` / `side_by_side_card` / 底栏之间共 `4×10 = 40px`）= **`74px`**；
     - 顶栏（`modals.rs:8715–8799`，右侧 `Size::XSmall` 关闭按钮及 `py_0p5` 复选框）= **`24px`**；底栏（`modals.rs:8804–8934`，单行 `Size::Small` 按钮组）= **`32px`** -> **公共固定基线 `74 + 24 + 32 = 130px`**；
     - `summary_box`（正式版，`gap_1p5 = 6px`）：
       - 「发布通道」双行卡片：`border_1(2) + 上下 py_1p5(12) + 首行 segmented_bar(26) + gap_1p5(6) + 次行 text_xs(16) = 62px`；
       - 若有版本查询结果 `Some(Ok(rel))` 且非空仓/非中断，叠加 `gap_1p5(6) + 版本状态行 text_sm(20) + gap_1p5(6) + 安装包信息行 text_xs(16) = +48px`，总计 **`110px`**（若状态行在 `580px` 折成 2 行则为 **`130px`**）；若处于 `None` / `Err` / 空仓态则仅为 **`62px`**；
     - `side_by_side_card`「安装需求测试版」（`modals.rs:8393–8655`）：
       - **列表收起态**：`border_1(2) + 上下 py_1p5(12) + text_xs 标题行(16)` = **`30px`**；
       - **列表展开态**：`border_1(2) + 标题栏(上下 py_1p5 12 + Size::XSmall 刷新按钮 24 = 36) + body 顶边框与内距(border_t_1 1 + pt_2 8 + pb_2p5 10 = 19) + list_box(.max_h(test_list_max_h))` = `57 + test_list_max_h` -> **`720×580`（`110px`）为 `167px`**；**`580×460`（`72px`）为 `129px`**。

| 弹窗尺寸 | 状态组合 | 公共基线 | `summary_box` | 折叠卡片 `side_by_side_card` | 固定内容合计 | 剩余给 `content_area` | 结论（底栏 & 最低高度） |
| :--- | :--- | :--- | :--- | :--- | :--- | :--- | :--- |
| `720×580` | 有发布说明 + 列表收起 | `130px` | `110px` | `30px` | `270px` | **`310px`**（状态 2 行 `290px`） | **底栏 100% 可见**；自然 **`310px ≥ 180px`** |
| `720×580` | 有发布说明 + 列表展开 | `130px` | `110px` | `167px`（含 `110px` 列表） | `407px` | **`173px`**（状态 2 行 `153px`） | **底栏 100% 可见**；列表与发布说明各自独立滚动 |
| `720×580` | 无发布说明（未检查/报错） | `130px` | `62px` | `30px`（收起）/ `167px`（展开） | `222px` / `359px` | **`358px` / `221px`**（`Ok` 空正文为 `310px` / `173px`） | **底栏 100% 可见**；报错态支持 `overflow_y_scroll` |
| `580×460` | 有发布说明 + 列表收起 | `130px` | `110px` | `30px` | `270px` | **`190px`**（状态 2 行 `170px`） | **底栏 100% 可见**；标准单行状态下自然 **`190px ≥ 180px`** |
| `580×460` | 有发布说明 + 列表展开 | `130px` | `110px` | `129px`（含 `72px` 列表） | `369px` | **`91px`**（状态 2 行 `71px`；再叠旁路就绪条 `+44px` 仍剩 `47px`） | **底栏 100% 可见**；零裁切（若底栏偶发换行 `+40px` 仍剩 `≥31px` 可见余量） |
| `580×460` | 无发布说明（未检查/报错） | `130px` | `62px` | `30px`（收起）/ `129px`（展开） | `222px` / `321px` | **`238px` / `139px`**（`Ok` 空正文为 `190px` / `91px`） | **底栏 100% 可见**；错误堆栈支持独立滚动 |

> 补充说明：`Arbiter Test` 测试版不渲染 `side_by_side_card`（总 gap 仅 3 处 `30px`，无底部卡片高度），即使包含隔离提示 + 需求线选择行 + 版本状态 + 安装包行，固定合计约 `244px`，`720×580` 与 `580×460` 下 `content_area` 分别分得约 **`336px`** 与 **`216px`**（均自然 `≥ 180px` 且底栏 100% 可见）。

#### 4.13.3 测试版需求线、正式版发布通道、状态行时间格式化与全弹窗防溢出（3A）
1. **测试版「当前跟踪需求线」去重与下拉限宽**：
   - 隔离提示行（`modals.rs:7739–7753`）改为 `.w_full().min_w(px(0.)).items_start()`、图标 `.mt_0p5().flex_shrink_0()`、文本 `div().flex_1().min_w(px(0.))` 自动折行。
   - 「当前跟踪需求线」行（`modals.rs:7755–7860`）彻底移除左侧冗余静态蓝色徽章（原 `modals.rs:7770–7781` 与右侧下拉内容完全重复），保留单行双区结构：左侧 `div().flex_shrink_0().whitespace_nowrap().child("当前跟踪需求线")`，右侧 `h_flex().flex_1().min_w(px(0.)).justify_end().items_center().gap_1()` 包裹 `Button::new("modal-updater-test-slug-picker")`（设置 **`.max_w(px(320.)).min_w(px(0.)).flex_shrink()`**、`.label(tracked_label.clone())`、**`.dropdown_caret(true)`** 替代手动拼接 `" ▾"` 以防截断丢箭头——若编译确认 `gpui-kit 0.11.0` `Button` 无 `.dropdown_caret` 方法，则按同等效果改用独立 `.flex_shrink_0()` 下拉图标元素，并设 `.tooltip(tracked_label.clone())` 悬停展示完整名称）及 `.flex_shrink_0()` 刷新按钮。
2. **正式版「发布通道」双行防破框重构**：
   - 原单行卡片（`modals.rs:7900–7985`）改为 **`v_flex().w_full().min_w(px(0.)).gap_1p5().px_2p5().py_1p5()`** 两行结构：首行 `h_flex().w_full().items_center().justify_between().gap_2()` 容纳「发布通道」标签与正式版/预览版分段开关（`.flex_shrink_0()`），次行 `div().w_full().min_w(px(0.)).text_xs().text_color(theme.muted_foreground)` 展示可自动换行的 `~/.arbiter/` 与升级规则说明，彻底消除右边框文字溢出。
3. **版本状态行折行、文案精简与零依赖北京时间（UTC+8）格式化**：
   - 状态行（`modals.rs:8208–8239`）改为 `h_flex().w_full().min_w(px(0.)).justify_between().items_start().gap_2()`，左侧 `h_flex().flex_1().min_w(px(0.)).items_start().gap_1p5()`（图标 `.mt_0p5().flex_shrink_0()`，文本 `div().flex_1().min_w(px(0.))` 支持折行），右侧发布时间 `div().flex_shrink_0().whitespace_nowrap()` 始终锚定在右边界内。
   - **明确时间口径与文案决议**：不新增 `chrono` 依赖，沿用仓内 **`crates/arbiter-app/src/board/tasks_view.rs:261`**（`format_task_ts` 定义于 `:257`）与 **`crates/arbiter-app/src/board/bugs_view.rs:149`**（`format_bug_ts` 定义于 `:145`）同款 Howard Hinnant 历法算法与 `+ 8 * 3600` **北京时间（UTC+8）**口径，在 `modals.rs` 新增零依赖函数 `format_updater_published_at(raw: &str) -> String`：解析 `YYYY-MM-DDTHH:MM:SS[(.subsec)](Z|+HH:MM|-HH:MM)` 统一转换为 **北京时间（UTC+8）紧凑格式 `YYYY-MM-DD HH:MM`**（例如 `2026-12-08T14:19:05Z` -> `2026-12-08 22:19`；若解析失败则优雅回退返回 `raw.trim().to_string()`）。同时决定将 `modals.rs:8236` 原有 `"发布时间: {}"` **精简改写为 `format!("发布于 {}", format_updater_published_at(&rel.published_at))`**（窄窗下省出约 `18px` 横向空间，`.tooltip` 保留原始 ISO 时间字符串），需求测试版列表项时间同步复用该函数。
4. **全弹窗剩余子控件防溢出矩阵**：

| 区域 | 源码位置 | 防溢出/防挤压处理 |
| :--- | :--- | :--- |
| 报错条 / 探测截断条 | `modals.rs:7864, 7988, 8262, 7546–7587` | 外层加 `.w_full().min_w(px(0.))`，图标与「继续探测更早版本」按钮加 `.flex_shrink_0()`，报错正文 `.flex_1().min_w(px(0.))` 允许折行 |
| 忙碌/下载进度条 | `modals.rs:8038–8124` | 外层 `.w_full().min_w(px(0.))`，忙碌提示图标 `.mt_0p5().flex_shrink_0()`、文案 `.flex_1().min_w(px(0.))` 支持长提示折行 |
| 安装包信息行 / 未匹配提示 | `modals.rs:8285–8307` | 安装包信息 `.w_full().min_w(px(0.)).truncate()` 并加 `.tooltip(...)` 展示完整资产名与体积；警告图标 `.flex_shrink_0()`、文案 `.flex_1().min_w(px(0.))` |
| 手工安装包卡片 | `modals.rs:7607–7698` | 外层 `.w_full().min_w(px(0.))`；标题行左侧 `.flex_1().min_w(px(0.))` + 右侧按钮组 `.flex_shrink_0()`；路径行 `.w_full().min_w(px(0.)).truncate()`；命令块 `.w_full().min_w(px(0.)).overflow_x_scroll()` |
| 折叠条「安装需求测试版」 | `modals.rs:8399–8508` | 头部与展开区均加 `.w_full().min_w(px(0.))`；折叠标题 `.flex_shrink_0()`、说明副文案 `.flex_1().min_w(px(0.)).truncate()`、「刷新」按钮 `.flex_shrink_0()`；`list_box` 采用响应式 `.max_h(px(if h < 520.0 { 72.0 } else { 110.0 }))` + `.overflow_y_scroll()` |
| 需求测试版列表项 | `modals.rs:8520–8595` | 列表行 `.w_full().min_w(px(0.))`；左侧容器 `.flex_1().min_w(px(0.)).overflow_hidden().gap_1p5()` 中 `slug` `.min_w(px(0.)).flex_shrink().truncate()`、`latest_tag` `.max_w(px(210.)).min_w(px(0.)).truncate()`（容器挂 `Tooltip` 展示完整 `slug + tag`），时间走 `format_updater_published_at`（北京时间 UTC+8）且 `.flex_shrink_0()`；右侧安装按钮 `.flex_shrink_0()` |
| 旁路安装就绪条 | `modals.rs:8604–8641` | 外层 `.w_full().min_w(px(0.))`；左侧 `.flex_1().min_w(px(0.))` + 文案 `.truncate()`；右侧「立即启动 Arbiter Test」按钮 `.flex_shrink_0()` |
| 底栏按钮组 | `modals.rs:8804–8934` | 外层改 `h_flex().w_full().min_w(px(0.)).flex_shrink_0().flex_wrap().gap_2().items_center().justify_between()`，左右按钮组加 `.flex_shrink_0().items_center()`（窄至 `580px` 按钮多时可安全换行不挤出弹窗） |

---

### 4.14 正式版与测试版全链路数据目录与运行态硬隔离（修订 9：1A + 2A + 3A + 4A）

#### 4.14.1 托管终端重连按风味解析与 `ARBITER_HOME` 污染回退及拉起清理
| 归属模块 | 结构 / 函数 | 变更要点 | 说明 |
| :--- | :--- | :--- | :--- |
| `arbiter-swarm/terminal.rs` | `HostedAttachConfig`（`:1255`） | 新增 `pub arbiter_home: PathBuf` | 重连宿主终端时显式传入 `SwarmHub.arbiter_home`，不再缺失风味根目录 |
| `arbiter-swarm/hub.rs` | `attach_all_live_host_terminals`（`:12661`） | 构造 `HostedAttachConfig` 填充 `arbiter_home: self.arbiter_home.clone()` | 确保测试版重启恢复宿主终端时携带 `~/.arbiter-test/` |
| `arbiter-swarm/terminal.rs` | `ManagedTerminal::attach_hosted`（定义 `:1732`，调用 `:1899`） / `resolve_prompts_dir`（`:3865–3885`） | `resolve_prompts_dir` 新增 `explicit_arbiter_home: Option<&Path>` 参数，按 `explicit_arbiter_home` -> 经守卫净化的 `env["ARBITER_HOME"]` -> `arbiter_workspace::arbiter_home()` 解析 `<home>/workspaces/<ws_id>/prompts/` | 彻底移除 `:3876–3881` 中基于 `HOME`、`USERPROFILE` 与 `std::env::temp_dir().join(".arbiter")` 全部 3 处硬编码 `.arbiter` 回退；`attach_hosted` 在 `:1899` 传入 `Some(&cfg.arbiter_home)` |
| `arbiter-workspace/{lib.rs, standard_import.rs}` & `arbiter-app/{self_check.rs, state.rs}` | `app_flavor_id` / `opposite_app_flavor` / `normalize_compare_path` / `sanitize_custom_arbiter_home_env` / `take_arbiter_home_fallback_notice` / `arbiter_home`（`:335`） | 将 `standard_import.rs:79` 已有私有 `normalize_compare_path` 提升至 `lib.rs` 作为 `pub fn normalize_compare_path` 公开复用（`standard_import.rs` 改调 `crate::normalize_compare_path`，`canonicalize_clean` 失败时退回词法去 `CurDir`/折叠 `ParentDir`、Windows 去 `\\?\` 且忽略大小写），确保对端目录尚未创建也能准确判等；`arbiter_home()` 与 `self_check.rs:250` 共用 `sanitize_custom_arbiter_home_env()` 拦截指向 `arbiter_home_for_flavor(opposite)` 的 `ARBITER_HOME` | 命中对端默认目录时按 `OnceLock` 写一次 `eprintln!` 并存入回退提示由 `ArbiterApp` 首帧调 `take_arbiter_home_fallback_notice()` 弹出桌面可见通知，避免用户误判数据丢失；自定义临时目录继续放行 |
| `arbiter-app/updater.rs` | `launch_installed_app`（`:2890`） / `relaunch_app`（`:2918`） / `WINDOWS_RELAUNCH_SCRIPT`（`:2561`） | 区分两条拉起路径：(1) **`launch_installed_app`（跨风味旁路拉起，如正式版拉起 `Arbiter Test`）**：清理全部继承 `ARBITER_*`（含 `ARBITER_HOME`）；(2) **`relaunch_app` 与 `WINDOWS_RELAUNCH_SCRIPT`（同风味自更新重启）**：仅清理运行态变量（`ARBITER_IPC_ENDPOINT`/`ARBITER_IPC_TOKEN`/`ARBITER_CTL`/`ARBITER_WORKSPACE_ID`/`ARBITER_AGENT_NAME`/`ARBITER_AGENT`/`ARBITER_ROLE`/`ARBITER_ROOT_PROJECT_DIR`/`ARBITER_WORKTREE_REPOS`/`ARBITER_SPEC_ROOT`/`ARBITER_SPEC_CHANGE`），**保留非对端默认目录的合法自定义 `ARBITER_HOME`**（命中对端默认目录时仍剥离） | 消除“自更新清除合法 `ARBITER_HOME`”矛盾；macOS 端对 `Command` 配合 `env_remove`（及必要时 `env -u`）实机核验 `open` 环境变量传递边界 |

#### 4.14.2 启动元数据与 IPC 跨风味硬校验（2A）
1. **启动目录风味锁（`arbiter-workspace/src/lib.rs:106–188`、`arbiter-app/src/main.rs:1840–1940, 2006`、`arbiter-ctl/src/main.rs:29`）**：
   - `LastRunRecord` 新增 `#[serde(default, skip_serializing_if = "Option::is_none")] pub flavor: Option<String>`（写入 `app_flavor_id(current_app_flavor())`）。
   - `check_startup_schema_guard`（`:166–169`）将 `needs_write` 条件更新为 `rec.schema_version != DATA_SCHEMA_VERSION || rec.version != CURRENT_VERSION || rec.flavor.as_deref() != Some(current_flavor)`，确保同版本且缺 `flavor` 的存量 `last_run.json` 在首次正常启动时自动回填。
   - **冲突阻断与恢复指引**：扩展 `StartupGuardError` 增加 `pub reason: StartupGuardReason`（区分 `SchemaTooNew` 与 `FlavorMismatch { stored_flavor: String, current_flavor: String }`）；当 `rec.flavor == Some(stored)` 且不等于当前风味时直接返回 `FlavorMismatch`。`main.rs::run_startup_block_window` 针对 `FlavorMismatch` 渲染独立标题「数据目录风味冲突」、当前程序风味、目录记录风味、数据目录路径与明确恢复步骤（建议取消自定义 `ARBITER_HOME`，或在确认数据归属无误后手动删除 `<home>/last_run.json` 再重启）；`arbiter-ctl` 错误文本同步输出具体目录、两方风味与上述恢复指引。
2. **IPC 发现与服务端握手双端校验（`arbiter-swarm/src/{ipc_server.rs, protocol.rs, hub.rs}`、`arbiter-ctl/src/main.rs`、`arbiter-app/src/state.rs`）**：
   - `protocol.rs` 新增固定错误码常量 `pub const IPC_ERR_FLAVOR_MISMATCH: &str = "flavor_mismatch";`；`ActiveIpcRecord`（`ipc_server.rs:22`）新增 `#[serde(default, skip_serializing_if = "Option::is_none")] pub flavor: Option<String>` 并由 `IpcServer::start` 写入当前风味。
   - `ipc_server.rs` 新增专用非瞬态错误类型 `#[derive(Debug, Clone)] pub struct IpcFlavorMismatchError { pub client_flavor: String, pub server_flavor: String, pub endpoint: String }`（不继承 `io::Error`，因此 `is_transient_transport_error` 恒返回 `false` 立即零重试中止）。`send_ipc_request_with_discovery` 发现 `ActiveIpcRecord.flavor == Some(f)` 且与当前风味不一致时立即返回 `Err(IpcFlavorMismatchError { ... }.into())`；`arbiter-ctl/src/main.rs` 识别该错误类型或 `[flavor_mismatch]` 原样输出明确冲突原因，严禁被通用“Arbiter 桌面端可能尚未启动”提示吞并。
   - **`IpcRequestEnvelope` 全仓显式构造**：`IpcRequestEnvelope`（`protocol.rs:197–203`，未实现 `Default`）新增 `#[serde(default, skip_serializing_if = "Option::is_none")] pub client_flavor: Option<String>`，并在全仓所有构造点显式填写（包含生产代码 `crates/arbiter-app/src/state.rs:33558`、`crates/arbiter-ctl/src/main.rs:86, 1259`、`crates/arbiter-swarm/src/hub.rs:4466` 及 `hub.rs` 全部测试构造点：`arbiter-ctl` 填 `Some(current_flavor.to_string())`，进程内直调与测试构造点显式填 `None` 或当前风味）；`SwarmHub::handle_ipc`（`hub.rs:4146`）若收 `Some(f)` 与当前 `Hub` 风味不一致即返回 `error_code: Some(IPC_ERR_FLAVOR_MISMATCH.to_string())` 的拒绝响应。

#### 4.14.3 AI CLI Hook 路由加固与全局 Agy 插件跨风味防覆盖
1. **单条命令字面量迁移、共享常量与平台渲染（`crates/arbiter-plugin/src/provider.rs`）**：
   - **明确真实命令与占位符共享常量**：核查 `claude.toml`（`:1405–1407`）三条裸命令为 `arbiter-ctl notify-state busy` / `idle` / `waiting-approval`，`gemini.toml`（`:1468`）为 `arbiter-ctl hook gemini-session-start`。定义统一占位符常量（`CTL_PLACEHOLDER = "{{arbiter_ctl}}"`, `CLAUDE_HOOK_BUSY_CMD = "{{arbiter_ctl}} notify-state busy"` 等），使内置 `claude.toml`/`gemini.toml` 与 `merge_claude_user_prompt_submit_hook`（`:469–485`，`:477` 改用共享常量）保持严格同源。
   - **按单条 `command` 字面量精确迁移**：在 `ensure_and_load_providers` 中解析 `claude`/`gemini` 的 `session_config.template` JSON，遍历内部各 Hook 项的 `"command"` 字段，仅当字符串精确等于上述 4 条旧内置裸命令之一时原位替换为对应 `{{arbiter_ctl}} ...` 常量并写回（既兼容经 `merge_claude_user_prompt_submit_hook` 重排后的老用户文件，又绝对保留用户自定义脚本命令）。
   - **平台渲染落点（`provider.rs:1199–1202`）**：磁盘 `*.toml` 模板统一保持平台无关 `{{arbiter_ctl}}`；在启动注入渲染 `sc.template` 时再按 `#[cfg(...)]` 替换为当前平台命令前缀：
     - Unix（`#[cfg(not(target_os = "windows"))]`）：替换为 `\"${ARBITER_CTL:-arbiter-ctl}\"`（合法 JSON 转义双引号包裹以兼容含空格安装路径；`ARBITER_CTL` 已由 `hub.rs:1558–1567` 注入）；
     - Windows（`#[cfg(target_os = "windows")]`）：鉴于 Windows 上 Claude Code / Gemini CLI 启动 Hook 所使用的 Shell（`cmd.exe` vs PowerShell vs Git Bash）尚未实机确认，确认前显式替换回 `arbiter-ctl`（保持现有机制依托 `PATH` 前置 `<arbiter_home>/bin` 生效，避免字面量报错导致状态上报全失）。
   - **仅补齐 Windows Agy/Cursor Hook 分支**：Unix 侧 `ensure_agy_bridge_plugin` 与 `CursorPlugin` 已采用 `"${ARBITER_CTL:-arbiter-ctl}"`，本次仅升级 Windows 分支（`provider.rs:747–749` 与 `:1163–1164`）为 `if defined ARBITER_CTL ("%ARBITER_CTL%" ...) else (arbiter-ctl ...)`。
2. **全局 `~/.gemini/config/plugins/arbiter/` 5 态防覆盖/防降级矩阵（`provider.rs:726–782`）**：
   - 规定 **`plugin.json` 与 `hooks.json` 同写同跳**（只有放行写入时才一起按需写入两者，跳过时不触碰任意一个）：
   - `plugin.json` 目标契约为 `schema_version: 2`（缺省或历史无该字段视为 `schema_version = 1`）与 `managed_by_flavor: "standard" | "test"`。读取现有 `plugin.json` 按下表裁决：

| 现有 `plugin.json` 状态 | 比较规则 | 裁决动作（`plugin.json` + `hooks.json`） |
| :--- | :--- | :--- |
| 文件缺失或 JSON 解析损坏 | — | 写入当前 `schema_version` 与当前 `managed_by_flavor` |
| 现有 `schema_version > TARGET_SCHEMA_VERSION` | 版本禁止降级 | **全部跳过不写**（含高版本正式版遇低版本/测试版） |
| 现有 `schema_version < TARGET_SCHEMA_VERSION`（含缺 `schema_version` 视作 `1`） | 契约升级（如旧无版本升级至 `2`） | 允许写入升级并记录当前 `managed_by_flavor` |
| 现有 `schema_version == TARGET` 且 `managed_by_flavor` 为 `Some("standard")` 或 `None`，当前运行 `Test` | 同版正式版优先（或无标记兼容正式版优先） | **测试版跳过不覆写** |
| 现有 `schema_version == TARGET` 且 `managed_by_flavor == Some("test")`，当前运行 `Standard` | 同版正式版优先权高于测试版 | **正式版允许接管覆盖** |
| 现有 `schema_version == TARGET` 且 `managed_by_flavor == current_flavor` | 同风味对齐 | `write_file_if_changed` 按需修复（无变化零写入） |

#### 4.14.4 测试版导入新建工作区全新 UUID 隔离收口（3A + 修订 10 1A）
针对 `crates/arbiter-workspace/src/standard_import.rs`、`crates/arbiter-swarm/src/hub.rs` 与 `crates/arbiter-app/src/state.rs:31672–31746` 执行以下确定性契约：
1. **新建工作区直接生成全新 `workspace_id`（含历史残留与忽略存量会话口径）**：
   - 删除 `alloc_non_conflicting_ws_id`，在 `import_selected_from_standard`（`:751, 774`）创建全新物理或命名虚拟工作区两处分支直接使用 `Uuid::new_v4()` 生成与 `src_ws.id` 隔离的新工作区 ID；已存在目标仍按规范化路径与 `(dst_pid, ws.name)` 幂等命中。
   - **历史残留与存量会话口径**：按 `v13`（rev7 拍板，忽略问题 3）规则向前生效——本版本升级前已导入、与正式版共享同 `workspace_id` 的存量测试工作区或存量 `sessions.json` 不再新增迁移、清洗或额外清理提示代码。
2. **取消工作区私有文件与孵化目录迁移（rev7 1A 彻底收口）**：
   - **不再实现或保留** `import_workspace_spec_files`、`bugs[].attachments` 跨目录复制重写、`discoveries.json` 按目录递归复制及 `board_discovery_history` 重载逻辑；确认导入后、手动绑定变更或开启会话前工作区目录保持零私有文件写入，物理仓内 `openspec/` 变更概览由 `refresh_rail_spec_overview(cx)` 刷新至左侧栏（看板在手动绑定变更后从磁盘加载方案与任务进度），实现正式版与测试版私有数据目录 100% 彻底隔离。
3. **完成通知与冗余清理收口（`state.rs:31699–31746`）**：
   - 同步移除已无实际作用的 `SwarmHub::invalidate_workspace_disk_caches` 方法与调用，以及恒为空的 `StandardImportReport.warnings` 字段与 `state.rs` 中 `warn_suffix` 死分支；导入完成后调用 `self.refresh_rail_spec_overview(cx)` 刷新左侧栏变更概览，`set_notice` 仅汇总新增/合并项目与工作区计数。

#### 4.14.5 共享物理仓 7 处确定入口与条件化两行删除警示（1A + 2A + 4A）
1. **共享物理仓统一文案常量与 7 处确定 UI 挂载表（仅 `is_test_flavor()` 渲染，不阻断操作）**：
   - 定义共享常量：
     - **完整版（弹窗用）** `"测试版共享物理代码仓提示：本地业务代码仓与 Worktree 与正式版共享物理目录，Git 提交、切分支或修改需求文档均直接作用于磁盘仓，建议新建独立 Worktree 或切换测试分支。"`
     - **紧凑版（看板操作栏用）** `"共享物理仓提示：与正式版共用磁盘仓，建议新建 Worktree 或切换测试分支。"`

| 序号 | 对应写/导入场景 | 确定 UI 函数（均仅 `is_test_flavor()` 渲染） | 精确挂载位置与形式 |
| :--- | :--- | :--- | :--- |
| 1 | 测试版导入 | `modals.rs::render_import_standard_modal` | 项目列表上方渲染轻量完整版告警条（替换或补强当前通用导言） |
| 2 | 新建 Worktree | `modals.rs::render_new_workspace_modal` | 底部操作按钮上方渲染完整版告警条 |
| 3 | 需求定稿 | `board/mod.rs::render_board_view`（紧凑版）与需求孵化定稿弹窗（完整版） | 看板内原 `board/req_view.rs:419` 紧凑提示上提至 `board/mod.rs` 顶栏 `top_bar` 下方单点渲染（覆盖全部 5 主 Tab 及未绑定态）；孵化定稿弹窗保留底部操作区上方完整版提示 |
| 4 | 拍板修订 | `modals.rs::render_amend_requirement_modal` | 底部操作按钮上方渲染完整版提示条 |
| 5 | 增量重算方案 | `board/mod.rs::render_board_view` | 原 `board/design_view.rs:581` 紧凑提示已合并至 `board/mod.rs` 顶栏下方单点渲染，消除方案页多层横幅叠放 |
| 6 | 创建缺陷文档 | `modals.rs::render_bug_modal` | 提交按钮区上方渲染完整版提示条 |
| 7 | 缺陷归因与批量方案修订 | `board/mod.rs::render_board_view` | 原 `board/bugs_view.rs:888` 紧凑提示已合并至 `board/mod.rs` 顶栏下方单点渲染 |

2. **保留按需发现宿主机原生 CLI 历史及删除底层原生 CLI 会话条件化两行警示（2A + 4A）**：
   - **保留按需发现调试能力（2A）**：测试版严禁在跨风味导入时读取或导入任何正式版会话，但「会话管理」弹窗（`modals.rs::render_sessions_modal` 与 `discover_native_sessions`）继续保留用户主动按需发现宿主机原生 CLI 历史以便调试的能力。
   - 在 `crates/arbiter-plugin/src/sessions.rs` 抽出并导出 `pub fn supports_native_session_delete(provider_id: &str) -> bool`（与 `delete_native_session` `:433–620` 严格对齐：`agy`/`claude`/`codex`/`grok`/`cursor-agent`/`gemini`/`opencode` 返回 `true`，其余返回 `false`）。
   - 使用确定函数名定位两处删除 UI，严格按条件渲染跨风味警示（**`is_test_flavor() == true` 且目标会话 `session_id` 非空且 `supports_native_session_delete(provider_id)`**，批量删除至少包含 1 条满足条件记录）：
     - **`modals.rs::render_sessions_modal`**（内联删除确认条）：将原有单行 `.truncate()` 文本改为**两行布局**（首行保留操作确认标题，次行独立 `div` 自动折行展示“注意：将同步从底层原生 CLI 全局历史永久删除，正式版中的同一会话也会消失”，不触发单行截断）；
     - **`modals.rs::render_rail_delete_session_modal`**（侧栏单条/批量删除二次确认弹窗）：满足条件时将底部说明强化为显式包含“测试版删除会同步从底层 CLI 全局历史中永久移除，正式版同一会话也会一并消失”（不满足条件如未绑定真实 `session_id` 或不支持原生删除的 Agent 则仅提示“关闭终端并移除本工作空间记录”，绝不误导）。
     - 正式版 `is_test_flavor() == false` 保持原有简洁确认提示。

#### 4.14.6 OpenSpec 工作区级派发收口与基于 `arbiter_home()` 的 LSP 动态路径
1. **OpenSpec 工作区级派发兼容重载（`crates/arbiter-plugin/src/openspec.rs` & `crates/arbiter-app/src/state.rs`）**：
   - 核查结论：`prepare_openspec_bug_triage_dispatch`（`:3375`）、`prepare_openspec_bug_design_revision_dispatch`（`:3412`）与 `prepare_openspec_incremental_recompute_dispatch_with_bugs`（`:3177, 3191`，`_with_scope` `:3146` 的真实落盘终点）此前调 `resolve_dispatch_prompt_dir(spec_root)` 时因传入业务/规范根而非 `"prompts"` 目录，均落入当前运行风味全局 `<arbiter_home>/prompts/`——该路径本身已按风味隔离，但违反主规范要求按工作区隔离至 `<arbiter_home>/workspaces/<ws_id>/prompts/` 并在多工作区并发时存在串写风险。
   - **签名兼容策略**：在 `openspec.rs` 新增兼容重载 `prepare_openspec_bug_triage_dispatch_with_prompt_dir`、`prepare_openspec_bug_design_revision_dispatch_with_prompt_dir` 与 `prepare_openspec_incremental_recompute_dispatch_with_scope_and_prompt_dir`（同时为真正落盘的 `prepare_openspec_incremental_recompute_dispatch_with_bugs_and_prompt_dir` 透传 `prompt_dir: Option<&Path>`）；原签名保留为传入 `None` 的薄包装，零改动 `openspec.rs:9490, 9496, 9503, 9508` 等既有单元测试；`state.rs:21088, 21337, 26966` 统一切换调用 `*_with_prompt_dir` 并传入 `Some(&Self::discovery_prompts_root(target_ws_id))`。
2. **基于 `arbiter_home()` 的 LSP 安装路径展示（`crates/arbiter-workspace/src/lib.rs` & `crates/arbiter-index/src/lsp_installer.rs:325–375`）**：
   - 在 `arbiter-workspace` 提供 `pub fn arbiter_home_display_path() -> String`，直接基于 `arbiter_home()` 计算可读路径（当存在用户主目录前缀时在 Unix 折为 `~/...`，如 `~/.arbiter`、`~/.arbiter-test`，设置合法自定义 `ARBITER_HOME` 时则直接展示真实自定义目录，Windows 显示 `%APPDATA%\...` 或真实路径）；`lsp_installer::default_install_hint` 全部 8 种语言提示统一基于该方法拼接 `<display_path>/tools/...`，彻底消除默认路径与自定义 `ARBITER_HOME` 双重失真。

---

### 4.15 长时间运行内存与显存生命周期治理（修订 11：1A + 2A + 3A）

#### 4.15.1 Mermaid 实际像素双预算与共享有界 LRU `RenderImage` 治理（1A）
1. **根治 `ImageSource::Image` 绕过缓存与 `8192px` 双重放大漏洞**：
   - 核实 `gpui-pre 0.3.14`（`elements/img.rs:530-541`）：`ImageSource::Image(Arc<Image>)` 直接写入全局无界 `App::assets`（完全忽略 `.image_cache(...)` 与 `window.image_cache_stack`），且 `ImageAssetLoader` 对 SVG 调用 `SvgRenderer::render_single_frame` 会再乘 `SMOOTH_SVG_SCALE_FACTOR = 2.0`（导致 `MAX_RASTER_PIXEL_SIDE = 4096.0` 变成 `8192px` 级，单张 CPU+GPU 超 `350 MB`）。
   - 修改 `crates/arbiter-app/src/mermaid_plugin.rs`，彻底移除 `Image::from_bytes(ImageFormat::Svg, ...)` 与 `img(image)`（`:878, :1601` 改为 `img(mermaid_image_source(...))` 即 `ImageSource::Custom`），脱离 `App::assets` 改由共享句柄（`App Global` / `Arc<Mutex<...>>`）`image_cache::MermaidRenderCache` 托管 `Arc<RenderImage>`。
   - **渲染无 `&ArbiterApp` 架构衔接**：鉴于 `MermaidPlugin::render`（`mermaid_plugin.rs:1278`）仅接收 `(&self, node, window, cx)`、`render_mermaid_lightbox_overlay`（`:659`）仅接收 `window: &Window`，由 `ImageSource::Custom(Arc::new(move |window, cx| ...))` 在 GPUI 绘制回调内直接读取共享全局 `MermaidRenderCache` 并在后台完成后触发 `cx.update_window(window_handle, ...)` 刷新；`MERMAID_SVG_CACHE`（`MAX_SVG_CACHE_ENTRIES = 64`）改造为 64 条最近访问有序 LRU（取代全量 `clear()`），并在构造 `CachedMermaidSvg` 时即执行 `strip_max_width_from_svg_style` 预处理根 `<svg>` 的 `style="max-width: ..."`。
2. **双预算常量、8 档 Retina 分档与最终输出尺寸建键**：
   - **预算与分档常量**：`MAX_MERMAID_OUTPUT_PIXEL_SIDE: f32 = 3072.0`（等价原 SVG 侧 `≤ 1536px`）、`MAX_MERMAID_OUTPUT_PIXELS: f32 = 4_000_000.0`（单张 CPU+GPU 合计 `≤ 32 MB`）、`RASTER_BUCKETS: &[u16] = &[25, 50, 100, 150, 200, 300, 400, 800]`（以实际输出像素倍率计，保留 2× Retina 屏对中小图 `300%–400%` 手动放大时的原生清晰度）、`MAX_MERMAID_CACHE_ENTRIES: usize = 24`、`MAX_MERMAID_CACHE_BYTES: usize = 128 * 1024 * 1024`（按 `2 * w * h * 4` 估算 CPU `RenderImage` + GPU `MetalAtlas` 合计字节）、`MAX_MERMAID_FAILED_ENTRIES: usize = 32`（有界失败标记集合）。
   - **尺寸计算与取整公式**：`compute_mermaid_target_pixels(logical_w, logical_h, display_scale, hidpi_scale)` 先取 `bucket = quantize_raster_bucket(display_scale * hidpi_scale)`（查 8 档表，无额外 `÷ 2.0` 失真），算得 `raw_w = logical_w * bucket_scale`、`raw_h = logical_h * bucket_scale`，再取 `clamp_ratio = (MAX_MERMAID_OUTPUT_PIXEL_SIDE / raw_w.max(raw_h)).min((MAX_MERMAID_OUTPUT_PIXELS / (raw_w * raw_h)).sqrt()).min(1.0)`，使用 **`.floor().clamp(1.0, MAX_MERMAID_OUTPUT_PIXEL_SIDE) as u32`** 计算 `(out_w, out_h)`，严格保证 `1 <= out_w <= 3072`、`1 <= out_h <= 3072` 且 `out_w * out_h <= 4_000_000`（不因 `.round()` 越界或归零）。
   - **按最终输出尺寸建键与重入/失败防抖**：缓存键统一定义为 `MermaidRenderKey { source_hash: u64, is_dark: bool, out_w: u32, out_h: u32 }`（严禁按 `scale_bucket_pct` 建键，防止大图在多个撞 `4M px` 上限的档位重复缓存多份 32 MB 纹理打满 128 MB 池）。`ImageSource::Custom` 闭包同一帧会被 GPUI `request_layout` 与 `paint` 连续调用两次，必须维护 `in_flight: HashSet<MermaidRenderKey>` 严格去重；后台通过 `cx.background_executor()` + 克隆 `cx.svg_renderer()` 调用 `parse_svg` + `render_parsed(..., SvgSize::ExactSize(Size::new(DevicePixels(out_w as i32), DevicePixels(out_h as i32))))`（`image_scale_factor = 1.0`）；完成后移除 `in_flight` 标记（失败写入有界 `failed_keys` 防无限重算），若写入缓存触发淘汰则将淘汰项压入全局共用 `pending_drop_images`（**严禁在渲染/绘制中同步 `cx.drop_image`**），并通过 `cx.update_window(window_handle, |_, window, _| { window.refresh(); Ok(()) })` 刷新（若窗口已关闭返回 `Err` 则安全忽略不 panic）。后台解码期间若同 `(source_hash, is_dark)` 已有相近尺寸缓存则暂作过渡展示防止缩放白闪。
3. **宿主索引与全路径主动回收**：
   - 针对 `MERMAID_VIEW_STATES`、`MERMAID_CONTAINER_WIDTHS`、`MERMAID_INLINE_SCROLL_HANDLES` 键为不可逆 `u64` 哈希的问题，新增 `MERMAID_HOST_INDEX: Mutex<HashMap<String, MermaidHostIndexEntry>>` 记录 `host_id -> { instance_keys, width_keys, source_hashes }`，提供：
     - `cleanup_mermaid_host(host_id: &str)`：按 `host_id`（如 `doc-preview-<path>`）精准清除对应实例视图状态、宽度、滚动句柄，并回收不再被其他活跃宿主或 Lightbox 引用的 `(source_hash, ...)` 渲染缓存（出队入 `pending_drop_images`）；
     - `clear_mermaid_lightbox_cache()`：清除 `from_lightbox == true` 且非活跃内联态的纹理（`from_lightbox` 命中内联即置 `false` 防误杀）；
     - `clear_all_mermaid_inline_and_render_caches()`：切换工作区或移除/清空项目时统一清理非活跃视觉缓存并入 `pending_drop_images`（在 `ArbiterApp::observe_release` 回调中释放全部剩余纹理）。
   - **全清理入口补齐**：在 `state.rs` 的 `close_mermaid_lightbox`（`:9407`）、`close_all_modals`（`:9377`，同时置 `mermaid_lightbox = None` 与清理 Lightbox 纹理）、`reset_cross_workspace_modal_and_draft_state`（`:21983`，补充清理 `mermaid_lightbox`）、`select_workspace`（`:5449`，`ws_changed == true` 时）、`remove_project_by_id`（`:6030`）、`delete_workspace_by_id`（`:6431` 空工作区分支）及关闭/删除 Markdown Tab（`close_open_tab`/`close_other_tabs`/`close_all_file_tabs`/`cleanup_deleted_workspace_path_state`/`execute_delete_workspace_path`）全链路触发上述清理，并在下一帧 `ArbiterApp::render` 首行持 `Some(window)` 释放。

#### 4.15.2 全应用 `Div::image_cache` 有界 LRU 与缩略图下采样（2A）
1. **零新增重依赖复用 `image = "0.25.10"`**：
   - 核实 `Cargo.lock:3584` 已包含 `image 0.25.10`。在根 `Cargo.toml` `[workspace.dependencies]` 新增 `image = { version = "0.25.10", default-features = false, features = ["png", "jpeg", "gif", "webp", "bmp", "ico"] }`，并在 `crates/arbiter-app/Cargo.toml` 引入 `image.workspace = true`，供缩略图在后台线程解码与下采样。
2. **新增 `crates/arbiter-app/src/image_cache.rs` 核心缓存契约**：
   - **`BoundedLruImageCache`（`Entity<BoundedLruImageCache>`，实现 `gpui::ImageCache`）**：
     - 上限 `MAX_APP_IMAGE_CACHE_ENTRIES = 64`、`MAX_APP_IMAGE_CACHE_BYTES = 96 * 1024 * 1024`（CPU+GPU 合计按 `2 * sum_frames(w * h * 4)` 计）。
     - **同帧 `MetalAtlas` 防覆写（关键修复）**：核实 `gpui-pre 0.3.14` `Img` 在同帧 `request_layout`（`elements/img.rs:304`）与 `paint`（`:476`）均会调用 `ImageCache::load`；若在 `paint` 阶段 `load` 淘汰前一张同帧已写入 `scene` 的图并同步调用 `cx.drop_image(evicted, Some(window))`，`MetalAtlas::remove`（`gpui-pre-apple-0.3.14/src/metal_atlas.rs:79-105`）会在提交 GPU 命令前立即释放/复用该 tile 导致当帧丢图或错图。**硬规则**：`BoundedLruImageCache::load` 及任意绘制/状态路径**严禁同步调用 `cx.drop_image(..., Some(window))`**；所有因 LRU 淘汰或主动 `evict_path`/`clear` 移出的 `Arc<RenderImage>` 必须统一压入 `pending_drop_images`（当队列由空变非空时触发一次 `window.refresh()` 确保后续帧回收），并在**下一帧 `ArbiterApp::render` 入口首行**（上一帧已提交且新帧尚未调用任何 `paint_image`）统一执行 `flush_pending_image_evictions` 与 `flush_all_pending_image_drops(window, cx)` 持 `Some(window)` 完成释放；同时通过 `cx.observe_release` 回调释放窗口关闭后的剩余纹理。
     - **异步字节对账与防自驱逐**：`ImageCacheItem::new(resource, cx)` 刚入表时处于加载中（字节记 `0`），当 `use_image(window)` 返回 `Some(Ok(render_img))` 时立即按真实像素帧尺寸回填条目字节并更新 LRU 序，再按总量淘汰历史最久未使用项（严格跳过本次正在访问的键），淘汰项入 `pending_drop_images`。
   - **`Div::image_cache` 零额外布局盒双挂载（防挤垮主界面）**：
     - 核实 `gpui-pre 0.3.14/src/window.rs:4941-4952`：`DeferredDraw` 不快照 `image_cache_stack`；同时 `main.rs:606` 为 `v_flex()` 且 `modals.rs:268` 的 `deferred(...)` 仍在父 Flex 树参与 `request_layout`，而 `ImageCacheElement`（`image_cache.rs:71-134`）默认 `position: Relative` 且 `prepaint` 不压栈，若用 `image_cache(...).size_full()` 包裹 `deferred` 会挤占 100% 高度压垮主界面。
     - **正确挂载点**：改用自带三阶段栈保护且零额外布局盒的 `Div::image_cache`（`gpui-pre-0.3.14/src/elements/div.rs:1927`）：
       1. `main.rs:606` 根壳层：`v_flex().image_cache(self.image_cache.clone()).relative().size_full()...`；
       2. `modals.rs:269` 模态弹层：`deferred(div().image_cache(app.image_cache.clone()).id("arbiter-modal-backdrop")...)`（**必须在 `.id(...)` 之前调用**，避免 `.id` 将 `Div` 转为未提供该方法的 `Stateful<Div>`）。
       其余 `deferred` 弹层（`main.rs:1501/1639`、`merge_resolver_modal.rs`、`lsp_ui.rs`、`symbol_nav.rs`）不含图片；`mermaid_plugin.rs:1211` 全屏 Lightbox 走 `ImageSource::Custom` 不经 `ImageCache`。
   - **共享句柄 `ThumbnailCache`（`128` 条 / `16 MB` CPU+GPU 合计，`ImageSource::Custom`）**：
     - 替换 `modals.rs:11920`（`18×18` 芯片缩略图 -> 上限 `48×48` 物理像素，适配无 `&ArbiterApp` 与 `&mut Window` 的 `render_rich_brief_editor`（`modals.rs:11650`））与 `board/bugs_view.rs:1721`（`144×90` 卡片缩略图 -> 上限 `320×200` 物理像素）。通过全局共享句柄 + `thumbnail_image_source(path, max_w, max_h) -> ImageSource::Custom(...)` 在渲染回调中获取 `(window, cx)`，执行 `in_flight` 去重、后台解码与 `cx.update_window(window_handle, ...)` 刷新（窗口关闭返回 `Err` 时安全清理 `in_flight` 不 panic）。
     - 缓存键：`ThumbnailKey { path: PathBuf, mtime_nanos: u128, file_len: u64, max_w: u32, max_h: u32 }`（由 `std::fs::metadata` 取修改时间与长度，防同名文件原位覆写命中陈旧缩略图）。
     - 多格式后台解码契约：
       1. 光栅图（`png`/`jpg`/`jpeg`/`webp`/`bmp`/`ico`）：后台线程用 `image::ImageReader` 打开解码器，**先读取 `decoder.orientation()`**，解码后执行 **`img.apply_orientation(orientation)`** 修正 EXIF 旋转；原图宽高均 `<= (max_w, max_h)` 时不放大，否则按 `resize_to_fill` 缩小；转 `RgbaImage` 后**仅做 `pixel.swap(0, 2)` 转换为 Straight（非预乘）BGRA**（核实 `gpui-pre` `platform.rs:3474-3479` 与 `svg_renderer.rs:270-272` 均要求非预乘 BGRA，**严禁做 Alpha 预乘**，消除半透明 PNG/WebP/ICO 黑边）构造单帧 `RenderImage`；
       2. `gif`：使用 `image::codecs::gif::GifDecoder` 仅解首帧生成静态缩略图并按同款 `swap(0, 2)` Straight BGRA 构造，避免几十帧动图驻留显存；
       3. `svg`：核实 `gpui-pre 0.3.14/src/svg_renderer.rs:106` `pub struct ParsedSvg(usvg::Tree)` 字段私有且无尺寸查询方法、`arbiter-app` 亦未直连 `usvg`。新增纯 Rust 轻量解析函数 `parse_svg_root_dimensions(svg_bytes: &[u8]) -> Option<(f32, f32)>`，解析根 `<svg ...>` 的 `viewBox`（空格/逗号分隔取 `w, h`）或 `width`/`height`（支持可选 `px` 后缀、忽略 `%`）；缺失或非法时回退安全方框 `(max_w.min(max_h) as f32, max_w.min(max_h) as f32)`；算得 `scale = (max_w as f32 / svg_w).min(max_h as f32 / svg_h).min(1.0)` 后，使用 **`.floor().clamp(1.0, max_side as f32) as i32`** 计算 `(target_w, target_h)` 确保 **`target_w >= 1 && target_h >= 1`**（防极端长宽比图触发 `Pixmap::new` `InvalidSize`），随后调用 `svg_renderer.parse_svg(&bytes)` + `svg_renderer.render_parsed(&parsed, SvgSize::ExactSize(Size::new(DevicePixels(target_w), DevicePixels(target_h))))`；
       4. 坏图/解码失败：记录有界错误条目（共享 128 条 LRU 容量，按 `mtime/len` 键防重复后台解码）。
3. **零 `cx` 兼容清理队列与全路径主动回收接入点**：
   - 在 `ArbiterApp` 新增 `pending_image_evict_paths: Vec<PathBuf>` 与无 `cx` 辅助方法 `clear_attachment_image_preview(&mut self)`（置 `None` 同时把原路径压入 `pending_image_evict_paths`）与 `enqueue_image_evict_path(&mut self, path: PathBuf)`：
     - 不改动 `state.rs:9362` `close_all_modals(&mut self)` 与 `state.rs:22014` `clear_transient_board_context(&mut self)` 签名（保留 35+ 处调用与既有一致性单测 `test_clear_transient_board_context_preserves_workspace_isolated_views`）；
     - `main.rs:651, 1100`、`modals.rs:284, 484, 535, 13145` 及 `state.rs:9362, 19347, 20701, 20712, 20800, 20816, 20865, 21607, 21643` 全部改调 `clear_attachment_image_preview()`；`clear_transient_board_context` 在调 `_pure` 前暂存预览路径并在之后入队；
     - `state.rs` `close_open_tab` / `close_other_tabs` / `close_all_file_tabs` 关闭 `OpenFileKind::Image` 时入队待淘汰路径（若其他 Tab 或缓存仍引用同路径则在首帧消费时跳过），关闭 Markdown Tab 时调用 `cleanup_mermaid_host`；
     - `cleanup_deleted_workspace_path_state`（`state.rs:12925`）与 `execute_delete_workspace_path`（`state.rs:12980`）在 `open_files.retain` 前收集全部命中的 `OpenFileKind::Image` 路径（含 `ws_open_files_cache`）入队 `pending_image_evict_paths`、清理 `ThumbnailCache` 中匹配路径并清理已删 Markdown 的 Mermaid 宿主态；
     - `select_workspace`（`ws_changed == true`）、`remove_project_by_id` 与 `delete_workspace_by_id` 同步清理图片缓存、Mermaid 缓存与缩略图缓存；
     - `ArbiterApp::render` 首行先消费 `pending_image_evict_paths`（校验当前活跃引用后再从 `image_cache` 移出），紧接着执行 `flush_all_pending_image_drops(window, cx)` 持 `Some(window)` 释放全部待销毁 `RenderImage`。

#### 4.15.3 多工作区终端回滚上限收敛与后台非活跃动态裁剪（3A，零 PTY Host 协议改造）
1. **常量、既有单测与 `PtyEventListener` 全构造点对齐（`crates/arbiter-swarm/src/terminal.rs`）**：
   - 将 `DEFAULT_SCROLLBACK_LINES`（`:23`）从 `30_000` 降至 `5_000`；新增 `pub const BACKGROUND_SCROLLBACK_LINES: usize = 500;` 与 `pub const BACKGROUND_TRIM_GRACE_SECS: u64 = 120;`；
   - 同步更新 `crates/arbiter-swarm/src/terminal.rs:4878` 既有单元测试 `default_config_uses_30k_scrollback_and_osc52_only_copy`（调整 `5_000` 断言与填充行数，保持 OSC 52 验证完整）；
   - 在 `PtyEventListener`（`:233`）与 `ManagedTerminal` 新增 `suppress_title_events: Arc<AtomicBool>`，**同步更新全仓全部 4 处 `PtyEventListener` 结构体字面量**（生产 `:1332` 与测试 `:4786, :4886, :5167`）。
2. **`ManagedTerminal` 动态调整回滚上限契约（`terminal.rs`）**：
   - 当 `suppress_title_events.load(Ordering::Acquire)` 为 `true` 时，`PtyEventListener::send_event` 中 `TermEvent::Title` 与 `TermEvent::ResetTitle` 直接早退忽略（消除 `alacritty_terminal::Term::set_options` 重发 `Event::Title` 副作用）。
   - **复用既有方法**：直接复用 `terminal.rs:2114` 已存在的 `pub fn is_paste_submitting(&self) -> bool`，**严禁重复定义**；新增：
     - `pub fn max_scrollback(&self) -> usize`：读取 `TermState.max_scrollback`；
     - `pub fn clear_cached_snapshot(&self)`：清空 `self.cached_snapshot` 立即释放 `Arc<TerminalSnapshot>`；
     - `pub fn set_scrollback_limit(&self, new_limit: usize)`：
       1. 锁定 `self.state`；若 `st.max_scrollback == new_limit` 直接返回；
       2. 记录裁剪前历史行数 `before_hist = if st.term.mode().contains(TermMode::ALT_SCREEN) { st.primary_history_before_alt } else { st.term.grid().history_size() }`；
       3. 创建栈上 **RAII Drop Guard** 将 `self.suppress_title_events` 置 `true`（确保即使发生异常也必定在退出作用域时复位为 `false`），调用 `st.term.set_options(term_config_with_scrollback(new_limit))`（核实 `alacritty_terminal 0.26.0` `term/mod.rs:512-516`：`ALT_SCREEN` 下更新 `inactive_grid.update_history(new_limit)`、主屏更新 `grid.update_history(new_limit)`，触发 `Storage::shrink_lines` 在超 `MAX_CACHE_SIZE(1000)` 行时 `truncate()` 真实释放 `Vec<Cell>` 内存），随即 drop Guard 恢复 `false`；
       4. 更新 `st.max_scrollback = new_limit`；计算 `after_hist = before_hist.min(new_limit)`，将 `before_hist.saturating_sub(after_hist)` 累加至 `st.evicted_lines`，若处于 `ALT_SCREEN` 同步将 `st.primary_history_before_alt = after_hist`；
       5. **在释放 `st` 锁之前**执行 `self.revision.fetch_add(1, Ordering::Relaxed)`，随后释放 `st` 锁并调用 `self.clear_cached_snapshot()`，保证选区与搜索绝对行号零错位且并发读不会在快照清空后缓存旧行号。
3. **`SwarmHub` 活跃工作区追踪、全写入点同步与锁外 TOCTOU 双检裁剪（`hub.rs` & `state.rs`）**：
   - `SwarmHub` 新增 `active_workspace_id: Mutex<Option<Uuid>>` 及短锁读辅助方法 `active_workspace_id(&self) -> Option<Uuid>`（**零嵌套锁铁律**：严禁同时持有 `active_workspace_id` 与 `workspaces` 两把锁，彻底杜绝死锁）；`WorkspaceSwarmState`（`:239`）新增运行态字段 `backgrounded_at: Option<Instant>`（不持久化）。
   - **后台建端/跨区迁移补置 `backgrounded_at`**：在 `spawn_terminal_inner`（`hub.rs:1744-1760`）与 `move_terminal_to_workspace`（`hub.rs:6321-6339`）通过 `map.entry(ws_id).or_default()` 获取非活跃工作区写入终端时，若 `self.active_workspace_id() != Some(ws_id)`（先于获取 `workspaces` 锁读取）且 `ws_state.backgrounded_at.is_none()`，立即置 `Some(Instant::now())`，消除新建/迁移后台工作区永远不裁剪漏洞。
   - **全仓 7 处 `active_workspace_id` 统一收口同步**：
     - 在 `crates/arbiter-app/src/state.rs` 新增 `ArbiterApp::set_active_workspace_id(&mut self, next: Option<WorkspaceId>)`（变更时同步调用 `self.hub.set_active_workspace(next)`），覆盖并收口全部 7 处写入点：`ArbiterApp::new`（`state.rs:3040`，在重连托管终端前直调 `hub.set_active_workspace(active_workspace_id)`）、`focus_workspace_terminal`（`:5441`）、`select_workspace`（`:5494`）、`import_root_project_path`（`:5690`）、`remove_project_by_id`（`:6032`，确保移除项目切入曾裁剪工作区时立即恢复 5,000）、`delete_workspace_by_id` 空工作区分支（`:6432`）与 `confirm_import_standard_modal`（`:31717`）。
   - **`set_active_workspace` 与启动重连**：
     - `set_active_workspace(&self, active_ws_id: Option<Uuid>)` 先更新 `self.active_workspace_id`（短锁并立即释放），再加锁 `workspaces`：对切入的 `active_ws_id` 置 `backgrounded_at = None` 并收集需要从 `< DEFAULT_SCROLLBACK_LINES` 恢复至 `DEFAULT_SCROLLBACK_LINES`（`5_000`）的终端列表；对切离的非活跃工作区（若 `backgrounded_at.is_none()` 且非空）置 `backgrounded_at = Some(Instant::now())` 并对其终端调用 `clear_cached_snapshot()`；释放 `workspaces` 锁后对切入终端调用 `set_scrollback_limit(DEFAULT_SCROLLBACK_LINES)`。
     - `SwarmHub::attach_all_live_host_terminals`（`:12666`）：预先调用 `self.active_workspace_id()` 取当前活跃工作区，活跃工作区按 `DEFAULT_SCROLLBACK_LINES`（`5_000`）附着，非活跃后台工作区按 `BACKGROUND_SCROLLBACK_LINES`（`500`）附着并在入表时置 `backgrounded_at = Some(Instant::now())`。
   - **15s 巡检独立位置与锁外 TOCTOU 双检裁剪（`start_scheduler_loop`，`hub.rs:702`）**：
     - 15s（`ticks % 50 == 0`）裁剪分支**必须放在 `if let Some(sys_ref) = sys.as_ref()`（`hub.rs:757`）之外**独立执行（保证全终端 `Idle` 或仅 `shell` 时 `sys` 为 `None` 仍正常裁剪）。
     - 先调用 `let cur_active = hub.active_workspace_id();`（单独短锁），随后锁 `workspaces`：对 `Some(ws_id) != cur_active && !ws_state.terminals.is_empty() && ws_state.backgrounded_at.is_none()` 自动补置 `Some(Instant::now())`；收集满足 `Some(ws_id) != cur_active`、`backgrounded_at` 距今 `>= BACKGROUND_TRIM_GRACE_SECS (120s)`、`term.max_scrollback() > BACKGROUND_SCROLLBACK_LINES` 且 `!term.is_paste_submitting()` 的 **`(ws_id, term)`** 列表；**释放 `workspaces` 锁后**对每项执行前后双检：
       1. 裁剪前复查 `hub.active_workspace_id() != Some(ws_id) && !term.is_paste_submitting()`；
       2. 执行 `term.set_scrollback_limit(BACKGROUND_SCROLLBACK_LINES)`；
       3. 裁剪后二次复查若 `hub.active_workspace_id() == Some(ws_id)`（期间被 UI 切回前台导致 TOCTOU），立即补调 `term.set_scrollback_limit(DEFAULT_SCROLLBACK_LINES)` 恢复 5,000 行上限。
     - 全程零改动 `crates/arbiter-pty-host/` 协议与文件。

---

### 4.16 CLI 管理弹窗与全看板重复按钮/条幅全量去重治理（修订 12：Q1-A + Q2-A + Q3-A + Q4-A）

#### 4.16.1 CLI 工具管理弹窗更新联动与阶段协同控件去重（Q1-A + Q2-A + M-3）
1. **M-1（更新按钮联动去重、首开本地探测防跳过与既有 AI CLI 一键升级口径）**：
   - `crates/arbiter-app/src/state.rs:11760` `refresh_cli_detection` 在触发 `self.check_cli_updates_async(true, cx)` 时同步调用 `self.refresh_openspec_cli_status(true, cx)`，实现顶栏「检测更新」一键联动检测所有已启用 AI CLI 与核心引擎 OpenSpec CLI。
   - **首开本地探测防 busy guard 跳过远程刷新**：`state.rs:9568` `open_cli_settings` 首开并发触发 `check_cli_updates_async(false, cx)` 与 `refresh_openspec_cli_status(false, cx)`；为防止用户紧接着点击顶栏「检测更新」（`force_remote = true` / `check_remote = true`）被 `state.rs:11799`（`self.cli_checking_updates`）与 `state.rs:9919`（`self.openspec_cli_checking`）静默跳过，在 `ArbiterApp` 新增运行态字段 `cli_checking_remote: bool`、`cli_pending_remote_check: bool`、`openspec_cli_checking_remote: bool`、`openspec_pending_remote_check: bool`（默认 `false`）：
     - `check_cli_updates_async(force_remote, cx)`：若 `self.cli_checking_updates` 为 `true`，当 `force_remote && !self.cli_checking_remote` 时置 `self.cli_pending_remote_check = true` 后返回；空闲启动时置 `self.cli_checking_updates = true; self.cli_checking_remote = force_remote;`；异步完成回调复位 `app.cli_checking_updates = false; app.cli_checking_remote = false;`，若 `std::mem::take(&mut app.cli_pending_remote_check)` 为 `true` 则立即链式调用 `app.check_cli_updates_async(true, cx)`。
     - `refresh_openspec_cli_status(check_remote, cx)`：完全对称——当 `self.openspec_cli_checking && check_remote && !self.openspec_cli_checking_remote` 时置 `self.openspec_pending_remote_check = true` 后返回；完成回调复位 `openspec_cli_checking`/`openspec_cli_checking_remote` 并在 `std::mem::take(&mut app.openspec_pending_remote_check)` 为 `true` 时链式调用 `app.refresh_openspec_cli_status(true, cx)`。
   - `crates/arbiter-app/src/modals.rs:3340-3349` 顶栏 `modal-cli-recheck`「检测更新」按钮以 `let remote_checking = (app.cli_checking_updates && app.cli_checking_remote) || app.cli_pending_remote_check || (app.openspec_cli_checking && app.openspec_cli_checking_remote) || app.openspec_pending_remote_check;` 控制禁用与 `"检测中..."` 文案（首开仅做本地探测时允许立即点击并自动排入远程刷新；远程检测进行中或已排队时禁用并提示 `"检测中..."`）。
   - **顶栏「一键升级 (N)」沿用既有 AI CLI 批量升级口径**：`updatable_cli_count(&self)`（`state.rs:11780`）与 `run_cli_upgrade_all(&mut self, cx)`（`state.rs:12031`）保持既有口径（仅统计和批量升级已启用、已安装且检测到新版本的 AI CLI，不计入 OpenSpec CLI）；`modals.rs:3322-3338` `modal-cli-upgrade-all` 仅在 `updatable_cnt > 0` 时渲染 Primary「一键升级 (`{updatable_cnt}`)」，`updatable_cnt == 0` 时完全不渲染（消除灰置「全部已是最新」按钮）。仅 OpenSpec CLI 有更新时，顶栏不计入该项，直接由 OpenSpec CLI 卡片 Primary「立即升级」调用 `run_openspec_cli_action("upgrade", cx)` 单独升级。
   - `modals.rs:4148-4183` OpenSpec CLI 卡片移除独立的 `openspec-cli-check`「检测版本」按钮；`openspec-cli-upgrade` 仅在 `status.update_available` 时展示 Primary「立即升级」按钮，无新版本时不再渲染常驻文字「升级」按钮，而是收缩为与下方 AI CLI 卡片（`modals.rs:3036-3060`）一致的轻量纯图标 `.ghost().icon(LucideIcon::RotateCw).tooltip(...)` 强制升级按钮。
2. **M-2（挑刺自动回流上限归属收口）**：
   - 删除 `modals.rs:3829-3842` 冗余 `ws_replan_info` 计算与 `modals.rs:3902-3970` `render_global_stage_routes_card` 中的当前工作区步进器（`ws-replan-max-dec/inc/reset`）；全局弹窗仅保留 `modals.rs:3853-3900`「挑刺自动回流上限（全局默认）」，工作区独立覆写统一留在看板「方案 → 挑刺与校验」（`board/design_view.rs:1338-1398`）。
3. **M-3（移除独立推理强度重复下拉与默认强度可逆恢复）**：
   - 删除 `modals.rs:3675-3732` 独立 `global-stage-effort-{slot}` 下拉按钮（同步清理不再使用的局部变量 `cur_model_efforts`、`cur_model_for_eff`、`cur_effort`、`weak_effort` 避免编译警告），推理强度统一由左侧 `render_searchable_model_and_effort_picker` 弹层内嵌 effort 胶囊承接。
   - 同步确保 `render_searchable_model_and_effort_picker` 的模型内嵌 `eff_row`（`modals.rs:2175-2238`）支持点击当前已激活的 effort 胶囊切换回默认强度（`None`），避免移除外层下拉后丢失将已选模型恢复默认强度的入口。

#### 4.16.2 看板五大视图与终端区 P0 重复按钮与冲突横幅清理（11 项，Q3-A）
1. **方案挑刺阻塞双 Primary「修订方案」**：保留顶栏 `board/mod.rs:809-818`（`board-primary-design-revise`），删除结论卡片底部的 `board/design_view.rs:1544-1562`（`design-critic-revise-plan`）。
2. **方案挑刺同屏「方案挑刺」+「重新挑刺」**：`board/design_view.rs:1234-1243`（`design-critic-rerun`）仅当顶栏主 CTA 不是「方案挑刺」且已存在方案时显示（精确条件：`has_existing_plan && (critic_in.verdict_ok() || is_cur_block)`，从 `render_design_view` 向 `render_critic_subtab` / `render_critic_detail_pane` 透传 `has_existing_plan`），消除未审查/结论过期时与顶栏撞车及无方案时错显「重新挑刺」。
3. **规范校验错位只读仓提示**：删除 `board/design_view.rs:1690-1696` 错贴的「聚合根其余未挂载子仓天然只读可读，仅需改动代码时再挂载。」提示（仅保留在涉及仓库 `board/design_view.rs:2272-2278`）。
4. **需求「变更记录」顶部横幅重复「拉取同步」+ 拉取后叠弹旧 Diff 弹窗**：为 `board/req_view.rs:345` 补齐 `&& subtab != ReqSubTab::History`；`state.rs:19993` `safe_pull_external_spec_repo` 判断当前已位于「看板 → 需求 → 变更记录」（`app.active_tab == MainTab::Board && app.board_sub_view_for(ws_id) == BoardSubView::Requirement && app.board_req_subtab.get(&ws_id).copied().unwrap_or_default() == ReqSubTab::History`）时原地刷新快照与漂移状态，不再置 `app.show_external_drift_diff_modal = true` 叠弹重复 Diff 弹窗。
5. **需求孵化/未绑定空态双主按钮、误导文案与未绑定开发页「开始执行」**：
   - `board/mod.rs:739-898` 将 `primary_cta` 收敛为 `Option<AnyElement>`（顶栏右侧 `.when_some(primary_cta, ...)`）：
     - `BoardSubView::Requirement` 下：`!has_active_change` 且 `ready_discovery_id.is_none()` 时，顶栏主按钮展示「新建需求」（不再将触发 `NewRequirementMode::Incubate` 的按钮误标为「定稿需求」）；`ready_discovery_id.is_some()` 时维持「定稿需求」并调用 `quick_promote_discovery_now`；
     - `BoardSubView::Tasks` 下：`needs_change_bind`（`cfg.mode != FlowMode::Scratch && cfg.active_change.is_none()`）时返回 `None`，彻底移除点击仅跳回需求页的可用「开始执行」按钮。
   - 空态去重：`board/req_view.rs:1281-1289` 孵化空态删除重复的 `req-disc-empty-new`（「新建孵化」）；`board/mod.rs:1452-1460` 未绑定空态与 `board/req_view.rs:673-681` 提案空态删除重复的 `board-empty-new-req` / `req-prop-new-req`（「新建需求」，未绑定空态保留「绑定变更」`bind_popover`，提案空态在 `has_unpromoted_discovery` 时保留「查看孵化记录」）。
6. **方案涉及仓库「主仓: X ▾」与「设为主仓」重复**：保留详情顶栏 `board/design_view.rs:2223-2253`（`design-repos-primary-select`），删除卡片内 `design-repo-set-primary-btn`（`board/design_view.rs:2318-2330`）。
7. **开发任务详情 3 处告警条重复顶栏按钮**：
   - 删除空闲提示条 `task-detail-stop-hint-submit`（`board/tasks_view.rs:1547-1554`，保留「查看终端」「× 忽略」与 `stop_hook_hint_message` 原文）；
   - 删除离线告警条 `task-detail-offline-reopen`（`board/tasks_view.rs:1606-1613`，**严格保留单测锁死的 `offline_doing_banner_message` 原文及「重新派发」**）；
   - 待审任务熔断升级态：`board/tasks_view.rs:778-788` 详情顶栏通过主按钮在 `task.escalated` 时切换为「拍板通过」并调用 `this.board_resolve_escalation(key_adv.clone(), true, cx)`（非 `escalated` 维持「通过勾选」调用 `board_approve_task`，并确保 `state.rs::board_approve_task` 与 `board_resolve_escalation` 一致调用 `self.refresh_rail_spec_overview(cx)`），删除底部熔断告警条 `task-detail-esc-pass`（`board/tasks_view.rs:1473-1480`），告警条仅留提示与「重置轮次」（`task-detail-esc-continue`）。
8. **BUG 筛选为空 3 处「重置 / 重置筛选」收口为 1 处**：保留左栏列表头 `bugs-reset-filters-mini`（「重置」，`board/bugs_view.rs:686-700`），删除左栏空态 `bugs-empty-reset-filter`（`:760-774`）与右栏空态 `bugs-detail-reset-filter`（`:861-875`）。
9. **BUG 外部需求更新双「一键关联 / 拉取关联」去重**：`ext_update_detected` 为 `true` 时顶部 `top_banner`（`:933-949`）展示「一键关联 / 拉取关联」，详情头（`:1025-1048`）仅在 `!ext_update_detected` 时渲染 `bug-{bug_id}-hdr-link-ext`（保留「检查更新」与其它入口）。
10. **交付归档目标分支报错三处复读 + 弹层按钮重复**：
    - `board/deliver_drawer.rs:3421-3435` 顶部红条精简为汇总计数（`format!("有 {} 个仓库的目标分支无效（阻断归档），请在下方对应仓库改选有效分支或恢复默认。", invalid_target_reasons.len())`），具体目标分支与阻断原因仅留在对应仓库行（`:3663-3671`）；同步精简核验中三处复读；
    - `render_archive_base_picker` 输入自定义分支时保留搜索栏右侧「应用」（`:2526-2550`），删除列表中重复的「按输入设置」（`:2590-2635`）；「恢复默认」保留仓库行外显的 `drawer-archive-reset-base-*`（`:3614-3632`），删除弹层首行重复的「恢复默认目标基准」（`:2558-2588`）。
11. **终端区 `swarm_view.rs` 脏锁定红条与排队蓝条叠放冲突**：
    - `swarm_view.rs:233-239` 保留完整 `all_queued_peers` 专供草稿脏锁定红条（`:1268-1277`）统计并展示脏锁定终端积压待发消息条数（`{target_queued} 条消息等待发送`，绝不漏显积压数量）；
    - 派生 `non_dirty_queued_peers`（过滤掉 `dirty_locked_agents` 中的终端）专供蓝色「一键立即发送」排队横幅（`:1383-1471`），彻底杜绝脏锁定终端同屏叠放蓝条与展示点击必报错按钮，同时清理蓝条内不可达的 `target_dirty_locked` 分支。

#### 4.16.3 看板与终端区 P1 重复摘要、开关、双屏顶栏及 2 处顺带缺陷收口（9 项 + Q4-A）
1. **「外部代码交叉互审」Switch 单点收口**：保留开发副栏 `board/tasks_view.rs:332-339`，删除顶栏 `[···]` 菜单内的 `board-overflow-external-code-review-switch`（`board/mod.rs:1109-1130`）。
2. **交付页顶部摘要复读、雷达重复自检与等价重选按钮**：
   - 收口 `board/deliver_drawer.rs:303-369` 副栏右侧 `summary_text` 与 `scope_summary`（`:527-548`）及归档步骤 1/2 卡片（`:3061`、`:3368`、`:3646`）重复展示的待交付仓数、任务进度、变更标识与目标分支名（副栏保留协作模式与变更标识，不再与作用域栏/步骤卡复读同一计数；步骤 2 卡片头省略重复的 `slug` 胶囊）；
   - `render_consistency_radar`（`:675-746`）新增 `include_checks: bool` 参数，调用处（`:578-587`）传入 `!matches!(scope, DeliverScope::Tasks | DeliverScope::Bugs | DeliverScope::All)`，在已展示「本地自检」折叠卡的作用域隐藏雷达自检失败/需重验胶囊（若无其它雷达异常则返回 `None` 隐藏）；
   - `board/deliver_drawer.rs:1609-1635` 当 `scope == DeliverScope::All || repo.is_main_direct_spec_hub` 时隐藏与「全选」完全等价的「按作用域重选」按钮。
3. **方案挑刺卡片胶囊、回流黄条与错位校验按钮**：
   - `board/design_view.rs:1465-1471`：移除无条件渲染的 `outcome_label` 胶囊，仅在 `!version_aligned` 时渲染 `stale_verdict_pill_label(verdict.outcome)`（`version_aligned == true` 时仅由顶栏唯一 `status_pill` 表达通过/阻塞语义；完整保留 `stale_verdict_pill_label` 与单测 `:2969-2971`）；
   - `board/design_view.rs:1508-1565`：移除重复「修订方案」按钮后，卡片底部黄条仅在异常阻断态（`overlay.auto_critic_replan_rounds >= max_rounds || auto_suppressed`）渲染提示，普通态不再重复输出；
   - 删除「方案挑刺」详情头错位的 `design-critic-validate`「重新校验」按钮（`board/design_view.rs:1245-1256`）。
4. **方案涉及仓库左栏双黄点与重复角色行**：移除 `board/design_view.rs:2091-2099` 左栏待处理行右侧多余黄点，移除 `:2337` 卡片内重复的 `meta_kv("仓库角色", ...)`。
5. **方案副栏右侧 `design-subbar-critic-status` 与活跃派发条去重**：将 `board/design_view.rs:409-424` `dispatch_bar` 计算提前至 `right_slot`（`:348-375`）之前，仅在 `cur_subtab != DesignSubTab::Critic && dispatch_bar.is_none()` 时渲染 `design-subbar-critic-status`。
6. **BUG 详情页重复胶囊与时间线头芯片去重**：`board/bugs_view.rs:1474-1480` 改为 `Option<AnyElement>`，当 `bug.triage.is_none()` 时返回 `None` 不重复展示「待归因」胶囊；`:2013-2046` 移除时间线头与 `header_card`（`:1238-1285`）重复的 `原任务` / `修复任务` / `提案` 芯片（将修复任务状态与提案修订号按需并入顶部 `header_card` 已有芯片内）。
7. **测试版「共享物理仓提示」紧凑横幅单点上提（Q4-A）**：删除 `board/req_view.rs:418-419, 427`、`board/design_view.rs:25, 580-581, 592`、`board/bugs_view.rs:23, 887-888, 894` 三处分散挂载与无用 import，在 `board/mod.rs:1599` `top_bar` 下方单点渲染 `render_shared_physical_repo_compact_banner("board-shared-physical-repo-banner", &tokens)`（仅 `is_test_flavor()` 渲染，覆盖全部 5 主 Tab 及未绑定态，消除方案页多层横幅叠放）。
8. **模型选择器内外层重复「✎ 编辑模型」与「推理强度」收口**：移除 `swarm_view.rs:855-873, 921`（外层 `swarm-launch-edit-models`）与 `:923-980`（外层推理强度胶囊行），以及 `board/subbar.rs:1161-1188`（外层 `{id}-edit-models`）与 `:1227-1305`（外层推理强度按钮行），统一由内层模型选择器弹层承接。
9. **双屏模式 `swarm_view.rs` 顶栏与窗格头去重 + 2 处顺带缺陷修复**：
   - 双屏模式（`visible_terms.len() >= 2`，即 `show_pane_header == true`）精简 `swarm_view.rs:269-474` 顶栏左区，隐藏与下方窗格头（`:1661-1750`）重复的标题、模型胶囊、复制会话 ID 与关闭按钮，仅保留双屏状态与当前焦点指示；
   - 参数化 `board/subbar.rs:669-709` `render_board_session_selector` / `render_board_session_selector_weak` 并明确 `board/mod.rs:957` 顶栏 `[···]` 会话选择器各页面行为：新增 `(target_slot: StageSlot, target_phase_tag: Option<&'static str>)` 参数，并将 `:770` 不兼容 tooltip 中写死的 `"需求"` 改为按 `phase_tag_display_label(target_phase_tag)` / `target_slot` 动态格式化；4 处需求入口（`board/req_view.rs:1488`、`modals.rs:12622/13255/14258`）显式传入 `(StageSlot::Planning, Some(REQUIREMENT_PHASE_TAG))`。全仓 `board_dispatch_session` 仅由需求侧三处派发消费（`state.rs:17729/19378/22294`），因此 `board/mod.rs:957` 顶栏 `[···]` 菜单仅在 `cur_sub_view == BoardSubView::Requirement`（需求派发页）渲染 `board-overflow-session-selector` 并传入 `(StageSlot::Planning, Some(REQUIREMENT_PHASE_TAG))`；在 `Design` / `Tasks` / `Bugs`（由上方三槽位 `stage_agent_routes` 与页内专属派发入口驱动、不消费 `board_dispatch_session`）与 `Deliver`（非 AI 派发页）隐藏该选择器，既彻底消除非需求页按需求阶段过滤导致的兼容性误报，又严禁将 `planning`/`implement`/`critic` 终端写入需求专属 `board_dispatch_session` 破坏 `§4.9` 需求/技术方案阶段硬隔离。
   - 修正 `board/req_view.rs:1718` 方位指代文案，将 `"点击右上角「刷新探测」..."` 改为 `"点击左侧列表顶部的「刷新探测」..."`。

#### 4.16.4 保留 P2 跨级快捷入口与既有规范红线
- 保留 P2 跨级快捷入口：顶栏 `[···]` 跨级快捷动作、终端空态居中按钮、归档步骤 1「切回阶段交付」。
- 严守既有规范红线：顶栏 5 主 Tab（`需求 | 方案 | 开发 | BUG | 交付`）、单行活跃派发条、终端空闲提示条（`stop_hook_hint_message`）、离线 `Doing` 恢复横幅原文及单测（`offline_doing_banner_message`）、历史过期结论区分语义及单测（`stale_verdict_pill_label`）、全局默认与工作区覆写双层开关及破坏性二次确认。

### 4.17 左侧边栏目录级一键关闭打开中会话（修订 13A：Q1-A + Q2-A + Q3-A + Q4-A）

#### 4.17.1 范围、双层级入口与实时数量统计（Q2-A）
- **唯一目标对象**：仅针对 `SwarmHub` 当前工作区 `ws.terminals` 中的实时打开中会话（运行中终端与已退出但仍打开在界面中的终端，统计来源 `app.hub.workspace_terminals(ws.id)`），严禁触及历史会话记录与未恢复工作区的 `saved_terminals`。
- **工作空间级双入口（`crates/arbiter-app/src/workspace_rail.rs::render_workspace_block`）**：
  - 按 `let open_live_cnt = app.hub.workspace_terminals(ws.id).len();` 计算当前目录实时打开会话数；
  - 仅当 `open_live_cnt > 0` 时，在 `ws-actions-{ws.id}` 内 `+`（`ws-new-sess-{ws.id}`）与 `···`（`ws-menu-{ws.id}`）之间渲染轻量幽灵图标按钮 `ws-close-sessions-{ws.id}`（`Size::XSmall`，如 `LucideIcon::CircleX` 或 `LucideIcon::XCircle`，以编译为准），悬停提示 `"一键关闭此工作空间打开中的会话"`，点击调用 `open_rail_close_workspace_sessions(ws.id, &ws.name, cx)`；
  - 在工作空间 `···` 菜单（`:1062` 之后，位于「刷新加载会话 / 多选」附近）新增 `"一键关闭会话..."`：若 `open_live_cnt == 0` 置为禁用（或点击轻提示 `"当前目录暂无打开中的会话"`），有打开会话时弹出确认弹窗。
- **根项目级聚合入口（`workspace_rail.rs:427–516`）**：
  - 在根项目 `···` 菜单新增 `"一键关闭项目下打开的会话..."`，调用 `open_rail_close_project_sessions(pid, &p_name, cx)` 聚合该项目下全部虚拟工作空间与 Worktree 的实时终端；无打开会话时轻提示 `"当前项目暂无打开中的会话"`。

#### 4.17.2 状态分桶、Shell 提示与仅运行中防误关守卫（Q1-A + Q3-A + Q4-A）
- **状态分桶口径（`Q1-A + Q3-A`）**：
  - **已执行完毕桶（默认纳入关闭）**：`AgentState::Idle | AgentState::Exited`；
  - **正在执行中桶（默认不勾选，显式勾选后纳入）**：`AgentState::Busy | AgentState::Starting | AgentState::WaitingApproval`；
  - **纯 Shell 终端（`provider_id == "shell"`）**：沿用同一 `AgentState` 口径分桶，只要候选集合包含至少 1 个纯 Shell 终端，确认弹窗内必须显式展示提示：`"纯 Shell 终端关闭后无历史记录可恢复"`；AI 会话严格保留 `sessions.json` 与底层原生 CLI 历史，关闭后仍可从侧栏点击恢复。
- **统一轻量确认弹窗（`modals.rs::render_rail_close_sessions_modal`）**：
  - `state.rs` 新增 `RailCloseSessionsScope::{Workspace(WorkspaceId), Project(ProjectId)}`、`RailCloseSessionCandidate`、`PendingRailCloseSessions { scope, scope_label, include_running, items }` 及 `pending_rail_close_sessions: Option<PendingRailCloseSessions>`，纳入 `modals.rs:182` 与 `:215` 弹窗派发分支及 `state.rs::close_all_modals` 清理；
  - 弹窗展示：目标范围名称（工作空间或项目名）、状态统计（`已执行完毕 N` / `正在执行中 M`）、最多前 8 条待关闭候选预览（状态圆点 + `@agent` + 标题/所属工作区，超出部分提示 `... 以及另外 X 个`）及默认未勾选的复选框 `同时关闭正在执行中的会话 (M)`；
  - 勾选复选框后即时刷新候选预览列表与确认按钮上的待关闭数量，并展示提示：`"将中断正在执行的终端，并将其绑定的「进行中 / 待审查」看板任务释放回「待办」"`。
- **仅剩运行中会话守卫（`Q4-A`）**：
  - 当 `finished_count == 0 && running_count > 0` 时，弹窗依然正常打开，但 `include_running` 默认保持 `false` 且确认按钮**禁用**，并在按钮上方展示明确提示：`"当前所有打开中的会话均在执行中，请勾选上方选项后确认关闭"`，严禁未勾选直接关闭或自动预勾选。

#### 4.17.3 后端单锁批关闭与跨工作区焦点/分屏/缓存隔离修复（`hub.rs` + `state.rs`）
- **后端单锁批关闭（`crates/arbiter-swarm/src/hub.rs`）**：
  - 新增 `SwarmHub::close_terminals_batch(&self, workspace_id: Uuid, agent_names: &[String], include_running: bool) -> Vec<String>`：
    1. 单次持有 `self.workspaces.lock()`，仅扫描 `ws_state.terminals` 中 `agent_names` 包含的实时终端，绝不把未恢复工作区 `saved_terminals` 中的离线历史快照作为待关闭目标，亦不删除 `sessions.json` 或底层原生 CLI 历史；
    2. **锁内二次状态复核**：即便前端预览快照认为某终端曾为 `Idle`，锁内仍实时检查 `t.agent_state()`，若此时已跃迁为 `Busy`/`Starting`/`WaitingApproval` 且 `include_running == false` 则跳过不关闭，防止点击确认瞬间的竞态误杀；
    3. **未恢复工作区已附着 vs 未附着快照精准隔离**：重启恢复期 `attach_all_live_host_terminals` 可向尚未激活恢复的工作区（`!self.is_workspace_restored(workspace_id)`）附着实时终端，而 `save_terminals_disk`（`hub.rs:6040-6069`）会将实时终端与 `ws_state.saved_terminals` 合并落盘。因此批关闭在剔除被关闭实时终端并写入 `terminals.json` 前，必须同步针对本次真实从 `ws_state.terminals` 移除的 `closed_live` 列表调用 `remove_closed_live_from_saved_cache`（优先按 `host_terminal_id`、回退按 `agent_name`）**仅移除已关闭实时终端在 `saved_terminals` 中的对应条目**，完整保留同一工作区中其余未附着/从未打开的快照条目（保证首次切入该工作区既不会复活已关掉的附着终端，也不丢任何未附着历史快照）；
    4. **关联任务释放（对齐 `proposal.md §18` 并同步对齐单端 `close_terminal`）**：
       - `Doing`（非人工验收、非人工执行人且 `assignee == agent_clean`）→ `status = Todo, assignee = None, stop_hook_hint = false`；
       - `Review`（非人工验收且 `reviewer == agent_clean`，或 `reviewer.is_none() && assignee == agent_clean`）→ **`status = Todo`, `reviewer = None`, `review_delivered = false`, `stop_hook_hint = false`**（若 `assignee` 也命中 `agent_clean` 且非人工则同步置 `assignee = None`），写入 `session_released` 任务历史与时间线；同步修正既有 `close_terminal`（`hub.rs:1963-1979`）在 `Review` 仅清 `reviewer` 而未退回 `Todo` 的缺口；
       - `Todo`（非人工执行人且 `assignee == agent_clean`）→ 清 `assignee = None, stop_hook_hint = false`；
       - 同步取消命中终端在途审查（`CancelScope::TerminalClosed`）并清空 `ws_state.inboxes[agent_name]`；
    5. 每批次在释放锁前仅执行 1 次 `save_terminals_disk`、对受影响 overlay 执行 1 次 `try_save_overlay_disk`（或容错写盘并记日志）及 1 次 `save_inboxes_disk_locked`；释锁后统一终止 `to_kill: Vec<Arc<ManagedTerminal>>` 并仅触发 1 次 `self.notify_ui()`。
- **基于当前有效审查投递裁决 IPC 审查结论归属与桌面人工拍板保留（`crates/arbiter-swarm/src/flow.rs`, `protocol.rs`, `hub.rs`, `crates/arbiter-ctl/src/main.rs`）**：
  - **持久化字段、投递前计数器落盘与存量无令牌 `Review` 失效路径（全量 `#[serde(default)]` 兼容旧数据）**：
    - `crates/arbiter-swarm/src/flow.rs`：`WorkspaceFlowConfig` 新增 `#[serde(default)] pub next_review_dispatch_id: u64`（在 `hub.rs:6649` 配置保存/合并处取 `prev.next_review_dispatch_id.max(cfg.next_review_dispatch_id)` 防止并发配置覆写回退）；`FlowTask` 新增 `#[serde(default)] pub active_review_dispatch_id: Option<u64>`；
    - **计数器先持久化后投递（消除 `hub.rs:6487–6492` `save_flow_config_disk` 吞写失败致重启重提撞号）**：在 `hub.rs` 新增返回 `Result<()>` 的落盘助手 **`try_save_flow_config_disk(&self, ws_id: Uuid, cfg: &WorkspaceFlowConfig) -> Result<()>`**（底层采用 `arbiter_workspace::atomic_write_bytes`，严禁 `let _ =` 吞错），并抽取锁内共享分配器 **`allocate_and_persist_review_dispatch_id_locked(&self, ws_id: Uuid, ws: &mut WorkspaceSwarmState) -> Result<u64>`**：先按 `cfg` 计算 `next_id = cfg.next_review_dispatch_id.saturating_add(1).max(1)` 并构造 `next_cfg`，**首先调用 `self.try_save_flow_config_disk(ws_id, &next_cfg)?` 确认落盘成功**，仅在 `Ok(())` 后提交 `ws.flow_config = Some(next_cfg)` 并返回 `Ok(next_id)`。全仓 3 处分配点（`hub.rs:7159`、`hub.rs:8506`、`hub.rs:8854`）均在拼装/注入提示词与调用 `deliver_or_enqueue_with_meta_locked` 之前调用该分配器；**若持久化返回 `Err`，Fail-Closed 绝不向 PTY 或 `ws.inboxes` 入队/发送任何提示词、不写入 `in_flight_review_deliveries`、不改 `ws.flow_config` 与任务字段**（其中 `:7159`/`:8506` 转调 `mark_review_undelivered_in_ws_locked` 记录原始持久化错误 `NotAutoDelivered`，`:8854` 直接返回 `Err(e)` 使手动「派发独立审查」弹错、后台队列记为 `review_pending_undelivered`）；
    - **存量升级无令牌 `Review` 投递失效与在线审查端重派路径**：针对升级前已落盘为 `task.status == Review && task.review_delivered == true && task.active_review_dispatch_id.is_none()` 的存量任务，在 **`load_overlay_disk`（`hub.rs:6495`）** 与 **`sanitize_overlay_reviewers_locked`（`hub.rs:6850`，覆盖 `:6868–6882` 旧审查端仍在线的分支）** 均执行统一失效迁移：置 `t.review_delivered = false`、`t.reviewer = None`、追加 `FlowTaskEvent { kind: "review_token_invalidated", actor: "system", note: "升级前无令牌审查投递已失效，请在桌面端人工拍板或重新「派发独立审查」" }` 并落盘 overlay（保留在线原审查终端，不关闭该终端以便复用）；同时在 **`flow_deliver_code_review_for_change_with_pre_compact`（`hub.rs:8813–8820`）** 与 **`validate_code_review_identity_locked`（`hub.rs:2526`）** 中将"已有效投递"判定收紧为 **`task.review_delivered && task.active_review_dispatch_id.is_some()`**（不再以裸 `task.review_delivered` 返回 `Ok(false)`），确保在任何加载/内存时序下从桌面看板点击「派发独立审查」均可为存量无令牌任务（即使原审查端 `@R1` 仍在线）分配持久化新 `dispatch_id` 并成功重派；
    - **唯一置位点**：仅在 `hub.rs:2945–2946` Stage 3 `\r` 回调 `Ok(())` 且 `validate_code_review_identity_locked` 通过时原子写入 `task.reviewer = Some(id.target_agent.clone())`、`task.review_delivered = true`、`task.active_review_dispatch_id = Some(id.dispatch_id)` 并落盘 overlay；
    - **同步清零点**：所有置 `task.review_delivered = false` 或使审查失效/消费的路径（`close_terminals_batch`、`close_terminal`、`flow_submit_task_with_scope`、`enqueue_or_deliver_intercepted_reviews_locked`、`flow_approve_task`、`flow_manual_complete_task`、`flow_reject_task_with_findings`、`flow_resolve_escalation`、`flow_reopen_task`、`mark_review_undelivered_in_ws_locked`、`merge_openspec_tasks_with_revision_ex` 等）均同步清零 `task.active_review_dispatch_id = None`。
  - **协议、CLI 与提示词注入**：
    - `crates/arbiter-swarm/src/protocol.rs`：`IpcRequest::SpecApprove`、`IpcRequest::SpecReject` 与 `IpcRequest::TaskUpdate` 均新增 `#[serde(default)] pub review_dispatch_id: Option<u64>`（兼容旧 JSON 反序列化）；
    - `crates/arbiter-ctl/src/main.rs`：`spec approve` 与 `spec reject` 支持解析 `--review-dispatch-id <u64>`（兼容别名 `--dispatch-id`），同步更新 `print_help()`；
    - 在全仓 3 处经 `allocate_and_persist_review_dispatch_id_locked` 成功落盘并获取 `dispatch_id` 后、即将调用 `deliver_or_enqueue_with_meta_locked` 之前（`hub.rs:7159`、`hub.rs:8506`、`hub.rs:8854`，后者统一覆盖后台拉起 `PendingCodeReviewRequest` 与看板手动「派发独立审查」`state.rs:18764`），通过统一助手 `inject_review_dispatch_id_into_prompt` 将审查提示词中的命令注入 `--review-dispatch-id <dispatch_id>`。
  - **IPC 入口 vs 桌面入口严格隔离与 Fail-Closed 裁决规则**：
    - `handle_ipc` 内全部审查结论入口（`SpecApprove`、`SpecReject` 及兼容 `TaskUpdate { status: Done | Doing }`）路由至带强制守卫的 `flow_approve_task_from_ipc` / `flow_reject_task_with_findings_from_ipc`（永不采信 IPC 自报 `from_agent == "user" | "human"` 豁免校验）；**100% 原样保留非隔离任务的桌面进程内人工拍板入口**（`state.rs::board_approve_task -> flow_approve_task`、`board_resolve_escalation -> flow_resolve_escalation`、`flow_manual_complete_task` 及桌面打回弹窗直调）；
    - IPC 审查结论入口在 `self.workspaces.lock()` 内执行四重 Fail-Closed 前置校验（任一不满足即报错拒收，零修改 `overlay`/`tasks.md`/`bugs`/`findings`、零触发 `notify_ui()`）：
      1. `task.status == SwarmTaskStatus::Review && !is_manual_acceptance_task(task) && !task.escalated`：若任务已因关端退回 `Todo`、重领为 `Doing`、已 `Done`、属 `[人工验收]` 或已升级熔断等待桌面拍板，立即拒收；
      2. **必须存在当前有效审查投递**：强制 `task.review_delivered == true`、`task.reviewer == Some(expected_rev)` 且 `task.active_review_dispatch_id == Some(expected_id)`。若任务处于 `Review` 但无有效审查投递（含：**关闭 `external_code_review` 后重新提审致 `reviewer = None`**、开启外审但尚在排队/投递失败/触发熔断未自动投递、或已失效的升级前无令牌存量态），**IPC 一律 Fail-Closed 拒收**并明确提示：当前无有效审查投递，请在 Arbiter 桌面端人工拍板，或在看板点击「派发独立审查」生成新投递后再由指定审查终端携带 `--review-dispatch-id` 上报；
      3. **审查人与轮次令牌双匹配**：强制 `actor_clean == expected_rev` 且 **`review_dispatch_id == Some(expected_id)`**：
         - **同名审查人重新提审（含跨重启）**：关闭 `@R1` 释放回 `Todo` 后（即使期间重启 Arbiter 服务进程）重提并沿用同名 `@R1`，因 `next_review_dispatch_id` 已先持久化至 `spec_flow.json`，仍分配全新单调递增 `dispatch_id = #2`；旧 `@R1` 携带 `#1` 的迟到结论因 `1 != 2` 被彻底拒收，仅携带 `--review-dispatch-id 2` 的本轮结论放行；
         - **旧版 CLI 裸命令 / 无 ID `TaskUpdate(Done|Doing)`**：因 `review_dispatch_id == None`，一律 Fail-Closed 拒收并明确提示使用带 `--review-dispatch-id <expected_id>` 的新版 `arbiter-ctl` 或改由 Arbiter 桌面端人工拍板（严禁给旧裸命令开后门绕过防线）；
      4. 消费通过/打回后立即清 `task.active_review_dispatch_id = None` 与 `task.review_delivered = false` 防同轮重放。
- **跨工作区焦点/分屏/缓存隔离缺陷修复（`crates/arbiter-app/src/state.rs:9269–9344`）**：
  - 现有 `ArbiterApp::close_terminal` 在关闭任意 `ws_id` 终端时未校验 `self.active_workspace_id == Some(ws_id)`，导致在非活跃工作区关闭终端时会错误清空当前活跃工作区的 `collab_pair_names`/`review_target`、重置 `terminal_layout = TerminalLayout::Single`、覆盖 `active_terminal` 焦点并误调用 `refresh_openspec_snapshot(cx)`，同时未同步 `ws_active_terminal_cache`；
  - 抽取共享方法 `reconcile_closed_terminals_ui(&mut self, ws_id: WorkspaceId, closed_names: &[String], aborted_plan_needs_refresh: bool, window: &mut Window, cx: &mut Context<Self>)` 供 `close_terminal` 与 `confirm_rail_close_sessions` 共用：
    - 仅当 `self.active_workspace_id == Some(ws_id)` 时，才收敛 `collab_pair_names`、`review_target`、`terminal_layout`、`active_terminal`、`terminals` 焦点句柄、`ws_active_terminal_cache` 及按需 `refresh_openspec_snapshot(cx)`；
    - 当 `self.active_workspace_id != Some(ws_id)` 时，**零触碰**当前活跃工作区的焦点、分屏、协作者对与 `active_terminal`，仅当 `self.ws_active_terminal_cache.get(&ws_id)` 命中已关闭终端时将其更新为该工作区剩余首个终端或移除条目；
    - 批关闭完成后按受影响 `ws_id` 逐一收敛，置 `self.rail_sessions_cache_hash = 0` 触发侧栏角标与列表重算，并弹出结果通知（全部完毕时 `"已关闭 N 个已执行完毕会话"`；含运行中时 `"已关闭 N 个会话（含 M 个运行中）"`）。

### 4.18 并行开发收尾统一编译与原子即时逐条勾选（修订 13B：P1-A + P2-A + P3-A）

```mermaid
flowchart TD
    D["主 Agent 并发派发当前就绪波次 Subagent"] --> E["实现 Subagent 仅在写边界改码并作只读自查（严禁各自运行仓库级编译）"]
    E --> M{"是否开启 external_code_review?"}
    M -->|"否 (has_external_reviewer=false)"| N1["每收到 1 个 Subagent 完成汇报"]
    N1 --> N2["主 Agent 单点 arbiter-ctl spec done &lt;task-key&gt; '摘要'（两阶段原子写盘 + 刷新看板）"]
    N2 --> WAIT_N{"当前波次是否全部汇报?"}
    WAIT_N -->|"否"| N1
    WAIT_N -->|"是"| N3["主 Agent 按业务子仓统一编译 1 次（默认跳过测试）"]
    N3 -->|"编译暴露某任务错误"| N4["立即 arbiter-ctl spec reopen &lt;task-key&gt; '统一编译失败...'（对称两阶段落盘+重开直完成Bug）-> 修复重编 -> 重调 spec done"]
    N4 --> N3
    N3 -->|"编译通过"| N5["派发独立只读 Reviewer Subagent（阻塞项同走 reopen -> 修复 -> 统一编译 -> spec done）"]
    M -->|"是 (has_external_reviewer=true)"| Y1["当前就绪波次编码汇聚后按受影响业务子仓统一编译 1 次（跳测试）"]
    Y1 -->|"编译通过"| Y2["逐项 arbiter-ctl spec submit &lt;task-key&gt; '摘要' -> 外部 approve 置 Done（迟到旧结论由 IPC 拒收）"]
    Y2 -->|"解锁下游依赖任务 (claim 校验通过)"| D
```

#### 4.18.1 `arbiter-ctl spec done` / `spec reopen` 对称两阶段落盘、全合并入口隔离、跨重启边界与同进程故障点（P3-A）
- **协议与 CLI（`protocol.rs`、`arbiter-ctl/src/main.rs`）**：
  - `crates/arbiter-swarm/src/protocol.rs` 在 `IpcRequest` 新增 `SpecDone { key: String, #[serde(default)] note: Option<String> }`；
  - `crates/arbiter-ctl/src/main.rs` 在 `spec` 子命令新增 `"done"` 分支（支持 `arbiter-ctl spec done <task-key> ["完成摘要"]`，自动去除前导 `#` 并拼接可选摘要），同步更新 `print_help()` 命令清单。
- **Hub 原子完成、三道硬守卫与关联 Bug 可回退闭合（`crates/arbiter-swarm/src/flow.rs`, `hub.rs`）**：
  - `SwarmHub::handle_ipc` 新增 `IpcRequest::SpecDone { key, note }` 分支：先 `self.refresh_flow_from_tasks_file(env.workspace_id)`，再调用 `self.flow_complete_task_direct(env.workspace_id, &key, &actor, note)`；
  - **三道硬守卫（`flow_complete_task_direct` 锁内强制校验）**：
    1. **外部互审开关硬守卫**：若 `cfg.external_code_review == true`，立即返回错误（`"当前工作区已开启外部交叉审查，请使用 arbiter-ctl spec submit <task-key> \"改动摘要\" 提交审查"`）；
    2. **`[人工验收]` 可信入口硬守卫**：共享本地 IPC 令牌不认证请求方自报的 `from_agent`（禁止依赖 `is_human_actor(&actor_clean)` 放行 IPC 请求）。因此 **`flow_complete_task_direct`（IPC `SpecDone` / `arbiter-ctl spec done`）对任何 `is_manual_acceptance_task(task)` 一律无条件拒绝**（即便调用方自报 `ARBITER_AGENT_NAME=human` / `"user"` 或空串也同样拒绝），返回 `"任务 #<key> 为 [人工验收] 任务，CLI/IPC 通道禁止直接完成，请在 Arbiter 桌面端看板由人工确认完成"`；桌面进程内人工验收弹窗继续走独立可信入口 `SwarmHub::flow_manual_complete_task`（不经过 IPC）；
    3. **禁触发 `AdvanceMode::Auto` 自动续派**：与 `flow_manual_complete_task` 不同，明确不包含 `AdvanceMode::Auto` 单任务自动续派块，避免打乱主 Agent 并行波次编排。
  - **关联 Bug 直完成闭合与 `spec reopen` 同步回退（全量收敛在克隆体上准备）**：
    - 在 `crates/arbiter-swarm/src/flow.rs` `BugRecord` 新增 `#[serde(default)] pub closed_by_direct_done: bool`（兼容旧持久化）；
    - `flow_complete_task_direct` 在克隆 `next_overlay` 上对 `b.closed_at.is_none() && b.fix_task_key.as_deref() == Some(key)` 的缺陷置 `b.closed_at = Some(now)`、`b.close_reason = Some("任务直接完成")`、`b.closed_by_direct_done = true` 并追加 `BugEvent { action: "closed", note: "修复任务直接完成" }`（不提前写入 `bugs/` 永久回归文档，避免失败回退遗留孤儿文件；`flow_approve_task` 与 `flow_manual_complete_task` 闭合缺陷显式置 `closed_by_direct_done = false`）；
    - `flow_reopen_task`（`hub.rs:10871`）在克隆 `next_overlay` 上重开 `key` 时，仅对 `next_overlay.bugs` 中满足 `b.fix_task_key.as_deref() == Some(key) && b.closed_at.is_some() && b.closed_by_direct_done` 的缺陷同步重开（清 `closed_at = None`、`close_reason = None`、`closed_by_direct_done = false` 并追加 `BugEvent { action: "reopened", note: "关联修复任务重开，同步撤销直完成关闭" }`），绝不影响人工关闭或外审通过（`closed_by_direct_done == false`）关闭的 Bug。
- **两方向对称两阶段原子落盘、补偿回滚、全合并入口隔离、跨重启持久化侧文件与同进程可控故障点**：
  - 在 `crates/arbiter-plugin/src/openspec.rs` 将 `set_openspec_task_done_by_key` 改用 `arbiter_workspace::atomic_write_bytes` 原子写盘，并新增 `set_openspec_task_done_by_key_checked(...) -> Result<bool>` 返回本次是否真实由旧状态改写为目标状态 `changed`（原签名保持返回 `Ok(done)` 兼容既有调用方）；
  - 在 `crates/arbiter-swarm/src/hub.rs` 新增返回 `Result` 的落盘助手 **`try_save_overlay_disk`**（基于 `arbiter_workspace::atomic_write_bytes`，禁止 `let _ =` 吞错）与 **`try_update_workspace_task_done_state`**（当 `tasks_paths` 非空时找不到文件、匹配不到任务行或写盘失败一律返回 `Err`，禁止静默返回 `()`；仅 `Scratch` 模式空路径返回 `Ok(None)`）；
  - 抽取锁内共享助手 **`apply_task_done_state_two_phase_locked`**，供 **`flow_complete_task_direct`（`target_done = true`）与 `flow_reopen_task`（`target_done = false`）对称共用**，严格执行相同三步顺序：
    1. **阶段 0 仅在克隆 `next_overlay` 上暂存变更**：严禁在双侧写盘均成功前修改 `ws.flow_overlays` 内存映射；
    2. **阶段 1 写入 `tasks.md`**：执行 `try_update_workspace_task_done_state(&tasks_paths, key, &title, target_done)?`；失败直接返 `Err`，内存与双侧磁盘保持原样，不调用 `notify_ui()`；
    3. **阶段 2 写入 overlay 磁盘（含失败补偿与双侧失败隔离）**：执行 `try_save_overlay_disk(&self.arbiter_home, workspace_id, &skey, &next_overlay)`：
       - 若成功：提交 `next_overlay` 至 `ws.flow_overlays`、移除 `ws.pending_task_sync_quarantine` 中的 `(skey, key)` 并原子更新/删除侧文件 `<ws_dir>/task_sync_quarantine.json`、清理 `CancelScope::TaskInvalidated` 与 `same_task_auto_hops`、`mark_workspace_spec_dirty_locked`，释锁后 `notify_ui()`（重复调用保持幂等）；
       - 若失败且阶段 1 `changed == false`（或 `Scratch` 模式）：直接返 `Err`，零内存改动、零 `notify_ui()`；
       - 若失败且阶段 1 `changed == true`：立即执行反向补偿 `set_openspec_task_done_by_key(&tp, &sub_key, &title, !target_done)`——补偿成功返 `Err` 明确告知已回滚 `tasks.md` 为原勾选状态，保持 `ws.flow_overlays` 原样且不 `notify_ui()`；
       - **若补偿亦失败（双侧写失败）**：在 `WorkspaceSwarmState` 维护按 `(skey, task_key)` 索引的 `pending_task_sync_quarantine: HashMap<(String, String), TaskSyncQuarantineEntry>`，立即写入内存隔离键并尝试通过 `arbiter_workspace::atomic_write_bytes` 持久化至独立侧文件 **`<arbiter_home>/workspaces/<ws_id>/task_sync_quarantine.json`**（正常情况下零创建，仅双侧失败时落盘），保持内存 `ws.flow_overlays` 原态、不 `notify_ui()`，返回复合错误（若侧文件写入也因工作区目录只读/磁盘满失败，则在错误中显式追加持久化失败与禁止恢复前重启的告警）。
  - **所有直接 Markdown 合并入口统一隔离（消除 `flow_sync_design_from_disk` 绕过缺口）**：
    - 全仓 `hub.rs` 存在 **2 处**生产直接合并入口：`sync_and_get_flow_tasks_inner`（`hub.rs:7247`，覆盖普通刷新、看板轮询、`spec status`、`handle_ipc` 前置刷新）与 **`flow_sync_design_from_disk`（`hub.rs:10372`，覆盖 `arbiter-ctl spec sync-design` 与桌面方案同步）**；
    - 抽取唯一共享锁内助手 **`merge_openspec_tasks_respecting_quarantine_locked`**（先调 `ensure_task_sync_quarantine_loaded_locked` 从 `<ws_dir>/task_sync_quarantine.json` 懒加载恢复隔离表，再提取当前 `skey` 隔离键集合传入 `merge_openspec_tasks_with_revision_ex`），上述 **2 处直接合并入口一律改经该共享助手调用**；
    - 处于隔离中的任务在任何直接合并入口均**严格保留原 `prev.status`、`prev.reviewer`、`prev.review_delivered`、`prev.active_review_dispatch_id`、`prev.history` 及关联 `overlay.bugs` 原状**（既不因失败 `spec done` 残留 `[x]` 误判为 `Done`/`Review` 或产生 `newly_intercepted`，也不因失败 `spec reopen` 残留 `[ ]` 误降为 `Todo`），**直到后续经对称两阶段事务入口 `flow_complete_task_direct`（`arbiter-ctl spec done`）或 `flow_reopen_task`（`arbiter-ctl spec reopen` / 桌面看板「重开待办」）双侧写盘成功**，方提交新状态并清除内存与侧文件条目；
    - **桌面审批/人工完成前置隔离守卫（保持非隔离正常路径原样不变）**：`flow_approve_task`（`hub.rs:8943`）、`flow_manual_complete_task`（`hub.rs:9099`）与 `flow_resolve_escalation`（`hub.rs:9468`）保留非隔离任务的原有桌面处理逻辑不重构，但在锁内起始处先调用 `ensure_task_sync_quarantine_loaded_locked` 检查 `(skey, key)` 是否命中 `ws.pending_task_sync_quarantine`；一旦命中隔离，**立即返回明确可操作错误、零修改 `overlay`/`tasks.md`/`bugs`/`task_sync_quarantine.json`、零触发 `notify_ui()`**，提示先修复文件/目录权限并执行 `arbiter-ctl spec done <key>` 或 `arbiter-ctl spec reopen <key>`（或看板「重开待办」）完成双侧幂等恢复并清除隔离后，再执行桌面审批或人工完成（注：对开启 `external_code_review` 或 `[人工验收]` 且因 `spec reopen` 失败入隔离的任务，`spec reopen` 与桌面「重开待办」均不受外审/人工验收守卫限制，可直接执行双侧恢复）。
  - **失败后重启的可恢复边界**：
    - **侧文件落盘成功场景（含 `flows/` 只读、单文件写异常、同进程调试故障哨兵）**：进程重启后，首次对该工作区执行任意直接合并入口（普通对账或 `spec sync-design`）都会经 `ensure_task_sync_quarantine_loaded_locked` 从 `task_sync_quarantine.json` 恢复隔离，**重启后首次及后续普通对账与 `sync-design` 同样严格保留原任务、历史与关联 Bug 状态**，故障解除后重跑 `spec done` 或 `spec reopen` 即幂等收敛并清除 `task_sync_quarantine.json`；
    - **极端不可落盘场景（连工作区根目录 `<ws_dir>` 本身不可写/磁盘满导致 `task_sync_quarantine.json` 也写失败）**：当前存活进程内仍受内存隔离全入口保护；若用户在未恢复前强行重启进程，因侧文件缺失，重启后将回退按磁盘 `tasks.md` 事实源对账，需在错误提示中明确告知此边界及关联 Bug 人工核对要求。
  - **同一服务进程中可实时解除的故障点与验收边界**：
    - 真实父目录只读故障：`atomic_write_bytes` 在父目录建临时文件并 `rename`，`chmod 555 <change_dir>` 触发阶段 1 失败，`chmod 555 <ws_dir>/flows/` 触发阶段 2 失败且可完整验证 `tasks.md` 补偿成功与 `task_sync_quarantine.json` 落盘；
    - 仅在 `#[cfg(debug_assertions)]` 下于 `apply_task_done_state_two_phase_locked` 实时检查工作区哨兵文件 **`<ws_dir>/.debug-task-sync-fault`**（内容为 `overlay_and_rollback_fail` 时模拟阶段 2 写盘失败 + 补偿回滚失败；Release 编译完全剔除，零生产面风险），**无需重启服务进程即可在同一个长驻 Arbiter 进程中动态写入启用、验证隔离对 `sync_and_get_flow_tasks_inner`/`spec status`/`flow_sync_design_from_disk` 全生效、再删除哨兵文件实时解除故障并同进程重跑命令幂等收敛**（同时支持保留哨兵重启服务进程验证 `task_sync_quarantine.json` 跨重启隔离恢复）。

#### 4.18.2 并行开发与分组派发提示词统一编译改造（P1-A + P2-A + `openspec.rs` / `hub.rs`）
- **并行开发提示词重构（`crates/arbiter-plugin/src/openspec.rs::prepare_openspec_parallel_apply_dispatch_ex`）**：
  - 同步调整长模板与 `short_mode_hint` 的双分支指令：
    - **双分支均禁止并发 Subagent 独立跑仓库编译（P1-A）**：无论 `has_external_reviewer == false` 还是 `true`，均明确**严禁**同仓库并发实现的各 Subagent 各自运行仓库级编译/静态检查命令（避免多线程并发触发 `target/` / 构建锁竞争），Subagent 仅在各自写边界内修改代码并作只读自查后直接汇报；由主 Agent 按业务子仓**统一执行编译与静态校验**（默认跳过测试）。
    - **无外部审查分支（`has_external_reviewer == false`，P2-A + P3-A）**：指导主 Agent **异步并行**拉起各 Subagent，每当收到一个 Subagent 的完成汇报，**立即**由主 Agent 单点顺序执行 `arbiter-ctl spec done <task-key> "摘要"` 原子勾选 `tasks.md` 并刷新看板（严禁攒到最后统一编译后批量勾选，亦严禁手改 `[x]`）；全量汇报汇总并完成统一编译后，若发现某任务存在编译或类型错误，**立即**对其执行 `arbiter-ctl spec reopen <task-key> "统一编译失败: ..."` 取消勾选回退待办（同步重开其直完成闭合的 `fix_task_key` Bug），修复并再次统一编译通过后重新调 `arbiter-ctl spec done`；最后再启动独立只读 Reviewer Subagent 交叉复审。
    - **外部审查分支（`has_external_reviewer == true`，按就绪波次推进）**：明确**按当前就绪波次（无未完成前置依赖的任务集合）**循环推进——每波次并发 Subagent 同样禁止各自编译；本波次编码汇聚后由主 Agent 按受影响业务子仓统一编译 1 次（默认跳过测试），编译通过后逐项执行 `arbiter-ctl spec submit <task-key> "改动与校验摘要"`（维持严禁预先手改 `[x]`），等待外部 Reviewer `arbiter-ctl spec approve` 置 `Done` 解锁下游依赖任务（满足 `hub.rs:8275` `flow_claim_task` 的 `is_task_blocked` 前置依赖约束）后再进入下一就绪波次，防止存在 `A -> B` 依赖时全波次等待导致 `B` 无法认领。
  - 同步更新 `openspec.rs:8736–8782` 既有单测 `parallel_apply_dispatch_branches_on_external_reviewer` 中被模板文案变更影响的断言（匹配新的禁止并发编译、按就绪波次统一编译、`spec done` 与 `spec submit` 指令），确保 `--all-targets` 编译一致。
- **分组派发提示词对齐（`crates/arbiter-swarm/src/hub.rs:7988, 8012–8064`，`flow_dispatch_group`）**：
  - `SwarmHub::flow_dispatch_group` 仅筛选 `!is_task_blocked` 的**当前就绪任务列表（`ready_keys`）**进行派发；因此按 `cfg.external_code_review` 生成提示词时**严禁出现「整组收尾」措辞**，严格按**本次已派发的就绪任务（当前波次）**生成一致指令：
    - 开启外部审查（`cfg.external_code_review == true`）：指导**仅对本次已派发的当前就绪任务（`ready_keys`）**依次完成编码（禁止逐项或并发运行仓库级编译），**本次已派发就绪任务全部编码完成后**按受影响业务子仓统一编译 1 次（默认跳过测试），编译通过后逐项执行 `arbiter-ctl spec submit <task-key> "摘要"`（严禁预先手改 `[x]`），等待外部 `spec approve` 置 `Done` 解锁组内存在依赖的后续任务后再进入下一波次；
    - 关闭外部审查（`cfg.external_code_review == false`）：指导**针对本次已派发的当前就绪任务（`ready_keys`）**每完成一项立即调用 `arbiter-ctl spec done <task-key> "摘要"`（严禁手改 `[x]`），**本次已派发就绪任务完成后**按受影响业务子仓统一编译 1 次（默认跳过测试），若发现失败项立即调用 `arbiter-ctl spec reopen` 取消勾选（同步重开直完成闭合 Bug）修复重编后再 `spec done`，待前置任务置 `Done` 解锁下游依赖任务后再推进下一波次。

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
| 测试版仅从正式版纯结构导入时的风味越界、同目录误触发与零会话/零私有文件隔离（修订 7B + 修订 10：1A） | `is_test_flavor() == false` 下空态仅单按钮「导入项目」且 3 处导入入口与菜单完全不渲染、不注册；`ensure_distinct_homes`（复用 `lib.rs::normalize_compare_path`）作为库级防线直接拒绝同路径自导入（桌面端污染 `ARBITER_HOME` 由风味守卫提前回退）；使用纯只读 `load_registry_readonly` 加载 `~/.arbiter/` 零写入，并直接在应用当前唯一活跃 **`&mut ProjectStore` 实例上合并与保存**（严禁另建临时 `ProjectStore`）；为新工作区直接生成全新 `Uuid::new_v4()`，唯一「默认」虚拟空间 1:1 映射；**彻底移除 `standard_import.rs` 中全部会话与工作区私有文件复制/脱敏函数、`alloc_non_conflicting_ws_id`、`warnings` 字段及 `lib.rs` 对应重导出，亦移除无用 `SwarmHub::invalidate_workspace_disk_caches`；确认导入后、绑定变更或开启会话前严禁读取或写入 `sessions.json`/`terminals.json`/`spec_flow.json`/`flows/*.json`/`flows/*-proposal-baseline.md`/`discoveries.json`/`bugs[].attachments`/`prompts/` 及运行态文件，禁写全局 `sessions_v2_migrated`**；`CriticVerdict.suppress_auto_replan` 仅作 `#[serde(default)]` 历史只读兼容字段保留；`refresh_rail_spec_overview(cx)` 刷新左侧栏磁盘 `openspec/` 概览（看板在手动绑定变更后加载） |
| 复用同阶段会话/`tasks.md` 勾 `[x]` 自动复用按阶段开关前置压缩与原生排队边界（修订 7C：3A+3C） | 仅针对 `ReusePhaseSession` 与自动复用 `code_review:<skey>`（归属 `critic`）；按 `StageRouteSlot.pre_compact_on_reuse`（默认 `false` 关闭）控制，内置仅 `claude`/`codex`/`agy` 声明 `compact_cmd = "/compact"`（`gemini`/`opencode` 保持 `None` 未验证默认不压缩）；仅 `Idle` 时由 `try_submit_pre_compact_if_idle` 单行独立写入 `<cmd>\r`（失败仅告警直接发提示词不阻断不置脏锁），随后按既有 `inject_bracketed_paste` 路径注入业务提示词交由 CLI 原生队列排队；非 `Idle` 不发压缩命令走既有排队；压缩结束 `NotifyState(Idle)` 仅置 `1s` 缓冲与视觉提示不误判任务完成；`claude`/`agy` Stop Hook、`codex 0.175.0` 短暂空闲与 `agy queuedMessages=send-immediately` 并入行为均列入实机验证与降级说明；手动 `/compact`、选端及新建不变 |
| 检查更新弹窗超长版本号、窄窗缩放与异常发布说明/时间格式降级（修订 8：1A+2A+3A） | 最小拖拽尺寸锁定 `580×460` 配合外框 `.p_4().gap_2p5().overflow_hidden()`、`content_area` `.flex_1().min_h(px(0.))` 与测试版列表响应式 `max_h(110/72px)` 保证列表展开时底栏 100% 可见、列表收起时自然 `≥ 180px`；全链路 `min_w(px(0.))` 与右侧控件 `flex_shrink_0()` 保证超长测试版号/分支名仅截断（悬停可见完整原文）而不挤出复选框、关闭按钮或操作按钮；`strip_redundant_release_notes_heading` 仅移除匹配 `Arbiter` 与 `发布说明` 的首个 1–3 级 ATX 标题，非标准格式或剥离为空时原样保留；`format_updater_published_at` 零依赖统一转换为北京时间（UTC+8）并在解析异常时原样回退；`TextViewStyle` 与 `.dropdown_caret` 以编译结果为准按同等效果兜底且保留深浅主题色与语法高亮；不改动网络探测或超时逻辑 |
| 双风味跨目录污染、共享物理仓与原生 CLI 会话边界降级（修订 9 + 修订 10） | `arbiter_home()`（含 `self_check`）按提升至 `lib.rs` 的 `normalize_compare_path` 判等对端默认目录（即使目录尚未创建），命中记录一次性 stderr 告警及桌面首帧可见通知并自动回退；`relaunch_app` 保留合法非对端自定义 `ARBITER_HOME` 而 `launch_installed_app` 清空全部 `ARBITER_*`（macOS `open` 环境隔离需实机核验）；`LastRunRecord.flavor` 缺失即自动回填，冲突弹窗给出路径/风味与恢复指引；`ActiveIpcRecord.flavor`（`IpcFlavorMismatchError` 非瞬态零重试）与 `IpcRequestEnvelope.client_flavor`（`IPC_ERR_FLAVOR_MISMATCH`）对 `None` 旧格式兼容；`claude`/`gemini` 按 `{{arbiter_ctl}}` 共享常量（含 `merge_claude_user_prompt_submit_hook`）单条字面量迁移并保留自定义命令，Windows Claude/Gemini Shell 在未实机确认前保持 `arbiter-ctl` 不变；全局 Agy 插件按 5 态决策表同写同跳 `plugin.json`/`hooks.json`；导入新工作区直接生成全新 `Uuid::new_v4()` 且确认导入后绑定变更前零会话/零私有文件写入，忽略早期存量会话兼容处理；测试版看板顶栏下单点紧凑提示（覆盖 5 主 Tab + 未绑定态）与 5 处写操作/导入弹窗完整版提示，以及「会话管理」按需发现 + 条件化两行删除原生 CLI 会话警示（2A）均不阻断正常操作 |
| 长时间运行内存与显存治理边界（修订 11：1A+2A+3A） | **`DeferredDraw` 不快照 `image_cache_stack` 且禁额外 Flex 盒**：使用 `Div::image_cache` 零额外布局盒直接挂载于 `main.rs:606` `v_flex()` 与 `modals.rs:269` `div().image_cache(...).id("arbiter-modal-backdrop")`（严禁外包 `image_cache(...).size_full()` 挤垮主界面）；**同帧 `MetalAtlas` 防覆写**：所有缓存（`BoundedLruImageCache`/`MermaidRenderCache`/`ThumbnailCache`）严禁在 `load`/`paint` 内同步 `cx.drop_image(..., Some(window))`，淘汰与清理纹理统一压入 `pending_drop_images` 于下帧 `ArbiterApp::render` 首行统一释放，并在 `observe_release` 兜底；无 `cx` 路径（`close_all_modals`/`clear_transient_board_context`/删除文件）经 `pending_image_evict_paths` 异步消费；光栅缩略图保留 EXIF 方向且使用 **Straight（非预乘）BGRA** 仅 `swap(0, 2)`，SVG 轻量解析根 `<svg>` `viewBox`/`width`/`height` 并 `.floor().clamp(1.0, max_side)` 防 `ParsedSvg` 私有不可读与 `InvalidSize`；Mermaid 按 `(source_hash, is_dark, out_w, out_h)` 建键、8 档保留 2× Retina 高倍、`in_flight` 去重+窗口关闭 `Err` 清理+有界失败标记及 `MERMAID_HOST_INDEX` 按宿主清理；全仓 7 处 `active_workspace_id` 统一同步至 `SwarmHub`，后台建端/迁移补置 `backgrounded_at`，`sys.as_ref()` 之外 15s 巡检锁外裁剪前后双检防 TOCTOU，零嵌套锁，复用既有 `is_paste_submitting`，Drop Guard 保护 `suppress_title_events`，`revision` 在释放 `st` 锁前递增并同步 4 处 `PtyEventListener` 字面量与 `terminal.rs:4878` 断言；不改 `arbiter-pty-host` 协议 |
| CLI 管理弹窗与全看板重复按钮/条幅去重边界（修订 12：Q1-A+Q2-A+Q3-A+Q4-A） | `state.rs` 通过 `cli_checking_remote`/`cli_pending_remote_check` 与 `openspec_cli_checking_remote`/`openspec_pending_remote_check` 区分首开本地探测与手动远程探测并自动链式补跑，防止并发点击「检测更新」被 busy guard 跳过；顶栏「一键升级 (N)」沿用既有 `updatable_cli_count` 与 `run_cli_upgrade_all` 的 AI CLI 批量升级口径（不含 OpenSpec CLI，仅 OpenSpec 有更新时由卡片「立即升级」升级、顶栏不计入）；`board/subbar.rs` 参数化目标阶段且 `board/mod.rs` 顶栏 `[···]` 会话选择器仅在 `BoardSubView::Requirement` 渲染（其余 Tab 隐藏），严格消除跨页误报并守住需求/技术方案阶段硬隔离；`swarm_view.rs` 将排队列表拆为完整 `all_queued_peers`（专供脏锁定红条准确展示待发条数防漏显）与过滤 `dirty_locked_agents` 后的 `non_dirty_queued_peers`（专供排队蓝条防叠放及必报错按钮）；`tasks_view.rs` 熔断通过主按钮复用 `board_resolve_escalation(..., true)` 并使 `board_approve_task` 对齐刷新 `refresh_rail_spec_overview`；`modals.rs` 弹层内嵌 effort 胶囊支持点击已激活项切回默认（`None`）防移除外层下拉后不可恢复默认；`design_view.rs` 前置 `dispatch_bar` 计算并透传 `has_existing_plan` 防错显「重新挑刺」；严格守护 `offline_doing_banner_message`、`stale_verdict_pill_label` 既有单测、P2 跨级快捷入口与测试版/正式版风味隔离边界 |
| 左侧边栏目录级一键关闭打开中会话与基于有效投递的 IPC 裁决（修订 13A：Q1-A+Q2-A+Q3-A+Q4-A） | `close_terminals_batch` 单持 `workspaces` 锁并二次复核实时 `agent_state()`（防确认瞬间由 `Idle` 变 `Busy` 误杀）；仅扫 `ws.terminals` 实时终端，归属被关闭终端的 `Doing` 与 `Review` 任务统一释放回 `Todo`（对齐 `close_terminal`），绝不删除 `sessions.json`/原生 CLI 历史；重启后未恢复工作区混合已附着实时终端与未附着历史快照时，`remove_closed_live_from_saved_cache` 在 `save_terminals_disk` 合并前仅精准剔除本次真实关闭的实时终端对应条目（优先 `host_terminal_id` 兜底 `agent_name`），完整保留其余未附着快照；候选含纯 Shell（`provider_id == "shell"`）时弹窗显式警示无历史可恢复；`finished == 0 && running > 0` 默认禁用确认按钮防误关；`reconcile_closed_terminals_ui` 隔离非活跃工作区焦点与 `ws_active_terminal_cache`；`WorkspaceFlowConfig.next_review_dispatch_id` 与 `FlowTask.active_review_dispatch_id` 持久化当前有效审查投递（`allocate_and_persist_review_dispatch_id_locked` 先经 `try_save_flow_config_disk` 落盘再投递，失败绝不发送/入队提示词），`load_overlay_disk`/`sanitize_overlay_reviewers_locked` 自动使存量无令牌 `Review` 投递失效且 `:8813-8820`/`:2526` 按有效令牌判重以允许原在线审查端重新「派发独立审查」，IPC 审查结论入口基于 `review_dispatch_id`/`reviewer`/`review_delivered` Fail-Closed 裁决，拒收取消回 `Todo` 迟到结论、同名重提旧 ID（含重启后）、关外审/无自动投递（`reviewer=None`）与旧 CLI 裸命令，完整保留桌面进程内 `flow_approve_task`/`flow_resolve_escalation`/`flow_manual_complete_task` 人工拍板与手动「派发独立审查」入口 |
| 并行开发与分组就绪波次统一编译及对称原子勾选（修订 13B：P1-A+P2-A+P3-A） | 同仓库并发实现 Subagent 严禁各自运行仓库级编译（消除 `target/` 构建锁竞争）；无外审并发每报即时 `spec done` + 汇总按子仓统一编译 1 次，有外审并发与 `hub.rs::flow_dispatch_group` 均按本次已派发就绪任务（当前波次）统一编译→提交/推进→置 `Done` 解锁组内依赖后再进下一波次；`IpcRequest::SpecDone` 强制执行 `external_code_review` 拒入、对 `[人工验收]` 无条件拒收与禁 `AdvanceMode::Auto` 续派三道守卫；抽取共享 `apply_task_done_state_two_phase_locked` 统一 `spec done` 与 `spec reopen` 两方向克隆暂存→`try_update_workspace_task_done_state`→`try_save_overlay_disk` 对称落盘、补偿回滚，抽取共享 `merge_openspec_tasks_respecting_quarantine_locked` 统一接入 `sync_and_get_flow_tasks_inner` 与 `flow_sync_design_from_disk` 并持久化独立侧文件 `<ws_dir>/task_sync_quarantine.json` 实现跨重启可恢复隔离（极少数连 `<ws_dir>` 都不可写场景由复合错误告警恢复前禁止重启边界）；隔离仅由 `spec done` / `spec reopen`（含「重开待办」）清除，桌面 `flow_approve_task`/`flow_manual_complete_task`/`flow_resolve_escalation` 命中隔离即报错引导先恢复（非隔离正常路径不变）；提供仅 `#[cfg(debug_assertions)]` 同进程实时文件哨兵 `<ws_dir>/.debug-task-sync-fault`；`BugRecord.closed_by_direct_done` 精准控制 `spec reopen` 同步重开范围；`openspec.rs` 既有单测断言同步适配新文案 |
| 分模块回滚策略 | 各子模块耦合度低：`deliver_ai_commit_auto` 与 `external_code_review` 默认 `false` 可一键关闭；`UserOnly` 模式可随时切回探测；`auto_critic_replan_max_rounds` 置 `None` 即回退全局默认 2 次；`REQUIREMENT_PHASE_TAG` 可单独回滚而不改 `stage_agent_routes.json`；Mermaid 预览交互改动集中于 `mermaid_plugin.rs` 与少量调用点，可独立回滚零持久化变更；macOS `.dmg` 校验独立于打包逻辑外可单独回滚；测试版数据导入严格隔离在 `is_test_flavor()` 与独立模块 `standard_import.rs` 对正式版零影响；前置压缩可通过桌面端关闭对应阶段 `pre_compact_on_reuse` 开关或对应 `<provider>.toml` 置 `compact_cmd = ""` 即时退回原逻辑；检查更新弹窗排版与尺寸改动仅集中于 `state.rs:3491` 与 `modals.rs` 的 `render_updater_modal`，零配置变更可独立回滚；修订 9 全链路隔离与风味校验均为 `#[serde(default)]` 加法扩充且仅增校验不改核心持久化格式；修订 11 的 `image_cache.rs`、Mermaid 像素双预算及终端 `5_000`/`500` 裁剪均属纯运行态与常量收敛，零持久化 schema 变更，可按子模块独立回滚；修订 12 为纯前端控件去重与交互收敛，零持久化格式变更，可按视图独立回滚；修订 13A 为前端目录关闭入口/弹窗 + `close_terminals_batch` + 跨区 UI 状态 bugfix + `#[serde(default)]` `next_review_dispatch_id`/`active_review_dispatch_id` 加法扩展，可独立回滚；修订 13B 为加法 IPC 命令 `SpecDone`、独立按需侧文件 `task_sync_quarantine.json` 与提示词模板升级，保留桌面端人工拍板与既有 `submit`/`reopen` 语义（IPC 审查结论入口强制校验 `--review-dispatch-id`），均可独立回滚 |
