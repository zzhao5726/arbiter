# 多语言异步 LSP 重构、独立 LSP 服务管理与 IDE 级代码导航升级

## Why

### 1. v1 核心背景与卡顿根因
- **外部 LSP 同步锁死问题**：原架构 UI 主线程每帧渲染调用 `app.lsp.active_info()` 争抢 `SingleActiveLsp.inner` 互斥锁，而后台在持锁期间同步读写子进程 `stdin/stdout` 管道，且读线程在回复服务端请求（`workspace/configuration`、`client/registerCapability`、`window/workDoneProgress/create`）时反抢写锁，导致大项目（尤其 Java `jdtls`）启动期发生双向 Pipe 死锁，主窗口彻底卡死。
- **同步等待与线程池阻塞**：定时巡检 `shutdown_if_idle()`、工作区切换 `lsp.shutdown()`、`notify_saved()` 在 UI 线程同步阻塞；`ArbiterDefinitionProvider`/`ArbiterHoverProvider` 缺少防抖与 `$/cancelRequest`，并存在 `pending_nav` 单槽覆盖、未接入 `didChange` 导致编辑漂移、`jdt://`/`jar://` URI 丢弃、主线程重复克隆 2MB 文本等问题。
- **内存与 IDE 体验诉求**：需要脱离外部重型 IDE 实现多语言（Java、Go、C/C++、PHP、TypeScript/JS、Vue、Python、Rust）精准导航，并按需拉起/LRU 淘汰 LSP 进程、按需加载/闲置释放本地轻索引，同时补齐内联 Peek、全局符号搜索（`⌘O`/`⌘⌥O`）与顶部符号面包屑。

### 2. v2 新增痛点与演进目标（LSP 独立管理 + 全语言安装卸载）
1. **LSP 管理与 Agent 管理耦合在同一个弹窗中**：
   - 当前多语言 LSP 配置卡片（`render_multi_lsp_card`）内嵌在「Agent 与 CLI 工具管理」弹窗（`render_cli_settings_modal`）中，入口隐蔽，弹窗滚动过长；
   - 两类领域职责截然不同（AI Agent CLI 工具管理 vs 代码语言服务器运行时与会话池管理），目前共享 `cli_task_busy`/`cli_task_log` 等任务状态通道，容易相互阻塞与混淆。
2. **除 Java 外的其余 7 项语言服务缺少一站式安装、升级与卸载闭环**：
   - 目前仅 Java 提供 `JDK 21` 与 `jdtls` 的托管安装、升级、卸载及路径覆写；Go、C/C++、PHP、TypeScript/JS、Vue、Python、Rust 等仅支持本机环境探测和手动填写自定义命令，非熟练用户配置门槛高、清理维护困难。

因此，本变更在完整保留 `v1` 异步多语言 LSP 内核与 IDE 级代码导航能力的基础上，在 `v2` 将 **LSP 语言服务管理彻底独立于 Agent 管理**，并为**全部 8 个语言条目（7 大技术栈）补齐一键安装、升级、安全卸载与受管环境隔离能力**。

### 3. v3 新增痛点与演进目标（多版本运行时适配与终端/看板交互瘦身）
1. **Java 多版本项目（JDK 8 ~ JDK 25）与服务端 JVM 耦合且 UI 存在误点陷阱**：
   - 业务项目可能跨越 JDK 8 到 JDK 25，但当前 `jdtls` 仅指定进程运行 JDK，未下发 `java.configuration.runtimes`；同时 LSP 管理中心将 JDK 8 与 JDK 21+ 混在同一选择列表中，误点 JDK 8 会覆盖服务端 `java_home` 并立即以「运行 jdtls 需要 JDK 21+」拒绝启动。
2. **Python 虚拟环境三方库跳转失效**：
   - 桌面端启动不继承终端激活的 `VIRTUAL_ENV`，且 `resolve_generic_lang_spec` 未传入 `repo_root`，导致 `basedpyright`/`pyright` 无法定位项目 `.venv`/`venv` 中的 `site-packages`，三方库跳转失效。
3. **终端与看板 UI 存在低价值冗余交互**：
   - 终端页底部快捷指令栏（`自动 (当前终端) | 输入指令，回车发送... | 发送`）日常使用频率极低且占用垂直空间；
   - 看板顶栏「协作设置 · 双核互审」（单兵/双核/三权及角色绑定）、终端右侧抽屉「角色分工条」与「跟随角色」概念过重，顶栏 `Rev N` 文案与下方版本标签重复；且会话选择器选中已有会话后仅展示 `@agent_name`，未能直接展示当前会话标题。

### 4. v4 新增痛点与演进目标（需求变更富文本化、交付解耦、去版本头与文档规范化）
1. **「发起需求变更」弹窗不支持富文本**：
   - 仍使用纯文本 `Textarea`，与「新建需求」弹窗的 Markdown 语法高亮、编辑/分屏/预览、剪贴板粘贴截图/文件与自动插引用体验割裂，且弹窗默认尺寸偏小（`640×440`）不利于分屏预览。
2. **富文本复制图片与文件能力偏弱**：
   - Finder 复制文件/图片按 `⌘V` 时因伴随文件名纯文本被 `has_non_empty_text` 拦截而丢弃 `ExternalPaths`；
   - macOS 浏览器/微信/飞书复制图片因 `gpui-pre-macos` 先读 `public.utf8-plain-text` 返回而丢失 `public.png`/`public.tiff`；
   - 带空格/括号/中文路径（含 macOS 默认截图名）导致 Markdown 语法断裂且预览 `image_source` 缺少 URL 解码；批量插图粘连在同一行、删除附件不清理正文引用、缺少缩略图与点击预览。
3. **会话选择器下拉项文案冗余**：
   - `render_board_session_selector` 下拉项 `新建 {Agent} 会话（干净上下文）` 括号后缀多余，与终端新建菜单及按钮文案不统一。
4. **两段式需求变更「探索 → 拍板」上下文断裂**：
   - 阶段一探索完成后点击横幅「拍板修订 proposal.md（v+1）」，弹窗未带入探索结论且 `submit_amend_proposal_only` 先清空 `board_dispatch_state` 再按默认策略新建空白会话，丢弃了原探索会话的完整讨论上下文。
5. **「② 方案」视图顶部漂移横幅与左侧栏按钮/提示重复堆叠**：
   - 当需求更新触发顶部黄色「需求已更新，方案待同步」横幅（含蓝色主按钮「增量更新方案」）时，左侧栏紧接着又渲染第二个蓝色主按钮「增量更新方案·协议·任务·自测」；同时 `has_active_parallel_dev` 将仅剩 `[人工验收]` 的 `Doing` 任务误判为「当前有并行开发正在进行」，与顶部黄色漂移条形成双层黄色告警堆叠，外加左侧栏「需求提案 (proposal) · 已在 ① 需求 维护」占位卡片占空间且与顶栏 `① 需求` 切换重复。
6. **看板流程割裂且「④ 交付」把阶段内交付与终局归档强绑定**：
   - 当前仅「③ 任务」拥有流转看板、「④ 交付」拥有向导，而「① 需求」与「② 方案」缺少显式流程追踪与阶段回退；
   - 更关键的是，实际研发中 `① 需求`（提交 `proposal.md`）、`② 方案`（提交 `design.md`/`specs/`/`tasks.md`）、`③ 任务`（按波次跑自检、commit/push）每个阶段都存在交付行为；现行「④ 交付」把日常分仓提交/推送/自检与不可逆的「① OpenSpec 归档」「Worktree 清理」混在终点 Tab（甚至把「① 归档」摆在「② 提交推送」之上），极易造成跨 Tab 来回切换与误点归档。
7. **`proposal.md` 私有版本头侵入外部需求文档**：
   - 需求常来自外部规范仓（如 `cs-openspec`）或产品工具，强行向 `proposal.md` 首行注入 `<!-- arbiter:proposal-version: vN -->` 与私有 `## 版本与变更记录` 块会污染共享仓 Git Diff、破坏团队模板首行规范，且外部工具修订文档时注释版本号根本不会递增。
8. **需求/方案缺少固定章节、流程图与执行闭环约束，且 `openspec/config.yaml` 存在截断缺陷**：
   - 现有提案/规划指令未约束固定章节骨架与 Mermaid 流程图/时序图/状态机/ER 图，`openspec.rs` 将 `config.yaml` 硬截断在 1200 字符导致后半段 `rules:` 直接丢失，提案定型与增量重算也未透传 `config.yaml` / `docs/architecture.md`；
   - 任务清单与并行实施缺少 `opsx-apply-loop` 的验证绑定、机器校验先于语义复核、禁止 Fixer 自证关闭与修复上限熔断纪律。

### 5. v5 新增痛点与演进目标（技术方案阶段 Worktree 仓库少选/多选诊断与动态增减）
1. **创建 Worktree 时预选子仓极易少选或多选，方案阶段缺乏核验与纠偏闭环**：
   - 提需求建 Worktree 时，往往只凭直觉勾选部分仓库；进入「② 方案」结合代码深度探索后，才发现漏选了需要联改的上游/下游仓（或漏设只读参考仓），或者多选了本次完全无需改动的仓库（多占分支与目录，甚至误触发多仓分支规则与 `overall-design.md` 生成）。
2. **规划指令未透传未挂载候选仓，「② 方案」缺少仓库范围管理与建议承载**：
   - 现有 `prepare_openspec_plan_bundle_dispatch` / `prepare_openspec_stage_dispatch_ex` / `prepare_openspec_incremental_recompute_dispatch` 仅传入已挂载的 `business_repos` 与 `ref_repos`，未透传根项目 `RootProject.discovered_repos` 中的其余候选仓库；「② 方案」仅在业务仓 ≥ 2 时显示主仓选择器，既无已挂载/候选仓概览，也无结构化建议确认卡片与本地静检入口。
3. **动态增删子仓存在主线程阻塞、状态不同步与安全守卫缺口**：
   - `state.rs` 的 `mount_sub_repo`/`unmount_sub_repo` 在 UI 线程同步执行 `git worktree add/remove`，且完成后未同步 `proposal.md` 至新挂载仓、未刷新 `openspec_snapshot`；AI 通过 `arbiter-ctl repo add/remove` 变更挂载仓后，前端也未自动联动刷新快照与轻索引 overlay；
   - `remove_sub_repo_ex` 缺少对 `is_spec_hub` 需求总仓与最后一个业务仓的移除保护。

### 6. v7 新增痛点与演进目标（白盒阶段协同、会话身份双向对齐与看板状态瘦身）
1. **后端自动协同沦为无 UI 控制的黑盒且缺少阶段级 Agent/模型配置**：
   - v3 移除重型「协作设置 / 角色绑定」弹窗后，后端任务提交、打回、变更通知、方案挑刺、自动派发与检查修复等 8 处自动流转仍隐式读取已无配置入口的旧角色绑定，实际静默回退到「当前活跃终端」或「列表首个非 Shell 终端」；挑刺提示仍写死 `@规划终端` 占位符。
   - 看板顶栏仅有单一全局会话选择，无法针对「需求/方案规划」「挑刺与审查」「开发实施」差异化配置 Agent 与模型，且派发前、会话列表与交接消息均未透出实际所用的 Agent 与模型。
2. **会话标识在「左侧列表 ↔ 交接消息 ↔ 协同时间线」完全割裂**：
   - 左侧边栏会话列表仅显示标题且 Worktree 内自动标题重复拼入冗长变更名，窄栏下多条会话截断撞名，既不展示 `@agent` 短标，Tooltip 也未补全 `@agent` 与模型；
   - 交接注入消息、IPC 回执与右侧抽屉「协同时间线」仅展示裸 `@agy-N` ID（且终端关闭后历史时间线缺乏可读名称快照），导致用户难以对照定位终端。
3. **看板活跃派发状态多处重复堆叠且存在 3 处永不清除的滞留缺陷**：
   - 同一活跃派发态同时在看板顶栏漂浮胶囊、4 步流程条与「② 方案」左侧栏大框 3 处重复渲染，外加「② 方案」左侧栏、「③ 任务」顶部与终端抽屉常驻的黄色并行开发警告条及 3 处重复操作按钮，界面噪声过大；
   - 方案挑刺态仅在终端退出时清除、并行开发态清除未排除 `[人工验收]` 任务、提案定稿态缺少对应阶段完成分支，导致任务早已结束且终端空闲后派发胶囊与黄色警告仍永久滞留。

### 7. v8 新增痛点与演进目标（流程条完成闭环、测试缺陷归因回流与会话排序稳定）
1. **流程条审查节点缺少真实完成判定与入口，「已跳过」误报**：
   - 「② 方案」第 3 步「挑刺审查 & 规范校验」须同时满足挑刺确认与校验通过才算完成，但挑刺结论只能通过隐藏在「阶段操作」菜单中的人工标记写入；挑刺会话执行完毕后既不回写结论，挑刺 Agent 也没有上报渠道；校验结果仅驻留内存，重启即丢失，且 AI 侧执行的规范校验结果不回流看板；
   - 「已跳过」徽标仅凭“已有任务开始执行”推断，即使已真实派发过方案挑刺也显示「已跳过」；任务一旦开始，主推进按钮固定为「进入 ③ 任务」，挑刺与校验入口从主位置消失；
   - 「③ 任务」流程条未排除 `[人工验收]` 任务，人工验收长期进行中，导致「并发实施」永远进行中、「自检与独立审查」永远待办；第 3 步完成仅看全部任务完成，不考虑自检结果与审查队列；第 4 步缺少完成态。
