use crate::model::{
    CompactHierarchyEdge, CompactImport, CompactSymbolDef, FileImportMeta, HierarchyGutterMark,
    HierarchyMarkKind, INDEX_SCHEMA_VERSION, IndexedFile, MatchConfidence, NO_STR,
    NavAction, NavCandidate, NavContext, NavCursorKind, NavResolution, ParsedFileSkeleton,
    ParsedImport, RefKind, ReferenceQueryResult, StringPool, SymbolDef, SymbolKind, SymbolRef,
};
use crate::parser::{SupportedLang, parse_file_skeleton, scan_file_refs, strip_type_arguments};
use arbiter_workspace::{RootProject, Workspace, WorkspaceKind, is_home_root};
use ignore::WalkBuilder;
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet, VecDeque};
use std::fs;
use std::hash::{Hash, Hasher};
use std::io::{BufReader, BufWriter, Write};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::UNIX_EPOCH;

const MAX_INDEXABLE_FILE_BYTES: u64 = 1_500_000;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CompactFileEntry {
    pub rel_path: u32,
    pub abs_path: u32,
    pub repo_id: u32,
    pub lang: u32,
    pub package_ns: u32,
    pub mtime_secs: u64,
    pub size_bytes: u64,
    pub imports: Vec<CompactImport>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct SymbolStore {
    pub pool: StringPool,
    pub files: Vec<CompactFileEntry>,
    pub defs: Vec<CompactSymbolDef>,
    pub defs_by_name: HashMap<u32, Vec<u32>>,
    pub defs_by_type: HashMap<u32, Vec<u32>>,
    pub file_defs: Vec<Vec<u32>>,
    pub file_edges: Vec<Vec<CompactHierarchyEdge>>,
    pub subtypes_by_super: HashMap<u32, Vec<CompactHierarchyEdge>>,
    pub supertypes_by_sub: HashMap<u32, Vec<CompactHierarchyEdge>>,
    #[serde(skip)]
    path_to_file_id: HashMap<PathBuf, u32>,
    #[serde(skip)]
    free_def_slots: Vec<u32>,
}

impl SymbolStore {
    pub fn rebuild_runtime_maps(&mut self) {
        self.pool.rebuild_map();
        self.path_to_file_id.clear();
        self.free_def_slots.clear();
        for (fid, entry) in self.files.iter().enumerate() {
            let abs = self.pool.get(entry.abs_path);
            if !abs.is_empty() {
                self.path_to_file_id.insert(PathBuf::from(abs), fid as u32);
            }
        }
        for (idx, def) in self.defs.iter().enumerate() {
            if def.name == NO_STR {
                self.free_def_slots.push(idx as u32);
            }
        }
    }

    pub fn memory_stats(&self) -> (usize, usize, usize) {
        (self.files.len(), self.defs.len(), self.pool.len())
    }

    pub fn contains_abs_path(&self, abs_path: &Path) -> bool {
        self.path_to_file_id.contains_key(abs_path)
    }

    pub fn remove_file(&mut self, abs_path: &Path) {
        let Some(&fid_u32) = self.path_to_file_id.get(abs_path) else {
            return;
        };
        let fid = fid_u32 as usize;
        self.clear_file_entries(fid);
        if let Some(entry) = self.files.get_mut(fid) {
            entry.abs_path = NO_STR;
            entry.rel_path = NO_STR;
            entry.imports.clear();
        }
        self.path_to_file_id.remove(abs_path);
    }

    pub fn update_file(&mut self, abs_path: &Path, rel_path: &Path, repo_id: &str, content: &str) {
        let Some(skel) = parse_file_skeleton(rel_path, content) else {
            self.remove_file(abs_path);
            return;
        };
        let (mtime_secs, size_bytes) = fs::metadata(abs_path)
            .map(|m| {
                let mtime = m
                    .modified()
                    .ok()
                    .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                    .map(|d| d.as_secs())
                    .unwrap_or(0);
                (mtime, m.len())
            })
            .unwrap_or((0, content.len() as u64));

        self.insert_parsed_skeleton(
            abs_path,
            rel_path,
            repo_id,
            mtime_secs,
            size_bytes,
            skel,
        );
    }

    fn insert_parsed_skeleton(
        &mut self,
        abs_path: &Path,
        rel_path: &Path,
        repo_id: &str,
        mtime_secs: u64,
        size_bytes: u64,
        skel: ParsedFileSkeleton,
    ) {
        let fid = if let Some(&existing_fid) = self.path_to_file_id.get(abs_path) {
            self.clear_file_entries(existing_fid as usize);
            existing_fid as usize
        } else {
            let new_fid = self.files.len();
            self.files.push(CompactFileEntry {
                rel_path: NO_STR,
                abs_path: NO_STR,
                repo_id: NO_STR,
                lang: NO_STR,
                package_ns: NO_STR,
                mtime_secs: 0,
                size_bytes: 0,
                imports: Vec::new(),
            });
            self.file_defs.push(Vec::new());
            self.file_edges.push(Vec::new());
            self.path_to_file_id
                .insert(abs_path.to_path_buf(), new_fid as u32);
            new_fid
        };

        let rel_s = rel_path.to_string_lossy().replace('\\', "/");
        let abs_s = abs_path.to_string_lossy().to_string();
        let rel_id = self.pool.intern(&rel_s);
        let abs_id = self.pool.intern(&abs_s);
        let repo_str_id = self.pool.intern(repo_id);
        let lang_id = self.pool.intern(&skel.lang);
        let pkg_id = skel
            .package_ns
            .as_deref()
            .map(|p| self.pool.intern(p))
            .unwrap_or(NO_STR);

        let compact_imports: Vec<CompactImport> = skel
            .imports
            .iter()
            .map(|imp| CompactImport {
                imported_name: self.pool.intern(&imp.imported_name),
                alias: imp
                    .alias
                    .as_deref()
                    .map(|a| self.pool.intern(a))
                    .unwrap_or(NO_STR),
                module_path: self.pool.intern(&imp.module_path),
                kind: imp.kind,
            })
            .collect();

        self.files[fid] = CompactFileEntry {
            rel_path: rel_id,
            abs_path: abs_id,
            repo_id: repo_str_id,
            lang: lang_id,
            package_ns: pkg_id,
            mtime_secs,
            size_bytes,
            imports: compact_imports,
        };

        let mut new_def_ids = Vec::with_capacity(skel.defs.len());
        for d in skel.defs {
            let name_id = self.pool.intern(&d.name);
            let qname_id = self.pool.intern(&d.qualified_name);
            let parent_id = d
                .parent_name
                .as_deref()
                .map(|p| self.pool.intern(p))
                .unwrap_or(NO_STR);
            let sig_id = d
                .signature
                .as_deref()
                .map(|s| self.pool.intern(s))
                .unwrap_or(NO_STR);
            let ret_id = d
                .return_or_type
                .as_deref()
                .map(|r| self.pool.intern(r))
                .unwrap_or(NO_STR);

            let compact = CompactSymbolDef {
                name: name_id,
                qualified_name: qname_id,
                kind: d.kind,
                file_id: fid as u32,
                line: d.line,
                col: d.col,
                end_line: d.end_line,
                parent_name: parent_id,
                package_ns: pkg_id,
                signature: sig_id,
                return_or_type: ret_id,
                repo_id: repo_str_id,
            };

            let def_idx = if let Some(reuse) = self.free_def_slots.pop() {
                self.defs[reuse as usize] = compact;
                reuse
            } else {
                let idx = self.defs.len() as u32;
                self.defs.push(compact);
                idx
            };

            self.defs_by_name.entry(name_id).or_default().push(def_idx);
            if parent_id != NO_STR {
                self.defs_by_type
                    .entry(parent_id)
                    .or_default()
                    .push(def_idx);
            }
            new_def_ids.push(def_idx);
        }
        self.file_defs[fid] = new_def_ids;

        let mut new_edges = Vec::with_capacity(skel.hierarchy_edges.len());
        for edge in skel.hierarchy_edges {
            let sub_id = self.pool.intern(&edge.sub_type);
            let super_id = self.pool.intern(&edge.super_type);
            let ce = CompactHierarchyEdge {
                sub_type: sub_id,
                super_type: super_id,
                file_id: fid as u32,
                sub_line: edge.sub_line,
            };
            self.subtypes_by_super
                .entry(super_id)
                .or_default()
                .push(ce.clone());
            self.supertypes_by_sub
                .entry(sub_id)
                .or_default()
                .push(ce.clone());
            new_edges.push(ce);
        }
        self.file_edges[fid] = new_edges;
    }

    fn clear_file_entries(&mut self, fid: usize) {
        if let Some(def_indices) = self.file_defs.get_mut(fid) {
            for &def_idx in def_indices.iter() {
                if let Some(def) = self.defs.get_mut(def_idx as usize) {
                    if let Some(bucket) = self.defs_by_name.get_mut(&def.name) {
                        bucket.retain(|&idx| idx != def_idx);
                    }
                    if def.parent_name != NO_STR {
                        if let Some(bucket) = self.defs_by_type.get_mut(&def.parent_name) {
                            bucket.retain(|&idx| idx != def_idx);
                        }
                    }
                    def.name = NO_STR;
                    self.free_def_slots.push(def_idx);
                }
            }
            def_indices.clear();
        }
        if let Some(edges) = self.file_edges.get_mut(fid) {
            let fid_u32 = fid as u32;
            for edge in edges.iter() {
                if let Some(bucket) = self.subtypes_by_super.get_mut(&edge.super_type) {
                    bucket.retain(|e| e.file_id != fid_u32);
                }
                if let Some(bucket) = self.supertypes_by_sub.get_mut(&edge.sub_type) {
                    bucket.retain(|e| e.file_id != fid_u32);
                }
            }
            edges.clear();
        }
    }

    pub fn materialize_def(&self, compact: &CompactSymbolDef) -> Option<SymbolDef> {
        if compact.name == NO_STR {
            return None;
        }
        let file_entry = self.files.get(compact.file_id as usize)?;
        let abs = self.pool.get(file_entry.abs_path);
        if abs.is_empty() {
            return None;
        }
        Some(SymbolDef {
            name: self.pool.get(compact.name).to_string(),
            qualified_name: self.pool.get(compact.qualified_name).to_string(),
            kind: compact.kind,
            file: PathBuf::from(abs),
            line: compact.line,
            col: compact.col,
            end_line: compact.end_line,
            parent_name: self.pool.get_opt(compact.parent_name),
            package_ns: self.pool.get_opt(compact.package_ns),
            signature: self.pool.get_opt(compact.signature),
            return_or_type: self.pool.get_opt(compact.return_or_type),
            repo_id: self.pool.get(compact.repo_id).to_string(),
        })
    }

    pub fn indexed_file_for_entry(&self, entry: &CompactFileEntry) -> Option<IndexedFile> {
        let abs = self.pool.get(entry.abs_path);
        if abs.is_empty() {
            return None;
        }
        Some(IndexedFile {
            rel_path: self.pool.get(entry.rel_path).to_string(),
            abs_path: PathBuf::from(abs),
            repo_id: self.pool.get(entry.repo_id).to_string(),
            lang: self.pool.get(entry.lang).to_string(),
            package_ns: self.pool.get_opt(entry.package_ns),
            mtime_secs: entry.mtime_secs,
            size_bytes: entry.size_bytes,
        })
    }

    pub fn defs_in_file(&self, abs_path: &Path) -> Vec<SymbolDef> {
        let Some(&fid) = self.path_to_file_id.get(abs_path) else {
            return Vec::new();
        };
        let Some(def_indices) = self.file_defs.get(fid as usize) else {
            return Vec::new();
        };
        def_indices
            .iter()
            .filter_map(|&idx| self.defs.get(idx as usize).and_then(|d| self.materialize_def(d)))
            .collect()
    }

    pub fn lookup_file_imports(&self, abs_path: &Path) -> Option<FileImportMeta> {
        let &fid = self.path_to_file_id.get(abs_path)?;
        let entry = self.files.get(fid as usize)?;
        let imports = entry
            .imports
            .iter()
            .map(|ci| ParsedImport {
                imported_name: self.pool.get(ci.imported_name).to_string(),
                alias: self.pool.get_opt(ci.alias),
                module_path: self.pool.get(ci.module_path).to_string(),
                kind: ci.kind,
            })
            .collect();
        Some(FileImportMeta {
            package_ns: self.pool.get_opt(entry.package_ns),
            imports,
        })
    }

    pub fn file_meta(&self, abs_path: &Path) -> Option<IndexedFile> {
        let &fid = self.path_to_file_id.get(abs_path)?;
        let entry = self.files.get(fid as usize)?;
        self.indexed_file_for_entry(entry)
    }

    fn find_defs_by_exact_name(&self, name: &str) -> Vec<(SymbolDef, String)> {
        let Some(name_id) = self.pool.lookup(name) else {
            return Vec::new();
        };
        let Some(indices) = self.defs_by_name.get(&name_id) else {
            return Vec::new();
        };
        let mut out = Vec::with_capacity(indices.len());
        for &idx in indices {
            if let Some(cd) = self.defs.get(idx as usize) {
                if let Some(def) = self.materialize_def(cd) {
                    let rel = self
                        .files
                        .get(cd.file_id as usize)
                        .map(|f| self.pool.get(f.rel_path).to_string())
                        .unwrap_or_default();
                    out.push((def, rel));
                }
            }
        }
        out
    }

    fn find_defs_by_parent_type(&self, type_name: &str, member_name: Option<&str>) -> Vec<(SymbolDef, String)> {
        let Some(type_id) = self.pool.lookup(type_name) else {
            return Vec::new();
        };
        let Some(indices) = self.defs_by_type.get(&type_id) else {
            return Vec::new();
        };
        let mut out = Vec::new();
        for &idx in indices {
            if let Some(cd) = self.defs.get(idx as usize) {
                if let Some(target_member) = member_name {
                    if self.pool.get(cd.name) != target_member {
                        continue;
                    }
                }
                if let Some(def) = self.materialize_def(cd) {
                    let rel = self
                        .files
                        .get(cd.file_id as usize)
                        .map(|f| self.pool.get(f.rel_path).to_string())
                        .unwrap_or_default();
                    out.push((def, rel));
                }
            }
        }
        out
    }

    fn direct_subtypes(&self, super_type: &str) -> Vec<String> {
        let Some(id) = self.pool.lookup(super_type) else {
            return Vec::new();
        };
        let Some(edges) = self.subtypes_by_super.get(&id) else {
            return Vec::new();
        };
        edges
            .iter()
            .filter_map(|e| self.pool.get_opt(e.sub_type))
            .collect()
    }

    fn direct_supertypes(&self, sub_type: &str) -> Vec<String> {
        let Some(id) = self.pool.lookup(sub_type) else {
            return Vec::new();
        };
        let Some(edges) = self.supertypes_by_sub.get(&id) else {
            return Vec::new();
        };
        edges
            .iter()
            .filter_map(|e| self.pool.get_opt(e.super_type))
            .collect()
    }
}

pub type ProjectBaseIndex = SymbolStore;

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct WorktreeOverlayIndex {
    pub deleted_paths: HashSet<PathBuf>,
    pub overlay: SymbolStore,
    #[serde(skip)]
    shadowed_rel_keys: HashSet<(String, String)>,
}

impl WorktreeOverlayIndex {
    pub fn rebuild_runtime_maps(&mut self) {
        self.overlay.rebuild_runtime_maps();
        self.shadowed_rel_keys.clear();
        for entry in &self.overlay.files {
            let repo = self.overlay.pool.get(entry.repo_id);
            let rel = self.overlay.pool.get(entry.rel_path);
            if !repo.is_empty() && !rel.is_empty() {
                self.shadowed_rel_keys
                    .insert((repo.to_string(), rel.to_string()));
            }
        }
    }

    pub fn update_file(&mut self, abs_path: &Path, rel_path: &Path, repo_id: &str, content: &str) {
        self.deleted_paths.remove(abs_path);
        let rel_norm = rel_path.to_string_lossy().replace('\\', "/");
        self.shadowed_rel_keys
            .insert((repo_id.to_string(), rel_norm));
        self.overlay.update_file(abs_path, rel_path, repo_id, content);
    }

    pub fn remove_file(&mut self, abs_path: &Path) {
        self.deleted_paths.insert(abs_path.to_path_buf());
        self.overlay.remove_file(abs_path);
    }

    pub fn is_shadowed(&self, abs_path: &Path, repo_id: &str, rel_path: &str) -> bool {
        self.deleted_paths.contains(abs_path)
            || self.overlay.contains_abs_path(abs_path)
            || self
                .shadowed_rel_keys
                .contains(&(repo_id.to_string(), rel_path.replace('\\', "/")))
    }

    pub fn build_for_workspace(ws: &Workspace) -> Self {
        let mut idx = Self::default();
        let WorkspaceKind::Physical {
            path,
            worktree_spec,
        } = &ws.kind
        else {
            return idx;
        };
        if is_home_root(path) {
            return idx;
        }
        let Some(spec) = worktree_spec else {
            return idx;
        };

        for mounted in &spec.mounted_repos {
            let wt_path = &mounted.worktree_path;
            if !wt_path.is_dir() || is_home_root(wt_path) {
                continue;
            }
            let repo_id = mounted.repo_name.clone();
            let mut changed_rel: HashSet<String> = HashSet::new();
            let mut deleted_rel: HashSet<String> = HashSet::new();

            if mounted.worktree_path != mounted.origin_repo_path
                && mounted.origin_repo_path.is_dir()
            {
                if let Some(origin_head) = git_rev_parse_head(&mounted.origin_repo_path) {
                    collect_git_diff_names(wt_path, &origin_head, &mut changed_rel, &mut deleted_rel);
                }
            }
            collect_git_status_names(wt_path, &mut changed_rel, &mut deleted_rel);

            for del in deleted_rel {
                let norm = del.replace('\\', "/");
                idx.deleted_paths.insert(wt_path.join(&norm));
                idx.deleted_paths
                    .insert(mounted.origin_repo_path.join(&norm));
                idx.shadowed_rel_keys.insert((repo_id.clone(), norm));
            }
            for rel in changed_rel {
                let norm = rel.replace('\\', "/");
                let rel_p = Path::new(&norm);
                let abs_p = wt_path.join(rel_p);
                if SupportedLang::from_path(rel_p).is_none() || !abs_p.is_file() {
                    continue;
                }
                if let Ok(meta) = fs::metadata(&abs_p) {
                    if meta.len() > MAX_INDEXABLE_FILE_BYTES {
                        continue;
                    }
                }
                if let Ok(content) = fs::read_to_string(&abs_p) {
                    idx.update_file(&abs_p, rel_p, &repo_id, &content);
                }
            }
        }

        idx
    }
}

pub struct WorkspaceIndexView<'a> {
    pub base: &'a ProjectBaseIndex,
    pub overlay: Option<&'a WorktreeOverlayIndex>,
}

