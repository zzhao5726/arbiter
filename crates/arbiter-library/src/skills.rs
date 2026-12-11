//! `SKILL.md` 与附属文件经数据导入；不执行 npx、仓库脚本、Git checkout/过滤器或子模块。

use std::{collections::BTreeMap, fs, io::{self, Read}, path::{Component, Path, PathBuf}, process::{Command, Stdio}};

use serde::{Deserialize, Serialize};

use crate::{LibraryLayout, document};

const MAX_FILES: usize = 512;
const MAX_BYTES: usize = 16 * 1024 * 1024;
const SKILL: &str = "SKILL.md";

pub fn valid_name(name: &str) -> bool {
    !name.is_empty() && name.len() <= 64 && !name.starts_with('-') && !name.ends_with('-') && !name.contains("--")
        && name.bytes().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'-')
        && !matches!(name, "con" | "prn" | "aux" | "nul" | "com1" | "com2" | "com3" | "com4" | "com5" | "com6" | "com7" | "com8" | "com9" | "lpt1" | "lpt2" | "lpt3" | "lpt4" | "lpt5" | "lpt6" | "lpt7" | "lpt8" | "lpt9")
}

fn safe_path(path: &str) -> bool {
    !path.is_empty() && path.len() <= 512 && path.split('/').all(|part| {
        !part.is_empty() && !part.starts_with('.') && !part.ends_with(['.', ' '])
            && !part.chars().any(|c| c.is_control() || "\\:*?\"<>|".contains(c))
    }) && Path::new(path).components().all(|p| matches!(p, Component::Normal(_)))
}

#[derive(Clone, Serialize, Deserialize)]
pub struct SkillPackage {
    files: BTreeMap<String, Vec<u8>>,
}

impl SkillPackage {
    pub fn markdown(&self) -> &str {
        std::str::from_utf8(&self.files[SKILL]).expect("validated skill markdown")
    }

    pub fn fields(&self) -> io::Result<(serde_json::Map<String, serde_json::Value>, &str)> {
        document::decode(self.markdown())
    }

    fn validate(&self) -> io::Result<String> {
        let mut paths = std::collections::BTreeSet::new();
        if self.files.len() > MAX_FILES || self.files.values().map(Vec::len).sum::<usize>() > MAX_BYTES
            || self.files.keys().any(|p| !safe_path(p) || !paths.insert(p.to_lowercase()) || (p != SKILL && p.rsplit('/').next().is_some_and(|s| s.eq_ignore_ascii_case(SKILL))))
        {
            return Err(document::invalid("invalid or oversized skill package"));
        }
        let raw = self.files.get(SKILL).ok_or_else(|| document::invalid("missing SKILL.md"))?;
        if raw.len() as u64 > document::MAX_MARKDOWN { return Err(document::invalid("SKILL.md exceeds size limit")); }
        let text = std::str::from_utf8(raw).map_err(io::Error::other)?;
        let (meta, body) = document::decode::<serde_json::Map<String, serde_json::Value>>(text)?;
        let name = meta.get("name").and_then(serde_json::Value::as_str).filter(|name| valid_name(name)).ok_or_else(|| document::invalid("invalid skill name"))?;
        if meta.get("description").and_then(serde_json::Value::as_str).is_none_or(|s| s.trim().is_empty()) || body.trim().is_empty() {
            return Err(document::invalid("SKILL.md requires a description and body"));
        }
        if text.contains('\0') || meta.keys().any(|key| matches!(key.to_ascii_lowercase().as_str(), "hook" | "hooks" | "mcp" | "mcp_servers" | "mcpservers"))
            || body.contains("!`") || body.contains("```!")
        {
            return Err(document::invalid("automatic hooks, MCP registrations and shell interpolation are not supported in skills"));
        }
        Ok(name.to_owned())
    }

    pub(crate) fn encode(&self) -> io::Result<Vec<u8>> { serde_json::to_vec(self).map_err(io::Error::other) }

    pub(crate) fn decode(raw: &[u8]) -> io::Result<Self> {
        let package: Self = serde_json::from_slice(raw).map_err(io::Error::other)?;
        package.validate()?;
        Ok(package)
    }

