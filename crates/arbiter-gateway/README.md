# 模型协议网关（OpenSpec 8.2）

宿主通过 `Gateway::bind_with_router(options, router, observer)` 提供模型目录及已选定的健康候选；`Gateway::bind` 保留 8.1 控制面行为。`ModelRouter::models` 返回当前主体可见的路由组和启用模型，`route` 按优先级返回候选。续接提示不授予候选资格。网关只在提交下游响应前尝试下一候选；HTTP 状态、`Retry-After` 或传输故障可通过 `AttemptObserver` 交给后续调度层。节点池配置、策略、冷却和宿主生命周期由后续任务接入。

- 上游 `api_root` 包含版本路径，例如 `/v1` 或 `/v1beta`。出站凭据来自节点配置，不转发入站令牌。`account_namespace` 是非秘密的上游账号与端点命名空间，替换账号或端点时必须更换。
- Chat Completions、Responses、Messages、Gemini GenerateContent 共同支持文本、客户端执行的函数工具及其结果、可见思考、流式内容和用量。网关不执行工具。多候选、多模态、平台内置工具和供应商私有扩展不属于此适配范围。可见思考可以转换；签名、加密思考等不透明字段只在来源匹配时回放，不跨账号伪造签名；要求原生签名的模型可能拒绝跨协议历史。
- Responses 的三态续接：同账号、同原生节点且支持续接时使用上游 ID；其余已授权记录用全量历史回放；过期、未知和其他主体的 ID 统一返回 `400 previous_response_not_found`。每轮 Responses 顶层 `instructions` 按原生语义仅用于本轮。状态以私有文件 `gateway/responses-state.json` 原子更新，最多 500 条、24 小时 TTL、单条 4 MiB、总计 32 MiB；`store:false` 的记录及其后继只在进程内保留。
- JSONL 账本沿用 8.1，记录用量、候选链及按节点费率估算的费用（未配置费率时为 0）；不记录令牌、对话或原始上游错误正文。