impl<'a> WorkspaceIndexView<'a> {
    pub fn from_project(project: &RootProject) -> ProjectBaseIndex {
        let mut candidates: Vec<(String, PathBuf, PathBuf)> = Vec::new();
        if !is_home_root(&project.root_path) {
            if project.discovered_repos.is_empty() {
                collect_repo_walk_paths(
                    &project.name,
                    &project.root_path,
                    &mut candidates,
                );
            } else {
                for repo in &project.discovered_repos {
                    if !is_home_root(&repo.abs_path) && repo.abs_path.is_dir() {
                        collect_repo_walk_paths(&repo.name, &repo.abs_path, &mut candidates);
                    }
                }
            }
        }

        // Parallel skeleton parsing; raw file text is dropped immediately after parse.
        let chunk_count = std::thread::available_parallelism()
            .map(|n| n.get().min(4))
            .unwrap_or(2)
            .max(1);
        let chunk_size = (candidates.len() / chunk_count).max(1);
        let mut parsed_items: Vec<(String, PathBuf, PathBuf, u64, u64, ParsedFileSkeleton)> =
            Vec::new();

        if !candidates.is_empty() {
            let results: Vec<Vec<_>> = std::thread::scope(|s| {
                let mut handles = Vec::new();
                for chunk in candidates.chunks(chunk_size) {
                    handles.push(s.spawn(move || {
                        let mut local = Vec::with_capacity(chunk.len());
                        for (repo_id, rel, abs) in chunk {
                            let Ok(meta) = fs::metadata(abs) else {
                                continue;
                            };
                            if meta.len() > MAX_INDEXABLE_FILE_BYTES {
                                continue;
                            }
                            let Ok(content) = fs::read_to_string(abs) else {
                                continue;
                            };
                            let mtime = meta
                                .modified()
                                .ok()
                                .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                                .map(|d| d.as_secs())
                                .unwrap_or(0);
                            if let Some(skel) = parse_file_skeleton(rel, &content) {
                                local.push((
                                    repo_id.clone(),
                                    rel.clone(),
                                    abs.clone(),
                                    mtime,
                                    meta.len(),
                                    skel,
                                ));
                            }
                        }
                        local
                    }));
                }
                handles
                    .into_iter()
                    .map(|h| h.join().unwrap_or_default())
                    .collect()
            });
            for part in results {
                parsed_items.extend(part);
            }
        }

        let mut store = ProjectBaseIndex::default();
        for (repo_id, rel, abs, mtime, size, skel) in parsed_items {
            store.insert_parsed_skeleton(&abs, &rel, &repo_id, mtime, size, skel);
        }
        store
    }

