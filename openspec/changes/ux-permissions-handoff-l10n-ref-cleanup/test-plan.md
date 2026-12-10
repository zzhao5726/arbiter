# 体验综合治理自测与验收计划

> **验收范围说明**：本计划仅面向编译构建校验（`cargo check --workspace` / `cargo build`）、打包脚本静态与产物查验，以及桌面端功能/CLI/边界手工验收；不新增单元测试类，不以单元测试命令作为验证步骤。

---

## 1. 基础编译与静态预检

1. **全仓编译检查**：在 `arbiter` Worktree 根目录执行 `cargo check --workspace`，确认 7 个 Crate 零编译错误。
2. **脚本与权限清单语法检查**：执行 `bash -n scripts/package-app.sh` 与 `plutil -lint scripts/macos/entitlements.plist`，确认均无语法错误。
3. **术语与路径泄露静态核查**：对 `crates/arbiter-app/src/` 检索 `proposal_version=`、`design_revision=`、`model_flag`、`env_probe.json`、`~/.arbiter/tmp-merge-worktrees/`、`右侧交付抽屉`、`② 方案`，确认均无命中（保留 Spec 允许的托管根目录与卸载确认真实路径）；确认 `crates/arbiter-app/src/updater.rs` 无 `xattr -cr` 全量剥离调用；确认全仓无 `show_add_project`、`render_add_project_modal`、`empty-input-dir` 残留。

---

## 2. 改造项 1A：macOS 权限签名、防盲扫与废纸篓验证

| 用例编号 | 场景与前置条件 | 操作步骤 | 预期结果 |
| :--- | :--- | :--- | :--- |
| TC-1A-01 | 无证书 ad-hoc 回退打包 | 清空 `ARBITER_CODESIGN_IDENTITY` 后运行打包脚本 | 脚本正常输出 `.dmg` 与 `.tar.gz`，日志提示回退 ad-hoc；`plutil -p Arbiter.app/Contents/Info.plist` 包含 `NSLocalNetworkUsageDescription` 与桌面/文档/下载用途说明 |
| TC-1A-02 | 本机固定自签证书身份锁定 | 在钥匙串准备自签证书，设置 `ARBITER_CODESIGN_IDENTITY` 连续两次不同构建打包 | 跨两次构建分别执行 `codesign -d -r- Arbiter.app`（及内部 `arbiter`/`arbiter-ctl`），Designated Requirement 完全一致且绑定证书身份而非 `cdhash`；依次校验 `arbiter-ctl`、`arbiter` 与 `.app` 均通过 `codesign --verify --strict` |
| TC-1A-03 | `$HOME` 目录防盲扫 | 将 `$HOME` 作为项目根导入 Arbiter，浏览文件树并点击「展开所有目录」，随后在全局搜索弹窗搜索关键词 | 浏览树不触发 `Desktop`/`Documents`/`Downloads` TCC 弹窗；点击全部展开提示拒绝全盘展开 `$HOME`；全局搜索拦截 `$HOME` 盲扫不卡顿、不弹权限弹窗 |
| TC-1A-04 | 显式打开 `~/Documents/<repo>` 放行边界 | 新建并导入 `~/Documents/demo-repo` 作为独立项目根，展开目录并执行全局搜索 | 目录树正常展开、文件内容正常搜出，不受 `$HOME` 守卫误拦 |
| TC-1A-05 | 废纸篓消除访达控制弹窗 | 在 macOS 文件树右键删除任意测试文件移入废纸篓 | 文件成功移入废纸篓，全程**不弹出**「Arbiter 想要控制访达」授权弹窗 |
| TC-1A-06 | Developer ID 正式公证链与 `.tar.gz` 升级安装票据校验（需 Apple Developer ID 凭据环境） | 配置 `ARBITER_CODESIGN_IDENTITY`（Developer ID）与 `ARBITER_NOTARY_*` 凭据执行两次打包并对比 `codesign -d -r-`；解包检查 `.tar.gz` 目录结构；将产出的 `.tar.gz` 经 `updater.rs::install_macos_app_bundle` 安装替换至目标 `.app` 后复核 | 两次构建 DR 一致且含时间戳与 Hardened Runtime；`.tar.gz` 不含 `._*` AppleDouble 污染；打包产物 `.app`/`.dmg` 与**升级替换后的目标 `.app`** 均通过 `codesign --verify --strict`、`codesign -dv --verbose=4`、`codesign -d --entitlements -`、`xcrun stapler validate` 与 `spctl --assess --type exec` |

---

## 3. 改造项 2A：后台自动流转与审查派发闭环验证

| 用例编号 | 场景与前置条件 | 操作步骤 | 预期结果 |
| :--- | :--- | :--- | :--- |
| TC-2A-01 | 默认策略与 `[人工验收]` 隔离回归 | 新建变更保持 `external_code_review = false`，任务列表包含普通任务与 `[人工验收]` 任务 | 不会自动拉起 `code_review:<skey>`；全部自动任务调度均跳过 `[人工验收]` |
| TC-2A-02 | 后台工作区 `[x]` 拦截自动派发审查 | 工作区 A 开启 `external_code_review` 且无在线审查会话；将活跃窗口切至工作区 B（或最小化窗口），由工作区 A 开发终端将 `tasks.md` 某非人工任务改为 `[x]` | 无需点回工作区 A，约 1.5~3 秒内状态机拦截该任务入 `Review` 并还原 `[ ]`，后台静默拉起 `code_review:<skey>` 并完成审查投递；工作区 B 界面快照、Tab 与当前终端焦点完全不被抢占 |
| TC-2A-03 | 同文件幂等去重与无振荡 | 在任务已处于 `Review` 态后再次触发 `tasks.md` 轮询或 `spec sync-design` | 任务保持 `Review` 态且 `newly_intercepted` 不重复触发，不会反复拉起多个 `code_review:<skey>` 或重发审查包 |
| TC-2A-04 | 三级熔断与 `max_auto_review_rounds` 优先级分级验证 | (a) 连续自动推进 > 6 个不同 `task_key` 任务；(b) 默认 `max_auto_review_rounds = 2` 制造单任务连续打回；(c) 调高 `max_auto_review_rounds = 5` 后分别测试「孤立单任务往返」与「穿插其他任务完成清零全局跳数后单任务第 4 次自动打回」 | (a) 跨不同任务正常推进不触发误熔断；(b) 第 3 次打回优先命中人工裁决升级（`escalated = true`，不熔断工作区）；(c) 孤立单任务在第 6 跳命中全局 `MAX_AUTO_HOPS`，穿插并发清零全局跳数时第 4 次打回精确命中 `MAX_SAME_TASK_REJECT_HOPS` 熔断且不向 `inboxes` 写脏消息，时间线记 `review_pending_undelivered` |
| TC-2A-05 | 按 Provider 就绪确认、方向键豁免、强可观测清草稿、全入口脏锁门禁与 25s 超时 | (a) 模拟开启 Bracketed Paste 的慢启动 CLI（冷启动 5s）；(b) 将可取消结构化包投递至处于第二层 `ws.inboxes` 或已单行落盘等待 `\r` 的 `Submitting` 终端，分别测试：「超过 25s 冷启动超时」「`Submitting` 期间传**方向键 `\x1b[A` / `\x1bOA` / paste** 与提交 `\r`」「`0x03`/`\x1b` 取消前**从未上屏回显或延迟回显首帧未渲染** vs 已上屏成功清草稿 vs 清草稿残留」「**阶段 2 复核通过后 `\r` `write_all`/`flush` 返回 IO 错误**」「**置 `draft_dirty_needs_manual_check = true` 后，在解锁前分别触发：(1) 看板/人工直发 `deliver_or_enqueue_locked`、(2) `arbiter-ctl send`（`IpcRequest::Send`）、(3) 冷却确认按钮 `flush_pending_cooldown`、(4) 普通按键（字符/方向键/退格）与顶部「一键立即发送」；最后人工点警示条显式确认解锁**」 | (a) `Submitting` 阶段 `review_delivered` 与 `PersistedCriticDispatch` 均未转正，`BRACKETED_PASTE` + 1200ms 后 `\r` `Ok(())` 才转正；(b) 方向键不误取消；取消须同时满足 `marker_observed_in_grid == true`、清序列写入成功且 250ms 网格移除标记恢复快照方回放延迟输入；无回显不可观测、清残留或 `\r` `write/flush` 报错均丢弃延迟提交、置 `draft_dirty_needs_manual_check = true` 并回报错误；**锁定期间底层 `inject_bracketed_paste*` 与全部上层入口（看板直发、`arbiter-ctl send`、冷却确认、`force_deliver_next_queued`、调度器）均硬拦截——无任何 PTY 正文或 `\r` 提交、无消息被弹出或丢失（直发与 IPC send 安全入队保留）；普通按键可供人工清理草稿但绝不自动清锁；仅人工顶部显式确认解锁或重启终端后原排队消息正常恢复投递** |
| TC-2A-06 | 自动回流不误清熔断 | 工作区某自动链路已熔断，随后触发后台方案挑刺阻塞回流修订 | 修订指令正常发出，但工作区原有熔断状态不被 `dispatch_human_message` 意外清零 |
| TC-2A-07 | 排队及 `Submitting` 阶段切变更、关互审与熔断态手动审查隔离 | 分别在「第一层 `pending_code_reviews`」「第二层 `ws.inboxes`」「等待 `\r` 的 `Submitting` 窗口」三种阶段执行：(a) 切至含同名 `task_key` 变更；(b) 触发 `circuit_broken = true` 或关闭 `external_code_review` 后，分别对比「自动拦截包 `is_auto == true`」与「手动点击派发独立审查 `is_auto == false`」的 `on_before_submit` 与出队行为；(c) 任务离开 `Review`/升版 | (a) 切变更立即清理三层旧变更包，绝不发 `\r` 且按原 `change_key` 条件回滚；(b) 自动拦截包被熔断/关开关立即取消回滚；**工作区处于熔断态或关闭自动互审后，用户主动发起的手动审查 `is_auto == false` 在 `on_before_submit` 与出队均正常放行发出 `\r`**；(c) 任务离场/升版立即中止并清空草稿 |
| TC-2A-08 | 后台挑刺/回流处理中改绑、后台转前台与半成品/旧指纹守卫 | (a) 在后台挑刺或阻塞回流异步构包期间将工作区改绑至变更 B；(b) 后台工作区异步构包/扫描期间用户切回该工作区为活跃前台；(c) 后台工作区触发写盘中止半成品及存量非 `v2:` 指纹 | (a) 异步回调（含无窗口分支）经 `ChangeDispatchToken` 与 `flow_bind_gen` 复核失配立即中止，绝不投递旧指令或清理变更 B 在途标记；(b) 后台转前台且令牌匹配时仅完成单次投递不重发不抢焦点；(c) 后台完整保留中止半成品定格与旧非 `v2:` 指纹静默升级不升版守卫 |
| TC-2A-09 | Critic 持久化唯一派发锁定与五类迟到/重派/重报拒收 | 分别测试：(a) 挑刺包尚在 `ws.inboxes`（`PendingCommit`，未收到 `\r` 提交）时提前上报；(b) 同一终端在前次挑刺**失败/取消/过期或已合法 `Consumed`** 后再次发起第二次（或第 N 次）同版/跨版重派，并用无参裸命令与错误 `--dispatch-id` / 错误报告人上报；(c) **`A→B→A` 切走又切回变更 A** 后原已派发终端迟到上报；(d) 合法消费置 `Consumed` 并**重启客户端**后再次上报同一/旧命令 | (a) `PendingCommit` 未实际 `\r` 提交态直接拒收；(b) 因持久化 `cfg.critic_dispatch_counts_by_agent[agent]` 单调递增永不回减，凡终端有过历史派发（含失败/取消/消费）即置 `require_explicit_dispatch_id = true` 永久拒收无参裸命令，非当前 `Committed` `dispatch_id` 或 `agent_name` 一律拒收；(c) `A→B→A` 后 `cfg.flow_bind_gen` 已递增不匹配旧派发，原 `dispatch_id` 拒收；(d) 消费原子写入 `Consumed` 落盘，重启后无任何旧字段回退放行重复上报 |
| TC-2A-10 | 跨消息熔断触发三层联动清扫与回滚 | 工作区存在已入 `pending_code_reviews` / `ws.inboxes` / 正在等待 `\r` 的自动 `is_auto == true` 审查包，此时另一条不相关人类/回流消息发送连续失败并触发熔断 | `trigger_circuit_break_locked` 统一清扫三层全部 `is_auto == true` 审查（含队列、`ws.inboxes` 及取消 `Submitting` `\r`），并统一执行条件回滚 `review_pending_undelivered`，已熔断后不再有残留自动包延迟发出 `\r` |

