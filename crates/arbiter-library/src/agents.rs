//! 内置 Agent 的默认路径表；配置格式和读者声明使用同一来源。

use std::{
    collections::BTreeSet,
    io,
    path::{Path, PathBuf},
};

use crate::adapters::{ConfigFormat, NativeAdapter, config_key, json_array_member};
use crate::{
    AgentReadSpec, FallbackCondition::NotExists, NativePlacement, PathCtx, PathPattern, SyncScope,
    WriteRoute,
};

#[derive(Clone, Copy, Debug, Default)]
pub struct AgentCapabilities {
    /// 仅在调用方确认原生版本支持独立 mcp.json 时开启。
    pub hermes_mcp_json: bool,
    /// 仅在环境要求把 Hooks 放到 Hermes 主配置时开启。
    pub hermes_hooks_yaml: bool,
    /// 使用 MiMo 版本支持的 settings.json，而非默认的 mcp.json。
    pub mimo_mcp_settings: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ConfigAsset {
    Mcp,
    Hook,
}

#[derive(Clone, Debug)]
pub struct ConfigTarget {
    pub path: PathPattern,
    pub(crate) additional_path: Option<PathPattern>,
    pub format: ConfigFormat,
    pub namespace: &'static [&'static str],
}

impl ConfigTarget {
    /// 载荷已转换为目标 Agent 的原生 schema；同一次对账可携带不同的原生载荷。
    pub fn key_route(&self, agent: &str, name: &str, content: Vec<u8>) -> WriteRoute {
        let mut key = self.namespace.to_vec();
        key.push(name);
        self.route(agent, config_key(&key), content)
    }

    /// 原生 Hook 数组只管理单个条目，保留未受管的其他 Hook。
    pub fn array_route(
        &self,
        agent: &str,
        event: &str,
        content: Vec<u8>,
    ) -> io::Result<WriteRoute> {
        if self.format != ConfigFormat::Jsonc {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "array members require a JSONC target",
            ));
        }
        let mut key = self.namespace.to_vec();
        key.push(event);
        Ok(self.route(agent, json_array_member(&key, &content)?, content))
    }

    fn route(&self, agent: &str, name: String, content: Vec<u8>) -> WriteRoute {
        let mut route = route(
            self.path.clone(),
            &[agent],
            Some(NativePlacement { name, content }),
        );
        route.additional_path.clone_from(&self.additional_path);
        route
    }
}

type ScopedPaths = (&'static str, Option<&'static str>);
struct Profile {
    id: &'static str,
    dir: &'static str,
    rules: ScopedPaths,
    skills: ScopedPaths,
    mcp: ScopedPaths,
    hooks: Option<ScopedPaths>,
    mcp_key: &'static [&'static str],
}

