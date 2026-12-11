# 自测验收计划（paseo-ui-settings-library-gateway-sync）

> 本计划严格面向编译校验、CLI 接口自检与人工端到端交互验收（不新增单元测试类、不执行测试框架，编译仅使用 `cargo check` / `cargo build`）。

## 1. 编译与基础运行验收基线

| 用例编号 | 场景 | 前置条件 | 操作步骤 | 预期结果 |
| :--- | :--- | :--- | :--- | :--- |
| TC-BASE-01 | 全 Workspace 编译与三二进制构建 | 已完成对应 Wave 代码修改 | 执行 `cargo check --workspace` 与 `cargo build --workspace` | 11 个 Crate 均编译零错误，成功生成 `arbiter`、`arbiter-ctl`、`arbiter-pty-host` |
| TC-BASE-02 | 无窗口自检与双风味隔离 | `ARBITER_HOME` 未指向污染路径 | 分别以标准版与 `ARBITER_APP_VARIANT=test` 构建并运行 `--self-check` | `--self-check` 退出码为 `0`；标准版落盘 `~/.arbiter/`、测试版落盘 `~/.arbiter-test/`，互不锁表或覆盖 |

## 2. Wave 1：Paseo 布局、设置中心、Orca 交互与选区旁聊验收

| 用例编号 | 场景 | 前置条件 | 操作步骤 | 预期结果 |
| :--- | :--- | :--- | :--- | :--- |
| TC-W1-01 | 极简顶栏、侧栏 Footer 与既有红线回归 | 工作区存在至少 2 个不同 `created_at_unix` 的活跃与历史会话 | 1. 观察顶栏与侧栏底部<br>2. 折叠侧栏（`⌘\`）再展开<br>3. 查看活跃会话行与鼠标悬停 Tooltip | 顶栏无常驻 `用量`/`Agent`/`LSP`/主题按钮；侧栏底部固定「资源库」「用量」「会话」「设置」且 LSP Error 时设置带角标；折叠后顶栏露极简设置图标；活跃行右侧常驻等宽 `@agent_name`，Tooltip 首行 `标题 (@agent_name · Provider · 模型)`，严格按创建时间倒序 |
| TC-W1-02 | 设置中心 7 分组与 LSP 迁移并发零退化 | 工作区打开代码视图且存在 2 种语言（如 Go/TS） | 1. 按 `⌘,` 与点代码视图 LSP 徽章分别跳入设置中心<br>2. 在 LSP 页同时触发 Go 与 TS 安装及本机 Shell 重探<br>3. 切回看板「开发」Tab | 均精确跳转对应设置分组；多 LSP 任务与重探并发互不阻塞、无 Lost Update；切回工作区保留原 `MainTab` 与子页记忆 |
| TC-W1-03 | 新增内置 Provider `mimo` / `hermes` 与会话/用量页 | 首次启动或清理旧缓存 | 1. 查看 `~/.arbiter/providers/` 与「设置 → Agent 与协同」<br>2. 进入「会话」筛选并恢复历史会话<br>3. 进入「用量」修改单价并单卡点击查询余量 | `mimo.toml` 与 `hermes.toml` 存在且含安装升级命令与 `side_chat_command = "/btw"`；会话中心跨项目过滤、重命名与恢复正常；用量页未点击卡片 0 网络请求，单卡查询及单价费用汇总实时更新 |
| TC-W1-04 | Orca 全局决策队列、行级批注草稿池与通知铃铛瞬移 | 后台工作区 B 终端进入 `WaitingApproval`；当前工作区有文件变更 | 1. 观察顶栏决策队列徽标并点击条目<br>2. 在 Diff 视图对两处不同行号添加批注后点击「一键回流」<br>3. 触发终端完成/响铃后点击铃铛条目 | 决策队列即时汇总后台阻塞并一键切入工作区 B 终端；多条行级批注拼装为统一 Markdown 批量投递当前 Agent；铃铛汇集事件且点击瞬间切换工作区并聚焦对应终端 |
| TC-W1-05 | 策略 A 选区旁聊（13 款能力矩阵达标直通 vs `DrawerOnly`/低版本兜底） | 分别准备 `@claude-1`（Idle，`>= 2.1.72`）、Wave 1 实测达标启用 Agent、`@claude-1`（`WaitingApproval`）、`@codex-1`（0.114.0，低于门限 `DrawerOnly`）与 `shell` | 1. 在 Idle 且无草稿 `@claude-1` 及 Wave 1 达标启用 Agent 框选文本通过悬浮条提问<br>2. 在 `WaitingApproval` `@claude-1`、`@codex-1`（0.114.0）与 `shell` 分别按 `⌘⇧L` 提问<br>3. 在独立抽屉多轮追问并点击「一键回流主会话」 | Idle 无草稿且属 `builtin_side_chat_profiles` 实测达标 Agent 直接拼装 `/btw` 入主会话不破坏草稿并见专属确认；`WaitingApproval`、低版本/未达标 `DrawerOnly` 与 `shell` 均零写入严格兜底独立抽屉；回流同受门禁且不越级强发 |
| TC-W1-06 | 旧内置 TOML 按 13 款能力档案回填、显式 `""` 关闭与版本/特征守卫 | 准备旧 `claude.toml`（无 `side_chat_*`）、旧 `codex.toml`（0.114.0）、Wave 1 其他 11 款旧 TOML、`opencode.toml`（显式 `""`）、`pi.toml`（`"/btw"` 无确认模式）与低版本模拟 | 启动 Arbiter 读取 `providers/*.toml` 并对上述 Agent 触发选区旁聊 | 13 款内置均按 `builtin_side_chat_profiles` 回填（实测达标款含 `side_chat_min_version` + `SingleFrameBracketedCr` + `side_chat_confirm_patterns`；未达标/低版本保守 `DrawerOnly`）；显式 `""` 禁用不覆写；缺确认模式 `pi.toml` 兜底抽屉 |
| TC-W1-07 | 缺确认特征/`DrawerOnly`/超 4096B/突变零写入与裸 Busy 禁误判确认 | 准备缺 `side_chat_confirm_patterns` 或 `DrawerOnly` Agent、超 `4096B` 选区、`WaitingApproval`、`alt_screen`、`@claude-1`（模拟写后仅裸 Busy+普通回显或 `Unknown command`） | 1. 对缺确认特征/`DrawerOnly`/低版本、无 `BRACKETED_PASTE`、`alt_screen` 及超 `4096B` 选区触发直通与回流<br>2. 在 `Idle` 写前 180ms 窗口键入或切审批态<br>3. 模拟写出后仅见裸 `Busy` 无 `side_chat_confirm_patterns` 命中、命中 `side_chat_error_patterns` 或 2s 超时 | 1 与 2 均 0 字节写入 PTY 转抽屉（回流无强发入口）；3 中即使终端进 `Busy` 或普通回显只要未匹配专属确认特征或见报错即标 `DeliveryUncertain` 告警核查并绝不重发 |
| TC-W1-08 | LSP 迁入设置中心后 Java/JDK 21 双守卫与过期探测回归 | 设置中心「LSP 语言服务」页同时触发 `JavaJdk21` 与 `Lang(Java)` | 并发执行 `install_jdk21` 与 `install_jdtls`（`JDK 21` 先落盘 `selected_java_home`），期间尝试点选覆盖控件及制造过期探测 | `execute_lsp_plan_task(Java)` 复核双守卫不误清 `selected_java_home`；`install_jdk21` 不写脏 `lsp_version_status.json`；`started_java_epoch` 与 `java_lsp_check_seq` 有效拦截过期探测覆写 |

任务 3.5 本机版本探测（2026-12-11）

| 探测范围 | 本机结果 | 原生旁聊状态 |
| :--- | :--- | :--- |
| `agy`、`codex`、`opencode`、`cursor-agent`、`grok` | 分别为 `1.5.28`、`0.177.0`、`1.19.6`、`2026.12.02-5c6ebdc`、`1.0.106` | 已读取版本。PTY 单帧、专属消费回执和主会话草稿隔离待验，保持 `DrawerOnly` |
| `copilot`、`qwen`、`kimi`、`kiro`、`droid`、`mimo`、`hermes` | 当前 `PATH` 未找到可执行文件 | 待在具备对应 CLI 的环境完成 PTY 验收，保持 `DrawerOnly` |

## 3. Wave 2：PTY 终端内核与原生级渲染强化验收

| 用例编号 | 场景 | 前置条件 | 操作步骤 | 预期结果 |
| :--- | :--- | :--- | :--- | :--- |
| TC-W2-01 | 鼠标全透传、Kitty 协议与 DEC 1004 | 终端内运行 `vim` / `htop` / Claude Code | 1. 开启鼠标模式下直接点击与拖拽分栏，再按住 `Shift` 拖选文本<br>2. 在开启 Kitty 协议的 CLI 中按 `Shift+Enter` 与 `Ctrl+I`<br>3. 切换焦点观察终端 | 无 `Shift` 鼠标操作完整透传 SGR 1006，按 `Shift` 回退本地选区；`Shift+Enter` 发 `\x1b[13;2u` 不误提交；焦点切换时 PTY 收到 `\x1b[I` / `\x1b[O` |
| TC-W2-02 | OSC 7/8/9;4/133、零配置 Shell Integration 与动态主题色 | 默认 `zsh` 未手改 `~/.zshrc` | 1. 新建交互式 `zsh` 执行 `cd src`（验证 OSC 7）并输出长列表与 `OSC 8` 超链接、`OSC 9;4;1;50` 进度条、`false`（触发失败退出码）<br>2. 按 `⌘↑` 回跳命令块<br>3. 切亮色终端主题并运行 TUI `OSC 10/11` 查询 | `~/.zshrc` 未被修改；`OSC 8` 优先高亮点击打开；`cd` 后相对路径 `./main.rs:1` 精准解析；窗格顶缘与侧栏呈现 50% 进度条；`⌘↑` 跳至上一命令块；亮色主题下 `OSC 10/11` 返回亮色真实 RGB |
| TC-W2-03 | 零宽字符、Shaping 缓存、Minimum Contrast 与样式/光标 | 输出含 ZWJ Emoji、组合音标、低对比度灰字与 SGR 4:3 波浪线 | 1. 执行高吞吐日志输出观察 CPU 占用<br>2. 开启 Minimum Contrast `3.0` 与自定义字体/连字<br>3. 观察块状光标覆盖字符与方框绘制 | ZWJ Emoji 与组合字符完整无截断；暗灰字自动提亮至清晰可读；波浪/双/虚下划线及独立颜色准确；反色块光标清晰可读；Box-Drawing 无缝对齐 |
| TC-W2-04 | 滚动防打断、多行粘贴防护、防误关与广播红框 | 1. 终端正在输出且上翻至 `display_offset > 0`<br>2. 打开双屏分栏 | 1. 上翻回看历史同时后台持续输出，再按键盘输入<br>2. 在普通 Shell 粘贴 3 行命令<br>3. 开启多终端广播输入<br>4. 尝试关闭正在执行 `sleep 30` 的终端 | 上翻历史期间视口锁死不跳底，按键后按开关回底；多行粘贴弹出二次确认；广播输入开启时窗格周围强显醒目红框与状态告警条；关闭运行中子进程终端弹出二次确认 |
| TC-W2-05 | Kitty 5 位依赖组合、功能键表与 OSC 52 约束回归 | 分别开启 Kitty bit 0、bit 0+1、bit 1+3、仅 bit 4 与 bit 3+4 的 TUI；另备后台 B 与活跃 A | 1. 在各协商组合下按及松开 `a`、普通 `Enter`、`Shift+Enter`、方向键 `Up` 与非 macOS `Ctrl+Shift+F`/`Ctrl+=`<br>2. 后台 B 与活跃 A 分别输出 `OSC 52`（含 `Selection` 与 `>1MB` 载荷） | 应用快捷键优先放行；bit 0+1 下普通 `Enter` 无释放而 `Up` 发 `\x1b[1;1:3A`；bit 1+3 下普通 `Enter` 释放发 `\x1b[13;1:3u` 且 `Up` 仍走功能键表非 CSI u；仅 bit 4 无效果，bit 3+4 附加关联码位；`Selection` 与 `>1MB` 忽略且后台不污染剪贴板 |

## 4. Wave 3：资源库五件套与纯文件记忆引擎验收

| 用例编号 | 场景 | 前置条件 | 操作步骤 | 预期结果 |
| :--- | :--- | :--- | :--- | :--- |
| TC-W3-01 | 外科围栏、保格式同步、幂等与冲突保护 | `~/.codex/config.toml` 含手工注释及非受管同名 MCP `foo` | 1. 在资源库配置 Rule 与同名 MCP `foo` 及另一 MCP `bar`，点击「预览并同步」<br>2. 处理冲突后再次连续点击两次「同步」<br>3. 取消勾选并回滚 | `foo` 被拦截标记冲突（可选跳过/备份接管/改名）；`bar` 用 `toml_edit` 写入且原注释零破坏；第二次同步内容哈希一致零写盘；取消勾选后干净移除受管围栏与表键 |
| TC-W3-02 | 多 Agent 覆盖（含 `mimo`/`hermes`）与 Skills 导入 | 本机存在或新建 `~/.mimo/` 与 `~/.hermes/` 目录 | 在资源库导入一个本地/Git Skill 及规则并勾选同步至 `claude`、`codex`、`mimo`、`hermes` | 目标路径均准确落盘受管文件并记入 `library_applied.json`，撤销后完整清理 |
| TC-W3-03 | 纯文件 Memory 4 工具、BM25 降级、ONNX 检索与 Distill/Tidy | 未下载 ONNX 模型（随后再下载启用） | 1. 通过 `arbiter-ctl memory-mcp` 依次调用 `memory_save`（rule/fact 各 1 条）、`memory_search`、`memory_forget`、`memory_context`<br>2. 下载 ONNX 模型后再检索<br>3. 触发 Distill 提炼并检查 `library/memories/` 目录 | 未引入任何 `.sqlite` 文件，全部以 `<uuid>.md` 存放且自动分流 global/project；未下载模型无缝降级 BM25，下载后切换 hybrid；删除带 `deleted_at`；Distill 产出可审阅撤销 |
| TC-W3-04 | RTK 集成与 `arbiter-ctl library` CLI | 本机已安装 `rtk` | 1. 在资源库为 `claude` 开启 RTK Hook<br>2. 终端执行 `arbiter-ctl library rtk gain` 与 `arbiter-ctl library status`<br>3. 查看「用量」页 RTK 卡片 | Hook 写入受管追踪且 `rtk gain` JSON 正常解析并在用量页展示累计节省；关闭开关无痕移除 Hook |
| TC-W3-05 | 共享与条件回退规则按宿主机外部 CLI 全覆盖判定、撤销重判与原字节保真 | 宿主机装有外部 `codex`/`hermes`/`opencode`（且测将 Arbiter 内 `opencode` 设为 `enabled=false`）；含带注释 JSONC 与 `~/.hermes/config.yaml` | 1. 无 `<proj>/AGENTS.md` 时仅勾 `claude` 同步规则 R1 并核验写入行为<br>2. 有 `AGENTS.md` 时仅勾 `codex`+`hermes` 同步规则 R2，再三方全勾 R3 写 `<proj>/AGENTS.md` 后撤销 `codex`（核验 JSONC/YAML 原字节 diff） | 无 `AGENTS.md` 时因宿主机外部 `opencode` 会回退读 `<proj>/CLAUDE.md`，即使 `enabled=false` 仍阻断 R1 直写 `CLAUDE.md` 改走隔离；R2 不写 `AGENTS.md`；R3 撤销 `codex` 立刻从 `AGENTS.md` 撤出并分流独享/隔离；JSONC/YAML 原注释 100% 不变 |

## 5. Wave 4：本地协议转换与路由网关验收

| 用例编号 | 场景 | 前置条件 | 操作步骤 | 预期结果 |
| :--- | :--- | :--- | :--- | :--- |
| TC-W4-01 | 全协议互转（SSE + Tool + Reasoning）与按日账本 | 网关监听 `127.0.0.1:13425`，配置好至少 1 个 OpenAI 兼容节点 | 用 `curl` 或内部 Claude Code 向 `/v1/messages`（Anthropic）与 `/v1/chat/completions`（OpenAI）发送带工具调用与流式推理的请求 | 双向 SSE 事件、tool_use/tool_calls、thinking 块完整无误转换；`~/.arbiter/gateway/ledger/YYYY-MM-DD.jsonl` 记录对应 Token 与费用 |
| TC-W4-02 | MCP Router 池化、`alwaysLoad` 与 Luau `run_code` | 配置 2 个下游 `stdio` MCP Server（其中 1 个工具标 `alwaysLoad`） | 两个终端同时连接 `/mcp/arbiter/hub/claude`，分别调用 `tools/list`、`find_tools` 及 `run_code` 编排两次工具调用 | 系统进程仅存一份池化 MCP 子进程；`alwaysLoad` 工具直接展开；`run_code` 在沙箱内一次完成两步编排并受超时/步数保护 |
| TC-W4-03 | 5 策略调度、粘性会话、Failover 熔断与 Live Inspector | 路由组配置节点 A（模拟 429）与节点 B（健康），开启 Live Inspector | 1. 切换 `Order`/`Rotate`/`Usage`/`Pace`/`Smart` 发起多笔带 `x-session-affinity` 请求<br>2. 触发节点 A 429 并观察流式请求与铃铛 | 节点 A 返回 429 且未发首字节时自动无感重放至节点 B 成功完成；A 进入冷却窗口；Live Inspector 与通知铃铛完整展示切换链与跳过原因 |
| TC-W4-04 | Luau 中间件超时保护与全局接管崩溃防断网恢复 | 编写含死循环的测试 `.luau` 中间件；开启「全局接管 → 退出还原」 | 1. 发起网关请求验证异常脚本被 50ms 中断不影响转发<br>2. 模拟关闭/强杀独立网关守护进程及宿主机重启后重开 Arbiter 检查外部配置<br>3. 检查 `credentials.json`、`~/.arbiter-takeover-lease.json` 与网关日志 | 中间件 50ms 超时隔离；重启后按 `probe_lease_gateway` 确证 `GatewayConfirmedDead` 且 `~/.arbiter-takeover-lease.json` 残留即三态自动还原外部 Agent 直连；凭据文件与租约权 `0o600` 且日志无明文 Key |
| TC-W4-05 | 跨风味互斥、首轮探活超时保留复用、WAL/确认失效回滚与三态还原 | 双风味均开并配置同一外部配置 F1（含原自定义端点）/F2；另测桌面保活退出、探活卡顿与无忙碌退出 | 1. Standard 保活/常驻退出（`tx_pid` 退出而网关仍在），重启后使首轮 `/_arbiter/health` 500ms 超时（PID/启动时间/`run/gateway-v1.json` 一致，命中 `GatewayUnverifiedTransient`）随后延迟恢复同一实例，再测 Test 并发接管与持续无响应提示<br>2. 分别模拟 `Applying` 写盘中断、强杀网关（`GatewayConfirmedDead`）、接管期改 F1 无关键与手改 F2 端点键，以及无忙碌默认退出（`state.rs:4740`） | 首轮 500ms 超时**严禁回滚 F1/F2 亦不删 `Active` 租约**，退避重探恢复后直接 Attach 复用同一 `gateway_instance_id` 且接管全程有效；持续无响应仍保留接管并告警；Test 被互斥拒绝；`Applying` 与 `GatewayConfirmedDead` 均三态精确还原（F1 复原旧端点，F2 保留手改）；默认退出停机 |
| TC-W4-06 | Host 校验、`Memory` scope、新建目标授权与禁改既有归属防 IDOR | 网关运行，分别签发 `projA + 仅 ModelInvoke`、`projA + codex + Memory` 与 Admin Token | 1. 伪造 `Host`/错 Token；持 `projA + 仅 ModelInvoke` 访问 `/memory`<br>2. 持 `projA + codex + Memory`（`allow_memory_global_write=false`）调无 `id` 的 `memory_save(scope="global")` / `project_key="projB"`、传入 `projA` 既有 `id` 但请求改写 `scope`/`project_key`/`agent_id`，及传入 `projB` 条目 `id` 调 `memory_save`/`memory_forget` | 非法 Host 或仅 `ModelInvoke` 访问 `/memory` 均拒（401/403）；无 `id` 越权落点新建、带 `id` 尝试篡改既有三元归属字段，或跨区 `id` 更新删除一律被拒返回 403 / `-32003`；凭据建文件即 `0o600` |
| TC-W4-07 | OpenAI Responses 带工具结果续接跨协议与 Failover | 网关启用 `/v1/responses` 与主备节点（支持跨 Anthropic/Gemini） | 1. 发起带 `tools` 的 `/v1/responses` 拿到 `resp_arb_*`<br>2. 第二轮携 `previous_response_id` 与 `function_call_output` 触发节点 Failover 或跨协议至 Anthropic<br>3. 传过期或不存在 `previous_response_id` | 第二轮自动展开含工具调用对的完整历史翻译至目标协议成功返回；过期/未知 ID 返回标准 `400 previous_response_not_found` |

## 6. Wave 5：E2EE 跨设备同步与增量合并验收

| 用例编号 | 场景 | 前置条件 | 操作步骤 | 预期结果 |
| :--- | :--- | :--- | :--- | :--- |
| TC-W5-01 | 白名单隔离与 E2EE 加密载荷验证 | 本机存在 `projects.json`、ONNX 模型/向量缓存、API Key 与 Memory | 配置本地加密包（及 WebDAV/Git/S3）后端，设置主密码执行导出/推送，解压或查看远端存储内容 | 远端仅见 `Argon2id + AES-256-GCM` 密文信封无明文 Key；`root_path`、ONNX 模型及向量索引均被严格排除；错误主密码解密失败且不毁坏本地文件 |
| TC-W5-02 | 双机并发增量合并与配置冲突备份解决 | 设备 A 与 B 已同步同一初始快照 | 1. 设备 A 新增 M1、软删 M2、修改规则 R1 并推送<br>2. 设备 B 离线新增 M3、修改同条 R1<br>3. 设备 B 执行拉取合并并处理 R1 冲突 | Memory 合并后同时包含 M1、M3 且保留 M2 的 tombstone 软删除；R1 生成备份至 `sync/conflicts/` 并弹出 Diff 三选一，确认后自动触发资源库 Apply 生效 |
| TC-W5-03 | 强 CAS、WebDAV 强条件、S3 分片未决冲突传播及防复活水位线 | 准备强/弱条件 WebDAV 服务、无条件写 S3 桶（A/B/C 三机）及长期离线设备 D | 1. 并发推送强 CAS 与仅支持 `Last-Modified`/弱 ETag WebDAV<br>2. S3 分片下 A/B 并发改 R1 后，A 带未决冲突仅改无关 R2 并推送，随后第三台 C 首次拉取；最后 A 显式裁决 R1 推送<br>3. Tidy 推进水位线后 D 重连 | 弱条件 WebDAV 阻断不退化 `If-Unmodified-Since`；S3 分片 C 首次拉取自动同步 R2 且仍见 R1 两份并发候选（未被 A 掩盖），回读 `device_seq` 后才推基线，裁决推送后收敛；D 低于水位线不静默复活 |
