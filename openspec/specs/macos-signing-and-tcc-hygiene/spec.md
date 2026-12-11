# macos-signing-and-tcc-hygiene Specification

## Purpose

规范 Arbiter 在 macOS 平台的双轨稳定代码签名与公证封装流程、最小权限 entitlements 约束、`Info.plist` TCC 用途声明、用户主目录受保护子目录精确防盲扫策略，以及使用 `NSFileManager` 原生接口移入废纸篓以避免访达控制弹窗。

## Requirements

### Requirement: macOS 双轨稳定代码签名、权限说明与最小权限配置
`scripts/package-app.sh` 与 `.github/workflows/release.yml` MUST 支持「Developer ID 正式签名 + 公证」「本机固定自签证书身份锁定」「无证书回退 ad-hoc」三态模式：逐一签名 `arbiter-ctl` → `arbiter` → `Arbiter.app`（禁 `--deep`）并附加空权限 `entitlements.plist`（禁 `app-sandbox`）；公证时先 staple `.app` 后设 `COPYFILE_DISABLE=1` 打 `.tar.gz`，再签名公证 `.dmg`；`updater.rs` MUST 仅清 `com.apple.quarantine`，`Info.plist` MUST 声明网络及桌面/文档/下载用途描述。

#### Scenario: 正式发布与本地自签保持稳定 Designated Requirement 且无证书平滑回退
- **WHEN** 分别在「配置 Apple Developer ID 与公证 Secrets 的 CI 环境」「设置 `ARBITER_CODESIGN_IDENTITY` 的本机环境」与「未配置签名证书的开源/本地环境」执行 `scripts/package-app.sh`
- **THEN** CI 环境创建临时 Keychain 完成逐一签名、Hardened Runtime、`notarytool` 公证及 `.app`/`.dmg` 双重 `stapler staple` 并在结束时清理 Keychain；本地固定自签环境经 `codesign -d -r-` 跨两次不同构建对比 Designated Requirement 一致且绑定证书身份而非随构建变化的 `CDHash`；未配置证书时回退 ad-hoc 签名并正常产出安装包不失败；`Info.plist` 包含 `NSLocalNetworkUsageDescription`、`NSDesktopFolderUsageDescription`、`NSDocumentsFolderUsageDescription` 与 `NSDownloadsFolderUsageDescription`

#### Scenario: Developer ID 公证产物与经 updater 安装 .tar.gz 后票据签名保持完整
- **WHEN** 在具备 Developer ID 与公证凭据的环境中完成打包，并将产出的 `.tar.gz` 经 `updater.rs::install_macos_app_bundle` 安装替换至目标 `.app` 路径
- **THEN** 打包产出的 `.app`、`.dmg` 及升级替换后的目标 `.app` 均通过 `codesign --verify --strict`、`codesign -d -r-`、`xcrun stapler validate` 与 `spctl --assess --type exec`，且 `.tar.gz` 中不含 `._*` AppleDouble 污染文件

### Requirement: 用户主目录防盲扫与受保护目录按父目录精确守卫
`arbiter-workspace` MUST 提供 `is_protected_home_subdir(path)`，仅当 `path.parent()` 满足 `is_home_root` 且目录名命中 macOS 受保护系统目录（`Desktop`/`Documents`/`Downloads`/`Library`/`Pictures`/`Movies`/`Music`/`Public`/`Applications`）时返回 `true`；代码树预折叠、全部展开与全局文本搜索 MUST 拦截 `$HOME` 全盘扫描并跳过受保护直接子目录，同时不得阻断用户显式打开的 `~/Documents/<repo>` 等子项目。

#### Scenario: 打开用户主目录不触发 TCC 弹窗且显式打开子项目正常扫描
- **WHEN** 用户在 `$HOME` 作为项目根的界面浏览代码树、点击「展开所有目录」或触发全局文本搜索，以及用户显式打开 `~/Documents/my-repo` 作为项目根执行展开与搜索
- **THEN** `$HOME` 场景跳过 `compact_single_dir_chain` 对受保护直接子目录的展开前预探测、拒绝全量展开 `$HOME` 并跳过全局盲扫，不触发 macOS TCC 权限弹窗；用户显式点击单个受保护目录或显式打开 `~/Documents/my-repo` 项目时全部浏览、展开与文本搜索功能正常可用