    pub fn defs_in_file(&self, abs_path: &Path) -> Vec<SymbolDef> {
        if let Some(ov) = self.overlay {
            if ov.overlay.contains_abs_path(abs_path) {
                return ov.overlay.defs_in_file(abs_path);
            }
            if ov.deleted_paths.contains(abs_path) {
                return Vec::new();
            }
        }
        self.base.defs_in_file(abs_path)
    }

    pub fn lookup_file_imports(&self, abs_path: &Path) -> Option<FileImportMeta> {
        if let Some(ov) = self.overlay {
            if ov.overlay.contains_abs_path(abs_path) {
                return ov.overlay.lookup_file_imports(abs_path);
            }
        }
        self.base.lookup_file_imports(abs_path)
    }

    pub fn find_definitions(&self, name: &str) -> Vec<SymbolDef> {
        let mut out = Vec::new();
        let mut seen: HashSet<(PathBuf, u32, String)> = HashSet::new();

        if let Some(ov) = self.overlay {
            for (def, _) in ov.overlay.find_defs_by_exact_name(name) {
                if seen.insert((def.file.clone(), def.line, def.name.clone())) {
                    out.push(def);
                }
            }
        }
        for (def, rel) in self.base.find_defs_by_exact_name(name) {
            if let Some(ov) = self.overlay {
                if ov.is_shadowed(&def.file, &def.repo_id, &rel) {
                    continue;
                }
            }
            if seen.insert((def.file.clone(), def.line, def.name.clone())) {
                out.push(def);
            }
        }
        out
    }

    pub fn search_files(&self, query: &str, limit: usize) -> Vec<IndexedFile> {
        let q = query.trim().to_ascii_lowercase();
        if q.is_empty() || limit == 0 {
            return Vec::new();
        }
        let mut out = Vec::new();
        for f in self.all_non_shadowed_files() {
            if f.rel_path.to_ascii_lowercase().contains(&q) {
                out.push(f);
                if out.len() >= limit {
                    break;
                }
            }
        }
        out
    }

    pub fn search(&self, query: &str, limit: usize) -> Vec<SymbolDef> {
        let q = query.trim().to_ascii_lowercase();
        if q.is_empty() || limit == 0 {
            return Vec::new();
        }
        let mut scored: Vec<(i32, SymbolDef)> = Vec::new();
        let mut seen: HashSet<(PathBuf, u32, String)> = HashSet::new();

        let mut collect_from = |store: &SymbolStore, check_shadow: bool| {
            for compact in &store.defs {
                if compact.name == NO_STR {
                    continue;
                }
                let name = store.pool.get(compact.name);
                let name_low = name.to_ascii_lowercase();
                let score = if name_low == q {
                    100
                } else if name_low.starts_with(&q) {
                    70
                } else if name_low.contains(&q) {
                    40
                } else {
                    continue;
                };
                if let Some(def) = store.materialize_def(compact) {
                    if check_shadow {
                        if let Some(ov) = self.overlay {
                            let rel = store
                                .files
                                .get(compact.file_id as usize)
                                .map(|f| store.pool.get(f.rel_path))
                                .unwrap_or("");
                            if ov.is_shadowed(&def.file, &def.repo_id, rel) {
                                continue;
                            }
                        }
                    }
                    if seen.insert((def.file.clone(), def.line, def.name.clone())) {
                        scored.push((score, def));
                    }
                }
            }
        };

        if let Some(ov) = self.overlay {
            collect_from(&ov.overlay, false);
        }
        collect_from(self.base, true);

        scored.sort_by(|a, b| {
            b.0.cmp(&a.0)
                .then_with(|| a.1.name.len().cmp(&b.1.name.len()))
                .then_with(|| a.1.name.cmp(&b.1.name))
        });
        scored.into_iter().take(limit).map(|(_, d)| d).collect()
    }

    fn all_non_shadowed_files(&self) -> Vec<IndexedFile> {
        let mut out = Vec::new();
        if let Some(ov) = self.overlay {
            for entry in &ov.overlay.files {
                if let Some(f) = ov.overlay.indexed_file_for_entry(entry) {
                    out.push(f);
                }
            }
        }
        for entry in &self.base.files {
            if let Some(f) = self.base.indexed_file_for_entry(entry) {
                if let Some(ov) = self.overlay {
                    if ov.is_shadowed(&f.abs_path, &f.repo_id, &f.rel_path) {
                        continue;
                    }
                }
                out.push(f);
            }
        }
        out
    }

    fn active_file_repo_and_imports(
        &self,
        active_file: &Path,
        active_content: Option<&str>,
    ) -> (Option<String>, Option<FileImportMeta>) {
        let repo_id = self
            .overlay
            .and_then(|ov| ov.overlay.file_meta(active_file))
            .or_else(|| self.base.file_meta(active_file))
            .map(|f| f.repo_id);

        let imports = active_content
            .and_then(|text| parse_file_skeleton(active_file, text))
            .map(|s| FileImportMeta {
                package_ns: s.package_ns,
                imports: s.imports,
            })
            .or_else(|| self.lookup_file_imports(active_file));

        (repo_id, imports)
    }

    fn transitive_supertypes(&self, root_type: &str, max_depth: usize) -> Vec<String> {
        let mut visited: HashSet<String> = HashSet::from([root_type.to_string()]);
        let mut queue: VecDeque<(String, usize)> = VecDeque::from([(root_type.to_string(), 0)]);
        let mut result = Vec::new();

        while let Some((cur, depth)) = queue.pop_front() {
            if depth >= max_depth {
                continue;
            }
            let mut nexts = Vec::new();
            if let Some(ov) = self.overlay {
                nexts.extend(ov.overlay.direct_supertypes(&cur));
            }
            nexts.extend(self.base.direct_supertypes(&cur));
            for sup in nexts {
                if visited.insert(sup.clone()) {
                    result.push(sup.clone());
                    queue.push_back((sup, depth + 1));
                }
            }
        }
        result
    }

    fn transitive_subtypes(&self, root_type: &str, max_depth: usize) -> Vec<String> {
        let mut visited: HashSet<String> = HashSet::from([root_type.to_string()]);
        let mut queue: VecDeque<(String, usize)> = VecDeque::from([(root_type.to_string(), 0)]);
        let mut result = Vec::new();

        while let Some((cur, depth)) = queue.pop_front() {
            if depth >= max_depth {
                continue;
            }
            let mut nexts = Vec::new();
            if let Some(ov) = self.overlay {
                nexts.extend(ov.overlay.direct_subtypes(&cur));
            }
            nexts.extend(self.base.direct_subtypes(&cur));
            for sub in nexts {
                if visited.insert(sub.clone()) {
                    result.push(sub.clone());
                    queue.push_back((sub, depth + 1));
                }
            }
        }
        result
    }

    fn defs_with_rel_by_name(&self, name: &str) -> Vec<(SymbolDef, String)> {
        let mut out = Vec::new();
        let mut seen: HashSet<(PathBuf, u32, String)> = HashSet::new();
        if let Some(ov) = self.overlay {
            for (d, rel) in ov.overlay.find_defs_by_exact_name(name) {
                if seen.insert((d.file.clone(), d.line, d.name.clone())) {
                    out.push((d, rel));
                }
            }
        }
        for (d, rel) in self.base.find_defs_by_exact_name(name) {
            if let Some(ov) = self.overlay {
                if ov.is_shadowed(&d.file, &d.repo_id, &rel) {
                    continue;
                }
            }
            if seen.insert((d.file.clone(), d.line, d.name.clone())) {
                out.push((d, rel));
            }
        }
        out
    }

