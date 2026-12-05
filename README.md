<p align="center">
  <img src="assets/Shift.iconset/icon_128x128@2x.png" width="128" height="128" alt="shift-out icon">
</p>

<h1 align="center">shift-out</h1>

<p align="center"><a href="README.md">English</a> | <a href="README.zh-TW.md">繁體中文</a></p>

Find and clear what fills macOS System Data. shift-out scans your home folder, lists caches, logs and developer tool data that can be recreated, and shows the reason, risk and side effect of each item before anything is removed. It comes as a CLI (`shift-out`) and a desktop app (`Shift Out.app`) that share one engine.

## Highlights

- Dry run by default. Nothing changes until you confirm.
- Cleaning deletes the items permanently, in the CLI and in the desktop app, so the space is freed at once. `clean --trash`, or Move to Trash instead in the desktop app's confirm dialog, moves them to the Trash, which frees the space when you empty the Trash.
- Never touches project folders (`node_modules`, `target`, build output) or `~/Documents`, `~/Desktop`, `~/Downloads`, `~/Pictures`, `~/Movies`, `~/Music`.
- Items that need a tool's own cleanup (Docker, the pnpm store, simulators) are listed with the command to run, but not cleaned.
- Runs locally. No paths or scan results leave your Mac.

## Install

Requires a Mac with Apple Silicon.

```sh
brew install oaoxd0314/tap/shift-out          # CLI
brew install --cask oaoxd0314/tap/shift-out   # desktop app
```

