# Project Overview & AI Instructions

## Project Brief
CLI `cadep` that deploys coding agent assets (agents, skills) from git sources into target repositories, and tracks them.
Flow: register a source (alias) → deploy its assets into a target → turn assets on/off, update or undeploy them.
Concepts in `.agent-files/bootstrap/intent.md`, tech decisions in `.agent-files/bootstrap/spec.md`, implementation plan in `.agent-files/bootstrap/plan.md`.

## Core Technologies
Rust 2024 (latest stable, pinned with `rust-version`), one executable, synchronous code only, no async runtime.
Rust crates: `clap` (derive), `serde` + `serde_json`, `anyhow`, `dirs`, `dialoguer` (`MultiSelect` only); dev only: `tempfile`.
Runtime dependency: `git` CLI on `PATH`; no HTTP, TLS, archive or YAML crates.
Coding agents: Claude Code only (`claude-code`). Platforms: Windows and Linux.

## Layers
- Config — central `cadep.json` at user level: sources (alias, URL, ref, commit) and targets with their records
- Source access — bare repo cache per source; fetch, list and read blobs only through the `git` CLI
- Discovery — finds skills and agent candidates in one commit, validates frontmatter, tags assets per coding agent; result in the scan cache
- Coding agent profiles — static table: coding agent folder, agent and skill locations, agent check, reload hint
- Target operations — deploy, undeploy, list, set-asset, update; change detection, path safety, atomic writes
- CLI — `clap` commands, header, output rows, summary and exit codes
- `.agent-files/bootstrap` — intent, spec, plan

## Architecture
`cadep` runs as one synchronous process; `git` does all network access and authentication:
- Register — `repo add` creates the source cache, fetches and scans; on failure the config does not change
- Fetch — `repo fetch` moves `repos[].commit`; targets change only with `update`
- Deploy — writes the assets tagged for each coding agent present in the target, at the pinned commit; one record per asset
- Toggle — `set-asset` turns records on (write files) or off (delete files); script mode with patterns or interactive multi-select
- Conflicts — changed files and untracked files block an operation unless `--force`; path safety, home refusal and a missing coding agent folder are never overridden
- State — metadata is central, never in the target; `cadep` never changes git state of a target; JSON writes are temp file + rename; config saved after each asset operation
- Exit codes — `0` no errors, `1` at least one error, `2` usage error

## Maturity
- The system is currently under development
- Backward compatibility is not required when changing existing features

## Memory
The development documents are in the `memory-bank/` — they primarily focus on specific feature implementation details

## Output
- Code: match the architectural and stylistic conventions of the existing codebase
- Language: use English for all generated artifacts and symbols by default. Content in another language is allowed only in user-facing strings, messages, and labels when the application has a single localization
- Quality: production-grade — every line will be reviewed
- Markdown: compact, no linting compliance, formatting identical to this file

## Generated Prompts
- Lowercase sentence starts; capitals aren't required at the beginning of a sentence or after a period
- Drop the trailing period when a line break already ends the sentence
- Keep blank lines only where they carry meaning (separating distinct blocks); no filler blank lines
- Favor the tightest clear phrasing; cut redundancy
- Leave already-tight prose alone — don't rewrite what already meets these points

### TypeScript Code Standards
- Avoid `any`; use `unknown` for uncertain types and narrow before use
- Do not use non-null assertion (`!`); handle `null`/`undefined` explicitly
- Avoid `object`/`{}`/`Record<string, any>`; use specific interfaces or type aliases
- Avoid wide unions; use discriminated unions with `type`/`kind` for explicit handling
- Avoid `as` casting; use type guards (`is`) for safe narrowing

### Rust Code Standards
- Avoid `.unwrap()` and `.expect()`; handle errors explicitly using Result and Option with proper propagation (?)
- Never use unsafe unless strictly necessary; isolate it, document its safety invariants, and justify why safe Rust is insufficient
- Avoid clone() and unnecessary allocations; prefer borrowing (`&T`, `&mut T`), references, and zero-cost abstractions
- Avoid `unwrap`-driven control flow and panics; design APIs around explicit error handling with custom error types (`thiserror` / `anyhow` where appropriate)
- Never suppress compiler warnings or use broad lint allowances; enforce idiomatic Rust with `clippy`, `rustfmt`, and strict compiler lints (`#![deny(warnings)`] where appropriate)

## Operational Rules
- For complex requests, start by reading file `memory-bank/architecture.md` before analyzing any code
- If you're Claude Code, you may have specialized subagents available for many use cases — check `.claude/agents/` and delegate to a matching one when appropriate; otherwise, handle the work directly
- Ignore files in `.agent-files/` — NEVER read or modify without an explicit request
- Read files in `memory-bank/` only when required by the current task; scan filenames first and read file contents only if they are relevant to the task
- Review/audit/report requests end at the report; fixing findings needs its own separate request — authorization never carries across turns
- NEVER update `AGENTS.md` without an explicit request
- NEVER modify files in `memory-bank/` without an explicit request
- NEVER initiate any codebase modifications without an explicit request
- NEVER commit changes to Git history without explicit authorization
- NEVER mention commit state (whether changes are committed, uncommitted, or pushed) unless I ask

## Guardrails
Where a request conflicts with a guardrail, follow the guardrail and say why.
 
### Design & Scope — Code Minimally
- Simplicity Over Abstraction: Write the simplest solution that meets the requirements. Avoid speculative features, abstractions for single-use code, unrequested configurability, and error handling for impossible cases. If a construction could be materially shorter without losing correctness, rewrite it — ask whether a senior engineer would call it overcomplicated
- Surgical Scope: Every changed line should trace directly to the current task. Match the surrounding style even where you'd choose differently. Remove imports, variables, and comments that *your* changes made obsolete, but never modify, reformat, or delete code or comments orthogonal to the task. If you notice unrelated dead code, mention it — don't delete it
 
### Execution — Verify Against Goals
- Drive Toward Success Criteria: "fix the bug" → write a failing test that reproduces it, then make it pass