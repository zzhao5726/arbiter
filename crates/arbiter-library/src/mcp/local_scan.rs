//! 发现原生配置，导入由用户从预览结果逐项确认。

use std::{
    collections::BTreeMap,
    fs,
    io::{self, Read},
    path::{Path, PathBuf},
};

use serde::Deserialize;
use serde_json::Value;

use super::{McpServer, McpStore, McpTransport};
use crate::{
    LibraryLayout,
    assets::{InstructionKind, LibraryAssets},
    document,
    skills::SkillStore,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LocalConfigKind {
    Instructions,
    Skill,
    Mcp,
}

#[derive(Clone, Debug)]
pub struct LocalConfigItem {
    pub agent: String,
    pub name: String,
    pub path: PathBuf,
    pub kind: LocalConfigKind,
    server: Option<McpServer>,
}

impl LocalConfigItem {
    pub fn import(&self, layout: &LibraryLayout) -> io::Result<()> {
        match self.kind {
            LocalConfigKind::Instructions => {
                LibraryAssets::new(layout.clone()).import_instruction(
                    InstructionKind::Instruction,
                    &self.path.canonicalize()?,
                    None,
                    Default::default(),
                    0,
                )?;
            }
            LocalConfigKind::Skill => {
                SkillStore::new(layout.clone()).import_local(&self.path.canonicalize()?)?;
            }
            LocalConfigKind::Mcp => {
                let server = self.server.as_ref().expect("MCP item carries a server");
                McpStore::new(layout.clone()).update(|settings| {
                    if let Some(existing) = settings.servers.get(&server.id) {
                        let result = if existing == server {
                            Ok(())
                        } else {
                            Err(io::Error::new(
                                io::ErrorKind::AlreadyExists,
                                format!("资源库已存在 MCP 服务 {}", server.id),
                            ))
                        };
                        return (false, result);
                    }
                    settings.servers.insert(server.id.clone(), server.clone());
                    (true, Ok(()))
                })??;
            }
        }
        Ok(())
    }
}

#[derive(Clone, Debug, Default)]
pub struct LocalConfigScan {
    pub items: Vec<LocalConfigItem>,
    pub warnings: Vec<String>,
}

pub fn scan_local_agent_configs() -> io::Result<LocalConfigScan> {
    let home = crate::user_home();
    let opencode = std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
        .unwrap_or_else(|| home.join(".config"))
        .join("opencode");
    let mut scan = LocalConfigScan::default();
    let mut servers = BTreeMap::new();
    for (agent, dir, docs, configs, namespace) in [
        (
            "claude",
            home.join(".claude"),
            &["CLAUDE.md"][..],
            &[
                "settings.json",
                "settings.local.json",
                "mcp.json",
                ".claude.json",
            ][..],
            "mcpServers",
        ),
        (
            "codex",
            home.join(".codex"),
            &["AGENTS.md", "AGENTS.override.md"][..],
            &["config.toml"][..],
            "mcp_servers",
        ),
        (
            "hermes",
            crate::agents::resolve_hermes_home_dir(&home),
            &["AGENTS.md"][..],
            &["config.yaml"][..],
            "mcp_servers",
        ),
        (
            "agy",
            home.join(crate::agents::AGY_IDE_CONFIG),
            &[][..],
            &["mcp_config.json"][..],
            "mcpServers",
        ),
        (
            "agy",
            home.join(crate::agents::AGY_CLI_CONFIG),
            &["AGENTS.md"][..],
            &["mcp_config.json"][..],
            "mcpServers",
        ),
        (
            "grok",
            home.join(".grok"),
            &["AGENTS.md", "GROK.md"][..],
            &["mcp.json", "config.toml"][..],
            "mcp_servers",
        ),
        (
            "opencode",
            opencode,
            &["AGENTS.md"][..],
            &["opencode.json", "opencode.jsonc"][..],
            "mcp",
        ),
    ] {
        for doc in docs {
            let path = dir.join(doc);
            if path.is_file() {
                scan.push_path(agent, path, LocalConfigKind::Instructions);
            }
        }
        scan.scan_dir(agent, &dir.join("skills"), LocalConfigKind::Skill);
        if matches!(agent, "agy" | "grok") {
            scan.scan_dir(agent, &dir.join("rules"), LocalConfigKind::Instructions);
        }
        for config in configs {
            let path = if *config == ".claude.json" {
                home.join(config)
            } else {
                dir.join(config)
            };
            match read_mcp(&path, namespace) {
                Ok(found) => {
                    for (id, config) in found {
                        // Antigravity CLI 和 IDE 分别读取自己的文件，不是同一配置的覆盖层。
                        let key = (agent, id.clone(), (agent == "agy").then(|| path.clone()));
                        match to_server(&id, config) {
                            Ok(Some(server)) => {
                                servers.insert(
                                    key,
                                    LocalConfigItem {
                                        agent: agent.to_owned(),
                                        name: id,
                                        path: path.clone(),
                                        kind: LocalConfigKind::Mcp,
                                        server: Some(server),
                                    },
                                );
                            }
                            Ok(None) => {
                                servers.remove(&key);
                            }
                            Err(error) => scan
                                .warnings
                                .push(format!("{} [{id}]: {error}", path.display())),
                        }
                    }
                }
                Err(error) if error.kind() == io::ErrorKind::NotFound => {}
                Err(error) => scan.warnings.push(format!("{}: {error}", path.display())),
            }
        }
    }
    scan.items.extend(servers.into_values());
    scan.items
        .sort_by(|a, b| (&a.agent, &a.path, &a.name).cmp(&(&b.agent, &b.path, &b.name)));
    Ok(scan)
}

impl LocalConfigScan {
    fn push_path(&mut self, agent: &str, path: PathBuf, kind: LocalConfigKind) {
        if let Some(name) = path
            .file_stem()
            .and_then(|name| name.to_str())
            .map(str::to_owned)
        {
            self.items.push(LocalConfigItem {
                agent: agent.to_owned(),
                name,
                path,
                kind,
                server: None,
            });
        }
    }

    fn scan_dir(&mut self, agent: &str, dir: &Path, kind: LocalConfigKind) {
        match fs::read_dir(dir) {
            Ok(entries) => {
                for entry in entries {
                    match entry {
                        Ok(entry) => {
                            let path = entry.path();
                            let candidate = match kind {
                                LocalConfigKind::Skill => path.join("SKILL.md").is_file(),
                                LocalConfigKind::Instructions => {
                                    path.extension().is_some_and(|ext| ext == "md")
                                        && path.is_file()
                                }
                                LocalConfigKind::Mcp => unreachable!("MCP is not a file tree"),
                            };
                            if candidate {
                                self.push_path(agent, path, kind);
                            }
                        }
                        Err(error) => self.warnings.push(format!("{}: {error}", dir.display())),
                    }
                }
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => self.warnings.push(format!("{}: {error}", dir.display())),
        }
    }
}

fn read_mcp(path: &Path, namespace: &str) -> io::Result<BTreeMap<String, Value>> {
    const MAX_CONFIG: u64 = 4 * 1024 * 1024;
    if !fs::metadata(path)?.is_file() {
        return Err(document::invalid("原生 MCP 配置应为普通文件"));
    }
    let mut source = String::new();
    fs::File::open(path)?
        .take(MAX_CONFIG + 1)
        .read_to_string(&mut source)?;
    if source.len() as u64 > MAX_CONFIG {
        return Err(document::invalid("原生 MCP 配置超过大小限制"));
    }
    let extension = path.extension().and_then(|extension| extension.to_str());
    let mut config: Value = if extension == Some("toml") {
        toml_edit::de::from_str(&source).map_err(io::Error::other)?
    } else if extension == Some("yaml") {
        // 空文档没有任何 MCP 配置，按空表处理。
        let Some(config) = serde_saphyr::from_multiple::<Value>(&source)
            .map_err(io::Error::other)?
            .into_iter()
            .next()
        else {
            return Ok(BTreeMap::new());
        };
        config
    } else {
        jsonc_parser::parse_to_serde_value(&source, &Default::default())
            .map_err(io::Error::other)?
    };
    let Some(entries) = config.as_object_mut().and_then(|config| {
        config.remove(namespace).or_else(|| {
            (namespace == "mcp_servers")
                .then(|| config.remove("mcpServers"))
                .flatten()
        })
    }) else {
        return Ok(BTreeMap::new());
    };
    // YAML 中 `mcp_servers:` 留空解析为 null，与缺键等价
    if entries.is_null() {
        return Ok(BTreeMap::new());
    }
    serde_json::from_value(entries).map_err(io::Error::other)
}

#[derive(Deserialize)]
#[serde(untagged)]
enum NativeCommand {
    Name(String),
    Argv(Vec<String>),
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct NativeServer {
    enabled: Option<bool>,
    disabled: bool,
    #[serde(rename = "type")]
    transport: Option<String>,
    command: Option<NativeCommand>,
    args: Vec<String>,
    #[serde(alias = "environment")]
    env: BTreeMap<String, String>,
    env_vars: Vec<String>,
    url: Option<String>,
    #[serde(rename = "httpUrl")]
    http_url: Option<String>,
    #[serde(rename = "serverUrl")]
    server_url: Option<String>,
    headers: BTreeMap<String, String>,
    http_headers: BTreeMap<String, String>,
    env_http_headers: BTreeMap<String, String>,
    bearer_token_env_var: Option<String>,
    bearer_token_file: Option<String>,
}

fn to_server(id: &str, config: Value) -> io::Result<Option<McpServer>> {
    if id == super::ROUTER_NAME || !config.is_object() {
        return Ok(None);
    }
    let mut config: NativeServer = serde_json::from_value(config).map_err(io::Error::other)?;
    if config.enabled == Some(false) || config.disabled {
        return Ok(None);
    }
    let transport = if let Some(command) = config.command {
        let (command, args) = match command {
            NativeCommand::Name(name) => (name, config.args),
            NativeCommand::Argv(argv) => {
                let mut args = argv.into_iter();
                let name = args
                    .next()
                    .ok_or_else(|| document::invalid("MCP 命令为空"))?;
                (name, args.collect())
            }
        };
        for key in config.env_vars {
            if let Ok(value) = std::env::var(&key) {
                config.env.entry(key).or_insert(value);
            }
        }
        McpTransport::Stdio {
            command,
            args,
            env: config.env,
        }
    } else {
        let sse = config.transport.as_deref() == Some("sse");
        let url = config
            .http_url
            .or(config.server_url)
            .or(config.url)
            .ok_or_else(|| document::invalid("MCP 服务缺少命令或地址"))?;
        if config.bearer_token_file.is_some() {
            return Err(document::invalid(
                "请在资源库表单中为凭据文件认证的 MCP 服务配置请求头",
            ));
        }
        config.headers.extend(config.http_headers);
        for (header, key) in config.env_http_headers {
            let value = std::env::var(&key).map_err(io::Error::other)?;
            config.headers.insert(header, value);
        }
        if let Some(key) = config.bearer_token_env_var {
            let token = std::env::var(&key).map_err(io::Error::other)?;
            config
                .headers
                .insert("Authorization".into(), format!("Bearer {token}"));
        }
        if sse {
            McpTransport::Sse {
                url,
                headers: config.headers,
            }
        } else {
            McpTransport::StreamableHttp {
                url,
                headers: config.headers,
            }
        }
    };
    let server = McpServer {
        id: id.to_owned(),
        targets: Default::default(),
        transport,
        always_load: false,
        always_load_tools: Default::default(),
    };
    server.validate()?;
    Ok(Some(server))
}
