//! 通过 RTK 原生处理器配置各 Agent 的命令压缩，统计保留 RTK JSON 契约。

use std::{collections::BTreeSet, fs, io, path::PathBuf, process::Command};

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::{
    AgentCapabilities, ConfigAsset, ConfigFormat, ConfigTarget, ConflictChoice, ConflictKind,
    DesiredItem, LibraryLayout, ManagedKind, NativeAdapter, PathCtx, PathPattern, SyncAction,
    SyncEngine, SyncReport, SyncRequest, SyncScope, WriteRoute, config_target, document,
    scope::resolve_executable,
};

const PREFIX: &str = "library-rtk/";
pub const HOOK_AGENTS: &[&str] = &["claude", "agy", "codex", "gemini"];

#[derive(Clone, Debug, Serialize)]
pub struct RtkStatus {
    pub executable: Option<PathBuf>,
    pub on_path: bool,
}

pub fn detect() -> RtkStatus {
    let on_path = resolve_executable("rtk").filter(|path| path.is_absolute());
    #[cfg(unix)]
    let fallback = || {
        let home = crate::user_home();
        [
            PathBuf::from("/opt/homebrew/bin/rtk"),
            PathBuf::from("/usr/local/bin/rtk"),
            home.join(".local/bin/rtk"),
            home.join(".cargo/bin/rtk"),
        ]
        .into_iter()
        .find(|path| crate::scope::is_executable(path))
    };
    #[cfg(not(unix))]
    let fallback = || None;
    RtkStatus {
        on_path: on_path.is_some(),
        executable: on_path.or_else(fallback),
    }
}

#[derive(Clone, Debug, Deserialize)]
pub struct RtkGainSummary {
    pub total_commands: u64,
    pub total_input: u64,
    pub total_output: u64,
    pub total_saved: u64,
    pub avg_savings_pct: f64,
    pub total_time_ms: u64,
    pub avg_time_ms: f64,
}

impl RtkStatus {
    pub fn version(&self) -> io::Result<String> {
        let bytes = self.output(&["--version"])?;
        String::from_utf8(bytes)
            .map(|version| version.trim().to_owned())
            .map_err(io::Error::other)
    }

    pub fn gain_summary(&self) -> io::Result<RtkGainSummary> {
        #[derive(Deserialize)]
        struct Gain {
            summary: RtkGainSummary,
        }
        let result: Gain = serde_json::from_slice(&self.output(&["gain", "--format", "json"])?)
            .map_err(io::Error::other)?;
        Ok(result.summary)
    }

    fn output(&self, args: &[&str]) -> io::Result<Vec<u8>> {
        let executable = self.executable.as_ref().ok_or_else(|| {
            io::Error::new(io::ErrorKind::NotFound, "rtk executable was not found")
        })?;
        let result = Command::new(executable).args(args).output()?;
        if !result.status.success() {
            return Err(io::Error::other(format!(
                "rtk {} exited {}: {}",
                args.join(" "),
                result.status,
                String::from_utf8_lossy(&result.stderr)
            )));
        }
        Ok(result.stdout)
    }
}

