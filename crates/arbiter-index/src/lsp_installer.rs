use crate::lsp_bridge::{
    DetectedJdtls, JavaLspEnvStatus, detect_jdtls_version_and_build_from_bin,
    resolve_jdtls_install_cmd, resolve_jdtls_uninstall_cmd, resolve_jdtls_upgrade_cmd,
};
use crate::lsp_registry::{
    JavaBackendKind, LanguageProbeStatus, LspLangId, MultiLspConfig, build_enriched_path,
    enriched_search_dirs, is_iso_date_str, probe_rust_analyzer_build_date,
    resolve_executable_with_prefix, user_home_dir,
};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::HashMap;
use std::ffi::OsStr;
use std::fs;
use std::path::{Component, Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::{SystemTime, UNIX_EPOCH};

/// LSP 服务端工具链安装来源分类。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum LspInstallSource {
    ArbiterManaged,
    Homebrew,
    Rustup,
    SystemExternal,
    NotInstalled,
}

impl LspInstallSource {
    /// 返回界面展示用的安装来源标签。
    pub fn label(self) -> &'static str {
        match self {
            Self::ArbiterManaged => "Arbiter 托管",
            Self::Homebrew => "Homebrew",
            Self::Rustup => "Rustup",
            Self::SystemExternal => "系统外部已有",
            Self::NotInstalled => "未安装",
        }
    }
}

/// LSP 工具链托管操作类型。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LspInstallAction {
    Install,
    Upgrade,
    Uninstall,
}

/// 单语言 LSP 安装、升级或卸载执行计划。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LspInstallPlan {
    pub lang_id: LspLangId,
    pub action: LspInstallAction,
    pub target_label: String,
    pub source_label: String,
    pub target_path: PathBuf,
    pub command_preview: String,
    pub shell_command: Option<String>,
    pub manual_guide: Option<String>,
    pub missing_prereq: Option<String>,
}

#[derive(Debug, Clone, Default)]
pub(crate) struct PrereqEnv {
    pub go: Option<PathBuf>,
    pub npm: Option<PathBuf>,
    pub python3: Option<PathBuf>,
    pub rustup: Option<PathBuf>,
    pub curl: Option<PathBuf>,
    pub unzip: Option<PathBuf>,
    pub gzip: Option<PathBuf>,
    pub brew: Option<PathBuf>,
}

impl PrereqEnv {
    fn probe_system(arbiter_home: &Path) -> Self {
        let managed_bins = lsp_managed_bin_dirs(arbiter_home);
        Self {
            go: resolve_executable_with_prefix("go", &managed_bins),
            npm: resolve_executable_with_prefix("npm", &managed_bins),
            python3: resolve_executable_with_prefix("python3", &managed_bins)
                .or_else(|| resolve_executable_with_prefix("python", &managed_bins)),
            rustup: resolve_executable_with_prefix("rustup", &managed_bins),
            curl: resolve_executable_with_prefix("curl", &managed_bins),
            unzip: resolve_executable_with_prefix("unzip", &managed_bins),
            gzip: resolve_executable_with_prefix("gzip", &managed_bins),
            brew: resolve_executable_with_prefix("brew", &managed_bins),
        }
    }
}

/// 返回除 Java 外的多语言 LSP 统一受管根目录（`~/.arbiter/tools/lsp`）。
pub fn lsp_managed_root(arbiter_home: &Path) -> PathBuf {
    arbiter_home.join("tools/lsp")
}

/// 返回 Node 系语言（TypeScript / Vue / PHP / Python npm 路径）各自独立受管的隔离目录。
pub fn lsp_node_managed_dir(arbiter_home: &Path, lang_id: LspLangId) -> Option<PathBuf> {
    let root = lsp_managed_root(arbiter_home);
    match lang_id {
        LspLangId::TypeScript => Some(root.join("node/typescript")),
        LspLangId::Vue => Some(root.join("node/vue")),
        LspLangId::Php => Some(root.join("node/php")),
        LspLangId::Python => Some(root.join("node/python")),
        _ => None,
    }
}

/// 返回指定语言的受管隔离根目录。
pub fn lsp_managed_dir_for_lang(arbiter_home: &Path, lang_id: LspLangId) -> PathBuf {
    let root = lsp_managed_root(arbiter_home);
    match lang_id {
        LspLangId::Java => arbiter_home.join("tools/jdtls"),
        LspLangId::Go => root.join("go"),
        LspLangId::TypeScript | LspLangId::Vue | LspLangId::Php => {
            lsp_node_managed_dir(arbiter_home, lang_id).unwrap()
        }
        LspLangId::Python => root.join("python"),
        LspLangId::Rust => root.join("rust"),
        LspLangId::Cpp => root.join("clangd"),
    }
}

/// 返回 Arbiter 托管二进制目录列表（用于优先探测与子进程 `PATH` 注入）。
pub fn lsp_managed_bin_dirs(arbiter_home: &Path) -> Vec<PathBuf> {
    let root = lsp_managed_root(arbiter_home);
    let mut dirs = vec![
        root.join("node/typescript/node_modules/.bin"),
        root.join("node/vue/node_modules/.bin"),
        root.join("node/php/node_modules/.bin"),
        root.join("node/python/node_modules/.bin"),
        root.join("node/node_modules/.bin"),
        root.join("go/bin"),
        root.join("python/bin"),
        root.join("rust/bin"),
        root.join("clangd/bin"),
    ];
    #[cfg(target_os = "windows")]
    dirs.push(root.join("python/Scripts"));

    let clangd_dir = root.join("clangd");
    if let Ok(entries) = fs::read_dir(&clangd_dir) {
        let mut sub_bins: Vec<PathBuf> = entries
            .flatten()
            .filter(|e| e.path().is_dir())
            .map(|e| e.path().join("bin"))
            .filter(|p| p.is_dir())
            .collect();
        sub_bins.sort();
        dirs.extend(sub_bins);
    }
    dirs
}

fn lexically_normalize(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for comp in path.components() {
        match comp {
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            other => out.push(other.as_os_str()),
        }
    }
    out
}

fn canonicalize_or_parent(path: &Path) -> PathBuf {
    if let Ok(c) = fs::canonicalize(path) {
        return c;
    }
    if let Some(parent) = path.parent()
        && let Ok(cp) = fs::canonicalize(parent)
    {
        return match path.file_name() {
            Some(name) => cp.join(name),
            None => cp,
        };
    }
    lexically_normalize(path)
}

pub(crate) fn is_path_under(path: &Path, dir: &Path) -> bool {
    if lexically_normalize(path).starts_with(lexically_normalize(dir)) {
        return true;
    }
    let dir_norm = canonicalize_or_parent(dir);
    if let Some(parent) = path.parent() {
        let parent_norm = canonicalize_or_parent(parent);
        if parent_norm.starts_with(&dir_norm) {
            return true;
        }
    }
    canonicalize_or_parent(path).starts_with(&dir_norm)
}

fn is_homebrew_path(path: &Path) -> bool {
    let check_str = |p: &Path| {
        let s = p.to_string_lossy().replace('\\', "/");
        s.starts_with("/opt/homebrew/")
            || s.starts_with("/home/linuxbrew/")
            || s.contains("/Cellar/")
            || s.contains("/Caskroom/")
    };
    if check_str(path) {
        return true;
    }
    fs::canonicalize(path).ok().is_some_and(|c| check_str(&c))
}

pub(crate) fn is_rustup_proxy(path: &Path) -> bool {
    if let Ok(canon) = fs::canonicalize(path)
        && let Some(name) = canon.file_name().and_then(|n| n.to_str())
        && (name == "rustup" || name.eq_ignore_ascii_case("rustup.exe"))
    {
        return true;
    }

    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if let Some(parent) = path.parent() {
            let rustup_bin = parent.join("rustup");
            if let (Ok(m1), Ok(m2)) = (fs::metadata(path), fs::metadata(&rustup_bin))
                && m1.dev() == m2.dev()
                && m1.ino() == m2.ino()
            {
                return true;
            }
        }
    }

    false
}

fn cargo_bin_dir() -> PathBuf {
    std::env::var_os("CARGO_HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| user_home_dir().join(".cargo"))
        .join("bin")
}

fn rustup_toolchains_dir() -> PathBuf {
    std::env::var_os("RUSTUP_HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| user_home_dir().join(".rustup"))
        .join("toolchains")
}

fn is_rustup_managed_path(path: &Path) -> bool {
    if is_rustup_proxy(path) {
        return true;
    }
    let normalized = path.to_string_lossy().replace('\\', "/");
    if normalized.contains("/.rustup/toolchains/")
        || is_path_under(path, &rustup_toolchains_dir())
    {
        return true;
    }
    let in_cargo_bin = normalized.contains("/.cargo/bin/") || is_path_under(path, &cargo_bin_dir());
    if in_cargo_bin {
        return resolve_executable_with_prefix("rustup", &[]).is_some();
    }
    false
}

fn paths_match(a: &Path, b: &Path) -> bool {
    if lexically_normalize(a) == lexically_normalize(b) {
        return true;
    }
    canonicalize_or_parent(a) == canonicalize_or_parent(b)
}

/// 根据已解析的可执行路径与语言环境判断安装来源与是否允许一键卸载。
///
/// 安全红线：`SystemExternal` 与非 Java 的 `Homebrew` 均严禁自动卸载（`can_uninstall == false`）。
pub fn detect_install_source_for_path(
    arbiter_home: &Path,
    lang_id: LspLangId,
    resolved: Option<&Path>,
    java_status: Option<&JavaLspEnvStatus>,
) -> (LspInstallSource, bool /* can_uninstall */) {
    let Some(path) = resolved else {
        return (LspInstallSource::NotInstalled, false);
    };

    if lang_id == LspLangId::Java {
        let managed_jdtls = arbiter_home.join("tools/jdtls");
        if is_path_under(path, &managed_jdtls) {
            return (LspInstallSource::ArbiterManaged, true);
        }
        if let Some(js) = java_status
            && let Some(eff) = &js.effective_jdtls
            && paths_match(path, &eff.bin_path)
        {
            return match eff.source.as_str() {
                "Arbiter 托管" => (LspInstallSource::ArbiterManaged, true),
                "Homebrew" => (LspInstallSource::Homebrew, true),
                _ => (LspInstallSource::SystemExternal, false),
            };
        }
        if java_status.is_none()
            && is_homebrew_path(path)
            && path
                .file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| n.to_ascii_lowercase().contains("jdtls"))
        {
            return (LspInstallSource::Homebrew, true);
        }
        return (LspInstallSource::SystemExternal, false);
    }

    if is_path_under(path, &lsp_managed_root(arbiter_home)) {
        return (LspInstallSource::ArbiterManaged, true);
    }

    if lang_id == LspLangId::Rust && is_rustup_managed_path(path) {
        return (LspInstallSource::Rustup, true);
    }

    if is_homebrew_path(path) {
        return (LspInstallSource::Homebrew, false);
    }

    (LspInstallSource::SystemExternal, false)
}

/// 返回指定语言的默认安装提示说明。
pub fn default_install_hint(lang_id: LspLangId) -> String {
    let home_display = arbiter_workspace::arbiter_home_display_path();
    let base = home_display.trim_end_matches(['/', '\\']);
    let sep = std::path::MAIN_SEPARATOR;
    let join_display = |rel: &str| -> String {
        #[cfg(target_os = "windows")]
        let rel_norm = rel.replace('/', "\\");
        #[cfg(not(target_os = "windows"))]
        let rel_norm = rel;
        format!("{base}{sep}{rel_norm}")
    };

    match lang_id {
        LspLangId::Java => format!(
            "Eclipse jdtls + Temurin JDK 21（托管目录 {} 或 Homebrew）",
            join_display("tools/jdtls")
        ),
        LspLangId::Go => format!(
            "gopls（需本机 go；托管安装至 {}）",
            join_display("tools/lsp/go/bin")
        ),
        LspLangId::Cpp => format!(
            "clangd（官方 Release 下载解压至 {}，兼容 Xcode CLT / Homebrew）",
            join_display("tools/lsp/clangd")
        ),
        LspLangId::Php => format!(
            "intelephense（需本机 npm；托管安装至 {}）",
            join_display("tools/lsp/node/php")
        ),
        LspLangId::TypeScript => format!(
            "@vtsls/language-server（需本机 npm；托管安装至 {}）",
            join_display("tools/lsp/node/typescript")
        ),
        LspLangId::Vue => format!(
            "@vue/language-server（需本机 npm；托管安装至 {}）",
            join_display("tools/lsp/node/vue")
        ),
        LspLangId::Python => format!(
            "basedpyright（优先 npm 托管至 {}，缺失 npm 时自动降级 python3 -m venv）",
            join_display("tools/lsp/node/python")
        ),
        LspLangId::Rust => format!(
            "rust-analyzer（优先 rustup component，无 rustup 时下载官方 Release 至 {}）",
            join_display("tools/lsp/rust/bin")
        ),
    }
}

fn sh_quote(p: &Path) -> String {
    let s = p.to_string_lossy().replace('\'', "'\\''");
    format!("'{s}'")
}

fn bin_name(base: &str, is_cmd: bool) -> String {
    #[cfg(target_os = "windows")]
    {
        if is_cmd {
            format!("{base}.cmd")
        } else {
            format!("{base}.exe")
        }
    }
    #[cfg(not(target_os = "windows"))]
    {
        let _ = is_cmd;
        base.to_string()
    }
}

fn shell_path_prefix(tools: &[Option<&Path>]) -> String {
    let mut dirs: Vec<String> = Vec::new();
    for tool in tools.iter().flatten() {
        if let Some(parent) = tool.parent() {
            let quoted = sh_quote(parent);
            if !dirs.contains(&quoted) {
                dirs.push(quoted);
            }
        }
    }
    for dir in enriched_search_dirs(&[]) {
        let q = sh_quote(&dir);
        if !dirs.contains(&q) {
            dirs.push(q);
        }
    }
    format!("export PATH={}:\"$PATH\"", dirs.join(":"))
}

fn target_label_for_lang(lang_id: LspLangId) -> &'static str {
    match lang_id {
        LspLangId::Java => "Eclipse jdtls",
        LspLangId::Go => "gopls",
        LspLangId::Cpp => "clangd",
        LspLangId::Php => "intelephense",
        LspLangId::TypeScript => "@vtsls/language-server",
        LspLangId::Vue => "@vue/language-server",
        LspLangId::Python => "basedpyright",
        LspLangId::Rust => "rust-analyzer",
    }
}

