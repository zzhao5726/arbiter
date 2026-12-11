use std::{fs, io, path::Path};

use serde::{Serialize, de::DeserializeOwned};

pub(crate) const MAX_MARKDOWN: u64 = 1024 * 1024;

pub(crate) fn invalid(message: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}

pub(crate) fn read_markdown(path: &Path) -> io::Result<Option<String>> {
    use io::Read;
    match fs::symlink_metadata(path) {
        Ok(meta) if meta.is_file() => {}
        Ok(_) => return Err(invalid("expected a regular Markdown file")),
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(err) => return Err(err),
    }
    let mut text = String::new();
    fs::File::open(path)?.take(MAX_MARKDOWN + 1).read_to_string(&mut text)?;
    if text.len() as u64 > MAX_MARKDOWN {
        return Err(invalid("Markdown file exceeds size limit"));
    }
    Ok(Some(text))
}

pub(crate) fn decode<T: DeserializeOwned>(text: &str) -> io::Result<(T, &str)> {
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    let (first, rest) = text.split_once('\n').ok_or_else(|| invalid("missing frontmatter"))?;
    if first.trim_end_matches('\r') != "---" {
        return Err(invalid("missing frontmatter"));
    }
    let mut pos = 0;
    for line in rest.split_inclusive('\n') {
        if line.trim_end_matches(['\r', '\n']) == "---" {
            // 不在错误中回显可能属于其他工程/Agent 的 YAML。
            let metadata = serde_saphyr::from_str(&rest[..pos])
                .map_err(|_| invalid("invalid YAML frontmatter"))?;
            return Ok((metadata, &rest[pos + line.len()..]));
        }
        pos += line.len();
    }
    Err(invalid("unterminated frontmatter"))
}

pub(crate) fn write(path: &Path, metadata: &impl Serialize, body: &str) -> io::Result<()> {
    let yaml = serde_saphyr::to_string(metadata).map_err(io::Error::other)?;
    let text = format!("---\n{}\n---\n{body}", yaml.trim_end_matches('\n'));
    if text.len() as u64 > MAX_MARKDOWN {
        return Err(invalid("Markdown file exceeds size limit"));
    }
    arbiter_workspace::atomic_write_bytes(path, text.as_bytes(), true).map_err(io::Error::other)
}

pub(crate) fn directory(path: &Path, create: bool) -> io::Result<bool> {
    if create {
        let mut builder = fs::DirBuilder::new();
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt;
            builder.mode(0o700);
        }
        match builder.create(path) {
            Ok(()) => return Ok(true),
            Err(err) if err.kind() == io::ErrorKind::AlreadyExists => {}
            Err(err) => return Err(err),
        }
    }
    match fs::symlink_metadata(path) {
        Ok(meta) if meta.is_dir() => Ok(true),
        Ok(_) => Err(invalid("expected a directory, not a link or file")),
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(err) => Err(err),
    }
}

pub(crate) fn write_lock(dir: &Path, name: &str) -> io::Result<fs::File> {
    let path = dir.join(name);
    if fs::symlink_metadata(&path).is_ok_and(|meta| !meta.is_file()) {
        return Err(invalid("invalid persistent lock file"));
    }
    let mut options = fs::OpenOptions::new();
    options.read(true).write(true).create(true).truncate(false);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let lock = options.open(path)?;
    lock.lock()?;
    Ok(lock)
}