    fn defs_with_rel_by_parent_type(
        &self,
        type_name: &str,
        member_name: Option<&str>,
    ) -> Vec<(SymbolDef, String)> {
        let mut out = Vec::new();
        let mut seen: HashSet<(PathBuf, u32, String)> = HashSet::new();
        if let Some(ov) = self.overlay {
            for (d, rel) in ov.overlay.find_defs_by_parent_type(type_name, member_name) {
                if seen.insert((d.file.clone(), d.line, d.name.clone())) {
                    out.push((d, rel));
                }
            }
        }
        for (d, rel) in self.base.find_defs_by_parent_type(type_name, member_name) {
            if let Some(ov) = self.overlay {
                if ov.is_shadowed(&d.file, &d.repo_id, &rel) {
                    continue;
                }
            }
            if seen.insert((d.file.clone(), d.line, d.name.clone())) {
                out.push((d, rel));
            }
        }
        out
    }

    pub fn workspace_roots(&self) -> Vec<PathBuf> {
        let mut seen: HashSet<String> = HashSet::new();
        let mut roots = Vec::new();
        let mut scan_store = |store: &SymbolStore| {
            for entry in &store.files {
                let abs = store.pool.get(entry.abs_path);
                let rel = store.pool.get(entry.rel_path);
                if abs.is_empty() || rel.is_empty() {
                    continue;
                }
                let rel_slash = rel.replace('\\', "/");
                let abs_slash = abs.replace('\\', "/");
                if let Some(prefix) = abs_slash.strip_suffix(rel_slash.as_str()) {
                    let trimmed = prefix.trim_end_matches('/');
                    if !trimmed.is_empty() && seen.insert(trimmed.to_string()) {
                        roots.push(PathBuf::from(trimmed));
                    }
                }
            }
        };
        if let Some(ov) = self.overlay {
            scan_store(&ov.overlay);
        }
        scan_store(self.base);
        roots
    }

    pub fn resolve_definition_at(
        &self,
        active_file: &Path,
        active_content: Option<&str>,
        line_1: u32,
        col_1: u32,
        ctx: &NavContext,
        extra_roots: &[PathBuf],
    ) -> NavResolution {
        if crate::maven_pom::is_maven_pom(active_file)
            && let Some(content) = active_content
        {
            let mut roots = self.workspace_roots();
            for r in extra_roots {
                if !roots.contains(r) {
                    roots.push(r.clone());
                }
            }
            if let Some(res) = crate::maven_pom::resolve_maven_pom_definition(
                active_file,
                content,
                line_1,
                col_1,
                &roots,
            ) {
                return res;
            }
        }
        self.resolve_definition(active_file, active_content, ctx)
    }

    pub fn resolve_super_definitions_at(
        &self,
        active_file: &Path,
        active_content: Option<&str>,
        ctx: &NavContext,
        extra_roots: &[PathBuf],
    ) -> NavResolution {
        if crate::maven_pom::is_maven_pom(active_file)
            && let Some(content) = active_content
        {
            let mut roots = self.workspace_roots();
            for r in extra_roots {
                if !roots.contains(r) {
                    roots.push(r.clone());
                }
            }
            return crate::maven_pom::resolve_maven_pom_super(active_file, content, &roots);
        }
        self.resolve_super_definitions(active_file, ctx)
    }

    pub fn resolve_definition(
        &self,
        active_file: &Path,
        active_content: Option<&str>,
        ctx: &NavContext,
    ) -> NavResolution {
        if ctx.cursor_kind == NavCursorKind::NonNavigable || ctx.token.trim().is_empty() {
            return NavResolution::NotFound {
                reason: "当前位置为注释、字面量或关键字，无可跳转符号".to_string(),
            };
        }

        if let Some((line, col)) = ctx.local_def_pos {
            return NavResolution::Jump(NavCandidate {
                def: SymbolDef {
                    name: ctx.token.clone(),
                    qualified_name: ctx.token.clone(),
                    kind: SymbolKind::Constant,
                    file: active_file.to_path_buf(),
                    line,
                    col,
                    end_line: line,
                    parent_name: ctx.enclosing_callable.clone(),
                    package_ns: None,
                    signature: Some("同文件局部变量/参数".to_string()),
                    return_or_type: ctx.symbol_type_hint.clone(),
                    repo_id: String::new(),
                },
                confidence: MatchConfidence::Exact,
                score: 120,
                reason: "同文件局部变量/参数".to_string(),
            });
        }

        if let Some(decl_def) = &ctx.at_declaration_def {
            return NavResolution::TriggerUsages {
                symbol: decl_def.name.clone(),
                line: decl_def.line,
                col: decl_def.col,
            };
        }

        let (active_repo, file_imports) =
            self.active_file_repo_and_imports(active_file, active_content);
        let supers_of_recv = ctx
            .receiver_type_hint
            .as_deref()
            .map(|r| self.transitive_supertypes(r, 4))
            .unwrap_or_default();
        let subs_of_recv = ctx
            .receiver_type_hint
            .as_deref()
            .map(|r| self.transitive_subtypes(r, 3))
            .unwrap_or_default();

        // Also resolve aliased import original symbol name if `token` is an import alias
        let mut lookup_names = vec![ctx.token.clone()];
        if let Some(meta) = &file_imports {
            for imp in &meta.imports {
                if imp.alias.as_deref() == Some(ctx.token.as_str())
                    && !imp.imported_name.is_empty()
                    && imp.imported_name != "*"
                {
                    lookup_names.push(imp.imported_name.clone());
                }
            }
        }

        let mut raw_hits = Vec::new();
        for name in &lookup_names {
            raw_hits.extend(self.defs_with_rel_by_name(name));
        }
        if raw_hits.is_empty() {
            return NavResolution::NotFound {
                reason: format!(
                    "未找到 `{}` 的本地定义（可能是第三方依赖、标准库或未挂载子仓符号）",
                    ctx.token
                ),
            };
        }

        let mut candidates: Vec<NavCandidate> = Vec::with_capacity(raw_hits.len());
        for (def, rel_path) in raw_hits {
            let mut score = 0i32;
            let mut reasons: Vec<&'static str> = Vec::new();

            if active_repo.as_deref() == Some(def.repo_id.as_str()) {
                score += 15;
            }
            if def.file == active_file {
                score += 25;
                reasons.push("同文件定义");
            }

            if let Some(import_mod) = &ctx.resolved_import_module {
                if import_matches_def(import_mod, &def, &rel_path) {
                    score += 80;
                    reasons.push("import精确匹配");
                }
            } else if let Some(meta) = &file_imports {
                if meta.imports.iter().any(|imp| {
                    (imp.imported_name == def.name || imp.imported_name == "*")
                        && import_matches_def(&imp.module_path, &def, &rel_path)
                }) {
                    score += 65;
                    reasons.push("import包匹配");
                }
            }

            if let Some(recv_ty) = &ctx.receiver_type_hint {
                if def.parent_name.as_deref() == Some(recv_ty.as_str()) {
                    score += 95;
                    reasons.push("接收者类型精确匹配");
                } else if def
                    .parent_name
                    .as_deref()
                    .is_some_and(|p| supers_of_recv.iter().any(|s| s == p))
                {
                    score += 55;
                    reasons.push("父类/接口继承成员");
                } else if def
                    .parent_name
                    .as_deref()
                    .is_some_and(|p| subs_of_recv.iter().any(|s| s == p))
                {
                    score += 45;
                    reasons.push("接口实现成员");
                } else if def.parent_name.is_some() {
                    score -= 60;
                }
            } else if ctx.receiver_expr.is_none() {
                if let Some(enc_ty) = &ctx.enclosing_type {
                    if def.parent_name.as_deref() == Some(enc_ty.as_str()) {
                        score += 65;
                        reasons.push("当前类成员");
                    }
                }
            }

            match ctx.cursor_kind {
                NavCursorKind::TypeRef | NavCursorKind::SuperOrInterface => {
                    if def.kind.is_type_container() {
                        score += 30;
                    } else {
                        score -= 25;
                    }
                }
                NavCursorKind::MethodCall => {
                    if def.kind.is_callable() {
                        score += 25;
                    }
                    if let (Some(expected), Some(sig)) = (ctx.expected_arity, def.signature.as_deref()) {
                        if estimate_signature_arity(sig) == Some(expected) {
                            score += 15;
                            reasons.push("参数个数匹配");
                        }
                    }
                }
                _ => {}
            }

            let confidence = if score >= 75 {
                MatchConfidence::Exact
            } else if score >= 40 {
                MatchConfidence::High
            } else if score >= 10 {
                MatchConfidence::Medium
            } else {
                MatchConfidence::Low
            };

            let reason = if reasons.is_empty() {
                confidence.label().to_string()
            } else {
                reasons.join(" · ")
            };
            candidates.push(NavCandidate {
                def,
                confidence,
                score,
                reason,
            });
        }

        dedup_and_sort_candidates(&mut candidates);
        decide_resolution(candidates, "未命中匹配的符号定义")
    }