---

## 4. 改造项 3A：全应用三层 UI 减噪与 Spec 红线回归

| 用例编号 | 场景与前置条件 | 操作步骤 | 预期结果 |
| :--- | :--- | :--- | :--- |
| TC-3A-01 | P0 看板四阶段核心区减噪 | 依次浏览「需求」「方案（文档/涉及仓库/挑刺与校验）」「开发」「BUG」「交付」主页面 | 「需求」协同模式仅单点显示且无「右侧交付抽屉」；「方案」无 9 分支长导游卡、5 分支自动回流 ≤16 字、无 `proposal_version=`/`design_revision=`；「交付」无风险不显一致性雷达、无干净仓冗余行、无未绑定 3 重重复、无 `SpecHub` 术语 |
| TC-3A-02 | 32 处空态收口检查 | 分别触发无工作区、无变更、无任务、无缺陷（筛选空态）、无提交记录、未加载 OpenSpec 等空态 | 有紧邻行动按钮或加载态的空态均无副标题，其余副标题均 ≤12 字 |
| TC-3A-03 | P1/P2 减噪与红线保留 | 检查任务时间轴与详情横幅、缺陷详情、顶栏与 Spotlight、左侧栏、设置与 LSP 弹窗 | 版本胶囊收纳紧凑；Spotlight 无底部教学栏、搜索按钮仅保留图标+`⌘P`；侧栏无项目计数灰块且字号统一 `text_xs()`；所有弹窗无内部路径/配置键泄露；侧栏 `@agent_name`、Tooltip 首行、5 主 Tab、离线 `Doing` 恢复横幅与空闲提示条完整保留 |
| TC-3A-04 | 根项目导入去重与跨平台直达原生目录选择器（v6 方案 C） | 在 macOS 与至少一个非 macOS 平台（Windows 原生文件夹选择框或 Linux `xdg-desktop-portal` 目录选择器）清空项目进入侧栏无项目空态，依次查看空态卡片并分别点击空态主按钮、侧栏顶栏导入图标与系统菜单「添加根项目...」 | 空态卡片仅展示 1 个主按钮「导入项目」（无「手动输入路径...」次按钮）；3 处入口均一步直达系统原生目录选择器且不再弹出应用内「导入项目」中转弹窗；在 macOS 选择器内通过鼠标或 `⌘⇧G`、在 Windows/Linux 选择器内通过点击或地址栏选定目录后均正常导入根项目 |
| TC-3A-05 | 取消目录选择零副作用与默认安装包无 `PATH` 报错恢复路径验收（v6 方案 C） | (a) 通过空态/顶栏/菜单三入口弹出系统原生目录选择器后点击取消或按 `Esc`；(b) 在 **macOS `.app`（如 `/Applications/Arbiter Beta.app/Contents/MacOS/arbiter`）或 Windows `%LOCALAPPDATA%` 默认安装环境、`PATH` 中无裸命令 `arbiter`、且安装路径与目标项目路径均含空格（已有既有项目写入 `projects.json`）** 下，触发 `prompt_for_paths` 返回 `Ok(Err(e))` 或通道关闭 `Err(_)`，点击「复制命令」→ 正常退出当前 Arbiter → 在终端粘贴并替换占位路径执行；另测一次传入非法不存在目录路径启动 | (a) 取消选择后无导入副作用、既有项目列表与活跃工作区保持不变且不弹出错误提示；(b) 报错或通道中断后弹出**常驻通知条（等待 >6 秒仍不消失）**，保留原始错误原因、展示基于当前实际安装可执行路径正确加引号的可复制恢复命令与「复制命令」按钮并明示先正常退出当前实例；先正常退出再执行复制的含空格路径命令后，新项目成功导入并**立即成为活跃项目**，`projects.json` 原有项目完整保留无并发覆写丢失；非法路径启动后界面明确暴露原始错误原因不静默吞错 |

---

## 5. 改造项 4A1 + 4A2 + 4B1：提交中文化、阶段交付 AI 提交说明与会话标题中文化

