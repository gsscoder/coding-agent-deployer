use std::fs;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use anyhow::{Context, Result, bail};

use crate::agents::matches_name_pattern;
use crate::git;
use crate::pattern::matches_asset;
use crate::repo::{self, Layout};
use crate::report::Report;
use crate::state::{
    self, Asset, Config, Record, RepoEntry, Target, printable, redact, sample, short,
};
use crate::target::{TargetDir, subject};

/// Hint of the registration errors of a new source
fn repo_add_hint() -> String {
    format!("run {}", sample("cadep repo add <alias> <url>"))
}

/// `source`: alias, URL, `owner/repo`, or local path; `patterns`: empty = all assets;
/// `replace`: take over the assets with the same name deployed from another alias
pub fn deploy(
    source: &str,
    target: &Path,
    patterns: &[String],
    force: bool,
    replace: bool,
) -> Result<ExitCode> {
    let target = TargetDir::resolve(target)?;
    Ok(target.run(|report| deploy_assets(source, &target, patterns, force, replace, report)))
}

fn deploy_assets(
    source: &str,
    target: &TargetDir,
    patterns: &[String],
    force: bool,
    replace: bool,
    report: &mut Report,
) -> Result<()> {
    if target.coding_agents.is_empty() {
        return Err(target.missing_folder_error());
    }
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
    let selecting = selecting_patterns(target, &scan.assets, patterns, report)?;
    let entry = target.entry_mut(&mut config);
    let dropped = patterns.is_empty() && entry.picks.contains_key(&alias);
    // saved with the first written record, like the new source; a dropped pick of a registered
    // source is saved now, so that a run that writes nothing still drops it
    store_picks(entry, &alias, patterns, &selecting);
    if dropped && added.is_none() {
        config.save(&config_path)?;
    }
    let selected = |asset: &Asset| {
        patterns.is_empty()
            || selecting
                .iter()
                .any(|pattern| matches_asset(pattern, asset))
    };
    let layout = repo::change_layout(repo::widest(
        scan.assets.iter().map(|asset| asset.name.as_str()),
    ));
    let mut skipped = 0usize;
    for profile in &target.coding_agents {
        let mut tagged = scan
            .assets
            .iter()
            .filter(|asset| asset.tags.iter().any(|tag| tag == profile.id) && selected(asset))
            .peekable();
        if tagged.peek().is_none() && patterns.is_empty() {
            eprintln!("nothing to deploy for {}", profile.id);
        }
        for asset in tagged {
            let record = Record {
                coding_agent: profile.id.to_owned(),
                kind: asset.kind,
                name: asset.name.clone(),
                alias: alias.clone(),
                path: asset.path.clone(),
                commit: scan.commit.clone(),
                active: true,
            };
            let checked = check_deploy(target, &config, &record, force, replace);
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
                    continue;
                }
            };
            let records = target.records_mut(&mut config);
            let (action, index) = match replaces {
                Some(index) => {
                    let old = std::mem::replace(&mut records[index], record);
                    report.warning(
                        &subject(&old),
                        format!("replaced the copy from {}", old.alias),
                    );
                    ("replaced", index)
                }
                None => {
                    records.push(record);
                    ("written", records.len() - 1)
                }
            };
            config.save(&config_path)?;
            if let Some(message) = added.take() {
                eprintln!("{message}");
            }
            repo::print_change(action, &target.records(&config)[index], layout.as_ref())?;
            report.written(profile.id);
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
    /// Valid assets tagged for a coding agent present in the target
    Selects,
    /// Only valid assets of coding agents whose folder is absent from the target
    AbsentFolder,
    /// Only invalid assets: name and reason of each
    Invalid(Vec<(&'a str, &'a str)>),
    NoMatch,
}

