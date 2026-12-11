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
系统 MUST 通过 `ArbiterApp.active_global_view: Option<GlobalCanvasView>` 在主内容区全画布承载统一「设置中心」（左侧全量 9 项分组：`通用与外观`、`终端与快捷键`、`资源库`、`用量`、`会话管理`、`Agent 与协同`、`LSP 语言服务`、`同步与备份`、`关于与更新`，与侧栏快捷图标共享同一渲染组件；「供应商与网关」迁出设置中心并入「资源库」第 6 页签；「通用与外观」提供 1+4 快捷栏勾选排序与恢复默认，仅保留应用内弹窗与提示音开关并移除不可跳转的系统通知开关；「Agent 与协同」提供内置/自定义 Provider 免审批启动 `auto_approve` 总开关及 `auto_approve_args` 配置查看/编辑入口，并将阶段会话复用策略文案明确表达为「按子阶段复用（`<slot>:<sub_stage>`）」）；切换全局视图时 MUST 保留当前工作区 `MainTab` 记忆，离开全画布全局视图时 MUST 主动释放重型视图快照缓存；`⌘,` / `Ctrl+,` MUST 直达 `SettingsSection::General`，macOS 菜单栏保留 `CLI / Agent 设置...`、`LSP 语言服务管理...`、`会话管理...` 等直达项。

#### Scenario: 按快捷键与菜单直达设置中心、全量 9 项切换、免审批配置与无损释放切回
- **WHEN** 用户在看板「开发」Tab 下按下 `⌘,` 打开设置中心，在左侧导航切换浏览「通用与外观」「资源库」「会话管理」与「Agent 与协同」（检视 `auto_approve` 开关与按子阶段复用选项文案），再点击顶栏「看板」或侧栏当前工作区
- **THEN** 按 `⌘,` 直接打开「设置中心 → 通用与外观」；左侧主列表完整呈现 9 项分组（不含「供应商与网关」）；「Agent 与协同」清晰呈现免审批启动开关与按子阶段复用说明；切回工作区后完整恢复看板「开发」Tab 状态并释放全局视图缓存快照

### Requirement: 内置 Provider 扩展、grok Worktree 参数修复与存量回填
`arbiter-plugin` MUST 新增内置 `mimo`（Xiaomi MiMo Code）与 `hermes`（Nous Hermes Agent）至 `is_builtin_provider_id` 及完整安装/升级/卸载命令；`CliProvider` 新增 `side_chat_command`、`side_chat_min_version`、`auto_approve`（默认 `true`）与 `auto_approve_args`，`ensure_and_load_providers` MUST 按「TOML 显式非空覆写 > 显式 `""` 关闭 > 旧内置缺键自动回填 > `None`」加载 `side_chat_command`，按内置档案缺键自动回填 `auto_approve`/`auto_approve_args`，并将 7 款内置 Provider（`agy`/`claude`/`codex`/`gemini`/`grok`/`opencode`/`cursor-agent`）移回顶层的 `approval_patterns` 及升级版 Claude/Gemini Hook 模板迁移至存量配置；同时 MUST 从内置 `grok.toml` 移除 `extra_dir_args = ["--add-dir", "{{dir}}"]`，在加载存量用户 `grok.toml` 时自动清理遗留 `--add-dir` 参数并写回，`--self-check` MUST 断言 Worktree 下 `grok` 启动命令不含 `--add-dir`。

#### Scenario: Worktree 下 grok 移除 --add-dir、老配置自愈迁移及内置回填
- **WHEN** 存量工作区加载旧版含 `extra_dir_args = ["--add-dir", "{{dir}}"]` 的用户 `grok.toml` 与把 `approval_patterns` 误置于子表或含旧 Hook 的存量 Provider 配置（同时测 `mimo`/`hermes` 与 `side_chat_command` 显式关闭/覆写），并在 Worktree 工作区启动 `grok` 发送消息或运行 `--self-check`
- **THEN** `ensure_and_load_providers` 自动清理 `grok.toml` 遗留 `--add-dir` 并迁回顶层 `approval_patterns` 及最新 Hook 模板写回，Worktree 启动 `grok` 不再传入 `--add-dir` 且会话可正常创建与回车发送，`--self-check` 断言通过；`mimo`/`hermes` 与 `side_chat_command` 优先级正确生效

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
主画布「用量」视图 MUST 坚守「套餐余量按需点击查询、绝不设后台轮询」红线；同时 MUST 扩展本地可编辑模型单价表（`~/.arbiter/model-pricing.json`）、按日与按项目费用聚合、Gemini 与 OpenCode 本地账本解析、结构化 RTK 累计节省 KPI 卡片与输入/输出对比条（彻底清除原始 JSON 字符串打印与“尚未接入 RTK 采集”矛盾占位提示），并在网关启用后自动融合按日 JSONL 网关账本。

#### Scenario: 按需查询余量、基于单价表聚合费用并展示结构化 RTK 节省卡片
- **WHEN** 用户打开「用量」（从底栏或「设置 → 用量」），切换「本地统计」修改某模型单价、查看 RTK 区域并分别点击单个 Agent 卡片的「查询余量」
- **THEN** 未点击的余量卡片保持 0 网络请求待查态，已点击卡片单卡刷新；本地统计实时重算各源费用，RTK 区域展示结构化 KPI 卡片与节省对比条，无原始 JSON 与矛盾占位文案