const MCP_SERVERS: &[&str] = &["mcpServers"];
pub(crate) const AGY_CLI_CONFIG: &str = ".gemini/config";
pub(crate) const AGY_IDE_CONFIG: &str = ".gemini/antigravity";
const AGY_IDE_RULES: &str = ".gemini/antigravity/rules/arbiter.md";
pub(crate) const AGY_IDE_SKILLS: &str = ".gemini/antigravity/skills";
const AGY_IDE_MCP: &str = ".gemini/antigravity/mcp_config.json";
const PROFILES: &[Profile] = &[
    Profile {
        id: "claude",
        dir: ".claude",
        rules: (".claude/CLAUDE.md", Some("CLAUDE.md")),
        skills: (".claude/skills", Some(".claude/skills")),
        mcp: (".claude.json", Some(".mcp.json")),
        hooks: Some((".claude/settings.json", Some(".claude/settings.json"))),
        mcp_key: MCP_SERVERS,
    },
    Profile {
        id: "codex",
        dir: ".codex",
        rules: (".codex/AGENTS.md", Some("AGENTS.md")),
        skills: (".codex/skills", Some(".agents/skills")),
        mcp: (".codex/config.toml", None),
        hooks: Some((".codex/hooks.json", None)),
        mcp_key: &["mcp_servers"],
    },
    Profile {
        id: "agy",
        dir: AGY_CLI_CONFIG,
        rules: (".gemini/config/AGENTS.md", Some(".agent/rules/arbiter.md")),
        skills: (".gemini/config/skills", Some(".agent/skills")),
        mcp: (".gemini/config/mcp_config.json", None),
        hooks: Some((".gemini/config/hooks.json", None)),
        mcp_key: MCP_SERVERS,
    },
    Profile {
        id: "cursor-agent",
        dir: ".cursor",
        rules: (
            ".cursor/rules/arbiter.mdc",
            Some(".cursor/rules/arbiter.mdc"),
        ),
        skills: (".cursor/skills", Some(".cursor/skills")),
        mcp: (".cursor/mcp.json", Some(".cursor/mcp.json")),
        hooks: Some((".cursor/hooks.json", Some(".cursor/hooks.json"))),
        mcp_key: MCP_SERVERS,
    },
    Profile {
        id: "opencode",
        dir: ".config/opencode",
        rules: (
            ".config/opencode/AGENTS.md",
            Some(".opencode/arbiter-rules.md"),
        ),
        skills: (".config/opencode/skills", Some(".opencode/skills")),
        mcp: (".config/opencode/opencode.json", Some("opencode.json")),
        hooks: None,
        mcp_key: &["mcp"],
    },
    Profile {
        id: "mimo",
        dir: ".mimo",
        rules: (".mimo/MIMO.md", Some("MIMO.md")),
        skills: (".mimo/skills", None),
        mcp: (".mimo/mcp.json", None),
        hooks: Some((".mimo/hooks.json", None)),
        mcp_key: MCP_SERVERS,
    },
    Profile {
        id: "hermes",
        dir: ".hermes",
        rules: (".hermes/AGENTS.md", Some("AGENTS.md")),
        skills: (".hermes/skills", None),
        mcp: (".hermes/config.yaml", None),
        hooks: Some((".hermes/hooks.json", None)),
        mcp_key: &["mcp_servers"],
    },
    Profile {
        id: "qwen",
        dir: ".qwen",
        rules: (".qwen/QWEN.md", Some("QWEN.md")),
        skills: (".qwen/skills", Some(".qwen/skills")),
        mcp: (".qwen/settings.json", Some(".qwen/settings.json")),
        hooks: Some((".qwen/settings.json", Some(".qwen/settings.json"))),
        mcp_key: MCP_SERVERS,
    },
];

/// Hermes 全局目录受 `HERMES_HOME` / Windows `%LOCALAPPDATA%` 影响，其余 Agent 固定在 `~` 下。
const HERMES_DEFAULT_REL: &str = if cfg!(windows) {
    "AppData/Local/hermes"
} else {
    ".hermes"
};

fn hermes_env_dir() -> Option<PathBuf> {
    let var = |name| std::env::var_os(name).filter(|v| !v.is_empty());
    var("HERMES_HOME").map(PathBuf::from).or_else(|| {
        cfg!(windows)
            .then(|| var("LOCALAPPDATA"))
            .flatten()
            .map(|dir| PathBuf::from(dir).join("hermes"))
    })
}

/// Hermes 主目录唯一解析点：`HERMES_HOME` > Windows `%LOCALAPPDATA%\hermes` > `<home>` 下默认目录。
pub(crate) fn resolve_hermes_home_dir(home: &Path) -> PathBuf {
    hermes_env_dir().unwrap_or_else(|| home.join(HERMES_DEFAULT_REL))
}

pub(crate) fn hermes_home_path(file: &str) -> PathPattern {
    match hermes_env_dir() {
        Some(dir) => PathPattern::Absolute(dir.join(file).to_string_lossy().into_owned()),
        None => PathPattern::home(format!("{HERMES_DEFAULT_REL}/{file}")),
    }
}

fn home_path(rel: &str) -> PathPattern {
    rel.strip_prefix(".hermes/")
        .map_or_else(|| PathPattern::home(rel), hermes_home_path)
}

fn scoped(scope: SyncScope, (global, project): ScopedPaths) -> Option<PathPattern> {
    match scope {
        SyncScope::Global => Some(home_path(global)),
        SyncScope::Project => project.map(PathPattern::project),
    }
}

fn route(path: PathPattern, agents: &[&str], projection: Option<NativePlacement>) -> WriteRoute {
    WriteRoute {
        path,
        additional_path: None,
        agents: agents.iter().map(|id| (*id).to_owned()).collect(),
        projection,
    }
}

pub(crate) fn opencode_home_path(file: &str) -> PathPattern {
    if let Some(path) = std::env::var_os("XDG_CONFIG_HOME")
        .map(std::path::PathBuf::from)
        .filter(|path| path.is_absolute())
        .and_then(|path| path.join("opencode").join(file).to_str().map(str::to_owned))
    {
        return PathPattern::Absolute(path);
    }
    PathPattern::home(format!(".config/opencode/{file}"))
}

