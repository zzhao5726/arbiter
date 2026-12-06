# lazy-index-lifecycle Specification

## Purpose

将原有“进入代码视图或切换工作区即全量加载整包 JSON 轻索引常驻内存”的策略重构为按需延迟加载、LSP 就绪或闲置自动卸载释放内存、索引期零等待降级与非阻塞增量更新机制。

## Requirements

### Requirement: 本地轻索引按需延迟加载
`ArbiterApp` SHALL 不在应用启动、切换工作区或普通切换至代码视图时无条件预加载全量 `ProjectBaseIndex` 与 `WorktreeOverlayIndex`；系统 MUST 仅在处于代码视图或触发导航/引用/符号搜索且当前目标语言外部 LSP 未启动或未处于 `Ready` 状态（含不支持外部 LSP 的文件类型）时，才在后台按需延迟加载对应本地轻索引。

#### Scenario: 打开已就绪 LSP 覆盖的工作区时不加载全量轻索引
- **WHEN** 用户打开或切换到一个工作区且当前活跃语言的外部 LSP 已处于 `Ready` 状态，或用户仅停留在看板/终端视图
- **THEN** 内存中的 `base_indexes` 与 `overlay_indexes` 保持为空，不产生全仓 JSON 反序列化开销

#### Scenario: LSP 未启用或未覆盖文件触发导航时按需拉起轻索引
- **WHEN** 用户在代码视图未开启外部 LSP、或打开 `pom.xml` 等非外部 LSP 覆盖的文件并触发跳转/查找引用/符号搜索
- **THEN** 系统立即按需在后台加载当前项目与 Worktree 轻索引并在加载完成后刷新当前视图结果

### Requirement: 轻索引自动闲置卸载与内存释放
系统 MUST 追踪本地轻索引最近一次实际使用时间戳 `light_index_last_used_at`；当当前工作区已打开源码文件所属语言的 LSP 全部进入 `Ready`（且最近 30 秒内未再查询轻索引或未打开全局符号搜索），或者轻索引超过 5 分钟（300 秒）未被任何查询使用时，系统 SHALL 自动清空内存中的 `base_indexes` 与 `overlay_indexes` 释放 RAM（保留磁盘持久化缓存以便后续按需重载）。

#### Scenario: LSP 进入 Ready 后自动卸载轻索引释放内存
- **WHEN** 用户此前在索引期使用过轻索引兜底，随后外部 LSP 进入 `Ready` 状态并持续稳定运行超过 30 秒且无轻索引查询
- **THEN** 后台巡检自动清理 `base_indexes` 与 `overlay_indexes`，释放 `SymbolStore` 与 `StringPool` 占用的常驻内存

#### Scenario: 轻索引闲置超过 5 分钟自动卸载
- **WHEN** 用户未开启外部 LSP 但连续 5 分钟未在代码视图执行跳转、悬停、引用或符号检索等轻索引操作
- **THEN** 系统自动卸载内存中的 `base_indexes` 与 `overlay_indexes` 缓存，不影响本地磁盘缓存文件

### Requirement: LSP 启动与索引期零等待降级
当对应语言的外部 LSP 处于 `Starting`、`Indexing` 或 `Error` 状态时，跳转定义、实现、类型定义、Hover 悬停、Peek 引用、`⌘O`/`⌘⌥O` 与面包屑大纲查询 MUST 零等待直接降级至本地轻索引或 Tree-sitter 解析兜底，严禁等待任何 LSP 初始化或 RPC 超时。

#### Scenario: jdtls 索引期触发跳转与悬停瞬间走轻索引返回
- **WHEN** Java 项目 `jdtls` 正处于 `Indexing { title, percent }` 阶段，用户按 `Cmd+Click` 跳转或悬停在符号上
- **THEN** 查询直接跳过 LSP 通道零等待由按需轻索引返回目标位置或悬停摘要，不产生 1500ms 卡顿

### Requirement: 保存文件增量更新不阻塞 UI 主线程
在保存或自动保存文件执行 `incremental_update_indexed_file` 时，若内存中当前未加载对应轻索引，系统 MUST 直接跳过增量索引更新（不得反向构造空索引污染后续加载）；若内存中已加载轻索引，系统 SHALL 将增量更新逻辑移出 UI 主线程阻塞路径或避免在存在并发读引用时于 UI 主线程触发 `Arc::make_mut` 整库深拷贝。

#### Scenario: 后台查询持有索引读引用时保存文件不冻结主线程
- **WHEN** 后台线程正在执行全仓引用扫描（持有 `Arc<ProjectBaseIndex>` 克隆），同时用户在 UI 触发保存代码文件
- **THEN** 保存操作立即完成磁盘写入与异步 `didSave` 通知，UI 主线程不发生同步全库索引深拷贝