    pub(crate) fn write(&self, dir: &Path) -> io::Result<()> {
        document::directory(dir, true)?;
        for (rel, bytes) in &self.files {
            arbiter_workspace::atomic_write_bytes(&dir.join(rel), bytes, true).map_err(io::Error::other)?;
        }
        Ok(())
    }
}

#[derive(Clone, Debug)]
pub struct SkillStore { layout: LibraryLayout }

impl SkillStore {
    pub fn new(layout: LibraryLayout) -> Self { Self { layout } }

    fn path(&self, name: &str) -> io::Result<PathBuf> {
        if !valid_name(name) { return Err(document::invalid("invalid skill directory name")); }
        let root = self.layout.skills_dir();
        document::directory(&root, false)?;
        Ok(root.join(name))
    }

    pub fn list(&self) -> io::Result<Vec<String>> {
        let root = self.layout.skills_dir();
        if !document::directory(&root, false)? { return Ok(vec![]); }
        let mut names = Vec::new();
        for entry in fs::read_dir(root)? {
            let entry = entry?;
            if let Ok(name) = entry.file_name().into_string() && valid_name(&name) && entry.file_type()?.is_dir() && fs::symlink_metadata(entry.path().join(SKILL)).is_ok_and(|m| m.is_file()) { names.push(name); }
        }
        names.sort();
        Ok(names)
    }

    pub fn get(&self, name: &str) -> io::Result<SkillPackage> {
        let package = collect_local(&self.path(name)?)?;
        if package.validate()? != name { return Err(document::invalid("skill name does not match its directory")); }
        Ok(package)
    }

    pub fn create(&self, markdown: &str) -> io::Result<String> {
        self.install(SkillPackage { files: BTreeMap::from([(SKILL.to_owned(), markdown.as_bytes().to_vec())]) })
    }

    pub fn edit(&self, name: &str, markdown: &str) -> io::Result<()> {
        let mut package = self.get(name)?;
        package.files.insert(SKILL.to_owned(), markdown.as_bytes().to_vec());
        if package.validate()? != name { return Err(document::invalid("editing cannot change a skill's name")); }
        arbiter_workspace::atomic_write_bytes(&self.path(name)?.join(SKILL), markdown.as_bytes(), true).map_err(io::Error::other)
    }

    pub fn save_fields(
        &self,
        existing: Option<&str>,
        name: &str,
        description: &str,
        trigger: &str,
        body: &str,
    ) -> io::Result<()> {
        let mut metadata = match existing {
            Some(name) => self.get(name)?.fields()?.0,
            None => serde_json::Map::new(),
        };
        metadata.insert("name".to_owned(), name.into());
        metadata.insert("description".to_owned(), description.into());
        if trigger.trim().is_empty() {
            metadata.remove("trigger");
        } else {
            metadata.insert("trigger".to_owned(), trigger.into());
        }
        let yaml = serde_saphyr::to_string(&metadata).map_err(io::Error::other)?;
        let markdown = format!("---\n{}\n---\n{body}", yaml.trim_end_matches('\n'));
        match existing {
            Some(name) => self.edit(name, &markdown),
            None => self.create(&markdown).map(|_| ()),
        }
    }

    pub fn remove(&self, name: &str) -> io::Result<()> {
        let path = self.path(name)?;
        document::directory(&path, false)?;
        fs::remove_dir_all(path)
    }

    pub fn import_local(&self, dir: &Path) -> io::Result<String> { self.install(collect_local(dir)?) }

    /// 仅接受 HTTPS Git，直接读取 Git blob；不检出工作树。不兼容需要凭据助手的仓库。
    pub fn import_git(&self, remote: &str, subdir: Option<&str>) -> io::Result<String> {
        self.install(collect_git(https_url(remote)?, subdir, None)?)
    }

