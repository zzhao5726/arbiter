use std::{
    collections::{BTreeMap, BTreeSet},
    fs, io,
    path::Path,
};

use serde::{Deserialize, Serialize};
use uuid::Uuid;

use super::{
    MemoryKind, MemoryOwner, MemoryRecord, MemoryScope, MemoryStore, NewMemory, document, unix_now,
};
use crate::LibraryLayout;

const INDEX_FILE: &str = "_tombstones.json";
const DISTILL_FILE: &str = ".distill.json";
const DAY_SECONDS: u64 = 86_400;

#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
struct Tombstone {
    scope: MemoryScope,
    updated_at: u64,
    deleted_at: u64,
}

#[derive(Default, Serialize, Deserialize)]
struct TombstoneIndex {
    #[serde(default)]
    tombstone_gc_before: Option<u64>,
    #[serde(default)]
    tombstones: BTreeMap<Uuid, Tombstone>,
}

#[derive(Default, Serialize, Deserialize)]
#[serde(default)]
struct ContextSettings {
    rules: BTreeMap<String, bool>,
}

impl MemoryStore {
    /// 优先匹配项目与 Agent 组合，其次是项目或 Agent 单独的配置。
    pub fn session_context_enabled(
        &self,
        project: Option<&str>,
        agent: Option<&str>,
    ) -> io::Result<bool> {
        let path = self.layout.memories_dir().join(".session-context.json");
        let settings: ContextSettings = read_json(&path)?;
        for (project, agent) in [
            (project, agent),
            (project, None),
            (None, agent),
            (None, None),
        ] {
            if let Some(enabled) = settings.rules.get(&context_key(project, agent)?) {
                return Ok(*enabled);
            }
        }
        Ok(true)
    }

    pub fn set_session_context_enabled(
        &self,
        project: Option<&str>,
        agent: Option<&str>,
        enabled: bool,
    ) -> io::Result<()> {
        let _lock = self.lock()?;
        let path = self.layout.memories_dir().join(".session-context.json");
        let mut settings: ContextSettings = read_json(&path)?;
        if settings.rules.insert(context_key(project, agent)?, enabled) != Some(enabled) {
            write_json(&path, &settings)?;
        }
        Ok(())
    }
}

fn context_key(project: Option<&str>, agent: Option<&str>) -> io::Result<String> {
    serde_json::to_string(&(project, agent)).map_err(io::Error::other)
}

pub enum TidyPolicy<'a> {
    Preview,
    /// 由同步控制面传入全部已登记设备水位线；任意设备未确认时保留正文。
    ConfirmedDeviceWatermarks(&'a [Option<u64>]),
    /// 用户已显式确认清理这个时间之前的墓碑。
    ExplicitBefore(u64),
}

#[derive(Clone, Debug, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum TidySuggestion {
    Duplicate { keep: Uuid, other: Uuid },
    ArchiveEpisode { id: Uuid },
}

#[derive(Default, Serialize)]
pub struct TidyReport {
    pub tombstone_gc_before: Option<u64>,
    pub physically_removed: Vec<Uuid>,
    pub eligible_tombstones: usize,
    pub suggestions: Vec<TidySuggestion>,
}

impl MemoryStore {
    pub fn tidy(&self, policy: TidyPolicy<'_>) -> io::Result<TidyReport> {
        let cutoff = match policy {
            TidyPolicy::Preview => None,
            TidyPolicy::ConfirmedDeviceWatermarks(values) => values
                .iter()
                .copied()
                .collect::<Option<Vec<_>>>()
                .and_then(|values| values.into_iter().min()),
            TidyPolicy::ExplicitBefore(cutoff) => Some(cutoff),
        };
        let _lock = cutoff.map(|_| self.lock()).transpose()?;
        let path = self.layout.memories_dir().join(INDEX_FILE);
        let mut index: TombstoneIndex = read_json(&path)?;
        let mut active = Vec::new();
        let mut removals = Vec::new();
        let now = unix_now();
        let mut eligible_tombstones = 0;
        for scope in MemoryScope::ALL {
            for record in self.records(scope)? {
                if let Some(deleted_at) = record.metadata.deleted_at {
                    if deleted_at < cutoff.unwrap_or(now).min(now) {
                        eligible_tombstones += 1;
                    }
                    if cutoff.is_some_and(|cutoff| deleted_at < cutoff.min(now)) {
                        index.tombstone_gc_before = index
                            .tombstone_gc_before
                            .max(Some(deleted_at.saturating_add(1)));
                        index.tombstones.insert(
                            record.metadata.id,
                            Tombstone {
                                scope,
                                updated_at: record.metadata.updated_at,
                                deleted_at,
                            },
                        );
                        removals.push(record);
                    }
                } else {
                    active.push(record);
                }
            }
        }

        // 先提交可同步的删除标记，已经落盘的标记可在中断后安全重试。
        let mut removed = Vec::new();
        if !removals.is_empty() {
            write_json(&path, &index)?;
            for record in removals {
                fs::remove_file(record.path)?;
                removed.push(record.metadata.id);
            }
        }
        Ok(TidyReport {
            tombstone_gc_before: index.tombstone_gc_before,
            physically_removed: removed,
            eligible_tombstones,
            suggestions: suggestions(active, now),
        })
    }
}

