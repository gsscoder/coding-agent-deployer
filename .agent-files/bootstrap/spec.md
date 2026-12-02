# Coding Agent Deployer — Specification
Target: machine consumption (AI agents), not human readers
Purpose: define what `cadep` does, precisely enough to plan and implement it
Inputs: `intent.md` (mandate, concepts, vocabulary); this doc does not repeat them
Not in this doc: module layout, task order, implementation steps (see the implementation plan)

## Stack
- Language: Rust, edition 2024, latest stable toolchain at implementation time; pin it with `rust-version` in `Cargo.toml`
- Use modern stable syntax where it makes code shorter or safer: let-chains, `let … else`, inline format args
- Synchronous code only; no async runtime
- Runtime dependency: `git` CLI on `PATH`; missing `git` is a fatal error with a clear message
- Crates: `clap` (derive), `serde`, `serde_json`, `anyhow`, `dirs`, `dialoguer` (default features off; `MultiSelect` only); dev only: `tempfile`
- No YAML crate: frontmatter checks use a top-level key scanner (see Frontmatter); ceiling: it does not validate full YAML; add a YAML crate if a coding agent rejects files that `cadep` accepts
- No HTTP, TLS, or archive crates: `git` does all network access and authentication
- Platforms: Windows, Linux; macOS out of scope for now
- Entry point returns `std::process::ExitCode`; errors use `anyhow`

## Terms
- Coding agent: Claude Code, Codex, ...; always written in full; identified by a coding agent id (`claude-code`)
- Agent: the asset kind of one `.md` file (Claude Code: `.claude/agents/`); bare "agent" means only this kind; reason: folder names and coding agent docs do not agree on "agent" or "subagent"
- Kind: `agent` | `skill`
- Alias: user name for a registered source; pattern `^[a-z0-9]+(-[a-z0-9]+)*$`
- Asset: one artifact found in a source; key in a source: (kind, name)
- Record: one tracked asset in one target; key in a target: (coding agent, kind, name)
- Pinned commit: full commit SHA that a record or a source points to
- Changed: the files of an active record differ from the pinned commit (see Change Detection)

## Persistent State
- All metadata is central, at user level; `cadep` never writes metadata into a target and never changes git state (no `.gitignore`, no `.git/info/exclude`, no git command in a target)
- Format: JSON (`serde_json`, pretty-printed)

### Locations
| Item | Path | Override |
|---|---|---|
| Config | `<home>/.config/.cadep/cadep.json` (all platforms) | `CADEP_CONFIG_DIR` replaces `<home>/.config/.cadep` |
| Source cache | `<cache_dir>/cadep/repos/<key>.git` (bare repo) | `CADEP_CACHE_DIR` replaces `<cache_dir>/cadep` |
| Scan cache | `<cache_dir>/cadep/repos/<key>.scan.json` | same as above |
- `<home>`: `dirs::home_dir()` (`CADEP_HOME_DIR` overrides it for tests); `<cache_dir>`: `dirs::cache_dir()`
- The cache is disposable: `cadep` rebuilds it from the config; the config is not disposable
- `<key>`: source URL with each character outside `[A-Za-z0-9._-]` replaced by `_`
- Overrides exist for test isolation
- All JSON writes: write a temp file in the same directory, then rename over the old file
- No lock; one process at a time; concurrent runs can lose data

