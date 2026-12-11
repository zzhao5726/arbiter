//! 文件适配器只生成局部修改；授权、快照、归属及撤销顺序由 `SyncEngine` 负责。

mod jsonc;
mod markdown;
mod skill;
mod toml;
mod yaml;

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io;
use std::ops::Range;
use std::path::{Path, PathBuf};

use crate::{
    AgentCapabilities, AppliedEntry, ConfigAsset, ManagedKind, NativePlacement, PathCtx, Placement,
    PreparedPatch, RouteLink, SyncScope, TargetAdapter, TargetState, config_target, physical_path,
    sha256_hex,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ConfigFormat {
    Jsonc,
    Toml,
    HermesYaml,
}

/// 转义后的对象键路径，可在同一个 settings 文件内并存 MCP、Hooks 等不同命名空间。
/// `segments` 中的点、斜杠不被解释为新的层级。
pub fn config_key(segments: &[&str]) -> String {
    segments.iter().fold(String::new(), |mut key, part| {
        key.push('/');
        key.push_str(&part.replace('~', "~0").replace('/', "~1"));
        key
    })
}

/// 定位原生 JSON 数组的一个完整条目（例如 `hooks.PreToolUse` 下的单条 hook）。
/// 同一数组的其他条目不受 apply/rollback 影响。更改 payload 会生成新定位键。
pub fn json_array_member(segments: &[&str], payload: &[u8]) -> io::Result<String> {
    if segments.is_empty() {
        return Err(invalid("JSON array requires a named path"));
    }
    let value: serde_json::Value = serde_json::from_slice(payload).map_err(invalid)?;
    Ok(format!(
        "{}/~2{}",
        config_key(segments),
        jsonc::value_hash(&value)?
    ))
}

fn segments(key: &str) -> io::Result<Vec<String>> {
    let parts: Vec<_> = key
        .strip_prefix('/')
        .ok_or_else(|| invalid("config key must start with '/'"))?
        .split('/')
        .map(|part| part.replace("~1", "/").replace("~0", "~"))
        .collect();
    if parts.iter().any(String::is_empty)
        || config_key(&parts.iter().map(String::as_str).collect::<Vec<_>>()) != key
    {
        return Err(invalid("invalid config key"));
    }
    Ok(parts)
}

#[derive(Default)]
pub struct NativeAdapter {
    formats: BTreeMap<PathBuf, ConfigFormat>,
}

impl NativeAdapter {
    /// 物理目标的格式声明优先于扩展名，支持原生路径指向不同扩展名的现有符号链接。
    pub fn bind_config(&mut self, path: &Path, format: ConfigFormat) -> io::Result<()> {
        let path = physical_path(path)?;
        if self.formats.get(&path).is_some_and(|old| *old != format) {
            return Err(invalid("conflicting formats for the same physical config"));
        }
        self.formats.insert(path, format);
        Ok(())
    }

    fn format(&self, path: &Path) -> io::Result<ConfigFormat> {
        self.formats.get(path).copied().map_or_else(
            || match path.extension().and_then(|ext| ext.to_str()) {
                Some("json" | "jsonc") => Ok(ConfigFormat::Jsonc),
                Some("toml") => Ok(ConfigFormat::Toml),
                Some("yaml" | "yml") => Ok(ConfigFormat::HermesYaml),
                _ => Err(invalid(format!(
                    "unsupported config format: {}",
                    path.display()
                ))),
            },
            Ok,
        )
    }
}

pub struct FilePatch {
    expected_hash: Option<String>,
    bytes: Option<Vec<u8>>,
}

pub enum NativePatch {
    File(FilePatch),
    Skills(skill::SkillPatch),
}

pub(crate) const OPENCODE_RULE_REF: &[u8] = br#"".opencode/arbiter-rules.md""#;

pub(crate) fn opencode_rule_key() -> String {
    json_array_member(&["instructions"], OPENCODE_RULE_REF).expect("static JSON string")
}

fn read(path: &Path) -> io::Result<Option<Vec<u8>>> {
    match fs::symlink_metadata(path) {
        Ok(meta) if meta.is_file() => fs::read(path).map(Some),
        Ok(_) => Err(invalid(format!("not a regular file: {}", path.display()))),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
    }
}

fn hash(bytes: Option<&[u8]>) -> Option<String> {
    bytes.map(sha256_hex)
}

fn text(bytes: &[u8]) -> io::Result<&str> {
    std::str::from_utf8(bytes).map_err(invalid)
}

fn invalid(error: impl std::fmt::Display) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, error.to_string())
}

fn newline(source: &str) -> &'static str {
    if source
        .find('\n')
        .is_some_and(|i| source[..i].ends_with('\r'))
    {
        "\r\n"
    } else {
        "\n"
    }
}

fn splice(source: &mut String, mut edits: Vec<(Range<usize>, String)>) -> io::Result<()> {
    edits.sort_by_key(|(range, _)| (range.start, range.end));
    let mut end = source.len();
    for (range, value) in edits.into_iter().rev() {
        if range.end > end || source.get(range.clone()).is_none() {
            return Err(invalid("overlapping or invalid splice spans"));
        }
        end = range.start;
        source.replace_range(range, &value);
    }
    Ok(())
}

