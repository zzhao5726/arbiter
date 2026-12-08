use crate::lsp_bridge::{
    DetectedJdk, JavaLspConfig, JavaLspEnvStatus, java_ee_name_for_major, load_java_lsp_config,
    probe_java_lsp_env, save_java_lsp_config, validate_jdk_home,
};
use crate::lsp_installer::{
    LspInstallSource, default_install_hint, detect_install_source_for_path, is_path_under,
    is_rustup_proxy, lsp_managed_bin_dirs, lsp_managed_dir_for_lang, lsp_managed_root,
    lsp_node_managed_dir,
};
use anyhow::{Result, anyhow};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::cmp::Ordering as CmpOrdering;
use std::collections::HashSet;
use std::ffi::{OsStr, OsString};
use std::fs;
use std::path::{Component, Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{OnceLock, RwLock};
use std::time::{Duration, Instant, SystemTime};

const MIN_ACTIVE_SERVERS: usize = 1;
const MAX_ACTIVE_SERVERS: usize = 8;
const DEFAULT_INIT_TIMEOUT_MS: u64 = 6_000;
const JDTLS_INIT_TIMEOUT_MS: u64 = 20_000;

/// 支持外部 LSP 接入的编程语言标识。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LspLangId {
    Java,
    Go,
    Cpp,
    Php,
    #[serde(rename = "typescript", alias = "type_script")]
    TypeScript,
    Vue,
    Python,
    Rust,
}

const ALL_LSP_LANGS: [LspLangId; 8] = [
    LspLangId::Java,
    LspLangId::Go,
    LspLangId::Cpp,
    LspLangId::Php,
    LspLangId::TypeScript,
    LspLangId::Vue,
    LspLangId::Python,
    LspLangId::Rust,
];

impl LspLangId {
    /// 返回全部受支持语言的有序切片。
    pub fn all() -> &'static [LspLangId] {
        &ALL_LSP_LANGS
    }

    /// 返回配置与序列化使用的稳定语言标识。
    pub fn id_str(self) -> &'static str {
        match self {
            Self::Java => "java",
            Self::Go => "go",
            Self::Cpp => "cpp",
            Self::Php => "php",
            Self::TypeScript => "typescript",
            Self::Vue => "vue",
            Self::Python => "python",
            Self::Rust => "rust",
        }
    }

    /// 返回界面展示用的语言名称。
    pub fn display_name(self) -> &'static str {
        match self {
            Self::Java => "Java",
            Self::Go => "Go",
            Self::Cpp => "C/C++",
            Self::Php => "PHP",
            Self::TypeScript => "TypeScript / JS",
            Self::Vue => "Vue",
            Self::Python => "Python",
            Self::Rust => "Rust",
        }
    }

    /// 根据文件路径后缀推断对应的 `LspLangId`。
    pub fn from_path(path: &Path) -> Option<Self> {
        let ext = path
            .extension()
            .and_then(|e| e.to_str())
            .map(|s| s.to_ascii_lowercase())?;
        match ext.as_str() {
            "java" => Some(Self::Java),
            "go" => Some(Self::Go),
            "c" | "cc" | "cpp" | "cxx" | "h" | "hh" | "hpp" | "hxx" => Some(Self::Cpp),
            "php" | "phtml" => Some(Self::Php),
            "ts" | "tsx" | "js" | "jsx" | "mts" | "cts" | "mjs" | "cjs" => Some(Self::TypeScript),
            "vue" => Some(Self::Vue),
            "py" | "pyi" => Some(Self::Python),
            "rs" => Some(Self::Rust),
            _ => None,
        }
    }

    /// 返回 LSP `textDocument/didOpen` 协议所需的 `languageId`。
    pub fn language_id_for_file(path: &Path) -> &'static str {
        let ext = path
            .extension()
            .and_then(|e| e.to_str())
            .map(|s| s.to_ascii_lowercase())
            .unwrap_or_default();
        match ext.as_str() {
            "java" => "java",
            "go" => "go",
            "c" | "h" => "c",
            "cc" | "cpp" | "cxx" | "hh" | "hpp" | "hxx" => "cpp",
            "php" | "phtml" => "php",
            "ts" | "mts" | "cts" => "typescript",
            "tsx" => "typescriptreact",
            "js" | "mjs" | "cjs" => "javascript",
            "jsx" => "javascriptreact",
            "vue" => "vue",
            "py" | "pyi" => "python",
            "rs" => "rust",
            _ => "plaintext",
        }
    }
}

/// 根据文件路径推断 LSP `languageId`。
pub fn detect_lsp_language_id(path: &Path) -> &'static str {
    LspLangId::language_id_for_file(path)
}

/// Java 可插拔 LSP 后端类型。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum JavaBackendKind {
    #[default]
    Jdtls,
    JavaAnalyzer,
    IntellijServer,
    Custom,
}

const ALL_JAVA_BACKENDS: [JavaBackendKind; 4] = [
    JavaBackendKind::Jdtls,
    JavaBackendKind::JavaAnalyzer,
    JavaBackendKind::IntellijServer,
    JavaBackendKind::Custom,
];

impl JavaBackendKind {
    /// 返回全部可选 Java 后端预设。
    pub fn all() -> &'static [JavaBackendKind] {
        &ALL_JAVA_BACKENDS
    }

    /// 返回界面展示名称。
    pub fn label(self) -> &'static str {
        match self {
            Self::Jdtls => "Eclipse jdtls",
            Self::JavaAnalyzer => "java-analyzer / lathe",
            Self::IntellijServer => "IntelliJ Server",
            Self::Custom => "自定义 (Custom)",
        }
    }

    /// 返回配置文件中的后端标识符。
    pub fn id_str(self) -> &'static str {
        match self {
            Self::Jdtls => "jdtls",
            Self::JavaAnalyzer => "java_analyzer",
            Self::IntellijServer => "intellij_server",
            Self::Custom => "custom",
        }
    }
}

fn default_true() -> bool {
    true
}

fn default_max_active_servers() -> usize {
    2
}

fn default_idle_timeout_secs() -> u64 {
    600
}

fn default_light_index_idle_timeout_secs() -> u64 {
    300
}

fn default_java_root_markers() -> Vec<String> {
    vec![
        "pom.xml".to_string(),
        "settings.gradle".to_string(),
        "settings.gradle.kts".to_string(),
        "build.gradle".to_string(),
        "build.gradle.kts".to_string(),
        ".git".to_string(),
    ]
}

fn default_markers_for_lang(lang: LspLangId) -> Vec<String> {
    let raw: &[&str] = match lang {
        LspLangId::Java => &[
            "pom.xml",
            "settings.gradle",
            "settings.gradle.kts",
            "build.gradle",
            "build.gradle.kts",
            ".git",
        ],
        LspLangId::Go => &["go.work", "go.mod", ".git"],
        LspLangId::Cpp => &["compile_commands.json", "CMakeLists.txt", "meson.build", ".git"],
        LspLangId::Php => &["composer.json", ".git"],
        LspLangId::TypeScript => &["tsconfig.json", "jsconfig.json", "package.json", ".git"],
        LspLangId::Vue => &[
            "vite.config.ts",
            "nuxt.config.ts",
            "tsconfig.json",
            "package.json",
            ".git",
        ],
        LspLangId::Python => &[
            "pyproject.toml",
            "pyrightconfig.json",
            "setup.py",
            "requirements.txt",
            ".git",
        ],
        LspLangId::Rust => &["Cargo.toml", ".git"],
    };
    raw.iter().map(|s| (*s).to_string()).collect()
}

fn static_default_markers_for_lang(lang: LspLangId) -> &'static [String] {
    static JAVA_M: OnceLock<Vec<String>> = OnceLock::new();
    static GO_M: OnceLock<Vec<String>> = OnceLock::new();
    static CPP_M: OnceLock<Vec<String>> = OnceLock::new();
    static PHP_M: OnceLock<Vec<String>> = OnceLock::new();
    static TS_M: OnceLock<Vec<String>> = OnceLock::new();
    static VUE_M: OnceLock<Vec<String>> = OnceLock::new();
    static PY_M: OnceLock<Vec<String>> = OnceLock::new();
    static RUST_M: OnceLock<Vec<String>> = OnceLock::new();

    let cell = match lang {
        LspLangId::Java => &JAVA_M,
        LspLangId::Go => &GO_M,
        LspLangId::Cpp => &CPP_M,
        LspLangId::Php => &PHP_M,
        LspLangId::TypeScript => &TS_M,
        LspLangId::Vue => &VUE_M,
        LspLangId::Python => &PY_M,
        LspLangId::Rust => &RUST_M,
    };
    cell.get_or_init(|| default_markers_for_lang(lang))
}

/// 全局多语言 LSP 调度与内存控制配置。
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct GlobalLspConfig {
    #[serde(default = "default_max_active_servers")]
    pub max_active_servers: usize,
    #[serde(default = "default_idle_timeout_secs")]
    pub idle_timeout_secs: u64,
    #[serde(default = "default_light_index_idle_timeout_secs")]
    pub light_index_idle_timeout_secs: u64,
    #[serde(default = "default_true")]
    pub unload_light_index_when_lsp_ready: bool,
}

impl Default for GlobalLspConfig {
    fn default() -> Self {
        Self {
            max_active_servers: default_max_active_servers(),
            idle_timeout_secs: default_idle_timeout_secs(),
            light_index_idle_timeout_secs: default_light_index_idle_timeout_secs(),
            unload_light_index_when_lsp_ready: true,
        }
    }
}

/// Java 项目目标运行时 JDK 条目（对应 `[[java.runtimes]]`）。
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct JavaRuntimeConfig {
    pub name: String,
    pub path: PathBuf,
    #[serde(default)]
    pub default: bool,
}

/// 合并手动配置与自动探测后的有效 Java 项目运行时条目。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedJavaRuntime {
    pub name: String,
    pub path: PathBuf,
    pub default: bool,
    pub major: u32,
    pub version_str: String,
    pub is_manual: bool,
    pub manual_index: Option<usize>,
}

/// Java 专项 LSP 配置（支持 jdtls 调优及多后端切换）。
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct JavaLspServerConfig {
    #[serde(default = "default_true")]
    pub enabled: bool,
    #[serde(default)]
    pub backend: JavaBackendKind,
    #[serde(default)]
    pub java_home: Option<PathBuf>,
    #[serde(default)]
    pub jdtls_bin: Option<PathBuf>,
    #[serde(default = "default_true")]
    pub lombok_enabled: bool,
    #[serde(default)]
    pub lombok_jar_path: Option<PathBuf>,
    #[serde(default = "default_true")]
    pub shared_index_enabled: bool,
    #[serde(default)]
    pub autobuild_enabled: bool,
    #[serde(default = "default_true")]
    pub maven_download_sources: bool,
    #[serde(default = "default_true")]
    pub auto_detect_runtimes: bool,
    #[serde(default)]
    pub runtimes: Vec<JavaRuntimeConfig>,
    #[serde(default)]
    pub custom_command: Option<String>,
    #[serde(default)]
    pub custom_args: Vec<String>,
    #[serde(default = "default_java_root_markers")]
    pub root_markers: Vec<String>,
}

impl Default for JavaLspServerConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            backend: JavaBackendKind::Jdtls,
            java_home: None,
            jdtls_bin: None,
            lombok_enabled: true,
            lombok_jar_path: None,
            shared_index_enabled: true,
            autobuild_enabled: false,
            maven_download_sources: true,
            auto_detect_runtimes: true,
            runtimes: Vec::new(),
            custom_command: None,
            custom_args: Vec::new(),
            root_markers: default_java_root_markers(),
        }
    }
}

/// 通用单语言 LSP 配置（Go / C++ / PHP / TypeScript / Vue / Python / Rust）。
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct LangLspServerConfig {
    #[serde(default = "default_true")]
    pub enabled: bool,
    #[serde(default)]
    pub command: Option<String>,
    #[serde(default)]
    pub args: Vec<String>,
    #[serde(default)]
    pub root_markers: Vec<String>,
}

impl Default for LangLspServerConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            command: None,
            args: Vec::new(),
            root_markers: Vec::new(),
        }
    }
}

fn default_lang_config(lang: LspLangId) -> LangLspServerConfig {
    LangLspServerConfig {
        enabled: true,
        command: None,
        args: Vec::new(),
        root_markers: default_markers_for_lang(lang),
    }
}

fn default_go_config() -> LangLspServerConfig {
    default_lang_config(LspLangId::Go)
}

fn default_cpp_config() -> LangLspServerConfig {
    default_lang_config(LspLangId::Cpp)
}

fn default_php_config() -> LangLspServerConfig {
    default_lang_config(LspLangId::Php)
}

fn default_typescript_config() -> LangLspServerConfig {
    default_lang_config(LspLangId::TypeScript)
}

fn default_vue_config() -> LangLspServerConfig {
    default_lang_config(LspLangId::Vue)
}

fn default_python_config() -> LangLspServerConfig {
    default_lang_config(LspLangId::Python)
}

fn default_rust_config() -> LangLspServerConfig {
    default_lang_config(LspLangId::Rust)
}

/// 完整多语言 LSP 配置文件结构（对应 `~/.arbiter/lsp_servers.toml`）。
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct MultiLspConfig {
    #[serde(default)]
    pub global: GlobalLspConfig,
    #[serde(default)]
    pub java: JavaLspServerConfig,
    #[serde(default = "default_go_config")]
    pub go: LangLspServerConfig,
    #[serde(default = "default_cpp_config")]
    pub cpp: LangLspServerConfig,
    #[serde(default = "default_php_config")]
    pub php: LangLspServerConfig,
    #[serde(default = "default_typescript_config")]
    pub typescript: LangLspServerConfig,
    #[serde(default = "default_vue_config")]
    pub vue: LangLspServerConfig,
    #[serde(default = "default_python_config")]
    pub python: LangLspServerConfig,
    #[serde(default = "default_rust_config")]
    pub rust: LangLspServerConfig,
}

impl Default for MultiLspConfig {
    fn default() -> Self {
        Self {
            global: GlobalLspConfig::default(),
            java: JavaLspServerConfig::default(),
            go: default_go_config(),
            cpp: default_cpp_config(),
            php: default_php_config(),
            typescript: default_typescript_config(),
            vue: default_vue_config(),
            python: default_python_config(),
            rust: default_rust_config(),
        }
    }
}

