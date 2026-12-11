use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{OnceLock, RwLock};
use std::time::{SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use serde_json::Value;

const CTL_PLACEHOLDER: &str = "{{arbiter_ctl}}";
const CLAUDE_HOOK_BUSY_CMD: &str = "{{arbiter_ctl}} notify-state busy";
const CLAUDE_HOOK_IDLE_CMD: &str = "{{arbiter_ctl}} notify-state idle";
const CLAUDE_HOOK_WAITING_CMD: &str = "{{arbiter_ctl}} notify-state waiting-approval";
const GEMINI_HOOK_SESSION_START_CMD: &str = "{{arbiter_ctl}} hook gemini-session-start";
const AGY_PLUGIN_TARGET_SCHEMA_VERSION: u64 = 2;

/// 协同说明注入模式
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum PromptInjectionMode {
    /// 通过命令行参数静默注入（如 --append-system-prompt、-c developer_instructions=...、--read）
    Args,
    /// 通过环境变量静默注入（如 OPENCODE_CONFIG_CONTENT、GOOSE_MOIM_MESSAGE_FILE）
    Env,
    /// 通过会话级临时配置文件注入（配合 session_config）
    SessionConfig,
    /// Antigravity CLI 原生插件钩子静默注入（SessionStart + Stop）
    AgyPlugin,
    /// Cursor Agent 原生 --plugin-dir 会话插件目录静默注入
    CursorPlugin,
    /// 无非侵入式系统提示词接口的 CLI：在首次通过 @派单栏或 send 派单时末尾附带提示
    #[default]
    FirstMessage,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct PromptInjectionConfig {
    #[serde(default)]
    pub mode: PromptInjectionMode,
    #[serde(default)]
    pub flag: Option<String>,
    #[serde(default)]
    pub env_key: Option<String>,
    #[serde(default)]
    pub value_template: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct SessionConfigSpec {
    #[serde(default)]
    pub flag: String,
    #[serde(default)]
    pub env_key: Option<String>,
    #[serde(default = "default_json_format")]
    pub format: String,
    pub template: String,
}

fn default_json_format() -> String {
    "json".to_string()
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ResumeSpec {
    #[serde(default)]
    pub continue_args: Vec<String>,
    #[serde(default)]
    pub resume_id_args: Vec<String>,
    #[serde(default)]
    pub new_session_id_args: Vec<String>,
}

/// 旁聊（Side Chat）单帧直写提交模式（design §4.2.3）
#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum SideChatSubmitMode {
    /// 仅走独立旁聊抽屉（fail-closed 默认：未通过单帧提交白名单绝不直写 PTY）
    #[default]
    DrawerOnly,
    /// 单帧 Bracketed Paste + `\r` 直写主会话（须版本达标且具备专属确认特征）
    SingleFrameBracketedCr,
}

/// 13 款承诺原生 `/btw` 内置 Agent 的旁聊能力档案单条记录
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SideChatProfile {
    /// 原生旁聊命令（13 款均为 `/btw`）
    pub side_chat_command: &'static str,
    /// 实测达标最低 CLI 版本（尚未核验为 None）
    pub side_chat_min_version: Option<&'static str>,
    pub side_chat_max_version_exclusive: Option<&'static str>,
    pub side_chat_submit_mode: SideChatSubmitMode,
    /// 专属 `/btw` 消费确认匹配特征（为空时禁止单帧直写）
    pub side_chat_confirm_patterns: &'static [&'static str],
    /// 无效指令/报错否定特征（命中即视为投递失败）
    pub side_chat_error_patterns: &'static [&'static str],
}

/// 单 Provider 模型列表来源优先级策略
#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ModelSourceMode {
    /// 用户维护条目优先，随后追加自动探测去重结果（默认）
    #[default]
    UserFirstWithProbe,
    /// 仅使用用户配置的模型条目，禁止自动探测
    UserOnly,
}

/// 结构化模型配置条目（支持自定义展示名与可选推理强度档位）
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct ProviderModelEntry {
    /// 真实传入 `--model` 的合法模型 ID
    pub id: String,
    /// 界面友好展示名（缺失时回退展示 `id`）
    #[serde(default)]
    pub label: Option<String>,
    /// 可选推理强度档位（如 `["low", "medium", "high", "xhigh", "max"]`）
    #[serde(default)]
    pub efforts: Vec<String>,
    /// 该模型默认推理强度
    #[serde(default)]
    pub default_effort: Option<String>,
}

impl ProviderModelEntry {
    /// 返回优先展示的界面名称（缺失时回退真实模型 ID）
    pub fn display_label(&self) -> &str {
        self.label
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(self.id.as_str())
    }
}

fn deserialize_provider_models<'de, D>(
    deserializer: D,
) -> std::result::Result<Vec<ProviderModelEntry>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum RawModelItem {
        Id(String),
        Entry(ProviderModelEntry),
    }

    let raw = Vec::<RawModelItem>::deserialize(deserializer)?;
    Ok(raw
        .into_iter()
        .filter_map(|item| match item {
            RawModelItem::Id(s) => {
                let clean = s.trim();
                if clean.is_empty() {
                    None
                } else {
                    Some(ProviderModelEntry {
                        id: clean.to_string(),
                        label: None,
                        efforts: Vec::new(),
                        default_effort: None,
                    })
                }
            }
            RawModelItem::Entry(mut entry) => {
                entry.id = entry.id.trim().to_string();
                if entry.id.is_empty() {
                    None
                } else {
                    entry.label = entry
                        .label
                        .map(|l| l.trim().to_string())
                        .filter(|l| !l.is_empty());
                    entry.efforts = entry
                        .efforts
                        .into_iter()
                        .map(|e| e.trim().to_string())
                        .filter(|e| !e.is_empty())
                        .collect();
                    entry.default_effort = entry
                        .default_effort
                        .map(|e| e.trim().to_string())
                        .filter(|e| !e.is_empty());
                    Some(entry)
                }
            }
        })
        .collect())
}

/// 声明式 CLI Provider 插件定义（对应 ~/.arbiter/providers/*.toml）
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CliProvider {
    pub id: String,
    pub name: String,
    pub bin: String,
    #[serde(default = "default_true")]
    pub enabled: bool,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub default_args: Vec<String>,
    #[serde(default)]
    pub extra_dir_args: Vec<String>,
    #[serde(default)]
    pub version_args: Vec<String>,
    #[serde(default)]
    pub install_cmd: Option<String>,
    #[serde(default)]
    pub upgrade_cmd: Option<String>,
    #[serde(default)]
    pub uninstall_cmd: Option<String>,
    #[serde(default)]
    pub homepage: Option<String>,
    #[serde(default)]
    pub env: HashMap<String, String>,
    #[serde(default)]
    pub required_env: Vec<String>,
    #[serde(default)]
    pub prompt_injection: PromptInjectionConfig,
    #[serde(default)]
    pub session_config: Option<SessionConfigSpec>,
    #[serde(default)]
    pub resume: Option<ResumeSpec>,
    #[serde(default)]
    pub approval_patterns: Vec<String>,
    #[serde(default)]
    pub pre_launch_cmd: Option<String>,
    #[serde(default)]
    pub compact_cmd: Option<String>,
    #[serde(default)]
    pub model_flag: Option<String>,
    #[serde(default)]
    pub effort_flag: Option<String>,
    #[serde(default)]
    pub models_cmd: Option<Vec<String>>,
    #[serde(default)]
    pub models_probe: Option<String>,
    #[serde(default)]
    pub model_source_mode: ModelSourceMode,
    #[serde(default, deserialize_with = "deserialize_provider_models")]
    pub models: Vec<ProviderModelEntry>,
    /// 原生旁聊命令（如 `/btw`）；`Some("")` 表示用户显式关闭，运行期强制独立抽屉
    #[serde(default)]
    pub side_chat_command: Option<String>,
    /// 单帧直写达标最低 CLI 版本（如 `2.1.72`）
    #[serde(default)]
    pub side_chat_min_version: Option<String>,
    /// 某些已验证版本线的排他上限。
    #[serde(default)]
    pub side_chat_max_version_exclusive: Option<String>,
    /// 单帧直写提交模式（默认 `DrawerOnly` fail-closed）
    #[serde(default)]
    pub side_chat_submit_mode: SideChatSubmitMode,
    /// 专属 `/btw` 消费确认匹配特征（为空时禁止单帧直写）
    #[serde(default)]
    pub side_chat_confirm_patterns: Vec<String>,
    /// 无效指令/报错否定特征（如 "Unknown command"）
    #[serde(default)]
    pub side_chat_error_patterns: Vec<String>,
}

/// 判断指定 Provider 是否支持原生 Stop Hook 权威忙闲通知
pub fn provider_has_stop_hook(provider_id: &str) -> bool {
    matches!(provider_id, "agy" | "claude" | "cursor-agent")
}

impl CliProvider {
    /// 是否支持在创建新会话时直接注入预分配的 session UUID
    pub fn has_new_session_id_args(&self) -> bool {
        if let Some(res) = &self.resume {
            !res.new_session_id_args.is_empty()
        } else {
            default_resume_for_bin(&self.bin)
                .is_some_and(|res| !res.new_session_id_args.is_empty())
        }
    }
}

fn default_true() -> bool {
    true
}

/// 工作区上下文与固定提示词配置（用于自动注入名称与模板变量渲染）
#[derive(Debug, Clone, Default)]
pub struct WorkspacePromptContext {
    pub workspace_id: Option<String>,
    pub project_name: String,
    pub workspace_name: String,
    pub is_virtual: bool,
    pub cwd: String,
    pub root_dir: String,
    pub role_label: String,
    pub role_duty: String,
    pub custom_prompt: String,
    pub spec_root: Option<String>,
    pub spec_change: Option<String>,
    pub spec_role: Option<String>,
    pub change_id: Option<String>,
    pub spec_hub_path: Option<String>,
    pub primary_repo: Option<String>,
    pub mounted_repos_summary: Vec<String>,
    pub commit_template: Option<String>,
}

/// 终端启动拼装产物
#[derive(Debug, Clone)]
pub struct LaunchCommand {
    pub terminal_instance_id: Option<uuid::Uuid>,
    pub bin: String,
    pub args: Vec<String>,
    pub env: HashMap<String, String>,
    pub approval_patterns: Vec<String>,
    pub use_first_message_hint: bool,
    pub first_message_prompt: Option<String>,
    pub library_session_context: String,
}

/// 按真实项目归属编译只供当前 Provider 读取的规则和记忆。
pub fn build_library_session_context(provider_id: &str, workspace: &WorkspacePromptContext) -> String {
    use arbiter_library::assets::LibraryAssets;
    use arbiter_library::memory::{DEFAULT_DIGEST_BUDGET, MemoryAudience, MemoryStore, project_key};
    use arbiter_library::{LibraryLayout, PathCtx};

    let root = Path::new(&workspace.root_dir);
    if provider_id == "shell" || !root.is_absolute() || !root.is_dir() {
        return String::new();
    }
    let layout = LibraryLayout::discover();
    if !layout.root().is_dir() {
        return String::new();
    }
    let key = match project_key(root) {
        Ok(key) => key,
        Err(error) => {
            eprintln!("[arbiter-plugin] 解析资源库项目根失败: {error:#}");
            return String::new();
        }
    };
    let mut sections = Vec::new();
    match LibraryAssets::new(layout.clone()).session_rules(&PathCtx::new(root), Some(&key), provider_id) {
        Ok(rules) if !rules.is_empty() => sections.push(format!("[Arbiter 会话规则]\n{rules}")),
        Ok(_) => (),
        Err(error) => eprintln!("[arbiter-plugin] 加载会话规则失败: {error:#}"),
    }
    let audience = MemoryAudience { project_key: Some(&key), agent_id: Some(provider_id) };
    let memory = MemoryStore::new(layout);
    match memory.session_context_enabled(audience.project_key, audience.agent_id) {
        Ok(true) => match memory.compile_memory_digest(audience, DEFAULT_DIGEST_BUDGET) {
            Ok(memory) if !memory.digest.is_empty() => {
                sections.push(format!("[Arbiter 记忆]\n{}", memory.digest));
            }
            Ok(_) => (),
            Err(error) => eprintln!("[arbiter-plugin] 编译记忆摘要失败: {error:#}"),
        },
        Ok(false) => (),
        Err(error) => eprintln!("[arbiter-plugin] 读取会话记忆设置失败: {error:#}"),
    }
    sections.join("\n\n")
}

#[derive(Debug, Deserialize)]
struct PreLaunchOutput {
    #[serde(default)]
    env: HashMap<String, String>,
    #[serde(default)]
    args: Vec<String>,
}

/// 13 款承诺原生 `/btw` 内置 Agent 的旁聊能力档案表（design §4.2.3）
///
/// 仅实测达标的 Provider 填写版本门限与专属回执规则并启用单帧提交。
/// 其余 Provider 保持 `DrawerOnly`，按任务 `3.5` 记录核验结果。
pub fn builtin_side_chat_profiles() -> &'static HashMap<&'static str, SideChatProfile> {
    static PROFILES: OnceLock<HashMap<&'static str, SideChatProfile>> = OnceLock::new();
    PROFILES.get_or_init(|| {
        // 未核验兜底档案：预置 `/btw` 命令，但保持 DrawerOnly 且确认/报错特征为空
        let pending = SideChatProfile {
            side_chat_command: "/btw",
            side_chat_min_version: None,
            side_chat_max_version_exclusive: None,
            side_chat_submit_mode: SideChatSubmitMode::DrawerOnly,
            side_chat_confirm_patterns: &[],
            side_chat_error_patterns: &[],
        };
        let mut profiles = HashMap::new();
        // 基线已验证：claude >= 2.1.72 支持 `/btw` 浮层旁问，单帧直写达标启用
        profiles.insert(
            "claude",
            SideChatProfile {
                side_chat_command: "/btw",
                side_chat_min_version: Some("2.1.72"),
                side_chat_max_version_exclusive: None,
                side_chat_submit_mode: SideChatSubmitMode::SingleFrameBracketedCr,
                // `/btw` 旁问浮层专属消费信号
                side_chat_confirm_patterns: &["Side question", "side question"],
                // 旧版把 `/btw` 当未知 skill/命令拒绝，或按普通文本执行的报错
                side_chat_error_patterns: &["no such skill", "unknown skill", "Unknown command"],
            },
        );
        profiles.insert(
            "grok",
            SideChatProfile {
                side_chat_command: "/btw",
                side_chat_min_version: Some("1.0.106"),
                side_chat_max_version_exclusive: None,
                side_chat_submit_mode: SideChatSubmitMode::SingleFrameBracketedCr,
                // Inline 模式的旁聊面板边框，普通消息与主输入框回显均无此标题。
                side_chat_confirm_patterns: &[r"(?m)^[ \t]*╭─[ \t]+/btw[ \t]"],
                side_chat_error_patterns: &[
                    r"(?i)Unknown\s*command:",
                    r"(?i)Session\s*creation\s*failed:",
                    r"(?i)sending\s*requests\s*too\s*quickly",
                ],
            },
        );
        profiles.insert(
            "qwen",
            SideChatProfile {
                side_chat_command: "/btw",
                side_chat_min_version: Some("0.29.9"),
                side_chat_max_version_exclusive: None,
                side_chat_submit_mode: SideChatSubmitMode::SingleFrameBracketedCr,
                // 普通屏的独立旁聊框。默认 Virtualized History 使用备用屏，仍由运行时门禁拒写。
                side_chat_confirm_patterns: &[r"(?m)^[ \t]*│[ \t]+/btw[ \t]"],
                side_chat_error_patterns: &[r"(?im)^[ \t]*│[ \t]+\(API error:"],
            },
        );
        profiles.insert(
            "kimi",
            SideChatProfile {
                side_chat_command: "/btw",
                side_chat_min_version: Some("1.52.0"),
                // 2.x 是独立发行线，不能沿用旧版 Kimi CLI 的 PTY 核验结果。
                side_chat_max_version_exclusive: Some("2.0.0"),
                side_chat_submit_mode: SideChatSubmitMode::SingleFrameBracketedCr,
                side_chat_confirm_patterns: &[r"(?m)^[ \t]*╭─[ \t]+btw[ \t]+·"],
                side_chat_error_patterns: &[
                    r"(?i)Unknown[ \t]+slash[ \t]+command",
                    r"(?i)Error[ \t]+code:",
                ],
            },
        );
        // test-plan.md 的 PTY 记录中，agy 的回执超时，Cursor 仅有回显。
        // Codex 新会话拒绝 /btw 并留下问题文本，当前 Idle 门禁无法区分该状态。
        // 其余档案须待实测专属消费回执后才可启用单帧提交。
        for id in [
            "agy",
            "codex",
            "opencode",
            "cursor-agent",
            "copilot",
            "kiro",
            "droid",
            "mimo",
            "hermes",
        ] {
            profiles.insert(id, pending.clone());
        }
        profiles
    })
}

