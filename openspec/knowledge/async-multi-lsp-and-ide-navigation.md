# 多语言异步 LSP 重构、独立 LSP 服务管理与 IDE 级代码导航升级 知识沉淀

| 属性 | 内容 |
|------|------|
| 仓库 | `arbiter` |
| 变更标识 | `async-multi-lsp-and-ide-navigation` |
| 来源分支 | `async-multi-lsp-and-ide-navigation` |
| 归档分支 | `openspec-archive/async-multi-lsp-and-ide-navigation` |
| 归档日期 | 2026-12-06 |
| 归档变更目录 | `openspec/changes/archive/2026-12-06-async-multi-lsp-and-ide-navigation` |
| 关联主规范 | `openspec/specs/agent-collab-transparency-and-naming/spec.md`、`openspec/specs/async-multi-lsp/spec.md`、`openspec/specs/board-stage-workflow-and-delivery/spec.md`、`openspec/specs/ide-code-navigation/spec.md`、`openspec/specs/lazy-index-lifecycle/spec.md`、`openspec/specs/lsp-service-management/spec.md`、`openspec/specs/openspec-doc-standards-and-apply-loop/spec.md`、`openspec/specs/terminal-interaction-and-emulation/spec.md`、`openspec/specs/test-defect-loop/spec.md`、`openspec/specs/workspace-session-ui-simplification/spec.md`、`openspec/specs/worktree-repo-scope-diagnosis/spec.md` |

## 1. 需求背景与目标
### 1. v1 核心背景与卡顿根因
- **外部 LSP 同步锁死问题**：原架构 UI 主线程每帧渲染调用 `app.lsp.active_info()` 争抢 `SingleActiveLsp.inner` 互斥锁，而后台在持锁期间同步读写子进程 `stdin/stdout` 管道，且读线程在回复服务端请求（`workspace/configuration`、`client/registerCapability`、`window/workDoneProgress/create`）时反抢写锁，导致大项目（尤其 Java `jdtls`）启动期发生双向 Pipe 死锁，主窗口彻底卡死。
- **同步等待与线程池阻塞**：定时巡检 `shutdown_if_idle()`、工作区切换 `lsp.shutdown()`、`notify_saved()` 在 UI 线程同步阻塞；`ArbiterDefinitionProvider`/`ArbiterHoverProvider` 缺少防抖与 `$/cancelRequest`，并存在 `pending_nav` 单槽覆盖、未接入 `didChange` 导致编辑漂移、`jdt://`/`jar://` URI 丢弃、主线程重复克隆 2MB 文本等问题。
- **内存与 IDE 体验诉求**：需要脱离外部重型 IDE 实现多语言（Java、Go、C/C++、PHP、TypeScript/JS、Vue、Python、Rust）精准导航，并按需拉起/LRU 淘汰 LSP 进程、按需加载/闲置释放本地轻索引，同时补齐内联 Peek、全局符号搜索（`⌘O`/`⌘⌥O`）与顶部符号面包屑。

### 2. v2 新增痛点与演进目标（LSP 独立管理 + 全语言安装卸载）
1. **LSP 管理与 Agent 管理耦合在同一个弹窗中**：
   - 当前多语言 LSP 配置卡片（`render_multi_lsp_card`）内嵌在「Agent 与 CLI 工具管理」弹窗（`render_cli_settings_modal`）中，入口隐蔽，弹窗滚动过长；
   - 两类领域职责截然不同（AI Agent CLI 工具管理 vs 代码语言服务器运行时与会话池管理），目前共享 `cli_task_busy`/`cli_task_log` 等任务状态通道，容易相互阻塞与混淆。
2. **除 Java 外的其余 7 项语言服务缺少一站式安装、升级与卸载闭环**：
   - 目前仅 Java 提供 `JDK 21` 与 `jdtls` 的托管安装、升级、卸载及路径覆写；Go、C/C++、PHP、TypeScript/JS、Vue、Python、Rust 等仅支持本机环境探测和手动填写自定义命令，非熟练用户配置门槛高、清理维护困难。

…(已截断)