fn npm_pkg_and_bin(lang_id: LspLangId) -> Option<(&'static str, &'static str)> {
    match lang_id {
        LspLangId::TypeScript => Some(("@vtsls/language-server", "vtsls")),
        LspLangId::Vue => Some(("@vue/language-server", "vue-language-server")),
        LspLangId::Php => Some(("intelephense", "intelephense")),
        LspLangId::Python => Some(("basedpyright", "basedpyright-langserver")),
        _ => None,
    }
}

fn fallback_java_status(probe: &LanguageProbeStatus, has_brew: bool) -> JavaLspEnvStatus {
    let eff = probe.resolved_command.as_ref().map(|p| DetectedJdtls {
        bin_path: p.clone(),
        version: probe.version.clone(),
        source: probe.install_source.label().to_string(),
    });
    JavaLspEnvStatus {
        jdtls_installed: eff.is_some(),
        effective_jdtls: eff,
        detected_jdtls: Vec::new(),
        effective_jdk: None,
        detected_jdks: Vec::new(),
        has_brew,
        jdk_ready_for_jdtls: false,
    }
}

fn external_uninstall_blocked_plan(
    lang_id: LspLangId,
    probe: &LanguageProbeStatus,
    arbiter_home: &Path,
) -> LspInstallPlan {
    let target_label = target_label_for_lang(lang_id).to_string();
    let target_path = probe
        .resolved_command
        .clone()
        .unwrap_or_else(|| lsp_managed_dir_for_lang(arbiter_home, lang_id));
    let guide = match probe.install_source {
        LspInstallSource::NotInstalled => {
            format!("当前未检测到已安装的 {target_label}，无需执行卸载。")
        }
        LspInstallSource::Homebrew => format!(
            "当前 {target_label} 来自 Homebrew ({})，非 Java 语言禁止自动删除外部 Homebrew 包。如需卸载请在终端执行：\nbrew uninstall {}",
            target_path.display(),
            target_label
        ),
        _ => format!(
            "当前 {target_label} 位于系统外部路径 ({})，为防止误删系统或共享环境文件，已禁止自动卸载。请使用原包管理器手动清理，或安装 Arbiter 托管版本覆盖优先级。",
            target_path.display()
        ),
    };
    LspInstallPlan {
        lang_id,
        action: LspInstallAction::Uninstall,
        target_label,
        source_label: probe.install_source.label().to_string(),
        target_path,
        command_preview: if probe.install_source == LspInstallSource::NotInstalled {
            "未安装，无需卸载".to_string()
        } else {
            "系统外部路径禁止自动卸载".to_string()
        },
        shell_command: None,
        manual_guide: Some(guide),
        missing_prereq: None,
    }
}

#[cfg_attr(not(target_os = "windows"), allow(unused_mut))]
fn finalize_platform_shell(mut plan: LspInstallPlan, windows_guide: Option<String>) -> LspInstallPlan {
    #[cfg(target_os = "windows")]
    {
        if plan.shell_command.is_some() {
            plan.shell_command = None;
            if let Some(guide) = windows_guide {
                plan.manual_guide = Some(guide);
            }
        }
    }
    #[cfg(not(target_os = "windows"))]
    let _ = windows_guide;

    plan
}

/// 生成指定语言在当前探测环境下的安装、升级或卸载执行计划。
pub fn plan_lsp_install_action(
    arbiter_home: &Path,
    lang_id: LspLangId,
    action: LspInstallAction,
    probe: &LanguageProbeStatus,
    java_status: Option<&JavaLspEnvStatus>,
) -> LspInstallPlan {
    let env = PrereqEnv::probe_system(arbiter_home);
    plan_lsp_install_action_with_env(arbiter_home, lang_id, action, probe, java_status, &env)
}

pub(crate) fn plan_lsp_install_action_with_env(
    arbiter_home: &Path,
    lang_id: LspLangId,
    action: LspInstallAction,
    probe: &LanguageProbeStatus,
    java_status: Option<&JavaLspEnvStatus>,
    env: &PrereqEnv,
) -> LspInstallPlan {
    match lang_id {
        LspLangId::Java => plan_java(arbiter_home, action, probe, java_status, env),
        LspLangId::Go => plan_go(arbiter_home, action, probe, env),
        LspLangId::TypeScript | LspLangId::Vue | LspLangId::Php => {
            plan_node_lang(arbiter_home, lang_id, action, probe, env)
        }
        LspLangId::Python => plan_python(arbiter_home, action, probe, env),
        LspLangId::Rust => plan_rust(arbiter_home, action, probe, env),
        LspLangId::Cpp => plan_cpp(arbiter_home, action, probe, env),
    }
}

fn plan_java(
    arbiter_home: &Path,
    action: LspInstallAction,
    probe: &LanguageProbeStatus,
    java_status: Option<&JavaLspEnvStatus>,
    env: &PrereqEnv,
) -> LspInstallPlan {
    let target_label = target_label_for_lang(LspLangId::Java).to_string();
    let owned_fallback;
    let status_ref = match java_status {
        Some(s) => s,
        None => {
            owned_fallback = fallback_java_status(probe, env.brew.is_some());
            &owned_fallback
        }
    };
    let managed_dir = lsp_managed_dir_for_lang(arbiter_home, LspLangId::Java);
    let managed_bin = managed_dir.join("bin/jdtls");

    match action {
        LspInstallAction::Install => {
            let cmd = resolve_jdtls_install_cmd(arbiter_home);
            let win_guide = format!(
                "Windows 端暂未提供 jdtls 一键安装脚本，请手动下载 Eclipse jdtls 最新构建并解压至：\n{}\n或使用 Scoop / Chocolatey 安装后在设置中指定 `jdtls` 路径。",
                managed_dir.display()
            );
            finalize_platform_shell(
                LspInstallPlan {
                    lang_id: LspLangId::Java,
                    action,
                    target_label,
                    source_label: LspInstallSource::ArbiterManaged.label().to_string(),
                    target_path: managed_bin,
                    command_preview: cmd.clone(),
                    shell_command: Some(cmd),
                    manual_guide: None,
                    missing_prereq: None,
                },
                Some(win_guide),
            )
        }
        LspInstallAction::Upgrade => {
            let is_brew = status_ref
                .effective_jdtls
                .as_ref()
                .is_some_and(|d| d.source == "Homebrew");
            let cmd = resolve_jdtls_upgrade_cmd(arbiter_home, status_ref);
            let target_path = if is_brew {
                probe
                    .resolved_command
                    .clone()
                    .or_else(|| status_ref.effective_jdtls.as_ref().map(|d| d.bin_path.clone()))
                    .unwrap_or_else(|| managed_bin.clone())
            } else {
                managed_bin
            };
            let source_label = if is_brew {
                LspInstallSource::Homebrew.label().to_string()
            } else {
                LspInstallSource::ArbiterManaged.label().to_string()
            };
            let win_guide = format!(
                "Windows 端暂未提供 jdtls 自动升级脚本，请手动下载最新版 Eclipse jdtls 覆盖至：\n{}",
                managed_dir.display()
            );
            finalize_platform_shell(
                LspInstallPlan {
                    lang_id: LspLangId::Java,
                    action,
                    target_label,
                    source_label,
                    target_path,
                    command_preview: cmd.clone(),
                    shell_command: Some(cmd),
                    manual_guide: None,
                    missing_prereq: None,
                },
                Some(win_guide),
            )
        }
        LspInstallAction::Uninstall => {
            if probe.install_source == LspInstallSource::NotInstalled
                || probe.install_source == LspInstallSource::SystemExternal
            {
                return external_uninstall_blocked_plan(LspLangId::Java, probe, arbiter_home);
            }
            match resolve_jdtls_uninstall_cmd(arbiter_home, status_ref) {
                Ok(cmd) => {
                    let is_brew = probe.install_source == LspInstallSource::Homebrew
                        || status_ref
                            .effective_jdtls
                            .as_ref()
                            .is_some_and(|d| d.source == "Homebrew");
                    let target_path = if is_brew {
                        probe
                            .resolved_command
                            .clone()
                            .unwrap_or_else(|| managed_dir.clone())
                    } else {
                        managed_dir.clone()
                    };
                    let win_guide = format!(
                        "请在文件管理器或终端中手动删除托管目录以卸载 jdtls：\n{}",
                        managed_dir.display()
                    );
                    finalize_platform_shell(
                        LspInstallPlan {
                            lang_id: LspLangId::Java,
                            action,
                            target_label,
                            source_label: probe.install_source.label().to_string(),
                            target_path,
                            command_preview: cmd.clone(),
                            shell_command: Some(cmd),
                            manual_guide: None,
                            missing_prereq: None,
                        },
                        Some(win_guide),
                    )
                }
                Err(err) => LspInstallPlan {
                    lang_id: LspLangId::Java,
                    action,
                    target_label,
                    source_label: probe.install_source.label().to_string(),
                    target_path: probe
                        .resolved_command
                        .clone()
                        .unwrap_or(managed_dir),
                    command_preview: "外部系统路径禁止自动卸载".to_string(),
                    shell_command: None,
                    manual_guide: Some(err.to_string()),
                    missing_prereq: None,
                },
            }
        }
    }
}

fn plan_go(
    arbiter_home: &Path,
    action: LspInstallAction,
    probe: &LanguageProbeStatus,
    env: &PrereqEnv,
) -> LspInstallPlan {
    let target_label = target_label_for_lang(LspLangId::Go).to_string();
    let managed_dir = lsp_managed_dir_for_lang(arbiter_home, LspLangId::Go);
    let bin_dir = managed_dir.join("bin");
    let target_bin = bin_dir.join(bin_name("gopls", false));

    match action {
        LspInstallAction::Install | LspInstallAction::Upgrade => {
            let preview = format!(
                "GOBIN={} go install golang.org/x/tools/gopls@latest",
                sh_quote(&bin_dir)
            );
            let Some(go_bin) = env.go.as_deref() else {
                return LspInstallPlan {
                    lang_id: LspLangId::Go,
                    action,
                    target_label,
                    source_label: LspInstallSource::ArbiterManaged.label().to_string(),
                    target_path: target_bin,
                    command_preview: preview.clone(),
                    shell_command: None,
                    manual_guide: Some(format!(
                        "未检测到 `go` 工具链。请先安装 Go（如 `brew install go` 或前往 https://go.dev/dl/），再在终端运行：\n{preview}"
                    )),
                    missing_prereq: Some("未检测到 Go 工具链 (`go` 命令)".to_string()),
                };
            };
            let path_prefix = shell_path_prefix(&[Some(go_bin)]);
            let shell = format!(
                "set -e\n{path_prefix}\nmkdir -p {bin}\nGOBIN={bin} {go} install golang.org/x/tools/gopls@latest\necho \"gopls 安装成功: {bin}/gopls\"",
                bin = sh_quote(&bin_dir),
                go = sh_quote(go_bin),
            );
            let win_guide = format!(
                "Windows 端请在 PowerShell 中执行以下受管安装命令：\n$env:GOBIN=\"{}\"; go install golang.org/x/tools/gopls@latest",
                bin_dir.display()
            );
            finalize_platform_shell(
                LspInstallPlan {
                    lang_id: LspLangId::Go,
                    action,
                    target_label,
                    source_label: LspInstallSource::ArbiterManaged.label().to_string(),
                    target_path: target_bin,
                    command_preview: preview,
                    shell_command: Some(shell),
                    manual_guide: None,
                    missing_prereq: None,
                },
                Some(win_guide),
            )
        }
        LspInstallAction::Uninstall => {
            if probe.install_source != LspInstallSource::ArbiterManaged {
                return external_uninstall_blocked_plan(LspLangId::Go, probe, arbiter_home);
            }
            let preview = format!("rm -rf {}", sh_quote(&managed_dir));
            let shell = format!(
                "rm -rf {} && echo \"已卸载 Arbiter 托管 gopls\"",
                sh_quote(&managed_dir)
            );
            let win_guide = format!(
                "请在终端或文件管理器中删除受管目录以卸载 gopls：\nRemove-Item -Recurse -Force \"{}\"",
                managed_dir.display()
            );
            finalize_platform_shell(
                LspInstallPlan {
                    lang_id: LspLangId::Go,
                    action,
                    target_label,
                    source_label: probe.install_source.label().to_string(),
                    target_path: managed_dir,
                    command_preview: preview,
                    shell_command: Some(shell),
                    manual_guide: None,
                    missing_prereq: None,
                },
                Some(win_guide),
            )
        }
    }
}

fn plan_node_new_dir_uninstall(
    lang_id: LspLangId,
    pkg: &str,
    target_label: String,
    probe: &LanguageProbeStatus,
    new_node_dir: &Path,
    legacy_node_dir: &Path,
    legacy_node_bin: &Path,
    env: &PrereqEnv,
) -> LspInstallPlan {
    let target_path = probe
        .resolved_command
        .clone()
        .unwrap_or_else(|| new_node_dir.to_path_buf());
    let source_label = probe.install_source.label().to_string();
    let has_legacy_residual = legacy_node_bin.is_file();

    if !has_legacy_residual {
        let preview = format!("rm -rf {}", sh_quote(new_node_dir));
        let shell = format!(
            "rm -rf {} && echo \"已卸载 Arbiter 托管 {pkg}\"",
            sh_quote(new_node_dir)
        );
        let win_guide = format!(
            "请删除受管隔离目录：\nRemove-Item -Recurse -Force \"{}\"",
            new_node_dir.display()
        );
        return finalize_platform_shell(
            LspInstallPlan {
                lang_id,
                action: LspInstallAction::Uninstall,
                target_label,
                source_label,
                target_path,
                command_preview: preview,
                shell_command: Some(shell),
                manual_guide: None,
                missing_prereq: None,
            },
            Some(win_guide),
        );
    }

    if let Some(npm_bin) = env.npm.as_deref() {
        let preview = format!(
            "rm -rf {} && npm --prefix {} uninstall {pkg}",
            sh_quote(new_node_dir),
            sh_quote(legacy_node_dir)
        );
        let path_prefix = shell_path_prefix(&[Some(npm_bin)]);
        let shell = format!(
            "set -e\n{path_prefix}\nrm -rf {new_dir}\n{npm} --prefix {legacy_dir} uninstall {pkg}\necho \"已卸载 Arbiter 托管 {pkg}（含旧共享目录残留）\"",
            new_dir = sh_quote(new_node_dir),
            legacy_dir = sh_quote(legacy_node_dir),
            npm = sh_quote(npm_bin),
        );
        let win_guide = format!(
            "请在终端运行以下命令删除受管隔离目录并清理旧共享目录残留：\nRemove-Item -Recurse -Force \"{}\" ; npm --prefix \"{}\" uninstall {pkg}",
            new_node_dir.display(),
            legacy_node_dir.display()
        );
        return finalize_platform_shell(
            LspInstallPlan {
                lang_id,
                action: LspInstallAction::Uninstall,
                target_label,
                source_label,
                target_path,
                command_preview: preview,
                shell_command: Some(shell),
                manual_guide: None,
                missing_prereq: None,
            },
            Some(win_guide),
        );
    }

    let legacy_cmd = format!("npm --prefix {} uninstall {pkg}", sh_quote(legacy_node_dir));
    let preview = format!("rm -rf {}", sh_quote(new_node_dir));
    let residual_msg = format!(
        "已删除隔离目录 {}，但旧共享目录仍有残留（{}）且缺少 npm；重探或安装 npm 后可执行：{legacy_cmd}",
        new_node_dir.display(),
        legacy_node_bin.display()
    );
    let shell = format!(
        "rm -rf {} && printf '%s\\n' '{}'",
        sh_quote(new_node_dir),
        residual_msg.replace('\'', "'\\''")
    );
    let manual_guide = format!(
        "检测到旧共享目录仍有残留（{}），但本机缺少 `npm` 命令。删除隔离目录后，重探或安装 `npm` 后可执行二次卸载：\n{legacy_cmd}",
        legacy_node_bin.display()
    );
    let win_guide = format!(
        "请删除受管隔离目录：\nRemove-Item -Recurse -Force \"{}\"\n检测到旧共享目录仍有残留（{}）且缺少 `npm`，重探或安装 `npm` 后请继续执行二次卸载：\nnpm --prefix \"{}\" uninstall {pkg}",
        new_node_dir.display(),
        legacy_node_bin.display(),
        legacy_node_dir.display()
    );
    finalize_platform_shell(
        LspInstallPlan {
            lang_id,
            action: LspInstallAction::Uninstall,
            target_label,
            source_label,
            target_path,
            command_preview: preview,
            shell_command: Some(shell),
            manual_guide: Some(manual_guide),
            missing_prereq: None,
        },
        Some(win_guide),
    )
}