| 用例编号 | 场景与前置条件 | 操作步骤 | 预期结果 |
| :--- | :--- | :--- | :--- |
| TC-4A-01 | 自动 Git（含未配置报错、`FETCH_HEAD` 与远端删分支保护）与归档提交中文化 | 依次执行单/多仓拉取（测试：(1) 自定义 upstream；(2) **远端已删除对应分支且未开启 `fetch.prune`（本地仍留过期 `@{u}` 引用）**；(3) 未配置整合策略分叉；(4) 显式 `pull.rebase=false`/`pull.ff=false` 分叉；(5) `pull.ff > merge.ff` 与 `pull.autoStash > merge.autoStash`；(6) `rebase`/`ff=only`/`squash`；(7) Fast-Forward 脏工作区 + `autostash`；(8) 多 `branch.<cur>.merge`）、合并冲突与归档 | 单一 upstream 经 `git fetch` 解析 `FETCH_HEAD` 唯一非 `not-for-merge` OID 整合，**远端删分支致 `FETCH_HEAD` 无目标时不误用过期 `@{u}` 报已最新或合并旧提交，直接回退 `git pull --no-edit` 保留原生报错**；未配置策略分叉与多 `branch.<cur>.merge` 保留原生报错/语义；快进与合并均透传 `--[no-]autostash`；合并与归档输出准确中文提交 |
| TC-4A-02 | `commit_template` 生效检查 | 在项目设置配置自定义 `commit_template`（含 `{slug}/{change_id}/{repo}/{title}`），打开阶段交付 | 弹窗预览显示正确中文示例；阶段交付规则初稿按配置模板渲染且折叠缺失占位符 |
| TC-4A-03 | 默认不外发、FSMonitor/选集外过滤器零触发、空有效选集早退防扩扫与等价采集 | (a) 默认打开交付与 `Diff` 页；(b) 在测试仓配置 `core.fsmonitor` 与「未勾选脏文件 A 挂载 `filter.sentinel.clean`/`process` 哨兵」，分别触发选集内 B 采集与带过滤器文件 C 降级；(c) 构造**无 HEAD 首提交含 `AD` 路径（分别测试「仅单独勾选 `AD` 且同仓存在未勾选改动 `E` 及未勾选 `filter.sentinel` 脏文件 `A`」双路径——部分提交与 AI `✨` 采集，以及「`AD` 与新增文件 `D` 同批勾选」）**/重命名单端/`foo[1]*.rs`/未跟踪符号链接并对照部分提交 | (a) 默认打开绝不外发 Diff；(b) 选集 B 成功且全程 `core.fsmonitor` 与未勾选文件 A 过滤器零触发，选集 C 命中活跃过滤器立即降级；(c) **`populate_selected_temp_index` 过滤无 HEAD `AD` 后对 `effective_add_paths.is_empty()` 直接跳过 `git add -A --`（禁扫全仓），仅勾 `AD` 时部分提交按无可提交变更退出且绝不纳入文件 `E`，AI 采集返回空 Diff 沿用本地初稿且绝不触发未勾选过滤器 `A`**；`AD + D` 混合勾选正常提交/采集并收尾 `reset HEAD`，`.git/` 零写入 |
| TC-4A-04 | 页面隔离、`✨` 手动生成、`--no-abbrev` 截断后指纹失效与统一防手改覆盖 | 在「阶段交付」与 `Diff` 页分别测试点击 `✨`、同指纹缓存复用、切换勾选集合/切工作区令旧请求失效、**在超过 12KB 截断点之后的同长度修改（含 SHA-1/SHA-256 仅第 8 位之后变化）并刷新重新点击 `✨`**，以及**在自动和手动 `✨` 生成等待期间立即编辑对应输入框** | 两页面缓存与输入框严格隔离互不串台；`--raw --no-abbrev` 全长 OID 捕获截断点后的同长度单字节修改并刷新生成（不误命中旧缓存）；勾选变化或切换时旧请求失效；**只要生成期间用户修改了输入框，无论是自动触发还是手动 `✨` 触发的迟到回调一律丢弃，绝不覆盖手改内容** |
| TC-4A-05 | 4 层 Fail-Closed `codex` Seatbelt 沙箱门禁、禁连 `claude` 与降级兜底 | (a) 在 `~/.codex`、`hooks.json`、`config.toml` 或 `/etc/codex` 预埋探针/受管策略后测试；(b) 用仅保留 `claude`/`agy`/`gemini`、非 Apple/OpenAI 签名的伪造 `codex` 包装脚本、`/etc/codex` 存在或 Seatbelt 下探测失败的场景测试 | (a) 仅对 macOS 官方签名 `codex` 放行：经 `/usr/bin/sandbox-exec` Seatbelt 隔离（禁写隔离根外、禁子进程 `process-exec*`、仅含 `auth.json` 的空 `CODEX_HOME`、禁读受管配置与业务仓）运行后业务仓零写入、预埋探针零触发、Codex 会话持久化目录零新增记录；(b) `claude`/`agy`/`gemini` 与未通过任一 4 层校验的脚本/状态均被 Fail-Closed 拦截，绝不收到源码 Diff，界面轻提示并保留本地初稿不阻塞提交 |
| TC-4A-06 | 显式开启阶段交付自动开关行为 | 手动将阶段交付顶部「AI 生成提交说明」开关开启后进入含未提交变更的交付页（本机有通过 4 层门禁的 macOS 官方签名 `codex`） | 仅在用户显式开启开关后自动触发单次基于真实勾选 Diff 的生成（Diff 页依然仅手动触发 `✨`） |
| TC-4B-01 | 历史中文会话重开、重启恢复与跨区移动保活 | (a) 从侧栏重新打开已退出的历史 `auto_titled = true` 中文标题会话；(b) 重启应用经 `restore_saved_terminal` 恢复历史中文标题终端；(c) 将历史中文标题会话移动到其他工作区，均等待 10 秒后检查 `~/.arbiter/workspaces/<ws>/sessions.json` 与 `terminals.json` | 会话重开、重启恢复与移动后均保持原中文标题；`restore_saved_terminal` 恢复瞬间即同步把恢复标题及 `auto_titled`/`custom_title` 回写至 `sessions.json` 与 `terminals.json`，后台探针 10 秒内不再将其覆写回英文原生摘要或占位符 |
| TC-4B-02 | 4 条漏设链路中文标题验证 | 分别触发「Bug 归因」「Bug 方案修订」「自检失败修复」「Git 冲突 AI 合并」派发 | 4 条链路拉起或复用的目标终端均自动获得中文标题 |
| TC-4B-03 | 原生中文优先与 OSC 清洗 | 用中文首句在支持原生探测的 CLI 对话（CLI 摘要为英文），以及终端收到 `"✳ Claude Code"` / `"⠋ Working..."` OSC 标题 | 原生列表与探测优先显示中文首句；空会话显示中文 `"未命名会话 (...)"`；带 spinner/符号的英文应用 OSC 标题被过滤，已有中文 OSC 标题不被后续纯英文 OSC 覆写 |

---

## 6. 改造项 5A：只读参考仓去审批化与静默防重复预检

| 用例编号 | 场景与前置条件 | 操作步骤 | 预期结果 |
| :--- | :--- | :--- | :--- |
| TC-5A-01 | 新建工作区与涉及仓库 UI 精简 | 打开「新建工作区」弹窗，并在 Worktree 下进入「方案 → 涉及仓库」与「调整子仓」面板 | 不再展示任何「只读参考」「参考仓建议」「转为只读参考仓」「取消参考」入口；右侧顶部提示聚合根其余子仓天然只读 |
| TC-5A-02 | 冗余仓二选一与 `Reference --pause` 兼容 | 模拟上报 `redundant` 建议，并在终端执行旧命令 `arbiter-ctl repo suggest <repo> --kind reference --pause --reason "test"` | 冗余仓仅展示「移除 Worktree」「保持不变」二选一；`--kind reference --pause` 命令返回成功告知已天然只读，既不写入 `repo_scope_suggestions` 也不置暂停状态；看板不渲染任何参考仓审批卡 |
| TC-5A-03 | 按变更隔离跳过预检、改绑不抑制与存量 `ref_repos` 平滑迁移 | (a) 在绑定变更 A 的 Worktree `proposal.md` 提及未挂载仓 `repo-x` 后点击「生成方案」并点击「跳过继续」；再次对变更 A 点击「生成方案」；(b) 将同一 Worktree 经 `switch_flow_to_change` 改绑至同样提及 `repo-x` 的变更 B 并点击「生成方案」；(c) 构造含存量 `WorktreeSpec.ref_repos = ["repo-x"]` 的旧 `projects.json`，分别验证原绑定变更与改绑新变更 | (a) 首次弹出预检条并静默记录至变更 A `FlowRuntimeOverlay.precheck_ignored_repos`（不写 `WorktreeSpec.ref_repos`），变更 A 再次点击不重复弹窗；(b) 改绑至变更 B 后正常弹出 `repo-x` 预检确认条，不被变更 A 抑制；(c) 存量 `ref_repos` 仅在首次打开原绑定 `change_slug` 时一次性平滑迁入原变更，不抑制改绑新变更；显式挂载后同步从当前变更与存量 `ref_repos` 剔除 |
| TC-5A-04 | 存量 `Reference --pause` 与 `Missing --pause` 混合迁移验收 | 构造含存量 `Reference (Pending, paused_planning=true)` 与真实 `Missing (Pending, paused_planning=true)` 混合（以及仅含存量 `Reference --pause`）的 `flows/<slug>.json` 并加载工作区 | `load_overlay_disk` 自动将存量 `Reference` 迁移为 `Dismissed + paused_planning=false`；混合场景下 `pending_paused_count` 仅计入有效 `Missing`，决策解决该 `Missing` 后规划立即恢复续跑；纯存量 `Reference --pause` 不再误报暂停横幅或阻断续跑 |
| TC-5A-05 | CLI `repo add` 联动清理与挂载后重绑守卫 | (a) 对曾触发 `Missing` 并记入 `precheck_ignored_repos` 的变更依次执行 UI `mount_sub_repos_batch` 与 CLI `arbiter-ctl repo add` 挂载该子仓，随后再从 worktree 卸载该子仓并触发 precheck；(b) 在 `mount_sub_repos_batch` 异步挂仓完成前将工作区改绑至另一变更 B | (a) UI 批量挂载与 CLI `repo add` 均调用 `on_repos_mounted_cleanup_precheck_ignored` 按 `origin_change_key` 清理已挂载子仓记录；后续卸载再检可正常重触发 `Missing` 诊断；(b) `PostMountPlanBundle` 与 `PlanPrecheckPrompt` 校验 `(ws_id, spec_root, change_key, bind_gen)` 失配后中止派发，绝不把变更 A 的规划包投递到变更 B |

## 7. 模型发现修正与 Paseo 式可编辑模型配置验收（修订 1A + 2A）

| 用例编号 | 验证场景 | 操作步骤 | 预期结果 |
| :--- | :--- | :--- | :--- |
| TC-MODEL-01 | 展示名隔离与各 Provider 真实模型识别 | (a) 在 `~/.gemini/antigravity-cli/settings.json` 仅存展示名（如 `"Orchestrator (Neon)"`）触发模型列表拉取与 `agy` 终端启动；(b) 检查含 `via ...` 的 `codex` 缓存、切不同 `ANTHROPIC_BASE_URL` 网关下的 `claude` 模型发现以及 `gemini` 模型发现 | (a) 无法映射为真实模型 ID 的展示名仅作 UI 展示，绝不注入 `--model` 启动参数；(b) `codex` 正确读取 `model` 并隔离未配 `model_provider` 的代理条目；`claude` 切换网关立即失效旧缓存；`gemini` 正常产出真实可选模型 |
| TC-MODEL-02 | 搜索过滤防自由文本误注 | 打开模型选择器 `render_searchable_model_picker`，输入部分关键字后按 `Enter`；再输入非完整列表模型文本验证显式确认前后的行为 | `Enter` 优先选中当前高亮或首个合法匹配条目，绝不直接将搜索框自由文本透传为 `--model`；仅显式点击「使用自定义模型 ID」且通过 `is_valid_cli_model_id` 校验时才写入 |
| TC-MODEL-03 | Paseo 样式、`efforts` 注入与 `UserOnly` 编辑闭环 | 打开「✎ 编辑模型」，为某 Provider 新增含自定义展示名、`efforts` 列表的模型并将来源模式切换为 `UserOnly` 后保存，随后选择模型与推理强度启动终端 | 变更立即写回 `~/.arbiter/providers/<id>.toml` 并刷新下拉列表，UI 双行展示「展示名 + 等宽真实 ID」，再次发现不覆盖用户配置，`build_launch_command_with_model` 按 `effort_flag` 正确注入推理强度 |

