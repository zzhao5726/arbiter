//! 同步资产白名单与本机私有黑名单过滤器（`design.md` §4.6）。
//!
//! 采用「黑名单精确归因 + 白名单 fail-closed」双层判定：
//! 先按本机私有/派生缓存/运行态/同步内部状态黑名单给出明确排除原因，
//! 再按白名单放行，其余一律 `NotWhitelisted` 排除。

use std::{borrow::Cow, fmt, fs, io, path::Path};

use arbiter_workspace::gateway_credentials;
use serde_json::Value;
use zeroize::Zeroizing;

/// 被排除的原因（用于同步摘要与告警归因）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExcludeReason {
    /// 本机绝对路径与单机覆写（`root_path`/`cwd`、`worktree-bases.json`、`java_lsp.json`、`openspec-cli.json` 等）
    MachinePrivatePath,
    /// 派生与环境缓存（`cache/*`、`cli-env-cache.json`、`model-cache.json` 及临时索引）
    DerivedCache,
    /// 运行时临时态与日志/账本（`run/*`、`prompts/*`、`gateway/ledger/*`、终端历史、日志）
    RuntimeState,
    /// 同步引擎自身状态（`sync/*`：config/state/conflicts）
    SyncInternal,
    /// 不在白名单内（fail-closed）
    NotWhitelisted,
}

/// 单个相对路径的同步判定结果。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SyncDecision {
    Include,
    Exclude(ExcludeReason),
}

impl SyncDecision {
    pub fn is_include(self) -> bool {
        matches!(self, Self::Include)
    }
}

/// 本机私有文件（按完整路径段匹配，亦排除技能目录中的副本）。
const MACHINE_PRIVATE_FILES: &[&str] = &[
    "projects.json",
    "worktree-bases.json",
    "java_lsp.json",
    "openspec-cli.json",
    "library/library_applied.json",
    "gateway/tokens.json",
    "gateway/responses-state.json",
];

/// 本机私有目录前缀（含其全部子路径）。
const MACHINE_PRIVATE_PREFIXES: &[&str] = &["library/backups/"];

/// 派生与环境缓存文件。
const DERIVED_CACHE_FILES: &[&str] = &["cli-env-cache.json", "model-cache.json"];

/// Arbiter Home 下的构建与临时目录。
const DERIVED_CACHE_PREFIXES: &[&str] = &["build/", "target/", "tmp/", ".tmp/"];

/// 运行时临时态与日志/账本目录前缀。
const RUNTIME_PREFIXES: &[&str] = &["run/", "prompts/", "gateway/ledger/", "logs/", "history/"];

/// 同步引擎自身状态目录前缀。
const SYNC_INTERNAL_PREFIXES: &[&str] = &["sync/"];

/// 白名单文件（逐字精确匹配）。
pub(crate) const WHITELIST_FILES: &[&str] = &[
    "terminal.json",
    "app-prefs.json", // 含 rail_pinned_entries
    "stage_agent_routes.json",
    gateway_credentials::CONFIG_PATH,
    gateway_credentials::RELATIVE_PATH,
    "library/mcp.json",
    "library/rtk.json",
    "library/skill-targets.json",
];

/// 从 `arbiter_home()` 出发判定文件路径；仅做词法判定，读文件时请使用 [`read_syncable_file`]。
pub fn classify(rel_path: &Path) -> SyncDecision {
    let Some(rel) = relative_key(rel_path) else {
        return SyncDecision::Exclude(ExcludeReason::MachinePrivatePath);
    };
    classify_key(&rel)
}

/// 判定以 `/` 分隔的同步键；公开入口同样校验，不能用白名单前缀绕过路径约束。
pub fn classify_rel(rel: &str) -> SyncDecision {
    let rel = rel.strip_prefix("./").unwrap_or(rel);
    classify_key(rel)
}

