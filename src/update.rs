use std::collections::{BTreeMap, BTreeSet};
use std::mem;
use std::path::Path;
use std::process::ExitCode;

use anyhow::{Context, Result, anyhow};

use crate::repo;
use crate::state::{self, Asset, Config, Record, Scan};
use crate::target::{self, Report, TargetDir};

pub fn run(target: &Path, force: bool) -> Result<ExitCode> {
    let target = TargetDir::resolve(target)?;
    Ok(target.run(|report| update_records(&target, force, report)))
}

fn update_records(target: &TargetDir, force: bool, report: &mut Report) -> Result<()> {
    let config_path = state::config_path()?;
    let mut config = Config::load(&config_path)?;
    let scans = fetch_sources(target, &mut config, &config_path)?;
    let records = target.records(&config);
    let steps: Vec<Result<Step>> = records
        .iter()
        .map(|record| plan(&config, target, record, &scans, force))
        .collect();
    let writes_without_folder = records.iter().zip(&steps).any(|(record, step)| {
        record.active
            && matches!(step, Ok(Step::Move { .. }))
            && !target.has_coding_agent(&record.coding_agent)
    });
    if writes_without_folder {
        return Err(target.missing_folder_error());
    }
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
            Ok(Applied::Repinned) => {
                config.save(&config_path)?;
                repo::print_change("repinned", &target.records(&config)[index], layout.as_ref())?;
                report.updated();
            }
            Ok(Applied::Written(id)) => {
                config.save(&config_path)?;
                repo::print_change("written", &target.records(&config)[index], layout.as_ref())?;
                report.written(&id);
            }
            Ok(Applied::Restored {
                coding_agent,
                action,
            }) => {
                repo::print_change(action, &target.records(&config)[index], layout.as_ref())?;
                report.written(&coding_agent);
            }
            Ok(Applied::Diverged(conflict)) => {
                report.warning(&subject, conflict);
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
        hints.push(format!(
            "new assets in {alias}: run {}",
            state::sample(&format!(
                "cadep deploy {alias} {}{quoted}",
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
    /// Asset still in the source, tagged for the record coding agent: `url` of its alias, new
    /// `commit` and `path`
    Move {
        url: String,
        commit: String,
        path: String,
    },
    /// Asset gone, invalid, or no longer tagged for the record coding agent: why
    Drop(String),
}

/// What `apply` did with one record
enum Applied {
    Skipped,
    /// Config only
    Repinned,
    /// Files written in the folder of this coding agent id
    Written(String),
    /// Files written again at the same commit, config unchanged
    Restored {
        coding_agent: String,
        action: &'static str,
    },
    /// Changed files left as they are: the conflict message
    Diverged(String),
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
/// the record
fn plan(
    config: &Config,
    target: &TargetDir,
    record: &Record,
    scans: &BTreeMap<String, Result<Scan>>,
    force: bool,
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
            && asset.tags.contains(&record.coding_agent)
    });
    Ok(match asset {
        Some(asset) => Step::Move {
            url: target::source(config, &record.alias)?.url.clone(),
            commit: scan.commit.clone(),
            path: asset.path.clone(),
        },
        None => Step::Drop(drop_reason(scan, record)),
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
/// error unless `force`; a failed write keeps the old commit and path; the caller saves the config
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
        Step::Diverged => Ok(Applied::Diverged(target.changed_conflict(record)?)),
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

/// True when `pattern` matches an asset of `scan` tagged for a coding agent present in `target`
fn selects(target: &TargetDir, scan: &Scan, pattern: &str) -> bool {
    scan.assets.iter().any(|asset| {
        asset.tags.iter().any(|tag| target.has_coding_agent(tag))
            && target::matches_asset(pattern, asset)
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
                .any(|pattern| target::matches_asset(pattern, asset))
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

/// `text` as one argument for bash and PowerShell
fn quote(text: &str) -> String {
    let mark = if text.contains('\'') { '"' } else { '\'' };
    format!("{mark}{text}{mark}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quote_uses_double_quotes_only_for_a_single_quote() {
        assert_eq!(quote("review-*"), "'review-*'");
        assert_eq!(quote("team's/*"), "\"team's/*\"");
    }
}
