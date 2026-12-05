//! End-to-end tests on a fake home in a tempdir. The platform is a fake whose "Trash" is a
//! second tempdir, so nothing here can touch the real home or the real Trash.

use std::cell::Cell;
use std::fs;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};

use clap::Parser;
use shift_out_cli::{Cli, run};
use shift_out_core::model::FileIdentity;
use shift_out_core::platform::{DiskUsage, Platform, PlatformError};
use tempfile::TempDir;

struct FakePlatform {
    trash: PathBuf,
    fail_trash: bool,
    trashed: Cell<u32>,
}

impl Platform for FakePlatform {
    fn disk_usage(&self, _path: &Path) -> Result<DiskUsage, PlatformError> {
        Ok(DiskUsage {
            total_bytes: 1_000_000_000,
            free_bytes: 400_000_000,
            available_bytes: 300_000_000,
        })
    }

    fn file_identity(&self, path: &Path) -> Result<FileIdentity, PlatformError> {
        let meta = fs::symlink_metadata(path).map_err(|source| PlatformError::Io {
            path: path.to_path_buf(),
            source,
        })?;
        Ok(FileIdentity {
            device_id: meta.dev(),
            inode: meta.ino(),
        })
    }

    fn move_to_trash(&self, path: &Path) -> Result<(), PlatformError> {
        if self.fail_trash {
            return Err(PlatformError::Other("fake trash is broken".into()));
        }
        let n = self.trashed.get();
        self.trashed.set(n + 1);
        let name = path.file_name().unwrap().to_string_lossy();
        fs::rename(path, self.trash.join(format!("{n}-{name}"))).map_err(|source| {
            PlatformError::Io {
                path: path.to_path_buf(),
                source,
            }
        })
    }

    fn reveal_in_file_manager(&self, _path: &Path) -> Result<(), PlatformError> {
        Ok(())
    }
}

/// Fake home, fake Trash and history db, each in its own tempdir.
struct Env {
    home_dir: TempDir,
    side_dir: TempDir,
    platform: FakePlatform,
}

struct Cand {
    path: String,
    risk: String,
    strategy: String,
    regenerability: String,
}

const FILES: &[&str] = &[
    "Library/Caches/com.example.a/data.bin",
    "Library/Caches/com.example.b/sub/blob",
    "Library/Caches/com.apple.example/data.bin",
    "Library/Application Support/SomeApp/Cache/blob",
    "Library/Application Support/SomeApp/settings.json",
    "Library/Logs/x/app.log",
    "Library/Developer/Xcode/DerivedData/Proj-abc/build.o",
    ".npm/_cacache/index/entry",
    "code/proj/node_modules/pkg/index.js",
    "code/proj/src/main.rs",
    "Documents/keep.txt",
];

