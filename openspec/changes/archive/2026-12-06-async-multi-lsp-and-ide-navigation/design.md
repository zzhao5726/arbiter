# 技术方案：多语言异步 LSP 重构、独立 LSP 服务管理与 IDE 级代码导航升级（v11 增量更新）

## 1. 背景与现状卡死根因复盘

当前 Arbiter 在代码视图挂载外部 LSP（尤其是 Java `jdtls`）后会出现主窗口彻底卡死、交互串台与内存高企，结合 `arbiter-index` 与 `arbiter-app` 源码实锤根因如下：

1. **UI 主线程每帧抢锁 + 后台持锁同步 IO = 主窗口死锁**
   - UI 渲染每帧调用 `app.lsp.active_info()`（`crates/arbiter-app/src/code_view.rs:575`），内部调用 `SingleActiveLsp::is_attached()`（`crates/arbiter-index/src/lsp_bridge.rs:105-119`）阻塞争抢 `SingleActiveLsp.inner` 互斥锁。
   - 后台 `SingleActiveLsp::send_doc_request`（`lsp_bridge.rs:462-495`）在持有 `inner.lock()` 期间同步执行 `std::fs::read_to_string(file)` 与 `write_lsp_notification(&sess.writer, "textDocument/didOpen", ...)` 写子进程 `stdin`。一旦子进程启动期消费慢导致 OS `stdin` 管道缓冲区写满，后台阻塞在 `inner` 锁内，UI 主线程随即在下一帧永久卡死于 `inner.lock()`。
2. **Reader 线程反抢 Writer 锁 = 经典双向 Pipe 死锁**
   - `spawn_lsp_reader_thread`（`lsp_bridge.rs:532-557`）在读取 `stdout` 遇到服务端发起的请求（如 `jdtls` 初始化期密集下发的 `workspace/configuration`、`client/registerCapability`、`window/workDoneProgress/create`）时，直接在读线程内调用 `write_raw_frame(&writer, &reply)` 抢 `writer.lock()` 同步写回 `stdin`。
   - 当客户端正在写入大文档或服务端 `stdin` 满、同时服务端在写 `stdout` 等待客户端消费时，Reader 线程阻塞在写 `stdin` 上并停止消费 `stdout`，触发双向 Pipe 永久死锁；且当前对所有服务端请求一律返回 `"result": null`，导致 `workspace/configuration` 等语义失效。
3. **UI 主线程同步关闭进程与文件通知**
   - `crates/arbiter-app/src/state.rs` 在主线程直接调用 `app.lsp.shutdown_if_idle(600)`（`state.rs:2463`）、`self.lsp.shutdown()`（`state.rs:2688,2702,2810,4690,15934`——内部持 `inner.lock()` 并同步执行 `exit`、`child.kill()`、`child.wait()`）与 `self.lsp.notify_saved()`（`state.rs:15029`）。
   - `attach_with_env`（`lsp_bridge.rs:155-304`）检查 `inner` 后释放锁再执行 `probe_java_lsp_env`（含同步 `java -version`）及最多 15s 的 `initialize` 等待，并发调用时产生多进程覆盖泄漏（旧 `Child` Drop 不自动 kill），且 `initialize` 失败/超时路径未 `wait()` 留下僵尸进程。
4. **Provider 无防抖、主线程 2MB 全量文本拷贝与单槽竞态**
   - `ArbiterDefinitionProvider::definitions`（`state.rs:19471-19475`）与 `ArbiterHoverProvider::hover`（`state.rs:19664-19668`）每次触发都在 UI 主线程同步执行 `if text.len() <= 2 * 1024 * 1024 { text.to_string() }`；且 `gpui-base` 在已有 Hover 浮窗时移动光标无防抖直接重调 `hover()`，同时按住 `Cmd` 划过代码会持续触发 `definitions()` 并用阻塞 `mpsc::recv_timeout(1500ms)` 占满 `background_executor` 线程池。
   - `ArbiterDefinitionProvider` 共用单槽 `pending_nav: Arc<Mutex<Option<PendingNavShowDoc>>>`（`state.rs:2174,19404`），多次快速划过或异步乱序返回会覆盖单槽数据，点击后 `take()` 导致二次点击失效；`show_document` 仅识别 `file://`（`uri_string_to_path` 直接丢弃 `jdt://` 与 `jar://`）。
   - 编辑期间未接入 `textDocument/didChange`（未保存内容行列漂移），关闭 Tab 未发 `didClose`，`parse_single_location_obj` 未把 UTF-16 列号转为字符列，`jdtls_workspace_data_dir`（`lsp_bridge.rs:934-940`）使用跨进程不稳定的 `DefaultHasher` 且落在 `/tmp`，导致每次重启反复全量构建 Maven/Gradle 索引。
5. **本地轻索引全量常驻与保存时主线程深拷贝**
   - `ensure_active_index_loaded`（`state.rs:14622`）在进入代码视图或切工作区时即全量反序列化加载 `ProjectBaseIndex` JSON 与 `StringPool`（堆上存双份字符串及 6 份冗余表）常驻内存；
   - `incremental_update_indexed_file`（`state.rs:15021-15027`）在保存文件时直接在 UI 主线程对 `Arc<ProjectBaseIndex>` / `Arc<WorktreeOverlayIndex>` 调用 `Arc::make_mut`，一旦后台线程（查询/Hover/引用）持有 `Arc` 克隆，将触发主线程整库深拷贝。

---

## 2. 总体架构与模块拆分

### 2.1 Crate 依赖与复用策略

优先复用当前 `Cargo.lock` 中已存在且经过验证的依赖（不引入多余运行时或重量级 ZIP/HTTP 栈）：

- **根 `Cargo.toml`（`[workspace.dependencies]` 新增）**：
  - `async-channel = "2"`（锁定为 `Cargo.lock` 已有 `2.5.0`，多生产者多消费者异步/阻塞双用通道）
  - `futures-lite = "2"`（锁定为 `2.6.1`，提供 `future::or` / `race` 等轻量 Future 组合原语）
  - `smol = "2"`（锁定为 `2.0.2`，提供零后台线程开销的 `smol::Timer` 异步超时原语）
  - `flate2 = "1"`（锁定为 `1.1.11`，用于纯 Rust 读取 `jar://` / `.jar` 条目的 Deflate 解压）
- **`crates/arbiter-index/Cargo.toml` 新增依赖**：
  - `toml = { workspace = true }`（已在根 `Cargo.toml` 声明 `0.8`，用于 `~/.arbiter/lsp_servers.toml` 解析与序列化）
  - `async-channel.workspace = true`
  - `futures-lite.workspace = true`
  - `smol.workspace = true`
  - `flate2.workspace = true`
- **`jar://` 轻量读取器**：基于标准库 `std::fs::File` + `flate2::read::DeflateDecoder` 实现纯 Rust ZIP End-of-Central-Directory / Central Directory 定位器（支持 `Stored(0)` 与 `Deflate(8)` 两种 JAR 标准压缩方式，强制校验路径无 `..` 穿越与解压上限 4MB），避免引入新依赖或 `unzip` 子进程。

### 2.2 整体架构图

```mermaid
flowchart TB
    subgraph App["arbiter-app (GPUI 主线程 & background_executor)"]
        UI["code_view.rs / modals.rs / lsp_ui.rs<br/>阶段徽章 · 面包屑 · 内联 Peek · ⌘O/⌘⌥O · 3分段主从 LSP 管理中心"]
        Prov["ArbiterHoverProvider (150ms防抖)<br/>ArbiterDefinitionProvider (AtomicU64代际)"]
        Sync["文档同步控制器<br/>didOpen / 250ms didChange / didSave / didClose"]
        IdxCtrl["按需轻索引生命周期<br/>Lazy Load · Ready/5min Unload · 后台增量"]
    end

    subgraph Index["arbiter-index"]
        Mgr["LspManager<br/>Key=(repo_root, lang_id) · LRU(max=2) · 10min回收 · Single-Flight"]
        Reg["lsp_registry.rs / lsp_installer.rs<br/>统一登录Shell PATH · 8语言预设 · 远端版本检测(6h缓存) · ~/.arbiter/lsp_servers.toml"]
        Uri["lsp_uri.rs<br/>file:// · jdt:// · jar:// · UTF-16 <-> char"]
        subgraph Actor["AsyncLspClient (单实例双工 Actor)"]
            Snap["Arc&lt;LspStatusAtomic&gt;<br/>零锁快照: Idle/Starting/Indexing%/Ready/Error + 200行Stderr"]
            WQ["Writer 线程 (独占 stdin)<br/>High队列(256): 定义/同步/回写<br/>Low队列(32): Hover满即丢"]
            RQ["Reader 线程 (独占 stdout)<br/>响应唤醒 async_channel<br/>服务端请求投回 High 队列<br/>跟踪 $/progress & language/status"]
            EQ["Stderr 线程<br/>异步抽干 -> 200行环形缓冲"]
        end
        AST["WorkspaceIndexView / parser.rs / maven_pom.rs<br/>(Tree-sitter 轻索引兜底)"]
    end

    UI -->|零锁读快照| Snap
    UI -->|异步查询 / 切换| Mgr
    Prov -->|Ready直连 / 非Ready零等待降级| Mgr
    Prov -->|降级兜底| AST
    Sync -->|异步投递| Mgr
    IdxCtrl <-->|按需加载 / 闲置释放| AST
    Mgr --> Reg
    Mgr --> Actor
    RQ -->|服务端请求回包| WQ
    RQ -->|进度/状态更新| Snap
    EQ -->|错误诊断| Snap
    UI -->|虚拟只读 Tab| Uri
```

### 2.3 `crates/arbiter-index/src/` 模块重构

| 模块文件 | 职责划分 | 关键对外导出 |
|---|---|---|
| `src/lsp_uri.rs`（新增） | URI 解析、编码、JAR 读取、UTF-16 坐标转换 | `LspTargetUri`、`parse_lsp_uri`、`path_to_uri_string`、`uri_string_to_path`、`read_jar_entry`、`char_col_1based_to_utf16_col`、`utf16_col_0based_to_char_col_1based`、`parse_location_hits`、`hits_to_location_links` |
| `src/lsp_registry.rs`（更新） | 7 技术栈声明式预设、Java 多后端与调优参数、TOML 配置加载与 `java_lsp.json` 平滑迁移、`root_markers` 聚合根定位、全语言本机探测；v2 按「自定义覆写 > Arbiter 受管隔离目录 > 系统 PATH/Homebrew/Rustup/Xcode CLT」优先级解析（兼容 Windows `.exe`/`.cmd`）；v9 抽离并统一 `enriched_search_dirs`/`build_enriched_path`/`resolve_executable_with_prefix`（支持 `set_extra_search_paths` 注入 + 兜底读 `env_probe.json` + 版本管理器目录扫描 + Unix `0o111` 校验），扩展 `LanguageProbeStatus.prereq_summary` 并修正 `rust-analyzer` 日期提取 | `LspLangId`、`JavaBackendKind`、`LspServerSpec`、`MultiLspConfig`、`LanguageProbeStatus`、`LspRegistry`、`set_extra_search_paths`、`enriched_search_dirs`、`build_enriched_path`、`load_multi_lsp_config`、`save_multi_lsp_config`、`probe_all_lsp_languages`、`resolve_lsp_root`、`detect_lsp_language_id` |
| `src/lsp_installer.rs`（v2 新增，v9 扩展） | 全 8 语言受管隔离目录定位（`~/.arbiter/tools/lsp/` 与 Java `~/.arbiter/tools/{jdtls,jdk/temurin-21}`）、`LspInstallSource` 来源识别与 `can_uninstall` 判定、跨平台安装/升级/安全卸载规划器（含 Python `npm -> venv` 降级、Rust `rustup`/Release、C/C++ `clangd` Release、外部路径红线与 Windows 手动指引）；v9 新增全 8 语言远端版本探测与 6h 缓存（`lsp_version_status.json`），`PrereqEnv::probe_system` 与 `shell_path_prefix` 复用统一路径解析 | `LspInstallSource`、`LspInstallAction`、`LspInstallPlan`、`LspVersionStatus`、`managed_lsp_root_dir`、`managed_lsp_bin_path`、`resolve_lsp_install_plan`、`load_cached_lsp_version_statuses`、`probe_and_check_lsp_updates` |
| `src/lsp_client.rs`（新增） | 单 LSP 进程真·异步双工 Actor、优先级队列、服务端请求应答、进度解析、`PendingRequestGuard` 取消、连续超时熔断、全协议能力、200 行 stderr 缓冲与全异步关闭回收 | `LspPhase`、`LspStatusSnapshot`、`LspServerCapabilities`、`WorkspaceSymbolHit`、`DocumentSymbolNode`、`AsyncLspClient`、`LspClientLaunchSpec` |
| `src/lsp_manager.rs`（更新） | 按 `(repo_root, lang_id)` 管理多活会话池、per-key single-flight 启动防竞态、默认并发 2 的 LRU 异步淘汰、10 分钟闲置回收、按需取用与降级判断；v2 新增 `stop_lang_async(&self, lang_id)` 按语言批量停机供升级/卸载前置调用 | `LspKey`、`LspManager`、`SharedLspManager`、`LspPoolEntrySummary` |
| `src/lsp_bridge.rs`（保留精简） | 保留现有 JDK / `jdtls` 本机探测、`JavaLspConfig`、一键安装/升级/卸载命令生成，保留 `SingleActiveLsp` 轻量兼容封装（内部委托 `LspManager` 或标记兼容）；v9 移除重复 `enriched_search_dirs` 复用统一路径解析，`detect_jdtls_version_from_bin` 保留完整构建标识供 snapshots 精确比对 | `DetectedJdk`、`DetectedJdtls`、`JavaLspConfig`、`JavaLspEnvStatus`、`probe_java_lsp_env`、`load_java_lsp_config`、`save_java_lsp_config` 等全部既有导出 |
| `src/lib.rs`（更新） | 保持全部现有 `pub use` 不破坏既有调用，并统一 re-export `lsp_uri`、`lsp_registry`、`lsp_installer`、`lsp_client`、`lsp_manager`（含 v9 路径注入与远端版本更新检查 API）所有公共类型与函数 | — |

### 2.4 核心异步请求与防死锁时序

```mermaid
sequenceDiagram
    participant UI as GPUI 主线程
    participant BG as background_executor
    participant Mgr as LspManager
    participant W as Writer 线程 (stdin)
    participant Srv as 外部 LSP 进程
    participant R as Reader 线程 (stdout)

    UI->>Mgr: snapshot_for_file(file) [零锁原子读取]
    Mgr-->>UI: Indexing { title: "Building", percent: 42 }
    Note over UI,BG: Indexing/Starting 期查询零等待直接降级轻索引

    UI->>BG: Hover (150ms防抖) / Definition (gen=N)
    BG->>Mgr: ready_client_for_file(file)
    Mgr-->>BG: Arc<AsyncLspClient> (Ready)
    BG->>W: try_send_high / try_send_low (有界队列,不阻塞)
    Note over BG: 注册 oneshot 到 pending<br/>await future::or(rx.recv(), Timer::after(timeout))
    W->>Srv: Content-Length + JSON-RPC Request
    Srv->>R: 服务端反向请求 workspace/configuration (id=99)
    R->>W: high_tx.try_send(Response id=99) [绝不反抢写锁]
    W->>Srv: 异步回写配置 JSON
    Srv->>R: 返回 Request 结果
    R-->>BG: rx.send(Ok(val)) 唤醒异步等待
    alt 请求被新代际取消或超时 Drop
        BG->>W: Drop guard 自动投递 $/cancelRequest
    end
```

---

## 3. 核心数据结构与状态流转

### 3.1 `LspPhase` 状态机与零锁快照（`lsp_client.rs`）

```rust
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum LspPhase {
    #[default]
    Idle,
    Starting,
    Indexing {
        title: String,
        percent: Option<u8>,
    },
    Ready,
    Error {
        message: String,
    },
}

#[derive(Debug, Clone)]
pub struct LspStatusSnapshot {
    pub key: LspKey,
    pub server_label: String,
    pub phase: LspPhase,
    pub last_used_secs: u64,
    pub opened_doc_count: usize,
    pub consecutive_timeouts: u32,
    pub recent_stderr: Vec<String>, // 最多 200 行环形缓冲快照
}
```

- **零锁读取实现**：
  - 客户端内部持有 `phase_code: AtomicU8`（`0=Idle, 1=Starting, 2=Indexing, 3=Ready, 4=Error`）用于高频零分配判断（`is_ready()`、`is_alive()`）；
  - 完整 `LspStatusSnapshot`（含 `title`/`percent`/`message`）通过双缓冲/版本化原子槽或轻量 `RwLock` 仅在状态变更时写入，并设置独立 `status_version: AtomicU64`；UI 渲染线程可先查 `phase_code` 与 `status_version`，无变化时**零锁零拷贝**直接命中缓存。
- **状态流转图**：

```mermaid
stateDiagram-v2
    [*] --> Idle: 创建/休眠
    Idle --> Starting: 按需拉起 / 手动启动 (single-flight)
    Starting --> Indexing: initialize 握手成功且收到 $/progress begin 或 language/status Starting
    Starting --> Ready: initialize 成功且无耗时索引(或收到 ServiceReady)
    Starting --> Error: 可执行文件缺失 / spawn 失败 / init 超时
    Indexing --> Indexing: $/progress report 更新 title & percent (0..=100)
    Indexing --> Ready: $/progress end 且无其他活跃 token，或 language/status == ServiceReady
    Indexing --> Error: 进程意外退出 (EOF)
    Ready --> Indexing: 收到新的全量后台索引 $/progress begin
    Ready --> Error: 进程意外退出 / 连续 5 次 RPC 超时触发熔断
    Error --> Starting: 用户点击「重启」或切换后端
    Ready --> Idle: 闲置 10 分钟 / LRU 淘汰 / 切工作区异步 shutdown
    Indexing --> Idle: LRU 淘汰 / 切工作区异步 shutdown
```

### 3.2 双工 Actor 队列、服务端请求应答与取消/熔断规则

1. **Writer 线程与优先级有界队列**：
   - 通道：`high_tx / high_rx`（容量 `256`）与 `low_tx / low_rx`（容量 `32`），使用 `async_channel::bounded`；
   - 投递优先级：
     - **High 队列**：`initialize`、`initialized`、`shutdown`、`exit`、服务端请求回包、文档同步（`didOpen`/`didChange`/`didSave`/`didClose`）、`$/cancelRequest`、`textDocument/definition`、`implementation`、`typeDefinition`、`references`、`documentSymbol`、`workspace/symbol`、`java/classFileContents`；
     - **Low 队列**：`textDocument/hover`（采用 `try_send`，队列满时直接返回 `Err(LspBusyDropped)` 降级轻索引，绝不阻塞调用方和 High 队列）。
   - Writer 循环使用 `futures_lite::future::block_on` 优先从 `high_rx` 非阻塞 `try_recv()`，无高优消息时 `future::or(high_rx.recv(), low_rx.recv())` 消费写入 `BufWriter<ChildStdin>` 并批量 `flush()`。
2. **Reader 线程协议解析与服务端请求分发**：
   - `read_rpc_frame` 解析 `Content-Length` 头（带最大单包 32MB 防护防止异常输出 OOM）并读取 JSON-RPC 帧：
     - **Response**（有 `id` 无 `method`）：从 `pending: Mutex<HashMap<u64, async_channel::Sender<Result<Value>>>>` 取出通道异步投递结果。
     - **Server -> Client Request**（有 `id` 且有 `method`）：构建 JSON-RPC 应答投回 `high_tx.try_send(...)`（**严禁直接操作 `stdin`**：
       - `workspace/configuration`：按请求的 `items[*].section` 返回配置数组（如对 `java` 返回含 `autobuild.enabled: false`、`maven.downloadSources: true` 的配置对象，其余返回 `null`）；
       - `window/workDoneProgress/create`、`client/registerCapability`、`workspace/applyEdit`（拒绝修改 返回 `{ "applied": false }`）：返回合法 `null` 或结构化应答；
       - 其他未知请求：返回 `result: null`。
     - **Server -> Client Notification**（无 `id` 有 `method`）：
       - `$/progress`：按 `params.token` 维护活跃进度表（`HashMap<String, (String, Option<u8>)>`），`kind == "begin"` 切 `Indexing`；`kind == "report"` 更新 `percentage`；`kind == "end"` 移除 token，若无剩余阻塞型 token 且非 Java 或已 `ServiceReady` 则切 `Ready`；
       - `language/status`（`jdtls` 特有）：`type == "ServiceReady"` 立即切 `Ready`；`type == "Starting"` / `"Message"` 解析进度切 `Indexing`；`type == "Error"` 记录 stderr 诊断并切 `Error`；
       - `window/logMessage` / `window/showMessage`（`type <= 2` 错误/警告）：同步追加至 200 行诊断环形缓冲。
3. **纯异步等待、自动取消与超时熔断**：
   - 请求超时期限：普通导航/大纲/引用 `2500ms`，Hover `800ms`，`initialize` 普通语言 `6000ms` / Java `jdtls` `20000ms`。
   - RAII 守卫 `PendingRequestGuard`：持有 `req_id`、`pending` 表引用与 `high_tx`；若 Future 因外部防抖替换/新代际到达而被提前 `Drop` 或 `smol::Timer` 先行到期，`Drop` 逻辑从 `pending` 移除并调用 `high_tx.try_send(CancelRequest(req_id))`。
   - 连续超时熔断：在 `Ready` 态下（非 Hover 队列丢弃），单次非 Cancelled 超时使 `consecutive_timeouts += 1`；任何请求成功归零；达到 **5** 次连续超时则标记状态为 `LspPhase::Error { message: "LSP 连续请求超时，已熔断并回退轻索引" }`，触发异步 `shutdown_async()` 回收进程。
4. **Stderr 线程与进程全异步回收**：
   - 子进程必须配置 `.stderr(Stdio::piped())`，由独立 `Stderr` 线程按行读取并写入容量 200 行的 `VecDeque<String>`（单行截断 1024 字符）。
   - `shutdown_async()` 严格在后台执行：置 `alive = false` -> 发 `shutdown` 请求（等待最多 `800ms`）-> 发 `exit` 通知 -> 轮询 `child.try_wait()` 最多 `500ms` -> 超时未退出则 `child.kill()` + `child.wait()` 彻底回收，杜绝任何僵尸进程或主线程阻塞。

### 3.3 完整协议能力与数据结构扩展

- **`initialize` 声明能力补全**：
  - `workspace.workspaceFolders = true`、`workspace.configuration = true`、`window.workDoneProgress = true`
  - `textDocument.synchronization`: `{ dynamicRegistration: false, willSave: false, didSave: true, change: 1 (Full) }`
  - `textDocument.definition/implementation/typeDefinition`: `{ linkSupport: true }`
  - `textDocument.references`: `{ dynamicRegistration: false }`
  - `textDocument.documentSymbol`: `{ hierarchicalDocumentSymbolSupport: true }`
  - `textDocument.hover`: `{ contentFormat: ["markdown", "plaintext"] }`
  - `workspace.symbol`: `{ symbolKind: { valueSet: [...] } }`
  - `initializationOptions`（按语言注入，Java `jdtls` 必含 `extendedClientCapabilities.classFileContentsSupport = true`）。
- **新增协议数据模型（`lsp_uri.rs` / `lsp_client.rs`）**：

```rust
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum LspTargetUri {
    File(PathBuf),
    Jdt {
        uri: String,
        display_name: String,
    },
    Jar {
        uri: String,
        jar_path: PathBuf,
        inner_path: String,
        display_name: String,
    },
}

#[derive(Debug, Clone)]
pub struct LspLocationHit {
    pub path: PathBuf,
    pub target: LspTargetUri,
    pub raw_uri: String,
    pub line: u32,
    pub col: u32,
    pub end_line: u32,
    pub end_col: u32,
}

#[derive(Debug, Clone)]
pub struct WorkspaceSymbolHit {
    pub name: String,
    pub container_name: Option<String>,
    pub kind: SymbolKind,
    pub location: LspLocationHit,
    pub from_lsp: bool,
}

#[derive(Debug, Clone)]
pub struct DocumentSymbolNode {
    pub name: String,
    pub detail: Option<String>,
    pub kind: SymbolKind,
    pub line: u32,
    pub col: u32,
    pub end_line: u32,
    pub children: Vec<DocumentSymbolNode>,
}
```

- **UTF-16 精确列号修正**：`parse_location_hits` 在解析目标为本地可读文件或调用方传入行文本时，必须通过 `utf16_col_0based_to_char_col_1based` 转换列号；提供 `resolve_hit_char_columns(&mut LspLocationHit, line_text: Option<&str>)` 辅助（对未打开文件仅读取目标单行即可完成精准转换，避免整文件读取）。
- **`jdt://` 与 `jar://` 虚拟内容获取**：
  - `AsyncLspClient::class_file_contents(uri: &str) -> Result<String>` 调用 `java/classFileContents`（params: `{ "uri": uri }`），并将结果放入进程级轻量 LRU 虚拟文档缓存（最多 32 条、单条上限 4MB）；
  - `read_jar_entry(jar_path: &Path, inner_path: &str) -> Result<String>` 解析标准 `jar:file:///path/to/foo.jar!/com/a/B.class` 或 `jar:///...!/...` 格式，纯 Rust `flate2` 解压返回文本（若为 `.class` 二进制字节码且无源码包时，提示返回「该条目为编译后字节码，未关联 sources.jar」而不是展示乱码）。

### 3.4 声明式多语言注册表与 `LspManager`（`lsp_registry.rs` / `lsp_manager.rs`）

1. **7 大技术栈内置预设**：

| `lang_id` | 覆盖后缀 | 默认 `root_markers` | 内置命令与备选预设 |
|---|---|---|---|
| `java` | `java` | `pom.xml`, `settings.gradle`, `settings.gradle.kts`, `build.gradle`, `build.gradle.kts`, `.git` | **4 后端可选**：`jdtls`（调优版）、`java-analyzer` / `lathe`、`intellij-server`、`custom` |
| `go` | `go` | `go.work`, `go.mod`, `.git` | `gopls`（无额外参数，stdio） |
| `cpp` | `c`, `cc`, `cpp`, `cxx`, `h`, `hh`, `hpp`, `hxx` | `compile_commands.json`, `CMakeLists.txt`, `meson.build`, `.git` | `clangd --background-index` |
| `php` | `php`, `phtml` | `composer.json`, `.git` | 首选 `intelephense --stdio`，回退 `phpactor language-server` |
| `typescript` | `ts`, `tsx`, `js`, `jsx`, `mts`, `cts`, `mjs`, `cjs` | `tsconfig.json`, `jsconfig.json`, `package.json`, `.git` | 首选 `vtsls --stdio`，回退 `typescript-language-server --stdio` |
| `vue` | `vue` | `vite.config.ts`, `nuxt.config.ts`, `tsconfig.json`, `package.json`, `.git` | `vue-language-server --stdio` |
| `python` | `py`, `pyi` | `pyproject.toml`, `pyrightconfig.json`, `setup.py`, `requirements.txt`, `.git` | 首选 `basedpyright-langserver --stdio`，回退 `pyright-langserver --stdio` |
| `rust` | `rs` | `Cargo.toml`, `.git` | `rust-analyzer` |

2. **Java 后端 `jdtls` 调优策略**：
   - **自动挂载 Lombok**：探测 `~/.arbiter/tools/lombok/lombok.jar`（或配置 `lombok_jar_path`、本机 `~/.m2/repository/org/projectlombok/lombok/*/*.jar` 最新版）；开启 `lombok_enabled = true` 时，自动向 `jdtls` 注入 `--jvm-arg=-javaagent:<lombok.jar>`；
   - **全局共享索引**：自动设置 `--jvm-arg=-Djdt.core.sharedIndexLocation=<arbiter_home>/cache/jdtls-shared-index`（默认启用，可开关），避免多 Worktree / 多项目重复索引 JDK 与 Maven 依赖；
   - **稳定确定性工作区数据目录**：替换原 `DefaultHasher` + `temp_dir`，使用稳定 FNV-1a 64-bit 哈希计算规范化 `repo_root` 绝对路径，落盘于 `~/.arbiter/cache/jdtls-data/<fnv1a64>`，重启与跨会话持久化生效；
   - **默认初始化配置**：`settings.java.autobuild.enabled = false`、`settings.java.maven.downloadSources = true`、`settings.java.eclipse.downloadSources = true`、`extendedClientCapabilities.classFileContentsSupport = true`。
   - **备选后端**：`java-analyzer` / `lathe`、`intellij-server` 与 `custom`。
3. **聚合根定位算法 `resolve_lsp_root(file, workspace_roots, markers)`**：
   - 从 `file.parent()` 逐级向上遍历，严格限制在包含 `file` 的最内层 `workspace_root`（或可写/只读参考仓边界）以内，防止跨出 Worktree 边界；
   - 优先匹配除 `.git` 外的语言聚合根标记（如 `go.work`、`pom.xml`、`settings.gradle`、`Cargo.toml`、`package.json`），取最外层但仍在当前仓边界内的聚合根，无标记则回退该仓根目录。
4. **`~/.arbiter/lsp_servers.toml` 与存量 `java_lsp.json` 迁移**：
   - 首次读取 `~/.arbiter/lsp_servers.toml` 若不存在，则自动探测是否存在 `~/.arbiter/java_lsp.json`：若存在则将其 `selected_java_home` 与 `selected_jdtls_bin` 无损迁移至 `MultiLspConfig.java` 并落盘为 `lsp_servers.toml`（保留原 `java_lsp.json` 不删；设置页修改 Java 路径时双向同步写回 `java_lsp.json`）。
   - 详细配置字段见同目录交付文件 `config-changes.toml`。
