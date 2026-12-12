//! 登录 Shell 环境及外部命令解析，供插件与资源库共用。

use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
#[cfg(unix)]
use std::process::{Command, Stdio};
use std::sync::{OnceLock, RwLock};
#[cfg(unix)]
use std::time::UNIX_EPOCH;

use serde::{Deserialize, Serialize};

const ENV_PROBE_VERSION: u32 = 2;

/// 本机 CLI / 外部工具与登录 Shell 环境探测缓存（落盘到 ~/.arbiter/cache/env_probe.json）
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct EnvProbeCache {
    #[serde(default)]
    pub probe_version: u32,
    #[serde(default)]
    pub rc_fingerprint: String,
    #[serde(default)]
    pub search_paths: Vec<PathBuf>,
    #[serde(default)]
    pub shell_env: HashMap<String, String>,
    #[serde(default)]
    pub resolved_bins: HashMap<String, Option<PathBuf>>,
}

fn compute_shell_rc_fingerprint() -> String {
    #[cfg(unix)]
    {
        let Some(home) = std::env::var_os("HOME").map(PathBuf::from) else {
            return String::new();
        };
        let mut parts = Vec::new();
        for name in [
            ".zshrc",
            ".zprofile",
            ".zshenv",
            ".bashrc",
            ".bash_profile",
            ".profile",
        ] {
            if let Ok(meta) = fs::metadata(home.join(name)) {
                let mtime = meta
                    .modified()
                    .ok()
                    .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                    .map(|d| d.as_secs())
                    .unwrap_or(0);
                parts.push(format!("{name}:{}:{mtime}", meta.len()));
            }
        }
        parts.join(";")
    }
    #[cfg(not(unix))]
    {
        String::new()
    }
}

static ENV_CACHE: OnceLock<RwLock<Option<EnvProbeCache>>> = OnceLock::new();

fn env_cache_store() -> &'static RwLock<Option<EnvProbeCache>> {
    ENV_CACHE.get_or_init(|| RwLock::new(None))
}

fn ensure_env_cache_initialized() {
    if let Ok(g) = env_cache_store().read()
        && g.is_some()
    {
        return;
    }
    if let Ok(mut g) = env_cache_store().write()
        && g.is_none()
    {
        let (search_paths, shell_env) = probe_shell_env_fresh();
        *g = Some(EnvProbeCache {
            probe_version: ENV_PROBE_VERSION,
            rc_fingerprint: compute_shell_rc_fingerprint(),
            search_paths,
            shell_env,
            resolved_bins: HashMap::new(),
        });
    }
}

fn normalize_bin_key(bin: &str) -> String {
    let expanded = expand_tilde(bin.trim());
    #[cfg(target_os = "windows")]
    if matches!(expanded.as_str(), "zsh" | "bash" | "sh") {
        return if find_in_search_paths_slice("pwsh.exe", &collect_search_paths()).is_some() {
            "pwsh.exe".to_string()
        } else {
            "powershell.exe".to_string()
        };
    }
    expanded
}

fn save_env_probe_file(cache_path: &Path, cache: &EnvProbeCache) {
    if let Some(parent) = cache_path.parent() {
        let _ = fs::create_dir_all(parent);
    }
    if let Ok(raw) = serde_json::to_string_pretty(cache) {
        let tmp = cache_path.with_extension("json.tmp");
        if fs::write(&tmp, raw).is_ok() {
            let _ = fs::rename(&tmp, cache_path);
        }
    }
}

/// 启动时加载本地缓存文件（存在且有效时直接读取，不启动 login shell 探测）
pub fn init_or_load_env_probe(arbiter_home: &Path, bins: &[String]) {
    let cache_path = arbiter_home.join("cache").join("env_probe.json");
    if let Ok(raw) = fs::read_to_string(&cache_path)
        && let Ok(mut loaded) = serde_json::from_str::<EnvProbeCache>(&raw)
        && !loaded.search_paths.is_empty()
        && loaded.probe_version == ENV_PROBE_VERSION
        && loaded.rc_fingerprint == compute_shell_rc_fingerprint()
    {
        let mut updated = false;
        for extra in collect_extra_toolchain_dirs() {
            if !loaded.search_paths.contains(&extra) {
                loaded.search_paths.push(extra);
                updated = true;
            }
        }
        for (key, val) in loaded.resolved_bins.iter_mut() {
            if let Some(p) = val {
                let in_search_paths = key.contains('/')
                    || key.contains('\\')
                    || p.parent()
                        .is_some_and(|dir| loaded.search_paths.iter().any(|sd| sd == dir));
                if !in_search_paths || !is_executable_file(p) {
                    *val = None;
                    updated = true;
                }
            }
        }
        for bin in bins
            .iter()
            .map(String::as_str)
            .chain(["cursor", "code", "zed", "openspec"])
        {
            let key = normalize_bin_key(bin);
            if !key.is_empty() {
                let res = resolve_executable_in_paths(&key, &loaded.search_paths);
                if loaded.resolved_bins.get(&key) != Some(&res) {
                    loaded.resolved_bins.insert(key, res);
                    updated = true;
                }
            }
        }
        if updated {
            save_env_probe_file(&cache_path, &loaded);
        }
        if let Ok(mut g) = env_cache_store().write() {
            *g = Some(loaded);
        }
        return;
    }

    refresh_env_probe_disk(arbiter_home, bins);
}

