# 内置 CLI Provider、原生会话管理、AI 标题与用量（`agent-providers-and-sessions`） 知识沉淀

| 属性 | 内容 |
|------|------|
| 仓库 | `arbiter` |
| 变更标识 | `agent-providers-and-sessions` |
| 来源分支 | `main` |
| 归档分支 | `main` |
| 归档日期 | 2026-12-17 |

## 1. 15 款内置 AI CLI Provider 与独立 Shell

`crates/arbiter-plugin/src/provider.rs` 首次启动时向 `<arbiter_home>/providers/` 释放 15 款内置 AI CLI 配置（用户可编辑或新增同名 `*.toml` 覆盖扩展），系统 `shell`（自动解析 `$SHELL` 或 `zsh`）与 AI CLI 列表解耦：

- **15 款内置 AI CLI**：`agy`（Antigravity CLI）、`claude`（Claude Code）、`codex`（OpenAI Codex CLI）、`grok`（Grok Build）、`opencode`（OpenCode）、`cursor-agent`（Cursor Agent）、`copilot`（GitHub Copilot CLI）、`kimi`（Kimi Code CLI）、`qwen`（Qwen Code CLI）、`cline`（Cline CLI）、`pi`（Pi Coding Agent）、`codebuddy`（CodeBuddy Code）、`qodercli`（Qoder CLI）、`mimo`（Xiaomi MiMo Code）、`hermes`（Nous Hermes Agent）。
- **权限自治原则**：Arbiter 启动 Agent 会话时不强行注入覆盖审批模式、沙箱等级或目录授权的启动参数，执行权限与安全策略统一交由各 CLI 自身、用户本地配置及操作系统控制。
- **6 种协同说明注入模式（`PromptInjectionMode`）**：`args`、`env`、`session_config`、`agy_plugin`、`cursor_plugin`、`first_message`。
- **OpenSpec CLI 与模型目录**：设置中心「Agent 与协同」统一管理上述 CLI 工具及 OpenSpec CLI（探测 `npm`/`pnpm`/`bun` 安装来源、自定义安装/升级/卸载与镜像源），并通过 `crates/arbiter-plugin/src/models.rs` 结合用户配置与本地/CLI 探测生成可用模型下拉列表（缓存至 `model-cache.json`）。

---

## 2. 原生会话扫描、主画布会话中心与短标题 AI 提炼

### 2.1 原生会话生命周期管理（`crates/arbiter-plugin/src/sessions.rs`、`sessions_view.rs`）
- **7 家原生扫描、存活探测、标题探查与原生删除**：`agy`、`claude`、`codex`、`grok`、`cursor-agent`、`opencode`、`hermes`。
- **4 家底层双向重命名**：`agy`、`claude`、`codex`、`opencode`。
- **严格工作区归属**：通过 `filter_most_specific_paths` 与物理路径比对将历史会话归属到最精确的工作区（防止嵌套 Worktree 串入根项目），侧栏默认展示前 30 条并支持展开全部、跨虚拟空间拖拽、复制恢复命令、手动按 ID 接入与多选删除。
- **主画布会话中心**：支持全局 / 当前工作区切换，按 Provider、关键词、时间范围（全部 / 近 24 小时 / 近 7 天 / 近 30 天）分页检索、预览元数据、一键恢复打开与批量安全删除（自动保护正在运行的会话）。

### 2.2 隔离无头原生会话短标题提炼（`crates/arbiter-plugin/src/session_title_ai.rs`）
- **输入与准入边界**：仅接收原生原标题与首条用户消息截断（不超过 400 字符），不读取 Diff、仓库代码或完整对话流；合格无头执行器固定为 `claude`、`codex`（零 MCP 白名单隔离）、`grok`（在设置中心按开关启用）。
- **10 字中文收敛与保护规则**：提炼输出严格限制为 `2..=10` 个字符且至少包含 2 个汉字（超限判定失败并进入版本化退避重试，绝不硬截断）；严格保护用户手改标题（`custom_title`）、原生显式自定义标题与系统自动标题不被覆盖；缓存以 `(provider_id, session_id, source_fingerprint)` 三元组及 `rule_version` 落盘至 `session-title-ai-cache.json`；侧栏保留完整 `title_detail` 供 Tooltip 展示。

---

## 3. 按需单 Agent 账号与配额面板（`crates/arbiter-plugin/src/usage.rs`、`usage_view.rs`）

- **零后台轮询**：不定时请求外部接口，仅在用户主动打开单 Agent 配额弹窗并点击刷新时按需查询：
  - `codex`：通过官方 `codex app-server` JSON-RPC 2.0 查询（失败回退本地 rollout 快照）。
  - `agy`：调用 `agy usage --json` 获取实时配额窗口。
  - `grok` / `cursor-agent`：读取本地登录态与模型配置并按需请求对应账户配额接口。
  - `claude`：纯本地只读读取原生配置与订阅信息。
- **展示维度**：支持「已用 / 剩余」模式切换、时间窗口进度与消耗速率（`WindowPace`）计算，未支持原生实时接口的 CLI 返回本地默认模型与明确提示。

---

## 4. Luau 沙箱插件宿主（`crates/arbiter-plugin/src/runtime.rs`、`schema.rs`）

- 使用 `mlua 0.12.3`（`luau` 特性 + `lua.sandbox(true)`）加载 `<arbiter_home>/plugins/<id>/`（`manifest.toml` + `init.luau`）。
- 宿主暴露 `arbiter.register_panel`、`register_provider`、`on_event`，插件通过 `render(ctx)` 返回声明式 `UiNode` 树（`VStack`、`HStack`、`Card`、`Split`、`Label`、`Badge`、`Markdown`、`CodeBlock`、`Table`、`Button`、`Input`、`Select`、`Switch` 共 13 种节点），由 `crates/arbiter-app/src/plugin_view.rs` 直接渲染为原生 GPUI 面板并支持向终端发消息或广播。