2. **开发完成后测试提出的 Bug 缺少回流入口，且直接改代码会造成文档与代码不一致**：
   - 现仅有新建单行任务、重开已完成任务与发起需求变更三种路径，缺少结构化缺陷描述（复现步骤 / 期望 / 实际 / 截图）、严重级别、关联原任务、派发修复与提报人回归验证；
   - 测试缺陷可能源于实现偏差、方案遗漏或需求未覆盖。若一律直接派发改代码，会导致代码与 `design.md` / `specs/` / `test-plan.md` 乃至 `proposal.md` 脱节，后续增量重算或挑刺时被冲掉或误判漂移。
3. **左侧会话列表重启后顺序反转**：
   - 新建会话时排在最上方，重启 Arbiter 恢复会话后最新会话却排到最下方；已退出会话重新启动后又会跳到最上方，排序缺乏稳定依据。

---

## What Changes

### 模块 1：真·异步非阻塞 LSP 客户端（`arbiter-index`，v1 基线）
- **零锁 UI 状态快照**：提供无锁原子快照（`Idle | Starting | Indexing { title, percent } | Ready | Error`），UI 渲染每帧零阻塞读取，主线程严禁持有通信锁或同步 `child.wait()`。
- **独立双工 Actor 通道**：
  - **Writer 线程**：独占 `stdin`，消费有界优先级队列（高优先级 256 槽：`definition`/`didChange`/服务端响应回写；低优先级 32 槽：`hover` 满队列直接丢弃）；
  - **Reader 线程**：独占 `stdout`，收到服务端请求投回 Writer 队列异步回复，彻底消除双向 Pipe 死锁；跟踪 `$/progress` 与 `language/status` 更新就绪态与百分比；
  - **Stderr 线程**：异步抽干错误输出写入 200 行环形诊断日志缓冲。
- **纯异步等待 + 请求取消**：过期、新请求顶替或超时通过 `PendingRequestGuard` 自动发送 `$/cancelRequest`；连续 5 次超时触发熔断并自动切换轻索引兜底。
- **完整协议与虚拟 URI 闭环**：接入 `didOpen` → 编辑 250ms 防抖 `didChange` → `didSave` → 关闭 Tab `didClose` → 全异步 `shutdown -> exit -> kill/wait`；拦截 `jdt://`（`java/classFileContents`）与 `jar://`（`flate2` 读取归档条目，含路径穿越与 4MB 上限）并在只读虚拟 Tab 展示。

### 模块 2：声明式多语言注册表与按需多活 LRU 会话池（`arbiter-index`，v1 基线）
- 内置声明式注册表 + `~/.arbiter/lsp_servers.toml` 持久化（自动平滑迁移存量 `~/.arbiter/java_lsp.json`），覆盖 7 大技术栈 / 8 个语言配置项（Java、Go、C/C++、PHP、TypeScript/JS、Vue、Python、Rust）及 Java 4 后端预设（`jdtls` 自动挂 Lombok `-javaagent` 与全局共享索引、`java-analyzer`/`lathe`、`intellij-server`、`custom`）。
- `LspManager` 以 `(repo_root, lang_id)` 为键按需启动，per-key single-flight 防并发启动孤儿进程；默认 `max_active_servers = 2` 按 LRU（dead/error 优先淘汰）异步释放，10 分钟闲置或切工作区时异步全回收。

### 模块 3：本地轻索引按需加载与闲置卸载（`arbiter-index` + `arbiter-app`，v1 基线）
- 取消启动/切工作区即全量加载轻索引，改为仅在代码视图或查询触发且目标语言 LSP 非 `Ready` 时按需懒加载。
- 当 LSP 进入 `Ready` 或超过 5 分钟未使用轻索引能力时，自动卸载 `base_indexes`/`overlay_indexes` 释放内存；`Starting`/`Indexing` 期所有跳转与悬停零等待直接降级轻索引。

### 模块 4：IDE 级导航三件套与实时交互增强（`arbiter-app`，v1 基线）
- **稳定性重构**：`ArbiterHoverProvider` 150ms 防抖 + `AtomicU64` 取消 + `Rope` O(1) 克隆单行取词（>2MB 跳过）；`ArbiterDefinitionProvider` 采用 `PendingNavRegistry` 消除 `pending_nav` 单槽竞态。
- **内联 Peek 预览面板**：代码区底部可折叠 `InlinePeekState`（`Definition` / `Implementation` / `Usages`），`h_resizable` 左右分栏展示分组命中与 ±15 行上下文，`↑/↓` 切换、`Enter` 跳转入栈、`Esc` 关闭并回归焦点。
- **全局符号搜索与顶部面包屑**：`⌘O`（类/类型/接口）与 `⌘⌥O`（全局符号）支持 120ms 防抖、`workspace/symbol` + 轻索引驼峰模糊匹配；顶部 24px 符号面包屑监听光标行 100ms 防抖刷新，支持下拉切换同级成员。

---

### 模块 5：独立 LSP 语言服务管理中心（v2 新增，与 Agent 管理完全解耦）
1. **管理域彻底分离**：
   - 将「Agent 与 CLI 工具管理」弹窗与「LSP 语言服务管理」弹窗拆分为两个完全独立的顶级模态框（`show_cli_settings` 与 `show_lsp_settings`），严禁互相嵌入；
   - 「Agent 与 CLI 工具管理」弹窗仅保留 OpenSpec 引擎与 AI Agent CLI 管理功能，移除其中的多语言 LSP 管理卡片；
   - 为 LSP 管理拆出独立的后台任务状态、日志、失败终端重试命令与待确认卸载状态（`lsp_task_busy`、`lsp_task_log`、`lsp_last_failed_cmd`、`pending_uninstall_lsp` 等），确保安装/升级/卸载 LSP 与安装/升级 Agent CLI 互不阻塞、日志不串台。
2. **独立入口与状态提示**：
   - **顶部标题栏**：在右侧 **Agent** 按钮旁新增独立的 **LSP** 管理按钮（`XSmall` 尺寸）：无活跃实例时显示简洁 `LSP`，存在活跃实例时显示活跃数指示（如 `LSP (N)`），任意实例处于 `Error` 时高亮异常告警态；点击直接打开独立 LSP 管理中心（`show_lsp_settings`）；
   - **应用菜单栏**：新增独立的「LSP 语言服务管理...」菜单项（`OpenLspSettings`）；
   - **代码视图工具栏**：LSP 阶段徽章下拉菜单中的「多语言 LSP 设置」改为直接打开独立的 LSP 管理中心弹窗；
   - **互斥关闭**：打开 LSP 管理弹窗自动关闭其他互斥弹窗（含 Agent 管理弹窗），支持 `Esc` 一键关闭、底部调整尺寸手柄与完整状态反馈。
3. **独立 LSP 管理中心内容结构**：
   - **顶部总览与全局调度区**：最大并发数（1–8）、闲置回收时长、轻索引自动释放配置、一键重探全部语言状态；
   - **按语言卡片/清单区（8 语言条目）**：集中展示每个语言的安装来源分类（`Arbiter 托管` / `Homebrew` / `Rustup` / `系统外部已有` / `未安装`）、本机可用版本/路径、`can_uninstall` 标识、实时探测提示、启用开关、一键安装/升级/卸载操作、Java 4 后端与 Lombok/共享索引配置，以及自定义命令/参数/Root Markers 编辑与恢复自动探测；
   - **活跃会话池与 stderr 诊断区**：展示当前活跃 `(repo_root, lang_id)` 实例列表、各实例实时阶段（休眠 / 启动中 / 索引进度 / 就绪 / 异常）、启停重启按钮及可展开复制的最近 200 行 stderr 诊断日志。

### 模块 6：全语言 LSP 一键安装、升级与安全卸载能力（v2 新增）
1. **受管隔离目录规范与探测/启动优先级**：
   - **统一受管根目录**：在 Java 现有 `~/.arbiter/tools/jdtls` 与 `~/.arbiter/tools/jdk/temurin-21` 基础上，为其余语言建立标准受管子目录 `~/.arbiter/tools/lsp/`（含 `go/bin`、`node/node_modules/.bin`、`python/bin`、`rust/bin`、`clangd/bin`），不污染用户全局包环境；
   - **统一探测与启动解析顺序（`resolve_launch_spec` 与 `probe_all_lsp_languages`）**：严格按 **`用户自定义路径/命令覆写` > `Arbiter 受管隔离目录` > `系统 PATH / Homebrew / Rustup / Xcode 等外部工具链`** 顺序解析；
   - **来源识别与可卸载性判定**：精确标记 `LspInstallSource`（`Arbiter 托管` / `Homebrew` / `Rustup` / `系统外部已有` / `未安装`）与 `can_uninstall`，据此决定界面按钮可用性与卸载命令策略。
2. **8 语言（7 技术栈）安装、升级与卸载策略**：
   - **Java（`jdtls` / `JDK 21`）**：保留并统一纳入 LSP 管理中心，支持托管安装/升级（`~/.arbiter/tools/jdtls` 与 `~/.arbiter/tools/jdk/temurin-21`）、卸载（托管清理或已探测 Homebrew 包 `brew uninstall jdtls`）与本地 JDK/jdtls 路径覆写；
   - **Go（`gopls`）**：借助本机 `go` 工具链通过受控 `GOBIN=~/.arbiter/tools/lsp/go/bin go install golang.org/x/tools/gopls@latest` 安装与升级；卸载时清理受管 `gopls` 二进制及 `~/.arbiter/tools/lsp/go` 目录；缺失 `go` 时明确提示前置依赖；
   - **TypeScript / JS（`@vtsls/language-server` 优先）**：通过本机 `npm` 使用独立托管前缀 `npm --prefix ~/.arbiter/tools/lsp/node` 安装、升级与卸载 `@vtsls/language-server`，兼容探测本机 `vtsls` / `typescript-language-server`；
   - **Vue（`@vue/language-server`）**：复用独立托管前缀 `npm --prefix ~/.arbiter/tools/lsp/node` 安装、升级与卸载 `@vue/language-server`；
   - **PHP（`intelephense`）**：复用独立托管前缀 `npm --prefix ~/.arbiter/tools/lsp/node` 安装、升级与卸载 `intelephense`，同时保留本机 `phpactor` 探测与自定义切换兼容；
   - **Python（`basedpyright`）**：**优先**通过 `npm --prefix ~/.arbiter/tools/lsp/node` 安装/升级/卸载（避开系统 Python PEP 668 `externally-managed-environment` 限制）；当无 `npm` 时自动降级使用 `python3 -m venv ~/.arbiter/tools/lsp/python` 隔离虚拟环境执行 `pip install/upgrade basedpyright`（卸载时安全清理该隔离 venv 目录），并兼容探测本机 `pyright-langserver`；
   - **Rust（`rust-analyzer`）**：若存在 `rustup`，支持一键 `rustup component add/remove rust-analyzer`；无 `rustup` 时支持按当前平台下载官方预编译 Release 至 `~/.arbiter/tools/lsp/rust/bin/` 进行托管安装、升级与目录清理卸载；
   - **C / C++（`clangd`）**：支持按当前平台下载官方 `clangd/clangd` GitHub Release 压缩包（优先 `unzip`，缺失时回退 `python3 -m zipfile` 解压）至 `~/.arbiter/tools/lsp/clangd/` 实现托管安装、升级与目录清理卸载，同时兼容探测 Xcode CLT / Homebrew / 系统已有 `clangd`，不强行安装整套 LLVM。
3. **跨平台边界与统一安全操作规范**：
   - **平台作用域划分**：macOS 与 Linux（POSIX Shell）提供全部 8 语言完整一键安装、升级与卸载执行闭环；Windows 平台提供 `.exe` 二进制与路径自动探测、自定义覆写、受管路径识别，并在触发尚未提供原生一键脚本的安装/卸载操作时返回结构化中文引导信息（含准确手动命令与「在终端运行」入口），严禁静默失败或写入残缺目录；
   - **统一卸载二次确认（全 8 语言强制生效，含 Java `jdtls`）**：点击任意语言的卸载按钮均必须先弹出统一确认条（`pending_uninstall_lsp`），明确展示语言名称、安装来源/目标路径及即将执行的完整命令/删除路径，确认后方可执行；
   - **外部系统二进制安全红线**：一键卸载仅允许作用于 **Arbiter 托管隔离目录**、**`rustup` 组件**或**明确识别为 Homebrew 托管的对应包**（保留 Java `brew uninstall jdtls` 兼容），**严禁静默删除 `/usr/bin`、Xcode CLT 或用户外部共享环境中的任何系统文件**；不可安全自动卸载的外部安装必须明确禁止自动卸载并引导使用自定义路径或手动清理；
   - **会话安全停机与即时生效**：升级或卸载任意语言前，必须先后台全异步调用 `LspManager::stop_key` 停止该语言全部活跃/启动中会话并回收进程与句柄，再执行清理/覆盖；完成后将该语言平滑回退为休眠/轻索引兜底，并自动重探全语言环境、同步更新 `MultiLspConfig` 与 `LspManager` 运行时配置，**无需重启 Arbiter 立即生效**；
   - **异步任务隔离与失败兜底**：全程后台异步执行并实时展示执行状态、命令预览与完整输出日志；失败时保留详细原因并提供「在终端运行」兜底按钮。

