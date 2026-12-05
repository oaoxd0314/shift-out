//! Every deletion here happens inside a directory made by `tempfile`: `delete_in` and
//! `delete_with` refuse any other target before the code under test is called.

use std::ffi::OsString;
use std::fs;
use std::os::macos::fs::MetadataExt as _;
use std::os::unix::ffi::OsStringExt;
use std::os::unix::fs::{MetadataExt, PermissionsExt, symlink};
use std::path::{Path, PathBuf};

use tempfile::TempDir;

use super::*;
use crate::platform::Platform;
use crate::platform::macos::MacOs;

fn assert_inside(tmp: &TempDir, path: &Path) {
    assert!(
        path.starts_with(tmp.path()) && path != tmp.path(),
        "{path:?} is not inside the test's own tempdir {:?}",
        tmp.path()
    );
}

/// The real thing, through the `Platform` trait.
fn delete_in(tmp: &TempDir, path: &Path) -> Result<(), PlatformError> {
    assert_inside(tmp, path);
    MacOs.delete_permanently(path)
}

/// The same walk with the device decision replaced: entries with one of `inodes` count as
/// being on another volume.
fn delete_with(tmp: &TempDir, path: &Path, inodes: &[u64]) -> Result<(), PlatformError> {
    assert_inside(tmp, path);
    delete(path, &|entry, _| inodes.contains(&entry.st_ino))
}

fn message(result: Result<(), PlatformError>) -> String {
    match result {
        Err(PlatformError::Other(message)) => message,
        other => panic!("expected a refusal with a message, got {other:?}"),
    }
}

fn gone(path: &Path) -> bool {
    fs::symlink_metadata(path).is_err()
}

fn set_mode(path: &Path, mode: u32) {
    fs::set_permissions(path, fs::Permissions::from_mode(mode)).unwrap();
}

/// tmp/keep with a file in it: what must survive whatever is deleted next to it.
fn keep(tmp: &TempDir) -> PathBuf {
    let dir = tmp.path().join("keep");
    fs::create_dir(&dir).unwrap();
    fs::write(dir.join("precious.txt"), b"precious").unwrap();
    dir
}

fn assert_kept(keep: &Path) {
    assert_eq!(fs::read(keep.join("precious.txt")).unwrap(), b"precious");
    assert_eq!(fs::read_dir(keep).unwrap().count(), 1);
}

#[test]
fn delete_permanently_removes_a_plain_file_and_nothing_else() {
    let tmp = tempfile::tempdir().unwrap();
    let keep = keep(&tmp);
    let file = tmp.path().join("junk.bin");
    fs::write(&file, b"junk").unwrap();

    delete_in(&tmp, &file).unwrap();

    assert!(gone(&file));
    assert_kept(&keep);
    assert_eq!(fs::read_dir(tmp.path()).unwrap().count(), 1);
}

#[test]
fn delete_permanently_removes_a_nested_tree() {
    let tmp = tempfile::tempdir().unwrap();
    let keep = keep(&tmp);
    let tree = tmp.path().join("cache");
    let deep = tree.join("a/b/c/d");
    fs::create_dir_all(&deep).unwrap();
    fs::create_dir_all(tree.join("empty/also-empty")).unwrap();
    fs::write(deep.join("blob"), b"junk").unwrap();
    // More entries than one read of a directory returns.
    for i in 0..700 {
        fs::write(tree.join("a").join(format!("file-{i}")), b"junk").unwrap();
    }

    delete_in(&tmp, &tree).unwrap();

    assert!(gone(&tree));
    assert_kept(&keep);
}

#[test]
fn delete_permanently_removes_a_symlink_to_a_file_not_its_target() {
    let tmp = tempfile::tempdir().unwrap();
    let keep = keep(&tmp);
    let link = tmp.path().join("link");
    symlink(keep.join("precious.txt"), &link).unwrap();

    delete_in(&tmp, &link).unwrap();

    assert!(gone(&link));
    assert_kept(&keep);
}

#[test]
fn delete_permanently_removes_a_symlink_to_a_directory_not_its_target() {
    let tmp = tempfile::tempdir().unwrap();
    let keep = keep(&tmp);
    let link = tmp.path().join("link");
    symlink(&keep, &link).unwrap();

    // Spelled with a trailing slash too: it is still the link that is named.
    let spelled = PathBuf::from(format!("{}/", link.display()));
    delete_in(&tmp, &spelled).unwrap();

    assert!(gone(&link));
    assert_kept(&keep);
}

