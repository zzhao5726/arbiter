# 自测计划：多语言异步 LSP 重构、独立 LSP 服务管理与 IDE 级代码导航升级

## 1. 可直接执行的验证命令

请在子仓根目录 `/Users/zhao.zhao/project/self-dev/.worktrees/async-multi-lsp-and-ide-navigation/arbiter` 执行以下校验命令：

```bash
# 1. 全工作区静态编译检查
cargo check --workspace

# 2. arbiter-index 与 arbiter-workspace 单元测试（URI/JAR/LSP池/按仓停机、统一登录Shell PATH/可执行位校验、全语言远端版本比对与6h缓存、jdtls/rust-analyzer版本提取、Worktree 守卫与预清理/主仓锁定/去重）
cargo test -p arbiter-index
cargo test -p arbiter-workspace

# 3. arbiter-plugin、arbiter-swarm、arbiter-ctl 与 arbiter-app 校验（模型参数注入/纯模型探测、工作区隔离Prompt路径、phase_tag 路由/时间线快照、30000行缓冲/evicted_lines防漂移/跨折行检索/选词行/清历史/PtyWrite与OSC52、阶段策略/派发防滞留/标题精简、挑刺结论上报/校验快照持久化/Bug 流转与回归沉淀、流程条完成判定、会话创建时间排序、并行看板工作区隔离/seq守卫/报错去重、终端边缘热区滚屏/URL提取与主修饰键链接判定）
cargo test -p arbiter-plugin
cargo test -p arbiter-swarm
cargo check -p arbiter-ctl
cargo test -p arbiter-app

# 4. 桌面应用内置自检（AST/索引/导航回归基线）
cargo run -p arbiter-app -- --self-check

# 5. OpenSpec 规范严格校验
openspec validate async-multi-lsp-and-ide-navigation --strict --no-interactive
```

---

## 2. 分维度自测用例矩阵

### 2.1 死锁根治与异步非阻塞压测

| 用例编号 | 场景与前置条件 | 操作步骤 | 预期可观察结果 |
|---|---|---|---|
| TC-DEADLOCK-01 | 双向 Pipe 防死锁（单测 + 桌面端） | 启动 mock LSP（或真实大型 Java 工程 `jdtls`），在服务端初始化期高频下发 100 次 `workspace/configuration` 与 `client/registerCapability` 请求的同时，客户端持续投递 `didChange` 与 `hover` | Reader 线程响应全部投回 Writer 高优队列，无死锁、无超时卡死，配置应答符合请求 `section` 结构 |
| TC-DEADLOCK-02 | `jdtls` 重负载索引期 UI 零卡顿 | 打开大型 Maven 多模块 Java 项目，触发启动 `jdtls` 进入 `Indexing xx%` 阶段，连续快速点击 UI 按钮、滚动编辑区、切换 Tab 与反复鼠标悬停 | UI 帧率无掉帧卡死，顶部阶段徽章实时从 `启动中` 刷新至 `索引 <title> xx%`，不阻塞在任何互斥锁 |
| TC-DEADLOCK-03 | 低优先级 Hover 满队列丢弃保护 | 人工放慢模拟服务端消费速率，快速连续触发 60 次 Hover 请求紧接 1 次 `Cmd+Click` 定义跳转 | 超过 32 容量上限的 Hover 请求立即 `try_send` 丢弃降级而不阻塞调用方；高优 `definition` 仍被投递至高优队列执行 |
| TC-DEADLOCK-04 | 切工作区 / 关窗异步释放 | `jdtls` 处于 `Indexing` 或阻塞写入状态时点击切换工作区或关闭主窗口 | 主线程立即完成切换/关闭响应，旧进程在后台线程异步完成 `shutdown -> exit -> kill/wait`，系统无残留僵尸或孤儿进程 |

### 2.2 声明式多语言注册表、LRU 池与虚拟只读 URI

| 用例编号 | 场景与前置条件 | 操作步骤 | 预期可观察结果 |
|---|---|---|---|
| TC-POOL-01 | 7 大技术栈探测与 `root_markers` 定位 | 打开独立「LSP 语言服务管理中心」弹窗检查探测列表；在多模块 Go(`go.work`) / Rust(`Cargo.toml`) / Java(`pom.xml`) Worktree 子目录文件启动 LSP | 弹窗正确展示 8 语言条目安装状态与来源分类；`resolve_lsp_root` 定位到当前 Worktree 边界内的最外层合法工程根，不越界到父目录 |
| TC-POOL-02 | Java `jdtls` Lombok 与共享索引调优 | 确认 `~/.arbiter/tools/lombok/lombok.jar`（或 `~/.m2` 存在）且开启 Lombok 与共享索引，启动 Java 工程 `jdtls` | 命令行参数含 `-javaagent:...lombok.jar`、`-Djdt.core.sharedIndexLocation=...` 与确定性 FNV-1a64 `~/.arbiter/cache/jdtls-data/<hash>`；Lombok `@Data`/`@Slf4j` 生成方法可精准跳转 |
| TC-POOL-03 | 并发上限 `max_active_servers=2` LRU 淘汰 | 依次打开同一个工作区内的 Java、TypeScript、Rust 文件并激活各自 LSP | 激活第 3 个语言时池内仅保留最近使用的 2 个实例，最久未用的 Java 实例在后台异步回收，工具栏分别展示各自实时阶段 |
| TC-POOL-04 | Per-Key Single-Flight 与多 Worktree 隔离 | 在 Worktree-A 中对同一文件连续并发调用 5 次按需拉起；再切到同一项目另一分支 Worktree-B 打开同名文件启动 LSP | Worktree-A 仅存在 1 个该语言子进程（`ps` 验证无双份）；Worktree-B 拥有独立的 `repo_root` 会话实例，跳转结果严格位于 Worktree-B 分支内 |
| TC-URI-01 | `jdt://` 与 `jar://` 虚拟只读 Tab 保护 | 在 `Ready` Java 工程中 `Cmd+Click` JDK 类 `String` 与三方库 jar 内类，尝试点击「解锁编辑」或按 `⌘S` 保存，随后点击工具栏「后退 / 前进」 | 通过 `java/classFileContents` 或纯 Rust `flate2` 读取展示源码，Tab 带只读标且「解锁编辑」/保存全部禁止写盘，工具栏前进/后退完整往返于业务源码与虚拟 Tab 之间 |

### 2.3 本地轻索引按需加载与闲置卸载