fn classify_key(rel: &str) -> SyncDecision {
    use ExcludeReason::*;
    let exclude = SyncDecision::Exclude;
    if rel.is_empty() {
        return SyncDecision::Exclude(ExcludeReason::NotWhitelisted);
    }
    if rel.split('/').any(|part| {
        part.is_empty()
            || matches!(part, "." | "..")
            || part.ends_with(['.', ' '])
            || part.contains(['\\', ':'])
            || part.chars().any(char::is_control)
    }) {
        return exclude(MachinePrivatePath);
    }

    // 目录白名单（尤其是技能包）不豁免嵌套的本机文件、缓存与运行产物。
    let lower = rel.to_ascii_lowercase();
    if lower == "gateway/credentials.key"
        || MACHINE_PRIVATE_FILES
            .iter()
            .any(|p| ends_with_path(&lower, p))
        || MACHINE_PRIVATE_PREFIXES
            .iter()
            .any(|p| lower.starts_with(p))
        || lower.split('/').any(|p| p == ".git")
    {
        return exclude(MachinePrivatePath);
    }
    let basename = lower.rsplit('/').next().unwrap_or(&lower);
    if DERIVED_CACHE_FILES.contains(&basename)
        || DERIVED_CACHE_PREFIXES
            .iter()
            .any(|prefix| lower.starts_with(prefix))
        || lower
            .split('/')
            .any(|part| matches!(part, "cache" | ".cache"))
    {
        return exclude(DerivedCache);
    }
    let history_name = basename.replace('-', "_");
    if RUNTIME_PREFIXES.iter().any(|p| lower.starts_with(p))
        || lower.contains("/gateway/ledger/")
        || lower.split('/').any(|p| {
            matches!(
                p,
                "logs" | "history" | "terminal_history" | "terminal-history"
            )
        })
        || basename.ends_with(".log")
        || history_name == "terminal_history"
        || history_name.starts_with("terminal_history.")
    {
        return exclude(RuntimeState);
    }
    if SYNC_INTERNAL_PREFIXES.iter().any(|p| lower.starts_with(p)) {
        return exclude(SyncInternal);
    }
    if is_whitelisted(rel) {
        SyncDecision::Include
    } else {
        exclude(NotWhitelisted)
    }
}

/// 是否纳入 E2EE 同步（白名单放行）。
pub fn is_syncable(rel_path: &Path) -> bool {
    classify(rel_path).is_include()
}

fn is_whitelisted(p: &str) -> bool {
    if WHITELIST_FILES.contains(&p) || p == "library/memories/_tombstones.json" {
        return true;
    }
    p.strip_prefix("providers/")
        .is_some_and(|name| !name.contains('/') && name.ends_with(".toml"))
        || [
            "library/instructions/",
            "library/rules/", // 保持旧同步清单可读及兼容既有规则
            "library/memories/",
        ]
        .iter()
        .any(|prefix| {
            p.strip_prefix(prefix)
                .is_some_and(|name| name.ends_with(".md"))
        })
        || p.strip_prefix("library/skills/")
            .is_some_and(|name| name.contains('/'))
}

fn ends_with_path(path: &str, suffix: &str) -> bool {
    path == suffix || path.strip_suffix(suffix).is_some_and(|p| p.ends_with('/'))
}

fn relative_key(path: &Path) -> Option<Cow<'_, str>> {
    let rel = path.to_str()?;
    #[cfg(windows)]
    if rel.contains('\\') {
        let mut key = rel.replace('\\', "/");
        if key.starts_with("./") {
            key.drain(..2);
        }
        return Some(Cow::Owned(key));
    }
    Some(Cow::Borrowed(rel.strip_prefix("./").unwrap_or(rel)))
}

/// 同步文件过滤错误；判断理由不包含载荷原文（如凭据）。
#[derive(Debug)]
pub enum PayloadError {
    Excluded(ExcludeReason),
    InvalidContent(&'static str),
    Io(io::Error),
}

impl fmt::Display for PayloadError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Excluded(reason) => write!(f, "文件不允许同步: {reason:?}"),
            Self::InvalidContent(reason) => write!(f, "同步文件内容非法: {reason}"),
            Self::Io(e) => write!(f, "读取同步文件失败: {e}"),
        }
    }
}

impl std::error::Error for PayloadError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Io(e) => Some(e),
            _ => None,
        }
    }
}

const PRIVATE_PATH: PayloadError = PayloadError::Excluded(ExcludeReason::MachinePrivatePath);

fn check_syncable(rel_path: &Path) -> Result<Cow<'_, str>, PayloadError> {
    let key = relative_key(rel_path).ok_or(PRIVATE_PATH)?;
    if let SyncDecision::Exclude(reason) = classify_key(&key) {
        return Err(PayloadError::Excluded(reason));
    }
    Ok(key)
}