### 模块 7：多版本项目运行时适配（v3 新增，Java + Python）
1. **Java 双层 JDK 解耦与配置式 `java.configuration.runtimes`**：
   - `~/.arbiter/lsp_servers.toml` 的 `[java]` 明确拆清两层：`java_home` 仅控制 `jdtls` 服务端运行 JVM（强制 ≥ 21）；`auto_detect_runtimes`（默认 `true`）控制是否自动合并本机探测到的全部 JDK（8 / 11 / 17 / 21 / 25+）；`[[java.runtimes]]`（`name` / `path` / `default`）支持手动配置项目目标 JDK，同主版本手动配置优先级高于自动探测；关闭 `auto_detect_runtimes` 时严格仅使用手动列表；
   - 启动 `jdtls` 时合并并注入 `java.configuration.runtimes`，由 `jdtls` 依据 `pom.xml`/`build.gradle` 自行匹配目标 JDK；
   - LSP 管理中心 Java 卡片拆分为「服务运行 JDK（≥21）」与「项目运行时 JDK 池（自动探测开关 + 生效列表 + 添加目录自动识别主版本/删除/设默认）」，修复误点 JDK 8 覆写服务 JVM 导致启动失败的 Bug；配置变更后保存并异步重启活跃 Java LSP 会话即时生效。
2. **Python 虚拟环境与三方库自动探测**：
   - `resolve_generic_lang_spec` 透传 `repo_root`；启动 Python LSP 时按 `<repo_root>/.venv` → `venv` → `env`（兼容 Windows `Scripts/python.exe`）及 `VIRTUAL_ENV`/`CONDA_PREFIX` 兜底自动探测解释器，通过 `workspace_configuration` 注入 `python.pythonPath`；
   - 若项目存在 `pyrightconfig.json` 且显式声明 `venvPath`/`venv`，优先尊重项目配置不覆盖。

### 模块 8：终端与看板 UI 精简及去角色化会话选择（v3 新增）
1. **移除终端页底部快捷指令栏**：删除终端页底部 `自动 (当前终端) | 输入指令，回车发送... | 发送` 指令栏及 `state.rs` 中无用的 `DispatchTarget`、`dispatch_input` 与 `dispatch_message_from_bar`。
2. **砍掉角色绑定与协作设置并精简顶栏**：移除看板顶栏「协作设置（单兵/双核/三权及角色绑定）」弹窗入口及终端右侧抽屉「角色分工条」；看板顶栏 `··· Rev N ▾` 精简为纯 `···` 图标按钮（去除与下方版本标签重复的 `Rev N` 文案）；底层 `WorkspaceFlowConfig` 保留 `team_preset`/`role_bindings` 的 `#[serde(default)]` 兼容存量工作区加载。
3. **重构全处会话选择器并展示当前标题**：看板顶栏、各派发弹窗及只读探索下拉统一移除「跟随角色 (推荐)」，菜单仅保留 **① 已有在线会话**、**② 新建会话（支持按 Agent 类型选择）**；未手动指定时默认策略统一为 **「新建会话（当前首选 Agent）」**；无论是下拉菜单项还是选中后的按钮文字，均优先展示当前会话的 `display_title`（超长截断并 hover 显示完整标题 + `@agent_name`），无标题时回退 `@agent_name (Agent类型)`。

### 模块 9：需求变更弹窗富文本化、图片/文件粘贴补强、拍板闭环与需求/方案流程集成（v4 新增）
1. **精简会话选择器新建项文案（`board_view.rs`）**：
   - `render_board_session_selector` 下拉菜单项去掉 `（干净上下文）` 后缀，统一为 `新建 {Agent} 会话`（覆盖看板顶栏、新建需求弹窗、发起需求变更弹窗、外部漂移 Diff 预览弹窗 4 处）；
   - 新建会话按钮 hover 提示同步精简为「新建会话接收本次指令，不复用已有终端」。
2. **「发起需求变更」弹窗完全对齐富文本编辑器（`modals.rs`、`state.rs`）**：
   - `amend_modal_input` 从 `TextareaState` 升级为 `EditorState`（Markdown 语法高亮 + 软换行），按目标枚举（`Discovery` / `Amend`）解耦并复用 `render_rich_brief_editor`，完整提供「编辑 / 分屏 / 预览」三态（`TextView::markdown` + `FrontmatterPlugin` + `MermaidPlugin` + 本地图片渲染）、清空草稿与 `⌘+Enter`/`Ctrl+Enter` 快捷提交（两段式触发只读探索，直接模式触发更新需求文档）；
   - 弹窗默认尺寸放大至 `820×560`（最小 `560×400`、最大 `1120×780`）以适配分屏预览；
   - 需求变更附件落盘独立目录 `~/.arbiter/workspaces/<ws_id>/prompts/amend-<ts>/`，与新建需求 `disc-<ts>/` 彻底隔离；阶段一发起探索保留草稿与附件，阶段二拍板提交或手动清空草稿时重置并回收未提交目录；抽取版本变更简述时清洗首行 Markdown `#` 标题符号，纯图片/附件兜底「需求变更修订」。
3. **补强富文本编辑器复制图片与文件能力（新建需求与发起需求变更共用生效，`state.rs`、`modals.rs`、`code_view.rs`）**：
   - 修复 Finder 复制文件/图片按 `⌘V` 失效：调整剪贴板解析优先级为 `ExternalPaths` 优先于 `String`，不再因伴随文件名文本丢弃文件路径；卡片 `on_action(Paste)` 与编辑器 `on_paste` 协同拦截且防重复插入；
   - 修复 macOS 浏览器/微信/飞书「复制图片」贴不出图：当 `gpui` 剪贴板无 `ExternalPaths`/`Image` 但文本为空白、单行图片 URL、单文件名或 `\u{FFFC}` 时，追加 macOS 原生 `NSPasteboard` 图片兜底提取，检测到 `public.png`/`public.tiff` 时直接落盘 PNG 并插入图片引用，不影响普通文本/代码粘贴；
   - 修复带空格/括号/中文路径（含 macOS 默认截图）Markdown 语法断裂与预览裂图：含特殊字符路径使用尖括号语法 `![name](<path>)` / `[name](<path>)`，统一预览 `image_source` 的 `<>` 剥离与 URL percent-decode；macOS 复制 `heic`/`tiff`/`tif` 等非 PNG 图片文件时自动经 `/usr/bin/sips` 转存 PNG 保证预览可见；
   - 批量粘贴/拖拽多文件自动换行分隔；删除单个附件标签或点击「清空附件」时同步移除正文对应 Markdown 引用；附件栏对图片附件展示小缩略图并支持点击查看大图预览。
4. **修复两段式需求变更「探索 → 拍板」上下文与会话延续闭环（`board_view.rs`、`modals.rs`、`state.rs`、`arbiter-plugin/src/openspec.rs`）**：
   - 阶段一 `prepare_openspec_amend_explore_dispatch` 约定探索结论草稿文件路径（如 `amend-explore-{change}-rev{rev}-summary.md`），探索汇报/确认后同步落盘；点击横幅「拍板修订 proposal.md（v+1）」打开弹窗时，若存在探索结论文件则自动回填至富文本编辑器（无则保留/回填本轮变更说明草稿）；
   - 当工作区处于 `amend_explore` 且原探索会话（`board_dispatch_state.target_agent`）仍在线时，打开拍板弹窗自动预选 `Existing(target_agent)`，且 `submit_amend_proposal_only` 优先发回弹窗选定的目标会话（默认即原探索会话），不再丢弃探索会话强行新建空白会话；当目标即为当前在线探索会话时，允许正文留空一键拍板（自动附带沿用当前探索会话已达成共识的指令说明）；若原探索会话已离线则自动回退新建首选 Agent 会话；
   - **探索态横幅自动清理与手动结束**：发起只读影响探索时记录当前 `proposal.md` 版本号/内容摘要；后续轮询刷新若检测到 `proposal.md` 版本已递增或内容已相对探索起点更新（含外部/AI 直接写盘场景），自动清除 `amend_explore` 进行态横幅，避免与「需求已更新，方案待同步」提示并存；同时为该横幅补充显式关闭按钮以兜底手动结束。
5. **精简「② 方案」视图重复主按钮与左侧栏冗余提示（`board_view.rs`、`state.rs`）**：
   - **消除双「增量更新方案」主按钮重复**：当顶部已展示需求漂移/同步横幅（`render_unified_drift_banner`）并呈现主按钮「增量更新方案」时，左侧栏不再重复渲染蓝色主按钮「增量更新方案·协议·任务·自测」，将「全量重新生成（需二次确认）」等次级动作收口为统一菜单入口（仅在顶部无漂移横幅时，左侧栏才展示「增量更新方案·协议·任务·自测」+ `···` 操作组），确保「② 方案」视图任意时刻至多存在一个「增量更新方案」主按钮；
   - **修复并行开发黄色提示误报与视觉堆叠**：`has_active_parallel_dev` 排除纯 `[人工验收]` 任务干扰（仅在存在活跃 `apply` 派发态或非人工验收类 `Doing` 开发任务时判定为并行开发进行中），避免与顶部黄色漂移横幅形成无意义的双层黄色告警堆叠；
   - **移除左侧栏冗余「需求提案」跳转占位条**：移除左侧工件清单中「需求提案 (proposal) · 已在 ① 需求 维护 | 查看需求」不可选占位卡片（用户可直接通过顶部 `① 需求` 标签切换），释放左侧栏空间聚焦方案、协议、任务与自测文档。
6. **看板 3 主阶段统一 4 步流程条 + 横切阶段交付 + 独立归档收尾（`arbiter-swarm` + `board_view.rs`、`modals.rs`、`swarm_view.rs`、`state.rs`）**：
   - **顶栏架构收敛（3 主 Tab + 2 独立入口）**：看板分段 Tab 收敛为 **`① 需求 | ② 方案 | ③ 任务`**；顶栏右侧常驻 **「交付 (N)」**（实时显示未提交/待推送仓库数角标，点击打开横切「阶段交付弹窗」）与 **「归档收尾」**（全部任务完成后高亮引导，点击打开独立「归档收尾弹窗」）；终端右侧抽屉（`swarm_view.rs`）顶部阶段导航同步对齐；
   - **横切「阶段交付弹窗」（按阶段上下文自动预选，贯穿 ①②③ 全局可达）**：支持 `DeliverScope::{Requirement, Design, Tasks, All}`：
     - 从 `① 需求` 唤起：默认聚焦需求仓 / `proposal.md` 相关变动并预填需求提案提交模板，支持一键 commit / push / pull / 跳转分支合并弹窗；
     - 从 `② 方案` 唤起：默认聚焦业务仓方案文档变动（`design.md`/`specs/`/`tasks.md`/`test-plan.md`），支持方案独立提交评审；
     - 从 `③ 任务` 唤起：展示全量业务仓代码改动，并内嵌原「本地自检（命令检查 / 等待门禁 / 人工验收）」折叠区，支持按波次多次自检、提交、推送、拉取与分支合并（复用既有 `ship_commit_repo` / `git_ops_modal` 能力）；
   - **独立「归档收尾弹窗」（终局不可逆操作彻底隔离）**：集中承载完结总览（任务完成率 + 自检状态）→ OpenSpec 归档 & 知识沉淀 → 归档分支推送/MR → Worktree 与本地分支安全清理，全部显式标示不可逆物理边界，消除日常提交误点归档风险；
   - **①②③ 统一 48px 紧凑顶部 4 步流程条（状态自动推导 + 软门禁 + 阶段回退 + 折叠流转历史）**：
     - **「① 需求」4 步**：`① 孵化/变更探索` → `② 起草/修订提案` → `③ 定稿与阶段交付 (vN · 可选提交)` → `④ 同步下游方案`；
     - **「② 方案」4 步**：`① 对齐需求基线` → `② 生成/增量更新方案` → `③ 挑刺审查 & 规范校验` → `④ 就绪与阶段交付 (可选提交 → ③ 任务)`；
     - **「③ 任务」4 步**：`① 波次就绪` → `② 并发实施 (Apply)` → `③ 自检与独立审查` → `④ 阶段交付 / 完结进入归档`（原 ④ 交付中的折叠「本地自检」条同步迁入 ③ 任务与阶段交付弹窗）；
     - 流程条右侧统一收口为 **1 个动态主推进按钮 + 次级动作/阶段回退下拉菜单 + 默认折叠的「流转历史 (N)」开关**，原散落的探索/漂移提示条统一并入流程条体系；软门禁绝不强行阻断跨步或跳过挑刺；
   - **非破坏性阶段回退与轻量持久化扩展**：
     - ① 需求支持取消进行中探索、退回发起新一轮变更探索/修订、对比并二次确认恢复 `proposal_baseline` 快照；② 方案支持撤销已同步标脏回退「① 对齐需求基线」、清除 `design_critic_reviewed_version` 重审、中止卡住同步态或二次确认全量重算；③ 任务延续 `Done → Todo` / `Review → Doing` / `Doing → Todo`；④ 归档收尾在归档/push/合并/清理前允许退回 ③ 任务继续修改，已执行不可逆外部动作时明确警示；
     - `FlowRuntimeOverlay` 新增 `stage_history: Vec<StageFlowEvent>`（含阶段交付事件记录）与 `design_critic_reviewed_version: Option<u32>`，均带 `#[serde(default)]` 向后兼容存量工作区。

