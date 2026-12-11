## MODIFIED Requirements

### Requirement: 独立 LSP 语言服务管理中心与 Agent 管理完全解耦
系统 MUST 将「LSP 语言服务」收口至主画布统一「设置中心」并与「Agent 与协同」解耦（移除顶栏常驻 **LSP** 按钮与折叠态孤立齿轮，改由设置中心左导航、侧栏 1+4 底部图标栏 / `42px` Mini Rail、菜单栏「LSP 语言服务管理...」与代码视图徽章直达；当 `LSP` 未固定于侧栏底栏时，LSP Error 红点 MUST 自动回退挂至最左固定「设置」图标）。后台按 `LspTaskKey`（`Lang`/`JavaJdk21`）分桶并行及独立 `lsp_env_probing`，写回前重读配置增量合并；`execute_lsp_plan_task(Java)` 落盘前复核 `!is_lsp_task_busy(JavaJdk21)` 且 `selected_java_home` 不存在才清空；`install_jdk21` 不写脏 `lsp_version_status.json` 且校验 `started_java_epoch`；`select_*_override` 按键守卫并以 `java_lsp_check_seq` 代际刷新。

#### Scenario: 顶部标题栏独立 LSP 入口状态指示与弹窗互斥
- **WHEN** 工作区存在活跃或 `Error` 状态的 LSP 实例，用户在侧栏固定 `LSP` 及取消固定 `LSP` 两种状态下查看顶栏、侧栏底栏 / Mini Rail 与设置中心
- **THEN** 顶栏无常驻独立 **LSP** 按钮与孤立齿轮；`LSP` 固定时红点呈现在 `LSP` 快捷图标，取消固定时红点自动回退挂至固定「设置」图标，代码视图工具栏 LSP 徽章仍正常呈现，「LSP 语言服务」面板与「Agent 与协同」面板相互隔离不混杂渲染

#### Scenario: 应用菜单栏与代码视图工具栏直达独立管理中心
- **WHEN** 用户在应用菜单点击「LSP 语言服务管理...」或在代码视图工具栏 LSP 状态徽章下拉菜单点击「多语言 LSP 设置」
- **THEN** 均直接切换主画布至「设置中心 → LSP 语言服务」分段，且不干扰底层内联 Peek 面板或未保存编辑状态

#### Scenario: LSP 任务与 Agent CLI 任务通道隔离且防并发写竞争
- **WHEN** 用户并发触发 TypeScript、Go、Java `jdtls`（`Lang(Java)`）与 `JDK 21`（`JavaJdk21`）任务，且期间修改 Rust 配置或 `install_jdk21` 先落盘 `selected_java_home` 后 `install_jdtls` 完成或探测过期
- **THEN** 同 `LspTaskKey` 重入与 `select_*_override` 忙态被守卫拦截，其余多任务及 Agent 通道完全并行；Shell 后重读最新配置增量合并，`execute_lsp_plan_task(Java)` 复核双守卫不误清 `selected_java_home`，`install_jdk21` 不写脏 `lsp_version_status.json` 且按 `started_java_epoch`/`java_lsp_check_seq` 防过期探测覆盖

### Requirement: 独立 LSP 管理中心 3 分段视图与 Master-Detail 双栏重构
「设置中心 → LSP 语言服务」主画布内容区 MUST 保留顶部紧凑 Header 与 3 分段视图（`语言服务 (8)` | `运行与诊断 (N)` | `调度设置`），解除全局 `busy` 阻塞并按精确 `LspTaskKey`（含 `LspTaskKey::id_slug()` 参数化 ElementId）隔离禁用与渲染；`java_lsp_status` 经 `merge_java_lsp_status` 双向增量合并；`lsp_env_probing` 展示独立重探条，多任务时显示紧凑并发汇总条。

#### Scenario: 语言服务主从双栏视图一屏全览 8 语言状态与精简详情区
- **WHEN** 用户在主画布「设置中心 → LSP 语言服务」并发升级 Go 与 TypeScript，或 Java 同时存在 `Lang(Java)` 与 `JavaJdk21` 日志且 `lsp_env_probing` 为真
- **THEN** 主从双栏左栏分别展示各语言独立状态微标（Java 失败优先于成功），右栏按 `LspTaskKey::id_slug()` 独立渲染选中语言进度条与日志，顶部展示独立环境重探条及可点击切换的并发汇总胶囊

#### Scenario: Java 详情区按所选后端条件渲染且项目运行时 JDK 池可折叠限高
- **WHEN** 用户选中 Java 并在 `jdtls` 与非 `jdtls` 后端间切换，或同时执行 `JDK 21` 与 `jdtls` 安装
- **THEN** `jdtls` 后端展示受管路径、服务 JDK（>=21）与可折叠限高项目 JDK 池；非 `jdtls` 后端隐藏 `jdtls` 表单；`JavaJdk21` 忙碌仅禁用 JDK 21 控件，双任务任意顺序完成均经 `merge_java_lsp_status` 增量保留

#### Scenario: 运行与诊断视图按活跃实例切换查看 stderr 日志与异常红点指示
- **WHEN** 存在多个活跃或异常 LSP 实例，用户点击带异常红点的「运行与诊断 (N)」分段并切换实例
- **THEN** 列表展示各实例阶段与启停控制，点击可切换查看最近 200 行 stderr 日志并一键复制，展开态与选择状态保持在 `ArbiterApp` 中

#### Scenario: 调度设置独立收口全局低频参数与一键重探本机 Shell 环境
- **WHEN** 用户切换至「调度设置」分段修改并发或空闲淘汰参数，或在安装任务进行时点击「一键重探本机 Shell 环境」
- **THEN** 调度参数与托管根目录集中展示，重探任务在独立 `lsp_env_probing` 通道运行不受阻塞，完成后刷新 `env_probe.json`、注入搜索路径并更新全部非忙碌语言探测态
