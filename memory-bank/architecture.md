# Coding Agent Deployer — Architecture
Target: machine consumption (AI agents), not human readers
Purpose: map of the `cadep` code: modules, dependencies, data flow, invariants, where each spec rule lives
Inputs: `.agent-files/bootstrap/spec.md` (behavior; source of truth), `.agent-files/bootstrap/intent.md` (why); this doc does not repeat their rules, it says where the code implements them
Not in this doc: CLI output formats, message texts, step order (see `spec.md`, `plan.md`)

## System Shape
- One binary `cadep`; Rust 2024; synchronous; no async runtime, no threads
- `git` CLI child process does all source access, network, and authentication; no HTTP, TLS, archive, or YAML crate
- State is central at user level: config `cadep.json` and a disposable cache; nothing is written into a target except asset files
- One process at a time; no lock
- Platforms: Windows, Linux; platform code: `cfg!(windows)` key compare, `#[cfg(unix)]` file mode

## Module Map
| File | Layer | Owns |
|---|---|---|
| `src/main.rs` | CLI | `clap` derive types `Cli`, `Command`, `RepoCommand`, `Switch`; dispatch; top-level `error: …` print |
| `src/state.rs` | Config | serde types `Config`, `RepoEntry`, `Target` (with `picks`), `Record`, `Scan`, `Asset`, `Kind`; env overrides and paths; `cache_key`, `target_key`; `write_json` (temp + rename); `short` |
| `src/git.rs` | Source access | `expand_shorthand`, `same_url`, `ensure_cache`, `fetch`, `ensure_commit`, `list_tree` (`Tree`), `read_blob`; git-missing error |
| `src/agents.rs` | Coding agent profiles | `Profile`, static `PROFILES`; name pattern and `check_name`; `is_windows_reserved`; `Frontmatter` key scanner; Claude Code agent check |
| `src/scan.rs` | Discovery | `scan(tree, read)`: skill roots, agent candidates, validation, tags, non-UTF-8 paths, duplicates, skill file path safety |
| `src/repo.rs` | Commands | `repo add/list/show/fetch/set-ref/remove`; `scan_for(url, commit)`: scan cache hit or rescan; pub `fetch_scan`: fetch and scan, also used by `deploy` for implicit registration; shared function for the `added …` summary of `repo add` and `deploy` |
| `src/target.rs` | Target core | `TargetDir`, `Report`, `FileState`; target resolution, home refusal, header and summary; location, change detection, conflicts, guarded write and delete; `matches_pattern`; `source`, `subject` |
| `src/deploy.rs` | Commands | `deploy` (source resolution, implicit registration, pattern plan, `picks` upkeep), `undeploy`, `list`; pure pattern classification function |
| `src/set_asset.rs` | Commands | `set-asset`: script plan, interactive `dialoguer::MultiSelect` list, pure `interactive_plan` |
| `src/update.rs` | Commands | `update`: per-record `plan` → `Step`, `apply` → `Applied`, new-asset hint (filtered by `picks`) |
| `tests/common/mod.rs` | Test fixture | local git repo with given files; `Source::named` sets the repo dir name (derived alias); also mounted as `git::fixture` for unit tests |
| `tests/cli.rs` | Integration tests | run the built binary against local bare repos |
- Split rule (`plan.md`): split a file only past about 600 lines

## Dependencies
Direction is one-way, top to bottom; no cycles:
```
main
 ├─ repo ───────────────┬─ scan ─┬─ agents
 ├─ deploy ─┬─ repo     │        ├─ git (Tree)
 ├─ update ─┤           │        └─ state
 ├─ set_asset           ├─ git
 │          └─ target ──┼─ agents
 │                      └─ state
 └─ state (Kind), set_asset uses main::Switch
```
- `deploy` and `update` get scans only through `repo::scan_for`; exception: `deploy` of a new source uses `repo::fetch_scan`
- `deploy` also calls `git::expand_shorthand` and `git::same_url` for source resolution (edge not drawn)
- `target` is the only module that writes or deletes files in a target
- `git` and `state` know no command; `scan` is pure over `Tree` and a blob-read closure, so unit tests run it without git
- `agents` holds all coding agent specifics; a new coding agent = a new `PROFILES` row and its agent check; the core does not change