### 模块 10：去 `proposal.md` 私有版本头、标准化文档骨架/流程图与 `opsx-apply-loop` 执行闭环（v4 新增）
1. **去除 `proposal.md` 私有版本头，工具状态与文档彻底解耦（`arbiter-plugin`、`arbiter-swarm`、`arbiter-app`）**：
   - **停止写盘侵入**：全面移除向 `proposal.md` 首行写入 `<!-- arbiter:proposal-version: vN -->` 与私有 `## 版本与变更记录` 块的逻辑（清理 `state.rs` 写入点及 `prepare_openspec_proposal_finalize_dispatch` 私有头要求）；Arbiter 新建 `proposal.md` 时首行直接为 `# 需求名称`，变更记录使用通用 Markdown 表格（`## 变更记录`：`| 版本 | 日期 | 变更说明 |`，非强制），外部文档（如 `cs-openspec`）原样尊重不强改；
   - **本地基线与修订追踪**：漂移判定（`state.rs`）与同步闭合（`hub.rs::spec_sync_design`）统一以 **`content_sha256` 对比 `ProposalBaseline`** 为唯一真相源；内部修订序号收口至 `FlowRuntimeOverlay.proposal_version` 与 `cfg.amendments`（站内拍板/变更或外部内容变化触发同步后自增）；
   - **只读向下兼容**：`parse_proposal_version_header` 保留只读解析（兼容存量旧注释并支持只读提取通用 Markdown 变更记录表），永不回写注释；`board_view.rs` 移除「（存量需求默认视作 v1）」提示，变更历史优先合并展示本地 `amendments` 与文档中提取的变更记录（无则隐藏）。
2. **固定需求/方案章节骨架与条件化 Mermaid 图表规范（`arbiter-plugin/src/openspec.rs`）**：
   - **固定 `proposal.md` 标准骨架**：`# 需求标题` → 可选元信息表（需求负责人/提案日期/关联单号）→ `## Why`（背景与业务痛点）→ `## What Changes`（按模块描述业务规则，含条件化 **业务流程图 `flowchart TD`** 与 **状态流转 `stateDiagram-v2` + 状态说明表**，纯配置/纯字段类显式写明不涉及原因；有附件遵循图文并茂引用规则）→ `## Capabilities`（`New Capabilities` / `Modified Capabilities`，对齐 OpenSpec 校验契约）→ `## 验收标准`（固定表 `# | 场景 | 前置条件 | 预期结果`）→ `## Impact`（影响范围 / 历史数据处理 / Non-Goals / 待确认问题表）→ 可选通用 `## 变更记录` 表；坚持需求与技术分离；
   - **固定 `design.md` 与 `overall-design.md` 标准骨架**：
     - 单仓/子仓 `design.md` 固定 6 章：`## 1. 背景与约束`（先读取仓内 `docs/architecture.md`（若存在）并声明一致性/冲突点）→ `## 2. 目标与非目标` → `## 3. 核心流程与架构图`（Decisions 前**必含**：业务/处理流程图 `flowchart TD`、系统时序图 `sequenceDiagram` 覆盖正常/异常/异步消费链路、涉及状态变更时必附 `stateDiagram-v2`）→ `## 4. 关键设计决策`（按需含完整 DDL + `erDiagram`、接口字段定义表 `字段名 | 类型 | 必填 | 默认值 | 说明`、查询 WHERE/排序伪代码、外部对接字段映射表 + 示例 JSON、缓存/MQ 契约，无则写「无」）→ `## 5. 边界条件与风险降级`（空值/0值/特殊状态/存量兼容/回滚策略）→ `## 6. 待确认问题`（无则省略）；多仓主仓 `overall-design.md` 维持端到端 5 章骨架；
   - **增量更新原地防腐**：`prepare_openspec_incremental_recompute_dispatch` 明确要求**原地修订受影响章节与对应 Mermaid 图表**，禁止仅在文末追加补丁段落导致图与文脱节；
   - **项目规范优先与 `config.yaml` 截断 Bug 修复**：解除 `openspec.rs` 中 `openspec/config.yaml` 的 1200 字符硬截断，在提案定型、阶段规划、一体化规划与增量重算全链路完整透传仓库 `openspec/config.yaml` 与 `docs/architecture.md`（项目规则优先级高于 Arbiter 内置通用默认规则）；`init_openspec_repo` 默认生成的 `config.yaml` 同步补充通用图表与章节 `rules`。
3. **吸收 `opsx-apply-loop` 工程质量闭环纪律（Prompt 与任务模板层，`openspec.rs`）**：
   - **`tasks.md` 增强**：每条任务明确「动词 + 对象 + 涉及文件路径/模块 + 关联 `design.md` 章节 + 完成验证方式（测试/命令/可观察行为）」，DDL 与跨仓契约独立第一组阻塞后续；
   - **并行实施闭环约束（`prepare_openspec_parallel_apply_dispatch_ex`）**：按改动规模区分轻量/标准执行节奏并严控文件写边界不越界；**机器校验（编译/单测/静态检查）先于语义审查**；语义问题必须由独立只读 Reviewer Subagent 按最新源码复核（**严禁 Fixer 自证关闭**）；明确修复轮次上限（默认 5 轮）与同一问题连续 2 次失败即停止熔断交人；仅在机器校验与复核证据齐全后勾选 `- [x]`。

### 模块 11：技术方案阶段 Worktree 仓库范围诊断与动态增减闭环（v5 新增）
1. **规划前本地静态预检（`openspec.rs`、`state.rs`、`board_view.rs`）**：
   - 点击「一键生成方案」前执行零耗时本地静态预检：① 当前 Worktree 业务子仓数为 0 时直接阻断并引导先挂载至少 1 个业务子仓；② 扫描 `proposal.md` 正文是否显式提及根项目 `discovered_repos` 中尚未挂载的仓库名，命中时弹出轻量确认条支持「一键补挂并继续」或「忽略继续」，把显式漏选挡在 AI 派发之前。
2. **规划指令透传候选仓库与双模式漏选补充策略（`openspec.rs`、`flow.rs`、`state.rs`）**：
   - `prepare_openspec_plan_bundle_dispatch`、`prepare_openspec_stage_dispatch_ex` 与 `prepare_openspec_incremental_recompute_dispatch` 全链路扩展透传当前根项目未挂载候选仓库清单（名称、相对路径、只读根仓路径，自动排除已挂载仓与 SpecHub）以及策略开关 `WorkspaceFlowConfig.auto_mount_missing_repos`（`#[serde(default = "default_true_bool")]`，**默认 `true` 开启自动补充**，可在「② 方案」随时切换为手动确认模式 `false`）；
   - **自动补充模式（默认开启）**：AI 在 Phase 1 代码探索确认某未挂载仓必须参与代码改造时，可直接调用 `arbiter-ctl repo add <repo>` 动态挂载 Worktree 并自动同步 `proposal.md`，随后基于最新全量业务仓一次性出齐方案（单仓→多仓自动按主仓规则生成 `overall-design.md`），同时通过 `arbiter-ctl` 记录「已自动补充」审计条目展示于看板，支持用户一键撤销移除；仅需只读查阅的仓库则建议加入 `ref_repos` 而非建 Worktree；
   - **手动确认模式（关闭自动补充开关）**：AI 在 Phase 1 发现漏选仓库后，通过 `arbiter-ctl` 上报结构化建议并**暂停写入方案文件**，待用户在「② 方案」点击「一键挂载并继续」或「忽略并继续」后恢复方案生成，避免先按残缺仓库生成草案后再推翻重算。
3. **多勾选仓库提示与「② 方案」结构化交互闭环（`arbiter-ctl`、`arbiter-swarm`、`board_view.rs`、`state.rs`）**：
   - **多选仓严禁自动移除**：当 AI 发现已挂载但本次完全无需改动的仓库时，绝不自行删除 Worktree，而是通过扩展的 `arbiter-ctl repo suggest` 子命令上报原因并持久化至 `FlowRuntimeOverlay.repo_scope_suggestions`（`#[serde(default)]` 向后兼容存量工作区）；
   - **「② 方案」工作台仓库概览与建议卡片**：左侧栏升级为「涉及仓库」紧凑卡片（展示已挂载业务仓 + 多仓主仓选择 + 只读参考仓 + 快捷「调整子仓」面板 + 「自动补充漏选仓」策略开关）；当存在待处理或已自动补充的仓库范围条目时，渲染结构化交互卡片——漏选仓提供「一键挂载 / 设为只读参考 / 忽略」（已自动补充项提供「撤销移除」），多选仓提供「移除 Worktree / 转为只读参考仓 / 保持不变（忽略）」。
4. **底层安全守卫与全链路异步联动（`worktree_ops.rs`、`hub.rs`、`state.rs`）**：
   - `remove_sub_repo_ex` 与 `handle_repo_remove` 严禁卸载 `is_spec_hub == true` 的需求总仓，移除最后一个业务子仓给予明确阻断/警示；存在脏文件或未推送提交时坚持触发 `RemoveGuardError` 拦截，严禁 AI 自动加 `--force` 强删；
   - `add_sub_repos_ex` / `handle_repo_add` 挂载新仓后自动将同名仓从 `WorktreeSpec.ref_repos` 去重，并在存在活跃变更时自动同步最新 `proposal.md` 至新挂载仓；
   - UI 侧 `mount_sub_repo` 与 `unmount_sub_repo` 改为后台异步执行；无论从 UI 还是 IPC（`arbiter-ctl repo add/remove`）增删子仓，均统一联动停掉已移除仓的活跃 LSP 会话、刷新 `openspec_snapshot`、重建轻索引 overlay 与刷新 Git diff，并在单仓 ↔ 多仓（`1 ↔ ≥2`）切换时同步维护主仓选定与 `overall-design.md` 提示。

### 模块 12：白盒阶段协同策略、会话身份双向对齐与看板状态瘦身（v7 新增）
1. **轻量化白盒阶段协同策略（3 能力槽位 + 双层配置 + 零弹窗单次微调）**：
   - **3 能力槽位模型**：仅保留「需求/方案规划（`planning`）」「挑刺与审查（`critic`）」「开发实施（`implement`）」3 个能力槽位，每个槽位配置 `Provider` + `模型（默认跟随 CLI 本机配置，可选覆写）` + `会话策略（新建会话 / 优先复用同阶段在线会话）`；默认全部跟随全局首选 Agent 与本机默认模型，零配置即用，不再恢复重型手动角色绑定弹窗。
   - **双层配置持久化与入口**：
     - **全局默认策略**：收口在「Agent 管理」弹窗紧凑分区，持久化于 `~/.arbiter/stage_agent_routes.json`，供所有新建及未覆写工作区继承；
     - **工作区可选覆盖**：收口在看板顶栏轻量 Popover（替代单一全局会话选择器），持久化于工作区 `spec_flow.json`（`stage_agent_routes`，向后兼容存量工作区），支持一键恢复跟随全局默认；
     - **派发前白盒预览与单次微调**：看板主推进按钮（一键生成方案、增量更新方案、派给审查做方案挑刺、一键并行开发）旁透出本次实际落点摘要（如 `agy · Gemini Pro · 新建` 或 `复用 增量重算 (@agy-6)`），点击旁侧 `▾` 可临时切换 Provider、模型或指定已有在线会话，单次生效且不修改持久化策略。
   - **CLI 模型透传与本机模型探测**：为支持模型参数的 CLI Provider 声明模型启动参数并在新建会话（或显式覆写）时按正确参数顺序注入（位于 `default_args` 之后、`resume` 子命令之前）；未声明模型参数的 CLI 在界面明确提示跟随 CLI 默认配置，严禁盲塞未知参数；提供带短缓存的本机默认模型只读探测（返回纯模型名，不混入端点域名），并在活跃终端记录实际启动/探测模型与阶段标签 `phase_tag`。
   - **后端自动交接路由纠偏与协议透出**：全面替换 8 处后端隐式角色回退及双屏默认配对逻辑，改为优先按 `phase_tag` 匹配工作区内最近对应阶段在线会话（若无则按槽位策略或排除发送者择优）；`arbiter-ctl peers` 与 `spec status` 完整透出 `display_title`、`provider_name`、`model` 与 `phase_tag`；方案挑刺提示附带最近规划会话标识减少 AI 盲猜。

```mermaid
flowchart TD
    A["用户触发看板主推进或后端自动交接"] --> B{"是否指定单次微调目标?"}
    B -- 是 --> C["按单次选定会话或 Provider/模型派发"]
    B -- 否 --> D{"存在工作区级阶段策略覆写?"}
    D -- 是 --> E["读取工作区槽位策略 (planning/critic/implement)"]
    D -- 否 --> F["继承全局默认阶段策略"]
    E --> G{"策略=优先复用 且存在同阶段在线会话?"}
    F --> G
    G -- 是 --> H["复用最近同阶段在线会话并透出可读身份"]
    G -- 否 --> I["按槽位 Provider 与可选模型参数新建会话并打 phase_tag"]
```