### Config: `cadep.json`
```json
{
  "version": 1,
  "repos": [
    { "alias": "cc-agents", "url": "https://github.com/owner/repo.git", "ref": "main", "commit": "3f2a9c1…" }
  ],
  "targets": [
    {
      "path": "C:\\MyRepos\\my-project",
      "records": [
        {
          "coding_agent": "claude-code", "kind": "agent", "name": "task-builder", "alias": "cc-agents",
          "path": "agents/implement/task-builder.md", "commit": "3f2a9c1…", "active": true
        }
      ]
    }
  ]
}
```
- Missing config file = empty config
- `repos[].ref`: optional; absent = remote HEAD; `repos[].commit`: last fetched commit (full SHA)
- `targets[].path`: canonical target path, without the Windows verbatim prefix `\\?\`
- `records[].coding_agent`: coding agent id; `records[].kind`: `agent` | `skill`; `records[].path`: source-relative (file for an agent, directory for a skill)
- The target location of a record is not stored; it comes from the coding agent profile, the kind, and the name
- A target with no records is removed from `targets`
- Unknown `version`: fatal error; no silent migration

### Scan cache: `<key>.scan.json`
- Result of Discovery for one commit; fields: `commit`, `cadep_version`, list of assets
- Asset fields: `kind`, `name`, `path` (source-relative: file for an agent, directory for a skill), `tags` (coding agent ids), `invalid` (reason; absent when valid)
- Stale when `commit` or `cadep_version` differs from the current ones; then scan again

## Coding Agent Profiles
Static table in code; one row per supported coding agent:
| id | Coding agent folder | Agent location | Skill location | Agent check |
|---|---|---|---|---|
| `claude-code` | `.claude` | `.claude/agents/<name>.md` | `.claude/skills/<name>/` | Claude Code agent check |
- A coding agent without agents has no agent location; its agent check always fails with `no agents in <id>`
- Reload hint: one line per profile, printed once at the end of a run that changed files of that coding agent; `claude-code`: `Run /reload-plugins or restart Claude Code to load the changes`

## Source Access (git)
- Source URL: any URL or local path that `git` accepts; shorthand `owner/repo` expands to `https://github.com/owner/repo.git` (pattern: one `/`, no `:`, both parts non-empty, not an existing local path)
- Cache create: `git init --bare <cache>`, then `git -C <cache> config gc.auto 0` (keeps old pinned commits)
- Fetch: `git -C <cache> fetch --depth 1 <url> <ref or HEAD>`, then `git -C <cache> rev-parse FETCH_HEAD` gives the commit
- Pinned commit absent from the cache: `git -C <cache> fetch --depth 1 <url> <commit>`; failure is an error for that record
- List: `git -C <cache> ls-tree -r <commit>`; use mode and path; ignore entries that are not mode `100644` or `100755` (symlinks, submodules)
- Read: `git -C <cache> cat-file blob <commit>:<path>`; raw bytes; no line-ending conversion; ceiling: one process per file; use `cat-file --batch` if it is slow
- File mode: blob mode `100755` gives permissions `0o755` on Unix; other blobs, and all files on Windows: default permissions
- Authentication and prompts: left to `git` and the user's credential setup

## Discovery
Runs on one commit of one source; output is the scan cache.
### Skills
- Skill root: a directory that contains a blob named exactly `SKILL.md`
- A skill root inside another skill root is part of the outer skill, not a new skill
- Files of a skill: all blobs below the skill root
- Name: base name of the skill root
- `SKILL.md` at the source root: not a skill root; reported as an invalid skill with reason `SKILL.md at source root has no name`; discovery of the other assets continues
- Valid when: frontmatter of `SKILL.md` has `name` equal to the base name, and non-empty `description`; name matches `^[a-z0-9]+(-[a-z0-9]+)*$`, max 64 characters; description max 1024 characters; all files pass Path Safety
- Tags of a valid skill: all coding agent ids that have a skill location
### Agent candidates
- A blob whose path ends in `.md`, has a directory component named exactly `agents`, and is not inside a skill root
- Each coding agent profile runs its agent check on each candidate; each pass adds that coding agent id as a tag
- Name: frontmatter `name`
- No tag: asset is invalid; reason = the check failures, without coding agent id; an identical reason appears once
### Claude Code agent check
- Frontmatter present
- `name`: present, matches `^[a-z0-9]+(-[a-z0-9]+)*$`, max 64 characters
- `description`: present and non-empty
- Other keys: not checked
### Non-UTF-8 paths
- A skill with a file path that is not valid UTF-8, or an agent candidate whose path is not valid UTF-8: invalid asset, reason `path is not valid UTF-8: <lossy path>`; discovery of the other assets continues
- Other non-UTF-8 paths: ignored
### Duplicates
- Two valid assets with the same (kind, name) in one commit: both become invalid; reason names the other path
### Frontmatter
- File starts with a line `---`; frontmatter ends at the next line `---`; no closing line = no frontmatter
- Top-level key: a line that matches `^[A-Za-z_][A-Za-z0-9_-]*:` with no indentation
- Inline value: text after `:`, trimmed, one level of matching `"` or `'` removed
- Block value (`|`, `>`, with optional chomp marker) or indented continuation lines count as non-empty when they contain any non-space character
- Accept both LF and CRLF line endings
- Ceiling: only inline values are kept; a block `description` is not checked against the 1024-character limit; a block `name` counts as empty