| 用例编号 | 场景与前置条件 | 操作步骤 | 预期可观察结果 |
|---|---|---|---|
| TC-INDEX-01 | 仅在需要时按需延迟加载 | 打开工作区停留在看板视图，再切到代码视图并开启已 `Ready` 的 LSP | 未进入代码视图或 LSP 已 `Ready` 时，不触发全仓 JSON 加载，`base_indexes` 与 `overlay_indexes` 保持空置 |
| TC-INDEX-02 | 索引期零等待降级 | `jdtls` 刚启动处于 `Starting` / `Indexing` 阶段时立刻对 Java 符号执行 `Cmd+Click` 与 Hover | 0ms 等待 LSP 超时，直接由按需加载的本地轻索引完成跳转与 Hover 摘要返回 |
| TC-INDEX-03 | LSP `Ready` 与 5 分钟闲置内存回收 | 在轻索引已加载后，场景 A：等待外部 LSP 进入 `Ready` 且停止轻索引访问 30s+；场景 B：不启 LSP 静置代码视图 5 分钟+ | 触发自动卸载后 `base_indexes` 与 `overlay_indexes` 清空释放 RAM（可观察进程 RSS 回落），磁盘缓存文件保持完好 |
| TC-INDEX-04 | 后台读引用期间保存不深拷贝 | 启动一次耗时全仓查找引用（后台持 `Arc<ProjectBaseIndex>`），同时在编辑器按 `⌘S` 保存文件 | 文件立即完成保存并发送 `didSave`，UI 主线程无 `Arc::make_mut` 整库深拷贝卡顿 |

### 2.4 IDE 级导航三件套与交互防抖

| 用例编号 | 场景与前置条件 | 操作步骤 | 预期可观察结果 |
|---|---|---|---|
| TC-NAV-01 | Hover 150ms 防抖取消与零 2MB 克隆 | 在大源码文件（1.5MB）快速连续划过 6 个符号，停在最后一个；再打开 2.5MB 文件测试 Hover | 1.5MB 文件 UI 线程无卡顿（无主线程全量 `to_string`），旧 Hover 触发 `$/cancelRequest`，仅最后一个展示；2.5MB 文件直接跳过 Hover |
| TC-NAV-02 | `PendingNavRegistry` 代际号防串台 | 按住 `Cmd` 快速划过有多个实现的接口名 `ServiceA`，立即移到有引用的 `methodB` 并点击 | 通过 `arbiter://nav/<gen>` 准确打开 `methodB` 的内联引用面板，不因竞态串台到 `ServiceA` 候选框；重复点击同一悬停目标仍有效 |
| TC-NAV-03 | 未保存编辑 `didChange` 行列对齐 | 打开文件在顶部插入 5 个空行（不保存），等待 300ms 后对下方符号执行 `Cmd+Click` 或 Hover | 250ms 防抖发送递增 `version` 的 `didChange` 后，LSP 基于最新行号精确返回目标，无 5 行偏移错位 |
| TC-NAV-04 | 内联 Peek 左右分栏与键盘流 | 按 `Alt+F7` 唤起底部内联 Peek，按 `↓` 切换 3 个不同文件命中，点击折叠按钮后再展开，最后按 `Enter` | 右侧实时异步展示命中行 ±15 行高亮上下文（含虚拟 URI），`↑`/`↓` 联动预览，折叠/展开正常，`Enter` 跳转并入导航栈，`Esc` 关闭 |
| TC-NAV-05 | `⌘O` / `⌘⌥O` 全局符号搜索 | 在前端+Java 混合工作区分别按 `⌘O` 输入驼峰缩写 `USvc`、按 `⌘⌥O` 输入方法片段 `calcTotal`，检验 LSP 就绪与未就绪两种场景 | 120ms 防抖响应；`⌘O` 仅列类/接口/类型，`⌘⌥O` 含方法/函数等全部符号；`Enter` 准确跳转，`Esc` 关闭弹窗 |
| TC-NAV-06 | 顶部符号面包屑跟踪与下拉切换 | 在多层嵌套类中上下移动光标跨方法/跨类（停顿 >100ms），点击面包屑上的类节点或方法节点选择同级成员 | 面包屑精确更新为 `仓库 › 文件 › 类 › 方法`；点击层级弹出同级成员列表，选中同级成员立即跳转并记入导航历史 |

### 2.5 异常熔断与存量兼容回归

| 用例编号 | 场景与前置条件 | 操作步骤 | 预期可观察结果 |
|---|---|---|---|
| TC-REG-01 | 外部 LSP 异常退出与 stderr 诊断 | 故意配置一个无效命令或中途 `kill -9` 外部 LSP 进程 | 状态徽章与标题栏 `LSP` 按钮立即反映 `异常` 告警态，独立 LSP 管理中心诊断区展示最近最多 200 行 stderr 输出，跳转零阻塞自动回退 AST 轻索引；修正后点「重启」即恢复 |
| TC-REG-02 | 存量 `java_lsp.json` 迁移回归 | 预置仅含旧版 `~/.arbiter/java_lsp.json`（无 `lsp_servers.toml`），启动应用并打开设置页 | 自动平滑迁移至 `lsp_servers.toml` 生效，原 JDK/jdtls 配置与一键安装/升级/卸载能力完整保留 |
| TC-REG-03 | 存量能力回归 | 测试原有 `⌘P` 文件搜索、`⌘F12` 文件大纲、`⌘U` 父类、`⌘⌥B` 实现、Maven `pom.xml` 导航与 `--self-check` | 所有既有功能及 `cargo run -p arbiter-app -- --self-check` 100% 通过无退化 |

---

### 2.6 独立 LSP 管理中心与 Agent 解耦（v2 新增）

| 用例编号 | 场景与前置条件 | 操作步骤 | 预期可观察结果 |
|---|---|---|---|
| TC-LSPMGMT-01 | 弹窗彻底分离、互斥与 `Esc` 优先关闭链 | 先打开「Agent 与 CLI 工具管理」弹窗检查内容，随后点击标题栏 **LSP** 按钮；触发某语言卸载二次确认条时在底部存在内联 Peek 面板的情况下连续按两次 `Esc` | Agent 弹窗内不再包含多语言 LSP 卡片；点击 **LSP** 按钮自动关闭 Agent 弹窗并打开独立「LSP 语言服务管理中心」；第 1 次 `Esc` 仅取消 `pending_uninstall_lsp` 二次确认条，第 2 次 `Esc` 关闭 LSP 弹窗，底层 Peek 面板不受误关 |
| TC-LSPMGMT-02 | 多入口直达与标题栏实时状态提示 | 在有 2 个活跃实例（且其中 1 个制造 `Error`）时检查标题栏 **LSP** 按钮状态；依次通过标题栏 **LSP** 按钮、应用菜单「LSP 语言服务管理...」及代码视图工具栏徽章下拉菜单「多语言 LSP 设置」打开弹窗 | 标题栏按钮显示 `LSP (2)` 并高亮异常告警态；三个入口均直接打开独立 `show_lsp_settings` 顶级弹窗并支持底部手柄调整尺寸 |
| TC-LSPMGMT-03 | `lsp_task_busy` 与 `cli_task_busy` 隔离及并发防护 | 启动一个 Agent CLI 升级任务占满 `cli_task_busy` 后，在 LSP 管理中心发起 `gopls` 安装；在 `gopls` 安装期间尝试再次点击安装 `intelephense` | `gopls` 安装在独立 `lsp_task_busy` / `lsp_task_log` 通道正常并行执行且日志不与 Agent 串台；第二个并发 LSP 修改操作被明确提示拦截，防止受管目录写入竞争 |

