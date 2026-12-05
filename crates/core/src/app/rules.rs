//! The effective rules: the built-in rules with the user's file (`rules.local.toml`) applied.
//! Loaded fail closed and edited validate-then-save, the same way for both clients.

use std::path::{Component, Path, PathBuf};

use crate::detector::{self, RuleError, RuleInfo, RuleSet, UserRules};
use crate::model::{FileTree, JunkCandidate, RiskLevel};

/// The built-in rules with the user's file applied, or the reason they could not be built.
#[derive(Debug, Clone)]
pub struct Rules {
    path: PathBuf,
    /// The file's contents as last read or saved. Edits start from here.
    user: UserRules,
    /// `None` while `error` is set: there is no rule set to fall back to.
    set: Option<RuleSet>,
    error: Option<String>,
    warnings: Vec<String>,
}

/// One change to the user's rules file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RuleEdit {
    SetRisk {
        rule: String,
        risk: RiskLevel,
    },
    /// Removes the override of `rule`.
    ClearRisk {
        rule: String,
    },
    /// `path` as [`ignore_form`] writes it.
    Ignore {
        path: String,
    },
    /// `path` exactly as it is listed.
    Unignore {
        path: String,
    },
}

/// What an accepted edit did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EditOutcome {
    RiskSet {
        rule: String,
        /// Effective risk before the edit.
        from: RiskLevel,
        to: RiskLevel,
        default: RiskLevel,
    },
    RiskCleared {
        rule: String,
        /// The risk now in effect; `None` when the override named a rule that does not exist.
        default: Option<RiskLevel>,
    },
    Ignored {
        path: String,
    },
    Unignored {
        path: String,
    },
    /// There was nothing to change (no such override, path already or not listed). The file
    /// was not written.
    Unchanged,
}

/// Why an edit was refused. The file on disk is untouched in every case.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum RuleEditError {
    /// The file is broken; saving would replace what the user wrote by hand.
    #[error("the rules file must be fixed before it can be changed: {0}")]
    Blocked(String),
    #[error("unknown rule id `{0}`")]
    UnknownRule(String),
    #[error("`{0}` is a Protected rule; its risk cannot be changed")]
    ProtectedRule(String),
    /// The edited file would not load.
    #[error("{0}")]
    Rejected(String),
    #[error("could not save the rules file: {0}")]
    Save(String),
}

/// A path that cannot be put on the ignore list.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum IgnorePathError {
    #[error("{}: an ignore path cannot contain `..`", .0.display())]
    ParentDir(PathBuf),
    #[error("{}: not valid UTF-8", .0.display())]
    NotUtf8(PathBuf),
}

/// How a path is written in the ignore list: `~/...` under `home`, absolute otherwise.
/// A relative path is resolved against `cwd`; `~/...` is read as under `home`; `.` components
/// and trailing slashes are dropped; `..` is rejected. `home` itself stays absolute.
pub fn ignore_form(path: &Path, home: &Path, cwd: &Path) -> Result<String, IgnorePathError> {
    let full = match path.strip_prefix("~") {
        Ok(rest) => home.join(rest),
        // Joining an absolute path replaces `cwd`.
        Err(_) => cwd.join(path),
    };
    if full.components().any(|part| part == Component::ParentDir) {
        return Err(IgnorePathError::ParentDir(path.to_path_buf()));
    }
    // Drops `.` components and trailing slashes.
    let full: PathBuf = full.components().collect();
    let written = match full.strip_prefix(home) {
        Ok(rest) if !rest.as_os_str().is_empty() => Path::new("~").join(rest),
        _ => full,
    };
    match written.to_str() {
        Some(text) => Ok(text.to_string()),
        None => Err(IgnorePathError::NotUtf8(path.to_path_buf())),
    }
}

fn build(user: &UserRules, path: &Path) -> Result<(RuleSet, Vec<String>), String> {
    let set = RuleSet::builtin().map_err(|err| err.to_string())?;
    set.with_user(user).map_err(|err| named(path, err))
}

/// Every message about the user's file names the file.
fn named(path: &Path, err: RuleError) -> String {
    match err {
        // The other variants already start with the path.
        RuleError::Invalid(_) => format!("user rules file {}: {err}", path.display()),
        _ => format!("user rules file {err}"),
    }
}