5. **多活池 `LspManager`（`lsp_manager.rs`）**：
   - 索引键：`LspKey { pub repo_root: PathBuf, pub lang_id: LspLangId }`（`repo_root` 经规范化区分不同 Worktree）。
   - **Per-key Single-Flight 启动**：同一 `LspKey` 若已有 `Starting`/`Indexing`/`Ready` 任务，复用或等待同一启动通知（`async_channel::Receiver`），杜绝并发 `ensure_started` 拉起重复进程。
   - **LRU 淘汰与限制**：默认 `max_active_servers = 2`（允许 `1..=8`）；插入第 3 个活跃 `LspKey` 时，挑选 `last_used_ms` 最小实例移出池并在后台异步 `shutdown_async()`。
   - **闲置与切工作区回收**：`evict_idle_async(max_idle_secs: 600)` 与 `shutdown_all_async()` 均先从池中 `take` 移出，释放所有锁后在后台线程异步回收进程。

---

## 4. 本地轻索引按需加载与闲置卸载设计

1. **按需延迟加载策略（`arbiter-app/src/state.rs`）**：
   - 移除 `ArbiterApp::new`、`select_workspace` 与 `switch_main_tab` 中「无条件预加载全量轻索引」的逻辑；
   - 新增统一决策入口 `needs_light_index_for_active_context(&self) -> bool`：仅当（a）处于 `MainTab::Code` 或打开符号搜索/跳转且（b）当前文件/上下文对应的语言无 `Ready` 状态 LSP 时，才触发 `ensure_active_index_loaded(cx)`；
   - 打开 `⌘O` / `⌘⌥O` / `⌘P` 或 `Alt+F7` 时，若目标语言无 `Ready` LSP 且尚未加载轻索引，立即后台加载并在回调后自动重刷一次结果列表。
2. **自动闲置卸载（`light_index_last_used_at`）**：
   - `ArbiterApp` 新增 `pub light_index_last_used_at: Option<Instant>`，每次轻索引实际参与查询时刷新该时间戳；
   - 后台 60s 巡检新增 `maybe_unload_light_indexes(&mut self, cx)`：
     - **条件 A（LSP 接管卸载）**：当前工作区已开启源码 Tab 所属语言 LSP 全部进入 `Ready`，且最近 30 秒内未再查询轻索引、未打开符号/文件搜索弹窗；
     - **条件 B（闲置超时卸载）**：`light_index_last_used_at` 距今超过 **5 分钟（300s）**；
   - 卸载动作：清空 `base_indexes`、`overlay_indexes` 与 `indexing_projects` 释放 RAM，保留磁盘持久化缓存。
3. **LSP `Starting / Indexing` 期零等待降级**：
   - `LspManager::ready_client_for_file(&self, file: &Path) -> Option<Arc<AsyncLspClient>>` 仅当 `phase == LspPhase::Ready` 时返回 `Some(client)`；
   - `Starting`/`Indexing` 期所有导航与 Hover **零等待**直接走轻索引兜底。
4. **修复保存文件主线程 `Arc::make_mut` 深拷贝（`state.rs:15004-15037`）**：
   - `incremental_update_indexed_file` 在未加载对应索引时直接跳过；
   - 已加载时不再在 UI 主线程直接调 `Arc::make_mut`，改为后台克隆更新后通过版本号校验写回 `app.overlay_indexes` / `app.base_indexes`，防止持读引用时阻塞主线程。

---

## 5. IDE 级交互升级设计（`arbiter-app`）

### 5.1 稳定性与多语言管理（模块 4A）

1. **`ArbiterHoverProvider` 防抖、零全量克隆与大文件跳过**：
   - 若 `text.len() > 2 * 1024 * 1024`（2MB）直接 `return Task::ready(Ok(None))`；
   - **严禁在主线程调用 `text.to_string()`**：仅读取当前单行计算 UTF-16 列号及 `word_range` 偏移，执行 O(1) `let rope_clone = text.clone()` 传入异步任务；
   - 异步任务递增 `hover_gen: AtomicU64` 并先 `smol::Timer::after(Duration::from_millis(150)).await` 防抖，醒来若代际失效则作废；LSP `Ready` 时发 `textDocument/hover`（800ms 超时），否则在后台按需降级轻索引。
2. **`ArbiterDefinitionProvider` 代际号映射防竞态**：
   - 将单槽 `pending_nav` 替换为 `PendingNavRegistry`（`next_gen: AtomicU64`, `latest_gen: AtomicU64`, `entries: Mutex<HashMap<u64, PendingNavShowDoc>>` 上限 64）；
   - 弹窗类跳转返回 `arbiter://nav/{gen_id}`，`show_document` 通过 `get(&gen_id).cloned()` 精确还原，彻底解决连划/连点串台与重复点击失效。
3. **完整文档同步生命周期与虚拟只读 Tab**：
   - 新增 `doc_versions: HashMap<PathBuf, i32>` 与 `did_change_debounce_seq: HashMap<PathBuf, u64>`：
     - `open_file_at`（本地 <= 2MB 文本）异步发送 `didOpen`；
     - `InputEvent::Change` 递增版本号并触发 **250ms** 防抖异步发送 `didChange`；
     - 保存文件发送 `didSave`；关闭 Tab / 切工作区发送 `didClose`；
   - `OpenFileTab` 与 `NavEntry` 新增 `pub virtual_uri: Option<String>`，拦截 `jdt://`/`jar://` 以只读虚拟 Tab 打开，`unlock_current_file_for_edit` 拒绝解锁，所有保存/自动保存/增量索引跳过，完整融入前进/后退历史栈。
4. **顶部工具栏阶段徽章与独立「LSP 语言服务管理中心」（v2 更新）**：
   - `code_view.rs` 升级为零锁实时阶段徽章（`休眠` / `启动中` / `索引 <title> xx%` / `就绪 (<backend>)` / `异常`）+ 下拉菜单（启停/重启/切 Java 后端/打开「LSP 语言服务管理中心」）；
   - v2 已将多语言 LSP 管理从 `modals.rs::render_cli_settings_modal` 彻底剥离，升级为独立顶级模态框 `lsp_ui.rs::render_lsp_settings_modal`，通过 `open_lsp_settings(window, cx)` 打开；`modals.rs::render_cli_settings_modal` 仅保留 OpenSpec 引擎与 AI Agent CLI 管理。

### 5.2 底部可折叠内联 Peek 预览面板（模块 4B）

- 升级 `peek_references` 为可折叠 `InlinePeekState`（`Definition` / `Implementation` / `Usages`）：
  - `Usages` 在 LSP `Ready` 时优先走 `textDocument/references`；
  - 左右分栏 `h_resizable("peek-split")`：左栏保留分组与筛选条 + 置信度/LSP 徽章；右栏异步加载本地或虚拟目标文件 **±15 行** 上下文并高亮目标行，支持「在新 Tab 中打开」；
  - 支持折叠/展开、`↑`/`↓` 切换条目并刷新右侧预览、`Enter` 正式跳转（入导航栈）、`Esc` 关闭。

### 5.3 全局符号跳转（`⌘O` / `⌘⌥O`）与顶部符号面包屑（模块 4C）

1. **全局类与符号模糊搜索弹窗（`⌘O` / `⌘⌥O`）**：
   - `main.rs` 注册 `GoToClass`（`cmd-o`/`ctrl-o`）与 `GoToSymbol`（`alt-cmd-o`/`ctrl-alt-o`）及 `deferred(priority=9)` Spotlight 浮层；
   - 120ms 防抖 + 代际号保护：存在 `Ready` LSP 时并发查 `workspace/symbol`，否则零等待按需轻索引检索，支持驼峰与子串模糊匹配、`↑`/`↓` 选择、`Enter` 跳转（含虚拟 URI）、`Esc` 关闭。
2. **编辑器顶部符号面包屑（Breadcrumbs）**：
   - 在 `code_view.rs` 标签栏下方新增 **24px** 面包屑条（`仓库 › 文件 › 类 › 方法`）；
   - 通过 `cx.observe(&code_editor, ...)` 监听 `cursor_position().line` 变化，100ms 防抖刷新（优先文件级 `documentSymbol` 缓存，否则回退 Tree-sitter `extract_file_outline`）；
   - 点击任意符号层级展开同级成员下拉菜单，点击或回车直跳并入导航历史。
3. **顺带缺陷清理**：清理 `main.rs:671-731` 误粘贴死代码，并将新浮层纳入统一 `Esc` 关闭链与 `close_all_modals()`。

---

## 6. 存量兼容、边界防护与降级策略

| 场景 | 兼容/防护策略 |
|---|---|
| 存量 `~/.arbiter/java_lsp.json` | 首次启动自动迁移至 `~/.arbiter/lsp_servers.toml`；保留原有 `load_java_lsp_config` / `save_java_lsp_config` 接口，Java 路径修改时双向同步 |
| 存量 `SingleActiveLsp` / `SharedLsp` | `arbiter-index` 保留 `SingleActiveLsp` 导出与方法签名作为兼容层；`arbiter-app` 主链路全面切换至 `SharedLspManager` |
| 多 Worktree 隔离 | 不同 Worktree 的规范化真实 `repo_root` 作为 `LspKey` 主键组成部分，各自拥有独立 LSP 进程与缓存数据目录，严禁跨分支符号串台 |
| 超过 2MB 大文件 | `open_file_at` 允许打开（>16MB 归类二进制），但 >2MB 文件跳过 `didOpen`/`didChange` 全量文本同步、跳过 Hover 与同步全量字符串克隆 |
| LSP 不可用 / 崩溃 / 连续超时 | 自动采集 stderr 环形日志进入 `Error` 状态，所有导航/Hover/Peek/`⌘O`/面包屑零阻塞自动回退 AST 轻索引；设置页与工具栏均提供「一键重启」 |
| 无图形窗口 `self_check` | 保持 `self_check.rs` 仅依赖 `WorkspaceIndexView` 纯同步逻辑不受异步迁移影响，同时补齐 `arbiter-index` 单元测试覆盖 |

---

## 7. 独立 LSP 语言服务管理中心设计（v2 新增）

### 7.1 管理域与状态完全隔离（`crates/arbiter-app/src/state.rs`）

1. **`ArbiterApp` 新增独立 LSP 管理状态字段**（严禁复用 Agent CLI 状态字段）：
   - `pub show_lsp_settings: bool`：控制独立「LSP 语言服务管理中心」顶级模态框显隐；
   - `pub lsp_task_busy: Option<(String, String)>`：当前进行中的 LSP 安装/升级/卸载后台任务 `(task_id, label)`；
   - `pub lsp_task_log: Option<(bool, String, String)>`：LSP 任务执行结果 `(is_err, title, full_output)`；
   - `pub lsp_last_failed_cmd: Option<(String, String)>`：最近失败的 `(target_label, shell_command)`，用于弹窗内「在终端运行」兜底按钮；
   - `pub pending_uninstall_lsp: Option<PendingLspUninstall>`：全 8 语言（含 Java `jdtls`）统一卸载二次确认上下文，包含 `lang_id: LspLangId`、`display_name: String`、`source_label: String`、`target_path: String`、`command_preview: String`、`exec_cmd: String`；
   - `pub lsp_root_markers_inputs: HashMap<LspLangId, Entity<InputState>>`：8 语言各自可编辑的 Root Markers 输入框状态；
   - **v9 新增视图与版本检测状态**（同步移除 `lsp_ui.rs` 全局 `static EXPANDED: OnceLock`）：`lsp_settings_tab: LspSettingsTab`、`lsp_selected_lang: LspLangId`、`lsp_selected_diag_key: Option<LspKey>`、`lsp_java_runtimes_expanded: bool`、`lsp_advanced_expanded: HashSet<LspLangId>`、`lsp_version_statuses: HashMap<LspLangId, LspVersionStatus>`、`lsp_checking_updates: bool`、`lsp_batch_upgrade_queue: Vec<LspLangId>`（详见 §16.2–§16.3）。
2. **生命周期与互斥隔离方法**：
   - 新增 `open_lsp_settings(&mut self, window: &mut Window, cx: &mut Context<Self>)`：先调用 `self.close_all_modals()`，设置 `self.show_lsp_settings = true`，同步多语言自定义命令、参数与 Root Markers 输入框内容，加载缓存 `lsp_version_statuses` 并触发 Java/全 8 语言环境探测及异步版本检查（`check_lsp_updates_async(false)`）；
   - 清理 `open_cli_settings`：仅保留 Agent CLI 与 OpenSpec 相关探测与表单重置，移除其中的 `refresh_java_lsp_status`、`sync_multi_lsp_inputs_from_config` 与 `refresh_multi_lsp_probes`；
   - 更新 `close_all_modals()`：同步重置 `self.show_lsp_settings = false` 与 `self.pending_uninstall_lsp = None`；
   - 修复 `run_lsp_install_action` 前置检查失败详情重复拼接 `command_preview` 问题（详见 §16.1）。
3. **任务并发与通道隔离约束**：
   - `lsp_task_busy` 与 `cli_task_busy` 相互独立，允许用户同时进行 Agent CLI 更新与 LSP 安装/升级，互不阻塞且日志条各自独立展示；
   - 当 `lsp_task_busy.is_some()` 时，禁止并发发起第二个修改受管目录环境的 LSP 安装/升级/卸载任务，防止 `npm` 前缀目录或文件目录写入竞争。

### 7.2 独立入口、弹窗挂载与 `Esc` 关闭链（`main.rs` / `modals.rs` / `lsp_ui.rs`）

1. **顶部标题栏独立 `LSP` 按钮（`crates/arbiter-app/src/main.rs`）**：
   - 在顶部标题栏右侧 `Agent` 按钮旁新增独立 **LSP** 按钮（`Size::XSmall`）：
     - 无活跃（非 `Idle`）实例时显示简洁 `LSP`（`ghost` 样式）；
     - 存在 `N` 个非 `Idle` 活跃实例时显示 `LSP (N)`；
     - 任意活跃或 `last_errors` 实例处于 `LspPhase::Error` 时高亮异常告警态；
     - 点击直接触发 `this.open_lsp_settings(window, cx)`。
2. **应用菜单栏与代码视图入口**：
   - `main.rs` 注册 Action `OpenLspSettings`，在 `build_app_menus()` 增加菜单项 `MenuItem::action("LSP 语言服务管理...", OpenLspSettings)`，在 `register_app_menu_handlers()` 绑定调用 `state.open_lsp_settings(window, cx)`；
   - 代码视图工具栏（`lsp_ui.rs`）LSP 阶段徽章下拉菜单中的「多语言 LSP 设置」由原 `open_cli_settings` 改为直接调用 `open_lsp_settings(window, cx)`。
3. **弹窗路由与 `Esc` 优先级（`modals.rs` / `main.rs`）**：
   - `modals.rs::render_cli_settings_modal` 彻底移除 `.child(crate::lsp_ui::render_multi_lsp_card(...))`；
   - `modals.rs::render_modal_overlay` 守卫条件加入 `&& !app.show_lsp_settings`，并在分发分支中挂载 `} else if app.show_lsp_settings { crate::lsp_ui::render_lsp_settings_modal(app, cx) }`；
   - `main.rs` 全局 `Esc` 处理链（先于底层 `inline_peek` 等编辑态）：若 `this.show_lsp_settings && this.pending_uninstall_lsp.is_some()`，优先取消 `pending_uninstall_lsp` 二次确认条（不直接关闭整个弹窗）；否则当 `this.show_lsp_settings` 为 `true` 时关闭独立 LSP 弹窗，不误关底层 Peek 面板。

### 7.3 独立管理中心 3 分段与 Master-Detail 重构布局（v2 新增，v9 重构）

将独立顶级弹窗 `render_lsp_settings_modal(app, cx)` 由早期单列竖向瀑布流重构为 **紧凑 Header + 3 分段视图（`语言服务 (8)` | `运行与诊断 (N)` | `调度设置`）**（弹窗默认尺寸 `900×640`，含标题栏、关闭按钮、底部调尺寸手柄 `render_box_resize_grip("lsp-settings", ...)`、顶栏「检查更新」与「一键升级 (K)」、压缩任务进度/日志条、失败命令「在终端运行」兜底按钮与全 8 语言统一卸载确认条 `pending_uninstall_lsp`），详见 §16.3：

1. **分段 1「语言服务 (8)」**：采用 **Master-Detail 双栏布局**（左侧 ~220px 8 语言导航列表一屏全览启用态、运行态圆点、来源+版本与新版角标；右侧为当前选中语言专属详情区，含 Hero 摘要卡、按 `update_available` 控制升级按钮显隐、移除灰色禁用垃圾桶「外部已有」假按钮、Java 按所选后端条件渲染与可折叠限高项目 JDK 池、前置依赖探测摘要、折叠「高级配置」及单一保存按钮）。
2. **分段 2「运行与诊断 (N)」**：合并原活跃会话池与最近 200 行 stderr 诊断日志，支持点击具体活跃/异常实例切换查看对应日志、一键复制及单实例启停/重启；存在异常实例时 Tab 带红点指示。
3. **分段 3「调度设置」**：独立收口低频全局参数（`max_active_servers` 1–8、`idle_timeout_secs`、`light_index_idle_timeout_secs`、`unload_light_index_when_lsp_ready`）、托管根目录展示与一键重探本机 Shell 环境。

---

## 8. 全语言 LSP 托管安装、升级与安全卸载架构（v2 新增）

### 8.1 受管隔离目录规范与统一解析优先级

1. **统一受管隔离目录**：
   - Java 沿用 `~/.arbiter/tools/jdtls` 与 `~/.arbiter/tools/jdk/temurin-21`；
   - 其余语言统一落盘至 `~/.arbiter/tools/lsp/` 下各自隔离目录，绝不污染用户全局包环境或 Shell 配置文件：
     - Go：`~/.arbiter/tools/lsp/go/bin/`
     - Node 系（TypeScript/JS、Vue、PHP、Python 首选）：`~/.arbiter/tools/lsp/node/node_modules/.bin/`
     - Python 隔离 venv 降级：`~/.arbiter/tools/lsp/python/bin/`
     - Rust（无 `rustup` 兜底）：`~/.arbiter/tools/lsp/rust/bin/`
     - C / C++：`~/.arbiter/tools/lsp/clangd/bin/`（解压根目录 `~/.arbiter/tools/lsp/clangd/`）
2. **统一探测与启动解析顺序**：
   - `LspRegistry::resolve_launch_spec` 与 `probe_all_lsp_languages` 严格按 **`用户自定义路径/命令覆写` > `Arbiter 受管隔离目录` > `系统 PATH / Homebrew / Rustup / Xcode CLT 等外部工具链`** 顺序解析；
   - **v9 统一登录 Shell PATH 解析**：`enriched_search_dirs` / `build_enriched_path` / `resolve_executable_*` 由 `lsp_registry.rs` 唯一维护（移除 `lsp_bridge.rs` 重复实现），合并「`set_extra_search_paths` 外部注入（来自 `arbiter_plugin::collect_search_paths()`）> 兜底直读 `~/.arbiter/cache/env_probe.json` > 版本管理器目录扫描（`/Library/soft/node/*/bin`、nvm/fnm/volta/mise/asdf/nodenv/pyenv/bun/Homebrew/Cargo/Go）> 进程 `PATH`」，并统一覆盖 `PrereqEnv::probe_system`、`shell_path_prefix`、`resolve_generic_lang_spec`、版本读取与 `detect_installed_jdtls`；Unix 探测强制校验可执行位（`0o111`）；
   - 跨平台探测在 Windows 上自动兼容 `.exe` / `.cmd` 可执行后缀（`gopls.exe`、`clangd.exe`、`rust-analyzer.exe`、`vtsls.cmd`、`basedpyright-langserver.exe` 等）。

### 8.2 核心 Rust 模型（`crates/arbiter-index/src/lsp_installer.rs` & `lsp_registry.rs`）

```rust
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LspInstallSource {
    ArbiterManaged,
    Homebrew,
    Rustup,
    SystemExternal,
    NotInstalled,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LspInstallAction {
    Install,
    Upgrade,
    Uninstall,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LspInstallPlan {
    pub lang_id: LspLangId,
    pub action: LspInstallAction,
    pub target_label: String,
    pub source_label: String,
    pub target_path: PathBuf,
    pub command_preview: String,
    pub shell_command: Option<String>,
    pub manual_guide: Option<String>,
    pub missing_prereq: Option<String>,
}
```

- `LanguageProbeStatus` 新增字段：`install_source: LspInstallSource`、`can_uninstall: bool`、`version: Option<String>`、`managed_dir: PathBuf`、`install_hint: String`，以及 v9 新增 `prereq_summary: Option<String>`（前置依赖工具链探测路径摘要）；远端版本探测与缓存契约由 `LspVersionStatus` 承载（详见 §16.2）。

### 8.3 全 8 语言（7 大技术栈）安装、升级与卸载策略

| 语言 | 受管目录 / 工具链 | 安装 / 升级策略（macOS / Linux） | 卸载策略与前提检查 |
|---|---|---|---|
| **Java (`jdtls` / `JDK 21`)** | `~/.arbiter/tools/jdtls`、`~/.arbiter/tools/jdk/temurin-21` | 沿用托管下载或 `brew upgrade jdtls` | `ArbiterManaged` 删 `~/.arbiter/tools/jdtls`；`Homebrew` 执行 `brew uninstall jdtls`（均须经统一二次确认） |
| **Go (`gopls`)** | `~/.arbiter/tools/lsp/go/bin` | `GOBIN=~/.arbiter/tools/lsp/go/bin go install golang.org/x/tools/gopls@latest` | 清理 `~/.arbiter/tools/lsp/go`；缺失 `go` 时报结构化缺失提示与终端兜底 |
| **TypeScript / JS (`@vtsls/language-server`)** | `~/.arbiter/tools/lsp/node` | `npm --prefix ~/.arbiter/tools/lsp/node install --no-save @vtsls/language-server@latest` | `npm --prefix ... uninstall @vtsls/language-server`；兼容探测本机 `vtsls` / `typescript-language-server`；缺失 `npm` 时提示前置依赖 |
| **Vue (`@vue/language-server`)** | `~/.arbiter/tools/lsp/node` | `npm --prefix ~/.arbiter/tools/lsp/node install --no-save @vue/language-server@latest` | `npm --prefix ... uninstall @vue/language-server` |
| **PHP (`intelephense`)** | `~/.arbiter/tools/lsp/node` | `npm --prefix ~/.arbiter/tools/lsp/node install --no-save intelephense@latest` | `npm --prefix ... uninstall intelephense`；保留本机 `phpactor` 探测与自定义切换 |
| **Python (`basedpyright`)** | 优先 `lsp/node`，无 `npm` 降级 `lsp/python` venv | 优先 `npm --prefix ~/.arbiter/tools/lsp/node install --no-save basedpyright@latest`（避开系统 PEP 668）；无 `npm` 时 `python3 -m venv ~/.arbiter/tools/lsp/python && .../pip install --upgrade basedpyright` | 按实际来源执行 `npm uninstall` 或清理 `~/.arbiter/tools/lsp/python`；兼容探测本机 `pyright-langserver` |
| **Rust (`rust-analyzer`)** | `rustup` 组件或 `~/.arbiter/tools/lsp/rust/bin/` | 若存在 `rustup` 执行 `rustup component add rust-analyzer`（升级 `rustup update` / 重新 add）；无 `rustup` 时下载官方平台 Release 至 `~/.arbiter/tools/lsp/rust/bin/rust-analyzer` | `Rustup` 来源执行 `rustup component remove rust-analyzer`；`ArbiterManaged` 清理 `~/.arbiter/tools/lsp/rust` |
| **C / C++ (`clangd`)** | `~/.arbiter/tools/lsp/clangd/` | 下载官方 `clangd/clangd` GitHub Release 压缩包（优先 `unzip`，缺失回退 `python3 -m zipfile` 解压）至 `~/.arbiter/tools/lsp/clangd/` | `ArbiterManaged` 清理 `~/.arbiter/tools/lsp/clangd`；兼容探测 Xcode CLT / Homebrew，不强装整套 LLVM |

### 8.4 跨平台边界、安全红线与热生效时序

1. **跨平台边界**：macOS 与 Linux（POSIX Shell）提供全部 8 语言完整一键安装、升级与卸载闭环；Windows 端提供 `.exe`/`.cmd` 探测、自定义覆写与受管识别，触发未提供原生一键脚本的安装/卸载时返回结构化中文手动命令指引（含完整命令预览与「在终端运行」兜底），严禁静默失败或写入残缺目录。
2. **统一二次确认与外部路径安全红线**：
   - 全部 8 语言（含 Java `jdtls`）点击卸载均必须先经 `pending_uninstall_lsp` 二次确认条，明确展示语言名称、安装来源/目标路径及完整卸载命令/删除路径；
   - `can_uninstall` 仅对 `ArbiterManaged`、`Rustup` 与明确识别的 `Homebrew`（Java `jdtls`）为 `true`；`/usr/bin`、Xcode CLT 或用户共享环境外部程序严禁自动卸载。
3. **升级/卸载前置串行停机与即时热生效时序**：
   - 修复原 `run_java_lsp_action` 中 `detach()` 异步停机与 Shell 删除并发执行的竞态缺陷：升级或卸载前在后台任务内**先串行 `await lsp.stop_lang_async(lang_id).await`**，确保该语言全部活跃与启动中会话退出并回收子进程句柄后再执行清理或覆盖；
   - 执行完毕后，若当前配置中的自定义命令路径已不存在则自动清空失效覆写，重新执行全 8 语言探测，更新 `MultiLspConfig` 与 `LspManager::update_config`；语言平滑回退休眠/轻索引兜底或可立即以新版本重新拉起，**无需重启 Arbiter 立即生效**。

---

## 9. 多版本项目运行时适配设计（v3 新增）

### 9.1 Java 双层 JDK 解耦与配置式 `java.configuration.runtimes`

1. **配置 Schema 扩展（`crates/arbiter-index/src/lsp_registry.rs`）**：
   - 新增结构 `JavaRuntimeConfig { pub name: String, pub path: PathBuf, #[serde(default)] pub default: bool }`；
   - `JavaLspConfig` 新增字段：
     - `#[serde(default = "default_true")] pub auto_detect_runtimes: bool`（是否自动合并本机探测到的全部 JDK，默认 `true`）；
     - `#[serde(default)] pub runtimes: Vec<JavaRuntimeConfig>`（手动配置的项目目标 JDK 列表）。
2. **合并与 `java.configuration.runtimes` 注入规则**：
   - 给定本机 `detect_installed_jdks` 结果与 `cfg.runtimes`：
     - 先将有效的手动 `cfg.runtimes` 条目转为 `(ee_name, canon_path, default)`（其中 `name` 可自动从主版本推导 `JavaSE-1.8` / `JavaSE-11` / `JavaSE-17` / `JavaSE-21` / `JavaSE-25` 或保留用户输入）；
     - 当 `cfg.auto_detect_runtimes == true` 时，补充自动探测到的全部有效 JDK（按标准化 Execution Environment 名称如 `JavaSE-1.8` / `JavaSE-{major}` 去重，同主版本手动配置优先于自动探测）；
     - 确保列表中至多只有一条 `"default": true`（若手动配置已指定 `default = true` 则优先保留；否则回退 `effective_jdk` 或最新项目 JDK）；
     - 在 `resolve_java_launch_spec` 中将合并结果写入 `java_settings["java"]["configuration"]["runtimes"]`（`workspace_configuration`）。
3. **跨平台 JDK 探测增强（`crates/arbiter-index/src/lsp_bridge.rs`）**：
   - `inspect_jdk_home` 与 `detect_installed_jdks` 兼容 Windows `bin/java.exe`，并补充扫描 `~/.local/share/mise/installs/java` 与 Linux `/usr/lib/jvm`。
4. **Java 管理 UI 与热重启（`crates/arbiter-app/src/lsp_ui.rs`、`state.rs`）**：
   - `lsp_ui.rs` Java 卡片拆分为两块：
     - **服务运行 JDK（需 ≥ 21）**：仅展示 `jdk.jdtls_compatible == true`（主版本 ≥ 21）的条目，彻底阻断误点 JDK 8 覆盖 `java.java_home` 导致 `jdtls` 无法启动的 Bug；
     - **项目运行时 JDK 池（`java.configuration.runtimes`）**：提供「自动探测本机 JDK」开关、当前生效列表（展示 `JavaSE-xx`、版本与「自定义/自动探测」来源）、路径输入框 +「添加 JDK 目录」（调用 `validate_jdk_home` 自动识别主版本并生成名称），以及手动条目的「设默认 / 删除」操作；
   - 保存或增删后写入 `~/.arbiter/lsp_servers.toml`，同步更新 `MultiLspConfig` 与 `LspManager::update_config`，并在后台任务中异步 `stop_lang_async(LspLangId::Java)` 使活跃 Java LSP 会话平滑退出，下次触发自动以最新 `runtimes` 拉起。

### 9.2 Python 虚拟环境与三方库自动探测

1. **`resolve_generic_lang_spec` 透传 `repo_root`（`crates/arbiter-index/src/lsp_registry.rs`）**：
   - 将 `repo_root: &Path` 传入 `resolve_generic_lang_spec(lang_id, repo_root, arbiter_home, lang_cfg)`。
