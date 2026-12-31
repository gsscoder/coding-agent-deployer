use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use anyhow::{Context, Result, anyhow, bail};

use crate::agents::{PROFILES, describe_fields, matches_name_pattern};
use crate::git::{self, SnapshotGone};
use crate::pattern::matches_asset;
use crate::repo::{self, Layout};
use crate::report::{Report, error_line};
use crate::scan::skill_class;
use crate::state::{
    self, Asset, Config, Kind, Record, RepoEntry, Target, printable, quote, redact, sample, short,
};
use crate::target::{self, TargetDir, subject};

/// Line of each hint that suggests `--agent`
pub const AGENT_SCOPE: &str = "--agent applies to all selected assets; use patterns to limit them";

/// Hint of the registration errors of a new source
fn repo_add_hint() -> String {
    format!("run {}", sample("cadep repo add <alias> <url>"))
}

/// Flags of one deploy run
pub struct Options {
    /// Ids of the coding agents to deploy to, also when a skill is a mismatch; empty = by the
    /// class of each asset
    pub agents: Vec<String>,
    pub force: bool,
    /// Take over the assets with the same name deployed from another alias
    pub replace: bool,
}

/// `source`: alias, URL, `owner/repo`, or local path; `patterns`: empty = all assets
pub fn deploy(
    source: &str,
    target: &Path,
    patterns: &[String],
    options: &Options,
) -> Result<ExitCode> {
    let target = TargetDir::resolve(target)?;
    Ok(target.run(|report| deploy_assets(source, &target, patterns, options, report)))
}

fn deploy_assets(
    source: &str,
    target: &TargetDir,
    patterns: &[String],
    options: &Options,
    report: &mut Report,
) -> Result<()> {
    if target.coding_agents.is_empty() {
        return Err(target.missing_folder_error());
    }
    let chosen = chosen_agents(target, &options.agents)?;
    let config_path = state::config_path()?;
    let mut config = Config::load(&config_path)?;
    // a new source enters the config in memory only; the first save after a write persists it
    let mut added = None;
    let resolved = resolve_source(&config, source)?;
    let source_url = match &resolved {
        Source::Registered(index) => &config.repos[*index].url,
        Source::New { url, .. } => url,
    };
    check_folder_source(source_url, target)?;
    let (index, scan) = match resolved {
        Source::Registered(index) => {
            let repo = &mut config.repos[index];
            let scan = repo::fetch_scan(&repo.url, repo.git_ref.as_deref())?;
            repo.commit.clone_from(&scan.commit);
            (index, scan)
        }
        Source::New { alias, url } => {
            let scan = repo::fetch_scan(&url, None)?;
            added = Some(repo::added_message(&alias, &scan));
            config.repos.push(RepoEntry {
                alias,
                url,
                git_ref: None,
                commit: scan.commit.clone(),
            });
            (config.repos.len() - 1, scan)
        }
    };
    let RepoEntry { alias, url, .. } = &config.repos[index];
    let (alias, url) = (alias.clone(), url.clone());
    let selecting = selecting_patterns(target, &chosen, &scan.assets, patterns, report)?;
    let selected = |asset: &Asset| {
        patterns.is_empty()
            || selecting
                .iter()
                .any(|pattern| matches_asset(pattern, asset))
    };
    let present = present_agents(target);
    let records = target.records(&config);
    let routes: Vec<(&Asset, Route)> = scan
        .assets
        .iter()
        .filter(|asset| asset.invalid.is_none() && selected(asset))
        .map(|asset| {
            let recorded = recorded_agents(records, &alias, asset);
            (asset, route(asset, &present, &chosen, &recorded))
        })
        .collect();
    // before any change of the config or the target
    if report_undecided(&routes, report) {
        return Ok(());
    }
    // without `--agent`: the coding agents that accept an asset which stays in other folders
    let elsewhere: Vec<&str> = present
        .iter()
        .copied()
        .filter(|id| {
            chosen.is_empty()
                && routes.iter().any(|(asset, _)| {
                    asset.accepted_by(id) && !recorded_agents(records, &alias, asset).is_empty()
                })
        })
        .collect();
    let mut takeovers = if options.replace {
        check_takeovers(
            target,
            &config,
            &alias,
            &scan.commit,
            &routes,
            options.force,
            report,
        )
    } else {
        BTreeMap::new()
    };
    let entry = target.entry_mut(&mut config);
    let dropped = patterns.is_empty() && entry.picks.contains_key(&alias);
    // saved with the first written record, like the new source; a dropped pick of a registered
    // source is saved now, so that a run that writes nothing still drops it
    store_picks(entry, &alias, patterns, &selecting);
    if dropped && added.is_none() {
        config.save(&config_path)?;
    }
    let layout = repo::change_layout(repo::widest(
        scan.assets.iter().map(|asset| asset.name.as_str()),
    ));
    let mut skipped = 0usize;
    for id in if chosen.is_empty() { present } else { chosen } {
        let mut routed = routes
            .iter()
            .filter(|(_, route)| matches!(route, Route::To(ids) if ids.contains(&id)))
            .map(|(asset, _)| *asset)
            .peekable();
        if routed.peek().is_none() && patterns.is_empty() {
            eprintln!("nothing to deploy for {id}");
            if elsewhere.contains(&id) {
                eprintln!(
                    "hint: to copy the deployed assets there, add {}\n  {AGENT_SCOPE}",
                    sample(&format!("--agent {id}"))
                );
            }
        }
        for asset in routed {
            let takeover = takeovers.get(asset.path.as_str()).copied();
            if takeover == Some(Takeover::Conflict) {
                continue;
            }
            let record = new_record(id, asset, &alias, &scan.commit);
            let checked = check_deploy(target, &config, &record, options);
            let written = checked.and_then(|deploy| match deploy {
                Deploy::Skip => Ok(None),
                Deploy::Write { replaces } => {
                    target.materialize(&record, &url).map(|()| Some(replaces))
                }
            });
            let replaces = match written {
                Ok(Some(replaces)) => replaces,
                Ok(None) => {
                    report.skipped();
                    skipped += 1;
                    continue;
                }
                Err(e) => {
                    report.error(&subject(&record), e);
                    if takeover.is_some() {
                        takeovers.insert(asset.path.as_str(), Takeover::WriteFailed);
                    }
                    continue;
                }
            };
            let records = target.records_mut(&mut config);
            let action = if replaces.is_some() || takeover.is_some() {
                "replaced"
            } else {
                "written"
            };
            let index = match replaces {
                Some(index) => {
                    let old = std::mem::replace(&mut records[index], record);
                    report.warning(
                        &subject(&old),
                        format!("replaced the copy from {}", old.alias),
                    );
                    index
                }
                None => {
                    records.push(record);
                    records.len() - 1
                }
            };
            config.save(&config_path)?;
            if let Some(message) = added.take() {
                eprintln!("{message}");
            }
            let record = &target.records(&config)[index];
            repo::print_change(action, record, layout.as_ref())?;
            report.written(id);
            if record.mismatch {
                report.warning(
                    &subject(record),
                    format!(
                        "{id} does not accept all fields: {}",
                        describe_fields(&asset.fields)
                    ),
                );
            }
        }
    }
    // the old copies go only after each new copy of the asset is in place
    for (asset, _) in &routes {
        if takeovers.get(asset.path.as_str()) == Some(&Takeover::Ready) {
            remove_old_copies(
                target,
                &mut config,
                &config_path,
                &alias,
                asset,
                layout.as_ref(),
                report,
            )?;
        }
    }
    if skipped > 0 {
        eprintln!(
            "hint: skipped assets are already deployed from {alias}\n  \
             to refresh them, run {}",
            sample("cadep update <target>")
        );
    }
    Ok(())
}

