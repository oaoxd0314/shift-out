//! Declarative junk rules: load TOML rule files and turn a scanned tree into candidates.
//! See `spec/junk-detection.md`.

use std::collections::{BTreeMap, HashSet};
use std::path::{Component, Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::model::{
    CleanupStrategy, FileTree, JunkCandidate, JunkCategory, ManagedAction, NodeId, Regenerability,
    RiskLevel, RuleId,
};

#[cfg(test)]
mod tests;
mod user;

pub use user::UserRules;

const BUILTIN: &[(&str, &str)] = &[
    (
        "rules/macos.toml",
        include_str!("../../../../rules/macos.toml"),
    ),
    (
        "rules/developer.toml",
        include_str!("../../../../rules/developer.toml"),
    ),
];

#[derive(Debug, Clone)]
pub struct RuleSet {
    pub rules: Vec<Rule>,
    /// Paths from the user's `[[ignore]]` entries, as written. Applied at the end of `detect`.
    ignores: Vec<String>,
}

/// One rule as shown to the user: what it ships with and what is in effect.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RuleInfo {
    pub id: String,
    pub name: String,
    pub category: JunkCategory,
    pub default_risk: RiskLevel,
    pub risk: RiskLevel,
    pub strategy: CleanupStrategy,
    pub user_defined: bool,
}

#[derive(Debug, Clone)]
pub struct Rule {
    pub id: RuleId,
    pub name: String,
    pub category: JunkCategory,
    pub enabled: bool,
    pub target: Match,
    /// Effective risk: `default_risk` unless the user's file overrides it.
    pub risk: RiskLevel,
    /// Risk declared by the rule itself.
    pub default_risk: RiskLevel,
    /// True for `[[rule]]` entries of the user's file.
    pub user_defined: bool,
    pub regenerability: Regenerability,
    pub reason: String,
    pub side_effect: String,
    pub strategy: CleanupStrategy,
    pub requires_confirmation: bool,
}

/// The two match kinds. Paths start with `~/` or `/`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Match {
    /// One fixed path.
    Path(String),
    /// Every direct child of `dir`.
    ChildrenOf {
        dir: String,
        /// Child names that produce no candidate: exact, or a prefix when ending in `*`.
        exclude: Vec<String>,
        /// When set, the candidate is `<child>/<subpath>` (only if it exists), not the child.
        subpath: Option<String>,
    },
}

/// Personal folders directly under home that no rule may target.
const FORBIDDEN_HOME_DIRS: &[&str] = &[
    "Documents",
    "Desktop",
    "Downloads",
    "Pictures",
    "Movies",
    "Music",
];

#[derive(Debug, thiserror::Error)]
pub enum RuleError {
    #[error("{path}: {source}")]
    Io {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },
    #[error("{path}: {source}")]
    Parse {
        path: PathBuf,
        #[source]
        source: toml::de::Error,
    },
    #[error("invalid rule: {0}")]
    Invalid(String),
}

