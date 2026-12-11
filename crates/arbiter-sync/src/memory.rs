//! 解释 Memory Markdown 与本地轻量删除索引。

use std::{collections::BTreeMap, path::Path};

use serde::{Deserialize, Serialize};
use serde_json::Value;
use uuid::Uuid;
use zeroize::Zeroizing;

use crate::{
    backend::{Result, SyncError},
    filter::prepare_payload,
    manifest::ItemKey,
};

const PREFIX: &str = "library/memories/";
pub(crate) const INDEX: &str = "library/memories/_tombstones.json";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum MemoryScope {
    Global,
    Project,
    Agent,
}

impl MemoryScope {
    fn as_str(self) -> &'static str {
        match self {
            Self::Global => "global",
            Self::Project => "project",
            Self::Agent => "agent",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MemoryTombstone {
    pub scope: MemoryScope,
    pub updated_at: u64,
    pub deleted_at: u64,
}

impl MemoryTombstone {
    pub fn item_key(self, uuid: Uuid) -> Result<ItemKey> {
        ItemKey::new(format!("{PREFIX}{}/{uuid}.md", self.scope.as_str()))
    }
}

/// 本地索引的临时 JSON 适配形状。线上以 UUID 对应的独立清单项传输删除标记，不覆盖整份索引。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TombstoneIndex {
    #[serde(default)]
    pub tombstone_gc_before: Option<u64>,
    #[serde(default)]
    pub tombstones: BTreeMap<Uuid, MemoryTombstone>,
}

#[derive(Clone, Copy, PartialEq, Eq, Serialize)]
pub(crate) struct MemoryMeta {
    pub created_at: Option<u64>,
    pub updated_at: u64,
    pub deleted_at: Option<u64>,
}

impl MemoryMeta {
    pub fn order(self) -> (u64, bool, u64, u64) {
        (
            self.updated_at.max(self.deleted_at.unwrap_or(0)),
            self.deleted_at.is_some(),
            self.deleted_at.unwrap_or(0),
            self.updated_at,
        )
    }
}

pub(crate) fn identity(key: &ItemKey) -> Result<Option<(Uuid, MemoryScope)>> {
    let Some(path) = key.as_str().strip_prefix(PREFIX) else {
        return Ok(None);
    };
    let (scope, file) = path.split_once('/').ok_or(INVALID)?;
    let scope = match scope {
        "global" => MemoryScope::Global,
        "project" => MemoryScope::Project,
        "agent" => MemoryScope::Agent,
        _ => return Err(INVALID),
    };
    let name = file.strip_suffix(".md").ok_or(INVALID)?;
    let uuid = Uuid::parse_str(name).map_err(|_| INVALID)?;
    if name != uuid.hyphenated().to_string() {
        return Err(INVALID);
    }
    Ok(Some((uuid, scope)))
}

const INVALID: SyncError = SyncError::Invalid("Memory 路径或 frontmatter 字段无效");

fn frontmatter(bytes: &[u8]) -> Result<(BTreeMap<String, Value>, &str)> {
    let text = std::str::from_utf8(bytes).map_err(|_| INVALID)?;
    let (first, rest) = text.split_once('\n').ok_or(INVALID)?;
    if first.trim_end_matches('\r') != "---" {
        return Err(INVALID);
    }
    let mut offset = 0;
    for line in rest.split_inclusive('\n') {
        if line.trim_end_matches(['\r', '\n']) == "---" {
            let fields = serde_saphyr::from_str(&rest[..offset]).map_err(std::io::Error::other)?;
            return Ok((fields, &rest[offset + line.len()..]));
        }
        offset += line.len();
    }
    Err(INVALID)
}

pub(crate) fn parse(key: &ItemKey, bytes: &[u8]) -> Result<MemoryMeta> {
    let (fields, _) = frontmatter(bytes)?;
    read_meta(key, &fields)
}

fn read_meta(key: &ItemKey, fields: &BTreeMap<String, Value>) -> Result<MemoryMeta> {
    let (uuid, scope) = identity(key)?.ok_or(INVALID)?;
    let mut id_found = false;
    for field in ["uuid", "id"] {
        if let Some(value) = fields.get(field) {
            id_found = true;
            if value.as_str().and_then(|v| Uuid::parse_str(v).ok()) != Some(uuid) {
                return Err(INVALID);
            }
        }
    }
    if !id_found
        || fields
            .get("scope")
            .is_some_and(|value| value.as_str() != Some(scope.as_str()))
    {
        return Err(INVALID);
    }
    let timestamp = |field: &str| -> Result<Option<u64>> {
        match fields.get(field) {
            None | Some(Value::Null) => Ok(None),
            Some(value) => value.as_u64().map(Some).ok_or(INVALID),
        }
    };
    let created_at = timestamp("created_at")?;
    let updated_at = timestamp("updated_at")?.ok_or(INVALID)?;
    let deleted_at = timestamp("deleted_at")?;
    if (deleted_at.is_none() && created_at.is_none())
        || created_at
            .is_some_and(|created| created > updated_at || deleted_at.is_some_and(|d| d < created))
    {
        return Err(INVALID);
    }
    Ok(MemoryMeta {
        created_at,
        updated_at,
        deleted_at,
    })
}

fn write_frontmatter(mut fields: BTreeMap<String, Value>, body: &str) -> Result<Vec<u8>> {
    fields.values_mut().for_each(Value::sort_all_objects);
    let mut output = String::from("---\n");
    serde_saphyr::to_fmt_writer(&mut output, &fields).map_err(std::io::Error::other)?;
    if !output.ends_with('\n') {
        output.push('\n');
    }
    output.push_str("---\n");
    output.push_str(body);
    Ok(output.into_bytes())
}

/// 明确恢复时的时间必须领先删除标记，避免另一端重新合并旧 Tombstone。
pub(crate) fn restamp(key: &ItemKey, bytes: &[u8], updated_at: u64) -> Result<Zeroizing<Vec<u8>>> {
    let (mut fields, body) = frontmatter(bytes)?;
    let current = read_meta(key, &fields)?;
    if current.updated_at == updated_at && current.deleted_at.is_none() {
        return Ok(Zeroizing::new(bytes.to_vec()));
    }
    fields.insert("updated_at".into(), Value::from(updated_at));
    fields.remove("deleted_at");
    let output = Zeroizing::new(write_frontmatter(fields, body)?);
    prepare_payload(Path::new(key.as_str()), &output)?;
    Ok(output)
}

pub(crate) fn soft_delete(key: &ItemKey, bytes: &[u8], marker: MemoryTombstone) -> Result<Vec<u8>> {
    let (mut fields, body) = frontmatter(bytes)?;
    let current = read_meta(key, &fields)?;
    if current.deleted_at == Some(marker.deleted_at) && current.updated_at == marker.updated_at {
        return Ok(bytes.to_vec());
    }
    fields.insert("updated_at".into(), Value::from(marker.updated_at));
    fields.insert("deleted_at".into(), Value::from(marker.deleted_at));
    write_frontmatter(fields, body)
}
