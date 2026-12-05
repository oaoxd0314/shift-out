//! The user's rules file (`rules.local.toml`) as the desktop uses it: read before every
//! detection, fail closed, edited from Settings and the Junk Inspector. No UI types.

use std::path::{Path, PathBuf};

use shift_out_core::detector::{self, RuleInfo, RuleSet, UserRules};
use shift_out_core::model::{FileTree, JunkCandidate, RiskLevel};

/// The options of the risk selector in Settings. `None` is "Default": no override.
pub const RISK_CHOICES: [Option<RiskLevel>; 5] = [
    None,
    Some(RiskLevel::Low),
    Some(RiskLevel::Medium),
    Some(RiskLevel::High),
    Some(RiskLevel::Protected),
];

/// One change to the user's rules file.
#[derive(Debug, Clone, PartialEq)]
pub enum Edit {
    /// A selector choice: `None` removes the override, a level sets it.
    Risk {
        rule_id: String,
        choice: Option<RiskLevel>,
    },
    /// A path as `ignore_form` writes it.
    AddIgnore(String),
    RemoveIgnore(String),
}

/// How a path is written in the ignore list: `~/...` under `home`, absolute otherwise.
pub fn ignore_form(path: &Path, home: &Path) -> String {
    match path.strip_prefix(home) {
        Ok(rest) if !rest.as_os_str().is_empty() => format!("~/{}", rest.display()),
        _ => path.display().to_string(),
    }
}

/// The built-in rules with the user's file applied, or the reason they could not be built.
#[derive(Debug, Clone)]
pub struct Rules {
    pub path: PathBuf,
    /// The file's contents as last read or saved. Edits start from here.
    user: UserRules,
    /// `None` while `error` is set: there is no rule set to fall back to.
    set: Option<RuleSet>,
    /// Why the rules are unusable. While set, nothing is detected and nothing can be cleaned.
    pub error: Option<String>,
    /// Problems in the file that do not block anything.
    pub warnings: Vec<String>,
}

fn build(user: &UserRules) -> Result<(RuleSet, Vec<String>), String> {
    RuleSet::builtin()
        .and_then(|set| set.with_user(user))
        .map_err(|err| err.to_string())
}

impl Rules {
    /// The only way the desktop gets a rule set. A missing file is an empty one; a file that
    /// cannot be read, parsed or applied gives the blocked state, never the built-in rules.
    pub fn load(path: PathBuf) -> Rules {
        let loaded = UserRules::load(&path)
            .map_err(|err| err.to_string())
            .and_then(|user| build(&user).map(|(set, warnings)| (user, set, warnings)));
        match loaded {
            Ok((user, set, warnings)) => Rules {
                path,
                user,
                set: Some(set),
                error: None,
                warnings,
            },
            Err(error) => Rules {
                path,
                user: UserRules::default(),
                set: None,
                error: Some(error),
                warnings: Vec::new(),
            },
        }
    }

    /// No candidates while the rules are blocked.
    pub fn detect(&self, tree: &FileTree, home: &Path) -> Vec<JunkCandidate> {
        match &self.set {
            Some(set) => detector::detect(tree, set, home),
            None => Vec::new(),
        }
    }

    /// Every rule with its default and effective risk. Empty while the rules are blocked.
    pub fn list(&self) -> Vec<RuleInfo> {
        self.set.as_ref().map(RuleSet::list).unwrap_or_default()
    }

    pub fn overrides(&self) -> Vec<(String, RiskLevel)> {
        self.user.overrides()
    }

    pub fn ignores(&self) -> Vec<String> {
        self.user.ignores()
    }

    /// Applies `edit` and saves the file. On any error nothing changes, here or on disk.
    /// Refused while the file is broken: saving would replace what the user wrote by hand.
    pub fn apply(&mut self, edit: &Edit) -> Result<(), String> {
        if let Some(error) = &self.error {
            return Err(format!(
                "Fix the rules file and press Reload before changing it here: {error}"
            ));
        }
        let mut user = self.user.clone();
        match edit {
            Edit::Risk {
                rule_id,
                choice: Some(risk),
            } => user.set_risk(rule_id, *risk),
            Edit::Risk {
                rule_id,
                choice: None,
            } => {
                user.clear_risk(rule_id);
            }
            Edit::AddIgnore(path) => user.add_ignore(path).map_err(|err| err.to_string())?,
            Edit::RemoveIgnore(path) => {
                user.remove_ignore(path);
            }
        }
        // Built before saving, so a file this app could not load back is never written.
        let (set, warnings) = build(&user)?;
        user.save(&self.path)
            .map_err(|err| format!("Could not save the rules file: {err}"))?;
        (self.user, self.set, self.warnings) = (user, Some(set), warnings);
        Ok(())
    }