2. **Python 解释器自动探测顺序与配置注入**：
   - 当 `lang_id == LspLangId::Python` 时，先检查 `repo_root.join("pyrightconfig.json")`：若存在有效 JSON 且已显式声明 `"venvPath"` 或 `"venv"`，尊重项目配置不覆盖 `python.pythonPath`；
   - 否则依次检测：
     1. `<repo_root>/.venv`；
     2. `<repo_root>/venv`；
     3. `<repo_root>/env`（POSIX 检查 `bin/python` / `bin/python3`，Windows 检查 `Scripts/python.exe`）；
     4. 进程环境变量 `VIRTUAL_ENV`、`CONDA_PREFIX` 下对应可执行 Python 解释器；
   - 若命中有效解释器路径，将 `workspace_configuration` 置为 `json!({ "python": { "pythonPath": path.to_string_lossy() } })`；结合 `lsp_client.rs::resolve_config_section` 对 `"python"` 及点分键的支持，`basedpyright`/`pyright` 即可自动解析对应 `site-packages`。

---

## 10. 终端与看板 UI 精简及去角色化会话选择设计（v3 新增）

### 10.1 终端页与看板顶栏精简（`swarm_view.rs`、`board_view.rs`、`state.rs`）

1. **移除终端底部快捷指令栏**：
   - 删除 `swarm_view.rs` 中 `show_collab_bar` 条件判断与底部 `dispatch-target-btn` / `dispatch_input` / `dispatch-send-btn` 渲染代码块；
   - 删除 `state.rs` 中不再使用的 `DispatchTarget`、`ArbiterApp.dispatch_target`、`dispatch_input` 及其回车订阅、`dispatch_message_from_bar` 与关闭终端清理引用，将垂直空间完整留给终端。
2. **砍掉角色绑定与协作设置，精简顶栏按钮**：
   - 移除 `board_view.rs` 顶栏 `render_collab_config_popover` 挂载及其完整弹窗实现；
   - 移除 `swarm_view.rs` `render_spec_quick_drawer` 中的紧凑角色分工条（`planner` / `implementer` / `reviewer` 及 `FollowRole` 说明行）；
   - 看板顶栏 `board-change-actions-more` 固定渲染为紧凑纯图标 `···`（去掉仅在 `rev > 1` 时附加的 `Rev {rev} ▾` 文案，避免与下方版本徽章重复）；
   - 底层 `WorkspaceFlowConfig` 的 `team_preset` 与 `role_bindings` 字段保留 `#[serde(default)]` 以兼容旧工作区状态文件反序列化；v7 进一步将后端 8 处隐式 `role_bindings` 回退与 `toggle_dual_terminal_layout` 替换为 `phase_tag` + 3 能力槽位智能路由，详见 §14.2。

### 10.2 去角色化会话选择器与当前会话标题展示（`board_view.rs`、`modals.rs`、`state.rs`）

1. **移除「跟随角色」并统一默认新建策略**：
   - 全处会话选择器（看板顶栏、各派发弹窗 `modals.rs`、需求/方案 Diff 只读探索下拉 `board_view.rs`）移除 `跟随角色 (推荐)` 菜单项；
   - `BoardSessionChoice` 的 `Default` 及工作区历史态中的旧 `FollowRole` 自动兜底为 `NewSession(None)`（使用当前首选 AI Agent 新建干净会话）；
   - 菜单精简为两段：**① 已有在线 AI 会话列表**、**② 新建会话（按可用 Agent 类型列出）**。
2. **下拉项与选中按钮均优先展示当前会话标题**：
   - 对 `BoardSessionChoice::Existing(name)`：
     - 当指定终端仍在线且 `display_title` 非空且不同于 `@agent_name` 时，按钮标签优先展示截断后的 `display_title`（建议上限 20 字符 + `...` + ` ▾`）而非固定显示 `@agent_name ▾`，`tooltip` 展示完整 `{display_title} (@{agent_name})`；仅无自定义/捕获标题时回退 `@{agent_name} ▾`；
     - 下拉菜单项同样优先展示 `{display_title} (@{agent_name})`；
     - 当选中终端已离线时，提示改为「指定会话已退出，请改选已有在线会话或新建会话」；
   - **v7 演进对齐**：看板顶栏单一全局会话选择器升级为轻量「工作区阶段路由 Popover」（各派发弹窗与外部漂移 Diff 预览弹窗继续复用去角色化会话选择器），并在左侧边栏常驻 `@agent_name` 短标、完整 Tooltip 与 Worktree 紧凑自动标题，详见 §14.3。


---

## 11. 需求变更富文本化、拍板闭环、看板 3 主阶段流程条与交付/归档解耦设计（v4 新增）

### 11.1 会话选择器新建项文案精简（`board_view.rs`）

1. **去除冗余后缀**：`render_board_session_selector` 下拉菜单中的新建会话项统一移除 `（干净上下文）` 后缀，渲染为 `format!("新建 {pname} 会话")`，覆盖看板顶栏、新建需求弹窗、发起需求变更弹窗与外部漂移 Diff 预览弹窗 4 处入口。
2. **精简悬浮提示**：新建会话按钮 hover tooltip 统一精简为「新建会话接收本次指令，不复用已有终端」。

### 11.2 「发起需求变更」弹窗富文本化与附件目录隔离（`modals.rs`、`state.rs`）

1. **富文本输入状态升级**：
   - `ArbiterApp.amend_modal_input` 从 `Entity<TextareaState>` 升级为 `Entity<EditorState>`（启用 Markdown 语法高亮与软换行）；
   - 新增 `amend_modal_view_mode: DiscoveryEditorViewMode` 控制编辑/分屏/预览三态。
2. **通用富文本简报编辑器解耦**：
   - 在 `modals.rs` 定义目标枚举 `enum RichBriefTarget { Discovery, Amend }`，将 `render_rich_brief_editor` 解耦并复用于「新建需求」与「发起需求变更」两个弹窗；
   - 统一提供「编辑 / 分屏 / 预览」三态（基于 `TextView::markdown` + `FrontmatterPlugin` + `MermaidPlugin` + 本地图片渲染）、清空草稿与 `⌘+Enter`/`Ctrl+Enter` 快捷提交（两段式触发只读探索，直接模式触发更新需求文档）。
3. **弹窗尺寸与独立附件目录**：
   - `render_amend_requirement_modal` 默认尺寸升级至 `820×560`（最小 `560×400`、最大 `1120×780`）以适配分屏实时预览；
   - 需求变更附件落盘独立目录 `~/.arbiter/workspaces/<ws_id>/prompts/amend-<ts>/`，与新建需求 `disc-<ts>/` 严格隔离；清空一方草稿不得误删另一方附件；超过 20MB 的文件或目录按原路径链接引用，不整包拷贝；
   - 阶段一发起只读探索时保留当前变更草稿与附件目录；阶段二拍板提交或手动清空草稿时重置输入并回收未提交的临时附件目录；
   - 从正文抽取版本变更简述时自动清洗首行 Markdown `#` 标题前缀，纯图片/附件无正文时兜底「需求变更修订」。

### 11.3 富文本编辑器图片与文件粘贴补强（`state.rs`、`modals.rs`、`code_view.rs`）

1. **剪贴板优先级调整与防重入**：
   - 解析系统剪贴板时将 `ClipboardEntry::ExternalPaths` 置于 `ClipboardEntry::String` 之前处理，消除 Finder 复制文件/截图附带文件名纯文本被 `has_non_empty_text` 误判拦截的问题；
   - 卡片容器 `on_action(Paste)` 与编辑器 `on_paste` 协同拦截，同一粘贴事件仅处理一次避免重复插引用。
2. **macOS 原生 `NSPasteboard` 图片兜底**：
   - 仅当 `gpui` 剪贴板无 `ExternalPaths` / `Image` 且纯文本为空白、单行图片 URL、单文件名或 `\u{FFFC}` 对象占位符时，才调用 macOS 原生 `NSPasteboard` 提取 `public.png` / `public.tiff` 图片数据并落盘为 PNG；
   - 普通纯文本与多行代码粘贴严禁误触发原生剪贴板图片兜底。
3. **特殊路径与图片格式兼容、删除同步与缩略图预览**：
   - 含空格、括号或中文路径（含 macOS 默认截图命名）统一使用尖括号 Markdown 语法 `![name](<path>)` / `[name](<path>)`；
   - 统一 `modals.rs` 与 `code_view.rs` 的 Markdown 预览 `image_source` 回调，剥离外层 `<>` 并执行 URL percent-decode；
   - macOS 复制或拖入 `heic` / `tiff` / `tif` 等非 PNG 图片文件时自动通过 `/usr/bin/sips -s format png` 转存 PNG 副本以保证实时预览可见；
   - 批量粘贴或拖拽多文件时条目间以换行分隔；点击删除单个附件标签或「清空附件」时同步从编辑器正文中移除对应 Markdown 引用；附件栏对图片附件展示小缩略图并支持点击打开大图预览。

### 11.4 两段式需求变更「探索 → 拍板」上下文延续与探索横幅自动清理（`openspec.rs`、`state.rs`、`board_view.rs`、`modals.rs`）

```mermaid
sequenceDiagram
    participant U as 用户 / 看板 UI
    participant S as ArbiterApp (state.rs)
    participant P as openspec.rs
    participant A as 探索会话 (target_agent)

    U->>S: 阶段一提交只读探索
    S->>P: prepare_openspec_amend_explore_dispatch_with_prompt_dir(ws_prompts_dir, spec_root, ...)
    P-->>S: 生成指令至 workspaces/{ws_id}/prompts/ 并约定 summary.md
    S->>A: 派发只读探索并记录 explore_proposal_version / sha256 (仅当前ws_id聚焦)
    A-->>P: 输出影响分析并落盘工作区私有探索结论文件
    alt 原探索会话仍在线
        U->>S: 点击「拍板修订 proposal.md」
        S-->>U: 绑定目标 (ws_id, spec_root, change) + 回填探索结论 + 预选 ws 级 Existing(target_agent)
        U->>S: 确认拍板（校验目标上下文一致，支持正文留空）
        S->>A: submit_amend_proposal_only 优先复用原探索会话（指令落盘 ws_prompts_dir）
    else 原探索会话已离线
        U->>S: 点击拍板并提交
        S->>S: 回退新建首选 Agent 会话并携带探索结论
    end
    Note over S,U: 轮询按 ws_id/seq 守卫，检测到 proposal.md 升版或 sha256 变化自动清除探索横幅（亦支持手动关闭）
```

1. **探索结论文件路径约定与状态追踪**：
   - `prepare_openspec_amend_explore_dispatch_with_prompt_dir` 统一写入工作区私有 `~/.arbiter/workspaces/{ws_id}/prompts/`（替代全局 `~/.arbiter/prompts/`），并在提示词中约定探索结论草稿路径 `amend-explore-{change}-rev{revision}-summary.md`（原 `prepare_openspec_amend_explore_dispatch` 保留签名兼容）；
   - `OpenSpecDispatchState` 扩展可选探索起点上下文字段：`explore_proposal_version: Option<u32>`、`explore_proposal_sha256: Option<String>`、`explore_summary_path: Option<PathBuf>`（使用 `Default` 初始化）。
2. **拍板弹窗预填与会话延续**：
   - 点击横幅「拍板修订 proposal.md」打开弹窗时，捕获并展示目标 `(workspace_id, spec_root, change)` 上下文，先消费待清空标记再优先读取工作区私有探索结论文件回填至 `amend_modal_input`；
   - `amend_explore_session_choices` 按 `WorkspaceId` 隔离存储；当目标工作区处于 `amend_explore` 且 `board_dispatch_state.target_agent` 仍在线时，打开拍板弹窗自动预选 `BoardSessionChoice::Existing(target_agent)`，且支持正文留空直接拍板；
   - `submit_amend_proposal_only` 先校验目标上下文、读取工作区选定会话并将 `prepare_openspec_proposal_finalize_dispatch` 落盘至工作区私有 `prompts/`，仅在 `active_workspace_id == Some(target_ws_id)` 时切换 `MainTab::Swarm` / 聚焦终端（详见 §16.4）。
3. **探索横幅自动清理与手动结束**：
   - 发起探索时记录当时 `proposal.md` 的版本与内容 `sha256`；后续轮询刷新若检测到 `proposal.md` 版本递增或内容相对探索起点已更新（包括 AI 或外部编辑器直接写盘场景），自动移除 `amend_explore` 进行态横幅，避免与「需求已更新，方案待同步」横幅矛盾并存；同时为探索横幅提供显式关闭按钮以兜底手动结束。

### 11.5 「② 方案」视图主按钮去重、并行开发告警纠偏与冗余占位移除（`board_view.rs`、`state.rs`）

1. **全页单一主按钮收敛**：当顶部 `render_unified_drift_banner` 已渲染并展示蓝色主按钮「增量更新方案」时，「② 方案」左侧栏不再重复渲染第二个蓝色主按钮「增量更新方案·协议·任务·自测」，将「全量重新生成（需二次确认）」等次级操作收口为统一紧凑操作菜单；仅在顶部无漂移横幅时，左侧栏才显示主按钮与 `···` 菜单，确保「② 方案」视图任意时刻至多一个增量更新主按钮。
2. **并行开发告警收敛与重复按钮清理**：`ArbiterApp::has_active_parallel_dev` 仅在存在活跃 `"apply"` 阶段派发态或存在**非 `[人工验收]`** 标记的 `SwarmTaskStatus::Doing` 开发任务时返回 `true`。v7 进一步移除「② 方案」左侧栏、「③ 任务」顶部与终端右侧抽屉的常驻黄色并行开发警告条（改为仅在「全量重新生成」二次确认弹窗中按需高亮提示保护风险），并移除「② 方案」右侧预览栏重复的挑刺按钮、「③ 任务」筛选栏重复的并行开发按钮及精简左侧栏超长常驻按钮，详见 §14.4。
3. **移除左侧冗余提案跳转占位条**：从「② 方案」左侧工件清单移除「需求提案 (proposal) · 已在 ① 需求 维护 | 查看需求」不可选占位卡片（用户通过顶部 `① 需求` 标签切换），释放空间聚焦方案、协议、任务与自测文档。

### 11.6 看板 3 主 Tab 统一 4 步流程条、横切阶段交付与独立归档收尾（`arbiter-swarm` + `board_view.rs`、`modals.rs`、`swarm_view.rs`、`state.rs`、`main.rs`）

```mermaid
flowchart TD
    Top["看板顶栏：轻量阶段路由 Popover + 按 WorkspaceId 隔离的 3 主 Tab（① 需求 | ② 方案 | ③ 任务 + 跨 Tab 6px 派发态点）+「交付 (N)」+「归档收尾」"]
    Tab1["① 需求 · 48px 4步流程条（唯一承载提案派发态 · 点击跳终端 / × 结束）<br/>① 孵化/变更探索 → ② 起草/修订提案 → ③ 定稿与阶段交付 → ④ 同步下游方案"]
    Tab2["② 方案 · 48px 4步流程条（唯一承载规划/挑刺派发态 · 点击跳终端 / × 结束）<br/>① 对齐需求基线 → ② 生成/增量更新 → ③ 挑刺审查 & 校验（v8 修订：挑刺结论通过即完成，校验为副徽标，详见 §15.4） → ④ 就绪与阶段交付"]
    Tab3["③ 任务 · 48px 4步流程条（唯一承载并行开发态 · 点击跳终端 / × 结束）<br/>① 波次就绪 → ② 并发实施 (Apply) → ③ 自检与独立审查 → ④ 阶段交付 / 完结归档<br/>（v8 修订：②③ 排除 [人工验收] 任务并以「验收中 N」展示，④ 新增完成态，详见 §15.4）"]
    Deliver["横切「阶段交付弹窗」DeliverScope::{Requirement, Design, Tasks, All}<br/>按当前阶段自动预选仓库改动与提交模板 · ③ 任务内嵌本地自检 · commit/push/pull/合并"]
    Archive["独立「归档收尾弹窗」（终局不可逆操作隔离）<br/>完结总览 → OpenSpec 归档 & 知识沉淀 → 归档 MR → Worktree 与分支清理"]

    Top --> Tab1
    Top --> Tab2
    Top --> Tab3
    Tab1 -.->|"交付 (N) / 阶段菜单"| Deliver
    Tab2 -.->|"交付 (N) / 阶段菜单"| Deliver
    Tab3 -.->|"交付 (N) / 内嵌自检"| Deliver
    Tab3 -->|"全部完成引导"| Archive
```

```mermaid
stateDiagram-v2
    [*] --> 需求阶段: 新建/绑定变更
    需求阶段 --> 方案阶段: 定稿/同步
    方案阶段 --> 需求阶段: 撤销同步标脏 / 发起变更 (非破坏性软回退)
    方案阶段 --> 任务阶段: 生成tasks / 显式跳过或完成挑刺后进入（v8 修订：仅显式跳过记录才显示「已跳过」）
    任务阶段 --> 方案阶段: 切回修订 / 增量重算
    任务阶段 --> 阶段交付: 按波次自检与提交推送
    阶段交付 --> 任务阶段: 继续迭代开发
    任务阶段 --> 归档收尾: 全部任务完成
    归档收尾 --> 任务阶段: 归档前可退回继续修改
    归档收尾 --> [*]: OpenSpec归档 / push / 合并 / 清理Worktree (外部不可逆)
```

1. **顶栏架构与抽屉导航收敛（`board_view.rs`、`swarm_view.rs`、`state.rs`）**：
   - `BoardSubView` 枚举收敛为 `Requirement`、`Design`、`Tasks`（移除 `Ship`）；**v9 升级为按 `WorkspaceId` 隔离存储（`board_sub_views: HashMap<WorkspaceId, BoardSubView>`）**，首次切入无记忆的工作区且处于 `amend_explore` 或尚无非空 `proposal.md` 时默认落到 `Requirement`（详见 §16.4）；
   - 看板顶栏分段 Tab 展示 **`① 需求 | ② 方案 | ③ 任务`**，顶栏右侧常驻 **「交付 (N)」**（实时统计未提交或待推送的仓库数角标，点击打开横切「阶段交付弹窗」）与 **「归档收尾」**（全部任务完成时高亮引导，点击打开独立「归档收尾弹窗」）；
   - `swarm_view.rs::render_spec_quick_drawer` 顶部阶段导航与看板 3 主 Tab 同步对齐，提供对应「交付」「归档」快捷动作入口。
2. **①/②/③ 统一 48px 顶部 4 步流程条（`render_stage_stepper`）**：
   - 在「① 需求」「② 方案」「③ 任务」内容区最顶部统一渲染单行 48px 紧凑横向 4 步流程条，由真实文件与 `FlowRuntimeOverlay` 自动推导活跃节点（**v9 新增加载空窗期防误触**：`openspec_loading` 期间回退 `cfg.spec_root + cfg.active_change` 判定 `proposal.md` 存在性并抑制误显「拍板生成 proposal.md」，`openspec_snapshot` 强制校验 `ws_id` + `openspec_refresh_seq`，详见 §16.4）：
     - **「① 需求」4 步**：`① 孵化/变更探索` → `② 起草/修订提案` → `③ 定稿与阶段交付 (vN · 可选提交)` → `④ 同步下游方案`；
     - **「② 方案」4 步**：`① 对齐需求基线` → `② 生成/增量更新方案` → `③ 挑刺审查 & 规范校验` → `④ 就绪与阶段交付 (可选提交 → ③ 任务)`；**v8 修订**：第 3 步以「挑刺结论为通过且版本对齐」为完成条件（不再要求校验同时通过），规范校验以副徽标（通过 / 失败 / 已过期）展示；「已跳过」仅在 `stage_history` 存在当前版本显式跳过记录时展示，否则按真实状态显示「已挑刺·待确认 / 挑刺阻塞 / 未审查」，节点内联「✓ 标记通过 / 重新挑刺 / 校验规范」常驻，详见 §15.4；
     - **「③ 任务」4 步**：`① 波次就绪` → `② 并发实施 (Apply)` → `③ 自检与独立审查` → `④ 阶段交付 / 完结进入归档`（**v8 修订**：② ③ 步排除纯 `[人工验收]` 任务并以「验收中 N」徽标单列，③ 步完成需审查队列为空且自检项全部通过或未配置，④ 步新增完成态——已归档或全部任务完成且无待交付仓库，详见 §15.4；原 ④ 交付中的折叠「本地自检（命令检查/等待门禁/人工验收）」同步迁入 ③ 任务与阶段交付弹窗）；
   - 流程条右侧统一收口为 **1 个动态主推进按钮（旁侧透出落点摘要与 `▾` 单次微调）+ 次级动作/阶段回退下拉菜单 + 默认折叠的「流转历史 (N)」开关**（展开后在流程条下方呈现时间线）；v7 删除顶栏 2 漂浮派发胶囊与「② 方案」左侧栏 2 派发大框，活跃派发态唯一收口至流程条对应步骤节点内（支持点击跳转终端与 `×` 手动结束），非当前 Tab 仅保留 6px 状态点；原散落的探索提示横幅与漂移横幅统一并入流程条体系，消除多行告警堆叠，详见 §14.3–§14.4；
   - **软门禁原则**：仅展示推荐推进路径与缺失/漂移提示，绝不强行阻塞跨步访问或跳过挑刺审查等非必选环节（v8 修订：允许跳过，但跳过必须是显式动作并写入 `stage_history`，不再由「任务已开始」推断）。
3. **非破坏性阶段回退与横切/终局弹窗设计（`modals.rs`、`state.rs`、`main.rs`）**：
   - **① 需求软回退**：取消进行中探索、从已定稿退回发起变更探索/修订、对比并经二次确认恢复至 `proposal_baseline` 快照；
   - **② 方案软回退**：撤销「已同步」状态重新标脏退回「① 对齐需求基线」、清除 `design_critic_reviewed_version` 与 `design_critic_verdict`（v8）退回「③ 重新挑刺审查」、中止卡住同步态或经二次确认触发全量重算；
   - **③ 任务回退**：延续 `Done → Todo`、`Review → Doing`、`Doing → Todo`；
   - **横切「阶段交付弹窗」**：定义 `pub enum DeliverScope { Requirement, Design, Tasks, All }`。从 ① 唤起默认预选 `Requirement`（聚焦需求仓/`proposal.md` 变动及提案提交模板）；从 ② 唤起默认预选 `Design`（聚焦业务仓方案/协议/任务/自测文档）；从 ③ 唤起默认预选 `Tasks`（展示全量业务仓代码改动并内嵌本地自检折叠区，支持按波次多次自检、提交、推送、拉取与分支合并，复用 `ship_commit_repo` 与 `git_ops_modal`）；
   - **独立「归档收尾弹窗」**：集中承载完结总览（任务完成率 + 自检状态）→ OpenSpec 归档 & 知识沉淀 → 归档分支推送/MR → Worktree 与本地分支安全清理；在执行归档/推送/合并/清理前允许退回 ③ 任务继续修改；已执行外部不可逆动作后在 UI 明确警示不可逆物理边界，禁止伪造一键回退；
   - 完善 `close_all_modals` 与 `main.rs` `Esc` 关闭链对阶段交付弹窗、归档收尾弹窗与基线恢复二次确认框的互斥处理。
4. **轻量持久化与 `SwarmHub` 运行时扩展（`crates/arbiter-swarm/src/flow.rs`、`hub.rs`、`lib.rs`）**：
   ```rust
   #[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
   #[serde(rename_all = "snake_case")]
   pub enum StageFlowKind {
       Advance,
       Rollback,
       Skip,
       StageDeliver,
   }

   #[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
   pub struct StageFlowEvent {
       pub timestamp: i64,
       pub stage: String,      // "requirement" | "design" | "tasks" | "archive"
       pub from_step: u8,
       pub to_step: u8,
       pub kind: StageFlowKind,
       #[serde(default)]
       pub actor: String,
       #[serde(default)]
       pub note: String,
   }
   ```
   - `FlowRuntimeOverlay` 新增两个带 `#[serde(default)]` 的向后兼容字段：`pub stage_history: Vec<StageFlowEvent>` 与 `pub design_critic_reviewed_version: Option<u32>`，确保存量工作区 overlay JSON 零冲突反序列化；
   - `SwarmHub` 新增运行时接口：`flow_record_stage_event`（写入 `stage_history` 并刷盘）、`flow_mark_design_dirty_rollback`（撤销已同步状态重新标脏退回基线对齐）、`flow_set_design_critic_reviewed`（设置或清除挑刺审查版本；v8 起同时承载 `arbiter-ctl spec critic pass|block` 上报与人工内联标记，写入 `design_critic_verdict`，详见 §15.1）与 `flow_restore_proposal_baseline_snapshot`（经前端二次确认后恢复基线快照并记录回退事件）。
   - v5 在此基础上进一步扩展了 `WorkspaceFlowConfig.auto_mount_missing_repos` 与 `FlowRuntimeOverlay.repo_scope_suggestions`，并将「② 方案」左侧栏升级为「涉及仓库」紧凑卡片与建议交互闭环，详见 §13。

---

## 12. 去 `proposal.md` 私有版本头、标准化文档骨架/图表与 `opsx-apply-loop` 执行闭环设计（v4 新增）

```mermaid
flowchart TD
    P["外部/Arbiter proposal.md（无私有注释头）"] -->|"SHA-256 基线对比"| B["ProposalBaseline.content_sha256 + FlowRuntimeOverlay"]
    B -->|"漂移 / 增量触发"| C["上下文加载器（openspec.rs，无 1200 字截断）"]
    R1["仓库 openspec/config.yaml"] --> C
    R2["仓库 docs/architecture.md"] --> C
    C -->|"项目规则优先于通用默认"| D["固定章节骨架 + 条件化 Mermaid 图 + 原地修订"]
    D --> T["tasks.md（动词+对象+文件路径+design章节+验证方式）"]
    T --> L["opsx-apply-loop 并行实施指令"]
    L --> M["机器校验（编译/单测/静态检查）"]
    M -->|"通过"| RV["独立只读 Reviewer 复核（禁止 Fixer 自证关闭）"]
    RV -->|"发现缺陷且未达上限"| FX["Reopen 修复（上限 5 轮 / 同问题连败 2 次熔断交人）"]
    FX --> M
    RV -->|"复核通过"| DONE["单点勾选 - [x] & spec sync-design 闭合基线"]
```

### 12.1 去除 `proposal.md` 私有版本头与本地基线解耦（`openspec.rs`、`hub.rs`、`state.rs`、`board_view.rs`）

1. **全面清理写盘侵入点**：
   - **`crates/arbiter-app/src/state.rs`**：移除各处对 `upsert_proposal_version_header` 的调用，Arbiter 定稿或修订 `proposal.md` 时不再向正文首行注入 `<!-- arbiter:proposal-version: vN -->` 与私有 `## 版本与变更记录` 块；
   - **`crates/arbiter-swarm/src/hub.rs::spec_promote`**：移除 `<!-- arbiter:proposal-version: v1 -->\n\n` 首行拼接，新建 `proposal.md` 直接以 `# {heading}` 作为首行；
   - **`crates/arbiter-plugin/src/openspec.rs::prepare_openspec_proposal_finalize_dispatch`**：移除「必须遵守的版本头格式」私有注释模板，改为首行直接输出 `# 需求标题`，变更记录采用可选的通用 Markdown 表格（`## 变更记录`：`| 版本 | 日期 | 变更说明 |`），外部规范仓（如 `cs-openspec`）原生 `proposal.md` 原样尊重不强改。
2. **本地基线与修订序号单一真相源**：
   - 漂移检测（`state.rs`）与同步闭合（`hub.rs::spec_sync_design`）统一以 **`ProposalBaseline.content_sha256` 对比磁盘 `proposal.md` 实际文本** 为唯一真相源；
   - 内部修订版本号收口至 `FlowRuntimeOverlay.proposal_version` 与 `cfg.amendments`：站内拍板/变更或外部内容变化触发 `spec_sync_design` 闭合时自动维护并递增内部版本，不再依赖解析文件内私有注释。
3. **只读向下兼容与 UI 展示收敛**：
   - `parse_proposal_version_header` 保留只读解析（兼容存量已包含旧注释的 `proposal.md`，同时新增只读解析通用 Markdown 表格 `## 变更记录` 中的版本与变更条目），严禁任何写回注释行为；
   - `board_view.rs` 移除「（存量需求默认视作 v1）」冗余提示；版本卡片变更历史优先合并展示本地 `cfg.amendments` 与文档中只读提取的变更记录（两者均为空时不展示占位提示或仅紧凑隐藏）。

### 12.2 固定需求/方案章节骨架、条件化 Mermaid 图表与 `config.yaml` 截断修复（`arbiter-plugin/src/openspec.rs`）

1. **解除 `openspec/config.yaml` 1200 字符截断并统一透传仓库上下文**：
   - 修复 `openspec.rs` 中 `fetch_openspec_instructions` 与 `prepare_openspec_plan_bundle_dispatch` 对 `openspec/config.yaml` 的 `truncate_chars(..., 1200)` 硬截断缺陷（完整读取，防止后半段 `rules:` 被截断丢失）；
   - 抽取只读上下文加载辅助函数 `load_repo_openspec_context_sections(spec_root, business_repos)`，在 `prepare_openspec_proposal_finalize_dispatch`、`prepare_openspec_stage_dispatch_ex`、`prepare_openspec_plan_bundle_dispatch` 与 `prepare_openspec_incremental_recompute_dispatch` 全链路完整透传仓库 `openspec/config.yaml` 与 `docs/architecture.md`（若存在），并在 Prompt 中显式声明：**仓库自身规范优先级高于 Arbiter 内置通用默认模板**。
