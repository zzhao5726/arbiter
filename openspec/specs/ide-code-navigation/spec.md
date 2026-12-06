# ide-code-navigation Specification

## Purpose

升级 Arbiter 代码编辑器交互稳定性与 IDE 级导航闭环：补齐 Hover 防抖取消与代际号跳转防竞态、实时 LSP 阶段徽章与多语言设置管理、底部可折叠内联 Peek 预览面板、`⌘O`/`⌘⌥O` 全局符号搜索以及编辑器顶部符号面包屑。

## Requirements

### Requirement: 防抖取消的稳定 Hover 与代际号跳转路由
`ArbiterHoverProvider` MUST 在进入后台后执行 150ms 防抖与 `AtomicU64` 代际取消（新请求到来立即作废旧任务），严禁在 UI 主线程执行最多 2MB 的 `Rope::to_string()` 全量克隆（仅提取当前单行计算 UTF-16 列号并通过 O(1) `Rope::clone` 传给后台），且对超过 2MB 的文件直接跳过 Hover；`ArbiterDefinitionProvider` MUST 使用基于 `AtomicU64` 代际号的 `PendingNavRegistry`（映射 `arbiter://nav/<gen>`，容量上限 64）替代单槽 `pending_nav`，彻底消除快速划过或并发触发导致的结果串台与点击失效问题。

#### Scenario: 快速划过代码触发 Hover 仅执行最后一次有效查询
- **WHEN** 用户在 300ms 内将鼠标连续划过同一文件中的 5 个不同符号（包括已有 Hover 浮窗时移动光标）
- **THEN** 前 4 次请求在 150ms 防抖或代际检查中作废并向 LSP 发送 `$/cancelRequest`，UI 主线程不发生任何全量文本字符串分配，最终仅展示最后一个符号的准确悬停文档

#### Scenario: 连按 Cmd+Hover 与点击不发生单槽竞态串台
- **WHEN** 用户按住 `Cmd` 快速划过存在多候选定义的方法 `A`，紧接着划过存在引用的符号 `B` 后立即点击其中之一
- **THEN** 各自的 `arbiter://nav/<gen>` URI 精确对应各自代际槽位内的候选列表或引用目标，不会因竞态覆盖丢失数据或弹出错误目标的弹窗

### Requirement: 工具栏实时阶段徽章与快捷操作入口
代码视图顶部工具栏 MUST 实时零锁渲染当前文件所属语言 LSP 的精确阶段徽章（`休眠` / `启动中` / `索引 <title> <percent>%` / `就绪 (<backend>)` / `异常`），并提供快捷下拉菜单支持一键启停、重启、切换 Java 后端与直达独立的「LSP 语言服务管理中心」弹窗（与「Agent 与 CLI 工具管理」弹窗彻底分离，不再内嵌于 CLI 设置弹窗）。

#### Scenario: 工具栏实时显示索引百分比并在就绪后一键重启或切换后端
- **WHEN** Java 项目拉起 `jdtls` 并处于 `Indexing` 阶段随后进入 `Ready`
- **THEN** 顶部工具栏徽章无需任何阻塞锁即实时刷新 `索引 xx%` 与 `就绪 (jdtls)`；用户可通过徽章快捷菜单一键重启或切换至 `java-analyzer` / `intellij-server`

#### Scenario: 通过工具栏入口直达独立 LSP 管理中心并查看 200 行 stderr 诊断日志
- **WHEN** 某外部 LSP 启动异常退回 `Error` 状态，用户在代码视图工具栏 LSP 徽章下拉菜单点击「多语言 LSP 设置」
- **THEN** 系统打开独立的「LSP 语言服务管理中心」顶级弹窗而非 Agent CLI 设置弹窗，展示全部 8 语言探测状态与该异常实例最近最多 200 行 stderr 输出以辅助排查