---

### 2.7 全语言托管安装、升级与安全卸载闭环（v2 新增）

| 用例编号 | 场景与前置条件 | 操作步骤 | 预期可观察结果 |
|---|---|---|---|
| TC-INSTALL-01 | 8 语言来源识别、解析优先级与恢复自动探测 | 在本机同时存在系统 `/usr/local/bin/gopls` 与 Arbiter 托管 `~/.arbiter/tools/lsp/go/bin/gopls` 时重探；随后填写自定义命令保存并拉起，最后点击「恢复自动探测」 | 探测清晰标记 `Arbiter 托管` / `Homebrew` / `Rustup` / `系统外部已有` / `未安装`；自定义覆写期间优先使用自定义路径，「恢复自动探测」后严格按 `Arbiter 托管 > 系统 PATH` 解析 |
| TC-INSTALL-02 | macOS/Linux 全语言安装升级（含 Python 降级与 `clangd`）与热生效 | 在 macOS/Linux 验证 `gopls`、`@vtsls/language-server`、`@vue/language-server`、`intelephense`、Python（含无 `npm` 时自动降级 `python3 -m venv` 安装 `basedpyright`）、Rust（`rustup` 或 Release）、C/C++（`clangd` Release + `unzip`/`python3 -m zipfile`）一键安装与升级，随后立即在代码视图打开对应语言文件 | 全部受管二进制隔离安装于 `~/.arbiter/tools/lsp/`，安装完成后自动重探并热更新 `MultiLspConfig` 与 `LspManager`，无需重启 Arbiter 即可拉起对应 LSP 进入 `Ready` |
| TC-INSTALL-03 | 运行中 LSP 升级/卸载先 `stop_lang_async` 停机再清理 | 在代码视图打开 Java（`jdtls` `Ready`）或 Go（`gopls` `Starting`/`Indexing`），切回 LSP 管理中心触发升级或卸载并确认 | 后台任务先行串行 `await stop_lang_async` 彻底停止该语言全部会话并回收子进程句柄，再执行文件覆盖或删除；编辑器无缝回退轻索引兜底，无报错无僵尸进程 |
| TC-INSTALL-04 | 全 8 语言统一二次确认与外部系统路径红线 | 分别点击 Java `jdtls` 与任意托管语言卸载按钮；对被识别为 `系统外部已有`（如 `/usr/bin/clangd` / Xcode CLT）的语言检查卸载按钮与行为 | 全 8 语言（含 Java `jdtls`）均必须先弹出 `pending_uninstall_lsp` 统一确认条（展示语言、来源/目标路径与完整命令）方可执行；外部系统路径严禁自动卸载，仅提示手动清理或切回托管版本 |
| TC-INSTALL-05 | 前置工具链缺失、网络失败与 Windows 引导兜底 | 模拟缺失 `go` 或断网点击安装，或在 Windows 端触发尚未提供原生一键脚本的安装/卸载操作 | 返回结构化中文错误或引导说明，展示完整手动命令预览并提供「在终端运行」兜底按钮，严禁静默失败或遗留半成品损坏目录 |

---

### 2.8 多版本项目运行时适配（v3 新增）

| 用例编号 | 场景与前置条件 | 操作步骤 | 预期可观察结果 |
|---|---|---|---|
| TC-RUNTIME-01 | Java 双层 JDK 解耦与配置式 `java.configuration.runtimes` | 在本机同时存在 JDK 8 与 JDK 21 的环境中打开 LSP 管理中心 Java 卡片：检查「服务运行 JDK（≥21）」区域，随后在「项目运行时 JDK 池」切换自动探测开关并手动添加/覆盖一条 `JavaSE-25`（或 `JavaSE-1.8`）记录保存 | JDK 8 不再可被误选为服务端 `java_home`（不再触发「运行 jdtls 需要 JDK 21+」错误）；`resolve_java_launch_spec` 下发的 `java.configuration.runtimes` 按「手动同主版本优先、唯一 default」正确合并，且修改配置后活跃 Java LSP 自动异步重启生效 |
| TC-RUNTIME-02 | Python `.venv` 自动探测与 `pyrightconfig.json` 尊重 | 分别打开（a）含 `.venv/bin/python` 且无 `pyrightconfig.json` 的 Python 仓库与（b）含显式 `"venvPath"`/`"venv"` 的 `pyrightconfig.json` 仓库 | （a）`resolve_generic_lang_spec` 在 `workspace_configuration` 自动注入 `python.pythonPath` 指向 `.venv`，三方库定义跳转可用；（b）尊重项目 `pyrightconfig.json` 原生设置，不覆盖注入 |

---

### 2.9 终端与看板 UI 精简及去角色化会话选择（v3 新增）

| 用例编号 | 场景与前置条件 | 操作步骤 | 预期可观察结果 |
|---|---|---|---|
| TC-UI-01 | 终端底部栏与看板角色绑定移除及旧工作区兼容 | 加载包含历史 `team_preset` / `role_bindings` / `FollowRole` 的工作区，依次切换「终端」（含多终端场景与右侧抽屉）与「看板」顶部工具栏 | 终端页底部无快捷指令输入栏、右侧抽屉无角色分工条；看板顶栏无「协作设置」按钮，操作按钮精简为纯 `···`（无重复 `Rev N` 文案）；存量工作区加载无反序列化报错 |
| TC-UI-02 | 去角色化会话选择器默认新建 Agent 与展示当前会话标题 | 在看板顶栏、派发弹窗及只读探索下拉检查默认选中项；随后新建并命名/运行标题为「重构多版本 JDK 解析」的在线会话 `@agy-1`，再次选择该会话观察下拉与按钮 | 全处选择器无「跟随角色 (推荐)」，默认显示为「新建会话（当前首选 Agent）」；选定 `@agy-1` 后下拉菜单与按钮文字均优先展示该会话标题（超长截断，tooltip 展示完整标题与 `@agy-1`） |


---

### 2.10 需求变更富文本化、附件粘贴、拍板延续与「② 方案」去重（v4 新增）

