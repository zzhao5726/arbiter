# 独立 LSP 语言服务管理中心与全语言安装卸载规范

## Purpose
将 Arbiter 的 LSP 语言服务管理从「Agent 与 CLI 工具管理」弹窗彻底解耦为独立顶级管理中心，并为全部 8 个语言条目（Java、Go、C/C++、PHP、TypeScript/JS、Vue、Python、Rust）提供受管隔离目录规范、一键安装、升级、安全卸载与跨平台引导闭环。

## ADDED Requirements

### Requirement: 独立 LSP 语言服务管理中心与 Agent 管理完全解耦
系统 MUST 将「LSP 语言服务管理中心」（`show_lsp_settings`）与「Agent 与 CLI 工具管理」（`show_cli_settings`）拆分为两个互斥的顶级模态框，彻底移除 Agent 弹窗内的多语言 LSP 卡片；顶部标题栏 **Agent** 旁 MUST 新增独立 **LSP** 按钮（显示 `LSP` / `LSP (N)` 与 `Error` 告警态），应用菜单栏与代码视图工具栏均直达该独立弹窗；LSP 安装/升级/卸载后台任务通道、日志与二次确认（`lsp_task_busy`、`lsp_task_log`、`lsp_last_failed_cmd`、`pending_uninstall_lsp`）MUST 与 Agent CLI 完全隔离，且禁止并发发起第二个 LSP 修改任务。

#### Scenario: 顶部标题栏独立 LSP 入口状态指示与弹窗互斥
- **WHEN** 工作区存在 2 个活跃 LSP 实例（其中 1 个处于 `Error` 状态），用户先打开「Agent 与 CLI 工具管理」弹窗后点击标题栏 **LSP** 按钮
- **THEN** 标题栏按钮展示活跃计数并高亮异常告警态，点击后自动关闭 Agent 弹窗并打开独立「LSP 语言服务管理中心」弹窗，且 Agent 弹窗中不再渲染多语言 LSP 卡片

#### Scenario: 应用菜单栏与代码视图工具栏直达独立管理中心
- **WHEN** 用户在应用菜单点击「LSP 语言服务管理...」或在代码视图工具栏 LSP 阶段徽章下拉菜单点击「多语言 LSP 设置」
- **THEN** 均直接打开独立「LSP 语言服务管理中心」顶级弹窗，且按 `Esc` 优先关闭当前前景二次确认条或管理弹窗，不误关底层内联 Peek 面板

#### Scenario: LSP 任务与 Agent CLI 任务通道隔离且防并发写竞争
- **WHEN** Agent CLI 正在执行升级（`cli_task_busy` 占用）期间用户在独立 LSP 管理中心点击安装 `gopls`，随后在 `gopls` 安装进行中再次点击安装 `intelephense`
- **THEN** `gopls` 安装任务立即在独立的 `lsp_task_busy` 通道正常启动且日志不与 Agent 任务混杂；第二次并发 LSP 修改动作被拦截提示「已有 LSP 安装或升级任务正在执行」，避免受管目录并发写入竞争

### Requirement: 受管隔离目录规范与统一探测启动优先级
系统 MUST 在保留 Java `~/.arbiter/tools/jdtls` 与 `~/.arbiter/tools/jdk/temurin-21` 的基础上，为其余语言建立标准隔离根目录 `~/.arbiter/tools/lsp/`（含 `go/bin`、`node/node_modules/.bin`、`python/bin`、`rust/bin`、`clangd/bin`），严禁修改用户全局 Shell 配置文件或污染全局包环境；`resolve_launch_spec` 与 `probe_all_lsp_languages` MUST 严格按「用户自定义路径/命令覆写 > Arbiter 受管隔离目录 > 系统 PATH / Homebrew / Rustup / Xcode CLT」顺序解析，并在探测结果中精确标记 `LspInstallSource`（`ArbiterManaged` / `Homebrew` / `Rustup` / `SystemExternal` / `NotInstalled`）与 `can_uninstall` 状态。

