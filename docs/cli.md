# shift-out CLI reference

`shift-out` finds and removes what inflates macOS "System Data": caches, logs and developer tool data under a directory, by default your home directory. Every command except `clean --execute` and the editing subcommands of `rules` (`set-risk`, `reset`, `ignore`, `unignore`) is read-only: it changes nothing in the directory it scans and nothing in your rules file. `clean` is a dry run unless `--execute` is given. Read-only commands still write shift-out's own data: `scan`, `junk` and `clean` save the finished scan in the scan cache, and a `clean` dry run is recorded in the history database (see [Files](#files)).

This page lists every command, argument and option of the binary. A test (`cli_reference_matches_the_command_tree` in `crates/cli/tests/e2e.rs`) fails when the page and the binary disagree.

## Synopsis

```text
shift-out [OPTIONS] <COMMAND>
```

| Command | Purpose |
|---|---|
| [`scan`](#shift-out-scan) | Scan a directory and show where the space goes |
| [`junk`](#shift-out-junk) | List junk candidates with the reason, risk and side effect of each |
| [`clean`](#shift-out-clean) | Delete junk, chosen by risk, size and rule; a dry run unless `--execute` is given |
| [`rules`](#shift-out-rules) | Show the rules in effect and edit your rules file |
| [`history`](#shift-out-history) | Show past cleanup runs |
| [`help`](#shift-out-help) | Print the help of `shift-out` or of one command |

## Global options

These options are accepted by every command and subcommand, before or after the command name.

| Option | Value | Default | Description |
|---|---|---|---|
| `--home <DIR>` | A directory | `$HOME` | The home directory. It expands `~` in the junk rules, it is the default directory to scan, and the default locations of the three files below are under it. |
| `--db <FILE>` | A file path | `<home>/Library/Application Support/shift-out/history.db` | The cleanup history database. |
| `--rules <FILE>` | A file path | `<home>/Library/Application Support/shift-out/rules.local.toml` | Your own rules file: risk overrides, ignored paths and extra rules, applied on top of the built-in rules. |
| `--cache-dir <DIR>` | A directory | `<home>/Library/Application Support/shift-out/scan-cache` | Where finished scans are saved, one per scanned directory. The desktop app uses the same directory. |
| `-h`, `--help` | none | | Print the help of the command it is given to. |
| `-V`, `--version` | none | | Print the version. Accepted only directly after `shift-out`, not after a command. |

Notes:

- `--home` must name an existing directory. Without `--home`, the `HOME` environment variable must be set.
- The home directory and every `PATH` argument of `scan`, `junk` and `clean` are resolved to their real location (symlinks and `..` are followed) before anything else happens. A path that does not exist is an error.

## `shift-out scan`

Scan a directory and show where the space goes. Read-only.

```text
shift-out scan [OPTIONS] [PATH]
```

| Argument or option | Value | Default | Description |
|---|---|---|---|
| `[PATH]` | A directory | The home directory | The directory to scan. |
| `--top <N>` | A whole number, 0 or more | `20` | How many of the largest direct children of `PATH` to list. |
| `--category <NAMES>` | Storage category names, comma-separated; the option can be repeated | Every category | Count only these storage categories. Accepted names, in any letter case: `applications`, `documents`, `developer`, `system-data`, `trash`, `other`. An unknown name is an error. Cannot be combined with `--exclude-category`. |
| `--exclude-category <NAMES>` | Same names and syntax as `--category` | None excluded | Count every storage category except these. Cannot be combined with `--category`. |
| `--json` | none | Text output | Print the result as JSON instead of text. |
| `--saved-scan` | none | Always scan | Use the scan saved for this directory instead of scanning again, when there is one. See [Saved scans](#saved-scans). |

The text output has three blocks:

- **Storage categories**: the size on disk and the share of the scanned total of each category that holds something.
- **Largest items**: the direct children of `PATH`, largest first, at most `--top` of them, with the number of children in total.
- **Volume**: the space used on the volume `PATH` is on, the part this scan covers, and the part it does not cover (other folders, unreadable locations, snapshots).

When part of the directory cannot be read, a warning names up to five of the unreadable locations and the sizes are a lower bound.

`--category` and `--exclude-category` change what is counted, not what is scanned:

- `--category` names the categories to include. `--exclude-category` includes every category except the named ones. The two cannot be given together.
- The categories block marks each category as `included` or `excluded` and adds a line with the included total.
- Each listed item shows the size of what it holds in the included categories and its share of the included total. Items that hold nothing in the included categories are left out.

With `--json`, the output is one object with these keys:

| Key | Content |
|---|---|
| `root` | The scanned directory |
| `from_saved_scan` | `true` when a saved scan was used |
| `scanned_at` | When the directory was scanned, in UTC |
| `complete` | `false` when something under the directory could not be read |
| `entries` | The number of files and directories scanned |
| `bytes` | The size on disk of the scanned directory |
| `categories` | One object per storage category: `category`, `bytes`, `share_percent`, `folders` |
| `included_categories`, `included_bytes` | Only with `--category` or `--exclude-category`: the included category names and their total |
| `largest` | The largest items: `name` and `bytes`, plus `share_percent` with `--category` or `--exclude-category` |
| `volume` | `used_bytes` and `not_covered_bytes` |

With `--json`, the saved-scan notice and the unreadable-locations warning are written to standard error, so standard output holds only the JSON.

Examples:

```sh
shift-out scan ~/Library --top 10
shift-out scan --exclude-category documents --top 5
shift-out scan ~/Library --category system-data,developer --json
```

## `shift-out junk`

List junk candidates with the reason, risk and side effect of each. Read-only.

```text
shift-out junk [OPTIONS] [PATH]
```

| Argument or option | Value | Default | Description |
|---|---|---|---|
| `[PATH]` | A directory | The home directory | The directory to scan. |
| `--json` | none | A table | Print the candidates as JSON instead of a table. |
| `--risk <LEVELS>` | `low`, `medium`, `high`, comma-separated (for example `low,medium`) | Every level, protected included | List only candidates of these risk levels. |
| `--min-size <SIZE>` | A size, see [Size syntax](#size-syntax) | No minimum | List only candidates whose estimated reclaimable size is at least this. |
| `--rule <ID>` | A rule id; repeat the option for several rules | Every rule | List only candidates of this rule. An unknown id is an error. |
| `--include-not-regenerable` | none | Not counted | Count items that cannot be recreated (for example logs) in the closing line about what `shift-out clean` would delete. The list itself always shows them. |
| `--saved-scan` | none | Always scan | Use the scan saved for this directory instead of scanning again, when there is one. See [Saved scans](#saved-scans). |

A candidate has two sizes:

- Its **estimated reclaimable size** is what removing it frees: the allocated size of everything in it, without the files that have a hard link outside it, because removing the candidate does not free those. This is the number in the `RECLAIM` column, and the one `--min-size`, the sort order and every total use.
- Its **size on disk** is the allocated size of everything in it, the size `scan` shows for the same folder.

Each candidate is shown with its estimated reclaimable size (the `RECLAIM` column), risk, rule name and path, followed by:

- `on disk`: present only when the size on disk is larger than the estimate, in the form `on disk: <size> (<shared> shared through hard links, stays on disk)`. `<shared>` is the difference between the two sizes.
- `why`: the reason it is listed.
- `effect`: what removing it costs you.
- `cleanup`: how it is cleaned. `remove its files` is the only kind `clean` handles.
- `not selectable`: present when `clean` does not select the item, with the reason.

After the list, `Estimated reclaimable by risk:` gives the total of the estimates for each risk level. When none of `--risk`, `--min-size` and `--rule` is given, a closing line says how many items `shift-out clean` would delete with its defaults and how much that is estimated to free.

For example, a cache folder that holds a 300 KB file which a project folder also links to:

```text
   RECLAIM  RISK       RULE                        PATH
   20.5 KB  low        App Caches                  ~/Library/Caches/com.example.shared
            on disk: 323.6 KB (303.1 KB shared through hard links, stays on disk)
            why:     Per-app cache folder in ~/Library/Caches
            effect:  Quit the app first; it rebuilds its cache on next launch, which may be slower
            cleanup: remove its files
```

Notes:

- `--risk`, `--min-size` and `--rule` combine with AND. Several `--rule` options select candidates of any of the named rules.
- `--risk` accepts `low`, `medium` and `high`. `protected` is not accepted as a value; protected candidates are listed only when `--risk` is not given.
- `--risk` can be given once; list several levels with commas.
- Rule ids are the `ID` column of `shift-out rules` and the `rule_id` field of `junk --json`.
- With `--include-not-regenerable`, items that cannot be recreated lose their `not selectable` line, because `clean` with the same option selects them.
- When a filter is given, a `Filters:` line above the list repeats it.

With `--json`, the output is an array with one object per candidate. Each object has the keys `path`, `rule_id`, `rule_name`, `category`, `risk`, `reasons`, `side_effect`, `regenerability`, `estimated_reclaimable_bytes` (a number, or `null` when unknown), `size_on_disk_bytes` (a number), `shared_bytes` (a number: `size_on_disk_bytes` minus `estimated_reclaimable_bytes`, or 0 when the estimate is unknown) and `cleanup_strategy`. The saved-scan notice and the unreadable-locations warning are written to standard error.

Examples:

```sh
shift-out junk ~/Library --risk low,medium --min-size 500MB
shift-out junk --rule xcode-derived-data --json
shift-out junk --saved-scan
```

## `shift-out clean`

Delete junk, chosen by risk, size and rule. A dry run unless `--execute` is given.

```text
shift-out clean [OPTIONS] [PATH]
```

| Argument or option | Value | Default | Description |
|---|---|---|---|
| `[PATH]` | A directory | The home directory | The directory to scan. Nothing outside it is touched. |
| `--risk <LEVELS>` | `low`, `medium`, `high`, comma-separated (for example `low,medium`) | `low` | The risk levels to select. |
| `--min-size <SIZE>` | A size, see [Size syntax](#size-syntax) | No minimum | Select only items whose estimated reclaimable size is at least this. |
| `--rule <ID>` | A rule id; repeat the option for several rules | Every rule | Select only candidates of this rule. An unknown id is an error. |
| `--include-not-regenerable` | none | Such items are never selected | Also select items that cannot be recreated once they are removed (for example logs), when they match the other filters. The output warns about them and lists each one. |
| `--include-medium` | none | Off | Shorthand for `--risk low,medium`. Cannot be combined with `--risk`. |
| `--saved-scan` | none | Always scan | Use the scan saved for this directory instead of scanning again, when there is one. See [Saved scans](#saved-scans). |
| `--execute` | none | Dry run, nothing is changed | Delete the selected items permanently, after you type `yes`. They do not go to the Trash and cannot be restored. With `--trash` they are moved to the Trash instead. |
| `--trash` | none | Delete permanently | Move the selected items to the Trash instead of deleting them permanently. No space is freed until you empty the Trash. |
| `--yes` | none | Ask before removing | Skip the confirmation prompt, for scripts. Requires `--execute`. |

What is selected:

- An item is selected when it matches the risk levels, the minimum size and the rules, all three (AND). Several `--rule` options select candidates of any of the named rules.
- Without `--risk` and `--include-medium`, only `low` risk items are selected. `--rule` does not widen the risk: `clean --rule xcode-derived-data` selects nothing when that rule's candidates are `medium`, and the output then suggests the `--risk` value to add.
- `--risk` accepts `low`, `medium` and `high`, and can be given once.
- An item whose size is unknown counts as 0 bytes for `--min-size`.
- `--rule` ids are checked before the scan starts. An unknown id stops the command with exit code 2.

What is never selected, whatever the options:

- Protected items.
- Items that are not cleaned by removing their files: those managed by another tool (for example a package manager's cache command) and those listed for inspection only.

Items that cannot be recreated (for example logs) are selected only with `--include-not-regenerable`, and only when they also match the other filters. The output then warns about them and lists each one. When matching items are left out for one of these reasons, the output says how many and why; `shift-out junk` shows the reason for each item.

Dry run (without `--execute`):

- Lists each selected item as `would delete` (with `--trash`: `would trash`), with its estimated reclaimable size, its reason and side effect. An item whose size on disk is larger than the estimate has the same `on disk:` line as in `shift-out junk`. Nothing in the scanned directory is changed.
- The closing line gives the total as an estimate: `N of M item(s) would be deleted permanently, estimated to free <size>.` With `--trash`: `N of M item(s) would be moved to the Trash, estimated to free <size> once the Trash is emptied.`
- The run is recorded in the history database with the mode `dry-run`.

Real run (with `--execute`):

- Prints the plan, then a warning, then asks you to type `yes`. Any other answer aborts and changes nothing. `--yes` skips the prompt.
- The plan lists each item with its estimated reclaimable size, and the `on disk:` line where the size on disk is larger. Its last line is the total of the estimates: `<size>  estimated to free, N item(s)` (with `--trash`: `estimated to free once the Trash is emptied`).
- Without `--trash`, the items are deleted permanently: they do not go to the Trash, they cannot be restored, and their space is freed at once.
- With `--trash`, the items are moved to the Trash. No space is freed until you empty the Trash. `--trash` also applies to a dry run, which then reports what would be moved.
- Each item is checked again right before it is removed. An item that is gone, that was replaced since the scan, or that resolves to a location outside `PATH` is skipped, and the result says why.
- The output ends with the outcome of each item and a summary: selected, removed, skipped, failed, not executed, then the space freed (with `--trash`, a reminder that no space is freed yet) and the observed change in available space.
- The run is recorded in the history database. The saved scan of `PATH` is replaced by one without the removed items; when an item failed, it is removed instead.

Before the scan, `clean` prints the filters in effect, a line about your rules file when it holds anything, and a warning when `high` is among the risk levels.

Examples:

```sh
shift-out clean ~/Library --risk low,medium --min-size 1GB
shift-out clean ~/Library --risk low,medium --include-not-regenerable
shift-out clean ~/Library --risk low,medium --min-size 1GB --execute
shift-out clean --rule app-caches --rule homebrew-cache --execute --yes
shift-out clean ~/Library --execute --trash
```

The first two are dry runs. The third deletes permanently after you type `yes`. The fourth deletes what two rules find without a prompt. The fifth moves the items to the Trash after you type `yes`.

## `shift-out rules`

Show the rules in effect and edit your rules file (risk overrides, ignored paths).

```text
shift-out rules [OPTIONS] [COMMAND]
```

| Argument or option | Value | Default | Description |
|---|---|---|---|
| `[COMMAND]` | `list`, `set-risk`, `reset`, `ignore`, `unignore`, `path`, `help` | `list` | The subcommand. Without one, `rules` lists the rules, like `rules list`. |
| `--json` | none | A table | Print the list as JSON instead of a table. Has an effect only when the rules are listed. |

Notes:

- The rules in effect are the built-in rules with your rules file applied on top. A rules file that does not exist is the same as an empty one.
- `set-risk`, `reset`, `ignore` and `unignore` rewrite the rules file on every change. Comments and layout of a hand-edited file may be lost.
- Custom rules (`[[rule]]` entries) are added by editing the file yourself; `shift-out rules path` prints its location.
- A rules file that cannot be read or applied is an error for `junk`, `clean` and every `rules` subcommand except `path` and `help`: the command stops with exit code 2 and the file is not rewritten. `scan` and `history` do not read the rules file.

### `shift-out rules list`

List every rule with its default and effective risk, then the ignored paths. Read-only.

```text
shift-out rules list [OPTIONS]
```

| Argument or option | Value | Default | Description |
|---|---|---|---|
| `--json` | none | A table | Print the list as JSON instead of a table. |

The table has the columns `ID`, `CATEGORY`, `DEFAULT` (the default risk), `RISK` (the risk in effect) and `NOTE` (`overridden`, `user-defined`). The ignored paths and the location of the rules file follow.

With `--json`, the output is one object with the keys `file` (the rules file), `rules` (one object per rule: `id`, `name`, `category`, `default_risk`, `risk`, `cleanup_strategy`, `overridden`, `user_defined`) and `ignores` (the ignored paths).

```sh
shift-out rules
shift-out rules list --json
```

### `shift-out rules set-risk`

Override the risk of one rule in your rules file.

```text
shift-out rules set-risk [OPTIONS] <ID> <RISK>
```

| Argument or option | Value | Default | Description |
|---|---|---|---|
| `<ID>` | A rule id, as listed by `shift-out rules` | Required | The rule to change. |
| `<RISK>` | `low`, `medium`, `high` or `protected` | Required | The new risk. |

An unknown rule id is an error and changes nothing. The risk of a rule whose default risk is `protected` cannot be changed.

```sh
shift-out rules set-risk pnpm-cache high
```

### `shift-out rules reset`

Remove the risk override of one rule, back to its default risk.

```text
shift-out rules reset [OPTIONS] <ID>
```

| Argument or option | Value | Default | Description |
|---|---|---|---|
| `<ID>` | A rule id | Required | The rule whose override is removed. |

When the rules file has no override for the id, the command says so, changes nothing and exits with 0. This includes an id that no rule has.

```sh
shift-out rules reset pnpm-cache
```

### `shift-out rules ignore`

Never list this path, or anything under it, as junk.

```text
shift-out rules ignore [OPTIONS] <PATH>
```

| Argument or option | Value | Default | Description |
|---|---|---|---|
| `<PATH>` | A path: absolute, `~/...`, or relative to the current directory | Required | The path to ignore. `..` is not accepted. A path under the home directory is stored as `~/...`. |

The path does not have to exist. A path that is already ignored changes nothing.

```sh
shift-out rules ignore ~/Library/Caches/JetBrains
```

### `shift-out rules unignore`

Remove a path from the ignore list.

```text
shift-out rules unignore [OPTIONS] <PATH>
```

| Argument or option | Value | Default | Description |
|---|---|---|---|
| `<PATH>` | A path | Required | The path as given to `rules ignore` or as listed by `shift-out rules`. |

A path that is not in the ignore list changes nothing, and the command exits with 0.

```sh
shift-out rules unignore ~/Library/Caches/JetBrains
```

### `shift-out rules path`

Print the location of your rules file.

```text
shift-out rules path [OPTIONS]
```

This subcommand has no arguments and no options of its own. It prints the path given with `--rules`, or the default location, whether or not the file exists.

```sh
shift-out rules path
```

### `shift-out rules help`

Print the help of `rules` or of one of its subcommands.

```text
shift-out rules help [COMMAND]...
```

| Argument or option | Value | Default | Description |
|---|---|---|---|
| `[COMMAND]...` | A `rules` subcommand name | None | The subcommand to describe. Without one, prints the help of `rules`. |

```sh
shift-out rules help set-risk
```

## `shift-out history`

Show past cleanup runs, newest first. Read-only.

```text
shift-out history [OPTIONS]
```

This command has no arguments and no options of its own.

Each line is one item of one run: the time in UTC, the mode (`dry-run` or `execute`), the disposal (`delete` or `trash`), the outcome (`deleted`, `trashed`, `would delete`, `would trash`, `skipped`, `FAILED`, `not executed`), the size and the path. Dry runs of `clean` are listed too. When the history database does not exist yet, `history` creates an empty one.

```sh
shift-out history
```

## `shift-out help`

Print the help of `shift-out` or of one command.

```text
shift-out help [COMMAND]...
```

| Argument or option | Value | Default | Description |
|---|---|---|---|
| `[COMMAND]...` | A command name, optionally followed by a subcommand name | None | The command to describe. Without one, prints the same text as `shift-out --help`. |

```sh
shift-out help clean
shift-out help rules set-risk
```

## Size syntax

`--min-size` takes plain bytes (`500000`), or a number with a unit: `KB`, `MB`, `GB` or `TB`, in any letter case. Units are decimal: `1GB` is 1,000,000,000 bytes. A number with a unit can have a fraction (`1.5GB`). The minimum is inclusive.

## Saved scans

Every scan that `scan`, `junk` and `clean` finish is saved in the scan cache directory, one file per scanned directory. A later scan of the same directory replaces it.

`--saved-scan` uses the scan saved for exactly the directory being scanned, instead of reading the disk again. The output then starts with a line that says when that scan was taken. When there is no usable saved scan for the directory, the directory is scanned as usual. A saved scan has no age limit: it describes the disk as it was when the scan was taken, so run without `--saved-scan` to see the current state.

A real cleanup (`clean --execute`) replaces the saved scan of the directory it cleaned with one that leaves out the removed items, without reading the disk again. When an item failed, the saved scan is removed, so the next command scans again. With `--saved-scan --execute`, each item is still checked against the disk right before it is removed.

When `scan`, `junk` or `clean` starts, saved scans whose directory is gone are deleted from the scan cache directory.

## Files

| File | Default location | Override | Used for |
|---|---|---|---|
| History database | `<home>/Library/Application Support/shift-out/history.db` | `--db <FILE>` | Every `clean` run, dry runs included. Read by `history`, which creates it when it does not exist. |
| Rules file | `<home>/Library/Application Support/shift-out/rules.local.toml` | `--rules <FILE>` | Your risk overrides, ignored paths and custom rules. Written by the editing subcommands of `rules`. |
| Scan cache directory | `<home>/Library/Application Support/shift-out/scan-cache` | `--cache-dir <DIR>` | Saved scans, one per scanned directory. |

`<home>` is the home directory: `$HOME`, or the value of `--home`. The desktop app uses the same three locations.

## Exit codes

| Code | Meaning |
|---|---|
| `0` | The command succeeded. This includes `--help`, `--version`, a dry run, a run with nothing to clean, and a prompt answered with anything other than `yes`. |
| `1` | `clean --execute` ran and at least one item failed to be removed. |
| `2` | The command did not run or stopped with an error: an unknown command or option, a value that is not accepted (for example `--risk` or `--min-size`), options that cannot be combined, an unknown rule id, a path that does not exist, a rules file that cannot be read, or a history database that cannot be written. The message is on standard error. |