fn plan_node_legacy_dir_uninstall(
    lang_id: LspLangId,
    pkg: &str,
    target_label: String,
    probe: &LanguageProbeStatus,
    legacy_node_dir: &Path,
    legacy_node_bin: PathBuf,
    env: &PrereqEnv,
) -> LspInstallPlan {
    let preview = format!("npm --prefix {} uninstall {pkg}", sh_quote(legacy_node_dir));
    let target_path = probe.resolved_command.clone().unwrap_or(legacy_node_bin);
    let source_label = probe.install_source.label().to_string();
    let Some(npm_bin) = env.npm.as_deref() else {
        return LspInstallPlan {
            lang_id,
            action: LspInstallAction::Uninstall,
            target_label,
            source_label,
            target_path,
            command_preview: preview.clone(),
            shell_command: None,
            manual_guide: Some(format!(
                "未检测到 `npm` 命令，无法执行自动卸载。请在安装 Node.js 后执行：\n{preview}"
            )),
            missing_prereq: Some("未检测到 Node.js / npm (`npm` 命令)".to_string()),
        };
    };
    let path_prefix = shell_path_prefix(&[Some(npm_bin)]);
    let shell = format!(
        "set -e\n{path_prefix}\n{npm} --prefix {dir} uninstall {pkg}\necho \"已卸载 Arbiter 托管 {pkg}\"",
        dir = sh_quote(legacy_node_dir),
        npm = sh_quote(npm_bin),
    );
    let win_guide = format!(
        "请在终端运行以下命令卸载受管包：\nnpm --prefix \"{}\" uninstall {pkg}",
        legacy_node_dir.display()
    );
    finalize_platform_shell(
        LspInstallPlan {
            lang_id,
            action: LspInstallAction::Uninstall,
            target_label,
            source_label,
            target_path,
            command_preview: preview,
            shell_command: Some(shell),
            manual_guide: None,
            missing_prereq: None,
        },
        Some(win_guide),
    )
}

fn plan_node_lang(
    arbiter_home: &Path,
    lang_id: LspLangId,
    action: LspInstallAction,
    probe: &LanguageProbeStatus,
    env: &PrereqEnv,
) -> LspInstallPlan {
    let (pkg, bin) = npm_pkg_and_bin(lang_id).expect("node-based language");
    let target_label = pkg.to_string();
    let new_node_dir = lsp_node_managed_dir(arbiter_home, lang_id).expect("node-based language");
    let legacy_node_dir = lsp_managed_root(arbiter_home).join("node");
    let new_node_bin = new_node_dir
        .join("node_modules/.bin")
        .join(bin_name(bin, true));
    let legacy_node_bin = legacy_node_dir
        .join("node_modules/.bin")
        .join(bin_name(bin, true));

    match action {
        LspInstallAction::Install | LspInstallAction::Upgrade => {
            let preview = format!(
                "npm --prefix {} install --no-save {pkg}@latest",
                sh_quote(&new_node_dir)
            );
            let Some(npm_bin) = env.npm.as_deref() else {
                return LspInstallPlan {
                    lang_id,
                    action,
                    target_label,
                    source_label: LspInstallSource::ArbiterManaged.label().to_string(),
                    target_path: new_node_bin,
                    command_preview: preview.clone(),
                    shell_command: None,
                    manual_guide: Some(format!(
                        "未检测到 `npm`（Node.js）。请先安装 Node.js（如 `brew install node` 或 https://nodejs.org/），再在终端运行：\n{preview}"
                    )),
                    missing_prereq: Some("未检测到 Node.js / npm (`npm` 命令)".to_string()),
                };
            };
            let path_prefix = shell_path_prefix(&[Some(npm_bin)]);
            let shell = format!(
                "set -e\n{path_prefix}\nmkdir -p {dir}\n{npm} --prefix {dir} install --no-save {pkg}@latest\necho \"{pkg} 安装成功: {dir}/node_modules/.bin/{bin}\"",
                dir = sh_quote(&new_node_dir),
                npm = sh_quote(npm_bin),
            );
            let win_guide = format!(
                "Windows 端请在终端运行以下命令安装受管语言服务：\nnpm --prefix \"{}\" install --no-save {pkg}@latest",
                new_node_dir.display()
            );
            finalize_platform_shell(
                LspInstallPlan {
                    lang_id,
                    action,
                    target_label,
                    source_label: LspInstallSource::ArbiterManaged.label().to_string(),
                    target_path: new_node_bin,
                    command_preview: preview,
                    shell_command: Some(shell),
                    manual_guide: None,
                    missing_prereq: None,
                },
                Some(win_guide),
            )
        }
        LspInstallAction::Uninstall => {
            if probe.install_source != LspInstallSource::ArbiterManaged {
                return external_uninstall_blocked_plan(lang_id, probe, arbiter_home);
            }

            let from_new_node = probe
                .resolved_command
                .as_deref()
                .is_some_and(|p| is_path_under(p, &new_node_dir))
                || (probe.resolved_command.is_none()
                    && (new_node_bin.is_file() || new_node_dir.exists()));
            if from_new_node {
                return plan_node_new_dir_uninstall(
                    lang_id,
                    pkg,
                    target_label,
                    probe,
                    &new_node_dir,
                    &legacy_node_dir,
                    &legacy_node_bin,
                    env,
                );
            }

            let from_legacy_node = probe
                .resolved_command
                .as_deref()
                .is_some_and(|p| is_path_under(p, &legacy_node_dir.join("node_modules")))
                || (probe.resolved_command.is_none() && legacy_node_bin.is_file());
            if from_legacy_node {
                return plan_node_legacy_dir_uninstall(
                    lang_id,
                    pkg,
                    target_label,
                    probe,
                    &legacy_node_dir,
                    legacy_node_bin,
                    env,
                );
            }

            external_uninstall_blocked_plan(lang_id, probe, arbiter_home)
        }
    }
}

fn plan_python(
    arbiter_home: &Path,
    action: LspInstallAction,
    probe: &LanguageProbeStatus,
    env: &PrereqEnv,
) -> LspInstallPlan {
    let target_label = target_label_for_lang(LspLangId::Python).to_string();
    let new_node_dir = lsp_node_managed_dir(arbiter_home, LspLangId::Python).unwrap();
    let legacy_node_dir = lsp_managed_root(arbiter_home).join("node");
    let py_dir = lsp_managed_root(arbiter_home).join("python");
    let bin_cmd = bin_name("basedpyright-langserver", true);
    let new_node_bin = new_node_dir.join("node_modules/.bin").join(&bin_cmd);
    let legacy_node_bin = legacy_node_dir.join("node_modules/.bin").join(&bin_cmd);
    let py_bin = py_dir.join("bin").join(bin_name("basedpyright-langserver", false));

    match action {
        LspInstallAction::Install | LspInstallAction::Upgrade => {
            if let Some(npm_bin) = env.npm.as_deref() {
                let preview = format!(
                    "npm --prefix {} install --no-save basedpyright@latest",
                    sh_quote(&new_node_dir)
                );
                let path_prefix = shell_path_prefix(&[Some(npm_bin)]);
                let shell = format!(
                    "set -e\n{path_prefix}\nmkdir -p {dir}\n{npm} --prefix {dir} install --no-save basedpyright@latest\necho \"basedpyright 安装成功: {dir}/node_modules/.bin/basedpyright-langserver\"",
                    dir = sh_quote(&new_node_dir),
                    npm = sh_quote(npm_bin),
                );
                let win_guide = format!(
                    "Windows 端请在终端运行以下命令安装 basedpyright：\nnpm --prefix \"{}\" install --no-save basedpyright@latest",
                    new_node_dir.display()
                );
                return finalize_platform_shell(
                    LspInstallPlan {
                        lang_id: LspLangId::Python,
                        action,
                        target_label,
                        source_label: LspInstallSource::ArbiterManaged.label().to_string(),
                        target_path: new_node_bin,
                        command_preview: preview,
                        shell_command: Some(shell),
                        manual_guide: None,
                        missing_prereq: None,
                    },
                    Some(win_guide),
                );
            }

            if let Some(py3_bin) = env.python3.as_deref() {
                let preview = format!(
                    "python3 -m venv {dir} && {pip} install --upgrade basedpyright",
                    dir = sh_quote(&py_dir),
                    pip = sh_quote(&py_dir.join("bin/pip")),
                );
                let path_prefix = shell_path_prefix(&[Some(py3_bin)]);
                let shell = format!(
                    "set -e\n{path_prefix}\nmkdir -p {parent}\n{py3} -m venv {dir}\n{pip} install --upgrade basedpyright\necho \"basedpyright (venv) 安装成功: {dir}/bin/basedpyright-langserver\"",
                    parent = sh_quote(py_dir.parent().unwrap_or(arbiter_home)),
                    py3 = sh_quote(py3_bin),
                    dir = sh_quote(&py_dir),
                    pip = sh_quote(&py_dir.join("bin/pip")),
                );
                let win_guide = format!(
                    "Windows 端请在终端运行以下命令创建隔离虚拟环境安装 basedpyright：\npython -m venv \"{dir}\" && \"{dir}\\Scripts\\pip.exe\" install --upgrade basedpyright",
                    dir = py_dir.display()
                );
                return finalize_platform_shell(
                    LspInstallPlan {
                        lang_id: LspLangId::Python,
                        action,
                        target_label,
                        source_label: LspInstallSource::ArbiterManaged.label().to_string(),
                        target_path: py_bin,
                        command_preview: preview,
                        shell_command: Some(shell),
                        manual_guide: None,
                        missing_prereq: None,
                    },
                    Some(win_guide),
                );
            }

            let preview = format!(
                "npm --prefix {} install --no-save basedpyright@latest",
                sh_quote(&new_node_dir)
            );
            LspInstallPlan {
                lang_id: LspLangId::Python,
                action,
                target_label,
                source_label: LspInstallSource::ArbiterManaged.label().to_string(),
                target_path: new_node_bin,
                command_preview: preview.clone(),
                shell_command: None,
                manual_guide: Some(format!(
                    "未检测到 `npm` 或 `python3`，无法自动安装 basedpyright。请安装 Node.js 或 Python 3 后执行以下任一命令：\n1) {preview}\n2) python3 -m venv {} && {}/bin/pip install --upgrade basedpyright",
                    sh_quote(&py_dir),
                    py_dir.display()
                )),
                missing_prereq: Some("未检测到 `npm` 或 `python3`".to_string()),
            }
        }
        LspInstallAction::Uninstall => {
            if probe.install_source != LspInstallSource::ArbiterManaged {
                return external_uninstall_blocked_plan(LspLangId::Python, probe, arbiter_home);
            }

            let from_new_node = probe
                .resolved_command
                .as_deref()
                .is_some_and(|p| is_path_under(p, &new_node_dir))
                || (probe.resolved_command.is_none() && new_node_bin.is_file());
            if from_new_node {
                return plan_node_new_dir_uninstall(
                    LspLangId::Python,
                    "basedpyright",
                    target_label,
                    probe,
                    &new_node_dir,
                    &legacy_node_dir,
                    &legacy_node_bin,
                    env,
                );
            }

            let from_legacy_node = !from_new_node
                && (probe
                    .resolved_command
                    .as_deref()
                    .is_some_and(|p| is_path_under(p, &legacy_node_dir.join("node_modules")))
                    || (probe.resolved_command.is_none() && legacy_node_bin.is_file()));
            if from_legacy_node {
                return plan_node_legacy_dir_uninstall(
                    LspLangId::Python,
                    "basedpyright",
                    target_label,
                    probe,
                    &legacy_node_dir,
                    legacy_node_bin,
                    env,
                );
            }

            let from_venv = !from_new_node
                && !from_legacy_node
                && (probe
                    .resolved_command
                    .as_deref()
                    .is_some_and(|p| is_path_under(p, &py_dir))
                    || (probe.resolved_command.is_none() && py_dir.exists()));
            if from_venv {
                let preview = format!("rm -rf {}", sh_quote(&py_dir));
                let shell = format!(
                    "rm -rf {} && echo \"已卸载 Arbiter 托管 basedpyright (venv)\"",
                    sh_quote(&py_dir)
                );
                let win_guide = format!(
                    "请删除 Python 虚拟环境受管目录：\nRemove-Item -Recurse -Force \"{}\"",
                    py_dir.display()
                );
                return finalize_platform_shell(
                    LspInstallPlan {
                        lang_id: LspLangId::Python,
                        action,
                        target_label,
                        source_label: probe.install_source.label().to_string(),
                        target_path: py_dir,
                        command_preview: preview,
                        shell_command: Some(shell),
                        manual_guide: None,
                        missing_prereq: None,
                    },
                    Some(win_guide),
                );
            }

            external_uninstall_blocked_plan(LspLangId::Python, probe, arbiter_home)
        }
    }
}