2. **固定标准文档骨架与条件化 Mermaid 图表规范**：
   - **`proposal.md` 标准骨架**：
     - `# 需求标题` → 可选元信息表（需求负责人 / 提案日期 / 关联单号）→ `## Why`（背景与业务痛点）→ `## What Changes`（按模块描述业务规则；存在多步分支/流转时条件化要求附 **业务流程图 `flowchart TD`**，存在状态枚举流转时要求附 **状态流转 `stateDiagram-v2` + 状态说明表**，纯配置/纯字段类显式注明「不涉及流程/状态流转」；含附件遵循图文引用规则）→ `## Capabilities`（`New Capabilities` / `Modified Capabilities`，严格匹配 OpenSpec 校验契约）→ `## 验收标准`（固定表 `# | 场景 | 前置条件 | 预期结果`）→ `## Impact`（影响范围 / 历史数据处理 / Non-Goals / 待确认问题表）→ 可选通用 `## 变更记录` 表；坚持需求描述与技术实现分离。
   - **单仓/子仓 `design.md` 固定 6 章骨架与多仓 `overall-design.md` 5 章骨架**：
     - `design.md` 固定 6 章：`## 1. 背景与约束`（先读取仓内 `docs/architecture.md` 并声明一致性或冲突点）→ `## 2. 目标与非目标` → `## 3. 核心流程与架构图`（在进入设计决策前**必含**：业务/处理流程图 `flowchart TD`、系统时序图 `sequenceDiagram` 覆盖正常/异常/异步消费链路、涉及状态变更时必附 `stateDiagram-v2`）→ `## 4. 关键设计决策`（按需含完整 DDL + `erDiagram`、接口字段定义表 `字段名 | 类型 | 必填 | 默认值 | 说明`、查询 WHERE/排序伪代码、外部对接字段映射表 + 示例 JSON、缓存/MQ 契约；不涉及项写「无」）→ `## 5. 边界条件与风险降级`（空值/0值/特殊状态/存量兼容/回滚策略）→ `## 6. 待确认问题`（无则省略）；
     - 多仓主仓 `overall-design.md` 维持端到端 5 章骨架（含跨仓调用链路 `sequenceDiagram` 与契约映射表）。
   - **增量更新原地修订防腐**：`prepare_openspec_incremental_recompute_dispatch` 明确要求对受影响章节与对应 Mermaid 图表执行**原地修订**，禁止仅在文档末尾追加补丁段落导致图与文脱节。
3. **`init_openspec_repo` 默认 `config.yaml` 补强**：
   - 初始化默认生成 `openspec/config.yaml` 时补充通用的结构骨架与条件化 Mermaid 图表 `rules`，不硬编码任何特定公司私规（如特定内网服务、特定表前缀或特定配置中心命名）。

### 12.3 `tasks.md` 验证绑定与 `opsx-apply-loop` 质量闭环纪律（`openspec.rs`）

1. **`tasks.md` 任务格式增强**：
   - `prepare_openspec_stage_dispatch_ex` 与 `prepare_openspec_plan_bundle_dispatch` 中生成的 `tasks.md` 每条任务必须明确：**「动词 + 对象 + 涉及文件路径/模块 + 关联 `design.md` 章节 + 完成验证方式（测试/命令/可观察行为）」**；
   - 数据库 DDL 与跨仓接口契约独立作为第一组并阻塞后续依赖实现组。
2. **并行实施闭环约束（`prepare_openspec_parallel_apply_dispatch_ex`）**：
   - **分级执行节奏与写边界**：根据任务涉及模块与波次划分轻量/标准执行节奏，严格限制各 Subagent 的文件写边界避免越界覆盖；
   - **机器校验先于语义审查**：任何任务或波次进入语义审查前，必须先跑通对应的编译、静态检查与单元测试（机器校验未通过不得进入语义复核）；
   - **独立只读 Reviewer 复核与禁止自证关闭**：语义缺陷必须由独立只读 Reviewer Subagent 基于最新磁盘源码复核关闭，**严禁 Fixer 自证关闭**；
   - **修复轮次上限与熔断止损**：明确最大修复轮次上限（默认 **5 轮**），且**同一问题连续 2 次修复失败立即停止循环熔断交由人工介入**；仅当机器校验与复核证据全部齐全后，由主 Agent 单点顺序勾选 `- [x]`。

---

## 13. 技术方案阶段 Worktree 仓库范围诊断与动态增减闭环设计（v5 新增）

```mermaid
flowchart TD
    Click["点击「一键生成方案」"] --> IsWT{"ws.is_worktree()？"}
    IsWT -->|"否（普通物理/虚拟工作区）"| DispatchLegacy["直接走既有规划派发链路（零回归）"]
    IsWT -->|"是"| Pre0{"业务子仓数 == 0？"}
    Pre0 -->|"是"| Block0["阻断派发并展开「涉及仓库」的「调整子仓」面板"]
    Pre0 -->|"否"| PreMention{"proposal.md（跳过非目标章节）按词边界命中非 ref_repos 候选仓？"}
    PreMention -->|"是"| ConfirmBar["弹出轻量确认条（绑定 ws_id）：一键补挂并继续 / 忽略继续"]
    PreMention -->|"否"| Dispatch["派发规划指令（透传含 is_ref_repo 标记的候选仓 + auto_mount_missing_repos）"]
    ConfirmBar -->|"补挂或忽略确认后"| Dispatch

    Dispatch --> Explore["Phase 1 代码探索与仓库范围核验（仅规划阶段注入）"]
    Explore --> MissingCheck{"发现漏选需改代码候选仓？"}

    MissingCheck -->|"自动模式 (true，默认)"| AutoAdd["arbiter-ctl repo add <repo>（锁原单仓 primary_repo + 去重 ref_repos + 同步 proposal.md）"]
    AutoAdd --> AutoAudit["arbiter-ctl repo suggest --kind auto-mounted"]
    AutoAudit --> GenPlan["按最新全量业务仓一次出齐方案（1→≥2 按已锁定主仓出 overall-design.md）"]
    GenPlan --> UndoCard["看板展示「已自动补充」支持一键撤销移除"]

    MissingCheck -->|"手动模式 (false)"| PauseSuggest["arbiter-ctl repo suggest --kind missing --pause（清 design_sync_in_progress，暂停写入）"]
    PauseSuggest --> UserConfirm["看板对全部 Pending+paused_planning 建议逐一决策（挂载 / 转参考 / 忽略）"]
    UserConfirm -->|"最后一条决策完成或点立即续跑"| RegenPlan["重生成含最新业务仓/主仓/参考仓的规划指令文件并续跑"]
    RegenPlan --> GenPlan

    Explore --> RefCheck{"发现仅需只读查阅候选仓？"}
    RefCheck -->|"是"| RefSuggest["arbiter-ctl repo suggest --kind reference"]
    RefSuggest --> RefApply["看板操作写入 WorktreeSpec.ref_repos"]

    Explore --> RedundantCheck{"发现已挂载但完全无需改动的仓？"}
    RedundantCheck -->|"双模式铁律"| NoAutoDel["严禁 AI 自动 repo remove 或 --force"]
    NoAutoDel --> RedundantSuggest["arbiter-ctl repo suggest --kind redundant"]
    RedundantSuggest --> RedundantUI["看板人工三选一：移除 Worktree / 转为只读参考仓 / 保持不变"]
    RedundantUI -->|"移除/转参考或撤销自动补充"| CleanCheck{"inspect_repo_remove_readiness"}
    CleanCheck -->|"Clean / 仅自动同步 proposal.md"| SafeRemove["传 clean_untracked_change_dir 预清理并安全移除"]
    CleanCheck -->|"仅含临时方案文档"| ConfirmClean["弹窗二次确认后预清理变更目录并安全移除"]
    CleanCheck -->|"存在业务脏改动或未推送提交"| GuardErr["抛 RemoveGuardError 明细拦截"]
```

```mermaid
sequenceDiagram
    participant UI as "UI (arbiter-app)"
    participant Hub as "SwarmHub / IPC (arbiter-swarm)"
    participant Ops as "WorktreeOps / Store (arbiter-workspace)"
    participant LSP as "LspManager (arbiter-index)"
    participant AI as "AI Agent (arbiter-ctl)"

    alt AI 自动补充挂载漏选仓 (IPC RepoAdd)
        AI->>Hub: "arbiter-ctl repo add <repo>"
        Hub->>Hub: "加 workspace repo_op_lock(ws_id)"
        Hub->>Ops: "短持 store 锁克隆 ws/proj 后立即释放 store 锁"
        Hub->>Ops: "锁外执行 add_sub_repos_ex（锁定原 primary_repo + 去重 ref_repos）"
        Hub->>Ops: "重获 store 锁重读最新 Workspace，仅合并 worktree_spec 写回"
        Hub->>Hub: "sync_proposal_to_target_repos + refresh_workspace_prompt_files(ws_id)"
        Hub->>Hub: "入队 RepoTopologyEvent::Mounted + 递增 repo_change_seq/spec_change_seq + notify_ui"
        Hub-->>AI: "返回结构化对象 { added, business_repos, primary_repo, is_multi_repo, overall_design_path, proposal_synced_paths }"
    else AI 通过 IPC 卸载子仓 (IPC RepoRemove)
        AI->>Hub: "arbiter-ctl repo remove <repo> [--force]"
        Hub->>Hub: "加 repo_op_lock(ws_id)，短锁读 ws 后释锁"
        Hub->>LSP: "调用 before_repo_remove(&wt_path) 回调先行同步停机 LSP 防句柄占用"
        Hub->>Ops: "锁外执行 remove_sub_repo_with_options(allow_spec_hub=false, allow_last_business_repo=false)"
        Hub->>Ops: "重获 store 锁重读合并 worktree_spec 写回 + refresh_workspace_prompt_files"
        Hub->>Hub: "入队 RepoTopologyEvent::Removed + 收敛建议 + 递增 seq + notify_ui"
    else UI 异步卸载 / 撤销 / 转只读参考仓
        UI->>UI: "前置 inspect_repo_remove_readiness（自动清 proposal.md 或二次确认方案目录）"
        UI->>Hub: "后台任务获取 repo_op_lock(ws_id)"
        UI->>LSP: "后台 async await stop_repo_async(&wt_path)"
        LSP-->>UI: "已停机并释放该仓活跃/启动中 LSP 会话"
        UI->>Ops: "锁外 remove_sub_repo_with_options，重读合并 worktree_spec + ref_repos 写回"
    end

    UI->>UI: "监听 repo_change_seq 拉取 RepoTopologyEvent（Removed 补停 LSP）"
    UI->>UI: "统一收口 on_workspace_repos_changed：清移除仓 Tab/doc_versions/expanded_dirs、刷新 snapshot/overlay/diff/主仓提示"
```

### 13.1 数据模型与 CLI / IPC 协议设计（`flow.rs`、`protocol.rs`、`hub.rs`、`arbiter-ctl/src/main.rs`）

1. **策略开关与仓库范围建议持久化（`crates/arbiter-swarm/src/flow.rs`）**：
   - `WorkspaceFlowConfig` 新增向后兼容字段：
     ```rust
     #[serde(default = "default_true_bool")]
     pub auto_mount_missing_repos: bool, // 默认 true 开启自动补充漏选仓
     ```
     并在 `SwarmHub` 暴露 `set_auto_mount_missing_repos(&self, workspace_id: Uuid, enabled: bool) -> Result<()>` 接口；
   - `FlowRuntimeOverlay` 新增 `#[serde(default)] pub repo_scope_suggestions: Vec<RepoScopeSuggestion>`，并定义如下类型：
     - `RepoScopeSuggestionKind`: `Missing` | `AutoMounted` | `Reference` | `Redundant`
     - `RepoScopeSuggestionStatus`: `Pending` | `Applied` | `ConvertedToRef` | `Reverted` | `Dismissed`
     - `RepoScopeSuggestion`: `{ id: String, repo_name: String, kind: RepoScopeSuggestionKind, reason: String, status: RepoScopeSuggestionStatus, paused_planning: bool, source_agent: Option<String>, created_at: i64, updated_at: i64 }`
   - **幂等、状态收敛与同步标记联动规则**：
     - 同一 `repo_name` 存在 `Pending` 条目时覆盖更新原因与类型而不重复堆叠；当实际发生挂载或卸载操作时，自动将对应 `repo_name` 的挂起建议收敛至 `Applied` / `Reverted` / `Dismissed`；
     - 当收到 `RepoSuggest { paused_planning: true, .. }`（即 `--kind missing --pause`）时，自动将 `FlowRuntimeOverlay.design_sync_in_progress` 置为 `false`，避免看板流程条在暂停等待用户确认期间误显示「标记已同步」。

2. **CLI 与 IPC 协议扩展（`crates/arbiter-ctl/src/main.rs`、`crates/arbiter-swarm/src/protocol.rs`、`crates/arbiter-plugin/src/provider.rs`）**：
   - `arbiter-ctl` 新增子命令：
     - `arbiter-ctl repo suggest <repo> --kind <missing|auto-mounted|reference|redundant> --reason "<原因>" [--pause]`
     - `arbiter-ctl repo suggest list`
   - `IpcRequest` 对应新增 `RepoSuggest { repo: String, kind: RepoScopeSuggestionKind, reason: String, paused_planning: bool }` 与 `RepoSuggestList`；
   - **规范化与严格合法性校验**：
     - 服务端 `handle_repo_suggest` 对 `<repo>` 做仓名规范化（兼容传入相对路径如 `./sub-a` 或 `services/sub-a`，按 `discovered_repos` 匹配出规范 `repo_name`）；
     - 拒绝不存在于当前 `RootProject.discovered_repos` 的未知仓名，并拒绝针对 `is_spec_hub == true` 需求总仓上报范围建议；
     - `Redundant` 与 `AutoMounted` 必须属于当前已挂载业务仓，`Missing` 与 `Reference` 必须为当前未挂载业务仓（已挂载仓严禁报 `Missing`/`Reference`）；`--kind` 仅允许四选一，且 `--reason` 去除空白后严禁为空；
   - **终端提示更新**：同步更新 `crates/arbiter-plugin/src/provider.rs:392`（原 `arbiter-ctl repo list|add|remove` 补充为 `arbiter-ctl repo list|add|remove|suggest`）。

3. **并发锁隔离、无阻塞写回与拓扑联动（`crates/arbiter-swarm/src/hub.rs`）**：
   - **按工作区串行化锁 + 禁止持 `ProjectStore` 锁做耗时 I/O**：
     - `SwarmHub` 新增 `repo_op_locks: Mutex<HashMap<Uuid, Arc<Mutex<()>>>>` 并暴露 `pub fn repo_op_lock(&self, workspace_id: Uuid) -> Arc<Mutex<()>>`，供 `handle_repo_add`、`handle_repo_remove` 与 UI 异步增删仓共用，确保同一工作区仓库拓扑操作串行执行且不同工作区互不阻塞；
     - `handle_repo_add` 与 `handle_repo_remove` 严格采用 **「获取 `repo_op_lock(ws_id)` → 短持 `store` 锁克隆 `Workspace` 与 `RootProject` 快照后立即释放 `store` 锁 → 锁外执行 `git worktree` 与回调 → 重获 `store` 锁重读最新 `Workspace` 仅合并 `worktree_spec` 字段（`mounted_repos`/`primary_repo`/`ref_repos`）并落盘」** 模式，彻底杜绝持 `store` 锁阻塞 UI 渲染线程及覆盖并发写入的竞态；
   - **IPC 删仓前置 LSP 停机回调**：
     - `SwarmHub` 新增可选回调 `before_repo_remove: Mutex<Option<Arc<dyn Fn(&Path) + Send + Sync>>>` 及注册方法 `set_before_repo_remove_hook`（由 `arbiter-app` 启动初始化时注入，在后台通过 `smol::block_on(lsp.stop_repo_async(path))` 释放活跃句柄），`handle_repo_remove` 在删除目录前先行调用，彻底避免 Windows 与索引期 `jdtls`/`clangd` 文件句柄占用导致的移除失败；
   - **`handle_repo_add` 同步与结构化返回 Schema**：
     - 挂载成功后若当前工作区绑定了活跃 OpenSpec 变更，自动调用 `sync_proposal_to_target_repos` 将最新 `proposal.md` 同步至新挂载仓；调用 `refresh_workspace_prompt_files(ws_id)` 刷新工作区终端上下文提示词；入队 `RepoTopologyEvent::Mounted`，递增 `repo_change_seq` 与 `spec_change_seq` 并调用 `notify_ui()`；
     - `IpcResponse.data` 返回规范结构化 JSON 对象（`arbiter-ctl repo add` 同步适配解析展示）：
       ```json
       {
         "added": [MountedSubRepo...],
         "business_repos": ["repo-a", "repo-b"],
         "primary_repo": "repo-a",
         "is_multi_repo": true,
         "overall_design_path": "/abs/path/to/repo-a/openspec/changes/<slug>/overall-design.md",
         "proposal_synced_paths": ["/abs/path/to/repo-b/openspec/changes/<slug>/proposal.md"]
       }
       ```
   - **`handle_repo_remove` 安全守卫与联动**：
     - 强制传入 `RemoveSubRepoOptions { force, allow_spec_hub: false, allow_last_business_repo: false, clean_untracked_change_dir: None }`（绝不允许 AI 绕过总仓与末仓守卫；脏工作区仍维持 `RemoveGuardError` 拒绝）；
     - 移除成功后调用 `refresh_workspace_prompt_files(ws_id)`，收敛相关 `repo_scope_suggestions` 状态，入队 `RepoTopologyEvent::Removed { ws_id, repo_name, worktree_path }`，递增 `repo_change_seq` / `spec_change_seq` 并调用 `notify_ui()`。

### 13.2 底层安全守卫、参考仓持久化与 LSP 按仓停机（`worktree_ops.rs`、`store.rs`、`lsp_manager.rs`）

1. **可配置安全守卫选项、无死锁预清理与 `force` 语义（`crates/arbiter-workspace/src/worktree_ops.rs`）**：
   - 新增结构体、分级探测枚举与公开接口：
     - `RemoveSubRepoOptions { pub force: bool, pub allow_spec_hub: bool, pub allow_last_business_repo: bool, pub clean_untracked_change_dir: Option<String> }`
     - `RepoRemoveReadiness { Clean, AutoSyncedProposalOnly, HasGeneratedPlanDocsOnly(Vec<String>), HasBusinessChanges(RemoveGuardError) }`
     - `pub fn remove_sub_repo_with_options(workspace: &mut Workspace, repo_name: &str, opts: RemoveSubRepoOptions) -> Result<PathBuf>`
     - `pub fn inspect_repo_remove_readiness(wt_dir: &Path, active_change_rel_dir: Option<&str>) -> RepoRemoveReadiness`
   - **严格守卫判定顺序（兼顾安全铁律、闭环不死锁与存量单测兼容）**：
     1. **需求总仓绝对红线**：若 `target.is_spec_hub && !opts.allow_spec_hub`，立即报错拦截卸载需求总仓（**即使 `opts.force == true` 也绝不可绕过**，仅整工作区删除流程可传 `allow_spec_hub: true`）；
     2. **脏工作区 / 未推送提交检查与受控变更目录预清理**（在 `!opts.force` 时先于末仓拦截执行，确保脏目录仍优先暴露结构化 `RemoveGuardError`）：
        - 执行 `git status --porcelain -uall` 展开未跟踪目录内的全部文件并检查 `unpushed_commits`；
        - 若无 `dirty_files`、无 `unpushed_commits`，且提供了 `clean_untracked_change_dir`（如 `"openspec/changes/my-change"`），并且全部 `untracked_files` 均位于该指定变更目录前缀下，则安全移除该临时变更目录（若父目录 `openspec/changes`、`openspec` 为空则一并清理）后继续卸载；
        - 否则若存在任何 `dirty_files`、`untracked_files` 或 `unpushed_commits > 0`，立即返回结构化 `RemoveGuardError`；
     3. **最后一个业务子仓拦截**：若 `!target.is_spec_hub && !opts.allow_last_business_repo` 且当前业务仓数 `<= 1`，明确报错拦截移除最后一个业务子仓；
   - **`remove_sub_repo` 旧签名兼容策略**：
     - 原 `pub fn remove_sub_repo(workspace: &mut Workspace, repo_name: &str, force: bool) -> Result<PathBuf>` 委托至：
       `RemoveSubRepoOptions { force, allow_spec_hub: false, allow_last_business_repo: force, clean_untracked_change_dir: None }`。
       由此既保持 `code_view.rs:1227`「强制取消挂载」与 `worktree_ops.rs:889-981` 存量单测语义兼容，又保证非强制卸载单仓时被末仓守卫安全拦截；
   - **`inspect_repo_remove_readiness` 分级判定**：
     - 当无 `dirty_files` 且无 `unpushed_commits`：
       - 若 `untracked_files` 为空 → `Clean`；
       - 若全部未跟踪文件均在 `active_change_rel_dir` 下且仅包含 `proposal.md`（及 `.openspec.yaml`） → `AutoSyncedProposalOnly`（看板卸载/撤销/转参考时自动传 `clean_untracked_change_dir` 静默预清理，彻底消除自动同步 `proposal.md` 造成的移除死锁）；
       - 若全部未跟踪文件均在 `active_change_rel_dir` 下且包含 `design.md`/`specs/`/`tasks.md`/`test-plan.md` 等生成文档 → `HasGeneratedPlanDocsOnly(files)`（UI 弹出二次确认条明示将随同清理这些临时 OpenSpec 文档，确认后传 `clean_untracked_change_dir` 清理并安全移除）；
       - 其余任一情况 → `HasBusinessChanges(RemoveGuardError)`；
   - **整工作区删除放行**：`delete_worktree_workspace_with_report` 内部必须传入 `RemoveSubRepoOptions { force, allow_spec_hub: true, allow_last_business_repo: true, clean_untracked_change_dir: None }`；
   - **单→多仓主仓锁定与去重（`add_sub_repos_ex` / `remove_sub_repo_ex`）**：
     - `add_sub_repos_ex` 在刷新 `mounted_repos` 前检查：若 `spec.primary_repo.is_none()` 且挂载前已存在至少 1 个业务子仓（如原单仓 `z-service`），自动将挂载前的首个业务子仓锁定写入 `spec.primary_repo = Some(prev_first_business_repo)`，**彻底避免 `scanner.rs:249` 按字母序重排导致新挂辅仓（如 `a-common`）静默劫持主仓**；同时自动将新挂载仓名从 `WorktreeSpec.ref_repos` 去重；
     - `remove_sub_repo_ex` 卸载后若被移除的正是 `primary_repo`，自动切换为剩余首个业务仓或清空。

2. **只读参考仓持久化接口（`crates/arbiter-workspace/src/store.rs`）**：
   - `ProjectStore` 新增 `set_worktree_ref_repos`、`add_worktree_ref_repo` 与 `remove_worktree_ref_repo`，自动过滤已挂载业务仓与空串并落盘 `projects.json`。

3. **按仓异步停机 LSP 会话（`crates/arbiter-index/src/lsp_manager.rs`）**：
   - 新增 `pub async fn stop_repo_async(&self, repo_root: &Path) -> usize`：
     - 先使用既有 `normalize_repo_root(repo_root)` 规范化目标根路径；
     - 在 `self.state.write()` 写锁内递增 `guard.epoch = guard.epoch.wrapping_add(1)`，按 `normalize_repo_root(&k.repo_root).starts_with(&norm_root)` 精确匹配（利用 `Path::starts_with` 组件前缀匹配，**绝不用字符串前缀，防止 `/ws/app` 误伤 `/ws/app-v2`**）摘除 `guard.clients` 与 `guard.inflight`（`HashMap<LspKey, InflightEntry>`），并同步 `guard.last_errors.retain(...)` 清除对应错误状态；
     - 锁外关闭所有命中 `inflight` 的 `ent.cancel_tx.close()` 并向 `ent.waiters` 广播中止错误，逐一 `await client.shutdown_async()` 与 `await ent.done_rx.recv()`，返回停机活跃实例数，防止已卸载目录残留孤儿 LSP 进程。

### 13.3 规划前本地静态预检与规划指令候选仓透传（`crates/arbiter-plugin/src/openspec.rs`）

1. **零耗时本地静态预检模型与词边界精确匹配**：
   - 新增公开结构体与函数（并在 `crates/arbiter-plugin/src/lib.rs` 导出）：
     - `CandidateRepoInfo { pub name: String, pub rel_path: PathBuf, pub abs_path: PathBuf, pub is_ref_repo: bool }`
     - `PlanRepoPrecheckResult { pub zero_business_repos: bool, pub mentioned_unmounted_repos: Vec<CandidateRepoInfo> }`
     - `RepoScopeDispatchContext { pub candidate_repos: Vec<CandidateRepoInfo>, pub auto_mount_missing_repos: bool }`
     - `precheck_plan_repos(business_repo_count: usize, proposal_content: &str, unmounted_candidates: &[CandidateRepoInfo]) -> PlanRepoPrecheckResult`
   - **防误报与 `ref_repos` 边界分离**：
     - 本地静态预检（`precheck_plan_repos`）传入的候选仓**自动排除已在 `WorktreeSpec.ref_repos` 中的参考仓**（用户已明确标记参考仓时不反复弹窗骚扰）；而透传给 AI 规划指令的 `RepoScopeDispatchContext.candidate_repos` **保留 `ref_repos` 并标记 `is_ref_repo = true`**（支持 AI 在确需改代码时按需自动或建议升级为 Worktree 业务仓并去重）；
     - 扫描 `proposal_content` 前先跳过 `## Non-Goals` / `## 非目标` / `## 非目标范围` 二级章节内容（到下一个 `## ` 为止），避免「不涉及仓 X」触发误报；
     - 词边界规则：对**短名（长度 `< 3` 字符）仅匹配反引号包裹 `` `<name>` ``**；对常规仓库名（`>= 3` 字符），匹配命中起止位置的前一字符与后一字符均不得属于 `[A-Za-z0-9_./-]`（排除 `.` 与 `/` 防止 `src/app/main.rs`、`com.foo.api` 与 `rapid` 误命中）。

2. **规划指令全链路候选仓与双模式策略透传**：
   - 为 `prepare_openspec_plan_bundle_dispatch`、`prepare_openspec_stage_dispatch_ex` 与 `prepare_openspec_incremental_recompute_dispatch` 保留既有函数签名保证兼容，同时提供 `*_with_scope(..., scope_ctx: Option<&RepoScopeDispatchContext>)` 扩展函数；
   - **`prepare_openspec_stage_dispatch_ex_with_scope` 作用域限定**：仅当 `stage` 属于方案规划类阶段（`overall-design` / `design` / `specs` / `tasks` / `test-plan`）时注入 `openspec_repo_scope_audit_section(scope_ctx)`，绝不污染 `proposal` 与 `apply` 阶段指令；
   - **单→多仓 Prompt 冲突消解（关键修复）**：当初始 `business_repos.len() == 1` 且满足 `scope_ctx` 存在未挂载候选仓且 `auto_mount_missing_repos == true` 时，`prepare_openspec_plan_bundle_dispatch_with_scope` 放宽「不要生成 `overall-design.md`」绝对禁令，改写为「若经 `arbiter-ctl repo add` 自动补充后业务仓数 `>= 2`，须以当前主仓（`repo add` 响应返回之 `primary_repo`）为归属自动生成 `overall-design.md`」，并同步注入 `openspec_overall_design_skeleton_section()` 5 章骨架；
   - 统一由 `openspec_repo_scope_audit_section(scope_ctx)` 注入：
     - 未挂载候选仓清单（名称、相对路径、只读根仓路径；若 `is_ref_repo == true` 显式标注 `[当前为只读参考仓]`；自动排除已挂载仓与 SpecHub）；
     - **自动补充模式（`auto_mount_missing_repos == true`）**：确认候选仓必须改代码时，允许直接调用 `arbiter-ctl repo add <repo>` 并通过 `arbiter-ctl repo suggest <repo> --kind auto-mounted --reason "..."` 记录审计，随后基于最新全量业务仓一次性出齐方案（读取 `repo add` 返回的 `primary_repo` 与 `is_multi_repo`）；仅只读查阅时通过 `--kind reference` 建议加入参考仓；
     - **手动确认模式（`auto_mount_missing_repos == false`）**：发现漏选候选仓时，通过 `arbiter-ctl repo suggest <repo> --kind missing --pause --reason "..."` 上报并**严禁写入方案文件**，直接向用户回报暂停等待确认；
     - **多选仓安全铁律（双模式通用）**：发现已挂载业务仓完全无需改动时，**严禁 AI 自动执行 `arbiter-ctl repo remove` 或传 `--force`**，仅允许通过 `arbiter-ctl repo suggest <repo> --kind redundant --reason "..."` 交由用户决定。

### 13.4 全链路异步联动与「② 方案」工作台交互闭环（`state.rs`、`board_view.rs`、`code_view.rs`、`main.rs`）

