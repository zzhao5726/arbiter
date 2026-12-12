## Purpose

定义 Paseo 极简顶栏与侧边栏 1+4 底部图标栏及 `42px` 折叠 Mini Icon Rail、主画布全量 9 项统一「设置中心」、内置 Provider 扩充与 `grok` Worktree 兼容修复、以及「会话管理」与结构化「用量」视图的技术契约，同时严格保持左侧边栏既有 Spec 红线。

## ADDED Requirements

### Requirement: Paseo 极简顶栏与 1+4 侧栏底栏及折叠 Mini Icon Rail
顶栏右侧 MUST 移除常驻的 `用量`、`Agent`、`LSP`、主题切换按钮及重复折叠按钮，侧栏折叠态顶栏左侧 MUST 移除孤立的设置齿轮按钮；左侧边栏展开态底部 MUST 渲染单行等宽纯图标横向并排栏（适配 `180px` 最小宽度不换行截断，配 Tooltip、选中高亮与角标）：最左单独固定「设置 (⚙)」（不可取消，含应用更新蓝点），右侧横向并排最多 4 项可配置快捷图标（可选池 `资源库`/`用量`/`Agent 配置`/`LSP 配置`/`会话管理`，默认 `[资源库, 用量, Agent, LSP]`；`LSP` 未固定时 LSP Error 红点自动回退挂在固定「设置」图标上）；侧栏折叠态 MUST 呈现约 `42px` 宽 Mini Icon Rail（顶部展开按钮 + 底部竖排固定设置与已固定快捷图标）；侧栏 MUST 完整保留活跃会话常驻 `@agent_name`、Tooltip 首行格式与 `created_at_unix` 倒序红线。