    pub fn resolve_implementations(&self, active_file: &Path, ctx: &NavContext) -> NavResolution {
        if ctx.cursor_kind == NavCursorKind::NonNavigable || ctx.token.trim().is_empty() {
            return NavResolution::NotFound {
                reason: "当前位置无可用的接口/方法符号".to_string(),
            };
        }

        let target_type = if ctx.receiver_type_hint.is_some() {
            ctx.receiver_type_hint.clone()
        } else {
            let defs = self.find_definitions(&ctx.token);
            let matching_type = defs.iter().find(|d| d.kind.is_type_container());
            if let Some(td) = matching_type {
                Some(td.name.clone())
            } else if let Some(enc) = &ctx.enclosing_type {
                Some(enc.clone())
            } else {
                defs.first().and_then(|d| d.parent_name.clone())
            }
        };

        let Some(base_type) = target_type else {
            return NavResolution::NotFound {
                reason: format!("未找到 `{}` 的实现类或子类", ctx.token),
            };
        };

        let is_type_cursor = self
            .find_definitions(&ctx.token)
            .iter()
            .any(|d| d.kind.is_type_container() && d.name == base_type)
            && ctx.cursor_kind != NavCursorKind::MethodCall;

        let subtypes = self.transitive_subtypes(&base_type, 5);
        if subtypes.is_empty() {
            return NavResolution::NotFound {
                reason: format!("未找到 `{}` 的实现类/子类", base_type),
            };
        }

        let mut candidates = Vec::new();
        for sub in &subtypes {
            if is_type_cursor {
                for (def, _) in self.defs_with_rel_by_name(sub) {
                    if def.kind.is_type_container() {
                        candidates.push(NavCandidate {
                            confidence: MatchConfidence::Exact,
                            score: if def.file == active_file { 80 } else { 90 },
                            reason: format!("实现/继承 {}", base_type),
                            def,
                        });
                    }
                }
            } else {
                let mut method_hits = self.defs_with_rel_by_parent_type(sub, Some(&ctx.token));
                if method_hits.is_empty() {
                    // Fall back to the subtype class itself so the user can jump there
                    method_hits = self
                        .defs_with_rel_by_name(sub)
                        .into_iter()
                        .filter(|(d, _)| d.kind.is_type_container())
                        .collect();
                    for (def, _) in method_hits {
                        candidates.push(NavCandidate {
                            confidence: MatchConfidence::Medium,
                            score: 35,
                            reason: format!("实现类 {}（未直接覆写）", sub),
                            def,
                        });
                    }
                } else {
                    for (def, _) in method_hits {
                        candidates.push(NavCandidate {
                            confidence: MatchConfidence::Exact,
                            score: 95,
                            reason: format!("{}.{} 实现", sub, ctx.token),
                            def,
                        });
                    }
                }
            }
        }

        dedup_and_sort_candidates(&mut candidates);
        decide_resolution(
            candidates,
            &format!("未找到 `{}` 的具体实现", ctx.token),
        )
    }

    pub fn resolve_super_definitions(&self, active_file: &Path, ctx: &NavContext) -> NavResolution {
        if ctx.cursor_kind == NavCursorKind::NonNavigable || ctx.token.trim().is_empty() {
            return NavResolution::NotFound {
                reason: "当前位置无可用的父类或接口符号".to_string(),
            };
        }

        let owner_type = ctx
            .receiver_type_hint
            .clone()
            .or_else(|| ctx.enclosing_type.clone())
            .or_else(|| {
                self.find_definitions(&ctx.token)
                    .into_iter()
                    .find(|d| d.kind.is_type_container())
                    .map(|d| d.name)
            });

        let Some(sub_type) = owner_type else {
            return NavResolution::NotFound {
                reason: format!("无法确定 `{}` 所属类型", ctx.token),
            };
        };

        let is_type_cursor = sub_type == ctx.token
            && ctx.cursor_kind != NavCursorKind::MethodCall;
        let supers = self.transitive_supertypes(&sub_type, 5);
        if supers.is_empty() {
            return NavResolution::NotFound {
                reason: format!("`{}` 没有可跳转的父类或接口定义", sub_type),
            };
        }

        let mut candidates = Vec::new();
        for sup in &supers {
            if is_type_cursor {
                for (def, _) in self.defs_with_rel_by_name(sup) {
                    if def.kind.is_type_container() {
                        candidates.push(NavCandidate {
                            confidence: MatchConfidence::Exact,
                            score: if def.file == active_file { 80 } else { 90 },
                            reason: format!("{} 的父类/接口", sub_type),
                            def,
                        });
                    }
                }
            } else {
                let mut method_hits = self.defs_with_rel_by_parent_type(sup, Some(&ctx.token));
                if method_hits.is_empty() {
                    method_hits = self
                        .defs_with_rel_by_name(sup)
                        .into_iter()
                        .filter(|(d, _)| d.kind.is_type_container())
                        .collect();
                    for (def, _) in method_hits {
                        candidates.push(NavCandidate {
                            confidence: MatchConfidence::Medium,
                            score: 35,
                            reason: format!("父类/接口 {}", sup),
                            def,
                        });
                    }
                } else {
                    for (def, _) in method_hits {
                        candidates.push(NavCandidate {
                            confidence: MatchConfidence::Exact,
                            score: 95,
                            reason: format!("父类/接口 {}.{}", sup, ctx.token),
                            def,
                        });
                    }
                }
            }
        }

        dedup_and_sort_candidates(&mut candidates);
        decide_resolution(
            candidates,
            &format!("未找到 `{}` 的父类或接口定义", ctx.token),
        )
    }

    pub fn resolve_type_definition(&self, active_file: &Path, ctx: &NavContext) -> NavResolution {
        if ctx.cursor_kind == NavCursorKind::NonNavigable || ctx.token.trim().is_empty() {
            return NavResolution::NotFound {
                reason: "当前位置无可用类型信息".to_string(),
            };
        }

        let mut target_type_names: Vec<String> = Vec::new();
        if let Some(ty) = &ctx.symbol_type_hint {
            target_type_names.push(ty.clone());
        } else {
            for (def, _) in self.defs_with_rel_by_name(&ctx.token) {
                if let Some(ret) = &def.return_or_type {
                    let clean = strip_type_arguments(ret);
                    if !clean.is_empty() {
                        target_type_names.push(clean);
                    }
                } else if def.kind.is_type_container() {
                    target_type_names.push(def.name.clone());
                }
            }
        }

        if target_type_names.is_empty() {
            return NavResolution::NotFound {
                reason: format!("未能推导 `{}` 的类型定义", ctx.token),
            };
        }

        let (_, imports) = self.active_file_repo_and_imports(active_file, None);
        let mut candidates = Vec::new();
        for ty in target_type_names {
            for (def, rel) in self.defs_with_rel_by_name(&ty) {
                if !def.kind.is_type_container() {
                    continue;
                }
                let mut score = 60;
                if let Some(meta) = &imports {
                    if meta
                        .imports
                        .iter()
                        .any(|i| import_matches_def(&i.module_path, &def, &rel))
                    {
                        score += 30;
                    }
                }
                candidates.push(NavCandidate {
                    confidence: if score >= 75 {
                        MatchConfidence::Exact
                    } else {
                        MatchConfidence::High
                    },
                    score,
                    reason: format!("类型定义 `{}`", def.name),
                    def,
                });
            }
        }

        dedup_and_sort_candidates(&mut candidates);
        decide_resolution(
            candidates,
            &format!("未找到 `{}` 对应类型的本地定义", ctx.token),
        )
    }

    pub fn compute_file_hierarchy_marks(
        &self,
        _file_path: &Path,
        file_defs: &[SymbolDef],
    ) -> Vec<HierarchyGutterMark> {
        let mut marks = Vec::new();
        let mut seen_lines = HashSet::new();

        for def in file_defs {
            if !seen_lines.insert(def.line) {
                continue;
            }
            if def.kind.is_type_container() {
                let subs = self.transitive_subtypes(&def.name, 2);
                if !subs.is_empty() {
                    let kind = if def.kind.is_abstract_contract() {
                        HierarchyMarkKind::HasImplementations
                    } else {
                        HierarchyMarkKind::HasSubclasses
                    };
                    marks.push(HierarchyGutterMark {
                        line: def.line,
                        kind,
                        symbol_name: def.name.clone(),
                        target_action: NavAction::Implementation,
                        related_names: subs.into_iter().take(6).collect(),
                    });
                    continue;
                }
                let supers = self.transitive_supertypes(&def.name, 2);
                if !supers.is_empty() {
                    marks.push(HierarchyGutterMark {
                        line: def.line,
                        kind: HierarchyMarkKind::ImplementsInterface,
                        symbol_name: def.name.clone(),
                        target_action: NavAction::Super,
                        related_names: supers.into_iter().take(6).collect(),
                    });
                }
            } else if def.kind == SymbolKind::Method {
                if let Some(owner) = &def.parent_name {
                    let supers = self.transitive_supertypes(owner, 3);
                    let mut super_hits = Vec::new();
                    for sup in &supers {
                        if !self
                            .defs_with_rel_by_parent_type(sup, Some(&def.name))
                            .is_empty()
                        {
                            super_hits.push(sup.clone());
                        }
                    }
                    if !super_hits.is_empty() {
                        marks.push(HierarchyGutterMark {
                            line: def.line,
                            kind: HierarchyMarkKind::OverridesSuper,
                            symbol_name: def.name.clone(),
                            target_action: NavAction::Super,
                            related_names: super_hits,
                        });
                        continue;
                    }
                    let subs = self.transitive_subtypes(owner, 3);
                    let mut sub_hits = Vec::new();
                    for sub in &subs {
                        if !self
                            .defs_with_rel_by_parent_type(sub, Some(&def.name))
                            .is_empty()
                        {
                            sub_hits.push(sub.clone());
                        }
                    }
                    if !sub_hits.is_empty() {
                        marks.push(HierarchyGutterMark {
                            line: def.line,
                            kind: HierarchyMarkKind::HasImplementations,
                            symbol_name: def.name.clone(),
                            target_action: NavAction::Implementation,
                            related_names: sub_hits,
                        });
                    }
                }
            }
        }
        marks.sort_by_key(|m| m.line);
        marks
    }

