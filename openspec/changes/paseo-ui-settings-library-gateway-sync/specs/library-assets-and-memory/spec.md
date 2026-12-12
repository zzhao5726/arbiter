## Purpose

定义内建独立 crate `arbiter-library`（资源库 6 页签深度对标 Magpie：仅保留指令去规则、Skills、MCP、零 SQLite 且零本地 ONNX 纯文件 Memory、RTK、迁入「供应商与网关」）及本机扫描导入、按需刷新、外科同步引擎与 `arbiter-ctl library` / `memory-mcp` CLI 接口的技术契约。

## ADDED Requirements

### Requirement: 统一资源库外科同步引擎、本机扫描导入与按需刷新机制
资源库同步 MUST 忽略 Arbiter 内 `provider.enabled` 开关，探测宿主机已安装外部 CLI 与条件回退路径计算 `effective_readers(P)`（含 `opencode` 读 `AGENTS.md` 及无 `AGENTS.md` 时回退读 `CLAUDE.md`）：仅真独享路径或 `effective_readers(P) ⊆ targets(R)` 才写入 `P`，不满足时 MUST 从 `P` 撤出改走独享或按 `agent_id` 会话隔离；写盘经 `toml_edit`/JSONC CST/缩进 YAML 保留原字节并支持备份、幂等与冲突三选一，保存/同步后逐 Agent 展示真实落盘路径与状态。系统 MUST 支持一键扫描导入本机已有 Agent 配置（`~/.claude/`、`~/.codex/`、`~/.gemini/config/`、`~/.grok/`、`~/.config/opencode/`、`~/.hermes/` 的指令、Skills、MCP，移除已退役 `gemini` 目录），并 MUST 取消未打开资源库时的后台 10 秒全盘定时扫描改为按需刷新。

#### Scenario: 忽略 enabled、本机配置扫描导入、取消 10s 空转与原字节保真
- **WHEN** 本机装有多个已配置外部 Agent 目录，用户在未打开资源库时观察后台任务，随后打开资源库执行「扫描本机配置」预览导入并在勾选冲突项与条件回退路径下同步
- **THEN** 未打开资源库时 0 次 10s 全盘定时扫描；扫描导入可精准识别并预览现有指令/Skills/MCP；同步严格遵守条件回退全覆盖拦截、撤销重判与非受管注释原字节 100% 不变

### Requirement: 仅保留指令（去规则）、Master-Detail 表单与 Skills 目录管理
资源库第 1 页签 MUST 仅保留「指令（Instructions）」并暂时移除界面与同步中的「规则（Rules）」概念（磁盘既有 `library/rules/*.md` 与 CLI 兼容保持非破坏性留存）；指令页 MUST 采用 Master-Detail 左右分栏提供全结构化表单、可视化受管内置 Agent 多选芯片、`cx.prompt_for_paths` 导入及消除裸 JSON/复合输入框；Skills 页 MUST 提供卡片网格与结构化 Frontmatter 表单及本机扫描/目录选择器/Git/`skills.sh` 导入与撤销。

#### Scenario: 指令 Master-Detail 表单编辑投放与 Skill 导入撤销
- **WHEN** 用户在「指令」页签使用文件选择器导入或新建指令并勾选目标 Agent 芯片保存同步（界面无「规则」按钮与表单），随后在「Skills」导入本地/Git Skill 并执行撤销
- **THEN** 系统自动拼装 Frontmatter 并在按宿主机外部 CLI 全覆盖校验通过后精准落盘与提示各 Agent 写入状态；Skill 撤销后干净移除对应目录与追踪记录

### Requirement: MCP 路由器直写与 Router 切换、真实连接探测及逐工具 alwaysLoad
MCP 页签 MUST 支持清晰分段切换「直写各 Agent 配置」与「MCP Router 统一路由」，提供按 `Stdio`/`SSE`/`Streamable HTTP` 动态切换的结构化表单与目标 Agent 多选芯片；MUST 支持一键对 Server 进行真实连接探测并拉取暴露的真实 Tools 清单，支持展开以图形化复选框逐 Tool 勾选 `alwaysLoad`（透传 `_meta`），其余默认折叠 `find_tools`/`call_tool` 并保留 Code Mode `run_code`。其中 `arbiter-library` MUST 保持零 `reqwest` 依赖仅定义 `McpProbeResult`/`McpDiscoveredTool` 纯数据模型；真实探测 MUST 下沉至 `arbiter-ctl library mcp probe [--id <server_id> | --stdin-json]`（复用 `arbiter-gateway` `server` feature 的 `Stdio`/`SSE`/`StreamableHttp` 传输执行 `initialize`/`notifications/initialized`/`tools/list`，敏感 Header 与 Env 仅走 stdin 禁止出现在命令行参数中），并严格落实超时与回收边界（握手 `5s`、单次 `tools/list` `10s`、整次探测 `15s`、GUI 子进程 `20s` 硬兜底、单消息 `<= 1 MiB`、HTTP 禁用重定向、`Stdio` 探测结束或超时先关闭 `stdin` 发送 EOF 等 `300ms` 后强制 `kill` + `wait` 彻底收割，零孤儿进程残留）。