1. **Worktree 范围边界限定与后台异步增删子仓收口（`crates/arbiter-app/src/state.rs`、`code_view.rs`、`main.rs`）**：
   - **仅对 Worktree 工作区生效**：规划前本地静态预检、候选仓透传与「② 方案」左侧栏「涉及仓库」卡片**仅在 `ws.is_worktree() == true` 时生效**，普通物理工作区与虚拟工作区完全保持既有规划与 UI 行为零回归；
   - **共享工作区锁 + 无阻塞异步读写**：`mount_sub_repo`、`mount_sub_repos_batch`、`unmount_sub_repo` 与 `convert_sub_repo_to_ref` 全部迁移为 `cx.spawn` + `background_executor` 后台异步任务，增加 `busy_repo_ops: HashSet<(Uuid, String)>`（或工作区级操作标志）防并发重入，并同步联动 `code_view.rs:1057,1059,1217,1234` 既有文件树挂载/卸载按钮接入 `busy_repo_ops` 禁用态；后台执行时先获取 `hub.repo_op_lock(ws_id)`，短持 `store` 锁克隆快照后立即释锁，锁外执行 LSP 停机与 `git worktree`，完成后重获 `store` 锁重读最新 `Workspace` 仅合并 `worktree_spec` 写回；
   - **卸载分级检查与安全清理**：UI 侧撤销自动补充 / 移除多余仓 / 转为只读参考仓前，先在后台调用 `inspect_repo_remove_readiness(&wt_path, active_change_rel_dir)`：
     - `Clean` → 直接安全移除；
     - `AutoSyncedProposalOnly` → 自动带 `clean_untracked_change_dir` 清理临时 `proposal.md` 并安全移除（无阻断死锁）；
     - `HasGeneratedPlanDocsOnly(files)` → 弹出二次确认条（列明待随同清理的该仓临时方案文档列表），用户确认后带 `clean_untracked_change_dir` 安全移除；
     - `HasBusinessChanges(guard)` → 保留原样并友好展示 `RemoveGuardError` 脏改动/未推送明细，不自动强删；
   - **IPC 停机钩子与全链路状态清理**：
     - `ArbiterApp` 初始化向 `SwarmHub` 注册 `before_repo_remove` 回调，确保 IPC 侧删仓也先行停掉对应 `wt_path` 的 LSP 会话；
     - `main.rs::render` 监听 `hub.repo_change_seq()` 变化，调用 `hub.take_repo_topology_events()`，与 UI 增删操作统一收口至 `on_workspace_repos_changed(ws_id, affected_removed_paths, cx)`：同步活跃变更 `proposal.md` 至新挂载仓、刷新 `openspec_snapshot`、重建轻索引 overlay、刷新 Git diff、调用 `hub.refresh_workspace_prompt_files(ws_id)`，**遍历清理 `open_files`、`doc_versions`、`expanded_dirs`、`selected_tree_dir`、`symbol_breadcrumbs`、`inline_peek` 中指向已移除 `wt_path` 的残余条目（虚拟只读 Tab 除外）**，并在业务仓 `1 ↔ ≥2` 切换时同步维护主仓选定与 `overall-design.md` 提示。

2. **规划前预检确认条与多条暂停续跑状态机（`crates/arbiter-app/src/state.rs`、`board_view.rs`）**：
   - `PlanPrecheckPrompt` 显式携带 `ws_id: Uuid`（`board_view.rs` 渲染前校验 `prompt.ws_id == active_ws_id`，切换工作区即不串台）；
   - 点击「一键生成方案」先判定 `ws.is_worktree()`，若是则执行 `precheck_plan_repos`（过滤掉 `ref_repos`）：`zero_business_repos` 阻断并展开「调整子仓」面板；命中 `mentioned_unmounted_repos` 弹出轻量内联确认条支持「一键补挂并继续」或「忽略继续」；
   - **多条 `--pause` 建议与转参考续跑闭环**：
     - 当存在任意 `Pending && paused_planning` 建议时，流程条明确显示「等待确认仓库范围」并禁用误导性的「标记已同步」按钮；
     - 用户在建议卡片点击「一键挂载」「设为只读参考」或「忽略」处理当前项时，**先检查是否还有其他剩余的 `Pending && paused_planning` 条目**：若仍有未决项，仅更新建议状态并执行对应挂载/转参考操作，不提前续跑；当**最后一条 `Pending && paused_planning` 建议完成决策**（或用户主动点击卡片顶部「立即按当前范围续跑」兜底按钮）时，**先同步最新 `proposal.md` 并基于当前最新全量 `business_repos`、`primary_repo` 与 `ref_repos` 重新生成最新规划指令文件**，再优先将续跑指令发回原在线 `source_agent` 会话延续讨论上下文（原会话已离线则自动回退新建首选 Agent 并携带最新指令）。

3. **「② 方案」左侧栏「涉及仓库」紧凑卡片与结构化建议卡片（`crates/arbiter-app/src/board_view.rs`）**：
   - 仅当当前工作区为 Worktree 时，左侧栏常驻「涉及仓库」紧凑卡片（不再仅在业务仓 ≥ 2 时渲染）：
     - 展示已挂载业务仓标签（业务仓 ≥ 2 时显示主仓徽标与主仓选择下拉）+ 只读参考仓徽标；
     - 提供「调整子仓」快捷 Popover 面板（一键挂载/卸载未挂载候选仓、切换只读参考仓）与「自动补充漏选仓」策略开关（实时持久化 `auto_mount_missing_repos`）；
   - 当 `FlowRuntimeOverlay.repo_scope_suggestions` 存在待处理或已自动补充条目时，渲染结构化仓库范围建议卡片（若存在 `Pending && paused_planning` 条目，卡片顶部额外提供「当前尚有 N 项暂停待确认，处理全部或点击『立即按当前范围续跑』」）：
     - `Missing`（待确认漏选）：提供「一键挂载」「设为只读参考」「忽略」（最后一项完成时自动重生成最新指令续跑）；
     - `AutoMounted`（已自动补充审计）：展示补充原因与「撤销移除」「已知晓」；
     - `Reference`（建议只读参考）：提供「设为只读参考」「忽略」；
     - `Redundant`（多余挂载提示）：提供「移除 Worktree」「转为只读参考仓」「保持不变（忽略）」。

### 13.5 存量兼容与明确不做的边界

- **向后兼容**：`WorkspaceFlowConfig.auto_mount_missing_repos` 使用 `#[serde(default = "default_true_bool")]`，`FlowRuntimeOverlay.repo_scope_suggestions` 使用 `#[serde(default)]`，`remove_sub_repo` 旧签名兼容映射到 `allow_last_business_repo: force`，存量旧工作区与历史测试零报错且默认启用自动补充模式；
- **明确不做**：不从远端自动 `git clone` 当前 `RootProject.discovered_repos` 根目录扫描范围之外的未知仓库；不对多勾选仓库执行无人确认的静默删除或由 AI 自动追加 `--force`。

---

## 14. 白盒阶段协同策略、会话身份双向对齐与看板状态瘦身设计（v7 新增）

> **架构一致性声明**：本设计严格遵循 `docs/architecture.md` 的单进程轻量协调与 JSON `#[serde(default)]` 向前兼容原则，不引入外部守护进程，不恢复旧版重型角色绑定/队形预设弹窗，也不为未声明 `model_flag` 的 CLI 猜测命令行参数。

```mermaid
flowchart TD
    Trigger["用户点击看板主推进或后端触发自动交接"] --> HasOnce{"是否指定单次微调目标?"}
    HasOnce -- "是" --> OnceTarget["采用单次选定已有会话或临时 Provider/模型（不落盘）"]
    HasOnce -- "否" --> HasWsOverride{"工作区 spec_flow.json 是否存在 stage_agent_routes 覆写?"}
    HasWsOverride -- "是" --> ReadSlot["读取工作区槽位策略 (planning / critic / implement)"]
    HasWsOverride -- "否" --> ReadGlobal["继承全局 ~/.arbiter/stage_agent_routes.json"]
    ReadSlot --> PolicyCheck{"策略 = ReusePhase 且工作区存在同 phase_tag 在线终端?"}
    ReadGlobal --> PolicyCheck
    PolicyCheck -- "是" --> ReuseTerm["复用最近同 phase_tag 在线终端并透出可读标题"]
    PolicyCheck -- "否" --> NewTerm["解析目标 Provider 与可选模型"]
    NewTerm --> FlagCheck{"CliProvider 声明了有效 model_flag 且存在覆写模型?"}
    FlagCheck -- "是" --> InjectModel["按 default_args -> model_flag -> resume 顺序注入模型"]
    FlagCheck -- "否" --> NativeDefault["沿用 CLI 本机默认配置，绝不盲塞未知参数"]
    InjectModel --> Spawn["启动终端记录 provider_name / model / phase_tag"]
    NativeDefault --> Spawn
```

```mermaid
sequenceDiagram
    participant UI as "看板 / 侧栏 / 抽屉 (arbiter-app)"
    participant PLG as "Provider & Usage (arbiter-plugin)"
    participant Hub as "SwarmHub / IPC (arbiter-swarm)"
    participant CTL as "arbiter-ctl (CLI)"

    UI->>PLG: "detect_native_default_model(provider_id)（30s TTL 缓存）"
    PLG-->>UI: "返回纯模型名（无域名混入）"
    UI->>PLG: "build_launch_command_with_model(..., model_override)"
    PLG-->>UI: "生成安全 CLI 参数序列"
    UI->>Hub: "启动终端（注入 provider_name / model / phase_tag）"
    Hub->>Hub: "9 处自动流转按 phase_tag -> 槽位 Provider -> 在线终端智能匹配"
    CTL->>Hub: "arbiter-ctl send @target / spec submit / spec reject"
    Hub-->>CTL: "返回含 display_title、provider_name 与 model 的即时/入队回执"
    Hub->>Hub: "注入 [来自 标题 (@agy-N · provider/model)]: 并持久化 from_label/to_label 到 timeline"
    UI->>Hub: "读取 peers 与 timeline_events"
    UI-->>UI: "侧栏展示 @agent_name + 完整 Tooltip；抽屉时间线支持点击聚焦在线终端"
```

```mermaid
stateDiagram-v2
    [*] --> Dispatched: "看板派发 (dispatched_at=now, seen_busy=false)"
    Dispatched --> ActiveBusy: "轮询观测目标终端进入 Busy / WaitingApproval (seen_busy=true)"
    Dispatched --> Cleared: "目标终端 Exited / 工件或提案达标 / 确认挑刺 / 用户点 ×"
    Dispatched --> Cleared: "轮询主动驱动：超过 15s 冷却期且终端持续 Idle 并满足阶段结束条件"
    ActiveBusy --> Cleared: "critic 回 Idle、收到 spec critic 上报（v8）、新一轮同步或确认通过 / apply 非人工验收清空且回 Idle / proposal_finalize 提案更新或回 Idle / 用户点 ×"
    Cleared --> [*]
```

| 状态 | 含义 | 允许触发的退出动作 |
| --- | --- | --- |
| `Dispatched` | 刚完成指令投递，终端可能处于消息注入前的短暂空闲窗口 | 进入 `ActiveBusy`；终端 `Exited`、工件/提案达标、确认挑刺、轮询主动驱动超 15s 冷却期满足阶段结束条件或手动点 `×` 清除 |
| `ActiveBusy` | 已观测到目标终端进入执行（`Busy`）或审批等待（`WaitingApproval`）态 | 满足阶段完成条件（`critic` 回 `Idle`、新一轮同步或 `set_design_critic_reviewed(Some(v))` 确认通过 / `apply` 排除 `[人工验收]` 清空回 `Idle` / `proposal_finalize` 提案更新或回 `Idle`）或手动点 `×` 清除（刷新中不再盲比存量 `design_critic_reviewed_version >= cur_ver` 防二次挑刺误清） |
| `Cleared` | 派发态结束，4 步流程条胶囊与跨 Tab 6px 状态点同步移除 | 允许发起下一轮阶段派发 |

### 14.1 3 能力槽位白盒阶段协同模型与 CLI 模型透传/探测（`provider.rs`、`usage.rs`、`flow.rs`）

1. **3 能力槽位与双层配置持久化（`crates/arbiter-swarm/src/flow.rs`）**：
   - 定义阶段槽位枚举 `StageSlot`（`Planning`、`Critic`、`Implement`）、会话复用策略 `StageSessionPolicy`（`NewSession`、`ReusePhase`）、单槽位配置 `StageRouteSlot` 与完整路由表 `StageAgentRoutes`：

   | 字段名 | 类型 | 必填 | 默认值 | 说明 |
   | --- | --- | --- | --- | --- |
   | `planning` | `StageRouteSlot` | 否 | `Default` | 「需求孵化 / 影响探索 / 修订提案 / 方案规划 / 增量重算」阶段默认策略 |
   | `critic` | `StageRouteSlot` | 否 | `Default` | 「方案挑刺 / 审查」阶段默认策略 |
   | `implement` | `StageRouteSlot` | 否 | `Default` | 「并行开发 / 任务实施 / 检查修复」阶段默认策略 |
   | `provider_id` | `Option<String>` | 否 | `None` | 目标 CLI Provider ID；`None` 表示跟随当前全局首选 Agent |
   | `model` | `Option<String>` | 否 | `None` | 显式覆写模型名；`None` 表示跟随 CLI 本机默认模型 |
   | `session_policy` | `StageSessionPolicy` | 否 | `NewSession` | `NewSession`（新建干净会话）或 `ReusePhase`（优先复用同阶段在线会话） |

   - **全局默认持久化**：新增 `~/.arbiter/stage_agent_routes.json` 读写接口（文件缺失或字段缺省时返回全默认 `StageAgentRoutes`），供所有新建与未覆写工作区继承；
   - **工作区可选覆盖**：`WorkspaceFlowConfig` 新增 `#[serde(default)] pub stage_agent_routes: Option<StageAgentRoutes>` 字段，持久化至工作区 `spec_flow.json`，支持一键清除覆写恢复跟随全局默认，保证存量工作区配置零报错反序列化。

2. **CLI 模型参数声明、去重与安全注入顺序（`crates/arbiter-plugin/src/provider.rs`、`lib.rs`）**：
   - `CliProvider` 新增 `#[serde(default)] pub model_flag: Option<String>`，为支持模型参数的内置 CLI（如 `agy`、`claude`、`codex`、`cursor-agent`、`gemini`、`opencode`、`aider` 等）声明 `"--model"`，在 `ensure_and_load_providers`（`provider.rs:242-306`）为存量 `~/.arbiter/providers/*.toml` 自动回填内置 `model_flag` 并写回，同时保留 `default_model_flag_for_bin(&provider.bin)` 运行时兜底；未声明的 CLI 保持 `None`；
   - 保留既有 `build_launch_command` 签名向下兼容（确保 `self_check.rs` 等既有调用点零破坏），新增 `build_launch_command_with_model(..., model_override: Option<&str>)`：
     - **注入条件**：仅当传入非空 `model_override`（`Some(m)` 且 `m.trim()` 非空）且解析到有效 `model_flag` 时才注入（调用方在无显式覆写的 `resume` 场景传 `None`）；
     - **去重与防崩溃**：注入前扫描 `provider.default_args`，剥离或替换同名 flag（包括 `[flag, val]`、`["-m", val]` 及 `--flag=val`/`-m=val` 形态），彻底防止用户自定义 `default_args` 手写模型参数后与注入参数重复导致 `codex`/`agy` 等 clap CLI 报参数重复错误；
     - **注入位置**：严格位于去重后的 `default_args` 之后、`effective_resume` 参数之前，确保适配 `codex --model <MODEL> resume <id>` 等子命令语法；
     - 对于未声明 `model_flag` 的 CLI 严禁猜参数硬塞，UI 同步禁用模型覆写输入并明确提示跟随 CLI 本机默认。

3. **带短缓存的本机默认模型只读探测（`crates/arbiter-plugin/src/usage.rs`、`lib.rs`）**：
   - 现有 `read_native_claude_meta` 会将 `ANTHROPIC_BASE_URL` host 拼入路由展示（`"{m} · {h}"`）。v7 在 `usage.rs` 抽离公开函数 `pub fn detect_native_default_model(provider_id: &str) -> Option<String>`（并在 `lib.rs` 导出）：
     - 仅返回纯模型名（Claude 仅读取 `~/.claude/settings.json` 的 `model` 字段，不混入端点域名），同步覆盖 `agy`、`codex`、`gemini` 等本机配置；
     - 内置 30 秒 TTL 内存缓存（`OnceLock<RwLock<HashMap<String, (Instant, Option<String>)>>>`），防止 UI 渲染帧高频重复读盘。

### 14.2 终端身份扩展、后端 `phase_tag` 智能路由与协议/时间线对齐（`terminal.rs`、`protocol.rs`、`hub.rs`、`arbiter-ctl`）

1. **终端实例、入队快照、持久化与协议结构体扩展（`terminal.rs`、`protocol.rs`、`hub.rs`）**：
   - `TerminalSpawnConfig` 与 `ManagedTerminal` 新增 `provider_name: String`、`model: Option<String>`、`phase_tag: Option<String>`（提供原子/加锁只读与更新访问方法，便于会话复用或切换阶段更新）；
   - `SavedTerminalEntry`（`hub.rs:58`、`3358`）新增 `#[serde(default)] pub model: Option<String>` 与 `#[serde(default)] pub phase_tag: Option<String>` 持久化至 `terminals.json`，避免应用重启恢复会话时 `model`/`phase_tag` 归零；
   - `PeerInfo` 新增 `#[serde(default)] pub provider_name: String`、`#[serde(default)] pub model: Option<String>`、`#[serde(default)] pub phase_tag: Option<String>`；
   - `PendingMessage`（`hub.rs:50`）入队时同步快照发送方可读头与标签字段 `from_header: String` 与 `from_label: Option<String>`，确保发送方在消息出队前退出时，`deliver_or_enqueue_locked` / `flush_inbox`（`hub.rs:424`、`1321`）仍能注入完整可读头且 `flush_inbox`（`hub.rs:1316`）补写带可读快照的 `"delivered"` `TimelineEvent`；
   - `TimelineEvent` 新增 `#[serde(default)] pub from_label: Option<String>` 与 `#[serde(default)] pub to_label: Option<String>`，在写入 `swarm-timeline.jsonl` 时持久化可读身份快照（兼容历史缺少该字段的旧记录，旧终端关闭后时间线仍可读）。

2. **9 处后端隐式 `role_bindings` 回退全面替换为 `phase_tag` 智能路由及 4 个存量单测迁移（`hub.rs`、`state.rs`）**：
   - 替换 `hub.rs` 全部分散的 `role_bindings` 依赖与回退点（共 **9 处**）：
     1. `IpcRequest::TaskAdd`（`hub.rs:2058-2062`：不再读取 `!cfg.role_bindings.implementers.is_empty()`，改为判定工作区是否存在可实施在线非 Shell 终端）
     2. `sync_and_get_flow_tasks`（`hub.rs:3888`）
     3. `flow_add_task`（`hub.rs:3958`）
     4. `flow_dispatch_task_locked`（`hub.rs:4248-4256`）
     5. `flow_submit_task`（`hub.rs:4567`）
     6. `flow_reject_task`（`hub.rs:4934`）
     7. `flow_amend_spec`（`hub.rs:5161`）
     8. `flow_dispatch_design_critic`（`hub.rs:6144`）
     9. `flow_dispatch_check_fix`（`hub.rs:6322`）
   - 统一收口为辅助路由函数 `resolve_stage_agent_in_workspace`：当工作区 `cfg.stage_agent_routes` 为 `None` 时回退读取 `self.arbiter_home/stage_agent_routes.json` 获取有效槽位 `provider_id`；按目标阶段槽位（`planning` / `critic` / `implement`）优先匹配工作区内同 `phase_tag` 的最近活跃在线非 Shell 终端（且优先排除发送者自身避免自发自收） → 再匹配有效槽位 `provider_id` 的在线终端 → 最后兜底其他在线非 Shell 终端；
   - `hub.rs:712/1793/1925` 注入终端上下文 `spec_role` 时优先基于终端 `phase_tag` 生成角色描述（`phase_tag` 为空时兼容回退 `describe_agent_spec_roles`）；
   - `hub.rs:6172` 方案挑刺指令不再写死 `@规划终端` 占位符，改为注入当前工作区最近 `planning` 在线终端可读标识（若暂无规划在线终端，则提示先执行 `arbiter-ctl peers` 确认目标 `phase_tag`）；
   - 同步迁移 `hub.rs:7388 / 7492 / 7664 / 7961` 四个依赖 `role_bindings` 区分 `planner-1`/`coder-1`/`rev-1` 的存量多终端单测，改为基于 `phase_tag` 的测试终端配置，保障 `cargo test -p arbiter-swarm` 全绿；
   - `state.rs:5969-5980` `toggle_dual_terminal_layout` 移除对 `cfg.role_bindings` 的读取，改为以当前活跃终端为主屏，副屏优先选择不同 `phase_tag` 的最近活跃在线终端，其次任一其他活跃终端。

3. **交接消息、IPC 回执与 `arbiter-ctl` 输出双向对齐（`hub.rs`、`crates/arbiter-ctl/src/main.rs`）**：
   - `hub.rs` 中 4 处终端注入消息头（行 424、1321、1378、2146）统一通过辅助函数格式化为 `[来自 标题 (@agy-N · provider/model)]:`（始终保留 `@agy-N` 供 AI 直接按 ID 回复，省略空模型段；出队消息直接复用入队快照 `from_header`）；
   - `arbiter-ctl send` 即时投递回执与忙时入队回执均携带目标可读标题与 Provider/模型信息；`SpecStatus`（`hub.rs:2270`）同步透出工作区有效 `stage_agent_routes`；`crates/arbiter-ctl/src/main.rs:82-88` 为 `Peers` 与 `SpecStatus` 补充类似 `print_repo_add_summary` 的人类可读文本摘要打印（与 JSON 输出并行输出，完整透出 `display_title`、`provider_name`、`model` 与 `phase_tag`）。

### 14.3 左侧边栏 `@agent` 展示、Worktree 紧凑自动标题与双层配置 UI（`workspace_rail.rs`、`modals.rs`、`board_view.rs`、`state.rs`）

1. **左侧边栏会话行 `@agent` 常驻与完整 Tooltip（`state.rs`、`workspace_rail.rs`）**：
   - `RailSessionEntry`（`state.rs:519`）补充 `model: Option<String>` 与 `phase_tag: Option<String>`，由工作区终端同步快照填充；
   - `workspace_rail.rs:1366` 将 `show_sess_actions` 收紧为 `is_sess_menu_open || is_sess_hovered`：活跃终端行右侧在非悬停、非打开 `...` 菜单时常驻弱化等宽 `@agent_name` 短标，仅在鼠标悬停或操作菜单打开时让位给 `...` 菜单按钮，保证当前选中行常态下即可直观辨识 `@agy-N`；
   - 活跃会话行 Tooltip 首行升级为 `标题 (@agent_name · Provider · 模型)`（模型为空时省略模型段），完整保留操作提示。

2. **Worktree 紧凑自动会话标题（仅精简 10 处阶段级，保留单任务标题，位于 `state.rs`）**：
   - 在 `state.rs` 抽离统一命名辅助函数 `format_auto_session_title(is_worktree: bool, stage_name: &str, short_title: &str) -> String`，仅覆盖 **10 处**带变更短标题后缀的阶段级自动会话标题构造点（包含 `需求孵化`、`影响探索`、`修订提案`、`方案规划`、`增量重算`、`方案挑刺`、`并行开发` 等）；**保留 `state.rs:13310` 单任务终端 `任务 #{key} · {title}` 原有格式不被截断**（因 Worktree 容器仅展示变更名、不展示子任务标题）；
   - 当 `ws.is_worktree() == true` 时，上述 10 处阶段级会话仅返回紧凑阶段名 `stage_name`；普通物理目录与虚拟工作区继续保留 `"{stage_name} · {short_title}"`，确保多变更场景下会话标题仍具辨识度。

3. **双层白盒阶段协同 UI、主按钮单次微调与预检透传（`modals.rs`、`board_view.rs`、`state.rs`）**：
   - **全局默认策略区**：收口在 `modals.rs::render_cli_settings_modal` 内嵌紧凑「阶段默认协同策略」分区，按 `规划 (planning) / 挑刺审查 (critic) / 实施 (implement)` 3 行展示 Provider、模型（无 `model_flag` 时显示禁用态并提示「跟随 CLI 默认配置」）与会话策略；
   - **工作区覆写 Popover**：替换 `board_view.rs:2950` 顶栏单一全局会话选择器，点击打开轻量工作区阶段路由 Popover，支持逐槽位覆盖配置与一键「恢复跟随全局默认」；
   - **主推进按钮白盒预览、`▾` 单次微调与 `PlanPrecheckPrompt` 透传**：看板核心主推进按钮（「一键生成方案」「增量更新方案」「派给审查做方案挑刺」「一键并行开发」）旁展示截断后的落点摘要（上限约 20 字符 + `…`，完整 `Provider · 模型 · 策略` 放于 Tooltip 防 48px 流程条窄屏挤压），点击旁侧 `▾` 可临时选择已有在线会话、Provider 或模型，**单次生效且不改写持久化策略**；在 `PlanPrecheckPrompt`（`state.rs:942`）补充 `stage_override: Option<StageDispatchOverride>` 暂存单次微调目标，确保触发 v5 预检确认条点击继续后不丢失覆写。

### 14.4 看板状态瘦身、派发态唯一收口与 3 处滞留 Bug 修复（`state.rs`、`board_view.rs`、`modals.rs`、`swarm_view.rs`）

1. **活跃派发态唯一收口至 4 步流程条（`board_view.rs`、`state.rs`）**：
   - 删除 `board_view.rs:2963-3021` 看板顶栏 2 个漂浮派发态胶囊，以及 `board_view.rs:6161-6215`「② 方案」左侧栏顶部 2 个重复派发大框；
   - 将当前处于活跃派发态的阶段唯一收口渲染到 `render_stage_stepper` 对应步骤节点内（如 `挑刺中 · @agy-7 ×`、`并行中 · @agy-8 ×`）：点击节点主体聚焦跳转到目标终端，点击 `×` 手动清除派发态；
   - 跨 Tab 时仅在对应主 Tab 标签（`① 需求` / `② 方案` / `③ 任务`）旁展示 6px 状态圆点（悬停 Tooltip 显示对应阶段、目标会话与状态）。

2. **打通 `proposal_finalize` 真实写入链路、修复 3 处派发态滞留并由轮询主动驱动防误清状态机（`state.rs`、`board_view.rs`、`swarm_view.rs`）**：
   - **激活 `proposal_finalize` 链路**：将 `state.rs:12445`、`12803`、`13952` 三处提案定稿/修订派发统一改为写入 `active_phase: Some("proposal_finalize")` 并记录派发起点 `explore_proposal_version` / `explore_proposal_sha256`（激活 `board_view.rs:904` `finalizing_proposal` 与 `state.rs:14737` `cancel_requirement_explore` 既有逻辑，彻底消除 `submit_amend_proposal_only` 首次刷新落入 `other` 分支瞬间误清缺陷），并在 `board_view.rs:2370` 与 `swarm_view.rs:1089` 补齐 `"proposal_finalize"` 阶段展示文案；
   - **轮询追踪 `seen_busy` 与主动驱动 15s 冷却期**：在 `OpenSpecDispatchState` 新增 `pub seen_busy: bool`（与 `dispatched_at: i64` 配合防派发瞬间竞态）；在 `state.rs:2704-2745` 轮询中观测到目标终端处于 `AgentState::Busy | AgentState::WaitingApproval` 时置 `seen_busy = true`，且当存在活跃 `"critic"` / `"apply"` / `"proposal_finalize"` 派发态而目标终端为 `Idle`/`Exited` 并满足 `seen_busy || elapsed >= 15s` 时**主动触发快照刷新或清除**（消除纯 `Idle` 无状态跳变导致 15s 冷却期永不触发的断路）；
   - **3 处滞留及挑刺确认/二次挑刺精准清除规则（`state.rs:11489-11546`、`14564`）**，全部分支均支持 `×` 手动结束：
     - **`"critic"`**（v8 修订：挑刺 Agent 通过 `arbiter-ctl spec critic pass|block` 上报结论同样立即清除该派发态并写入 `design_critic_verdict`，见 §15.2）：`set_design_critic_reviewed`（`state.rs:14564`）在 `version.is_some()`（确认挑刺通过）与 `version.is_none()` 时均立即清除 `"critic"` 派发态；`refresh_openspec_snapshot` 对 `"critic"` 仅在 `agent_exited`、`overlay.design_sync_in_progress`（新一轮同步）或（`seen_busy || elapsed >= 15s`）且目标终端处于 `Idle` 时清除，**不再盲比存量 `design_critic_reviewed_version >= cur_ver`**，避免同版本再次发起挑刺时被首次刷新瞬间误清；
     - **`"apply"`**：`agent_exited`、或所有**非 `[人工验收]`** 任务已完成且目标终端 `Idle`/`Exited`、或（`seen_busy || elapsed >= 15s`）且目标终端 `Idle` 且不存在非 `[人工验收]` `Doing` 任务时清除（不再被 `[人工验收]` 阻塞永留）；
     - **`"proposal_finalize"`**：补齐 `match phase` 分支，当检测到 `proposal.md` 内容/版本相对派发起点已更新、或目标终端 `Exited`、或（`seen_busy || elapsed >= 15s`）且目标终端回归 `Idle` 时清除。

