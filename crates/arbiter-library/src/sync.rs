//! 对账、撤出与写盘编排。原生配置的解析和保格式补丁由 `TargetAdapter` 实现。

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use crate::applied::{
    AppliedEntry, AppliedItem, AppliedManifest, AppliedScope, ConflictDecision, ConflictItem,
    ConflictKind, ManagedKind, sha256_hex, unix_now,
};
use crate::backup::{Snapshot, snapshot_files};
use crate::layout::{LibraryLayout, physical_path};
use crate::scope::{
    ConflictResolution, HostInstalledOrDetectedReaders, PathCtx, PathPattern, ReadScope,
    SharedTargetScopeConflict, WritePrecheck, check_readers,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SyncAction {
    Preview,
    Apply,
    Rollback,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SyncScope {
    Global,
    Project,
}

/// 声明可写落点及受该落点服务的 Agent；它不代替实际读取者探测。
#[derive(Clone)]
pub struct WriteRoute {
    pub path: PathPattern,
    /// 同一 Agent 共存的另一套原生安装，独立记录写入和撤销。
    pub additional_path: Option<PathPattern>,
    pub agents: BTreeSet<String>,
    /// 不同 Agent 的原生格式可能需要不同的键及载荷；Fence 通常沿用条目正文。
    pub projection: Option<NativePlacement>,
}

#[derive(Clone)]
pub struct NativePlacement {
    pub name: String,
    pub content: Vec<u8>,
}

/// 读者需要原生配置引用才能加载某个规则落点；引用随围栏同次对账。
pub struct RouteLink {
    pub path: PathBuf,
    pub projection: NativePlacement,
}

const LINK_PREFIX: &str = "@arbiter/link/";
pub(crate) const ASSET_PREFIX: &str = "library-asset/";

fn asset_id(id: &str) -> bool {
    id.starts_with(ASSET_PREFIX)
        || id
            .strip_prefix(LINK_PREFIX)
            .is_some_and(|key| key == crate::adapters::opencode_rule_key())
}

pub(crate) fn rule_id(id: &str) -> bool {
    asset_id(id) && !id.starts_with("library-asset/skills/")
}

#[derive(Clone)]
pub struct DesiredItem {
    pub id: String,
    pub name: String,
    pub kind: ManagedKind,
    pub conflict_kind: ConflictKind,
    pub targets: BTreeSet<String>,
    /// 候选路径按顺序投放；指定共享落点时，覆盖的其他目标不重复落盘。
    pub routes: Vec<WriteRoute>,
    pub content: Vec<u8>,
    /// 阻断时默认按 Agent 隔离 Fence 条目；显式 Skip 的 Agent 不接收该条目。
    pub skip_session_for: BTreeSet<String>,
}

pub struct ConflictChoice {
    pub target_path: PathBuf,
    pub item_id: String,
    pub decision: ConflictDecision,
}

/// 一次调用提交该作用域完整的期望状态，包括未改动的条目。
/// Apply、部分/全部 rollback（分别删除目标或条目）、安装变化与回退条件变化使用同一入口。
pub struct SyncRequest<'a> {
    pub ctx: &'a PathCtx,
    pub scope: SyncScope,
    pub items: &'a [DesiredItem],
    pub conflict_choices: &'a [ConflictChoice],
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TargetState {
    /// 磁盘当前内容 SHA-256（目录使用确定性树摘要）；None 表示整个目标不存在。
    pub hash: Option<String>,
    /// 实际存在的键、条目或目录名；必须同时报告非受管的同名项。
    pub names: BTreeSet<String>,
    /// 文件已包含 Arbiter 样式的围栏；若没有清单记录，仍须走冲突处理。
    pub has_fence: bool,
}

pub struct Placement<'a> {
    pub id: &'a str,
    pub name: String,
    pub content: &'a [u8],
    /// 仅对用户确认接管的既有同名项为 true。
    pub takeover: bool,
}

pub struct PreparedPatch<P> {
    /// 待提交的整个目标 SHA-256；None 表示提交后物理目标不存在。
    pub after_hash: Option<String>,
    pub adapter_state: BTreeSet<String>,
    pub patch: P,
}

pub trait TargetAdapter {
    type Patch;

    fn inspect(&self, path: &Path, kind: ManagedKind) -> io::Result<TargetState>;

    fn route_link(
        &self,
        _ctx: &PathCtx,
        _scope: SyncScope,
        _path: &Path,
    ) -> io::Result<Option<RouteLink>> {
        Ok(None)
    }

    /// Rename 只允许改同一原生容器内的叶键。
    fn renamed_key(&self, _kind: ManagedKind, _name: &str, new_name: &str) -> Option<String> {
        (!new_name.is_empty()).then(|| new_name.to_owned())
    }

    /// 只读地生成一次物理目标的完整局部修改。移除 previous 中消失的成员，保留非受管内容；
    /// Fence 中所有 placements 聚合成单围栏。按名称管理的技能应以技能根为容器目标，
    /// 适配器须校验子目录名，且 Rename 不得改动原同名目录。无管理历史且 placements 为空时不调用。
    fn prepare(
        &self,
        path: &Path,
        kind: ManagedKind,
        before: &TargetState,
        previous: Option<&AppliedEntry>,
        placements: &[Placement<'_>],
    ) -> io::Result<PreparedPatch<Self::Patch>>;

    /// 快照覆盖本次实际被替换或撤出的内容。
    fn backup_paths(&self, path: &Path, _patch: &Self::Patch) -> Vec<PathBuf> {
        vec![path.to_owned()]
    }

    /// 仅提交 path 对应的预制补丁。必须保留非受管字节，错误时不得留下部分修改。
    fn commit(&self, path: &Path, patch: Self::Patch) -> io::Result<()>;
}

#[derive(Debug)]
pub struct ScopeConflict {
    pub item_id: String,
    pub agent_id: String,
    pub conflict: SharedTargetScopeConflict,
}

#[derive(Debug)]
pub struct Withdrawal {
    pub target_path: PathBuf,
    pub item_id: String,
    pub owners: BTreeSet<String>,
}

pub struct SessionInjection {
    pub item_id: String,
    pub content: Vec<u8>,
}

#[derive(Default)]
pub struct SyncReport {
    pub scope_conflicts: Vec<ScopeConflict>,
    pub name_conflicts: Vec<ConflictItem>,
    pub withdrawals: Vec<Withdrawal>,
    pub changed_paths: Vec<PathBuf>,
    pub snapshot: Option<Snapshot>,
    session_injections: BTreeMap<String, Vec<SessionInjection>>,
}

impl SyncReport {
    /// 仅取当前对账作用域、指定 Agent 会话的载荷；调用方不得把结果写回物理共享路径。
    pub fn session_injections(&self, agent_id: &str) -> &[SessionInjection] {
        self.session_injections
            .get(agent_id)
            .map(Vec::as_slice)
            .unwrap_or_default()
    }
}

pub struct SyncEngine<A> {
    layout: LibraryLayout,
    adapter: A,
}

struct TargetPlan<P> {
    path: PathBuf,
    kind: ManagedKind,
    before: TargetState,
    after: Option<AppliedEntry>,
    patch: PreparedPatch<P>,
    withdraws: bool,
    takeover: bool,
}

struct Plan<P> {
    targets: Vec<TargetPlan<P>>,
    report: SyncReport,
    view: ReadScope,
}

fn invalid(message: impl Into<String>) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, message.into())
}