    /// `https://skills.sh/<owner>/<repo>/<skill>` 转为相应 GitHub 仓库；不调用安装器。
    pub fn import_skills_sh(&self, source: &str) -> io::Result<String> {
        let url = https_url(source)?;
        let parts: Vec<_> = url.path().trim_end_matches('/').split('/').skip(1).collect();
        if url.host_str() != Some("skills.sh") || url.port().is_some() || parts.len() != 3
            || parts[..2].iter().any(|part| part.is_empty() || part.starts_with('.') || !part.bytes().all(|c| c.is_ascii_alphanumeric() || b"-_.".contains(&c))) || !valid_name(parts[2])
        {
            return Err(document::invalid("expected https://skills.sh/<owner>/<repo>/<skill>"));
        }
        let repo = https_url(&format!("https://github.com/{}/{}.git", parts[0], parts[1]))?;
        let package = collect_git(repo, None, Some(parts[2]))?;
        if package.validate()? != parts[2] { return Err(document::invalid("skills.sh skill name mismatch")); }
        self.install(package)
    }

    fn install(&self, package: SkillPackage) -> io::Result<String> {
        let name = package.validate()?;
        self.layout.ensure()?;
        let path = self.path(&name)?;
        let root = self.layout.skills_dir();
        let _lock = document::write_lock(&root, ".skills.lock")?;
        if fs::symlink_metadata(&path).is_ok() { return Err(io::Error::new(io::ErrorKind::AlreadyExists, "skill already exists")); }
        let temp = tempfile::Builder::new().prefix(".skill-import-").tempdir_in(root)?;
        let stage = temp.path().join("skill");
        package.write(&stage)?;
        fs::rename(stage, path)?;
        Ok(name)
    }
}

fn add_file(package: &mut SkillPackage, total: &mut usize, rel: &str, input: impl Read) -> io::Result<()> {
    if package.files.len() >= MAX_FILES || !safe_path(rel) { return Err(document::invalid("invalid or oversized skill package")); }
    let mut data = Vec::new();
    input.take((MAX_BYTES - *total) as u64 + 1).read_to_end(&mut data)?;
    *total += data.len();
    if *total > MAX_BYTES || package.files.insert(rel.to_owned(), data).is_some() { return Err(document::invalid("invalid or oversized skill package")); }
    Ok(())
}

fn collect_local(dir: &Path) -> io::Result<SkillPackage> {
    let mut package = SkillPackage { files: BTreeMap::new() };
    let mut total = 0;
    let mut pending = vec![dir.to_owned()];
    document::directory(dir, false)?;
    while let Some(current) = pending.pop() {
        for entry in fs::read_dir(current)? {
            let entry = entry?;
            let path = entry.path();
            let rel = path.strip_prefix(dir).unwrap().to_str().ok_or_else(|| document::invalid("non-UTF-8 skill path"))?.replace(std::path::MAIN_SEPARATOR, "/");
            if entry.file_name() == ".git" { continue; }
            if !safe_path(&rel) { return Err(document::invalid("unsafe skill path")); }
            let kind = entry.file_type()?;
            if kind.is_dir() { pending.push(path); }
            else if kind.is_file() { add_file(&mut package, &mut total, &rel, fs::File::open(path)?)?; }
            else { return Err(document::invalid("symlinks and special files are not allowed in skill packages")); }
        }
    }
    Ok(package)
}

fn https_url(input: &str) -> io::Result<url::Url> {
    let url = url::Url::parse(input).map_err(io::Error::other)?;
    if url.scheme() != "https" || url.host_str().is_none() || !url.username().is_empty() || url.password().is_some() || url.query().is_some() || url.fragment().is_some() {
        return Err(document::invalid("expected an HTTPS repository URL without credentials"));
    }
    Ok(url)
}

fn git(cwd: &Path) -> Command {
    // 使用系统 Git，防止项目目录中的同名程序、用户 Git 配置与 PATH 注入。
    #[cfg(windows)]
    let executable = std::env::var_os("ProgramFiles").map(PathBuf::from).unwrap_or_else(|| PathBuf::from(r"C:\Program Files")).join("Git/cmd/git.exe");
    #[cfg(not(windows))]
    let executable = "/usr/bin/git";
    let mut cmd = Command::new(executable);
    cmd.env_clear().current_dir(cwd).env("GIT_CONFIG_NOSYSTEM", "1").env("GIT_CONFIG_GLOBAL", if cfg!(windows) { "NUL" } else { "/dev/null" })
        .env("GIT_CEILING_DIRECTORIES", cwd.parent().unwrap_or(cwd)).env("GIT_TERMINAL_PROMPT", "0").env("GIT_ALLOW_PROTOCOL", "https")
        .args(["-c", "credential.helper=", "-c", "http.followRedirects=false", "-c", "http.lowSpeedLimit=1024", "-c", "http.lowSpeedTime=30"])
        .stdin(Stdio::null()).stderr(Stdio::null());
    cmd
}