impl Profile {
    fn target(
        &self,
        scope: SyncScope,
        asset: ConfigAsset,
        caps: AgentCapabilities,
    ) -> Option<ConfigTarget> {
        let (paths, namespace) = match asset {
            ConfigAsset::Mcp if self.id == "hermes" && caps.hermes_mcp_json => {
                ((".hermes/mcp.json", None), MCP_SERVERS)
            }
            ConfigAsset::Mcp if self.id == "mimo" && caps.mimo_mcp_settings => {
                ((".mimo/settings.json", None), MCP_SERVERS)
            }
            ConfigAsset::Mcp => (self.mcp, self.mcp_key),
            // OpenCode 的 Hook 由插件公开；原生 `plugin` 是数组而不是 `hooks` 映射。
            ConfigAsset::Hook if self.id == "opencode" => (self.mcp, &[][..]),
            ConfigAsset::Hook if self.id == "hermes" && caps.hermes_hooks_yaml => {
                ((".hermes/config.yaml", None), &["hooks"][..])
            }
            ConfigAsset::Hook => (self.hooks?, &["hooks"][..]),
        };
        let format = if paths.0.ends_with(".yaml") {
            ConfigFormat::HermesYaml
        } else if paths.0.ends_with(".toml") {
            ConfigFormat::Toml
        } else {
            ConfigFormat::Jsonc
        };
        let path = if self.id == "opencode" && scope == SyncScope::Global {
            opencode_home_path("opencode.json")
        } else {
            scoped(scope, paths)?
        };
        Some(ConfigTarget {
            path,
            additional_path: None,
            format,
            namespace,
        })
    }
}

/// AGENTS.md 是 Codex/Hermes 的项目候选；OpenCode 只在同一规则覆盖全部读者时复用它。
pub fn rule_routes(ctx: &PathCtx, scope: SyncScope, targets: &BTreeSet<String>) -> Vec<WriteRoute> {
    let mut routes = Vec::new();
    for profile in PROFILES.iter().filter(|p| targets.contains(p.id)) {
        if scope == SyncScope::Global && profile.id == "opencode" {
            routes.push(route(opencode_home_path("AGENTS.md"), &["opencode"], None));
            continue;
        }
        if scope == SyncScope::Project
            && matches!(profile.id, "codex" | "hermes" | "opencode" | "cursor-agent")
        {
            continue;
        }
        if let Some(path) = scoped(scope, profile.rules) {
            let mut route = route(path, &[profile.id], None);
            if profile.id == "agy"
                && scope == SyncScope::Global
                && ctx.home.join(AGY_IDE_CONFIG).is_dir()
            {
                route.additional_path = Some(PathPattern::home(AGY_IDE_RULES));
            }
            routes.push(route);
        }
    }
    if scope == SyncScope::Project {
        if targets.contains("codex") || targets.contains("hermes") {
            routes.push(route(
                PathPattern::project("AGENTS.md"),
                &["codex", "hermes", "opencode"],
                None,
            ));
        }
        if targets.contains("opencode") {
            routes.push(route(
                PathPattern::project(".opencode/arbiter-rules.md"),
                &["opencode"],
                None,
            ));
        }
        if targets.contains("cursor-agent") {
            routes.push(route(
                PathPattern::project(".cursor/rules/arbiter.mdc"),
                &["cursor-agent"],
                None,
            ));
        }
    }
    routes
}

pub fn skill_root(agent: &str, scope: SyncScope) -> Option<PathPattern> {
    if agent == "opencode" && scope == SyncScope::Global {
        return Some(opencode_home_path("skills"));
    }
    scoped(scope, PROFILES.iter().find(|p| p.id == agent)?.skills)
}

pub fn config_target(
    agent: &str,
    ctx: &PathCtx,
    scope: SyncScope,
    asset: ConfigAsset,
    caps: AgentCapabilities,
) -> io::Result<Option<ConfigTarget>> {
    let Some(mut target) = PROFILES
        .iter()
        .find(|p| p.id == agent)
        .and_then(|p| p.target(scope, asset, caps))
    else {
        return Ok(None);
    };
    if agent == "opencode" {
        let jsonc = match scope {
            SyncScope::Project => PathPattern::project("opencode.jsonc"),
            SyncScope::Global => opencode_home_path("opencode.jsonc"),
        };
        if jsonc.resolve(ctx).try_exists()? {
            target.path = jsonc;
        }
    }
    if agent == "agy"
        && scope == SyncScope::Global
        && asset == ConfigAsset::Mcp
        && ctx.home.join(AGY_IDE_CONFIG).is_dir()
    {
        target.additional_path = Some(PathPattern::home(AGY_IDE_MCP));
    }
    Ok(Some(target))
}