pub fn gain() -> io::Result<Value> {
    serde_json::from_slice(&detect().output(&["gain", "--format", "json"])?)
        .map_err(io::Error::other)
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct RtkSettings {
    #[serde(default)]
    pub agents: BTreeSet<String>,
}

pub struct RtkStore {
    layout: LibraryLayout,
}

impl RtkStore {
    pub fn new(layout: LibraryLayout) -> Self {
        Self { layout }
    }

    pub fn settings(&self) -> io::Result<RtkSettings> {
        match fs::read(self.layout.root().join("rtk.json")) {
            Ok(data) => serde_json::from_slice(&data).map_err(io::Error::other),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(RtkSettings::default()),
            Err(error) => Err(error),
        }
    }

    pub fn set_enabled(&self, agent: &str, enabled: bool) -> io::Result<()> {
        if !HOOK_AGENTS.contains(&agent) {
            return Err(io::Error::new(
                io::ErrorKind::Unsupported,
                format!("unsupported RTK agent: {agent}"),
            ));
        }
        self.layout.ensure()?;
        let _lock = document::write_lock(self.layout.root(), ".rtk.lock")?;
        let mut config = self.settings()?;
        let changed = if enabled {
            config.agents.insert(agent.to_owned())
        } else {
            config.agents.remove(agent)
        };
        if changed {
            let data = serde_json::to_vec_pretty(&config).map_err(io::Error::other)?;
            arbiter_workspace::atomic_write_bytes(
                &self.layout.root().join("rtk.json"),
                &data,
                true,
            )
            .map_err(io::Error::other)?;
        }
        Ok(())
    }

    pub fn preview(&self, ctx: &PathCtx, choices: &[ConflictChoice]) -> io::Result<SyncReport> {
        self.sync_for_agent(ctx, choices, None, SyncAction::Preview)
    }

    pub fn reconcile(&self, ctx: &PathCtx, choices: &[ConflictChoice]) -> io::Result<SyncReport> {
        self.sync_for_agent(ctx, choices, None, SyncAction::Apply)
    }

    pub fn sync_for_agent(
        &self,
        ctx: &PathCtx,
        choices: &[ConflictChoice],
        selected_agent: Option<&str>,
        action: SyncAction,
    ) -> io::Result<SyncReport> {
        let mut items = Vec::new();
        let detected = detect();
        let command = if !detected.on_path
            && let Some(path) = detected.executable
        {
            format!("'{}'", path.display().to_string().replace('\'', "'\\''"))
        } else {
            "rtk".to_owned()
        };
        let settings = if action == SyncAction::Rollback {
            RtkSettings::default()
        } else {
            self.settings()?
        };
        for agent in settings
            .agents
            .iter()
            .filter(|agent| selected_agent.is_none_or(|selected| selected == agent.as_str()))
        {
            let agent = agent.as_str();
            if agent == "agy" {
                let plugin_dir = ".gemini/config/plugins/arbiter-rtk";
                let hooks = ConfigTarget {
                    additional_path: None,
                    path: PathPattern::home(format!("{plugin_dir}/hooks.json")),
                    format: ConfigFormat::Jsonc,
                    namespace: &[],
                };
                items.push(item(
                    agent,
                    "rewrite",
                    hooks.key_route(
                        agent,
                        "arbiter-rtk",
                        encode(json!({
                            "enabled": true,
                            "PreToolUse": [group("run_command", &format!("{command} hook antigravity"))]
                        }))?,
                    ),
                ));
                let manifest = ConfigTarget {
                    additional_path: None,
                    path: PathPattern::home(format!("{plugin_dir}/plugin.json")),
                    format: ConfigFormat::Jsonc,
                    namespace: &[],
                };
                for (key, value) in [
                    ("name", "arbiter-rtk"),
                    ("version", "1.0.0"),
                    (
                        "description",
                        "RTK command output compression managed by Arbiter",
                    ),
                ] {
                    items.push(item(
                        agent,
                        key,
                        manifest.key_route(agent, key, encode(json!(value))?),
                    ));
                }
                continue;
            }
            let (event, matcher) = match agent {
                "claude" | "codex" => ("PreToolUse", "Bash"),
                "gemini" => ("BeforeTool", "run_shell_command"),
                _ => {
                    return Err(io::Error::new(
                        io::ErrorKind::Unsupported,
                        format!("unsupported RTK agent: {agent}"),
                    ));
                }
            };
            let target = config_target(
                agent,
                ctx,
                SyncScope::Global,
                ConfigAsset::Hook,
                AgentCapabilities::default(),
            )?
            .ok_or_else(|| document::invalid("missing agent Hook path"))?;
            let route = target.array_route(
                agent,
                event,
                encode(group(matcher, &format!("{command} hook {agent}")))?,
            )?;
            items.push(item(agent, "rewrite", route));
        }
        let engine = SyncEngine::new(self.layout.clone(), NativeAdapter::for_context(ctx)?);
        let request = SyncRequest {
            ctx,
            scope: SyncScope::Global,
            items: &items,
            conflict_choices: choices,
        };
        fn is_rtk(id: &str) -> bool {
            id.starts_with(PREFIX)
        }
        engine.sync_selected(&request, is_rtk, selected_agent, action)
    }
}

fn group(matcher: &str, command: &str) -> Value {
    json!({
        "matcher": matcher,
        "hooks": [{"type": "command", "command": command}]
    })
}

fn encode(value: Value) -> io::Result<Vec<u8>> {
    serde_json::to_vec(&value).map_err(io::Error::other)
}

fn item(agent: &str, key: &str, route: WriteRoute) -> DesiredItem {
    DesiredItem {
        id: format!("{PREFIX}{agent}/{key}"),
        name: key.to_owned(),
        kind: ManagedKind::ConfigKey,
        conflict_kind: ConflictKind::ConfigKey,
        targets: BTreeSet::from([agent.to_owned()]),
        routes: vec![route],
        content: Vec::new(),
        skip_session_for: BTreeSet::new(),
    }
}