/// Ids of the coding agents present in `target`
pub fn present_agents(target: &TargetDir) -> Vec<&'static str> {
    target
        .coding_agents
        .iter()
        .map(|profile| profile.id)
        .collect()
}

/// The coding agents of `target` with an id in `agents`, each one time; an id whose folder is
/// absent is an error
fn chosen_agents(target: &TargetDir, agents: &[String]) -> Result<Vec<&'static str>> {
    let mut chosen = Vec::new();
    for profile in PROFILES
        .iter()
        .filter(|profile| agents.iter().any(|id| id == profile.id))
    {
        target.require_coding_agent(profile.id)?;
        chosen.push(profile.id);
    }
    Ok(chosen)
}

/// Coding agents with a record of `asset` deployed from `alias`
fn recorded_agents<'r>(records: &'r [Record], alias: &str, asset: &Asset) -> Vec<&'r str> {
    records
        .iter()
        .filter(|record| record.alias == alias && record.is_asset(asset.kind, &asset.name))
        .map(|record| record.coding_agent.as_str())
        .collect()
}

/// Where `deploy` writes one valid asset
#[derive(Debug, PartialEq)]
enum Route {
    /// Ids of the coding agents; empty for an agent file that is for none of them
    To(Vec<&'static str>),
    /// More than one present coding agent matches: the user must choose
    Ambiguous(Vec<&'static str>),
    /// A skill whose fields no present coding agent accepts: the user must choose
    Mismatch,
}

fn keep(ids: &[&'static str], wanted: impl Fn(&str) -> bool) -> Vec<&'static str> {
    ids.iter().copied().filter(|id| wanted(id)).collect()
}

/// Route of valid `asset`, first match wins: the coding agents in `chosen`, those in `present`
/// and `recorded` (agents that have the asset from the same source), the only match in `present`
fn route(
    asset: &Asset,
    present: &[&'static str],
    chosen: &[&'static str],
    recorded: &[&str],
) -> Route {
    if !chosen.is_empty() {
        return Route::To(keep(chosen, |id| asset.deployable_to(id)));
    }
    // a record of an absent folder does not select a folder
    let kept = keep(present, |id| recorded.contains(&id));
    if !kept.is_empty() {
        return Route::To(kept);
    }
    let matching = keep(present, |id| asset.accepted_by(id));
    match matching.len() {
        0 if asset.kind == Kind::Skill => Route::Mismatch,
        0 | 1 => Route::To(matching),
        _ => Route::Ambiguous(matching),
    }
}

/// True when a `deploy` of `assets` from `alias` without `--agent` stops, because the user must
/// choose the coding agent of one of them
pub fn needs_agent<'a>(
    mut assets: impl Iterator<Item = &'a Asset>,
    records: &[Record],
    alias: &str,
    present: &[&'static str],
) -> bool {
    assets.any(|asset| {
        let recorded = recorded_agents(records, alias, asset);
        asset.invalid.is_none()
            && matches!(
                route(asset, present, &[], &recorded),
                Route::Ambiguous(_) | Route::Mismatch
            )
    })
}

/// Reports each asset whose coding agent the user must choose, then one hint; true when there is
/// one
fn report_undecided(routes: &[(&Asset, Route)], report: &mut Report) -> bool {
    let mut undecided = false;
    for (asset, route) in routes {
        let reason = match route {
            Route::To(_) => continue,
            Route::Ambiguous(ids) => format!("matches {}", ids.join(", ")),
            Route::Mismatch => {
                format!("{}: {}", skill_class(asset), describe_fields(&asset.fields))
            }
        };
        report.error(&format!("{} {}", asset.kind, asset.name), reason);
        undecided = true;
    }
    if undecided {
        eprintln!(
            "hint: nothing was written; add {} to select the coding agent\n  {AGENT_SCOPE}",
            sample("--agent <id>")
        );
    }
    undecided
}

/// Source of one deploy run
#[derive(Debug, PartialEq)]
enum Source {
    /// Index in `config.repos`
    Registered(usize),
    /// Not registered: alias derived from the expanded `url`
    New { alias: String, url: String },
}

/// Resolves `source`, first match wins: registered alias; alias-like value that is not a local
/// path: error, no git run; expanded URL registered in another form (`git::same_url`); else a new
/// source whose alias (derived from the URL) is valid and unused
fn resolve_source(config: &Config, source: &str) -> Result<Source> {
    if let Some(index) = config.repos.iter().position(|repo| repo.alias == source) {
        return Ok(Source::Registered(index));
    }
    if matches_name_pattern(source) && !Path::new(source).exists() {
        bail!("unknown alias {source}");
    }
    let url = git::expand_shorthand(source)?;
    if let Some(index) = config
        .repos
        .iter()
        .position(|repo| git::same_url(&repo.url, &url))
    {
        return Ok(Source::Registered(index));
    }
    // credentials never reach the alias or a message
    let shown = redact(&url);
    // last URL part without `.git`, lowercased
    let last = shown
        .rsplit_once(['/', '\\', ':'])
        .map_or(shown.as_ref(), |(_, last)| last);
    let alias = last.strip_suffix(".git").unwrap_or(last).to_lowercase();
    if alias.is_empty() {
        bail!(
            "cannot register {shown}: no repository name in the URL\n  {}",
            repo_add_hint()
        );
    }
    if !matches_name_pattern(&alias) {
        bail!(
            "cannot register {shown} as {alias}: invalid alias: does not match \
             ^[a-z0-9]+(-[a-z0-9]+)*$\n  {}",
            repo_add_hint()
        );
    }
    if let Some(other) = config.repos.iter().find(|repo| repo.alias == alias) {
        bail!(
            "cannot register {shown} as {alias}: alias already used by {}\n  {}",
            redact(&other.url),
            repo_add_hint()
        );
    }
    Ok(Source::New { alias, url })
}

/// Refuses a folder source that overlaps `target`; runs before any fetch or write. Other
/// sources pass
fn check_folder_source(source_url: &str, target: &TargetDir) -> Result<()> {
    if !git::is_dir_source(source_url) {
        return Ok(());
    }
    // a folder that holds the target would snapshot the deployed files
    if git::is_inside(Path::new(&target.key), Path::new(source_url)) {
        bail!(
            "cannot deploy {source_url} into {}: the source folder is the target or contains it\n  \
             use a source folder that does not contain the target",
            target.key
        );
    }
    // `--force` would overwrite the source files, and `undeploy` would delete them
    if let Some(folder) = agent_folder_holding(source_url, target)? {
        bail!(
            "cannot deploy {source_url} into {}: the source folder is inside the coding agent folder {}\n  \
             use a source folder outside it",
            target.key,
            folder.display()
        );
    }
    Ok(())
}

/// Coding agent folder of `target` that is, or holds, folder `source`; a linked folder is
/// compared by the directory it points to
fn agent_folder_holding(source: &str, target: &TargetDir) -> Result<Option<PathBuf>> {
    for profile in &target.coding_agents {
        let folder = Path::new(&target.key).join(profile.folder);
        let resolved = fs::canonicalize(&folder)
            .with_context(|| format!("cannot resolve {}", folder.display()))?;
        let resolved = state::target_key(&resolved)?;
        if git::is_inside(Path::new(source), Path::new(&resolved)) {
            return Ok(Some(folder));
        }
    }
    Ok(None)
}

/// What one deploy pattern matches in a scan: the first case that applies
#[derive(Debug, PartialEq)]
enum PatternMatch<'a> {
    /// Valid assets that can be written for a candidate coding agent
    Selects,
    /// Only valid assets for coding agents that are not candidates
    OtherAgents,
    /// Only invalid assets: name and reason of each
    Invalid(Vec<(&'a str, &'a str)>),
    NoMatch,
}

/// Case of `pattern` among `assets`; `candidates`: ids of the coding agents that the run can
/// write to
fn classify<'a>(assets: &'a [Asset], candidates: &[&str], pattern: &str) -> PatternMatch<'a> {
    let matched = || assets.iter().filter(|asset| matches_asset(pattern, asset));
    if matched().any(|asset| candidates.iter().any(|id| asset.deployable_to(id))) {
        return PatternMatch::Selects;
    }
    if matched().any(|asset| asset.invalid.is_none()) {
        return PatternMatch::OtherAgents;
    }
    let invalid: Vec<_> = matched()
        .filter_map(|asset| Some((asset.name.as_str(), asset.invalid.as_deref()?)))
        .collect();
    if invalid.is_empty() {
        PatternMatch::NoMatch
    } else {
        PatternMatch::Invalid(invalid)
    }
}

/// The `patterns` that select assets for the `chosen` coding agents (empty = all in `target`);
/// each other pattern is a counted error; a pattern that matches only assets for other coding
/// agents stops the run before any change
fn selecting_patterns<'p>(
    target: &TargetDir,
    chosen: &[&str],
    assets: &[Asset],
    patterns: &'p [String],
    report: &mut Report,
) -> Result<Vec<&'p str>> {
    let present = present_agents(target);
    let candidates = if chosen.is_empty() { &present } else { chosen };
    let matches: Vec<_> = patterns
        .iter()
        .map(|pattern| classify(assets, candidates, pattern))
        .collect();
    if let Some(index) = matches
        .iter()
        .position(|found| *found == PatternMatch::OtherAgents)
    {
        if chosen.is_empty() {
            return Err(target.missing_folder_error());
        }
        bail!(
            "{}: no matching asset is for {}",
            patterns[index],
            chosen.join(", ")
        );
    }
    let mut selecting = Vec::new();
    for (pattern, found) in patterns.iter().zip(matches) {
        match found {
            PatternMatch::Selects => selecting.push(pattern.as_str()),
            PatternMatch::Invalid(invalid) => {
                for (name, reason) in invalid {
                    report.error(
                        pattern,
                        format!("{} is invalid: {}", printable(name), printable(reason)),
                    );
                }
            }
            PatternMatch::NoMatch => report.error(pattern, "no asset matches"),
            // stopped above
            PatternMatch::OtherAgents => {}
        }
    }
    Ok(selecting)
}

/// `picks` entry of `alias` in `entry` before a deploy with `patterns`; `selecting`: the patterns
/// that select assets. No patterns: removes the entry; entry: adds `selecting`; no entry and no
/// record of `alias`: creates the entry with `selecting`; records but no entry (full deploy): no
/// change
fn store_picks(entry: &mut Target, alias: &str, patterns: &[String], selecting: &[&str]) {
    if patterns.is_empty() {
        entry.picks.remove(alias);
        return;
    }
    let deployed = entry.records.iter().any(|record| record.alias == alias);
    if deployed && !entry.picks.contains_key(alias) {
        return;
    }
    let stored = entry.picks.entry(alias.to_owned()).or_default();
    for pattern in selecting {
        if !stored.iter().any(|known| known == pattern) {
            stored.push((*pattern).to_owned());
        }
    }
}

/// What `deploy` does with one asset
enum Deploy {
    Skip,
    /// `replaces`: index of the record of another alias that the new record replaces
    Write {
        replaces: Option<usize>,
    },
}

/// Record of `asset` of `alias` at `commit` for coding agent `id`
fn new_record(id: &str, asset: &Asset, alias: &str, commit: &str) -> Record {
    Record {
        coding_agent: id.to_owned(),
        kind: asset.kind,
        name: asset.name.clone(),
        alias: alias.to_owned(),
        path: asset.path.clone(),
        commit: commit.to_owned(),
        active: true,
        mismatch: asset.mismatches(id),
    }
}

/// True when `record` is `asset` deployed from a source other than `alias`, for any coding agent
fn is_other_copy(record: &Record, alias: &str, kind: Kind, name: &str) -> bool {
    record.alias != alias && record.is_asset(kind, name)
}

/// State of an asset that `--replace` takes over from another source
#[derive(Clone, Copy, PartialEq)]
enum Takeover {
    /// No conflict: the old copies go after the writes
    Ready,
    /// Nothing of the asset is written or removed
    Conflict,
    /// A new copy is missing: the old copies stay
    WriteFailed,
}

/// Checks the conflicts of each routed asset that another source has, in all its folders, before
/// any of them changes; a conflict is a counted error. Result by source path of the asset
fn check_takeovers<'a>(
    target: &TargetDir,
    config: &Config,
    alias: &str,
    commit: &str,
    routes: &[(&'a Asset, Route)],
    force: bool,
    report: &mut Report,
) -> BTreeMap<&'a str, Takeover> {
    let records = target.records(config);
    let mut takeovers = BTreeMap::new();
    for (asset, route) in routes {
        let Route::To(ids) = route else {
            continue;
        };
        let old: Vec<&Record> = records
            .iter()
            .filter(|record| is_other_copy(record, alias, asset.kind, &asset.name))
            .collect();
        if ids.is_empty() || old.is_empty() {
            continue;
        }
        let mut takeover = Takeover::Ready;
        for record in old {
            // an absent folder has no files to lose
            if target.has_coding_agent(&record.coding_agent)
                && let Err(e) = target.check_unchanged(config, record, force)
            {
                report.error(&subject(record), e);
                takeover = Takeover::Conflict;
            }
        }
        for id in ids {
            // the files of an active record, and of a record of `alias`, are tracked
            let tracked = records.iter().any(|record| {
                record.coding_agent == *id
                    && record.is_asset(asset.kind, &asset.name)
                    && (record.active || record.alias == alias)
            });
            if tracked {
                continue;
            }
            let record = new_record(id, asset, alias, commit);
            if let Err(e) = target.check_untracked(&record, force) {
                report.error(&subject(&record), e);
                takeover = Takeover::Conflict;
            }
        }
        takeovers.insert(asset.path.as_str(), takeover);
    }
    takeovers
}

/// Removes the records of `asset` from sources other than `alias`, and their files: the copies in
/// the folders that got no new copy
fn remove_old_copies(
    target: &TargetDir,
    config: &mut Config,
    config_path: &Path,
    alias: &str,
    asset: &Asset,
    layout: Option<&Layout>,
    report: &mut Report,
) -> Result<()> {
    let mut index = 0;
    while let Some(record) = target.records(config).get(index) {
        if !is_other_copy(record, alias, asset.kind, &asset.name) {
            index += 1;
            continue;
        }
        // an absent folder has no files to touch
        let has_files = record.active
            && target.has_coding_agent(&record.coding_agent)
            && !holds_new_copy(target, target.records(config), alias, record);
        let deleted = if has_files {
            target.dematerialize(record)
        } else {
            Ok(false)
        };
        let deleted = match deleted {
            Ok(deleted) => deleted,
            Err(e) => {
                report.error(&subject(record), e);
                index += 1;
                continue;
            }
        };
        let old = target.records_mut(config).remove(index);
        config.save(config_path)?;
        repo::print_change("removed", &old, layout)?;
        if deleted {
            report.deleted(&old.coding_agent);
        } else {
            report.updated();
        }
        report.warning(
            &subject(&old),
            format!("replaced the copy from {}\n  removed", old.alias),
        );
    }
    Ok(())
}

/// True when the location of `old` is also the location of a record of `alias`, through a linked
/// folder
fn holds_new_copy(target: &TargetDir, records: &[Record], alias: &str, old: &Record) -> bool {
    target.resolved_location(old).is_some_and(|location| {
        records.iter().any(|record| {
            record.alias == alias
                && record.active
                && target.resolved_location(record).as_ref() == Some(&location)
        })
    })
}

/// Spec "deploy" rules for `record` (new record of one routed asset) against the records of
/// the target in `config`; a conflict is an error. With `replace`, `check_takeovers` has checked
/// the files of the copies of other sources
fn check_deploy(
    target: &TargetDir,
    config: &Config,
    record: &Record,
    &Options { force, replace, .. }: &Options,
) -> Result<Deploy> {
    let records = target.records(config);
    let existing = records.iter().position(|existing| {
        existing.coding_agent == record.coding_agent && existing.is_asset(record.kind, &record.name)
    });
    if existing.is_some_and(|index| records[index].alias == record.alias) {
        return Ok(Deploy::Skip);
    }
    let other = records
        .iter()
        .find(|other| is_other_copy(other, &record.alias, record.kind, &record.name));
    if let Some(other) = other
        && !replace
    {
        bail!(
            "{} already deployed from {}\n  --replace replaces it",
            record.name,
            other.alias
        );
    }
    if existing.is_none() {
        target.check_untracked(record, force)?;
    }
    Ok(Deploy::Write { replaces: existing })
}

pub fn undeploy(alias: &str, target: &Path, force: bool) -> Result<ExitCode> {
    let target = resolve_or_absent(target)?;
    Ok(target.run(|report| undeploy_records(alias, &target, force, report).map(drop)))
}

/// Undeploys `alias` from all targets, then removes the source. A check that fails in one target
/// stops the command before the first delete
pub fn remove_source(alias: &str, force: bool) -> Result<ExitCode> {
    let config = Config::load(&state::config_path()?)?;
    repo::alias_index(&config, alias)?;
    let paths = repo::deployed_in(&config, alias);
    let mut targets = Vec::with_capacity(paths.len());
    let mut commands = String::new();
    let mut blocked = false;
    for &path in &paths {
        match check_undeploy(&config, alias, path, force) {
            Preflight::Passed(target) => targets.push(target),
            // the double quotes that a `'` needs expand `$` and backticks: no command then
            Preflight::Forceable if !(path.contains('\'') && path.contains(['$', '`'])) => {
                let command = format!("cadep undeploy {alias} {} --force", quote(path));
                commands.push_str(&format!("\n  run {}", sample(&command)));
            }
            Preflight::Forceable => {}
            Preflight::Blocked => blocked = true,
        }
    }
    if targets.len() < paths.len() {
        // one command for all targets, when `--force` overrides every failure
        if !blocked {
            let command = format!("cadep repo remove {alias} --undeploy --force");
            let lead = if commands.is_empty() { "" } else { "or, " };
            commands.push_str(&format!(
                "\n  {lead}for all targets, run {}",
                sample(&command)
            ));
        }
        bail!("nothing was deleted; the source `{alias}` stays{commands}");
    }
    let layout = repo::change_layout(repo::widest(
        config
            .targets
            .iter()
            .flat_map(|target| &target.records)
            .filter(|record| record.alias == alias)
            .map(|record| record.name.as_str()),
    ));
    let mut stopped = false;
    for target in &targets {
        // the exit code of the run is opaque; a record error keeps its record, so `repo::remove`
        // fails below, but an error that stops the run can come after the last record
        let _ = target.run(|report| {
            let result = undeploy_records(alias, target, force, report).and_then(|removed| {
                removed
                    .iter()
                    .try_for_each(|record| repo::print_change("removed", record, layout.as_ref()))
            });
            stopped |= result.is_err();
            result
        });
    }
    // loads the config again: refuses, and keeps the source, while a target has a record
    let code = repo::remove(alias)?;
    Ok(if stopped { ExitCode::FAILURE } else { code })
}

/// Result of the checks of one target before `remove_source` deletes anything
enum Preflight {
    Passed(TargetDir),
    /// Each failure is a conflict (a changed file, or a source that cannot be read for that
    /// check), which `undeploy --force` overrides
    Forceable,
    Blocked,
}

/// Target of `undeploy`: it can be a directory that no longer exists
fn resolve_or_absent(target: &Path) -> Result<TargetDir> {
    let exists = target
        .try_exists()
        .with_context(|| format!("cannot resolve target {}", target.display()))?;
    if exists {
        TargetDir::resolve(target)
    } else {
        TargetDir::absent(target)
    }
}

/// The checks of `undeploy` for the records of `alias` in the target at `path`, without a delete;
/// prints each failure. With `force`, only the checks that nothing overrides
fn check_undeploy(config: &Config, alias: &str, path: &str, force: bool) -> Preflight {
    let print_failure = |reason: String| eprintln!("{}", error_line(format!("{path}: {reason}")));
    let target = match resolve_or_absent(Path::new(path)) {
        Ok(target) => target,
        Err(e) => {
            print_failure(format!("{e:#}"));
            return Preflight::Blocked;
        }
    };
    // a link in the stored path gives another key, under which the records are not found
    let entry = config.targets.iter().position(|entry| entry.path == path);
    if target.position_in(config) != entry {
        print_failure(format!(
            "resolves to {}; move the directory back, or remove the link (its files stay)",
            target.key
        ));
        return Preflight::Blocked;
    }
    let (mut changed, mut blocked) = (false, false);
    for record in target
        .records(config)
        .iter()
        .filter(|record| record.alias == alias && has_files(&target, record))
    {
        let reason = match undeploy_conflict(&target, config, record, force) {
            Ok(None) => continue,
            Ok(Some(conflict)) => {
                changed = true;
                conflict.reason
            }
            Err(e) => {
                blocked = true;
                format!("{e:#}")
            }
        };
        print_failure(format!("{}: {reason}", subject(record)));
    }
    match (blocked, changed) {
        (true, _) => Preflight::Blocked,
        (false, true) => Preflight::Forceable,
        (false, false) => Preflight::Passed(target),
    }
}

/// Why `undeploy` without `--force` keeps the files of a record
struct Conflict {
    reason: String,
    /// What `--force` does then
    hint: &'static str,
}

/// The conflict of active `record`, if it has one: a changed file, or a source that cannot be
/// read, so changes cannot be checked; with `force`, none. An error is a failure that
/// `undeploy --force` must not be offered for
fn undeploy_conflict(
    target: &TargetDir,
    config: &Config,
    record: &Record,
    force: bool,
) -> Result<Option<Conflict>> {
    // with `force`, `check_off` runs only the checks that nothing overrides
    target.check_off(config, record, true)?;
    if force {
        return Ok(None);
    }
    let url = &target::source(config, &record.alias)?.url;
    Ok(match target.compare_files(record, url) {
        Ok(state) if !state.changed => None,
        Ok(_) => Some(Conflict {
            reason: target.changed_files(record)?,
            hint: "--force discards the changes",
        }),
        Err(e) => {
            // the ways out of a lost snapshot are for `update`: they do not undeploy
            let cause = match e.downcast_ref::<SnapshotGone>() {
                Some(gone) => gone.0.clone(),
                None => format!("{e:#}"),
            };
            Some(Conflict {
                reason: format!("cannot check for local changes: {cause}"),
                hint: "--force deletes the files without this check",
            })
        }
    })
}

/// True when `undeploy` has files of `record` to delete. Files exist only for an active record in
/// a present coding agent folder; a target directory that no longer exists has none
fn has_files(target: &TargetDir, record: &Record) -> bool {
    record.active && target.has_coding_agent(&record.coding_agent)
}

/// Removes the records of `alias` from `target`, and their files; returns the removed records
fn undeploy_records(
    alias: &str,
    target: &TargetDir,
    force: bool,
    report: &mut Report,
) -> Result<Vec<Record>> {
    let config_path = state::config_path()?;
    let mut config = Config::load(&config_path)?;
    let mut removed_records = Vec::new();
    if !target
        .records(&config)
        .iter()
        .any(|record| record.alias == alias)
    {
        eprintln!("no assets deployed from {alias}");
        return Ok(removed_records);
    }
    let mut index = 0;
    while let Some(record) = target.records(&config).get(index) {
        if record.alias != alias {
            index += 1;
            continue;
        }
        // a record without files goes without file or source access
        let deleted = if has_files(target, record) {
            undeploy_conflict(target, &config, record, force).and_then(|conflict| match conflict {
                Some(Conflict { reason, hint }) => Err(anyhow!("{reason}\n  {hint}")),
                None => target.dematerialize(record),
            })
        } else {
            Ok(false)
        };
        let deleted = match deleted {
            Ok(deleted) => deleted,
            Err(e) => {
                report.error(&subject(record), e);
                index += 1;
                continue;
            }
        };
        let removed = target.records_mut(&mut config).remove(index);
        config.save(&config_path)?;
        if deleted {
            report.deleted(&removed.coding_agent);
        } else {
            report.updated();
        }
        removed_records.push(removed);
    }
    Ok(removed_records)
}

pub fn show(target: &Path) -> Result<ExitCode> {
    let target = TargetDir::resolve(target)?;
    Ok(target.run(|report| show_records(&target, report)))
}

/// Prints the records sorted by coding agent, kind and name. On a terminal the coding agent is a
/// heading above its rows, else it is the first column, so each piped row is complete
fn show_records(target: &TargetDir, report: &mut Report) -> Result<()> {
    let config = Config::load(&state::config_path()?)?;
    let mut records: Vec<&Record> = target.records(&config).iter().collect();
    if records.is_empty() {
        eprintln!("no assets deployed");
        return Ok(());
    }
    records.sort_by(|a, b| {
        (&a.coding_agent, a.kind, &a.name).cmp(&(&b.coding_agent, b.kind, &b.name))
    });
    let layout = Layout::on_terminal(
        vec![
            repo::KIND_WIDTH,
            repo::widest(records.iter().map(|record| record.name.as_str())),
            repo::widest(records.iter().map(|record| record.alias.as_str())),
            "off".len(),
            repo::widest(records.iter().map(|record| short(&record.commit))),
            0,
        ],
        0,
    );
    let mut group = None;
    for record in records {
        let flags = match target.inspect(&config, record) {
            Ok(state) => state.flags(),
            Err(e) => {
                report.warning(&record.name, e);
                "unknown".to_owned()
            }
        };
        let kind = record.kind.to_string();
        let row = [
            record.coding_agent.as_str(),
            &kind,
            &record.name,
            &record.alias,
            if record.active { "on" } else { "off" },
            short(&record.commit),
            &flags,
        ];
        let Some(layout) = &layout else {
            repo::print_asset_row(None, &row)?;
            continue;
        };
        let [coding_agent, cells @ ..] = &row;
        if group != Some(*coding_agent) {
            if group.is_some() {
                repo::print_row(format_args!(""))?;
            }
            repo::print_row(format_args!("{}", layout.heading(coding_agent)))?;
            group = Some(&record.coding_agent);
        }
        repo::print_asset_row(Some(layout), cells)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn asset(kind: Kind, name: &str, tags: &[&str], invalid: Option<&str>) -> Asset {
        Asset {
            kind,
            name: name.to_owned(),
            path: format!("{kind}s/{name}"),
            tags: tags.iter().map(|tag| (*tag).to_owned()).collect(),
            fields: Vec::new(),
            invalid: invalid.map(str::to_owned),
        }
    }

    #[test]
    fn classify_takes_the_first_case_that_applies() {
        let assets = [
            asset(Kind::Agent, "review-a", &["here"], None),
            asset(Kind::Skill, "review-a", &["here", "away"], None),
            asset(Kind::Skill, "mismatch-a", &["away"], None),
            asset(Kind::Skill, "mismatch-c", &[], None),
            asset(Kind::Agent, "away-a", &["away"], None),
            asset(Kind::Skill, "broken", &[], Some("no SKILL.md")),
            asset(Kind::Agent, "away-b", &[], Some("bad frontmatter")),
        ];
        let present = ["here"];
        let case = |pattern| classify(&assets, &present, pattern);
        assert_eq!(case("review-a"), PatternMatch::Selects);
        // a skill can be written for each coding agent, an agent file only for its tags
        assert_eq!(case("mismatch-a"), PatternMatch::Selects);
        assert_eq!(case("mismatch-c"), PatternMatch::Selects);
        assert_eq!(case("away-a"), PatternMatch::OtherAgents);
        // a valid asset of another coding agent comes before an invalid asset
        assert_eq!(case("away-*"), PatternMatch::OtherAgents);
        assert_eq!(
            case("BROKEN"),
            PatternMatch::Invalid(vec![("broken", "no SKILL.md")])
        );
        assert_eq!(
            case("*-b"),
            PatternMatch::Invalid(vec![("away-b", "bad frontmatter")])
        );
        assert_eq!(case("none"), PatternMatch::NoMatch);
    }

    #[test]
    fn route_takes_the_first_rule_that_applies() {
        let both = ["a", "b"];
        let to = |ids: &[&'static str]| Route::To(ids.to_vec());
        // kind, tags, present, chosen, recorded, route
        type Case<'c> = (
            Kind,
            &'c [&'c str],
            &'c [&'static str],
            &'c [&'static str],
            &'c [&'c str],
            Route,
        );
        let cases: &[Case] = &[
            // class only
            (Kind::Skill, &["a"], &both, &[], &[], to(&["a"])),
            (Kind::Skill, &both, &["b"], &[], &[], to(&["b"])),
            (
                Kind::Skill,
                &both,
                &both,
                &[],
                &[],
                Route::Ambiguous(both.to_vec()),
            ),
            (Kind::Skill, &["a"], &["b"], &[], &[], Route::Mismatch),
            (Kind::Skill, &[], &both, &[], &[], Route::Mismatch),
            (Kind::Agent, &["a"], &both, &[], &[], to(&["a"])),
            (
                Kind::Agent,
                &both,
                &both,
                &[],
                &[],
                Route::Ambiguous(both.to_vec()),
            ),
            (Kind::Agent, &["a"], &["b"], &[], &[], to(&[])),
            // records win over the class
            (Kind::Skill, &both, &both, &[], &["b"], to(&["b"])),
            (Kind::Skill, &both, &both, &[], &both, to(&both)),
            (Kind::Skill, &[], &both, &[], &["a"], to(&["a"])),
            (Kind::Skill, &both, &["b"], &[], &both, to(&["b"])),
            // a record of an absent folder: the class selects the folder
            (Kind::Skill, &both, &["b"], &[], &["a"], to(&["b"])),
            (Kind::Skill, &["a"], &["b"], &[], &["a"], Route::Mismatch),
            // the choice wins over records and class
            (Kind::Skill, &both, &both, &["a"], &["b"], to(&["a"])),
            (Kind::Skill, &["a"], &both, &["b"], &[], to(&["b"])),
            (Kind::Skill, &[], &both, &both, &[], to(&both)),
            (Kind::Agent, &["a"], &both, &both, &[], to(&["a"])),
            (Kind::Agent, &["a"], &both, &["b"], &[], to(&[])),
        ];
        for (kind, tags, present, chosen, recorded, expected) in cases {
            assert_eq!(
                route(&asset(*kind, "x", tags, None), present, chosen, recorded),
                *expected,
                "{kind} {tags:?}, present {present:?}, chosen {chosen:?}, recorded {recorded:?}"
            );
        }
    }

    #[test]
    fn classify_matches_an_invalid_name_with_capitals() {
        // an invalid name keeps the case of the source, but the pattern is lowercased
        let assets = [asset(Kind::Skill, "My_Skill", &[], Some("bad name"))];
        assert_eq!(
            classify(&assets, &["here"], "My_Skill"),
            PatternMatch::Invalid(vec![("My_Skill", "bad name")])
        );
    }

    #[test]
    fn resolve_source_derives_the_alias_of_a_new_source() {
        let config = Config::default();
        let resolve = |source| resolve_source(&config, source);
        let error = |source| resolve(source).expect_err("resolution error").to_string();
        assert_eq!(
            resolve("git@host:x/New-Repo.git").expect("new source"),
            Source::New {
                alias: "new-repo".to_owned(),
                url: "git@host:x/New-Repo.git".to_owned()
            }
        );
        for (url, shown) in [
            ("https://host/x/", "https://host/x/"),
            ("https://host/x/.git", "https://host/x/.git"),
            ("https://user:TOKEN@host/x/", "https://host/x/"),
        ] {
            assert_eq!(
                error(url),
                format!(
                    "cannot register {shown}: no repository name in the URL\n  run {}",
                    sample("cadep repo add <alias> <url>")
                )
            );
        }
    }
}