/// 本地导出入口：拒绝符号链接（含父目录）及非普通文件，再过滤内容。
/// `home` 由本机配置提供；调用方应在常规、未被并发替换目录的快照上导出。
pub fn read_syncable_file(home: &Path, rel_path: &Path) -> Result<Vec<u8>, PayloadError> {
    let key = check_syncable(rel_path)?;
    let mut path = home.to_path_buf();
    let mut parts = key.split('/').peekable();
    while let Some(part) = parts.next() {
        path.push(part);
        let meta = fs::symlink_metadata(&path).map_err(PayloadError::Io)?;
        if parts.peek().is_some() {
            if !meta.is_dir() {
                return Err(PRIVATE_PATH);
            }
        } else {
            if !meta.is_file() {
                return Err(PRIVATE_PATH);
            }
            #[cfg(unix)]
            {
                use std::os::unix::fs::MetadataExt;
                if meta.nlink() != 1 {
                    return Err(PRIVATE_PATH);
                }
            }
        }
    }
    let bytes = fs::read(path).map_err(PayloadError::Io)?;
    if key == gateway_credentials::RELATIVE_PATH {
        let bytes = Zeroizing::new(bytes);
        let plaintext = gateway_credentials::open(home, &bytes).map_err(PayloadError::Io)?;
        return filter_content(&key, &plaintext).map(Cow::into_owned);
    }
    match filter_content(&key, &bytes)? {
        Cow::Borrowed(_) => Ok(bytes),
        Cow::Owned(filtered) => Ok(filtered),
    }
}

/// 校验已在安全快照中的文件内容。JSON/TOML 返回剥离私有字段后重新编码的字节。
/// 导出时应对返回字节加密/计算哈希；导入时应先认证并核对原信封哈希。
pub fn prepare_payload<'a>(
    rel_path: &Path,
    bytes: &'a [u8],
) -> Result<Cow<'a, [u8]>, PayloadError> {
    filter_content(&check_syncable(rel_path)?, bytes)
}

fn filter_content<'a>(key: &str, bytes: &'a [u8]) -> Result<Cow<'a, [u8]>, PayloadError> {
    if key == gateway_credentials::RELATIVE_PATH {
        if bytes.len() > gateway_credentials::MAX_PLAINTEXT_BYTES {
            return Err(PayloadError::InvalidContent("网关凭据超过大小限制"));
        }
        // API Key 内容和凭据 ID 都是网关定义的值，允许与路径和其他配置字段同名。
        let credentials: gateway_credentials::Credentials = serde_json::from_slice(bytes)
            .map_err(|_| PayloadError::InvalidContent("网关凭据 JSON 格式无效"))?;
        return serde_json::to_vec(&credentials)
            .map(Cow::Owned)
            .map_err(|_| PayloadError::InvalidContent("无法编码网关凭据"));
    }
    let text =
        std::str::from_utf8(bytes).map_err(|_| PayloadError::InvalidContent("要求 UTF-8"))?;
    if text.contains('\0') {
        return Err(PayloadError::InvalidContent("不允许二进制载荷"));
    }
    let lower = key.to_ascii_lowercase();
    if lower.ends_with(".json") {
        let mut value: Value =
            serde_json::from_str(text).map_err(|_| PayloadError::InvalidContent("无效 JSON"))?;
        filter_json(&mut value, "", true)?;
        // 不回传原文：重复键的被覆盖值可能没有进入反序列化后的对象。
        return serde_json::to_vec(&value)
            .map(Cow::Owned)
            .map_err(|_| PayloadError::InvalidContent("无法编码 JSON"));
    } else if lower.ends_with(".toml") {
        let mut value: toml::Value =
            toml::from_str(text).map_err(|_| PayloadError::InvalidContent("无效 TOML"))?;
        filter_toml(&mut value, "")?;
        // 丢弃注释，避免文本中隐藏的本机路径随配置导出。
        return toml::to_string(&value)
            .map(|out| Cow::Owned(out.into_bytes()))
            .map_err(|_| PayloadError::InvalidContent("无法编码 TOML"));
    } else if has_local_path(text)
        || text.split(['\n', '{', '[', ',']).any(|part| {
            // Markdown 的 frontmatter 以及技能 YAML 中也不能带本机路径字段。
            part.split_once(':').is_some_and(|(key, _)| {
                is_private_field(
                    key.trim()
                        .trim_start_matches("- ")
                        .trim_matches(['\'', '"']),
                )
            })
        })
    {
        return Err(PRIVATE_PATH);
    }
    Ok(Cow::Borrowed(bytes))
}