| 用例编号 | 场景与前置条件 | 操作步骤 | 预期可观察结果 |
|---|---|---|---|
| TC-AMEND-01 | 会话选择器去冗余后缀、变更弹窗富文本化与 `amend-<ts>` 隔离 | 检查 4 处会话选择器新建项文案与 tooltip；打开「发起需求变更」弹窗切至「分屏」，在新建需求与发起变更弹窗分别插入附件后清空新建需求草稿 | 菜单项统一为 `新建 {Agent} 会话`（无 `（干净上下文）`）；变更弹窗默认 `820×560`、支持语法高亮与三态预览，附件落盘 `amend-<ts>/`，清空新建草稿不误删变更附件 |
| TC-AMEND-02 | Finder 路径、`NSPasteboard` 图片兜底、特殊路径与删附件同步 | （a）Finder 复制带空格/中文名及 `heic` 截图按 `⌘V`；（b）浏览器/微信复制图片按 `⌘V`；（c）复制多行 Rust 代码按 `⌘V`；（d）点击缩略图预览后删除附件标签 | （a）`ExternalPaths` 优先、`heic` 自动转 PNG 且用尖括号 `![name](<path>)` 正确预览；（b）`NSPasteboard` 落盘 PNG 插入；（c）多行代码原样粘贴不误触发图片兜底；（d）缩略图与大图预览正常，删附件同步清除正文引用 |
| TC-AMEND-03 | 两段式探索结论回填、复用会话留空拍板、离线回退与自动清横幅 | 阶段一派发探索生成 `amend-explore-*-summary.md`；场景 A 在探索会话在线时点拍板留空提交；场景 B 关闭探索会话后点拍板；场景 C 外部直接编辑升版 `proposal.md` | 场景 A 自动回填结论并预选 `Existing(target_agent)`，留空一键拍板延续该会话；场景 B 自动回退新建首选 Agent 并携带结论；场景 C 轮询刷新自动移除 `amend_explore` 横幅，且支持手动关闭 |
| TC-DESIGNUI-01 | 「② 方案」单主按钮去重、人工验收不误报并行开发与移除占位条 | 制造需求漂移横幅且存在唯一 `[人工验收]` `Doing` 任务，切入「② 方案」检查顶部横幅与左侧栏 | 全页仅顶部横幅存在 1 个「增量更新方案」主按钮（左侧栏不重复，次级菜单仍可触发全量重生成）；不再误报并行开发黄色警告；左侧无「需求提案 · 已在 ① 需求 维护」占位卡片 |

---

### 2.11 看板 3 主 Tab 流程条、阶段回退、横切交付与独立归档收尾（v4 新增）

| 用例编号 | 场景与前置条件 | 操作步骤 | 预期可观察结果 |
|---|---|---|---|
| TC-FLOW-01 | 3 主 Tab 收敛、48px 顶部 4 步流程条与软门禁跳过挑刺 | 依次切换「① 需求」「② 方案」「③ 任务」与终端右侧抽屉阶段导航；在未执行挑刺审查时直接切往「③ 任务」并展开「流转历史 (N)」 | 顶栏与抽屉仅含 3 主 Tab + 顶栏右侧「交付 (N)」/「归档收尾」；各视图顶部显示 48px 4 步流程条与唯一动态主推进按钮，未挑刺仅弱提示不硬阻断跨步，流转历史默认折叠、展开可见时间线 |
| TC-FLOW-02 | ①/② 非破坏性阶段回退与存量 `FlowRuntimeOverlay` 兼容 | 在 ① 需求取消探索/二次确认恢复基线快照，在 ② 方案撤销同步标脏/清除挑刺标记；加载缺少 `stage_history` 与 `design_critic_reviewed_version` 的旧工作区 JSON | 所有回退均不删除业务代码，流转事件持久化至 `stage_history`；旧工作区 overlay 反序列化零报错 |
| TC-DELIVER-01 | ①/②/③ 横切「阶段交付弹窗」按上下文预选与内嵌本地自检 | 分别在 ① 需求、② 方案、③ 任务点击顶栏「交付 (N)」，在 ③ 任务按波次触发本地自检与分仓提交推送 | 分别自动聚焦 `proposal.md`、方案文档或全量代码改动；③ 任务与交付弹窗内嵌本地自检折叠区，支持多波次自检与提交推送 |
| TC-ARCHIVE-01 | 独立「归档收尾弹窗」隔离终局操作与不可逆物理边界 | 全部任务完成后点击「归档收尾」，分别在执行 OpenSpec 归档前点退回 ③ 任务、以及执行归档/push 后检查回退状态 | 归档前允许退回 ③ 任务继续修改；归档/push/合并/清理 Worktree 等不可逆步骤明确标示外部不可逆边界，不伪造一键回退 |

---

### 2.12 去私有版本头、文档骨架/图表规范与 `opsx-apply-loop` 闭环（v4 新增）

| 用例编号 | 场景与前置条件 | 操作步骤 | 预期可观察结果 |
|---|---|---|---|
| TC-DOC-01 | 去除 `proposal.md` 私有版本头与 `content_sha256` 漂移闭合 | 执行 `arbiter-ctl spec promote` 新建提案与拍板修订；外部编辑器直接修改 `proposal.md` 后运行 `arbiter-ctl spec sync-design`；加载含旧注释头与通用 Markdown `## 变更记录` 表的提案 | 写入文件首行直接为 `# 标题`，无 `<!-- arbiter:proposal-version: ... -->`；`content_sha256` 正确检出漂移并在 `spec sync-design` 闭合；只读兼容旧注释与通用变更表，UI 不再显示「（存量需求默认视作 v1）」 |
| TC-DOC-02 | 无截断透传超长 `config.yaml` / `architecture.md`、固定骨架与原地修订 | 构造 >1200 字符含末尾 `rules:` 的 `openspec/config.yaml` 与 `docs/architecture.md`，分别生成提案定型、阶段规划、一体化规划、增量重算指令及调用 `init_openspec_repo` | 四类指令均完整包含超长 `config.yaml` 与 `docs/architecture.md` 且声明项目规则优先；包含标准章节骨架、条件化 Mermaid 图与原地修订要求；默认 `config.yaml` 含通用图表规则且无特定公司私规 |
| TC-LOOP-01 | `tasks.md` 验证绑定与 `opsx-apply-loop` 质量闭环纪律 | 检查阶段/一体化规划生成的 `tasks.md` 指令与 `prepare_openspec_parallel_apply_dispatch_ex` 输出并运行 `cargo test -p arbiter-plugin` | `tasks.md` 要求绑定路径/`design.md` 章节/验证方式；并行实施指令强制机器校验先于语义复核、独立只读 Reviewer 复核禁止 Fixer 自证关闭、5 轮上限及同问题连败 2 次熔断，单测全绿 |

---

### 2.13 技术方案阶段 Worktree 仓库范围诊断与动态增减闭环（v5 新增）