    pub fn find_references(&self, symbol: &str) -> ReferenceQueryResult {
        self.find_references_with_target(symbol, None, None)
    }

    pub fn find_references_with_target(
        &self,
        symbol: &str,
        target: Option<&SymbolDef>,
        active_override: Option<(&Path, &str)>,
    ) -> ReferenceQueryResult {
        let needle = symbol.trim();
        let mut definitions = self.find_definitions(needle);
        if needle.is_empty() {
            return ReferenceQueryResult {
                symbol: String::new(),
                target_qualified_name: target.map(|t| t.qualified_name.clone()),
                total_files_scanned: 0,
                scoped_definitions_count: 0,
                definitions,
                references: Vec::new(),
            };
        }

        let files = self.all_non_shadowed_files();
        let total_files = files.len();
        let target_owner = target.and_then(|t| {
            t.parent_name
                .as_deref()
                .or_else(|| t.kind.is_type_container().then_some(t.name.as_str()))
        });
        let target_is_type = target.is_some_and(|t| t.kind.is_type_container());
        let owner_family: HashSet<String> = target_owner
            .map(|o| {
                let mut set = HashSet::from([o.to_string()]);
                set.extend(self.transitive_subtypes(o, 4));
                set.extend(self.transitive_supertypes(o, 4));
                set
            })
            .unwrap_or_default();

        let scoped_definitions_count = if !owner_family.is_empty() {
            let (mut in_family, mut other_defs): (Vec<SymbolDef>, Vec<SymbolDef>) =
                definitions.into_iter().partition(|d| {
                    if target_is_type {
                        owner_family.contains(&d.name)
                    } else {
                        d.parent_name
                            .as_deref()
                            .is_some_and(|p| owner_family.contains(p))
                    }
                });
            let scoped_cnt = in_family.len();
            in_family.append(&mut other_defs);
            definitions = in_family;
            scoped_cnt
        } else {
            0
        };

        let worker_count = std::thread::available_parallelism()
            .map(|n| n.get().min(4))
            .unwrap_or(2)
            .max(1);
        let chunk_size = (files.len() / worker_count).max(1);

        let refs: Vec<SymbolRef> = if files.is_empty() {
            Vec::new()
        } else {
            let parts: Vec<Vec<SymbolRef>> = std::thread::scope(|s| {
                let mut handles = Vec::new();
                for chunk in files.chunks(chunk_size) {
                    let target_owner = target_owner;
                    let owner_family = &owner_family;
                    handles.push(s.spawn(move || {
                        let mut local_refs = Vec::new();
                        for file in chunk {
                            let content_owned: String;
                            let text: &str = if let Some((ov_path, ov_text)) = active_override {
                                if ov_path == file.abs_path {
                                    ov_text
                                } else {
                                    let Ok(read) = fs::read_to_string(&file.abs_path) else {
                                        continue;
                                    };
                                    content_owned = read;
                                    &content_owned
                                }
                            } else {
                                let Ok(read) = fs::read_to_string(&file.abs_path) else {
                                    continue;
                                };
                                content_owned = read;
                                &content_owned
                            };

                            // Phase 1 fast byte pre-filter
                            if !text.contains(needle) {
                                continue;
                            }

                            // Phase 2 tree-sitter scan (file string dropped when loop iteration ends)
                            let parsed = scan_file_refs(
                                Path::new(&file.rel_path),
                                text,
                                &[needle],
                            );
                            for pr in parsed {
                                let confidence = score_reference_confidence(
                                    &pr.ref_kind,
                                    pr.receiver_type.as_deref(),
                                    pr.enclosing_symbol.as_deref(),
                                    target_owner,
                                    target_is_type,
                                    &owner_family,
                                );
                                local_refs.push(SymbolRef {
                                    name: pr.name,
                                    ref_kind: pr.ref_kind,
                                    file: file.abs_path.clone(),
                                    line: pr.line,
                                    col: pr.col,
                                    enclosing_symbol: pr.enclosing_symbol,
                                    line_preview: pr.line_preview,
                                    repo_id: file.repo_id.clone(),
                                    confidence,
                                });
                            }
                        }
                        local_refs
                    }));
                }
                handles
                    .into_iter()
                    .map(|h| h.join().unwrap_or_default())
                    .collect()
            });
            parts.into_iter().flatten().collect()
        };

        let mut references = refs;
        references.sort_by(|a, b| {
            b.confidence
                .cmp(&a.confidence)
                .then_with(|| a.ref_kind.cmp(&b.ref_kind))
                .then_with(|| a.file.cmp(&b.file))
                .then_with(|| a.line.cmp(&b.line))
        });

        ReferenceQueryResult {
            symbol: needle.to_string(),
            target_qualified_name: target.map(|t| t.qualified_name.clone()),
            total_files_scanned: total_files,
            scoped_definitions_count,
            definitions,
            references,
        }
    }
}

fn score_reference_confidence(
    kind: &RefKind,
    receiver_type: Option<&str>,
    enclosing_symbol: Option<&str>,
    target_owner: Option<&str>,
    target_is_type: bool,
    owner_family: &HashSet<String>,
) -> MatchConfidence {
    match kind {
        RefKind::Definition => {
            if !owner_family.is_empty() {
                let enc_type = enclosing_symbol.map(|e| e.split('.').next().unwrap_or(e));
                if enc_type.is_some_and(|t| owner_family.contains(t)) {
                    return MatchConfidence::High;
                }
                return MatchConfidence::Low;
            }
            MatchConfidence::High
        }
        RefKind::Import => {
            if target_owner.is_some() && !target_is_type {
                MatchConfidence::Low
            } else {
                MatchConfidence::High
            }
        }
        _ => {
            if let (Some(_), Some(recv_ty)) = (target_owner, receiver_type) {
                if owner_family.contains(recv_ty) {
                    return MatchConfidence::Exact;
                }
                return MatchConfidence::Low;
            }
            MatchConfidence::Medium
        }
    }
}

fn import_matches_def(import_mod: &str, def: &SymbolDef, rel_path: &str) -> bool {
    let mod_clean = import_mod.trim();
    if mod_clean.is_empty() {
        return false;
    }
    if def.package_ns.as_deref() == Some(mod_clean) {
        return true;
    }
    let slash_mod = mod_clean
        .trim_start_matches("./")
        .trim_start_matches("../")
        .trim_start_matches("@/")
        .trim_start_matches("crate::")
        .replace("::", "/")
        .replace('.', "/");
    if slash_mod.is_empty() {
        return false;
    }
    let rel_no_ext = rel_path
        .rsplit_once('.')
        .map(|(p, _)| p)
        .unwrap_or(rel_path)
        .trim_end_matches("/index")
        .trim_end_matches("/mod");
    rel_no_ext.ends_with(&slash_mod) || rel_no_ext.ends_with(&format!("{slash_mod}/{}", def.name))
}

fn estimate_signature_arity(sig: &str) -> Option<usize> {
    let start = sig.find('(')?;
    let rest = &sig[start + 1..];
    let end = rest.find(')')?;
    let inside = rest[..end].trim();
    if inside.is_empty() {
        return Some(0);
    }
    let count = inside
        .split(',')
        .map(str::trim)
        .filter(|p| !p.is_empty() && !matches!(*p, "self" | "&self" | "&mut self" | "cls"))
        .count();
    Some(count)
}

fn dedup_and_sort_candidates(candidates: &mut Vec<NavCandidate>) {
    candidates.sort_by(|a, b| {
        b.confidence
            .cmp(&a.confidence)
            .then_with(|| b.score.cmp(&a.score))
            .then_with(|| a.def.file.cmp(&b.def.file))
            .then_with(|| a.def.line.cmp(&b.def.line))
    });
    let mut seen: HashSet<(PathBuf, u32, String)> = HashSet::new();
    candidates.retain(|c| seen.insert((c.def.file.clone(), c.def.line, c.def.name.clone())));
}

fn decide_resolution(mut candidates: Vec<NavCandidate>, empty_msg: &str) -> NavResolution {
    if candidates.is_empty() {
        return NavResolution::NotFound {
            reason: empty_msg.to_string(),
        };
    }
    if candidates.len() == 1 {
        let single = candidates.remove(0);
        if single.confidence >= MatchConfidence::High {
            return NavResolution::Jump(single);
        }
        return NavResolution::Choose(vec![single]);
    }
    if candidates[0].confidence == MatchConfidence::Exact
        && (candidates[0].score - candidates[1].score) >= 35
    {
        return NavResolution::Jump(candidates.remove(0));
    }
    candidates.truncate(30);
    NavResolution::Choose(candidates)
}

fn collect_repo_walk_paths(
    repo_id: &str,
    root: &Path,
    out: &mut Vec<(String, PathBuf, PathBuf)>,
) {
    let walker = WalkBuilder::new(root)
        .hidden(true)
        .git_ignore(true)
        .git_global(true)
        .filter_entry(|entry| {
            let name = entry.file_name().to_string_lossy();
            !matches!(
                name.as_ref(),
                ".git" | "target" | "node_modules" | "dist" | "build" | ".next" | ".arbiter"
            )
        })
        .build();

    for entry in walker.flatten() {
        let path = entry.path();
        if !path.is_file() {
            continue;
        }
        if SupportedLang::from_path(path).is_none() {
            continue;
        }
        let rel = path.strip_prefix(root).unwrap_or(path).to_path_buf();
        out.push((repo_id.to_string(), rel, path.to_path_buf()));
    }
}

