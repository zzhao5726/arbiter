//! 指令与规则的源文件、技能投放及会话隔离入口。

use std::{
    collections::{BTreeMap, BTreeSet},
    fs, io,
};

use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::{
    ConflictChoice, ConflictKind, DesiredItem, LibraryLayout, ManagedKind, NativeAdapter, PathCtx,
    SyncAction, SyncEngine, SyncReport, SyncRequest, SyncScope, WriteRoute, document, rule_routes,
    skill_root,
    skills::SkillStore,
    sync::{ASSET_PREFIX, rule_id},
};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum InstructionKind {
    Instruction,
    Rule,
}

impl InstructionKind {
    fn dir(self) -> &'static str {
        match self {
            Self::Instruction => "instructions",
            Self::Rule => "rules",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct InstructionMetadata {
    pub id: Uuid,
    pub title: String,
    /// None 为全局；项目条目按可信调用方传入的稳定项目键严格匹配。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project_key: Option<String>,
    #[serde(default)]
    pub priority: i32,
    #[serde(default = "enabled_by_default")]
    pub enabled: bool,
    #[serde(default)]
    pub targets: BTreeSet<String>,
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    pub skip_session_for: BTreeSet<String>,
}

#[derive(Clone, Debug)]
pub struct Instruction {
    pub kind: InstructionKind,
    pub metadata: InstructionMetadata,
    pub content: String,
}

fn enabled_by_default() -> bool {
    true
}

impl Instruction {
    pub fn new(kind: InstructionKind, title: String, content: String) -> Self {
        Self {
            kind,
            metadata: InstructionMetadata {
                id: Uuid::new_v4(),
                title,
                project_key: None,
                priority: 0,
                enabled: true,
                targets: BTreeSet::new(),
                skip_session_for: BTreeSet::new(),
            },
            content,
        }
    }

    fn validate(&self) -> io::Result<()> {
        if self.metadata.title.trim().is_empty()
            || self.content.trim().is_empty()
            || self
                .metadata
                .project_key
                .as_ref()
                .is_some_and(|key| key.trim().is_empty())
            || self
                .metadata
                .targets
                .iter()
                .any(|id| id.is_empty() || id.chars().any(char::is_control))
            || self.content.contains('\0')
            || self
                .content
                .lines()
                .any(|l| matches!(l.trim(), "<!-- arbiter:begin -->" | "<!-- arbiter:end -->"))
        {
            return Err(document::invalid(
                "invalid instruction or reserved Markdown fence",
            ));
        }
        Ok(())
    }
}

#[derive(Clone, Debug)]
pub struct SkillDeployment {
    pub name: String,
    pub targets: BTreeSet<String>,
}

type SkillTargets = BTreeMap<String, BTreeSet<String>>;

#[derive(Default, Serialize, Deserialize)]
#[serde(default)]
struct SkillAssignments {
    global: Option<SkillTargets>,
    projects: BTreeMap<String, SkillTargets>,
}

#[derive(Default, Serialize, Deserialize)]
#[serde(default)]
struct RuleDeliverySettings {
    global: ScopeDelivery,
    projects: BTreeMap<String, ScopeDelivery>,
}

#[derive(Default, Serialize, Deserialize)]
#[serde(default)]
struct ScopeDelivery {
    instructions: RuleDelivery,
    rules: RuleDelivery,
}

impl ScopeDelivery {
    fn get(&self, kind: InstructionKind) -> &RuleDelivery {
        match kind {
            InstructionKind::Instruction => &self.instructions,
            InstructionKind::Rule => &self.rules,
        }
    }

    fn get_mut(&mut self, kind: InstructionKind) -> &mut RuleDelivery {
        match kind {
            InstructionKind::Instruction => &mut self.instructions,
            InstructionKind::Rule => &mut self.rules,
        }
    }
}

#[derive(Serialize, Deserialize)]
#[serde(default)]
struct RuleDelivery {
    enabled_by_default: bool,
    agents: BTreeMap<String, bool>,
}

impl Default for RuleDelivery {
    fn default() -> Self {
        Self {
            enabled_by_default: true,
            agents: BTreeMap::new(),
        }
    }
}

impl RuleDelivery {
    fn allows(&self, agent: &str) -> bool {
        self.agents
            .get(agent)
            .copied()
            .unwrap_or(self.enabled_by_default)
    }
}

#[derive(Clone, Debug)]
pub struct LibraryAssets {
    layout: LibraryLayout,
}

impl LibraryAssets {
    pub fn new(layout: LibraryLayout) -> Self {
        Self { layout }
    }

    pub fn save_instruction(&self, item: &Instruction) -> io::Result<()> {
        item.validate()?;
        self.layout.ensure()?;
        let dir = self.layout.root().join(item.kind.dir());
        document::directory(&dir, true)?;
        document::write(
            &dir.join(format!("{}.md", item.metadata.id)),
            &item.metadata,
            &item.content,
        )?;
        self.recheck_after_rule_edit(item.kind, item.metadata.id)
    }

    pub fn remove_instruction(&self, kind: InstructionKind, id: Uuid) -> io::Result<()> {
        let dir = self.layout.root().join(kind.dir());
        document::directory(&dir, false)?;
        fs::remove_file(dir.join(format!("{id}.md")))?;
        self.recheck_after_rule_edit(kind, id)
    }

    fn recheck_after_rule_edit(&self, kind: InstructionKind, id: Uuid) -> io::Result<()> {
        let manifest = crate::AppliedManifest::load(&self.layout.applied_file())?;
        let id = format!("{ASSET_PREFIX}{}/{id}", kind.dir());
        let mut checked = BTreeSet::new();
        for entry in manifest
            .entries
            .values()
            .filter(|entry| entry.items.contains_key(&id))
        {
            let (root, scope, key) = match &entry.scope {
                crate::AppliedScope::Global => (std::env::current_dir()?, SyncScope::Global, None),
                crate::AppliedScope::Project(root) if root.is_dir() => (
                    root.clone(),
                    SyncScope::Project,
                    Some(crate::memory::project_key(root)?),
                ),
                crate::AppliedScope::Project(_) => continue,
            };
            if checked.insert((key.clone(), root.clone())) {
                self.recheck_managed_rules(&PathCtx::new(root), scope, key.as_deref())?;
            }
        }
        Ok(())
    }

    /// 导入外部 Markdown 为新条目。目标及作用域由调用方显式指定，不从来源提权。
    pub fn import_instruction(
        &self,
        kind: InstructionKind,
        path: &std::path::Path,
        project_key: Option<String>,
        targets: BTreeSet<String>,
        priority: i32,
    ) -> io::Result<Instruction> {
        let mut item = Self::read_instruction(kind, path)?;
        item.metadata.project_key = project_key;
        item.metadata.targets = targets;
        item.metadata.priority = priority;
        self.save_instruction(&item)?;
        Ok(item)
    }

    pub fn read_instruction(
        kind: InstructionKind,
        path: &std::path::Path,
    ) -> io::Result<Instruction> {
        let text = document::read_markdown(path)?.ok_or_else(|| {
            io::Error::new(io::ErrorKind::NotFound, "instruction source not found")
        })?;
        let content = if text.starts_with("---\n")
            || text.starts_with("---\r\n")
            || text.starts_with("\u{feff}---")
        {
            document::decode::<serde_json::Value>(&text)?.1.to_owned()
        } else {
            text
        };
        Ok(Instruction::new(
            kind,
            path.file_stem()
                .and_then(|s| s.to_str())
                .unwrap_or("Imported instruction")
                .to_owned(),
            content,
        ))
    }

    pub fn list_instructions(&self, project_key: Option<&str>) -> io::Result<Vec<Instruction>> {
        self.list_instruction_kinds(
            project_key,
            [InstructionKind::Instruction, InstructionKind::Rule],
        )
    }

    pub fn list_current_instructions(
        &self,
        project_key: Option<&str>,
    ) -> io::Result<Vec<Instruction>> {
        self.list_instruction_kinds(project_key, [InstructionKind::Instruction])
    }

    fn list_instruction_kinds(
        &self,
        project_key: Option<&str>,
        kinds: impl IntoIterator<Item = InstructionKind>,
    ) -> io::Result<Vec<Instruction>> {
        let mut items = Vec::new();
        for kind in kinds {
            let dir = self.layout.root().join(kind.dir());
            if !document::directory(&dir, false)? {
                continue;
            }
            for entry in fs::read_dir(dir)? {
                let path = entry?.path();
                if let Some(stem) = path
                    .file_stem()
                    .and_then(|s| s.to_str())
                    .filter(|_| path.extension().is_some_and(|ext| ext == "md"))
                    && let Ok(id) = Uuid::parse_str(stem)
                    && stem == id.to_string()
                    && let Some(raw) = document::read_markdown(&path)?
                {
                    let (metadata, body) = document::decode::<InstructionMetadata>(&raw)?;
                    if metadata.id != id {
                        return Err(document::invalid(
                            "instruction UUID does not match filename",
                        ));
                    }
                    if metadata.project_key.as_deref() != project_key {
                        continue;
                    }
                    let item = Instruction {
                        kind,
                        metadata,
                        content: body.to_owned(),
                    };
                    item.validate()?;
                    items.push(item);
                }
            }
        }
        items.sort_by_key(|i| {
            (
                std::cmp::Reverse(i.metadata.priority),
                i.kind == InstructionKind::Rule,
                i.metadata.id,
            )
        });
        Ok(items)
    }

    fn delivery_settings(&self) -> io::Result<RuleDeliverySettings> {
        match fs::read(self.layout.root().join(".rule-delivery.json")) {
            Ok(raw) => serde_json::from_slice(&raw).map_err(io::Error::other),
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                Ok(RuleDeliverySettings::default())
            }
            Err(error) => Err(error),
        }
    }

    fn desired_rules(
        &self,
        ctx: &PathCtx,
        scope: SyncScope,
        project_key: Option<&str>,
    ) -> io::Result<Vec<DesiredItem>> {
        self.desired_rules_for(ctx, scope, project_key, &self.delivery_settings()?, false)
    }

    fn desired_rules_for(
        &self,
        ctx: &PathCtx,
        scope: SyncScope,
        project_key: Option<&str>,
        delivery: &RuleDeliverySettings,
        instructions_only: bool,
    ) -> io::Result<Vec<DesiredItem>> {
        if (scope == SyncScope::Project) != project_key.is_some() || project_key == Some("") {
            return Err(document::invalid(
                "project reconciliation requires a project key; global requires none",
            ));
        }
        let overrides = match project_key {
            Some(key) => delivery.projects.get(key),
            None => Some(&delivery.global),
        };
        let instructions = if instructions_only {
            self.list_current_instructions(project_key)?
        } else {
            self.list_instructions(project_key)?
        };
        Ok(instructions
            .into_iter()
            .filter(|item| item.metadata.enabled)
            .map(|mut item| {
                if let Some(overrides) = overrides {
                    item.metadata
                        .targets
                        .retain(|agent| overrides.get(item.kind).allows(agent));
                }
                DesiredItem {
                    id: format!("{ASSET_PREFIX}{}/{}", item.kind.dir(), item.metadata.id),
                    name: item.metadata.id.to_string(),
                    kind: ManagedKind::Fence,
                    conflict_kind: ConflictKind::Fence,
                    routes: rule_routes(ctx, scope, &item.metadata.targets),
                    targets: item.metadata.targets,
                    content: item.content.into_bytes(),
                    skip_session_for: item.metadata.skip_session_for,
                }
            })
            .collect())
    }

    fn desired(
        &self,
        ctx: &PathCtx,
        scope: SyncScope,
        project_key: Option<&str>,
        skills: &[SkillDeployment],
    ) -> io::Result<Vec<DesiredItem>> {
        let mut items = self.desired_rules(ctx, scope, project_key)?;
        items.extend(self.desired_skills(ctx, scope, skills)?);
        Ok(items)
    }

    fn desired_skills(
        &self,
        ctx: &PathCtx,
        scope: SyncScope,
        skills: &[SkillDeployment],
    ) -> io::Result<Vec<DesiredItem>> {
        let mut items = Vec::new();
        let store = SkillStore::new(self.layout.clone());
        for selection in skills.iter().filter(|s| !s.targets.is_empty()) {
            let mut routes = BTreeMap::<String, WriteRoute>::new();
            for agent in &selection.targets {
                let path = skill_root(agent, scope).ok_or_else(|| {
                    io::Error::new(
                        io::ErrorKind::Unsupported,
                        format!("no native skill directory for {agent} in {scope:?}"),
                    )
                })?;
                routes
                    .entry(format!("{path:?}"))
                    .or_insert_with(|| WriteRoute {
                        path,
                        additional_path: (agent == "agy"
                            && scope == SyncScope::Global
                            && ctx.home.join(crate::agents::AGY_IDE_CONFIG).is_dir())
                        .then(|| crate::PathPattern::home(crate::agents::AGY_IDE_SKILLS)),
                        agents: BTreeSet::new(),
                        projection: None,
                    })
                    .agents
                    .insert(agent.clone());
            }
            items.push(DesiredItem {
                id: format!("{ASSET_PREFIX}skills/{}", selection.name),
                name: selection.name.clone(),
                kind: ManagedKind::Directory,
                conflict_kind: ConflictKind::SkillDirectory,
                targets: selection.targets.clone(),
                routes: routes.into_values().collect(),
                content: store.get(&selection.name)?.encode()?,
                skip_session_for: BTreeSet::new(),
            });
        }
        Ok(items)
    }

    /// 仅刷新失去共享资格的既有规则。未 Apply 的普通编辑不触发写入。
    pub fn recheck_managed_rules(
        &self,
        ctx: &PathCtx,
        scope: SyncScope,
        project_key: Option<&str>,
    ) -> io::Result<Option<SyncReport>> {
        let applied_scope = match scope {
            SyncScope::Global => crate::AppliedScope::Global,
            SyncScope::Project => {
                crate::AppliedScope::Project(crate::physical_path(&ctx.proj_dir)?)
            }
        };
        let manifest = crate::AppliedManifest::load(&self.layout.applied_file())?;
        let managed: Vec<_> = manifest
            .entries
            .iter()
            .filter(|(_, entry)| entry.scope == applied_scope && entry.kind == ManagedKind::Fence)
            .collect();
        if managed.is_empty() {
            return Ok(None);
        }
        let mut desired = self.desired_rules(ctx, scope, project_key)?;
        let desired_targets: BTreeMap<_, _> = desired
            .iter()
            .map(|item| (&item.id, &item.targets))
            .collect();
        let installed = crate::HostInstalledOrDetectedReaders::detect_at(&ctx.home);
        let view = crate::scope::ReadScope::capture(ctx, &installed)?;
        let stale = managed.iter().any(|(path, entry)| {
            let readers = view.readers(path, &BTreeMap::new());
            entry.items.iter().any(|(id, item)| {
                desired_targets.get(id).is_none_or(|targets| {
                    !readers.is_subset(targets) || !item.owners.is_subset(targets)
                })
            })
        });
        if !stale {
            return Ok(None);
        }
        // 只处理已经 Apply 的来源，避免安全撤出顺带投放尚未 Apply 的新规则。
        desired.retain_mut(|item| {
            let previously_approved: BTreeSet<_> = managed
                .iter()
                .filter_map(|(_, entry)| entry.items.get(&item.id))
                .flat_map(|previous| previous.targets.iter())
                .collect();
            item.targets
                .retain(|agent| previously_approved.contains(agent));
            !item.targets.is_empty()
        });
        let request = SyncRequest {
            ctx,
            scope,
            items: &desired,
            conflict_choices: &[],
        };
        SyncEngine::new(self.layout.clone(), NativeAdapter::for_context(ctx)?)
            .reconcile_domain(&request, rule_id)
            .map(Some)
    }

    /// 读取可跨设备复用的投放意图；首次打开没有声明时沿用此前受管投放。
    pub fn saved_skill_deployments(
        &self,
        ctx: &PathCtx,
        scope: SyncScope,
        project_key: Option<&str>,
    ) -> io::Result<Vec<SkillDeployment>> {
        let settings = self.skill_assignments()?;
        let targets = match (scope, project_key) {
            (SyncScope::Global, None) => settings.global,
            (SyncScope::Project, Some(key)) => settings.projects.get(key).cloned(),
            _ => return Err(document::invalid("invalid skill deployment scope")),
        };
        targets.map_or_else(
            || self.deployed_skills(ctx, scope),
            |targets| {
                Ok(targets
                    .into_iter()
                    .map(|(name, targets)| SkillDeployment { name, targets })
                    .collect())
            },
        )
    }

    pub fn save_skill_deployments(
        &self,
        scope: SyncScope,
        project_key: Option<&str>,
        deployments: &[SkillDeployment],
    ) -> io::Result<()> {
        if deployments.iter().any(|skill| {
            !crate::skills::valid_name(&skill.name)
                || skill
                    .targets
                    .iter()
                    .any(|agent| skill_root(agent, scope).is_none())
        }) {
            return Err(document::invalid(
                "invalid skill deployment or unsupported Agent scope",
            ));
        }
        self.layout.ensure()?;
        let _lock = document::write_lock(self.layout.root(), ".skill-targets.lock")?;
        let mut settings = self.skill_assignments()?;
        let targets: SkillTargets = deployments
            .iter()
            .filter(|skill| !skill.targets.is_empty())
            .map(|skill| (skill.name.clone(), skill.targets.clone()))
            .collect();
        let previous = match (scope, project_key) {
            (SyncScope::Global, None) => settings.global.replace(targets.clone()),
            (SyncScope::Project, Some(key))
                if (key.starts_with("repo-v1:") || key.starts_with("local-v1:"))
                    && key.split_once(':').is_some_and(|(_, hash)| {
                        hash.len() == 64 && hash.bytes().all(|byte| byte.is_ascii_hexdigit())
                    }) =>
            {
                settings.projects.insert(key.to_owned(), targets.clone())
            }
            _ => {
                return Err(document::invalid(
                    "skill deployment requires a stable project key",
                ));
            }
        };
        if previous.as_ref() != Some(&targets) {
            let bytes = serde_json::to_vec_pretty(&settings).map_err(io::Error::other)?;
            arbiter_workspace::atomic_write_bytes(
                &self.layout.root().join("skill-targets.json"),
                &bytes,
                true,
            )
            .map_err(io::Error::other)?;
        }
        Ok(())
    }

    fn skill_assignments(&self) -> io::Result<SkillAssignments> {
        match fs::read(self.layout.root().join("skill-targets.json")) {
            Ok(data) => serde_json::from_slice(&data).map_err(io::Error::other),
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                Ok(SkillAssignments::default())
            }
            Err(error) => Err(error),
        }
    }