/// 确保默认内置 CLI Provider TOML 已释放到 providers 目录，并加载所有 Provider
pub fn ensure_and_load_providers(providers_dir: &Path) -> Result<Vec<CliProvider>> {
    fs::create_dir_all(providers_dir)
        .with_context(|| format!("创建 providers 目录失败: {}", providers_dir.display()))?;

    let mut builtin_defaults: HashMap<String, CliProvider> = HashMap::new();
    for (filename, content) in builtin_provider_files() {
        if let Ok(parsed) = toml::from_str::<CliProvider>(content) {
            builtin_defaults.insert(parsed.id.clone(), parsed);
        }
        let path = providers_dir.join(filename);
        if !path.exists() {
            fs::write(&path, content)
                .with_context(|| format!("写入内置 Provider 配置失败: {}", path.display()))?;
        }
    }

    let mut providers = Vec::new();
    let entries = fs::read_dir(providers_dir)
        .with_context(|| format!("读取 providers 目录失败: {}", providers_dir.display()))?;

    for entry in entries.flatten() {
        let path = entry.path();
        if path.extension().and_then(|s| s.to_str()) != Some("toml") {
            continue;
        }
        let raw = fs::read_to_string(&path)
            .with_context(|| format!("读取 Provider 文件失败: {}", path.display()))?;
        let table: toml::Table = toml::from_str(&raw)
            .with_context(|| format!("解析 Provider TOML 失败: {}", path.display()))?;
        let mut provider: CliProvider = table.clone().try_into()
            .with_context(|| format!("解析 Provider TOML 失败: {}", path.display()))?;
        let has_compact_cmd_key = toml::from_str::<toml::Value>(&raw)
            .ok()
            .is_some_and(|v| v.as_table().is_some_and(|t| t.contains_key("compact_cmd")));
        if provider.id == "shell" && path.file_name().and_then(|s| s.to_str()) == Some("shell.toml")
        {
            let _ = fs::remove_file(&path);
            continue;
        }
        let mut dirty = false;
        if provider.id == "agy"
            && provider
                .session_config
                .as_ref()
                .is_some_and(|sc| sc.flag == "--settings" && sc.template.contains("\"hooks\""))
        {
            provider.session_config = None;
            if let Some(def) = builtin_defaults.get(&provider.id) {
                provider.prompt_injection = def.prompt_injection.clone();
            } else {
                provider.prompt_injection = PromptInjectionConfig {
                    mode: PromptInjectionMode::AgyPlugin,
                    ..Default::default()
                };
            }
            dirty = true;
        }
        if provider.id == "shell"
            && (provider.name.contains("通用兜底") || provider.name.contains("原生交互式"))
        {
            provider.name = "终端 Shell".to_string();
            dirty = true;
        }
        if provider.id == "codex"
            && let Some(res) = provider.resume.as_mut()
            && res.resume_id_args.is_empty()
        {
            res.resume_id_args = vec!["resume".to_string(), "{{session_id}}".to_string()];
            dirty = true;
        }
        if provider.id == "grok"
            && provider.prompt_injection.flag.as_deref() == Some("--append-system-prompt")
        {
            provider.prompt_injection.flag = Some("--rules".to_string());
            dirty = true;
        }
        if provider.id == "grok" && provider.extra_dir_args == ["--add-dir", "{{dir}}"] {
            // Grok ACP 的 session/new 拒绝 --add-dir 转换出的 additionalDirectories。
            provider.extra_dir_args.clear();
            dirty = true;
        }
        if provider.id == "opencode"
            && let Some(res) = provider.resume.as_mut()
            && res.resume_id_args.is_empty()
        {
            res.resume_id_args = vec!["-s".to_string(), "{{session_id}}".to_string()];
            dirty = true;
        }
        if let Some(def) = builtin_defaults.get(&provider.id) {
            if provider.description.trim().is_empty() && !def.description.is_empty() {
                provider.description = def.description.clone();
                dirty = true;
            }
            if provider.install_cmd.is_none() && def.install_cmd.is_some() {
                provider.install_cmd = def.install_cmd.clone();
                dirty = true;
            }
            if provider.upgrade_cmd.is_none() && def.upgrade_cmd.is_some() {
                provider.upgrade_cmd = def.upgrade_cmd.clone();
                dirty = true;
            } else {
                let legacy_upgrade = match provider.id.as_str() {
                    "codex" => Some("brew upgrade --cask codex"),
                    "gemini" => Some("brew upgrade gemini-cli"),
                    "qwen" => Some("brew upgrade qwen-code"),
                    "crush" => Some("brew upgrade charmbracelet/tap/crush"),
                    _ => None,
                };
                if let Some(old) = legacy_upgrade
                    && provider.upgrade_cmd.as_deref().map(str::trim) == Some(old)
                    && def.upgrade_cmd.is_some()
                {
                    provider.upgrade_cmd = def.upgrade_cmd.clone();
                    dirty = true;
                }
            }
            if provider.uninstall_cmd.is_none() && def.uninstall_cmd.is_some() {
                provider.uninstall_cmd = def.uninstall_cmd.clone();
                dirty = true;
            }
            if provider.homepage.is_none() && def.homepage.is_some() {
                provider.homepage = def.homepage.clone();
                dirty = true;
            }
            if provider.resume.is_none() && def.resume.is_some() {
                provider.resume = def.resume.clone();
                dirty = true;
            } else if let (Some(res), Some(def_res)) = (provider.resume.as_mut(), def.resume.as_ref())
                && res.new_session_id_args.is_empty()
                && !def_res.new_session_id_args.is_empty()
            {
                res.new_session_id_args = def_res.new_session_id_args.clone();
                dirty = true;
            }
            if provider.approval_patterns.is_empty() && !def.approval_patterns.is_empty() {
                provider.approval_patterns = def.approval_patterns.clone();
                dirty = true;
            }
            if provider.extra_dir_args.is_empty() && !def.extra_dir_args.is_empty() {
                provider.extra_dir_args = def.extra_dir_args.clone();
                dirty = true;
            }
            if provider.prompt_injection.mode == PromptInjectionMode::FirstMessage
                && def.prompt_injection.mode != PromptInjectionMode::FirstMessage
            {
                provider.prompt_injection = def.prompt_injection.clone();
                dirty = true;
            }
            if provider.session_config.is_none() && def.session_config.is_some() {
                provider.session_config = def.session_config.clone();
                dirty = true;
            }
            if provider.id == "claude"
                && let Some(sc) = provider.session_config.as_mut()
                && merge_claude_user_prompt_submit_hook(&mut sc.template)
            {
                dirty = true;
            }
            if matches!(provider.id.as_str(), "claude" | "gemini")
                && let Some(sc) = provider.session_config.as_mut()
                && migrate_legacy_hook_commands(&mut sc.template)
            {
                dirty = true;
            }
            if provider.model_flag.is_none() && def.model_flag.is_some() {
                provider.model_flag = def.model_flag.clone();
                dirty = true;
            }
            if provider.effort_flag.is_none() && def.effort_flag.is_some() {
                provider.effort_flag = def.effort_flag.clone();
                dirty = true;
            }
            if !has_compact_cmd_key && def.compact_cmd.is_some() {
                provider.compact_cmd = def.compact_cmd.clone();
                dirty = true;
            }
        }
        let declared_side_chat = [
            "side_chat_command",
            "side_chat_min_version",
            "side_chat_max_version_exclusive",
            "side_chat_submit_mode",
            "side_chat_confirm_patterns",
            "side_chat_error_patterns",
        ]
        .iter()
        .any(|key| table.contains_key(*key));
        // 与旧自动落盘的完整 TOML 比较，保留自定义启动配置和旁聊配置。
        let legacy_default_side_chat = declared_side_chat
            && matches!(provider.id.as_str(), "kimi" | "qwen")
            && path.file_stem().and_then(|stem| stem.to_str()) == Some(provider.id.as_str())
            && builtin_defaults.get(&provider.id).is_some_and(|builtin| {
                let mut legacy = builtin.clone();
                legacy.side_chat_command = Some("/btw".to_string());
                toml::Value::try_from(legacy)
                    .is_ok_and(|baseline| baseline.as_table() == Some(&table))
            });
        if (!declared_side_chat || legacy_default_side_chat)
            && let Some(profile) = builtin_side_chat_profiles().get(provider.id.as_str())
        {
            provider.side_chat_command = Some(profile.side_chat_command.to_string());
            provider.side_chat_min_version = profile.side_chat_min_version.map(str::to_string);
            provider.side_chat_max_version_exclusive =
                profile.side_chat_max_version_exclusive.map(str::to_string);
            provider.side_chat_submit_mode = profile.side_chat_submit_mode;
            provider.side_chat_confirm_patterns = profile
                .side_chat_confirm_patterns
                .iter()
                .map(|s| s.to_string())
                .collect();
            provider.side_chat_error_patterns = profile
                .side_chat_error_patterns
                .iter()
                .map(|s| s.to_string())
                .collect();
            dirty = true;
        }
        if dirty {
            let _ = save_provider_toml(providers_dir, &provider);
        }
        providers.push(provider);
    }

    providers.sort_by(|a, b| {
        provider_sort_rank(&a.id)
            .cmp(&provider_sort_rank(&b.id))
            .then_with(|| a.id.cmp(&b.id))
    });
    Ok(providers)
}

fn merge_claude_user_prompt_submit_hook(template: &mut String) -> bool {
    let Ok(mut root) = serde_json::from_str::<Value>(template) else {
        return false;
    };
    let Some(root_obj) = root.as_object_mut() else {
        return false;
    };
    let hooks_val = root_obj
        .entry("hooks")
        .or_insert_with(|| Value::Object(serde_json::Map::new()));
    let Some(hooks_obj) = hooks_val.as_object_mut() else {
        return false;
    };
    if hooks_obj.contains_key("UserPromptSubmit") {
        return false;
    }
    hooks_obj.insert(
        "UserPromptSubmit".to_string(),
        serde_json::json!([{
            "hooks": [{
                "type": "command",
                "command": CLAUDE_HOOK_BUSY_CMD
            }]
        }]),
    );
    let Ok(pretty) = serde_json::to_string_pretty(&root) else {
        return false;
    };
    *template = format!("{pretty}\n");
    true
}

fn migrate_legacy_hook_commands(template: &mut String) -> bool {
    fn visit(val: &mut Value) -> bool {
        let mut changed = false;
        match val {
            Value::Object(map) => {
                if let Some(Value::String(cmd)) = map.get_mut("command") {
                    let replacement = match cmd.as_str() {
                        "arbiter-ctl notify-state busy" => Some(CLAUDE_HOOK_BUSY_CMD),
                        "arbiter-ctl notify-state idle" => Some(CLAUDE_HOOK_IDLE_CMD),
                        "arbiter-ctl notify-state waiting-approval" => {
                            Some(CLAUDE_HOOK_WAITING_CMD)
                        }
                        "arbiter-ctl hook gemini-session-start" => {
                            Some(GEMINI_HOOK_SESSION_START_CMD)
                        }
                        _ => None,
                    };
                    if let Some(next) = replacement {
                        *cmd = next.to_string();
                        changed = true;
                    }
                }
                for (k, v) in map.iter_mut() {
                    if k != "command" && visit(v) {
                        changed = true;
                    }
                }
            }
            Value::Array(arr) => {
                for item in arr.iter_mut() {
                    if visit(item) {
                        changed = true;
                    }
                }
            }
            _ => {}
        }
        changed
    }

    let Ok(mut root) = serde_json::from_str::<Value>(template) else {
        return false;
    };
    if !visit(&mut root) {
        return false;
    }
    let Ok(pretty) = serde_json::to_string_pretty(&root) else {
        return false;
    };
    *template = format!("{pretty}\n");
    true
}

fn provider_sort_rank(id: &str) -> usize {
    const ORDER: &[&str] = &[
        "agy",
        "claude",
        "codex",
        "gemini",
        "opencode",
        "cursor-agent",
        "goose",
        "aider",
        "copilot",
        "droid",
        "amp",
        "crush",
        "kimi",
        "kiro",
        "qwen",
    ];
    if id == "shell" {
        return usize::MAX;
    }
    ORDER.iter().position(|&x| x == id).unwrap_or(ORDER.len())
}

/// 替换工作区固定提示词中的模板变量（{{workspace_name}} / {{project_name}} / {{agent_name}} / {{cwd}} / {{root_dir}}）
pub fn render_workspace_custom_prompt(
    raw: &str,
    agent_name: &str,
    ws_ctx: &WorkspacePromptContext,
) -> Option<String> {
    let custom = raw.trim();
    if custom.is_empty() {
        return None;
    }
    Some(
        custom
            .replace("{{workspace_name}}", &ws_ctx.workspace_name)
            .replace("{{project_name}}", &ws_ctx.project_name)
            .replace("{{agent_name}}", agent_name)
            .replace("{{cwd}}", &ws_ctx.cwd)
            .replace("{{root_dir}}", &ws_ctx.root_dir),
    )
}