## Path Safety
Source content is untrusted. Each path that `cadep` writes or deletes must stay inside the coding agent folder of the target.
- Names: only names that pass the name pattern above; thus one plain path component; a name that is a Windows reserved name (list below) makes the asset invalid on all platforms, reason `name <name> is a Windows reserved name`
- Skill file paths, relative to the skill root, are invalid when any component is empty, `.`, `..`, contains `\` or `:`, or is a Windows reserved name (`CON`, `PRN`, `AUX`, `NUL`, `COM1`–`COM9`, `LPT1`–`LPT9`, with or without an extension)
- Two skill files whose paths differ only in letter case: skill invalid
- Before each write or delete: the resolved absolute path starts with the canonical coding agent folder path

## Target Resolution
- `<target>`: required positional argument on each target command; `.` = current directory
- Must exist and be a directory; `cadep` uses its canonical path
- Refused when equal to `<home>`; reason: it holds the user-level coding agent folders
- Exception: `undeploy` accepts a target directory that no longer exists; lookup by absolute path (`std::path::absolute`), case-insensitive on Windows; it removes the records only; ceiling: links and short names are not resolved, the user types the regular full path
- Need not be a git repository
- Coding agents present: each profile whose coding agent folder exists as a directory in the target
- Coding agent folder: never created; agent and skill subfolders: created on the first write that needs them
- `set-asset` and `update`: a planned action that writes files for a coding agent whose coding agent folder is absent: error `no coding agent folder in <target>`, exit 1; the command stops before any change

## Change Detection
- Agent record: changed when the target file exists and its bytes differ from the blob at the pinned commit
- Skill record: changed when a file of the skill differs from its blob, or the skill directory contains a file that is not in the skill at the pinned commit
- Missing files are not a change; they are reported as `missing`
- Inactive records: never changed

## CLI
```
cadep repo add <alias> <url> [--ref <ref>]
cadep repo list
cadep repo show <alias>
cadep repo fetch [<alias>]
cadep repo set-ref <alias> <ref>
cadep repo remove <alias>

