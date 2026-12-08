## MODIFIED Requirements

### Requirement: 独立 LSP 语言服务管理中心与 Agent 管理完全解耦
系统 MUST 将「LSP 语言服务管理中心」（`show_lsp_settings`）与「Agent 与 CLI 工具管理」（`show_cli_settings`）拆分为两个互斥的顶级模态框，彻底移除 Agent 弹窗内的多语言 LSP 卡片；顶部标题栏 **Agent** 旁 MUST 新增独立 **LSP** 按钮（显示 `LSP` / `LSP (N)` 与 `Error` 告警态），应用菜单栏与代码视图工具栏均直达该独立弹窗。LSP 安装/升级/卸载后台任务通道、日志与失败命令行 MUST 与 Agent CLI 完全隔离，且重构为按 `LspTaskKey`（`Lang(LspLangId)` 与 `JavaJdk21`）分桶的并发状态表（`lsp_tasks_busy`、`lsp_task_logs`、`lsp_last_failed_cmds`），另设独立 `lsp_env_probing: bool` 承载本机 Shell 环境重探：同一 `LspTaskKey` 任务执行中 MUST 防重入拦截，不同 `LspTaskKey` 之间（含 Java `jdtls` 与 `JDK 21` 之间）MUST 完全并行互不阻塞；后台任务严禁整份克隆写盘覆写 `MultiLspConfig` 或 `JavaLspConfig`，且 Shell 命令成功后、执行定向探测前 MUST 从磁盘重新加载最新 `JavaLspConfig` 与 `MultiLspConfig` 并叠加本任务局部变更后再探测（防启动旧快照误判写脏 `lsp_probe_statuses`），回传单目标局部变更至主线程基于最新配置增量合并后落盘并热更新 `LspManager`。`execute_lsp_plan_task(Java)` 主线程落盘前 MUST 复核 `!is_lsp_task_busy(JavaJdk21)` 且 `selected_java_home` 磁盘仍不存在才允许清空；`install_jdk21` 不改变 `jdtls` 版本，MUST NOT 写入 `lsp_version_status.json` 或覆写 `lsp_version_statuses[Java]`，且须校验 `started_java_epoch` 防覆写较新 `jdtls` 探测；`select_jdtls_bin_override` 与 `select_java_home_override` MUST 按对应 `LspTaskKey` 执行入口忙态守卫，并使用基于 `java_lsp_check_seq` 单调代际号的强制刷新替代强行重置 `java_lsp_checking`。

#### Scenario: 顶部标题栏独立 LSP 入口状态指示与弹窗互斥
- **WHEN** 工作区存在 2 个活跃 LSP 实例（其中 1 个处于 `Error` 状态），用户先打开「Agent 与 CLI 工具管理」弹窗后点击标题栏 **LSP** 按钮
- **THEN** 标题栏按钮展示活跃计数并高亮异常告警态，点击后自动关闭 Agent 弹窗并打开独立「LSP 语言服务管理中心」弹窗，且 Agent 弹窗中不再渲染多语言 LSP 卡片

#### Scenario: 应用菜单栏与代码视图工具栏直达独立管理中心
- **WHEN** 用户在应用菜单点击「LSP 语言服务管理...」或在代码视图工具栏 LSP 阶段徽章下拉菜单点击「多语言 LSP 设置」
- **THEN** 均直接打开独立「LSP 语言服务管理中心」顶级弹窗，且按 `Esc` 优先关闭当前前景二次确认条或管理弹窗，不误关底层内联 Peek 面板

#### Scenario: LSP 任务与 Agent CLI 任务通道隔离且防并发写竞争
- **WHEN** 用户先点击升级 TypeScript（`Lang(TypeScript)`），紧接着在未完成时再次点击 TypeScript 按钮，同时并发点击安装 Go（`Lang(Go)`）、安装 Java `jdtls`（`Lang(Java)`）与安装 `JDK 21`（`JavaJdk21`），并在后台执行期间修改 Rust 配置点击「保存配置」（或 `JDK 21` 替换 `temurin-21` 期间 `Lang(Java)` 先后完成，及 `install_jdk21` 先落盘 `selected_java_home` 后 `install_jdtls` 完成）
- **THEN** 第二次 TypeScript 操作被同目标防重入提示拦截；Go、Java `jdtls` 与 `JDK 21` 均立即并发启动且与 Agent CLI 通道隔离；后台任务在 Shell 成功后重读磁盘最新配置叠加局部变更再探测（不发生旧 JDK 快照误探），`install_jdk21` 不写脏 `lsp_version_status.json` 且在 `JavaJdk21` 忙碌或路径存在时不误清 `selected_java_home`，回传局部变更至主线程增量合并落盘并热更新 `LspManager`，Rust 手动配置与各语言探测结果均完整保留不发生 Lost Update

