# Paseo 极简布局、统一设置中心、Orca 交互、选区旁聊、PTY 原生级强化与类 Magpie 资源库/网关/同步一体化技术方案

## 1. 背景与约束

### 1.1 既有架构与规范一致性声明
本方案严格对齐仓库 [architecture.md](file:///Users/zhao.zhao/project/self-dev/.worktrees/paseo-ui-settings-library-gateway-sync/arbiter/docs/architecture.md) 与根仓 `openspec/config.yaml`（`schema: spec-driven`），并遵循以下工程边界与既有红线：
1. **核心技术栈与隔离基座保持不变**：保持纯 Rust + `gpui-kit`（0.11.0）单进程桌面架构、`alacritty_terminal 0.26.0` + `portable-pty 0.9.0` + `arbiter-pty-host` 持久化 PTY 宿主架构；全仓继续统一以 `arbiter_workspace::arbiter_home()` 作为唯一数据目录真相源（支持 `ARBITER_HOME` 覆写与 `AppFlavor::Standard`/`Test` 物理隔离）；保持 `DATA_SCHEMA_VERSION = 1` 防降级护栏与 `#[serde(default)]` 加法扩充；所有新增持久化写盘统一使用 `arbiter_workspace::atomic_write_bytes`，并修复 Unix 下 `unix_mode_0600` 实现为自临时文件创建即 `0o600`（`OpenOptions::new().write(true).create_new(true).mode(0o600)`），敏感子目录设 `0o700` 消除创建后 `chmod` 竞态窗口。
2. **零 SQLite、零本地 ONNX 推理引擎（A1）与无外部 JS 运行时原则**：记忆引擎（Wave 3）与网关账本（Wave 4）主存储均采用纯文件（Markdown+Frontmatter / JSON / JSONL），不引入 SQLite 原生依赖，且按 **A1** 彻底移除 `tract-onnx` 与 `tokenizers` 本地 ONNX 推理依赖；按 **B1** 将完整 HTTP/SSE 网关、MCP Router 与 Luau 中间件服务端收口于 `arbiter-ctl` 单二进制静态链接运行，复用既有 `mlua`（0.12.3 `luau` feature）沙箱，不强绑外部 Bun/Node 运行时。
3. **既有 OpenSpec 规范红线严守**：
   - `workspace-session-ui-simplification`：侧边栏精简后**必须保留**活跃会话行非悬停态常驻弱化等宽 `@agent_name`、Tooltip 首行 `标题 (@agent_name · Provider · 模型)`、以及 `created_at_unix` 持久化创建时间倒序排列；
   - `agent-collab-transparency-and-naming`：严格保留 3 能力槽位（`planning`/`critic`/`implement`）双层路由、`build_launch_command_with_model` 参数安全注入（含 v4/v9/v10 `auto_approve_args` 去重与 Codex `resume` 前置顺序，全新安装 `codex` 默认切为 `["-a", "never", "-s", "danger-full-access"]`，存量缺少可信来源或用户明确授权的配置［含旧版 UI 同值同表保存、缺 `auto_approve_args` 键、关闭态与自定义］一律保留旧有效权限且在加载后最终写盘入口逐字节保留磁盘文件，存量用户经设置页/`codex.toml` 显式授权切换）与去重、Stop-Hook 状态机及 1s `stop_idle_grace`；v4/v9 收敛为 **15 款核心保留内置 Agent**（彻底清理 11 款退役内置 Agent 且明确不接入 DSH），统一修正全部 15 款顶层 `approval_patterns`、`{{arbiter_ctl}}` Hook 模板展开与多 Agent `Idle`/`Busy`/`WaitingApproval` 全链路感知（含带前缀徽标提示符识别与终端标题归一化）及投递防误触发队列；v7 增量补齐 Claude `SessionStart` 静音就绪 Hook（与 `Stop` 分离不触发完成通知）与存量迁移、未信任目录弹窗特征（`Quick safety check`/`trust this folder`）、PTY 可见输出跳过纯 ANSI 控制序列、独立于欢迎页动画的空闲提示符连续稳定计时（`Starting` 约 1.5s / 非 Turn 约 5s）及冷启动超时保护就绪自愈；
   - `board-stage-workflow-and-delivery`：保持看板 `需求 | 方案 | 开发 | BUG | 交付` 5 主 Tab 双栏架构、单入口去重与极简文案原则；v5 对看板全流程进行交互重构（弹窗单模式单蓝色主按钮 `⌘+Enter` 与智能预选、5 阶段列表头状态驱动单一主按钮 + 显性目标终端胶囊、详情顶栏 `1主 + 1次 + ···` 与自然动词统一、子页操作去重降噪、交付页刷新收口及按 `<slot>:<sub_stage>` 细分阶段复用），v6 补齐 `FlowRuntimeOverlay.pending_amend_explore` 持久化闭环、状态条去重及需求/方案冗余漂移横幅清理与开发页单横幅互斥，零破坏保留双栏核心拓扑；
   - `openspec-doc-standards-and-apply-loop`：新增/演进 `proposal.md` 生成与修订必须遵循「终态整体融合（Single Cohesive PRD）」规范，禁止将增量补丁直接堆砌到章节末尾；
   - `usage`：保持套餐余量**按需点击查询、绝不设后台轮询**红线。
4. **显式规范演进（MODIFIED）与不可丢失条款声明**：
   - `lsp-service-management`：顶栏移除常驻 `LSP` 独立按钮及折叠态孤立齿轮，将 LSP 管理收敛至主画布「设置中心 → LSP 语言服务」；支持将 `LSP` 固定于侧栏底部 1+4 横向图标栏与 `42px` 折叠 Mini Icon Rail，取消固定时 LSP Error 红点自动回退挂至最左固定「设置 (⚙)」图标；保留代码视图工具栏 LSP 徽章、macOS 菜单栏「LSP 语言服务管理...」直达、`LspTaskKey` 并发通道隔离，以及 `execute_lsp_plan_task(Java)` 清空 `selected_java_home` 前双守卫、`install_jdk21` 不写脏 `lsp_version_status.json` 且校验 `started_java_epoch`、`select_*_override` 入口守卫与 `java_lsp_check_seq` 代际刷新，零退化保留全 8 语言管理能力。
   - `terminal-interaction-and-emulation`：在完整保留既有 9 项契约（30,000 行缓冲、`EvictionTrackingHandler`、选区/搜索/Esc 分层、`⌘+点击` 链接、字号与非 macOS 快捷键放行、OSC 52 仅限 `ClipboardType::Clipboard` 且 `<= 1MB` 仅由活跃可见终端在 UI 主线程消费并切区排空等）的基础上，补齐原生级 PTY 协议与渲染强化要求。

### 1.2 Cargo Workspace 架构演进（8 → 11 Crate，单向无环 DAG，A1 + B1 瘦身）
在 `Cargo.toml` 新增 3 个职责正交的内部 Crate（`default-members` 保持 `arbiter-app`、`arbiter-ctl`、`arbiter-pty-host`），统一清理重复 YAML/TOML/HTTP 依赖并核验 `[profile.release] strip = "symbols"` 生效，依赖方向严格无环：
- `arbiter-workspace`（基础层）：`arbiter_home()`、`atomic_write_bytes`、`DATA_SCHEMA_VERSION`、工作区与项目模型。
- `arbiter-library`（Wave 3 新增，**A1 瘦身**）：依赖 `arbiter-workspace`、`toml_edit`、`jsonc-parser`、`serde`/`serde_json`/`serde-saphyr`/`sha2`/`regex`；**彻底移除 `tract-onnx`、`tokenizers`、冗余 `yaml-rust2` 与仅用于模型下载的 `reqwest`（仅在 `mcp` 模块定义纯数据探测结果模型 `McpProbeResult`/`McpDiscoveredTool`，保持彻底零 HTTP 依赖）**；承载资源库资产模型（UI/同步仅保留「指令」并保留 `rules/` 物理文件兼容）、本机已有 Agent 配置扫描导入、保格式外科同步引擎、纯文件记忆引擎、零 ONNX 纯词法/BM25 检索与表单化 Distill/Tidy（不依赖 `arbiter-plugin` 或 `arbiter-app`）。
- `arbiter-gateway`（Wave 4 新增，**B1 Feature 拆分**）：按默认轻量客户端特性（`default = []`）与可选服务端特性（`server`）隔离——默认仅暴露配置/鉴权类型、`RuntimeMetadata`/`Health`/`PROTOCOL_VERSION`/`default_port`、租约/账本/透视事件结构与复用全局单例的轻量 loopback HTTP 控制客户端（共用工作区 `reqwest` blocking、`json`、`rustls-tls-native-roots`，不含 `stream`）；完整 HTTP/SSE 代理、MCP Router、MCP 真实连接探测（`mcp::probe_mcp_server`）、Luau 中间件及服务端独占可选依赖与特性（`hyper/server`、`hyper-rustls`、`hyper-util`、`http-body-util`、`httpdate`、`futures-lite`、`futures-util`、`tokio`、`mlua/async`、`rustls`、`reqwest/stream`）全部收敛于 `feature = "server"`（不依赖 `arbiter-plugin`）。注：`arbiter-app`/`arbiter-sync` 共用 `reqwest` blocking 传递引入的客户端侧 `hyper/client`/`tokio`/`rustls` 子集与 `arbiter-plugin` 同步 `mlua` 宿主不属于网关服务端独占重依赖。
- `arbiter-sync`（Wave 5 新增）：依赖 `arbiter-workspace`、`arbiter-library`、`argon2`、`aes-gcm`、`reqwest`（统一 `rustls-tls-native-roots`，清理重复 `yaml-rust2` 改用 `serde-saphyr`）；承载白名单/黑名单过滤、E2EE 信封、Git/WebDAV/S3/本地包 4 后端与增量合并/冲突解决。
- `arbiter-plugin`：引入 `arbiter-library` 依赖、`arbiter-gateway` 轻量控制客户端（`default-features = false`）并复用工作区既有 `toml_edit`（`0.22`，零新增三方依赖）用于含注释/未知键 Provider 配置的保格式强制故障修复外科修补，负责将资源库 Digest 与网关环境变量注入 `build_launch_command_with_model`、维护 15 款核心保留内置 Agent 档案（彻底清理 11 款退役内置 Agent 及存量未改动默认配置、校准全量跨平台官网装卸脚本与存量静默迁移、移除内置与遗留 `grok` `--add-dir` 配置、收敛 11 款原生 `/btw` 预置与全 15 款顶层 `approval_patterns`，以及移除退役 Gemini 本地用量/会话扫描）。
- `arbiter-ctl`：引入 `arbiter-library` 与 **`arbiter-gateway`（`features = ["server"]`，B1 全仓唯一网关服务端宿主）**，承载 `gateway serve` 守护进程、`memory-mcp` 与 `library ...` 子命令（含 `library mcp probe` 真实探测执行器）。
- `arbiter-app`：汇总依赖核心 Crate（对 `arbiter-gateway` 仅以 `default-features = false` 依赖轻量控制客户端，**彻底剥离 `arbiter-gateway/server` feature（含 `hyper/server`、`mlua/async`）、`tract-onnx`、`tokenizers` 与 `yaml-rust2`**），提供 Paseo 极简主壳、1+4 底部图标栏与 `42px` Mini Rail、9 项内嵌设置中心、6 页签资源库、Orca 协同与旁聊抽屉。

---

## 2. 目标与非目标

### 2.1 分波次技术目标
| 波次 | 核心技术目标 | 关键落地模块 |
| :--- | :--- | :--- |
| **Wave 1** | Paseo 极简顶栏（移除折叠态孤立齿轮）；侧栏展开态 `1+4` 单行等宽纯图标底栏（最左固定设置 + 右侧最多 4 项自选，LSP 未固定时红点回退挂回设置）与折叠态 `42px` Mini Icon Rail；全量 9 项内嵌「设置中心」（`通用与外观`、`终端与快捷键`、`资源库`、`用量`、`会话管理`、`Agent 与协同`、`LSP 语言服务`、`同步与备份`、`关于与更新`；「供应商与网关」迁入资源库第 6 页签）；`⌘,` 直达 `General` 与菜单栏直达项、退出全局画布主动释放大缓存；**内置 Provider 收敛为 15 款核心保留 Agent 并全仓清理 11 款退役 Agent（不接 DSH），补齐 15/15 官方单色品牌 SVG 图标、跨平台官网安装/升级/卸载脚本透明解析与存量静默迁移（CLI 弹窗维持 3 输入框）**，移除 `grok` `--add-dir` 参数与老配置迁移清理，**新增 `auto_approve` 免审批启动（默认开启）与 `auto_approve_args` 去重注入（含 `hermes` `--yolo`）**；「用量」清除原始 JSON 与「尚未接入 RTK 采集」死占位并移除已退役 Gemini 本地账本扫描，保留 OpenCode 账本与结构化 RTK KPI 卡片；Orca 三项交互与旁聊（11 款原生 `/btw`）、**通知摘录去噪与友好完成文案、铃铛抽屉一键清空与卡片单条删除**；交付归档面板简化 | `arbiter-app` (`main.rs`, `workspace_rail.rs`, `settings_view.rs`, `sessions_view.rs`, `usage_view.rs`, `orca_overlays.rs`, `side_chat_drawer.rs`, `diff_view.rs`, `board/deliver_drawer.rs`, `modals.rs`, `lsp_ui.rs`, `self_check.rs`, `ui_tokens.rs`), `arbiter-plugin` (`provider.rs`, `sessions.rs`, `usage.rs`, `models.rs`), `arbiter-workspace` (`env_probe.rs`) |
| **Wave 2** | 对标 Ghostty/iTerm2 补齐 PTY 协议与渲染：鼠标全透传、Kitty Keyboard、DEC 1004、OSC 8/7/9;4/133、零配置 Shell Integration、DEC 2026 与合帧节流、`PtySize` 像素尺寸、BEL/OSC 9/99/777 通知、零宽字符、**行级 `ShapedLine` LRU 缓存上限收紧（`256~512` 行）并在终端隐藏/切工作区时主动清理**、连续 ASCII 合并整形 + **相邻同样式非 ASCII/CJK 字符整段合并整形按实际 `col * cell_w` 锚定定位（既防 CJK 步进错位又防逐字整形内存膨胀）**、WCAG Minimum Contrast、可配置字体/配色主题、下划线全样式与反色光标、Option as Meta/列选区/选中即复制/**v4 升级跨行选区智能合并复制（同列表项内软折行合并、词宽排版软折行语义、标点放宽与 `|`/`@`/`<` 收窄、中英词边界单空格、宽字符边界对齐与原样复制）**/**v9 终端剪贴板图片粘贴全面回归原生终端协议（彻底移除私自写盘注入路径；`hermes`/`opencode`/`qwen`/`shell` 开 `?2004h` 发空 Bracketed Paste `\x1b[200~\x1b[201~`，其余 12 款及自定义非 Shell 发 `0x16`/`\x1bv`；macOS 空读探测兜底；Finder 复制图片文件在 `hermes`/`kimi`/`grok`/`agy` 直读芯片、`on_drop` 维持路径；Hermes Kitty 下 `Ctrl+V` 直发 `0x16`）**/多行粘贴防护、Smart Selection、滚动防打断与 `scroll_on_keystroke`、右键投递/导出/`RIS`、关闭确认、非活跃窗格变暗、多窗格广播红框与 Triggers | `arbiter-pty-host` (`protocol.rs`, `main.rs`, `client.rs`), `arbiter-swarm` (`terminal.rs`), `arbiter-app` (`terminal_view.rs`, `swarm_view.rs`, `ui_tokens.rs`) |
| **Wave 3** | 内建 `arbiter-library` **6 页签**深度对标 Magpie（`指令` / `Skills` / `MCP` / `记忆` / `RTK` / `供应商与网关`）：界面与同步仅保留「指令」暂移除「规则」（保留物理 `rules/` 与 CLI 兼容），指令页采用受管内置 Agent 多选芯片；全面消灭裸 JSON/复合手敲输入框；新增本机已有 Agent 配置（`~/.claude/`、`~/.codex/`、`~/.gemini/config/`、`~/.grok/`、`~/.config/opencode/`、`~/.hermes/`）一键扫描导入与登录 Shell `PATH` 统一已安装 Agent 探测（彻底移除已清理的 `gemini` CLI、补入 `hermes` 含 `HERMES_HOME`，校正 `agy` Antigravity CLI 路径至 `~/.gemini/config/`）；MCP 支持真实连接探测与逐 Tool `alwaysLoad` 图形复选框 + Router/Code Mode；**A1 移除 `tract-onnx`/`tokenizers`**，纯文件 Memory 改为零 ONNX 纯词法/BM25 检索 + 筛选芯片 + 中文下拉 + 全表单蒸馏；RTK 解析 `rtk gain --format json` 真实指标渲染 4 KPI 卡；取消未开资源库 10s 后台全盘扫描改按需刷新；保留外科同步引擎与 `arbiter-ctl library ...` | `crates/arbiter-library`, `crates/arbiter-ctl`, `crates/arbiter-plugin`, `arbiter-app` (`library_view.rs`) |
| **Wave 4** | 内建 `arbiter-gateway` 本地 HTTP/SSE 网关（`127.0.0.1:13425`），**B1 由 `arbiter-ctl` 单二进制宿主运行服务端、`arbiter` GUI 仅留轻量控制客户端并复用全局单例 HTTP Client**；取消未启动/未开页签的 2s 空转轮询与每次探活重建 `sysinfo::System`；迁入资源库第 6 页签全图形化表单（预设模板、5 策略可视化路由组、意图路由、Live Inspector、Luau 中间件选择器、常见 Agent 一键预设接管开关、双模式生命周期与 `0o600` 凭据安全） | `crates/arbiter-gateway`, `crates/arbiter-ctl`, `crates/arbiter-app` (`library_view.rs`, `gateway_settings.rs`, `gateway_inspector_view.rs`, `usage_view.rs`, `side_chat_drawer.rs`), `arbiter-plugin` |
| **Wave 5** | 内建 `arbiter-sync` 跨设备 E2EE 同步（Argon2id + AES-256-GCM）：白名单同步（含侧栏快捷入口偏好 `rail_pinned_entries`、`providers/*.toml` 含 `auto_approve` 配置与指令/Skills/MCP/Memory/RTK）及本机私有路径/本地派生缓存隔离；Git 私有仓 / WebDAV / S3 / 本地加密包 4 后端；Memory UUID + `updated_at` + tombstone 双向增量合并；配置条目级冲突备份与 Diff 解决器；拉取后联动资源库 Apply | `crates/arbiter-sync`, `crates/arbiter-app` (`settings_view.rs`) |
| **跨波次专项 (v3)** | 安装包包体积与运行时内存全链路瘦身（A1 移除 `tract-onnx`/`tokenizers` + B1 网关单二进制承载 + YAML/TOML/HTTP 去重 + Release `strip` + 5 处运行时内存/缓存/空转治理） | `Cargo.toml`, `arbiter-library`, `arbiter-gateway`, `arbiter-ctl`, `arbiter-app`, `arbiter-plugin`, `arbiter-sync` |
| **增量协同专项 (v4/v5/v6/v7/v8/v9)** | 多 Agent 权限态全链路感知（全 15 款保留 Provider 顶层 `approval_patterns` 覆盖、`{{arbiter_ctl}}` 展开与 Claude Hook 迁移、尾屏非空行窗口/单键退出/`Busy` 超时静默归 Idle、带前缀徽标提示符如 Hermes `⚕️ ❯` 识别与标题归一化）与安全排队投递（`WaitingApproval` 排队、Bracketed Paste 检测、分片长度延时、Kitty Enter 编码、出队解耦与失败回插队头）；OpenSpec 终态整体融合 PRD 规范；看板全流程交互重构与 `<slot>:<sub_stage>` 细分阶段复用；v6 补齐单通道反馈与关于更新告警消退、待拍板探索上下文持久化闭环与横幅互斥清理、登录 Shell Agent 探测与 Antigravity CLI 路径校正；v7 补齐多 Agent 冷启动静音就绪（Claude `SessionStart` Hook 与存量合并迁移、信任目录弹窗特征补齐）、PTY 可见输出跳过纯 ANSI 控制序列与空闲提示符连续稳定计时（免疫欢迎页局部扫光动画）及冷启动超时保护就绪自愈；v8 统一非 Stop-Hook 约 3 秒归空闲与外部独立代码审查闭环；v9 精简 15 款内置 Agent 补齐官方 SVG 与跨平台装卸脚本及静默迁移、优化通知摘录与铃铛清理、全终端剪贴板图片粘贴回归原生协议 | `arbiter-plugin` (`provider.rs`, `openspec.rs`, `usage.rs`, `sessions.rs`, `models.rs`), `arbiter-swarm` (`protocol.rs`, `terminal.rs`, `triggers.rs`, `hub.rs`, `flow.rs`), `arbiter-ctl` (`main.rs`), `arbiter-library` (`scope.rs`, `agents.rs`, `mcp/local_scan.rs`), `arbiter-workspace` (`env_probe.rs`), `arbiter-app` (`modals.rs`, `settings_view.rs`, `side_chat_drawer.rs`, `terminal_view.rs`, `library_view.rs`, `orca_overlays.rs`, `ui_tokens.rs`, `board/*.rs`) |

### 2.2 非目标边界（Non-Goals）
1. 不做针对 Magpie 或其他第三方工具私有数据库的历史迁移或卸载清理（资源库仅支持按标准文件格式扫描导入本机已有 Agent 目录下的指令、Skills 与 MCP 配置）。
2. 记忆主存储与网关账本不引入 SQLite（统一采用纯文件 Markdown/JSON/JSONL），且**不内嵌本地 ONNX 推理引擎或本地向量模型权重文件**（记忆统一采用纯词法/BM25 检索，后续如需语义检索仅作为可选外部 Embedding API 扩展）。
3. 网关中间件与 Code Mode 不强绑外部 Bun/Node 运行时，复用 `mlua` Luau 沙箱（由 `arbiter-ctl` 网关服务端单份承载）。
4. 不做 Paseo 移动端 App、Web 远端控制或内置浏览器预览面板。
5. PTY 强化**明确不做**：Sixel / Kitty Graphics / iTerm2 内嵌图片渲染、C++/Zig `libghostty` FFI 替换、Warp 式劫持 readline 的底部富文本输入框、背景毛玻璃/自定义 Shader、`tmux -CC` 控制模式。
6. 不重写 RTK 底层命令压缩解析器（直接探测、挂载并消费本机 `rtk`）。
7. Wave 4 首版不强求一次性逆向对接全部订阅号 OAuth（先全量保障 API Key 与本地模型，OAuth 预留插件化适配器分批接入）。
8. 不改变看板 `需求 | 方案 | 开发 | BUG | 交付` 5 主 Tab 双栏架构与既有 `arbiter-pty-host` 托管模型（仅对交付抽屉归档卡片的成功态日志与过时提示做轻量展示简化）。
9. 不做无法点击跳转回 Arbiter 会话的 `osascript` 系统级桌面通知。
10. 不接入 DeepSeek Harness（DSH / `@deepseek-ai/dsh`），亦不捆绑第三方社区终端封装插件。

---

## 3. 核心流程与架构图

### 3.1 总体 Crate 依赖与界面/核心引擎架构图

```mermaid
flowchart TD
    APP["arbiter-app (主窗口 · 极简顶栏 · 1+4底栏 · 42px Mini Rail · 15款官方单色SVG)<br/>GlobalCanvasView: 资源库(6页签) | 用量 | 会话 | 设置中心(9分组) | 单通道反馈<br/>看板v5/v6/v8: 单主CTA+目标胶囊 | 探索闭环 | 横幅互斥 | 外部独立审查 | 通知去噪清空单删<br/>PTY渲染: 收紧512行缓存 | CJK合并网格对齐 | Smart复制v4 | 原生剪贴板贴图v9 | 广播 | 透视器"]
    WS["arbiter-workspace<br/>arbiter_home() / AppFlavor / atomic_write_bytes / env_probe工具链目录 / DATA_SCHEMA_VERSION"]
    SW["arbiter-swarm<br/>PTY内核(ANSI过滤) / Triggers与审批流 / 带徽标提示符识别与标题归一化 / 非Stop-Hook 3s结算 / 排队投递与细分阶段复用"]
    PLG["arbiter-plugin<br/>15核心内置CLI(清理11退役/官装卸脚本与静默迁移/15款顶层approval_patterns/hermes免审批/grok修复) / OpenSpec终态融合"]
    LIB["arbiter-library (Wave 3 · 零ONNX)<br/>登录Shell探测(去gemini/agy与hermes路径校正) / 外科同步 / 本机扫描导入 / 6页签结构化 / 纯文件Memory+BM25"]
    GW["arbiter-gateway (Wave 4 · B1 Feature拆分)<br/>default: 轻量控制客户端(单例HTTP) | feature=server: HTTP/SSE · MCP Router · Luau · 5策略组"]
    SYNC["arbiter-sync (Wave 5)<br/>Argon2id+AES-256-GCM / Git,WebDAV,S3,Local / Tombstone增量合并"]
    CTL["arbiter-ctl (B1 网关唯一服务端宿主)<br/>spec & repo / hook ready / memory-mcp / library CLI / gateway serve"]
    PTY["arbiter-pty-host<br/>Resize/Create 透传 pixel_width & pixel_height"]

    APP --> WS
    APP --> SW
    APP --> PLG
    APP --> LIB
    APP -->|"default-features = false (仅轻量控制客户端)"| GW
    APP --> SYNC
    SW --> WS
    SW --> PLG
    SW --> PTY
    PLG --> WS
    PLG --> LIB
    PLG -->|"default-features = false (仅类型与Token)"| GW
    GW --> WS
    GW --> LIB
    SYNC --> WS
    SYNC --> LIB
    CTL --> WS
    CTL --> SW
    CTL --> LIB
    CTL -->|"features = server (单二进制宿主)"| GW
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
    participant Gw as "arbiter-ctl gateway (B1单二进制宿主)"
    participant Up as "上游模型 / MCP Server"

    Note over Term,App: 链路 A：终端协议事件 -> 通知铃铛与决策队列一键瞬移
    Term->>Swarm: 输出 BEL / OSC 9,99,777 / 审批特征 / OSC 9;4
    Swarm->>Swarm: 120ms/微批合帧节流 + 审批正则 & Trigger 匹配
    Swarm-->>App: 更新 snapshot.progress + 推送 TerminalNotifyEvent
    App->>App: 补全项目/工作区/会话标题与末尾有效摘要 -> 同会话去噪/聚焦免打扰 -> 应用内轻弹窗与提示音(无osascript)
    App->>App: 用户点击通知 -> 切换工作区并聚焦目标终端面板

    Note over App,Lib: 链路 B：资源库按需刷新、本机扫描导入与外科同步
    App->>Lib: 按需进入/操作触发 -> 扫描本机Agent配置(可选导入) 或 apply_library_to_agents(预览/应用)
    Lib->>Lib: 比对 library_applied.json 哈希 + 检测非受管同名冲突(仅指令/Skills/MCP/RTK)
    alt 存在非受管同名 MCP/Skill
        Lib-->>App: 返回 ConflictItem 列表 (跳过/备份接管/改名)
    else 无冲突且哈希有变化
        Lib->>Lib: 备份至 backups/ -> toml_edit/JSONC/缩进YAML/围栏块外科写入 -> 更新 library_applied.json
        Lib-->>App: 返回各Agent真实落盘路径与状态摘要并刷新 Digest 缓存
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

### 3.5 多 Agent 冷启动就绪、权限态感知、单键退出、非 Stop-Hook 结算与协同防误投递状态机（v4/v7/v8/v9）

```mermaid
stateDiagram-v2
    [*] --> Starting: "spawn(非shell initial_ready_confirmed=Some(false)) / attach_hosted(Some(false)或旧记录无重放正向证据,禁3.5s静默与预分配ID/resume初值放行)"
    [*] --> Idle: "attach_hosted 挂接已就绪宿主(Some(true)或旧记录无弹窗且具备重放正向屏显/模式证据 -> awaiting_initial_ready=false, 立即正常出队)"
    Starting --> Idle: "ColdStartReady: 路径A(SessionStart无弹窗) / 路径B(BRACKETED_PASTE>=1.2s / ready_patterns>=3.5s / 提示符[含前缀徽标如⚕️ ❯]>=1.5s); 或IPC Stop无弹窗原子清标(同步Some(true))"
    Starting --> Starting: "当前分支无正向就绪证据慢启动维持 Starting; awaiting_initial_ready 期间统一拦截普通/人工/强制投递"
    Starting --> ColdStartTimedOut: "(可选: 已启用25s超时保护的预览合流基线) 置cold_start_timed_out -> CancelScope::ColdStartTimedOut 取消自动评审"
    ColdStartTimedOut --> Idle: "(可选预览基线) 含确认后SessionStart/5s稳定提示符/首个Stop的首次就绪 -> 清cold_start_timed_out 仅恢复在队普通派发"
    Starting --> WaitingApproval: "尾屏20行命中未信任目录或启动审批弹窗 (spawn/未就绪宿主保留awaiting_initial_ready=true; 已就绪宿主保留实时阻塞)"
    Idle --> Busy: "派发 / 非审批提交 / PreToolUse / 提示符消失并见活跃信号 (清awaiting_initial_ready=false, silent_idle=false)"
    Idle --> Idle: "抗抖动守卫: 提示符稳定且无新任务信号时忽略纯ANSI、进Idle基线历史残留审批(snapshot_current_approval_baseline)、TUI局部状态栏/占位符重绘及touch_ipc_activity尾随命令"
    Busy --> Idle: "路径A(SessionStart)/路径B(5s提示符)->ColdStartReady; 非Stop-Hook回到加固提示符稳定约3s->TurnIdle(无明确提示符保15s/30s兜底); IPC Stop原子清标"
    Busy --> WaitingApproval: "Notification(permission_prompt|elicitation_dialog) / 尾屏20行全15款顶层Triggers命中 / IPC Stop遇在场弹窗拒转"
    Idle --> WaitingApproval: "尾屏20行全15款顶层非基线实时Triggers命中(即使底部输入提示符仍在、实时审批位于提示符上方新出现或重绘仍优先进WaitingApproval并阻断投递)"
    WaitingApproval --> Busy: "单键审批(1/2/3/y/n/a)或Enter确认 (冷启动期保留awaiting_initial_ready=true且禁强投递)"
    WaitingApproval --> Starting: "冷启动期(awaiting_initial_ready=true)按Esc不直转Idle, 回退Starting等正向就绪"
    WaitingApproval --> Idle: "已就绪期Esc取消(+1s宽限) / IPC Stop(无在场弹窗原子清awaiting_initial_ready) / >30s已消退"
    WaitingApproval --> QueuedWait: "派发或人工发送进入待投递队列(禁止抢写PTY)"
    QueuedWait --> Idle: "调度循环解耦sysinfo出队(要求 !is_awaiting_initial_ready())"
    Idle --> Delivering: "BRACKETED_PASTE按需包封 + 分片延时 + Kitty Enter编码"
    Delivering --> Busy: "inject_bracketed_paste 写入成功(清awaiting_initial_ready=false)"
    Delivering --> RequeuedHead: "写PTY失败回插队列头部等待重试"
    RequeuedHead --> QueuedWait
```

---

## 4. 关键设计决策

### 4.1 数据库 DDL 与持久化存储契约
- **数据库 DDL 与 ER 图**：**无**（本方案严格遵循零 SQLite 纯文件桌面架构，不建关系型库表，也不涉及外部 MQ）。
- **本地纯文件持久化契约拓扑（全部落盘于 `arbiter_home()`，新增字段统一 `#[serde(default)]`，写盘统一经 `atomic_write_bytes`）**：

| 文件路径（相对 `arbiter_home()`） | 所属 Wave | 权限 | 说明 |
| :--- | :--- | :--- | :--- |
| `app-prefs.json` | Wave 1 | 默认 | 主题模式、侧栏底部固定快捷项 `rail_pinned_entries: Vec<RailPinnedEntry>`（最多 4 项，默认 `[Library, Usage, Agents, Lsp]`）、应用内通知弹窗与提示音开关、决策队列快捷键等应用通用偏好（移除 `AppPrefsConfig.system_notifications` 活跃字段与设置页「系统通知」开关及 `osascript` 触发，因 `AppPrefsConfig` 无 `deny_unknown_fields`[已核验]，旧配置文件中的 `system_notifications` 字段仅反序列化兼容并默认忽略） |
| `terminal.json` | Wave 1/2 | 默认 | 扩展既有 `TerminalPrefsConfig`：字体族、Nerd/CJK 回退、行高倍率、连字、配色主题 ID、Minimum Contrast 开关与阈值、`Option as Meta`、选中即复制、`smart_copy_unwrap`（智能合并跨行复制开关，默认 `true`）、滚动回底策略、自定义 Triggers、Shell Integration 开关 |
| `model-pricing.json` | Wave 1 | 默认 | 内置可编辑模型输入/缓存/输出单价表（USD / 1M tokens） |
| `providers/*.toml` | Wave 1 / v4 / v9 / v10 | 默认 | 收敛为 15 款核心内置 Provider（不含 `shell`）；新增可选 `install_cmd_win: Option<String>`；全量 `CliProvider` 扩展 `side_chat_command`（11 款原生 `/btw` 预置）、`auto_approve`（默认 `true`）与 `auto_approve_args`（全新安装 `codex` 默认切为 `["-a", "never", "-s", "danger-full-access"]`，`hermes` 补入 `--yolo`）；**移除 `grok.toml` 的 `extra_dir_args`**；启动加载 `ensure_and_load_providers` 自动静默删除完整匹配退役历史默认文档表的 11 款退役内置默认 TOML（保留含 `install_cmd_win`、未知嵌套/顶层键或任何自定义修改的文件）、仅对无 `#` 注释无未知键文件静默迁移命中旧默认模板的安装/升级/卸载脚本（含注释/未知键仅内存生效零有损写盘）；**严禁静默提权存量 `codex.toml`**：存量 `codex.toml` 缺 `auto_approve_args` 键按旧有效值 `["-a", "never", "-s", "workspace-write"]` 内存生效且不置 `dirty`，旧版 UI 同值同表保存、关闭态与自定义均保留旧有效权限，加载后最终写盘入口严格执行三分支判定：`codex_preserve_disk_bytes` 最高优先级逐字节零写盘；含 `#` 注释或未知键的非受保护配置触发强制故障兼容修复（`mandatory_patches`，如 `grok.toml` 清理 `--add-dir`）时，**禁止调用 `save_provider_toml` 整表重序列化**，而是通过 `toml_edit` 原地外科修补仅持久化本次故障修复键（严禁写入仅内存生效的 `install_cmd_win` 等 `soft_dirty` 软性字段，完整保留 `#` 注释与未知键）；无 `#` 注释无未知键文件走 `save_provider_toml`（存量用户经 UI/`codex.toml` 显式授权保存后重载/重启持久生效），以及将全 15 款保留内置 Provider 顶层 `approval_patterns` 补齐并在存量为空时静默回填（含 Claude `SessionStart`/`Notification` matcher 与工具恢复 Hook，保留用户自定义） |
| `library/instructions/*.md` | Wave 3 | 默认 | 全局与项目级指令（YAML Frontmatter + Markdown）；v3 起 UI 与导入/同步仅保留指令，既有历史 `library/rules/*.md` 物理文件与 CLI 保留兼容不破坏 |
| `library/skills/<skill-id>/` | Wave 3 | 默认 | 统一技能目录（含 `SKILL.md` 与脚本资源） |
| `library/mcp.json` & `rtk.json` | Wave 3 | 默认 | MCP Server 统一定义（含 `alwaysLoad` / `code_mode`）与 RTK 受管开关 |
| `library/memories/<scope>/<uuid>.md` & `_tombstones.json` | Wave 3 | 默认 | 纯文件记忆主存储（Frontmatter 含 `id/scope/project_key/agent_id/kind/tags/created_at/updated_at/deleted_at`）及轻量级删除水位线索引 `_tombstones.json`（按 A1 移除 ONNX 模型与向量索引缓存） |
| `library/library_applied.json` & `backups/` | Wave 3 | 默认 | 按规范化 `target_path` 维护 `owners` 聚合归属、围栏/键/目录哈希追踪与同步前快照备份 |
| `gateway/config.json` & `credentials.json` & `tokens.json` | Wave 4 | `0o600`（目录 `0o700`） | 监听端口（Standard 默认 `13425` / Test 默认 `13426`）、路由组 5 策略、意图路由；`tokens.json` 存储 `Admin Control Token` 与服务端绑定 `TokenPrincipal` 的作用域令牌哈希索引及 API Key 凭据，建文件即 `0o600` |
| `gateway/responses-state.json` & `~/.arbiter-takeover-lease.json` | Wave 4 | `0o600` | 有界 `/v1/responses` 续接历史映射表与全局接管共享租约及逐键 WAL 状态（`state: Applying \| Active`、`owner_flavor/home`、事务进程 `tx_pid`、服务网关宿主 `(gateway_pid, gateway_process_start_time, gateway_instance_id, gateway_port)`、`true_original_before_state/written_value`；配合 `.lock` 实现跨风味互斥与单风味保活复用/崩溃恢复） |
| `run/gateway-v1.json` | Wave 4 | `0o600` | 按 `arbiter_home()` 隔离的独立网关宿主进程元数据 `{ pid, process_start_time, instance_id, flavor, home, port, admin_token_sha256, protocol_version }` |
| `gateway/middlewares/*.luau` | Wave 4 | 默认 | 网关扩展 Luau 中间件脚本 |
| `gateway/ledger/YYYY-MM-DD.jsonl` | Wave 4 | 默认 | 网关实时路由与 Token/费用按日 JSONL 账本 |
| `sync/config.json` & `sync/state.json` & `sync/conflicts/` | Wave 5 | `0o600` | E2EE 同步后端配置（不含明文主密码）、`base_sha256` 条目状态与冲突备份 |
| `workspaces/<ws_id>/spec_flow.json` | Wave 1 / v8 | 默认 | 持久化 `WorkspaceFlowConfig`；v8 将 `external_code_review` 改为 `#[serde(default = "default_true_bool")]`（`Default::default() = true`，不设 `skip_serializing_if`），新工作区与缺省字段默认开启外部独立代码审查，存量已显式持久化 `"external_code_review": false` 时原样保留关闭选择 |
| `workspaces/<ws_id>/flows/*.json` | Wave 1 / v6 | 默认 | 看板阶段流转运行时扩展字段 `FlowRuntimeOverlay.pending_amend_explore: Option<PendingAmendExplore>`（全字段 `#[serde(default)]`：`proposal_sha256`、探索摘要文件路径 `summary_path`、探索 Agent 会话键 `session_id` / `agent_name`、关联 BUG ID 列表 `bug_ids`、`banner_dismissed: bool`），用于跨重启恢复未消费的「拍板更新」待决策探索闭环 |

---

### 4.2 Wave 1：Paseo 极简布局、设置中心、Orca 交互与选区旁聊

#### 4.2.1 主画布全局路由与顶栏/侧栏瘦身（v3：1+4 横向底栏 + 42px Mini Rail）
- **`ArbiterApp` 新增路由字段**（`crates/arbiter-app/src/state.rs`）：
  ```rust
  pub enum LibraryTab {
      Instructions, Skills, Mcp, Memories, Rtk, ProvidersAndGateway,
  }
  pub enum GlobalCanvasView {
      Library(LibraryTab),
      Usage,
      Sessions,
      Settings(SettingsSection),
  }
  pub enum SettingsSection {
      General, Terminal, Library, Usage, Sessions, Agents, Lsp, SyncAndBackup, AboutAndUpdates,
  }
  pub enum RailPinnedEntry {
      Library, Usage, Agents, Lsp, Sessions,
  }
  ```
  - `AppPrefsConfig` 新增 `#[serde(default = "default_rail_pinned_entries")] pub rail_pinned_entries: Vec<RailPinnedEntry>`（去重且最多保留 4 项，默认 `[Library, Usage, Agents, Lsp]`）。
  - 主内容区渲染优先检查 `active_global_view`：为 `Some(view)` 时全画布渲染对应全局视图，**不覆盖**当前工作区 `MainTab` 记忆；点击顶栏中部 `终端 | 看板 | 文件` 或点击侧栏任意工作区/会话行时将 `active_global_view = None` 切回工作区内容。
  - **离开全局画布主动释放大缓存**：当 `active_global_view` 从 `Some(_)` 切换为 `None`（切回工作区）或退出全画布视图时，主动清理重型视图快照缓存（如 `library_data`、`usage_snapshot`、`sessions_list` 等），下次进入时按需加载，防止全局数据长期滞留主进程堆内存。
- **顶栏（`crates/arbiter-app/src/main.rs`）瘦身映射**：
  - 保留左侧：侧栏折叠按钮（`⌘\`）+ `项目 / 工作区` 面包屑（**v3 移除侧栏折叠态顶栏左侧孤立的设置齿轮按钮**，由 `42px` Mini Icon Rail 统一承担折叠态导航）；
  - 保留中部：`终端 | 看板 | 文件`（及插件页签）分段控制；
  - 精简右侧：移除常驻 `用量`、`Agent`、`LSP`、主题切换按钮；保留「测试版徽标（仅 test flavor）」、「更新状态按需提示（仅检测到更新/下载中/待重启时展示）」、「全局决策队列徽标（未决总数 > 0 时高亮）」、「全局通知铃铛（未读计数）」、「全局搜索 (`⌘P`)」。
- **侧栏底部 1+4 横向底栏与折叠态 `42px` Mini Icon Rail（`crates/arbiter-app/src/workspace_rail.rs` & `main.rs`）**：
  - **展开态底部栏 `render_global_footer`（3A）**：在滚动树 `flex_1().overflow_y_scroll()` 下方固定渲染带顶部分割线的**单行等宽纯图标横向并排栏**（`h_flex`，每项配清晰 Tooltip、当前页选中背景高亮及轻量点状角标，在 `180px` 最小侧栏宽度下不换行不截断）：
    1. 最左侧单独固定 **「设置 (⚙)」**（不可取消固定，始终自带应用更新蓝点）；
    2. 右侧横向并排 **最多 4 项** 来自 `rail_pinned_entries` 的可配置纯图标快捷入口（可选池：`资源库`、`用量`、`Agent 配置`、`LSP 配置`、`会话管理`；默认：`资源库`、`用量`、`Agent`、`LSP`）；
    3. **角标降级回退规则**：当 `Lsp` 处于固定栏时，活跃 LSP Error 红点直接挂在 `LSP` 图标上；当 `Lsp` 未固定时，LSP Error 红点自动回退挂在最左固定的 **「设置 (⚙)」** 图标上。
  - **折叠态 Mini Icon Rail `render_collapsed_workspace_rail`（2A）**：侧栏收起后不完全消失，保留约 `42px` 极窄左侧图标栏——顶部放置「展开侧边栏（`⌘\`）」按钮，底部竖排依次渲染固定「设置 (⚙)」及已固定的最多 4 项快捷图标（同样支持 Tooltip、选中高亮与角标回退）。
  - **严格保留既有红线**：活跃会话行非悬停且未开菜单时右侧常驻等宽 `@agent_name`；Tooltip 首行 `标题 (@agent_name · Provider · 模型)`；会话列表严格按持久化 `created_at_unix` 倒序排列。

#### 4.2.2 统一设置中心（全量 9 项内嵌）与 `⌘,` 直达路由
- 重构 `crates/arbiter-app/src/settings_view.rs`，采用左导航（~`210px`，**全量 9 项分组**）+ 右内容区结构，与侧栏底部快捷图标完全共享同一套内容渲染组件（即使某项从侧栏取消固定，仍可在设置中心内完整到达）：
  1. `通用与外观`：主题模式（跟随系统 / 浅色 / 深色）、界面字号、编辑器自动保存（`editor.json`）、**「侧栏底部快捷入口（最多 4 项）」勾选/排序配置与「恢复默认」按钮**、应用内通知弹窗与提示音开关（移除不可跳转的「系统通知」开关）；
  2. `终端与快捷键`：直接读写扩展版 `TerminalPrefsConfig`（主字体族、Nerd/CJK 回退、字号/行高/连字、终端配色主题、Minimum Contrast 开关与阈值、光标样式与闪烁、Option as Meta、选中即复制、「智能合并跨行复制」开关[`smart_copy_unwrap`，默认开启]、Scroll on keystroke、Shell Integration、Triggers 正则编辑器）；
  3. `资源库`：直接内嵌主画布资源库内容组件（6 页签：`指令` / `Skills` / `MCP` / `记忆` / `RTK` / 迁入的 `供应商与网关`）；
  4. `用量`：直接内嵌主画布用量中心组件（结构化 RTK 累计节省 KPI 卡片与输入/输出对比条、可编辑模型单价表、按需查询余量与按日/按项目费用，移除已退役 Gemini 本地账本扫描并保留 OpenCode 账本补充，**v3 彻底清除原始 JSON 字符串打印与矛盾的“尚未接入 RTK 采集”占位文案**）；
  5. `会话管理`：直接内嵌主画布会话中心组件（支持跨项目/当前工作区筛选、按 Agent/关键词/时间过滤、元数据预览、一键恢复与批量重命名删除）；
  6. `Agent 与协同`：复用抽离自 `modals.rs` 的 `render_cli_settings_content`、`render_openspec_engine_card`、`render_global_stage_routes_card`（保留 `render_cli_edit_submodal` 作为编辑/新建自定义 Provider 弹窗，**CLI 编辑弹窗维持原有安装/升级/卸载 3 个输入框不增加操作步骤，Windows 安装指令由底层按当前操作系统透明解析**），并在卡片内展示绑定供应商与资源库已同步资产摘要；**v4 在 `render_cli_settings_content` 与 `render_cli_edit_submodal` 中补充「免审批快速启动（`auto_approve`，默认开启）」总开关与对应的 `auto_approve_args` 只读提示/自定义参数编辑（v10 将 `crates/arbiter-app/src/state.rs:3293` 中 `cli_auto_approve_args_input` 占位示例同步去除 `workspace-write`，更新为 `r#"例如 ["-a", "never", "-s", "danger-full-access"]"#`）**；**v5 将阶段会话复用下拉选项文案升级为清晰表达「按子阶段复用（`<slot>:<sub_stage>`）」语义，消除误解为同名串台**；
  7. `LSP 语言服务`：从 `lsp_ui.rs` 抽离 `render_lsp_settings_content` 完整嵌入设置中心右栏，原 `ArbiterApp` 内的 `LspTaskKey` 并发状态机、`lsp_env_probing`、`started_java_epoch`、`java_lsp_check_seq` 与 `merge_java_lsp_status` **完全原样保留**，菜单栏「LSP 语言服务管理...」与代码视图工具栏 LSP 徽章统一切换至 `GlobalCanvasView::Settings(SettingsSection::Lsp)`；
  8. `同步与备份`：Wave 5 接入 E2EE 后端与冲突解决入口（含 `rail_pinned_entries` 侧栏快捷偏好同步）；
  9. `关于与更新`：抽离自 `modals.rs` 的更新通道/测试版追踪/版本信息卡片；v6 收敛为行内告警单通道提示（点击「正式版」保留当前实时版本检查逻辑；切通道拒切 `updater_channel_switch_error`、手动点检查更新结果、拉取测试版清单异常 `updater_test_releases_error` 仅行内渲染，严禁同时触发右下角 `set_notice` Toast；行内提示条右上角提供 `×` 手动关闭，并在无新交互约 `8s`、离开「关于与更新」页面或发起下一次切通道/检查操作时自动清空）。
- **全应用行内反馈与全局 Toast 单通道原则（v6）**：
  - 当触发操作的设置页面、抽屉或弹窗当前处于可见打开态且自带行内错误/状态容器时，反馈 MUST 仅在该行内区域渲染一次，禁止同时弹右下角全局 Toast（`set_notice`）；除 `关于与更新` 外，一并治理 `side_chat_drawer.rs` 旁聊发送失败/提示、Git 批量删除远程分支弹窗反馈及三方合并冲突解决器反馈等重复通道；
  - 全局 Toast 仅允许用于无内置反馈区的全局操作，或无可见触发页面的后台静默事件（如后台自动检查更新发现新版本或安装包后台下载完成）。
- **快捷入口与菜单栏路由**（v3：`5-⌘, 直达通用`）：
  - **`⌘,` / `Ctrl+,`** 默认打开 **`GlobalCanvasView::Settings(SettingsSection::General)`**（「通用与外观」）；
  - macOS 菜单栏保留并精确路由 `CLI / Agent 设置...`（→ `SettingsSection::Agents`）、`LSP 语言服务管理...`（→ `SettingsSection::Lsp`）、`会话管理...`（→ `SettingsSection::Sessions`）等直达项；「供应商与网关」不再位于设置中心左侧导航，而是通过 `资源库 → 供应商与网关` 第 6 页签访问。

#### 4.2.3 内置 Provider 精简、官方品牌图标、跨平台官网装卸脚本与存量迁移（`crates/arbiter-plugin/src/provider.rs`、`crates/arbiter-app/src/ui_tokens.rs`、`crates/arbiter-workspace/src/env_probe.rs`）
- `CliProvider` 结构体新增字段：
  ```rust
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub install_cmd_win: Option<String>,           // Windows 专属官网安装命令（可选，底层透明解析）
  #[serde(default)]
  pub side_chat_command: Option<String>,
  #[serde(default)]
  pub side_chat_min_version: Option<String>,
  #[serde(default)]
  pub side_chat_max_version_exclusive: Option<String>, // 不同发行线不能共享实测结论（如 Kimi 1.x 与 2.x）
  #[serde(default)]
  pub side_chat_submit_mode: SideChatSubmitMode, // SingleFrameBracketedCr | DrawerOnly（默认 DrawerOnly）
  #[serde(default)]
  pub side_chat_confirm_patterns: Vec<String>,   // 专属 /btw 消费确认匹配特征（为空时禁止单帧直写）
  #[serde(default)]
  pub side_chat_error_patterns: Vec<String>,     // 无效指令/报错否定特征（如 "Unknown command"）
  ```
- **内置 Agent 精简清理与存量静默清理（v9，明确不接入 DeepSeek Harness `dsh`）**：
  - **15 款保留核心内置 Agent（不含内部 `shell`）**：`agy`、`claude`、`codex`、`cursor-agent`、`grok`、`opencode`、`copilot`、`kimi`、`qwen`、`cline`、`pi`、`codebuddy`、`qodercli`、`mimo`、`hermes`。
  - **11 款全仓彻底清理的退役内置 Agent**：`aider`、`auggie`、`kiro`、`goose`、`crush`、`droid`、`gemini`、`iflow`、`vibe`、`openhands`、`amp`。全仓清理范围涵盖：
    1. `crates/arbiter-plugin/src/provider.rs`（内置 TOML 模板、排序、`is_builtin_provider_id`、`builtin_brew_formula`、`builtin_npm_package`、`builtin_uv_package`、`fetch_remote_latest_version`、`migrate_builtin_session_hooks` 与 `side_chat_profiles`）；
    2. `crates/arbiter-app/src/ui_tokens.rs`（`BRAND_GEMINI_SVG` 等退役品牌 SVG、图标与简称映射）；
    3. `crates/arbiter-library/src/{agents.rs,scope.rs,mcp.rs,mcp/local_scan.rs,rtk.rs}` 与 `crates/arbiter-app/src/library_view.rs`（资源库受管 Agent 清单与本机探测/扫描）；
    4. `crates/arbiter-plugin/src/{usage.rs,sessions.rs,models.rs}`（退役 Gemini/Aider 用量账本、原生会话扫描、默认模型解析与相关自检/单元测试）；
    5. `crates/arbiter-workspace/src/env_probe.rs`（清理 `.amp/bin`，保留 `.opencode/bin`，补齐 `.mimocode/bin`、`.kimi-code/bin` 及 Windows 对应工具链探测目录）；
    6. `crates/arbiter-swarm/src/terminal.rs`（`normalize_osc_title` 标题归一化）；
    7. `crates/arbiter-app/src/{gateway_settings.rs,self_check.rs,main.rs,board/tasks_view.rs}` 与 `crates/arbiter-ctl/src/main.rs`（仅保留网关 Gemini API 协议转换与 `agy` 对应的 `~/.gemini/config/`、`~/.gemini/antigravity*` 目录，严禁误删）。
  - **退役存量 TOML 完整历史文档精确匹配清理（覆盖旧版自动重写文件且零误删含未知键/Windows 扩展配置）**：`ensure_and_load_providers` 启动扫描 `providers/*.toml` 时，对文件名主干与 `provider.id` 同属 11 款退役内置 ID 的文件先解析为原始 `toml::Table`，放弃宽泛的扁平字段白名单判断，改为按静态**按 ID 枚举的历史默认文档表集合 `retired_builtin_default_tables(id) -> Vec<toml::Table>`** 执行 **100% 递归全表等价匹配**，以精确覆盖原始内置模板与旧版 `ensure_and_load_providers` 回填默认值后调用 `save_provider_toml` 重序列化的历史默认形态，同时杜绝误删：
    1. 每款退役 ID 的 `retired_builtin_default_tables(id)` 仅枚举已知历史默认文档形态（含原始内置档案，以及旧版启动回填/迁移后调用 `toml::to_string_pretty` 重写的对应默认文档表——如 `auto_approve = true`、`auto_approve_args` 默认、`side_chat_*` 回填 `pending` 档案、历史与迁移后 `upgrade_cmd`、`gemini` 默认 `approval_patterns` 与 `session_config` Hook 模板）；上述任一历史默认文档表均**不包含 `install_cmd_win` 或任何未列举的顶层/嵌套未知键**；
    2. 校验仅当原始解析出的完整 `toml::Table`（含所有顶层键及 `env`/`resume`/`models_probe`/`models`/`session_config` 等嵌套子表/数组）与 `retired_builtin_default_tables(id)` 中某一份历史默认文档表递归完全相等时，才执行 `fs::remove_file` 静默清理；
    3. 一旦文件包含 `install_cmd_win`、任何顶层或嵌套未知键（如自定义 `models_probe.*`、`session_config.*`、`env.*` 等）或任一字段值偏离该 ID 合法历史默认文档表（如修改命令/参数/环境变量、`auto_approve = false`、显式 `side_chat_command = ""`），整表匹配失败并**逐字节原样保留磁盘文件（不删除、不改写）**，按用户自定义 Provider 正常加载。
- **全部 15 款官方单色品牌 SVG 图标零撞车（`crates/arbiter-app/src/ui_tokens.rs`）**：
  - 保留的 15 款内置 Agent 全部使用与官网一致的官方单色品牌 SVG（`fill="currentColor"`），彻底清除通用图标凑数与品牌撞车：
    - `agy`：归一化 `viewBox="0 0 24 24"` 消除视口比例偏差；
    - `claude`、`codex`、`cursor-agent`、`grok`、`copilot`、`kimi`、`qwen`：维持官方单色品牌 SVG；
    - `opencode`、`cline`、`codebuddy`、`pi`、`qodercli`：替换掉原有通用图标，全部采用官方单色品牌 SVG；
    - `mimo`：补齐官方单色品牌 SVG 与简称 `"MiMo"`；
    - `hermes`（确认采用 Nous Research `hermes-agent`）：补齐官方单色品牌 SVG 与简称 `"Hermes"`。
- **全部 15 款跨平台官网安装 / 升级 / 卸载脚本校准、OS 透明解析与存量静默迁移（`provider.rs`、`modals.rs`、`env_probe.rs`）**：
  - **官网脚本校准与版本源核验**：
    1. `mimo`：修复失效 404 安装路径与错误包名，切至官方 `https://mimo.xiaomi.com/install`（Win `install.ps1`）、`mimo upgrade`、`mimo uninstall --force` 及 npm `@mimo-ai/cli` / brew `mimo-code`；
    2. `kimi`：放弃已废弃的旧渠道，切至新版 `https://code.kimi.com/kimi-code/install.sh`（Win `.ps1`）与官方 npm 包 `@moonshot-ai/kimi-code`（兼容旧目录）；
    3. `hermes`（Nous Research `hermes-agent`）：使用 `https://hermesagent.com/install.sh`（Win `.ps1`）、`hermes update`、`hermes uninstall` 与 GitHub Releases `NousResearch/hermes-agent` 版本探测；
    4. `opencode`：补齐 `opencode uninstall` 自管理卸载与 Windows npm；
    5. `copilot`：补齐 Windows npm `@github/copilot`；
    6. `codex`：补齐 Linux/Windows 官方安装脚本与 `~/.local/bin/codex` 卸载清理；
    7. `cursor-agent`：补齐 Windows `install?win32=true` 与共享目录清理；
    8. `claude` / `grok` / `codebuddy` / `qodercli` / `qwen`：补全 Windows 官方安装脚本或跨平台 npm 安装兼容；
    9. `cline` / `pi` / `agy`：核验并对齐官网最新命令与版本源。
  - **Windows 安装命令优先级、3 输入框透明读写与双入口统一**：`CliProvider` 新增可选 `install_cmd_win: Option<String>`，由 `crates/arbiter-plugin/src/provider.rs`（经 `lib.rs` 导出）提供统一解析函数 `resolve_effective_install_cmd(provider: &CliProvider) -> Option<String>`（`shell` 固定返回 `None`；Unix 返回去空白非空的 `provider.install_cmd`；Windows 严格按 **3 分支规则**解析（消除“比较是否等于内置默认”的启发式偏差）：① 若 `provider.install_cmd_win` 为 `Some(s)` 且去空白为空 `""`［Windows 下用户显式清空安装命令］=> 直接返回 `None`，不回退 `install_cmd`；② 若 `provider.install_cmd_win` 为 `Some(s)` 且去空白非空 => **直接返回 `Some(trimmed)`**［只要存在非空 `install_cmd_win`，即便其值恰与当前内置 Windows 默认相同，仍优先于 `install_cmd` 生效］；③ 若 `provider.install_cmd_win` 为 `None`（缺键）=> 回退返回去空白非空的 `provider.install_cmd`［保护存量未设 `install_cmd_win` 的 Windows 自定义 `install_cmd` 与仅填 `install_cmd` 的自定义 Provider］）。**内置默认与用户显式保存的唯一区分不变量**：`ensure_and_load_providers` 以 `!table.contains_key("install_cmd")` / `!table.contains_key("install_cmd_win")` 判断缺键（保留显式落盘的 `Some("")`，即时重载与重启后均严禁自动回填覆盖），且仅在 `!table.contains_key("install_cmd_win")` 并确认 `provider.install_cmd` 缺键或命中当前/历史内置默认 `install_cmd` 时才回填内置 `install_cmd_win`（若原始文件含 `#` 注释或未知键，仅在内存回退而不触发有损写盘）；若 `install_cmd` 已被用户手工自定义且 `install_cmd_win` 缺键，**严禁**回填内置默认 `install_cmd_win`（磁盘与内存均保持 `None`）；当 `install_cmd` 已被用户自定义而 `install_cmd_win` 存在（Windows 弹窗保存或手工显式写入，即便值恰与当前内置 Windows 默认值相同），一律视为用户显式保存的 Windows 命令，后续静默迁移严禁覆盖且 `install_cmd`（Unix 配置）原样保留。CLI 编辑弹窗（`modals.rs`）维持原有 `安装命令` / `升级命令` / `卸载命令` 3 个输入框：在 `open_cli_edit_modal`（`state.rs:10952`）以 `resolve_effective_install_cmd(&p).unwrap_or_default()` 回填「安装命令」框并记录 `cli_install_cmd_initial`；在 `save_cli_provider_from_form`（`state.rs:11105`）仅当安装输入框相对 `cli_install_cmd_initial` 发生变化时写回——未改动时（例如仅修改名称后保存）**原样保留 `install_cmd` 与 `install_cmd_win`**（不重置旧自定义 `install_cmd`）；发生改动时**仅写当前平台对应字段**（Unix 写 `provider.install_cmd`，Windows 写 `provider.install_cmd_win`）并**始终保留另一平台字段**，其中非空写入 `Some(trimmed.to_string())`，显式清空写入 `Some(String::new())`（即 `Some("")`，严禁同步删除/清零另一平台字段）；后台安装（`state.rs:11366` `run_cli_install_or_upgrade`）与终端安装及按钮可用判断（`modals.rs:2121, 2124, 2352`）**全部统一调用 `resolve_effective_install_cmd(&provider)`**，消除两入口读取分叉。
  - **自管理卸载子命令豁免**：`resolve_effective_uninstall_cmd` 对用户目录下自带自管理卸载子命令的内置 CLI（`hermes`、`mimo`、`opencode`）豁免被 `bin_path.starts_with(&home)` 的单文件 `rm -f` 逻辑劫持覆盖，确保完整执行 `hermes uninstall` / `mimo uninstall --force` / `opencode uninstall` 清理其数据与包装脚本。
  - **存量旧内置装卸模板静默迁移与零有损写盘保护**：`ensure_and_load_providers` 启动加载时识别命中已知旧内置默认 `install_cmd` / `upgrade_cmd` / `uninstall_cmd` / `install_cmd_win`（且未触发上述自定义 `install_cmd` 保护与 `install_cmd_win` 存在保护）的存量配置迁移为新版默认指令；若原始文件不含 `#` 注释且无未知键则写回磁盘，若含 `#` 注释或未知键则仅在内存生效、严禁有损写盘覆盖用户注释或未知键。
- **11 款保留原生 `/btw` Agent 能力矩阵核验、Wave 1 达标启用与保守兜底**（`builtin_side_chat_profiles` & `ensure_and_load_providers`）：
  由于 `ensure_and_load_providers`（`provider.rs`）仅释放缺失文件，升级后通过原始 `toml::Value` 表字段探测检查是否声明 `side_chat_command` / `side_chat_submit_mode` / `side_chat_confirm_patterns` 键，并由统一档案表 `builtin_side_chat_profiles` 覆盖 `proposal.md` 保留的 **11 款原生 `/btw` Agent**（`agy`、`claude`、`codex`、`opencode`、`cursor-agent`、`copilot`、`qwen`、`kimi`、`grok`、`mimo`、`hermes`；移除已退役的 `kiro`、`droid`）：
  - **严格禁盲开旧版/未验证版，逐款核验与达标启用**：基线已验证 `claude >= 2.1.72`、`grok >= 1.0.106`、`qwen >= 0.29.9`、`kimi >= 1.52.0, < 2.0.0`、`hermes >= 1.0.2` 启用 `SingleFrameBracketedCr` 与专属确认/报错匹配特征；未达标或暂无稳定 2s 消费确认信号的项保持 fail-closed `DrawerOnly` 零写入兜底，绝不绕过版本与确认特征校验盲开；
  - **存量 TOML 4 条加载优先级**：
    1. **TOML 显式非空值**（如用户在 `pi.toml` 配置 `side_chat_command = "/btw"`）：最高优先级生效；缺 `side_chat_submit_mode` 或 `side_chat_confirm_patterns` 为空时默认 `DrawerOnly`；
    2. **TOML 显式空串禁用**（`side_chat_command = ""`）：视为用户显式关闭原生旁聊，**禁止回填覆写**，运行期强制走独立旁聊抽屉；
    3. **旧内置配置缺失 `side_chat_command` 键**：从 `builtin_side_chat_profiles` 同步回填 `side_chat_command`、`side_chat_min_version`、`side_chat_submit_mode`、`side_chat_confirm_patterns` 与 `side_chat_error_patterns` 并置 `dirty = true` 原子写回；
    4. **自定义第三方 Provider 缺键**：保持 `None` 与 `DrawerOnly`，兜底独立抽屉。
- 为 11 款保留原生 `/btw` 的内置 Agent 预置 `side_chat_command = Some("/btw".into())`（`agy`、`claude`、`codex`、`opencode`、`cursor-agent`、`copilot`、`qwen`、`kimi`、`grok`、`mimo`、`hermes`）；其余 4 款默认 `None`。
- **`grok` Worktree `--add-dir` 启动兼容修复（v3）**：
  - 实证 `grok` 1.0.106 ACP `session/new` 拒绝 `additionalDirectories` 参数，导致 Worktree 下传入 `--add-dir` 时会话创建报错、永远无 `session_id`、回车消息卡死在队列；
  - 从 `crates/arbiter-plugin/src/provider.rs` 内置 `grok.toml` 移除 `extra_dir_args = ["--add-dir", "{{dir}}"]`（置为空）；
  - 在 `ensure_and_load_providers` 加载存量用户 `~/.arbiter/providers/grok.toml`（及测试版目录）时，自动探测并清除遗留的 `extra_dir_args = ["--add-dir", "{{dir}}"]` 配置并置 `dirty = true` 写回，确保升级用户零手工干预即恢复；
  - 在 `crates/arbiter-app/src/self_check.rs` 新增 `grok` Worktree 启动参数不包含 `--add-dir` 的自检断言。
- **内置 Agent 免审批启动模式、全 15 款顶层 `approval_patterns` 全覆盖与 `{{arbiter_ctl}}` Hook 模板迁移（v4/v7/v9/v10）**：
  - `CliProvider`（`crates/arbiter-plugin/src/provider.rs`）新增字段：
    ```rust
    #[serde(default = "default_auto_approve")] // 返回 true
    pub auto_approve: bool,
    #[serde(default)]
    pub auto_approve_args: Vec<String>,
    ```
  - **全系列内置 `auto_approve_args` 矩阵、Codex `resume` 顺序与 `~/.codex/config.toml` 优先级规则**（与 `proposal.md` §2 严格对齐）：
    - `claude`：`["--dangerously-skip-permissions"]`（若默认参数已含 `--permission-mode` 或 `--dangerously-skip-permissions` 则跳过；特权环境或新建 Worktree 信任弹窗由审批状态机兜底）；
    - `codex`：`["-a", "never", "-s", "danger-full-access"]`（完全访问权限下免审批，避免沙箱阻断 `arbiter-ctl` IPC、本地网关回环连接与跨目录构建缓存；全新安装释放的内置模板使用该默认值；注入位置严格置于 `resume <session_id>` 子命令**之前**，即 `codex ... -a never -s danger-full-access resume <id>`；保留 `provider.rs:1001-1046` 中 `auto_approve_flag_key` + `inject_auto_approve_args` 的 `-a`/`-s` 独立去重——若 `default_args` 已显式指定 `-s`/`--sandbox` 则保留用户沙箱模式仅注入 `-a never`，若已含 `-a`、`--ask-for-approval` 或 `--dangerously-bypass-approvals-and-sandbox` 时跳过注入；**与 Codex 原生 `~/.codex/config.toml` 优先级边界**：CLI 启动参数 `-s danger-full-access` 在运行时显式覆盖 Codex 用户配置中的 `sandbox_mode` 以及现代 `default_permissions` / `[permissions.*]` profile 沙箱设置［除非受企业策略 `requirements.toml` 强制约束］；若用户希望回退使用工作区沙箱或尊重 Codex 原生权限配置，可在设置页关闭 `auto_approve` 或手工将 `auto_approve_args` 改为 `["-a", "never", "-s", "workspace-write"]` / `["-a", "never"]`；设置页 `cli_auto_approve_args_input` 占位示例［`crates/arbiter-app/src/state.rs:3293`］同步去除 `workspace-write`，更新为 `r#"例如 ["-a", "never", "-s", "danger-full-access"]"#`）；
    - `agy`：`["--dangerously-skip-permissions"]`（已含同名或等价权限模式参数时跳过）；
    - `grok`：`["--always-approve"]`（已含 `--permission-mode` 或 `--always-approve` 时跳过）；
    - `cursor-agent`：`["--yolo", "--trust"]`（已含 `--yolo` / `--trust` 时去重）；
    - `hermes`：`["--yolo"]`（已含 `--yolo` 时去重；可在设置页编辑或清空）；
    - `opencode` 及其他自定义/未验证 CLI：`[]`（默认为空，严禁对未验证 CLI 盲注未知参数）。
  - **参数冲突去重注入、存量 Codex 权限保底与最终写盘入口逐字节保留守卫**：当 `provider.auto_approve == true` 时，`build_launch_command_with_model`（`provider.rs`）向启动命令注入 `provider.auto_approve_args`，并按 flag-key 去重规则（保留 `extra_args` 或模型参数中已存在的同类/等价权限标志，不重复追加）。鉴于旧版 UI（`save_provider_toml`）显式保存 `auto_approve = true` 与 `auto_approve_args = ["-a", "never", "-s", "workspace-write"]` 会生成与历史内置默认档逐字节一致的 TOML（整表匹配无法区分用户明确保存与未改默认），以及存量缺 `auto_approve_args` 键若回填新版默认会直接放宽启动权限，系统采取以下规则：
    1. **全新安装（`provider.rs:394-398` 磁盘无 `codex.toml`）**：直接释放新版内置 `codex.toml`，含 `auto_approve = true` 与 `auto_approve_args = ["-a", "never", "-s", "danger-full-access"]`；
    2. **存量 `codex.toml` 缺键保底（`provider.rs:529-536`）**：在 `provider.rs` 新增常量 `CODEX_LEGACY_AUTO_APPROVE_ARGS: &[&str] = &["-a", "never", "-s", "workspace-write"]`。当 `provider.id == "codex"` 且 `!table.contains_key("auto_approve_args")` 时，**严禁按新版 `def.auto_approve_args` 回填 `danger-full-access`**，而是仅在内存中置 `provider.auto_approve_args = CODEX_LEGACY_AUTO_APPROVE_ARGS` 保留旧有效权限且**不置 `dirty = true`**（对 `codex` 且 `!table.contains_key("auto_approve")` 亦仅保留内存默认 `true` 不置 `dirty = true`）；其余非 `codex` 内置 Provider 维持原有缺键回填语义；
    3. **存量 `codex.toml` 严禁静默提权**：凡磁盘已存在且缺少可信来源或用户明确授权的 `codex.toml`（含旧版 UI 同值同表保存的 `workspace-write`、未改存量旧默认、缺 `auto_approve_args` 键、关闭态 `auto_approve = false`、自定义参数与含 `#` 注释/未知键配置）均保留旧有效权限（其中 `auto_approve == false` 跳过参数注入）；
    4. **加载后最终写盘入口三分支守卫（`toml_edit` 外科修补与 Codex 最高优先级逐字节保盘，`provider.rs:612-614`）**：在 `ensure_and_load_providers` 循环中拆分结构化 **`mandatory_patches: MandatoryProviderPatches`** 与 **`soft_dirty: bool`** 两类状态，其中 `MandatoryProviderPatches` 精确记录本次实际触发的强制故障兼容修复项（`clear_extra_dir_args`［`grok.toml` 清除遗留 `--add-dir`］、`prompt_injection_flag`［`grok` `--append-system-prompt` → `--rules`］、`clear_agy_legacy_hooks`、`resume_id_args`［`opencode`/`codex`］、`claude_session_hooks_template`），而 `soft_dirty` 覆盖 v9 装卸脚本模板迁移及 `description`/`install_cmd`/`upgrade_cmd`/`uninstall_cmd`/`homepage`/`approval_patterns`/`side_chat_*`/`model_flag` 等非故障默认值回填；在循环末尾唯一最终写盘入口前依次判定：
       - `let has_comments_or_unknown_keys = raw.contains('#') || has_unknown_provider_keys(&table);`（`has_unknown_provider_keys` 校验顶层键及 `resume`/`prompt_injection`/`session_config`/`models_probe` 等嵌套子表键均属于 `CliProvider` 已知 schema）；
       - `let codex_preserve_disk_bytes = provider.id == "codex" && (!provider.auto_approve || !table.contains_key("auto_approve") || !table.contains_key("auto_approve_args") || provider.auto_approve_args != builtin_defaults.get("codex").map(|d| d.auto_approve_args.as_slice()).unwrap_or(&[]) || has_comments_or_unknown_keys);`
       并按以下严格三分支执行写盘：
       1. **分支 1（最高优先级 `codex_preserve_disk_bytes`）**：跳过一切磁盘写入，非权限回填默认值仅内存生效，磁盘原文件逐字节不变；
       2. **分支 2（`!codex_preserve_disk_bytes && mandatory_patches.any() && has_comments_or_unknown_keys`）**：**严禁调用 `save_provider_toml` 整表重序列化**；在 `crates/arbiter-plugin/Cargo.toml` 复用工作区已有 `toml_edit = "0.22"`，调用 `patch_mandatory_provider_fields_toml(&raw, &mandatory_patches) -> Result<String>`（基于 `toml_edit::DocumentMut` 原地仅更新本次触发的强制故障修复键，如将 `extra_dir_args` 设为 `[]`）并经 `atomic_write_bytes` 落盘，**完整保留全部 `#` 注释、未知顶层/嵌套键与未改旧字段（如历史 `upgrade_cmd`），且绝不将仅应在内存生效的 `soft_dirty` 字段（如 `install_cmd_win`、`side_chat_*`、装卸模板迁移等）泄露写入磁盘**；
       3. **分支 3（`!codex_preserve_disk_bytes && !has_comments_or_unknown_keys && (mandatory_patches.any() || soft_dirty)`）**：无 `#` 注释且无未知键的非受保护配置，沿用 `save_provider_toml(providers_dir, &provider)` 写回；
       - 其余情形（如仅 `soft_dirty` 且含 `#` 注释/未知键）跳过写盘、仅内存生效；
    5. **用户显式授权升级与回改路径**：存量用户在「设置 → Agent 与协同」编辑 `codex` 的 `auto_approve_args` 并显式保存为 `["-a", "never", "-s", "danger-full-access"]`（或直接编辑 `codex.toml`）后，经 `save_cli_provider_from_form` -> `upsert_provider` -> `reload_providers()` 立即生效并持久化；若用户显式回改 `["-a", "never", "-s", "workspace-write"]` 或经 `set_cli_auto_approve` 关闭开关，因启动加载绝不静默提权，后续重载与重启均原样保留。
  - **全 15 款内置 Provider 顶层 `approval_patterns` 全覆盖、存量空值静默回填与未信任目录弹窗补缺（`provider.rs`）**：将既有 6 款内置 Provider（`agy`、`claude`、`codex`、`grok`、`opencode`、`cursor-agent`）的 `approval_patterns` 统一归位顶层表（所有 `[...]` 子表之前，并补齐 `claude.toml` 新工作树未信任目录弹窗特征 `"Quick safety check"`、`"trust this folder"`），同时**为其余 9 款保留内置 Agent（`copilot`、`kimi`、`qwen`、`cline`、`pi`、`codebuddy`、`qodercli`、`mimo`、`hermes`）全部补齐顶层权限审批弹窗特征**；`ensure_and_load_providers` 启动加载时对错位或空值 `approval_patterns` 静默回填内置特征（完整保留用户手工自定义的非空规则），并对存量 `claude.toml` 增量合并补缺写回。
  - **`{{arbiter_ctl}}` 模板占位符展开与存量 Claude Hook 自动迁移**：
    - `resolve_session_config`（`provider.rs`）在展开 `session_config.template` 时除 `{{agent_name}}`、`{{collab_prompt}}` 外，必须支持将 `{{arbiter_ctl}}` 替换为当前实际可执行文件路径，使通过 Hook 上报状态的 CLI 彻底摆脱对系统 `PATH` 中存在 `arbiter-ctl` 的隐含依赖；
    - `claude` 内置模板：新增 `"SessionStart": [{"hooks": [{"type": "command", "command": "{{arbiter_ctl}} hook ready"}]}]` 显式静音就绪 Hook，与 Turn 结束 `"Stop"`（`"{{arbiter_ctl}} hook idle"`）严格分离，防止刚启动即误发「Agent 任务完成」铃铛/弹窗通知；`Notification` Hook 增加 `"matcher": "permission_prompt|elicitation_dialog"` 精准上报 `waiting_approval`，同时补齐工具恢复态 Hook（`PreToolUse` / `PostToolUse`）及时触发 `arbiter-ctl hook busy`，避免审批放行后长期滞留 `WaitingApproval`；
    - 升级 `migrate_builtin_session_hooks`（移除已退役 `gemini.toml` 迁移分支），对存量 `claude.toml` 检测缺失 `SessionStart` / `{{arbiter_ctl}} hook ready` 或旧版失效 Hook 时增量合并写回并保留用户既有自定义 Hook。

#### 4.2.4 Orca 三项交互与策略 A 旁聊数据结构表

| 模块 / 类型 | 关键字段（字段名 \| 类型 \| 必填 \| 默认值 \| 说明） |
| :--- | :--- |
| **`DecisionQueueItem`**（内存聚合，跨工作区） | `workspace_id: Uuid`（必填）、`project_name: Option<String>`（`#[serde(default)]`，来自 `RootProject.name`）、`workspace_name: String`（必填）、`session_title: Option<String>`（`#[serde(default)]`，按 `custom_title > session_title > osc_title` 取值）、`agent_name: String`（必填）、`provider_id: String`（必填）、`state: AgentState`（必填，`WaitingApproval` 或 `waiting_user_cooldown` 除外）、`summary_line: String`（必填，取末尾审批上下文）、`waiting_since_unix: u64`（必填，排序基准）、`priority: u8`（默认 `0`：`WaitingApproval=1`，等待输入=`2`）；卡片展示 `项目名 / 工作区名 · @agent_name · provider_id` 与会话标题，避免多项目均含「默认」工作区时的来源歧义 |
| **`InlineReviewDraft`**（`ArbiterApp` 工作区草稿池） | `id: Uuid`（必填）、`workspace_id: Uuid`（必填）、`repo: String`（必填）、`rel_path: String`（必填）、`start_line: usize`（必填）、`end_line: usize`（必填）、`snippet: String`（必填）、`comment: String`（必填）、`created_at_unix: u64`（必填）；支持在 `diff_view.rs` / `code_view.rs` 逐行点击添加多条草稿，点击「一键回流 Agent」拼装统一 Markdown 评审单写入目标 PTY，并可选同步触发既有 `flow_reject_task_with_findings` |
| **`AppNotification`**（通知中心铃铛队列，最多保留 200 条） | `id: Uuid`（必填）、`kind: NotificationKind`（必填：`AgentCompleted \| ApprovalRequired \| TerminalBell \| TerminalOscNotify \| ProcessExited \| GatewayFailover`）、`title: String`（必填）、`body: String`（必填，须为终端末尾有效输出摘录[过滤纯空行/分隔线/提示符及 TUI 底部快捷键状态栏噪音如 `ctrl+`、`shift+tab`、`? for help`，回退真实事件说明]，非 Stop-Hook 完成通知统一使用友好完成文案替代「终端已恢复空闲」，严禁将 `workspace_name` 重复塞作正文）、`workspace_id: Option<Uuid>`（选填）、`project_name: Option<String>`（`#[serde(default)]`）、`workspace_name: Option<String>`（`#[serde(default)]`）、`session_title: Option<String>`（`#[serde(default)]`，按 `custom_title > session_title > osc_title` 取值）、`agent_name: Option<String>`（选填）、`created_at_unix: u64`（必填）、`read: bool`（默认 `false`）、`severity: NotificationSeverity`（默认 `Info`）；支持点击一键切换工作区+激活目标终端（瞬移）。通知抽屉（`orca_overlays.rs`）顶栏新增一步直达「清空」按钮（列表为空时隐藏或禁用，直接清空不弹二次确认），每条通知卡片右上角新增轻量 `×` 删除按钮（`cx.stop_propagation()` 阻断冒泡不触发会话跳转），删除与清空后实时重算未读红点角标；同终端连续未读 `AgentCompleted` 通知按 `(workspace_id, agent_name, terminal_instance)` 原地合并更新（更新标题/摘要/时间并置顶去噪）；用户当前正聚焦该终端窗口时抑制应用内弹窗与提示音打扰；彻底移除 `orca_overlays.rs` 中 `/usr/bin/osascript` 系统级桌面通知调用与设置页「系统通知」开关，保留应用内通知铃铛一键瞬移、应用内轻弹窗与 `afplay` 提示音 |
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

- **任务 3.5 全 11 款保留原生 `/btw` Agent 实测结论（2026-12-11，细节见 `test-plan.md`「任务 3.5 版本与 PTY 核验记录」）**：

  | Provider | 本机版本 | 结论 |
  | :--- | :--- | :--- |
  | `grok` | `1.0.106` | 启用 `SingleFrameBracketedCr`，门限 `>=1.0.106`；`--no-alt-screen` 单帧命中 `╭─ /btw` 面板 |
  | `qwen` | 未安装（官方包 `0.29.9` 另验） | 启用，门限 `>=0.29.9`；仅普通屏，默认备用屏由运行时拒写 |
  | `kimi` | 未安装（独立包 `1.52.0` 另验） | 启用，限 `>=1.52.0, <2.0.0`；2.x 走抽屉 |
  | `hermes` | `v1.0.2` | 启用，门限 `>=1.0.2`；Classic 普通屏出现 `💬 Side question:` |
  | `agy` | `1.5.29` | 保持 `DrawerOnly`：二进制含 `/btw` 实现且隔离 PTY 开启 `?2004h`，但回执超出 2s 窗口（延长观察才出现 `Tab to expand`），且默认备用屏 `?1049h`，无可靠 2s 消费信号 |
  | `codex` | `0.177.1` | 保持 `DrawerOnly`：二进制含 `Use /btw as an alternative to /side`；已有主对话时命中 `Side 1/1`，新会话报 `/side is unavailable` 并残留输入，Idle 门禁无法区分；`0.114.0` 无 `/btw` |
  | `cursor-agent` | `2026.12.10` | 保持 `DrawerOnly`：前次实测仅见 `→ /btw` 回显无专属回执；本次隔离 HOME 停在 `Press any key to log in...` 且未开启 `?2004h`，无新证据 |
  | `opencode` | 本机未安装 | 未核验，保持 `DrawerOnly`（test-plan 旧记录：`/btw` 被当作主会话消息） |
  | `copilot` | 本机未安装 | 未核验，保持 `DrawerOnly`（旧记录：无 `--no-alt-screen`） |
  | `mimo` | 本机未安装 | 未核验，保持 `DrawerOnly`（旧记录：普通屏无独立旁聊确认） |

#### 4.2.5 交付/归档面板展示简化（`crates/arbiter-app/src/board/deliver_drawer.rs`）
- **归档结果日志按成败分流折叠**：在 `ArbiterApp` 新增按 `repo_name` 键控的展开集合 `archive_report_expanded_logs: HashSet<String>`（新一轮归档或切换工作区时清空）。对于 `item.ok == true` 的仓库条目，默认折叠原始英文 `openspec archive` CLI stdout/stderr（`item.message`），仅展示紧凑摘要行（`成功` 胶囊 + 仓库名/`(总仓)` + `knowledge_path` 胶囊 + 从 `item.message` 提取的精简规范同步计数如「同步 N 项规范」+ 非空日志时的「查看日志 ▸ / 收起日志 ▾」切换按钮）；对于 `item.ok == false` 的条目，默认展开错误详情以便排查。
- **归档完成后收起过时提示与顶部说明修正**：统一判定 `is_archived = last_archive_report.as_ref().is_some_and(|r| r.all_ok) || app.has_executed_irreversible_archive_action() || crate::board::is_overlay_archived(&overlay)`。当 `is_archived == true` 时：① 自动抑制 `needs_base_confirm`（收起过时的「未记录建树基准」黄色确认条与黄色卡片边框）；② 顶部状态胶囊改显「已归档」（成功色调）替代「未绑定活跃变更」，顶部说明改为归档完成后操作引导，避免刚归档成功却提示“未绑定变更，已禁点归档”。当 `!is_archived && needs_base_confirm` 时，将原冗长确认提示压缩为单行短文案（如 `未记录建树基准，当前推导为「<source>」（可右侧改选）`），完整原因收进 `.tooltip(...)`。**v5 将交付页顶部刷新按钮精简为纯图标按钮**（带明确 Tooltip）。

#### 4.2.6 多 Agent 冷启动就绪、权限态全链路感知、非 Stop-Hook ~3s 结算与协同防误投递队列（v4/v7/v8）
1. **Triggers 尾屏非空行窗口扫描（`crates/arbiter-swarm/src/terminal/triggers.rs`）**：
   - 修复原 `lines.iter().rev().take(6)` 在终端下半屏留白时完全失效的缺陷：从终端底部向上过滤空白行，扫描**最后 20 行非空屏幕行**（先判触发规则，仍优先匹配实时 PTY chunk + 尾屏上下文窗口）；并对旧审批历史残留提供退场消退保护（参见 §5 边界规则）。
2. **单键确认/拒绝退出权限态与非 Turn `Busy` 静默兜底恢复（`crates/arbiter-swarm/src/terminal.rs`）**：
   - **单键审批退出**：当 `state == AgentState::WaitingApproval` 时，用户在终端直接输入单键审批快捷键（`'1'`/`'2'`/`'3'`/`'y'`/`'n'`/`'a'` 及其大写/换行变体）立即转换状态至 `AgentState::Busy`（并刷新最近交互时间）；输入 `Esc`（`\x1b`）取消审批弹窗时直接转回 `AgentState::Idle`，不再依赖回车键 `\r` 才解除阻塞；
   - **非 Turn `Busy` 静默超时兜底**：修复 Stop-Hook 型 Agent 在执行完系统信任弹窗、斜杠内部命令或中断等**不触发 Stop Hook** 的事件后因仅检查 `ctrl_c_interrupt_at + 3s` 而永久卡死在 `Busy` 的问题——当处于 `Busy` 且未收到 Stop Hook、距离最后有效输出静默超过兜底阈值（如 `> 5s`）、无挂起未提交键入冷却，且屏幕末尾呈现空闲输入提示符并排除持续旋转进度/活跃子任务状态时，安全将状态降级回 `AgentState::Idle` 供看板调度感知与派发。
3. **派发队列对 `WaitingApproval` 防护与安全写入（`crates/arbiter-swarm/src/hub.rs` & `terminal.rs`）**：
   - **拦截人工/协同向权限态直写 PTY**：`hub.rs` 协同派发队列与 `human_sender` 派发入口除检查 `Starting` 外，必须同样检查 `WaitingApproval`（禁止在终端弹窗等待审批时把消息当普通键入强行顶进选项），统一入待投递队列并记录提示，待权限确认且回归 `Idle` 后自动投递；
   - **`inject_bracketed_paste` 协议感知与时序加固（`terminal.rs`）**：
     - 仅当目标终端真实开启 `TermMode::BRACKETED_PASTE`（`is_bracketed_paste_enabled()`）时才包裹 `\x1b[200~...\x1b[201~`，否则直写纯文本（避免未协商模式泄露控制转义字符到命令行）；
     - 取消固定 `180ms` 硬编码等待，改为按写入字节长度分段自适应延迟（如短文本 `<= 256B` 约 `80ms`，中长文本按分块规模递增并在末尾确保 TUI 完成粘贴消化）再发送提交回车；
     - 回车提交遵循目标终端 Kitty Keyboard 协商位（当开启 `bit 3` `REPORT_ALL_KEYS_AS_ESC` 时编码 `\x1b[13u`，其余发 `\r`）；
   - **`start_scheduler_loop` 解耦 `sysinfo` 与写入失败回插（`hub.rs`）**：
     - 将 `Idle` 队列出队判定从 `if let Some(sys_ref) = sys.as_ref()` 资源采样分支中解耦，避免采集暂不可用或未就绪时永远饿死待发队列；
     - 校验 `inject_bracketed_paste(text)` 的返回值：若 PTY 写入返回 `Err` 或状态突然回切至阻塞态，**不得静默吞错丢弃消息**，必须立即将消息**回插（push_front）至该终端待发队列头部**等待下次 `Idle` 窗口重试。
4. **冷启动静音就绪、跨信任保留、流式 ANSI 过滤与条件超时自愈（v7，`arbiter-ctl/src/main.rs`、`arbiter-pty-host/src/protocol.rs`、`arbiter-swarm/src/{protocol.rs,hub.rs,terminal.rs,terminal/stream.rs}`、`arbiter-app/src/orca_overlays.rs`）**：
   - **静音就绪、跨信任等待保留与 `IdleSettleOutcome` 全链路抑制**：
     - `arbiter-ctl hook` 新增 `"ready" | "session-start" | "claude-session-start"` 分支；`IpcRequest::NotifyState` 增量扩充 `#[serde(default)] silent: bool`（兼容旧客户端默认 `false`）；`hub.rs` 处理 `IpcRequest::NotifyState { state, silent }` 时，若 `silent == true && state == AgentState::Idle` 仅调用 `term.mark_session_start_ready()` 而不置 `stop_idle_at` 与 `Self::mark_stop_hook_hint_locked()`。
     - 在 `TermState` 引入 `awaiting_initial_ready: bool` 与 `last_idle_silent: bool`（暴露 `ManagedTerminal::is_awaiting_initial_ready(&self) -> bool` 与 `is_last_idle_silent() -> bool`，供 `crates/arbiter-app/src/orca_overlays.rs` 的 `TerminalObservation` 记录 `silent_idle: bool`），严格区分 **新拉起（`spawn`）vs 宿主挂接恢复（`attach_hosted`）** 初始化与持久化边界，以及 **IPC 直接 `Stop` 原子清标** 路径：
       - **宿主元数据三态持久化与 `attach_hosted` 挂接恢复决策（`arbiter-pty-host/src/protocol.rs`、`terminal.rs:2051-2068`）**：
         - 在 `HostTerminalMeta` 增量扩充向后兼容字段 `#[serde(default)] pub initial_ready_confirmed: Option<bool>`（无 `deny_unknown_fields`，旧版宿主记录反序列化为 `None`）。`build_term_runtime`（`spawn`）对非 `shell` 初始置 `initial_ready_confirmed = Some(false)`、`awaiting_initial_ready = true`（`shell` 置 `Some(true)`、`awaiting_initial_ready = false`）；凡任意合法路径将 `awaiting_initial_ready` 从 `true` 清零（`try_settle_idle` `ColdStartReady`、IPC `apply_stop_idle_hook`、`inject_bracketed_paste`、非审批提交、`PreToolUse`/`PostToolUse`），均在释放 `state` 锁后调用 `self.sync_host_meta()` 持久化为 `initial_ready_confirmed = Some(true)`。
         - `attach_hosted` 历史重放完毕后置 `last_idle_silent = false`，按 `!effective_alive -> Exited`、`shell -> Busy`（`awaiting_initial_ready = false`），并对存活非 `shell` 终端严格按 `meta.initial_ready_confirmed` 三态分流（**严禁把进程存活或 `last_output_age_ms >= 3500` 静默等同首次就绪**）：
           1. `Some(true)`（已确认完成首次就绪的既有宿主会话）：置 `awaiting_initial_ready = false`；尾屏 20 行命中 `approval_patterns` 置 `WaitingApproval`（保留实时审批阻塞），否则按 `last_output_age_ms < 3500 -> Busy` / `>= 3500 -> Idle` 恢复，既有空闲会话立即正常出队。
           2. `Some(false)`（宿主仍处于首次启动阶段）：维持 **`awaiting_initial_ready = true`**；尾屏 20 行命中审批/未信任弹窗置 `WaitingApproval`，否则**取消按 `last_output_age_ms >= 3500` 静默推断 `Idle`**，一律恢复为 **`AgentState::Starting`**（保留 `restored_last_output_at`），普通待发消息继续留队直到后续经 `try_settle_idle` 正向门控或 IPC `apply_stop_idle_hook` 就绪并同步 `Some(true)` 后才出队。
           3. `None`（旧版 `arbiter-pty-host` 历史记录兼容，**严禁将 `session_id.is_some()` 或 `first_message_sent` 单独作为已就绪证据**——因 `hub.rs:1168-1173, 1385, 1398, 1441, 1454` 会在拉起 Claude 前预分配 `session_id` 并对 `resume` 预置 `first_message_sent = true`）：① 尾屏 20 行命中 `approval_patterns` 时一律置 `WaitingApproval` 且**维持 `awaiting_initial_ready = true`**（严禁凭上述两字段清标导致 `Esc` 或确认后强投递绕过首次就绪门控）；② 无在场审批弹窗时，**仅当**重放后的当前终端明确具备正向就绪证据——`(expects_bracketed_paste && TermMode::BRACKETED_PASTE)`、`(!ready_patterns.is_empty() && 尾屏匹配)` 或 `has_idle_input_prompt(&guard)`——才判定为确有证据的既有已就绪会话，置 `awaiting_initial_ready = false`（按 `last_output_age_ms` 恢复 `Idle`/`Busy` 立即正常出队，并经 `sync_host_meta()` 回写 `Some(true)`）；③ 无在场弹窗且无上述正向屏显/模式证据时（即便携带预分配 `session_id`、`resume` `first_message_sent = true` 或静默 `>= 3.5s`），一律 Fail-Closed 恢复为 **`AgentState::Starting` + `awaiting_initial_ready = true`** 留队，直到后续收到有效就绪信号（`SessionStart` / 正向屏显或提示符 / 有效 `Stop`）同步 `Some(true)` 后才出队。
       - **跨 `WaitingApproval` 保留首次就绪语义与冷启动 `Esc` 回退 `Starting`**：`Starting -> WaitingApproval` 保持 `awaiting_initial_ready = true`；在 `terminal.rs` `write_user_input_with_scroll` 单键（`1/2/3/y/n/a`）或 `Enter` 确认信任弹窗转入 `Busy` 时**维持 `awaiting_initial_ready = true`**（不视作用户提交真实 Turn）；若处于 `WaitingApproval && awaiting_initial_ready` 时用户按 `Esc`（`\x1b`），**严禁**仅凭 PTY 写入成功直接转 `Idle` 或清标，必须回退为 **`AgentState::Starting`**（保持 `awaiting_initial_ready = true`、`stop_idle_at = None`、清空 `session_ready_at = None` 与 `idle_prompt_stable_since = None` 并刷新 `last_output_at`），直到弹窗实际消退且出现正向就绪证据才结算 `Idle`（已就绪终端 `awaiting_initial_ready == false` 的常规审批 `Esc` 维持 `Idle` + 1s `stop_idle_at` 宽限不变）。
       - **IPC 直接非静音 `NotifyState { Idle, silent: false }`（`hub.rs:3071-3095`）审批门控与原子清标**：新增 `ManagedTerminal::apply_stop_idle_hook(&self) -> bool` 取代原有无守卫 `set_explicit_state(Idle)` + `mark_stop_idle()` + 无条件 `mark_stop_hook_hint_locked()`。在单锁内先执行尾屏 20 行非消费式实时审批/信任弹窗检查：① 若尾屏仍命中审批或未信任目录弹窗，**拒绝转 `Idle`**，维持/切入 `AgentState::WaitingApproval`、保留 `guard.awaiting_initial_ready` 原值不变、不置 `stop_idle_at` 并返回 `false`（`hub.rs` 跳过 `mark_stop_hook_hint_locked()` 且继续拦队）；② 若尾屏无在场弹窗，单锁内原子置 `guard.state = AgentState::Idle`、**清 `guard.awaiting_initial_ready = false`**、置 `guard.last_idle_silent = false`、清空 `session_ready_at`/`idle_prompt_stable_since`/`ctrl_c_interrupt_at`、重置触发去重并置 `guard.stop_idle_at = Some(Instant::now())`（预览合流基线同步清 `cold_start_timed_out = false`），返回 `true` 后 `hub.rs` 执行 `mark_stop_hook_hint_locked(...)`。由此保证：没有 `SessionStart` Hook 仅收到首个有效 `Stop`（`silent = false`）的新拉起终端在弹窗不在场时可清标恢复出队，而已就绪终端（`awaiting_initial_ready == false`）完整保留既有 `Stop` Hint、`AgentCompleted` 与蒸馏行为。
       - **全链路统一 `awaiting_initial_ready` 投递门控（拦截普通/人工/强制投递，保留已就绪终端正常 `Busy` 强投递）**：在冷启动信任等待、`Esc` 回退 `Starting` 及确认信任后待首次就绪整段期间，统一阻断所有绕过路径——① `hub.rs:2206-2213` 人工发送入队判定新增 `&& !term.is_awaiting_initial_ready()` 守卫，不得插入 `ws.forced_deliveries`；② `hub.rs:715-724` 调度循环领取跳过条件新增 `|| term.is_awaiting_initial_ready()`，统一拦下普通、人工与强制队列领取；③ `terminal.rs:2887-2895` `try_inject_bracketed_paste` 最终准入条件新增 `|| (guard.awaiting_initial_ready && self.provider_id != "shell")`（无论 `idle_only` 真假均拦截）。一旦首次就绪或 `attach_hosted` 恢复将 `awaiting_initial_ready` 置 `false`，对已就绪终端正常 `Busy` Turn 期间的人工强投递行为完全保留不受影响。
       - **真实后续 Turn 清标恢复通知**：仅当首次就绪结算完成后发生正式派发（`inject_bracketed_paste`）、非审批用户提交回车（`is_submit` 且非 `WaitingApproval`）或 `PreToolUse`/`PostToolUse`（`NotifyState { state: Busy }`）时，确保 `awaiting_initial_ready = false` 与 `last_idle_silent = false`；此后真实 `Stop`（`silent = false`）或 Turn 后 `Busy -> Idle` 均置 `last_idle_silent = false` 并触发正常提示。
       - **`hub.rs` 与 `orca_overlays.rs` 双重抑制**：`ColdStartReady` 与 `TurnIdle` 在 `hub.rs` `start_scheduler_loop` 均置 `changed = true`、在 `!term.is_awaiting_initial_ready()` 下放行待发队列出队并纳入会话探测/同步（`probe_tasks` / `sync_candidates`）；**仅 `TurnIdle`（及 IPC `apply_stop_idle_hook`）加入 `idle_agents` / 调用 `mark_stop_hook_hint_locked()`**；同时 `crates/arbiter-app/src/orca_overlays.rs:359-382` `refresh_orca` 增加 **`!curr.silent_idle`** 守卫，严禁信任确认后的 `WaitingApproval/Busy -> Idle` 误触发「终端已恢复空闲」/「任务已完成响应」通知或 `distill_completed`。
   - **跨批次流式 ANSI 状态过滤与 DEC 2026 既有 `150ms / 2 MiB` 提交时机（`terminal/stream.rs`）**：
     - 废除按切片无状态扫描的 `has_visible_text_change(bytes)`，在 `TerminalStream` 内持久化轻量 **跨批次 ANSI 可见性扫描状态**（随 `reset_epoch` 变更才重置，跨 PTY `process_live_pty_batch` 与 `advance_until_terminated` / `apply_bytes` 切片保持 Esc/CSI 参数中间态、OSC/DCS/APC/PM/SOS 字符串态直至 BEL/`\x1b\\`/终结符），彻底避免被分包拆断的控制序列半截参数被误判为可见输出。
     - 明确 **DEC 2026 同步输出（`CSI ? 2026 h` .. `l`）严格沿用现有 `150ms / 2 MiB` 参数与提交时机**：同步缓冲阶段入账字节（`sync_buffer`）不刷新 `output.visible`；仅当 `TerminalStream::flush` 因收到 `CSI ? 2026 l`、或沿用 `crates/arbiter-swarm/src/terminal/stream.rs:15-16` 与 §4.3.1 既有的 **`SYNC_TIMEOUT = 150ms`** / **`MAX_SYNC_BYTES = 2 MiB`** / `finish` 调用 `apply_bytes` 提交渲染切片时，才经流式扫描器判定并设置 `output.visible`，严禁缩短至 `50ms`/`512KiB` 导致正常帧被提前拆开闪烁。纯控制帧保持 `last_output_at` 不变，含真实可打印文本的混合帧在提交瞬间刷新 `last_output_at`。
   - **拆分显式 `SessionStart` 与屏幕提示符兜底两条巡检结算路径（`terminal.rs` `try_settle_idle`；IPC `Stop` 走原子 `apply_stop_idle_hook`）**：
     - **`process_live_pty_batch` 保留 `&& guard.state != AgentState::Starting` 守卫**：非 Stop-Hook 终端在冷启动首波屏幕输出到达时**不得**立即从 `Starting` 抢转为 `Busy`，保持处于 `Starting` 以等待正向就绪门控与 `idle_prompt_stable_since`（~1.5s）稳定判定。
     - 在 `TermState` 新增 `idle_prompt_stable_since: Option<Instant>`（于 `WaitingApproval`、用户未提交键入、派发写入、显式转 `Busy` 或 `has_idle_input_prompt` 为假时清零；`try_settle_idle` 确认 `has_idle_input_prompt(&guard)` 且尾屏 20 行未命中审批/未信任目录弹窗时 `get_or_insert_with(Instant::now)`），并将 `try_settle_idle` 的两条巡检结算路径明确拆分为独立分支（避免相互掣肘）：
       - **路径 A · 显式 `SessionStart` 静音就绪（最高优分支，独立于屏幕提示符与键入冷却）**：适用于 `AgentState::Starting` 或 `AgentState::Busy && guard.awaiting_initial_ready`；**前提仅为** `guard.session_ready_at` 满足短防抖（`300~500ms`）且尾屏 20 行未命中审批/未信任目录弹窗（**不要求** `has_idle_input_prompt(&guard)` 成立，亦**不要求** 10s 未提交键入冷却）。满足即转入 `Idle`、清 `awaiting_initial_ready = false`、置 `last_idle_silent = true`、`stop_idle_at = None`，返回 **`IdleSettleOutcome::ColdStartReady`**（保障“有 Hook 但提示符尚未出现/不可识别”场景顺利静音就绪）。
       - **路径 B · 无显式 Hook 时的屏幕/提示符兜底路径（仅未走路径 A 时判定；显式 `Stop` 走 IPC `apply_stop_idle_hook`）**：
         - **`Starting -> Idle`（仅允许正向证据，取消“无证据 3.5s 纯静默直接 Idle”宽松放行）**：必须开启 `BRACKETED_PASTE`（`expects_bracketed_paste`）且静默 `>= 1200ms`、非空 `ready_patterns` 命中尾屏且静默 `>= 3500ms`、或 `idle_prompt_stable_since >= 1500ms`（免疫欢迎页扫光动画），且尾屏未命中审批/信任弹窗 -> 清 `awaiting_initial_ready = false`、置 `last_idle_silent = true`、`stop_idle_at = None`，返回 `IdleSettleOutcome::ColdStartReady`；**无任何就绪证据的慢启动维持 `Starting`（不提前转 `Idle` 且由 `awaiting_initial_ready` 统一拦下所有投递）**。
         - **Stop-Hook 非 Turn 与信任确认后无 Hook `Busy -> Idle`**：要求无未提交键入冷却（`>= 10s`）**且** `has_idle_input_prompt(&guard)` **且**尾屏未命中审批/信任弹窗，同时满足 `ctrl_c_interrupt_at >= 3s`、静默 `>= 5s` 或 `idle_prompt_stable_since >= 5s`（免疫欢迎页动画）任一 -> 若 `awaiting_initial_ready == true` 则清 `awaiting_initial_ready = false`、置 `last_idle_silent = true`、`stop_idle_at = None` 返回 **`IdleSettleOutcome::ColdStartReady`**；否则置 `last_idle_silent = false` 返回 **`IdleSettleOutcome::TurnIdle`**。
   - **冷启动超时保护的条件契约（区分当前分支 vs 预览合流基线，`hub.rs`、`terminal.rs`）**：
     - **当前分支（`paseo-ui-settings-library-gateway-sync`）**：不含 `cold_start_timed_out` 状态位与 `CancelScope::ColdStartTimedOut`（不新增在途自动评审跟踪与取消回滚机制）；本分支严格落实正向准入门控与 `Starting` 守卫，保证无正向就绪证据的慢启动维持 `Starting` 不提前放行 `Idle`/不出队。
     - **已启用 25s 超时保护及取消机制的预览合流基线**：当 `Starting` 持续 `>= 25s`（`COLD_START_TIMEOUT_SECS = 25`）置位 `cold_start_timed_out = true` 并经 `CancelScope::ColdStartTimedOut` 取消回滚自动评审、保留普通待发队列时，任何后续首次就绪路径（含直通 `Starting -> Idle`、显式 `SessionStart`/`Stop`，以及**信任确认后经 `SessionStart` 或 5s 稳定提示符恢复 `Idle`**）均须同步清除 `cold_start_timed_out = false`，仅恢复仍在队列中的普通派发出队，**已被 `CancelScope::ColdStartTimedOut` 取消回滚的自动评审任务保持已取消状态、绝不“复活”重投**。
5. **非 Stop-Hook AI CLI 零配置侵入 ~3s Turn-to-Idle 结算、提示符识别加固、标题归一化与 `Idle` 抗抖动（v8/v9，`crates/arbiter-swarm/src/{terminal.rs,terminal/stream.rs,terminal/triggers.rs}`）**：
   - **零配置侵入红线**：对无原生 Stop Hook 的 AI CLI（`codex`、`grok`、`opencode`、`hermes`、`mimo` 等，`provider_has_stop_hook == false`），**严禁**向其注入已废弃 CLI 覆盖参数、**严禁**修改用户全局 CLI Hook 配置（`~/.codex/`、`~/.grok/`、`~/.config/opencode/`、`~/.hermes/`、`~/.mimo/`）、**严禁**绕过第三方仓库 Hook 信任校验；全部结算与抗抖动逻辑完全收敛在 Arbiter 终端状态机内部。
   - **TUI 空闲输入提示符识别加固与标题归一化（`terminal.rs` `has_idle_input_prompt`、`normalize_osc_title`、`terminal/stream.rs` `OscState`）**：
     - **真实显示列宽对齐**：废除原 `line.len() - text.len() + 2` 字节长度差比较，改按终端网格显示列宽（或 Unicode 宽度）计算前缀/箱线边框（如 `│`/`┃`/`▏`）与提示符（`❯`/`›`/`>`/`»`/`➜`）后的光标列偏移，消除宽字符/UTF-8 前缀偏移错位，同时兼容提示符后带占位符文本时的光标停泊位置。
     - **带前缀徽标/图标的提示符识别（v9）**：剥离/跳过行首非文字图标或 Emoji 徽标及变体选择符（如 Hermes `⚕️ ❯`），再按上述显示列宽对齐与提示符锚点判定空闲输入行，确保带徽标前缀的现代 AI CLI 提示符可稳定触发冷启动就绪与 Turn 结算；
     - **终端标题归一化（`normalize_osc_title`，v9）**：清理退役 11 款 CLI 名称映射并补齐 `hermes` / `hermes-agent` / `mimo` / `mimo-code` 归一化，避免侧栏与通知展示原始碎片标题；
     - **隐藏真实光标与独立底部输入提示符兜底**：支持隐藏真实光标（`!TermMode::SHOW_CURSOR`）或真实光标停泊在非提示符装饰行/边框的 TUI 布局——扫描底部输入区（最后 6 行非空行，剔除纯边框与状态栏行）识别独立底部输入提示符行（如 `› ...`、`> ...`、`│ > ...`），同时要求其下方不存在正文输出且全屏尾屏无活跃运行文本，杜绝将 Markdown 引用或 Diff 块误判为空闲提示符。
     - **活跃运行信号扩展排除**：尾屏 20 行非空行过滤除既有 `esc to interrupt`、`esc to cancel`、`ctrl+c to interrupt` 与行首盲文旋转符 `\u{2801}..=\u{28ff}` 外，扩展识别前置空白/边框/符号后的旋转指示符及底部运行状态文本（如 `working (`/`thinking...`/`running command`），只要存在任一活跃运行信号立即判定非空闲。
     - **过时 `OSC 9;4` 进度标记过期**：在 `OscState` 维护 `progress_updated_at: Option<Instant>`（收到 `OSC 9;4` 时刷新，`Hidden`/100%/`reset` 清零）；`has_idle_input_prompt` 仅在 `progress_updated_at` 尚在 `PROGRESS_STALE_TIMEOUT`（`6s`）活跃窗口内才因 `Indeterminate`/`Normal(<100)` 返回 `false`，避免终端未发归零控制码导致过时进度标记永久锁死空闲识别。
   - **非 Stop-Hook ~3s Turn-to-Idle 结算（`terminal.rs` `try_settle_idle`）**：
     - 对 `!guard.has_stop_hook && guard.state == AgentState::Busy && !guard.awaiting_initial_ready`，在排除 `synchronized_output`、10s 未提交键入冷却与尾屏实时审批弹窗后，当 `has_idle_input_prompt(&guard)` 连续稳定达到 `3s`（复用 `idle_prompt_stable_since >= Duration::from_secs(3)`，不受常驻 MCP stdio 等后台子进程阻滞）即结算 `Busy -> Idle`，置 `last_idle_silent = false` 返回 `IdleSettleOutcome::TurnIdle`；当无明确可识别提示符时，保留既有 `(no_children && elapsed >= 15s) || elapsed >= 30s` 静默兜底路径。
   - **`Idle` 态四维抗抖动守卫（`terminal.rs` `process_live_pty_batch`、`touch_ipc_activity`、`triggers.rs`）**：
     - **纯 ANSI 控制序列**：跨批次 `TerminalStream` 识别纯 ANSI/光标重绘流且 `output.visible == false`，保持 `last_output_at` 与 `Idle` 不变；
     - **基于 `Idle` 基线快照的历史残留审批去抖（`triggers.rs` + `terminal.rs`）**：严禁仅因匹配行位于底部空闲输入提示符上方就过滤审批（否则当底部输入栏持续可见时，上方新出现或重新绘制的真实权限/人工审批弹窗会被永久静默吞掉并错失派发阻塞）。改为在状态机稳态进入 `Idle` 时调用 `TriggerEngine::snapshot_current_approval_baseline(&mut self, lines: &[String])` 记录此刻已存在的尾屏残留审批指纹/基线；`Idle` 期间若 `has_idle_input_prompt(&guard)` 成立，仅过滤命中该基线快照的旧残留审批（并在基线不再匹配、进入 `Busy` 或确认真实审批发生时清零基线）；一旦上方或底部新出现/重绘非基线真实审批触发器，即使底部输入提示符仍在，仍保持最高优先级立即进入 `WaitingApproval` 并阻塞所有派发投递；
     - **TUI 局部状态栏/占位符重绘**：在 `process_live_pty_batch` 中对 `!guard.has_stop_hook && guard.state == AgentState::Idle` 增设守卫——若 `!guard.synchronized_output && has_idle_input_prompt(&guard)` 仍保持成立（且未触发用户提交 `is_submit` 或 `inject_bracketed_paste` 新任务写入），则 `Idle` 仅刷新文本提示而不误弹回 `Busy`；一旦提示符消失或出现活跃运行信号，立即进入 `Busy` 并清零 `idle_prompt_stable_since`；
     - **尾随协同命令防误弹**：调整 `touch_ipc_activity(&self)`——无论是否启用 Stop Hook，均仅在 `guard.state == AgentState::Busy` 时刷新 `last_output_at`；当已处于 `Idle` 时禁止再将非 Stop-Hook 终端回弹为 `Busy`。

#### 4.2.7 看板全流程交互升级、细分阶段会话复用与外部独立代码审查闭环（v5/v6/v8）
1. **需求变更与新建需求弹窗单模式唯一主按钮与智能预选（`crates/arbiter-app/src/modals.rs`）**：
   - 取消顶部模式切换与底栏双提交按钮冲突，任何模式下底栏仅保留 **`取消` + `1 个唯一蓝色主按钮`**（`⌘+Enter` 严格等价触发该主按钮）；同步收敛 `提案探索`、`BUG 修复` 弹窗为单模式唯一主按钮；
   - **「发起变更」弹窗智能预选**：顶部两段切换精简为 `只读探索`（底栏主按钮 `开始探索`）与 `修订需求`（底栏主按钮 `更新文档` / `拍板更新`），两模式左下角保留一致会话选择器；尚未探索时默认选中 `只读探索`；检测到存在有效探索摘要落盘或原探索会话在线时，自动默认切换至 `修订需求`（主按钮 `拍板更新`）并预选原探索会话（用户仍可手动切回 `只读探索` 追加分析）；当用户在选中既有探索会话作为显式投递目标时，**显式会话选择优先级高于全局阶段复用策略**；
   - **「新建需求」弹窗收口**：`需求孵化` 模式底栏仅留 `开始孵化`（取消并排次按钮 `定稿需求`），`直接建变更` 模式仅留 `创建提案`。
2. **看板 5 主阶段顶栏状态驱动主 CTA、派发目标胶囊、`···` 分区与详情头规范（`crates/arbiter-app/src/board/*.rs`）**：
   - **5 大 Tab（`需求 | 方案 | 开发 | BUG | 交付`）头部动态单一主按钮 + 外露派发目标胶囊 + 精简 `···` 菜单**：
     - 在 `需求`、`方案`、`开发` 三个涉及 AI 派发动作的阶段，顶栏主 CTA 左侧外露紧凑 **「派发目标胶囊」**（展示当前生效路由或预选在线会话，点击主按钮前一目了然且可直接切换）；`···` 菜单精简为清晰分区的纯工具菜单（切换/绑定变更、规范与回退工具、协同开关与流转历史）；
     - `需求` Tab：派发运行中禁用主按钮并显示 `处理中...`；探索摘要就绪自动切换主按钮为 `拍板更新`（活跃/就绪横幅同步提供一步直达）；常规已有提案态主按钮统一称 `发起变更`（消除与弹窗内动作重名）；
     - `方案` Tab：检测到需求漂移时顶栏主按钮自动升格为 `增量同步`；生成/挑刺/修订运行中禁用主按钮；挑刺通过且已有任务时改称 `进入开发`（缺失任务时称 `生成任务`）；
     - `开发` Tab：有就绪待办时显示 `开始执行 (N)`；无可用待办或全员执行中时禁用提示；全部完成且无未闭环缺陷时切换为 `前往交付`；
     - `BUG` Tab：依据阶段状态展示单一主 CTA（`triage` → 归因/生成修复方案、`designing` → 开始修复、`verifying` → 关闭验证）；
     - `交付` Tab：顶栏刷新操作收敛为纯图标刷新按钮（带明确 Tooltip），避免次级按钮占用主视觉位置。
   - **详情顶栏严格 `1 主 + 1 次 + ···` 与自然动词统一**：
     - 统一 5 组自然动词：`推进状态` → `派发执行`、`通过勾选` → `审查通过`、`开发者改需求` → `站内改需求`、`等产品改需求` → `待外部更新`、`需求已吸收` → `无需修复`；
     - 任务与 BUG 详情头部最多平铺 `1 个主动作 + 1 个高频次动作`，将 `编辑`、`删除`、`认领`、`标记完成`、`反馈方案不足`、`检查更新` 等低频或管理项收口至详情头部 `···` 菜单；消除进行中任务详情头与下方空闲提示条/离线告警横幅的重复按钮。
   - **子页与空闲提示降噪**：
     - **「方案 → 挑刺与校验」**：按左侧选中项精确分流动作（「方案挑刺」仅留 `标为通过` / `重新挑刺`，「规范校验」仅留 `重新校验`）；
     - **「需求 → 变更记录」**：头部仅保留最紧迫的 1～2 个动作，次要动作收进子页 `···`；
     - **终端空闲提示条**：仅保留 `查看终端` 与 `× 忽略` 两个动作，移除在提示条中内嵌的冗余快捷投递按钮。
3. **细分阶段会话复用（`<slot>:<sub_stage>`，15 个业务子阶段全覆盖）**：
   - 在 `crates/arbiter-swarm/src/flow.rs` 中将阶段会话标记（`phase_tag` / `stage_tags`）由粗粒度 3 槽位升级为细粒度 **`<slot>:<sub_stage>`**：
     - `StageSlot::from_tag(tag)` 必须兼容识别 `<slot>:<sub_stage>` 前缀并映射到对应能力槽位（仍严格对 `code_review:<change_key>` 返回 `None` 维持隔离）；
     - 完整纳入 15 个细分 `phase_tag`：`planning:discovery`、`planning:proposal`、`planning:amend_explore`、`planning:amend`、`planning:plan`（由规划方案、增量重算与按挑刺修订共享复用）、`planning:overall-design`、`planning:design`、`planning:specs`、`planning:tasks`、`planning:test-plan`、`planning:bug_triage`、`planning:bug_design`、`critic:design`、`code_review:<change_key>`、`implement:apply`、`implement:bug_fix`；
   - **复用命中、标题解耦与升级前既有在线 `ReusePhase` 终端边界及恢复路径**：复用匹配仅判定当前活跃存活终端的精确 `phase_tag == target_phase_tag`（与用户自定义重命名的会话标题 `custom_title` 彻底解耦）；对升级前遗留仅带粗粒度标签（无 `:sub_stage` 后缀）的历史终端忽略新细分阶段自动复用，由当前子阶段首跑新建准确标签会话后开始稳定复用（两段式变更中弹窗显式预选原在线探索会话时优先级高于阶段复用策略）。同时明确：**当 `resolve_stage_dispatch_pure` 对已带有 `<slot>:<sub_stage>` 的存活在线终端命中 `ReusePhase` 时，设计上按既定策略直接复用该既有在线 `arbiter-pty-host` 进程（不强制杀死、重建或热改已运行子进程的命令行启动参数）**；因此若该在线终端系升级前以旧 `-s workspace-write` 启动的 Codex 进程，继续复用它仍会停留在旧工作区沙箱内并触发 `arbiter-ctl` IPC `EPERM`。标准恢复路径严格区分两态：① **未显式授权前**（存量 `codex.toml` 保留 `workspace-write`）：即便关闭该旧在线 Codex 终端后经看板 `SpawnNew` 或 Sessions 按原 `session_id` `resume` 重开，新进程**仍按保留配置使用 `-a never -s workspace-write`**，不自动解除旧沙箱；② **显式授权并重载后**：存量用户须先在「设置 → Agent 与协同」（或直接编辑 `codex.toml`）显式授权保存新参数（如 `["-a", "never", "-s", "danger-full-access"]`）并完成 `reload_providers()` 重载，再关闭该旧在线 Codex 终端并二选一重开——经看板对应阶段操作/切换目标终端胶囊触发 `SpawnNew`，或到 Sessions 会话列表按原 `session_id` 恢复（由 `build_launch_command_with_model` 在 `resume <session_id>` 前注入已授权参数）——新进程才应用已授权参数解除旧沙箱并恢复 `arbiter-ctl` IPC。
4. **待拍板探索上下文持久化闭环与状态条去重（v6，`flow.rs`、`state.rs`、`board/*.rs`）**：
   - **持久化模型**：在 `crates/arbiter-swarm/src/flow.rs` 的 `FlowRuntimeOverlay` 新增 `#[serde(default)] pub pending_amend_explore: Option<PendingAmendExplore>`，落盘基线 `proposal.md` 内容 SHA-256 指纹、探索摘要文件路径、原探索会话标识（`agent_name` / `session_id`）、关联 BUG IDs 及状态条折起标记 `banner_dismissed`；工作区加载或重启后自动恢复未消费探索上下文，并在 `proposal.md` 摘要指纹/版本号已前进消费时自动清理。
   - **运行态与就绪态状态条收敛**：触发影响探索期间，主按钮禁用（`处理中...`），需求状态条呈现 `影响探索中 · @agent（运行中）`；原探索目标回归空闲且摘要文件存在未被消费时，切换为 `探索结论已就绪 · @agent`，状态条仅提供点击聚焦跳转原探索终端与右侧 `×` 关闭图标（关闭仅设 `banner_dismissed = true` 隐藏状态条，严禁销毁底层 `pending_amend_explore` 状态，也不在横幅内堆砌多余动作按钮），顶栏主按钮同步稳定为 `拍板更新`；
   - **弹窗预选、显式放弃与消费清场**：在存在未消费探索上下文时点「拍板更新」或「发起变更」打开弹窗，自动切换 `修订需求`（主按钮 `拍板更新`）、回填摘要路径/内容并预选原在线探索会话与关联 BUG，同时在弹窗内提供显式的 `放弃本轮探索` 清理入口；完成需求更新或点击 `放弃本轮探索` 后立即清空 `pending_amend_explore` 并恢复顶栏 `发起变更`。
5. **需求与方案冗余漂移横幅清理及开发页单横幅互斥（v6，`board/req_view.rs`、`design_view.rs`、`tasks_view.rs`）**：
   - **需求页（`req_view.rs:326-338`）**：移除「需求 → 提案」页基于本地基线差异弹出的黄色漂移横幅（`has_local_drift`），改为仅在「变更记录」二级子 Tab 显示轻量小红点提示，且提案详情顶部版本/基线标签支持点击直达「变更记录」；「需求 → 提案」顶部仅当协同模式 Git 远端存在真实可拉取新提交（`can_safe_pull` / `has_remote_update`）时保留外部更新提示横幅；
   - **方案页（`design_view.rs:426-439`）**：移除与顶栏主 CTA「增量同步」重义冗余的 `design-proposal-drift-banner` 黄色横幅，仅在副栏保留轻量状态指示点与提示；
   - **开发页（`tasks_view.rs:1943-1961`）**：将 `dispatch_bar_el` 计算提前至 `drift_banner_el` 判定之前，并在 `drift_banner_el` 渲染条件补充 `&& dispatch_bar_el.is_none()`；v8 引入外部审查关闭提示横幅 `external_review_off_banner_el` 后，严格按 **`dispatch_bar_el > drift_banner_el > external_review_off_banner_el`** 单槽互斥优先级展示，确保开发页顶部最多同时显示 1 条横幅。
6. **外部独立代码审查默认开启、彻底取消编码会话内自审、后端防自审硬拦截与提前勾选自动回退补派发（v8，`crates/arbiter-swarm/src/{flow.rs,hub.rs}`、`crates/arbiter-plugin/src/openspec.rs`、`crates/arbiter-app/src/{board/tasks_view.rs,board/mod.rs,state.rs}`）**：
   - **工作区默认开启与存量显式关闭保留（`flow.rs`、`board/mod.rs`、`state.rs`）**：将 `WorkspaceFlowConfig.external_code_review` 改为 `#[serde(default = "default_true_bool")]` 且 `Default::default()` 为 `true`（序列化不加 `skip_serializing_if`），保留看板 `···` 菜单与开发页开关；存量已显式持久化 `"external_code_review": false` 的工作区反序列化保留 `false`、绝不静默覆写。
   - **开发页关闭态明确提示、一键开启与文案对齐（`tasks_view.rs`）**：当 `!cfg.external_code_review` 时，按上述单横幅优先级渲染清晰提示横幅（`tasks-external-review-disabled-banner`，提示当前已关闭外部独立代码审查，右侧提供「一键开启」按钮调用 `toggle_external_code_review`；若被活跃派发或漂移横幅占槽，副栏切换芯片/开关保持清晰关闭态警示）；同步将任务属性卡默认审查文案 `"内部自审"` 替换为 `"待人工审查 / 手动派发"`。
   - **全态彻底取消编码会话内自审（`openspec.rs`、`hub.rs`）**：无论 `external_code_review` 开启或关闭，一律从 `prepare_openspec_parallel_apply_dispatch_ex`（默认 wrapper `prepare_openspec_parallel_apply_dispatch` 同步默认传 `true`）、`prepare_openspec_task_dispatch` 与 `flow_dispatch_group` 编码提示词中**彻底删除**主 Agent/内置 Subagent 自拉“独立只读 Reviewer Subagent”自审与编码侧手改 `[x]` 指导。编码会话严格仅执行代码实现与编译/静态校验（默认跳过测试），完成后统一执行 `arbiter-ctl spec submit <task-key> "改动与校验摘要"`：开启外部审查时自动提交并派发/后台拉起 `code_review:<change_key>` 独立代码审查会话审批后勾选 `[x]`；显式关闭外部审查时任务转入 `Review` 态交由人工审查或后续在看板手动点击「派发独立审查」。
   - **后端终端令牌生命周期、保密隔离与防作者自审硬拦截（`arbiter-swarm`、`arbiter-ctl`、`hub.rs`；严禁改动 `HostTerminalMeta`）**：仅校验工作区共享 `self.ipc_token` 与客户端自报 `env.from_agent` 无法证明请求源自合规独立审查终端；而将明文/哈希写入 `HostTerminalMeta` 又会随 `arbiter-pty-host` `ClientMessage::ListTerminals` 全量返回暴露给已连接客户端，且 `attach_hosted` 仅重连既有进程而不重建或改写子进程环境。改为建立以下保密与三类终端兼容闭环：
     - **零 `ListTerminals` 暴露的私有哈希注册表**：严禁将 `caller_token` 或其哈希写入 `HostTerminalMeta` 及 `ipc-active.json`。由 `hub.rs` 通过 `atomic_write_bytes`（`0o600`）维护独立私有注册表 `<arbiter_home>/run/terminal-caller-tokens.json`（位于运行期目录且排除于同步白名单），按 `host_terminal_id: Uuid` 仅持久化 `{ workspace_id, agent_name, caller_token_hash, created_at_unix }`（单向 SHA-256 摘要，磁盘与内存均不保存明文）；非托管本地终端仅在内存 `ManagedTerminal.caller_token_hash: Option<String>` 持有摘要。`IpcRequestEnvelope`（`crates/arbiter-swarm/src/protocol.rs`）新增 `caller_token: Option<String>`，`arbiter-ctl` 自动读取 `ARBITER_TERMINAL_TOKEN` 随包上送（`SpecApprove` 与 `TaskUpdate { status: Done }`）。
     - **新拉起 / 同进程重连 / 无令牌存量终端三态处理**：
       - **新拉起（`spawn`）**：生成高熵随机 `ARBITER_TERMINAL_TOKEN` 仅注入该子进程 `launch.env`，将 SHA-256 摘要写入 `ManagedTerminal.caller_token_hash`，托管模式同步持久化到 `terminal-caller-tokens.json`；
       - **同一进程重连（`attach_hosted` 命中注册表）**：`attach_hosted` 绝不重新生成令牌或试图修改运行中子进程环境，而是按 `host_terminal_id` 并校验 `workspace_id` 一致从 `terminal-caller-tokens.json` 恢复原 `caller_token_hash`（并自动清理 `ListTerminals` 已不存在及 `kill_terminal`/退出终端的过期条目），确保桌面重启前后既有审查终端的 `arbiter-ctl` 携原 `ARBITER_TERMINAL_TOKEN` 经恒定时间比对 `sha256(incoming) == caller_token_hash` 照常审批；
       - **升级前无令牌存量托管终端（`attach_hosted` 未命中注册表）**：恢复 `caller_token_hash = None`。IPC 审批坚持 **Fail-Closed**（绝不放行 `caller_token: None` 审批，防止同工作区其他终端 `unset ARBITER_TERMINAL_TOKEN` 冒充旧审查员），返回明确诊断提示；同时 `is_compliant_code_review_terminal` 强制校验 `term.has_caller_token()`，新派发/自动补派发自动绕开无令牌旧终端并静默拉起/转交带令牌的新 `code_review:<skey>` 终端，进行中的旧审查亦可由看板用户点击「审查通过」（`DesktopHuman`）或「派发审查」转交收口（非审批类普通 IPC 沿用 `env.auth_token == self.ipc_token` 兼容）。
     - **强类型调用入口与校验矩阵**：提取 `flow_approve_task_checked(workspace_id, key, caller: ApprovalCaller, note)`，`ApprovalCaller` 严格区分 `DesktopHuman(&str)`（仅看板人工点击/裁决直调）与 `IpcTerminal { claimed_agent: &str, caller_token: Option<&str> }`（全 IPC 审批路径强制使用）。对 `IpcTerminal`，无论 `cfg.external_code_review` 为 `true` 或 `false`，**一律显式拒绝人类保留名（`user`/`human`，含大小写）及空/`agent`/`unknown`**；校验 `caller_token` 必传且 `sha256` 在目标 `env.workspace_id` 在线终端中唯一匹配、`claimed_agent == verified_term.agent_name`、不等于 `task.assignee` 且不等于最近一次 `submitted` 事件 `actor`；开启态额外要求 `verified_term.provider_id != "shell" && is_code_review_phase_tag(verified_term.phase_tag().as_deref(), &skey)`。
   - **提前手改 `[x]` 回退与正常 `spec submit` 持久化五态补派状态机与两阶段提交门控（`hub.rs`、`flow.rs`、`state.rs`）**：针对 `inboxes.json`（`hub.rs:2320-2329`）与 `FlowRuntimeOverlay`（`hub.rs:6687-6697`）独立落盘可能出现的“加载后对账前后台调度抢跑消费（`hub.rs:265`、`9719-9732`、`2225`、`2278`）”及“`Delivered` 写盘与撤回保存双失败后被普通 `save_inboxes_disk_locked`（`hub.rs:9555-9579`）抹除唯一审查包”风险，建立两阶段提交门控、可确认提交与恢复对账契约：
     - **持久化关联键与未提交门控字段（`FlowTask` + `PendingMessage`）**：在 `FlowTask`（`crates/arbiter-swarm/src/flow.rs`）持久化 `#[serde(default)]` 字段 `review_dispatch_state: ReviewDispatchState`（`Idle` / `Queued` / `InFlight` / `Delivered` / `Failed`）、`active_review_dispatch_id: Option<String>`、`review_dispatch_actor: Option<String>`、`review_dispatch_note: Option<String>`（兼容保留 `review_delivered: bool`，冷加载 `review_delivered == true && review_dispatch_state == Idle` 归一化为 `Delivered`）。同时在 `PendingMessage`（`crates/arbiter-swarm/src/hub.rs:59`，随 `PersistedWorkspaceInbox` 落盘 `inboxes.json`）新增 `#[serde(default)] pub review_dispatch_id: Option<String>` 与 `#[serde(default)] pub pending_overlay_commit: bool`（普通消息默认 `false`）；`PendingCodeReviewRequest` 携带同一 `dispatch_id: String`。
     - **后台调度与加载门控（根治冷启动对账前及写错期间抢跑或误丢）**：后台投递调度循环（`hub.rs:732-740`）及强制/冷却投递入口（`hub.rs:2180-2205`）将 `message.pending_overlay_commit == true` 视为**未提交保留门控**（与 `submission_uncertain` 同级，不可被出队、不可被 `forced_deliveries` 抢跑消费、不可写入 PTY）；`load_inboxes_disk`（`hub.rs:9708`）同步将含 `pending_overlay_commit == true` 的队列纳入保留判定（不随失活终端静默丢弃），交由后续对账显式处理。
     - **意图先确认落盘再改回 `[ ]`（禁用 `save_overlay_disk`）**：所有补派状态流转必须调用返回 `Result<()>` 的 **`Self::write_overlay_disk`**（`hub.rs:5117`），严禁调用吞错的 `Self::save_overlay_disk`（`hub.rs:5108`）。`sync_and_get_flow_tasks_if_seq` / `flow_sync_design` 与 `flow_submit_task_with_outcome` 经 `plan_or_reuse_code_review_dispatch_locked` 规划 `Queued` + `dispatch_id` 后，先执行 `Self::write_overlay_disk(...)` 且确认返回 `Ok(())` 才提交内存 `overlay`、入队 `pending_code_reviews` 并写回 `tasks.md` `[x] -> [ ]`；写盘失败则回滚内存变更、不入队并保留 `[x]`。
     - **三阶段提交与双写/撤回失败保包补偿（`flow_deliver_code_review`）**：
       1. **Phase 1（准备 `inboxes.json`）**：在同一 `self.workspaces` 锁内调用 `deliver_or_enqueue_checked_locked(..., review_dispatch_id = Some(did), pending_overlay_commit = true)`——入队前跨 `ws.inboxes`/`ws.in_flight` 按 `review_dispatch_id` 判重，推入后校验 `Self::save_inboxes_disk_locked == true`（返回 `false` 立即 `pop_back` 回滚队列与 `forced_deliveries` 并返回 `Err`）。
       2. **Phase 2（提交 `overlay` `Delivered`）**：仍在同一锁内更新 `FlowTask` 为 `Delivered`、`review_delivered = true`、`reviewer = Some(target_clean)` 并调用 `Self::write_overlay_disk(...) -> Result<()>`。
       3. **Phase 3（仅 `Delivered` 落盘成功后解锁投递）**：仅当 `write_overlay_disk` 返回 `Ok(())`，将 `ws.inboxes[target_clean]` 中匹配 `did` 的 `PendingMessage.pending_overlay_commit` 置为 `false` 并刷新 `save_inboxes_disk_locked`，此时后台调度方可出队投递（即使 Phase 3 写盘前进程崩溃，`overlay` 已为 `Delivered`，重启对账识别后置 `false` 放行）。
       4. **Phase 2 失败补偿（严禁丢失内存消息且严禁伪造内存 `Delivered`）**：若 Phase 1 成功但 Phase 2 `write_overlay_disk` 返回 `Err`，在释放锁前尝试按 `did` 从 `ws.inboxes[target_clean]` 撤回刚入队消息并重存 `save_inboxes_disk_locked`：若撤回写盘成功（`true`），回滚内存 `overlay`（保持 `InFlight`）返回 `Err` 交外层 `flow_mark_review_undelivered` 落盘 `Failed`；若撤回写盘亦失败（`false`），**立即将原 `PendingMessage`（保持 `review_dispatch_id = Some(did)` 与 `pending_overlay_commit = true`）原样放回内存 `ws.inboxes[target_clean]`**，同时**绝不将内存 `overlay` 标为 `Delivered`（亦不标 `Failed`）**，保持 `overlay` 处于 `InFlight` + `active_review_dispatch_id = Some(did)`、置位 **`ws.needs_review_commit_reconcile = true` 与 `any_review_commit_reconcile_pending = true`** 并返回专用结果 `ReviewDeliveryOutcome::DeferredCommitRetry`（调用方不调 `flow_mark_review_undelivered`）。由此确保后续任何普通 `save_inboxes_disk_locked`（`hub.rs:9555-9579`）重存快照时 `ws.inboxes` 仍含该包绝不抹除或删空，后台调度因 `pending_overlay_commit == true` 绝不抢跑消费，并发操作复用 `did` 不重投，无需重启即由常驻主循环自动对账重试 `write_overlay_disk(Delivered)` 后置 `pending_overlay_commit = false` 单次放行。
     - **冷启动恢复与常驻自动对账引擎（`state.rs:4539` → `process_pending_code_reviews` `state.rs:17322` → `hub.reconcile_pending_review_commits()`）**：
       - **工作区待对账标志与失败退避**：为工作区增设 `ws.needs_review_commit_reconcile: bool` + `ws.last_review_reconcile_at: Option<Instant>`，并在 `SwarmHub` 增设无锁快速路径原子标志 `any_review_commit_reconcile_pending: AtomicBool`（稳态无锁零开销）。凡遇以下任一情形即置两级标志为 `true`：① 冷启动 `load_inboxes_disk` 载入含 `pending_overlay_commit == true` 的队列或工作区首次加载需扫描持久化 `Queued`/`InFlight`；② `flow_deliver_code_review` 返回 `DeferredCommitRetry`；③ 任一轮对账中仍有 `write_overlay_disk` 或清盘 `save_inboxes_disk_locked` 失败。
       - **常驻周期自动触发（无需重启、无需手工调用）**：在既有常驻主循环每次调用的 `process_pending_code_reviews(cx)`（`state.rs:4539` → `state.rs:17322`）入口顶部、`self.hub.take_pending_code_reviews()` 之前，调用 **`self.hub.reconcile_pending_review_commits()`**（快速路径检查 `any_review_commit_reconcile_pending` 为 `false` 直接返回；对 `ws.needs_review_commit_reconcile == true` 的工作区若上轮失败则按 `>= 1s` 退避续触发）。只要本轮仍有写盘失败或未解锁条目，即**保持 `needs_review_commit_reconcile = true` 与 `any_review_commit_reconcile_pending = true`**，待下个满 1s 常驻周期自动重试原 `did` 直至全部成功放行方清零标志。
       - **对账分流与孤儿改派写盘顺序反转（先持久 `Queued(new_did)`，再删 `old_did`）**：由于未提交包携带 `pending_overlay_commit = true`，`load_inboxes_disk` 释放锁后（`hub.rs:9719-9732`）即使后台调度器（`hub.rs:265`）已运行，调度器也会在 `hub.rs:732-740` 跳过该消息直至对账完成：
         - **存活审查终端命中 `msg.review_dispatch_id == Some(did)`**：若 `overlay` 已为 `Delivered` 直接置 `pending_overlay_commit = false` + `save_inboxes_disk_locked` 放行；若 `overlay` 仍为 `Queued`/`InFlight`（Phase 1 与 Phase 2 之间崩溃或 `DeferredCommitRetry`），调用 `write_overlay_disk` 重试提交原 `did` 的 `Delivered` + `review_delivered = true`，**仅在写盘 `Ok(())` 后**置 `pending_overlay_commit = false` + `save_inboxes_disk_locked` 放行（写盘仍失败则维持 `pending_overlay_commit = true` + `InFlight` + `needs_review_commit_reconcile = true` 等待下个常驻周期自动续触发）。
         - **失活孤儿队列命中 `PendingMessage { review_dispatch_id: Some(old_did), pending_overlay_commit: true }`（无论 `overlay` 此时为 `Queued`/`InFlight` 还是 Phase 2 已写入 `Delivered`）**：**严禁先删 `old_did` 再写 `Queued`**！必须先分配 `new_did`、将 `FlowTask` 置为 `Queued` + `review_delivered = false` + `reviewer = None` + `active_review_dispatch_id = Some(new_did)` 并**先执行 `Self::write_overlay_disk(...) -> Result<()>` 确认返回 `Ok(())`**（若失败或此前退出，**完整保留 `ws.inboxes[dead_agent]` 中的 `old_did` 原包**并保持 `needs_review_commit_reconcile = true`，绝不形成“仅剩 `Delivered` 且无包”的丢包态）；**仅当 Step A `write_overlay_disk(Queued, new_did)` 返回 `Ok(())` 后**，再执行 Step B 从 `ws.inboxes[dead_agent]` 移除 `old_did`、调用 `save_inboxes_disk_locked` 并压入 `PendingCodeReviewRequest(new_did)` 派发给新存活审查终端（若 Step A 后、Step B 完成前崩溃，下轮对账识别 `overlay` 已为 `Queued(new_did) != old_did` 直接清理过时 `old_did` 并按 `new_did` 单次续派）。
         - **陈旧清理与早崩重建**：任务已打回重开导致 `did` 失效时清盘移除陈旧未提交条目；早于 `inboxes.json` 写入崩溃的持久化 `Queued`/`InFlight` 则保留原 `did` 重建交接包并去重入队。
       - **单次出队与失败可控重试**：`take_pending_code_reviews` 出队原子将 `Queued -> InFlight` 并 `write_overlay_disk`；`flow_deliver_code_review` 校验 `change_key`、`InFlight` 与 `dispatch_id` 仅单次执行三阶段提交；`flow_mark_review_undelivered` 校验 `dispatch_id` 后经 `write_overlay_disk` 落盘 `Failed` + `review_delivered = false`（不随重启或轮询自动重投，仅接受显式 `spec submit` 或看板「派发审查」从 `Failed -> Queued` 分配新 `dispatch_id` 重试）。

#### 4.2.8 OpenSpec 需求文档终态整体融合生成与修订规范（`crates/arbiter-plugin/src/openspec.rs`，v4/v5）
- 在生成与增量修订 `proposal.md` 提示词模板（`build_proposal_prompt` / `build_amend_prompt` 等）中明确区分「首次立项定稿」与「后续需求修订」并注入强制规范——**终态整体融合（Single Cohesive PRD）**：
  - 当需求文档已有既有内容进行增量修订时，必须以当前需求唯一终态真相源对正文进行整体融通改写，保持单一 `# 需求标题`、连贯的业务模块章节与一张统一的 `## 验收标准` 完整表格；
  - 被推翻或调整的旧条款必须**原地改写或直接删除**，不得残留对比旧版调整过程的补丁式措辞；**严禁**在正文、标题、能力列表或验收标准中夹带版本补丁标签（如 `[v4]`/`v5 新增`）或内部探索代号，版本演进历史严格收口至文末唯一的 `## 变更记录` 表格。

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
       - **复制行合并模式 `CopyLineJoinMode { Raw, Smart }`**：保留 `extract_grid_text` 默认走 `Raw`（供列选区、旁聊上下文摘录及「原样复制」使用）；`Smart` 模式在 `WRAPLINE` 正常拼接之外，对未带 `WRAPLINE` 但明显属于 TUI（Ink/Ratatui/Bubbletea）自然语言词折行的相邻行执行智能合并（v4 升级语义）：
        1. 剥离续行缩进后，**列表项内部软折行正常合并**（如 `- 第一条...` 后紧接同段缩进折行续行应合并为完整列表项；仅在下一行本身开启**新的**列表项/标题/引用/复选框/代码块围栏/表格框线/命令提示符/Diff 行前保留换行）；
        2. **以排版词宽语义判定软折行**（弃用固定硬编码列宽门槛）：结合当前终端网格参考右边界与「当前行尾部剩余列宽 < 下一行首个不可拆单词块显示宽度（含前导空白/短词越界测算）」识别 Ink/Ratatui 因词长触边产生的提前换行，同时兼顾长段落参考宽度；
        3. **放宽标点与括号断行、收窄特殊符号误伤**：仅句号/问号/感叹号等明确强终结符且明显未贴近折行右边界时保留换行；取消对普通逗号/冒号/括号/引语行尾行的保守硬断开；`>` / `|` / `@` / `<` 仅在真实命中 Markdown 引用块、Markdown 表格分隔、日志/Diff 标记或终端命令提示符上下文时触发断行，避免正文内含上述字符被误折断；
        4. **中英词边界单空格规则**：相邻行拼接处若两端均为 CJK/全角字符则直接无缝拼接；若涉及 ASCII 单词且原始折行处于词边界（一侧英文词尾、另一侧为中文或另一英文词首），保留/补足**单个空格**（如 `使用 Codex 模型` 复制后保持清晰词距，而英文连字符/明确无空格半词按原逻辑处理）。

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
- **行级 `ShapedLine` 缓存与网格列对齐整形（v3 收紧上限、主动清理与 CJK 合并整形）**：为 `TerminalView` 维护按 `(row_content_hash, font_family, font_size_bits, line_height_bits, theme_id, min_contrast_bits)` 索引的 LRU 行级整形缓存（**v3 将单终端缓存上限由 2,048 行收紧至合理范围如 `256~512` 行，并在终端隐藏或切换工作区时主动调用 `clear()` 释放非可见终端行缓存**），仅重算内容或字体/主题变化的行，避免 120Hz 刷屏时每帧重复调用 `window.text_system().shape_line`。在 `prepare_row` 整形阶段：对纯 ASCII 且无图形字符、无零宽后缀的 Span 走 O(1) 整段 `shape_line` 快路径；其余含非 ASCII / 宽字符 / 零宽后缀 / 图形字符的 Span 遍历 `col in span.start_col..(span.start_col + span.col_len).min(row.cells.len())`，跳过 `width == 0` 占位格，将 Box-Drawing/Block Elements 收入 `graphics`，连续单宽无后缀 ASCII 合并整形，**对相邻同样式且无特殊组合后缀的非 ASCII/CJK 字符整段合并整形并按实际 `col * cell_w` 锚定定位（以等宽步进/同宽分段或 `force_width` 保证每列对齐 `origin.x + col * cell_w`，仅含 ZWJ/变音符组合后缀的单格独立整形）**，既根治 CJK 回退字体步进窄于 `2 * cell_w` 引发的跨 Span/光标/IME 预编辑空白与鼠标点击/框选列错位，又消除逐字生成大量 `ShapedLine` 实例造成的内存膨胀。
- **WCAG Minimum Contrast 校正**：当开启 `min_contrast > 1.0`（默认 `3.0`）且 `fg != bg` 时，计算相对亮度对比度 `(L1 + 0.05) / (L2 + 0.05)`；若低于阈值则沿感知亮度方向自动提亮或压暗前景色直到达标（保留色相）。
- **下划线全样式与真反色光标**：绘制单线/双线/波浪线（正弦折线 path）/点线/虚线及 SGR 58 独立下划线色；`Block` 光标按 `cursor_bg` 填充实体块并用反色（`theme.bg`）重绘光标下的字符，支持 `Block/Beam/Underline` 样式切换与光标闪烁开关。
- **字体族、主题与原生手感**：
  - `TerminalPrefsConfig`（`~/.arbiter/terminal.json`，全 `#[serde(default)]`）扩展：`font_family`（默认自动选 `"Menlo"` / `"JetBrains Mono"` 等本机可用等宽字体）、`fallback_fonts`（Nerd Font / CJK 回退链表）、`line_height_scale`（默认 `1.45`）、`ligatures: bool`（默认 `false`）、`theme_id: String`（内置 `arbiter-dark`、`catppuccin-mocha`、`tokyo-night`、`one-dark`、`github-light`、`catppuccin-latte` 及 `"system-auto"`）、`min_contrast: f32`、`cursor_style`、`cursor_blink`、`option_as_meta: OptionAsMeta { None, Left, Both }`、`copy_on_select: bool`、`smart_copy_unwrap: bool`（默认 `true`）、`scroll_on_keystroke: bool`、`shell_integration: bool`、`confirm_close_active: bool`、`dim_inactive_panes: bool`、`word_separators: String`、`triggers: Vec<TerminalTriggerRule>`。
  - Box-Drawing（`U+2500..=U+257F`）与 Block Elements（`U+2580..=U+259F`）使用像素级对齐几何矩形/线段直绘，消除行间 1px 缝隙。
  - 交互安全：`Option+拖拽` 启用矩形列选区；默认 `⌘C`（非 macOS `Ctrl+Shift+C`）、`copy_on_select` 与右键「复制」遵循 `smart_copy_unwrap`，终端右键菜单新增「原样复制（保留换行）」并配独立快捷键 `⌘⇧C`（非 macOS `Ctrl+Alt+C`）始终走 `CopyLineJoinMode::Raw`；**v9 终端剪贴板图片粘贴全面回归原生终端协议（`terminal_view.rs` `paste_from_clipboard` / `on_key_down` / `on_drop`）**：
    1. **彻底移除终端私自写盘插路径行为**：停止终端粘贴剪贴板图片时调用 `save_clipboard_image_to_disk` 将图片写入 `~/.arbiter/clipboard/paste-*.png` 并向输入框注入文件路径文本的行为（同步清理 `cleanup_old_clipboard_files` 终端路径），全程零新增配置与操作步骤（仅保留 `state.rs` 任务简报 Markdown 编辑器独立的图片粘贴能力）；
    2. **空 Bracketed Paste、原生热键与普通 `shell` 零副作用分流**：
       - **支持空 Bracketed Paste 的 AI CLI 组（`hermes`、`opencode`、`qwen`）**：当 `?2004h` Bracketed Paste 开启且**确认剪贴板包含图片**时发送标准空 Bracketed Paste 序列（`\x1b[200~\x1b[201~`）；仅当 `?2004h` 关闭且**确认剪贴板包含图片**时回退发送原生图片粘贴热键（macOS/Linux `0x16`、Windows `\x1bv`）；
       - **无读图能力的普通 `shell`（`provider_id == "shell"`）**：仅在 `?2004h` 开启且确认剪贴板含图片时发送无副作用的 `\x1b[200~\x1b[201~`（兼容壳内手启 AI CLI）；当 **`?2004h` 关闭（`?2004l`）时**，无论纯图片还是空剪贴板，一律执行**纯空操作（发送 0 字节，严禁回退发送 `0x16`/`\x1bv`）**，防止触发 Bash Readline `Ctrl+V`（`quoted-insert`）导致后续按键（如 `Enter`→`^M`、`Tab`→`^I`）被按字面插入；
       - **其余 12 款保留内置 Agent（`agy`/`claude`/`codex`/`cursor-agent`/`grok`/`copilot`/`kimi`/`cline`/`pi`/`codebuddy`/`qodercli`/`mimo`）及自定义非 `shell` Agent**：确认剪贴板含图片时发送系统原生图片粘贴热键（macOS/Linux `0x16` `Ctrl+V`、Windows `\x1bv` `Alt+V`）触发 CLI 原生读图；
    3. **macOS 截图剪贴板空读统一先探图兜底与空剪贴板 0 字节保护**：当桌面框架在 macOS 未解出文本与路径条目时，首先不误落盘；随后对**全部会话类型（含开启 `?2004h` 的 `hermes`/`opencode`/`qwen`、普通 `shell` 与热键组）统一强制先行探测系统原生剪贴板 `system_clipboard_has_image()`**，仅在明确返回包含图像时才按上述分支发送 `\x1b[200~\x1b[201~` 或 `0x16`/`\x1bv`（普通 `shell` 在 `?2004l` 即使返回包含图像仍发 0 字节）；若探测返回 `false`（确认真实空剪贴板，或无可粘贴文本/图像内容），则**全部分支（含 `?2004h` 下的 `hermes`/`opencode`/`qwen`）一律发送 0 字节并无副作用返回**，彻底消除真·空剪贴板发送冗余序列、误弹无图错误或污染下一次按键的风险；
    4. **文件复制与拖拽分区处理**：Finder/资源管理器复制纯图片文件后按 `⌘V` 时，对支持通过系统剪贴板直接读取文件图像的 Agent（`hermes`、`kimi`、`grok`、`agy`）同样走上述原生图片触发信号直接挂载图片芯片，其余场景与非图片文件保持格式化路径粘贴；`on_drop` 文件拖拽落入终端（未经过系统剪贴板）始终保持格式化路径粘贴；
    5. **物理快捷键直通与 Hermes Kitty 兼容**：物理 `Ctrl+V` / `Alt+V` 保持原生直通，并在 `hermes` 开启 Kitty 键盘协议时保障无额外修饰键的 `Ctrl+V` 绕过 CSI u 直接发送单字节 `0x16`，确保 Classic 与 Ink 双 TUI 形态稳定识图；远程 SSH 会话受限于本机剪贴板服务边界，继续通过拖拽图片文件或输入远端路径传图；
    非 `bracketed_paste` 下粘贴含 `\n` 的多行文本时弹出防误执行确认框（显示待粘贴行预览）；当 `display_offset > 0` 回看历史时，任何流式输出严禁改变 `display_offset`（严格锁死视口）；关闭终端前若 `has_active_children()` 为真且开启 `confirm_close_active` 则弹窗确认；多窗格下非聚焦窗格叠加轻量半透明遮罩（`opacity 0.12`），开启广播输入时外框强制渲染 `2px` 醒目红框并在顶栏/pane 顶部显示「广播输入中」警示条。

---

### 4.4 Wave 3：资源库 6 页签深度对标 Magpie、外科同步与纯文件记忆引擎（`crates/arbiter-library`）

#### 4.4.1 外科同步引擎、仅保留指令、本机扫描导入与按需刷新
- **仅保留「指令」暂移除「规则」（v3）**：资源库第 1 页签精简命名为「指令（Instructions）」，UI、本机导入与同步入口暂时移除「规则（Rules）」按钮、表单与展示概念（磁盘既有 `library/rules/*.md` 物理文件与既有 CLI 兼容结构保持非破坏性留存，不作迁移删除）。
- **本机已有 Agent 配置一键扫描并导入（v3/v6/v9）**：新增本机扫描发现器 `scan_local_agent_configs()`，自动探测 `~/.claude/`、`~/.codex/`、`~/.gemini/config/`、`~/.grok/`、`~/.config/opencode/` 与 Hermes 主目录（经 `resolve_hermes_home_dir` 统一解析：`HERMES_HOME` > Windows `%LOCALAPPDATA%\hermes` / Unix `~/.hermes/`）下的现有指令文档、Skills 目录与 MCP Server 定义（移除裸 `~/.gemini/` 以免与已退役 `gemini` 混淆），并在 `read_mcp` 复用既有依赖 `serde-saphyr` 新增 `.yaml`/`.yml` 解析分支（安全处理空文档/Null，提取 `mcp_servers` 并兼容 `mcpServers` 映射至 `McpServer`）以完整导入 `hermes` 默认 `config.yaml` 与 `mcp.json`，在 UI 弹出扫描结果预览弹窗，支持按项勾选并一键导入至 `~/.arbiter/library/`。
- **登录 Shell 统一本机已安装 Agent 探测、退役 `gemini` 移除与 `Antigravity`/`Hermes` 路径校正（v6/v9，`arbiter-library/src/{scope.rs,agents.rs,mcp.rs,mcp/local_scan.rs}`、`library_view.rs`）**：
  - **统一登录 Shell `PATH` 探测**：`arbiter-library` 本机已安装 Agent 探测与「设置 → Agent 与协同」共享同一套完整登录 Shell（`login_shell_path`）可执行命令解析能力，消除桌面 GUI 进程因精简 `PATH` 导致的漏判盲区，资源库「仅已安装」筛选芯片直接基于该统一探测器判定；
  - **彻底移除已退役 `gemini` CLI 并统一 `hermes` 跨平台目录解析**：从资源库受管 Agent 档案与探测列表彻底移除 `gemini`；在 `arbiter-library/src/agents.rs` 建立唯一真相源目录解析函数 `resolve_hermes_home_dir(home)` 与 `hermes_home_path(file)`（严格优先级：`HERMES_HOME` 绝对/`~/` 路径 > Windows `#[cfg(windows)]` `%LOCALAPPDATA%\hermes`［缺失回退 `<home>\AppData\Local\hermes`］ > Unix `~/.hermes`），并统一接入 `scope.rs` 已安装探测、`agents.rs`（`Profile::target`/`rule_routes`/`skill_root`/`read_specs`/`NativeAdapter::for_context`）、`mcp.rs`（`hermes_mcp_json` 判定）及 `mcp/local_scan.rs` 本机配置扫描，确保探测、扫描导入与写回同步在 Windows 默认目录与自定义 `HERMES_HOME` 下闭环一致；
  - **`Antigravity (agy)` 探测与真实 CLI 路径校正**：`agy` 探测同时覆盖 `agy` 可执行二进制与 `~/.gemini/antigravity-cli/`、`~/.gemini/config/`、`~/.gemini/antigravity/` 数据目录；将 `arbiter-library/src/agents.rs` 中 `agy` 的指令、Skills 与 MCP 目标/探测路径校正为真实 Antigravity CLI 路径 `~/.gemini/config/`（如 `~/.gemini/config/AGENTS.md` / `~/.gemini/config/skills/` / `~/.gemini/config/mcp_config.json` / `~/.gemini/config/hooks.json`），当本机共存 IDE 目录 `~/.gemini/antigravity/` 时按目标兼容写入并纳入审计追踪。
- **取消 10s 常驻后台扫描，改为按需刷新（v3）**：彻底移除 `library_view.rs` 中每 10 秒全盘定时扫描全部项目的后台定时器；仅在打开资源库页签、执行显式导入/保存/同步/探测操作或应用窗口重新聚焦时按需触发增量刷新。
- **区分「受管写入目标（`write_target`）」与「宿主机外部实际读取者集合（`effective_readers`）」**（守住原有全覆盖与条件回退安全红线）：
  - 用户是否在 Arbiter 内设置 `provider.enabled = false`（`provider.rs:1621` 仅控制是否在 Arbiter UI 中隐藏启动项）**绝不能阻止用户在终端中直接启动宿主机已安装的外部 CLI**！同时，外部 CLI 往往不仅读单一固定路径，还存在**条件回退读取**——例如外部 OpenCode 会原生读取 `<proj>/AGENTS.md`，而**当 `<proj>/AGENTS.md` 不存在时，OpenCode 会自动回退读取 `<proj>/CLAUDE.md`**（见 `opencode.ai/docs/instructions#claude-md-fallback`）；`codex`、`hermes` 亦在外部终端直接读取 `<proj>/AGENTS.md`。
  - 每个内置 Agent 定义声明无条件自动读取路径 `auto_read_paths: Vec<PathPattern>` 与条件回退读取规则 `conditional_fallback_read_paths: Vec<(Condition, PathPattern)>`。系统通过探测宿主机已安装/受检外部 CLI 构建 **`HostInstalledOrDetectedReaders`**（明确忽略 `provider.enabled`），计算 `effective_readers(P, proj_dir, installed_clis)`。
  - **唯一合法写入与动态重判**：仅真独享路径或 `effective_readers(P) ⊆ targets(R)` 时允许写入物理文件 `P`；当因取消勾选、外部 CLI 安装变动或 `<proj>/AGENTS.md` 增删导致不再全覆盖时，立即从 `P` 撤出并分流真独享路径、转入 `IsolateViaSessionInject` 或触发 `SharedTargetScopeConflict`；保存与同步完成后 UI 明确逐 Agent 展示实际写入路径与成功/跳过/冲突状态。
- **保格式 AST / CST 级外科补丁器（严禁损毁注释与原缩进）**：
  - Markdown 类目标（`CLAUDE.md`、`AGENTS.md`、`GEMINI.md`）：仅原地替换 `<!-- arbiter:begin --> ... <!-- arbiter:end -->` 围栏块，围栏外用户内容字节零修改。
  - TOML 类目标（Codex `~/.codex/config.toml` 等）：使用 `toml_edit::DocumentMut` 在 AST 层仅插入/更新/移除受管表键（如 `[mcp_servers.<id>]`），100% 保留用户原有注释、空行与键序。
  - JSON / JSONC 类目标（`settings.json`、`mcp.json`、`opencode.json`、`hooks.json` 等）：**严禁使用 `serde_json::Value` 整文件重序列化**，统一基于 `jsonc-parser` CST 获取精确字节偏移范围执行局部文本 splice。
  - Hermes `config.yaml`（`$HERMES_HOME/config.yaml`，Unix 默认 `~/.hermes/config.yaml`，Windows 默认 `%LOCALAPPDATA%\hermes\config.yaml`）：若存在 `mcp.json` 则写入独立 `mcp.json`；写入默认 `config.yaml` 时使用缩进感知块级补丁器搭配 `# arbiter:begin` / `# arbiter:end` 原地替换，保持其余 YAML 注释与缩进逐字节无损（内部 YAML 数据解析与本机扫描读取统一收口至 `serde-saphyr`，清理冗余 `yaml-rust2`）。
- **幂等、快照备份与冲突检测**：
  - Apply 前对全部待改写目标计算新旧内容 SHA-256；与 `library_applied.json` 及磁盘一致则零写盘（100% 幂等）；实际写前备份至 `~/.arbiter/library/backups/<YYYYMMDD-HHMMSS>/`；遇到非受管同名 MCP Key 或 Skill 目录触发 `ConflictItem`（`Skip` / `BackupAndTakeover` / `Rename`）。

| Agent ID | 指令目标文件（全局 / 项目） | Skills 目录 | MCP 配置位置 | RTK `PreToolUse` Hook 目标 |
| :--- | :--- | :--- | :--- | :--- |
| `claude` | `~/.claude/CLAUDE.md` / `<proj>/CLAUDE.md`（无 `AGENTS.md` 时外部 OpenCode 会条件回退读取） | `~/.claude/skills/` / `<proj>/.claude/skills/` | `~/.claude.json` (`mcpServers`) / `<proj>/.mcp.json` | `~/.claude/settings.json` (`hooks.PreToolUse`) |
| `codex` | `~/.codex/AGENTS.md` / `<proj>/AGENTS.md` | `~/.codex/skills/` / `<proj>/.agents/skills/` | `~/.codex/config.toml` (`[mcp_servers.*]`) | `~/.codex/hooks.json` / 指令映射 |
| `agy` | `~/.gemini/config/AGENTS.md`（IDE 共存兼容 `~/.gemini/antigravity/rules/arbiter.md`）/ `<proj>/.agent/rules/arbiter.md` | `~/.gemini/config/skills/`（IDE 兼容 `~/.gemini/antigravity/skills/`）/ `<proj>/.agent/skills/` | `~/.gemini/config/mcp_config.json`（IDE 兼容 `~/.gemini/antigravity/mcp_config.json`） | `~/.gemini/config/hooks.json` / plugin hooks |
| `cursor-agent` | `~/.cursor/rules/arbiter.mdc` / `<proj>/.cursor/rules/` | `~/.cursor/skills/` / `<proj>/.cursor/skills/` | `~/.cursor/mcp.json` / `<proj>/.cursor/mcp.json` | `~/.cursor/hooks.json` |
| `opencode` | `~/.config/opencode/AGENTS.md` / `<proj>/.opencode/arbiter-rules.md`（真独享；原生亦读 `AGENTS.md`，无后者时回退读 `CLAUDE.md`） | `~/.config/opencode/skills/` | `~/.config/opencode/opencode.json` (`mcp`) | `~/.config/opencode/hooks/` 或 plugin 配置 |
| `mimo` | `~/.mimo/MIMO.md` / `<proj>/MIMO.md` | `~/.mimo/skills/` | `~/.mimo/mcp.json` (及 `settings.json`) | `~/.mimo/hooks.json` |
| `hermes` | `$HERMES_HOME/AGENTS.md`（Unix `~/.hermes/`，Win `%LOCALAPPDATA%\hermes\`）/ `<proj>/AGENTS.md` | `$HERMES_HOME/skills/` | `$HERMES_HOME/config.yaml` / `mcp.json` | `$HERMES_HOME/hooks.json` |

#### 4.4.2 零 SQLite、零 ONNX（A1）纯文件记忆引擎与全表单化蒸馏
1. **主存储格式（`~/.arbiter/library/memories/<scope>/<uuid>.md`）**：
   - `scope`：`global` | `project` | `agent`；`kind`：`profile` | `preference` | `rule` | `fact` | `reference` | `procedure` | `episode`。
   - 自动分流：`profile / preference / rule` 默认落 `global`；`fact / reference / procedure / episode` 默认落当前 `project`（带 `project_key`）。
   - 删除采用软删除标记 `deleted_at: Option<u64>`（Tombstone），并由 `_tombstones.json` 维护轻量级删除索引与安全 GC 水位线（Tidy 仅在安全水位超过 `deleted_at` 或显式清理时物理移除正文，同时推进 `tombstone_gc_before` 防离线设备重连复活已删条目）。
2. **MCP 4 工具契约表（`arbiter-ctl memory-mcp` stdio & 网关 `/mcp/arbiter/memory` 共用核心实现）**：

| 工具名 | `_meta` 展开标志 | 入参字段（字段名 \| 类型 \| 必填 \| 默认值 \| 说明） | 出参核心字段 |
| :--- | :--- | :--- | :--- |
| `memory_search` | `alwaysLoad: true` | `query: string`（否, 空列出最近）、`scope: "all"\|"global"\|"project"\|"agent"`（否, `"all"`）、`kind: string`（否）、`project: string`（否）、`tags: string[]`（否）、`limit: integer`（否, `10`） | `items: [{ id, scope, kind, tags, title, snippet, score, updated_at }]`、`mode: "bm25"` |
| `memory_save` | 按需发现 | `content: string`（是）、`kind: string`（是）、`scope: string`（否, 自动分流）、`project: string`（否）、`tags: string[]`（否）、`id: string`（否, 传入则更新） | `id`、`scope`、`path`、`created: bool` |
| `memory_forget` | 按需发现 | `id: string`（是）、`reason: string`（否） | `id`、`deleted_at` |
| `memory_context` | 按需发现 | `project: string`（否）、`agent: string`（否）、`budget_chars: integer`（否, `2000`） | `digest: string`、`included_ids: string[]` |

3. **Digest 编译与 A1 轻量纯词法/BM25 检索引擎**：
   - 会话启动时 `provider.rs` 调用 `compile_memory_digest(project_key, agent_id, budget_chars)` 将高优先级 `global` 规则/偏好与当前 `project` 核心事实编入会话系统提示上下文；
   - **A1 彻底移除 `tract-onnx`、`tokenizers` 与 `vectors.rs` 本地推理引擎**（消除 ~30–35 MB 安装包膨胀与 600 MB–1.2 GB 常驻内存）：`memory_search` 统一采用零依赖分词 + 多字段权重（标题/标签/正文）+ BM25 算法精确召回（固定返回 `mode: "bm25"`；后续如需语义检索仅作为可选外部 Embedding API 扩展）。
4. **全表单化后台 Distill & Tidy**：
   - 彻底消灭蒸馏配置 JSON 文本框，改用全图形化表单：开启后台自动蒸馏开关、触发周期、蒸馏模型/Provider 下拉、每日 Token 预算与次数上限、「立即执行蒸馏」按钮及最近一次执行日志/结果摘要展示，支持审阅队列一键确认或按 `source_session_id` 撤销，Tidy 支持去重合并建议。

#### 4.4.3 6 页签深度对标 Magpie 全结构化 UI 表单规范 & `arbiter-ctl` CLI
贯穿 6 页签（`指令` / `Skills` / `MCP` / `记忆` / `RTK` / `供应商与网关`）全面消灭裸 JSON `TextareaState`、逗号/分号复合手敲输入框、英文 enum 手敲框与手写 Frontmatter：
1. **① 指令（Master-Detail 左右分栏）**：左侧为搜索框、作用域筛选（全局 / 当前项目）及指令列表卡片（启用开关、优先级徽章、同步状态、目标 Agent 芯片、预期落盘路径提示）；右侧为结构化编辑器（标题 Input、启用 Toggle、优先级数字步进、可视化受管内置 Agent 多选芯片含「全选 / 仅已安装 / 清空」、Markdown 正文编辑与预览、`cx.prompt_for_paths` 系统文件选择器导入、保存与一键同步及逐 Agent 写入状态回执）。
2. **② Skills（卡片网格 + 结构化详情面板）**：结构化编辑 `技能名称`（kebab-case 实时校验，编辑态只读）、`简短描述`、`触发说明`、`目标 Agent 多选芯片`（按作用域自动过滤支持 Skill 的 Agent）与正文，系统自动拼装/回写合法 YAML Frontmatter；支持本机已有 Skill 一键扫描导入、本地目录系统选择器导入、Git/`skills.sh` URL 导入与单技能分发/启停。
3. **③ MCP 路由器（直写 vs Router + 真实连接探测 + 逐 Tool `alwaysLoad`）**：顶部清晰分段切换「直写各 Agent 配置」与「MCP Router 统一路由」；结构化 Server 表单按 `Stdio`（命令、参数行增删、环境变量 `KEY=VALUE` KV 增删表）/ `SSE` / `Streamable HTTP`（URL、Headers KV 表）动态切换，配可视化目标 Agent 多选芯片（含 `public-sandbox` 说明，可选保留粘贴 JSON 导入辅助）；**真实连接测试与 Tools 探测（按 B1 下沉至 `arbiter-ctl` 承载）**：`arbiter-library/src/mcp.rs` 保持零 `reqwest` 依赖仅定义纯数据模型 `McpProbeResult { ok, protocol_version, tools: Vec<McpDiscoveredTool>, error }`；`arbiter-gateway/src/mcp.rs`（`#[cfg(feature = "server")]`）复用既有 `mcp/transport.rs`（支持 `Stdio`、`SSE`、`StreamableHttp`）暴露 `probe_mcp_server(&McpServer)` 执行 `initialize` → `protocolVersion` 校验 → `notifications/initialized` → `tools/list`（`nextCursor` 分页上限 10 页）；`arbiter-ctl/src/library.rs` 提供 `arbiter-ctl library mcp probe [--id <server_id> | --stdin-json]`（未保存草稿通过 stdin 传入 JSON，严禁将敏感 Header/Env 暴露于 CLI 命令行参数）输出 JSON；`arbiter-app/src/library_view.rs` 后台线程调用 `<arbiter_home>/bin/arbiter-ctl library mcp probe --stdin-json` 按需探测（不依赖网关守护进程常驻运行），展开 Server 后以图形化复选框逐 Tool 独立勾选 `alwaysLoad`（透传 `_meta`），其余折叠为 `find_tools`/`call_tool` 与 Code Mode `run_code`。**超时与进程回收边界**：握手上限 `5s`、单次 `tools/list` 上限 `10s`、整次探测总上限 `15s`、GUI 侧 `arbiter-ctl` 子进程硬兜底 `20s`（超时或关闭页面即 `kill` + `wait` 回收）、单条响应体上限 `1 MiB`；HTTP/SSE 保持 `reqwest::redirect::Policy::none()` 防重定向劫持并在探测后立即关闭流与连接；`Stdio` 保持 `env_clear()` + 安全基础环境变量白名单 + 禁用 Shell 拼接，探测结束/失败/超时时先关闭 `stdin` 发送 EOF 并最多等待 `300ms` 优雅退出，超时未退立即 `kill` 并强制 `wait` 彻底收割（配合 `kill_on_drop(true)` 兜底），严禁残留孤儿或僵尸进程。
4. **④ 记忆（筛选芯片 + 中文下拉 + 表单蒸馏）**：列表页提供关键词搜索、作用域切换、`kind` 筛选芯片与 `tags` 过滤芯片；新增/编辑使用**中文下拉选择 `kind` + 标签芯片输入器**；Distill 设置全程表单化（无 JSON 编辑框）。
5. **⑤ RTK（结构化 KPI 面板）**：探测本机 `rtk` 二进制与版本（未安装显示清晰安装指引与「重新检测」）；严格解析 `rtk gain --format json` 真实指标字段（`summary.total_commands`、`total_input`、`total_output`、`total_saved`、`avg_savings_pct`、`total_time_ms`、`avg_time_ms`），渲染 **4 张 KPI 指标卡 + 输入/输出节省对比条**（并复用至「用量」页），配合各 Agent 一键开关受管 `PreToolUse` Hook。
6. **⑥ 供应商与网关（从设置中心迁入，全面表单化）**：以图形化组件承接服务启停与端口状态条、**预设供应商模板库（Anthropic/OpenAI/DeepSeek/OpenRouter/GLM/Kimi/Grok/Ollama/自定义）+ 结构化凭据表单**（节点 ID、协议、模型、API Root、认证方式 `ApiKey`/`Local`/`OAuth`、API Key 加密写入 `0o600` 凭据库、单节点连通测试）、**5 策略可视化路由组**（`Smart`/`Order`/`Rotate`/`Usage`/`Pace` 单选 + 上游节点勾选排序与权重）、**意图路由与 Luau 中间件选择器**、**常见 Agent 一键预设接管开关卡片**（消除手写 JSON Pointer）与 **Live Inspector 入口**；高级原始 JSON 仅可作只读诊断导出。
- **`arbiter-ctl` CLI 契约**：
  - `arbiter-ctl memory-mcp`：启动 JSON-RPC 2.0 over stdio MCP 服务。
  - `arbiter-ctl library <domain> <action> [flags]`：`instructions | skill | mcp | rtk | memory`（保留历史 `rules` 只读别名兼容）支持 `list`、`status`、`preview`、`apply [--agent <id>]`、`rollback [--agent <id>]`；`mcp` 另支持 `probe [--id <server_id> | --stdin-json]`；`memory` 支持 `search`、`save`、`forget`、`digest`；`rtk` 支持 `gain` 与 `doctor`。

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

#### 4.5.3 B1 单二进制承载、单例控制客户端与运行时空转治理（v3）
1. **B1 Feature 拆分与宿主边界**：`crates/arbiter-gateway/Cargo.toml` 将 `RuntimeMetadata`/`Health`/`PROTOCOL_VERSION`/`default_port` 从 `server.rs` 抽离至轻量运行时模块，并将网关完整服务端编译模块（`server.rs`、`protocol/`、`streaming/`、`mcp/`、`memory.rs`、`luau.rs`、`middleware.rs`、`pool.rs`、`response_state.rs`、`model.rs`、`sse.rs`、`upstream.rs`）及服务端独占可选依赖/特性（`hyper/server`、`hyper-rustls`、`hyper-util`、`http-body-util`、`httpdate`、`futures-lite`、`futures-util`、`tokio`、`mlua/async`、`rustls`、`reqwest/stream`）全部收敛至可选 `[features] server = [...]`（`default = []`，仅保留共享 `reqwest` blocking 与轻量控制客户端/配置/鉴权/租约/账本/透视事件结构）。`crates/arbiter-ctl` 启用 `features = ["server"]` 成为全仓唯一链接并托管网关守护进程及 `mcp::probe_mcp_server` 的二进制；`crates/arbiter-app` 与 `crates/arbiter-plugin` 仅通过 `default-features = false` 引入轻量控制客户端与共享模型结构。**客观可验证依赖裁剪口径**：`cargo tree -p arbiter-app -e features` 断言不含 `arbiter-gateway feature "server"`、`hyper feature "server"` 与 `mlua feature "async"`；`cargo tree -p arbiter-app` 断言不含 `tract-onnx`、`tokenizers`、`yaml-rust2`；`cargo tree -p arbiter-library` 断言不含 `reqwest`、`tract-onnx`、`tokenizers`、`yaml-rust2`；`cargo tree -p arbiter-ctl -e features` 断言启用 `arbiter-gateway feature "server"`（注：不把 `arbiter-app`/`arbiter-sync` 共用 `reqwest` blocking 传递引入的客户端侧 `hyper/client`/`tokio`/`rustls` 子集或 `arbiter-plugin` 同步 `mlua` 宿主误判为网关服务端依赖）。
2. **全局单例轻量 HTTP Client**：`crates/arbiter-gateway/src/control.rs` 及 GUI 侧（`gateway_settings.rs`、`side_chat_drawer.rs`、`library_view.rs`）统一复用全局 `OnceLock<reqwest::blocking::Client>` 单例，严禁在每次探活、请求或刷屏周期重复 `Client::builder().build()` 创建新连接池与 TLS 上下文。
3. **定向轻探活与消除后台空转**：`control.rs` 与进程身份查验禁止每次探活调用 `sysinfo::System::new()` 全量初始化，改为轻量定向 PID 存活/单进程查询（如 Unix `kill(pid, 0)` + `ProcessesToUpdate::Some(&[pid])`）；`gateway_inspector_view.rs` 在网关未处于运行态且当前未打开「资源库 → 供应商与网关」或透视器视图时立即停止 2 秒后台轮询线程。

---

### 4.6 Wave 5：E2EE 跨设备同步与备份（`crates/arbiter-sync`）

- **同步范围对照表**：

| 纳入 E2EE 同步（白名单） | 严格排除（本机私有黑名单） |
| :--- | :--- |
| 资源库资产（`instructions/`、`skills/`、`mcp.json`、`rtk.json`、`memories/` 含 tombstone，历史 `rules/` 按需兼容） | 工作区/项目本机绝对路径（`projects.json` `root_path`/`cwd`、`worktree-bases.json`） |
| `terminal.json`（字体/主题/配色/Triggers/手感偏好）与 `app-prefs.json`（含侧栏快捷入口偏好 `rail_pinned_entries`） | 单机二进制与工具覆写路径（`java_lsp.json` 路径、`openspec-cli.json` 本机命令） |
| 供应商池非机密定义 + E2EE 加密后的 `credentials.json` + 路由组 | 派生与环境缓存（`cache/*`、`cli-env-cache.json`、`model-cache.json`、本地构建与临时派生索引缓存） |
| 自定义及内置扩展 Provider `providers/*.toml`（含 `auto_approve` / `auto_approve_args` 配置）与 `stage_agent_routes.json` | 运行时临时态（`run/*`、`prompts/*`、`gateway/ledger/*.jsonl`、终端历史、日志） |

- **网关凭据**：本机用独立设备密钥加密 `gateway/credentials.json`。同步将凭据映射写入 E2EE 信封，在目标设备用其本机密钥重新加密。`gateway/credentials.key` 不进入同步范围。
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
  - **Memory 增量合并、Frontmatter 确定性序列化与长期离线防复活水位线**：
    - Memory 按条目 `uuid` 比较 `(updated_at_unix, deleted_at)` 增量合并（保留较高时间戳状态与 tombstone，永不整包覆盖）；
    - `arbiter-sync/src/memory.rs` 移除 `yaml-rust2` 统一改用 `serde-saphyr` 读写 Frontmatter 时，MUST 使用确定键序（规范化结构体或 `BTreeMap`）并确保时间/删除标记未变时原样返回输入字节，保障二次往返（`parse -> restamp/soft_delete -> parse -> restamp/soft_delete`）输出字节与 `item_sha256` 稳定一致，避免存量同步条目产生 hash 抖动；
    - Tidy 清理过期记忆正文后维护 `_tombstones.json` 并同步推进清单中的 `tombstone_gc_before` 水位线（分片模式下取各活跃分片聚合确认水位）；长期离线设备重连时若 `local.last_synced_at < remote.tombstone_gc_before`，对本地 `created_at <= tombstone_gc_before` 且远端缺失的条目**严禁静默重传复活**，统一转入「疑似远端已删除」待确认冲突列表由用户显式裁决保留或删除。
  - **普通配置冲突保护**：按 `(base_sha256, local_sha256, remote_sha256)` 三路对比，仅双端并发修改同一条目时将本地备份至 `~/.arbiter/sync/conflicts/<ts>/` 并生成待解决 Diff 项供用户在「设置 → 同步与备份」选择「保留本地 / 采用远端 / 保留副本」。

---

## 5. 边界条件与风险降级

1. **端口占用与双风味并行隔离**：`Standard`（`13425`）与 `Test`（`13426`）默认端口各自独立互不冲突；若当前端口被本机其他进程占用，记录错误状态、通过通知铃铛告警并在资源库第 6 页签提供「自动探测空闲端口」；内部终端在未启用网关、B1 宿主 `arbiter-ctl` 缺失/启动失败或网关未就绪时回退直连上游（且支持修复/重连后新会话直连网关），不阻断 PTY 拉起。
2. **原生 `/btw` 零残留、11 款保留能力矩阵核验与专属确认防护**：将 `proposal.md` 保留的 11 款原生 `/btw` Agent 纳入 `builtin_side_chat_profiles` 能力矩阵核验与达标启用（基线 `claude >= 2.1.72`、`grok >= 1.0.106`、`qwen >= 0.29.9`、`kimi >= 1.52.0 < 2.0.0`、`hermes >= 1.0.2` 启用，其余未达标或暂缺稳定消费信号项保持 fail-closed `DrawerOnly`）；仅已开启 `SingleFrameBracketedCr`、版本达标、具备非空 `side_chat_confirm_patterns`、净荷 `<= 4096B`（防 Host 64KiB 分片）、`BRACKETED_PASTE`、非 `ALT_SCREEN`、`AgentState::Idle` 且无草稿冷却才允许经写前 180ms 静止防抖后单帧写出；写出后仅当无报错且匹配专属消费信号才确认成功，禁止 `terminal.rs:1018` 裸 `Busy` 或普通回显充当回执；抽屉回流同受门禁且严禁绕过审批守卫。
3. **A1 零本地 ONNX 纯词法/BM25 检索与包体积/运行时瘦身护栏**：彻底剥离 `tract-onnx` 与 `tokenizers` 依赖后，历史用户目录残留的旧版 `tools/models/` 或 `cache/memory_vectors_v1.bin` 不影响主流程，记忆检索 100% 走零依赖纯词法/BM25（返回 `mode: "bm25"`）；B1 将网关 `server` feature 收口于 `arbiter-ctl`，`arbiter-app` 主 GUI 不含 `arbiter-gateway/server`、`hyper/server`、`mlua/async` 与 `yaml-rust2`，`arbiter-library` 彻底不含 `reqwest`（MCP 探测由 `arbiter-ctl library mcp probe` 承载并落实 `15s`/`20s` 超时与 `Stdio` `kill + wait` 零孤儿回收）；侧栏 1+4 图标栏适配 `180px` 最小宽度并在取消固定 `LSP` 时自动将 Error 红点回退至固定「设置 (⚙)」图标；`grok` 启动加载兼容自动清除存量配置中的 `--add-dir` 参数。
4. **Luau 中间件与 `run_code` 超时隔离**：`mlua` 沙箱禁用 IO/OS/网络标准库，通过指令计数 Hook（50ms 中间件 / 15s `run_code`）强制中断死循环，异常捕获后按「记录错误事件 + 跳过中间件/返回结构化工具错误」降级。
5. **全局接管防断网恢复、默认退出闭环、跨风味严格互斥与网关三态探活**：未开启常驻后台时 `KillAll` 与 `state.rs:4740` 无忙碌默认退出均须按租约三态逐键还原并停机；跨风味共享外部文件经 `.lock` 严格互斥拒绝；单风味严格区分 `Applying` 未完成事务（`tx_pid`）与 `Active` 服务网关宿主，经 `probe_lease_gateway` 判定三态——`GatewayAlive` 直接 Attach 复用，`GatewayUnverifiedTransient`（如单次 500ms 健康探活超时）严禁误回滚，保留接管与租约并退避重探/告警提示人工处理，仅 `Applying` 中断或 `GatewayConfirmedDead`（宿主已退出或身份失效）才按三态 WAL 自动还原并保留用户他键手改。
6. **E2EE 解密失败、强条件阻断与分片条目因果收敛**：主密码错误导致 `AES-256-GCM` 标签校验失败时立即中止合并；WebDAV 不支持强 ETag + `If-Match` 时绝不退化 `If-Unmodified-Since` 而是显式阻断或引导切分片模式；分片模式以条目级 `item_vv` + `unresolved_siblings` 保留未决冲突（无关更新不污染未决冲突条目因果关系），回读确认后推进已解决基线。
7. **跨风味与向下兼容回滚**：全量新增配置（`terminal.json`、`providers/*.toml`、`app-prefs.json`）均带 `#[serde(default)]` 且 `DATA_SCHEMA_VERSION` 保持 `1`，确保 `Arbiter`（`~/.arbiter/`）与 `Arbiter Test`（`~/.arbiter-test/`）双开零碰撞，按波次独立功能开关可逐项回滚关闭。
8. **v2 增量配置兼容与保守智能复制兜底**：移除 `AppPrefsConfig.system_notifications` 活跃字段，因 `AppPrefsConfig` 无 `deny_unknown_fields`（已核验），旧配置文件中的 `system_notifications` 字段仅反序列化兼容并默认忽略而不触发默认配置重置；终端跨行智能合并复制提供右键菜单「原样复制（保留换行）」、快捷键 `⌘⇧C`（非 macOS `Ctrl+Alt+C`）及「设置 → 终端与快捷键」总开关三重兜底。
9. **v4/v5/v9/v10 免审批配置边界、来源确认与零重写门控、既有 `ReusePhase` 存活终端与细分阶段向后兼容**：`auto_approve` 默认开启但不强迫盲注——已验证默认免审批参数的 6 款内置 Provider（`claude`、`codex`、`agy`、`grok`、`cursor-agent`、`hermes`）按规范注入，而 `opencode` 及其他自定义/未验证 CLI `auto_approve_args` 安全留空 `[]`；Codex 恢复会话必须保证 `-a never -s danger-full-access` 置于 `resume` 子命令前，覆盖 `~/.codex/config.toml` `sandbox_mode`/`default_permissions`（受企业 `requirements.toml` 约束除外），且尊重 `-a`/`-s`（`--sandbox`）独立去重、用户显式设置 `auto_approve = false` 或手动传入同类权限标志时的优先权；`ensure_and_load_providers` 严禁对缺少可信来源或用户明确授权的存量 `codex.toml` 静默提权：`codex` 缺 `auto_approve_args` 键时按旧有效值 `["-a", "never", "-s", "workspace-write"]` 内存生效且不置 `dirty`；旧版 UI 同值同表保存的 `workspace-write`、关闭态与自定义配置均保留旧有效权限，并在 `provider.rs:612-614` 加载后最终写盘入口区分 `mandatory_patches`（强制故障修复，无注释走 `save_provider_toml`、含 `#` 注释/未知键经 `toml_edit` 外科修补仅持久化故障修复键并保留注释、未知键与其余字段，**绝不将仅内存生效的 `install_cmd_win` 等 `soft_dirty` 字段写入磁盘**）与 `soft_dirty`（软性回填遇 `#` 注释/未知键仅内存生效），同时以 `codex_preserve_disk_bytes`（涵盖关闭态、来源未确认、缺 `auto_approve` / `auto_approve_args` 键或含 `#` 注释/未知键的 `codex.toml`）最高优先级跳过一切写盘，保证即使非权限字段触发任何修改仍逐字节保留磁盘文件；存量用户经设置页或直接编辑 `codex.toml` 显式授权保存后，经即时 `reload_providers()` 与重启均持续生效不被覆写；升级前以旧 `-s workspace-write` 启动的既有在线 Codex 终端若仍在 `<slot>:<sub_stage>` 命中 `ReusePhase`，未显式授权前关闭后经 `SpawnNew` 或 Sessions `resume` 重开仍使用 `-a never -s workspace-write`，仅当用户显式授权并完成 `reload_providers()` 后再关闭旧终端经 `SpawnNew` 或 Sessions `resume` 重开才应用已授权沙箱参数并解除旧沙箱；尾屏 20 行扫描需配合触发消退与工具恢复 Hook/单键审批退场，防止屏幕上部尚未滚走的历史审批询问文本反复误触发 `WaitingApproval`；旧会话仅携带粗粒度 `phase_tag`（如仅 `"planning"` 无 `:sub_stage`）时**不参与**新细分阶段自动复用，确保阶段切换零串台。
10. **v6 单通道反馈、探索状态兼容与探测路径边界**：`关于与更新` 约 8s 自动消退计时器在离页或发起下次检查时必须取消/丢弃旧句柄避免覆盖新结果；存量 `flows/*.json` 缺省 `pending_amend_explore` 时反序列化为 `None` 不影响旧变更加载，`×` 隐藏状态条仅更新 `banner_dismissed` 且重启后在未消费前仍恢复「拍板更新」上下文；GUI 受限于精简环境无法探测时自动走登录 Shell 解析，`agy` 资产路径校正保留 `~/.gemini/antigravity/` IDE 兼容且 `hermes` 兼容 `HERMES_HOME`。
11. **v7 冷启动跨信任统一门控、三态挂接边界、IPC Stop 原子清标与条件超时边界**：`HostTerminalMeta` 新增 `#[serde(default)] initial_ready_confirmed: Option<bool>`（`spawn` 非 `shell` 置 `Some(false)`，首次就绪清标后经 `sync_host_meta()` 持久化为 `Some(true)`）；`attach_hosted` 严格按三态区分恢复——`Some(true)` 放行既有 `Idle` 出队并保留实时审批阻塞，`Some(false)` 严禁靠 `last_output_age_ms >= 3500` 静默推断 `Idle` 而是恢复 `Starting`/`WaitingApproval` 继续留队直至正向就绪，`None` 旧宿主记录**彻底移除 `first_message_sent`/`session_id` 证据规则**，弹窗分支一律保 `awaiting_initial_ready = true`，无弹窗仅凭重放当前进程正向屏显/模式证据（`BRACKETED_PASTE` / `ready_patterns` / `has_idle_input_prompt`）兼容恢复既有会话，无正向证据（含仅带预分配 ID 或 `resume` 初值且静默 `>= 3.5s`）按 `Starting` + `awaiting_initial_ready = true` Fail-Closed；新拉起非静音 IPC `NotifyState { Idle, silent: false }` 改走原子 `apply_stop_idle_hook`（有在场弹窗拒转，无弹窗原子转 `Idle` 清 `awaiting_initial_ready` 并同步 `Some(true)`）；冷启动 `Esc` 回 `Starting` 并保持 `awaiting_initial_ready = true`，三处投递门控阻断冷启动期普通/人工/强制投递（已就绪保留 `Busy` 强投递）；`try_settle_idle` 拆分显式 `SessionStart` 与 5s 提示符兜底；`TerminalStream` 沿用 `150ms`/`2 MiB`；预览合流基线在任意首次就绪恢复均清标恢复在队普通派发、不复活已取消自动评审。
12. **v8 非 Stop-Hook 兜底降级与外部审查兼容开关**：无原生 Stop Hook 的 CLI 仅通过终端状态机 ~3s 提示符稳定判定 Turn 结束，无任何配置/Hook 注入，遇到自定义 TUI 无常规提示符时自动平滑降级为既有 `15s`（无子进程）/ `30s`（通用静默）超时兜底不卡死；存量工作区已在 `spec_flow.json` 显式持久化 `external_code_review: false` 者升级后原样保留用户选择，同时保留看板 `···` 菜单与开发页切换开关及提示条一键开启作为最小代价回滚/调试通道，后端仍对非人工接口硬拦截作者自审且人工点击「审查通过」不受阻。
13. **v9/v10 内置 Provider 精简静默迁移、自管理卸载保护、Windows 3 分支解析与原生图片剪贴板边界**：11 款退役内置 Provider 仅当完整 `toml::Table` 递归精确匹配该 ID 枚举的历史默认文档表集合时才静默删除，凡含 `install_cmd_win`、任意顶层/嵌套未知键或用户改写字段的 TOML 均逐字节原样保留；`resolve_effective_install_cmd` Windows 严格执行 3 分支规则（非空 `install_cmd_win` 始终优先于 `install_cmd`，即便恰与当前内置 Windows 默认值相同；仅 `install_cmd_win` 缺键时回退存量自定义 `install_cmd`），`ensure_and_load_providers` 对已自定义 `install_cmd` 严禁回填 `install_cmd_win`，且编辑弹窗仅在安装框相对初始值变化时写回当前平台字段（清空写入 `Some("")` 并保留另一平台字段）；15 款保留内置 Provider 装卸模板迁移仅覆盖命中旧内置默认、无 `#` 注释且无未知键的配置（含注释/未知键零有损写盘，始终不覆盖用户手工自定义）；`resolve_effective_uninstall_cmd` 对 `hermes`/`mimo`/`opencode` 豁免单文件 `rm -f` 劫持以保障官方卸载彻底性；终端剪贴板图片粘贴零落盘改造中，macOS 剪贴板空读时**全会话统一先调用 `system_clipboard_has_image()` 探测**（空剪贴板一律 0 字节，普通 `shell ?2004l` 即使有图亦发 0 字节以避免 Readline `quoted-insert`），远程 SSH 会话受本机剪贴板协议限制继续通过拖拽文件或远端路径传图。
