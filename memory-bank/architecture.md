# Coding Agent Deployer — Architecture
Target: machine consumption (AI agents), not human readers
Purpose: map of the `cadep` code: modules, dependencies, data flow, invariants, where each spec rule lives
Inputs: `.agent-files/bootstrap/spec.md` (behavior; source of truth), `.agent-files/bootstrap/intent.md` (why); this doc does not repeat their rules, it says where the code implements them
Not in this doc: CLI output formats, message texts, step order (see `spec.md`, `plan.md`)

## System Shape
- One binary `cadep`; Rust 2024; synchronous; no async runtime, no threads
- `git` CLI child process does all source access, network, and authentication; no HTTP, TLS, archive, or YAML crate
- Source kinds: git source (any URL) and folder source (stored `url` is an absolute path, `git::is_dir_source`); a folder source is read as a working tree, never as history, and is snapshotted into the same bare cache as a commit
- State is central at user level: config `cadep.json` and a disposable cache; nothing is written into a target except asset files
- Concurrent runs are serialized by one exclusive file lock: `main::run` takes `state::lock` before every command and holds it until the command returns
- Platforms: Windows, Linux; platform code: `cfg!(windows)` key and path compare (`TargetDir::position_in`, `git::is_inside`, `git::same_url`), `#[cfg(unix)]` file modes (asset write, snapshot, config)

