//! Permanent deletion for `MacOs::delete_permanently`. See `spec/cleanup.md`.
//!
//! The walk goes through directory descriptors (`openat`, `fstatat`, `unlinkat`), never through
//! paths: once the item's parent directory is open, no name is resolved through a symlink, so
//! swapping a directory for a symlink while the walk runs cannot send it anywhere else. Paths
//! and names are passed to the system as the bytes they are; nothing is converted to text
//! except for error messages.

use std::ffi::{CStr, CString, OsStr};
use std::io;
use std::mem::MaybeUninit;
use std::os::unix::ffi::OsStrExt;
use std::path::Path;

use super::PlatformError;

/// File flags that make an item or the contents of a directory undeletable. Never changed here.
const LOCKED: u32 = libc::UF_IMMUTABLE | libc::UF_APPEND | libc::SF_IMMUTABLE | libc::SF_APPEND;

/// How many problems of one deletion are spelled out in its error.
const SHOWN: usize = 3;

pub(super) fn delete_permanently(path: &Path) -> Result<(), PlatformError> {
    delete(path, &on_another_volume)
}

/// The device decision: an entry whose device ID differs from the expected one is on another
/// volume (it is a mount point).
fn on_another_volume(entry: &libc::stat, expected: libc::dev_t) -> bool {
    entry.st_dev != expected
}

type OtherVolume<'a> = &'a dyn Fn(&libc::stat, libc::dev_t) -> bool;

/// `other_volume` is [`on_another_volume`]; a parameter so tests can show what happens at a
/// mount point without mounting anything.
fn delete(path: &Path, other_volume: OtherVolume) -> Result<(), PlatformError> {
    let io_err = |source| PlatformError::Io {
        path: path.to_path_buf(),
        source,
    };
    let name = path.file_name().ok_or_else(|| {
        PlatformError::Other(format!(
            "{}: not the path of an item, refusing to delete it",
            path.display()
        ))
    })?;
    let name = c_string(name).map_err(io_err)?;
    let parent = match path.parent() {
        Some(parent) if !parent.as_os_str().is_empty() => parent,
        _ => Path::new("."),
    };
    let parent = Dir::open(parent).map_err(io_err)?;
    // A missing item is reported here, before anything is touched.
    let item = parent.stat_entry(&name).map_err(io_err)?;
    if is_dir(&item) && other_volume(&item, parent.stat().map_err(io_err)?.st_dev) {
        return Err(PlatformError::Other(format!(
            "{}: it is a mount point, refusing to delete it",
            path.display()
        )));
    }

    let mut walk = Walk {
        volume: item.st_dev,
        other_volume,
        removed: 0,
        problems: Vec::new(),
        problem_count: 0,
    };
    walk.remove(&parent, &name, path);
    if walk.problem_count == 0 {
        return Ok(());
    }
    let more = match walk.problem_count - walk.problems.len() {
        0 => String::new(),
        more => format!("; and {more} more"),
    };
    let verdict = match walk.removed {
        0 => "not removed".to_string(),
        removed => format!(
            "partly removed: {removed} item(s) inside it are gone, {} could not be removed",
            walk.problem_count
        ),
    };
    Err(PlatformError::Other(format!(
        "{}: {verdict}: {}{more}",
        path.display(),
        walk.problems.join("; ")
    )))
}

struct Walk<'a> {
    /// The device the item is on; nothing on another device is entered.
    volume: libc::dev_t,
    other_volume: OtherVolume<'a>,
    removed: u64,
    /// The first `SHOWN` problems, each as `path: reason`.
    problems: Vec<String>,
    problem_count: usize,
}

impl Walk<'_> {
    fn problem(&mut self, shown: &Path, reason: impl std::fmt::Display) {
        self.problem_count += 1;
        if self.problems.len() < SHOWN {
            self.problems.push(format!("{}: {reason}", shown.display()));
        }
    }

    /// Removes the entry `name` of `parent`. `shown` is its path, for messages only. A failure
    /// is recorded and the walk goes on with the next entry.
    fn remove(&mut self, parent: &Dir, name: &CStr, shown: &Path) {
        let entry = match parent.stat_entry(name) {
            Ok(entry) => entry,
            Err(err) => return self.problem(shown, err),
        };
        let mut flags = 0;
        if is_dir(&entry) {
            if (self.other_volume)(&entry, self.volume) {
                return self.problem(shown, "it is on another volume, left in place");
            }
            let before = self.problem_count;
            self.remove_contents(parent, name, &entry, shown);
            if self.problem_count != before {
                // Something is still inside: the directory stays, and the reason is recorded.
                return;
            }
            flags = libc::AT_REMOVEDIR;
        }
        // SAFETY: `parent` is an open directory and `name` a NUL-terminated string.
        if unsafe { libc::unlinkat(parent.fd(), name.as_ptr(), flags) } == 0 {
            self.removed += 1;
        } else {
            let err = io::Error::last_os_error();
            self.problem(shown, unlink_reason(err, &entry, parent));
        }
    }

    fn remove_contents(&mut self, parent: &Dir, name: &CStr, seen: &libc::stat, shown: &Path) {
        // O_NOFOLLOW: a symlink put where the directory was is an error, never followed.
        let dir = match Dir::open_at(parent, name) {
            Ok(dir) => dir,
            Err(err) => return self.problem(shown, err),
        };
        match dir.stat() {
            Ok(opened) if opened.st_dev == seen.st_dev && opened.st_ino == seen.st_ino => {}
            Ok(_) => return self.problem(shown, "it was replaced while being deleted"),
            Err(err) => return self.problem(shown, err),
        }
        // A directory its owner cannot write or search (a read-only cache) cannot lose its
        // entries: it is made usable by its owner first, through the open descriptor.
        if seen.st_mode & 0o700 != 0o700 {
            // SAFETY: `dir` is an open descriptor. A failure shows up as the entries failing.
            unsafe { libc::fchmod(dir.fd(), (seen.st_mode & 0o7777) | 0o700) };
        }
        // All names first: entries are not removed while the directory is being read.
        let names = match dir.names() {
            Ok(names) => names,
            Err(err) => return self.problem(shown, err),
        };
        for name in names {
            let child = shown.join(OsStr::from_bytes(name.as_bytes()));
            self.remove(&dir, &name, &child);
        }
    }
}

