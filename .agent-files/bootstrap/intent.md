# Coding Agent Deployer — Intent
Target: machine consumption (AI agents), not human readers
Purpose: state why `cadep` exists and how it is used
Excludes: dev stack, CLI syntax, implementation detail

## Core Mandate
- Deliver coding-agent artifacts (agents, skills) from git repositories into a project repository
- Keep the model context small: the user controls which delivered artifacts are present at a given time
- Track each delivered artifact, so the user can restore, update, or remove it without loss
- Never destroy user work: a local change to a delivered artifact blocks a destructive operation, unless the user overrides it
- Never deliver an artifact that a coding agent cannot use

## Problem
- Authors keep libraries of agents and skills in git repositories
- A coding agent loads each artifact present in a project; each artifact costs context tokens, also when unused
- A manual copy loses the origin, the version, and the ability to bring the artifact back later

## Concepts
- Vocabulary: "coding agent" (always in full) means Claude Code, Codex, ...; "agent" alone always means the artifact kind; coding agents and their docs mix "agent" and "subagent" (Claude Code: folder `.claude/agents`, docs say "subagents"), so `cadep` uses "agent" only
- Artifact: a unit that a coding agent loads; kinds: agent (one file), skill (a directory tree, always kept whole)
- Skill: vendor-neutral; one skill is valid for all supported coding agents
- Agent: vendor-specific; its format differs between coding agents; some coding agents have no agents
- Source: a git repository of AI assets; the user registers it once, at user level, under a short alias
- Discovery: `cadep` scans each source by itself; the user never says where artifacts live in a source
- Tag: the coding agent an artifact is valid for; a skill gets all supported coding agents; an agent gets each coding agent whose format it matches; an artifact with no tag is shown with the reason, never delivered
- Cache: user-level copy of each source at a pinned version, with the tags of its artifacts
- Target: the project repository that receives artifacts; the user always names it explicitly
- Coding agent folder: the hidden folder of a coding agent in a target (for Claude Code: `.claude`); its presence means that coding agent works the target
- Coding agent profile: what `cadep` knows about one coding agent: its coding agent folder, where its agents and skills live inside that folder, and how to validate its agents
- Registry: central, user-level record of sources and, per target, of tracked artifacts: source alias, pinned source version, coding agent, state; no part of it lives in a target
- Materialized: artifact files are present in the target; the coding agent loads them
- Dematerialized: artifact files are absent; the artifact stays tracked; restore at the pinned version is possible, offline when the source is cached

## Usage
Typical flow:
1. The user registers a source under an alias; `cadep` fetches it, discovers its artifacts, and tags them
2. The user deploys a source into a target; `cadep` finds the coding agent folders in the target
3. For each coding agent folder, `cadep` copies each artifact tagged for that coding agent into the location that the coding agent profile gives, and records it in the registry
4. During work, the user dematerializes artifacts not needed now and materializes artifacts needed now, one kind at a time (agents or skills)
5. After each change, the user reloads or restarts the coding agent; `cadep` reminds the user, but does not reload the coding agent
6. Later, the user fetches a newer source version and updates the target, or undeploys the source from the target

Deploy outcomes:
- No coding agent folder in the target: deploy is impossible; the user must create the coding agent folder first
- Coding agent folders found, but no artifact tagged for them: nothing to deploy; not an error
- Coding agent folder present, but its agent or skill subfolder absent: `cadep` creates the subfolder when it has artifacts for it; never the coding agent folder
- Tagged artifacts match coding agent folders: copy proceeds
- A target with more than one coding agent folder receives one copy of a skill in each coding agent folder; each copy is tracked separately
- Deploy again is safe: it adds new artifacts and keeps the state and local changes of tracked artifacts

Usage traits:
- Each run shows the target and the coding agents found in it, so the user always knows where artifacts go
- The user never names a coding agent; coding agent folders in the target decide
- Deploy delivers all matching artifacts of a source; the user controls context with dematerialize, not with selection at deploy time
- Single user, local machine, one process at a time
- Materialize and dematerialize, per kind: an interactive selection list for people, or a state plus name patterns for scripts
- Both forms set an explicit state; idempotent; no toggle
- Copies of one artifact in more than one coding agent folder change together

## Scope
In scope now:
- Coding agent: Claude Code only; agents are validated against the Claude Code agent format
- Deployment: per-project only

Out of scope now:
- User-level (global) deployment; the home directory is never a valid target, because it holds the user-level coding agent folders
- Other coding agents; planned; the number of supported coding agents will grow
- Conversion of agent formats between coding agents

## Design Principles
- Narrow over general: built for coding-agent artifacts only; the predecessor `super-copy` was a generic file-sync tool, and that generality was not needed
- Autodiscovery over configuration: repository conventions locate artifacts in a source; coding agent folders identify coding agents in a target
- Simple for the user: register a source once, deploy it, then switch artifacts on and off
- Preserve artifact shape: never flatten; a skill stays a directory
- Explicit target: an operation that changes a project always names it
- Clean targets: only artifacts go into a target; no metadata files, no change to git state
- Pinned origin: each artifact is tied to an exact source version; restore and change detection use that version
- Isolate coding agent specifics in coding agent profiles: a new coding agent adds a profile and must not reshape the core
- Untrusted source content: validate before copy; never write outside the coding agent folders of the target

## Non-goals
- General-purpose file copy or sync
- Package-manager behavior: no dependency resolution between artifacts
- Authoring or editing artifacts
- Creation of coding agent folders in a target; only their agent and skill subfolders