#### Scenario: 结构化配置 MCP、真实探测 Tools 清单（Stdio 与 HTTP）与进程回收
- **WHEN** 用户分别通过 `Stdio` 与 `SSE`/`Streamable HTTP` 结构化表单配置 MCP Server（含敏感 Header/Env），通过 `arbiter-ctl library mcp probe --stdin-json` 点击真实连接探测拉取工具列表后仅为高频工具勾选 `alwaysLoad` 并切换至 Router 模式同步，另测故意阻塞不退出的 `Stdio` 命令触发探测超时
- **THEN** 探测不依赖网关常驻且敏感凭据不出现在命令行参数；真实返回下游暴露的 Tools 名称与描述；Router 模式下各 Agent 原生配置指向 `/mcp/arbiter/hub/<agent>`，仅被勾选工具透传 `alwaysLoad` `_meta` 展开；探测结束与超时后均无 `Stdio` 孤儿或僵尸进程残留

### Requirement: 零 SQLite 纯文件记忆引擎与四工具 MCP 协议
记忆主存储 MUST 严格采用 `~/.arbiter/library/memories/<scope>/<uuid>.md` 纯文件（零 SQLite 依赖），支持 `profile/preference/rule` 自动归 `global` 及 `fact/reference/procedure/episode` 自动归 `project`；MUST 通过 `arbiter-ctl memory-mcp`（stdio）与网关 `/mcp/arbiter/memory` 暴露 `memory_search`（默认 `alwaysLoad`）、`memory_save`、`memory_forget`（Tombstone 软删除）与 `memory_context`，并支持启动时编译预算内 Digest 自动注入。

#### Scenario: 纯文件记忆四工具存取、自动分流与会话 Digest 注入
- **WHEN** Agent 调用 `memory_save` 保存一条 `kind="rule"` 记忆及一条 `kind="fact"` 记忆，随后调用 `memory_forget` 删除后者并新开当前项目会话
- **THEN** 规则自动落盘至 `global` 目录、事实落盘至 `project` 目录；删除写入 `deleted_at` Tombstone 标记；新会话通过 `provider.rs` 自动注入编译后的全球/项目 Digest 摘要

### Requirement: 零 ONNX 纯词法 BM25 检索、筛选芯片与全表单化蒸馏整理
按 A1 瘦身规范，记忆引擎 MUST 彻底移除 `tract-onnx` 与 `tokenizers` 本地 ONNX 依赖及模型下载，统一采用零依赖纯词法与多字段 BM25 检索（固定返回 `mode="bm25"`）；UI 列表 MUST 提供作用域、类型（`kind`）与标签（`tags`）筛选芯片，编辑表单使用中文 `kind` 下拉与标签芯片输入器；后台 Distill 与 Tidy MUST 全面表单化（消灭 JSON 编辑框），支持审阅撤销与 `_tombstones.json` 删除水位线防复活。

#### Scenario: 零 ONNX 纯 BM25 检索、中文筛选表单与表单化 Distill/Tidy
- **WHEN** 用户在「记忆」页签按作用域/中文 `kind`/标签芯片筛选记忆，并通过图形化 Distill 表单开启与执行一次后台蒸馏及 Tidy 整理
- **THEN** 全程无 ONNX 模型下载与加载且检索返回 `mode="bm25"`；无任何裸 JSON 编辑框；Distill 候选可一键审阅撤销，Tidy 推进 `_tombstones.json` 水位线防离线复活