fn suggestions(mut active: Vec<MemoryRecord>, now: u64) -> Vec<TidySuggestion> {
    active.sort_by_key(|record| {
        (
            std::cmp::Reverse(record.metadata.updated_at),
            record.metadata.id,
        )
    });
    let mut result = Vec::new();
    let mut kept = Vec::new();
    for record in &active {
        if record.metadata.kind == MemoryKind::Episode
            && now.saturating_sub(record.metadata.updated_at) > 90 * DAY_SECONDS
        {
            result.push(TidySuggestion::ArchiveEpisode {
                id: record.metadata.id,
            });
        }
        let normalized = record
            .content
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ")
            .to_lowercase();
        let characters: Vec<_> = normalized.chars().collect();
        let trigrams: BTreeSet<_> = characters
            .windows(3)
            .map(|parts| [parts[0], parts[1], parts[2]])
            .collect();
        let previous = kept.iter().find(
            |(owner, kind, _, text, parts): &&(
                MemoryOwner,
                MemoryKind,
                Uuid,
                String,
                BTreeSet<[char; 3]>,
            )| {
                *owner == record.metadata.owner()
                    && *kind == record.metadata.kind
                    && (*text == normalized
                        || (!trigrams.is_empty()
                            && trigrams.intersection(parts).count() * 5
                                >= trigrams.union(parts).count() * 4))
            },
        );
        if let Some((_, _, keep, _, _)) = previous {
            result.push(TidySuggestion::Duplicate {
                keep: *keep,
                other: record.metadata.id,
            });
        } else {
            kept.push((
                record.metadata.owner(),
                record.metadata.kind,
                record.metadata.id,
                normalized,
                trigrams,
            ));
        }
    }
    result
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct DistillConfig {
    pub enabled: bool,
    pub model: String,
    pub daily_tokens: usize,
    pub daily_runs: usize,
    pub interval_minutes: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DistillStatus {
    Pending,
    Accepted,
    Dismissed,
    Undone,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct DistillCandidate {
    pub id: Uuid,
    pub source_session_id: String,
    pub memory: NewMemory,
    pub status: DistillStatus,
}

pub struct DistillRequest<'a> {
    pub source_session_id: &'a str,
    pub summary: &'a str,
    pub project_key: Option<&'a str>,
    pub agent_id: Option<&'a str>,
    /// 模型调用方须执行请求预算上限，包括调用输入以及生成 Token。
    pub max_tokens: usize,
    /// 模型调用方提供的最低预算，低于该值时不登记本次蒸馏。
    pub min_tokens: usize,
}

pub struct DistillResult {
    pub candidates: Vec<NewMemory>,
    pub total_tokens: usize,
}

#[derive(Default, Deserialize, Serialize)]
#[serde(default)]
struct Queue {
    config: DistillConfig,
    day: u64,
    tokens: usize,
    runs: usize,
    sessions: BTreeSet<String>,
    candidates: BTreeMap<Uuid, DistillCandidate>,
    last_started: u64,
    last_run: Option<DistillRun>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DistillRun {
    pub at_unix: u64,
    pub candidates: usize,
    pub error: Option<String>,
}

pub struct DistillStore {
    memory: MemoryStore,
}

impl DistillStore {
    pub fn new(layout: LibraryLayout) -> Self {
        Self {
            memory: MemoryStore::new(layout),
        }
    }

    fn path(&self) -> std::path::PathBuf {
        self.memory.layout.memories_dir().join(DISTILL_FILE)
    }

    pub fn config(&self) -> io::Result<DistillConfig> {
        Ok(read_json::<Queue>(&self.path())?.config)
    }

    pub fn set_config(&self, config: DistillConfig) -> io::Result<()> {
        if config.enabled
            && (config.model.trim().is_empty()
                || config.daily_tokens == 0
                || config.daily_runs == 0)
        {
            return Err(document::invalid(
                "Distill requires a model and nonzero daily budgets",
            ));
        }
        let _lock = self.memory.lock()?;
        let path = self.path();
        let mut queue: Queue = read_json(&path)?;
        queue.config = config;
        write_json(&path, &queue)
    }

    pub fn list(&self) -> io::Result<Vec<DistillCandidate>> {
        Ok(read_json::<Queue>(&self.path())?
            .candidates
            .into_values()
            .collect())
    }

    pub fn last_run(&self) -> io::Result<Option<DistillRun>> {
        Ok(read_json::<Queue>(&self.path())?.last_run)
    }

    /// 仅对调用方提供的已结束会话运行。模型调用在锁外进行，先预留预算再交给后台执行器。
    pub fn distill(
        &self,
        request: DistillRequest<'_>,
        infer: impl FnOnce(&str, &DistillRequest<'_>) -> io::Result<DistillResult>,
    ) -> io::Result<Vec<Uuid>> {
        self.run(request, false, infer)
    }

    pub fn run_now(
        &self,
        request: DistillRequest<'_>,
        infer: impl FnOnce(&str, &DistillRequest<'_>) -> io::Result<DistillResult>,
    ) -> io::Result<Vec<Uuid>> {
        self.run(request, true, infer)
    }

    fn run(
        &self,
        mut request: DistillRequest<'_>,
        manual: bool,
        infer: impl FnOnce(&str, &DistillRequest<'_>) -> io::Result<DistillResult>,
    ) -> io::Result<Vec<Uuid>> {
        if request.source_session_id.trim().is_empty()
            || request.summary.trim().is_empty()
            || request.max_tokens == 0
            || request.min_tokens == 0
        {
            return Err(document::invalid(
                "Distill requires a completed session, summary, and nonzero budget",
            ));
        }
        let path = self.path();
        let started = unix_now();
        let day = started / DAY_SECONDS;
        let summary_hash = crate::sha256_hex(request.summary.as_bytes());
        let run_key = format!("{}/{summary_hash}", request.source_session_id);
        let model = {
            let _lock = self.memory.lock()?;
            let mut queue: Queue = read_json(&path)?;
            if queue.sessions.contains(&run_key) {
                return Ok(Vec::new());
            }
            if manual {
                if queue.config.model.trim().is_empty()
                    || queue.config.daily_tokens == 0
                    || queue.config.daily_runs == 0
                {
                    return Err(document::invalid(
                        "Distill requires a model and nonzero daily budgets",
                    ));
                }
            } else if !queue.config.enabled
                || started.saturating_sub(queue.last_started)
                    < queue.config.interval_minutes.saturating_mul(60)
            {
                return Ok(Vec::new());
            }
            if day != queue.day {
                queue.day = day;
                queue.runs = 0;
                queue.tokens = 0;
            }
            request.max_tokens = request
                .max_tokens
                .min(queue.config.daily_tokens.saturating_sub(queue.tokens));
            if queue.runs >= queue.config.daily_runs {
                return Ok(Vec::new());
            }
            if request.max_tokens < request.min_tokens {
                if manual {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidInput,
                        format!(
                            "蒸馏至少需要 {} Token，当前剩余预算为 {} Token",
                            request.min_tokens, request.max_tokens
                        ),
                    ));
                }
                return Ok(Vec::new());
            }
            queue.last_started = started;
            queue.runs += 1;
            queue.tokens += request.max_tokens;
            queue.sessions.insert(run_key.clone());
            write_json(&path, &queue)?;
            queue.config.model
        };
        let result = infer(&model, &request).and_then(|result| {
            if result.total_tokens > request.max_tokens {
                return Err(document::invalid(
                    "Distill exceeded its reserved token budget",
                ));
            }
            for candidate in &result.candidates {
                candidate.owner.validate()?;
                if candidate
                    .owner
                    .project_key
                    .as_deref()
                    .is_some_and(|project| Some(project) != request.project_key)
                    || candidate
                        .owner
                        .agent_id
                        .as_deref()
                        .is_some_and(|agent| Some(agent) != request.agent_id)
                    || candidate.content.trim().is_empty()
                    || candidate.content.len() as u64 > document::MAX_MARKDOWN
                {
                    return Err(document::invalid(
                        "Distill candidate has an invalid source scope or content",
                    ));
                }
            }
            Ok(result)
        });
        let _lock = self.memory.lock()?;
        let mut queue: Queue = read_json(&path)?;
        if queue
            .last_run
            .as_ref()
            .is_none_or(|run| run.at_unix <= started)
        {
            queue.last_run = Some(DistillRun {
                at_unix: started,
                candidates: result.as_ref().ok().map_or(0, |run| run.candidates.len()),
                error: result.as_ref().err().map(ToString::to_string),
            });
        }
        match result {
            Ok(result) if manual || queue.config.enabled => {
                if queue.day == day {
                    queue.tokens -= request.max_tokens - result.total_tokens;
                }
                let mut ids = Vec::new();
                for memory in result.candidates {
                    let id = Uuid::new_v4();
                    ids.push(id);
                    queue.candidates.insert(
                        id,
                        DistillCandidate {
                            id,
                            source_session_id: request.source_session_id.to_owned(),
                            memory,
                            status: DistillStatus::Pending,
                        },
                    );
                }
                write_json(&path, &queue)?;
                Ok(ids)
            }
            result => {
                queue.sessions.remove(&run_key);
                write_json(&path, &queue)?;
                result.map(|_| Vec::new())
            }
        }
    }

    pub fn accept(&self, id: Uuid) -> io::Result<()> {
        self.review(id, DistillStatus::Accepted)
    }

    pub fn dismiss(&self, id: Uuid) -> io::Result<()> {
        self.review(id, DistillStatus::Dismissed)
    }

    pub fn undo(&self, id: Uuid) -> io::Result<()> {
        self.review(id, DistillStatus::Undone)
    }

    pub fn undo_source(
        &self,
        source: &str,
        audience: super::MemoryAudience<'_>,
    ) -> io::Result<usize> {
        let _lock = self.memory.lock()?;
        let path = self.path();
        let mut queue: Queue = read_json(&path)?;
        let mut undone = 0;
        for candidate in queue.candidates.values_mut().filter(|candidate| {
            (candidate.source_session_id == source
                || candidate
                    .source_session_id
                    .strip_prefix(source)
                    .is_some_and(|suffix| {
                        suffix.strip_prefix('/').is_some_and(|hash| {
                            hash.len() == 64 && hash.bytes().all(|byte| byte.is_ascii_hexdigit())
                        })
                    }))
                && candidate.status == DistillStatus::Accepted
                && audience.allows(&candidate.memory.owner)
        }) {
            self.review_candidate(candidate, DistillStatus::Undone)?;
            undone += 1;
        }
        write_json(&path, &queue)?;
        Ok(undone)
    }

    fn review(&self, id: Uuid, status: DistillStatus) -> io::Result<()> {
        let _lock = self.memory.lock()?;
        let path = self.path();
        let mut queue: Queue = read_json(&path)?;
        let candidate = queue.candidates.get_mut(&id).ok_or_else(|| {
            io::Error::new(io::ErrorKind::NotFound, "Distill candidate not found")
        })?;
        self.review_candidate(candidate, status)?;
        write_json(&path, &queue)
    }

    fn review_candidate(
        &self,
        candidate: &mut DistillCandidate,
        status: DistillStatus,
    ) -> io::Result<()> {
        let id = candidate.id;
        if candidate.status == status {
            return Ok(());
        }
        match (candidate.status, status) {
            (DistillStatus::Pending, DistillStatus::Accepted) => match self.memory.find(id)? {
                Some(record)
                    if record.metadata.source_session_id.as_deref()
                        == Some(&candidate.source_session_id) => {}
                Some(_) => {
                    return Err(document::invalid(
                        "candidate UUID is owned by another memory",
                    ));
                }
                None => {
                    self.memory.create_locked(
                        candidate.memory.clone(),
                        id,
                        Some(candidate.source_session_id.clone()),
                    )?;
                }
            },
            (DistillStatus::Accepted, DistillStatus::Undone) => {
                if let Some(mut record) = self.memory.find(id)? {
                    if record.metadata.source_session_id.as_deref()
                        != Some(&candidate.source_session_id)
                    {
                        return Err(document::invalid(
                            "candidate UUID is owned by another memory",
                        ));
                    }
                    if record.metadata.deleted_at.is_none() {
                        let now = unix_now().max(record.metadata.updated_at.saturating_add(1));
                        record.metadata.updated_at = now;
                        record.metadata.deleted_at = Some(now);
                        record.metadata.delete_reason = Some("distill candidate undone".to_owned());
                        self.memory.write(&record)?;
                    }
                }
            }
            (DistillStatus::Pending, DistillStatus::Dismissed) => {
                if self.memory.find(id)?.is_some() {
                    return Err(document::invalid(
                        "partially accepted candidate must be accepted then undone",
                    ));
                }
            }
            _ => return Err(document::invalid("invalid Distill review state")),
        }
        candidate.status = status;
        Ok(())
    }
}

fn read_json<T: serde::de::DeserializeOwned + Default>(path: &Path) -> io::Result<T> {
    match fs::read(path) {
        Ok(data) => serde_json::from_slice(&data).map_err(io::Error::other),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(T::default()),
        Err(error) => Err(error),
    }
}

fn write_json(path: &Path, data: &impl Serialize) -> io::Result<()> {
    let bytes = serde_json::to_vec(data).map_err(io::Error::other)?;
    arbiter_workspace::atomic_write_bytes(path, &bytes, true).map_err(io::Error::other)
}