## Module Map
| File | Layer | Owns |
|---|---|---|
| `src/main.rs` | CLI | `clap` derive types `Cli`, `Command`, `RepoCommand`, `Switch`; state lock and dispatch (`run`); `parse_pattern` (kind prefix check of `deploy` patterns); `parse_ref` (`repo set-ref` ref not empty, no leading `-`); `agent_id_parser` (`--agent` ids from `PROFILES`, shared by `deploy` and `set-asset`); `--version`/`-V` handled before `clap` (prints `v<version>`); top-level `error: …` print |
| `src/state.rs` | Config | serde types `Config`, `RepoEntry`, `Target` (with `picks`), `Record`, `Scan`, `Asset` (`deployable_to`, `mismatches`), `Kind`; env overrides and paths; `cache_key`, `redact`, `printable`, `target_key`; `write_json` (temp + rename); `lock`; `short`; `sample` (colored command text in messages); `quote` (one shell argument in a printed command) |
| `src/git.rs` | Source access | `expand_shorthand` (existing local dir → canonical path), `same_url`, `is_dir_source`, `is_inside`, `ensure_cache`, `fetch`, `ensure_commit`, `snapshot` (folder → commit; `IGNORED_DIRS`, `add_files`, `hash_file`, `commit_index_info`, `SNAPSHOT_IDENTITY`), `list_tree` (`Tree`), `read_blob`; `no_ref_error`; git-missing error |
| `src/agents.rs` | Coding agent profiles | `Profile` (`accepts_skill`, `accepts_skill_field`), static `PROFILES`; `SKILL_SPEC_FIELDS`; `describe_fields` (text of the fields that not all coding agents accept); name pattern and `check_name`; `is_windows_reserved`; `Frontmatter` key scanner; `check_markdown_agent`, shared by `claude-code` and `grok-build` |
| `src/scan.rs` | Discovery | `scan(tree, read)`: skill roots, agent candidates (both ignored below a directory whose name starts with `.`; skill contents are not filtered), validation, tags, skill fields, non-UTF-8 paths, duplicates, skill file path safety; `skill_class(&Asset)` (valid skills only) |
| `src/repo.rs` | Commands | `repo add/list/show/set-ref/rename/remove` (private `check_new_alias`: name pattern and duplicate alias, used by `add` and `rename`; `repo list` ref column `-` for a folder source; `repo show` third column = `scan::skill_class` of a skill, tags of an agent, or `invalid`); `scan_for(url, commit)`: scan cache hit or rescan; pub `fetch_scan`: fetch and scan, also used by `deploy` and `update`; pub `print_row` and `print_change` (record change row, used by `deploy` and `update`); `added_message` (summary of `repo add` and `deploy`); private `cache_in_use` and `remove_cache` (used by `remove`; a cache that a registered source shares is never removed); pub `alias_index` and `deployed_in` (also used by `deploy::remove_source`); terminal layout of rows (`Layout`, `change_layout`, `print_asset_row`, `widest`, `KIND_WIDTH`, `aligned`; also used by `deploy`, `update`, `list`): aligned and colored on a terminal, else tab-separated |
| `src/target.rs` | Target core | `TargetDir`: target resolution, home refusal, header, `run`; record location (`resolved_location`: links resolved), file check (`inspect`, `compare_files`), conflicts (pub changed-file conflict message function), `check_off`, `materialize`, `dematerialize`; `source`, `subject`; private `profile`, `escaped` |
| `src/pattern.rs` | Target core | `matches_pattern`, `matches_asset(pattern, asset: &Asset)` (`[<kind>:][<folder>/...]<name>`; unknown kind matches nothing; name lowercased inside; folder part matches the end of the parent path of `asset.path`, full folder names; `**` = zero or more folders, trailing `**` = any depth; empty segment matches nothing); private `matches_segments`, `glob` |
| `src/report.rs` | Target core | `Report`: counters, row errors and warnings, `stopped`, `finish` (reload hints, summary, exit code); `error_line`; private `warning_line`, `count`, `paint`, colors |
| `src/asset_files.rs` | Target core | `Blob`, `AssetFiles`, `FileState`, `read_asset`, change detection (`detect`), guarded write and delete (`write_asset`, `remove_path`; `check_removal` = its checks without the delete); private path guards, `set_executable` |
| `src/deploy.rs` | Commands | `deploy` (`Options`: `agents`, `force`, `replace`; `--agent` check `chosen_agents`; `--replace` takeover in `check_deploy`, source resolution, folder source refusals `check_folder_source` and `agent_folder_holding`, fetch of the source, implicit registration, pattern plan, `picks` upkeep, row per written record), `undeploy`, `remove_source` (`repo remove --undeploy`), `show` (rows sorted by coding agent, kind, name; terminal: coding agent as heading per group, piped: first column); pure `classify` (pattern → `PatternMatch`) and `route` (asset → `Route`) |
| `src/set_asset.rs` | Commands | `set-asset`: `Selection` (kind, `--agent` ids; one record filter for both modes), `script_plan`, interactive `dialoguer::MultiSelect` list of one coding agent (`pick`), pure `single_agent`, `rows`, `interactive_plan` |
| `src/update.rs` | Commands | `update`: `fetch_sources` (one `repo::fetch_scan` per alias with records in the target, alias rows, `repos[].commit`), per-record `plan` → `Step` (includes the file check at an unmoved commit and the block of a new mismatch, `--allow-mismatch`), `apply` → `Applied`, new-asset hint (filtered by `picks`) |
| `tests/common/mod.rs` | Test fixture | local git repo with given files; `Source::named` sets the repo dir name (derived alias); `Source::url()` = `file://` URL (git source), `Source::path()` = plain folder path (folder source); also mounted as `git::fixture` for unit tests |
| `tests/cli.rs` | Integration tests | run the built binary against local git repos (`file://`) and plain folders (`plain_folder`, `folder_source`) |
| `tests/smoke/mod.rs` | Smoke tests | child module of `tests/cli.rs` (`mod smoke;`, reuses its helpers); 11 `#[ignore]` tests: 3 need network (public repo `gsscoder/claude-coding-agents` at tags `v1.4.0`, `v1.5.8`; a missing repo), 8 need a pseudo-terminal (`portable-pty` dev dependency; 1 of them Linux only: write count of a list redraw from `/proc/<pid>/io`); helpers `blob`, `Terminal`, `start_in_terminal`, `run_in_terminal`, `write_calls_when_idle` |
## Dependencies
Direction is one-way, top to bottom; no cycles:
```
main
 ├─ repo ─┬─ scan ─┬─ agents
 │        │        ├─ git (Tree)
 │        │        └─ state
 │        ├─ git
 │        └─ state
 ├─ deploy, update, set_asset
 │        ├─ target ─┬─ asset_files ─┬─ git
 │        │          │               └─ state
 │        │          ├─ report ─── agents
 │        │          ├─ agents
 │        │          └─ state
 │        ├─ report
 │        ├─ pattern ─── state
 │        ├─ repo (`deploy`, `update` only)
 │        └─ deploy (`update` only: `needs_agent`, `present_agents`)
 └─ state (Kind), set_asset uses main::Switch
```
- `deploy` and `update` get scans only through `repo::fetch_scan`; `repo::scan_for` has callers only in `repo`
- `remove_source` is in `deploy`, not `repo`: `deploy` depends on `repo`, so the reverse edge would be a cycle; it uses `repo::{alias_index, deployed_in, remove}`
- `deploy` also calls `git::expand_shorthand`, `git::same_url`, `git::is_dir_source`, `git::is_inside` for source resolution and refusals (edge not drawn)
- Edges not drawn: `main` → `agents::PROFILES`, `report::error_line`; `repo` → `agents`, `report::error_line`; `deploy` → `agents::{PROFILES, describe_fields, matches_name_pattern}`, `scan::skill_class`; `update` → `agents::describe_fields`
- `asset_files` is the only module that writes or deletes files in a target
- `git` uses `state::{short, target_key, redact, sample}` (edge not drawn); `git` and `state` know no command; `scan` is pure over `Tree` and a blob-read closure, so unit tests run it without git
- `agents` holds all coding agent specifics; a new coding agent = a new `PROFILES` row (with its `skill_fields`) and its agent check; the core does not change

