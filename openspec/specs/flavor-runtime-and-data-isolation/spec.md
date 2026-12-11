# flavor-runtime-and-data-isolation Specification

## Purpose

保障 `Arbiter`（正式版/预览版，`Standard`）与 `Arbiter Test`（测试版，`Test`）在托管终端重连、环境变量传播、启动与 IPC 握手、AI CLI Hook 与全局插件、原生会话删除风险提示、派发提示词落盘及 LSP 路径提示上的全链路隔离与风味自洽。

## Requirements

### Requirement: 托管终端重连按当前风味数据目录解析
`HostedAttachConfig` MUST 显式携带 `arbiter_home: PathBuf`，`SwarmHub::attach_all_live_host_terminals` MUST 传入 `self.arbiter_home.clone()`；`ManagedTerminal::attach_hosted` 与 `resolve_prompts_dir` MUST 按传入路径（回退净化后环境与 `arbiter_workspace::arbiter_home()`）解析工作区 `prompts/`，消除 3 处 `.arbiter` 硬编码。

#### Scenario: 测试版重连并恢复托管终端不污染正式版目录
- **WHEN** 测试版（`Arbiter Test`）启动并重连 PTY Host 中仍存活的托管终端（含未显式设置 `ARBITER_HOME` 或处于临时环境变量回退链路的场景）
- **THEN** 超长提示词或指针文件写入测试版对应工作区 `~/.arbiter-test/workspaces/<ws_id>/prompts/`，正式版 `~/.arbiter/` 保持零新增或零改写

### Requirement: ARBITER_HOME 跨风味污染自动回退与子进程环境清理
通过 `arbiter_home()` 与 `self_check` 解析时，若 `ARBITER_HOME` 词法归一化后命中对端风味默认目录（含目录尚不存在），系统 MUST 自动回退并发出一次 stderr 与桌面首帧可见通知；非对端临时目录继续放行。`updater.rs` 旁路跨端拉起 MUST 清全量 `ARBITER_*`，同端自更新重启 MUST 清运行态变量并保留合法非对端 `ARBITER_HOME`。

#### Scenario: 携带对端目录环境变量启动、自检或自更新拉起不串台
- **WHEN** 在 `ARBITER_HOME=~/.arbiter` 下启动测试版或运行 `self_check`，或分别触发跨风味旁路拉起与携带合法临时 `ARBITER_HOME` 的同风味自更新重启
- **THEN** 指向 `~/.arbiter` 即使目录不存在也触发回退至 `~/.arbiter-test/` 并于桌面首帧提示；跨风味旁路拉起清除全部 `ARBITER_*`；同风味自更新仅清运行态变量而保留合法自定义 `ARBITER_HOME`

### Requirement: 运行态元数据与 IPC 跨风味硬校验
`LastRunRecord` 与 `ActiveIpcRecord` MUST 持久化 `flavor`（缺失即在启动写回时自动补齐）；冲突时启动守卫阻断并展示双方风味、目录及恢复指引。IPC 发现层遇到异风味 MUST 抛出非瞬态 `IpcFlavorMismatchError`（零重试且 `arbiter-ctl` 透传原因）；`IpcRequestEnvelope` 全仓显式携带 `client_flavor` 由服务端返回 `IPC_ERR_FLAVOR_MISMATCH`。

#### Scenario: 启动或 CLI 调用误指向对端风味时被硬校验拦截
- **WHEN** 测试版打开含 `flavor: "standard"` 的目录、或无 `flavor` 旧文件首次启动、或 `arbiter-ctl` 在无冲突 `last_run.json` 目录下发现异风味 `ipc-active.json`/通过跨风味 `ARBITER_IPC_ENDPOINT` 发请求
- **THEN** 缺 `flavor` 旧文件首次启动即补齐写回；启动冲突窗展示「数据目录风味冲突」、风味名、目录与恢复出路（取消 `ARBITER_HOME` 或删 `last_run.json`）；IPC 发现层与服务端分别返回 `IpcFlavorMismatchError` 与 `IPC_ERR_FLAVOR_MISMATCH`，均零重试且原样透出

### Requirement: AI CLI Hook 优先绑定当前控制器与全局插件跨风味防覆盖
`claude.toml`（含 `merge_claude_user_prompt_submit_hook` 共享常量）与 `gemini.toml` 模板 MUST 统一保存 `{{arbiter_ctl}}` 并按单条 `command` 字面量迁移；渲染时 Unix 替换为 `\"${ARBITER_CTL:-arbiter-ctl}\"`，Windows 确认 Shell 前暂保 `arbiter-ctl`，Agy/Cursor Windows 分支优先 `ARBITER_CTL`。全局 Agy 插件 MUST 按 5 态矩阵对 `plugin.json`/`hooks.json` 同写同跳。