/// 重新执行本机环境探测并更新缓存文件 ~/.arbiter/cache/env_probe.json
pub fn refresh_env_probe_disk(arbiter_home: &Path, bins: &[String]) {
    let (search_paths, shell_env) = probe_shell_env_fresh();
    let mut resolved_bins = HashMap::new();
    for bin in bins
        .iter()
        .map(String::as_str)
        .chain(["cursor", "code", "zed", "openspec"])
    {
        let key = normalize_bin_key(bin);
        if !key.is_empty() && !resolved_bins.contains_key(&key) {
            let res = resolve_executable_in_paths(&key, &search_paths);
            resolved_bins.insert(key, res);
        }
    }
    let cache = EnvProbeCache {
        probe_version: ENV_PROBE_VERSION,
        rc_fingerprint: compute_shell_rc_fingerprint(),
        search_paths,
        shell_env,
        resolved_bins,
    };
    save_env_probe_file(&arbiter_home.join("cache").join("env_probe.json"), &cache);
    if let Ok(mut g) = env_cache_store().write() {
        *g = Some(cache);
    }
}

pub fn has_non_empty_env(key: &str, extra_env: &HashMap<String, String>) -> bool {
    if extra_env.get(key).is_some_and(|v| !v.trim().is_empty()) {
        return true;
    }
    if std::env::var_os(key).is_some_and(|v| !v.is_empty()) {
        return true;
    }
    ensure_env_cache_initialized();
    env_cache_store()
        .read()
        .ok()
        .and_then(|g| {
            g.as_ref()
                .and_then(|c| c.shell_env.get(key))
                .map(|v| !v.trim().is_empty())
        })
        .unwrap_or(false)
}

/// 返回内存缓存的完整搜索路径（来自 env_probe.json 或首次环境快照）
pub fn collect_search_paths() -> Vec<PathBuf> {
    ensure_env_cache_initialized();
    env_cache_store()
        .read()
        .ok()
        .and_then(|g| g.as_ref().map(|c| c.search_paths.clone()))
        .unwrap_or_default()
}

/// 返回内存缓存的交互式/登录 Shell 环境变量快照（供子终端基础环境继承）
pub fn collect_shell_env() -> HashMap<String, String> {
    ensure_env_cache_initialized();
    env_cache_store()
        .read()
        .ok()
        .and_then(|g| g.as_ref().map(|c| c.shell_env.clone()))
        .unwrap_or_default()
}

/// 按内存环境探测缓存解析可执行命令或文件路径（O(1) 命中，无重复磁盘 stat）
pub fn resolve_executable_in_env(bin: &str) -> Option<PathBuf> {
    let effective = normalize_bin_key(bin);
    if effective.is_empty() {
        return None;
    }
    if effective.contains('/') || effective.contains('\\') {
        let p = PathBuf::from(&effective);
        return is_executable_file(&p).then_some(p);
    }

    ensure_env_cache_initialized();
    if let Ok(g) = env_cache_store().read()
        && let Some(cache) = g.as_ref()
        && let Some(hit) = cache.resolved_bins.get(&effective)
    {
        return hit.clone();
    }

    let search_paths = collect_search_paths();
    let resolved = resolve_executable_in_paths(&effective, &search_paths);
    if let Ok(mut g) = env_cache_store().write()
        && let Some(cache) = g.as_mut()
    {
        cache.resolved_bins.insert(effective, resolved.clone());
    }
    resolved
}

/// 按给定登录 Shell 路径探测文件，实时反映外部安装与卸载。
pub fn resolve_executable_in_paths(effective: &str, search_paths: &[PathBuf]) -> Option<PathBuf> {
    if effective.is_empty() {
        return None;
    }
    if effective.contains('/') || effective.contains('\\') {
        let p = PathBuf::from(effective);
        #[cfg(target_os = "windows")]
        if p.extension().is_none() {
            let exts = parse_windows_pathext(std::env::var("PATHEXT").ok().as_deref());
            for ext in &exts {
                let candidate = PathBuf::from(format!("{effective}{ext}"));
                if is_executable_file(&candidate) {
                    return Some(candidate);
                }
            }
        }
        return is_executable_file(&p).then_some(p);
    }
    find_in_search_paths_slice(effective, search_paths)
}

#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
fn parse_windows_pathext(raw: Option<&str>) -> Vec<String> {
    let parsed: Vec<String> = raw
        .unwrap_or(".EXE;.COM;.CMD;.BAT")
        .split(';')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| {
            if s.starts_with('.') {
                s.to_string()
            } else {
                format!(".{s}")
            }
        })
        .collect();
    if parsed.is_empty() {
        vec![
            ".EXE".to_string(),
            ".COM".to_string(),
            ".CMD".to_string(),
            ".BAT".to_string(),
        ]
    } else {
        parsed
    }
}