2. **会话列表与交接展示双向对齐（消除 `@agent` 识别摩擦）**：
   - **左侧边栏展示升级**：活跃终端行右侧以弱化等宽字体常驻显示 `@agent_name` 短标（仅在鼠标悬停或操作菜单打开时让位给 `...` 菜单，确保当前选中行非悬停时亦可见）；Tooltip 首行完整展示 `标题 (@agent_name · Provider · 模型)`。
   - **Worktree 紧凑自动会话标题**：仅对 Worktree 工作区（容器标题已含变更名）精简全部自动会话标题，去掉重复的变更名后缀，收敛为紧凑阶段名（如 `需求孵化`、`影响探索`、`修订提案`、`方案规划`、`增量重算`、`方案挑刺`、`并行开发`）；普通物理目录与虚拟工作区继续保留 `阶段名 · 变更短标题` 避免多变更撞名。
   - **交接消息、回执与时间线统一可读格式**：终端注入消息头升级为 `[来自 标题 (@agy-6 · provider/model)]:`（保留 `@agy-6` 便于 AI 直接回复）；`arbiter-ctl send` 即时投递与忙时入队回执均携带可读标题与 Provider/模型；协同时间线写入时持久化 `from_label`/`to_label` 快照（兼容历史旧记录），抽屉展示 `方案挑刺 (@agy-7) → 增量重算 (@agy-6)` 并支持点击直接聚焦对应终端。

3. **看板状态冗余大瘦身与派发态滞留修复**：
   - **活跃派发态唯一收口至 4 步流程条（方案 A）**：删除看板顶栏 2 个漂浮派发胶囊与「② 方案」左侧栏顶部 2 个重复派发大横框，将活跃派发态唯一收口到 4 步流程条对应步骤节点内（如 `挑刺中 · @agy-7 ×`、`并行中 · @agy-8 ×`），点击节点主体直接跳转聚焦目标终端，点击 `×` 手动结束状态；跨 Tab 仅在对应主 Tab 标签保留 6px 状态点（附悬停说明）。
   - **修复 3 处派发态滞留并引入防误清状态机**：
     - `"critic"`：追踪目标终端是否经历过 `Busy`（或超过派发冷却期），在终端退出、确认挑刺通过/新一轮方案同步、或经历 `Busy`/冷却期后回归 `Idle` 时自动清除，并支持 `×` 手动关闭；
     - `"apply"`：排除 `[人工验收]` 任务干扰，在所有非人工验收任务完成且目标终端 `Idle`/`Exited`，或目标终端经历 `Busy`/冷却期回归 `Idle` 且无非人工验收 `Doing` 任务时自动清除，并支持 `×` 手动关闭；
     - `"proposal_finalize"`：补齐完成判定，在 `proposal.md` 更新或目标终端经历 `Busy`/冷却期回归 `Idle`/`Exited` 时自动清除。
   - **清理常驻黄色并行开发警告与其余重复元素**：删除「② 方案」左侧栏、「③ 任务」顶部与终端右侧抽屉的常驻黄色并行开发警告条，改为仅在「全量重新生成」二次确认弹窗中当存在活跃并行开发时按需高亮提示保护风险；移除「② 方案」右侧预览栏重复的 `派给审查做方案挑刺`、移除「③ 任务」筛选栏重复的 `一键并行开发 (N)`、精简「② 方案」左侧栏超长常驻按钮（保留「全量重新生成」次级菜单可达并同步修正确认弹窗文案）；同步将终端右侧抽屉派发条升级为可读标题、点击跳转与 `×` 手动结束。

```mermaid
stateDiagram-v2
    [*] --> Dispatched: 看板派发 (记录 dispatched_at, seen_busy=false)
    Dispatched --> ActiveBusy: 目标终端进入 Busy / WaitingApproval (seen_busy=true)
    Dispatched --> Cleared: 目标终端 Exited / 手动点 × / 工件已完成
    ActiveBusy --> Cleared: critic 回 Idle 或确认通过 / apply 非人工任务清空且回 Idle / proposal_finalize 提案更新或回 Idle / 手动点 ×
    Dispatched --> Cleared: 超冷却期且终端持续 Idle 并满足阶段结束条件
    Cleared --> [*]
```

| 状态 | 含义 | 允许触发的退出动作 |
| --- | --- | --- |
| `Dispatched` | 刚完成指令投递，终端可能处于启动或消息注入前短暂空闲 | 进入 `ActiveBusy`；终端退出、工件达标、超冷却期满足条件或用户点 `×` 清除 |
| `ActiveBusy` | 已观测到目标终端进入执行或审批等待态 | 阶段完成条件满足（含 `critic`/`apply`/`proposal_finalize` 规则）或用户点 `×` 清除 |
| `Cleared` | 派发态结束，流程条胶囊与跨 Tab 状态点同步消失 | 可发起新一轮派发 |

### 模块 13：流程条完成闭环、测试缺陷（Bug）归因分流回流与会话排序稳定（v8 新增）
1. **「② 方案」挑刺审查与规范校验完成闭环**：
   - **挑刺结论上报**：挑刺 Agent 审查完成后通过 `arbiter-ctl spec critic pass|block "结论"` 上报「通过」或「阻塞」，看板自动回写对应方案版本的挑刺确认状态与结论摘要；挑刺派发指令末尾明确要求上报结论；
   - **节点内联兜底**：第 3 步节点处于进行中时，直接提供「✓ 标记通过 / 重新挑刺 / 校验规范」快捷动作，人工可随时确认或推翻；
   - **完成判定**：挑刺结论为「通过」且版本对齐，即视为第 3 步完成；规范校验作为副徽标展示（通过 / 失败 / 已过期），不再作为完成的硬性条件；
   - **校验结果持久化**：规范校验结果（含内容指纹）持久化到工作区运行时状态，重启后保留；AI 侧执行的规范校验结果同步回写看板；方案文档内容变化后自动标记为「已过期」；
   - **徽标真实化**：「已跳过」仅在流转历史中存在当前版本的显式跳过记录时展示。无跳过记录时按真实状态展示：已派发挑刺但未收到结论 → 「已挑刺·待确认」；结论为阻塞 → 「挑刺阻塞」；从未挑刺 → 「未审查」；
   - 任务已开始执行时，主推进按钮仍为「进入 ③ 任务」，但第 3 步节点保留补标与重新挑刺入口；需求或方案版本升级后挑刺确认自动失效，需重新审查。
2. **「③ 任务」流程条完成判定修正**：
   - 「并发实施」与「自检与独立审查」两步的判定排除纯 `[人工验收]` 任务，人工验收任务单独以「验收中 N」徽标展示；
   - 「自检与独立审查」完成条件：非人工验收任务全部完成、审查队列为空，且本地自检项全部通过或未配置自检项；
   - 「阶段交付 / 完结归档」新增完成态：已执行归档，或全部任务完成且无待交付仓库。
3. **测试缺陷（Bug）归因分流闭环（保证代码与文档一致，不是单纯改代码）**：
   - **提报**：「③ 任务」流程条与筛选栏提供「提 Bug」入口，打开富文本弹窗，填写标题、严重级别（P0–P3）、关联任务、复现步骤 / 期望结果 / 实际结果，支持粘贴截图与文件（附件目录 `bug-<ts>/`，与需求孵化 `disc-`、需求变更 `amend-` 目录严格隔离）；同时支持 AI 或测试通过 `arbiter-ctl spec bug add` 从命令行提报。Bug 详情落盘至业务仓变更目录 `bugs/BUG-N.md`（含描述、附件引用、归因结论与修订记录），团队可见可追溯；
   - **归因（AI 建议 + 人工确认）**：规划槽位 Agent 对照 Bug、现有方案与代码给出归因类型与证据，通过 `arbiter-ctl spec bug triage <id> --kind impl|design|requirement|invalid --reason "..."` 上报；用户在 Bug 卡片上确认或改判。未确认前 Bug 处于「待归因」，不允许派发修复；
   - **按类型分流**：

     | 归因类型 | 判断依据 | 处理路径 | 涉及文档 |
     | --- | --- | --- | --- |
     | 实现缺陷 `impl` | 代码不符合现有方案与协议 | 在 `tasks.md`「Bug 修复（测试反馈）」分组生成 `[Bug][Px]` 修复任务（关联原任务与方案章节），可单条派发给开发实施槽位，也可被「一键并行开发」认领 | 仅追加 `test-plan.md` 回归用例 |
     | 方案缺陷 `design` | 方案遗漏或设计错误，需求本身无误 | 回到「② 方案」，以 Bug 为输入执行增量修订：原地修订受影响的 `design.md` 章节与图表、`specs/`、`tasks.md`，并生成修复任务；同一轮多个方案缺陷合并为一次增量修订；修订后挑刺确认与校验失效，需重审 | `design.md` / `specs/` / `tasks.md` / `test-plan.md` |
     | 需求缺陷 `requirement` | `proposal.md` 未覆盖或与预期冲突 | 升级为「① 需求」两段式需求变更，沿既有链路同步下游方案与任务 | 自 `proposal.md` 起全链路 |
     | 非缺陷 `invalid` | 环境问题、误报或重复 | 填写原因后关闭 | 无 |

   - **修复中上报升级**：修复 Agent 发现按现有方案无法修复，或必须偏离方案时，严禁直接改代码，须通过 `arbiter-ctl spec bug escalate <id> --reason "..."` 将 Bug 升级为方案缺陷并回到「② 方案」（与「禁止 Fixer 自证关闭」纪律一致）；
   - **验证**：修复任务复用 `Todo → Doing → Review → Done` 流转，进入审查后由提报人「验证通过」（完成）或「验证不通过」（附原因打回，审查轮次 +1），不新增独立 Bug 状态机；
   - **回归沉淀**：每个 Bug 验证通过后，均向 `test-plan.md` 追加对应回归用例，纳入下一轮人工验收；
   - **流程条与归档联动**：「② 方案」存在未完成修订的方案缺陷时，显示「待修订（Bug N）」；「③ 任务」展示「待归因 / 修复中 / 待验证」计数；阶段交付弹窗展示未关闭 Bug 数；存在未关闭 Bug 或方案缺陷对应文档未同步时，「归档收尾」给出软提示，但不阻断。

```mermaid
flowchart TD
    A["测试提报 Bug（UI 或 arbiter-ctl spec bug add）"] --> B["AI 归因并给出证据"]
    B --> C{"用户确认归因类型"}
    C -- 实现缺陷 --> D["生成 Bug 修复任务"]
    C -- 方案缺陷 --> E["② 方案按 Bug 批量增量修订 design/specs/tasks"]
    C -- 需求缺陷 --> F["① 需求两段式变更并同步下游"]
    C -- 非缺陷 --> G["填写原因关闭"]
    F --> E
    E --> D
    D --> H["派发修复或一键并行开发认领"]
    H --> I{"修复中是否需偏离方案?"}
    I -- 是 --> J["escalate 升级为方案缺陷"]
    J --> E
    I -- 否 --> K["进入审查 Review"]
    K --> L{"提报人验证"}
    L -- 不通过 --> H
    L -- 通过 --> M["任务完成并向 test-plan.md 追加回归用例"]
```

| Bug 阶段 | 含义 | 允许的后续动作 |
| --- | --- | --- |
| 待归因 | 已提报，归因未经用户确认 | AI 归因上报、用户确认或改判；不允许派发修复 |
| 修订中 | 已确认为方案缺陷或需求缺陷，对应文档修订未完成 | 完成增量修订或需求变更后生成修复任务 |
| 修复中 | 修复任务处于待办或进行中 | 派发或认领修复；需偏离方案时 escalate |
| 待验证 | 修复任务进入审查 | 提报人验证通过或打回 |
| 已关闭 | 验证通过（已沉淀回归用例）或判定为非缺陷 | 必要时重新打开 |

4. **左侧会话列表排序稳定**：
   - 每个会话首次创建时记录并持久化创建时间，重启 Arbiter 恢复会话、重新启动已退出会话，均沿用原创建时间；
   - 在线会话统一按创建时间倒序（最新创建的在最上方），创建时间相同时按终端序号倒序；存量会话无创建时间记录时，按终端序号兜底；
   - 排序依据与 CLI 会话探测所用的启动时间解耦，不影响既有会话识别。

---

## 核心业务规则与边界场景

1. **v1 导航与运行时主链路（完整保留）**：
   - 打开源码按需拉起对应语言 LSP（未启或 `Starting`/`Indexing` 零等待降级轻索引）→ `Ready` 后自动切入编译器级精准跳转/Hover/References/Peek/`⌘O`/面包屑 → 切工作区、超过 `max_active_servers` 或闲置超时自动异步释放进程与轻索引 RAM；
   - 快速移动鼠标或连按跳转时，旧请求经代际号 + `$/cancelRequest` 作废；>2MB 文件跳过全量文本克隆与 Hover；`jdt://`/`jar://` 以只读虚拟 Tab 展示并禁止落盘；外部 LSP 异常或连续 5 次超时自动熔断并保留 stderr 诊断日志。
2. **管理弹窗互斥与上下文隔离**：
   - 点击顶部 **Agent** 与 **LSP** 按钮分别打开独立弹窗，互相自动关闭前序弹窗；`Esc` 优先关闭当前处于前景的管理弹窗或二次确认条，不误关底层编辑态（如 Peek 面板仅在顶层无弹窗时响应）。
   - 执行 LSP 安装/升级/卸载任务时，`cli_task_busy` 中的 Agent 安装/升级与 `lsp_task_busy` 中的语言服务任务互不阻塞、状态条与日志相互隔离；同一 `lsp_task_busy` 进行中禁止并发发起第二个修改托管环境的 LSP 安装/卸载动作，防止 npm/文件目录并发写入竞争。
