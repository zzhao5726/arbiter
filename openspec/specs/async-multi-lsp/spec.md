# async-multi-lsp Specification

## Purpose

为 Arbiter 构建真·异步非阻塞的双工多语言 LSP 客户端、声明式 7 大技术栈注册表、按需多活 LRU 会话池及虚拟只读 URI 解析体系，彻底根除 UI 主线程抢锁死锁与双向管道阻塞。

## Requirements

### Requirement: 零锁 UI 状态快照与双工异步 LSP 通道
`AsyncLspClient` MUST 采用读写分离的独立 Actor 通道模型与零锁状态快照机制：UI 主线程读取阶段与状态快照时 SHALL 不获取任何通信互斥锁或执行阻塞操作；Writer 线程 MUST 独占 `stdin` 按高/低优先级有界队列消费（高优容量 256，低优 Hover 容量 32 满即丢）；Reader 线程 MUST 独占 `stdout` 并将服务端请求投回高优队列回复，严禁在读线程内同步写 `stdin`；Stderr 线程 MUST 异步抽干至 200 行环形缓冲；异步请求在取消或超时时 MUST 发送 `$/cancelRequest`，并在 `Ready` 态连续 5 次超时后熔断为 `Error` 并异步回收。

#### Scenario: 服务端高频回调与慢消费不引发双向管道死锁
- **WHEN** `jdtls` 等 LSP 在初始化或大型仓库索引期向客户端密集下发 `workspace/configuration`、`client/registerCapability` 与 `window/workDoneProgress/create` 请求且 `stdin` 消费变慢，同时 UI 主线程每帧读取 LSP 状态徽章
- **THEN** UI 主线程通过零锁原子快照立即返回当前阶段与进度而不发生任何帧阻塞；Reader 线程将配置与注册确认响应异步投递至高优先级 Writer 队列并继续抽干 `stdout`，不发生读写双向死锁

#### Scenario: 低优先级 Hover 拥塞丢弃与高优先级取消熔断
- **WHEN** 后台存在大量积压请求导致低优先级队列满，或某个进行中的请求因新请求到来被取消、或 `Ready` 态下连续 5 次非取消请求超时
- **THEN** 满队列的 Hover 请求立即丢弃不阻塞调用方；被取消或超时的请求自动发送 `$/cancelRequest` 清理服务端计算；连续 5 次超时后实例状态切换为 `Error` 并触发后台异步 `shutdown -> exit -> kill/wait` 进程回收

### Requirement: 完整文档生命周期同步与扩展 LSP 协议能力
LSP 客户端 MUST 完整实现 `textDocument/didOpen` -> 250ms 编辑防抖递增 `version` 的 `textDocument/didChange` -> `textDocument/didSave` -> 关闭 Tab 或切换工作区时的 `textDocument/didClose` -> 全异步 `shutdown` / `exit` 关闭握手闭环；客户端 MUST 在 `initialize` 中声明 `workspaceFolders`、`textDocument.references`、`textDocument.documentSymbol`、`workspace.symbol` 与 `extendedClientCapabilities.classFileContentsSupport`，持续跟踪 `$/progress` 与 `language/status`（含 `ServiceReady`）更新状态快照中的标题与百分比，并在解析服务端返回位置时精确执行 UTF-16 偏移到 1-based 字符列的转换。

#### Scenario: 未保存编辑防抖同步与关闭 Tab 释放文档状态
- **WHEN** 用户打开一个小于等于 2MB 的本地源码文件并连续编辑，随后在 250ms 停顿后触发跳转定义，最后关闭该文件标签页
- **THEN** 客户端依次发送 `didOpen`、仅一次携带最新递增版本号的 `didChange`（使跳转基于最新未保存行列号执行），并在关闭标签页时异步发送 `didClose` 清理服务端打开文档记录

#### Scenario: 实时解析服务端索引进度与就绪切换
- **WHEN** 外部 LSP 在初始化后推送 `$/progress`（`begin` / `report` / `end`）或 `language/status`（`Starting` / `ServiceReady`）通知
- **THEN** 状态快照实时更新为 `Indexing { title, percent }` 并在服务端就绪通知到达后切换为 `Ready`，所有事件更新不经过同步请求等待路径

### Requirement: 声明式多语言注册表与聚合根定位
`lsp_registry` MUST 提供覆盖 Java、Go、C/C++、PHP、前端（TypeScript/JavaScript/Vue）、Python 与 Rust 七大技术栈（8 个语言条目）的声明式预设及 `root_markers` 聚合根向上定位能力（严格限定在当前工作区或参考仓边界内），支持读取与保存 `~/.arbiter/lsp_servers.toml` 用户覆写配置，并自动平滑迁移存量 `~/.arbiter/java_lsp.json`；可执行文件探测与启动解析 MUST 严格按「用户自定义覆写 > Arbiter 受管隔离目录 > 系统 PATH / Homebrew / Rustup / Xcode CLT」顺序执行，并在 Windows 上兼容 `.exe` / `.cmd` 可执行后缀。