#### Scenario: 双端并存下 Hook 单条字面量迁移且全局 Agy 插件同写同跳防覆盖
- **WHEN** 存在已被 `merge_claude_user_prompt_submit_hook` 重排的旧 `claude.toml` 与自定义命令，或正式版与测试版先后初始化 `~/.gemini/config/plugins/arbiter/`（含无版本号、`schema_version` 缺失/同版正式版、测试版占位等状态）
- **THEN** 旧内置裸 `notify-state` / `gemini-session-start` 单条字面量精准迁移为 `{{arbiter_ctl}}` 且保留自定义命令，Unix 运行态注入优先 `ARBITER_CTL` 而 Windows 保持兼容；全局 Agy 插件下 `plugin.json` 与 `hooks.json` 严格同写同跳，测试版绝不覆写正式版且正式版不降级

### Requirement: 删除底层原生 CLI 会话共享风险二次确认
测试版（`is_test_flavor() == true`）MUST 保留在「会话管理」弹窗按需发现宿主机原生 CLI 历史以便调试的能力；仅当 `is_test_flavor() == true`、目标含非空 `session_id` 且 `supports_native_session_delete(provider_id)` 为真（批量含至少一条）时，测试版在 `render_sessions_modal` 两行内联确认条与 `render_rail_delete_session_modal` 弹窗中 MUST 显式警示“将同步从底层 CLI 全局历史永久删除并影响正式版”；不满足条件或正式版保持既有简洁提示。

#### Scenario: 测试版按条件展示两行删除警示而无原生删除/空 ID 及正式版不误弹
- **WHEN** 在测试版「会话管理」按需发现原生 CLI 会话，并在测试版与正式版分别触发绑定真实 `session_id` 的 Claude/Codex/Agy 会话、无真实 `session_id` 或不支持原生删除的 Agent 会话删除确认
- **THEN** 测试版可正常发现本机原生 CLI 历史；删除时仅对支持原生删除且带非空 `session_id` 的目标，在 `render_sessions_modal` 两行布局（无单行截断）与 `render_rail_delete_session_modal` 显式警示影响正式版；其余场景与正式版均维持简洁提示

### Requirement: 工作区级派发提示词收口与 LSP 安装路径文案风味一致
OpenSpec 派发（含 Bug 归因、缺陷批量修订与实际写盘的 `prepare_openspec_incremental_recompute_dispatch_with_bugs`）MUST 新增 `*_with_prompt_dir` 兼容重载收口至工作区 `<arbiter_home>/workspaces/<ws_id>/prompts/`；`lsp_installer.rs` MUST 基于 `arbiter_home()` 动态生成安装提示路径。

#### Scenario: 工作区级派发提示词落盘与自定义目录 LSP 文案均保持准确
- **WHEN** 在测试版（含默认 `~/.arbiter-test` 与自定义 `ARBITER_HOME=/tmp/custom-arbiter`）触发 Bug 归因、批量修订或增量重算派发并查看各语言 LSP 安装建议路径
- **THEN** 全部派发提示词文件均生成在当前工作区 `<arbiter_home>/workspaces/<ws_id>/prompts/` 下；LSP 安装路径在默认测试版显示 `~/.arbiter-test/tools/...`，自定义 `ARBITER_HOME` 下直接对应 `/tmp/custom-arbiter/tools/...`

### Requirement: 测试版看板共享物理仓紧凑提示顶栏单点收口
仅测试版（`is_test_flavor() == true`）在看板顶栏下方 MUST 统一单点渲染 1 条共享物理代码仓紧凑提示条（覆盖需求/方案/开发/BUG/交付全部 5 主 Tab 及未绑定态），并移除需求/方案/BUG 3 个子视图内分散挂载的重复紧凑横幅，消除方案页多层横幅叠放；正式版导入、新建 Worktree、新建/定稿需求、拍板修订与创建/编辑缺陷 5 处弹窗内的完整版边界提示 MUST 维持既有隔离规范不变；正式版全界面零展示。

#### Scenario: 测试版跨 Tab 与未绑定态仅见单点紧凑提示且 5 处弹窗保留完整提示
- **WHEN** 在测试版 `Arbiter Test` 依次切换需求、方案（含存在漂移或反馈横幅态）、开发、BUG、交付 5 个主 Tab 及未绑定变更态并打开正式版导入、新建 Worktree、新建/定稿需求、拍板修订与创建/编辑缺陷 5 处弹窗，同时在正式版 `Arbiter` 执行相同操作
- **THEN** 测试版看板仅在顶栏下方统一渲染 1 条紧凑共享物理仓提示（子视图不再重复挂载，方案页无多层同类横幅叠放），上述 5 处弹窗均保留完整版提示；正式版全界面零展示