pub(crate) fn is_private_field(key: &str) -> bool {
    let key = key.to_ascii_lowercase().replace(['-', '_'], "");
    matches!(
        key.as_str(),
        "rootpath"
            | "cwd"
            | "workdir"
            | "workingdirectory"
            | "worktreebase"
            | "worktreebasepath"
            | "binpath"
            | "binarypath"
            | "executablepath"
            | "commandpath"
            | "shellpath"
            | "binoverride"
            | "binaryoverride"
            | "executableoverride"
            | "commandoverride"
            | "shelloverride"
            | "binpathoverride"
            | "binarypathoverride"
            | "executablepathoverride"
            | "commandpathoverride"
            | "javahome"
            | "selectedjavahome"
            | "jdtlspath"
            | "openspecclipath"
    )
}

/// 递归剥离 JSON 对象中的本机目录和可执行路径覆写字段。
pub fn strip_machine_private_fields(value: &mut Value) {
    // 兼容旧入口：只修改结构化私有字段；完整校验由 prepare_payload 提供。
    let _ = filter_json(value, "", false);
}

fn filter_json(value: &mut Value, field: &str, check_paths: bool) -> Result<(), PayloadError> {
    match value {
        Value::Object(map) => {
            map.retain(|key, _| !is_private_field(key));
            for (key, v) in map {
                if check_paths && has_local_path(key) {
                    return Err(PRIVATE_PATH);
                }
                filter_json(v, key, check_paths)?;
            }
        }
        Value::Array(items) => {
            for v in items {
                filter_json(v, field, check_paths)?;
            }
        }
        Value::String(text) if check_paths => check_string(field, text)?,
        _ => {}
    }
    Ok(())
}

fn filter_toml(value: &mut toml::Value, field: &str) -> Result<(), PayloadError> {
    match value {
        toml::Value::Table(map) => {
            map.retain(|key, _| !is_private_field(key));
            for (key, v) in map {
                if has_local_path(key) {
                    return Err(PRIVATE_PATH);
                }
                filter_toml(v, key)?;
            }
        }
        toml::Value::Array(items) => {
            for v in items {
                filter_toml(v, field)?;
            }
        }
        toml::Value::String(text) => check_string(field, text)?,
        _ => {}
    }
    Ok(())
}

fn check_string(field: &str, text: &str) -> Result<(), PayloadError> {
    // Provider 的 /btw 是会话指令，不是可执行路径。
    if field == "side_chat_command"
        && text.strip_prefix('/').is_some_and(|name| {
            !name.is_empty()
                && name
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
        })
    {
        return Ok(());
    }
    let executable = text
        .trim_start()
        .trim_start_matches(['\'', '"'])
        .split_whitespace()
        .next()
        .unwrap_or("");
    if has_local_path(text)
        || (matches!(field, "bin" | "command" | "executable" | "shell")
            && executable.contains(['/', '\\', ':']))
    {
        return Err(PRIVATE_PATH);
    }
    Ok(())
}

// 识别配置、命令参数和文本中的常见明文路径；不解析或执行脚本。
fn has_local_path(text: &str) -> bool {
    text.split(|c: char| {
        c.is_whitespace()
            || matches!(
                c,
                '\'' | '"' | '`' | '=' | '(' | '[' | '<' | ',' | ';' | '|'
            )
    })
    .any(|token| {
        let token = token.trim_start_matches(['\u{feff}', '*']);
        let token = token
            .strip_prefix("-I")
            .or_else(|| token.strip_prefix("-L"))
            .unwrap_or(token);
        let drive = matches!(
            token.as_bytes(),
            [b'A'..=b'Z' | b'a'..=b'z', b':', b'/' | b'\\', ..]
        );
        let rooted = token.strip_prefix('/').is_some_and(|rest| {
            // `//` 可是行注释起始符；`//server/share` 则是 UNC。
            rest.trim_start_matches('/')
                .starts_with(|c: char| !matches!(c, '>' | ']' | ')' | '}'))
        });
        let windows_rooted = token.strip_prefix('\\').is_some_and(|p| p.contains('\\'));
        drive
            || rooted
            || windows_rooted
            || token.to_ascii_lowercase().starts_with("file:")
            || token
                .strip_prefix('~')
                .is_some_and(|tail| tail.contains(['/', '\\']))
            || [
                "$HOME",
                "${HOME}",
                "$PWD",
                "${PWD}",
                "%USERPROFILE%",
                "%APPDATA%",
                "%LOCALAPPDATA%",
                "%HOMEDRIVE%",
                "%HOMEPATH%",
            ]
            .iter()
            .any(|var| {
                token
                    .get(..var.len())
                    .is_some_and(|prefix| prefix.eq_ignore_ascii_case(var))
                    && (token.len() == var.len()
                        || token[var.len()..].starts_with(['/', '\\', '%']))
            })
    })
}