## Persistent State
- Paths (`state.rs`): `home_dir` (`CADEP_HOME_DIR` | `dirs::home_dir`), `config_path` (`CADEP_CONFIG_DIR` | `<home>/.config/.cadep`), `source_cache_path` and `scan_cache_path` (`CADEP_CACHE_DIR` | `<cache_dir>/cadep`, then `repos/<key>.git`, `repos/<key>.scan.json`)
- `state::lock`: std `File::lock` on `cadep.lock` next to `cadep.json`; creates the dir and the file; waits without a message; released when the returned file drops
- `Config::load`: missing file = `Config::default()`; `version` checked on raw JSON before the schema, so an unknown version fails with a version error
- `Config::save`: drops `picks` entries whose alias has no record in their target, drops targets with no records, then `write_json`
- `write_json`: pretty JSON to `<path>.tmp`, `sync_all`, then rename; creates the parent dir; temp file mode `0600` on Unix (config can hold a URL with credentials)
- `load_scan`: missing or unparsable file = `None` (stale); `scan_for` rescans when `commit` or `cadep_version` (`CARGO_PKG_VERSION`) differs; `Asset.fields` has no serde default, so a scan cache without it is stale
- `target_key`: stored target path; strips `\\?\` and `\\?\UNC\`; `TargetDir::position_in` compares keys case-insensitively on Windows
- `cache_key`: URL without credentials (`redact`), unsafe characters replaced, then `-<FNV-1a 64 of the redacted URL>`
- Record location is never stored; `TargetDir::location` derives it from profile, kind, name
- Folder source: `repos[].url` = canonical absolute path from `expand_shorthand`, `ref` absent; `cache_key` of the path names the cache and scan cache files like for a URL
- Snapshot scratch files `cadep-snapshot.index`, `cadep-snapshot.index-info` live in the bare cache dir; removed after each snapshot (best effort), a stale index is removed before the next; the fixed names are safe only under `state::lock`

## Data Flow
### Register and fetch (`repo.rs`)
`expand_shorthand` → `fetch_scan`: `ensure_cache` (`init --bare`, `gc.auto 0`) → `fetch` (`--depth 1`, ref or `HEAD`, `rev-parse FETCH_HEAD^{commit}` peels annotated tags; folder source: `snapshot` instead, a ref is an error) → `scan_for` → `list_tree` + `read_blob` → `scan::scan` → scan cache → config save last; `repo add` checks the URL against registered URLs with `git::same_url`; `repo add` failure leaves the config unchanged; `repo set-ref` runs the same fetch and scan at the new ref, then sets `ref` and `commit` together; targets change only with `update`; no standalone fetch command: `deploy` and `update` fetch at the stored ref
### Update fetch (`update::fetch_sources`)
- Aliases with records in the target, each fetched once per run with `repo::fetch_scan` at `repos[].git_ref`, before any plan
- Moved commit: `repos[].commit` set; one `Config::save` when any commit moved, before the missing-folder stop and before any record work
- Fetch failure: result kept per alias; `plan` turns it into a counted error per record of that alias; other aliases continue
- `plan` (takes `target`, `force`, `allow_mismatch`) compares each record against the fetched scan of its alias
### Update records (`update::plan`, `update::apply`)
- Commit moved: `Step::Move` (asset still in the scan, `Asset::deployable_to` the record coding agent; not the tags, else an accepted mismatch would be dropped) | `Step::Blocked` | `Step::Drop`
- `Step::Blocked`: `Asset::mismatches`, `Record.mismatch` false, no `--allow-mismatch`; also for an inactive record (`set-asset on` does not check); counted error, the record keeps its old commit, other records continue, the next `update` checks again
- `Step::Move` sets `Record.mismatch` to the new state (cleared when the skill matches again); a failed write restores `commit`, `path`, `mismatch`; `Applied::Moved { new_mismatch }` → `Report::warning` only when the mismatch was not accepted before
- Commit moved, asset still deployable, coding agent folder absent, record active (before the mismatch check) or inactive with a mismatch that would block: `Step::NoFolder` → warning, counted as skipped, record unchanged; other records continue
- Commit unmoved, record active, coding agent folder present: file check against the pinned commit; missing files only → `Step::Restore { url, action }`; changed files (also with missing ones) → `Step::Diverged`, or `Step::Restore` with `force`; intact → `Step::Skip`
- Commit unmoved, record inactive or coding agent folder absent: `Step::Skip`, no file check
- `Step::Restore` → `materialize` from the pinned commit → `Applied::Restored`, counted as written; the config is not saved
- `Step::Diverged` and `Step::NoFolder` → `Applied::Kept`: warning, counted as skipped, no effect on the exit code
- A failed file check is a counted error of that record
### Folder snapshot (`git::snapshot`)
- Order: canonical folder and cache → refuse when `is_inside(cache, folder)` (before any object is written) → `add_files` walk: skip symlinks, `IGNORED_DIRS` at any depth, entries named `.git`; non-UTF-8 name = error; `hash_file` (`hash-object -w --no-filters --stdin`) per regular file; mode `100755` when the owner execute bit is set (Unix), else `100644`
- Then `update-index -z --index-info` into a temp index (`GIT_INDEX_FILE` in the cache dir) → `write-tree` → `commit-tree`: no parent, fixed `SNAPSHOT_IDENTITY` name, email, and date; equal contents = equal SHA, so a fetch in `deploy` or `update` sees `commit` unchanged; each fetch takes a new snapshot, so `update` picks up folder edits
- The result goes through `scan_for` like a git commit: scan cache, records, change detection, `update`
- `ensure_commit` of an absent pinned commit of a folder source: `snapshot` again; same SHA = restored; other SHA = error `snapshot … is gone and the folder changed`; `update --force` fetches a new snapshot and skips the old-commit read (`check_unchanged`), so it continues
- `ensure_commit` re-snapshot result is memoized in memory for one process
- `repo set-ref` on a folder source always fails, also for `HEAD`: `repo::set_ref` checks before the unchanged comparison, with `git::no_ref_error()`
### Repo rename (`repo::rename`)
- `alias_index` → `check_new_alias` → in memory: `repos[].alias`, then `records[].alias` and `picks` keys of all targets → one `Config::save`
- Config only: no `git` run, no cache change (`cache_key` comes from the URL), no target access
### Repo remove (`repo::remove`, `deploy::remove_source`)
- `main` dispatches `repo remove` to `repo::remove`, with `--undeploy` to `deploy::remove_source` (`--force`, which requires `--undeploy`, goes with it)
- `repo::remove`: `alias_index` → refused while `deployed_in` is not empty → entry removed, config saved → `remove_cache` unless `cache_in_use`
- `remove_source`: `alias_index` → preflight over every `deployed_in` target, before any delete: resolve (`TargetDir::absent` for a deleted dir), a stored path that resolves to another entry fails; per record that has files, `deploy::undeploy_conflict`, the one check of `undeploy` and `remove_source`: `TargetDir::check_off` with force (path safety) → `read_asset` → `TargetDir::compare` (change check) → any failure or change: nothing deleted, source kept; a failed change check (`read_asset` error, e.g. source gone and pinned commit not in cache) reports `cannot check for local changes: <cause>`; per target `cadep undeploy <alias> <target> --force` hint (`Preflight`) only when each failure is a change or a failed change check, never with a path safety failure, and not for a path that `state::quote` cannot quote safely (`'` with `$` or a backtick); when no target is `Blocked`, also the `cadep repo remove <alias> --undeploy --force` hint (no path, so no quote rule); with `force` the preflight runs only `check_off` with force (path safety), and the per target undeploy skips the change check
- Then per target: `TargetDir::run` → undeploy of the alias records (shared with `undeploy`) → `repo::remove` only when no record of the alias is left
### Target command (`deploy`, `undeploy`, `show`, `set-asset`, `update`, `repo remove --undeploy` per target)
1. `TargetDir::resolve` (canonical dir, not home, present coding agents) or `TargetDir::absent` (`undeploy` and `remove_source` of a deleted dir); failure here prints only `error:` (no header, no summary)
2. `TargetDir::run(body)`: header → `body(&mut Report)` → an `Err` from `body` goes to `Report::stopped` (printed, counted as one error) → `Report::finish`: reload hints for coding agents with changed files, summary line, exit code
3. Inside `body`: per record, problems go to `Report::error` / `Report::warning` and processing continues; the config is saved after each successful asset operation that changes it (not after an `update` repair)
### Deploy (`deploy.rs`)
- Order: target resolution and header first; no coding agent folder, or an absent folder of an `--agent` id (`chosen_agents`), stops before source resolution and any fetch
- Source resolution, first match wins: registered alias → alias-like value that is not a local path: error, no `git` run → `expand_shorthand`, then `git::same_url` against `repos[].url`: that alias → new source; an existing local dir becomes its canonical path (a file is an error), so it is a folder source; `same_url` compares two folder paths without trailing separators, case-insensitive on Windows
- Refusals, `check_folder_source` on the resolved URL (registered or new), after resolution and before any fetch; only for a folder source; no `force` argument; an `Err` is a counted error after the header: the target (`TargetDir::key`) is or is inside the source folder (`git::is_inside`); the source folder is, or is inside, a present coding agent folder of the target (`agent_folder_holding`)
- A failed fetch stops `deploy` with a counted error; no fallback to the old commit
- Registered source: `repo::fetch_scan` at `repos[].git_ref` → `repos[index].commit` set in memory; persisted by the next save, so a run that writes nothing and drops no `picks` entry leaves it unsaved
- New source (implicit registration): derive and check the alias (config unchanged on error) → `repo::fetch_scan` at remote HEAD → `RepoEntry` pushed into `config.repos` just before the first `Config::save` → `added …` summary from the shared `repo` function after that save; a run that writes nothing leaves the config unchanged
- Pattern plan: pure `classify` maps (scan assets, candidate coding agent ids = `--agent` ids or else present ones, pattern) to one `PatternMatch` per pattern (`matches_asset`: optional kind prefix limits to agents or skills; optional folder part limits by source parent path: skill = parent of the skill root, agent = dir of the file; `set-asset` uses `matches_pattern` only, no folder part), all before any write: selected (`Asset::deployable_to`, so a mismatch counts) / only assets for other coding agents (`missing_folder_error`, or an error with the `--agent` ids; stop before any change) / only invalid (counted error per asset) / no match (counted error); selection = union of selected matches
- Routing: pure `route(asset, present, chosen, recorded)` for each valid selected asset, first match wins: `chosen` (`--agent`) not empty → `Route::To` the chosen ids that are `deployable_to` | `recorded` (`recorded_agents`: records of the same alias, kind, name) with a present id → `Route::To` those present (records of absent folders only: next rule) | present ids that accept the asset: one → `Route::To`; more → `Route::Ambiguous`; none → `Route::Mismatch` for a skill, empty `Route::To` for an agent
- Without `--agent`, a present id with nothing routed, which accepts an asset recorded in other folders, gets a `--agent <id>` hint after `nothing to deploy for <id>`
- `report_undecided`: any `Ambiguous` or `Mismatch` → one counted error per asset, one `--agent` hint (each hint with `--agent` adds `deploy::AGENT_SCOPE`, also the `update` new-asset hint), return before `store_picks` and any `Config::save`: no file, no config change, no registration of a new source
- Routed assets go through the loop per coding agent, then per asset (`check_deploy`, `materialize`); no patterns = all assets
- `Record.mismatch` = `Asset::mismatches(id)`; a written mismatch gets one `Report::warning`; a skipped asset gets none
- Each written record gets a row through `repo::print_change` (new record, or `--replace` takeover); skipped and errored assets get none
- `check_deploy` → `Deploy::Skip` (record of the same alias at the key) | `Deploy::Write { replaces }` (index of the record of another alias at the key); another alias has the same kind and name for any coding agent (`is_other_copy`): error with a `--replace` hint, also with `--force`
- `--replace`: `check_takeovers` runs before the loop, per asset over all its folders: `check_unchanged` on each old record in a present folder, `check_untracked` for each routed id without an active record or a record of the new alias; a conflict = nothing of the asset is written or removed
- Replace: `materialize`, then `std::mem::replace` of the record at the same index (new alias, commit, `active`), save, one `Report::warning` per replaced record; after the loop, when each write of the asset succeeded, `remove_old_copies` removes the old records of the other folders (`removed` row, warning): files deleted only for an active record in a present folder, and not when a linked folder makes it the location of a new copy (`holds_new_copy`); the old alias keeps its other records; its `picks` entry goes when no record is left (`Config::save`)
- `Target.picks` change (decided from the alias state in the target before the loop) is saved with the first written record; exception: a `deploy` without patterns that drops an entry of a registered source saves at once; `Config::save` removes entries left without records
- `update::has_new_assets`: with a `picks` entry for the alias, only assets that match its patterns (`matches_asset`, kind prefix and folder part included); an asset is new only without a record for any coding agent and any alias; needs `deployable_to` a present coding agent
- The hint command gets `--agent <id>` when `deploy::needs_agent` (same `route`, no `--agent`) is true for the assets that it selects
### Asset files (`asset_files.rs`; `inspect`, `materialize`, `dematerialize` are `TargetDir` methods in `target.rs`)
- `read_asset`: `ensure_cache` + `ensure_commit` (fetches a pinned commit absent from the cache) → `list_tree` → blobs → `AssetFiles::Agent(Blob)` | `AssetFiles::Skill(BTreeMap<relative path, Blob>)`
- `inspect` → `detect`: byte compare per file; skill also walks the directory for extra files (`has_extra_file`); inactive record = no flags, no source access
- `materialize`: needs the coding agent folder (`missing_folder_error` else) → `write_asset`
- `dematerialize`: `remove_path` on the location; absent files are not an error

