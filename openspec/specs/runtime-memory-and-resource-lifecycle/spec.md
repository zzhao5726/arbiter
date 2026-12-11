# runtime-memory-and-resource-lifecycle Specification

## Purpose

规范全应用图片与渲染纹理的有界 LRU 缓存与显式 CPU/GPU 回收、附件缩略图后台按显示尺寸下采样（含 SVG/GIF/覆写边界），以及多工作区终端回滚上限收敛与后台非活跃动态裁剪（零 PTY Host 协议改造）。

## Requirements

### Requirement: 全应用图片有界 LRU ImageCache 与延迟弹层覆盖及主动纹理回收
桌面端 MUST 通过零额外布局盒的 `Div::image_cache` 在根壳层 `v_flex()`（`main.rs:606`）及 `modals.rs:269` `deferred(...)` 内 `div().image_cache(...).id("arbiter-modal-backdrop")` 双挂载自实现有界 LRU `ImageCache`（上限 `64` 条 / `96 MB` CPU+GPU 合计），统一接管 `ImageSource::Resource`（含 `TextView::markdown`、图片预览与附件大图预览），严禁在 `deferred` 外层包裹 `.size_full()` 破坏 Flex 布局；为防止同帧 `MetalAtlas` tile 覆写，所有 `load`/绘制路径严禁同步调用 `cx.drop_image`，全部 LRU 淘汰、无 `cx` 清理（`pending_image_evict_paths`）、删除文件及切页/切工作区销毁纹理 MUST 统一压入 `pending_drop_images` 于下一帧 `ArbiterApp::render` 入口首行以 `Some(window)` 释放（并在 `cx.observe_release` 兜底），绝不使用无界 `RetainAllImageCache` 或 `App::assets`。

#### Scenario: Div::image_cache 根壳层与 deferred 弹层防布局挤垮及异步对账防同帧覆写
- **WHEN** 应用在主视图、代码图片预览、`TextView::markdown` 内嵌图片或 `deferred(...)` 模态弹层（含缺陷编辑、附件大图预览）加载多张本地图片并发生 LRU 淘汰
- **THEN** 根壳层与 `deferred` 弹层内部均通过 `Div::image_cache` 挂载 `self.image_cache.clone()`（保持主界面零布局挤占，消除 `DeferredDraw` 不快照 `image_cache_stack` 造成的绕过泄漏）；异步 `ImageCacheItem` 解码完成后刷新真实字节并按 LRU 上限（`64` 条 / `96 MB`，不自驱逐当前加载项）淘汰旧项；被淘汰纹理不于 `load`/`paint` 当帧同步释放，而是入 `pending_drop_images` 并触发 `window.refresh()` 于下一帧 `ArbiterApp::render` 首行持 `Some(window)` 调用 `cx.drop_image` 释放 CPU 与 GPU `MTLTexture`

#### Scenario: 无 cx 关闭弹窗、删除文件、关闭图片或 Markdown Tab 与切换工作区即时回收 GPU 纹理
- **WHEN** 用户经无 `cx` 的 `close_all_modals`/`clear_transient_board_context` 关闭 `attachment_image_preview`、在代码视图删除已打开的图片或 Markdown 文件、关闭 `OpenFileKind::Image` 或 Markdown Tab、移除项目/清空工作区或切换活跃工作区
- **THEN** `close_all_modals`/`clear_transient_board_context`（保持原签名）及删除文件入口将目标图片路径入队 `pending_image_evict_paths`（删除路径同步清理缩略图与已删 Markdown 的 Mermaid 宿主态）；关闭图片/Markdown Tab 清理对应图片缓存及 Mermaid 宿主状态；切工作区/移项目/清工作区统一清理图片缓存、Mermaid 缓存与缩略图缓存，并在下一帧 `ArbiterApp::render` 首行校验非活跃引用后完成 `evict_path` 与 `cx.drop_image(..., Some(window))`

### Requirement: 附件缩略图按显示尺寸后台下采样与多格式边界防护
桌面端 MUST 复用 `Cargo.lock` 既有 `image = "0.25.10"`（仅启必要解码特性）在后台线程将附件缩略图按显示尺寸 2× 下采样为共享全局自管有界 LRU `RenderImage`（`18×18` 芯片 `≤ 48×48`、`144×90` 卡片 `≤ 320×200`，缓存上限 `128` 条 / `16 MB`）并通过 `ImageSource::Custom` 渲染（适配 `render_rich_brief_editor` 等无 `&ArbiterApp` 视图，含 `in_flight` 去重与窗口关闭 `Err` 清理），严禁直接向 GPU 上传原图。