3. **前置工具链缺失与离线/网络异常**：
   - 当宿主机缺少所需下载/包管理工具（如无 `go`、无 `node`/`npm`、无可用解压/下载工具或网络不可达）时，点击安装前或执行时必须返回结构化中文错误提示、展示完整手动命令与缺失前提说明，并提供「在终端运行」入口，严禁静默失败或写入半成品损坏目录。
4. **正在运行中的语言升级与卸载边界**：
   - 若 Java 或其他语言 LSP 正在代码视图中 `Starting`、`Indexing` 或 `Ready` 运行，用户在 LSP 管理中心触发升级或卸载并二次确认后，系统先行停止该语言全部会话、清理缓存的旧会话状态，再执行清理/覆盖，编辑器自动回退轻索引，界面与文件树操作无报错、无卡顿。
5. **跨平台与自定义配置优先**：
   - 全语言探测与路径解析均兼容 macOS（arm64/x86_64）、Linux（x86_64）及 Windows（x86_64 `.exe` 后缀）；Windows 端在无原生一键安装脚本时必须输出结构化中文手动命令与「在终端运行」引导，不静默失败；用户配置自定义命令或二进制路径后始终优先使用覆写项，并可随时一键恢复为「托管优先 / 系统回退」自动探测模式。
6. **Java / Python 多版本运行时合并与兼容边界**：
   - `jdtls` 服务 JVM 始终要求 ≥ 21（UI 禁止将 JDK < 21 设为 `java_home`），而项目运行时池支持纳入 JDK 8 ~ 25+；关闭 `auto_detect_runtimes` 后仅发送手动 `[[java.runtimes]]`；Python 在 `pyrightconfig.json` 已显式指定 `venvPath`/`venv` 时不强行覆盖 `python.pythonPath`。
7. **去角色化与存量工作区兼容**：
   - 移除 UI 层角色定义、协作设置与终端底部指令栏后，已有工作区持久化配置中遗留的 `team_preset`、`role_bindings` 及历史 `FollowRole` 选择仍需平稳反序列化并自动按「新建会话（首选 Agent）」兜底，不得出现解析失败或行为异常。
8. **富文本粘贴与附件目录隔离边界**：
   - 普通纯文本/多行代码粘贴严禁误触发原生剪贴板图片兜底；`amend-<ts>` 与 `disc-<ts>` 目录严格隔离，清空一方草稿不得误删另一方附件；>20MB 文件或目录按原路径链接引用不整包拷贝。
9. **两段式拍板会话延续与离线兜底**：
   - 原探索会话在线时拍板默认复用该会话保持完整讨论记忆；若原探索会话已退出，明确回退新建当前首选 Agent 会话并携带探索结论文件内容，确保上下文不丢失。
10. **看板 3 主阶段流程软门禁、横切交付与终局归档物理边界**：
    - 「① 需求」「② 方案」「③ 任务」顶部流程条当前节点完全由真实文件状态与 `FlowRuntimeOverlay` 自动推导，不引入易与现实脱节的独立手工状态机；
    - 软门禁仅展示推荐推进路径与缺失/漂移提示，不强行阻断用户跨步或跳过非必选环节（如挑刺审查）；
    - ①/②/③ 阶段的回退均属于非破坏性软回退（仅调整阶段状态、标脏待同步、重开任务或经二次确认恢复基线快照，绝不静默删除已有业务代码）；横切「阶段交付弹窗」负责各阶段日常 commit/push/pull 与本地自检；「归档收尾弹窗」涉及归档迁移、`git push`、分支合并与 Worktree 清理等外部不可逆操作时必须明确提示不可逆边界，禁止伪造可一键回退的假象。
11. **文档零侵入、项目规范优先与执行闭环止损原则（v4 新增）**：
    - Arbiter 严禁向 `proposal.md` 注入工具私有注释头或强制改写外部规范仓已有格式；所有版本与漂移判定均基于 `ProposalBaseline.content_sha256` 与本地 `FlowRuntimeOverlay`；
    - 仓库自身的 `openspec/config.yaml` 与 `docs/architecture.md` 须无截断完整透传且优先级高于 Arbiter 内置通用模板；
    - 并行实施指令遵循 `opsx-apply-loop` 止损规则：禁止 Fixer 自证关闭语义问题，达到修复轮次上限或同一问题连续两次失败即熔断交人处理。
12. **技术方案阶段 Worktree 仓库增减与安全边界（v5 新增）**：
    - 漏选仓库支持配置 `auto_mount_missing_repos`（默认开启自动补充），自动补充仅限于当前根项目 `discovered_repos` 内确实需要代码改造的子仓且完成后支持看板一键撤销；切换为手动确认模式时，AI 发现漏选仓库须上报建议并暂停写入方案文件，待用户确认后再继续；
    - 多选仓库严禁自动静默移除，仅由 AI 提出原因供用户在「移除 Worktree」「转为只读参考仓」「保持不变」间自主决定；
    - 严禁卸载 `is_spec_hub` 需求总仓，脏工作区/未推送提交坚持 `RemoveGuardError` 拦截且严禁 AI 擅自传 `--force`；单仓 ↔ 多仓（`1 ↔ ≥2`）切换后，规划状态与主仓 `overall-design.md` 规则保持实时一致。
13. **白盒阶段协同、会话身份对齐与派发态生命周期边界（v7 新增）**：
    - 阶段协同策略严格遵循「单次微调（不落盘） > 工作区覆写（`spec_flow.json`） > 全局默认（`stage_agent_routes.json`） > 首选 Agent + 本机默认模型」优先级；所有新增持久化字段均带 `#[serde(default)]` 向后兼容存量工作区，旧 `role_bindings` 残留配置不引发解析失败；
    - 仅对声明 `model_flag` 的 CLI Provider 注入模型参数，并置于 `resume` 类子命令之前，严禁向不支持的 CLI 传递未知参数导致启动失败；
    - 派发态自动清除必须防派发瞬间竞态（未经历 `Busy` 且未过冷却期不得因初始 `Idle` 误清），并始终保留人工点击 `×` 兜底清除能力；Worktree 标题精简不得误伤普通物理目录与虚拟工作区的多变更辨识度。
14. **流程条完成证据、Bug 归因分流与会话排序边界（v8 新增）**：
    - 流程条完成态只能来源于真实证据（挑刺结论、校验结果、任务与自检状态、显式跳过记录），禁止仅凭任务进度推断「已跳过」；挑刺阻塞结论不得视为完成；
    - Bug 必须先归因再修复：方案缺陷须先修订方案 / 协议 / 任务文档再改代码，需求缺陷须走需求变更；修复 Agent 严禁绕过方案直接改代码，发现方案问题必须 escalate；未经用户确认归因的 Bug 不得派发修复；
    - Bug 与原任务关联，不改写已完成任务的勾选状态；每个 Bug 验证通过后必须沉淀回归用例；Bug 附件目录与需求孵化、需求变更附件目录严格隔离；
    - 新增持久化字段全部向后兼容存量工作区（缺省值不引发解析失败）；会话排序依据与会话探测时间戳解耦，存量会话按终端序号兜底。

---

## Capabilities

### New Capabilities
- `agent-collab-transparency-and-naming`：3 能力槽位双层阶段协同策略、CLI 模型透传与本机模型探测、后端 `phase_tag` 智能交接路由、会话与交接/时间线可读身份格式及点击聚焦。
- `test-defect-loop`：测试缺陷提报（UI + CLI）、AI 归因 + 人工确认、实现 / 方案 / 需求 / 非缺陷四类分流、修复中 escalate、提报人验证与回归用例沉淀、Bug 计数与归档软提示。

### Modified Capabilities
- `workspace-session-ui-simplification`：左侧边栏活跃行弱化常驻 `@agent_name`（仅悬停/菜单打开让位 `...`）与完整 Tooltip、Worktree 紧凑自动会话标题、看板顶栏会话选择器升级为轻量阶段路由 Popover；v8 补充会话列表按持久化创建时间稳定排序（最新在上，重启与重新启动不变序）。
- `board-stage-workflow-and-delivery`：活跃派发态唯一收口至 4 步流程条（点击跳终端 + `×` 结束）与跨 Tab 6px 状态点、修复 `critic`/`apply`/`proposal_finalize` 滞留、清理常驻黄色并行开发警告（按需迁入全量重生成确认弹窗）及看板/抽屉重复操作按钮；v8 补充挑刺结论上报与节点内联确认、校验结果持久化与回流、「已跳过」真实化及「③ 任务」流程条完成判定修正。

---

## 代码影响面雷达

- **`crates/arbiter-index`**
  - `src/lsp_uri.rs`、`src/lsp_client.rs`、`src/lsp_manager.rs`、`src/lib.rs`（v1/v2 已建立双工异步客户端、虚拟 URI 与多活 LRU 池，v3 继续复用其能力）；
  - `src/lsp_bridge.rs`：JDK 探测兼容 Windows `bin/java.exe`，补充 `~/.local/share/mise/installs/java` 与 Linux `/usr/lib/jvm` 扫描；
  - `src/lsp_registry.rs`、`src/lsp_installer.rs`：扩展全 8 语言托管安装/升级/卸载；`JavaLspConfig` 新增 `auto_detect_runtimes` 与 `runtimes` 合并注入 `java.configuration.runtimes`；`resolve_generic_lang_spec` 透传 `repo_root`，补充 Python `.venv`/`venv`/`env`（及 `VIRTUAL_ENV`/`CONDA_PREFIX`）自动探测注入 `python.pythonPath`。
- **`crates/arbiter-workspace`**
  - `src/worktree_ops.rs`、`src/store.rs`：`remove_sub_repo_ex` 增加 `is_spec_hub` 需求总仓拦截守卫与最后一个业务仓保护；`add_sub_repos_ex` 挂载新仓后自动从 `ref_repos` 去重；补充工作区 `ref_repos` 持久化更新能力。
- **`crates/arbiter-ctl`**
  - `src/main.rs`：新增 `arbiter-ctl repo suggest` 子命令，支持 AI 结构化上报漏选/多选/已自动补充仓库建议与原因；v7 同步升级 `peers` / `send` / `spec status` 输出，完整透出可读标题、`provider_name`、`model` 与 `phase_tag`。
- **`crates/arbiter-plugin`**
  - `src/openspec.rs`、`src/provider.rs`、`src/usage.rs`：`prepare_openspec_amend_explore_dispatch` 约定探索结论文件路径，及 `prepare_openspec_proposal_finalize_dispatch` 兼容复用探索会话上下文；移除私有 `<!-- arbiter:proposal-version: vN -->` 写入模板并将 `parse_proposal_version_header` 转为只读兼容 + 通用变更表提取；解除 `openspec/config.yaml` 1200 字符截断并完整注入 `config.yaml` 与 `docs/architecture.md`；升级 `prepare_openspec_proposal_finalize_dispatch`、`prepare_openspec_stage_dispatch_ex`、`prepare_openspec_plan_bundle_dispatch`、`prepare_openspec_incremental_recompute_dispatch`、`prepare_openspec_parallel_apply_dispatch_ex` 与 `init_openspec_repo`，落地固定章节骨架、条件化 Mermaid 图表约束与 `opsx-apply-loop` 质量闭环纪律；v5 新增透传未挂载候选仓清单与自动/手动补充模式指令，及规划前本地静态预检（业务仓为 0 拦截 + `proposal.md` 命中未挂载仓名检测）；v7 为 `CliProvider` 新增 `model_flag` 及 `build_launch_command` 模型注入（位于 `default_args` 后、`resume` 前），并抽离带缓存的 `detect_native_default_model` 返回纯模型名。
- **`crates/arbiter-swarm`**
  - `src/flow.rs`、`src/hub.rs`、`src/protocol.rs`、`src/terminal.rs`、`src/lib.rs`：`FlowRuntimeOverlay` 新增 `#[serde(default)]` 字段 `stage_history: Vec<StageFlowEvent>`（含阶段交付事件）、`design_critic_reviewed_version: Option<u32>` 与 `repo_scope_suggestions: Vec<RepoScopeSuggestion>`，补充阶段推进/回退记录、重置同步标脏与清除挑刺标记接口；`WorkspaceFlowConfig` 新增 `auto_mount_missing_repos`（默认 `true`）；`spec_sync_design` 以 `content_sha256` 基线闭合同步并维护本地版本号，不再依赖注释版本号；扩展仓库建议上报 IPC，强化 `handle_repo_add`（同步 `proposal.md`、清理 `ref_repos`、自动补充审计）与 `handle_repo_remove`（SpecHub 拦截）并触发前端刷新通知；v7 新增 `StageRouteSlot` / `StageAgentRoutes` 与 `WorkspaceFlowConfig.stage_agent_routes`，在 `ManagedTerminal` 记录 `model`/`provider_name`/`phase_tag`，在 `PeerInfo` 补充 `provider_name`/`model`/`phase_tag`、在 `TimelineEvent` 补充 `from_label`/`to_label` 快照，替换 8 处隐式 `role_bindings` 回退为 `phase_tag` + 槽位智能匹配并升级注入头/回执/挑刺提示格式。