3. **清理常驻黄色警告、重复操作按钮与升级抽屉时间线（`board_view.rs`、`modals.rs`、`swarm_view.rs`）**：
   - 删除 `board_view.rs:6969-6995`（「② 方案」左侧栏）、`board_view.rs:4098-4134`（「③ 任务」顶部）及 `swarm_view.rs:953-960` / `997-1004`（终端抽屉）的常驻黄色并行开发警告条；将保护提示迁入 `modals.rs::render_full_regenerate_confirm_modal` 仅当存在活跃并行开发时按需高亮提示覆盖风险，同时修正 `modals.rs:10306` 提示文案为「增量更新方案」；
   - 移除 `board_view.rs:7609`「② 方案」右侧预览栏重复的「派给审查做方案挑刺」按钮、移除 `board_view.rs:3858`「③ 任务」筛选栏重复的 `一键并行开发 (N)` 按钮、精简 `board_view.rs:7066-7098`「② 方案」左侧栏超长常驻按钮（保留 `6996-7061` `regen_popover` 次级菜单触发「全量重新生成」可达）；
   - 升级 `swarm_view.rs:1105-1175` 抽屉派发条展示可读标题、点击跳终端及 `×` 手动清除按钮；升级抽屉协同时间线优先渲染 `from_label → to_label`（如 `方案挑刺 (@agy-7) → 增量重算 (@agy-6)`），对仍在线终端支持点击直接切换聚焦。

### 14.5 存量兼容与明确不做的边界

- **向后兼容**：`CliProvider.model_flag`、`WorkspaceFlowConfig.stage_agent_routes`、`SavedTerminalEntry.{model, phase_tag}`、`PeerInfo.{provider_name, model, phase_tag}` 与 `TimelineEvent.{from_label, to_label}` 均带 `#[serde(default)]`；历史 `~/.arbiter/providers/*.toml`、`terminals.json`、`spec_flow.json`（含旧 `role_bindings`）与 `swarm-timeline.jsonl` 均可零报错反序列化并平滑兼容（`arbiter` 子仓 `proposal.md` 与需求总仓同步对齐，以总仓为准）；
- **明确不做**：不恢复旧版重型「协作设置 / 队形预设 / 手动绑定具体 `@agent` 实例」弹窗；不为未声明 `model_flag` 的 CLI 猜测并硬塞未知命令行参数，也不对已启动运行中的终端执行强制重启以切换模型；不修改普通物理目录与虚拟工作区的带变更短标题自动命名规则。

## 15. 流程条完成闭环、测试缺陷归因分流回流与会话排序稳定设计（v8 新增）

> **架构一致性声明**：本设计遵循 `docs/architecture.md` 的单进程轻量协调、本地 IPC（`arbiter-ctl` ↔ `arbiter-swarm`）与 JSON `#[serde(default)]` 向前兼容原则；所有新增运行时字段落在 `FlowRuntimeOverlay`（`~/.arbiter/workspaces/<ws>/flows/<slug>.json`），Bug 详情落盘在业务仓变更目录 `bugs/BUG-N.md`，不引入外部缺陷平台、不新增独立 Bug 状态机，也不改动 `architecture.md` 既定的 28 个 IPC 请求之外的传输协议（仅扩充 `IpcRequest` 变体）。

```mermaid
flowchart TD
    A["测试提报 Bug（UI「提 Bug」或 arbiter-ctl spec bug add）"] --> B["AI 归因并给出证据（spec bug triage，仅写建议）"]
    B --> C{"用户确认归因类型"}
    C -- "实现缺陷 impl" --> D["hub 在「Bug 修复（测试反馈）」分组生成 [Bug][Px] 修复任务"]
    C -- "方案缺陷 design" --> E["② 方案按 Bug 批量增量修订 design/specs/tasks/test-plan"]
    C -- "需求缺陷 requirement" --> F["① 需求两段式变更并同步下游"]
    C -- "非缺陷 invalid" --> G["填写原因关闭"]
    F --> E
    E --> D
    D --> H["派发修复或一键并行开发认领"]
    H --> I{"修复中是否需偏离方案?"}
    I -- "是" --> J["spec bug escalate 升级为方案缺陷"]
    J --> E
    I -- "否" --> K["修复任务进入 Review"]
    K --> L{"提报人验证"}
    L -- "不通过（审查轮次 +1）" --> H
    L -- "通过" --> M["任务完成、Bug 关闭并向 test-plan.md 追加回归用例"]
```

```mermaid
sequenceDiagram
    participant Critic as "挑刺 Agent (arbiter-ctl)"
    participant Tester as "测试 / 提报人 (UI 或 arbiter-ctl)"
    participant Planner as "规划槽位 Agent"
    participant Fixer as "实施槽位 Agent"
    participant Hub as "SwarmHub / IPC (arbiter-swarm)"
    participant UI as "看板流程条 (arbiter-app)"
    participant Doc as "变更目录 (bugs/ test-plan.md tasks.md)"

    Critic->>Hub: "spec critic pass|block \"结论\"（SpecCritic）"
    Hub->>Hub: "写 design_critic_verdict；pass 同步 design_critic_reviewed_version，block 置 None；清除 critic 派发态"
    Hub-->>UI: "轮询 overlay → 第 3 步 完成 / 挑刺阻塞"
    Tester->>Hub: "spec validate（或 UI 校验）"
    Hub->>Hub: "写 validate_snapshot（含 openspec_docs_fingerprint）"
    UI->>Hub: "刷新时读取快照，指纹不一致标记「已过期」"
    Tester->>Hub: "spec bug add（标题 / 严重级别 / 关联任务 / 附件）"
    Hub->>Doc: "写 bugs/BUG-N.md，overlay.bugs 追加记录"
    Hub->>Planner: "派发归因指令（prepare_openspec_bug_triage_dispatch）"
    Planner->>Hub: "spec bug triage N --kind ... --reason ...（confirmed=false）"
    Tester->>UI: "确认或改判归因"
    UI->>Hub: "确认归因（confirmed=true）"
    alt "impl"
        Hub->>Doc: "tasks.md 追加 [Bug][Px] 修复任务，记录 fix_task_key"
    else "design 或 requirement"
        Hub->>Hub: "revision_pending=true，待 ② 方案批量增量修订"
        Hub->>Planner: "派发方案修订指令（清除挑刺确认与 verdict）"
        Planner->>Hub: "spec add --bug N 生成修复任务；validate；sync-design"
        Hub->>Hub: "SpecSyncDesign 清除 revision_pending"
    else "invalid"
        Hub->>Doc: "close_reason 必填，关闭并追加修订记录"
    end
    Hub->>Fixer: "派发修复任务（拒绝待归因/修订中的 Bug）"
    opt "修复中需偏离方案"
        Fixer->>Hub: "spec bug escalate N --reason ..."
        Hub->>Hub: "kind=design, confirmed=true, revision_pending=true"
    end
    Fixer->>Hub: "spec submit（进入 Review）"
    Tester->>Hub: "验证通过（approve）或不通过（reject，轮次 +1）"
    Hub->>Doc: "approve：关闭 Bug，向 test-plan.md「Bug 回归用例」追加一行"
```

```mermaid
stateDiagram-v2
    [*] --> 待归因: "bug add"
    待归因 --> 修复中: "确认 impl（生成修复任务）"
    待归因 --> 修订中: "确认 design 或 requirement"
    待归因 --> 已关闭: "确认 invalid（原因必填）"
    修订中 --> 修复中: "方案修订完成并 sync-design，修复任务就绪"
    修复中 --> 修订中: "spec bug escalate"
    修复中 --> 待验证: "修复任务进入 Review"
    待验证 --> 修复中: "验证不通过（轮次 +1）"
    待验证 --> 已关闭: "验证通过（追加回归用例）"
    已关闭 --> 待归因: "必要时重新打开"
```

| 推导阶段 | 推导条件（`bug_stage(bug, tasks)`，非独立持久化状态） | 允许的后续动作 |
| --- | --- | --- |
| 已关闭 | `closed_at` 有值 | 必要时重新打开（清除 `closed_at`，回到待归因） |
| 待归因 | `triage` 为空或 `triage.confirmed == false` | AI 归因上报、用户确认或改判；**禁止派发修复** |
| 修订中 | 已确认且 `revision_pending == true` | 完成增量修订或需求变更后生成修复任务 |
| 待验证 | `fix_task_key` 对应任务处于 `Review` | 提报人验证通过 / 不通过 |
| 修复中 | 其余：修复任务处于 `Todo`/`Doing`，或 impl 类 Bug 尚未生成修复任务 | 派发或认领修复；需偏离方案时 escalate |

### 15.1 数据模型（`crates/arbiter-swarm/src/flow.rs`、`terminal.rs`、`hub.rs`）

`FlowRuntimeOverlay` 新增字段（全部 `#[serde(default)]`，存量 `flows/<slug>.json` 零报错反序列化）：

| 字段名 | 类型 | 必填 | 默认值 | 说明 |
| --- | --- | --- | --- | --- |
| `design_critic_verdict` | `Option<CriticVerdict>` | 否 | `None` | 最近一次挑刺结论；`pass` 时同时写 `design_critic_reviewed_version = Some(version)`，`block` 时将其置 `None` |
| `design_critic_dispatched_version` | `Option<u32>` | 否 | `None` | 最近一次挑刺派发对应的方案版本；所有挑刺派发路径（`flow_dispatch_design_critic` 与 UI 写 `active_phase: "critic"` 处）均写入，用于「已挑刺·待确认」 |
| `validate_snapshot` | `Option<ValidateSnapshot>` | 否 | `None` | 规范校验结果快照，重启保留 |
| `bugs` | `Vec<BugRecord>` | 否 | 空 | 测试缺陷记录 |
| `next_bug_id` | `u32` | 否 | `1`（`default_next_id`） | 下一个 Bug 编号，只增不复用 |

`CriticVerdict`：

| 字段名 | 类型 | 必填 | 默认值 | 说明 |
| --- | --- | --- | --- | --- |
| `version` | `u32` | 是 | 无 | 对应方案版本，语义与 UI `set_design_critic_reviewed` 传入的 `cur_ver` 一致 |
| `outcome` | `CriticOutcome`（`Pass` / `Block`） | 是 | 无 | 挑刺结论 |
| `summary` | `String` | 否 | 空 | 结论摘要 |
| `reporter` | `String` | 否 | 空 | `@agy-N` 或 `user` |
| `at` | `i64` | 是 | 无 | 上报时间戳 |

`ValidateSnapshot`：

| 字段名 | 类型 | 必填 | 默认值 | 说明 |
| --- | --- | --- | --- | --- |
| `ok` | `bool` | 是 | 无 | 校验是否通过 |
| `report` | `String` | 否 | 空 | 校验报告原文 |
| `fingerprint` | `u64` | 是 | 无 | 由 `arbiter-plugin::openspec_docs_fingerprint` 计算的方案文档内容指纹（由 `state.rs` 既有 `fp_opt` 逻辑下沉，hub 与 UI 共用） |
| `at` | `i64` | 是 | 无 | 校验时间戳 |
| `source` | `String` | 是 | 无 | `ui` 或 `ctl` |

`BugRecord`（`BugSeverity`：`P0`~`P3`；`BugKind`：`Impl` / `Design` / `Requirement` / `Invalid`）：

| 字段名 | 类型 | 必填 | 默认值 | 说明 |
| --- | --- | --- | --- | --- |
| `id` | `u32` | 是 | 无 | 取自 `next_bug_id` |
| `title` | `String` | 是 | 无 | 缺陷标题 |
| `severity` | `BugSeverity` | 否 | `P2` | 严重级别 |
| `related_task` | `Option<String>` | 否 | `None` | 关联原任务 key，仅关联不改写其勾选状态 |
| `reporter` | `String` | 否 | 空 | 提报人 |
| `created_at` | `i64` | 是 | 无 | 提报时间 |
| `attachments` | `Vec<String>` | 否 | 空 | 附件路径（位于 `bug-<ts>/`） |
| `doc_path` | `String` | 是 | 无 | `bugs/BUG-N.md` 相对路径 |
| `triage` | `Option<BugTriage>` | 否 | `None` | 归因：`kind`、`reason`、`suggested_by`、`confirmed: bool`、`confirmed_at: Option<i64>` |
| `revision_pending` | `bool` | 否 | `false` | 方案 / 需求缺陷的文档修订未完成 |
| `revision_dispatched_at` | `Option<i64>` | 否 | `None` | 方案修订派发时间，`SpecSyncDesign` 据此清除 `revision_pending` |
| `fix_task_key` | `Option<String>` | 否 | `None` | 修复任务 key（`spec add --bug N` 或 hub 自动生成时回填） |
| `closed_at` / `close_reason` | `Option<i64>` / `Option<String>` | 否 | `None` | 关闭时间与原因（invalid 必填原因） |
| `history` | `Vec<BugEvent>` | 否 | 空 | 修订记录：`at`、`action`、`actor`、`note` |

- **显式跳过挑刺**：沿用 `StageFlowEvent { kind: Skip, stage: "design" }`，`note` 写入 `critic_skip:v{N}`；「已跳过」徽标仅依据当前方案版本的该记录。
- **会话创建时间**：`TerminalSpawnConfig`、`ManagedTerminal`（`terminal.rs`）与 `SavedTerminalEntry`（`hub.rs`）新增 `created_at_unix: u64`（存盘字段 `#[serde(default)]`，`0` 表示未知）；spawn 时为 `0` 则填当前时间；`spawned_unix` 保持不变，仅供 CLI 会话探测使用，二者解耦。

### 15.2 IPC 与 `arbiter-ctl` 协议（`protocol.rs`、`hub.rs`、`crates/arbiter-ctl/src/main.rs`）

```bash
arbiter-ctl spec critic pass|block "<结论>"
arbiter-ctl spec bug add <标题...> [--severity P0|P1|P2|P3] [--task <key>] [--body <md> | --stdin] [--attach <path>...]
arbiter-ctl spec bug triage <id> --kind impl|design|requirement|invalid --reason "<原因>"
arbiter-ctl spec bug escalate <id> --reason "<原因>"
arbiter-ctl spec bug list
arbiter-ctl spec add <任务标题...> [--group <分组>] [--bug <id>]
```

| IPC 变体 / 字段 | 说明 |
| --- | --- |
| `SpecCritic { verdict, summary }` | 写 `design_critic_verdict`；`pass` 同步 `design_critic_reviewed_version`，`block` 置 `None`；清除 `"critic"` 派发态 |
| `SpecBugAdd` / `SpecBugTriage` / `SpecBugEscalate` / `SpecBugList` | Bug 提报、归因建议（`confirmed=false`）、升级（直接 `kind=Design`、`confirmed=true`、`revision_pending=true`）与列表 |
| `TaskAdd.bug_id: Option<u32>`（`#[serde(default)]`） | 关联 Bug 并回填 `fix_task_key` |
| `SpecValidate` 扩展 | 执行完成后写入 `validate_snapshot`（`source = "ctl"`）；UI 校验经 `set_validate_snapshot` 写入（`source = "ui"`） |

hub 规则：

1. 用户确认 impl 后，hub 在 `tasks.md`「Bug 修复（测试反馈）」分组追加 `[Bug][Px] 修复 BUG-N：<标题>（关联 #task）`（只在文件末尾追加，沿用 `TaskAdd` 原子追加路径）；
2. 确认 design / requirement 后置 `revision_pending = true`；确认 invalid 后必须填原因并关闭；
3. `flow_dispatch_task_locked` 拒绝派发关联 Bug 处于待归因或修订中的任务；
4. 记录方案修订派发时，清除 `design_critic_verdict` 与 `design_critic_reviewed_version`，并写入 `revision_dispatched_at`；`SpecSyncDesign` 时清除 `revision_dispatched_at` 有值的 Bug 的 `revision_pending`；
5. 关联任务被 `approve`（即提报人验证通过）时关闭 Bug，并向 `test-plan.md`「## 3. Bug 回归用例（测试反馈）」追加一行回归用例；`reject` 沿用既有审查轮次 +1；
6. `bugs/BUG-N.md` 仅由 hub 写入主业务仓变更目录，内容含描述、附件引用、归因结论与修订记录，每次状态变化追加一条。

### 15.3 Plugin 指令（`crates/arbiter-plugin/src/openspec.rs`、`lib.rs`）

- **挑刺指令**：末尾明确要求审查完成后执行 `arbiter-ctl spec critic pass|block "结论"`；
- **`prepare_openspec_bug_triage_dispatch`**：交给规划槽位，要求对照 Bug、现有方案与代码给出归因类型与证据，并执行 `spec bug triage`；
- **`prepare_openspec_bug_design_revision_dispatch(bugs)`**：同一轮多个方案缺陷合并为一次增量修订，原地修订受影响的 `design.md` 章节与 Mermaid 图、`specs/`、`tasks.md`、`test-plan.md`，用 `spec add --bug N` 生成修复任务，最后依次执行 `validate` 与 `sync-design`；
- **`[Bug]` 任务派发指令**：追加 escalate 纪律——严禁偏离现有方案直接改代码，发现方案问题必须 `spec bug escalate`；
- **`render_bug_regression_case`**：回归用例追加模板；
- **增量重算指令**：附未关闭的 requirement 类 Bug 清单；
- **`openspec_docs_fingerprint`**：由 `state.rs` 既有指纹计算下沉，供 hub 与 UI 共用。

### 15.4 流程条完成判定（`crates/arbiter-app/src/board_view.rs`、`state.rs`）

```text
// ② 方案 第 3 步（挑刺审查 & 规范校验）
verdict_ok   = overlay.design_critic_verdict.outcome == Pass && verdict.version == cur_ver
skip_marked  = stage_history 存在 kind == Skip && note == "critic_skip:v{cur_ver}"
step3_done   = verdict_ok || skip_marked
badge        = if critic_running            -> None（节点展示派发态）
               elif skip_marked             -> "已跳过"
               elif verdict.outcome == Block && 版本对齐 -> "挑刺阻塞"（不算完成）
               elif verdict_ok              -> "已通过"
               elif design_critic_dispatched_version == Some(cur_ver) -> "已挑刺·待确认"
               else                         -> "未审查"
validate_badge = validate_snapshot: ok && 指纹一致 -> "校验通过"; !ok -> "校验失败"; 指纹不一致 -> "已过期"
// 方案或需求版本升级、方案修订派发后：verdict / reviewed_version 失效，重新审查

// ③ 任务
real_tasks   = tasks.filter(!is_manual_acceptance_task)
manual_doing = tasks.filter(is_manual_acceptance_task && 未完成).count()   // 「验收中 N」
step2_done   = real_tasks 无 Todo/Doing
step3_done   = real_tasks 全部 Done && 审查队列为空 && (自检项全部通过 || 未配置自检项)
step4_done   = 已执行归档 || (全部任务完成 && 无待交付仓库)
// 另展示 Bug 计数：待归因 / 修复中 / 待验证；② 存在 revision_pending 的方案缺陷显示「待修订（Bug N）」
```

- 第 3 步节点常驻内联动作「✓ 标记通过 / 重新挑刺 / 校验规范」（进行中或任务已开始后均保留）；人工标记通过写入 `design_critic_verdict`（`reporter = "user"`）。任务已开始时，主推进按钮仍为「进入 ③ 任务」；
- 校验结果由 `validate_snapshot` 恢复到 `board_validate_reports`，刷新时以 `openspec_docs_fingerprint` 比对，不一致置 `stale = true`；
- 删除 `board_view.rs` 中「存在非 Todo 任务即推断为已跳过」的两处逻辑（`render_stage_stepper` 的 `s3_badge` 与方案阶段另一处徽标）。

### 15.5 Bug UI、附件与归档联动（`modals.rs`、`board_view.rs`、`state.rs`、`swarm_view.rs`）

- 「提 Bug」入口位于「③ 任务」流程条与筛选栏，打开富文本弹窗：复用 `render_rich_brief_editor`，`RichBriefTarget` 新增 `Bug`；填写标题、严重级别（P0–P3）、关联任务、复现步骤 / 期望 / 实际，支持粘贴截图与文件；
- 附件目录 `bug-<ts>/`，生成规则与 `amend-<ts>`（`state.rs` 既有 `candidate_id` 逻辑）一致，与需求孵化 `disc-`、需求变更 `amend-` 目录严格隔离；
- Bug 卡片提供：触发 AI 归因、确认 / 改判归因、关闭（invalid 须填原因）、派发修复、验证通过 / 不通过（复用任务 approve / reject，不新增独立 Bug 状态机）；
- 阶段交付弹窗展示未关闭 Bug 数；「归档收尾」对存在未关闭 Bug 或方案缺陷对应文档未同步的情况给出软提示，**不阻断**；
- 未经用户确认归因的 Bug，UI 与 hub 均不得派发修复。

### 15.6 会话列表排序稳定（`state.rs`、`hub.rs`、`terminal.rs`）

- 创建时间首次 spawn 时记录并持久化；`restore_saved_terminals_for` 与重新启动已退出会话时透传原 `created_at_unix`；
- 侧栏 `RailSessionEntry.sort_ts` 在线会话取 `u64::MAX / 2 + (created_at_unix > 0 ? created_at_unix : 终端序号)`，不再使用 `spawned_unix`；在 `sort_ts` 相同时再按 `@agy-N` 序号倒序（新建在上）；
- 存量会话 `created_at_unix == 0` 时按终端序号兜底；排序与 CLI 会话探测所用 `spawned_unix` 完全解耦，不影响既有会话识别。

### 15.7 存量兼容与明确不做的边界

- **向后兼容**：`FlowRuntimeOverlay` 新增字段、`SavedTerminalEntry.created_at_unix`、`TaskAdd.bug_id` 均带 `#[serde(default)]`；`bugs/` 目录不存在时按空处理；
- **风险与降级**：挑刺 Agent 未上报结论时，节点显示「已挑刺·待确认」并保留内联人工兜底；`bugs/BUG-N.md` 写盘失败时不创建 overlay 记录，避免文档与状态脱节；
- **明确不做**：不对接 TAPD / Jira 等外部缺陷平台；不新增独立 Bug 看板或独立 Bug 状态机（阶段由 `bug_stage` 推导）；不对未经用户确认归因的 Bug 自动派发修复；不改写已完成任务的勾选状态。

---

## 16. 统一环境 PATH 探测、LSP 远端版本检测与管理中心重构，及多需求并行看板拍板工作区隔离设计（v9 新增）

### 16.1 统一登录 Shell PATH 探测、注入与运行期继承（`crates/arbiter-index` & `crates/arbiter-app`）

```mermaid
flowchart TD
    App["arbiter-app 启动 / refresh_env_probe_disk<br/>调用 set_extra_search_paths(collect_search_paths())"]
    Fallback["兜底读取 ~/.arbiter/cache/env_probe.json<br/>（当未显式注入或单测/独立调用时）"]
    Scan["扫描常见工具链与版本管理器目录<br/>/Library/soft/node/*/bin · nvm · fnm · volta<br/>mise · asdf · nodenv · pyenv · bun · Homebrew · Cargo · Go"]
    Proc["进程自身 PATH"]
    Unified["lsp_registry::enriched_search_dirs / build_enriched_path<br/>（移除 lsp_bridge.rs 重复实现 · Unix 校验 0o111 可执行位）"]

    App --> Unified
    Fallback --> Unified
    Scan --> Unified
    Proc --> Unified

    Unified --> P1["PrereqEnv::probe_system<br/>npm / go / python3 / rustup / curl / unzip / brew"]
    Unified --> P2["resolve_generic_lang_spec / probe_binary_version<br/>（保障 #!/usr/bin/env node 子进程 PATH 完整）"]
    Unified --> P3["detect_installed_jdtls & shell_path_prefix<br/>（后台安装/升级脚本 PATH 继承）"]
```

1. **统一 `enriched_search_dirs` 单一真相源（`lsp_registry.rs` & `lsp_bridge.rs`）**：
   - 在 `crates/arbiter-index/src/lsp_registry.rs` 维护静态 `OnceLock<RwLock<Vec<PathBuf>>>` 缓存并导出 `pub fn set_extra_search_paths(paths: Vec<PathBuf>)`，同时导出 `pub(crate) fn enriched_search_dirs(prefix: &[PathBuf]) -> Vec<PathBuf>`、`pub(crate) fn build_enriched_path(prefix: &[PathBuf]) -> OsString` 与 `pub fn resolve_executable_with_prefix(cmd: &str, prefix: &[PathBuf]) -> Option<PathBuf>`；
   - 删除 `crates/arbiter-index/src/lsp_bridge.rs` 中重复定义的 `enriched_search_dirs`、`build_enriched_path` 与 `resolve_executable_in_enriched_path`，改为直接调用 `lsp_registry.rs` 的统一实现（通过 `lib.rs` re-export `set_extra_search_paths`）；
   - `enriched_search_dirs` 按优先级顺序去重拼接：① `prefix`（如 `~/.arbiter/tools/lsp/*` 受管目录）→ ② `set_extra_search_paths` 注入的登录 Shell 路径（若为空则兜底直读 `~/.arbiter/cache/env_probe.json` 中的 `search_paths`）→ ③ 本机版本管理器与标准目录扫描（`/Library/soft/node/*/bin`、`$NVM_DIR/versions/node/*/bin`、`~/.nvm/versions/node/*/bin`、`~/.local/share/fnm/node-versions/*/installation/bin`、`~/.volta/bin`、`~/.local/share/mise/shims`、`~/.asdf/shims`、`~/.nodenv/shims`、`~/.pyenv/shims`、`~/.bun/bin`、`/opt/homebrew/bin`、`/usr/local/bin`、`/usr/local/go/bin`、`~/.cargo/bin`、`~/.local/bin`、`~/go/bin`、`/usr/bin`、`/bin`、`CARGO_HOME/bin`）→ ④ 当前进程 `std::env::var_os("PATH")`。
2. **Unix 可执行权限校验与全链路覆盖**：
   - `resolve_explicit_executable` 与 `resolve_candidate_in_dir` 在 `#[cfg(unix)]` 下通过 `std::os::unix::fs::PermissionsExt` 检查 `meta.permissions().mode() & 0o111 != 0`，跳过不可执行普通文件；
   - 该统一路径同时覆盖 `PrereqEnv::probe_system`（`npm`、`go`、`python3`、`rustup`、`curl`、`unzip`、`gzip` 及 `brew` 探测）、`shell_path_prefix`（保证后台安装/升级脚本在 GUI 下也能找到 `node`/`npm`/`go`）、`resolve_generic_lang_spec`（子进程启动注入完整 `PATH`，确保 `#!/usr/bin/env node` 驱动的 `vtsls`、`vue-language-server`、`intelephense`、`basedpyright-langserver` 正常运行）、`probe_binary_version` 与 `detect_installed_jdtls`。
3. **应用层路径同步注入与前置报错去重（`crates/arbiter-app/src/state.rs`）**：
   - 在 `state.rs` 应用启动环境初始化完成及 `refresh_env_probe_disk` 完成后立即调用 `arbiter_index::set_extra_search_paths(collect_search_paths())`；
   - 修复 `state.rs::run_lsp_install_action`：当 `plan.manual_guide` 已包含 `plan.command_preview` 时不再重复拼接第二遍 `手动执行命令：\n{command_preview}`，避免错误提示与弹窗日志冗余重复。

### 16.2 全语言远端版本检测、本地缓存与按需升级显隐准则（`lsp_installer.rs` / `lsp_registry.rs` / `lsp_bridge.rs` / `state.rs`）

1. **`LspVersionStatus` 数据结构与缓存契约**：
   ```rust
   #[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
   pub struct LspVersionStatus {
       pub lang_id: LspLangId,
       #[serde(default)]
       pub current_version: Option<String>,
       #[serde(default)]
       pub current_build_id: Option<String>,
       #[serde(default)]
       pub latest_version: Option<String>,
       #[serde(default)]
       pub latest_build_id: Option<String>,
       #[serde(default)]
       pub update_available: bool,
       pub source: LspInstallSource,
       #[serde(default)]
       pub checked_at_unix: u64,
       #[serde(default)]
       pub remote_note: Option<String>,
   }
   ```
   | 字段名 | 类型 | 必填 | 默认值 | 说明 |
   | --- | --- | --- | --- | --- |
   | `lang_id` | `LspLangId` | 是 | — | 8 类语言枚举标识 |
   | `current_version` | `Option<String>` | 否 | `None` | 本地展示版本号（如 `1.64.0` / `0.18.1`） |
   | `current_build_id` | `Option<String>` | 否 | `None` | 本地精确比对标识（如 `jdtls` JAR 构建时间戳、`rust-analyzer` 日期 `2025-03-31`） |
   | `latest_version` | `Option<String>` | 否 | `None` | 远端最新展示版本号；离线或不支持检测时为 `None` |
   | `latest_build_id` | `Option<String>` | 否 | `None` | 远端最新精确比对标识 |
   | `update_available` | `bool` | 否 | `false` | 严格确认远端新版高于本地时为 `true` |
   | `source` | `LspInstallSource` | 是 | — | 探测到的安装来源分类 |
   | `checked_at_unix` | `u64` | 否 | `0` | 最近远端探测 Unix 秒级时间戳 |
   | `remote_note` | `Option<String>` | 否 | `None` | 来源边界提示（如 `Rustup` 随 toolchain 维护说明、离线或非 `jdtls` 后端抑制说明） |
   - **磁盘缓存契约**：落盘路径 `~/.arbiter/cache/lsp_version_status.json`，TTL 为 `6 * 3600` 秒（6h），采用 `.tmp` + `rename` 原子写盘；`open_lsp_settings` 先调用 `load_cached_lsp_version_statuses` 立即展示缓存，再在后台异步触发 `probe_and_check_lsp_updates(&home, &cfg, &probes, force_remote)`（`std::thread::scope` 并发经统一 PATH 查到的 `curl -fsSL --connect-timeout 3 --max-time 4` 查询，未过期且非强制刷新且本地版本未变时复用缓存）。

