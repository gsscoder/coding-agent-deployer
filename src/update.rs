use std::collections::{BTreeMap, BTreeSet};
use std::mem;
use std::path::Path;
use std::process::ExitCode;

use anyhow::{Context, Result, anyhow, bail};

use crate::agents::describe_fields;
use crate::deploy;
use crate::pattern::matches_asset;
use crate::repo;
use crate::report::Report;
use crate::state::{self, Asset, Config, Record, Scan};
use crate::target::{self, TargetDir};

pub fn run(target: &Path, force: bool, allow_mismatch: bool) -> Result<ExitCode> {
    let target = TargetDir::resolve(target)?;
    Ok(target.run(|report| update_records(&target, force, allow_mismatch, report)))
}

fn update_records(
    target: &TargetDir,
    force: bool,
    allow_mismatch: bool,
    report: &mut Report,
) -> Result<()> {
    let config_path = state::config_path()?;
    let mut config = Config::load(&config_path)?;
    let scans = fetch_sources(target, &mut config, &config_path)?;
    let records = target.records(&config);
    let steps: Vec<Result<Step>> = records
        .iter()
        .map(|record| plan(&config, target, record, &scans, force, allow_mismatch))
        .collect();
    let new_assets = new_asset_hints(target, &config, &scans);
    let layout = repo::change_layout(repo::widest(
        target
            .records(&config)
            .iter()
            .map(|record| record.name.as_str()),
    ));
    let mut index = 0;
    for step in steps {
        let subject = target::subject(&target.records(&config)[index]);
        match step.and_then(|step| apply(target, &mut config, index, step, force)) {
            Err(e) => report.error(&subject, e),
            Ok(Applied::Skipped) => report.skipped(),
            Ok(Applied::Moved { new_mismatch }) => {
                config.save(&config_path)?;
                let record = &target.records(&config)[index];
                let action = if record.active { "written" } else { "repinned" };
                repo::print_change(action, record, layout.as_ref())?;
                if record.active {
                    report.written(&record.coding_agent);
                } else {
                    report.updated();
                }
                if let Some(fields) = new_mismatch {
                    report.warning(
                        &subject,
                        format!(
                            "{} does not accept all fields: {fields}",
                            record.coding_agent
                        ),
                    );
                }
            }
            Ok(Applied::Restored {
                coding_agent,
                action,
            }) => {
                repo::print_change(action, &target.records(&config)[index], layout.as_ref())?;
                report.written(&coding_agent);
            }
            Ok(Applied::Kept(reason)) => {
                report.warning(&subject, reason);
                report.skipped();
            }
            Ok(Applied::Removed {
                record,
                deleted,
                reason,
            }) => {
                config.save(&config_path)?;
                repo::print_change("removed", &record, layout.as_ref())?;
                if deleted {
                    report.deleted(&record.coding_agent);
                } else {
                    report.updated();
                }
                report.warning(&subject, format!("{reason}\n  removed"));
                // the next record moved to `index`
                continue;
            }
        }
        index += 1;
    }
    for hint in new_assets {
        eprintln!("{hint}");
    }
    Ok(())
}

/// Hint per alias of `scans` with new assets: the `deploy` command that adds them
fn new_asset_hints(
    target: &TargetDir,
    config: &Config,
    scans: &BTreeMap<String, Result<Scan>>,
) -> Vec<String> {
    let records = target.records(config);
    let picks = target
        .position_in(config)
        .map(|index| &config.targets[index].picks);
    let mut hints = Vec::new();
    for (alias, fetched) in scans {
        // a failed fetch is already reported by each record of the alias
        let Ok(scan) = fetched else {
            continue;
        };
        let patterns = picks.and_then(|picks| picks.get(alias)).map(Vec::as_slice);
        if !has_new_assets(target, records, scan, patterns) {
            continue;
        }
        // a stored pattern that selects no asset anymore would fail the suggested deploy
        let quoted: String = patterns
            .into_iter()
            .flatten()
            .filter(|pattern| selects(target, scan, pattern))
            .map(|pattern| format!(" {}", quote(pattern)))
            .collect();
        let selected = scan.assets.iter().filter(|asset| picked(patterns, asset));
        let present = deploy::present_agents(target);
        let (agent, scope) = if deploy::needs_agent(selected, records, alias, &present) {
            (" --agent <id>", format!("\n  {}", deploy::AGENT_SCOPE))
        } else {
            ("", String::new())
        };
        hints.push(format!(
            "new assets in {alias}: run {}{scope}",
            state::sample(&format!(
                "cadep deploy {alias} {}{quoted}{agent}",
                quote(&target.key)
            ))
        ));
    }
    hints
}

