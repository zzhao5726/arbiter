use std::io::Write;
use std::process::{Command, Output, Stdio};

use super::{
    BlobWrites, MANIFEST, RemoteManifest, Result, Revision, SyncBackend, SyncError, blob_path,
};
use crate::manifest::Sha256Hex;

/// 专用同步分支；工作区从不被 checkout。远端分支应禁止强推及删除。
pub struct GitRepoBackend {
    repo: tempfile::TempDir,
    remote: String,
    branch_ref: String,
    snapshot: Option<Revision>,
}

impl GitRepoBackend {
    pub fn new(remote: impl Into<String>, branch: &str) -> Result<Self> {
        let remote = remote.into();
        if remote.trim().is_empty() || remote.starts_with('-') {
            return Err(SyncError::Invalid("Git 远端无效"));
        }
        if let Ok(url) = reqwest::Url::parse(&remote)
            && matches!(url.scheme(), "http" | "https")
            && (!url.username().is_empty() || url.password().is_some() || url.query().is_some())
        {
            return Err(SyncError::Invalid(
                "Git HTTP 远端请使用凭据管理器，勿在 URL 中放置凭据",
            ));
        }
        let this = Self {
            repo: tempfile::tempdir()?,
            remote,
            branch_ref: format!("refs/heads/{branch}"),
            snapshot: None,
        };
        this.run(
            "check-ref-format",
            &["check-ref-format", &this.branch_ref],
            None,
        )?;
        this.run("init", &["init", "--bare", "--template="], None)?;
        Ok(this)
    }

    fn command(&self) -> Command {
        let mut git = Command::new("git");
        git.current_dir(self.repo.path()).args([
            "-c",
            "protocol.ext.allow=never",
            "-c",
            "user.name=Arbiter Sync",
            "-c",
            "user.email=sync@arbiter.invalid",
            "-c",
            "commit.gpgSign=false",
            "-c",
            "push.gpgSign=false",
        ]);
        for variable in [
            "GIT_DIR",
            "GIT_COMMON_DIR",
            "GIT_WORK_TREE",
            "GIT_INDEX_FILE",
            "GIT_OBJECT_DIRECTORY",
            "GIT_ALTERNATE_OBJECT_DIRECTORIES",
            "GIT_NAMESPACE",
        ] {
            git.env_remove(variable);
        }
        git.env("GIT_TERMINAL_PROMPT", "0");
        git
    }

    fn run(&self, op: &'static str, args: &[&str], input: Option<&[u8]>) -> Result<Vec<u8>> {
        let mut git = self.command();
        git.args(args);
        let output = if let Some(input) = input {
            let mut child = git
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .spawn()?;
            let write = child.stdin.take().expect("Git stdin").write_all(input);
            let output = child.wait_with_output()?;
            if output.status.success() {
                write?;
            }
            output
        } else {
            git.stdin(Stdio::null()).output()?
        };
        if output.status.success() {
            Ok(output.stdout)
        } else {
            Err(git_error(op, output))
        }
    }

    fn remote_tip(&self) -> Result<Option<Revision>> {
        let output = self
            .command()
            .args([
                "ls-remote",
                "--exit-code",
                "--refs",
                "--",
                &self.remote,
                &self.branch_ref,
            ])
            .output()?;
        if output.status.code() == Some(2) {
            return Ok(None);
        }
        if !output.status.success() {
            return Err(git_error("ls-remote", output));
        }
        let (oid, name) = std::str::from_utf8(&output.stdout)
            .ok()
            .and_then(|s| s.trim_end().split_once('\t'))
            .ok_or(SyncError::Invalid("无效 Git 远端引用"))?;
        if name != self.branch_ref {
            return Err(SyncError::Invalid("Git 远端引用不匹配"));
        }
        Ok(Some(Revision(parse_oid(oid.as_bytes())?)))
    }

    fn fetch(&mut self) -> Result<Option<Revision>> {
        self.snapshot = None;
        if self.remote_tip()?.is_none() {
            return Ok(None);
        }
        self.run(
            "fetch",
            &[
                "fetch",
                "--no-tags",
                "--no-recurse-submodules",
                "--",
                &self.remote,
                &self.branch_ref,
            ],
            None,
        )?;
        let head = self.run(
            "rev-parse",
            &["rev-parse", "--verify", "FETCH_HEAD^{commit}"],
            None,
        )?;
        let revision = Revision(parse_oid(&head)?);
        self.snapshot = Some(revision.clone());
        Ok(Some(revision))
    }