impl MultiLspConfig {
    /// 获取非 Java 语言的单项配置切片。
    pub fn lang_config(&self, lang: LspLangId) -> Option<&LangLspServerConfig> {
        match lang {
            LspLangId::Java => None,
            LspLangId::Go => Some(&self.go),
            LspLangId::Cpp => Some(&self.cpp),
            LspLangId::Php => Some(&self.php),
            LspLangId::TypeScript => Some(&self.typescript),
            LspLangId::Vue => Some(&self.vue),
            LspLangId::Python => Some(&self.python),
            LspLangId::Rust => Some(&self.rust),
        }
    }

    /// 获取非 Java 语言的可变单项配置。
    pub fn lang_config_mut(&mut self, lang: LspLangId) -> Option<&mut LangLspServerConfig> {
        match lang {
            LspLangId::Java => None,
            LspLangId::Go => Some(&mut self.go),
            LspLangId::Cpp => Some(&mut self.cpp),
            LspLangId::Php => Some(&mut self.php),
            LspLangId::TypeScript => Some(&mut self.typescript),
            LspLangId::Vue => Some(&mut self.vue),
            LspLangId::Python => Some(&mut self.python),
            LspLangId::Rust => Some(&mut self.rust),
        }
    }

    /// 判断指定语言在当前配置中是否启用。
    pub fn is_lang_enabled(&self, lang: LspLangId) -> bool {
        match lang {
            LspLangId::Java => self.java.enabled,
            _ => self.lang_config(lang).is_some_and(|c| c.enabled),
        }
    }

    /// 返回指定语言的根探测标记列表；若配置为空则回退内置默认标记。
    pub fn root_markers_for(&self, lang: LspLangId) -> &[String] {
        match lang {
            LspLangId::Java => {
                if self.java.root_markers.is_empty() {
                    static_default_markers_for_lang(LspLangId::Java)
                } else {
                    &self.java.root_markers
                }
            }
            _ => match self.lang_config(lang) {
                Some(cfg) if !cfg.root_markers.is_empty() => &cfg.root_markers,
                _ => static_default_markers_for_lang(lang),
            },
        }
    }

    fn normalize(&mut self) {
        self.global.max_active_servers = self
            .global
            .max_active_servers
            .clamp(MIN_ACTIVE_SERVERS, MAX_ACTIVE_SERVERS);
    }
}

/// 单个 LSP 进程的解析后启动规格。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LspServerSpec {
    pub lang_id: LspLangId,
    pub server_label: String,
    pub command: PathBuf,
    pub args: Vec<String>,
    pub env: Vec<(String, String)>,
    pub initialization_options: Value,
    pub workspace_configuration: Value,
    pub init_timeout_ms: u64,
    pub is_java_jdtls: bool,
}

/// 设置页展示用的单语言工具链探测状态。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LanguageProbeStatus {
    pub lang_id: LspLangId,
    pub display_name: String,
    pub enabled: bool,
    pub installed: bool,
    pub resolved_command: Option<PathBuf>,
    pub effective_args: Vec<String>,
    pub backend_label: String,
    pub detail: String,
    pub lombok_jar: Option<PathBuf>,
    pub install_source: LspInstallSource,
    pub can_uninstall: bool,
    pub version: Option<String>,
    pub managed_dir: PathBuf,
    pub install_hint: String,
    pub prereq_summary: Option<String>,
}

/// 声明式多语言 LSP 注册表。
pub struct LspRegistry;

#[derive(Clone, Copy)]
struct LangPresetCandidate {
    command: &'static str,
    args: &'static [&'static str],
}

fn preset_candidates_for_lang(lang: LspLangId) -> &'static [LangPresetCandidate] {
    match lang {
        LspLangId::Java => &[],
        LspLangId::Go => &[LangPresetCandidate {
            command: "gopls",
            args: &[],
        }],
        LspLangId::Cpp => &[LangPresetCandidate {
            command: "clangd",
            args: &["--background-index"],
        }],
        LspLangId::Php => &[
            LangPresetCandidate {
                command: "intelephense",
                args: &["--stdio"],
            },
            LangPresetCandidate {
                command: "phpactor",
                args: &["language-server"],
            },
        ],
        LspLangId::TypeScript => &[
            LangPresetCandidate {
                command: "vtsls",
                args: &["--stdio"],
            },
            LangPresetCandidate {
                command: "typescript-language-server",
                args: &["--stdio"],
            },
        ],
        LspLangId::Vue => &[LangPresetCandidate {
            command: "vue-language-server",
            args: &["--stdio"],
        }],
        LspLangId::Python => &[
            LangPresetCandidate {
                command: "basedpyright-langserver",
                args: &["--stdio"],
            },
            LangPresetCandidate {
                command: "pyright-langserver",
                args: &["--stdio"],
            },
        ],
        LspLangId::Rust => &[LangPresetCandidate {
            command: "rust-analyzer",
            args: &[],
        }],
    }
}

pub(crate) fn user_home_dir() -> PathBuf {
    std::env::var_os("HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("/tmp"))
}

static EXTRA_SEARCH_PATHS: OnceLock<RwLock<Vec<PathBuf>>> = OnceLock::new();

fn extra_search_paths_lock() -> &'static RwLock<Vec<PathBuf>> {
    EXTRA_SEARCH_PATHS.get_or_init(|| RwLock::new(Vec::new()))
}

/// 注入登录 Shell 搜索路径（通常由应用启动或环境重探时从 `collect_search_paths()` 写入）。
pub fn set_extra_search_paths(paths: Vec<PathBuf>) {
    let mut cleaned = Vec::with_capacity(paths.len());
    for p in paths {
        if !p.as_os_str().is_empty() && !cleaned.contains(&p) {
            cleaned.push(p);
        }
    }
    if let Ok(mut guard) = extra_search_paths_lock().write() {
        *guard = cleaned;
    }
}

#[derive(Deserialize)]
struct EnvProbeSearchPathsFallback {
    #[serde(default)]
    search_paths: Vec<PathBuf>,
}

fn load_env_probe_search_paths(env_probe_path: &Path) -> Vec<PathBuf> {
    let Ok(content) = fs::read_to_string(env_probe_path) else {
        return Vec::new();
    };
    serde_json::from_str::<EnvProbeSearchPathsFallback>(&content)
        .map(|parsed| parsed.search_paths)
        .unwrap_or_default()
}

fn push_unique_dir(dirs: &mut Vec<PathBuf>, p: PathBuf) {
    if !p.as_os_str().is_empty() && !dirs.contains(&p) {
        dirs.push(p);
    }
}

fn push_glob_bin_dirs(base: &Path, sub_rel: &str, dirs: &mut Vec<PathBuf>) {
    let Ok(entries) = fs::read_dir(base) else {
        return;
    };
    let mut found: Vec<(String, PathBuf)> = Vec::new();
    for ent in entries.flatten() {
        let p = ent.path();
        if !p.is_dir() {
            continue;
        }
        let bin_dir = p.join(sub_rel);
        if bin_dir.is_dir() {
            found.push((ent.file_name().to_string_lossy().to_string(), bin_dir));
        }
    }
    found.sort_by(|a, b| b.0.cmp(&a.0));
    for (_, bin_dir) in found {
        push_unique_dir(dirs, bin_dir);
    }
}

fn collect_enriched_search_dirs(
    prefix: &[PathBuf],
    extra_paths: &[PathBuf],
    home: &Path,
    env_probe_path: &Path,
    nvm_dir: Option<&Path>,
    cargo_home: Option<&Path>,
    process_path: Option<&OsStr>,
) -> Vec<PathBuf> {
    let mut dirs: Vec<PathBuf> = Vec::new();

    // 1. 前缀受管目录（最高优先级）
    for p in prefix {
        push_unique_dir(&mut dirs, p.clone());
    }

    // 2. 注入的登录 Shell 路径（为空时兜底直读 env_probe.json）
    if !extra_paths.is_empty() {
        for p in extra_paths {
            push_unique_dir(&mut dirs, p.clone());
        }
    } else {
        for p in load_env_probe_search_paths(env_probe_path) {
            push_unique_dir(&mut dirs, p);
        }
    }

    // 3. 版本管理器与本机常见工具链目录扫描
    push_glob_bin_dirs(Path::new("/Library/soft/node"), "bin", &mut dirs);
    if let Some(nvm) = nvm_dir
        && !nvm.as_os_str().is_empty()
    {
        push_glob_bin_dirs(&nvm.join("versions/node"), "bin", &mut dirs);
    }
    push_glob_bin_dirs(&home.join(".nvm/versions/node"), "bin", &mut dirs);
    push_glob_bin_dirs(
        &home.join(".local/share/fnm/node-versions"),
        "installation/bin",
        &mut dirs,
    );

    let standard_dirs = [
        home.join(".volta/bin"),
        home.join(".local/share/mise/shims"),
        home.join(".asdf/shims"),
        home.join(".nodenv/shims"),
        home.join(".pyenv/shims"),
        home.join(".bun/bin"),
        PathBuf::from("/opt/homebrew/bin"),
        PathBuf::from("/usr/local/bin"),
        PathBuf::from("/usr/local/go/bin"),
        home.join(".cargo/bin"),
        home.join(".local/bin"),
        home.join("go/bin"),
        PathBuf::from("/usr/bin"),
        PathBuf::from("/bin"),
    ];
    for p in standard_dirs {
        push_unique_dir(&mut dirs, p);
    }
    if let Some(ch) = cargo_home
        && !ch.as_os_str().is_empty()
    {
        push_unique_dir(&mut dirs, ch.join("bin"));
    }

    // 4. 当前进程 PATH
    if let Some(cur) = process_path {
        for p in std::env::split_paths(cur) {
            push_unique_dir(&mut dirs, p);
        }
    }
    dirs
}

pub(crate) fn enriched_search_dirs(prefix: &[PathBuf]) -> Vec<PathBuf> {
    let home = user_home_dir();
    let extra = extra_search_paths_lock()
        .read()
        .map(|g| g.clone())
        .unwrap_or_default();
    let env_probe_path = arbiter_workspace::arbiter_home()
        .join("cache")
        .join("env_probe.json");
    let nvm_dir = std::env::var_os("NVM_DIR")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from);
    let cargo_home = std::env::var_os("CARGO_HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from);
    let process_path = std::env::var_os("PATH");
    collect_enriched_search_dirs(
        prefix,
        &extra,
        &home,
        &env_probe_path,
        nvm_dir.as_deref(),
        cargo_home.as_deref(),
        process_path.as_deref(),
    )
}

pub(crate) fn build_enriched_path(prefix: &[PathBuf]) -> OsString {
    let dirs = enriched_search_dirs(prefix);
    std::env::join_paths(dirs).unwrap_or_default()
}