## 2. 本仓实际实现变更
### 提交记录
- 2572fab feat(arbiter): 阶段交付 - 多语言异步 LSP 重构、独立 LSP 服务管理与 IDE 级代码导航升级- 1.1 [本仓开发] 在 `Cargo.toml`（`[workspace.dependencies]`）引入 `async-channel = "2"`、`futures-lite = "2"`、`smol = "2"`、`flate2 = "1"`，并在 `crates/arbiter-index/Cargo.toml` 引入 `toml`、`async-channel`、`futures-lite`、`smol` 与 `flate2`，确保工作区依赖锁定 `Cargo.lock` 已有版本无冲突。- 1.2 [本仓开发] 新建 `crates/arbiter-index/src/lsp_uri.rs`：定义 `LspTargetUri`（`File` / `Jdt` / `Jar`）与 `LspLocationHit` 扩展字段，实现 `parse_lsp_uri`、`path_to_uri_string`、`uri_string_to_path`、基于 `flate2` 的纯 Rust `read_jar_entry`（含路径穿越防护与 4MB 解压上限）、UTF-16 <-> 1-based 字符列双向转换及 `parse_location_hits` / `resolve_hit_char_columns`，并补充单元测试。- 1.3 [本仓开发] 新建 `crates/arbiter-index/src/lsp_registry.rs`：实现 7 大技术栈声明式注册表（Java / Go / C++ / PHP / 前端 TS+JS+Vue / Python / Rust）、Java 4 后端预设（`jdtls` 自动挂 Lombok `-javaagent` + 全局共享索引 + FNV-1a64 稳定数据目录 + 关 autobuild + 开 maven downloadSources、`java-analyzer`/`lathe`、`intellij-server`、`custom`）、`~/.arbiter/lsp_servers.toml` 读写与存量 `java_lsp.json` 自动平滑迁移、`resolve_lsp_root` 工作区边界内向上聚合根定位及 `probe_all_lsp_languages` 全语言本机探测（含 `lombok.jar` 探测），并补充单元测试。- 2.1 [本仓开发] 新建 `crates/arbiter-index/src/lsp_client.rs`：实现 `AsyncLspClient`（零锁原子状态快照 `LspPhase` / `LspStatusSnapshot`、Writer 线程 + 256/32 优先级有界队列、Reader 线程投回 Writer 回复 `workspace/configuration` / `client/registerCapability` / `window/workDoneProgress/create` 并跟踪 `$/progress` 与 `language/status`、Stderr 线程 200 行环形缓冲、纯异步请求 + `PendingRequestGuard` `$/cancelRequest` 取消、Ready 态连续 5 次超时熔断、`didOpen`/`didChange`/`didSave`/`didClose`/`references`/`documentSymbol`/`workspace/symbol`/`java/classFileContents` 全协议能力及全异步 `shutdown -> exit -> try_wait -> kill/wait` 进程回收），编写基于 mock stdio 脚本的死锁防护/取消/进度单元测试。- 2.2 [本仓开发] 新建 `crates/arbiter-index/src/lsp_manager.rs` 并更新 `crates/arbiter-index/src/lsp_bridge.rs` 与 `src/lib.rs`：实现以 `LspKey { repo_root, lang_id }` 为键的 `LspManager`（默认 `max_active_servers = 2` 按 LRU 异步驱逐、10 分钟闲置异步回收、per-key single-flight 防并发启动孤儿进程、`ready_client_for_file` / `active_client_for_file` / `status_for_file` / `shutdown_all_async`），保留 `lsp_bridge.rs` 既有 JDK/jdtls 安装探测 API 及兼容导出并暴露全部异步多语言符号，补充池化淘汰与并发启动单元测试。
- e3af566 feat(swarm,app): v11 terminal scroll/selection fixes, search bar, context menu, zoom and OSC 52 isolation
- 09d2eb4 feat(index,plugin,app): v9 unified shell PATH probe, LSP remote version check/UI refactor and multi-workspace board isolation
- 1c44c30 feat(plugin,swarm,ctl,app): v8 stage flow completion loop, test defect triage/regression loop and stable session ordering
- 5bfb153 feat(plugin,swarm,ctl,app): v7 whitebox stage routing, bidirectional session identity and board state slimming
- 12bf2db docs(design): 同步方案与任务 - 多语言异步 LSP 重构、独立 LSP 服务管理与 IDE 级代码导航升级
- 60572de feat(workspace,index,plugin,swarm,ctl,app): v5 worktree repo scope diagnosis and dynamic repo add/remove loop
- f747893 feat(app,plugin,swarm): v4 board 3-tab stage workflow, rich amend editor, delivery/archive modals and openspec standards
- 680a463 feat(index,app): add multi-version Java/Python runtime config and simplify terminal/board session UI
- bfcb181 feat(index,app): decouple standalone LSP service center and add 8-language installer
- e39078f feat(index,app): async multi-LSP duplex client, lazy light index and IDE navigation suite

