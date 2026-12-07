use std::collections::btree_map::Entry;
use std::collections::{BTreeMap, BTreeSet};
use std::mem;
use std::path::Path;
use std::process::ExitCode;

use anyhow::Result;

use crate::repo;
use crate::state::{self, Asset, Config, Record, RepoEntry, Scan};
use crate::target::{self, Report, TargetDir};

pub fn run(target: &Path, force: bool) -> Result<ExitCode> {
    let target = TargetDir::resolve(target)?;
    Ok(target.run(|report| update_records(&target, force, report)))
}

fn update_records(target: &TargetDir, force: bool, report: &mut Report) -> Result<()> {
    let config_path = state::config_path()?;
    let mut config = Config::load(&config_path)?;
    let records = target.records(&config);
    // scans of the current commits, by alias
    let mut scans = BTreeMap::new();
    let steps: Vec<Result<Step>> = records
        .iter()
        .map(|record| plan(&config, record, &mut scans))
        .collect();
    let writes_without_folder = records.iter().zip(&steps).any(|(record, step)| {
        record.active
            && matches!(step, Ok(Step::Move { .. }))
            && !target.has_coding_agent(&record.coding_agent)
    });
    if writes_without_folder {
        return Err(target.missing_folder_error());
    }
    let picks = target
        .position_in(&config)
        .map(|index| &config.targets[index].picks);
    // hint per alias with new assets
    let mut new_assets = Vec::new();
    let aliases: BTreeSet<&str> = records.iter().map(|record| record.alias.as_str()).collect();
    for alias in aliases {
        // a plan error is a failure of the alias (unknown alias or scan), already reported by
        // each of its records
        let failed = records
            .iter()
            .zip(&steps)
            .any(|(record, step)| record.alias == alias && step.is_err());
        if failed {
            continue;
        }
        let patterns = picks.and_then(|picks| picks.get(alias)).map(Vec::as_slice);
        match scan_of(&config, alias, &mut scans) {
            Ok(scan) if has_new_assets(target, records, scan, patterns) => {
                // a stored pattern that selects no asset anymore would fail the suggested deploy
                let quoted: String = patterns
                    .into_iter()
                    .flatten()
                    .filter(|pattern| selects(target, scan, pattern))
                    .map(|pattern| format!(" '{pattern}'"))
                    .collect();
                new_assets.push(format!(
                    "new assets in {alias}: run {}",
                    state::sample(&format!("cadep deploy {alias} {}{quoted}", target.key))
                ));
            }
            Ok(_) => {}
            Err(e) => report.warning(alias, format!("cannot check for new assets: {e:#}")),
        }
    }
    let mut index = 0;
    for step in steps {
        let subject = target::subject(&target.records(&config)[index]);
        match step.and_then(|step| apply(target, &mut config, index, step, force)) {
            Err(e) => report.error(&subject, e),
            Ok(Applied::Skipped) => report.skipped(),
            Ok(Applied::Repinned) => {
                config.save(&config_path)?;
                report.updated();
            }
            Ok(Applied::Written(id)) => {
                config.save(&config_path)?;
                report.written(&id);
            }
            Ok(Applied::Removed { record, deleted }) => {
                config.save(&config_path)?;
                if deleted {
                    report.deleted(&record.coding_agent);
                } else {
                    report.updated();
                }
                let reason = format!("no longer in {}\n  removed", record.alias);
                report.warning(&subject, reason);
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

/// What `update` does with one record
enum Step {
    /// Same commit
    Skip,
    /// Asset still in the source, tagged for the record coding agent: `url` of its alias, new
    /// `commit` and `path`
    Move {
        url: String,
        commit: String,
        path: String,
    },
    /// Asset gone or no longer tagged for the record coding agent
    Drop,
}

/// What `apply` did with one record
enum Applied {
    Skipped,
    /// Config only
    Repinned,
    /// Files written in the folder of this coding agent id
    Written(String),
    /// This record left the config; `deleted`: its files were deleted
    Removed {
        record: Record,
        deleted: bool,
    },
}

/// Step of `record` against the commit of its alias; `scans` caches the scan of each alias
fn plan(config: &Config, record: &Record, scans: &mut BTreeMap<String, Scan>) -> Result<Step> {
    let RepoEntry { url, commit, .. } = target::source(config, &record.alias)?;
    if *commit == record.commit {
        return Ok(Step::Skip);
    }
    let scan = scan_of(config, &record.alias, scans)?;
    let asset = scan.assets.iter().find(|asset| {
        asset.kind == record.kind
            && asset.name == record.name
            && asset.tags.contains(&record.coding_agent)
    });
    Ok(match asset {
        Some(asset) => Step::Move {
            url: url.clone(),
            commit: commit.clone(),
            path: asset.path.clone(),
        },
        None => Step::Drop,
    })
}

/// Scan of the current commit of `alias`; `scans` caches the scan of each alias
fn scan_of<'a>(
    config: &Config,
    alias: &str,
    scans: &'a mut BTreeMap<String, Scan>,
) -> Result<&'a Scan> {
    Ok(match scans.entry(alias.to_owned()) {
        Entry::Occupied(entry) => entry.into_mut(),
        Entry::Vacant(entry) => {
            let RepoEntry { url, commit, .. } = target::source(config, alias)?;
            entry.insert(repo::scan_for(url, commit)?)
        }
    })
}

/// Spec "update" for the record at `index`; a changed active record is an error unless `force`;
/// a failed write keeps the old commit and path; the caller saves the config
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
        Step::Move { url, commit, path } => {
            target.check_unchanged(config, record, force)?;
            let record = &mut target.records_mut(config)[index];
            let old = (
                mem::replace(&mut record.commit, commit),
                mem::replace(&mut record.path, path),
            );
            if !record.active {
                return Ok(Applied::Repinned);
            }
            if let Err(e) = target.materialize(record, &url) {
                (record.commit, record.path) = old;
                return Err(e);
            }
            Ok(Applied::Written(record.coding_agent.clone()))
        }
        Step::Drop => {
            target.check_unchanged(config, record, force)?;
            let deleted = if record.active {
                target.dematerialize(record)?
            } else {
                false
            };
            Ok(Applied::Removed {
                record: target.records_mut(config).remove(index),
                deleted,
            })
        }
    }
}

/// True when `pattern` matches an asset of `scan` tagged for a coding agent present in `target`
fn selects(target: &TargetDir, scan: &Scan, pattern: &str) -> bool {
    scan.assets.iter().any(|asset| {
        asset.tags.iter().any(|tag| target.has_coding_agent(tag))
            && target::matches_asset(pattern, asset.kind, &asset.name)
    })
}

/// True when `scan` has an asset tagged for a coding agent present in `target` that has no
/// record there; with the `patterns` of a `picks` entry, only assets that match one
fn has_new_assets(
    target: &TargetDir,
    records: &[Record],
    scan: &Scan,
    patterns: Option<&[String]>,
) -> bool {
    let picked = |asset: &Asset| {
        patterns.is_none_or(|patterns| {
            patterns
                .iter()
                .any(|pattern| target::matches_asset(pattern, asset.kind, &asset.name))
        })
    };
    target.coding_agents.iter().any(|profile| {
        scan.assets.iter().any(|asset| {
            asset.tags.iter().any(|tag| tag == profile.id)
                && picked(asset)
                && !records.iter().any(|record| {
                    record.coding_agent == profile.id
                        && record.kind == asset.kind
                        && record.name == asset.name
                })
        })
    })
}