### Requirement: macOS 文件移入废纸篓使用原生接口消除访达控制弹窗
`arbiter-app` 在 macOS 平台删除工作区文件或目录至废纸篓时 MUST 使用 `trash::TrashContext` 并显式设置 `DeleteMethod::NsFileManager`，严禁使用默认 AppleScript 控制 Finder 的删除路径，以彻底消除「Arbiter 想要控制访达」Automation 权限弹窗。

#### Scenario: macOS 移入废纸篓不触发访达 Automation 弹窗且保留失败降级弹窗
- **WHEN** 用户在 macOS 端通过工作区文件树删除文件或目录触发移入废纸篓
- **THEN** 系统通过 `NSFileManager` 完成移入废纸篓且不弹出「控制访达」授权弹窗；若因权限或系统异常导致移入废纸篓失败，仍按既有逻辑写入 `trash_failed_err` 并弹出永久删除二次确认

### Requirement: macOS .dmg 自更新镜像包禁跟符号链接安全替换与挂载清理
`arbiter-app` 执行 macOS `.dmg`/`.tar.gz`/`.zip` 自更新或侧装时，`find_app_bundle_in_dir` MUST 先查直属目标 `.app` 并用 `symlink_metadata` 跳过符号链接与非目标 `.app` 内部目录；`install_macos_app_bundle` 备份前 MUST 经新增 `ensure_bundle_inside_root` 校验源非软链、位于挂载/解压根内且不与 `target_app` 互含；`is_macos_mountpoint` MUST 先对目录 `canonicalize` 并兼容含空格路径，以 `detach` 后重查结果为准；仅挂载前 `detach` 失败中止，收尾失败告警跳过删目录不回退已装。

#### Scenario: 含 /Applications 符号链接的 .dmg/.tar.gz/.zip 准确替换并阻断祖先后代越界
- **WHEN** 已在 `/Applications` 安装旧版 `Arbiter Test.app`（或 `Arbiter.app`），安装含 `Applications -> /Applications` 软链的 `.dmg`、或经 `.tar.gz`/`.zip` 更新传入位于 `target_app` 任意子目录/互为祖先后代的异常源包路径
- **THEN** `find_app_bundle_in_dir` 直接命中根目录直属新版 `.app` 并跳过 `Applications` 软链；前置新增 `ensure_bundle_inside_root` 校验在 `.dmg`/`.tar.gz`/`.zip` 三分支（均早于 `fs::rename` 备份旧包）强制断言 `src_canon.starts_with(&root_canon)` 且 `src_canon != target_canon && !src_canon.starts_with(&target_canon) && !target_canon.starts_with(&src_canon)`，越界或自含立即报错中止不破坏现存安装；合规后经 `ditto`、仅清 `com.apple.quarantine` 与重启完成升级，无 `Cannot get the real path` 报错

#### Scenario: 基于 is_macos_mountpoint 精确判定卸载结果与区分挂载前后失败处理
- **WHEN** `mnt` 路径含空格或处于 `/tmp`（规范化为 `/private/tmp`）并存在普通非挂载脏目录或真实占用 `.dmg` 挂载点（含模拟叠挂下 `hdiutil detach -force` 返回退出码 16 但实际已卸载、以及挂载前 vs 安装完成后 `detach` 真实失败场景）
- **THEN** `is_macos_mountpoint(&mnt_dir)` 先 `canonicalize(&mnt_dir)` 并安全解析含空格挂载点路径；`hdiutil detach -force` 后统一以重调 `is_macos_mountpoint` 返回 `Ok(false)` 判定卸载成功（不被叠挂退出码 16 误伤）；挂载前若仍处于挂载状态且 `detach` 后重查仍为挂载点则立即报错中止并严禁调用 `fs::remove_dir_all`；安装已完成后的收尾卸载若失败仅记录警告并跳过删除空 `mnt` 目录，绝不令已成功覆盖的新版安装报错或回退