    /// Writes the file if it does not exist, so there is something to reveal and edit.
    pub fn ensure_file(&self) -> Result<(), String> {
        if self.path.exists() {
            return Ok(());
        }
        self.user
            .save(&self.path)
            .map_err(|err| format!("Could not create the rules file: {err}"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use tempfile::TempDir;

    fn risk_of(rules: &Rules, id: &str) -> RiskLevel {
        let list = rules.list();
        list.iter().find(|rule| rule.id == id).unwrap().risk
    }

    #[test]
    fn missing_file_is_the_built_in_rules() {
        let dir = TempDir::new().unwrap();
        let rules = Rules::load(dir.path().join("rules.local.toml"));

        assert_eq!(rules.error, None);
        assert!(rules.warnings.is_empty());
        assert!(!rules.list().is_empty());
        assert!(
            rules
                .list()
                .iter()
                .all(|rule| rule.risk == rule.default_risk)
        );
        assert!(!rules.path.exists(), "loading never creates the file");
    }

    #[test]
    fn selector_choice_sets_and_default_clears_the_override() {
        let dir = TempDir::new().unwrap();
        let mut rules = Rules::load(dir.path().join("rules.local.toml"));
        let default = risk_of(&rules, "app-caches");
        let choose = |rules: &mut Rules, choice| {
            rules.apply(&Edit::Risk {
                rule_id: "app-caches".into(),
                choice,
            })
        };

        choose(&mut rules, RISK_CHOICES[3]).unwrap();
        assert_eq!(rules.overrides(), [("app-caches".into(), RiskLevel::High)]);
        assert_eq!(risk_of(&rules, "app-caches"), RiskLevel::High);
        let saved = UserRules::load(&rules.path).unwrap();
        assert_eq!(saved.overrides(), rules.overrides());

        // "Default" is the first option and removes the override instead of setting a level.
        assert_eq!(RISK_CHOICES[0], None);
        choose(&mut rules, RISK_CHOICES[0]).unwrap();
        assert!(rules.overrides().is_empty());
        assert_eq!(risk_of(&rules, "app-caches"), default);
        assert!(UserRules::load(&rules.path).unwrap().is_empty());
    }

    #[test]
    fn ignore_is_written_home_relative_under_home_and_absolute_otherwise() {
        let home = Path::new("/Users/someone");
        assert_eq!(
            ignore_form(&home.join("Library/Caches/JetBrains"), home),
            "~/Library/Caches/JetBrains"
        );
        assert_eq!(
            ignore_form(Path::new("/Library/Logs/x"), home),
            "/Library/Logs/x"
        );
        assert_eq!(
            ignore_form(Path::new("/Users/someone-else/x"), home),
            "/Users/someone-else/x"
        );
        assert_eq!(ignore_form(home, home), "/Users/someone");

        // Both forms are accepted by the file.
        let dir = TempDir::new().unwrap();
        let mut rules = Rules::load(dir.path().join("rules.local.toml"));
        for path in ["~/Library/Caches/JetBrains", "/Library/Logs/x"] {
            rules.apply(&Edit::AddIgnore(path.into())).unwrap();
        }
        assert_eq!(
            UserRules::load(&rules.path).unwrap().ignores(),
            ["~/Library/Caches/JetBrains", "/Library/Logs/x"]
        );
        rules
            .apply(&Edit::RemoveIgnore("/Library/Logs/x".into()))
            .unwrap();
        assert_eq!(rules.ignores(), ["~/Library/Caches/JetBrains"]);
    }

    #[test]
    fn rejected_edits_change_nothing() {
        let dir = TempDir::new().unwrap();
        let mut rules = Rules::load(dir.path().join("rules.local.toml"));

        // An override the rule set refuses is never saved.
        let protected = Edit::Risk {
            rule_id: "vm-swap-sleepimage".into(),
            choice: Some(RiskLevel::Low),
        };
        assert!(rules.apply(&protected).is_err());
        assert!(
            rules
                .apply(&Edit::AddIgnore("relative/path".into()))
                .is_err()
        );
        assert!(rules.overrides().is_empty() && rules.ignores().is_empty());
        assert_eq!(rules.error, None);
        assert!(!rules.path.exists());
    }

    #[test]
    fn a_broken_file_is_not_overwritten_by_an_edit() {
        let dir = TempDir::new().unwrap();
        let path = dir.path().join("rules.local.toml");
        fs::write(&path, "[[ignore]\npath = ").unwrap();
        let mut rules = Rules::load(path.clone());

        assert!(rules.error.is_some());
        assert!(rules.list().is_empty());
        assert!(rules.apply(&Edit::AddIgnore("~/x".into())).is_err());
        assert!(rules.ensure_file().is_ok());
        assert_eq!(fs::read_to_string(&path).unwrap(), "[[ignore]\npath = ");
    }

    #[test]
    fn ensure_file_creates_a_loadable_file_only_when_missing() {
        let dir = TempDir::new().unwrap();
        let path = dir.path().join("nested/rules.local.toml");
        let rules = Rules::load(path.clone());

        rules.ensure_file().unwrap();
        assert!(path.exists());
        assert_eq!(Rules::load(path.clone()).error, None);

        fs::write(&path, "[[ignore]]\npath = \"~/kept\"\n").unwrap();
        rules.ensure_file().unwrap();
        assert_eq!(Rules::load(path).ignores(), ["~/kept"]);
    }
}