### Requirement: 底部可折叠内联 Peek 预览面板
代码编辑区底部 MUST 提供可折叠的统一内联 Peek 预览面板（支持 `Definition`、`Implementation` 与 `Usages` 模式）：左侧展示按文件分组的命中列表、筛选栏（精准/全部同名、全部/定义实现/调用引用）与置信度/LSP 徽章，右侧异步渲染当前选中目标位置 ±15 行高亮上下文预览（兼容本地文件与 `jdt://`/`jar://` 虚拟 URI）；面板 SHALL 支持 `↑`/`↓` 切换条目并联动刷新预览、`Enter` 正式跳转（入导航历史）以及 `Esc` 关闭；当对应语言 LSP 处于 `Ready` 时，`Usages` 查询 MUST 优先调用 `textDocument/references`。

#### Scenario: 内联 Peek 预览上下切换高亮代码并回车正式跳转
- **WHEN** 用户按 `Alt+F7`（或触发多候选实现/引用）打开底部内联 Peek 面板，按 `↓` 选中第 2 条引用后按 `Enter`
- **THEN** 选中第 2 条时右侧预览框异步滚动展示该文件目标行前后 ±15 行上下文并高亮目标行；按 `Enter` 后编辑器正式打开并定位至该文件目标位置，同时将原位置记入导航历史栈

#### Scenario: LSP 就绪时 Usages 优先走 textDocument/references
- **WHEN** 当前语言 LSP 已处于 `Ready` 状态，用户对符号触发查找引用（`Alt+F7`）
- **THEN** 系统优先向 `AsyncLspClient` 发起 `textDocument/references` 获取编译器级精准引用并渲染于内联 Peek 面板，仅在 LSP 未就绪或调用失败时回退本地按需轻索引

### Requirement: 全局类与符号模糊搜索弹窗
系统 MUST 新增全局符号搜索快捷键 `⌘O`（Windows/Linux 为 `Ctrl+O`，默认限定类/类型/接口范围）与 `⌘⌥O`（Windows/Linux 为 `Ctrl+Alt+O`，全部符号范围）及其 Spotlight 风格弹窗；输入框 MUST 采用 120ms 防抖与代际号保护，当活跃工作区存在 `Ready` 状态 LSP 时并发查询 `workspace/symbol`，否则零等待按需加载轻索引查询，支持子串与驼峰首字母模糊匹配、展示符号类型/容器/文件路径、`↑`/`↓` 选择、`Enter` 跳转（含虚拟 URI）与 `Esc` 关闭。

#### Scenario: 使用 ⌘O 驼峰模糊搜索类并回车跳转
- **WHEN** 用户按下 `⌘O` 并输入 `USvc` 等待 120ms 防抖完成，随后按下 `Enter`
- **THEN** 弹窗合并展示来自 `Ready` LSP（`workspace/symbol`）或按需轻索引中匹配 `UserService` 等类型定义的候选条目（过滤掉普通方法与字段），按下 `Enter` 后关闭弹窗并跳转至目标类定义位置

#### Scenario: 使用 ⌘⌥O 搜索全局方法与函数并支持 Esc 关闭
- **WHEN** 用户按下 `⌘⌥O` 输入方法名片段并检查结果后按下 `Esc`
- **THEN** 结果包含函数、方法、常量等全部符号；按下 `Esc` 立即关闭弹窗且不触发底层的其他界面副作用

### Requirement: 编辑器顶部符号面包屑与同级快速切换
编辑器标签栏下方 MUST 渲染单行符号面包屑条（`仓库 › 文件 › 类/接口 › 方法/函数`）；系统 MUST 通过观察 `code_editor` 光标行号变化并在 100ms 防抖后刷新当前路径链（LSP `Ready` 且支持 `documentSymbol` 时优先使用文件级 `documentSymbol` 缓存，否则回退 Tree-sitter `extract_file_outline` 构建树形结构），并支持点击任意符号层级弹出同级成员下拉菜单，点击或回车直接跳转至同级其他类或方法。

#### Scenario: 移动光标防抖更新面包屑并点击层级切换同级方法
- **WHEN** 用户在 Java 或 Rust 源码中将光标从 `methodA` 移至 `methodB`（停顿超过 100ms），随后点击面包屑条中的 `methodB` 节点并从下拉列表选择 `methodC`
- **THEN** 面包屑先由 `... › ClassX › methodA` 更新为 `... › ClassX › methodB`；点击节点后展开 `ClassX` 下的全部同级成员列表，选择 `methodC` 后编辑器直接滚动定位至 `methodC` 声明行并压入导航历史