impl Rules {
    /// The only way a client gets a rule set. A missing file is an empty one; a file that
    /// cannot be read, parsed or applied gives the blocked state, never the built-in rules.
    pub fn load(path: &Path) -> Rules {
        let loaded = UserRules::load(path)
            .map_err(|err| named(path, err))
            .and_then(|user| build(&user, path).map(|(set, warnings)| (user, set, warnings)));
        let path = path.to_path_buf();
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

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Why the rules are unusable. While set, nothing is detected and nothing may be cleaned.
    pub fn blocked(&self) -> Option<&str> {
        self.error.as_deref()
    }

    /// Problems in the file that do not block anything.
    pub fn warnings(&self) -> &[String] {
        &self.warnings
    }

    /// `None` while blocked.
    pub fn rule_set(&self) -> Option<&RuleSet> {
        self.set.as_ref()
    }

    /// Every rule with its default and effective risk. Empty while blocked.
    pub fn list(&self) -> Vec<RuleInfo> {
        self.set.as_ref().map(RuleSet::list).unwrap_or_default()
    }

    /// The risk overrides in the user's file. Empty while blocked.
    pub fn overrides(&self) -> Vec<(String, RiskLevel)> {
        self.user.overrides()
    }

    /// The ignored paths as written in the user's file. Empty while blocked.
    pub fn ignores(&self) -> Vec<String> {
        self.user.ignores()
    }

    /// True when the user's file changes nothing: no risk override, no ignored path and no
    /// rule of its own (a missing file, or an empty one). Also true while blocked, when the
    /// file's contents are not in effect.
    pub fn user_is_empty(&self) -> bool {
        self.user.is_empty()
    }

    /// No candidates while blocked.
    pub fn detect(&self, tree: &FileTree, home: &Path) -> Vec<JunkCandidate> {
        match &self.set {
            Some(set) => detector::detect(tree, set, home),
            None => Vec::new(),
        }
    }

    /// Applies `edit`, checks that the result loads, then saves it. On an error nothing
    /// changes, here or on disk.
    pub fn apply(&mut self, edit: &RuleEdit) -> Result<EditOutcome, RuleEditError> {
        let Some(set) = &self.set else {
            return Err(RuleEditError::Blocked(
                self.error.clone().unwrap_or_default(),
            ));
        };
        let rule_of = |id: &str| set.rules.iter().find(|rule| rule.id == id);
        let mut user = self.user.clone();
        let outcome = match edit {
            RuleEdit::SetRisk { rule, risk } => {
                let found =
                    rule_of(rule).ok_or_else(|| RuleEditError::UnknownRule(rule.clone()))?;
                if found.default_risk == RiskLevel::Protected {
                    return Err(RuleEditError::ProtectedRule(rule.clone()));
                }
                user.set_risk(rule, *risk);
                EditOutcome::RiskSet {
                    rule: rule.clone(),
                    from: found.risk,
                    to: *risk,
                    default: found.default_risk,
                }
            }
            RuleEdit::ClearRisk { rule } => {
                if !user.clear_risk(rule) {
                    return Ok(EditOutcome::Unchanged);
                }
                EditOutcome::RiskCleared {
                    rule: rule.clone(),
                    default: rule_of(rule).map(|found| found.default_risk),
                }
            }
            RuleEdit::Ignore { path } => {
                if user.ignores().contains(path) {
                    return Ok(EditOutcome::Unchanged);
                }
                user.add_ignore(path)
                    .map_err(|err| RuleEditError::Rejected(err.to_string()))?;
                EditOutcome::Ignored { path: path.clone() }
            }
            RuleEdit::Unignore { path } => {
                if !user.remove_ignore(path) {
                    return Ok(EditOutcome::Unchanged);
                }
                EditOutcome::Unignored { path: path.clone() }
            }
        };
        // Built before saving, so a file that would not load back is never written.
        let (set, warnings) = build(&user, &self.path).map_err(RuleEditError::Rejected)?;
        user.save(&self.path)
            .map_err(|err| RuleEditError::Save(err.to_string()))?;
        (self.user, self.set, self.warnings) = (user, Some(set), warnings);
        Ok(outcome)
    }

    /// Writes the file if it does not exist, so there is something to reveal and edit.
    /// Never touches an existing file.
    pub fn ensure_file(&self) -> Result<(), RuleEditError> {
        if self.path.exists() {
            return Ok(());
        }
        self.user
            .save(&self.path)
            .map_err(|err| RuleEditError::Save(err.to_string()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::sync::atomic::AtomicBool;

    use tempfile::TempDir;

    use crate::scanner::{self, ScanOptions};

    use RiskLevel::{High, Low, Protected};

    const CACHE_A: &str = "Library/Caches/com.example.a";
    const CACHE_B: &str = "Library/Caches/com.example.b";
    const RAISE_A_IGNORE_B: &str = "[[override]]\nrule = \"app-caches\"\nrisk = \"high\"\n\n[[ignore]]\npath = \"~/Library/Caches/com.example.b\"\n";
    const MALFORMED: &str = "[[ignore]\npath = ";
    const PROTECTED_OVERRIDE: &str =
        "[[override]]\nrule = \"vm-swap-sleepimage\"\nrisk = \"low\"\n";

    /// A fake home with two app caches, scanned, and a rules file path beside it.
    struct Env {
        home: TempDir,
        side: TempDir,
        tree: FileTree,
    }

    impl Env {
        fn new() -> Env {
            let home = TempDir::new().unwrap();
            for dir in [CACHE_A, CACHE_B] {
                fs::create_dir_all(home.path().join(dir)).unwrap();
                fs::write(home.path().join(dir).join("data.bin"), vec![7u8; 4096]).unwrap();
            }
            let tree = scanner::scan(
                home.path(),
                &ScanOptions::default(),
                &AtomicBool::new(false),
                &mut |_| {},
            )
            .tree;
            Env {
                home,
                side: TempDir::new().unwrap(),
                tree,
            }
        }

        fn file(&self) -> PathBuf {
            self.side.path().join("rules.local.toml")
        }

        fn rules_with(&self, text: &str) -> Rules {
            fs::write(self.file(), text).unwrap();
            Rules::load(&self.file())
        }

        fn detected(&self, rules: &Rules) -> Vec<(String, RiskLevel)> {
            let mut found: Vec<(String, RiskLevel)> = rules
                .detect(&self.tree, self.home.path())
                .into_iter()
                .map(|c| {
                    let rel = c.path.strip_prefix(self.home.path()).unwrap();
                    (rel.display().to_string(), c.risk)
                })
                .collect();
            found.sort();
            found
        }
    }

    fn risk_of(rules: &Rules, id: &str) -> RiskLevel {
        let list = rules.list();
        list.iter().find(|rule| rule.id == id).unwrap().risk
    }

    fn set_risk(rule: &str, risk: RiskLevel) -> RuleEdit {
        RuleEdit::SetRisk {
            rule: rule.into(),
            risk,
        }
    }

    fn ignore(path: &str) -> RuleEdit {
        RuleEdit::Ignore { path: path.into() }
    }

    #[test]
    fn missing_file_is_the_built_in_rules() {
        let env = Env::new();
        let rules = Rules::load(&env.file());

        assert_eq!(rules.blocked(), None);
        assert!(rules.warnings().is_empty());
        assert_eq!(rules.path(), env.file());
        assert!(!rules.list().is_empty());
        assert_eq!(rules.list(), rules.rule_set().unwrap().list());
        assert!(
            rules
                .list()
                .iter()
                .all(|rule| rule.risk == rule.default_risk)
        );
        assert_eq!(env.detected(&rules).len(), 2);
        assert!(!env.file().exists(), "loading never creates the file");
    }

    #[test]
    fn user_file_can_raise_a_rule_and_ignore_a_path() {
        let env = Env::new();
        let builtin = env.detected(&Rules::load(&env.file()));
        assert_eq!(builtin.len(), 2);
        assert!(builtin.iter().all(|(_, risk)| *risk != High));

        let rules = env.rules_with(RAISE_A_IGNORE_B);
        assert_eq!(rules.blocked(), None);
        assert_eq!(env.detected(&rules), [(CACHE_A.to_string(), High)]);
        assert_eq!(rules.overrides(), [("app-caches".to_string(), High)]);
        assert_eq!(rules.ignores(), ["~/Library/Caches/com.example.b"]);
    }

    #[test]
    fn user_is_empty_until_the_file_changes_something() {
        let env = Env::new();
        // No file, an empty file, a file of comments.
        assert!(Rules::load(&env.file()).user_is_empty());
        assert!(env.rules_with("").user_is_empty());
        assert!(env.rules_with("# nothing yet\n").user_is_empty());

        // Each of the three kinds of entry on its own makes it non-empty.
        let custom = "[[rule]]\nid = \"my-tool\"\nname = \"My Tool\"\ncategory = \"cache\"\n\
             enabled = true\n\n[rule.match]\npath = \"~/.mytool\"\n\n[rule.assessment]\n\
             risk = \"low\"\nregenerability = \"regenerable\"\nreason = \"Mine\"\n\
             side_effect = \"None\"\n\n[rule.cleanup]\nstrategy = \"move_to_trash\"\n\
             requires_confirmation = true\n";
        for text in [
            "[[override]]\nrule = \"app-caches\"\nrisk = \"high\"\n",
            "[[ignore]]\npath = \"~/Library/Caches/com.example.b\"\n",
            custom,
        ] {
            let rules = env.rules_with(text);
            assert_eq!(rules.blocked(), None, "{text}");
            assert!(!rules.user_is_empty(), "{text}");
        }

        // An edit makes it non-empty, and undoing the edit makes it empty again.
        let mut rules = env.rules_with("");
        rules
            .apply(&ignore("~/Library/Caches/com.example.a"))
            .unwrap();
        assert!(!rules.user_is_empty());
        rules
            .apply(&RuleEdit::Unignore {
                path: "~/Library/Caches/com.example.a".into(),
            })
            .unwrap();
        assert!(rules.user_is_empty());

        // Blocked: the file's contents are not in effect.
        assert!(env.rules_with(MALFORMED).user_is_empty());
    }

    #[test]
    fn malformed_file_fails_closed() {
        let env = Env::new();
        let rules = env.rules_with(MALFORMED);

        let error = rules.blocked().expect("a malformed file blocks the rules");
        assert!(error.contains("rules.local.toml"), "{error}");
        assert!(rules.rule_set().is_none());
        assert!(rules.list().is_empty());
        assert!(env.detected(&rules).is_empty());
    }

    #[test]
    fn override_on_a_protected_built_in_fails_closed() {
        let env = Env::new();
        let rules = env.rules_with(PROTECTED_OVERRIDE);

        let error = rules
            .blocked()
            .expect("a rejected override blocks the rules");
        assert!(error.contains("vm-swap-sleepimage"), "{error}");
        assert!(error.contains("rules.local.toml"), "{error}");
        assert!(rules.rule_set().is_none());
        assert!(env.detected(&rules).is_empty());
    }

    #[test]
    fn override_for_an_unknown_rule_warns_and_still_detects() {
        let env = Env::new();
        let rules = env.rules_with("[[override]]\nrule = \"no-such-rule\"\nrisk = \"high\"\n");

        assert_eq!(rules.blocked(), None);
        assert_eq!(rules.warnings().len(), 1);
        assert!(rules.warnings()[0].contains("no-such-rule"));
        assert_eq!(env.detected(&rules).len(), 2);
    }

    #[test]
    fn set_risk_saves_and_clear_risk_removes_the_override() {
        let env = Env::new();
        let mut rules = Rules::load(&env.file());
        let default = risk_of(&rules, "app-caches");

        assert_eq!(
            rules.apply(&set_risk("app-caches", High)),
            Ok(EditOutcome::RiskSet {
                rule: "app-caches".into(),
                from: default,
                to: High,
                default,
            })
        );
        assert_eq!(rules.overrides(), [("app-caches".into(), High)]);
        assert_eq!(risk_of(&rules, "app-caches"), High);
        // Saved, and what a fresh load sees is what is in memory.
        let reloaded = Rules::load(&env.file());
        assert_eq!(reloaded.overrides(), rules.overrides());
        assert_eq!(reloaded.list(), rules.list());
        assert!(env.detected(&rules).iter().all(|(_, risk)| *risk == High));

        // A rule may be made Protected, and changed again afterwards.
        assert!(rules.apply(&set_risk("app-caches", Protected)).is_ok());
        assert_eq!(risk_of(&rules, "app-caches"), Protected);

        let clear = RuleEdit::ClearRisk {
            rule: "app-caches".into(),
        };
        assert_eq!(
            rules.apply(&clear),
            Ok(EditOutcome::RiskCleared {
                rule: "app-caches".into(),
                default: Some(default),
            })
        );
        assert!(rules.overrides().is_empty());
        assert_eq!(risk_of(&rules, "app-caches"), default);
        assert!(UserRules::load(&env.file()).unwrap().is_empty());

        // Nothing left to clear: the file is not written again.
        fs::remove_file(env.file()).unwrap();
        assert_eq!(rules.apply(&clear), Ok(EditOutcome::Unchanged));
        assert!(!env.file().exists());
    }

    #[test]
    fn ignore_and_unignore_edit_the_list() {
        let env = Env::new();
        let mut rules = Rules::load(&env.file());
        let stored = ignore_form(
            &env.home.path().join(CACHE_B),
            env.home.path(),
            Path::new("/"),
        )
        .unwrap();
        assert_eq!(stored, "~/Library/Caches/com.example.b");

        assert_eq!(
            rules.apply(&ignore(&stored)),
            Ok(EditOutcome::Ignored {
                path: stored.clone()
            })
        );
        assert!(rules.apply(&ignore("/Library/Logs/x")).is_ok());
        assert_eq!(rules.apply(&ignore(&stored)), Ok(EditOutcome::Unchanged));
        assert_eq!(
            UserRules::load(&env.file()).unwrap().ignores(),
            [stored.as_str(), "/Library/Logs/x"]
        );
        // Detection follows the edit without another load.
        let detected = env.detected(&rules);
        assert_eq!(detected.len(), 1);
        assert_eq!(detected[0].0, CACHE_A);

        let unignore = RuleEdit::Unignore {
            path: "/Library/Logs/x".into(),
        };
        assert_eq!(
            rules.apply(&unignore),
            Ok(EditOutcome::Unignored {
                path: "/Library/Logs/x".into()
            })
        );
        assert_eq!(rules.apply(&unignore), Ok(EditOutcome::Unchanged));
        assert_eq!(rules.ignores(), [stored]);
    }

    #[test]
    fn rejected_edits_leave_the_file_byte_identical() {
        let env = Env::new();
        // Hand-written, with a comment a save would drop.
        let text = "# mine\n[[ignore]]\npath = \"~/Library/Logs\"\n";
        let mut rules = env.rules_with(text);
        let before = rules.list();

        assert_eq!(
            rules.apply(&set_risk("vm-swap-sleepimage", Low)),
            Err(RuleEditError::ProtectedRule("vm-swap-sleepimage".into()))
        );
        assert_eq!(
            rules.apply(&set_risk("no-such-rule", Low)),
            Err(RuleEditError::UnknownRule("no-such-rule".into()))
        );
        for path in ["relative/path", "~/a/../b", "/a/../b"] {
            assert!(
                matches!(rules.apply(&ignore(path)), Err(RuleEditError::Rejected(_))),
                "{path}"
            );
        }

        assert_eq!(fs::read(env.file()).unwrap(), text.as_bytes());
        assert_eq!(rules.blocked(), None);
        assert_eq!(rules.list(), before);
        assert_eq!(rules.ignores(), ["~/Library/Logs"]);
        assert!(rules.overrides().is_empty());
    }

    #[test]
    fn a_rejected_edit_never_creates_the_file() {
        let env = Env::new();
        let mut rules = Rules::load(&env.file());
        assert!(rules.apply(&set_risk("vm-swap-sleepimage", Low)).is_err());
        assert!(rules.apply(&ignore("relative/path")).is_err());
        assert!(!env.file().exists());
    }

    #[test]
    fn a_broken_file_is_not_overwritten_by_an_edit() {
        let env = Env::new();
        for broken in [MALFORMED, PROTECTED_OVERRIDE] {
            let mut rules = env.rules_with(broken);
            assert!(rules.blocked().is_some());

            for edit in [
                ignore("~/x"),
                set_risk("app-caches", High),
                RuleEdit::ClearRisk {
                    rule: "vm-swap-sleepimage".into(),
                },
                RuleEdit::Unignore { path: "~/x".into() },
            ] {
                assert!(
                    matches!(rules.apply(&edit), Err(RuleEditError::Blocked(_))),
                    "{edit:?}"
                );
            }
            assert!(rules.ensure_file().is_ok());
            assert_eq!(fs::read(env.file()).unwrap(), broken.as_bytes());
            assert!(rules.blocked().is_some());
        }
    }

    #[test]
    fn failed_save_changes_nothing() {
        use std::os::unix::fs::PermissionsExt;

        let env = Env::new();
        let text = "[[ignore]]\npath = \"~/Library/Logs\"\n";
        let mut rules = env.rules_with(text);
        let before = rules.list();

        // The directory of the rules file cannot be written: the save fails.
        let dir = env.side.path();
        fs::set_permissions(dir, fs::Permissions::from_mode(0o555)).unwrap();
        let ignored = rules.apply(&ignore("~/Library/Caches/com.example.a"));
        let raised = rules.apply(&set_risk("app-caches", High));
        fs::set_permissions(dir, fs::Permissions::from_mode(0o755)).unwrap();

        assert!(
            matches!(ignored, Err(RuleEditError::Save(_))),
            "{ignored:?}"
        );
        assert!(matches!(raised, Err(RuleEditError::Save(_))), "{raised:?}");
        assert_eq!(rules.list(), before);
        assert_eq!(rules.ignores(), ["~/Library/Logs"]);
        assert!(rules.overrides().is_empty());
        assert_eq!(rules.blocked(), None);
        assert_eq!(fs::read(env.file()).unwrap(), text.as_bytes());
    }

    #[test]
    fn ensure_file_creates_a_loadable_file_only_when_missing() {
        let dir = TempDir::new().unwrap();
        let path = dir.path().join("nested/rules.local.toml");
        let rules = Rules::load(&path);

        rules.ensure_file().unwrap();
        assert!(path.exists());
        assert_eq!(Rules::load(&path).blocked(), None);

        fs::write(&path, "[[ignore]]\npath = \"~/kept\"\n").unwrap();
        rules.ensure_file().unwrap();
        assert_eq!(Rules::load(&path).ignores(), ["~/kept"]);
    }

    #[test]
    fn ignore_form_is_one_normalisation() {
        let home = Path::new("/Users/someone");
        let cwd = Path::new("/Users/someone/code");
        let form = |path: &str| ignore_form(Path::new(path), home, cwd);
        let ok = |text: &str| Ok(text.to_string());

        // Under home.
        assert_eq!(
            form("/Users/someone/Library/Caches/JetBrains"),
            ok("~/Library/Caches/JetBrains")
        );
        assert_eq!(
            form("~/Library/Caches/JetBrains"),
            ok("~/Library/Caches/JetBrains")
        );
        // Outside home.
        assert_eq!(form("/Library/Logs/x"), ok("/Library/Logs/x"));
        assert_eq!(form("/Users/someone-else/x"), ok("/Users/someone-else/x"));
        // Relative: resolved against the current directory.
        assert_eq!(form("target"), ok("~/code/target"));
        assert_eq!(form("./target/debug"), ok("~/code/target/debug"));
        assert_eq!(
            ignore_form(Path::new("cache"), home, Path::new("/tmp")),
            ok("/tmp/cache")
        );
        // Trailing slash and `.` are dropped.
        assert_eq!(form("/Library/Logs/x/"), ok("/Library/Logs/x"));
        assert_eq!(form("~/Library/./Caches/"), ok("~/Library/Caches"));
        // Home itself stays absolute, however it is written.
        assert_eq!(form("/Users/someone"), ok("/Users/someone"));
        assert_eq!(form("/Users/someone/"), ok("/Users/someone"));
        assert_eq!(form("~"), ok("/Users/someone"));
        // `..` is rejected, never resolved.
        for path in ["../x", "/Library/../etc", "~/a/../b", "a/.."] {
            assert_eq!(
                form(path),
                Err(IgnorePathError::ParentDir(PathBuf::from(path))),
                "{path}"
            );
        }
        // Not UTF-8.
        use std::os::unix::ffi::OsStrExt;
        let odd = Path::new("/tmp").join(std::ffi::OsStr::from_bytes(b"\xff"));
        assert_eq!(
            ignore_form(&odd, home, cwd),
            Err(IgnorePathError::NotUtf8(odd.clone()))
        );
    }

    #[test]
    fn every_ignore_form_is_accepted_by_the_file() {
        let env = Env::new();
        let mut rules = Rules::load(&env.file());
        let home = Path::new("/Users/someone");
        for path in [
            "/Users/someone/Library/Caches/x/",
            "/Library/Logs/x",
            "rel",
            "~",
        ] {
            let stored = ignore_form(Path::new(path), home, Path::new("/work")).unwrap();
            assert!(rules.apply(&ignore(&stored)).is_ok(), "{stored}");
        }
        assert_eq!(
            Rules::load(&env.file()).ignores(),
            [
                "~/Library/Caches/x",
                "/Library/Logs/x",
                "/work/rel",
                "/Users/someone"
            ]
        );
    }
}