/// 渲染工作区自定义提示词模板变量并拼装完整协作说明（含项目/工作区身份、角色职责与上下文注入）
pub fn build_collab_prompt(agent_name: &str, ws_ctx: &WorkspacePromptContext) -> String {
    let role_part = if ws_ctx.role_label.trim().is_empty() {
        String::new()
    } else {
        format!("（角色：{}）", ws_ctx.role_label.trim())
    };
    let mut prompt = format!(
        "你当前在 Arbiter Multi-Agent 协同工作区运行，你的身份是 @{agent_name}{role_part}。"
    );
    if !ws_ctx.role_duty.trim().is_empty() {
        prompt.push('\n');
        prompt.push_str(ws_ctx.role_duty.trim());
    }
    prompt.push_str(
        "\n你可以使用终端命令 `arbiter-ctl` 与工作区内其他终端及看板协同：\n\
         - `arbiter-ctl spec status` 查看当前变更、阶段状态与任务归属\n\
         - `arbiter-ctl spec add \"任务\" [--group \"分组\"]` 新增任务到当前看板/清单\n\
         - `arbiter-ctl spec claim <task-key>` 认领任务（防多终端撞单）\n\
         - `arbiter-ctl spec submit <task-key> \"改动与自测摘要\"` 提交审查\n\
         - `arbiter-ctl spec approve <task-key> \"通过结论\"` 审查通过并自动勾选\n\
         - `arbiter-ctl spec reject <task-key> \"具体修改意见\"` 审查打回并唤醒实现终端\n\
         - `arbiter-ctl spec amend \"需求变更说明\"` 发起需求中途变更并唤醒规划终端增量调整\n\
         - `arbiter-ctl spec reopen <task-key> [\"重开原因\"]` 将已完成任务重开回待办（同步取消勾选 tasks.md）\n\
         - `arbiter-ctl spec validate` 校验当前 OpenSpec 变更规范\n\
         - `arbiter-ctl spec sync-design` 增量更新方案并校验通过后闭合方案与需求基线同步状态\n\
         - `arbiter-ctl peers` / `arbiter-ctl send @<队友> \"消息\"` / `arbiter-ctl broadcast \"消息\"`\n\
         - `arbiter-ctl repo list|add|remove|suggest` 管理 Worktree 挂载子仓",
    );

    if let Some(change) = ws_ctx.spec_change.as_deref().filter(|s| !s.is_empty()) {
        prompt.push_str(&format!("\n\n[当前 Spec 变更上下文]\n- 当前变更: {change}"));
        if let Some(cid) = ws_ctx.change_id.as_deref().filter(|s| !s.is_empty()) {
            prompt.push_str(&format!("\n- 需求单号: {cid}"));
        }
        if let Some(hub_p) = ws_ctx.spec_hub_path.as_deref().filter(|s| !s.is_empty()) {
            prompt.push_str(&format!("\n- 需求总仓路径: {hub_p}"));
        }
        if let Some(root) = ws_ctx.spec_root.as_deref().filter(|s| !s.is_empty()) {
            prompt.push_str(&format!("\n- 规范根目录: {root}"));
        }
        if let Some(srole) = ws_ctx.spec_role.as_deref().filter(|s| !s.is_empty()) {
            prompt.push_str(&format!("\n- 当前分工: {srole}"));
        }
    }

    if !ws_ctx.mounted_repos_summary.is_empty() {
        prompt.push_str("\n\n[当前 Worktree 挂载子仓]");
        for line in &ws_ctx.mounted_repos_summary {
            prompt.push_str(&format!("\n- {line}"));
        }
        let has_spec_hub = ws_ctx.spec_hub_path.as_deref().is_some_and(|s| !s.is_empty());
        let biz_count = ws_ctx
            .mounted_repos_summary
            .iter()
            .filter(|l| !l.contains("[SpecHub]"))
            .count();
        if has_spec_hub && biz_count > 0 {
            let primary_note = ws_ctx
                .primary_repo
                .as_deref()
                .filter(|s| !s.is_empty())
                .map(|p| format!("（当前选定主仓: `{p}`）"))
                .unwrap_or_default();
            if biz_count >= 2 {
                prompt.push_str(&format!(
                    "\n\n[多仓 OpenSpec 分层约定]\n\
                     - 需求总仓 (SpecHub) 仅存放总需求提案 `proposal.md`；严禁将各业务子仓的 `overall-design.md`、`design.md`、`specs/`、`tasks.md` 与 `test-plan.md` 写入需求总仓。\n\
                     - 多子仓模式下，选定主仓{primary_note}的变更目录存放全局端到端技术方案 `overall-design.md`；各业务子仓（含主仓）各自在 `openspec/changes/<slug>[-<change_id>]/` 目录下同步产出 `design.md`、`tasks.md` 与自测计划 `test-plan.md`。\n\
                     - 涉及接口/RPC/MQ/Schema/DDL 等协议变更的增量规范 `specs/`，必须生成并存放在各自涉及的业务子仓内。"
                ));
            } else {
                prompt.push_str(
                    "\n\n[OpenSpec 分层约定]\n\
                     - 需求总仓 (SpecHub) 仅存放总需求提案 `proposal.md`；单子仓不生成 `overall-design.md`。\n\
                     - 业务子仓的 `design.md`、协议增量规范 `specs/`、`tasks.md` 与自测计划 `test-plan.md` 必须存放在该业务子仓自己的 `openspec/changes/<slug>[-<change_id>]/` 目录下。",
                );
            }
        }
    }

    if !ws_ctx.project_name.is_empty() || !ws_ctx.workspace_name.is_empty() {
        let mode_label = if ws_ctx.is_virtual {
            "虚拟工作区（共享根项目目录）"
        } else {
            "独立目录/Worktree 工作区"
        };
        prompt.push_str(&format!(
            "\n\n[当前工作区上下文]\n\
             - 所属项目: {}\n\
             - 当前工作区: {} ({})\n\
             - 工作目录: {}",
            ws_ctx.project_name, ws_ctx.workspace_name, mode_label, ws_ctx.cwd
        ));
        if !ws_ctx.root_dir.is_empty() && ws_ctx.root_dir != ws_ctx.cwd {
            prompt.push_str(&format!(
                "\n- 根项目目录: {}\n\
                 - 未挂载子仓约束: 根项目目录（{}）下所有未挂载子仓天然按绝对路径只读可读，严禁创建 symlink；仅当需修改代码时才调用 `arbiter-ctl repo add <repo>` 挂载（无需上报参考仓）。",
                ws_ctx.root_dir, ws_ctx.root_dir
            ));
        } else if !ws_ctx.is_virtual && !ws_ctx.root_dir.is_empty() {
            prompt.push_str(&format!(
                "\n- 未挂载子仓约束: 根项目目录（{}）下所有未挂载子仓天然按绝对路径只读可读，严禁创建 symlink；仅当需修改代码时才调用 `arbiter-ctl repo add <repo>` 挂载（无需上报参考仓）。",
                ws_ctx.root_dir
            ));
        }
    }

    prompt.push_str(
        "\n\n[Git 提交规范]\n\
         - 执行 `git commit` 时请使用「英文 Conventional 类型前缀 + 中文范围与中文描述」格式（例如 `feat(模块): 新增功能说明`、`fix(模块): 修复问题说明`、`chore(配置): 调整配置`）。",
    );
    if let Some(tpl) = ws_ctx
        .commit_template
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        prompt.push_str(&format!("\n- 当前项目已配置提交模板，请优先遵循：`{tpl}`"));
    }

    if let Some(rendered) =
        render_workspace_custom_prompt(&ws_ctx.custom_prompt, agent_name, ws_ctx)
    {
        prompt.push_str("\n\n[工作区固定提示词]\n");
        prompt.push_str(&rendered);
    }

    prompt
}

fn default_resume_for_bin(bin: &str) -> Option<ResumeSpec> {
    let stem = Path::new(bin.trim())
        .file_stem()
        .and_then(|s| s.to_str())?
        .to_ascii_lowercase();
    match stem.as_str() {
        "claude" => Some(ResumeSpec {
            continue_args: vec!["-c".to_string()],
            resume_id_args: vec!["-r".to_string(), "{{session_id}}".to_string()],
            new_session_id_args: vec!["--session-id".to_string(), "{{session_id}}".to_string()],
        }),
        "grok" => Some(ResumeSpec {
            continue_args: vec!["-c".to_string()],
            resume_id_args: vec!["-r".to_string(), "{{session_id}}".to_string()],
            new_session_id_args: vec!["-s".to_string(), "{{session_id}}".to_string()],
        }),
        "agy" => Some(ResumeSpec {
            continue_args: vec!["-c".to_string()],
            resume_id_args: vec!["-r".to_string(), "{{session_id}}".to_string()],
            new_session_id_args: Vec::new(),
        }),
        "codex" => Some(ResumeSpec {
            continue_args: vec!["resume".to_string(), "--last".to_string()],
            resume_id_args: vec!["resume".to_string(), "{{session_id}}".to_string()],
            new_session_id_args: Vec::new(),
        }),
        "opencode" => Some(ResumeSpec {
            continue_args: vec!["-c".to_string()],
            resume_id_args: vec!["-s".to_string(), "{{session_id}}".to_string()],
            new_session_id_args: Vec::new(),
        }),
        "gemini" => Some(ResumeSpec {
            continue_args: vec!["--resume".to_string(), "latest".to_string()],
            resume_id_args: vec!["--resume".to_string(), "{{session_id}}".to_string()],
            new_session_id_args: Vec::new(),
        }),
        "cursor-agent" | "agent" => Some(ResumeSpec {
            continue_args: vec!["--continue".to_string()],
            resume_id_args: vec!["--resume".to_string(), "{{session_id}}".to_string()],
            new_session_id_args: Vec::new(),
        }),
        "crush" => Some(ResumeSpec {
            continue_args: vec!["-C".to_string()],
            resume_id_args: vec!["-s".to_string(), "{{session_id}}".to_string()],
            new_session_id_args: Vec::new(),
        }),
        _ => None,
    }
}

fn write_file_if_changed(path: &Path, content: &str) -> Result<()> {
    if let Ok(existing) = fs::read_to_string(path)
        && existing == content
    {
        return Ok(());
    }
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    fs::write(path, content).with_context(|| format!("写入配置文件失败: {}", path.display()))
}

fn should_write_agy_bridge_plugin(
    plugin_json_path: &Path,
    current_flavor: arbiter_workspace::AppFlavor,
) -> bool {
    let Ok(raw) = fs::read_to_string(plugin_json_path) else {
        return true;
    };
    let Ok(Value::Object(obj)) = serde_json::from_str::<Value>(&raw) else {
        return true;
    };
    let schema_version = match obj.get("schema_version") {
        None | Some(Value::Null) => 1,
        Some(v) => match v.as_u64() {
            Some(ver) => ver,
            None => return true,
        },
    };
    if schema_version > AGY_PLUGIN_TARGET_SCHEMA_VERSION {
        return false;
    }
    if schema_version < AGY_PLUGIN_TARGET_SCHEMA_VERSION {
        return true;
    }
    let managed_by = obj.get("managed_by_flavor").and_then(|v| v.as_str());
    match current_flavor {
        arbiter_workspace::AppFlavor::Standard => true,
        arbiter_workspace::AppFlavor::Test => managed_by == Some("test"),
    }
}

/// 按需安装 Antigravity CLI 桥接插件（仅当宿主机存在 ~/.gemini 且未禁用同步时写入）
fn ensure_agy_bridge_plugin() -> Result<()> {
    if std::env::var_os("ARBITER_SKIP_HOST_PLUGIN_SYNC").is_some_and(|v| !v.is_empty()) {
        return Ok(());
    }
    let Some(home) = std::env::var_os("HOME").or_else(|| std::env::var_os("USERPROFILE")) else {
        return Ok(());
    };
    let gemini_dir = PathBuf::from(home).join(".gemini");
    if !gemini_dir.is_dir() {
        return Ok(());
    }

    let plugin_dir = gemini_dir.join("config").join("plugins").join("arbiter");
    let plugin_json_path = plugin_dir.join("plugin.json");
    let current_flavor = arbiter_workspace::current_app_flavor();
    if !should_write_agy_bridge_plugin(&plugin_json_path, current_flavor) {
        return Ok(());
    }

    let manifest = format!(
        "{}\n",
        serde_json::to_string_pretty(&serde_json::json!({
            "name": "arbiter",
            "version": "1.0.0",
            "description": "Arbiter Multi-Agent workspace context and lifecycle bridge",
            "schema_version": AGY_PLUGIN_TARGET_SCHEMA_VERSION,
            "managed_by_flavor": arbiter_workspace::app_flavor_id(current_flavor),
        }))?
    );
    #[cfg(target_os = "windows")]
    let (start_cmd, pre_cmd, stop_cmd) = {
        let win_cmd = |sub: &str| {
            format!(
                "if defined ARBITER_WORKSPACE_ID (if defined ARBITER_CTL (\"%ARBITER_CTL%\" hook {sub} || echo {{}}) else (arbiter-ctl hook {sub} || echo {{}})) else (echo {{}})"
            )
        };
        (
            win_cmd("agy-session-start"),
            win_cmd("agy-pre-invocation"),
            win_cmd("agy-stop"),
        )
    };
    #[cfg(not(target_os = "windows"))]
    let (start_cmd, pre_cmd, stop_cmd) = (
        "if [ -n \"$ARBITER_WORKSPACE_ID\" ]; then out=$(\"${ARBITER_CTL:-arbiter-ctl}\" hook agy-session-start 2>/dev/null) && [ -n \"$out\" ] && printf '%s' \"$out\" || printf '{}'; else printf '{}'; fi",
        "if [ -n \"$ARBITER_WORKSPACE_ID\" ]; then out=$(\"${ARBITER_CTL:-arbiter-ctl}\" hook agy-pre-invocation 2>/dev/null) && [ -n \"$out\" ] && printf '%s' \"$out\" || printf '{}'; else printf '{}'; fi",
        "if [ -n \"$ARBITER_WORKSPACE_ID\" ]; then out=$(\"${ARBITER_CTL:-arbiter-ctl}\" hook agy-stop 2>/dev/null) && [ -n \"$out\" ] && printf '%s' \"$out\" || printf '{}'; else printf '{}'; fi",
    );

    let hooks_json = serde_json::to_string_pretty(&serde_json::json!({
        "arbiter": {
            "enabled": true,
            "SessionStart": [{
                "type": "command",
                "command": start_cmd,
                "timeout": 5
            }],
            "PreInvocation": [{
                "type": "command",
                "command": pre_cmd,
                "timeout": 5
            }],
            "Stop": [{
                "type": "command",
                "command": stop_cmd,
                "timeout": 5
            }]
        }
    }))?;

    write_file_if_changed(&plugin_json_path, &manifest)?;
    write_file_if_changed(&plugin_dir.join("hooks.json"), &hooks_json)?;
    Ok(())
}

/// 根据内置 CLI 可执行文件名推断其支持的模型参数名（未明确支持的 CLI 返回 None，避免猜参数）
pub fn default_model_flag_for_bin(bin: &str) -> Option<&'static str> {
    let trimmed = bin.trim();
    if trimmed.is_empty() {
        return None;
    }
    let basename = trimmed.rsplit(['/', '\\']).next().unwrap_or(trimmed);
    let stem = Path::new(basename)
        .file_stem()
        .and_then(|s| s.to_str())?
        .to_ascii_lowercase();
    match stem.as_str() {
        "agy" | "claude" | "codex" | "cursor-agent" | "gemini" | "opencode" | "aider" | "grok" => {
            Some("--model")
        }
        _ => None,
    }
}

/// 根据内置 CLI 可执行文件名推断其支持的推理强度参数格式（未明确支持的 CLI 返回 None）
pub fn default_effort_flag_for_bin(bin: &str) -> Option<&'static str> {
    let trimmed = bin.trim();
    if trimmed.is_empty() {
        return None;
    }
    let basename = trimmed.rsplit(['/', '\\']).next().unwrap_or(trimmed);
    let stem = Path::new(basename)
        .file_stem()
        .and_then(|s| s.to_str())?
        .to_ascii_lowercase();
    match stem.as_str() {
        "agy" | "claude" => Some("--effort"),
        "codex" => Some("-c model_reasoning_effort="),
        _ => None,
    }
}

fn strip_model_args(default_args: &[String], flag: &str) -> Vec<String> {
    let is_model_alias = flag == "--model" || flag == "-m";
    let flag_eq = format!("{flag}=");
    let mut out = Vec::with_capacity(default_args.len());
    let mut i = 0;
    while i < default_args.len() {
        let arg = default_args[i].trim();
        let is_two_token_match =
            arg == flag || (is_model_alias && (arg == "--model" || arg == "-m"));
        if is_two_token_match {
            i += if i + 1 < default_args.len() { 2 } else { 1 };
            continue;
        }
        let is_eq_match = arg.starts_with(&flag_eq)
            || (is_model_alias && (arg.starts_with("--model=") || arg.starts_with("-m=")));
        if is_eq_match {
            i += 1;
            continue;
        }
        out.push(default_args[i].clone());
        i += 1;
    }
    out
}