## Invariants and Where They Are Enforced
| Invariant | Code |
|---|---|
| Every write or delete stays inside the canonical coding agent folder, never the folder itself | `asset_files::check_inside`, called by `write_file`, `create_dir`; `asset_files::check_entry_inside` (delete or rename over; a dangling link is checked by its parent), called by `remove_path`, `move_into_place` |
| Coding agent folder is never created; subfolders are created on demand | `asset_files::create_dir` (recurses only to existing dirs), `TargetDir::coding_agent_folder` |
| Agent write: temp file `.<name>.md.cadep-tmp`, then rename | `asset_files::write_asset` |
| Skill write: full tree in `.<name>.cadep-tmp`; old entry renamed to `.<name>.cadep-old`, temp renamed in, old deleted (`asset_files::move_into_place`, also for a directory at an agent path); leftovers of an interrupted run are removed first; a failed write removes the temp | `asset_files::write_asset` |
| Changed files are not overwritten or deleted without `--force` | `TargetDir::check_unchanged` (error); `deploy::undeploy_conflict` (`undeploy`, `repo remove --undeploy`; a failed change check also blocks, hint `--force deletes the files without this check`); `update::plan` at an unmoved commit (`Step::Diverged`, warning) |
| Untracked-file conflict blocks unless `--force` | `TargetDir::check_untracked` (`symlink_metadata`, so a dangling link counts); exception: `set_asset::holds_linked_copy` |
| `--force` never overrides path safety, home refusal, missing coding agent folder | those checks take no `force` argument |
| `off` never deletes files that a linked folder shares with an active record that stays on, also with `--force` | `set_asset::refused_offs` |
| `--force` never accepts a mismatch; only `deploy --agent` and `update --allow-mismatch` do | `deploy::route` (no `force` argument); `update::plan` (`allow_mismatch`, `Record.mismatch`) |
| An undecided asset stops `deploy` before any write | `deploy::report_undecided`, called before `store_picks` |
| An asset (kind, name) belongs to one alias per target, across coding agents; only `deploy --replace` moves it to another alias; `--force` does not | `deploy::check_deploy` (`replace` argument), `deploy::check_takeovers` |
| Home is never a target | `TargetDir::resolve` |
| Names are one safe path component | `agents::check_name` + `is_windows_reserved`; skill file components: `scan::is_safe_component`, case-only collisions in `scan::check_skill` |
| Only blob modes `100644`, `100755` are listed; non-UTF-8 paths are reported, never read or written | `git::list_tree` (`Tree::non_utf8`) |
| `100755` → `0o755` on Unix; default permissions elsewhere | `asset_files::set_executable` |
| No line-ending conversion | `git::read_blob` (`cat-file blob`, raw bytes); snapshot: `git::hash_file` (`--no-filters`) |
| No git command runs in a target | `git` commands run only as `git -C <cache>`; `git::run_with` removes inherited `GIT_DIR`, `GIT_WORK_TREE`, `GIT_COMMON_DIR`, `GIT_OBJECT_DIRECTORY`, `GIT_INDEX_FILE` |
| A source folder is never written; the snapshot writes only the cache | `git::snapshot`: read-only walk, `hash-object --stdin`, scratch index in the cache dir |
| The cache is never inside a source folder | `git::snapshot`: `is_inside(canonical cache, canonical folder)` bails before the walk |
| A folder source has no ref | `git::fetch` bails when `git_ref` is set; `repo::set_ref` bails first (text `git::no_ref_error()`) |
| A folder source never overlaps the target or a coding agent folder of the target | `deploy::check_folder_source` (`git::is_inside`, `agent_folder_holding`); `--force` does not apply |
| Equal folder contents = equal commit SHA | `git::snapshot`: tree built by git from the file set, no parent, `SNAPSHOT_IDENTITY` |