fn unlink_reason(err: io::Error, entry: &libc::stat, parent: &Dir) -> String {
    let locked = |stat: &libc::stat| stat.st_flags & LOCKED != 0;
    if err.raw_os_error() == Some(libc::EPERM)
        && (locked(entry) || parent.stat().is_ok_and(|stat| locked(&stat)))
    {
        return "it is locked (the uchg or schg file flag is set on it or on its folder); \
                shift-out does not change file flags"
            .into();
    }
    err.to_string()
}

fn is_dir(stat: &libc::stat) -> bool {
    stat.st_mode & libc::S_IFMT == libc::S_IFDIR
}

fn c_string(text: &OsStr) -> io::Result<CString> {
    CString::new(text.as_bytes()).map_err(|err| io::Error::new(io::ErrorKind::InvalidInput, err))
}

/// An open directory stream; closed on drop.
struct Dir(*mut libc::DIR);

impl Drop for Dir {
    fn drop(&mut self) {
        // SAFETY: `self.0` came from `fdopendir` and is closed exactly once.
        unsafe { libc::closedir(self.0) };
    }
}

impl Dir {
    const FLAGS: libc::c_int = libc::O_RDONLY | libc::O_DIRECTORY | libc::O_CLOEXEC;

    /// By path. Used once, for the parent of the item to delete.
    fn open(path: &Path) -> io::Result<Dir> {
        let path = c_string(path.as_os_str())?;
        // SAFETY: `path` is a NUL-terminated string.
        Dir::from_fd(unsafe { libc::open(path.as_ptr(), Dir::FLAGS) })
    }

    /// The entry `name` of `parent`, which must be a directory itself, not a symlink to one.
    fn open_at(parent: &Dir, name: &CStr) -> io::Result<Dir> {
        // SAFETY: `parent` is an open directory and `name` a NUL-terminated string.
        Dir::from_fd(unsafe {
            libc::openat(parent.fd(), name.as_ptr(), Dir::FLAGS | libc::O_NOFOLLOW)
        })
    }

    fn from_fd(fd: libc::c_int) -> io::Result<Dir> {
        if fd < 0 {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: `fd` is an open descriptor; on success the stream owns it.
        let stream = unsafe { libc::fdopendir(fd) };
        if stream.is_null() {
            let err = io::Error::last_os_error();
            // SAFETY: `fdopendir` failed, so `fd` is still ours to close.
            unsafe { libc::close(fd) };
            return Err(err);
        }
        Ok(Dir(stream))
    }

    fn fd(&self) -> libc::c_int {
        // SAFETY: `self.0` is an open directory stream.
        unsafe { libc::dirfd(self.0) }
    }

    /// `fstat` of the directory itself.
    fn stat(&self) -> io::Result<libc::stat> {
        let mut stat = MaybeUninit::<libc::stat>::uninit();
        // SAFETY: `stat` is writable memory of the right size, read only after success.
        unsafe {
            if libc::fstat(self.fd(), stat.as_mut_ptr()) != 0 {
                return Err(io::Error::last_os_error());
            }
            Ok(stat.assume_init())
        }
    }

    /// `lstat` of the entry `name`: a symlink is described, not followed.
    fn stat_entry(&self, name: &CStr) -> io::Result<libc::stat> {
        let mut stat = MaybeUninit::<libc::stat>::uninit();
        // SAFETY: `name` is NUL-terminated; `stat` as in `Dir::stat`.
        unsafe {
            let flags = libc::AT_SYMLINK_NOFOLLOW;
            if libc::fstatat(self.fd(), name.as_ptr(), stat.as_mut_ptr(), flags) != 0 {
                return Err(io::Error::last_os_error());
            }
            Ok(stat.assume_init())
        }
    }

    /// Every entry name except `.` and `..`, as the bytes the file system holds.
    fn names(&self) -> io::Result<Vec<CString>> {
        let mut names = Vec::new();
        loop {
            // SAFETY: `self.0` is an open stream; the entry is copied before the next call.
            // errno is cleared first because a null result means both "end" and "error".
            let name = unsafe {
                *libc::__error() = 0;
                let entry = libc::readdir(self.0);
                if entry.is_null() {
                    break;
                }
                CStr::from_ptr((*entry).d_name.as_ptr()).to_owned()
            };
            if !matches!(name.as_bytes(), b"." | b"..") {
                names.push(name);
            }
        }
        match io::Error::last_os_error() {
            err if err.raw_os_error().is_some_and(|code| code != 0) => Err(err),
            _ => Ok(names),
        }
    }
}

#[cfg(test)]
mod tests;
