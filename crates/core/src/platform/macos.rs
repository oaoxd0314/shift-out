use std::ffi::CString;
use std::mem::MaybeUninit;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::MetadataExt;
use std::path::Path;
use std::process::Command;

use trash::TrashContext;
use trash::macos::{DeleteMethod, TrashContextExtMacos};

use super::{DiskUsage, Platform, PlatformError};
use crate::model::FileIdentity;

pub struct MacOs;

fn io_err(path: &Path, source: std::io::Error) -> PlatformError {
    PlatformError::Io {
        path: path.to_path_buf(),
        source,
    }
}

/// The `trash` crate percent-encodes a path that is not valid UTF-8 and hands that string to
/// NSFileManager as a literal path, which names a different file. Such a path is refused, so
/// what gets trashed is always exactly the path that was given.
fn require_utf8(path: &Path) -> Result<(), PlatformError> {
    match path.to_str() {
        Some(_) => Ok(()),
        None => Err(PlatformError::Other(format!(
            "{}: path is not valid UTF-8, refusing to move it to the Trash",
            path.display()
        ))),
    }
}

impl Platform for MacOs {
    fn disk_usage(&self, path: &Path) -> Result<DiskUsage, PlatformError> {
        let c_path = CString::new(path.as_os_str().as_bytes()).map_err(|e| {
            io_err(
                path,
                std::io::Error::new(std::io::ErrorKind::InvalidInput, e),
            )
        })?;
        let mut stat = MaybeUninit::<libc::statfs>::uninit();
        // SAFETY: `c_path` is a valid NUL-terminated string and `stat` points to
        // writable memory of the right size; it is only read after statfs succeeds.
        let stat = unsafe {
            if libc::statfs(c_path.as_ptr(), stat.as_mut_ptr()) != 0 {
                return Err(io_err(path, std::io::Error::last_os_error()));
            }
            stat.assume_init()
        };
        let block_size = u64::from(stat.f_bsize);
        Ok(DiskUsage {
            total_bytes: stat.f_blocks * block_size,
            free_bytes: stat.f_bfree * block_size,
            available_bytes: stat.f_bavail * block_size,
        })
    }

    fn file_identity(&self, path: &Path) -> Result<FileIdentity, PlatformError> {
        let meta = std::fs::symlink_metadata(path).map_err(|e| io_err(path, e))?;
        Ok(FileIdentity {
            device_id: meta.dev(),
            inode: meta.ino(),
        })
    }

    fn move_to_trash(&self, path: &Path) -> Result<(), PlatformError> {
        // Checked before anything touches the disk.
        require_utf8(path)?;
        // lstat first: a missing path becomes a plain Io error, and a dangling
        // symlink still counts as existing (the link itself gets trashed).
        std::fs::symlink_metadata(path).map_err(|e| io_err(path, e))?;
        // `trash` resolves the parent directory before building the URL, so the resolved
        // form has to pass too. A parent that cannot be resolved is left for it to report.
        if let Some(parent) = path.parent().and_then(|p| p.canonicalize().ok()) {
            require_utf8(&parent)?;
        }
        // NSFileManager trashes the item at the path itself (a symlink is moved,
        // not its target) and needs no Finder automation permission.
        let mut ctx = TrashContext::new();
        ctx.set_delete_method(DeleteMethod::NsFileManager);
        ctx.delete(path)
            .map_err(|e| PlatformError::Other(format!("{}: {e}", path.display())))
    }

    fn delete_permanently(&self, path: &Path) -> Result<(), PlatformError> {
        super::delete::delete_permanently(path)
    }

