# Paseo 极简布局、统一设置中心、Orca 交互、选区旁聊、PTY 原生级强化与类 Magpie 资源库/网关/同步一体化技术方案

## 1. 背景与约束

### 1.1 既有架构与规范一致性声明
本方案严格对齐仓库 [architecture.md](file:///Users/zhao.zhao/project/self-dev/.worktrees/paseo-ui-settings-library-gateway-sync/arbiter/docs/architecture.md) 与根仓 `openspec/config.yaml`（`schema: spec-driven`），并遵循以下工程边界与既有红线：
1. **核心技术栈与隔离基座保持不变**：保持纯 Rust + `gpui-kit`（0.11.0）单进程桌面架构、`alacritty_terminal 0.26.0` + `portable-pty 0.9.0` + `arbiter-pty-host` 持久化 PTY 宿主架构；全仓继续统一以 `arbiter_workspace::arbiter_home()` 作为唯一数据目录真相源（支持 `ARBITER_HOME` 覆写与 `AppFlavor::Standard`/`Test` 物理隔离）；保持 `DATA_SCHEMA_VERSION = 1` 防降级护栏与 `#[serde(default)]` 加法扩充；所有新增持久化写盘统一使用 `arbiter_workspace::atomic_write_bytes`，并修复 Unix 下 `unix_mode_0600` 实现为自临时文件创建即 `0o600`（`OpenOptions::new().write(true).create_new(true).mode(0o600)`），敏感子目录设 `0o700` 消除创建后 `chmod` 竞态窗口。
2. **零 SQLite 与无外部 JS 运行时原则**：记忆引擎（Wave 3）与网关账本（Wave 4）主存储均采用纯文件（Markdown+Frontmatter / JSON / JSONL），不引入 SQLite 原生依赖；网关中间件与 Code Mode `run_code` 直接复用既有 `mlua`（0.12.3 `luau` feature）沙箱，不强绑外部 Bun/Node 运行时。
3. **既有 OpenSpec 规范红线严守**：
   - `workspace-session-ui-simplification`：侧边栏精简后**必须保留**活跃会话行非悬停态常驻弱化等宽 `@agent_name`、Tooltip 首行 `标题 (@agent_name · Provider · 模型)`、以及 `created_at_unix` 持久化创建时间倒序排列；
   - `agent-collab-transparency-and-naming`：严格保留 3 能力槽位（`planning`/`critic`/`implement`）双层路由、`build_launch_command_with_model` 参数安全注入与去重、Stop-Hook 状态机及 1s `stop_idle_grace`；
   - `board-stage-workflow-and-delivery`：保持看板 `需求 | 方案 | 开发 | BUG | 交付` 5 主 Tab 双栏架构、单入口去重与极简文案原则（仅对交付抽屉归档卡片的成功态日志默认折叠与过时提示收起做轻量展示简化，不改变 5 主 Tab 双栏架构）；
   - `usage`：保持套餐余量**按需点击查询、绝不设后台轮询**红线。
4. **显式规范演进（MODIFIED）与不可丢失条款声明**：
   - `lsp-service-management`：顶栏移除常驻 `LSP` 独立按钮，将其收敛至主画布「设置中心 → LSP 语言服务」；保留代码视图工具栏 LSP 徽章、侧栏底部「设置」入口告警角标、macOS 菜单栏直达、`LspTaskKey` 并发通道隔离，以及 `execute_lsp_plan_task(Java)` 清空 `selected_java_home` 前双守卫、`install_jdk21` 不写脏 `lsp_version_status.json` 且校验 `started_java_epoch`、`select_*_override` 入口守卫与 `java_lsp_check_seq` 代际刷新，零退化保留全 8 语言管理能力。
   - `terminal-interaction-and-emulation`：在完整保留既有 9 项契约（30,000 行缓冲、`EvictionTrackingHandler`、选区/搜索/Esc 分层、`⌘+点击` 链接、字号与非 macOS 快捷键放行、OSC 52 仅限 `ClipboardType::Clipboard` 且 `<= 1MB` 仅由活跃可见终端在 UI 主线程消费并切区排空等）的基础上，补齐原生级 PTY 协议与渲染强化要求。

### 1.2 Cargo Workspace 架构演进（8 → 11 Crate，单向无环 DAG）
在 `Cargo.toml` 新增 3 个职责正交的内部 Crate（`default-members` 保持 `arbiter-app`、`arbiter-ctl`、`arbiter-pty-host`），依赖方向严格无环：
- `arbiter-workspace`（基础层）：`arbiter_home()`、`atomic_write_bytes`、`DATA_SCHEMA_VERSION`、工作区与项目模型。
- `arbiter-library`（Wave 3 新增）：依赖 `arbiter-workspace`、`toml_edit`、`jsonc-parser`、`serde`/`serde_json`/`sha2`/`regex` 及可选 `ort`（按需动态加载 ONNX 推理）；承载资源库五件套模型、保格式外科同步引擎、纯文件记忆引擎、BM25/ONNX 双路检索与 Distill/Tidy（不依赖 `arbiter-plugin` 或 `arbiter-app`）。
- `arbiter-gateway`（Wave 4 新增）：依赖 `arbiter-workspace`、`arbiter-library`、`mlua`、轻量异步 HTTP/SSE 服务栈（如 `smol` + `async-io`/`http`/`rustls` 或 `hyper`/轻量协程客户端）；承载协议互转、MCP Router、5 策略路由组、粘性/Failover、意图路由、Luau 中间件、Live Inspector 与 JSONL 账本（不依赖 `arbiter-plugin`）。
- `arbiter-sync`（Wave 5 新增）：依赖 `arbiter-workspace`、`arbiter-library`、`argon2`、`aes-gcm`；承载白名单/黑名单过滤、E2EE 信封、Git/WebDAV/S3/本地包 4 后端与增量合并/冲突解决。
- `arbiter-plugin`：引入 `arbiter-library` 依赖（单向），负责将资源库 Digest 与网关环境变量注入 `build_launch_command_with_model`，并新增 `mimo`/`hermes` 与 `side_chat_command`。
- `arbiter-ctl`：引入 `arbiter-library`（或经由本地文件/IPC），新增 `memory-mcp` 与 `library ...` 及可选 `gateway serve` 子命令。
- `arbiter-app`：汇总依赖全部核心 Crate，提供 Paseo 极简主壳、全局画布视图、Orca 协同与旁聊抽屉。

---

## 2. 目标与非目标

### 2.1 分波次技术目标
| 波次 | 核心技术目标 | 关键落地模块 |
| :--- | :--- | :--- |
| **Wave 1** | Paseo 极简顶栏与侧栏底部固定全局入口；主画布统一「设置中心」（7 分组）；内置 Provider 新增 `mimo` 与 `hermes`；主画布「会话中心」与「用量」升级；Orca 三项交互（全局决策队列、Diff/Code 行级批注草稿池与一键回流、全局通知铃铛与一键瞬移；携带项目名/工作区名/会话标题与终端末尾有效输出摘要、同会话去噪并下线不可跳转 `osascript` 系统通知）；交付归档面板成功态日志默认折叠与过时提示收起；策略 A 会话选区旁聊（13 个 Agent 原生 `/btw` 优先 + 独立多轮抽屉自动兜底） | `arbiter-app` (`main.rs`, `workspace_rail.rs`, `settings_view.rs`, `sessions_view.rs`, `usage_view.rs`, `orca_overlays.rs`, `side_chat_drawer.rs`, `diff_view.rs`, `board/deliver_drawer.rs`, `modals.rs`, `lsp_ui.rs`), `arbiter-plugin` (`provider.rs`, `sessions.rs`, `usage.rs`) |
| **Wave 2** | 对标 Ghostty/iTerm2 补齐 `alacritty_terminal` + `portable-pty` + `arbiter-pty-host` 协议与渲染：鼠标全透传、Kitty Keyboard Protocol、DEC 1004、OSC 8/7/9;4/133、零配置 Shell Integration、DEC 2026 与合帧节流、`PtySize` 像素尺寸、BEL/OSC 9/99/777 通知、零宽字符、行级 `ShapedLine` 缓存与非 ASCII/宽字符/零宽后缀单元格逐格按 `col * cell_w` 锚定（消除 CJK 步进差引发的空白与选区列错位）、WCAG Minimum Contrast、可配置字体/配色主题与动态 OSC 10/11/12、下划线全样式与反色光标、Option as Meta/列选区/选中即复制/跨行选区保守智能合并复制（含宽字符起点边界对齐、原样复制入口与设置开关）/多行粘贴防护、Smart Selection、滚动防打断与 `scroll_on_keystroke`、右键投递/导出/`RIS`、`has_active_children` 关闭确认、非活跃窗格变暗、多窗格广播红框与统一 Triggers | `arbiter-pty-host` (`protocol.rs`, `main.rs`, `client.rs`), `arbiter-swarm` (`terminal.rs`), `arbiter-app` (`terminal_view.rs`, `swarm_view.rs`, `ui_tokens.rs`) |
| **Wave 3** | 内建 `arbiter-library` 资源库五件套（Instructions & Rules、Skills 含 Git/`skills.sh` 导入、MCP 直写与 Router/Code Mode/`alwaysLoad`、零 SQLite 纯文件 Memory 含 4 MCP 工具 + Digest + BM25/ONNX 混合检索 + Distill/Tidy、RTK Hook 与 `rtk gain`）；保格式围栏与 `toml_edit` 外科同步引擎（`library_applied.json` 追踪、幂等、备份与冲突保护，覆盖 `mimo`/`hermes`）；`arbiter-ctl memory-mcp` 与 `arbiter-ctl library ...` | `crates/arbiter-library`, `crates/arbiter-ctl`, `crates/arbiter-plugin`, `arbiter-app` (`library_view.rs`) |
| **Wave 4** | 内建 `arbiter-gateway` 本地 HTTP/SSE 网关（`127.0.0.1:13425`）：OpenAI Chat/Responses、Anthropic Messages、Gemini GenerateContent 双向互转（SSE/Tool/Reasoning/Usage）；MCP Router（`/mcp/arbiter/hub/<agent>`）+ Luau Code Mode (`run_code`)；供应商池（API Key + 本地模型 + OAuth 适配预留）；5 策略路由组（Smart/Order/Rotate/Usage/Pace）、会话粘性与无感 Failover；可选意图路由；Live Inspector 实时透视；Luau 中间件；双模式生命周期（PTY 注入 vs 全局接管防断网）与 `0o600` 凭据安全 | `crates/arbiter-gateway`, `arbiter-app` (`gateway_inspector_view.rs`, `settings_view.rs`, `usage_view.rs`, `side_chat_drawer.rs`), `arbiter-plugin` |
| **Wave 5** | 内建 `arbiter-sync` 跨设备 E2EE 同步（Argon2id + AES-256-GCM）：白名单资产同步与本机私有路径/ONNX 派生缓存自动隔离；Git 私有仓 / WebDAV / S3 / 本地加密包 4 后端；Memory UUID + `updated_at` + tombstone 双向增量合并；配置条目级冲突备份与 Diff 解决器；拉取后联动资源库 Apply | `crates/arbiter-sync`, `arbiter-app` (`settings_view.rs`) |

### 2.2 非目标边界（Non-Goals）
1. 不做针对 Magpie 或其他第三方工具的历史配置迁移、导入或卸载清理。
2. 记忆主存储与网关账本不引入 SQLite（统一采用纯文件 Markdown/JSON/JSONL）；ONNX 模型与本地向量缓存按需下载与重建，绝不打入安装包或随同步上传。
3. 网关中间件与 Code Mode 不强绑外部 Bun/Node 运行时，复用 `mlua` Luau 沙箱。
4. 不做 Paseo 移动端 App、Web 远端控制或内置浏览器预览面板。
5. PTY 强化**明确不做**：Sixel / Kitty Graphics / iTerm2 内嵌图片渲染、C++/Zig `libghostty` FFI 替换、Warp 式劫持 readline 的底部富文本输入框、背景毛玻璃/自定义 Shader、`tmux -CC` 控制模式。
6. 不重写 RTK 底层命令压缩解析器（直接探测、挂载并消费本机 `rtk`）。
7. Wave 4 首版不强求一次性逆向对接全部订阅号 OAuth（先全量保障 API Key 与本地模型，OAuth 预留插件化适配器分批接入）。
8. 不改变看板 `需求 | 方案 | 开发 | BUG | 交付` 5 主 Tab 双栏架构与既有 `arbiter-pty-host` 托管模型（仅对交付抽屉归档卡片的成功态日志与过时提示做轻量展示简化）。
9. 不做无法点击跳转回 Arbiter 会话的 `osascript` 系统级桌面通知。

---

## 3. 核心流程与架构图

### 3.1 总体 Crate 依赖与界面/核心引擎架构图

```mermaid
flowchart TD
    APP["arbiter-app (主窗口 · 极简顶栏 · 侧栏Footer)<br/>GlobalCanvasView: 资源库 | 用量 | 会话 | 设置中心<br/>Orca: 决策队列 | 通知铃铛 | 行级批注 | 策略A旁聊<br/>PTY渲染: Shaping缓存 | 主题 | 广播 | 透视器"]
    WS["arbiter-workspace<br/>arbiter_home() / AppFlavor / atomic_write_bytes / DATA_SCHEMA_VERSION"]
    SW["arbiter-swarm<br/>PTY内核 / OSC 7,8,9;4,133 / DEC 1004,2026 / Triggers & 审批"]
    PLG["arbiter-plugin<br/>26内置CLI(含mimo,hermes) / side_chat_command / Digest与网关env注入"]
    LIB["arbiter-library (Wave 3)<br/>外科同步(library_applied) / 5件套 / 纯文件Memory / BM25+ONNX / Distill"]
    GW["arbiter-gateway (Wave 4)<br/>HTTP/SSE互转 / MCP Router & Luau run_code / 5策略组 / 粘性Failover / 账本"]
    SYNC["arbiter-sync (Wave 5)<br/>Argon2id+AES-256-GCM / Git,WebDAV,S3,Local / Tombstone增量合并"]
    CTL["arbiter-ctl<br/>spec & repo / memory-mcp / library CLI / gateway daemon"]
    PTY["arbiter-pty-host<br/>Resize/Create 透传 pixel_width & pixel_height"]

    APP --> WS
    APP --> SW
    APP --> PLG
    APP --> LIB
    APP --> GW
    APP --> SYNC
    SW --> WS
    SW --> PLG
    SW --> PTY
    PLG --> WS
    PLG --> LIB
    GW --> WS
    GW --> LIB
    SYNC --> WS
    SYNC --> LIB
    CTL --> WS
    CTL --> SW
    CTL --> LIB
    CTL --> GW
```

### 3.2 策略 A 会话选区旁聊路由流程

```mermaid
flowchart TD
    TRIG["用户在终端 / 代码 / Diff 框选文本并触发旁聊<br/>(悬浮操作条 / 右键菜单 / 快捷键 Cmd+Shift+L)"] --> CHECK_USER{"是否显式点击<br/>多轮独立旁聊?"}
    CHECK_USER -->|是| DRAWER["滑出右侧 Arbiter 独立旁聊抽屉<br/>截取选区 + 前后N行脱ANSI上下文"]
    CHECK_USER -->|否| CHECK_KIND{"目标为 shell / 有效 cmd 空 /<br/>版本缺失或不足 / 非 SingleFrameBracketedCr /<br/>未开 Bracketed Paste / alt_screen / >4096B?"}
    CHECK_KIND -->|是 (零 PTY 写入)| DRAWER
    CHECK_KIND -->|否| CHECK_READY{"目标终端 == AgentState::Idle<br/>且无未提交草稿与输入冷却?"}
    CHECK_READY -->|否 (零 PTY 写入)| DRAWER
    CHECK_READY -->|是| NATIVE["写前 180ms 静止防抖复核<br/>(未向 PTY 写任何字节)"]
    NATIVE -->|窗口内状态突变/键入/失 paste| ABORT_CR["中止写入并回退独立抽屉<br/>(主输入框 0 残留)"]
    ABORT_CR --> DRAWER
    NATIVE -->|复核通过| SUBMIT_ATOMIC["持锁复核后单帧写出 (<=4096B)<br/>\\x1b[200~单行安全文本\\x1b[201~\\r"]
    SUBMIT_ATOMIC --> CONFIRM{"2s 内见专属 /btw 消费信号<br/>且无命令报错?(禁裸 Busy 误判)"}
    CONFIRM -->|是| DONE_PTY["确认原生提交成功"]
    CONFIRM -->|写出报错/未见专属信号/超时 (DeliveryUncertain)| UNCERTAIN["严禁自动重发 PTY<br/>提示人工核查主终端并保留抽屉副本"]
    UNCERTAIN --> DRAWER
    DRAWER --> ROUTE_MODEL{"本地网关是否运行?"}
    ROUTE_MODEL -->|是| GW_CALL["走 arbiter-gateway 路由/轻量模型多轮对话"]
    ROUTE_MODEL -->|否| DIRECT_CALL["Wave 1 直连已配置 API 端点多轮对话"]
    GW_CALL --> BACK{"用户点击<br/>一键回流主会话?"}
    DIRECT_CALL --> BACK
    BACK -->|是| BACK_GUARD{"通过全部 7 重门禁?<br/>(已验证SingleFrameBracketedCr/版本/<br/><=4096B/Paste/非alt_screen/Idle/无草稿)"}
    BACK_GUARD -->|是| INJECT["写前静止复核 -> 单帧写出 + 2s 专属确认"]
    BACK_GUARD -->|否| QUEUE_OR_COPY["严禁绕过审批守卫:<br/>仅提供「复制结论」或「暂存待空闲队列」"]
    BACK -->|否| DONE["保留在旁聊抽屉历史"]
```

### 3.3 终端事件通知、资源库同步与网关路由时序图

```mermaid
sequenceDiagram
    participant Term as "PTY 子进程 / TUI"
    participant Swarm as "arbiter-swarm (terminal.rs)"
    participant App as "arbiter-app (铃铛/决策队列/旁聊)"
    participant Lib as "arbiter-library"
    participant Gw as "arbiter-gateway"
    participant Up as "上游模型 / MCP Server"

    Note over Term,App: 链路 A：终端协议事件 -> 通知铃铛与决策队列一键瞬移
    Term->>Swarm: 输出 BEL / OSC 9,99,777 / 审批特征 / OSC 9;4
    Swarm->>Swarm: 120ms/微批合帧节流 + 审批正则 & Trigger 匹配
    Swarm-->>App: 更新 snapshot.progress + 推送 TerminalNotifyEvent
    App->>App: 补全项目/工作区/会话标题与末尾有效摘要 -> 同会话去噪/聚焦免打扰 -> 应用内轻弹窗与提示音(无osascript)
    App->>App: 用户点击通知 -> 切换工作区并聚焦目标终端面板

    Note over App,Lib: 链路 B：资源库外科同步与冲突保护
    App->>Lib: apply_library_to_agents(预览/应用)
    Lib->>Lib: 比对 library_applied.json 哈希 + 检测非受管同名冲突
    alt 存在非受管同名 MCP/Skill
        Lib-->>App: 返回 ConflictItem 列表 (跳过/备份接管/改名)
    else 无冲突且哈希有变化
        Lib->>Lib: 备份至 backups/ -> toml_edit/围栏块外科写入 -> 更新 library_applied.json
        Lib-->>App: 返回同步摘要并刷新 Digest 缓存
    end

    Note over Term,Up: 链路 C：网关请求路由、粘性与无感 Failover
    Term->>Gw: POST /v1/messages (携带 x-session-affinity)
    Gw->>Gw: Luau on_request -> 意图分类(可选) -> 5策略组选节点(粘性优先)
    Gw->>Up: 翻译协议并转发上游 SSE 请求
    alt 上游返回 429 / 5xx 且未 flush 首字节
        Up-->>Gw: 错误响应
        Gw->>Gw: 标记节点 Cooldown + 记录 failover_chain + 上报铃铛告警
        Gw->>Up: 无感重放至下一健康节点
        Up-->>Gw: 200 SSE 流式响应
    end
    Gw->>Gw: Luau on_event/on_response + 写入当日 JSONL 账本 & 推送 Live Inspector
    Gw-->>Term: 转换并流式回传 Anthropic SSE
```

### 3.4 网关路由节点熔断、双模式生命周期与同步冲突状态机

```mermaid
stateDiagram-v2
    [*] --> Healthy: 初始化供应商节点
    Healthy --> Cooldown: "429 / 额度耗尽 / 5xx / 超时"
    Healthy --> AuthFailed: "401 / 403 / 404 鉴权或模型失效"
    Cooldown --> HalfOpenProbe: "冷却计时到期 (如 Retry-After / 指数退避)"
    HalfOpenProbe --> Healthy: "探活或首笔转发成功"
    HalfOpenProbe --> Cooldown: "探活仍失败"
    AuthFailed --> Healthy: "用户更新凭据/模型映射并探活成功"

    state "同步条目合并状态机 (Wave 5)" as SyncState {
        [*] --> Clean
        Clean --> FastForward: "仅远端更新且本地无修改"
        Clean --> TombstoneMerged: "Memory 按 UUID + updated_at/deleted_at 合并"
        Clean --> OfflineGuard: "local.last_synced_at < tombstone_gc_before 拦截疑似已删复活"
        Clean --> ConflictPending: "双端并发分叉修改同一资产"
        ConflictPending --> ResolvedLocal: "保留本地并备份"
        ConflictPending --> ResolvedRemote: "采用远端覆盖并本地留备"
        ConflictPending --> KeptCopy: "重命名保留双份副本"
        FastForward --> PushMode
        TombstoneMerged --> PushMode
        OfflineGuard --> ConflictPending
        ResolvedLocal --> PushMode
        ResolvedRemote --> Applied: "按策略触发资源库 Apply"
        KeptCopy --> PushMode
        state "双模式提交分发" as PushMode {
            [*] --> StrongCas: "Git non-ff / WebDAV 强 ETag If-Match / S3 If-Match"
            [*] --> ShardedWrite: "无条件写分片 manifests/<device_id>.json (device_seq + 条目级 item_vv + unresolved_siblings)"
        }
        StrongCas --> RePullRetry: "412 / non-ff 冲突重拉合并"
        RePullRetry --> Clean
        StrongCas --> Applied: "2xx 确认成功 -> 推进 base_sha256 & last_synced_rev"
        ShardedWrite --> ReadbackVerify: "上传缺失 blobs 后写入分片并回读校验 device_seq (未决冲突项不吸收对方 item_vv)"
        ReadbackVerify --> Applied: "device_seq 校验一致 -> 推进 observed_device_seqs & 已解决项 base_sha256"
    }
```

---

## 4. 关键设计决策

### 4.1 数据库 DDL 与持久化存储契约
- **数据库 DDL 与 ER 图**：**无**（本方案严格遵循零 SQLite 纯文件桌面架构，不建关系型库表，也不涉及外部 MQ）。
- **本地纯文件持久化契约拓扑（全部落盘于 `arbiter_home()`，新增字段统一 `#[serde(default)]`，写盘统一经 `atomic_write_bytes`）**：

| 文件路径（相对 `arbiter_home()`） | 所属 Wave | 权限 | 说明 |
| :--- | :--- | :--- | :--- |
| `app-prefs.json` | Wave 1 | 默认 | 主题模式、应用内通知弹窗与提示音开关、决策队列快捷键等应用通用偏好（移除 `AppPrefsConfig.system_notifications` 活跃字段与设置页「系统通知」开关及 `osascript` 触发，因 `AppPrefsConfig` 无 `deny_unknown_fields`[已核验]，旧配置文件中的 `system_notifications` 字段仅反序列化兼容并默认忽略） |
| `terminal.json` | Wave 1/2 | 默认 | 扩展既有 `TerminalPrefsConfig`：字体族、Nerd/CJK 回退、行高倍率、连字、配色主题 ID、Minimum Contrast 开关与阈值、`Option as Meta`、选中即复制、`smart_copy_unwrap`（智能合并跨行复制开关，默认 `true`）、滚动回底策略、自定义 Triggers、Shell Integration 开关 |
| `model-pricing.json` | Wave 1 | 默认 | 内置可编辑模型输入/缓存/输出单价表（USD / 1M tokens） |
| `providers/*.toml` | Wave 1 | 默认 | 新增 `mimo.toml`、`hermes.toml`；全量 `CliProvider` 扩展 `side_chat_command` |
| `library/instructions/*.md` & `rules/*.md` | Wave 3 | 默认 | 全局与项目级指令与模块化规则（YAML Frontmatter + Markdown） |
| `library/skills/<skill-id>/` | Wave 3 | 默认 | 统一技能目录（含 `SKILL.md` 与脚本资源） |
| `library/mcp.json` & `rtk.json` | Wave 3 | 默认 | MCP Server 统一定义（含 `alwaysLoad` / `code_mode`）与 RTK 受管开关 |
| `library/memories/<scope>/<uuid>.md` & `_tombstones.json` | Wave 3 | 默认 | 纯文件记忆主存储（Frontmatter 含 `id/scope/project_key/agent_id/kind/tags/created_at/updated_at/deleted_at`）及轻量级删除水位线索引 `_tombstones.json` |
| `library/library_applied.json` & `backups/` | Wave 3 | 默认 | 按规范化 `target_path` 维护 `owners` 聚合归属、围栏/键/目录哈希追踪与同步前快照备份 |
| `cache/memory_vectors_v1.bin` & `tools/models/` | Wave 3 | 默认 | 派生 ONNX 向量索引与按需模型目录（严禁同步，缺失降级 BM25） |
| `gateway/config.json` & `credentials.json` & `tokens.json` | Wave 4 | `0o600`（目录 `0o700`） | 监听端口（Standard 默认 `13425` / Test 默认 `13426`）、路由组 5 策略、意图路由；`tokens.json` 存储 `Admin Control Token` 与服务端绑定 `TokenPrincipal` 的作用域令牌哈希索引及 API Key 凭据，建文件即 `0o600` |
| `gateway/responses-state.json` & `~/.arbiter-takeover-lease.json` | Wave 4 | `0o600` | 有界 `/v1/responses` 续接历史映射表与全局接管共享租约及逐键 WAL 状态（`state: Applying \| Active`、`owner_flavor/home`、事务进程 `tx_pid`、服务网关宿主 `(gateway_pid, gateway_process_start_time, gateway_instance_id, gateway_port)`、`true_original_before_state/written_value`；配合 `.lock` 实现跨风味互斥与单风味保活复用/崩溃恢复） |
| `run/gateway-v1.json` | Wave 4 | `0o600` | 按 `arbiter_home()` 隔离的独立网关宿主进程元数据 `{ pid, process_start_time, instance_id, flavor, home, port, admin_token_sha256, protocol_version }` |
| `gateway/middlewares/*.luau` | Wave 4 | 默认 | 网关扩展 Luau 中间件脚本 |
| `gateway/ledger/YYYY-MM-DD.jsonl` | Wave 4 | 默认 | 网关实时路由与 Token/费用按日 JSONL 账本 |
| `sync/config.json` & `sync/state.json` & `sync/conflicts/` | Wave 5 | `0o600` | E2EE 同步后端配置（不含明文主密码）、`base_sha256` 条目状态与冲突备份 |

---

### 4.2 Wave 1：Paseo 极简布局、设置中心、Orca 交互与选区旁聊

#### 4.2.1 主画布全局路由与顶栏/侧栏瘦身
- **`ArbiterApp` 新增路由字段**（`crates/arbiter-app/src/state.rs`）：
  ```rust
  pub enum GlobalCanvasView {
      Library(LibraryTab),
      Usage,
      Sessions,
      Settings(SettingsSection),
  }
  pub enum SettingsSection {
      General, Terminal, Agents, ProvidersAndGateway, Lsp, SyncAndBackup, AboutAndUpdates,
  }
  ```
  - 主内容区渲染优先检查 `active_global_view`：为 `Some(view)` 时全画布渲染对应全局视图，**不覆盖**当前工作区 `MainTab` 记忆；点击顶栏中部 `终端 | 看板 | 文件` 或点击侧栏任意工作区/会话行时将 `active_global_view = None` 切回工作区内容。
- **顶栏（`crates/arbiter-app/src/main.rs`）瘦身映射**：
  - 保留左侧：侧栏折叠按钮（`⌘\`）+ 当侧栏折叠时额外呈现极简设置图标按钮（直达 `Settings(General)`）+ `项目 / 工作区` 面包屑；
  - 保留中部：`终端 | 看板 | 文件`（及插件页签）分段控制；
  - 精简右侧：移除常驻 `用量`、`Agent`、`LSP`、主题切换按钮；保留「测试版徽标（仅 test flavor）」、「更新状态按需提示（仅检测到更新/下载中/待重启时展示）」、「全局决策队列徽标（未决总数 > 0 时高亮）」、「全局通知铃铛（未读计数）」、「全局搜索 (`⌘P`)」。
- **侧栏底部固定入口（`crates/arbiter-app/src/workspace_rail.rs`）**：
  - 在滚动树 `flex_1().overflow_y_scroll()` 下方固定渲染带顶部分割线的 Footer 导航组：`资源库`、`用量`、`会话`、`设置 (⚙)`；
  - 「设置 (⚙)」行右侧按状态呈现轻量点状/数字角标（存在活跃 LSP Error 时展示红点，有可安装更新时展示蓝/琥珀点）；
  - **严格保留既有红线**：活跃会话行非悬停且未开菜单时右侧常驻等宽 `@agent_name`；Tooltip 首行 `标题 (@agent_name · Provider · 模型)`；会话列表严格按持久化 `created_at_unix` 倒序排列。

#### 4.2.2 统一设置中心迁移与 LSP 零退化复用
- 新建 `crates/arbiter-app/src/settings_view.rs`，采用左导航（~`210px`，7 大分组）+ 右内容区结构：
  1. `通用与外观`：主题模式（跟随系统 / 浅色 / 深色）、界面字号、编辑器自动保存（`editor.json`）、应用内通知弹窗与提示音开关（移除不可跳转的「系统通知」开关）；
  2. `终端与快捷键`：直接读写扩展版 `TerminalPrefsConfig`（主字体族、Nerd/CJK 回退、字号/行高/连字、终端配色主题、Minimum Contrast 开关与阈值、光标样式与闪烁、Option as Meta、选中即复制、「智能合并跨行复制」开关[`smart_copy_unwrap`，默认开启]、Scroll on keystroke、Shell Integration、Triggers 正则编辑器）；
  3. `Agent 与协同`：复用抽离自 `modals.rs` 的 `render_cli_settings_content`、`render_openspec_engine_card`、`render_global_stage_routes_card`（保留 `render_cli_edit_submodal` 作为编辑/新建自定义 Provider 弹窗），并在卡片内展示绑定供应商与资源库已同步资产摘要；
  4. `供应商与网关`：Wave 1 先提供模型端点配置（供独立旁聊抽屉直连）与单价入口，Wave 4 接入完整供应商池、5 策略路由组、意图路由与网关双模式生命周期；
  5. `LSP 语言服务`：从 `lsp_ui.rs` 抽离 `render_lsp_settings_content` 完整嵌入设置中心右栏，原 `ArbiterApp` 内的 `LspTaskKey` 并发状态机、`lsp_env_probing`、`started_java_epoch`、`java_lsp_check_seq` 与 `merge_java_lsp_status` **完全原样保留**，菜单栏「LSP 语言服务管理...」与代码视图工具栏 LSP 徽章统一切换至 `GlobalCanvasView::Settings(SettingsSection::Lsp)`；
  6. `同步与备份`：Wave 5 接入 E2EE 后端与冲突解决入口（Wave 1 先展示占位引导或本地偏好导入导出）；
  7. `关于与更新`：抽离自 `modals.rs` 的更新通道/测试版追踪/版本信息卡片。
- `⌘,` 与 macOS 菜单栏「CLI 设置...」直接打开 `GlobalCanvasView::Settings(SettingsSection::Agents)`（或按最近/指定分组跳转）。

#### 4.2.3 内置 Provider 扩展、存量回填与 `side_chat_command`（`crates/arbiter-plugin/src/provider.rs`）
- `CliProvider` 结构体新增字段：
  ```rust
  #[serde(default)]
  pub side_chat_command: Option<String>,
  #[serde(default)]
  pub side_chat_min_version: Option<String>,
  #[serde(default)]
  pub side_chat_submit_mode: SideChatSubmitMode, // SingleFrameBracketedCr | DrawerOnly（默认 DrawerOnly）
  #[serde(default)]
  pub side_chat_confirm_patterns: Vec<String>,   // 专属 /btw 消费确认匹配特征（为空时禁止单帧直写）
  #[serde(default)]
  pub side_chat_error_patterns: Vec<String>,     // 无效指令/报错否定特征（如 "Unknown command"）
  ```
- **13 款承诺 Agent 能力矩阵核验、Wave 1 达标启用与保守兜底**（`builtin_side_chat_profiles` & `ensure_and_load_providers`）：
  由于 `ensure_and_load_providers`（`provider.rs:177`）仅释放缺失文件，升级后必须增加存量 TOML 字段探测逻辑（先解析原始 `toml::Value` 表检查是否声明 `side_chat_command` / `side_chat_submit_mode` / `side_chat_confirm_patterns` 键），并由统一档案表 `builtin_side_chat_profiles` 覆盖 `proposal.md` 承诺的全部 **13 款原生 `/btw` Agent**（`agy`、`claude`、`codex`、`opencode`、`cursor-agent`、`copilot`、`qwen`、`kimi`、`kiro`、`droid`、`grok`、`mimo`、`hermes`）：
  - **严格禁盲开旧版/未验证版，本波次完成 13 款逐款核验与达标启用**：当前基线已验证 `claude >= 2.1.72` 直接预置 `SingleFrameBracketedCr` 与专属确认/报错匹配特征；**其余 12 款承诺 Agent 明确纳入 Wave 1 实施任务（`tasks.md` 任务 `3.5`）与 Wave 1 验收（`11.1` / `TC-W1-05`～`07`）**——在 Wave 1 开发期逐款实测上游 CLI 版本、单帧 `\x1b[200~...\x1b[201~\r` 提交语义及专属 `/btw` 消费确认特征：实测达标项在 Wave 1 直接写入其 `side_chat_min_version`、`side_chat_confirm_patterns`、`side_chat_error_patterns` 并启用 `SingleFrameBracketedCr`；若实测某款上游尚未发布支持 `/btw` 的稳定版本（例如 `codex 0.114.0` 上游无 `/btw`，`/btw` 别名于 2026-05-20 PR `#23592` 才合入）或 TUI 不兼容单帧提交，须固化实测版本门限/阻断结论并保持 fail-closed `DrawerOnly` 零写入兜底（后续用户升级至达标版本自动解锁或通过 `provider.toml` 显式配置），绝不绕过版本与确认特征校验盲开；
  - **存量 TOML 4 条加载优先级**：
    1. **TOML 显式非空值**（如用户在 `pi.toml` 配置 `side_chat_command = "/btw"`）：最高优先级生效；缺 `side_chat_submit_mode` 或 `side_chat_confirm_patterns` 为空时默认 `DrawerOnly`；
    2. **TOML 显式空串禁用**（`side_chat_command = ""`）：视为用户显式关闭原生旁聊，**禁止回填覆写**，运行期强制走独立旁聊抽屉；
    3. **旧内置配置缺失 `side_chat_command` 键**：从 `builtin_side_chat_profiles` 同步回填 `side_chat_command`、`side_chat_min_version`、`side_chat_submit_mode`、`side_chat_confirm_patterns` 与 `side_chat_error_patterns` 并置 `dirty = true` 原子写回；
    4. **自定义第三方 Provider 缺键**：保持 `None` 与 `DrawerOnly`，兜底独立抽屉。
- 新增 2 个内置 Provider 模板并纳入 `is_builtin_provider_id(id)`（共 26 款内置）：
  1. `mimo`：名称 `Xiaomi MiMo Code`，bin `mimo`，`model_flag = Some("--model")`，`install_cmd` 支持官方脚本 / `npm install -g` / `brew` 检测，`upgrade_cmd` 与 `uninstall_cmd` 同步补齐，`side_chat_command = Some("/btw")`；
  2. `hermes`：名称 `Nous Hermes Agent`，bin `hermes`，`model_flag = Some("--model")`，`install_cmd` 支持官方安装脚本 / `pipx install`，`upgrade_cmd` 与 `uninstall_cmd` 同步补齐，`side_chat_command = Some("/btw")`。
- 为 13 个已核实原生支持 `/btw` 的内置 Agent 预置 `side_chat_command = Some("/btw".into())`：
  `agy`、`claude`、`codex`、`opencode`、`cursor-agent`、`copilot`、`qwen`、`kimi`、`kiro`、`droid`、`grok`、`mimo`、`hermes`；其余 13 款默认 `None`。

#### 4.2.4 Orca 三项交互与策略 A 旁聊数据结构表

| 模块 / 类型 | 关键字段（字段名 \| 类型 \| 必填 \| 默认值 \| 说明） |
| :--- | :--- |
| **`DecisionQueueItem`**（内存聚合，跨工作区） | `workspace_id: Uuid`（必填）、`project_name: Option<String>`（`#[serde(default)]`，来自 `RootProject.name`）、`workspace_name: String`（必填）、`session_title: Option<String>`（`#[serde(default)]`，按 `custom_title > session_title > osc_title` 取值）、`agent_name: String`（必填）、`provider_id: String`（必填）、`state: AgentState`（必填，`WaitingApproval` 或 `waiting_user_cooldown` 除外）、`summary_line: String`（必填，取末尾审批上下文）、`waiting_since_unix: u64`（必填，排序基准）、`priority: u8`（默认 `0`：`WaitingApproval=1`，等待输入=`2`）；卡片展示 `项目名 / 工作区名 · @agent_name · provider_id` 与会话标题，避免多项目均含「默认」工作区时的来源歧义 |
| **`InlineReviewDraft`**（`ArbiterApp` 工作区草稿池） | `id: Uuid`（必填）、`workspace_id: Uuid`（必填）、`repo: String`（必填）、`rel_path: String`（必填）、`start_line: usize`（必填）、`end_line: usize`（必填）、`snippet: String`（必填）、`comment: String`（必填）、`created_at_unix: u64`（必填）；支持在 `diff_view.rs` / `code_view.rs` 逐行点击添加多条草稿，点击「一键回流 Agent」拼装统一 Markdown 评审单写入目标 PTY，并可选同步触发既有 `flow_reject_task_with_findings` |
| **`AppNotification`**（通知中心铃铛队列，最多保留 200 条） | `id: Uuid`（必填）、`kind: NotificationKind`（必填：`AgentCompleted \| ApprovalRequired \| TerminalBell \| TerminalOscNotify \| ProcessExited \| GatewayFailover`）、`title: String`（必填）、`body: String`（必填，须为终端末尾有效输出摘录[过滤纯空行/分隔线/提示符噪音，回退真实事件说明如「任务已完成响应」]，严禁将 `workspace_name` 重复塞作正文）、`workspace_id: Option<Uuid>`（选填）、`project_name: Option<String>`（`#[serde(default)]`）、`workspace_name: Option<String>`（`#[serde(default)]`）、`session_title: Option<String>`（`#[serde(default)]`，按 `custom_title > session_title > osc_title` 取值）、`agent_name: Option<String>`（选填）、`created_at_unix: u64`（必填）、`read: bool`（默认 `false`）、`severity: NotificationSeverity`（默认 `Info`）；支持点击一键切换工作区+激活目标终端（瞬移）。同终端连续未读 `AgentCompleted` 通知按 `(workspace_id, agent_name, terminal_instance)` 原地合并更新（更新标题/摘要/时间并置顶去噪）；用户当前正聚焦该终端窗口时抑制应用内弹窗与提示音打扰；彻底移除 `orca_overlays.rs` 中 `/usr/bin/osascript` 系统级桌面通知调用与设置页「系统通知」开关，保留应用内通知铃铛一键瞬移、应用内轻弹窗与 `afplay` 提示音 |
| **`SideChatSession`**（策略 A 旁聊抽屉状态） | `id: Uuid`（必填）、`workspace_id: Option<Uuid>`（选填）、`source_agent: Option<String>`（选填）、`selected_text: String`（必填）、`context_excerpt: String`（必填，前后 20 行脱 ANSI 终端或代码上下文）、`messages: Vec<SideChatMessage>`（必填，`role/content/ts`）、`model_override: Option<String>`（选填，默认空走轻量/网关默认路由）、`streaming: bool`（默认 `false`） |

- **策略 A 路由判定与单帧零残留门禁**（`crates/arbiter-app/src/side_chat_drawer.rs` & `crates/arbiter-swarm/src/terminal.rs`）：
  - **底层 PTY/Host 传输边界（实证 `arbiter-pty-host/src/client.rs:894` & `main.rs:1263`）**：`write_pty_data` 按 `PTY_DATA_CHUNK_MAX`（`64 KiB`）分片且 `write_pty_input` 写入后无 CLI 提交回执，跨进程管道本身不具备跨块事务原子性。因此硬性规定 `const SIDE_CHAT_PTY_MAX_BYTES: usize = 4096`（含 `/btw` 命令前缀、选区摘录与 `\x1b[200~...\x1b[201~\r`，远低于 `64 KiB` 确保单次 `write_frame` 整帧送达），**超出 `4096B` 在写任何字节前直接零写入兜底独立抽屉**。
  ```text
  const SIDE_CHAT_PTY_MAX_BYTES: usize = 4096;

  fn can_submit_single_frame_pty(t, payload_bytes_len) -> Result<(), &'static str>:
      if !t.is_alive() || t.provider_id == "shell":
          return Err("非存活会话或 Shell 无原生提交协议")
      let provider = resolve_provider(t.provider_id)
      if provider.side_chat_command.as_deref().map(str::trim).filter(|s| !s.is_empty()).is_none():
          return Err("未配置或已显式禁用原生旁聊命令")
      if provider.side_chat_submit_mode != SideChatSubmitMode::SingleFrameBracketedCr:
          return Err("Provider 能力位为 DrawerOnly（未通过单帧提交白名单），零写入兜底")
      if provider.side_chat_confirm_patterns.is_empty():
          return Err("未配置专属 /btw 消费确认匹配特征，零写入兜底")
      if !meets_min_version(t.detected_cli_version(), provider.side_chat_min_version):
          return Err("本机 CLI 版本缺失或低于 side_chat_min_version，零写入兜底")
      if !t.is_bracketed_paste_enabled() || t.is_alt_screen():
          return Err("未开启 BRACKETED_PASTE 或处于全屏 alt_screen，零写入兜底")
      if payload_bytes_len > SIDE_CHAT_PTY_MAX_BYTES:
          return Err("单帧载荷超过 4096B 安全阈值（严禁触发 Host 64KiB 分片），零写入兜底")
      if t.state() != AgentState::Idle || t.has_unsubmitted_input_or_cooldown():
          return Err("仅 Idle 且无未提交草稿/冷却允许写入，拦截 Starting/Busy/WaitingApproval")
      Ok(())
  ```
  - **专属单帧安全投递 `ManagedTerminal::inject_side_chat_safe(payload)`**（严禁复用会清除输入保护的 `inject_bracketed_paste`）：
    1. **写前全量 7 重门禁校验**：入口执行 `can_submit_single_frame_pty`；任一不满足时**写前零字节直接兜底独立抽屉**（不向 PTY 写任何字符）；
    2. **写前 180ms 静止防抖复核（尚未向 PTY 写任何字节）**：先记录当前终端 `revision` 与时间并等待 180ms 静止窗口；若窗口内收到新 PTY 输出、退出 `BRACKETED_PASTE`、进入 `ALT_SCREEN`、`WaitingApproval`/`Busy` 或用户开始键入，**立即中止并回退独立抽屉，主输入框 0 残留**；
    3. **净荷净化与单帧写出**：将正文压平换行并剥离 `\r`/`\n`/`\x1b`（防 `\x1b[201~` 逃逸），在单次 `self.state.lock()` 内复核 `can_submit_single_frame_pty`（**绝不清空** `waiting_user_cooldown`/`last_unsubmitted_keystroke_at`），拼装单一连续切片 `\x1b[200~<sanitized_single_line>\x1b[201~\r`（`<= 4096B`）单次 `write_bytes` 写出（Local 直接 `writer.write_all + flush`，Hosted 单 `FRAME_TYPE_PTY_DATA` 帧送达不拆分）；
    4. **写出后严谨确认与 `DeliveryUncertain` 未知结果兜底**：鉴于 `terminal.rs:1018` 在无 Stop Hook 时只要收到可见输出或命令报错（如 `Unknown command` / 按普通文本执行）即会触发 `AgentState::Busy` 且 PTY 本身无协议 ACK，因此**严禁将裸 `AgentState::Busy` 或普通输入回显直接视为 `/btw` 原生提交成功**！写出后启动 2s 观察窗口，由各 Provider 在 `builtin_side_chat_profiles` 中配置的数据驱动规则判定——仅当同时满足 ① 未匹配 `provider.side_chat_error_patterns`（未知命令/无效指令报错）、② 匹配到至少一条 `provider.side_chat_confirm_patterns`（该 Provider 专属的 `/btw` 边栏提示或结构化旁聊消费信号）时才标记确认成功；若 `write_bytes` 返回 I/O 错误、出现报错、仅有普通 `Busy`/回显而无专属消费信号，或 2s 超时仍无信号，一律立即标记 **`DeliveryUncertain`**，**严禁自动重发写 PTY**（防重复执行或把残余文本再次送入主输入框），弹出告警通知提示用户「投递状态未知，请人工核查主终端输入框」，并在独立旁聊抽屉保留本次提问副本供无缝继续。
  - **独立抽屉「一键回流主会话」强制复用同一 7 重门禁与 `DeliveryUncertain` 保护**：点击回流同样必须校验 `side_chat_submit_mode == SingleFrameBracketedCr`、版本达标、`<= 4096B`（超长截断预览或拒绝直写）、`is_bracketed_paste_enabled()`、非 `ALT_SCREEN`、`AgentState::Idle` 与无草稿冷却；不满足任一条件时**写前零字节拦截，且严禁提供「强制确认发送」绕过审批守卫**，仅提供「复制结论到剪贴板」与「暂存至待空闲队列（待人工审批通过、主会话恢复 `Idle` 且通过写前 180ms 静止复核后再写出）」二选一。

#### 4.2.5 交付/归档面板展示简化（`crates/arbiter-app/src/board/deliver_drawer.rs`）
- **归档结果日志按成败分流折叠**：在 `ArbiterApp` 新增按 `repo_name` 键控的展开集合 `archive_report_expanded_logs: HashSet<String>`（新一轮归档或切换工作区时清空）。对于 `item.ok == true` 的仓库条目，默认折叠原始英文 `openspec archive` CLI stdout/stderr（`item.message`），仅展示紧凑摘要行（`成功` 胶囊 + 仓库名/`(总仓)` + `knowledge_path` 胶囊 + 从 `item.message` 提取的精简规范同步计数如「同步 N 项规范」+ 非空日志时的「查看日志 ▸ / 收起日志 ▾」切换按钮）；对于 `item.ok == false` 的条目，默认展开错误详情以便排查。
- **归档完成后收起过时提示与顶部说明修正**：统一判定 `is_archived = last_archive_report.as_ref().is_some_and(|r| r.all_ok) || app.has_executed_irreversible_archive_action() || crate::board::is_overlay_archived(&overlay)`。当 `is_archived == true` 时：① 自动抑制 `needs_base_confirm`（收起过时的「未记录建树基准」黄色确认条与黄色卡片边框）；② 顶部状态胶囊改显「已归档」（成功色调）替代「未绑定活跃变更」，顶部说明改为归档完成后操作引导，避免刚归档成功却提示“未绑定变更，已禁点归档”。当 `!is_archived && needs_base_confirm` 时，将原冗长确认提示压缩为单行短文案（如 `未记录建树基准，当前推导为「<source>」（可右侧改选）`），完整原因收进 `.tooltip(...)`。

---

### 4.3 Wave 2：PTY 终端内核、协议与渲染强化

#### 4.3.1 跨 Crate 协议与内核结构扩展
1. **`crates/arbiter-pty-host/src/protocol.rs` & `main.rs` & `client.rs`**：
   - `ClientMessage::CreateTerminal` 与 `ClientMessage::Resize` 增加 `#[serde(default)] pub pixel_width: u16`、`#[serde(default)] pub pixel_height: u16`；
   - `arbiter-pty-host` 写入 `portable_pty::PtySize { rows, cols, pixel_width, pixel_height }`，消除 `0` 硬编码。
2. **`crates/arbiter-swarm/src/terminal.rs`**：
   - `TerminalSpan` 新增：
     - `pub hyperlink: Option<String>`
     - `pub underline_style: UnderlineStyle`（`None | Single | Double | Curly | Dotted | Dashed`）
     - `pub underline_color: Option<u32>`（支持 SGR 58）
   - `TerminalSnapshot` 新增：
     - `pub kitty_keyboard_flags: u8`（映射 `TermMode::KITTY_KEYBOARD_PROTOCOL` 等低位标志）
     - `pub focus_reporting: bool`（映射 `TermMode::FOCUS_IN_OUT`）
     - `pub mouse_tracking: MouseTrackingMode`（`None | Click | Drag | Motion`，区分 1000/1002/1003）
     - `pub synchronized_output: bool`（DEC 2026 状态）
     - `pub dynamic_cwd: Option<PathBuf>`（来自 OSC 7）
     - `pub progress: Option<TerminalProgress>`（来自 `OSC 9;4`，`state: ProgressState { Hidden, Normal, Error, Indeterminate, Paused }`, `percent: u8`）
     - `pub prompt_marks: Vec<PromptMark>`（来自 `OSC 133` A/B/C/D：`abs_line: usize`, `kind: PromptMarkKind`, `exit_code: Option<i32>`）
   - `extract_snapshot_rows` 精确升级：
     - 读取 `cell.zerowidth()` 切片并将其附加至 `text` 与 `cells` 首格（`(' ', 0)` 占位格跳过），解决组合字符（变音符、VS16、Emoji ZWJ）截断问题；
     - 提取 `cell.hyperlink().map(|h| h.uri().to_string())`；
     - 优化 `can_merge`：同样式且同 `hyperlink`/`underline_style`/`underline_color` 的连续可显示字符合并（保留连续同样式 `TerminalSpan` 合并与 `cell.zerowidth()` / `cell_suffixes`），避免 CJK/Box-Drawing 逐字拆分导致渲染开销暴涨；网格列对齐在渲染整形阶段 `prepare_row` 精确处理；
     - `Color::Named(nc)` 优先读取 `term.colors()[nc as usize]`，未覆写时使用当前配置终端主题调色板（不再写死 ANSI 16 色）。
   - `PtyEventListener` 与流式解析拦截：
     - 处理 `TermEvent::Bell`，以及在 `EvictionTrackingHandler`（或轻量字节前置扫描器）解析 `OSC 7`（`file://host/path` 解码）、`OSC 9;4;st;pr`、`OSC 9` / `OSC 99` / `OSC 777` 桌面通知、`OSC 133;A|B|C|D;exit` 命令块标记；通过通知通道上报 `arbiter-app` 全局铃铛；
     - `TermEvent::ColorRequest(idx, fmt)` 从当前绑定的主题真实 `fg`/`bg`/`cursor` 调色板取值回复，确保 TUI 暗/亮背景自检测完全准确；
     - `ManagedTerminal::set_focused(focused)` 在 `TermMode::FOCUS_IN_OUT` 开启时经 `pty_write_tx` 异步写入 `\x1b[I` / `\x1b[O`；
     - 读线程微批合并与 DEC 2026 协同：收到输入块后短暂合并（如 `<= 4ms` 或 64KB 批处理上限）再触发 `on_wakeup`，且当处于 DEC 2026 同步更新缓冲期（最长保护窗口 150ms 防异常 TUI 锁屏）时暂缓发射渲染唤醒，消除半帧闪烁；
     - 零配置 Shell Integration：仅当启动命令行识别为交互式 `zsh` / `bash` / `fish` 且未关闭偏好时注入（`zsh` 通过受管临时 `ZDOTDIR` 代理 `.zshrc` 加载用户原 `~/.zshrc` 后挂 `precmd`/`preexec` 发 OSC 7 与 OSC 133；`bash` 通过 `--rcfile` 包装；`fish` 通过 `-C` 钩子）；**严禁改写用户真实 rc 文件，严禁注入直启 AI CLI**；
     - `ManagedTerminal::reset_terminal()` 执行 `RIS`（`\x1bc`）复位终端模式与调色板并清屏；
     - 统一 Triggers 引擎：`TerminalTriggerRule { id, pattern, case_sensitive, action: TriggerAction { ApprovalDetect, Highlight { fg, bg }, Notify { title } }, enabled }`，整合原有 6 条内置审批正则与自定义规则；
     - `extract_grid_text_with_mode` / `extract_grid_text_from_term` 选区提取升级：
       - **宽字符起点边界对齐**：提取选区时，若起点 `col_start > 0` 落于 `Flags::WIDE_CHAR_SPACER`，先将 `col_start -= 1` 对齐至完整全角字符主格（`Raw` 与 `Smart` 模式均生效，防止丢首字）；
       - **复制行合并模式 `CopyLineJoinMode { Raw, Smart }`**：保留 `extract_grid_text` 默认走 `Raw`（供列选区、旁聊上下文摘录及「原样复制」使用）；`Smart` 模式在 `WRAPLINE` 正常拼接之外，对未带 `WRAPLINE` 但明显属于 TUI（Ink/Ratatui/Bubbletea）自然语言词折行的相邻行执行保守智能合并：剥离续行公共左缩进（`trim_start`），CJK/全角字符相邻直接拼接、ASCII 词间补单空格；遇到空行、代码块围栏（```` ``` ```` / `~~~`）、列表/标题/引用/复选框项（`- `、`* `、`+ `、`• `、`1. `、`# `、`> `、`[ ]`/`[x]` 等）、表格/Box-Drawing 框线、命令提示符/日志时间戳/Diff 行、缩进层级突变或未接近折行右边界的短行/强句末标点结尾行时严格保留换行。

#### 4.3.2 渲染性能、排版与交互设计（`terminal_view.rs` & `swarm_view.rs` & `ui_tokens.rs`）
- **鼠标透传**：`on_mouse_down` / `on_mouse_move` / `on_mouse_up` 在鼠标追踪开启时按 `snap.sgr_mouse`（`\x1b[<{btn};{col};{row}M/m`）或 X10（`\x1b[M...`）编码坐标（1-based）写入 PTY（1002 仅按下移动报告，1003 悬停移动均报告）。按住 `Shift` 可在本地框选。Agent 窗格普通右击保留选区并打开 Arbiter 菜单，`Option/Alt + 右击` 向 PTY 透传普通右键。Shell 窗格按原有规则透传右键。
- **Kitty Keyboard Protocol（严格遵循 Kitty Progressive Enhancement 5 位独立协商与官方功能键表）**：
  1. **应用级快捷键最先放行**：macOS `⌘C/V/F/K/A/+/=/0/P/,/\` 与非 macOS `Ctrl+Shift+C/V/F`、`Ctrl+=/-/0` 等 Arbiter 本地快捷键先于 Kitty 编码拦截处理，绝不被编码吞掉；
  2. **按协商位分派编码与位间依赖规则**（`flags = snap.kitty_keyboard_flags`）：
     - `bit 0 (0x01, DISAMBIGUATE_ESC_CODES)`：消除 `Esc`（`\x1b[27u`）与带修饰键组合歧义（`Shift+Enter` → `\x1b[13;2u`、`Ctrl+Enter` → `\x1b[13;5u`、`Ctrl+I` → `\x1b[105;5u`、`Ctrl+[` → `\x1b[91;5u`、`Ctrl+Shift+*` 等）编码为 CSI u；无修饰可打印字符及无修饰 `Enter`/`Tab`/`Backspace` 保持传统字节（`\r` / `\t` / `\x7f`）；
     - **遗留功能键与方向键专用编码表（即使开启 `bit 3` 也绝不派发为 CSI u）**：`Up/Down/Right/Left` 按 `CSI [1;<mod>[:evt]] A/B/C/D`、`Home/End` 按 `CSI [1;<mod>[:evt]] H/F`、`F1`/`F2`/`F4` 按 `CSI [1;<mod>[:evt]] P/Q/S`、**协商模式下 `F3` 按 `CSI 13 [;<mod>[:evt]] ~`（规范已移除 `CSI R` 以避开 CPR 光标位置报告冲突）**、`Insert/Delete/PageUp/PageDown/F5..F12` 按 `CSI <num> [;<mod>[:evt]] ~`（无修饰无事件类型时省略 `1;` 与参数保持传统短序列，仅携带修饰键或 `bit 1` 事件类型时补全 `1;<mod>[:evt]`）；
     - `bit 1 (0x02, REPORT_EVENT_TYPES)`：仅为已生成 CSI（CSI u 或上述功能键/方向键）的按键在修饰参数后附 `:1`（press）/ `:2`（repeat）/ `:3`（release），并在 `TerminalView` 绑定 `on_key_up` 上报释放；**重要依赖**：仅开启 `bit 1`（或 `bit 0 + bit 1`）而**未开启 `bit 3`** 时，无修饰 `Enter`/`Tab`/`Backspace` 与无修饰普通文本仍走传统单字节编码，**绝不报告其释放事件**；仅同时开启 `bit 1 + bit 3` 时普通 `Enter` 按下/释放才编码为 `\x1b[13;1:1u` / `\x1b[13;1:3u`，方向键 `Up` 在 `bit 1` 下释放编码为 `\x1b[1;1:3A`；未开启 `bit 1` 绝不上报任何释放事件；
     - `bit 2 (0x04, REPORT_ALTERNATE_KEYS)`：携带偏移键码与基准键码 `unicode[:shifted[:base]]`；
     - `bit 3 (0x08, REPORT_ALL_KEYS_AS_ESC)`：将全部文本字符、无修饰 `Enter`（`\x1b[13u`）/`Tab`（`\x1b[9u`）/`Backspace`（`\x1b[127u`）及单按修饰键改以 CSI u 编码，但**方向键与功能键仍严格遵循上述功能键表**；
     - `bit 4 (0x10, REPORT_ASSOCIATED_TEXT)`：**严格依赖 `bit 3`**——仅当 `bit 3` 同时开启且按键产生文本（且非 `:3` release 事件）时，才在 CSI u 尾段附加 `;codepoint...` 关联文本码位（如 `bit 3 + bit 4` 下按 `a` 发 `\x1b[97;;97u`；单独开启 `bit 4` 而未开 `bit 3` 不产生额外效果，保持原始字符输出）。
- **行级 `ShapedLine` 缓存与网格列对齐整形**：为 `TerminalView` 维护按 `(row_content_hash, font_family, font_size_bits, line_height_bits, theme_id, min_contrast_bits)` 索引的 LRU 行级整形缓存（上限 2,048 行），仅重算内容或字体/主题变化的行，避免 120Hz 刷屏时每帧重复调用 `window.text_system().shape_line`。在 `prepare_row` 整形阶段：对纯 ASCII 且无图形字符、无零宽后缀的 Span 走 O(1) 整段 `shape_line` 快路径；其余含非 ASCII / 宽字符 / 零宽后缀 / 图形字符的 Span 遍历 `col in span.start_col..(span.start_col + span.col_len).min(row.cells.len())`，跳过 `width == 0` 占位格，将 Box-Drawing/Block Elements 收入 `graphics`，连续单宽无后缀 ASCII 合并整形，非 ASCII / 双宽字符 / 带零宽后缀单元格逐格取 `row.cell_text(col)` 独立整形并以 `(col, shaped)` 锚定在 `origin.x + col * cell_w`，根治 CJK 回退字体步进窄于 `2 * cell_w` 引发的跨 Span/光标/IME 预编辑空白与鼠标点击/框选列错位，同时保留 `TerminalLineCache` LRU 缓存命中收益。
- **WCAG Minimum Contrast 校正**：当开启 `min_contrast > 1.0`（默认 `3.0`）且 `fg != bg` 时，计算相对亮度对比度 `(L1 + 0.05) / (L2 + 0.05)`；若低于阈值则沿感知亮度方向自动提亮或压暗前景色直到达标（保留色相）。
- **下划线全样式与真反色光标**：绘制单线/双线/波浪线（正弦折线 path）/点线/虚线及 SGR 58 独立下划线色；`Block` 光标按 `cursor_bg` 填充实体块并用反色（`theme.bg`）重绘光标下的字符，支持 `Block/Beam/Underline` 样式切换与光标闪烁开关。
- **字体族、主题与原生手感**：
  - `TerminalPrefsConfig`（`~/.arbiter/terminal.json`，全 `#[serde(default)]`）扩展：`font_family`（默认自动选 `"Menlo"` / `"JetBrains Mono"` 等本机可用等宽字体）、`fallback_fonts`（Nerd Font / CJK 回退链表）、`line_height_scale`（默认 `1.45`）、`ligatures: bool`（默认 `false`）、`theme_id: String`（内置 `arbiter-dark`、`catppuccin-mocha`、`tokyo-night`、`one-dark`、`github-light`、`catppuccin-latte` 及 `"system-auto"`）、`min_contrast: f32`、`cursor_style`、`cursor_blink`、`option_as_meta: OptionAsMeta { None, Left, Both }`、`copy_on_select: bool`、`smart_copy_unwrap: bool`（默认 `true`）、`scroll_on_keystroke: bool`、`shell_integration: bool`、`confirm_close_active: bool`、`dim_inactive_panes: bool`、`word_separators: String`、`triggers: Vec<TerminalTriggerRule>`。
  - Box-Drawing（`U+2500..=U+257F`）与 Block Elements（`U+2580..=U+259F`）使用像素级对齐几何矩形/线段直绘，消除行间 1px 缝隙。
  - 交互安全：`Option+拖拽` 启用矩形列选区；默认 `⌘C`（非 macOS `Ctrl+Shift+C`）、`copy_on_select` 与右键「复制」遵循 `smart_copy_unwrap`，终端右键菜单新增「原样复制（保留换行）」并配独立快捷键 `⌘⇧C`（非 macOS `Ctrl+Alt+C`）始终走 `CopyLineJoinMode::Raw`；非 `bracketed_paste` 下粘贴含 `\n` 的多行文本时弹出防误执行确认框（显示待粘贴行预览）；当 `display_offset > 0` 回看历史时，任何流式输出严禁改变 `display_offset`（严格锁死视口）；关闭终端前若 `has_active_children()` 为真且开启 `confirm_close_active` 则弹窗确认；多窗格下非聚焦窗格叠加轻量半透明遮罩（`opacity 0.12`），开启广播输入时外框强制渲染 `2px` 醒目红框并在顶栏/pane 顶部显示「广播输入中」警示条。

---

### 4.4 Wave 3：资源库五件套与纯文件记忆引擎（`crates/arbiter-library`）

#### 4.4.1 外科同步引擎、宿主机外部 CLI 条件回退全覆盖判定与共享路径隔离
- **区分「受管写入目标（`write_target`）」与「宿主机外部实际读取者集合（`effective_readers`）」**：
  - 用户是否在 Arbiter 内设置 `provider.enabled = false`（`provider.rs:1621` 仅控制是否在 Arbiter UI 中隐藏启动项）**绝不能阻止用户在终端中直接启动宿主机已安装的外部 CLI**！同时，外部 CLI 往往不仅读单一固定路径，还存在**条件回退读取**——例如外部 OpenCode 会原生读取 `<proj>/AGENTS.md`，而**当 `<proj>/AGENTS.md` 不存在时，OpenCode 会自动回退读取 `<proj>/CLAUDE.md`**（见 `opencode.ai/docs/instructions#claude-md-fallback`）；`codex`、`hermes` 亦在外部终端直接读取 `<proj>/AGENTS.md`。若仅按 Arbiter 内部 `enabled` 列表判断，就会把仅为某个 Agent 勾选的规则误写入被禁用却存在于宿主机的外部 CLI 共享/回退文件中，造成直接越权污染！
  - 每个内置 Agent 定义须同时声明无条件自动读取路径 `auto_read_paths: Vec<PathPattern>` 与条件回退读取规则 `conditional_fallback_read_paths: Vec<(Condition, PathPattern)>`（例如 `opencode`：`<proj>/CLAUDE.md` when `!<proj>/AGENTS.md.exists()`）。系统通过探测宿主机已安装/受检的外部 CLI 二进制或配置目录构建 **`HostInstalledOrDetectedReaders`**（**明确忽略 `provider.enabled`** 布尔开关），对当前项目路径 `proj_dir` 下任意规范化物理路径 `P` 动态计算真实受影响读取者集合：
    `effective_readers(P, proj_dir, installed_clis) = { a ∈ HostInstalledOrDetectedReaders | P ∈ a.auto_read_paths ∨ P ∈ a.active_fallback_paths(proj_dir) }`。
- **共享/回退物理文件写入唯一合法条件与全生命周期重判**：
  - 给定物理文件 `P` 与受管规则集 `R`（目标集合 `targets(R)`）：
    1. **真独享写入条件**（确认 `effective_readers(P, proj_dir, installed_clis) ⊆ { a }`）：例如 `<proj>/.opencode/arbiter-rules.md` 仅 `opencode` 读、`<proj>/MIMO.md` 仅 `mimo` 读；而 **`<proj>/CLAUDE.md` 仅当宿主机不存在外部 `opencode`（或 `<proj>/AGENTS.md` 存在从而屏蔽其回退）时才属于 `claude` 的真独享路径**！一旦外部 `opencode` 存在且无 `AGENTS.md`，`<proj>/CLAUDE.md` 的 `effective_readers` 即为 `{claude, opencode}`；
    2. **共享及条件回退路径合法条件**：**仅当 `effective_readers(P, proj_dir, installed_clis) ⊆ targets(R)`（规则 `R` 全覆盖 `P` 的全部实际外部与条件回退读取者）时，才允许写入物理文件 `P`**，并按 `target_path -> owners` 聚合维护单个 `<!-- arbiter:begin --> ... <!-- arbiter:end -->` 围栏；
    3. **全生命周期动态重判（新增/取消勾选/宿主机 CLI 或回退条件变化）**：每次 `apply`、`rollback`、新 CLI 安装探测变化、工作区 `AGENTS.md` 增删或规则勾选变动后 MUST 重算 `effective_readers(P, proj_dir, installed_clis) ⊆ targets(R)`——例如原先三方全部勾选 `R3` 而允许写入 `<proj>/AGENTS.md`，随后用户取消勾选 `codex`（哪怕此时把 `codex` 的 `provider.enabled` 设为 `false`），`R3` **立刻丧失写入 `<proj>/AGENTS.md` 的共享资格**，引擎 MUST **当即把 `R3` 从 `<proj>/AGENTS.md` 围栏中撤出**，将具备真独享通道的 `opencode` 迁至 `<proj>/.opencode/arbiter-rules.md`，其余无法安全落盘共享/回退文件的目标（如 `hermes` 或因外部 OpenCode 回退而被阻断直接写 `<proj>/CLAUDE.md` 的 `claude`）**严禁滞留于共享或回退物理文件**，立即转入 `IsolateViaSessionInject` 或触发 `SharedTargetScopeConflict`；
    4. **非全覆盖时的 `SharedTargetScopeConflict` 隔离处置**：当任意规则的目标未能全覆盖所落共享/条件回退路径的 `effective_readers(P, proj_dir, installed_clis)`（且无真独享物理文件可写）时，预检立即阻断直写该物理文件并暴露三选一：`IsolateViaSessionInject`（推荐：不写共享或回退文件，仅在 `provider.rs` 启动目标 `agent_id` 会话时按会话隔离注入）、`PromoteToShared`（用户显式确认升级为覆盖全体 `effective_readers(P)` 后再写入 `P`）或 `Skip`（跳过）。
- **保格式 AST / CST 级外科补丁器（严禁损毁注释与原缩进）**：
  - Markdown 类目标（`CLAUDE.md`、`AGENTS.md`、`GEMINI.md`）：仅原地替换 `<!-- arbiter:begin --> ... <!-- arbiter:end -->` 围栏块，围栏外用户内容字节零修改。
  - TOML 类目标（Codex `~/.codex/config.toml` 等）：使用 `toml_edit::DocumentMut` 在 AST 层仅插入/更新/移除受管表键（如 `[mcp_servers.<id>]`），100% 保留用户原有注释、空行与键序。
  - JSON / JSONC 类目标（`settings.json`、`mcp.json`、`opencode.json`、`hooks.json` 等）：**严禁使用 `serde_json::Value` 整文件重序列化**，统一基于 `jsonc-parser` CST 获取精确字节偏移范围执行局部文本 splice（支持 `//`、`/* */` 注释与尾逗号检测），非受管键与原缩进字节 100% 不变。
  - Hermes `config.yaml`（`~/.hermes/config.yaml`）：若环境支持优先写入独立 `~/.hermes/mcp.json`；当需要同步写入 `config.yaml` 的 MCP/Hook 配置节点时，使用缩进感知 YAML 块级文本补丁器搭配行内受管注释标记（`# arbiter:begin` / `# arbiter:end`）原地替换对应受管键块，保持其余 YAML 键的注释、引号风格与缩进逐字节无损。
- **幂等、快照备份与冲突检测**：
  - Apply 前对全部待改写目标计算新旧内容 SHA-256；若与 `library_applied.json` 中记录一致且磁盘当前哈希一致，则跳过写盘（100% 幂等）。
  - 有实际写入前将受影响原文件完整备份至 `~/.arbiter/library/backups/<YYYYMMDD-HHMMSS>/`。
  - 若目标路径已存在同名 MCP Server Key 或同名 Skill 目录，且**不在** `library_applied.json` `owners` 受管名单内，标记为 `ConflictItem` 阻断覆盖，向 UI/CLI 暴露三种用户决策：`Skip`（跳过）、`BackupAndTakeover`（备份后纳入受管）、`Rename`（改名保留）。

| Agent ID | 指令/规则目标文件（全局 / 项目） | Skills 目录 | MCP 配置位置 | RTK `PreToolUse` Hook 目标 |
| :--- | :--- | :--- | :--- | :--- |
| `claude` | `~/.claude/CLAUDE.md` / `<proj>/CLAUDE.md`（若无 `AGENTS.md` 时外部 OpenCode 会条件回退读取） | `~/.claude/skills/` / `<proj>/.claude/skills/` | `~/.claude.json` (`mcpServers`) / `<proj>/.mcp.json` | `~/.claude/settings.json` (`hooks.PreToolUse`) |
| `codex` | `~/.codex/AGENTS.md` / `<proj>/AGENTS.md` | `~/.codex/skills/` / `<proj>/.agents/skills/` | `~/.codex/config.toml` (`[mcp_servers.*]`) | `~/.codex/hooks.json` / 指令规则映射 |
| `agy` | `~/.gemini/antigravity/rules/arbiter.md` / `<proj>/.agent/rules/arbiter.md` | `~/.gemini/antigravity/skills/` / `<proj>/.agent/skills/` | `~/.gemini/antigravity/mcp_config.json` | `~/.gemini/config/hooks.json` / plugin hooks |
| `gemini` | `~/.gemini/GEMINI.md` / `<proj>/GEMINI.md` | `~/.gemini/skills/` | `~/.gemini/settings.json` (`mcpServers`) | `~/.gemini/settings.json` (`hooks.PreToolUse`) |
| `cursor-agent` | `~/.cursor/rules/arbiter.mdc` / `<proj>/.cursor/rules/` | `~/.cursor/skills/` / `<proj>/.cursor/skills/` | `~/.cursor/mcp.json` / `<proj>/.cursor/mcp.json` | `~/.cursor/hooks.json` |
| `opencode` | `~/.config/opencode/AGENTS.md` / `<proj>/.opencode/arbiter-rules.md`（真独享；原生亦读 `AGENTS.md`，无后者时回退读 `CLAUDE.md`） | `~/.config/opencode/skills/` | `~/.config/opencode/opencode.json` (`mcp`) | `~/.config/opencode/hooks/` 或 plugin 配置 |
| `mimo` | `~/.mimo/MIMO.md` / `<proj>/MIMO.md` | `~/.mimo/skills/` | `~/.mimo/mcp.json` (及 `settings.json`) | `~/.mimo/hooks.json` |
| `hermes` | `~/.hermes/AGENTS.md` / `<proj>/AGENTS.md` | `~/.hermes/skills/` | `~/.hermes/config.yaml` / `mcp.json` | `~/.hermes/hooks.json` |

#### 4.4.2 零 SQLite 纯文件记忆引擎与四块架构
1. **主存储格式（`~/.arbiter/library/memories/<scope>/<uuid>.md`）**：
   - `scope`：`global` | `project` | `agent`；`kind`：`profile` | `preference` | `rule` | `fact` | `reference` | `procedure` | `episode`。
   - 自动分流：`profile / preference / rule` 默认落 `global`；`fact / reference / procedure / episode` 默认落当前 `project`（带 `project_key`，如归一化仓库目录或远程 slug）。
   - 删除采用软删除标记 `deleted_at: Option<u64>`（Tombstone），并由 `_tombstones.json` 维护轻量级删除索引与安全 GC 水位线（Tidy 仅在全部已登记设备同步水位超过 `deleted_at` 或用户显式清理时物理移除正文，同时推进 `tombstone_gc_before` 防止长期离线设备重连复活已删条目）。
2. **MCP 4 工具契约表（`arbiter-ctl memory-mcp` stdio & 网关 `/mcp/arbiter/memory` 共用核心实现）**：

| 工具名 | `_meta` 展开标志 | 入参字段（字段名 \| 类型 \| 必填 \| 默认值 \| 说明） | 出参核心字段 |
| :--- | :--- | :--- | :--- |
| `memory_search` | `alwaysLoad: true` | `query: string`（否, 空列出最近）、`scope: "all"\|"global"\|"project"\|"agent"`（否, `"all"`）、`kind: string`（否）、`project: string`（否）、`tags: string[]`（否）、`limit: integer`（否, `10`） | `items: [{ id, scope, kind, tags, title, snippet, score, updated_at }]`、`mode: "hybrid"\|"bm25"` |
| `memory_save` | 按需发现 | `content: string`（是）、`kind: string`（是）、`scope: string`（否, 自动分流）、`project: string`（否）、`tags: string[]`（否）、`id: string`（否, 传入则更新） | `id`、`scope`、`path`、`created: bool` |
| `memory_forget` | 按需发现 | `id: string`（是）、`reason: string`（否） | `id`、`deleted_at` |
| `memory_context` | 按需发现 | `project: string`（否）、`agent: string`（否）、`budget_chars: integer`（否, `2000`） | `digest: string`、`included_ids: string[]` |

3. **Digest 编译与双路检索**：
   - 会话启动时 `provider.rs` 调用 `compile_memory_digest(project_key, agent_id, budget_chars)` 将高优先级 `global` 规则/偏好与当前 `project` 核心事实编入会话系统提示上下文；
   - 检索时先计算 BM25 分数；若 `~/.arbiter/tools/models/paraphrase-multilingual-MiniLM-L12-v2/` 已按需下载且向量缓存可用，则并行计算查询向量与 `cache/memory_vectors_v1.bin` 余弦相似度，按 RRF（`1/(60+rank_bm25) + 1/(60+rank_vec)`）融合；模型缺失或推理失败时自动 100% 退化为纯 BM25，零报错阻塞。
4. **后台 Distill & Tidy**：
   - 仅在用户显式开启开关后运行（可配置触发模型与每日 Token/次预算上限）；Distill 读取已结束会话摘要提取候选记忆写入待审阅队列或自动保存（附 `source_session_id` 支持一键撤销）；Tidy 检测高相似度重复记忆与过期临时条目生成合并/归档建议。

#### 4.4.3 `arbiter-ctl` 新增 CLI 契约
- `arbiter-ctl memory-mcp`：启动 JSON-RPC 2.0 over stdio MCP 服务（无需 `ARBITER_WORKSPACE_ID` 即可独立被 Claude/Codex/Cursor 等外部客户端拉起）。
- `arbiter-ctl library <domain> <action> [flags]`：
  - `instructions | rules | skill | mcp | rtk | memory` 子域支持 `list`、`status`、`preview`、`apply [--agent <id>]`、`rollback [--agent <id>]`；
  - `memory` 额外支持 `search <query>`、`save`、`forget <id>`、`digest`；
  - `rtk` 额外支持 `gain`（输出 `rtk gain` 汇总 JSON）与 `doctor`。

---

### 4.5 Wave 4：本地协议转换与路由网关（`crates/arbiter-gateway`）

#### 4.5.1 HTTP/SSE 入站/出站端点、服务端绑定作用域认证与 `/v1/responses` 续接契约
- **全入口本地鉴权与服务端不可伪造主体（严禁信任客户端自报路径/Header 提权）**：
  - 所有网关 HTTP 端点（模型入站、MCP Router、控制面）**强制校验 `Host` 头**为 `127.0.0.1` 或 `localhost` 并**禁用通配 `Access-Control-Allow-Origin: *`**（防范浏览器端 CSRF 与 DNS Rebinding 攻击）；
  - 网关在 `<arbiter_home>/gateway/tokens.json`（建文件即 `0o600`）维护**分层令牌与服务端绑定主体表 `token_sha256 -> TokenPrincipal`**，彻底取代单一共享令牌：
    1. **`Admin Control Token`**：仅 `arbiter-app` 主进程控制面持有（严禁注入 PTY 或外部 Agent 配置文件），独占 `/_arbiter/*`（`health` / `inspector/events` / `reload`）与作用域令牌签发权限；任意非 Admin 作用域令牌调用 `/_arbiter/*` 一律返回 `403 Forbidden`。其中 `GET /_arbiter/health` 响应可验真的宿主身份体 `{ ok: true, instance_id, flavor, home, port, pid }`，且独立网关守护进程启动后同步将 `{ pid, process_start_time, instance_id, flavor, home, port, admin_token_sha256, protocol_version }` 写入 `<arbiter_home>/run/gateway-v1.json`；
    2. **`Scoped Capability Token`（`TokenPrincipal`）**：绑定 `{ principal_id, scopes: [ModelInvoke | McpHub | Memory], bound_agent: Option<AgentId>, bound_project: Option<ProjectKey>, allowed_mcp_servers: Vec<String>, allow_memory_global_write: bool }`。Arbiter 内部 PTY 启动时由控制面按 `(project, agent)` 动态签发（或复用）绑定该会话主体与工作区项目的隔离令牌注入环境；资源库同步至外部 CLI 配置文件时为每个 Agent 签发绑定对应 `bound_agent` 与作用域的独立静态令牌写入其受管 `headers.Authorization`；
  - 模型入站全部路径均强制校验绑定 `ModelInvoke` 作用域的有效 Token（缺失或无效返回 `401 Unauthorized`，权限不足返回 `403 Forbidden`）：OpenAI 端点校验 `Authorization: Bearer <token>`，Anthropic 端点校验 `x-api-key` 或 `Authorization: Bearer`，Gemini 端点校验 `x-goog-api-key` 或 `?key=`；
  - **MCP Router & Memory 统一主体鉴权**：
    1. 客户端请求 `/mcp/arbiter/hub/{agent}` 时，MUST 校验 `principal.scopes.contains(McpHub) && principal.bound_agent == Some(agent)`，**即使携带有效令牌但 `bound_agent` 不匹配也返回 `403` / JSON-RPC `-32003`**；公共入口 `/mcp/arbiter/hub` 仅放行显式绑定最小沙箱角色 `bound_agent == Some("public-sandbox")` 的令牌，其他主体一律拒绝；
    2. `tools/list`、`find_tools`、`call_tool` 与 Luau `run_code` 内 `mcp.call(server, tool, args)` 全部共用 `authorize_mcp_tool(&principal, server, tool)` 策略函数：按 `principal.bound_agent` 对应资源库实时授权白名单及 `principal.allowed_mcp_servers` 过滤工具发现结果与拦截未授权调用（拒绝返回 `-32003` / `403`）；
    3. `/mcp/arbiter/memory` **入口权限、新建目标落点授权与既有归属防 IDOR 校验**：
       - **入口权限强制校验**：请求 `/mcp/arbiter/memory` MUST 首先验证 `principal.scopes.contains(Scope::Memory)`；持有同项目仅具 `ModelInvoke` 或 `McpHub` 权限的令牌访问 `/memory` 一律返回 `403` / JSON-RPC `-32003`；
       - **统一目标权限辅助函数 `authorize_memory_target(&principal, target_scope, target_project_key, target_agent_id)`**：
         - `Global`：仅当 `principal.allow_memory_global_write == true` 时放行；
         - `Project`：仅当 `principal.bound_project.as_deref() == Some(target_project_key)` 且归属主体匹配时放行；
         - `Agent`：仅当 `principal.bound_agent.as_deref() == Some(target_agent_id)` 且不跨项目时放行；否则一律拒绝返回 `403` / JSON-RPC `-32003`；
       - **`memory_search` / `memory_context`（读与摘要）**：严禁信任请求体 `project` / `agent` 或请求头 `X-Arbiter-Project` / `X-Arbiter-Agent`；若显式传入且超出 `principal.bound_project` / `principal.bound_agent` 立即返回 `403` / `-32003`，否则强制仅扫描授权范围的条目；
       - **`memory_save`（无 `id` 新建 + 带 `id` 更新）与 `memory_forget` 双向归属强校验**：
         - **无 `id` 新建模式**（含显式传 `scope`/`project`/`agent`，以及根据 `kind` 自动分流至 `global` 或 `project` 的场景）：算出最终落点 `(target_scope, target_project_key, target_agent_id)` 后，**MUST 先通过 `authorize_memory_target` 校验写权限**，严禁靠隐式 `kind` 自动分流或显式入参越权写入 `global`、他项目或他 Agent；
         - **带 `id` 更新与 `memory_forget`（按 `id` 删除）**：MUST 先从磁盘加载该 `id` 对应的既有记忆 Frontmatter `(existing.scope, existing.project_key, existing.agent_id)` 通过同一 `authorize_memory_target` 校验归属，且**带 `id` 更新严禁修改既有的 `(scope, project_key, agent_id)` 三元归属字段**（若请求试图更改归属直接返 `403` / `-32003`，跨区既有 `id` 不回显条目内容）。
- **`/v1/responses` `previous_response_id` 续接状态索引（`ResponseStateStore`）**：
  - 在网关内存 LRU（并可选落盘 `0o600` 至 `gateway/responses-state.json`，上限 500 条 / TTL 24h）为每次 `/v1/responses` 响应签发稳定 `resp_arb_<uuid>`，记录 `{ gateway_response_id, upstream_provider_id, upstream_response_id, sticky_node_id, canonical_history }`（完整包含 `input`、`output`、`reasoning` 与 `function_call`/`function_call_output` 工具调用对）；
  - 收到带 `previous_response_id` 的请求时按 3 级执行：① **同原生 OpenAI Responses 上游节点健康命中**：直接映射替换原 `upstream_response_id` 透传复用上游缓存；② **触发节点 Failover 换账号或跨协议转换（Anthropic/Gemini/Chat Completions）**：由 `ResponseStateStore` 递归展开完整 `canonical_history` 与本轮 `input`（含所有工具调用结果）拼接为自包含消息列表，剥离下游不兼容的 `previous_response_id` 后翻译发送并签发新 `resp_arb_<uuid>`；③ **未知或已过期 `previous_response_id`**：严禁盲透传至异账号/异协议，立即返回 OpenAI 标准 `400 Bad Request`（`error.code = "previous_response_not_found"`, `param = "previous_response_id"`）。

| 路径 / 方法 | 协议角色 | 认证与入参/转换核心规则 |
| :--- | :--- | :--- |
| `POST /v1/chat/completions` | OpenAI Chat 入站 | `Host`+`Bearer` 鉴权；支持 `messages`/`tools`/`tool_choice`/`stream`/`reasoning_effort`；出站互转 OpenAI、Anthropic（SSE `content_block_delta`/`tool_use`）、Gemini |
| `POST /v1/responses` | OpenAI Responses 入站 | `Host`+`Bearer` 鉴权；支持 `input`/`instructions`/`tools`/`previous_response_id`/`stream`；按上述 `ResponseStateStore` 3 级续接与跨协议历史展开 |
| `POST /v1/messages` | Anthropic Messages 入站 | `Host`+`x-api-key/Bearer` 鉴权；支持 `system`/`messages`/`tools`/`thinking`/`stream`；完整互转 OpenAI `tool_calls`/`reasoning_content` 与 Gemini `functionCall`/`thought` |
| `POST /v1beta/models/{m}:generateContent` & `:streamGenerateContent` | Gemini 原生入站 | `Host`+`x-goog-api-key/?key=` 鉴权；支持 `contents`/`systemInstruction`/`tools`/`generationConfig` |
| `GET /v1/models` | 模型目录探测 | `Host`+`Bearer` 鉴权；返回本地已配路由组及启用供应商模型合并列表 |
| `POST/GET /mcp/arbiter/hub/{agent}` & `/mcp/arbiter/hub` | MCP Router（Streamable HTTP） | `Host`+`Bearer` 鉴权+Agent 授权白名单隔离；池化下游 MCP，`alwaysLoad` `_meta` 透传，其余折叠 `find_tools`/`call_tool` 与 Luau `run_code` |
| `POST/GET /mcp/arbiter/memory` | 记忆 MCP 端点 | `Host`+`Bearer` 鉴权+Project/Agent 作用域隔离；复用 `arbiter-library` Memory 4 工具实现 |
| `GET /_arbiter/health`、`GET /_arbiter/inspector/events`、`POST /_arbiter/reload` | 本地控制面 | `Host`+`Admin Bearer` 鉴权；`/health` 返回 `{ ok, instance_id, flavor, home, port, pid }` 供宿主身份验真，其余推送实时事件与热加载 |

#### 4.5.2 五策略路由组算法伪代码与粘性/Failover/账本
```text
fn select_candidate(group, candidates, session_key, now):
    let healthy = candidates.filter(|c| !c.is_cooling_down(now) && c.enabled)
    if healthy.is_empty(): return Err(AllNodesExhausted)

    // 1. 会话粘性优先（TTL = 1800s）
    if let Some(sticky_id) = session_sticky_map.get(session_key):
        if let Some(node) = healthy.find(|c| c.id == sticky_id):
            return Ok((node, "sticky_hit"))

    // 2. 按策略选取
    match group.strategy:
        Smart => sort by (has_upcoming_reset && remaining_ratio > 0.05) DESC, reset_at ASC, score DESC
        Order => healthy[0] // 配置顺序主备
        Rotate => healthy[group.cursor.fetch_add(1) % healthy.len()]
        Usage => healthy.min_by_key(|c| c.period_tokens_used)
        Pace =>
            // expected = elapsed_in_window / window_len; actual = used / quota
            healthy.min_by_float(|c| (c.actual_ratio(now) - c.expected_ratio(now)))
```
- **Failover 与冷却**：遇 `429`/额度耗尽（优先读 `Retry-After`，默认冷却 `60s`）、`5xx`/连接超时（指数退避 `15s -> 30s -> 60s -> 120s`）、`401/403/404`（标记 `AuthFailed` 冷却 `600s` 并告警）。在首个 SSE chunk 或响应体刷出给客户端之前失败，自动在同一请求内无感切下一健康节点重放（最多尝试组内 3 个节点）；每次切换记录至 `failover_chain` 并通过通道同步至 Live Inspector 与全局通知铃铛。
- **Code Mode `run_code` 与中间件沙箱**：均运行于受限 `mlua::Lua`（`sandbox(true)`），注入 `mcp.call(server, tool, args)`（单次 `run_code` 上限 16 次工具调用、15s 总超时）及中间件 `on_request` / `on_event` / `on_response`（单钩子 50ms 超时保护，异常仅打日志或按策略放行）。
- **按日 JSONL 账本（`~/.arbiter/gateway/ledger/YYYY-MM-DD.jsonl`）**：记录 `ts, request_id, agent_id, workspace_id, route_group, provider_id, model, status, latency_ms, input_tokens, cached_tokens, output_tokens, cost_usd, failover_chain`，供 `usage_view.rs` 与 Live Inspector 直接聚合展示。
- **双模式生命周期连续性、双风味端口隔离与精准恢复**：
  - **按 `arbiter_home()` 隔离的独立轻量网关宿主进程**（端点元数据落盘于 `<arbiter_home>/run/gateway-v1.json`，命令入口 `arbiter-ctl gateway serve --daemon --home <arbiter_home>`）：
    - **双风味默认端口隔离**：`AppFlavor::Standard`（`~/.arbiter/`）默认绑定 `127.0.0.1:13425`，`AppFlavor::Test`（`~/.arbiter-test/`）默认绑定 `127.0.0.1:13426`，支持用户自定义及启动前空闲端口探测；
    - **持久化稳定本地 Token**：首次启动生成高熵随机 Token 写入 `<arbiter_home>/gateway/local-token`（建文件即 `0o600`）跨重启稳定复用，避免重启后运行中终端失联；
    - **退出停机绑定真实退出分支（修补 `state.rs:4740` 无忙碌默认退出漏洞）**：默认通过 `build_launch_command_with_model` 为内部 PTY 注入本地网关 `BASE_URL` 与按会话签发的 `Scoped Capability Token`（零污染外部终端）。基于 `crates/arbiter-app/src/state.rs:4700-4755` 实际退出分支明确网关行为：
      - 走 `hub.detach_all()` 的保活分支（`PendingExitIntent::UpdateRelaunch` L4708、`PendingExitIntent::ManualQuit + Some(ExitTerminalPolicy::KeepAliveDetach)` L4726）：**网关宿主进程保持存活不关闭**；重启后新 `arbiter-app` 读取 `run/gateway-v1.json` 与 `tokens.json` 执行 `/_arbiter/health` 探活并直接 Attach 复用同端口与已签发 `TokenPrincipal`，确保 Detached 会话不断链；
      - 走 `hub.kill_all()` 的终止分支（`ManualQuit + Some(ExitTerminalPolicy::KillAll)` L4733 **以及 `ManualQuit + None` 且 `busy_terminals_summary().is_empty()` 无忙碌终端默认退出分支 L4740**）：只要用户未显式开启「关闭应用后全局常驻网关」开关，**MUST 同步优雅停机网关宿主并执行全局接管还原**，绝不因 `confirmed_exit_policy == None` 而遗留孤儿网关或未还原配置。
  - **跨风味物理接管严格互斥、单风味预写 WAL 与网关宿主所有权严格分离**（彻底消除桌面保活退出误回滚生效接管，并确保崩溃/异味冲突不损坏原文件）：
    - **跨风味共享外部文件租约注册表**（`~/.arbiter-takeover-lease.json` 搭配跨进程互斥文件锁 `~/.arbiter-takeover-lease.lock`，建文件即 `0o600`，支持 `ARBITER_TAKEOVER_LEASE_PATH` 测试覆写）：租约严格区分**写盘事务控制进程 `tx_pid`** 与**实际服务网关宿主身份 `(gateway_pid, gateway_process_start_time, gateway_instance_id, gateway_port)`**：
      ```json
      {
        "state": "Applying | Active",
        "owner_flavor": "Standard | Test",
        "owner_home": "<arbiter_home>",
        "tx_pid": 12345,
        "gateway_pid": 23456,
        "gateway_process_start_time": 1796900000,
        "gateway_instance_id": "gw-uuid",
        "gateway_port": 13425,
        "updated_at_unix": 1796900010,
        "entries": [{ "canonical_target_path": "...", "key_path": "...", "true_original_before_state": "Absent | Present(Value)", "written_value": "..." }]
      }
      ```
      开启接管前 MUST 先确保本风味独立网关守护进程已启动并通过 `/_arbiter/health` 验真，再提取确定的 `(gateway_pid, gateway_process_start_time, gateway_instance_id, gateway_port)` 写入 Step 1 `Applying` 租约。
      1. **可验证的三态网关宿主探活协议 `probe_lease_gateway(lease) -> GatewayProbeOutcome`**：
         - **`GatewayAlive`**：三项全匹配——① `<owner_home>/run/gateway-v1.json` 的 `instance_id`/`pid`/`port` 与租约一致；② `sysinfo` 核验 `lease.gateway_pid` 存活且进程启动时间等于 `lease.gateway_process_start_time`（防止 OS PID 复用误判）；③ 同风味持本风味 `Admin Control Token` 调用 `GET http://127.0.0.1:<gateway_port>/_arbiter/health`（超时 `<= 500ms`）返回 `200` 且响应体 `instance_id == lease.gateway_instance_id && home == lease.owner_home`（跨风味只读验真时不跨界读取 `0o600` Token，三项核验替换为 `sysinfo` 进程名匹配 + `run/gateway-v1.json` 一致 + 本地 `127.0.0.1:<gateway_port>` 连通响应）；
         - **`GatewayUnverifiedTransient`（暂时无法验真）**：`gateway_pid` 存活、`process_start_time` 匹配且 `run/gateway-v1.json` 未指向其他实例，**仅 `/_arbiter/health` 单次 500ms 超时、短暂过载无响应或瞬时连接错误**——此时无法证实宿主已死，**严禁按失效误判并触发回滚**；
         - **`GatewayConfirmedDead`（确证宿主失效）**：满足任一即确证宿主已退出或身份已失效——① `gateway_pid` 不存在或 `process_start_time` 不匹配（PID 复用）；② `run/gateway-v1.json` 明确记录了不同的 `instance_id`；③ `/_arbiter/health` 明确返回 `200` 但 `instance_id != lease.gateway_instance_id` 或 `home != lease.owner_home`。
      2. **严格跨风味互斥（取消在线移交）**：由于外部 CLI 配置仅有单一物理文件，完全取消跨风味在线移交（Handover）。接管或还原前 MUST 获取 `~/.arbiter-takeover-lease.lock`；只要检测到存在归属其他 `owner_home` 的有效租约，先探活判定——`GatewayAlive` 或 `GatewayUnverifiedTransient` 均保守拒绝返回 `TakeoverOwnedByOtherFlavor { target_path, owner_flavor, owner_port }`；仅 `GatewayConfirmedDead` 返回 `StaleLeaseOwnedByOtherFlavor`，一律零修改外部文件。
      3. **单风味 WAL 写入时序与启动「先分状态 → 先三态探活 → 再复用/重试/仅确认失效回滚」顺序**：
         - **写盘时序**：Step 1（持 `.lock` 解析待接管外部文件现状并原子落盘 `state: Applying` WAL 租约，携带当前 `tx_pid` 与已验真网关宿主四元组）→ Step 2（按逐目标保格式写入外部配置；中途失败则按 WAL `entries` 立即逐键回滚并删租约）→ Step 3（全部成功后原子更新为 `state: Active` 并释放 `.lock`）；
         - **启动与操作时恢复/复用决策（严格区别于桌面进程 PID 与暂态超时！）**：
           - **`lease.state == Applying`（未完成事务）**：若 `owner_home == self.arbiter_home`，说明上次 Step 1→3 写盘事务在提交 `Active` 前中断（`tx_pid` 已退出/崩溃）；**直接按 WAL `entries` 三态逐键幂等回滚并删除租约**（与网关守护进程是否活着无关，未提交事务不得残留）；
           - **`lease.state == Active`（已提交生效接管，所有权归属独立网关宿主）**：**MUST 先调用 `probe_lease_gateway(lease)` 分三态处置，严禁以桌面 `tx_pid` 退出或单次健康探活超时误回滚接管**：
             - **`GatewayAlive`**：`owner_home == self.arbiter_home` 时**严禁回滚！** 新启动的 `arbiter-app` 直接 Attach 复用该存活网关与既有 `Active` 租约，外部接管配置继续保持生效；
             - **`GatewayUnverifiedTransient`**（如单次 `500ms` `/_arbiter/health` 超时但进程/启动时间/实例记录一致）：**严禁回滚外部配置、严禁删除 `Active` 租约！** 保持外部接管原样并按退避策略（`500ms -> 1000ms -> 2000ms`，最多 3 次重探）异步复查 `probe_lease_gateway`——若重试恢复匹配 `instance_id` 则转为 `GatewayAlive` 无缝 Attach 复用同一实例；若重试期间确证进程退出或身份失效则转为 `GatewayConfirmedDead` 执行三态自动回滚；若 3 次重探后进程仍存活但持续无响应（疑似卡死），仍**不静默自动回滚**，向通知铃铛与设置页推送告警「网关守护进程无响应，外部接管已保留」，由用户显式选择「重试连接」或「停止网关并还原外部配置」；
             - **`GatewayConfirmedDead`**：**仅在确证 `GatewayConfirmedDead` 且 `owner_home == self.arbiter_home` 时**，才按 WAL `entries` 的 `true_original_before_state` 执行三态逐键自动精确还原并清理失效租约，向通知铃铛推送自愈告警，防止外部 CLI 指向死端口断网；
         - **正常退出分支绑定 `state.rs:4700-4755`**：保活/常驻退出仅退出桌面进程，**保留独立网关守护进程、`Active` 租约及外部接管配置**；终止退出（`KillAll` 与 `L4740` 无忙碌默认退出且未开常驻）先持 `.lock` 按三态逐键还原外部配置并删除租约，再优雅停机独立网关守护进程。
    - **单风味三态逐键比较还原算法**（还原或崩溃自愈时对每条 `entries` 逐键比较 `(true_original_before_state, written_value, current_state)`）：
      1. `current_state == Present(written_value)`（该键未被用户改写，哪怕用户改了同文件其他无关键）：按 `true_original_before_state` 精确还原（原为 `Present(orig)` 则恢复原自定义端点 `orig`，原为 `Absent` 则仅删该键），同文件内用户其他改动、注释与缩进 100% 原样保留；
      2. `current_state != Present(written_value)`（用户在接管期间主动改写或删除了同一端点键）：**原样保留用户当前手改值绝不覆盖或误删**，向通知铃铛推送「已保留用户手改端点键」；
      3. 目标文件不可解析时原样保留并向通知铃铛上报冲突告警。
  - **凭据安全**：所有 API Key/Header/Token 严禁写入明文日志或 CLI 命令行参数，`atomic_write_bytes` 建文件即 `0o600`（目录 `0o700`），macOS 支持桥接系统钥匙串。

---

### 4.6 Wave 5：E2EE 跨设备同步与备份（`crates/arbiter-sync`）

- **同步范围对照表**：

| 纳入 E2EE 同步（白名单） | 严格排除（本机私有黑名单） |
| :--- | :--- |
| 资源库五件套（`instructions/`、`rules/`、`skills/`、`mcp.json`、`rtk.json`、`memories/` 含 tombstone） | 工作区/项目本机绝对路径（`projects.json` `root_path`/`cwd`、`worktree-bases.json`） |
| `terminal.json`（字体/主题/配色/Triggers/手感偏好）与 `app-prefs.json` | 单机二进制与工具覆写路径（`java_lsp.json` 路径、`openspec-cli.json` 本机命令） |
| 供应商池非机密定义 + E2EE 加密后的 `credentials.json` + 路由组 | 派生与环境缓存（`cache/*`、`cli-env-cache.json`、`model-cache.json`、`tools/models/` ONNX 模型与向量索引） |
| 自定义 Provider `providers/*.toml` 与 `stage_agent_routes.json` | 运行时临时态（`run/*`、`prompts/*`、`gateway/ledger/*.jsonl`、终端历史、日志） |

- **E2EE 信封格式**：使用 `Argon2id`（`m_cost=65536 KiB, t_cost=3, p_cost=1`）+ 随机 16B `salt` 从用户主密码派生 256-bit 主密钥（可选存入系统钥匙串免每次输入），每个条目独立随机 12B `nonce` 经 `AES-256-GCM` 加密，附 `item_sha256`（明文哈希用于增量去重与三路比较，但不泄露条目内容）：
  ```json
  {
    "version": 1,
    "kdf": "argon2id",
    "salt_b64": "...",
    "params": { "m_cost": 65536, "t_cost": 3, "p_cost": 1 },
    "cipher": "aes-256-gcm",
    "nonce_b64": "...",
    "ciphertext_b64": "...",
    "item_sha256": "...",
    "updated_at_unix": 1765380000
  }
  ```
- **多后端接口、双模式并发协议与基线推进不变式**：
  - 远端存储分为不可变内容寻址密文块 `blobs/<sha256>.enc` 与清单索引；定义统一 trait `SyncBackend`（实现 `GitRepoBackend`、`WebDavBackend`、`S3Backend`、`LocalArchiveBackend`），并明确两种互不混用的并发提交模式：
  - **模式 A：强 CAS 单清单模式（`StrongCasSingleManifest`，默认，操作单一 `manifest.json`）**：
    1. `GitRepoBackend`：先 `git fetch` 合并再执行 fast-forward `git push`（严禁 `--force`），遇 non-ff 重拉合并（最多 3 轮）；
    2. `WebDavBackend`：**强制要求服务端对 `manifest.json` 返回强 ETag（非 `W/` 弱标签）并真正执行 `If-Match`（RFC 9110 §8.8.2.2）**；推送携带 `If-Match: "<strong_etag>"`（首次新建 `If-None-Match: *`），遇 `412 Precondition Failed` 触发重拉合并（最多 3 轮）；**严禁退化降级为秒级精度的 `If-Unmodified-Since`**（同秒并发共享 `Last-Modified` 会被后写静默覆盖）；首次建连探测若服务端缺少强 ETag 或不拦截过期 `If-Match`，立即返回 `WeakPreconditionUnsupported` 阻断单清单推送，提示用户更换服务端或显式切换为「模式 B：设备分片模式」；
    3. `S3Backend`：推送 `manifest.json` 携带 `If-Match: "<etag>"` / `If-None-Match: *`，遇 `412` 触发重拉合并；若探测到目标 S3 兼容存储不支持条件写，严禁伪装为单清单 CAS 推送，必须显式切换为「模式 B：设备分片模式」并记录其同步模式标识；
    4. **模式 A 基线推进不变式**：本地 `sync/state.json` 的 `base_sha256` 与 `last_synced_rev` **仅在强 CAS 条件提交获得远端 2xx 确认后才允许推进**；
  - **模式 B：无条件写多设备分片模式（`ShardedDeviceManifest`，条目级因果向量 + 未决候选保留）**：
    1. **写侧分离与清单 `device_seq`**：设备 `D` 仅写入自身专属清单 `manifests/<device_id>.json`（单写者无跨机覆盖），其中清单级仅存 `{ device_id, device_seq: u64, tombstone_gc_before, items }`（**`device_seq` 仅用于回读确认与单机分片排序，严禁替代条目级因果支配判定**），加密内容先写入不可变 `blobs/<sha256>.enc`；
    2. **条目级因果版本向量（Per-Item `item_vv`）与未决候选保留（`unresolved_siblings`）**：
       - 每个同步条目携带 `{ item_key, sha256, updated_at_unix, deleted_at_unix, item_vv: BTreeMap<DeviceId, u64>, unresolved_siblings: Vec<ItemVersionSnapshot> }`；
       - 本地仅在用户直接编辑某条目 `k` 时递增该条目的 `k.item_vv[self_device] += 1`；**带未决冲突推送无关更新语义**：当设备 A 与 B 并发修改 `R1` 产生冲突后，A 在未裁决 `R1` 前仅修改无关规则 `R2` 并推送新分片时，**仅递增 `R2.item_vv[A]`**，对 `R1` **严禁修改 `R1.item_vv` 去吸收 B 的向量分量**，同时原封不动保留 `R1` 自身候选及其已知兄弟候选列表 `unresolved_siblings`；
    3. **多分片聚合与第三台设备首次拉取判定**：
       - 任意设备（包括首次同步的第三台设备 C）拉取时收集全部 `manifests/*.json` 中同一 `item_key` 的活跃候选（含分片条目本体与其携带的 `unresolved_siblings`），按 `item_vv` 偏序淘汰被严格支配（`vv1 <= vv2 && vv1 != vv2`）的旧祖先，取**互不支配极大元集合（Maximal Elements）**：
         - 仅 1 个极大元（且 Memory 按 `(updated_at_unix, deleted_at)` 增量合并）：直接无损快进采用（如无关更新 `R2`）；
         - 存在 `>= 2` 个互不支配极大元且 `sha256` 不同（例如尚未裁决的 `R1` 在 A/B 间仍互斥并发，哪怕 A 后续又推了包含 `R2` 的新分片）：完整保留全部候选（至少 A/B 两份候选）生成 `SyncConflictEntry` 备份至 `sync/conflicts/` 走 Diff 三选一，**绝不因 A 的清单序号推进而误把未裁决 `R1` 当作已吸收 B 的版本**；
    4. **显式裁决支配与基线推进不变式**：仅当用户在 UI 显式裁决冲突条目 `R1`（选本地 / 选远端 / 手动合并）后，才生成支配向量 `resolved_vv = componentwise_max(all_sibling_vvs)` 并置 `resolved_vv[self_device] += 1`、清空 `unresolved_siblings`；推送前先上传缺失 `blobs/*.enc`，写入本设备 `manifests/<self_device_id>.json`（`device_seq + 1`）并**强制回读验证本设备分片 `device_seq` 一致**，仅回读确认成功后推进本地 `observed_device_seqs` 与已无冲突条目的 `base_sha256`。
  - `LocalArchiveBackend`：导出带校验清单的加密压缩包，导入端逐条目走同一套三路/Tombstone 合并与冲突保护；
  - **Memory 增量合并与长期离线防复活水位线**：
    - Memory 按条目 `uuid` 比较 `(updated_at_unix, deleted_at)` 增量合并（保留较高时间戳状态与 tombstone，永不整包覆盖）；
    - Tidy 清理过期记忆正文后维护 `_tombstones.json` 并同步推进清单中的 `tombstone_gc_before` 水位线（分片模式下取各活跃分片聚合确认水位）；长期离线设备重连时若 `local.last_synced_at < remote.tombstone_gc_before`，对本地 `created_at <= tombstone_gc_before` 且远端缺失的条目**严禁静默重传复活**，统一转入「疑似远端已删除」待确认冲突列表由用户显式裁决保留或删除。
  - **普通配置冲突保护**：按 `(base_sha256, local_sha256, remote_sha256)` 三路对比，仅双端并发修改同一条目时将本地备份至 `~/.arbiter/sync/conflicts/<ts>/` 并生成待解决 Diff 项供用户在「设置 → 同步与备份」选择「保留本地 / 采用远端 / 保留副本」。

---

## 5. 边界条件与风险降级

1. **端口占用与双风味并行隔离**：`Standard`（`13425`）与 `Test`（`13426`）默认端口各自独立互不冲突；若当前端口被本机其他进程占用，记录错误状态、通过通知铃铛告警并在设置页提供「自动探测空闲端口」；内部终端在未启用网关或网关未就绪时回退直连上游（且支持修复/重连后新会话直连网关），不阻断 PTY 拉起。
2. **原生 `/btw` 零残留、13 款能力矩阵核验与专属确认防护**：将 `proposal.md` 承诺的 13 款原生 `/btw` Agent 纳入 Wave 1 `builtin_side_chat_profiles` 能力矩阵核验与达标启用（基线 `claude >= 2.1.72` 直接启用，其余 12 款在 Wave 1 逐款核验达标启用）；仅已开启 `SingleFrameBracketedCr`、版本达标、具备非空 `side_chat_confirm_patterns`、净荷 `<= 4096B`（防 Host 64KiB 分片）、`BRACKETED_PASTE`、非 `ALT_SCREEN`、`AgentState::Idle` 且无草稿冷却才允许经写前 180ms 静止防抖后单帧写出；写出后仅当无报错且匹配专属消费信号才确认成功，禁止 `terminal.rs:1018` 裸 `Busy` 或普通回显充当回执；未达标/低版本（如 `codex 0.114.0`）一律 fail-closed `DrawerOnly` 零写入兜底；抽屉回流同受门禁且严禁绕过审批守卫。
3. **ONNX 语义检索离线/缺失降级**：`paraphrase-multilingual-MiniLM-L12-v2` 未下载、校验失败或推理异常时，自动 100% 无感降级为 BM25 关键词检索，`memory_search` 返回 `mode: "bm25"`，绝不阻断 MCP 调用或崩溃。
4. **Luau 中间件与 `run_code` 超时隔离**：`mlua` 沙箱禁用 IO/OS/网络标准库，通过指令计数 Hook（50ms 中间件 / 15s `run_code`）强制中断死循环，异常捕获后按「记录错误事件 + 跳过中间件/返回结构化工具错误」降级。
5. **全局接管防断网恢复、默认退出闭环、跨风味严格互斥与网关三态探活**：未开启常驻后台时 `KillAll` 与 `state.rs:4740` 无忙碌默认退出均须按租约三态逐键还原并停机；跨风味共享外部文件经 `.lock` 严格互斥拒绝；单风味严格区分 `Applying` 未完成事务（`tx_pid`）与 `Active` 服务网关宿主，经 `probe_lease_gateway` 判定三态——`GatewayAlive` 直接 Attach 复用，`GatewayUnverifiedTransient`（如单次 500ms 健康探活超时）严禁误回滚，保留接管与租约并退避重探/告警提示人工处理，仅 `Applying` 中断或 `GatewayConfirmedDead`（宿主已退出或身份失效）才按三态 WAL 自动还原并保留用户他键手改。
6. **E2EE 解密失败、强条件阻断与分片条目因果收敛**：主密码错误导致 `AES-256-GCM` 标签校验失败时立即中止合并；WebDAV 不支持强 ETag + `If-Match` 时绝不退化 `If-Unmodified-Since` 而是显式阻断或引导切分片模式；分片模式以条目级 `item_vv` + `unresolved_siblings` 保留未决冲突（无关更新不污染未决冲突条目因果关系），回读确认后推进已解决基线。
7. **跨风味与向下兼容回滚**：全量新增配置（`terminal.json`、`providers/*.toml`、`app-prefs.json`）均带 `#[serde(default)]` 且 `DATA_SCHEMA_VERSION` 保持 `1`，确保 `Arbiter`（`~/.arbiter/`）与 `Arbiter Test`（`~/.arbiter-test/`）双开零碰撞，按波次独立功能开关可逐项回滚关闭。
8. **v2 增量配置兼容与保守智能复制兜底**：移除 `AppPrefsConfig.system_notifications` 活跃字段，因 `AppPrefsConfig` 无 `deny_unknown_fields`（已核验），旧配置文件中的 `system_notifications` 字段仅反序列化兼容并默认忽略而不触发默认配置重置；终端跨行智能合并复制严格坚持保守判定（宁可保留换行也不误拼代码块/列表/表格/提示符），并提供右键菜单「原样复制（保留换行）」、快捷键 `⌘⇧C`（非 macOS `Ctrl+Alt+C`）及「设置 → 终端与快捷键」总开关三重兜底。

---

## 6. 待确认问题

以下 1 项不阻塞编码的默认设计建议请在方案评审阶段确认：
1. **本地 ONNX Embedding 模型默认下载源**：默认指向 HuggingFace 官方仓库并支持在「资源库 → 记忆设置」配置国内镜像源 URL（未下载前自动使用 BM25 检索，不阻塞安装与使用）。