impl Env {
    fn new() -> Env {
        let home_dir = TempDir::new().unwrap();
        let side_dir = TempDir::new().unwrap();
        for (i, file) in FILES.iter().enumerate() {
            let path = home_dir.path().join(file);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, vec![b'x'; 5000 * (i + 1)]).unwrap();
        }
        let trash = side_dir.path().join("trash");
        fs::create_dir(&trash).unwrap();
        Env {
            home_dir,
            side_dir,
            platform: FakePlatform {
                trash,
                fail_trash: false,
                trashed: Cell::new(0),
            },
        }
    }

    fn home(&self) -> PathBuf {
        // /var/folders/... is a symlink on macOS; use the real path throughout.
        self.home_dir.path().canonicalize().unwrap()
    }

    /// Runs `shift-out --home <fake home> --db <side dir>/history.db <args>` with `stdin`.
    fn run(&self, args: &[&str], stdin: &str) -> (bool, String) {
        self.run_with_home(&self.home(), args, stdin).unwrap()
    }

    fn run_with_home(&self, home: &Path, args: &[&str], stdin: &str) -> Result<(bool, String), String> {
        let db = self.side_dir.path().join("history.db");
        let mut argv = vec!["shift-out", "--home", home.to_str().unwrap()];
        argv.extend(["--db", db.to_str().unwrap()]);
        argv.extend(args);
        let cli = Cli::try_parse_from(argv).unwrap();
        let mut out = Vec::new();
        let ok = run(&cli, &self.platform, &mut stdin.as_bytes(), &mut out)
            .map_err(|err| err.to_string())?;
        Ok((ok, String::from_utf8(out).unwrap()))
    }

    /// Candidates as reported by `junk --json`, paths relative to the fake home.
    fn candidates(&self) -> Vec<Cand> {
        let (_, out) = self.run(&["junk", "--json"], "");
        let home = format!("{}/", self.home().display());
        let field = |line: &str, key: &str| {
            let start = line.find(&format!("\"{key}\": \"")).unwrap() + key.len() + 5;
            line[start..start + line[start..].find('"').unwrap()].to_string()
        };
        out.lines()
            .filter(|line| line.starts_with("  {"))
            .map(|line| Cand {
                path: field(line, "path").strip_prefix(&home).unwrap().to_string(),
                risk: field(line, "risk"),
                strategy: field(line, "cleanup_strategy"),
                regenerability: field(line, "regenerability"),
            })
            .collect()
    }

    /// Relative paths `clean` is specified to select.
    fn selected(&self, include_medium: bool) -> Vec<String> {
        self.candidates()
            .into_iter()
            .filter(|c| c.strategy == "move_to_trash")
            .filter(|c| match c.risk.as_str() {
                "low" => include_medium || c.regenerability != "not_regenerable",
                "medium" => include_medium,
                _ => false,
            })
            .map(|c| c.path)
            .collect()
    }

    /// Exactly `gone` (and what is inside them) is missing; every other fixture file is intact.
    fn assert_only_gone(&self, gone: &[String]) {
        for path in gone {
            assert!(!self.exists(path), "{path} should have been trashed");
        }
        for file in FILES {
            let inside = gone.iter().any(|g| Path::new(file).starts_with(g));
            assert_eq!(self.exists(file), !inside, "{file}");
        }
        assert_eq!(self.trash_count(), gone.len());
    }

    /// Every entry under the fake home with its type and file contents.
    fn listing(&self) -> Vec<(PathBuf, Option<Vec<u8>>)> {
        fn walk(dir: &Path, root: &Path, acc: &mut Vec<(PathBuf, Option<Vec<u8>>)>) {
            for entry in fs::read_dir(dir).unwrap() {
                let path = entry.unwrap().path();
                let rel = path.strip_prefix(root).unwrap().to_path_buf();
                if fs::symlink_metadata(&path).unwrap().is_dir() {
                    acc.push((rel, None));
                    walk(&path, root, acc);
                } else {
                    acc.push((rel, Some(fs::read(&path).unwrap())));
                }
            }
        }
        let mut acc = Vec::new();
        walk(&self.home(), &self.home(), &mut acc);
        acc.sort();
        acc
    }

    fn exists(&self, rel: &str) -> bool {
        self.home().join(rel).exists()
    }

    fn trash_count(&self) -> usize {
        fs::read_dir(&self.platform.trash).unwrap().count()
    }
}

#[test]
fn scan_lists_children_and_volume_summary() {
    let env = Env::new();
    let (ok, out) = env.run(&["scan", "--top", "2"], "");
    assert!(ok);
    assert!(out.contains("Largest 2 of 4 items:"), "{out}");
    assert!(out.contains("600.0 MB  used on the volume"), "{out}");
    assert!(out.contains("covered by this scan"), "{out}");
    assert!(out.contains("not covered by this scan"), "{out}");
    assert!(!out.to_lowercase().contains("junk"), "{out}");
    assert!(!out.contains("WARNING"), "{out}");
}

// Review fix 4.
#[test]
fn nonexistent_scan_root_or_home_is_an_error() {
    let env = Env::new();
    for command in ["scan", "junk", "clean"] {
        let err = env
            .run_with_home(&env.home(), &[command, "/nonexistent/shift-out-test"], "")
            .unwrap_err();
        assert!(err.contains("/nonexistent/shift-out-test"), "{err}");
    }
    let err = env
        .run_with_home(Path::new("/nonexistent/shift-out-home"), &["clean"], "")
        .unwrap_err();
    assert!(err.contains("/nonexistent/shift-out-home"), "{err}");
}

// Review fix 4.
#[test]
fn dotdot_and_symlinked_roots_find_the_same_candidates() {
    let env = Env::new();
    let home = env.home();
    let (_, plain) = env.run(&["junk", "--json"], "");
    assert!(plain.contains("com.example.a"), "{plain}");

    let dotdot = home.join("Library/..");
    let (_, out) = env.run(&["junk", "--json", dotdot.to_str().unwrap()], "");
    assert_eq!(out, plain);

    let link = env.side_dir.path().join("home-link");
    std::os::unix::fs::symlink(&home, &link).unwrap();
    let (_, out) = env.run(&["junk", "--json", link.to_str().unwrap()], "");
    assert_eq!(out, plain);
    let (_, out) = env.run_with_home(&link, &["junk", "--json"], "").unwrap();
    assert_eq!(out, plain);
    let via_link = link.join("Library/../Library");
    let (_, out) = env.run(&["junk", "--json", via_link.to_str().unwrap()], "");
    assert!(out.contains("com.example.a"), "{out}");
}