    pub fn deployed_skills(
        &self,
        ctx: &PathCtx,
        scope: SyncScope,
    ) -> io::Result<Vec<SkillDeployment>> {
        let scope = match scope {
            SyncScope::Global => crate::AppliedScope::Global,
            SyncScope::Project => {
                crate::AppliedScope::Project(crate::physical_path(&ctx.proj_dir)?)
            }
        };
        let manifest = crate::AppliedManifest::load(&self.layout.applied_file())?;
        let mut deployed = BTreeMap::<String, BTreeSet<String>>::new();
        for entry in manifest
            .entries
            .into_values()
            .filter(|entry| entry.scope == scope && entry.kind == ManagedKind::Directory)
        {
            for (id, item) in entry.items {
                if let Some(name) = id.strip_prefix("library-asset/skills/") {
                    deployed
                        .entry(name.to_owned())
                        .or_default()
                        .extend(item.targets);
                }
            }
        }
        Ok(deployed
            .into_iter()
            .map(|(name, targets)| SkillDeployment { name, targets })
            .collect())
    }

    pub fn sync_instruction_kind(
        &self,
        ctx: &PathCtx,
        scope: SyncScope,
        project_key: Option<&str>,
        kind: InstructionKind,
        agent: Option<&str>,
        action: SyncAction,
    ) -> io::Result<SyncReport> {
        let _delivery_lock = if action == SyncAction::Preview {
            None
        } else {
            self.layout.ensure()?;
            Some(document::write_lock(
                self.layout.root(),
                ".rule-delivery.lock",
            )?)
        };
        let mut delivery = self.delivery_settings()?;
        let selection = match project_key {
            Some(key) => delivery.projects.entry(key.to_owned()).or_default(),
            None => &mut delivery.global,
        }
        .get_mut(kind);
        let enabled = action != SyncAction::Rollback;
        let changed = match agent {
            Some(agent) if enabled == selection.enabled_by_default => {
                selection.agents.remove(agent).is_some()
            }
            Some(agent) => selection.agents.insert(agent.to_owned(), enabled) != Some(enabled),
            None => {
                let changed =
                    selection.enabled_by_default != enabled || !selection.agents.is_empty();
                selection.enabled_by_default = enabled;
                selection.agents.clear();
                changed
            }
        };
        let applied_scope = match scope {
            SyncScope::Global => crate::AppliedScope::Global,
            SyncScope::Project => {
                crate::AppliedScope::Project(crate::physical_path(&ctx.proj_dir)?)
            }
        };
        let manifest = crate::AppliedManifest::load(&self.layout.applied_file())?;
        let mut owners: BTreeMap<&str, BTreeSet<&str>> = BTreeMap::new();
        for entry in manifest
            .entries
            .values()
            .filter(|entry| entry.scope == applied_scope)
        {
            for (id, item) in &entry.items {
                owners
                    .entry(id)
                    .or_default()
                    .extend(item.owners.iter().map(String::as_str));
            }
        }
        let prefix = format!("{ASSET_PREFIX}{}/", kind.dir());
        let mut items = self.desired_rules_for(ctx, scope, project_key, &delivery, false)?;
        items.retain_mut(|item| {
            let selected_kind = item.id.starts_with(&prefix);
            if selected_kind && action != SyncAction::Rollback && agent.is_none() {
                return !item.targets.is_empty();
            }
            let previous = owners.get(item.id.as_str());
            item.targets.retain(|target| {
                let already_applied =
                    previous.is_some_and(|owners| owners.contains(target.as_str()));
                if !selected_kind {
                    already_applied
                } else if action == SyncAction::Rollback {
                    already_applied && agent.is_some_and(|agent| agent != target)
                } else {
                    already_applied || agent == Some(target.as_str())
                }
            });
            !item.targets.is_empty()
        });
        let report = SyncEngine::new(self.layout.clone(), NativeAdapter::for_context(ctx)?)
            .sync_selected(
                &SyncRequest {
                    ctx,
                    scope,
                    items: &items,
                    conflict_choices: &[],
                },
                rule_id,
                None,
                action,
            )?;
        if changed && action != SyncAction::Preview {
            let data = serde_json::to_vec_pretty(&delivery).map_err(io::Error::other)?;
            arbiter_workspace::atomic_write_bytes(
                &self.layout.root().join(".rule-delivery.json"),
                &data,
                true,
            )
            .map_err(io::Error::other)?;
        }
        Ok(report)
    }

