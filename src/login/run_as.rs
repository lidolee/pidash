//! The commands that change the stored state run as the user it belongs to, also under `sudo`.
//!
//! The directory of the database belongs to the unprivileged service, which the network can reach.
//! Root would follow a link that a service taken over has placed there, and leave files behind that
//! the service cannot write.

use std::ffi::OsStr;
use std::os::unix::fs::MetadataExt;
use std::os::unix::process::CommandExt;
use std::path::Path;
use std::process::Command;

use crate::files::dir_of;

/// User and group to change to before anything next to `db` is touched; `None`: stay as we are.
fn owner(db: &Path, root: bool) -> Option<(u32, u32)> {
    // A missing directory is reported by whoever opens the database in it.
    let meta = std::fs::metadata(dir_of(db)).ok().filter(|_| root)?;
    (meta.uid() != 0).then(|| (meta.uid(), meta.gid()))
}

/// Root starts this program again as the owner of the directory of `db`, for good and without the
/// groups of root. Returns to everybody else, and with an error if that is not possible.
pub(super) fn owner_of_data(db: &Path, args: &[impl AsRef<OsStr>]) -> Result<(), String> {
    let Some((uid, gid)) = owner(db, rustix::process::geteuid().is_root()) else {
        return Ok(());
    };
    let program = std::env::current_exe().map_err(|e| format!("pidash: {e}"))?;
    // Clears the additional groups as well, because the caller is root.
    let e = Command::new(program).args(args).uid(uid).gid(gid).exec();
    Err(format!("Cannot continue as the user of PiDash: {e}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Who owns `dir`, unless that is root.
    fn service(dir: &Path) -> Option<(u32, u32)> {
        let meta = std::fs::metadata(dir).unwrap();
        (meta.uid() != 0).then_some((meta.uid(), meta.gid()))
    }

    #[test]
    fn only_root_changes_to_the_owner_of_the_data() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("broker.db");
        assert_eq!(owner(&db, true), service(dir.path()));
        assert_eq!(owner(&db, false), None);
        let of_root = owner(Path::new("/broker.db"), true);
        assert_eq!(of_root, None, "belongs to root");
        assert_eq!(owner(&dir.path().join("missing/broker.db"), true), None);
    }

    /// `PIDASH_DB=broker.db`: the file is in the current directory.
    #[test]
    fn a_database_without_a_directory_counts_as_well() {
        let here = std::env::current_dir().unwrap();
        assert_eq!(owner(Path::new("broker.db"), true), service(&here));
    }
}