#### Scenario: 1+4 横向底栏、LSP 角标回退与 42px 折叠 Mini Rail
- **WHEN** 用户处于默认侧栏布局并按 `⌘\` 折叠侧栏（检查顶栏无孤立齿轮），随后在「设置 → 通用与外观」取消固定 `LSP 配置` 再触发活跃 LSP Error
- **THEN** 展开态底栏最左固定「设置 (⚙)」与右侧 4 项纯图标单行等宽排列；折叠态展示约 `42px` Mini Icon Rail（顶展开 + 底竖排设置与已固定图标）；`LSP` 取消固定后 LSP Error 红点自动回退挂在固定「设置」图标上

#### Scenario: 侧栏视觉精简下保留既有活跃行标识与排序红线
- **WHEN** 存在多个不同 `created_at_unix` 的活跃与历史会话，用户非悬停查看活跃行并将指针悬停其上
- **THEN** 列表严格按 `created_at_unix` 倒序稳定排列，活跃行非悬停右侧常驻弱化等宽 `@agent_name`，悬停时展示 `标题 (@agent_name · Provider · 模型)` Tooltip 首行

### Requirement: 主画布全量 9 项统一设置中心与直达路由及缓存释放
系统 MUST 通过 `ArbiterApp.active_global_view: Option<GlobalCanvasView>` 在主内容区全画布承载统一「设置中心」（左侧全量 9 项分组：`通用与外观`、`终端与快捷键`、`资源库`、`用量`、`会话管理`、`Agent 与协同`、`LSP 语言服务`、`同步与备份`、`关于与更新`，与侧栏快捷图标共享同一渲染组件；「供应商与网关」迁出设置中心并入「资源库」第 6 页签；「通用与外观」提供 1+4 快捷栏勾选排序与恢复默认，仅保留应用内弹窗与提示音开关并移除不可跳转的系统通知开关；「Agent 与协同」提供内置/自定义 Provider 免审批启动 `auto_approve` 总开关及 `auto_approve_args` 配置查看/编辑入口［占位示例不含旧默认 `workspace-write`］，并将阶段会话复用策略文案明确表达为「按子阶段复用（`<slot>:<sub_stage>`）」）；切换全局视图时 MUST 保留当前工作区 `MainTab` 记忆，离开全画布全局视图时 MUST 主动释放重型视图快照缓存；`⌘,` / `Ctrl+,` MUST 直达 `SettingsSection::General`，macOS 菜单栏保留 `CLI / Agent 设置...`、`LSP 语言服务管理...`、`会话管理...` 等直达项。

#### Scenario: 按快捷键与菜单直达设置中心、全量 9 项切换、免审批配置与无损释放切回
- **WHEN** 用户在看板「开发」Tab 下按下 `⌘,` 打开设置中心，在左侧导航切换浏览「通用与外观」「资源库」「会话管理」与「Agent 与协同」（检视 `auto_approve` 开关与按子阶段复用选项文案），再点击顶栏「看板」或侧栏当前工作区
- **THEN** 按 `⌘,` 直接打开「设置中心 → 通用与外观」；左侧主列表完整呈现 9 项分组（不含「供应商与网关」）；「Agent 与协同」清晰呈现免审批启动开关与按子阶段复用说明；切回工作区后完整恢复看板「开发」Tab 状态并释放全局视图缓存快照

### Requirement: 内置 Provider 精简、官方品牌图标、跨平台官网装卸脚本与存量迁移
`arbiter-plugin` MUST 保留 15 款核心内置 Agent（`agy`/`claude`/`codex`/`cursor-agent`/`grok`/`opencode`/`copilot`/`kimi`/`qwen`/`cline`/`pi`/`codebuddy`/`qodercli`/`mimo`/`hermes`，不含内部 `shell`）并全仓彻底清理 11 款退役内置 Agent（`aider`/`auggie`/`kiro`/`goose`/`crush`/`droid`/`gemini`/`iflow`/`vibe`/`openhands`/`amp`；明确不接入 DeepSeek Harness `dsh`），启动加载时 MUST 按每款 ID 枚举的历史默认文档表集合（`retired_builtin_default_tables(id)`）对原始解析 `toml::Table` 执行 100% 递归全表精确匹配（覆盖经旧版 `save_provider_toml` 自动重写后的文件，且不含 `install_cmd_win` 或任何未知键），仅完整匹配者静默删除，凡含 `install_cmd_win`、任意顶层或嵌套未知键或用户修改者 MUST 逐字节原样保留；全部 15 款保留 Agent MUST 展示与官网一致的官方单色品牌 SVG 零撞车（`agy` 归一化视口，`opencode`/`cline`/`codebuddy`/`pi`/`qodercli` 替换为官方单色 SVG，补齐 `mimo`「MiMo」与 `hermes`「Hermes」）；全部 15 款 macOS/Linux/Windows 官方安装/升级/卸载脚本及版本探测来源 MUST 校准对齐，新增可选 `install_cmd_win` 并由 `resolve_effective_install_cmd` 按 3 分支规则透明解析（Windows 下 `install_cmd_win == Some("")` 直接返回 `None`，任何非空 `install_cmd_win`［即便恰与当前内置 Windows 默认值相同］均直接返回该值并优先于 `install_cmd`，仅 `install_cmd_win` 缺键时回退非空 `install_cmd`；`ensure_and_load_providers` 以 `!table.contains_key` 判定缺键严禁覆写显式 `""` 或自定义 `install_cmd` 且禁止对已自定义 `install_cmd` 回填 `install_cmd_win`；CLI 编辑弹窗维持原有 3 个输入框并记录初始值，未修改安装框保存时原样保留两平台字段，仅修改时写入当前平台字段——清空写入 `Some("")` 且始终保留另一平台字段；后台安装与终端安装/按钮状态统一调用该函数），豁免 `hermes`/`mimo`/`opencode` 自管理卸载子命令不被单文件删除劫持，启动时对无 `#` 注释无未知键的存量装卸配置静默迁移旧默认模板（保留用户自定义，含注释/未知键仅内存生效严禁有损写盘），并在 `env_probe.rs` 清理 `.amp/bin`、保留 `.opencode/bin`、补齐 `.mimocode/bin`/`.kimi-code/bin` 及 Windows 工具链探测目录；`CliProvider` 扩展 `side_chat_command`、`side_chat_min_version`、`auto_approve`（默认 `true`）与 `auto_approve_args`（全新安装 `codex` 默认为 `["-a", "never", "-s", "danger-full-access"]`）；对缺少可信来源或用户明确授权的存量 `codex.toml`（含旧版 UI 同值同表保存的 `workspace-write`、存量开启但缺 `auto_approve_args` 键、关闭态 `auto_approve = false` 与手工自定义），`ensure_and_load_providers` MUST 保留旧有效权限（其中缺 `auto_approve_args` 键时仅在内存取旧有效值 `["-a", "never", "-s", "workspace-write"]` 且不置 `dirty`，严禁按新版默认静默提权），且加载后最终写盘入口（`save_provider_toml` 前）严格执行三分支判定：`codex_preserve_disk_bytes`（关闭态、来源未确认［含旧版 UI 同值同表保存及缺 `auto_approve` / `auto_approve_args` 键］或含 `#` 注释/未知键的 `codex.toml`）最高优先级零写盘（逐字节保留磁盘原文件）；含 `#` 注释/未知键的非受保护配置触发强制故障兼容修复（`mandatory_patches`，如 `grok.toml` 清理遗留 `--add-dir`）时，**禁止调用 `save_provider_toml` 整表重序列化**，MUST 通过 `toml_edit` 原地外科修补仅持久化该故障修复键（完整保留 `#` 注释、未知键与其余字段，且严禁将仅内存生效的 `install_cmd_win` 等 `soft_dirty` 软性字段写入磁盘）；无 `#` 注释无未知键文件走 `save_provider_toml`（仅 `soft_dirty` 且含注释/未知键仅内存生效）；存量用户经 UI 或编辑 `codex.toml` 显式授权保存的配置在 `reload_providers()` 与重启后持续生效，同时回填 15 款顶层 `approval_patterns`（存量空值静默回填且保留用户自定义）与 Claude 最新 Hook 模板；同时移除内置与存量 `grok.toml` 的 `--add-dir` 参数并经 `--self-check` 断言。

