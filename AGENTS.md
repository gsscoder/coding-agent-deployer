# Project Overview & AI Instructions

## Project Brief
CLI `cadep` that deploys coding agent assets (agents, skills) from git sources into target repositories, and tracks them.
Flow: register a source (alias) → deploy its assets into a target → turn assets on/off, update or undeploy them.

## Core Technologies
Rust 2024 (latest stable, minimum version set with `rust-version`), one executable, synchronous code only, no async runtime.
Rust crates: `clap` (derive), `serde` + `serde_json`, `anyhow`, `dirs`, `dialoguer` (`MultiSelect` only); dev only: `tempfile`, `portable-pty`.
Runtime dependency: `git` CLI on `PATH`; no HTTP, TLS, archive or YAML crates.
Coding agents: Claude Code (`claude-code`) and Grok Build (`grok-build`). Platforms: Windows and Linux.

## Layers
- Config — registered sources, targets and their records, at user level
- Source access — local cache per source, read only through the `git` CLI
- Discovery — finds, validates and classifies the assets of a source
- Coding agent profiles — everything that is specific to one coding agent
- Target core — safe file access in a target, change detection, conflicts, report
- Commands — the logic of each `cadep` command
- CLI — arguments and dispatch

## Architecture
`cadep` runs as one synchronous process; `git` does all network access and authentication:
- Register — `repo add` caches a source, scans it and adds it to the config
- Fetch — `deploy` and `update` always fetch their sources at the registered ref; deployed assets move to a new commit only with `update`
- Deploy — writes each asset into the coding agent folder that accepts it; an undecided choice stops the command, `--agent` decides; one record per asset and coding agent
- Toggle — `set-asset` turns records on (write files) or off (delete files), by pattern or interactively, for all or selected coding agents
- Conflicts — user changes and untracked files are never lost without `--force`; safety checks have no override
- State — metadata is central, never in the target; `cadep` never changes git state of a target
- Exit codes — `0` no errors, `1` at least one error, `2` usage error

## Maturity
- The system is currently under development
- Backward compatibility is not required when changing existing features

## Memory
The development documents are in the `memory-bank/`: architecture and specific feature implementation details

## Output
- Code: match the architectural and stylistic conventions of the existing codebase
- Language: use English for all generated artifacts and symbols by default. Content in another language is allowed only in user-facing strings, messages, and labels when the application has a single localization
- Quality: production-grade — every line will be reviewed
- Markdown: compact, no linting compliance, formatting identical to this file

## Generated Prompts
Applies to AI-targeted text: subagent prompts, skills, `memory-bank/` and this file
- Lowercase sentence starts; capitals aren't required at the beginning of a sentence or after a period
- Drop the trailing period when a line break already ends the sentence
- Keep blank lines only where they carry meaning (separating distinct blocks); no filler blank lines
- Favor the tightest clear phrasing; cut redundancy
- Leave already-tight prose alone — don't rewrite what already meets these points

## Rust Code Standards
- Avoid `.unwrap()`, `.expect()` and panics outside tests; return `Result`/`Option`, propagate errors with `?`, and add context with `anyhow`
- Never use `unsafe` unless strictly necessary; isolate it, document its safety invariants, and justify why safe Rust is insufficient
- Avoid `clone()` and unnecessary allocations; prefer borrowing (`&T`, `&mut T`), references, and zero-cost abstractions
- Never suppress compiler warnings or use broad lint allowances; enforce idiomatic Rust with `clippy`, `rustfmt`, and strict lints in the `Cargo.toml` `[lints]` table, never `#![deny(warnings)]` in code

## Verification
- `cargo fmt --check`, `cargo clippy --all-targets -- -D warnings`, `cargo test`
- `cargo test -- --ignored` runs the smoke tests in `tests/smoke/`: network source and terminal runs (`portable-pty`)
- `tests/run-tests-wsl.ps1` runs the tests on Linux (WSL) from Windows

## Operational Rules
- NEVER touch files in `.agent-files/`: do not read, search or edit them; ignore them fully: do not mention them, report them as outdated, or ask about updates to them; exclude them from `grep -r` (`--exclude-dir=.agent-files`) and `git grep` (`-- ':!.agent-files'`)
- Always load a skill that matches the task, whatever its size
- For complex requests, start by reading file `memory-bank/architecture.md` before analyzing any code
- Read files in `memory-bank` only when required by the current task; scan filenames first and read file contents only if they are relevant to the task
- If a code change makes a `memory-bank/` file outdated, you may update that file to match the code; keep its AI-oriented style
- If a code change makes `Project Brief`, `Core Technologies`, `Layers` or `Architecture` in this file outdated, you may update those sections to match the code; NEVER change any other part of this file
- Review/audit/report requests end at the report; fixing findings needs its own separate request — authorization never carries across turns
- NEVER commit changes to Git history without explicit authorization; do not suggest committing changes
- NEVER mention commit state (whether changes are committed, uncommitted, or pushed) unless I ask

## Delegation
Work directly by default; use a subagent only for:
- broad multi-file searches where only the conclusion matters
- independent parallel workstreams
- independent review of your own output
If I explicitly ask for a subagent or for direct work, do what I ask, even if it contradicts these rules