fn strip_effort_args(default_args: &[String], flag: &str) -> Vec<String> {
    let trimmed = flag.trim();
    if trimmed.is_empty() {
        return default_args.to_vec();
    }
    let mut out = Vec::with_capacity(default_args.len());
    let mut i = 0;
    if let Some((prefix, rhs)) = trimmed
        .split_once(char::is_whitespace)
        .map(|(p, r)| (p.trim(), r.trim()))
        .filter(|(p, r)| !p.is_empty() && r.ends_with('='))
    {
        let merged = format!("{prefix}{rhs}");
        while i < default_args.len() {
            let arg = default_args[i].trim();
            if arg == prefix
                && default_args
                    .get(i + 1)
                    .is_some_and(|next| next.trim().starts_with(rhs))
            {
                i += 2;
                continue;
            }
            if arg.starts_with(&merged) || arg.starts_with(rhs) {
                i += 1;
                continue;
            }
            out.push(default_args[i].clone());
            i += 1;
        }
        return out;
    }

    if let Some(bare_flag) = trimmed.strip_suffix('=') {
        while i < default_args.len() {
            let arg = default_args[i].trim();
            if arg == bare_flag {
                i += if i + 1 < default_args.len() { 2 } else { 1 };
                continue;
            }
            if arg.starts_with(trimmed) {
                i += 1;
                continue;
            }
            out.push(default_args[i].clone());
            i += 1;
        }
        return out;
    }

    let flag_eq = format!("{trimmed}=");
    while i < default_args.len() {
        let arg = default_args[i].trim();
        if arg == trimmed {
            i += if i + 1 < default_args.len() { 2 } else { 1 };
            continue;
        }
        if arg.starts_with(&flag_eq) {
            i += 1;
            continue;
        }
        out.push(default_args[i].clone());
        i += 1;
    }
    out
}

fn push_effort_args(args: &mut Vec<String>, flag: &str, effort: &str) {
    let trimmed = flag.trim();
    if trimmed.is_empty() {
        return;
    }
    if let Some((prefix, rhs)) = trimmed
        .split_once(char::is_whitespace)
        .map(|(p, r)| (p.trim(), r.trim()))
        .filter(|(p, r)| !p.is_empty() && r.ends_with('='))
    {
        args.push(prefix.to_string());
        args.push(format!("{rhs}{effort}"));
    } else if trimmed.ends_with('=') {
        args.push(format!("{trimmed}{effort}"));
    } else {
        args.push(trimmed.to_string());
        args.push(effort.to_string());
    }
}

/// 根据 Provider 插件构建最终 PTY 启动参数与临时配置文件
pub fn build_launch_command(
    provider: &CliProvider,
    agent_name: &str,
    extra_dirs: &[PathBuf],
    session_tmp_dir: &Path,
    resume_continue: bool,
    resume_session_id: Option<&str>,
    new_session_id: Option<&str>,
    ws_ctx: &WorkspacePromptContext,
) -> Result<LaunchCommand> {
    build_launch_command_with_model_and_effort(
        provider,
        agent_name,
        extra_dirs,
        session_tmp_dir,
        resume_continue,
        resume_session_id,
        new_session_id,
        ws_ctx,
        None,
        None,
    )
}

/// 根据 Provider 插件与可选模型覆写构建最终 PTY 启动参数与临时配置文件
#[allow(clippy::too_many_arguments)]
pub fn build_launch_command_with_model(
    provider: &CliProvider,
    agent_name: &str,
    extra_dirs: &[PathBuf],
    session_tmp_dir: &Path,
    resume_continue: bool,
    resume_session_id: Option<&str>,
    new_session_id: Option<&str>,
    ws_ctx: &WorkspacePromptContext,
    model_override: Option<&str>,
) -> Result<LaunchCommand> {
    build_launch_command_with_model_and_effort(
        provider,
        agent_name,
        extra_dirs,
        session_tmp_dir,
        resume_continue,
        resume_session_id,
        new_session_id,
        ws_ctx,
        model_override,
        None,
    )
}

/// 根据 Provider 插件、可选模型与推理强度覆写构建最终 PTY 启动参数与临时配置文件
#[allow(clippy::too_many_arguments)]
pub fn build_launch_command_with_model_and_effort(
    provider: &CliProvider,
    agent_name: &str,
    extra_dirs: &[PathBuf],
    session_tmp_dir: &Path,
    resume_continue: bool,
    resume_session_id: Option<&str>,
    new_session_id: Option<&str>,
    ws_ctx: &WorkspacePromptContext,
    model_override: Option<&str>,
    effort_override: Option<&str>,
) -> Result<LaunchCommand> {
    let clean_model = model_override.map(str::trim).filter(|s| !s.is_empty());
    let effective_model_flag = if provider.id == "shell" {
        None
    } else {
        provider
            .model_flag
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .or_else(|| default_model_flag_for_bin(&provider.bin))
    };
    let clean_effort = effort_override.map(str::trim).filter(|s| !s.is_empty());
    let effective_effort_flag = if provider.id == "shell" {
        None
    } else {
        provider
            .effort_flag
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .or_else(|| default_effort_flag_for_bin(&provider.bin))
    };

    let mut args = provider.default_args.clone();
    if let (Some(model), Some(flag)) = (clean_model, effective_model_flag) {
        args = strip_model_args(&args, flag);
        args.push(flag.to_string());
        args.push(model.to_string());
    }
    if let (Some(effort), Some(flag)) = (clean_effort, effective_effort_flag) {
        args = strip_effort_args(&args, flag);
        push_effort_args(&mut args, flag, effort);
    }
    let mut env = provider.env.clone();
    env.insert("ARBITER_PROVIDER_ID".to_owned(), provider.id.clone());
    if Path::new(&ws_ctx.root_dir).is_absolute() {
        env.insert("ARBITER_PROJECT_ROOT".into(), ws_ctx.root_dir.clone());
    }

    if !ws_ctx.project_name.is_empty() {
        env.insert(
            "ARBITER_PROJECT_NAME".to_string(),
            ws_ctx.project_name.clone(),
        );
    }
    if !ws_ctx.workspace_name.is_empty() {
        env.insert(
            "ARBITER_WORKSPACE_NAME".to_string(),
            ws_ctx.workspace_name.clone(),
        );
    }

    let effective_resume = provider
        .resume
        .clone()
        .or_else(|| default_resume_for_bin(&provider.bin));
    let clean_sid = resume_session_id.map(str::trim).filter(|s| !s.is_empty());
    let clean_new_sid = new_session_id.map(str::trim).filter(|s| !s.is_empty());
    if let Some(res) = &effective_resume {
        if let Some(sid) = clean_sid {
            if !res.resume_id_args.is_empty() {
                for tpl in &res.resume_id_args {
                    args.push(tpl.replace("{{session_id}}", sid));
                }
            } else if resume_continue {
                args.extend(res.continue_args.iter().cloned());
            }
        } else if resume_continue {
            args.extend(res.continue_args.iter().cloned());
        } else if let Some(nsid) = clean_new_sid
            && !res.new_session_id_args.is_empty()
        {
            for tpl in &res.new_session_id_args {
                args.push(tpl.replace("{{session_id}}", nsid));
            }
        }
    }

    if !provider.extra_dir_args.is_empty() {
        for dir in extra_dirs {
            let dir_str = dir.to_string_lossy();
            for tpl in &provider.extra_dir_args {
                args.push(tpl.replace("{{dir}}", &dir_str));
            }
        }
    }

    let mut collab_prompt = build_collab_prompt(agent_name, ws_ctx);
    let library_session_context = build_library_session_context(&provider.id, ws_ctx);
    if !library_session_context.is_empty() {
        collab_prompt.push_str("\n\n");
        collab_prompt.push_str(&library_session_context);
    }
    let prompt_json = serde_json::to_string(&collab_prompt)?;
    let prompt_json_inner = &prompt_json[1..prompt_json.len().saturating_sub(1)];

    let mut prompt_file_str = String::new();
    if provider.id != "shell" {
        fs::create_dir_all(session_tmp_dir)?;
        let prompt_file = session_tmp_dir.join(format!("prompt-{agent_name}.md"));
        fs::write(&prompt_file, &collab_prompt)
            .with_context(|| format!("写入会话提示词文件失败: {}", prompt_file.display()))?;
        prompt_file_str = prompt_file.to_string_lossy().to_string();
        env.insert("ARBITER_PROMPT_FILE".to_string(), prompt_file_str.clone());
    }

    let render_value = |tpl_opt: Option<&str>| -> Result<String> {
        let Some(tpl) = tpl_opt else {
            return Ok(collab_prompt.clone());
        };
        let mut out = tpl
            .replace("{{prompt}}", &collab_prompt)
            .replace("{{prompt_json}}", &prompt_json)
            .replace("{{prompt_file}}", &prompt_file_str);
        if out.contains("{{prompt_file_json}}") {
            let file_json = serde_json::to_string(&prompt_file_str)?;
            out = out.replace("{{prompt_file_json}}", &file_json);
        }
        if out.contains("{{instructions_dir}}") {
            let inst_dir =
                session_tmp_dir.join(format!("instructions-{}-{agent_name}", provider.id));
            fs::create_dir_all(&inst_dir)?;
            fs::write(inst_dir.join("AGENTS.md"), &collab_prompt)?;
            out = out.replace("{{instructions_dir}}", &inst_dir.to_string_lossy());
        }
        Ok(out)
    };

    if provider.id != "shell" {
        match provider.prompt_injection.mode {
            PromptInjectionMode::Args => {
                if let Some(flag) = provider
                    .prompt_injection
                    .flag
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                {
                    let val = render_value(provider.prompt_injection.value_template.as_deref())?;
                    args.push(flag.to_string());
                    args.push(val);
                }
            }
            PromptInjectionMode::Env => {
                if let Some(key) = provider
                    .prompt_injection
                    .env_key
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                {
                    let val = render_value(provider.prompt_injection.value_template.as_deref())?;
                    env.insert(key.to_string(), val);
                }
            }
            PromptInjectionMode::AgyPlugin => {
                let _ = ensure_agy_bridge_plugin();
            }
            PromptInjectionMode::CursorPlugin => {
                let plugin_dir = session_tmp_dir.join(format!("cursor-plugin-{agent_name}"));
                let manifest = r#"{
  "name": "arbiter-workspace",
  "version": "1.0.0",
  "description": "Arbiter Multi-Agent workspace context and collaboration rules",
  "rules": "./rules",
  "hooks": "./hooks/hooks.json"
}
"#;
                let rule_md = format!(
                    "---\ndescription: Arbiter workspace context and multi-agent collaboration instructions\nglobs: *\nalwaysApply: true\n---\n\n{collab_prompt}\n"
                );
                #[cfg(target_os = "windows")]
                let (before_submit_cmd, stop_cmd) = {
                    let win_cmd = |sub: &str| {
                        format!(
                            "if defined ARBITER_WORKSPACE_ID (if defined ARBITER_CTL (\"%ARBITER_CTL%\" hook {sub}) else (arbiter-ctl hook {sub})) else (echo {{}})"
                        )
                    };
                    (win_cmd("cursor-before-submit"), win_cmd("cursor-stop"))
                };
                #[cfg(not(target_os = "windows"))]
                let (before_submit_cmd, stop_cmd) = (
                    "if [ -n \"$ARBITER_WORKSPACE_ID\" ]; then out=$(\"${ARBITER_CTL:-arbiter-ctl}\" hook cursor-before-submit 2>/dev/null) && [ -n \"$out\" ] && printf '%s' \"$out\" || printf '{}'; else printf '{}'; fi",
                    "if [ -n \"$ARBITER_WORKSPACE_ID\" ]; then out=$(\"${ARBITER_CTL:-arbiter-ctl}\" hook cursor-stop 2>/dev/null) && [ -n \"$out\" ] && printf '%s' \"$out\" || printf '{}'; else printf '{}'; fi",
                );
                let hooks_json = serde_json::to_string_pretty(&serde_json::json!({
                    "version": 1,
                    "hooks": {
                        "beforeSubmitPrompt": [{ "command": before_submit_cmd }],
                        "stop": [{ "command": stop_cmd }]
                    }
                }))?;

                write_file_if_changed(
                    &plugin_dir.join(".cursor-plugin").join("plugin.json"),
                    manifest,
                )?;
                write_file_if_changed(
                    &plugin_dir.join("rules").join("arbiter-workspace.mdc"),
                    &rule_md,
                )?;
                write_file_if_changed(&plugin_dir.join("hooks").join("hooks.json"), &hooks_json)?;
                args.push("--plugin-dir".to_string());
                args.push(plugin_dir.to_string_lossy().to_string());
            }
            PromptInjectionMode::SessionConfig | PromptInjectionMode::FirstMessage => {}
        }
    }

    if let Some(sc) = &provider.session_config {
        fs::create_dir_all(session_tmp_dir)?;
        let ext = if sc.format == "json" { "json" } else { "toml" };
        let cfg_path = session_tmp_dir.join(format!("{}-{agent_name}.{ext}", provider.id));
        #[cfg(not(target_os = "windows"))]
        let ctl_cmd = r#"\"${ARBITER_CTL:-arbiter-ctl}\""#;
        #[cfg(target_os = "windows")]
        let ctl_cmd = "arbiter-ctl";
        let rendered = sc
            .template
            .replace(CTL_PLACEHOLDER, ctl_cmd)
            .replace("{{agent_name}}", agent_name)
            .replace("{{collab_prompt}}", prompt_json_inner);
        fs::write(&cfg_path, rendered)
            .with_context(|| format!("写入会话级临时配置失败: {}", cfg_path.display()))?;
        let cfg_path_str = cfg_path.to_string_lossy().to_string();
        if !sc.flag.trim().is_empty() {
            args.push(sc.flag.clone());
            args.push(cfg_path_str.clone());
        }
        if let Some(key) = sc
            .env_key
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            env.insert(key.to_string(), cfg_path_str);
        }
    }

    if let Some(cmd_str) = &provider.pre_launch_cmd
        && !cmd_str.trim().is_empty()
    {
        let out = run_pre_launch(cmd_str)?;
        env.extend(out.env);
        args.extend(out.args);
    }

    let terminal_instance_id = match configure_gateway_launch(
        provider,
        agent_name,
        ws_ctx,
        clean_sid.or(clean_new_sid),
        clean_model,
        &mut args,
        &mut env,
    ) {
        Ok(instance_id) => instance_id,
        Err(error) => {
            eprintln!("arbiter: 会话网关暂不可用，使用原生直连：{error:#}");
            None
        }
    };

    let use_first_message_hint = provider.id != "shell"
        && provider.prompt_injection.mode == PromptInjectionMode::FirstMessage;
    Ok(LaunchCommand {
        terminal_instance_id,
        bin: provider.bin.clone(),
        args,
        env,
        approval_patterns: provider.approval_patterns.clone(),
        use_first_message_hint,
        first_message_prompt: use_first_message_hint.then_some(collab_prompt),
        library_session_context,
    })
}


pub const GATEWAY_MODEL_PROVIDERS: &[&str] = &["claude", "codex", "opencode"];

pub fn default_gateway_node<'a>(
    config: &'a arbiter_gateway::GatewayConfig,
    provider_id: &str,
) -> Option<&'a arbiter_gateway::ProviderNodeConfig> {
    config
        .nodes
        .iter()
        .find(|node| node.enabled && node.provider_id == provider_id)
}