#### Scenario: 内置精简、官方图标、跨平台官网装卸脚本、grok 修复与老配置静默迁移
- **WHEN** 存在未改动旧退役内置配置（含经旧版自动回填重序列化的 `gemini.toml`/`kiro.toml`/`droid.toml`）及含 `install_cmd_win`、嵌套未知键或用户改动的退役配置、存量 Windows 自定义 `install_cmd`（分别测试 Windows 仅修改名称保存、改为其他自定义命令保存、**改为恰与当前内置 Windows 默认 `install_cmd_win` 相同的值并保存**、显式清空保存后重载/重启）与命中旧默认模板的 15 款存量配置（含误置于子表或空值 `approval_patterns`、含 `--add-dir` 的 `grok.toml`（含「带 `#` 注释与未知键、同时带 `--add-dir` 且缺 `install_cmd_win`」两类迁移同时触发组合对照）与旧 Hook `claude.toml`），随后打开设置查看 15 款图标与 3 输入框弹窗，分别通过后台安装与终端安装执行，并在 Worktree 启动 `grok` 或运行 `--self-check`
- **THEN** 原始及经旧版自动回填重写的退役默认 TOML 均被静默删除，含 `install_cmd_win`、任意顶层/嵌套未知键或用户自定义的文件逐字节原样保留，11 款退役 Agent 与 DSH 均不出现在清单中；15 款 100% 展示官方单色品牌 SVG 零撞车；Windows 仅改名称保存保留原自定义 `install_cmd`，**改为恰与当前内置 Windows 默认相同值保存后经即时重载与重启，后台安装与终端安装均实际执行该新保存值且完整保留原 Unix `install_cmd`**，显式清空仅写入 `install_cmd_win = ""` 保留另一平台 `install_cmd` 且重载/重启后后台与终端安装入口均禁用并实际保持同一解析结果；`hermes`/`mimo`/`opencode` 自管理卸载不被覆盖；`grok` 启动不含 `--add-dir`（含 `#` 注释与未知键且缺 `install_cmd_win` 的 `grok.toml` 组合样本经 `toml_edit` 外科修补持久清除 `extra_dir_args`，同时完整保留 `#` 注释与未知键且绝不将仅内存生效的 `install_cmd_win` 写入磁盘）且 `--self-check` 断言通过；`side_chat_command` 与顶层 `approval_patterns` 优先级正确生效