### Requirement: RTK 结构化 KPI 面板、供应商与网关迁入第 6 页签及 CLI
系统 MUST 探测本机 `rtk` 二进制，按 Agent 一键开关受管 `PreToolUse` Hook（纳入 `library_applied.json` 可干净撤销），并严格解析 `rtk gain --format json` 真实结构化字段（`summary.total_commands`/`total_input`/`total_output`/`total_saved`/`avg_savings_pct`/`total_time_ms`/`avg_time_ms`）渲染 4 张 KPI 卡片与输入/输出对比条（共享至「用量」页）；「供应商与网关」MUST 作为资源库第 6 页签以预设模板、结构化凭据表单、5 策略可视化路由组、意图路由/Luau 选择器与常见 Agent 一键预设接管开关卡片全面表单化呈现；`arbiter-ctl` MUST 支持 `memory-mcp` 与 `library <instructions|skill|mcp|rtk|memory>`（含 `library mcp probe [--id <server_id> | --stdin-json]`，并保留 `rules` 历史只读兼容）。

#### Scenario: 渲染 RTK 结构化 KPI、使用第 6 页签图形化网关及运行 library CLI
- **WHEN** 本机已安装 `rtk`，用户在资源库开启 `claude` RTK Hook、查看 RTK 4 张 KPI 卡片并切至第 6 页签「供应商与网关」使用预设模板与可视化路由组保存接管配置
- **THEN** RTK 清晰展示结构化 KPI 卡片与对比条；第 6 页签无裸 JSON 主编辑器即可完成模板、路由策略与接管开关配置；`arbiter-ctl library rtk gain` 与 `status` 返回正确 JSON 统计与追踪状态

### Requirement: 登录 Shell 统一本机已安装 Agent 探测、退役 gemini 移除与 Antigravity / Hermes 路径校正
资源库「仅已安装」检测（`arbiter-library/src/scope.rs`、`library_view.rs`）MUST 与「设置 → Agent 与协同」共用基于完整登录 Shell `PATH` 的可执行探测机制（消除桌面 GUI 精简 `PATH` 盲区）；资源库受管档案与探测清单 MUST 彻底移除已退役的 `gemini` CLI，同时由 `agents.rs` 唯一目录解析器按 `HERMES_HOME` > Windows `%LOCALAPPDATA%\hermes`（回退 `<home>\AppData\Local\hermes`）> Unix `~/.hermes` 统一解析 `hermes` 主目录并接入探测（`scope.rs`）、写入与读取域（`agents.rs`/`mcp.rs`）及本机扫描（`mcp/local_scan.rs`）；`scan_local_agent_configs()` MUST 基于 `serde-saphyr` 支持解析 `hermes` 默认 `config.yaml` 中的 `mcp_servers`（及 `mcp.json`）并纳入扫描导入，形成扫描导入与写入同步闭环；`Antigravity (agy)` 探测 MUST 覆盖 `agy` 可执行二进制与 `~/.gemini/antigravity-cli/`、`~/.gemini/config/`、`~/.gemini/antigravity/` 目录，并将 `arbiter-library/src/agents.rs` 中 Antigravity CLI 的指令、Skills 与 MCP 目标路径校正为 `~/.gemini/config/`（按共存情况兼容 IDE 目录 `~/.gemini/antigravity/`），同时将 `~/.gemini/config/` 与统一解析的 `hermes` 主目录纳入 `scan_local_agent_configs()` 扫描目录范围。

#### Scenario: 统一登录 Shell 探测、无退役 Gemini 与 Antigravity / Hermes 真实路径写入及扫描
- **WHEN** 本机安装了 Antigravity CLI（存在 `~/.gemini/config/` 与 `~/.gemini/antigravity-cli/`）、`opencode` 与 `hermes`（分别处于 Windows 默认 `%LOCALAPPDATA%\hermes`、Unix 默认 `~/.hermes` 与自定义 `HERMES_HOME`，且默认 `config.yaml` 中配置了 `mcp_servers`），且某 Agent 可执行文件仅存在于登录 Shell `PATH` 时，用户在资源库筛选「仅已安装」、扫描本机配置并导入 `config.yaml` MCP 后，向 `agy` 与 `hermes` 同步指令/Skills/MCP
- **THEN** 资源库清单不含已退役 `Gemini`；登录 Shell `PATH` 内 Agent 与 `agy`/`opencode`/`hermes` 均准确命中「仅已安装」；`scan_local_agent_configs()` 成功发现 `~/.gemini/config/` 及 `hermes` 默认或自定义主目录下的指令、Skills 与 `config.yaml` `mcp_servers`；导入后同步精准落盘至 `~/.gemini/config/`（IDE 目录共存时保持兼容）与对应 `hermes` 主目录（含 `AGENTS.md`/`skills`/`config.yaml` 或 `mcp.json`），往返一致无错位