- **`crates/arbiter-app`**
  - `src/main.rs`：顶部标题栏 `Agent` 旁独立 `LSP` 按钮与状态标识、应用菜单项与 `Esc` 关闭链；
  - `src/modals.rs`：`render_cli_settings_modal` 仅保留 OpenSpec + AI Agent CLI 管理并新增紧凑「阶段默认协同策略」配置分区；各派发弹窗复用去角色化会话选择器；解耦 `render_rich_brief_editor`、`render_amend_requirement_modal` 富文本化与尺寸升级、图片缩略图与点击预览；新增横切「阶段交付弹窗」（复用分仓提交/推送/拉取/自检与 `git_ops_modal`）与独立「归档收尾弹窗」；v7 在「全量重新生成」二次确认弹窗动态提示并行开发保护风险并修正提示文案；
  - `src/lsp_ui.rs`：独立 LSP 管理中心弹窗；Java 卡片拆分「服务运行 JDK（≥21）」与「项目运行时 JDK 池（开关 + 增删/设默认）」并阻断 JDK < 21 误点；
  - `src/workspace_rail.rs`：v7 为活跃会话行右侧常驻展示弱化等宽 `@agent_name`（仅悬停/菜单打开时让位 `...`），Tooltip 首行补全 `@agent + Provider + 模型`；
  - `src/swarm_view.rs`：移除底部 `show_collab_bar` 指令栏与右侧抽屉角色分工条；右侧抽屉顶部阶段导航与看板 3 主 Tab 结构保持同步对齐；v7 清理抽屉黄色并行开发警告、升级抽屉派发条支持可读标题/点击跳转/`×` 结束，时间线展示 `标题 (@agy-N)` 并支持点击聚焦终端；
  - `src/board_view.rs`：移除顶栏「协作设置」按钮与 `Rev N` 重复文案，并将分段 Tab 收敛为「① 需求 | ② 方案 | ③ 任务」+ 右侧「交付 (N)」与「归档收尾」入口；全处会话选择器移除「跟随角色」，下拉项与选中按钮均优先展示当前会话标题；`render_board_session_selector` 去掉 `（干净上下文）`、横幅拍板入口带入探索结论与探索会话；精简「② 方案」视图双主按钮重复与左侧栏冗余 `proposal` 占位条；移除 `proposal.md` 存量默认 v1 提示；为 ①/②/③ 统一接入紧凑顶部 4 步流程条（`render_stage_stepper`）、折叠式流转历史、阶段回退菜单、本地自检迁移与不可逆边界提示；v5 新增「② 方案」左侧栏「涉及仓库」概览卡片（自动/手动补充开关、快捷调整子仓）与仓库范围建议交互卡片（补充/撤销/移除/转参考/保持不变）；v7 移除顶栏 2 漂浮胶囊、② 方案左侧 2 派发大框、常驻黄色警告及 3 处重复按钮，4 步流程条承载唯一活跃派发态（点击跳终端 + `×` 关闭）与跨 Tab 6px 状态点，顶栏会话选择器升级为轻量阶段路由 Popover，主推进按钮旁提供落点摘要与 `▾` 单次微调；
  - `src/code_view.rs`：统一 Markdown 预览 `image_source` 的 `<>` 剥离与 percent-decode；
  - `src/state.rs`：`show_lsp_settings` 等独立 LSP 任务状态、Java 运行时配置更新与异步重启、清理 `DispatchTarget`/`dispatch_input`/`dispatch_message_from_bar`，并将默认派发会话策略统一切为 `NewSession`；`amend_modal_input` 升级 `EditorState`、独立 `amend-<ts>` 附件目录、剪贴板 `ExternalPaths` 优先与 macOS `NSPasteboard` 图片兜底、带空格路径尖括号与附件删除同步、`submit_amend_proposal_only` 复用探索会话、`has_active_parallel_dev` 排除纯 `[人工验收]` 误报；停止向 `proposal.md` 写盘私有版本头，漂移检测统一以 `content_sha256` 对比 `ProposalBaseline`；重构 `BoardSubView`、新增 `DeliverScope` 与阶段交付/归档收尾弹窗状态、实现 ①/②/③ 阶段状态推导、软门禁路由、阶段回退与 `stage_history` 写入；v5 将 `mount_sub_repo`/`unmount_sub_repo` 改为异步并联动同步 `proposal.md`/刷新 `openspec_snapshot`/重建 overlay/清理移除仓 LSP 会话，新增规划前本地静态预检、未挂载候选仓与策略透传及仓库建议处理动作（采纳挂载/转只读参考/移除/忽略/恢复续跑）；v7 为 `OpenSpecDispatchState` 增加 `seen_busy`、修复 `critic`/`apply`/`proposal_finalize` 滞留清除与手动关闭能力、加载/保存全局 `stage_agent_routes.json` 与工作区覆写、实现按槽位解析及单次微调、仅对 Worktree 精简 11 处自动会话标题、`RailSessionEntry` 补充 `model`/`phase_tag`，以及移除 `toggle_dual_terminal_layout` 的旧 `role_bindings` 依赖。
- **v8 增量影响面**
  - `crates/arbiter-swarm`（`flow.rs`、`hub.rs`、`protocol.rs`、`terminal.rs`）：运行时状态新增挑刺结论、规范校验快照与 Bug 元数据（均向后兼容）；新增挑刺结论上报及 Bug 提报 / 归因 / 升级 IPC；规范校验结果回写；终端与已保存终端记录新增持久化创建时间，并在恢复与重新启动时透传；
  - `crates/arbiter-ctl`（`src/main.rs`）：新增 `spec critic pass|block` 与 `spec bug add|triage|escalate|list` 子命令；
  - `crates/arbiter-plugin`（`src/openspec.rs`）：挑刺指令要求上报结论；新增 Bug 归因指令、以 Bug 为输入的批量方案增量修订指令、修复派发 escalate 纪律与回归用例追加模板；
  - `crates/arbiter-app`（`board_view.rs`、`state.rs`、`modals.rs`、`swarm_view.rs`）：流程条完成判定与节点内联动作、「提 Bug」富文本弹窗与独立附件目录、Bug 卡片归因确认与验证、Bug 计数与归档软提示、会话列表按创建时间稳定排序。

---

## 非目标范围 (Non-Goals)

- **沿用 v1 非目标**：不实现代码自动补全（Completion）、重命名重构（Rename/CodeAction）、实时编译诊断波浪线（Diagnostics）与调试器（DAP）；不做 IntelliJ IDEA 桌面 RPC 桥接；不在 Rust 内自研编译器前端；
- **v2 / v3 明确不做的事项**：
  - 不强行代管或静默安装语言本身的重型全套编译器 SDK/多版本运行时（如 Go SDK、Node.js、LLVM 全家桶、Python 多版本解释器或 JDK 8/17/25 一键下载安装；仅维持现有 Java `JDK 21` 快捷辅助、语言服务器二进制自身托管安装，以及对用户本机已有/手动配置运行时的探测与注入）；
  - 不私自修改用户全局 Shell 配置文件（`~/.zshrc`、`~/.bashrc`）或全局系统 PATH，不静默删除 `/usr/bin`、Homebrew 等外部包管理器所安装的第三方程序。
- **v4 明确不做的事项**：
  - 不接入特定公司内网专属可测性分析 HTTP 服务（如内网接口与 TAPD 知识库），也不把特定业务团队私规（如 MySQL 表前缀/字段校验、特定 JDK 版本语法禁令、特定配置中心命名约定等）硬编码进 Arbiter 默认模板（均由各仓库自身的 `openspec/config.yaml` 与 `docs/architecture.md` 覆盖扩展）；
  - 不在 Arbiter Rust 侧内置类似 `.opsx-apply-loop` 的独立外部 Python 控制脚本与持久化循环状态机，本期以 `tasks.md` 与并行实施 Prompt 闭环纪律落地。
- **v5 明确不做的事项**：
  - 不自动从远端 Git clone 当前 `RootProject` 根目录之外的未知仓库（候选仓库范围仅限于当前 `RootProject.discovered_repos` 已扫描发现的仓库）；
  - 不对多勾选仓库执行无人确认的静默自动删除或自动加 `--force` 强制清理。
- **v7 明确不做的事项**：
  - 不恢复旧版重型「协作设置 / 队形预设 / 手动绑定具体 `@agent` 实例」弹窗；
  - 不为未声明 `model_flag` 的小众或自定义 CLI 猜测并硬塞未知模型命令行参数，也不对运行中已有终端执行强行重启以动态切换模型；
  - 不变更普通物理目录与虚拟工作区的带变更标题命名规则，避免多变更会话互相撞名。
- **v8 明确不做的事项**：
  - 不对接外部缺陷管理平台（如 TAPD / Jira）的双向同步；
  - 不新增独立的 Bug 看板或独立 Bug 状态机（复用任务流转与 `bugs/BUG-N.md` 记录）；
  - 不对未经用户确认归因的 Bug 自动派发修复。

---

## 验收标准

1. **v1 核心能力达标**：多语言异步 LSP 无死锁/无卡顿、按需多活 `max_active_servers = 2` LRU 驱逐、闲置与切工作区自动释放、轻索引按需加载与 `Ready`/5min 卸载、`jdt://`/`jar://` 只读虚拟 Tab、Hover/Definition 防抖与取消、内联 Peek/`⌘O`/`⌘⌥O`/符号面包屑均可正常工作。
2. **管理入口与职责完全独立**：
   - 打开「Agent 与 CLI 工具管理」弹窗不再出现多语言 LSP 设置区块；
   - 顶部标题栏独立 **LSP** 按钮（含 `LSP` / 活跃计数 / 异常态指示）、应用菜单独立入口（`LSP 语言服务管理...`）与代码视图工具栏设置按钮均可打开独立 LSP 管理中心弹窗，且与 Agent 弹窗打开互斥；
   - 在 LSP 管理中心执行安装/升级/卸载任务时，任务进度、命令预览、输出日志与二次确认（含 Java `jdtls` 在内的全 8 语言统一确认条）完全独立于 Agent 管理弹窗，两者互不干扰。
3. **全语言安装、升级与安全卸载闭环可用**：
   - 全部 8 个语言条目均可展示明确的安装来源分类（`Arbiter 托管` / `Homebrew` / `Rustup` / `系统外部已有` / `未安装`），探测与启动严格遵守「自定义覆写 > Arbiter 托管目录 > 系统 PATH」顺序；
   - macOS/Linux 上 Arbiter 托管语言可完成「一键安装（含 Python `npm -> venv` 降级与 C/C++ `clangd` Release 下载）→ 探测转可用 → 无需重启直接可在代码视图拉起 LSP → 先异步 `stop_key` 停机再升级或经二次确认安全卸载 → 回落轻索引兜底」完整闭环；
   - `/usr/bin`、Xcode CLT 等外部系统安装禁止静默误删；缺失前置工具链、命令失败或 Windows 手动指引场景均给出明确中文提示、完整命令预览与「在终端运行」兜底。
4. **多版本项目运行时适配达标（v3 新增）**：
   - Java：LSP 管理中心服务运行 JVM 仅允许选择 ≥21，不再出现点击 JDK 8 导致启动报错；开启 `auto_detect_runtimes` 或手动配置 `[[java.runtimes]]` 后，`jdtls` 收到的 `java.configuration.runtimes` 正确合并且手动同主版本优先级高于自动探测，配置修改后自动重启活跃 Java LSP 生效；
   - Python：打开包含 `.venv`/`venv`/`env` 的 Python 仓库且未在 `pyrightconfig.json` 显式覆盖时，`resolve_launch_spec` 自动注入 `python.pythonPath`，三方库跳转可用。
5. **终端与看板 UI 精简及去角色化会话选择达标（v3 新增）**：
   - 终端页底部不再渲染指令输入栏，看板顶栏不再渲染「协作设置」与 `Rev N` 冗余文案，终端右侧抽屉不再渲染角色分工条，且存量工作区配置兼容无报错；
   - 看板顶栏、派发弹窗与只读探索下拉统一仅提供「已有在线会话」与「按 Agent 类型新建会话」，默认选为「新建会话（当前首选 Agent）」，选中已有会话时下拉列表与按钮均正确展示会话标题。
6. **需求变更富文本化、图片/文件粘贴补强、拍板闭环与需求/方案流程集成达标（v4 新增）**：
   - 会话选择器下拉菜单不再出现 `（干净上下文）` 后缀，统一展示为 `新建 {Agent} 会话` 且 hover 提示同步精简；
   - 「发起需求变更」弹窗具备与「新建需求」完全一致的 Markdown 富文本编辑/分屏/预览、Mermaid/Frontmatter/本地图片渲染、清空草稿与 `⌘+Enter`/`Ctrl+Enter` 快捷提交，默认尺寸为 `820×560`，附件落盘独立 `amend-<ts>` 目录且与 `disc-<ts>` 互不干扰；
   - Finder 复制文件/截图（含带空格/中文名与 `heic`/`tiff`）、macOS 浏览器/微信/飞书复制图片按 `⌘V` 均可正常落盘并插入有效的 Markdown 引用与实时预览，批量插入自动换行，删除附件同步清理正文引用，图片附件展示缩略图并支持点击查看大图预览，且普通纯文本/代码粘贴不受影响；
   - 两段式需求变更处于 `amend_explore` 且原探索会话在线时，点击横幅「拍板修订 proposal.md（v+1）」自动带入探索结论并默认预选原探索会话，拍板提交发回该探索会话延续上下文（离线时自动回退新建首选 Agent 会话并携带探索结论）；当探索会话仍在线但 `proposal.md` 版本或内容已相对探索起点更新（如 AI/外部编辑器直接写盘升版）时，蓝色「正在执行只读变更影响探索」横幅自动消失（且支持手动关闭），不再与「需求已更新，方案待同步」条矛盾并存；
   - 在「② 方案」视图出现顶部「需求已更新，方案待同步」横幅时，全页仅展示一个「增量更新方案」主按钮（左侧栏不重复渲染第二个蓝色主按钮，且「全量重新生成」仍可访问）；仅剩 `[人工验收]` 任务为 `Doing` 时不再误报「当前有并行开发正在进行」黄色警告；左侧工件列表不再显示冗余的「需求提案 · 已在 ① 需求 维护」占位卡片。
   - 看板顶栏收敛为 **3 主 Tab（`① 需求 | ② 方案 | ③ 任务`）** + 顶栏右侧独立 **「交付 (N)」** 与 **「归档收尾」** 入口（终端右侧抽屉导航同步对齐）；「① 需求」「② 方案」「③ 任务」内容区顶部统一展示 48px 紧凑 4 步横向流程条（含 4 节点状态、右侧唯一动态主推进按钮、阶段交付/回退菜单与默认折叠的流转历史），原探索/漂移提示统一收口无堆叠；
   - 软门禁不强行阻断跳过挑刺或跨步操作；①/②/③ 支持非破坏性阶段回退与阶段内随时打开横切「阶段交付弹窗」（自动按当前阶段上下文预选对应仓库变动与提交模板，③ 任务阶段内嵌本地自检并支持按波次多次自检、提交与推送）；所有推进/交付/回退均持久化记录至 `stage_history` 并兼容存量工作区；「归档收尾弹窗」彻底隔离终局不可逆操作（完结校验 → OpenSpec 归档 & 知识沉淀 → 归档 MR → Worktree 清理）并明确标示不可逆边界。
