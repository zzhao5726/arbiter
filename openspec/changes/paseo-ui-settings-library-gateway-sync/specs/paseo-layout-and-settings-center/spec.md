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
系统 MUST 通过 `ArbiterApp.active_global_view: Option<GlobalCanvasView>` 在主内容区全画布承载统一「设置中心」（左侧全量 9 项分组：`通用与外观`、`终端与快捷键`、`资源库`、`用量`、`会话管理`、`Agent 与协同`、`LSP 语言服务`、`同步与备份`、`关于与更新`，与侧栏快捷图标共享同一渲染组件；「供应商与网关」迁出设置中心并入「资源库」第 6 页签；「通用与外观」提供 1+4 快捷栏勾选排序与恢复默认，仅保留应用内弹窗与提示音开关并移除不可跳转的系统通知开关）；切换全局视图时 MUST 保留当前工作区 `MainTab` 记忆，离开全画布全局视图时 MUST 主动释放重型视图快照缓存；`⌘,` / `Ctrl+,` MUST 直达 `SettingsSection::General`，macOS 菜单栏保留 `CLI / Agent 设置...`、`LSP 语言服务管理...`、`会话管理...` 等直达项。

#### Scenario: 按快捷键与菜单直达设置中心、全量 9 项切换并无损释放切回
- **WHEN** 用户在看板「开发」Tab 下按下 `⌘,` 打开设置中心，在左侧导航切换浏览「通用与外观」「资源库」「会话管理」与「Agent 与协同」，再点击顶栏「看板」或侧栏当前工作区
- **THEN** 按 `⌘,` 直接打开「设置中心 → 通用与外观」；左侧主列表完整呈现 9 项分组（不含「供应商与网关」）；切回工作区后完整恢复看板「开发」Tab 状态并释放全局视图缓存快照

### Requirement: 内置 Provider 扩展、grok Worktree 参数修复与存量回填
`arbiter-plugin` MUST 新增内置 `mimo`（Xiaomi MiMo Code）与 `hermes`（Nous Hermes Agent）至 `is_builtin_provider_id` 及完整安装/升级/卸载命令；`CliProvider` 新增 `side_chat_command` 与 `side_chat_min_version`，`ensure_and_load_providers` MUST 按「TOML 显式非空覆写 > 显式 `""` 关闭 > 旧内置缺键自动回填 > `None`」加载；同时 MUST 从内置 `grok.toml` 移除 `extra_dir_args = ["--add-dir", "{{dir}}"]`，在加载存量用户 `grok.toml` 时自动清理遗留 `--add-dir` 参数并写回，`--self-check` MUST 断言 Worktree 下 `grok` 启动命令不含 `--add-dir`。

#### Scenario: Worktree 下 grok 移除 --add-dir、老配置自愈迁移及内置回填
- **WHEN** 存量工作区加载旧版含 `extra_dir_args = ["--add-dir", "{{dir}}"]` 的用户 `grok.toml`（同时测 `mimo`/`hermes` 与 `side_chat_command` 显式关闭/覆写），并在 Worktree 工作区启动 `grok` 发送消息或运行 `--self-check`
- **THEN** `ensure_and_load_providers` 自动清理遗留 `--add-dir` 配置写回 `grok.toml`，Worktree 启动 `grok` 不再传入 `--add-dir` 且会话可正常创建与回车发送，`--self-check` 断言通过；`mimo`/`hermes` 与 `side_chat_command` 优先级正确生效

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