#[test]
fn delete_permanently_removes_links_inside_a_tree_not_their_targets() {
    let tmp = tempfile::tempdir().unwrap();
    let outside = tempfile::tempdir().unwrap();
    fs::write(outside.path().join("far.txt"), b"far away").unwrap();
    let keep = keep(&tmp);
    let tree = tmp.path().join("cache");
    let sub = tree.join("sub");
    fs::create_dir_all(&sub).unwrap();
    fs::write(sub.join("blob"), b"junk").unwrap();
    symlink(keep.join("precious.txt"), tree.join("to-file")).unwrap();
    symlink(&keep, tree.join("to-dir")).unwrap();
    symlink(outside.path(), sub.join("to-dir-in-another-tempdir")).unwrap();
    symlink(tmp.path(), sub.join("to-ancestor")).unwrap();
    symlink(&tree, sub.join("to-the-tree-itself")).unwrap();
    symlink("../..", sub.join("relative-to-ancestor")).unwrap();

    delete_in(&tmp, &tree).unwrap();

    assert!(gone(&tree));
    assert_kept(&keep);
    assert_eq!(
        fs::read(outside.path().join("far.txt")).unwrap(),
        b"far away"
    );
    assert_eq!(fs::read_dir(outside.path()).unwrap().count(), 1);
    assert_eq!(fs::read_dir(tmp.path()).unwrap().count(), 1);
}

#[test]
fn delete_permanently_removes_a_dangling_symlink() {
    let tmp = tempfile::tempdir().unwrap();
    let link = tmp.path().join("dangling");
    symlink(tmp.path().join("missing"), &link).unwrap();
    let tree = tmp.path().join("cache");
    fs::create_dir(&tree).unwrap();
    symlink("nowhere", tree.join("dangling-inside")).unwrap();

    delete_in(&tmp, &link).unwrap();
    delete_in(&tmp, &tree).unwrap();

    assert_eq!(fs::read_dir(tmp.path()).unwrap().count(), 0);
}

#[test]
fn delete_permanently_of_a_hard_linked_file_leaves_the_other_name() {
    let tmp = tempfile::tempdir().unwrap();
    let keep = keep(&tmp);
    let other_name = keep.join("precious.txt");
    let tree = tmp.path().join("cache");
    fs::create_dir(&tree).unwrap();
    fs::hard_link(&other_name, tree.join("inside")).unwrap();
    let direct = tmp.path().join("direct");
    fs::hard_link(&other_name, &direct).unwrap();
    assert_eq!(fs::metadata(&other_name).unwrap().nlink(), 3);

    delete_in(&tmp, &direct).unwrap();
    delete_in(&tmp, &tree).unwrap();

    assert!(gone(&direct) && gone(&tree));
    assert_kept(&keep);
    assert_eq!(fs::metadata(&other_name).unwrap().nlink(), 1);
}

#[test]
fn delete_permanently_removes_read_only_files() {
    let tmp = tempfile::tempdir().unwrap();
    let file = tmp.path().join("read-only");
    fs::write(&file, b"junk").unwrap();
    set_mode(&file, 0o444);
    let tree = tmp.path().join("cache");
    fs::create_dir(&tree).unwrap();
    fs::write(tree.join("no-access"), b"junk").unwrap();
    set_mode(&tree.join("no-access"), 0o000);

    delete_in(&tmp, &file).unwrap();
    delete_in(&tmp, &tree).unwrap();

    assert_eq!(fs::read_dir(tmp.path()).unwrap().count(), 0);
}

/// What the Go module cache looks like: every directory is read-only.
#[test]
fn delete_permanently_removes_read_only_directories_with_their_contents() {
    let tmp = tempfile::tempdir().unwrap();
    let keep = keep(&tmp);
    let tree = tmp.path().join("mod");
    let inner = tree.join("pkg@v1/inner");
    fs::create_dir_all(&inner).unwrap();
    fs::write(inner.join("source.go"), b"junk").unwrap();
    fs::write(tree.join("pkg@v1/go.mod"), b"junk").unwrap();
    for dir in [&inner, &tree.join("pkg@v1"), &tree] {
        set_mode(dir, 0o555);
    }
    // The folder next to it is read-only too and is not part of the deletion.
    set_mode(&keep, 0o555);

    delete_in(&tmp, &tree).unwrap();

    assert!(gone(&tree));
    assert_eq!(fs::metadata(&keep).unwrap().mode() & 0o777, 0o555);
    assert_kept(&keep);
    set_mode(&keep, 0o755);
}

