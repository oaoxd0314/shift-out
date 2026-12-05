use std::io::ErrorKind;
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use crate::model::{
    CleanupItem, CleanupPlan, CleanupPlanId, CleanupReport, CleanupStrategy, FileKind, FileTree,
    ItemOutcome, JunkCandidate, RiskLevel,
};
use crate::platform::{Platform, PlatformError};

#[cfg(test)]
mod tests;

/// Never removable, whatever the plan says: these exact paths.
const SYSTEM_EXACT_DENYLIST: &[&str] = &["/", "/Users"];

/// Never removable: these paths and everything under them.
const SYSTEM_PREFIX_DENYLIST: &[&str] = &["/System", "/usr", "/bin", "/sbin", "/Applications"];

/// User folders in the home directory: the folder and everything under it is never removable.
const HOME_PREFIX_DENYLIST: &[&str] = &[
    "Documents",
    "Desktop",
    "Downloads",
    "Pictures",
    "Movies",
    "Music",
];

/// `Library` itself is never removable; its contents are where the junk lives.
const HOME_EXACT_DENYLIST: &[&str] = &["Library"];

static PLAN_COUNTER: AtomicU64 = AtomicU64::new(0);

fn next_plan_id(now: SystemTime) -> CleanupPlanId {
    // Wall-clock nanoseconds keep ids distinct across runs (they are persisted in the history);
    // the counter keeps them distinct within a process even if the clock does not advance.
    let nanos = now
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos() as u64)
        .unwrap_or(0);
    nanos.wrapping_add(PLAN_COUNTER.fetch_add(1, Ordering::Relaxed))
}

pub fn plan(tree: &FileTree, selected: &[JunkCandidate]) -> CleanupPlan {
    let mut items: Vec<CleanupItem> = Vec::new();
    for (index, candidate) in selected.iter().enumerate() {
        let covered = selected.iter().enumerate().any(|(other_index, other)| {
            if other.path == candidate.path {
                // Same path selected twice: keep the first.
                other_index < index
            } else {
                candidate.path.starts_with(&other.path)
            }
        });
        if covered {
            continue;
        }
        // A candidate that does not match the tree gets no identity, so `execute` skips it.
        let node = tree.nodes.get(candidate.node_id as usize);
        items.push(CleanupItem {
            path: candidate.path.clone(),
            identity: node.and_then(|n| n.identity),
            kind: node.map_or(FileKind::Other, |n| n.kind),
            strategy: candidate.cleanup_strategy,
            risk: candidate.risk,
            bytes: candidate
                .estimated_reclaimable_bytes
                .unwrap_or_else(|| node.map_or(0, |n| n.allocated_size)),
        });
    }

    let created_at = SystemTime::now();
    CleanupPlan {
        id: next_plan_id(created_at),
        estimated_bytes: Some(items.iter().map(|item| item.bytes).sum()),
        items,
        created_at,
    }
}

pub fn execute(
    plan: &CleanupPlan,
    platform: &dyn Platform,
    allowed_root: &Path,
    home: &Path,
    dry_run: bool,
) -> CleanupReport {
    let started_at = SystemTime::now();
    // The home directory as given and as it really is on disk (they differ behind a symlink).
    let mut homes = vec![home.to_path_buf()];
    if let Ok(real) = home.canonicalize() {
        homes.push(real);
    }
    let results = plan
        .items
        .iter()
        .map(|item| {
            let outcome = execute_item(item, platform, allowed_root, &homes, dry_run);
            (item.clone(), outcome)
        })
        .collect();
    CleanupReport {
        plan_id: plan.id,
        dry_run,
        results,
        started_at,
    }
}