| 用例编号 | 场景与前置条件 | 操作步骤 | 预期可观察结果 |
|---|---|---|---|
| TC-REPO-01 | 规划前本地静态预检（非 Worktree 零回归 + 0 业务仓阻断 + 精确词边界防误报） | （a）在普通物理/虚拟工作区点击「一键生成方案」；（b）在 0 业务仓 Worktree 点击「一键生成方案」；（c）存在未挂载短名仓 `ui`、参考仓 `ref-lib` 与常规仓 `api`，在 `proposal.md` 的 `## 非目标` 写入 `api`，正文写入 `rapid`、`src/ui/main.rs`、`com.foo.api` 与 `ref-lib` 后点击生成，再在正文显式写 `` `ui` `` 与 `api` 点击生成 | （a）普通工作区零阻断正常派发；（b）0 业务仓 Worktree 立即阻断并展开「调整子仓」面板；（c）仅含 `rapid`/`src/ui/main.rs`/`com.foo.api`/`ref-lib`/非目标段落时不误报；正文显式写 `` `ui` `` / `api` 时弹出绑定当前 `ws_id` 的轻量确认条支持补挂或忽略（切换工作区不串台） |
| TC-REPO-02 | 默认自动补充（含 `ref_repos` 升级）、主仓防劫持与无死锁一键撤销 | 保持 `auto_mount_missing_repos = true`，原单仓 `z-service`（`primary_repo = None`）并将辅仓 `a-common` 置入 `ref_repos`；派发规划后 AI 调用 `arbiter-ctl repo add a-common` 与 `repo suggest --kind auto-mounted`；随后分别测试「刚自动同步完 `proposal.md` 时点撤销移除」与「已生成 `design.md` 后点撤销移除」 | `a-common` 挂载后从 `ref_repos` 自动去重、`primary_repo` 锁定为 `z-service` 不被字母序 `a-common` 劫持、`overall-design.md` 落于 `z-service`；`proposal.md` 同步且不触发 `RemoveGuardError` 可直接无死锁撤销；含 `design.md` 时弹窗二次确认后随同清理变更目录安全撤销 |
| TC-REPO-03 | 手动确认模式多条暂停建议、转参考续跑与状态条不误显 | 在「② 方案」关闭 `auto_mount_missing_repos`，AI 在 Phase 1 上报两条 `arbiter-ctl repo suggest <repo> --kind missing --pause` 后暂停；检查流程条按钮状态，依次对第 1 条点「设为只读参考」、对第 2 条点「一键挂载」（或测试离线回退） | 暂停期未写入半残方案文件且流程条不误显「标记已同步」；第 1 条设为参考时不提前续跑；第 2 条决策完成后先同步 `proposal.md` 并按最新全量仓重生成指令文件，随后发回在线原探索会话（离线自动回退新建首选 Agent）恢复续跑 |
| TC-REPO-04 | 多勾选仓人工三选一决策与「② 方案」涉及仓库卡片 | 挂载一个本次完全无需改动的业务仓（含已同步 `proposal.md`），AI 上报 `arbiter-ctl repo suggest <repo> --kind redundant --reason "..."`；检查「② 方案」左侧栏卡片并测试「移除 Worktree」「转为只读参考仓」「保持不变」 | AI 未自动删除或强删多余仓（未知仓与 SpecHub 建议被拦截）；「涉及仓库」紧凑卡片仅在 Worktree 工作区常驻展示；三种操作均不被自动同步 `proposal.md` 误拦截，分别准确完成卸载、卸载+加入 `ref_repos` 或收敛为 `Dismissed` |
| TC-REPO-05 | 底层安全守卫、无锁异步防卡死与清理编辑器残余状态 | （a）尝试用 `force = true` 卸载 `is_spec_hub` 需求总仓、非强制卸载最后业务仓及含业务改动的脏目录（对比整 Worktree 删除）；（b）打开被移除仓文件 Tab 并激活 LSP 就绪后分别通过 UI 与 `arbiter-ctl repo remove` 移除该仓 | （a）`is_spec_hub` 即使传 `force = true` 仍被拦截，脏改动抛 `RemoveGuardError`，整工作区删除正常清理；（b）`handle_repo_add/remove` 不持 `store` 锁执行 git I/O，UI 渲染全程零卡顿，卸载前通过 `before_repo_remove`/`stop_repo_async` 停掉 LSP（不误伤同前缀目录），完成后已移除仓 Tab/展开状态清空、终端提示词与快照/overlay/Git diff 同步刷新 |

---

### 2.14 白盒阶段协同策略、会话身份双向对齐与看板状态瘦身（v7 新增）