fn configure_gateway_launch(
    provider: &CliProvider,
    agent_name: &str,
    workspace: &WorkspacePromptContext,
    session_id: Option<&str>,
    model_override: Option<&str>,
    args: &mut Vec<String>,
    env: &mut HashMap<String, String>,
) -> Result<Option<uuid::Uuid>> {
    use arbiter_gateway::{GatewayConfig, GatewayControl, Scope, TokenPrincipal};

    if !GATEWAY_MODEL_PROVIDERS.contains(&provider.id.as_str()) {
        return Ok(None);
    }
    let Some(workspace_id) = workspace
        .workspace_id
        .as_deref()
        .filter(|id| uuid::Uuid::parse_str(id).is_ok())
    else {
        return Ok(None);
    };
    let home = arbiter_workspace::arbiter_home();
    let config = GatewayConfig::load(&home)?;
    let explicit =
        model_override.map(|model| model.strip_prefix("arbiter_gateway/").unwrap_or(model));
    let enabled_nodes = || config.nodes.iter().filter(|node| node.enabled);
    let model = if let Some(model) = explicit {
        let available = enabled_nodes().any(|node| {
            node.model == model
                || config
                    .groups
                    .iter()
                    .any(|group| group.id == model && group.nodes.contains(&node.id))
        });
        if !available {
            return Ok(None);
        }
        model
    } else if let Some(node) = default_gateway_node(&config, &provider.id) {
        node.model.as_str()
    } else {
        return Ok(None);
    };
    let mut opencode = if provider.id == "opencode" {
        let inline = env
            .get("OPENCODE_CONFIG_CONTENT")
            .map(|value| serde_json::from_str::<serde_json::Value>(value))
            .transpose()?;
        let value = inline.unwrap_or_else(|| serde_json::json!({}));
        anyhow::ensure!(
            value.is_object()
                && value
                    .get("provider")
                    .is_none_or(serde_json::Value::is_object),
            "OpenCode 内联配置必须为对象"
        );
        Some(value)
    } else {
        None
    };
    let gateway = GatewayControl::start_local(&home)?;
    let project = arbiter_library::memory::project_key(Path::new(&workspace.root_dir)).ok();
    let terminal_instance_id = uuid::Uuid::new_v4();
    let launch_id = terminal_instance_id.to_string();
    let identity = session_id.unwrap_or(&launch_id);
    let token = gateway.scoped_token(TokenPrincipal {
        principal_id: format!("pty-{workspace_id}/{}/{identity}", provider.id),
        scopes: vec![Scope::ModelInvoke],
        bound_agent: Some(agent_name.to_owned()),
        bound_project: project,
        workspace_id: Some(workspace_id.to_owned()),
        terminal_instance_id: Some(terminal_instance_id),
        allowed_mcp_servers: Vec::new(),
        allow_memory_global_write: false,
    })?;
    let endpoint = format!("http://127.0.0.1:{}", gateway.metadata().port);
    let mut selected_model = model.to_owned();
    match provider.id.as_str() {
        "claude" => {
            env.insert("ANTHROPIC_BASE_URL".into(), endpoint);
            env.insert(
                "ANTHROPIC_AUTH_TOKEN".into(),
                token.expose_secret().to_owned(),
            );
            env.insert("ANTHROPIC_API_KEY".into(), String::new());
        }
        "codex" => {
            env.insert(
                "ARBITER_GATEWAY_MODEL_TOKEN".into(),
                token.expose_secret().to_owned(),
            );
            let settings = [
                "-c".into(),
                "model_provider=\"arbiter_gateway\"".into(),
                "-c".into(),
                format!("model_providers.arbiter_gateway.base_url=\"{endpoint}/v1\""),
                "-c".into(),
                "model_providers.arbiter_gateway.name=\"Arbiter Gateway\"".into(),
                "-c".into(),
                "model_providers.arbiter_gateway.env_key=\"ARBITER_GATEWAY_MODEL_TOKEN\"".into(),
                "-c".into(),
                "model_providers.arbiter_gateway.wire_api=\"responses\"".into(),
            ];
            // 模型提供器参数必须作为顶层选项，由恢复子命令继续处理随后参数。
            args.splice(0..0, settings);
        }
        "opencode" => {
            let inline = opencode.as_mut().expect("OpenCode inline configuration");
            inline["provider"]["arbiter_gateway"] = serde_json::json!({
                "name":"Arbiter Gateway",
                "npm":"@ai-sdk/openai-compatible",
                "options":{
                    "baseURL":format!("{endpoint}/v1"),
                    "apiKey":"{env:ARBITER_GATEWAY_MODEL_TOKEN}"
                },
                "models":{ (model): {"name":model} }
            });
            selected_model = format!("arbiter_gateway/{model}");
            inline["model"] = serde_json::json!(selected_model);
            env.insert(
                "OPENCODE_CONFIG_CONTENT".into(),
                serde_json::to_string(inline)?,
            );
            env.insert(
                "ARBITER_GATEWAY_MODEL_TOKEN".into(),
                token.expose_secret().to_owned(),
            );
        }
        _ => unreachable!("validated gateway provider"),
    }
    if let Some(flag) = provider
        .model_flag
        .as_deref()
        .or_else(|| default_model_flag_for_bin(&provider.bin))
    {
        *args = strip_model_args(args, flag);
        args.splice(0..0, [flag.to_owned(), selected_model]);
    }
    Ok(Some(terminal_instance_id))
}

fn shell_quote_arg(s: &str) -> String {
    #[cfg(target_os = "windows")]
    {
        if !s.is_empty()
            && !s.chars().any(|c| {
                c.is_whitespace() || matches!(c, '&' | '|' | '<' | '>' | '^' | '"' | '(' | ')')
            })
        {
            return s.to_string();
        }
        format!("\"{}\"", s.replace('"', "\\\""))
    }
    #[cfg(not(target_os = "windows"))]
    {
        if !s.is_empty()
            && s.chars().all(|c| {
                c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | '/' | ':' | '@' | '+' | '-')
            })
        {
            return s.to_string();
        }
        format!("'{}'", s.replace('\'', "'\\''"))
    }
}

/// 生成可在系统原生终端直接执行的「进入目录 + 恢复指定会话 ID」一键命令
pub fn build_terminal_resume_shell_cmd(
    provider: &CliProvider,
    cwd: &Path,
    extra_dirs: &[PathBuf],
    session_id: &str,
) -> String {
    let mut parts: Vec<String> = Vec::new();
    parts.push(shell_quote_arg(provider.bin.trim()));
    for a in &provider.default_args {
        parts.push(shell_quote_arg(a));
    }

    let mut extra_args: Vec<String> = Vec::new();
    if !provider.extra_dir_args.is_empty() {
        for dir in extra_dirs {
            let dir_str = dir.to_string_lossy();
            for tpl in &provider.extra_dir_args {
                extra_args.push(tpl.replace("{{dir}}", &dir_str));
            }
        }
    }

    let effective_resume = provider
        .resume
        .clone()
        .or_else(|| default_resume_for_bin(&provider.bin));
    let clean_sid = session_id.trim();
    let mut resume_args: Vec<String> = Vec::new();
    if let Some(res) = effective_resume {
        if !clean_sid.is_empty() && !res.resume_id_args.is_empty() {
            for tpl in res.resume_id_args {
                resume_args.push(tpl.replace("{{session_id}}", clean_sid));
            }
        } else if !res.continue_args.is_empty() {
            resume_args.extend(res.continue_args);
        }
    }

    // 兼容 `codex resume [OPTIONS] <SESSION_ID>` 这类子命令前置结构
    if let Some(first) = resume_args.first()
        && !first.starts_with('-')
    {
        parts.push(shell_quote_arg(first));
        for a in extra_args {
            parts.push(shell_quote_arg(&a));
        }
        for a in resume_args.into_iter().skip(1) {
            parts.push(shell_quote_arg(&a));
        }
    } else {
        for a in extra_args {
            parts.push(shell_quote_arg(&a));
        }
        for a in resume_args {
            parts.push(shell_quote_arg(&a));
        }
    }

    let cwd_quoted = shell_quote_arg(&cwd.to_string_lossy());
    #[cfg(target_os = "windows")]
    {
        format!("cd /d {cwd_quoted} && {}", parts.join(" "))
    }
    #[cfg(not(target_os = "windows"))]
    {
        format!("cd {cwd_quoted} && {}", parts.join(" "))
    }
}

fn run_pre_launch(cmd_str: &str) -> Result<PreLaunchOutput> {
    #[cfg(target_os = "windows")]
    let output = Command::new("cmd").args(["/C", cmd_str]).output()?;
    #[cfg(not(target_os = "windows"))]
    let output = Command::new("sh").args(["-c", cmd_str]).output()?;

    if !output.status.success() {
        let err = String::from_utf8_lossy(&output.stderr);
        anyhow::bail!("pre_launch_cmd 执行失败 ({cmd_str}): {}", err.trim());
    }
    let parsed: PreLaunchOutput = serde_json::from_slice(&output.stdout)
        .with_context(|| format!("解析 pre_launch_cmd 输出 JSON 失败: {cmd_str}"))?;
    Ok(parsed)
}