fn git_output(cmd: &mut Command, max: usize) -> io::Result<Vec<u8>> {
    let mut child = cmd.stdout(Stdio::piped()).spawn()?;
    let mut bytes = Vec::new();
    let read = child.stdout.take().unwrap().take(max as u64 + 1).read_to_end(&mut bytes);
    if read.is_err() || bytes.len() > max { let _ = child.kill(); }
    let status = child.wait()?;
    read?;
    if bytes.len() > max { return Err(document::invalid("Git skill data exceeds size limit")); }
    if !status.success() { return Err(io::Error::other(format!("Git skill import failed: {status}"))); }
    Ok(bytes)
}

fn collect_git(remote: url::Url, subdir: Option<&str>, skill: Option<&str>) -> io::Result<SkillPackage> {
    if subdir.is_some_and(|s| !safe_path(s)) { return Err(document::invalid("unsafe Git skill path")); }
    let temp = tempfile::tempdir()?;
    git_output(git(temp.path()).args(["clone", "--quiet", "--no-checkout", "--depth", "1", "--no-tags", "--no-recurse-submodules", "--template=", "--", remote.as_str(), "repo"]), 64 * 1024)?;
    let repo = temp.path().join("repo");
    let tree = git_output(git(&repo).args(["ls-tree", "-rz", "HEAD"]), 4 * 1024 * 1024)?;
    let tree = std::str::from_utf8(&tree).map_err(io::Error::other)?;
    let mut entries = Vec::new();
    for entry in tree.split_terminator('\0') {
        let (head, path) = entry.split_once('\t').ok_or_else(|| document::invalid("invalid Git tree record"))?;
        let (mode, rest) = head.split_once(' ').ok_or_else(|| document::invalid("invalid Git tree mode"))?;
        let (_, id) = rest.split_once(' ').ok_or_else(|| document::invalid("invalid Git object ID"))?;
        entries.push((path, mode, id));
    }
    let chosen = if let Some(name) = skill {
        let suffix = format!("/{name}/{SKILL}");
        let relative = format!("{name}/{SKILL}");
        let mut hits = entries.iter().filter_map(|(path, _, _)| {
            if *path == relative || path.ends_with(&suffix) { path.strip_suffix(SKILL) }
            else if *path == SKILL && remote.path().rsplit('/').next().and_then(|p| p.strip_suffix(".git")) == Some(name) { Some("") }
            else { None }
        });
        let first = hits.next().ok_or_else(|| document::invalid("skills.sh skill not found in Git repo"))?;
        if hits.next().is_some() { return Err(document::invalid("ambiguous skills.sh skill path")); }
        first.to_owned()
    } else { subdir.map_or_else(String::new, |s| format!("{s}/")) };
    let mut package = SkillPackage { files: BTreeMap::new() };
    let mut total = 0;
    for (path, mode, id) in entries {
        let Some(rel) = path.strip_prefix(&chosen) else { continue; };
        if !matches!(mode, "100644" | "100755") || !id.bytes().all(|c| c.is_ascii_hexdigit()) || !matches!(id.len(), 40 | 64) || !safe_path(rel) {
            return Err(document::invalid("invalid Git skill entry (links and submodules are not supported)"));
        }
        if package.files.len() >= MAX_FILES { return Err(document::invalid("too many files in Git skill")); }
        let bytes = git_output(git(&repo).args(["cat-file", "blob", id]), MAX_BYTES - total)?;
        add_file(&mut package, &mut total, rel, bytes.as_slice())?;
    }
    Ok(package)
}