### 核心改动文件清单
```text
M	Cargo.lock
M	Cargo.toml
M	crates/arbiter-app/src/board_view.rs
M	crates/arbiter-app/src/code_view.rs
A	crates/arbiter-app/src/inline_peek.rs
A	crates/arbiter-app/src/light_index.rs
A	crates/arbiter-app/src/lsp_ui.rs
M	crates/arbiter-app/src/main.rs
M	crates/arbiter-app/src/modals.rs
A	crates/arbiter-app/src/nav_providers.rs
M	crates/arbiter-app/src/state.rs
M	crates/arbiter-app/src/swarm_view.rs
A	crates/arbiter-app/src/symbol_nav.rs
M	crates/arbiter-app/src/terminal_view.rs
M	crates/arbiter-app/src/ui_tokens.rs
M	crates/arbiter-app/src/workspace_rail.rs
M	crates/arbiter-ctl/src/main.rs
M	crates/arbiter-index/Cargo.toml
M	crates/arbiter-index/src/lib.rs
M	crates/arbiter-index/src/lsp_bridge.rs
A	crates/arbiter-index/src/lsp_client.rs
A	crates/arbiter-index/src/lsp_installer.rs
A	crates/arbiter-index/src/lsp_manager.rs
A	crates/arbiter-index/src/lsp_registry.rs
A	crates/arbiter-index/src/lsp_uri.rs
M	crates/arbiter-plugin/src/lib.rs
M	crates/arbiter-plugin/src/openspec.rs
M	crates/arbiter-plugin/src/provider.rs
M	crates/arbiter-plugin/src/usage.rs
M	crates/arbiter-swarm/src/flow.rs
M	crates/arbiter-swarm/src/hub.rs
M	crates/arbiter-swarm/src/lib.rs
M	crates/arbiter-swarm/src/protocol.rs
M	crates/arbiter-swarm/src/terminal.rs
M	crates/arbiter-workspace/src/lib.rs
M	crates/arbiter-workspace/src/store.rs
M	crates/arbiter-workspace/src/worktree_ops.rs
```

<details><summary>变更统计</summary>

```text
Cargo.lock                                   |     5 +
Cargo.toml                                   |     4 +
crates/arbiter-app/src/board_view.rs         | 14699 ++++++++------
crates/arbiter-app/src/code_view.rs          |   664 +-
crates/arbiter-app/src/inline_peek.rs        |  1472 ++
crates/arbiter-app/src/light_index.rs        |   234 +
crates/arbiter-app/src/lsp_ui.rs             |  4286 +++++
crates/arbiter-app/src/main.rs               |   364 +-
crates/arbiter-app/src/modals.rs             |  4659 ++++-
crates/arbiter-app/src/nav_providers.rs      |  1550 ++
crates/arbiter-app/src/state.rs              | 25532 ++++++++++++++++---------
crates/arbiter-app/src/swarm_view.rs         |   648 +-
crates/arbiter-app/src/symbol_nav.rs         |  1984 ++
crates/arbiter-app/src/terminal_view.rs      |  2416 ++-
crates/arbiter-app/src/ui_tokens.rs          |    34 +
crates/arbiter-app/src/workspace_rail.rs     |    73 +-
crates/arbiter-ctl/src/main.rs               |   480 +-
crates/arbiter-index/Cargo.toml              |     5 +
crates/arbiter-index/src/lib.rs              |    29 +-
crates/arbiter-index/src/lsp_bridge.rs       |   464 +-
crates/arbiter-index/src/lsp_client.rs       |  2793 +++
crates/arbiter-index/src/lsp_installer.rs    |  2874 +++
crates/arbiter-index/src/lsp_manager.rs      |  1565 ++
crates/arbiter-index/src/lsp_registry.rs     |  3291 ++++
crates/arbiter-index/src/lsp_uri.rs          |   914 +
crates/arbiter-plugin/src/lib.rs             |    42 +-
crates/arbiter-plugin/src/openspec.rs        |  1786 +-
crates/arbiter-plugin/src/provider.rs        |   483 +-
crates/arbiter-plugin/src/usage.rs           |   313 +-
crates/arbiter-swarm/src/flow.rs             |   576 +-
crates/arbiter-swarm/src/hub.rs              |  6543 +++++--
crates/arbiter-swarm/src/lib.rs              |    22 +-
crates/arbiter-swarm/src/protocol.rs         |    50 +
crates/arbiter-swarm/src/terminal.rs         |  1851 +-
crates/arbiter-workspace/src/lib.rs          |     7 +-
crates/arbiter-workspace/src/store.rs        |   205 +
crates/arbiter-workspace/src/worktree_ops.rs |   525 +-
37 files changed, 64565 insertions(+), 18877 deletions(-)
```
</details>