## Key Types
- `Target` (`state.rs`): `path` (stored key), `records`, `picks` (alias → patterns of `deploy` with patterns; serde default empty, not serialized when empty)
- `RepoEntry` (`state.rs`): `alias`, `url` (folder source = absolute path), `git_ref` (serde `ref`; `None` for a folder source and for the remote HEAD), `commit`
- `Record` (`state.rs`): key in a target = (`coding_agent`, `kind`, `name`); `alias`, `path` (source-relative), `commit`, `active`, `mismatch` (accepted mismatch; serde default false, not serialized when false)
- `Asset` (`state.rs`): (`kind`, `name`) in a source; `tags` = ids of the coding agents that accept it (skill: all fields; empty = `mixed` or `unknown`); `fields` = distinct frontmatter fields outside `SKILL_SPEC_FIELDS` (empty for agents and invalid assets); `invalid` = reason; `deployable_to(id)` = valid, and a skill or tagged with `id`; `mismatches(id)` = valid skill not tagged with `id`
- Skill class (`scan::skill_class`; not stored): the only tag | `shared` (more than one tag) | `unknown` (no tag, a field that no profile accepts) | `mixed` (no tag, all fields known)
- `deploy::Route`: `To(ids)`, `Ambiguous(ids)`, `Mismatch`
- `Profile` (`agents.rs`): `id`, `folder`, `agent_dir: Option` (`None` = coding agent without agents; `check_agent` then fails with `no agents in <id>`), `skill_dir`, `skill_fields` (accepted fields outside `SKILL_SPEC_FIELDS`; accepted = recognized, not always applied), private `agent_check`, `reload_hint`
- `TargetDir` (`target.rs`): `root` (canonical, or absolute when absent), `key` (stored path), `coding_agents` (present profiles)
- `Report` (`report.rs`): counters `written`, `deleted`, `updated`, `skipped`, `errors`, `warnings`; set of coding agent ids with changed files
- `FileState` (`asset_files.rs`): `changed`, `missing`; `flags()` gives the `show` column text
- `update::Step` (plan of one record: `Skip`, `Move`, `Blocked`, `Drop`, `Restore`, `Diverged`, `NoFolder`) and `update::Applied` (outcome: `Skipped`, `Moved`, `Removed`, `Restored`, `Kept`) separate the decision from the file work
- `set_asset::Selection`: `kind`, `agents` (`--agent` ids; empty = all); `includes(record)` filters records, not present folders, so `off` works for a deleted folder; an id without a record of the kind is an error before any change (no record of the kind for any id: message, exit 0); `on` for an absent folder is an error before any change (`TargetDir::require_coding_agent`, shared with `deploy --agent`: names the folder, `missing_folder_error` when the target has none)
- `set_asset::refused_offs`: all `off` checks (`TargetDir::check_off`: changed-file conflict, path safety) run before the first delete; a record stays on when the run does not turn it off or its check fails; `off` of a record at the `TargetDir::resolved_location` (links resolved, shared with `deploy::holds_new_copy`) of such a record (linked folder) is a counted error, also with `--force`, with the both-off command only when the owner passes `check_off`; both records in one run go off together; `on` skips the untracked check when an active record has the same resolved location and the files equal those to write (`holds_linked_copy`)
- `set_asset::Action` = (record index, on); a row = one record: `rows` gives (record index, active) sorted by name; `single_agent` (interactive mode only) = the one coding agent of the selected records, more than one is an error that names the ids; `single_agent`, `rows`, `interactive_plan(rows, checks)` are pure and unit-tested