#[test]
fn delete_permanently_fails_on_a_directory_it_cannot_read_and_removes_the_rest() {
    let tmp = tempfile::tempdir().unwrap();
    let tree = tmp.path().join("cache");
    let closed = tree.join("closed");
    fs::create_dir_all(&closed).unwrap();
    fs::write(closed.join("blob"), b"junk").unwrap();
    fs::write(tree.join("sibling"), b"junk").unwrap();
    set_mode(&closed, 0o000);

    let message = message(delete_in(&tmp, &tree));
    set_mode(&closed, 0o755);

    assert!(message.contains("partly removed: 1 item(s) inside it are gone, 1 could not be"));
    assert!(
        message.contains("cache/closed: Permission denied"),
        "{message}"
    );
    assert!(gone(&tree.join("sibling")));
    assert_eq!(fs::read(closed.join("blob")).unwrap(), b"junk");
}

#[test]
fn delete_permanently_does_not_change_the_folder_the_item_is_in() {
    let tmp = tempfile::tempdir().unwrap();
    let parent = tmp.path().join("read-only-parent");
    let file = parent.join("blob");
    fs::create_dir(&parent).unwrap();
    fs::write(&file, b"junk").unwrap();
    set_mode(&parent, 0o555);

    let message = message(delete_in(&tmp, &file));

    assert_eq!(fs::metadata(&parent).unwrap().mode() & 0o777, 0o555);
    set_mode(&parent, 0o755);
    assert!(message.contains("blob: not removed: "), "{message}");
    assert!(message.contains("Permission denied"), "{message}");
    assert_eq!(fs::read(&file).unwrap(), b"junk");
}

#[test]
fn delete_permanently_of_a_missing_path_is_an_error_and_touches_nothing() {
    let tmp = tempfile::tempdir().unwrap();
    let keep = keep(&tmp);

    for missing in [tmp.path().join("missing"), keep.join("missing/deeper")] {
        match delete_in(&tmp, &missing) {
            Err(PlatformError::Io { path, source }) => {
                assert_eq!(path, missing);
                assert_eq!(source.kind(), std::io::ErrorKind::NotFound);
            }
            other => panic!("expected a not-found error, got {other:?}"),
        }
    }
    // A path that names no item: refused before anything is opened.
    let message = message(delete_in(&tmp, &keep.join("..")));
    assert!(message.contains("not the path of an item"), "{message}");

    assert_kept(&keep);
    assert_eq!(fs::read_dir(tmp.path()).unwrap().count(), 1);
}

fn set_flags(path: &Path, flags: u32) {
    let c_path = c_string(path.as_os_str()).unwrap();
    // SAFETY: `c_path` is a NUL-terminated string.
    assert_eq!(unsafe { libc::chflags(c_path.as_ptr(), flags) }, 0);
}

#[test]
fn delete_permanently_leaves_a_locked_file_and_says_the_tree_is_partly_removed() {
    let tmp = tempfile::tempdir().unwrap();
    let tree = tmp.path().join("cache");
    let sub = tree.join("sub");
    fs::create_dir_all(&sub).unwrap();
    let locked = sub.join("locked.bin");
    fs::write(&locked, b"locked").unwrap();
    fs::write(sub.join("free.bin"), b"junk").unwrap();
    fs::write(tree.join("other.bin"), b"junk").unwrap();
    set_flags(&locked, libc::UF_IMMUTABLE);

    let whole_tree = delete_in(&tmp, &tree);
    let file_alone = delete_in(&tmp, &locked);
    let still_locked = fs::metadata(&locked).unwrap().st_flags() & libc::UF_IMMUTABLE != 0;
    set_flags(&locked, 0);

    let message_of_tree = message(whole_tree);
    assert!(
        message_of_tree.contains(
            "cache: partly removed: 2 item(s) inside it are gone, 1 could not be removed: "
        ),
        "{message_of_tree}"
    );
    assert!(
        message_of_tree.contains("locked.bin: it is locked (the uchg or schg file flag"),
        "{message_of_tree}"
    );
    // Nothing of a single locked item is gone, so it is not "partly".
    let message_of_file = message(file_alone);
    assert!(
        message_of_file.contains("locked.bin: not removed: "),
        "{message_of_file}"
    );
    assert!(still_locked, "the flag must not be cleared");
    assert_eq!(fs::read(&locked).unwrap(), b"locked");
    assert!(gone(&sub.join("free.bin")) && gone(&tree.join("other.bin")));
}

