# provider-model-catalog-and-picker Specification

## Purpose

规范多 CLI Provider 的结构化模型配置（真实传参 ID、展示名与可选推理强度）、单 Provider 来源优先级控制、自动探测真实模型 ID 收敛校验与防展示名误注，以及 Paseo 风格可编辑模型选择器交互。

## Requirements

### Requirement: 结构化模型清单、推理强度透传与单 Provider 来源优先级
系统 MUST 将 `CliProvider.models` 升级为结构化条目 `ProviderModelEntry { id, label, efforts, default_effort }`（自定义 serde 反序列化无损兼容旧版纯字符串数组），支持按 `ModelSourceMode`（`UserFirstWithProbe` / `UserOnly`）分别配置每个 Provider 的模型来源优先级与是否禁用自动探测；对声明了 `effort_flag` / 透传语法的 CLI，`StageRouteSlot`、`StageDispatchOverride`、`SavedTerminalEntry` 与启动命令构造器 MUST 持久化并在正确位置安全透传可选推理强度 `effort`。

#### Scenario: 旧版字符串模型清单无损兼容并按单 Provider 策略合并或禁用探测
- **WHEN** 加载仅包含旧版字符串数组 `models = ["sonnet-4-5"]` 的自定义 Provider TOML，随后用户为该 Provider 编辑展示名与可选 `efforts` 并分别切换 `UserFirstWithProbe` 与 `UserOnly` 模式
- **THEN** 存量字符串列表零报错无损反序列化为对应模型条目；`UserFirstWithProbe` 模式下用户配置条目排在前面且自动探测按真实 `id` 去重追加（保留用户自定义展示名与 `efforts`）；切换至 `UserOnly` 后下拉列表严格仅展示用户维护条目并彻底屏蔽自动探测结果

#### Scenario: 按 CLI 语法安全透传可选推理强度且未指定时不盲注
- **WHEN** 用户为支持推理强度的 CLI（如 `agy`、`claude`、`codex`）分别选择带 `effort` 与未指定 `effort` 的模型启动终端，或选用未声明 `effort_flag` 的 CLI
- **THEN** `build_launch_command_with_model` 对支持的 CLI 按对应格式（`--effort <v>` 或 `-c model_reasoning_effort=<v>`）在去重 `default_args` 之后、`resume` 子命令之前唯一透传；未选 `effort` 或不支持的 CLI 不注入任何多余参数

### Requirement: 多 CLI 真实模型 ID 探测收敛与 Paseo 式可编辑选择器
`arbiter-plugin` 的模型与原生路由探测 MUST 校验真实可传参的 CLI 模型 ID，严禁将展示名、无效告警词或未配置路由的第三方代理条目注入 `--model`；模型选择器与设置页面 MUST 提供 Paseo 风格「主标题展示名 + 灰色等宽真实模型 ID」呈现、回车选中当前匹配项（禁止直接透传自由搜索词）以及按 Provider 增删改模型清单并持久化落盘的编辑能力。

#### Scenario: 各 CLI 探测收敛真实模型 ID 并阻止本机展示名误注入命令行
- **WHEN** 探测 `codex`（含 `via magpie` 代理模型）、`claude`（含别名 `value`、真实 `resolvedModel` 与网关配置变更）、`agy` / 通用文本输出（含告警文本行与原生配置展示名 `"Orchestrator (Neon)"`）与 `gemini` 可用模型
- **THEN** Codex 优先提取 `model` 字段并过滤/标识需额外 `model_provider` 路由的代理条目；Claude 区分别名与 `resolvedModel` 且在网关/环境配置变化时自动失效旧缓存；文本解析与 `read_native_agy_route` 经合法模型 ID 校验过滤告警行并将已知展示名映射为真实 ID，无法映射为合法真实 ID 时严禁作为 `--model` 参数注入

#### Scenario: 搜索框回车优先选中匹配项且选择器支持离线编辑模型清单
- **WHEN** 用户在 Paseo 风格模型选择器中输入关键词并按下回车键，或点击模型编辑 `✎` 入口对当前 Provider 增删改模型真实 ID、展示名、可选推理强度及关闭自动探测
- **THEN** 搜索框回车优先选中当前匹配条目（仅显式点击「使用自定义模型 ID」或通过合法 ID 校验才写入自定义值），绝不将展示名或半截搜索词误注给 CLI；编辑保存后原子持久化至对应 `~/.arbiter/providers/<id>.toml` 并即时刷新模型列表