    fn reveal_in_file_manager(&self, path: &Path) -> Result<(), PlatformError> {
        let status = Command::new("open")
            .arg("-R")
            .arg(path)
            .status()
            .map_err(|e| io_err(path, e))?;
        if status.success() {
            Ok(())
        } else {
            Err(PlatformError::Other(format!(
                "open -R {} exited with {status}",
                path.display()
            )))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn disk_usage_root_is_sane() {
        let usage = MacOs.disk_usage(Path::new("/")).unwrap();
        assert!(usage.total_bytes > 0);
        assert!(usage.available_bytes <= usage.total_bytes);
        assert!(usage.free_bytes <= usage.total_bytes);
    }

    #[test]
    fn disk_usage_missing_path_is_err() {
        let dir = tempfile::tempdir().unwrap();
        assert!(MacOs.disk_usage(&dir.path().join("missing")).is_err());
    }

    #[test]
    fn file_identity_matches_symlink_metadata() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("a.txt");
        fs::write(&file, b"x").unwrap();

        let id = MacOs.file_identity(&file).unwrap();
        let meta = fs::symlink_metadata(&file).unwrap();
        assert_eq!(id.device_id, meta.dev());
        assert_eq!(id.inode, meta.ino());
    }

    #[test]
    fn file_identity_of_symlink_is_the_link_not_the_target() {
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("target.txt");
        let link = dir.path().join("link");
        fs::write(&target, b"x").unwrap();
        std::os::unix::fs::symlink(&target, &link).unwrap();

        let link_id = MacOs.file_identity(&link).unwrap();
        let target_id = MacOs.file_identity(&target).unwrap();
        assert_eq!(link_id.inode, fs::symlink_metadata(&link).unwrap().ino());
        assert_ne!(link_id.inode, target_id.inode);
    }

    #[test]
    fn move_to_trash_removes_original_path() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("shift-out-test-trashed-file.txt");
        fs::write(&file, b"shift-out test").unwrap();

        MacOs.move_to_trash(&file).unwrap();
        assert!(fs::symlink_metadata(&file).is_err());
    }

    #[test]
    fn move_to_trash_on_symlink_keeps_target() {
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("target.txt");
        let link = dir.path().join("shift-out-test-trashed-link");
        fs::write(&target, b"keep me").unwrap();
        std::os::unix::fs::symlink(&target, &link).unwrap();

        MacOs.move_to_trash(&link).unwrap();
        assert!(fs::symlink_metadata(&link).is_err());
        assert_eq!(fs::read(&target).unwrap(), b"keep me");
    }

    #[test]
    fn move_to_trash_missing_path_is_err() {
        let dir = tempfile::tempdir().unwrap();
        let missing = dir.path().join("missing");
        assert!(matches!(
            MacOs.move_to_trash(&missing),
            Err(PlatformError::Io { .. })
        ));
    }

    /// Never reaches the Trash: the guard returns before any file system call.
    #[test]
    fn move_to_trash_refuses_a_non_utf8_path_and_touches_nothing() {
        use std::ffi::OsString;
        use std::os::unix::ffi::OsStringExt;

        let dir = tempfile::tempdir().unwrap();
        let name = |bytes: &[u8]| dir.path().join(OsString::from_vec(bytes.to_vec()));
        // What `trash` would have asked NSFileManager for, and what `display` shows.
        let percent_encoded = name(b"shift-out-test-caf%E9.txt");
        let lossy = name("shift-out-test-caf\u{fffd}.txt".as_bytes());
        fs::write(&percent_encoded, b"keep me").unwrap();
        fs::write(&lossy, b"keep me").unwrap();

        // A missing path is otherwise an Io error, so `Other` shows the guard came first.
        let result = MacOs.move_to_trash(&name(b"shift-out-test-caf\xe9.txt"));
        match result {
            Err(PlatformError::Other(message)) => assert!(message.contains("not valid UTF-8")),
            other => panic!("expected a refusal, got {other:?}"),
        }
        // A non-UTF-8 directory above a UTF-8 name is refused the same way.
        let nested = name(b"shift-out-test-\xff").join("plain.txt");
        assert!(matches!(
            MacOs.move_to_trash(&nested),
            Err(PlatformError::Other(_))
        ));

        assert_eq!(fs::read(&percent_encoded).unwrap(), b"keep me");
        assert_eq!(fs::read(&lossy).unwrap(), b"keep me");
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 2);
    }

    #[test]
    #[ignore = "opens Finder"]
    fn reveal_in_file_manager_opens_finder() {
        let dir = tempfile::tempdir().unwrap();
        MacOs.reveal_in_file_manager(dir.path()).unwrap();
    }
}