// --- on-disk schema; unknown fields are rejected so a rule can never carry a command ---

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawFile {
    #[serde(default)]
    rules: Vec<RawRule>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawRule {
    id: RuleId,
    name: String,
    category: JunkCategory,
    enabled: bool,
    #[serde(rename = "match")]
    target: RawMatch,
    assessment: RawAssessment,
    cleanup: RawCleanup,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawMatch {
    path: Option<String>,
    children_of: Option<String>,
    exclude: Option<Vec<String>>,
    subpath: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawAssessment {
    risk: RiskLevel,
    regenerability: Regenerability,
    reason: String,
    side_effect: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawCleanup {
    strategy: RawStrategy,
    managed_action: Option<ManagedAction>,
    requires_confirmation: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum RawStrategy {
    /// `move_to_trash` is the id rule files use when they predate the choice of disposal per
    /// run. It is read and never written.
    #[serde(alias = "move_to_trash")]
    Remove,
    /// Read only to be rejected with a message that names `remove`.
    PermanentDelete,
    Managed,
    InspectOnly,
}

impl RuleSet {
    /// Rules shipped with the binary (`rules/*.toml`).
    pub fn builtin() -> Result<RuleSet, RuleError> {
        let mut rules = Vec::new();
        for (path, text) in BUILTIN {
            parse_into(&mut rules, Path::new(path), text)?;
        }
        check_unique(rules)
    }

    /// Load every `*.toml` file in `dir`, in file-name order.
    pub fn load_dir(dir: &Path) -> Result<RuleSet, RuleError> {
        let io = |path: &Path, source| RuleError::Io {
            path: path.to_path_buf(),
            source,
        };
        let mut files = Vec::new();
        for entry in std::fs::read_dir(dir).map_err(|e| io(dir, e))? {
            let path = entry.map_err(|e| io(dir, e))?.path();
            if path.extension().is_some_and(|ext| ext == "toml") {
                files.push(path);
            }
        }
        files.sort();

        let mut rules = Vec::new();
        for path in files {
            let text = std::fs::read_to_string(&path).map_err(|e| io(&path, e))?;
            parse_into(&mut rules, &path, &text)?;
        }
        check_unique(rules)
    }

    /// Applies the user's file on top of this set: extra rules, risk overrides, ignores.
    /// Returns the new set plus human-readable warnings.
    pub fn with_user(mut self, user: &UserRules) -> Result<(RuleSet, Vec<String>), RuleError> {
        for raw in &user.rules {
            let mut rule = convert(raw.clone())?;
            rule.user_defined = true;
            self.rules.push(rule);
        }
        let mut set = check_unique(self.rules)?;
        set.ignores = self.ignores;
        set.ignores.extend(user.ignores());

        let mut warnings = Vec::new();
        for (id, risk) in user.overrides() {
            match set.rules.iter_mut().find(|rule| rule.id == id) {
                None => warnings.push(format!(
                    "{}: override for unknown rule `{id}` is ignored",
                    user::FILE_NAME
                )),
                Some(rule) if !rule.user_defined && rule.default_risk == RiskLevel::Protected => {
                    return Err(RuleError::Invalid(format!(
                        "{id}: a built-in Protected rule cannot be overridden in {}",
                        user::FILE_NAME
                    )));
                }
                Some(rule) => rule.risk = risk,
            }
        }
        Ok((set, warnings))
    }

    /// Every rule in load order, with its default and effective risk.
    pub fn list(&self) -> Vec<RuleInfo> {
        self.rules
            .iter()
            .map(|rule| RuleInfo {
                id: rule.id.clone(),
                name: rule.name.clone(),
                category: rule.category,
                default_risk: rule.default_risk,
                risk: rule.risk,
                strategy: rule.strategy,
                user_defined: rule.user_defined,
            })
            .collect()
    }
}

fn parse_into(rules: &mut Vec<Rule>, path: &Path, text: &str) -> Result<(), RuleError> {
    let file: RawFile = toml::from_str(text).map_err(|source| RuleError::Parse {
        path: path.to_path_buf(),
        source,
    })?;
    for raw in file.rules {
        rules.push(convert(raw)?);
    }
    Ok(())
}

fn convert(raw: RawRule) -> Result<Rule, RuleError> {
    let invalid = |msg: &str| RuleError::Invalid(format!("{}: {msg}", raw.id));

    let target = convert_match(raw.target).map_err(|msg| invalid(&msg))?;

    let strategy = match (raw.cleanup.strategy, raw.cleanup.managed_action) {
        (RawStrategy::Managed, Some(action)) => CleanupStrategy::ManagedOperation(action),
        (RawStrategy::Managed, None) => {
            return Err(invalid("strategy `managed` requires `managed_action`"));
        }
        (_, Some(_)) => {
            return Err(invalid(
                "`managed_action` is only valid with strategy `managed`",
            ));
        }
        (RawStrategy::Remove, None) => CleanupStrategy::Remove,
        (RawStrategy::PermanentDelete, None) => {
            return Err(invalid(
                "`permanent_delete` is not a cleanup strategy; use `remove`: whether removed \
                 items are deleted permanently or moved to the Trash is chosen when cleaning, \
                 not by the rule",
            ));
        }
        (RawStrategy::InspectOnly, None) => CleanupStrategy::InspectOnly,
    };

    Ok(Rule {
        id: raw.id,
        name: raw.name,
        category: raw.category,
        enabled: raw.enabled,
        target,
        risk: raw.assessment.risk,
        default_risk: raw.assessment.risk,
        user_defined: false,
        regenerability: raw.assessment.regenerability,
        reason: raw.assessment.reason,
        side_effect: raw.assessment.side_effect,
        strategy,
        requires_confirmation: raw.cleanup.requires_confirmation,
    })
}

fn convert_match(raw: RawMatch) -> Result<Match, String> {
    let (target, is_children_of) = match (&raw.path, &raw.children_of) {
        (Some(path), None) => (path, false),
        (None, Some(dir)) => (dir, true),
        _ => return Err("match needs exactly one of `path` or `children_of`".into()),
    };
    if !(target == "~" || target.starts_with("~/") || target.starts_with('/')) {
        return Err("match path must start with `~/` or `/`".into());
    }

    // Validated on the unexpanded form: `home` is only known at detect time.
    let mut parts = Vec::new();
    for component in Path::new(target).components() {
        match component {
            Component::RootDir => {}
            Component::Normal(name) => parts.push(name.to_string_lossy()),
            _ => return Err(format!("match path `{target}` must not contain `..`")),
        }
    }
    let in_home = target.starts_with('~');
    let forbidden = match parts.as_slice() {
        [] => true,             // `/`
        [_] if in_home => true, // home itself
        [_, top, ..] if in_home => FORBIDDEN_HOME_DIRS.iter().any(|dir| same_name(dir, top)),
        _ => false,
    };
    if forbidden {
        return Err(format!("match path `{target}` is not an allowed target"));
    }
    if is_children_of && in_home && parts.len() == 2 && same_name(&parts[1], "Library") {
        return Err("`children_of = \"~/Library\"` is too broad".into());
    }

    if !is_children_of {
        if raw.exclude.is_some() || raw.subpath.is_some() {
            return Err("`exclude` and `subpath` are only valid with `children_of`".into());
        }
        return Ok(Match::Path(target.clone()));
    }

    let exclude = raw.exclude.unwrap_or_default();
    for entry in &exclude {
        let prefix = entry.strip_suffix('*').unwrap_or(entry);
        if prefix.is_empty() || prefix.contains('*') || prefix.contains('/') {
            return Err(format!(
                "exclude entry `{entry}` must be a name, optionally ending in one `*`"
            ));
        }
    }
    if let Some(subpath) = &raw.subpath {
        let relative = Path::new(subpath)
            .components()
            .all(|component| matches!(component, Component::Normal(_)));
        if subpath.is_empty() || !relative {
            return Err(format!("subpath `{subpath}` must be relative without `..`"));
        }
    }
    Ok(Match::ChildrenOf {
        dir: target.clone(),
        exclude,
        subpath: raw.subpath,
    })
}

/// Names compared without regard to letter case: macOS volumes are case-insensitive by default.
fn same_name(a: &str, b: &str) -> bool {
    a.to_lowercase() == b.to_lowercase()
}

/// `path` with every component lowercased.
fn fold(path: &Path) -> PathBuf {
    path.components()
        .map(|component| component.as_os_str().to_string_lossy().to_lowercase())
        .collect()
}

/// `path` with symlinks resolved and on-disk spelling, as far as it exists: the deepest
/// existing ancestor is canonicalised and the remaining components are appended as written.
fn resolve(path: &Path) -> PathBuf {
    let mut rest = Vec::new();
    let mut existing = path;
    loop {
        if let Ok(real) = existing.canonicalize() {
            return rest.iter().rev().fold(real, |path, name| path.join(name));
        }
        match (existing.file_name(), existing.parent()) {
            (Some(name), Some(parent)) => {
                rest.push(name);
                existing = parent;
            }
            _ => return path.to_path_buf(),
        }
    }
}

/// True if one path is the other or contains it.
fn overlaps(a: &Path, b: &Path) -> bool {
    a.starts_with(b) || b.starts_with(a)
}

fn is_excluded(name: &str, exclude: &[String]) -> bool {
    exclude.iter().any(|entry| match entry.strip_suffix('*') {
        Some(prefix) => name.starts_with(prefix),
        None => name == entry,
    })
}

/// Higher = less destructive. Used to break ties and to protect nested candidates.
fn caution(strategy: CleanupStrategy) -> u8 {
    match strategy {
        CleanupStrategy::InspectOnly => 2,
        CleanupStrategy::ManagedOperation(_) => 1,
        CleanupStrategy::Remove => 0,
    }
}

fn check_unique(rules: Vec<Rule>) -> Result<RuleSet, RuleError> {
    let mut seen = HashSet::new();
    for rule in &rules {
        if !seen.insert(rule.id.as_str()) {
            return Err(RuleError::Invalid(format!(
                "duplicate rule id: {}",
                rule.id
            )));
        }
    }
    Ok(RuleSet {
        rules,
        ignores: Vec::new(),
    })
}

fn expand(path: &str, home: &Path) -> PathBuf {
    match path.strip_prefix("~/") {
        Some(rest) => home.join(rest),
        None => PathBuf::from(path),
    }
}

/// True if `target`, an expanded rule target or a path a rule matched, is somewhere no rule
/// may reach: `/`, `home` itself, a personal folder in `home` or anything inside one, and for
/// `children_of` also `Library` in `home`. Loading a rule applies the same list to targets
/// written with `~`; here `home` is known, so a target written as an absolute path is covered
/// too. Compared without regard to letter case, as written and as resolved on disk.
fn is_forbidden_target(target: &Path, children_of: bool, home: &Path) -> bool {
    let spellings = |path: &Path| [fold(path), fold(&resolve(path))];
    let homes = spellings(home);
    spellings(target).iter().any(|target| {
        target == Path::new("/")
            || homes.iter().any(|home| {
                target == home
                    || (children_of && *target == home.join("library"))
                    || FORBIDDEN_HOME_DIRS
                        .iter()
                        .any(|dir| target.starts_with(home.join(dir.to_lowercase())))
            })
    })
}

/// For each of `nodes`, the bytes that removing it with everything below it frees, as far as
/// the scan can tell: its allocated size without the files that keep a hard link elsewhere.
///
/// A file with several hard links is freed only when its last name goes. It counts for a
/// node when every one of its links is a name inside that node; when one of them is
/// somewhere else in the tree, or outside the scanned root (the file system's link count is
/// higher than the names the scan saw), it counts 0, wherever the tree shows its bytes. Each
/// node is judged on its own: two nodes that hold all links of a file between them both
/// count 0 for it. No node of `nodes` may be inside another one.
pub fn reclaimable_estimates(tree: &FileTree, nodes: &[NodeId]) -> Vec<u64> {
    let mut bytes: Vec<u64> = nodes
        .iter()
        .map(|&id| tree.node(id).allocated_size())
        .collect();
    if tree.hard_links.is_empty() || nodes.is_empty() {
        return bytes;
    }
    // For every node looked at so far: the position in `nodes` of the one it is inside.
    const UNKNOWN: u32 = u32::MAX;
    const OUTSIDE: u32 = u32::MAX - 1;
    let mut within = vec![UNKNOWN; tree.node_count()];
    for (position, &id) in nodes.iter().enumerate() {
        within[id as usize] = position as u32;
    }
    let mut trail = Vec::new();
    let mut holder_of = |id: NodeId| {
        trail.clear();
        let mut current = id;
        let holder = loop {
            if within[current as usize] != UNKNOWN {
                break within[current as usize];
            }
            trail.push(current);
            match tree.node(current).parent_id() {
                Some(parent) => current = parent,
                None => break OUTSIDE,
            }
        };
        for &passed in &trail {
            within[passed as usize] = holder;
        }
        holder
    };
    for file in tree.hard_links.iter() {
        // The first name carries the file's bytes; they are in that node's total only.
        let carrier = file.names[0];
        let holder = holder_of(carrier);
        if holder == OUTSIDE {
            continue;
        }
        let inside = file.names.iter().filter(|&&name| holder_of(name) == holder);
        if (inside.count() as u64) < file.link_count {
            let shared = tree.node(carrier).allocated_size();
            bytes[holder as usize] = bytes[holder as usize].saturating_sub(shared);
        }
    }
    bytes
}

/// Apply `rules` to `tree`. `~` in rule paths expands to `home`.
/// Returns at most one candidate per node, never a candidate nested in another,
/// sorted by estimated bytes descending. Candidates touching a user-ignored path are dropped.
/// A candidate's `estimated_reclaimable_bytes` comes from [`reclaimable_estimates`].
/// A rule whose target is a forbidden location (`is_forbidden_target`) yields nothing, and no
/// rule yields a candidate at such a location.
pub fn detect(tree: &FileTree, rules: &RuleSet, home: &Path) -> Vec<JunkCandidate> {
    // Every rule that hit each node, in rule order.
    let mut hits: BTreeMap<NodeId, Vec<&Rule>> = BTreeMap::new();
    for rule in rules.rules.iter().filter(|rule| rule.enabled) {
        match &rule.target {
            Match::Path(path) => {
                let path = expand(path, home);
                if is_forbidden_target(&path, false, home) {
                    continue;
                }
                if let Some(id) = tree.find(&path) {
                    hits.entry(id).or_default().push(rule);
                }
            }
            Match::ChildrenOf {
                dir,
                exclude,
                subpath,
            } => {
                let dir = expand(dir, home);
                if is_forbidden_target(&dir, true, home) {
                    continue;
                }
                let Some(dir) = tree.find(&dir) else {
                    continue;
                };
                for child in tree.children(dir) {
                    if is_excluded(&tree.node(child).name().to_string_lossy(), exclude) {
                        continue;
                    }
                    let target = match subpath {
                        Some(subpath) => tree.find(&tree.path_of(child).join(subpath)),
                        None => Some(child),
                    };
                    if let Some(id) = target
                        && !is_forbidden_target(&tree.path_of(id), false, home)
                    {
                        hits.entry(id).or_default().push(rule);
                    }
                }
            }
        }
    }

    // Same node: the most conservative rule wins; on equal risk the least destructive
    // strategy, then load order. All reasons are kept.
    let mut by_node: BTreeMap<NodeId, JunkCandidate> = BTreeMap::new();
    for (id, matched) in hits {
        let mut winner = matched[0];
        for &rule in &matched[1..] {
            if (rule.risk, caution(rule.strategy)) > (winner.risk, caution(winner.strategy)) {
                winner = rule;
            }
        }
        let mut reasons: Vec<String> = matched.iter().map(|rule| rule.reason.clone()).collect();
        if winner.risk != winner.default_risk {
            reasons.push(format!(
                "Risk set to {:?} in {}",
                winner.risk,
                user::FILE_NAME
            ));
        }
        by_node.insert(
            id,
            JunkCandidate {
                node_id: id,
                path: tree.path_of(id),
                rule_id: winner.id.clone(),
                rule_name: winner.name.clone(),
                category: winner.category,
                risk: winner.risk,
                reasons,
                side_effect: winner.side_effect.clone(),
                regenerability: winner.regenerability,
                // Filled in below, once it is known which candidates stay.
                estimated_reclaimable_bytes: None,
                size_on_disk_bytes: tree.node(id).allocated_size(),
                cleanup_strategy: winner.strategy,
            },
        );
    }

    let ancestors = |id: NodeId| {
        std::iter::successors(tree.node(id).parent_id(), |&parent| {
            tree.node(parent).parent_id()
        })
    };

    // A nested candidate that is riskier than its ancestor, or that must not be trashed
    // while the ancestor would be, survives and removes that ancestor.
    let mut dropped: HashSet<NodeId> = HashSet::new();
    for (&id, candidate) in &by_node {
        dropped.extend(ancestors(id).filter(|ancestor| {
            by_node.get(ancestor).is_some_and(|outer| {
                candidate.risk > outer.risk
                    || (caution(candidate.cleanup_strategy) > 0
                        && caution(outer.cleanup_strategy) == 0)
            })
        }));
    }
    by_node.retain(|id, _| !dropped.contains(id));

    // Otherwise the ancestor wins and its descendants are dropped (no double counting).
    let nested: Vec<NodeId> = by_node
        .keys()
        .copied()
        .filter(|&id| ancestors(id).any(|ancestor| by_node.contains_key(&ancestor)))
        .collect();
    for id in nested {
        by_node.remove(&id);
    }

    let mut candidates: Vec<JunkCandidate> = by_node.into_values().collect();
    // User ignores: the path itself, anything inside it, and any ancestor
    // (cleaning the ancestor would take the ignored path with it). Compared without
    // regard to letter case, both as written and as resolved on disk, so another
    // spelling of the same location is ignored too.
    if !rules.ignores.is_empty() {
        let spellings = |path: &Path| [fold(path), fold(&resolve(path))];
        let ignored: Vec<PathBuf> = rules
            .ignores
            .iter()
            .flat_map(|path| spellings(&expand(path, home)))
            .collect();
        candidates.retain(|c| {
            let [written, resolved] = spellings(&c.path);
            !ignored
                .iter()
                .any(|ignored| overlaps(&written, ignored) || overlaps(&resolved, ignored))
        });
    }
    let kept: Vec<NodeId> = candidates.iter().map(|c| c.node_id).collect();
    for (candidate, bytes) in candidates
        .iter_mut()
        .zip(reclaimable_estimates(tree, &kept))
    {
        candidate.estimated_reclaimable_bytes = Some(bytes);
    }
    candidates.sort_by(|a, b| {
        b.estimated_reclaimable_bytes
            .cmp(&a.estimated_reclaimable_bytes)
            .then_with(|| a.path.cmp(&b.path))
    });
    candidates
}