impl<A: TargetAdapter> SyncEngine<A> {
    pub fn new(layout: LibraryLayout, adapter: A) -> Self {
        Self { layout, adapter }
    }

    pub fn preview(&self, request: &SyncRequest<'_>) -> io::Result<SyncReport> {
        let installed = HostInstalledOrDetectedReaders::detect_at(&request.ctx.home);
        self.preview_with_readers(request, &installed)
    }

    pub fn preview_with_readers(
        &self,
        request: &SyncRequest<'_>,
        installed: &HostInstalledOrDetectedReaders,
    ) -> io::Result<SyncReport> {
        let manifest = AppliedManifest::load(&self.layout.applied_file())?;
        Ok(self.plan(request, installed, &manifest, None, None)?.report)
    }

    pub(crate) fn preview_assets(&self, request: &SyncRequest<'_>) -> io::Result<SyncReport> {
        self.preview_domain(request, asset_id)
    }

    pub(crate) fn preview_domain(
        &self,
        request: &SyncRequest<'_>,
        accepts: fn(&str) -> bool,
    ) -> io::Result<SyncReport> {
        let installed = HostInstalledOrDetectedReaders::detect_at(&request.ctx.home);
        let manifest = AppliedManifest::load(&self.layout.applied_file())?;
        Ok(self
            .plan(request, &installed, &manifest, Some(accepts), None)?
            .report)
    }