### Requirement: 受管隔离目录规范与统一探测启动优先级
系统 MUST 在保留 Java `~/.arbiter/tools/jdtls` 与 `~/.arbiter/tools/jdk/temurin-21` 的基础上，为其余语言建立标准隔离根目录 `~/.arbiter/tools/lsp/`（含 `go/bin`、`python/bin`、`rust/bin`、`clangd/bin`），并将 Node 系（TypeScript `@vtsls/language-server`、Vue `@vue/language-server`、PHP `intelephense` 与 npm 路径 Python `basedpyright`）受管隔离目录拆分为 `~/.arbiter/tools/lsp/node/<lang>`（`node/typescript`、`node/vue`、`node/php`、`node/python`），彻底消除共享目录导致的 `npm install/uninstall` 并发写竞争，严禁修改用户全局 Shell 配置文件或污染全局包环境；`lsp_managed_bin_dirs`、`read_npm_package_version_for_bin`（新隔离目录与存量共享目录两条分支 MUST 各自保留 `is_path_under(..., &...node_modules)` 守卫，防止系统外部二进制误读托管目录 `package.json` 版本）、`resolve_launch_spec` 与 `probe_all_lsp_languages` MUST 严格按「用户自定义路径/命令覆写 > Arbiter 新隔离托管目录（`node/<lang>` 等） > 存量旧共享目录（`~/.arbiter/tools/lsp/node`） > 系统 PATH / Homebrew / Rustup / Xcode CLT」顺序解析并向后兼容存量共享目录（不强制用户重装），精确标记 `LspInstallSource`（`ArbiterManaged` / `Homebrew` / `Rustup` / `SystemExternal` / `NotInstalled`）与 `can_uninstall` 状态；卸载 Node 系托管包时 MUST 先判 `node/<lang>` 再判 `node/node_modules`（`plan_python` 在 `resolved_command` 为空时按 `new_node_bin -> legacy_node_bin -> py_dir` 兜底），命中新隔离目录 MUST 直接安全清理该语言隔离目录（且若同时存在从旧共享 `node/` 升级遗留的 `legacy_node_bin`，MUST 协同串接 `npm --prefix .../node uninstall <pkg>` 或在缺 `npm` 时明确提示残留二次卸载，严防“卸载成功却降级复活”），命中存量旧共享目录 MUST 保留 `npm --prefix ... uninstall <pkg>` 避免误删同目录其他语言。

#### Scenario: 按自定义覆写、Arbiter 托管目录、系统环境的严格优先级解析
- **WHEN** 本机同时存在系统 `/usr/local/bin/gopls` 与 Arbiter 托管 `~/.arbiter/tools/lsp/go/bin/gopls`（或同时存在 `~/.arbiter/tools/lsp/node/typescript/node_modules/.bin/vtsls` 与存量 `~/.arbiter/tools/lsp/node/node_modules/.bin/vtsls`），且用户未配置自定义覆写或随后配置了自定义路径
- **THEN** 未配置自定义覆写时优先解析新隔离托管二进制并标记来源为 `Arbiter 托管`；配置自定义命令后优先使用自定义项；点击「恢复自动探测」后切回托管优先顺序

#### Scenario: 多 Node 语言并发安装至独立隔离目录互不干扰
- **WHEN** 用户同时并发触发 TypeScript（`@vtsls/language-server`）与 Vue（`@vue/language-server`）受管安装
- **THEN** 两者分别安装至 `~/.arbiter/tools/lsp/node/typescript` 与 `~/.arbiter/tools/lsp/node/vue`，`node_modules` 与包元数据互不竞争且双双成功

