# mermaid-preview-interaction Specification

## Purpose

规范 Markdown 内联 Mermaid 卡片与全屏 Lightbox 预览的基准字号稳定性、高清矢量栅格倍率控制、有界自适应缩放、触控板平滑指针锚点缩放，以及全屏与内联画布的左键拖拽平移和边界钳位行为。

## Requirements

### Requirement: Mermaid 基准字号统一、高倍清晰度保障与全屏解耦 Fit 自适应
系统 MUST 统一深浅色主题下 `mermaid-rs-renderer` 的基准字号（`14.0`），剥离根 `<svg>` `style="max-width: ..."` 并基于 `SvgSize::ExactSize` 实际输出像素预算保障高倍清晰度；全屏 Lightbox 的 `Fit` MUST 基于实测画布将上限锁 `100%`、下限 `0.01` 与手动缩放下限解耦，且从 `Fit` 进入手动缩放时锁定 `manual_min_scale` 不随当前倍率上移并与 `-` 按钮限位统一。

#### Scenario: 切换深浅主题与高倍放大时字号逻辑尺寸稳定且不模糊
- **WHEN** 在桌面端分别渲染流程图与带 `style="max-width: ..."` 的特殊 Mermaid 图表（`pie`/`mindmap`/`gitGraph`/`c4`），并切换深色/浅色主题或放大至 `200%`–`400%`
- **THEN** 切换主题后图表逻辑尺寸与节点文字大小保持一致不跳变；基于 `SvgSize::ExactSize` 精准光栅化（无 GPUI 额外 `2.0` 倍率叠加）并移除根 `<svg>` `max-width` 限制，高倍显示依然清晰锐利

#### Scenario: 全屏 Lightbox 低倍率 Fit 完整展示超大图且进入手动缩放后下限不随帧上移
- **WHEN** 在全屏 Lightbox 中打开以下两类图表：(a) 小于视口的中小图表；(b) 小窗口下的超长或超宽大图（例如在约 `960×540` 画布打开 `2000×3000` 图表，完整显示所需倍率约 `18%`），随后通过 `⌘/Ctrl + 滚轮` 从 `18% Fit` 小幅放大至仍低于 `25%`（如 `19%`/`22%`）再反向向下滚动，或操作 `-`/`+` 按钮
- **THEN** 中小图表在 `Fit` 下保持 `100%` 绝不自动放大字号；超大图基于实测 `canvas_bounds` 等比缩小至约 `18%` 完整显示且零裁切、顶栏真实显示 `Fit · 18%`；进入手动模式时以当时 `Fit` 倍率锁定 `manual_min_scale`（`0.18`），小幅放大至 `19%`/`22%` 后向下滚轮可平滑回缩至 `18%` 且指针锚点稳定，绝不因下限随帧上移而只能放大不能回缩；`-` 按钮在 `<= manual_min_scale` 时禁用、在 `22%`/`25%` 时可平滑步退至 `18%`，`+` 从低于 `25%` 处步进至 `25%`

### Requirement: Markdown 内联卡片四元组实例隔离与有界 Fit 适配
Markdown 内联卡片的 `Fit` MUST 约束在 `60%..=100%`，在保留内容级 SVG 与栅格缓存共享的同时，严格按 `(window_id, host_id, doc_byte_offset, source_hash)` 隔离每个图表实例的容器宽度、缩放态、`ScrollHandle`、拖拽态与 GPUI `ElementId`。

#### Scenario: 内联卡片按四元组严格隔离同文档重复块与同类宿主多实例并共享内容缓存
- **WHEN** (a) 同一 Markdown 文档内渲染两段源码完全相同的 Mermaid 代码块；(b) 同一宿主类别下并发渲染多个不同宽度的 Markdown 实例（如 `plugin_view.rs` 中两个不同宽度的 `UiNode::Markdown` 面板，或多个窗口打开同一文档）并各自触发缩放与左键拖拽
- **THEN** 底层 SVG 与栅格内容缓存按内容共享而不重复解析；每个内联卡片的容器宽度、缩放模式、`ScrollHandle`、拖拽态与 GPUI `ElementId` 按 `(window_id, host_id, doc_byte_offset, source_hash)` 完全隔离，同文档重复块及同类不同宽度面板各自独立缩放、滚动和拖拽且绝不因互相覆写宽度引发 `window.refresh()` 抖动；内联极宽图 `Fit` 压缩下限始终保持不低于 `60%`

### Requirement: 触控板平滑缩放与全屏 Lightbox 指针锚点缩放及滚轮平移
`mermaid_plugin.rs` MUST 移除对单次微小滚轮事件强行 `±1%` 步进的逻辑，改以连续浮点倍率按真实滚动位移平滑缩放；在全屏 Lightbox 中，`⌘/Ctrl + 滚轮` MUST 以鼠标当前指针位置为锚点缩放并同步重算平移偏移，未按修饰键直接双指或滚轮滑动时 MUST 平滑平移画布。

#### Scenario: macOS 触控板高频滚轮缩放平滑连续不直冲极值
- **WHEN** 用户按住 `⌘/Ctrl` 在触控板上轻滑发送高频微小 `ScrollEvent::Pixels` 事件
- **THEN** 缩放倍率按指数比例连续微调，仅当累计滑动足够幅度时才稳步变化，绝不会轻碰一下即直冲 `400%` 或骤降至 `25%`

#### Scenario: 全屏 Lightbox 支持指针锚点缩放与无修饰键双指滚轮平移画布
- **WHEN** 用户在全屏 Lightbox 画布上移动指针至某节点处按住 `⌘/Ctrl + 滚轮` 放大/缩小，随后松开修饰键直接双指或滚轮上下左右滑动
- **THEN** `⌘/Ctrl + 滚轮` 时鼠标指针所指画布位置保持相对稳定不大幅漂移；不按修饰键滚动时画布按二维位移流畅平移并受边界钳位约束