    pub(crate) fn preview_session_rules(
        &self,
        request: &SyncRequest<'_>,
    ) -> io::Result<SyncReport> {
        let mut installed = HostInstalledOrDetectedReaders::detect_at(&request.ctx.home);
        // 会话启动即意味着目标 Agent 存在，即使其自定义二进制不在进程 PATH。
        for spec in crate::builtin_agent_read_specs() {
            if installed.get(&spec.agent_id).is_none()
                && request
                    .items
                    .iter()
                    .any(|item| item.targets.contains(&spec.agent_id))
            {
                installed.insert(spec);
            }
        }
        let manifest = AppliedManifest::load(&self.layout.applied_file())?;
        Ok(self
            .plan(request, &installed, &manifest, Some(rule_id), None)?
            .report)
    }

    pub(crate) fn reconcile_assets(&self, request: &SyncRequest<'_>) -> io::Result<SyncReport> {
        self.reconcile_domain(request, asset_id)
    }

    pub(crate) fn reconcile_domain(
        &self,
        request: &SyncRequest<'_>,
        accepts: fn(&str) -> bool,
    ) -> io::Result<SyncReport> {
        self.reconcile_inner(request, None, Some(accepts), None)
    }

    /// 每次即时重新探测宿主机，不从 provider 启用列表推导读取者。
    pub fn reconcile(&self, request: &SyncRequest<'_>) -> io::Result<SyncReport> {
        self.reconcile_inner(request, None, None, None)
    }

    /// 供外部探测器补全 CLI/路径声明；调用者需提供本次新鲜探测的完整读取者集合。
    pub fn reconcile_with_readers(
        &self,
        request: &SyncRequest<'_>,
        installed: &HostInstalledOrDetectedReaders,
    ) -> io::Result<SyncReport> {
        self.reconcile_inner(request, Some(installed), None, None)
    }

    /// 配置键和目录可以按某已应用 Agent 处理惟一成员，保留旁边的其他成员。
    pub(crate) fn sync_selected(
        &self,
        request: &SyncRequest<'_>,
        accepts: fn(&str) -> bool,
        agent: Option<&str>,
        action: SyncAction,
    ) -> io::Result<SyncReport> {
        if action == SyncAction::Preview {
            let installed = HostInstalledOrDetectedReaders::detect_at(&request.ctx.home);
            let manifest = AppliedManifest::load(&self.layout.applied_file())?;
            return Ok(self
                .plan(request, &installed, &manifest, Some(accepts), agent)?
                .report);
        }
        self.reconcile_inner(request, None, Some(accepts), agent)
    }

