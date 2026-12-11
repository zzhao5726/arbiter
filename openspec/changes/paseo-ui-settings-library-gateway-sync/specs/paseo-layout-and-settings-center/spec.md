## Purpose

定义 Paseo 极简顶栏与侧边栏全局入口、主画布统一「设置中心」、内置 Provider 扩充（小米 MiMo Code 与 Nous Hermes Agent）、主画布「会话中心」与升级版「用量」视图的技术契约，同时严格保持左侧边栏既有 Spec 红线。

## ADDED Requirements

### Requirement: Paseo 极简顶栏与侧栏底部固定全局入口
顶栏右侧 MUST 移除常驻的 `用量`、`Agent`、`LSP`、主题切换按钮及重复折叠按钮，仅保留搜索（`⌘P`）、全局决策队列徽标、全局通知铃铛与按需状态胶囊；左侧边栏底部 MUST 固定渲染「资源库」「用量」「会话」「设置 (⚙)」入口（存在 LSP Error 或更新时在「设置」显示轻量角标），折叠侧栏后顶栏露出极简设置直达按钮；侧栏 MUST 完整保留活跃会话常驻 `@agent_name`、Tooltip 首行格式与 `created_at_unix` 倒序红线。

#### Scenario: 极简顶栏瘦身与侧栏折叠态直达设置中心
- **WHEN** 用户在默认视图查看顶栏与侧栏，随后按 `⌘\` 折叠左侧边栏并点击顶栏极简设置图标
- **THEN** 顶栏右侧无常驻冗余按钮，侧栏底部始终固定展示四个全局入口及告警角标；折叠侧栏后顶栏露出极简设置入口并可一键打开主画布「设置中心」

#### Scenario: 侧栏视觉精简下保留既有活跃行标识与排序红线
- **WHEN** 存在多个不同 `created_at_unix` 的活跃与历史会话，用户非悬停查看活跃行并将指针悬停其上
- **THEN** 列表严格按 `created_at_unix` 倒序稳定排列，活跃行非悬停右侧常驻弱化等宽 `@agent_name`，悬停时展示 `标题 (@agent_name · Provider · 模型)` Tooltip 首行

### Requirement: 主画布统一设置中心与全配置项收口
系统 MUST 通过 `ArbiterApp.active_global_view: Option<GlobalCanvasView>` 在主内容区全画布承载统一「设置中心」（左侧 7 分组导航 + 右侧内容区：`通用与外观`、`终端与快捷键`、`Agent 与协同`、`供应商与网关`、`LSP 语言服务`、`同步与备份`、`关于与更新`；其中「通用与外观」仅保留应用内弹窗与提示音开关并移除不可跳转的系统通知开关，「终端与快捷键」包含默认开启的「智能合并跨行复制」开关）；切换全局视图时 MUST 保留当前工作区 `MainTab` 记忆，`⌘,` 与 macOS 菜单栏入口 MUST 精准直达对应设置分组。

#### Scenario: 按快捷键与菜单直达设置中心并无损切回工作区
- **WHEN** 用户在看板「开发」Tab 下按下 `⌘,` 打开设置中心切换至「终端与快捷键」，修改配置后再点击顶栏「看板」或侧栏当前工作区
- **THEN** 按 `⌘,` 直接打开主画布「设置中心 → Agent 与协同」分组；切回工作区后完整恢复至看板「开发」Tab 原有状态

### Requirement: 内置 Provider 清单扩展小米 MiMo Code 与 Hermes Agent
`arbiter-plugin` MUST 新增内置 `mimo`（Xiaomi MiMo Code）与 `hermes`（Nous Hermes Agent）至 `is_builtin_provider_id` 及完整安装/升级/卸载命令；`CliProvider` 新增 `side_chat_command` 与 `side_chat_min_version`，`ensure_and_load_providers` MUST 按「TOML 显式非空覆写 > 显式 `""` 关闭 > 旧内置缺键自动回填（13 款补回 `"/btw"`） > `None`」加载。

#### Scenario: 内置列表新增支持、存量 TOML 缺键回填与显式禁用尊重
- **WHEN** 存量工作区启动升级（旧内置 `claude.toml` 缺 `side_chat_command`，`codex.toml` 设 `side_chat_command = ""` 显式关闭，用户自定义 `pi.toml` 设 `"/btw"`），同时检查 `mimo`/`hermes`
- **THEN** 自动释放 `mimo.toml`/`hermes.toml`；旧 `claude.toml` 自动回填 `"/btw"` 写盘；`codex.toml` 的 `""` 禁用态不被回填覆盖；`pi.toml` 显式覆写生效

### Requirement: 主画布会话中心跨项目检索与批量管理
主画布「会话」视图 MUST 承接原生会话发现与管理能力，支持按「全部项目 / 当前工作区」、Provider 类型、关键词与时间维度筛选，展示会话元数据摘要，并支持一键恢复打开（新建/激活终端接续上下文）、重命名（含 4 家原生双向重命名）与多选批量删除。

#### Scenario: 跨项目过滤原生会话并一键恢复或批量清理
- **WHEN** 用户点击侧栏「会话」进入主画布会话中心，勾选「全部项目」输入关键词筛选并点击「恢复打开」或批量勾选删除历史会话
- **THEN** 准确过滤展示跨项目原生会话元信息，点击恢复立即在对应工作区拉起终端接续会话，批量删除按各 Provider 规则清理本地记录

### Requirement: 主画布用量中心费用估算与多源账本升级
主画布「用量」视图 MUST 坚守「套餐余量按需点击查询、绝不设后台轮询」红线；同时 MUST 扩展本地可编辑模型单价表（`~/.arbiter/model-pricing.json`）、按日与按项目费用聚合、Gemini 与 OpenCode 本地账本解析、RTK 累计节省卡片，并在网关启用后自动融合按日 JSONL 网关账本。

#### Scenario: 按需查询余量并基于可编辑单价表聚合多源费用
- **WHEN** 用户点击侧栏「用量」进入主画布，切换「本地统计」修改某模型单价并分别点击单个 Agent 卡片的「查询余量」
- **THEN** 未点击的余量卡片保持 0 网络请求待查态，已点击卡片单卡刷新；本地统计实时结合单价表重算 Gemini/OpenCode/Claude/Codex/Agy 与 RTK 节省及网关 JSONL 账本