/// What `update` does with one record
enum Step {
    /// Same commit, no file to write
    Skip,
    /// Same commit, files to write again: `url` of its alias, `action` of its change row
    Restore { url: String, action: &'static str },
    /// Same commit, changed files, no `force`
    Diverged,
    /// New commit, coding agent folder absent: an active record, or one that a mismatch would block
    NoFolder,
    /// Asset still in the source, deployable to the record coding agent: `url` of its alias, new
    /// `commit` and `path`; `mismatch`: description of the fields when the coding agent does not
    /// accept all of them
    Move {
        url: String,
        commit: String,
        path: String,
        mismatch: Option<String>,
    },
    /// Move with a mismatch that the user did not accept: description of the fields
    Blocked(String),
    /// Asset gone, invalid, or no longer deployable to the record coding agent: why
    Drop(String),
}

/// What `apply` did with one record
enum Applied {
    Skipped,
    /// New commit and path; files written only for an active record; `new_mismatch`: description
    /// of the fields when this move accepted a mismatch
    Moved {
        new_mismatch: Option<String>,
    },
    /// Files written again at the same commit, config unchanged
    Restored {
        coding_agent: String,
        action: &'static str,
    },
    /// Record and files left as they are: why
    Kept(String),
    /// This record left the config; `deleted`: its files were deleted
    Removed {
        record: Record,
        deleted: bool,
        reason: String,
    },
}

/// Fetches each registered alias with records in `target` once, prints its row, and moves its
/// `repos[].commit` to the fetched commit; saves the config when a commit moved. Result by alias:
/// scan of the fetched commit, or the fetch error
fn fetch_sources(
    target: &TargetDir,
    config: &mut Config,
    config_path: &Path,
) -> Result<BTreeMap<String, Result<Scan>>> {
    let aliases: BTreeSet<String> = target
        .records(config)
        .iter()
        .map(|record| record.alias.clone())
        .collect();
    let mut scans = BTreeMap::new();
    let mut moved = false;
    for repo in config
        .repos
        .iter_mut()
        .filter(|repo| aliases.contains(&repo.alias))
    {
        let fetched = repo::fetch_scan(&repo.url, repo.git_ref.as_deref());
        match &fetched {
            Ok(scan) if scan.commit == repo.commit => {
                repo::print_row(format_args!("{}\tup to date", repo.alias))?;
            }
            Ok(scan) => {
                repo::print_row(format_args!(
                    "{}\t{} → {}",
                    repo.alias,
                    state::short(&repo.commit),
                    state::short(&scan.commit)
                ))?;
                repo.commit.clone_from(&scan.commit);
                moved = true;
            }
            Err(_) => {}
        }
        scans.insert(repo.alias.clone(), fetched);
    }
    if moved {
        config.save(config_path)?;
    }
    Ok(scans)
}

/// Step of `record` against the fetched commit of its alias in `scans`; a failed fetch fails
/// the record; a mismatch not accepted before blocks it unless `allow_mismatch`
fn plan(
    config: &Config,
    target: &TargetDir,
    record: &Record,
    scans: &BTreeMap<String, Result<Scan>>,
    force: bool,
    allow_mismatch: bool,
) -> Result<Step> {
    // only registered aliases were fetched
    let fetched = scans
        .get(&record.alias)
        .with_context(|| format!("unknown alias {}", record.alias))?;
    let scan = fetched.as_ref().map_err(|e| anyhow!("{e:#}"))?;
    if scan.commit == record.commit {
        return plan_repair(config, target, record, force);
    }
    let asset = scan.assets.iter().find(|asset| {
        asset.kind == record.kind
            && asset.name == record.name
            && asset.deployable_to(&record.coding_agent)
    });
    let Some(asset) = asset else {
        return Ok(Step::Drop(drop_reason(scan, record)));
    };
    let blocked = !record.mismatch && !allow_mismatch && asset.mismatches(&record.coding_agent);
    // an inactive record has no files to write, so only a mismatch needs its folder
    if (record.active || blocked) && !target.has_coding_agent(&record.coding_agent) {
        return Ok(Step::NoFolder);
    }
    let mismatch = asset
        .mismatches(&record.coding_agent)
        .then(|| describe_fields(&asset.fields));
    Ok(match mismatch {
        Some(fields) if blocked => Step::Blocked(fields),
        mismatch => Step::Move {
            url: target::source(config, &record.alias)?.url.clone(),
            commit: scan.commit.clone(),
            path: asset.path.clone(),
            mismatch,
        },
    })
}

/// Why `scan` has no asset for `record`
fn drop_reason(scan: &Scan, record: &Record) -> String {
    // an invalid asset can lose its name, but keeps its path
    let invalid = scan
        .assets
        .iter()
        .filter(|asset| {
            asset.kind == record.kind && (asset.path == record.path || asset.name == record.name)
        })
        .find_map(|asset| asset.invalid.as_deref());
    match invalid {
        Some(reason) => format!("invalid in {}: {}", record.alias, state::printable(reason)),
        None => format!("no longer in {}", record.alias),
    }
}

/// Step of `record` whose commit did not move: only the files of an active record in a present
/// coding agent folder are checked
fn plan_repair(config: &Config, target: &TargetDir, record: &Record, force: bool) -> Result<Step> {
    if !record.active || !target.has_coding_agent(&record.coding_agent) {
        return Ok(Step::Skip);
    }
    let files = target.inspect(config, record)?;
    let action = match (files.changed, files.missing) {
        (false, false) => return Ok(Step::Skip),
        (false, true) => "restored",
        (true, _) if force => "overwritten",
        (true, _) => return Ok(Step::Diverged),
    };
    Ok(Step::Restore {
        url: target::source(config, &record.alias)?.url.clone(),
        action,
    })
}

/// Spec "update" for the record at `index`; moving or removing a changed active record is an
/// error unless `force`; a failed write keeps the old commit, path, and mismatch; the caller
/// saves the config
fn apply(
    target: &TargetDir,
    config: &mut Config,
    index: usize,
    step: Step,
    force: bool,
) -> Result<Applied> {
    let record = &target.records(config)[index];
    match step {
        Step::Skip => Ok(Applied::Skipped),
        Step::Restore { url, action } => {
            target.materialize(record, &url)?;
            Ok(Applied::Restored {
                coding_agent: record.coding_agent.clone(),
                action,
            })
        }
        Step::Diverged => Ok(Applied::Kept(target.changed_conflict(record)?)),
        Step::NoFolder => Ok(Applied::Kept(format!(
            "the {} folder is absent; the record is not updated",
            record.coding_agent
        ))),
        Step::Blocked(fields) => {
            bail!("new mismatch: {fields}\n  --allow-mismatch accepts it")
        }
        Step::Move {
            url,
            commit,
            path,
            mismatch,
        } => {
            target.check_unchanged(config, record, force)?;
            let record = &mut target.records_mut(config)[index];
            let accepted_before = record.mismatch;
            let old = (
                mem::replace(&mut record.commit, commit),
                mem::replace(&mut record.path, path),
                mem::replace(&mut record.mismatch, mismatch.is_some()),
            );
            if record.active
                && let Err(e) = target.materialize(record, &url)
            {
                (record.commit, record.path, record.mismatch) = old;
                return Err(e);
            }
            Ok(Applied::Moved {
                new_mismatch: mismatch.filter(|_| !accepted_before),
            })
        }
        Step::Drop(reason) => {
            target.check_unchanged(config, record, force)?;
            let deleted = if record.active {
                target.dematerialize(record)?
            } else {
                false
            };
            Ok(Applied::Removed {
                record: target.records_mut(config).remove(index),
                deleted,
                reason,
            })
        }
    }
}

/// True when `pattern` matches an asset of `scan` deployable to a coding agent present in `target`
fn selects(target: &TargetDir, scan: &Scan, pattern: &str) -> bool {
    scan.assets
        .iter()
        .any(|asset| is_deployable(target, asset) && matches_asset(pattern, asset))
}

/// True when `asset` can be written for a coding agent present in `target`
fn is_deployable(target: &TargetDir, asset: &Asset) -> bool {
    target
        .coding_agents
        .iter()
        .any(|profile| asset.deployable_to(profile.id))
}

/// True when `scan` has an asset deployable to a coding agent present in `target` that has no
/// record for any coding agent; with the `patterns` of a `picks` entry, only assets that match one
fn has_new_assets(
    target: &TargetDir,
    records: &[Record],
    scan: &Scan,
    patterns: Option<&[String]>,
) -> bool {
    scan.assets.iter().any(|asset| {
        is_deployable(target, asset)
            && picked(patterns, asset)
            && !records
                .iter()
                .any(|record| record.is_asset(asset.kind, &asset.name))
    })
}

/// True when `asset` matches the `patterns` of a `picks` entry; without an entry, each asset does
fn picked(patterns: Option<&[String]>, asset: &Asset) -> bool {
    patterns.is_none_or(|patterns| patterns.iter().any(|pattern| matches_asset(pattern, asset)))
}

/// `text` as one argument for bash and PowerShell
fn quote(text: &str) -> String {
    let mark = if text.contains('\'') { '"' } else { '\'' };
    format!("{mark}{text}{mark}")
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::*;
    use crate::agents::PROFILES;
    use crate::state::{Kind, RepoEntry};

    /// Target with the folders of all coding agents
    fn target() -> TargetDir {
        TargetDir {
            root: PathBuf::from("target"),
            key: "target".to_owned(),
            coding_agents: PROFILES.iter().collect(),
        }
    }

    fn asset(kind: Kind, name: &str, tags: &[&str], fields: &[&str]) -> Asset {
        let owned = |values: &[&str]| values.iter().map(|value| (*value).to_owned()).collect();
        Asset {
            kind,
            name: name.to_owned(),
            path: format!("new/{name}"),
            tags: owned(tags),
            fields: owned(fields),
            invalid: None,
        }
    }

    fn scan(assets: Vec<Asset>) -> Scan {
        Scan {
            commit: "new".to_owned(),
            cadep_version: String::new(),
            assets,
        }
    }

    fn grok_record(kind: Kind, active: bool, mismatch: bool) -> Record {
        Record {
            alias: "team".to_owned(),
            coding_agent: "grok-build".to_owned(),
            kind,
            name: "foo".to_owned(),
            path: "old/foo".to_owned(),
            commit: "old".to_owned(),
            active,
            mismatch,
        }
    }

    /// `plan` of `record` when its commit moved to a scan with only `asset`, without `force`
    fn plan_move(asset: Asset, record: &Record, allow_mismatch: bool) -> Step {
        let config = Config {
            repos: vec![RepoEntry {
                alias: "team".to_owned(),
                url: "url".to_owned(),
                git_ref: None,
                commit: "new".to_owned(),
            }],
            ..Config::default()
        };
        let scans = BTreeMap::from([("team".to_owned(), Ok(scan(vec![asset])))]);
        plan(&config, &target(), record, &scans, false, allow_mismatch).expect("plan")
    }

    #[test]
    fn plan_blocks_only_a_new_mismatch_that_is_not_allowed() {
        // (tags, accepted before, allow_mismatch, blocked)
        let cases: [(&[&str], bool, bool, bool); 6] = [
            (&["claude-code"], false, false, true),
            (&["claude-code"], false, true, false),
            (&["claude-code"], true, false, false),
            (&[], false, false, true),
            (&["claude-code", "grok-build"], false, false, false),
            (&["claude-code", "grok-build"], true, false, false),
        ];
        for (tags, accepted, allow_mismatch, blocked) in cases {
            for active in [true, false] {
                let case = format!("{tags:?} {accepted} {allow_mismatch} {active}");
                let record = grok_record(Kind::Skill, active, accepted);
                let skill = asset(Kind::Skill, "foo", tags, &["context"]);
                match plan_move(skill, &record, allow_mismatch) {
                    Step::Blocked(fields) => {
                        assert!(blocked, "{case}");
                        assert_eq!(fields, "1 field of claude-code (context)", "{case}");
                    }
                    Step::Move { path, mismatch, .. } => {
                        assert!(!blocked, "{case}");
                        assert_eq!(path, "new/foo", "{case}");
                        assert_eq!(mismatch.is_some(), !tags.contains(&"grok-build"), "{case}");
                    }
                    _ => panic!("neither blocked nor moved: {case}"),
                }
            }
        }
    }

    #[test]
    fn plan_drops_an_agent_file_no_longer_tagged_for_its_coding_agent() {
        let record = grok_record(Kind::Agent, true, false);
        let agent = asset(Kind::Agent, "foo", &["claude-code"], &[]);
        assert!(matches!(plan_move(agent, &record, true), Step::Drop(_)));
    }

    #[test]
    fn has_new_assets_ignores_assets_with_a_record_for_any_coding_agent() {
        let records = [grok_record(Kind::Skill, true, false)];
        let all = ["claude-code", "grok-build"];
        let has_new = |assets| has_new_assets(&target(), &records, &scan(assets), None);
        assert!(!has_new(vec![asset(Kind::Skill, "foo", &all, &[])]));
        assert!(has_new(vec![asset(Kind::Agent, "foo", &all, &[])]));
        // a skill that no coding agent accepts can still be deployed
        assert!(has_new(vec![asset(Kind::Skill, "bar", &[], &["x"])]));
        assert!(!has_new(vec![asset(Kind::Agent, "bar", &[], &[])]));
    }

    #[test]
    fn quote_uses_double_quotes_only_for_a_single_quote() {
        assert_eq!(quote("review-*"), "'review-*'");
        assert_eq!(quote("team's/*"), "\"team's/*\"");
    }
}