### Requirement: 全屏 Lightbox 与内联卡片左键拖拽平移闭环及边界钳位
系统 MUST 确保全屏 Lightbox 与内容溢出的 Markdown 内联 Mermaid 卡片均支持可靠的左键拖拽平移与边界保护，严禁因中间容器 `.occlude()` 截断命中或移出控件/窗口松手导致拖拽失效或光标粘死。

#### Scenario: 全屏 Lightbox 画布内左键拖拽跟手、松手防粘手且缩窗自动重钳位保留可拾取区域
- **WHEN** (a) 在全屏 Lightbox 画布内按下左键拖动图表至极限位置，并将鼠标移至工具栏、深色遮罩或窗口外后松开左键；(b) 在较宽画布（如宽 `1200px`）中将较小图表（如宽 `200px`）平移到边缘极限（如 `pan_x = 620px`）后将窗口缩小（如画布缩至 `600px`），期间不执行任何拖动或滚轮操作
- **THEN** (a) 拖拽过程图表实时跟手平移且受 `clamp_pan` 边界钳位，无论在何处松开左键 `dragging` 状态均立即清除、光标恢复 `OpenHand` 不粘手；(b) 渲染期与 `canvas_bounds` 尺寸变化均自动按新画布与渲染尺寸对 `pan_x`/`pan_y` 执行 `clamp_pan` 并回写，缩窗后无须额外交互即自动回收至合法上限（如 `320px`），画布内始终保留可拾取图表区域且后续交互不跳变

#### Scenario: Markdown 内联卡片溢出时支持左键拖拽平移并保留滚动条浏览
- **WHEN** 内联 Mermaid 卡片在 `1:1`、手动放大或 `60%` 下限压缩后内容超出预览容器宽高，用户使用左键拖拽或使用滚动条/滚轮浏览
- **THEN** 溢出时鼠标悬停展示 `OpenHand`，左键按下拖动同步更新关联 `ScrollHandle` 偏移并在容器内及窗口级松手时可靠结束拖拽；原有滚动条与双指滚动继续正常生效

### Requirement: Mermaid 实际像素双预算约束与有界 LRU 纹理回收
Mermaid 矢量栅格化 MUST 脱离 `ImageSource::Image`（避免写入全局无界 `App::assets`），改由 `SvgRenderer::render_parsed(..., SvgSize::ExactSize(...))` 与 `ImageSource::Custom`（`in_flight` 去重、有界失败标记、窗口关闭 `Err` 清理）接入共享全局有界 LRU `MermaidRenderCache`；单张实际输出单边 MUST `≤ 3072 px` 且总像素面积 `≤ 4M px`（`.floor().clamp(1.0, 3072.0)` 取整，单张 CPU+GPU 合计 `≤ 32 MB`），8 档实际像素分档 MUST 保留 2× Retina 高倍清晰度并严格按最终输出尺寸 `(source_hash, is_dark, out_w, out_h)` 建键，缓存预算 `≤ 128 MB`（`24` 条），淘汰、关 Lightbox/弹窗、删/关 Markdown Tab（按 `MERMAID_HOST_INDEX`）及切工作区/移项目时均入 `pending_drop_images` 于下帧 `ArbiterApp::render` 首行 `cx.drop_image(..., Some(window))`（并在 `cx.observe_release` 兜底）。

#### Scenario: 大图与高倍缩放严格受实际单边 3072px 与总像素 4M 双预算约束且按输出尺寸建键
- **WHEN** 渲染超大图或近方形复杂 Mermaid 图表及 2× Retina 屏中小图并从 `Fit` 缩放至 `1:1` / `200%`–`400%`
- **THEN** 栅格化使用 8 档实际像素分档（`&[25, 50, 100, 150, 200, 300, 400, 800]`）经 `SvgSize::ExactSize`（`image_scale_factor = 1.0`，中小图在 2× Retina 下可达原生高倍清晰度），对大图按 `.floor().clamp(1.0, 3072.0)` 夹紧输出单边 `≤ 3072 px` 与面积 `≤ 4,000,000 px`（单张 CPU+GPU `≤ 32 MB`），并按 `(source_hash, is_dark, out_w, out_h)` 建键防止大图在多个撞上限档位重复缓存多份纹理打满 128 MB 池

#### Scenario: 连续浏览、关闭 Lightbox、关闭或删除 Markdown Tab 与切工作区安全回收 CPU/GPU 纹理
- **WHEN** 连续浏览 `15+` 张复杂 Mermaid 图表、经 `close_mermaid_lightbox`/`close_all_modals`/`reset_cross_workspace_modal_and_draft_state` 关闭 Lightbox、关闭或删除 Markdown Tab，或切换工作区/移除项目/清空工作区
- **THEN** 不再通过 `ImageSource::Image` 写入 `App::assets`；`MermaidRenderCache` 按 LRU（`24` 条 / `128 MB`）淘汰旧项，`MERMAID_SVG_CACHE` 受 `64` 条 LRU 约束并预剥离 `max-width`；`MERMAID_HOST_INDEX` 支持按 `host_id`（如 `doc-preview-<path>`）精准清理 Markdown 视图状态、宽度、滚动句柄与无活跃引用的渲染纹理；所有淘汰及清理纹理均统一压入 `pending_drop_images` 于下一帧 `ArbiterApp::render` 首行持 `Some(window)` 释放，彻底规避同帧 `MetalAtlas` 覆写
