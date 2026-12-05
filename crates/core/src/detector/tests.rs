use std::path::{Component, Path, PathBuf};

use super::*;
use crate::model::{FileKind, NodeMeta, TreeDraft};

const HOME: &str = "/Users/tester";

/// Build a tree rooted at `/` from `(absolute path, allocated size)` leaf entries.
/// Missing parents are created; sizes are added to every ancestor.
fn tree(entries: &[(&str, u64)]) -> FileTree {
    let mut draft = TreeDraft::new("/", "", NodeMeta::new(FileKind::Directory));
    for &(path, size) in entries {
        let mut cur = 0;
        draft.meta_mut(0).allocated_size += size;
        for component in Path::new(path).components() {
            let Component::Normal(name) = component else {
                continue;
            };
            cur = match draft.child(cur, name) {
                Some(child) => child,
                None => draft.add(cur, name, NodeMeta::new(FileKind::Directory)),
            };
            draft.meta_mut(cur).allocated_size += size;
        }
    }
    draft.build()
}

fn rule(id: &str, target: &str, risk: &str, strategy: &str) -> String {
    format!(
        r#"
[[rules]]
id = "{id}"
name = "Rule {id}"
category = "cache"
enabled = true

[rules.match]
{target}

[rules.assessment]
risk = "{risk}"
regenerability = "regenerable"
reason = "reason {id}"
side_effect = "side effect {id}"

[rules.cleanup]
strategy = "{strategy}"
requires_confirmation = true
"#
    )
}

fn parse(text: &str) -> Result<RuleSet, RuleError> {
    let mut rules = Vec::new();
    parse_into(&mut rules, Path::new("test.toml"), text)?;
    check_unique(rules)
}

fn run(tree: &FileTree, rules: &RuleSet) -> Vec<JunkCandidate> {
    detect(tree, rules, Path::new(HOME))
}

fn paths(candidates: &[JunkCandidate]) -> Vec<&str> {
    candidates
        .iter()
        .map(|c| c.path.to_str().unwrap())
        .collect()
}

/// A fake machine holding every built-in target plus things rules must never touch.
fn fake_machine() -> FileTree {
    tree(&[
        ("/Users/tester/Library/Caches/com.example.app/data", 100),
        (
            "/Users/tester/Library/Caches/ms-playwright/chromium-1/chrome",
            900,
        ),
        ("/Users/tester/Library/Caches/pip/http/a", 50),
        ("/Users/tester/Library/Logs/Example/app.log", 10),
        ("/Library/Logs/DiagnosticReports/x.diag", 20),
        ("/Users/tester/.Trash/old.zip", 30),
        (
            "/Users/tester/Library/Developer/Xcode/DerivedData/App-abc/Build",
            800,
        ),
        (
            "/Users/tester/Library/Developer/Xcode/iOS DeviceSupport/17.0/Symbols",
            700,
        ),
        (
            "/Users/tester/Library/Developer/Xcode/Archives/2026-01-01/App.xcarchive",
            600,
        ),
        (
            "/Users/tester/Library/Developer/CoreSimulator/Devices/UUID/data",
            500,
        ),
        (
            "/Users/tester/Library/Containers/com.docker.docker/Data/vms/0/Docker.raw",
            5000,
        ),
        ("/Users/tester/Library/pnpm/store/v10/files/00", 400),
        ("/Users/tester/.local/share/pnpm/store/v11/files/00", 410),
        ("/Users/tester/.npm/_cacache/content-v2/a", 300),
        (
            "/Users/tester/.cargo/registry/cache/index.crates.io/a.crate",
            200,
        ),
        (
            "/Users/tester/Library/Application Support/MobileSync/Backup/UDID/Manifest.db",
            4000,
        ),
        ("/private/var/vm/sleepimage", 2000),
        ("/private/var/folders/ab/xyz/T/tmp", 1000),
        (
            "/Users/tester/Library/Caches/com.apple.Safari/Cache.db",
            7000,
        ),
        ("/Users/tester/Library/Caches/com.apple.bird/x", 7000),
        ("/Users/tester/Library/Logs/com.apple.x/a.log", 7000),
        ("/Library/Logs/com.apple.y/a.log", 7000),
        ("/Users/tester/Library/Caches/com.spotify.client/Data/a", 60),
        ("/Users/tester/Library/Caches/pnpm/metadata/a", 61),
        (
            "/Users/tester/Library/Caches/pypoetry/virtualenvs/proj-py3.12/bin/python",
            62,
        ),
        (
            "/Users/tester/Library/Caches/pypoetry/cache/repositories/a",
            5,
        ),
        ("/Users/tester/Library/Caches/pypoetry/artifacts/a", 6),
        ("/Users/tester/Library/Caches/Homebrew/downloads/a", 63),
        ("/Users/tester/Library/Caches/go-build/00/a", 64),
        ("/Users/tester/Library/Caches/Yarn/v6/a", 65),
        ("/Users/tester/Library/Caches/CocoaPods/Pods/a", 66),
        ("/Users/tester/go/pkg/mod/cache/download/a", 67),
        ("/Users/tester/go/src/mine/main.go", 9000),
        ("/Users/tester/.gradle/caches/modules-2/a", 68),
        ("/Users/tester/.m2/repository/org/a.jar", 69),
        ("/Users/tester/.bun/install/cache/a", 70),
        ("/Users/tester/.cache/huggingface/hub/model/a", 71),
        ("/Users/tester/.ollama/models/blobs/sha256-a", 72),
        ("/Users/tester/.android/avd/Pixel.avd/userdata.img", 73),
        ("/Users/tester/.android/cache/a", 74),
        ("/Users/tester/.npm/_npx/abc/node_modules/a", 85),
        ("/Users/tester/.npm/_logs/a.log", 9000),
        ("/Users/tester/.cache/uv/archive-v0/a", 86),
        ("/Users/tester/.cache/puppeteer/chrome/a", 87),
        ("/Users/tester/.cache/some-tool/browser-profile/a", 9000),
        ("/Users/tester/.lmstudio/models/publisher/model/a.gguf", 88),
        ("/Users/tester/.lmstudio/conversations/a.json", 9000),
        ("/Users/tester/.lmstudio/extensions/backends/a", 9000),
        ("/Users/tester/.local/bin/tool", 9000),
        ("/Users/tester/.local/share/uv/python/a", 9000),
        ("/Users/tester/.local/state/tool/history", 9000),
        ("/Users/tester/.config/tool/config.toml", 9000),
        ("/Users/tester/.ssh/id_ed25519", 9000),
        (
            "/Users/tester/Library/Developer/CoreSimulator/Caches/dyld/a",
            75,
        ),
        (
            "/Users/tester/Library/Logs/CoreSimulator/UUID/system.log",
            76,
        ),
        (
            "/Users/tester/Library/Developer/Xcode/iOS Device Logs/a.crash",
            77,
        ),
        (
            "/Users/tester/Library/iTunes/iPhone Software Updates/a.ipsw",
            78,
        ),
        (
            "/Users/tester/Library/Containers/com.example.boxed/Data/Library/Caches/a",
            79,
        ),
        (
            "/Users/tester/Library/Containers/com.example.boxed/Data/Documents/keep",
            9000,
        ),
        (
            "/Users/tester/Library/Containers/com.apple.mail/Data/Library/Caches/a",
            7000,
        ),
        (
            "/Users/tester/Library/Application Support/Example/Cache/a",
            80,
        ),
        (
            "/Users/tester/Library/Application Support/Example/Code Cache/a",
            81,
        ),
        (
            "/Users/tester/Library/Application Support/Example/GPUCache/a",
            82,
        ),
        (
            "/Users/tester/Library/Application Support/Example/CachedData/a",
            83,
        ),
        (
            "/Users/tester/Library/Application Support/Example/Service Worker/CacheStorage/a",
            84,
        ),
        (
            "/Users/tester/Library/Application Support/Example/settings.json",
            9000,
        ),
        // Out of scope: project folders and user documents.
        ("/Users/tester/Downloads/z", 9000),
        ("/Users/tester/code/proj/node_modules/pkg/index.js", 9000),
        ("/Users/tester/code/proj/target/debug/app", 9000),
        ("/Users/tester/code/proj/.next/cache/x", 9000),
        ("/Users/tester/Documents/x", 9000),
        ("/Users/tester/Desktop/y", 9000),
    ])
}

#[test]
fn detector_builtin_loads() {
    let rules = RuleSet::builtin().unwrap();
    assert!(!rules.rules.is_empty());
    for rule in &rules.rules {
        assert!(!rule.reason.is_empty(), "{} has no reason", rule.id);
        assert!(
            !rule.side_effect.is_empty(),
            "{} has no side effect",
            rule.id
        );
    }
}

#[test]
fn detector_load_dir_matches_builtin() {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../rules");
    let mut from_dir: Vec<RuleId> = RuleSet::load_dir(&dir)
        .unwrap()
        .rules
        .into_iter()
        .map(|rule| rule.id)
        .collect();
    let mut builtin: Vec<RuleId> = RuleSet::builtin()
        .unwrap()
        .rules
        .into_iter()
        .map(|rule| rule.id)
        .collect();
    from_dir.sort();
    builtin.sort();
    assert_eq!(from_dir, builtin);
}

#[test]
fn detector_every_builtin_rule_matches_its_target() {
    let machine = fake_machine();
    for rule in RuleSet::builtin().unwrap().rules {
        let id = rule.id.clone();
        let alone = RuleSet {
            rules: vec![rule],
            ignores: Vec::new(),
        };
        let found = run(&machine, &alone);
        assert!(!found.is_empty(), "rule {id} matched nothing");
        assert!(found.iter().all(|c| c.rule_id == id));
    }
}

