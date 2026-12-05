//! The user's own rules file (`rules.local.toml`): risk overrides, ignored paths, extra rules.
//! See `spec/junk-detection.md`.

use std::collections::HashSet;
use std::path::{Component, Path, PathBuf};

use serde::{Deserialize, Serialize};

use super::{RawRule, RuleError, check_unique, convert};
use crate::model::RiskLevel;

pub(super) const FILE_NAME: &str = "rules.local.toml";

/// Contents of the user's rules file. Unknown keys are rejected, so nothing can carry a command.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UserRules {
    #[serde(default, rename = "override", skip_serializing_if = "Vec::is_empty")]
    overrides: Vec<RiskOverride>,
    #[serde(default, rename = "ignore", skip_serializing_if = "Vec::is_empty")]
    ignores: Vec<Ignore>,
    /// Kept in the on-disk form so `save` writes back what was loaded.
    #[serde(default, rename = "rule", skip_serializing_if = "Vec::is_empty")]
    pub(super) rules: Vec<RawRule>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct RiskOverride {
    rule: String,
    risk: RiskLevel,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Ignore {
    path: String,
}

impl UserRules {
    pub fn default_path(home: &Path) -> PathBuf {
        home.join("Library/Application Support/shift-out")
            .join(FILE_NAME)
    }

    /// A missing file is an empty `UserRules`. Anything unreadable or invalid is an error.
    pub fn load(path: &Path) -> Result<UserRules, RuleError> {
        let text = match std::fs::read_to_string(path) {
            Ok(text) => text,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(UserRules::default()),
            Err(source) => {
                return Err(RuleError::Io {
                    path: path.to_path_buf(),
                    source,
                });
            }
        };
        let user: UserRules = toml::from_str(&text).map_err(|source| RuleError::Parse {
            path: path.to_path_buf(),
            source,
        })?;

        let mut seen = HashSet::new();
        for entry in &user.overrides {
            if !seen.insert(entry.rule.as_str()) {
                return Err(RuleError::Invalid(format!(
                    "{}: more than one override",
                    entry.rule
                )));
            }
        }
        for ignore in &user.ignores {
            check_ignore(&ignore.path)?;
        }
        let rules = user.rules.iter().cloned().map(convert);
        check_unique(rules.collect::<Result<_, _>>()?)?;
        Ok(user)
    }

    /// Writes the file atomically (temp file + rename), creating the parent directory.
    pub fn save(&self, path: &Path) -> Result<(), RuleError> {
        let text = toml::to_string(self).map_err(|e| RuleError::Invalid(e.to_string()))?;
        let mut tmp = path.as_os_str().to_owned();
        tmp.push(".tmp");
        let tmp = PathBuf::from(tmp);
        let write = || {
            if let Some(parent) = path.parent() {
                std::fs::create_dir_all(parent)?;
            }
            std::fs::write(&tmp, &text)?;
            std::fs::rename(&tmp, path)
        };
        write().map_err(|source| RuleError::Io {
            path: path.to_path_buf(),
            source,
        })
    }

    pub fn is_empty(&self) -> bool {
        self.overrides.is_empty() && self.ignores.is_empty() && self.rules.is_empty()
    }

    pub fn overrides(&self) -> Vec<(String, RiskLevel)> {
        self.overrides
            .iter()
            .map(|entry| (entry.rule.clone(), entry.risk))
            .collect()
    }

    /// Ignored paths as written; `~` is not expanded.
    pub fn ignores(&self) -> Vec<String> {
        self.ignores.iter().map(|i| i.path.clone()).collect()
    }

    /// Replaces an existing override for `rule_id`.
    pub fn set_risk(&mut self, rule_id: &str, risk: RiskLevel) {
        match self.overrides.iter_mut().find(|e| e.rule == rule_id) {
            Some(entry) => entry.risk = risk,
            None => self.overrides.push(RiskOverride {
                rule: rule_id.to_string(),
                risk,
            }),
        }
    }

    /// True if an override was removed.
    pub fn clear_risk(&mut self, rule_id: &str) -> bool {
        let before = self.overrides.len();
        self.overrides.retain(|entry| entry.rule != rule_id);
        self.overrides.len() != before
    }

    /// `path` must be absolute or start with `~/` and contain no `..`.
    /// Adding a path that is already listed changes nothing.
    pub fn add_ignore(&mut self, path: &str) -> Result<(), RuleError> {
        check_ignore(path)?;
        if !self.ignores.iter().any(|i| i.path == path) {
            self.ignores.push(Ignore {
                path: path.to_string(),
            });
        }
        Ok(())
    }

    /// True if an entry was removed.
    pub fn remove_ignore(&mut self, path: &str) -> bool {
        let before = self.ignores.len();
        self.ignores.retain(|i| i.path != path);
        self.ignores.len() != before
    }
}

fn check_ignore(path: &str) -> Result<(), RuleError> {
    let rooted = path.starts_with("~/") || path.starts_with('/');
    let has_parent = Path::new(path)
        .components()
        .any(|component| component == Component::ParentDir);
    if !rooted || has_parent {
        return Err(RuleError::Invalid(format!(
            "ignore path `{path}` must be absolute or start with `~/`, without `..`"
        )));
    }
    Ok(())
}