#### Scenario: 按自定义覆写、Arbiter 托管目录、系统环境的严格优先级解析
- **WHEN** 本机同时存在系统 `/usr/local/bin/gopls` 与 Arbiter 托管 `~/.arbiter/tools/lsp/go/bin/gopls`，且用户未配置自定义覆写或随后配置了自定义路径
- **THEN** 未配置自定义覆写时优先解析 Arbiter 托管二进制并标记来源为 `Arbiter 托管`；配置自定义命令后优先使用自定义项；点击「恢复自动探测」后切回托管优先顺序

#### Scenario: 准确标记全部 8 语言安装来源与可卸载性
- **WHEN** 用户打开独立 LSP 管理中心或点击「一键重探全部语言」
- **THEN** 全部 8 个语言条目均准确展示各自来源分类（`Arbiter 托管` / `Homebrew` / `Rustup` / `系统外部已有` / `未安装`）、版本/路径及 `can_uninstall` 操作可用性

### Requirement: 全 8 语言一键安装、升级与平台边界降级
在 macOS 与 Linux（POSIX Shell）上，系统 MUST 为全部 8 个语言条目（Java、Go、TypeScript/JS、Vue、PHP、Python、Rust、C/C++）提供受管隔离目录一键安装与升级执行闭环（含 Python `npm -> python3 -m venv` 自动降级、Rust `rustup`/Release 及 C/C++ `clangd` Release 下载解压）；当宿主机缺少前置工具链、网络失败或运行于 Windows 平台时，系统 MUST 返回结构化中文提示、展示完整手动命令预览并提供「在终端运行」兜底入口，严禁静默失败或写入残缺目录。

#### Scenario: macOS 与 Linux 全 8 语言托管安装与 Python npm-venv 自动降级
- **WHEN** 宿主机未安装 `npm` 但具备 `python3` 与 `venv`，用户在 macOS 或 Linux 上点击 Python `basedpyright` 一键安装
- **THEN** 安装规划器自动降级生成基于 `~/.arbiter/tools/lsp/python` 隔离虚拟环境的 `pip install` 脚本（避开系统 PEP 668 限制），后台执行成功后探测转为可用状态

#### Scenario: 前置工具链缺失、网络失败或 Windows 平台输出结构化中文指引与终端兜底
- **WHEN** 宿主机缺失 `go` 命令时点击安装 `gopls`，或网络异常导致下载失败，或在 Windows 端点击触发尚未提供原生一键脚本的安装/卸载操作
- **THEN** 管理中心在独立 `lsp_task_log` 展示清晰的结构化中文原因、完整手动命令预览并激活「在终端运行」兜底按钮，不产生残缺半成品目录

### Requirement: 统一卸载二次确认、外部系统路径安全红线与热停机生效
点击全部 8 语言（含 Java `jdtls`）中任意可卸载项的卸载按钮时，系统 MUST 先在独立 LSP 管理中心展示统一的二次确认条（`pending_uninstall_lsp`），明确告知语言名称、安装来源/目标路径及即将执行的完整命令或删除路径，仅用户确认后方可执行；一键卸载 SHALL 仅允许作用于 `ArbiterManaged` 隔离目录、`Rustup` 组件或明确识别为 `Homebrew` 托管的包（如 `brew uninstall jdtls`），严禁静默删除 `/usr/bin`、Xcode CLT 或用户外部共享环境文件；执行升级或卸载前，系统 MUST 先在后台任务内串行等待 `stop_lang_async` 停止该语言全部活跃及启动中会话并回收进程句柄，执行完成后自动清理失效自定义路径、重探全语言环境并热更新 `MultiLspConfig` 与 `LspManager`，无需重启 Arbiter 立即生效。

#### Scenario: 全 8 语言（含 Java jdtls）卸载强制二次确认并先异步停机后清理
- **WHEN** Java `jdtls` 或 Go `gopls` 正在代码视图运行（`Starting` / `Indexing` / `Ready`），用户在 LSP 管理中心点击卸载并确认二次确认条
- **THEN** 后台任务先串行执行 `stop_lang_async` 彻底停止该语言全部运行会话并释放句柄，再安全清理托管目录或执行卸载命令，编辑器无缝回退本地轻索引且无报错或卡顿

