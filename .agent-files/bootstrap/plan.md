# Coding Agent Deployer — Implementation Plan
Target: machine consumption (AI agents), not human readers
Purpose: ordered steps to implement `cadep` from `spec.md`
Inputs: `intent.md` (why), `spec.md` (what; source of truth); this doc only says how and in which order

## Rules
- `spec.md` wins over this plan; a conflict or a gap in the spec: stop, ask the user, update `spec.md`, then continue
- One step at a time; a step is done only when all its checks pass
- After each step: `cargo fmt --check`, `cargo clippy --all-targets -- -D warnings`, `cargo test`
- Mark progress in this file: `[ ]` open, `[x]` done; add one line under the step for each decision taken during it
- Minimum code: no trait with one implementation, no config for fixed values, no speculative helpers
- Mark deliberate shortcuts with a `ponytail:` comment that names the limit and the upgrade path
- Never commit or push unless the user asks
- Unit tests: `#[cfg(test)]` modules next to pure logic; integration tests: `tests/cli.rs`, run the built binary (`env!("CARGO_BIN_EXE_cadep")`) against local bare repos
- Each integration test sets `CADEP_CONFIG_DIR`, `CADEP_CACHE_DIR`, `CADEP_HOME_DIR` to temp dirs

## Module Layout
| File | Content |
|---|---|
| `src/main.rs` | `clap` CLI, dispatch, header line, summary, exit code |
| `src/state.rs` | paths and env overrides, serde types (config: repos and targets; scan cache), JSON load, atomic save |
| `src/git.rs` | `git` process calls: availability, URL shorthand, cache create, fetch, ensure commit, list tree, read blob |
| `src/agents.rs` | coding agent profile table, frontmatter scanner, Claude Code agent check |
| `src/scan.rs` | discovery, name pattern, path safety for skill files, duplicates |
| `src/repo.rs` | `repo` subcommands |
| `src/target.rs` | target resolution, pattern match, change detection, guarded write and delete, `deploy` `undeploy` `list` `set-asset` `update`, interactive plan and `dialoguer` list |
| `tests/common/mod.rs` | fixture: make a local git repo with given files, commit, return URL and commit |
| `tests/cli.rs` | integration tests |
- Split a file only when it passes about 600 lines

## Steps
### 0. Preconditions [ ]
- `rustup update stable`; record `rustc --version`; use it for `rust-version`
- `git --version` available
- `git init` in the project root if absent; `.gitignore` with `/target`
- Check: both tools print versions

### 1. Scaffold and CLI surface [ ]
- `cargo init --name cadep`; edition 2024; `rust-version`; deps: `clap` (derive), `serde` (derive), `serde_json`, `anyhow`, `dirs`, `dialoguer` (`default-features = false`); dev-dep: `tempfile`
- Full CLI tree from spec `## CLI` with all args and flags; `<kind>` and `<on|off>` as `clap::ValueEnum`; each handler returns `bail!("not implemented")`
- `set-asset` with `<on|off>` and no pattern: usage error, exit 2
- `main` maps `Ok` to exit 0, error to message on stderr and exit 1; `clap` keeps exit 2 for usage errors
- Check: `cadep --help` and `cadep <cmd> --help` list every command and flag of the spec; an unknown command exits 2; `set-asset agent . on` exits 2; `set-asset bad .` exits 2

### 2. State [ ]
- Spec: `## Persistent State`
- Dirs: config `<home>/.config/.cadep` or `CADEP_CONFIG_DIR`; cache `dirs::cache_dir()/cadep` or `CADEP_CACHE_DIR`; `<home>` from `dirs::home_dir()` or `CADEP_HOME_DIR`
- Cache key: URL sanitizer
- Types: `Config`, `RepoEntry`, `Target`, `Record`, `Scan`, `Asset`, `Kind`; serde field names exactly as in the spec (`coding_agent`; `kind` values `agent` | `skill`)
- Target path key: canonical path without the Windows verbatim prefix; target with no records dropped on save
- Load: missing file = empty config; `version` other than 1 = error
- Save: temp file in same dir, then rename
- Check (unit): JSON round trip of each type; unknown version fails; verbatim prefix stripped; sanitizer output for an HTTPS URL, an SSH URL, a Windows path

### 3. Git access [ ]
- Spec: `## Source Access (git)`
- One private helper runs `git` with args, returns stdout bytes, maps non-zero exit to an error with stderr text
- Missing `git` binary: clear fatal error
- Shorthand `owner/repo` expansion (not when the value is an existing local path)
- `ensure_cache`, `fetch(url, ref) -> commit`, `ensure_commit(url, commit)`, `list_tree(commit) -> Vec<(mode, path)>` (blobs `100644`/`100755` only), `read_blob(commit, path) -> Vec<u8>`
- Fixture in `tests/common/mod.rs`: init repo, write files, commit, return path URL and SHA; second commit support for update tests
- Check (integration or unit with fixture): fetch returns fixture SHA; list and read return fixture files byte-exact; ensure of an old commit after a newer fetch works; ref of a branch works

### 4. Coding agent profiles and frontmatter [ ]
- Spec: `## Coding Agent Profiles`, `### Frontmatter`, `### Claude Code agent check`
- Profile: plain struct, static slice with one row `claude-code`; agent check as `fn` pointer
- Frontmatter scanner returns top-level keys with "non-empty" and inline value; LF and CRLF
- Check (unit, table-driven): no frontmatter; no closing line; inline value with quotes; block value `|` and `>-`; empty value; indented key ignored; CRLF file; bad name pattern; name too long; missing description

