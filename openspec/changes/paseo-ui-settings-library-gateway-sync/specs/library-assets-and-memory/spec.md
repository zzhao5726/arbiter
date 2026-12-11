## Purpose

定义内建独立 crate `arbiter-library`（资源库五件套：Instructions/Rules、Skills、MCP、纯文件零 SQLite Memory、RTK）及外科同步引擎、`arbiter-ctl library` / `memory-mcp` CLI 接口与主画布资源库视图的技术契约。

## ADDED Requirements

### Requirement: 统一资源库外科同步引擎、受管追踪与冲突保护
资源库同步 MUST 忽略 Arbiter 内 `provider.enabled` 开关，改为探测宿主机实际已安装的外部 CLI 与条件回退路径计算 `effective_readers(P)`（含 `opencode` 读 `AGENTS.md` 及无 `AGENTS.md` 时回退读 `CLAUDE.md`）：仅真独享路径或 `effective_readers(P) ⊆ targets(R)` 才写入 `P`；当 `P` 不再全覆盖或受条件回退影响时 MUST 立即从 `P` 撤出改走独享或按 `agent_id` 会话隔离；写盘经 `toml_edit`/JSONC CST/缩进 YAML 保留原字节，支持备份、幂等与冲突拦截。

#### Scenario: 忽略 enabled 开关、条件回退全覆盖判定、撤销重判与原字节保真
- **WHEN** 宿主机装有 `codex`/`hermes`/`opencode`（即使 Arbiter 内将某项设 `provider.enabled = false`），无 `<proj>/AGENTS.md` 时将规则 R1 仅勾 `claude`；有 `AGENTS.md` 时先勾 `codex`+`hermes` 同步 R2，再三方全勾 R3 写 `AGENTS.md` 后撤销 `codex`（含注释 TOML/JSONC/YAML）
- **THEN** 无 `AGENTS.md` 时因外部 `opencode` 会回退读 `<proj>/CLAUDE.md` 而阻断直写改走会话隔离；R2 因未覆盖外部 `opencode` 不写 `AGENTS.md`；R3 撤销 `codex` 后立刻从 `AGENTS.md` 撤出；原注释字节 100% 不变

### Requirement: 指令规则与技能目录的全局及项目级多 Agent 投放
系统 MUST 区分基础指令与规则的全局/项目级作用域与优先级，按宿主机已安装外部 CLI 及条件回退读取集合全生命周期重判写入资格，严禁将仅部分目标的规则写入共享 `AGENTS.md` 或被条件回退读取的 `<proj>/CLAUDE.md` 造成未授权越权加载；支持 `~/.arbiter/library/skills/` 管理与从本地目录、Git 或 `skills.sh` 导入 Skill 并按 Agent 同步撤销。

#### Scenario: 三方规则按宿主机外部 CLI 隔离、部分撤销无越权与 Skill 同步
- **WHEN** 用户将 2 条 Rule 勾选投放 `opencode` 与 `hermes`（不含 `codex`，且无论 `codex` 在 Arbiter 内启用与否），另从本地或 Git 导入一个 Skill 并随后执行撤销
- **THEN** `opencode` 独享 `.opencode/arbiter-rules.md`、`hermes` 走按 `agent_id` 会话隔离注入且 `<proj>/AGENTS.md` 零写入，外部独立 `codex` 实际加载为空；撤销后干净移除对应文件与围栏

### Requirement: MCP Servers 统一定义与直写及 Router 双模式
系统 MUST 支持统一定义 `stdio` / `sse` / `streamable-http` 类型 MCP 服务，支持按勾选将配置翻译直写各 Agent 原生配置，并支持切换至 MCP Router 统一路由模式以单一虚拟 HTTP 入口聚合池化；MUST 支持按 Server/Tool 配置 `alwaysLoad` 标志透传 `_meta` 让核心工具直接展开，其余工具默认按需折叠。

#### Scenario: MCP 服务在直写与 Router 双模式间切换同步
- **WHEN** 用户定义一个 `stdio` MCP Server（开启某个工具的 `alwaysLoad`），先在「直写模式」同步至 `claude` 与 `codex`，再切换为「Router 模式」重新同步
- **THEN** 直写模式下正确写入 `~/.claude.json` 与 `~/.codex/config.toml`；切为 Router 后自动替换受管项为本地网关虚拟端点 `/mcp/arbiter/hub/<agent>`

### Requirement: 零 SQLite 纯文件记忆引擎与四工具 MCP 协议
记忆主存储 MUST 严格采用 `~/.arbiter/library/memories/<scope>/<uuid>.md` 纯文件（零 SQLite 依赖），支持 `profile/preference/rule` 自动归 `global` 及 `fact/reference/procedure/episode` 自动归 `project`；MUST 通过 `arbiter-ctl memory-mcp`（stdio）与网关 `/mcp/arbiter/memory` 暴露 `memory_search`（默认 `alwaysLoad`）、`memory_save`、`memory_forget`（Tombstone 软删除）与 `memory_context`，并支持启动时编译预算内 Digest 自动注入。

#### Scenario: 纯文件记忆四工具存取、自动分流与会话 Digest 注入
- **WHEN** Agent 调用 `memory_save` 保存一条 `kind="rule"` 记忆及一条 `kind="fact"` 记忆，随后调用 `memory_forget` 删除后者并新开当前项目会话
- **THEN** 规则自动落盘至 `global` 目录、事实落盘至 `project` 目录；删除写入 `deleted_at` Tombstone 标记；新会话通过 `provider.rs` 自动注入编译后的全球/项目 Digest 摘要

### Requirement: 本地 ONNX 双路混合检索与后台蒸馏整理
`memory_search` MUST 支持「BM25 关键词 + 本地 ONNX（模型下载至 `~/.arbiter/tools/models/`，向量索引派生至 `~/.arbiter/cache/`）」双路 RRF 混合检索，模型缺失自动降级纯 BM25；后台 Distill 与 Tidy 支持预算与审阅撤销，Tidy 清理正文时 MUST 保留 `_tombstones.json` 与删除水位线防离线设备复活已删条目。

#### Scenario: 缺失 ONNX 模型无感降级 BM25 与后台 Distill 提炼及安全 Tidy
- **WHEN** 未下载本地 ONNX 模型时执行 `memory_search`，随后开启 Distill 提炼会话并执行 Tidy 清理过期 Tombstone
- **THEN** 检索无缝以 `mode="bm25"` 返回准确排序结果不报错；Distill 候选可一键确认或撤销；Tidy 在安全水位推进后更新 `_tombstones.json` 防离线重传复活

### Requirement: RTK 命令输出压缩 Hook 托管与 arbiter-ctl library CLI
系统 MUST 探测本机 `rtk` 二进制与 PATH 状态，支持按 Agent 一键开关受管 `PreToolUse` Hook 与压缩规则并纳入 `library_applied.json` 可干净撤销；采集 `rtk gain` 数据同步展示于资源库 RTK 面板与「用量」页；`arbiter-ctl` MUST 新增 `memory-mcp` 与 `library <instructions|rules|mcp|skill|rtk|memory>` 管理子命令。

#### Scenario: 一键挂载 RTK Hook、查看节省统计与 CLI 端操作资源库
- **WHEN** 本机已安装 `rtk`，用户在资源库启用 `claude` 与 `agy` 的 RTK Hook 后运行 `arbiter-ctl library rtk gain` 与 `arbiter-ctl library status`
- **THEN** 受管 Hook 准确写入并记录于 `library_applied.json`；CLI 正常返回 JSON 统计与受管同步状态；关闭开关后受管 Hook 被无痕移除
