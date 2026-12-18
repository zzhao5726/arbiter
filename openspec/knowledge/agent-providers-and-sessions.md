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
- **8 家原生扫描、存活探测、标题探查与原生删除**：`agy`、`claude`、`codex`、`grok`、`cursor-agent`、`opencode`、`hermes`、`pi`。扫描与标题提炼只读原生会话。
- **4 家底层双向重命名**：`agy`、`claude`、`codex`、`opencode`。
- **严格工作区归属**：通过 `filter_most_specific_paths` 与物理路径比对将历史会话归属到最精确的工作区（防止嵌套 Worktree 串入根项目），侧栏默认展示前 30 条并支持展开全部、跨虚拟空间拖拽、复制恢复命令、手动按 ID 接入与多选删除。
- **主画布会话中心**：支持全局 / 当前工作区切换，按 Provider、关键词、时间范围（全部 / 近 24 小时 / 近 7 天 / 近 30 天）分页检索、预览元数据、一键恢复打开与批量安全删除（自动保护正在运行的会话）。

#### Pi 会话的创建、留存与恢复

- `pi.toml` 的 `[resume]` 使用 `-c` 继续、`--session <id>` 恢复、`--session-id <uuid>` 新建。存量配置仅在整段缺失时补齐；含注释、未知键或废弃键时仅在内存生效。已有自定义段即使缺少或留空 `new_session_id_args` 也保持原样。
- 按顺序查找 `PI_CODING_AGENT_SESSION_DIR`、`<agent_dir>/settings.json` 中的 `sessionDir`（两者平铺）和 `<agent_dir>/sessions/--<编码工作目录>--/`。其中 `agent_dir` 取 `PI_CODING_AGENT_DIR` 或 `~/.pi/agent`。这两个目录变量按 Provider、登录 Shell、宿主环境的优先级取值。复制的 Shell 命令不继承 Provider 环境，目录有覆盖时也会带上已验证的来源目录。按 JSONL 首行的 `id`、`cwd` 识别会话及工作目录，忽略无有效消息的文件。同一 ID 按目录优先级选取同一文件供扫描、校验、标题探查、恢复及删除使用。恢复和复制命令均校验原始 `header.cwd` 的物理路径归属，再从原目录启动，以免 Pi 在父目录要求派生新会话。来源目录与当前生效目录不同且未显式指定目录时，在 `--session` 前加 `--session-dir <已验证文件父目录>`。
- 普通唯一 ID 按 ID 恢复。若 `header.id` 为空字符串且从文件名提取 UUID、ID 以 `.jsonl` 结尾，或同目录有多个同 ID 文件（包括只有头部的文件），则传入已验证原文件的绝对路径，避免 Pi 按前缀或目录顺序误选。缺少字符串 ID 等 Pi 无法读取的头部会阻止恢复。内置参数自检使用模拟定位结果，不读取真实 Pi 会话库。
- 预分配 ID 不会直接生成历史。终端快照记录未落盘的预分配状态，重连和快照恢复时只对明确未落盘且没有历史记录的预分配实例重新新建。已确认落盘或状态未知时不降级新建。周期同步和 Pi 停机后的末次同步仅在确认文件存在时写入所属工作空间或 Worktree 的 `sessions.json`。读取异常时保留已有记录。首次迁移跳过未认领的 Pi 历史，可从会话中心或导入面板打开认领。
- 未绑定实例优先按 Pi 主进程的参数或唯一打开文件识别，忽略工具子进程。重新附着时按宿主终端 UUID 恢复禁猜标记，未被禁猜的实例只匹配重挂后新写入的文件。同目录未绑定实例一旦共存，后续即使同伴退出也不按目录猜测。允许目录匹配时，只取启动时间与同目录最近未绑定关闭时间两者较晚之后（含该时刻）的唯一未占用候选，写回前再次检查。
- 只读提取最后一个非空 `session_info.name`，保护显式标题；无名称时取首条用户文本供 10 字以内的短标题提炼。手动重命名只写本地 `custom_title`。确认删除前校验规范化路径位于合法会话根目录内，仅删除命中的单个 `.jsonl` 文件。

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
