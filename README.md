# Coding Agent Deployer

![version](https://img.shields.io/badge/version-1.0.0--alpha.4-blue)
[![AI: no slop](https://img.shields.io/badge/AI-no_slop-brightgreen)](#ai--no-slop)

**Coding Agent Deployer** copies coding agent assets (agents and skills) from git repositories or local folders into your projects, and keeps track of them.
Each asset costs context tokens when the coding agent loads it, also when you do not use it. With `cadep` you turn assets on and off per project, and you can always restore or update them from their source.

![Terminal demo: cadep registers a source, deploys its assets, turns some off, updates them and lists them](docs/demo.gif)

## Requirements

- `git` on your `PATH`; `cadep` uses it for all network access and authentication, and to store a copy of a local folder source
- A recent stable Rust toolchain to build (see `rust-version` in `Cargo.toml`)
- Windows or Linux

## Build

Run these from the repository root:

```
cargo build --release    # binary: target/release/cadep (cadep.exe on Windows)
cargo test               # unit and integration tests; they need git on your PATH
cargo test --release --test cli -- --ignored    # smoke tests: need network and a terminal API
cargo clippy --all-targets -- -D warnings
cargo fmt --check
```

The tests use temporary directories and, except for the smoke tests, local git repositories. They do not touch your real config or cache. The smoke tests use a public GitHub repository and a pseudo-terminal. Run them before a release.

On a Windows machine, you can also run the tests on Linux in WSL. The script needs a WSL distribution with Rust installed (rustup). It uses `Ubuntu-22.04` by default and keeps its build files in `~/cadep-target`. Extra arguments go to `cargo test`. On other operating systems, the script stops with an error.

```
./tests/run-tests-wsl.ps1                      # all tests
./tests/run-tests-wsl.ps1 target_key           # only tests that match a name
./tests/run-tests-wsl.ps1 -Distro Debian       # other WSL distribution
./tests/run-tests-wsl.ps1 --release --test cli '--' --ignored    # smoke tests
```

## Install

`cargo install` builds `cadep` and copies it to `~/.cargo/bin`, so you can run `cadep` from any directory:

```
cargo install --path .
```

## Typical flow


```
# 1. register a source under an alias (owner/repo means https://github.com/owner/repo.git;
#    a local folder also works, see "Local folder sources")
cadep repo add cc-agents owner/repo

# 2. deploy all its assets into a project (the project must have a .claude or .grok folder;
#    when it has both, add --agent claude-code or --agent grok-build, see "Skill classes")
cadep deploy cc-agents .
cadep show .

#    or deploy only the assets whose names match, also from a source that is not registered yet
#    (cadep registers it under the last part of the URL: here the alias is more-agents)
cadep deploy owner/more-agents . 'review-*' 'bug-hunter'

# 3. turn assets off and on during work
cadep set-asset skill . off '*'
cadep set-asset skill . on 'review-*'
cadep set-asset agent .              # interactive list

# 4. fetch the sources of the project and move it to their newest commits
#    (also writes missing files of assets that are on again)
cadep update .

# 5. remove all assets of the source from the project
cadep undeploy cc-agents .
```

`cadep` never creates the `.claude` or `.grok` folder. Create it first. `cadep` creates the `agents` and `skills` folders in it when it needs them.
After each change, reload or restart the coding agent. `cadep` prints a reminder.

`deploy` accepts an alias, a URL, `owner/repo`, or a local path:

- The URL of a registered source uses its alias, also when you add or remove a trailing `/` or `.git`
- A name that looks like an alias but is not registered is an error (`unknown alias`)
- Any other source is registered under the last part of its URL, without `.git`, in lowercase. `cadep` saves it only when the deploy writes at least one asset, and then prints the same `added ...` line as `repo add`
- When that name is not a valid alias, or another URL already uses it, `cadep` stops and asks you to run `cadep repo add <alias> <url>` with an alias of your choice
- A local path must be a directory. `cadep` registers it as a local folder source (see "Local folder sources")

## Sample usage

This example uses the public source [claude-coding-agents](https://github.com/gsscoder/claude-coding-agents). It has agents (`bug-hunter`, `task-builder`, `test-builder`, ...) and skills (`code-engineer`, `dotnet-preflight`, `react-preflight`, ...).

```
cd /path/to/my/repo
mkdir -p .claude                  # only if the project has no .claude folder yet

# register the source and look at what it has
cadep repo add cc-agents https://github.com/gsscoder/claude-coding-agents
cadep repo show cc-agents

# deploy all assets into the current project, then show them
cadep deploy cc-agents .
cadep show .

# keep only the skills and agents that this project needs
cadep set-asset skill . off 'dotnet-*' 'react-preflight'
cadep set-asset agent . off '*'
cadep set-asset agent . on 'bug-hunter' 'test-*'
cadep show .

# change the agents in an interactive list (Space checks, Enter confirms, Esc cancels)
cadep set-asset agent .

# later: fetch the source and move the project to its newest commit
cadep update .

# remove all assets of the source from the project
cadep undeploy cc-agents .
```

## Commands

`<target>` is the project directory; `.` is the current directory. Each target command first prints a header with the target and the coding agents found in it, and ends with a summary line. Data rows are aligned in columns (and colored) on a terminal; when you pipe or redirect them, tabs separate the columns.

| Command | What it does |
|---|---|
| `cadep repo add <alias> <url> [--ref <ref>]` | Register a source, fetch it, and scan it. `<url>` is a URL, `owner/repo`, or a local folder. Without `--ref`, `cadep` uses the remote HEAD. A local folder has no ref: `--ref` is an error. A URL that is already registered is an error |
| `cadep repo list` | List the registered sources: alias, URL or folder path, ref (`-` for a local folder), commit, skill count and agent count per coding agent |
| `cadep repo show <alias>` | List the assets of a source: kind, name, class of a skill (see "Skill classes") or coding agents of an agent file, path. Invalid assets show `invalid` and the reason |
| `cadep repo set-ref <alias> <ref>` | Change the ref of a source, fetch it, and scan it. `HEAD` means the remote HEAD. Use it to pin a tag or a commit SHA. Projects do not change until you run `update`. Not for a local folder |
| `cadep repo rename <alias> <new-alias>` | Change the alias of a source. Deployed assets stay and are tracked under the new alias, and the old alias becomes free. `<new-alias>` must be a valid alias that is not in use. `cadep` does not fetch the source and does not access any project, so the command also works offline |
| `cadep repo remove <alias> [--undeploy [--force]]` | Unregister a source and delete its cache, unless another alias uses that cache. Without `--undeploy`, refused while a project still has its assets: `cadep` lists these projects and shows the command to run. With `--undeploy`, first removes the assets of the source from all these projects. It checks all of them before the first delete, so one changed file blocks the whole command. It also blocks when `cadep` cannot check for local changes, for example when the source folder or repository is gone and the cache does not have the deployed commit. `cadep` shows a `cadep undeploy <alias> <target> --force` command for each such project. To discard the changes, or to delete the files without the check, in all projects at once, add `--force`; `cadep` also shows this command when `--force` overrides every failure. It does not override path safety checks. A project directory that no longer exists does not block the command; `cadep` stops tracking its assets |
| `cadep deploy <source> <target> [[<kind>:][<folder>/...]<name>...] [--agent <id>]... [--force] [--replace]` | Fetch the source and copy its assets into the target: all of them, or only the assets that match the patterns. A `<kind>:` prefix (`agent:` or `skill:`) limits a pattern to one kind. A folder part limits a pattern to source folders (see "Folder patterns"). `--agent` selects the coding agent (`claude-code` or `grok-build`) and can occur more than once (see "Skill classes"). `<source>` is an alias, or a URL or path that `cadep` registers on first use. A local folder is refused when it is the target, holds the target, or is inside a coding agent folder of the target. Run it again to add new assets; tracked assets do not change. An asset with the same name from another source is an error; `--replace` takes it over. Prints one row per written asset: action (`written`, or `replaced` for an asset that `--replace` takes over), coding agent, kind, name, alias. Skipped assets and errors get no row |
| `cadep undeploy <alias> <target> [--force]` | Delete the files of the source from the target and stop tracking them. Works also when the target directory no longer exists. When `cadep` cannot check an asset for local changes (for example, the source is gone and the cache does not have the deployed commit), it does not delete that asset without `--force`. With `--force`, it deletes the files without this check |
| `cadep show <target>` | List the tracked assets, sorted by coding agent, kind, and name: kind, name, alias, `on`/`off`, commit, flags `changed`, `missing`, or `unknown` when `cadep` cannot check the files (with a warning). On a terminal, the coding agent is a heading above its assets; when you pipe or redirect the rows, it is the first column |
| `cadep set-asset <kind> <target> [--agent <id>]... [--force]` | Pick the assets of one kind (`agent` or `skill`) in an interactive list. The list shows one coding agent: `--agent` is necessary only when more than one has assets of the kind (see "Interactive mode") |
| `cadep set-asset <kind> <target> <on\|off> <pattern>... [--agent <id>]... [--force]` | Turn on or off the assets of one kind whose names match the patterns. Without `--agent`, it changes the copies of all coding agents. `--agent` limits the change to one coding agent and can occur more than once. It is an error when one of the selected coding agents has no assets of the kind |
| `cadep update <target> [--force] [--allow-mismatch]` | Fetch each source that has tracked assets in the target, once per run, and move those assets to the fetched commit. Prints one row per source (the alias with the old and new short commit, or `up to date`), then one row per changed asset (`written`, `repinned`, `removed`, `restored`, or `overwritten`). `update` also checks the files of each asset that is on and whose commit did not move: it writes missing files again (`restored`). When you changed files, also when others are missing, it prints a warning and skips the asset; the exit code stays 0. With `--force`, it writes the asset again (`overwritten`). Assets that are off, or whose coding agent folder is deleted, are not checked. When the commit of an asset that is on moved and its coding agent folder is deleted, `update` prints a warning, does not change that asset, and continues with the others. When the commit of an asset that is on moved, or the asset is gone, and you changed its files, it is an error (exit code 1) unless you use `--force`. When the new version of a skill has fields that its coding agent does not accept, it is an error unless you use `--allow-mismatch` (see "Skill classes"). When the fetch of a source fails, each of its assets is an error and the other sources continue. Assets that are gone from the source, or invalid in it, are removed, with a warning. New assets in the source are reported, not added. When your first `deploy` of the source into the project used patterns, only new assets that match the patterns of your deploys are reported (see "Patterns") |

`--force` overrides only these conflicts:

- Changed file: you edited a deployed file. `--force` discards your changes
- Untracked file: a file that `cadep` does not track is already at the location. `--force` overwrites it
- No change check: `undeploy` or `repo remove --undeploy` cannot read the source, so it cannot check for local changes. `--force` deletes the files without this check

`--force` never overrides path safety checks, the refusal of your home directory, or a missing coding agent folder. It also never accepts a skill with fields that the coding agent does not accept: use `deploy --agent` or `update --allow-mismatch` (see "Skill classes").
`deploy --replace` takes over the assets with the same kind and name that are deployed from another source, in all coding agent folders: `cadep` writes the copy of the new source, removes the old copies from the other folders, and prints a warning for each replaced asset. When a new copy cannot be written, the old copies in the other folders stay. For an old copy in a folder that is no longer in the project, only its record is removed. Without `--replace`, also with `--force`, the deploy stops with an error for that asset. When you edited an old copy, `--replace` also needs `--force`. Use patterns to replace only some assets: `cadep deploy <source> . 'name' --replace`.
There is no `--dry-run`. You can always restore deployed files from their source.

## Patterns

- A pattern matches the whole asset name: `review` matches only `review`, not `code-review`. In `deploy`, a pattern can also have a folder part (see "Folder patterns")
- `*` matches any characters, also none; `?` matches exactly one character
- More than one pattern: `cadep` uses all assets that match any of them
- A pattern that matches no asset is an error

`deploy` also takes patterns:

- A pattern can start with `agent:` or `skill:`. Then it matches only assets of that kind: `agent:*` matches all agents, `skill:*` matches all skills. The prefix is not case-sensitive
- A pattern without a prefix matches both kinds. When an agent and a skill have the same name, `deploy` copies both; use `skill:<name>` or `agent:<name>` to copy only one
- An unknown kind, such as `agents:*`, is a usage error (exit code 2)
- A pattern that matches no asset, or only invalid assets, is an error. `deploy` still copies the assets of the other patterns
- A pattern that matches only assets for a coding agent whose folder is not in the project stops `deploy` before any change
- `deploy` without patterns copies all assets of the source, and `update` then reports all new assets. A later `deploy` with patterns does not limit the report again while the project has assets of the source

Always put patterns in quotes. Shells such as bash expand `*` and `?` against the files in the current directory before `cadep` sees them:

```
cadep set-asset agent . off 'test-*' 'task-?'
cadep deploy <source> . 'agent:*' 'skill:review-*'
```

`set-asset` does not take the prefix; it has the `<kind>` argument. It also takes no folder part: its patterns match names only. When a project has an asset in both `.claude` and `.grok`, a pattern matches both copies. Use `--agent` to change only one:

```
cadep set-asset skill . off 'review' --agent grok-build    # the .claude copy does not change
```

When one folder is a link to the other, both have the same files. `off` with `--agent` is then an error, also with `--force`, if the asset stays on for the other coding agent. Without `--agent`, `off` applies to both.

### Folder patterns

A `deploy` pattern can select assets by their folder in the source. The syntax is:

```
[<kind>:][<folder>/...]<name>
```

- A pattern without `/` matches the name in all folders
- `<name>` matches the asset name. For an agent, this is the `name` in its frontmatter, not the file name
- The folder part matches the parent path of the asset. The parent of an agent is the directory of its `.md` file. The parent of a skill is the directory that contains the skill directory: for `skills/implement/x/SKILL.md`, it is `skills/implement`
- The match is on the end of the parent path, on full folder names: `implement/*` matches in `agents/implement` and in `skills/implement`; `plement/*` does not match them
- `*` and `?` stay in one folder or name. A `**` folder matches zero or more folders
- A `**` at the end of a pattern means all assets at any depth: `implement/**`
- The match is not case-sensitive, also for folder names
- A pattern with an empty part, such as `implement/`, `/x`, or `a//b`, matches nothing, so `deploy` reports an error

For an agent `x` in `agents/implement` and an agent `y` in `agents/implement/specialists`:

| Pattern | `x` | `y` |
|---|---|---|
| `implement/*` | yes | no |
| `implement/**` | yes | yes |
| `specialists/*` | no | yes |
| `agents/**/y` | no | yes |

```
cadep deploy <source> . 'implement/*'                   # agents and skills directly in an implement folder
cadep deploy <source> . 'agent:implement/**'            # agents in implement and in all folders below it
cadep deploy <source> . 'skill:skills/implement/*'      # skills directly in skills/implement
```

`update` uses the folder part too: when `cadep` stores the patterns of a `deploy` (see above), `update` reports only new assets that match them.

A folder part does not solve duplicate names: two assets of the same kind with the same name are both invalid, also when they are in different folders.

## Interactive mode

`cadep set-asset <kind> <target>` without `on` or `off` shows a list of the assets of one coding agent, with one row per asset. Each row shows the name, the alias, and the flags `changed`, `missing`, or `unknown`.

- When more than one coding agent has assets of the kind, select one with `--agent <id>`. Without it, `cadep` stops with an error that names them, and changes nothing
- A checked row is on
- Space checks or unchecks a row. Enter confirms. Esc or `q` cancels without changes
- `cadep` changes only the rows that you changed

Interactive mode needs a terminal. Without one, `cadep` stops with exit code 2 and shows the script form.

## Local folder sources

A source can be a local folder. It does not need a git repository. A source whose location is an absolute path is a local folder. `https://`, `ssh://`, `git@host:path`, and `file://` locations stay git sources.

```
cadep repo add my-assets /path/to/my-assets
cadep deploy my-assets .
```

- `cadep` reads the files in the folder, not the git history. Also when the folder is a git repository: uncommitted and untracked files count
- `cadep` skips symbolic links, every entry named `.git`, and directories with these names at any depth: `.git`, `node_modules`, `__pycache__`, `.venv`, `.tox`, `.mypy_cache`, `.pytest_cache`, `.gradle`, `.next`, `.idea`, `.vs`, `.vscode`
- Files are copied byte for byte, without line-ending conversion
- A file that `cadep` cannot read, or a file name that is not valid UTF-8, stops the scan with an error
- `cadep` never writes into the source folder. It keeps a copy in the source cache. The source cache must not be inside the folder; if it is, `cadep` stops with an error
- A local folder has no ref. `--ref` and `repo set-ref <alias> <ref>` fail, also for `HEAD`. `repo list` shows `-` as ref. To change the branch, run `git checkout` in the folder
- `cadep` reads the folder when you run `repo add`, `deploy`, or `update`. Later changes in the folder reach your projects with `cadep update <target>`
- `update` prints `up to date` for the source when the contents of the folder did not change
- If the cache is deleted, `cadep` reads the folder again. When the folder did not change, work continues. When it changed, `cadep` stops with an error; run `cadep update <target> --force`

## Where state lives

`cadep` writes no metadata into your projects and never runs git in them. All state is at user level:

| Item | Default path | Override |
|---|---|---|
| Config (sources and tracked assets) | `<home>/.config/.cadep/cadep.json` on all platforms | `CADEP_CONFIG_DIR` replaces `<home>/.config/.cadep` |
| Source cache (bare git repos) | `<cache>/cadep/repos/<key>.git` | `CADEP_CACHE_DIR` replaces `<cache>/cadep` |
| Scan cache | `<cache>/cadep/repos/<key>.scan.json` | `CADEP_CACHE_DIR` |

- `<cache>` is the user cache directory: `%LOCALAPPDATA%` on Windows, `$XDG_CACHE_HOME` or `~/.cache` on Linux
- `<key>` is the source URL without credentials, with each character other than letters, digits, `.`, `_`, and `-` replaced by `_`, then `-` and a 16-digit hash of that URL
- `CADEP_HOME_DIR` replaces the home directory
- The overrides are for test isolation
- You can delete the cache; `cadep` builds it again. Do not delete the config: it is the only record of your tracked assets
- Only one `cadep` command works at a time. Other commands wait for the lock file `cadep.lock` next to the config

## Supported coding agents

`cadep` supports Claude Code (`claude-code`) and Grok Build (`grok-build`). A project uses Claude Code when it has a `.claude` folder, and Grok Build when it has a `.grok` folder. When it has both, the class of each skill selects the folder, or you select it with `--agent` (see "Skill classes").
- Agents go to `.claude/agents/<name>.md` and `.grok/agents/<name>.md`
- Skills go to `.claude/skills/<name>/` and `.grok/skills/<name>/`

`cadep` copies the files without changes, also when their frontmatter has fields that only one coding agent accepts.

When a run changes files, `cadep` prints a reminder at the end, for example for Claude Code:

```
Run /reload-plugins or restart Claude Code to load the changes
```

Your home directory is never a valid target, because it holds your user-level `.claude` and `.grok` folders.

## Skill classes

A coding agent can ignore a field in the `SKILL.md` frontmatter that it does not know. The skill then loads, but loses behavior. For this reason, `cadep` gives each valid skill a class from its frontmatter fields:

| Class | Condition | Example |
|---|---|---|
| `claude-code` | Only Claude Code accepts all fields | `context`, `hooks` |
| `grok-build` | Only Grok Build accepts all fields | `when-to-use`, `origin` |
| `shared` | Both accept all fields | Only `name` and `description` |
| `mixed` | All fields are known, but no coding agent accepts all of them | `context` and `when-to-use` |
| `unknown` | No coding agent accepts at least one of the fields | `foo` |

"Accepts" means that the coding agent recognizes the field: Grok Build reads `model` and `effort`, but does not apply them.
`cadep` reads only top-level fields with a name of letters, digits, `_`, and `-`.

`deploy` without `--agent` writes a new asset only when one coding agent folder is clear:

- A skill goes to the one folder in the project whose coding agent accepts all its fields
- When the project has both folders, you must select the coding agent for `shared` skills and for agent files
- When no coding agent in the project accepts all fields of a skill, you must also select it. This is always the case for `mixed` and `unknown` skills
- When you must select for at least one asset, `deploy` lists these assets and stops with exit code 1. It writes nothing, also not the other assets
- An asset that you already deployed from the same source keeps its folders and is skipped. When none of these folders is in the project anymore, the rules above apply again
- When `update` reports new assets and the suggested `deploy` needs your selection, the command includes `--agent <id>`. Replace `<id>` with the coding agent

`deploy --agent <id>` writes all selected assets for that coding agent. It also accepts skills with fields that the coding agent does not accept, and prints a warning for each. The folder of the coding agent must exist. It applies to all selected assets, not only to the ones that `deploy` listed. Use patterns to limit the assets, or repeat `--agent` to write to both folders:

```
cadep deploy <source> . --agent claude-code
cadep deploy <source> . 'skill:review-*' --agent claude-code --agent grok-build
```

`update` stops for a skill when its new version has fields that its coding agent does not accept, also when the skill is off. The skill stays at its old commit, and the other assets continue. When the folder of that coding agent is not in the project, `update` skips the skill with a warning instead. `update --allow-mismatch` accepts these skills, with a warning. `cadep` remembers an accepted skill and does not ask again, until a later version has only accepted fields.

## How cadep finds assets in a source

You do not tell `cadep` where the assets are. It scans the source:

- Skill: a directory that contains `SKILL.md`. The skill is the full directory. A `SKILL.md` in a subdirectory of a skill is part of that skill. The `name` in the `SKILL.md` frontmatter must be the directory name, and `description` must not be empty
- Agent: a `.md` file below a directory named `agents`, at any depth, and not inside a skill. Its frontmatter must have `name` and a non-empty `description`
- Names use lowercase letters, digits, and single hyphens, with a maximum of 64 characters
- Names that Windows reserves (such as `con` or `com1`) are invalid on all platforms
- Two assets of the same kind with the same name are both invalid
- A skill is invalid when its one-line `description` is longer than 1024 characters
- A skill is invalid when a file path in it is not safe: a part named `.git`, a part with `\` or `:`, a Windows reserved name, a path that is not valid UTF-8, or two paths that differ only in letter case
- A `SKILL.md` at the root of the source is invalid, because it has no directory name
- Skills and agents below a directory whose name starts with `.` are ignored. Files inside a skill are not filtered by this rule
- Symbolic links and submodules are ignored

`cadep` never deploys an invalid asset. Use `cadep repo show <alias>` to see each invalid asset and the reason.

## AI — no slop

Built with AI assistance by an engineer with 25+ years of experience, using
[scoped agents](https://github.com/gsscoder/claude-coding-agents) and human review
of every change. If you find AI slop, open an issue: I treat it as a bug.

## License

MIT © [koder0x](https://github.com/gsscoder)