| 用例编号 | 场景与前置条件 | 操作步骤 | 预期可观察结果 |
|---|---|---|---|
| TC-COLLAB-01 | 阶段槽位双层策略、单次微调与预检透传 | 在「Agent 管理」弹窗配置全局默认 3 槽位（`planning`/`critic`/`implement`），在某工作区顶栏轻量 Popover 覆写 `critic` 槽位后点「恢复默认」；随后在主推进按钮旁点击 `▾` 临时选择其他会话/模型并触发一次命中 v5 本地静态预检确认条的派发后再点继续 | 全局默认持久化至 `~/.arbiter/stage_agent_routes.json`，工作区覆写持久化至 `spec_flow.json`（兼容旧工作区）；恢复后继承全局默认；主按钮旁展示截断落点摘要与完整 Tooltip，通过 `▾` 单次切换仅本次生效（`PlanPrecheckPrompt` 继续后仍保留覆写）且不改写持久化策略 |
| TC-COLLAB-02 | CLI 模型参数注入（含去重）与本机默认探测 | 对声明 `model_flag` 的 `codex`（含 `resume` 子命令，且构造 `default_args` 已含 `--model`/`-m` 及 `--model=...` 的配置）与未声明 `model_flag` 的自定义 CLI 配置阶段模型；验证存量 TOML 自动回填及 `detect_native_default_model("claude")` | `codex` 参数自动去重替换既有 `--model`/`-m`，唯一 `--model <M>` 位于 `default_args` 后、`resume` 前并记录至终端与 `PeerInfo`；存量 TOML 在加载时自动回填内置 `model_flag`；未声明 `model_flag` 的 CLI 禁用模型覆写且不传未知参数；`detect_native_default_model` 返回纯模型名无域名混入且命中短缓存 |
| TC-COLLAB-03 | 后端 `phase_tag` 智能路由、协议文本输出与重启恢复 | 在仅配置全局 `stage_agent_routes.json`（工作区未覆写）下，存在 `@agy-1`（`planning`）、`@agy-2`（`critic`）、`@agy-3`（`implement`）在线终端，触发 `TaskAdd` 自动派发、任务提交/打回/变更通知/方案挑刺/检查修复、切换双屏布局、执行 `arbiter-ctl peers`/`spec status` 并重启恢复终端 | 9 处后端流转与双屏配对按 `phase_tag` 与有效槽位策略择优匹配（不再读取旧 `role_bindings`）；挑刺指令携带真实规划会话标识；`peers` 与 `spec status` 在人类可读文本行与 JSON 均完整透出 `display_title`、`provider_name`、`model`、`phase_tag`（`spec status` 含有效 `stage_agent_routes`）；重启恢复后终端保留 `model`/`phase_tag` |
| TC-COLLAB-04 | 左侧边栏 `@agent` 展示与 Worktree 紧凑标题（保留单任务标题） | 在 Worktree 工作区与普通物理/虚拟工作区分别自动派发「增量重算」「方案挑刺」及单任务 `#11.1` 会话，在左侧边栏观察选中行、悬停行与 Tooltip | Worktree 10 处阶段级自动标题收敛为紧凑阶段名，单任务会话仍保留 `任务 #11.1 · <任务标题>`，普通/虚拟工作区保留变更短标题；活跃行非悬停/非菜单打开常驻弱化等宽 `@agent_name`（悬停或开菜单让位 `...`）；Tooltip 首行完整展示 `标题 (@agent_name · Provider · 模型)` |
| TC-COLLAB-05 | 交接消息、回执、入队快照与时间线双向对齐及聚焦 | `@agy-6`（`增量重算`）执行 `arbiter-ctl send @agy-7 "..."`（`方案挑刺`），测试空闲即时投递、忙时入队且 `@agy-6` 在出队前提前退出、关闭 `@agy-7` 后的历史时间线及在线点击时间线 | 即时与出队注入消息头均展示 `[来自 增量重算 (@agy-6 · ...)]`，`flush_inbox` 补写带可读快照的 `"delivered"` 时间线，即时/入队回执均携带可读标题与 Provider/模型；时间线持久化 `from_label`/`to_label` 快照，退出后不变裸 ID；在线条目点击直接聚焦对应终端 |
| TC-COLLAB-06 | 活跃派发态唯一收口与 3 处滞留/防误清状态机修复 | 触发 `critic`（测试同版本二次挑刺与确认通过）、`apply`（含未勾选 `[人工验收]` 任务）与 `proposal_finalize`（测试修订已有 `proposal.md` 与纯 `Idle` 超 15s 无 `Busy` 跳变）派发态，观察派发初期短暂 `Idle`、进入 `Busy` 回 `Idle` 及跨 Tab 切换 | 顶栏 2 漂浮胶囊与「② 方案」左侧 2 大框彻底移除，仅在 4 步流程条节点（点击跳终端 + `×` 关闭）与跨 Tab 6px 状态点展示；`state.rs:12445/12803/13952` 均真实写入 `proposal_finalize` 不瞬清；同版本二次挑刺不被历史确认版本误清，确认挑刺立即清态；轮询主动驱动 15s 冷却期使纯 `Idle` 场景与经历 `Busy` 回 `Idle` 场景均可靠自动清除 |
| TC-COLLAB-07 | 冗余黄色警告与重复操作按钮清理 | 存在活跃并行开发时查看「② 方案」「③ 任务」、终端右侧抽屉，最后点击「全量重新生成」打开确认弹窗 | 「② 方案」左侧栏、「③ 任务」顶部与终端抽屉不再堆叠常驻黄色并行开发警告；「② 方案」右侧挑刺按钮与「③ 任务」筛选栏并行开发按钮已移除；抽屉派发条支持可读标题/点击跳转/`×` 结束；仅「全量重新生成」二次确认弹窗按需高亮并行开发保护提示且文案已对齐「增量更新方案」 |

### 2.15 流程条完成闭环、测试缺陷归因分流与会话排序稳定（v8 新增）

| 用例编号 | 场景与前置条件 | 操作步骤 | 预期可观察结果 |
|---|---|---|---|
| TC-V8-01 | 挑刺结论上报 | 已派发方案挑刺，挑刺 Agent 执行 `arbiter-ctl spec critic pass "结论"`；再次挑刺后执行 `arbiter-ctl spec critic block "结论"`；另测节点内联「✓ 标记通过」 | `pass` 后「② 方案」第 3 步显示完成与「已通过」并清除挑刺派发态；`block` 显示「挑刺阻塞」且不算完成；内联标记通过可人工兜底或推翻 |
| TC-V8-02 | 校验结果持久化 | 在 UI 或通过 AI 侧 `arbiter-ctl spec validate` 完成规范校验后重启 Arbiter，再修改 `design.md` | 重启后校验副徽标（通过 / 失败）保留；方案文档内容变化后显示「已过期」；AI 侧校验结果回流看板 |
| TC-V8-03 | 「已跳过」真实化 | 已有任务开始执行，分别构造：已派发挑刺未上报结论 / 从未挑刺 / 显式选择跳过挑刺 | 分别显示「已挑刺·待确认」/「未审查」/「已跳过」；任务开始后第 3 步仍保留补标与重新挑刺入口，需求或方案版本升级后挑刺确认自动失效 |
| TC-V8-04 | ③ 任务流程条判定 | 仅剩 `[人工验收]` 任务进行中，其余任务完成且自检通过；再令全部任务完成且无待交付仓库（或已归档） | 「并发实施」与「自检与独立审查」显示完成，人工验收以「验收中 N」展示；第 4 步显示完成；存在未通过自检项或审查队列非空时第 3 步不显示完成 |
| TC-V8-05 | Bug 提报与归因确认 | 在「③ 任务」点击「提 Bug」填写信息并粘贴截图，或执行 `arbiter-ctl spec bug add`；AI 执行 `spec bug triage` 上报建议 | 生成 `bugs/BUG-N.md`，附件落盘独立 `bug-<ts>/` 目录（与 `disc-`/`amend-` 隔离）；用户确认前 Bug 处于「待归因」且无法派发修复 |
| TC-V8-06 | 四类分流 | 用户分别确认为实现缺陷 / 方案缺陷（同轮多个）/ 需求缺陷 / 非缺陷 | 实现缺陷在「Bug 修复（测试反馈）」分组生成 `[Bug][Px]` 任务；多个方案缺陷合并为一次增量修订 `design.md` / `specs/` / `tasks.md` 后生成修复任务且挑刺确认失效；需求缺陷进入两段式需求变更；非缺陷填写原因关闭 |
| TC-V8-07 | 修复中 escalate | 修复 Agent 发现需要偏离现有方案，执行 `arbiter-ctl spec bug escalate <id> --reason "..."` | Bug 升级为已确认方案缺陷并回到「② 方案」显示「待修订（Bug N）」，代码未绕过方案被修改 |
| TC-V8-08 | 验证与回归沉淀 | 修复任务进入审查后，提报人分别点击「验证不通过」与「验证通过」 | 不通过附原因打回且审查轮次 +1；通过后任务完成、Bug 关闭，并向 `test-plan.md`「Bug 回归用例（测试反馈）」追加回归用例；已完成原任务勾选状态不变 |
| TC-V8-09 | Bug 计数与归档软提示 | 存在待归因 / 修复中 / 待验证 Bug，打开流程条、阶段交付弹窗与归档收尾 | 「③ 任务」与交付弹窗展示对应计数，「② 方案」展示「待修订（Bug N）」；归档收尾软提示未关闭 Bug，但允许继续 |
| TC-V8-10 | 会话排序稳定 | 依次新建 3 个会话后重启 Arbiter，再退出并重新启动其中一个会话；另加载不含创建时间的存量 `terminals.json` | 新建时最新会话在最上方；重启后顺序不变；重新启动的会话保持原位置；存量会话按终端序号兜底，会话探测不受影响 |