#[test]
fn junk_lists_library_candidates_and_nothing_in_projects_or_documents() {
    let env = Env::new();
    let candidates = env.candidates();
    let find = |path: &str| candidates.iter().find(|c| c.path == path);

    let cache = find("Library/Caches/com.example.a").expect("app cache is a candidate");
    assert_eq!((cache.risk.as_str(), cache.strategy.as_str()), ("low", "move_to_trash"));
    assert!(find("Library/Caches/com.example.b").is_some());
    let derived = find("Library/Developer/Xcode/DerivedData").expect("DerivedData is a candidate");
    assert_eq!((derived.risk.as_str(), derived.strategy.as_str()), ("medium", "move_to_trash"));
    let npm = find(".npm/_cacache").expect("npm cache is a candidate");
    assert!(npm.strategy.starts_with("managed:"), "{}", npm.strategy);
    assert!(candidates.iter().any(|c| c.path.starts_with("Library/Logs")));

    for c in &candidates {
        assert!(
            !c.path.starts_with("code") && !c.path.starts_with("Documents"),
            "{} must not be a candidate",
            c.path
        );
        assert!(!c.path.contains("com.apple."), "{} must not be a candidate", c.path);
    }

    let (ok, out) = env.run(&["junk"], "");
    assert!(ok);
    for expected in [
        "~/Library/Caches/com.example.a",
        "~/Library/Developer/Xcode/DerivedData",
        "~/.npm/_cacache",
        "why:     ",
        "effect:  ",
        "cleanup: move to Trash",
        "cleanup: managed by `npm cache clean --force` (not run by this version)",
        "Totals by risk:",
        &format!("would move {} item(s)", env.selected(false).len()),
    ] {
        assert!(out.contains(expected), "missing {expected:?} in:\n{out}");
    }
    for unexpected in ["~/code", "node_modules", "Documents", "keep.txt"] {
        assert!(!out.contains(unexpected), "unexpected {unexpected:?} in:\n{out}");
    }
    // Sorted by size, largest first.
    let sizes: Vec<u64> = out_sizes(&env);
    assert!(sizes.windows(2).all(|w| w[0] >= w[1]), "{sizes:?}");
}

fn out_sizes(env: &Env) -> Vec<u64> {
    let (_, json) = env.run(&["junk", "--json"], "");
    json.lines()
        .filter_map(|line| line.split("\"estimated_reclaimable_bytes\": ").nth(1))
        .map(|rest| rest.split(',').next().unwrap().parse().unwrap())
        .collect()
}

#[test]
fn junk_json_is_one_object_per_candidate() {
    let env = Env::new();
    let (ok, out) = env.run(&["junk", "--json"], "");
    assert!(ok);
    assert!(out.starts_with("[\n") && out.ends_with("]\n"), "{out}");
    assert_eq!(out.matches("\"rule_id\"").count(), env.candidates().len(), "{out}");
    assert!(out.contains("\"rule_id\": \"xcode-derived-data\""), "{out}");
    assert!(out.contains("\"cleanup_strategy\": \"managed:npm_cache_clean\""), "{out}");
}

// Review fix 2 (dry-run listing explains each item).
#[test]
fn clean_default_is_a_dry_run_and_leaves_the_tree_unchanged() {
    let env = Env::new();
    let before = env.listing();
    let low = env.selected(false).len();
    let all = env.selected(true).len();
    assert!(low >= 2 && all > low, "{low} {all}");

    let (ok, out) = env.run(&["clean"], "");
    assert!(ok);
    assert!(
        out.contains(&format!("DRY RUN: nothing was changed. {low} of {low} item(s)")),
        "{out}"
    );
    assert_eq!(out.matches("would trash").count(), low, "{out}");
    assert_eq!(out.matches("why:     ").count(), low, "{out}");
    assert_eq!(out.matches("effect:  ").count(), low, "{out}");
    assert!(!out.contains("DerivedData"), "{out}");

    let (_, out) = env.run(&["clean", "--include-medium"], "");
    assert!(
        out.contains(&format!("DRY RUN: nothing was changed. {all} of {all} item(s)")),
        "{out}"
    );
    assert!(out.contains("DerivedData"), "{out}");

    assert_eq!(env.listing(), before);
    assert_eq!(env.trash_count(), 0);
}