/// Case of `pattern` among `assets`; `present`: ids of the coding agents present in the target
fn classify<'a>(assets: &'a [Asset], present: &[&str], pattern: &str) -> PatternMatch<'a> {
    let matched = || assets.iter().filter(|asset| matches_asset(pattern, asset));
    // only valid assets have tags
    let for_present = |asset: &Asset| asset.tags.iter().any(|tag| present.contains(&tag.as_str()));
    if matched().any(for_present) {
        return PatternMatch::Selects;
    }
    if matched().any(|asset| asset.invalid.is_none()) {
        return PatternMatch::AbsentFolder;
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

/// The `patterns` that select assets; each other pattern is a counted error; a pattern that
/// matches only assets of absent coding agent folders stops the run before any change
fn selecting_patterns<'p>(
    target: &TargetDir,
    assets: &[Asset],
    patterns: &'p [String],
    report: &mut Report,
) -> Result<Vec<&'p str>> {
    let present: Vec<&str> = target
        .coding_agents
        .iter()
        .map(|profile| profile.id)
        .collect();
    let matches: Vec<_> = patterns
        .iter()
        .map(|pattern| classify(assets, &present, pattern))
        .collect();
    if matches.contains(&PatternMatch::AbsentFolder) {
        return Err(target.missing_folder_error());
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
            PatternMatch::AbsentFolder => {}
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

/// Spec "deploy" rules for `record` (new record of one tagged asset) against the records of
/// the target in `config`; a conflict is an error
fn check_deploy(
    target: &TargetDir,
    config: &Config,
    record: &Record,
    force: bool,
    replace: bool,
) -> Result<Deploy> {
    let records = target.records(config);
    let existing = records.iter().position(|existing| {
        existing.coding_agent == record.coding_agent
            && existing.kind == record.kind
            && existing.name == record.name
    });
    let Some(index) = existing else {
        target.check_untracked(record, force)?;
        return Ok(Deploy::Write { replaces: None });
    };
    let existing = &records[index];
    if existing.alias == record.alias {
        return Ok(Deploy::Skip);
    }
    if !replace {
        bail!(
            "{} already deployed from {}\n  --replace replaces it",
            record.name,
            existing.alias
        );
    }
    // an active copy is tracked: its changes are the conflict; an inactive one has no files, so
    // a file at the location is untracked
    target.check_unchanged(config, existing, force)?;
    if !existing.active {
        target.check_untracked(record, force)?;
    }
    Ok(Deploy::Write {
        replaces: Some(index),
    })
}

pub fn undeploy(alias: &str, target: &Path, force: bool) -> Result<ExitCode> {
    let exists = target
        .try_exists()
        .with_context(|| format!("cannot resolve target {}", target.display()))?;
    let target = if exists {
        TargetDir::resolve(target)?
    } else {
        TargetDir::absent(target)?
    };
    Ok(target.run(|report| undeploy_records(alias, &target, force, report)))
}

fn undeploy_records(
    alias: &str,
    target: &TargetDir,
    force: bool,
    report: &mut Report,
) -> Result<()> {
    let config_path = state::config_path()?;
    let mut config = Config::load(&config_path)?;
    if !target
        .records(&config)
        .iter()
        .any(|record| record.alias == alias)
    {
        eprintln!("no assets deployed from {alias}");
        return Ok(());
    }
    let mut index = 0;
    while let Some(record) = target.records(&config).get(index) {
        if record.alias != alias {
            index += 1;
            continue;
        }
        // files exist only in a present coding agent folder; a target directory that no longer
        // exists has none, so its records go without file or source access
        let has_files = record.active && target.has_coding_agent(&record.coding_agent);
        let deleted = if has_files {
            target
                .check_unchanged(&config, record, force)
                .and_then(|()| target.dematerialize(record))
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
    }
    Ok(())
}

pub fn list(target: &Path) -> Result<ExitCode> {
    let target = TargetDir::resolve(target)?;
    Ok(target.run(|report| list_records(&target, report)))
}

fn list_records(target: &TargetDir, report: &mut Report) -> Result<()> {
    let config = Config::load(&state::config_path()?)?;
    let records = target.records(&config);
    if records.is_empty() {
        eprintln!("no assets deployed");
        return Ok(());
    }
    let layout = Layout::on_terminal(
        vec![
            repo::widest(records.iter().map(|record| record.coding_agent.as_str())),
            repo::KIND_WIDTH,
            repo::widest(records.iter().map(|record| record.name.as_str())),
            repo::widest(records.iter().map(|record| record.alias.as_str())),
            "off".len(),
            repo::widest(records.iter().map(|record| short(&record.commit))),
            0,
        ],
        1,
    );
    for record in records {
        let flags = match target.inspect(&config, record) {
            Ok(state) => state.flags(),
            Err(e) => {
                report.warning(&record.name, e);
                "unknown".to_owned()
            }
        };
        repo::print_asset_row(
            layout.as_ref(),
            &[
                &record.coding_agent,
                &record.kind.to_string(),
                &record.name,
                &record.alias,
                if record.active { "on" } else { "off" },
                short(&record.commit),
                &flags,
            ],
        )?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::Kind;

    fn asset(kind: Kind, name: &str, tags: &[&str], invalid: Option<&str>) -> Asset {
        Asset {
            kind,
            name: name.to_owned(),
            path: format!("{kind}s/{name}"),
            tags: tags.iter().map(|tag| (*tag).to_owned()).collect(),
            invalid: invalid.map(str::to_owned),
        }
    }

    #[test]
    fn classify_takes_the_first_case_that_applies() {
        let assets = [
            asset(Kind::Agent, "review-a", &["here"], None),
            asset(Kind::Skill, "review-a", &["here", "away"], None),
            asset(Kind::Agent, "away-a", &["away"], None),
            asset(Kind::Skill, "broken", &[], Some("no SKILL.md")),
            asset(Kind::Agent, "away-b", &[], Some("bad frontmatter")),
        ];
        let present = ["here"];
        let case = |pattern| classify(&assets, &present, pattern);
        assert_eq!(case("review-a"), PatternMatch::Selects);
        assert_eq!(case("away-a"), PatternMatch::AbsentFolder);
        // a valid asset of an absent coding agent comes before an invalid asset
        assert_eq!(case("away-*"), PatternMatch::AbsentFolder);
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