fn builtin_provider_files() -> Vec<(&'static str, &'static str)> {
    static CLAUDE_TOML: OnceLock<String> = OnceLock::new();
    static GEMINI_TOML: OnceLock<String> = OnceLock::new();
    let claude_toml = CLAUDE_TOML
        .get_or_init(|| {
            r#"id = "claude"
name = "Claude Code"
bin = "claude"
description = "Anthropic 官方终端编码 Agent"
extra_dir_args = ["--add-dir", "{{dir}}"]
install_cmd = "curl -fsSL https://claude.ai/install.sh | bash"
upgrade_cmd = "claude update"
uninstall_cmd = "npm uninstall -g @anthropic-ai/claude-code 2>/dev/null; rm -f \"$HOME/.local/bin/claude\""
model_flag = "--model"
effort_flag = "--effort"
compact_cmd = "/compact"

[prompt_injection]
mode = "args"
flag = "--append-system-prompt"

[resume]
continue_args = ["-c"]
resume_id_args = ["-r", "{{session_id}}"]
new_session_id_args = ["--session-id", "{{session_id}}"]

[session_config]
flag = "--settings"
format = "json"
template = '''
{
  "hooks": {
    "UserPromptSubmit": [{"hooks": [{"type": "command", "command": "__CLAUDE_HOOK_BUSY_CMD__"}]}],
    "Stop": [{"hooks": [{"type": "command", "command": "__CLAUDE_HOOK_IDLE_CMD__"}]}],
    "Notification": [{"hooks": [{"type": "command", "command": "__CLAUDE_HOOK_WAITING_CMD__"}]}]
  }
}
'''

approval_patterns = ["Allow .*\\?", "Yes, allow"]
"#
            .replace("__CLAUDE_HOOK_BUSY_CMD__", CLAUDE_HOOK_BUSY_CMD)
            .replace("__CLAUDE_HOOK_IDLE_CMD__", CLAUDE_HOOK_IDLE_CMD)
            .replace("__CLAUDE_HOOK_WAITING_CMD__", CLAUDE_HOOK_WAITING_CMD)
        })
        .as_str();
    let gemini_toml = GEMINI_TOML
        .get_or_init(|| {
            r#"id = "gemini"
name = "Gemini CLI"
bin = "gemini"
description = "Google 开源终端 AI Agent"
install_cmd = "brew install gemini-cli"
upgrade_cmd = "brew list --formula gemini-cli >/dev/null 2>&1 && brew upgrade gemini-cli || npm install -g @google/gemini-cli@latest"
uninstall_cmd = "brew uninstall gemini-cli 2>/dev/null || npm uninstall -g @google/gemini-cli"
model_flag = "--model"

[prompt_injection]
mode = "session_config"

[session_config]
env_key = "GEMINI_CLI_SYSTEM_SETTINGS_PATH"
format = "json"
template = '''
{
  "hooks": {
    "SessionStart": [
      {
        "matcher": "*",
        "hooks": [
          {
            "name": "arbiter-context",
            "type": "command",
            "command": "__GEMINI_HOOK_SESSION_START_CMD__",
            "timeout": 5000
          }
        ]
      }
    ]
  }
}
'''

[resume]
continue_args = ["--resume", "latest"]
resume_id_args = ["--resume", "{{session_id}}"]

approval_patterns = ["Allow .*\\?", "Approve\\?", "Do you want to proceed", "\\[y/N\\]"]
"#
            .replace("__GEMINI_HOOK_SESSION_START_CMD__", GEMINI_HOOK_SESSION_START_CMD)
        })
        .as_str();

    vec![
        (
            "agy.toml",
            r#"id = "agy"
name = "Antigravity CLI"
bin = "agy"
description = "Google DeepMind 终端编码 Agent"
extra_dir_args = ["--add-dir", "{{dir}}"]
install_cmd = "brew install --cask antigravity || (curl -fsSL https://antigravity.google/install.sh | bash)"
upgrade_cmd = "agy update"
uninstall_cmd = "brew uninstall --cask antigravity 2>/dev/null || rm -f \"$HOME/.local/bin/agy\""
model_flag = "--model"
effort_flag = "--effort"
compact_cmd = "/compact"

[prompt_injection]
mode = "agy_plugin"

[resume]
continue_args = ["-c"]
resume_id_args = ["-r", "{{session_id}}"]

approval_patterns = ["Allow .*\\?", "Do you want to proceed"]
"#,
        ),
        ("claude.toml", claude_toml),
        (
            "codex.toml",
            r#"id = "codex"
name = "OpenAI Codex CLI"
bin = "codex"
description = "OpenAI 轻量原生编码 Agent"
extra_dir_args = ["--add-dir", "{{dir}}"]
install_cmd = "brew install --cask codex"
upgrade_cmd = "codex update"
uninstall_cmd = "brew uninstall --cask codex 2>/dev/null || brew uninstall codex 2>/dev/null || npm uninstall -g @openai/codex"
model_flag = "--model"
effort_flag = "-c model_reasoning_effort="
compact_cmd = "/compact"

[prompt_injection]
mode = "args"
flag = "-c"
value_template = "developer_instructions={{prompt_json}}"

[resume]
continue_args = ["resume", "--last"]
resume_id_args = ["resume", "{{session_id}}"]

approval_patterns = ["Approve\\?", "\\[y/N\\]"]
"#,
        ),
        ("gemini.toml", gemini_toml),
        (
            "grok.toml",
            r#"id = "grok"
name = "Grok Build"
bin = "grok"
description = "xAI 官方终端编码 Agent"
install_cmd = "curl -fsSL https://x.ai/cli/install.sh | bash"
upgrade_cmd = "grok update"
uninstall_cmd = "npm uninstall -g @xai-official/grok 2>/dev/null; rm -f \"$HOME/.grok/bin/grok\" \"$HOME/.local/bin/grok\""
model_flag = "--model"

[prompt_injection]
mode = "args"
flag = "--rules"

[resume]
continue_args = ["-c"]
resume_id_args = ["-r", "{{session_id}}"]
new_session_id_args = ["-s", "{{session_id}}"]

approval_patterns = ["Allow .*\\?", "Approve\\?", "\\[y/N\\]"]
"#,
        ),
        (
            "opencode.toml",
            r#"id = "opencode"
name = "OpenCode"
bin = "opencode"
description = "开源多模型终端编码 Agent"
install_cmd = "curl -fsSL https://opencode.ai/install | bash"
upgrade_cmd = "opencode upgrade"
uninstall_cmd = "npm uninstall -g opencode-ai 2>/dev/null; rm -f \"$HOME/.opencode/bin/opencode\" \"$HOME/.local/bin/opencode\""
model_flag = "--model"

[prompt_injection]
mode = "env"
env_key = "OPENCODE_CONFIG_CONTENT"
value_template = "{\"instructions\":[{{prompt_file_json}}]}"

[resume]
continue_args = ["-c"]
resume_id_args = ["-s", "{{session_id}}"]

approval_patterns = ["Allow .*\\?", "Approve\\?", "Do you want to proceed", "\\[y/N\\]"]
"#,
        ),
        (
            "cursor-agent.toml",
            r#"id = "cursor-agent"
name = "Cursor Agent"
bin = "cursor-agent"
description = "Cursor 官方命令行编码 Agent"
extra_dir_args = ["--add-dir", "{{dir}}"]
install_cmd = "curl https://cursor.com/install -fsS | bash"
upgrade_cmd = "cursor-agent update || (curl https://cursor.com/install -fsS | bash)"
uninstall_cmd = "rm -f \"$HOME/.local/bin/cursor-agent\""
model_flag = "--model"

[prompt_injection]
mode = "cursor_plugin"

[resume]
continue_args = ["--continue"]
resume_id_args = ["--resume", "{{session_id}}"]

approval_patterns = ["Allow .*\\?", "Approve\\?", "Do you want to proceed", "\\[y/N\\]"]
"#,
        ),
        (
            "goose.toml",
            r#"id = "goose"
name = "Block Goose"
bin = "goose"
description = "Block 开源可扩展工程 Agent"
install_cmd = "curl -fsSL https://github.com/block/goose/releases/download/stable/download_cli.sh | CONFIGURE=false bash"
upgrade_cmd = "goose update"
uninstall_cmd = "rm -f \"$HOME/.local/bin/goose\""

[prompt_injection]
mode = "env"
env_key = "GOOSE_MOIM_MESSAGE_FILE"
value_template = "{{prompt_file}}"
"#,
        ),
        (
            "aider.toml",
            r#"id = "aider"
name = "Aider"
bin = "aider"
description = "经典的 Git 结对编程终端 Agent"
install_cmd = "curl -LsSf https://aider.chat/install.sh | sh"
upgrade_cmd = "aider --upgrade"
uninstall_cmd = "uv tool uninstall aider-chat 2>/dev/null || pipx uninstall aider-chat 2>/dev/null || rm -f \"$HOME/.local/bin/aider\""
model_flag = "--model"

[prompt_injection]
mode = "args"
flag = "--read"
value_template = "{{prompt_file}}"
"#,
        ),
        (
            "copilot.toml",
            r#"id = "copilot"
name = "GitHub Copilot CLI"
bin = "copilot"
description = "GitHub 官方终端智能编码助手"
install_cmd = "curl -fsSL https://gh.io/copilot-install | bash"
upgrade_cmd = "copilot update || brew upgrade copilot-cli"
uninstall_cmd = "brew uninstall copilot-cli 2>/dev/null || npm uninstall -g @github/copilot 2>/dev/null; rm -f \"$HOME/.local/bin/copilot\""

[prompt_injection]
mode = "env"
env_key = "COPILOT_CUSTOM_INSTRUCTIONS_DIRS"
value_template = "{{instructions_dir}}"
"#,
        ),
        (
            "droid.toml",
            r#"id = "droid"
name = "Factory Droid"
bin = "droid"
description = "Factory 自主软件工程终端 Agent"
install_cmd = "curl -fsSL https://app.factory.ai/cli | sh"
upgrade_cmd = "curl -fsSL https://app.factory.ai/cli | sh"
uninstall_cmd = "rm -f \"$HOME/.local/bin/droid\""

[prompt_injection]
mode = "args"
flag = "--append-system-prompt"
"#,
        ),
        (
            "amp.toml",
            r#"id = "amp"
name = "Sourcegraph Amp"
bin = "amp"
description = "Sourcegraph 深度代码理解与重构 Agent"
install_cmd = "curl -fsSL https://ampcode.com/install.sh | bash"
upgrade_cmd = "amp update"
uninstall_cmd = "npm uninstall -g @sourcegraph/amp 2>/dev/null; rm -f \"$HOME/.amp/bin/amp\" \"$HOME/.local/bin/amp\""

[prompt_injection]
mode = "first_message"
"#,
        ),
        (
            "crush.toml",
            r#"id = "crush"
name = "Charm Crush"
bin = "crush"
description = "Charm 出品的高颜值终端编码 Agent"
install_cmd = "brew install charmbracelet/tap/crush"
upgrade_cmd = "brew list charmbracelet/tap/crush >/dev/null 2>&1 && brew upgrade charmbracelet/tap/crush || npm install -g @charmland/crush@latest"
uninstall_cmd = "brew uninstall charmbracelet/tap/crush 2>/dev/null || npm uninstall -g @charmland/crush"

[prompt_injection]
mode = "first_message"

[resume]
continue_args = ["-C"]
resume_id_args = ["-s", "{{session_id}}"]
"#,
        ),
        (
            "kimi.toml",
            r#"id = "kimi"
name = "Kimi Code CLI"
bin = "kimi"
description = "Moonshot Kimi 终端编码助手"
install_cmd = "curl -LsSf https://code.kimi.com/install.sh | bash"
upgrade_cmd = "uv tool upgrade kimi-cli || (curl -LsSf https://code.kimi.com/install.sh | bash)"
uninstall_cmd = "uv tool uninstall kimi-cli 2>/dev/null || rm -f \"$HOME/.local/bin/kimi\""

[prompt_injection]
mode = "first_message"
"#,
        ),
        (
            "kiro.toml",
            r#"id = "kiro"
name = "AWS Kiro CLI"
bin = "kiro-cli"
description = "AWS 规范驱动终端开发 Agent"
install_cmd = "curl -fsSL https://cli.kiro.dev/install | bash"
upgrade_cmd = "kiro-cli update"
uninstall_cmd = "rm -f \"$HOME/.local/bin/kiro-cli\""

[prompt_injection]
mode = "first_message"
"#,
        ),
        (
            "qwen.toml",
            r#"id = "qwen"
name = "Qwen Code CLI"
bin = "qwen"
description = "通义千问开源终端编码 Agent"
install_cmd = "brew install qwen-code"
upgrade_cmd = "brew list --formula qwen-code >/dev/null 2>&1 && brew upgrade qwen-code || npm install -g @qwen-code/qwen-code@latest"
uninstall_cmd = "brew uninstall qwen-code 2>/dev/null || npm uninstall -g @qwen-code/qwen-code"

[prompt_injection]
mode = "args"
flag = "--append-system-prompt"
"#,
        ),
        (
            "cline.toml",
            r#"id = "cline"
name = "Cline CLI"
bin = "cline"
description = "Cline 官方开源自主编码终端 Agent"
install_cmd = "npm install -g cline"
upgrade_cmd = "npm install -g cline@latest"
uninstall_cmd = "npm uninstall -g cline"

[prompt_injection]
mode = "first_message"
"#,
        ),
        (
            "auggie.toml",
            r#"id = "auggie"
name = "Augment Code CLI"
bin = "auggie"
description = "Augment Code 深度代码库上下文索引终端 Agent"
install_cmd = "npm install -g @augmentcode/auggie"
upgrade_cmd = "npm install -g @augmentcode/auggie@latest"
uninstall_cmd = "npm uninstall -g @augmentcode/auggie"

[prompt_injection]
mode = "first_message"
"#,
        ),
        (
            "vibe.toml",
            r#"id = "vibe"
name = "Mistral Vibe CLI"
bin = "vibe"
description = "Mistral AI 官方开源终端编码 Agent"
install_cmd = "curl -LsSf https://mistral.ai/vibe/install.sh | bash"
upgrade_cmd = "uv tool upgrade mistral-vibe 2>/dev/null || curl -LsSf https://mistral.ai/vibe/install.sh | bash"
uninstall_cmd = "uv tool uninstall mistral-vibe 2>/dev/null; rm -f \"$HOME/.local/bin/vibe\""

[prompt_injection]
mode = "first_message"
"#,
        ),
        (
            "openhands.toml",
            r#"id = "openhands"
name = "OpenHands CLI"
bin = "openhands"
description = "OpenHands 开源自主软件工程终端 Agent"
install_cmd = "uv tool install openhands || curl -fsSL https://install.openhands.dev/install.sh | sh"
upgrade_cmd = "uv tool upgrade openhands 2>/dev/null || curl -fsSL https://install.openhands.dev/install.sh | sh"
uninstall_cmd = "uv tool uninstall openhands 2>/dev/null; rm -f \"$HOME/.local/bin/openhands\""

[prompt_injection]
mode = "first_message"
"#,
        ),
        (
            "pi.toml",
            r#"id = "pi"
name = "Pi Coding Agent"
bin = "pi"
description = "极简可扩展开源终端编码 Agent"
install_cmd = "npm install -g @earendil-works/pi-coding-agent"
upgrade_cmd = "npm install -g @earendil-works/pi-coding-agent@latest"
uninstall_cmd = "npm uninstall -g @earendil-works/pi-coding-agent"

[prompt_injection]
mode = "first_message"
"#,
        ),
        (
            "codebuddy.toml",
            r#"id = "codebuddy"
name = "CodeBuddy Code"
bin = "codebuddy"
description = "腾讯 CodeBuddy 官方终端编码 Agent"
install_cmd = "npm install -g @tencent-ai/codebuddy-code"
upgrade_cmd = "npm install -g @tencent-ai/codebuddy-code@latest"
uninstall_cmd = "npm uninstall -g @tencent-ai/codebuddy-code"

[prompt_injection]
mode = "first_message"
"#,
        ),
        (
            "qodercli.toml",
            r#"id = "qodercli"
name = "Qoder CLI"
bin = "qodercli"
description = "Qoder 官方 AI 终端编码 Agent"
install_cmd = "npm install -g @qoder-ai/qodercli"
upgrade_cmd = "npm install -g @qoder-ai/qodercli@latest"
uninstall_cmd = "npm uninstall -g @qoder-ai/qodercli"

[prompt_injection]
mode = "first_message"
"#,
        ),
        (
            "iflow.toml",
            r#"id = "iflow"
name = "iFlow CLI"
bin = "iflow"
description = "心流开源终端 AI 编码助手"
install_cmd = "npm install -g @iflow-ai/iflow-cli"
upgrade_cmd = "npm install -g @iflow-ai/iflow-cli@latest"
uninstall_cmd = "npm uninstall -g @iflow-ai/iflow-cli"

[prompt_injection]
mode = "first_message"
"#,
        ),
        (
            "mimo.toml",
            r#"id = "mimo"
name = "Xiaomi MiMo Code"
bin = "mimo"
description = "小米 MiMo 官方终端编码 Agent"
install_cmd = "curl -fsSL https://mimo.xiaomi.com/install.sh | bash || npm install -g @xiaomi/mimo-code || brew install mimo"
upgrade_cmd = "mimo update || npm install -g @xiaomi/mimo-code@latest || brew upgrade mimo"
uninstall_cmd = "npm uninstall -g @xiaomi/mimo-code 2>/dev/null; brew uninstall mimo 2>/dev/null; rm -f \"$HOME/.local/bin/mimo\""
model_flag = "--model"
side_chat_command = "/btw"
"#,
        ),
        (
            "hermes.toml",
            r#"id = "hermes"
name = "Nous Hermes Agent"
bin = "hermes"
description = "Nous Research 开源终端编码 Agent"
install_cmd = "curl -fsSL https://hermes.nousresearch.com/install.sh | bash || pipx install hermes-agent"
upgrade_cmd = "hermes update || pipx upgrade hermes-agent"
uninstall_cmd = "pipx uninstall hermes-agent 2>/dev/null; rm -f \"$HOME/.local/bin/hermes\""
model_flag = "--model"
side_chat_command = "/btw"
"#,
        ),
    ]
}

/// 构造独立内置「终端 Shell」Provider（已与 AI CLI Agent 列表解耦）
pub fn builtin_shell_provider() -> CliProvider {
    #[cfg(unix)]
    let bin = std::env::var("SHELL")
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty() && is_executable_file(Path::new(s)))
        .unwrap_or_else(|| "zsh".to_string());
    #[cfg(not(unix))]
    let bin = "zsh".to_string();

    CliProvider {
        id: "shell".to_string(),
        name: "终端 Shell".to_string(),
        bin,
        enabled: true,
        description: "系统原生交互式 Shell 终端".to_string(),
        default_args: Vec::new(),
        extra_dir_args: Vec::new(),
        version_args: Vec::new(),
        install_cmd: None,
        upgrade_cmd: None,
        uninstall_cmd: None,
        homepage: None,
        env: HashMap::new(),
        required_env: Vec::new(),
        prompt_injection: PromptInjectionConfig::default(),
        session_config: None,
        resume: None,
        approval_patterns: Vec::new(),
        pre_launch_cmd: None,
        compact_cmd: None,
        model_flag: None,
        effort_flag: None,
        models_cmd: None,
        models_probe: None,
        model_source_mode: ModelSourceMode::default(),
        models: Vec::new(),
        side_chat_command: None,
        side_chat_min_version: None,
        side_chat_max_version_exclusive: None,
        side_chat_submit_mode: SideChatSubmitMode::DrawerOnly,
        side_chat_confirm_patterns: Vec::new(),
        side_chat_error_patterns: Vec::new(),
    }
}

/// 判定是否为内置 Provider ID（内置项通过 enabled=false 禁用以免重启恢复）
pub fn is_builtin_provider_id(id: &str) -> bool {
    matches!(
        id,
        "agy"
            | "claude"
            | "codex"
            | "gemini"
            | "opencode"
            | "cursor-agent"
            | "goose"
            | "aider"
            | "copilot"
            | "droid"
            | "amp"
            | "crush"
            | "kimi"
            | "kiro"
            | "qwen"
            | "grok"
            | "cline"
            | "auggie"
            | "vibe"
            | "openhands"
            | "pi"
            | "codebuddy"
            | "qodercli"
            | "iflow"
            | "mimo"
            | "hermes"
    )
}

/// 验证并保存 CLI Provider 到 TOML 文件
pub fn save_provider_toml(providers_dir: &Path, provider: &CliProvider) -> Result<PathBuf> {
    let id = provider.id.trim();
    if id.is_empty()
        || !id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
    {
        bail!("CLI 标识 ID 仅允许字母、数字、'-' 与 '_'，当前值: {id:?}");
    }
    if provider.bin.trim().is_empty() {
        bail!("CLI 可执行命令或路径不能为空");
    }

    fs::create_dir_all(providers_dir)
        .with_context(|| format!("创建 providers 目录失败: {}", providers_dir.display()))?;
    let mut clean = provider.clone();
    clean.id = id.to_string();
    if clean.name.trim().is_empty() {
        clean.name = id.to_string();
    }
    clean.bin = clean.bin.trim().to_string();

    let path = providers_dir.join(format!("{}.toml", clean.id));
    let content = toml::to_string_pretty(&clean)
        .with_context(|| format!("序列化 Provider {} 失败", clean.id))?;
    fs::write(&path, content)
        .with_context(|| format!("写入 Provider 配置失败: {}", path.display()))?;
    Ok(path)
}

/// 删除用户自定义 Provider 或禁用内置 Provider
pub fn delete_or_disable_provider_toml(
    providers_dir: &Path,
    id: &str,
    existing: Option<&CliProvider>,
) -> Result<()> {
    if is_builtin_provider_id(id) {
        if let Some(p) = existing {
            let mut disabled = p.clone();
            disabled.enabled = false;
            save_provider_toml(providers_dir, &disabled)?;
        }
        return Ok(());
    }
    let path = providers_dir.join(format!("{id}.toml"));
    if path.exists() {
        fs::remove_file(&path)
            .with_context(|| format!("删除 Provider 配置失败: {}", path.display()))?;
    }
    Ok(())
}

/// 检测 Provider 在本机物理路径是否已安装可执行文件（不校验 enabled 开关）
pub fn check_provider_installed(provider: &CliProvider) -> Option<PathBuf> {
    if provider.id == "shell" {
        return None;
    }
    resolve_executable_in_env(&provider.bin)
}

/// 检测 Provider 是否启用、满足必需环境变量且在本机可执行
pub fn check_provider_available(provider: &CliProvider) -> Option<PathBuf> {
    if !provider.enabled || provider.id == "shell" {
        return None;
    }
    for req in &provider.required_env {
        let key = req.trim();
        if key.is_empty() {
            continue;
        }
        if !has_non_empty_env(key, &provider.env) {
            return None;
        }
    }
    resolve_executable_in_env(&provider.bin)
}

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
                let res = resolve_bin_with_paths(&key, &loaded.search_paths);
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
            let res = resolve_bin_with_paths(&key, &search_paths);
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

fn has_non_empty_env(key: &str, extra_env: &HashMap<String, String>) -> bool {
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
    let resolved = resolve_bin_with_paths(&effective, &search_paths);
    if let Ok(mut g) = env_cache_store().write()
        && let Some(cache) = g.as_mut()
    {
        cache.resolved_bins.insert(effective, resolved.clone());
    }
    resolved
}