    fn reconcile_inner(
        &self,
        request: &SyncRequest<'_>,
        supplied: Option<&HostInstalledOrDetectedReaders>,
        domain: Option<fn(&str) -> bool>,
        agent: Option<&str>,
    ) -> io::Result<SyncReport> {
        self.layout.ensure()?;
        // 同一 library 实例的写入串行化；外部 CLI 无需遵守此锁。
        let lock = fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(false)
            .open(self.layout.root().join(".sync.lock"))?;
        lock.lock()?;
        let detected = supplied
            .is_none()
            .then(|| HostInstalledOrDetectedReaders::detect_at(&request.ctx.home));
        let installed = supplied.or(detected.as_ref()).unwrap();
        let manifest_path = self.layout.applied_file();
        let mut manifest = AppliedManifest::load(&manifest_path)?;
        let Plan {
            targets,
            mut report,
            view,
        } = self.plan(request, installed, &manifest, domain, agent)?;
        let changed: Vec<_> = targets
            .into_iter()
            .filter(|target| {
                target.before.hash != target.patch.after_hash
                    || manifest.entries.get(&target.path) != target.after.as_ref()
            })
            .collect();
        if changed.is_empty() {
            return Ok(report);
        }

        let mut backup_paths = vec![manifest_path.clone()];
        backup_paths.extend(
            changed
                .iter()
                .filter(|t| t.takeover || t.before.hash != t.patch.after_hash)
                .flat_map(|target| self.adapter.backup_paths(&target.path, &target.patch.patch)),
        );
        report.snapshot = snapshot_files(&self.layout.backups_dir(), &backup_paths)?;
        let refreshed = supplied
            .is_none()
            .then(|| HostInstalledOrDetectedReaders::detect_at(&request.ctx.home));
        if ReadScope::capture(request.ctx, refreshed.as_ref().unwrap_or(installed))? != view {
            return Err(io::Error::other(
                "fallback or reader paths changed after planning; reconcile again",
            ));
        }

        for target in changed {
            if physical_path(&target.path)? != target.path
                || self.adapter.inspect(&target.path, target.kind)? != target.before
            {
                return Err(io::Error::other(format!(
                    "target changed after planning: {}",
                    target.path.display()
                )));
            }
            if target.before.hash != target.patch.after_hash {
                self.adapter.commit(&target.path, target.patch.patch)?;
                if self.adapter.inspect(&target.path, target.kind)?.hash != target.patch.after_hash
                {
                    return Err(io::Error::other(format!(
                        "target differs from prepared patch: {}",
                        target.path.display()
                    )));
                }
            }
            match target.after {
                Some(entry) => {
                    manifest.entries.insert(target.path, entry);
                }
                None => {
                    manifest.entries.remove(&target.path);
                }
            }
            // 每个成功目标单独持久化，后续目标失败不会吞掉前面已完成的归属。
            manifest.updated_at = unix_now();
            manifest.save(&manifest_path)?;
        }
        Ok(report)
    }

