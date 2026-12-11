use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    io::{self, Read},
    path::{Path, PathBuf},
};

use sha2::{Digest, Sha256};

use crate::{
    AppliedEntry, Placement, PreparedPatch, TargetState, physical_path,
    skills::{SkillPackage, valid_name},
};

use super::{NativePatch, invalid};

pub struct SkillPatch {
    before: TargetState,
    changes: BTreeMap<String, Option<SkillPackage>>,
    remove_root: bool,
}

impl SkillPatch {
    pub(super) fn backup_paths(&self, path: &Path) -> Vec<PathBuf> {
        self.changes
            .keys()
            .filter(|name| self.before.names.contains(*name))
            .map(|name| path.join(name))
            .collect()
    }
}

fn append_hash(hash: &mut Sha256, name: &[u8], content: &[u8]) {
    hash.update((name.len() as u64).to_le_bytes());
    hash.update(name);
    hash.update(content);
}

fn digest_entry(path: &Path) -> io::Result<[u8; 32]> {
    let mut hash = Sha256::new();
    let kind = fs::symlink_metadata(path)?.file_type();
    if kind.is_symlink() {
        hash.update(b"link");
        hash.update(fs::read_link(path)?.as_os_str().as_encoded_bytes());
    } else if kind.is_file() {
        hash.update(b"file");
        let mut file = fs::File::open(path)?;
        let mut buffer = [0; 8192];
        loop {
            let read = file.read(&mut buffer)?;
            if read == 0 {
                break;
            }
            hash.update(&buffer[..read]);
        }
    } else if kind.is_dir() {
        hash.update(b"tree");
        for (name, digest) in digest_directory(path)?.unwrap() {
            append_hash(&mut hash, name.as_encoded_bytes(), &digest);
        }
    } else {
        return Err(invalid(format!(
            "special file in skill target: {}",
            path.display()
        )));
    }
    Ok(hash.finalize().into())
}

fn digest_directory(path: &Path) -> io::Result<Option<BTreeMap<std::ffi::OsString, [u8; 32]>>> {
    let entries = match fs::symlink_metadata(path) {
        Ok(meta) if meta.is_dir() => fs::read_dir(path)?,
        Ok(_) => {
            return Err(invalid(format!(
                "not a skill directory: {}",
                path.display()
            )));
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error),
    };
    entries
        .map(|entry| {
            let entry = entry?;
            Ok((entry.file_name(), digest_entry(&entry.path())?))
        })
        .collect::<io::Result<_>>()
        .map(Some)
}

fn digest_root(entries: &BTreeMap<std::ffi::OsString, [u8; 32]>) -> String {
    let mut hash = Sha256::new();
    for (name, digest) in entries {
        append_hash(&mut hash, name.as_encoded_bytes(), digest);
    }
    format!("{:x}", hash.finalize())
}

pub(super) fn inspect(path: &Path) -> io::Result<TargetState> {
    let entries = digest_directory(path)?;
    Ok(TargetState {
        hash: entries.as_ref().map(digest_root),
        names: entries
            .into_iter()
            .flat_map(|entries| entries.into_keys())
            .filter_map(|name| name.into_string().ok())
            .collect(),
        has_fence: false,
    })
}

pub(super) fn prepare(
    path: &Path,
    before: &TargetState,
    previous: Option<&AppliedEntry>,
    placements: &[Placement<'_>],
) -> io::Result<PreparedPatch<NativePatch>> {
    let old = digest_directory(path)?;
    if old.as_ref().map(digest_root) != before.hash {
        return Err(invalid("skill target changed since inspection"));
    }
    let original = old.unwrap_or_default();
    let mut entries = original.clone();
    let mut changes = BTreeMap::new();
    for entry in previous.into_iter().flat_map(|entry| entry.items.values()) {
        if !valid_name(&entry.name) {
            return Err(invalid("invalid managed skill name"));
        }
        if entries.remove(std::ffi::OsStr::new(&entry.name)).is_some() {
            changes.insert(entry.name.clone(), None);
        }
    }

    let stage = tempfile::tempdir()?;
    for placement in placements {
        if !valid_name(&placement.name) {
            return Err(invalid("invalid target skill name"));
        }
        if entries.contains_key(std::ffi::OsStr::new(&placement.name)) && !placement.takeover {
            return Err(invalid("unmanaged skill target"));
        }
        let package = SkillPackage::decode(placement.content)?;
        let staged = stage.path().join(&placement.name);
        package.write(&staged)?;
        let digest = digest_entry(&staged)?;
        let name = std::ffi::OsStr::new(&placement.name);
        if original.get(name) == Some(&digest) {
            changes.remove(&placement.name);
        } else {
            changes.insert(placement.name.clone(), Some(package));
        }
        entries.insert(name.to_owned(), digest);
    }
    let remove_root = entries.is_empty() && previous.is_some_and(|entry| entry.created_by_sync);
    let after_hash = if (before.hash.is_none() && entries.is_empty()) || remove_root {
        None
    } else {
        Some(digest_root(&entries))
    };
    Ok(PreparedPatch {
        after_hash,
        adapter_state: BTreeSet::new(),
        patch: NativePatch::Skills(SkillPatch {
            before: before.clone(),
            changes,
            remove_root,
        }),
    })
}

pub(super) fn commit(path: &Path, patch: SkillPatch) -> io::Result<()> {
    if physical_path(path)? != path || inspect(path)? != patch.before {
        return Err(invalid("skill target changed before commit"));
    }
    let parent = path
        .parent()
        .ok_or_else(|| invalid("skill target has no parent"))?;
    fs::create_dir_all(parent)?;
    let stage = tempfile::Builder::new()
        .prefix(".arbiter-skill-")
        .tempdir_in(parent)?;
    let incoming = stage.path().join("incoming");
    let backup = stage.path().join("backup");
    fs::create_dir(&incoming)?;
    fs::create_dir(&backup)?;
    for (name, package) in &patch.changes {
        if let Some(package) = package {
            package.write(&incoming.join(name))?;
        }
    }
    if patch.before.hash.is_none() {
        return fs::rename(incoming, path);
    }
    if patch.remove_root {
        return fs::rename(path, stage.path().join("retired"));
    }

    let mut retired = Vec::new();
    let mut installed = Vec::new();
    let result = (|| {
        for (name, package) in &patch.changes {
            let target = path.join(name);
            if patch.before.names.contains(name) {
                fs::rename(&target, backup.join(name))?;
                retired.push(name);
            }
            if package.is_some() {
                fs::rename(incoming.join(name), &target)?;
                installed.push(name);
            }
        }
        Ok(())
    })();
    if let Err(error) = result {
        let restored: io::Result<()> = (|| {
            for name in installed.into_iter().rev() {
                fs::rename(path.join(name), incoming.join(name))?;
            }
            for name in retired.into_iter().rev() {
                fs::rename(backup.join(name), path.join(name))?;
            }
            Ok(())
        })();
        if let Err(restore_error) = restored {
            let stage_path = stage.keep();
            return Err(io::Error::other(format!(
                "skill commit failed: {error}; skill restore failed: {restore_error}; backup: {}",
                stage_path.display()
            )));
        }
        return Err(error);
    }
    Ok(())
}