// Review fix 2 (plan before the prompt explains each item).
#[test]
fn clean_execute_without_typing_yes_changes_nothing() {
    let env = Env::new();
    let before = env.listing();
    let all = env.selected(true).len();
    for answer in ["", "\n", "no\n", "y\n", "YES\n", "yes please\n"] {
        let (ok, out) = env.run(&["clean", "--include-medium", "--execute"], answer);
        assert!(ok);
        let prompt = out.find("Type `yes`").expect("prompt shown");
        let plan = &out[..prompt];
        assert_eq!(plan.matches("why:     ").count(), all, "{out}");
        assert_eq!(plan.matches("effect:  ").count(), all, "{out}");
        assert!(plan.contains("Next build and indexing will be slower"), "{out}");
        assert!(out.contains("Aborted: nothing was changed."), "{out}");
        assert!(!out.contains("trashed"), "{out}");
    }
    assert_eq!(env.listing(), before);
    assert_eq!(env.trash_count(), 0);
    let (_, history) = env.run(&["history"], "");
    assert!(history.contains("No cleanup runs recorded"), "{history}");
}

#[test]
fn yes_flag_requires_execute() {
    assert!(Cli::try_parse_from(["shift-out", "clean", "--yes"]).is_err());
}

// Review fix 3 (wording).
#[test]
fn clean_execute_trashes_only_low_risk_trashable_items() {
    let env = Env::new();
    let expected = env.selected(false);
    let (ok, out) = env.run(&["clean", "--execute"], "yes\n");
    assert!(ok, "{out}");
    let n = expected.len();
    assert_eq!(out.matches("trashed ").count(), n, "{out}");
    assert!(out.contains(&format!("moved to the Trash, {n} item(s)")), "{out}");
    assert!(out.contains("skipped: 0, failed: 0, not executed: 0"), "{out}");
    assert!(out.contains("the items stay in the Trash until you empty it"), "{out}");
    assert!(!out.contains("put back"), "{out}");
    assert!(out.contains("Observed change in available space: +0 B (an observation"), "{out}");

    env.assert_only_gone(&expected);
    assert!(!env.exists("Library/Caches/com.example.a"));
    for kept in [
        "Library/Caches",
        "Library/Caches/com.apple.example/data.bin",
        "Library/Application Support/SomeApp/settings.json",
        "Library/Developer/Xcode/DerivedData/Proj-abc/build.o",
        ".npm/_cacache/index/entry",
        "code/proj/node_modules/pkg/index.js",
        "code/proj/src/main.rs",
        "Documents/keep.txt",
    ] {
        assert!(env.exists(kept), "{kept} should be untouched");
    }
}

#[test]
fn clean_execute_include_medium_also_trashes_derived_data_but_not_managed_items() {
    let env = Env::new();
    let expected = env.selected(true);
    let (ok, out) = env.run(&["clean", "--include-medium", "--execute", "--yes"], "");
    assert!(ok, "{out}");
    assert!(!out.contains("Type `yes`"), "{out}");
    env.assert_only_gone(&expected);
    assert!(!env.exists("Library/Developer/Xcode/DerivedData"));
    assert!(!env.exists("Library/Caches/com.example.a"));
    for kept in [
        ".npm/_cacache/index/entry",
        "Library/Caches/com.apple.example/data.bin",
        "code/proj/node_modules/pkg/index.js",
        "Documents/keep.txt",
    ] {
        assert!(env.exists(kept), "{kept} should be untouched");
    }
}

#[test]
fn clean_execute_reports_failures_and_returns_failure() {
    let mut env = Env::new();
    env.platform.fail_trash = true;
    let before = env.listing();
    let n = env.selected(false).len();
    let (ok, out) = env.run(&["clean", "--execute", "--yes"], "");
    assert!(!ok, "a failed item must make the run fail:\n{out}");
    assert_eq!(out.matches("FAILED").count(), n, "{out}");
    assert!(out.contains("reason:  fake trash is broken"), "{out}");
    assert!(out.contains(&format!("failed: {n}")), "{out}");
    assert_eq!(env.listing(), before);

    let (_, history) = env.run(&["history"], "");
    assert!(history.contains("(fake trash is broken)"), "{history}");
}

#[test]
fn history_lists_dry_run_and_execute_newest_first() {
    let env = Env::new();
    let (_, empty) = env.run(&["history"], "");
    assert!(empty.contains("No cleanup runs recorded"), "{empty}");

    let n = env.selected(false).len();
    env.run(&["clean"], "");
    env.run(&["clean", "--execute"], "yes\n");
    let (ok, out) = env.run(&["history"], "");
    assert!(ok);

    let rows: Vec<&str> = out.lines().skip(1).collect();
    assert_eq!(rows.len(), 2 * n, "{out}");
    for row in &rows[..n] {
        assert!(row.contains("execute") && row.contains("trashed"), "{out}");
    }
    for row in &rows[n..] {
        assert!(row.contains("dry-run") && row.contains("would trash"), "{out}");
    }
    assert!(out.contains("~/Library/Caches/com.example.a"), "{out}");
    // TIME column looks like 2026-12-05 10:11:12
    let time = &rows[0][..19];
    assert!(time.starts_with("20") && time.as_bytes()[10] == b' ', "{out}");
}