#[test]
fn detector_builtin_strategies_follow_spec() {
    let found = run(&fake_machine(), &RuleSet::builtin().unwrap());
    let by_rule = |id: &str| {
        found
            .iter()
            .find(|c| c.rule_id == id)
            .unwrap_or_else(|| panic!("no candidate from {id}"))
    };
    let managed = |id: &str, action| {
        assert_eq!(
            by_rule(id).cleanup_strategy,
            CleanupStrategy::ManagedOperation(action),
            "{id}"
        );
    };
    managed("user-trash", ManagedAction::EmptyTrash);
    managed("core-simulator", ManagedAction::SimctlDeleteUnavailable);
    managed("docker-desktop-data", ManagedAction::DockerPrune);
    managed("pnpm-store", ManagedAction::PnpmStorePrune);
    managed("pnpm-store-xdg", ManagedAction::PnpmStorePrune);
    managed("npm-cache", ManagedAction::NpmCacheClean);

    // High: removable, selected only when High is asked for.
    for id in [
        "ios-device-backups",
        "xcode-archives",
        "poetry-virtualenvs",
        "ollama-models",
        "android-avd",
        "lmstudio-models",
    ] {
        assert_eq!(by_rule(id).risk, RiskLevel::High, "{id}");
        assert_eq!(by_rule(id).cleanup_strategy, CleanupStrategy::Remove, "{id}");
    }
    // Inspect only is used by the Protected rules and by nothing else.
    let inspect_only: Vec<&str> = found
        .iter()
        .filter(|c| c.cleanup_strategy == CleanupStrategy::InspectOnly)
        .map(|c| c.rule_id.as_str())
        .collect();
    assert_eq!(inspect_only.len(), 2, "{inspect_only:?}");
    for id in ["vm-swap-sleepimage", "system-temp-folders"] {
        assert_eq!(by_rule(id).risk, RiskLevel::Protected, "{id}");
        assert_eq!(by_rule(id).cleanup_strategy, CleanupStrategy::InspectOnly);
    }
}

#[test]
fn detector_builtin_overlap_in_caches_yields_single_candidate() {
    let found = run(&fake_machine(), &RuleSet::builtin().unwrap());
    let playwright: Vec<_> = found
        .iter()
        .filter(|c| {
            c.path
                .starts_with("/Users/tester/Library/Caches/ms-playwright")
        })
        .collect();
    assert_eq!(playwright.len(), 1);
    assert_eq!(playwright[0].rule_id, "playwright-browsers");
    assert_eq!(playwright[0].risk, RiskLevel::Medium);
    assert_eq!(playwright[0].reasons.len(), 2);
    assert_eq!(playwright[0].estimated_reclaimable_bytes, Some(900));
}

/// Non-`Library`, non-dot locations under home that rules may target, spelled out.
const EXPLICIT_HOME_TARGETS: &[&str] = &["/Users/tester/go/pkg/mod"];

#[test]
fn detector_never_targets_project_or_user_folders() {
    let found = run(&fake_machine(), &RuleSet::builtin().unwrap());
    assert!(!found.is_empty());
    for candidate in &found {
        let Ok(rel) = candidate.path.strip_prefix(HOME) else {
            continue; // system path, not under home
        };
        let top = rel
            .components()
            .next()
            .unwrap()
            .as_os_str()
            .to_str()
            .unwrap();
        assert!(
            top == "Library"
                || top.starts_with('.')
                || EXPLICIT_HOME_TARGETS.contains(&candidate.path.to_str().unwrap()),
            "candidate outside allowed scope: {}",
            candidate.path.display()
        );
        for forbidden in ["code", "Documents", "Desktop", "Downloads"] {
            assert_ne!(top, forbidden, "{}", candidate.path.display());
        }
        // Dot-directories that mix caches with data, tools or credentials are never
        // candidates themselves, and nothing in the ones without a cache is.
        for mixed in [
            ".cache",
            ".local",
            ".config",
            ".ssh",
            ".gnupg",
            ".npm",
            ".lmstudio",
        ] {
            assert_ne!(rel, Path::new(mixed), "{}", candidate.path.display());
        }
        for untouched in [".local/bin", ".local/state", ".config", ".ssh", ".gnupg"] {
            assert!(!rel.starts_with(untouched), "{}", candidate.path.display());
        }
    }
    for id in [
        "poetry-cache",
        "npm-npx-cache",
        "uv-cache",
        "puppeteer-browsers",
        "lmstudio-models",
    ] {
        assert!(found.iter().any(|c| c.rule_id == id), "{id} did not fire");
    }
    println!("candidate paths: {:#?}", paths(&found));
}

#[test]
fn detector_builtin_rule_targets_stay_in_scope() {
    for rule in RuleSet::builtin().unwrap().rules {
        let (Match::Path(target) | Match::ChildrenOf { dir: target, .. }) = &rule.target;
        let ok = match target.strip_prefix("~/") {
            Some(rest) => {
                rest.starts_with("Library/")
                    || rest.starts_with('.')
                    || EXPLICIT_HOME_TARGETS
                        .contains(&expand(target, Path::new(HOME)).to_str().unwrap())
            }
            None => target.starts_with("/Library/") || target.starts_with("/private/var/"),
        };
        assert!(ok, "rule {} targets {target}", rule.id);
    }
}

#[test]
fn detector_builtin_skips_apple_caches() {
    let found = run(&fake_machine(), &RuleSet::builtin().unwrap());
    let apple: Vec<_> = paths(&found)
        .into_iter()
        .filter(|path| path.contains("com.apple."))
        .collect();
    assert!(apple.is_empty(), "{apple:?}");
}

#[test]
fn detector_builtin_nested_candidates_resolve_sensibly() {
    let found = run(&fake_machine(), &RuleSet::builtin().unwrap());
    let at = |path: &str| found.iter().find(|c| c.path == Path::new(path));

    // Simulator devices (managed) and simulator caches (trash) are siblings: both listed.
    let sim = "/Users/tester/Library/Developer/CoreSimulator";
    assert!(at(sim).is_none());
    assert_eq!(
        at(&format!("{sim}/Devices")).unwrap().rule_id,
        "core-simulator"
    );
    assert_eq!(
        at(&format!("{sim}/Caches")).unwrap().rule_id,
        "core-simulator-caches"
    );

    // Poetry: the folder itself is never a candidate; its cache folders and its
    // environments (High) are listed separately.
    let poetry = "/Users/tester/Library/Caches/pypoetry";
    assert!(at(poetry).is_none());
    assert_eq!(
        at(&format!("{poetry}/virtualenvs")).unwrap().risk,
        RiskLevel::High
    );
    assert_eq!(
        at(&format!("{poetry}/cache")).unwrap().rule_id,
        "poetry-cache"
    );

    // Specific Low rules name their folder; the generic rule excludes them.
    assert_eq!(
        at("/Users/tester/Library/Caches/Homebrew").unwrap().rule_id,
        "homebrew-cache"
    );
    assert_eq!(
        at("/Users/tester/Library/Logs/CoreSimulator").unwrap().risk,
        RiskLevel::Low
    );
    assert_eq!(
        at("/Users/tester/Library/Logs/Example").unwrap().risk,
        RiskLevel::Medium
    );
    assert_eq!(
        at("/Users/tester/Library/Caches/com.spotify.client")
            .unwrap()
            .risk,
        RiskLevel::Medium
    );

    // No candidate is nested inside another one.
    for outer in &found {
        for inner in &found {
            assert!(
                inner.path == outer.path || !inner.path.starts_with(&outer.path),
                "{} is inside {}",
                inner.path.display(),
                outer.path.display()
            );
        }
    }
}