    pub fn sync_skills(
        &self,
        ctx: &PathCtx,
        scope: SyncScope,
        project_key: Option<&str>,
        agent: Option<&str>,
        action: SyncAction,
    ) -> io::Result<SyncReport> {
        let mut deployments = Vec::new();
        if action != SyncAction::Rollback {
            let available = SkillStore::new(self.layout.clone()).list()?;
            deployments = self.saved_skill_deployments(ctx, scope, project_key)?;
            deployments.retain(|skill| {
                available.contains(&skill.name)
                    && agent.is_none_or(|agent| skill.targets.contains(agent))
            });
        }
        let mut items = self.desired_skills(ctx, scope, &deployments)?;
        if let Some(agent) = agent {
            for item in &mut items {
                item.routes.retain(|route| route.agents.contains(agent));
            }
        }
        fn is_skill(id: &str) -> bool {
            id.starts_with("library-asset/skills/")
        }
        SyncEngine::new(self.layout.clone(), NativeAdapter::for_context(ctx)?).sync_selected(
            &SyncRequest {
                ctx,
                scope,
                items: &items,
                conflict_choices: &[],
            },
            is_skill,
            agent,
            action,
        )
    }

    /// 在宿主 CLI 或回退条件变化时重新核对规则，无需提供技能部署选择。
    pub fn reconcile_rules(
        &self,
        ctx: &PathCtx,
        scope: SyncScope,
        project_key: Option<&str>,
        choices: &[ConflictChoice],
    ) -> io::Result<SyncReport> {
        let items = self.desired_rules(ctx, scope, project_key)?;
        SyncEngine::new(self.layout.clone(), NativeAdapter::for_context(ctx)?).reconcile_domain(
            &SyncRequest {
                ctx,
                scope,
                items: &items,
                conflict_choices: choices,
            },
            rule_id,
        )
    }