pub(crate) fn is_executable_file(p: &Path) -> bool {
    let Ok(meta) = fs::metadata(p) else {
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

fn resolve_explicit_executable(p: &Path) -> Option<PathBuf> {
    #[cfg(target_os = "windows")]
    if p.extension().is_none() {
        let base = p.to_string_lossy();
        for ext in ["exe", "cmd", "bat"] {
            let cand = PathBuf::from(format!("{base}.{ext}"));
            if is_executable_file(&cand) {
                return Some(cand);
            }
        }
    }
    if is_executable_file(p) {
        return Some(p.to_path_buf());
    }
    None
}

fn resolve_candidate_in_dir(dir: &Path, cmd: &str) -> Option<PathBuf> {
    #[cfg(target_os = "windows")]
    if Path::new(cmd).extension().is_none() {
        for ext in ["exe", "cmd", "bat"] {
            let cand = dir.join(format!("{cmd}.{ext}"));
            if is_executable_file(&cand) {
                return Some(cand);
            }
        }
    }
    let direct = dir.join(cmd);
    if is_executable_file(&direct) {
        return Some(direct);
    }
    None
}

fn run_command_with_timeout(
    bin: &Path,
    args: &[&str],
    path_env: Option<&OsString>,
    timeout: Duration,
) -> Option<(bool, String)> {
    let mut cmd = Command::new(bin);
    cmd.args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    if let Some(p) = path_env {
        cmd.env("PATH", p);
    }
    let mut child = cmd.spawn().ok()?;
    let deadline = Instant::now() + timeout;
    loop {
        match child.try_wait() {
            Ok(Some(status)) => {
                let out = child.wait_with_output().ok()?;
                let stdout = String::from_utf8_lossy(&out.stdout);
                let stderr = String::from_utf8_lossy(&out.stderr);
                return Some((status.success(), format!("{stdout}\n{stderr}")));
            }
            Ok(None) => {
                if Instant::now() >= deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    return None;
                }
                std::thread::sleep(Duration::from_millis(10));
            }
            Err(_) => {
                let _ = child.kill();
                let _ = child.wait();
                return None;
            }
        }
    }
}

fn rustup_proxy_has_binary(proxy_path: &Path, tool_name: &str, prefix: &[PathBuf]) -> bool {
    let rustup_bin = proxy_path
        .parent()
        .map(|p| p.join("rustup"))
        .filter(|p| is_executable_file(p))
        .or_else(|| resolve_executable_with_prefix("rustup", prefix));
    let Some(rustup) = rustup_bin else {
        return false;
    };
    let enriched = build_enriched_path(prefix);
    run_command_with_timeout(
        &rustup,
        &["which", tool_name],
        Some(&enriched),
        Duration::from_millis(800),
    )
    .is_some_and(|(ok, _)| ok)
}

/// 按统一搜索路径解析可执行文件路径（优先 `prefix`，支持显式路径、登录 Shell PATH 与版本管理器目录）。
pub fn resolve_executable_with_prefix(cmd: &str, prefix: &[PathBuf]) -> Option<PathBuf> {
    let trimmed = cmd.trim();
    if trimmed.is_empty() {
        return None;
    }
    let p = Path::new(trimmed);
    if p.is_absolute() || trimmed.contains('/') || trimmed.contains('\\') {
        return resolve_explicit_executable(p);
    }
    for dir in enriched_search_dirs(prefix) {
        if let Some(cand) = resolve_candidate_in_dir(&dir, trimmed) {
            return Some(cand);
        }
    }
    None
}

fn resolve_executable_for_lang(
    lang_id: LspLangId,
    cmd: &str,
    prefix: &[PathBuf],
    is_custom: bool,
) -> Option<PathBuf> {
    let trimmed = cmd.trim();
    if trimmed.is_empty() {
        return None;
    }
    let p = Path::new(trimmed);
    if p.is_absolute() || trimmed.contains('/') || trimmed.contains('\\') {
        return resolve_explicit_executable(p);
    }
    for dir in enriched_search_dirs(prefix) {
        if let Some(cand) = resolve_candidate_in_dir(&dir, trimmed) {
            if !is_custom
                && lang_id == LspLangId::Rust
                && is_rustup_proxy(&cand)
                && !rustup_proxy_has_binary(&cand, "rust-analyzer", prefix)
            {
                continue;
            }
            return Some(cand);
        }
    }
    None
}

/// 计算输入字符串的 64-bit FNV-1a 十六进制摘要。
pub fn fnv1a_64_hex(input: &str) -> String {
    const OFFSET_BASIS: u64 = 0xcbf29ce484222325;
    const PRIME: u64 = 0x100000001b3;
    let mut hash = OFFSET_BASIS;
    for &b in input.as_bytes() {
        hash ^= b as u64;
        hash = hash.wrapping_mul(PRIME);
    }
    format!("{hash:016x}")
}

fn lexically_normalize_path(path: &Path) -> PathBuf {
    let abs = if path.is_absolute() {
        path.to_path_buf()
    } else if let Ok(cwd) = std::env::current_dir() {
        cwd.join(path)
    } else {
        path.to_path_buf()
    };

    let mut out = PathBuf::new();
    for comp in abs.components() {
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

fn normalize_path_for_identity(path: &Path) -> PathBuf {
    if let Ok(canon) = fs::canonicalize(path) {
        return canon;
    }
    let mut missing_suffix: Vec<OsString> = Vec::new();
    let mut cur = path;
    while let Some(parent) = cur.parent() {
        if let Some(name) = cur.file_name() {
            missing_suffix.push(name.to_os_string());
        }
        if let Ok(canon_parent) = fs::canonicalize(parent) {
            let mut full = canon_parent;
            for seg in missing_suffix.into_iter().rev() {
                full.push(seg);
            }
            return lexically_normalize_path(&full);
        }
        cur = parent;
    }
    lexically_normalize_path(path)
}

/// 根据规范化后的仓库根路径生成跨重启稳定的 jdtls `-data` 工作区目录。
pub fn jdtls_data_dir_for_root(arbiter_home: &Path, repo_root: &Path) -> PathBuf {
    let norm = normalize_path_for_identity(repo_root);
    let hex = fnv1a_64_hex(&norm.to_string_lossy());
    arbiter_home.join("cache/jdtls-data").join(hex)
}

fn parse_version_segments(ver_name: &str) -> Vec<u64> {
    ver_name
        .split(|c: char| !c.is_ascii_digit())
        .filter(|s| !s.is_empty())
        .filter_map(|s| s.parse::<u64>().ok())
        .collect()
}

fn compare_version_vecs(a: &[u64], b: &[u64]) -> CmpOrdering {
    let max_len = a.len().max(b.len());
    for i in 0..max_len {
        let av = a.get(i).copied().unwrap_or(0);
        let bv = b.get(i).copied().unwrap_or(0);
        match av.cmp(&bv) {
            CmpOrdering::Equal => continue,
            non_eq => return non_eq,
        }
    }
    CmpOrdering::Equal
}

fn detect_lombok_jar_with_m2(
    arbiter_home: &Path,
    custom: Option<&Path>,
    m2_lombok_root: &Path,
) -> Option<PathBuf> {
    if let Some(c) = custom
        && !c.as_os_str().is_empty()
    {
        if c.is_file() {
            return Some(c.to_path_buf());
        }
        let nested = c.join("lombok.jar");
        if nested.is_file() {
            return Some(nested);
        }
    }

    let managed = arbiter_home.join("tools/lombok/lombok.jar");
    if managed.is_file() {
        return Some(managed);
    }

    let Ok(ver_dirs) = fs::read_dir(m2_lombok_root) else {
        return None;
    };

    let mut best: Option<(Vec<u64>, SystemTime, PathBuf)> = None;
    for ver_ent in ver_dirs.flatten() {
        let ver_path = ver_ent.path();
        if !ver_path.is_dir() {
            continue;
        }
        let ver_name = ver_ent.file_name().to_string_lossy().to_string();
        let ver_segs = parse_version_segments(&ver_name);

        let Ok(files) = fs::read_dir(&ver_path) else {
            continue;
        };
        for file_ent in files.flatten() {
            let fp = file_ent.path();
            if !fp.is_file() {
                continue;
            }
            let name = file_ent.file_name().to_string_lossy().to_string();
            let lower = name.to_ascii_lowercase();
            if !lower.ends_with(".jar")
                || lower.ends_with("-sources.jar")
                || lower.ends_with("-javadoc.jar")
            {
                continue;
            }
            let mtime = file_ent
                .metadata()
                .and_then(|m| m.modified())
                .unwrap_or(SystemTime::UNIX_EPOCH);

            let replace = match &best {
                None => true,
                Some((best_ver, best_mtime, best_path)) => {
                    match compare_version_vecs(&ver_segs, best_ver) {
                        CmpOrdering::Greater => true,
                        CmpOrdering::Less => false,
                        CmpOrdering::Equal => {
                            mtime > *best_mtime || (mtime == *best_mtime && fp > *best_path)
                        }
                    }
                }
            };
            if replace {
                best = Some((ver_segs.clone(), mtime, fp));
            }
        }
    }

    best.map(|(_, _, p)| p)
}

/// 按优先级探测 `lombok.jar`：自定义路径 -> `~/.arbiter/tools/lombok/lombok.jar` -> `~/.m2` 最新版本。
pub fn detect_lombok_jar(arbiter_home: &Path, custom: Option<&Path>) -> Option<PathBuf> {
    let m2_lombok_root = user_home_dir().join(".m2/repository/org/projectlombok/lombok");
    detect_lombok_jar_with_m2(arbiter_home, custom, &m2_lombok_root)
}

/// 按「手动优先去重、可选合并本机 JDK、唯一 default、主版本降序」规则解析有效 Java 运行时池。
pub fn resolve_effective_java_runtimes(
    cfg: &JavaLspServerConfig,
    detected_jdks: &[DetectedJdk],
    effective_server_jdk: Option<&DetectedJdk>,
) -> Vec<ResolvedJavaRuntime> {
    let mut out: Vec<ResolvedJavaRuntime> = Vec::new();
    let mut seen_ee: HashSet<String> = HashSet::new();
    let mut seen_paths: HashSet<PathBuf> = HashSet::new();
    let mut has_manual_default = false;

    for (idx, rt) in cfg.runtimes.iter().enumerate() {
        let Ok(jdk) = validate_jdk_home(&rt.path) else {
            continue;
        };
        let canon = fs::canonicalize(&jdk.home).unwrap_or_else(|_| jdk.home.clone());
        let trimmed_name = rt.name.trim();
        let name = if trimmed_name.is_empty() {
            java_ee_name_for_major(jdk.major)
        } else {
            trimmed_name.to_string()
        };
        let ee_key = if jdk.major > 0 {
            java_ee_name_for_major(jdk.major)
        } else {
            name.clone()
        };
        if seen_ee.contains(&ee_key) || seen_paths.contains(&canon) {
            continue;
        }
        seen_ee.insert(ee_key);
        seen_paths.insert(canon.clone());

        let is_default = if rt.default && !has_manual_default {
            has_manual_default = true;
            true
        } else {
            false
        };
        out.push(ResolvedJavaRuntime {
            name,
            path: canon,
            default: is_default,
            major: jdk.major,
            version_str: jdk.version_str,
            is_manual: true,
            manual_index: Some(idx),
        });
    }

    if cfg.auto_detect_runtimes {
        for jdk in detected_jdks {
            let canon = fs::canonicalize(&jdk.home).unwrap_or_else(|_| jdk.home.clone());
            let name = java_ee_name_for_major(jdk.major);
            let ee_key = if jdk.major > 0 {
                java_ee_name_for_major(jdk.major)
            } else {
                name.clone()
            };
            if seen_ee.contains(&ee_key) || seen_paths.contains(&canon) {
                continue;
            }
            seen_ee.insert(ee_key);
            seen_paths.insert(canon.clone());

            out.push(ResolvedJavaRuntime {
                name,
                path: canon,
                default: false,
                major: jdk.major,
                version_str: jdk.version_str.clone(),
                is_manual: false,
                manual_index: None,
            });
        }
    }

    out.sort_by(|a, b| b.major.cmp(&a.major).then_with(|| a.name.cmp(&b.name)));

    if !has_manual_default && !out.is_empty() {
        let default_idx = effective_server_jdk
            .and_then(|eff| {
                let eff_canon = fs::canonicalize(&eff.home).unwrap_or_else(|_| eff.home.clone());
                out.iter()
                    .position(|r| r.path == eff_canon)
                    .or_else(|| out.iter().position(|r| eff.major > 0 && r.major == eff.major))
            })
            .unwrap_or(0);
        out[default_idx].default = true;
    }

    out
}

fn resolve_java_launch_spec(
    repo_root: &Path,
    arbiter_home: &Path,
    cfg: &JavaLspServerConfig,
    create_cache_dirs: bool,
) -> Result<LspServerSpec> {
    let java_cfg = JavaLspConfig {
        selected_java_home: cfg.java_home.clone(),
        selected_jdtls_bin: cfg.jdtls_bin.clone(),
    };
    let env_status = probe_java_lsp_env(arbiter_home, &java_cfg);

    match cfg.backend {
        JavaBackendKind::Jdtls => {
            let eff_jdtls = env_status.effective_jdtls.ok_or_else(|| {
                anyhow!("未检测到 `jdtls`（可在多语言 LSP 设置中一键安装或指定本地 jdtls 路径）")
            })?;
            let eff_jdk = env_status.effective_jdk.ok_or_else(|| {
                anyhow!("未检测到可用 JDK（运行 `jdtls` 需要 JDK 21+）")
            })?;
            if !eff_jdk.jdtls_compatible {
                return Err(anyhow!(
                    "当前选用 JDK 为 Java {} ({})，运行 `jdtls` 需要 JDK 21+",
                    eff_jdk.major,
                    eff_jdk.home.display()
                ));
            }

            let mut args = Vec::new();
            if cfg.lombok_enabled
                && let Some(lombok_jar) =
                    detect_lombok_jar(arbiter_home, cfg.lombok_jar_path.as_deref())
            {
                args.push(format!("--jvm-arg=-javaagent:{}", lombok_jar.display()));
            }
            if cfg.shared_index_enabled {
                let shared_index_dir = arbiter_home.join("cache/jdtls-shared-index");
                if create_cache_dirs {
                    let _ = fs::create_dir_all(&shared_index_dir);
                }
                args.push(format!(
                    "--jvm-arg=-Djdt.core.sharedIndexLocation={}",
                    shared_index_dir.display()
                ));
            }

            let data_dir = jdtls_data_dir_for_root(arbiter_home, repo_root);
            if create_cache_dirs {
                let _ = fs::create_dir_all(&data_dir);
            }
            args.push("-data".to_string());
            args.push(data_dir.to_string_lossy().to_string());

            let effective_runtimes =
                resolve_effective_java_runtimes(cfg, &env_status.detected_jdks, Some(&eff_jdk));
            let runtime_entries: Vec<Value> = effective_runtimes
                .into_iter()
                .map(|rt| {
                    let mut obj = serde_json::Map::new();
                    obj.insert("name".to_string(), json!(rt.name));
                    obj.insert("path".to_string(), json!(rt.path.to_string_lossy()));
                    if rt.default {
                        obj.insert("default".to_string(), json!(true));
                    }
                    Value::Object(obj)
                })
                .collect();

            let java_settings = json!({
                "autobuild": {
                    "enabled": cfg.autobuild_enabled
                },
                "maven": {
                    "downloadSources": cfg.maven_download_sources
                },
                "eclipse": {
                    "downloadSources": cfg.maven_download_sources
                },
                "configuration": {
                    "runtimes": runtime_entries
                }
            });
            let initialization_options = json!({
                "extendedClientCapabilities": {
                    "classFileContentsSupport": true
                },
                "settings": {
                    "java": java_settings.clone()
                }
            });
            let workspace_configuration = json!({
                "java": java_settings
            });

            let mut path_prefix = vec![eff_jdk.home.join("bin")];
            path_prefix.extend(lsp_managed_bin_dirs(arbiter_home));
            let enriched_path = build_enriched_path(&path_prefix);
            let env = vec![
                (
                    "JAVA_HOME".to_string(),
                    eff_jdk.home.to_string_lossy().to_string(),
                ),
                (
                    "PATH".to_string(),
                    enriched_path.to_string_lossy().to_string(),
                ),
            ];

            Ok(LspServerSpec {
                lang_id: LspLangId::Java,
                server_label: "jdtls".to_string(),
                command: eff_jdtls.bin_path,
                args,
                env,
                initialization_options,
                workspace_configuration,
                init_timeout_ms: JDTLS_INIT_TIMEOUT_MS,
                is_java_jdtls: true,
            })
        }
        JavaBackendKind::JavaAnalyzer => {
            let managed_bins = lsp_managed_bin_dirs(arbiter_home);
            let custom_cmd = cfg
                .custom_command
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty());
            let (resolved, label) = if let Some(cmd) = custom_cmd {
                let path = resolve_executable_with_prefix(cmd, &managed_bins)
                    .ok_or_else(|| anyhow!("未找到指定的 Java Analyzer 命令: {cmd}"))?;
                (path, cmd.to_string())
            } else if let Some(path) = resolve_executable_with_prefix("java-analyzer", &managed_bins) {
                (path, "java-analyzer".to_string())
            } else if let Some(path) = resolve_executable_with_prefix("lathe", &managed_bins) {
                (path, "lathe".to_string())
            } else {
                return Err(anyhow!(
                    "未检测到 Java Analyzer（已尝试 `java-analyzer`、`lathe`）"
                ));
            };

            Ok(build_non_jdtls_java_spec(
                arbiter_home,
                resolved,
                label,
                cfg.custom_args.clone(),
                env_status.effective_jdk.map(|j| j.home),
            ))
        }
        JavaBackendKind::IntellijServer => {
            let managed_bins = lsp_managed_bin_dirs(arbiter_home);
            let cmd = cfg
                .custom_command
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or("intellij-server");
            let resolved = resolve_executable_with_prefix(cmd, &managed_bins)
                .ok_or_else(|| anyhow!("未检测到 IntelliJ Server 命令: {cmd}"))?;
            Ok(build_non_jdtls_java_spec(
                arbiter_home,
                resolved,
                "intellij-server".to_string(),
                cfg.custom_args.clone(),
                env_status.effective_jdk.map(|j| j.home),
            ))
        }
        JavaBackendKind::Custom => {
            let managed_bins = lsp_managed_bin_dirs(arbiter_home);
            let cmd = cfg
                .custom_command
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| anyhow!("Java 自定义后端未配置命令（custom_command 为空）"))?;
            let resolved = resolve_executable_with_prefix(cmd, &managed_bins)
                .ok_or_else(|| anyhow!("未找到 Java 自定义后端命令: {cmd}"))?;
            let label = Path::new(cmd)
                .file_name()
                .and_then(|s| s.to_str())
                .unwrap_or(cmd)
                .to_string();
            Ok(build_non_jdtls_java_spec(
                arbiter_home,
                resolved,
                label,
                cfg.custom_args.clone(),
                env_status.effective_jdk.map(|j| j.home),
            ))
        }
    }
}

fn build_non_jdtls_java_spec(
    arbiter_home: &Path,
    command: PathBuf,
    server_label: String,
    args: Vec<String>,
    jdk_home: Option<PathBuf>,
) -> LspServerSpec {
    let mut env = Vec::new();
    let mut prefix: Vec<PathBuf> = jdk_home.iter().map(|h| h.join("bin")).collect();
    prefix.extend(lsp_managed_bin_dirs(arbiter_home));
    if let Some(jh) = &jdk_home {
        env.push(("JAVA_HOME".to_string(), jh.to_string_lossy().to_string()));
    }
    env.push((
        "PATH".to_string(),
        build_enriched_path(&prefix).to_string_lossy().to_string(),
    ));
    LspServerSpec {
        lang_id: LspLangId::Java,
        server_label,
        command,
        args,
        env,
        initialization_options: json!({}),
        workspace_configuration: json!({}),
        init_timeout_ms: DEFAULT_INIT_TIMEOUT_MS,
        is_java_jdtls: false,
    }
}

fn pyrightconfig_has_explicit_venv(repo_root: &Path) -> bool {
    let cfg_path = repo_root.join("pyrightconfig.json");
    let Ok(content) = fs::read_to_string(cfg_path) else {
        return false;
    };
    let Ok(Value::Object(obj)) = serde_json::from_str::<Value>(&content) else {
        return false;
    };
    ["venvPath", "venv"].iter().any(|key| {
        obj.get(*key)
            .and_then(Value::as_str)
            .is_some_and(|s| !s.trim().is_empty())
    })
}

fn find_python_in_env_dir(env_dir: &Path, check_root_exe: bool) -> Option<PathBuf> {
    if env_dir.as_os_str().is_empty() {
        return None;
    }
    let candidates: &[&str] = if cfg!(target_os = "windows") {
        if check_root_exe {
            &["Scripts/python.exe", "python.exe", "bin/python", "bin/python3"]
        } else {
            &["Scripts/python.exe", "bin/python", "bin/python3"]
        }
    } else if check_root_exe {
        &["bin/python", "bin/python3", "Scripts/python.exe", "python.exe"]
    } else {
        &["bin/python", "bin/python3", "Scripts/python.exe"]
    };
    for rel in candidates {
        let p = env_dir.join(rel);
        if p.is_file() {
            return Some(p);
        }
    }
    None
}

fn detect_python_interpreter_with_env(
    repo_root: &Path,
    virtual_env: Option<&Path>,
    conda_prefix: Option<&Path>,
) -> Option<PathBuf> {
    if !repo_root.as_os_str().is_empty() {
        if pyrightconfig_has_explicit_venv(repo_root) {
            return None;
        }
        for subdir in [".venv", "venv", "env"] {
            if let Some(py) = find_python_in_env_dir(&repo_root.join(subdir), false) {
                return Some(py);
            }
        }
    }
    if let Some(venv) = virtual_env
        && let Some(py) = find_python_in_env_dir(venv, false)
    {
        return Some(py);
    }
    if let Some(conda) = conda_prefix
        && let Some(py) = find_python_in_env_dir(conda, true)
    {
        return Some(py);
    }
    None
}

fn detect_python_interpreter(repo_root: &Path) -> Option<PathBuf> {
    let virtual_env = std::env::var_os("VIRTUAL_ENV")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from);
    let conda_prefix = std::env::var_os("CONDA_PREFIX")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from);
    detect_python_interpreter_with_env(repo_root, virtual_env.as_deref(), conda_prefix.as_deref())
}

