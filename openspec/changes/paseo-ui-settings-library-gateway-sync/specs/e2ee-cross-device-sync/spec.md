## Purpose

定义内建跨设备端到端加密同步与备份 crate `arbiter-sync` 的资产白名单与私有隔离边界、Argon2id + AES-256-GCM 加密信封及多后端抽象、以及基于 UUID 与 Tombstone 的记忆增量合并和配置冲突解决契约。

## ADDED Requirements

### Requirement: 同步资产白名单与本机私有及派生缓存隔离
跨设备同步 MUST 覆盖资源库资产（指令、Skills、MCP 配置、纯文件记忆、RTK 配置）、侧栏底部快捷入口偏好（`app-prefs.json` 含 `rail_pinned_entries`）、终端字体/主题与偏好设置、供应商与路由组、Agent 自定义及内置扩展配置（`providers/*.toml`，含 `auto_approve` / `auto_approve_args` 配置）与阶段路由及通用外观偏好；系统 MUST 严格排除工作区本地绝对路径（`root_path`/`cwd`）、单机可执行路径覆写、LSP 探测缓存、本地构建与临时派生索引缓存、临时运行态、网关账本与终端历史。

#### Scenario: 导出同步清单时自动剥离本机路径与派生缓存并同步侧栏偏好与免审批配置
- **WHEN** 本机同时存在 `~/.arbiter/projects.json`、本地派生与环境缓存、`app-prefs.json`（含 `rail_pinned_entries`）、`providers/*.toml`（含 `auto_approve` 调整）、记忆条目与终端主题配置，用户触发同步打包或推送
- **THEN** 同步载荷包含允许同步的资源库资产及 `rail_pinned_entries`/`providers/*.toml` 免审批配置/终端/供应商/Agent 配置，任何 `root_path`、`java_lsp.json` 覆写、环境变量与临时派生缓存均被严格排除

### Requirement: 多后端端到端加密同步（Argon2id + AES-256-GCM）
系统 MUST 支持 Git、WebDAV、S3 与本地包 4 后端经 `Argon2id + AES-256-GCM` 同步；强 CAS 模式 WebDAV 强制强 ETag + `If-Match` 严禁退化 `If-Unmodified-Since`；无条件写分片模式采用条目级 `item_vv` + `unresolved_siblings`（清单级仅 `device_seq` 回读校验，推送无关项严禁吸收未决冲突分量），仅显式裁决后推进支配 `item_vv`，回读确认后推基线。

#### Scenario: E2EE 加密、WebDAV 强条件与分片条目级因果向量及未决冲突保留
- **WHEN** A/B 在 S3 无条件写分片模式并发改 R1 后，A 带未决冲突仅改无关 R2 并推送，随后第三台 C 首次拉取；另测弱条件 WebDAV 及错密码拉取
- **THEN** 错密码被 GCM 拒收；弱条件 WebDAV 阻断不退化 `If-Unmodified-Since`；C 首次拉取自动同步 R2 且仍见 R1 两份候选而不被 A 覆盖；A/B 仅在回读 `device_seq` 确认后推基线并在裁决 R1 后收敛

### Requirement: 记忆条目级 Tombstone 增量合并与配置冲突保护
纯文件记忆条目 MUST 按 `uuid` + `updated_at` + `deleted_at`（Tombstone）增量合并，Tidy 清理正文后 MUST 保留 `_tombstones.json` 并推进 `tombstone_gc_before` 水位线，长期离线设备低于水位线重连时严禁静默重传复活；其余配置双端冲突 MUST 自动本地备份并弹出 Diff 三选一。

#### Scenario: 双机并发增删合并、配置冲突备份与离线设备防复活拦截
- **WHEN** 设备 A 新增 M1、软删 M2（且远端已推进 `tombstone_gc_before`）并改 R1；长期离线设备 B 保留旧已删条目 M2 并同改 R1 后重连同步
- **THEN** M1/M3 无损合并；低于水位线的 M2 被防复活水位线拦截转入待确认队列而不静默复活；R1 触发本地备份与 Diff 三选一并在解决后触发资源库 Apply