    /// `skills` 为该物理作用域的完整选择。撤销时从选择中删除技能/Agent；指令同理先修改源文件。
    /// 规则、技能及 OpenCode 引用由同一 SyncEngine 对账，保留其他子域的受管键。
    pub fn reconcile(
        &self,
        ctx: &PathCtx,
        scope: SyncScope,
        project_key: Option<&str>,
        skills: &[SkillDeployment],
        choices: &[ConflictChoice],
    ) -> io::Result<SyncReport> {
        let items = self.desired(ctx, scope, project_key, skills)?;
        SyncEngine::new(self.layout.clone(), NativeAdapter::for_context(ctx)?).reconcile_assets(
            &SyncRequest {
                ctx,
                scope,
                items: &items,
                conflict_choices: choices,
            },
        )
    }

    pub fn preview(
        &self,
        ctx: &PathCtx,
        scope: SyncScope,
        project_key: Option<&str>,
        skills: &[SkillDeployment],
        choices: &[ConflictChoice],
    ) -> io::Result<SyncReport> {
        let items = self.desired(ctx, scope, project_key, skills)?;
        SyncEngine::new(self.layout.clone(), NativeAdapter::for_context(ctx)?).preview_assets(
            &SyncRequest {
                ctx,
                scope,
                items: &items,
                conflict_choices: choices,
            },
        )
    }