#### Scenario: 多语言按工作区边界向上定位聚合根
- **WHEN** 用户在嵌套多模块 Go 或 Rust Worktree 中打开子目录源码文件
- **THEN** `resolve_lsp_root` 仅在当前 Worktree 根边界内向上匹配 `go.work`/`go.mod` 或 `Cargo.toml` 聚合根作为 `repo_root`，不会越界穿透到宿主主仓或父目录

### Requirement: 可插拔 Java 后端与 jdtls 调优配置
Java 技术栈 MUST 支持 `jdtls`（调优版）、`java-analyzer` / `lathe`、`intellij-server` 与 `custom` 四种可插拔后端切换；`jdtls` 调优版 SHALL 自动挂载 `-javaagent:<lombok.jar>`、启用全局共享索引 `-Djdt.core.sharedIndexLocation`、使用确定性 FNV-1a64 路径 `~/.arbiter/cache/jdtls-data/<hash>`、默认关闭 `java.autobuild.enabled` 并开启 `maven.downloadSources`。

#### Scenario: Java jdtls 自动挂载 Lombok 与共享索引并兼容存量配置
- **WHEN** 用户首次在新版中启动且本地仅存在 `~/.arbiter/java_lsp.json`，随后打开包含 `pom.xml` 的 Java 工程触发 `jdtls` 启动
- **THEN** 系统自动把存量 `selected_java_home` 与 `selected_jdtls_bin` 迁移写入 `~/.arbiter/lsp_servers.toml`，以用户选定或探测到的 JDK 21+、Lombok `-javaagent`、共享索引参数及持久化数据目录拉起 `jdtls`

### Requirement: 按需多活 LSP 会话池与 LRU 异步回收
`LspManager` MUST 以 `(repo_root, lang_id)` 为唯一键按需并发管理多语言 LSP 会话（天然隔离不同 Worktree 与分支），默认允许同时存活最多 `max_active_servers = 2` 个实例，并对同一键的并发启动执行 Single-Flight 合并防止重复拉起孤儿进程；当活跃实例数超过上限时 SHALL 按 LRU 策略异步关闭最久未用实例；当实例闲置超过 10 分钟（600 秒）或用户切换工作区、关闭窗口时，MUST 全部在后台异步执行关闭与回收流程；同时 MUST 提供按语言维度的批量异步停机接口（`stop_lang_async` / 逐键 `stop_key`），在升级或卸载对应语言服务前彻底停止该语言全部活跃及启动中会话。

#### Scenario: 前后端混写超出并发上限触发 LRU 异步淘汰
- **WHEN** 在默认上限为 2 的多活池中用户已激活 `Java` 与 `TypeScript` 两个 LSP 实例，随后打开 Rust 文件触发拉起 `rust-analyzer`
- **THEN** 最久未使用的第一个实例立即从活跃池摘除并在后台线程异步完成 `shutdown -> exit` 回收，新 `rust-analyzer` 立即进入 `Starting` 且过程不卡顿 UI

#### Scenario: 同一键并发拉起合并与多 Worktree 分支隔离
- **WHEN** 同一文件短时间内连续触发多次按需拉起，或用户在两个不同的 Worktree 中各自打开同名 Java 文件
- **THEN** 同一 `(repo_root, lang_id)` 仅启动唯一一个外部子进程（杜绝孤儿进程泄漏），而两个不同 Worktree 的 `repo_root` 各自独立绑定互不串台

### Requirement: 虚拟只读 URI 解析与三方库源码展示
系统 MUST 支持解析与加载 `jdt://`（调用活跃 Java LSP 的 `java/classFileContents` 接口获取类文件源码或反编译骨架）与 `jar://`（纯 Rust `flate2` 读取归档内条目，强制校验路径与 4MB 解压上限，不依赖外部 `unzip` 进程）；所有虚拟 URI 目标在编辑器中 MUST 作为只读虚拟 Tab 打开（禁止解锁编辑、禁止写入磁盘或触发增量轻索引更新），并完整写入 `nav_history` 支持前进与后退往返导航。

#### Scenario: 跳转进入 jdt:// 或 jar:// 三方库源码并以只读虚拟 Tab 展示
- **WHEN** 用户在已就绪的 Java 项目中对 JDK 标准库或 Maven 三方依赖类执行跳转定义，服务端返回 `jdt://...` 或 `jar:file:///...!/...` URI
- **THEN** 系统提取虚拟源码内容并以只读虚拟 Tab 展示于编辑器（无法点击「解锁编辑」或保存落盘），并在导航历史中压入该虚拟条目以支持工具栏前进/后退返回业务源码