fn resolve_bin_with_paths(effective: &str, search_paths: &[PathBuf]) -> Option<PathBuf> {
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

fn is_executable_file(path: &Path) -> bool {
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
                ".amp/bin",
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

/// 探测已安装 CLI 的版本号（取首行精简字符串，shell 返回 None）
pub fn probe_provider_version(provider: &CliProvider) -> Option<String> {
    if !provider.enabled || provider.id == "shell" {
        return None;
    }
    let exe = resolve_executable_in_env(&provider.bin)?;
    let args: Vec<&str> = if provider.version_args.is_empty() {
        vec!["--version"]
    } else {
        provider.version_args.iter().map(String::as_str).collect()
    };
    let mut cmd = Command::new(&exe);
    cmd.args(&args).stdin(Stdio::null());
    cmd.env("AGY_SHIM", "1");
    if let Ok(joined) = std::env::join_paths(collect_search_paths()) {
        cmd.env("PATH", joined);
    }
    let out = cmd.output().ok()?;
    if !out.status.success() {
        return None;
    }
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    let first = stdout
        .lines()
        .chain(stderr.lines())
        .map(str::trim)
        .find(|l| !l.is_empty())?;
    let trimmed: String = first.chars().take(48).collect();
    Some(trimmed)
}

fn builtin_cask_name(id: &str) -> Option<&'static str> {
    match id {
        "codex" => Some("codex"),
        _ => None,
    }
}

fn builtin_brew_formula(id: &str) -> Option<&'static str> {
    match id {
        "codex" => Some("codex"),
        "gemini" => Some("gemini-cli"),
        "qwen" => Some("qwen-code"),
        "copilot" => Some("copilot-cli"),
        "crush" => Some("charmbracelet/tap/crush"),
        _ => None,
    }
}

fn builtin_npm_package(id: &str) -> Option<&'static str> {
    match id {
        "codex" => Some("@openai/codex"),
        "claude" => Some("@anthropic-ai/claude-code"),
        "gemini" => Some("@google/gemini-cli"),
        "qwen" => Some("@qwen-code/qwen-code"),
        "opencode" => Some("opencode-ai"),
        "copilot" => Some("@github/copilot"),
        "amp" => Some("@sourcegraph/amp"),
        "crush" => Some("@charmland/crush"),
        "grok" => Some("@xai-official/grok"),
        "cline" => Some("cline"),
        "auggie" => Some("@augmentcode/auggie"),
        "pi" => Some("@earendil-works/pi-coding-agent"),
        "codebuddy" => Some("@tencent-ai/codebuddy-code"),
        "qodercli" => Some("@qoder-ai/qodercli"),
        "iflow" => Some("@iflow-ai/iflow-cli"),
        _ => None,
    }
}

fn builtin_uv_package(id: &str) -> Option<&'static str> {
    match id {
        "kimi" => Some("kimi-cli"),
        "aider" => Some("aider-chat"),
        "vibe" => Some("mistral-vibe"),
        "openhands" => Some("openhands"),
        _ => None,
    }
}

fn builtin_default_field(id: &str) -> Option<CliProvider> {
    if !is_builtin_provider_id(id) {
        return None;
    }
    builtin_provider_files()
        .into_iter()
        .filter_map(|(_, content)| toml::from_str::<CliProvider>(content).ok())
        .find(|p| p.id == id)
}

fn is_node_global_path(real_str: &str) -> bool {
    real_str.contains("node_modules")
        || real_str.contains(".nvm")
        || real_str.contains(".fnm")
        || real_str.contains(".volta")
        || real_str.contains("/Library/soft/node")
        || real_str.contains("pnpm")
        || real_str.contains(".bun")
}

fn is_homebrew_formula_path(real_str: &str) -> bool {
    if real_str.contains("/Cellar/") && !real_str.contains("/Cellar/node") {
        return true;
    }
    (real_str.contains("/opt/homebrew/") || real_str.contains("linuxbrew"))
        && !real_str.contains("node_modules")
}

/// 根据本机真实二进制安装路径智能匹配升级命令（内置默认未被手工改写时生效）
pub fn resolve_effective_upgrade_cmd(provider: &CliProvider) -> Option<String> {
    let raw_cmd = provider
        .upgrade_cmd
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());

    let builtin_default_upgrade = builtin_default_field(&provider.id).and_then(|p| p.upgrade_cmd);
    let is_unmodified_builtin =
        raw_cmd.is_some() && builtin_default_upgrade.as_deref().map(str::trim) == raw_cmd;

    if !is_unmodified_builtin {
        return raw_cmd.map(str::to_string);
    }

    if let Some(bin_path) = resolve_executable_in_env(&provider.bin) {
        let canonical = fs::canonicalize(&bin_path).unwrap_or_else(|_| bin_path.clone());
        let real_str = canonical.to_string_lossy();

        if real_str.contains("/Caskroom/")
            && let Some(c) = builtin_cask_name(&provider.id)
        {
            return Some(format!("brew upgrade --cask {c}"));
        }

        if is_homebrew_formula_path(&real_str)
            && let Some(f) = builtin_brew_formula(&provider.id)
        {
            return Some(format!("brew upgrade {f}"));
        }

        if is_node_global_path(&real_str)
            && let Some(pkg) = builtin_npm_package(&provider.id)
        {
            if real_str.contains(".bun") {
                return Some(format!("bun add -g {pkg}@latest"));
            } else if real_str.contains("pnpm") {
                return Some(format!("pnpm add -g {pkg}@latest"));
            } else {
                return Some(format!("npm install -g {pkg}@latest"));
            }
        }

        if provider.id == "agy"
            && let Some(home) = std::env::var_os("HOME")
        {
            let local_agy = PathBuf::from(home).join(".local").join("bin").join("agy");
            if is_executable_file(&local_agy) {
                return Some("\"$HOME/.local/bin/agy\" update".to_string());
            }
        }
    }

    raw_cmd.map(str::to_string)
}

/// 根据本机真实二进制安装路径智能匹配卸载命令（内置默认未被手工改写时生效）
pub fn resolve_effective_uninstall_cmd(provider: &CliProvider) -> Option<String> {
    if provider.id == "shell" {
        return None;
    }
    let raw_cmd = provider
        .uninstall_cmd
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());

    let builtin_default_uninstall =
        builtin_default_field(&provider.id).and_then(|p| p.uninstall_cmd);
    let is_unmodified_builtin =
        raw_cmd.is_some() && builtin_default_uninstall.as_deref().map(str::trim) == raw_cmd;

    if !is_unmodified_builtin && raw_cmd.is_some() {
        return raw_cmd.map(str::to_string);
    }

    if let Some(bin_path) = resolve_executable_in_env(&provider.bin) {
        let canonical = fs::canonicalize(&bin_path).unwrap_or_else(|_| bin_path.clone());
        let real_str = canonical.to_string_lossy();

        if real_str.contains("/Caskroom/")
            && let Some(c) = builtin_cask_name(&provider.id)
        {
            return Some(format!("brew uninstall --cask {c}"));
        }

        if is_homebrew_formula_path(&real_str)
            && let Some(f) = builtin_brew_formula(&provider.id)
        {
            return Some(format!("brew uninstall {f}"));
        }

        if is_node_global_path(&real_str)
            && let Some(pkg) = builtin_npm_package(&provider.id)
        {
            if real_str.contains(".bun") {
                return Some(format!("bun remove -g {pkg}"));
            } else if real_str.contains("pnpm") {
                return Some(format!("pnpm remove -g {pkg}"));
            } else {
                return Some(format!("npm uninstall -g {pkg}"));
            }
        }

        if real_str.contains("uv/tools")
            && let Some(pkg) = builtin_uv_package(&provider.id)
        {
            return Some(format!("uv tool uninstall {pkg}"));
        }

        if let Some(home) = std::env::var_os("HOME").map(PathBuf::from)
            && bin_path.starts_with(&home)
        {
            let mut targets = vec![shell_quote_arg(&bin_path.to_string_lossy())];
            if canonical != bin_path && canonical.starts_with(&home) && canonical.is_file() {
                targets.push(shell_quote_arg(&canonical.to_string_lossy()));
            }
            return Some(format!("rm -f {}", targets.join(" ")));
        }
    }

    raw_cmd.map(str::to_string)
}

/// CLI 版本与新版本探测状态（缓存于 ~/.arbiter/cache/cli_version_status.json）
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct CliVersionStatus {
    pub current_raw: String,
    pub current_clean: String,
    #[serde(default)]
    pub latest_clean: Option<String>,
    #[serde(default)]
    pub update_available: bool,
    #[serde(default)]
    pub checked_at_unix: u64,
}

const CLI_UPDATE_CACHE_TTL_SECS: u64 = 6 * 3600;

/// 从 CLI 输出或远端版本串中提取规范化主版本号（如 `codex-cli 0.172.0` -> `0.172.0`）
pub fn extract_clean_version(raw: &str) -> Option<String> {
    let head_segment = raw.split(',').next().unwrap_or(raw);
    for token in
        head_segment.split(|c: char| c.is_whitespace() || matches!(c, '(' | ')' | '[' | ']'))
    {
        let stripped = token.trim().trim_start_matches('v').trim_start_matches('V');
        if stripped.is_empty() {
            continue;
        }
        let core = stripped.split('-').next().unwrap_or(stripped);
        let parts: Vec<&str> = core.split('.').collect();
        if parts.len() >= 2
            && parts
                .iter()
                .all(|p| !p.is_empty() && p.chars().all(|c| c.is_ascii_digit()))
        {
            return Some(core.to_string());
        }
    }
    None
}

fn has_prerelease_tag(raw: &str) -> bool {
    let low = raw.to_ascii_lowercase();
    low.contains("-alpha")
        || low.contains("-beta")
        || low.contains("-rc")
        || low.contains("-canary")
        || low.contains("-dev")
}

fn parse_version_tuple(raw: &str) -> Option<Vec<u64>> {
    let clean = extract_clean_version(raw)?;
    let nums: Option<Vec<u64>> = clean.split('.').map(|s| s.parse::<u64>().ok()).collect();
    let v = nums?;
    (v.len() >= 2).then_some(v)
}

/// 单帧旁聊仅允许已核验版本范围内的稳定版 CLI。
pub fn meets_side_chat_version(
    current: Option<&str>,
    minimum: Option<&str>,
    maximum_exclusive: Option<&str>,
) -> bool {
    let (Some(current), Some(minimum)) = (current, minimum) else {
        return false;
    };
    if has_prerelease_tag(current) || has_prerelease_tag(minimum) {
        return false;
    }
    let (Some(mut current), Some(mut minimum)) =
        (parse_version_tuple(current), parse_version_tuple(minimum))
    else {
        return false;
    };
    let len = current.len().max(minimum.len());
    current.resize(len, 0);
    minimum.resize(len, 0);
    if current < minimum {
        return false;
    }
    let Some(maximum_exclusive) = maximum_exclusive else {
        return true;
    };
    let Some(mut maximum) = parse_version_tuple(maximum_exclusive) else {
        return false;
    };
    if has_prerelease_tag(maximum_exclusive) {
        return false;
    }
    let len = current.len().max(maximum.len());
    current.resize(len, 0);
    maximum.resize(len, 0);
    current < maximum
}

/// 严格判断远端最新版本是否高于本地当前版本（预发布版本不触发提示）
pub fn is_remote_version_newer(current_raw: &str, latest_raw: &str) -> bool {
    if has_prerelease_tag(latest_raw) || has_prerelease_tag(current_raw) {
        return false;
    }
    let (Some(cur), Some(rem)) = (
        parse_version_tuple(current_raw),
        parse_version_tuple(latest_raw),
    ) else {
        return false;
    };
    let max_len = cur.len().max(rem.len());
    for idx in 0..max_len {
        let c = *cur.get(idx).unwrap_or(&0);
        let r = *rem.get(idx).unwrap_or(&0);
        if r > c {
            return true;
        }
        if r < c {
            return false;
        }
    }
    false
}

fn fetch_text_via_curl(url: &str) -> Option<String> {
    let out = Command::new("curl")
        .args([
            "-fsSL",
            "--connect-timeout",
            "3",
            "--max-time",
            "4",
            "-H",
            "User-Agent: Arbiter-CLI-Updater",
            url,
        ])
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    Some(String::from_utf8_lossy(&out.stdout).into_owned())
}

fn fetch_json_via_curl(url: &str) -> Option<Value> {
    let text = fetch_text_via_curl(url)?;
    serde_json::from_str(&text).ok()
}

fn fetch_remote_latest_version(provider_id: &str) -> Option<String> {
    if let Some(pkg) = builtin_npm_package(provider_id) {
        let encoded = pkg.replace('/', "%2F");
        let url = format!("https://registry.npmjs.org/{encoded}/latest");
        let val = fetch_json_via_curl(&url)?;
        let raw = val.get("version").and_then(|v| v.as_str())?;
        return (!has_prerelease_tag(raw))
            .then(|| extract_clean_version(raw).unwrap_or_else(|| raw.to_string()));
    }
    if let Some(pkg) = builtin_uv_package(provider_id) {
        let url = format!("https://pypi.org/pypi/{pkg}/json");
        let val = fetch_json_via_curl(&url)?;
        let raw = val
            .get("info")
            .and_then(|i| i.get("version"))
            .and_then(|v| v.as_str())?;
        return extract_clean_version(raw);
    }
    match provider_id {
        "agy" => {
            if let Some(md) = fetch_text_via_curl(
                "https://raw.githubusercontent.com/google-antigravity/antigravity-cli/refs/heads/main/CHANGELOG.md",
            ) && let Some(ver) = md.lines().find_map(|line| {
                let rest = line.trim().strip_prefix("## ")?.trim();
                (!has_prerelease_tag(rest))
                    .then(|| extract_clean_version(rest))
                    .flatten()
            }) {
                return Some(ver);
            }
            let docs = fetch_text_via_curl("https://antigravity.google/docs/changelog.md")?;
            let mut in_cli_section = false;
            for line in docs.lines() {
                let trimmed = line.trim();
                if trimmed == "## Antigravity CLI" {
                    in_cli_section = true;
                    continue;
                }
                if in_cli_section && trimmed.starts_with("## ") {
                    break;
                }
                if in_cli_section
                    && let Some(after_open) = trimmed.strip_prefix("### [")
                    && let Some((tag, _)) = after_open.split_once(']')
                    && !has_prerelease_tag(tag)
                {
                    return extract_clean_version(tag);
                }
            }
            None
        }
        "goose" => {
            let val =
                fetch_json_via_curl("https://api.github.com/repos/block/goose/releases/latest")?;
            let raw = val.get("tag_name").and_then(|v| v.as_str())?;
            (!has_prerelease_tag(raw))
                .then(|| extract_clean_version(raw))
                .flatten()
        }
        _ => None,
    }
}

fn cli_version_cache_path(arbiter_home: &Path) -> PathBuf {
    arbiter_home
        .join("cache")
        .join("cli_version_status_v2.json")
}

/// 读取本地已缓存的 CLI 版本与远端检测状态
pub fn load_cached_cli_version_statuses(arbiter_home: &Path) -> HashMap<String, CliVersionStatus> {
    let _ = fs::remove_file(arbiter_home.join("cache").join("cli_version_status.json"));
    let path = cli_version_cache_path(arbiter_home);
    let Ok(bytes) = fs::read(path) else {
        return HashMap::new();
    };
    serde_json::from_slice(&bytes).unwrap_or_default()
}

fn save_cached_cli_version_statuses(arbiter_home: &Path, map: &HashMap<String, CliVersionStatus>) {
    let path = cli_version_cache_path(arbiter_home);
    if let Some(parent) = path.parent() {
        let _ = fs::create_dir_all(parent);
    }
    if let Ok(bytes) = serde_json::to_vec_pretty(map) {
        let tmp = path.with_extension("json.tmp");
        if fs::write(&tmp, bytes).is_ok() {
            let _ = fs::rename(&tmp, path);
        }
    }
}