#### Scenario: 高分屏大图、EXIF 旋转、Straight BGRA、SVG 轻量尺寸解析与文件覆写保护
- **WHEN** 在包含 `10+` 张高分辨率 PNG/JPG（含半透明与 EXIF 旋转）、SVG（含缺省 `viewBox` 或极端长宽比）及动图 GIF 的缺陷详情（`144×90`）与缺陷编辑弹窗（`18×18`）中渲染附件缩略图，或原位覆写同名图片文件
- **THEN** 光栅图在后台先读取 `decoder.orientation()` 并于解码后 `apply_orientation`，按 `resize_to_fill` 缩小（原图小于上限时不放大），仅通过 `pixel.swap(0, 2)` 转为 **Straight（非预乘）BGRA**（严禁 Alpha 预乘导致黑边）；GIF 仅取首帧生成静态缩略图；SVG 不访问私有 `ParsedSvg`，而是轻量解析根 `<svg>` 的 `viewBox`/`width`/`height`（缺失回退安全方框）并按 `.floor().clamp(1.0, max_side)` 算得 `>= 1` 的有界尺寸后调用 `SvgRenderer::render_parsed(..., SvgSize::ExactSize(...))`；缓存键包含 `(path, mtime_nanos, file_len, max_w, max_h)` 确保覆写即时失效，坏图记录有界错误标记防无限重复解码

### Requirement: 多工作区终端回滚上限收敛与后台非活跃动态裁剪
`arbiter-swarm` MUST 将活跃终端默认回滚上限 `DEFAULT_SCROLLBACK_LINES` 从 `30_000` 降至 `5_000`；`ArbiterApp` 全仓 7 处 `active_workspace_id` 写入点 MUST 统一同步至 `SwarmHub`（零嵌套锁访问），后台建端/跨区迁移及位于 `sys.as_ref()` 之外的 15s 巡检自动补置 `backgrounded_at`；切离前台立即清空 `cached_snapshot`，后台静默满 `120s` 后调度线程在 `workspaces` 锁外经前后 TOCTOU 双检（并跳过已存在 `is_paste_submitting()` 终端）将回滚上限动态裁剪至 `500` 行，切回前台恢复 `5_000` 上限（不重放已裁旧行），且严禁改动 `arbiter-pty-host` 协议。

#### Scenario: 全写入点同步、启动重连、sys 外 15s 巡检宽限期裁剪与防 TOCTOU 切回恢复
- **WHEN** 跨多工作区运行 `20+` 个存活终端（覆盖全终端 `Idle`/仅 `shell` 场景、后台新建/迁移终端、重启恢复 `attach_all_live_host_terminals`，以及经 `ArbiterApp::new`/`focus_workspace_terminal`/`select_workspace`/`import_root_project_path`/`remove_project_by_id`/`delete_workspace_by_id`/`confirm_import_standard_modal` 切换活跃工作区）并在后台静默超 `120s` 后裁剪（含裁剪窗口瞬间切回前台竞态）
- **THEN** 启动重连活跃工作区按 `5_000` 行附着、非活跃后台按 `500` 行附着；后台建端/迁移及 15s 巡检对非活跃终端自动补置 `backgrounded_at`；切离前台立即清 `cached_snapshot`；15s 巡检在 `sys.as_ref()` 之外运行，锁外裁剪前复查非活跃且非 `is_paste_submitting()` 后调 `set_scrollback_limit(500)`，裁剪后若发现期间已切回前台立即补调 `set_scrollback_limit(5_000)`，切入任何曾裁剪工作区（含移除当前项目自动切入下一工作区）均即时恢复 `5_000` 行上限

#### Scenario: 裁剪兼容 ALT_SCREEN 并以 Drop Guard 屏蔽 Title 副作用及保持行号一致
- **WHEN** 处于主屏或 `ALT_SCREEN`（如 `vim`/`claude` TUI）的后台终端被 `set_scrollback_limit(500)` 裁剪历史
- **THEN** 使用 RAII Drop Guard 临时置 `suppress_title_events = true` 屏蔽 `Term::set_options` 重发的 `Event::Title`/`ResetTitle` 副作用（同步补齐 `PtyEventListener` 全部 4 处字面量），主屏裁剪 `grid`、全屏裁剪 `inactive_grid`；更新 `TermState.max_scrollback`、累加被裁行数至 `evicted_lines`（`ALT_SCREEN` 下夹紧 `primary_history_before_alt`）、在释放 `TermState` 锁前递增 `revision` 再调用 `clear_cached_snapshot()` 保持选区与搜索绝对行号一致，且同步更新既有单测 `terminal.rs:4878` 断言至 `5_000`