    fn read_at(&self, revision: &Revision, path: &str) -> Result<Option<Vec<u8>>> {
        let entry = self.run("ls-tree", &["ls-tree", &revision.0, "--", path], None)?;
        if entry.is_empty() {
            return Ok(None);
        }
        // 拒绝符号链接、目录及 submodule；只读取精确路径的普通文件。
        let (metadata, filename) = std::str::from_utf8(&entry)
            .ok()
            .and_then(|s| s.trim_end().split_once('\t'))
            .ok_or(SyncError::Invalid("无效 Git 树条目"))?;
        let oid = metadata
            .strip_prefix("100644 blob ")
            .filter(|_| filename == path)
            .ok_or(SyncError::Invalid("Git 同步对象不是普通文件"))?;
        let oid = parse_oid(oid.as_bytes())?;
        Ok(Some(self.run(
            "cat-file",
            &["cat-file", "blob", &oid],
            None,
        )?))
    }

    fn index_file(&self, path: &str, bytes: &[u8]) -> Result<()> {
        let oid = self.run(
            "hash-object",
            &["hash-object", "-w", "--stdin"],
            Some(bytes),
        )?;
        self.run(
            "update-index",
            &[
                "update-index",
                "--add",
                "--cacheinfo",
                &format!("100644,{},{}", parse_oid(&oid)?, path),
            ],
            None,
        )?;
        Ok(())
    }
}

impl SyncBackend for GitRepoBackend {
    fn read_blob(&mut self, id: &Sha256Hex) -> Result<Option<Vec<u8>>> {
        let revision = match self.snapshot.clone() {
            Some(revision) => Some(revision),
            None => self.fetch()?,
        };
        revision
            .as_ref()
            .map(|rev| self.read_at(rev, &blob_path(id)))
            .transpose()
            .map(Option::flatten)
    }

    fn read_manifest(&mut self) -> Result<Option<RemoteManifest>> {
        let Some(revision) = self.fetch()? else {
            return Ok(None);
        };
        Ok(self
            .read_at(&revision, MANIFEST)?
            .map(|encrypted| RemoteManifest {
                revision,
                encrypted,
            }))
    }

    fn commit_manifest(
        &mut self,
        expected: Option<&Revision>,
        encrypted: &[u8],
        blobs: BlobWrites<'_>,
    ) -> Result<Revision> {
        // 复核调用方用来合并的快照；push 自身继续以 fast-forward 约束竞态。
        let head = self.fetch()?;
        let has_manifest = match &head {
            Some(rev) => self.read_at(rev, MANIFEST)?.is_some(),
            None => false,
        };
        if head.as_ref().filter(|_| has_manifest) != expected {
            return Err(SyncError::PreconditionFailed);
        }
        self.run(
            "read-tree",
            &[
                "read-tree",
                head.as_ref().map(|rev| rev.0.as_str()).unwrap_or("--empty"),
            ],
            None,
        )?;
        for id in blobs.referenced {
            let path = blob_path(id);
            if let Some(head) = &head
                && let Some(old) = self.read_at(head, &path)?
            {
                id.verify(&old)?;
                continue;
            }
            let bytes = blobs
                .staged
                .get(id)
                .ok_or_else(|| SyncError::MissingBlob(id.clone()))?;
            id.verify(bytes)?;
            self.index_file(&path, bytes)?;
        }
        self.index_file(MANIFEST, encrypted)?;
        let tree = parse_oid(&self.run("write-tree", &["write-tree"], None)?)?;
        let mut args = vec!["commit-tree", &tree, "-m", "Arbiter encrypted sync"];
        if let Some(parent) = &head {
            args.extend(["-p", parent.0.as_str()]);
        }
        let commit = Revision(parse_oid(&self.run("commit-tree", &args, None)?)?);
        let refspec = format!("{}:{}", commit.0, self.branch_ref);
        let output = self
            .command()
            .args([
                "push",
                "--porcelain",
                "--no-follow-tags",
                "--",
                &self.remote,
                &refspec,
            ])
            .output()?;
        if !output.status.success() {
            let rejected = String::from_utf8_lossy(&output.stdout).lines().any(|line| {
                line.starts_with("!\t")
                    && ["(non-fast-forward)", "(fetch first)", "(stale info)"]
                        .iter()
                        .any(|reason| line.ends_with(reason))
            });
            if rejected || matches!(self.remote_tip(), Ok(ref current) if *current != head) {
                return Err(SyncError::PreconditionFailed);
            }
            return Err(git_error("push", output));
        }
        self.snapshot = Some(commit.clone());
        Ok(commit)
    }
}

fn parse_oid(bytes: &[u8]) -> Result<String> {
    let value = std::str::from_utf8(bytes).unwrap_or_default().trim_end();
    if matches!(value.len(), 40 | 64)
        && value
            .bytes()
            .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
    {
        Ok(value.to_owned())
    } else {
        Err(SyncError::Invalid("无效 Git object ID"))
    }
}

fn git_error(operation: &'static str, output: Output) -> SyncError {
    SyncError::Git {
        operation,
        status: output.status,
        stderr: String::from_utf8_lossy(&output.stderr).into_owned(),
    }
}