Or download the dmg: [direct link](https://github.com/oaoxd0314/shift-out/releases/latest/download/shift-out-aarch64-apple-darwin.dmg), or pick it from the [latest release](https://github.com/oaoxd0314/shift-out/releases/latest). The app in the dmg also contains the CLI at `Shift Out.app/Contents/MacOS/shift-out`.

The app is ad-hoc signed and not notarized, so macOS blocks its first launch. Open it once, then go to System Settings > Privacy & Security and click Open Anyway. The CLI installed with Homebrew runs without this step.

## CLI

```sh
shift-out scan ~/Library --top 10                                      # where the space goes
shift-out scan --exclude-category documents --top 5                    # the home folder, not counting Documents
shift-out junk ~/Library --risk low,medium --min-size 500MB            # list candidates
shift-out clean ~/Library --risk low,medium --min-size 1GB             # dry run
shift-out clean ~/Library --risk low,medium --min-size 1GB --execute   # scan and delete for good, asks for `yes`
shift-out clean ~/Library --execute --trash                            # move to the Trash instead of deleting
shift-out history                                                      # past cleanup runs
```

`scan` and `junk` are read-only, and `clean` is a dry run unless `--execute` is given. `clean --execute` deletes permanently: the items do not go to the Trash and cannot be restored, and the prompt says so before you type `yes`. With `--trash` the items are moved to the Trash instead, and no space is freed until you empty it. `history` shows which of the two each run used. The path defaults to your home folder, and `clean` never touches anything outside it. `shift-out --help` and `shift-out <COMMAND> --help` list everything, including the global flags `--home`, `--db` and `--rules`.

Full command reference: [docs/cli.md](docs/cli.md).

| Flag | Applies to | Meaning | Default |
|---|---|---|---|
| `--top <N>` | `scan` | How many of the largest items to list | 20 |
| `--category <NAMES>` | `scan` | Count only these storage categories, comma-separated or repeated: `applications`, `documents`, `developer`, `system-data`, `trash`, `other`. Items are listed with the size of what they hold in those categories | every category |
| `--exclude-category <NAMES>` | `scan` | Count every storage category except these; same names, not together with `--category` | none excluded |
| `--json` | `junk` | Print JSON instead of a table | off |
| `--risk <LEVELS>` | `junk`, `clean` | Comma-separated: `low`, `medium`, `high` | `junk`: every level; `clean`: `low` |
| `--min-size <SIZE>` | `junk`, `clean` | Bytes, or a number with `KB`, `MB`, `GB`, `TB` (decimal, e.g. `1.5GB`) | no minimum |
| `--rule <ID>` | `junk`, `clean` | Only this rule id; repeat for several | every rule |
| `--execute` | `clean` | Delete the items permanently after you type `yes` | dry run |
| `--trash` | `clean` | Move the items to the Trash instead of deleting them; no space is freed until you empty the Trash | delete permanently |
| `--yes` | `clean` | With `--execute`: skip the prompt, for scripts | off |

## Rules file

`~/Library/Application Support/shift-out/rules.local.toml` is applied on top of the built-in rules. It can change the risk of a built-in rule, keep a path out of the candidates, and add your own rules.

```toml
# Change the risk of a built-in rule: low | medium | high | protected
[[override]]
rule = "pnpm-cache"
risk = "high"

# Never list this path, or anything under it
[[ignore]]
path = "~/Library/Caches/JetBrains"

# Your own rule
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
strategy = "remove"
requires_confirmation = true
```

```sh
shift-out rules                                       # every rule with its default and effective risk, then the ignored paths
shift-out rules set-risk pnpm-cache high              # override the risk of one rule
shift-out rules reset pnpm-cache                      # back to the default risk
shift-out rules ignore ~/Library/Caches/JetBrains     # never list this path
shift-out rules unignore ~/Library/Caches/JetBrains
shift-out rules path                                  # print the location of the file
```

- Custom rules (`[[rule]]`) are added by editing the file. The `rules` commands rewrite the file, so comments in it may be lost.
- A built-in rule whose default risk is `protected` cannot be overridden. A custom rule cannot target `/`, your home folder, or the six user folders listed under Highlights.
- If the file is invalid, `junk` and `clean` stop with an error, and the app disables candidates and cleaning until the file is fixed.

## Desktop app

The sidebar has four views: Disk Analyzer, Junk Inspector, History and Settings.

1. Click Scan Home, or Choose Folder… for another folder. Scanning is read-only. The result is saved, so the next launch opens it directly; click Rescan to refresh.
2. Disk Analyzer shows usage by category, a sunburst chart and the contents of the current folder. Click a segment or a folder to go deeper. This view cannot delete anything.
3. Junk Inspector lists candidates by RECLAIMABLE, RISK, RULE and PATH. RECLAIMABLE is the estimate of what removing the item frees; it is smaller than the folder's size on disk when files in it are hard-linked from elsewhere. Click a row and the panel on the right shows everything about it: the rule, the full path, both sizes, Why, Side effect, whether it can be regenerated and how it is cleaned. Reveal in Finder in that panel shows the item in Finder, and Never clean this adds the path to the ignore list. Check the items you want, or click a risk chip above the list, for example `Low 2 · 136.5 MB`: the level, how many items it covers and what they free. The box on the chip is empty when none of them are checked, holds a bar when some are and is filled when all are. Filters opens a dialog with the Reclaimable size steps (All, ≥ 100 MB, ≥ 1 GB), the list of rules and Include items that cannot be regenerated; each change applies at once, and Done, Escape or a click outside closes it. Each filter in use is a tag above the list (`≥ 1 GB ×`); click a tag to remove it, or Reset to remove all.
4. Click Review Cleanup to see a dry run of the checked items, then Remove N items…. A dialog asks once more, "Delete N items permanently?": Delete permanently removes the items for good and frees their space at once, Move to Trash instead keeps them in the Trash until you empty it, and Cancel or Escape goes back to the review. These two buttons are the only ones in the app that remove anything.
5. A loading screen shows the run in three steps, 1 Removing, 2 Updating scan and 3 Finding junk, with one progress bar and the item in hand. A removal cannot be cancelled. The second step takes the removed items out of the scan in memory, so the disk is not scanned again; only when an item failed does it read 2 Rescanning and scan the folder again, and Stop rescan skips that scan. When it is done the candidate list is back, built from the updated scan with your filters kept, and a notice above it says what happened, for example "Deleted 12 items, 3.4 GB freed". If items were skipped or failed, Details lists them.
6. History lists past runs with their disposal (Delete or Trash). Settings edits the rules file: set a rule to Default, Low, Medium, High or Protected, Remove an ignored path, and Reload after editing the file by hand.

## Safety

- Every item is checked again right before it is removed, whether it is deleted or moved to the Trash: it still exists, it is the same file, it is still inside the scanned folder and it is not a symlink. Anything that fails is skipped and reported.
- A fixed denylist cannot be overridden by any rule: `/`, `/Users`, `/System`, `/usr`, `/bin`, `/sbin`, `/Applications`, your home folder itself, `~/Library` itself, and the six user folders listed under Highlights.
- Rules are declarative. A rules file cannot run commands, and shift-out never asks for root.
- `clean` never selects protected items, items that cannot be recreated unless `--include-not-regenerable` is given, or items not cleaned by removing their files (those a tool manages, and those listed for inspection only).
- Deleting never follows a symlink and never leaves the volume the item is on: a link inside a cache folder is removed as a link and what it points to stays. Locked files (the `uchg` or `schg` flag) are left alone and reported.

## Architecture

```mermaid
flowchart TD
    subgraph Presentation
        Desktop["GPUI Desktop"]
        CLI["Rust CLI"]
    end

    App["Application Layer<br/>Session · State · Workflow Orchestration"]

    subgraph Core["Core Engine"]
        Scanner["File System Scanner<br/>Traversal · Metadata · Aggregation"]
        Index["Shared File System Index<br/>Arena-based File Tree"]
        Analyzer["Disk Analyzer<br/>Space Accounting"]
        Detector["Junk Detector<br/>Rule Engine"]
        Cleaner["Cleanup Engine<br/>Plan · Validate · Execute · Verify"]

        Scanner --> Index
        Index --> Analyzer
        Index --> Detector
        Analyzer --> Cleaner
        Detector --> Cleaner
    end

    Platform["Platform Layer<br/>POSIX / macOS FFI"]
    Persistence["Persistence<br/>SQLite / TOML"]
    OS["macOS / APFS<br/>File System · Disk I/O · Permissions"]

    Desktop <--> App
    CLI <--> App
    App <--> Core
    Core <--> Platform
    Core <--> Persistence
    Platform <--> OS
```

The design and decisions are in [`spec/`](spec/README.md), written in Traditional Chinese.

## Roadmap

The rough direction is in [`spec/roadmap.md`](spec/roadmap.md). Implementation work is tracked in [GitHub issues](https://github.com/oaoxd0314/shift-out/issues), which is also the place for bug reports and feature requests.

## Development

```sh
cargo run --release -p shift-out-cli -- --help
cargo run --release -p shift-out-desktop
cargo test -p shift-out-core -- app cleaner storage detector scanner model delete_permanently_   # keep the filter: the `platform` tests move files into the real Trash
cargo test -p shift-out-cli
cargo test -p shift-out-desktop
```

To release, bump `version` in `Cargo.toml`, run `cargo update --workspace`, commit, then run `git tag vX.Y.Z && git push origin vX.Y.Z`. CI publishes the GitHub Release and updates the Homebrew tap.

## License

[MIT](LICENSE). Made by Chris Wang.