#### Scenario: 外部系统路径禁止自动卸载保护
- **WHEN** 某语言（如 `/usr/bin/clangd` 或 Xcode CLT 内的 `clangd`）被探测为 `系统外部已有`（`SystemExternal`）
- **THEN** 界面禁止一键自动卸载并明确说明需使用外部包管理器手动清理或切换至 Arbiter 托管路径

#### Scenario: 升级与安装完成后自动重探并热刷新配置无需重启
- **WHEN** 用户在独立 LSP 管理中心一键安装完成之前未安装的语言服务（如 `gopls`）后直接回到代码视图打开 `.go` 文件
- **THEN** 系统自动完成重探并更新 `MultiLspConfig` 与 `LspManager` 运行时配置，用户无需重启 Arbiter 即可按需拉起刚安装的 LSP 实例

### Requirement: Java 双层 JDK 解耦与配置式项目运行时注册
系统 MUST 将 Java `jdtls` 服务端运行 JVM（`java_home`，强制主版本 >= 21）与项目目标 JDK 池解耦；`[java]` SHALL 支持 `auto_detect_runtimes` 开关与 `[[java.runtimes]]` 手动列表并在启动时按「手动同主版本优先、唯一 default」规则注入 `java.configuration.runtimes`；管理中心 MUST 禁止点击 `< 21` 的 JDK 覆盖服务 JVM，配置变更后异步重启活跃 Java 会话生效。

#### Scenario: 自动探测与手动配置的 JDK 合并注入 java.configuration.runtimes
- **WHEN** 本机存在 JDK 8 与 JDK 21，且用户在 `[java]` 开启 `auto_detect_runtimes` 并额外手动配置了一条 `JavaSE-25`（或覆盖 `JavaSE-1.8`）条目
- **THEN** `resolve_java_launch_spec` 合并生成的 `java.configuration.runtimes` 覆盖 JDK 8/21/25 且同主版本采用手动配置路径，修改配置后自动异步重启活跃 Java LSP 会话生效

#### Scenario: 管理中心隔离服务 JVM 选择防止误点 JDK 8 报错
- **WHEN** 本机同时探测到 JDK 8 与 JDK 21，用户在独立 LSP 管理中心查看 Java 卡片
- **THEN** 「服务运行 JDK」选择区仅允许选用主版本 >= 21 的 JDK（不出现或不可点击 JDK 8 覆盖 `java_home`），JDK 8 仅作为项目运行时条目管理与展示

### Requirement: Python 项目虚拟环境与三方库自动探测
启动 Python LSP 时，`resolve_generic_lang_spec` MUST 接收 `repo_root` 并按 `.venv`、`venv`、`env` 及 `VIRTUAL_ENV`/`CONDA_PREFIX` 顺序探测项目解释器，经 `workspace_configuration` 注入 `python.pythonPath`；若项目 `pyrightconfig.json` 已显式声明 `venvPath` 或 `venv`，系统 SHALL 尊重项目配置不覆盖。

#### Scenario: 自动探测仓库 .venv 注入 python.pythonPath 解析三方库
- **WHEN** 用户打开包含 `<repo_root>/.venv/bin/python`（或 Windows `.venv\Scripts\python.exe`）且未在 `pyrightconfig.json` 覆盖虚拟环境的 Python 项目
- **THEN** `resolve_generic_lang_spec` 自动在 `workspace_configuration` 注入 `python.pythonPath`，使 `basedpyright`/`pyright` 能够解析 `.venv` 中的第三方库跳转

#### Scenario: 项目 pyrightconfig.json 已显式声明虚拟环境时不强行覆盖
- **WHEN** Python 仓库根目录存在包含 `"venvPath"` 或 `"venv"` 的有效 `pyrightconfig.json`
- **THEN** 系统不向 `workspace_configuration` 强行注入额外的 `python.pythonPath`，交由项目原生配置生效