#### Scenario: 存量旧共享 Node 目录向后兼容探测、外部版本守卫与升级后安全卸载
- **WHEN** 用户工作区升级前已通过旧版本在 `~/.arbiter/tools/lsp/node` 安装了 `vtsls` 与 `intelephense`（或随后升级了 `vtsls` 至 `node/typescript` 导致新旧目录并存），且本机另存在系统外部 `/usr/local/bin/vtsls`
- **THEN** 两个语言均无需重装即可准确读取各自版本并标记 `Arbiter 托管`，系统外部二进制不会误读托管目录 `package.json` 版本；单独卸载旧共享目录中 `intelephense` 时走 `npm --prefix .../node uninstall` 不误删同目录包；卸载已升级至 `node/typescript` 的 `vtsls` 时同时清理旧共享目录残留（或在缺 `npm` 时提示二次卸载），绝不因卸载后回落命中旧目录而“降级复活”

#### Scenario: 准确标记全部 8 语言安装来源与可卸载性
- **WHEN** 用户打开独立 LSP 管理中心或点击「一键重探全部语言」
- **THEN** 全部 8 个语言条目均准确展示各自来源分类（`Arbiter 托管` / `Homebrew` / `Rustup` / `系统外部已有` / `未安装`）、版本/路径及 `can_uninstall` 操作可用性

### Requirement: 全语言远端版本检测、本地缓存与按需升级显隐准则
系统 MUST 提供全 8 语言远端最新版本探测与 6 小时 TTL 磁盘缓存（`~/.arbiter/cache/lsp_version_status.json`），打开管理中心先展示缓存并异步刷新（存在忙碌任务时 `open_lsp_settings` MUST NOT 整表覆写 `lsp_version_statuses`），顶栏提供「检查更新」与「一键升级 (K)」（仅升级有新版且当前 `Lang(l)` 未忙碌的受管语言，不因 `JavaJdk21` 忙碌误阻滞 `jdtls` 升级）。系统 MUST 使用进程内互斥合并加唯一临时文件后缀（PID + 原子递增序列号）安全写回 `lsp_version_status.json`，防止并发任务落盘撞名或互相覆盖；`check_lsp_updates_async` MUST 废弃全空/全满前提假设，按 `LspLangId::all()` 过滤 `!skip_langs` 逐语言构造 `effective_probes`（`force_remote` 时全部重探，非 `force_remote` 时复用已有项并对缺失非忙碌语言补调 `probe_single_lsp_language`，全忙则跳过）且仅将该非忙碌子集传给 `probe_and_check_lsp_updates`；与 `refresh_multi_lsp_probes`、`refresh_lsp_shell_environment` 一并在发起前与主线程增量合并时双重按 `busy_lsp_langs()`（`Lang(l)` 跳过 `l`，`JavaJdk21` 同步跳过 `Java`）过滤并校验 `lsp_lang_result_epoch` 防止长耗时全量检查倒灌覆盖单任务新结果（发现已推进时以内存较新态回写修复磁盘缓存），同时 `install_jdk21` 不触发 `lsp_version_status.json` 写盘，彻底防止目录替换瞬间将忙碌语言 `NotInstalled` 写脏缓存或部分探测态下静默漏检非忙碌语言；点击「一键升级 (K)」MUST 自动过滤当前已在忙碌的语言并为其余可升级语言独立并发派发，单语言失败仅记录该语言独立日志与「在终端运行」兜底，不中断其他语言升级；系统不额外引入全局 Homebrew 互斥锁，极低概率触发 Homebrew 锁报错时直接走单语言独立错误日志与「在终端运行」兜底。系统 MUST 按各语言源规则精确比对并严格按以下显隐准则渲染：确认有新版显示主按钮「升级」（外部来源标「安装托管版」），已是最新隐藏主按钮，离线/`Rustup`/非 `jdtls` 后端不误报最新或提供自动升级；强制重装仅收纳于高级配置。

#### Scenario: 打开管理中心优先展示 6h 本地缓存并异步刷新远端版本
- **WHEN** 用户打开独立「LSP 语言服务管理中心」弹窗
- **THEN** 立即加载展示 `~/.arbiter/cache/lsp_version_status.json` 中的缓存结果并在后台异步执行未过期跳过或强制刷新，不阻塞窗口首次渲染

#### Scenario: 确认已是最新时隐藏主升级按钮并展示弱化标签
- **WHEN** 某语言（如 Go `gopls` 或 Java `jdtls`）本地版本与远端最新版本比对一致且 `!update_available`
- **THEN** 该语言详情与导航列表展示弱化 `已是最新` 状态标签并隐藏主「升级」按钮；若需强制覆盖重装，仅可通过折叠「高级配置」或次级菜单触发