#[test]
fn delete_permanently_device_decision_compares_device_ids() {
    let tmp = tempfile::tempdir().unwrap();
    let here = Dir::open(tmp.path()).unwrap().stat().unwrap();
    assert!(!on_another_volume(&here, here.st_dev));
    assert!(on_another_volume(&here, here.st_dev + 1));
    // Only looked at, never deleted: /dev is a mount point of another file system.
    let root = Dir::open(Path::new("/")).unwrap();
    let dev = root.stat_entry(c"dev").unwrap();
    assert!(on_another_volume(&dev, root.stat().unwrap().st_dev));
}

#[test]
fn delete_permanently_refuses_a_mount_point_and_touches_nothing() {
    let tmp = tempfile::tempdir().unwrap();
    let mounted = tmp.path().join("mounted");
    fs::create_dir(&mounted).unwrap();
    fs::write(mounted.join("data"), b"on another volume").unwrap();
    let inode = fs::metadata(&mounted).unwrap().ino();

    let message = message(delete_with(&tmp, &mounted, &[inode]));

    assert!(
        message.contains("mounted: it is a mount point, refusing"),
        "{message}"
    );
    assert_eq!(
        fs::read(mounted.join("data")).unwrap(),
        b"on another volume"
    );
}

#[test]
fn delete_permanently_does_not_descend_into_another_volume() {
    let tmp = tempfile::tempdir().unwrap();
    let tree = tmp.path().join("cache");
    let mounted = tree.join("sub/mounted");
    fs::create_dir_all(mounted.join("deeper")).unwrap();
    fs::write(mounted.join("deeper/data"), b"on another volume").unwrap();
    fs::write(tree.join("sub/blob"), b"junk").unwrap();
    fs::write(tree.join("blob"), b"junk").unwrap();
    let inode = fs::metadata(&mounted).unwrap().ino();

    let message = message(delete_with(&tmp, &tree, &[inode]));

    assert!(
        message.contains("partly removed: 2 item(s) inside it are gone, 1 could not be removed"),
        "{message}"
    );
    assert!(
        message.contains("sub/mounted: it is on another volume, left in place"),
        "{message}"
    );
    assert_eq!(
        fs::read(mounted.join("deeper/data")).unwrap(),
        b"on another volume"
    );
    assert!(gone(&tree.join("blob")) && gone(&tree.join("sub/blob")));
}

/// What stops a directory swapped for a symlink in the middle of a walk: a directory is only
/// ever entered through `open_at`, which does not follow a symlink.
#[test]
fn delete_permanently_never_enters_a_directory_through_a_symlink() {
    let tmp = tempfile::tempdir().unwrap();
    let keep = keep(&tmp);
    symlink(&keep, tmp.path().join("link")).unwrap();
    let parent = Dir::open(tmp.path()).unwrap();

    let refused = Dir::open_at(&parent, c"link").err().unwrap();

    // The system answers ENOTDIR or ELOOP; either way nothing was opened.
    let code = refused.raw_os_error();
    assert!(
        matches!(code, Some(libc::ENOTDIR | libc::ELOOP)),
        "{refused}"
    );
    assert!(Dir::open_at(&parent, c"keep").is_ok());
}

/// The path reaches the system as the bytes it is, so a name that is not valid UTF-8 names
/// exactly itself. APFS refuses to create such a name; there the path is simply missing.
#[test]
fn delete_permanently_takes_a_non_utf8_path_literally() {
    let tmp = tempfile::tempdir().unwrap();
    let name = |bytes: &[u8]| tmp.path().join(OsString::from_vec(bytes.to_vec()));
    // The names a lossy or percent-encoding conversion of the path would point at.
    let percent_encoded = name(b"caf%E9.txt");
    let lossy = name("caf\u{fffd}.txt".as_bytes());
    fs::write(&percent_encoded, b"keep me").unwrap();
    fs::write(&lossy, b"keep me").unwrap();
    let non_utf8 = name(b"caf\xe9.txt");
    let created = fs::write(&non_utf8, b"junk").is_ok();

    let result = delete_in(&tmp, &non_utf8);

    if created {
        result.unwrap();
        assert!(gone(&non_utf8));
    } else {
        assert!(
            matches!(&result, Err(PlatformError::Io { source, .. })
                if source.kind() != std::io::ErrorKind::InvalidInput),
            "{result:?}"
        );
    }
    assert_eq!(fs::read(&percent_encoded).unwrap(), b"keep me");
    assert_eq!(fs::read(&lossy).unwrap(), b"keep me");
    assert_eq!(fs::read_dir(tmp.path()).unwrap().count(), 2);
}