## 8. 无 Stop-Hook CLI 冷启动、出队失败与分级队列保护验收（修订 3A）

| 用例编号 | 验证场景 | 操作步骤 | 预期结果 |
| :--- | :--- | :--- | :--- |
| TC-DISPATCH-01 | 无 Stop-Hook CLI `Starting` 防抢跑 | 拉起 `codex`/`gemini`（无 Stop-Hook）处于 `Starting` 渲染首帧横幅瞬间，分别由 `human_sender` 与 A->B 自动流转发送消息 | `Starting` 不因 `visible_change` 错翻为 `Busy`，所有消息先安全入 `ws.inboxes[target]`，待 `TermMode::BRACKETED_PASTE` + 静默门禁或 `explicit_ready` 转为 `Idle` 后再自动出队投递，首条输入零丢失 |
| TC-DISPATCH-02 | 出队注入报错回滚与禁止伪造 `delivered` | 在 `start_scheduler_loop` 出队注入阶段模拟终端已关闭或 PTY 写入返回 `Err`，检查终端收件箱、重试状态与任务时间线 | 消息自动 `push_front` 回滚至 `ws.inboxes[target]`、递增 `retry_count` 与 `next_retry_at` 退避，绝不写 `"delivered"` 时间线也不静默丢弃 |
| TC-DISPATCH-03 | 25s 冷启动超时 / 熔断分级队列保护与顶部「一键立即发送」统一行为 | (a) 构造停留在 `Starting` 超 25s 且收件箱混有普通派发包与自动 `CodeReview` 包的 B 终端；(b) 当终端分别处于 `WaitingApproval` 与 `Starting`（以及队首为已切变更失效审查包、普通派发包）时点击顶部「一键立即发送」触发 `force_deliver_next_queued` 与「丢弃队列」 | 仅自动 `CodeReview` 包在超时/熔断时被条件清理回滚，普通派发保留并展示顶部计数条；`force_deliver_next_queued` 与自动出队共用检测：`WaitingApproval` 绝不跳过，失效审查包直接丢弃并条件回滚不注入 PTY，普通包仅 `\r` 真正 `Ok(())` 后记 `"delivered"` 且失败按上限重试保留或丢弃；熔断态不空拉新 B 终端 |

## 9. 挑刺自动回流次数配置与审核范围红线验收（修订 4B + 4）

| 用例编号 | 验证场景 | 操作步骤 | 预期结果 |
| :--- | :--- | :--- | :--- |
| TC-REPLAN-01 | 全局默认 2 次、工作区独立覆写与解耦 | 在未单独配置的工作区 A 连续触发挑刺 `Block` 至第 3 次；同时验证「阶段协同设置」修改全局默认与在工作区 B 独立调整 `auto_critic_replan_max_rounds` 后对 `max_auto_review_rounds` 的影响 | 工作区 A 默认自动回流 2 次后第 3 次提示达上限；工作区 B 独立覆写为 3 次且 `design_view.rs` 展示覆写计数及「恢复全局」，全过程不影响代码审查 `max_auto_review_rounds` |
| TC-REPLAN-02 | 达上限后调高回流次数自动恢复闭环 | 当变更因用尽旧上限（如 `2/2`）停止自动回流后，在工作区看板或全局设置调高 `auto_critic_replan_max_rounds` 至 `4` | `AutoChainKind::Replan` 退避计数立即清除并触发 `mark_workspace_spec_dirty`，当前未决 `Block` 变更自动恢复触发下一次自动回流修订 |
| TC-SCOPE-01 | 方案挑刺范围守卫与多轮复审聚焦 | 派发 `flow_dispatch_design_critic` 与 `dispatch_critic_block_revision`，检查注入 Prompt；再模拟 `design_revision > 1` 的复审派发 | 派发正文完整包含 `OPENSPEC_DESIGN_CRITIC_SCOPE_GUARD`，明确禁止要求重构无关历史代码、追加范围外需求或以非目标项/纯风格 `block` |
| TC-SCOPE-02 | 代码审查范围守卫、并行交接包双区块归属区分与已提交改动覆盖 | 在**任务 A 与任务 B 并行共用 Worktree 且存在用户未提交脏改动**的场景下，任务 A 先 `git commit` 部分改动，随后分别执行：(a) `arbiter-ctl spec submit` 显式传入 `--files`/`--commits`；(b) 未传可选参数直接提交 | (a) 交接包「区块 A：本任务已确认改动范围」精确列出任务 A 声明文件与提前提交的 `git show` Diff；(b) 「区块 B：工作区当前改动快照」保留未暂存/已暂存/未跟踪与 `base..HEAD` 摘要并**明确标为候选参考（非完整或独占任务边界）**，未传区块 A 时绝不将任务 B 或用户脏改动宣称为任务 A 边界，且 `CODE_REVIEW_SCOPE_GUARD` 禁止对无法归属共享改动 `reject` |

## 10. 需求与技术方案窗口 `phase_tag` 硬隔离及去撞名验收（修订 5A）

| 用例编号 | 验证场景 | 操作步骤 | 预期结果 |
| :--- | :--- | :--- | :--- |
| TC-ISOLATION-01 | 需求/方案硬隔离、严格前缀迁移、工作区级首次锁标与同名终端零串台 | (a) 新会话正常流转；(b) 构造旧 `terminals.json`（含 `auto_titled = true` `"需求探索 · ..."` 与 `auto_titled = false` `custom_title = "需求讨论"`/`session_title = "需求自由"` 的 `planning` 会话），重启恢复后触发 `Hub` 后台规划唤醒；(c) 先在工作区 A 选中无标签自由终端 `codex-1`（`phase_tag = None`）经 `ExistingSession` 派发需求后再试对侧/后台唤醒及错阶段选端；(d) **同时存在工作区 A（无标签 `codex-1`）与工作区 B（`phase_tag = "planning"` 同名 `codex-1`），分别在 A 执行 `ExistingSession` 首次绑定与 `ReusePhase`，核查两区状态、磁盘及 B 的后台规划路由** | (a) 需求带 `requirement`，方案/`Hub` 仅匹配 `planning`；(b) 严禁读 `custom_title`，仅 `auto_titled == true` 按受信任前缀迁移 `"requirement"`，其余降级清 `None` 并写盘 `phase_tag_migrated = true`；(c) 错阶段直连遭拒，A 中 `codex-1` 首次 `ExistingSession` 后锁死 `"requirement"`；(d) **工作区 A 经按 `WorkspaceId` 作用域 API 仅锁定 A 的 `codex-1` 并落盘 `A/terminals.json`（含 `phase_tag_migrated = true`），工作区 B 同名 `codex-1`（`planning`）内存态、`B/terminals.json` 与 `Hub` 后台规划路由完全不受影响、零串台**，保持 3 槽模型配置零迁移 |
| TC-ISOLATION-02 | 自动窗口标题与侧栏 Stage Tooltip 去撞名 | 依次触发需求侧 4 类入口、技术方案生成与暂停续跑，检查终端标题与 `workspace_rail.rs` 侧栏悬停提示 | 需求侧标题清晰显示 `需求孵化` / `需求提案` / `需求探索` / `需求修订`，技术方案侧统一显示 `技术方案`（无 `"方案规划"`），侧栏 Tooltip 分别显示 `阶段: 需求` 与 `阶段: 技术方案` |

## 11. Mermaid 图表缩放防畸变与全屏/内联拖拽平移验收（修订 6：1A + 2A + 3A）