#### Scenario: 离线或查询失败时仅展示本地版本不误报最新也不展示主升级按钮
- **WHEN** 网络不可达、远端 API 限流失败或当前语言配置了自定义命令覆写导致 `latest_version == None`
- **THEN** 界面仅展示本地已探测版本与「检查更新」入口，绝不误报「已是最新」，也不常驻展示主「升级」按钮

#### Scenario: 外部系统来源与 Rustup 来源及非 jdtls 后端版本操作语义边界
- **WHEN** 存在外部系统 `/usr/bin/clangd` 且远端有新版、`rust-analyzer` 为 `Rustup` 来源（含日期型 `--version` 与 GitHub `tag_name`），或 Java 已切换为 `intellij_server`/`java_analyzer`/`custom` 后端
- **THEN** 外部系统有新版时主按钮明确标为「安装托管版 vX.Y.Z」不改动系统路径；`Rustup` 来源提示由 `rustup update` 维护且不展示主「升级」按钮；`rust-analyzer` 能够正确提取日期进行比对；Java 切换非 `jdtls` 后端时不再提示 `jdtls` 升级

#### Scenario: 顶栏检查更新与一键升级可更新托管语言
- **WHEN** 语言 A 正在安装或升级忙碌期间（且 `lsp_probe_statuses` 处于全满或仅含部分语言的部分探测状态），用户在顶栏点击「检查更新」（及非强制检查或重开管理中心弹窗）随后点击「一键升级 (K)」（假设除 A 外还有 B、C 两个可升级受管语言，且 B 升级成功、C 因网络或 Homebrew 锁失败，或某语言 D 在全量检查进行期间完成单任务升级）
- **THEN** 「检查更新」不被 A 阻塞，无论全量还是部分探测状态下均仅对非忙碌缺失语言补探并构造非忙碌 `effective_probes`（绝不探测或将 A 的临时空状态写脏 `lsp_version_status.json`，也不漏检其余非忙碌语言），重开弹窗亦不覆写内存状态，D 的单任务新结果不被旧全量检查倒灌覆盖；「一键升级 (K)」自动排除 A 并发派发 B 与 C；B 正常完成热刷新生效，C 仅记录自身失败日志与「在终端运行」兜底且不中断 B；`lsp_version_status.json` 经进程锁与唯一临时文件原子合并保留全部语言状态

### Requirement: 独立 LSP 管理中心 3 分段视图与 Master-Detail 双栏重构
独立 LSP 管理中心弹窗默认尺寸 MUST 调整为 `900×640`（可调尺寸），采用顶部紧凑 Header + 3 分段视图（`语言服务 (8)` | `运行与诊断 (N)` | `调度设置`）。弹窗 MUST 解除全局 `busy` 对顶栏「检查更新」、右侧「保存配置」、调度页「一键重探本机 Shell 环境」（仅受 `lsp_env_probing || java_lsp_checking` 阻塞）及非忙碌语言操作按钮的阻塞；Hero 卡片（「安装 / 一键安装 jdtls / 升级 / 卸载」）与高级配置（「恢复自动探测 / 强制覆盖重装」）按钮 MUST 统一绑定精确任务键 `LspTaskKey::Lang(lang)`（确保 `JavaJdk21` 忙碌期间绝不禁用 `jdtls` 操作按钮），`is_lsp_lang_busy(lang)` 仅用于左栏微标与右栏聚合状态展示；Java 专项区块 `java-jdtls-pick`/`java-jdtls-auto`/`java-jdtls-chip` 与 `java-jdk21-install`/`java-jdk-pick`/`java-jdk-auto`/`java-jdk-chip` MUST 按各自精确任务键（`Lang(Java)` 与 `JavaJdk21`）独立禁用（对应 `select_*_override` 同步执行入口忙态守卫并以 `java_lsp_check_seq` 代际刷新替代强清 `java_lsp_checking`），且 `java_lsp_status` 在双任务回调及环境重探写回时 MUST 经 `merge_java_lsp_status` 按 `!busy(Lang(Java))` 与 `!busy(JavaJdk21)` 双向字段级增量合并防半成品互盖；「语言服务」左栏 ~`220px` 导航 MUST 展示各自独立忙碌/成功/失败状态微标（Java 日志微标 MUST 聚合 `Lang(Java)` 与 `JavaJdk21` 且失败优先于成功）；右栏详情仅展示当前选中语言对应任务键（选中 Java 时同时检查 `Lang(Java)` 与 `JavaJdk21`）的进行中进度条、结果日志、「在终端运行」兜底及单目标关闭操作，且进度条、日志条、操作按钮及顶部并发汇总胶囊 MUST 按 `LspTaskKey::id_slug()` 参数化 GPUI ElementId 以消除 Java 双任务并存时的 ID 冲突，Java 按后端条件渲染；弹窗顶部在 `lsp_env_probing` 为真时 MUST 展示独立环境重探提示条，当同时存在大于 1 个并发任务时 MUST 展示一行紧凑并发汇总条且点击任意语言条目可切换至对应语言详情；「运行与诊断」合并活跃池与按实例切换的 200 行 stderr 日志（异常带红点）；「调度设置」收口全局参数、托管根目录与一键重探 Shell，展开态统一收口至 `ArbiterApp`。

