## Purpose

定义内建本地协议转换与路由网关 crate `arbiter-gateway`（OpenAI/Anthropic/Gemini 全协议互转、MCP Router 与 Luau Code Mode、5 策略路由组、粘性与 Failover、意图路由、Live Inspector、Luau 中间件、双模式生命周期与凭据安全）的技术契约。

## ADDED Requirements

### Requirement: 本地 HTTP/SSE 全协议双向转换代理服务
网关所有 HTTP 入口 MUST 校验 `Host` 为回环且禁用通配 CORS，分层校验 `tokens.json` 中服务端绑定的作用域令牌（控制面限 `Admin Control Token`，模型入口校验 `ModelInvoke` 作用域）；双向转换 SSE/Tool/Reasoning 并写 JSONL 账本；`/v1/responses` MUST 维护 `ResponseStateStore`，支持 `previous_response_id` 同源透传与跨协议展开历史，未知/过期返回 `400 previous_response_not_found`。

#### Scenario: Anthropic 双向转换与 Responses previous_response_id 跨协议带工具续接
- **WHEN** 客户端持有效 `ModelInvoke` 令牌向 `/v1/responses` 发起含工具请求拿到 `resp_arb_*`，第二轮携 `previous_response_id` 与 `function_call_output` 触发 Failover 或切 Anthropic（及另测无令牌/低权令牌调控制面/过期 ID）
- **THEN** 无令牌返回 401，低权令牌调 `/_arbiter/*` 返回 403；第二轮自动展开完整历史翻译发送并记账；过期 ID 返回 `400 previous_response_not_found`

### Requirement: 网关 MCP Router 聚合池化与 Luau Code Mode
网关 `/mcp/arbiter/hub/<agent>`、`/mcp/arbiter/hub` 与 `/mcp/arbiter/memory` MUST 从服务端 `TokenPrincipal` 解析身份、项目与功能 scope（访问 `/memory` MUST 具备 `Scope::Memory`），严禁信任客户端路径或 Header；`memory_save` 无 `id` 新建 MUST 校验目标归属（全局写权限/绑定项目/绑定 Agent），带 `id` 更新与 `memory_forget` MUST 核验既有条目持久化归属并严禁修改 `scope`/`project_key`/`agent_id`，越权返 403 / `-32003`；池化下游 MCP 暴露 `find_tools`/`call_tool`/`run_code`。

#### Scenario: 池化 MCP、Memory 目标授权、禁止修改归属字段与防 IDOR
- **WHEN** 持仅具 `ModelInvoke` 令牌访问 `/memory`；或持 `codex`+`projA`+`Memory` 令牌分别尝试：① 无 `id` 调 `memory_save(scope="global")` 或 `project="projB"`；② 传入 `projA` 既有 `id` 但请求篡改 `project_key="projB"` 或 `scope="global"`；③ 传入 `projB` 条目 `id` 调 `memory_save`/`memory_forget`
- **THEN** 合法作用域内池化复用与 `run_code` 成功；缺 `Memory` scope 及 ①②③ 越权新建/重绑定跨区/IDOR 更新删除一律被拒返回 403 / `-32003`

### Requirement: 供应商池、五策略路由组、会话粘性与无感 Failover
网关 MUST 支持 API Key 主流供应商与本地模型（预留插件化 OAuth 适配器接口），支持编组路由组并完整实现 `Smart`、`Order`、`Rotate`、`Usage`、`Pace` 5 种调度策略；同一会话在窗口期内 MUST 保持粘性并按需透传亲和头，遇 429/额度耗尽/5xx/401/404/超时自动冷却熔断并在未刷出首字节前无感切换下一健康节点。

#### Scenario: 按 Smart/Pace 调度并在节点 429 时无感 Failover
- **WHEN** 路由组配置 A/B 两节点（策略 `Smart` 或 `Pace`），首个节点突发返回 `429`（含 `Retry-After`）且尚未向客户端发送首字节
- **THEN** 网关立即将节点 A 置入冷却并向 Live Inspector 与全局通知铃铛上报事件，同时自动重放请求至健康节点 B 成功返回流式响应，客户端无感知中断

