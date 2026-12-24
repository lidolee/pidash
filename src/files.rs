//! Writes files so that they survive a power loss and only the service can read them.

use std::io::Write;
use std::path::Path;

/// Writes `path` so that after a power loss either the old or the new content is there:
/// temporary file next to it, fsync, `rename`, fsync of the directory. An existing file keeps
/// its permissions; new files get `mode`. If the content is already there, nothing is written.
pub fn write_atomic(path: &Path, bytes: &[u8], mode: u32) -> std::io::Result<()> {
    use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
    if std::fs::read(path).is_ok_and(|old| old == bytes) {
        return Ok(());
    }
    let dir = path.parent().filter(|d| !d.as_os_str().is_empty());
    if let Some(dir) = dir {
        std::fs::create_dir_all(dir)?;
    }
    let tmp = sibling(path, ".tmp");
    let _ = std::fs::remove_file(&tmp);
    let mut f = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(mode)
        .open(&tmp)?;
    f.write_all(bytes)?;
    if let Ok(old) = std::fs::metadata(path) {
        // FAT (boot partition) has no permissions: this fails there without consequences.
        let _ = f.set_permissions(std::fs::Permissions::from_mode(old.permissions().mode()));
    }
    f.sync_all()?;
    drop(f);
    std::fs::rename(&tmp, path)?;
    if let Some(dir) = dir {
        sync_dir(dir);
    }
    Ok(())
}

/// Creates an empty file that only the service may read.
pub fn create_private(path: &Path) -> std::io::Result<std::fs::File> {
    use std::os::unix::fs::OpenOptionsExt;
    std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(path)
}

/// Removes others' permissions on an existing file (0600). Does nothing if the file is
/// missing or the file system has no permissions (USB stick).
pub fn make_private(path: &Path) {
    use std::os::unix::fs::PermissionsExt;
    let Ok(m) = std::fs::metadata(path) else {
        return;
    };
    if m.is_file() && m.permissions().mode() & 0o777 != 0o600 {
        if let Err(e) = std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600)) {
            tracing::warn!(file = %path.display(), error = %e, "could not set permissions to 0600");
        }
    }
}

/// `<path><suffix>` in the same directory.
pub fn sibling(path: &Path, suffix: &str) -> std::path::PathBuf {
    let mut s = path.as_os_str().to_owned();
    s.push(suffix);
    s.into()
}

/// fsync of a directory, so that a `rename` in it survives a power loss. Best effort: some
/// file systems do not support it.
pub fn sync_dir(dir: &Path) {
    if let Err(e) = std::fs::File::open(dir).and_then(|d| d.sync_all()) {
        tracing::debug!(dir = %dir.display(), error = %e, "cannot fsync directory");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn write_atomic_keeps_permissions_and_leaves_nothing_behind() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("new/x.txt");
        write_atomic(&p, b"one", 0o600).unwrap();
        let mode = |p: &Path| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode(&p), 0o600);
        std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o640)).unwrap();
        write_atomic(&p, b"two", 0o600).unwrap();
        assert_eq!(std::fs::read(&p).unwrap(), b"two");
        assert_eq!(mode(&p), 0o640);
        assert!(!sibling(&p, ".tmp").exists());
        // Same content: the file stays in place; otherwise there would be a new one.
        use std::os::unix::fs::MetadataExt;
        let inode = |p: &Path| std::fs::metadata(p).unwrap().ino();
        let (before, keep) = (inode(&p), std::fs::File::open(&p).unwrap());
        write_atomic(&p, b"two", 0o600).unwrap();
        assert_eq!(inode(&p), before);
        write_atomic(&p, b"three", 0o600).unwrap();
        assert_ne!(inode(&p), before);
        drop(keep);
    }
}