## Exit Codes and Errors
- `anyhow` everywhere; context strings name the path or command
- `main`: `Err` before a header → `error: <reason>`, exit 1
- Target command: `Report::finish` → exit 1 when `errors > 0`, else 0
- Exit 2: `clap` usage errors (`<on|off>` without a pattern via `requires = "patterns"`; unknown kind prefix in a `deploy` pattern via `parse_pattern`; unknown `--agent` id of `deploy` or `set-asset` via `agent_id_parser`; empty or `-`-leading ref of `repo set-ref` via `parse_ref`); interactive `set-asset` without a terminal on stdin and stdout (`set_asset::run`, before target resolution)
- Folder source errors are `bail!` in `git` and `deploy`: ref on a folder, cache inside the folder, unreadable file, non-UTF-8 file name, gone snapshot, deploy refusals; in `update` a fetch error counts as one error per record of the alias; in `deploy` an error after the header counts as one error; in `repo list` they print as `error: <alias>: …` and set exit 1
- Missing `git`: `git::run_with` maps `NotFound` to `git not found on PATH`

## Tests
- Unit tests: `#[cfg(test)]` modules in `agents.rs`, `asset_files.rs`, `deploy.rs`, `git.rs`, `pattern.rs`, `repo.rs`, `scan.rs`, `set_asset.rs`, `state.rs`, `update.rs`
- Integration tests: `tests/cli.rs` runs `env!("CARGO_BIN_EXE_cadep")`; each test sets `CADEP_CONFIG_DIR`, `CADEP_CACHE_DIR`, `CADEP_HOME_DIR` to temp dirs; sources are local repos from `tests/common/mod.rs` (`Source::url()` = `file://` URL, a git source; `Source::path()` = plain path, a folder source) and plain folders (`plain_folder`); snapshot unit tests in `git.rs` (Unix-only: symlinks, exec bit, non-UTF-8 name)
- Smoke tests: `tests/smoke/mod.rs`, ignored by `cargo test`; run with `cargo test --release --test cli -- --ignored` (network, pseudo-terminal); Claude Code loading the assets stays a manual check
- Checks per change: `cargo fmt --check`, `cargo clippy --all-targets -- -D warnings`, `cargo test`