fn resolve_generic_lang_spec(
    lang_id: LspLangId,
    repo_root: &Path,
    arbiter_home: &Path,
    lang_cfg: &LangLspServerConfig,
) -> Result<LspServerSpec> {
    let managed_bins = lsp_managed_bin_dirs(arbiter_home);
    let custom_cmd = lang_cfg
        .command
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());

    let (command, args, server_label) = if let Some(cmd) = custom_cmd {
        let resolved = resolve_executable_for_lang(lang_id, cmd, &managed_bins, true)
            .ok_or_else(|| anyhow!("未找到 {} LSP 命令: {}", lang_id.display_name(), cmd))?;
        let label = Path::new(cmd)
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or(cmd)
            .to_string();
        (resolved, lang_cfg.args.clone(), label)
    } else {
        let candidates = preset_candidates_for_lang(lang_id);
        let mut matched: Option<(PathBuf, Vec<String>, String)> = None;
        for cand in candidates {
            if let Some(resolved) =
                resolve_executable_for_lang(lang_id, cand.command, &managed_bins, false)
            {
                let effective_args = if lang_cfg.args.is_empty() {
                    cand.args.iter().map(|s| (*s).to_string()).collect()
                } else {
                    lang_cfg.args.clone()
                };
                matched = Some((resolved, effective_args, cand.command.to_string()));
                break;
            }
        }
        let Some(found) = matched else {
            let expected: Vec<&str> = candidates.iter().map(|c| c.command).collect();
            return Err(anyhow!(
                "未检测到 {} LSP 服务（已尝试: {}）",
                lang_id.display_name(),
                expected.join(", ")
            ));
        };
        found
    };

    let env = vec![(
        "PATH".to_string(),
        build_enriched_path(&managed_bins)
            .to_string_lossy()
            .to_string(),
    )];

    let workspace_configuration = if lang_id == LspLangId::Python
        && let Some(py_path) = detect_python_interpreter(repo_root)
    {
        json!({
            "python": {
                "pythonPath": py_path.to_string_lossy()
            }
        })
    } else {
        json!({})
    };

    Ok(LspServerSpec {
        lang_id,
        server_label,
        command,
        args,
        env,
        initialization_options: json!({}),
        workspace_configuration,
        init_timeout_ms: DEFAULT_INIT_TIMEOUT_MS,
        is_java_jdtls: false,
    })
}

impl LspRegistry {
    /// 根据语言、仓库根目录与配置解析完整的外部 LSP 启动规格。
    pub fn resolve_launch_spec(
        lang_id: LspLangId,
        repo_root: &Path,
        arbiter_home: &Path,
        cfg: &MultiLspConfig,
    ) -> Result<LspServerSpec> {
        if !cfg.is_lang_enabled(lang_id) {
            return Err(anyhow!("{} LSP 已在配置中禁用", lang_id.display_name()));
        }
        match lang_id {
            LspLangId::Java => resolve_java_launch_spec(repo_root, arbiter_home, &cfg.java, true),
            _ => {
                let lang_cfg = cfg
                    .lang_config(lang_id)
                    .ok_or_else(|| anyhow!("缺少 {} 语言配置", lang_id.display_name()))?;
                resolve_generic_lang_spec(lang_id, repo_root, arbiter_home, lang_cfg)
            }
        }
    }
}

/// 加载 `~/.arbiter/lsp_servers.toml`；若不存在且存在旧版 `java_lsp.json` 则自动平滑迁移并落盘。
pub fn load_multi_lsp_config(arbiter_home: &Path) -> MultiLspConfig {
    let toml_path = arbiter_home.join("lsp_servers.toml");
    if toml_path.is_file() {
        let Ok(txt) = fs::read_to_string(&toml_path) else {
            return MultiLspConfig::default();
        };
        let mut cfg = toml::from_str::<MultiLspConfig>(&txt).unwrap_or_default();
        cfg.normalize();
        return cfg;
    }

    let legacy_path = arbiter_home.join("java_lsp.json");
    if legacy_path.is_file() {
        let legacy = load_java_lsp_config(arbiter_home);
        let mut cfg = MultiLspConfig::default();
        cfg.java.java_home = legacy.selected_java_home;
        cfg.java.jdtls_bin = legacy.selected_jdtls_bin;
        cfg.normalize();
        if fs::create_dir_all(arbiter_home).is_ok()
            && let Ok(body) = toml::to_string_pretty(&cfg)
        {
            let _ = fs::write(&toml_path, body);
        }
        return cfg;
    }

    MultiLspConfig::default()
}

/// 保存多语言 LSP 配置到 `lsp_servers.toml`，并双向同步 Java 路径回 `java_lsp.json`。
pub fn save_multi_lsp_config(arbiter_home: &Path, cfg: &MultiLspConfig) -> Result<()> {
    fs::create_dir_all(arbiter_home)?;
    let mut normalized = cfg.clone();
    normalized.normalize();

    let body = toml::to_string_pretty(&normalized)?;
    fs::write(arbiter_home.join("lsp_servers.toml"), body)?;

    let legacy = JavaLspConfig {
        selected_java_home: normalized.java.java_home,
        selected_jdtls_bin: normalized.java.jdtls_bin,
    };
    save_java_lsp_config(arbiter_home, &legacy)?;
    Ok(())
}

/// 在工作区边界内定位文件所属的 LSP 聚合根目录（绝不越界到 `workspace_root` 父目录）。
pub fn resolve_lsp_root(file: &Path, workspace_roots: &[PathBuf], markers: &[String]) -> PathBuf {
    let norm_file = normalize_path_for_identity(file);

    let mut best_match: Option<(usize, usize, &PathBuf, PathBuf)> = None;
    for ws in workspace_roots {
        let norm_ws = normalize_path_for_identity(ws);
        if norm_file.starts_with(&norm_ws) {
            let comp_count = norm_ws.components().count();
            let byte_len = norm_ws.as_os_str().len();
            let replace = match &best_match {
                None => true,
                Some((best_c, best_b, _, _)) => {
                    comp_count > *best_c || (comp_count == *best_c && byte_len > *best_b)
                }
            };
            if replace {
                best_match = Some((comp_count, byte_len, ws, norm_ws));
            }
        }
    }

    let Some((_, _, boundary, norm_boundary)) = best_match else {
        return file
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .map(Path::to_path_buf)
            .unwrap_or_else(|| file.to_path_buf());
    };

    let rel = norm_file
        .strip_prefix(&norm_boundary)
        .unwrap_or_else(|_| Path::new(""));
    let rel_dir = if rel.as_os_str().is_empty() {
        Path::new("")
    } else {
        rel.parent().unwrap_or_else(|| Path::new(""))
    };
    let start_dir = if rel_dir.as_os_str().is_empty() {
        boundary.clone()
    } else {
        boundary.join(rel_dir)
    };

    let non_git_markers: Vec<&str> = markers
        .iter()
        .map(|s| s.as_str())
        .filter(|m| *m != ".git")
        .collect();
    let has_git_marker = markers.iter().any(|m| m == ".git");

    let mut outermost_non_git: Option<PathBuf> = None;
    let mut outermost_git: Option<PathBuf> = None;

    let mut cur = start_dir;
    loop {
        if non_git_markers.iter().any(|m| cur.join(m).exists()) {
            outermost_non_git = Some(cur.clone());
        }
        if has_git_marker && cur.join(".git").exists() {
            outermost_git = Some(cur.clone());
        }
        if cur == *boundary {
            break;
        }
        let Some(parent) = cur.parent() else {
            break;
        };
        cur = parent.to_path_buf();
    }

    outermost_non_git
        .or(outermost_git)
        .unwrap_or_else(|| boundary.clone())
}

fn read_package_json_version(pkg_json: &Path) -> Option<String> {
    let text = fs::read_to_string(pkg_json).ok()?;
    let val: Value = serde_json::from_str(&text).ok()?;
    val.get("version")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
}

fn read_npm_package_version_for_bin(
    arbiter_home: &Path,
    lang_id: LspLangId,
    bin_path: &Path,
) -> Option<String> {
    let pkg_names: &[&str] = match lang_id {
        LspLangId::TypeScript => &["@vtsls/language-server", "typescript-language-server"],
        LspLangId::Vue => &["@vue/language-server"],
        LspLangId::Php => &["intelephense"],
        LspLangId::Python => &["basedpyright", "pyright"],
        _ => &[],
    };
    if pkg_names.is_empty() {
        return None;
    }

    let mut managed_candidates = Vec::with_capacity(2);
    if let Some(new_dir) = lsp_node_managed_dir(arbiter_home, lang_id) {
        managed_candidates.push(new_dir.join("node_modules"));
    }
    managed_candidates.push(lsp_managed_root(arbiter_home).join("node/node_modules"));

    for node_modules in &managed_candidates {
        if is_path_under(bin_path, node_modules) {
            for pkg in pkg_names {
                if let Some(ver) =
                    read_package_json_version(&node_modules.join(pkg).join("package.json"))
                {
                    return Some(ver);
                }
            }
        }
    }

    if let Some(bin_dir) = bin_path.parent()
        && bin_dir.file_name().and_then(|n| n.to_str()) == Some(".bin")
        && let Some(node_modules) = bin_dir.parent()
    {
        for pkg in pkg_names {
            if let Some(ver) = read_package_json_version(&node_modules.join(pkg).join("package.json")) {
                return Some(ver);
            }
        }
    }

    if let Ok(canon) = fs::canonicalize(bin_path) {
        let mut cur = canon.parent();
        for _ in 0..4 {
            let Some(dir) = cur else {
                break;
            };
            let pj = dir.join("package.json");
            if pj.is_file()
                && let Some(ver) = read_package_json_version(&pj)
            {
                return Some(ver);
            }
            cur = dir.parent();
        }
    }
    None
}

fn read_python_venv_version(arbiter_home: &Path, bin_path: &Path) -> Option<String> {
    let py_dir = lsp_managed_dir_for_lang(arbiter_home, LspLangId::Python);
    if !is_path_under(bin_path, &py_dir) {
        return None;
    }
    let lib_dir = py_dir.join("lib");
    let Ok(py_vers) = fs::read_dir(&lib_dir) else {
        return None;
    };
    for ent in py_vers.flatten() {
        let site_pkgs = ent.path().join("site-packages");
        let Ok(pkgs) = fs::read_dir(&site_pkgs) else {
            continue;
        };
        for pkg_ent in pkgs.flatten() {
            let name = pkg_ent.file_name().to_string_lossy().to_string();
            if (name.starts_with("basedpyright-") || name.starts_with("pyright-"))
                && name.ends_with(".dist-info")
                && let Ok(meta) = fs::read_to_string(pkg_ent.path().join("METADATA"))
            {
                for line in meta.lines() {
                    if let Some(ver) = line.strip_prefix("Version:") {
                        let trimmed = ver.trim();
                        if !trimmed.is_empty() {
                            return Some(trimmed.to_string());
                        }
                    }
                }
            }
        }
    }
    None
}