### 2.16 统一环境 PATH 探测、LSP 远端版本检测与管理中心重构，及多需求并行看板拍板工作区隔离（v9 新增）

| 用例编号 | 场景与前置条件 | 操作步骤 | 预期可观察结果 |
|---|---|---|---|
| TC-V9-01 | GUI 启动探测本机 `npm` 与 Node 系 LSP 运行期继承 | 在 `node`/`npm` 安装于 `/Library/soft/node/24/bin`（或 nvm/fnm/volta/mise）的 macOS 环境由 GUI 启动 Arbiter；构造含同名不可执行文件的干扰目录并测试 `npm` 前置探测与 Node 系 LSP（`vtsls`/`vue-language-server`）启动 | `PrereqEnv::probe_system` 与版本读取准确识别本机 `npm`（不再误报不存在）；Unix 跳过无 `0o111` 权限的普通文件；Node 系 LSP 运行期子进程继承完整 `PATH` 正常启动；前置检查失败详情不重复打印 `command_preview` |
| TC-V9-02 | 全语言远端版本探测、6h 缓存与精确比对 | 预置或清空 `~/.arbiter/cache/lsp_version_status.json`，打开独立 LSP 管理中心并触发「检查更新」，覆盖 npm/PyPI/Go proxy/GitHub Releases/Eclipse `jdtls` snapshots 与 `rust-analyzer` 日期型 `--version` | 打开弹窗立即渲染本地缓存并在后台异步刷新；`detect_jdtls_version_from_bin` 保留构建时间戳可精确比对 snapshots；`rust-analyzer` 提取括号日期对比 GitHub `tag_name`；单语言网络超时或限流降级为 `latest_version = None`，不误报「已是最新」 |
| TC-V9-03 | 升级按钮显隐与外部/Rustup/非 `jdtls` 后端边界 | 构造 4 类状态：① 托管语言确认已是最新；② 离线查询失败；③ 外部 `/usr/bin/clangd` 且远端有新版；④ `Rustup` 来源 `rust-analyzer` 及 Java 切换至 `intellij_server` | ① 显示弱化 `已是最新` 并隐藏主「升级」按钮（强装收纳在折叠「高级配置」）；② 仅展示本地版本不常驻主「升级」；③ 明确标为「安装托管版 vX.Y.Z」；④ `Rustup` 提示由 `rustup update` 维护，Java 非 `jdtls` 后端抑制 `jdtls` 升级提示；顶栏「一键升级 (K)」仅串行升级托管新版 |
| TC-V9-04 | 独立 LSP 管理中心 3 分段与 Master-Detail 双栏重构 | 打开 LSP 管理中心（`900×640` 可调）依次检查「语言服务 (8)」「运行与诊断 (N)」「调度设置」，在 Java 切换 `jdtls` 与 `intellij_server`，多实例并行时在「运行与诊断」点击切换实例 | 左侧 ~220px 8 语言导航一屏全览启用态/运行点/来源版本/新版角标；右侧移除灰色禁用「外部已有」假按钮与多处重复保存按钮；Java 仅在 `jdtls` 后端渲染 jdtls/JDK≥21/可折叠限高项目 JDK 池/Lombok 区块；有 `Error` 实例时「运行与诊断」带红点且可按实例切换查看 200 行 stderr；「调度设置」一键重探本机 Shell 同步刷新 `arbiter-index` PATH |
| TC-V9-05 | 多工作区 `board_sub_view` 与探索会话选择隔离 | 在工作区 A 停留「③ 任务」，切入尚无记忆且待拍板（`amend_explore` 或无 `proposal.md`）的工作区 B；分别在 A/B 预选不同 `amend_explore_session_choice` 并来回切换 | 首次切入 B 默认落到「① 需求」，切回 A 还原「③ 任务」；A 与 B 的 `amend_explore_session_choice` 各自独立互不覆盖 |
| TC-V9-06 | 快照加载空窗期防误触与 `seq`/归属守卫 | 切入已有 `proposal.md` 的工作区并立即点击进入「看板」（模拟慢速快照返回）；快速在工作区 A/B 间连续切换使旧 `openspec_refresh_seq` / `external_drift_probe_seq` 乱序返回 | `openspec_loading` 期间 `render_stage_stepper` 回退 `cfg` 正确判定 `proposal.md` 存在性、抑制误显「拍板生成 proposal.md」，`render_requirement_subview` 显示加载态而非「尚未加载 OpenSpec 规范目录」；旧工作区或旧 `seq` 回包被丢弃不覆盖当前工作区 |
| TC-V9-07 | 切换清理未提交草稿与拍板弹窗目标强绑定 | 在工作区 A 的变更拍板弹窗或新建需求弹窗输入草稿文字后不提交，直接切换工作区到 B（或切换活跃变更）再打开对应弹窗；随后打开弹窗查看头部并提交 | 切换时原弹窗关闭且 `amend_modal_input` / `board_discovery_input` / `board_quick_slug_input` / `promoting_discovery_id` 等草稿清空不串入 B；弹窗头部明确展示目标工作区与变更徽标，提交严格校验并作用于锁定 `target_ws_id` |
| TC-V9-08 | 异步回调焦点防劫持与工作区私有 Prompt 落盘 | 在工作区 A 发起探索或拍板提交后，在异步回调返回前切到工作区 B；同时并行在 A/B 对同名变更发起探索与拍板 | 回调返回时不越权把用户当前所在的 B 切换到 `Swarm` Tab 或抢夺终端焦点；两段式阶段一与阶段二探索/拍板文件分别落盘至各自 `~/.arbiter/workspaces/{ws_id}/prompts/`，互不覆盖 |

### 2.17 原生终端复制滚屏修复与现代终端能力增强（v11 新增）