### Requirement: 全应用行内与全局 Toast 单通道反馈规范及关于与更新告警消退
当触发操作的设置页面、抽屉或弹窗当前处于可见打开态且自身已配备行内错误/状态容器时（涵盖「关于与更新」、选区旁聊抽屉 `side_chat_drawer.rs`、Git 批量删除远程分支弹窗与三方合并冲突解决器等），系统 MUST 仅在该行内容器显示 1 次结果/异常反馈并严禁同时弹出右下角全局 Toast（`set_notice`）；全局 Toast MUST 仅用于无独立反馈区的全局操作或无可见触发页面的后台静默事件（如后台自动检查更新或下载完成）。在「关于与更新」页面，点击「正式版」MUST 保留当前实时版本检查逻辑；切通道拒切提示（`updater_channel_switch_error`）、手动检查更新结果与测试版拉取异常（`updater_test_releases_error`）行内提示条 MUST 支持手动 `×` 关闭，并在约 `8s` 超时无操作、离开「关于与更新」页面或发起下一次操作时自动清空消退。

#### Scenario: 关于与更新及同页签弹窗/抽屉行内反馈不重复弹全局 Toast 且可自动/手动消退
- **WHEN** 用户在「关于与更新」点击「正式版」切换通道被拒、手动触发检查更新、或探测测试版清单失败；或在可见的旁聊抽屉、Git 批量删分支弹窗、三方合并冲突界面触发状态/错误反馈，随后点击 `×`、等待 8 秒、切离页面或发起下次检查
- **THEN** 「正式版」触发实时版本检查且全部上述界面仅在对应行内提示容器渲染 1 次反馈，右下角不再重复叠加 `set_notice` Toast；行内提示支持点击 `×` 立即关闭，并在 ~8s 后、离页或发起下一次操作时自动清空；仅后台静默更新检查/下载完成事件在非本页上下文弹出全局 Toast

### Requirement: 设置中心内嵌会话管理跨项目检索与批量操作
设置中心内嵌「会话管理」（及可选固定至侧栏底栏直达的 `GlobalCanvasView::Sessions`）MUST 承接原生会话发现与管理能力，支持按「全部项目 / 当前工作区」、Provider 类型、关键词与时间维度筛选，展示会话元数据摘要，并支持一键恢复打开（新建/激活终端接续上下文）、重命名（含 4 家原生双向重命名）与多选批量删除。

#### Scenario: 在设置中心内或快捷入口过滤原生会话并一键恢复或批量清理
- **WHEN** 用户通过「设置 → 会话管理」（或侧栏固定快捷图标）进入会话视图，切换「全部项目」输入关键词筛选并点击「恢复打开」或批量勾选删除历史会话
- **THEN** 准确过滤展示跨项目原生会话元信息，点击恢复立即在对应工作区拉起终端接续会话，批量删除按各 Provider 规则清理本地记录

### Requirement: 主画布用量中心结构化 RTK KPI 与多源账本升级
主画布「用量」视图 MUST 坚守「套餐余量按需点击查询、绝不设后台轮询」红线；同时 MUST 扩展本地可编辑模型单价表（`~/.arbiter/model-pricing.json`）、按日与按项目费用聚合、OpenCode 本地账本解析（移除已退役的 Gemini 本地账本扫描）、结构化 RTK 累计节省 KPI 卡片与输入/输出对比条（彻底清除原始 JSON 字符串打印与“尚未接入 RTK 采集”矛盾占位提示），并在网关启用后自动融合按日 JSONL 网关账本。

#### Scenario: 按需查询余量、基于单价表聚合费用并展示结构化 RTK 节省卡片
- **WHEN** 用户打开「用量」（从底栏或「设置 → 用量」），切换「本地统计」修改某模型单价、查看 RTK 区域并分别点击单个 Agent 卡片的「查询余量」
- **THEN** 未点击的余量卡片保持 0 网络请求待查态，已点击卡片单卡刷新；本地统计实时重算各源费用，RTK 区域展示结构化 KPI 卡片与节省对比条，无原始 JSON 与矛盾占位文案