fn extract_version_token(output: &str) -> Option<String> {
    for line in output.lines() {
        for raw in line.split_whitespace() {
            let token = raw.trim_matches(|c: char| matches!(c, ',' | ';' | '(' | ')' | '[' | ']'));
            let stripped = token.strip_prefix('v').unwrap_or(token);
            if stripped.starts_with(|c: char| c.is_ascii_digit())
                && stripped.contains('.')
                && stripped
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '+'))
            {
                return Some(stripped.to_string());
            }
        }
    }
    None
}

pub(crate) fn is_iso_date_str(s: &str) -> bool {
    let b = s.as_bytes();
    if b.len() != 10 || b[4] != b'-' || b[7] != b'-' {
        return false;
    }
    if !b[0..4].iter().all(u8::is_ascii_digit)
        || !b[5..7].iter().all(u8::is_ascii_digit)
        || !b[8..10].iter().all(u8::is_ascii_digit)
    {
        return false;
    }
    let month: u32 = s[5..7].parse().unwrap_or(0);
    let day: u32 = s[8..10].parse().unwrap_or(0);
    (1..=12).contains(&month) && (1..=31).contains(&day)
}

pub(crate) fn extract_rust_analyzer_build_date(output: &str) -> Option<String> {
    for line in output.lines() {
        let mut rest = line;
        while let Some(open) = rest.find('(') {
            let after_open = &rest[open + 1..];
            if let Some(close) = after_open.find(')') {
                let inside = &after_open[..close];
                for raw in inside.split_whitespace() {
                    let token =
                        raw.trim_matches(|c: char| matches!(c, ',' | ';' | '(' | ')' | '[' | ']'));
                    if is_iso_date_str(token) {
                        return Some(token.to_string());
                    }
                }
                rest = &after_open[close + 1..];
            } else {
                break;
            }
        }
    }
    for line in output.lines() {
        for raw in line.split_whitespace() {
            let token = raw.trim_matches(|c: char| matches!(c, ',' | ';' | '(' | ')' | '[' | ']'));
            if is_iso_date_str(token) {
                return Some(token.to_string());
            }
        }
    }
    None
}

pub(crate) fn probe_rust_analyzer_build_date(
    arbiter_home: &Path,
    bin_path: &Path,
) -> Option<String> {
    let managed_bins = lsp_managed_bin_dirs(arbiter_home);
    let path_env = build_enriched_path(&managed_bins);
    let (ok, output) = run_command_with_timeout(
        bin_path,
        &["--version"],
        Some(&path_env),
        Duration::from_millis(800),
    )?;
    if !ok && output.trim().is_empty() {
        return None;
    }
    extract_rust_analyzer_build_date(&output)
}

fn probe_binary_version(arbiter_home: &Path, lang_id: LspLangId, bin_path: &Path) -> Option<String> {
    if let Some(ver) = read_npm_package_version_for_bin(arbiter_home, lang_id, bin_path) {
        return Some(ver);
    }
    if lang_id == LspLangId::Python
        && let Some(ver) = read_python_venv_version(arbiter_home, bin_path)
    {
        return Some(ver);
    }

    let file_name = bin_path
        .file_name()
        .and_then(|n| n.to_str())
        .map(|s| s.to_ascii_lowercase())
        .unwrap_or_default();
    let stem = file_name
        .strip_suffix(".exe")
        .or_else(|| file_name.strip_suffix(".cmd"))
        .or_else(|| file_name.strip_suffix(".bat"))
        .unwrap_or(&file_name);

    let args: &[&str] = match stem {
        "gopls" => &["version"],
        "clangd"
        | "rust-analyzer"
        | "basedpyright-langserver"
        | "pyright-langserver"
        | "vtsls"
        | "vue-language-server"
        | "typescript-language-server"
        | "intelephense"
        | "phpactor" => &["--version"],
        _ => return None,
    };

    let managed_bins = lsp_managed_bin_dirs(arbiter_home);
    let path_env = build_enriched_path(&managed_bins);
    let (ok, output) = run_command_with_timeout(
        bin_path,
        args,
        Some(&path_env),
        Duration::from_millis(800),
    )?;
    if !ok && output.trim().is_empty() {
        return None;
    }
    extract_version_token(&output).or_else(|| {
        (stem == "rust-analyzer")
            .then(|| extract_rust_analyzer_build_date(&output))
            .flatten()
    })
}

struct PrereqToolchainPaths {
    npm: Option<PathBuf>,
    node: Option<PathBuf>,
    go: Option<PathBuf>,
    python3: Option<PathBuf>,
    rustup: Option<PathBuf>,
    curl: Option<PathBuf>,
    unzip: Option<PathBuf>,
    brew: Option<PathBuf>,
}

impl PrereqToolchainPaths {
    fn probe(arbiter_home: &Path) -> Self {
        let managed_bins = lsp_managed_bin_dirs(arbiter_home);
        Self {
            npm: resolve_executable_with_prefix("npm", &managed_bins),
            node: resolve_executable_with_prefix("node", &managed_bins),
            go: resolve_executable_with_prefix("go", &managed_bins),
            python3: resolve_executable_with_prefix("python3", &managed_bins)
                .or_else(|| resolve_executable_with_prefix("python", &managed_bins)),
            rustup: resolve_executable_with_prefix("rustup", &managed_bins),
            curl: resolve_executable_with_prefix("curl", &managed_bins),
            unzip: resolve_executable_with_prefix("unzip", &managed_bins),
            brew: resolve_executable_with_prefix("brew", &managed_bins),
        }
    }
}

fn format_tool_path(name: &str, path: Option<&Path>) -> String {
    match path {
        Some(p) => format!("{name}: {}", p.display()),
        None => format!("{name}: 未检测到"),
    }
}

fn build_prereq_summary(
    lang_id: LspLangId,
    tools: &PrereqToolchainPaths,
    java_cfg: &JavaLspServerConfig,
    java_env: Option<&JavaLspEnvStatus>,
) -> Option<String> {
    match lang_id {
        LspLangId::Java => {
            if java_cfg.backend != JavaBackendKind::Jdtls {
                return None;
            }
            let mut parts = Vec::new();
            if let Some(env_s) = java_env {
                if let Some(jdk) = &env_s.effective_jdk {
                    parts.push(format!("jdk{}: {}", jdk.major, jdk.home.display()));
                } else {
                    parts.push("jdk21: 未检测到".to_string());
                }
            }
            if let Some(brew) = tools.brew.as_deref() {
                parts.push(format_tool_path("brew", Some(brew)));
            } else if let Some(curl) = tools.curl.as_deref() {
                parts.push(format_tool_path("curl", Some(curl)));
            }
            (!parts.is_empty()).then(|| parts.join(" · "))
        }
        LspLangId::Go => Some(format_tool_path("go", tools.go.as_deref())),
        LspLangId::TypeScript | LspLangId::Vue | LspLangId::Php => Some(format!(
            "{} · {}",
            format_tool_path("npm", tools.npm.as_deref()),
            format_tool_path("node", tools.node.as_deref()),
        )),
        LspLangId::Python => Some(format!(
            "{} · {}",
            format_tool_path("npm", tools.npm.as_deref()),
            format_tool_path("python3", tools.python3.as_deref()),
        )),
        LspLangId::Rust => {
            if tools.rustup.is_some() {
                Some(format_tool_path("rustup", tools.rustup.as_deref()))
            } else {
                Some(format!(
                    "{} · {}",
                    format_tool_path("rustup", None),
                    format_tool_path("curl", tools.curl.as_deref()),
                ))
            }
        }
        LspLangId::Cpp => Some(format!(
            "{} · {}",
            format_tool_path("curl", tools.curl.as_deref()),
            format_tool_path("unzip", tools.unzip.as_deref()),
        )),
    }
}

/// 探测全部 8 类语言在本机的可用性、解析命令、有效参数与 Lombok 状态（无磁盘写入副作用）。
pub fn probe_all_lsp_languages(
    arbiter_home: &Path,
    cfg: &MultiLspConfig,
) -> Vec<LanguageProbeStatus> {
    let tools = PrereqToolchainPaths::probe(arbiter_home);
    LspLangId::all()
        .iter()
        .map(|&lang_id| probe_single_language(arbiter_home, cfg, lang_id, &tools))
        .collect()
}

/// 探测单个语言 LSP 的当前可用性、命令路径与版本信息。
pub fn probe_single_lsp_language(
    arbiter_home: &Path,
    cfg: &MultiLspConfig,
    lang_id: LspLangId,
) -> LanguageProbeStatus {
    let tools = PrereqToolchainPaths::probe(arbiter_home);
    probe_single_language(arbiter_home, cfg, lang_id, &tools)
}