| 用例编号 | 验证场景 | 操作步骤 | 预期结果 |
| :--- | :--- | :--- | :--- |
| TC-MERMAID-01 | 深浅主题基准字号一致与高倍清晰度 | 在深色与浅色主题间切换查看同一流程图及 `pie`/`mindmap`/`gitGraph` Mermaid 图表，并在全屏 Lightbox 分别放大至 `200%`、`400%` | 切换深浅主题后文字基准字号（`14.0`）与图表逻辑尺寸保持一致不跳变；特殊图表无 `max-width` 异常截断，高倍及 Retina 屏文字边缘清晰锐利不糊 |
| TC-MERMAID-02 | 全屏 `Fit` 上限 `100%`、低倍率锁基准回缩与内联 `60%..=100%` | (a) 全屏 Lightbox 打开小图；(b) 将窗口缩窄/矮后打开超长或超宽大图（例如在约 `960×540` 画布打开 `2000×3000` 图表，完全适应需约 `18%`），在 `18%` 基础上使用 `⌘/Ctrl + 滚轮` 小幅放大至仍低于 `25%`（如 `19%`–`22%`），随后反向向下滚动，并测试 `-`/`+` 按钮；(c) 在不同宽度面板（如 Code 预览与弹窗）打开同一超宽 Mermaid 图 | (a) 全屏 `Fit` 对小图锁定 `100%` 不自动放大字号；(b) 超大图基于实测 `canvas_bounds` 等比缩小至约 `18%` 完整展示、零裁切，顶栏显示 `Fit · 18%`；`manual_min_scale` 在进入手动缩放时锁为 `0.18` 不随帧上移，小幅放大至 `19%`–`22%` 后反向滚轮可平滑回缩至 `18%` 且指针锚点稳定；`-` 按钮在 `18%` 禁用、在 `22%`/`25%` 时可步退至 `18%`，`+` 从低于 `25%` 步进至 `25%`；(c) 内联极宽图 `Fit` 压缩不低于 `60%`，首帧与跨面板切换无跳变 |
| TC-MERMAID-03 | 全屏画布左键拖拽跟手、松手防粘手与缩窗自动重钳位 | (a) 在全屏 Lightbox 画布内按住左键拖拽图表至角落极限；随后按下左键拖到顶部工具栏、遮罩区或桌面窗口外再松手；(b) 在较宽画布（如宽 `1200px`）中将较小图表（如宽约 `200px`）平移至右/下边缘极限后，直接将窗口缩小（如缩至宽 `600px`），期间不进行任何拖动或滚轮操作 | (a) 画布内左键拖拽实时跟手，受 `clamp_pan` 钳位保留可拾取边角不拖飞；无论在卡片内、工具栏还是窗口外松开左键，光标立即由 `ClosedHand` 复位为 `OpenHand`，绝不粘手；(b) 缩窗后无须任何拖动或滚轮操作，渲染与状态即自动按新视口与渲染尺寸重钳位，图表仍在画布内保留可拾取区域且后续交互不跳变 |
| TC-MERMAID-04 | 触控板平滑缩放、指针锚点、滚轮平移与内联卡片左键拖拽 | (a) 全屏下用 macOS 触控板轻滑 `⌘/Ctrl + 滚轮`，再松开修饰键双指滑动；(b) 内联超宽/放大 Mermaid 卡片超出容器时左键拖拽与滚动条浏览 | (a) `⌘/Ctrl + 滚轮` 缩放平滑连续不直冲 `400%`/`25%` 且围绕鼠标指针缩放，不按修饰键双指滚动平滑平移画布；(b) 内联卡片溢出时支持左键流畅拖拽平移且移出松手不粘手，原滚动条正常可用 |
| TC-MERMAID-05 | 同文档重复 Mermaid 块与同类宿主多宽度并发实例严格隔离 | (a) 同一 Markdown 文档内放入两段源码完全相同的超宽 Mermaid 代码块，分别对第一块执行缩放与左键拖拽，检查第二块状态与按钮点击；(b) 同时显示同一宿主类别下两个不同宽度的 Markdown 容器（如 `plugin_view.rs` 两个不同宽度 `UiNode::Markdown` 面板，或双窗口打开同一文档）渲染同一 Mermaid 源码 | (a) 同文档两块相同 Mermaid 图拥有各自独立的 GPUI `ElementId` 与缩放/滚动/拖拽态，操作第一块绝不影响第二块；(b) 两个不同宽度同类宿主容器及多窗口之间各自保留实测宽度与独立 `Fit`/手动缩放及拖拽偏移，不出现宽度互相覆写触发 `window.refresh()` 反复跳变，且底层 SVG/栅格内容缓存共享无多余重算 |


---

## 12. 修订 7A：macOS `.dmg` 自更新禁跟符号链接与挂载清理验收

| 用例编号 | 验证场景 | 操作步骤 | 预期结果 |
| :--- | :--- | :--- | :--- |
| TC-7A-01 | 含 `/Applications` 符号链接 `.dmg`/`.tar.gz`/`.zip` 自更新替换 `Arbiter Test.app` / `Arbiter.app` 与安装后清理卸载失败保底 | 在 `/Applications` 安装旧版 `Arbiter Test.app`（及正式版 `Arbiter.app`），分别构造含 `Applications -> /Applications` 符号链接的 `.dmg`、`.tar.gz` 与 **`.zip`** 更新包触发安装；并在替换 `.app` 成功后注入一次 `hdiutil detach` 清理失败 | `find_app_bundle_in_dir` 直接命中直属 `.app` 并跳过符号链接；`ensure_bundle_inside_root` 在 `.dmg`/`.tar.gz`/`.zip` 全部入口通过；**安装成功后清理卸载失败仅写告警日志跳过清理，绝不回滚已安装成功的新版应用**；清除 `com.apple.quarantine` 后成功重启为新版 |
| TC-7A-02 | 挂载点 `canonicalize`/含空格/叠挂识别防误删与祖先后代越界拦截 | (a) 在更新目录分别模拟「普通残留目录」、**「含空格且经 `/tmp -> /private/tmp` 软链指向的真实挂载占用 `mnt`（对比安装前 `hdiutil detach -force` 失败 vs 叠挂返回退出码 16 但二次检查已实际卸载）」**；(b) 在 `.dmg`/`.tar.gz`/`.zip` 中构造 `src_app` 位于 `target_app` 子目录/互为祖先后代或符号链接触发 `install_macos_app_bundle` | (a) `is_macos_mountpoint` 经双方 `canonicalize` 与末段制表符切分精确识别含空格挂载路径：普通残留及叠挂误报错但二次检查已卸载者清理重建；安装前真正仍在挂载且 detach 失败时立即报错中止（严禁 `remove_dir_all`）；(b) `ensure_bundle_inside_root` 在备份旧包之前拒绝符号链接及祖先后代越界路径，确保零自毁 |

## 13. 修订 7B + 修订 10：测试版勾选只读纯结构导入正式版项目与工作空间验收（1A + 2C）

| 用例编号 | 验证场景 | 操作步骤 | 预期结果 |
| :--- | :--- | :--- | :--- |
| TC-7B-01 | 双风味入口严格隔离验证与自导入守卫核查 | 分别启动 `Arbiter`（`Standard`）与 `Arbiter Test`（`Test`），检查无项目空态卡片、含项目侧栏顶栏（含 tooltip）与系统「文件」菜单；并静态核查 `standard_import.rs` 中 `scan_standard_flavor_for_import` 与 `import_selected_from_standard` 入口均首行调用 `ensure_distinct_homes`（基于 `crate::normalize_compare_path` 对同路径/符号链接/大小写别名报错拒入；桌面端 `ARBITER_HOME` 指向 `~/.arbiter` 由 `TC-9-01` 风味守卫自动回退覆盖） | 正式版完全不渲染导入按钮、不注册菜单项，无项目空态严格保持唯一 `导入项目` 主按钮；测试版三处入口均正常显示（顶栏 tooltip 为「从正式版导入项目与工作空间」）并唤起「从正式版导入项目与工作空间」弹窗；静态核查确认两处入口均首行执行同路径自导入守卫 |
| TC-7B-02 | 纯只读默认全选预览（无会话计数）与取消零副作用 | 在正式版保留多个项目（含遗留未回填 `worktree-bases`、工作空间与运行中终端会话），在测试版打开导入弹窗查看列表后，先取消勾选某项目并点「取消」 | 弹窗默认全选所有正式版项目，每行仅显示项目名、路径与「工作区 N」（绝不显示会话数）且附「仅导入项目与工作空间，不导入会话及历史运行数据」提示；取消或关闭后测试版无新增数据，且正式版 `~/.arbiter/` 内全部文件 `mtime` 与内容字节零变化 |
| TC-7B-03 | 当前活跃 `ProjectStore` 合并、全新 UUID、侧栏 `refresh_rail_spec_overview` 刷新与绑定前零私有文件写入 | 在正式版存在项目、Worktree（`worktree-bases.json`）、`sessions.json`/`terminals.json`、`spec_flow.json`/`flows/*.json`、基线快照、`bugs[].attachments` 与 `discoveries.json`（对应物理代码仓含 `openspec/` 变更）条件下，在测试版确认导入后**先**检查测试版工作区目录及左侧栏变更概览，**再**手动在看板绑定变更读取物理仓 `openspec/` 方案与任务进度，随后通过新建/重命名其他项目触发应用正常 `ProjectStore` 写盘并重复执行第二次导入 | 无需重启原地显示导入项目、Worktree 基准及左侧栏磁盘 `openspec/` 变更概览（看板在手动绑定变更后加载对应方案与任务进度）；新建工作区全部分配全新 `Uuid::new_v4()`（无双「默认」空间）；**确认导入后、手动绑定变更或开启会话之前，测试版工作区目录零新增或零改写 `sessions.json`/`terminals.json`/`spec_flow.json`/`flows/*.json`/基线快照/缺陷附件/`discoveries.json`，亦禁写全局 `sessions_v2_migrated` 且正式版零写入**；完成通知仅汇总项目与工作区计数（无历史会话统计及冗余告警）；后续 `ProjectStore` 保存绝不覆写丢失刚导入数据；重复导入零重复 |
| TC-7B-04 | 源码符号清理与 `suppress_auto_replan` 兼容反序列化核验 | 检查 `standard_import.rs` 与 `lib.rs` 导出并尝试以含旧 `suppress_auto_replan: true` 的局部 `flows/*.json` 启动测试版 | `standard_import.rs` 与 `modals.rs`/`state.rs`/`workspace_rail.rs` 无会话/私有文件导入逻辑与计数文案；`CriticVerdict` 对存量 `suppress_auto_replan` 字段仍可无损反序列化且不再被导入路径写入 |