| 用例编号 | 场景与前置条件 | 操作步骤 | 预期可观察结果 |
|---|---|---|---|
| TC-V11-01 | 防首末行误触边缘热区自动滚屏与 `alt_screen` 防空转 | （a）窗口最大化或贴底，终端存在历史时在第 0 行与最底行水平框选文本；（b）按住左键垂直向顶部/底部外侧 padding 带（或偏离起拖行推进边界带/越界）拖动；（c）在 `vim`/`less`（`alt_screen`）拖选 | （a）第 0 行与最底行水平框选绝不误触发 50ms 自动滚屏；（b）进入外侧 padding 带/垂直推进边界带立即渐进加速滚屏并同步扩展 `sel_head`；（c）`alt_screen`（`history_size == 0`）下自动滚屏立即短路不空转 |
| TC-V11-02 | TUI `mouse_mode` 框选 `Capture` 阶段滚轮接管与 `Shift+滚轮` 兜底 | 在开启 `mouse_mode` 的 AI CLI TUI 中存在可回看历史时：（a）左键拖选并在画布内、拖到侧栏文件树或代码编辑器等可滚动兄弟组件上方时滑动滚轮/触控板；（b）非框选态按住 `Shift` 滑动滚轮 | （a）滚轮由 `TerminalView` `DispatchPhase::Capture` 优先接管，不被兄弟滚动区截胡也不转成 PTY 鼠标序列，驱动本地 scrollback 滚屏并更新 `sel_head`；（b）非框选态 `Shift+滚轮` 强制本地滚屏，不发送 PTY 鼠标码 |
| TC-V11-03 | `Shift+左键点击` 跨屏扩选与复制成功反馈 | 在主屏历史某行左键单击设置起点，松手滚屏到另一屏幕位置后按住 `Shift` 左键点击终点，随后按下 `⌘C`（非 macOS 为 `Ctrl+Shift+C`） | 单击不渲染单格高亮但保留锚点，滚屏后 `Shift+点击` 精准选中跨屏起止全部文本；复制成功后剪贴板写入正确内容并弹出轻量 Toast 提示 |
| TC-V11-04 | 右侧可拖拽滚动条、防抢焦与可点击「回到底部」控件 | （a）主屏输出大量历史后点击滚动条轨道空白处并拖动滑块（含拖出画布左右边界）；（b）查看终端最末列字符与右上角「↑ 历史 +N 行 · 回到底部 ↓」按钮并点击；（c）切入 `alt_screen` | （a）点击轨道精准跳至对应历史比例，滑块跨边界拖拽流畅跟手且不冒泡误触发选区；（b）最末列字符与滚动条间留有 `10px` 安全边距不被遮挡，点击右上角悬浮按钮立即滚回底部（`display_offset == 0`）；（c）`alt_screen` 下滚动条隐藏 |
| TC-V11-05 | 30,000 行满缓冲、`ALT_SCREEN`/清屏序列与 `resize` Reflow 防漂移 | （a）主屏输出超过 30,000 行挤出顶部历史期间切入并退出 `vim`（`ALT_SCREEN`）、触发 `CSI 2 J`/`CSI 3 J`/`CSI K`、混合上下滚与 `RIS`；（b）框选与开启搜索后拖拽窗口改变终端列宽 `cols` | （a）切入/退出 `vim`、清线及混合上下滚绝不错误暴涨或漏算 `evicted_lines`，选区高亮与复制文本始终精准匹配或安全夹紧；（b）列宽变化触发 `layout_epoch` 递增，自动清理过期选区并重算搜索命中位置 |
| TC-V11-06 | 搜索栏防抢焦、非 macOS `Ctrl+Shift+F`、双色高亮与分层 `Esc` | （a）非 macOS 下聚焦终端按 `Ctrl+Shift+F`（macOS 按 `⌘F`），用鼠标点击搜索框输入跨折行关键字、切换 `Aa`/`.*`、测非法正则 `[abc` 与 `Enter`/`Shift+Enter` 跳转；（b）在搜索栏开启时再打开一个模态弹窗，连续两次按 `Esc` | （a）非 macOS `Ctrl+Shift+F` 不被当 `0x06` 吞掉，鼠标点击搜索框不被 `swarm_view`/`code_view` 外层容器抢回终端焦点；实时展示 `i / N` 与双色高亮，回底按钮垂直避让；（b）第 1 次 `Esc` 优先关模态弹窗，第 2 次 `Esc` 关搜索栏并回焦 `TerminalView`，绝不向 PTY 发 `0x1b` |
| TC-V11-07 | 双击单字符词/三击单字符行与右键菜单 `Esc` 闭环 | （a）在含单字符词、中文宽字符与软折行长命令行中分别双击词（含单字符词 `x`）及三击逻辑行（含独立单字符行）；（b）保持终端聚焦右键弹出菜单（含窗口右下角边缘点击），随后直接按 `Esc` | （a）`selection_active` 保障单字符词/行均正常高亮并可复制，三击按 `WRAPLINE` 选中完整逻辑行；（b）右键保留选区、防裁切且菜单内部点击不冒泡触发外层聚焦；菜单打开时按 `Esc` 直接关闭菜单，绝不向 PTY 发送 `0x1b` |
| TC-V11-08 | 双阶段 `⌘+点击`/`Ctrl+点击` URL 与本地路径链接（下划线零偏移） | 终端输出 `"https://en.wikipedia.org/wiki/Rust_(programming_language)"`、`[doc](http://[::1]:8080/a,b;c).`、`(src/main.rs:12)` 与 `javascript:alert(1)`，先普通单击再按住主修饰键悬停并点击 | 普通单击绝不误开目标；按住主修饰键悬停 `"https://..."`/`[doc](http://...)` 时剥离前导包裹符后下划线精确紧贴真实 URL 无偏移，括号 URL 与 IPv6 完整打开，`(src/main.rs:12)` 剥括号跳转第 12 行，`javascript:` 不识别 |
| TC-V11-09 | 非 macOS 字号缩放、真清屏、写回线程退出与工作区 OSC 52 隔离 | （a）非 macOS 聚焦终端按 `Ctrl+`/`Ctrl-`/`Ctrl0`（macOS 按 `⌘+` 等）重启验证恢复；（b）主屏执行 `⌘K`；（c）分别在后台未激活工作区 B 与当前可见工作区 A 触发 `OSC 10/11` 与 `OSC 52`，最后退出/`kill()` 终端 | （a）非 macOS `Ctrl-` 等不被吞为 `0x1f`，缩放触发 PTY resize 并在 `~/.arbiter/terminal.json` 跨重启恢复；（b）`⌘K` 清空历史并重绘提示符；（c）`PtyWrite` 无死锁应答且终端退出/`kill()` 后 `PtyWrite` 写回 OS 线程退出零泄漏；后台 B 的 OSC 52 不覆写剪贴板（切入时排空旧缓存），仅活跃可见 A 同步写入 |

## 3. Bug 回归用例（测试反馈）

> 由 Bug 验证通过后自动追加（模板见 `render_bug_regression_case`），纳入下一轮人工验收。

| 用例编号 | 关联 Bug | 场景与前置条件 | 操作步骤 | 预期可观察结果 |
|---|---|---|---|---|