fn git_rev_parse_head(repo: &Path) -> Option<String> {
    let out = Command::new("git")
        .arg("-C")
        .arg(repo)
        .args(["rev-parse", "--verify", "HEAD"])
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let s = String::from_utf8_lossy(&out.stdout).trim().to_string();
    if s.is_empty() { None } else { Some(s) }
}

fn collect_git_diff_names(
    wt_path: &Path,
    base_rev: &str,
    changed: &mut HashSet<String>,
    deleted: &mut HashSet<String>,
) {
    let Ok(out) = Command::new("git")
        .arg("-C")
        .arg(wt_path)
        .args(["diff", "--name-status", base_rev, "HEAD"])
        .output()
    else {
        return;
    };
    if !out.status.success() {
        return;
    }
    for line in String::from_utf8_lossy(&out.stdout).lines() {
        let mut cols = line.split('\t');
        let Some(status) = cols.next() else { continue };
        if status.starts_with('D') {
            if let Some(p) = cols.next() {
                deleted.insert(p.trim().to_string());
            }
        } else if status.starts_with('R') {
            if let Some(old_p) = cols.next() {
                deleted.insert(old_p.trim().to_string());
            }
            if let Some(new_p) = cols.next() {
                changed.insert(new_p.trim().to_string());
            }
        } else if let Some(p) = cols.next() {
            changed.insert(p.trim().to_string());
        }
    }
}

fn collect_git_status_names(
    repo_path: &Path,
    changed: &mut HashSet<String>,
    deleted: &mut HashSet<String>,
) {
    let Ok(out) = Command::new("git")
        .arg("-C")
        .arg(repo_path)
        .args(["status", "--porcelain", "-u"])
        .output()
    else {
        return;
    };
    if !out.status.success() {
        return;
    }
    for line in String::from_utf8_lossy(&out.stdout).lines() {
        if line.len() < 4 {
            continue;
        }
        let status = &line[..2];
        let raw_path = line[3..].trim();
        let path_part = raw_path
            .rsplit_once(" -> ")
            .map(|(_, new)| new)
            .unwrap_or(raw_path)
            .trim_matches('"');
        if status.contains('D') {
            deleted.insert(path_part.to_string());
        } else {
            changed.insert(path_part.to_string());
        }
    }
}

fn read_fast_git_head_stamp(repo: &Path) -> String {
    let git_dir = repo.join(".git");
    if git_dir.is_file() {
        if let Ok(content) = fs::read_to_string(&git_dir) {
            if let Some(rest) = content.trim().strip_prefix("gitdir:") {
                let target = PathBuf::from(rest.trim());
                if let Ok(head) = fs::read_to_string(target.join("HEAD")) {
                    return head.trim().to_string();
                }
            }
        }
    } else if let Ok(head) = fs::read_to_string(git_dir.join("HEAD")) {
        let h = head.trim();
        if let Some(ref_path) = h.strip_prefix("ref: ") {
            if let Ok(hash) = fs::read_to_string(git_dir.join(ref_path.trim())) {
                return format!("{}:{}", h, hash.trim());
            }
        }
        return h.to_string();
    }
    String::new()
}

pub fn compute_project_fingerprint(project: &RootProject) -> String {
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    INDEX_SCHEMA_VERSION.hash(&mut hasher);
    project.root_path.hash(&mut hasher);
    if project.discovered_repos.is_empty() {
        read_fast_git_head_stamp(&project.root_path).hash(&mut hasher);
    } else {
        let mut repos: Vec<_> = project
            .discovered_repos
            .iter()
            .map(|r| (r.name.as_str(), &r.abs_path))
            .collect();
        repos.sort_by(|a, b| a.0.cmp(b.0));
        for (name, abs) in repos {
            name.hash(&mut hasher);
            abs.hash(&mut hasher);
            read_fast_git_head_stamp(abs).hash(&mut hasher);
        }
    }
    format!("v{INDEX_SCHEMA_VERSION}-{:016x}", hasher.finish())
}

pub fn compute_overlay_fingerprint(ws: &Workspace) -> String {
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    INDEX_SCHEMA_VERSION.hash(&mut hasher);
    ws.id.hash(&mut hasher);
    if let WorkspaceKind::Physical {
        path,
        worktree_spec,
    } = &ws.kind
    {
        path.hash(&mut hasher);
        if let Some(spec) = worktree_spec {
            spec.branch_name.hash(&mut hasher);
            for mounted in &spec.mounted_repos {
                mounted.repo_name.hash(&mut hasher);
                mounted.worktree_path.hash(&mut hasher);
                read_fast_git_head_stamp(&mounted.worktree_path).hash(&mut hasher);
                if let Ok(meta) = fs::metadata(mounted.worktree_path.join(".git")) {
                    if let Ok(mt) = meta.modified() {
                        if let Ok(dur) = mt.duration_since(UNIX_EPOCH) {
                            dur.as_secs().hash(&mut hasher);
                        }
                    }
                }
            }
        }
    }
    format!("v{INDEX_SCHEMA_VERSION}-{:016x}", hasher.finish())
}

#[derive(Serialize, Deserialize)]
struct CachedBaseIndexFile {
    #[serde(default)]
    schema_version: u32,
    fingerprint: String,
    store: ProjectBaseIndex,
}

#[derive(Serialize, Deserialize)]
struct CachedOverlayIndexFile {
    #[serde(default)]
    schema_version: u32,
    fingerprint: String,
    index: WorktreeOverlayIndex,
}

pub fn load_cached_base_index(path: &Path) -> Option<(String, ProjectBaseIndex)> {
    let file = fs::File::open(path).ok()?;
    let reader = BufReader::new(file);
    let mut cached: CachedBaseIndexFile = serde_json::from_reader(reader).ok()?;
    if cached.schema_version != INDEX_SCHEMA_VERSION {
        return None;
    }
    cached.store.rebuild_runtime_maps();
    Some((cached.fingerprint, cached.store))
}

pub fn save_cached_base_index(path: &Path, fingerprint: &str, store: &ProjectBaseIndex) {
    if let Some(parent) = path.parent() {
        let _ = fs::create_dir_all(parent);
    }
    #[derive(Serialize)]
    struct WriteRef<'a> {
        schema_version: u32,
        fingerprint: &'a str,
        store: &'a ProjectBaseIndex,
    }
    let tmp = path.with_extension("json.tmp");
    let Ok(file) = fs::File::create(&tmp) else {
        return;
    };
    let mut writer = BufWriter::new(file);
    if serde_json::to_writer(
        &mut writer,
        &WriteRef {
            schema_version: INDEX_SCHEMA_VERSION,
            fingerprint,
            store,
        },
    )
    .is_ok()
        && writer.flush().is_ok()
    {
        let _ = fs::rename(&tmp, path);
    } else {
        let _ = fs::remove_file(&tmp);
    }
}

pub fn load_cached_overlay_index(path: &Path) -> Option<(String, WorktreeOverlayIndex)> {
    let file = fs::File::open(path).ok()?;
    let reader = BufReader::new(file);
    let mut cached: CachedOverlayIndexFile = serde_json::from_reader(reader).ok()?;
    if cached.schema_version != INDEX_SCHEMA_VERSION {
        return None;
    }
    cached.index.rebuild_runtime_maps();
    Some((cached.fingerprint, cached.index))
}