#### Scenario: 语言服务主从双栏视图一屏全览 8 语言状态与精简详情区
- **WHEN** 用户同时并发升级 Go 与 TypeScript（其中 Go 进行中、Vue 已成功、PHP 曾失败），或 Java 同时存在 `Lang(Java)`（成功）与 `JavaJdk21`（失败）双任务日志且当前选中 Java，或正在执行本机 Shell 环境重探且存在 > 1 个并发任务
- **THEN** 左侧约 220px 列表同时展示 Go/TypeScript 忙碌、Vue 成功、PHP 失败独立微标，Java 日志微标遵循失败优先于成功显红标；顶栏「检查更新」与右侧「保存配置」及非忙碌语言操作均保持可用；右侧详情区仅展示当前选中语言自身进度条与日志（选中 Java 时双条/双按钮均以 `LspTaskKey::id_slug()` 参数化 ID 独立渲染与关闭互不冲突）；弹窗顶部在 `lsp_env_probing` 时展示独立重探提示条，并在 > 1 个并发任务时显示一行紧凑并发汇总条（含各忙碌胶囊），点击胶囊直接切换至对应语言详情面板

#### Scenario: Java 详情区按所选后端条件渲染且项目运行时 JDK 池可折叠限高
- **WHEN** 用户在「语言服务 (8)」选中 Java 并分别切换后端为 `jdtls` 与 `intellij_server`，或在 `jdtls` 下正在安装 `JDK 21`（`JavaJdk21` 忙碌）与安装 `jdtls`（`Lang(Java)` 忙碌）以任意顺序并发完成
- **THEN** 选中 `jdtls` 时展示 jdtls 路径、服务运行 JDK（≥21）、可折叠限高的项目运行时 JDK 池与 Lombok/共享索引开关；切换为非 `jdtls` 后端时隐藏上述 `jdtls` 专项表单，直达自定义命令与参数配置；`JDK 21` 安装期间仅禁用 `java-jdk21-install`/`java-jdk-pick`/`java-jdk-auto`/`java-jdk-chip`（及入口 `select_java_home_override`），Hero 卡片的「一键安装 jdtls / 升级 / 卸载」、高级配置按钮与 `java-jdtls-pick`/`java-jdtls-auto`/`java-jdtls-chip` 均保持可用；双任务无论谁先完成均通过 `merge_java_lsp_status` 双向增量合并保留各自的最新有效状态，不互相覆盖为半成品

#### Scenario: 运行与诊断视图按活跃实例切换查看 stderr 日志与异常红点指示
- **WHEN** 存在多个活跃或异常 LSP 会话实例，用户点击带有异常红点的「运行与诊断 (N)」分段并切换不同实例
- **THEN** 实例清单展示各自实时阶段与一键重启/停止操作，点击不同实例可切换查看各自最近 200 行 stderr 诊断日志并支持一键复制，弹窗状态统一维护于 `ArbiterApp`

#### Scenario: 调度设置独立收口全局低频参数与一键重探本机 Shell 环境
- **WHEN** 用户切换至「调度设置」分段并修改全局调度参数，或在某语言正在安装期间点击「一键重探本机 Shell 环境」
- **THEN** 页面集中展示并发上限（1–8）、空闲淘汰、轻索引自动释放、托管根目录与重探按钮；重探任务运行在独立 `lsp_env_probing` 通道不受语言安装任务阻塞，完成后同步刷新 `env_probe.json`、注入 `arbiter-index` 搜索路径并更新全部非忙碌语言的探测状态（跳过忙碌语言防止误判）