cadep deploy    <alias> <target> [--force]
cadep undeploy  <alias> <target> [--force]
cadep list      <target>
cadep set-asset <kind> <target> [--force]
cadep set-asset <kind> <target> <on|off> <pattern>... [--force]
cadep update    <target> [--force]
```
- No `--dry-run`: deployed files can always be restored from the source (user decision)
- `--force`: overrides only the changed-file and untracked-file conflicts; never overrides Path Safety, home refusal, or a missing coding agent folder
- Header: each target command first prints `cadep · <canonical target> · coding agents: <ids or none>` on stderr; `undeploy` of a target directory that no longer exists: the absolute path (`std::path::absolute`)
- Data rows go to stdout; messages, warnings, and errors go to stderr
- Each per-asset problem is reported, counted, and processing continues with the next asset; each target command ends with a summary line on stderr: `done: <w> written, <d> deleted, <u> updated, <s> skipped, errors: <e>, warnings: <n>`, same counters in every target command
  - written: records whose files were written; deleted: records whose files were deleted; updated: records changed in the config only; skipped: records left as they were (already deployed, `already on`, `already off`, same commit)
- A target command that stops early with an error after its header (no coding agent folder, unknown alias, failed scan, ...) also ends with the summary line (`errors: 1`); a failure before the header (target resolution, home refusal, usage) prints only the error
- `repo` commands: no summary line

### repo add
- Alias must match the alias pattern and must not exist in the config
- URL (after shorthand expansion) must not be registered under another alias; error names that alias
- Create cache if absent, fetch, scan; on any failure, the config does not change
- Output: one message on stderr: `added <alias> at <short commit>: <id>=<n>,... invalid=<m>`

### repo list
- One row per alias: alias, url, ref (or `HEAD`), short commit, asset count per tag
- No source registered: `no sources registered` on stderr, exit 0

### repo show
- One row per asset: kind, name, tags, path; invalid assets: kind, name, `invalid`, path, reason (column 3 tells the row kind)
- Scans again first when the scan cache is stale

### repo fetch
- No alias: all aliases; fetch, update `repos[].commit`, scan; targets do not change
- Output per alias: old and new short commit, or `up to date`

### repo set-ref
- Alias must exist in the config
- Ref `HEAD` counts as no ref, for the stored ref and for the argument
- `<ref>` must not be empty (`ref must not be empty`) and must not start with `-` (`invalid ref '<ref>': a ref must not start with '-'`); else usage error, exit 2, config unchanged
- Same ref: no fetch; row on stdout `<alias>`, `ref <ref> unchanged: nothing done`; exit 0
- Else: fetch and scan at the new ref first; on any failure, the config does not change
- On success: set the `ref` field (removed when the new ref is `HEAD`) and `repos[].commit` together; save the config
- Output on stdout: row `<alias>`, `<old ref> → <new ref>`, `<old short commit> → <new short commit>`; absent ref shown as `HEAD`
- Targets and their records do not change; only `update` moves them
- The commit changed and a target has records of this alias: hint on stderr `deployed in: <target paths joined by ", ">; run cadep update <target>`

### repo remove
- Refused while any target has a record with this alias; the error lists those target paths
- Else: remove the alias from the config; delete its source cache and scan cache

### deploy
1. Resolve target; no coding agent present: error `no coding agent folder in <target>`, exit 1
2. Load the scan for the alias commit
3. For each present coding agent: no asset tagged for it: print `nothing to deploy for <id>` (not an error)
4. For each present coding agent, each asset tagged for it:
   - Record exists (same coding agent, kind, name, alias): skip; state, commit, and files do not change
   - Record exists from another alias: error `<name> already deployed from <other alias>`
   - Target location exists without a record: error (untracked file conflict), unless `--force`
   - Else: write the files at the alias commit; add a record with `active = true`
- Records whose asset is no longer in the source: no change (see update)

### undeploy
- Records with this alias: active and changed: error, unless `--force`; else delete the files and remove the record
- No record with this alias: message `no assets deployed from <alias>`, then the summary line, exit 0

### list
- One row per record: coding agent, kind, name, alias, `on` or `off`, short commit, flags `changed`, `missing`
- No records for the target: `no assets deployed`, then the summary line
- A record that cannot be checked (unknown alias, fetch of its pinned commit fails): row with flag `unknown`, plus a warning; not an error

### set-asset
Materializes (`on`) or dematerializes (`off`) records of one kind in a target.
- `<kind>`: `agent` | `skill`; only records of this kind are shown, matched, or changed
- Mode: no `<on|off>` = interactive mode; `<on|off>` with one or more patterns = script mode; `<on|off>` without a pattern: usage error, exit 2
- Unit: asset name; records with the same kind and name in more than one coding agent folder change together
- No record of the kind in the target: message `no <kind> assets deployed`, then the summary line, exit 0
#### Pattern
- Matches the whole asset name; `*` = any characters, including none; `?` = exactly one character; no other wildcard
- The pattern is lowercased before the match (names are lowercase)
- More than one pattern: union of the matches
- A pattern that matches no record of the kind: error, counted
- Shells such as bash expand unquoted patterns against local files; user docs must tell users to quote them
#### Turn on
- Inactive record: target location exists: error (untracked file conflict), unless `--force`; else write files at the pinned commit; set `active = true`
- Active record: `already on`, no change
#### Turn off
- Active record: changed: error, unless `--force`; else delete the files; set `active = false`
- Inactive record: `already off`, no change
#### Interactive mode
- Needs a terminal on stdin and stdout (`std::io::IsTerminal`); else usage error, exit 2; the message shows the script form
- Multi-select list (`dialoguer::MultiSelect`), one row per name, sorted by name; label: name, alias, flags `changed`, `missing`
- Checked = on; initial check = on when all records of the name are active
- Confirm: the plan is the rows whose check the user changed; checked row: turn on each inactive record; unchecked row: turn off each active record; same rules, errors, and `--force` as script mode
- Cancel (Esc or `q`): no change; prints `cancelled`, then the summary line; exit 0
- The list sets a state; it does not toggle

### update
For each record; new commit = `repos[].commit` of its alias (no fetch; `repo fetch` and `repo set-ref` move sources):
- Same commit: skip
- Asset still in the new scan with a tag for the record coding agent:
  - Active: changed: error, unless `--force`; else delete the old files, write the new files; set `commit` and `path`
  - Inactive: set `commit` and `path` only
- Asset gone or no longer tagged for the record coding agent:
  - Active and changed: error, unless `--force`
  - Else: delete the files if active; remove the record; print a warning
- New assets: for each alias with a record in the target, valid assets in the scan of its current commit, tagged for a coding agent present in the target, with no record of that (coding agent, kind, name); not added; once per alias before the summary: `new assets in <alias>: run cadep deploy <alias> <target>`

## Writes
- Agent: write a temp file in the destination directory, then rename over the target
- Skill: write the full tree to a temp directory `.<name>.cadep-tmp` in the skill location, then remove the old directory and rename the temp directory
- Config: save after each successful asset operation, so an interrupted run keeps records that match the disk

## Exit Codes
- `0`: no errors (warnings, `nothing to deploy`, and a cancelled interactive list allowed)
- `1`: at least one error
- `2`: usage error (from `clap`, or from `set-asset` argument rules), interactive mode without a terminal

## Testability Requirements
- All network access goes through `git`; tests use local bare repos as sources (local path URLs)
- `CADEP_CONFIG_DIR` and `CADEP_CACHE_DIR` isolate each test from user state
- Home refusal must be testable without the real home directory
- The interactive plan (current states and user checks to actions) is a pure function, testable without a terminal

## Out of Scope
- User-level (global) deployment
- Coding agents other than `claude-code`
- macOS
- Conversion of agent formats
- Color output; interactive pickers other than the `set-asset` list
- Alias rename; selection at deploy time
- File locks and concurrent runs