### 5. Discovery and path safety [ ]
- Spec: `## Discovery`, `## Path Safety`
- `scan(entries, read)`: input = tree entries and a blob reader closure; pure, testable without `git`
- Skill roots, nested skills, agent candidates under any `agents` component, tags per profile, duplicates, invalid reasons
- Skill path checks: empty, `.`, `..`, `\`, `:`, Windows reserved names, case collisions
- Scan cache: write with `commit` and `cadep_version` (`env!("CARGO_PKG_VERSION")`); reuse unless stale
- Check (unit): nested `SKILL.md`; skill name mismatch; `.md` outside `agents` ignored; agent inside a skill ignored; duplicate pair both invalid; each unsafe path case; reserved name with extension

### 6. repo commands [ ]
- Spec: `### repo add` `### repo list` `### repo show` `### repo fetch` `### repo remove`
- `repo add` changes the config only after fetch and scan succeed
- Check (integration): add then list shows alias and counts; duplicate alias fails; bad alias fails; failed fetch leaves config unchanged; show lists valid and invalid assets with reasons; fetch after a new fixture commit reports old and new commit; remove refused while a target tracks the alias (error lists the targets); else remove deletes the entry and cache dirs

### 7. Target core [ ]
- Spec: `## Target Resolution`, `#### Pattern`, `## Change Detection`, `## Writes`, `## Path Safety` (last rule)
- Resolve target: exists, directory, canonical, not home; present coding agents
- Pattern match on the whole name: `*`, `?`, pattern lowercased
- Change detection for agent and skill records; `missing` flag
- Unix: blob mode `100755` gives `0o755` (`#[cfg(unix)]`)
- Guarded write and delete: assert the resolved path is inside the canonical coding agent folder before each operation; create agent/skill subfolder on demand, never the coding agent folder
- Materialize a record from cache at its commit (fetch by `url` + `commit` when absent)
- Header line on stderr for target commands
- Check (unit): pattern cases (`*` empty match, `?`, uppercase pattern, no partial match); guard rejects a path outside the coding agent folder. Check (integration, via `list` stub if needed): home target refused; missing target refused

### 8. deploy and list [ ]
- Spec: `### deploy`, `### list`
- Config saved after each successful asset operation
- Check (integration): no `.claude` = exit 1 and no files; `.claude` present, `agents/` absent = created; deploy writes agent file and full skill tree byte-exact; config records match; target gets no metadata file and its `.git` does not change; second deploy changes nothing; untracked file at target = error, `--force` overwrites; same name from second alias = error; source with no Claude Code agents prints `nothing to deploy` only when no asset at all is tagged; `--dry-run` writes nothing; `list` shows rows and `changed` / `missing` flags

### 9. set-asset [ ]
- Spec: `### set-asset`
- Script mode first: turn on and turn off rules from the spec, union of patterns, one name across coding agents changes together
- Interactive plan: pure function from (current state per name, user checks) to actions; the `dialoguer` call only reads checks and stays outside it
- Interactive mode: `IsTerminal` check on stdin and stdout before the list; Esc or `q` = no change
- Check (unit): plan with no change; check of an off row; uncheck of an on row; unchanged rows give no action
- Check (integration): `off` deletes files and sets `active = false`; `off` on changed file = error, `--force` deletes; `off` on skill with extra file = error; `on` restores byte-exact; `on` with cache deleted refetches; `already on` / `already off`; `set-asset skill <t> off '*'` leaves agents unchanged; two patterns act as union; `?` matches one character; pattern with no match = exit 1; no record of the kind = message, exit 0; `--dry-run` writes nothing; interactive mode with piped stdin = exit 2, nothing written

### 10. undeploy and update [ ]
- Spec: `### undeploy`, `### update`
- Check (integration): undeploy removes files and records of that alias only; undeploy of a deleted target dir removes its records only; changed file blocks without `--force`; update after `repo fetch` rewrites changed upstream files of active records; inactive record gets new commit only; asset removed upstream is deleted and untracked; changed + removed upstream = error without `--force`; new upstream asset not added and summary suggests `deploy`

### 11. Output and exit codes [ ]
- Spec: `## CLI` (output rules), `## Exit Codes`
- Per-asset errors counted, processing continues, summary line at end; exit 1 when errors > 0
- Reload hint once per changed agent, text from spec `## Agent Profiles`
- Check (integration): reload hint printed only when files changed; stdout has data rows only; stderr has header, messages, summary; mixed success and error run exits 1 and still applies the good assets

### 12. Final verification [ ]
- Full `cargo test`, `clippy`, `fmt` on Windows; on Linux if available
- Manual smoke test on Windows: `repo add` a real public GitHub repo of agents and skills, `deploy` into a scratch repo with `.claude`, `set-asset` script mode `off` and `on`, `list`, `undeploy`; open Claude Code in the scratch repo and confirm it loads the deployed agent and skill
- Manual check of interactive mode: `set-asset agent <scratch>` and `set-asset skill <scratch>`; check, uncheck, confirm; Esc; `--dry-run`; files and `list` match the checks
- Review every `ponytail:` comment; each still matches a real limit
- Re-read `spec.md`; each section maps to code and to at least one test, or is listed as a gap to the user
- Ask the user about a human README; do not write one without a request

## Spec Coverage
| Spec section | Step |
|---|---|
| Stack | 0, 1 |
| Persistent State | 2 |
| Coding Agent Profiles | 4, 11 (reload hint) |
| Source Access (git) | 3 |
| Discovery | 4, 5 |
| Path Safety | 5, 7 |
| Target Resolution | 7 |
| Change Detection | 7 |
| CLI | 1, 11 |
| repo commands | 6 |
| deploy, list | 8 |
| set-asset (Pattern 7; modes 9) | 7, 9, 12 (interactive) |
| undeploy, update | 10 |
| Writes | 7, 8 |
| Exit Codes | 1, 11 |
| Testability Requirements | 2, 3, 9 (interactive plan), all integration tests |