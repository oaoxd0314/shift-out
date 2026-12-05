//! End-to-end tests on a fake home in a tempdir. The platform is a fake: its "Trash" is a
//! second tempdir, and it deletes only inside the fake home, so nothing here can touch the
//! real home or the real Trash.

use std::cell::Cell;
use std::fs;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};

use clap::Parser;
use shift_out_cli::{Cli, run};
use shift_out_core::app::human_size as human;
use shift_out_core::model::FileIdentity;
use shift_out_core::platform::macos::MacOs;
use shift_out_core::platform::{DiskUsage, Platform, PlatformError};
use tempfile::TempDir;

struct FakePlatform {
    /// The fake home, canonical: the only place anything is deleted.
    home: PathBuf,
    trash: PathBuf,
    /// Makes every removal fail, deleting and trashing alike.
    fail: bool,
    trashed: Cell<u32>,
    deleted: Cell<u32>,
}

/// What each deletion adds to the available space the fake volume reports.
const FREED_PER_DELETION: u64 = 1_000_000;

impl Platform for FakePlatform {
    fn disk_usage(&self, _path: &Path) -> Result<DiskUsage, PlatformError> {
        Ok(DiskUsage {
            total_bytes: 1_000_000_000,
            free_bytes: 400_000_000,
            available_bytes: 300_000_000 + u64::from(self.deleted.get()) * FREED_PER_DELETION,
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
        if self.fail {
            return Err(PlatformError::Other("fake removal is broken".into()));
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

    /// The real deletion, after making sure the target is inside the fake home.
    fn delete_permanently(&self, path: &Path) -> Result<(), PlatformError> {
        assert!(
            path.starts_with(&self.home) && path != self.home,
            "{path:?} is outside the test's tempdir {:?}",
            self.home
        );
        if self.fail {
            return Err(PlatformError::Other("fake removal is broken".into()));
        }
        MacOs.delete_permanently(path)?;
        self.deleted.set(self.deleted.get() + 1);
        Ok(())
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
    rule_id: String,
    risk: String,
    strategy: String,
    regenerability: String,
    bytes: u64,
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
        let home = home_dir.path().canonicalize().unwrap();
        Env {
            home_dir,
            side_dir,
            platform: FakePlatform {
                home,
                trash,
                fail: false,
                trashed: Cell::new(0),
                deleted: Cell::new(0),
            },
        }
    }

    fn home(&self) -> PathBuf {
        // /var/folders/... is a symlink on macOS; use the real path throughout.
        self.home_dir.path().canonicalize().unwrap()
    }

    /// Runs `shift-out --home <fake home> --db .. --rules .. --cache-dir .. <args>` with `stdin`;
    /// the three data locations are in the side dir.
    fn run(&self, args: &[&str], stdin: &str) -> (bool, String) {
        self.run_with_home(&self.home(), args, stdin).unwrap()
    }

    fn run_with_home(&self, home: &Path, args: &[&str], stdin: &str) -> Result<(bool, String), String> {
        let db = self.side_dir.path().join("history.db");
        let mut argv = vec!["shift-out", "--home", home.to_str().unwrap()];
        argv.extend(["--db", db.to_str().unwrap()]);
        let rules = self.rules_file();
        argv.extend(["--rules", rules.to_str().unwrap()]);
        let cache = self.cache_dir();
        argv.extend(["--cache-dir", cache.to_str().unwrap()]);
        argv.extend(args);
        let cli = Cli::try_parse_from(argv).unwrap();
        let mut out = Vec::new();
        let ok = run(&cli, &self.platform, &mut stdin.as_bytes(), &mut out)
            .map_err(|err| err.to_string())?;
        Ok((ok, String::from_utf8(out).unwrap()))
    }

    /// The user rules file every run is pointed at; outside the fake home, absent by default.
    fn rules_file(&self) -> PathBuf {
        self.side_dir.path().join("rules.local.toml")
    }

    /// Where every run saves its scans; outside the fake home, absent until the first scan.
    fn cache_dir(&self) -> PathBuf {
        self.side_dir.path().join("scan-cache")
    }

    fn saved_scans(&self) -> usize {
        fs::read_dir(self.cache_dir()).map_or(0, |entries| entries.count())
    }

    fn write_rules(&self, text: &str) {
        fs::write(self.rules_file(), text).unwrap();
    }

    fn rules_text(&self) -> Option<String> {
        fs::read_to_string(self.rules_file()).ok()
    }

    fn err(&self, args: &[&str]) -> String {
        self.run_with_home(&self.home(), args, "").unwrap_err()
    }

    /// Candidates as reported by `junk --json`, paths relative to the fake home.
    fn candidates(&self) -> Vec<Cand> {
        self.junk_json(&[])
    }

    /// Candidates as reported by `junk --json <args>`, paths relative to the fake home.
    fn junk_json(&self, args: &[&str]) -> Vec<Cand> {
        let (_, out) = self.run(&[&["junk", "--json"], args].concat(), "");
        let home = format!("{}/", self.home().display());
        let field = |line: &str, key: &str| {
            let start = line.find(&format!("\"{key}\": \"")).unwrap() + key.len() + 5;
            line[start..start + line[start..].find('"').unwrap()].to_string()
        };
        out.lines()
            .filter(|line| line.starts_with("  {"))
            .map(|line| Cand {
                path: field(line, "path").strip_prefix(&home).unwrap().to_string(),
                rule_id: field(line, "rule_id"),
                bytes: line
                    .split("\"estimated_reclaimable_bytes\": ")
                    .nth(1)
                    .and_then(|rest| rest.split(',').next())
                    .unwrap()
                    .parse()
                    .unwrap(),
                risk: field(line, "risk"),
                strategy: field(line, "cleanup_strategy"),
                regenerability: field(line, "regenerability"),
            })
            .collect()
    }

    /// Relative paths `clean --risk <risks>` is specified to select.
    fn selected(&self, risks: &[&str]) -> Vec<String> {
        self.candidates()
            .into_iter()
            .filter(|c| c.strategy == "remove" && c.regenerability != "not_regenerable")
            .filter(|c| risks.contains(&c.risk.as_str()))
            .map(|c| c.path)
            .collect()
    }

    /// Paths listed as `would delete` (with `--trash`: `would trash`) by a dry run of
    /// `clean <args>`, relative to the fake home.
    fn dry_run(&self, args: &[&str]) -> Vec<String> {
        let before = self.listing();
        let (ok, out) = self.run(&[&["clean"], args].concat(), "");
        assert!(ok, "{out}");
        assert!(out.contains("DRY RUN: nothing was changed."), "{out}");
        assert_eq!(self.listing(), before, "a dry run must not change the tree");
        assert_eq!(self.removed_count(), 0);
        out.lines()
            .filter(|line| line.starts_with("would delete") || line.starts_with("would trash"))
            .map(|line| line.split("~/").nth(1).unwrap().to_string())
            .collect()
    }

    fn write(&self, rel: &str) {
        let path = self.home().join(rel);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, vec![b'x'; 5000]).unwrap();
    }

    /// Exactly `gone` (and what is inside them) is missing; every other fixture file is intact.
    fn assert_only_gone(&self, gone: &[String]) {
        for path in gone {
            assert!(!self.exists(path), "{path} should have been removed");
        }
        for file in FILES {
            let inside = gone.iter().any(|g| Path::new(file).starts_with(g));
            assert_eq!(self.exists(file), !inside, "{file}");
        }
        assert_eq!(self.removed_count(), gone.len());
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

    fn deleted_count(&self) -> usize {
        self.platform.deleted.get() as usize
    }

    /// Items removed in either way.
    fn removed_count(&self) -> usize {
        self.trash_count() + self.deleted_count()
    }

    /// Output lines of a result or dry-run listing that start with `label`.
    fn lines_with(out: &str, label: &str) -> usize {
        out.lines().filter(|line| line.starts_with(label)).count()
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
    assert_eq!((cache.risk.as_str(), cache.strategy.as_str()), ("low", "remove"));
    assert!(find("Library/Caches/com.example.b").is_some());
    let derived = find("Library/Developer/Xcode/DerivedData").expect("DerivedData is a candidate");
    assert_eq!((derived.risk.as_str(), derived.strategy.as_str()), ("medium", "remove"));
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
        "cleanup: remove its files",
        "cleanup: managed by `npm cache clean --force` (not run by this version)",
        "Estimated reclaimable by risk:",
        &format!("would delete {} item(s)", env.selected(&["low"]).len()),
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
    let low = env.selected(&["low"]).len();
    let all = env.selected(&["low", "medium"]).len();
    assert!(low >= 2 && all > low, "{low} {all}");

    let (ok, out) = env.run(&["clean"], "");
    assert!(ok);
    assert!(
        out.contains(&format!("DRY RUN: nothing was changed. {low} of {low} item(s)")),
        "{out}"
    );
    assert_eq!(Env::lines_with(&out, "would delete"), low, "{out}");
    assert!(out.contains("would be deleted permanently, estimated to free "), "{out}");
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
    assert_eq!(env.removed_count(), 0);
}

// Review fix 2 (plan before the prompt explains each item).
#[test]
fn clean_execute_without_typing_yes_changes_nothing() {
    let env = Env::new();
    let before = env.listing();
    let all = env.selected(&["low", "medium"]).len();
    for answer in ["", "\n", "no\n", "y\n", "YES\n", "yes please\n"] {
        let (ok, out) = env.run(&["clean", "--include-medium", "--execute"], answer);
        assert!(ok);
        let prompt = out.find("Type `yes`").expect("prompt shown");
        let plan = &out[..prompt];
        assert_eq!(plan.matches("why:     ").count(), all, "{out}");
        assert_eq!(plan.matches("effect:  ").count(), all, "{out}");
        assert!(plan.contains("Next build and indexing will be slower"), "{out}");
        assert!(out.contains("Aborted: nothing was changed."), "{out}");
        assert!(!out.contains("\nResult:") && !out.contains("\ndeleted "), "{out}");
    }
    assert_eq!(env.listing(), before);
    assert_eq!(env.removed_count(), 0);
    let (_, history) = env.run(&["history"], "");
    assert!(history.contains("No cleanup runs recorded"), "{history}");
}

#[test]
fn yes_flag_requires_execute() {
    assert!(Cli::try_parse_from(["shift-out", "clean", "--yes"]).is_err());
}

// Review fix 3 (wording).
#[test]
fn clean_execute_deletes_only_low_risk_removable_items() {
    let env = Env::new();
    let expected = env.selected(&["low"]);
    let (ok, out) = env.run(&["clean", "--execute"], "yes\n");
    assert!(ok, "{out}");
    let n = expected.len();
    assert_eq!(Env::lines_with(&out, "deleted "), n, "{out}");
    assert!(out.contains(&format!("deleted permanently, {n} item(s)")), "{out}");
    assert!(out.contains("skipped: 0, failed: 0, not executed: 0"), "{out}");
    assert!(!out.contains("until you empty it"), "{out}");
    assert!(!out.contains("put back"), "{out}");
    let freed = summary_size(&out, "deleted permanently,");
    assert_ne!(freed, "0 B", "{out}");
    assert_eq!(freed, summary_size(&out, "selected,"), "{out}");
    assert!(
        out.contains(&format!(
            "\nFreed: {freed} (the size of the deleted items as scanned). They cannot be restored.\n"
        )),
        "{out}"
    );
    assert!(
        out.contains(&format!("Observed change in available space: +{n}.0 MB (an observation")),
        "{out}"
    );
    assert_eq!((env.deleted_count(), env.trash_count()), (n, 0));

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
fn clean_execute_include_medium_also_removes_derived_data_but_not_managed_items() {
    let env = Env::new();
    let expected = env.selected(&["low", "medium"]);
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
    env.platform.fail = true;
    let before = env.listing();
    let n = env.selected(&["low"]).len();
    let (ok, out) = env.run(&["clean", "--execute", "--yes"], "");
    assert!(!ok, "a failed item must make the run fail:\n{out}");
    assert_eq!(out.matches("FAILED").count(), n, "{out}");
    assert!(out.contains("reason:  fake removal is broken"), "{out}");
    assert!(out.contains(&format!("failed: {n}")), "{out}");
    assert_eq!(env.listing(), before);

    let (_, history) = env.run(&["history"], "");
    assert!(history.contains("(fake removal is broken)"), "{history}");
}

#[test]
fn history_lists_dry_run_and_execute_newest_first() {
    let env = Env::new();
    let (_, empty) = env.run(&["history"], "");
    assert!(empty.contains("No cleanup runs recorded"), "{empty}");

    let n = env.selected(&["low"]).len();
    env.run(&["clean"], "");
    env.run(&["clean", "--execute"], "yes\n");
    let (ok, out) = env.run(&["history"], "");
    assert!(ok);

    let rows: Vec<&str> = out.lines().skip(1).collect();
    assert_eq!(rows.len(), 2 * n, "{out}");
    for row in &rows[..n] {
        assert!(row.contains("execute  delete    deleted "), "{out}");
    }
    for row in &rows[n..] {
        assert!(row.contains("dry-run  delete    would delete"), "{out}");
    }
    assert!(out.starts_with("TIME (UTC)            MODE     DISPOSAL  OUTCOME"), "{out}");
    assert!(out.contains("~/Library/Caches/com.example.a"), "{out}");
    // TIME column looks like 2026-12-05 10:11:12
    let time = &rows[0][..19];
    assert!(time.starts_with("20") && time.as_bytes()[10] == b' ', "{out}");
}

/// The size at the start of the summary line that contains `label`.
fn summary_size(out: &str, label: &str) -> String {
    let line = out.lines().find(|line| line.contains(label)).unwrap();
    line.trim().split("  ").next().unwrap().to_string()
}

fn sorted(mut paths: Vec<String>) -> Vec<String> {
    paths.sort();
    paths
}

fn parse_error(args: &[&str]) -> String {
    Cli::try_parse_from([&["shift-out"], args].concat())
        .expect_err("should not parse")
        .to_string()
}

#[test]
fn help_lists_every_command_the_globals_and_examples() {
    let help = parse_error(&["--help"]);
    for expected in [
        "scan ",
        "junk ",
        "clean ",
        "history ",
        "--home <DIR>",
        "--db <FILE>",
        "rules ",
        "--rules <FILE>",
        "--cache-dir <DIR>",
        "Application Support/shift-out/scan-cache]",
        "shift-out junk --saved-scan\n",
        "shift-out clean ~/Library --risk low,medium --include-not-regenerable\n",
        "shift-out rules set-risk ",
        "shift-out rules ignore ",
        "EXAMPLES:",
        "shift-out clean ~/Library --risk low,medium --min-size 1GB --execute",
        "shift-out clean ~/Library --execute --trash\n",
        "show what would be deleted permanently",
        "no space is freed until you",
    ] {
        assert!(help.contains(expected), "missing {expected:?} in:\n{help}");
    }
    // Each command has a one-line description next to its name.
    for command in ["scan", "junk", "clean", "rules", "history"] {
        let line = help
            .lines()
            .find(|line| line.trim_start().starts_with(&format!("{command} ")))
            .unwrap();
        assert!(line.trim().len() > command.len() + 10, "{line}");
    }

    for command in ["clean", "junk"] {
        let help = parse_error(&[command, "--help"]);
        for expected in ["--risk <LEVELS>", "--min-size <SIZE>", "--rule <ID>", "low, medium, high", "KB, MB, GB or TB", "[default:", "--home <DIR>", "--db <FILE>", "--cache-dir <DIR>", "--include-not-regenerable", "cannot be recreated", "--saved-scan", "[default: always scan]"] {
            assert!(help.contains(expected), "missing {expected:?} in:\n{help}");
        }
    }
    let clean = parse_error(&["clean", "--help"]);
    for expected in [
        "--include-medium",
        "--execute",
        "--trash",
        "Delete junk permanently",
        "PERMANENTLY",
        "cannot be restored",
        "[default: delete permanently]",
        "No space is freed until you empty the Trash",
        "--yes",
        "[default: low]",
        "only with --include-not-regenerable",
        "[default: such items are never selected]",
    ] {
        assert!(clean.contains(expected), "missing {expected:?} in:\n{clean}");
    }
    let junk = parse_error(&["junk", "--help"]);
    assert!(junk.contains("--json") && junk.contains("[default: not counted]"), "{junk}");
    let rules = parse_error(&["rules", "--help"]);
    for expected in [
        "list ",
        "set-risk ",
        "reset ",
        "ignore ",
        "unignore ",
        "path ",
        "--json",
        "--rules <FILE>",
        "comments",
        "[[rule]]",
    ] {
        assert!(rules.contains(expected), "missing {expected:?} in:\n{rules}");
    }
    let set_risk = parse_error(&["rules", "set-risk", "--help"]);
    assert!(set_risk.contains("low, medium, high or protected"), "{set_risk}");
    let scan = parse_error(&["scan", "--help"]);
    for expected in [
        "--top <N>",
        "[default: 20]",
        "--category <NAMES>",
        "Comma-separated, and the flag can be repeated",
        "applications, documents, developer, system-data, trash, other",
        "An unknown name is an error",
        "[default: every category]",
        "--exclude-category <NAMES>",
        "not together with it",
        "[default: none excluded]",
        "--json",
        "--saved-scan",
        "[default: always scan]",
        "--cache-dir <DIR>",
    ] {
        assert!(scan.contains(expected), "missing {expected:?} in:\n{scan}");
    }
    assert!(help.contains("shift-out scan --exclude-category documents --top 5\n"), "{help}");
}

/// The number after `"key": ` in a line of `scan --json`.
fn json_u64(line: &str, key: &str) -> u64 {
    let rest = line.split(&format!("\"{key}\": ")).nth(1).unwrap();
    rest.split([',', '}']).next().unwrap().parse().unwrap()
}

/// The rows of the largest-items list of a filtered `scan`: (size shown, share, name).
fn included_items(out: &str) -> Vec<(&str, f64, &str)> {
    let start = out
        .lines()
        .position(|line| line.starts_with("Largest ") && line.ends_with(" items in the included categories:"))
        .unwrap_or_else(|| panic!("no filtered list in:\n{out}"));
    out.lines()
        .skip(start + 1)
        .take_while(|line| !line.is_empty())
        .map(|line| {
            let (size, rest) = line.split_at(10);
            let (share, name) = rest.trim_start().split_once("%  ").unwrap();
            (size.trim(), share.parse().unwrap(), name)
        })
        .collect()
}

/// The storage categories block of `scan`, without its heading.
fn categories_block(out: &str) -> Vec<&str> {
    let start = out.lines().position(|line| line == "Storage categories:").unwrap();
    out.lines().skip(start + 1).take_while(|line| !line.is_empty()).collect()
}

/// `bytes` of the row of `label` in the `categories` of `scan --json`.
fn category_bytes(json: &str, label: &str) -> u64 {
    let row = json
        .lines()
        .find(|line| line.starts_with(&format!("    {{\"category\": \"{label}\"")))
        .unwrap();
    json_u64(row, "bytes")
}

/// `included_categories`, `included_bytes` and the `largest` rows of a filtered `scan --json`.
fn included_json(json: &str) -> (&str, u64, Vec<(&str, u64)>) {
    let ids = json.lines().find(|l| l.starts_with("  \"included_categories\": ")).expect("ids");
    let total = json.lines().find(|l| l.starts_with("  \"included_bytes\": ")).expect("total");
    let largest = json
        .lines()
        .filter(|line| line.starts_with("    {\"name\": "))
        .map(|line| {
            assert!(line.contains("\"share_percent\": "), "{line}");
            (line.split('"').nth(3).unwrap(), json_u64(line, "bytes"))
        })
        .collect();
    (ids, json_u64(total, "included_bytes"), largest)
}

#[test]
fn scan_category_counts_only_the_named_category() {
    let env = Env::new();
    let (_, plain) = env.run(&["scan"], "");
    let (ok, out) = env.run(&["scan", "--category", "developer"], "");
    assert!(ok);

    // Every category is marked in words, and the included total closes the block.
    let block = categories_block(&out);
    let marks: Vec<&str> = block.iter().map(|line| line[20..].trim()).collect();
    assert_eq!(marks[..3], ["excluded  Documents", "included  Developer", "excluded  System Data"], "{out}");
    assert!(marks[3].starts_with("included total (developer)"), "{out}");
    assert_eq!(block.len(), 4, "{out}");
    // The rows are the rows of a plain scan with the mark added.
    let unmarked: Vec<String> =
        block[..3].iter().map(|line| line.replace("excluded  ", "").replace("included  ", "")).collect();
    assert_eq!(unmarked, categories_block(&plain), "{out}");
    assert_eq!(block[3][..18], block[1][..18], "the total is Developer's: {out}");

    // The folders that hold Developer bytes, at that size: `~/Library` counts only
    // `~/Library/Developer`; `~/code` and `~/Documents` are not listed.
    assert!(out.contains("Largest 2 of 2 items in the included categories:\n"), "{out}");
    let items = included_items(&out);
    let names: Vec<&str> = items.iter().map(|item| item.2).collect();
    assert_eq!(names, [".npm", "Library"], "{out}");
    let share: f64 = items.iter().map(|item| item.1).sum();
    assert!((share - 100.0).abs() < 0.2, "{share}\n{out}");
    assert!(out.contains("Volume:\n"), "{out}");

    // The name is read in any letter case.
    let (_, upper) = env.run(&["scan", "--category", "DEVELOPER"], "");
    assert_eq!(upper, out);

    let (ok, json) = env.run(&["scan", "--json", "--category", "developer"], "");
    assert!(ok);
    let (ids, total, largest) = included_json(&json);
    assert_eq!(ids, "  \"included_categories\": [\"developer\"],");
    assert_eq!(total, category_bytes(&json, "Developer"), "{json}");
    assert_eq!(largest.iter().map(|row| row.0).collect::<Vec<_>>(), [".npm", "Library"], "{json}");
    // Developer is whole folders: the list adds up to the included total.
    assert_eq!(largest.iter().map(|row| row.1).sum::<u64>(), total, "{json}");
    let (_, plain_json) = env.run(&["scan", "--json"], "");
    let library = plain_json.lines().find(|l| l.starts_with("    {\"name\": \"Library\"")).unwrap();
    assert!(largest[1].1 < json_u64(library, "bytes"), "{json}");
    if let Ok(mut child) = std::process::Command::new("python3")
        .args([
            "-I",
            "-c",
            "import json,sys; d=json.load(sys.stdin); \
             assert d['included_categories']==['developer'] and len(d['categories'])==6 \
             and sum(e['bytes'] for e in d['largest'])==d['included_bytes'] \
             and all('share_percent' in e for e in d['largest'])",
        ])
        .stdin(std::process::Stdio::piped())
        .spawn()
    {
        use std::io::Write;
        child.stdin.take().unwrap().write_all(json.as_bytes()).unwrap();
        assert!(child.wait().unwrap().success(), "python3 could not check:\n{json}");
    }

    // A category with nothing in this scan.
    let (ok, out) = env.run(&["scan", "--category", "trash"], "");
    assert!(ok);
    assert!(out.contains("       0 B    0.0%  included total (trash)\n"), "{out}");
    assert!(
        out.contains(
            "Largest 0 of 0 items in the included categories:\n  \
             Nothing in this scan is in the included categories.\n"
        ),
        "{out}"
    );

    // Without either flag nothing of this is printed.
    for text in ["included", "excluded"] {
        assert!(!plain.contains(text) && !plain_json.contains(text), "{plain}\n{plain_json}");
    }
    assert!(plain.contains("\n\nLargest 4 of 4 items:\n"), "{plain}");
    assert!(!plain_json.lines().any(|l| l.starts_with("    {\"name\": ") && l.contains("share_percent")));
}

#[test]
fn scan_category_takes_several_names_and_exclude_category_takes_the_rest() {
    let env = Env::new();
    let (ok, comma) = env.run(&["scan", "--category", "developer,system-data"], "");
    assert!(ok);
    let block = categories_block(&comma);
    let marks: Vec<&str> = block.iter().map(|line| line[20..].trim()).collect();
    assert_eq!(marks[..3], ["excluded  Documents", "included  Developer", "included  System Data"], "{comma}");
    assert!(marks[3].starts_with("included total (developer,system-data)"), "{comma}");
    // All of `~/Library` is included, and nothing of `~/code` or `~/Documents`.
    let names: Vec<&str> = included_items(&comma).iter().map(|item| item.2).collect();
    assert_eq!(names, ["Library", ".npm"], "{comma}");

    // Repeated, mixed, in another order and letter case: the same set, the same output.
    for args in [
        &["scan", "--category", "developer", "--category", "system-data"][..],
        &["scan", "--category", "System-Data,developer", "--category", "developer"],
    ] {
        assert_eq!(env.run(args, "").1, comma, "{args:?}");
    }

    // Excluding the other four is the same set, named in full.
    let (ok, rest) = env.run(&["scan", "--exclude-category", "documents,applications", "--exclude-category", "trash,other"], "");
    assert!(ok);
    assert_eq!(rest, comma);

    // Excluding one: its folders and loose files go, and the total shrinks by exactly it.
    env.write("notes.txt");
    let (ok, out) = env.run(&["scan", "--exclude-category", "documents"], "");
    assert!(ok);
    let marks: Vec<&str> = categories_block(&out).iter().map(|line| line[20..].trim()).collect();
    assert_eq!(
        marks,
        [
            "excluded  Documents",
            "included  Developer",
            "included  System Data",
            "included total (applications,developer,system-data,trash,other)"
        ],
        "{out}"
    );
    assert!(out.contains("Largest 2 of 2 items in the included categories:\n"), "{out}");
    let names: Vec<&str> = included_items(&out).iter().map(|item| item.2).collect();
    assert_eq!(names, ["Library", ".npm"], "{out}");

    let (_, json) = env.run(&["scan", "--json", "--exclude-category", "documents"], "");
    let (ids, total, largest) = included_json(&json);
    assert_eq!(
        ids,
        "  \"included_categories\": [\"applications\", \"developer\", \"system-data\", \"trash\", \"other\"],"
    );
    let scanned = json_u64(json.lines().find(|l| l.starts_with("  \"bytes\": ")).unwrap(), "bytes");
    assert_eq!(total, scanned - category_bytes(&json, "Documents"), "{json}");
    assert_eq!(total, category_bytes(&json, "Developer") + category_bytes(&json, "System Data"), "{json}");
    // `~/Library` holds no Documents: it is listed at its full size.
    let (_, plain_json) = env.run(&["scan", "--json"], "");
    let library = plain_json.lines().find(|l| l.starts_with("    {\"name\": \"Library\"")).unwrap();
    assert_eq!(largest[0], ("Library", json_u64(library, "bytes")), "{json}");
    assert_eq!(largest.len(), 2, "{json}");

    // Both flags at once is a usage error.
    let err = parse_error(&["scan", "--category", "developer", "--exclude-category", "documents"]);
    assert!(err.contains("cannot be used with") && err.contains("--exclude-category <NAMES>"), "{err}");
    let output = binary(&env, &["scan", "--exclude-category", "trash", "--category", "developer"]);
    assert_eq!(output.status.code(), Some(2));
}

#[test]
fn scan_category_honours_top() {
    let env = Env::new();
    // With `~/.npm` and `~/Library`: 24 items hold Developer bytes.
    for i in 1..=22 {
        env.write(&format!(".tool{i:02}/blob"));
    }
    // The default lists 20, as without the flag.
    let (_, out) = env.run(&["scan", "--category", "developer"], "");
    assert!(out.contains("Largest 20 of 24 items in the included categories:\n"), "{out}");
    assert_eq!(included_items(&out).len(), 20, "{out}");

    let (_, out) = env.run(&["scan", "--category", "developer", "--top", "3"], "");
    assert!(out.contains("Largest 3 of 24 items in the included categories:\n"), "{out}");
    let items = included_items(&out);
    assert_eq!((items.len(), items[0].2, items[1].2), (3, ".npm", "Library"), "{out}");
    // The share is of the included total, whatever is listed.
    let (_, json) = env.run(&["scan", "--json", "--category", "developer", "--top", "3"], "");
    let (_, total, largest) = included_json(&json);
    assert_eq!(largest.len(), 3, "{json}");
    assert!(largest.windows(2).all(|w| w[0].1 >= w[1].1), "{json}");
    assert!((items[0].1 - largest[0].1 as f64 * 100.0 / total as f64).abs() < 0.06, "{out}\n{json}");
    assert!(largest.iter().map(|row| row.1).sum::<u64>() < total, "{json}");

    let (_, out) = env.run(&["scan", "--category", "developer", "--top", "0"], "");
    assert!(out.contains("Largest 0 of 24 items in the included categories:\n\n"), "{out}");
}

#[test]
fn scan_category_works_from_the_saved_scan() {
    let env = Env::new();
    let (_, first) = env.run(&["scan", "--exclude-category", "documents"], "");
    assert!(!first.contains(SAVED_NOTE), "{first}");
    assert_eq!(env.saved_scans(), 1);
    // Added after the scan was saved: not in the saved tree.
    env.write(".later-tool/blob");

    let (_, out) = env.run(&["scan", "--exclude-category", "documents", "--saved-scan"], "");
    assert!(out.starts_with(SAVED_NOTE), "{out}");
    assert!(!out.contains(".later-tool"), "{out}");
    assert_eq!(out.split_once("\n\n").unwrap().1, first);
    let json = binary(&env, &["scan", "--json", "--category", "developer", "--saved-scan"]);
    let stdout = String::from_utf8_lossy(&json.stdout);
    assert!(stdout.contains("  \"from_saved_scan\": true,\n"), "{stdout}");
    assert!(stdout.contains("  \"included_categories\": [\"developer\"],\n"), "{stdout}");
    assert!(!stdout.contains(".later-tool"), "{stdout}");

    let (_, out) = env.run(&["scan", "--category", "developer"], "");
    assert!(!out.contains(SAVED_NOTE) && out.contains("  .later-tool\n"), "{out}");
}

#[test]
fn unknown_category_is_an_error_listing_the_names() {
    for flag in ["--category", "--exclude-category"] {
        for name in ["apps", "system data", "", "developer,apps", "developer,"] {
            let err = parse_error(&["scan", flag, name]);
            assert!(err.contains("is not a storage category"), "{err}");
            assert!(
                err.contains("the categories are applications, documents, developer, system-data, trash, other"),
                "{err}"
            );
        }
        for name in ["applications", "documents", "developer", "system-data", "trash", "other", "System-Data", "trash,other"] {
            Cli::try_parse_from(["shift-out", "scan", flag, name]).unwrap();
        }
    }
    assert!(parse_error(&["scan", "--category", "developer,apps"]).contains("`apps` is not"));
    // The real binary: a usage error, and nothing is scanned or saved.
    let env = Env::new();
    let output = binary(&env, &["scan", "--category", "apps"]);
    assert_eq!(output.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&output.stderr).contains("`apps` is not a storage category"));
    assert_eq!(env.saved_scans(), 0);
}

#[test]
fn rules_set_risk_reads_the_level_with_the_core() {
    let err = parse_error(&["rules", "set-risk", "app-caches", "urgent"]);
    assert!(
        err.contains("`urgent` is not a risk level; accepted levels are low, medium, high, protected"),
        "{err}"
    );
    for level in ["low", "medium", "high", "protected"] {
        Cli::try_parse_from(["shift-out", "rules", "set-risk", "app-caches", level]).unwrap();
    }
}

#[test]
fn junk_says_why_an_item_cannot_be_selected_in_the_words_of_the_core() {
    use shift_out_core::app;
    use shift_out_core::model::ManagedAction;

    let env = Env::new();
    env.write_rules(&format!(
        "{}{}{}",
        fixture_rule("fx-logs", "low", "not_regenerable", REMOVE),
        fixture_rule("fx-protected", "protected", "regenerable", REMOVE),
        fixture_rule("fx-inspect", "high", "regenerable", "strategy = \"inspect_only\""),
    ));
    for id in ["fx-logs", "fx-protected", "fx-inspect"] {
        env.write(&format!(".fixture/{id}/blob"));
    }
    let (_, out) = env.run(&["junk"], "");
    let npm = app::managed_command(ManagedAction::NpmCacheClean);
    for expected in [
        format!("not selectable: It is cleaned by its own tool, not by removing its files: run `{npm}` yourself"),
        "not selectable: Protected: shift-out never cleans it.".to_string(),
        "not selectable: Inspect only: shift-out lists it for you to look at and never cleans it.".to_string(),
        "items that cannot be regenerated are explicitly included. Add --include-not-regenerable to select it.".to_string(),
    ] {
        assert!(out.contains(&expected), "missing {expected:?} in:\n{out}");
    }
    // A cleanable candidate has no such line: one per item that cannot be selected.
    let blocked = env
        .candidates()
        .iter()
        .filter(|c| c.strategy != "remove" || c.risk == "protected" || c.regenerability == "not_regenerable")
        .count();
    assert_eq!(out.matches("not selectable: ").count(), blocked, "{out}");

    // With the opt-in the items that cannot be regenerated are selectable and say nothing.
    let (_, with) = env.run(&["junk", "--include-not-regenerable"], "");
    assert!(!with.contains("explicitly included"), "{with}");
    assert!(with.contains("not selectable: Protected"), "{with}");
}

#[test]
fn commands_that_scan_prune_the_saved_scans_of_directories_that_are_gone() {
    let env = Env::new();
    let gone = env.home().join("scratch");
    env.write("scratch/blob");
    env.run(&["scan", gone.to_str().unwrap()], "");
    env.run(&["scan"], "");
    assert_eq!(env.saved_scans(), 2);
    let stranger = env.cache_dir().join("notes.txt");
    fs::write(&stranger, b"keep").unwrap();

    fs::remove_dir_all(&gone).unwrap();
    // Commands that do not scan leave the directory alone.
    env.run(&["rules"], "");
    env.run(&["history"], "");
    assert_eq!(env.saved_scans(), 3);
    // One that scans removes the scan of the directory that no longer exists, and only it.
    let (ok, out) = env.run(&["junk", "--saved-scan"], "");
    assert!(ok && out.starts_with(SAVED_NOTE), "{out}");
    assert_eq!(env.saved_scans(), 2);
    assert!(stranger.exists());
}

#[test]
fn risk_and_min_size_values_are_validated() {
    for command in ["clean", "junk"] {
        for risk in ["protected", "bogus", "low,protected", "LOW", ""] {
            let err = parse_error(&[command, "--risk", risk]);
            assert!(err.contains("accepted levels are low, medium, high"), "{err}");
        }
        for size in ["lots", "1XB", "1GiB", "1.5"] {
            let err = parse_error(&[command, "--min-size", size]);
            assert!(err.contains("is not a size"), "{err}");
        }
        for size in ["500MB", "1.5gb", "1024"] {
            Cli::try_parse_from(["shift-out", command, "--min-size", size]).unwrap();
        }
        Cli::try_parse_from(["shift-out", command, "--risk", "low,medium,high"]).unwrap();
    }
    let err = parse_error(&["clean", "--risk", "low", "--include-medium"]);
    assert!(err.contains("cannot be used with"), "{err}");
}

#[test]
fn clean_risk_selects_exactly_those_levels() {
    let env = Env::new();
    let low = sorted(env.selected(&["low"]));
    let medium = sorted(env.selected(&["medium"]));
    let both = sorted(env.selected(&["low", "medium"]));
    assert!(!low.is_empty() && !medium.is_empty());
    assert_eq!(medium, ["Library/Developer/Xcode/DerivedData"]);

    assert_eq!(sorted(env.dry_run(&[])), low);
    assert_eq!(sorted(env.dry_run(&["--risk", "low"])), low);
    assert_eq!(sorted(env.dry_run(&["--risk", "medium"])), medium);
    assert_eq!(sorted(env.dry_run(&["--risk", "low,medium"])), both);
    assert_eq!(sorted(env.dry_run(&["--risk", "medium,low"])), both);
    assert_eq!(sorted(env.dry_run(&["--include-medium"])), both);

    // The filters are echoed at the top; logs (medium, not regenerable) and the npm cache
    // (medium, managed) match but are only counted.
    let (_, out) = env.run(&["clean", "--risk", "medium"], "");
    assert!(
        out.starts_with("Filters: risk = medium; min size = none; rules = any\n"),
        "{out}"
    );
    assert!(
        out.contains(
            "2 matching item(s) are not cleaned automatically: 1 not removable \
             (managed / inspect only), 1 cannot be recreated (add --include-not-regenerable to \
             select them); see `shift-out junk`."
        ),
        "{out}"
    );
    assert!(!out.contains("HIGH"), "{out}");
    let (_, out) = env.run(&["clean"], "");
    assert!(out.starts_with("Filters: risk = low; min size = none; rules = any\n"), "{out}");
    assert!(!out.contains("matching item(s)"), "{out}");
}

#[test]
fn clean_risk_high_warns_and_takes_irreplaceable_items_only_with_the_opt_in() {
    const BACKUP: &str = "Library/Application Support/MobileSync/Backup";
    const ARCHIVES: &str = "Library/Developer/Xcode/Archives";
    const MODELS: &str = ".ollama/models";
    let env = Env::new();
    // Built-in high-risk rules: both removable, neither can be recreated.
    env.write("Library/Application Support/MobileSync/Backup/device/Manifest.db");
    env.write("Library/Developer/Xcode/Archives/2026/App.xcarchive/Info.plist");
    let high = env.junk_json(&["--risk", "high"]);
    assert_eq!(high.len(), 2);
    assert!(high.iter().all(|c| {
        c.risk == "high" && c.strategy == "remove" && c.regenerability == "not_regenerable"
    }));

    assert!(env.dry_run(&["--risk", "high"]).is_empty());
    // Asked for, so it is announced under the filters; no High item is selected, so it is not
    // repeated in the summary or above the prompt.
    const WARNING: &str = "WARNING: HIGH RISK items are included (--risk high)";
    let (_, out) = env.run(&["clean", "--risk", "high"], "");
    assert_eq!(out.matches(WARNING).count(), 1, "{out}");
    assert!(out.lines().nth(1).unwrap().starts_with(WARNING), "{out}");
    assert!(out.contains("Filters: risk = high;"), "{out}");
    assert!(
        out.contains(
            "2 matching item(s) are not cleaned automatically: 2 cannot be recreated \
             (add --include-not-regenerable to select them)"
        ),
        "{out}"
    );
    assert!(!out.contains("CANNOT BE RECREATED"), "{out}");

    let before = env.listing();
    let (ok, out) = env.run(&["clean", "--risk", "low,high", "--execute"], "no\n");
    assert!(ok);
    assert!(out.contains("Type `yes`"), "{out}");
    assert_eq!(out.matches(WARNING).count(), 1, "{out}");
    assert!(out.starts_with("Filters: risk = low,high;"), "{out}");
    assert_eq!(env.listing(), before);

    // Without the opt-in a real run with High asked for leaves both in place.
    let expected = env.selected(&["low", "high"]);
    assert_eq!(sorted(expected.clone()), sorted(env.selected(&["low"])));
    let (ok, out) = env.run(&["clean", "--risk", "low,high", "--execute", "--yes"], "");
    assert!(ok, "{out}");
    env.assert_only_gone(&expected);
    assert!(env.exists("Library/Application Support/MobileSync/Backup/device/Manifest.db"));
    assert!(env.exists("Library/Developer/Xcode/Archives/2026/App.xcarchive/Info.plist"));
    assert!(env.exists("Library/Logs/x/app.log"));

    // A built-in High rule whose item can be recreated is selected by `--risk high` alone;
    // the opt-in adds the two that cannot. An inspect-only High item is never among them.
    // With a High item selected the warning is repeated in the dry run summary and right
    // above the prompt.
    let env = Env::new();
    env.write("Library/Application Support/MobileSync/Backup/device/Manifest.db");
    env.write("Library/Developer/Xcode/Archives/2026/App.xcarchive/Info.plist");
    env.write_rules(&fixture_rule("fx-inspect", "high", "regenerable", "strategy = \"inspect_only\""));
    env.write(".fixture/fx-inspect/blob");
    env.write(".ollama/models/blobs/sha256-a");
    assert_eq!(env.dry_run(&["--risk", "high"]), [MODELS]);
    let (_, out) = env.run(&["clean", "--risk", "high"], "");
    assert!(out.contains("\nwould delete ") && out.contains("  ~/.ollama/models\n"), "{out}");
    assert_eq!(out.matches(WARNING).count(), 2, "{out}");
    let summary = out.find("DRY RUN").unwrap();
    assert!(out.rfind(WARNING).unwrap() > summary, "{out}");
    assert!(
        out.contains(
            "3 matching item(s) are not cleaned automatically: 1 not removable \
             (managed / inspect only), 2 cannot be recreated (add --include-not-regenerable to \
             select them)"
        ),
        "{out}"
    );
    assert!(!out.contains("CANNOT BE RECREATED"), "{out}");

    let with = ["--risk", "high", "--include-not-regenerable"];
    assert_eq!(sorted(env.dry_run(&with)), sorted(vec![MODELS.into(), BACKUP.into(), ARCHIVES.into()]));
    let (_, out) = env.run(&[&["clean"], &with[..]].concat(), "");
    assert_eq!(out.matches(WARNING).count(), 2, "{out}");
    assert!(out.contains("WARNING: 2 selected item(s) CANNOT BE RECREATED"), "{out}");
    assert!(
        out.contains(
            "1 matching item(s) are not cleaned automatically: 1 not removable \
             (managed / inspect only); see `shift-out junk`."
        ),
        "{out}"
    );

    let before = env.listing();
    let (ok, out) = env.run(&[&["clean"], &with[..], &["--execute"]].concat(), "no\n");
    assert!(ok);
    let prompt = out.find("Type `yes`").expect("prompt shown");
    assert!(out[..prompt].contains("WARNING: 2 selected item(s) CANNOT BE RECREATED"), "{out}");
    assert!(out.contains("Aborted: nothing was changed."), "{out}");
    assert_eq!(env.listing(), before);
    let (ok, out) = env.run(&["clean", "--risk", "high", "--execute"], "no\n");
    assert!(ok);
    let prompt = out.find("Type `yes`").expect("prompt shown");
    let warning = out.rfind(WARNING).unwrap();
    assert!(warning < prompt && out[warning..prompt].lines().count() <= 3, "{out}");
    assert!(out.contains("Aborted: nothing was changed."), "{out}");
    assert_eq!(env.listing(), before);
}

#[test]
fn min_size_includes_an_item_of_exactly_that_size() {
    let env = Env::new();
    let all = env.candidates();
    let cache = all.iter().find(|c| c.path == "Library/Caches/com.example.b").unwrap();
    let size = cache.bytes;
    assert!(all.iter().any(|c| c.bytes < size) && size > 0);

    let at = size.to_string();
    let above = (size + 1).to_string();
    let expect = |min: u64| -> Vec<String> {
        sorted(all.iter().filter(|c| c.bytes >= min).map(|c| c.path.clone()).collect())
    };
    let paths = |cands: Vec<Cand>| sorted(cands.into_iter().map(|c| c.path).collect());

    let listed = paths(env.junk_json(&["--min-size", &at]));
    assert_eq!(listed, expect(size));
    assert!(listed.contains(&cache.path) && listed.len() < all.len());
    let listed = paths(env.junk_json(&["--min-size", &above]));
    assert_eq!(listed, expect(size + 1));
    assert!(!listed.contains(&cache.path));

    assert!(env.dry_run(&["--min-size", &at]).contains(&cache.path));
    assert!(!env.dry_run(&["--min-size", &above]).contains(&cache.path));
    // Units: every fixture is far below 1 KB * 1000.
    assert!(env.dry_run(&["--min-size", "1MB"]).is_empty());
    assert_eq!(sorted(env.dry_run(&["--min-size", "0.001kb"])), sorted(env.selected(&["low"])));
    let (_, out) = env.run(&["clean", "--min-size", "1.5gb"], "");
    assert!(out.starts_with("Filters: risk = low; min size = 1.5 GB; rules = any\n"), "{out}");
    assert!(out.contains("Nothing to clean"), "{out}");
}

/// A cache folder holding one file of its own and one file that is also hard-linked from a
/// project folder, so removing the cache frees only the first. Returns the folder's path
/// relative to the fake home.
fn shared_cache(env: &Env) -> &'static str {
    const CACHE: &str = "Library/Caches/com.example.shared";
    let home = env.home();
    fs::create_dir_all(home.join(CACHE)).unwrap();
    fs::write(home.join(CACHE).join("own.bin"), vec![b'o'; 20_000]).unwrap();
    fs::write(home.join(CACHE).join("blob"), vec![b's'; 300_000]).unwrap();
    // Deeper than the cache's name, so the file tree counts the bytes inside the cache.
    let project = home.join("code/proj/node_modules/pkg/lib/deep");
    fs::create_dir_all(&project).unwrap();
    fs::hard_link(home.join(CACHE).join("blob"), project.join("blob.js")).unwrap();
    CACHE
}

/// The numbers of each candidate in `junk --json <args>`: path relative to the fake home,
/// estimate, size on disk, shared.
fn json_sizes(env: &Env, args: &[&str]) -> Vec<(String, u64, u64, u64)> {
    let (ok, out) = env.run(&[&["junk", "--json"], args].concat(), "");
    assert!(ok, "{out}");
    let home = format!("{}/", env.home().display());
    out.lines()
        .filter(|line| line.starts_with("  {"))
        .map(|line| {
            let path = line.split("\"path\": \"").nth(1).unwrap().split('"').next().unwrap();
            (
                path.strip_prefix(&home).unwrap().to_string(),
                json_u64(line, "estimated_reclaimable_bytes"),
                json_u64(line, "size_on_disk_bytes"),
                json_u64(line, "shared_bytes"),
            )
        })
        .collect()
}

#[test]
fn junk_shows_the_size_on_disk_only_where_it_differs_from_the_estimate() {
    let env = Env::new();
    let cache = shared_cache(&env);

    let sizes = json_sizes(&env, &[]);
    assert!(sizes.len() > 3, "{sizes:?}");
    for (path, estimate, on_disk, shared) in &sizes {
        assert_eq!(*shared, on_disk - estimate, "{path}");
        assert_eq!(*shared > 0, path == cache, "{path}");
    }
    let (_, estimate, on_disk, shared) = sizes.iter().find(|row| row.0 == cache).unwrap().clone();
    assert!(shared >= 300_000 && (20_000..100_000).contains(&estimate), "{sizes:?}");
    // The existing field keeps its name and place; the new ones follow it.
    let (_, json) = env.run(&["junk", "--json"], "");
    let line = json.lines().find(|line| line.contains(cache)).unwrap();
    assert!(
        line.contains(&format!(
            "\"estimated_reclaimable_bytes\": {estimate}, \"size_on_disk_bytes\": {on_disk}, \
             \"shared_bytes\": {shared}, \"cleanup_strategy\": \"remove\""
        )),
        "{line}"
    );

    let (ok, out) = env.run(&["junk"], "");
    assert!(ok);
    assert!(out.contains("   RECLAIM  RISK       RULE                        PATH\n"), "{out}");
    assert!(!out.contains("SIZE"), "{out}");
    // One `on disk:` line in the whole listing, right under the row of the shared cache and
    // above its `why:` line; the row itself shows the estimate.
    let lines: Vec<&str> = out.lines().collect();
    let on_disk_lines: Vec<usize> =
        (0..lines.len()).filter(|&ix| lines[ix].contains("on disk:")).collect();
    assert_eq!(on_disk_lines.len(), 1, "{out}");
    let at = on_disk_lines[0];
    assert!(lines[at - 1].ends_with(&format!("~/{cache}")), "{out}");
    assert!(lines[at - 1].trim_start().starts_with(&human(estimate)), "{out}");
    assert_eq!(
        lines[at],
        format!(
            "            on disk: {} ({} shared through hard links, stays on disk)",
            human(on_disk),
            human(shared)
        )
    );
    assert!(lines[at + 1].starts_with("            why:     "), "{out}");
}

#[test]
fn min_size_compares_the_estimate_not_the_size_on_disk() {
    let env = Env::new();
    let cache = shared_cache(&env);
    let sizes = json_sizes(&env, &[]);
    let (_, estimate, on_disk, _) = sizes.iter().find(|row| row.0 == cache).unwrap().clone();
    // A threshold the size on disk passes and the estimate does not.
    let between = "100000";
    assert!(estimate < 100_000 && on_disk > 100_000, "{estimate} {on_disk}");

    let listed = |min: &str| -> Vec<String> {
        json_sizes(&env, &["--min-size", min]).into_iter().map(|row| row.0).collect()
    };
    assert!(!listed(between).contains(&cache.to_string()));
    assert!(listed(&estimate.to_string()).contains(&cache.to_string()));
    assert!(!listed(&(estimate + 1).to_string()).contains(&cache.to_string()));

    assert!(!env.dry_run(&["--min-size", between]).contains(&cache.to_string()));
    assert!(env.dry_run(&["--min-size", &estimate.to_string()]).contains(&cache.to_string()));
}

#[test]
fn clean_words_its_totals_as_estimates_and_shows_the_size_on_disk_where_it_differs() {
    let env = Env::new();
    let cache = shared_cache(&env);
    let before = env.listing();
    let sizes = json_sizes(&env, &[]);
    let (_, estimate, on_disk, shared) = sizes.iter().find(|row| row.0 == cache).unwrap().clone();
    let low = env.selected(&["low"]);
    let n = low.len();
    assert!(low.contains(&cache.to_string()));
    let total: u64 = sizes.iter().filter(|row| low.contains(&row.0)).map(|row| row.1).sum();
    let detail = |indent: usize| {
        format!(
            "{:indent$}on disk: {} ({} shared through hard links, stays on disk)\n",
            "",
            human(on_disk),
            human(shared)
        )
    };

    // Dry run: the item's line shows the estimate, the next line the size on disk.
    let (ok, out) = env.run(&["clean"], "");
    assert!(ok);
    assert_eq!(out.matches("on disk:").count(), 1, "{out}");
    let row = format!("would delete  {:>10}  low        ~/{cache}\n{}", human(estimate), detail(14));
    assert!(out.contains(&row), "{out}");
    assert!(
        out.contains(&format!(
            "\nDRY RUN: nothing was changed. {n} of {n} item(s) would be deleted permanently, \
             estimated to free {}.\n",
            human(total)
        )),
        "{out}"
    );
    let (_, out) = env.run(&["clean", "--trash"], "");
    assert!(
        out.contains(&format!(
            "{n} of {n} item(s) would be moved to the Trash, estimated to free {} once the \
             Trash is emptied.\n",
            human(total)
        )),
        "{out}"
    );

    // The plan above the prompt: the same extra line, and a total worded as an estimate.
    let (ok, out) = env.run(&["clean", "--execute"], "no\n");
    assert!(ok);
    assert_eq!(out.matches("on disk:").count(), 1, "{out}");
    let row = format!("{:>10}  low        ~/{cache}\n{}", human(estimate), detail(12));
    assert!(out.contains(&row), "{out}");
    let total_line = format!("{:>10}  estimated to free, {n} item(s)\n", human(total));
    assert!(out.contains(&total_line), "{out}");
    assert!(out.find(&total_line).unwrap() < out.find("Type `yes`").unwrap(), "{out}");
    assert!(out.contains("Aborted: nothing was changed."), "{out}");
    assert_eq!(env.listing(), before);
    assert_eq!(env.removed_count(), 0);
}

#[test]
fn rule_filters_junk_and_clean_and_is_repeatable() {
    let env = Env::new();
    let one = env.junk_json(&["--rule", "app-caches"]);
    assert_eq!(one.len(), 2);
    assert!(one.iter().all(|c| c.rule_id == "app-caches"));
    let two = env.junk_json(&["--rule", "app-caches", "--rule", "xcode-derived-data"]);
    assert_eq!(two.len(), 3);
    assert!(two.iter().any(|c| c.rule_id == "xcode-derived-data"));

    // All three filters together, in the table and in JSON.
    let combined = ["--rule", "app-caches", "--rule", "npm-cache", "--risk", "medium", "--min-size", "1"];
    let json = env.junk_json(&combined);
    assert_eq!(json.len(), 1);
    assert_eq!(json[0].path, ".npm/_cacache");
    let (_, out) = env.run(&[&["junk"], &combined[..]].concat(), "");
    assert!(
        out.starts_with("Filters: risk = medium; min size = 1 B; rules = app-caches,npm-cache\n"),
        "{out}"
    );
    assert!(out.contains("~/.npm/_cacache") && !out.contains("com.example"), "{out}");
    assert!(!out.contains("would move"), "{out}");
    let (_, out) = env.run(&["junk", "--risk", "high"], "");
    assert!(out.contains("No junk candidates found"), "{out}");

    let caches = ["Library/Caches/com.example.a", "Library/Caches/com.example.b"].map(String::from);
    assert_eq!(sorted(env.dry_run(&["--rule", "app-caches"])), caches);
    // The rule is medium risk, the default risk is low: nothing, and it says which filters applied.
    assert!(env.dry_run(&["--rule", "xcode-derived-data"]).is_empty());
    let (_, out) = env.run(&["clean", "--rule", "xcode-derived-data"], "");
    assert!(
        out.starts_with("Filters: risk = low; min size = none; rules = xcode-derived-data\n"),
        "{out}"
    );
    assert_eq!(
        sorted(env.dry_run(&["--rule", "xcode-derived-data", "--rule", "app-caches", "--risk", "low,medium"])),
        [&caches[..], &["Library/Developer/Xcode/DerivedData".to_string()]].concat()
    );
}

#[test]
fn unknown_rule_id_is_an_error_and_removes_nothing() {
    let env = Env::new();
    let before = env.listing();
    for args in [
        &["clean", "--rule", "app-cache", "--execute", "--yes"][..],
        &["clean", "--rule", "app-caches", "--rule", "nope", "--execute", "--yes"],
        &["clean", "--rule", "nope"],
        &["junk", "--rule", "nope"],
        &["junk", "--json", "--rule", "nope"],
    ] {
        let err = env.run_with_home(&env.home(), args, "").unwrap_err();
        assert!(err.contains("unknown rule id `"), "{err}");
        assert!(err.contains("nothing was selected for it"), "{err}");
        assert!(err.contains("app-caches"), "known ids are listed: {err}");
    }
    assert_eq!(env.listing(), before);
    assert_eq!(env.removed_count(), 0);
    let (_, history) = env.run(&["history"], "");
    assert!(history.contains("No cleanup runs recorded"), "{history}");
}

#[test]
fn clean_execute_with_filters_removes_exactly_the_selected_set() {
    let env = Env::new();
    let derived = env
        .candidates()
        .into_iter()
        .find(|c| c.rule_id == "xcode-derived-data")
        .unwrap();
    let min = derived.bytes.to_string();
    let args = ["--risk", "low,medium", "--rule", "xcode-derived-data", "--rule", "app-caches", "--min-size", &min];
    let expected = env.dry_run(&args);
    assert!(expected.contains(&derived.path));
    assert!(expected.len() < env.selected(&["low", "medium"]).len(), "{expected:?}");
    assert!(!expected.contains(&"Library/Caches/com.example.a".to_string()), "{expected:?}");

    let (ok, out) = env.run(&[&["clean"], &args[..], &["--execute", "--yes"]].concat(), "");
    assert!(ok, "{out}");
    assert!(out.starts_with(&format!(
        "Filters: risk = low,medium; min size = {}; rules = xcode-derived-data,app-caches\n",
        out.split("min size = ").nth(1).unwrap().split(';').next().unwrap()
    )), "{out}");
    assert!(!out.contains("Type `yes`"), "{out}");
    assert!(out.contains(&format!("deleted permanently, {} item(s)", expected.len())), "{out}");
    env.assert_only_gone(&expected);
}

const CACHE_A: &str = "Library/Caches/com.example.a";
const CACHE_B: &str = "Library/Caches/com.example.b";
const DERIVED: &str = "Library/Developer/Xcode/DerivedData";

const EXTRA_RULE: &str = r#"
[[rule]]
id = "my-tool-cache"
name = "My Tool Cache"
category = "cache"
enabled = true

[rule.match]
path = "~/.mytool/cache"

[rule.assessment]
risk = "low"
regenerability = "regenerable"
reason = "Cache of my own tool"
side_effect = "Rebuilt on next run"

[rule.cleanup]
strategy = "move_to_trash"
requires_confirmation = true
"#;

fn risk_of(cands: &[Cand], path: &str) -> Option<String> {
    cands.iter().find(|c| c.path == path).map(|c| c.risk.clone())
}

#[test]
fn override_raising_a_rule_takes_it_out_of_the_default_clean() {
    let env = Env::new();
    assert!(env.dry_run(&[]).contains(&CACHE_A.to_string()));
    env.write_rules("[[override]]\nrule = \"app-caches\"\nrisk = \"high\"\n");

    let cands = env.candidates();
    assert_eq!(risk_of(&cands, CACHE_A).as_deref(), Some("high"));
    assert_eq!(risk_of(&cands, CACHE_B).as_deref(), Some("high"));
    let (_, table) = env.run(&["junk"], "");
    assert!(table.contains("Risk set to High in rules.local.toml"), "{table}");

    let selected = env.dry_run(&[]);
    assert!(!selected.is_empty(), "other low-risk items are still selected");
    assert!(!selected.iter().any(|p| p.starts_with("Library/Caches/com.example")), "{selected:?}");

    let (_, out) = env.run(&["clean"], "");
    let mut lines = out.lines();
    assert!(lines.next().unwrap().starts_with("Filters: "), "{out}");
    assert_eq!(
        lines.next().unwrap(),
        format!(
            "User rules in effect: {} (1 override(s), 0 ignore(s), 0 extra rule(s))",
            env.rules_file().display()
        ),
        "{out}"
    );

    let (ok, _) = env.run(&["clean", "--execute", "--yes"], "");
    assert!(ok);
    assert!(env.exists("Library/Caches/com.example.a/data.bin"));
    assert!(env.exists("Library/Caches/com.example.b/sub/blob"));
}

#[test]
fn override_lowering_a_rule_puts_it_into_the_default_clean() {
    let env = Env::new();
    assert!(!env.dry_run(&[]).contains(&DERIVED.to_string()));
    // Logs are medium too, but not regenerable: lowering them must not make them cleanable.
    env.write_rules(
        "[[override]]\nrule = \"xcode-derived-data\"\nrisk = \"low\"\n\n\
         [[override]]\nrule = \"user-logs\"\nrisk = \"low\"\n",
    );
    assert_eq!(risk_of(&env.candidates(), DERIVED).as_deref(), Some("low"));
    let selected = env.dry_run(&[]);
    assert!(selected.contains(&DERIVED.to_string()), "{selected:?}");
    assert!(!selected.iter().any(|p| p.starts_with("Library/Logs")), "{selected:?}");

    let (ok, out) = env.run(&["clean", "--execute", "--yes"], "");
    assert!(ok, "{out}");
    env.assert_only_gone(&selected);
    assert!(!env.exists(DERIVED));
    assert!(env.exists("Library/Logs/x/app.log"));
}

#[test]
fn ignored_path_is_neither_listed_nor_cleaned() {
    let env = Env::new();
    let before = env.candidates().len();
    env.write_rules("[[ignore]]\npath = \"~/Library/Caches/com.example.a\"\n");

    let cands = env.candidates();
    assert_eq!(cands.len(), before - 1);
    assert!(risk_of(&cands, CACHE_A).is_none());
    assert!(risk_of(&cands, CACHE_B).is_some());
    let (_, table) = env.run(&["junk"], "");
    assert!(!table.contains("com.example.a") && table.contains("com.example.b"), "{table}");

    let selected = env.dry_run(&[]);
    assert!(!selected.contains(&CACHE_A.to_string()) && selected.contains(&CACHE_B.to_string()));
    let (_, out) = env.run(&["clean"], "");
    assert!(out.contains("(0 override(s), 1 ignore(s), 0 extra rule(s))"), "{out}");

    let (ok, out) = env.run(&["clean", "--execute", "--yes"], "");
    assert!(ok, "{out}");
    env.assert_only_gone(&selected);
    assert!(env.exists("Library/Caches/com.example.a/data.bin"));
}

#[test]
fn broken_rules_file_stops_everything_before_scanning() {
    let env = Env::new();
    let before = env.listing();
    let file = env.rules_file().display().to_string();
    for (text, expected) in [
        ("this is not toml [[", "TOML"),
        ("[[override]]\nrule = \"app-caches\"\nrisk = \"low\"\ncommand = \"rm -rf\"\n", "command"),
        ("[[override]]\nrule = \"app-caches\"\nrisk = \"sky-high\"\n", "sky-high"),
        ("[[ignore]]\npath = \"~/Library/../Documents\"\n", ".."),
        // A built-in Protected rule cannot be overridden, whatever the new risk.
        ("[[override]]\nrule = \"vm-swap-sleepimage\"\nrisk = \"low\"\n", "Protected"),
        ("[[override]]\nrule = \"system-temp-folders\"\nrisk = \"protected\"\n", "Protected"),
    ] {
        env.write_rules(text);
        for args in [
            &["clean", "--execute", "--yes"][..],
            &["clean", "--include-medium", "--execute", "--yes"],
            &["clean"],
            &["junk"],
            &["junk", "--json"],
            &["rules"],
            &["rules", "set-risk", "app-caches", "high"],
            &["rules", "ignore", "/somewhere"],
        ] {
            let err = env.err(args);
            assert!(err.contains(&file), "{args:?} must name the file: {err}");
            assert!(err.contains(expected) || expected == "TOML", "{args:?}: {err}");
        }
        assert_eq!(env.rules_text().as_deref(), Some(text), "the broken file is left as it is");
    }
    assert_eq!(env.listing(), before);
    assert_eq!(env.removed_count(), 0);
    env.write_rules("");
    let (_, history) = env.run(&["history"], "");
    assert!(history.contains("No cleanup runs recorded"), "{history}");
}

/// Runs the real binary, for exit codes and stderr. Read-only commands only.
fn binary(env: &Env, args: &[&str]) -> std::process::Output {
    assert!(!args.contains(&"--execute"), "the real binary must never clean");
    std::process::Command::new(env!("CARGO_BIN_EXE_shift-out"))
        .arg("--home")
        .arg(env.home())
        .arg("--db")
        .arg(env.side_dir.path().join("history.db"))
        .arg("--rules")
        .arg(env.rules_file())
        .arg("--cache-dir")
        .arg(env.cache_dir())
        .args(args)
        .output()
        .unwrap()
}

#[test]
fn override_for_an_unknown_rule_is_a_warning_and_the_run_continues() {
    let env = Env::new();
    let plain = binary(&env, &["junk", "--json"]);
    assert!(plain.status.success());
    assert!(!String::from_utf8_lossy(&plain.stderr).contains("warning"));

    env.write_rules("[[override]]\nrule = \"renamed-rule\"\nrisk = \"high\"\n");
    let output = binary(&env, &["junk", "--json"]);
    assert!(output.status.success());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("warning: ") && stderr.contains("unknown rule `renamed-rule`"), "{stderr}");
    assert_eq!(output.stdout, plain.stdout, "the override has no effect and stdout stays clean");
    assert_eq!(sorted(env.dry_run(&[])), sorted(env.selected(&["low"])));

    // Exit codes of the fail-closed paths.
    env.write_rules("not toml [[");
    for args in [&["junk"][..], &["clean"], &["rules"]] {
        let output = binary(&env, args);
        assert_eq!(output.status.code(), Some(2), "{args:?}");
        assert!(output.stdout.is_empty(), "{args:?}");
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(stderr.contains(env.rules_file().to_str().unwrap()), "{stderr}");
    }
}

#[test]
fn user_defined_rule_is_detected_and_accepted_by_rule_filter() {
    let env = Env::new();
    env.write(".mytool/cache/blob");
    assert!(env.err(&["junk", "--rule", "my-tool-cache"]).contains("unknown rule id"));

    env.write_rules(EXTRA_RULE);
    let cands = env.junk_json(&["--rule", "my-tool-cache"]);
    assert_eq!(cands.len(), 1);
    assert_eq!((cands[0].path.as_str(), cands[0].rule_id.as_str()), (".mytool/cache", "my-tool-cache"));
    assert_eq!(env.dry_run(&["--rule", "my-tool-cache"]), [".mytool/cache"]);
    let (_, out) = env.run(&["clean", "--rule", "my-tool-cache"], "");
    assert!(out.contains("(0 override(s), 0 ignore(s), 1 extra rule(s))"), "{out}");
    assert!(env.err(&["clean", "--rule", "my-tool-cach"]).contains("my-tool-cache"));

    let (_, list) = env.run(&["rules"], "");
    let line = list.lines().find(|l| l.starts_with("my-tool-cache ")).unwrap();
    assert!(line.ends_with("user-defined"), "{line}");

    // Editing through the CLI keeps the hand-written rule.
    env.run(&["rules", "set-risk", "my-tool-cache", "medium"], "");
    assert!(env.rules_text().unwrap().contains("[[rule]]"));
    assert!(env.dry_run(&["--rule", "my-tool-cache"]).is_empty());
    assert_eq!(env.dry_run(&["--rule", "my-tool-cache", "--risk", "medium"]), [".mytool/cache"]);
}

#[test]
fn rules_set_risk_and_reset() {
    let env = Env::new();
    assert_eq!(env.rules_text(), None);

    // Refused without creating the file.
    for (args, expected) in [
        (&["rules", "set-risk", "vm-swap-sleepimage", "low"][..], "`vm-swap-sleepimage` is a Protected rule"),
        (&["rules", "set-risk", "system-temp-folders", "protected"], "is a Protected rule"),
        (&["rules", "set-risk", "app-cache", "high"], "unknown rule id `app-cache`"),
    ] {
        let err = env.err(args);
        assert!(err.contains(expected) && err.contains("othing was changed"), "{err}");
        assert_eq!(env.rules_text(), None);
    }
    assert!(parse_error(&["rules", "set-risk", "app-caches", "extreme"])
        .contains("accepted levels are low, medium, high, protected"));

    let (ok, out) = env.run(&["rules", "set-risk", "app-caches", "high"], "");
    assert!(ok);
    assert!(out.contains("app-caches: risk low -> high (default low)"), "{out}");
    assert!(out.contains(&format!("Saved {}", env.rules_file().display())), "{out}");
    assert_eq!(risk_of(&env.candidates(), CACHE_A).as_deref(), Some("high"));
    assert!(!env.dry_run(&[]).contains(&CACHE_A.to_string()));

    // Replaces the override; a rule may be raised to protected.
    let (_, out) = env.run(&["rules", "set-risk", "app-caches", "protected"], "");
    assert!(out.contains("app-caches: risk high -> protected (default low)"), "{out}");
    assert_eq!(env.rules_text().unwrap().matches("[[override]]").count(), 1);
    assert_eq!(risk_of(&env.candidates(), CACHE_A).as_deref(), Some("protected"));
    let (_, list) = env.run(&["rules"], "");
    let line = list.lines().find(|l| l.starts_with("app-caches ")).unwrap();
    assert_eq!(line.split_whitespace().collect::<Vec<_>>(), ["app-caches", "cache", "low", "protected", "overridden"]);

    // The refusals leave an existing file byte-identical.
    let saved = env.rules_text();
    env.err(&["rules", "set-risk", "vm-swap-sleepimage", "low"]);
    env.err(&["rules", "set-risk", "nope", "low"]);
    assert_eq!(env.rules_text(), saved);

    let (_, out) = env.run(&["rules", "reset", "app-caches"], "");
    assert!(out.contains("app-caches: override removed, risk is back to low"), "{out}");
    assert_eq!(risk_of(&env.candidates(), CACHE_A).as_deref(), Some("low"));
    assert!(env.dry_run(&[]).contains(&CACHE_A.to_string()));
    let saved = env.rules_text();
    let (ok, out) = env.run(&["rules", "reset", "app-caches"], "");
    assert!(ok);
    assert!(out.contains("No override for `app-caches`") && out.contains("nothing was changed"), "{out}");
    assert_eq!(env.rules_text(), saved);
}

#[test]
fn rules_ignore_and_unignore() {
    let env = Env::new();
    let under_home = env.home().join("Library/Caches/com.example.a/");
    let (ok, out) = env.run(&["rules", "ignore", under_home.to_str().unwrap()], "");
    assert!(ok);
    assert!(out.contains("Ignoring ~/Library/Caches/com.example.a\n"), "{out}");
    assert!(env.rules_text().unwrap().contains("path = \"~/Library/Caches/com.example.a\""));
    assert!(risk_of(&env.candidates(), CACHE_A).is_none());
    assert!(!env.dry_run(&[]).contains(&CACHE_A.to_string()));

    // Already there, in either spelling.
    let saved = env.rules_text();
    let (_, out) = env.run(&["rules", "ignore", "~/Library/Caches/com.example.a"], "");
    assert!(out.contains("already ignored"), "{out}");
    assert_eq!(env.rules_text(), saved);

    // `..` is rejected in every form, and nothing is written.
    let dotdot = env.home().join("Library/../Documents");
    for path in [dotdot.to_str().unwrap(), "~/Library/../Documents", "../somewhere", "a/../b"] {
        let err = env.err(&["rules", "ignore", path]);
        assert!(err.contains(".."), "{err}");
        assert_eq!(env.rules_text(), saved);
    }

    // Outside home stays absolute; relative is resolved against the current directory.
    env.run(&["rules", "ignore", "/opt/somewhere/cache"], "");
    env.run(&["rules", "ignore", "./rel/dir"], "");
    let cwd = std::env::current_dir().unwrap();
    let (_, list) = env.run(&["rules"], "");
    let tail = &list[list.find("Ignored paths:").unwrap()..];
    assert_eq!(
        tail.lines().skip(1).take(3).map(str::trim).collect::<Vec<_>>(),
        ["~/Library/Caches/com.example.a", "/opt/somewhere/cache", cwd.join("rel/dir").to_str().unwrap()],
        "{list}"
    );
    assert!(list.trim_end().ends_with(&format!("Rules file: {}", env.rules_file().display())), "{list}");

    let (_, out) = env.run(&["rules", "unignore", under_home.to_str().unwrap()], "");
    assert!(out.contains("No longer ignoring ~/Library/Caches/com.example.a"), "{out}");
    assert!(risk_of(&env.candidates(), CACHE_A).is_some());
    env.run(&["rules", "unignore", "rel/dir"], "");
    let text = env.rules_text().unwrap();
    assert_eq!(text.matches("[[ignore]]").count(), 1, "{text}");
    assert!(text.contains("/opt/somewhere/cache"), "{text}");

    let saved = env.rules_text();
    let (ok, out) = env.run(&["rules", "unignore", "/never/added"], "");
    assert!(ok);
    assert!(out.contains("/never/added is not in the ignore list"), "{out}");
    assert_eq!(env.rules_text(), saved);
}

#[test]
fn rules_list_json_and_path() {
    let env = Env::new();
    let (ok, out) = env.run(&["rules", "path"], "");
    assert!(ok);
    assert_eq!(out, format!("{}\n", env.rules_file().display()));
    // Without --rules the file follows --home.
    let home = env.home();
    let cli = Cli::try_parse_from(["shift-out", "--home", home.to_str().unwrap(), "rules", "path"]).unwrap();
    let mut default = Vec::new();
    run(&cli, &env.platform, &mut "".as_bytes(), &mut default).unwrap();
    assert_eq!(
        String::from_utf8(default).unwrap(),
        format!("{}/Library/Application Support/shift-out/rules.local.toml\n", home.display())
    );

    let (_, table) = env.run(&["rules"], "");
    assert!(table.starts_with("ID "), "{table}");
    assert!(table.contains("Ignored paths:\n  (none)"), "{table}");
    assert!(table.trim_end().ends_with("(not created yet)"), "{table}");
    assert_eq!(env.run(&["rules", "list"], "").1, table);
    assert_eq!(env.rules_text(), None, "listing never creates the file");

    env.write_rules(&format!(
        "[[override]]\nrule = \"app-caches\"\nrisk = \"medium\"\n\n\
         [[ignore]]\npath = \"~/a \\\"quoted\\\" dir\"\n\n[[ignore]]\npath = \"/b\"\n{EXTRA_RULE}"
    ));
    let (ok, json) = env.run(&["rules", "--json"], "");
    assert!(ok);
    assert_eq!(env.run(&["rules", "list", "--json"], "").1, json);
    let table = env.run(&["rules"], "").1;
    let known = table.lines().skip(1).take_while(|line| !line.is_empty()).count();
    let rows: Vec<&str> = json.lines().filter(|line| line.starts_with("    {\"id\": ")).collect();
    assert_eq!(rows.len(), known);
    assert!(rows.len() > 40);
    assert!(json.starts_with("{\n  \"file\": \"") && json.ends_with("]\n}\n"), "{json}");
    // Every row but the last ends with a comma; every row has the same keys.
    for (i, row) in rows.iter().enumerate() {
        assert_eq!(row.ends_with("},"), i + 1 < rows.len(), "{row}");
        for key in ["\"name\": \"", "\"category\": \"", "\"default_risk\": \"", "\"risk\": \"", "\"cleanup_strategy\": \"", "\"overridden\": ", "\"user_defined\": "] {
            assert_eq!(row.matches(key).count(), 1, "{row}");
        }
    }
    let row = rows.iter().find(|r| r.contains("\"id\": \"app-caches\"")).unwrap();
    assert!(row.contains("\"default_risk\": \"low\", \"risk\": \"medium\", \"cleanup_strategy\": \"remove\", \"overridden\": true, \"user_defined\": false"), "{row}");
    let row = rows.iter().find(|r| r.contains("\"id\": \"my-tool-cache\"")).unwrap();
    assert!(row.contains("\"overridden\": false, \"user_defined\": true"), "{row}");
    assert!(json.contains("  \"ignores\": [\"~/a \\\"quoted\\\" dir\", \"/b\"]\n"), "{json}");
    // If python3 is around, let a real parser have the last word.
    if let Ok(mut child) = std::process::Command::new("python3")
        .args(["-I", "-c", "import json,sys; d=json.load(sys.stdin); assert len(d['rules'])>40 and len(d['ignores'])==2"])
        .stdin(std::process::Stdio::piped())
        .spawn()
    {
        use std::io::Write;
        child.stdin.take().unwrap().write_all(json.as_bytes()).unwrap();
        assert!(child.wait().unwrap().success(), "python3 could not parse:\n{json}");
    }
}

#[test]
fn clean_hints_at_the_risk_level_when_rule_alone_selects_nothing() {
    let env = Env::new();
    let hint = "Hint: these rules have candidates above the default `low` risk; add `--risk medium` to select them.";
    let (_, out) = env.run(&["clean", "--rule", "xcode-derived-data"], "");
    assert!(out.contains("Nothing to clean") && out.contains(hint), "{out}");
    let (_, out) = env.run(&["clean", "--rule", "xcode-derived-data", "--execute", "--yes"], "");
    assert!(out.contains(hint), "{out}");
    assert_eq!(env.removed_count(), 0);

    for args in [
        // The risk was chosen explicitly.
        &["clean", "--rule", "xcode-derived-data", "--risk", "low"][..],
        // Something is selected.
        &["clean", "--rule", "xcode-derived-data", "--rule", "app-caches"],
        &["clean", "--rule", "xcode-derived-data", "--include-medium"],
        // Medium, but managed or not regenerable: a higher risk level would not help.
        &["clean", "--rule", "npm-cache"],
        &["clean", "--rule", "user-logs"],
        // No --rule.
        &["clean", "--min-size", "1GB"],
        // The candidate is below --min-size anyway.
        &["clean", "--rule", "xcode-derived-data", "--min-size", "1GB"],
    ] {
        let (_, out) = env.run(args, "");
        assert!(!out.contains("Hint:"), "{args:?}:\n{out}");
    }
}

// --- application-layer parity: not-regenerable opt-in, saved scans, categories ---

/// A user rule matching `~/.fixture/<id>`, so these tests do not depend on built-in rules.
fn fixture_rule(id: &str, risk: &str, regenerability: &str, cleanup: &str) -> String {
    format!(
        "\n[[rule]]\nid = \"{id}\"\nname = \"Fixture {id}\"\ncategory = \"other\"\nenabled = true\n\n\
         [rule.match]\npath = \"~/.fixture/{id}\"\n\n\
         [rule.assessment]\nrisk = \"{risk}\"\nregenerability = \"{regenerability}\"\n\
         reason = \"Fixture\"\nside_effect = \"None\"\n\n\
         [rule.cleanup]\n{cleanup}\nrequires_confirmation = true\n"
    )
}

const REMOVE: &str = "strategy = \"remove\"";

#[test]
fn not_regenerable_items_need_the_opt_in_and_are_listed_with_a_warning() {
    let env = Env::new();
    env.write_rules(&format!(
        "{}{}",
        fixture_rule("fx-cache", "low", "regenerable", REMOVE),
        fixture_rule("fx-logs", "low", "not_regenerable", REMOVE)
    ));
    env.write(".fixture/fx-cache/blob");
    env.write(".fixture/fx-logs/app.log");
    let rules = ["--rule", "fx-cache", "--rule", "fx-logs"];
    let with = [&rules[..], &["--include-not-regenerable"]].concat();

    // Without the flag: left alone, with the reason and the flag that would include it.
    assert_eq!(env.dry_run(&rules), [".fixture/fx-cache"]);
    let (_, out) = env.run(&[&["clean"], &rules[..]].concat(), "");
    assert!(
        out.contains(
            "1 matching item(s) are not cleaned automatically: 1 cannot be recreated (add \
             --include-not-regenerable to select them); see `shift-out junk`."
        ),
        "{out}"
    );
    assert!(!out.contains("CANNOT BE RECREATED") && !out.contains("are included"), "{out}");

    // With it: selected, announced under the filters, and listed under a warning.
    assert_eq!(sorted(env.dry_run(&with)), [".fixture/fx-cache", ".fixture/fx-logs"]);
    let (_, out) = env.run(&[&["clean"], &with[..]].concat(), "");
    assert_eq!(
        out.lines().nth(1).unwrap(),
        "Items that cannot be recreated are included (--include-not-regenerable).",
        "{out}"
    );
    let warning = out
        .find("WARNING: 1 selected item(s) CANNOT BE RECREATED (--include-not-regenerable).")
        .expect("warning shown");
    assert!(warning > out.find("DRY RUN").unwrap(), "{out}");
    let listed: Vec<&str> = out[warning..].lines().skip(1).take(2).collect();
    assert!(listed[0].ends_with("  ~/.fixture/fx-logs"), "{out}");
    assert_eq!(listed[1], "Re-run with --execute to do it.", "{out}");
    assert!(!out.contains("matching item(s)"), "{out}");

    // The same warning and list are right above the prompt.
    let before = env.listing();
    let (ok, out) = env.run(&[&["clean"], &with[..], &["--execute"]].concat(), "no\n");
    assert!(ok);
    let prompt = out.find("Type `yes`").expect("prompt shown");
    let warning = out.find("CANNOT BE RECREATED").expect("warning shown");
    assert!(warning < prompt, "{out}");
    assert!(out[warning..prompt].contains("  ~/.fixture/fx-logs\n"), "{out}");
    assert!(out[warning..prompt].lines().count() <= 4, "{out}");
    assert_eq!(env.listing(), before);

    // `junk` lists the item either way; the flag only changes the closing line.
    let would_move = |out: &str| -> usize {
        let rest = out.split("would delete ").nth(1).unwrap();
        rest.split(' ').next().unwrap().parse().unwrap()
    };
    let (_, plain) = env.run(&["junk"], "");
    let (_, counted) = env.run(&["junk", "--include-not-regenerable"], "");
    assert!(plain.contains("~/.fixture/fx-logs") && counted.contains("~/.fixture/fx-logs"));
    assert!(plain.contains("`shift-out clean` would delete "), "{plain}");
    assert!(counted.contains("`shift-out clean --include-not-regenerable` would delete "), "{counted}");
    assert!(counted.contains("including items that cannot be recreated"), "{counted}");
    assert_eq!(would_move(&counted), would_move(&plain) + 1);

    // Executed without the flag the log stays; with it, it goes.
    let (ok, _) = env.run(&[&["clean"], &rules[..], &["--execute", "--yes"]].concat(), "");
    assert!(ok);
    assert!(!env.exists(".fixture/fx-cache") && env.exists(".fixture/fx-logs/app.log"));
    let (ok, out) = env.run(&[&["clean"], &with[..], &["--execute", "--yes"]].concat(), "");
    assert!(ok, "{out}");
    assert!(!env.exists(".fixture/fx-logs"));
    assert_eq!(env.removed_count(), 2);
}

#[test]
fn protected_managed_and_inspect_only_items_stay_with_every_flag_on() {
    let env = Env::new();
    env.write_rules(&format!(
        "{}{}{}{}",
        fixture_rule("fx-cache", "low", "regenerable", REMOVE),
        fixture_rule("fx-protected", "protected", "regenerable", REMOVE),
        fixture_rule(
            "fx-managed",
            "low",
            "regenerable",
            "strategy = \"managed\"\nmanaged_action = \"docker_prune\""
        ),
        fixture_rule("fx-inspect", "high", "not_regenerable", "strategy = \"inspect_only\""),
    ));
    let never = ["fx-protected", "fx-managed", "fx-inspect"];
    for id in never.iter().chain(&["fx-cache"]) {
        env.write(&format!(".fixture/{id}/blob"));
    }
    let listed = env.junk_json(&[]);
    for id in never {
        assert!(listed.iter().any(|c| c.rule_id == id), "{id} is a candidate");
    }

    let all_on = ["--risk", "low,medium,high", "--include-not-regenerable", "--min-size", "0"];
    let fixtures = ["--rule", "fx-cache", "--rule", "fx-protected", "--rule", "fx-managed", "--rule", "fx-inspect"];
    let args = [&all_on[..], &fixtures[..]].concat();
    assert_eq!(env.dry_run(&args), [".fixture/fx-cache"]);
    let (_, out) = env.run(&[&["clean"], &args[..]].concat(), "");
    // Protected is not a level `--risk` accepts, so it never even matches.
    assert!(
        out.contains(
            "2 matching item(s) are not cleaned automatically: 2 not removable \
             (managed / inspect only); see `shift-out junk`."
        ),
        "{out}"
    );

    let (ok, out) = env.run(&[&["clean"], &all_on[..], &["--execute", "--yes"]].concat(), "");
    assert!(ok, "{out}");
    assert!(!env.exists(".fixture/fx-cache"));
    for id in never {
        assert!(env.exists(&format!(".fixture/{id}/blob")), "{id} must never be removed");
    }
    assert!(env.exists(".npm/_cacache/index/entry"));
}

const LATER_CACHE: &str = "Library/Caches/com.example.later";
const SAVED_NOTE: &str = "Using the scan saved ";

#[test]
fn saved_scan_serves_the_saved_tree_and_a_plain_run_rescans() {
    let env = Env::new();
    assert_eq!(env.saved_scans(), 0);
    let (_, first) = env.run(&["scan"], "");
    assert!(!first.contains(SAVED_NOTE), "{first}");
    assert_eq!(env.saved_scans(), 1);

    // Added after the scan was saved.
    env.write(&format!("{LATER_CACHE}/blob"));
    env.write("later-top/blob");

    let (_, out) = env.run(&["scan", "--saved-scan"], "");
    let note = out.lines().next().unwrap();
    assert!(note.starts_with(SAVED_NOTE) && note.contains(" ago ("), "{out}");
    assert!(note.ends_with("UTC); run without --saved-scan to rescan"), "{out}");
    assert!(!out.contains("later-top"), "{out}");
    assert_eq!(out.split_once("\n\n").unwrap().1, first, "the saved tree is what was scanned");

    let (_, out) = env.run(&["junk", "--saved-scan"], "");
    assert!(out.starts_with(SAVED_NOTE), "{out}");
    assert!(out.contains("com.example.a") && !out.contains("com.example.later"), "{out}");
    // JSON stays clean: the note goes to stderr.
    let json = binary(&env, &["junk", "--json", "--saved-scan"]);
    assert!(json.stdout.starts_with(b"[\n"));
    assert!(!String::from_utf8_lossy(&json.stdout).contains("com.example.later"));
    assert!(String::from_utf8_lossy(&json.stderr).contains(SAVED_NOTE));

    let (_, out) = env.run(&["clean", "--saved-scan"], "");
    assert!(out.starts_with("Filters: risk = low;"), "{out}");
    assert!(out.lines().nth(2).unwrap().starts_with(SAVED_NOTE), "{out}");
    assert!(out.contains("com.example.a") && !out.contains("com.example.later"), "{out}");

    // Without the flag the disk is walked again, and that scan replaces the saved one.
    let (_, out) = env.run(&["junk"], "");
    assert!(!out.contains(SAVED_NOTE) && out.contains("com.example.later"), "{out}");
    assert_eq!(env.saved_scans(), 1);
    let (_, out) = env.run(&["junk", "--saved-scan"], "");
    assert!(out.starts_with(SAVED_NOTE) && out.contains("com.example.later"), "{out}");
    let (_, out) = env.run(&["scan"], "");
    assert!(!out.contains(SAVED_NOTE) && out.contains("later-top"), "{out}");
}

#[test]
fn saved_scan_with_nothing_saved_scans_and_saves() {
    for command in ["scan", "junk", "clean"] {
        let env = Env::new();
        let (ok, out) = env.run(&[command, "--saved-scan"], "");
        assert!(ok);
        assert!(!out.contains(SAVED_NOTE), "{command}:\n{out}");
        assert!(out.contains("com.example.a") || command == "scan", "{command}:\n{out}");
        assert_eq!(env.saved_scans(), 1, "{command}");
    }
    // Each root has its own saved scan.
    let env = Env::new();
    env.run(&["scan"], "");
    let library = env.home().join("Library");
    let (_, out) = env.run(&["junk", library.to_str().unwrap(), "--saved-scan"], "");
    assert!(!out.contains(SAVED_NOTE) && out.contains("com.example.a"), "{out}");
    assert_eq!(env.saved_scans(), 2);
}

#[test]
fn real_cleanup_leaves_the_saved_scan_without_the_removed_items_and_a_dry_run_keeps_it() {
    for disposal in [&[][..], &["--trash"][..]] {
        let env = Env::new();
        env.run(&["clean"], "");
        assert_eq!(env.saved_scans(), 1, "a dry run keeps the scan it saved");
        let (_, out) = env.run(&["clean", "--saved-scan"], "");
        assert!(out.contains(SAVED_NOTE), "{out}");
        assert_eq!(env.saved_scans(), 1);
        env.run(&["clean", "--saved-scan", "--execute"], "no\n");
        assert_eq!(env.saved_scans(), 1, "an aborted run cleaned nothing");
        let (_, before) = env.run(&["scan", "--saved-scan", "--json"], "");

        // Cleaning from the saved scan works, and the saved scan describes the disk after it.
        let expected = env.selected(&["low"]);
        assert!(expected.contains(&"Library/Caches/com.example.a".to_string()));
        let args = [&["clean", "--saved-scan", "--execute", "--yes"], disposal].concat();
        let (ok, out) = env.run(&args, "");
        assert!(ok, "{out}");
        assert!(out.contains(SAVED_NOTE), "{out}");
        assert!(!out.contains("warning"), "nothing new is printed:\n{out}");
        env.assert_only_gone(&expected);
        assert_eq!(env.saved_scans(), 1);

        // Added after the cleanup: a walk of the disk would find them, the saved scan does not
        // hold them. So the next commands read the saved scan and do not scan.
        env.write(&format!("{LATER_CACHE}/blob"));
        env.write("later-top/blob");

        let (ok, out) = env.run(&["junk", "--saved-scan"], "");
        assert!(ok && out.starts_with(SAVED_NOTE), "{out}");
        for gone in &expected {
            assert!(!out.contains(gone.as_str()), "{gone} is still listed:\n{out}");
        }
        assert!(!out.contains("com.example.later"), "{out}");
        // What was not cleaned is still a candidate.
        assert!(out.contains("Library/Developer/Xcode/DerivedData"), "{out}");
        let listed: Vec<String> =
            env.junk_json(&["--saved-scan"]).into_iter().map(|cand| cand.path).collect();
        assert!(!listed.is_empty());
        assert!(expected.iter().all(|gone| !listed.contains(gone)), "{listed:?}");

        let (ok, out) = env.run(&["scan", "--saved-scan"], "");
        assert!(ok && out.starts_with(SAVED_NOTE), "{out}");
        assert!(!out.contains("later-top"), "{out}");
        let (_, after) = env.run(&["scan", "--saved-scan", "--json"], "");
        assert!(after.contains("  \"from_saved_scan\": true,\n"), "{after}");
        assert_ne!(after, before, "the totals went down with the removed items");

        // The saved scan is what a walk of the disk reports, apart from what was added since.
        fs::remove_dir_all(env.home().join(LATER_CACHE)).unwrap();
        fs::remove_dir_all(env.home().join("later-top")).unwrap();
        let (_, saved) = env.run(&["junk", "--saved-scan", "--json"], "");
        let (_, walked) = env.run(&["junk", "--json"], "");
        assert_eq!(saved, walked);

        // Nothing left to clean from it.
        let (ok, out) = env.run(&["clean", "--saved-scan", "--execute", "--yes"], "");
        assert!(ok && out.contains("Nothing to clean under"), "{out}");
        assert_eq!(env.removed_count(), expected.len());
    }
}

#[test]
fn failed_cleanup_leaves_no_saved_scan_and_saved_scan_falls_back_to_scanning() {
    let mut env = Env::new();
    env.run(&["scan"], "");
    assert_eq!(env.saved_scans(), 1);
    env.platform.fail = true;

    let (ok, out) = env.run(&["clean", "--saved-scan", "--execute", "--yes"], "");
    assert!(!ok && out.contains("FAILED"), "{out}");
    // A failed item may be partly removed: the scan is not updated, and stays forgotten.
    assert_eq!(env.saved_scans(), 0);

    env.write(&format!("{LATER_CACHE}/blob"));
    let (ok, out) = env.run(&["junk", "--saved-scan"], "");
    assert!(ok, "{out}");
    assert!(!out.contains(SAVED_NOTE), "{out}");
    assert!(out.contains("com.example.later") && out.contains("com.example.a"), "{out}");
    assert_eq!(env.saved_scans(), 1, "the scan that walked the disk is saved");
}

#[test]
fn cache_dir_is_where_scans_are_saved_and_nowhere_else() {
    let env = Env::new();
    let before = env.listing();
    assert!(!env.cache_dir().exists());
    for command in ["scan", "junk", "clean"] {
        env.run(&[command], "");
    }
    assert_eq!(env.saved_scans(), 1, "one file per root, replaced by each scan");
    assert_eq!(env.listing(), before, "nothing is written into the scanned home");
    assert!(!env.exists("Library/Application Support/shift-out"));
    let mut side: Vec<String> = fs::read_dir(env.side_dir.path())
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .filter(|name| !name.starts_with("history.db"))
        .collect();
    side.sort();
    assert_eq!(side, ["scan-cache", "trash"]);

    // Another directory holds its own saved scans.
    let other = env.side_dir.path().join("other-cache");
    let home = env.home();
    let argv = ["shift-out", "--home", home.to_str().unwrap(), "--cache-dir", other.to_str().unwrap()];
    for saved in [false, true] {
        let cli = Cli::try_parse_from([&argv[..], &["scan", "--saved-scan"]].concat()).unwrap();
        let mut out = Vec::new();
        run(&cli, &env.platform, &mut "".as_bytes(), &mut out).unwrap();
        assert_eq!(String::from_utf8(out).unwrap().contains(SAVED_NOTE), saved);
    }
    assert_eq!(fs::read_dir(&other).unwrap().count(), 1);
    assert_eq!(env.saved_scans(), 1);
    assert_eq!(env.listing(), before);
}

#[test]
fn scan_prints_the_storage_categories_and_json_contains_them() {
    let env = Env::new();
    let (ok, out) = env.run(&["scan"], "");
    assert!(ok);
    let categories = out.find("Storage categories:\n").expect("breakdown printed");
    let largest = out.find("Largest ").unwrap();
    assert!(categories < largest, "{out}");
    // Each row: size, unit, share, category.
    let rows: Vec<Vec<&str>> = out[categories..largest]
        .lines()
        .skip(1)
        .take_while(|line| !line.is_empty())
        .map(|line| line.split_whitespace().collect())
        .collect();
    // The fake home holds ~/Documents and ~/code, dot folders and ~/Library.
    let names: Vec<String> = rows.iter().map(|row| row[3..].join(" ")).collect();
    assert_eq!(names, ["Documents", "Developer", "System Data"], "{out}");
    assert!(rows.iter().all(|row| row[2].ends_with('%')), "{out}");
    let share: f64 = rows
        .iter()
        .map(|row| row[2].trim_end_matches('%').parse::<f64>().unwrap())
        .sum();
    assert!((share - 100.0).abs() < 0.3, "shares add up to the scanned total: {share}\n{out}");

    // A root inside one category shows only that category.
    let caches = env.home().join("Library/Caches");
    let (_, out) = env.run(&["scan", caches.to_str().unwrap()], "");
    let block = &out[out.find("Storage categories:\n").unwrap()..out.find("Largest ").unwrap()];
    assert_eq!(block.lines().count(), 3, "{out}");
    assert!(block.lines().nth(1).unwrap().ends_with("  100.0%  System Data"), "{out}");

    let (ok, json) = env.run(&["scan", "--json", "--top", "2"], "");
    assert!(ok);
    assert!(json.starts_with("{\n  \"root\": \"") && json.ends_with("}\n"), "{json}");
    assert!(json.contains("  \"from_saved_scan\": false,\n"), "{json}");
    let number = |line: &str, key: &str| -> u64 {
        let rest = line.split(&format!("\"{key}\": ")).nth(1).unwrap();
        rest.split([',', '}']).next().unwrap().parse().unwrap()
    };
    let total = number(json.lines().find(|l| l.starts_with("  \"bytes\": ")).unwrap(), "bytes");
    let rows: Vec<&str> = json.lines().filter(|l| l.starts_with("    {\"category\": ")).collect();
    assert_eq!(rows.len(), 6, "every category, empty ones included:\n{json}");
    assert_eq!(rows.iter().map(|row| number(row, "bytes")).sum::<u64>(), total, "{json}");
    let system = rows.iter().find(|row| row.contains("\"category\": \"System Data\"")).unwrap();
    assert!(number(system, "bytes") > 0 && system.contains("\"share_percent\": "), "{system}");
    assert!(system.contains("/Library/Caches\", \"bytes\": "), "its largest folders: {system}");
    assert_eq!(json.lines().filter(|l| l.starts_with("    {\"name\": ")).count(), 2, "{json}");
    assert!(json.contains("  \"volume\": {\"used_bytes\": 600000000, \"not_covered_bytes\": "), "{json}");
    if let Ok(mut child) = std::process::Command::new("python3")
        .args(["-I", "-c", "import json,sys; d=json.load(sys.stdin); assert len(d['categories'])==6 and len(d['largest'])==2"])
        .stdin(std::process::Stdio::piped())
        .spawn()
    {
        use std::io::Write;
        child.stdin.take().unwrap().write_all(json.as_bytes()).unwrap();
        assert!(child.wait().unwrap().success(), "python3 could not parse:\n{json}");
    }
}

// --- disposal: delete permanently by default, the Trash with --trash ---

const PERMANENT: &str = "WARNING: THIS IS PERMANENT AND CANNOT BE UNDONE.";

#[test]
fn clean_trash_flag_moves_to_the_trash_and_says_nothing_is_freed_yet() {
    let env = Env::new();
    let expected = env.selected(&["low"]);
    let n = expected.len();

    let (ok, out) = env.run(&["clean", "--trash", "--execute", "--yes"], "");

    assert!(ok, "{out}");
    assert!(out.contains("Plan: move to the Trash\n"), "{out}");
    assert_eq!(Env::lines_with(&out, "trashed "), n, "{out}");
    assert_eq!(Env::lines_with(&out, "deleted "), 0, "{out}");
    assert!(out.contains(&format!("moved to the Trash, {n} item(s)")), "{out}");
    assert!(
        out.contains("\nNo space is freed yet: the items stay in the Trash until you empty it.\n"),
        "{out}"
    );
    assert!(!out.contains("Freed:") && !out.contains("deleted permanently"), "{out}");
    assert!(out.contains("Observed change in available space: +0 B (an observation"), "{out}");
    env.assert_only_gone(&expected);
    assert_eq!((env.trash_count(), env.deleted_count()), (n, 0));
}

#[test]
fn clean_dry_run_names_what_would_happen_for_each_disposal() {
    let env = Env::new();
    let low = env.selected(&["low"]);
    let n = low.len();

    assert_eq!(sorted(env.dry_run(&[])), sorted(low.clone()));
    let (_, out) = env.run(&["clean"], "");
    assert_eq!(Env::lines_with(&out, "would delete "), n, "{out}");
    assert!(
        out.contains(&format!(
            "DRY RUN: nothing was changed. {n} of {n} item(s) would be deleted permanently, \
             estimated to free "
        )),
        "{out}"
    );
    assert!(!out.contains("Trash"), "{out}");

    assert_eq!(sorted(env.dry_run(&["--trash"])), sorted(low));
    let (_, out) = env.run(&["clean", "--trash"], "");
    assert_eq!(Env::lines_with(&out, "would trash "), n, "{out}");
    assert!(
        out.contains(&format!(
            "DRY RUN: nothing was changed. {n} of {n} item(s) would be moved to the Trash, \
             estimated to free "
        )),
        "{out}"
    );
    assert!(out.contains(" once the Trash is emptied.\n"), "{out}");
    assert!(!out.contains("delete"), "{out}");
    assert_eq!(env.removed_count(), 0);
}

#[test]
fn clean_prompt_says_in_capitals_that_deleting_is_permanent() {
    let env = Env::new();
    let before = env.listing();

    let (ok, out) = env.run(&["clean", "--execute"], "no\n");
    assert!(ok);
    assert!(out.contains("Plan: delete permanently\n"), "{out}");
    let warning = out.find(PERMANENT).expect("the permanence warning is shown");
    let prompt = out
        .find("Type `yes` to delete these items permanently: ")
        .expect("prompt shown");
    // After the list of what will go, before the question.
    assert!(out.find("  estimated to free, ").unwrap() < warning && warning < prompt, "{out}");
    assert!(!out.contains("total, "), "{out}");
    assert!(out[warning..prompt].contains("they do NOT go to the Trash"), "{out}");
    assert!(out[warning..prompt].contains("--trash"), "{out}");
    assert!(out.contains("Aborted: nothing was changed."), "{out}");

    // With --trash the question is about the Trash and nothing is called permanent.
    let (ok, out) = env.run(&["clean", "--trash", "--execute"], "no\n");
    assert!(ok);
    assert!(out.contains("Type `yes` to move these items to the Trash: "), "{out}");
    assert!(out.contains("  estimated to free once the Trash is emptied, "), "{out}");
    assert!(!out.contains("PERMANENT") && !out.contains("delete"), "{out}");

    // --yes skips the question and the warning with it.
    let (ok, out) = env.run(&["clean", "--rule", "homebrew-cache", "--execute", "--yes"], "");
    assert!(ok);
    assert!(!out.contains("Type `yes`") && !out.contains(PERMANENT), "{out}");
    assert_eq!(env.listing(), before);
    assert_eq!(env.removed_count(), 0);
}

#[test]
fn clean_warns_that_irreplaceable_items_are_gone_once_deleted_or_once_the_trash_is_emptied() {
    let env = Env::new();
    env.write_rules(&fixture_rule("fx-logs", "low", "not_regenerable", REMOVE));
    env.write(".fixture/fx-logs/app.log");
    let args = ["clean", "--rule", "fx-logs", "--include-not-regenerable"];

    let (_, out) = env.run(&args, "");
    assert!(out.contains("Once deleted they are gone for good:\n"), "{out}");
    let (_, out) = env.run(&[&args[..], &["--trash"]].concat(), "");
    assert!(out.contains("Once the Trash is emptied they are gone for good:\n"), "{out}");
}

#[test]
fn history_shows_the_disposal_of_each_run() {
    let env = Env::new();
    env.run(&["clean", "--rule", "app-caches", "--trash"], "");
    env.run(&["clean", "--rule", "app-caches", "--trash", "--execute", "--yes"], "");
    env.write(".fixture/fx-cache/blob");
    env.write_rules(&fixture_rule("fx-cache", "low", "regenerable", REMOVE));
    env.run(&["clean", "--rule", "fx-cache"], "");
    env.run(&["clean", "--rule", "fx-cache", "--execute", "--yes"], "");

    let (ok, out) = env.run(&["history"], "");
    assert!(ok);
    let mut rows = out.lines();
    assert!(
        rows.next().unwrap().starts_with("TIME (UTC)            MODE     DISPOSAL  OUTCOME"),
        "{out}"
    );
    // Newest first: the two runs that delete, then the two that use the Trash.
    let rows: Vec<&str> = rows.collect();
    assert_eq!(rows.len(), 6, "{out}");
    assert!(rows[0].contains("  execute  delete    deleted  "), "{out}");
    assert!(rows[1].contains("  dry-run  delete    would delete  "), "{out}");
    for row in &rows[2..4] {
        assert!(row.contains("  execute  trash     trashed  "), "{out}");
    }
    for row in &rows[4..] {
        assert!(row.contains("  dry-run  trash     would trash  "), "{out}");
    }
}

#[test]
fn rule_files_use_remove_and_the_old_strategy_ids_are_handled() {
    let env = Env::new();
    // Every built-in rule is listed with its strategy id; none carries an old one.
    let (_, json) = env.run(&["rules", "--json"], "");
    assert_eq!(json.matches("\"id\": ").count(), 48, "{json}");
    assert_eq!(json.matches("\"cleanup_strategy\": \"remove\"").count(), 40, "{json}");
    assert_eq!(json.matches("\"cleanup_strategy\": \"inspect_only\"").count(), 2, "{json}");
    assert!(!json.contains("move_to_trash") && !json.contains("permanent_delete"), "{json}");

    // A user file written with `move_to_trash` still loads, as `remove`.
    env.write_rules(&fixture_rule("fx-old", "low", "regenerable", "strategy = \"move_to_trash\""));
    env.write(".fixture/fx-old/blob");
    let old = env.junk_json(&["--rule", "fx-old"]);
    assert_eq!(old.len(), 1);
    assert_eq!(old[0].strategy, "remove");
    assert_eq!(env.dry_run(&["--rule", "fx-old"]), [".fixture/fx-old"]);
    // Editing the file writes the current id.
    env.run(&["rules", "ignore", "/tmp/shift-out-test-ignored"], "");
    let text = env.rules_text().unwrap();
    assert!(text.contains("strategy = \"remove\"") && !text.contains("move_to_trash"), "{text}");

    // `permanent_delete` is not a strategy: the file is rejected and the message names `remove`.
    env.write_rules(&fixture_rule("fx-gone", "low", "regenerable", "strategy = \"permanent_delete\""));
    for args in [&["junk"][..], &["clean"], &["clean", "--execute", "--yes"], &["rules"]] {
        let err = env.err(args);
        assert!(err.contains("fx-gone: `permanent_delete` is not a cleanup strategy"), "{err}");
        assert!(err.contains("use `remove`"), "{err}");
    }
    assert!(env.exists(".fixture/fx-old/blob"));
    assert_eq!(env.removed_count(), 0);
}

#[test]
fn clean_execute_deletes_only_inside_the_scanned_directory_and_keeps_link_targets() {
    let env = Env::new();
    // A cache folder holding a link to a folder the user cares about.
    let link = env.home().join("Library/Caches/com.example.a/link-to-documents");
    std::os::unix::fs::symlink(env.home().join("Documents"), link).unwrap();

    let library = env.home().join("Library");
    let args = ["clean", library.to_str().unwrap(), "--rule", "app-caches", "--execute", "--yes"];
    let (ok, out) = env.run(&args, "");

    assert!(ok, "{out}");
    assert!(!env.exists("Library/Caches/com.example.a"));
    assert!(env.exists("Documents/keep.txt"));
    assert!(env.exists("Library/Application Support/SomeApp/Cache/blob"));
    assert_eq!(env.trash_count(), 0);
}

/// `docs/cli.md` is the reference of the command line: it has a section for every command
/// and names every option, and it names no option that the binary does not have.
#[test]
fn cli_reference_matches_the_command_tree() {
    const FIX: &str = "update docs/cli.md so it matches `shift-out --help`";

    // Every `--long-option` token of `text`.
    fn long_options(text: &str) -> Vec<String> {
        let mut found = Vec::new();
        let mut prev = ' ';
        for (at, ch) in text.char_indices() {
            if text[at..].starts_with("--") && prev != '-' && !prev.is_ascii_alphanumeric() {
                let name: String = text[at + 2..]
                    .chars()
                    .take_while(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || *c == '-')
                    .collect();
                let name = name.trim_end_matches('-');
                if name.starts_with(|c: char| c.is_ascii_lowercase()) {
                    found.push(name.to_string());
                }
            }
            prev = ch;
        }
        found
    }

    // The section headed "## `<path>`" or "### `<path>`", up to the next heading.
    fn section(doc: &str, path: &str) -> Option<String> {
        let mut lines = doc
            .lines()
            .skip_while(|line| *line != format!("## `{path}`") && *line != format!("### `{path}`"));
        lines.next()?;
        let body: Vec<&str> = lines
            .take_while(|line| !line.starts_with("## ") && !line.starts_with("### "))
            .collect();
        Some(body.join("\n"))
    }

    // Walks the tree: a section per command, its own options in that section, the options
    // every command shares anywhere in the document. Collects every long option in `known`.
    fn check(command: &clap::Command, path: &str, doc: &str, known: &mut Vec<String>) {
        let is_root = path == "shift-out";
        let body = match is_root {
            true => doc.to_string(),
            false => section(doc, path).unwrap_or_else(|| {
                panic!("docs/cli.md has no section headed `{path}` for that command: {FIX}")
            }),
        };
        for arg in command.get_arguments() {
            let Some(long) = arg.get_long() else { continue };
            known.push(long.to_string());
            let shared = is_root || arg.is_global_set() || long == "help";
            let (text, place) = match shared {
                true => (doc, "docs/cli.md".to_string()),
                false => (body.as_str(), format!("the `{path}` section of docs/cli.md")),
            };
            assert!(
                long_options(text).iter().any(|name| name == long),
                "`{path}` has the option --{long}, which {place} does not mention: {FIX}"
            );
        }
        // The generated `help` command repeats the tree below it; its own section is enough.
        if command.get_name() == "help" {
            return;
        }
        for sub in command.get_subcommands() {
            check(sub, &format!("{path} {}", sub.get_name()), doc, known);
        }
    }

    let file = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../docs/cli.md");
    let doc = fs::read_to_string(&file).unwrap_or_else(|err| panic!("{}: {err}", file.display()));
    let mut root = <Cli as clap::CommandFactory>::command();
    root.build();
    let mut known = Vec::new();
    check(&root, "shift-out", &doc, &mut known);

    for name in long_options(&doc) {
        assert!(
            known.contains(&name),
            "docs/cli.md mentions --{name}, which no command has: {FIX}"
        );
    }
}