## Known Ceilings
Deliberate shortcuts; each has a `ponytail:` comment in code, except the folder source ceiling on file names
- `git::read_blob`: one `git` process per blob; upgrade: `cat-file --batch`
- `git::snapshot`: one `git hash-object` process per file; upgrade: `hash-object --stdin-paths`
- `git::ensure_commit`: a missing pinned commit of a folder source costs a full snapshot, memoized per process; repeated runs without the commit snapshot again; the memo (`RESNAPSHOTS`) is a linear scan and does not see folder edits during a run
- `git::snapshot`: a non-UTF-8 file name fails the whole snapshot (no skip); unreadable files fail it too
- `asset_files::read_asset`: one `ls-tree` per record; `update` reads an active record twice when its commit moved (old and new commit), and reads every active record with an unmoved commit for the file check (again when it writes the files); upgrade: one tree listing per alias commit
- `TargetDir::absent`: links and short names not resolved; upgrade: canonicalize the longest existing ancestor
- `agents.rs` frontmatter scanner: not a YAML parser; sees only top-level keys of letters, digits, `_`, `-` (quoted or not, space before the colon allowed), so other keys do not count for the skill class; upgrade: YAML crate if a coding agent rejects files that pass
- `scan::check_skill`: only the first line of an inline description is measured; a block description passes unmeasured; upgrade: collect continuation and block text in the scanner
- `pattern::glob`: backtracking, exponential in the count of `*`; upgrade: two-pointer wildcard match
- `state::lock`: one global lock, held also during fetches and the interactive `set-asset` list, so other runs wait; runs with different `CADEP_CONFIG_DIR` and the same `CADEP_CACHE_DIR` do not share it; upgrade: per-source locks