## 14. 修订 7C：复用同阶段会话按阶段开关前置原生压缩与原生排队验收

| 用例编号 | 验证场景 | 操作步骤 | 预期结果 |
| :--- | :--- | :--- | :--- |
| TC-7C-01 | 分阶段持久化开关、`Idle` 独立提交前置压缩与原生排队衔接（`claude` / `codex` / `agy`） | (a) 在全局阶段路由弹窗（`modals.rs`）与工作区 Popover（`board/mod.rs`）分别核验并修改 `planning` / `critic` / `implement` 的 `pre_compact_on_reuse` 开关（含点击工作区「恢复全局」），重启应用确认配置持久化；(b) 将对应阶段开关置为开启后，确保目标终端处于 `TerminalState::Idle`，通过 `ReusePhaseSession`（`planning` / `critic` / `implement`）与自动复用在线 `code_review:<skey>`（归属 `critic`）分别向实装 CLI `claude`（2.1.340）、`codex`（0.175.0 默认模式，不改内置参数）及 `agy`（1.5.27 默认 `Queue` 模式）派发新提示词，记录 PTY 写入序列与 CLI 实机输出；(c) 仅关闭 `critic` 开关同时保持 `planning` 开启，再次触发 `code_review:<skey>` 自动复用及规划复用对比 | (a) 三阶段开关均可独立切换并写入 `~/.arbiter/stage_agent_routes.json` / `spec_flow.json`，默认值均为 `false` 关闭且工作区「恢复全局」同步重置；(b) 先单行独立写入 `/compact\r`（绝不与提示词合并入同一段 bracketed paste），随后按现有 `inject_bracketed_paste` 路径发送新提示词：`claude` 显示排队提示并在压缩完成后自动开始下一轮；`codex` 0.175.0 按 PR #15259 原生排队衔接；`agy` 默认 `Queue` 模式等待 `/compact` 回合结束后顺次执行新提示词；(c) 关闭 `critic` 后 `code_review:<skey>` 与 `critic` 复用不再发 `/compact` 直接投递提示词，`planning` 仍正常前置压缩 |
| TC-7C-02 | 非 `Idle` 跳过、写失败/未声明无感回退及全范围豁免（含用户手动 `/compact`） | (a) 目标终端分别处于 `Busy`、`Starting`、`WaitingApproval`（含 `codex` 任务进行中禁用 `/compact`）且对应阶段开关开启时，触发复用派发与看板/IPC 投递；(b) 分别测试 Provider 未声明 `compact_cmd`（`None`）、用户 TOML 显式置 `compact_cmd = ""` 以及注入 `try_submit_pre_compact_if_idle` 写入失败；(c) 在阶段下拉框手动选 `ExistingSession`、新建 `SpawnNew`、任务显式指定 `task.reviewer`/`preferred_reviewer`，以及用户在终端网格直接手动键入 `/compact` 并回车 | (a) 全部非 `Idle` 状态均严格跳过前置压缩（零写入 `/compact`），提示词完全按现有排队/派发路径处理，`codex` 任务进行中零报错；(b) 均静默无感回退，直接走现有 `inject_bracketed_paste` 投递原提示词，不阻断派发、不弹错误提示；(c) `ExistingSession`、`SpawnNew`、显式 `task.reviewer` 零触发自动前置压缩；用户手动 `/compact` 行为与改前完全一致 |
| TC-7C-03 | 压缩回合边界实测（Stop Hook / 短暂空闲判别、`agy send-immediately` 与 `gemini`/`opencode` 默认禁用） | (a) 在开启前置压缩条件下实机观察 `claude`（2.1.340）与 `agy`（1.5.27 默认 `Queue`）在 `/compact` 压缩回合结束瞬间的状态事件：核查是否触发 Stop Hook 置 `Idle`，以及此时若工作区存在后续入队消息或待触发自动审查时调度器的实际动作；(b) 实机观察无 Stop Hook 的 `codex`（0.175.0）在 `/compact` 回合结束至排队提示词开始执行之间是否短暂判为 `Idle` 及对应调度表现，并验证不误触发任务 `Done`/`Review`；(c) 在 `agy` 启用 `queuedMessages=send-immediately` 时实测复用前置压缩+提示词连发的合并行为；(d) 对内置 `gemini`（`/compress`）与 `opencode`（`/compact`）核查默认配置及复用派发行为 | (a) 实测记录 `claude` 与 `agy` 在 `/compact` 结束时是否触发 Stop Hook `NotifyState(Idle)`，确认压缩完成本身不被误判为任务完成，且对由此产生的调度队列插队或自动审查触发行为给出明确可接受/处置结论；(b) 实测记录 `codex` 0.175.0 压缩与排队轮次切换窗口的空闲判别时长及调度表现，确认不误触发任务完成并写明处理/可接受性；(c) 实测记录 `agy` 在 `queuedMessages=send-immediately` 下提示词并入 `/compact` 轮次的实际表现并形成明确使用边界说明；(d) `gemini` 与 `opencode` 内置 `compact_cmd` 保持 `None`，复用会话默认不触发压缩 |

## 15. 修订 8：检查更新弹窗防溢出布局与发布说明排版验收（1A + 2A + 3A）

| 用例编号 | 验证场景 | 操作步骤 | 预期结果 |
| :--- | :--- | :--- | :--- |
| TC-8-01 | `Arbiter Test` 超长版本号顶栏与需求线防挤压及尺寸核验（1A + 3A） | 启动带超长预发布版本号（如 `v0.2.4-test.br-ux-permissions-ha-xxxxxx.1`）与超长跟踪分支名的 `Arbiter Test`，打开「检查更新」弹窗；核查默认尺寸后通过右下角拖拽手柄缩小至下限 | 弹窗默认打开尺寸为 `720×580`，拖拽缩小停在 `580×460`；顶栏左侧拆为精简标题 `检查更新 · Arbiter Test` 与可截断圆角版本徽章 `modal-updater-version-badge`（悬停完整展示版本号与通道），右侧「自动检查更新」「允许后台更新」与关闭按钮 `×` 完整可见不挤出；「当前跟踪需求线」仅展示标签 + 限宽截断选择器（悬停可见完整分支名）+ 刷新按钮，冗余静态蓝色徽章已消除且无右边框破框 |
| TC-8-02 | 正式版发布通道双行布局、状态行北京时间（UTC+8）格式化及全弹窗窄窗防溢出（3A） | 在正式版 `Arbiter` 打开「检查更新」弹窗，先后在默认 `720×580` 与最小 `580×460` 尺寸下切换「正式版/预览版」通道、展开「安装需求测试版」折叠列表（含超长分支名及待探测/未匹配标签），并模拟长版本状态与旁路就绪提示 | 「发布通道」卡片双行展示（首行标签 + 分段开关，次行说明自动折行零右溢界）；版本状态行支持左侧自动折行，右侧原有 `"发布时间: "` 已精简改写为 `发布于 YYYY-MM-DD HH:MM`，经 `format_updater_published_at` 统一格式化为紧凑北京时间（UTC+8，如 `2026-12-08T14:19:05Z` -> `发布于 2026-12-08 22:19`，悬停可见原始 ISO 时间，非标准时间原样回退）且紧贴右侧不挤出；隔离提示、安装包行（悬停完整包名）、忙碌条、探测截断条、手工包卡片、折叠条、测试版列表项（时间同步使用北京时间 UTC+8）、旁路安装就绪条与底栏按钮组（可安全 `flex_wrap`）均无溢界或挤压错位 |
| TC-8-03 | 发布说明首行重复大标题剥离、紧凑排版、深浅主题与宽表格横向滚动（2A） | 在「安装需求测试版」列表收起态下，打开正文含工作流标准首行 `## Arbiter ... 发布说明（...）` 与 4 列安装包文件名表格的 Release（并分别切换深色与浅色主题）；在 `720×580` 与 `580×460` 下额外验证首行无 `Arbiter ... 发布说明` 特征（或仅单行）的自定义 Release，以及空态/长错误提示容器 | 标准发布说明首行重复大标题被准确剥离，非标准或单行首行完整保留不误删；标题阶梯与正文间距紧凑，列表收起时两种尺寸下发布说明区及空态/长报错容器（支持内部纵向滚动）高度均自然 `≥ 180px`（`720×580` 约 `310px`、`580×460` 约 `190px`）无底边腰斩；安装包表格窄列下长文件名保持单行、触发横向滚动而不逐字折成多行，且切换深浅主题后排版清晰不丢对比度 |
| TC-8-04 | 正式版有新版本（含发布说明）且展开测试版列表时底栏完整可见（防垂直溢出回归） | 在正式版 `Arbiter` 获取到带发布说明的新版本（使底栏渲染「打开 Releases 页面」「忽略此版本」「检查更新」「下载并安装」等操作按钮；另可覆盖已下载待重启「立即重启完成更新」/手工包「打开所在目录」态），同时点击展开「安装需求测试版」折叠列表（列表包含 `≥ 4` 条需求测试版），分别在默认 `720×580` 与拖拽缩小至最小 `580×460` 下检查与滚动，再收起测试版列表复核 | (1) 弹窗本体 `modal-updater-card` 无整体滚动条（保持 `.overflow_hidden()`）；(2) `720×580` 下测试版列表限制在 `max_h(110px)` 内独立滚动、发布说明区保有约 `173px` 独立滚动，底栏全部操作按钮 `100%` 完整可见；(3) `580×460` 下测试版列表自动收紧至 `max_h(72px)` 内独立滚动、发布说明区保有约 `91px` 独立滚动，底栏全部操作按钮依然 `100%` 完整可见、零裁切；(4) 重新收起测试版列表后，发布说明区在两种尺寸下均恢复 `≥ 180px` |


