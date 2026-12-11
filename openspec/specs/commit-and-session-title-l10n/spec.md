# commit-and-session-title-l10n Specification

## Purpose

统一 Arbiter 全部自动 Git 操作提交记录为「英文 Conventional 类型前缀 + 中文范围与描述」；打通阶段交付与 Diff 页基于真实勾选文件 Diff 调用本机无头大模型 CLI 生成提交说明；激活项目 `commit_template` 并补充协作提示词约束；修复历史中文会话恢复/移动与探针竞态覆写漏洞，补齐 4 条漏设中文标题的派发链路，并在原生会话标题提取与 OSC 终端标题清洗中贯彻零额外 LLM 调用的中文优先策略。

## Requirements

### Requirement: 自动提交记录中文化与项目提交模板生效
`openspec.rs`、`arbiter-git/src/lib.rs` 与 `arbiter-git/src/merge.rs` 执行的全部自动 `merge`、冲突解决与归档提交 MUST 显式传入中文 `-m`；单一 upstream 自动拉取 MUST 保留既有整合策略优先级，并在 `git fetch` 后以 `<git_dir>/FETCH_HEAD` 中唯一非 `not-for-merge` OID 为本轮整合目标（无法确认时回退 `git pull --no-edit` 保留原生报错，严禁复用过期 `@{u}`）；多 `branch.<cur>.merge` 与未配置策略均保留原生 `pull`；快进与合并均透传 `autostash` 并生效 `commit_template`。

#### Scenario: 自动拉取合并冲突解决与归档保留策略并产生中文提交且 commit_template 生效
- **WHEN** 执行多仓 OpenSpec 归档、`pull_repo`、`merge_into_current_branch`（覆盖自定义 upstream、远端已删上游分支且未开启 `fetch.prune` 遗留过期 `@{u}`、多 `branch.<cur>.merge`、未配置整合策略分叉、显式 `pull.rebase=false`/`pull.ff=false` 分叉、`pull.ff > merge.ff`、带脏工作区快进及 `pull.autoStash > merge.autoStash`、分叉 `rebase`、`ff=only` 与 `squash`）、双向合并与冲突解决，以及项目配置了 `commit_template`
- **THEN** 单一 upstream 执行 `git fetch` 后解析 `FETCH_HEAD` 唯一非 `not-for-merge` OID 作为快进/合并/祖先比较目标；若远端删分支致 `FETCH_HEAD` 无整合目标（或条目 >1）则回退 `git pull --no-edit` 完整保留原生报错，绝不以过期 `@{u}` 误判已最新或合并旧提交；未配置策略与多 `branch.<cur>.merge` 保留原生 `pull`，快进与合并均准确透传 `--[no-]autostash`，仅显式允许且确需合并提交时注入中文 `-m`，`commit_template` 与中文提交规范全链路生效

### Requirement: 阶段交付与变更页基于等价部分提交 Diff 的按需合规 AI 提交说明生成与降级兜底
`arbiter-git` MUST 统一 `--literal-pathspecs`，`populate_selected_temp_index` 过滤无 HEAD `AD` 消失路径且 `effective_add_paths` 为空时直接跳过 `git add -A --` 防扫全仓，自首条命令起注入 `core.fsmonitor=false` 等隔离参数，取消 `git status` 改用 `diff --cached --raw -M -z`，遇选中活跃过滤器降级，`temp_dir` 零写入 `.git/`。`commit_ai` 仅准入 Seatbelt 签名 `codex`；`deliver_ai_commit_auto` 默认关且防覆盖手改。

