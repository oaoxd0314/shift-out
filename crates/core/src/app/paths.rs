//! Where the app keeps its own data. Both clients start from here.

use std::path::{Path, PathBuf};

use crate::detector::UserRules;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DataPaths {
    pub history_db: PathBuf,
    pub rules_file: PathBuf,
    pub scan_cache_dir: PathBuf,
}

impl DataPaths {
    /// Everything under `<home>/Library/Application Support/shift-out/`.
    pub fn for_home(home: &Path) -> DataPaths {
        let rules_file = UserRules::default_path(home);
        let dir = rules_file.parent().unwrap_or(home).to_path_buf();
        DataPaths {
            history_db: dir.join("history.db"),
            scan_cache_dir: dir.join("scan-cache"),
            rules_file,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn everything_is_under_application_support_of_the_given_home() {
        let paths = DataPaths::for_home(Path::new("/Users/someone"));
        let dir = Path::new("/Users/someone/Library/Application Support/shift-out");
        assert_eq!(paths.history_db, dir.join("history.db"));
        assert_eq!(paths.rules_file, dir.join("rules.local.toml"));
        assert_eq!(paths.scan_cache_dir, dir.join("scan-cache"));
    }
}