## 16. 修订 9：正式版与测试版全链路硬隔离与共享仓边界验收（1A + 2A + 3A + 4A）

| 用例编号 | 验证场景 | 操作步骤 | 预期结果 |
| :--- | :--- | :--- | :--- |
| TC-9-01 | 双风味并行重启重连、`ARBITER_HOME` 污染回退（含目录不存在/桌面通知/`self_check`）及分级环境清理 | (1) 同时运行正式版与测试版保持托管终端存活后重启测试版触发 `attach_all_live_host_terminals` 并投递需落盘指针消息；(2) 以 `ARBITER_HOME=~/.arbiter`（分别覆盖正式版目录已存在与尚未创建的冷机场景）启动 `Arbiter Test` 及 `arbiter --self-check`，再验证自定义 `/tmp/arbiter-custom-test`；(3) 分别触发跨风味旁路拉起（`launch_installed_app`）与带合法自定义 `ARBITER_HOME` 的同风味自更新重启（`relaunch_app` / Windows 脚本） | (1) 测试版重连提示词落入 `~/.arbiter-test/workspaces/<ws_id>/prompts/`，`~/.arbiter/` 零变化；(2) 无论正式版目录是否已在磁盘创建，测试版与 `self_check` 均命中对端回退至 `~/.arbiter-test/`，记录 stderr 并于桌面首帧弹出可见告警通知，合法临时目录正常生效；(3) 跨风味旁路拉起剥离全部 `ARBITER_*`（含 macOS `open` 实机核验环境变量不穿透），同风味自更新仅清运行态变量而保留合法自定义 `ARBITER_HOME` 仍回到原自定义目录 |
| TC-9-02 | 启动目录锁与恢复指引、IPC 双端硬校验（可控测试路径）及 Hook 迁移与全局插件 5 态防覆盖 | (1) 在测试版测试缺少 `flavor` 字段的存量 `last_run.json` 首次启动行为，以及含 `flavor: "standard"` 的异风味目录启动阻断窗；(2) 在临时目录仅构造 `run/ipc-active.json`（`flavor: "standard"`、无冲突 `last_run.json`）后设定 `ARBITER_HOME` 到该目录执行 `arbiter-ctl peers` 测发现层，再清空该文件并注入正式版真实 `ARBITER_IPC_ENDPOINT` 发请求测服务端；(3) 构造已被 `merge_claude_user_prompt_submit_hook` 重排且混合自定义脚本命令的旧 `claude.toml`，以及缺失/无版本/同版 `Standard`/同版 `Test` 的全局 `~/.gemini/config/plugins/arbiter/` 后分别运行正式版与测试版 | (1) 无 `flavor` 旧文件首次启动即自动回填当前风味；异风味阻断窗明确展示「数据目录风味冲突」、当前与记录风味、目录路径及恢复步骤（取消自定义 `ARBITER_HOME` 或删除 `last_run.json`）；(2) IPC 发现层零重试即刻抛出 `IpcFlavorMismatchError`，`arbiter-ctl` 原样打印冲突原因；服务端握手拦截返回固定错误码 `IPC_ERR_FLAVOR_MISMATCH`；(3) 旧 `claude.toml` 内内置裸命令单条精准迁移为 `{{arbiter_ctl}}`（自定义命令完整保留），Unix 运行态渲染 `"${ARBITER_CTL:-arbiter-ctl}"`、Windows 暂保 `arbiter-ctl` 而 Agy/Cursor Windows 优先 `%ARBITER_CTL%`；全局插件下 `plugin.json` 与 `hooks.json` 同写同跳，测试版绝不覆写正式版、同版正式版可接管测试版且高版本禁降级 |
| TC-9-03 | 测试版导入新 `workspace_id` 纯结构隔离（禁会话与私有文件）、工作区提示词收口与自定义目录 LSP 路径 | 在正式版准备含独立工作区、历史会话、`spec_flow.json`/`flows/*.json`/`bugs[].attachments` 与 `discoveries.json` 的项目；在测试版执行首次与二次重复导入，并在默认测试版与自定义 `ARBITER_HOME` 下触发 Bug 归因/批量修订/增量重算及查看 LSP 安装提示 | (1) 新增导入工作区均生成全新 `Uuid::new_v4()`，二次重复导入按规范化路径与 `(dst_pid, name)` 幂等命中不再新增；(2) **确认导入后、手动绑定变更或开启会话之前，测试版对应工作区目录零新增或零改写 `sessions.json`/`terminals.json`/`spec_flow.json`/`flows/*.json`/基线快照/缺陷附件/`discoveries.json`，正式版零写入**；(3) OpenSpec 派发提示词落入工作区 `prompts/`，LSP 路径在默认测试版与自定义 `ARBITER_HOME` 下均与真实目录严格一致 |
| TC-9-04 | 看板顶栏单点紧凑提示 + 5 处弹窗完整共享物理仓边界提示、2A 原生 CLI 发现与条件化两行删除警示 | 在测试版（对比正式版）依次核查：(1) `board/mod.rs::render_board_view` 看板顶栏下方（切换需求/方案/开发/BUG/交付 5 主 Tab 及未绑定态，与 `TC-12-04` 口径一致、子视图不再局部叠放）；(2) 5 处完整版提示弹窗：`render_import_standard_modal` 列表上方、`render_new_workspace_modal` 底部按钮上方、需求新建/定稿弹窗底部操作区上方、`render_amend_requirement_modal` 底部按钮上方、`render_bug_modal` 提交按钮上方。随后在 `render_sessions_modal` 按需发现原生 CLI 会话，并在 `render_sessions_modal` 与 `render_rail_delete_session_modal` 分别删除带真实 `session_id` 的 Claude/Codex 会话、空 `session_id` 条目与不支持原生删除的 Agent 会话 | (1) 测试版看板仅在顶栏下方统一渲染 1 条紧凑共享物理仓提示（子视图不再多层叠放），上述 5 处弹窗对应挂载位置均清晰展示“与正式版共享物理代码仓及 Worktree、直接作用于磁盘仓、建议新建独立 Worktree 或切换测试分支”完整提示且不阻断编辑与提交；正式版全界面零展示；(2) 测试版「会话管理」可正常发现本机原生 CLI 历史（2A）；仅对支持原生删除（`supports_native_session_delete`）且具非空 `session_id` 的会话，在 `render_sessions_modal` 两行确认栏（无单行截断）与 `render_rail_delete_session_modal` 弹窗明确警示“同步从底层 CLI 全局历史永久删除并影响正式版”；空 ID、不支持原生删除的会话与正式版均维持简洁提示、绝不误报 |


## 17. 修订 11：长时间运行内存与显存生命周期治理验收（1A + 2A + 3A）

| 用例编号 | 验证场景 | 操作步骤 | 预期结果 |
| :--- | :--- | :--- | :--- |
| TC-11-01 | Mermaid 实际像素双预算、8 档 Retina 高倍、输出尺寸建键、同帧安全淘汰与全链路回收（1A） | (1) 打开包含 `15+` 张复杂/宽图 Mermaid 流程图的 Markdown 文档，在 2× Retina 屏下将中小图与超大图切换至 `Fit`、`300%`/`400%` 放大及拖拽；(2) 对连续撞 `4M px` 上限的超大图在多个高倍率档位间缩放并观察缓存条目数；(3) 同帧快速滚动/淘汰旧纹理，随后分别通过 `close_mermaid_lightbox`、`close_all_modals`（点击弹窗外部/遮罩）、关闭 Markdown Tab、`select_workspace`、`remove_project_by_id` 与 `delete_workspace_by_id` 清理；(4) 使用系统监控观察进程 CPU `Malloc Large` 与 GPU `IOAccelerator` 占用 | (1) 单张光栅化输出满足单边 `≤ 3072 px` 且总像素面积 `≤ 4M px`（`.floor().clamp(1.0, 3072.0)`，单张 `≤ 32 MB`），中小图在 2× Retina 下高倍放大仍清晰锐利；(2) 按 `(source_hash, is_dark, out_w, out_h)` 建键，超大图撞上限后复用同一输出尺寸键，绝不重复占满 `128 MB` 池；(3) `MERMAID_SVG_CACHE ≤ 64` 条、`MermaidRenderCache ≤ 24` 条 / `128 MB`，同帧淘汰无丢图/错图，经 `MERMAID_HOST_INDEX` 精准清理 Markdown 宿主，所有场景均于下帧 `ArbiterApp::render` 首行释放纹理、CPU/GPU 内存显著回落 |
| TC-11-02 | `Div::image_cache` 零挤占、`deferred` 弹层、EXIF/Straight BGRA/SVG 缩略图与删文件/无 `cx` 回收（2A） | (1) 打开含 `10+` 张高分辨率 PNG/JPG（含半透明 Alpha 通道、带 EXIF 旋转方向的竖拍图）、无 `viewBox` 与极端长宽比（如 `2000×20`）SVG、以及动图 GIF 附件的缺陷详情（`144×90`）与缺陷编辑弹窗（`18×18`，`render_rich_brief_editor`）并点击打开 `deferred` 附件大图预览；(2) 在磁盘原地覆盖某附件图片并放入损坏图片测试；(3) 在代码视图打开本地图片 Tab 后执行删除文件，并通过 `close_all_modals`、关闭图片/Markdown Tab 与切换工作区触发回收 | (1) 打开 `deferred` 弹层与大图预览时主界面 Flex 布局零挤占不崩溃；半透明 PNG/WebP 缩略图无黑边（Straight 非预乘 BGRA）、EXIF 旋转图方向正确、无 `viewBox` 及极端长宽比 SVG 正常渲染无 `InvalidSize` 报错、GIF 仅取首帧，`ThumbnailCache ≤ 128` 条 / `16 MB`；(2) 原地覆盖立即失效刷新，坏图进入有界负缓存不反复重解码；(3) 全应用图片（含 `deferred` 内大图与 Markdown 图片）受 `BoundedLruImageCache`（`64` 条 / `96 MB`）管控，删除已打开图片、无 `cx` `close_all_modals`/`clear_transient_board_context` 经 `pending_image_evict_paths` 与 `pending_drop_images` 于下帧首行释放 `MetalAtlas` 纹理、同帧无错图 |
| TC-11-03 | 多工作区终端 5,000/500 收敛、7 处切区同步、全 `Idle` 后台补置 120s 裁剪与防 TOCTOU（3A） | (1) 打开 `3+` 个工作区、共 `20+` 个终端（包含全部 `Idle` 无 `Busy` 终端及仅 `shell` 场景，覆盖主屏与 `ALT_SCREEN` vim/claude），并分别在后台工作区新建/迁移终端；(2) 静默超 `120s` 后触发 15s 巡检，并测试：在裁剪瞬间切回该工作区（TOCTOU 窗口），以及通过全部 7 处 `active_workspace_id` 入口（含 `remove_project_by_id` 自动切入曾裁剪至 500 行的工作区、`focus_workspace_terminal`、`import_root_project_path`、`delete_workspace_by_id` 空态、`confirm_import_standard_modal`）切换工作区；(3) 切回后继续滚动、选区复制、搜索并验证重启托管终端重连 | (1) 活跃终端上限 `5,000` 行，切离工作区立即清 `cached_snapshot`，后台新建/迁移终端与 `sys.as_ref()` 外 15s 巡检自动补置 `backgrounded_at`；(2) 全 `Idle` 场景静默满 `120s` 后调度器锁外经前后 TOCTOU 双检裁剪至 `500` 行（跳过 `paste_submitting`），Drop Guard 屏蔽 `Event::Title`、进程 RSS 下降或稳定，裁剪瞬间切回前台立即恢复 `5,000` 行上限；(3) 全部 7 处切区路径（含 `remove_project_by_id`）均即时同步 `SwarmHub` 恢复 `5,000` 行，绝对行号/`evicted_lines`/选区一致，PTY Host 协议零变更且重连恢复正常 |