#### Scenario: 阶段交付与 Diff 页按需基于只读等价部分提交 Diff 生成提交说明且四重强隔离防迟到覆盖
- **WHEN** 用户打开默认配置（`deliver_ai_commit_auto = false`）的阶段交付或 `Diff` 页，或在显式点击 `✨`/开启自动开关时（覆盖「仓库配置 `core.fsmonitor` 与选集外脏文件挂载 `filter.*.clean`/`process` 哨兵」「选集内配置 `clean`/`process` 或 `diff.external`/`textconv`」「stat-dirty 文件」「无 HEAD 首提交仅单独勾选 `AD`（已暂存后磁盘删除）路径且同仓另有未勾选改动与选集外过滤器脏文件」「无 HEAD 首提交 `AD` 与新增文件同批」「重命名单端」「`foo[1]*.rs`」「未跟踪符号链接」「12KB 截断后单字节修改」「存在 `claude` 或托管策略/包装器」与「生成期间用户编辑或切选集」场景）
- **THEN** 默认打开页面绝不外发源码 Diff；采集链路自首条命令起均经 `run_git_readonly_isolated` 禁用 `core.fsmonitor`/`hooksPath`/`diff.external`/`GIT_OPTIONAL_LOCKS`，取消 `git status` 改用纯索引 `diff --cached --raw -M -z` 展开重命名，确保 `core.fsmonitor` 与选集外脏文件外部过滤器零触发、`.git/` 零写入零锁争抢，`populate_selected_temp_index` 过滤无 HEAD `AD` 后若 `effective_add_paths` 为空则直接跳过 `git add -A --` 不得扩大到整棵工作树（部分提交走无可提交变更且绝不带入未勾选改动，AI 采集返回空 Diff 沿用本地初稿且绝不触发未勾选过滤器），选中路径命中活跃过滤器降级本地初稿，`--raw --no-abbrev -z` 感知截断点后变化；`commit_ai` 仅准入 Seatbelt 隔离的 macOS 官方签名 `codex`，且选集/手改变化时丢弃迟到结果绝不覆盖手改内容

### Requirement: 会话自动中文标题防探针覆写与全派发链路覆盖
`import_native_session` 与 `move_rail_session_to_workspace` MUST 保留原 `WorkspaceSessionRecord` 的 `auto_titled` 与 `custom_title`；`restore_saved_terminal` MUST 透传恢复标题元数据并在 `spawn_terminal_inner` 同步回写 `sessions.json`；`SwarmHub` 探针回写前与 `update_workspace_session_title` MUST 校验 `!auto_titled && custom_title.is_none()`；4 条派发链路 MUST 设中文标题，侧栏空标题用「未命名会话 ({short})」。

#### Scenario: 历史中文会话重开重启恢复移动不被探针改回英文且 4 条派发链路自动生成中文标题
- **WHEN** 用户从侧栏重新打开已退出的历史自动中文标题会话、重启应用经 `restore_saved_terminal` 恢复历史中文标题终端、跨工作区移动历史会话，或分别触发「Bug 归因」「Bug 方案修订」「自检失败修复」「Git 冲突 AI 合并」派发
- **THEN** 重开、重启恢复与移动后的会话完整保留 `auto_titled = true`（及既有 `custom_title`），`restore_saved_terminal` 在 `spawn_terminal_inner` 创建时即带入恢复标题并原子同步更新 `sessions.json` 与 `terminals.json`，后台探针与竞态回写均无法覆盖其中文标题；4 条派发链路均在派发成功后自动为目标终端写入中文会话标题

### Requirement: 原生会话标题中文优先提取与 OSC 终端标题清洗
`arbiter-plugin/src/sessions.rs` 针对 7 家原生会话 MUST 在零额外 LLM 调用下实施中文优先标题择优：过滤无意义英文占位与系统注入头，显式自定义标题优先，英文摘要不得压制含中文的 `first_user`；`query_*_title` 无真实标题返回 `None`、`short_id_fallback` 中文化；`terminal.rs` `normalize_osc_title` MUST 剥离前导盲文 spinner 与符号并补全英文黑名单，且 `PtyEventListener` 保护已有含中文的 `osc_title` 不被纯英文或空标题覆写。

#### Scenario: 中文首句会话不被英文摘要压制且带 spinner 的英文 OSC 标题被清洗拦截
- **WHEN** 用户使用中文首句在支持原生探测的 CLI 中对话，CLI 自动生成英文 `ai_title`/`thread_name` 或通过 OSC 发送 `"✳ Claude Code"` / `"⠋ Working..."`
- **THEN** 原生会话列表与标题探针优先提取含中文的 `first_user` 而非纯英文摘要，空会话不返回英文占位污染运行中终端；`normalize_osc_title` 过滤带符号/spinner 的英文通用标题，且终端已有含中文 `osc_title` 时不会被后续纯英文 OSC 标题闪烁覆盖
