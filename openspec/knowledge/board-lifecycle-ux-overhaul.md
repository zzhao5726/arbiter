# 看板全生命周期流程、极简统一 UI 与多轮交付重构 知识沉淀

| 属性 | 内容 |
|------|------|
| 仓库 | `arbiter` |
| 变更标识 | `board-lifecycle-ux-overhaul` |
| 来源分支 | `board-lifecycle-ux-overhaul` |
| 归档分支 | `openspec-archive/board-lifecycle-ux-overhaul` |
| 归档日期 | 2026-12-08 |
| 归档变更目录 | `openspec/changes/archive/2026-12-08-board-lifecycle-ux-overhaul` |
| 关联主规范 | `openspec/specs/board-stage-workflow-and-delivery/spec.md`、`openspec/specs/test-defect-loop/spec.md`、`openspec/specs/worktree-repo-scope-diagnosis/spec.md` |

## 1. 需求背景与目标
基于 `arbiter` `main @ 8420131` 保留全部底层流程与状态引擎，对照 Linear + Notion 极简浅色规范（`#FFFFFF` / `#F9FAFB` / `#E5E7EB` / `#2563EB`）彻底重构看板全生命周期信息架构与交互体验：
- 消除 10 组同屏重复按钮与双万能菜单，移除 4 步流程图条、4 列横向看板、底部双折叠区及终端右侧速览抽屉；
- 将看板内容工作区统一为「需求 | 方案 | 开发 | BUG」全阶段 100% 同构双栏（36px 无框子导航 + `320px` 紧凑清单 + 右侧原地详情工作区），并采用单行轻量派发条与跨 Tab 6px 微点收口；
- 独立升格「BUG」同构双栏工作台，支持 `bugs/BUG-N.md` 正文与大图 Lightbox 预览、以及 `BugKind::Requirement` 双路径（「开发者改需求 / 等产品改需求 / 需求已吸收」）；
- 建立四层轻量变更传播链（`design_revision` / `design_docs_sha256` / `tasks_synced_design_rev`）与「重写方案」双策略确认，实现按 OpenSpec 协同模式自适应的 `GIT_INDEX_FILE` 临时索引精确文件粒度交付；
- 落地全局极简文案与零内部调度术语规范。

## 2. 本仓实际实现变更
### 提交记录
- b907037 fix(board): deduplicate report-bug CTA from empty states
- a5f2a75 chore(app): remove dead_code leftovers from board_view removal for zero warnings
- aafba10 fix(board): add initial generate-plan CTA and sync deliver drawer scope on open
- 9df389d feat(board,swarm,git,ctl): board lifecycle ux overhaul, dual-path bug req and partial index delivery

### 核心改动文件清单
```text
A	crates/arbiter-app/src/board/bugs_view.rs
A	crates/arbiter-app/src/board/deliver_drawer.rs
A	crates/arbiter-app/src/board/design_view.rs
A	crates/arbiter-app/src/board/mod.rs
A	crates/arbiter-app/src/board/req_view.rs
A	crates/arbiter-app/src/board/subbar.rs
A	crates/arbiter-app/src/board/tasks_view.rs
D	crates/arbiter-app/src/board_view.rs
M	crates/arbiter-app/src/main.rs
M	crates/arbiter-app/src/modals.rs
M	crates/arbiter-app/src/state.rs
M	crates/arbiter-app/src/swarm_view.rs
M	crates/arbiter-app/src/ui_tokens.rs
M	crates/arbiter-app/src/updater.rs
M	crates/arbiter-ctl/src/main.rs
M	crates/arbiter-git/src/lib.rs
M	crates/arbiter-swarm/src/flow.rs
M	crates/arbiter-swarm/src/hub.rs
M	crates/arbiter-swarm/src/lib.rs
M	crates/arbiter-swarm/src/protocol.rs
```

## 3. 技术方案与架构要点
- `crates/arbiter-app/src/board/` 模块化拆分：`mod.rs`、`subbar.rs`、`req_view.rs`、`design_view.rs`、`tasks_view.rs`、`bugs_view.rs`、`deliver_drawer.rs`（后续在 `board-manual-task-and-delivery-hints` v8 中进一步将交付面板升级为第 5 一等主 Tab）。
- `crates/arbiter-git/src/lib.rs`：`ChangedFile.orig_path` 与基于临时 `GIT_INDEX_FILE` 的隔离精确提交（保护已有暂存区、支持 unborn branch 与 `Renamed`、拦截 `MERGE_HEAD` 等合并态）。
- `crates/arbiter-swarm/src/{flow,hub,protocol}.rs` 与 `crates/arbiter-ctl/src/main.rs`：扩展 `design_revision` / `design_docs_sha256` / `DeliveryRecord` / `BugRecord` 需求变更双路径字段及 `spec bug link-req` 命令。

## 4. 任务与验收沉淀
- 任务完成度：20/20（[tasks.md](../changes/archive/2026-12-08-board-lifecycle-ux-overhaul/tasks.md)）
- 后续持续迭代演进已由同分支增量变更 `board-manual-task-and-delivery-hints`（归档目录 `openspec/changes/archive/2026-12-08-board-manual-task-and-delivery-hints`）承接并完成基线对齐。