2. **全 8 语言远端版本源与精确比对规则**：

   | 语言 / 来源 | 远端数据源 | 本地提取与精确比对规则 | 边界处理 |
   | --- | --- | --- | --- |
   | **TypeScript (`vtsls`) / Vue / PHP (`intelephense`)** | `https://registry.npmjs.org/<encoded_pkg>/latest`（`version` 字段） | 语义化版本元组比对（过滤预发布标签） | 配置自定义命令覆写时跳过远端比对 |
   | **Python (`basedpyright`)** | `lsp/node` 或全局 npm 来源查 `https://registry.npmjs.org/basedpyright/latest`；`lsp/python` venv 来源查 `https://pypi.org/pypi/basedpyright/json`（`info.version`） | 语义化版本元组比对 | `pyright-langserver` 备选时仅展示本地版本 |
   | **Go (`gopls`)** | `https://proxy.golang.org/golang.org/x/tools/gopls/@latest`（`Version` 字段去 `v`） | 比对 `gopls version` 提取版本元组 | — |
   | **C/C++ (`clangd`)** | `https://api.github.com/repos/clangd/clangd/releases/latest`（`tag_name`） | 主版本/点分版本元组比对 | `SystemExternal` 有新版时按钮标「安装托管版 vX.Y.Z」，安装至 `~/.arbiter/tools/lsp/clangd` 不改动系统文件 |
   | **Rust (`rust-analyzer`)** | `https://api.github.com/repos/rust-lang/rust-analyzer/releases/latest`（`tag_name` 为 `YYYY-MM-DD`） | `lsp_registry.rs` 扩展提取 `--version` 括号内 `YYYY-MM-DD` 日期写入 `current_build_id`；`ArbiterManaged` 优先按日期字符串字典序比对，缺失日期回退版本比对 | **`LspInstallSource::Rustup`**：强制 `update_available = false`，`remote_note = "随 rustup toolchain 维护（执行 rustup update）"`，不常驻主「升级」按钮 |
   | **Java (`jdtls`)** | `ArbiterManaged` 查 `https://download.eclipse.org/jdtls/snapshots/latest.txt`（解析 `jdt-language-server-<ver>-<ts>.tar.gz`）；`Homebrew` 查 `https://formulae.brew.sh/api/formula/jdtls.json`（`versions.stable`） | 修改 `lsp_bridge.rs::detect_jdtls_version_from_bin` 同时保留 `org.eclipse.jdt.ls.core_<ver>.<ts>.jar` 的展示版本（`<ver>`）与完整构建时间戳（`<ts>`），Snapshots 以 `<ts>`（回退版本元组）精确比对 | 当 `cfg.java.backend != JavaBackendKind::Jdtls` 时抑制 `jdtls` 升级提示（`update_available = false`） |

3. **升级按钮显隐决策表与顶栏聚合操作**：
   - `update_available == true`：高亮展示 `有新版本 vX.Y.Z` 徽标 + 主操作按钮（`ArbiterManaged` / `Homebrew` 标 **「升级 vX.Y.Z」**；`SystemExternal` 标 **「安装托管版 vX.Y.Z」**）；
   - `!update_available && latest_version.is_some()`：展示弱化 `已是最新` 状态标签，**隐藏主「升级」按钮**；
   - `latest_version.is_none()`（离线/限流失败/自定义命令/`Rustup`）：仅展示本地版本与 `remote_note`（若有），**不误报「已是最新」也不常驻主「升级」按钮**；
   - 强制覆盖重装 / 刷新的兜底入口统一收纳在详情区折叠的「高级配置」内；
   - **顶栏聚合更新**：提供 **「检查更新」**（触发 `check_lsp_updates_async(true)`）与 **「一键升级 (K)」**（仅当存在 `K >= 1` 个 `update_available == true` 且为托管可自动升级语言时激活，其余情况置灰或隐藏；点击后将待升级列表写入 `lsp_batch_upgrade_queue`，在后台按顺序串行执行每项前置 `stop_lang_async` + 升级 + 重探，中途失败即中止队列并保留错误日志）。

### 16.3 独立 LSP 管理中心重构（`lsp_ui.rs` / `state.rs` / `main.rs`）

```mermaid
flowchart TD
    Modal["独立 LSP 语言服务管理中心（默认 900×640 · 可调尺寸）"]
    Header["顶部紧凑 Header：标题 + 状态统计 +「检查更新」+「一键升级 (K)」+ 关闭<br/>（下挂单行压缩任务进度/报错条 + pending_uninstall_lsp 确认条）"]
    Tabs["3 分段控制：语言服务 (8) | 运行与诊断 (N · 异常红点) | 调度设置"]

    Modal --> Header --> Tabs

    Tabs --> T1["分段 1 · 语言服务 (8) · Master-Detail 双栏"]
    T1 --> Left["左栏 (~220px) 8 语言导航列表<br/>启用开关状态 · 运行态圆点 · 来源/版本摘要 · 新版角标"]
    T1 --> Right["右栏 选中语言专属详情区<br/>1. Hero 摘要卡（启停/版本/按需升级或安装托管版/卸载，无禁用垃圾桶假按钮）<br/>2. 语言专属配置（Java 按 backend 条件渲染；项目 JDK 池可折叠限高）<br/>3. 前置依赖探测路径摘要（npm/node/go/python3 等）<br/>4. 折叠「高级配置」（自定义命令/参数/Root Markers/强制重装）+ 单一保存按钮"]

    Tabs --> T2["分段 2 · 运行与诊断 (N)"]
    T2 --> Diag["活跃/异常实例列表（重启/停止/当前文件快捷启停）<br/>+ 点击实例切换查看对应最近 200 行 stderr 日志 & 一键复制"]

    Tabs --> T3["分段 3 · 调度设置"]
    T3 --> Sched["全局并发数 (1-8) · 空闲淘汰 · 轻索引释放阈值<br/>托管根目录展示 · 一键重探本机 Shell 环境"]
```

1. **状态收口至 `ArbiterApp`（移除 `lsp_ui.rs` 全局 `static EXPANDED: OnceLock`）**：
   - 新增枚举 `pub enum LspSettingsTab { Services, Diagnostics, Scheduling }`；
   - `ArbiterApp` 新增状态：`lsp_settings_tab: LspSettingsTab`、`lsp_selected_lang: LspLangId`、`lsp_selected_diag_key: Option<LspKey>`、`lsp_java_runtimes_expanded: bool`、`lsp_advanced_expanded: HashSet<LspLangId>`、`lsp_version_statuses: HashMap<LspLangId, LspVersionStatus>`、`lsp_checking_updates: bool`、`lsp_batch_upgrade_queue: Vec<LspLangId>`。
2. **布局瘦身与交互去噪**：
   - 弹窗默认尺寸微调至 `900×640`（`box_size("lsp-settings", 900.0, 640.0)`），移除分散在全页的 4 处以上重复「保存配置 / 重新检测」按钮与灰色禁用垃圾桶「外部已有」假按钮；
   - Java 详情区按 `cfg.java.backend` 条件渲染：仅 `JavaBackendKind::Jdtls` 渲染 `jdtls` 路径、服务运行 JDK（≥21）、可折叠限高的项目运行时 JDK 池与 Lombok/共享索引开关；切换至 `JavaAnalyzer` / `IntellijServer` / `Custom` 时隐藏上述 `jdtls` 专项区块，直接展示对应后端命令/参数配置；
   - 「运行与诊断」将原底部的活跃会话池与 stderr 诊断日志整合为一页，支持多实例同时存在时点击切换查看各自最近 200 行 stderr；
   - 核对 `main.rs` 顶栏 `LSP` 入口与全局 `Esc` 优先级（`pending_uninstall_lsp` → `show_lsp_settings`）。

### 16.4 多需求并行看板切换与拍板工作区隔离修复（`state.rs` / `board_view.rs` / `modals.rs` / `swarm_view.rs` / `openspec.rs`）

```mermaid
sequenceDiagram
    participant U as 用户
    participant App as ArbiterApp (state.rs)
    participant BG as 后台任务
    participant View as board_view / modals

    U->>App: select_workspace(ws_B) / switch_flow_to_change
    App->>App: 立即关闭未提交拍板/新建弹窗 & 清空草稿状态 + 置 pending_*_clear=true
    App->>App: 递增 openspec_refresh_seq (seq=10) & openspec_loading=true
    Note over View: 加载空窗期 render_stage_stepper 回退 cfg.spec_root/active_change 判 proposal 存在性<br/>render_requirement_subview 展示加载态，不误显「拍板生成 proposal.md」
    BG-->>App: 返回旧工作区 ws_A 或旧 seq=9 的快照 / 漂移结果
    App->>App: 校验 ws_id == active_workspace_id 且 seq == current_seq → 丢弃过期结果

    U->>App: 打开 ws_B 拍板弹窗
    App->>App: 消费 pending_amend_input_clear 清空 EditorState，捕获锁定 ModalTargetContext(ws_B, root, change)
    U->>App: 点击提交（随后用户迅速切到 ws_C）
    BG-->>App: 派发回调返回 target_ws_id=ws_B
    App->>App: 校验 target_ws_id 与 ModalTargetContext 一致后写入 ws_B 状态；<br/>因 active_workspace_id == ws_C != ws_B，禁止切换 Tab/聚焦终端
```

```mermaid
stateDiagram-v2
    [*] --> 切换工作区或变更: select_workspace / switch_flow_to_change
    切换工作区或变更 --> 快照加载中: openspec_loading=true · seq+1 · 关弹窗并置 pending_clear
    快照加载中 --> 就绪态: ws_id 与 seq 均匹配写回 openspec_snapshot(ws_id)
    快照加载中 --> 丢弃过期回包: ws_id 或 seq 不匹配
    就绪态 --> 弹窗上下文锁定: 打开拍板/新建弹窗捕获 (ws_id, spec_root, change)
    弹窗上下文锁定 --> 目标隔离提交: 提交按锁定 target_ws_id 执行 · Prompt 落盘 workspaces/{ws_id}/prompts/
```

1. **工作区隔离 Map 与首次切入默认落点（`state.rs` / `board_view.rs` / `swarm_view.rs`）**：
   - 将 `ArbiterApp.board_sub_view: BoardSubView` 升级为 `board_sub_views: HashMap<WorkspaceId, BoardSubView>`，提供 `active_board_sub_view(&self) -> BoardSubView` 与 `set_active_board_sub_view(&mut self, view: BoardSubView)`；`board_view.rs` 与 `swarm_view.rs` 全部改用该读写接口；
   - 首次切入某工作区（`board_sub_views` 尚无记录）且当前处于 `amend_explore` 探索态或尚未生成非空 `proposal.md` 时，默认落到 `BoardSubView::Requirement`（已有记录的工作区还原各自上次停留子视图）；
   - 将 `amend_explore_session_choice: Option<BoardSessionChoice>` 升级为 `amend_explore_session_choices: HashMap<WorkspaceId, BoardSessionChoice>`（与 `board_dispatch_session` 保持一致按工作区隔离）。
2. **工作区/变更切换清理与延迟清控件守卫（`state.rs`）**：
   - `select_workspace` 与 `switch_flow_to_change` 统一关闭 `show_amend_modal`、`show_new_req_modal`、`bug_modal_open`，重置 `amend_modal_two_phase`、`amend_draft_has_text`、`discovery_draft_has_text`、`amend_modal_attachments`、`board_discovery_attachments`、`promoting_discovery_id`、`board_discovery_selected_id`、`amend_modal_target`、`new_req_modal_target`、`board_overview_changes`；
   - 由于 `select_workspace` 与 `switch_flow_to_change` 签名不持有 `window: &mut Window`（无法直接调用 `EditorState::set_value`），新增 `pending_amend_input_clear: bool` 与 `pending_discovery_input_clear: bool`（切换时置 `true`），在 `open_amend_requirement_modal`、`open_new_req_modal` 与 `finalize_discovery_to_proposal` 读取输入前先消费并清空 `amend_modal_input`、`board_discovery_input`、`board_quick_slug_input`，确保跨需求绝不残留上一需求的文本。
3. **拍板/变更/新建弹窗上下文强绑定（`state.rs` / `modals.rs`）**：
   - 新增 `ModalTargetContext { workspace_id: WorkspaceId, workspace_name: String, spec_root: Option<PathBuf>, change_slug: Option<String> }` 及字段 `amend_modal_target: Option<ModalTargetContext>`、`new_req_modal_target: Option<ModalTargetContext>`；
   - 打开弹窗时捕获目标工作区/变更上下文，`modals.rs::render_amend_requirement_modal` 与 `render_new_req_modal` 头部渲染目标工作区名称与变更标识徽标；
   - `dispatch_amend_explore_internal`、`submit_amend_proposal_only` 与 `finalize_discovery_to_proposal` 提交时校验上下文与 `target_ws_id` 一致，严格读取 `target_ws_id` 的配置与磁盘路径（`finalize_discovery_to_proposal` 消费 `pending_discovery_input_clear` 后严禁读取残留草稿或无归属快照）。
4. **快照代次与归属守卫、加载态防误触及异步焦点防护（`state.rs` / `board_view.rs`）**：
   - 新增 `openspec_snapshot_ws_id: Option<WorkspaceId>`、`openspec_refresh_seq: u64` 与 `external_drift_probe_seq: u64`；
   - `refresh_openspec_snapshot_with_fetch` 递增 `openspec_refresh_seq`，异步回调校验 `app.active_workspace_id == Some(ws_id) && app.openspec_refresh_seq == req_seq` 才写回 `openspec_snapshot` 与 `openspec_snapshot_ws_id` 并清零 `openspec_loading`；
   - `resolve_active_spec_root_and_change(ws_id)` 仅在 `self.openspec_snapshot_ws_id == Some(ws_id)` 时读取 `openspec_snapshot`，否则回退 `self.hub.workspace_flow_config(ws_id)`；
   - `board_view.rs::render_stage_stepper` 在 `snap_opt` 为 `None` 时回退 `cfg.spec_root` + `cfg.active_change` 读取本地 `proposal.md` 判定 `prop_exists_nonempty`，且在 `app.openspec_loading && snap_opt.is_none()` 加载空窗期抑制/禁用「拍板生成 proposal.md」误渲染；`render_requirement_subview` 在 `app.openspec_loading && snap_opt.is_none()` 时渲染加载提示态而非「尚未加载 OpenSpec 规范目录」；
   - `check_external_proposal_drift` 按 `external_drift_probe_seq` 校验后才复位 `external_drift_probing` 与写回漂移结果；
   - `dispatch_amend_explore_internal`、`submit_amend_proposal_only`、`finalize_discovery_to_proposal` 异步回调仅在 `app.active_workspace_id == Some(target_ws_id)` 时切换 `app.active_tab = MainTab::Swarm` 及聚焦终端。
5. **两段式探索与拍板 Prompt/Summary 工作区私有落盘（`openspec.rs` / `lib.rs` / `state.rs`）**：
   - `crates/arbiter-plugin/src/openspec.rs` 新增 `pub fn prepare_openspec_amend_explore_dispatch_with_prompt_dir(prompt_dir: Option<&Path>, spec_root: Option<&Path>, ...)`（原 `prepare_openspec_amend_explore_dispatch` 保留签名并委托 `prompt_dir = None`），由 `crates/arbiter-plugin/src/lib.rs` 导出；
   - `state.rs::dispatch_amend_explore_internal` 传入 `Some(&Self::discovery_prompts_root(ws_id))` 作为 `prompt_dir`、`Some(&root)` 作为 `spec_root`；`state.rs::submit_amend_proposal_only` 将 `prepare_openspec_proposal_finalize_dispatch` 首参由 `Some(&root)` 修正为 `Some(&Self::discovery_prompts_root(ws_id))`，确保全部阶段草稿落盘于 `~/.arbiter/workspaces/{ws_id}/prompts/`。

### 16.5 存量兼容、边界条件与风险降级

- **缓存与探测容错**：`~/.arbiter/cache/env_probe.json` 或 `~/.arbiter/cache/lsp_version_status.json` 不存在或反序列化失败时自动回退为空/重新探测，不阻断应用启动或弹窗打开；
- **网络与 GitHub API 限流降级**：`probe_and_check_lsp_updates` 中任意单语言 HTTP 请求超时/403 限流时仅置该语言 `latest_version = None`、`update_available = false`，不误报最新也不阻塞其余语言探测；
- **API 兼容性**：`prepare_openspec_amend_explore_dispatch` 等原有公开函数签名完全保留，新增带 `_with_prompt_dir` 后缀扩展函数确保既有单测与外部调用零破坏；
- **明确不做**：不自动修改用户本地 `~/.zshrc` / `~/.bashrc` 等 Shell 配置文件；不对外部系统路径（`/usr/bin/clangd` 等）执行原地覆写或自动卸载；不跨工作区共享未提交编辑草稿。

---

## 17. 原生终端复制滚屏修复与现代终端能力全面增强设计（v11 新增）

### 17.0 架构一致性说明

本节设计与仓内 `docs/architecture.md` 保持完全一致：
- 继续沿用单进程 `gpui-kit` GPU 原生渲染架构与 `portable-pty` + `alacritty_terminal 0.26` 终端引擎，不引入 WebView、重型调试器或外部守护进程；
- 保留各家原生 CLI TUI 体验与按键语义，仅补齐防误触边缘自动滚屏、Capture 阶段框选滚轮接管、滚动条与搜索/右键/链接/缩放/协议回写能力；
- 终端偏好配置文件落盘 `~/.arbiter/terminal.json`（与 `editor.json` 解耦），严格遵循 `docs/architecture.md §7 & §9.2` 的单目录向前兼容与 `#[serde(default)]` 扩充原则。

### 17.1 总体交互架构、核心时序与状态机

```mermaid
flowchart TD
    Input["用户输入与窗口事件 (键盘/鼠标/滚轮/缩放/粘贴)"]
    Shell["main.rs 窗口壳与全局路由 (滚动条跨边界拖拽 / ⌘F / ⌘+/-/0 / 全局 Esc 分层)"]
    View["terminal_view.rs (canvas Capture 滚轮接管 / 防误触热区 / 右键菜单 / 延迟 SearchBar / 双阶段 ⌘+点击链接)"]
    Term["arbiter-swarm::ManagedTerminal (30,000行 / EvictionTrackingHandler / layout_epoch / Osc52::OnlyCopy)"]
    P2["异步 PtyWrite 写回线程 (EOF/kill 释放通道) 与 OSC 52 队列"]
    Prefs["state.rs & ui_tokens.rs (~/.arbiter/terminal.json 字号持久化 / Toast / 仅活跃可见终端消费 OSC 52)"]

    Input --> Shell --> View
    View -->|"选区 / 滚动 / 搜索 / 清历史"| Term
    Term -->|"TerminalSnapshot (evicted_lines, layout_epoch)"| View
    Term --> P2
    P2 -->|"on_wakeup 唤醒"| Prefs
    View -->|"字号联动 / 复制 Toast / 打开 URL"| Prefs
```

```mermaid
sequenceDiagram
    participant U as "用户"
    participant Win as "main.rs 窗口壳"
    participant TV as "TerminalView"
    participant MT as "ManagedTerminal (PTY)"
    participant W2 as "PtyWrite 独立写回线程"
    participant App as "ArbiterApp (主线程)"

    U->>TV: "左键按下并拖入外侧 padding 带/垂直推进边界带，或跨兄弟组件滚动滚轮"
    TV->>TV: "canvas paint 注册 window.on_mouse_event::<ScrollEvent>(Capture) 拦截 is_selecting 滚轮"
    TV->>MT: "非 alt_screen (或 Shift+滚轮) 下无视 mouse_mode 优先 scroll_display(lines)"
    MT-->>TV: "返回 TerminalSnapshot (evicted_lines, layout_epoch)"
    TV->>TV: "校验 layout_epoch 同步选区/搜索命中并刷新 sel_head"

    Note over MT: "满 30,000 行缓冲输出期间"
    MT->>MT: "feed_bytes 内用 EvictionTrackingHandler 包装 &mut Term 逐事件累计主屏 evicted_lines"

    MT-->>W2: "TermEvent::PtyWrite / ColorRequest -> sync_channel(64).try_send"
    W2->>MT: "异步写入 PTY writer 并 flush (EOF 与 kill() 时 .take() 释放发送端防线程泄漏)"
    MT-->>App: "TermEvent::ClipboardStore (<=1MB) 入队并触发 on_wakeup"
    App->>App: "仅当前活跃工作区可见终端消费 take_pending_clipboard_store() 写入剪贴板"
```

```mermaid
stateDiagram-v2
    [*] --> 空闲
    空闲 --> 左键框选: "Left MouseDown (无 Shift, 记录 drag_start_y)"
    空闲 --> Shift扩选: "Left MouseDown (Shift 且已有 sel_anchor)"
    Shift扩选 --> 左键框选: "进入 is_selecting 并拖动"
    左键框选 --> 边缘热区自动滚屏: "进入外侧 padding 带/越界，或垂直偏离起拖行后进入内侧边界带 (非 alt_screen 且 history_size > 0)"
    边缘热区自动滚屏 --> 左键框选: "移出热区"
    左键框选 --> 空闲: "Left MouseUp"
    空闲 --> 滚动条拖拽: "鼠标按下滚动条滑块"
    滚动条拖拽 --> 空闲: "Left MouseUp"
    空闲 --> 右键菜单打开: "Right MouseDown (保留当前选区)"
    右键菜单打开 --> 空闲: "点击菜单项 / 外部区域 / Esc 优先由 TerminalView 拦截关闭 (绝不发 0x1b)"
    空闲 --> 主修饰键链接悬停: "按住 Cmd(macOS) 或 Ctrl(非macOS) 悬停于文件/URL"
    主修饰键链接悬停 --> 空闲: "松开修饰键或移出链接"
    空闲 --> 搜索栏激活: "按下 Cmd+F / Ctrl+Shift+F 或右键查找 (延迟创建 InputState)"
    搜索栏激活 --> 空闲: "Esc 由搜索栏或 handle_key_down 拦截关闭并归还 TerminalView 焦点 (绝不发 0x1b)"
```

### 17.2 底层终端引擎增强（`crates/arbiter-swarm/src/terminal.rs` & `lib.rs`）

1. **增大默认历史缓冲、安全模式与绝对行号基准**：
   - 新增常量 `pub const DEFAULT_SCROLLBACK_LINES: usize = 30_000;`，在 `ManagedTerminal::spawn` 初始化 `Term` 时显式构造 `TermConfig { scrolling_history: DEFAULT_SCROLLBACK_LINES, osc52: alacritty_terminal::term::Osc52::OnlyCopy, ..Default::default() }`（显式锁定仅单向复制到剪贴板，禁止 `ClipboardLoad`）；
   - `TermState` 新增 `evicted_lines: u64`、`scroll_region: Range<usize>`（初值 `0..rows`）、`primary_history_before_alt: usize`、`layout_epoch: u64`；
   - `TerminalSnapshot` 新增公开字段 `pub evicted_lines: u64` 与 `pub layout_epoch: u64`（`build_snapshot_uncached` 异常回退分支均默认 `0`）；
   - **新增/变更接口字段定义表**：

   | 字段 / 类型 | 类型 | 必填 | 默认值 | 说明 |
   | --- | --- | --- | --- | --- |
   | `DEFAULT_SCROLLBACK_LINES` | `usize` | 是 | `30_000` | 默认 scrollback 最大历史行数 |
   | `TermConfig.osc52` | `Osc52` | 是 | `Osc52::OnlyCopy` | 显式限制 OSC 52 仅允许剪贴板写入，禁止读取 |
   | `TerminalSnapshot.evicted_lines` | `u64` | 是 | `0` | 累计从主屏历史顶部挤出或清理的逻辑行基准 |
   | `TerminalSnapshot.layout_epoch` | `u64` | 是 | `0` | 列宽 `cols` 变更触发折行 reflow 时递增的布局代次 |
   | `TerminalSearchOptions.case_sensitive` | `bool` | 否 | `false` | 终端搜索是否区分大小写 |
   | `TerminalSearchOptions.use_regex` | `bool` | 否 | `false` | 终端搜索是否启用正则表达式 |
   | `TerminalSearchMatch.abs_line` | `isize` | 是 | — | 命中段所在物理行绝对行号（含 `evicted_lines`） |
   | `TerminalSearchMatch.start_col` | `usize` | 是 | — | 命中段起始列（0-based，含） |
   | `TerminalSearchMatch.end_col` | `usize` | 是 | — | 命中段结束列（0-based，左闭右开） |

2. **`evicted_lines` 精确逐事件追踪与 `resize()` 坐标同步（废弃 `Selection` 哨兵）**：
   - 严禁使用 chunk 级 `Line(0)` `Selection` 哨兵（`alacritty_terminal 0.26.0` 中 `swap_alt` 会切至 `inactive_grid` 并清空 `selection`、`CSI K`/`CSI 2 J`/`ClearMode::Above/Below`/`RIS` 会置 `None`、`scroll_down_relative` 反向旋转但 `grid.scroll_down` 不拉回历史），统一改为在封装函数 `feed_bytes(state: &mut TermState, processor: &mut ansi::Processor<ansi::StdSyncHandler>, chunk: &[u8])`（后台读线程与单测共用）内构造轻量 `EvictionTrackingHandler<'a>` 包裹 `&mut Term<PtyEventListener>` 实现 `alacritty_terminal::vte::ansi::Handler`；
   - **关键实现红线**：`vte::ansi::Handler` 对所有方法均有默认空实现，包装器 **MUST 通过声明宏或逐一委派显式单行透传 `Term<T>` 实现的全部 `Handler` 方法**（覆盖光标、SGR 颜色、标题、键盘模式、字符集、OSC 52、DSR/DA 等），严禁依赖 trait 默认空实现导致仿真能力静默丢失；
   - 定义内部辅助 `record_push(before_hist: usize, pushed: usize)`：向 `*evicted_lines` 累加 `(before_hist + pushed).saturating_sub(DEFAULT_SCROLLBACK_LINES) as u64`；仅在 `!term.mode().contains(TermMode::ALT_SCREEN)` 下精确追踪以下历史变更事件：
     1. `input(c)`: 透传前检查若 `scroll_region.start == 0 && mode.contains(TermMode::LINE_WRAP)` 且 `c.width().unwrap_or(0) > 0`、`cursor.input_needs_wrap || (c.width() > Some(1) && cursor.point.column.0 + 1 >= cols)` 且 `cursor.point.line.0 as usize + 1 == scroll_region.end`，则 `pushed = 1`（否则 `0`），透传后执行 `record_push(before_hist, pushed)`；
     2. `put_tab(count)`: 当 `scroll_region.start == 0 && mode.contains(TermMode::LINE_WRAP) && cursor.input_needs_wrap && cursor.point.line.0 as usize + 1 == scroll_region.end` 时 `pushed = 1`，透传后执行 `record_push`；
     3. `linefeed()` / `newline()`: 当 `scroll_region.start == 0 && cursor.point.line.0 as usize + 1 == scroll_region.end` 时 `pushed = 1`，透传后执行 `record_push`；
     4. `scroll_up(lines)`: 当 `scroll_region.start == 0` 时 `pushed = lines.min(scroll_region.end - scroll_region.start)`，透传后执行 `record_push`；
     5. `delete_lines(lines)`: 当 `scroll_region.start == 0 && cursor.point.line.0 == 0 && scroll_region.contains(&Line(0))` 时 `pushed = lines.min(screen_lines).min(scroll_region.end - scroll_region.start)`，透传后执行 `record_push`；
     6. `clear_screen(mode)`:
        - `ClearMode::All`（`CSI 2 J`）：透传前镜像 `Grid::clear_viewport` 逻辑逆序扫描 `(0..screen_lines).rev()` 找到最后含 `!cell.is_empty()` 的可见行，得 `pushed = last_non_empty_row + 1`（全空则为 `0`），透传后执行 `record_push(before_hist, pushed)`；
        - `ClearMode::Saved`（`CSI 3 J`）：透传后累加 `*evicted_lines += before_hist as u64`；
        - `ClearMode::Above` / `ClearMode::Below` 或处于 `ALT_SCREEN`：仅透传（`pushed = 0`）；
     7. `reset_state()`（`RIS`）：读取 `cleared = if alt_screen { *primary_history_before_alt } else { before_hist }`，透传后累加 `*evicted_lines += cleared as u64`，重置 `*primary_history_before_alt = 0` 与 `*scroll_region = 0..term.screen_lines()`；
     8. `set_scrolling_region(top, bottom)`: 透传后同步更新 `*scroll_region`（对应 `Term::set_scrolling_region` 逻辑，`top < bottom` 时设为 `(top - 1)..bottom.min(screen_lines)`）；
     9. `set_private_mode` / `unset_private_mode`: 透传前若 `!alt_screen` 更新 `*primary_history_before_alt = before_hist`（确保切入 `ALT_SCREEN` 时不误增 `evicted_lines`，且在 `ALT_SCREEN` 内遇 `RIS` 可还原主屏历史数量）；若命中 `PrivateMode::Named(NamedPrivateMode::ColumnMode)`（DECCOLM）则在透传后重置 `*scroll_region = 0..term.screen_lines()`；
   - **`ManagedTerminal::resize(cols, rows)` 坐标同步**：
     - 加锁记录 `old_cols = guard.cols`、`old_rows = guard.rows`、`before_hist = guard.term.grid().history_size()`、`before_cursor_line = guard.term.grid().cursor.point.line.0.max(0) as usize`、`was_alt = guard.term.mode().contains(TermMode::ALT_SCREEN)`；
     - 调用 `guard.term.resize(...)` 并重置 `guard.scroll_region = 0..guard.rows`；
     - 若 `old_cols != guard.cols`（列宽变化触发折行 reflow）：递增 `guard.layout_epoch += 1`（通知上层视图清空过期选区并重算搜索命中）；
     - 若仅高度收缩（`old_cols == guard.cols && guard.rows < old_rows && !was_alt`）：按 `Grid::shrink_lines` 规则计算 `required_scrolling = (before_cursor_line + 1).saturating_sub(guard.rows)`，累加 `(before_hist + required_scrolling).saturating_sub(DEFAULT_SCROLLBACK_LINES) as u64` 至 `guard.evicted_lines`；
   - 显式调用 `clear_scrollback_and_screen` 时：若非 `alt_screen`，将当前 `guard.term.grid().history_size() as u64` 累加至 `guard.evicted_lines`；
   - **统一绝对行号公式**：
     - 视口顶部绝对行号：`vp_top_abs = snap.evicted_lines as isize + snap.history_size as isize - snap.display_offset as isize`；
     - 任一物理网格行 `abs_line` 反查当前 `grid` 偏移：`local_abs = abs_line - guard.evicted_lines as isize`，当 `local_abs < 0` 时说明该端已被挤出历史顶端，在 `extract_grid_text_from_term` 中安全夹紧到当前最早保留行 `(0, 0)`，绝不偏移到错误行内容。