    /// 资源库只启用指令与技能；既有规则仅维持已经确认的投放并重判共享安全。
    pub fn sync_current_assets(
        &self,
        ctx: &PathCtx,
        scope: SyncScope,
        project_key: Option<&str>,
        skills: &[SkillDeployment],
        choices: &[ConflictChoice],
        action: SyncAction,
    ) -> io::Result<SyncReport> {
        let applied_scope = match scope {
            SyncScope::Global => crate::AppliedScope::Global,
            SyncScope::Project => {
                crate::AppliedScope::Project(crate::physical_path(&ctx.proj_dir)?)
            }
        };
        let manifest = crate::AppliedManifest::load(&self.layout.applied_file())?;
        let mut legacy_targets = BTreeMap::<&str, BTreeSet<&str>>::new();
        let legacy_prefix = "library-asset/rules/";
        for entry in manifest
            .entries
            .values()
            .filter(|entry| entry.scope == applied_scope)
        {
            for (id, item) in entry
                .items
                .iter()
                .filter(|(id, _)| id.starts_with(legacy_prefix))
            {
                legacy_targets
                    .entry(id)
                    .or_default()
                    .extend(item.targets.iter().map(String::as_str));
            }
        }
        let mut items = self.desired_rules_for(
            ctx,
            scope,
            project_key,
            &self.delivery_settings()?,
            legacy_targets.is_empty(),
        )?;
        items.retain_mut(|item| {
            if !item.id.starts_with(legacy_prefix) {
                return true;
            }
            if let Some(targets) = legacy_targets.get(item.id.as_str()) {
                item.targets
                    .retain(|agent| targets.contains(agent.as_str()));
            } else {
                item.targets.clear();
            }
            !item.targets.is_empty()
        });
        items.extend(self.desired_skills(ctx, scope, skills)?);
        let request = SyncRequest {
            ctx,
            scope,
            items: &items,
            conflict_choices: choices,
        };
        let engine = SyncEngine::new(self.layout.clone(), NativeAdapter::for_context(ctx)?);
        match action {
            SyncAction::Preview => engine.preview_assets(&request),
            SyncAction::Apply => engine.reconcile_assets(&request),
            SyncAction::Rollback => {
                Err(document::invalid("select an individual asset for rollback"))
            }
        }
    }

    /// 只读、仅返回目标 Agent 的隔离正文；调用方将其附加到会话专属上下文。
    pub fn session_rules(
        &self,
        ctx: &PathCtx,
        project_key: Option<&str>,
        agent_id: &str,
    ) -> io::Result<String> {
        let delivery = self.delivery_settings()?;
        let mut sections = Vec::new();
        for (scope, key) in [(SyncScope::Global, None), (SyncScope::Project, project_key)] {
            if scope == SyncScope::Project && key.is_none() {
                continue;
            }
            let items = self.desired_rules_for(ctx, scope, key, &delivery, false)?;
            if !items.iter().any(|item| item.targets.contains(agent_id)) {
                continue;
            }
            let engine = SyncEngine::new(self.layout.clone(), NativeAdapter::for_context(ctx)?);
            let report = engine.preview_session_rules(&SyncRequest {
                ctx,
                scope,
                items: &items,
                conflict_choices: &[],
            })?;
            for i in report.session_injections(agent_id) {
                sections.push(
                    std::str::from_utf8(&i.content)
                        .map_err(io::Error::other)?
                        .to_owned(),
                );
            }
        }
        Ok(sections.join("\n\n"))
    }
}