fn plan_rust(
    arbiter_home: &Path,
    action: LspInstallAction,
    probe: &LanguageProbeStatus,
    env: &PrereqEnv,
) -> LspInstallPlan {
    let target_label = target_label_for_lang(LspLangId::Rust).to_string();
    let managed_dir = lsp_managed_dir_for_lang(arbiter_home, LspLangId::Rust);
    let managed_bin = managed_dir.join("bin").join(bin_name("rust-analyzer", false));

    match action {
        LspInstallAction::Install | LspInstallAction::Upgrade => {
            if action == LspInstallAction::Upgrade
                && probe.install_source == LspInstallSource::Homebrew
            {
                let preview = "brew upgrade rust-analyzer".to_string();
                let target_path = probe
                    .resolved_command
                    .clone()
                    .unwrap_or_else(|| managed_bin.clone());
                let Some(brew_bin) = env.brew.as_deref() else {
                    return LspInstallPlan {
                        lang_id: LspLangId::Rust,
                        action,
                        target_label,
                        source_label: LspInstallSource::Homebrew.label().to_string(),
                        target_path,
                        command_preview: preview.clone(),
                        shell_command: None,
                        manual_guide: Some(format!(
                            "当前 rust-analyzer 来自 Homebrew，但未检测到 `brew` 命令。请在终端手动执行：\n{preview}"
                        )),
                        missing_prereq: Some("未检测到 Homebrew (`brew` 命令)".to_string()),
                    };
                };
                let path_prefix = shell_path_prefix(&[Some(brew_bin)]);
                let shell = format!(
                    "set -e\n{path_prefix}\n{brew} upgrade rust-analyzer\necho \"rust-analyzer (Homebrew) 已升级\"",
                    brew = sh_quote(brew_bin)
                );
                let win_guide =
                    "Windows 端请使用原包管理器升级 rust-analyzer，或运行：\nrustup component add rust-analyzer"
                        .to_string();
                return finalize_platform_shell(
                    LspInstallPlan {
                        lang_id: LspLangId::Rust,
                        action,
                        target_label,
                        source_label: LspInstallSource::Homebrew.label().to_string(),
                        target_path,
                        command_preview: preview,
                        shell_command: Some(shell),
                        manual_guide: None,
                        missing_prereq: None,
                    },
                    Some(win_guide),
                );
            }

            let prefer_managed_upgrade = action == LspInstallAction::Upgrade
                && matches!(
                    probe.install_source,
                    LspInstallSource::ArbiterManaged | LspInstallSource::SystemExternal
                );

            if !prefer_managed_upgrade && let Some(rustup_bin) = env.rustup.as_deref() {
                let preview = "rustup component add rust-analyzer".to_string();
                let path_prefix = shell_path_prefix(&[Some(rustup_bin)]);
                let shell = format!(
                    "set -e\n{path_prefix}\n{rustup} component add rust-analyzer\necho \"rust-analyzer (rustup) 已就绪\"",
                    rustup = sh_quote(rustup_bin)
                );
                let target_path = probe
                    .resolved_command
                    .clone()
                    .unwrap_or_else(|| cargo_bin_dir().join(bin_name("rust-analyzer", false)));
                let win_guide = "Windows 端请在终端运行：\nrustup component add rust-analyzer".to_string();
                return finalize_platform_shell(
                    LspInstallPlan {
                        lang_id: LspLangId::Rust,
                        action,
                        target_label,
                        source_label: LspInstallSource::Rustup.label().to_string(),
                        target_path,
                        command_preview: preview,
                        shell_command: Some(shell),
                        manual_guide: None,
                        missing_prereq: None,
                    },
                    Some(win_guide),
                );
            }

            let has_decompressor = env.gzip.is_some() || env.python3.is_some();
            if env.curl.is_none() || !has_decompressor {
                let missing = if env.curl.is_none() {
                    "未检测到 `rustup` 或 `curl`，无法下载 rust-analyzer".to_string()
                } else {
                    "未检测到 `gzip` 或 `python3`，无法解压 rust-analyzer 归档".to_string()
                };
                return LspInstallPlan {
                    lang_id: LspLangId::Rust,
                    action,
                    target_label,
                    source_label: LspInstallSource::ArbiterManaged.label().to_string(),
                    target_path: managed_bin,
                    command_preview: "rustup component add rust-analyzer".to_string(),
                    shell_command: None,
                    manual_guide: Some(format!(
                        "{missing}。推荐安装 Rustup 后执行 `rustup component add rust-analyzer`，或从 https://github.com/rust-lang/rust-analyzer/releases 下载对应平台二进制。"
                    )),
                    missing_prereq: Some(missing),
                };
            }

            let path_prefix = shell_path_prefix(&[
                env.curl.as_deref(),
                env.gzip.as_deref(),
                env.python3.as_deref(),
            ]);
            let shell = format!(
                "set -e\n{path_prefix}\n\
OS_RAW=$(uname -s)\n\
ARCH_RAW=$(uname -m)\n\
case \"${{OS_RAW}}:${{ARCH_RAW}}\" in\n\
  Darwin:arm64|Darwin:aarch64) TARGET=\"aarch64-apple-darwin\" ;;\n\
  Darwin:x86_64|Darwin:amd64) TARGET=\"x86_64-apple-darwin\" ;;\n\
  Linux:x86_64|Linux:amd64) TARGET=\"x86_64-unknown-linux-gnu\" ;;\n\
  Linux:arm64|Linux:aarch64) TARGET=\"aarch64-unknown-linux-gnu\" ;;\n\
  *) echo \"暂不支持的平台: ${{OS_RAW}}/${{ARCH_RAW}}\" >&2; exit 1 ;;\n\
esac\n\
DEST_BIN={dest_bin}\n\
TMP_DIR=$(mktemp -d)\n\
trap 'rm -rf \"$TMP_DIR\"' EXIT\n\
URL=\"https://github.com/rust-lang/rust-analyzer/releases/latest/download/rust-analyzer-${{TARGET}}.gz\"\n\
echo \"正在下载 rust-analyzer (${{TARGET}})...\"\n\
curl -fSL --connect-timeout 20 --retry 2 \"$URL\" -o \"$TMP_DIR/rust-analyzer.gz\"\n\
if command -v gzip >/dev/null 2>&1; then\n\
  gzip -dc \"$TMP_DIR/rust-analyzer.gz\" > \"$TMP_DIR/rust-analyzer\"\n\
elif command -v python3 >/dev/null 2>&1; then\n\
  python3 -c 'import gzip, shutil, sys; shutil.copyfileobj(gzip.open(sys.argv[1], \"rb\"), open(sys.argv[2], \"wb\"))' \"$TMP_DIR/rust-analyzer.gz\" \"$TMP_DIR/rust-analyzer\"\n\
else\n\
  echo \"缺少 gzip 或 python3，无法解压 rust-analyzer\" >&2; exit 1\n\
fi\n\
chmod +x \"$TMP_DIR/rust-analyzer\"\n\
mkdir -p \"$(dirname \"$DEST_BIN\")\"\n\
mv \"$TMP_DIR/rust-analyzer\" \"$DEST_BIN\"\n\
echo \"rust-analyzer 安装成功: $DEST_BIN\"",
                dest_bin = sh_quote(&managed_bin),
            );
            let win_guide = format!(
                "Windows 端推荐运行 `rustup component add rust-analyzer`，或从 GitHub Release 下载 `rust-analyzer-x86_64-pc-windows-msvc.zip` 解压至：\n{}",
                managed_bin.display()
            );
            finalize_platform_shell(
                LspInstallPlan {
                    lang_id: LspLangId::Rust,
                    action,
                    target_label,
                    source_label: LspInstallSource::ArbiterManaged.label().to_string(),
                    target_path: managed_bin,
                    command_preview: shell.clone(),
                    shell_command: Some(shell),
                    manual_guide: None,
                    missing_prereq: None,
                },
                Some(win_guide),
            )
        }
        LspInstallAction::Uninstall => match probe.install_source {
            LspInstallSource::Rustup => {
                let preview = "rustup component remove rust-analyzer".to_string();
                let target_path = probe
                    .resolved_command
                    .clone()
                    .unwrap_or_else(|| cargo_bin_dir().join(bin_name("rust-analyzer", false)));
                let Some(rustup_bin) = env.rustup.as_deref() else {
                    return LspInstallPlan {
                        lang_id: LspLangId::Rust,
                        action,
                        target_label,
                        source_label: probe.install_source.label().to_string(),
                        target_path,
                        command_preview: preview.clone(),
                        shell_command: None,
                        manual_guide: Some(format!(
                            "未检测到 `rustup` 命令，请在终端手动运行：\n{preview}"
                        )),
                        missing_prereq: Some("未检测到 `rustup` 命令".to_string()),
                    };
                };
                let path_prefix = shell_path_prefix(&[Some(rustup_bin)]);
                let shell = format!(
                    "set -e\n{path_prefix}\n{rustup} component remove rust-analyzer\necho \"已卸载 rustup rust-analyzer 组件\"",
                    rustup = sh_quote(rustup_bin)
                );
                let win_guide =
                    "请在终端运行以下命令卸载 rust-analyzer 组件：\nrustup component remove rust-analyzer"
                        .to_string();
                finalize_platform_shell(
                    LspInstallPlan {
                        lang_id: LspLangId::Rust,
                        action,
                        target_label,
                        source_label: probe.install_source.label().to_string(),
                        target_path,
                        command_preview: preview,
                        shell_command: Some(shell),
                        manual_guide: None,
                        missing_prereq: None,
                    },
                    Some(win_guide),
                )
            }
            LspInstallSource::ArbiterManaged => {
                let preview = format!("rm -rf {}", sh_quote(&managed_dir));
                let shell = format!(
                    "rm -rf {} && echo \"已卸载 Arbiter 托管 rust-analyzer\"",
                    sh_quote(&managed_dir)
                );
                let win_guide = format!(
                    "请删除受管目录以卸载 rust-analyzer：\nRemove-Item -Recurse -Force \"{}\"",
                    managed_dir.display()
                );
                finalize_platform_shell(
                    LspInstallPlan {
                        lang_id: LspLangId::Rust,
                        action,
                        target_label,
                        source_label: probe.install_source.label().to_string(),
                        target_path: managed_dir,
                        command_preview: preview,
                        shell_command: Some(shell),
                        manual_guide: None,
                        missing_prereq: None,
                    },
                    Some(win_guide),
                )
            }
            _ => external_uninstall_blocked_plan(LspLangId::Rust, probe, arbiter_home),
        },
    }
}

fn plan_cpp(
    arbiter_home: &Path,
    action: LspInstallAction,
    probe: &LanguageProbeStatus,
    env: &PrereqEnv,
) -> LspInstallPlan {
    let target_label = target_label_for_lang(LspLangId::Cpp).to_string();
    let managed_dir = lsp_managed_dir_for_lang(arbiter_home, LspLangId::Cpp);
    let target_bin = managed_dir.join("bin").join(bin_name("clangd", false));

    match action {
        LspInstallAction::Install | LspInstallAction::Upgrade => {
            let has_extractor = env.unzip.is_some() || env.python3.is_some();
            if env.curl.is_none() || !has_extractor {
                let missing = if env.curl.is_none() {
                    "未检测到 `curl` 命令，无法下载 clangd Release".to_string()
                } else {
                    "未检测到 `unzip` 或 `python3`，无法解压 clangd 压缩包".to_string()
                };
                return LspInstallPlan {
                    lang_id: LspLangId::Cpp,
                    action,
                    target_label,
                    source_label: LspInstallSource::ArbiterManaged.label().to_string(),
                    target_path: target_bin,
                    command_preview: "下载并解压 clangd/clangd 最新 Release".to_string(),
                    shell_command: None,
                    manual_guide: Some(format!(
                        "{missing}。请从 https://github.com/clangd/clangd/releases 下载对应平台归档解压至 {}，或通过系统包管理器安装 clangd。",
                        managed_dir.display()
                    )),
                    missing_prereq: Some(missing),
                };
            }

            let path_prefix = shell_path_prefix(&[
                env.curl.as_deref(),
                env.unzip.as_deref(),
                env.python3.as_deref(),
            ]);
            let shell = format!(
                "set -e\n{path_prefix}\n\
OS_RAW=$(uname -s)\n\
ARCH_RAW=$(uname -m)\n\
case \"$OS_RAW\" in\n\
  Darwin) ASSET_PREFIX=\"clangd-mac-\" ;;\n\
  Linux)\n\
    case \"$ARCH_RAW\" in\n\
      x86_64|amd64) ASSET_PREFIX=\"clangd-linux-\" ;;\n\
      *) echo \"暂未在 clangd/clangd Release 找到适用于 Linux $ARCH_RAW 的预编译包，请使用系统包管理器安装 clangd\" >&2; exit 1 ;;\n\
    esac\n\
    ;;\n\
  *) echo \"暂不支持的系统: $OS_RAW\" >&2; exit 1 ;;\n\
esac\n\
TMP_DIR=$(mktemp -d)\n\
trap 'rm -rf \"$TMP_DIR\"' EXIT\n\
echo \"正在获取 clangd 最新 Release 信息...\"\n\
RELEASE_JSON=$(curl -fsSL --connect-timeout 20 --retry 2 \"https://api.github.com/repos/clangd/clangd/releases/latest\")\n\
DOWNLOAD_URL=$(printf '%s' \"$RELEASE_JSON\" | grep -oE \"https://github\\.com/clangd/clangd/releases/download/[^\\\"]+/${{ASSET_PREFIX}}[^\\\"]+\\.zip\" | head -n 1)\n\
if [ -z \"$DOWNLOAD_URL\" ]; then\n\
  echo \"未能在 clangd/clangd 最新 Release 中匹配到 ${{ASSET_PREFIX}}*.zip 下载地址\" >&2\n\
  exit 1\n\
fi\n\
echo \"正在下载 $DOWNLOAD_URL ...\"\n\
curl -fSL --connect-timeout 20 --retry 2 \"$DOWNLOAD_URL\" -o \"$TMP_DIR/clangd.zip\"\n\
mkdir -p \"$TMP_DIR/extract\"\n\
if command -v unzip >/dev/null 2>&1; then\n\
  unzip -q \"$TMP_DIR/clangd.zip\" -d \"$TMP_DIR/extract\"\n\
elif command -v python3 >/dev/null 2>&1; then\n\
  python3 -m zipfile -e \"$TMP_DIR/clangd.zip\" \"$TMP_DIR/extract\"\n\
else\n\
  echo \"缺少 unzip 或 python3，无法解压 clangd 压缩包\" >&2\n\
  exit 1\n\
fi\n\
if [ -f \"$TMP_DIR/extract/bin/clangd\" ]; then\n\
  TOP_DIR=\"$TMP_DIR/extract\"\n\
else\n\
  TOP_DIR=$(find \"$TMP_DIR/extract\" -mindepth 1 -maxdepth 1 -type d | head -n 1)\n\
fi\n\
test -n \"$TOP_DIR\"\n\
chmod +x \"$TOP_DIR/bin/\"* 2>/dev/null || true\n\
test -x \"$TOP_DIR/bin/clangd\"\n\
DEST={dest}\n\
mkdir -p \"$(dirname \"$DEST\")\"\n\
rm -rf \"$DEST.old\"\n\
if [ -d \"$DEST\" ]; then mv \"$DEST\" \"$DEST.old\"; fi\n\
mv \"$TOP_DIR\" \"$DEST\"\n\
rm -rf \"$DEST.old\"\n\
echo \"clangd 安装成功: $DEST/bin/clangd\"",
                dest = sh_quote(&managed_dir),
            );
            let win_guide = format!(
                "Windows 端请从 https://github.com/clangd/clangd/releases 下载 `clangd-windows-*.zip` 并解压至：\n{}",
                managed_dir.display()
            );
            finalize_platform_shell(
                LspInstallPlan {
                    lang_id: LspLangId::Cpp,
                    action,
                    target_label,
                    source_label: LspInstallSource::ArbiterManaged.label().to_string(),
                    target_path: target_bin,
                    command_preview: shell.clone(),
                    shell_command: Some(shell),
                    manual_guide: None,
                    missing_prereq: None,
                },
                Some(win_guide),
            )
        }
        LspInstallAction::Uninstall => {
            if probe.install_source != LspInstallSource::ArbiterManaged {
                return external_uninstall_blocked_plan(LspLangId::Cpp, probe, arbiter_home);
            }
            let preview = format!("rm -rf {}", sh_quote(&managed_dir));
            let shell = format!(
                "rm -rf {} && echo \"已卸载 Arbiter 托管 clangd\"",
                sh_quote(&managed_dir)
            );
            let win_guide = format!(
                "请删除受管目录以卸载 clangd：\nRemove-Item -Recurse -Force \"{}\"",
                managed_dir.display()
            );
            finalize_platform_shell(
                LspInstallPlan {
                    lang_id: LspLangId::Cpp,
                    action,
                    target_label,
                    source_label: probe.install_source.label().to_string(),
                    target_path: managed_dir,
                    command_preview: preview,
                    shell_command: Some(shell),
                    manual_guide: None,
                    missing_prereq: None,
                },
                Some(win_guide),
            )
        }
    }
}