### Requirement: 可选意图路由、实时路由透视器与 Luau 中间件钩子
网关 MUST 支持可选开启「意图路由」（轻量模型分类简单/复杂请求并自动超时降级主力模型）；提供「实时路由透视器（Live Inspector）」可视化每笔请求的来源 Agent、命中路由组、选中与跳过节点原因、耗时与缓存费用；并支持复用 `mlua` 沙箱执行 `on_request`/`on_event`/`on_response` 中间件钩子（带 50ms 超时隔离）。

#### Scenario: Live Inspector 观测意图分流与 Luau 中间件改写超时保护
- **WHEN** 开启意图路由与加载自定义 `on_request` Luau 中间件后发起一笔简单提问请求，随后再测试含死循环的异常脚本
- **THEN** 简单请求分流至轻量模型并在 Live Inspector 完整展示选中/跳过原因与费用；死循环中间件在 50ms 被沙箱强停并按异常降级放行，不阻塞网关主流程

### Requirement: 网关双模式生命周期与凭据安全保护
网关 MUST 按 `arbiter_home()` 隔离运行（`13425`/`13426`）；在 `detach_all` 保活、`kill_all`（含 `state.rs:4740` 无忙碌默认退出）未开常驻停机；跨风味外部配置接管 MUST 经 `~/.arbiter-takeover-lease.lock` 严格互斥；`probe_lease_gateway` MUST 区分 `GatewayAlive`、`GatewayUnverifiedTransient`（如单次 500ms 探活超时，保留接管与租约并退避重探/告警绝不误回滚）与 `GatewayConfirmedDead`（宿主已退出或身份失效），仅 `Applying` 中断或 `GatewayConfirmedDead` 才三态自动还原；`atomic_write_bytes` 建文件即 `0o600`。

#### Scenario: 探活超时保留接管并恢复复用、确认失效自愈与跨风味互斥
- **WHEN** Standard 开启外接管并保活/常驻退出后重启：① 首轮 `/_arbiter/health` 500ms 超时（PID/启动时间/实例记录一致）随后恢复同一网关响应；② 另测 Test 并发接管、Step 1→2 中断（`Applying`）、强杀网关（`GatewayConfirmedDead`）、手改 F2 与无忙碌默认退出
- **THEN** 首轮超时严禁回滚 F1/F2 或删 `Active` 租约，退避重探恢复后直接 Attach 复用同一实例；Test 被拒绝；`Applying` 与 `GatewayConfirmedDead` 三态精确还原并保留用户他键手改；默认退出还原停机且凭据即 `0o600`

### Requirement: 本地网关单二进制承载、轻量控制客户端与空转治理
按 B1 包体积与内存瘦身架构，网关完整服务端编译模块与服务端独占可选依赖/特性（HTTP/SSE 代理、MCP Router、MCP 连接探测、`server` feature、`hyper/server`、`mlua/async`、`reqwest/stream` 等）MUST 收敛于可选 feature `server` 且仅由 `arbiter-ctl` 静态链接运行；`arbiter` 主 GUI 进程与 `arbiter-plugin` MUST 仅以 `default-features = false` 依赖轻量控制客户端并复用工作区统一的 `reqwest` blocking 单例客户端、禁用每次探活重复全量新建 `sysinfo::System`，并在网关未运行或未打开「资源库 → 供应商与网关」/ Live Inspector 时停止 2 秒后台轮询。

#### Scenario: 单二进制链接拆分与空闲无 2 秒轮询空转
- **WHEN** 使用 `cargo tree -p arbiter-app -e features`、`cargo tree -p arbiter-ctl -e features` 与 `cargo tree -p arbiter-library` 检查工作区依赖树，并使应用处于未启动网关且未打开供应商与网关/透视器页签状态待机
- **THEN** `arbiter-app` 依赖树不含 `arbiter-gateway feature "server"`、`hyper feature "server"`、`mlua feature "async"`、`tract-onnx`、`tokenizers` 与 `yaml-rust2`，`arbiter-library` 彻底不含 `reqwest`，仅 `arbiter-ctl` 启用 `arbiter-gateway feature "server"`；所有控制面 HTTP 调用复用全局单例客户端且无高频 `sysinfo::System::new()` 与 2 秒轮询空转