fn execute_item(
    item: &CleanupItem,
    platform: &dyn Platform,
    allowed_root: &Path,
    homes: &[PathBuf],
    dry_run: bool,
) -> ItemOutcome {
    if item.risk == RiskLevel::Protected {
        return ItemOutcome::Skipped("protected item".into());
    }
    match item.strategy {
        CleanupStrategy::MoveToTrash => {}
        CleanupStrategy::InspectOnly => {
            return ItemOutcome::NotExecuted("inspect-only item, nothing to clean".into());
        }
        CleanupStrategy::ManagedOperation(_) => {
            return ItemOutcome::NotExecuted(
                "managed operations are not supported in this version".into(),
            );
        }
        CleanupStrategy::PermanentDelete => {
            return ItemOutcome::NotExecuted(
                "permanent delete is not supported in this version".into(),
            );
        }
    }
    if let Err(reason) = check_path(&item.path, allowed_root, homes) {
        return ItemOutcome::Skipped(reason);
    }
    if let Err(reason) = check_containment(&item.path, allowed_root, homes) {
        return ItemOutcome::Skipped(reason);
    }
    if let Err(reason) = revalidate(item, platform) {
        return ItemOutcome::Skipped(reason);
    }
    if dry_run {
        return ItemOutcome::WouldTrash;
    }
    match platform.move_to_trash(&item.path) {
        Ok(()) => ItemOutcome::Trashed,
        Err(err) => ItemOutcome::Failed(err.to_string()),
    }
}

const DENIED: &str = "path is a protected system or home location";

fn is_denylisted(path: &Path, homes: &[PathBuf]) -> bool {
    SYSTEM_EXACT_DENYLIST
        .iter()
        .any(|denied| path == Path::new(denied))
        || SYSTEM_PREFIX_DENYLIST
            .iter()
            .any(|denied| path.starts_with(denied))
        || homes.iter().any(|home| {
            path == home
                || HOME_EXACT_DENYLIST
                    .iter()
                    .any(|name| path == home.join(name))
                || HOME_PREFIX_DENYLIST
                    .iter()
                    .any(|name| path.starts_with(home.join(name)))
        })
}

/// Lexical checks; touches neither the file system nor the platform.
fn check_path(path: &Path, allowed_root: &Path, homes: &[PathBuf]) -> Result<(), String> {
    if !path.is_absolute() {
        return Err("path is not absolute".into());
    }
    if path.components().any(|c| c == Component::ParentDir) {
        return Err("path contains '..'".into());
    }
    if allowed_root.starts_with(path) {
        return Err("path is the cleanup root or one of its ancestors".into());
    }
    if is_denylisted(path, homes) {
        return Err(DENIED.into());
    }
    Ok(())
}

/// The real location of the item's parent must be inside the real allowed root. This is what
/// defeats a parent directory swapped for a symlink pointing elsewhere. The denylist is applied
/// again to the real location, so a symlinked spelling of a protected path does not get through.
fn check_containment(path: &Path, allowed_root: &Path, homes: &[PathBuf]) -> Result<(), String> {
    let root = allowed_root
        .canonicalize()
        .map_err(|err| format!("cleanup root cannot be resolved: {err}"))?;
    let parent = path
        .parent()
        .ok_or_else(|| "path has no parent directory".to_string())?
        .canonicalize()
        .map_err(|err| format!("parent directory cannot be resolved: {err}"))?;
    if !parent.starts_with(&root) {
        return Err("path is outside the cleanup root".into());
    }
    let name = path
        .file_name()
        .ok_or_else(|| "path has no file name".to_string())?;
    if is_denylisted(&parent.join(name), homes) {
        return Err(DENIED.into());
    }
    Ok(())
}

fn revalidate(item: &CleanupItem, platform: &dyn Platform) -> Result<(), String> {
    const GONE: &str = "no longer exists";

    let planned = item
        .identity
        .ok_or_else(|| "no file identity recorded at scan time, cannot verify".to_string())?;
    let current = match platform.file_identity(&item.path) {
        Ok(identity) => identity,
        Err(PlatformError::Io { source, .. }) if source.kind() == ErrorKind::NotFound => {
            return Err(GONE.into());
        }
        Err(err) => return Err(format!("cannot verify file identity: {err}")),
    };
    if current != planned {
        return Err("file was replaced since the scan (identity changed)".into());
    }
    let file_type = match std::fs::symlink_metadata(&item.path) {
        Ok(metadata) => metadata.file_type(),
        Err(err) if err.kind() == ErrorKind::NotFound => return Err(GONE.into()),
        Err(err) => return Err(format!("cannot verify file type: {err}")),
    };
    let kind = if file_type.is_symlink() {
        FileKind::Symlink
    } else if file_type.is_dir() {
        FileKind::Directory
    } else if file_type.is_file() {
        FileKind::File
    } else {
        FileKind::Other
    };
    if kind != item.kind {
        return Err("file type changed since the scan".into());
    }
    Ok(())
}