const LSP_VERSION_CACHE_TTL_SECS: u64 = 6 * 3600;
const LSP_VERSION_CACHE_FILE: &str = "lsp_version_status.json";

/// 单语言本地与远端版本检测状态（支持 6 小时磁盘缓存）。
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct LspVersionStatus {
    pub lang_id: LspLangId,
    #[serde(default)]
    pub current_version: Option<String>,
    #[serde(default)]
    pub current_build_id: Option<String>,
    #[serde(default)]
    pub latest_version: Option<String>,
    #[serde(default)]
    pub latest_build_id: Option<String>,
    #[serde(default)]
    pub update_available: bool,
    pub source: LspInstallSource,
    #[serde(default)]
    pub checked_at_unix: u64,
    #[serde(default)]
    pub remote_note: Option<String>,
}

impl Default for LspVersionStatus {
    fn default() -> Self {
        Self {
            lang_id: LspLangId::Java,
            current_version: None,
            current_build_id: None,
            latest_version: None,
            latest_build_id: None,
            update_available: false,
            source: LspInstallSource::NotInstalled,
            checked_at_unix: 0,
            remote_note: None,
        }
    }
}

fn lsp_version_cache_path(arbiter_home: &Path) -> PathBuf {
    arbiter_home.join("cache").join(LSP_VERSION_CACHE_FILE)
}

/// 从 `<arbiter_home>/cache/lsp_version_status.json` 读取已缓存的远端版本状态；失败或不存在时返回空表。
pub fn load_cached_lsp_version_statuses(
    arbiter_home: &Path,
) -> HashMap<LspLangId, LspVersionStatus> {
    let path = lsp_version_cache_path(arbiter_home);
    let Ok(content) = fs::read_to_string(&path) else {
        return HashMap::new();
    };
    serde_json::from_str(&content).unwrap_or_default()
}

static VERSION_CACHE_IO_LOCK: OnceLock<Mutex<()>> = OnceLock::new();
static VERSION_CACHE_TMP_SEQ: AtomicU64 = AtomicU64::new(0);

/// 原子增量合并写入 `<arbiter_home>/cache/lsp_version_status.json`。
pub fn save_cached_lsp_version_statuses(
    arbiter_home: &Path,
    statuses: &HashMap<LspLangId, LspVersionStatus>,
) {
    if statuses.is_empty() {
        return;
    }
    let _guard = VERSION_CACHE_IO_LOCK
        .get_or_init(|| Mutex::new(()))
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let path = lsp_version_cache_path(arbiter_home);
    let Some(parent) = path.parent() else {
        return;
    };
    if fs::create_dir_all(parent).is_err() {
        return;
    }
    let mut merged: HashMap<LspLangId, LspVersionStatus> = fs::read_to_string(&path)
        .ok()
        .and_then(|content| serde_json::from_str(&content).ok())
        .unwrap_or_default();
    for (&lang_id, status) in statuses {
        merged.insert(lang_id, status.clone());
    }
    let Ok(body) = serde_json::to_string_pretty(&merged) else {
        return;
    };
    let seq = VERSION_CACHE_TMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let tmp_path = parent.join(format!(
        "{LSP_VERSION_CACHE_FILE}.tmp.{}.{seq}",
        std::process::id()
    ));
    if fs::write(&tmp_path, body).is_ok() {
        if fs::rename(&tmp_path, &path).is_err() {
            let _ = fs::remove_file(&tmp_path);
        }
    } else {
        let _ = fs::remove_file(&tmp_path);
    }
}

fn now_unix_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

