//! 纯文件记忆。调用方负责绑定主体；存储在同一持久化锁内解析、授权并提交写请求。

use std::{
    cmp::Reverse,
    fs, io,
    path::{Path, PathBuf},
};

use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::{LibraryLayout, document, unix_now};

mod maintenance;
mod search;
mod vectors;
pub use maintenance::{
    DistillCandidate, DistillConfig, DistillRequest, DistillResult, DistillStatus, DistillStore,
    TidyPolicy, TidyReport, TidySuggestion,
};
pub use search::{MemorySearch, MemorySearchItem, MemorySearchResult, SearchMode};
pub use vectors::{ModelStatus, download_model, model_status};

pub const DEFAULT_DIGEST_BUDGET: usize = 2000;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MemoryScope {
    Global,
    Project,
    Agent,
}

impl MemoryScope {
    const ALL: [Self; 3] = [Self::Global, Self::Project, Self::Agent];

    fn directory(self) -> &'static str {
        match self {
            Self::Global => "global",
            Self::Project => "project",
            Self::Agent => "agent",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MemoryKind {
    Profile,
    Preference,
    Rule,
    Fact,
    Reference,
    Procedure,
    Episode,
}

impl MemoryKind {
    pub fn default_scope(self) -> MemoryScope {
        match self {
            Self::Profile | Self::Preference | Self::Rule => MemoryScope::Global,
            Self::Fact | Self::Reference | Self::Procedure | Self::Episode => MemoryScope::Project,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MemoryOwner {
    pub scope: MemoryScope,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project_key: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_id: Option<String>,
}

impl MemoryOwner {
    /// 自动落点仅使用可信会话绑定。显式请求的归属仍须经 `create_authorized` 校验。
    pub fn for_scope(scope: MemoryScope, audience: MemoryAudience<'_>) -> Self {
        Self {
            scope,
            project_key: (scope != MemoryScope::Global)
                .then_some(audience.project_key)
                .flatten()
                .map(str::to_owned),
            agent_id: (scope != MemoryScope::Global)
                .then_some(audience.agent_id)
                .flatten()
                .map(str::to_owned),
        }
    }

    fn validate(&self) -> io::Result<()> {
        if self
            .project_key
            .iter()
            .chain(&self.agent_id)
            .any(|s| s.trim().is_empty() || s.chars().any(char::is_control))
            || match self.scope {
                MemoryScope::Global => self.project_key.is_some(),
                MemoryScope::Project => self.project_key.is_none(),
                MemoryScope::Agent => self.agent_id.is_none(),
            }
        {
            return Err(document::invalid("invalid Memory ownership"));
        }
        Ok(())
    }
}

/// `None` 表示没有该绑定，不表示可以读取任意项目或 Agent。
#[derive(Clone, Copy, Debug, Default)]
pub struct MemoryAudience<'a> {
    pub project_key: Option<&'a str>,
    pub agent_id: Option<&'a str>,
}

impl MemoryAudience<'_> {
    pub fn allows(self, owner: &MemoryOwner) -> bool {
        owner
            .project_key
            .as_deref()
            .is_none_or(|key| self.project_key == Some(key))
            && owner
                .agent_id
                .as_deref()
                .is_none_or(|id| self.agent_id == Some(id))
    }
}

/// 从可信项目目录派生跨设备项目键。没有网络远端的项目只在本机复用。
pub fn project_key(path: &Path) -> io::Result<String> {
    let canonical = legacy_project_key(path)?;
    let root = Path::new(&canonical);
    let git = |args: &[&str]| {
        let mut command = std::process::Command::new(if cfg!(windows) {
            "git.exe"
        } else {
            "/usr/bin/git"
        });
        command
            .current_dir(root)
            .env_remove("GIT_DIR")
            .env_remove("GIT_WORK_TREE")
            .env_remove("GIT_COMMON_DIR");
        let result = command.args(args).output().ok()?;
        result
            .status
            .success()
            .then(|| String::from_utf8(result.stdout).ok())
            .flatten()
    };
    if let Some(top_level) = git(&["rev-parse", "--show-toplevel"])
        && let Ok(top) = fs::canonicalize(top_level.trim_end_matches(['\r', '\n']))
        && let Ok(relative) = root.strip_prefix(top)
        && let Some(remotes) = git(&["config", "--local", "--get-regexp", r"^remote\..*\.url$"])
    {
        let mut repos = remotes
            .lines()
            .filter_map(|line| {
                let (key, url) = line.split_once(' ')?;
                let remote = key.strip_prefix("remote.")?.strip_suffix(".url")?;
                Some((remote, normalized_remote(url)?))
            })
            .collect::<Vec<_>>();
        repos.sort();
        repos.dedup();
        let identity = repos
            .iter()
            .find(|(remote, _)| *remote == "origin")
            .or_else(|| repos.iter().find(|(remote, _)| *remote == "upstream"))
            .or_else(|| (repos.len() == 1).then(|| &repos[0]));
        if let Some((_, repo)) = identity {
            let subproject = relative
                .components()
                .map(|part| part.as_os_str().to_string_lossy())
                .collect::<Vec<_>>()
                .join("/");
            return Ok(format!(
                "repo-v1:{}",
                crate::sha256_hex(format!("{repo}\0{subproject}").as_bytes())
            ));
        }
    }
    Ok(format!(
        "local-v1:{}",
        crate::sha256_hex(canonical.as_bytes())
    ))
}

/// 只读管理入口为旧的绝对路径型条目构造原键；新会话及令牌绑定使用 `project_key`。
pub fn legacy_project_key(path: &Path) -> io::Result<String> {
    if !path.is_absolute() {
        return Err(document::invalid("project root must be absolute"));
    }
    let root = fs::canonicalize(path)?;
    if !root.is_dir() {
        return Err(document::invalid("project root is not a directory"));
    }
    root.into_os_string()
        .into_string()
        .map_err(|_| document::invalid("project root is not UTF-8"))
}

fn normalized_remote(remote: &str) -> Option<String> {
    let remote = remote.trim();
    let (host, port, path) = if remote.contains("://") {
        let url = url::Url::parse(remote).ok()?;
        if !matches!(url.scheme(), "http" | "https" | "ssh" | "git") {
            return None;
        }
        let port = url
            .port()
            .filter(|port| !matches!((url.scheme(), port), ("ssh", 22) | ("git", 9418)));
        (
            url.host_str()?.to_ascii_lowercase(),
            port,
            url.path().to_owned(),
        )
    } else {
        let (authority, path) = remote.split_once(':')?;
        let host = authority
            .rsplit_once('@')
            .map_or(authority, |(_, host)| host);
        if host.is_empty()
            || !host
                .bytes()
                .all(|ch| ch.is_ascii_alphanumeric() || b".-".contains(&ch))
        {
            return None;
        }
        (host.to_ascii_lowercase(), None, path.to_owned())
    };
    let path = path.trim_matches('/');
    let path = path.strip_suffix(".git").unwrap_or(path);
    if path.is_empty() || path.chars().any(char::is_control) {
        return None;
    }
    let port = port.map_or_else(String::new, |port| format!(":{port}"));
    Some(format!("{host}{port}/{path}"))
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MemoryMetadata {
    pub id: Uuid,
    pub scope: MemoryScope,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project_key: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_id: Option<String>,
    pub kind: MemoryKind,
    #[serde(default)]
    pub tags: Vec<String>,
    pub title: String,
    pub created_at: u64,
    pub updated_at: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub deleted_at: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub delete_reason: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_session_id: Option<String>,
}

impl MemoryMetadata {
    pub fn owner(&self) -> MemoryOwner {
        MemoryOwner {
            scope: self.scope,
            project_key: self.project_key.clone(),
            agent_id: self.agent_id.clone(),
        }
    }
}

#[derive(Clone, Debug)]
pub struct MemoryRecord {
    pub metadata: MemoryMetadata,
    pub content: String,
    pub path: PathBuf,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct NewMemory {
    pub kind: MemoryKind,
    pub content: String,
    pub title: Option<String>,
    pub tags: Vec<String>,
    pub owner: MemoryOwner,
}

impl NewMemory {
    pub fn auto(
        kind: MemoryKind,
        content: impl Into<String>,
        audience: MemoryAudience<'_>,
    ) -> Self {
        Self {
            kind,
            content: content.into(),
            title: None,
            tags: vec![],
            owner: MemoryOwner::for_scope(kind.default_scope(), audience),
        }
    }
}

/// 只允许修改正文与元数据。`kind` 改变也不重新自动分流。
#[derive(Clone, Debug, Default)]
pub struct MemoryPatch {
    pub content: Option<String>,
    pub kind: Option<MemoryKind>,
    pub title: Option<String>,
    pub tags: Option<Vec<String>>,
}

/// 区分未声明和显式清空；网关应保留请求字段的 presence（例如 `null` 为 `Some(None)`）。
#[derive(Clone, Debug, Default)]
pub struct MemoryOwnerClaims<'a> {
    pub scope: Option<MemoryScope>,
    pub project_key: Option<Option<&'a str>>,
    pub agent_id: Option<Option<&'a str>>,
}

impl MemoryOwnerClaims<'_> {
    fn matches(&self, owner: &MemoryOwner) -> bool {
        self.scope.is_none_or(|v| v == owner.scope)
            && self
                .project_key
                .is_none_or(|v| v == owner.project_key.as_deref())
            && self.agent_id.is_none_or(|v| v == owner.agent_id.as_deref())
    }
}

#[derive(Clone, Debug, Default, Serialize)]
pub struct MemoryDigest {
    pub digest: String,
    pub included_ids: Vec<Uuid>,
}

#[derive(Clone, Debug)]
pub struct MemoryStore {
    layout: LibraryLayout,
}

fn denied() -> io::Error {
    io::Error::new(
        io::ErrorKind::PermissionDenied,
        "Memory ownership not authorized",
    )
}

fn validate_content(content: &str, title: &str, tags: &[String]) -> io::Result<()> {
    if content.trim().is_empty()
        || content.contains('\0')
        || title.trim().is_empty()
        || title.chars().any(char::is_control)
        || tags
            .iter()
            .any(|t| t.trim().is_empty() || t.chars().any(char::is_control))
    {
        return Err(document::invalid("invalid Memory content, title, or tags"));
    }
    Ok(())
}

impl MemoryStore {
    pub fn new(layout: LibraryLayout) -> Self {
        Self { layout }
    }

    fn directory(&self, scope: MemoryScope, create: bool) -> io::Result<Option<PathBuf>> {
        let root = self.layout.memories_dir();
        let dir = root.join(scope.directory());
        if document::directory(self.layout.root(), false)?
            && document::directory(&root, create)?
            && document::directory(&dir, create)?
        {
            Ok(Some(dir))
        } else {
            Ok(None)
        }
    }

    fn lock(&self) -> io::Result<fs::File> {
        if !self.layout.root().try_exists()? {
            fs::create_dir_all(
                self.layout
                    .root()
                    .parent()
                    .filter(|p| !p.as_os_str().is_empty())
                    .unwrap_or(Path::new(".")),
            )?;
        }
        document::directory(self.layout.root(), true)?;
        let dir = self.layout.memories_dir();
        document::directory(&dir, true)?;
        document::write_lock(&dir, ".memory.lock")
    }

    fn read(path: PathBuf, scope: MemoryScope, id: Uuid) -> io::Result<Option<MemoryRecord>> {
        let Some(raw) = document::read_markdown(&path)? else {
            return Ok(None);
        };
        let (metadata, content) = document::decode::<MemoryMetadata>(&raw)?;
        if metadata.id != id
            || metadata.scope != scope
            || metadata.updated_at < metadata.created_at
            || metadata
                .deleted_at
                .is_some_and(|t| t < metadata.created_at || t > metadata.updated_at)
        {
            return Err(document::invalid(
                "Memory filename, scope, or timestamps disagree with frontmatter",
            ));
        }
        metadata.owner().validate()?;
        Ok(Some(MemoryRecord {
            metadata,
            content: content.to_owned(),
            path,
        }))
    }

    fn find(&self, id: Uuid) -> io::Result<Option<MemoryRecord>> {
        let filename = format!("{id}.md");
        let mut found = None;
        for scope in MemoryScope::ALL {
            if let Some(dir) = self.directory(scope, false)?
                && let Some(record) = Self::read(dir.join(&filename), scope, id)?
            {
                if found.is_some() {
                    return Err(document::invalid("duplicate Memory UUID"));
                }
                found = Some(record);
            }
        }
        Ok(found)
    }

    pub fn get(&self, id: Uuid, audience: MemoryAudience<'_>) -> io::Result<Option<MemoryRecord>> {
        Ok(self
            .find(id)?
            .filter(|r| r.metadata.deleted_at.is_none() && audience.allows(&r.metadata.owner())))
    }

    /// 供 stdio/UI 及网关读取，同一条目需同时匹配持久化的 project 与 Agent 绑定。
    pub fn list(
        &self,
        audience: MemoryAudience<'_>,
        scope: Option<MemoryScope>,
    ) -> io::Result<Vec<MemoryRecord>> {
        let mut items = Vec::new();
        for candidate in MemoryScope::ALL
            .into_iter()
            .filter(|s| scope.is_none_or(|scope| scope == *s))
        {
            if (candidate == MemoryScope::Project && audience.project_key.is_none())
                || (candidate == MemoryScope::Agent && audience.agent_id.is_none())
            {
                continue;
            }
            items.extend(self.records(candidate)?.into_iter().filter(|item| {
                item.metadata.deleted_at.is_none() && audience.allows(&item.metadata.owner())
            }));
        }
        items.sort_by_key(|r| (Reverse(r.metadata.updated_at), r.metadata.id));
        Ok(items)
    }

    fn records(&self, scope: MemoryScope) -> io::Result<Vec<MemoryRecord>> {
        let Some(dir) = self.directory(scope, false)? else {
            return Ok(Vec::new());
        };
        let mut records = Vec::new();
        for entry in fs::read_dir(dir)? {
            let path = entry?.path();
            if let Some(stem) = path
                .file_stem()
                .and_then(|stem| stem.to_str())
                .filter(|_| path.extension().is_some_and(|ext| ext == "md"))
                && let Ok(id) = Uuid::parse_str(stem)
                && stem == id.to_string()
                && let Some(item) = Self::read(path, scope, id)?
            {
                records.push(item);
            }
        }
        Ok(records)
    }

    /// 回调必须使用服务端绑定的主体、不调用其他 Memory 写方法。回调在锁内收到最终落点。
    pub fn create_authorized(
        &self,
        new: NewMemory,
        authorize: impl FnOnce(&MemoryOwner) -> bool,
    ) -> io::Result<MemoryRecord> {
        let _lock = self.lock()?;
        if !authorize(&new.owner) {
            return Err(denied());
        }
        new.owner.validate()?;
        self.create_locked(new, Uuid::new_v4(), None)
    }

    fn create_locked(
        &self,
        new: NewMemory,
        id: Uuid,
        source_session_id: Option<String>,
    ) -> io::Result<MemoryRecord> {
        let dir = self
            .directory(new.owner.scope, true)?
            .ok_or_else(|| document::invalid("missing Memory directory"))?;
        if self.find(id)?.is_some() {
            return Err(io::Error::new(
                io::ErrorKind::AlreadyExists,
                "Memory UUID already exists",
            ));
        }
        let title = new.title.unwrap_or_else(|| {
            new.content
                .lines()
                .find(|s| !s.trim().is_empty())
                .unwrap_or_default()
                .trim()
                .chars()
                .filter(|c| !c.is_control())
                .take(100)
                .collect()
        });
        validate_content(&new.content, &title, &new.tags)?;
        let now = unix_now();
        let record = MemoryRecord {
            metadata: MemoryMetadata {
                id,
                scope: new.owner.scope,
                project_key: new.owner.project_key,
                agent_id: new.owner.agent_id,
                kind: new.kind,
                title,
                tags: new.tags,
                created_at: now,
                updated_at: now,
                deleted_at: None,
                delete_reason: None,
                source_session_id,
            },
            content: new.content,
            path: dir.join(format!("{id}.md")),
        };
        self.write(&record)?;
        Ok(record)
    }

    /// 8.3：同一持久化锁内加载既有归属、验证主体及显式归属声明，然后写回原物理路径。
    /// 不存在与未授权统一返回 PermissionDenied，避免跨作用域按 UUID 探测。
    pub fn update_authorized(
        &self,
        id: Uuid,
        patch: MemoryPatch,
        claims: MemoryOwnerClaims<'_>,
        authorize: impl FnOnce(&MemoryOwner) -> bool,
    ) -> io::Result<MemoryRecord> {
        let _lock = self.lock()?;
        let mut record = self.find(id)?.ok_or_else(denied)?;
        let owner = record.metadata.owner();
        if !authorize(&owner) || !claims.matches(&owner) {
            return Err(denied());
        }
        if record.metadata.deleted_at.is_some() {
            return Err(io::Error::new(io::ErrorKind::NotFound, "Memory is deleted"));
        }
        let original = record.metadata.clone();
        let mut changed = false;
        if let Some(content) = patch.content {
            changed = record.content != content;
            record.content = content;
        }
        if let Some(kind) = patch.kind {
            record.metadata.kind = kind;
        }
        if let Some(title) = patch.title {
            record.metadata.title = title;
        }
        if let Some(tags) = patch.tags {
            record.metadata.tags = tags;
        }
        validate_content(
            &record.content,
            &record.metadata.title,
            &record.metadata.tags,
        )?;
        if changed || record.metadata != original {
            record.metadata.updated_at = unix_now().max(original.updated_at.saturating_add(1));
            self.write(&record)?;
        }
        Ok(record)
    }

    pub fn forget_authorized(
        &self,
        id: Uuid,
        reason: Option<String>,
        authorize: impl FnOnce(&MemoryOwner) -> bool,
    ) -> io::Result<u64> {
        let _lock = self.lock()?;
        let mut record = self.find(id)?.ok_or_else(denied)?;
        if !authorize(&record.metadata.owner()) {
            return Err(denied());
        }
        if let Some(deleted) = record.metadata.deleted_at {
            return Ok(deleted);
        }
        let now = unix_now().max(record.metadata.updated_at.saturating_add(1));
        record.metadata.updated_at = now;
        record.metadata.deleted_at = Some(now);
        record.metadata.delete_reason = reason;
        self.write(&record)?;
        Ok(now)
    }

    fn write(&self, record: &MemoryRecord) -> io::Result<()> {
        document::write(&record.path, &record.metadata, &record.content)
    }

    pub fn compile_memory_digest(
        &self,
        audience: MemoryAudience<'_>,
        budget_chars: usize,
    ) -> io::Result<MemoryDigest> {
        if budget_chars == 0 {
            return Ok(MemoryDigest::default());
        }
        let mut items = self.list(audience, None)?;
        items.sort_by_key(|r| match (r.metadata.scope, r.metadata.kind) {
            (MemoryScope::Global, MemoryKind::Rule | MemoryKind::Preference) => 0,
            (MemoryScope::Project | MemoryScope::Agent, MemoryKind::Fact) => 1,
            (_, MemoryKind::Rule | MemoryKind::Preference | MemoryKind::Profile) => 2,
            (_, MemoryKind::Fact | MemoryKind::Procedure | MemoryKind::Reference) => 3,
            (_, MemoryKind::Episode) => 4,
        });
        let mut result = MemoryDigest::default();
        let mut remaining = budget_chars;
        for item in items {
            let separator = if result.digest.is_empty() { "" } else { "\n" };
            let prefix = format!(
                "{separator}- {}: ",
                item.metadata.title.chars().take(100).collect::<String>()
            );
            let overhead = prefix.chars().count();
            if remaining <= overhead {
                continue;
            }
            let summary = item
                .content
                .split_whitespace()
                .collect::<Vec<_>>()
                .join(" ");
            let mut chars = summary.chars();
            let available = (remaining - overhead).min(400);
            let mut snippet: String = chars.by_ref().take(available).collect();
            if snippet.is_empty() {
                continue;
            }
            if chars.next().is_some() {
                snippet.pop();
                snippet.push('…');
            }
            remaining -= overhead + snippet.chars().count();
            result.digest.push_str(&prefix);
            result.digest.push_str(&snippet);
            result.included_ids.push(item.metadata.id);
        }
        Ok(result)
    }
}