## Persistent State
- Paths (`state.rs`): `home_dir` (`CADEP_HOME_DIR` | `dirs::home_dir`), `config_path` (`CADEP_CONFIG_DIR` | `<home>/.config/.cadep`), `source_cache_path` and `scan_cache_path` (`CADEP_CACHE_DIR` | `<cache_dir>/cadep`, then `repos/<key>.git`, `repos/<key>.scan.json`)
- `Config::load`: missing file = `Config::default()`; `version` checked on raw JSON before the schema, so an unknown version fails with a version error
- `Config::save`: drops `picks` entries whose alias has no record in their target, drops targets with no records, then `write_json`
- `write_json`: pretty JSON to `<path>.tmp`, then rename; creates the parent dir
- `load_scan`: missing or unparsable file = `None` (stale); `scan_for` rescans when `commit` or `cadep_version` (`CARGO_PKG_VERSION`) differs
- `target_key`: stored target path; strips `\\?\` and `\\?\UNC\`; `TargetDir::position_in` compares keys case-insensitively on Windows
- Record location is never stored; `TargetDir::location` derives it from profile, kind, name

## Data Flow
### Register and fetch (`repo.rs`)
`expand_shorthand` → `ensure_cache` (`init --bare`, `gc.auto 0`) → `fetch` (`--depth 1`, ref or `HEAD`, `rev-parse FETCH_HEAD`) → `scan_for` → `list_tree` + `read_blob` → `scan::scan` → scan cache → config save last; `repo add` checks the URL against registered URLs with `git::same_url`; `repo add` failure leaves the config unchanged; `repo set-ref` runs the same fetch and scan at the new ref, then sets `ref` and `commit` together; targets change only with `update`
### Target command (`deploy`, `undeploy`, `list`, `set-asset`, `update`)
1. `TargetDir::resolve` (canonical dir, not home, present coding agents) or `TargetDir::absent` (`undeploy` of a deleted dir); failure here prints only `error:` (no header, no summary)
2. `TargetDir::run(body)`: header → `body(&mut Report)` → an `Err` from `body` is printed and counted as one error → `Report::finish`: reload hints for coding agents with changed files, summary line, exit code
3. Inside `body`: per record, problems go to `Report::error` / `Report::warning` and processing continues; the config is saved after each successful asset operation
### Deploy (`deploy.rs`)
- Order: target resolution and header first; no coding agent folder stops before source resolution and any fetch
- Source resolution, first match wins: registered alias → alias-like value that is not a local path: error, no `git` run → `expand_shorthand`, then `git::same_url` against `repos[].url`: that alias → new source
- Registered source: `scan_for` at `repos[].commit`, no fetch
- New source (implicit registration): derive and check the alias (config unchanged on error) → `repo::fetch_scan` at remote HEAD → `RepoEntry` pushed into `config.repos` just before the first `Config::save` → `added …` summary from the shared `repo` function after that save; a run that writes nothing leaves the config unchanged
- Pattern plan: a pure classification function in `deploy.rs` maps (scan assets, present coding agent ids, patterns) to one case per pattern, all before any write: selected / only absent coding agent folders (`missing_folder_error`, stop before any change) / only invalid (counted error per asset) / no match (counted error); selection = union of selected matches
- Selected assets go through the existing per-asset loop (`check_deploy`, `materialize`); no patterns = all assets
- `Target.picks` change (decided from the alias state in the target before the loop) is saved with the first written record; `Config::save` removes entries left without records
- `update::has_new_assets`: with a `picks` entry for the alias, only assets whose name matches its patterns; still compares against records of all aliases
### Asset files (`target.rs`)
- `read_asset`: `ensure_cache` + `ensure_commit` (fetches a pinned commit absent from the cache) → `list_tree` → blobs → `AssetFiles::Agent(Blob)` | `AssetFiles::Skill(BTreeMap<relative path, Blob>)`
- `inspect` → `detect`: byte compare per file; skill also walks the directory for extra files (`has_extra_file`); inactive record = no flags, no source access
- `materialize`: needs the coding agent folder (`missing_folder_error` else) → `write_asset`
- `dematerialize`: `remove_path` on the location; absent files are not an error

## Invariants and Where They Are Enforced
| Invariant | Code |
|---|---|
| Every write or delete stays inside the canonical coding agent folder, never the folder itself | `target::check_inside`, called by `write_file`, `create_dir`, `remove_path`, `write_asset` |
| Coding agent folder is never created; subfolders are created on demand | `target::create_dir` (recurses only to existing dirs), `coding_agent_folder` |
| Agent write: temp file `.<name>.md.cadep-tmp`, then rename | `target::write_asset` |
| Skill write: full tree in `.<name>.cadep-tmp`, remove old dir, rename; leftover temp from an interrupted run is removed first | `target::write_asset` |
| Changed-file conflict blocks unless `--force` | `TargetDir::check_unchanged` |
| Untracked-file conflict blocks unless `--force` | `TargetDir::check_untracked` (`symlink_metadata`, so a dangling link counts) |
| `--force` never overrides path safety, home refusal, missing coding agent folder | those checks take no `force` argument |
| Home is never a target | `TargetDir::resolve` |
| Names are one safe path component | `agents::check_name` + `is_windows_reserved`; skill file components: `scan::is_safe_component`, case-only collisions in `scan::check_skill` |
| Only blob modes `100644`, `100755` are listed; non-UTF-8 paths are reported, never read or written | `git::list_tree` (`Tree::non_utf8`) |
| `100755` → `0o755` on Unix; default permissions elsewhere | `target::set_executable` |
| No line-ending conversion | `git::read_blob` (`cat-file blob`, raw bytes) |
| No git command runs in a target | `git` functions take only a cache path (`git -C <cache>`) |

## Key Types
- `Target` (`state.rs`): `path` (stored key), `records`, `picks` (alias → patterns of `deploy` with patterns; serde default empty, not serialized when empty)
- `Record` (`state.rs`): key in a target = (`coding_agent`, `kind`, `name`); `alias`, `path` (source-relative), `commit`, `active`
- `Asset` (`state.rs`): (`kind`, `name`) in a source; `tags` = coding agent ids; `invalid` = reason
- `Profile` (`agents.rs`): `id`, `folder`, `agent_dir: Option` (`None` = coding agent without agents; `check_agent` then fails with `no agents in <id>`), `skill_dir`, private `agent_check`, `reload_hint`
- `TargetDir` (`target.rs`): `root` (canonical, or absolute when absent), `key` (stored path), `coding_agents` (present profiles)
- `Report` (`target.rs`): counters `written`, `deleted`, `updated`, `skipped`, `errors`, `warnings`; set of coding agent ids with changed files
- `FileState` (`target.rs`): `changed`, `missing`; `flags()` gives the list column text
- `update::Step` (plan of one record) and `update::Applied` (outcome) separate the decision from the file work
- `set_asset::Action` = (record index, `Switch`); `interactive_plan(rows, checks)` is pure and unit-tested

## Exit Codes and Errors
- `anyhow` everywhere; context strings name the path or command
- `main`: `Err` before a header → `error: <reason>`, exit 1
- Target command: `Report::finish` → exit 1 when `errors > 0`, else 0
- Exit 2: `clap` usage errors (`<on|off>` without a pattern via `requires = "patterns"`); interactive `set-asset` without a terminal on stdin and stdout (`set_asset::run`, before target resolution)
- Missing `git`: `git::run` maps `NotFound` to `git not found on PATH`

## Tests
- Unit tests: `#[cfg(test)]` modules in `agents.rs`, `deploy.rs`, `git.rs`, `scan.rs`, `set_asset.rs`, `state.rs`, `target.rs`
- Integration tests: `tests/cli.rs` runs `env!("CARGO_BIN_EXE_cadep")`; each test sets `CADEP_CONFIG_DIR`, `CADEP_CACHE_DIR`, `CADEP_HOME_DIR` to temp dirs; sources are local repos from `tests/common/mod.rs`
- Checks per change: `cargo fmt --check`, `cargo clippy --all-targets -- -D warnings`, `cargo test`

## Known Ceilings
Deliberate shortcuts; each has a `ponytail:` comment in code, except the last
- `git::read_blob`: one `git` process per blob; upgrade: `cat-file --batch`
- `target::read_asset`: one `ls-tree` per record; `update` reads an active record twice (old and new commit); upgrade: one tree listing per alias commit
- `TargetDir::absent`: links and short names not resolved; upgrade: canonicalize the longest existing ancestor
- `agents.rs` frontmatter scanner: not a YAML parser; upgrade: YAML crate if a coding agent rejects files that pass
- `scan::check_skill`: only the first line of an inline description is measured; a block description passes unmeasured; upgrade: collect continuation and block text in the scanner
- `target::glob`: backtracking, exponential in the count of `*`; upgrade: two-pointer wildcard match
- No lock: concurrent runs can lose config data