fn old_names(previous: Option<&AppliedEntry>) -> BTreeSet<&str> {
    previous
        .into_iter()
        .flat_map(|p| p.items.values().map(|item| item.name.as_str()))
        .collect()
}

impl TargetAdapter for NativeAdapter {
    type Patch = NativePatch;

    fn route_link(
        &self,
        ctx: &PathCtx,
        scope: SyncScope,
        path: &Path,
    ) -> io::Result<Option<RouteLink>> {
        if scope != SyncScope::Project
            || physical_path(&ctx.proj_dir.join(".opencode/arbiter-rules.md"))? != path
        {
            return Ok(None);
        }
        let target = config_target(
            "opencode",
            ctx,
            scope,
            ConfigAsset::Mcp,
            AgentCapabilities::default(),
        )?
        .unwrap();
        Ok(Some(RouteLink {
            path: physical_path(&target.path.resolve(ctx))?,
            projection: NativePlacement {
                name: opencode_rule_key(),
                content: OPENCODE_RULE_REF.to_vec(),
            },
        }))
    }

    fn inspect(&self, path: &Path, kind: ManagedKind) -> io::Result<TargetState> {
        if kind == ManagedKind::Directory {
            return skill::inspect(path);
        }
        let raw = read(path)?;
        let mut state = TargetState {
            hash: hash(raw.as_deref()),
            names: BTreeSet::new(),
            has_fence: false,
        };
        match kind {
            ManagedKind::Fence => {
                state.has_fence =
                    markdown::fence(text(raw.as_deref().unwrap_or_default())?)?.is_some();
            }
            ManagedKind::ConfigKey => {
                let source = text(raw.as_deref().unwrap_or_default())?;
                state.names = match self.format(path)? {
                    ConfigFormat::Jsonc => jsonc::names(source)?,
                    ConfigFormat::Toml => toml::names(source)?,
                    ConfigFormat::HermesYaml => yaml::names(source)?,
                };
            }
            _ => {
                return Err(invalid(
                    "this adapter handles Markdown fences and config keys only",
                ));
            }
        }
        Ok(state)
    }

    fn renamed_key(&self, kind: ManagedKind, name: &str, new_name: &str) -> Option<String> {
        if kind == ManagedKind::Directory {
            return crate::skills::valid_name(new_name).then(|| new_name.to_owned());
        }
        if new_name.is_empty() || kind != ManagedKind::ConfigKey || jsonc::is_member(name) {
            return None;
        }
        segments(name).ok()?;
        Some(format!(
            "{}{}",
            name.rsplit_once('/')?.0,
            config_key(&[new_name])
        ))
    }

    fn prepare(
        &self,
        path: &Path,
        kind: ManagedKind,
        before: &TargetState,
        previous: Option<&AppliedEntry>,
        placements: &[Placement<'_>],
    ) -> io::Result<PreparedPatch<Self::Patch>> {
        if kind == ManagedKind::Directory {
            return skill::prepare(path, before, previous, placements);
        }
        let raw = read(path)?;
        if hash(raw.as_deref()) != before.hash {
            return Err(invalid("target changed since inspection"));
        }
        let mut state = previous.map_or_else(BTreeSet::new, |p| p.adapter_state.clone());
        let source = text(raw.as_deref().unwrap_or_default())?;
        let (output, empty) = match kind {
            ManagedKind::Fence => markdown::patch(
                source,
                path.extension().is_some_and(|ext| ext == "mdc"),
                previous,
                placements,
                &mut state,
            )?,
            ManagedKind::ConfigKey => {
                let old = old_names(previous);
                match self.format(path)? {
                    ConfigFormat::Jsonc => jsonc::patch(source, &old, placements, &mut state)?,
                    ConfigFormat::Toml => toml::patch(source, &old, placements, &mut state)?,
                    ConfigFormat::HermesYaml => yaml::patch(source, &old, placements, &mut state)?,
                }
            }
            _ => return Err(invalid("unsupported native target kind")),
        };
        let bytes = if placements.is_empty()
            && (raw.is_none() || (empty && previous.is_some_and(|p| p.created_by_sync)))
        {
            None
        } else {
            Some(output.into_bytes())
        };
        Ok(PreparedPatch {
            after_hash: hash(bytes.as_deref()),
            adapter_state: state,
            patch: NativePatch::File(FilePatch {
                expected_hash: before.hash.clone(),
                bytes,
            }),
        })
    }

    fn backup_paths(&self, path: &Path, patch: &Self::Patch) -> Vec<PathBuf> {
        match patch {
            NativePatch::Skills(patch) => patch.backup_paths(path),
            NativePatch::File(_) => vec![path.to_owned()],
        }
    }

    fn commit(&self, path: &Path, patch: Self::Patch) -> io::Result<()> {
        let patch = match patch {
            NativePatch::File(patch) => patch,
            NativePatch::Skills(patch) => return skill::commit(path, patch),
        };
        if physical_path(path)? != path || hash(read(path)?.as_deref()) != patch.expected_hash {
            return Err(invalid("target changed before native patch commit"));
        }
        match patch.bytes {
            Some(bytes) => {
                arbiter_workspace::atomic_write_bytes(path, &bytes, true).map_err(io::Error::other)
            }
            None => fs::remove_file(path),
        }
    }
}