fn fetch_url_via_curl(curl_bin: &Path, path_env: &OsStr, url: &str) -> Option<String> {
    let out = Command::new(curl_bin)
        .args([
            "-fsSL",
            "--connect-timeout",
            "3",
            "--max-time",
            "4",
            "-H",
            "User-Agent: arbiter-lsp",
            url,
        ])
        .env("PATH", path_env)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let text = String::from_utf8(out.stdout).ok()?;
    Some(text)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RemoteVersionSourceKind {
    Npm(&'static str),
    Pypi(&'static str),
    GoProxy(&'static str),
    GitHubLatestTag(&'static str),
    RustAnalyzerGitHub,
    JdtlsSnapshot,
    JdtlsHomebrew,
}

impl RemoteVersionSourceKind {
    fn url(self) -> String {
        match self {
            Self::Npm(pkg) => {
                let encoded = pkg.replace('@', "%40").replace('/', "%2F");
                format!("https://registry.npmjs.org/{encoded}/latest")
            }
            Self::Pypi(pkg) => format!("https://pypi.org/pypi/{pkg}/json"),
            Self::GoProxy(mod_path) => format!("https://proxy.golang.org/{mod_path}/@latest"),
            Self::GitHubLatestTag(repo) => {
                format!("https://api.github.com/repos/{repo}/releases/latest")
            }
            Self::RustAnalyzerGitHub => {
                "https://api.github.com/repos/rust-lang/rust-analyzer/releases/latest".to_string()
            }
            Self::JdtlsSnapshot => {
                "https://download.eclipse.org/jdtls/snapshots/latest.txt".to_string()
            }
            Self::JdtlsHomebrew => {
                "https://formulae.brew.sh/api/formula/jdtls.json".to_string()
            }
        }
    }
}

fn command_file_stem(path: Option<&Path>) -> Option<String> {
    let name = path?.file_name()?.to_str()?.to_ascii_lowercase();
    let stem = name
        .strip_suffix(".exe")
        .or_else(|| name.strip_suffix(".cmd"))
        .or_else(|| name.strip_suffix(".bat"))
        .unwrap_or(&name);
    Some(stem.to_string())
}

fn parse_semver_core(raw: &str) -> Option<(Vec<u64>, bool)> {
    let trimmed = raw.trim().trim_start_matches(['v', 'V']);
    if trimmed.is_empty() {
        return None;
    }
    let without_build = trimmed.split('+').next().unwrap_or(trimmed);
    let (core, is_pre) = match without_build.split_once('-') {
        Some((c, _)) => (c, true),
        None => (without_build, false),
    };
    let mut nums = Vec::new();
    for seg in core.split('.') {
        if seg.is_empty() || !seg.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        nums.push(seg.parse::<u64>().ok()?);
    }
    if nums.is_empty() {
        return None;
    }
    Some((nums, is_pre))
}

fn compare_semver_tuples(a: &[u64], b: &[u64]) -> std::cmp::Ordering {
    let max_len = a.len().max(b.len());
    for idx in 0..max_len {
        let va = a.get(idx).copied().unwrap_or(0);
        let vb = b.get(idx).copied().unwrap_or(0);
        match va.cmp(&vb) {
            std::cmp::Ordering::Equal => continue,
            ord => return ord,
        }
    }
    std::cmp::Ordering::Equal
}

fn is_semver_newer(current: Option<&str>, latest: &str) -> bool {
    let Some(cur_raw) = current else {
        return false;
    };
    let (Some((cur_nums, cur_pre)), Some((lat_nums, lat_pre))) =
        (parse_semver_core(cur_raw), parse_semver_core(latest))
    else {
        return false;
    };
    match compare_semver_tuples(&lat_nums, &cur_nums) {
        std::cmp::Ordering::Greater => true,
        std::cmp::Ordering::Less => false,
        std::cmp::Ordering::Equal => !lat_pre && cur_pre,
    }
}

fn normalize_iso_date_like(raw: &str) -> Option<String> {
    let trimmed = raw.trim().trim_start_matches(['v', 'V']);
    if is_iso_date_str(trimmed) {
        return Some(trimmed.to_string());
    }
    let replaced = trimmed.replace('.', "-");
    if is_iso_date_str(&replaced) {
        return Some(replaced);
    }
    None
}

fn is_rust_analyzer_newer(
    current_ver: Option<&str>,
    current_date: Option<&str>,
    latest_tag: &str,
) -> bool {
    let latest_date = normalize_iso_date_like(latest_tag);
    if let (Some(cur_d), Some(lat_d)) = (
        current_date.and_then(normalize_iso_date_like),
        latest_date.as_deref(),
    ) {
        return lat_d > cur_d.as_str();
    }
    if let (Some(cur_v), Some(lat_d)) = (
        current_ver.and_then(normalize_iso_date_like),
        latest_date.as_deref(),
    ) {
        return lat_d > cur_v.as_str();
    }
    if latest_date.is_none() {
        return is_semver_newer(current_ver, latest_tag);
    }
    false
}

fn parse_jdtls_snapshot_latest_txt(body: &str) -> Option<(String, Option<String>)> {
    let first_line = body.lines().map(str::trim).find(|l| !l.is_empty())?;
    let file_name = first_line.rsplit('/').next().unwrap_or(first_line);
    let stem = file_name
        .strip_suffix(".tar.gz")
        .or_else(|| file_name.strip_suffix(".tgz"))
        .or_else(|| file_name.strip_suffix(".zip"))
        .unwrap_or(file_name);
    let rest = stem.strip_prefix("jdt-language-server-")?;
    if let Some((ver, ts_raw)) = rest.rsplit_once('-') {
        let ver_trimmed = ver.trim();
        let digits: String = ts_raw.chars().filter(char::is_ascii_digit).collect();
        let ts = (digits.len() >= 8).then_some(digits);
        if !ver_trimmed.is_empty() {
            return Some((ver_trimmed.to_string(), ts));
        }
    }
    (!rest.trim().is_empty()).then(|| (rest.trim().to_string(), None))
}

fn is_jdtls_snapshot_newer(
    current_ver: Option<&str>,
    current_ts: Option<&str>,
    latest_ver: &str,
    latest_ts: Option<&str>,
) -> bool {
    if let (Some(cts), Some(lts)) = (current_ts, latest_ts) {
        if cts.len() == lts.len() {
            return lts > cts;
        }
        if let (Some(cv), Some(lv)) = (current_ver, Some(latest_ver))
            && let (Some((cn, _)), Some((ln, _))) = (parse_semver_core(cv), parse_semver_core(lv))
        {
            match compare_semver_tuples(&ln, &cn) {
                std::cmp::Ordering::Greater => return true,
                std::cmp::Ordering::Less => return false,
                std::cmp::Ordering::Equal => {}
            }
        }
        let max_len = cts.len().max(lts.len());
        let c_padded = format!("{cts:0<max_len$}");
        let l_padded = format!("{lts:0<max_len$}");
        return l_padded > c_padded;
    }
    is_semver_newer(current_ver, latest_ver)
}

fn parse_remote_response(
    source_kind: RemoteVersionSourceKind,
    body: &str,
) -> Option<(String, Option<String>)> {
    match source_kind {
        RemoteVersionSourceKind::Npm(_) => {
            let val: Value = serde_json::from_str(body).ok()?;
            let ver = val.get("version")?.as_str()?.trim();
            let clean = ver.strip_prefix('v').unwrap_or(ver).trim();
            (!clean.is_empty()).then(|| (clean.to_string(), None))
        }
        RemoteVersionSourceKind::Pypi(_) => {
            let val: Value = serde_json::from_str(body).ok()?;
            let ver = val.get("info")?.get("version")?.as_str()?.trim();
            let clean = ver.strip_prefix('v').unwrap_or(ver).trim();
            (!clean.is_empty()).then(|| (clean.to_string(), None))
        }
        RemoteVersionSourceKind::GoProxy(_) => {
            let val: Value = serde_json::from_str(body).ok()?;
            let ver = val.get("Version")?.as_str()?.trim();
            let clean = ver.strip_prefix('v').unwrap_or(ver).trim();
            (!clean.is_empty()).then(|| (clean.to_string(), None))
        }
        RemoteVersionSourceKind::GitHubLatestTag(_) => {
            let val: Value = serde_json::from_str(body).ok()?;
            let tag = val.get("tag_name")?.as_str()?.trim();
            let clean = tag.strip_prefix('v').unwrap_or(tag).trim();
            (!clean.is_empty()).then(|| (clean.to_string(), None))
        }
        RemoteVersionSourceKind::RustAnalyzerGitHub => {
            let val: Value = serde_json::from_str(body).ok()?;
            let tag = val.get("tag_name")?.as_str()?.trim();
            let clean = tag.strip_prefix('v').unwrap_or(tag).trim();
            if clean.is_empty() {
                return None;
            }
            let build_id = normalize_iso_date_like(clean);
            Some((clean.to_string(), build_id))
        }
        RemoteVersionSourceKind::JdtlsSnapshot => parse_jdtls_snapshot_latest_txt(body),
        RemoteVersionSourceKind::JdtlsHomebrew => {
            let val: Value = serde_json::from_str(body).ok()?;
            let ver = val.get("versions")?.get("stable")?.as_str()?.trim();
            let clean = ver.strip_prefix('v').unwrap_or(ver).trim();
            (!clean.is_empty()).then(|| (clean.to_string(), None))
        }
    }
}

enum LanguageCheckPlan {
    Deterministic(LspVersionStatus),
    Remote {
        base: LspVersionStatus,
        source_kind: RemoteVersionSourceKind,
    },
}

fn prepare_language_check_plan(
    arbiter_home: &Path,
    cfg: &MultiLspConfig,
    probe: &LanguageProbeStatus,
) -> LanguageCheckPlan {
    let lang_id = probe.lang_id;
    let source = probe.install_source;

    let (current_version, current_build_id) = match lang_id {
        LspLangId::Java if cfg.java.backend == JavaBackendKind::Jdtls => {
            if let Some(bin) = probe.resolved_command.as_deref() {
                let (ver, build_ts) = detect_jdtls_version_and_build_from_bin(bin);
                (ver.or_else(|| probe.version.clone()), build_ts)
            } else {
                (probe.version.clone(), None)
            }
        }
        LspLangId::Rust => {
            let build_date = probe
                .resolved_command
                .as_deref()
                .and_then(|bin| probe_rust_analyzer_build_date(arbiter_home, bin));
            (probe.version.clone(), build_date)
        }
        _ => (probe.version.clone(), None),
    };

    let base = LspVersionStatus {
        lang_id,
        current_version,
        current_build_id,
        latest_version: None,
        latest_build_id: None,
        update_available: false,
        source,
        checked_at_unix: 0,
        remote_note: None,
    };

    if source == LspInstallSource::NotInstalled {
        return LanguageCheckPlan::Deterministic(base);
    }

    if lang_id == LspLangId::Java {
        if cfg.java.backend != JavaBackendKind::Jdtls {
            let mut status = base;
            status.remote_note = Some(format!(
                "当前 Java 后端为 {}，已抑制 jdtls 升级提示",
                cfg.java.backend.label()
            ));
            return LanguageCheckPlan::Deterministic(status);
        }
        let source_kind = if source == LspInstallSource::Homebrew {
            RemoteVersionSourceKind::JdtlsHomebrew
        } else {
            RemoteVersionSourceKind::JdtlsSnapshot
        };
        return LanguageCheckPlan::Remote { base, source_kind };
    }

    if lang_id == LspLangId::Rust && source == LspInstallSource::Rustup {
        let mut status = base;
        status.remote_note = Some("随 rustup toolchain 维护（执行 rustup update）".to_string());
        return LanguageCheckPlan::Deterministic(status);
    }

    let has_custom_cmd = cfg
        .lang_config(lang_id)
        .and_then(|c| c.command.as_deref())
        .map(str::trim)
        .is_some_and(|s| !s.is_empty());
    if has_custom_cmd {
        let mut status = base;
        status.remote_note = Some("已配置自定义命令，跳过远端版本检测".to_string());
        return LanguageCheckPlan::Deterministic(status);
    }

    let stem = command_file_stem(probe.resolved_command.as_deref());
    let source_kind = match lang_id {
        LspLangId::TypeScript => {
            if stem.as_deref() == Some("typescript-language-server") {
                RemoteVersionSourceKind::Npm("typescript-language-server")
            } else {
                RemoteVersionSourceKind::Npm("@vtsls/language-server")
            }
        }
        LspLangId::Vue => RemoteVersionSourceKind::Npm("@vue/language-server"),
        LspLangId::Php => {
            if stem.as_deref() == Some("phpactor") {
                let mut status = base;
                status.remote_note = Some("当前使用 phpactor，仅展示本地版本".to_string());
                return LanguageCheckPlan::Deterministic(status);
            }
            RemoteVersionSourceKind::Npm("intelephense")
        }
        LspLangId::Python => {
            if stem.as_deref() == Some("pyright-langserver") {
                let mut status = base;
                status.remote_note =
                    Some("当前使用 pyright-langserver 备选，仅展示本地版本".to_string());
                return LanguageCheckPlan::Deterministic(status);
            }
            let py_venv_dir = lsp_managed_dir_for_lang(arbiter_home, LspLangId::Python);
            let is_venv = probe
                .resolved_command
                .as_deref()
                .is_some_and(|p| is_path_under(p, &py_venv_dir));
            if is_venv {
                RemoteVersionSourceKind::Pypi("basedpyright")
            } else {
                RemoteVersionSourceKind::Npm("basedpyright")
            }
        }
        LspLangId::Go => RemoteVersionSourceKind::GoProxy("golang.org/x/tools/gopls"),
        LspLangId::Cpp => RemoteVersionSourceKind::GitHubLatestTag("clangd/clangd"),
        LspLangId::Rust => RemoteVersionSourceKind::RustAnalyzerGitHub,
        LspLangId::Java => unreachable!("handled above"),
    };

    LanguageCheckPlan::Remote { base, source_kind }
}

fn evaluate_remote_version_result(
    mut status: LspVersionStatus,
    source_kind: RemoteVersionSourceKind,
    response_body: Option<&str>,
    checked_at_unix: u64,
) -> LspVersionStatus {
    status.checked_at_unix = checked_at_unix;
    let Some(body) = response_body else {
        return status;
    };
    let Some((latest_ver, latest_build_id)) = parse_remote_response(source_kind, body) else {
        return status;
    };
    status.update_available = match source_kind {
        RemoteVersionSourceKind::RustAnalyzerGitHub => is_rust_analyzer_newer(
            status.current_version.as_deref(),
            status.current_build_id.as_deref(),
            &latest_ver,
        ),
        RemoteVersionSourceKind::JdtlsSnapshot => is_jdtls_snapshot_newer(
            status.current_version.as_deref(),
            status.current_build_id.as_deref(),
            &latest_ver,
            latest_build_id.as_deref(),
        ),
        _ => is_semver_newer(status.current_version.as_deref(), &latest_ver),
    };
    status.latest_version = Some(latest_ver);
    status.latest_build_id = latest_build_id;
    status
}

fn check_updates_with_fetcher<F>(
    arbiter_home: &Path,
    cfg: &MultiLspConfig,
    probes: &[LanguageProbeStatus],
    force_remote: bool,
    now_unix: u64,
    fetcher: F,
) -> HashMap<LspLangId, LspVersionStatus>
where
    F: Fn(&str) -> Option<String> + Sync,
{
    let cached = load_cached_lsp_version_statuses(arbiter_home);
    let mut results: HashMap<LspLangId, LspVersionStatus> = HashMap::with_capacity(probes.len());
    let mut pending_remote: Vec<(LspVersionStatus, RemoteVersionSourceKind)> = Vec::new();

    for probe in probes {
        match prepare_language_check_plan(arbiter_home, cfg, probe) {
            LanguageCheckPlan::Deterministic(status) => {
                results.insert(status.lang_id, status);
            }
            LanguageCheckPlan::Remote { base, source_kind } => {
                if !force_remote
                    && let Some(c) = cached.get(&base.lang_id)
                    && c.source == base.source
                    && c.current_version == base.current_version
                    && c.current_build_id == base.current_build_id
                    && c.checked_at_unix > 0
                    && now_unix.saturating_sub(c.checked_at_unix) < LSP_VERSION_CACHE_TTL_SECS
                {
                    results.insert(base.lang_id, c.clone());
                } else {
                    pending_remote.push((base, source_kind));
                }
            }
        }
    }

    if !pending_remote.is_empty() {
        let fetched: Vec<LspVersionStatus> = std::thread::scope(|scope| {
            let mut handles = Vec::with_capacity(pending_remote.len());
            for (base, source_kind) in pending_remote {
                let fetcher_ref = &fetcher;
                handles.push(scope.spawn(move || {
                    let url = source_kind.url();
                    let body = fetcher_ref(&url);
                    evaluate_remote_version_result(
                        base,
                        source_kind,
                        body.as_deref(),
                        now_unix,
                    )
                }));
            }
            handles
                .into_iter()
                .filter_map(|h| h.join().ok())
                .collect()
        });
        for st in fetched {
            results.insert(st.lang_id, st);
        }
    }

    if !results.is_empty() {
        save_cached_lsp_version_statuses(arbiter_home, &results);
    }
    results
}

/// 并发检查全 8 语言远端最新版本（复用 6 小时未过期缓存，除非 `force_remote == true`）并原子写盘。
pub fn probe_and_check_lsp_updates(
    arbiter_home: &Path,
    cfg: &MultiLspConfig,
    probes: &[LanguageProbeStatus],
    force_remote: bool,
) -> HashMap<LspLangId, LspVersionStatus> {
    let managed_bins = lsp_managed_bin_dirs(arbiter_home);
    let curl_bin = resolve_executable_with_prefix("curl", &managed_bins);
    let enriched_path = build_enriched_path(&managed_bins);
    let now_unix = now_unix_secs();

    check_updates_with_fetcher(arbiter_home, cfg, probes, force_remote, now_unix, |url| {
        let curl = curl_bin.as_deref()?;
        fetch_url_via_curl(curl, &enriched_path, url)
    })
}

/// 检查单个语言的远端最新版本（复用 6 小时未过期缓存，除非 `force_remote == true`）并增量原子写盘。
pub fn probe_and_check_single_lsp_update(
    arbiter_home: &Path,
    cfg: &MultiLspConfig,
    probe: &LanguageProbeStatus,
    force_remote: bool,
) -> Option<LspVersionStatus> {
    probe_and_check_lsp_updates(arbiter_home, cfg, std::slice::from_ref(probe), force_remote)
        .remove(&probe.lang_id)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn make_temp_dir(name: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let dir = std::env::temp_dir().join(format!(
            "arbiter-lsp-inst-{name}-{}-{nanos}",
            std::process::id()
        ));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn base_probe(
        arbiter_home: &Path,
        lang_id: LspLangId,
        source: LspInstallSource,
        resolved: Option<PathBuf>,
    ) -> LanguageProbeStatus {
        LanguageProbeStatus {
            lang_id,
            display_name: lang_id.display_name().to_string(),
            enabled: true,
            installed: resolved.is_some(),
            resolved_command: resolved,
            effective_args: Vec::new(),
            backend_label: lang_id.id_str().to_string(),
            detail: String::new(),
            lombok_jar: None,
            install_source: source,
            can_uninstall: matches!(
                source,
                LspInstallSource::ArbiterManaged | LspInstallSource::Rustup
            ) || (lang_id == LspLangId::Java && source == LspInstallSource::Homebrew),
            version: None,
            managed_dir: lsp_managed_dir_for_lang(arbiter_home, lang_id),
            install_hint: default_install_hint(lang_id),
            prereq_summary: None,
        }
    }

    fn full_prereq_env() -> PrereqEnv {
        PrereqEnv {
            go: Some(PathBuf::from("/usr/local/go/bin/go")),
            npm: Some(PathBuf::from("/opt/homebrew/bin/npm")),
            python3: Some(PathBuf::from("/usr/bin/python3")),
            rustup: Some(PathBuf::from("/Users/test/.cargo/bin/rustup")),
            curl: Some(PathBuf::from("/usr/bin/curl")),
            unzip: Some(PathBuf::from("/usr/bin/unzip")),
            gzip: Some(PathBuf::from("/usr/bin/gzip")),
            brew: Some(PathBuf::from("/opt/homebrew/bin/brew")),
        }
    }

    #[test]
    fn install_source_labels_and_managed_dirs_match_spec() {
        assert_eq!(LspInstallSource::ArbiterManaged.label(), "Arbiter 托管");
        assert_eq!(LspInstallSource::Homebrew.label(), "Homebrew");
        assert_eq!(LspInstallSource::Rustup.label(), "Rustup");
        assert_eq!(LspInstallSource::SystemExternal.label(), "系统外部已有");
        assert_eq!(LspInstallSource::NotInstalled.label(), "未安装");

        let home = PathBuf::from("/tmp/arbiter-home");
        assert_eq!(lsp_managed_root(&home), home.join("tools/lsp"));
        assert_eq!(lsp_managed_dir_for_lang(&home, LspLangId::Java), home.join("tools/jdtls"));
        assert_eq!(lsp_managed_dir_for_lang(&home, LspLangId::Go), home.join("tools/lsp/go"));
        assert_eq!(lsp_managed_dir_for_lang(&home, LspLangId::TypeScript), home.join("tools/lsp/node/typescript"));
        assert_eq!(lsp_managed_dir_for_lang(&home, LspLangId::Vue), home.join("tools/lsp/node/vue"));
        assert_eq!(lsp_managed_dir_for_lang(&home, LspLangId::Php), home.join("tools/lsp/node/php"));
        assert_eq!(lsp_managed_dir_for_lang(&home, LspLangId::Python), home.join("tools/lsp/python"));
        assert_eq!(lsp_managed_dir_for_lang(&home, LspLangId::Rust), home.join("tools/lsp/rust"));
        assert_eq!(lsp_managed_dir_for_lang(&home, LspLangId::Cpp), home.join("tools/lsp/clangd"));

        let bins = lsp_managed_bin_dirs(&home);
        assert!(bins.contains(&home.join("tools/lsp/go/bin")));
        assert!(bins.contains(&home.join("tools/lsp/node/node_modules/.bin")));
        assert!(bins.contains(&home.join("tools/lsp/python/bin")));
        assert!(bins.contains(&home.join("tools/lsp/rust/bin")));
        assert!(bins.contains(&home.join("tools/lsp/clangd/bin")));
    }

    #[test]
    fn detect_install_source_enforces_external_uninstall_safety_redline() {
        let sandbox = make_temp_dir("source-detect");
        let home = sandbox.join("home");
        fs::create_dir_all(&home).unwrap();

        assert_eq!(
            detect_install_source_for_path(&home, LspLangId::Go, None, None),
            (LspInstallSource::NotInstalled, false)
        );

        let managed_gopls = home.join("tools/lsp/go/bin/gopls");
        assert_eq!(
            detect_install_source_for_path(&home, LspLangId::Go, Some(&managed_gopls), None),
            (LspInstallSource::ArbiterManaged, true)
        );

        let sys_clangd = PathBuf::from("/usr/bin/clangd");
        assert_eq!(
            detect_install_source_for_path(&home, LspLangId::Cpp, Some(&sys_clangd), None),
            (LspInstallSource::SystemExternal, false)
        );

        let xcode_clangd = PathBuf::from(
            "/Library/Developer/CommandLineTools/usr/bin/clangd",
        );
        assert_eq!(
            detect_install_source_for_path(&home, LspLangId::Cpp, Some(&xcode_clangd), None),
            (LspInstallSource::SystemExternal, false)
        );

        let brew_clangd = PathBuf::from("/opt/homebrew/bin/clangd");
        assert_eq!(
            detect_install_source_for_path(&home, LspLangId::Cpp, Some(&brew_clangd), None),
            (LspInstallSource::Homebrew, false)
        );

        let rustup_ra = PathBuf::from("/Users/dev/.rustup/toolchains/stable-aarch64-apple-darwin/bin/rust-analyzer");
        assert_eq!(
            detect_install_source_for_path(&home, LspLangId::Rust, Some(&rustup_ra), None),
            (LspInstallSource::Rustup, true)
        );

        let java_brew_status = JavaLspEnvStatus {
            jdtls_installed: true,
            effective_jdtls: Some(DetectedJdtls {
                bin_path: PathBuf::from("/opt/homebrew/bin/jdtls"),
                version: Some("1.40.0".to_string()),
                source: "Homebrew".to_string(),
            }),
            ..Default::default()
        };
        assert_eq!(
            detect_install_source_for_path(
                &home,
                LspLangId::Java,
                Some(Path::new("/opt/homebrew/bin/jdtls")),
                Some(&java_brew_status),
            ),
            (LspInstallSource::Homebrew, true)
        );

        let _ = fs::remove_dir_all(&sandbox);
    }

    #[test]
    fn plans_all_eight_languages_install_upgrade_and_uninstall() {
        let sandbox = make_temp_dir("plans-all");
        let home = sandbox.join("home");
        fs::create_dir_all(&home).unwrap();
        let env = full_prereq_env();

        for &lang in LspLangId::all() {
            let probe_none = base_probe(&home, lang, LspInstallSource::NotInstalled, None);
            let install_plan = plan_lsp_install_action_with_env(
                &home,
                lang,
                LspInstallAction::Install,
                &probe_none,
                None,
                &env,
            );
            #[cfg(not(target_os = "windows"))]
            assert!(
                install_plan.shell_command.is_some(),
                "{lang:?} install should produce shell_command"
            );
            assert!(install_plan.missing_prereq.is_none());

            let managed_cmd = match lang {
                LspLangId::Java => home.join("tools/jdtls/bin/jdtls"),
                LspLangId::Go => home.join("tools/lsp/go/bin/gopls"),
                LspLangId::TypeScript => home.join("tools/lsp/node/node_modules/.bin/vtsls"),
                LspLangId::Vue => home.join("tools/lsp/node/node_modules/.bin/vue-language-server"),
                LspLangId::Php => home.join("tools/lsp/node/node_modules/.bin/intelephense"),
                LspLangId::Python => {
                    home.join("tools/lsp/node/node_modules/.bin/basedpyright-langserver")
                }
                LspLangId::Rust => home.join("tools/lsp/rust/bin/rust-analyzer"),
                LspLangId::Cpp => home.join("tools/lsp/clangd/bin/clangd"),
            };
            let probe_managed =
                base_probe(&home, lang, LspInstallSource::ArbiterManaged, Some(managed_cmd));

            let upgrade_plan = plan_lsp_install_action_with_env(
                &home,
                lang,
                LspInstallAction::Upgrade,
                &probe_managed,
                None,
                &env,
            );
            #[cfg(not(target_os = "windows"))]
            assert!(
                upgrade_plan.shell_command.is_some(),
                "{lang:?} upgrade should produce shell_command"
            );

            let uninstall_plan = plan_lsp_install_action_with_env(
                &home,
                lang,
                LspInstallAction::Uninstall,
                &probe_managed,
                None,
                &env,
            );
            #[cfg(not(target_os = "windows"))]
            assert!(
                uninstall_plan.shell_command.is_some(),
                "{lang:?} managed uninstall should produce shell_command"
            );

            // External system path MUST NEVER be auto-uninstalled
            let ext_probe = base_probe(
                &home,
                lang,
                LspInstallSource::SystemExternal,
                Some(PathBuf::from("/usr/local/bin/external-lsp")),
            );
            let ext_uninstall = plan_lsp_install_action_with_env(
                &home,
                lang,
                LspInstallAction::Uninstall,
                &ext_probe,
                None,
                &env,
            );
            assert!(
                ext_uninstall.shell_command.is_none(),
                "{lang:?} SystemExternal uninstall must forbid shell_command"
            );
            assert!(ext_uninstall.manual_guide.is_some());
        }

        let _ = fs::remove_dir_all(&sandbox);
    }

    #[test]
    fn plans_prereq_missing_python_fallback_and_rust_strategies() {
        let sandbox = make_temp_dir("prereq-fallback");
        let home = sandbox.join("home");
        fs::create_dir_all(&home).unwrap();

        // 1. Go missing `go`
        let mut no_go = full_prereq_env();
        no_go.go = None;
        let go_probe = base_probe(&home, LspLangId::Go, LspInstallSource::NotInstalled, None);
        let go_plan = plan_lsp_install_action_with_env(
            &home,
            LspLangId::Go,
            LspInstallAction::Install,
            &go_probe,
            None,
            &no_go,
        );
        assert!(go_plan.shell_command.is_none());
        assert!(go_plan.missing_prereq.is_some());
        assert!(go_plan.manual_guide.is_some());
        assert!(go_plan.command_preview.contains("go install golang.org/x/tools/gopls@latest"));

        // 2. Python prefers npm, falls back to python3 -m venv when npm is missing
        let py_probe_none = base_probe(&home, LspLangId::Python, LspInstallSource::NotInstalled, None);
        let with_npm = full_prereq_env();
        let py_npm_plan = plan_lsp_install_action_with_env(
            &home,
            LspLangId::Python,
            LspInstallAction::Install,
            &py_probe_none,
            None,
            &with_npm,
        );
        assert!(py_npm_plan.command_preview.contains("npm --prefix"));
        assert!(py_npm_plan.command_preview.contains("basedpyright@latest"));

        let mut no_npm = full_prereq_env();
        no_npm.npm = None;
        let py_venv_plan = plan_lsp_install_action_with_env(
            &home,
            LspLangId::Python,
            LspInstallAction::Install,
            &py_probe_none,
            None,
            &no_npm,
        );
        assert!(py_venv_plan.command_preview.contains("-m venv"));
        assert!(py_venv_plan.command_preview.contains("pip"));
        assert!(py_venv_plan.command_preview.contains("install --upgrade basedpyright"));
        #[cfg(not(target_os = "windows"))]
        assert!(py_venv_plan.shell_command.is_some());

        // Python uninstall chooses npm uninstall vs rm -rf python dir based on resolved path
        let py_from_node = base_probe(
            &home,
            LspLangId::Python,
            LspInstallSource::ArbiterManaged,
            Some(home.join("tools/lsp/node/node_modules/.bin/basedpyright-langserver")),
        );
        let py_un_node = plan_lsp_install_action_with_env(
            &home,
            LspLangId::Python,
            LspInstallAction::Uninstall,
            &py_from_node,
            None,
            &with_npm,
        );
        assert!(py_un_node.command_preview.contains("uninstall basedpyright"));

        let py_from_venv = base_probe(
            &home,
            LspLangId::Python,
            LspInstallSource::ArbiterManaged,
            Some(home.join("tools/lsp/python/bin/basedpyright-langserver")),
        );
        let py_un_venv = plan_lsp_install_action_with_env(
            &home,
            LspLangId::Python,
            LspInstallAction::Uninstall,
            &py_from_venv,
            None,
            &no_npm,
        );
        assert!(py_un_venv.command_preview.contains("rm -rf"));
        assert!(py_un_venv.command_preview.contains("tools/lsp/python"));

        // 3. Python missing both npm and python3
        let mut no_npm_no_py = no_npm.clone();
        no_npm_no_py.python3 = None;
        let py_fail = plan_lsp_install_action_with_env(
            &home,
            LspLangId::Python,
            LspInstallAction::Install,
            &py_probe_none,
            None,
            &no_npm_no_py,
        );
        assert!(py_fail.shell_command.is_none());
        assert!(py_fail.missing_prereq.is_some());

        // 4. Rust uses rustup when available, falls back to GitHub Release download without rustup
        let rust_probe_none = base_probe(&home, LspLangId::Rust, LspInstallSource::NotInstalled, None);
        let rust_rustup_plan = plan_lsp_install_action_with_env(
            &home,
            LspLangId::Rust,
            LspInstallAction::Install,
            &rust_probe_none,
            None,
            &with_npm,
        );
        assert_eq!(rust_rustup_plan.command_preview, "rustup component add rust-analyzer");

        let rust_probe_rustup = base_probe(
            &home,
            LspLangId::Rust,
            LspInstallSource::Rustup,
            Some(PathBuf::from("/Users/dev/.cargo/bin/rust-analyzer")),
        );
        let rust_rustup_un = plan_lsp_install_action_with_env(
            &home,
            LspLangId::Rust,
            LspInstallAction::Uninstall,
            &rust_probe_rustup,
            None,
            &with_npm,
        );
        assert_eq!(rust_rustup_un.command_preview, "rustup component remove rust-analyzer");

        let mut no_rustup = full_prereq_env();
        no_rustup.rustup = None;
        let rust_release_plan = plan_lsp_install_action_with_env(
            &home,
            LspLangId::Rust,
            LspInstallAction::Install,
            &rust_probe_none,
            None,
            &no_rustup,
        );
        assert!(rust_release_plan.command_preview.contains("rust-lang/rust-analyzer/releases/latest"));
        assert!(rust_release_plan.command_preview.contains("chmod +x"));

        // SystemExternal + Upgrade installs managed GitHub Release even when rustup is present
        let rust_ext_probe = base_probe(
            &home,
            LspLangId::Rust,
            LspInstallSource::SystemExternal,
            Some(PathBuf::from("/usr/local/bin/rust-analyzer")),
        );
        let rust_ext_upgrade = plan_lsp_install_action_with_env(
            &home,
            LspLangId::Rust,
            LspInstallAction::Upgrade,
            &rust_ext_probe,
            None,
            &with_npm,
        );
        assert_eq!(rust_ext_upgrade.source_label, LspInstallSource::ArbiterManaged.label());
        assert_eq!(
            rust_ext_upgrade.target_path,
            home.join("tools/lsp/rust/bin").join(bin_name("rust-analyzer", false))
        );
        assert!(rust_ext_upgrade.command_preview.contains("rust-lang/rust-analyzer/releases/latest"));
        assert!(!rust_ext_upgrade.command_preview.contains("rustup component add"));
        #[cfg(not(target_os = "windows"))]
        assert!(rust_ext_upgrade.shell_command.is_some());

        // Homebrew + Upgrade runs `brew upgrade rust-analyzer` when brew exists, and blocks without falling back to rustup when brew is missing
        let rust_brew_probe = base_probe(
            &home,
            LspLangId::Rust,
            LspInstallSource::Homebrew,
            Some(PathBuf::from("/opt/homebrew/bin/rust-analyzer")),
        );
        let rust_brew_upgrade = plan_lsp_install_action_with_env(
            &home,
            LspLangId::Rust,
            LspInstallAction::Upgrade,
            &rust_brew_probe,
            None,
            &with_npm,
        );
        assert_eq!(rust_brew_upgrade.source_label, LspInstallSource::Homebrew.label());
        assert_eq!(rust_brew_upgrade.command_preview, "brew upgrade rust-analyzer");
        #[cfg(not(target_os = "windows"))]
        assert!(
            rust_brew_upgrade
                .shell_command
                .as_deref()
                .is_some_and(|s| s.contains("upgrade rust-analyzer"))
        );

        let mut no_brew = full_prereq_env();
        no_brew.brew = None;
        let rust_brew_missing = plan_lsp_install_action_with_env(
            &home,
            LspLangId::Rust,
            LspInstallAction::Upgrade,
            &rust_brew_probe,
            None,
            &no_brew,
        );
        assert_eq!(rust_brew_missing.command_preview, "brew upgrade rust-analyzer");
        assert!(rust_brew_missing.shell_command.is_none());
        assert!(rust_brew_missing.missing_prereq.is_some());

        // Rustup + Upgrade continues to use rustup component add
        let rust_rustup_upgrade = plan_lsp_install_action_with_env(
            &home,
            LspLangId::Rust,
            LspInstallAction::Upgrade,
            &rust_probe_rustup,
            None,
            &with_npm,
        );
        assert_eq!(rust_rustup_upgrade.command_preview, "rustup component add rust-analyzer");

        // 5. Cpp clangd supports unzip or python3 -m zipfile
        let cpp_probe_none = base_probe(&home, LspLangId::Cpp, LspInstallSource::NotInstalled, None);
        let mut no_unzip = full_prereq_env();
        no_unzip.unzip = None;
        let cpp_py_zip = plan_lsp_install_action_with_env(
            &home,
            LspLangId::Cpp,
            LspInstallAction::Install,
            &cpp_probe_none,
            None,
            &no_unzip,
        );
        #[cfg(not(target_os = "windows"))]
        assert!(cpp_py_zip.shell_command.is_some());
        assert!(cpp_py_zip.command_preview.contains("python3 -m zipfile"));

        // 6. Non-Java Homebrew binary cannot be auto-uninstalled
        let brew_go = base_probe(
            &home,
            LspLangId::Go,
            LspInstallSource::Homebrew,
            Some(PathBuf::from("/opt/homebrew/bin/gopls")),
        );
        let (_, brew_go_can) = detect_install_source_for_path(
            &home,
            LspLangId::Go,
            brew_go.resolved_command.as_deref(),
            None,
        );
        assert!(!brew_go_can);
        let brew_go_un = plan_lsp_install_action_with_env(
            &home,
            LspLangId::Go,
            LspInstallAction::Uninstall,
            &brew_go,
            None,
            &with_npm,
        );
        assert!(brew_go_un.shell_command.is_none());

        // 7. shell_path_prefix never nests single quotes inside double quotes, even for spaced paths
        let spaced_dir = sandbox.join("path with spaces");
        fs::create_dir_all(&spaced_dir).unwrap();
        let fake_tool = spaced_dir.join("npm");
        fs::write(&fake_tool, "#!/bin/sh\necho ok\n").unwrap();
        let prefix = shell_path_prefix(&[Some(fake_tool.as_path())]);
        assert!(
            !prefix.contains("\"'"),
            "must not wrap single-quoted dirs inside double quotes: {prefix}"
        );

        #[cfg(unix)]
        {
            use std::process::Command;
            // Verify spaced directory survives POSIX shell PATH expansion and generated scripts parse cleanly
            let path_check = Command::new("sh")
                .args(["-c", &format!("{prefix}; printf '%s' \"$PATH\"")])
                .output()
                .expect("run sh PATH check");
            assert!(path_check.status.success());
            let resolved_path = String::from_utf8_lossy(&path_check.stdout);
            assert!(
                resolved_path.split(':').any(|entry| entry == spaced_dir.to_string_lossy()),
                "spaced path entry missing from evaluated PATH: {resolved_path}"
            );

            let node_plan = plan_lsp_install_action_with_env(
                &home,
                LspLangId::TypeScript,
                LspInstallAction::Install,
                &base_probe(&home, LspLangId::TypeScript, LspInstallSource::NotInstalled, None),
                None,
                &with_npm,
            );
            let script = node_plan.shell_command.expect("ts install script on unix");
            let syntax = Command::new("sh")
                .args(["-n", "-c", &script])
                .output()
                .expect("run sh -n");
            assert!(
                syntax.status.success(),
                "generated script failed sh -n: {}",
                String::from_utf8_lossy(&syntax.stderr)
            );
        }

        let _ = fs::remove_dir_all(&sandbox);
    }

    #[test]
    fn checks_all_language_remote_versions_and_enforces_source_boundaries() {
        let sandbox = make_temp_dir("remote-versions");
        let home = sandbox.join("home");
        fs::create_dir_all(&home).unwrap();

        // Prepare fake jdtls with core jar for build timestamp extraction
        let jdtls_bin = home.join("tools/jdtls/bin/jdtls");
        fs::create_dir_all(jdtls_bin.parent().unwrap()).unwrap();
        fs::write(&jdtls_bin, "#!/bin/sh\n").unwrap();
        let jdtls_plugins = home.join("tools/jdtls/plugins");
        fs::create_dir_all(&jdtls_plugins).unwrap();
        fs::write(
            jdtls_plugins.join("org.eclipse.jdt.ls.core_1.46.0.v20250327-1314.jar"),
            b"jar",
        )
        .unwrap();

        // Prepare fake rust-analyzer printing date in --version output
        let ra_bin = home.join("tools/lsp/rust/bin/rust-analyzer");
        fs::create_dir_all(ra_bin.parent().unwrap()).unwrap();
        fs::write(
            &ra_bin,
            "#!/bin/sh\necho 'rust-analyzer 0.3.2371-standalone (3b14d9f1b9 2025-03-30)'\n",
        )
        .unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mut perms = fs::metadata(&ra_bin).unwrap().permissions();
            perms.set_mode(0o755);
            fs::set_permissions(&ra_bin, perms).unwrap();
        }

        let mut probes = vec![
            {
                let mut p = base_probe(&home, LspLangId::Java, LspInstallSource::ArbiterManaged, Some(jdtls_bin));
                p.version = Some("1.46.0".to_string());
                p
            },
            {
                let mut p = base_probe(
                    &home,
                    LspLangId::TypeScript,
                    LspInstallSource::ArbiterManaged,
                    Some(home.join("tools/lsp/node/node_modules/.bin/vtsls")),
                );
                p.version = Some("0.2.6".to_string());
                p
            },
            {
                let mut p = base_probe(
                    &home,
                    LspLangId::Vue,
                    LspInstallSource::ArbiterManaged,
                    Some(home.join("tools/lsp/node/node_modules/.bin/vue-language-server")),
                );
                p.version = Some("2.2.8".to_string());
                p
            },
            {
                let mut p = base_probe(
                    &home,
                    LspLangId::Php,
                    LspInstallSource::ArbiterManaged,
                    Some(home.join("tools/lsp/node/node_modules/.bin/intelephense")),
                );
                p.version = Some("1.14.0".to_string());
                p
            },
            {
                let mut p = base_probe(
                    &home,
                    LspLangId::Python,
                    LspInstallSource::ArbiterManaged,
                    Some(home.join("tools/lsp/python/bin/basedpyright-langserver")),
                );
                p.version = Some("1.28.0".to_string());
                p
            },
            {
                let mut p = base_probe(
                    &home,
                    LspLangId::Go,
                    LspInstallSource::ArbiterManaged,
                    Some(home.join("tools/lsp/go/bin/gopls")),
                );
                p.version = Some("0.18.1".to_string());
                p
            },
            {
                let mut p = base_probe(
                    &home,
                    LspLangId::Cpp,
                    LspInstallSource::SystemExternal,
                    Some(PathBuf::from("/usr/bin/clangd")),
                );
                p.version = Some("18.1.3".to_string());
                p
            },
            {
                let mut p = base_probe(&home, LspLangId::Rust, LspInstallSource::ArbiterManaged, Some(ra_bin.clone()));
                p.version = Some("0.3.2371-standalone".to_string());
                p
            },
        ];

        let cfg = MultiLspConfig::default();
        let results = check_updates_with_fetcher(&home, &cfg, &probes, true, 1_700_000_000, |url| {
            match url {
                "https://download.eclipse.org/jdtls/snapshots/latest.txt" => {
                    Some("jdt-language-server-1.46.0-202504011532.tar.gz\n".to_string())
                }
                "https://registry.npmjs.org/%40vtsls%2Flanguage-server/latest" => {
                    Some(r#"{"version":"0.2.9"}"#.to_string())
                }
                "https://registry.npmjs.org/%40vue%2Flanguage-server/latest" => {
                    Some(r#"{"version":"2.2.8"}"#.to_string())
                }
                // Simulate single-language HTTP failure / 403 for PHP
                "https://registry.npmjs.org/intelephense/latest" => None,
                "https://pypi.org/pypi/basedpyright/json" => {
                    Some(r#"{"info":{"version":"1.29.0"}}"#.to_string())
                }
                "https://proxy.golang.org/golang.org/x/tools/gopls/@latest" => {
                    Some(r#"{"Version":"v0.18.1"}"#.to_string())
                }
                "https://api.github.com/repos/clangd/clangd/releases/latest" => {
                    Some(r#"{"tag_name":"19.1.2"}"#.to_string())
                }
                "https://api.github.com/repos/rust-lang/rust-analyzer/releases/latest" => {
                    Some(r#"{"tag_name":"2025-04-07"}"#.to_string())
                }
                _ => None,
            }
        });

        // jdtls: same display version 1.46.0, newer build timestamp 202504011532 > 202503271314
        let j = &results[&LspLangId::Java];
        assert_eq!(j.current_version.as_deref(), Some("1.46.0"));
        assert_eq!(j.current_build_id.as_deref(), Some("202503271314"));
        assert_eq!(j.latest_version.as_deref(), Some("1.46.0"));
        assert_eq!(j.latest_build_id.as_deref(), Some("202504011532"));
        assert!(j.update_available);

        // TS: 0.2.9 > 0.2.6
        assert!(results[&LspLangId::TypeScript].update_available);
        assert_eq!(results[&LspLangId::TypeScript].latest_version.as_deref(), Some("0.2.9"));

        // Vue: 2.2.8 == 2.2.8
        assert!(!results[&LspLangId::Vue].update_available);
        assert_eq!(results[&LspLangId::Vue].latest_version.as_deref(), Some("2.2.8"));

        // PHP: failed fetch does not block others, sets latest_version = None, update_available = false
        assert!(!results[&LspLangId::Php].update_available);
        assert_eq!(results[&LspLangId::Php].latest_version, None);

        // Python venv -> PyPI 1.29.0 > 1.28.0
        assert!(results[&LspLangId::Python].update_available);
        assert_eq!(results[&LspLangId::Python].latest_version.as_deref(), Some("1.29.0"));

        // Go: v0.18.1 stripped to 0.18.1 == 0.18.1
        assert!(!results[&LspLangId::Go].update_available);
        assert_eq!(results[&LspLangId::Go].latest_version.as_deref(), Some("0.18.1"));

        // Cpp: SystemExternal 19.1.2 > 18.1.3
        assert!(results[&LspLangId::Cpp].update_available);
        assert_eq!(results[&LspLangId::Cpp].latest_version.as_deref(), Some("19.1.2"));

        // Rust: date 2025-04-07 > 2025-03-30
        let r = &results[&LspLangId::Rust];
        assert_eq!(r.current_build_id.as_deref(), Some("2025-03-30"));
        assert_eq!(r.latest_build_id.as_deref(), Some("2025-04-07"));
        assert!(r.update_available);

        // Boundary 1: Rustup source suppresses update and sets remote_note
        probes[7].install_source = LspInstallSource::Rustup;
        let rustup_res = check_updates_with_fetcher(&home, &cfg, &probes, true, 1_700_000_010, |_| {
            panic!("Rustup should not query remote")
        });
        assert!(!rustup_res[&LspLangId::Rust].update_available);
        assert_eq!(rustup_res[&LspLangId::Rust].latest_version, None);
        assert!(
            rustup_res[&LspLangId::Rust]
                .remote_note
                .as_deref()
                .is_some_and(|n| n.contains("rustup update"))
        );

        // Boundary 2: Non-Jdtls Java backend suppresses jdtls update
        let mut non_jdtls_cfg = cfg.clone();
        non_jdtls_cfg.java.backend = JavaBackendKind::JavaAnalyzer;
        let non_jdtls_res = check_updates_with_fetcher(
            &home,
            &non_jdtls_cfg,
            &probes[0..1],
            true,
            1_700_000_020,
            |_| panic!("non-jdtls backend should not query jdtls remote"),
        );
        assert!(!non_jdtls_res[&LspLangId::Java].update_available);
        assert_eq!(non_jdtls_res[&LspLangId::Java].latest_version, None);
        assert!(non_jdtls_res[&LspLangId::Java].remote_note.is_some());

        // Boundary 3: Custom command override skips remote check
        let mut custom_ts_cfg = cfg.clone();
        custom_ts_cfg.typescript.command = Some("/custom/bin/vtsls".to_string());
        let custom_ts_res = check_updates_with_fetcher(
            &home,
            &custom_ts_cfg,
            &probes[1..2],
            true,
            1_700_000_030,
            |_| panic!("custom command should skip remote"),
        );
        assert!(!custom_ts_res[&LspLangId::TypeScript].update_available);
        assert_eq!(custom_ts_res[&LspLangId::TypeScript].latest_version, None);

        let _ = fs::remove_dir_all(&sandbox);
    }

    #[test]
    fn lsp_version_status_cache_persists_and_respects_ttl_and_force_refresh() {
        let sandbox = make_temp_dir("version-cache");
        let home = sandbox.join("home");
        fs::create_dir_all(&home).unwrap();

        let mut go_probe = base_probe(
            &home,
            LspLangId::Go,
            LspInstallSource::ArbiterManaged,
            Some(home.join("tools/lsp/go/bin/gopls")),
        );
        go_probe.version = Some("0.18.0".to_string());

        let mut py_node_probe = base_probe(
            &home,
            LspLangId::Python,
            LspInstallSource::ArbiterManaged,
            Some(home.join("tools/lsp/node/node_modules/.bin/basedpyright-langserver")),
        );
        py_node_probe.version = Some("1.28.0".to_string());

        let probes = vec![go_probe.clone(), py_node_probe];
        let cfg = MultiLspConfig::default();

        // Initial check populates cache on disk
        let calls = std::sync::atomic::AtomicUsize::new(0);
        let first = check_updates_with_fetcher(&home, &cfg, &probes, false, 1_000, |url| {
            calls.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            match url {
                "https://proxy.golang.org/golang.org/x/tools/gopls/@latest" => {
                    Some(r#"{"Version":"v0.18.1"}"#.to_string())
                }
                "https://registry.npmjs.org/basedpyright/latest" => {
                    Some(r#"{"version":"1.28.0"}"#.to_string())
                }
                _ => None,
            }
        });
        assert_eq!(calls.load(std::sync::atomic::Ordering::Relaxed), 2);
        assert!(first[&LspLangId::Go].update_available);
        assert!(!first[&LspLangId::Python].update_available);

        // Reload from disk succeeds
        let loaded = load_cached_lsp_version_statuses(&home);
        assert_eq!(loaded, first);

        // Within 6h TTL and !force_remote, cached results are reused without invoking fetcher
        let within_ttl =
            check_updates_with_fetcher(&home, &cfg, &probes, false, 1_000 + 3_600, |_| {
                panic!("should reuse valid TTL cache");
            });
        assert_eq!(within_ttl, first);

        // force_remote = true bypasses TTL cache
        let forced =
            check_updates_with_fetcher(&home, &cfg, &probes, true, 1_000 + 3_600, |url| match url {
                "https://proxy.golang.org/golang.org/x/tools/gopls/@latest" => {
                    Some(r#"{"Version":"v0.19.0"}"#.to_string())
                }
                "https://registry.npmjs.org/basedpyright/latest" => {
                    Some(r#"{"version":"1.29.1"}"#.to_string())
                }
                _ => None,
            });
        assert_eq!(forced[&LspLangId::Go].latest_version.as_deref(), Some("0.19.0"));
        assert!(forced[&LspLangId::Python].update_available);

        // After TTL expires (6 * 3600s), refreshes automatically even with force_remote = false
        let expired = check_updates_with_fetcher(
            &home,
            &cfg,
            &probes,
            false,
            1_000 + 3_600 + 6 * 3600,
            |url| match url {
                "https://proxy.golang.org/golang.org/x/tools/gopls/@latest" => {
                    Some(r#"{"Version":"v0.20.0"}"#.to_string())
                }
                "https://registry.npmjs.org/basedpyright/latest" => {
                    Some(r#"{"version":"1.29.1"}"#.to_string())
                }
                _ => None,
            },
        );
        assert_eq!(expired[&LspLangId::Go].latest_version.as_deref(), Some("0.20.0"));

        let _ = fs::remove_dir_all(&sandbox);
    }
}
