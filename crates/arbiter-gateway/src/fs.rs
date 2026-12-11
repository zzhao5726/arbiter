use std::fs::{self, File, OpenOptions};
use std::io::{self, Read};
use std::path::Path;

use anyhow::{Context, Result, bail, ensure};

/// `arbiter_home` 是本机宿主选定的目录。网关自己的子目录不得是符号链接。
/// 兼容已由 PTY 等组件创建的 run 目录，但不接受其他用户可写的目录。
#[cfg(feature = "server")]
pub(crate) fn ensure_dir(path: &Path, private: bool) -> Result<()> {
    if let Err(err) = check_dir(path, private) {
        if !is_not_found(&err) {
            return Err(err);
        }
        let mut builder = fs::DirBuilder::new();
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt;
            builder.mode(0o700);
        }
        builder.recursive(true).create(path)?;
        check_dir(path, private)?;
    }
    Ok(())
}

pub(crate) fn check_dir(path: &Path, private: bool) -> Result<()> {
    let meta =
        fs::symlink_metadata(path).with_context(|| format!("读取目录 {}", path.display()))?;
    ensure!(meta.is_dir(), "不是普通目录：{}", path.display());
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let forbidden = if private { 0o077 } else { 0o022 };
        ensure!(
            meta.uid() == effective_uid() && meta.mode() & forbidden == 0,
            "网关目录属主或权限不安全：{}",
            path.display()
        );
    }
    #[cfg(not(unix))]
    let _ = private;
    Ok(())
}

#[cfg(unix)]
fn effective_uid() -> u32 {
    // SAFETY: geteuid 无参数，不读写 Rust 内存。
    unsafe { libc::geteuid() }
}

pub(crate) fn open_private(path: &Path, options: &mut OpenOptions) -> Result<File> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options
            .mode(0o600)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    #[cfg(not(unix))]
    if fs::symlink_metadata(path).is_ok_and(|meta| meta.file_type().is_symlink()) {
        bail!("拒绝打开符号链接：{}", path.display());
    }
    let file = options
        .open(path)
        .with_context(|| format!("打开 {}", path.display()))?;
    let meta = file.metadata()?;
    ensure!(meta.is_file(), "不是普通文件：{}", path.display());
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        ensure!(
            meta.uid() == effective_uid() && meta.mode() & 0o077 == 0,
            "网关文件属主或权限不安全：{}",
            path.display()
        );
    }
    Ok(file)
}

pub(crate) fn read_private(path: &Path, limit: u64) -> Result<Vec<u8>> {
    let mut bytes = Vec::new();
    open_private(path, OpenOptions::new().read(true))?
        .take(limit + 1)
        .read_to_end(&mut bytes)?;
    if bytes.len() as u64 > limit {
        bail!("网关文件超出大小限制：{}", path.display());
    }
    Ok(bytes)
}

pub(crate) fn is_not_found(error: &anyhow::Error) -> bool {
    error
        .downcast_ref::<io::Error>()
        .is_some_and(|err| err.kind() == io::ErrorKind::NotFound)
}
