# terminal-interaction-and-emulation 增量规范

## Purpose

扩展 `PTY 协议异步回写防泄漏与 OSC 52 单向/工作区隔离同步` 要求，覆盖 `arbiter-pty-host` 历史字节静默回放期间的副作用屏蔽（`PtyWrite`/`ColorRequest`/`OSC 52`）及 `ManagedTerminal::detach()` 的写回线程零泄漏退出约束。

## MODIFIED Requirements

### Requirement: PTY 协议异步回写防泄漏与 OSC 52 单向/工作区隔离同步
底层 `TermConfig` MUST 显式配置 `osc52: Osc52::OnlyCopy`；`PtyEventListener` MUST 通过有界通道（容量 `64`）与写回线程异步消费 `PtyWrite`/`ColorRequest`，并在读 EOF、`kill()` 与 `detach()` 时 `.take()` 释放发送端确保零泄漏（`detach()` 不杀远端托管 PTY）；`PtyEventListener` MUST 持 `replaying` 标记，回放阶段静默丢弃 `PtyWrite`/`ColorRequest`/`ClipboardStore`（保留 `Title`/`ResetTitle`）；非回放态 `ClipboardStore`（`<= 1MB`）仅由活跃工作区可见终端消费，切换工作区时排空陈旧缓冲。

#### Scenario: TUI 查询异步响应、退出无线程泄漏与后台工作区 OSC 52 隔离
- **WHEN** 处于后台未激活工作区 B 的终端与当前活跃可见工作区 A 的终端先后收到 `OSC 10/11` 查询及 `OSC 52` 写入，随后退出并 `kill()` 其中一个终端
- **THEN** 双方 `PtyWrite`/`ColorRequest` 均通过独立写回线程无阻塞应答；后台工作区 B 的 OSC 52 绝不覆写系统剪贴板（切入 B 时排空旧缓存），仅活跃可见工作区 A 的有效载荷写入系统剪贴板；终端退出/`kill()` 后 `PtyWrite` 发送端立即释放、写回 OS 线程退出无泄漏

#### Scenario: 重连历史回放静默屏蔽副作用且 detach 释放写回线程不杀远端 PTY
- **WHEN** 托管终端历史输出中包含 `OSC 10/11` 颜色查询、设备属性查询（`PtyWrite`）、`OSC 52` 剪贴板写入与 `OSC Title` 标题设置，GUI 先执行 `detach()` 保活重启，再重新 `attach` 回放该段历史缓冲
- **THEN** `detach()` 后本地 `PtyEventListener` 写回通道发送端立即 `.take()` 释放且后台写回 OS 线程退出，同时远端 `arbiter-pty-host` 子进程保持存活；`attach` 回放期间因 `replaying == true` 完全不向远端写入任何查询应答字节、不覆写系统剪贴板（仅恢复窗口标题），直到收到 `AttachReady` 解除 `replaying` 后恢复正常实时交互