fn probe_single_language(
    arbiter_home: &Path,
    cfg: &MultiLspConfig,
    lang_id: LspLangId,
    tools: &PrereqToolchainPaths,
) -> LanguageProbeStatus {
    let enabled = cfg.is_lang_enabled(lang_id);
    let display_name = lang_id.display_name().to_string();
    let managed_dir = lsp_managed_dir_for_lang(arbiter_home, lang_id);
    let install_hint = default_install_hint(lang_id);

    if lang_id == LspLangId::Java {
        let lombok_jar = if cfg.java.lombok_enabled {
            detect_lombok_jar(arbiter_home, cfg.java.lombok_jar_path.as_deref())
        } else {
            None
        };
        let backend_label = cfg.java.backend.label().to_string();
        let java_cfg = JavaLspConfig {
            selected_java_home: cfg.java.java_home.clone(),
            selected_jdtls_bin: cfg.java.jdtls_bin.clone(),
        };
        let env_status = if cfg.java.backend == JavaBackendKind::Jdtls {
            Some(probe_java_lsp_env(arbiter_home, &java_cfg))
        } else {
            None
        };
        let prereq_summary =
            build_prereq_summary(LspLangId::Java, tools, &cfg.java, env_status.as_ref());

        return match resolve_java_launch_spec(arbiter_home, arbiter_home, &cfg.java, false) {
            Ok(spec) => {
                let (detail, version) = if let Some(ref env_s) = env_status {
                    let ver = env_s.effective_jdtls.as_ref().and_then(|d| d.version.clone());
                    let jdtls_ver = ver.clone().unwrap_or_else(|| "已安装".to_string());
                    let jdk_desc = env_s
                        .effective_jdk
                        .as_ref()
                        .map(|j| format!("JDK {} ({})", j.major, j.source))
                        .unwrap_or_else(|| "JDK 21+".to_string());
                    (format!("jdtls {jdtls_ver} · {jdk_desc}"), ver)
                } else {
                    (format!("已就绪: {}", spec.command.display()), None)
                };
                let (install_source, can_uninstall) = detect_install_source_for_path(
                    arbiter_home,
                    LspLangId::Java,
                    Some(&spec.command),
                    env_status.as_ref(),
                );
                LanguageProbeStatus {
                    lang_id,
                    display_name,
                    enabled,
                    installed: true,
                    resolved_command: Some(spec.command),
                    effective_args: spec.args,
                    backend_label,
                    detail,
                    lombok_jar,
                    install_source,
                    can_uninstall,
                    version,
                    managed_dir,
                    install_hint,
                    prereq_summary,
                }
            }
            Err(err) => {
                let (resolved_cmd, version) = if let Some(ref env_s) = env_status {
                    (
                        env_s.effective_jdtls.as_ref().map(|d| d.bin_path.clone()),
                        env_s.effective_jdtls.as_ref().and_then(|d| d.version.clone()),
                    )
                } else {
                    (None, None)
                };
                let (install_source, can_uninstall) = detect_install_source_for_path(
                    arbiter_home,
                    LspLangId::Java,
                    resolved_cmd.as_deref(),
                    env_status.as_ref(),
                );
                LanguageProbeStatus {
                    lang_id,
                    display_name,
                    enabled,
                    installed: false,
                    resolved_command: resolved_cmd,
                    effective_args: if cfg.java.backend == JavaBackendKind::Jdtls {
                        Vec::new()
                    } else {
                        cfg.java.custom_args.clone()
                    },
                    backend_label,
                    detail: err.to_string(),
                    lombok_jar,
                    install_source,
                    can_uninstall,
                    version,
                    managed_dir,
                    install_hint,
                    prereq_summary,
                }
            }
        };
    }

    let prereq_summary = build_prereq_summary(lang_id, tools, &cfg.java, None);
    let lang_cfg = cfg.lang_config(lang_id).cloned().unwrap_or_default();
    let custom_cmd = lang_cfg
        .command
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    let backend_label = if let Some(cmd) = &custom_cmd {
        format!("自定义 ({cmd})")
    } else {
        preset_candidates_for_lang(lang_id)
            .iter()
            .map(|c| c.command)
            .collect::<Vec<_>>()
            .join(" / ")
    };

    match resolve_generic_lang_spec(lang_id, Path::new(""), arbiter_home, &lang_cfg) {
        Ok(spec) => {
            let (install_source, can_uninstall) = detect_install_source_for_path(
                arbiter_home,
                lang_id,
                Some(&spec.command),
                None,
            );
            let version = probe_binary_version(arbiter_home, lang_id, &spec.command);
            LanguageProbeStatus {
                lang_id,
                display_name,
                enabled,
                installed: true,
                detail: format!("已检测到: {}", spec.command.display()),
                resolved_command: Some(spec.command),
                effective_args: spec.args,
                backend_label,
                lombok_jar: None,
                install_source,
                can_uninstall,
                version,
                managed_dir,
                install_hint,
                prereq_summary,
            }
        }
        Err(err) => {
            let default_args = if custom_cmd.is_some() || !lang_cfg.args.is_empty() {
                lang_cfg.args
            } else {
                preset_candidates_for_lang(lang_id)
                    .first()
                    .map(|c| c.args.iter().map(|s| (*s).to_string()).collect())
                    .unwrap_or_default()
            };
            LanguageProbeStatus {
                lang_id,
                display_name,
                enabled,
                installed: false,
                resolved_command: None,
                effective_args: default_args,
                backend_label,
                detail: err.to_string(),
                lombok_jar: None,
                install_source: LspInstallSource::NotInstalled,
                can_uninstall: false,
                version: None,
                managed_dir,
                install_hint,
                prereq_summary,
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::UNIX_EPOCH;

    fn make_temp_dir(name: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let dir = std::env::temp_dir().join(format!(
            "arbiter-lsp-reg-{name}-{}-{nanos}",
            std::process::id()
        ));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn write_dummy_file(path: &Path, content: &str) {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).unwrap();
        }
        fs::write(path, content).unwrap();
    }

    fn write_dummy_exec(path: &Path, content: &str) {
        write_dummy_file(path, content);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mut perms = fs::metadata(path).unwrap().permissions();
            perms.set_mode(0o755);
            fs::set_permissions(path, perms).unwrap();
        }
    }

    #[test]
    fn maps_extensions_and_lsp_language_ids_across_all_stacks() {
        let cases = [
            ("src/Main.java", Some(LspLangId::Java), "java"),
            ("pkg/server.go", Some(LspLangId::Go), "go"),
            ("src/core.c", Some(LspLangId::Cpp), "c"),
            ("include/api.h", Some(LspLangId::Cpp), "c"),
            ("src/engine.cpp", Some(LspLangId::Cpp), "cpp"),
            ("src/engine.cc", Some(LspLangId::Cpp), "cpp"),
            ("src/engine.cxx", Some(LspLangId::Cpp), "cpp"),
            ("include/types.hpp", Some(LspLangId::Cpp), "cpp"),
            ("include/types.hh", Some(LspLangId::Cpp), "cpp"),
            ("include/types.hxx", Some(LspLangId::Cpp), "cpp"),
            ("index.php", Some(LspLangId::Php), "php"),
            ("view.phtml", Some(LspLangId::Php), "php"),
            ("app.ts", Some(LspLangId::TypeScript), "typescript"),
            ("app.mts", Some(LspLangId::TypeScript), "typescript"),
            ("app.cts", Some(LspLangId::TypeScript), "typescript"),
            ("App.tsx", Some(LspLangId::TypeScript), "typescriptreact"),
            ("util.js", Some(LspLangId::TypeScript), "javascript"),
            ("util.mjs", Some(LspLangId::TypeScript), "javascript"),
            ("util.cjs", Some(LspLangId::TypeScript), "javascript"),
            ("Button.jsx", Some(LspLangId::TypeScript), "javascriptreact"),
            ("Page.vue", Some(LspLangId::Vue), "vue"),
            ("worker.py", Some(LspLangId::Python), "python"),
            ("stubs.pyi", Some(LspLangId::Python), "python"),
            ("lib.rs", Some(LspLangId::Rust), "rust"),
            ("README.md", None, "plaintext"),
        ];

        for (rel, expected_lang, expected_id) in cases {
            let p = Path::new(rel);
            assert_eq!(LspLangId::from_path(p), expected_lang, "path={rel}");
            assert_eq!(
                LspLangId::language_id_for_file(p),
                expected_id,
                "language_id_for_file path={rel}"
            );
            assert_eq!(
                detect_lsp_language_id(p),
                expected_id,
                "detect_lsp_language_id path={rel}"
            );
        }
    }

    #[test]
    fn loads_toml_clamps_bounds_and_migrates_legacy_java_lsp_json() {
        let home = make_temp_dir("migrate");
        let legacy = JavaLspConfig {
            selected_java_home: Some(PathBuf::from("/opt/jdk-21")),
            selected_jdtls_bin: Some(PathBuf::from("/opt/jdtls/bin/jdtls")),
        };
        save_java_lsp_config(&home, &legacy).unwrap();

        let migrated = load_multi_lsp_config(&home);
        assert_eq!(migrated.java.java_home, legacy.selected_java_home);
        assert_eq!(migrated.java.jdtls_bin, legacy.selected_jdtls_bin);
        assert!(home.join("java_lsp.json").is_file(), "legacy file must be preserved");
        assert!(home.join("lsp_servers.toml").is_file(), "lsp_servers.toml must be created");

        // Update and save, verifying clamping + bidirectional sync back to java_lsp.json
        let mut updated = migrated.clone();
        updated.global.max_active_servers = 99;
        updated.java.java_home = Some(PathBuf::from("/opt/jdk-23"));
        updated.go.enabled = false;
        save_multi_lsp_config(&home, &updated).unwrap();

        let reloaded = load_multi_lsp_config(&home);
        assert_eq!(reloaded.global.max_active_servers, 8);
        assert_eq!(reloaded.java.java_home, Some(PathBuf::from("/opt/jdk-23")));
        assert!(!reloaded.go.enabled);

        let synced_legacy = load_java_lsp_config(&home);
        assert_eq!(
            synced_legacy.selected_java_home,
            Some(PathBuf::from("/opt/jdk-23"))
        );
        assert_eq!(synced_legacy.selected_jdtls_bin, legacy.selected_jdtls_bin);

        // Partial TOML with missing fields & out-of-range low value
        fs::write(
            home.join("lsp_servers.toml"),
            "[global]\nmax_active_servers = 0\n\n[rust]\nenabled = false\n",
        )
        .unwrap();
        let partial = load_multi_lsp_config(&home);
        assert_eq!(partial.global.max_active_servers, 1);
        assert_eq!(partial.global.idle_timeout_secs, 600);
        assert!(!partial.rust.enabled);
        assert_eq!(
            partial.root_markers_for(LspLangId::Rust),
            &["Cargo.toml".to_string(), ".git".to_string()]
        );

        let _ = fs::remove_dir_all(&home);
    }

    #[test]
    fn fnv1a_and_jdtls_data_dir_are_deterministic() {
        assert_eq!(fnv1a_64_hex("hello"), "a430d84680aabd0b");
        assert_eq!(fnv1a_64_hex("hello"), fnv1a_64_hex("hello"));
        assert_ne!(fnv1a_64_hex("repo-a"), fnv1a_64_hex("repo-b"));

        let home = make_temp_dir("fnv-data");
        let repo = home.join("workspace/demo");
        fs::create_dir_all(&repo).unwrap();

        let d1 = jdtls_data_dir_for_root(&home, &repo);
        let d2 = jdtls_data_dir_for_root(&home, &repo.join("."));
        assert_eq!(d1, d2);
        assert!(d1.starts_with(home.join("cache/jdtls-data")));

        let _ = fs::remove_dir_all(&home);
    }

    #[test]
    fn resolve_lsp_root_respects_outermost_aggregator_and_worktree_boundary() {
        let root = make_temp_dir("lsp-root");

        // 1. Multi-module Go: go.work at repo root, go.mod inside sub-service
        let go_repo = root.join("go-mono");
        write_dummy_file(&go_repo.join("go.work"), "go 1.22\n");
        write_dummy_file(&go_repo.join("services/auth/go.mod"), "module auth\n");
        let go_file = go_repo.join("services/auth/internal/handler.go");
        write_dummy_file(&go_file, "package internal\n");

        let go_markers = default_markers_for_lang(LspLangId::Go);
        let resolved_go = resolve_lsp_root(&go_file, &[go_repo.clone()], &go_markers);
        assert_eq!(resolved_go, go_repo);

        // 2. Nested worktree must NEVER cross out into host repo's .git / Cargo.toml
        let host_repo = root.join("host");
        write_dummy_file(&host_repo.join("Cargo.toml"), "[package]\nname = \"host\"\n");
        fs::create_dir_all(host_repo.join(".git")).unwrap();

        let nested_wt = host_repo.join(".worktrees/feat-x/subcrate");
        let wt_file = nested_wt.join("src/lib.rs");
        write_dummy_file(&wt_file, "pub fn x() {}\n");

        let rust_markers = default_markers_for_lang(LspLangId::Rust);
        let resolved_wt = resolve_lsp_root(
            &wt_file,
            &[host_repo.clone(), nested_wt.clone()],
            &rust_markers,
        );
        assert_eq!(resolved_wt, nested_wt);

        // Also test when only nested_wt is passed as workspace root
        let resolved_wt_single = resolve_lsp_root(&wt_file, &[nested_wt.clone()], &rust_markers);
        assert_eq!(resolved_wt_single, nested_wt);

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn detects_lombok_and_assembles_jdtls_launch_spec() {
        let sandbox = make_temp_dir("jdtls-spec");
        let arbiter_home = sandbox.join("arbiter_home");
        let repo_root = sandbox.join("java-app");
        let fake_jdk = sandbox.join("jdk21");
        let fake_jdtls = sandbox.join("jdtls/bin/jdtls");
        let m2_lombok = sandbox.join("m2-lombok");

        write_dummy_file(&fake_jdk.join("bin/java"), "#!/bin/sh\necho 21\n");
        write_dummy_file(
            &fake_jdk.join("release"),
            "IMPLEMENTOR=\"Eclipse Adoptium\"\nJAVA_VERSION=\"21.0.5\"\n",
        );
        write_dummy_exec(&fake_jdtls, "#!/bin/sh\nexit 0\n");
        fs::create_dir_all(&repo_root).unwrap();

        // Test m2 version selection and -sources/-javadoc filtering
        write_dummy_file(&m2_lombok.join("1.18.8/lombok-1.18.8.jar"), "old");
        write_dummy_file(&m2_lombok.join("1.18.36/lombok-1.18.36-sources.jar"), "src");
        write_dummy_file(&m2_lombok.join("1.18.36/lombok-1.18.36-javadoc.jar"), "doc");
        let expected_m2_jar = m2_lombok.join("1.18.36/lombok-1.18.36.jar");
        write_dummy_file(&expected_m2_jar, "jar");
        let picked_m2 = detect_lombok_jar_with_m2(&arbiter_home, None, &m2_lombok);
        assert_eq!(picked_m2.as_ref(), Some(&expected_m2_jar));

        // Test managed arbiter_home/tools/lombok/lombok.jar precedence
        let managed_lombok = arbiter_home.join("tools/lombok/lombok.jar");
        write_dummy_file(&managed_lombok, "managed-jar");
        assert_eq!(detect_lombok_jar(&arbiter_home, None), Some(managed_lombok.clone()));

        // Test custom override precedence
        let custom_lombok = sandbox.join("custom-lombok.jar");
        write_dummy_file(&custom_lombok, "custom-jar");
        assert_eq!(
            detect_lombok_jar(&arbiter_home, Some(&custom_lombok)),
            Some(custom_lombok.clone())
        );
        let _ = Duration::from_millis(1);

        let mut cfg = MultiLspConfig::default();
        cfg.java.java_home = Some(fake_jdk.clone());
        cfg.java.jdtls_bin = Some(fake_jdtls.clone());
        cfg.java.lombok_enabled = true;
        cfg.java.shared_index_enabled = true;
        cfg.java.autobuild_enabled = false;
        cfg.java.maven_download_sources = true;

        let spec = LspRegistry::resolve_launch_spec(
            LspLangId::Java,
            &repo_root,
            &arbiter_home,
            &cfg,
        )
        .expect("jdtls launch spec should resolve with fake JDK 21 and fake jdtls");

        assert!(spec.is_java_jdtls);
        assert_eq!(spec.init_timeout_ms, 20_000);
        assert_eq!(spec.command, fake_jdtls);

        let expected_javaagent = format!("--jvm-arg=-javaagent:{}", managed_lombok.display());
        let expected_shared_idx = format!(
            "--jvm-arg=-Djdt.core.sharedIndexLocation={}",
            arbiter_home.join("cache/jdtls-shared-index").display()
        );
        let expected_data = jdtls_data_dir_for_root(&arbiter_home, &repo_root);
        assert!(spec.args.contains(&expected_javaagent));
        assert!(spec.args.contains(&expected_shared_idx));
        let data_idx = spec.args.iter().position(|a| a == "-data").unwrap();
        assert_eq!(
            spec.args.get(data_idx + 1).map(String::as_str),
            Some(expected_data.to_string_lossy().as_ref())
        );

        assert_eq!(
            spec.initialization_options["extendedClientCapabilities"]["classFileContentsSupport"],
            Value::Bool(true)
        );
        assert_eq!(
            spec.initialization_options["settings"]["java"]["autobuild"]["enabled"],
            Value::Bool(false)
        );
        assert_eq!(
            spec.initialization_options["settings"]["java"]["maven"]["downloadSources"],
            Value::Bool(true)
        );
        assert_eq!(
            spec.initialization_options["settings"]["java"]["eclipse"]["downloadSources"],
            Value::Bool(true)
        );
        assert_eq!(
            spec.workspace_configuration["java"]["maven"]["downloadSources"],
            Value::Bool(true)
        );

        // Verify JAVA_HOME env injection
        assert!(
            spec.env
                .iter()
                .any(|(k, v)| k == "JAVA_HOME" && v == &fake_jdk.to_string_lossy().to_string())
        );

        // Also test Custom Java backend error when custom_command is empty
        let mut custom_cfg = cfg.clone();
        custom_cfg.java.backend = JavaBackendKind::Custom;
        custom_cfg.java.custom_command = None;
        assert!(
            LspRegistry::resolve_launch_spec(
                LspLangId::Java,
                &repo_root,
                &arbiter_home,
                &custom_cfg
            )
            .is_err()
        );

        // Test JavaAnalyzer & Custom with explicit executable
        let fake_analyzer = sandbox.join("bin/java-analyzer");
        write_dummy_exec(&fake_analyzer, "#!/bin/sh\nexit 0\n");
        let mut analyzer_cfg = cfg.clone();
        analyzer_cfg.java.backend = JavaBackendKind::JavaAnalyzer;
        analyzer_cfg.java.custom_command = Some(fake_analyzer.to_string_lossy().to_string());
        analyzer_cfg.java.custom_args = vec!["--stdio".to_string()];
        let analyzer_spec = LspRegistry::resolve_launch_spec(
            LspLangId::Java,
            &repo_root,
            &arbiter_home,
            &analyzer_cfg,
        )
        .unwrap();
        assert!(!analyzer_spec.is_java_jdtls);
        assert_eq!(analyzer_spec.init_timeout_ms, 6_000);
        assert_eq!(analyzer_spec.command, fake_analyzer);
        assert_eq!(analyzer_spec.args, vec!["--stdio".to_string()]);

        let _ = fs::remove_dir_all(&sandbox);
    }

    #[test]
    fn parses_config_template_and_probes_all_languages_without_side_effects() {
        let toml_text = r#"
[global]
max_active_servers = 3
idle_timeout_secs = 900
light_index_idle_timeout_secs = 180
unload_light_index_when_lsp_ready = false

[java]
enabled = true
backend = "java_analyzer"
lombok_enabled = false
shared_index_enabled = false
autobuild_enabled = true
maven_download_sources = false
custom_command = "java-analyzer"
custom_args = ["--stdio"]

[typescript]
enabled = true
command = "vtsls"
args = ["--stdio"]
"#;
        let mut parsed: MultiLspConfig = toml::from_str(toml_text).unwrap();
        parsed.normalize();
        assert_eq!(parsed.global.max_active_servers, 3);
        assert_eq!(parsed.global.idle_timeout_secs, 900);
        assert!(!parsed.global.unload_light_index_when_lsp_ready);
        assert_eq!(parsed.java.backend, JavaBackendKind::JavaAnalyzer);
        assert!(!parsed.java.lombok_enabled);
        assert!(parsed.java.autobuild_enabled);
        assert_eq!(parsed.typescript.command.as_deref(), Some("vtsls"));
        assert_eq!(
            parsed.root_markers_for(LspLangId::TypeScript),
            &[
                "tsconfig.json".to_string(),
                "jsconfig.json".to_string(),
                "package.json".to_string(),
                ".git".to_string(),
            ]
        );

        let sandbox = make_temp_dir("probe-all");
        let arbiter_home = sandbox.join("home");
        fs::create_dir_all(&arbiter_home).unwrap();
        let fake_gopls = sandbox.join("bin/gopls");
        write_dummy_exec(&fake_gopls, "#!/bin/sh\nexit 0\n");

        let mut cfg = MultiLspConfig::default();
        cfg.go.command = Some(fake_gopls.to_string_lossy().to_string());
        cfg.rust.enabled = false;

        let statuses = probe_all_lsp_languages(&arbiter_home, &cfg);
        assert_eq!(statuses.len(), LspLangId::all().len());

        let go_status = statuses.iter().find(|s| s.lang_id == LspLangId::Go).unwrap();
        assert!(go_status.enabled);
        assert!(go_status.installed);
        assert_eq!(go_status.resolved_command.as_ref(), Some(&fake_gopls));

        let rust_status = statuses
            .iter()
            .find(|s| s.lang_id == LspLangId::Rust)
            .unwrap();
        assert!(!rust_status.enabled);

        // Probing must not create cache/jdtls-data directories
        assert!(!arbiter_home.join("cache/jdtls-data").exists());
        assert!(!arbiter_home.join("cache/jdtls-shared-index").exists());

        // Outside workspace root falls back to file parent
        let outside = sandbox.join("other/file.go");
        write_dummy_file(&outside, "package main\n");
        let resolved_outside = resolve_lsp_root(
            &outside,
            &[sandbox.join("unrelated-ws")],
            cfg.root_markers_for(LspLangId::Go),
        );
        assert_eq!(resolved_outside, outside.parent().unwrap());

        let _ = fs::remove_dir_all(&sandbox);
    }

    #[test]
    fn resolves_custom_over_managed_over_system_and_detects_install_source() {
        let sandbox = make_temp_dir("priority-order");
        let arbiter_home = sandbox.join("arbiter_home");
        let repo_root = sandbox.join("repo");
        fs::create_dir_all(&repo_root).unwrap();

        let managed_gopls = arbiter_home.join("tools/lsp/go/bin/gopls");
        let custom_gopls = sandbox.join("custom/bin/gopls");
        write_dummy_exec(&managed_gopls, "#!/bin/sh\nexit 0\n");
        write_dummy_exec(&custom_gopls, "#!/bin/sh\nexit 0\n");

        // 1. Auto-detect prefers Arbiter managed dir over any system PATH gopls
        let mut cfg = MultiLspConfig::default();
        let spec_managed =
            LspRegistry::resolve_launch_spec(LspLangId::Go, &repo_root, &arbiter_home, &cfg)
                .expect("managed gopls resolves");
        assert_eq!(spec_managed.command, managed_gopls);
        let path_env = spec_managed
            .env
            .iter()
            .find(|(k, _)| k == "PATH")
            .map(|(_, v)| v.as_str())
            .unwrap_or("");
        assert!(
            path_env.contains(
                &arbiter_home
                    .join("tools/lsp/go/bin")
                    .to_string_lossy()
                    .to_string()
            ),
            "PATH must inject managed bin dirs"
        );

        let probes = probe_all_lsp_languages(&arbiter_home, &cfg);
        let go_probe = probes.iter().find(|p| p.lang_id == LspLangId::Go).unwrap();
        assert!(go_probe.installed);
        assert_eq!(go_probe.resolved_command.as_ref(), Some(&managed_gopls));
        assert_eq!(go_probe.install_source, LspInstallSource::ArbiterManaged);
        assert!(go_probe.can_uninstall);
        assert_eq!(
            go_probe.managed_dir,
            lsp_managed_dir_for_lang(&arbiter_home, LspLangId::Go)
        );
        assert!(!go_probe.install_hint.is_empty());

        // 2. Custom override takes precedence over managed dir
        cfg.go.command = Some(custom_gopls.to_string_lossy().to_string());
        let spec_custom =
            LspRegistry::resolve_launch_spec(LspLangId::Go, &repo_root, &arbiter_home, &cfg)
                .expect("custom gopls resolves");
        assert_eq!(spec_custom.command, custom_gopls);

        let probes_custom = probe_all_lsp_languages(&arbiter_home, &cfg);
        let go_custom = probes_custom
            .iter()
            .find(|p| p.lang_id == LspLangId::Go)
            .unwrap();
        assert_eq!(go_custom.resolved_command.as_ref(), Some(&custom_gopls));
        assert_eq!(go_custom.install_source, LspInstallSource::SystemExternal);
        assert!(!go_custom.can_uninstall);

        // 3. Clearing custom override restores managed priority
        cfg.go.command = None;
        let spec_restored =
            LspRegistry::resolve_launch_spec(LspLangId::Go, &repo_root, &arbiter_home, &cfg)
                .expect("restored managed gopls resolves");
        assert_eq!(spec_restored.command, managed_gopls);

        let _ = fs::remove_dir_all(&sandbox);
    }

    #[test]
    fn probes_lightweight_versions_and_nested_clangd_dir() {
        let sandbox = make_temp_dir("lightweight-versions");
        let arbiter_home = sandbox.join("arbiter_home");
        fs::create_dir_all(&arbiter_home).unwrap();

        // Node-managed TypeScript (vtsls) with package.json
        let vtsls_bin = arbiter_home.join("tools/lsp/node/node_modules/.bin/vtsls");
        write_dummy_exec(&vtsls_bin, "#!/bin/sh\nexit 0\n");
        write_dummy_file(
            &arbiter_home.join("tools/lsp/node/node_modules/@vtsls/language-server/package.json"),
            r#"{"name":"@vtsls/language-server","version":"0.2.6"}"#,
        );

        // Venv-managed Python (basedpyright) with dist-info METADATA
        let py_bin = arbiter_home.join("tools/lsp/python/bin/basedpyright-langserver");
        write_dummy_exec(&py_bin, "#!/bin/sh\nexit 0\n");
        write_dummy_file(
            &arbiter_home.join(
                "tools/lsp/python/lib/python3.12/site-packages/basedpyright-1.22.0.dist-info/METADATA",
            ),
            "Metadata-Version: 2.1\nName: basedpyright\nVersion: 1.22.0\n",
        );

        // Nested clangd/*/bin/clangd
        let clangd_bin = arbiter_home.join("tools/lsp/clangd/clangd_19.1.2/bin/clangd");
        write_dummy_exec(&clangd_bin, "#!/bin/sh\nexit 0\n");

        let probes = probe_all_lsp_languages(&arbiter_home, &MultiLspConfig::default());

        let ts = probes
            .iter()
            .find(|p| p.lang_id == LspLangId::TypeScript)
            .unwrap();
        assert!(ts.installed);
        assert_eq!(ts.resolved_command.as_ref(), Some(&vtsls_bin));
        assert_eq!(ts.install_source, LspInstallSource::ArbiterManaged);
        assert!(ts.can_uninstall);
        assert_eq!(ts.version.as_deref(), Some("0.2.6"));

        let py = probes
            .iter()
            .find(|p| p.lang_id == LspLangId::Python)
            .unwrap();
        assert!(py.installed);
        assert_eq!(py.resolved_command.as_ref(), Some(&py_bin));
        assert_eq!(py.install_source, LspInstallSource::ArbiterManaged);
        assert!(py.can_uninstall);
        assert_eq!(py.version.as_deref(), Some("1.22.0"));

        let cpp = probes.iter().find(|p| p.lang_id == LspLangId::Cpp).unwrap();
        assert!(cpp.installed);
        assert_eq!(cpp.resolved_command.as_ref(), Some(&clangd_bin));
        assert_eq!(cpp.install_source, LspInstallSource::ArbiterManaged);
        assert!(cpp.can_uninstall);

        let _ = fs::remove_dir_all(&sandbox);
    }

    fn create_fake_jdk(dir: &Path, version_str: &str, windows_exe: bool) {
        let bin_rel = if windows_exe {
            "bin/java.exe"
        } else {
            "bin/java"
        };
        write_dummy_file(&dir.join(bin_rel), "#!/bin/sh\necho java\n");
        write_dummy_file(
            &dir.join("release"),
            &format!("IMPLEMENTOR=\"TestJDK\"\nJAVA_VERSION=\"{version_str}\"\n"),
        );
    }

    #[test]
    fn java_runtime_config_defaults_and_toml_roundtrip() {
        let default_cfg = MultiLspConfig::default();
        assert!(default_cfg.java.auto_detect_runtimes);
        assert!(default_cfg.java.runtimes.is_empty());

        let partial: MultiLspConfig = toml::from_str("[java]\nenabled = true\n").unwrap();
        assert!(partial.java.auto_detect_runtimes);
        assert!(partial.java.runtimes.is_empty());

        let mut cfg = MultiLspConfig::default();
        cfg.java.auto_detect_runtimes = false;
        cfg.java.runtimes = vec![
            JavaRuntimeConfig {
                name: "JavaSE-1.8".to_string(),
                path: PathBuf::from("/opt/jdk-8"),
                default: true,
            },
            JavaRuntimeConfig {
                name: "JavaSE-17".to_string(),
                path: PathBuf::from("/opt/jdk-17"),
                default: false,
            },
        ];

        let encoded = toml::to_string_pretty(&cfg).unwrap();
        let decoded: MultiLspConfig = toml::from_str(&encoded).unwrap();
        assert_eq!(decoded.java.auto_detect_runtimes, false);
        assert_eq!(decoded.java.runtimes, cfg.java.runtimes);
    }

    #[test]
    fn resolves_effective_java_runtimes_with_manual_override_single_default_and_toggle() {
        let sandbox = make_temp_dir("java-runtimes-merge");
        let auto_jdk8_dir = sandbox.join("auto-jdk8");
        let manual_jdk8_dir = sandbox.join("manual-jdk8");
        let auto_jdk21_dir = sandbox.join("auto-jdk21");
        let manual_jdk25_dir = sandbox.join("manual-jdk25");
        let invalid_dir = sandbox.join("missing-jdk");

        create_fake_jdk(&auto_jdk8_dir, "1.8.0_422", false);
        create_fake_jdk(&manual_jdk8_dir, "1.8.0_432", true);
        create_fake_jdk(&auto_jdk21_dir, "21.0.5", false);
        create_fake_jdk(&manual_jdk25_dir, "25.0.1", false);

        let canon_manual_8 = fs::canonicalize(&manual_jdk8_dir).unwrap();
        let canon_auto_21 = fs::canonicalize(&auto_jdk21_dir).unwrap();
        let canon_manual_25 = fs::canonicalize(&manual_jdk25_dir).unwrap();

        let detected = vec![
            DetectedJdk {
                home: auto_jdk21_dir.clone(),
                version_str: "21.0.5".to_string(),
                major: 21,
                vendor: None,
                source: "系统".to_string(),
                jdtls_compatible: true,
            },
            DetectedJdk {
                home: auto_jdk8_dir.clone(),
                version_str: "1.8.0_422".to_string(),
                major: 8,
                vendor: None,
                source: "系统".to_string(),
                jdtls_compatible: false,
            },
        ];

        // 1. Manual overrides same-major auto JDK 8, keeps only first manual default
        let mut cfg = JavaLspServerConfig::default();
        cfg.auto_detect_runtimes = true;
        cfg.runtimes = vec![
            JavaRuntimeConfig {
                name: "   ".to_string(), // derives JavaSE-1.8
                path: manual_jdk8_dir.clone(),
                default: true,
            },
            JavaRuntimeConfig {
                name: "JavaSE-25".to_string(),
                path: manual_jdk25_dir.clone(),
                default: true,
            },
            JavaRuntimeConfig {
                name: "JavaSE-11".to_string(),
                path: invalid_dir.clone(),
                default: true,
            },
        ];

        let resolved = resolve_effective_java_runtimes(&cfg, &detected, Some(&detected[0]));
        assert_eq!(resolved.len(), 3);
        // Sorted by major descending: 25, 21, 8
        assert_eq!(resolved[0].major, 25);
        assert_eq!(resolved[0].name, "JavaSE-25");
        assert_eq!(resolved[0].path, canon_manual_25);
        assert!(resolved[0].is_manual);
        assert_eq!(resolved[0].manual_index, Some(1));
        assert!(!resolved[0].default);

        assert_eq!(resolved[1].major, 21);
        assert_eq!(resolved[1].name, "JavaSE-21");
        assert_eq!(resolved[1].path, canon_auto_21);
        assert!(!resolved[1].is_manual);
        assert_eq!(resolved[1].manual_index, None);
        assert!(!resolved[1].default);

        assert_eq!(resolved[2].major, 8);
        assert_eq!(resolved[2].name, "JavaSE-1.8");
        assert_eq!(resolved[2].path, canon_manual_8);
        assert!(resolved[2].is_manual);
        assert_eq!(resolved[2].manual_index, Some(0));
        assert!(resolved[2].default);
        assert_eq!(resolved.iter().filter(|r| r.default).count(), 1);

        // 2. When no manual default is set, falls back to effective_server_jdk
        cfg.runtimes[0].default = false;
        cfg.runtimes[1].default = false;
        let resolved_eff = resolve_effective_java_runtimes(&cfg, &detected, Some(&detected[0]));
        assert_eq!(resolved_eff.iter().filter(|r| r.default).count(), 1);
        assert!(resolved_eff.iter().find(|r| r.major == 21).unwrap().default);

        // 3. When auto_detect_runtimes = false and no effective_server_jdk, highest major becomes default
        cfg.auto_detect_runtimes = false;
        let resolved_manual_only = resolve_effective_java_runtimes(&cfg, &detected, None);
        assert_eq!(resolved_manual_only.len(), 2);
        assert!(resolved_manual_only.iter().all(|r| r.is_manual));
        assert_eq!(resolved_manual_only[0].major, 25);
        assert!(resolved_manual_only[0].default);
        assert!(!resolved_manual_only[1].default);

        let _ = fs::remove_dir_all(&sandbox);
    }

    #[test]
    fn resolve_java_launch_spec_injects_java_configuration_runtimes() {
        let sandbox = make_temp_dir("java-spec-runtimes");
        let arbiter_home = sandbox.join("arbiter_home");
        let repo_root = sandbox.join("java-app");
        let jdk21 = sandbox.join("jdk21");
        let jdk8 = sandbox.join("jdk8");
        let fake_jdtls = sandbox.join("jdtls/bin/jdtls");
        fs::create_dir_all(&repo_root).unwrap();
        create_fake_jdk(&jdk21, "21.0.5", false);
        create_fake_jdk(&jdk8, "1.8.0_422", false);
        write_dummy_exec(&fake_jdtls, "#!/bin/sh\nexit 0\n");

        let mut cfg = MultiLspConfig::default();
        cfg.java.java_home = Some(jdk21.clone());
        cfg.java.jdtls_bin = Some(fake_jdtls.clone());
        cfg.java.auto_detect_runtimes = false;
        cfg.java.runtimes = vec![
            JavaRuntimeConfig {
                name: "JavaSE-1.8".to_string(),
                path: jdk8.clone(),
                default: true,
            },
            JavaRuntimeConfig {
                name: "JavaSE-21".to_string(),
                path: jdk21.clone(),
                default: false,
            },
        ];

        let spec = LspRegistry::resolve_launch_spec(LspLangId::Java, &repo_root, &arbiter_home, &cfg)
            .expect("jdtls launch spec should include runtimes");

        let expected_jdk8 = fs::canonicalize(&jdk8).unwrap();
        let expected_jdk21 = fs::canonicalize(&jdk21).unwrap();
        let runtimes_init = spec.initialization_options["settings"]["java"]["configuration"]
            ["runtimes"]
            .as_array()
            .expect("initialization_options java.configuration.runtimes must be an array");
        let runtimes_ws = spec.workspace_configuration["java"]["configuration"]["runtimes"]
            .as_array()
            .expect("workspace_configuration java.configuration.runtimes must be an array");
        assert_eq!(runtimes_init, runtimes_ws);
        assert_eq!(runtimes_ws.len(), 2);

        assert_eq!(runtimes_ws[0]["name"], json!("JavaSE-21"));
        assert_eq!(
            runtimes_ws[0]["path"],
            json!(expected_jdk21.to_string_lossy())
        );
        assert!(runtimes_ws[0].get("default").is_none());

        assert_eq!(runtimes_ws[1]["name"], json!("JavaSE-1.8"));
        assert_eq!(
            runtimes_ws[1]["path"],
            json!(expected_jdk8.to_string_lossy())
        );
        assert_eq!(runtimes_ws[1]["default"], json!(true));

        let _ = fs::remove_dir_all(&sandbox);
    }

    #[test]
    fn detects_python_venvs_env_vars_and_respects_pyrightconfig() {
        let sandbox = make_temp_dir("python-venv");
        let repo = sandbox.join("py-proj");
        fs::create_dir_all(&repo).unwrap();

        let virtual_env_dir = sandbox.join("ext-venv");
        let conda_dir = sandbox.join("ext-conda");
        write_dummy_file(&virtual_env_dir.join("bin/python3"), "#!/bin/sh\n");
        write_dummy_file(&conda_dir.join("python.exe"), "stub");

        // Fallback order: VIRTUAL_ENV -> CONDA_PREFIX when no local venv exists
        assert_eq!(
            detect_python_interpreter_with_env(&repo, Some(&virtual_env_dir), Some(&conda_dir)),
            Some(virtual_env_dir.join("bin/python3"))
        );
        assert_eq!(
            detect_python_interpreter_with_env(&repo, None, Some(&conda_dir)),
            Some(conda_dir.join("python.exe"))
        );

        // Local env -> venv -> .venv priority order, including Scripts/python.exe
        let env_py = repo.join("env/Scripts/python.exe");
        write_dummy_file(&env_py, "stub");
        assert_eq!(
            detect_python_interpreter_with_env(&repo, Some(&virtual_env_dir), Some(&conda_dir)),
            Some(env_py)
        );

        let venv_py = repo.join("venv/bin/python3");
        write_dummy_file(&venv_py, "#!/bin/sh\n");
        assert_eq!(
            detect_python_interpreter_with_env(&repo, Some(&virtual_env_dir), Some(&conda_dir)),
            Some(venv_py)
        );

        let dot_venv_py = repo.join(".venv/bin/python");
        write_dummy_file(&dot_venv_py, "#!/bin/sh\n");
        assert_eq!(
            detect_python_interpreter_with_env(&repo, Some(&virtual_env_dir), Some(&conda_dir)),
            Some(dot_venv_py.clone())
        );

        // resolve_generic_lang_spec injects workspace_configuration.python.pythonPath
        let arbiter_home = sandbox.join("arbiter_home");
        let fake_pyright = sandbox.join("tools/basedpyright-langserver");
        write_dummy_exec(&fake_pyright, "#!/bin/sh\nexit 0\n");
        let mut lang_cfg = LangLspServerConfig::default();
        lang_cfg.command = Some(fake_pyright.to_string_lossy().to_string());

        let spec_with_venv =
            resolve_generic_lang_spec(LspLangId::Python, &repo, &arbiter_home, &lang_cfg).unwrap();
        assert_eq!(
            spec_with_venv.workspace_configuration,
            json!({
                "python": {
                    "pythonPath": dot_venv_py.to_string_lossy()
                }
            })
        );

        // pyrightconfig.json with venvPath or venv suppresses override
        write_dummy_file(
            &repo.join("pyrightconfig.json"),
            r#"{"venvPath": ".", "venv": ".custom"}"#,
        );
        assert!(pyrightconfig_has_explicit_venv(&repo));
        assert_eq!(
            detect_python_interpreter_with_env(&repo, Some(&virtual_env_dir), Some(&conda_dir)),
            None
        );
        let spec_respecting_cfg =
            resolve_generic_lang_spec(LspLangId::Python, &repo, &arbiter_home, &lang_cfg).unwrap();
        assert_eq!(spec_respecting_cfg.workspace_configuration, json!({}));

        write_dummy_file(&repo.join("pyrightconfig.json"), r#"{"venv": "my-venv"}"#);
        assert!(pyrightconfig_has_explicit_venv(&repo));
        assert_eq!(
            detect_python_interpreter_with_env(&repo, Some(&virtual_env_dir), Some(&conda_dir)),
            None
        );

        // pyrightconfig.json without venvPath/venv does not suppress detection
        write_dummy_file(&repo.join("pyrightconfig.json"), r#"{"typeCheckingMode": "basic"}"#);
        assert!(!pyrightconfig_has_explicit_venv(&repo));
        assert_eq!(
            detect_python_interpreter_with_env(&repo, Some(&virtual_env_dir), Some(&conda_dir)),
            Some(dot_venv_py)
        );

        let _ = fs::remove_dir_all(&sandbox);
    }

    #[test]
    fn enriched_search_dirs_merges_in_priority_order_with_env_probe_fallback() {
        let sandbox = make_temp_dir("enriched-paths");
        let home = sandbox.join("home");
        let prefix_dir = sandbox.join("managed/bin");
        let extra_dir = sandbox.join("shell-extra/bin");
        let probe_dir = sandbox.join("env-probe/bin");
        let nvm_base = sandbox.join("nvm");
        let nvm_bin = nvm_base.join("versions/node/v22.1.0/bin");
        let home_nvm_bin = home.join(".nvm/versions/node/v20.0.0/bin");
        let fnm_bin = home.join(".local/share/fnm/node-versions/v24.0.0/installation/bin");
        let volta_bin = home.join(".volta/bin");
        let cargo_home = sandbox.join("custom-cargo");
        let proc_dir = sandbox.join("proc-path/bin");

        for d in [
            &prefix_dir,
            &extra_dir,
            &probe_dir,
            &nvm_bin,
            &home_nvm_bin,
            &fnm_bin,
            &volta_bin,
            &cargo_home.join("bin"),
            &proc_dir,
        ] {
            fs::create_dir_all(d).unwrap();
        }

        let env_probe_path = home.join(".arbiter/cache/env_probe.json");
        write_dummy_file(
            &env_probe_path,
            &serde_json::json!({
                "search_paths": [&probe_dir, &prefix_dir]
            })
            .to_string(),
        );

        let proc_path = std::env::join_paths([&proc_dir, &extra_dir]).unwrap();

        // 1. extra_paths non-empty overrides env_probe.json fallback
        let dirs_with_extra = collect_enriched_search_dirs(
            std::slice::from_ref(&prefix_dir),
            std::slice::from_ref(&extra_dir),
            &home,
            &env_probe_path,
            Some(&nvm_base),
            Some(&cargo_home),
            Some(&proc_path),
        );
        let idx_prefix = dirs_with_extra.iter().position(|d| d == &prefix_dir).unwrap();
        let idx_extra = dirs_with_extra.iter().position(|d| d == &extra_dir).unwrap();
        let idx_nvm = dirs_with_extra.iter().position(|d| d == &nvm_bin).unwrap();
        let idx_fnm = dirs_with_extra.iter().position(|d| d == &fnm_bin).unwrap();
        let idx_volta = dirs_with_extra.iter().position(|d| d == &volta_bin).unwrap();
        let idx_cargo = dirs_with_extra
            .iter()
            .position(|d| d == &cargo_home.join("bin"))
            .unwrap();
        let idx_proc = dirs_with_extra.iter().position(|d| d == &proc_dir).unwrap();
        assert!(idx_prefix < idx_extra);
        assert!(idx_extra < idx_nvm);
        assert!(idx_nvm < idx_fnm);
        assert!(idx_fnm < idx_volta);
        assert!(idx_volta < idx_cargo);
        assert!(idx_cargo < idx_proc);
        assert!(!dirs_with_extra.contains(&probe_dir));
        // Deduplication: extra_dir was also in proc_path, appears only once
        assert_eq!(
            dirs_with_extra.iter().filter(|d| *d == &extra_dir).count(),
            1
        );

        // 2. When extra_paths is empty, falls back to env_probe.json search_paths
        let dirs_fallback = collect_enriched_search_dirs(
            std::slice::from_ref(&prefix_dir),
            &[],
            &home,
            &env_probe_path,
            Some(&nvm_base),
            Some(&cargo_home),
            Some(&proc_path),
        );
        let idx_p = dirs_fallback.iter().position(|d| d == &prefix_dir).unwrap();
        let idx_probe = dirs_fallback.iter().position(|d| d == &probe_dir).unwrap();
        let idx_nvm_fb = dirs_fallback.iter().position(|d| d == &nvm_bin).unwrap();
        assert!(idx_p < idx_probe);
        assert!(idx_probe < idx_nvm_fb);
        assert_eq!(
            dirs_fallback.iter().filter(|d| *d == &prefix_dir).count(),
            1
        );

        // 3. Corrupted env_probe.json gracefully returns empty fallback
        write_dummy_file(&env_probe_path, "{not-valid-json");
        let dirs_corrupt = collect_enriched_search_dirs(
            &[],
            &[],
            &home,
            &env_probe_path,
            None,
            None,
            None,
        );
        assert!(dirs_corrupt.contains(&PathBuf::from("/usr/bin")));

        let _ = fs::remove_dir_all(&sandbox);
    }

    #[test]
    fn set_extra_search_paths_resolves_executables_and_skips_non_executable_files() {
        static EXTRA_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
        let _guard = EXTRA_LOCK.lock().unwrap();

        let sandbox = make_temp_dir("exec-perm");
        let dir_non_exec = sandbox.join("non-exec");
        let dir_exec = sandbox.join("exec");
        let non_exec_file = dir_non_exec.join("my-custom-lsp-tool");
        let exec_file = dir_exec.join("my-custom-lsp-tool");

        write_dummy_file(&non_exec_file, "#!/bin/sh\nexit 0\n");
        write_dummy_exec(&exec_file, "#!/bin/sh\nexit 0\n");

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mut perms = fs::metadata(&non_exec_file).unwrap().permissions();
            perms.set_mode(0o644);
            fs::set_permissions(&non_exec_file, perms).unwrap();
            assert_eq!(resolve_explicit_executable(&non_exec_file), None);
        }
        assert_eq!(
            resolve_explicit_executable(&exec_file).as_ref(),
            Some(&exec_file)
        );

        set_extra_search_paths(vec![dir_non_exec.clone(), dir_exec.clone()]);
        let resolved = resolve_executable_with_prefix("my-custom-lsp-tool", &[]);
        #[cfg(unix)]
        assert_eq!(resolved.as_ref(), Some(&exec_file));
        #[cfg(not(unix))]
        assert!(resolved.is_some());

        set_extra_search_paths(Vec::new());
        let _ = fs::remove_dir_all(&sandbox);
    }

    #[test]
    fn extracts_rust_analyzer_build_date_and_populates_prereq_summary() {
        assert_eq!(
            extract_rust_analyzer_build_date(
                "rust-analyzer 0.3.2371-standalone (3b14d9f1b9 2025-03-30)"
            )
            .as_deref(),
            Some("2025-03-30")
        );
        assert_eq!(
            extract_rust_analyzer_build_date("rust-analyzer 1.85.0 (4d91de4e4 2025-02-17)")
                .as_deref(),
            Some("2025-02-17")
        );
        assert_eq!(
            extract_rust_analyzer_build_date("rust-analyzer 0.0.0 (2025-03-31)").as_deref(),
            Some("2025-03-31")
        );
        assert_eq!(extract_rust_analyzer_build_date("rust-analyzer 0.3.2000"), None);

        let sandbox = make_temp_dir("prereq-summary");
        let arbiter_home = sandbox.join("home");
        fs::create_dir_all(&arbiter_home).unwrap();
        let probes = probe_all_lsp_languages(&arbiter_home, &MultiLspConfig::default());
        let ts = probes
            .iter()
            .find(|p| p.lang_id == LspLangId::TypeScript)
            .unwrap();
        assert!(
            ts.prereq_summary
                .as_deref()
                .is_some_and(|s| s.contains("npm:") && s.contains("node:"))
        );
        let go = probes.iter().find(|p| p.lang_id == LspLangId::Go).unwrap();
        assert!(
            go.prereq_summary
                .as_deref()
                .is_some_and(|s| s.contains("go:"))
        );
        let _ = fs::remove_dir_all(&sandbox);
    }
}