    fn plan(
        &self,
        request: &SyncRequest<'_>,
        installed: &HostInstalledOrDetectedReaders,
        manifest: &AppliedManifest,
        domain: Option<fn(&str) -> bool>,
        agent: Option<&str>,
    ) -> io::Result<Plan<A::Patch>> {
        let participates = |id: &str, item: &AppliedItem| {
            domain.is_none_or(|accept| accept(id))
                && agent.is_none_or(|agent| item.owners.contains(agent))
        };
        let scope = match request.scope {
            SyncScope::Global => AppliedScope::Global,
            SyncScope::Project => AppliedScope::Project(physical_path(&request.ctx.proj_dir)?),
        };
        let view = ReadScope::capture(request.ctx, installed)?;
        let choices = request
            .conflict_choices
            .iter()
            .map(|choice| {
                Ok((
                    (physical_path(&choice.target_path)?, choice.item_id.as_str()),
                    &choice.decision,
                ))
            })
            .collect::<io::Result<BTreeMap<_, _>>>()?;
        let root = physical_path(self.layout.root())?;
        let mut states = BTreeMap::new();
        let mut routes = Vec::new();
        let mut ids = BTreeSet::new();
        for item in request.items {
            if !ids.insert(&item.id)
                || item.id.is_empty()
                || item.name.is_empty()
                || item.id.starts_with(LINK_PREFIX)
                || domain.is_some_and(|accept| !accept(&item.id))
            {
                return Err(invalid("empty item id/name or duplicate item id"));
            }
            let mut paths = Vec::new();
            for route in &item.routes {
                let agents: BTreeSet<_> =
                    route.agents.intersection(&item.targets).cloned().collect();
                if !agents.is_empty() {
                    let path = physical_path(&route.path.resolve(request.ctx))?;
                    if let Some(additional) = &route.additional_path {
                        let additional = physical_path(&additional.resolve(request.ctx))?;
                        if additional != path {
                            paths.push((
                                additional,
                                agents.clone(),
                                false,
                                true,
                                route.projection.as_ref(),
                            ));
                        }
                    }
                    paths.push((
                        path,
                        agents,
                        false,
                        false,
                        route.projection.as_ref(),
                    ));
                }
            }
            if item.kind == ManagedKind::Fence {
                for agent in &item.targets {
                    if let Some(spec) = installed.get(agent) {
                        for pattern in &spec.exclusive_write_paths {
                            if matches!(
                                (request.scope, pattern),
                                (SyncScope::Project, PathPattern::Project(_))
                                    | (SyncScope::Global, PathPattern::Home(_))
                            ) {
                                paths.push((
                                    physical_path(&pattern.resolve(request.ctx))?,
                                    BTreeSet::from([agent.clone()]),
                                    true,
                                    false,
                                    None,
                                ));
                            }
                        }
                    }
                }
            }
            routes.push((item, paths));
        }

        for (path, entry) in &manifest.entries {
            if entry.scope == scope && entry.items.iter().any(|(id, item)| participates(id, item)) {
                if physical_path(path)? != *path {
                    return Err(invalid(format!(
                        "recorded target no longer resolves to itself: {}",
                        path.display()
                    )));
                }
                states.insert(
                    path.clone(),
                    (entry.kind, self.adapter.inspect(path, entry.kind)?),
                );
            }
        }

        let condition_sources: BTreeSet<_> =
            view.fallback.iter().map(|(_, source, _)| source).collect();
        let mut projected_exists = BTreeMap::new();
        let (mut targets, mut report) = loop {
            let mut report = SyncReport::default();
            let mut placements: BTreeMap<PathBuf, Vec<(Placement<'_>, AppliedItem)>> =
                BTreeMap::new();
            let mut links: BTreeMap<
                (PathBuf, String),
                (NativePlacement, BTreeSet<String>, BTreeSet<String>),
            > = BTreeMap::new();
            for (item, candidates) in &routes {
                let mut remaining = item.targets.clone();
                let mut denied = BTreeMap::new();
                let mut skipped = BTreeSet::new();
                for (path, agents, exclusive_only, additional, projection) in candidates {
                    let readers = view.readers(path, &projected_exists);
                    let agents: BTreeSet<_> = agents
                        .iter()
                        .filter(|agent| {
                            item.kind != ManagedKind::Fence
                                || readers.contains(*agent)
                                || installed.get(agent).is_none()
                        })
                        .cloned()
                        .collect();
                    if agents.is_empty() || (!additional && agents.is_disjoint(&remaining)) {
                        continue;
                    }
                    if *exclusive_only && readers != agents {
                        continue;
                    }
                    if let WritePrecheck::Denied(conflict) =
                        check_readers(path.clone(), readers.clone(), &item.targets)
                    {
                        for agent in &agents {
                            denied
                                .entry(agent.clone())
                                .or_insert_with(|| conflict.clone());
                        }
                        continue;
                    }
                    // 一条规则不重复投放给已经覆盖的实际读取者。
                    if !additional && !readers.is_subset(&remaining) {
                        continue;
                    }
                    let link = if item.kind == ManagedKind::Fence {
                        self.adapter.route_link(request.ctx, request.scope, path)?
                    } else {
                        None
                    };
                    if let Some(link) = &link {
                        if link.path == *path
                            || link.path.starts_with(&root)
                            || root.starts_with(&link.path)
                            || manifest
                                .entries
                                .get(&link.path)
                                .is_some_and(|old| old.scope != scope)
                        {
                            return Err(invalid(
                                "rule link overlaps its rule, storage or another scope",
                            ));
                        }
                        if let WritePrecheck::Denied(conflict) = check_readers(
                            link.path.clone(),
                            view.readers(&link.path, &projected_exists),
                            &item.targets,
                        ) {
                            for agent in &agents {
                                denied
                                    .entry(agent.clone())
                                    .or_insert_with(|| conflict.clone());
                            }
                            continue;
                        }
                    }
                    if path.starts_with(&root) || root.starts_with(path) {
                        return Err(invalid(format!(
                            "target overlaps library storage: {}",
                            path.display()
                        )));
                    }
                    let old = manifest.entries.get(path);
                    if old.is_some_and(|e| e.scope != scope) {
                        return Err(invalid(format!(
                            "target belongs to another library scope: {}",
                            path.display()
                        )));
                    }
                    let (kind, state) = match states.entry(path.clone()) {
                        std::collections::btree_map::Entry::Occupied(e) => e.into_mut(),
                        std::collections::btree_map::Entry::Vacant(e) => {
                            e.insert((item.kind, self.adapter.inspect(path, item.kind)?))
                        }
                    };
                    if *kind != item.kind {
                        return Err(invalid(format!(
                            "incompatible target kinds: {}",
                            path.display()
                        )));
                    }
                    let entries = placements.entry(path.clone()).or_default();
                    let previous = old.and_then(|e| e.items.get(&item.id));
                    let (requested_name, content) = projection
                        .map_or((item.name.as_str(), item.content.as_slice()), |p| {
                            (p.name.as_str(), p.content.as_slice())
                        });
                    // 已确认的改名持续有效；重复 apply 不再和原用户项冲突。
                    let mut name = previous
                        .filter(|it| it.requested_name == requested_name)
                        .map_or_else(|| requested_name.to_owned(), |it| it.name.clone());
                    let occupied = |name: &str| {
                        entries.iter().any(|(p, _)| p.name == name)
                            || old.is_some_and(|e| {
                                e.items
                                    .iter()
                                    .any(|(id, it)| id != &item.id && it.name == name)
                            })
                    };
                    let foreign_fence =
                        item.kind == ManagedKind::Fence && state.has_fence && old.is_none();
                    let unmanaged =
                        state.names.contains(&name) && !previous.is_some_and(|it| it.name == name);
                    let mut takeover = false;
                    if foreign_fence || unmanaged || occupied(&name) {
                        match choices.get(&(path.clone(), item.id.as_str())) {
                            Some(ConflictDecision::Skip) => {
                                if !additional {
                                    skipped.extend(agents.iter().cloned());
                                }
                                continue;
                            }
                            Some(ConflictDecision::BackupAndTakeover) if !occupied(&name) => {
                                takeover = true
                            }
                            Some(ConflictDecision::Rename { new_name })
                                if !foreign_fence
                                    && let Some(key) = self.adapter.renamed_key(
                                        item.kind,
                                        requested_name,
                                        new_name,
                                    )
                                    && !state.names.contains(&key)
                                    && !occupied(&key) =>
                            {
                                name = key;
                            }
                            _ => {
                                report.name_conflicts.push(ConflictItem {
                                    target_path: path.clone(),
                                    item_id: item.id.clone(),
                                    name,
                                    kind: item.conflict_kind,
                                    existing_hash: state.hash.clone(),
                                });
                                continue;
                            }
                        }
                    }
                    let owners: BTreeSet<_> = agents
                        .union(&readers)
                        .filter(|id| *additional || remaining.remove(*id))
                        .cloned()
                        .collect();
                    if let Some(link) = link {
                        let entry = links
                            .entry((link.path, link.projection.name.clone()))
                            .or_insert_with(|| (link.projection, BTreeSet::new(), BTreeSet::new()));
                        entry.1.extend(owners.iter().cloned());
                        entry.2.extend(item.targets.iter().cloned());
                    }
                    entries.push((
                        Placement {
                            id: &item.id,
                            name: name.clone(),
                            content,
                            takeover,
                        },
                        AppliedItem {
                            requested_name: requested_name.to_owned(),
                            name,
                            owners,
                            targets: item.targets.clone(),
                            content_hash: sha256_hex(content),
                        },
                    ));
                }
                for agent in remaining {
                    let skip = item.skip_session_for.contains(&agent) || skipped.contains(&agent);
                    let isolate = item.kind == ManagedKind::Fence && !skip;
                    if let Some(mut conflict) = denied.remove(&agent) {
                        conflict.resolution = if isolate {
                            Some(ConflictResolution::IsolateViaSessionInject)
                        } else if skip {
                            Some(ConflictResolution::Skip)
                        } else {
                            None
                        };
                        report.scope_conflicts.push(ScopeConflict {
                            item_id: item.id.clone(),
                            agent_id: agent.clone(),
                            conflict,
                        });
                    }
                    if isolate {
                        report.session_injections.entry(agent).or_default().push(
                            SessionInjection {
                                item_id: item.id.clone(),
                                content: item.content.clone(),
                            },
                        );
                    }
                }
            }

            // 对相同的原生引用聚合所有规则的归属。若用户早已配置相同引用，仅借用，绝不接管。
            let link_ids: Vec<_> = links
                .keys()
                .map(|(_, name)| format!("{LINK_PREFIX}{name}"))
                .collect();
            for (((path, name), (projection, owners, targets)), id) in links.iter().zip(&link_ids) {
                let (kind, state) = match states.entry(path.clone()) {
                    std::collections::btree_map::Entry::Occupied(e) => e.into_mut(),
                    std::collections::btree_map::Entry::Vacant(e) => e.insert((
                        ManagedKind::ConfigKey,
                        self.adapter.inspect(path, ManagedKind::ConfigKey)?,
                    )),
                };
                if *kind != ManagedKind::ConfigKey {
                    return Err(invalid("invalid native rule link target kind"));
                }
                let entries = placements.entry(path.clone()).or_default();
                if entries.iter().any(|(p, _)| p.name == *name) {
                    return Err(invalid(
                        "native rule link conflicts with explicit desired item",
                    ));
                }
                let managed = manifest
                    .entries
                    .get(path)
                    .is_some_and(|old| old.items.contains_key(id));
                if state.names.contains(name) && !managed {
                    continue;
                }
                entries.push((
                    Placement {
                        id,
                        name: name.clone(),
                        content: &projection.content,
                        takeover: false,
                    },
                    AppliedItem {
                        requested_name: name.clone(),
                        name: name.clone(),
                        owners: owners.clone(),
                        targets: targets.clone(),
                        content_hash: sha256_hex(&projection.content),
                    },
                ));
            }

            let mut targets = Vec::new();
            for (path, (kind, before)) in &states {
                let places = placements.remove(path).unwrap_or_default();
                let old = manifest.entries.get(path);
                let mut previous = old.cloned();
                if let Some(previous) = &mut previous {
                    previous.items.retain(|id, item| participates(id, item));
                }
                if places.is_empty() && previous.as_ref().is_none_or(|entry| entry.items.is_empty())
                {
                    continue;
                }
                let (payload, mut items): (Vec<_>, BTreeMap<_, _>) = places
                    .into_iter()
                    .map(|(p, it)| {
                        let id = p.id.to_owned();
                        (p, (id, it))
                    })
                    .unzip();
                let takeover = payload.iter().any(|p| p.takeover);
                for (id, item) in old.into_iter().flat_map(|entry| &entry.items) {
                    if !participates(id, item) && !items.contains_key(id) {
                        items.insert(id.clone(), item.clone());
                    }
                }
                let patch =
                    self.adapter
                        .prepare(path, *kind, before, previous.as_ref(), &payload)?;
                if before.hash.is_some()
                    && patch.after_hash.is_none()
                    && !old.is_some_and(|entry| entry.created_by_sync)
                {
                    return Err(invalid(format!(
                        "adapter deleted a pre-existing target: {}",
                        path.display()
                    )));
                }
                let mut after = if items.is_empty() {
                    None
                } else {
                    Some(AppliedEntry {
                        target_path: path.clone(),
                        scope: scope.clone(),
                        kind: *kind,
                        owners: items
                            .values()
                            .flat_map(|it| it.owners.iter().cloned())
                            .collect(),
                        items,
                        created_by_sync: before.hash.is_none()
                            || old.is_some_and(|e| e.created_by_sync),
                        content_hash: patch.after_hash.clone().ok_or_else(|| {
                            invalid("adapter removed a target with remaining members")
                        })?,
                        adapter_state: patch.adapter_state.clone(),
                        updated_at: old.map_or(0, |e| e.updated_at),
                    })
                };
                if after.as_ref() != old
                    && let Some(after) = &mut after
                {
                    after.updated_at = unix_now();
                }
                let before_count = report.withdrawals.len();
                for (id, it) in old.into_iter().flat_map(|e| &e.items) {
                    let owners = match after.as_ref().and_then(|e| e.items.get(id)) {
                        Some(next) => it.owners.difference(&next.owners).cloned().collect(),
                        None => it.owners.clone(),
                    };
                    if !owners.is_empty() {
                        report.withdrawals.push(Withdrawal {
                            target_path: path.clone(),
                            item_id: id.clone(),
                            owners,
                        });
                    }
                }
                targets.push(TargetPlan {
                    path: path.clone(),
                    kind: *kind,
                    before: before.clone(),
                    after,
                    patch,
                    withdraws: report.withdrawals.len() != before_count,
                    takeover,
                });
            }
            // 每个条件源最多从「按磁盘」变为「将创建」，再变为保守的「可能缺失」。
            // 被判定可能缺失后不再猜测存在，避免自定义回退规则造成来回振荡。
            let mut replan = false;
            for &source in &condition_sources {
                let exists_now = !view.missing.contains(source);
                let exists_after = targets
                    .iter()
                    .find(|t| &t.path == source)
                    .map_or(exists_now, |t| t.patch.after_hash.is_some());
                let projected = projected_exists.get(source).copied();
                if projected != Some(false) && projected.unwrap_or(exists_now) != exists_after {
                    projected_exists.insert(source.clone(), exists_after);
                    replan = true;
                }
            }
            if !replan {
                break (targets, report);
            }
        };

        // 容器目标与其子目标必须由一个适配器作为同一目标提交。
        for (i, target) in targets.iter().enumerate() {
            if targets
                .iter()
                .skip(i + 1)
                .any(|t| t.path.starts_with(&target.path))
            {
                return Err(invalid(format!(
                    "overlapping sync targets: {}",
                    target.path.display()
                )));
            }
        }
        for (_, source, fallback) in &view.fallback {
            if projected_exists.get(source) == Some(&false)
                && targets
                    .iter()
                    .any(|t| t.path == *source && t.patch.after_hash.is_none())
                && let Some(entry) = manifest.entries.get(fallback)
                && entry.scope != scope
            {
                let readers = view.readers(fallback, &projected_exists);
                if entry
                    .items
                    .values()
                    .any(|item| !readers.is_subset(&item.targets))
                {
                    return Err(invalid(format!(
                        "fallback withdrawal required in another scope: {}",
                        fallback.display()
                    )));
                }
            }
        }

        let mut ordered = Vec::new();
        while !targets.is_empty() {
            let next = targets.iter().enumerate().filter(|(_, candidate)| {
                !view.fallback.iter().any(|(_, source, fallback)| {
                    source != fallback && (
                        // 删除 AGENTS.md 之前，先撤出会因回退而越权的 CLAUDE.md 内容。
                        (source == &candidate.path && candidate.before.hash.is_some()
                            && candidate.patch.after_hash.is_none() && targets.iter().any(|t| t.path == *fallback))
                        // 若 CLAUDE.md 的资格依赖 AGENTS.md 的新建，先创建条件源。
                        || (fallback == &candidate.path && projected_exists.get(source) == Some(&true)
                            && targets.iter().any(|t| t.path == *source))
                    )
                })
            }).min_by_key(|(_, t)| !t.withdraws).map(|(index, _)| index)
                .ok_or_else(|| invalid("cyclic fallback dependencies between sync targets"))?;
            let target = targets.remove(next);
            if target.before.hash != target.patch.after_hash {
                report.changed_paths.push(target.path.clone());
            }
            ordered.push(target);
        }
        Ok(Plan {
            targets: ordered,
            report,
            view,
        })
    }
}