fn find_in_search_paths_slice(bin_name: &str, dirs: &[PathBuf]) -> Option<PathBuf> {
    #[cfg(target_os = "windows")]
    let exts: Vec<String> = if Path::new(bin_name).extension().is_some() {
        vec![String::new()]
    } else {
        parse_windows_pathext(std::env::var("PATHEXT").ok().as_deref())
    };

    for dir in dirs {
        #[cfg(target_os = "windows")]
        {
            for ext in &exts {
                let candidate = dir.join(format!("{bin_name}{ext}"));
                if is_executable_file(&candidate) {
                    return Some(candidate);
                }
            }
        }
        #[cfg(not(target_os = "windows"))]
        {
            let candidate = dir.join(bin_name);
            if is_executable_file(&candidate) {
                return Some(candidate);
            }
        }
    }
    None
}

pub fn is_executable_file(path: &Path) -> bool {
    let Ok(meta) = fs::metadata(path) else {
        return false;
    };
    if !meta.is_file() {
        return false;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        meta.permissions().mode() & 0o111 != 0
    }
    #[cfg(not(unix))]
    {
        true
    }
}

fn expand_tilde(raw: &str) -> String {
    if raw == "~" {
        if let Some(home) = std::env::var_os("HOME").or_else(|| std::env::var_os("USERPROFILE")) {
            return PathBuf::from(home).to_string_lossy().to_string();
        }
    } else if let Some(rest) = raw.strip_prefix("~/").or_else(|| raw.strip_prefix("~\\"))
        && let Some(home) = std::env::var_os("HOME").or_else(|| std::env::var_os("USERPROFILE"))
    {
        return PathBuf::from(home).join(rest).to_string_lossy().to_string();
    }
    raw.to_string()
}

fn collect_extra_toolchain_dirs() -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    #[cfg(unix)]
    {
        for common in ["/opt/homebrew/bin", "/usr/local/bin"] {
            let p = PathBuf::from(common);
            if p.is_dir() {
                dirs.push(p);
            }
        }
        if let Some(home) = std::env::var_os("HOME") {
            let home = PathBuf::from(home);
            for rel in [
                ".local/bin",
                ".grok/bin",
                ".opencode/bin",
                ".mimocode/bin",
                ".kimi-code/bin",
                ".cargo/bin",
                "bin",
            ] {
                let p = home.join(rel);
                if p.is_dir() {
                    dirs.push(p);
                }
            }
        }
        // 兼容自定义 Node 安装目录（如 /Library/soft/node/24/bin）
        let soft_node = Path::new("/Library/soft/node");
        if let Ok(entries) = fs::read_dir(soft_node) {
            let mut node_bins: Vec<PathBuf> = entries
                .flatten()
                .map(|e| e.path().join("bin"))
                .filter(|b| b.is_dir())
                .collect();
            node_bins.sort();
            node_bins.reverse();
            dirs.extend(node_bins);
        }
    }
    #[cfg(windows)]
    {
        for (var, rel) in [
            ("APPDATA", "npm"),
            ("USERPROFILE", ".cargo\\bin"),
            ("LOCALAPPDATA", "Microsoft\\WinGet\\Links"),
        ] {
            if let Some(base) = std::env::var_os(var) {
                let p = PathBuf::from(base).join(rel);
                if p.is_dir() {
                    dirs.push(p);
                }
            }
        }
    }
    dirs
}

fn probe_shell_env_fresh() -> (Vec<PathBuf>, HashMap<String, String>) {
    let mut raw_paths = Vec::new();
    let mut env_map = HashMap::new();
    if let Some(cur) = std::env::var_os("PATH") {
        raw_paths.extend(std::env::split_paths(&cur));
    }
    #[cfg(unix)]
    {
        let shell = std::env::var("SHELL").unwrap_or_else(|_| "/bin/zsh".to_string());
        for flag in ["-lic", "-lc"] {
            if let Ok(out) = Command::new(&shell)
                .stdin(Stdio::null())
                .args([
                    flag,
                    "printf '__ARBITER_ENV_START__\n'; env; printf '\n__ARBITER_ENV_END__\n'",
                ])
                .output()
                && out.status.success()
            {
                let stdout = String::from_utf8_lossy(&out.stdout);
                if let Some(rest) = stdout.split("__ARBITER_ENV_START__").nth(1)
                    && let Some(block) = rest.split("__ARBITER_ENV_END__").next()
                {
                    for line in block.lines() {
                        if let Some((k, v)) = line.split_once('=')
                            && !k.is_empty()
                            && k.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
                        {
                            env_map.insert(k.to_string(), v.to_string());
                        }
                    }
                }
            }
            if !env_map.is_empty() {
                break;
            }
        }
        if let Some(raw_path) = env_map.get("PATH") {
            raw_paths.extend(std::env::split_paths(raw_path));
        }
    }
    raw_paths.extend(collect_extra_toolchain_dirs());
    let mut paths = Vec::new();
    let mut seen = HashSet::new();
    for p in raw_paths {
        if !p.as_os_str().is_empty() && seen.insert(p.clone()) {
            paths.push(p);
        }
    }
    (paths, env_map)
}