#[test]
fn detector_path_rule_yields_one_candidate_with_subtree_size() {
    let rules = parse(&rule("a", r#"path = "~/Library/A""#, "low", "remove")).unwrap();
    let t = tree(&[
        ("/Users/tester/Library/A/x", 3),
        ("/Users/tester/Library/A/y", 4),
    ]);
    let found = run(&t, &rules);
    assert_eq!(paths(&found), ["/Users/tester/Library/A"]);
    assert_eq!(found[0].estimated_reclaimable_bytes, Some(7));
    assert_eq!(found[0].rule_id, "a");
    assert_eq!(found[0].rule_name, "Rule a");
    assert_eq!(found[0].side_effect, "side effect a");
    assert_eq!(found[0].cleanup_strategy, CleanupStrategy::Remove);
    assert_eq!(t.path_of(found[0].node_id), found[0].path);
}

#[test]
fn detector_children_of_yields_one_candidate_per_child_sorted_by_size() {
    let rules = parse(&rule(
        "c",
        r#"children_of = "~/Library/Caches""#,
        "low",
        "remove",
    ))
    .unwrap();
    let t = tree(&[
        ("/Users/tester/Library/Caches/small/f", 1),
        ("/Users/tester/Library/Caches/big/f", 30),
        ("/Users/tester/Library/Caches/big/g", 30),
        ("/Users/tester/Library/Caches/mid/f", 5),
    ]);
    let found = run(&t, &rules);
    assert_eq!(
        paths(&found),
        [
            "/Users/tester/Library/Caches/big",
            "/Users/tester/Library/Caches/mid",
            "/Users/tester/Library/Caches/small",
        ]
    );
}

#[test]
fn detector_missing_or_out_of_tree_paths_do_not_match() {
    let text = rule("a", r#"path = "~/Library/Missing""#, "low", "remove")
        + &rule("b", r#"children_of = "/Volumes/Other""#, "low", "remove");
    let rules = parse(&text).unwrap();
    let mut t = tree(&[("/Users/tester/Library/A/x", 3)]);
    assert!(run(&t, &rules).is_empty());
    // Tree rooted somewhere that does not contain the rule paths at all.
    t.root_path = PathBuf::from("/Volumes/Data");
    assert!(run(&t, &rules).is_empty());
}

#[test]
fn detector_multi_rule_hit_keeps_all_reasons_and_most_conservative_risk() {
    let text = rule(
        "generic",
        r#"children_of = "~/Library/Caches""#,
        "low",
        "remove",
    ) + &rule(
        "specific",
        r#"path = "~/Library/Caches/tool""#,
        "high",
        "inspect_only",
    );
    let rules = parse(&text).unwrap();
    let t = tree(&[("/Users/tester/Library/Caches/tool/f", 8)]);
    let found = run(&t, &rules);
    assert_eq!(found.len(), 1);
    assert_eq!(found[0].rule_id, "specific");
    assert_eq!(found[0].rule_name, "Rule specific");
    assert_eq!(found[0].risk, RiskLevel::High);
    assert_eq!(found[0].cleanup_strategy, CleanupStrategy::InspectOnly);
    assert_eq!(found[0].reasons, ["reason generic", "reason specific"]);
    assert_eq!(found[0].estimated_reclaimable_bytes, Some(8));
}

#[test]
fn detector_descendant_of_candidate_is_dropped() {
    let text = rule("parent", r#"path = "~/Library/A""#, "low", "remove")
        + &rule("child", r#"path = "~/Library/A/B/C""#, "low", "remove");
    let rules = parse(&text).unwrap();
    let t = tree(&[("/Users/tester/Library/A/B/C/f", 8)]);
    let found = run(&t, &rules);
    assert_eq!(paths(&found), ["/Users/tester/Library/A"]);
    assert_eq!(found[0].rule_id, "parent");

    // A managed or inspect-only ancestor also keeps a lower-risk trashable descendant out.
    for strategy in ["inspect_only", "managed\"\nmanaged_action = \"docker_prune"] {
        let text = rule("parent", r#"path = "~/Library/A""#, "medium", strategy)
            + &rule("child", r#"path = "~/Library/A/B/C""#, "low", "remove");
        let found = run(&t, &parse(&text).unwrap());
        assert_eq!(paths(&found), ["/Users/tester/Library/A"], "{strategy}");
    }
}

#[test]
fn detector_riskier_descendant_survives_and_ancestor_is_dropped() {
    let text = rule("parent", r#"path = "~/Library/A""#, "low", "remove")
        + &rule("child", r#"path = "~/Library/A/B/C""#, "medium", "remove")
        + &rule("sibling", r#"path = "~/Library/A/other""#, "low", "remove");
    let t = tree(&[
        ("/Users/tester/Library/A/B/C/f", 8),
        ("/Users/tester/Library/A/other/f", 2),
    ]);
    let found = run(&t, &parse(&text).unwrap());
    assert_eq!(
        paths(&found),
        [
            "/Users/tester/Library/A/B/C",
            "/Users/tester/Library/A/other"
        ]
    );
    assert_eq!(found[0].rule_id, "child");
}

#[test]
fn detector_non_trashable_descendant_survives_trashable_ancestor() {
    let t = tree(&[("/Users/tester/Library/A/B/C/f", 8)]);
    for strategy in ["inspect_only", "managed\"\nmanaged_action = \"docker_prune"] {
        // Same risk: only the strategy protects the descendant.
        let text = rule("parent", r#"path = "~/Library/A""#, "medium", "remove")
            + &rule("child", r#"path = "~/Library/A/B/C""#, "medium", strategy);
        let found = run(&t, &parse(&text).unwrap());
        assert_eq!(paths(&found), ["/Users/tester/Library/A/B/C"], "{strategy}");
        assert_eq!(found[0].rule_id, "child");
    }
}

#[test]
fn detector_equal_risk_tie_prefers_non_destructive_strategy() {
    let trash = rule("trash", r#"path = "~/Library/A""#, "medium", "remove");
    let trash2 = rule("trash2", r#"path = "~/Library/A""#, "medium", "remove");
    let managed = rule("managed", r#"path = "~/Library/A""#, "medium", "managed").replace(
        "strategy = \"managed\"",
        "strategy = \"managed\"\nmanaged_action = \"docker_prune\"",
    );
    let inspect = rule(
        "inspect",
        r#"path = "~/Library/A""#,
        "medium",
        "inspect_only",
    );
    let low_inspect = rule(
        "low-inspect",
        r#"path = "~/Library/A""#,
        "low",
        "inspect_only",
    );
    let t = tree(&[("/Users/tester/Library/A/f", 8)]);
    let winner = |text: String| {
        let found = run(&t, &parse(&text).unwrap());
        assert_eq!(found.len(), 1);
        found[0].rule_id.clone()
    };
    assert_eq!(winner(trash.clone() + &managed + &inspect), "inspect");
    assert_eq!(winner(trash.clone() + &managed), "managed");
    assert_eq!(winner(managed.clone() + &trash), "managed");
    // Equal risk and strategy: load order.
    assert_eq!(winner(trash.clone() + &trash2), "trash");
    assert_eq!(winner(trash2 + &trash), "trash2");
    // Risk still comes first.
    assert_eq!(winner(low_inspect + &trash), "trash");
}

#[test]
fn detector_rejects_forbidden_targets_at_load() {
    for target in [
        r#"path = "/""#,
        r#"children_of = "/""#,
        r#"path = "~""#,
        r#"path = "~/""#,
        r#"children_of = "~""#,
        r#"children_of = "~/""#,
        r#"children_of = "~/Library""#,
        r#"children_of = "~/Library/""#,
        r#"path = "~/Documents""#,
        r#"children_of = "~/Documents""#,
        r#"path = "~/Documents/Work/cache""#,
        r#"path = "~/Desktop/x""#,
        r#"children_of = "~/Downloads""#,
        r#"path = "~/Pictures/Photos Library.photoslibrary""#,
        r#"path = "~/Movies""#,
        r#"path = "~/Music/Music""#,
        r#"path = "~/Library/../Documents""#,
    ] {
        let result = parse(&rule("bad-rule", target, "low", "remove"));
        assert!(
            matches!(&result, Err(RuleError::Invalid(msg)) if msg.contains("bad-rule")),
            "{target} was not rejected: {result:?}"
        );
    }
    // macOS volumes are case-insensitive by default: every other spelling is rejected too.
    for dir in FORBIDDEN_HOME_DIRS {
        let lower = dir.to_lowercase();
        let upper = dir.to_uppercase();
        let mixed = format!("{}{}", &lower[..1], &upper[1..]);
        for name in [lower, upper, mixed] {
            for target in [
                format!(r#"path = "~/{name}""#),
                format!(r#"path = "~/{name}/x/cache""#),
                format!(r#"children_of = "~/{name}""#),
                format!(r#"children_of = "~/{name}/x""#),
            ] {
                let result = parse(&rule("bad-rule", &target, "low", "remove"));
                assert!(
                    matches!(&result, Err(RuleError::Invalid(msg)) if msg.contains("bad-rule")),
                    "{target} was not rejected: {result:?}"
                );
                let user = load_user(&user_rule("bad-rule", &target, "low", "remove"));
                assert!(user.is_err(), "{target} was accepted in the user file");
            }
        }
    }
    for target in [
        r#"children_of = "~/library""#,
        r#"children_of = "~/LIBRARY/""#,
    ] {
        let result = parse(&rule("bad-rule", target, "low", "remove"));
        assert!(
            matches!(&result, Err(RuleError::Invalid(msg)) if msg.contains("bad-rule")),
            "{target} was not rejected: {result:?}"
        );
    }
    // Still allowed.
    for target in [
        r#"path = "~/Library""#,
        r#"path = "~/go/pkg/mod""#,
        r#"children_of = "~/Library/Caches""#,
        r#"path = "/private/var/vm""#,
        r#"path = "~/Library/Application Support/Documents""#,
    ] {
        assert!(
            parse(&rule("ok", target, "low", "remove")).is_ok(),
            "{target}"
        );
    }
}

#[test]
fn detector_children_of_exclude_skips_exact_names_and_prefixes() {
    let rules = parse(&rule(
        "c",
        "children_of = \"~/Library/Caches\"\nexclude = [\"com.apple.*\", \"pnpm\"]",
        "low",
        "remove",
    ))
    .unwrap();
    let t = tree(&[
        ("/Users/tester/Library/Caches/com.apple.Safari/f", 1),
        ("/Users/tester/Library/Caches/com.apple.bird/f", 1),
        ("/Users/tester/Library/Caches/pnpm/f", 1),
        ("/Users/tester/Library/Caches/pnpm-other/f", 3),
        ("/Users/tester/Library/Caches/com.applesauce/f", 2),
    ]);
    assert_eq!(
        paths(&run(&t, &rules)),
        [
            "/Users/tester/Library/Caches/pnpm-other",
            "/Users/tester/Library/Caches/com.applesauce",
        ]
    );
}

#[test]
fn detector_children_of_subpath_targets_nested_node_when_present() {
    let rules = parse(&rule(
        "c",
        "children_of = \"~/Library/Containers\"\nsubpath = \"Data/Library/Caches\"\nexclude = [\"skip.*\"]",
        "low",
        "remove",
    ))
    .unwrap();
    let t = tree(&[
        (
            "/Users/tester/Library/Containers/a/Data/Library/Caches/f",
            4,
        ),
        ("/Users/tester/Library/Containers/a/Data/Documents/f", 100),
        ("/Users/tester/Library/Containers/b/Data/Documents/f", 100),
        (
            "/Users/tester/Library/Containers/skip.me/Data/Library/Caches/f",
            9,
        ),
    ]);
    let found = run(&t, &rules);
    assert_eq!(
        paths(&found),
        ["/Users/tester/Library/Containers/a/Data/Library/Caches"]
    );
    assert_eq!(found[0].estimated_reclaimable_bytes, Some(4));
}

#[test]
fn detector_rejects_bad_exclude_and_subpath() {
    let with = |extra: &str| {
        parse(&rule(
            "bad-rule",
            &format!("children_of = \"~/Library/Caches\"\n{extra}"),
            "low",
            "remove",
        ))
    };
    for extra in [
        r#"exclude = ["*.apple"]"#,
        r#"exclude = ["com.*.apple"]"#,
        r#"exclude = ["com.**"]"#,
        r#"exclude = ["*"]"#,
        r#"exclude = [""]"#,
        r#"exclude = ["a/b"]"#,
        r#"subpath = "/Data/Caches""#,
        r#"subpath = "../Documents""#,
        r#"subpath = "Data/../../x""#,
        r#"subpath = """#,
    ] {
        let result = with(extra);
        assert!(
            matches!(&result, Err(RuleError::Invalid(msg)) if msg.contains("bad-rule")),
            "{extra} was not rejected: {result:?}"
        );
    }
    assert!(with(r#"exclude = ["com.apple.*", "pnpm"]"#).is_ok());
    assert!(with(r#"subpath = "Service Worker/CacheStorage""#).is_ok());

    // Modifiers are not allowed on `path` rules.
    for extra in [r#"exclude = ["a"]"#, r#"subpath = "a""#] {
        let text = rule(
            "bad-rule",
            &format!("path = \"~/Library/A\"\n{extra}"),
            "low",
            "remove",
        );
        assert!(
            matches!(parse(&text), Err(RuleError::Invalid(_))),
            "{extra}"
        );
    }
}

#[test]
fn detector_protected_descendant_survives_and_ancestor_is_dropped() {
    let text = rule("parent", r#"path = "~/Library/A""#, "medium", "remove")
        + &rule(
            "vault",
            r#"path = "~/Library/A/B/vault""#,
            "protected",
            "inspect_only",
        )
        + &rule("sibling", r#"path = "~/Library/A/other""#, "low", "remove");
    let rules = parse(&text).unwrap();
    let t = tree(&[
        ("/Users/tester/Library/A/B/vault/f", 8),
        ("/Users/tester/Library/A/other/f", 2),
    ]);
    let found = run(&t, &rules);
    assert_eq!(
        paths(&found),
        [
            "/Users/tester/Library/A/B/vault",
            "/Users/tester/Library/A/other",
        ]
    );
    assert_eq!(found[0].risk, RiskLevel::Protected);
}

#[test]
fn detector_disabled_rule_is_ignored() {
    let text = rule("a", r#"path = "~/Library/A""#, "low", "remove")
        .replace("enabled = true", "enabled = false");
    let rules = parse(&text).unwrap();
    assert_eq!(rules.rules.len(), 1);
    let t = tree(&[("/Users/tester/Library/A/x", 3)]);
    assert!(run(&t, &rules).is_empty());
}

#[test]
fn detector_rejects_unknown_field_such_as_command() {
    let base = rule("a", r#"path = "~/Library/A""#, "low", "remove");
    assert!(parse(&base).is_ok());
    for (section, extra) in [
        ("[rules.cleanup]", "command = \"rm -rf\""),
        ("[rules.match]", "command = \"rm -rf\""),
        ("[rules.assessment]", "script = \"x\""),
        ("enabled = true", "command = \"rm -rf\""),
    ] {
        let text = base.replace(section, &format!("{section}\n{extra}"));
        assert!(
            matches!(parse(&text), Err(RuleError::Parse { .. })),
            "extra field after {section} was accepted"
        );
    }
}

#[test]
fn detector_rejects_duplicate_rule_id() {
    let text = rule("a", r#"path = "~/Library/A""#, "low", "remove")
        + &rule("a", r#"path = "~/Library/B""#, "low", "remove");
    assert!(matches!(parse(&text), Err(RuleError::Invalid(msg)) if msg.contains("duplicate")));
}

#[test]
fn detector_rejects_match_with_both_or_neither_key() {
    let both = rule(
        "a",
        "path = \"~/Library/A\"\nchildren_of = \"~/Library/B\"",
        "low",
        "remove",
    );
    assert!(matches!(parse(&both), Err(RuleError::Invalid(_))));
    let neither = rule("a", "", "low", "remove");
    assert!(matches!(parse(&neither), Err(RuleError::Invalid(_))));
    let relative = rule("a", r#"path = "Library/A""#, "low", "remove");
    assert!(matches!(parse(&relative), Err(RuleError::Invalid(_))));
}

#[test]
fn detector_managed_strategy_requires_matching_action() {
    let missing = rule("a", r#"path = "~/Library/A""#, "low", "managed");
    assert!(matches!(parse(&missing), Err(RuleError::Invalid(_))));

    let ok = missing.replace(
        "strategy = \"managed\"",
        "strategy = \"managed\"\nmanaged_action = \"docker_prune\"",
    );
    assert_eq!(
        parse(&ok).unwrap().rules[0].strategy,
        CleanupStrategy::ManagedOperation(ManagedAction::DockerPrune)
    );

    let stray = rule("a", r#"path = "~/Library/A""#, "low", "remove").replace(
        "strategy = \"remove\"",
        "strategy = \"remove\"\nmanaged_action = \"docker_prune\"",
    );
    assert!(matches!(parse(&stray), Err(RuleError::Invalid(_))));

    let unknown = ok.replace("docker_prune", "run_shell");
    assert!(matches!(parse(&unknown), Err(RuleError::Parse { .. })));
}

// --- user rules file (rules.local.toml) ---

/// `rule()` output rewritten to the user file's `[[rule]]` table name.
fn user_rule(id: &str, target: &str, risk: &str, strategy: &str) -> String {
    rule(id, target, risk, strategy)
        .replace("[[rules]]", "[[rule]]")
        .replace("[rules.", "[rule.")
}

/// Write `text` as a user rules file in a temp dir and load it.
fn load_user(text: &str) -> Result<UserRules, RuleError> {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("rules.local.toml");
    std::fs::write(&path, text).unwrap();
    UserRules::load(&path)
}

fn with_user(text: &str) -> Result<(RuleSet, Vec<String>), RuleError> {
    RuleSet::builtin().unwrap().with_user(&load_user(text)?)
}

fn candidate<'a>(found: &'a [JunkCandidate], path: &str) -> &'a JunkCandidate {
    found
        .iter()
        .find(|c| c.path == Path::new(path))
        .unwrap_or_else(|| panic!("no candidate at {path}"))
}

#[test]
fn detector_user_default_path_is_under_application_support() {
    assert_eq!(
        UserRules::default_path(Path::new(HOME)),
        Path::new("/Users/tester/Library/Application Support/shift-out/rules.local.toml")
    );
}

#[test]
fn detector_user_missing_file_is_empty() {
    let dir = tempfile::tempdir().unwrap();
    let user = UserRules::load(&dir.path().join("rules.local.toml")).unwrap();
    assert!(user.is_empty());
    assert!(user.overrides().is_empty());
    assert!(user.ignores().is_empty());

    let builtin = RuleSet::builtin().unwrap();
    let (set, warnings) = builtin.clone().with_user(&user).unwrap();
    assert!(warnings.is_empty());
    assert_eq!(
        run(&fake_machine(), &set),
        run(&fake_machine(), &builtin),
        "an empty user file must not change detection"
    );
}

#[test]
fn detector_user_malformed_file_is_an_error() {
    assert!(matches!(
        load_user("[[override]\nrule ="),
        Err(RuleError::Parse { .. })
    ));
    assert!(matches!(
        load_user("[[override]]\nrule = \"pnpm-cache\"\nrisk = \"extreme\"\n"),
        Err(RuleError::Parse { .. })
    ));
    let twice =
        "[[override]]\nrule = \"a\"\nrisk = \"low\"\n[[override]]\nrule = \"a\"\nrisk = \"high\"\n";
    assert!(matches!(load_user(twice), Err(RuleError::Invalid(msg)) if msg.contains('a')));
    for path in ["Library/Caches/x", "~", "~/Library/../Documents"] {
        let text = format!("[[ignore]]\npath = \"{path}\"\n");
        assert!(
            matches!(load_user(&text), Err(RuleError::Invalid(_))),
            "ignore path {path} was accepted"
        );
    }
}

#[test]
fn detector_user_override_raises_and_lowers_risk_with_reason() {
    let pnpm_cache = "/Users/tester/Library/Caches/pnpm";
    let derived = "/Users/tester/Library/Developer/Xcode/DerivedData";
    let before = run(&fake_machine(), &RuleSet::builtin().unwrap());
    assert_eq!(candidate(&before, pnpm_cache).risk, RiskLevel::Low);
    assert_eq!(candidate(&before, derived).risk, RiskLevel::Medium);

    let (set, warnings) = with_user(
        r#"
[[override]]
rule = "pnpm-cache"
risk = "high"

[[override]]
rule = "xcode-derived-data"
risk = "low"
"#,
    )
    .unwrap();
    assert!(warnings.is_empty());
    let after = run(&fake_machine(), &set);

    let raised = candidate(&after, pnpm_cache);
    assert_eq!(raised.rule_id, "pnpm-cache");
    assert_eq!(raised.risk, RiskLevel::High);
    assert!(
        raised
            .reasons
            .contains(&"Risk set to High in rules.local.toml".to_string()),
        "{:?}",
        raised.reasons
    );

    let lowered = candidate(&after, derived);
    assert_eq!(lowered.risk, RiskLevel::Low);
    assert!(
        lowered
            .reasons
            .contains(&"Risk set to Low in rules.local.toml".to_string())
    );

    // Rules without an override carry no such line.
    let untouched = candidate(&after, "/Users/tester/Library/Caches/pip");
    assert!(untouched.reasons.iter().all(|r| !r.contains("rules.local")));
}

#[test]
fn detector_user_override_on_protected_builtin_is_an_error() {
    let builtin = RuleSet::builtin().unwrap();
    let protected: Vec<&Rule> = builtin
        .rules
        .iter()
        .filter(|rule| rule.risk == RiskLevel::Protected)
        .collect();
    assert!(!protected.is_empty());
    for rule in protected {
        for risk in ["low", "protected"] {
            let text = format!("[[override]]\nrule = \"{}\"\nrisk = \"{risk}\"\n", rule.id);
            assert!(
                matches!(with_user(&text), Err(RuleError::Invalid(msg)) if msg.contains(&rule.id)),
                "override of {} to {risk} was accepted",
                rule.id
            );
        }
    }
}

#[test]
fn detector_user_override_to_protected_works() {
    let (set, _) =
        with_user("[[override]]\nrule = \"pnpm-cache\"\nrisk = \"protected\"\n").unwrap();
    let found = run(&fake_machine(), &set);
    let c = candidate(&found, "/Users/tester/Library/Caches/pnpm");
    assert_eq!(c.risk, RiskLevel::Protected);
    assert!(
        c.reasons
            .contains(&"Risk set to Protected in rules.local.toml".to_string())
    );
}

#[test]
fn detector_user_unknown_rule_id_is_a_warning_and_kept_on_save() {
    let user = load_user("[[override]]\nrule = \"gone-in-v2\"\nrisk = \"high\"\n").unwrap();
    let builtin = RuleSet::builtin().unwrap();
    let (set, warnings) = builtin.clone().with_user(&user).unwrap();
    assert_eq!(warnings.len(), 1);
    assert!(warnings[0].contains("gone-in-v2"), "{warnings:?}");
    assert_eq!(run(&fake_machine(), &set), run(&fake_machine(), &builtin));

    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("rules.local.toml");
    user.save(&path).unwrap();
    assert_eq!(
        UserRules::load(&path).unwrap().overrides(),
        vec![("gone-in-v2".to_string(), RiskLevel::High)]
    );
}

#[test]
fn detector_user_extra_rule_produces_candidates() {
    let text = user_rule(
        "my-tool-cache",
        r#"path = "~/.mytool/cache""#,
        "low",
        "remove",
    );
    let (set, warnings) = with_user(&text).unwrap();
    assert!(warnings.is_empty());
    assert_eq!(set.rules.len(), RuleSet::builtin().unwrap().rules.len() + 1);

    let t = tree(&[
        ("/Users/tester/.mytool/cache/blob", 70),
        ("/Users/tester/.mytool/config", 1),
    ]);
    let found = run(&t, &set);
    assert_eq!(paths(&found), ["/Users/tester/.mytool/cache"]);
    assert_eq!(found[0].rule_id, "my-tool-cache");
    assert_eq!(found[0].estimated_reclaimable_bytes, Some(70));
}

#[test]
fn detector_user_extra_rule_takes_part_in_conflict_resolution() {
    // A High inspect-only user rule inside a built-in Low `app-caches` child:
    // the riskier descendant survives and the ancestor is dropped.
    let text = user_rule(
        "keep-this",
        r#"path = "~/Library/Caches/com.example.app/keep""#,
        "high",
        "inspect_only",
    );
    let (set, _) = with_user(&text).unwrap();
    let t = tree(&[
        ("/Users/tester/Library/Caches/com.example.app/keep/a", 5),
        ("/Users/tester/Library/Caches/com.example.app/other", 7),
    ]);
    let found = run(&t, &set);
    assert_eq!(
        paths(&found),
        ["/Users/tester/Library/Caches/com.example.app/keep"]
    );
    assert_eq!(found[0].risk, RiskLevel::High);
}

#[test]
fn detector_user_extra_rule_rejects_forbidden_targets() {
    for target in [
        r#"path = "~/Documents/x""#,
        r#"path = "/""#,
        r#"path = "~""#,
        r#"path = "~/Library/Caches/../../Documents""#,
        r#"path = "/Library/../etc""#,
        r#"children_of = "~""#,
        r#"children_of = "~/Library""#,
        r#"children_of = "~/Desktop""#,
    ] {
        let text = user_rule("bad-rule", target, "low", "remove");
        let result = load_user(&text);
        assert!(
            matches!(&result, Err(RuleError::Invalid(msg)) if msg.contains("bad-rule")),
            "{target} was accepted by load"
        );
    }
}

#[test]
fn detector_user_extra_rule_id_collision_is_an_error() {
    let colliding = user_rule("pnpm-cache", r#"path = "~/.mytool/cache""#, "low", "remove");
    assert!(
        load_user(&colliding).is_ok(),
        "load cannot know built-in ids"
    );
    assert!(
        matches!(with_user(&colliding), Err(RuleError::Invalid(msg)) if msg.contains("pnpm-cache"))
    );

    let twice = user_rule("mine", r#"path = "~/.a""#, "low", "remove")
        + &user_rule("mine", r#"path = "~/.b""#, "low", "remove");
    assert!(matches!(load_user(&twice), Err(RuleError::Invalid(msg)) if msg.contains("mine")));
}

#[test]
fn detector_user_rejects_unknown_keys_and_commands() {
    let base = user_rule("mine", r#"path = "~/.mytool/cache""#, "low", "remove");
    assert!(load_user(&base).is_ok());
    for (section, extra) in [
        ("[rule.cleanup]", "command = \"rm -rf\""),
        ("[rule.match]", "command = \"rm -rf\""),
        ("[rule.assessment]", "script = \"x\""),
        ("enabled = true", "command = \"rm -rf\""),
    ] {
        let text = base.replace(section, &format!("{section}\n{extra}"));
        assert!(
            matches!(load_user(&text), Err(RuleError::Parse { .. })),
            "extra field after {section} was accepted"
        );
    }
    for text in [
        "command = \"rm -rf ~\"\n",
        "[[rules]]\nid = \"x\"\n",
        "[[override]]\nrule = \"pnpm-cache\"\nrisk = \"high\"\ncommand = \"x\"\n",
        "[[override]]\nrule = \"pnpm-cache\"\nrisk = \"high\"\nstrategy = \"remove\"\n",
        "[[ignore]]\npath = \"~/x\"\ncommand = \"x\"\n",
    ] {
        assert!(
            matches!(load_user(text), Err(RuleError::Parse { .. })),
            "accepted: {text}"
        );
    }
}

#[test]
fn detector_user_ignore_drops_exact_descendant_and_ancestor_but_not_siblings() {
    let t = tree(&[
        ("/Users/tester/Library/Caches/JetBrains/IntelliJ/index", 100),
        ("/Users/tester/Library/Caches/JetBrainsToolbox/x", 40),
        ("/Users/tester/Library/Caches/com.example.app/data", 30),
        ("/Users/tester/Library/Logs/JetBrains/idea.log", 20),
        ("/Users/tester/.cargo/registry/cache/a.crate", 10),
        ("/Users/tester/.cargo/registry/index/b", 10),
    ]);
    let builtin = RuleSet::builtin().unwrap();
    assert_eq!(
        paths(&run(&t, &builtin)),
        [
            "/Users/tester/Library/Caches/JetBrains",
            "/Users/tester/Library/Caches/JetBrainsToolbox",
            "/Users/tester/Library/Caches/com.example.app",
            "/Users/tester/.cargo/registry",
            "/Users/tester/Library/Logs/JetBrains",
        ]
    );
    let detect_ignoring = |ignored: &str| {
        let mut user = UserRules::default();
        user.add_ignore(ignored).unwrap();
        let (set, warnings) = builtin.clone().with_user(&user).unwrap();
        assert!(warnings.is_empty());
        run(&t, &set)
    };

    // Exact path, `~` expanded against the home given to `detect`. The sibling whose
    // name merely shares the prefix (`JetBrainsToolbox`) stays.
    assert_eq!(
        paths(&detect_ignoring("~/Library/Caches/JetBrains")),
        [
            "/Users/tester/Library/Caches/JetBrainsToolbox",
            "/Users/tester/Library/Caches/com.example.app",
            "/Users/tester/.cargo/registry",
            "/Users/tester/Library/Logs/JetBrains",
        ]
    );
    // Candidates inside the ignored path (absolute form, trailing slash).
    assert_eq!(
        paths(&detect_ignoring("/Users/tester/Library/Caches/")),
        [
            "/Users/tester/.cargo/registry",
            "/Users/tester/Library/Logs/JetBrains",
        ]
    );
    // A candidate that is an ancestor of the ignored path, even when that path
    // is not in the scanned tree.
    for ignored in [
        "~/.cargo/registry/cache/a.crate",
        "~/.cargo/registry/src/not-scanned",
    ] {
        assert_eq!(
            paths(&detect_ignoring(ignored)),
            [
                "/Users/tester/Library/Caches/JetBrains",
                "/Users/tester/Library/Caches/JetBrainsToolbox",
                "/Users/tester/Library/Caches/com.example.app",
                "/Users/tester/Library/Logs/JetBrains",
            ],
            "ignoring {ignored}"
        );
    }
}

/// Candidates left after adding `ignored` to the built-in rules, with `home` as home.
fn detect_ignoring(t: &FileTree, home: &Path, ignored: &str) -> Vec<String> {
    let mut user = UserRules::default();
    user.add_ignore(ignored).unwrap();
    let (set, warnings) = RuleSet::builtin().unwrap().with_user(&user).unwrap();
    assert!(warnings.is_empty());
    let found = detect(t, &set, home);
    paths(&found).into_iter().map(str::to_string).collect()
}

#[test]
fn detector_user_ignore_matches_regardless_of_letter_case() {
    // None of these paths exist on disk: this is the comparison of the written spelling.
    let t = tree(&[
        ("/Users/tester/Library/Caches/JetBrains/IntelliJ/index", 100),
        ("/Users/tester/Library/Caches/JetBrainsToolbox/x", 40),
        ("/Users/tester/Library/Caches/Ünïcode/x", 30),
        ("/Users/tester/.cargo/registry/cache/a.crate", 10),
    ]);
    let ignoring = |ignored: &str| detect_ignoring(&t, Path::new(HOME), ignored);
    let jetbrains = "/Users/tester/Library/Caches/JetBrains";
    let toolbox = "/Users/tester/Library/Caches/JetBrainsToolbox";
    let unicode = "/Users/tester/Library/Caches/Ünïcode";
    let registry = "/Users/tester/.cargo/registry";

    // Exact path in another case; the sibling sharing the prefix stays.
    for ignored in [
        "~/library/caches/jetbrains",
        "~/LIBRARY/CACHES/JETBRAINS/",
        "/users/TESTER/Library/Caches/jetBrains",
    ] {
        assert_eq!(ignoring(ignored), [toolbox, unicode, registry], "{ignored}");
    }
    // Non-ASCII letters fold too.
    assert_eq!(
        ignoring("~/Library/Caches/üNÏCODE"),
        [jetbrains, toolbox, registry]
    );
    // A candidate inside the ignored path.
    assert_eq!(ignoring("~/LIBRARY/caches"), [registry]);
    // A candidate that is an ancestor of the ignored path.
    for ignored in [
        "~/.Cargo/Registry/Cache/A.crate",
        "~/.CARGO/registry/src/not-scanned",
    ] {
        assert_eq!(
            ignoring(ignored),
            [jetbrains, toolbox, unicode],
            "{ignored}"
        );
    }
    // A different name is still a different path.
    assert_eq!(
        ignoring("~/Library/Caches/JetBrain"),
        [jetbrains, toolbox, unicode, registry]
    );
}

#[test]
fn detector_user_ignore_matches_through_symlinked_spelling() {
    let dir = tempfile::tempdir().unwrap();
    let real_home = dir.path().join("real/home");
    std::fs::create_dir_all(real_home.join("Library/Caches/Example/data")).unwrap();
    std::fs::create_dir_all(real_home.join("Library/Caches/Other")).unwrap();
    std::fs::create_dir_all(real_home.join(".cargo/registry/cache")).unwrap();
    let link_home = dir.path().join("link");
    std::os::unix::fs::symlink(&real_home, &link_home).unwrap();
    let (real, link) = (real_home.to_str().unwrap(), link_home.to_str().unwrap());

    for (scanned, written) in [(link, real), (real, link)] {
        // The scan saw one spelling of home, the ignore entry is written with the other.
        let t = tree(&[
            (&format!("{scanned}/Library/Caches/Example/data"), 100),
            (&format!("{scanned}/Library/Caches/Other"), 50),
            (&format!("{scanned}/.cargo/registry/cache"), 10),
        ]);
        let ignoring = |ignored: &str| detect_ignoring(&t, Path::new(scanned), ignored);
        let example = format!("{scanned}/Library/Caches/Example");
        let other = format!("{scanned}/Library/Caches/Other");
        let registry = format!("{scanned}/.cargo/registry");
        assert_eq!(
            ignoring("/nowhere/else"),
            [example.as_str(), other.as_str(), registry.as_str()]
        );

        // Exact path, and the same in another letter case.
        assert_eq!(
            ignoring(&format!("{written}/Library/Caches/Example")),
            [other.as_str(), registry.as_str()]
        );
        assert_eq!(
            ignoring(&format!("{written}/LIBRARY/caches/EXAMPLE")),
            [other.as_str(), registry.as_str()]
        );
        // Candidates inside the ignored path.
        assert_eq!(
            ignoring(&format!("{written}/Library/Caches")),
            [registry.as_str()]
        );
        // A candidate that is an ancestor of the ignored path, which exists on disk...
        assert_eq!(
            ignoring(&format!("{written}/.cargo/registry/cache")),
            [example.as_str(), other.as_str()]
        );
        // ...and of one that does not: the part that exists is still resolved.
        assert_eq!(
            ignoring(&format!("{written}/.cargo/registry/src/missing")),
            [example.as_str(), other.as_str()]
        );
    }
}

#[test]
fn detector_user_ignore_of_missing_path_falls_back_to_written_spelling() {
    // Nothing here exists on disk, so nothing can be resolved.
    let t = tree(&[
        ("/no-such-root/home/Library/Caches/Example/data", 100),
        ("/no-such-root/home/Library/Caches/Other/x", 50),
    ]);
    let ignoring = |ignored: &str| detect_ignoring(&t, Path::new("/no-such-root/home"), ignored);
    let other = ["/no-such-root/home/Library/Caches/Other"];
    assert_eq!(ignoring("~/Library/Caches/Example"), other);
    assert_eq!(
        ignoring("/no-such-root/home/Library/Caches/Example/data/deeper"),
        other
    );
    assert_eq!(ignoring("/elsewhere/Library/Caches/Example").len(), 2);
}

#[test]
fn detector_poetry_cache_and_virtualenvs_are_separate_candidates() {
    let poetry = "/Users/tester/Library/Caches/pypoetry";
    let t = tree(&[
        (
            &format!("{poetry}/artifacts/ab/cd/pkg-1.0-py3-none-any.whl"),
            300,
        ),
        (&format!("{poetry}/cache/repositories/PyPI/_http/a"), 200),
        (
            &format!("{poetry}/virtualenvs/proj-AbCd-py3.12/bin/python"),
            900,
        ),
    ]);
    let found = run(&t, &RuleSet::builtin().unwrap());
    assert_eq!(
        paths(&found),
        [
            format!("{poetry}/virtualenvs"),
            format!("{poetry}/artifacts"),
            format!("{poetry}/cache"),
        ]
    );
    let envs = &found[0];
    assert_eq!(envs.rule_id, "poetry-virtualenvs");
    assert_eq!(envs.risk, RiskLevel::High);
    assert_eq!(envs.cleanup_strategy, CleanupStrategy::Remove);
    for cache in &found[1..] {
        assert_eq!(cache.rule_id, "poetry-cache");
        assert_eq!(cache.risk, RiskLevel::Low);
        assert_eq!(cache.regenerability, Regenerability::Regenerable);
        assert_eq!(cache.cleanup_strategy, CleanupStrategy::Remove);
        // No Low item contains the environments.
        assert!(!envs.path.starts_with(&cache.path));
        assert!(!cache.path.to_str().unwrap().contains("virtualenvs"));
    }

    // Without environments the cache folders are still listed one by one, never `pypoetry`.
    let t = tree(&[(&format!("{poetry}/cache/repositories/a"), 200)]);
    let found = run(&t, &RuleSet::builtin().unwrap());
    assert_eq!(paths(&found), [format!("{poetry}/cache")]);
}

#[test]
fn detector_home_dot_directory_rules_match_only_their_target() {
    // (rule id, target, risk, strategy, entries beside the target that must stay untouched)
    let cases: [(&str, &str, RiskLevel, CleanupStrategy, &[&str]); 4] = [
        (
            "npm-npx-cache",
            ".npm/_npx",
            RiskLevel::Medium,
            CleanupStrategy::Remove,
            &[".npm/_logs/a.log", ".npm/_prebuilds/a", ".npmrc"],
        ),
        (
            "uv-cache",
            ".cache/uv",
            RiskLevel::Medium,
            CleanupStrategy::Remove,
            &[
                ".cache/uvx-other/a",
                ".cache/some-tool/browser-profile/Cookies",
                ".local/share/uv/python/cpython/bin/python",
                ".local/share/uv/tools/tool/bin/tool",
                ".local/bin/uv",
            ],
        ),
        (
            "puppeteer-browsers",
            ".cache/puppeteer",
            RiskLevel::Medium,
            CleanupStrategy::Remove,
            &[".cache/puppeteer-profile/a", ".cache/gh/a"],
        ),
        (
            "lmstudio-models",
            ".lmstudio/models",
            RiskLevel::High,
            CleanupStrategy::Remove,
            &[
                ".lmstudio/conversations/a.json",
                ".lmstudio/extensions/backends/a",
                ".lmstudio/credentials/a",
                ".lmstudio/bin/lms",
            ],
        ),
    ];
    let builtin = RuleSet::builtin().unwrap();
    for (id, target, risk, strategy, beside) in cases {
        let mut entries = vec![(format!("{HOME}/{target}/a/b"), 500)];
        entries.extend(beside.iter().map(|path| (format!("{HOME}/{path}"), 9000)));
        let entries: Vec<(&str, u64)> = entries.iter().map(|(p, s)| (p.as_str(), *s)).collect();
        let found = run(&tree(&entries), &builtin);
        assert_eq!(paths(&found), [format!("{HOME}/{target}")], "{id}");
        assert_eq!(found[0].rule_id, id);
        assert_eq!(found[0].risk, risk, "{id}");
        assert_eq!(found[0].cleanup_strategy, strategy, "{id}");
        assert_eq!(found[0].estimated_reclaimable_bytes, Some(500), "{id}");
    }
}

#[test]
fn detector_user_add_ignore_validates_and_does_not_duplicate() {
    let mut user = UserRules::default();
    for bad in [
        "Library/Caches/x",
        "./x",
        "",
        "~",
        "~user/x",
        "~/Library/../Documents",
        "/tmp/../etc",
    ] {
        assert!(
            matches!(user.add_ignore(bad), Err(RuleError::Invalid(_))),
            "{bad} was accepted"
        );
    }
    assert!(user.is_empty());

    user.add_ignore("~/Library/Caches/JetBrains").unwrap();
    user.add_ignore("/Library/Logs/x").unwrap();
    user.add_ignore("~/Library/Caches/JetBrains").unwrap();
    assert_eq!(
        user.ignores(),
        ["~/Library/Caches/JetBrains", "/Library/Logs/x"]
    );

    assert!(user.remove_ignore("/Library/Logs/x"));
    assert!(!user.remove_ignore("/Library/Logs/x"));
    assert_eq!(user.ignores(), ["~/Library/Caches/JetBrains"]);
}

#[test]
fn detector_user_set_risk_replaces_and_clear_risk_reports() {
    let mut user = UserRules::default();
    user.set_risk("pnpm-cache", RiskLevel::High);
    user.set_risk("pip-cache", RiskLevel::Low);
    user.set_risk("pnpm-cache", RiskLevel::Medium);
    assert_eq!(
        user.overrides(),
        vec![
            ("pnpm-cache".to_string(), RiskLevel::Medium),
            ("pip-cache".to_string(), RiskLevel::Low),
        ]
    );
    assert!(!user.is_empty());

    assert!(user.clear_risk("pnpm-cache"));
    assert!(!user.clear_risk("pnpm-cache"));
    assert!(!user.clear_risk("never-set"));
    assert!(user.clear_risk("pip-cache"));
    assert!(user.is_empty());
}

#[test]
fn detector_user_save_then_load_round_trips() {
    let text = String::from(
        r#"
# a comment that save may drop
[[override]]
rule = "pnpm-cache"
risk = "high"

[[override]]
rule = "gone-in-v2"
risk = "protected"

[[ignore]]
path = "~/Library/Caches/JetBrains"
"#,
    ) + &user_rule(
        "mine-children",
        "children_of = \"~/.mytool\"\nexclude = [\"keep*\"]\nsubpath = \"cache\"",
        "medium",
        "remove",
    ) + &user_rule("mine-managed", r#"path = "~/.other""#, "low", "managed").replace(
        "strategy = \"managed\"",
        "strategy = \"managed\"\nmanaged_action = \"docker_prune\"",
    );
    let mut user = load_user(&text).unwrap();
    user.add_ignore("/Library/Logs/x").unwrap();
    user.set_risk("pip-cache", RiskLevel::Low);

    let dir = tempfile::tempdir().unwrap();
    // The parent directory does not exist yet.
    let path = dir.path().join("shift-out/nested/rules.local.toml");
    user.save(&path).unwrap();
    let loaded = UserRules::load(&path).unwrap();
    assert_eq!(loaded, user);
    assert_eq!(loaded.overrides().len(), 3);
    assert_eq!(loaded.ignores().len(), 2);
    assert_eq!(loaded.rules.len(), 2);

    // Saving over an existing file replaces it and leaves no temp file behind.
    let mut smaller = loaded.clone();
    assert!(smaller.clear_risk("gone-in-v2"));
    smaller.save(&path).unwrap();
    assert_eq!(UserRules::load(&path).unwrap(), smaller);
    let names: Vec<_> = std::fs::read_dir(path.parent().unwrap())
        .unwrap()
        .map(|entry| entry.unwrap().file_name())
        .collect();
    assert_eq!(names, ["rules.local.toml"]);

    // An empty set round-trips too.
    let empty_path = dir.path().join("empty.toml");
    UserRules::default().save(&empty_path).unwrap();
    assert!(UserRules::load(&empty_path).unwrap().is_empty());
}

#[test]
fn detector_user_list_reports_default_and_effective_risk() {
    let builtin = RuleSet::builtin().unwrap();
    let plain = builtin.list();
    assert_eq!(plain.len(), builtin.rules.len());
    assert!(
        plain
            .iter()
            .all(|info| info.risk == info.default_risk && !info.user_defined)
    );

    let text = String::from("[[override]]\nrule = \"pnpm-cache\"\nrisk = \"high\"\n")
        + &user_rule("mine", r#"path = "~/.mytool/cache""#, "medium", "remove");
    let (set, _) = with_user(&text).unwrap();
    let list = set.list();
    assert_eq!(list.len(), plain.len() + 1);

    let pnpm = list.iter().find(|info| info.id == "pnpm-cache").unwrap();
    assert_eq!(pnpm.default_risk, RiskLevel::Low);
    assert_eq!(pnpm.risk, RiskLevel::High);
    assert!(!pnpm.user_defined);

    let mine = list.last().unwrap();
    assert_eq!(
        *mine,
        RuleInfo {
            id: "mine".into(),
            name: "Rule mine".into(),
            category: JunkCategory::Cache,
            default_risk: RiskLevel::Medium,
            risk: RiskLevel::Medium,
            strategy: CleanupStrategy::Remove,
            user_defined: true,
        }
    );
    let others = list
        .iter()
        .filter(|info| info.id != "pnpm-cache" && info.id != "mine");
    assert!(others.clone().count() == plain.len() - 1);
    assert!(
        others
            .into_iter()
            .all(|info| info.risk == info.default_risk)
    );
}

#[test]
fn detector_absolute_target_in_a_forbidden_location_yields_nothing() {
    let t = tree(&[
        ("/Users/tester/Documents/Work/cache/x", 100),
        ("/Users/tester/Desktop/y", 50),
        ("/Users/tester/Library/Caches/app/x", 10),
        ("/Users/other/Documents/z", 7),
    ]);
    let home = Path::new(HOME);

    // Loading accepts all of these: home is not known yet, so only the `~` form is checked there.
    for (target, children_of) in [
        (r#"path = "/Users/tester/Documents""#, false),
        (r#"path = "/Users/tester/Documents/Work/cache""#, false),
        (r#"path = "/Users/tester/Desktop/y""#, false),
        (r#"children_of = "/Users/tester/Documents""#, true),
        (r#"children_of = "/Users/tester/Documents/Work""#, true),
        (r#"children_of = "/Users/tester/Desktop""#, true),
        (r#"path = "/Users/tester""#, false),
        (r#"children_of = "/Users/tester""#, true),
        (r#"children_of = "/Users/tester/Library""#, true),
    ] {
        let rules = parse(&rule("absolute", target, "low", "remove")).unwrap();
        let written = match &rules.rules[0].target {
            Match::Path(path) => path,
            Match::ChildrenOf { dir, .. } => dir,
        };
        assert!(
            is_forbidden_target(Path::new(written), children_of, home),
            "{target}"
        );
        assert_eq!(paths(&run(&t, &rules)), [] as [&str; 0], "{target}");
    }

    // Any other spelling of the same location is forbidden too.
    for path in [
        "/users/TESTER",
        "/users/tester/documents",
        "/USERS/TESTER/DOCUMENTS/Work/cache",
        "/Users/tester/dEsKtOp/y",
        "/Users/tester/downloads",
        "/Users/tester/PICTURES/a",
        "/Users/tester/movies/a",
        "/Users/tester/MUSIC",
    ] {
        assert!(is_forbidden_target(Path::new(path), false, home), "{path}");
    }
    assert!(is_forbidden_target(
        Path::new("/users/tester/LIBRARY"),
        true,
        home
    ));

    // A rule that reaches into home from above yields nothing at home or in a personal folder.
    let reaching = |target: &str| {
        let rules = parse(&rule("reaching", target, "low", "remove")).unwrap();
        run(&t, &rules)
            .into_iter()
            .map(|c| c.path)
            .collect::<Vec<_>>()
    };
    assert_eq!(
        reaching(r#"children_of = "/Users""#),
        [Path::new("/Users/other")]
    );
    assert_eq!(
        reaching("children_of = \"/Users\"\nsubpath = \"Documents/Work\""),
        [] as [&Path; 0]
    );
    assert_eq!(
        reaching("children_of = \"/Users\"\nsubpath = \"Library/Caches\""),
        [Path::new("/Users/tester/Library/Caches")]
    );

    // Absolute targets elsewhere work as they did, including what loading allows in home.
    for (target, expected) in [
        (
            r#"path = "/Users/tester/Library/Caches/app""#,
            "/Users/tester/Library/Caches/app",
        ),
        (
            r#"children_of = "/Users/tester/Library/Caches""#,
            "/Users/tester/Library/Caches/app",
        ),
        (r#"path = "/Users/tester/Library""#, "/Users/tester/Library"),
        (r#"path = "~/Library""#, "/Users/tester/Library"),
        // Someone else's home: the list follows `home` only.
        (
            r#"path = "/Users/other/Documents/z""#,
            "/Users/other/Documents/z",
        ),
    ] {
        let rules = parse(&rule("fine", target, "low", "remove")).unwrap();
        assert_eq!(paths(&run(&t, &rules)), [expected], "{target}");
    }
}

#[test]
fn detector_forbidden_location_is_recognised_through_symlinked_spellings() {
    let dir = tempfile::tempdir().unwrap();
    let real_home = dir.path().canonicalize().unwrap().join("real/home");
    std::fs::create_dir_all(real_home.join("Documents/Work")).unwrap();
    std::fs::create_dir_all(real_home.join("Library/Caches/app")).unwrap();
    let link_home = dir.path().join("link");
    std::os::unix::fs::symlink(&real_home, &link_home).unwrap();
    // A symlink outside home that leads into a personal folder.
    let alias = dir.path().join("alias");
    std::os::unix::fs::symlink(real_home.join("Documents"), &alias).unwrap();
    let (real, link) = (real_home.to_str().unwrap(), link_home.to_str().unwrap());
    let alias = alias.to_str().unwrap();

    // The rule spells home one way, `detect` is given the other.
    for (written, given) in [(real, link), (link, real)] {
        let t = tree(&[
            (&format!("{written}/Documents/Work/x"), 100),
            (&format!("{written}/Library/Caches/app/x"), 10),
            (&format!("{alias}/Work/x"), 5),
        ]);
        let found = |target: String| {
            let rules = parse(&rule("absolute", &target, "low", "remove")).unwrap();
            let found = detect(&t, &rules, Path::new(given));
            paths(&found)
                .into_iter()
                .map(str::to_string)
                .collect::<Vec<_>>()
        };
        for target in [
            format!(r#"path = "{written}/Documents/Work""#),
            format!(r#"children_of = "{written}/Documents""#),
            format!(r#"path = "{written}""#),
            format!(r#"children_of = "{written}/Library""#),
            format!(r#"path = "{alias}/Work""#),
            format!(r#"children_of = "{alias}""#),
        ] {
            assert_eq!(found(target.clone()), [] as [&str; 0], "{target}");
        }
        assert_eq!(
            found(format!(r#"path = "{written}/Library/Caches/app""#)),
            [format!("{written}/Library/Caches/app")]
        );
    }
}

// --- strategy ids ---

#[test]
fn detector_builtin_rules_use_the_remove_strategy_id() {
    for (path, text) in BUILTIN {
        assert!(!text.contains("move_to_trash"), "{path}");
        assert!(!text.contains("permanent_delete"), "{path}");
    }
    let rules = RuleSet::builtin().unwrap();
    assert_eq!(rules.rules.len(), 48);
    let removable = |rule: &&Rule| rule.strategy == CleanupStrategy::Remove;
    assert_eq!(rules.rules.iter().filter(removable).count(), 40);
}

#[test]
fn detector_reads_the_move_to_trash_id_as_remove_and_writes_remove() {
    let builtin_format = rule("old", r#"path = "~/Library/A""#, "low", "move_to_trash");
    let rules = parse(&builtin_format).unwrap();
    assert_eq!(rules.rules[0].strategy, CleanupStrategy::Remove);

    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("rules.local.toml");
    let text = user_rule("mine", r#"path = "~/.mine""#, "low", "move_to_trash");
    std::fs::write(&path, &text).unwrap();
    let user = UserRules::load(&path).unwrap();
    let (set, warnings) = RuleSet::builtin().unwrap().with_user(&user).unwrap();
    assert!(warnings.is_empty());
    let mine = set.rules.iter().find(|rule| rule.id == "mine").unwrap();
    assert_eq!(mine.strategy, CleanupStrategy::Remove);

    user.save(&path).unwrap();
    let saved = std::fs::read_to_string(&path).unwrap();
    assert!(saved.contains("strategy = \"remove\""), "{saved}");
    assert!(!saved.contains("move_to_trash"), "{saved}");
    assert_eq!(UserRules::load(&path).unwrap(), user);
}

#[test]
fn detector_rejects_the_permanent_delete_id_and_names_remove() {
    let builtin_format = rule("gone", r#"path = "~/Library/A""#, "low", "permanent_delete");
    let user_format = user_rule("gone", r#"path = "~/.gone""#, "low", "permanent_delete");
    for result in [
        parse(&builtin_format).map(|_| ()),
        load_user(&user_format).map(|_| ()),
    ] {
        match result {
            Err(RuleError::Invalid(message)) => {
                assert!(
                    message.starts_with("gone: `permanent_delete` is not"),
                    "{message}"
                );
                assert!(message.contains("use `remove`"), "{message}");
            }
            other => panic!("expected the rule to be rejected, got {other:?}"),
        }
    }
}

// --- the reclaimable estimate and hard links: real files in a tempdir, really scanned ---

const STORE: &str = "Library/Caches/store";

/// A fake home with a content store at `STORE` holding `store/plain` (never linked) and
/// whatever `link` adds. Returns the scan of the home and the store's candidate.
fn scanned_store(link: fn(home: &Path, outside: &Path)) -> (FileTree, JunkCandidate) {
    let tmp = tempfile::tempdir().unwrap();
    // Resolved, so the path the rule expands to is the one the scan recorded.
    let base = tmp.path().canonicalize().unwrap();
    let home = base.join("home");
    let outside = base.join("outside-the-scan");
    std::fs::create_dir_all(home.join(STORE)).unwrap();
    std::fs::create_dir_all(&outside).unwrap();
    std::fs::write(home.join(STORE).join("plain"), vec![1u8; 10_000]).unwrap();
    link(&home, &outside);

    let cancel = std::sync::atomic::AtomicBool::new(false);
    let scan = crate::scanner::scan(&home, &Default::default(), &cancel, &mut |_| {});
    assert!(scan.complete);
    let target = format!(r#"path = "~/{STORE}""#);
    let rules = parse(&rule("store", &target, "low", "remove")).unwrap();
    let mut found = detect(&scan.tree, &rules, &home);
    assert_eq!(found.len(), 1);
    assert_eq!(found[0].path, home.join(STORE));
    (scan.tree, found.remove(0))
}

fn allocated(tree: &FileTree, rel: &str) -> u64 {
    tree.node(tree.find(&tree.root_path.join(rel)).unwrap())
        .allocated_size()
}

fn shared_file(path: &Path) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, vec![2u8; 50_000]).unwrap();
}

#[test]
fn detector_estimate_counts_a_file_whose_links_are_all_inside_the_candidate() {
    let (tree, store) = scanned_store(|home, _| {
        shared_file(&home.join(STORE).join("files/aa/blob"));
        std::fs::create_dir_all(home.join(STORE).join("index")).unwrap();
        std::fs::hard_link(
            home.join(STORE).join("files/aa/blob"),
            home.join(STORE).join("index/blob-by-name"),
        )
        .unwrap();
    });
    assert_eq!(tree.hard_links.len(), 1);
    let size = allocated(&tree, STORE);
    assert!(size >= 60_000);
    // Removing the store removes both names, so the file is freed: the estimate is the size.
    assert_eq!(store.estimated_reclaimable_bytes, Some(size));
}

#[test]
fn detector_estimate_leaves_out_a_file_linked_from_outside_the_candidate() {
    // The store's name is the shallower one, so the tree shows the bytes inside the store.
    let (tree, store) = scanned_store(|home, _| {
        shared_file(&home.join(STORE).join("blob"));
        let project = home.join("code/project/node_modules/pkg/lib");
        std::fs::create_dir_all(&project).unwrap();
        std::fs::hard_link(home.join(STORE).join("blob"), project.join("index.js")).unwrap();
    });
    let blob = allocated(&tree, &format!("{STORE}/blob"));
    assert!(blob >= 50_000, "the store's name carries the bytes");
    assert_eq!(
        allocated(&tree, "code/project/node_modules/pkg/lib/index.js"),
        0
    );
    let size = allocated(&tree, STORE);
    // The size the tree shows includes the shared file; the estimate does not: the project
    // still has it after the store is gone.
    assert_eq!(store.estimated_reclaimable_bytes, Some(size - blob));
    assert_eq!(
        store.estimated_reclaimable_bytes,
        Some(allocated(&tree, &format!("{STORE}/plain")) + own_blocks(&tree, STORE))
    );
}

#[test]
fn candidate_sizes_are_equal_when_every_link_is_inside_the_candidate() {
    use crate::app::{reclaimable_bytes, shared_bytes, shared_explanation, size_on_disk_bytes};
    let (tree, store) = scanned_store(|home, _| {
        shared_file(&home.join(STORE).join("files/aa/blob"));
        std::fs::create_dir_all(home.join(STORE).join("index")).unwrap();
        std::fs::hard_link(
            home.join(STORE).join("files/aa/blob"),
            home.join(STORE).join("index/blob-by-name"),
        )
        .unwrap();
    });
    assert_eq!(tree.hard_links.len(), 1);
    assert_eq!(size_on_disk_bytes(&store), allocated(&tree, STORE));
    assert_eq!(reclaimable_bytes(&store), size_on_disk_bytes(&store));
    assert_eq!(shared_bytes(&store), 0);
    assert_eq!(shared_explanation(&store), None);
}

#[test]
fn candidate_sizes_differ_by_the_file_linked_from_outside_the_candidate() {
    use crate::app::{
        human_size, reclaimable_bytes, shared_bytes, shared_explanation, size_on_disk_bytes,
    };
    let (tree, store) = scanned_store(|home, _| {
        shared_file(&home.join(STORE).join("blob"));
        let project = home.join("code/project/node_modules/pkg/lib");
        std::fs::create_dir_all(&project).unwrap();
        std::fs::hard_link(home.join(STORE).join("blob"), project.join("index.js")).unwrap();
    });
    let blob = allocated(&tree, &format!("{STORE}/blob"));
    assert!(blob >= 50_000);
    // The size on disk is what the tree shows for the folder; the estimate is smaller by the
    // shared file, and the shared amount is exactly the difference.
    assert_eq!(size_on_disk_bytes(&store), allocated(&tree, STORE));
    assert!(reclaimable_bytes(&store) < size_on_disk_bytes(&store));
    assert_eq!(
        shared_bytes(&store),
        size_on_disk_bytes(&store) - reclaimable_bytes(&store)
    );
    assert_eq!(shared_bytes(&store), blob);
    assert_eq!(
        shared_explanation(&store),
        Some(format!(
            "{} is shared with files outside this item through hard links and stays on disk.",
            human_size(blob)
        ))
    );
}

#[test]
fn candidate_sizes_are_equal_without_hard_links() {
    use crate::app::{reclaimable_bytes, shared_bytes, shared_explanation, size_on_disk_bytes};
    let (tree, store) = scanned_store(|_, _| {});
    assert!(tree.hard_links.is_empty());
    assert!(size_on_disk_bytes(&store) >= 10_000);
    assert_eq!(size_on_disk_bytes(&store), allocated(&tree, STORE));
    assert_eq!(reclaimable_bytes(&store), size_on_disk_bytes(&store));
    assert_eq!(shared_bytes(&store), 0);
    assert_eq!(shared_explanation(&store), None);
}

#[test]
fn detector_estimate_is_the_same_when_the_outside_name_carries_the_bytes() {
    // The other name is shallower than the store's, so the tree shows the bytes there and
    // the store's name as 0 bytes.
    let (tree, store) = scanned_store(|home, _| {
        shared_file(&home.join("linked.bin"));
        std::fs::hard_link(home.join("linked.bin"), home.join(STORE).join("blob")).unwrap();
    });
    assert!(allocated(&tree, "linked.bin") >= 50_000);
    assert_eq!(allocated(&tree, &format!("{STORE}/blob")), 0);
    assert_eq!(
        store.estimated_reclaimable_bytes,
        Some(allocated(&tree, STORE))
    );
    assert_eq!(
        store.estimated_reclaimable_bytes,
        Some(allocated(&tree, &format!("{STORE}/plain")) + own_blocks(&tree, STORE))
    );
}

#[test]
fn detector_estimate_leaves_out_a_file_with_a_link_outside_the_scanned_root() {
    let (tree, store) = scanned_store(|home, outside| {
        shared_file(&home.join(STORE).join("blob"));
        std::fs::hard_link(home.join(STORE).join("blob"), outside.join("kept")).unwrap();
    });
    // The scan saw one name; the file system says there are two.
    let links: Vec<_> = tree.hard_links.iter().collect();
    assert_eq!(links.len(), 1);
    assert_eq!((links[0].link_count, links[0].names.len()), (2, 1));
    let blob = allocated(&tree, &format!("{STORE}/blob"));
    assert!(blob >= 50_000);
    assert_eq!(
        store.estimated_reclaimable_bytes,
        Some(allocated(&tree, STORE) - blob)
    );
}

#[test]
fn detector_estimate_judges_each_candidate_on_its_own() {
    // Two candidates hold one name each of the same file: neither frees it alone.
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path().canonicalize().unwrap();
    for cache in ["a", "b"] {
        std::fs::create_dir_all(home.join("Library/Caches").join(cache)).unwrap();
        std::fs::write(
            home.join("Library/Caches").join(cache).join("own"),
            vec![3u8; 5000],
        )
        .unwrap();
    }
    shared_file(&home.join("Library/Caches/a/shared"));
    std::fs::hard_link(
        home.join("Library/Caches/a/shared"),
        home.join("Library/Caches/b/shared"),
    )
    .unwrap();
    let cancel = std::sync::atomic::AtomicBool::new(false);
    let tree = crate::scanner::scan(&home, &Default::default(), &cancel, &mut |_| {}).tree;
    let rules = parse(&rule(
        "caches",
        r#"children_of = "~/Library/Caches""#,
        "low",
        "remove",
    ))
    .unwrap();
    let found = detect(&tree, &rules, &home);
    assert_eq!(found.len(), 2);
    for candidate in &found {
        let rel = candidate.path.strip_prefix(&home).unwrap();
        let own = allocated(&tree, rel.join("own").to_str().unwrap());
        assert_eq!(
            candidate.estimated_reclaimable_bytes,
            Some(own + own_blocks(&tree, rel.to_str().unwrap())),
            "{rel:?}"
        );
    }
    // The helper answers for any set of nodes, and for none.
    let caches = tree.find(&home.join("Library/Caches")).unwrap();
    assert_eq!(
        reclaimable_estimates(&tree, &[caches]),
        [tree.node(caches).allocated_size()],
        "both names are inside `Caches`"
    );
    assert!(reclaimable_estimates(&tree, &[]).is_empty());
}

/// The blocks of the directories at and below `rel` themselves.
fn own_blocks(tree: &FileTree, rel: &str) -> u64 {
    fn walk(tree: &FileTree, id: NodeId) -> u64 {
        let node = tree.node(id);
        if node.kind() != FileKind::Directory {
            return 0;
        }
        let children = tree.children(id);
        let below: u64 = children
            .clone()
            .map(|child| tree.node(child).allocated_size())
            .sum();
        node.allocated_size() - below + children.map(|c| walk(tree, c)).sum::<u64>()
    }
    walk(tree, tree.find(&tree.root_path.join(rel)).unwrap())
}