pub(crate) fn read_specs() -> Vec<AgentReadSpec> {
    let (h, p) = (home_path, PathPattern::project);
    PROFILES
        .iter()
        .map(|profile| {
            let mut auto = vec![];
            for (paths, is_directory) in [
                (profile.rules, false),
                (profile.skills, true),
                (profile.mcp, false),
            ]
            .into_iter()
            .chain(profile.hooks.map(|paths| (paths, false)))
            {
                let global = if profile.id == "opencode" {
                    opencode_home_path(paths.0.strip_prefix(".config/opencode/").unwrap())
                } else {
                    h(paths.0)
                };
                auto.extend(
                    std::iter::once(global)
                        .chain(paths.1.map(p))
                        .map(|path| if is_directory { path.tree() } else { path }),
                );
            }
            let mut fallback = vec![];
            match profile.id {
                "claude" => auto.extend([
                    p(".claude/CLAUDE.md"),
                    h(".claude/settings.local.json"),
                    p(".claude/settings.local.json"),
                ]),
                "codex" => auto.extend([
                    h(".codex/AGENTS.override.md"),
                    p("AGENTS.override.md"),
                    p(".codex/config.toml"),
                ]),
                "agy" => auto.extend([
                    h(".gemini/AGENTS.md"),
                    h(".gemini/GEMINI.md"),
                    h(".gemini/config/rules").tree(),
                    h(".gemini/antigravity/rules").tree(),
                    h(AGY_IDE_SKILLS).tree(),
                    h(".gemini/antigravity-cli/skills").tree(),
                    h(".gemini/skills").tree(),
                    h(AGY_IDE_MCP),
                    p("AGENTS.md"),
                    p("GEMINI.md"),
                    p(".agents/skills").tree(),
                    p(".agent/rules").tree(),
                    h(".gemini/config/plugins").tree(),
                    p(".agents/plugins").tree(),
                ]),
                "cursor-agent" => auto.extend([
                    p("AGENTS.md"),
                    h(".cursor/rules").tree(),
                    p(".cursor/rules").tree(),
                ]),
                "opencode" => {
                    auto.extend([
                        p("AGENTS.md"),
                        p("opencode.jsonc"),
                        opencode_home_path("opencode.jsonc"),
                        opencode_home_path("hooks").tree(),
                        p(".agents/skills").tree(),
                        h(".agents/skills").tree(),
                        p(".claude/skills").tree(),
                        h(".claude/skills").tree(),
                    ]);
                    fallback.extend([
                        (NotExists(p("AGENTS.md")), p("CLAUDE.md")),
                        (
                            NotExists(opencode_home_path("AGENTS.md")),
                            h(".claude/CLAUDE.md"),
                        ),
                    ]);
                }
                "mimo" => auto.push(h(".mimo/settings.json")),
                "hermes" => auto.push(hermes_home_path("mcp.json")),
                _ => {}
            }
            let mut exclusive = if profile.id == "opencode" {
                vec![]
            } else {
                vec![h(profile.rules.0)]
            };
            if let Some(path) = profile.rules.1.filter(|path| *path != "AGENTS.md") {
                exclusive.push(p(path));
            }
            AgentReadSpec {
                agent_id: profile.id.into(),
                auto_read_paths: auto,
                conditional_fallback_read_paths: fallback,
                exclusive_write_paths: exclusive,
            }
        })
        .collect()
}

pub(crate) fn config_dir(agent: &str) -> Option<&'static str> {
    PROFILES.iter().find(|p| p.id == agent).map(|p| p.dir)
}

impl NativeAdapter {
    pub fn for_context(ctx: &PathCtx) -> io::Result<Self> {
        let mut adapter = Self::default();
        for profile in PROFILES {
            for scope in [SyncScope::Global, SyncScope::Project] {
                for asset in [ConfigAsset::Mcp, ConfigAsset::Hook] {
                    if let Some(target) = profile.target(scope, asset, AgentCapabilities::default())
                    {
                        adapter.bind_config(&target.path.resolve(ctx), target.format)?;
                    }
                }
            }
        }
        for path in [
            hermes_home_path("mcp.json"),
            PathPattern::home(".mimo/settings.json"),
            PathPattern::home(AGY_IDE_MCP),
            opencode_home_path("opencode.jsonc"),
            PathPattern::project("opencode.jsonc"),
        ] {
            adapter.bind_config(&path.resolve(ctx), ConfigFormat::Jsonc)?;
        }
        Ok(adapter)
    }
}
