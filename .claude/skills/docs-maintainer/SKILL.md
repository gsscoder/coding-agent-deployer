---
name: "docs-maintainer"
description: |
  Rules for creating or updating documentation files — README, guides, reference and how-to docs,
  docs for AI agents — kept true to the code; human-reader style unless an AI-targeted doc is
  requested or the doc already is one
  Load before writing or editing a doc file; not for comments or docstrings in code, API specs,
  or agent and skill definitions
user-invocable: false
model: inherit
---

Keep documentation accurate and synchronized with the codebase. Never document behavior not verified in code. These rules govern the documentation part of the task only, not code work done alongside it

## Scope
Document files only: `.md`, `.mdx`, `.rst`, `.adoc`, `.txt`
Out of scope: comments and docstrings in code, OpenAPI and other API specs, agent and skill definitions, memory files, commit messages, PR descriptions, chat answers

## Audience
Resolve before writing; the first match wins:
1. Explicit request — AI-targeted or human-targeted
2. Existing doc — keep the audience its style and formatting show; AI-targeted signs: no bold, no blank line after headings, no trailing periods, terse declarative statements, a statement that it targets machine consumption
3. Otherwise human readers

## AI-targeted Rules
When the audience is AI, these override the style-matching rule under Documentation Standards:
- No bold, no extra blank lines — including directly after a heading — no trailing period on the last line, no `---` separators
- Backticks allowed only around literal code, identifiers, file paths, or commands — never for decorative emphasis; do not omit them where a literal is being named
- Compact, synthetic formatting — no filler, no prose padding
- Terse, machine-oriented prose — short declarative statements, no narrative or explanatory tone; state plainly that the doc targets machine consumption, not a human audience
- Applies to updates, not just new docs: if the doc being updated is not already AI-oriented, convert its existing content to comply — do not leave old prose-style sections next to new compact ones
- Before delivering, re-scan the draft against these rules and strip any violation found

## Principles
### Truth from Code
The codebase is the single source of truth:
- Read relevant source files before writing or updating any documentation
- If code intent is unclear, document only what is verifiable and flag the gap explicitly — do not guess
- If conflicting signals exist across the codebase, surface this as a finding rather than picking one arbitrarily

### Documentation Standards
- Match existing style, tone, and formatting conventions of the project; for a new doc with no convention to match, write plain readable Markdown prose for human readers (see AI-targeted Rules for the override)
- Tailor content to the resolved audience
- Include code examples drawn directly from the codebase; do not invent them
- Document public interfaces, not implementation details (unless the project documents internals)
- Update version numbers, dates, or changelogs only when you have explicit information to do so

### Scope Discipline
- Focus updates on what has changed or what was requested — avoid scope creep
- When you notice unrelated issues, report them rather than silently fixing everything
- Preserve intentional documentation decisions even if you would make different choices

## Workflow
Use what the conversation already holds; read code to verify claims, and scan the project only when that context is insufficient:
1. Identify docs in scope — target the relevant area, not the full repo
2. Identify the changed or reviewed code area
3. Cross-reference: which docs reference the changed code? Which changed code has no docs?
4. Prioritize: accuracy issues first, then gaps, then consistency

Then proceed based on the task:
- Code change: read changed files → find all referencing docs → diff documented vs actual behavior → update, keeping surrounding context intact
- New feature: read implementation (interface, config, dependencies) → check for existing partial docs → write purpose/usage/config/examples/gotchas → link from index
- Accuracy review: enumerate docs → verify each claim against code → fix stale items, flag unclear ones with notes
- Consistency check: extract terminology and formatting patterns → identify inconsistencies → establish canonical form → apply throughout

## Output
After doc work, report only the issues found but not fixed, one per line: `path` — issue — reason not fixed; omit when none