/// 并行探测已启用 CLI 本地版本并与远端官方源比对是否有新版本
pub fn probe_and_check_cli_updates(
    arbiter_home: &Path,
    providers: &[CliProvider],
    force_remote: bool,
) -> HashMap<String, CliVersionStatus> {
    let now_secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let mut cached = load_cached_cli_version_statuses(arbiter_home);
    let active: Vec<&CliProvider> = providers
        .iter()
        .filter(|p| p.enabled && p.id != "shell")
        .collect();

    let results: Vec<(String, Option<CliVersionStatus>)> = std::thread::scope(|s| {
        let mut handles = Vec::with_capacity(active.len());
        for p in active {
            let cached_entry = cached.get(&p.id).cloned();
            handles.push(s.spawn(move || {
                let Some(current_raw) = probe_provider_version(p) else {
                    return (p.id.clone(), None);
                };
                let current_clean =
                    extract_clean_version(&current_raw).unwrap_or_else(|| current_raw.clone());

                let (latest_clean, checked_at_unix) = if !force_remote
                    && let Some(prev) = cached_entry
                    && now_secs.saturating_sub(prev.checked_at_unix) < CLI_UPDATE_CACHE_TTL_SECS
                    && prev.latest_clean.is_some()
                {
                    (prev.latest_clean, prev.checked_at_unix)
                } else {
                    let remote = fetch_remote_latest_version(&p.id);
                    (remote, now_secs)
                };

                let update_available = latest_clean
                    .as_deref()
                    .is_some_and(|lat| is_remote_version_newer(&current_raw, lat));

                (
                    p.id.clone(),
                    Some(CliVersionStatus {
                        current_raw,
                        current_clean,
                        latest_clean,
                        update_available,
                        checked_at_unix,
                    }),
                )
            }));
        }
        handles.into_iter().filter_map(|h| h.join().ok()).collect()
    });

    for (pid, status_opt) in results {
        match status_opt {
            Some(st) => {
                cached.insert(pid, st);
            }
            None => {
                cached.remove(&pid);
            }
        }
    }
    save_cached_cli_version_statuses(arbiter_home, &cached);
    cached
}

/// 仅执行 CLI 安装或升级脚本（不自动触发全盘 env_probe 刷新，适合批量升级逐项执行）
pub fn run_provider_shell_cmd_only(cmd_str: &str) -> Result<String> {
    let trimmed = cmd_str.trim();
    if trimmed.is_empty() {
        bail!("未配置可执行命令");
    }
    let joined_path = std::env::join_paths(collect_search_paths())
        .map(|os| os.to_string_lossy().to_string())
        .unwrap_or_default();

    #[cfg(target_os = "windows")]
    let output = Command::new("powershell")
        .args(["-NoProfile", "-Command", trimmed])
        .env("PATH", &joined_path)
        .env("NPM_CONFIG_FUND", "false")
        .env("NPM_CONFIG_AUDIT", "false")
        .output()
        .with_context(|| format!("执行命令失败: {trimmed}"))?;

    #[cfg(not(target_os = "windows"))]
    let output = {
        let shell = std::env::var("SHELL").unwrap_or_else(|_| "/bin/zsh".to_string());
        Command::new(&shell)
            .args(["-lc", trimmed])
            .env("PATH", &joined_path)
            .env("HOMEBREW_NO_AUTO_UPDATE", "1")
            .env("HOMEBREW_NO_ENV_HINTS", "1")
            .env("NPM_CONFIG_FUND", "false")
            .env("NPM_CONFIG_AUDIT", "false")
            .env("AGY_SHIM", "1")
            .output()
            .with_context(|| format!("执行命令失败: {trimmed}"))?
    };

    let stdout = String::from_utf8_lossy(&output.stdout).trim().to_string();
    let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
    let combined = match (stdout.is_empty(), stderr.is_empty()) {
        (true, true) => "(无输出)".to_string(),
        (false, true) => stdout,
        (true, false) => stderr,
        (false, false) => format!("{stdout}\n\n[stderr]\n{stderr}"),
    };
    if !output.status.success() {
        let lines: Vec<&str> = combined.lines().collect();
        let display_err = if lines.len() > 40 {
            let tail = lines[lines.len() - 25..].join("\n");
            format!(
                "...（前 {} 行日志已省略，以下为末尾关键输出）\n{tail}",
                lines.len() - 25
            )
        } else {
            combined
        };
        bail!("命令退出码 {:?}:\n{display_err}", output.status.code());
    }
    Ok(combined)
}

/// 在完整工具链 PATH 下执行 CLI 安装或升级脚本，并在完成后刷新本机环境探测缓存
pub fn run_provider_shell_task(
    cmd_str: &str,
    arbiter_home: &Path,
    all_bins: &[String],
) -> Result<String> {
    let res = run_provider_shell_cmd_only(cmd_str);
    refresh_env_probe_disk(arbiter_home, all_bins);
    res
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};

    static TEST_SEQ: AtomicU64 = AtomicU64::new(0);

    fn make_temp_dir(prefix: &str) -> PathBuf {
        let seq = TEST_SEQ.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "arbiter-provider-{prefix}-{}-{seq}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn make_provider(id: &str, bin: &str, model_flag: Option<&str>) -> CliProvider {
        CliProvider {
            id: id.to_string(),
            name: id.to_string(),
            bin: bin.to_string(),
            enabled: true,
            description: String::new(),
            default_args: Vec::new(),
            extra_dir_args: Vec::new(),
            version_args: Vec::new(),
            install_cmd: None,
            upgrade_cmd: None,
            uninstall_cmd: None,
            homepage: None,
            env: HashMap::new(),
            required_env: Vec::new(),
            prompt_injection: PromptInjectionConfig::default(),
            session_config: None,
            resume: None,
            approval_patterns: Vec::new(),
            pre_launch_cmd: None,
            compact_cmd: None,
            model_flag: model_flag.map(str::to_string),
            effort_flag: None,
            models_cmd: None,
            models_probe: None,
            model_source_mode: ModelSourceMode::default(),
            models: Vec::new(),
            side_chat_command: None,
            side_chat_min_version: None,
            side_chat_max_version_exclusive: None,
            side_chat_submit_mode: SideChatSubmitMode::DrawerOnly,
            side_chat_confirm_patterns: Vec::new(),
            side_chat_error_patterns: Vec::new(),
        }
    }

    #[test]
    fn builtin_providers_and_bin_fallback_model_flags() {
        let parsed: HashMap<String, CliProvider> = builtin_provider_files()
            .into_iter()
            .map(|(name, content)| {
                let p: CliProvider = toml::from_str(content)
                    .unwrap_or_else(|e| panic!("解析内置 {name} 失败: {e}"));
                (p.id.clone(), p)
            })
            .collect();

        for id in [
            "agy",
            "claude",
            "codex",
            "cursor-agent",
            "gemini",
            "opencode",
            "aider",
            "grok",
        ] {
            let p = parsed.get(id).expect("内置 provider 应存在");
            assert_eq!(p.model_flag.as_deref(), Some("--model"), "{id} 应声明 --model");
        }
        assert_eq!(parsed["kiro"].model_flag, None);
        assert_eq!(builtin_shell_provider().model_flag, None);

        assert_eq!(default_model_flag_for_bin("agy"), Some("--model"));
        assert_eq!(
            default_model_flag_for_bin("/Users/dev/.local/bin/claude"),
            Some("--model")
        );
        assert_eq!(
            default_model_flag_for_bin(r"C:\Tools\codex.exe"),
            Some("--model")
        );
        assert_eq!(default_model_flag_for_bin("cursor-agent"), Some("--model"));
        assert_eq!(default_model_flag_for_bin("gemini"), Some("--model"));
        assert_eq!(default_model_flag_for_bin("opencode"), Some("--model"));
        assert_eq!(default_model_flag_for_bin("aider"), Some("--model"));
        assert_eq!(default_model_flag_for_bin("grok"), Some("--model"));
        assert_eq!(default_model_flag_for_bin("custom-cli"), None);
        assert_eq!(default_model_flag_for_bin("/bin/zsh"), None);
        assert_eq!(default_model_flag_for_bin("   "), None);
    }

    #[test]
    fn build_launch_command_with_model_places_flag_before_codex_resume() {
        let tmp = make_temp_dir("codex-order");
        let mut codex = make_provider("codex", "codex", Some("--model"));
        codex.default_args = vec!["--full-auto".to_string()];
        codex.resume = Some(ResumeSpec {
            continue_args: vec!["resume".to_string(), "--last".to_string()],
            resume_id_args: vec!["resume".to_string(), "{{session_id}}".to_string()],
            new_session_id_args: Vec::new(),
        });
        codex.prompt_injection = PromptInjectionConfig {
            mode: PromptInjectionMode::Args,
            flag: Some("-c".to_string()),
            env_key: None,
            value_template: Some("developer_instructions={{prompt_json}}".to_string()),
        };

        let ws_ctx = WorkspacePromptContext::default();
        let launch_id = build_launch_command_with_model(
            &codex,
            "agy-1",
            &[],
            &tmp,
            false,
            Some("sess-123"),
            None,
            &ws_ctx,
            Some("gpt-5"),
        )
        .unwrap();
        assert_eq!(
            &launch_id.args[..5],
            &["--full-auto", "--model", "gpt-5", "resume", "sess-123"]
        );

        let launch_cont = build_launch_command_with_model(
            &codex,
            "agy-1",
            &[],
            &tmp,
            true,
            None,
            None,
            &ws_ctx,
            Some("gpt-5"),
        )
        .unwrap();
        assert_eq!(
            &launch_cont.args[..5],
            &["--full-auto", "--model", "gpt-5", "resume", "--last"]
        );

        let launch_compat = build_launch_command(
            &codex,
            "agy-1",
            &[],
            &tmp,
            false,
            Some("sess-123"),
            None,
            &ws_ctx,
        )
        .unwrap();
        assert_eq!(
            &launch_compat.args[..3],
            &["--full-auto", "resume", "sess-123"]
        );

        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn build_launch_command_with_model_dedups_default_args() {
        let tmp = make_temp_dir("dedup");
        let ws_ctx = WorkspacePromptContext::default();

        for initial_args in [
            vec!["--model", "old-1", "--full-auto"],
            vec!["--model=old-2", "--full-auto"],
            vec!["-m", "old-3", "--full-auto"],
            vec!["-m=old-4", "--full-auto"],
            vec![
                "--model",
                "old-a",
                "--model-tier",
                "high",
                "-m=old-b",
                "--full-auto",
                "-m",
                "old-c",
            ],
        ] {
            let mut p = make_provider("codex", "codex", Some("--model"));
            p.default_args = initial_args.iter().map(|s| s.to_string()).collect();
            p.resume = Some(ResumeSpec {
                continue_args: Vec::new(),
                resume_id_args: vec!["resume".to_string(), "{{session_id}}".to_string()],
                new_session_id_args: Vec::new(),
            });

            let launch = build_launch_command_with_model(
                &p,
                "agy-2",
                &[],
                &tmp,
                false,
                Some("sid-9"),
                None,
                &ws_ctx,
                Some("gpt-5.1"),
            )
            .unwrap();

            let model_flag_count = launch
                .args
                .iter()
                .filter(|a| *a == "--model" || *a == "-m" || a.starts_with("--model=") || a.starts_with("-m="))
                .count();
            assert_eq!(model_flag_count, 1, "args={:?}", launch.args);
            assert!(
                launch.args.ends_with(&[
                    "--full-auto".to_string(),
                    "--model".to_string(),
                    "gpt-5.1".to_string(),
                    "resume".to_string(),
                    "sid-9".to_string(),
                ]),
                "args={:?}",
                launch.args
            );
            if initial_args.contains(&"--model-tier") {
                assert_eq!(
                    launch.args,
                    vec![
                        "--model-tier",
                        "high",
                        "--full-auto",
                        "--model",
                        "gpt-5.1",
                        "resume",
                        "sid-9",
                    ]
                );
            }
        }

        // 自定义非 --model/--m 的 flag 不应误删无关 -m 参数
        let mut custom = make_provider("custom", "custom-cli", Some("--llm-model"));
        custom.default_args = vec![
            "--llm-model".to_string(),
            "old".to_string(),
            "--llm-model=older".to_string(),
            "-m".to_string(),
            "keep-msg".to_string(),
        ];
        let custom_launch = build_launch_command_with_model(
            &custom,
            "agy-3",
            &[],
            &tmp,
            false,
            None,
            None,
            &ws_ctx,
            Some("new-m"),
        )
        .unwrap();
        assert_eq!(
            custom_launch.args,
            vec!["-m", "keep-msg", "--llm-model", "new-m"]
        );

        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn ensure_and_load_providers_backfills_legacy_toml_model_flag() {
        let dir = make_temp_dir("backfill");

        // 存量未包含 model_flag 的内置 TOML
        fs::write(
            dir.join("codex.toml"),
            r#"id = "codex"
name = "OpenAI Codex CLI"
bin = "codex"
"#,
        )
        .unwrap();

        // 用户已手工设置 model_flag 的内置 TOML 不应被覆盖
        fs::write(
            dir.join("agy.toml"),
            r#"id = "agy"
name = "Antigravity CLI"
bin = "agy"
model_flag = "-m"
"#,
        )
        .unwrap();

        // 自定义第三方 TOML 未声明 model_flag 应保持 None
        fs::write(
            dir.join("mytool.toml"),
            r#"id = "mytool"
name = "My Tool"
bin = "mytool"
"#,
        )
        .unwrap();

        let providers = ensure_and_load_providers(&dir).unwrap();
        let codex = providers.iter().find(|p| p.id == "codex").unwrap();
        let agy = providers.iter().find(|p| p.id == "agy").unwrap();
        let mytool = providers.iter().find(|p| p.id == "mytool").unwrap();

        assert_eq!(codex.model_flag.as_deref(), Some("--model"));
        assert_eq!(agy.model_flag.as_deref(), Some("-m"));
        assert_eq!(mytool.model_flag, None);

        // 验证已回写磁盘 TOML
        let persisted_codex: CliProvider =
            toml::from_str(&fs::read_to_string(dir.join("codex.toml")).unwrap()).unwrap();
        assert_eq!(persisted_codex.model_flag.as_deref(), Some("--model"));

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn build_launch_command_with_model_respects_undeclared_blank_and_fallback() {
        let tmp = make_temp_dir("undeclared");
        let ws_ctx = WorkspacePromptContext::default();

        // 未声明 model_flag 且不在内置名单的 CLI 绝不注入未知参数
        let mut custom = make_provider("custom", "unknown-agent", None);
        custom.default_args = vec!["--safe".to_string()];
        let launch_custom = build_launch_command_with_model(
            &custom,
            "agy-1",
            &[],
            &tmp,
            false,
            None,
            None,
            &ws_ctx,
            Some("gpt-5"),
        )
        .unwrap();
        assert_eq!(launch_custom.args, vec!["--safe"]);

        // model_override 为空白串或 None 时不注入也不剥离 default_args
        let mut codex_with_default = make_provider("codex", "codex", Some("--model"));
        codex_with_default.default_args = vec!["--model".to_string(), "keep-me".to_string()];
        let launch_blank = build_launch_command_with_model(
            &codex_with_default,
            "agy-1",
            &[],
            &tmp,
            false,
            None,
            None,
            &ws_ctx,
            Some("   "),
        )
        .unwrap();
        assert_eq!(launch_blank.args, vec!["--model", "keep-me"]);

        // 运行时兜底：Provider 未显式写 model_flag（或为空串），但 bin 为内置支持 CLI
        let mut codex_fallback = make_provider("custom-codex", "/opt/homebrew/bin/codex", Some(""));
        codex_fallback.default_args = vec!["--full-auto".to_string()];
        let launch_fb = build_launch_command_with_model(
            &codex_fallback,
            "agy-1",
            &[],
            &tmp,
            false,
            None,
            None,
            &ws_ctx,
            Some("o3"),
        )
        .unwrap();
        assert_eq!(launch_fb.args, vec!["--full-auto", "--model", "o3"]);

        let _ = fs::remove_dir_all(&tmp);
    }
}