## 3. 技术方案与架构要点
### 本仓技术方案 (`design.md`)
当前 Arbiter 在代码视图挂载外部 LSP（尤其是 Java `jdtls`）后会出现主窗口彻底卡死、交互串台与内存高企，结合 `arbiter-index` 与 `arbiter-app` 源码实锤根因如下：

1. **UI 主线程每帧抢锁 + 后台持锁同步 IO = 主窗口死锁**
   - UI 渲染每帧调用 `app.lsp.active_info()`（`crates/arbiter-app/src/code_view.rs:575`），内部调用 `SingleActiveLsp::is_attached()`（`crates/arbiter-index/src/lsp_bridge.rs:105-119`）阻塞争抢 `SingleActiveLsp.inner` 互斥锁。
   - 后台 `SingleActiveLsp::send_doc_request`（`lsp_bridge.rs:462-495`）在持有 `inner.lock()` 期间同步执行 `std::fs::read_to_string(file)` 与 `write_lsp_notification(&sess.writer, "textDocument/didOpen", ...)` 写子进程 `stdin`。一旦子进程启动期消费慢导致 OS `stdin` 管道缓冲区写满，后台阻塞在 `inner` 锁内，UI 主线程随即在下一帧永久卡死于 `inner.lock()`。
2. **Reader 线程反抢 Writer 锁 = 经典双向 Pipe 死锁**
   - `spawn_lsp_reader_thread`（`lsp_bridge.rs:532-557`）在读取 `stdout` 遇到服务端发起的请求（如 `jdtls` 初始化期密集下发的 `workspace/configuration`、`client/registerCapability`、`window/workDoneProgress/create`）时，直接在读线程内调用 `write_raw_fram
…(已截断)

## 4. 任务与验收沉淀
- 任务完成度：47/47
- [x] 1.1 [本仓开发] 在 `Cargo.toml`（`[workspace.dependencies]`）引入 `async-channel = "2"`、`futures-lite = "2"`、`smol = "2"`、`flate2 = "1"`，并在 `crates/arbiter-index/Cargo.toml` 引入 `toml`、`async-channel`、`futures-lite`、`smol` 与 `flate2`，确保工作区依赖锁定 `Cargo.lock` 已有版本无冲突。
- [x] 1.2 [本仓开发] 新建 `crates/arbiter-index/src/lsp_uri.rs`：定义 `LspTargetUri`（`File` / `Jdt` / `Jar`）与 `LspLocationHit` 扩展字段，实现 `parse_lsp_uri`、`path_to_uri_string`、`uri_string_to_path`、基于 `flate2` 的纯 Rust `read_jar_entry`（含路径穿越防护与 4MB 解压上限）、UTF-16 <-> 1-based 字符列双向转换及 `parse_location_hits` / `resolve_hit_char_columns`，并补充单元测试。
- [x] 1.3 [本仓开发] 新建 `crates/arbiter-index/src/lsp_registry.rs`：实现 7 大技术栈声明式注册表（Java / Go / C++ / PHP / 前端 TS+JS+Vue / Python / Rust）、Java 4 后端预设（`jdtls` 自动挂 Lombok `-javaagent` + 全局共享索引 + FNV-1a64 稳定数据目录 + 关 autobuild + 开 maven downloadSources、`java-analyzer`/`lathe`、`intellij-server`、`custom`）、`~/.arbiter/lsp_servers.toml` 读写与存量 `java_lsp.json` 自动平滑迁移、`resolve_lsp_root` 工作区边界内向上聚合根定位及 `probe_all_lsp_languages` 全语言本机探测（含 `lombok.jar` 探测），并补充单元测试。
- [x] 2.1 [本仓开发] 新建 `crates/arbiter-index/src/lsp_client.rs`：实现 `AsyncLspClient`（零锁原子状态快照 `LspPhase` / `LspStatusSnapshot`、Writer 线程 + 256/32 优先级有界队列、Reader 线程投回 Writer 回复 `workspace/configuration` / `client/registerCapability` / `window/workDoneProgress/create` 并跟踪 `$/progress` 与 `language/status`、Stderr 线程 200 行环形缓冲、纯异步请求 + `PendingRequestGuard` `$/cancelRequest` 取消、Ready 态连续 5 次超时熔断、`didOpen`/`didChange`/`didSave`/`didClose`/`references`/`documentSymbol`/`workspace/symbol`/`java/classFileContents` 全协议能力及全异步 `shutdown -> exit -> try_wait -> kill/wait` 进程回收），编写基于 mock stdio 脚本的死锁防护/取消/进度单元测试。
- [x] 2.2 [本仓开发] 新建 `crates/arbiter-index/src/lsp_manager.rs` 并更新 `crates/arbiter-index/src/lsp_bridge.rs` 与 `src/lib.rs`：实现以 `LspKey { repo_root, lang_id }` 为键的 `LspManager`（默认 `max_active_servers = 2` 按 LRU 异步驱逐、10 分钟闲置异步回收、per-key single-flight 防并发启动孤儿进程、`ready_client_for_file` / `active_client_for_file` / `status_for_file` / `shutdown_all_async`），保留 `lsp_bridge.rs` 既有 JDK/jdtls 安装探测 API 及兼容导出并暴露全部异步多语言符号，补充池化淘汰与并发启动单元测试。
- [x] 3.1 [本仓开发] 改造 `crates/arbiter-app/src/state.rs` 主体 LSP 集成与文档生命周期：将 `ArbiterApp.lsp` 升级为 `SharedLspManager`，移除主线程一切同步 `shutdown`/`shutdown_if_idle`/`notify_saved`/`is_attached` 阻塞调用；接入完整生命周期（`open_file_at` 异步 `didOpen`、`InputEvent::Change` 250ms 防抖 `didChange`、`save_*` 异步 `didSave`、关闭 Tab/切工作区异步 `didClose`）；扩展 `OpenFileTab.virtual_uri` 与 `NavEntry.virtual_uri` 实现 `jdt://`/`jar://` 只读虚拟 Tab 展示、禁止解锁编辑与禁止落盘，并融入前进/后退导航历史栈。
- [x] 3.2 [本仓开发] 重构 `crates/arbiter-app/src/state.rs` 中的 `ArbiterHoverProvider`、`ArbiterDefinitionProvider` 与 `trigger_code_navigation`：Hover 迁移 `Rope` O(1) 克隆至后台按单行取词并叠加 150ms 防抖与 `AtomicU64` 取消，>2MB 文件跳过；Definition 用 `PendingNavRegistry`（`AtomicU64` 代际号 + `arbiter://nav/<gen>` 上限 64）替换单槽 `pending_nav`；`show_document` 拦截 `jdt://`/`jar://` 打开虚拟只读 Tab；`trigger_code_navigation` 对 `Super` 与 `Usages` 在 `Ready` 时接入 LSP 能力。
- [x] 3.3 [本仓开发] 重构 `crates/arbiter-app/src/state.rs` 本地轻索引按需生命周期：取消启动/切工作区/切 Tab 无条件全量加载，改为仅在代码视图或查询触发且目标语言 LSP 非 `Ready` 时延迟加载；新增 `light_index_last_used_at`，在 LSP `Ready`（超过 30 秒无轻索引查询）或 5 分钟未使用时自动释放 `base_indexes`/`overlay_indexes`；保证 `Starting`/`Indexing` 零等待降级轻索引；修复 `incremental_update_indexed_file` 未加载轻索引时跳过、已加载时避免 UI 主线程 `Arc::make_mut` 深拷贝。
- [x] 4.1 [本仓开发] 升级 `crates/arbiter-app/src/code_view.rs`、`modals.rs` 与 `state.rs` 的状态展示与管理界面：代码视图顶部工具栏改造为实时阶段徽章（`休眠 / 启动中 / 索引 xx% / 就绪 / 异常`）+ 快捷下拉菜单（启停/重启/切 Java 后端/打开设置）；设置弹窗 `render_java_lsp_card` 升级为 `render_multi_lsp_card`，展示 7 语言本机探测、自定义命令编辑、Java 4 后端切换、Lombok 与共享索引开关、保留 JDK/jdtls 一键安装及可展开复制的最近 200 行 stderr 诊断日志区。
- [x] 4.2 [本仓开发] 升级 `crates/arbiter-app/src/code_view.rs`、`state.rs` 与 `main.rs` 的底部内联 Peek 预览面板：将 `peek_references` 升级为可折叠的 `InlinePeekState`（支持 `Definition` / `Implementation` / `Usages`），采用左右分栏 `h_resizable`（左栏命中列表 + 置信度，右栏异步加载本地或虚拟目标文件 ±15 行高亮预览），支持 `↑`/`↓` 切换、`Enter` 跳转入栈、`Esc` 关闭；LSP 就绪时 `Usages` 优先调用 `textDocument/references`。
- [x] 4.3 [本仓开发] 在 `crates/arbiter-app/src/main.rs`、`modals.rs`、`code_view.rs` 与 `state.rs` 实现全局符号搜索（`⌘O` 类/类型/接口 与 `⌘⌥O` 全局符号）与顶部符号面包屑：`⌘O`/`⌘⌥O` 弹窗实现 120ms 防抖、LSP `workspace/symbol` 与轻索引驼峰模糊搜索；编辑器标签栏下方新增 24px 符号面包屑条，通过 `cx.observe(&code_editor)` 监听光标行变化 100ms 防抖刷新（`documentSymbol` 缓存优先，否则 Tree-sitter 大纲），点击层级下拉切换同级成员；顺带清理 `main.rs:671-731` 误粘贴死代码并统一 `Esc` 优先关闭链路。
- [x] 5.1 [本仓开发] 在 `/Users/zhao.zhao/project/self-dev/.worktrees/async-multi-lsp-and-ide-navigation/arbiter` 执行 `cargo check --workspace`、`cargo test -p arbiter-index`、`cargo run -p arbiter-app -- --self-check` 及 `openspec validate async-multi-lsp-and-ide-navigation --strict --no-interactive`，修复全部编译告警、测试失败或校验问题。
- [x] 5.2 [人工验收] 启动 Arbiter 桌面端对照 `test-plan.md` 完成全部场景验收（`jdtls`+Lombok 高压索引不死锁、7 语言探测与 `max_active_servers=2` LRU 淘汰、`jdt://`/`jar://` 只读虚拟 Tab、轻索引 Ready/5min 内存释放、Hover 防抖与代际跳转、内联 Peek ±15 行预览、`⌘O`/`⌘⌥O` 模糊跳转、顶部符号面包屑下拉切换及异常熔断恢复）。
- [x] 6.1 [本仓开发] 在 crates/arbiter-index（新建 src/lsp_installer.rs 并更新 src/lsp_registry.rs、src/lsp_manager.rs、src/lib.rs）实现全 8 语言受管隔离目录规范（~/.arbiter/tools/lsp/{go/bin,node/node_modules/.bin,python/bin,rust/bin,clangd/bin} 及 Java ~/.arbiter/tools/{jdtls,jdk/temurin-21}）、LspInstallSource（Arbiter 托管/Homebrew/Rustup/系统外部已有/未安装）与 can_uninstall 识别、严格按「自定义覆写 > Arbiter 托管 > 系统 PATH」的 resolve_launch_spec/probe_all_lsp_languages 解析（兼容 Windows .exe）、全 8 语言安装/升级/安全卸载规划器（含 Python npm->venv 降级、Rust rustup/Release、C/C++ clangd Release + unzip/python3-zipfile、外部系统路径卸载红线、Windows 结构化中文手动指引）、LspManager::stop_lang_async 按语言异步停机能力及完整单元测试。
- [x] 6.2 [本仓开发] 在 crates/arbiter-app/src/state.rs 实现独立 LSP 管理中心状态机与异步任务调度：新增 show_lsp_settings、lsp_task_busy、lsp_task_log、lsp_last_failed_cmd、pending_uninstall_lsp（全 8 语言统一卸载二次确认，含 Java jdtls）与 lsp_root_markers_inputs，与 cli_task_busy/cli_task_log 彻底隔离且对同一 lsp_task_busy 防并发写竞争；新增 open_lsp_settings 并完善 close_all_modals 互斥关闭；实现统一全语言异步安装/升级/卸载调度，升级与卸载前在后台任务内串行 await stop_lang_async 回收活跃/启动中会话，完成后自动清理失效路径、重探全语言环境并热刷新 MultiLspConfig 与 LspManager::update_config 无需重启立即生效，失败与前置缺失提供完整命令预览与「在终端运行」兜底。
- [x] 6.3 [本仓开发] 在 crates/arbiter-app/src/main.rs、modals.rs 与 lsp_ui.rs 实现独立顶级「LSP 语言服务管理中心」弹窗与全局入口：main.rs 顶部标题栏 Agent 旁新增独立 LSP 按钮（显示 LSP / LSP (N) 及 Error 异常告警态）、应用菜单栏新增 OpenLspSettings（「LSP 语言服务管理...」）并在 Esc 链优先处理 pending_uninstall_lsp 二次确认与 show_lsp_settings 关闭（不误关底层 Peek）；modals.rs::render_modal_overlay 挂载独立 LSP 弹窗；lsp_ui.rs 将多语言卡片升级为带底部调尺寸手柄的独立弹窗 render_lsp_settings_modal，包含顶部全局池调度区、8 语言来源分类/一键安装升级卸载/Java 4 后端与 Lombok 共享索引/自定义命令参数与 Root Markers 及一键恢复自动探测、活跃会话池与可展开复制的 200 行 stderr 诊断区、独立任务日志条与统一卸载二次确认条。
- [x] 7.1 [本仓开发] 改造 crates/arbiter-index/src/lsp_bridge.rs 与 src/lsp_registry.rs：兼容 Windows java.exe 并补充 mise/Linux JVM 扫描；JavaLspConfig 新增 auto_detect_runtimes（默认 true）与 runtimes: Vec<JavaRuntimeConfig>，resolve_java_launch_spec 合并自动探测与手动配置（同主版本手动优先）注入 java.configuration.runtimes；resolve_generic_lang_spec 透传 repo_root，Python 按 .venv/venv/env 与环境变量自动探测注入 python.pythonPath（尊重显式 pyrightconfig.json），补齐单元测试。
- [x] 7.2 [本仓开发] 改造 crates/arbiter-app/src/lsp_ui.rs 与 src/state.rs：LSP 管理中心 Java 卡片拆分为「服务运行 JDK（≥21）」与「项目运行时 JDK 池（自动探测开关 + 生效列表 + 添加目录自动识别主版本/删除/设默认）」，彻底修复误点 JDK 8 覆盖服务 JVM 导致启动失败的 Bug；保存变更后更新 lsp_servers.toml、同步 MultiLspConfig 并后台异步重启活跃 Java LSP 会话。
- [x] 7.3 [本仓开发] 改造 crates/arbiter-app/src/swarm_view.rs、board_view.rs、modals.rs 与 state.rs：移除终端底部指令栏及相关死字段（dispatch_target/dispatch_input/dispatch_message_from_bar）；移除看板顶栏协作设置按钮、重复 Rev 文案与终端右侧抽屉角色分工条（保留 WorkspaceFlowConfig 旧字段反序列化兼容）；全处会话选择器移除「跟随角色」，仅保留已有在线会话与按 Agent 类型新建会话，默认策略改为新建当前首选 Agent 会话，且下拉项与选中按钮均优先展示当前会话 display_title。
- [x] 8.1 [本仓开发] 精简会话下拉文案并补强富文本编辑器图片/文件粘贴与变更弹窗对齐（crates/arbiter-app/src/board_view.rs、modals.rs、code_view.rs、state.rs，对应 design.md §11.1–§11.3）：render_board_session_selector 去掉「（干净上下文）」后缀并精简 hover 提示；amend_modal_input 升级 EditorState 并按 RichBriefTarget 解耦复用 render_rich_brief_editor、弹窗默认尺寸 820×560、独立 amend-<ts> 附件目录隔离与首行 # 清洗；剪贴板 ExternalPaths 优先于 String、macOS NSPasteboard 图片兜底不误伤纯文本、特殊路径尖括号与预览 image_source 统一解码、heic/tiff 转 PNG、多文件换行、删附件清正文引用及缩略图点击大图预览。验证：cargo check -p arbiter-app 及路径编解码/引用清理单元测试通过。
- [x] 8.2 [本仓开发] 修复两段式需求变更「探索 → 拍板」上下文延续与探索横幅自动清理（crates/arbiter-plugin/src/openspec.rs、crates/arbiter-app/src/state.rs、board_view.rs、modals.rs，对应 design.md §11.4）：prepare_openspec_amend_explore_dispatch 约定探索结论草稿文件路径 amend-explore-{change}-rev{rev}-summary.md；OpenSpecDispatchState 记录探索起点版本与摘要；拍板弹窗自动回填探索结论并默认预选在线原探索会话 Existing(target_agent)，目标为在线探索会话时允许正文留空一键拍板，submit_amend_proposal_only 优先发回选定会话（离线回退新建首选 Agent 并携带结论）；刷新检测到 proposal.md 已更新时自动清除 amend_explore 横幅并补充手动关闭按钮。验证：cargo test -p arbiter-plugin 与 cargo check -p arbiter-app 通过。
- [x] 8.3 [本仓开发] 精简「② 方案」视图双主按钮重复、修复并行开发误报并移除左侧冗余提案占位条（crates/arbiter-app/src/board_view.rs、state.rs，对应 design.md §11.5）：顶部 render_unified_drift_banner 展示「增量更新方案」主按钮时左侧栏收口为仅保留次级菜单（含「全量重新生成（需二次确认）」），确保全页至多一个增量更新主按钮；has_active_parallel_dev 排除纯 [人工验收] Doing 任务消除双层黄色告警堆叠；移除左侧工件列表中「需求提案 (proposal) · 已在 ① 需求 维护」不可选占位卡片。验证：cargo check -p arbiter-app 及 has_active_parallel_dev 单测通过。
- [x] 9.1 [本仓开发] 去除 proposal.md 私有版本头写盘并落地固定章节骨架、条件化 Mermaid 图表与 opsx-apply-loop 质量闭环（crates/arbiter-plugin/src/openspec.rs、lib.rs、crates/arbiter-swarm/src/hub.rs、crates/arbiter-app/src/state.rs、board_view.rs，对应 design.md §12.1–§12.3）：移除 state.rs/hub.rs(spec_promote)/openspec.rs 对私有注释头与私有版本块的写盘；parse_proposal_version_header 转为只读兼容旧注释并提取通用 Markdown 变更表；spec_sync_design 与漂移检测统一以 ProposalBaseline.content_sha256 与 FlowRuntimeOverlay.proposal_version 为真相源；board_view.rs 移除存量默认 v1 提示；解除 openspec/config.yaml 1200 字符硬截断并全链路无截断透传 config.yaml 与 docs/architecture.md（项目规则优先）；升级提案/规划/增量重算（原地修订对应章节与图）/并行实施（轻标准节奏、机器校验优先、独立只读 Reviewer 禁止 Fixer 自证关闭、5 轮上限与同问题连续 2 次失败熔断）及 init_openspec_repo 默认 config.yaml 规则。验证：cargo test -p arbiter-plugin 与 cargo test -p arbiter-swarm 全部通过。
- [x] 9.2 [本仓开发] 扩展 FlowRuntimeOverlay 阶段流转持久化与回退/挑刺运行时接口（crates/arbiter-swarm/src/flow.rs、hub.rs、lib.rs，对应 design.md §11.6）：在 FlowRuntimeOverlay 新增 #[serde(default)] 字段 stage_history: Vec<StageFlowEvent>（覆盖推进/回退/跳过/阶段交付）与 design_critic_reviewed_version: Option<u32>；新增 SwarmHub 运行时接口支持记录阶段流转事件、撤销已同步标脏回退「① 对齐需求基线」、设置/清除挑刺审查版本及基线快照恢复，保证存量工作区 overlay 反序列化零冲突。验证：cargo test -p arbiter-swarm 序列化兼容与流转单元测试全部通过。
- [x] 9.3 [本仓开发] 重构看板 3 主 Tab（①需求/②方案/③任务）统一 48px 4 步流程条、横切「阶段交付弹窗」与独立「归档收尾弹窗」（crates/arbiter-app/src/state.rs、board_view.rs、modals.rs、swarm_view.rs、main.rs，对应 design.md §11.6）：BoardSubView 收敛为 Requirement|Design|Tasks，顶栏右侧常驻「交付 (N)」与「归档收尾」入口并同步对齐 swarm_view.rs 抽屉阶段导航；为 ①/②/③ 接入统一 48px render_stage_stepper（状态自动推导、唯一动态主推进按钮 + 次级/回退下拉 + 折叠流转历史、收口探索/漂移横幅、软门禁不硬阻断）；实现 ①/② 非破坏性软回退；在 modals.rs 新增支持 DeliverScope 的横切「阶段交付弹窗」（按阶段上下文自动预选变动与提交模板，③ 任务与交付弹窗内嵌本地自检折叠区并复用 ship_commit_repo/git_ops_modal）与独立「归档收尾弹窗」（隔离归档/知识沉淀/MR/Worktree 清理并显式标示外部不可逆边界），完善 close_all_modals 与 Esc 关闭链。验证：cargo check --workspace 与 cargo run -p arbiter-app -- --self-check 全部通过。