7. **去私有版本头、固定文档骨架/流程图与 `opsx-apply-loop` 闭环达标（v4 合并新增）**：
   - Arbiter 新建或修订 `proposal.md` 时不再写入 `<!-- arbiter:proposal-version: vN -->` 与私有 `## 版本与变更记录` 块，外部规范仓原生 `proposal.md` 保持零侵入、无冗余 Git Diff；基于 `ProposalBaseline.content_sha256` 与本地 `FlowRuntimeOverlay` 的漂移检测、同步闭合及对存量旧注释头/通用 Markdown 变更表的只读兼容全部正常；
   - `openspec.rs` 解除 `openspec/config.yaml` 1200 字符截断，全阶段（提案定型/阶段规划/一体化规划/增量重算）完整透传仓库 `config.yaml` 与 `docs/architecture.md` 且项目规则优先级高于 Arbiter 默认模板；`proposal.md` 与 `design.md`（及多仓 `overall-design.md`）生成指令固定章节骨架、条件化 Mermaid 流程图/时序图/状态机/ER 图、标准验收/接口/边界表及增量更新原地修订要求，且 `init_openspec_repo` 默认生成带通用图表与章节 `rules` 的 `config.yaml`；
   - `tasks.md` 生成指令要求绑定 `design.md` 章节与验证方式；`prepare_openspec_parallel_apply_dispatch_ex` 包含轻量/标准节奏划分、机器校验先于语义复核、独立只读 Reviewer 复核（禁止 Fixer 自证关闭）与修复轮次/连续失败熔断规则，且相关单元测试全部通过。
8. **技术方案阶段 Worktree 仓库范围诊断与动态增减闭环达标（v5 新增）**：
   - **本地静态预检生效**：业务子仓为 0 时点击「一键生成方案」被明确拦截并引导挂载；`proposal.md` 正文显式提及根项目未挂载仓名时弹出轻量补挂/忽略确认条；
   - **默认自动补充与手动暂停模式达标**：`auto_mount_missing_repos` 默认开启且可在「② 方案」切换；自动模式下 AI 探索确认漏选仓需改代码后可调用 `arbiter-ctl repo add` 挂载并自动同步 `proposal.md` 一次性出齐完整方案（单仓→多仓自动按主仓规则生成 `overall-design.md`），看板显示「已自动补充」记录并支持一键撤销移除；关闭开关切换手动模式后，AI 发现漏选仓上报建议并暂停写入方案文件，用户点击「一键挂载并继续」或「忽略并继续」后顺畅续跑；
   - **多勾选仓提示与安全守卫达标**：AI 发现多余挂载仓后严禁自动删除，在「② 方案」展示建议卡片支持「移除 Worktree」「转为只读参考仓」「保持不变」三种处理；`is_spec_hub` 需求总仓与最后一个业务仓受卸载保护，脏目录/未推送提交触发 `RemoveGuardError` 拦截且 AI 严禁自动 `--force`；
   - **全链路状态联动**：无论 UI 还是 IPC 增删子仓，均后台异步完成并自动刷新 `openspec_snapshot`、重建轻索引 overlay、清理被移除仓活跃 LSP 会话及更新单/多仓主仓视图，无主线程卡顿或状态滞留。
9. **白盒阶段协同、会话身份双向对齐与看板状态瘦身达标（v7 新增）**：

| # | 场景 | 前置条件 | 预期结果 |
| --- | --- | --- | --- |
| 1 | 阶段槽位双层策略与单次微调 | 全局与工作区已配置默认或覆写阶段策略，当前处于看板任意阶段主按钮旁 | 全局默认持久化至 `~/.arbiter/stage_agent_routes.json`，工作区覆写持久化至 `spec_flow.json` 且支持恢复默认；主按钮旁展示落点摘要，通过 `▾` 单次切换 Provider/模型/复用会话仅本次生效且不改写持久化配置 |
| 2 | CLI 模型参数注入与本机默认探测 | 选用声明 `model_flag` 的 CLI（含带 `resume` 子命令的 CLI）或未声明 `model_flag` 的小众 CLI | 声明 `model_flag` 时模型参数注入在 `default_args` 后、`resume` 前并记录至终端与 `PeerInfo`；未声明时 UI 提示跟随默认且不传未知 flag；`detect_native_default_model` 返回纯模型名无域名混入 |
| 3 | 后端 `phase_tag` 智能路由与协议透出 | 工作区存在不同阶段在线终端，触发任务提交/打回/变更通知/挑刺/检查修复或执行 `arbiter-ctl peers` / `spec status` | 8 处后端流转与双屏配对优先按 `phase_tag` 与槽位匹配对应阶段会话（不再盲抓首个终端）；`peers` 与 `spec status` 完整透出 `display_title`、`provider_name`、`model`、`phase_tag`；挑刺指令附带最近规划会话标识 |
| 4 | 会话列表 `@agent` 展示与 Worktree 标题精简 | Worktree 与普通目录工作区均存在活跃 AI 会话 | Worktree 自动会话标题去掉重复变更名后缀，普通目录/虚拟空间保留变更短标题；左侧活跃行右侧弱化展示 `@agent_name`（仅悬停/菜单打开让位 `...`），Tooltip 首行完整展示 `标题 (@agent_name · Provider · 模型)` |
| 5 | 交接消息、回执与时间线双向对齐 | 两个在线终端互发消息或执行 `arbiter-ctl send` 后查看终端右侧抽屉「协同时间线」 | 注入消息头、IPC 唤醒/入队回执及时间线均展示可读标题、Provider/模型与 `@agent`；时间线持久化 `from_label`/`to_label` 快照，终端退出后历史不变裸 ID，且在线时间线支持点击直接聚焦对应终端 |
| 6 | 活跃派发态唯一收口与 3 处滞留 Bug 修复 | 触发 `critic`、`apply`（含仅剩 `[人工验收]` 任务）或 `proposal_finalize` 派发态 | 顶栏 2 漂浮胶囊与「② 方案」左侧 2 大框不再渲染，仅在 4 步流程条对应节点（点击跳终端 + `×` 关闭）与跨 Tab 6px 状态点展示；未经过 `Busy` 且未过冷却期时不因初始 `Idle` 误清；目标终端经历 `Busy` 回 `Idle`（`apply` 排除 `[人工验收]`）或工件完成后自动清除 |
| 7 | 冗余黄色警告与重复操作按钮清理 | 存在活跃并行开发并打开「② 方案」「③ 任务」、终端抽屉或点击「全量重新生成」 | 常驻黄色并行开发警告不再出现在看板与抽屉中，仅在「全量重新生成」二次确认弹窗按需高亮提示；「② 方案」右侧挑刺按钮、「③ 任务」筛选栏并行开发按钮已移除，抽屉派发条对齐可读标题与点击跳转/`×` 结束 |

10. **流程条完成闭环、测试缺陷归因分流与会话排序稳定达标（v8 新增）**：

| # | 场景 | 前置条件 | 预期结果 |
| --- | --- | --- | --- |
| 1 | 挑刺结论上报 | 已派发方案挑刺，挑刺 Agent 执行 `arbiter-ctl spec critic pass` 或 `block` | `pass` 后「② 方案」第 3 步显示完成与「已通过」；`block` 显示「挑刺阻塞」且不算完成；节点内联「标记通过」可人工兜底 |
| 2 | 校验结果持久化 | 已运行规范校验（UI 或 AI 侧 `arbiter-ctl spec validate`）后重启 Arbiter | 校验副徽标状态保留；方案文档变化后显示「已过期」 |
| 3 | 「已跳过」真实化 | 已有任务开始执行，且分别处于：已派发挑刺未上报结论 / 从未挑刺 / 显式选择跳过挑刺 | 分别显示「已挑刺·待确认」/「未审查」/「已跳过」，仅显式跳过时出现「已跳过」 |
| 4 | ③ 任务流程条判定 | 仅剩 `[人工验收]` 任务进行中，其余任务完成且自检通过 | 「并发实施」与「自检与独立审查」显示完成，人工验收以「验收中 N」展示；全部完成且无待交付仓或已归档时，第 4 步显示完成 |
| 5 | Bug 提报与归因确认 | 在「③ 任务」点击「提 Bug」填写信息并粘贴截图，或执行 `arbiter-ctl spec bug add` | 生成 `bugs/BUG-N.md`，附件落盘独立 `bug-<ts>/` 目录；AI 通过 `triage` 上报归因，用户确认前处于「待归因」且无法派发修复 |
| 6 | 四类分流 | 用户分别确认为实现缺陷 / 方案缺陷（多个）/ 需求缺陷 / 非缺陷 | 实现缺陷直接生成 `[Bug]` 修复任务；多个方案缺陷合并为一次增量修订 `design.md` / `specs/` / `tasks.md` 后生成修复任务，且挑刺确认失效；需求缺陷进入两段式需求变更；非缺陷填写原因关闭 |
| 7 | 修复中 escalate | 修复 Agent 发现需要偏离现有方案 | Agent 执行 `arbiter-ctl spec bug escalate`，Bug 升级为方案缺陷并回到「② 方案」，代码未被绕过方案修改 |
| 8 | 验证与回归沉淀 | 修复任务进入审查 | 提报人「验证通过」后任务完成，并向 `test-plan.md` 追加回归用例；「验证不通过」附原因打回，审查轮次 +1 |
| 9 | Bug 计数与归档软提示 | 存在待归因 / 修复中 / 待验证 Bug，打开流程条、交付弹窗与归档收尾 | 「③ 任务」与交付弹窗展示对应计数，「② 方案」展示「待修订（Bug N）」；归档收尾软提示未关闭 Bug，但允许继续 |
| 10 | 会话排序稳定 | 依次新建 3 个会话后重启 Arbiter，再退出并重新启动其中一个会话 | 新建时最新会话在最上方；重启后顺序不变；重新启动的会话保持原位置；存量会话按终端序号兜底排序 |

11. **自动化校验与单测基线**：workspace 编译零错误、多语言安装/Java runtimes/Python venv/命令解析/OpenSpec 指令与版本解析单元测试全部通过、`arbiter --self-check` 与 OpenSpec 严格校验通过。

---

## 变更记录

| 版本 | 日期 | 变更说明 |
| --- | --- | --- |
| v1 | 2026-12-05 | 多语言异步 LSP 重构、按需轻索引与 IDE 级代码导航三件套 |
| v2 | 2026-12-05 | 独立 LSP 服务管理中心与全语言一键安装/升级/安全卸载闭环 |
| v3 | 2026-12-05 | Java 双层 JDK 解耦与配置式 `java.configuration.runtimes`、Python `.venv` 三方库自动探测、终端底部栏移除及看板去角色化会话选择 |
| v4 | 2026-12-05 | 发起需求变更弹窗富文本化对齐与图片/文件粘贴补强、精简会话下拉文案、两段式拍板延续探索会话、「② 方案」去重、看板 3 主 Tab 统一 4 步流程条 + 横切阶段交付与独立归档收尾、去私有版本头与文档/执行闭环规范化 |
| v5 | 2026-12-05 | 技术方案阶段 Worktree 仓库范围诊断与动态增减闭环（未挂载候选仓透传、默认开启自动补充与手动确认模式、多选仓建议卡片、方案前本地静态预检及异步联动安全守卫） |
| v7 | 2026-12-05 | 白盒阶段协同策略（3 槽位双层配置、CLI 模型透传与探测、后端 `phase_tag` 智能路由）、会话列表与交接/时间线双向可读对齐、看板状态瘦身（唯一收口至 4 步流程条、清理常驻警告与重复按钮）及修复 `critic`/`apply`/`proposal_finalize` 滞留 Bug |
| v8 | 2026-12-05 | 流程条完成闭环（挑刺结论上报、校验持久化、「已跳过」真实化、③ 任务完成判定修正）、测试缺陷 Bug 归因分流回流（AI 归因 + 人工确认、四类分流、escalate、验证与回归沉淀）及会话列表排序稳定 |