3. **检索、选词、选逻辑行与清屏清历史接口**（由 `crates/arbiter-swarm/src/lib.rs` 导出 `TerminalSearchMatch`、`TerminalSearchOptions`）：
   - `pub fn search_scrollback(&self, query: &str, opts: TerminalSearchOptions, max_matches: usize) -> Result<Vec<TerminalSearchMatch>, String>`：
     - 遍历全部可见与历史网格，按 `Flags::WRAPLINE` 合并为逻辑行并记录每个字符对应的 `(abs_line, col, char_cols)` 坐标表（跳过 `WIDE_CHAR_SPACER` / `LEADING_WIDE_CHAR_SPACER`）；
     - 依据 `opts.case_sensitive` / `opts.use_regex` 匹配逻辑行文本（非法正则直接返回 `Err(msg)` 供 UI 红字反馈），并将命中字节区间按跨行切分映射回一个或多个 `TerminalSearchMatch { abs_line, start_col, end_col }`；达 `max_matches`（默认 `5000`）即停止以保障高缓冲查询响应。
   - `pub fn word_range_at(&self, abs_line: isize, col: usize) -> Option<((isize, usize), (isize, usize))>`：
     - 在合并 `WRAPLINE` 的逻辑行内对点击位置执行词边界分类（ASCII 字母数字/`_`/`-`/`.`/`/`/`:`、CJK 非标点汉字、连续空白、标点符号），并返回含宽字符完整列宽（`WIDE_CHAR` +1 占位格）的起止 `(abs_line, col)`。
   - `pub fn logical_line_range_at(&self, abs_line: isize) -> Option<((isize, usize), (isize, usize))>`：
     - 沿 `Flags::WRAPLINE` 向上/向下聚合整条逻辑行的首行首列与末行末有效列。
   - `pub fn scroll_to_display_offset(&self, offset: usize)` & `pub fn scroll_to_abs_line_centered(&self, abs_line: isize)`：
     - 直接滚动至指定 `display_offset`（用于滚动条点击与拖拽）或居中定位到目标 `abs_line`（用于搜索结果上下跳转）。
   - `pub fn clear_scrollback_and_screen(&self) -> Result<()>`：
     - 若处于 `alt_screen`，不破坏备用屏状态仅向 PTY 发送 `\x0c`；
     - 若处于主屏，累加 `evicted_lines += history_size`，调用 `guard.term.grid_mut().clear_history()`、`guard.term.scroll_display(Scroll::Bottom)`，递增 `revision`，并向 PTY 写入 `\x0c` 触发 shell 重绘提示符。

4. **P2 异步协议回写防泄漏与 OSC 52 单向剪贴板同步**：
   - 在 `ManagedTerminal::spawn` 创建容量 `64` 的 `std::sync::mpsc::sync_channel::<Vec<u8>>(64)`，将发送端包装为 `pty_write_tx: Arc<Mutex<Option<mpsc::SyncSender<Vec<u8>>>>>` 供 `PtyEventListener`、`ManagedTerminal` 与后台读线程共享，并启动独立后台写回线程（循环 `rx.recv()` 写入 `writer_arc` 并 `flush`）；
   - **线程生命周期防泄漏闭环**：在 PTY 读线程 EOF / 读取错误退出分支及 `ManagedTerminal::kill()` 中，均调用 `if let Ok(mut tx) = self.pty_write_tx.lock() { let _ = tx.take(); }` 显式释放 `SyncSender`，确保即使 `ManagedTerminal` 仍被前端视图或 `SwarmHub` 持有缓存，后台写回 OS 线程也能随通道关闭立刻退出，绝不泄漏 OS 线程；
   - `PtyEventListener` 事件处理：
     - `TermEvent::PtyWrite(text)`：持锁读取 `Option<SyncSender>` 并调用 `try_send(text.into_bytes())` 投递，绝不在 `feed_bytes` 或读线程内直接阻塞写 PTY；
     - `TermEvent::ColorRequest(idx, fmt)`：查询暗色终端默认颜色映射（`256 -> 0xe6edf3` 前景、`257 -> 0x14171f` 背景、`258 -> 0x60a5fa` 光标，其余索引按 `ansi_256_fallback`/`named_color_rgb` 解析）并调用 `fmt(Rgb { r, g, b })` 后经同通道 `try_send` 异步回写，完整响应 OSC 10/11/12 查询；
     - `TermEvent::ResetTitle`：清空 `title_state.osc_title` 并递增 `revision`；
     - `TermEvent::ClipboardStore(ClipboardType::Clipboard, text)`：配合 `TermConfig.osc52 = Osc52::OnlyCopy`，校验 `!text.is_empty() && text.len() <= 1024 * 1024`（1MB 上限防恶意大负载）后写入 `pending_clipboard` 并由外部触发 `on_wakeup`（忽略 `ClipboardType::Selection`）；新增 `pub fn take_pending_clipboard_store(&self) -> Option<String>` 供 UI 消费。

### 17.3 终端视图交互与渲染增强（`crates/arbiter-app/src/terminal_view.rs`）

1. **P0 防首末行误触热区、Capture 阶段滚轮接管、`Shift+点击` 与单格有效选区**：
   - **防首末行误触边缘热区**：已知 `TERMINAL_PAD_Y = 10.0`（`terminal_view.rs:47`），若无差别设置 20px 内侧热区会覆盖第 0 行与最底行导致水平框选立刻误滚。改为在 `TerminalView` 记录左键按下 Y 坐标 `drag_start_y: Option<f32>`，并在 `auto_scroll_delta(pos)` 中分两级判断：
     - **一级（外侧 padding 带与画布越界，不覆盖正文首末行）**：`y <= top + pad_y` 或 `y >= bottom - pad_y` 立即触发 `1..=8` 行/tick 渐进滚屏；
     - **二级（垂直推进内侧边界带 `INNER_EDGE_BAND_PX = 8.0`）**：仅当指针进入 `y < top + pad_y + 8.0` 且满足向上垂直偏离起拖行（`y < drag_start_y - line_h * 0.5`），或进入 `y > bottom - pad_y - 8.0` 且满足向下垂直偏离起拖行（`y > drag_start_y + line_h * 0.5`）时触发 `1` 行/tick 平滑滚屏；水平拖动选中首行或最底行绝不误触发 50ms 自动滚屏；
     - 在 `sync_auto_scroll` 中，若当前处于 `snap.alt_screen || snap.history_size == 0` 直接取消自动滚屏任务防空转。
   - **Capture 阶段框选滚轮接管（替代 `main.rs` 冒泡转发）**：实测 `gpui-pre-0.3.14/src/elements/div.rs:390-397` 中 `Div::on_scroll` 仅在 `DispatchPhase::Bubble` 触发，光标拖到侧栏/代码编辑器等可滚动兄弟组件上方时滚轮会被子组件先消费。改为在 `TerminalView` `canvas` paint 阶段（`terminal_view.rs:1416-1421` 紧随 `window.handle_input`）注册 `window.on_mouse_event::<ScrollEvent>(...)`：仅在 `phase == DispatchPhase::Capture` 且终端 `view.read(cx).is_selecting` 为 `true` 时接入处理（`cx.stop_propagation()`）：
     - 像素滚动步进使用动态 `self.cell_metrics.1.max(1.0)` 替代硬编码 `TERMINAL_LINE_HEIGHT`；
     - 当 `!snap.alt_screen || ev.modifiers.shift` 时，**无视 `snap.mouse_mode`** 优先执行本地 `self.term.scroll_display(lines)` 并依据 `last_drag_pos` 实时更新 `self.sel_head`；
     - 非框选态沿用 `TerminalView` 原有 `on_scroll` 分支，保留 `Shift+滚轮` 作为 `mouse_mode`/`alt_screen` 下的本地强滚动兜底。
   - **`Shift+点击` 扩选、单格有效选区与复制反馈**：
     - `TerminalView` 新增 `selection_active: bool` 字段并修订 `normalized_selection()` 为 `if a == b && !self.selection_active { return None; }`：
       - 普通无 `Shift` 单击（`ev.click_count == 1`）设 `sel_anchor = Some(cell); sel_head = Some(cell); selection_active = false; drag_start_y = Some(f32::from(ev.position.y));`（仅留锚点，不渲染高亮，支持后续 `Shift+点击`）；
       - 拖动跨格（`sel_head != sel_anchor`）、`Shift+左键点击`（`ev.modifiers.shift && self.sel_anchor.is_some()`）、双击、三击或「全选」均置 `selection_active = true`，彻底修复双击单字符词/三击单字符行因 `a == b` 被 `normalized_selection()` 过滤无法高亮与复制的边界漏洞；
     - `⌘C` / `Ctrl+Shift+C`、`Copy` Action 及右键「复制」成功写入剪贴板后，通过 `app.update(cx, |app, cx| app.set_notice(false, "已复制到剪贴板", cx))` 展示轻量 Toast。
   - **双击选词、三击选行与 `layout_epoch` 重排同步**：
     - 在 `gpui-pre-0.3.14` 中 `MouseDownEvent.click_count` 为 **`usize` 公开字段**（非方法），`on_mouse_down(MouseButton::Left)` 通过 **`ev.click_count`** 判断：`ev.click_count >= 3` 调用 `self.term.logical_line_range_at(cell.0)`，`ev.click_count == 2` 调用 `self.term.word_range_at(cell.0, cell.1)`，置 `selection_active = true` 且 `is_selecting = false`（记录保护标记防止紧随 `on_mouse_up` 清空或误触发链接）；
     - `TerminalView` 记录 `last_layout_epoch: u64`，渲染前比对 `snap.layout_epoch != self.last_layout_epoch` 时，自动清理过期选区（`sel_anchor = None; sel_head = None; selection_active = false; is_selecting = false; last_drag_pos = None; auto_scroll_task = None`）并在 `search_open` 且查询非空时立即触发重算检索命中。

2. **P0 右侧可拖拽滚动条、可点击「回到底部」控件与外层防抢焦**：
   - 已知 `swarm_view.rs:1999-2006` 与 `code_view.rs:1990-1997` 在终端外层容器绑定了冒泡 `on_mouse_down(MouseButton::Left)` 强制 `fh_click.focus(window, cx)`；因此 **悬浮搜索栏容器、右键上下文菜单容器、右上角「回到底部」按钮与右侧滚动条交互区** MUST 全部显式绑定 `on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())` 与 `on_mouse_down(MouseButton::Right, |_, _, cx| cx.stop_propagation())`，杜绝外层容器抢回焦点；
   - 定义 `const SCROLLBAR_GUTTER_W: f32 = 10.0;`、`const SCROLLBAR_MIN_THUMB_H: f32 = 24.0;`。在 `prepaint` 计算 `inner_w` 时预留 `SCROLLBAR_GUTTER_W` 右侧边距，避免终端最末列字符与滚动条重叠；
   - 仅当 `!snap.alt_screen && snap.history_size > 0` 时绘制右侧滚动条轨道（宽 `10px`，靠画布右侧内嵌 `2px` 边距）与滑块：
     - 滑块高度 `thumb_h = (track_h * snap.rows as f32 / (snap.history_size + snap.rows) as f32).clamp(SCROLLBAR_MIN_THUMB_H, track_h)`；
     - 滑块位置按 `display_offset / history_size` 映射（`display_offset == 0` 在最底部，`display_offset == history_size` 在最顶部）；
     - 鼠标左键点击轨道空白处按点击比例直接 `scroll_to_display_offset`，按下滑块或轨道进入 `is_dragging_scrollbar = true`，支持光标拖出终端区域后通过 `main.rs` 窗口级 `on_mouse_move` / `on_mouse_up` 持续平滑拖拽；
   - 将原右上角 `canvas` 内静态绘制的 `↑ 历史 +N 行` 升级为可点击 GPUI 悬浮按钮（`↑ 历史 +N 行 · 回到底部 ↓`）：当 `snap.display_offset > 0` 时渲染，点击调用 `self.term.scroll_to_bottom()` 并阻止事件冒泡；当 `self.search_open == true` 时自动向下方偏移避让（如 `top(px(48.0))`），避免与搜索栏重叠。

3. **P1 终端内搜索栏（延迟初始化 `InputState`）、焦点隔离与画布高亮**：
   - `state.rs:4131` 的 `ensure_terminal_view` 与 `TerminalView::new` 均不接收 `&mut Window`，因此 **保留原签名不变**，`TerminalView` 改为持有 `search_input: Option<Entity<InputState>>` 与 `_search_input_sub: Option<Subscription>`：
     - 仅在首次调用 `pub fn open_search_bar(&mut self, window: &mut Window, cx: &mut Context<Self>)` 时懒创建 `cx.new(|cx| InputState::new(window, cx).placeholder("搜索终端输出..."))`，参照 `state.rs:2586-2591` 用 `cx.subscribe_in(&input, window, ...)` 订阅 `InputEvent::Change`（实时检索）与 `InputEvent::PressEnter { secondary }`（`secondary` 跳上一处，否则跳下一处）；
     - 同步保存 `self.search_open = true`，聚焦输入框并在搜索栏外层容器绑定 `on_mouse_down(Left/Right)` `cx.stop_propagation()` 防止被 `swarm_view`/`code_view` 外层容器抢走焦点导致键入直打 shell；
     - 搜索栏容器同步绑定 `on_key_down` 优先拦截无修饰键 `"escape"`，直接调用 `close_search_bar(window, cx)`（置 `search_open = false`、清理高亮、执行 `self.focus_handle.focus(window, cx)`）并 `cx.stop_propagation()`，确保无论焦点在 `search_input` 还是按钮上按 `Esc` 均稳定关闭并回焦终端；
   - `TerminalView` 其余搜索状态：`search_case_sensitive: bool`、`search_regex: bool`、`search_matches: Vec<TerminalSearchMatch>`、`search_current_idx: usize`、`search_error: Option<String>`、`search_last_revision: u64`、`search_last_layout_epoch: u64`，提供 `is_search_open(&self) -> bool` 与 `close_search_bar(&mut self, window, cx)`；
   - 搜索栏悬浮于终端画布右上角（宽度约 `340px`，含 `Input::new(input)`、`Aa` 大小写按钮、`.*` 正则按钮、命中计数 `i / N` 或错误文案、`↑` / `↓` 跳转按钮、`×` 关闭按钮）；
   - 当 `snap.revision != self.search_last_revision` 或 `snap.layout_epoch != self.search_last_layout_epoch` 时触发重新检索；画布绘制层按 `abs_row` 将所有命中段渲染 `term_pal.search_match_bg`、当前焦点命中段渲染 `term_pal.search_current_bg`。

4. **P1 右键上下文菜单与 `TerminalView::handle_key_down` 按键优先级修正**：
   - 新增 `context_menu_pos: Option<Point<Pixels>>`，提供 `has_open_context_menu(&self) -> bool` 与 `close_context_menu(&mut self, cx)`；在 `on_mouse_down(MouseButton::Right)` 时聚焦终端（**不清除已有选区**），按 `last_bounds` 夹紧定位并打开菜单，菜单容器绑定 `on_mouse_down(Left/Right)` `cx.stop_propagation()`；
   - 菜单提供 6 项标准操作：1) 复制（无选区禁用）；2) 粘贴；3) 全选（置 `selection_active = true`）；4) 查找；5) 清屏并清历史；6) 回到底部（`display_offset == 0` 禁用）；任一菜单项执行、画布空白点击或按下 `Esc` 时关闭菜单；
   - **修复 `TerminalView::handle_key_down`（`terminal_view.rs:858-1004`）抢吞 `Esc` 与非 macOS 快捷键问题**：
     1. **顶部优先消费 `Esc`（紧跟 IME 预编辑守卫之后）**：若 `ks.key == "escape" && !ks.modifiers.control && !ks.modifiers.alt && !ks.modifiers.platform && !ks.modifiers.shift` 时，若 `self.context_menu_pos.is_some()` 立即调用 `close_context_menu(cx)` 并 `cx.stop_propagation()` 返回；若 `self.search_open` 立即调用 `close_search_bar(window, cx)` 并 `cx.stop_propagation()` 返回——**两种情况均绝不向 PTY 发送 `0x1b`**；
     2. **非 macOS `Ctrl+*` 分支前显式放行应用快捷键**：在 `terminal_view.rs:858` `if ks.modifiers.control && !ks.modifiers.alt` 控制字节映射之前增加 `#[cfg(not(target_os = "macos"))]` 守卫，遇到 `Ctrl+Shift+F`（搜索）以及 `Ctrl+=`/`Ctrl++`/`Ctrl+-`/`Ctrl+0`（字号缩放，不含 `Ctrl+/`）时直接 `return;`（不发 `0x06`/`0x1f` 给 PTY，也不调用 `stop_propagation()`），使其自然冒泡到 `main.rs` 全局快捷键处理器执行。

5. **P1 双阶段链接提取（`⌘+点击` / `Ctrl+点击` + HTTP/HTTPS URL 与精确下划线区间）**：
   - 辅助判定函数 `fn is_link_modifier_active(modifiers: &Modifiers) -> bool`：macOS 为 `modifiers.platform && !modifiers.control && !modifiers.alt`；非 macOS 为 `modifiers.control && !modifiers.alt && !modifiers.platform`；
   - `HoveredTermLink` 扩展为持有 `target: TermLinkTarget`（`TermLinkTarget::File { path: PathBuf, line: Option<u32>, col: Option<u32> }` 或 `TermLinkTarget::Url(String)`）；
   - 悬停与点击：`on_mouse_move` 与 `on_modifiers_changed` 仅当 `is_link_modifier_active` 为 `true` 时保留/激活 `hovered_link`；`on_mouse_up(MouseButton::Left)` 仅当 `is_click && is_link_modifier_active(&ev.modifiers)` 且未受双击/三击保护时触发打开（`TermLinkTarget::File` 调 `app.open_terminal_file_link`，`TermLinkTarget::Url(url)` 调 `cx.open_url(&url)`）；
   - **修复 `is_token_char` 漏改与前导剥离下划线偏移（`terminal_view.rs:455-538`）**：
     - `detect_link_at` 拆分为 **双阶段提取**：
       - **阶段 1（HTTP/HTTPS URL 专用分词）**：新增 URL 专用 `is_url_token_char`（及对应跨行拼接判断），允许 URL 中合法出现的 `(` `)` `[` `]` `,` `;` `'` `?` `&` `=` `%` `+` `*`（仍排除空白、`│`/`┃`、全角标点 `（）【】《》、。，；：`），从而支持 Wikipedia 括号 URL（如 `https://en.wikipedia.org/wiki/Rust_(programming_language)`）、IPv6 URL（`http://[::1]:8080/a,b;c`）及带 `,`/`;` 的查询串；随后使用字符区间 **`mut s = url_start; mut e = url_end;`** 精确追踪边界：
         - 前导剥离：`s` 循环前移剥离 `(` `[` `<` `"` `'` `` ` ``；若字符切片内包含 `http://` 或 `https://`（例如 Markdown `[label](https://example.com)`）且 `hit_idx` 位于该 URL 起止内部，则将 `s` 直接推进至 `http://`/`https://` 的起始字符索引；
         - 尾部剥离：`e` 循环回退剥离句末标点 `.` `,` `;` `:` `!` `?` `"` `'` `` ` `` `>` 以及 **不平衡多余的 `)`/`]`**（统计 `chars[s..e]` 内 `(`/`)` 与 `[`/`]` 计数，仅在右括号/右方括号数量多于左括号时剥离末尾多余字符）；
         - 校验 `hit_idx >= s && hit_idx < e`、`chars[s..e]` 以 `http://` 或 `https://` 开头且包含有效非空 host（排除 `file://`、`javascript:` 等非预期 scheme）；最终 **使用 `coords[s..e]` 生成下划线 `segments`**（彻底消除前导剥离导致的下划线错位）；
       - **阶段 2（本地文件路径回退）**：若阶段 1 未命中有效 `http(s)://` URL，回退使用既有严格 `is_token_char`（继续排除 `(` `)` `[` `]` `,` `;` `'` 等，严格保护 `(src/main.rs)` 或 `[label](src/main.rs)` 不误吞括号），解析路径及 `:line:col` 并同样按精确 `coords[s..e]` 生成高亮区间。

6. **P1 字号动态缩放与真·清屏清历史（`⌘K`）**：
   - `TerminalView` 新增 `font_size: f32`（由 `ArbiterApp` 初始化及统一同步，合法范围 `9.0..=28.0`，默认 `13.0`），并提供 `set_font_size(&mut self, font_size: f32, cx)`；
   - `prepaint` 动态计算 `line_h = (font_size * (19.0 / 13.0)).round().max(font_size + 4.0)` 与 `cell_w = text_sys.layout_width(font_id, px(font_size), 'M')`，当网格行列数变化时自动触发 `term.resize`；
   - `handle_key_down` 中 `⌘K`（macOS）与右键「清屏并清历史」统一调用 `clear_and_reset_history`：清空 `sel_anchor`/`sel_head`/`selection_active`、`search_matches` 与 `hovered_link`，调用 `self.term.clear_scrollback_and_screen()`。

### 17.4 窗口级路由、UI Token 与配置持久化（`main.rs` / `state.rs` / `ui_tokens.rs`）

1. **`crates/arbiter-app/src/ui_tokens.rs` 新增 `TerminalPalette` Token**：

   | Token 字段名 | 类型 | 深色模式参考值 | 浅色模式参考值 | 说明 |
   | --- | --- | --- | --- | --- |
   | `scrollbar_track_bg` | `Hsla` | `rgba(0xffffff0a)` | `rgba(0x0f172a0a)` | 终端右侧滚动条轨道底色 |
   | `scrollbar_thumb_bg` | `Hsla` | `rgba(0x9da7b34d)` | `rgba(0x64748b59)` | 滚动条滑块常态颜色 |
   | `scrollbar_thumb_hover_bg` | `Hsla` | `rgba(0xe6edf380)` | `rgba(0x33415580)` | 滚动条滑块悬停/拖拽态颜色 |
   | `search_match_bg` | `Hsla` | `rgba(0xfbbf2444)` | `rgba(0xf59e0b44)` | 搜索普通命中项画布高亮背景 |
   | `search_current_bg` | `Hsla` | `rgba(0xf9731699)` | `rgba(0xea580c88)` | 搜索当前聚焦命中项高亮背景 |
   | `context_menu_bg` | `Hsla` | `theme.popover` | `theme.popover` | 终端右键菜单背景 |
   | `context_menu_border` | `Hsla` | `theme.border` | `theme.border` | 终端右键菜单边框 |

2. **`crates/arbiter-app/src/state.rs` 持久化与 OSC 52 隔离消费**：
   - 新增独立配置结构 `TerminalPrefsConfig` 并持久化至 `~/.arbiter/terminal.json`（不与 `editor.json` 复用，防止 `save_editor_auto_save` 相互覆盖）：

   | 字段名 | 类型 | 必填 | 默认值 | 说明 |
   | --- | --- | --- | --- | --- |
   | `font_size` | `f32` | 否 | `13.0` | 全局终端字号偏好，加载与写入时夹紧至 `9.0..=28.0` |

   - `ArbiterApp` 新增 `pub terminal_font_size: f32`：启动读取 `~/.arbiter/terminal.json`，创建 `TerminalView` 时传入（`ensure_terminal_view` 与 `TerminalView::new` 签名保持无需 `window` 参数）；新增 `adjust_terminal_font_size(&mut self, delta: f32, cx)` 与 `reset_terminal_font_size(&mut self, cx)` 写盘、全量更新 `terminal_views` 并弹 Toast 提示；
   - **OSC 52 主线程作用域隔离红线**：
     - 仅在 **当前活跃工作区可见终端**（`ws_id == self.active_workspace_id` 且处于当前渲染展示的终端面板/主会话中）消费 `term.take_pending_clipboard_store()` 并调用 `cx.write_to_clipboard(ClipboardItem::new_string(text))`；
     - **严禁**后台非活跃工作区静默覆写系统剪贴板；在 `select_workspace` 切入工作区时主动调用 `.take_pending_clipboard_store()` 排空丢弃目标工作区在后台累积的陈旧 OSC 52 载荷，防止切入瞬间误覆盖剪贴板。

3. **`crates/arbiter-app/src/main.rs` 窗口级路由与全局 `Esc` 精确分层**：
   - **窗口壳 `shell` 拖拽转发**：保留 `shell` 的 `on_mouse_move` 与 `on_mouse_up(MouseButton::Left)` 补充对 `tv.read(cx).is_dragging_scrollbar()` 的跨边界转发；**无需**在 `shell` 挂冒泡 `on_scroll`（已升级为 `TerminalView` `canvas` paint 阶段 `window.on_mouse_event::<ScrollEvent>` `Capture` 拦截，彻底解决跨可滚动兄弟组件被截胡问题）；
   - **快捷键重构**：
     - **终端内搜索（`⌘F` / `Ctrl+Shift+F`）**：移除 `main.rs:736-745` 终端聚焦跳过 `⌘F` 限制；当 `any_terminal_focused || (self.active_tab == MainTab::Swarm && 存在活跃终端)` 时打开目标 `TerminalView::open_search_bar(window, cx)`（懒创建并聚焦 `InputState`）；非 `macOS` 下协同 `TerminalView::handle_key_down` 放行的 `Ctrl+Shift+F` 命中同一入口；
     - **字号缩放**：在全局 `on_key_down` 处理 `⌘+`/`⌘=`（`+1.0`）、`⌘-`（`-1.0`）、`⌘0`（`13.0`），非 macOS 对应 `Ctrl+=`/`Ctrl++`/`Ctrl-`/`Ctrl0`（存在模态弹窗时让渡弹窗）；
   - **全局 `Esc` 优先链（`main.rs:969-1041` 精确层级）**：
     1. **顶层浮层位**（紧随 `mermaid_lightbox`/`symbol_search`，与 `lsp_toolbar_menu_open` / `breadcrumbs.open_dropdown_idx` 同级）：若当前工作区存在 `has_open_context_menu()` 的终端视图，优先关闭终端右键菜单并 `cx.stop_propagation()`；
     2. **全部顶层模态弹窗（`L977–L1031`）**：`merge_resolver` / `cli_edit` / `deliver` / `archive` / `show_global_search` / `amend` / `lsp_settings` 等保持高于查找条；
     3. **与 `file_find_open`（`L1032`）同级，高于 `inline_peek`（`L1034`）**：若当前活跃终端存在 `is_search_open()`，调用 `tv.update(cx, |v, cx| v.close_search_bar(window, cx))` 归还终端焦点并 `cx.stop_propagation()`。

### 17.5 存量兼容、边界条件与风险降级

- **备用屏（`alt_screen`）边界**：`vim`/`less`/`htop`/TUI 运行于 `alt_screen` 时 `history_size == 0`，隐藏右侧滚动条与回底按钮、`sync_auto_scroll` 短路、切入切出 `ALT_SCREEN` 与备用屏操作绝不污染主屏 `evicted_lines`、`⌘K` 仅透传 `\x0c`；
- **列宽 `resize()` Reflow 边界**：仅在 `cols` 变更引发 `layout_epoch` 递增时清理过期选区并重算搜索命中；高度变化保持主屏行号精确对齐；
- **高吞吐、防死锁与 OS 线程生命周期**：`PtyWrite` / `ColorRequest` 有界同步通道容量 `64`，队列满时丢弃新字节不阻塞 PTY 读线程；读线程 EOF 与 `kill()` 时显式 `.take()` 释放 `SyncSender`，保证后台写回 OS 线程零泄漏；
- **OSC 52 安全红线**：`TermConfig.osc52 = Osc52::OnlyCopy` 禁止读取剪贴板，单次 `> 1MB` 载荷丢弃，非活跃工作区静默隔离并在切换时排空陈旧缓冲；
- **URL 与配置安全**：仅放行 `http://` 与 `https://` 协议；`~/.arbiter/terminal.json` 缺失、损坏或字号 `NaN`/越界时安全回退 `13.0`。