pub fn save_cached_overlay_index(path: &Path, fingerprint: &str, index: &WorktreeOverlayIndex) {
    if let Some(parent) = path.parent() {
        let _ = fs::create_dir_all(parent);
    }
    #[derive(Serialize)]
    struct WriteRef<'a> {
        schema_version: u32,
        fingerprint: &'a str,
        index: &'a WorktreeOverlayIndex,
    }
    let tmp = path.with_extension("json.tmp");
    let Ok(file) = fs::File::create(&tmp) else {
        return;
    };
    let mut writer = BufWriter::new(file);
    if serde_json::to_writer(
        &mut writer,
        &WriteRef {
            schema_version: INDEX_SCHEMA_VERSION,
            fingerprint,
            index,
        },
    )
    .is_ok()
        && writer.flush().is_ok()
    {
        let _ = fs::rename(&tmp, path);
    } else {
        let _ = fs::remove_file(&tmp);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::lsp_bridge::{
        char_col_1based_to_utf16_col, path_to_uri_string, uri_string_to_path,
        utf16_col_0based_to_char_col_1based,
    };
    use crate::parser::{analyze_cursor_context, extract_file_outline};
    use arbiter_workspace::{ProjectId, RepoMeta};

    fn temp_workspace_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "arbiter-idx-test-{}-{}",
            name,
            ProjectId::new_v4()
        ));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn make_project(root: &Path, name: &str) -> RootProject {
        RootProject {
            id: ProjectId::new_v4(),
            name: name.to_string(),
            root_path: root.to_path_buf(),
            discovered_repos: vec![RepoMeta {
                name: name.to_string(),
                rel_path: PathBuf::from("."),
                abs_path: root.to_path_buf(),
                default_branch: "main".to_string(),
            }],
            repo_base_branches: HashMap::new(),
            spec_hub: None,
            branch_naming: Default::default(),
            commit_template: None,
        }
    }

    #[test]
    fn java_receiver_hierarchy_and_ambiguous_chooser() {
        let root = temp_workspace_dir("java");
        let svc_iface = root.join("src/com/demo/UserService.java");
        let svc_impl = root.join("src/com/demo/UserServiceImpl.java");
        let order_svc = root.join("src/com/demo/OrderService.java");
        let caller = root.join("src/com/demo/Controller.java");
        fs::create_dir_all(svc_iface.parent().unwrap()).unwrap();

        fs::write(
            &svc_iface,
            "package com.demo;\npublic interface UserService {\n    User save(String name);\n}\n",
        )
        .unwrap();
        fs::write(
            &svc_impl,
            "package com.demo;\npublic class UserServiceImpl implements UserService {\n    @Override\n    public User save(String name) {\n        return null;\n    }\n}\n",
        )
        .unwrap();
        fs::write(
            &order_svc,
            "package com.demo;\npublic class OrderService {\n    public void save(String id) {}\n}\n",
        )
        .unwrap();
        let caller_code = "package com.demo;\n// save comment\npublic class Controller {\n    private final UserService userService;\n    public void run(String paramName) {\n        String localTmp = paramName;\n        userService.save(localTmp);\n    }\n}\n";
        fs::write(&caller, caller_code).unwrap();

        let project = make_project(&root, "demo");
        let store = WorkspaceIndexView::from_project(&project);
        let view = WorkspaceIndexView {
            base: &store,
            overlay: None,
        };

        // 1. Non-navigable comment should return NotFound
        let defs_caller = view.defs_in_file(&caller);
        let comment_ctx = analyze_cursor_context(&caller, caller_code, 2, 6, &defs_caller);
        assert_eq!(comment_ctx.cursor_kind, NavCursorKind::NonNavigable);

        // 2. Local variable `paramName` on line 6 should resolve locally
        let local_ctx = analyze_cursor_context(&caller, caller_code, 6, 28, &defs_caller);
        match view.resolve_definition(&caller, Some(caller_code), &local_ctx) {
            NavResolution::Jump(cand) => {
                assert_eq!(cand.def.file, caller);
                assert_eq!(cand.def.line, 5);
            }
            other => panic!("expected local Jump, got {other:?}"),
        }

        // 3. `userService.save(...)` must resolve to UserService.save, NOT OrderService.save
        let call_ctx = analyze_cursor_context(&caller, caller_code, 7, 22, &defs_caller);
        assert_eq!(call_ctx.receiver_type_hint.as_deref(), Some("UserService"));
        match view.resolve_definition(&caller, Some(caller_code), &call_ctx) {
            NavResolution::Jump(cand) => {
                assert_eq!(cand.def.parent_name.as_deref(), Some("UserService"));
                assert_eq!(cand.confidence, MatchConfidence::Exact);
            }
            other => panic!("expected Exact Jump to UserService.save, got {other:?}"),
        }

        // 4. Implementations on UserService.save -> UserServiceImpl.save
        match view.resolve_implementations(&caller, &call_ctx) {
            NavResolution::Jump(cand) => {
                assert_eq!(cand.def.parent_name.as_deref(), Some("UserServiceImpl"));
            }
            other => panic!("expected Jump to UserServiceImpl.save, got {other:?}"),
        }

        // 5. Super definition from UserServiceImpl.save -> UserService.save
        let impl_code = fs::read_to_string(&svc_impl).unwrap();
        let impl_defs = view.defs_in_file(&svc_impl);
        let impl_method_ctx = analyze_cursor_context(&svc_impl, &impl_code, 4, 18, &impl_defs);
        match view.resolve_super_definitions(&svc_impl, &impl_method_ctx) {
            NavResolution::Jump(cand) => {
                assert_eq!(cand.def.parent_name.as_deref(), Some("UserService"));
            }
            other => panic!("expected Jump to super UserService.save, got {other:?}"),
        }

        // 6. Outline & Hierarchy gutter marks
        let outline = extract_file_outline(&svc_impl, &impl_code);
        assert!(outline.iter().any(|i| i.name == "UserServiceImpl"));
        assert!(outline.iter().any(|i| i.name == "save" && i.parent_name.as_deref() == Some("UserServiceImpl")));
        let marks = view.compute_file_hierarchy_marks(&svc_impl, &impl_defs);
        assert!(!marks.is_empty());

        // 7. Two-phase lazy Find Usages with receiver disambiguation
        let user_save = defs_caller.into_iter().next();
        drop(user_save);
        let iface_defs = view.defs_in_file(&svc_iface);
        let target_save = iface_defs.iter().find(|d| d.name == "save");
        let usage_res = view.find_references_with_target("save", target_save, None);
        assert!(
            usage_res
                .references
                .iter()
                .any(|r| r.file == caller && r.confidence == MatchConfidence::Exact)
        );

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn vue_ts_rust_python_navigation_and_incremental_update() {
        let root = temp_workspace_dir("multi");
        let vue_file = root.join("web/UserCard.vue");
        let ts_api = root.join("web/api.ts");
        let rs_file = root.join("core/src/lib.rs");
        let py_file = root.join("scripts/worker.py");
        fs::create_dir_all(vue_file.parent().unwrap()).unwrap();
        fs::create_dir_all(rs_file.parent().unwrap()).unwrap();
        fs::create_dir_all(py_file.parent().unwrap()).unwrap();

        fs::write(
            &ts_api,
            "export interface AuthApi {\n  fetchUser(id: string): Promise<void>;\n}\nexport class RemoteAuthApi implements AuthApi {\n  fetchUser(id: string): Promise<void> {}\n}\nexport function createAuthApi(): RemoteAuthApi { return new RemoteAuthApi(); }\n",
        )
        .unwrap();
        let vue_code = "<template><div>{{ title }}</div></template>\n<script setup lang=\"ts\">\nimport { RemoteAuthApi, createAuthApi } from './api';\nconst client = new RemoteAuthApi();\nfunction loadNow() {\n  client.fetchUser('u1');\n}\n</script>\n";
        fs::write(&vue_file, vue_code).unwrap();
        let rs_code = "pub trait Store {\n    fn load(&self);\n}\npub struct MemStore;\nimpl Store for MemStore {\n    fn load(&self) {}\n}\n";
        fs::write(&rs_file, rs_code).unwrap();
        let py_code = "class BaseJob:\n    def run(self):\n        pass\nclass SyncJob(BaseJob):\n    def run(self):\n        pass\n";
        fs::write(&py_file, py_code).unwrap();

        let project = make_project(&root, "polyglot");
        let mut store = WorkspaceIndexView::from_project(&project);

        {
            let view = WorkspaceIndexView {
                base: &store,
                overlay: None,
            };
            // Vue line 6: `client.fetchUser('u1');` -> RemoteAuthApi.fetchUser
            let vue_defs = view.defs_in_file(&vue_file);
            let ctx = analyze_cursor_context(&vue_file, vue_code, 6, 12, &vue_defs);
            match view.resolve_definition(&vue_file, Some(vue_code), &ctx) {
                NavResolution::Jump(cand) => {
                    assert_eq!(cand.def.file, ts_api);
                    assert_eq!(cand.def.line, 5);
                }
                other => panic!("expected Vue->TS Jump, got {other:?}"),
            }

            // Type Definition on `client` (line 6 col 4) -> RemoteAuthApi
            let client_ctx = analyze_cursor_context(&vue_file, vue_code, 6, 4, &vue_defs);
            match view.resolve_type_definition(&vue_file, &client_ctx) {
                NavResolution::Jump(cand) => {
                    assert_eq!(cand.def.name, "RemoteAuthApi");
                }
                other => panic!("expected TypeDefinition RemoteAuthApi, got {other:?}"),
            }

            // Rust trait implementations
            let rs_defs = view.defs_in_file(&rs_file);
            let trait_ctx = analyze_cursor_context(&rs_file, rs_code, 1, 12, &rs_defs);
            assert!(
                view.compute_file_hierarchy_marks(&rs_file, &rs_defs)
                    .iter()
                    .any(|m| m.symbol_name == "Store" && m.related_names.contains(&"MemStore".to_string()))
            );
            match view.resolve_implementations(&rs_file, &trait_ctx) {
                NavResolution::Jump(cand) => assert_eq!(cand.def.name, "MemStore"),
                other => panic!("expected Rust MemStore impl, got {other:?}"),
            }

            // Python base class implementations
            let py_defs = view.defs_in_file(&py_file);
            let py_ctx = analyze_cursor_context(&py_file, py_code, 1, 7, &py_defs);
            match view.resolve_implementations(&py_file, &py_ctx) {
                NavResolution::Jump(cand) => assert_eq!(cand.def.name, "SyncJob"),
                other => panic!("expected Python SyncJob impl, got {other:?}"),
            }
        }

        // Incremental single-file update & StringPool cache roundtrip
        let updated_py = "class BaseJob:\n    def run(self):\n        pass\nclass SyncJob(BaseJob):\n    def run(self):\n        pass\n    def newly_added(self):\n        pass\n";
        store.update_file(&py_file, Path::new("scripts/worker.py"), "polyglot", updated_py);
        let cache_path = root.join(".arbiter-cache.json");
        save_cached_base_index(&cache_path, "fp-test", &store);
        let (fp, loaded) = load_cached_base_index(&cache_path).unwrap();
        assert_eq!(fp, "fp-test");
        let loaded_view = WorkspaceIndexView {
            base: &loaded,
            overlay: None,
        };
        assert!(!loaded_view.find_definitions("newly_added").is_empty());

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn lsp_uri_and_utf16_conversion() {
        let p = Path::new("/tmp/arbiter 路径/Demo.rs");
        let uri = path_to_uri_string(p);
        assert_eq!(uri_string_to_path(&uri).unwrap(), p);
        let line = "let 中文 = foo();";
        // UTF-16 offset of 'f' at 1-based char col 10 ("let "(4) + "中文"(2) + " = "(3) => 10th char, u16 offset 9)
        assert_eq!(char_col_1based_to_utf16_col(line, 10), 9);
        assert_eq!(utf16_col_0based_to_char_col_1based(line, 9), 10);
    }
}