## 18. 修订 12：CLI 管理弹窗与全看板重复按钮/条幅全量去重验收（Q1-A + Q2-A + Q3-A + Q4-A）

| 用例编号 | 验证场景 | 操作步骤 | 预期结果 |
| :--- | :--- | :--- | :--- |
| TC-12-01 | CLI 工具管理弹窗更新联动（含防首开跳过）、AI CLI 一键升级口径与阶段协同控件去重（Q1-A + Q2-A + M-3） | (1) 打开 CLI 工具管理弹窗，在无新版本状态下查看顶栏、OpenSpec CLI 卡片、`阶段协同设置` 与 `各阶段默认引擎`；(2) 在首开本地探测（`force_remote=false`）尚未结束时立即点击顶栏「检测更新」，观察顶栏状态及 AI CLI + OpenSpec CLI 是否链式完成真实远程刷新；(3) 分别构造「仅 OpenSpec CLI 有新版本（AI CLI 均最新）」与「AI CLI 存在新版本」状态，检视顶栏一键升级区域与 OpenSpec 卡片「立即升级」并分别触发升级；(4) 点击各阶段模型胶囊打开内层模型选择器弹层并测试切换及再次点击已激活推理强度 | (1) 无更新时隐藏灰置的「全部已是最新」与 OpenSpec 常驻「升级」文本按钮，仅保留轻量 `RotateCw` 强制升级图标且移除独立的「检查」按钮；`阶段协同设置` 仅保留全局默认回流步进器、无并排工作区步进器（工作区覆写仅在看板方案页生效）；`各阶段默认引擎` 无独立推理强度下拉；(2) 首开本地探测期间点击顶栏「检测更新」不被 busy guard 跳过，自动排队并在本地探测完成后链式完成 AI CLI 与 OpenSpec CLI 真实远程刷新；(3) 仅 OpenSpec 有新版本时，OpenSpec 卡片展示 Primary「立即升级」且点击可正常升级 OpenSpec CLI，顶栏不计入该项（不显示「一键升级」也不显示「全部已是最新」）；AI CLI 存在新版本时顶栏展示「一键升级 (N)」并仅批量升级对应 AI CLI；(4) 内层模型选择器弹层可切换推理强度，再次点击当前已激活强度胶囊恢复默认强度 |
| TC-12-02 | 看板 5 大视图 P0/P1 去重与 2 处顺带缺陷回归 | (1) 在「需求」Tab 打开顶栏 `[···]` 选择需求兼容会话后，依次切入「方案」「开发」「BUG」「交付」及未绑定空态展开 `[···]` 再切回「需求」发起定稿/修订派发；(2) 在「需求→变更记录」点击安全拉取、检查空白态「刷新探测」提示；(3) 在「方案」测试方案生成（Planning 路由）与方案挑刺（Critic 路由）会话选择，以及阻塞态、版本未对齐/对齐态、活跃挑刺派发态与涉及仓库卡片；(4) 在「开发」测试未绑定、空闲、离线（校验 `offline_doing_banner_message` 原文）、熔断升级态拍板通过，并对比副栏与顶栏 `[···]` 外部互审开关；(5) 在「BUG」测试左侧重置、外部更新横幅、`triage.is_none()` 与时间线；(6) 在「交付」测试无效目标分支归档红条、自定义目标分支弹层、已有自检卡作用域与全量/直连总仓表现；(7) 抽查 P2 跨级快捷入口 | (1) 需求孵化/未绑定仅保留单主按钮且无待定稿时不误标「定稿需求」；顶栏 `[···]` 会话选择器仅在「需求」Tab 按需求阶段过滤展示、在「方案/开发/BUG/交付」Tab 隐藏不误报，切回「需求」Tab 后原需求会话选择不被覆盖仍可正常定稿/修订派发（不触发 `requirement` 门禁拒绝）；方案生成与方案挑刺各自按 `stage_agent_routes` 正确路由互不串台；变更记录安全拉取原地刷新不叠弹旧 Diff 弹窗，「刷新探测」指向左侧列表顶部；(2) 方案阻塞仅留顶栏「修订方案」、未审查/过期不显「重新挑刺」、有方案且对齐/阻塞时展示「重新挑刺」、版本对齐隐藏重复 `status_pill`（过期保留 `stale_verdict_pill_label`）、仅异常阻断态留底黄条、活跃派发隐藏 `design-subbar-critic-status`、无错位只读提示与「重新校验」、涉及仓库仅留顶栏主仓下拉删左栏双黄点与重复角色行；(3) 开发未绑定隐藏「开始执行」、删空闲「提交审查」与离线「退回待办」且完整保留原文、熔断升级合并至顶栏「拍板通过」、外部互审开关仅留开发副栏；(4) BUG 仅留左栏头「重置」、外部更新横幅展示时详情头不重复关联按钮、`triage.is_none()` 省略「待归因」胶囊并去重时间线头芯片；(5) 交付精简副栏/作用域/步骤卡复读摘要、无效目标分支红条仅汇总计数（明细留仓行）、弹层留「应用」行内留「恢复默认」、已有自检卡作用域隐藏雷达重复自检、全量/直连总仓隐藏等价「按作用域重选」；(6) P2 跨级快捷入口完好保留 |
| TC-12-03 | 终端区脏锁定/排队横幅解耦、双屏顶栏精简与模型选择器内外层收口 | (1) 在已触发草稿脏锁定的终端继续向同会话发送消息产生待发排队队列，分别测试有脏锁定终端与普通排队终端场景；(2) 开启终端双屏模式对比窗格头与顶部工具栏左区；(3) 打开「新建启动」与看板子页会话切换模型控件 | (1) 脏锁定终端存在待发消息时红色脏锁定横幅准确显示待发条数，蓝色「一键立即发送」横幅自动过滤脏锁定终端、绝不与红条同屏叠放或暴露点击必报错按钮；非脏锁定终端排队蓝条正常发送；(2) 双屏模式顶栏左区不重复展示已出现在窗格头的标题、模型胶囊、复制会话 ID 与关闭按钮；(3) 新建启动与看板会话控件外层仅保留模型选择入口，无外层重复「编辑模型」与推理强度条 |
| TC-12-04 | 测试版看板共享物理仓紧凑提示顶栏下单点收口与正式版零展示回归 | (1) 在 `Arbiter Test` 构建下打开看板并切换全部 5 个主 Tab（需求、方案、开发、BUG、交付）及未绑定空态，同时测试 5 处完整提示弹窗（正式版导入、新建 Worktree、新建/定稿需求、拍板修订、创建/编辑缺陷）；(2) 在正式版（Release）构建下打开相同看板、方案页与上述 5 处弹窗 | (1) 测试版仅在 `top_bar` 下方单点渲染 1 条紧凑共享物理仓提醒横幅（136 字上限、短文单行），不再在需求/方案/BUG 与方案内容区多层叠放；上述 5 处写操作与导入弹窗均保留完整共享物理仓说明；(2) 正式版整个看板与所有弹窗零展示测试版共享物理仓提示 |
